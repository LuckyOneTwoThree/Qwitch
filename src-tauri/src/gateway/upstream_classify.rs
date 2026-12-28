//! 上游响应与错误文案的判定与脱敏。
//!
//! 网关要把一次上游失败归类成「鉴权失效 / 限流 / 风控挑战 / 账号封禁 / 可重试错误」，
//! 才能决定冷却账号、换号还是直接回错。这里只放纯判定函数与密钥脱敏，
//! 不碰号池状态与数据库；`cool_unusable_account` 这类带副作用的逻辑仍在 `mod.rs`。

use serde_json::Value;

/// 判定一次上游响应是否为「永久性鉴权失败」——这类失败重试无意义，
/// 应立即标记账号过期并返回可操作提示，而不是当作限流反复空转。
///
/// 覆盖：
/// - HTTP 401（所有工具的通用语义）
/// - 华为云 APIG.0301 `verify ak sk signature fail` / `the access key ... is not found`
/// - 华为云 STS 错误码（STS.0601 / 5_1806 token 过期）
pub(super) fn is_auth_expired_response(code: u16, body: &str) -> bool {
    if code == 401 {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("apig.0301")
        || lower.contains("apig.0602")
        || lower.contains("security token has expired")
        || lower.contains("verify ak sk signature")
        || lower.contains("access key") && lower.contains("not found")
        || lower.contains("sts.0601")
        || lower.contains("5_1806")
        || lower.contains("incorrect iam authentication")
}

/// 判定一次上游响应是否为「限流 / 并发会话数上限」——可短暂冷却并尝试 Failover 下一账号。
pub(super) fn is_concurrency_limit_response(code: u16, body: &str) -> bool {
    if code == 429 || is_minimax_1008_body(body) {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("tm.00001041")
        || body.contains("并发会话数已达上限")
        // Trae 等上游用 HTTP 400 + code 4011 表达限流（"exceeded the rate limit"），
        // 必须按限流处理：给账号打冷却并故障转移，否则限流账号会一直被优先打爆。
        || lower.contains("exceeded the rate limit")
        || lower.contains("rate limit exceeded")
}

/// MiniMax 的 `1008`（模型额度/余额不足）：业务码在响应体里，HTTP 状态可能是 200/4xx。
pub(super) fn is_minimax_1008_body(body: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(body.trim()) else {
        return false;
    };
    let is_1008 = |x: Option<&Value>| match x {
        Some(Value::Number(n)) => n.as_i64() == Some(1008),
        Some(Value::String(s)) => s.trim() == "1008",
        _ => false,
    };
    is_1008(v.get("status_code"))
        || is_1008(v.get("code"))
        || is_1008(v.pointer("/base_resp/status_code"))
        || is_1008(v.pointer("/error/code"))
}

/// 限流是否只应冷却「账号 × 模型」而非整号：
/// WorkBuddy 系的每日模型额度、MiniMax 的 1008 都是按模型计量，
/// 并发会话上限（`TM.00001041`）则是账号级，仍整号冷却。
pub(super) fn is_model_scoped_rate_limit(tool_id: &str, is_session_cap: bool, body: &str) -> bool {
    !is_session_cap
        && ((tool_id == "minimax_code_cn" && is_minimax_1008_body(body))
            || matches!(tool_id, "workbuddy" | "workbuddy_ai"))
}

/// 判定一次上游响应是否为「风控 / 人机验证挑战」——需要把账号冷却一段时间，
/// 而不是当作普通 HTTP 错误。
///
/// 豆包工作这类把网页接口当 API 用的出口会返回 403 + 「风控」「人机验证」文案。
/// 插件自己在内存里记了 5 分钟挑战态（`providers/doubaowork/protocol.rs`），
/// 但**网关的号池冷却层完全不知情**：403 既不匹配限流判定、也不匹配鉴权失效判定，
/// 于是落进普通 HttpError 分支——账号仍是第一优先级、仍被计为「可用」，
/// 每个请求都先打它一次、立刻 403、再切下一个号（白跑一次），
/// 号池 UI 上也看不到任何冷却态。
pub(super) fn is_risk_challenge_response(code: u16, body: &str) -> bool {
    if code != 403 && code != 429 {
        return false;
    }
    is_risk_challenge_message(body)
}

pub(super) fn is_risk_challenge_message(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    body.contains("风控")
        || body.contains("人机验证")
        || body.contains("验证") && body.contains("captcha")
        || lower.contains("captcha")
        || lower.contains("challenge")
        || lower.contains("risk_control")
        || lower.contains("access_rejected")
}

/// 流中断分支没有 HTTP 状态码可守卫，只能依赖更严格的显式风控词表，
/// 避免普通错误文案里的 `challenge` 等宽泛词误触发 60s 冷却。
pub(super) fn is_risk_challenge_stream_message(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    body.contains("风控")
        || body.contains("人机验证")
        || lower.contains("captcha")
        || lower.contains("risk_control")
        || lower.contains("access_rejected")
}

/// 判定一次上游响应是否为「豆包内容安全审核拦截」。
///
/// 豆包网页出口的审核话术是以正常流（200）或 502 下发的固定文案，与账号状态无关、
/// 且**概率性**触发——同一账号原样重发通常就过。因此这类失败既不冷却账号、
/// 也不标记过期，只当作可重试的上游错误：先同号重试一次，再交给号池换号。
pub(super) fn is_doubao_moderation_block(code: u16, body: &str) -> bool {
    code == 502
        && (body.contains(crate::gateway::doubao::DOUBAO_MODERATION_ERROR)
            || body.contains(crate::gateway::doubao::DOUBAO_MODERATION_MARKER))
}

/// 账号级不可用（封禁 / 停用）的默认冷却时长。
///
/// 上游通常会在文案里给出确切的恢复时间（见 [`account_unusable_recovery_ms`]），
/// 只有拿不到时间戳时才用这个兜底值：半小时。
pub(super) const ACCOUNT_UNUSABLE_COOLDOWN_MS: i64 = 30 * 60 * 1000;

/// 账号级不可用时，冷却时长的上限（30 天）。
///
/// 上游给的时间戳不一定可信（写错年份、写成本地时间当 UTC……）。超过这个上限就
/// 按上限算，避免一个手滑的日期把账号永久踢出调度。
pub(super) const ACCOUNT_UNUSABLE_COOLDOWN_MAX_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// 判定一条上游错误文案是不是「**这个账号**用不了了」。
///
/// 真机证据（`gateway_request_logs` id=1918，lobsterai 账号被厂商封禁）：
/// 「账号暂时无法使用相关服务，预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复。
///   请通过有道龙虾官方客户端或官网使用服务，勿通过第三方反向代理或插件转接、
///   共享本账号的服务额度。再次出现异常使用可能导致永久停用。」
///
/// 这类失败与「请求本身有问题」不同：换账号重试没有意义（封禁的是账号），
/// 重试同一个账号也没有意义（要等恢复时间）。不识别它的话，被封的账号会一直
/// 排在第一优先级，每次请求都先白打它一次再失败。
///
/// 注意只匹配「账号…无法使用 / 封禁 / 停用」这类**账号状态**表述；
/// 「勿通过第三方反向代理」只是厂商的合规提示，可能是任何错误都带的一句套话，
/// 不能单独作为判据（否则一次普通错误就会把好账号冷却掉）。
pub(super) fn is_account_unusable_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    msg.contains("账号暂时无法使用")
        || msg.contains("账号无法使用")
        || msg.contains("账号不可用")
        || msg.contains("账号已被封禁")
        || msg.contains("账号被封禁")
        || msg.contains("账号已封禁")
        || msg.contains("账号已被停用")
        || msg.contains("账号已停用")
        || msg.contains("账号已被限制")
        || msg.contains("账号异常")
        || lower.contains("account has been banned")
        || lower.contains("account is banned")
        || lower.contains("account is unavailable")
        || lower.contains("account temporarily unavailable")
        || lower.contains("account has been suspended")
        || lower.contains("account suspended")
}

/// 从上游文案里解析「账号恢复时间」，用于把冷却精确到那一刻。
///
/// 形如「预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复」。
/// 文案里的时区偏移从 `(UTC+08:00)` 里读；读不到就按 +08:00（实测文案如此）。
pub(super) fn account_unusable_recovery_ms(msg: &str) -> Option<i64> {
    const DT_LEN: usize = 19; // "2026-12-09 09:47:47"
                              // 逐字符边界推进：中文文案里多字节字符很常见，按字节盲切会 panic。
    for (i, _) in msg.char_indices() {
        if i + DT_LEN > msg.len() {
            break;
        }
        if !msg.is_char_boundary(i + DT_LEN) {
            continue;
        }
        let window = &msg[i..i + DT_LEN];
        let shape_ok = window
            .as_bytes()
            .iter()
            .enumerate()
            .all(|(idx, b)| match idx {
                4 | 7 => *b == b'-',
                10 => *b == b' ',
                13 | 16 => *b == b':',
                _ => b.is_ascii_digit(),
            });
        if shape_ok {
            let tail = &msg[i + DT_LEN..];
            // 「恢复」二字必须紧邻时间戳（最多 24 个字符内），避免误抓别处的时间
            if let Some(rel) = tail.find("恢复") {
                if rel <= 24 {
                    let Ok(naive) =
                        chrono::NaiveDateTime::parse_from_str(window, "%Y-%m-%d %H:%M:%S")
                    else {
                        continue;
                    };
                    // 时区提示写在时间戳与「恢复」之间：形如 " (UTC+08:00) "
                    let offset = parse_utc_offset_hint(&tail[..rel]).unwrap_or(8 * 3600);
                    let utc_secs = naive.and_utc().timestamp() - offset;
                    return Some(utc_secs * 1000);
                }
            }
        }
    }
    None
}

/// 从 `(UTC+08:00)` / `(UTC-05:00)` 里解析时区偏移秒数。
pub(super) fn parse_utc_offset_hint(text: &str) -> Option<i64> {
    let start = text.find("(UTC")?;
    let rest = &text[start..];
    let end = rest.find(')')?;
    let inner = &rest[4..end]; // "+08:00" / "-05:00"
    let sign = match inner.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let body = &inner[1..];
    let (hh, mm) = body.split_once(':')?;
    let hh: i64 = hh.parse().ok()?;
    let mm: i64 = mm.parse().ok()?;
    Some(sign * (hh * 3600 + mm * 60))
}

/// 传输层瞬时错误（连接被拒 / 超时 / 握手失败 / 连接被重置）。
///
/// 这类错误在同一个账号上重试一次往往就过（真机日志里 lobsterai 的
/// `error sending request` 就是这种），但旧逻辑把它当终态直接 break，
/// 于是单账号号池的每一次抖动都变成一次用户可见的报错。
pub(super) fn is_transient_transport_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "error sending request",
        "connection reset",
        "connection refused",
        "connection closed",
        "broken pipe",
        "timed out",
        "timeout",
        "tls",
        "handshake",
        "dns",
        "unexpected eof",
        "incomplete message",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 从上游错误体里提炼一段人类可读的凭据失效原因（尽量含 error_code/error_msg）。
pub(super) fn auth_expired_reason(tool_id: &str, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        let msg = v
            .get("error_msg")
            .or_else(|| v.get("message"))
            .or_else(|| v.get("error_description"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let code = v
            .get("error_code")
            .or_else(|| v.get("code"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if !msg.is_empty() || !code.is_empty() {
            let base = if code.is_empty() {
                msg.to_string()
            } else if msg.is_empty() {
                code.to_string()
            } else {
                format!("{code}: {msg}")
            };
            let base = redact_secrets(&base);
            if tool_id == "codearts" {
                return format!("ERR_GATEWAY_CODEARTS_CREDENTIAL_EXPIRED|{base}");
            }
            return base;
        }
    }
    let raw_snippet: String = body.chars().take(160 + 256).collect();
    let snippet = redact_secrets(&raw_snippet);
    snippet.chars().take(160).collect()
}

/// 上游错误体 → 可直接进 `RoutingAttempt.detail` / 回给客户端的片段。
///
/// `detail` 会随 `attempts_json` 落进 SQLite 并在观测页展示，同一段文本还会被当作
/// 失败摘要回给客户端，因此上游原文必须**先脱敏再截断**（对更宽前缀脱敏后再切到 `take`），
/// 避免 `sk-...` / `eyJ...` 等长密钥正好落在截断边界处因残余长度 < 16 而绕过脱敏。
pub(super) fn redact_upstream_body(body: &str, take: usize) -> String {
    let wide: String = body.chars().take(take.saturating_add(256)).collect();
    redact_secrets(&wide).chars().take(take).collect()
}

/// 上游错误体里常回显请求里的凭据（Bearer、access_token、api_key、JWT、sk- 前缀密钥等）。
/// 这些串会随 routing attempt 落库并在观测页展示，必须在入库前抹掉。
pub(crate) fn redact_secrets(input: &str) -> String {
    const SENSITIVE_KEYS: [&str; 8] = [
        "access_token",
        "refresh_token",
        "client_secret",
        "authorization",
        "api_key",
        "apikey",
        "token",
        "secret",
    ];
    fn starts_with_ci(rest: &str, key: &str) -> bool {
        rest.as_bytes()
            .get(..key.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(key.as_bytes()))
    }
    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }
    fn is_value_delimiter(b: u8) -> bool {
        b.is_ascii_whitespace()
            || matches!(
                b,
                b'"' | b'\'' | b'&' | b',' | b'}' | b']' | b';' | b'<' | b'>'
            )
    }
    /// 匹配 `Bearer` / `Basic` 认证方案（大小写不敏感），返回规范化方案名与令牌起始位置。
    fn match_auth_scheme(input: &str, start: usize) -> Option<(&'static str, usize)> {
        let rest = input.get(start..)?;
        let bytes = input.as_bytes();
        for (scheme, canonical) in [("bearer", "Bearer"), ("basic", "Basic")] {
            if starts_with_ci(rest, scheme) {
                let mut j = start + scheme.len();
                if bytes.get(j).is_some_and(|b| b.is_ascii_whitespace()) {
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    return Some((canonical, j));
                }
            }
        }
        None
    }
    /// 从令牌起始位置跳到分隔符，返回令牌结束位置。
    fn skip_token(bytes: &[u8], mut j: usize) -> usize {
        while j < bytes.len() && !is_value_delimiter(bytes[j]) {
            j += 1;
        }
        j
    }

    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &input[i..];
        // 词边界：避免把 `mytoken=...` 里的 token 半截当敏感键
        let boundary = i == 0 || !is_ident_byte(bytes[i - 1]);
        // Bearer <token> / Basic <token>
        // 必须走 `starts_with_ci`（内部按 `as_bytes().get(..len)` 比较）：直接对 `&str`
        // 下标切片 `rest[..7]` 会在第 7 字节落在多字节字符中间时 panic
        // （如 "认证失败：凭据已过期"，第 7 字节是 '失' 的第 2 个字节）。上游中文鉴权
        // 错误体极常见，这条一旦 panic 就是连接任务直接 unwinding、既不 failover 也不落观测。
        if boundary {
            if let Some((scheme, token_start)) = match_auth_scheme(input, i) {
                out.push_str(scheme);
                out.push_str(" ***");
                i = skip_token(bytes, token_start);
                continue;
            }
        }
        // key=value / "key":"value" / Authorization: Bearer ... / Authorization: Basic ...
        if boundary {
            if let Some(key) = SENSITIVE_KEYS.iter().find(|k| starts_with_ci(rest, k)) {
                let mut j = i + key.len();
                // JSON 形态：键名后面先跟一个闭合引号，再跟冒号
                if bytes.get(j) == Some(&b'"') {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if matches!(bytes.get(j), Some(b'=') | Some(b':')) {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    // 值的起始引号（JSON / 带引号字符串）
                    if bytes.get(j) == Some(&b'"') {
                        j += 1;
                    }
                    // 敏感键的值若是 Bearer/Basic 认证头，必须连同 scheme 后的整段令牌
                    // 一起脱敏；否则空格会被当作分隔符，只抹掉 Bearer 而泄漏真实令牌。
                    if let Some((scheme, token_start)) = match_auth_scheme(input, j) {
                        out.push_str(scheme);
                        out.push_str(" ***");
                        i = skip_token(bytes, token_start);
                        continue;
                    }
                    let value_start = j;
                    j = skip_token(bytes, j);
                    if j > value_start {
                        out.push_str("***");
                        i = j;
                        continue;
                    }
                }
            }
        }
        // sk- 前缀密钥与 JWT（eyJ...）等长串
        if boundary && (rest.starts_with("sk-") || rest.starts_with("eyJ")) {
            let mut j = i;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric()
                    || bytes[j] == b'-'
                    || bytes[j] == b'_'
                    || bytes[j] == b'.')
            {
                j += 1;
            }
            if j - i >= 16 {
                out.push_str("***");
                i = j;
                continue;
            }
        }
        // 其余字符按 UTF-8 边界原样复制
        let ch = rest.chars().next().unwrap_or('?');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn is_session_cap_body(body_txt: &str) -> bool {
    let lower = body_txt.to_ascii_lowercase();
    lower.contains("tm.00001041") || body_txt.contains("并发会话数已达上限")
}

/// 统一解析单帧 SSE/JSON 错误载荷（同时覆盖顶层 `error`、Responses `response.failed`、
/// 以及 MiniMax `base_resp.status_code != 0`）。
///
/// 返回 `(建议 HTTP 状态码, 优先 ERR_* 业务码的脱敏消息)`，供缓冲路径与跨协议中继共用。
pub(super) fn sse_error_frame_detail(v: &Value) -> Option<(u16, String)> {
    let type_is_error = matches!(
        v.get("type").and_then(Value::as_str),
        Some("error") | Some("response.failed")
    );
    let non_empty_error = |e: &Value| match e {
        Value::Null => false,
        Value::Object(o) => !o.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    };
    let err_obj = v
        .get("error")
        .filter(|e| non_empty_error(e))
        .or_else(|| v.pointer("/response/error").filter(|e| non_empty_error(e)));

    if !type_is_error && err_obj.is_none() {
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
                let http_status = if code == 1008 { 429 } else { 502 };
                return Some((http_status, super::redact_secrets(&raw)));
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
    let err_code_business = pick(&[v.pointer("/error/code"), v.pointer("/response/error/code")])
        .filter(|code| code.starts_with("ERR_"));
    let msg = err_code_business
        .or_else(|| {
            pick(&[
                v.pointer("/error/message"),
                v.pointer("/error/msg"),
                v.pointer("/response/error/message"),
                v.get("message"),
                v.pointer("/error"),
                v.pointer("/error/code"),
                v.pointer("/error/type"),
                v.pointer("/response/error/code"),
            ])
        })
        .unwrap_or_else(|| "ERR_GATEWAY_UPSTREAM_STREAM_ERROR".to_string());
    let err_type = err_obj
        .and_then(|e| e.get("type"))
        .and_then(Value::as_str)
        .or_else(|| v.pointer("/error/type").and_then(Value::as_str))
        .or_else(|| v.pointer("/response/error/type").and_then(Value::as_str));
    let http_status = match err_type {
        Some("rate_limit_cooldown") | Some("rate_limit_error") => 429,
        Some("auth_expired") | Some("authentication_error") => 401,
        _ => 502,
    };
    Some((http_status, super::redact_secrets(&msg)))
}

/// 从「以 SSE 形式返回的」缓冲体里找出第一帧结构化错误。
///
/// 豆包工作这类出口在流式实现下会把上游错误写成 `data: {"error":…}`，
/// Responses 上游会把错误写成 `data: {"type":"response.failed","response":{"error":…}}`；
/// 缓冲路径若直接交给解析器会得到「成功的空回复」——这里统一还原为错误状态码与消息。
pub(crate) fn first_sse_error_frame(raw: &str) -> Option<(u16, String)> {
    for line in raw.lines() {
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
        if let Some(hit) = sse_error_frame_detail(&v) {
            return Some(hit);
        }
    }
    None
}

/// 2xx 的响应体里也可能写着错误：上游把鉴权失效 / 限流 / 内部错误塞进 200 的 body
/// （或以 `data: {"error":…}` 帧收尾）。原样交给解析器会得到「成功的空回复」——
/// 比报错更难排查，而且不会冷却、不会切号。这里把它还原成可路由的错误状态码，
/// 让缓冲路径与真实 4xx/5xx 走同一套冷却 / 标过期 / 故障转移逻辑。
pub(super) fn error_code_in_success_body(body_txt: &str) -> Option<u16> {
    let trimmed = body_txt.trim();
    if let Some((code, _)) = first_sse_error_frame(trimmed) {
        return Some(code);
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return None;
    };
    if !v.is_object() {
        return None;
    }
    if is_minimax_1008_body(trimmed) {
        return Some(429);
    }
    // `"error": null` / `"error": {}` 在部分兼容实现里是正常响应的字段，不能当错误
    let has_error_field = v.get("error").is_some_and(|e| match e {
        Value::Null => false,
        Value::Object(o) => !o.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    });
    let type_is_error = v.get("type").and_then(Value::as_str) == Some("error")
        || v.get("object").and_then(Value::as_str) == Some("error");
    if !has_error_field && !type_is_error {
        return None;
    }
    if is_auth_expired_response(200, trimmed) {
        Some(401)
    } else if is_concurrency_limit_response(200, trimmed) || looks_like_rate_limit_body(trimmed) {
        Some(429)
    } else if looks_like_auth_error_body(trimmed) {
        // 显式鉴权类错误类型（如 `{"error":{"type":"auth_expired"}}`）：不依赖厂商
        // 错误码 needle，直接按 401 处理，才能进入单飞刷新分支而不是当成通用 502。
        Some(401)
    } else {
        Some(502)
    }
}

/// 2xx 响应体里的错误是否属于「限流」类（可冷却 + Failover）。
///
/// 注意不含 `overloaded`：Anthropic 的 overloaded_error 属于服务端过载，走通用 502
/// failover 即可（保持既有语义），不属于需要给该账号打冷却的限流。
pub(super) fn looks_like_rate_limit_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    [
        "rate_limit",
        "exceeded the rate limit",
        "rate limit exceeded",
        "too many requests",
        "throttl",
        "insufficient_quota",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 2xx 响应体里的错误是否属于「凭据/鉴权」类。
///
/// `is_auth_expired_response` 只认华为云一类厂商错误码；而多数兼容实现用
/// `error.type` / `error.code` 表达鉴权失效（`auth_expired`、`authentication_error`、
/// `invalid_api_key`…）。这类体若不识成 401，就会被归成通用 502，既不触发
/// `auto_refresh_on_401` 单飞刷新，也不会把账号标过期。
pub(super) fn looks_like_auth_error_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    [
        "auth_expired",
        "authentication_error",
        "invalid_api_key",
        "invalid_token",
        "token_expired",
        "unauthorized",
        "permission_denied",
        "insufficient_permissions",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 把 2xx 响应体里的错误还原成可路由的错误状态码。
///
/// 必须在「是否要单飞刷新」判定**之前**执行：否则 200 + 鉴权错误体的响应会在刷新
/// 判定时以 `(200, ...)` 落空（`is_auth_expired_response(200, ..)` 不命中厂商码），
/// 等还原成 401 时刷新早已错过。
pub(super) fn normalize_success_body_error(res: &mut Result<(u16, String), String>) {
    if let Ok((code, body)) = res {
        if (200..300).contains(code) {
            if let Some(err_code) = error_code_in_success_body(body) {
                let body = body.clone();
                *res = Ok((err_code, body));
            }
        }
    }
}
