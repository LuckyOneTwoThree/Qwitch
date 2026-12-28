use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;
pub(crate) mod protocol;

use super::{catalog_option, Provider};
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "doubaowork",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "Doubao Work",
    short_name: "Doubao Work",
    channel: UpstreamChannel::OpencodeBridge,
    cooldown_cap_secs: Some(15),
    counts_no_cache: false,
    probe_models: Some(discoverer::probe_models),
    discovery_provider_id: None,
    wire_model_id,
    default_models,
};

fn wire_model_id(cid: &str) -> Option<String> {
    match cid {
        "auto" => Some("9".into()),
        "doubao-2.1-pro" => Some("5".into()),
        "doubao-2.1-lite" => Some("seed-lite-7b".into()),
        "deepseek-v4.1-flash" => Some("person-deepseek-v4-1-flash-261017".into()),
        "deepseek-v4-pro" => Some("person-deepseek-v4-pro-ga-260813".into()),
        "glm-5.4" => Some("person-glm-5-4".into()),
        "kimi-k3.1-pro" => Some("person-kimi-k3-1-pro-261111".into()),
        "kimi-k3.1-pro-fast" => Some("person-kimi-k3-1-pro-highspeed-261111".into()),
        "kimi-k3" => Some("person-kimi-k3-261111".into()),
        "glm-5.3" => Some("person-glm-5-3-261111".into()),
        "glm-5.3-flash" => Some("person-glm-5-3-flash-261111".into()),
        "qwen4-max" | "qwen-4-max" => Some("person-qwen4-max".into()),
        "qwen3.8-max" | "qwen-3.8-max" => Some("person-qwen3-8-max".into()),
        "qwen3.8-flash" | "qwen-3.8-flash" => Some("person-qwen3-8-flash".into()),
        "mimo-v2.6-pro" => Some("person-mimo-v2-6-pro".into()),
        "mimo-v2.6-flash" => Some("person-mimo-v2-6-flash".into()),
        _ => None,
    }
}

fn default_models(tool_id: &str) -> Vec<UpstreamModelOption> {
    vec![
        catalog_option(tool_id, "auto", None, false),
        catalog_option(tool_id, "doubao-2.1-pro", None, false),
        catalog_option(tool_id, "doubao-2.1-lite", None, false),
        catalog_option(tool_id, "deepseek-v4.1-flash", None, false),
        catalog_option(tool_id, "deepseek-v4-pro", None, false),
        catalog_option(tool_id, "glm-5.4", None, false),
        catalog_option(tool_id, "glm-5.3", None, false),
        catalog_option(tool_id, "glm-5.3-flash", None, false),
        catalog_option(tool_id, "kimi-k3.1-pro", None, false),
        catalog_option(tool_id, "kimi-k3.1-pro-fast", None, false),
        catalog_option(tool_id, "kimi-k3", None, false),
        catalog_option(tool_id, "qwen-4-max", None, false),
        catalog_option(tool_id, "qwen-3.8-max", None, false),
        catalog_option(tool_id, "qwen-3.8-flash", None, false),
        catalog_option(tool_id, "mimo-v2.6-pro", None, false),
        catalog_option(tool_id, "mimo-v2.6-flash", None, false),
    ]
}

fn adapter(
    host: std::sync::Arc<dyn crate::platform::PlatformHost>,
) -> std::sync::Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(crate::adapter::doubaowork::DoubaoWorkAdapter::with_host(
        host,
    ))
}
