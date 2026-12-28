use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod manifest;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "workbuddy_ai",
    manifest: manifest::manifest,
    adapter,
    egress: || crate::providers::workbuddy::egress::egress_for("workbuddy_ai"),
    paths: crate::providers::workbuddy::paths::PATH,
    aliases: &[],
    display_name: "WorkBuddy AI",
    short_name: "WorkBuddy AI",
    channel: UpstreamChannel::OpencodeBridge,
    cooldown_cap_secs: None,
    counts_no_cache: true,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: Some("workbuddy_ai"),
    wire_model_id,
    default_models,
};

/// 国际版模型 wire ID 与目录 ID 保持一致（不做国行的 `kimi-k3 -> kimi-k3-1` 改名）。
fn wire_model_id(cid: &str) -> Option<String> {
    if crate::domain::pools::is_canonical_model_id(cid) {
        Some(cid.to_string())
    } else {
        None
    }
}

/// 国际版 `/v3/config`（agents.cli.models）的离线兜底目录，倍率取自 credits 字段。
fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "auto", Some(0.15), false),
        catalog_option(tool_id, "max-model", Some(1.33), false),
        catalog_option(tool_id, "hy4std", Some(0.29), false),
        catalog_option(tool_id, "hy4flash", Some(0.03), false),
        catalog_option(tool_id, "hy4flash-free", Some(0.0), true),
        catalog_option(tool_id, "deepseek-v4.1-flash-sg", Some(0.11), false),
        catalog_option(tool_id, "deepseek-v4.1-flash", Some(0.0), false),
        catalog_option(tool_id, "gpt-6.3-astra", Some(4.34), false),
        catalog_option(tool_id, "gpt-6.2-astra", Some(4.34), false),
        catalog_option(tool_id, "gpt-6-astra", Some(6.67), false),
        catalog_option(tool_id, "gpt-6.2-sol", Some(1.09), false),
        catalog_option(tool_id, "gpt-6.1-sol", Some(1.33), false),
        catalog_option(tool_id, "gpt-6-sol", Some(1.33), false),
        catalog_option(tool_id, "gpt-6.1-terra", Some(0.54), false),
        catalog_option(tool_id, "gpt-6-luna", Some(0.07), false),
        catalog_option(tool_id, "gpt-5.6-sol", Some(3.47), false),
        catalog_option(tool_id, "gpt-5.6-terra", Some(1.39), false),
        catalog_option(tool_id, "gpt-5.6-luna", Some(0.14), false),
        catalog_option(tool_id, "grok-4.7", Some(1.90), false),
        catalog_option(tool_id, "gemini-3.8-flash", Some(0.95), false),
        catalog_option(tool_id, "gemini-4-hydrogen", Some(1.38), false),
        catalog_option(tool_id, "gemini-4-argon", Some(2.04), false),
        catalog_option(tool_id, "glm-5.4", Some(0.69), false),
        catalog_option(tool_id, "glm-5.3", Some(0.69), false),
        catalog_option(tool_id, "glm-5.3-flash", Some(0.08), false),
        catalog_option(tool_id, "kimi-k3.1-pro", Some(0.97), false),
        catalog_option(tool_id, "kimi-k3.1-pro-highspeed", Some(1.56), false),
        catalog_option(tool_id, "kimi-k3", Some(1.62), false),
        catalog_option(tool_id, "minimax-m4", Some(0.35), false),
        catalog_option(tool_id, "minimax-m3.1-flash", Some(0.08), false),
        catalog_option(tool_id, "step-5", Some(0.33), false),
    ]
}

fn adapter(host: Arc<dyn crate::platform::PlatformHost>) -> Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(
        crate::adapter::workbuddy::WorkBuddyAdapter::with_edition_and_host(
            crate::providers::workbuddy::edition::WorkBuddyEdition::AI,
            host,
        ),
    )
}
