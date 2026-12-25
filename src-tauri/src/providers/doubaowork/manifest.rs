use super::super::{egress_manifest, standard_egress_provides};
use crate::domain::{AuthMethod, WireProtocolKind};
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, PluginManifest, TokenSwitchPolicy,
};

pub fn manifest() -> PluginManifest {
    egress_manifest(
        "doubaowork",
        "Doubao Work",
        "ByteDance Doubao Work desktop Agent",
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
                // 与 adapter.rs 的 AdapterCapabilities 保持一致：领取不再强制冷切，
                // 批量/自动领取不会为豆包串行杀启客户端（改为卡片手动两级领取）。
                // 两处若不一致，插件中心声明的能力会与实际行为对不上。
                claim_requires_client_switch: false,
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
