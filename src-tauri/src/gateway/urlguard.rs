//! 上游地址与自定义请求头的安全校验。
//!
//! 这里只放纯函数：判断 URL / Host 头是否指向本机回环或局域网、校验账号自定义
//! `base_url`、拒绝会覆盖鉴权语义的自定义请求头。连接处理、路由与号池逻辑不在本模块。

pub(super) fn is_valid_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((bare, after)) = rest.split_once(']') else {
            return false;
        };
        if bare != "::1" {
            return false;
        }
        return match after {
            "" => true,
            _ => after
                .strip_prefix(':')
                .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok()),
        };
    }
    let (bare, port_ok) = match trimmed.split_once(':') {
        Some((h, p)) => (h, !p.is_empty() && p.parse::<u16>().is_ok()),
        None => (trimmed, true),
    };
    port_ok && (bare == "127.0.0.1" || bare.eq_ignore_ascii_case("localhost"))
}

/// 精确解析 http(s) URL 的主机名（处理端口 / userinfo / IPv6 方括号），
/// 防 `http://127.0.0.1.evil.com` 这类 starts_with 前缀绕过。
pub(super) fn http_host_of(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.host_str()
        .map(|h| {
            h.trim_matches(|c| c == '[' || c == ']')
                .to_ascii_lowercase()
        })
        .filter(|h| !h.is_empty())
}

pub(crate) fn is_loopback_http_url(raw: &str) -> bool {
    match http_host_of(raw) {
        Some(host) => {
            host == "localhost"
                || host
                    .parse::<std::net::Ipv4Addr>()
                    .map(|ip| ip.is_loopback())
                    .unwrap_or(false)
                || host
                    .parse::<std::net::Ipv6Addr>()
                    .map(|ip| ip.is_loopback())
                    .unwrap_or(false)
        }
        None => false,
    }
}

pub(crate) fn is_lan_http_url(raw: &str) -> bool {
    let Some(host) = http_host_of(raw) else {
        return false;
    };
    if host.ends_with(".local") || host == "host.docker.internal" {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let octets = ip.octets();
        return octets[0] == 10
            || (octets[0] == 172 && (16..=31).contains(&octets[1]))
            || (octets[0] == 192 && octets[1] == 168)
            || octets[0] == 127;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
        // 唯一本地 fc00::/7、链路本地 fe80::/10、回环 ::1 视为局域网可达
        return ip.is_unique_local() || ip.is_loopback() || (ip.segments()[0] & 0xffc0) == 0xfe80;
    }
    false
}

pub(super) fn validate_custom_base_url_with_lan(
    label: &str,
    custom_base: Option<String>,
    default_base: String,
    allow_lan_http: bool,
) -> Result<String, String> {
    let candidate = custom_base.unwrap_or(default_base);
    let trimmed = candidate.trim();
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return Err(format!("Invalid base_url format for account {label}"));
    };
    let is_https = parsed.scheme() == "https" && parsed.host_str().is_some();
    let is_loopback_http = parsed.scheme() == "http" && is_loopback_http_url(trimmed);
    let is_allowed_lan = parsed.scheme() == "http" && allow_lan_http && is_lan_http_url(trimmed);
    if !(is_https || is_loopback_http || is_allowed_lan) {
        return Err(format!(
            "Invalid base_url for account {label} (only https or localhost http is supported; for LAN http, enable \"Allow LAN HTTP\" in the vendor app)"
        ));
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_custom_base_url(
    label: &str,
    custom_base: Option<String>,
    default_base: String,
) -> Result<String, String> {
    validate_custom_base_url_with_lan(label, custom_base, default_base, false)
}

pub(crate) fn is_denied_custom_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "x-api-key"
            | "anthropic-version"
            | "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "content-type"
    )
}

pub(crate) fn is_denied_custom_header_for(name: &str, auth_header_name: Option<&str>) -> bool {
    is_denied_custom_header(name)
        || auth_header_name
            .map(str::trim)
            .filter(|h| !h.is_empty())
            .is_some_and(|ah| ah.eq_ignore_ascii_case(name.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_host_validation_rejects_trailing_junk_and_bad_ports() {
        assert!(is_valid_loopback_host("127.0.0.1"));
        assert!(is_valid_loopback_host("127.0.0.1:8187"));
        assert!(is_valid_loopback_host("localhost:8187"));
        assert!(is_valid_loopback_host("LOCALHOST"));
        assert!(is_valid_loopback_host("[::1]"));
        assert!(is_valid_loopback_host("[::1]:8187"));

        assert!(!is_valid_loopback_host("[::1]evil.com"));
        assert!(!is_valid_loopback_host("[127.0.0.1]"));
        assert!(!is_valid_loopback_host("localhost:abc:evil"));
        assert!(!is_valid_loopback_host("127.0.0.1:"));
        assert!(!is_valid_loopback_host("evil.com:8187"));
    }

    #[test]
    fn custom_header_denylist_blocks_dynamic_auth_header_case_insensitively() {
        assert!(is_denied_custom_header_for(
            "x-api-token",
            Some("X-Api-Token")
        ));
        assert!(!is_denied_custom_header_for(
            "x-custom-trace",
            Some("X-Api-Token")
        ));
    }
}
