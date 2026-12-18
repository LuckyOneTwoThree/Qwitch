use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::Provider;
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "claude_sub",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "Claude Pro/Max",
    short_name: "Claude",
    channel: UpstreamChannel::RustNative,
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

fn default_models(_tool_id: &str) -> Vec<UpstreamModelOption> {
    Vec::new()
}

fn adapter(host: Arc<dyn crate::platform::PlatformHost>) -> Arc<dyn crate::adapter::ToolAdapter> {
    let _ = host;
    Arc::new(adapter::ClaudeSubAdapter::new())
}
