use super::super::egress_manifest;
use crate::domain::AuthMethod;
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, EgressProvides, PluginManifest,
    TokenSwitchPolicy,
};

pub fn manifest() -> PluginManifest {
    egress_manifest(
        "claude_sub",
        "Claude Pro / Max",
        "Claude Code 5h/7d quota & local account switch (compliance mode)",
        "/icons/agent-claude.png",
        "#d97757",
        EgressProfile {
            // Compliance boundary: explicitly non-routable in cross-tool gateway pools
            // to respect Anthropic Consumer Terms of Service.
            wire_protocols: Vec::new(),
            auth_methods: vec![
                AuthMethod::LocalImport,
                AuthMethod::WebviewOauth,
                AuthMethod::TokenPaste,
            ],
            account_capabilities: EgressAccountCapabilities {
                supports_quota_query: true,
                supports_daily_claim: false,
                supports_client_switch: true,
                claim_requires_client_switch: false,
                supports_multi_instance: false,
                concurrent_with_desktop_client: true,
                token_switch: TokenSwitchPolicy::Always,
                local_snapshot_token_files: vec![".credentials.json".to_string()],
            },
            provides: EgressProvides::default(),
            constraints: EgressConstraints::default(),
            declarative_http: None,
            default_models: Vec::new(),
        },
    )
}
