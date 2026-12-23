use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::{UpstreamModelOption, WireProtocolKind};

pub const API_PROVIDER_PREFIX: &str = "api_";

pub fn is_api_provider_tool_id(tool_id: &str) -> bool {
    tool_id.starts_with(API_PROVIDER_PREFIX)
}

/// 「兜底 API Key」成员判定——**必须与网关调度口径完全一致**。
///
/// 账号有两套按量 ID，语义不同，不能混为一谈：
/// - `custom_api_key`：历史迁移出来的「官方按量 API Key · 末位兜底」，永远算兜底，
///   且被强制锁在 T3 兜底档（防止误抢免费订阅流量）；
/// - `api_*` 厂商账号：API 资产页新建的**常规上游**，默认 T1 平权
///   （用户主动添加的另一个上游，不该被「兜底 Key」开关一刀切掉），
///   只有用户主动把它降到 T3 时才算兜底 Key。
///
/// 历史实现里「可用性估算」与「调度」各写一份且已经分叉（前者只认 `custom_api_key`），
/// 于是 UI 显示的可用账号数与真实调度对不上。
pub fn is_fallback_api_key_member(tool_id: &str, tier: super::MemberTier) -> bool {
    tool_id == "custom_api_key"
        || (is_api_provider_tool_id(tool_id) && tier == super::MemberTier::T3Fallback)
}

/// 将用户输入的名称或标识规范化为 `api_<slug>`（仅小写字母、数字、下划线，总长 <= 48）。
pub fn normalize_api_provider_slug(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let stripped = trimmed
        .strip_prefix(API_PROVIDER_PREFIX)
        .unwrap_or(&trimmed);

    let mut slug = String::new();
    let mut prev_underscore = false;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_underscore = false;
        } else if !prev_underscore && !slug.is_empty() {
            slug.push('_');
            prev_underscore = true;
        }
    }
    let slug = slug.trim_matches('_');
    let max_body = 48usize.saturating_sub(API_PROVIDER_PREFIX.len());
    // 纯非 ASCII 名称（如纯中文「我的中转」）经规范化后 slug 为空，但输入本身非空。
    // 若都兜底到 "custom"，第二个同类厂商就会挤成 api_custom_2、与语义彻底脱钩——
    // 这里改为追加输入的 FNV-1a 短哈希后缀，保证不同名称得到稳定且互不冲突的 id。
    if slug.is_empty() && !trimmed.is_empty() {
        let mut hash: u32 = 0x811c9dc5;
        for b in trimmed.bytes() {
            hash ^= u32::from(b);
            hash = hash.wrapping_mul(0x01000193);
        }
        let hash_slug = format!("custom_{hash:08x}");
        let truncated: String = hash_slug.chars().take(max_body).collect();
        return format!("{API_PROVIDER_PREFIX}{truncated}");
    }
    let fallback = if slug.is_empty() { "custom" } else { slug };
    let truncated: String = fallback.chars().take(max_body).collect();
    let clean = truncated.trim_end_matches('_');
    if clean.is_empty() {
        format!("{API_PROVIDER_PREFIX}custom")
    } else if clean == "assets" {
        // "api_assets" 是前端 API 资产总览页的保留路由：厂商 id 撞上会导致
        // 导航错位（前端 isApiProviderToolId 明确排除该 id）
        format!("{API_PROVIDER_PREFIX}{clean}_provider")
    } else {
        format!("{API_PROVIDER_PREFIX}{clean}")
    }
}

/// 脱敏展示 API Key，绝不向前端或日志暴露完整密钥。
pub fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    let len = chars.len();
    if len == 0 {
        return "••••".to_string();
    }
    if len > 10 {
        let prefix: String = chars[..5].iter().collect();
        let suffix: String = chars[len - 4..].iter().collect();
        return format!("{prefix}•••{suffix}");
    }
    if len > 4 {
        let prefix: String = chars[..2].iter().collect();
        let suffix: String = chars[len - 2..].iter().collect();
        return format!("{prefix}•••{suffix}");
    }
    "••••".to_string()
}

/// 根据 Base URL 与显式上游协议构造最终推理端点：
/// - 若 `base_url` 以 `#` 结尾，去掉末尾 `#` 原样返回（严格路径模式）；
/// - 否则去掉末尾 `/`，若路径中已包含 `v<数字>` 版本段则直接追加端点，否则自动补 `/v1`。
pub fn build_upstream_endpoint(base_url: &str, protocol: WireProtocolKind) -> String {
    let trimmed = base_url.trim();
    if let Some(strict) = trimmed.strip_suffix('#') {
        return strict.trim_end_matches('/').to_string();
    }
    let (base_no_frag, frag_part) = match trimmed.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (trimmed, None),
    };
    let (base_no_query, query_part) = match base_no_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (base_no_frag, None),
    };
    let base = base_no_query.trim_end_matches('/');
    let path_part = base
        .split_once("://")
        .map(|(_, rest)| rest.split_once('/').map(|(_, p)| p).unwrap_or(""))
        .unwrap_or(base);
    let has_version = path_part.split('/').any(|seg| {
        let s = seg.to_ascii_lowercase();
        s.len() > 1 && s.starts_with('v') && s[1..].starts_with(|c: char| c.is_ascii_digit())
    });
    let suffix = match protocol {
        WireProtocolKind::OpenaiChat => "chat/completions",
        WireProtocolKind::AnthropicMessages => "messages",
        WireProtocolKind::OpenaiResponses => "responses",
    };
    let mut endpoint = if has_version {
        format!("{base}/{suffix}")
    } else {
        format!("{base}/v1/{suffix}")
    };
    if let Some(q) = query_part {
        if !q.is_empty() {
            endpoint.push('?');
            endpoint.push_str(q);
        }
    }
    if let Some(f) = frag_part {
        if !f.is_empty() {
            endpoint.push('#');
            endpoint.push_str(f);
        }
    }
    endpoint
}

/// 构造 `/responses/compact` 端点 URL（保留 `#` 严格路径模式与查询串）。
pub fn build_responses_compact_endpoint(base_url: &str) -> String {
    let base = build_upstream_endpoint(base_url, WireProtocolKind::OpenaiResponses);
    let (base_no_frag, frag_part) = match base.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (base.as_str(), None),
    };
    let (base_no_query, query_part) = match base_no_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (base_no_frag, None),
    };
    let trimmed = base_no_query.trim_end_matches('/');
    let mut endpoint = if trimmed.ends_with("/compact") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/compact")
    };
    if let Some(q) = query_part {
        if !q.is_empty() {
            endpoint.push('?');
            endpoint.push_str(q);
        }
    }
    if let Some(f) = frag_part {
        if !f.is_empty() {
            endpoint.push('#');
            endpoint.push_str(f);
        }
    }
    endpoint
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApiAuthScheme {
    #[default]
    Bearer,
    XApiKey,
    CustomHeader,
}

impl ApiAuthScheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bearer => "bearer",
            Self::XApiKey => "x_api_key",
            Self::CustomHeader => "custom_header",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "x_api_key" | "x-api-key" => Self::XApiKey,
            "custom_header" | "custom-header" => Self::CustomHeader,
            _ => Self::Bearer,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ApiManualModelEntry {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vendor_wire_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProviderRecord {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset_id: Option<String>,
    pub base_url: String,
    pub wire_protocol: WireProtocolKind,
    pub auth_scheme: ApiAuthScheme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_header_name: Option<String>,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub models_path: Option<String>,
    #[serde(default)]
    pub manual_models: Vec<ApiManualModelEntry>,
    #[serde(default)]
    pub allow_lan_http: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_test_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_test_latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_test_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tested_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveApiProviderInput {
    pub id: Option<String>,
    pub name: String,
    pub preset_id: Option<String>,
    pub base_url: String,
    pub wire_protocol: WireProtocolKind,
    #[serde(default)]
    pub auth_scheme: ApiAuthScheme,
    pub auth_header_name: Option<String>,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    pub models_path: Option<String>,
    #[serde(default)]
    pub manual_models: Vec<ApiManualModelEntry>,
    #[serde(default)]
    pub allow_lan_http: bool,
    pub accent_color: Option<String>,
    pub icon: Option<String>,
    pub enabled: Option<bool>,
    /// 创建时可选附带第一把 API Key
    pub initial_api_key: Option<String>,
    pub initial_key_label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddApiProviderKeyInput {
    pub provider_id: String,
    pub label: Option<String>,
    pub api_key: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateApiProviderKeyInput {
    pub account_id: String,
    pub label: Option<String>,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProviderTestInput {
    pub provider_id: Option<String>,
    /// 指定被测 Key 账号 ID；为空时由后端选取该厂商下首把非禁用 Key
    #[serde(default)]
    pub account_id: Option<String>,
    pub base_url: String,
    pub wire_protocol: WireProtocolKind,
    #[serde(default)]
    pub auth_scheme: ApiAuthScheme,
    pub auth_header_name: Option<String>,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    pub models_path: Option<String>,
    #[serde(default)]
    pub allow_lan_http: bool,
    /// 测试连接时优先使用传入的明文 Key；若为空且传了 `provider_id`，后端从库中取可用 Key
    pub api_key: Option<String>,
    /// 可选：指定用于真实推理通路验证的模型 ID
    #[serde(default)]
    pub probe_model: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProviderTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub discovered_models: Vec<UpstreamModelOption>,
    pub model_count: usize,
    pub endpoint_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default)]
    pub inference_verified: bool,
    /// 上游明确拒绝该 Key（鉴权 / 计费层面），可直接据此降级账号状态。
    ///
    /// 与 `ok` 的区别：`ok=false` 只表示「这次测试没通过」，可能是网络抖动、
    /// 模型未开通或 5xx；只有本字段为真时才允许改写账号状态，避免把一把
    /// 可用的 Key 静默移出调度。
    #[serde(default)]
    pub credential_rejected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_slug_formats_valid_api_provider_id() {
        assert_eq!(normalize_api_provider_slug("DeepSeek"), "api_deepseek");
        assert_eq!(
            normalize_api_provider_slug("智谱 Coding Plan"),
            "api_coding_plan"
        );
        assert_eq!(
            normalize_api_provider_slug("api_openrouter"),
            "api_openrouter"
        );
        assert_eq!(normalize_api_provider_slug("   "), "api_custom");
    }

    #[test]
    fn pure_cjk_names_get_distinct_stable_slugs() {
        // 纯中文名不再全部挤到 api_custom：不同名称得到稳定且互不冲突的 id
        let mine = normalize_api_provider_slug("我的中转");
        let other = normalize_api_provider_slug("他的中转");
        assert!(mine.starts_with("api_custom_"));
        assert_ne!(mine, other);
        assert_eq!(mine, normalize_api_provider_slug(" 我的中转 "));
        // 与保留路由不冲突
        assert_ne!(mine, "api_assets");
    }

    #[test]
    fn mask_api_key_hides_middle_secret() {
        assert_eq!(mask_api_key("sk-1234567890abcdef"), "sk-12•••cdef");
        assert_eq!(mask_api_key("short"), "sh•••rt");
        assert_eq!(mask_api_key("123"), "••••");
    }

    #[test]
    fn build_upstream_endpoint_respects_version_segments_and_strict_hash() {
        assert_eq!(
            build_upstream_endpoint("https://api.deepseek.com", WireProtocolKind::OpenaiChat),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            build_upstream_endpoint("https://openrouter.ai/api/v1", WireProtocolKind::OpenaiChat),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            build_upstream_endpoint(
                "https://ark.cn-beijing.volces.com/api/v3/",
                WireProtocolKind::OpenaiChat
            ),
            "https://ark.cn-beijing.volces.com/api/v3/chat/completions"
        );
        assert_eq!(
            build_upstream_endpoint(
                "https://open.bigmodel.cn/api/paas/v4",
                WireProtocolKind::OpenaiChat
            ),
            "https://open.bigmodel.cn/api/paas/v4/chat/completions"
        );
        assert_eq!(
            build_upstream_endpoint(
                "https://api.anthropic.com",
                WireProtocolKind::AnthropicMessages
            ),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            build_upstream_endpoint(
                "https://api.openai.com/v1",
                WireProtocolKind::OpenaiResponses
            ),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            build_upstream_endpoint(
                "https://relay.example.com/custom/chat#",
                WireProtocolKind::OpenaiChat
            ),
            "https://relay.example.com/custom/chat"
        );
    }

    #[test]
    fn build_responses_compact_endpoint_handles_strict_hash_and_query() {
        assert_eq!(
            build_responses_compact_endpoint("https://chatgpt.com/backend-api/codex/responses#"),
            "https://chatgpt.com/backend-api/codex/responses/compact"
        );
        assert_eq!(
            build_responses_compact_endpoint("https://api.openai.com"),
            "https://api.openai.com/v1/responses/compact"
        );
        assert_eq!(
            build_responses_compact_endpoint("https://api.openai.com/v1?api-version=2026-01"),
            "https://api.openai.com/v1/responses/compact?api-version=2026-01"
        );
        assert_eq!(
            build_responses_compact_endpoint("https://proxy.example.com/v1/responses/compact#"),
            "https://proxy.example.com/v1/responses/compact"
        );
    }
}
