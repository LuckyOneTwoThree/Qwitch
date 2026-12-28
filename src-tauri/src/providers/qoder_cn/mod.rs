use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "qoder_cn",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &["qoder"],
    display_name: "Qoder CN",
    short_name: "Qoder CN",
    channel: UpstreamChannel::OpencodeBridge,
    cooldown_cap_secs: None,
    counts_no_cache: false,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: Some("qoder-cn"),
    wire_model_id,
    default_models,
};

fn wire_model_id(cid: &str) -> Option<String> {
    match cid {
        "deepseek-v4-pro" => Some("dmodel".into()),
        "deepseek-v4.1-flash" => Some("dfmodel".into()),
        "glm-5.3" => Some("gmodel".into()),
        "glm-5.3-flash" => Some("gfmodel".into()),
        "kimi-k3.1-pro" => Some("kmodel_latest".into()),
        "kimi-k2.8-preview" => Some("kmodel".into()),
        "minimax-m3.1-flash" => Some("mmodel".into()),
        "qwen4-max" => Some("qmodel_latest".into()),
        "qwen3.8-max" => Some("qmodel_38max".into()),
        "qwen3.8-flash" => Some("qfmodel".into()),
        "step-5-preview" => Some("jmodel".into()),
        "fast" => Some("fast".into()),
        _ => None,
    }
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "dmodel", Some(0.5), false),
        catalog_option(tool_id, "dfmodel", Some(0.1), false),
        catalog_option(tool_id, "gmodel", Some(0.8), false),
        catalog_option(tool_id, "gfmodel", Some(0.1), false),
        catalog_option(tool_id, "kmodel_latest", Some(1.0), false),
        catalog_option(tool_id, "kmodel", Some(0.8), false),
        catalog_option(tool_id, "mmodel", Some(0.1), false),
        catalog_option(tool_id, "qmodel_latest", Some(0.4), false),
        catalog_option(tool_id, "qmodel_38max", Some(0.5), false),
        catalog_option(tool_id, "qfmodel", Some(0.1), false),
        catalog_option(tool_id, "jmodel", Some(0.3), false),
        catalog_option(tool_id, "fast", Some(0.6), false),
    ]
}

fn adapter(
    host: std::sync::Arc<dyn crate::platform::PlatformHost>,
) -> std::sync::Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(crate::adapter::qoder::QoderAdapter::with_host(host))
}
