use super::super::{egress_manifest, standard_egress_provides};
use crate::domain::{AuthMethod, WireProtocolKind};
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, EgressProvides, PluginManifest,
    TokenSwitchPolicy,
};

pub fn manifest() -> PluginManifest {
    egress_manifest(
        "github_copilot",
        "GitHub Copilot",
        "GitHub Copilot Pro / Business · Premium Requests quota & pool",
        "/icons/github-copilot.svg",
        "#24292f",
        EgressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiChat],
            auth_methods: vec![
                AuthMethod::LocalImport,
                AuthMethod::WebviewOauth,
                AuthMethod::TokenPaste,
            ],
            account_capabilities: EgressAccountCapabilities {
                supports_quota_query: true,
                supports_daily_claim: false,
                supports_client_switch: false,
                claim_requires_client_switch: false,
                supports_multi_instance: false,
                concurrent_with_desktop_client: true,
                token_switch: TokenSwitchPolicy::Never,
                local_snapshot_token_files: Vec::new(),
            },
            provides: EgressProvides {
                vision: true,
                ..standard_egress_provides()
            },
            constraints: EgressConstraints::default(),
            declarative_http: None,
            default_models: vec![
                "gpt-4.1".to_string(),
                "claude-sonnet-4.5".to_string(),
                "gemini-2.5-pro".to_string(),
                "o4-mini".to_string(),
            ],
        },
    )
}
