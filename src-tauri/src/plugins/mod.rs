pub mod compat;
pub mod declarative;
pub mod egress;
pub mod ingress;
pub mod installer;
pub mod manifest;
pub mod order;
pub mod permissions;
pub mod registry;
pub mod snapshot;
pub mod subprocess;

pub use compat::*;
pub use declarative::*;
pub use egress::*;
pub use ingress::*;
pub use installer::*;
pub use manifest::*;
pub use order::*;
pub use permissions::*;
pub use registry::*;
pub use snapshot::*;
pub use subprocess::*;

/// 外部插件 manifest 的唯一 schema 版本。
///
/// 文档只能引用这个常量名，不得写具体数字：版本升级时，写死数字的说明
/// 会静默变成错误信息，而引用常量的说明永远正确。
pub const MANIFEST_SCHEMA_VERSION: u32 = 2;

#[cfg(test)]
mod e2e_tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;

    /// Codex 桌面版对**全部**内置出口，在网关默认运行时（Responses 增量流式开启）
    /// 下都必须判为「协议兼容」。
    ///
    /// 这条用例直接使用真实的内置注册表（而不是手写画像），因此任何一方改动
    /// ——入口协议、出口协议、能力声明、兼容判定逻辑——都会被它抓到。
    /// 它就是 v0.9.0 那道 `tools.is_empty()` 门禁导致 Codex 全线降级的回归守卫。
    #[test]
    fn codex_desktop_is_compatible_with_every_builtin_egress_by_default() {
        let reg = PluginRegistry::new_with_builtins();
        let ingress = reg
            .ingress_profile("codex_desktop")
            .expect("内置 Codex 入口画像");
        let matrix = BridgeMatrix::default_kernel();
        let runtime = RuntimeStreamingProfile {
            responses_incremental: true,
            private_upstream_incremental: true,
        };

        let ids: Vec<String> = reg.egress_ids().into_iter().collect();
        assert!(!ids.is_empty(), "内置出口注册表为空");

        let mut not_compatible = Vec::new();
        let mut checked = 0usize;
        for id in &ids {
            let Some(egress) = reg.egress_profile(id) else {
                continue;
            };
            // 合规模式下刻意不声明协议桥（如 Claude Pro/Max 订阅），本就不该进跨工具网关。
            if egress.wire_protocols.is_empty() {
                continue;
            }
            checked += 1;
            let report = CompatibilityEngine::evaluate(ingress, egress, None, &matrix, runtime);
            if report.level != CompatibilityLevel::Compatible {
                not_compatible.push(format!(
                    "{id}: level={:?} transport={:?} issues={:?}",
                    report.level,
                    report.transport_mode,
                    report
                        .issues
                        .iter()
                        .map(|i| i.code.clone())
                        .collect::<Vec<_>>()
                ));
            }
        }
        assert!(checked > 0, "没有任何内置出口可供校验");
        assert!(
            not_compatible.is_empty(),
            "以下内置出口对 Codex 仍被判为非兼容：{not_compatible:?}"
        );

        // 出口自身的「读全量再转换」能力边界必须如实登记：
        // Trae CN / Qoder CN 是私有 SSE 上游，正文会成块到达；其余内置出口是真流式。
        let mut buffering = Vec::new();
        let mut streaming = Vec::new();
        for id in &ids {
            let Some(egress) = reg.egress_profile(id) else {
                continue;
            };
            if egress.constraints.upstream_buffers_response {
                buffering.push(id.clone());
            } else {
                streaming.push(id.clone());
            }
        }
        assert!(
            buffering.contains(&"trae_cn".to_string())
                && buffering.contains(&"qoder_cn".to_string()),
            "Trae CN / Qoder CN 属于读全量再转换的私有 SSE 上游，必须标记上游缓冲：{buffering:?}"
        );
        assert!(
            !streaming.contains(&"trae_cn".to_string()),
            "Trae CN 不应同时出现在真流式列表里"
        );
        assert!(
            streaming.contains(&"workbuddy".to_string()),
            "WorkBuddy 成功路径是逐帧透传，不应被标为上游缓冲：{streaming:?}"
        );
    }

    #[test]
    fn reference_qoder_ingress_and_codex_egress_plugins_validate_and_match_compatibly() {
        // 只为单测服务的稳定夹具：对外示例统一指向 `qwitch-plugins/`，
        // 这样产品插件目录的内容改动不会把内核测试一起带漂。
        let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins");
        let qoder_dir = fixtures.join("ingress-qoder");
        let codex_dir = fixtures.join("egress-codex-sub");

        let (qoder_manifest, qoder_hash) = validate_plugin_dir(&qoder_dir).unwrap();
        let (codex_manifest, codex_hash) = validate_plugin_dir(&codex_dir).unwrap();

        let mut reg = PluginRegistry::new_with_builtins();
        reg.register_external(qoder_manifest.clone(), qoder_hash, qoder_dir, true)
            .unwrap();
        reg.register_external(codex_manifest.clone(), codex_hash, codex_dir, true)
            .unwrap();

        let ingress_prof = reg.ingress_profile("qoder_ingress").unwrap();
        let egress_prof = reg.egress_profile("codex_sub_demo").unwrap();
        let report = CompatibilityEngine::evaluate(
            ingress_prof,
            egress_prof,
            None,
            &BridgeMatrix::default_kernel(),
            RuntimeStreamingProfile {
                responses_incremental: true,
                private_upstream_incremental: true,
            },
        );
        assert_eq!(report.level, CompatibilityLevel::Degraded);
        assert!(!report
            .issues
            .iter()
            .any(|i| i.severity == IssueSeverity::Blocker));
        assert!(report.auto_shapers.contains(&"must_stream".to_string()));
        assert!(report
            .auto_shapers
            .contains(&"requires_instructions".to_string()));
        assert!(report.auto_shapers.contains(&"disallow_store".to_string()));

        // 也验证从 JSON 单文件导入声明式 qoder 插件
        let tmp = std::env::temp_dir().join(format!("qwitch_e2e_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let staged = stage_json_plugin(
            &fixtures.join("ingress-qoder/manifest.json"),
            &tmp,
            &HashSet::new(),
        )
        .unwrap();
        let committed = commit_staged_plugin(staged, &tmp).unwrap();
        assert!(committed.join("manifest.json").is_file());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `qwitch-plugins/` 仓库的样例必须能在不重新编译主程序的前提下安装并被注册表识别。
    #[test]
    fn qwitch_plugins_repo_samples_install_without_recompile() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let plugin_repo = repo_root.join("qwitch-plugins");
        let tmp = std::env::temp_dir().join(format!("qwitch_plugin_repo_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();

        // 走真实安装路径：暂存 → 校验 → 落盘到 data_dir/plugins/<id>。
        // 从 qwitch-plugins/registry.json 动态读取全部样例，新增插件自动纳入校验。
        let registry_raw = std::fs::read_to_string(plugin_repo.join("registry.json")).unwrap();
        let registry_json: serde_json::Value = serde_json::from_str(&registry_raw).unwrap();
        let entries = registry_json
            .get("plugins")
            .and_then(serde_json::Value::as_array)
            .expect("registry.json must contain plugins array");
        assert!(
            !entries.is_empty(),
            "registry.json plugins must not be empty"
        );
        for entry in entries {
            let rel = entry["path"].as_str().expect("plugin entry path");
            let staged = stage_dir_plugin(&plugin_repo.join(rel), &tmp, &HashSet::new()).unwrap();
            let committed = commit_staged_plugin(staged, &tmp).unwrap();
            assert!(
                committed.join("manifest.json").is_file(),
                "{rel} 应落盘为可直接导入的插件目录"
            );
        }

        // 扫描外部插件目录，模拟应用启动时的装载流程。
        let scanned = scan_external_plugins_v2(&tmp);
        let ids: HashSet<String> = scanned
            .iter()
            .map(|(_, manifest, _)| manifest.id.clone())
            .collect();
        for entry in entries {
            let expected_id = entry["id"].as_str().expect("plugin entry id");
            assert!(ids.contains(expected_id), "应发现 {expected_id}");
        }

        // 注册到全新注册表：不重新编译即可出现在启用列表并提供 profile。
        let mut reg = PluginRegistry::new_with_builtins();
        for (dir, manifest, hash) in scanned {
            reg.register_external(manifest, hash, dir, true).unwrap();
        }
        assert!(reg.ingress_profile("qoder_ingress").is_some());
        assert!(reg.egress_profile("codex_sub_demo").is_some());
        assert!(reg.ingress_profile("zed_ingress").is_some());
        assert!(reg
            .list_enabled_ingress()
            .iter()
            .any(|r| r.manifest.id == "qoder_ingress"));
        assert!(reg
            .list_enabled_egress()
            .iter()
            .any(|r| r.manifest.id == "codex_sub_demo"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn upstream_model_protocol_negotiates_for_multi_protocol_external_egress() {
        let mut reg = PluginRegistry::new_with_builtins();
        let manifest: PluginManifest = serde_json::from_str(
            r#"{
                "schemaVersion": 2,
                "id": "multi_proto_egress",
                "name": "Multi Proto",
                "version": "1.0.0",
                "kind": "egress",
                "transport": "declarative",
                "egressProfile": {
                    "wireProtocols": ["openai_responses", "anthropic_messages"],
                    "declarativeHttp": { "baseUrl": "https://api.example.com" }
                }
            }"#,
        )
        .unwrap();
        reg.register_external(manifest, "hash".into(), PathBuf::from("/tmp"), true)
            .unwrap();
        let _guard = crate::plugins::registry::GlobalRegistryTestGuard::lock_and_publish(&reg);

        assert_eq!(
            crate::domain::upstream_model_protocol_for_incoming(
                "multi_proto_egress",
                "m",
                crate::domain::WireProtocolKind::AnthropicMessages,
            ),
            crate::domain::WireProtocolKind::AnthropicMessages
        );
        assert_eq!(
            crate::domain::upstream_model_protocol_for_incoming(
                "multi_proto_egress",
                "m",
                crate::domain::WireProtocolKind::OpenaiChat,
            ),
            crate::domain::WireProtocolKind::OpenaiResponses
        );
    }
}
