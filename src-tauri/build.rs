fn main() {
    // 为应用自定义 IPC 命令声明 ACL 清单。
    //
    // 一旦这里声明了 `app_manifest`，Tauri 会对**所有**自定义命令强制校验
    // capability（见 tauri `webview/mod.rs` 中 `has_app_acl_manifest` 分支），
    // 未在 capabilities 中授权的命令会被直接拒绝。因此：
    //   * 本列表必须与 `lib.rs` 的 `generate_handler!` 完全一致；
    //   * `capabilities/default.json` 必须显式允许这些命令。
    //
    // 新增命令时三处需同步：`lib.rs` 注册、本列表、`capabilities/default.json`。
    const APP_COMMANDS: &[&str] = &[
        "show_main_window",
        "quit_app",
        "get_app_settings",
        "save_app_settings",
        "list_adapters",
        "list_external_adapters",
        "request_plugin_trust",
        "request_client_path_trust",
        "list_plugins_cmd",
        "toggle_plugin_cmd",
        "add_plugin_cmd",
        "remove_plugin_cmd",
        "purge_removed_plugin_data_cmd",
        "set_plugin_order_cmd",
        "reset_plugin_order_cmd",
        "set_plugin_permissions_cmd",
        "install_external_plugin_cmd",
        "remove_external_plugin_cmd",
        "detect_client_status",
        "detect_client_status_batch",
        "reconcile_active_accounts",
        "list_accounts",
        "get_account_summary",
        "import_local_account",
        "preview_local_account",
        "launch_tool_profile",
        "launch_tool_client",
        "inspect_profile_dir",
        "pick_folder",
        "pick_file",
        "add_account_by_token",
        "start_webview_oauth",
        "refresh_account_quota",
        "capture_local_session",
        "refresh_quota_batch",
        "switch_desktop_account",
        "delete_account",
        "update_account_status",
        "rename_account",
        "claim_daily_batch",
        "get_action_logs",
        "get_action_log_stats",
        "archive_action_logs",
        "unarchive_action_logs",
        "delete_action_logs",
        "export_action_logs",
        "get_pool_workspace_state",
        "detect_agent_running_cmd",
        "apply_account_preset_models_cmd",
        "apply_tool_preset_models_cmd",
        "refresh_upstream_models_cmd",
        "ensure_upstream_models_cmd",
        "toggle_gateway_server",
        "update_gateway_port_cmd",
        "check_gateway_port_available_cmd",
        "toggle_proxy_simulation_cmd",
        "create_routing_plan_cmd",
        "update_account_pool",
        "delete_account_pool",
        "update_agent_mounted_pools_cmd",
        "bind_agent_to_plan_cmd",
        "set_agent_default_model_cmd",
        "unbind_agent_cmd",
        "clear_agent_wiring_cmd",
        "clear_all_agent_wiring_cmd",
        "repair_agent_drift_cmd",
        "restart_agent_client_cmd",
        "toggle_agent_option_cmd",
        "detect_agent_environment_cmd",
        "run_pool_simulation_cmd",
        "set_agent_tool_models_cmd",
        "set_plan_tool_models_cmd",
        "clear_plan_config_cmd",
        "update_plan_tool_schedule_cmd",
        "list_api_providers_cmd",
        "save_api_provider_cmd",
        "delete_api_provider_cmd",
        "toggle_api_provider_cmd",
        "test_api_provider_cmd",
        "add_api_provider_key_cmd",
        "update_api_provider_key_cmd",
        "save_api_provider_models_cmd",
        "check_app_update",
        "download_and_install_update",
        "open_update_url",
        "pick_backup_save_path",
        "export_encrypted_backup",
        "preview_encrypted_backup",
        "apply_encrypted_backup",
        "get_migration_freeze_status",
        "resume_after_migration_freeze",
        "get_gateway_usage_overview_cmd",
        "get_api_model_pricing_cmd",
        "save_api_model_pricing_cmd",
        "delete_api_model_pricing_cmd",
        "purge_gateway_usage_cmd",
        "export_gateway_usage_csv_cmd",
        "cockpit_get_snapshot",
        "cockpit_quick_switch",
        "cockpit_clear_override",
        "cockpit_pause_agent",
        "cockpit_resume_agent",
        "cockpit_dismiss_alert",
        "cockpit_select_plan",
        "capsule_set_mode",
        "capsule_hide",
        "capsule_toggle_visible",
        "capsule_set_exclude_capture",
        "capsule_open_main_target",
        "capsule_toggle_gateway",
        "capsule_set_pinned",
    ];

    // 「已签名发布构建」标志：签名版的钥匙串 ACL 绑定签名身份，覆盖升级不会失效，
    // 因此不再需要把主密钥明文镜像落盘（见 platform/mod.rs 的 keep_backup_copy）。
    // 未设置时按未签名处理，行为与现状完全一致。
    println!("cargo:rerun-if-env-changed=QWITCH_SIGNED");
    let signed = std::env::var("QWITCH_SIGNED")
        .map(|v| {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true")
        })
        .unwrap_or(false);
    println!(
        "cargo:rustc-env=QWITCH_SIGNED={}",
        if signed { "1" } else { "0" }
    );

    let attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(APP_COMMANDS));

    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
