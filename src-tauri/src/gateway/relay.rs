//! 三协议之间的流式中继与帧级转换。
//!
//! 上游讲 OpenAI Chat / Anthropic / OpenAI Responses 任一种，客户端也可能讲其中任一种：
//! 这里把「读上游事件 → 累积状态 → 按目标协议逐帧下发」的四条中继路径集中在一处，
//! 与上游发送（`mod.rs`）和私有协议转换（`privstream`）解耦。

use serde_json::{json, Value};
use tokio::net::TcpStream;
use uuid::Uuid;

use super::io_frames::{
    format_reqwest_error_chain, write_client_frame, MAX_UPSTREAM_BODY, SSE_IDLE_TIMEOUT_MESSAGE,
    SSE_RELAY_IDLE_TIMEOUT,
};
use super::ir::{self, to_openai_responses_response, IrResponse, IrUsage};
use super::sse_frames::{
    sse_keepalive_frame, write_sse_frame, write_sse_head, MAX_SSE_LINE_BUF_BYTES,
    SSE_CLIENT_KEEPALIVE_INTERVAL,
};
use super::upstream_classify::redact_secrets;
use super::{
    anthropic_tool_input_seed, map_finish_openai_to_anthropic, map_stop_anthropic_to_openai,
    merge_tool_arguments,
};
use crate::domain::WireProtocolKind;

/// 跨 TCP 分块保持 UTF-8 多字节字符与 `\r\n` 换行符完整性的流式解码器。
#[derive(Default)]
pub(super) struct Utf8SseDecoder {
    pending: Vec<u8>,
}

fn normalize_sse_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

impl Utf8SseDecoder {
    pub(super) fn push_chunk(&mut self, bytes: &[u8], out: &mut String) {
        self.pending.extend_from_slice(bytes);
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    if let Some(prefix) = valid.strip_suffix('\r') {
                        if !prefix.is_empty() {
                            out.push_str(&normalize_sse_newlines(prefix));
                        }
                        self.pending.clear();
                        self.pending.push(b'\r');
                    } else {
                        if !valid.is_empty() {
                            out.push_str(&normalize_sse_newlines(valid));
                        }
                        self.pending.clear();
                    }
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(prefix) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            out.push_str(&normalize_sse_newlines(prefix));
                        }
                    }
                    if let Some(bad_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        self.pending.drain(..valid_up_to + bad_len);
                    } else {
                        self.pending.drain(..valid_up_to);
                        break;
                    }
                }
            }
        }
    }

    pub(super) fn finish(&mut self, out: &mut String) {
        if !self.pending.is_empty() {
            out.push_str(&normalize_sse_newlines(&String::from_utf8_lossy(
                &self.pending,
            )));
            self.pending.clear();
        }
    }
}

#[derive(Default)]
pub(super) struct OpenAiToAnthropicState {
    pub(super) next_block: usize,
    pub(super) thinking_idx: Option<usize>,
    pub(super) text_idx: Option<usize>,
    pub(super) stop_reason: String,
    pub(super) usage: StreamUsage,
    pub(super) tools: Vec<(i64, String, String, String)>,
    pub(super) timing: StreamTiming,
}

/// 从一帧 OpenAI 形状的数据里取出结构化调用，容忍上游用过的三种历史形态：
///
/// - `choices[0].delta.tool_calls`：标准流式；
/// - `choices[0].tool_calls`：部分兼容层把调用提到 choice 级别，不在 delta 里；
/// - `choices[0].delta.function_call`：旧式单调用，没有 index/id（固定按 0 号归并）。
///
/// 返回 `(index, id, name, arguments_delta)`，空字段留空串由调用方决定怎么合并。
/// 只读这几种形状是历史遗留：任何一条漏读，整轮调用就变成「只有文字/只有思考」。
pub(super) fn openai_frame_tool_calls(v: &Value) -> Vec<(i64, String, String, String)> {
    let choice = v.pointer("/choices/0");
    let delta = choice.and_then(|c| c.get("delta"));
    let mut out: Vec<(i64, String, String, String)> = Vec::new();
    let arrays = [
        delta.and_then(|d| d.get("tool_calls")),
        choice.and_then(|c| c.get("tool_calls")),
    ];
    for arr in arrays.into_iter().flatten() {
        let Some(arr) = arr.as_array() else { continue };
        for tc in arr {
            let index = tc.get("index").and_then(Value::as_i64).unwrap_or(0);
            let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
            let name = tc
                .pointer("/function/name")
                .or_else(|| tc.pointer("/function_call/name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = super::tool_arguments_to_string(
                tc.pointer("/function/arguments")
                    .or_else(|| tc.pointer("/function_call/arguments")),
                "",
            );
            if id.is_empty() && name.is_empty() && args.is_empty() {
                continue;
            }
            out.push((index, id.to_string(), name.to_string(), args));
        }
    }
    if let Some(fc) = delta
        .and_then(|d| d.get("function_call"))
        .filter(|v| v.is_object())
    {
        let name = fc.get("name").and_then(Value::as_str).unwrap_or("");
        let args = super::tool_arguments_to_string(fc.get("arguments"), "");
        if !name.is_empty() || !args.is_empty() {
            out.push((0, String::new(), name.to_string(), args));
        }
    }
    out
}

/// 从上游 SSE 数据帧里识别「错误帧」，返回可读错误描述。
///
/// 上游经常用 HTTP 200 + SSE 错误帧回报失败（`{"error":{...}}`、
/// `{"type":"error","error":{...}}`、Responses 的 `response.failed`）。跨协议 relay 的
/// 四个 drain 只认内容事件，这些帧原本落进 `_ => {}` 被静默丢弃，随后照常补
/// `finish_reason` + `[DONE]`：客户端把本轮判成「成功但内容为空」、不重试，
/// trace 也停在 Success，观测页完全看不到错误。
///
/// 命中时由 relay 统一走「中断」分支：按目标协议下发 error 帧、不伪造收尾，
/// 并把 StreamOutcome 记为 aborted（从而把 trace 改记为 failed）。
/// 工具调用 id 兜底：部分兼容层只回参数不回 id，空 id 会让客户端无法把调用与结果配对。
/// 流式帧与 `response.completed` 里的 call_id 必须用同一套兜底，否则两处对不上。
pub(super) fn tool_call_id_or_index(id: &str, index: usize) -> String {
    if id.trim().is_empty() {
        format!("call_{index}")
    } else {
        id.to_string()
    }
}

pub(super) fn sse_error_frame_message(v: &Value) -> Option<String> {
    let type_is_error = matches!(
        v.get("type").and_then(Value::as_str),
        Some("error") | Some("response.failed")
    );
    // `"error": null` / `"error": {}` 在部分兼容实现里是正常字段，不能当错误
    let error_is_empty = match v.get("error") {
        None | Some(Value::Null) => true,
        Some(Value::Object(o)) => o.is_empty(),
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    };
    if !type_is_error && error_is_empty {
        // MiniMax 等厂商会在 HTTP 200 JSON 正文里返回 `base_resp.status_code`（如 1008），
        // 既没有 `type == "error"` 也没有 `error` 字段；流式路径同样需要识别为错误帧。
        let base_code = v.pointer("/base_resp/status_code").and_then(Value::as_i64);
        if let Some(code) = base_code.filter(|c| *c != 0) {
            let status_msg = v
                .pointer("/base_resp/status_msg")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if code == 1008 || status_msg.is_some() {
                let raw = match status_msg {
                    Some(msg) => format!("base_resp {code}: {msg}"),
                    None => format!("base_resp status_code {code}"),
                };
                return Some(redact_secrets(&raw));
            }
        }
        return None;
    }
    let pick = |vals: &[Option<&Value>]| -> Option<String> {
        vals.iter().flatten().find_map(|x| {
            x.as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        })
    };
    let message = pick(&[
        v.pointer("/error/message"),
        v.pointer("/error/msg"),
        v.pointer("/response/error/message"),
        v.get("message"),
        v.pointer("/error"),
        v.pointer("/response/error/message"),
    ])
    .or_else(|| {
        pick(&[
            v.pointer("/error/code"),
            v.pointer("/error/type"),
            v.pointer("/response/error/code"),
        ])
    });
    let message = message.unwrap_or_else(|| "ERR_GATEWAY_UPSTREAM_ERROR_FRAME".to_string());
    // 错误描述同样可能回显请求凭据，进 trace 前先脱敏
    Some(redact_secrets(&message))
}

pub(super) async fn drain_openai_events_to_anthropic(
    buf: &mut String,
    stream: &mut TcpStream,
    st: &mut OpenAiToAnthropicState,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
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
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            if let Some(r) = v
                .pointer("/choices/0/delta/reasoning_content")
                .or_else(|| v.pointer("/choices/0/delta/reasoning"))
                .and_then(Value::as_str)
            {
                if !r.is_empty() {
                    if let Some(ti) = st.text_idx.take() {
                        write_sse_frame(
                            stream,
                            Some("content_block_stop"),
                            &json!({"type":"content_block_stop","index":ti}).to_string(),
                        )
                        .await?;
                    }
                    if st.thinking_idx.is_none() {
                        let bi = st.next_block;
                        st.next_block += 1;
                        st.thinking_idx = Some(bi);
                        write_sse_frame(
                            stream,
                            Some("content_block_start"),
                            &json!({"type":"content_block_start","index":bi,"content_block":{"type":"thinking","thinking":""}}).to_string(),
                        )
                        .await?;
                    }
                    let bi = st.thinking_idx.unwrap_or(0);
                    st.timing.mark_token();
                    write_sse_frame(
                        stream,
                        Some("content_block_delta"),
                        &json!({"type":"content_block_delta","index":bi,"delta":{"type":"thinking_delta","thinking":r}}).to_string(),
                    )
                    .await?;
                }
            }
            if let Some(t) = v
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
            {
                if !t.is_empty() {
                    if let Some(thi) = st.thinking_idx.take() {
                        write_sse_frame(
                            stream,
                            Some("content_block_stop"),
                            &json!({"type":"content_block_stop","index":thi}).to_string(),
                        )
                        .await?;
                    }
                    if st.text_idx.is_none() {
                        let bi = st.next_block;
                        st.next_block += 1;
                        st.text_idx = Some(bi);
                        write_sse_frame(
                            stream,
                            Some("content_block_start"),
                            &json!({"type":"content_block_start","index":bi,"content_block":{"type":"text","text":""}}).to_string(),
                        )
                        .await?;
                    }
                    let bi = st.text_idx.unwrap_or(0);
                    st.timing.mark_token();
                    write_sse_frame(
                        stream,
                        Some("content_block_delta"),
                        &json!({"type":"content_block_delta","index":bi,"delta":{"type":"text_delta","text":t}}).to_string(),
                    )
                    .await?;
                }
            }
            for (oi, id, name, args) in openai_frame_tool_calls(&v) {
                if !name.is_empty() || !args.is_empty() {
                    st.timing.mark_token();
                }
                if !st.tools.iter().any(|e| e.0 == oi) {
                    st.tools
                        .push((oi, String::new(), String::new(), String::new()));
                }
                if let Some(slot) = st.tools.iter_mut().find(|e| e.0 == oi) {
                    if !id.is_empty() {
                        slot.1 = id;
                    }
                    if !name.is_empty() {
                        slot.2 = name;
                    }
                    merge_tool_arguments(&mut slot.3, &args);
                }
            }
            if let Some(fr) = v
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
            {
                st.stop_reason = map_finish_openai_to_anthropic(fr).to_string();
            }
            if let Some(u) = ir::extract_usage_from_value(&v, WireProtocolKind::OpenaiChat) {
                st.usage.merge(StreamUsage::from(u));
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

/// OpenAI Chat 上游 → Anthropic 客户端（文本实时增量，工具块末尾整块给出以保证顺序语义）。
pub(super) async fn relay_openai_chat_to_anthropic(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
    mut cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let msg_id = format!("msg_{}", &Uuid::new_v4().simple().to_string()[..12]);
    write_sse_frame(
        stream,
        Some("message_start"),
        &json!({"type":"message_start","message":{"id":msg_id,"type":"message","role":"assistant","model":model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":0,"output_tokens":0}}}).to_string(),
    )
    .await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    let mut st = OpenAiToAnthropicState {
        stop_reason: "end_turn".into(),
        ..Default::default()
    };
    // 上游中途断流/传输错误必须显式上报：旧实现 `while let Ok(..)` 会静默吞掉
    // Err 并伪造正常收尾帧，客户端把截断内容当作完整回合写入会话历史。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::AnthropicMessages);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = super::upstream_call::wait_for_cancel(&mut cancel_rx) => {
                upstream_interrupted = Some("ERR_GATEWAY_AGENT_PAUSED".to_string());
                break;
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_openai_events_to_anthropic(&mut buf, stream, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) = drain_openai_events_to_anthropic(&mut buf, stream, &mut st).await? {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(thi) = st.thinking_idx.take() {
        write_sse_frame(
            stream,
            Some("content_block_stop"),
            &json!({"type":"content_block_stop","index":thi}).to_string(),
        )
        .await?;
    }
    if let Some(ti) = st.text_idx {
        write_sse_frame(
            stream,
            Some("content_block_stop"),
            &json!({"type":"content_block_stop","index":ti}).to_string(),
        )
        .await?;
    }
    if let Some(err) = upstream_interrupted {
        // Anthropic 客户端：以 error 事件终止本轮，不伪造 message_delta/message_stop。
        // 但上游中断前已解析出的工具调用必须补发（否则整轮工具调用作废），
        // 只发 tool_use 的 block 帧、不发正常收尾。
        let mut tools = st.tools.clone();
        tools.sort_by_key(|e| e.0);
        tools.retain(|(_, _, name, _)| !name.trim().is_empty());
        for (_oi, id, name, args) in &tools {
            let bi = st.next_block;
            st.next_block += 1;
            let id = tool_call_id_or_index(id, bi);
            write_sse_frame(
                stream,
                Some("content_block_start"),
                &json!({"type":"content_block_start","index":bi,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}).to_string(),
            )
            .await?;
            if !args.is_empty() {
                write_sse_frame(
                    stream,
                    Some("content_block_delta"),
                    &json!({"type":"content_block_delta","index":bi,"delta":{"type":"input_json_delta","partial_json":args}}).to_string(),
                )
                .await?;
            }
            write_sse_frame(
                stream,
                Some("content_block_stop"),
                &json!({"type":"content_block_stop","index":bi}).to_string(),
            )
            .await?;
        }
        write_sse_frame(
            stream,
            Some("error"),
            &json!({"type":"error","error":{"type":"api_error","message":format!("Upstream stream interrupted; this reply is incomplete: {}", interrupt_client_message(&err))}}).to_string(),
        )
        .await?;
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    let mut tools = st.tools.clone();
    tools.sort_by_key(|e| e.0);
    tools.retain(|(_, _, name, _)| !name.trim().is_empty());
    for (idx, (_oi, id, name, args)) in tools.iter().enumerate() {
        let id = if id.is_empty() {
            format!("call_{idx}")
        } else {
            id.clone()
        };
        let bi = st.next_block;
        st.next_block += 1;
        write_sse_frame(
            stream,
            Some("content_block_start"),
            &json!({"type":"content_block_start","index":bi,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}).to_string(),
        )
        .await?;
        if !args.is_empty() {
            write_sse_frame(
                stream,
                Some("content_block_delta"),
                &json!({"type":"content_block_delta","index":bi,"delta":{"type":"input_json_delta","partial_json":args}}).to_string(),
            )
            .await?;
        }
        write_sse_frame(
            stream,
            Some("content_block_stop"),
            &json!({"type":"content_block_stop","index":bi}).to_string(),
        )
        .await?;
    }
    let stop = if tools.is_empty() || matches!(st.stop_reason.as_str(), "max_tokens" | "refusal") {
        st.stop_reason.clone()
    } else {
        "tool_use".to_string()
    };
    write_sse_frame(
        stream,
        Some("message_delta"),
        // message_start 里的 input_tokens 只能先填 0（OpenAI 上游的 usage 到流尾才知道），
        // 所以收尾帧必须把 input_tokens 一并带上，否则客户端的上下文占用统计恒为 0，
        // 会一直不触发压缩直到被上游拒掉。
        &json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"input_tokens":st.usage.input,"output_tokens":st.usage.output,"cache_read_input_tokens":st.usage.cache_read,"cache_creation_input_tokens":st.usage.cache_write}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("message_stop"),
        &json!({"type":"message_stop"}).to_string(),
    )
    .await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

#[derive(Default)]
pub(super) struct AnthropicToOpenAiState {
    stop_reason: String,
    usage: StreamUsage,
    tools: Vec<(i64, String, String, String)>,
    timing: StreamTiming,
}

pub(super) async fn drain_anthropic_events_to_openai(
    buf: &mut String,
    stream: &mut TcpStream,
    id: &str,
    model: &str,
    st: &mut AnthropicToOpenAiState,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                "content_block_start" => {
                    if v.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use")
                    {
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        let idv = v
                            .pointer("/content_block/id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = v
                            .pointer("/content_block/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !st.tools.iter().any(|e| e.0 == bi) {
                            st.tools.push((bi, idv, name, String::new()));
                        }
                        // Anthropic 允许把工具参数的完整对象直接放在
                        // `content_block.input` 里。只认 `input_json_delta` 的实现会把这
                        // 部分参数整个丢掉 —— 不发增量帧的上游于是交出「参数为空」的
                        // 工具调用，客户端拿到空参数直接失败。
                        if let Some(seed) = anthropic_tool_input_seed(&v) {
                            if let Some(e) = st.tools.iter_mut().find(|e| e.0 == bi) {
                                merge_tool_arguments(&mut e.3, &seed);
                            }
                        }
                    }
                }
                "content_block_delta" => {
                    if let Some(t) = v.pointer("/delta/thinking").and_then(Value::as_str) {
                        if !t.is_empty() {
                            st.timing.mark_token();
                            let chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"reasoning_content":t},"finish_reason":null}]});
                            write_sse_frame(stream, None, &chunk.to_string()).await?;
                        }
                    }
                    if let Some(t) = v.pointer("/delta/text").and_then(Value::as_str) {
                        if !t.is_empty() {
                            st.timing.mark_token();
                            let chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"content":t},"finish_reason":null}]});
                            write_sse_frame(stream, None, &chunk.to_string()).await?;
                        }
                    }
                    if let Some(pj) = v.pointer("/delta/partial_json").and_then(Value::as_str) {
                        if !pj.is_empty() {
                            st.timing.mark_token();
                        }
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        if let Some(e) = st.tools.iter_mut().find(|e| e.0 == bi) {
                            merge_tool_arguments(&mut e.3, pj);
                        }
                    }
                }
                "message_delta" => {
                    if let Some(sr) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                        st.stop_reason = map_stop_anthropic_to_openai(sr).to_string();
                    }
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                "message_start" => {
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                _ => {}
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

/// Anthropic 上游 → OpenAI Chat 客户端（文本实时增量，工具调用末尾整块给出）。
pub(super) async fn relay_anthropic_to_openai_chat(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
    mut cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let id = format!("chatcmpl-{}", &Uuid::new_v4().simple().to_string()[..12]);
    write_sse_frame(stream, None, &json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}).to_string()).await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    let mut st = AnthropicToOpenAiState {
        stop_reason: "stop".into(),
        ..Default::default()
    };
    // 上游中途断流/传输错误必须显式上报（原因同 relay_openai_chat_to_anthropic）。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiChat);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = super::upstream_call::wait_for_cancel(&mut cancel_rx) => {
                upstream_interrupted = Some("ERR_GATEWAY_AGENT_PAUSED".to_string());
                break;
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_anthropic_events_to_openai(&mut buf, stream, &id, model, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) =
            drain_anthropic_events_to_openai(&mut buf, stream, &id, model, &mut st).await?
        {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(err) = upstream_interrupted {
        // OpenAI Chat 客户端：以兼容的 error 块终止，不伪造 finish_reason 正常收尾。
        // 但中断前已解析出的工具调用必须先补发（finish_reason 仍保持 null，交由后续 error 终止）。
        let mut tools = st.tools.clone();
        tools.sort_by_key(|e| e.0);
        tools.retain(|(_, _, name, _)| !name.trim().is_empty());
        for (i, (_bi, tid, name, args)) in tools.iter().enumerate() {
            let tid = tool_call_id_or_index(tid, i);
            let first = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"id":tid,"type":"function","function":{"name":name,"arguments":""}}]},"finish_reason":null}]});
            write_sse_frame(stream, None, &first.to_string()).await?;
            if !args.is_empty() {
                let args_chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"function":{"arguments":args}}]},"finish_reason":null}]});
                write_sse_frame(stream, None, &args_chunk.to_string()).await?;
            }
        }
        write_sse_frame(
            stream,
            None,
            &json!({"error":{"message":format!("Upstream stream interrupted; this reply is incomplete: {}", interrupt_client_message(&err)),"type":"api_error"}}).to_string(),
        )
        .await?;
        // 中断只发 error，不补 `[DONE]`（0.9.14 契约）：[DONE] 是「本轮正常结束」的
        // 信号，跟在 error 后面会让部分客户端把截断内容当完整回合落历史。
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    let mut tools = st.tools.clone();
    tools.sort_by_key(|e| e.0);
    tools.retain(|(_, _, name, _)| !name.trim().is_empty());
    for (i, (_bi, tid, name, args)) in tools.iter().enumerate() {
        let tid = tool_call_id_or_index(tid, i);
        let first = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"id":tid,"type":"function","function":{"name":name,"arguments":""}}]},"finish_reason":null}]});
        write_sse_frame(stream, None, &first.to_string()).await?;
        if !args.is_empty() {
            let args_chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"function":{"arguments":args}}]},"finish_reason":null}]});
            write_sse_frame(stream, None, &args_chunk.to_string()).await?;
        }
    }
    let finish =
        if tools.is_empty() || matches!(st.stop_reason.as_str(), "length" | "content_filter") {
            st.stop_reason.clone()
        } else {
            "tool_calls".to_string()
        };
    let mut usage_obj = serde_json::Map::new();
    usage_obj.insert(
        "prompt_tokens".into(),
        json!(st
            .usage
            .input
            .saturating_add(st.usage.cache_read)
            .saturating_add(st.usage.cache_write)),
    );
    usage_obj.insert("completion_tokens".into(), json!(st.usage.output));
    usage_obj.insert("total_tokens".into(), json!(st.usage.total()));
    if st.usage.cache_read > 0 {
        usage_obj.insert(
            "prompt_tokens_details".into(),
            json!({ "cached_tokens": st.usage.cache_read }),
        );
    }
    if st.usage.reasoning > 0 {
        usage_obj.insert(
            "completion_tokens_details".into(),
            json!({ "reasoning_tokens": st.usage.reasoning }),
        );
    }
    let final_chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{},"finish_reason":finish}],"usage":Value::Object(usage_obj)});
    write_sse_frame(stream, None, &final_chunk.to_string()).await?;
    write_sse_frame(stream, None, "[DONE]").await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

#[derive(Default)]
pub(super) struct ResponsesAccum {
    resp_id: String,
    text: String,
    /// 上游思考增量：Responses 客户端也应看到 reasoning item，而不是被静默丢弃。
    reasoning_started: bool,
    reasoning_text: String,
    /// (上游工具序号/块序号, call_id, name, arguments)
    tools: Vec<(i64, String, String, String)>,
    message_started: bool,
    /// 各 item 在 Responses `output` 数组里的稳定序号（reasoning / message / function_call）
    reasoning_index: usize,
    message_index: usize,
    next_output_index: usize,
    usage: StreamUsage,
    finish_reason: Option<String>,
    timing: StreamTiming,
}

pub(super) fn new_responses_accum() -> ResponsesAccum {
    ResponsesAccum {
        resp_id: Uuid::new_v4().simple().to_string()[..12].to_string(),
        ..Default::default()
    }
}

pub(super) fn resp_tool_slot(
    st: &mut ResponsesAccum,
    idx: i64,
) -> &mut (i64, String, String, String) {
    if let Some(pos) = st.tools.iter().position(|e| e.0 == idx) {
        &mut st.tools[pos]
    } else {
        st.tools
            .push((idx, String::new(), String::new(), String::new()));
        let last = st.tools.len() - 1;
        &mut st.tools[last]
    }
}

pub(super) async fn responses_emit_created(
    st: &ResponsesAccum,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    let in_progress = json!({"id":format!("resp_{}", st.resp_id),"object":"response","status":"in_progress","model":model,"output":[]});
    write_sse_frame(
        stream,
        Some("response.created"),
        &json!({"type":"response.created","response":in_progress}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.in_progress"),
        &json!({"type":"response.in_progress","response":in_progress}).to_string(),
    )
    .await
}

pub(super) async fn responses_ensure_reasoning(
    st: &mut ResponsesAccum,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if st.reasoning_started {
        return Ok(());
    }
    st.reasoning_started = true;
    st.reasoning_index = st.next_output_index;
    st.next_output_index += 1;
    let item_id = format!("rs_{}", st.resp_id);
    let idx = st.reasoning_index;
    write_sse_frame(
        stream,
        Some("response.output_item.added"),
        &json!({"type":"response.output_item.added","output_index":idx,"item":{"id":item_id,"type":"reasoning","summary":[]}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_part.added"),
        &json!({"type":"response.reasoning_summary_part.added","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":""}}).to_string(),
    )
    .await
}

pub(super) async fn responses_reasoning_delta(
    st: &mut ResponsesAccum,
    delta: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if delta.is_empty() {
        return Ok(());
    }
    responses_ensure_reasoning(st, stream).await?;
    let item_id = format!("rs_{}", st.resp_id);
    let idx = st.reasoning_index;
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_text.delta"),
        &json!({"type":"response.reasoning_summary_text.delta","item_id":item_id,"output_index":idx,"summary_index":0,"delta":delta}).to_string(),
    )
    .await?;
    st.reasoning_text.push_str(delta);
    Ok(())
}

/// 收尾 reasoning item：先于 message/tool 的 done 帧下发，保证 output 顺序与流一致。
pub(super) async fn responses_finish_reasoning(
    st: &ResponsesAccum,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if !st.reasoning_started {
        return Ok(());
    }
    let item_id = format!("rs_{}", st.resp_id);
    let idx = st.reasoning_index;
    let text = st.reasoning_text.clone();
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_text.done"),
        &json!({"type":"response.reasoning_summary_text.done","item_id":item_id,"output_index":idx,"summary_index":0,"text":text}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_part.done"),
        &json!({"type":"response.reasoning_summary_part.done","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":text}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.output_item.done"),
        &json!({"type":"response.output_item.done","output_index":idx,"item":{"id":item_id,"type":"reasoning","summary":[{"type":"summary_text","text":text}]}}).to_string(),
    )
    .await
}

pub(super) async fn responses_ensure_message(
    st: &mut ResponsesAccum,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if st.message_started {
        return Ok(());
    }
    st.message_started = true;
    st.message_index = st.next_output_index;
    st.next_output_index += 1;
    let idx = st.message_index;
    let msg_id = format!("msg_{}", st.resp_id);
    write_sse_frame(
        stream,
        Some("response.output_item.added"),
        &json!({"type":"response.output_item.added","output_index":idx,"item":{"id":msg_id,"type":"message","status":"in_progress","role":"assistant","content":[]}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.content_part.added"),
        &json!({"type":"response.content_part.added","item_id":msg_id,"output_index":idx,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}).to_string(),
    )
    .await
}

pub(super) async fn responses_text_delta(
    st: &mut ResponsesAccum,
    model: &str,
    delta: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if delta.is_empty() {
        return Ok(());
    }
    let _ = model;
    responses_ensure_message(st, stream).await?;
    let msg_id = format!("msg_{}", st.resp_id);
    let idx = st.message_index;
    write_sse_frame(
        stream,
        Some("response.output_text.delta"),
        &json!({"type":"response.output_text.delta","item_id":msg_id,"output_index":idx,"content_index":0,"delta":delta}).to_string(),
    )
    .await?;
    st.text.push_str(delta);
    Ok(())
}

/// 把累积的工具调用按 Responses 的 function_call item 帧形态下发（正常收尾与中断补发共用）。
pub(super) async fn responses_emit_tools(
    st: &mut ResponsesAccum,
    stream: &mut TcpStream,
    output_index: &mut usize,
) -> std::io::Result<()> {
    st.tools.sort_by_key(|e| e.0);
    for (i, (_idx, call_id, name, args)) in st.tools.iter().enumerate() {
        if name.trim().is_empty() {
            continue;
        }
        // 上游部分兼容层只回参数、不回 id：空 call_id 会让客户端工具调用无法配对。
        let call_id = tool_call_id_or_index(call_id, i);
        let fc_id = format!("fc_{i}_{}", st.resp_id);
        write_sse_frame(
            stream,
            Some("response.output_item.added"),
            &json!({"type":"response.output_item.added","output_index":*output_index,"item":{"id":fc_id,"type":"function_call","status":"in_progress","call_id":call_id,"name":name,"arguments":""}}).to_string(),
        )
        .await?;
        if !args.is_empty() {
            write_sse_frame(
                stream,
                Some("response.function_call_arguments.delta"),
                &json!({"type":"response.function_call_arguments.delta","item_id":fc_id,"output_index":*output_index,"delta":args}).to_string(),
            )
            .await?;
        }
        write_sse_frame(
            stream,
            Some("response.function_call_arguments.done"),
            &json!({"type":"response.function_call_arguments.done","item_id":fc_id,"output_index":*output_index,"arguments":args}).to_string(),
        )
        .await?;
        write_sse_frame(
            stream,
            Some("response.output_item.done"),
            &json!({"type":"response.output_item.done","output_index":*output_index,"item":{"id":fc_id,"type":"function_call","status":"completed","call_id":call_id,"name":name,"arguments":args}}).to_string(),
        )
        .await?;
        *output_index += 1;
    }
    Ok(())
}

pub(super) async fn responses_finish(
    st: &mut ResponsesAccum,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    responses_finish_reasoning(st, stream).await?;
    let msg_id = format!("msg_{}", st.resp_id);
    if st.message_started {
        let idx = st.message_index;
        write_sse_frame(
            stream,
            Some("response.output_text.done"),
            &json!({"type":"response.output_text.done","item_id":msg_id,"output_index":idx,"content_index":0,"text":st.text}).to_string(),
        )
        .await?;
        write_sse_frame(
            stream,
            Some("response.content_part.done"),
            &json!({"type":"response.content_part.done","item_id":msg_id,"output_index":idx,"content_index":0,"part":{"type":"output_text","text":st.text,"annotations":[]}}).to_string(),
        )
        .await?;
        write_sse_frame(
            stream,
            Some("response.output_item.done"),
            &json!({"type":"response.output_item.done","output_index":idx,"item":{"id":msg_id,"type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":st.text,"annotations":[]}]}}).to_string(),
        )
        .await?;
    }
    let mut output_index = st.next_output_index;
    st.tools.sort_by_key(|e| e.0);
    responses_emit_tools(st, stream, &mut output_index).await?;
    let valid_tools: Vec<(String, String, String)> = st
        .tools
        .iter()
        .enumerate()
        .filter(|(_, (_, _, name, _))| !name.trim().is_empty())
        .map(|(i, (_oi, c, n, a))| (tool_call_id_or_index(c, i), n.clone(), a.clone()))
        .collect();
    let finish_reason = match st.finish_reason.as_deref() {
        Some("length") | Some("max_tokens") => "length".into(),
        Some("content_filter") | Some("refusal") => "content_filter".into(),
        _ if !valid_tools.is_empty() => "tool_calls".into(),
        _ => st.finish_reason.clone().unwrap_or_else(|| "stop".into()),
    };
    let ir = IrResponse {
        id: st.resp_id.clone(),
        model: model.to_string(),
        text: st.text.clone(),
        thinking: if st.reasoning_text.is_empty() {
            None
        } else {
            Some(st.reasoning_text.clone())
        },
        tool_calls: valid_tools,
        finish_reason,
        usage: IrUsage {
            input_tokens: st.usage.input,
            output_tokens: st.usage.output,
            cache_read_tokens: st.usage.cache_read,
            cache_write_tokens: st.usage.cache_write,
            reasoning_tokens: st.usage.reasoning,
            measured: st.usage.measured,
            cache_reported: st.usage.cache_reported,
            cache_unknown: st.usage.cache_unknown,
        },
    };
    let full = to_openai_responses_response(&ir);
    let end_event = if full.get("status").and_then(Value::as_str) == Some("incomplete") {
        "response.incomplete"
    } else {
        "response.completed"
    };
    write_sse_frame(
        stream,
        Some(end_event),
        &json!({"type":end_event,"response":full}).to_string(),
    )
    .await
}

pub(super) async fn drain_openai_events_to_responses(
    buf: &mut String,
    model: &str,
    stream: &mut TcpStream,
    st: &mut ResponsesAccum,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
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
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            if let Some(t) = v
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
            {
                if !t.is_empty() {
                    st.timing.mark_token();
                }
                responses_text_delta(st, model, t, stream).await?;
            }
            // Responses 客户端也应拿到思考增量；此前 reasoning_content 被整段丢弃。
            if let Some(r) = v
                .pointer("/choices/0/delta/reasoning_content")
                .or_else(|| v.pointer("/choices/0/delta/reasoning"))
                .and_then(Value::as_str)
            {
                if !r.is_empty() {
                    st.timing.mark_token();
                }
                responses_reasoning_delta(st, r, stream).await?;
            }
            for (oi, id, name, args) in openai_frame_tool_calls(&v) {
                if !name.is_empty() || !args.is_empty() {
                    st.timing.mark_token();
                }
                let slot = resp_tool_slot(st, oi);
                if !id.is_empty() {
                    slot.1 = id;
                }
                if !name.is_empty() {
                    slot.2 = name;
                }
                merge_tool_arguments(&mut slot.3, &args);
            }
            if let Some(fr) = v
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
            {
                st.finish_reason = Some(fr.to_string());
            }
            if let Some(u) = ir::extract_usage_from_value(&v, WireProtocolKind::OpenaiChat) {
                st.usage.merge(StreamUsage::from(u));
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

pub(super) async fn drain_anthropic_events_to_responses(
    buf: &mut String,
    model: &str,
    stream: &mut TcpStream,
    st: &mut ResponsesAccum,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                "content_block_start" => {
                    if v.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use")
                    {
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        let idv = v
                            .pointer("/content_block/id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = v
                            .pointer("/content_block/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let slot = resp_tool_slot(st, bi);
                        slot.1 = idv;
                        slot.2 = name;
                        // 完整参数可能直接放在 content_block.input 里（见
                        // anthropic_tool_input_seed 的说明）。
                        if let Some(seed) = anthropic_tool_input_seed(&v) {
                            merge_tool_arguments(&mut resp_tool_slot(st, bi).3, &seed);
                        }
                    }
                }
                "content_block_delta" => {
                    if let Some(t) = v.pointer("/delta/text").and_then(Value::as_str) {
                        if !t.is_empty() {
                            st.timing.mark_token();
                        }
                        responses_text_delta(st, model, t, stream).await?;
                    }
                    if v.pointer("/delta/type").and_then(Value::as_str) == Some("thinking_delta") {
                        if let Some(t) = v.pointer("/delta/thinking").and_then(Value::as_str) {
                            if !t.is_empty() {
                                st.timing.mark_token();
                            }
                            responses_reasoning_delta(st, t, stream).await?;
                        }
                    }
                    if let Some(pj) = v.pointer("/delta/partial_json").and_then(Value::as_str) {
                        if !pj.is_empty() {
                            st.timing.mark_token();
                        }
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        merge_tool_arguments(&mut resp_tool_slot(st, bi).3, pj);
                    }
                }
                "message_start" => {
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                "message_delta" => {
                    if let Some(sr) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                        st.finish_reason = Some(sr.to_string());
                    }
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                _ => {}
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

/// OpenAI Chat 上游 → OpenAI Responses 客户端（文本实时增量，工具末尾整块）。
pub(super) async fn relay_openai_chat_to_responses(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
    mut cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let mut st = new_responses_accum();
    responses_emit_created(&st, model, stream).await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    // 上游中途断流/传输错误必须显式上报（原因同 relay_openai_chat_to_anthropic）。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiResponses);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = super::upstream_call::wait_for_cancel(&mut cancel_rx) => {
                upstream_interrupted = Some("ERR_GATEWAY_AGENT_PAUSED".to_string());
                break;
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_openai_events_to_responses(&mut buf, model, stream, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) =
            drain_openai_events_to_responses(&mut buf, model, stream, &mut st).await?
        {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(err) = upstream_interrupted {
        // Responses 客户端：response.failed 显式终止，不伪造 response.completed。
        // 中断前已解析出的工具调用以 function_call item 帧补发，避免整轮工具调用作废。
        responses_finish_reasoning(&st, stream).await?;
        let mut tool_index = st.next_output_index;
        responses_emit_tools(&mut st, stream, &mut tool_index).await?;
        write_sse_frame(
            stream,
            Some("response.failed"),
            &json!({"type":"response.failed","response":{"id":format!("resp_{}",st.resp_id),"object":"response","status":"failed","model":model,"error":{"code":"upstream_stream_interrupted","message":format!("Upstream stream interrupted; this reply is incomplete: {}", interrupt_client_message(&err))}}}).to_string(),
        )
        .await?;
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    responses_finish(&mut st, model, stream).await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

/// Anthropic 上游 → OpenAI Responses 客户端（文本实时增量，工具末尾整块）。
pub(super) async fn relay_anthropic_to_responses(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
    mut cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let mut st = new_responses_accum();
    responses_emit_created(&st, model, stream).await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    // 上游中途断流/传输错误必须显式上报（原因同 relay_openai_chat_to_anthropic）。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiResponses);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = super::upstream_call::wait_for_cancel(&mut cancel_rx) => {
                upstream_interrupted = Some("ERR_GATEWAY_AGENT_PAUSED".to_string());
                break;
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_anthropic_events_to_responses(&mut buf, model, stream, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) =
            drain_anthropic_events_to_responses(&mut buf, model, stream, &mut st).await?
        {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(err) = upstream_interrupted {
        // Responses 客户端：response.failed 显式终止，不伪造 response.completed。
        // 中断前已解析出的工具调用以 function_call item 帧补发，避免整轮工具调用作废。
        responses_finish_reasoning(&st, stream).await?;
        let mut tool_index = st.next_output_index;
        responses_emit_tools(&mut st, stream, &mut tool_index).await?;
        write_sse_frame(
            stream,
            Some("response.failed"),
            &json!({"type":"response.failed","response":{"id":format!("resp_{}",st.resp_id),"object":"response","status":"failed","model":model,"error":{"code":"upstream_stream_interrupted","message":format!("Upstream stream interrupted; this reply is incomplete: {}", interrupt_client_message(&err))}}}).to_string(),
        )
        .await?;
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    responses_finish(&mut st, model, stream).await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

/// 流式用量：含净输入、缓存读/写、输出与推理分量及是否上游实报标记。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
    pub measured: bool,
    pub cache_reported: bool,
    pub cache_unknown: bool,
}

impl From<IrUsage> for StreamUsage {
    fn from(u: IrUsage) -> Self {
        Self {
            input: u.input_tokens,
            output: u.output_tokens,
            cache_read: u.cache_read_tokens,
            cache_write: u.cache_write_tokens,
            reasoning: u.reasoning_tokens,
            measured: u.measured,
            cache_reported: u.cache_reported,
            cache_unknown: u.cache_unknown,
        }
    }
}

impl StreamUsage {
    pub(crate) fn total(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.output)
    }

    pub(super) fn merge(&mut self, other: Self) {
        self.input = self.input.max(other.input);
        self.output = self.output.max(other.output);
        self.cache_read = self.cache_read.max(other.cache_read);
        self.cache_write = self.cache_write.max(other.cache_write);
        self.reasoning = self.reasoning.max(other.reasoning);
        self.measured |= other.measured;
        let other_has_known_cache = other.cache_reported && !other.cache_unknown;
        if other_has_known_cache {
            self.cache_reported = true;
            self.cache_unknown = false;
        } else {
            self.cache_reported |= other.cache_reported;
            if !self.cache_reported {
                self.cache_unknown |= other.cache_unknown;
            }
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct StreamTiming {
    pub first_token_at: Option<std::time::Instant>,
    pub last_token_at: Option<std::time::Instant>,
}

impl StreamTiming {
    pub(super) fn mark_token(&mut self) {
        let now = std::time::Instant::now();
        self.first_token_at.get_or_insert(now);
        self.last_token_at = Some(now);
    }
}

/// 一次流式转发的结果：用量 + 是否被上游中断。
///
/// 中断（断流 / 空闲超时 / 超限）时客户端拿到的是「部分内容 + error 帧」，本轮并没有
/// 正常完成。调用方必须据此把路由观测改记为失败，否则观测页会把截断的请求统计成成功。
#[derive(Debug, Default, Clone)]
pub(crate) struct StreamOutcome {
    pub usage: StreamUsage,
    /// 上游中断原因；`None` 表示正常收尾
    pub interrupted: Option<String>,
    pub timing: StreamTiming,
}

impl StreamOutcome {
    pub(super) fn ok(usage: StreamUsage) -> Self {
        Self {
            usage,
            interrupted: None,
            timing: StreamTiming::default(),
        }
    }

    pub(super) fn aborted(usage: StreamUsage, reason: impl Into<String>) -> Self {
        Self {
            usage,
            interrupted: Some(reason.into()),
            timing: StreamTiming::default(),
        }
    }

    pub(super) fn with_timing(mut self, timing: StreamTiming) -> Self {
        self.timing = timing;
        self
    }
}

/// 中断帧给外部客户端的文案：暂停码转可读英文，其余原样保留。
/// 错误原因（`StreamOutcome.interrupted`）仍保留 ERR 码，供轨迹与失败统计识别。
fn interrupt_client_message(err: &str) -> String {
    if err == "ERR_GATEWAY_AGENT_PAUSED" {
        "This agent was paused manually in Qwitch; the reply was interrupted. Resume it in Qwitch and retry.".to_string()
    } else {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::interrupt_client_message;

    #[test]
    fn paused_interrupt_message_is_readable_for_clients() {
        let msg = interrupt_client_message("ERR_GATEWAY_AGENT_PAUSED");
        assert!(!msg.contains("ERR_"), "客户端中断文案不能是裸码: {msg}");
        assert!(msg.contains("paused"), "{msg}");
        assert_eq!(interrupt_client_message("upstream reset"), "upstream reset");
    }
}
