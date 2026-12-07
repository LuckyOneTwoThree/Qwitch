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

#[cfg(test)]
mod e2e_tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::PathBuf;

    #[test]
    fn reference_qoder_ingress_and_codex_egress_plugins_validate_and_match_compatibly() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let qoder_dir = repo_root.join("examples/plugins/ingress-qoder");
        let codex_dir = repo_root.join("examples/plugins/egress-codex-sub");

        let (qoder_manifest, qoder_hash) = validate_plugin_dir(&qoder_dir).unwrap();
        let (codex_manifest, codex_hash) = validate_plugin_dir(&codex_dir).unwrap();

        let mut reg = PluginRegistry::new_with_builtins();
        reg.register_external(qoder_manifest.clone(), qoder_hash, qoder_dir, true)
            .unwrap();
        reg.register_external(codex_manifest.clone(), codex_hash, codex_dir, true)
            .unwrap();

        let ingress_prof = reg.ingress_profile("qoder_ingress").unwrap();
        let egress_prof = reg.egress_profile("codex_sub").unwrap();
        let report = CompatibilityEngine::evaluate(
            ingress_prof,
            egress_prof,
            None,
            &BridgeMatrix::default_kernel(),
            RuntimeStreamingProfile {
                responses_incremental: true,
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
            &repo_root.join("examples/plugins/ingress-qoder/manifest.json"),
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
        for rel in ["ingress/qoder", "egress/codex-sub"] {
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
        assert!(ids.contains("qoder_ingress"), "应发现 qoder_ingress");
        assert!(ids.contains("codex_sub"), "应发现 codex_sub");

        // 注册到全新注册表：不重新编译即可出现在启用列表并提供 profile。
        let mut reg = PluginRegistry::new_with_builtins();
        for (dir, manifest, hash) in scanned {
            reg.register_external(manifest, hash, dir, true).unwrap();
        }
        assert!(reg.ingress_profile("qoder_ingress").is_some());
        assert!(reg.egress_profile("codex_sub").is_some());
        assert!(reg
            .list_enabled_ingress()
            .iter()
            .any(|r| r.manifest.id == "qoder_ingress"));
        assert!(reg
            .list_enabled_egress()
            .iter()
            .any(|r| r.manifest.id == "codex_sub"));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
