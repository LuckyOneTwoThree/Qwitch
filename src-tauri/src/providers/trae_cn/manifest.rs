use super::super::{egress_manifest, standard_egress_provides};
use crate::domain::{AuthMethod, WireProtocolKind};
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, PluginManifest, TokenSwitchPolicy,
};

pub fn manifest() -> PluginManifest {
    egress_manifest(
        "trae_cn",
        "Trae CN",
        "ByteDance AI IDE (CN)",
        "/icons/trae-cn.svg",
        "#10b981",
        EgressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiChat],
            auth_methods: vec![
                AuthMethod::LocalImport,
                AuthMethod::WebviewOauth,
                AuthMethod::TokenPaste,
            ],
            account_capabilities: EgressAccountCapabilities {
                supports_quota_query: true,
                supports_daily_claim: true,
                supports_client_switch: true,
                claim_requires_client_switch: false,
                supports_multi_instance: false,
                concurrent_with_desktop_client: false,
                token_switch: TokenSwitchPolicy::Always,
                local_snapshot_token_files: vec![
                    "decrypted_token.txt".to_string(),
                    "icube_auth_entries.json".to_string(),
                ],
            },
            provides: standard_egress_provides(),
            constraints: EgressConstraints {
                // Trae 上游是私有 SSE，必须读全量再转 OpenAI chunk，正文不会逐块到达。
                upstream_buffers_response: true,
                ..Default::default()
            },
            declarative_http: None,
            default_models: Vec::new(),
        },
    )
}
