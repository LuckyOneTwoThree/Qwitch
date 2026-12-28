use super::*;
use crate::domain::{
    AffinityMode, CreatePoolInput, CreatePoolMemberInput, CredentialEnvelope, CredentialPayload,
    MemberTier, PoolMember, PoolModelPolicy, PoolStrategy, UpstreamChannel,
};
use crate::plugins::ingress::claude_desktop::{
    set_deployment_mode, write_json_deployment_mode_3p, CLAUDE_CONFIG_UUID,
};
use crate::plugins::ingress::dsh::{build_dsh_models_yaml, upsert_dsh_credentials_yaml};
use crate::plugins::ingress::opencode::{
    opencode_reasoning_variants, opencode_uses_legacy_provider_section,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[test]
fn pending_restart_satisfied_on_exit_or_pid_rotation() {
    assert!(is_pending_restart_satisfied(Some(&[101, 102]), &[]));
    assert!(!is_pending_restart_satisfied(
        Some(&[101, 102]),
        &[101, 205]
    ));
    assert!(is_pending_restart_satisfied(Some(&[101, 102]), &[301, 302]));
    assert!(!is_pending_restart_satisfied(None, &[301]));
    assert!(is_pending_restart_satisfied(None, &[]));
}

/// 回归：进程快照采集失败（子进程超时/异常）曾返回空串，而空快照会被
/// `is_pending_restart_satisfied` 判成「进程已关闭」，导致全部 `NeedsRestart`
/// 绑定被误改写为 `Bound` 并落库 —— 用户永久丢失「需要重启」提示。
/// 空快照必须一律视为采集失败，不做任何对账。
#[test]
fn reconcile_never_clears_pending_restarts_on_empty_snapshot() {
    let root = std::env::temp_dir().join(format!("qwitch-reconcile-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
    let mut options = default_options_for_agent(TargetAgentId::CodexDesktop);
    options.pending_restart_pids = Some(vec![4242]);
    db.upsert_agent_binding(&StoredAgentBinding {
        agent_id: TargetAgentId::CodexDesktop.into(),
        mounted_pool_ids: vec!["pool-x".into()],
        default_model_key: None,
        options,
        status: AgentBindingStatus::NeedsRestart,
        last_hit_at: None,
    })
    .expect("seed needs-restart binding");

    // 空快照 / 纯空白快照：必须原样保留 NeedsRestart，且不报告任何清除
    for snap in ["", "   \n\t "] {
        assert!(
            reconcile_pending_restarts_with_snapshot(&db, snap).is_empty(),
            "空快照不得对账（snap={snap:?}）"
        );
        let stored = db
            .get_stored_agent_bindings()
            .expect("read bindings")
            .into_iter()
            .find(|b| b.agent_id == AgentId::from(TargetAgentId::CodexDesktop))
            .expect("binding exists");
        assert_eq!(
            stored.status,
            AgentBindingStatus::NeedsRestart,
            "采集失败不得把 NeedsRestart 改写为 Bound（snap={snap:?}）"
        );
        assert_eq!(
            stored.options.pending_restart_pids.as_deref(),
            Some(&[4242u32][..]),
            "采集失败不得清空 pending_restart_pids（snap={snap:?}）"
        );
    }

    // 对照：非空快照必须仍然正常对账，证明守卫只拦「采集失败」而不误伤有效快照。
    // 快照里只有无关进程 → 目标 Agent 确实不在运行 → 待重启应被正常清除。
    let unrelated = "zzz-unrelated-process\n";
    assert_eq!(
        reconcile_pending_restarts_with_snapshot(&db, unrelated),
        vec![AgentId::from(TargetAgentId::CodexDesktop)],
        "有效快照必须照常对账（只拦空快照）"
    );
    let stored = db
        .get_stored_agent_bindings()
        .expect("read bindings")
        .into_iter()
        .find(|b| b.agent_id == AgentId::from(TargetAgentId::CodexDesktop))
        .expect("binding exists");
    assert_eq!(
        stored.status,
        AgentBindingStatus::Bound,
        "进程确实已退出时应恢复为 Bound"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(target_os = "macos")]
#[test]
fn agent_pids_parsed_from_macos_snapshot() {
    let snap = "\
1234 /Applications/Codex.app/Contents/MacOS/Codex
5678 /Applications/Claude.app/Contents/MacOS/Claude
9999 /usr/bin/python3
";
    assert_eq!(
        agent_pids_in_snapshot(TargetAgentId::CodexDesktop, snap),
        vec![1234]
    );
    assert_eq!(
        agent_pids_in_snapshot(TargetAgentId::ClaudeDesktop, snap),
        vec![5678]
    );
    assert!(agent_pids_in_snapshot(TargetAgentId::Zcode, snap).is_empty());
}

#[cfg(not(target_os = "macos"))]
#[test]
fn agent_pids_parsed_from_windows_csv_snapshot() {
    let snap = "\"Codex.exe\",\"4321\",\"Console\",\"1\",\"100,000 K\"\r\n\"zcode.exe\",\"8765\",\"Console\",\"1\",\"80,000 K\"\r\n";
    assert_eq!(
        agent_pids_in_snapshot(TargetAgentId::CodexDesktop, snap),
        vec![4321]
    );
    assert_eq!(
        agent_pids_in_snapshot(TargetAgentId::Zcode, snap),
        vec![8765]
    );
    assert!(agent_pids_in_snapshot(TargetAgentId::ClaudeDesktop, snap).is_empty());
}

#[cfg(target_os = "macos")]
#[test]
fn process_snapshot_matches_only_running_agents_on_macos() {
    // 回归：历史实现按 Agent 逐个 pgrep；改为单次快照后必须逐 Agent 仍然判准，
    // 且不能因为共享快照把只跑了一个客户端的机器判成「全在运行」。
    let snapshot = "501 /Applications/ChatGPT.app/Contents/MacOS/ChatGPT\n502 /usr/bin/tail -f log";
    assert!(agent_running_in_snapshot(
        TargetAgentId::CodexDesktop,
        snapshot
    ));
    assert!(!agent_running_in_snapshot(
        TargetAgentId::ClaudeDesktop,
        snapshot
    ));
    assert!(!agent_running_in_snapshot(TargetAgentId::Dsh, snapshot));
    assert!(!agent_running_in_snapshot(
        TargetAgentId::Opencode,
        snapshot
    ));
    // 空快照（命令失败）必须一律判为未运行，不能误报「已就绪」
    assert!(!agent_running_in_snapshot(TargetAgentId::CodexDesktop, ""));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn process_snapshot_matches_only_running_agents_on_windows() {
    let snapshot = "\"ChatGPT.exe\",\"501\",\"Console\",\"1\",\"120,000 K\"\r\n";
    assert!(agent_running_in_snapshot(
        TargetAgentId::CodexDesktop,
        snapshot
    ));
    assert!(!agent_running_in_snapshot(
        TargetAgentId::ClaudeDesktop,
        snapshot
    ));
    assert!(!agent_running_in_snapshot(TargetAgentId::Zcode, ""));
}

/// 回归：tasklist 输出的进程名大小写取决于磁盘实际文件名（安装包可能落地小写），
/// 大小写敏感比较会漏判「已运行」，导致重启流程被跳过。
#[cfg(not(target_os = "macos"))]
#[test]
fn process_snapshot_match_is_case_insensitive() {
    let snapshot = "\"zcode.exe\",\"7\",\"Console\",\"1\",\"90,000 K\"\r\n";
    assert!(agent_running_in_snapshot(TargetAgentId::Zcode, snapshot));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn contains_ignore_ascii_case_handles_edges() {
    assert!(contains_ignore_ascii_case("ChatGPT.exe", "chatgpt.exe"));
    assert!(contains_ignore_ascii_case("a ZCode.exe b", "zcode.exe"));
    // 更长的必需串不能被子串误判
    assert!(!contains_ignore_ascii_case("Chat", "ChatGPT"));
    assert!(!contains_ignore_ascii_case("anything", ""));
}

#[test]
fn jsonc_lenient_parses_trailing_comma_and_preserves_fields() {
    let v = parse_jsonc_lenient(
        "{\n  // user config\n  \"mcpServers\": { \"a\": {} },\n  \"theme\": \"dark\",\n}",
    )
    .expect("parse lenient");
    assert_eq!(v["mcpServers"]["a"], serde_json::json!({}));
    assert_eq!(v["theme"], "dark");
}

#[test]
fn jsonc_lenient_rejects_unparseable_config_instead_of_emptying() {
    assert!(parse_jsonc_lenient("{ this is not json ").is_err());
}

fn setup_wiring_env() -> (QwitchDatabase, [u8; 32], PathBuf, PathBuf, Vec<AccountPool>) {
    let root = std::env::temp_dir().join(format!("qwitch-wiring-{}", Uuid::new_v4()));
    let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
    let home_dir = root.join("agent-home");
    std::fs::create_dir_all(home_dir.join("codex")).unwrap();
    std::fs::create_dir_all(home_dir.join("dsh")).unwrap();
    std::fs::write(home_dir.join("codex/config.toml"), "model = \"gpt-5.4\"\n").unwrap();
    std::fs::write(home_dir.join("dsh/.env"), "DEEPSEEK_API_KEY=sk-orig\n").unwrap();
    std::fs::write(
        home_dir.join("dsh/.credentials.yaml"),
        "refs:\n  DEEPSEEK_API_KEY: \"sk-orig\"\n",
    )
    .unwrap();

    let key = [5u8; 32];
    let acc = db
        .upsert_account(
            &key,
            Some("WB"),
            &CredentialEnvelope {
                tool_id: "workbuddy".into(),
                uid: "wb_1".into(),
                display_name: Some("WB".into()),
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: "tok".into(),
                    refresh_token: None,
                    expires_at: None,
                    extra: HashMap::new(),
                },
            },
        )
        .unwrap();
    let pool = db
        .create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Coding池".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::QuotaFirst,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: true,
                fallback_api_key_enabled: false,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["deepseek-v4-pro".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();
    (db, key, root, home_dir, vec![pool])
}

#[test]
fn dsh_wiring_detects_missing_credentials_drift_and_restores_cleanly() {
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();

    let wired = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::Dsh,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions::default(),
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire dsh");
    assert_eq!(wired.status, AgentBindingStatus::Bound);
    assert!(
        std::fs::read_to_string(home_dir.join("dsh/.credentials.yaml"))
            .unwrap()
            .contains("QWITCH_GATEWAY_KEY")
    );

    // 模拟外部删掉 .credentials.yaml 中的 Qwitch key -> 必须报配置漂移
    std::fs::write(
        home_dir.join("dsh/.credentials.yaml"),
        "refs:\n  DEEPSEEK_API_KEY: \"sk-orig\"\n",
    )
    .unwrap();
    let inspected =
        inspect_all_agent_bindings(&db, &pools, "127.0.0.1", 18425, false, Some(&home_dir))
            .unwrap();
    let dsh = inspected
        .iter()
        .find(|b| b.agent_id == AgentId::from(TargetAgentId::Dsh))
        .unwrap();
    assert_eq!(dsh.status, AgentBindingStatus::Drifted);

    // 还原后恢复原始文件内容
    let unbound = unbind_and_restore_agent(
        &db,
        &key,
        TargetAgentId::Dsh,
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("unbind");
    assert_eq!(unbound.status, AgentBindingStatus::Unbound);
    assert_eq!(
        std::fs::read_to_string(home_dir.join("dsh/.env")).unwrap(),
        "DEEPSEEK_API_KEY=sk-orig\n"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// 插件中心保存的入口排序必须真正作用于 Agent 接入列表，而不只影响插件卡片。
#[test]
fn inspect_all_agent_bindings_applies_saved_ingress_order() {
    let (db, _key, root, home_dir, pools) = setup_wiring_env();

    let default_list =
        inspect_all_agent_bindings(&db, &pools, "127.0.0.1", 18425, false, Some(&home_dir))
            .unwrap();
    assert_eq!(
        default_list[0].agent_id.as_str(),
        "dsh",
        "默认顺序应为内置声明顺序"
    );

    db.set_plugin_orders(
        "ingress",
        &["claude_desktop".to_string(), "zcode".to_string()],
    )
    .unwrap();

    let ordered =
        inspect_all_agent_bindings(&db, &pools, "127.0.0.1", 18425, false, Some(&home_dir))
            .unwrap();
    assert_eq!(ordered[0].agent_id.as_str(), "claude_desktop");
    assert_eq!(ordered[1].agent_id.as_str(), "zcode");
    // 未出现在排序表中的入口保持默认相对顺序追加。
    assert_eq!(ordered[2].agent_id.as_str(), "dsh");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_unbind_restores_top_model_while_preserving_qwitch_provider_table() {
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();

    let wired = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::CodexDesktop,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions {
            codex_preserve_table: Some(true),
            ..Default::default()
        },
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire codex");
    assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);

    let wired_toml = std::fs::read_to_string(home_dir.join("codex/config.toml")).unwrap();
    assert!(wired_toml.contains("model_catalog_json = "));
    let catalog_json: Value = serde_json::from_str(
        &std::fs::read_to_string(home_dir.join("codex/qwitch_models.json")).unwrap(),
    )
    .unwrap();
    let first_model = &catalog_json["models"][0];
    assert_eq!(first_model["shell_type"], "shell_command");
    assert_eq!(first_model["visibility"], "list");
    assert!(first_model["base_instructions"].as_str().is_some());
    assert!(first_model["supported_reasoning_levels"].is_array());
    assert!(first_model["truncation_policy"].is_object());

    unbind_and_restore_agent(
        &db,
        &key,
        TargetAgentId::CodexDesktop,
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("unbind codex");

    let restored = std::fs::read_to_string(home_dir.join("codex/config.toml")).unwrap();
    assert!(restored.contains("model = \"gpt-5.4\""));
    assert!(!restored.contains("model_provider = \"qwitch\""));
    assert!(!restored.contains("model_catalog_json ="));
    assert!(restored.contains("[model_providers.qwitch]"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn opencode_v2_writes_models_as_keyed_object_map() {
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();
    std::fs::create_dir_all(home_dir.join("opencode")).unwrap();

    let wired = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::Opencode,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions {
            opencode_schema_version: Some("v2".into()),
            ..Default::default()
        },
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire opencode");
    assert_eq!(wired.status, AgentBindingStatus::Bound);

    let cfg: Value = serde_json::from_str(
        &std::fs::read_to_string(home_dir.join("opencode/opencode.jsonc")).unwrap(),
    )
    .unwrap();
    let models = &cfg["providers"]["qwitch"]["models"];
    assert!(
        models.is_object(),
        "OpenCode v2 models must be an object map, got: {models}"
    );
    let expected_key = format!("{}/deepseek-v4-pro", pools[0].slug);
    let entry = models.get(&expected_key).expect("model key");
    assert_eq!(entry["capabilities"]["tools"], true);
    // deepseek-v4-pro 命中 models.dev 元数据，不再被写死成 200000
    assert_eq!(entry["limit"]["context"], 1048576);
    assert_eq!(entry["limit"]["output"], 393216);
    let _ = std::fs::remove_dir_all(root);
}

/// 一个池里同时挂了两个厂商的模型，且同一厂商的策略不相邻：
/// OpenCode 类客户端的模型选择器按 provider 分组，必须按厂商拆成多个 provider。
fn multi_vendor_pool() -> crate::domain::AccountPool {
    let policy = |model_id: &str| PoolModelPolicy {
        model_id: model_id.into(),
        enabled: true,
        fallback_model_id: None,
        claude_alias_id: None,
        default_thinking: None,
    };
    let member = |id: &str, tool_id: &str, supported: &[&str]| PoolMember {
        id: id.into(),
        account_id: format!("acc-{id}"),
        tool_id: tool_id.into(),
        label: id.into(),
        uid_masked: format!("{id}***"),
        supported_models: supported.iter().map(|s| s.to_string()).collect(),
        tier: MemberTier::T1Primary,
        channel: UpstreamChannel::RustNative,
        enabled: true,
        priority: 1,
        quota_percent: 100,
        quota_text: "100%".into(),
        quota_sort_value: 100.0,
        cooldown_until_ms: None,
        is_active_on_client: None,
        account_status: Some("active".into()),
        code_arts_mode: None,
        last_latency_ms: None,
    };
    crate::domain::AccountPool {
        id: "pool-multi".into(),
        slug: "multi".into(),
        name: "多厂商池".into(),
        description: String::new(),
        scene_tag: String::new(),
        enabled: true,
        strategy: PoolStrategy::Order,
        affinity_mode: AffinityMode::AutoCache,
        skip_active_client_account: false,
        cooldown_seconds: 60,
        auto_refresh_on_401: true,
        fallback_api_key_enabled: false,
        model_policies: vec![
            policy("workbuddy/deepseek-v4-pro"),
            policy("trae_cn/deepseek-v4.1-flash"),
            policy("workbuddy/glm-5.3"),
        ],
        members: vec![
            member(
                "wb",
                "workbuddy",
                &["workbuddy/deepseek-v4-pro", "workbuddy/glm-5.3"],
            ),
            member("trae", "trae_cn", &["trae_cn/deepseek-v4.1-flash"]),
        ],
        today_requests: 0,
        today_failovers: 0,
        cache_hit_rate: 0,
        created_at: "2026-01-01T00:00:00Z".into(),
    }
}

#[test]
fn opencode_model_picker_groups_models_by_vendor() {
    let pools = vec![multi_vendor_pool()];
    let mounted = vec!["pool-multi".to_string()];
    let options = AgentBindingOptions {
        opencode_schema_version: Some("v2".into()),
        ..Default::default()
    };
    let (_, after) = build_agent_config_snippets(
        TargetAgentId::Opencode,
        &mounted,
        Some("pool-multi::trae_cn/deepseek-v4.1-flash"),
        &pools,
        "127.0.0.1",
        18425,
        &options,
        false,
    );
    let body = after.split_once('\n').expect("snippet has header").1;
    let doc: Value = serde_json::from_str(body).expect("v2 config json");

    let providers = doc["providers"].as_object().expect("providers object");
    assert_eq!(
        providers.keys().cloned().collect::<Vec<_>>(),
        vec!["qwitch-trae_cn".to_string(), "qwitch-workbuddy".to_string()],
        "每个厂商一个 provider（选择器分组标题即 provider 名）"
    );
    assert_eq!(providers["qwitch-workbuddy"]["name"], "WorkBuddy");
    assert_eq!(providers["qwitch-trae_cn"]["name"], "Trae CN");

    let wb_models = providers["qwitch-workbuddy"]["models"]
        .as_object()
        .expect("workbuddy models");
    assert!(wb_models.contains_key("workbuddy/deepseek-v4-pro"));
    assert!(wb_models.contains_key("workbuddy/glm-5.3"));
    // 模型 key 必须保持完整 wire id：网关按 `厂商/模型` 解析出口
    let trae_models = providers["qwitch-trae_cn"]["models"]
        .as_object()
        .expect("trae models");
    assert_eq!(
        trae_models.keys().cloned().collect::<Vec<_>>(),
        vec!["trae_cn/deepseek-v4.1-flash".to_string()]
    );
    // 分组标题已写明厂商，条目名去掉重复前缀
    assert_eq!(
        trae_models["trae_cn/deepseek-v4.1-flash"]["name"],
        "DeepSeek-V4.1-Flash"
    );
    // 默认模型指向所属厂商的 provider
    assert_eq!(doc["model"], "qwitch-trae_cn/trae_cn/deepseek-v4.1-flash");
}

#[test]
fn opencode_v1_schema_also_splits_providers_per_vendor() {
    let pools = vec![multi_vendor_pool()];
    let mounted = vec!["pool-multi".to_string()];
    let options = AgentBindingOptions {
        opencode_schema_version: Some("v1".into()),
        ..Default::default()
    };
    let (_, after) = build_agent_config_snippets(
        TargetAgentId::Opencode,
        &mounted,
        None,
        &pools,
        "127.0.0.1",
        18425,
        &options,
        false,
    );
    let body = after.split_once('\n').expect("snippet has header").1;
    let doc: Value = serde_json::from_str(body).expect("v1 config json");
    let providers = doc["provider"].as_object().expect("provider object");
    assert!(providers.contains_key("qwitch-workbuddy"));
    assert!(providers.contains_key("qwitch-trae_cn"));
    // 1.x 形状用 npm/options
    assert_eq!(
        providers["qwitch-workbuddy"]["npm"],
        "@ai-sdk/openai-compatible"
    );
    assert!(providers["qwitch-workbuddy"]["options"]["baseURL"]
        .as_str()
        .unwrap_or_default()
        .ends_with("/v1"));
    assert_eq!(
        doc["model"], "qwitch-workbuddy/workbuddy/deepseek-v4-pro",
        "默认模型（未显式指定时为首个模型）指向其所属厂商的 provider"
    );
}

#[test]
fn codex_catalog_keeps_same_vendor_models_adjacent() {
    let pools = vec![multi_vendor_pool()];
    let mounted = vec!["pool-multi".to_string()];
    let (_, after) = build_agent_config_snippets(
        TargetAgentId::CodexDesktop,
        &mounted,
        None,
        &pools,
        "127.0.0.1",
        18425,
        &AgentBindingOptions::default(),
        false,
    );
    let order: Vec<&str> = after
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("#   - "))
        .map(|rest| rest.split(" (").next().unwrap_or(rest))
        .collect();
    assert_eq!(
        order,
        vec![
            "workbuddy/deepseek-v4-pro",
            "workbuddy/glm-5.3",
            "trae_cn/deepseek-v4.1-flash",
        ],
        "Codex 选择器不支持分组，必须靠顺序把同厂商模型聚在一起"
    );
}

#[test]
fn agent_wiring_uses_live_registered_limits_and_falls_back_to_defaults() {
    let mut live_opt = crate::domain::normalize_upstream_model(
        "trae_cn",
        "deepseek-v4.1-flash",
        None,
        None,
        false,
        "live",
    );
    crate::domain::apply_live_context_limits(
        &mut live_opt,
        Some(256_000),
        None,
        Vec::new(),
        "live",
    );
    crate::domain::register_live_wire_ids("trae_cn", std::slice::from_ref(&live_opt));

    let exposed_live = AgentExposedModel {
        key: "pool/trae_cn/deepseek-v4.1-flash".into(),
        pool_id: "pool".into(),
        pool_name: "Pool".into(),
        model_id: "trae_cn/deepseek-v4.1-flash".into(),
        display_name: "Trae CN · DeepSeek-V4.1-Flash".into(),
        wire_model_id: "trae_cn/deepseek-v4.1-flash".into(),
        is_claude_disguised: false,
        account_count: 1,
        healthy_account_count: 1,
        tier_summary: "T1×1".into(),
        is_default: true,
        collision: false,
        context_window: Some(256_000),
        max_output_tokens: None,
        supports_reasoning: true,
    };
    assert_eq!(
        effective_agent_limits(&exposed_live, 200_000, 64_000),
        (256_000, 64_000)
    );

    let exposed_unknown = AgentExposedModel {
        context_window: None,
        max_output_tokens: None,
        ..exposed_live
    };
    assert_eq!(
        effective_agent_limits(&exposed_unknown, 200_000, 64_000),
        (200_000, 64_000)
    );
}

#[test]
fn dsh_models_yaml_declares_reasoning_levels_only_for_supported_models() {
    let supported = AgentExposedModel {
        key: "pool/codearts/deepseek-v4.1-flash".into(),
        pool_id: "pool".into(),
        pool_name: "Pool".into(),
        model_id: "codearts/deepseek-v4.1-flash".into(),
        display_name: "CodeArts · DeepSeek-V4.1-Flash".into(),
        wire_model_id: "codearts/deepseek-v4.1-flash".into(),
        is_claude_disguised: false,
        account_count: 1,
        healthy_account_count: 1,
        tier_summary: "T1×1".into(),
        is_default: true,
        collision: false,
        context_window: Some(200_000),
        max_output_tokens: None,
        supports_reasoning: true,
    };
    let yaml = build_dsh_models_yaml(std::slice::from_ref(&supported), "codearts/x");
    assert!(yaml.contains("reasoningEfforts:"), "got:\n{yaml}");
    for level in ["low", "medium", "high", "xhigh", "max"] {
        assert!(
            yaml.contains(&format!("              {level}: \"{level}\"")),
            "missing {level} in:\n{yaml}"
        );
    }

    let variants = opencode_reasoning_variants(&supported).expect("variants");
    let variants = variants.as_array().expect("variant array");
    assert_eq!(variants.len(), 5);
    assert_eq!(variants[0]["id"], "low");
    assert_eq!(variants[0]["body"]["reasoning_effort"], "low");
    assert_eq!(variants[4]["id"], "max");
    assert_eq!(variants[4]["body"]["reasoning_effort"], "max");

    let unsupported = AgentExposedModel {
        supports_reasoning: false,
        ..supported
    };
    assert!(opencode_reasoning_variants(&unsupported).is_none());
    let plain = build_dsh_models_yaml(&[unsupported], "codearts/x");
    assert!(!plain.contains("reasoningEfforts"), "got:\n{plain}");
}

#[test]
fn exposed_model_vision_modality_matches_egress_capability() {
    let make = |model_id: &str| AgentExposedModel {
        key: format!("pool/{model_id}"),
        pool_id: "pool".into(),
        pool_name: "Pool".into(),
        model_id: model_id.into(),
        display_name: model_id.into(),
        wire_model_id: model_id.into(),
        is_claude_disguised: false,
        account_count: 1,
        healthy_account_count: 1,
        tier_summary: "T1×1".into(),
        is_default: false,
        collision: false,
        context_window: Some(200_000),
        max_output_tokens: None,
        supports_reasoning: true,
    };

    for text_only in [
        "trae_cn/deepseek-v4",
        "trae/deepseek-v4",
        "qoder_cn/claude-sonnet-4",
        "qoder/claude-sonnet-4",
        "doubaowork/doubao-seed",
    ] {
        let m = make(text_only);
        assert!(
            !exposed_model_supports_vision(&m),
            "expected text-only for {text_only}"
        );
    }
    // DSH YAML respects text-only modality for private protocols.
    let dsh_yaml = build_dsh_models_yaml(&[make("trae_cn/deepseek-v4")], "trae_cn/deepseek-v4");
    assert!(
        dsh_yaml.contains("input: [text]"),
        "expected text-only input in DSH YAML, got:\n{dsh_yaml}"
    );
    let dsh_vision_yaml = build_dsh_models_yaml(&[make("codex_sub/gpt-5")], "codex_sub/gpt-5");
    assert!(
        dsh_vision_yaml.contains("input: [text, image]"),
        "expected vision input in DSH YAML, got:\n{dsh_vision_yaml}"
    );
    // Unscoped model id stays backward-compatible (true).
    assert!(exposed_model_supports_vision(&make(
        "pool-phase0/deepseek-v4-pro"
    )));
}

#[test]
fn codex_catalog_uses_model_id_for_apply_patch_and_caps_reasoning_at_xhigh() {
    use super::super::codex_desktop::CodexDesktopPlugin;
    let temp = std::env::temp_dir().join(format!("qwitch-codex-cat-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(temp.join(".codex")).unwrap();
    let plugin = CodexDesktopPlugin;
    let paths = plugin.resolve_paths(&AgentBindingOptions::default(), Some(&temp));
    let exposed = vec![AgentExposedModel {
        key: "coding-main/codex_sub/gpt-5.4".into(),
        pool_id: "coding-main".into(),
        pool_name: "Main".into(),
        model_id: "codex_sub/gpt-5.4".into(),
        display_name: "Codex · GPT-5.4".into(),
        // Multi-pool collision wire id starts with pool slug, not tool_id.
        wire_model_id: "coding-main/codex_sub/gpt-5.4".into(),
        is_claude_disguised: false,
        account_count: 1,
        healthy_account_count: 1,
        tier_summary: "T1×1".into(),
        is_default: true,
        collision: true,
        context_window: Some(272_000),
        max_output_tokens: Some(64_000),
        supports_reasoning: true,
    }];
    let mut options = AgentBindingOptions::default();
    let mut ctx = WriteCtx {
        base_url: "http://127.0.0.1:18425",
        token: "qwitch-bind-codex-desktop-test",
        exposed: &exposed,
        default_wire: "coding-main/codex_sub/gpt-5.4",
        options: &mut options,
    };
    plugin.write_config(&paths, &mut ctx).unwrap();
    let catalog: Value =
        serde_json::from_str(&std::fs::read_to_string(&paths.files[1]).unwrap()).unwrap();
    let entry = catalog["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["slug"] == "coding-main/codex_sub/gpt-5.4")
        .expect("entry present");
    assert_eq!(entry["apply_patch_tool_type"], "freeform");
    let efforts: Vec<&str> = entry["supported_reasoning_levels"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["effort"].as_str())
        .collect();
    assert_eq!(efforts, vec!["low", "medium", "high", "xhigh"]);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn dsh_wiring_repairs_inline_empty_refs_and_preserves_ui_patches() {
    let repaired_existing = upsert_dsh_credentials_yaml(
        "version: 1\nrefs: {}\n  QWITCH_GATEWAY_KEY: \"old-token\"\n",
        "QWITCH_GATEWAY_KEY",
        "qwitch-bind-dsh",
    );
    assert!(
        !repaired_existing.contains("refs: {}"),
        "expected refs: {{}} to be repaired, got:\n{repaired_existing}"
    );
    assert!(repaired_existing.contains("refs:\n  QWITCH_GATEWAY_KEY: \"qwitch-bind-dsh\""));

    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();
    std::fs::create_dir_all(home_dir.join("dsh/profiles/desktop")).unwrap();
    std::fs::write(
        home_dir.join("dsh/.credentials.yaml"),
        "version: 1\nrecords:\n  deepseek/default/apiKey:\n    enc: \"abc\"\nrefs: {}\n",
    )
    .unwrap();
    std::fs::write(
        home_dir.join("dsh/profiles/desktop/cordis.patch.yml"),
        "- id: llm-pi-ai\n  config:\n    baseUrl: \"http://old\"\n- id: ui-settings-account\n  enabled: false\n- id: ui-chat\n  config:\n    showWelcomeTips: false\n",
    )
    .unwrap();

    let wired = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::Dsh,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions::default(),
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire dsh");
    assert_eq!(wired.status, AgentBindingStatus::Bound);

    let creds = std::fs::read_to_string(home_dir.join("dsh/.credentials.yaml")).unwrap();
    assert!(!creds.contains("refs: {}"));
    assert!(creds.contains(&format!(
        "refs:\n  QWITCH_GATEWAY_KEY: \"{}\"",
        agent_token(TargetAgentId::Dsh)
    )));
    assert!(creds.contains("deepseek/default/apiKey:"));

    let patch =
        std::fs::read_to_string(home_dir.join("dsh/profiles/desktop/cordis.patch.yml")).unwrap();
    assert!(patch.contains("baseURL: \"http://127.0.0.1:18425/v1\""));
    assert!(patch.contains("api: openai-completions"));
    assert!(patch.contains("displayName: Qwitch"));
    assert!(!patch.contains("baseUrl:"));
    assert!(!patch.contains("agent-default-model:"));
    assert!(patch.contains("- id: ui-settings-account"));
    assert!(patch.contains("- id: ui-chat"));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_wiring_writes_openai_auth_and_actor_header() {
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();

    let wired = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::CodexDesktop,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions::default(),
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire codex");
    assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);

    let toml = std::fs::read_to_string(home_dir.join("codex/config.toml")).unwrap();
    assert!(toml.contains("requires_openai_auth = true"));
    assert!(toml.contains("stream_idle_timeout_ms = 600000"));
    assert!(toml.contains("http_headers = { \"x-openai-actor-authorization\" = \"qwitch\" }"));
    assert!(toml.contains("wire_api = \"responses\""));
    assert!(toml.contains("base_url = \"http://127.0.0.1:18425/v1\""));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn claude_desktop_isolated_wiring_syncs_both_3p_and_twin_directories() {
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();

    let wired = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::ClaudeDesktop,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions {
            claude_isolated_twin: Some(true),
            ..Default::default()
        },
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire claude");
    assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);
    assert!(wired.drift_reason.is_none());

    for dir_name in ["Claude-3p", "Claude-Qwitch-3p"] {
        let desktop_cfg: Value = serde_json::from_str(
            &std::fs::read_to_string(home_dir.join(dir_name).join("claude_desktop_config.json"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(desktop_cfg["deploymentMode"], "3p");

        let lib_dir = home_dir.join(dir_name).join("configLibrary");
        assert!(lib_dir.join("_meta.json").exists());
        let preset: Value = serde_json::from_str(
            &std::fs::read_to_string(lib_dir.join(format!("{CLAUDE_CONFIG_UUID}.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(preset["inferenceProvider"], "gateway");
        assert_eq!(preset["inferenceGatewayBaseUrl"], "http://127.0.0.1:18425");
    }

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn codex_wiring_preserves_builtin_models_from_cache_and_claude_defaults_to_3p() {
    assert_eq!(
        default_options_for_agent(TargetAgentId::ClaudeDesktop).claude_isolated_twin,
        Some(false)
    );
    let default_claude_paths = resolve_agent_paths(
        TargetAgentId::ClaudeDesktop,
        &default_options_for_agent(TargetAgentId::ClaudeDesktop),
        Some(Path::new("/tmp/qwitch-check")),
    );
    assert_eq!(
        default_claude_paths.primary_display,
        "~/Library/Application Support/Claude-3p/configLibrary/"
    );

    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();
    std::fs::create_dir_all(home_dir.join("codex")).unwrap();
    let builtin_cache = json!({
        "models": [
            {
                "slug": "gpt-6-luna",
                "display_name": "GPT-6-Luna",
                "visibility": "list",
                "priority": 2,
                "supported_in_api": true
            },
            {
                "slug": "codex-auto-review",
                "display_name": "Codex Auto Review",
                "visibility": "hide",
                "priority": 5,
                "supported_in_api": true
            }
        ]
    });
    std::fs::write(
        home_dir.join("codex/models_cache.json"),
        serde_json::to_string_pretty(&builtin_cache).unwrap(),
    )
    .unwrap();

    let wired = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::CodexDesktop,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions::default(),
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire codex with cache");
    assert_eq!(wired.status, AgentBindingStatus::NeedsRestart);

    let catalog_json: Value = serde_json::from_str(
        &std::fs::read_to_string(home_dir.join("codex/qwitch_models.json")).unwrap(),
    )
    .unwrap();
    let models = catalog_json["models"].as_array().unwrap();
    assert!(models.len() >= 3);
    assert_eq!(models[0]["slug"], "gpt-6-luna");
    assert_eq!(models[1]["slug"], "codex-auto-review");
    assert_eq!(models[2]["priority"], 2);
    assert!(models[2]["slug"]
        .as_str()
        .unwrap()
        .contains("deepseek-v4-pro"));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn config_parse_failure_does_not_overwrite_user_file() {
    let dir = std::env::temp_dir().join(format!("qwitch-cfg-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("claude_desktop_config.json");
    let original = "{ /* not valid json */ broken ";
    std::fs::write(&path, original).unwrap();
    let res = write_json_deployment_mode_3p(&path);
    assert!(
        res.is_err(),
        "invalid config must be rejected, not overwritten"
    );
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(after, original, "user config must be preserved verbatim");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn restore_removes_deployment_mode_instead_of_writing_cloud() {
    // 回归：还原/强制清除曾写回 "cloud"，而 Claude Desktop 的 schema 只接受
    // "1p"/"3p"，非法值会导致整份 claude_desktop_config.json 校验失败，
    // 启动时弹「无法加载应用设置」且 mcpServers/preferences 全部不生效。
    let dir = std::env::temp_dir().join(format!("qwitch-cfg-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("claude_desktop_config.json");
    std::fs::write(&path, r#"{"deploymentMode":"3p","mcpServers":{}}"#).unwrap();

    set_deployment_mode(&path, None).unwrap();
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(
        doc.get("deploymentMode").is_none(),
        "还原后必须移除 deploymentMode，不能残留任何值"
    );
    assert!(doc.get("mcpServers").is_some(), "用户其它配置必须原样保留");

    // 字段已不存在时重复还原应是无操作、不报错
    set_deployment_mode(&path, None).unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dsh_force_clear_drops_default_model_pointing_at_qwitch() {
    // 回归：DSH 会把用户选的默认模型写进 cordis.patch.yml 的 `- id: agent-default-model`。
    // 强制清除只删 provider 段、不删这段时，配置文件里会留下 provider: qwitch 的悬空引用，
    // 而 qwitch 的 provider 定义与 QWITCH_GATEWAY_KEY 都已不存在。
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();
    apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::Dsh,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions::default(),
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire dsh");

    let patch_path = home_dir.join("dsh/profiles/desktop/cordis.patch.yml");
    let mut patch = std::fs::read_to_string(&patch_path).unwrap();
    // 模拟 DSH 自己记下的默认模型选择
    patch.push_str("- id: agent-default-model\n  config:\n    provider: qwitch\n    model: codearts/glm-5.3-flash\n");
    // 一个必须保留的无关段落
    patch.push_str("- id: ui-skin-claude-style\n  config:\n    sodium: on\n");
    std::fs::write(&patch_path, patch).unwrap();

    clear_agent_wiring(
        &db,
        &key,
        TargetAgentId::Dsh,
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
        "force",
    )
    .expect("force clear dsh");

    let after = std::fs::read_to_string(&patch_path).unwrap();
    assert!(!after.contains("QWITCH_GATEWAY_KEY"), "provider 段应被移除");
    assert!(
        !after.contains("provider: qwitch"),
        "指向 qwitch 的默认模型必须一并摘掉，否则留下悬空引用：\n{after}"
    );
    assert!(
        after.contains("ui-skin-claude-style"),
        "无关段落必须保留：\n{after}"
    );
    assert!(!std::fs::read_to_string(home_dir.join("dsh/.env"))
        .unwrap()
        .contains("QWITCH_GATEWAY_KEY"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn opencode_provider_shape_follows_explicit_option_or_detected_version() {
    // 显式选项优先
    assert!(opencode_uses_legacy_provider_section(Some("v1"), "2.4.1"));
    assert!(!opencode_uses_legacy_provider_section(Some("v2"), "1.9.0"));
    // 未设置时按版本推断：1.x 只认 provider，2.x 用 providers
    assert!(opencode_uses_legacy_provider_section(None, "1.9.0"));
    assert!(opencode_uses_legacy_provider_section(None, "v0.9.3"));
    assert!(!opencode_uses_legacy_provider_section(None, "2.4.1"));
    assert!(!opencode_uses_legacy_provider_section(None, "2.x"));
    // 版本未知：按当前主线 2.x，不要冒险写 1.x 形状
    assert!(!opencode_uses_legacy_provider_section(None, ""));
    assert!(!opencode_uses_legacy_provider_section(None, "unknown"));
}

#[test]
fn sweeps_stale_qwitch_tmp_files_but_keeps_fresh_and_foreign_ones() {
    let dir = std::env::temp_dir().join(format!("qwitch-tmp-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let stale = dir.join("..credentials.yaml.qwitch-tmp-stale");
    let fresh = dir.join(".config.json.qwitch-tmp-fresh");
    let foreign = dir.join("notes.txt");
    for p in [&stale, &fresh, &foreign] {
        std::fs::write(p, "x").unwrap();
    }
    // 把 stale 的 mtime 拨到 120 秒前
    let f = std::fs::OpenOptions::new()
        .write(true)
        .open(&stale)
        .unwrap();
    f.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(120))
        .unwrap();
    drop(f);

    sweep_stale_qwitch_tmp_files(&dir);

    assert!(!stale.exists(), "超过 60s 的自家临时文件应被清理");
    assert!(fresh.exists(), "刚创建的临时文件不能动（可能正在写入）");
    assert!(foreign.exists(), "非 Qwitch 命名的文件不能动");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn post_write_check_rejects_enum_values_the_target_would_refuse() {
    let dir = std::env::temp_dir().join(format!("qwitch-verify-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let main = dir.join("claude_desktop_config.json");
    let lib = dir.join("lib.json");
    let paths = AgentPaths {
        primary_display: "test".into(),
        files: vec![main.clone(), lib.clone()],
        installed: true,
        version: "2.x".into(),
    };
    let opts = AgentBindingOptions::default();
    std::fs::write(
        &lib,
        json!({
            "inferenceProvider": "gateway",
            "inferenceGatewayBaseUrl": "http://127.0.0.1:8187",
            "inferenceGatewayAuthScheme": "bearer"
        })
        .to_string(),
    )
    .unwrap();

    // 非法枚举值必须被拦下（就是这次 "cloud" 的同类问题）。
    // 后端现在返回错误码协议 `ERR_<CODE>|<detail>`，字段名不再写进错误串（由前端词典渲染），
    // 因此这里断言「码里点名了失败字段」，语义与原先一致。
    std::fs::write(&main, json!({ "deploymentMode": "cloud" }).to_string()).unwrap();
    let err = verify_agent_written_config(TargetAgentId::ClaudeDesktop, &paths, &opts)
        .expect_err("cloud 必须被自检拒掉");
    assert!(
        err.contains("ERR_CLAUDE_DEPLOYMENT_MODE_INVALID") && err.contains("cloud"),
        "错误码应指明字段并带上实际值：{err}"
    );

    // 合法值放行
    std::fs::write(&main, json!({ "deploymentMode": "3p" }).to_string()).unwrap();
    assert!(verify_agent_written_config(TargetAgentId::ClaudeDesktop, &paths, &opts).is_ok());

    // configLibrary 的枚举/必填同样受检
    std::fs::write(
        &lib,
        json!({
            "inferenceProvider": "gateway",
            "inferenceGatewayBaseUrl": "http://127.0.0.1:8187",
            "inferenceGatewayAuthScheme": "apikey"
        })
        .to_string(),
    )
    .unwrap();
    assert!(
        verify_agent_written_config(TargetAgentId::ClaudeDesktop, &paths, &opts).is_err(),
        "authScheme 非法值必须被拦下"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn post_write_check_rejects_wrong_opencode_provider_generation() {
    let dir = std::env::temp_dir().join(format!("qwitch-verify-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = dir.join("opencode.jsonc");
    let paths = AgentPaths {
        primary_display: "test".into(),
        files: vec![cfg.clone()],
        installed: true,
        version: "2.4.1".into(),
    };
    // 2.x 形状的配置
    std::fs::write(
        &cfg,
        json!({
            "model": "qwitch/glm-5.3-flash",
            "providers": { "qwitch": { "settings": { "baseURL": "http://127.0.0.1:8187/v1" }, "models": { "glm-5.3-flash": {} } } }
        })
        .to_string(),
    )
    .unwrap();

    let v2 = AgentBindingOptions {
        opencode_schema_version: Some("v2".into()),
        ..Default::default()
    };
    assert!(verify_agent_written_config(TargetAgentId::Opencode, &paths, &v2).is_ok());

    // 若按 1.x 形状校验，同样这份文件必须被判为缺 provider 段
    let v1 = AgentBindingOptions {
        opencode_schema_version: Some("v1".into()),
        ..Default::default()
    };
    let err = verify_agent_written_config(TargetAgentId::Opencode, &paths, &v1)
        .expect_err("1.x 形状下 providers 段不算数");
    assert!(
        err.contains("provider.qwitch"),
        "错误信息应指明段位置：{err}"
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wires_mimo_and_zcode_providers() {
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    let pid = pools[0].id.clone();
    std::fs::create_dir_all(home_dir.join("mimocode")).unwrap();
    std::fs::create_dir_all(home_dir.join("zcode/v2")).unwrap();

    let mimo = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::Mimo,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions::default(),
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire mimo");
    assert!(matches!(
        mimo.status,
        AgentBindingStatus::Bound | AgentBindingStatus::NeedsRestart
    ));
    let mimo_cfg = std::fs::read_to_string(home_dir.join("mimocode/mimocode.jsonc")).unwrap();
    assert!(mimo_cfg.contains("\"qwitch\""));
    assert!(mimo_cfg.contains("18425"));
    assert!(mimo_cfg.contains("@ai-sdk/openai-compatible"));

    let zcode = apply_agent_wiring(
        &db,
        &key,
        TargetAgentId::Zcode,
        std::slice::from_ref(&pid),
        None,
        &AgentBindingOptions::default(),
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
    )
    .expect("wire zcode");
    assert!(matches!(
        zcode.status,
        AgentBindingStatus::Bound | AgentBindingStatus::NeedsRestart
    ));
    let zc_cfg = std::fs::read_to_string(home_dir.join("zcode/v2/config.json")).unwrap();
    assert!(zc_cfg.contains("qwitch"));
    assert!(zc_cfg.contains("18425"));
    assert!(zc_cfg.contains("anthropic"));
    let zc_rules = std::fs::read_to_string(home_dir.join("zcode/v2/provider_config.json")).unwrap();
    assert!(zc_rules.contains("qwitch"));
    assert!(zc_rules.contains("18425"));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn force_clear_removes_qwitch_but_keeps_other_providers() {
    let (db, key, root, home_dir, pools) = setup_wiring_env();
    std::fs::create_dir_all(home_dir.join("mimocode")).unwrap();
    std::fs::create_dir_all(home_dir.join("zcode/v2")).unwrap();
    std::fs::write(
        home_dir.join("mimocode/mimocode.jsonc"),
        r#"{"model":"qwitch/x","provider":{"qwitch":{"npm":"@ai-sdk/openai-compatible"},"qwitch-trae_cn":{"npm":"@ai-sdk/openai-compatible"},"other":{"npm":"keep"}}}"#,
    )
    .unwrap();
    std::fs::write(
        home_dir.join("zcode/v2/config.json"),
        r#"{"provider":{"qwitch":{"kind":"anthropic"},"other":{"kind":"anthropic"}}}"#,
    )
    .unwrap();
    std::fs::write(
        home_dir.join("zcode/v2/provider_config.json"),
        r#"{"schemaVersion":1,"config":{"providerConfigRules":{"providerRules":[{"providerId":"qwitch"},{"providerId":"other"}]},"modelConfigRules":{"providerModelRules":[{"providerId":"qwitch","modelId":"m"}],"manualProviderModelRules":[]}}}"#,
    )
    .unwrap();

    clear_agent_wiring(
        &db,
        &key,
        TargetAgentId::Mimo,
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
        "force",
    )
    .expect("clear mimo");
    let mimo = std::fs::read_to_string(home_dir.join("mimocode/mimocode.jsonc")).unwrap();
    // 按厂商拆分后的 `qwitch-<vendor>` 也必须一并清掉，否则分组会残留在模型选择器里
    assert!(!mimo.contains("qwitch"));
    assert!(mimo.contains("other"));

    clear_agent_wiring(
        &db,
        &key,
        TargetAgentId::Zcode,
        &pools,
        "127.0.0.1",
        18425,
        false,
        Some(&home_dir),
        "force",
    )
    .expect("clear zcode");
    let zc = std::fs::read_to_string(home_dir.join("zcode/v2/config.json")).unwrap();
    assert!(!zc.contains("qwitch"));
    assert!(zc.contains("other"));
    let zr = std::fs::read_to_string(home_dir.join("zcode/v2/provider_config.json")).unwrap();
    assert!(!zr.contains("qwitch"));
    assert!(zr.contains("other"));

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yaml_and_toml_string_escaping_handles_quotes_backslashes_and_newlines() {
    let raw = "pool \"alpha\"\\beta\nline2\t";
    assert_eq!(
        escape_yaml_double_quoted(raw),
        "pool \\\"alpha\\\"\\\\beta\\nline2\\t"
    );
    assert_eq!(
        escape_toml_basic_string(raw),
        "pool \\\"alpha\\\"\\\\beta\\nline2\\t"
    );
}

/// Phase 0 回归基线：6 个内置 Agent 的挂载片段必须保持稳定。
///
/// 首次生成/有意更新时设置 `PHASE0_UPDATE_GOLDEN=1`，其余情况按文本逐字节比对。
/// 固定使用 `workbuddy` 的 `deepseek-v4-pro` 单成员池，避免依赖真实账号。
fn phase0_baseline_pool() -> crate::domain::AccountPool {
    crate::domain::AccountPool {
        id: "pool-phase0".into(),
        slug: "pool-phase0".into(),
        name: "Phase 0 基线池".into(),
        description: String::new(),
        scene_tag: "Coding".into(),
        enabled: true,
        strategy: PoolStrategy::QuotaFirst,
        affinity_mode: AffinityMode::AutoCache,
        skip_active_client_account: false,
        cooldown_seconds: 60,
        auto_refresh_on_401: true,
        fallback_api_key_enabled: true,
        model_policies: vec![PoolModelPolicy {
            model_id: "deepseek-v4-pro".into(),
            enabled: true,
            fallback_model_id: None,
            claude_alias_id: None,
            default_thinking: None,
        }],
        members: vec![PoolMember {
            id: "member-phase0".into(),
            account_id: "account-phase0".into(),
            tool_id: "workbuddy".into(),
            label: "基线账号".into(),
            uid_masked: "phase0***".into(),
            supported_models: vec!["deepseek-v4-pro".into()],
            tier: MemberTier::T1Primary,
            channel: UpstreamChannel::RustNative,
            enabled: true,
            priority: 1,
            quota_percent: 80,
            quota_text: "80%".into(),
            quota_sort_value: 80.0,
            cooldown_until_ms: None,
            is_active_on_client: None,
            account_status: Some("active".into()),
            code_arts_mode: None,
            last_latency_ms: Some(100),
        }],
        today_requests: 0,
        today_failovers: 0,
        cache_hit_rate: 0,
        created_at: "2026-01-01T00:00:00Z".into(),
    }
}

#[test]
fn phase0_agent_wiring_snippets_match_golden() {
    let pools = vec![phase0_baseline_pool()];
    let mounted = vec!["pool-phase0".to_string()];
    for agent in TargetAgentId::all() {
        let options = default_options_for_agent(agent);
        let (before, after) = build_agent_config_snippets(
            agent,
            &mounted,
            Some("pool-phase0/deepseek-v4-pro"),
            &pools,
            "127.0.0.1",
            18425,
            &options,
            false,
        );
        let rendered = format!("=== BEFORE ===\n{before}\n=== AFTER ===\n{after}\n")
            .replace(&agent_token(agent), "qwitch-bind-phase0-FIXED")
            .replace("\r\n", "\n");

        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/agent_wiring")
            .join(format!("{}.txt", agent.as_str()));
        if std::env::var_os("PHASE0_UPDATE_GOLDEN").is_some() {
            std::fs::create_dir_all(path.parent().expect("fixture dir"))
                .expect("create fixture dir");
            std::fs::write(&path, &rendered).expect("write fixture");
            continue;
        }
        let expected = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取基线 {} 失败: {e}", path.display()))
            // Windows 检出默认 CRLF，而渲染结果始终是 LF，比对前统一换行符。
            .replace("\r\n", "\n");
        assert_eq!(
            rendered,
            expected,
            "Agent {} 的挂载片段与 Phase 0 基线不一致",
            agent.as_str()
        );
    }
}

#[test]
fn open_ingress_agent_wiring_snippets_match_golden() {
    let pools = vec![phase0_baseline_pool()];
    let mounted = vec!["pool-phase0".to_string()];
    let plugins = crate::plugins::ingress::create_builtin_ingress_plugins();
    for id in ["claude_code", "minimax_code"] {
        let plugin = plugins.get(id).unwrap_or_else(|| panic!("missing {id}"));
        let options = plugin.default_options();
        let (before, after) = plugin.build_snippets(
            &mounted,
            Some("pool-phase0/deepseek-v4-pro"),
            &pools,
            "127.0.0.1",
            18425,
            &options,
            false,
        );
        let rendered = format!("=== BEFORE ===\n{before}\n=== AFTER ===\n{after}\n")
            .replace(
                &crate::agent_wiring::agent_token_for_id(id),
                "qwitch-bind-phase0-FIXED",
            )
            .replace("\r\n", "\n");

        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/agent_wiring")
            .join(format!("{id}.txt"));
        if std::env::var_os("PHASE0_UPDATE_GOLDEN").is_some() {
            std::fs::create_dir_all(path.parent().expect("fixture dir"))
                .expect("create fixture dir");
            std::fs::write(&path, &rendered).expect("write fixture");
            continue;
        }
        let expected = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取基线 {} 失败: {e}", path.display()))
            .replace("\r\n", "\n");
        assert_eq!(
            rendered, expected,
            "Agent {id} 的挂载片段与 Phase 0 基线不一致"
        );
    }
}

#[test]
fn upsert_toml_key_line_handles_extra_spaces_and_multiline_arrays() {
    let raw = "arr = [\n  \"[not_a_section]\",\n]\nmodel  = \"old-model\"\n\n[mcp_servers.x]\nurl = \"http://127.0.0.1:1234\"\n";
    let updated = upsert_toml_key_line(raw, "model", "model = \"new-model\"");
    assert_eq!(updated.matches("model =").count(), 1);
    assert!(updated.contains("model = \"new-model\""));
    assert!(!updated.contains("old-model"));
}

#[test]
fn unbind_and_restore_agent_with_empty_stashes_removes_qwitch_config() {
    let dir = std::env::temp_dir().join(format!(
        "qwitch-unbind-empty-stash-{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let db = crate::storage::QwitchDatabase::open(&dir.join("test.db")).expect("db");
    let key = [7u8; 32];

    let opencode_path = dir.join("opencode/opencode.json");
    std::fs::create_dir_all(opencode_path.parent().unwrap()).expect("mkdir opencode");
    std::fs::write(
        &opencode_path,
        r#"{
  "provider": {
    "qwitch": {
      "name": "Qwitch",
      "models": { "workbuddy/m1": { "name": "m1" } }
    },
    "other": { "name": "Other" }
  },
  "model": "qwitch/workbuddy/m1"
}"#,
    )
    .expect("seed opencode config");

    let binding = unbind_and_restore_agent(
        &db,
        &key,
        TargetAgentId::Opencode,
        &[],
        "127.0.0.1",
        18425,
        false,
        Some(&dir),
    )
    .expect("unbind with empty stashes");
    assert_eq!(binding.status, AgentBindingStatus::Unbound);

    let after = std::fs::read_to_string(&opencode_path).expect("read after");
    assert!(
        !after.contains("\"qwitch\""),
        "qwitch block should be removed: {after}"
    );
    assert!(
        after.contains("\"other\""),
        "other provider should remain: {after}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 空方案不是「配置漂移」。
///
/// 方案里一个可用模型都没有时，后端会主动还原 Agent 原始配置、但保留绑定关系，
/// 等方案重新启用模型后自动接回。此时若仍按 mounted 非空去跑 check_drift，
/// 配置里必然没有 qwitch → 必然判定为漂移，用户看到红标点「修复漂移」也永远修不掉
/// （修复只会写入空模型列表，verify 失败再回滚）。本用例锁定这个判据：
/// 空方案 → `PausedEmptyPlan` 且不带 driftReason；有模型 → 仍按漂移逻辑走。
#[test]
fn empty_plan_binding_is_paused_not_drifted() {
    let dir = std::env::temp_dir().join(format!("qwitch-plan-empty-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let stored = crate::storage::pools::StoredAgentBinding {
        agent_id: crate::domain::AgentId::from(TargetAgentId::Zcode),
        mounted_pool_ids: vec!["pool-phase0".to_string()],
        default_model_key: None,
        options: crate::domain::AgentBindingOptions::default(),
        status: AgentBindingStatus::Bound,
        last_hit_at: None,
    };

    // 1) 有模型：磁盘上没有写过的配置 → 仍是漂移（保持原有语义）
    let healthy = phase0_baseline_pool();
    let dto = build_agent_binding_dto(
        TargetAgentId::Zcode,
        &stored,
        std::slice::from_ref(&healthy),
        "127.0.0.1",
        5317,
        false,
        Some(dir.as_path()),
        Some(""),
    );
    assert_eq!(dto.status, AgentBindingStatus::Drifted);
    assert!(dto.drift_reason.is_some());

    // 2) 方案被清空（0 个启用模型）→ 暂停接线，不再报漂移
    let mut empty = phase0_baseline_pool();
    empty.model_policies.clear();
    for member in &mut empty.members {
        member.supported_models.clear();
    }
    let dto = build_agent_binding_dto(
        TargetAgentId::Zcode,
        &stored,
        std::slice::from_ref(&empty),
        "127.0.0.1",
        5317,
        false,
        Some(dir.as_path()),
        Some(""),
    );
    assert_eq!(
        dto.status,
        AgentBindingStatus::PausedEmptyPlan,
        "空方案应判定为暂停接线，而不是配置漂移"
    );
    assert!(
        dto.drift_reason.is_none(),
        "空方案不应带 driftReason，否则 UI 会继续展示「修复漂移」"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn verify_no_symlink_components_rejects_symlinked_parent_dir() {
    let base = std::env::temp_dir().join(format!("qwitch-sym-anc-{}", uuid::Uuid::new_v4()));
    let real_dir = base.join("real");
    let link_dir = base.join("linked");
    std::fs::create_dir_all(&real_dir).unwrap();
    std::fs::write(real_dir.join("cfg.json"), b"{}").unwrap();
    std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();

    assert!(verify_no_symlink_components(Some(&base), &real_dir.join("cfg.json")).is_ok());
    let err = verify_no_symlink_components(Some(&base), &link_dir.join("cfg.json"))
        .expect_err("symlinked parent directory must be rejected");
    assert!(
        err.starts_with("ERR_WIRING_SYMLINK_FORBIDDEN|"),
        "unexpected error: {err}"
    );

    let _ = std::fs::remove_dir_all(&base);
}
