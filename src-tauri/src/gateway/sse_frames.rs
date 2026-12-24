//! SSE 帧的构造、切分与内容判定。
//!
//! 面向下游客户端的帧（保活帧、响应头、`event:` / `data:` 写出、上游中断与上游错误的
//! 终止帧），以及面向流式转发的帧级判定（切出完整帧、是否携带生成增量、是否带用量、
//! 同协议透传里的错误帧识别）都在这里；真正的网络读写与超时在 `io_frames`。

use serde_json::{json, Value};
use tokio::net::TcpStream;
use uuid::Uuid;

use super::io_frames::write_client_frame;
use super::ir;
use super::relay::{sse_error_frame_message, StreamUsage};
use crate::domain::WireProtocolKind;

/// 下游 SSE 保活帧间隔：防止长思考或工具参数攒块期间，客户端因长时间零字节输出而主动断连。
pub(super) const SSE_CLIENT_KEEPALIVE_INTERVAL: std::time::Duration =
    std::time::Duration::from_secs(15);

/// 按目标客户端协议生成 SSE 保活帧（Anthropic 使用标准 `event: ping`，其余使用 SSE 注释帧）。
pub(super) fn sse_keepalive_frame(protocol: WireProtocolKind) -> &'static [u8] {
    match protocol {
        WireProtocolKind::AnthropicMessages => b"event: ping\ndata: {\"type\":\"ping\"}\n\n",
        _ => b": keep-alive\n\n",
    }
}

/// 维护裸分片透传流的最后 4 字节，判断是否正处于 SSE 帧边界（空流、`\n\n` 或 `\r\n\r\n`）。
pub(super) fn update_sse_frame_boundary(tail: &mut Vec<u8>, chunk: &[u8]) -> bool {
    if chunk.len() >= 4 {
        tail.clear();
        tail.extend_from_slice(&chunk[chunk.len() - 4..]);
    } else {
        tail.extend_from_slice(chunk);
        if tail.len() > 4 {
            let drop_n = tail.len() - 4;
            tail.drain(..drop_n);
        }
    }
    tail.is_empty() || tail.ends_with(b"\n\n") || tail.ends_with(b"\r\n\r\n")
}

pub(super) const MAX_SSE_LINE_BUF_BYTES: usize = 8 * 1024 * 1024;

pub(super) async fn write_sse_head(stream: &mut TcpStream) -> std::io::Result<()> {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\nX-Accel-Buffering: no\r\n\r\n";
    write_client_frame(stream, head.as_bytes()).await
}

pub(super) async fn write_sse_frame(
    stream: &mut TcpStream,
    event: Option<&str>,
    data: &str,
) -> std::io::Result<()> {
    let mut out = String::new();
    if let Some(ev) = event {
        out.push_str("event: ");
        out.push_str(ev);
        out.push('\n');
    }
    out.push_str("data: ");
    out.push_str(data);
    out.push_str("\n\n");
    write_client_frame(stream, out.as_bytes()).await
}

pub(super) fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// 从一帧里取用量。只有帧内出现 `usage` 字样才解析，避免热路径上逐帧 JSON 解析。
pub(super) fn usage_of_frame(frame: &[u8], protocol: WireProtocolKind) -> Option<StreamUsage> {
    if !bytes_contain(frame, b"usage") {
        return None;
    }
    let text = std::str::from_utf8(frame).ok()?;
    let payload = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("data:"))?
        .trim();
    let v: Value = serde_json::from_str(payload).ok()?;
    ir::extract_usage_from_value(&v, protocol).map(StreamUsage::from)
}

/// 快速判断当前 SSE 帧是否携带实际生成增量（文本 / 思考 / 工具参数），用于精确打点首字与末字时刻。
pub(super) fn frame_has_token_delta(frame: &[u8], protocol: WireProtocolKind) -> bool {
    if !bytes_contain(frame, b"delta") {
        return false;
    }
    let Ok(text) = std::str::from_utf8(frame) else {
        return false;
    };
    let Some(payload) = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("data:"))
        .map(str::trim)
    else {
        return false;
    };
    if payload.is_empty() || payload == "[DONE]" {
        return false;
    }
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return false;
    };
    match protocol {
        WireProtocolKind::OpenaiChat => {
            let Some(delta) = v.pointer("/choices/0/delta") else {
                return false;
            };
            if ["content", "reasoning_content", "reasoning"]
                .iter()
                .any(|k| {
                    delta
                        .get(k)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                })
            {
                return true;
            }
            delta
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|item| {
                        item.pointer("/function/name")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                            || item
                                .pointer("/function/arguments")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                    })
                })
        }
        WireProtocolKind::AnthropicMessages => {
            if v.get("type").and_then(Value::as_str) != Some("content_block_delta") {
                return false;
            }
            let Some(delta) = v.get("delta") else {
                return false;
            };
            ["text", "thinking", "partial_json"].iter().any(|k| {
                delta
                    .get(k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            })
        }
        WireProtocolKind::OpenaiResponses => {
            v.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.ends_with(".delta"))
                && v.get("delta")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        }
    }
}

/// 切出下一个完整 SSE 帧（以空行为界，兼容 `\r\n`）。
pub(super) fn take_sse_frame(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == b'\n' {
            if buf.get(i + 1) == Some(&b'\n') {
                return Some(buf.drain(..i + 2).collect());
            }
            if buf.get(i + 1) == Some(&b'\r') && buf.get(i + 2) == Some(&b'\n') {
                return Some(buf.drain(..i + 3).collect());
            }
        }
        i += 1;
    }
    None
}

/// 构造「上游流中断」的终止帧。
///
/// OpenAI Chat 分支**不再**补 `data: [DONE]`：`[DONE]` 是正常收尾信号，跟在 error 后面
/// 会让部分客户端忽略错误、把截断内容当完整回合落库。中断语义统一为「只发 error，
/// 随后由连接关闭终止」。
///
/// Responses 分支必须给 `response.failed`：Responses 客户端只认自己协议里的失败事件，
/// 收到 OpenAI Chat 形状的 `data: {"error":{...}}` 会当成未知事件忽略，
/// 于是流以「没有 response.completed」结束——客户端表现为挂起或一句无信息量的报错。
pub(super) fn stream_interrupt_frame(protocol: WireProtocolKind, model: &str, msg: &str) -> String {
    match protocol {
        WireProtocolKind::AnthropicMessages => format!(
            "event: error\ndata: {}\n\n",
            json!({
                "type": "error",
                "error": { "type": "api_error", "message": msg }
            })
        ),
        WireProtocolKind::OpenaiResponses => format!(
            "event: response.failed\ndata: {}\n\n",
            json!({
                "type": "response.failed",
                "response": {
                    "id": format!("resp_{}", &Uuid::new_v4().simple().to_string()[..12]),
                    "object": "response",
                    "status": "failed",
                    "model": model,
                    "error": { "code": "upstream_stream_interrupted", "message": msg }
                }
            })
        ),
        _ => format!(
            "data: {}\n\n",
            json!({
                "error": { "message": msg, "type": "stream_interrupted" }
            })
        ),
    }
}

/// 构造「上游以错误帧回报失败」时的终止帧。
///
/// 与 [`stream_interrupt_frame`] 的区别：中断是「传输断了」，上游错误是「上游明确说失败」。
/// 两者的 OpenAI 形状都是 `data: {"error":{...}}`，但错误类型要区分开——
/// 客户端据此判断「可重试」还是「本轮彻底失败」。
pub(super) fn upstream_error_frame(protocol: WireProtocolKind, model: &str, msg: &str) -> String {
    match protocol {
        WireProtocolKind::AnthropicMessages => format!(
            "event: error\ndata: {}\n\n",
            json!({
                "type": "error",
                "error": { "type": "api_error", "message": msg }
            })
        ),
        WireProtocolKind::OpenaiResponses => format!(
            "event: response.failed\ndata: {}\n\n",
            json!({
                "type": "response.failed",
                "response": {
                    "id": format!("resp_{}", &Uuid::new_v4().simple().to_string()[..12]),
                    "object": "response",
                    "status": "failed",
                    "model": model,
                    "error": { "code": "upstream_error", "message": msg }
                }
            })
        ),
        _ => format!(
            "data: {}\n\n",
            json!({
                "error": { "message": msg, "type": "api_error" }
            })
        ),
    }
}

/// 识别「上游以 HTTP 200 + SSE 错误帧回报失败」。
///
/// 同协议透传路径此前把错误帧原样丢给客户端：OpenAI 形状的客户端收到的是
/// Anthropic 形状的 `event: error`（`{"type":"error","error":{...}}`），
/// 多数客户端只认 `data:` 里的 `choices`/`error`，于是表现为「成功但内容为空」——
/// 客户端不重试、网关还把这一轮记成 success，观测页完全看不到错误。
/// 真机实证：LobsterAI 账号被上游限流时返回的正是这种帧，网关轨迹记的是「成功」。
///
/// 跨协议的四个 relay 已经用 [`sse_error_frame_message`] 处理过同一类帧，
/// 这里把同协议透传补齐，口径保持一致。
pub(super) fn upstream_error_frame_message(frame: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(frame).ok()?;
    for line in text.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(msg) = sse_error_frame_message(&v) {
            return Some(msg);
        }
    }
    let trimmed = text.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            return sse_error_frame_message(&v);
        }
    }
    None
}
