use super::super::{egress_manifest, standard_egress_provides};
use crate::domain::{AuthMethod, WireProtocolKind};
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, EgressProvides, PluginManifest,
    SystemPromptPolicy, TokenSwitchPolicy,
};

pub fn manifest() -> PluginManifest {
    egress_manifest(
        "codex_sub",
        "Codex Subscription",
        "OpenAI ChatGPT Plus / Pro (Codex) · 5h/7d quota & pool",
        "/icons/agent-codex.png",
        "#10a37f",
        EgressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiResponses],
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
                local_snapshot_token_files: vec!["auth.json".to_string()],
            },
            provides: EgressProvides {
                vision: true,
                encrypted_reasoning: true,
                compact: true,
                ..standard_egress_provides()
            },
            constraints: EgressConstraints {
                must_stream: true,
                requires_instructions: true,
                disallow_store: true,
                strip_temperature_on_reasoning: true,
                system_prompt_policy: SystemPromptPolicy::Standard,
                ..Default::default()
            },
            declarative_http: None,
            default_models: vec![
                "gpt-5.4".to_string(),
                "gpt-5.3-codex".to_string(),
                "gpt-5.3-codex-spark".to_string(),
            ],
        },
    )
}
