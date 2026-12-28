//! 内置 Egress 厂商收口（Phase 4 T4.2）。
//!
//! 每个厂商一个目录，目录内承载该厂商的 Manifest、Adapter、Egress、Discoverer
//! 与客户端路径 spec；核心模块只通过本模块查表，不再按厂商 ID 做业务分发。

pub mod claude_sub;
pub mod codearts;
pub mod codex_sub;
pub mod doubaowork;
pub mod github_copilot;
pub mod lobsterai;
pub mod minimax_code_cn;
pub mod probe;
pub mod qoder_cn;
pub mod trae_cn;
pub mod workbuddy;
pub mod workbuddy_ai;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::adapter::ToolAdapter;
use crate::domain::{CredentialEnvelope, UpstreamChannel, UpstreamModelOption};
use crate::platform::{ClientSpec, PlatformHost};
use crate::plugins::egress::EgressTransport;
use crate::plugins::manifest::{
    EgressProfile, EgressProvides, PluginBrand, PluginKind, PluginManifest, PluginTransport,
};

pub type ProbeFuture<'a> =
    futures_util::future::BoxFuture<'a, Result<Vec<UpstreamModelOption>, String>>;
pub type ProbeFn = for<'a> fn(&'a CredentialEnvelope) -> ProbeFuture<'a>;

/// 一个内置 Egress 厂商的静态描述。
pub struct Provider {
    pub id: &'static str,
    pub manifest: fn() -> PluginManifest,
    pub adapter: fn(Arc<dyn PlatformHost>) -> Arc<dyn ToolAdapter>,
    pub egress: fn() -> Arc<dyn EgressTransport>,
    pub paths: PathSpec,
    /// 账号表里可能残留的历史别名（如 `trae` / `qoder`）。
    pub aliases: &'static [&'static str],
    pub display_name: &'static str,
    pub short_name: &'static str,
    pub channel: UpstreamChannel,
    /// 429 冷却上限（秒）；`None` 表示沿用号池默认值。
    pub cooldown_cap_secs: Option<u64>,
    /// 该厂商的上游是否从不统计提示缓存（返回的缓存分项恒为 0）。
    ///
    /// 命中率口径参考 magpie 的 `CountsNoCache`：此类上游在缓存读/写均为 0 时
    /// 视为「未统计缓存」而非真实 0% 命中，从命中率分母中剔除。
    pub counts_no_cache: bool,
    /// 本机 magpie provider 缓存里的厂商 ID。
    pub discovery_provider_id: Option<&'static str>,
    /// 厂商自己的实时模型目录探测入口。
    pub probe_models: Option<ProbeFn>,
    pub wire_model_id: fn(&str) -> Option<String>,
    /// 静态兜底模型目录；`tool_id` 为调用方传入的原始 ID（可能是别名）。
    pub default_models: fn(&str) -> Vec<UpstreamModelOption>,
}

/// 厂商客户端的安装/配置路径 spec。
pub struct PathSpec {
    pub client_spec: fn(&str) -> Option<ClientSpec>,
    pub macos_config: fn(&str, &Path) -> Option<PathBuf>,
    pub windows_config: fn(&str, &Path, &Path) -> Option<PathBuf>,
}

/// 按稳定的展示/探测顺序排列，注册表 manifest 汇总也依赖此顺序。
pub const ALL: [Provider; 11] = [
    trae_cn::PROVIDER,
    workbuddy::PROVIDER,
    workbuddy_ai::PROVIDER,
    qoder_cn::PROVIDER,
    minimax_code_cn::PROVIDER,
    lobsterai::PROVIDER,
    doubaowork::PROVIDER,
    codearts::PROVIDER,
    codex_sub::PROVIDER,
    github_copilot::PROVIDER,
    claude_sub::PROVIDER,
];

pub fn all() -> &'static [Provider] {
    &ALL
}

pub fn find(tool_id: &str) -> Option<&'static Provider> {
    ALL.iter()
        .find(|p| p.id == tool_id || p.aliases.contains(&tool_id))
}

/// 历史别名归一后的规范厂商 ID；未知 ID 原样返回。
pub fn canonical_id(tool_id: &str) -> &str {
    find(tool_id).map(|p| p.id).unwrap_or(tool_id)
}

/// 该厂商是否属于「上游不统计提示缓存」的类型（含历史别名）。
pub fn counts_no_cache(tool_id: &str) -> bool {
    find(tool_id).is_some_and(|p| p.counts_no_cache)
}

/// 该次请求的缓存是否应视为「未统计」（不是 0% 未命中）。
///
/// 与 magpie 的 `cacheNotCounted` 同口径：上游显式声明不统计缓存（`magpie_cache_unknown`），
/// 或厂商本身从不统计缓存且本次缓存读写均为 0，才视为 unknown；一旦有缓存读写即按真实数据计。
pub fn cache_is_unknown(
    tool_id: &str,
    explicit_unknown: bool,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> bool {
    cache_read_tokens.saturating_add(cache_write_tokens) == 0
        && (explicit_unknown || counts_no_cache(tool_id))
}

/// 内置出口插件的统一 manifest 构造器。
pub(crate) fn egress_manifest(
    id: &str,
    name: &str,
    tagline: &str,
    icon: &str,
    accent: &str,
    profile: EgressProfile,
) -> PluginManifest {
    PluginManifest {
        schema_version: crate::plugins::MANIFEST_SCHEMA_VERSION,
        id: id.to_string(),
        name: name.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        kind: PluginKind::Egress,
        transport: PluginTransport::Builtin,
        platforms: Vec::new(),
        brand: PluginBrand {
            short_tagline: tagline.to_string(),
            tagline: Some(tagline.to_string()),
            icon: Some(icon.to_string()),
            accent_color: Some(accent.to_string()),
        },
        // 内置插件随主程序发布，天然满足版本要求；思考档位沿用网关既有语义：
        // 具体上游会在路由期按模型声明裁剪，未声明档位的外部插件则不下发。
        min_qwitch_version: None,
        reasoning_efforts: Some(vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
            "max".into(),
        ]),
        entry: None,
        egress_profile: Some(profile),
        ingress_profile: None,
    }
}

pub(crate) fn standard_egress_provides() -> EgressProvides {
    EgressProvides {
        streaming: true,
        tools: true,
        tool_choice: true,
        vision: false,
        thinking: true,
        encrypted_reasoning: false,
        json_schema: true,
        count_tokens: false,
        compact: false,
    }
}

/// 构造 `source = catalog` 的静态兜底模型项。
pub(crate) fn catalog_option(
    tool_id: &str,
    raw_id: &str,
    rate: Option<f64>,
    is_free: bool,
) -> UpstreamModelOption {
    crate::domain::pools::normalize_upstream_model(tool_id, raw_id, None, rate, is_free, "catalog")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_cover_all_builtin_egress_with_full_wiring() {
        let mut ids: Vec<&str> = all().iter().map(|provider| provider.id).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            vec![
                "claude_sub",
                "codearts",
                "codex_sub",
                "doubaowork",
                "github_copilot",
                "lobsterai",
                "minimax_code_cn",
                "qoder_cn",
                "trae_cn",
                "workbuddy",
                "workbuddy_ai",
            ]
        );

        for provider in all() {
            assert_eq!((provider.manifest)().id, provider.id);
            assert_eq!((provider.egress)().id(), provider.id);
            let adapter = (provider.adapter)(Arc::new(crate::platform::NativePlatformHost));
            assert_eq!(adapter.manifest().id, provider.id);
            assert!((provider.paths.client_spec)(provider.id).is_some());
            assert!(provider.probe_models.is_some());
            assert_eq!(canonical_id(provider.id), provider.id);
            for alias in provider.aliases {
                assert_eq!(canonical_id(alias), provider.id);
            }
        }
    }

    #[test]
    fn provider_manifest_and_adapter_capabilities_stay_in_sync() {
        for provider in all() {
            let manifest = (provider.manifest)();
            let profile = manifest
                .egress_profile
                .expect("builtin egress manifest must declare egress_profile");
            let adapter = (provider.adapter)(Arc::new(crate::platform::NativePlatformHost));
            let adapter_caps = adapter.manifest().capabilities.clone();
            let egress_caps = profile.account_capabilities;

            assert_eq!(
                profile.auth_methods, adapter_caps.auth_methods,
                "{} auth_methods",
                provider.id
            );
            assert_eq!(
                egress_caps.supports_quota_query, adapter_caps.supports_quota_query,
                "{} supports_quota_query",
                provider.id
            );
            assert_eq!(
                egress_caps.supports_daily_claim, adapter_caps.supports_daily_claim,
                "{} supports_daily_claim",
                provider.id
            );
            assert_eq!(
                egress_caps.supports_client_switch, adapter_caps.supports_client_switch,
                "{} supports_client_switch",
                provider.id
            );
            assert_eq!(
                egress_caps.claim_requires_client_switch, adapter_caps.claim_requires_client_switch,
                "{} claim_requires_client_switch",
                provider.id
            );
            assert_eq!(
                egress_caps.supports_multi_instance, adapter_caps.supports_multi_instance,
                "{} supports_multi_instance",
                provider.id
            );
        }
    }
}
