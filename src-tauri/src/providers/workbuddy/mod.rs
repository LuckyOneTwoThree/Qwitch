use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod edition;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "workbuddy",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "WorkBuddy",
    short_name: "WorkBuddy",
    channel: UpstreamChannel::OpencodeBridge,
    cooldown_cap_secs: None,
    counts_no_cache: true,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: Some("workbuddy"),
    wire_model_id,
    default_models,
};

fn wire_model_id(cid: &str) -> Option<String> {
    match cid {
        "kimi-k3" => Some("kimi-k3-1".into()),
        _ if crate::domain::pools::is_canonical_model_id(cid) => Some(cid.to_string()),
        _ => None,
    }
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "deepseek-v4-pro", Some(0.51), false),
        catalog_option(tool_id, "deepseek-v4.1-flash", Some(0.11), false),
        catalog_option(tool_id, "glm-5.3", Some(0.69), false),
        catalog_option(tool_id, "glm-5.3-flash", Some(0.08), false),
        catalog_option(tool_id, "glm-5.2", Some(0.79), false),
        catalog_option(tool_id, "kimi-k3.1-pro", Some(0.97), false),
        catalog_option(tool_id, "kimi-k3-1", Some(1.62), false),
        catalog_option(tool_id, "kimi-k2.8-preview", Some(0.77), false),
        catalog_option(tool_id, "minimax-m3.1-flash", Some(0.08), false),
        catalog_option(tool_id, "step-5-preview", Some(0.33), false),
        catalog_option(tool_id, "mimo-v2.6-pro", Some(0.13), false),
        catalog_option(tool_id, "hy4flash-free", Some(0.0), true),
        catalog_option(tool_id, "hy4std", Some(0.29), false),
        catalog_option(tool_id, "hy4flash", Some(0.03), false),
        catalog_option(tool_id, "space-bunny", Some(0.08), false),
        catalog_option(tool_id, "auto", Some(0.0), false),
    ]
}

fn adapter(
    host: std::sync::Arc<dyn crate::platform::PlatformHost>,
) -> std::sync::Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(crate::adapter::workbuddy::WorkBuddyAdapter::with_host(host))
}
