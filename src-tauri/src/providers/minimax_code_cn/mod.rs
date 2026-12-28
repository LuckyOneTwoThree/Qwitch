use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "minimax_code_cn",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "MiniMax",
    short_name: "MiniMax",
    channel: UpstreamChannel::RustNative,
    cooldown_cap_secs: None,
    counts_no_cache: false,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: Some("minimax-code"),
    wire_model_id,
    default_models,
};

fn wire_model_id(cid: &str) -> Option<String> {
    match cid {
        "minimax-m3.1-flash" => Some("MiniMax-M3.1-Flash".into()),
        "minimax-m3" => Some("MiniMax-M3".into()),
        "minimax-m2.7" => Some("MiniMax-M2.7".into()),
        "minimax-m2.7-highspeed" => Some("MiniMax-M2.7-highspeed".into()),
        _ => None,
    }
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "MiniMax-M3.1-Flash", Some(0.0), false),
        catalog_option(tool_id, "MiniMax-M3", Some(0.0), false),
        catalog_option(tool_id, "MiniMax-M2.7", Some(0.0), false),
        catalog_option(tool_id, "MiniMax-M2.7-highspeed", Some(0.0), false),
    ]
}

fn adapter(
    host: std::sync::Arc<dyn crate::platform::PlatformHost>,
) -> std::sync::Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(crate::adapter::minimax::MiniMaxAdapter::with_host(host))
}
