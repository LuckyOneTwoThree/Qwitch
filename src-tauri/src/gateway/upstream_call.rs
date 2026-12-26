//! 上游调用层：把一次路由决策变成一次真实的上游请求。
//!
//! 这里统一处理「发请求 → 读响应 → 归类结果」：流式走 `relay_sse_stream` 逐帧下发，
//! 非流式走各厂商的 buffered 调用，响应体解析与错误归一化集中在
//! `parse_upstream_response_body*`。路由、鉴权与调度仍在 `mod.rs`。

use serde_json::Value;
use tokio::net::TcpStream;
use uuid::Uuid;

use super::body_rewrite::{
    is_workbuddy_channel_blocked, move_system_to_user_for_workbuddy, sanitize_workbuddy_chat_body,
};
use super::io_frames::{
    format_reqwest_error_chain, read_bounded_response_text, send_with_head_timeout,
    write_client_frame, MAX_UPSTREAM_BODY, SSE_IDLE_TIMEOUT_MESSAGE, SSE_RELAY_IDLE_TIMEOUT,
};
use super::ir::{
    self, parse_openai_responses_json, parse_openai_responses_sse, to_upstream_anthropic_body,
    to_upstream_openai_chat_body, to_upstream_openai_responses_body, IrRequest, IrResponse,
    IrUsage,
};
use super::reasoning::plan_thinking;
use super::relay::{openai_frame_tool_calls, StreamOutcome, StreamTiming, StreamUsage};
use super::sse_frames::{
    frame_has_token_delta, sse_keepalive_frame, stream_interrupt_frame, take_sse_frame,
    upstream_error_frame, upstream_error_frame_message, usage_of_frame, MAX_SSE_LINE_BUF_BYTES,
    SSE_CLIENT_KEEPALIVE_INTERVAL,
};
use super::upstream_send::{
    apply_standard_http_auth, resolve_standard_http_auth, resolve_upstream_auth_with_default,
    standard_http_fallback_allowed, StandardHttpOptions,
};
use super::urlguard::is_denied_custom_header_for;
use super::FollowUpTracker;
use super::{anthropic_tool_input_seed, merge_tool_arguments};
use super::{textcalls, textguard};
use crate::adapter::common::{
    limited_redirect_long_running_http_client, long_running_http_client, streaming_http_client,
};
use crate::domain::{
    resolve_vendor_wire_model_id, upstream_model_protocol_for_incoming, CredentialEnvelope,
    PoolMember, WireProtocolKind,
};

/// 将上游 SSE 响应逐帧转发给客户端（无 Content-Length，Connection: close）。
///
/// `guard` 存在时逐帧过一遍文本工具调用护栏（只对带 `tools` 的 OpenAI Chat 请求生效）；
/// 不存在时输出字节与上游完全一致，只是按帧重组。两种情形都会顺手收集 `usage`。
pub(super) async fn wait_for_cancel(cancel_rx: &mut Option<tokio::sync::watch::Receiver<bool>>) {
    let Some(rx) = cancel_rx.as_mut() else {
        std::future::pending::<()>().await;
        return;
    };
    if *rx.borrow() {
        return;
    }
    loop {
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
            return;
        }
        if *rx.borrow() {
            return;
        }
    }
}

pub(super) async fn relay_sse_stream(
    mut resp: reqwest::Response,
    stream: &mut TcpStream,
    protocol: WireProtocolKind,
    model: &str,
    mut guard: Option<textguard::TextCallGuard>,
    mut cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> std::io::Result<StreamOutcome> {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\nX-Accel-Buffering: no\r\n\r\n";
    write_client_frame(stream, head.as_bytes()).await?;
    let mut total_bytes: u64 = 0;
    let mut pending: Vec<u8> = Vec::new();
    let mut usage = StreamUsage::default();
    let mut timing = StreamTiming::default();
    let keepalive_bytes = sse_keepalive_frame(protocol);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        let interrupted_msg = tokio::select! {
            _ = wait_for_cancel(&mut cancel_rx) => {
                Some("ERR_GATEWAY_AGENT_PAUSED".to_string())
            }
            _ = tokio::time::sleep_until(idle_deadline) => {
                Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string())
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
                continue;
            }
            res = resp.chunk() => match res {
                Ok(Some(chunk)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(chunk.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        Some("ERR_GATEWAY_UPSTREAM_STREAM_TOO_LARGE".to_string())
                    } else {
                        pending.extend_from_slice(&chunk);
                        while let Some(frame) = take_sse_frame(&mut pending) {
                            // 上游以 200 + 错误帧回报失败：必须显式终止，不能当正常内容透传。
                            // 1) 客户端拿到目标协议的 error 帧（原始帧可能是另一种协议的形状，
                            //    OpenAI 客户端多半解析不出来，只剩「成功但内容为空」）；
                            // 2) StreamOutcome 记为 aborted → 调用方把路由轨迹改记为失败，
                            //    否则观测页会把这一轮统计成成功。
                            if let Some(msg) = upstream_error_frame_message(&frame) {
                                // 与「流中断」分支保持一致：上游明确报错前，护栏可能已经扣住了
                                // 正文与待合成的 tool_calls。先补发这些内容，再补错误帧——
                                // 否则已经生成的这一段会凭空消失（上一版就是直接早退）。
                                if let Some(g) = guard.as_mut() {
                                    let tail = g.on_abort();
                                    if !tail.is_empty() {
                                        let _ = write_client_frame(stream, &tail).await;
                                    }
                                }
                                let _ = write_client_frame(
                                    stream,
                                    upstream_error_frame(protocol, model, &msg).as_bytes(),
                                )
                                .await;
                                return Ok(StreamOutcome::aborted(usage, msg).with_timing(timing));
                            }
                            if frame_has_token_delta(&frame, protocol) {
                                timing.mark_token();
                            }
                            if let Some(u) = usage_of_frame(&frame, protocol) {
                                usage.merge(u);
                            }
                            let out = match guard.as_mut() {
                                Some(g) => g.on_frame(&frame),
                                None => frame,
                            };
                            if !out.is_empty() {
                                write_client_frame(stream, &out).await?;
                            }
                        }
                        if pending.len() > MAX_SSE_LINE_BUF_BYTES {
                            Some("ERR_GATEWAY_UPSTREAM_FRAME_TOO_LARGE".to_string())
                        } else {
                            None
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => Some(format!("ERR_GATEWAY_UPSTREAM_STREAM_INTERRUPTED|{}", format_reqwest_error_chain(e))),
            }
        };
        if let Some(msg) = interrupted_msg {
            // 上游中断前护栏可能已扣住正文与待合成的 tool_calls：必须先补发，
            // 否则已生成的内容和工具调用会随中断一起丢失，客户端只拿到一个 error 帧，
            // 整轮请求（含已经解析出的工具调用）直接作废。
            // 若未超单帧缓冲上限且能形成独立边界，则先补发；超限的残缺原始缓冲不再裸写。
            if !pending.is_empty() && pending.len() <= MAX_SSE_LINE_BUF_BYTES {
                let mut out = match guard.as_mut() {
                    Some(g) => g.on_frame(&pending),
                    None => pending,
                };
                if !out.is_empty() {
                    if guard.is_none() && !out.ends_with(b"\n\n") && !out.ends_with(b"\n\r\n") {
                        out.extend_from_slice(b"\n\n");
                    }
                    let _ = write_client_frame(stream, &out).await;
                }
            }
            if let Some(g) = guard.as_mut() {
                // 中断场景：只补发被扣留的正文 + 已解析 tool_calls，绝不补发 finish_reason
                // 正常收尾帧。否则客户端会据首个 finish 判定本轮已完成并落历史，紧随其后的
                // error 帧被忽略或造成状态冲突（违反「中断不伪造收尾」契约）。
                let tail = g.on_abort();
                if !tail.is_empty() {
                    let _ = write_client_frame(stream, &tail).await;
                }
            }
            // 上游流中途断开时补一帧结构化错误再收尾。旧逻辑直接 break，
            // 客户端只看到连接被截断，于是报「unexpected end of stream」
            // 这类与真实原因无关的协议错误。
            let frame = stream_interrupt_frame(protocol, model, &msg);
            let _ = write_client_frame(stream, frame.as_bytes()).await;
            return Ok(StreamOutcome::aborted(usage, msg).with_timing(timing));
        }
    }
    // 残余（上游没给结尾空行）也走一遍错误检测、用量提取与护栏
    if !pending.is_empty() {
        if let Some(msg) = upstream_error_frame_message(&pending) {
            if let Some(g) = guard.as_mut() {
                let tail = g.on_abort();
                if !tail.is_empty() {
                    let _ = write_client_frame(stream, &tail).await;
                }
            }
            let _ = write_client_frame(
                stream,
                upstream_error_frame(protocol, model, &msg).as_bytes(),
            )
            .await;
            return Ok(StreamOutcome::aborted(usage, msg).with_timing(timing));
        }
        if frame_has_token_delta(&pending, protocol) {
            timing.mark_token();
        }
        if let Some(u) = usage_of_frame(&pending, protocol) {
            usage.merge(u);
        }
        let mut out = match guard.as_mut() {
            Some(g) => g.on_frame(&pending),
            None => pending,
        };
        if !out.is_empty() {
            if guard.is_none() && !out.ends_with(b"\n\n") && !out.ends_with(b"\n\r\n") {
                out.extend_from_slice(b"\n\n");
            }
            write_client_frame(stream, &out).await?;
        }
    }
    if let Some(g) = guard.as_mut() {
        let tail = g.on_end();
        if !tail.is_empty() {
            write_client_frame(stream, &tail).await?;
        }
    }
    Ok(StreamOutcome::ok(usage).with_timing(timing))
}

pub(super) async fn call_upstream_member(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    follow_up: &FollowUpTracker,
) -> Result<(u16, String), String> {
    if !crate::plugins::registry::global_is_plugin_enabled(&member.tool_id) {
        return Err(format!(
            "Egress channel {} is disabled; request rejected",
            member.tool_id
        ));
    }
    if let Some(transport) = crate::plugins::registry::global_egress_transport(&member.tool_id) {
        return transport
            .call_buffered_with_patch_and_follow_up(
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
    call_standard_http_buffered(
        member,
        cred,
        ir_req,
        upstream_model,
        StandardHttpOptions::default_with_base("https://api.openai.com"),
    )
    .await
}

pub(crate) async fn call_standard_http_buffered(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    opts: StandardHttpOptions<'_>,
) -> Result<(u16, String), String> {
    let client = limited_redirect_long_running_http_client();
    let (base_url, token, extra_headers, cred_extra_headers) =
        resolve_standard_http_auth(member, cred, &opts)?;
    let (_, bare_upstream_model) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare_upstream_model);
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
                false,
                ir_req.is_compact,
                constraints.as_ref(),
                &thinking,
            )
        } else {
            match protocol {
                WireProtocolKind::AnthropicMessages => to_upstream_anthropic_body(
                    ir_req,
                    &wire_model,
                    false,
                    thinking.anthropic_budget,
                ),
                WireProtocolKind::OpenaiResponses => to_upstream_openai_responses_body(
                    ir_req,
                    &wire_model,
                    false,
                    constraints.as_ref(),
                    thinking.responses_effort,
                ),
                WireProtocolKind::OpenaiChat => {
                    to_upstream_openai_chat_body(ir_req, &wire_model, false, thinking.chat_effort)
                }
            }
        }
    } else {
        match protocol {
            WireProtocolKind::AnthropicMessages => {
                to_upstream_anthropic_body(ir_req, &wire_model, false, thinking.anthropic_budget)
            }
            WireProtocolKind::OpenaiResponses => to_upstream_openai_responses_body(
                ir_req,
                &wire_model,
                false,
                constraints.as_ref(),
                thinking.responses_effort,
            ),
            WireProtocolKind::OpenaiChat => {
                to_upstream_openai_chat_body(ir_req, &wire_model, false, thinking.chat_effort)
            }
        }
    };
    let mut req = client.post(&url).json(&body).header("X-Qwitch-Hop", "1");
    req = apply_standard_http_auth(req, protocol, &token, &opts);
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
    let resp = req
        .send()
        .await
        .map_err(|e| format!("ERR_GATEWAY_UPSTREAM_REQUEST_FAILED|{}", e.without_url()))?;
    let code = resp.status().as_u16();
    let text = read_bounded_response_text(resp, "standard_http").await?;
    Ok((code, text))
}

pub(crate) async fn call_minimax_buffered(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<(u16, String), String> {
    let client = long_running_http_client();
    let (base_url, token, extra_headers) = resolve_upstream_auth_with_default(
        member,
        cred,
        "https://agent.minimax.cn/mavis/api/v1/llm",
    )?;
    let (_, bare_upstream_model) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare_upstream_model);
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
    let body = to_upstream_anthropic_body(ir_req, &wire_model, false, thinking.anthropic_budget);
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
    for (k, v) in &extra_headers {
        req = req.header(*k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("ERR_GATEWAY_UPSTREAM_REQUEST_FAILED|{}", e.without_url()))?;
    let code = resp.status().as_u16();
    let text = read_bounded_response_text(resp, "minimax").await?;
    Ok((code, text))
}

/// 以流式方式向 WorkBuddy 上游发起请求，返回未读取 body 的响应。
///
/// 与 `call_workbuddy_buffered` 保持相同的请求头、请求体清洗与「11128 渠道封禁后
/// 把 system 挪进 user 重试一次」策略，但成功时直接把 SSE 响应交给调用方逐帧转发，
/// 避免整段缓冲后才下发导致的 TTFB 劣化。
pub(crate) async fn send_workbuddy_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<reqwest::Response, String> {
    let client = streaming_http_client();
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
    sanitize_workbuddy_chat_body(&mut body);

    for attempt in 0..2 {
        let mut req = client
            .post(&url)
            .json(&body)
            .bearer_auth(&token)
            .header(
                "X-Conversation-ID",
                workbuddy_conversation_id(ir_req.session.as_deref()),
            )
            .header(
                "X-Conversation-Request-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header(
                "X-Conversation-Message-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header("X-Request-ID", Uuid::new_v4().simple().to_string())
            .header("Accept", "text/event-stream");
        for (k, v) in &extra_headers {
            req = req.header(*k, v);
        }

        let resp = send_with_head_timeout(req, "").await?;
        if resp.status().is_success() || attempt == 1 {
            return Ok(resp);
        }
        let code = resp.status().as_u16();
        // 只有 400 可能是渠道封禁（11128）；其它状态码的响应体不在这里消费，
        // 原样交还上层做 401 刷新 / 429 冷却 / 故障转移。
        if code != 400 {
            return Ok(resp);
        }
        let text = read_bounded_response_text(resp, "workbuddy").await?;
        if is_workbuddy_channel_blocked(code, &text) && move_system_to_user_for_workbuddy(&mut body)
        {
            continue;
        }
        return Ok(crate::gateway::synthetic_response(
            reqwest::StatusCode::BAD_REQUEST,
            "application/json",
            text.into_bytes(),
        ));
    }
    unreachable!()
}

pub(super) fn workbuddy_conversation_id(session: Option<&str>) -> String {
    if let Some(s) = session.map(str::trim).filter(|s| !s.is_empty()) {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("qwitch-workbuddy-conv:{s}").as_bytes());
        let mut out = String::with_capacity(32);
        for b in &digest[..16] {
            use std::fmt::Write;
            let _ = write!(&mut out, "{b:02x}");
        }
        return out;
    }
    Uuid::new_v4().simple().to_string()
}

pub(crate) async fn call_workbuddy_buffered(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<(u16, String), String> {
    let client = long_running_http_client();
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
    sanitize_workbuddy_chat_body(&mut body);

    for attempt in 0..2 {
        let mut req = client
            .post(&url)
            .json(&body)
            .bearer_auth(&token)
            .header(
                "X-Conversation-ID",
                workbuddy_conversation_id(ir_req.session.as_deref()),
            )
            .header(
                "X-Conversation-Request-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header(
                "X-Conversation-Message-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header("X-Request-ID", Uuid::new_v4().simple().to_string())
            .header("Accept", "text/event-stream");
        for (k, v) in &extra_headers {
            req = req.header(*k, v);
        }

        let resp = send_with_head_timeout(req, "").await?;
        let code = resp.status().as_u16();
        let text = read_bounded_response_text(resp, "workbuddy").await?;
        if attempt == 0
            && is_workbuddy_channel_blocked(code, &text)
            && move_system_to_user_for_workbuddy(&mut body)
        {
            continue;
        }
        return Ok((code, text));
    }
    unreachable!()
}

/// 缓冲路径的统一出口：解析上游响应，再把「写在正文里的工具调用」读成结构化调用。
///
/// 缓冲路径（WorkBuddy / 码道 / 龙虾 / API 资产）拿到的是一整段文本，路上没有流式护栏，
/// 上游若把调用写进正文，客户端就只会看到一堆标记、且拿不到任何调用。规则与流式护栏
/// 一致：不自洽就原文交回，绝不吞正文。
pub(super) fn parse_upstream_response_body(
    body_txt: &str,
    model: &str,
    tool_names: &[String],
) -> IrResponse {
    let mut resp = parse_upstream_response_body_raw(body_txt, model);
    let split = textcalls::split_text_calls(&resp.text, tool_names);
    if split.text != resp.text {
        resp.text = split.text;
    }
    if resp.tool_calls.is_empty() && !split.calls.is_empty() {
        resp.tool_calls = split
            .calls
            .into_iter()
            .enumerate()
            .map(|(i, c)| (format!("call_{i}"), c.name, c.arguments))
            .collect();
    }
    // 有调用就必须以 tool_calls 收尾：上游常把带调用的回答也报成 stop，
    // 客户端据此判定「本轮只是普通回复」，工具不会被执行
    if !resp.tool_calls.is_empty()
        && (resp.finish_reason.is_empty() || resp.finish_reason == "stop")
    {
        resp.finish_reason = "tool_calls".to_string();
    }
    resp
}

pub(super) fn parse_upstream_response_body_raw(body_txt: &str, model: &str) -> IrResponse {
    let trimmed_body = body_txt.trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed_body) {
        if parsed.is_object() {
            if let Some(ir_resp) = parse_openai_responses_json(&parsed, model) {
                return ir_resp;
            }
            let mut text = parsed
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default();
            let mut thinking = parsed
                .pointer("/choices/0/message/reasoning_content")
                .or_else(|| parsed.pointer("/choices/0/message/reasoning"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default();
            let mut tool_calls: Vec<(String, String, String)> = parsed
                .pointer("/choices/0/message/tool_calls")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(idx, tc)| {
                            let name = tc
                                .pointer("/function/name")
                                .or_else(|| tc.pointer("/function_call/name"))
                                .and_then(Value::as_str)?;
                            let id = tc
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("call_{idx}"));
                            let args = super::tool_arguments_to_string(
                                tc.pointer("/function/arguments")
                                    .or_else(|| tc.pointer("/function_call/arguments")),
                                "{}",
                            );
                            Some((id, name.to_string(), args))
                        })
                        .collect()
                })
                .unwrap_or_default();
            // 旧式单调用 `message.function_call`（OpenAI 早期的函数调用形态，仍在上游流通）
            if let Some(fc) = parsed
                .pointer("/choices/0/message/function_call")
                .filter(|v| v.is_object())
            {
                if let Some(name) = fc.get("name").and_then(Value::as_str) {
                    let args = super::tool_arguments_to_string(fc.get("arguments"), "{}");
                    tool_calls.push((format!("call_{}", tool_calls.len()), name.to_string(), args));
                }
            }
            // 正文有时以内容块数组下发（`[{type:"text",text:"…"}]`），只认字符串会整段丢失
            if text.is_empty() {
                if let Some(parts) = parsed
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_array)
                {
                    for part in parts {
                        if let Some(s) = part.get("text").and_then(Value::as_str) {
                            text.push_str(s);
                        }
                    }
                }
            }

            if let Some(blocks) = parsed.get("content").and_then(Value::as_array) {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(s) = block.get("text").and_then(Value::as_str) {
                                text.push_str(s);
                            }
                        }
                        Some("thinking") => {
                            if let Some(s) = block.get("thinking").and_then(Value::as_str) {
                                thinking.push_str(s);
                            }
                        }
                        Some("tool_use") => {
                            if let Some(name) = block.get("name").and_then(Value::as_str) {
                                let id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| format!("call_{}", tool_calls.len()));
                                let args = block
                                    .get("input")
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "{}".into());
                                tool_calls.push((id, name.to_string(), args));
                            }
                        }
                        _ => {}
                    }
                }
            }

            let finish_reason = parsed
                .pointer("/choices/0/finish_reason")
                .or_else(|| parsed.get("stop_reason"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if tool_calls.is_empty() {
                        "stop".into()
                    } else {
                        "tool_calls".into()
                    }
                });
            let usage = ir::extract_usage_auto(&parsed).unwrap_or_default();
            return IrResponse {
                id: Uuid::new_v4().simple().to_string()[..12].to_string(),
                model: model.to_string(),
                text,
                thinking: if thinking.is_empty() {
                    None
                } else {
                    Some(thinking)
                },
                tool_calls,
                finish_reason,
                usage,
            };
        }
    }

    if let Some(ir_resp) = parse_openai_responses_sse(body_txt, model) {
        return ir_resp;
    }

    let mut text = String::new();
    let mut thinking = String::new();
    let mut tool_calls_map: std::collections::BTreeMap<usize, (String, String, String)> =
        std::collections::BTreeMap::new();
    let mut finish_reason: Option<String> = None;
    let mut sse_usage = StreamUsage::default();
    let mut saw_sse_data = false;

    for line in body_txt.lines() {
        let trimmed = line.trim();
        let Some(raw_data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = raw_data.trim();
        if data.is_empty() || data == "[DONE]" {
            saw_sse_data = true;
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        saw_sse_data = true;

        if let Some(u) = ir::extract_usage_auto(&chunk) {
            sse_usage.merge(StreamUsage::from(u));
        }

        if let Some(c0) = chunk.pointer("/choices/0") {
            if let Some(fr) = c0.get("finish_reason").and_then(Value::as_str) {
                finish_reason = Some(fr.to_string());
            }
            if let Some(delta) = c0.get("delta") {
                if let Some(s) = delta.get("content").and_then(Value::as_str) {
                    text.push_str(s);
                }
                if let Some(r) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                {
                    thinking.push_str(r);
                }
            }
            for (oi, id, name, args) in openai_frame_tool_calls(&chunk) {
                let idx = oi.max(0) as usize;
                let entry = tool_calls_map
                    .entry(idx)
                    .or_insert_with(|| (format!("call_{idx}"), String::new(), String::new()));
                if !id.is_empty() {
                    entry.0 = id;
                }
                if !name.is_empty() {
                    entry.1 = name;
                }
                merge_tool_arguments(&mut entry.2, &args);
            }
        }

        match chunk.get("type").and_then(Value::as_str) {
            Some("message_start") => {}
            Some("content_block_start") => {
                let idx = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if chunk.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use")
                {
                    let id = chunk
                        .pointer("/content_block/id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{idx}"));
                    let name = chunk
                        .pointer("/content_block/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    tool_calls_map.insert(idx, (id, name, String::new()));
                    // 非流式上游也可能把完整参数放在 content_block.input 里。
                    if let Some(seed) = anthropic_tool_input_seed(&chunk) {
                        if let Some(entry) = tool_calls_map.get_mut(&idx) {
                            merge_tool_arguments(&mut entry.2, &seed);
                        }
                    }
                }
            }
            Some("content_block_delta") => {
                let idx = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = chunk.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(s) = delta.get("text").and_then(Value::as_str) {
                                text.push_str(s);
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(s) = delta.get("thinking").and_then(Value::as_str) {
                                thinking.push_str(s);
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(s) = delta.get("partial_json").and_then(Value::as_str) {
                                let entry = tool_calls_map.entry(idx).or_insert_with(|| {
                                    (format!("call_{idx}"), String::new(), String::new())
                                });
                                merge_tool_arguments(&mut entry.2, s);
                            }
                        }
                        _ => {
                            if let Some(s) = delta.get("text").and_then(Value::as_str) {
                                text.push_str(s);
                            }
                        }
                    }
                }
            }
            Some("message_delta") => {
                if let Some(sr) = chunk.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    finish_reason = Some(sr.to_string());
                }
            }
            _ => {}
        }
    }

    if !saw_sse_data && !trimmed_body.is_empty() {
        text = body_txt.to_string();
    }

    let tool_calls: Vec<(String, String, String)> = tool_calls_map
        .into_values()
        .filter(|(_, name, _)| !name.is_empty())
        .collect();
    let final_finish = finish_reason.unwrap_or_else(|| {
        if tool_calls.is_empty() {
            "stop".into()
        } else {
            "tool_calls".into()
        }
    });

    IrResponse {
        id: Uuid::new_v4().simple().to_string()[..12].to_string(),
        model: model.to_string(),
        text,
        thinking: if thinking.is_empty() {
            None
        } else {
            Some(thinking)
        },
        tool_calls,
        finish_reason: final_finish,
        usage: IrUsage {
            input_tokens: sse_usage.input,
            output_tokens: sse_usage.output,
            cache_read_tokens: sse_usage.cache_read,
            cache_write_tokens: sse_usage.cache_write,
            reasoning_tokens: sse_usage.reasoning,
            measured: sse_usage.measured,
            cache_reported: sse_usage.cache_reported,
            cache_unknown: sse_usage.cache_unknown,
        },
    }
}
