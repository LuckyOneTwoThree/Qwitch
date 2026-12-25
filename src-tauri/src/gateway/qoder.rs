//! Qoder 出口的私有协议：流式发送与 SSE 解析。
//!
//! 与 Trae 同类：Qoder 的网页协议需要网关自己拼请求、解析 SSE 并还原成 OpenAI 帧。
//! 通用 SSE 帧工具、号池路由与连接处理仍在 `mod.rs`。

use serde_json::{json, Value};
use uuid::Uuid;

use super::io_frames::{read_bounded_response_text, send_with_head_timeout};
use super::ir::{declared_tool_names, tool_calls_disabled, IrRequest};
use super::reasoning::plan_thinking;
use super::{
    declared_tool_name, extract_bearer_and_base_url, priv_streaming_enabled, privstream,
    synthetic_response, textcalls, validate_custom_base_url,
};
use crate::domain::{CredentialEnvelope, CredentialPayload, PoolMember, WireProtocolKind};

/// Qoder CN 对话上游：COSY 签名私有协议 `/algo/api/v2/service/pro/sse/agent_chat_generation`。
///
/// - 请求体是 `encodeBody(JSON)`（打乱 base64 + 首尾三分之一互换）；
/// - 鉴权 `Authorization: Bearer COSY.{payload}.{sig}`，`Cosy-Key` 包裹 AES 密钥；
/// - 响应 SSE 每帧 `data: {statusCodeValue, body:"<OpenAI chunk JSON 字符串>"}`。
///
/// 这里先预读首帧：`statusCodeValue != 200` 或帧内 error 即合成非 2xx 交给上层失败分支；
/// 正常则把内层 chunk **逐帧**还原成 OpenAI SSE 下发（正文按上游增量逐块到达）。
pub(super) async fn send_qoder_stream_buffered(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::qoder_cosy;

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let api = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://gateway.qoder.com.cn".to_string(),
    )?;
    let api = api.trim_end_matches('/').to_string();

    // machine_id / 身份信息从凭据里取
    let (machine_id, disp_name, disp_email) = extract_qoder_identity(cred);

    let model_key = wire_model;
    let model_source = "system";
    let display_name = model_key;

    let thinking = plan_thinking(
        ir_req.thinking,
        "qoder_cn",
        WireProtocolKind::OpenaiChat,
        None,
    );
    let plaintext = qoder_cosy::build_qoder_body(
        ir_req,
        model_key,
        model_source,
        display_name,
        200_000,
        thinking.qoder_enabled,
        thinking.qoder_effort,
    );
    let wire_body = qoder_cosy::encode_body(&plaintext.to_string());

    let url = format!("{api}{}", qoder_cosy::CHAT_PATH);
    let headers = qoder_cosy::cosy_headers(
        &url,
        &cred.uid,
        disp_name.as_deref().unwrap_or(""),
        disp_email.as_deref().unwrap_or(""),
        &token,
        &machine_id,
        &wire_body,
        true,
        Some(model_key),
        Some(model_source),
    )?;

    let mut req = client.post(&url).body(wire_body);
    for (k, v) in headers {
        req = req.header(k, v);
    }

    let resp = send_with_head_timeout(req, "Qoder ").await?;
    let status = resp.status();
    let raw = read_bounded_response_text(resp, "Qoder").await?;

    // 先判定是否整体失败（HTTP 非 2xx，或 SSE 帧里 statusCodeValue != 200 / 帧内 error）
    if let Some((code, msg)) = qoder_first_error(status.as_u16(), &raw) {
        let http_status = match code.as_deref() {
            Some("429") => reqwest::StatusCode::TOO_MANY_REQUESTS,
            Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
            // Qoder 登录过期 / 需要重新登录
            Some("105") => reqwest::StatusCode::UNAUTHORIZED,
            _ => {
                if status.is_success() {
                    reqwest::StatusCode::BAD_REQUEST
                } else {
                    status
                }
            }
        };
        let body_bytes = serde_json::to_vec(&json!({
            "error": { "message": msg, "code": code, "type": "qoder_error" }
        }))
        .unwrap_or_default();
        return Ok(synthetic_response(
            http_status,
            "application/json",
            body_bytes,
        ));
    }

    let qoder_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let openai_sse = qoder_sse_to_openai(&raw, &ir_req.model, &qoder_names);
    Ok(synthetic_response(
        reqwest::StatusCode::OK,
        "text/event-stream; charset=utf-8",
        openai_sse.into_bytes(),
    ))
}

pub(crate) async fn send_qoder_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::qoder_cosy;

    if !priv_streaming_enabled() {
        return send_qoder_stream_buffered(client, member, cred, ir_req, wire_model).await;
    }

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let api = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://gateway.qoder.com.cn".to_string(),
    )?;
    let api = api.trim_end_matches('/').to_string();

    // machine_id / 身份信息从凭据里取
    let (machine_id, disp_name, disp_email) = extract_qoder_identity(cred);

    let model_key = wire_model;
    let model_source = "system";
    let display_name = model_key;

    let thinking = plan_thinking(
        ir_req.thinking,
        "qoder_cn",
        WireProtocolKind::OpenaiChat,
        None,
    );
    let plaintext = qoder_cosy::build_qoder_body(
        ir_req,
        model_key,
        model_source,
        display_name,
        200_000,
        thinking.qoder_enabled,
        thinking.qoder_effort,
    );
    let wire_body = qoder_cosy::encode_body(&plaintext.to_string());

    let url = format!("{api}{}", qoder_cosy::CHAT_PATH);
    let headers = qoder_cosy::cosy_headers(
        &url,
        &cred.uid,
        disp_name.as_deref().unwrap_or(""),
        disp_email.as_deref().unwrap_or(""),
        &token,
        &machine_id,
        &wire_body,
        true,
        Some(model_key),
        Some(model_source),
    )?;

    let mut req = client.post(&url).body(wire_body);
    for (k, v) in headers {
        req = req.header(k, v);
    }

    let mut resp = send_with_head_timeout(req, "Qoder ").await?;
    let status = resp.status();
    if !status.is_success() {
        let raw = read_bounded_response_text(resp, "Qoder").await?;
        return Ok(qoder_error_response(status.as_u16(), None, raw.trim()));
    }

    // 预读首帧：Qoder 出错也回 HTTP 200（信封里 statusCodeValue != 200，或内层 chunk
    // 自带 error），必须在发出响应头**之前**拦住，否则状态码改不了。
    let mut reader = privstream::SseBlockReader::default();
    let peek = privstream::peek_upstream_stream(
        &mut resp,
        &mut reader,
        qoder_block_error,
        qoder_block_is_decisive,
    )
    .await?;
    if let Some((code, msg)) = peek.error {
        return Ok(qoder_error_response(status.as_u16(), code, &msg));
    }
    if peek.eof {
        // 上游可能回一个非 SSE 的纯 JSON 错误体（HTTP 200）
        let plain: String = reader.pending().iter().cloned().collect();
        if let Some((code, msg)) = qoder_plain_json_error(&plain) {
            return Ok(qoder_error_response(status.as_u16(), code, &msg));
        }
    }

    let qoder_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let writer = privstream::QoderStreamWriter::new(&ir_req.model, qoder_names);
    let (sink, rx) = privstream::sse_channel();
    tokio::spawn(privstream::run_qoder_stream(resp, reader, writer, sink));
    privstream::sse_response(rx)
}

/// 把 Qoder 的错误合成为一个非 2xx 响应，交给上层的 429 / 鉴权 / HttpError 分支处理。
pub(super) fn qoder_error_response(
    status: u16,
    code: Option<String>,
    msg: &str,
) -> reqwest::Response {
    let http_status = match code.as_deref() {
        Some("429") => reqwest::StatusCode::TOO_MANY_REQUESTS,
        Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
        // Qoder 登录过期 / 需要重新登录
        Some("105") => reqwest::StatusCode::UNAUTHORIZED,
        _ => {
            if (200..300).contains(&status) {
                reqwest::StatusCode::BAD_REQUEST
            } else {
                reqwest::StatusCode::from_u16(status).unwrap_or(reqwest::StatusCode::BAD_GATEWAY)
            }
        }
    };
    let body_bytes = serde_json::to_vec(&json!({
        "error": { "message": msg, "code": code, "type": "qoder_error" }
    }))
    .unwrap_or_default();
    synthetic_response(http_status, "application/json", body_bytes)
}

/// 非 SSE 的纯 JSON 错误响应（HTTP 200 但 body 是 `{"code":105,"message":"..."}`）。
pub(super) fn qoder_plain_json_error(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return None;
    };
    let has_choices = v.get("choices").is_some_and(Value::is_array);
    if has_choices
        || !(v.get("error").is_some() || (v.get("code").is_some() && v.get("message").is_some()))
    {
        return None;
    }
    let code = v.get("code").or_else(|| v.pointer("/error/code")).map(|c| {
        c.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| c.to_string())
    });
    let msg = v
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| v.get("message").and_then(Value::as_str))
        .unwrap_or("ERR_QODER_RETURNED_ERROR")
        .to_string();
    Some((code, msg))
}

/// 从 Qoder 凭据里取 (machine_id, display_name, display_email)。
pub(super) fn extract_qoder_identity(
    cred: &CredentialEnvelope,
) -> (String, Option<String>, Option<String>) {
    let machine_id = match &cred.payload {
        CredentialPayload::Token { extra, .. } => extra
            .get("machine_id")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default(),
        CredentialPayload::LocalSnapshot { files } => files
            .get("auth.machine-id")
            .and_then(|b64| {
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64).ok()
            })
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default(),
        _ => String::new(),
    };
    (
        machine_id,
        cred.display_name.clone(),
        cred.display_email.clone(),
    )
}

/// 从 Qoder SSE 文本里提取首个错误。`status` 为 HTTP 状态码。
pub(super) fn qoder_first_error(status: u16, raw: &str) -> Option<(Option<String>, String)> {
    if !(200..300).contains(&status) {
        let msg = raw.trim();
        let msg = if msg.is_empty() {
            format!("HTTP {status}")
        } else {
            msg.chars().take(512).collect()
        };
        return Some((Some(status.to_string()), msg));
    }
    for block in raw.replace("\r\n", "\n").split("\n\n") {
        if let Some(err) = qoder_block_error(block) {
            return Some(err);
        }
    }
    // 非 SSE 纯 JSON 错误响应（如网关返回 HTTP 200 但 body 为 {"code":105,"message":"..."} 或 {"error":{...}}）
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let has_choices = v.get("choices").is_some_and(Value::is_array);
            if !has_choices
                && (v.get("error").is_some()
                    || (v.get("code").is_some() && v.get("message").is_some()))
            {
                let msg = v
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| v.get("message").and_then(Value::as_str))
                    .unwrap_or("ERR_QODER_RETURNED_ERROR")
                    .to_string();
                let code = v.get("code").or_else(|| v.pointer("/error/code")).map(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| c.to_string())
                });
                return Some((code, msg));
            }
        }
    }
    None
}

/// 从一个 Qoder SSE 事件块里识别错误。
///
/// Qoder 的错误有两层：外层信封的 `statusCodeValue != 200`，以及内层 chunk 自己带的
/// `error` / `code`+`message`（且没有 choices）。逐帧路径要在发出响应头**之前**拦住
/// 错误，否则状态码改不了，客户端只能看到一个「成功但没内容」的响应。
pub(super) fn qoder_block_error(block: &str) -> Option<(Option<String>, String)> {
    for line in block.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(env) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(sc) = env.get("statusCodeValue").and_then(Value::as_u64) {
            if sc != 200 {
                let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
                let msg = if inner.trim().is_empty() {
                    data.to_string()
                } else {
                    inner.chars().take(512).collect()
                };
                return Some((Some(sc.to_string()), msg));
            }
        }
        // 帧内 body 里带 error 且无 choices
        let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
        if let Ok(chunk) = serde_json::from_str::<Value>(inner.trim()) {
            let has_choices = chunk.get("choices").map(|c| c.is_array()).unwrap_or(false);
            if !has_choices
                && (chunk.get("error").is_some()
                    || (chunk.get("code").is_some() && chunk.get("message").is_some()))
            {
                let msg = chunk
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .or_else(|| chunk.get("message").and_then(Value::as_str))
                    .unwrap_or("ERR_QODER_RETURNED_ERROR")
                    .to_string();
                let code = chunk
                    .get("code")
                    .or_else(|| chunk.pointer("/error/code"))
                    .map(|c| {
                        c.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| c.to_string())
                    });
                return Some((code, msg));
            }
        }
    }
    None
}

/// 这个事件块是否「有内容或出错」：预读时据此判断能否开始下发。
pub(super) fn qoder_block_is_decisive(block: &str) -> bool {
    for line in block.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            return true;
        }
        let Ok(env) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if env
            .get("statusCodeValue")
            .and_then(Value::as_u64)
            .is_some_and(|sc| sc != 200)
        {
            return true;
        }
        let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
        let Ok(chunk) = serde_json::from_str::<Value>(inner.trim()) else {
            continue;
        };
        let has_choices = chunk.get("choices").map(|c| c.is_array()).unwrap_or(false);
        let is_error = !has_choices
            && (chunk.get("error").is_some()
                || (chunk.get("code").is_some() && chunk.get("message").is_some()));
        if is_error {
            return true;
        }
        if has_choices || chunk.get("usage").is_some() {
            return true;
        }
    }
    false
}

/// 把 Qoder SSE（外层信封包内层 OpenAI chunk）还原成标准 OpenAI SSE 文本。
pub(super) fn qoder_sse_to_openai(raw: &str, model: &str, tool_names: &[String]) -> String {
    let id = format!(
        "chatcmpl-qoder-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    );
    let created = chrono::Utc::now().timestamp();
    let mut out = String::new();
    let mut wrote_role = false;
    let mut last_usage: Option<Value> = None;
    let mut finish_reason: Option<Value> = None;
    let mut text_all = String::new();
    // 上游已经用结构化方式给了调用：此时不再按文本反解，避免同一次调用下发两遍
    let mut saw_native = false;
    // 旧式 `delta.function_call`（单调用、无 index/id）需要自己编号并补 id
    let mut legacy_call_id: Option<String> = None;

    for line in raw.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        let Ok(env) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
        if inner.trim() == "[DONE]" {
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(inner.trim()) else {
            continue;
        };
        // usage 既可能挂在有 choices 的帧上，也可能在只带 usage 的 choices:[] 帧上
        if let Some(u) = chunk.get("usage").filter(|u| !u.is_null()) {
            last_usage = Some(u.clone());
        }
        let delta = chunk
            .pointer("/choices/0/delta")
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(f) = chunk
            .pointer("/choices/0/finish_reason")
            .filter(|f| f.is_string())
        {
            finish_reason = Some(f.clone());
        }

        if !wrote_role {
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]})
            ));
            wrote_role = true;
        }

        let mut out_delta = serde_json::Map::new();
        if let Some(c) = delta.get("content").and_then(Value::as_str) {
            if !c.is_empty() {
                // 正文先攒着：Qoder 侧也可能把调用写成文本，流尾统一反解
                text_all.push_str(c);
            }
        }
        if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str) {
            if !r.is_empty() {
                out_delta.insert("reasoning_content".into(), json!(r));
            }
        }
        // 结构化调用可能挂在 `delta.tool_calls`（OpenAI 形状），也可能被上游提到
        // `choices[0].tool_calls`（部分兼容层这么发）；两种都当原生通道透传
        let native_calls = delta
            .get("tool_calls")
            .or_else(|| chunk.pointer("/choices/0/tool_calls"))
            .filter(|v| v.as_array().is_some_and(|arr| !arr.is_empty()))
            .cloned();
        if let Some(tc) = native_calls {
            saw_native = true;
            out_delta.insert("tool_calls".into(), tc);
        } else if let Some(fc) = delta.get("function_call").filter(|v| v.is_object()) {
            // 单调用旧形态：首片给 id/name，后续片只给 arguments
            saw_native = true;
            let name = fc.get("name").and_then(Value::as_str).unwrap_or("");
            let args = super::tool_arguments_to_string(fc.get("arguments"), "");
            if legacy_call_id.is_some() {
                if !args.is_empty() {
                    out_delta.insert(
                        "tool_calls".into(),
                        json!([{ "index": 0, "function": { "arguments": args } }]),
                    );
                }
            } else if !name.is_empty() {
                let id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                legacy_call_id = Some(id.clone());
                out_delta.insert(
                    "tool_calls".into(),
                    json!([{
                        "index": 0, "id": id, "type": "function",
                        "function": { "name": declared_tool_name(tool_names, name), "arguments": args },
                    }]),
                );
            }
        }
        if !out_delta.is_empty() {
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":Value::Object(out_delta),"finish_reason":Value::Null}]})
            ));
        }
    }
    if !wrote_role {
        out.push_str(&format!(
            "data: {}\n\n",
            json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                   "choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]})
        ));
    }
    // 正文统一在流尾反解：Qoder 侧同样可能把调用写成 DeepSeek DSML 文本
    let split = textcalls::split_text_calls(&text_all, tool_names);
    if !split.text.is_empty() {
        out.push_str(&format!(
            "data: {}\n\n",
            json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                   "choices":[{"index":0,"delta":{"content":split.text},"finish_reason":Value::Null}]})
        ));
    }
    let preserve_finish = matches!(
        finish_reason.as_ref().and_then(Value::as_str),
        Some("length" | "max_tokens" | "content_filter" | "refusal")
    );
    if !saw_native && !split.calls.is_empty() {
        for (i, call) in split.calls.iter().enumerate() {
            let call_id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":{"tool_calls":[{
                           "index": i, "id": call_id, "type": "function",
                           "function": { "name": call.name, "arguments": "" }}]},"finish_reason":Value::Null}]})
            ));
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":{"tool_calls":[{
                           "index": i, "function": { "arguments": call.arguments }}]},"finish_reason":Value::Null}]})
            ));
        }
        if !preserve_finish {
            finish_reason = Some(json!("tool_calls"));
        }
    }
    // 原生通道给了调用 → 结束原因必须**无条件**标成 tool_calls。
    //
    // 上游 Qoder 常常在已经给出结构化调用之后仍然报 `finish_reason:"stop"`；
    // 旧实现只在「上游完全没报结束原因」时才纠正，于是这类回合以 stop 收尾。
    // 客户端按 OpenAI 语义把 stop 当成「本轮没有工具调用」→ 整条工具调用被丢弃，
    // Agent 卡住不执行（Trae 路径一直是无条件纠正的，这里对齐）。
    if saw_native && !preserve_finish {
        finish_reason = Some(json!("tool_calls"));
    }
    // 结束帧：带上 finish_reason 与累积到的 usage（Qoder 的 usage 常在 finish 之后的
    // 独立 choices:[] 帧里，所以统一在循环后一次性发出）
    let finish = finish_reason.unwrap_or_else(|| json!("stop"));
    let mut end = json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
           "choices":[{"index":0,"delta":{},"finish_reason":finish}]});
    if let Some(u) = &last_usage {
        end["usage"] = u.clone();
    }
    out.push_str(&format!("data: {}\n\n", end));
    out.push_str("data: [DONE]\n\n");
    out
}
