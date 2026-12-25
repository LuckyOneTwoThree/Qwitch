use super::super::{egress_manifest, standard_egress_provides};
use crate::domain::{AuthMethod, WireProtocolKind};
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, EgressProvides, PluginManifest,
    TokenSwitchPolicy,
};

pub fn manifest() -> PluginManifest {
    egress_manifest(
        "minimax_code_cn",
        "MiniMax Code CN",
        "MiniMax Code desktop (CN)",
        "/icons/minimax-code.png?v=2",
        "#0ea5e9",
        EgressProfile {
            wire_protocols: vec![WireProtocolKind::AnthropicMessages],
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
                token_switch: TokenSwitchPolicy::Never,
                local_snapshot_token_files: vec![
                    "decrypted_token.txt".to_string(),
                    "auth.json".to_string(),
                ],
            },
            provides: EgressProvides {
                encrypted_reasoning: true,
                ..standard_egress_provides()
            },
            constraints: EgressConstraints::default(),
            declarative_http: None,
            default_models: Vec::new(),
        },
    )
}
