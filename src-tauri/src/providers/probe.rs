use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use crate::domain::{
    apply_live_context_limits, dedup_model_options, normalize_upstream_model, ContextWindowTier,
    CredentialEnvelope, CredentialPayload, UpstreamModelOption,
};

/// 探测超时。
///
/// 历史实现为 4s，海外/中转上游（OpenRouter、Anthropic 兼容站、火山方舟等）
/// 在冷链路上经常超过该阈值，导致「探测失败 → 回退静态表 → 缓存锁死旧模型」。
const DISCOVERY_TIMEOUT_SECS: u64 = 10;

/// 推理探测（真的发一次补全）的超时。推理型模型哪怕只回 1 个 token，
/// 也可能先思考十几秒；沿用目录探测的 10s 会把可用 Key 判成超时。
const INFERENCE_PROBE_TIMEOUT_SECS: u64 = 20;

/// 推理探测最多换几个候选模型重试（仅限 400/404/422 这类「换模型可能好」的错误）。
const MAX_INFERENCE_PROBE_ATTEMPTS: usize = 2;

pub(crate) const DECRYPTED_TOKEN_FILE: &str = "decrypted_token.txt";

pub(crate) fn discovery_http_client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(DISCOVERY_TIMEOUT_SECS))
                .redirect(crate::adapter::common::same_host_redirect_policy())
                .build()
                .map_err(|e| format!("ERR_MODEL_PROBE_HTTP_CLIENT_FAILED|{e}"))
        })
        .clone()
}

/// 推理探测单独用更长的超时：/models 只是列目录，秒级返回；而真实补全哪怕只要 1 个
/// token，推理型模型也可能先「想」十几秒。沿用 10s 的目录超时会把可用 Key 判成超时。
pub(crate) fn inference_http_client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(INFERENCE_PROBE_TIMEOUT_SECS))
                .redirect(crate::adapter::common::same_host_redirect_policy())
                .build()
                .map_err(|e| format!("ERR_MODEL_INFER_HTTP_CLIENT_FAILED|{e}"))
        })
        .clone()
}

/// 推理探测的候选模型：显式指定 > 该 Key 自己列出的模型 > 厂商预设模型。
///
/// 显式指定时只探测该模型（用户就是想知道这一个通不通），不再拿别的模型顶替；
/// 否则去重后最多取 3 个，实际只会用到前 `MAX_INFERENCE_PROBE_ATTEMPTS` 个。
pub(crate) fn candidate_probe_models(
    explicit: Option<&str>,
    fallback_models: &[crate::domain::ApiManualModelEntry],
    discovered: &[UpstreamModelOption],
) -> Vec<String> {
    fn push(out: &mut Vec<String>, candidate: Option<&str>) {
        let Some(id) = candidate.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        if !out.iter().any(|existing| existing == id) {
            out.push(id.to_string());
        }
    }

    let mut out: Vec<String> = Vec::new();
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(id.to_string());
        return out;
    }
    for m in discovered {
        let wire = m.vendor_wire_id.trim();
        push(&mut out, Some(if wire.is_empty() { &m.id } else { wire }));
    }
    for m in fallback_models {
        let wire = m.vendor_wire_id.as_deref().map(str::trim).unwrap_or("");
        push(&mut out, Some(if wire.is_empty() { &m.id } else { wire }));
    }

    out.truncate(3);
    out
}

/// 判断是否为应被过滤的噪声变体。
///
/// 历史实现包含 `lower.ends_with("-max")`，把 `qwen4-max`、`qwen3.8-max`、
/// `gpt-4-max` 等**正常主力模型**一并过滤掉。静态目录里这些模型是明确存在的
/// （见 domain/pools.rs 的 qoder_cn / trae_cn 目录），一旦实时探测把它们滤掉，
/// 实时结果反而比静态兜底更差 —— 这正是「部分工具模型不完整」的直接原因之一。
/// 现已移除该规则；噪声过滤只保留自动路由、搜索/子智能体等确实不应作为
/// 手动可选模型的伪条目。
pub(crate) fn is_noise_variant_id(raw_id: &str) -> bool {
    let lower = raw_id.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "default"
        // 纯自动路由入口（不是可选模型）
        || lower == "auto"
        || lower.contains("_advisor")
        || lower.ends_with("-auto")
        || lower.contains("subagent")
        || lower.contains("sub_agent")
        || lower.contains("search_agent")
        || lower == "sagitta"
        || lower == "aquila"
        || lower == "doubao-for-auto"
        || lower == "minimax-image"
        || lower.starts_with("minimax-hailuo")
        // Trae 内部测试/变体/自定义槽位/搜索子代理
        || lower.ends_with("__dev")
        || lower.ends_with("__max")
        || lower.starts_with("custom_model")
        || lower.contains("explore-agent")
        || lower.starts_with("file-search")
        // WorkBuddy 多模态/补全/内部路由预设
        || lower.contains("-video-")
        || lower.ends_with("-video")
        || lower.contains("-image-")
        || lower.ends_with("-image")
        || lower.starts_with("codewise-")
        || lower == "completion"
        || lower == "completions"
        || lower.ends_with("-completion")
        || lower.ends_with("-completions")
        || lower.starts_with("default-1.")
        || lower.starts_with("hy4-preview-")
        || matches!(
            lower.as_str(),
            "fast-model" | "balanced-model" | "deep-model" | "quick-answer" | "wb-lite"
        )
}

pub(crate) fn as_opt_f64(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// magpie 的 provider 目录缓存候选路径。
///
/// magpie 在 macOS/Linux 上写 `~/.config/magpie/`；Windows 原生构建按 Electron 惯例
/// 落在 `%APPDATA%\magpie\`（个别版本用 `%LOCALAPPDATA%`）。此前只拼 `~/.config`，
/// 导致 Windows 上这条「二级真实目录缓存」永远命不中，模型列表只能退回内置/在线探测。
pub(crate) fn magpie_provider_cache_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        paths.push(
            PathBuf::from(home)
                .join(".config")
                .join("magpie")
                .join("plugin-providers.json"),
        );
    }
    if let Some(roaming) = std::env::var_os("APPDATA") {
        paths.push(
            PathBuf::from(roaming)
                .join("magpie")
                .join("plugin-providers.json"),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        paths.push(
            PathBuf::from(local)
                .join("magpie")
                .join("plugin-providers.json"),
        );
    }
    paths
}

/// 解析多档位上下文窗口对象（如 Trae `{"dev": 256000, "max": 1000000}`），按 tokens 升序去重。
pub(crate) fn parse_context_window_tiers(val: &Value) -> Vec<ContextWindowTier> {
    let Some(map) = val.as_object() else {
        return Vec::new();
    };
    let mut tiers = Vec::new();
    let mut seen_keys = HashSet::new();
    for (k, v) in map {
        let key = k.trim().to_ascii_lowercase();
        if key.is_empty() || !seen_keys.insert(key.clone()) {
            continue;
        }
        let Some(tokens) = v.as_u64().filter(|&n| n > 0) else {
            continue;
        };
        tiers.push(ContextWindowTier {
            // label 保持语言无关（上游档位 key），展示侧按 key 查词典；
            // 写死中文会让英文界面直接漏出。
            label: key.clone(),
            key,
            tokens,
        });
    }
    tiers.sort_by(|a, b| a.tokens.cmp(&b.tokens).then_with(|| a.key.cmp(&b.key)));
    tiers
}

/// 仅当多档位存在至少两个不同的有效 token 上限时，才视为真多档位（过滤 dev == max 同值伪多档）。
pub(crate) fn has_distinct_tiers(tiers: &[ContextWindowTier]) -> bool {
    let mut distinct = HashSet::new();
    for t in tiers {
        if t.tokens > 0 {
            distinct.insert(t.tokens);
            if distinct.len() >= 2 {
                return true;
            }
        }
    }
    false
}

/// 从上游模型 JSON 节点提取实测上下文窗口、最大输出与多档位信息。
pub(crate) fn extract_live_context_limits(
    obj: &Value,
) -> (Option<u64>, Option<u64>, Vec<ContextWindowTier>) {
    let tiers = obj
        .get("context_window_tokens")
        .map(parse_context_window_tiers)
        .unwrap_or_default();

    let scalar_ctx = [
        obj.pointer("/limit/context"),
        obj.get("context_window"),
        obj.get("contextWindow"),
        obj.get("context_length"),
        obj.get("contextLength"),
        obj.get("max_context_length"),
        obj.get("maxContextLength"),
        obj.get("max_context_tokens"),
        obj.get("maxContextTokens"),
        obj.get("max_input_tokens"),
        obj.get("maxInputTokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_u64().filter(|&n| n > 0));

    // Trae 网关 `chat_v3` 当前命中标准档（dev），因此多档位存在时以 dev 档或最小档作为有效默认上下文
    let effective_ctx = if !tiers.is_empty() {
        tiers
            .iter()
            .find(|t| t.key == "dev")
            .or_else(|| tiers.first())
            .map(|t| t.tokens)
    } else {
        scalar_ctx
    };

    let max_out = [
        obj.pointer("/limit/output"),
        obj.get("max_output_tokens"),
        obj.get("maxOutputTokens"),
        obj.get("max_tokens"),
        obj.get("maxTokens"),
        obj.get("max_completion_tokens"),
        obj.get("maxCompletionTokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_u64().filter(|&n| n > 0));

    (effective_ctx, max_out, tiers)
}

/// 从常见响应结构中提取模型数组。
///
/// 兼容 `data` / `models` / `items` / `list` 以及根级数组，
/// 单条模型的 id 支持 `id` / `model` / `name`。
pub fn parse_openai_models_list(tool_id: &str, body: &Value) -> Vec<UpstreamModelOption> {
    let arr = ["data", "models", "items", "list"]
        .iter()
        .find_map(|k| body.get(*k).and_then(|v| v.as_array()))
        .or_else(|| body.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for m in arr {
        let Some(raw_id) = m
            .get("id")
            .or_else(|| m.get("model"))
            .or_else(|| m.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
        else {
            continue;
        };
        if raw_id.is_empty() {
            continue;
        }
        let display = m
            .get("display_name")
            .or_else(|| m.get("name"))
            .or_else(|| m.get("displayName"))
            .and_then(|v| v.as_str());
        let mut opt = normalize_upstream_model(tool_id, raw_id, display, None, false, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(&m);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    }
    dedup_model_options(out)
}

/// 拼接 OpenAI 兼容的 `/models` 端点。
///
/// 历史实现只在 `base_url` 以 `/v1` 结尾时才避免重复拼接，导致智谱
/// `/api/paas/v4`、火山方舟 `/api/v3`、Gemini `/v1beta/openai` 被拼成
/// `/v4/v1/models` 之类的非法路径并 404。现改为：路径中**任一段**已是版本号
/// （`v1` / `v3` / `v4` / `v1beta` …）时直接追加 `/models`。
pub fn build_models_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let path_part = trimmed
        .split_once("://")
        .map(|(_, rest)| rest.split_once('/').map(|(_, p)| p).unwrap_or(""))
        .unwrap_or(trimmed);
    let has_version = path_part.split('/').any(|seg| {
        let s = seg.to_ascii_lowercase();
        s.len() > 1 && s.starts_with('v') && s[1..].starts_with(|c: char| c.is_ascii_digit())
    });
    if has_version {
        format!("{trimmed}/models")
    } else {
        format!("{trimmed}/v1/models")
    }
}

/// 判断自定义网关是否使用 Anthropic 风格鉴权（`x-api-key` + `anthropic-version`）。
pub(crate) fn is_anthropic_style_base(base_url: &str) -> bool {
    base_url.to_ascii_lowercase().contains("anthropic")
}

pub(crate) fn extract_snapshot_file_json(
    files: &HashMap<String, String>,
    key: &str,
) -> Option<Value> {
    let b64 = files.get(key)?;
    let bytes = BASE64.decode(b64).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn extract_snapshot_plain_string(
    files: &HashMap<String, String>,
    key: &str,
) -> Option<String> {
    let b64 = files.get(key)?;
    let bytes = BASE64.decode(b64).ok()?;
    let s = String::from_utf8(bytes).ok()?.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 通用凭据提取：`(token, base_url, machine_id)`。
///
/// 各工具的快照键名互不相同，历史实现只认 `decrypted_token.txt` / `machine_id`，
/// 导致 Trae 的 `icube_auth_entries.json`、Qoder 的 `auth.machine-id` 读不到。
pub(crate) fn extract_token_and_extra(
    cred: &CredentialEnvelope,
) -> (Option<String>, Option<String>, Option<String>) {
    match &cred.payload {
        CredentialPayload::Token {
            access_token,
            extra,
            ..
        } => (
            Some(access_token.clone()).filter(|s| !s.trim().is_empty()),
            extra.get("base_url").cloned(),
            extra.get("machine_id").cloned(),
        ),
        CredentialPayload::LocalSnapshot { files } => {
            let tok = extract_snapshot_plain_string(files, DECRYPTED_TOKEN_FILE)
                .or_else(|| extract_snapshot_plain_string(files, "access_token.txt"))
                .or_else(|| extract_trae_token_from_auth_entries(files))
                .or_else(|| extract_minimax_token_from_auth_json(files));
            let mid = extract_snapshot_plain_string(files, QODER_MACHINE_ID_FILE)
                .or_else(|| extract_snapshot_plain_string(files, "machine_id"));
            (tok, None, mid)
        }
        CredentialPayload::Cookies { .. } => (None, None, None),
    }
}

pub(crate) async fn try_probe_live_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    if let Some(provider) = crate::providers::find(&cred.tool_id) {
        if provider.id == cred.tool_id.as_str() {
            if let Some(probe) = provider.probe_models {
                return probe(cred).await;
            }
        }
    }
    match cred.tool_id.as_str() {
        "custom_api_key" => {
            let (token_opt, base_opt, _) = extract_token_and_extra(cred);
            let token = token_opt.ok_or_else(|| "ERR_CUSTOM_API_KEY_MISSING".to_string())?;
            let base = base_opt
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://api.openai.com".into());
            let anthropic_style = is_anthropic_style_base(&base);
            let mut all: Vec<UpstreamModelOption> = Vec::new();
            let mut next_after: Option<String> = None;
            for page in 0..10 {
                let url = build_models_endpoint(&base);
                let mut req = client.get(&url).header("Accept", "application/json");
                // 鉴权头按协议分开发送：同时发送 Bearer 与 x-api-key 会被部分严格
                // 中转站直接 400/403 拒收。
                if anthropic_style {
                    req = req
                        .header("x-api-key", &token)
                        .header("anthropic-version", "2023-06-01");
                } else {
                    req = req.bearer_auth(&token);
                }
                if let Some(after) = next_after.as_deref() {
                    req = req.query(&[("limit", "100"), ("after_id", after)]);
                }
                let resp = match req.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        if page > 0 && !all.is_empty() {
                            break;
                        }
                        return Err(format!(
                            "ERR_CUSTOM_GATEWAY_FETCH_FAILED|{}",
                            e.without_url()
                        ));
                    }
                };
                if !resp.status().is_success() {
                    if page > 0 && !all.is_empty() {
                        break;
                    }
                    return Err(format!("ERR_CUSTOM_GATEWAY_HTTP|{}", resp.status()));
                }
                let json: Value = match resp.json().await {
                    Ok(j) => j,
                    Err(e) => {
                        if page > 0 && !all.is_empty() {
                            break;
                        }
                        return Err(format!("ERR_CUSTOM_GATEWAY_PARSE_FAILED|{e}"));
                    }
                };
                all.extend(parse_openai_models_list("custom_api_key", &json));
                // Anthropic 兼容分页
                let has_more = json
                    .get("has_more")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let last_id = json
                    .get("last_id")
                    .or_else(|| json.get("after_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if !has_more {
                    break;
                }
                match last_id {
                    Some(id) if next_after.as_deref() != Some(id.as_str()) => {
                        next_after = Some(id);
                    }
                    _ => break,
                }
            }
            let deduped = dedup_model_options(all);
            if deduped.is_empty() {
                Err("ERR_CUSTOM_GATEWAY_EMPTY".into())
            } else {
                Ok(deduped)
            }
        }
        other if crate::domain::is_api_provider_tool_id(other) => {
            let (token_opt, base_opt, _) = extract_token_and_extra(cred);
            let token = token_opt.ok_or_else(|| "ERR_API_ASSET_MISSING_KEY".to_string())?;
            let base = base_opt
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "ERR_API_ASSET_MISSING_BASE_URL".to_string())?;
            let (auth_scheme, auth_header_name, models_path, extra_headers) =
                extract_api_provider_probe_meta(cred);
            // 凭据 extra 由 build_provider_extra 写入 wire_protocol 字符串；
            // try_probe_live_models 无 db 句柄，直接从凭据解析
            let wire_protocol = match &cred.payload {
                CredentialPayload::Token { extra, .. } => {
                    crate::domain::WireProtocolKind::from_str_lossy(
                        extra.get("wire_protocol").map(String::as_str).unwrap_or(""),
                    )
                }
                _ => crate::domain::WireProtocolKind::OpenaiChat,
            };
            probe_standard_models_list(
                &client,
                other,
                &base,
                &token,
                auth_scheme,
                wire_protocol,
                auth_header_name.as_deref(),
                models_path.as_deref(),
                &extra_headers,
            )
            .await
        }
        other => Err(format!("ERR_MODEL_CATALOG_UNSUPPORTED|{other}")),
    }
}

pub(crate) fn extract_api_provider_probe_meta(
    cred: &CredentialEnvelope,
) -> (
    crate::domain::ApiAuthScheme,
    Option<String>,
    Option<String>,
    HashMap<String, String>,
) {
    if let CredentialPayload::Token { extra, .. } = &cred.payload {
        let auth_scheme = extra
            .get("auth_scheme")
            .map(|s| crate::domain::ApiAuthScheme::from_str_lossy(s))
            .unwrap_or_default();
        let auth_header_name = extra
            .get("auth_header_name")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let models_path = extra
            .get("models_path")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let extra_headers = extra
            .get("extra_headers_json")
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(s).ok())
            .unwrap_or_default();
        return (auth_scheme, auth_header_name, models_path, extra_headers);
    }
    (
        crate::domain::ApiAuthScheme::Bearer,
        None,
        None,
        HashMap::new(),
    )
}

pub(crate) fn build_models_url_with_override(base: &str, models_path: Option<&str>) -> String {
    if let Some(mp) = models_path.map(str::trim).filter(|s| !s.is_empty()) {
        // 无论是否以 / 开头都拼接到 base 后：即使传入绝对 URL 也只会成为 base 下的路径，
        // 不会绕过 base_url 的白名单（https/loopback/局域网开关）。
        let b = base.trim().trim_end_matches('#').trim_end_matches('/');
        let p = mp.trim_start_matches('/');
        return format!("{b}/{p}");
    }
    build_models_endpoint(base.trim().trim_end_matches('#'))
}

pub(crate) struct ProbeModelsError {
    http_status: Option<u16>,
    message: String,
}

pub(crate) fn apply_standard_probe_headers(
    mut req: reqwest::RequestBuilder,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> reqwest::RequestBuilder {
    match auth_scheme {
        crate::domain::ApiAuthScheme::XApiKey => {
            req = req.header("x-api-key", token);
            // anthropic-version 仅对 Anthropic Messages 上游有意义，
            // 与网关 apply_standard_http_auth 同口径
            if wire_protocol == crate::domain::WireProtocolKind::AnthropicMessages {
                req = req.header("anthropic-version", "2023-06-01");
            }
        }
        crate::domain::ApiAuthScheme::CustomHeader => {
            let hdr = auth_header_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Authorization");
            if hdr.eq_ignore_ascii_case("authorization") {
                req = req.bearer_auth(token);
            } else {
                req = req.header(hdr, token);
            }
        }
        crate::domain::ApiAuthScheme::Bearer => {
            req = req.bearer_auth(token);
        }
    }
    if wire_protocol == crate::domain::WireProtocolKind::AnthropicMessages
        && auth_scheme != crate::domain::ApiAuthScheme::XApiKey
    {
        req = req.header("anthropic-version", "2023-06-01");
    }
    for (k, v) in extra_headers {
        if !k.trim().is_empty()
            && !v.trim().is_empty()
            && !crate::gateway::is_denied_custom_header(k)
        {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    req
}

/// 把 reqwest 错误连同底层 cause 一起展开。
///
/// reqwest 对重定向/TLS/DNS 失败只暴露一层笼统文案（如 `error following redirect`），
/// 真正的原因（我们自己的「跨主机重定向已拒绝」、证书错误、解析失败）在 source 链里，
/// 直接 Display 会让用户和排障都看不到关键信息。
pub(crate) fn describe_reqwest_error(err: reqwest::Error) -> String {
    // 先收集 cause 链（`without_url` 会消费 err，之后就拿不到 source 了）
    let mut causes: Vec<String> = Vec::new();
    let mut source = std::error::Error::source(&err);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !text.is_empty() && !causes.iter().any(|existing| existing == &text) {
            causes.push(text);
        }
        source = cause.source();
    }
    let head = err.without_url().to_string();
    causes.retain(|cause| cause != &head);
    if causes.is_empty() {
        head
    } else {
        format!("{head}: {}", causes.join(": "))
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn probe_standard_models_list(
    client: &reqwest::Client,
    tool_id: &str,
    base: &str,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    models_path: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> Result<Vec<UpstreamModelOption>, String> {
    probe_standard_models_list_detailed(
        client,
        tool_id,
        base,
        token,
        auth_scheme,
        wire_protocol,
        auth_header_name,
        models_path,
        extra_headers,
    )
    .await
    .map_err(|e| e.message)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn probe_standard_models_list_detailed(
    client: &reqwest::Client,
    tool_id: &str,
    base: &str,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    models_path: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> Result<Vec<UpstreamModelOption>, ProbeModelsError> {
    let mut all: Vec<UpstreamModelOption> = Vec::new();
    let mut next_after: Option<String> = None;
    for page in 0..10 {
        let url = build_models_url_with_override(base, models_path);
        let req = apply_standard_probe_headers(
            client.get(&url).header("Accept", "application/json"),
            token,
            auth_scheme,
            wire_protocol,
            auth_header_name,
            extra_headers,
        );
        let req = if let Some(after) = next_after.as_deref() {
            req.query(&[("limit", "100"), ("after_id", after)])
        } else {
            req
        };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                if page > 0 && !all.is_empty() {
                    break;
                }
                return Err(ProbeModelsError {
                    http_status: None,
                    message: format!(
                        "ERR_MODEL_CATALOG_REQUEST_FAILED|{}",
                        describe_reqwest_error(e)
                    ),
                });
            }
        };
        if !resp.status().is_success() {
            if page > 0 && !all.is_empty() {
                break;
            }
            let status = resp.status();
            let code = status.as_u16();
            if code == 404 || code == 405 {
                return Err(ProbeModelsError {
                    http_status: Some(code),
                    message: format!("ERR_MODEL_CATALOG_HTTP_UNSUPPORTED|{status}"),
                });
            }
            return Err(ProbeModelsError {
                http_status: Some(code),
                message: format!("ERR_MODEL_CATALOG_HTTP_ERROR|{status}"),
            });
        }
        let json: Value = match resp.json().await {
            Ok(j) => j,
            Err(e) => {
                if page > 0 && !all.is_empty() {
                    break;
                }
                return Err(ProbeModelsError {
                    http_status: None,
                    message: format!("ERR_MODEL_CATALOG_PARSE_FAILED|{}", e.without_url()),
                });
            }
        };
        all.extend(parse_openai_models_list(tool_id, &json));
        let has_more = json
            .get("has_more")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let last_id = json
            .get("last_id")
            .or_else(|| json.get("after_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if !has_more {
            break;
        }
        match last_id {
            Some(id) if next_after.as_deref() != Some(id.as_str()) => {
                next_after = Some(id);
            }
            _ => break,
        }
    }
    let deduped = dedup_model_options(all);
    if deduped.is_empty() {
        Err(ProbeModelsError {
            http_status: None,
            message: "ERR_MODEL_CATALOG_EMPTY_RESULT".into(),
        })
    } else {
        Ok(deduped)
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn probe_standard_inference(
    client: &reqwest::Client,
    endpoint: &str,
    model_id: &str,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> Result<(), (Option<u16>, String)> {
    let body = match wire_protocol {
        crate::domain::WireProtocolKind::OpenaiChat => json!({
            "model": model_id,
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 1,
            "stream": false
        }),
        crate::domain::WireProtocolKind::AnthropicMessages => json!({
            "model": model_id,
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "hi"}],
            "stream": false
        }),
        crate::domain::WireProtocolKind::OpenaiResponses => json!({
            "model": model_id,
            "input": "hi",
            "max_output_tokens": 16,
            "stream": false
        }),
    };
    let req = apply_standard_probe_headers(
        client
            .post(endpoint)
            .header("Accept", "application/json")
            .json(&body),
        token,
        auth_scheme,
        wire_protocol,
        auth_header_name,
        extra_headers,
    );
    let resp = req.send().await.map_err(|e| {
        (
            None,
            format!(
                "ERR_INFERENCE_PROBE_REQUEST_FAILED|{}",
                describe_reqwest_error(e)
            ),
        )
    })?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let code = status.as_u16();
    let snippet = resp
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect::<String>();
    let snippet_clean = snippet.trim();
    let msg = if snippet_clean.is_empty() {
        format!("ERR_INFERENCE_PROBE_FAILED|{status} / {model_id}")
    } else {
        format!("ERR_INFERENCE_PROBE_FAILED|{status} / {model_id} / {snippet_clean}")
    };
    Err((Some(code), msg))
}

pub async fn test_api_provider_connection(
    input: &crate::domain::ApiProviderTestInput,
    fallback_key: Option<&str>,
    fallback_models: &[crate::domain::ApiManualModelEntry],
) -> crate::domain::ApiProviderTestResult {
    let endpoint_preview =
        crate::domain::build_upstream_endpoint(&input.base_url, input.wire_protocol);
    let key = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| fallback_key.map(str::trim).filter(|s| !s.is_empty()));
    let Some(token) = key else {
        return crate::domain::ApiProviderTestResult {
            ok: false,
            latency_ms: 0,
            discovered_models: Vec::new(),
            model_count: 0,
            endpoint_preview,
            account_id: input.account_id.clone(),
            inference_verified: false,
            credential_rejected: false,
            http_status: None,
            error: Some("ERR_MODEL_DISCOVERY_API_KEY_REQUIRED".into()),
        };
    };

    let base = input.base_url.trim();
    // 与网关 base_url 校验完全同口径（精确主机解析，防 127.0.0.1.evil.com
    // 前缀绕过；局域网需开启开关），避免「测试通过、实际路由被拒」
    let base_ok = base.starts_with("https://")
        || crate::gateway::is_loopback_http_url(base)
        || (input.allow_lan_http && crate::gateway::is_lan_http_url(base));
    if !base_ok {
        return crate::domain::ApiProviderTestResult {
            ok: false,
            latency_ms: 0,
            discovered_models: Vec::new(),
            model_count: 0,
            endpoint_preview,
            account_id: input.account_id.clone(),
            inference_verified: false,
            credential_rejected: false,
            http_status: None,
            error: Some("ERR_MODEL_DISCOVERY_BASE_URL_INVALID".into()),
        };
    }

    let tool_id = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("api_preview");
    let client = match discovery_http_client() {
        Ok(c) => c,
        Err(err) => {
            return crate::domain::ApiProviderTestResult {
                ok: false,
                latency_ms: 0,
                discovered_models: Vec::new(),
                model_count: 0,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected: false,
                http_status: None,
                error: Some(err),
            };
        }
    };
    let started = std::time::Instant::now();
    let models_res = probe_standard_models_list_detailed(
        &client,
        tool_id,
        base,
        token,
        input.auth_scheme,
        input.wire_protocol,
        input.auth_header_name.as_deref(),
        input.models_path.as_deref(),
        &input.extra_headers,
    )
    .await;

    // 1) /models 明确返回 401/402/403 直接判凭据失效（列表接口不看模型，被拒就是 Key 本身被拒）
    if let Err(ref err) = models_res {
        if matches!(err.http_status, Some(401..=403)) {
            return crate::domain::ApiProviderTestResult {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                discovered_models: Vec::new(),
                model_count: 0,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected: true,
                http_status: err.http_status,
                error: Some(err.message.clone()),
            };
        }
    }

    let discovered_models = models_res.as_ref().ok().cloned().unwrap_or_default();
    let model_count = discovered_models.len();

    // 2) 选候选模型验证真实推理端点（避免 /models 公开放行但 Key 无余额/无权限的假阳性）。
    //    聚合商/中转的 /models 常列出该 Key 实际无权使用的模型，因此首个模型报
    //    400/404 时会换下一个候选再试一次，而不是直接判失败。
    let candidates = candidate_probe_models(
        input.probe_model.as_deref(),
        fallback_models,
        &discovered_models,
    );

    if !candidates.is_empty() {
        let inference_client = match inference_http_client() {
            Ok(c) => c,
            Err(err) => {
                return crate::domain::ApiProviderTestResult {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_models,
                    model_count,
                    endpoint_preview,
                    account_id: input.account_id.clone(),
                    inference_verified: false,
                    credential_rejected: false,
                    http_status: None,
                    error: Some(err),
                };
            }
        };
        let mut last_err: Option<(Option<u16>, String)> = None;
        let mut verified = false;
        for model_id in candidates.iter().take(MAX_INFERENCE_PROBE_ATTEMPTS) {
            match probe_standard_inference(
                &inference_client,
                &endpoint_preview,
                model_id,
                token,
                input.auth_scheme,
                input.wire_protocol,
                input.auth_header_name.as_deref(),
                &input.extra_headers,
            )
            .await
            {
                Ok(()) => {
                    verified = true;
                    break;
                }
                Err((http_status, err_msg)) => {
                    // 只有「模型不可用」类错误值得换模型重试；鉴权/限流/5xx 换模型也没用
                    let retry_with_next_model = matches!(http_status, Some(400 | 404 | 422));
                    last_err = Some((http_status, err_msg));
                    if !retry_with_next_model {
                        break;
                    }
                }
            }
        }

        let latency_ms = started.elapsed().as_millis() as u64;
        if verified {
            return crate::domain::ApiProviderTestResult {
                ok: true,
                latency_ms,
                discovered_models,
                model_count,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: true,
                credential_rejected: false,
                http_status: None,
                error: None,
            };
        }
        if let Some((http_status, err_msg)) = last_err {
            // 401/402 是确定的凭据/计费问题；403 既可能是 Key 无权限也可能是该模型
            // 未开通，无法区分，因此只报失败、不动账号状态（交给人判断）。
            let credential_rejected = matches!(http_status, Some(401 | 402));
            return crate::domain::ApiProviderTestResult {
                ok: false,
                latency_ms,
                discovered_models,
                model_count,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected,
                http_status,
                error: Some(err_msg),
            };
        }
    }

    let latency_ms = started.elapsed().as_millis() as u64;
    match models_res {
        Ok(models) => {
            let count = models.len();
            crate::domain::ApiProviderTestResult {
                ok: true,
                latency_ms,
                discovered_models: models,
                model_count: count,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected: false,
                http_status: None,
                error: None,
            }
        }
        Err(err) => crate::domain::ApiProviderTestResult {
            ok: false,
            latency_ms,
            discovered_models: Vec::new(),
            model_count: 0,
            endpoint_preview,
            account_id: input.account_id.clone(),
            inference_verified: false,
            credential_rejected: false,
            http_status: err.http_status,
            error: Some(err.message),
        },
    }
}

pub(crate) const QODER_MACHINE_ID_FILE: &str = "auth.machine-id";

pub(crate) const TRAE_AUTH_ENTRIES_KEY: &str = "icube_auth_entries.json";

/// 从 Trae 的 `icube_auth_entries.json` 快照中尽力提取明文 token。
///
/// 该文件中的值可能是加密串（需客户端二进制解密），此处只处理可直接解析的
/// JSON 明文形态；取不到时由调用方回退到 `decrypted_token.txt`。
fn extract_trae_token_from_auth_entries(files: &HashMap<String, String>) -> Option<String> {
    let raw = files.get(TRAE_AUTH_ENTRIES_KEY)?;
    let bytes = BASE64.decode(raw).ok()?;
    let entries: Map<String, Value> = serde_json::from_slice(&bytes).ok()?;
    let primary = entries
        .get("iCubeAuthInfo://icube.cloudide")
        .or_else(|| entries.values().next())?;
    let parsed = match primary {
        Value::String(s) if s.trim_start().starts_with('{') => {
            serde_json::from_str::<Value>(s).ok()?
        }
        other => other.clone(),
    };
    parsed
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(crate) const MINIMAX_AUTH_JSON: &str = "auth.json";

/// 从 MiniMax `auth.json` 快照的 records 中提取 access token（离线兜底）。
fn extract_minimax_token_from_auth_json(files: &HashMap<String, String>) -> Option<String> {
    let auth = extract_snapshot_file_json(files, MINIMAX_AUTH_JSON)?;
    let records = auth.get("records")?.as_object()?;
    records
        .values()
        .filter_map(|v| v.as_object())
        .filter_map(|rec| rec.get("accessToken").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .max_by_key(|s| s.len())
        .map(ToOwned::to_owned)
}
