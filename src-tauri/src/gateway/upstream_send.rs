//! 上游鉴权解析与标准 HTTP 发送。
//!
//! 标准 API Key / 兼容层上游的鉴权方案（Bearer / X-Api-Key / 自定义头）、`base_url` 校验，
//! 以及 OpenAI Chat / Anthropic / Responses 三种协议的流式发送入口都在这里；
//! MiniMax 与华为云码道的签名上游也走同一套出口约定。

use serde_json::Value;

use super::extract_bearer_and_base_url;
use super::io_frames::{
    format_reqwest_error_chain, send_with_head_timeout, SSE_RESPONSE_HEAD_TIMEOUT,
};
use super::ir::{
    to_upstream_anthropic_body, to_upstream_openai_chat_body, to_upstream_openai_responses_body,
    IrRequest,
};
use super::reasoning::plan_thinking;
use super::urlguard::{
    is_denied_custom_header, is_denied_custom_header_for, validate_custom_base_url,
    validate_custom_base_url_with_lan,
};
use super::FollowUpTracker;
use crate::adapter::common::streaming_http_client;
use crate::domain::{
    resolve_vendor_wire_model_id, upstream_model_protocol_for_incoming, CredentialEnvelope,
    CredentialPayload, PoolMember, WireProtocolKind,
};

pub(super) type UpstreamAuthResult = (String, String, Vec<(&'static str, String)>);

pub(super) fn resolve_upstream_auth_with_default(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    default_base: &str,
) -> Result<UpstreamAuthResult, String> {
    let (token_opt, custom_base, extra_headers) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let base_url = validate_custom_base_url(&member.label, custom_base, default_base.to_string())?;
    Ok((base_url, token, extra_headers))
}

pub(crate) struct StandardHttpOptions<'a> {
    pub default_base: &'a str,
    pub plugin_headers: &'a [(String, String)],
    pub explicit_protocol: Option<WireProtocolKind>,
    pub auth_scheme: crate::domain::ApiAuthScheme,
    pub auth_header_name: Option<&'a str>,
    pub allow_lan_http: bool,
}

impl<'a> StandardHttpOptions<'a> {
    pub fn default_with_base(default_base: &'a str) -> Self {
        Self {
            default_base,
            plugin_headers: &[],
            explicit_protocol: None,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            allow_lan_http: false,
        }
    }
}

/// 标准 HTTP 上游的鉴权解析结果：
/// `(base_url, token, 协议级固定头, 凭据 extra 声明的追加头)`
pub(super) type StandardHttpAuthParts = (
    String,
    String,
    Vec<(&'static str, String)>,
    Vec<(String, String)>,
);

pub(super) fn resolve_standard_http_auth(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    opts: &StandardHttpOptions<'_>,
) -> Result<StandardHttpAuthParts, String> {
    let (token_opt, custom_base, extra_headers) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let mut allow_lan = opts.allow_lan_http;
    let mut cred_extra_headers: Vec<(String, String)> = Vec::new();
    if let CredentialPayload::Token { extra, .. } = &cred.payload {
        if extra.get("allow_lan_http").map(String::as_str) == Some("true") {
            allow_lan = true;
        }
        if let Some(raw_json) = extra.get("extra_headers_json") {
            if let Ok(map) =
                serde_json::from_str::<std::collections::HashMap<String, String>>(raw_json)
            {
                // 危险头 denylist：这些头由内核按协议/鉴权方案统一注入或由传输层
                // 控制，用户自定义值会破坏鉴权/分帧语义（reqwest header() 是
                // append 语义，同名头会出现两个值）
                for (k, v) in map {
                    if !k.trim().is_empty() && !v.trim().is_empty() && !is_denied_custom_header(&k)
                    {
                        cred_extra_headers.push((k.trim().to_string(), v));
                    }
                }
            }
        }
    }
    let base_url = validate_custom_base_url_with_lan(
        &member.label,
        custom_base,
        opts.default_base.to_string(),
        allow_lan,
    )?;
    Ok((base_url, token, extra_headers, cred_extra_headers))
}

pub(super) fn apply_standard_http_auth(
    mut req: reqwest::RequestBuilder,
    protocol: WireProtocolKind,
    token: &str,
    opts: &StandardHttpOptions<'_>,
) -> reqwest::RequestBuilder {
    match opts.auth_scheme {
        crate::domain::ApiAuthScheme::XApiKey => {
            req = req.header("x-api-key", token);
            if protocol == WireProtocolKind::AnthropicMessages {
                req = req.header("anthropic-version", "2023-06-01");
            }
            req
        }
        crate::domain::ApiAuthScheme::CustomHeader => {
            let hdr = opts
                .auth_header_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Authorization");
            if hdr.eq_ignore_ascii_case("authorization") {
                req.bearer_auth(token)
            } else {
                req = req.header(hdr, token);
                if protocol == WireProtocolKind::AnthropicMessages {
                    req = req.header("anthropic-version", "2023-06-01");
                }
                req
            }
        }
        crate::domain::ApiAuthScheme::Bearer => {
            if opts.explicit_protocol.is_none() && protocol == WireProtocolKind::AnthropicMessages {
                req.header("x-api-key", token)
                    .header("anthropic-version", "2023-06-01")
            } else {
                req = req.bearer_auth(token);
                if protocol == WireProtocolKind::AnthropicMessages {
                    req = req.header("anthropic-version", "2023-06-01");
                }
                req
            }
        }
    }
}

/// 以流式（SSE）方式向上游发起「与客户端同协议」的请求，返回未读取 body 的响应，
/// 供调用方在首字节前完成状态判定后直接透传给客户端。
/// 无注册 transport 时是否允许回退到标准 HTTP 转发。
///
/// 仅 API 厂商账号（`api_*`）与标准 API Key 兜底没有插件传输层，
/// 其余工具（尤其是外部 Egress 插件）缺失 transport 时必须 fail-closed，
/// 不能静默把流量/凭据发往默认的 `api.openai.com`。
pub(super) fn standard_http_fallback_allowed(tool_id: &str) -> bool {
    crate::domain::is_api_provider_tool_id(tool_id) || tool_id == "custom_api_key"
}

pub(super) async fn send_upstream_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    follow_up: &FollowUpTracker,
) -> Result<reqwest::Response, String> {
    if !crate::plugins::registry::global_is_plugin_enabled(&member.tool_id) {
        return Err(format!(
            "Egress channel {} is disabled; request rejected",
            member.tool_id
        ));
    }
    if let Some(transport) = crate::plugins::registry::global_egress_transport(&member.tool_id) {
        return transport
            .send_stream_with_patch_and_follow_up(
                member,
                cred,
                ir_req,
                upstream_model,
                auth_patch_tx,
                follow_up,
            )
            .await;
    }
    if !standard_http_fallback_allowed(&member.tool_id) {
        return Err(format!(
            "Egress plugin {} provides no usable transport; request rejected (reinstall or enable the plugin)",
            member.tool_id
        ));
    }
    send_standard_http_stream(
        member,
        cred,
        ir_req,
        upstream_model,
        StandardHttpOptions::default_with_base("https://api.openai.com"),
    )
    .await
}

pub(crate) fn build_standard_http_request(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    opts: &StandardHttpOptions<'_>,
    stream: bool,
) -> Result<reqwest::RequestBuilder, String> {
    let (_, bare) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare);
    let (base_url, token, extra_headers, cred_extra_headers) =
        resolve_standard_http_auth(member, cred, opts)?;
    let protocol = opts.explicit_protocol.unwrap_or_else(|| {
        upstream_model_protocol_for_incoming(&member.tool_id, &wire_model, ir_req.incoming_protocol)
    });
    let constraints =
        crate::plugins::registry::global_egress_profile(&member.tool_id).map(|p| p.constraints);
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(ir_req.thinking, &member.tool_id, protocol, max_output);
    let url = if ir_req.is_compact && protocol == WireProtocolKind::OpenaiResponses {
        crate::domain::build_responses_compact_endpoint(&base_url)
    } else {
        crate::domain::build_upstream_endpoint(&base_url, protocol)
    };
    let body = if ir_req.incoming_protocol == protocol {
        if let Some(raw) = ir_req.raw_body.as_ref().filter(|v| v.is_object()) {
            crate::gateway::ir::build_passthrough_upstream_body(
                raw,
                protocol,
                &wire_model,
                stream,
                ir_req.is_compact,
                constraints.as_ref(),
                &thinking,
            )
        } else {
            match protocol {
                WireProtocolKind::AnthropicMessages => to_upstream_anthropic_body(
                    ir_req,
                    &wire_model,
                    stream,
                    thinking.anthropic_budget,
                ),
                WireProtocolKind::OpenaiResponses => to_upstream_openai_responses_body(
                    ir_req,
                    &wire_model,
                    stream,
                    constraints.as_ref(),
                    thinking.responses_effort,
                ),
                WireProtocolKind::OpenaiChat => {
                    to_upstream_openai_chat_body(ir_req, &wire_model, stream, thinking.chat_effort)
                }
            }
        }
    } else {
        match protocol {
            WireProtocolKind::AnthropicMessages => {
                to_upstream_anthropic_body(ir_req, &wire_model, stream, thinking.anthropic_budget)
            }
            WireProtocolKind::OpenaiResponses => to_upstream_openai_responses_body(
                ir_req,
                &wire_model,
                stream,
                constraints.as_ref(),
                thinking.responses_effort,
            ),
            WireProtocolKind::OpenaiChat => {
                to_upstream_openai_chat_body(ir_req, &wire_model, stream, thinking.chat_effort)
            }
        }
    };
    let mut req = client.post(&url).json(&body).header("X-Qwitch-Hop", "1");
    if stream {
        req = req.header("Accept", "text/event-stream");
    }
    req = apply_standard_http_auth(req, protocol, &token, opts);
    for (k, v) in opts.plugin_headers {
        if !k.trim().is_empty()
            && !v.trim().is_empty()
            && !is_denied_custom_header_for(k, opts.auth_header_name)
        {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    // 厂商级 extra_headers（plugin_headers）与凭据级 extra_headers_json 可能是
    // 同一份配置（两路下发）：同名头去重，避免 reqwest append 语义出现重复值
    for (k, v) in &cred_extra_headers {
        if is_denied_custom_header_for(k, opts.auth_header_name)
            || opts
                .plugin_headers
                .iter()
                .any(|(pk, _)| pk.eq_ignore_ascii_case(k))
        {
            continue;
        }
        req = req.header(k.as_str(), v.as_str());
    }
    for (k, v) in &extra_headers {
        req = req.header(*k, v);
    }
    Ok(req)
}

pub(crate) async fn send_standard_http_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    opts: StandardHttpOptions<'_>,
) -> Result<reqwest::Response, String> {
    let client = streaming_http_client();
    let req =
        build_standard_http_request(client, member, cred, ir_req, upstream_model, &opts, true)?;
    send_with_head_timeout(req, "").await
}

pub(crate) fn build_minimax_request(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    stream: bool,
) -> Result<reqwest::RequestBuilder, String> {
    let (_, bare) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare);
    let (base_url, token, extra_headers) = resolve_upstream_auth_with_default(
        member,
        cred,
        "https://agent.minimax.cn/mavis/api/v1/llm",
    )?;
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v1/messages");
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(
        ir_req.thinking,
        &member.tool_id,
        WireProtocolKind::AnthropicMessages,
        max_output,
    );
    let body = to_upstream_anthropic_body(ir_req, &wire_model, stream, thinking.anthropic_budget);
    let mut req = client
        .post(&url)
        .json(&body)
        .bearer_auth(&token)
        .header("x-api-key", "minimax-agent")
        .header("anthropic-version", "2023-06-01")
        .header(
            "X-Mavis-Session-Id",
            super::minimax_session_id(ir_req.session.as_deref()),
        );
    if stream {
        req = req.header("Accept", "text/event-stream");
    }
    for (k, v) in &extra_headers {
        req = req.header(*k, v);
    }
    Ok(req)
}

pub(crate) async fn send_minimax_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<reqwest::Response, String> {
    let client = streaming_http_client();
    let req = build_minimax_request(client, member, cred, ir_req, upstream_model, true)?;
    let resp = send_with_head_timeout(req, "").await?;
    // MiniMax 在余额/模型额度耗尽时可能返回 HTTP 200 + application/json 的 `base_resp.status_code == 1008`。
    // 若直接进入 SSE 透传会被当成「无内容成功」，既不故障转移也不触发模型级冷却。
    // 当成功响应不是 `text/event-stream` 时，有界读取正文并复用非流式错误体检测归一化为非 2xx。
    if resp.status().is_success() {
        let status = resp.status();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let is_sse = content_type
            .to_ascii_lowercase()
            .contains("text/event-stream");
        let content_len = resp.content_length();
        if !is_sse && content_len.is_none_or(|len| len <= 64 * 1024) {
            const MAX_SNIFF_BYTES: usize = 64 * 1024;
            let mut resp = resp;
            let mut buf: Vec<u8> = Vec::new();
            let mut exceeded = false;
            loop {
                match tokio::time::timeout(super::io_frames::SSE_RELAY_IDLE_TIMEOUT, resp.chunk())
                    .await
                {
                    Ok(Ok(Some(chunk))) => {
                        if buf.len().saturating_add(chunk.len()) > MAX_SNIFF_BYTES {
                            buf.extend_from_slice(&chunk);
                            exceeded = true;
                            break;
                        }
                        buf.extend_from_slice(&chunk);
                    }
                    Ok(Ok(None)) => break,
                    Ok(Err(e)) => {
                        return Err(format!(
                            "ERR_GATEWAY_UPSTREAM_STREAM_INTERRUPTED|{}",
                            format_reqwest_error_chain(e)
                        ));
                    }
                    Err(_) => {
                        return Err(super::io_frames::SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                    }
                }
            }
            if !exceeded {
                if let Ok(body_txt) = std::str::from_utf8(&buf) {
                    if let Some(err_code) =
                        super::upstream_classify::error_code_in_success_body(body_txt)
                    {
                        let synth_status = reqwest::StatusCode::from_u16(err_code)
                            .unwrap_or(reqwest::StatusCode::TOO_MANY_REQUESTS);
                        return Ok(super::synthetic_response(synth_status, &content_type, buf));
                    }
                }
                return Ok(super::synthetic_response(status, &content_type, buf));
            }
            // 极少数超过 64 KiB 的非 SSE 响应：把已读片段与剩余流无损拼回，避免截断。
            let remaining = futures_util::stream::unfold(resp, |mut r| async move {
                match r.chunk().await {
                    Ok(Some(c)) => Some((Ok::<_, std::io::Error>(c), r)),
                    Ok(None) => None,
                    Err(e) => Some((Err(std::io::Error::other(format_reqwest_error_chain(e))), r)),
                }
            });
            let chained = futures_util::stream::once(async move { Ok::<_, std::io::Error>(buf) });
            let body_stream = futures_util::stream::StreamExt::chain(
                chained,
                futures_util::stream::StreamExt::map(remaining, |res| res.map(|b| b.to_vec())),
            );
            let mut builder = http::Response::builder().status(status);
            if !content_type.is_empty() {
                if let Ok(val) = http::HeaderValue::from_str(&content_type) {
                    builder = builder.header(http::header::CONTENT_TYPE, val);
                }
            }
            if let Ok(rebuilt) = builder.body(reqwest::Body::wrap_stream(body_stream)) {
                return Ok(reqwest::Response::from(rebuilt));
            }
            return Ok(super::synthetic_response(status, &content_type, Vec::new()));
        }
    }
    Ok(resp)
}

pub(crate) struct WorkbuddyRequestParts {
    pub url: String,
    pub token: String,
    pub extra_headers: Vec<(&'static str, String)>,
    pub body: Value,
}

pub(crate) fn prepare_workbuddy_request(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<WorkbuddyRequestParts, String> {
    let default_base = if member.tool_id == "workbuddy_ai" {
        "https://www.workbuddy.ai"
    } else {
        "https://copilot.tencent.com"
    };
    let (base_url, token, extra_headers) =
        resolve_upstream_auth_with_default(member, cred, default_base)?;
    let (_, bare_upstream_model) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare_upstream_model);
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(
        ir_req.thinking,
        &member.tool_id,
        WireProtocolKind::OpenaiChat,
        max_output,
    );
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v2/chat/completions");
    let mut body = to_upstream_openai_chat_body(ir_req, &wire_model, true, thinking.chat_effort);
    super::body_rewrite::sanitize_workbuddy_chat_body(&mut body);
    Ok(WorkbuddyRequestParts {
        url,
        token,
        extra_headers,
        body,
    })
}

pub(crate) fn build_workbuddy_request(
    client: &reqwest::Client,
    parts: &WorkbuddyRequestParts,
    body: &Value,
    session: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut req = client
        .post(&parts.url)
        .json(body)
        .bearer_auth(&parts.token)
        .header(
            "X-Conversation-ID",
            super::upstream_call::workbuddy_conversation_id(session),
        )
        .header(
            "X-Conversation-Request-ID",
            uuid::Uuid::new_v4().simple().to_string(),
        )
        .header(
            "X-Conversation-Message-ID",
            uuid::Uuid::new_v4().simple().to_string(),
        )
        .header("X-Request-ID", uuid::Uuid::new_v4().simple().to_string())
        .header("Accept", "text/event-stream");
    for (k, v) in &parts.extra_headers {
        req = req.header(*k, v);
    }
    req
}

/// 码道 CodeArts 的对话上游。
///
/// 协议依据 magpie 的 `opencode-codearts-auth`：`POST {snap-access}/api/v2/chat/completions`，
/// OpenAI 兼容，**上游始终流式**（码道只对流式计费），鉴权用 SDK-HMAC-SHA256
/// 对「含请求体哈希」的规范请求签名。会话用 `x-ot-session-id` 区分，每账号 3 个并发。
pub(crate) async fn send_codearts_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::codearts::CodeArtsAdapter;

    let thinking = plan_thinking(
        ir_req.thinking,
        "codearts",
        WireProtocolKind::OpenaiChat,
        None,
    );
    let mut body = to_upstream_openai_chat_body(ir_req, wire_model, true, None);
    // 码道把思考单独放在 reasoning_content，不开 thinking 就拿不到。
    // 显式 Off 时省略该字段；其余情况保持原有“默认开启”。
    if thinking.codearts_enabled != Some(false) && body.get("thinking").is_none() {
        body["thinking"] = serde_json::json!({ "type": "enabled" });
    }
    // 输出预算上限 65536（上游硬限制，超了会被拒）
    if let Some(max) = body.get("max_tokens").and_then(Value::as_u64) {
        if max > 65536 {
            body["max_tokens"] = serde_json::json!(65536u64);
        }
    }
    let body_bytes = serde_json::to_vec(&body)
        .map_err(|e| format!("ERR_GATEWAY_CODEARTS_SERIALIZE_FAILED|{e}"))?;
    let bases = CodeArtsAdapter::snap_base_urls(cred);
    let mut last_err = String::new();

    for base in bases {
        let url = format!("{base}/api/v2/chat/completions");
        let signed = CodeArtsAdapter::signed_request_headers(cred, "POST", &url, &body_bytes)?;

        let mut req = client
            .post(&url)
            .header("Accept", "text/event-stream")
            // 每账号一个稳定会话 id，避免同一账号被码道当成 3 个不同会话
            .header("x-ot-session-id", member.account_id.clone())
            .body(body_bytes.clone());
        for (k, v) in signed {
            req = req.header(k, v);
        }
        match tokio::time::timeout(SSE_RESPONSE_HEAD_TIMEOUT, req.send()).await {
            Ok(Ok(resp)) => return Ok(resp),
            Ok(Err(e)) => {
                last_err = format!(
                    "ERR_GATEWAY_CODEARTS_REQUEST_FAILED|{}",
                    format_reqwest_error_chain(e)
                );
            }
            Err(_) => {
                last_err = "ERR_GATEWAY_CODEARTS_HEADER_TIMEOUT_180".to_string();
            }
        }
    }

    Err(last_err)
}
