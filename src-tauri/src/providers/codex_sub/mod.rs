use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "codex_sub",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "Codex",
    short_name: "Codex",
    channel: UpstreamChannel::RustNative,
    cooldown_cap_secs: None,
    counts_no_cache: false,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: None,
    wire_model_id,
    default_models,
};

fn wire_model_id(cid: &str) -> Option<String> {
    match cid {
        "gpt-5.4" => Some("gpt-5.4".into()),
        "gpt-5.3-codex" => Some("gpt-5.3-codex".into()),
        "gpt-5.3-codex-spark" => Some("gpt-5.3-codex-spark".into()),
        "gpt-5.2-codex" => Some("gpt-5.2-codex".into()),
        _ => None,
    }
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "gpt-5.4", None, false),
        catalog_option(tool_id, "gpt-5.3-codex", None, false),
        catalog_option(tool_id, "gpt-5.3-codex-spark", None, false),
        catalog_option(tool_id, "gpt-5.2-codex", None, false),
    ]
}

fn adapter(host: Arc<dyn crate::platform::PlatformHost>) -> Arc<dyn crate::adapter::ToolAdapter> {
    let _ = host;
    Arc::new(adapter::CodexSubAdapter::new())
}
