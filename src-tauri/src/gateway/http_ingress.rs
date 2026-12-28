//! 网关的 HTTP 接入层：连接级读写、请求解析与分发。
//!
//! 这里只负责「把一个 TCP 连接变成一次网关调用」：限长读请求行 / 头 / 体（chunked 也吃）、
//! 按路径分发到 `/v1/chat/completions`、`/v1/messages`、`/v1/responses`、`/v1/models` 与
//! Codex 自登录转发，再把上游结果写回客户端。路由、鉴权、调度与上游发送仍在 `mod.rs`。

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use super::codex_signin::{forward_codex_own_signin_request, resolve_codex_own_auth};
use super::db_blocking::{db_best_effort, db_call};
use super::io_frames::{read_bounded_response_text, write_http_response};
use super::ir::{
    collect_tool_arg_parse_failures, declared_tool_names, parse_anthropic_messages_request,
    parse_openai_chat_request, parse_openai_responses_request, to_anthropic_messages_response,
    to_anthropic_messages_sse, to_openai_chat_response, to_openai_chat_sse,
    to_openai_responses_response, to_openai_responses_sse, tool_calls_disabled, IrPart, IrRequest,
    IrResponse, IrRole, ToolArgParseFailure,
};
use super::relay::{
    relay_anthropic_to_openai_chat, relay_anthropic_to_responses, relay_openai_chat_to_anthropic,
    relay_openai_chat_to_responses,
};
use super::routing::{
    cool_unusable_account, infer_trace_tool_id, now_local_hms, rate_limit_cooldown_secs,
    record_session_affinity, resolve_target_pool_and_model, scoped_affinity_session_key,
    unmatched_model_body, COOLDOWN_GRACE_MS,
};
use super::scheduler::{select_candidates_for_request_with_override, RequestFeatures};
use super::upstream_call::{
    call_upstream_member, parse_upstream_response_body, relay_sse_stream, wait_for_cancel,
};
use super::upstream_classify::{
    auth_expired_reason, is_account_unusable_message, is_auth_expired_response,
    is_concurrency_limit_response, is_doubao_moderation_block, is_model_scoped_rate_limit,
    is_risk_challenge_response, is_risk_challenge_stream_message, is_session_cap_body,
    is_transient_transport_error, normalize_success_body_error, redact_upstream_body,
};
use super::upstream_send::send_upstream_stream;
use super::urlguard::is_valid_loopback_host;
use super::{priv_streaming_enabled, spawn_auth_patch_sink, FollowUpTracker, GatewayRuntime};
use super::{reasoning, textguard};
use crate::adapter::ToolAdapter;
use crate::agent_wiring::{agent_id_from_token, agent_id_str_from_token};
use crate::domain::{
    compute_ingress_exposed_models, resolve_vendor_wire_model_id,
    upstream_model_protocol_for_incoming, AccountPool, AgentId, PoolMember, RoutingAttempt,
    RoutingAttemptOutcome, RoutingTraceItem, RoutingTraceStatus, TargetAgentId, WireProtocolKind,
};
use crate::storage::QwitchDatabase;

pub(super) const MAX_HEADER_BYTES: usize = 64 * 1024;
pub(super) const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
pub(super) const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
pub(super) const CONN_READ_TIMEOUT_SECS: u64 = 30;
/// 整个请求头读取阶段的总时限：逐行超时无法防慢速滴灌（Slowloris）占用连接并发许可。
pub(super) const HEADER_READ_TOTAL_TIMEOUT_SECS: u64 = 30;
/// 整个请求体（含 chunked）读取的总时限：逐次读超时只能防单次静默，
/// 已鉴权的慢速客户端仍可用极慢分片长期占住连接并发许可。
pub(super) const BODY_READ_TOTAL_TIMEOUT_SECS: u64 = 120;

/// 按优先级提取稳定会话亲和键：
/// 1. 显式会话请求头：`x-conversation-id` / `x-session-id` / `session_id` /
///    `conversation_id`（Codex）/ `x-opencode-session` / `x-session-affinity`
/// 2. 请求体 `prompt_cache_key`（Codex / OpenAI Responses）
/// 3. 请求体 `conversation`（字符串或 `{ "id": "..." }` 对象）
/// 4. 请求体 `metadata.session_id` / `metadata.conversation_id`（含 camelCase 变体）
/// 5. 请求体 `metadata.user_id`（Claude Code 携带 `session_<uuid>`）
pub(super) fn extract_session_key(
    headers: &HashMap<String, String>,
    body: &Value,
) -> Option<String> {
    let non_empty = |s: &str| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };
    const SESSION_HEADERS: &[&str] = &[
        "x-conversation-id",
        "x-session-id",
        "session_id",
        "conversation_id",
        "x-opencode-session",
        "x-session-affinity",
    ];
    for name in SESSION_HEADERS {
        if let Some(v) = headers.get(*name).and_then(|s| non_empty(s)) {
            return Some(v);
        }
    }
    if let Some(v) = body
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .and_then(non_empty)
    {
        return Some(v);
    }
    if let Some(conv) = body.get("conversation") {
        let conv_id = conv
            .as_str()
            .or_else(|| conv.get("id").and_then(Value::as_str))
            .and_then(non_empty);
        if let Some(v) = conv_id {
            return Some(v);
        }
    }
    for ptr in [
        "/metadata/session_id",
        "/metadata/sessionId",
        "/metadata/conversation_id",
        "/metadata/conversationId",
    ] {
        if let Some(v) = body
            .pointer(ptr)
            .and_then(Value::as_str)
            .and_then(non_empty)
        {
            return Some(v);
        }
    }
    if let Some(uid) = body
        .pointer("/metadata/user_id")
        .and_then(Value::as_str)
        .and_then(non_empty)
    {
        if let Some(idx) = uid.find("session_") {
            return Some(uid[idx..].to_string());
        }
        return Some(uid);
    }
    None
}

/// 剥离 `<system-reminder>...</system-reminder>` 动态注入片段，避免会话指纹随上下文抖动。
fn strip_system_reminders(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<system-reminder>") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start..].find("</system-reminder>") {
            rest = &rest[start + end + "</system-reminder>".len()..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// 当客户端未携带任何显式会话头/标识时，基于稳定对话前缀派生确定性指纹。
///
/// 哈希维度：
/// - `caller_agent_id` 与首条非空用户文本（剥离 `<system-reminder>`）；
/// - 首条用户文本之前/同条消息里的图片输入（媒体类型 + URL 或 base64 内容），
///   让「同首句、不同截图」的两个会话不会撞到同一账号；
/// - 请求体里跨轮稳定的会话特征：`user`、`safety_identifier` 与 `metadata`
///   （键排序后规范化哈希）。`metadata.user_id` 等显式会话字段已在上层
///   `extract_session_key` 命中，不会走到这里。
///
/// 不纳入易变的 `system_prompt`（时间戳 / git 状态 / 打开文件）与逐轮增长的
/// `messages`，避免多轮漂移。首条非空用户文本 < 12 字符时统一返回 `None`，
/// 保证第 1 轮与后续轮判定一致不跳变。
pub(super) fn derive_conversation_fingerprint(
    caller_agent_id: &str,
    ir_req: &IrRequest,
) -> Option<String> {
    let mut first_user_text: Option<String> = None;
    let mut image_parts: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    for m in ir_req.messages.iter().filter(|m| m.role == IrRole::User) {
        for p in &m.parts {
            if let IrPart::Image {
                media_type,
                data_base64,
                url,
            } = p
            {
                image_parts.push((media_type.clone(), data_base64.clone(), url.clone()));
            }
        }
        let joined = m
            .parts
            .iter()
            .filter_map(|p| match p {
                IrPart::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("");
        let cleaned = strip_system_reminders(&joined);
        let trimmed = cleaned.trim();
        if !trimmed.is_empty() {
            first_user_text = Some(trimmed.to_string());
            break;
        }
    }
    let first_user_text = first_user_text?;
    if first_user_text.chars().count() < 12 {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(caller_agent_id.as_bytes());
    hasher.update(b"\0");
    hasher.update(first_user_text.as_bytes());
    for (media_type, data_base64, url) in &image_parts {
        hasher.update(b"\0img\0");
        hasher.update(media_type.as_bytes());
        if let Some(url) = url {
            hasher.update(b"\0url\0");
            hasher.update(url.as_bytes());
        }
        if let Some(data) = data_base64 {
            hasher.update(b"\0data\0");
            hasher.update(data.as_bytes());
        }
    }
    if let Some(body) = ir_req.raw_body.as_ref() {
        for key in ["user", "safety_identifier"] {
            if let Some(v) = body
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                hasher.update(b"\0");
                hasher.update(key.as_bytes());
                hasher.update(b"\0");
                hasher.update(v.as_bytes());
            }
        }
        if let Some(meta) = body.get("metadata").and_then(Value::as_object) {
            // 只纳入有跨轮稳定契约的元数据字段；request_id / timestamp 等逐请求字段
            // 若参与哈希会让同一会话每轮换指纹，反而打掉账号亲和与上游 session_id。
            const STABLE_METADATA_KEYS: &[&str] = &[
                "session_id",
                "sessionId",
                "conversation_id",
                "conversationId",
                "thread_id",
                "threadId",
                "user_id",
                "account_id",
            ];
            let mut stable: Vec<(&String, &Value)> = meta
                .iter()
                .filter(|(k, _)| STABLE_METADATA_KEYS.contains(&k.as_str()))
                .collect();
            if !stable.is_empty() {
                stable.sort_by(|a, b| a.0.cmp(b.0));
                hasher.update(b"\0metadata\0");
                for (key, value) in stable {
                    hasher.update((key.len() as u64).to_be_bytes());
                    hasher.update(key.as_bytes());
                    hasher.update(b":");
                    hash_json_canonical(&mut hasher, value);
                }
            }
        }
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(19);
    out.push_str("fp_");
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Some(out)
}

/// 键排序后的规范化 JSON 哈希，避免对象键顺序不同导致指纹漂移。
fn hash_json_canonical(hasher: &mut Sha256, value: &Value) {
    match value {
        Value::Null => {
            hasher.update(b"n");
        }
        Value::Bool(b) => {
            hasher.update(b"b");
            hasher.update([u8::from(*b)]);
        }
        Value::Number(n) => {
            hasher.update(b"#");
            hasher.update(n.to_string().as_bytes());
        }
        Value::String(s) => {
            hasher.update(b"s");
            hasher.update((s.len() as u64).to_be_bytes());
            hasher.update(s.as_bytes());
        }
        Value::Array(items) => {
            hasher.update(b"[");
            for item in items {
                hash_json_canonical(hasher, item);
            }
            hasher.update(b"]");
        }
        Value::Object(map) => {
            hasher.update(b"{");
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for key in keys {
                hasher.update((key.len() as u64).to_be_bytes());
                hasher.update(key.as_bytes());
                hasher.update(b":");
                hash_json_canonical(hasher, &map[key]);
            }
            hasher.update(b"}");
        }
    }
}

pub(super) fn conn_read_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(CONN_READ_TIMEOUT_SECS)
}

pub(super) fn conn_timeout_err() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "connection read timeout")
}

pub(super) async fn read_exact_incremental<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    target: &mut Vec<u8>,
    len: usize,
) -> std::io::Result<()> {
    let mut remaining = len;
    let mut tmp = [0u8; 8192];
    while remaining > 0 {
        let to_read = remaining.min(tmp.len());
        let n = tokio::time::timeout(conn_read_timeout(), reader.read(&mut tmp[..to_read]))
            .await
            .map_err(|_| conn_timeout_err())??;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected eof while reading request body",
            ));
        }
        target.extend_from_slice(&tmp[..n]);
        remaining -= n;
    }
    Ok(())
}

/// `read_line_capped` 的错误：`TooLong` 由调用方映射为对应 HTTP 响应码（414/431）。
pub(super) enum ReadLineError {
    Io(std::io::Error),
    TooLong,
}

/// 单行限量读取。`read_line` 会先把整行（无长度上限）读进内存、之后调用方才检查
/// 总量上限——一条不带换行的超长行可以在检查生效前把内存撑爆（防护形同虚设，
/// 本机任意进程无需令牌即可触发）。这里用 `take(cap + 1)` 限量读取，超限即报错。
pub(super) async fn read_line_capped(
    reader: &mut BufReader<&mut TcpStream>,
    cap: usize,
    out: &mut String,
) -> Result<usize, ReadLineError> {
    let mut raw: Vec<u8> = Vec::with_capacity(256);
    let mut taken = (&mut *reader).take((cap + 1) as u64);
    let n = tokio::time::timeout(conn_read_timeout(), taken.read_until(b'\n', &mut raw))
        .await
        .map_err(|_| ReadLineError::Io(conn_timeout_err()))?
        .map_err(ReadLineError::Io)?;
    if raw.len() > cap {
        return Err(ReadLineError::TooLong);
    }
    out.push_str(&String::from_utf8_lossy(&raw));
    Ok(n)
}

/// 读取 `Transfer-Encoding: chunked` 请求体，带总大小上限与逐块读超时。
pub(super) async fn read_chunked_body(
    reader: &mut BufReader<&mut TcpStream>,
) -> std::io::Result<Vec<u8>> {
    let mut body: Vec<u8> = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = match read_line_capped(reader, 1024, &mut size_line).await {
            Ok(n) => n,
            Err(ReadLineError::TooLong) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "chunk size line too long",
                ));
            }
            Err(ReadLineError::Io(e)) => return Err(e),
        };
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected eof while reading chunked request body",
            ));
        }
        let size_str = size_line.trim().split(';').next().unwrap_or("").trim();
        if size_str.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "empty chunk size",
            ));
        }
        let size = usize::from_str_radix(size_str, 16).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid chunk size")
        })?;
        if size == 0 {
            break;
        }
        if body.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunked body exceeds limit",
            ));
        }
        read_exact_incremental(reader, &mut body, size).await?;
        let mut crlf = [0u8; 2];
        tokio::time::timeout(conn_read_timeout(), reader.read_exact(&mut crlf))
            .await
            .map_err(|_| conn_timeout_err())??;
        if crlf != *b"\r\n" {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid chunk terminator",
            ));
        }
    }
    Ok(body)
}

pub(super) async fn handle_http_connection(
    mut stream: TcpStream,
    runtime: Arc<GatewayRuntime>,
    db: Arc<QwitchDatabase>,
    master_key: [u8; 32],
    _adapters: Arc<HashMap<String, Arc<dyn ToolAdapter>>>,
    mut conn_permit: Option<OwnedSemaphorePermit>,
    conn_sem: Option<Arc<Semaphore>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut request_line = String::new();
    let n = match read_line_capped(&mut reader, MAX_REQUEST_LINE_BYTES, &mut request_line).await {
        Ok(n) => n,
        Err(ReadLineError::TooLong) => {
            return write_http_response(
                stream_from_reader(reader),
                "414 URI Too Long",
                "application/json",
                br#"{"error":"Request line too long"}"#,
                &[],
            )
            .await;
        }
        Err(ReadLineError::Io(e)) => return Err(e),
    };
    if n == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain",
            b"Bad Request",
            &[],
        )
        .await;
    }
    let method = parts[0].to_string();
    let full_target = parts[1];
    let (path, _query_str) = match full_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (full_target.to_string(), ""),
    };

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut content_len: usize = 0;
    let mut seen_content_length = false;
    let mut seen_host = false;
    let mut seen_transfer_encoding = false;
    let mut sec_fetch_cross_site = false;
    let mut header_bytes = request_line.len();
    let header_err_resp: Option<(&'static str, &'static [u8])> = match tokio::time::timeout(
        std::time::Duration::from_secs(HEADER_READ_TOTAL_TIMEOUT_SECS),
        async {
            loop {
                let mut line = String::new();
                let n = match read_line_capped(&mut reader, MAX_HEADER_BYTES, &mut line).await {
                    Ok(n) => n,
                    Err(ReadLineError::TooLong) => {
                        return Ok(Some((
                            "431 Request Header Fields Too Large",
                            br#"{"error":"Headers too large"}"#.as_slice(),
                        )));
                    }
                    Err(ReadLineError::Io(e)) => return Err(e),
                };
                if n == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "unexpected eof while reading request headers",
                    ));
                }
                header_bytes += n;
                if header_bytes > MAX_HEADER_BYTES {
                    return Ok(Some((
                        "431 Request Header Fields Too Large",
                        br#"{"error":"Headers too large"}"#.as_slice(),
                    )));
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    // 仅在此处解析单条 header；TE+CL 冲突在循环结束后统一拒为 400。
                    let key = k.trim().to_ascii_lowercase();
                    let val = v.trim().to_string();
                    if key == "host" {
                        if seen_host {
                            return Ok(Some((
                                "400 Bad Request",
                                br#"{"error":"Duplicate Host header"}"#.as_slice(),
                            )));
                        }
                        seen_host = true;
                    } else if key == "transfer-encoding" {
                        if seen_transfer_encoding {
                            return Ok(Some((
                                "400 Bad Request",
                                br#"{"error":"Duplicate Transfer-Encoding header"}"#.as_slice(),
                            )));
                        }
                        seen_transfer_encoding = true;
                    } else if key == "sec-fetch-site" && val.eq_ignore_ascii_case("cross-site") {
                        sec_fetch_cross_site = true;
                    } else if key == "content-length" {
                        if seen_content_length {
                            return Ok(Some((
                                "400 Bad Request",
                                br#"{"error":"Duplicate Content-Length"}"#.as_slice(),
                            )));
                        }
                        seen_content_length = true;
                        let Ok(parsed) = val.parse::<usize>() else {
                            return Ok(Some((
                                "400 Bad Request",
                                br#"{"error":"Invalid Content-Length"}"#.as_slice(),
                            )));
                        };
                        content_len = parsed;
                    }
                    headers.insert(key, val);
                }
            }
            Ok::<_, std::io::Error>(None)
        },
    )
    .await
    {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            return write_http_response(
                stream_from_reader(reader),
                "408 Request Timeout",
                "application/json",
                br#"{"error":"Request headers timeout"}"#,
                &[],
            )
            .await;
        }
    };
    if let Some((status, body)) = header_err_resp {
        return write_http_response(
            stream_from_reader(reader),
            status,
            "application/json",
            body,
            &[],
        )
        .await;
    }

    // 防环保护：拒绝带有 X-Qwitch-Hop 的递归自调用（例如自定义 API 资产误配成网关自身地址）。
    if headers.contains_key("x-qwitch-hop") {
        return write_http_response(
            stream_from_reader(reader),
            "508 Loop Detected",
            "application/json",
            br#"{"error":"Recursive gateway loop detected"}"#,
            &[],
        )
        .await;
    }

    if seen_transfer_encoding && seen_content_length {
        return write_http_response(
            stream_from_reader(reader),
            "400 Bad Request",
            "application/json",
            br#"{"error":"Conflicting Transfer-Encoding and Content-Length"}"#,
            &[],
        )
        .await;
    }

    // 环回安全校验：防 DNS Rebinding 与浏览器跨站注入
    let host_hdr = headers.get("host").map(String::as_str).unwrap_or("");
    if !is_valid_loopback_host(host_hdr) {
        return write_http_response(
            stream_from_reader(reader),
            "403 Forbidden",
            "application/json",
            br#"{"error":"Invalid Host header"}"#,
            &[],
        )
        .await;
    }
    let has_browser_origin = headers.contains_key("origin");
    if has_browser_origin || sec_fetch_cross_site {
        return write_http_response(
            stream_from_reader(reader),
            "403 Forbidden",
            "application/json",
            br#"{"error":"Browser cross-origin blocked"}"#,
            &[],
        )
        .await;
    }

    // 强制鉴权前置：未授权请求在读 body 之前就拒绝。body 上限 16MB，旧顺序
    // 先读满再 401，本机任意进程（无需令牌）可白白消耗内存与 IO。
    let auth_token = headers
        .get("authorization")
        .and_then(|s| {
            let trimmed = s.trim_start();
            let idx = trimmed.find(char::is_whitespace)?;
            let (scheme, rest) = trimmed.split_at(idx);
            if scheme.eq_ignore_ascii_case("bearer") {
                let tok = rest.trim();
                if !tok.is_empty() {
                    return Some(tok);
                }
            }
            None
        })
        .or_else(|| headers.get("x-api-key").map(String::as_str))
        .unwrap_or("");
    // 调用方身份只接受网关绑定令牌：内置 Agent，或注册表中已启用的外部 Ingress 插件。
    // 外部 Ingress 同样需要参与鉴权，否则其注入的客户端配置永远无法访问网关。
    let caller_agent_id = match agent_id_from_token(auth_token) {
        Some(builtin) => Some(builtin.as_str().to_string()),
        None => crate::plugins::snapshot::global_registry_snapshot().and_then(|snapshot| {
            let candidates = snapshot
                .ingress_plugins
                .keys()
                .filter(|id| snapshot.is_enabled(id))
                .cloned()
                .collect::<Vec<_>>();
            agent_id_str_from_token(auth_token, &candidates)
        }),
    };
    let Some(caller_agent_id) = caller_agent_id else {
        return write_http_response(
            stream_from_reader(reader),
            "401 Unauthorized",
            "application/json",
            br#"{"error":"Missing or invalid gateway binding token"}"#,
            &[],
        )
        .await;
    };
    // 插件停用/移除后，即使客户端仍持有旧 token，也必须立即拒绝。
    if !crate::plugins::registry::global_is_plugin_enabled(&caller_agent_id) {
        return write_http_response(
            stream_from_reader(reader),
            "403 Forbidden",
            "application/json",
            br#"{"error":"Agent plugin is disabled"}"#,
            &[],
        )
        .await;
    }
    // 运行期一键暂停熔断：返回 403（而非 429，防止主流 Coding Agent 自动指数退避重试），
    // 并按入站协议返回对应标准错误体，同时记录轻量 Failed 轨迹。
    if runtime.is_agent_paused(&caller_agent_id) {
        let trace = RoutingTraceItem {
            id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
            timestamp: now_local_hms(),
            agent_id: AgentId::new(caller_agent_id.clone())
                .unwrap_or_else(|_| AgentId::from(TargetAgentId::Opencode)),
            pool_id: String::new(),
            pool_name: String::new(),
            incoming_protocol: if path == "/v1/messages" {
                WireProtocolKind::AnthropicMessages
            } else if path.starts_with("/v1/responses") {
                WireProtocolKind::OpenaiResponses
            } else {
                WireProtocolKind::OpenaiChat
            },
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: String::new(),
            final_account_label: caller_agent_id.clone(),
            final_account_id: String::new(),
            final_tool_id: String::new(),
            final_model: String::new(),
            status: RoutingTraceStatus::Failed,
            cache_affinity_hit: false,
            ttft_ms: 0,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: crate::domain::UsageSource::Unmeasured,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts: vec![RoutingAttempt {
                account_label: caller_agent_id.clone(),
                tool_id: String::new(),
                model: String::new(),
                tier: None,
                outcome: RoutingAttemptOutcome::HttpError,
                latency_ms: Some(0),
                detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
            }],
        };
        let body = agent_paused_body(&path);
        let resp = write_http_response(
            stream_from_reader(reader),
            "403 Forbidden",
            "application/json",
            body.as_bytes(),
            &[],
        )
        .await;
        spawn_trace_write(&db, "append_paused_trace", trace);
        return resp;
    }

    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let body_read = async {
        if is_chunked {
            read_chunked_body(&mut reader).await
        } else {
            if content_len > MAX_BODY_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "content-length exceeds limit",
                ));
            }
            let mut buf = Vec::with_capacity(content_len.min(64 * 1024));
            if content_len > 0 {
                read_exact_incremental(&mut reader, &mut buf, content_len).await?;
            }
            Ok(buf)
        }
    };
    let body_bytes: Vec<u8> = match tokio::time::timeout(
        std::time::Duration::from_secs(BODY_READ_TOTAL_TIMEOUT_SECS),
        body_read,
    )
    .await
    {
        Ok(Ok(b)) => b,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::InvalidInput => {
            return write_http_response(
                stream_from_reader(reader),
                "400 Bad Request",
                "application/json",
                br#"{"error":"Malformed chunked body"}"#,
                &[],
            )
            .await;
        }
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::InvalidData => {
            return write_http_response(
                stream_from_reader(reader),
                "413 Payload Too Large",
                "application/json",
                br#"{"error":"Request body too large"}"#,
                &[],
            )
            .await;
        }
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            return write_http_response(
                stream_from_reader(reader),
                "408 Request Timeout",
                "application/json",
                br#"{"error":"Request body read timeout"}"#,
                &[],
            )
            .await;
        }
    };
    let stream = stream_from_reader(reader);

    // WebSocket Upgrade 426 降级（Codex Desktop Responses 自动降级 HTTP SSE）
    if headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    {
        return write_http_response(
            stream,
            "426 Upgrade Required",
            "application/json",
            br#"{"error":"WebSocket disabled; use HTTP SSE POST"}"#,
            &[("Upgrade", "HTTP/1.1"), ("Connection", "Upgrade")],
        )
        .await;
    }

    // 调用方身份已经在鉴权阶段由绑定令牌唯一确定，不再信任 query、User-Agent
    // 或 actor 头等客户端可伪造的 ambient 信息。
    // 枚举只用于内置 Agent 的专属语义（Codex 直通、Claude Desktop 别名等）；
    // 归属、亲和隔离与 trace 一律使用开放的 caller_agent_id，避免 claude_code /
    // minimax_code 与外部入口被折叠成 None 或错标成 opencode。
    let caller_agent = AgentId::new(caller_agent_id.clone()).ok();

    let cooldowns = runtime.cooldown_snapshot();
    // 号池与 Agent 绑定走 1.5s TTL 快照缓存：同一波并发请求只需查询一次 SQLite
    // 并解密一次凭据；存储失败时返回脱敏 500，而不是把空号池伪装成「无可用账号」。
    let (pools, stored_bindings) = match runtime.routing_snapshot_async(&db, master_key).await {
        Ok(snapshot) => snapshot,
        Err(e) => {
            eprintln!("[qwitch][gateway] 读取路由快照失败: {e}");
            return write_http_response(
                stream,
                "500 Internal Server Error",
                "application/json",
                br#"{"error":"gateway storage unavailable"}"#,
                &[],
            )
            .await;
        }
    };

    // 跨池隔离：
    // - 绑定记录存在但 mounted_pool_ids 为空：说明该 Agent 已被显式解绑，必须拒绝，
    //   否则客户端持有的旧 token 仍可路由到全部号池；
    // - 外部 Ingress 完全没有绑定记录：同样拒绝。外部入口由用户显式安装并挂载，
    //   不存在「旧客户端默认全池」的兼容需求；
    // - 内置 Agent 没有绑定记录：保留旧客户端的默认全池行为；
    // - 绑定记录非空：把可路由范围收敛到挂载池，避免跨池同名模型串用。
    let mounted_for_caller: Option<Vec<String>> = stored_bindings
        .iter()
        .find(|b| b.agent_id.as_str() == caller_agent_id.as_str())
        .map(|b| b.mounted_pool_ids.clone());
    // 内置入口（含 claude_code / minimax_code 这类内置 Ingress 插件）保留无绑定时的
    // 默认全池行为；只有外部入口在完全没有绑定记录时拒绝。
    let caller_is_builtin = caller_agent.as_ref().and_then(AgentId::builtin).is_some()
        || crate::plugins::registry::is_builtin_ingress_plugin(&caller_agent_id);
    let unmounted = mounted_for_caller
        .as_ref()
        .is_some_and(|ids| ids.is_empty())
        || (mounted_for_caller.is_none() && !caller_is_builtin);
    if unmounted {
        return write_http_response(
            stream,
            "403 Forbidden",
            "application/json",
            br#"{"error":"Agent has no mounted pools"}"#,
            &[],
        )
        .await;
    }
    let routed_pools: Vec<AccountPool> = match &mounted_for_caller {
        Some(ids) => pools
            .iter()
            .filter(|p| ids.iter().any(|id| id == &p.id))
            .cloned()
            .collect(),
        None => pools.to_vec(),
    };

    if method == "GET" && path == "/v1/models" {
        let mounted_ids = mounted_for_caller.clone().unwrap_or_else(|| {
            pools
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.id.clone())
                .collect()
        });
        let exposed = compute_ingress_exposed_models(
            caller_agent.as_ref(),
            &mounted_ids,
            None,
            &pools,
            chrono::Utc::now().timestamp_millis(),
        );
        let first_id = exposed.first().map(|m| m.wire_model_id.clone());
        let last_id = exposed.last().map(|m| m.wire_model_id.clone());
        let data: Vec<Value> = exposed
            .into_iter()
            .map(|m| {
                let (scoped_tid, bare_mid) = crate::domain::split_scoped_model_id(&m.model_id);
                let tool_id = scoped_tid.map(ToOwned::to_owned).or_else(|| {
                    pools
                        .iter()
                        .find(|p| p.id == m.pool_id)
                        .and_then(|p| {
                            p.members.iter().find(|mb| {
                                mb.supported_models.iter().any(|s| {
                                    s == &m.model_id
                                        || crate::domain::split_scoped_model_id(s).1 == bare_mid
                                })
                            })
                        })
                        .map(|mb| mb.tool_id.clone())
                });
                let mut item = json!({
                    "id": m.wire_model_id,
                    "object": "model",
                    "type": "model",
                    "name": m.display_name,
                    "display_name": m.display_name,
                    "created": 1735689600,
                    "created_at": "2025-01-01T00:00:00Z",
                    "owned_by": format!("qwitch:{}", m.pool_id),
                    "vendor_wire_id": resolve_vendor_wire_model_id(
                        tool_id.as_deref().unwrap_or("workbuddy"),
                        bare_mid,
                    )
                });
                // tool_id 未知时不硬编码兜底，直接省略该字段，避免给客户端错误的归属信息
                if let Some(tid) = tool_id {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("tool_id".into(), json!(tid));
                    }
                }
                if let Some(obj) = item.as_object_mut() {
                    if let Some(ctx) = m.context_window {
                        obj.insert("context_window".into(), json!(ctx));
                    }
                    if let Some(max_out) = m.max_output_tokens {
                        obj.insert("max_output_tokens".into(), json!(max_out));
                    }
                    obj.insert("supports_reasoning".into(), json!(m.supports_reasoning));
                }
                item
            })
            .collect();
        let out = json!({
            "object": "list",
            "data": data,
            "has_more": false,
            "first_id": first_id,
            "last_id": last_id
        });
        return write_http_response(
            stream,
            "200 OK",
            "application/json",
            out.to_string().as_bytes(),
            &[],
        )
        .await;
    }

    if method == "POST" && path == "/v1/messages/count_tokens" {
        // 按字符数估而不是按字节数/4：中文一个汉字占 3 字节 UTF-8，按字节算会把中文内容
        // 低估到 1/3 以下，Agent 据此裁剪上下文时会过早截断。
        let est = String::from_utf8_lossy(&body_bytes).chars().count().max(16) as u64;
        let out = json!({ "input_tokens": est, "estimated": true });
        return write_http_response(
            stream,
            "200 OK",
            "application/json",
            out.to_string().as_bytes(),
            &[],
        )
        .await;
    }

    if matches!(
        path.as_str(),
        "/v1/messages" | "/v1/responses" | "/v1/responses/compact" | "/v1/chat/completions"
    ) && method != "POST"
    {
        return write_http_response(
            stream,
            "405 Method Not Allowed",
            "application/json",
            br#"{"error":"Method not allowed; use POST"}"#,
            &[("Allow", "POST")],
        )
        .await;
    }

    let body_json: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(_) => {
            return write_http_response(
                stream,
                "400 Bad Request",
                "application/json",
                br#"{"error":"Invalid JSON body"}"#,
                &[],
            )
            .await;
        }
    };

    let ir_req = match path.as_str() {
        "/v1/messages" => parse_anthropic_messages_request(&body_json),
        "/v1/responses" | "/v1/responses/compact" => parse_openai_responses_request(&body_json),
        "/v1/chat/completions" => parse_openai_chat_request(&body_json),
        _ => {
            return write_http_response(
                stream,
                "404 Not Found",
                "application/json",
                br#"{"error":"Unsupported gateway path"}"#,
                &[],
            )
            .await;
        }
    };

    let ir_req = match ir_req {
        Ok(r) => r,
        Err(msg) => {
            let err = json!({ "error": { "message": msg } });
            return write_http_response(
                stream,
                "400 Bad Request",
                "application/json",
                err.to_string().as_bytes(),
                &[],
            )
            .await;
        }
    };

    let (pool, requested_model) =
        match resolve_target_pool_and_model(&routed_pools, caller_agent.as_ref(), &ir_req.model) {
            Some(found) => found,
            None => {
                // 自有登录直通必须同时满足：调用方是 Codex 桌面端 + 路径是 Responses + 非 Qwitch 作用域模型。
                // 带有已注册 `<tool_id>/` 前缀的模型（如 workbuddy/xxx 或暂无账号的 codex_sub/xxx）
                // 属于号池模型，不得泄露到用户个人 OpenAI/ChatGPT 账户，应返回 Qwitch 404 诊断。
                if caller_agent.as_ref().and_then(AgentId::builtin)
                    == Some(TargetAgentId::CodexDesktop)
                    && matches!(path.as_str(), "/v1/responses" | "/v1/responses/compact")
                    && crate::domain::split_scoped_model_id(&ir_req.model)
                        .0
                        .is_none()
                {
                    if let Some(own_auth) = {
                        let path_c = path.clone();
                        let headers_c = headers.clone();
                        let auth_tok_c = auth_token.to_string();
                        tokio::task::spawn_blocking(move || {
                            resolve_codex_own_auth(&path_c, &headers_c, &auth_tok_c, None)
                        })
                        .await
                        .ok()
                        .flatten()
                    } {
                        let t_start = std::time::Instant::now();
                        match forward_codex_own_signin_request(
                            stream,
                            &own_auth,
                            &headers,
                            &body_bytes,
                        )
                        .await
                        {
                            Ok((code, resp_len)) => {
                                let ok = (200..300).contains(&code);
                                let latency_ms = t_start.elapsed().as_millis() as u64;
                                let input_est = (body_bytes.len() / 4).max(16) as u64;
                                let output_est = (resp_len / 4) as u64;
                                let trace = RoutingTraceItem {
                                    id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
                                    timestamp: now_local_hms(),
                                    agent_id: TargetAgentId::CodexDesktop.into(),
                                    pool_id: "codex-native".into(),
                                    pool_name: "ERR_GATEWAY_CODEX_NATIVE_POOL".into(),
                                    incoming_protocol: ir_req.incoming_protocol,
                                    upstream_protocol: WireProtocolKind::OpenaiResponses,
                                    requested_model: ir_req.model.clone(),
                                    final_account_label: "ERR_GATEWAY_CODEX_NATIVE_ACCOUNT".into(),
                                    final_account_id: "codex-native".into(),
                                    final_tool_id: "codex".into(),
                                    final_model: ir_req.model.clone(),
                                    status: if ok {
                                        RoutingTraceStatus::Success
                                    } else {
                                        RoutingTraceStatus::Failed
                                    },
                                    cache_affinity_hit: false,
                                    ttft_ms: latency_ms,
                                    // 直通不解析 usage：按字符数估输入、按字节数估输出，
                                    // 避免把全部 token 算成输入导致「输出 TPS 恒为 0」。
                                    total_tokens: input_est + output_est,
                                    input_tokens: input_est,
                                    output_tokens: output_est,
                                    cache_read_tokens: 0,
                                    cache_write_tokens: 0,
                                    reasoning_tokens: 0,
                                    duration_ms: latency_ms,
                                    usage_source: crate::domain::UsageSource::Estimated,
                                    cache_reported: false,
                                    cache_unknown: false,
                                    simulated: false,
                                    attempts: vec![RoutingAttempt {
                                        account_label: "ERR_GATEWAY_CODEX_NATIVE_ACCOUNT".into(),
                                        tool_id: "codex".into(),
                                        model: ir_req.model.clone(),
                                        tier: None,
                                        outcome: if ok {
                                            RoutingAttemptOutcome::Ok
                                        } else if code == 401 || code == 403 {
                                            RoutingAttemptOutcome::Refreshed401
                                        } else {
                                            RoutingAttemptOutcome::HttpError
                                        },
                                        latency_ms: Some(latency_ms),
                                        detail: format!("HTTP {code} -> {}", own_auth.upstream_url),
                                    }],
                                };
                                spawn_trace_write(&db, "append_and_finalize_routing_trace", trace);
                                return Ok(());
                            }
                            Err(msg) => {
                                let client_msg =
                                    crate::gateway::sse_frames::gateway_client_error_message(&msg);
                                let err = json!({
                                    "error": { "message": client_msg, "error_code": msg }
                                });
                                return write_http_response(
                                    stream,
                                    "502 Bad Gateway",
                                    "application/json",
                                    err.to_string().as_bytes(),
                                    &[],
                                )
                                .await;
                            }
                        }
                    }
                }

                return write_http_response(
                    stream,
                    "404 Not Found",
                    "application/json",
                    unmatched_model_body(&routed_pools, &ir_req.model).as_bytes(),
                    &[],
                )
                .await;
            }
        };

    let is_compact = path == "/v1/responses/compact";
    // 客户端未显式指定思考档时，用池子/模型策略里的默认值补全（compact 端点不接受 reasoning 字段）
    let ir_req = if is_compact {
        ir_req
    } else {
        reasoning::with_pool_default(ir_req, &pool, &requested_model)
    };

    // P2-9：RoundRobin 用进程内原子游标替代 today_requests 快照，避免并发请求同序惊群
    let mut pool = pool;
    if matches!(pool.strategy, crate::domain::PoolStrategy::RoundRobin) {
        pool.today_requests = runtime.next_round_robin(&pool.id);
    }

    let session_key = extract_session_key(&headers, &body_json)
        .or_else(|| derive_conversation_fingerprint(&caller_agent_id, &ir_req));
    // 把会话标识带进 IR，供 Trae / WorkBuddy 等需要会话粘性的上游生成稳定会话 ID。
    // 必须在 with_pool_default 之后（ir_req 已是最终形态），单处赋值即可。
    let ir_req = {
        let mut r = ir_req;
        r.session = session_key.clone();
        r.is_compact = is_compact;
        r
    };
    let affinity_session_key =
        scoped_affinity_session_key(Some(caller_agent_id.as_str()), session_key.as_deref());
    let affinity_snap =
        runtime.lookup_affinity_subset(&pool, &requested_model, Some(&affinity_session_key));
    let now = chrono::Utc::now().timestamp_millis();
    let req_features = RequestFeatures {
        has_tools: !ir_req.tools.is_empty(),
        has_images: ir_req.has_images(),
        stream: ir_req.stream,
        incoming_protocol: ir_req.incoming_protocol,
    };
    let mut running_clients = runtime.running_clients_for_pool(&pool).await;
    let manual_override_id = runtime.manual_override_for(&pool.id, &requested_model);
    let mut plan = select_candidates_for_request_with_override(
        &pool,
        &requested_model,
        Some(&affinity_session_key),
        &cooldowns,
        &affinity_snap,
        now,
        Some(&req_features),
        Some(&running_clients),
        manual_override_id.as_deref(),
    );
    if plan.used_explicit_fallback {
        if let Some(fb_override) = runtime.manual_override_for(&pool.id, &plan.effective_model) {
            if let Some(idx) = plan
                .candidates
                .iter()
                .position(|c| c.account_id == fb_override)
            {
                if idx > 0 {
                    let chosen = plan.candidates.remove(idx);
                    plan.candidates.insert(0, chosen);
                }
                plan.cache_affinity_hit = false;
            }
        }
    }

    // 冷却宽限：池内账号全在冷却时不立刻判死，而是等最早一个账号恢复再重排一次。
    // Agent 客户端（Claude Code / Codex / opencode 等）把 5xx 当致命错误直接终止会话，
    // 一次 15s~60s 的冷却会被放大成一条可见报错 + 用户手动重试。把它变成「慢一点但成功」。
    let mut cooldown_retry_after_secs: Option<u64> = None;
    if plan.candidates.is_empty() {
        if let Some(until) = crate::gateway::scheduler::next_available_at_with_context(
            &pool,
            &plan.effective_model,
            &cooldowns,
            now,
            req_features.has_tools,
            req_features.has_images,
            Some(&running_clients),
        ) {
            let wait_ms = (until - now).max(0) as u64;
            if wait_ms <= COOLDOWN_GRACE_MS {
                // 并发请求会在同一时刻等完冷却、再一起打向同一个账号，形成新的
                // 429 风暴。加一点抖动把唤醒时间摊开。
                let jitter_ms = {
                    use rand::Rng;
                    rand::thread_rng().gen_range(0..=400u64)
                };
                let held_permit = conn_permit.take();
                drop(held_permit);
                tokio::time::sleep(std::time::Duration::from_millis(wait_ms + 60 + jitter_ms))
                    .await;
                if let Some(sem) = conn_sem.as_ref() {
                    match tokio::time::timeout(
                        std::time::Duration::from_secs(2),
                        sem.clone().acquire_owned(),
                    )
                    .await
                    {
                        Ok(Ok(permit)) => conn_permit = Some(permit),
                        _ => {
                            return write_http_response(
                                stream,
                                "503 Service Unavailable",
                                "application/json",
                                br#"{"error":"Gateway connection limit reached"}"#,
                                &[("Retry-After", "1")],
                            )
                            .await;
                        }
                    }
                }
                // 冷却宽限期可能长达十余秒：醒来后再确认 Agent 未被用户手动暂停，
                // 否则会在暂停期间继续把请求打给上游。
                if runtime.is_agent_paused(&caller_agent_id) {
                    let body = agent_paused_body(&path);
                    return write_http_response(
                        stream,
                        "403 Forbidden",
                        "application/json",
                        body.as_bytes(),
                        &[],
                    )
                    .await;
                }
                let cooldowns_after = runtime.cooldown_snapshot();
                let now_after = chrono::Utc::now().timestamp_millis();
                for m in &mut pool.members {
                    if cooldowns_after.get(&m.account_id).copied().unwrap_or(0) <= now_after {
                        m.cooldown_until_ms = None;
                    }
                }
                let running_clients_after = runtime.running_clients_for_pool(&pool).await;
                running_clients = running_clients_after.clone();
                let manual_override_after = runtime.manual_override_for(&pool.id, &requested_model);
                plan = select_candidates_for_request_with_override(
                    &pool,
                    &requested_model,
                    Some(&affinity_session_key),
                    &cooldowns_after,
                    &affinity_snap,
                    now_after,
                    Some(&req_features),
                    Some(&running_clients_after),
                    manual_override_after.as_deref(),
                );
                if plan.used_explicit_fallback {
                    if let Some(fb_override) =
                        runtime.manual_override_for(&pool.id, &plan.effective_model)
                    {
                        if let Some(idx) = plan
                            .candidates
                            .iter()
                            .position(|c| c.account_id == fb_override)
                        {
                            if idx > 0 {
                                let chosen = plan.candidates.remove(idx);
                                plan.candidates.insert(0, chosen);
                            }
                            plan.cache_affinity_hit = false;
                        }
                    }
                }
            } else {
                cooldown_retry_after_secs = Some(wait_ms.div_ceil(1000).max(1));
            }
            if plan.candidates.is_empty() && cooldown_retry_after_secs.is_none() {
                // 等过一轮仍无候选：把新的恢复时间告诉客户端，避免它盲目重试
                let now_after = chrono::Utc::now().timestamp_millis();
                let snapshot = runtime.cooldown_snapshot();
                if let Some(until) = crate::gateway::scheduler::next_available_at_with_context(
                    &pool,
                    &plan.effective_model,
                    &snapshot,
                    now_after,
                    req_features.has_tools,
                    req_features.has_images,
                    Some(&running_clients),
                ) {
                    cooldown_retry_after_secs =
                        Some(((until - now_after).max(0) as u64).div_ceil(1000).max(1));
                }
            }
        }
    }
    let _permit_guard = conn_permit;

    if plan.candidates.is_empty() {
        let msg = plan
            .diagnostic_reason
            .unwrap_or_else(|| "ERR_GATEWAY_NO_MEMBER".into());
        let tool_id = infer_trace_tool_id(&requested_model, &plan.skipped_attempts);
        let attempts = if plan.skipped_attempts.is_empty() {
            vec![RoutingAttempt {
                account_label: "ERR_GATEWAY_DISPATCH_ACCOUNT".into(),
                tool_id: tool_id.clone(),
                model: requested_model.clone(),
                tier: None,
                outcome: RoutingAttemptOutcome::HttpError,
                latency_ms: Some(0),
                detail: msg.clone(),
            }]
        } else {
            plan.skipped_attempts
        };
        let trace = RoutingTraceItem {
            id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
            timestamp: now_local_hms(),
            agent_id: AgentId::new(caller_agent_id.clone())
                .unwrap_or_else(|_| AgentId::from(TargetAgentId::Opencode)),
            pool_id: pool.id.clone(),
            pool_name: pool.name.clone(),
            incoming_protocol: ir_req.incoming_protocol,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model,
            final_account_label: "ERR_GATEWAY_NO_CANDIDATE_ACCOUNT".into(),
            final_account_id: String::new(),
            final_tool_id: tool_id,
            final_model: "—".into(),
            status: RoutingTraceStatus::Failed,
            cache_affinity_hit: false,
            ttft_ms: 0,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: crate::domain::UsageSource::Unmeasured,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts,
        };
        let resp = if let Some(secs) = cooldown_retry_after_secs {
            // 429 + Retry-After 是「可重试」语义：Claude Code / Codex / opencode 等
            // 客户端会按退避重试，而 503 往往被当成致命错误直接终止会话。
            let friendly = cooldown_friendly_message(&pool.name, secs);
            let err = json!({
                "error": {
                    "message": friendly,
                    "type": "rate_limit_cooldown",
                    "code": "cooldown",
                    "error_code": "ERR_GATEWAY_COOLDOWN_RETRY",
                    "retry_after": secs,
                },
                "message": friendly,
                "error_type": "rate_limit_cooldown",
                "error_code": "ERR_GATEWAY_COOLDOWN_RETRY",
                "retry_after": secs,
            });
            let retry_after = secs.to_string();
            write_http_response(
                stream,
                "429 Too Many Requests",
                "application/json",
                err.to_string().as_bytes(),
                &[("Retry-After", retry_after.as_str())],
            )
            .await
        } else {
            let client_msg = crate::gateway::sse_frames::gateway_client_error_message(&msg);
            let err = json!({
                "error": {
                    "message": client_msg.clone(),
                    "type": "no_available_account",
                    "error_code": msg.clone(),
                },
                "message": client_msg,
                "error_code": msg,
                "hint": "Confirm the pool still has an available account for this model (not disabled or expired), or try again later",
                "hint_code": "ERR_GATEWAY_NO_ACCOUNT_HINT",
            });
            write_http_response(
                stream,
                "503 Service Unavailable",
                "application/json",
                err.to_string().as_bytes(),
                &[],
            )
            .await
        };
        spawn_trace_write(&db, "append_and_finalize_routing_trace", trace);
        return resp;
    }

    let mut attempts = plan.skipped_attempts;
    let mut final_ir_resp: Option<(IrResponse, PoolMember)> = None;
    let mut final_compact_body: Option<String> = None;
    let t_start = std::time::Instant::now();
    // 收集“凭据失效”这类永久性鉴权失败的账号与文案；若整个池只因它失败，
    // 最终返回 503 + 精确指引，而不是误导性的 502 first byte。
    let mut auth_expired_hits: Vec<(String, String)> = Vec::new();
    // 豆包审核拦截的同号重试预算：**整个请求**只重试一次。
    // 每个候选都重试一次会让上游请求量翻倍（延迟也翻倍），而真正被拦的内容换号也过不了；
    // 一次同号重试足以覆盖「概率性误拦、重发即过」，之后直接交给号池换号。
    let mut moderation_retries = 0u8;

    let in_flight_id = format!("req-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let (in_flight_guard, cancel_rx) =
        runtime.register_in_flight(super::cockpit::InFlightRequestSummary {
            request_id: in_flight_id,
            agent_id: caller_agent_id.clone(),
            agent_name: crate::plugins::global_plugin_display_name(&caller_agent_id)
                .unwrap_or_else(|| caller_agent_id.clone()),
            pool_id: pool.id.clone(),
            model: plan.effective_model.clone(),
            account_id: plan
                .candidates
                .first()
                .map(|c| c.account_id.clone())
                .unwrap_or_default(),
            account_label: plan
                .candidates
                .first()
                .map(|c| c.label.clone())
                .unwrap_or_default(),
            tool_id: plan
                .candidates
                .first()
                .map(|c| c.tool_id.clone())
                .unwrap_or_default(),
            started_at_ms: chrono::Utc::now().timestamp_millis(),
        });
    let mut attempted_fallback = plan.used_explicit_fallback;
    'attempt_rounds: loop {
        for cand in &plan.candidates {
            if *cancel_rx.borrow() {
                attempts.push(RoutingAttempt {
                    account_label: cand.label.clone(),
                    tool_id: cand.tool_id.clone(),
                    model: plan.effective_model.clone(),
                    tier: Some(cand.tier),
                    outcome: RoutingAttemptOutcome::HttpError,
                    latency_ms: Some(0),
                    detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                });
                break 'attempt_rounds;
            }
            in_flight_guard.update_target(
                &pool.id,
                &plan.effective_model,
                &cand.account_id,
                &cand.label,
                &cand.tool_id,
            );
            let account_id = cand.account_id.clone();
            let (_, mut cred) = match db_call(&db, move |db| {
                db.get_account_credential(&master_key, &account_id)
            })
            .await
            {
                Ok(v) => v,
                Err(err) => {
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::HttpError,
                        latency_ms: None,
                        detail: format!("ERR_GATEWAY_CREDENTIAL_READ_FAILED|{err}"),
                    });
                    continue;
                }
            };
            let t_hop = std::time::Instant::now();
            let upstream_proto = upstream_model_protocol_for_incoming(
                &cand.tool_id,
                &plan.effective_model,
                ir_req.incoming_protocol,
            );
            // 流式策略：同协议直接透传；OpenAI Chat <-> Anthropic Messages 支持带 tools 增量翻译
            // （文本/思考实时下发，tool_calls 在流尾整块发出）；Responses 跨协议携带 tools 仍走缓冲。
            enum StreamKind {
                Passthrough,
                OpenAiClientAnthropicUpstream,
                AnthropicClientOpenAiUpstream,
                ResponsesFromOpenAi,
                ResponsesFromAnthropic,
            }
            let stream_kind = if ir_req.is_compact {
                None
            } else if ir_req.stream {
                if ir_req.incoming_protocol == upstream_proto {
                    Some(StreamKind::Passthrough)
                } else if ir_req.incoming_protocol == WireProtocolKind::OpenaiChat
                    && upstream_proto == WireProtocolKind::AnthropicMessages
                {
                    Some(StreamKind::OpenAiClientAnthropicUpstream)
                } else if ir_req.incoming_protocol == WireProtocolKind::AnthropicMessages
                    && upstream_proto == WireProtocolKind::OpenaiChat
                {
                    Some(StreamKind::AnthropicClientOpenAiUpstream)
                } else if runtime.responses_streaming()
                    && ir_req.incoming_protocol == WireProtocolKind::OpenaiResponses
                {
                    // Responses 客户端 → Chat/Anthropic 上游：走逐帧中继，正文增量下发。
                    //
                    // 这里**不能**再按 `ir_req.tools.is_empty()` 过滤：Responses 的
                    // function_call 事件序列（output_item.added →
                    // function_call_arguments.delta → … → output_item.done）已经完整实现，
                    // 工具调用以整块形式在正文之后给出，与 Chat↔Anthropic 的行为一致。
                    //
                    // v0.9.0 之前的门禁把所有带 tools 的请求（即 Codex 的全部真实请求）
                    // 挡在增量流式之外，导致 Codex 永远只能拿到整段缓冲的响应，
                    // 而当时的集成测试因为缓冲路径同样会发 response.output_text.delta
                    // 而没能发现这个回退。
                    match upstream_proto {
                        WireProtocolKind::OpenaiChat => Some(StreamKind::ResponsesFromOpenAi),
                        WireProtocolKind::AnthropicMessages => {
                            Some(StreamKind::ResponsesFromAnthropic)
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(kind) = stream_kind {
                let mut did_auth_refresh = false;
                let mut transient_retried = false;
                let uses_subprocess = crate::plugins::snapshot::global_registry_snapshot()
                    .is_some_and(|snap| {
                        snap.records.get(cand.tool_id.as_str()).is_some_and(|r| {
                            r.manifest.transport == crate::plugins::PluginTransport::Subprocess
                        })
                    });
                let auth_patch_tx = uses_subprocess.then(|| {
                    spawn_auth_patch_sink(
                        Arc::clone(&runtime),
                        Arc::clone(&db),
                        master_key,
                        cand.account_id.clone(),
                        cand.tool_id.clone(),
                    )
                });
                let mut cancel_wait_opt = Some(cancel_rx.clone());
                let follow_up = FollowUpTracker::new();
                let mut stream_res = tokio::select! {
                    _ = wait_for_cancel(&mut cancel_wait_opt) => {
                        attempts.push(RoutingAttempt {
                            account_label: cand.label.clone(),
                            tool_id: cand.tool_id.clone(),
                            model: plan.effective_model.clone(),
                            tier: Some(cand.tier),
                            outcome: RoutingAttemptOutcome::HttpError,
                            latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                            detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                        });
                        break 'attempt_rounds;
                    }
                    r = send_upstream_stream(
                        cand,
                        &cred,
                        &ir_req,
                        &plan.effective_model,
                        auth_patch_tx.as_ref(),
                        &follow_up,
                    ) => r,
                };
                loop {
                    match stream_res {
                        Ok(resp) if resp.status().is_success() => {
                            record_session_affinity(
                                &runtime,
                                &pool,
                                &plan.effective_model,
                                Some(&affinity_session_key),
                                &cand.account_id,
                            );
                            let actual_affinity_hit = plan.cache_affinity_hit
                                && plan
                                    .candidates
                                    .first()
                                    .is_some_and(|c| c.account_id == cand.account_id);
                            let detail = match kind {
                                // Trae / Qoder 的上游是私有 SSE，网关要逐帧转成 OpenAI
                                // chunk（不是字节透传）：排障时按透传理解会误判首字节
                                // 延迟的来源。逐帧转换关闭时才是「读全量再转换」。
                                StreamKind::Passthrough
                                    if matches!(cand.tool_id.as_str(), "trae_cn" | "qoder_cn") =>
                                {
                                    if priv_streaming_enabled() {
                                        "ERR_GATEWAY_TRACE_PRIV_STREAMING"
                                    } else {
                                        "ERR_GATEWAY_TRACE_PRIV_BUFFERED"
                                    }
                                }
                                StreamKind::Passthrough => "ERR_GATEWAY_TRACE_PASSTHROUGH",
                                StreamKind::OpenAiClientAnthropicUpstream => {
                                    "ERR_GATEWAY_TRACE_ANTHROPIC_TO_OPENAI"
                                }
                                StreamKind::AnthropicClientOpenAiUpstream => {
                                    "ERR_GATEWAY_TRACE_OPENAI_TO_ANTHROPIC"
                                }
                                // 同上：跨协议桥接本身是增量的，但 Trae / Qoder 的上游
                                // 要先被网关转成 OpenAI chunk。逐帧转换开启时正文也是增量
                                // 到达的；关掉时才会成块到达。明细里必须写清楚，否则排障
                                // 会把首字节延迟归错因。
                                StreamKind::ResponsesFromOpenAi
                                    if matches!(cand.tool_id.as_str(), "trae_cn" | "qoder_cn") =>
                                {
                                    if priv_streaming_enabled() {
                                        "ERR_GATEWAY_TRACE_RESPONSES_PRIV_STREAMING"
                                    } else {
                                        "ERR_GATEWAY_TRACE_RESPONSES_PRIV_BUFFERED"
                                    }
                                }
                                StreamKind::ResponsesFromOpenAi => {
                                    "ERR_GATEWAY_TRACE_RESPONSES_FROM_OPENAI"
                                }
                                StreamKind::ResponsesFromAnthropic => {
                                    "ERR_GATEWAY_TRACE_RESPONSES_FROM_ANTHROPIC"
                                }
                            };
                            attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::Ok,
                                latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                detail: detail.into(),
                            });
                            if let Some(note) = reasoning::trace_note(
                                ir_req.thinking,
                                &cand.tool_id,
                                upstream_proto,
                                &plan.effective_model,
                            ) {
                                if let Some(last) = attempts.last_mut() {
                                    if !last.detail.is_empty() {
                                        last.detail.push_str(" | ");
                                    }
                                    last.detail.push_str(&note);
                                }
                            }
                            let trace = RoutingTraceItem {
                                id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
                                timestamp: now_local_hms(),
                                agent_id: AgentId::new(caller_agent_id.clone())
                                    .unwrap_or_else(|_| AgentId::from(TargetAgentId::Opencode)),
                                pool_id: pool.id.clone(),
                                pool_name: pool.name.clone(),
                                incoming_protocol: ir_req.incoming_protocol,
                                upstream_protocol: upstream_proto,
                                requested_model: ir_req.model.clone(),
                                final_account_label: cand.label.clone(),
                                final_account_id: cand.account_id.clone(),
                                final_tool_id: cand.tool_id.clone(),
                                final_model: plan.effective_model.clone(),
                                // FailoverSuccess 只统计真实的上游尝试：护栏跳过
                                // （SkippedActive/SkippedIncompatible）不应把「一次直连成功」
                                // 记成「切换后成功」，否则观测页的 Failover 统计虚高
                                status: if attempts
                                    .iter()
                                    .filter(|a| {
                                        !matches!(
                                            a.outcome,
                                            RoutingAttemptOutcome::SkippedActive
                                                | RoutingAttemptOutcome::SkippedIncompatible
                                                | RoutingAttemptOutcome::FollowUp
                                        )
                                    })
                                    .count()
                                    > 1
                                {
                                    RoutingTraceStatus::FailoverSuccess
                                } else {
                                    RoutingTraceStatus::Success
                                },
                                cache_affinity_hit: actual_affinity_hit,
                                ttft_ms: t_hop.elapsed().as_millis() as u64,
                                total_tokens: 0,
                                input_tokens: 0,
                                output_tokens: 0,
                                cache_read_tokens: 0,
                                cache_write_tokens: 0,
                                reasoning_tokens: 0,
                                duration_ms: 0,
                                usage_source: crate::domain::UsageSource::Unmeasured,
                                cache_reported: false,
                                cache_unknown: false,
                                // 留一份给流结束后的中断回填用（中断时要把原因追加到最后一次尝试上）
                                simulated: false,
                                attempts: attempts.clone(),
                            };
                            let pool_id = pool.id.clone();
                            let failover_success =
                                trace.status == RoutingTraceStatus::FailoverSuccess;
                            // 延后到流结束再合并落库（trace + finalization + pool_stats）：
                            // 1) 从 TTFT 关键路径移除两次串行 SQLite 写锁等待；
                            // 2) 中断/失败的流不会提前被计入 pool_stats 成功数。
                            let relay_res = match kind {
                                StreamKind::Passthrough => {
                                    // 带 tools 的 OpenAI Chat 同协议透传要过一遍文本工具调用护栏：
                                    // 上游若把调用写进正文（DSML），客户端只会看到一堆标签。
                                    // `tool_choice:"none"` 时挂上反而是错的（会把标记变成真调用）。
                                    let guard = (ir_req.incoming_protocol
                                        == WireProtocolKind::OpenaiChat
                                        && !ir_req.tools.is_empty()
                                        && !tool_calls_disabled(&ir_req.tool_choice))
                                    .then(|| {
                                        textguard::TextCallGuard::new(
                                            declared_tool_names(&ir_req.tools),
                                            &ir_req.model,
                                        )
                                    });
                                    relay_sse_stream(
                                        resp,
                                        stream,
                                        ir_req.incoming_protocol,
                                        &ir_req.model,
                                        guard,
                                        Some(cancel_rx.clone()),
                                    )
                                    .await
                                }
                                StreamKind::OpenAiClientAnthropicUpstream => {
                                    relay_anthropic_to_openai_chat(
                                        resp,
                                        &ir_req.model,
                                        stream,
                                        Some(cancel_rx.clone()),
                                    )
                                    .await
                                }
                                StreamKind::AnthropicClientOpenAiUpstream => {
                                    relay_openai_chat_to_anthropic(
                                        resp,
                                        &ir_req.model,
                                        stream,
                                        Some(cancel_rx.clone()),
                                    )
                                    .await
                                }
                                StreamKind::ResponsesFromOpenAi => {
                                    relay_openai_chat_to_responses(
                                        resp,
                                        &ir_req.model,
                                        stream,
                                        Some(cancel_rx.clone()),
                                    )
                                    .await
                                }
                                StreamKind::ResponsesFromAnthropic => {
                                    relay_anthropic_to_responses(
                                        resp,
                                        &ir_req.model,
                                        stream,
                                        Some(cancel_rx.clone()),
                                    )
                                    .await
                                }
                            };
                            append_follow_up_attempts(
                                &mut attempts,
                                cand,
                                &plan.effective_model,
                                follow_up.take(),
                            );
                            let duration_ms = t_start.elapsed().as_millis() as u64;
                            let hop_duration_ms = t_hop.elapsed().as_millis() as u64;
                            match relay_res {
                                Ok(outcome) => {
                                    let actual_ttft_ms = outcome
                                        .timing
                                        .first_token_at
                                        .map(|t| {
                                            t.saturating_duration_since(t_hop).as_millis() as u64
                                        })
                                        .unwrap_or(trace.ttft_ms);
                                    let gen_duration_ms = match (
                                        outcome.timing.first_token_at,
                                        outcome.timing.last_token_at,
                                    ) {
                                        (Some(first), Some(last)) if last > first => {
                                            last.saturating_duration_since(first).as_millis() as u64
                                        }
                                        _ => hop_duration_ms.saturating_sub(actual_ttft_ms),
                                    };
                                    let usage_source = if outcome.usage.measured {
                                        crate::domain::UsageSource::Measured
                                    } else {
                                        crate::domain::UsageSource::Unmeasured
                                    };
                                    let final_status = if let Some(reason) = &outcome.interrupted {
                                        if let Some(last) = attempts.last_mut() {
                                            last.detail.push_str(&format!(
                                                " | ERR_GATEWAY_STREAM_INTERRUPTED|{reason}"
                                            ));
                                            last.outcome = RoutingAttemptOutcome::HttpError;
                                        }
                                        if is_concurrency_limit_response(200, reason) {
                                            let is_session_cap = is_session_cap_body(reason);
                                            let cool_sec = rate_limit_cooldown_secs(
                                                &pool,
                                                &cand.tool_id,
                                                is_session_cap,
                                            );
                                            apply_rate_limit_cooldown(
                                                &runtime,
                                                &cand.tool_id,
                                                &cand.account_id,
                                                &plan.effective_model,
                                                is_session_cap,
                                                reason,
                                                chrono::Utc::now().timestamp_millis()
                                                    + (cool_sec as i64) * 1000,
                                            );
                                        } else if is_risk_challenge_stream_message(reason) {
                                            let cool_sec = pool.cooldown_seconds.max(60);
                                            runtime.set_member_cooldown(
                                                &cand.account_id,
                                                chrono::Utc::now().timestamp_millis()
                                                    + (cool_sec as i64) * 1000,
                                            );
                                        } else if is_account_unusable_message(reason) {
                                            cool_unusable_account(&runtime, &db, cand, reason)
                                                .await;
                                        }
                                        RoutingTraceStatus::Failed
                                    } else {
                                        trace.status
                                    };
                                    let mut trace_for_db = trace.clone();
                                    trace_for_db.status = final_status;
                                    trace_for_db.cache_reported = outcome.usage.cache_reported;
                                    trace_for_db.cache_unknown = outcome.usage.cache_unknown;
                                    trace_for_db.attempts = attempts.clone();
                                    trace_for_db.input_tokens = outcome.usage.input;
                                    trace_for_db.output_tokens = outcome.usage.output;
                                    trace_for_db.cache_read_tokens = outcome.usage.cache_read;
                                    trace_for_db.cache_write_tokens = outcome.usage.cache_write;
                                    trace_for_db.reasoning_tokens = outcome.usage.reasoning;
                                    trace_for_db.total_tokens = outcome.usage.input
                                        + outcome.usage.cache_read
                                        + outcome.usage.cache_write
                                        + outcome.usage.output;
                                    trace_for_db.duration_ms = duration_ms;
                                    trace_for_db.ttft_ms = actual_ttft_ms;
                                    trace_for_db.usage_source = usage_source;
                                    let db_trace = Arc::clone(&db);
                                    tokio::spawn(async move {
                                        db_best_effort(
                                            &db_trace,
                                            "record_stream_routing_trace",
                                            move |db| {
                                                let stats =
                                                    if final_status != RoutingTraceStatus::Failed {
                                                        Some((
                                                            pool_id.as_str(),
                                                            failover_success,
                                                            actual_affinity_hit,
                                                        ))
                                                    } else {
                                                        None
                                                    };
                                                db.record_stream_routing_trace(
                                                    &trace_for_db,
                                                    stats,
                                                    gen_duration_ms,
                                                )
                                            },
                                        )
                                        .await;
                                    });
                                    if final_status != RoutingTraceStatus::Failed {
                                        runtime.record_upstream_success(
                                            &caller_agent_id,
                                            &cand.account_id,
                                            &cand.label,
                                            &cand.tool_id,
                                            &pool.id,
                                            &plan.effective_model,
                                            outcome.usage.output,
                                            gen_duration_ms,
                                            actual_ttft_ms,
                                        );
                                        runtime.maybe_spawn_passive_quota_refresh(
                                            cand.account_id.clone(),
                                            cand.tool_id.clone(),
                                        );
                                    } else if let Some(reason) = &outcome.interrupted {
                                        runtime.record_upstream_failure(
                                            &cand.account_id,
                                            None,
                                            reason,
                                        );
                                    }
                                    return Ok(());
                                }
                                Err(io_err) => {
                                    if let Some(last) = attempts.last_mut() {
                                        last.detail.push_str(&format!(
                                            " | ERR_GATEWAY_DOWNSTREAM_DISCONNECTED|{io_err}"
                                        ));
                                        last.outcome = RoutingAttemptOutcome::HttpError;
                                    }
                                    let mut trace_for_db = trace.clone();
                                    trace_for_db.status = RoutingTraceStatus::Failed;
                                    trace_for_db.attempts = attempts.clone();
                                    trace_for_db.input_tokens = 0;
                                    trace_for_db.output_tokens = 0;
                                    trace_for_db.cache_read_tokens = 0;
                                    trace_for_db.cache_write_tokens = 0;
                                    trace_for_db.reasoning_tokens = 0;
                                    trace_for_db.total_tokens = 0;
                                    trace_for_db.duration_ms = duration_ms;
                                    trace_for_db.usage_source =
                                        crate::domain::UsageSource::Unmeasured;
                                    db_best_effort(
                                        &db,
                                        "record_stream_routing_trace_io_err",
                                        move |db| {
                                            db.record_stream_routing_trace(&trace_for_db, None, 0)
                                        },
                                    )
                                    .await;
                                    return Err(io_err);
                                }
                            }
                        }
                        Ok(resp) => {
                            let code = resp.status().as_u16();
                            let body_txt = tokio::time::timeout(
                                std::time::Duration::from_secs(30),
                                read_bounded_response_text(resp, &cand.tool_id),
                            )
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_default();
                            if is_concurrency_limit_response(code, &body_txt) {
                                let is_session_cap = is_session_cap_body(&body_txt);
                                let cool_sec =
                                    rate_limit_cooldown_secs(&pool, &cand.tool_id, is_session_cap);
                                apply_rate_limit_cooldown(
                                    &runtime,
                                    &cand.tool_id,
                                    &cand.account_id,
                                    &plan.effective_model,
                                    is_session_cap,
                                    &body_txt,
                                    chrono::Utc::now().timestamp_millis()
                                        + (cool_sec as i64) * 1000,
                                );
                                runtime.evaluate_cockpit_alerts_async();
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::Cooldown429,
                                    latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                    detail: format_rate_limit_trace_detail(
                                        is_session_cap,
                                        cool_sec,
                                        &body_txt,
                                    ),
                                });
                                break;
                            } else if is_risk_challenge_response(code, &body_txt) {
                                // 风控 / 人机验证：账号要冷却一段时间。
                                // 不冷却的话，这个账号仍是第一优先级、仍被计为「可用」，
                                // 每个请求都先打它一次、立刻 403、再切下一个号（白跑一次）。
                                let cool_sec = pool.cooldown_seconds.max(60);
                                runtime.set_member_cooldown(
                                    &cand.account_id,
                                    chrono::Utc::now().timestamp_millis()
                                        + (cool_sec as i64) * 1000,
                                );
                                runtime.evaluate_cockpit_alerts_async();
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::Cooldown429,
                                    latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                    detail: format!(
                                        "ERR_GATEWAY_UPSTREAM_RISK_CHALLENGE|{code} / {cool_sec}s"
                                    ),
                                });
                                break;
                            } else if is_account_unusable_message(&body_txt) {
                                cool_unusable_account(&runtime, &db, cand, &body_txt).await;
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::Cooldown429,
                                    latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                    detail: format!("ERR_GATEWAY_ACCOUNT_UNUSABLE|{code}"),
                                });
                                break;
                            } else if is_auth_expired_response(code, &body_txt) {
                                // 部分上游（如华为云 APIG.0602）用 HTTP 400 返回 token 过期；
                                // 首次命中时尝试单飞刷新/本机回吸并重试一次，仍失效再标过期。
                                if !did_auth_refresh
                                    && pool.auto_refresh_on_401
                                    && !crate::domain::is_api_provider_tool_id(&cand.tool_id)
                                    && cand.tool_id != "custom_api_key"
                                {
                                    if db_call(&db, |db| {
                                        Ok::<_, String>(crate::commands::is_migration_frozen(db))
                                    })
                                    .await
                                    .unwrap_or(false)
                                    {
                                        attempts.push(RoutingAttempt {
                                            account_label: cand.label.clone(),
                                            tool_id: cand.tool_id.clone(),
                                            model: plan.effective_model.clone(),
                                            tier: Some(cand.tier),
                                            outcome: RoutingAttemptOutcome::HttpError,
                                            latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                            detail: format!(
                                                "ERR_MIGRATION_FROZEN|HTTP {code} auth refresh skipped"
                                            ),
                                        });
                                        break;
                                    }
                                    did_auth_refresh = true;
                                    if let Some(adapter) =
                                        crate::plugins::global_tool_adapter(&cand.tool_id)
                                    {
                                        // 锁序必须遵守 backup_rwlock -> refresh_lock：先取备份读锁再取
                                        // 按账号刷新单飞锁，避免导出/导入写锁排队时：
                                        // 刷新持 refresh_lock 等 backup 读锁、备份等读锁释放、
                                        // 其他持备份读锁者等 refresh_lock 形成循环。
                                        let _backup_read_guard = match runtime.backup_rwlock() {
                                            Some(rw) => Some(rw.read().await),
                                            None => None,
                                        };
                                        let lock = runtime.refresh_lock_for(&cand.account_id);
                                        let guard = lock.lock().await;
                                        // 拿到 backup_rwlock.read() 与 refresh_lock 后再复查一次冻结态：
                                        // 若在等待锁期间导出/导入已置位冻结，绝不能继续消费一次性 refresh_token。
                                        if db_call(&db, |db| {
                                            Ok::<_, String>(crate::commands::is_migration_frozen(
                                                db,
                                            ))
                                        })
                                        .await
                                        .unwrap_or(false)
                                        {
                                            drop(guard);
                                            drop(_backup_read_guard);
                                            attempts.push(RoutingAttempt {
                                                account_label: cand.label.clone(),
                                                tool_id: cand.tool_id.clone(),
                                                model: plan.effective_model.clone(),
                                                tier: Some(cand.tier),
                                                outcome: RoutingAttemptOutcome::HttpError,
                                                latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                                detail: format!(
                                                    "ERR_MIGRATION_FROZEN|HTTP {code} auth refresh skipped"
                                                ),
                                            });
                                            break;
                                        }
                                        let prev_json = serde_json::to_value(&cred).ok();
                                        let mut already_refreshed = false;
                                        {
                                            let account_id = cand.account_id.clone();
                                            if let Ok((_, fresh)) = db_call(&db, move |db| {
                                                db.get_account_credential(&master_key, &account_id)
                                            })
                                            .await
                                            {
                                                if serde_json::to_value(&fresh).ok() != prev_json {
                                                    cred = fresh;
                                                    already_refreshed = true;
                                                }
                                            }
                                        }
                                        if already_refreshed {
                                            drop(guard);
                                            drop(_backup_read_guard);
                                            attempts.push(RoutingAttempt {
                                                account_label: cand.label.clone(),
                                                tool_id: cand.tool_id.clone(),
                                                model: plan.effective_model.clone(),
                                                tier: Some(cand.tier),
                                                outcome: RoutingAttemptOutcome::Refreshed401,
                                                latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                                detail: format!(
                                                    "ERR_GATEWAY_REFRESH_REUSE_RETRY|{code}"
                                                ),
                                            });
                                            let mut retry_cancel = Some(cancel_rx.clone());
                                            stream_res = tokio::select! {
                                                _ = wait_for_cancel(&mut retry_cancel) => {
                                                    attempts.push(RoutingAttempt {
                                                        account_label: cand.label.clone(),
                                                        tool_id: cand.tool_id.clone(),
                                                        model: plan.effective_model.clone(),
                                                        tier: Some(cand.tier),
                                                        outcome: RoutingAttemptOutcome::HttpError,
                                                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                                        detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                                                    });
                                                    break 'attempt_rounds;
                                                }
                                                r = send_upstream_stream(
                                                    cand,
                                                    &cred,
                                                    &ir_req,
                                                    &plan.effective_model,
                                                    auth_patch_tx.as_ref(),
                                                    &follow_up,
                                                ) => r,
                                            };
                                            continue;
                                        }
                                        // 已按锁序持有 backup_rwlock.read() 与 refresh_lock：
                                        // 外部 OAuth 刷新网络请求期间同样保持两把锁，绝不在持
                                        // refresh_lock 时再取备份读锁。
                                        let refreshed_res =
                                            adapter.force_refresh_credential(&cred).await;
                                        match refreshed_res {
                                            Ok(Some(refreshed)) => {
                                                // 刷新成功但落库失败时，内存用的是新令牌、库里还是旧的。
                                                // 若上游已轮换 refreshToken，重启后下次刷新会直接失败（账号永久失效），
                                                // 所以必须留痕，不能静默丢弃。
                                                let account_id = cand.account_id.clone();
                                                let refreshed_for_db = refreshed.clone();
                                                let bind_err = db_call(&db, move |db| {
                                                    db.bind_account_credential(
                                                        &master_key,
                                                        &account_id,
                                                        None,
                                                        &refreshed_for_db,
                                                    )
                                                })
                                                .await
                                                .err();
                                                if let Some(e) = &bind_err {
                                                    eprintln!(
                                                    "Qwitch 账号 {} 刷新后的凭据落库失败（本次内存态已用新令牌，重启后会回退旧令牌）: {e}",
                                                    cand.account_id
                                                );
                                                    let account_id = cand.account_id.clone();
                                                    let tool_id = cand.tool_id.clone();
                                                    let detail = format!(
                                                        "ERR_GATEWAY_REFRESH_PERSIST_FAILED|{} / {e}",
                                                        cand.label
                                                    );
                                                    db_best_effort(&db, "append_action_log", move |db| {
                                                        db.append_action_log(
                                                            Some(&account_id),
                                                            &tool_id,
                                                            "gateway_refresh",
                                                            "failed",
                                                            Some(&crate::domain::UnifiedErrorCode::InternalError),
                                                            &detail,
                                                        )
                                                    })
                                                    .await;
                                                }
                                                cred = refreshed;
                                                drop(guard);
                                                drop(_backup_read_guard);
                                                attempts.push(RoutingAttempt {
                                                account_label: cand.label.clone(),
                                                tool_id: cand.tool_id.clone(),
                                                model: plan.effective_model.clone(),
                                                tier: Some(cand.tier),
                                                outcome: RoutingAttemptOutcome::Refreshed401,
                                                latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                                detail: if bind_err.is_some() {
                                                    format!(
                                                        "ERR_GATEWAY_REFRESH_WRITEBACK_FAILED|{code}"
                                                    )
                                                } else {
                                                    format!(
                                                        "ERR_GATEWAY_REFRESH_WRITEBACK_OK|{code}"
                                                    )
                                                },
                                            });
                                                let mut retry_cancel = Some(cancel_rx.clone());
                                                stream_res = tokio::select! {
                                                    _ = wait_for_cancel(&mut retry_cancel) => {
                                                        attempts.push(RoutingAttempt {
                                                            account_label: cand.label.clone(),
                                                            tool_id: cand.tool_id.clone(),
                                                            model: plan.effective_model.clone(),
                                                            tier: Some(cand.tier),
                                                            outcome: RoutingAttemptOutcome::HttpError,
                                                            latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                                            detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                                                        });
                                                        break 'attempt_rounds;
                                                    }
                                                    r = send_upstream_stream(
                                                        cand,
                                                        &cred,
                                                        &ir_req,
                                                        &plan.effective_model,
                                                        auth_patch_tx.as_ref(),
                                                        &follow_up,
                                                    ) => r,
                                                };
                                                continue;
                                            }
                                            Err(ref err) if !is_terminal_refresh_error(err) => {
                                                // 网络抖动/超时/5xx 等瞬时刷新失败不得误标 Expired，只做短冷却并切下一备号。
                                                drop(guard);
                                                drop(_backup_read_guard);
                                                runtime.set_member_cooldown(
                                                    &cand.account_id,
                                                    chrono::Utc::now().timestamp_millis() + 30_000,
                                                );
                                                attempts.push(RoutingAttempt {
                                                    account_label: cand.label.clone(),
                                                    tool_id: cand.tool_id.clone(),
                                                    model: plan.effective_model.clone(),
                                                    tier: Some(cand.tier),
                                                    outcome: RoutingAttemptOutcome::HttpError,
                                                    latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                                    detail: format!(
                                                        "ERR_GATEWAY_UPSTREAM_UNREACHABLE|HTTP {code} / {err}"
                                                    ),
                                                });
                                                break;
                                            }
                                            Ok(None) | Err(_) => {}
                                        }
                                    }
                                }
                                let account_id = cand.account_id.clone();
                                let _ = db_call(&db, move |db| {
                                    db.update_account_status_if_not_disabled(
                                        &account_id,
                                        crate::domain::AccountStatus::Expired,
                                    )
                                })
                                .await;
                                runtime.invalidate_routing_snapshot();
                                let reason = auth_expired_reason(&cand.tool_id, &body_txt);
                                auth_expired_hits.push((cand.label.clone(), reason.clone()));
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::AuthExpired,
                                    latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                    detail: format!(
                                        "ERR_GATEWAY_CREDENTIAL_EXPIRED|{code} / {reason}"
                                    ),
                                });
                                break;
                            } else if moderation_retries < 1
                                && is_doubao_moderation_block(code, &body_txt)
                            {
                                moderation_retries += 1;
                                let jitter =
                                    u64::from(cand.label.as_bytes().first().copied().unwrap_or(0))
                                        % 700;
                                let mut retry_cancel = Some(cancel_rx.clone());
                                tokio::select! {
                                    _ = wait_for_cancel(&mut retry_cancel) => {
                                        attempts.push(RoutingAttempt {
                                            account_label: cand.label.clone(),
                                            tool_id: cand.tool_id.clone(),
                                            model: plan.effective_model.clone(),
                                            tier: Some(cand.tier),
                                            outcome: RoutingAttemptOutcome::HttpError,
                                            latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                            detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                                        });
                                        break 'attempt_rounds;
                                    }
                                    _ = tokio::time::sleep(std::time::Duration::from_millis(1500 + jitter)) => {}
                                }
                                let mut retry_cancel = Some(cancel_rx.clone());
                                stream_res = tokio::select! {
                                    _ = wait_for_cancel(&mut retry_cancel) => {
                                        attempts.push(RoutingAttempt {
                                            account_label: cand.label.clone(),
                                            tool_id: cand.tool_id.clone(),
                                            model: plan.effective_model.clone(),
                                            tier: Some(cand.tier),
                                            outcome: RoutingAttemptOutcome::HttpError,
                                            latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                            detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                                        });
                                        break 'attempt_rounds;
                                    }
                                    r = send_upstream_stream(
                                        cand,
                                        &cred,
                                        &ir_req,
                                        &plan.effective_model,
                                        auth_patch_tx.as_ref(),
                                        &follow_up,
                                    ) => r,
                                };
                                continue;
                            } else {
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::HttpError,
                                    latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                    detail: format!(
                                        "ERR_GATEWAY_HTTP_ERROR|{code} / {}",
                                        redact_upstream_body(&body_txt, 120)
                                    ),
                                });
                                runtime.record_upstream_failure(
                                    &cand.account_id,
                                    Some(code),
                                    &body_txt,
                                );
                                break;
                            }
                        }
                        Err(e) if !transient_retried && is_transient_transport_error(&e) => {
                            // 连接层抖动（握手失败 / 连接被重置 / 瞬时超时）在同一账号上
                            // 重试一次通常就恢复；不重试会让单账号号池的每次抖动都变成报错。
                            transient_retried = true;
                            let mut retry_cancel = Some(cancel_rx.clone());
                            tokio::select! {
                                _ = wait_for_cancel(&mut retry_cancel) => {
                                    attempts.push(RoutingAttempt {
                                        account_label: cand.label.clone(),
                                        tool_id: cand.tool_id.clone(),
                                        model: plan.effective_model.clone(),
                                        tier: Some(cand.tier),
                                        outcome: RoutingAttemptOutcome::HttpError,
                                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                        detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                                    });
                                    break 'attempt_rounds;
                                }
                                _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
                            }
                            let mut retry_cancel = Some(cancel_rx.clone());
                            stream_res = tokio::select! {
                                _ = wait_for_cancel(&mut retry_cancel) => {
                                    attempts.push(RoutingAttempt {
                                        account_label: cand.label.clone(),
                                        tool_id: cand.tool_id.clone(),
                                        model: plan.effective_model.clone(),
                                        tier: Some(cand.tier),
                                        outcome: RoutingAttemptOutcome::HttpError,
                                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                        detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                                    });
                                    break 'attempt_rounds;
                                }
                                r = send_upstream_stream(
                                    cand,
                                    &cred,
                                    &ir_req,
                                    &plan.effective_model,
                                    auth_patch_tx.as_ref(),
                                    &follow_up,
                                ) => r,
                            };
                            continue;
                        }
                        Err(e) => {
                            runtime.record_upstream_failure(&cand.account_id, None, &e);
                            attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::HttpError,
                                latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                detail: format!("ERR_GATEWAY_UPSTREAM_UNREACHABLE|{e}"),
                            });
                            break;
                        }
                    }
                }
                continue;
            }
            if ir_req.is_compact && upstream_proto != WireProtocolKind::OpenaiResponses {
                attempts.push(RoutingAttempt {
                    account_label: cand.label.clone(),
                    tool_id: cand.tool_id.clone(),
                    model: plan.effective_model.clone(),
                    tier: Some(cand.tier),
                    outcome: RoutingAttemptOutcome::SkippedIncompatible,
                    latency_ms: Some(0),
                    detail: format!(
                        "Skipped /v1/responses/compact (upstream protocol: {upstream_proto:?})"
                    ),
                });
                continue;
            }
            let uses_subprocess =
                crate::plugins::snapshot::global_registry_snapshot().is_some_and(|snap| {
                    snap.records.get(cand.tool_id.as_str()).is_some_and(|r| {
                        r.manifest.transport == crate::plugins::PluginTransport::Subprocess
                    })
                });
            let auth_patch_tx = uses_subprocess.then(|| {
                spawn_auth_patch_sink(
                    Arc::clone(&runtime),
                    Arc::clone(&db),
                    master_key,
                    cand.account_id.clone(),
                    cand.tool_id.clone(),
                )
            });
            let mut did_auth_refresh = false;
            let mut transient_retried = false;
            let mut auth_refresh_skipped_frozen = false;
            let mut auth_refresh_transient_err: Option<String> = None;
            let follow_up = FollowUpTracker::new();
            let res = loop {
                let mut cancel_wait_opt = Some(cancel_rx.clone());
                let mut attempt_res = tokio::select! {
                    _ = wait_for_cancel(&mut cancel_wait_opt) => {
                        attempts.push(RoutingAttempt {
                            account_label: cand.label.clone(),
                            tool_id: cand.tool_id.clone(),
                            model: plan.effective_model.clone(),
                            tier: Some(cand.tier),
                            outcome: RoutingAttemptOutcome::HttpError,
                            latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                            detail: "ERR_GATEWAY_AGENT_PAUSED".into(),
                        });
                        break 'attempt_rounds;
                    }
                    r = call_upstream_member(
                        cand,
                        &cred,
                        &ir_req,
                        &plan.effective_model,
                        auth_patch_tx.as_ref(),
                        &follow_up,
                    ) => r,
                };
                // 先还原 2xx 错误体，再判「是否需要单飞刷新」——顺序反了就会漏掉
                // 「HTTP 200 + 鉴权错误体」这种上游（见 normalize_success_body_error 注释）。
                normalize_success_body_error(&mut attempt_res);

                if let Ok((code, ref body_txt)) = attempt_res {
                    if !did_auth_refresh
                        && is_auth_expired_response(code, body_txt)
                        && pool.auto_refresh_on_401
                        && !crate::domain::is_api_provider_tool_id(&cand.tool_id)
                        && cand.tool_id != "custom_api_key"
                    {
                        if db_call(&db, |db| {
                            Ok::<_, String>(crate::commands::is_migration_frozen(db))
                        })
                        .await
                        .unwrap_or(false)
                        {
                            auth_refresh_skipped_frozen = true;
                            break Ok((code, body_txt.clone()));
                        }
                        did_auth_refresh = true;
                        if let Some(adapter) = crate::plugins::global_tool_adapter(&cand.tool_id) {
                            // 锁序：先 backup_rwlock.read() 再 refresh_lock（与批量任务/备份一致）。
                            let _backup_read_guard = match runtime.backup_rwlock() {
                                Some(rw) => Some(rw.read().await),
                                None => None,
                            };
                            let lock = runtime.refresh_lock_for(&cand.account_id);
                            let guard = lock.lock().await;
                            // 拿到 backup_rwlock.read() 与 refresh_lock 后再复查一次冻结态：
                            // 若在等待锁期间导出/导入已置位冻结，绝不能继续消费一次性 refresh_token。
                            if db_call(&db, |db| {
                                Ok::<_, String>(crate::commands::is_migration_frozen(db))
                            })
                            .await
                            .unwrap_or(false)
                            {
                                auth_refresh_skipped_frozen = true;
                                break Ok((code, body_txt.clone()));
                            }
                            let prev_json = serde_json::to_value(&cred).ok();
                            let mut already_refreshed = false;
                            {
                                let account_id = cand.account_id.clone();
                                if let Ok((_, fresh)) = db_call(&db, move |db| {
                                    db.get_account_credential(&master_key, &account_id)
                                })
                                .await
                                {
                                    if serde_json::to_value(&fresh).ok() != prev_json {
                                        cred = fresh;
                                        already_refreshed = true;
                                    }
                                }
                            }
                            if already_refreshed {
                                drop(guard);
                                drop(_backup_read_guard);
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::Refreshed401,
                                    latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                    detail: "ERR_GATEWAY_AUTH_REUSE".into(),
                                });
                                continue;
                            }
                            match adapter.force_refresh_credential(&cred).await {
                                Ok(Some(refreshed)) => {
                                    // 同上：落库失败必须留痕，否则上游轮换 refreshToken 后账号会永久失效。
                                    let account_id = cand.account_id.clone();
                                    let refreshed_for_db = refreshed.clone();
                                    let bind_err = db_call(&db, move |db| {
                                        db.bind_account_credential(
                                            &master_key,
                                            &account_id,
                                            None,
                                            &refreshed_for_db,
                                        )
                                    })
                                    .await
                                    .err();
                                    if let Some(e) = &bind_err {
                                        eprintln!(
                                        "Qwitch 账号 {} 刷新后的凭据落库失败（本次内存态已用新令牌，重启后会回退旧令牌）: {e}",
                                        cand.account_id
                                    );
                                        let account_id = cand.account_id.clone();
                                        let tool_id = cand.tool_id.clone();
                                        let detail = format!(
                                            "ERR_GATEWAY_REFRESH_PERSIST_FAILED|{} / {e}",
                                            cand.label
                                        );
                                        db_best_effort(&db, "append_action_log", move |db| {
                                            db.append_action_log(
                                                Some(&account_id),
                                                &tool_id,
                                                "gateway_refresh",
                                                "failed",
                                                Some(
                                                    &crate::domain::UnifiedErrorCode::InternalError,
                                                ),
                                                &detail,
                                            )
                                        })
                                        .await;
                                    }
                                    cred = refreshed;
                                    drop(guard);
                                    drop(_backup_read_guard);
                                    attempts.push(RoutingAttempt {
                                        account_label: cand.label.clone(),
                                        tool_id: cand.tool_id.clone(),
                                        model: plan.effective_model.clone(),
                                        tier: Some(cand.tier),
                                        outcome: RoutingAttemptOutcome::Refreshed401,
                                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                                        detail: if bind_err.is_some() {
                                            "ERR_GATEWAY_FORCE_REFRESH_WRITEBACK_FAILED".into()
                                        } else {
                                            "ERR_GATEWAY_FORCE_REFRESH_WRITEBACK_OK".into()
                                        },
                                    });
                                    continue;
                                }
                                Err(ref err) if !is_terminal_refresh_error(err) => {
                                    auth_refresh_transient_err = Some(err.to_string());
                                    drop(guard);
                                    drop(_backup_read_guard);
                                    break Ok((code, body_txt.clone()));
                                }
                                Ok(None) | Err(_) => {}
                            }
                        }
                    }

                    if moderation_retries < 1 && is_doubao_moderation_block(code, body_txt) {
                        moderation_retries += 1;
                        let jitter =
                            u64::from(cand.label.as_bytes().first().copied().unwrap_or(0)) % 700;
                        let sleep_dur = std::time::Duration::from_millis(1500 + jitter);
                        let mut cancel_watch = Some(cancel_rx.clone());
                        tokio::select! {
                            _ = tokio::time::sleep(sleep_dur) => {}
                            _ = wait_for_cancel(&mut cancel_watch) => {
                                break Err("ERR_GATEWAY_AGENT_PAUSED".to_string());
                            }
                        }
                        continue;
                    }
                } else if let Err(e) = &attempt_res {
                    if !transient_retried && is_transient_transport_error(e) {
                        transient_retried = true;
                        let mut cancel_watch = Some(cancel_rx.clone());
                        tokio::select! {
                            _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
                            _ = wait_for_cancel(&mut cancel_watch) => {
                                break Err("ERR_GATEWAY_AGENT_PAUSED".to_string());
                            }
                        }
                        continue;
                    }
                }

                break attempt_res;
            };

            match res {
                Ok((code, body_txt)) if (200..300).contains(&code) => {
                    let buffered_names = if tool_calls_disabled(&ir_req.tool_choice) {
                        Vec::new()
                    } else {
                        declared_tool_names(&ir_req.tools)
                    };
                    let ir_resp =
                        parse_upstream_response_body(&body_txt, &ir_req.model, &buffered_names);
                    let hop_ms = t_hop.elapsed().as_millis() as u64;
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::Ok,
                        latency_ms: Some(hop_ms),
                        detail: format!("ERR_GATEWAY_ROUTE_OK|{code}"),
                    });
                    append_follow_up_attempts(
                        &mut attempts,
                        cand,
                        &plan.effective_model,
                        follow_up.take(),
                    );
                    runtime.record_upstream_success(
                        &caller_agent_id,
                        &cand.account_id,
                        &cand.label,
                        &cand.tool_id,
                        &pool.id,
                        &plan.effective_model,
                        ir_resp.usage.output_tokens,
                        hop_ms,
                        0,
                    );
                    runtime.maybe_spawn_passive_quota_refresh(
                        cand.account_id.clone(),
                        cand.tool_id.clone(),
                    );
                    if ir_req.is_compact {
                        final_compact_body = Some(body_txt);
                    }
                    final_ir_resp = Some((ir_resp, cand.clone()));
                    break;
                }
                Ok((code, err_body)) if is_concurrency_limit_response(code, &err_body) => {
                    let is_session_cap = is_session_cap_body(&err_body);
                    let cool_sec = rate_limit_cooldown_secs(&pool, &cand.tool_id, is_session_cap);
                    apply_rate_limit_cooldown(
                        &runtime,
                        &cand.tool_id,
                        &cand.account_id,
                        &plan.effective_model,
                        is_session_cap,
                        &err_body,
                        chrono::Utc::now().timestamp_millis() + (cool_sec as i64) * 1000,
                    );
                    runtime.evaluate_cockpit_alerts_async();
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::Cooldown429,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: format_rate_limit_trace_detail(is_session_cap, cool_sec, &err_body),
                    });
                }
                Ok((code, err_body)) if is_risk_challenge_response(code, &err_body) => {
                    let cool_sec = pool.cooldown_seconds.max(60);
                    runtime.set_member_cooldown(
                        &cand.account_id,
                        chrono::Utc::now().timestamp_millis() + (cool_sec as i64) * 1000,
                    );
                    runtime.evaluate_cockpit_alerts_async();
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::Cooldown429,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: format!("ERR_GATEWAY_UPSTREAM_RISK_CHALLENGE|{code} / {cool_sec}s"),
                    });
                }
                Ok((code, err_body)) if is_account_unusable_message(&err_body) => {
                    cool_unusable_account(&runtime, &db, cand, &err_body).await;
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::Cooldown429,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: format!("ERR_GATEWAY_ACCOUNT_UNUSABLE|{code}"),
                    });
                }
                Ok((code, _)) if auth_refresh_transient_err.is_some() => {
                    let err_msg = auth_refresh_transient_err.unwrap_or_default();
                    runtime.set_member_cooldown(
                        &cand.account_id,
                        chrono::Utc::now().timestamp_millis() + 30_000,
                    );
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::HttpError,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: format!("ERR_GATEWAY_UPSTREAM_UNREACHABLE|HTTP {code} / {err_msg}"),
                    });
                }
                Ok((code, _)) if auth_refresh_skipped_frozen => {
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::HttpError,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: format!("ERR_MIGRATION_FROZEN|HTTP {code} auth refresh skipped"),
                    });
                }
                Ok((code, err_body))
                    if is_auth_expired_response(code, &err_body)
                        && !auth_refresh_skipped_frozen =>
                {
                    // 永久性鉴权失败（401 / 华为云 APIG.0301）：标记当前账号过期后继续 Failover 下一健康备号。
                    let account_id = cand.account_id.clone();
                    let _ = db_call(&db, move |db| {
                        db.update_account_status_if_not_disabled(
                            &account_id,
                            crate::domain::AccountStatus::Expired,
                        )
                    })
                    .await;
                    runtime.invalidate_routing_snapshot();
                    let reason = auth_expired_reason(&cand.tool_id, &err_body);
                    auth_expired_hits.push((cand.label.clone(), reason.clone()));
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::AuthExpired,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: format!("ERR_GATEWAY_CREDENTIAL_EXPIRED|{code} / {reason}"),
                    });
                    continue;
                }
                Ok((code, err_body)) => {
                    runtime.record_upstream_failure(&cand.account_id, Some(code), &err_body);
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::HttpError,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: format!("HTTP {code}: {}", redact_upstream_body(&err_body, 80)),
                    });
                }
                Err(e) => {
                    runtime.record_upstream_failure(&cand.account_id, None, &e);
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::HttpError,
                        latency_ms: Some(t_hop.elapsed().as_millis() as u64),
                        detail: e,
                    });
                }
            }
        }
        if final_ir_resp.is_some() || attempted_fallback {
            break 'attempt_rounds;
        }
        attempted_fallback = true;
        let Some(fb) = crate::gateway::scheduler::find_model_policy(&pool, &requested_model)
            .and_then(|p| p.fallback_model_id.as_deref())
            .filter(|fb| {
                crate::gateway::scheduler::find_model_policy(&pool, fb).is_none_or(|p| p.enabled)
            })
        else {
            break 'attempt_rounds;
        };
        let cooldowns_fb = runtime.cooldown_snapshot();
        let running_fb = runtime.running_clients_for_pool(&pool).await;
        let manual_override_fb = runtime.manual_override_for(&pool.id, fb);
        let fb_plan = select_candidates_for_request_with_override(
            &pool,
            fb,
            Some(&affinity_session_key),
            &cooldowns_fb,
            &affinity_snap,
            chrono::Utc::now().timestamp_millis(),
            Some(&req_features),
            Some(&running_fb),
            manual_override_fb.as_deref(),
        );
        if fb_plan.candidates.is_empty() {
            attempts.extend(fb_plan.skipped_attempts);
            break 'attempt_rounds;
        }
        plan = crate::gateway::scheduler::SchedulePlan {
            used_explicit_fallback: true,
            ..fb_plan
        };
        attempts.extend(std::mem::take(&mut plan.skipped_attempts));
    }

    let Some((ir_resp, winner)) = final_ir_resp else {
        if ir_req.is_compact
            && attempts.iter().all(|a| {
                matches!(
                    a.outcome,
                    RoutingAttemptOutcome::SkippedIncompatible
                        | RoutingAttemptOutcome::SkippedActive
                )
            })
        {
            let err = json!({
                "error": {
                    "type": "not_implemented",
                    "message": "Current pool egress does not support /v1/responses/compact; please route to an OpenAI Responses egress or use Codex native sign-in."
                }
            });
            return write_http_response(
                stream,
                "501 Not Implemented",
                "application/json",
                err.to_string().as_bytes(),
                &[],
            )
            .await;
        }
        // 若因用户点击一键暂停而在途取消退出循环，直接返回 403 协议标准错误体，避免误报 502。
        if attempts
            .last()
            .is_some_and(|a| a.detail == "ERR_GATEWAY_AGENT_PAUSED")
        {
            let trace = RoutingTraceItem {
                id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
                timestamp: now_local_hms(),
                agent_id: AgentId::new(caller_agent_id.clone())
                    .unwrap_or_else(|_| AgentId::from(TargetAgentId::Opencode)),
                pool_id: pool.id.clone(),
                pool_name: pool.name.clone(),
                incoming_protocol: ir_req.incoming_protocol,
                upstream_protocol: WireProtocolKind::OpenaiChat,
                requested_model,
                final_account_label: caller_agent_id.clone(),
                final_account_id: String::new(),
                final_tool_id: infer_trace_tool_id(&ir_req.model, &attempts),
                final_model: "—".into(),
                status: RoutingTraceStatus::Failed,
                cache_affinity_hit: false,
                ttft_ms: t_start.elapsed().as_millis() as u64,
                total_tokens: 0,
                input_tokens: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                reasoning_tokens: 0,
                duration_ms: t_start.elapsed().as_millis() as u64,
                usage_source: crate::domain::UsageSource::Unmeasured,
                cache_reported: false,
                cache_unknown: false,
                simulated: false,
                attempts,
            };
            let body = agent_paused_body(&path);
            let resp = write_http_response(
                stream,
                "403 Forbidden",
                "application/json",
                body.as_bytes(),
                &[],
            )
            .await;
            spawn_trace_write(&db, "append_midflight_paused_trace", trace);
            return resp;
        }
        // 而不是永远只有一句误导性的 "All pool candidates failed before first byte"。
        let first_detail = attempts
            .iter()
            .find(|a| a.outcome == RoutingAttemptOutcome::HttpError)
            .map(|a| format!("{}@{}: {}", a.tool_id, a.account_label, a.detail.clone()))
            .or_else(|| {
                attempts
                    .iter()
                    .find(|a| a.outcome == RoutingAttemptOutcome::Cooldown429)
                    .map(|a| a.detail.clone())
            })
            .unwrap_or_else(|| "ERR_GATEWAY_NO_CANDIDATE_ACCOUNT".to_string());
        let moderation_details: Vec<&String> = attempts
            .iter()
            .filter(|a| {
                !matches!(
                    a.outcome,
                    RoutingAttemptOutcome::SkippedActive
                        | RoutingAttemptOutcome::SkippedIncompatible
                        | RoutingAttemptOutcome::FollowUp
                )
            })
            .map(|a| &a.detail)
            .collect();
        let moderation_blocked = !moderation_details.is_empty()
            && moderation_details.iter().all(|d| {
                d.contains(crate::gateway::doubao::DOUBAO_MODERATION_ERROR)
                    || d.contains(crate::gateway::doubao::DOUBAO_MODERATION_MARKER)
            });
        let final_tool_id = infer_trace_tool_id(&requested_model, &attempts);
        let auth_expired_dominant = auth_expired_dominates_failures(&attempts);
        let trace = RoutingTraceItem {
            id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
            timestamp: now_local_hms(),
            agent_id: AgentId::new(caller_agent_id.clone())
                .unwrap_or_else(|_| AgentId::from(TargetAgentId::Opencode)),
            pool_id: pool.id.clone(),
            pool_name: pool.name.clone(),
            incoming_protocol: ir_req.incoming_protocol,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model,
            final_account_label: "ERR_GATEWAY_ALL_CANDIDATES_FAILED".into(),
            final_account_id: String::new(),
            final_tool_id,
            final_model: "—".into(),
            status: RoutingTraceStatus::Failed,
            cache_affinity_hit: false,
            ttft_ms: t_start.elapsed().as_millis() as u64,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: t_start.elapsed().as_millis() as u64,
            usage_source: crate::domain::UsageSource::Unmeasured,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts,
        };
        // 若本次失败全部/主要源于凭据失效，返回可操作的 503 与精确文案，
        // 而不是误导性的 502 "first byte"。
        let resp = if auth_expired_dominant {
            let first_label = &auth_expired_hits[0].0;
            let first_reason = &auth_expired_hits[0].1;
            let client_reason =
                crate::gateway::sse_frames::gateway_client_error_message(first_reason);
            let summary = format!(
                "Credentials expired ({first_label}): {client_reason}. Sign in again or re-import this account."
            );
            let payload = serde_json::json!({
                "error": {
                    "message": summary,
                    "type": "auth_expired",
                },
                "message": summary,
                "error_type": "auth_expired",
                "error_code": "ERR_GATEWAY_AUTH_EXPIRED_SUMMARY",
                "account": first_label,
                "reason": client_reason,
                "reason_code": first_reason,
                "hint": "Sign in again in the corresponding client to refresh temporary credentials, then re-import the account in Qwitch",
                "hint_code": "ERR_GATEWAY_AUTH_EXPIRED_HINT",
            })
            .to_string();
            write_http_response(
                stream,
                "503 Service Unavailable",
                "application/json",
                payload.as_bytes(),
                &[],
            )
            .await
        } else {
            // 抽一条最具体的失败明细，让客户端直接看到真实原因。
            let client_detail =
                crate::gateway::sse_frames::gateway_client_error_message(&first_detail);
            let summary = format!("All candidate accounts failed: {client_detail}");
            // 全部失败且失败明细清一色是豆包内容审核话术：这是**请求内容**被上游概率性
            // 审核拦截，不是账号坏了、也不是网关挂了。给客户端一个可区分的 error_type，
            // 免得用户以为要去重新登录，也免得把审核话术当成正常回复显示。
            if moderation_blocked {
                let payload = moderation_blocked_payload(&first_detail);
                write_http_response(
                    stream,
                    "502 Bad Gateway",
                    "application/json",
                    payload.as_bytes(),
                    &[],
                )
                .await
            } else {
                let payload = serde_json::json!({
                    "error": {
                        "message": summary,
                        "type": "all_candidates_failed",
                    },
                    "message": summary,
                    "error_type": "all_candidates_failed",
                    "error_code": "ERR_GATEWAY_ALL_CANDIDATES_FAILED_SUMMARY",
                    "detail": client_detail,
                    "detail_code": first_detail,
                    "hint": "Common causes: upstream account rate limiting or full concurrent sessions, expired credentials, or a model mapping mismatch.",
                    "hint_code": "ERR_GATEWAY_ALL_FAILED_HINT",
                })
                .to_string();
                write_http_response(
                    stream,
                    "502 Bad Gateway",
                    "application/json",
                    payload.as_bytes(),
                    &[],
                )
                .await
            }
        };
        spawn_trace_write(&db, "append_and_finalize_routing_trace", trace);
        return resp;
    };

    record_session_affinity(
        &runtime,
        &pool,
        &plan.effective_model,
        Some(&affinity_session_key),
        &winner.account_id,
    );
    let actual_affinity_hit = plan.cache_affinity_hit
        && plan
            .candidates
            .first()
            .is_some_and(|c| c.account_id == winner.account_id);
    if let Some(note) = reasoning::trace_note(
        ir_req.thinking,
        &winner.tool_id,
        upstream_model_protocol_for_incoming(
            &winner.tool_id,
            &plan.effective_model,
            ir_req.incoming_protocol,
        ),
        &plan.effective_model,
    ) {
        if let Some(last) = attempts.last_mut() {
            if !last.detail.is_empty() {
                last.detail.push_str(" | ");
            }
            last.detail.push_str(&note);
        }
    }
    let trace = RoutingTraceItem {
        id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
        timestamp: now_local_hms(),
        agent_id: AgentId::new(caller_agent_id.clone())
            .unwrap_or_else(|_| AgentId::from(TargetAgentId::Opencode)),
        pool_id: pool.id.clone(),
        pool_name: pool.name.clone(),
        incoming_protocol: ir_req.incoming_protocol,
        upstream_protocol: upstream_model_protocol_for_incoming(
            &winner.tool_id,
            &plan.effective_model,
            ir_req.incoming_protocol,
        ),
        requested_model,
        final_account_label: winner.label.clone(),
        final_account_id: winner.account_id.clone(),
        final_tool_id: winner.tool_id.clone(),
        final_model: plan.effective_model.clone(),
        // 同流式路径：护栏跳过不计入 Failover 判定
        status: if attempts
            .iter()
            .filter(|a| {
                !matches!(
                    a.outcome,
                    RoutingAttemptOutcome::SkippedActive
                        | RoutingAttemptOutcome::SkippedIncompatible
                        | RoutingAttemptOutcome::FollowUp
                )
            })
            .count()
            > 1
        {
            RoutingTraceStatus::FailoverSuccess
        } else {
            RoutingTraceStatus::Success
        },
        cache_affinity_hit: actual_affinity_hit,
        ttft_ms: t_start.elapsed().as_millis() as u64,
        total_tokens: ir_resp.usage.input_tokens
            + ir_resp.usage.cache_read_tokens
            + ir_resp.usage.cache_write_tokens
            + ir_resp.usage.output_tokens,
        input_tokens: ir_resp.usage.input_tokens,
        output_tokens: ir_resp.usage.output_tokens,
        cache_read_tokens: ir_resp.usage.cache_read_tokens,
        cache_write_tokens: ir_resp.usage.cache_write_tokens,
        reasoning_tokens: ir_resp.usage.reasoning_tokens,
        duration_ms: t_start.elapsed().as_millis() as u64,
        usage_source: if ir_resp.usage.measured {
            crate::domain::UsageSource::Measured
        } else {
            crate::domain::UsageSource::Unmeasured
        },
        cache_reported: ir_resp.usage.cache_reported,
        cache_unknown: ir_resp.usage.cache_unknown,
        simulated: false,
        attempts,
    };
    // 先把响应发给客户端，再落库：两次存储写入（轨迹 + 号池统计）都要抢同一把 DB 互斥锁，
    // 批量查额持锁时会把客户端响应时延拖住。落库改为响应之后的 fire-and-forget。
    let mut trace_for_db = trace.clone();
    let pool_id = pool.id.clone();
    let failover_success = trace.status == RoutingTraceStatus::FailoverSuccess;

    let resp_result = if let Some(raw_compact) = final_compact_body {
        write_http_response(
            stream,
            "200 OK",
            "application/json",
            raw_compact.as_bytes(),
            &[],
        )
        .await
    } else if ir_req.stream {
        let (sse, tool_arg_failures) =
            collect_tool_arg_parse_failures(|| match ir_req.incoming_protocol {
                WireProtocolKind::AnthropicMessages => to_anthropic_messages_sse(&ir_resp),
                WireProtocolKind::OpenaiResponses => to_openai_responses_sse(&ir_resp),
                WireProtocolKind::OpenaiChat => to_openai_chat_sse(&ir_resp),
            });
        let invalid_header = tool_arg_failure_header(&tool_arg_failures);
        if !tool_arg_failures.is_empty() {
            append_tool_arg_failure_note(&mut trace_for_db.attempts, &tool_arg_failures);
        }
        let mut extra_headers: Vec<(&str, &str)> = vec![("Cache-Control", "no-cache")];
        if let Some(value) = invalid_header.as_deref() {
            extra_headers.push(("X-Qwitch-Tool-Args-Invalid", value));
        }
        write_http_response(
            stream,
            "200 OK",
            "text/event-stream; charset=utf-8",
            sse.as_bytes(),
            &extra_headers,
        )
        .await
    } else {
        let (payload, tool_arg_failures) =
            collect_tool_arg_parse_failures(|| match ir_req.incoming_protocol {
                WireProtocolKind::AnthropicMessages => to_anthropic_messages_response(&ir_resp),
                WireProtocolKind::OpenaiResponses => to_openai_responses_response(&ir_resp),
                WireProtocolKind::OpenaiChat => to_openai_chat_response(&ir_resp),
            });
        let invalid_header = tool_arg_failure_header(&tool_arg_failures);
        if !tool_arg_failures.is_empty() {
            append_tool_arg_failure_note(&mut trace_for_db.attempts, &tool_arg_failures);
        }
        let mut extra_headers: Vec<(&str, &str)> = Vec::new();
        if let Some(value) = invalid_header.as_deref() {
            extra_headers.push(("X-Qwitch-Tool-Args-Invalid", value));
        }
        write_http_response(
            stream,
            "200 OK",
            "application/json",
            payload.to_string().as_bytes(),
            &extra_headers,
        )
        .await
    };

    let db_for_writes = Arc::clone(&db);
    tokio::spawn(async move {
        db_best_effort(
            &db_for_writes,
            "append_and_finalize_routing_trace",
            move |db| db.append_and_finalize_routing_trace(&trace_for_db),
        )
        .await;
        db_best_effort(&db_for_writes, "increment_pool_stats", move |db| {
            db.increment_pool_stats(&pool_id, failover_success, actual_affinity_hit)
        })
        .await;
    });
    resp_result
}

fn sanitize_tool_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

fn format_tool_arg_failure_names(failures: &[ToolArgParseFailure]) -> String {
    let mut names: Vec<String> = failures
        .iter()
        .map(|f| sanitize_tool_name(&f.tool_name))
        .collect();
    names.sort();
    names.dedup();
    names.join(",")
}

fn tool_arg_failure_header(failures: &[ToolArgParseFailure]) -> Option<String> {
    if failures.is_empty() {
        return None;
    }
    let names = format_tool_arg_failure_names(failures);
    Some(if names.is_empty() {
        "1".to_string()
    } else {
        names
    })
}

fn append_tool_arg_failure_note(attempts: &mut [RoutingAttempt], failures: &[ToolArgParseFailure]) {
    let names = format_tool_arg_failure_names(failures);
    if names.is_empty() {
        return;
    }
    if let Some(last) = attempts.last_mut() {
        if !last.detail.is_empty() {
            last.detail.push_str(" | ");
        }
        last.detail
            .push_str(&format!("ERR_GATEWAY_TOOL_ARGS_INVALID|{names}"));
    }
}

/// 判定本次失败是否「全部/主要」源于凭据失效：只有凭据失效占实际失败尝试的
/// 多数时才返回 503 auth_expired，避免混合失败（如一个 401 + 一个 500）误报。
pub(super) fn auth_expired_dominates_failures(attempts: &[RoutingAttempt]) -> bool {
    let mut failures = 0usize;
    let mut auth_expired = 0usize;
    for attempt in attempts {
        match attempt.outcome {
            RoutingAttemptOutcome::SkippedActive
            | RoutingAttemptOutcome::SkippedIncompatible
            | RoutingAttemptOutcome::FollowUp => continue,
            RoutingAttemptOutcome::AuthExpired => {
                failures += 1;
                auth_expired += 1;
            }
            _ => failures += 1,
        }
    }
    auth_expired > 0 && auth_expired * 2 > failures
}

/// 失败路径的路由轨迹改为响应之后 fire-and-forget 落库，避免批量查额持锁时
/// 拖慢 502/503 错误响应；与成功路径「先响应后落库」保持一致。
fn spawn_trace_write(db: &Arc<QwitchDatabase>, ctx: &'static str, trace: RoutingTraceItem) {
    let db = Arc::clone(db);
    tokio::spawn(async move {
        db_best_effort(&db, ctx, move |db| {
            db.append_and_finalize_routing_trace(&trace)
        })
        .await;
    });
}

/// 把适配器记录的追问补成独立 attempt：同一账号、同一模型，outcome 标为 `follow_up`，
/// 不计入 Failover 判定，但让排障能看出这一轮实际发生了二次上游请求。
fn append_follow_up_attempts(
    attempts: &mut Vec<RoutingAttempt>,
    cand: &PoolMember,
    model: &str,
    records: Vec<super::FollowUpRecord>,
) {
    for rec in records {
        attempts.push(RoutingAttempt {
            account_label: cand.label.clone(),
            tool_id: cand.tool_id.clone(),
            model: model.to_string(),
            tier: Some(cand.tier),
            outcome: RoutingAttemptOutcome::FollowUp,
            latency_ms: Some(rec.latency_ms),
            detail: rec.detail,
        });
    }
}

pub(super) fn stream_from_reader(reader: BufReader<&mut TcpStream>) -> &mut TcpStream {
    reader.into_inner()
}

/// 限流冷却落点：按模型计量的限流只冷却「账号 × 模型」，其它一律整号冷却。
fn apply_rate_limit_cooldown(
    runtime: &GatewayRuntime,
    tool_id: &str,
    account_id: &str,
    model_id: &str,
    is_session_cap: bool,
    body_txt: &str,
    until_ms: i64,
) {
    if is_model_scoped_rate_limit(tool_id, is_session_cap, body_txt) {
        runtime.set_member_model_cooldown(account_id, model_id, until_ms);
    } else {
        runtime.set_member_cooldown(account_id, until_ms);
    }
}

/// 构造 429 / 并发上限轨迹明细：保留标准错误码前缀，并附带脱敏截断后的上游响应摘要，
/// 便于在路由观测里区分 RPM / TPM / 业务额度限流；`|` 替换为 `/` 避免干扰前端分段本地化。
fn format_rate_limit_trace_detail(is_session_cap: bool, cool_sec: u64, body_txt: &str) -> String {
    let base = if is_session_cap {
        format!("ERR_GATEWAY_SESSION_CAP|{cool_sec}s")
    } else {
        format!("ERR_GATEWAY_RATE_LIMITED_429|{cool_sec}s")
    };
    let redacted = redact_upstream_body(body_txt, 240);
    let collapsed = redacted
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace('|', "/");
    let snippet: String = collapsed.chars().take(160).collect();
    if snippet.is_empty() {
        base
    } else {
        format!("{base} | {snippet}")
    }
}

/// Agent 被手动暂停时给外部客户端的可读文案（ERR 码只放 `error_code`/`code` 字段）。
const AGENT_PAUSED_MESSAGE: &str = "This agent was paused manually in Qwitch. Resume it in Qwitch and retry; it also resumes automatically after an app restart.";

/// 构造 403「Agent 已暂停」响应体：按入站协议返回标准错误体，`message` 用可读文案，
/// ERR 码放 `error_code`，避免 Claude Code / Codex / opencode 把裸码直接展示给用户。
fn agent_paused_body(path: &str) -> String {
    if path == "/v1/messages" {
        json!({
            "type": "error",
            "error": {
                "type": "permission_error",
                "message": AGENT_PAUSED_MESSAGE,
                "code": "ERR_GATEWAY_AGENT_PAUSED",
            }
        })
    } else {
        json!({
            "error": {
                "message": AGENT_PAUSED_MESSAGE,
                "type": "agent_paused_by_user",
                "code": "agent_paused_by_user",
                "error_code": "ERR_GATEWAY_AGENT_PAUSED",
            }
        })
    }
    .to_string()
}

/// 冷却中的 429 文案：池名可能是 ERR 码，先转成可读名再拼进给外部客户端的句子。
fn cooldown_friendly_message(pool_name: &str, secs: u64) -> String {
    format!(
        "All accounts in pool {} are cooling down (about {secs}s until recovery). Retry shortly; if this persists, check pool quota and rate limits.",
        crate::domain::display_pool_name(pool_name)
    )
}

/// 豆包内容审核拦截的 502 响应体：`message` 给外部客户端可读英文文案，
/// ERR 码只放在 `error_code`，避免 Claude Code / Codex 等把裸码直接展示给用户。
fn moderation_blocked_payload(first_detail: &str) -> String {
    serde_json::json!({
        "error": {
            "message": crate::gateway::doubao::DOUBAO_MODERATION_MESSAGE,
            "type": "content_filter",
        },
        "message": crate::gateway::doubao::DOUBAO_MODERATION_MESSAGE,
        "error_type": "content_filter",
        "error_code": crate::gateway::doubao::DOUBAO_MODERATION_ERROR,
        "detail": first_detail,
        "hint": "All candidate accounts were blocked by Doubao content moderation (each was retried). Shorten or rewrite the prompt and retry, or switch models.",
        "hint_code": "ERR_GATEWAY_MODERATION_HINT",
    })
    .to_string()
}

/// 仅当刷新明确返回终态鉴权错误时才应标记账号为 `Expired`；
/// 网络抖动/超时/5xx 等瞬时错误不得误杀账号状态。
fn is_terminal_refresh_error(err: &crate::adapter::AdapterError) -> bool {
    matches!(
        err,
        crate::adapter::AdapterError::Unified {
            code: crate::domain::UnifiedErrorCode::AuthExpired
                | crate::domain::UnifiedErrorCode::InvalidCredential,
            ..
        }
    )
}

#[cfg(test)]
mod tests {
    use super::{
        agent_paused_body, cooldown_friendly_message, format_rate_limit_trace_detail,
        is_terminal_refresh_error, moderation_blocked_payload,
    };
    use crate::adapter::AdapterError;
    use crate::domain::UnifiedErrorCode;

    #[test]
    fn agent_paused_body_keeps_err_code_out_of_message() {
        let anthropic: serde_json::Value =
            serde_json::from_str(&agent_paused_body("/v1/messages")).expect("valid json");
        let msg = anthropic["error"]["message"].as_str().expect("message");
        assert!(!msg.starts_with("ERR_"), "message 不能是裸 ERR 码: {msg}");
        assert_eq!(
            anthropic["error"]["type"].as_str(),
            Some("permission_error")
        );
        assert_eq!(
            anthropic["error"]["code"].as_str(),
            Some("ERR_GATEWAY_AGENT_PAUSED")
        );

        let openai: serde_json::Value =
            serde_json::from_str(&agent_paused_body("/v1/chat/completions")).expect("valid json");
        let msg = openai["error"]["message"].as_str().expect("message");
        assert!(!msg.starts_with("ERR_"), "message 不能是裸 ERR 码: {msg}");
        assert_eq!(
            openai["error"]["type"].as_str(),
            Some("agent_paused_by_user")
        );
        assert_eq!(
            openai["error"]["code"].as_str(),
            Some("agent_paused_by_user")
        );
        assert_eq!(
            openai["error"]["error_code"].as_str(),
            Some("ERR_GATEWAY_AGENT_PAUSED")
        );
    }

    #[test]
    fn cooldown_message_never_exposes_raw_err_pool_name() {
        let msg = cooldown_friendly_message("ERR_POOL_DEFAULT_PLAN_NAME", 30);
        assert!(!msg.contains("ERR_"), "429 文案不能带裸 ERR 码: {msg}");
        assert!(msg.contains("pool Default "), "{msg}");

        let msg = cooldown_friendly_message("ERR_POOL_AGENT_PLAN_NAME|Claude Code", 30);
        assert!(!msg.contains("ERR_"), "{msg}");
        assert!(msg.contains("pool Claude Code "), "{msg}");

        let msg = cooldown_friendly_message("主力池", 30);
        assert!(msg.contains("pool 主力池 "), "{msg}");
    }

    #[test]
    fn moderation_blocked_payload_keeps_err_code_out_of_message() {
        let payload = moderation_blocked_payload("ERR_GATEWAY_HTTP_ERROR|502 / blocked");
        let v: serde_json::Value = serde_json::from_str(&payload).expect("valid json");
        let message = v["message"].as_str().expect("message");
        assert!(
            !message.starts_with("ERR_"),
            "外部客户端看到的 message 不能是裸 ERR 码: {message}"
        );
        assert_eq!(
            v["error"]["message"].as_str(),
            Some(crate::gateway::doubao::DOUBAO_MODERATION_MESSAGE)
        );
        assert_eq!(
            v["error_code"].as_str(),
            Some(crate::gateway::doubao::DOUBAO_MODERATION_ERROR)
        );
        assert_eq!(v["error_type"].as_str(), Some("content_filter"));
        assert_eq!(
            v["detail"].as_str(),
            Some("ERR_GATEWAY_HTTP_ERROR|502 / blocked")
        );
    }

    #[test]
    fn rate_limit_trace_detail_appends_redacted_snippet_and_skips_empty_body() {
        assert_eq!(
            format_rate_limit_trace_detail(false, 60, "   \n\t "),
            "ERR_GATEWAY_RATE_LIMITED_429|60s"
        );
        assert_eq!(
            format_rate_limit_trace_detail(true, 15, ""),
            "ERR_GATEWAY_SESSION_CAP|15s"
        );
        let detail = format_rate_limit_trace_detail(
            false,
            60,
            "{\"code\":429,\"msg\":\"daily quota | exceeded\",\"api_key\":\"sk-1234567890abcdef1234\"}",
        );
        assert!(detail.starts_with("ERR_GATEWAY_RATE_LIMITED_429|60s | "));
        assert!(detail.contains("daily quota / exceeded"));
        assert!(!detail.contains("sk-1234567890abcdef1234"));
    }

    #[test]
    fn terminal_refresh_error_only_matches_auth_or_invalid_credential() {
        assert!(is_terminal_refresh_error(&AdapterError::Unified {
            code: UnifiedErrorCode::AuthExpired,
            message: "expired".into(),
        }));
        assert!(is_terminal_refresh_error(&AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "invalid".into(),
        }));
        assert!(!is_terminal_refresh_error(&AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: "timeout".into(),
        }));
        assert!(!is_terminal_refresh_error(&AdapterError::Unified {
            code: UnifiedErrorCode::RateLimited,
            message: "429".into(),
        }));
    }
}
