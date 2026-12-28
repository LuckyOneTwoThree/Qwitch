use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "trae_cn",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &["trae"],
    display_name: "Trae CN",
    short_name: "Trae CN",
    channel: UpstreamChannel::OpencodeBridge,
    cooldown_cap_secs: None,
    counts_no_cache: true,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: Some("trae-cn"),
    wire_model_id,
    default_models,
};

fn wire_model_id(cid: &str) -> Option<String> {
    match cid {
        "deepseek-v4-pro" => Some("DeepSeek-V4-Pro".into()),
        "doubao-seed-2.1-pro" => Some("Doubao-Seed-2.1-Pro".into()),
        "doubao-seed-2.1-turbo" => Some("Doubao-Seed-2.1-Turbo".into()),
        "doubao-seed-code" => Some("Doubao-Seed-Code".into()),
        "deepseek-v4.1-flash"
        | "glm-5.4"
        | "glm-5.3"
        | "glm-5.3-flash"
        | "glm-5.2"
        | "kimi-k3.1-pro"
        | "kimi-k3"
        | "kimi-k2.8-preview"
        | "kimi-k2.7-code"
        | "minimax-m3"
        | "minimax-m3.1-flash"
        | "mimo-v2.6-pro"
        | "mimo-v2.6-flash"
        | "step-5-preview"
        | "qwen4-max"
        | "qwen3.8-max"
        | "qwen3.8-flash" => Some(cid.to_string()),
        _ => None,
    }
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "DeepSeek-V4-Pro", Some(0.72), false),
        catalog_option(tool_id, "deepseek-v4.1-flash", Some(0.12), false),
        catalog_option(tool_id, "glm-5.4", None, false),
        catalog_option(tool_id, "glm-5.3", Some(0.78), false),
        catalog_option(tool_id, "glm-5.3-flash", Some(0.08), false),
        catalog_option(tool_id, "glm-5.2", Some(0.78), false),
        catalog_option(tool_id, "kimi-k3.1-pro", Some(1.2), false),
        catalog_option(tool_id, "kimi-k3", Some(1.83), false),
        catalog_option(tool_id, "kimi-k2.8-preview", Some(0.98), false),
        catalog_option(tool_id, "kimi-k2.7-code", Some(0.83), false),
        catalog_option(tool_id, "minimax-m3.1-flash", Some(0.09), false),
        catalog_option(tool_id, "minimax-m3", Some(0.26), false),
        catalog_option(tool_id, "qwen4-max", None, false),
        catalog_option(tool_id, "qwen3.8-max", None, false),
        catalog_option(tool_id, "qwen3.8-flash", Some(0.08), false),
        catalog_option(tool_id, "step-5-preview", Some(0.48), false),
        catalog_option(tool_id, "mimo-v2.6-pro", Some(0.15), false),
        catalog_option(tool_id, "mimo-v2.6-flash", None, false),
        catalog_option(tool_id, "Doubao-Seed-2.1-Pro", Some(0.8), false),
        catalog_option(tool_id, "Doubao-Seed-2.1-Turbo", Some(0.2), false),
        catalog_option(tool_id, "Doubao-Seed-Code", Some(0.06), false),
    ]
}

fn adapter(
    host: std::sync::Arc<dyn crate::platform::PlatformHost>,
) -> std::sync::Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(crate::adapter::trae::TraeAdapter::with_host(true, host))
}
