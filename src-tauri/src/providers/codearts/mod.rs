use std::sync::Arc;

pub mod adapter;
pub mod discoverer;
pub mod egress;
pub mod manifest;
pub mod paths;

use super::Provider;
use crate::domain::{UpstreamChannel, UpstreamModelOption};

pub const PROVIDER: Provider = Provider {
    id: "codearts",
    manifest: manifest::manifest,
    adapter,
    egress: egress::egress,
    paths: paths::PATH,
    aliases: &[],
    display_name: "CodeArts",
    short_name: "CodeArts",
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
        "openpangu-coder-pro" => Some("openPangu-Coder-Pro".into()),
        "glm-5.3" => Some("glm-5.3".into()),
        "glm-5.2" => Some("glm-5.2".into()),
        "deepseek-v4-pro" => Some("deepseek-v4-pro".into()),
        "deepseek-v4.1-flash"
        | "deepseek-v4.1-flash-1017"
        | "glm-5.3-flash"
        | "kimi-k3.1-pro"
        | "kimi-k3" => Some(cid.to_string()),
        _ => None,
    }
}

fn default_models(_tool_id: &str) -> Vec<UpstreamModelOption> {
    // 码道没有可靠的模型目录接口；不再编造静态目录，真实目录由客户端日志或预设提供。
    Vec::new()
}

fn adapter(
    host: std::sync::Arc<dyn crate::platform::PlatformHost>,
) -> std::sync::Arc<dyn crate::adapter::ToolAdapter> {
    Arc::new(crate::adapter::codearts::CodeArtsAdapter::with_host(host))
}
