use super::super::{egress_manifest, standard_egress_provides};
use crate::domain::{AuthMethod, WireProtocolKind};
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, PluginManifest, TokenSwitchPolicy,
};

pub fn manifest() -> PluginManifest {
    egress_manifest(
        "doubaowork",
        "豆包工作",
        "字节跳动豆包工作桌面 Agent",
        "/icons/doubaowork.png",
        "#6366f1",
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
                claim_requires_client_switch: true,
                supports_multi_instance: false,
                concurrent_with_desktop_client: true,
                token_switch: TokenSwitchPolicy::Never,
                local_snapshot_token_files: vec!["decrypted_token.txt".to_string()],
            },
            provides: standard_egress_provides(),
            constraints: EgressConstraints::default(),
            declarative_http: None,
            default_models: Vec::new(),
        },
    )
}
