//! 客户端与上游之间的帧级 I/O 与超时。
//!
//! 带超时地写客户端帧 / HTTP 响应、有界读取上游响应体、等待上游响应头的超时，
//! 以及 `reqwest::Error` 的 source 链展开与脱敏。SSE 帧的内容语义在 `sse_frames`。

use tokio::net::TcpStream;

use super::upstream_classify::redact_upstream_body;

pub(super) async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    // 头与正文都必须限时写：慢读/挂起客户端会让 write_all 永久阻塞并一直占着并发 permit。
    write_client_frame(stream, head.as_bytes()).await?;
    write_client_frame(stream, body).await
}

/// 读取上游响应体的字节上限（64 MB）：超过即拒绝，避免异常上游把内存撑爆。
pub(super) const MAX_UPSTREAM_BODY: u64 = 64 * 1024 * 1024;

pub(super) const SSE_RELAY_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// 等待上游返回 HTTP 响应头的超时（流式客户端不设总超时，建连后若上游一直不回响应头需兜底）。
pub(crate) const SSE_RESPONSE_HEAD_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(180);

/// 空闲超时提示文案：与 [`SSE_RELAY_IDLE_TIMEOUT`] 绑定，避免改超时常量时文案仍是旧值。
pub(super) const SSE_IDLE_TIMEOUT_MESSAGE: &str =
    "Upstream sent no data for 180 seconds; stream interrupted";

/// 展开 `reqwest::Error` 的 `source()` 链并脱敏截断，避免 `error decoding response body`
/// 掩盖底层的 `unexpected EOF` / `connection reset` / `timed out` / `RST_STREAM` 原因。
pub(crate) fn format_reqwest_error_chain(err: reqwest::Error) -> String {
    use std::error::Error;
    let err = err.without_url();
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(src) = cur {
        let msg = src.to_string();
        if !msg.trim().is_empty() && parts.last().is_none_or(|prev| prev != &msg) {
            parts.push(msg);
        }
        cur = src.source();
    }
    redact_upstream_body(&parts.join(": "), 320)
}

/// 为不设总超时的流式请求加上响应头等待超时（180s）。
pub(crate) async fn send_with_head_timeout(
    req: reqwest::RequestBuilder,
    label: &str,
) -> Result<reqwest::Response, String> {
    match tokio::time::timeout(SSE_RESPONSE_HEAD_TIMEOUT, req.send()).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(e)) => {
            let detail = format_reqwest_error_chain(e);
            if label.is_empty() {
                Err(format!("ERR_GATEWAY_UPSTREAM_REQUEST_FAILED|{detail}"))
            } else {
                Err(format!(
                    "ERR_GATEWAY_UPSTREAM_REQUEST_FAILED|{label} / {detail}"
                ))
            }
        }
        Err(_) => {
            if label.is_empty() {
                Err("ERR_GATEWAY_UPSTREAM_HEADER_TIMEOUT_180".to_string())
            } else {
                Err(format!("ERR_GATEWAY_UPSTREAM_HEADER_TIMEOUT_180|{label}"))
            }
        }
    }
}

/// 向客户端写一帧的写超时：慢读/挂起客户端（TCP 窗口为 0）会让 write_all 永久阻塞，
/// 从而一直持有连接信号量 permit；128 个这类连接即可耗尽并发额度导致新连接 503。
/// 超时即丢弃该连接（I/O 错误返回，连接任务结束并释放 permit）。
pub(super) const CLIENT_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// 带超时地向客户端写入一整块并 flush。超时返回 TimedOut I/O 错误，供调用方终止连接释放资源。
pub(super) async fn write_client_frame(
    stream: &mut TcpStream,
    bytes: &[u8],
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    match tokio::time::timeout(CLIENT_WRITE_TIMEOUT, async {
        stream.write_all(bytes).await?;
        stream.flush().await
    })
    .await
    {
        Ok(r) => r,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "Write to client timed out (likely a slow or stalled connection); connection closed",
        )),
    }
}

pub(super) async fn read_bounded_response_bytes(
    mut resp: reqwest::Response,
    max_bytes: u64,
    idle_timeout: std::time::Duration,
    label: &str,
) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|len| len > max_bytes) {
        return Err(format!(
            "Upstream response body from {label} exceeded {} MB and was rejected",
            max_bytes / (1024 * 1024)
        ));
    }
    let mut bytes = Vec::new();
    loop {
        match tokio::time::timeout(idle_timeout, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                if (bytes.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
                    return Err(format!(
                        "Upstream response body from {label} exceeded {} MB and was rejected",
                        max_bytes / (1024 * 1024)
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => {
                return Err(format!(
                    "Failed to read response from {label}: {}",
                    format_reqwest_error_chain(e)
                ))
            }
            Err(_) => return Err(format!("Timed out reading response from {label}")),
        }
    }
    Ok(bytes)
}

pub(crate) async fn read_bounded_response_text(
    mut resp: reqwest::Response,
    label: &str,
) -> Result<String, String> {
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_UPSTREAM_BODY)
    {
        return Err(format!(
            "Upstream response body from {label} exceeded {} MB and was rejected",
            MAX_UPSTREAM_BODY / (1024 * 1024)
        ));
    }
    let mut bytes = Vec::new();
    loop {
        match tokio::time::timeout(SSE_RELAY_IDLE_TIMEOUT, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                if bytes.len() as u64 + chunk.len() as u64 > MAX_UPSTREAM_BODY {
                    return Err(format!(
                        "Upstream response body from {label} exceeded {} MB and was rejected",
                        MAX_UPSTREAM_BODY / (1024 * 1024)
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => {
                return Err(format!(
                    "Failed to read response from {label}: {}",
                    format_reqwest_error_chain(e)
                ))
            }
            Err(_) => {
                return Err(format!(
                    "Timed out reading response from {label} ({}s)",
                    SSE_RELAY_IDLE_TIMEOUT.as_secs()
                ))
            }
        }
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}
