use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "lobsterai",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "LobsterAI",
    short_name: "LobsterAI",
    channel: UpstreamChannel::OpencodeBridge,
    cooldown_cap_secs: None,
    counts_no_cache: false,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: None,
    wire_model_id,
    default_models,
};

fn wire_model_id(_cid: &str) -> Option<String> {
    None
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "deepseek-v4-pro", None, false),
        catalog_option(tool_id, "deepseek-v4.1-flash", None, false),
        catalog_option(tool_id, "glm-5.3", None, false),
        catalog_option(tool_id, "kimi-k3.1-pro", None, false),
        catalog_option(tool_id, "qwen4-max", None, false),
    ]
}

fn adapter(
    host: std::sync::Arc<dyn crate::platform::PlatformHost>,
) -> std::sync::Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(crate::adapter::lobsterai::LobsterAiAdapter::new().with_host(host))
}
