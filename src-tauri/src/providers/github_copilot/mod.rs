use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "github_copilot",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "GitHub Copilot",
    short_name: "Copilot",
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
        "gpt-4.1" => Some("gpt-4.1".into()),
        "claude-sonnet-4.5" => Some("claude-sonnet-4.5".into()),
        "gemini-2.5-pro" => Some("gemini-2.5-pro".into()),
        "o4-mini" => Some("o4-mini".into()),
        _ => None,
    }
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "gpt-4.1", None, false),
        catalog_option(tool_id, "claude-sonnet-4.5", None, false),
        catalog_option(tool_id, "gemini-2.5-pro", None, false),
        catalog_option(tool_id, "o4-mini", None, false),
    ]
}

fn adapter(host: Arc<dyn crate::platform::PlatformHost>) -> Arc<dyn crate::adapter::ToolAdapter> {
    let _ = host;
    Arc::new(adapter::GithubCopilotAdapter::new())
}
