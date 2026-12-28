//! Codex 自登录（own auth）直通转发。
//!
//! 客户端自己登录 Codex（读 `~/.codex/auth.json` 或自带 Authorization）时，请求不经过号池，
//! 由这里解析上游地址与凭据并原样转发；与号池调度路径互不干扰。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tokio::net::TcpStream;

use super::io_frames::{
    format_reqwest_error_chain, read_bounded_response_bytes, write_client_frame,
    write_http_response, MAX_UPSTREAM_BODY, SSE_IDLE_TIMEOUT_MESSAGE, SSE_RELAY_IDLE_TIMEOUT,
};
use super::sse_frames::{
    sse_keepalive_frame, update_sse_frame_boundary, SSE_CLIENT_KEEPALIVE_INTERVAL,
};
use crate::domain::WireProtocolKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CodexOwnAuth {
    pub(super) upstream_url: String,
    pub(super) bearer_token: String,
    pub(super) account_id: Option<String>,
}

pub(super) fn resolve_codex_own_auth(
    path: &str,
    headers: &HashMap<String, String>,
    auth_token: &str,
    codex_home_override: Option<&Path>,
) -> Option<CodexOwnAuth> {
    let codex_home = codex_home_override
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".codex"))
        });

    let chatgpt_endpoint = || {
        if path.ends_with("/compact") {
            "https://chatgpt.com/backend-api/codex/responses/compact".to_string()
        } else {
            "https://chatgpt.com/backend-api/codex/responses".to_string()
        }
    };

    if let Some(dir) = codex_home {
        let auth_path = dir.join("auth.json");
        if let Ok(raw) = std::fs::read_to_string(&auth_path) {
            if let Ok(doc) = serde_json::from_str::<Value>(&raw) {
                if let Some(access_token) = doc
                    .get("tokens")
                    .and_then(|t| t.get("access_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let account_id = headers
                        .get("chatgpt-account-id")
                        .cloned()
                        .or_else(|| {
                            doc.get("tokens")
                                .and_then(|t| t.get("account_id"))
                                .and_then(Value::as_str)
                                .map(String::from)
                        })
                        .filter(|s| !s.trim().is_empty());
                    return Some(CodexOwnAuth {
                        upstream_url: chatgpt_endpoint(),
                        bearer_token: access_token.to_string(),
                        account_id,
                    });
                }
                if let Some(api_key) = doc
                    .get("OPENAI_API_KEY")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(CodexOwnAuth {
                        upstream_url: format!("https://api.openai.com{path}"),
                        bearer_token: api_key.to_string(),
                        account_id: None,
                    });
                }
            }
        }
    }

    let trimmed_auth = auth_token.trim();
    if !trimmed_auth.is_empty()
        && !trimmed_auth.starts_with("qwitch-bind-")
        && !trimmed_auth.eq_ignore_ascii_case("qwitch")
    {
        let account_id = headers
            .get("chatgpt-account-id")
            .cloned()
            .filter(|s| !s.trim().is_empty());
        let upstream_url = if account_id.is_some() {
            chatgpt_endpoint()
        } else {
            format!("https://api.openai.com{path}")
        };
        return Some(CodexOwnAuth {
            upstream_url,
            bearer_token: trimmed_auth.to_string(),
            account_id,
        });
    }

    None
}

pub(super) async fn forward_codex_own_signin_request(
    stream: &mut TcpStream,
    auth: &CodexOwnAuth,
    headers: &HashMap<String, String>,
    body_bytes: &[u8],
) -> Result<(u16, usize), String> {
    // 直通全程可能持续数分钟：这里不做总超时（改用逐块读 + 空闲判定），
    // 否则一次长回答会在 300s 处被腰斩，客户端表现为「莫名中断」。
    let client = crate::adapter::common::streaming_http_client();

    let mut req = client
        .post(&auth.upstream_url)
        .bearer_auth(&auth.bearer_token)
        .body(body_bytes.to_vec());
    if let Some(acc_id) = &auth.account_id {
        req = req.header("ChatGPT-Account-Id", acc_id);
    }
    if !headers.contains_key("content-type") {
        req = req.header("content-type", "application/json");
    }
    for (k, v) in headers {
        if matches!(
            k.as_str(),
            "content-type"
                | "accept"
                | "user-agent"
                | "originator"
                | "openai-beta"
                | "session_id"
                | "conversation_id"
        ) || k.starts_with("x-codex-")
            || k.starts_with("x-oai-")
        {
            req = req.header(k, v);
        }
    }

    let mut resp = tokio::time::timeout(std::time::Duration::from_secs(120), req.send())
        .await
        .map_err(|_| "ERR_GATEWAY_CODEX_TIMEOUT_120".to_string())?
        .map_err(|e| {
            format!(
                "ERR_GATEWAY_CODEX_UPSTREAM_FAILED|{}",
                format_reqwest_error_chain(e)
            )
        })?;
    let status = resp.status();
    let status_code = status.as_u16();
    let status_line = format!(
        "{status_code} {}",
        status.canonical_reason().unwrap_or("OK")
    );
    let header_ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // SSE 直通流式回写：Codex 桌面端对「长时间无输出」很敏感，旧的整段缓冲
    // 会让一次长回答在生成期间完全静默。
    let is_sse = header_ct
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
    if is_sse {
        let head = format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\nX-Accel-Buffering: no\r\n\r\n"
        );
        write_client_frame(stream, head.as_bytes())
            .await
            .map_err(|e| format!("ERR_GATEWAY_CODEX_WRITEBACK_FAILED|{e}"))?;
        let mut total = 0usize;
        let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiResponses);
        let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        keepalive.tick().await;
        let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
        let mut tail_bytes: Vec<u8> = Vec::with_capacity(4);
        let mut at_frame_boundary = true;
        let req_model = serde_json::from_slice::<Value>(body_bytes)
            .ok()
            .and_then(|v| v.get("model").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(idle_deadline) => {
                    let frame = crate::gateway::sse_frames::stream_interrupt_frame(
                        WireProtocolKind::OpenaiResponses,
                        &req_model,
                        SSE_IDLE_TIMEOUT_MESSAGE,
                    );
                    if !at_frame_boundary {
                        let _ = write_client_frame(stream, b"\n\n").await;
                    }
                    let _ = write_client_frame(stream, frame.as_bytes()).await;
                    break;
                }
                _ = keepalive.tick() => {
                    if at_frame_boundary
                        && write_client_frame(stream, keepalive_bytes).await.is_err()
                    {
                        break;
                    }
                }
                res = resp.chunk() => match res {
                    Ok(Some(chunk)) => {
                        idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                        total = total.saturating_add(chunk.len());
                        if total as u64 > MAX_UPSTREAM_BODY {
                            let frame = crate::gateway::sse_frames::stream_interrupt_frame(
                                WireProtocolKind::OpenaiResponses,
                                &req_model,
                                "Upstream stream exceeded maximum allowed size",
                            );
                            if !at_frame_boundary {
                                let _ = write_client_frame(stream, b"\n\n").await;
                            }
                            let _ = write_client_frame(stream, frame.as_bytes()).await;
                            // 已发出 HTTP 200 SSE 响应头，绝不能再返回 Err（外层会再写一份 HTTP 502 混入流正文）。
                            break;
                        }
                        if write_client_frame(stream, &chunk).await.is_err() {
                            break;
                        }
                        at_frame_boundary = update_sse_frame_boundary(&mut tail_bytes, &chunk);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let msg = format!("Upstream stream interrupted: {}", format_reqwest_error_chain(e));
                        let frame = crate::gateway::sse_frames::stream_interrupt_frame(
                            WireProtocolKind::OpenaiResponses,
                            &req_model,
                            &msg,
                        );
                        if !at_frame_boundary {
                            let _ = write_client_frame(stream, b"\n\n").await;
                        }
                        let _ = write_client_frame(stream, frame.as_bytes()).await;
                        break;
                    }
                }
            }
        }
        return Ok((status_code, total));
    }

    let resp_bytes = read_bounded_response_bytes(
        resp,
        MAX_UPSTREAM_BODY,
        std::time::Duration::from_secs(60),
        "Codex",
    )
    .await?;
    let content_type = header_ct.unwrap_or_else(|| {
        if resp_bytes.starts_with(b"event:") || resp_bytes.starts_with(b"data:") {
            "text/event-stream; charset=utf-8".to_string()
        } else {
            "application/json".to_string()
        }
    });
    let resp_len = resp_bytes.len();
    write_http_response(
        stream,
        &status_line,
        &content_type,
        &resp_bytes,
        &[("Cache-Control", "no-cache")],
    )
    .await
    .map_err(|e| format!("ERR_GATEWAY_CODEX_WRITEBACK_FAILED|{e}"))?;
    Ok((status_code, resp_len))
}
