//! Trae 出口的私有协议：请求体构造、SSE 解析与流式发送。
//!
//! Trae 不暴露标准 OpenAI / Anthropic 接口，网关要自己把 IR 请求翻译成它的网页协议，
//! 再把它的 SSE 事件还原成 OpenAI 帧。这里只放 Trae 专属的转换与发送，
//! 通用 SSE 帧工具、号池路由与连接处理仍在 `mod.rs`。

use serde_json::{json, Value};
use uuid::Uuid;

use super::io_frames::{read_bounded_response_text, send_with_head_timeout};
use super::ir::{
    declared_tool_names, to_upstream_openai_chat_body, tool_calls_disabled, IrRequest,
};
use super::trae_agent_v3;
use super::{
    declared_tool_name, extract_bearer_and_base_url, is_complete_json, merge_tool_arguments,
    priv_streaming_enabled, privstream, reasoning, synthetic_response, textcalls,
    validate_custom_base_url, FollowUpRecord, FollowUpTracker,
};
use crate::domain::{resolve_trae_route_meta, CredentialEnvelope, PoolMember, TraeRouteMeta};

fn can_use_agent_v3(member: &PoolMember) -> bool {
    member.tool_id == "trae_cn"
}

pub(super) fn is_trae_4011_refusal(code: Option<&str>, msg: &str) -> bool {
    code == Some("4011")
        || contains_4011_code(msg)
        || msg.to_ascii_lowercase().contains("access_rejected")
}

fn contains_4011_code(msg: &str) -> bool {
    let bytes = msg.as_bytes();
    let needle = b"4011";
    bytes.windows(needle.len()).enumerate().any(|(i, w)| {
        w == needle
            && (i == 0 || !is_code_boundary(bytes[i - 1]))
            && (i + needle.len() == bytes.len() || !is_code_boundary(bytes[i + needle.len()]))
    })
}

fn is_code_boundary(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// 由会话 key 派生**稳定**、UUID 形态的 Trae `session_id`：同一对话多轮得到同一个值，
/// 使 Trae 把它们当作同一会话（保留上下文与工具链）。用 SHA-256 前 16 字节拼成 UUID 文本，
/// 设置版本位为 4，仅借用 UUID 形态，非随机。
pub(super) fn stable_session_uuid(session_key: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"qwitch-trae-session|");
    hasher.update(session_key.as_bytes());
    let d = hasher.finalize();
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    // 版本位 4 / variant 位，保证形态合法
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Trae 的 `llm_utils_chat` 请求体。
///
/// 两条容易踩空的约定（协议依据 magpie 的 `opencode-trae-auth`）：
/// - `content` 必须是「内容块数组」（`LLMRawMessageContent`）：传字符串会触发 Go 反序列化
///   错误，只给 `text` 字段则被服务端判 4001 参数非法；
/// - `tools[].function.parameters` 必须是 **JSON 字符串**，传对象会被判 4001。
///
/// 工具回合也必须按 Trae 的原生形状回灌：assistant 带 `tool_calls`
/// （`function_call.{name,arguments}`），tool 回合带 `tool_call_id`。少了它们，上游认不出
/// 「这条结果是哪一次调用」，模型只能在正文里把调用写出来——那正是 DSML 乱码的来源。
pub(super) fn build_trae_body_with_route(
    ir_req: &IrRequest,
    route: &TraeRouteMeta,
) -> Result<Value, String> {
    let openai_body = to_upstream_openai_chat_body(ir_req, &route.config_name, true, None);
    let tools: Vec<Value> = openai_body
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tool_choice = openai_body.get("tool_choice").cloned();
    // tool_choice:"none" 时上游不再看工具声明，历史调用也退回文本形态
    let native =
        !tools.is_empty() && !matches!(tool_choice.as_ref().and_then(Value::as_str), Some("none"));

    let mut messages: Vec<Value> = Vec::new();
    if let Some(arr) = openai_body.get("messages").and_then(Value::as_array) {
        for m in arr {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            let mut text = trae_message_text(m);
            match role {
                "assistant" => {
                    let raw_calls = m
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if raw_calls.is_empty() {
                        messages.push(json!({ "role": role, "content": trae_text_blocks(&text) }));
                        continue;
                    }
                    if native {
                        let calls: Vec<Value> =
                            raw_calls.iter().filter_map(trae_call_entry).collect();
                        if !calls.is_empty() {
                            messages.push(json!({
                                "role": "assistant",
                                "content": if text.is_empty() {
                                    Value::Null
                                } else {
                                    trae_text_blocks(&text)
                                },
                                "tool_calls": calls,
                            }));
                            continue;
                        }
                    }
                    // 没有原生工具通道时，把历史调用写成文本，模型才知道自己调过什么
                    for c in &raw_calls {
                        if let Some(line) = trae_text_call_line(c) {
                            text.push('\n');
                            text.push_str(&line);
                        }
                    }
                    messages.push(json!({ "role": role, "content": trae_text_blocks(&text) }));
                }
                "tool" => {
                    let id = m.get("tool_call_id").and_then(Value::as_str).unwrap_or("");
                    if native && !id.is_empty() {
                        // Trae 拒绝没有正文的结果回合（4027：调用读作未应答）
                        let text = if text.is_empty() {
                            "(no output)".to_string()
                        } else {
                            text
                        };
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": id,
                            "content": trae_text_blocks(&text),
                        }));
                    } else {
                        let id = if id.is_empty() { "?" } else { id };
                        let text = format!("Result of the tool (call {id}):\n{text}");
                        messages
                            .push(json!({ "role": "user", "content": trae_text_blocks(&text) }));
                    }
                }
                _ => messages.push(json!({ "role": role, "content": trae_text_blocks(&text) })),
            }
        }
    }
    if messages.is_empty() {
        return Err("Trae request body is empty (no valid conversation messages)".to_string());
    }
    // Trae 不接受两条同角色消息相邻（agent 常产生「我先看一下」+ 紧接着的调用、或多段
    // assistant 轮）。按 Trae 自己的做法折叠：连续 assistant 合并正文并拼接 tool_calls，
    // 连续 user 合并正文；tool 回合自成一条、不与任何消息合并。不合并时上游可能错位解析、
    // 工具链断裂。
    let messages = merge_trae_consecutive_roles(messages);

    // session_id 必须**同一对话的多轮保持一致**：Trae 按请求携带的 session 计数会话，
    // 一次用户发送里跨多步（回传 tool 结果、重试、另一函数作答）算同一会话；若每轮换新
    // UUID，Trae 会把每轮当成全新对话、丢掉上下文，多轮 Agent 任务会退化成「回个短句、
    // 不干活」。这里用会话 key 的稳定哈希生成 UUID 形态的 session_id；无会话 key 时回退随机。
    let session_id = match ir_req
        .session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sk) => stable_session_uuid(sk),
        None => {
            // 客户端没带会话标识时只能回退随机：Trae 会把每轮当新会话，多轮 Agent 任务会
            // 退化成「回个短句、不干活」。这里不猜内容哈希兜底（会把两段无关对话串成同一
            // 会话，风险更大），只留痕便于定位是哪个客户端没带会话头。
            eprintln!(
                "Qwitch Trae 请求缺少会话标识（x-conversation-id / x-session-id），session_id 回退随机，多轮上下文可能丢失（model={}）",
                ir_req.model
            );
            Uuid::new_v4().to_string()
        }
    };
    let mut body = json!({
        "messages": messages,
        "function": "chat_v3",
        "config_name": route.config_name,
        "model": route.config_name,
        "stream": true,
        "request_id": Uuid::new_v4().to_string(),
        "session_id": session_id,
    });

    if let Some(model_name) = route
        .model_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["model_name"] = json!(model_name);
    }
    // Trae 只接受模型 `reasoning_effort_config` 声明过的档位；未声明/未指定时保持默认。
    if let Some(effort) = ir_req
        .thinking
        .and_then(|mode| reasoning::trae_reasoning_effort(mode, &route.reasoning_levels))
    {
        body["reasoning_effort"] = json!(effort);
    }
    let most_out = route.max_output_tokens.filter(|&n| n > 0);
    // Trae 的 `llm_utils_chat` 在请求未带 max_tokens 时会把同一模型的回复**砍在 2000
    // 输出 token**（magpie/opencode-trae-auth index.mjs 真实抓包注释：enterprise 席位
    // "every reply stopped at exactly 2000 output tokens"）。Agent 场景常不显式给
    // max_tokens，若不兜底，模型会在 2000 token 处突兀停住，表现为「回复很短、任务没做完」。
    // 因此这里**始终**下发 max_tokens：显式值按模型上限收敛，否则用模型上限，再否则给
    // 一个足够大的安全默认，避免 2000 截断。
    const TRAE_DEFAULT_MAX_TOKENS: u64 = 8192;
    let effective_max = if let Some(asked) = ir_req.max_tokens.filter(|&n| n > 0) {
        most_out.map(|m| asked.min(m)).unwrap_or(asked)
    } else if let Some(most) = most_out {
        most
    } else {
        // 元数据缺 max_output_tokens 时退回安全默认值；但仍按 context_window 收敛，
        // 避免小窗口模型收到超过其上下文上限的 max_tokens 而直接 400。
        route
            .context_window
            .map(|win| TRAE_DEFAULT_MAX_TOKENS.min((win / 2).max(512)))
            .unwrap_or(TRAE_DEFAULT_MAX_TOKENS)
    };
    body["max_tokens"] = json!(effective_max);
    if route.is_max {
        if let Some(win) = route.context_window.filter(|&w| w > 0) {
            let out_budget = body.get("max_tokens").and_then(Value::as_u64).unwrap_or(0);
            let prompt_max = win.saturating_sub(out_budget);
            body["user_message_context"] = json!({
                "model_info": {
                    "prompt_max_tokens": prompt_max
                }
            });
        }
    }
    if let Some(t) = ir_req.temperature {
        body["temperature"] = json!(t);
    }
    if native {
        let wire_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                let f = t.get("function").filter(|v| v.is_object()).unwrap_or(t);
                let name = f.get("name").cloned().unwrap_or(Value::Null);
                let description = f.get("description").cloned().unwrap_or(json!(""));
                let parameters = f.get("parameters").cloned().unwrap_or_else(|| json!({}));
                let parameters = if parameters.is_string() {
                    parameters
                } else {
                    json!(parameters.to_string())
                };
                json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": description,
                        "parameters": parameters,
                    }
                })
            })
            .collect();
        body["tools"] = Value::Array(wire_tools);
        if let Some(choice) = tool_choice {
            body["tool_choice"] = trae_tool_choice(&choice);
        }
    }
    Ok(body)
}

#[cfg(test)]
pub(super) fn build_trae_body(ir_req: &IrRequest, wire_model: &str) -> Result<Value, String> {
    build_trae_body_with_route(
        ir_req,
        &TraeRouteMeta {
            config_name: wire_model.to_string(),
            ..Default::default()
        },
    )
}

/// 提取 Trae 文本内容块；非文本块（图片/音频/附件）用占位符保留，
/// 避免多模态输入被静默丢弃后模型对「看不见的附件」胡答。
pub(super) fn trae_part_text(part: &Value) -> Option<String> {
    if let Some(text) = part.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    match part.get("type").and_then(Value::as_str) {
        Some("image_url") | Some("image") => {
            Some(include_str!("trae_placeholder_image.txt").to_string())
        }
        Some("input_audio") | Some("audio") => {
            Some(include_str!("trae_placeholder_audio.txt").to_string())
        }
        Some("file") => Some(include_str!("trae_placeholder_file.txt").to_string()),
        _ => None,
    }
}

pub(super) fn trae_message_text(m: &Value) -> String {
    match m.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(trae_part_text)
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// 构造 Trae 的文本内容块数组：`[{ "type": "text", "text": ... }]`。
/// 带 `type` 是 Trae `LLMRawMessageContent` 的规范形态（参考 magpie 抓包实现），
/// 工具轮/tool 回合缺 `type` 更易被服务端读成异常。
pub(super) fn trae_text_blocks(text: &str) -> Value {
    json!([{ "type": "text", "text": text }])
}

/// 折叠 Trae 请求里**连续同角色**的消息：Trae 不接受两条同角色消息相邻。
/// - 连续 `assistant`：正文以空行拼接，`tool_calls` 追加到同一列表（保留各自的 function_call）；
/// - 连续 `user`：正文以空行拼接；
/// - `tool` 回合自成一条，绝不与相邻消息合并（工具结果必须紧随其调用、不可被打断）；
/// - `system` 不参与合并。
pub(super) fn merge_trae_consecutive_roles(messages: Vec<Value>) -> Vec<Value> {
    fn blocks_text(v: &Value) -> String {
        match v.get("content") {
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(trae_part_text)
                .collect::<Vec<_>>()
                .join("\n\n"),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        }
    }
    let mut out: Vec<Value> = Vec::new();
    for m in messages {
        let role = m
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mergeable = role == "assistant" || role == "user";
        if mergeable {
            if let Some(last) = out.last_mut() {
                let last_role = last.get("role").and_then(Value::as_str).unwrap_or("");
                if last_role == role {
                    // 合并正文
                    let merged_text = {
                        let lt = blocks_text(last);
                        let mt = blocks_text(&m);
                        match (lt.is_empty(), mt.is_empty()) {
                            (true, true) => String::new(),
                            (true, false) => mt,
                            (false, true) => lt,
                            (false, false) => format!("{lt}\n\n{mt}"),
                        }
                    };
                    // 合并 tool_calls（仅 assistant 会有）
                    let mut merged_calls: Vec<Value> = last
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if let Some(mc) = m.get("tool_calls").and_then(Value::as_array) {
                        merged_calls.extend(mc.iter().cloned());
                    }
                    let content = if merged_text.is_empty() && !merged_calls.is_empty() {
                        Value::Null
                    } else {
                        trae_text_blocks(&merged_text)
                    };
                    let mut obj = json!({ "role": role, "content": content });
                    if !merged_calls.is_empty() {
                        obj["tool_calls"] = Value::Array(merged_calls);
                    }
                    *last = obj;
                    continue;
                }
            }
        }
        out.push(m);
    }
    out
}

/// 一条历史 `tool_calls[*]` 转成 Trae 的回合条目。
pub(super) fn trae_call_entry(c: &Value) -> Option<Value> {
    let name = c
        .pointer("/function/name")
        .or_else(|| c.pointer("/function_call/name"))
        .and_then(Value::as_str)?;
    let args = c
        .pointer("/function/arguments")
        .or_else(|| c.pointer("/function_call/arguments"))
        .cloned()
        .unwrap_or_else(|| json!("{}"));
    let args = match args {
        Value::String(s) => s,
        v => v.to_string(),
    };
    let id = c
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]));
    Some(json!({
        "id": id,
        "type": "function",
        "function_call": { "name": name, "arguments": args },
    }))
}

/// 无原生工具通道时，把一条调用写成 `<tool_call>` 文本（Trae 系客户端惯用形态）。
pub(super) fn trae_text_call_line(c: &Value) -> Option<String> {
    let name = c.pointer("/function/name").and_then(Value::as_str)?;
    let args = match c
        .pointer("/function/arguments")
        .cloned()
        .unwrap_or_else(|| json!("{}"))
    {
        Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(json!(s)),
        v => v,
    };
    Some(format!(
        "<tool_call>{}</tool_call>",
        json!({ "name": name, "arguments": args })
    ))
}

pub(super) fn trae_tool_choice(choice: &Value) -> Value {
    match choice {
        Value::String(s) => json!(s),
        Value::Object(_) => choice
            .pointer("/function/name")
            .or_else(|| choice.get("name"))
            .and_then(Value::as_str)
            .map(|n| json!(n))
            .unwrap_or_else(|| json!("auto")),
        _ => json!("auto"),
    }
}

/// 「只思考、没作答」时追问的一句话。
///
/// 措辞对齐参考实现（magpie `opencode-trae-auth` 的 `THINK_ON`）：明确告诉模型上一轮是
/// 在思考里耗尽/中断的，要求别再从头推理，直接给正文或发调用——否则它很可能把同一段
/// 思考再写一遍，又得到一轮空回答。
pub(super) const TRAE_THINK_ON: &str = "Your previous reply ended while you were still reasoning, before any answer was written. Do not start the reasoning over: keep what is left of it short, then write the answer or make the tool call directly.";

pub(super) async fn send_trae_stream_buffered(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
    follow_up: Option<&FollowUpTracker>,
) -> Result<reqwest::Response, String> {
    use crate::adapter::trae::TraeAdapter;

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let host = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://trae-api-cn.mchost.guru".to_string(),
    )?;
    let host = host.trim_end_matches('/').to_string();
    let identity = TraeAdapter::chat_request_identity(cred, &token);

    // 对话消息：Trae 要求 [{role, content: [{text:string}, ...]}]——content 必须是
    // 「内容块数组」（LLMRawMessageContent），string 会触发 Go 反序列化错误，而
    // 用 text 字段则被服务端判为 4001 参数非法。
    let route = resolve_trae_route_meta(&member.tool_id, wire_model);
    let body = build_trae_body_with_route(ir_req, &route)?;

    let url = format!("{host}/api/agent/v3/llm_utils_chat");
    let region = (member.tool_id == "trae_cn" || host.contains("-cn.")).then(|| "CN".to_string());
    let ctx = TraeRetryCtx {
        client: client.clone(),
        url,
        token,
        device_id: identity.device_id,
        uid: identity.uid,
        device_type: identity.device_type,
        os_version: identity.os_version,
        device_brand: identity.device_brand,
        region,
        body: body.clone(),
    };

    let resp = send_with_head_timeout(trae_request_builder(&ctx, &body), "Trae ").await?;
    let status = resp.status();
    let raw = read_bounded_response_text(resp, "Trae").await?;
    // 排障开关：Trae 的 token_usage 事件字段名一直没定死（用量恒记 0），
    // 需要时设 `QWITCH_TRACE_TRAE_RAW=/tmp/trae.sse` 落一份原始 SSE 看清楚。
    // 注意：该文件含完整对话内容，只在本地排障时开。
    if let Some(path) = std::env::var_os("QWITCH_TRACE_TRAE_RAW") {
        if !path.is_empty() {
            let p = std::path::PathBuf::from(path);
            let bytes = raw.as_bytes().to_vec();
            let _ = tokio::task::spawn_blocking(move || std::fs::write(p, bytes)).await;
        }
    }

    // 若 HTTP 非 2xx 或首个有效事件是 event:error，则合成一个非 2xx 响应喂给上层的失败分支
    if let Some((code, msg)) = trae_first_error(status.as_u16(), &raw) {
        let code = if is_trae_4011_refusal(code.as_deref(), &msg) {
            Some("4011".to_string())
        } else {
            code
        };
        let http_status = match code.as_deref() {
            // 4011：Trae 的「requests have exceeded the rate limit」错误码。
            Some("429") | Some("4290") | Some("4011") => reqwest::StatusCode::TOO_MANY_REQUESTS,
            Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
            _ => {
                if status.is_success() {
                    reqwest::StatusCode::BAD_REQUEST
                } else {
                    status
                }
            }
        };
        let body_bytes = serde_json::to_vec(&json!({
            "error": { "message": msg, "code": code, "type": "trae_error" }
        }))
        .unwrap_or_default();
        return Ok(synthetic_response(
            http_status,
            "application/json",
            body_bytes,
        ));
    }

    // `tool_choice:"none"` 时不做任何反解：客户端已明确要求不要调用工具
    let tool_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let mut turn = parse_trae_sse(&raw);
    // 空回合兜底：模型只思考、没写正文也没发调用就收尾。客户端会判 EMPTY_RESPONSE 并
    // 退避重试，但它要重发整段（Agent 场景 16k+）上下文；在网关内追问一次更省，
    // 且能保住已有的思考，不让这一轮白烧。追问只有一次，再空就照实交回给客户端。
    if turn.is_empty(&tool_names) {
        let started = std::time::Instant::now();
        let mut retry_body = body.clone();
        // request_id 每请求唯一，重发必须换新的（session_id 保持不变，仍是同一对话）
        retry_body["request_id"] = json!(Uuid::new_v4().to_string());
        if let Some(msgs) = retry_body.get_mut("messages").and_then(Value::as_array_mut) {
            msgs.push(json!({
                "role": "user",
                "content": trae_text_blocks(TRAE_THINK_ON),
            }));
            // Trae 不接受相邻同角色消息，合并规则与正常请求一致
            let merged = merge_trae_consecutive_roles(std::mem::take(msgs));
            *msgs = merged;
        }
        let mut follow_up_detail = "failed";
        if let Ok(resp) =
            send_with_head_timeout(trae_request_builder(&ctx, &retry_body), "Trae ").await
        {
            if resp.status().is_success() {
                if let Ok(next_raw) = read_bounded_response_text(resp, "Trae").await {
                    if trae_first_error(200, &next_raw).is_none() {
                        let next_turn = parse_trae_sse(&next_raw);
                        let still_empty = next_turn.is_empty(&tool_names);
                        turn.absorb(next_turn);
                        follow_up_detail = if still_empty { "empty" } else { "ok" };
                    }
                }
            }
        }
        if let Some(tracker) = follow_up {
            tracker.record(FollowUpRecord {
                latency_ms: started.elapsed().as_millis() as u64,
                detail: format!("ERR_GATEWAY_EMPTY_TURN_FOLLOW_UP|{follow_up_detail}"),
            });
        }
    }

    // 正常：把 Trae 原生 SSE 转成 OpenAI chat.completion.chunk SSE 字节
    if !turn.terminated {
        // 上游没给终止事件（done / [DONE] / 显式 finish_reason）就断了：这一轮是截断的。
        // 照旧发 finish_reason:"stop" 会让客户端把半截回复当完整回合写进会话历史。
        // 按 OpenAI 语义改成 "length"，客户端会按「被截断」处理（续写或重试）。
        eprintln!(
            "Qwitch Trae 上游流缺少终止事件，按截断处理（finish_reason=length，model={}）",
            ir_req.model
        );
        turn.finish_reason = "length".to_string();
    }
    let openai_sse = render_trae_turn(turn, &ir_req.model, &tool_names);
    Ok(synthetic_response(
        reqwest::StatusCode::OK,
        "text/event-stream; charset=utf-8",
        openai_sse.into_bytes(),
    ))
}

/// Trae CN 对话上游：IDE agent 私有协议 `POST {host}/api/agent/v3/llm_utils_chat`。
///
/// 协议依据 magpie 的 `opencode-trae-auth`：
/// - 鉴权头 `Authorization: Cloud-IDE-JWT {token}`，另需 `x-app-id`、`x-device-id`、
///   `x-uid`、`x-app-version(-code)`、`x-ide-version(-code)(-type)`、`x-device-*`、
///   `x-system-type` 等一整套 IDE 头（缺 `x-app-version-code` 会报
///   `binding: expr_path=app_version_code`）；
/// - 请求体 `{messages:[{role,content:[{text}],tool_calls?}], function:"chat_v3", config_name,
///   model, stream:true, request_id, session_id, tools?}`，其中 `tools[].function.parameters`
///   必须是 JSON **字符串**；
/// - 响应是 Trae 原生 SSE（`event:output/delta/token_usage/done/error`），且**即便出错也返回
///   HTTP 200 + `event:error`**。因此这里先预读首帧：遇错误事件即合成一个非 2xx 响应交给
///   上层的 429/鉴权/HttpError 分支处理；正常则把原生 SSE **逐帧**转成 OpenAI
///   `chat.completion.chunk` 下发（正文按上游增量逐块到达，客户端不用干等整轮生成完）。
pub(crate) async fn send_trae_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    send_trae_stream_with_tracker(client, member, cred, ir_req, wire_model, None).await
}

pub(crate) async fn send_trae_stream_with_tracker(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
    follow_up: Option<&FollowUpTracker>,
) -> Result<reqwest::Response, String> {
    use crate::adapter::trae::TraeAdapter;

    if !priv_streaming_enabled() {
        return send_trae_stream_buffered(client, member, cred, ir_req, wire_model, follow_up)
            .await;
    }

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let has_custom_base = custom_base.is_some();
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let host = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://trae-api-cn.mchost.guru".to_string(),
    )?;
    let host = host.trim_end_matches('/').to_string();
    let identity = TraeAdapter::chat_request_identity(cred, &token);

    // 对话消息：Trae 要求 [{role, content: [{text:string}, ...]}]——content 必须是
    // 「内容块数组」（LLMRawMessageContent），string 会触发 Go 反序列化错误，而
    // 用 text 字段则被服务端判为 4001 参数非法。
    let route = resolve_trae_route_meta(&member.tool_id, wire_model);
    let use_v3 = can_use_agent_v3(member) && !has_custom_base;

    // 若该账号近 1 小时内已通过 agent-v3 成功对话，直接优先走 agent-v3，避免每次先白撞一次 4011。
    // 若因外链图片或上传失败返回 Ok(None)，不清空偏好并回退 llm_utils_chat。
    if use_v3 && trae_agent_v3::should_prefer_v3(&member.account_id) {
        if let Some(v3_resp) = trae_agent_v3::send_trae_agent_v3_stream(
            client, member, &token, &identity, ir_req, &route,
        )
        .await?
        {
            if v3_resp.status().is_success() {
                trae_agent_v3::mark_v3_preferred(&member.account_id);
            } else {
                trae_agent_v3::clear_v3_preferred(&member.account_id);
            }
            return Ok(v3_resp);
        }
    }

    let body = build_trae_body_with_route(ir_req, &route)?;

    let url = format!("{host}/api/agent/v3/llm_utils_chat");
    let region = (member.tool_id == "trae_cn" || host.contains("-cn.")).then(|| "CN".to_string());

    // 首轮与「空回合追问」共用同一套请求构造：头必须完全一致（缺一个 IDE 头就被判
    // 参数非法），request_id 每次新建。
    let ctx = TraeRetryCtx {
        client: client.clone(),
        url,
        token: token.clone(),
        device_id: identity.device_id.clone(),
        uid: identity.uid.clone(),
        device_type: identity.device_type.clone(),
        os_version: identity.os_version.clone(),
        device_brand: identity.device_brand.clone(),
        region,
        body: body.clone(),
    };

    let mut resp = send_with_head_timeout(trae_request_builder(&ctx, &body), "Trae ").await?;
    let status = resp.status();
    if !status.is_success() {
        let raw = read_bounded_response_text(resp, "Trae").await?;
        let trimmed = raw.trim();
        let refusal = is_trae_4011_refusal(None, trimmed);
        if use_v3 && refusal {
            if let Ok(Some(v3_resp)) = trae_agent_v3::send_trae_agent_v3_stream(
                client, member, &token, &identity, ir_req, &route,
            )
            .await
            {
                if v3_resp.status().is_success() {
                    trae_agent_v3::mark_v3_preferred(&member.account_id);
                }
                return Ok(v3_resp);
            }
        }
        let code = refusal.then(|| "4011".to_string());
        return Ok(trae_error_response(status.as_u16(), code, trimmed));
    }

    // 预读首帧：Trae 出错也回 HTTP 200 + `event:error`，必须在发出响应头**之前**拦住，
    // 否则状态码改不了，上层的 429 / 鉴权 / 故障转移分支全都走不到。
    let mut reader = privstream::SseBlockReader::default();
    let peek = privstream::peek_upstream_stream(
        &mut resp,
        &mut reader,
        trae_block_error,
        trae_block_is_decisive,
    )
    .await?;
    if let Some((code, msg)) = peek.error {
        let refusal = is_trae_4011_refusal(code.as_deref(), &msg);
        if use_v3 && refusal {
            if let Ok(Some(v3_resp)) = trae_agent_v3::send_trae_agent_v3_stream(
                client, member, &token, &identity, ir_req, &route,
            )
            .await
            {
                if v3_resp.status().is_success() {
                    trae_agent_v3::mark_v3_preferred(&member.account_id);
                }
                return Ok(v3_resp);
            }
        }
        let code = if refusal {
            Some("4011".to_string())
        } else {
            code
        };
        return Ok(trae_error_response(status.as_u16(), code, &msg));
    }
    if peek.eof {
        // 上游可能回一个非 SSE 的纯 JSON 错误体（HTTP 200）
        let plain: String = reader.pending().iter().cloned().collect();
        if let Some((code, msg)) = trae_plain_json_error(&plain) {
            let refusal = is_trae_4011_refusal(code.as_deref(), &msg);
            if use_v3 && refusal {
                if let Ok(Some(v3_resp)) = trae_agent_v3::send_trae_agent_v3_stream(
                    client, member, &token, &identity, ir_req, &route,
                )
                .await
                {
                    if v3_resp.status().is_success() {
                        trae_agent_v3::mark_v3_preferred(&member.account_id);
                    }
                    return Ok(v3_resp);
                }
            }
            let code = if refusal {
                Some("4011".to_string())
            } else {
                code
            };
            return Ok(trae_error_response(status.as_u16(), code, &msg));
        }
    }

    // `tool_choice:"none"` 时不做任何反解：客户端已明确要求不要调用工具
    let tool_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let writer = privstream::TraeStreamWriter::new(&ir_req.model, tool_names);
    let (sink, rx) = privstream::sse_channel();
    // 排障开关：Trae 的 token_usage 事件字段名一直没定死（用量恒记 0），
    // 需要时设 `QWITCH_TRACE_TRAE_RAW=/tmp/trae.sse` 落一份原始 SSE 看清楚。
    // 注意：该文件含完整对话内容，只在本地排障时开。
    let trace_path = std::env::var_os("QWITCH_TRACE_TRAE_RAW")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from);
    tokio::spawn(privstream::run_trae_stream(
        resp,
        reader,
        writer,
        sink,
        Some(ctx),
        trace_path,
        follow_up.cloned(),
    ));
    privstream::sse_response(rx)
}

/// Trae 追问一次所需的上下文（重发请求必须带同一套 IDE 头）。
pub(crate) struct TraeRetryCtx {
    pub(crate) client: reqwest::Client,
    pub(crate) url: String,
    pub(crate) token: String,
    pub(crate) device_id: String,
    pub(crate) uid: String,
    pub(crate) device_type: String,
    pub(crate) os_version: String,
    pub(crate) device_brand: Option<String>,
    pub(crate) region: Option<String>,
    pub(crate) body: Value,
}

fn sanitize_trae_header(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii() && !c.is_ascii_control())
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn default_trae_device_type() -> &'static str {
    if cfg!(target_os = "macos") {
        "mac"
    } else if cfg!(target_os = "windows") {
        "win"
    } else {
        "linux"
    }
}

fn default_trae_os_version() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "windows") {
        "Windows 10"
    } else {
        "Linux"
    }
}

/// 构造一次 Trae 对话请求（首轮与「空回合追问」共用，保证头一致）。
pub(crate) fn trae_request_builder(ctx: &TraeRetryCtx, body: &Value) -> reqwest::RequestBuilder {
    const TRAE_SOLO_CLIENT_VERSION: &str = "0.1.69";
    const TRAE_SOLO_CLIENT_VERSION_CODE: &str = "20260917";

    let device_type = sanitize_trae_header(&ctx.device_type)
        .unwrap_or_else(|| default_trae_device_type().to_string());
    let os_version = sanitize_trae_header(&ctx.os_version)
        .unwrap_or_else(|| default_trae_os_version().to_string());
    let device_brand = ctx.device_brand.as_deref().and_then(sanitize_trae_header);
    let system_type = match device_type.to_ascii_lowercase().as_str() {
        "mac" | "macos" | "darwin" => "macOS",
        "win" | "windows" => "Windows",
        _ => "Linux",
    };
    let device_cpu = if std::env::consts::ARCH == "aarch64" {
        "ARM64"
    } else {
        "x64"
    };

    let mut req = ctx
        .client
        .post(&ctx.url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .header("Authorization", format!("Cloud-IDE-JWT {}", ctx.token))
        .header("X-Cloudide-Token", &ctx.token)
        .header("x-ide-token", &ctx.token)
        .header("x-app-id", "6eefa01c-1036-4c7e-9ca5-d891f63bfcd8")
        // 与 `model_discovery.rs` 保持同一组已验证可用的客户端版本与 version_code 配对，
        // 避免把桌面端 3.4.x 版本号与 SOLO 0.1.69 的 version_code 混拼触发风控。
        .header("x-app-version", TRAE_SOLO_CLIENT_VERSION)
        .header("x-app-version-code", TRAE_SOLO_CLIENT_VERSION_CODE)
        .header("x-ide-version", TRAE_SOLO_CLIENT_VERSION)
        .header("x-ide-version-code", TRAE_SOLO_CLIENT_VERSION_CODE)
        .header("x-ide-version-type", "stable")
        .header("x-device-type", &device_type)
        .header("x-os-version", &os_version)
        .header("x-system-type", system_type)
        .header("x-device-cpu", device_cpu)
        .header("x-request-id", Uuid::new_v4().to_string())
        .json(body);
    if let Some(region) = ctx.region.as_deref().filter(|s| !s.trim().is_empty()) {
        req = req.header("X-User-Region", region);
    }
    if let Some(brand) = device_brand {
        req = req.header("x-device-brand", brand);
    }
    if !ctx.device_id.trim().is_empty() {
        req = req
            .header("x-device-id", &ctx.device_id)
            .header("x-machine-id", &ctx.device_id);
    }
    if !ctx.uid.trim().is_empty() {
        req = req.header("x-uid", &ctx.uid);
    }
    req
}

/// 把 Trae 的错误合成为一个非 2xx 响应，交给上层的 429 / 鉴权 / HttpError 分支处理。
pub(super) fn trae_error_response(
    status: u16,
    code: Option<String>,
    msg: &str,
) -> reqwest::Response {
    let http_status = match code.as_deref() {
        // 4011：Trae 的「requests have exceeded the rate limit」错误码。
        Some("429") | Some("4290") | Some("4011") => reqwest::StatusCode::TOO_MANY_REQUESTS,
        Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
        _ => {
            if (200..300).contains(&status) {
                reqwest::StatusCode::BAD_REQUEST
            } else {
                reqwest::StatusCode::from_u16(status).unwrap_or(reqwest::StatusCode::BAD_GATEWAY)
            }
        }
    };
    let body_bytes = serde_json::to_vec(&json!({
        "error": { "message": msg, "code": code, "type": "trae_error" }
    }))
    .unwrap_or_default();
    synthetic_response(http_status, "application/json", body_bytes)
}

/// 非 SSE 的纯 JSON 错误响应（如网关返回 HTTP 200 但 body 是
/// `{"code":105,"message":"..."}` 或 `{"error":{...}}`）。
pub(super) fn trae_plain_json_error(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return None;
    };
    if !(v.get("error").is_some()
        || (v.get("code").is_some() && v.get("message").is_some() && v.get("content").is_none()))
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
        .unwrap_or("ERR_TRAE_RETURNED_ERROR")
        .to_string();
    Some((code, msg))
}

/// 从 Trae 原生 SSE 文本（或非 2xx / 纯 JSON 错误响应）里提取首个错误的 (code, message)。
pub(super) fn trae_first_error(status: u16, raw: &str) -> Option<(Option<String>, String)> {
    let normalized = raw.replace("\r\n", "\n");
    if !(200..300).contains(&status) {
        if let Ok(v) = serde_json::from_str::<Value>(normalized.trim()) {
            let code = v
                .get("code")
                .or_else(|| v.pointer("/error/code"))
                .map(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| c.to_string())
                })
                .or_else(|| Some(status.to_string()));
            let msg = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| v.get("message").and_then(Value::as_str))
                .unwrap_or_else(|| normalized.trim())
                .chars()
                .take(512)
                .collect();
            return Some((code, msg));
        }
        let msg = normalized.trim();
        let msg = if msg.is_empty() {
            format!("HTTP {status}")
        } else {
            msg.chars().take(512).collect()
        };
        return Some((Some(status.to_string()), msg));
    }
    for block in normalized.split("\n\n") {
        if let Some(err) = trae_block_error(block) {
            return Some(err);
        }
    }
    // 非 SSE 纯 JSON 错误响应
    let trimmed = normalized.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if v.get("error").is_some()
                || (v.get("code").is_some()
                    && v.get("message").is_some()
                    && v.get("content").is_none())
            {
                let code = v.get("code").or_else(|| v.pointer("/error/code")).map(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| c.to_string())
                });
                let msg = v
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| v.get("message").and_then(Value::as_str))
                    .unwrap_or("ERR_TRAE_RETURNED_ERROR")
                    .to_string();
                return Some((code, msg));
            }
        }
    }
    None
}

/// Trae 一轮回答的全部素材（解析与渲染分开，是为了「空回合追问」能复用解析结果）。
#[derive(Debug, Default)]
pub(super) struct TraeTurn {
    /// 正文（`response` / `content` / `delta.content`，已过滤 IDE 自己的进度提示）
    text: String,
    /// 思考增量（`reasoning_content` / `reasoning`）
    reasoning: Vec<String>,
    /// 原生结构化调用（`output.tool_calls` 分片合并后）
    native: Vec<TraeNativeCall>,
    /// OpenAI 语义的结束原因
    finish_reason: String,
    /// 是否见过上游的终止事件（`done` / `response_done` / `stream_done` / `[DONE]`）
    /// 或显式 `finish_reason`。缺终止事件说明上游流被截断，不能当正常收尾交给客户端。
    terminated: bool,
    usage: Option<Value>,
}

impl TraeTurn {
    /// 这一轮是否「什么都没写」：没有正文（或正文只剩调用标记壳）、没有原生调用、
    /// 文本反解也没得出调用。Trae 偶尔只思考就收尾，客户端会判空响应、整轮作废。
    fn is_empty(&self, tool_names: &[String]) -> bool {
        if !self.native.is_empty() {
            return false;
        }
        let split = textcalls::split_text_calls(&self.text, tool_names);
        split.text.trim().is_empty() && split.calls.is_empty()
    }

    /// 追问一轮后接上前一轮的思考，正文/调用/结束原因以新一轮为准。
    fn absorb(&mut self, next: TraeTurn) {
        self.reasoning.extend(next.reasoning);
        self.text = next.text;
        self.native = next.native;
        self.finish_reason = next.finish_reason;
        self.terminated = next.terminated;
        if let Some(next_usage) = next.usage {
            // 追问是独立的上游计费请求：两轮的用量要相加，而不是用第二轮覆盖第一轮，
            // 否则轨迹里的 token 账面少计了第一轮。
            self.usage = Some(match self.usage.take() {
                Some(prev) => merge_trae_usage(&prev, &next_usage),
                None => next_usage,
            });
        }
    }
}

/// 逐事件解析 Trae 原生 SSE。
///
/// 只有 `output`（或无事件名）承载模型增量；`metadata` / `timing_cost` / `extra_info` /
/// `token_usage` / `done` 是控制事件，`extra_info.content` 虽然含全量答案，但它是重复的
/// JSON 串，当正文读会污染输出。
pub(super) fn parse_trae_sse(raw: &str) -> TraeTurn {
    let normalized = raw.replace("\r\n", "\n");
    let mut turn = TraeTurn {
        finish_reason: "stop".to_string(),
        ..Default::default()
    };

    for block in normalized.split("\n\n") {
        let (event, data_line) = trae_event_of(block);
        if data_line.is_empty() {
            continue;
        }
        if data_line == "[DONE]" {
            turn.terminated = true;
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&data_line) else {
            continue;
        };
        // 只有 output 事件承载模型增量；metadata/timing_cost/extra_info/token_usage/done
        // 等控制事件不能当正文读（extra_info.content 是全量答案 JSON，会污染输出）。
        let is_output = event == "output" || event.is_empty();
        if !is_output {
            // 仍处理 usage / finish 控制事件
            if event == "token_usage" {
                if let Some(u) = tokens_of_trae(&v) {
                    turn.usage = Some(u);
                }
            }
            if event == "done" || event == "response_done" || event == "stream_done" {
                turn.terminated = true;
                if let Some(u) = v.get("usage").and_then(tokens_of_trae) {
                    turn.usage = Some(u);
                }
            }
            if let Some(fr) = v.get("finish_reason").and_then(Value::as_str) {
                turn.terminated = true;
                turn.finish_reason = trae_normalize_finish_reason(fr);
            }
            continue;
        }
        // 统一取文本增量：response / content / delta.content / delta(字符串)
        let parts = trae_event_parts(&v);
        if let Some(r) = parts.reasoning {
            turn.reasoning.push(r);
        }
        if !parts.text.is_empty() && !trae_is_ide_progress(&parts.text) {
            turn.text.push_str(&parts.text);
        }
        if !parts.tool_calls.is_empty() {
            merge_trae_native_calls(&mut turn.native, &parts.tool_calls);
        }
        if let Some(u) = v.get("usage").and_then(tokens_of_trae) {
            turn.usage = Some(u);
        }
        if let Some(fr) = v.get("finish_reason").and_then(Value::as_str) {
            turn.terminated = true;
            turn.finish_reason = trae_normalize_finish_reason(fr);
        }
    }
    turn
}

/// 从一个 SSE 事件块里取出 `event:` 与 `data:`。
///
/// 取值规则与整段解析完全一致：同名出现时以最后一个为准。
pub(super) fn trae_event_of(block: &str) -> (String, String) {
    let mut event = String::new();
    let mut data_line = String::new();
    for line in block.lines() {
        if let Some(ev) = line.strip_prefix("event:") {
            event = ev.trim().to_string();
        } else if let Some(d) = line.strip_prefix("data:") {
            data_line = d.trim().to_string();
        }
    }
    (event, data_line)
}

/// Trae 一个 `output` 事件里的增量素材。
pub(super) struct TraeEventParts {
    /// 正文增量
    pub(super) text: String,
    /// 思考增量
    pub(super) reasoning: Option<String>,
    /// 原生工具调用分片
    pub(super) tool_calls: Vec<Value>,
}

/// 从一个 Trae 事件体里取出正文 / 思考 / 原生调用分片。
///
/// 逐帧路径（`privstream`）与整段路径（`parse_trae_sse`）共用这一套字段语义，
/// 否则两条路径会读出不同的正文。
pub(super) fn trae_event_parts(v: &Value) -> TraeEventParts {
    // 统一取文本增量：response / content / delta.content / delta(字符串)
    let delta_obj = v.get("delta").cloned().unwrap_or(Value::Null);
    let reasoning = [
        v.get("reasoning_content"),
        v.get("reasoning"),
        delta_obj.get("reasoning_content"),
        delta_obj.get("reasoning"),
    ]
    .into_iter()
    .flatten()
    .find_map(|x| x.as_str().filter(|s| !s.is_empty()).map(str::to_string));
    let text = v
        .get("response")
        .and_then(Value::as_str)
        .or_else(|| v.get("content").and_then(Value::as_str))
        .or_else(|| delta_obj.get("content").and_then(Value::as_str))
        .or_else(|| v.get("delta").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let tool_calls = v
        .get("tool_calls")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    TraeEventParts {
        text,
        reasoning,
        tool_calls,
    }
}

/// IDE 自己的进度提示不是模型正文，不能当回复内容下发。
pub(super) fn trae_is_ide_progress(text: &str) -> bool {
    text.starts_with("Building prompt:") || text.starts_with("Completed building prompt")
}

/// 把上游的结束原因归一成 OpenAI 语义。
pub(super) fn trae_normalize_finish_reason(fr: &str) -> String {
    match fr.to_lowercase().as_str() {
        "length" | "max_tokens" | "max_output_tokens" | "max_length" => "length".to_string(),
        "content_filter" | "sensitive" => "content_filter".to_string(),
        _ => "stop".to_string(),
    }
}

/// 从一个 Trae 原生 SSE 事件块里识别错误事件。
///
/// 逐帧路径要在发出响应头**之前**拦住错误（Trae 出错也回 HTTP 200 + `event:error`），
/// 否则状态码改不了，客户端只能看到一个「成功但没内容」的响应。
pub(super) fn trae_block_error(block: &str) -> Option<(Option<String>, String)> {
    let (event, data_line) = trae_event_of(block);
    if data_line.is_empty() || data_line == "[DONE]" {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(&data_line) else {
        return None;
    };
    let is_error = event == "error"
        || (v.get("code").is_some() && v.get("message").is_some() && v.get("content").is_none());
    if !is_error {
        return None;
    }
    let code = v.get("code").map(|c| {
        c.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| c.to_string())
    });
    let msg = v
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("ERR_TRAE_RETURNED_ERROR")
        .to_string();
    Some((code, msg))
}

/// 这个事件块是否「有内容或出错」：预读时据此判断能否开始下发。
pub(super) fn trae_block_is_decisive(block: &str) -> bool {
    let (event, data_line) = trae_event_of(block);
    if data_line.is_empty() {
        return false;
    }
    if data_line == "[DONE]" {
        return true;
    }
    match event.as_str() {
        // 无事件名的 SSE 按 output 处理
        "" | "output" | "error" | "done" | "response_done" | "stream_done" => true,
        _ => false,
    }
}

/// 把解析结果渲染成 OpenAI `chat.completion.chunk` SSE：role → 思考/正文 → 调用 →
/// 带 usage 的收尾帧 → `[DONE]`。
///
/// 正文里写出来的工具调用（DSML / `<tool_call>`）在这里读成结构化 `tool_calls`：
/// 客户端只认结构，不转换就会把标记当正文显示（见 `textcalls` 模块）。
pub(super) fn render_trae_turn(turn: TraeTurn, model: &str, tool_names: &[String]) -> String {
    let id = format!(
        "chatcmpl-trae-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    );
    let created = chrono::Utc::now().timestamp();
    let mut out = String::new();
    let mut finish_reason = turn.finish_reason.clone();
    let push_chunk =
        |out: &mut String, delta: Value, finish: Option<&str>, usage: &Option<Value>| {
            let mut payload = json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
            });
            if let Some(u) = usage {
                payload["usage"] = u.clone();
            }
            out.push_str("data: ");
            out.push_str(&payload.to_string());
            out.push_str("\n\n");
        };
    let split = textcalls::split_text_calls(&turn.text, tool_names);
    let no_usage: Option<Value> = None;
    push_chunk(
        &mut out,
        json!({ "role": "assistant", "content": "" }),
        None,
        &no_usage,
    );
    for r in turn.reasoning {
        push_chunk(&mut out, json!({ "reasoning_content": r }), None, &no_usage);
    }
    if !split.text.is_empty() {
        push_chunk(&mut out, json!({ "content": split.text }), None, &no_usage);
    }
    if turn.native.is_empty() {
        if !split.calls.is_empty() {
            // 与 OpenAI 流式工具调用同形：首帧给 id/name，次帧给 arguments
            for (i, call) in split.calls.iter().enumerate() {
                let call_id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                push_chunk(
                    &mut out,
                    json!({ "tool_calls": [{
                        "index": i,
                        "id": call_id,
                        "type": "function",
                        "function": { "name": call.name, "arguments": "" },
                    }]}),
                    None,
                    &no_usage,
                );
                push_chunk(
                    &mut out,
                    json!({ "tool_calls": [{
                        "index": i,
                        "function": { "arguments": call.arguments },
                    }]}),
                    None,
                    &no_usage,
                );
            }
            if !matches!(finish_reason.as_str(), "length" | "content_filter") {
                finish_reason = "tool_calls".to_string();
            }
        }
    } else {
        // 原生调用优先：`split.text` 已把正文里的 DSML 剥掉，此时再按文本反解
        // 只会和原生通道重复下发同一次调用
        for (i, call) in turn.native.iter().enumerate() {
            if call.name.is_empty() {
                continue;
            }
            let index = call.index.unwrap_or(i as u64);
            let call_id = if call.id.is_empty() {
                format!("call_{}", &Uuid::new_v4().simple().to_string()[..12])
            } else {
                call.id.clone()
            };
            let name = declared_tool_name(tool_names, &call.name);
            push_chunk(
                &mut out,
                json!({ "tool_calls": [{
                    "index": index,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": "" },
                }]}),
                None,
                &no_usage,
            );
            push_chunk(
                &mut out,
                json!({ "tool_calls": [{
                    "index": index,
                    "function": { "arguments": call.arguments },
                }]}),
                None,
                &no_usage,
            );
        }
        if !matches!(finish_reason.as_str(), "length" | "content_filter") {
            finish_reason = "tool_calls".to_string();
        }
    }
    // 结束帧
    let mut end = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{ "index": 0, "delta": {}, "finish_reason": finish_reason }],
    });
    if let Some(u) = &turn.usage {
        end["usage"] = u.clone();
    }
    out.push_str("data: ");
    out.push_str(&end.to_string());
    out.push_str("\n\n");
    out.push_str("data: [DONE]\n\n");
    out
}

#[cfg(test)]
pub(super) fn trae_sse_to_openai(
    raw: &str,
    model: &str,
    _wire_model: &str,
    tool_names: &[String],
) -> String {
    render_trae_turn(parse_trae_sse(raw), model, tool_names)
}

/// Trae 原生工具调用的一条累积记录（`data.tool_calls` 分片合并后）。
#[derive(Debug, Default, Clone)]
pub(super) struct TraeNativeCall {
    pub(super) index: Option<u64>,
    pub(super) id: String,
    pub(super) name: String,
    pub(super) arguments: String,
}

/// 把 `output` 事件里的 `tool_calls` 分片合并成完整调用。
///
/// Trae 只在首片带 `id`/`type`/`name`，后续片只带 `arguments` 的新增片段；换模型时
/// 参数也可能按「到目前为止的全量」重复下发。两种形态都要吃得下，否则参数会被拼成
/// 两截 JSON，或被覆盖成最后一片。
pub(super) fn merge_trae_native_calls(acc: &mut Vec<TraeNativeCall>, frames: &[Value]) {
    for frame in frames {
        if !frame.is_object() {
            continue;
        }
        // 参考实现（opencode-trae-auth）用的是 `function_call`，OpenAI 形状是
        // `function`；同一份代码里两种都要认
        let function = frame
            .get("function")
            .or_else(|| frame.get("function_call"))
            .unwrap_or(frame);
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| frame.get("tool_name").and_then(Value::as_str))
            .unwrap_or("");
        let arguments = match function.get("arguments") {
            Some(Value::String(s)) => s.clone(),
            Some(v @ Value::Object(_)) => v.to_string(),
            _ => String::new(),
        };
        let id = frame.get("id").and_then(Value::as_str).unwrap_or("");
        let index = frame.get("index").and_then(Value::as_u64);
        // 空片（Trae 会补一帧全是空串的收尾）没有信息量
        if name.is_empty() && id.is_empty() && arguments.is_empty() && index.is_none() {
            continue;
        }
        let slot = if id.is_empty() {
            None
        } else {
            acc.iter().position(|c| c.id == id)
        }
        .or_else(|| index.and_then(|i| acc.iter().position(|c| c.index == Some(i))))
        // 仅当既无 id 也无 index 时，才按纯参片段归给最后一条还没写完的调用
        .or_else(|| {
            if id.is_empty() && index.is_none() {
                acc.iter().rposition(|c| !is_complete_json(&c.arguments))
            } else {
                None
            }
        });
        let Some(at) = slot else {
            if name.is_empty() {
                continue; // 首片（带名字的那片）丢了，无从归属
            }
            acc.push(TraeNativeCall {
                index,
                id: id.to_string(),
                name: name.to_string(),
                arguments,
            });
            continue;
        };
        let call = &mut acc[at];
        if call.id.is_empty() && !id.is_empty() {
            call.id = id.to_string();
        }
        if call.index.is_none() {
            call.index = index;
        }
        // 名字同样按「增量还是全量」处理：以已有名字开头视为同一名字更完整的快照
        if !name.is_empty()
            && (call.name.is_empty() || (name.starts_with(&call.name) && name != call.name))
        {
            call.name = name.to_string();
        }
        merge_trae_arguments(&mut call.arguments, &arguments);
    }
}

pub(super) fn merge_trae_arguments(accumulated: &mut String, next: &str) {
    merge_tool_arguments(accumulated, next);
}

/// 把两轮 Trae 用量相加（追问是独立计费请求）。
///
/// 只累加约定字段：`prompt_tokens` / `completion_tokens` / `total_tokens`，
/// 以及出现过的缓存分项（`cache_read_input_tokens` / `cache_creation_input_tokens`）；
/// 其余字段以新一轮为准（数值累加，非数值保留 `next`）。
fn merge_trae_usage(prev: &Value, next: &Value) -> Value {
    let mut merged = next.clone();
    if let (Some(p), Some(n)) = (prev.as_object(), merged.as_object_mut()) {
        for (key, value) in p {
            if let Some(nv) = value.as_u64() {
                let summed = nv.saturating_add(n.get(key).and_then(Value::as_u64).unwrap_or(0));
                n.insert(key.clone(), json!(summed));
            }
        }
    }
    merged
}

pub(super) fn tokens_of_trae(u: &Value) -> Option<Value> {
    // Trae 不同模型/版本给的是 prompt/completion，也可能是 input/output
    let num_opt = |keys: &[&str]| -> Option<u64> {
        keys.iter().find_map(|k| u.get(*k).and_then(Value::as_u64))
    };
    let ptr_opt = |ptrs: &[&str]| -> Option<u64> {
        ptrs.iter()
            .find_map(|p| u.pointer(p).and_then(Value::as_u64))
    };
    let prompt = num_opt(&[
        "prompt_tokens",
        "input_tokens",
        "promptTokens",
        "inputTokens",
    ])
    .unwrap_or(0);
    let completion = num_opt(&[
        "completion_tokens",
        "output_tokens",
        "completionTokens",
        "outputTokens",
    ])
    .unwrap_or(0);
    if prompt == 0 && completion == 0 {
        return None;
    }
    let total = num_opt(&["total_tokens", "totalTokens"]).unwrap_or(0);
    let total = if total == 0 {
        prompt + completion
    } else {
        total
    };
    let mut out = json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": total,
    });
    // 缓存字段只要上游出现过就原样透传（哪怕值为 0），让下游区分
    // 「实测 0 命中」与「上游未返回缓存分项」。
    let cache_read_opt = num_opt(&[
        "cache_read_input_tokens",
        "cached_tokens",
        "cacheReadInputTokens",
        "cache_read_tokens",
        "prompt_cache_hit_tokens",
    ])
    .or_else(|| {
        ptr_opt(&[
            "/prompt_tokens_details/cached_tokens",
            "/input_tokens_details/cached_tokens",
        ])
    });
    if let Some(cache_read) = cache_read_opt {
        out["cache_read_input_tokens"] = json!(cache_read);
        out["prompt_tokens_details"] = json!({ "cached_tokens": cache_read });
    }
    if let Some(cache_write) = num_opt(&[
        "cache_creation_input_tokens",
        "cacheCreationInputTokens",
        "cache_write_tokens",
    ]) {
        out["cache_creation_input_tokens"] = json!(cache_write);
    }
    if let Some(reasoning) = num_opt(&["reasoning_tokens", "reasoningTokens"]).or_else(|| {
        ptr_opt(&[
            "/completion_tokens_details/reasoning_tokens",
            "/output_tokens_details/reasoning_tokens",
        ])
    }) {
        if reasoning > 0 {
            out["completion_tokens_details"] = json!({ "reasoning_tokens": reasoning });
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absorb_sums_usage_across_empty_turn_retry() {
        let mut first = TraeTurn {
            usage: tokens_of_trae(&json!({
                "prompt_tokens": 100,
                "completion_tokens": 5
            })),
            ..Default::default()
        };
        let second = TraeTurn {
            usage: tokens_of_trae(&json!({
                "prompt_tokens": 120,
                "completion_tokens": 8
            })),
            ..Default::default()
        };
        first.absorb(second);
        let u = first.usage.expect("merged usage");
        assert_eq!(u["prompt_tokens"], 220);
        assert_eq!(u["completion_tokens"], 13);
        assert_eq!(u["total_tokens"], 233);
    }

    #[test]
    fn tokens_of_trae_preserves_cache_presence_and_aliases() {
        let absent = tokens_of_trae(&json!({
            "prompt_tokens": 100,
            "completion_tokens": 5
        }))
        .unwrap();
        assert!(absent.get("cache_read_input_tokens").is_none());

        let zero = tokens_of_trae(&json!({
            "prompt_tokens": 100,
            "completion_tokens": 5,
            "prompt_cache_hit_tokens": 0
        }))
        .unwrap();
        assert_eq!(zero["cache_read_input_tokens"], json!(0));
        let usage = super::super::ir::extract_usage_from_value(
            &json!({ "usage": zero }),
            crate::domain::WireProtocolKind::OpenaiChat,
        )
        .unwrap();
        assert!(usage.cache_reported);

        let nested = tokens_of_trae(&json!({
            "prompt_tokens": 100,
            "completion_tokens": 5,
            "prompt_tokens_details": { "cached_tokens": 40 }
        }))
        .unwrap();
        assert_eq!(nested["cache_read_input_tokens"], json!(40));
    }

    #[test]
    fn merge_trae_native_calls_keeps_parallel_calls_separate_while_first_json_incomplete() {
        let mut acc: Vec<TraeNativeCall> = Vec::new();
        let frames = vec![
            json!({ "index": 0, "id": "call_1", "name": "read_file", "arguments": "{\"path\":" }),
            json!({ "index": 1, "id": "call_2", "name": "list_dir", "arguments": "{\"dir\":\"src\"}" }),
            json!({ "index": 0, "id": "call_1", "arguments": "\"a.rs\"}" }),
        ];
        merge_trae_native_calls(&mut acc, &frames);
        assert_eq!(acc.len(), 2);
        assert_eq!(acc[0].id, "call_1");
        assert_eq!(acc[0].name, "read_file");
        assert_eq!(acc[0].arguments, "{\"path\":\"a.rs\"}");
        assert_eq!(acc[1].id, "call_2");
        assert_eq!(acc[1].name, "list_dir");
        assert_eq!(acc[1].arguments, "{\"dir\":\"src\"}");
    }
}
