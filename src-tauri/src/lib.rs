pub mod adapter;
pub mod agent_wiring;
pub mod capsule;
pub mod commands;
pub mod domain;
pub mod gateway;
pub mod i18n;
pub mod platform;
pub mod plugins;
pub mod providers;
pub mod runtime_log;
pub mod scheduler;
pub mod storage;
pub mod update;

#[cfg(test)]
mod probe_support;

#[cfg(test)]
#[path = "protocol_fixtures_tests.rs"]
mod protocol_fixtures;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tauri::{
    menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, PhysicalPosition, Position, WindowEvent,
};

use adapter::create_all_adapters;
use commands::AppState;
use gateway::GatewayRuntime;
use platform::{NativePlatformHost, PlatformHost};
use scheduler::AntiRiskScheduler;
use storage::QwitchDatabase;

/// 启动期迁移判断：持久化的 `app.settings` JSON 是否缺少网关端口字段。
///
/// `AppSettingsDto` 使用 `#[serde(rename_all = "camelCase")]`，实际落盘键是
/// `gatewayPort`；历史实现检查 `"gateway_port"` 导致条件恒真，每次启动都重写
/// 所有 Agent 配置。这里按 JSON 结构检查字段是否存在。
fn settings_missing_gateway_port(json: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .and_then(|value| {
            value
                .as_object()
                .map(|obj| !obj.contains_key("gatewayPort"))
        })
        .unwrap_or(false)
}

/// `tauri dev` 运行的是裸可执行文件，没有 .app bundle 图标，
/// 运行时把 Qwitch 官方图标写入 NSApplication，避免程序坞显示通用 exec 图标。
/// 仅限 debug 构建生效：Release `.app` 包已内嵌全出血 `icon.icns`，不能在运行时用旧圆角 `icon.png` 覆盖。
#[cfg(all(target_os = "macos", debug_assertions))]
fn apply_macos_app_icon() {
    use objc2::AllocAnyThread;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(include_bytes!("../icons/icon.png"));
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        return;
    };
    unsafe {
        NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image));
    }
}

/// 按语言偏好构建托盘菜单，同时返回 tooltip 文案。
fn build_tray_menu(
    app: &tauri::AppHandle,
    locale_pref: &str,
) -> tauri::Result<(Menu<tauri::Wry>, &'static str)> {
    let strings = i18n::tray_strings(i18n::resolve_locale(locale_pref));
    let show_main = MenuItem::with_id(app, "show_main", strings.show_main, true, None::<&str>)?;
    let open_agents =
        MenuItem::with_id(app, "open_agents", strings.open_agents, true, None::<&str>)?;
    // 胶囊功能未启用时不展示该项，避免在设置页仍为关闭时被托盘直接拉起且状态不一致。
    let capsule_enabled = app
        .try_state::<AppState>()
        .map(|state| commands::load_app_settings(&state.db).capsule_enabled)
        .unwrap_or(false);
    let toggle_capsule = if capsule_enabled {
        Some(MenuItem::with_id(
            app,
            "toggle_capsule",
            strings.toggle_capsule,
            true,
            None::<&str>,
        )?)
    } else {
        None
    };
    let toggle_gateway = MenuItem::with_id(
        app,
        "toggle_gateway",
        strings.toggle_gateway,
        true,
        None::<&str>,
    )?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", strings.quit, true, None::<&str>)?;
    let mut items: Vec<&dyn IsMenuItem<tauri::Wry>> = vec![&show_main, &open_agents];
    if let Some(item) = toggle_capsule.as_ref() {
        items.push(item);
    }
    items.push(&toggle_gateway);
    items.push(&sep);
    items.push(&quit);
    let menu = Menu::with_items(app, &items)?;
    Ok((menu, strings.tooltip))
}

/// 语言切换后重建托盘菜单与 tooltip。
///
/// macOS 的 AppKit 菜单只能在主线程操作，因此统一调度到主线程，
/// 调用方可以安全地从 `spawn_blocking` 任务里触发。
pub fn refresh_tray_locale(app: &tauri::AppHandle, locale_pref: &str) {
    let app = app.clone();
    let locale_pref = locale_pref.to_string();
    let _ = app.clone().run_on_main_thread(move || {
        let Ok((menu, tooltip)) = build_tray_menu(&app, &locale_pref) else {
            return;
        };
        if let Some(tray) = app.tray_by_id("qwitch-tray") {
            let _ = tray.set_menu(Some(menu));
            let _ = tray.set_tooltip(Some(tooltip));
        }
    });
}

fn open_panic_log(dir: &std::path::Path) -> std::io::Result<std::fs::File> {
    const MAX_PANIC_LOG_BYTES: u64 = 1024 * 1024;
    let path = dir.join("panic.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() >= MAX_PANIC_LOG_BYTES) {
        let backup = dir.join("panic.log.1");
        let _ = std::fs::rename(&path, &backup);
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

/// 安装全局 panic 钩子：写入数据目录下的 `panic.log` 并保留默认 stderr 输出。
///
/// 后台任务（spawn / 线程）panic 时此前只在开发者控制台可见，打包版用户
/// 反馈「功能突然不工作了」时无任何可查证据；落盘后可直接让用户提供日志。
fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        let payload = crate::gateway::redact_secrets(&payload).replace(['\r', '\n'], " ");
        let line = format!(
            "[{}] panic thread={} at {}: {}\n",
            chrono::Utc::now().to_rfc3339(),
            thread_name,
            location,
            payload
        );
        eprintln!("[Qwitch] {line}");
        let dir = NativePlatformHost
            .qwitch_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir());
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut file) = open_panic_log(&dir) {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
        }
        default_hook(info);
    }));
}

struct TauriCockpitSink {
    app: tauri::AppHandle,
    db: Arc<QwitchDatabase>,
    master_key: [u8; 32],
    scheduler: Arc<AntiRiskScheduler>,
    backup_rwlock: Arc<tokio::sync::RwLock<()>>,
    emit_pending: Arc<AtomicBool>,
}

impl gateway::cockpit::CockpitEventSink for TauriCockpitSink {
    fn schedule_snapshot_emit(&self) {
        if self
            .emit_pending
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let app = self.app.clone();
        let pending = Arc::clone(&self.emit_pending);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            pending.store(false, Ordering::SeqCst);
            let visible = app
                .get_webview_window("capsule")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false)
                || app
                    .get_webview_window("capsule-drawer")
                    .and_then(|w| w.is_visible().ok())
                    .unwrap_or(false)
                || app
                    .get_webview_window("main")
                    .and_then(|w| w.is_visible().ok())
                    .unwrap_or(false);
            if !visible {
                return;
            }
            let Some(state) = app.try_state::<AppState>() else {
                return;
            };
            let gateway = Arc::clone(&state.gateway);
            if let Ok(Ok(snap)) =
                tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot()).await
            {
                let _ = app.emit("cockpit://snapshot", &snap);
            }
        });
    }

    fn emit_alert(&self, alert: &gateway::cockpit::CockpitAlertDto) {
        let _ = self.app.emit("cockpit://alert", alert);
    }

    fn send_os_notification(&self, title: &str, body: &str) {
        platform::send_os_notification(title, body);
    }

    fn has_visible_consumer(&self) -> bool {
        self.app
            .get_webview_window("capsule")
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false)
            || self
                .app
                .get_webview_window("capsule-drawer")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false)
            || self
                .app
                .get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false)
    }

    fn db(&self) -> Option<Arc<QwitchDatabase>> {
        Some(Arc::clone(&self.db))
    }

    fn master_key(&self) -> Option<[u8; 32]> {
        Some(self.master_key)
    }

    fn scheduler(&self) -> Option<Arc<AntiRiskScheduler>> {
        Some(Arc::clone(&self.scheduler))
    }

    fn backup_rwlock(&self) -> Option<Arc<tokio::sync::RwLock<()>>> {
        Some(Arc::clone(&self.backup_rwlock))
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    install_panic_hook();
    let pending_migration_warning = Arc::new(std::sync::Mutex::new(
        Option::<Vec<i18n::MigrationWarning>>::None,
    ));
    let pending_warning_setup = Arc::clone(&pending_migration_warning);

    let app_result = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if args.iter().any(|a| a == "--autostart") {
                return;
            }
            commands::present_main_window(app);
        }))
        .setup(move |app| {
            #[cfg(all(target_os = "macos", debug_assertions))]
            apply_macos_app_icon();

            let host: Arc<dyn PlatformHost> = Arc::new(NativePlatformHost);
            let data_dir = host
                .qwitch_data_dir()
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            runtime_log::init(&data_dir);
            // 先开库（SQLite 本身不加密），取得指纹/多条密文样本后再选主密钥，
            // 确保单条密文损坏或孤儿 key_id 场景下不会误判或误删正确密钥
            let db = Arc::new(
                QwitchDatabase::open(&data_dir.join("qwitch.db"))
                    .map_err(|e| std::io::Error::other(e.to_string()))?,
            );
            let sample_blobs = db
                .credential_sample_blobs(5)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            let expectation = platform::KeyExpectation {
                fingerprint: std::fs::read_to_string(data_dir.join("key_id"))
                    .ok()
                    .and_then(|s| QwitchDatabase::parse_key_fingerprint(&s)),
                has_encrypted_data: !sample_blobs.is_empty(),
                sample_blobs,
            };
            let master_key = host
                .get_or_create_master_key(&expectation)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            db.verify_or_init_key_fingerprint(&data_dir, &master_key)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
            // 每装机网关绑定令牌后缀：以主密钥派生，随重启稳定、不可由公开信息猜测。
            {
                let suffix = crate::storage::crypto::compute_uid_hash_hmac(
                    &master_key,
                    "gateway-bind",
                    "v1",
                );
                crate::agent_wiring::init_gateway_token_suffix(
                    suffix.chars().take(16).collect::<String>(),
                );
            }
            // 安全迁移：失败不再静默吞掉。
            //
            // 这三项迁移对应「凭据指纹加盐」「密文 AAD 绑定」「历史 PII 脱敏」三条
            // 安全升级。此前失败仅 eprintln 后照常启动，用户完全无感知，安全升级
            // 静默未生效。现在收集失败项，启动完成后以原生弹窗明确告知（不阻断
            // 启动，避免把可用性问题放大为不可用），并在日志中留下可追溯记录。
            let mut migration_warnings: Vec<i18n::MigrationWarning> = Vec::new();
            if let Err(e) = db.migrate_uid_hash(&master_key) {
                runtime_log::error("startup", &format!("uid_hash migration failed: {e}"));
                migration_warnings.push(i18n::MigrationWarning::CredentialSaltUpgrade(e.to_string()));
            }
            if let Err(e) = db.migrate_credential_aad(&master_key) {
                runtime_log::error("startup", &format!("credential AAD migration failed: {e}"));
                migration_warnings.push(i18n::MigrationWarning::CredentialAadUpgrade(e.to_string()));
            }
            // 已升级但仍有行停留在旧格式（AAD 可被绕过）时同样告警
            let legacy_aad_ids = db.legacy_aad_account_ids();
            if !legacy_aad_ids.is_empty() {
                runtime_log::warn(
                    "startup",
                    &format!("{} account(s) remain on legacy non-AAD format", legacy_aad_ids.len()),
                );
                migration_warnings.push(i18n::MigrationWarning::LegacyAadRows(
                    legacy_aad_ids.len(),
                ));
            }
            if let Err(e) = db.migrate_legacy_pii(&master_key) {
                runtime_log::error("startup", &format!("legacy PII migration failed: {e}"));
                migration_warnings.push(i18n::MigrationWarning::LegacyPiiRedaction(e.to_string()));
            }
            let _ = db.backfill_account_names(&master_key);
            if let Err(e) = db.backfill_codearts_modes(&master_key) {
                runtime_log::error("startup", &format!("codearts mode backfill failed: {e}"));
            }
            if let Ok(migrated) = db.migrate_legacy_custom_api_key(&master_key) {
                if migrated > 0 {
                    eprintln!("Qwitch 已平滑迁移 {migrated} 个历史标准 API Key 至自定义 API 厂商");
                }
            }
            // 启动时将历史 Agent 专属池幂等迁移为多方案制度，并确保内置默认方案存在。
            if let Err(e) = db.migrate_dedicated_pools_to_plans(&master_key) {
                eprintln!("Qwitch 方案制度迁移失败: {e}");
            }
            // 启动预热：将 SQLite 中的实测/人工模型清单注册进进程内路由元信息表，
            // 确保开机自启或托盘直启网关时 Trae @max 等上下文窗口与 upstream_model_name 立即可用。
            if let Err(e) = db.hydrate_live_model_registries() {
                eprintln!("Qwitch 模型路由元信息预热失败: {e}");
            }
            let mut startup_settings = commands::load_app_settings(&db);
            // v0.12.0 升级兼容：旧版只记录 trusted_client_paths 而无内容指纹，
            // 启动时按当前磁盘文件补录一次，避免用户已确认过的自定义路径立即失效。
            let _ = commands::backfill_legacy_trusted_client_path_hashes(
                &db,
                &mut startup_settings,
            );
            platform::sync_custom_client_paths(&startup_settings.custom_client_paths);
            platform::sync_trusted_client_paths(&startup_settings.trusted_client_paths);
            platform::sync_trusted_client_path_hashes(&startup_settings.trusted_client_path_hashes);
            let _ = db.apply_log_retention(
                startup_settings.log_archive_after_days,
                startup_settings.log_max_active_count,
            );
            if startup_settings.launch_at_login {
                if let Err(e) = host.sync_launch_at_login_on_startup(true) {
                    eprintln!("Qwitch 启动同步开机自启配置失败: {e}");
                }
            }
            // 启动期扫描外部插件目录：被跳过的目录（schema 不兼容 / 清单校验失败）
            // 与清单含未识别字段的插件都必须走告警通道提示用户，而不是只在 stderr 里留下一行。
            let external_plugin_scan = plugins::scan_external_plugins_v2_with_skips(&data_dir);
            let scanned_external_plugins = external_plugin_scan.plugins;
            if !external_plugin_scan.skipped.is_empty() {
                let list: Vec<String> = external_plugin_scan
                    .skipped
                    .iter()
                    .map(|s| format!("{}: {}", s.dir_name, s.reason))
                    .collect();
                runtime_log::warn(
                    "startup",
                    &format!("{} external plugin dir(s) skipped", list.len()),
                );
                migration_warnings.push(i18n::MigrationWarning::ExternalPluginsSkipped(list));
            }
            if !external_plugin_scan.unknown_fields.is_empty() {
                let list: Vec<String> = external_plugin_scan
                    .unknown_fields
                    .iter()
                    .map(|w| format!("{}: {}", w.plugin_id, w.fields.join(", ")))
                    .collect();
                runtime_log::warn(
                    "startup",
                    &format!(
                        "{} external plugin manifest(s) contain unknown fields",
                        list.len()
                    ),
                );
                migration_warnings
                    .push(i18n::MigrationWarning::ExternalPluginsUnknownFields(list));
            }
            let adapters = Arc::new(create_all_adapters(
                &data_dir,
                &startup_settings.trusted_adapters,
                &startup_settings.trusted_adapter_hashes,
                Arc::clone(&host),
            ));
            let mut plugin_registry = plugins::PluginRegistry::new_with_builtins();
            let stored_states = db.list_plugin_states().unwrap_or_default();
            let mut registered_external_ids: std::collections::HashSet<String> =
                std::collections::HashSet::new();
            let mut tampered_external_warnings: Vec<String> = Vec::new();
            for (dir, manifest, actual_hash) in scanned_external_plugins {
                let stored_ext = stored_states
                    .iter()
                    .find(|s| s.plugin_id == manifest.id && s.source == "external");
                let Some(st) = stored_ext else {
                    continue;
                };
                let hash_matches = st
                    .pinned_hash
                    .as_deref()
                    .is_some_and(|h| h.eq_ignore_ascii_case(&actual_hash));
                if !hash_matches {
                    runtime_log::warn(
                        "startup",
                        &format!(
                            "external plugin {} hash mismatch; skipping registration",
                            manifest.id
                        ),
                    );
                    tampered_external_warnings
                        .push(format!("{}: ERR_PLUGIN_HASH_MISMATCH", manifest.id));
                    continue;
                }
                let components =
                    commands::build_external_egress_components(&manifest, &dir, &actual_hash);
                let transport = components.transport;
                let discoverer = components.discoverer;
                let tool_adapter = components.tool_adapter;
                let ingress = commands::build_external_ingress_plugin(&manifest)
                    .ok()
                    .flatten();
                let plugin_id = manifest.id.clone();
                if plugin_registry
                    .register_external(manifest, actual_hash, dir, st.enabled)
                    .is_ok()
                {
                    registered_external_ids.insert(plugin_id.clone());
                    if let Some(tr) = transport {
                        plugin_registry.register_egress_transport(tr);
                    }
                    if let Some(plugin) = ingress {
                        plugin_registry.register_ingress_plugin(plugin);
                    }
                    if let Some(discoverer) = discoverer {
                        plugin_registry.register_model_discoverer(&plugin_id, discoverer);
                    }
                    if let Some(adapter) = tool_adapter {
                        plugin_registry.register_tool_adapter(&plugin_id, adapter);
                    }
                }
            }
            if !tampered_external_warnings.is_empty() {
                migration_warnings.push(i18n::MigrationWarning::ExternalPluginsSkipped(
                    tampered_external_warnings,
                ));
            }
            // 安全迁移或外部插件哈希校验失败时暂存告警，等 RunEvent::Ready 后在主线程弹窗。
            if !migration_warnings.is_empty() {
                if let Ok(mut guard) = pending_warning_setup.lock() {
                    *guard = Some(migration_warnings);
                }
            }
            // 仅把「内置记录」或「已通过哈希校验并成功注册的外部插件」状态写入内存注册表，
            // 避免哈希篡改/缺失的外部覆盖把自身 enabled 状态误套给底层内置记录。
            let applicable_states: Vec<_> = stored_states
                .iter()
                .filter(|s| {
                    s.source != "external" || registered_external_ids.contains(&s.plugin_id)
                })
                .cloned()
                .collect();
            plugin_registry.apply_stored_states(&applicable_states);
            if let Ok(api_providers) = db.list_api_providers() {
                plugin_registry.sync_api_providers(&api_providers);
            }
            // T1.3 / T1.4：把启动期构建的适配器注册进统一注册表。
            // - 内置与已有 v2 记录的插件：直接补挂 adapter；
            // - 仅存在于 <data_dir>/adapters/ 的 v1 外部适配器：生成 adapter-only shim，
            //   并在首次迁移时写入 migrated_from_v1 标记（旧目录保持只读，不删除）。
            for (id, adapter) in adapters.iter() {
                if adapter.manifest().is_builtin {
                    // 内置 adapter 只在内置记录或外部记录尚无 adapter 时补挂；
                    // 外部 v2 插件自带 adapter 时不得被覆盖，否则重启后会失去
                    // 外部账号能力并绕过 is_builtin 权限闸门。
                    plugin_registry.register_startup_builtin_adapter(id, Arc::clone(adapter));
                    continue;
                }
                if plugin_registry.get(id).is_some() {
                    // v2 外部插件记录已经拥有该 ID，v1 adapter 只能用于
                    // “仅存在于 adapters/ 的插件”，不能覆盖 v2 实现。
                    continue;
                }
                let previous = stored_states.iter().find(|state| state.plugin_id == *id);
                let enabled = previous.map(|state| state.enabled).unwrap_or(true);
                let already_migrated = previous.is_some_and(|state| state.migrated_from_v1);
                let pinned_hash = startup_settings.trusted_adapter_hashes.get(id).cloned();
                let inserted = plugin_registry.register_external_adapter_shim(
                    Arc::clone(adapter),
                    enabled,
                    pinned_hash.clone(),
                );
                if inserted && !already_migrated {
                    let now = chrono::Utc::now().to_rfc3339();
                    let _ = db.upsert_plugin_state(&crate::storage::plugins::StoredPluginState {
                        plugin_id: id.clone(),
                        kind: "egress".into(),
                        source: "external".into(),
                        enabled,
                        added: true,
                        pinned_hash,
                        overrides_builtin: false,
                        migrated_from_v1: true,
                        permissions: Vec::new(),
                        installed_at: now.clone(),
                        updated_at: now,
                    });
                }
            }
            plugins::sync_global_registry_snapshot(&plugin_registry);
            let plugins = Arc::new(std::sync::RwLock::new(plugin_registry));
            let gateway_runtime = GatewayRuntime::new();
            let effective_gateway_port = startup_settings.gateway_port.max(1024);
            let _ = gateway_runtime.set_port(effective_gateway_port);

            // 升级迁移：旧版本设置里没有 gateway_port（当时默认 18425）。
            // 新默认 8187，需把已挂载 Agent 的配置一并重写到新端口，避免升级后全线漂移。
            let legacy_settings_without_port = db
                .get_setting(commands::SETTINGS_KEY)
                .ok()
                .flatten()
                .is_some_and(|json| settings_missing_gateway_port(&json));
            if legacy_settings_without_port {
                // wiring 重写与「标记迁移完成」必须同成败：任一环节失败都不能写回
                // settings，否则下次启动因 settings 已含 gatewayPort 不再重试，
                // Agent 配里永远留着旧端口 18425。
                let pools = db.list_pools(&master_key, &gateway_runtime.cooldown_snapshot());
                let bindings = db.get_stored_agent_bindings();
                let migrated = match (pools, bindings) {
                    (Ok(pools), Ok(list)) => {
                        let global_proxy = gateway_runtime.runtime_state().global_proxy_detected;
                        let mut all_ok = true;
                        for b in list {
                            if b.mounted_pool_ids.is_empty() {
                                continue;
                            }
                            if let Err(err) = crate::agent_wiring::apply_agent_wiring_for(
                                &db,
                                &master_key,
                                &b.agent_id,
                                &b.mounted_pool_ids,
                                b.default_model_key.as_deref(),
                                &b.options,
                                &pools,
                                "127.0.0.1",
                                effective_gateway_port,
                                global_proxy,
                                None,
                            ) {
                                eprintln!(
                                    "[migrate] legacy port rewrite failed for agent {}: {err}",
                                    b.agent_id
                                );
                                // 任一 agent 重写失败都标记为未迁移，下次启动整体
                                // 重试；wiring 写入是幂等重写，重复执行无副作用。
                                all_ok = false;
                                break;
                            }
                        }
                        all_ok
                    }
                    (Err(err), _) | (_, Err(err)) => {
                        eprintln!("[migrate] legacy port migration skipped: {err}");
                        false
                    }
                };
                if migrated {
                    if let Ok(json) = serde_json::to_string(&startup_settings) {
                        let _ = db.set_setting(commands::SETTINGS_KEY, &json);
                    }
                }
            }

            let gateway = Arc::new(gateway_runtime);
            let backup_rwlock = Arc::new(tokio::sync::RwLock::new(()));
            gateway.set_backup_rwlock(Arc::clone(&backup_rwlock));
            let scheduler = Arc::new(AntiRiskScheduler::new());
            // 批量签到/查额的凭据刷新与网关 401 刷新、保活循环共用按账号单飞锁，
            // 防止轮换型 refreshToken 被并发双消费（scheduler/mod.rs refresh_gate）。
            scheduler.set_refresh_gate(gateway.clone());
            // 挂载驾驶舱事件/通知回调（200ms 防抖在 TauriCockpitSink 内执行）。
            gateway.set_cockpit_sink(Arc::new(TauriCockpitSink {
                app: app.handle().clone(),
                db: Arc::clone(&db),
                master_key,
                scheduler: Arc::clone(&scheduler),
                backup_rwlock: Arc::clone(&backup_rwlock),
                emit_pending: Arc::new(AtomicBool::new(false)),
            }));
            let _ = db.prune_quota_alert_dedup(30);
            let initial_settings = commands::load_app_settings(&db);
            gateway.set_passive_refresh_enabled(
                initial_settings.quota_alert_enabled || initial_settings.capsule_enabled,
            );
            let initial_close_to_tray = initial_settings.close_to_tray;
            let initial_capsule_exclude_capture = initial_settings.capsule_exclude_from_capture;
            let initial_capsule_pinned = initial_settings.capsule_pinned;
            let state = AppState {
                db,
                master_key,
                host,
                builtin_adapters: Arc::clone(&adapters),
                plugins,
                scheduler,
                gateway,
                oauth_flow_seq: Arc::new(AtomicU64::new(0)),
                consumed_oauth_nonces: Arc::new(std::sync::Mutex::new(
                    std::collections::HashSet::new(),
                )),
                switching_in_progress: Arc::new(AtomicBool::new(false)),
                backup_rwlock,
                close_to_tray_cached: Arc::new(AtomicBool::new(initial_close_to_tray)),
                last_reconcile_ms: Arc::new(AtomicU64::new(0)),
                tray_blur_suppress_until_ms: Arc::new(AtomicU64::new(0)),
                capsule_mode: Arc::new(std::sync::atomic::AtomicU8::new(
                    capsule::MODE_DOCKED_RIGHT,
                )),
                capsule_dock_side: Arc::new(std::sync::atomic::AtomicU8::new(
                    capsule::DOCK_SIDE_RIGHT,
                )),
                capsule_blur_suppress_until_ms: Arc::new(AtomicU64::new(0)),
                capsule_pos_save_gen: Arc::new(AtomicU64::new(0)),
                capsule_close_gen: Arc::new(AtomicU64::new(0)),
                capsule_exclude_capture: Arc::new(AtomicBool::new(initial_capsule_exclude_capture)),
                capsule_pinned: Arc::new(AtomicBool::new(initial_capsule_pinned)),
                plugin_trust_tickets: Arc::new(std::sync::Mutex::new(
                    std::collections::HashMap::new(),
                )),
                client_path_trust_tickets: Arc::new(std::sync::Mutex::new(
                    std::collections::HashMap::new(),
                )),
            };
            app.manage(state);

            // 主窗口与托盘窗口延迟到 AppState 托管之后再创建。
            // Tauri 默认会在 setup 回调之前就按 tauri.conf.json 创建窗口并开始加载前端，
            // 前端首帧随即 invoke `get_pool_workspace_state` 等命令；而本函数在
            // `app.manage(state)` 之前还有建库、安全迁移、适配器与插件扫描等耗时步骤，
            // 新机首次启动 / 升级后冷启动时命令会先到一步，报
            // "state not managed for field `state`"。
            // `create: false` 让这些窗口由托管完成后的这里按原配置创建，保证前端
            // 开始加载时后端状态已就绪。
            for window_config in app.config().app.windows.iter().filter(|w| !w.create) {
                tauri::WebviewWindowBuilder::from_config(app.handle(), window_config)?.build()?;
            }

            #[cfg(target_os = "windows")]
            if let Some(main_win) = app.get_webview_window("main") {
                // Windows 启用无原生标题栏的一体化顶栏（前端内嵌最小化/最大化/关闭按钮与顶栏拖拽）
                let _ = main_win.set_decorations(false);
            }

            let launched_by_autostart = std::env::args().any(|a| a == "--autostart");
            if !startup_settings.start_minimized && !launched_by_autostart {
                commands::present_main_window(app.handle());
            } else {
                commands::set_macos_dock_visible(app.handle(), false);
            }

            if startup_settings.capsule_enabled {
                if let Err(err) = capsule::ensure_capsule_open(app.handle(), &startup_settings) {
                    runtime_log::warn("capsule", &format!("startup open failed: {err}"));
                }
            }

            // WAL 周期治理：每 5 分钟一次 PASSIVE checkpoint（不阻塞读者）。
            // 与 PRAGMA wal_autocheckpoint 互补——自动 checkpoint 在长读事务下可能
            // 长期无法推进，定时兜底可防止 -wal 无限增长。
            {
                // db 已在 AppState 构造时被移动，这里从已管理的 state 取回
                let db_bg = match app.try_state::<AppState>() {
                    Some(st) => Arc::clone(&st.db),
                    None => return Err("ERR_APP_STATE_NOT_READY".into()),
                };
                tauri::async_runtime::spawn(async move {
                    let mut ticks: u64 = 0;
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
                        ticks = ticks.saturating_add(1);
                        let db_iter = Arc::clone(&db_bg);
                        let _ =
                            tokio::task::spawn_blocking(move || db_iter.checkpoint_wal_passive())
                                .await;
                        // 每 24 小时（288 * 300s）执行一次操作日志归档清理，防止常驻托盘无限膨胀
                        if ticks.is_multiple_of(288) {
                            let db_ret = Arc::clone(&db_bg);
                            let _ = tokio::task::spawn_blocking(move || {
                                let s = commands::load_app_settings(&db_ret);
                                let _ = db_ret.apply_log_retention(
                                    s.log_archive_after_days,
                                    s.log_max_active_count,
                                );
                                let _ = db_ret.prune_quota_alert_dedup(30);
                            })
                            .await;
                        }
                    }
                });
            }

            // 后台凭据保活循环（TokenKeepaliveWorker）：
            // 启动 45s 后开始，每 20 分钟巡检一次所有非停用/非风控且含在线凭据的账号：
            // 1) 本机活跃客户端优先尝试静默回吸客户端自刷新的最新凭据；
            // 2) 其余或无需回吸的账号调用 adapter.refresh_credential（OAuth 临期续期 + 豆包 Cookie 保活）；
            // 全程复用 GatewayRuntime::refresh_lock_for 单飞锁，防止与网关 401 刷新并发冲突。
            {
                let st = match app.try_state::<AppState>() {
                    Some(st) => st,
                    None => return Err("ERR_APP_STATE_NOT_READY".into()),
                };
                let db_ka = Arc::clone(&st.db);
                let master_key_ka = st.master_key;
                let host_ka = Arc::clone(&st.host);
                let gateway_ka = Arc::clone(&st.gateway);
                let switching_ka = Arc::clone(&st.switching_in_progress);
                let backup_rwlock_ka = Arc::clone(&st.backup_rwlock);
                let app_ka = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(45)).await;
                    let mut failed_until: std::collections::HashMap<String, std::time::Instant> =
                        std::collections::HashMap::new();
                    // 鉴权失效（refreshToken 已死）→ 6 小时长退避；网络/服务端瞬时
                    // 错误 → 10 分钟短退避（真机实测：华为云 STS 接口偶发网络抖动，
                    // 6 小时退避会让账号在瞬时故障后整整一天显示「凭据过期」）
                    let retry_backoff = std::time::Duration::from_secs(6 * 3600);
                    let retry_backoff_transient = std::time::Duration::from_secs(10 * 60);
                    loop {
                        let frozen = crate::storage::db_call(&db_ka, |db| {
                            Ok::<_, String>(commands::is_migration_frozen(db))
                        })
                        .await
                        .unwrap_or(false);
                        if !frozen {
                        if let Ok(accounts) = crate::storage::db_call(&db_ka, |db| db.list_accounts(None)).await {
                            // 对账清理：账号删除后其退避条目永久残留（慢性泄漏）。
                            // 每轮巡检开始时按当前账号列表修剪，只保留仍存在的账号。
                            let live_ids: std::collections::HashSet<&str> =
                                accounts.iter().map(|a| a.id.as_str()).collect();
                            failed_until
                                .retain(|id, _| live_ids.contains(id.as_str()));
                            let now_inst = std::time::Instant::now();
                            for acc in accounts {
                                if crate::storage::db_call(&db_ka, |db| {
                                    Ok::<_, String>(commands::is_migration_frozen(db))
                                })
                                .await
                                .unwrap_or(false)
                                {
                                    break;
                                }
                                if matches!(
                                    acc.status,
                                    domain::AccountStatus::Disabled
                                        | domain::AccountStatus::RiskPaused
                                ) || !acc.has_api_token
                                {
                                    continue;
                                }
                                if failed_until
                                    .get(&acc.id)
                                    .is_some_and(|until| now_inst < *until)
                                {
                                    continue;
                                }
                                if domain::is_api_provider_tool_id(&acc.tool_id) {
                                    continue;
                                }
                                // 每轮按账号从当前快照解析适配器：插件安装/卸载/覆盖后
                                // 保活循环必须立刻使用新实现，不能继续用启动期捕获的旧表。
                                // 必须过滤停用插件，否则已停用的外部插件仍会被保活拉起。
                                let Some(adapter) =
                                    crate::plugins::global_tool_adapter(&acc.tool_id)
                                else {
                                    continue;
                                };
                                let _backup_read_guard = backup_rwlock_ka.read().await;
                                let lock = gateway_ka.refresh_lock_for(&acc.id);
                                let _guard = lock.lock().await;
                                // 拿到 backup_rwlock.read() 与 refresh_lock 后再复查冻结态：
                                // 等待锁期间若导出/导入已置位冻结，不得继续消费一次性 refresh_token。
                                if crate::storage::db_call(&db_ka, |db| {
                                    Ok::<_, String>(commands::is_migration_frozen(db))
                                })
                                .await
                                .unwrap_or(false)
                                {
                                    drop(_guard);
                                    drop(_backup_read_guard);
                                    break;
                                }

                                if acc.is_active_on_client
                                    && !switching_ka.load(std::sync::atomic::Ordering::SeqCst)
                                    && adapter
                                        .manifest()
                                        .capabilities
                                        .auth_methods
                                        .contains(&domain::AuthMethod::LocalImport)
                                    && commands::sync_active_local_credential_if_fresher(
                                        &db_ka,
                                        &master_key_ka,
                                        &host_ka,
                                        &adapter,
                                        &acc.id,
                                    )
                                    .await
                                {
                                    failed_until.remove(&acc.id);
                                    // 回吸到客户端自刷新的新凭据，同样意味着账号已恢复可用
                                    if acc.status == domain::AccountStatus::Expired {
                                        let id_c = acc.id.clone();
                                        let _ = crate::storage::db_call(&db_ka, move |db| {
                                            db.update_account_status_if_not_disabled(
                                                &id_c,
                                                domain::AccountStatus::Active,
                                            )
                                        })
                                        .await;
                                    }
                                    let _ = app_ka.emit("qwitch://account-updated", &acc.id);
                                    let _ = app_ka.emit("qwitch://logs-updated", ());
                                    drop(_guard);
                                    drop(_backup_read_guard);
                                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                                    continue;
                                }

                                let acc_id_c = acc.id.clone();
                                let Ok((summary, cred)) =
                                    crate::storage::db_call(&db_ka, move |db| {
                                        db.get_account_credential(&master_key_ka, &acc_id_c)
                                    })
                                    .await
                                else {
                                    continue;
                                };
                                match adapter.refresh_credential(&cred).await {
                                    Ok(Some(updated)) => {
                                        failed_until.remove(&acc.id);
                                        // 刷新成功但落库失败时，内存用的是新令牌、库里还是旧的；
                                        // 若上游已轮换 refreshToken，下次刷新会直接失败（账号永久失效），
                                        // 所以失败必须留痕，不能静默丢弃。
                                        let acc_id_c = acc.id.clone();
                                        let updated_c = updated.clone();
                                        match crate::storage::db_call(&db_ka, move |db| {
                                            db.bind_account_credential(
                                                &master_key_ka,
                                                &acc_id_c,
                                                None,
                                                &updated_c,
                                            )
                                        })
                                        .await
                                        {
                                            Ok(_) => {
                                                let acc_id_l = acc.id.clone();
                                                let tid_l = summary.tool_id.clone();
                                                let lbl_l = summary.label.clone();
                                                let _ = crate::storage::db_call(&db_ka, move |db| {
                                                    db.append_action_log_keyed(
                                                        Some(&acc_id_l),
                                                        &tid_l,
                                                        "keepalive",
                                                        "success",
                                                        None,
                                                        &format!("ERR_BACKGROUND_RENEWED|{lbl_l}"),
                                                        Some("log.msg.keepalive.renewed"),
                                                        Some(&crate::storage::log_params(&[(
                                                            "label", &lbl_l,
                                                        )])),
                                                    )
                                                })
                                                .await;
                                                let _ = app_ka
                                                    .emit("qwitch://account-updated", &acc.id);
                                                let _ = app_ka.emit("qwitch://logs-updated", ());
                                                if summary.status
                                                    == domain::AccountStatus::Expired
                                                {
                                                    let acc_id_s = acc.id.clone();
                                                    let _ = crate::storage::db_call(&db_ka, move |db| {
                                                        db.update_account_status_if_not_disabled(
                                                            &acc_id_s,
                                                            domain::AccountStatus::Active,
                                                        )
                                                    })
                                                    .await;
                                                    let _ = app_ka
                                                        .emit("qwitch://account-updated", &acc.id);
                                                }
                                            }
                                            Err(e) => {
                                                runtime_log::error(
                                                    "keepalive",
                                                    &format!(
                                                        "persist refreshed credential failed for {}: {e}",
                                                        acc.id
                                                    ),
                                                );
                                                let acc_id_l = acc.id.clone();
                                                let tid_l = summary.tool_id.clone();
                                                let lbl_l = summary.label.clone();
                                                let e = e.to_string();
                                                let _ = crate::storage::db_call(&db_ka, move |db| {
                                                    db.append_action_log_keyed(
                                                        Some(&acc_id_l),
                                                        &tid_l,
                                                        "keepalive",
                                                        "failed",
                                                        Some(
                                                            &domain::UnifiedErrorCode::InternalError,
                                                        ),
                                                        &format!(
                                                            "ERR_BACKGROUND_RENEW_PERSIST_FAILED|{lbl_l} / {e}"
                                                        ),
                                                        Some("log.msg.keepalive.rebindFailed"),
                                                        Some(&crate::storage::log_params(&[
                                                            ("label", &lbl_l),
                                                            ("detail", &e),
                                                        ])),
                                                    )
                                                })
                                                .await;
                                            }
                                        }
                                    }
                                    Ok(None) => {
                                        failed_until.remove(&acc.id);
                                    }
                                    Err(adapter::AdapterError::Unified {
                                        code: domain::UnifiedErrorCode::AuthExpired,
                                        message,
                                    }) => {
                                        failed_until.insert(
                                            acc.id.clone(),
                                            std::time::Instant::now() + retry_backoff,
                                        );
                                        if summary.status != domain::AccountStatus::Expired {
                                            let acc_id_s = acc.id.clone();
                                            let tid_l = summary.tool_id.clone();
                                            let lbl_l = summary.label.clone();
                                            let message = message.clone();
                                            let _ = crate::storage::db_call(&db_ka, move |db| {
                                                let _ = db.update_account_status_if_not_disabled(
                                                    &acc_id_s,
                                                    domain::AccountStatus::Expired,
                                                );
                                                db.append_action_log_keyed(
                                                    Some(&acc_id_s),
                                                    &tid_l,
                                                    "keepalive",
                                                    "failed",
                                                    Some(&domain::UnifiedErrorCode::AuthExpired),
                                                    &format!(
                                                        "ERR_BACKGROUND_KEEPALIVE_CREDENTIAL_EXPIRED|{lbl_l} / {message}"
                                                    ),
                                                    Some("log.msg.operationFailed"),
                                                    Some(&crate::storage::log_params(&[(
                                                        "label", &lbl_l,
                                                    )])),
                                                )
                                            })
                                            .await;
                                            let _ =
                                                app_ka.emit("qwitch://account-updated", &acc.id);
                                            let _ = app_ka.emit("qwitch://logs-updated", ());
                                        }
                                    }
                                    Err(adapter::AdapterError::Unified { code, message }) => {
                                        // 非鉴权类失败（网络/服务端异常）此前完全静默退避，
                                        // 用户看不到任何痕迹。仅在「新进入退避」时写一条日志，
                                        // 退避期内不重复刷屏。
                                        let newly_backoff = failed_until
                                            .get(&acc.id)
                                            .is_none_or(|until| now_inst >= *until);
                                        failed_until.insert(
                                            acc.id.clone(),
                                            std::time::Instant::now() + retry_backoff_transient,
                                        );
                                        if newly_backoff {
                                            // 失败行接键：messageSanitized 落 adapter 中文
                                            // 原文（不再混入 ERR_ 协议串），errorCode 落码，
                                            // en 按「动作 + 错误码摘要」渲染。
                                            let _ = db_ka.append_action_log_keyed(
                                                Some(&acc.id),
                                                &summary.tool_id,
                                                "keepalive",
                                                "failed",
                                                Some(&code),
                                                &format!(
                                                    "ERR_BACKGROUND_KEEPALIVE_RENEW_FAILED|{} / {message}",
                                                    summary.label
                                                ),
                                                Some("log.msg.operationFailed"),
                                                Some(&crate::storage::log_params(&[
                                                    ("label", &summary.label),
                                                ])),
                                            );
                                            let _ = app_ka.emit("qwitch://logs-updated", ());
                                        }
                                    }
                                }
                                drop(_guard);
                                drop(_backup_read_guard);
                                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                            }
                        }
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(1200)).await;
                    }
                });
            }

            // 后台定时查额与跨天核实循环（AutoRefreshWorker）：
            // 由后端持有调度锁独立执行，彻底脱离前端 WebView 的 visibilityState 限制与后台休眠节流；
            // 关闭或最小化主窗口至托盘期间，仍严格按 auto_refresh_interval_minutes 执行纯只读查额，
            // 若开启 auto_claim_daily，仅对无需冷切客户端的非手动账号执行自动领取。
            {
                let st = match app.try_state::<AppState>() {
                    Some(st) => st,
                    None => return Err("ERR_APP_STATE_NOT_READY".into()),
                };
                let db_ar = Arc::clone(&st.db);
                let master_key_ar = st.master_key;
                let scheduler_ar = Arc::clone(&st.scheduler);
                let switching_ar = Arc::clone(&st.switching_in_progress);
                let app_ar = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let mut last_run_at = std::time::Instant::now();
                    loop {
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                        let settings = crate::storage::db_call(&db_ar, |db| {
                            Ok::<_, String>(commands::load_app_settings(db))
                        })
                        .await
                        .unwrap_or_default();
                        let mins = settings.auto_refresh_interval_minutes;
                        if mins == 0 {
                            last_run_at = std::time::Instant::now();
                            continue;
                        }
                        let interval = std::time::Duration::from_secs(u64::from(mins) * 60);
                        if last_run_at.elapsed() < interval {
                            continue;
                        }
                        let frozen = crate::storage::db_call(&db_ar, |db| {
                            Ok::<_, String>(commands::is_migration_frozen(db))
                        })
                        .await
                        .unwrap_or(false);
                        if frozen || switching_ar.load(std::sync::atomic::Ordering::SeqCst) {
                            continue;
                        }
                        let Some(guard) = scheduler_ar.try_acquire_batch_guard() else {
                            continue;
                        };
                        let adapters = crate::plugins::global_tool_adapters().unwrap_or_default();
                        let account_ids: Vec<String> =
                            crate::storage::db_call(&db_ar, |db| db.list_accounts(None))
                                .await
                                .unwrap_or_default()
                                .into_iter()
                                .filter(|acc| {
                                    acc.status == domain::AccountStatus::Active
                                        && acc.has_api_token
                                        && !domain::is_api_provider_tool_id(&acc.tool_id)
                                        && adapters
                                            .get(&acc.tool_id)
                                            .is_some_and(|ad| ad.manifest().capabilities.supports_quota_query)
                                })
                                .map(|acc| acc.id)
                                .collect();
                        last_run_at = std::time::Instant::now();

                        if !account_ids.is_empty() {
                            let jitter = scheduler::JitterConfig {
                                min_ms: settings.jitter_min_ms,
                                max_ms: settings.jitter_max_ms.max(settings.jitter_min_ms),
                            };
                            let total = account_ids.len();
                            let _ = app_ar.emit(
                                "qwitch://batch-progress",
                                crate::scheduler::BatchProgressEvent {
                                    action: "refresh".into(),
                                    running: true,
                                    summary: crate::scheduler::BatchSummary::stage("initializing"),
                                    total,
                                    completed: 0,
                                    current_label: None,
                                    phase: "checking".into(),
                                    jitter_seconds: None,
                                    summary_text: None,
                                    outcome: None,
                                },
                            );
                            let outcome = futures_util::FutureExt::catch_unwind(
                                std::panic::AssertUnwindSafe(scheduler_ar.run_quota_refresh_batch(
                                    &app_ar,
                                    &db_ar,
                                    &master_key_ar,
                                    &adapters,
                                    account_ids,
                                    jitter.clone(),
                                )),
                            )
                            .await;
                            let failed_reason = match outcome {
                                Ok(Ok(())) => None,
                                Ok(Err(e)) => Some(format!("ERR_BATCH_INTERRUPTED|{e}")),
                                Err(_) => Some("ERR_BATCH_TERMINATED".to_string()),
                            };
                            if let Some(reason) = failed_reason {
                                let _ = app_ar.emit(
                                    "qwitch://batch-progress",
                                    crate::scheduler::BatchProgressEvent {
                                        action: "refresh".into(),
                                        running: false,
                                        total,
                                        completed: total,
                                        current_label: None,
                                        phase: "done".into(),
                                        jitter_seconds: None,
                                        summary_text: Some(reason),
                                        summary: None,
                                        outcome: Some(crate::scheduler::BatchOutcome::Failure),
                                    },
                                );
                            }

                            if settings.auto_claim_daily
                                && !commands::is_migration_frozen(&db_ar)
                                && !switching_ar.load(std::sync::atomic::Ordering::SeqCst)
                            {
                                let claim_ids: Vec<String> = db_ar
                                    .list_accounts(None)
                                    .unwrap_or_default()
                                    .into_iter()
                                    .filter(|acc| {
                                        acc.status == domain::AccountStatus::Active
                                            && acc.has_api_token
                                            && acc.tool_id != "doubaowork"
                                            && adapters.get(&acc.tool_id).is_some_and(|ad| {
                                                let caps = &ad.manifest().capabilities;
                                                caps.supports_daily_claim
                                                    && !caps.claim_requires_client_switch
                                            })
                                            && acc.latest_quota.as_ref().is_some_and(|q| {
                                                q.claim_status == domain::ClaimStatus::Available
                                            })
                                    })
                                    .map(|acc| acc.id)
                                    .collect();
                                if !claim_ids.is_empty() {
                                    let claim_total = claim_ids.len();
                                    let _ = app_ar.emit(
                                        "qwitch://batch-progress",
                                        crate::scheduler::BatchProgressEvent {
                                            action: "claim".into(),
                                            running: true,
                                            summary: crate::scheduler::BatchSummary::stage(
                                                "initializing",
                                            ),
                                            total: claim_total,
                                            completed: 0,
                                            current_label: None,
                                            phase: "checking".into(),
                                            jitter_seconds: None,
                                            summary_text: None,
                                            outcome: None,
                                        },
                                    );
                                    let claim_outcome = futures_util::FutureExt::catch_unwind(
                                        std::panic::AssertUnwindSafe(
                                            scheduler_ar.run_daily_claim_batch(
                                                &app_ar,
                                                &db_ar,
                                                &master_key_ar,
                                                &adapters,
                                                claim_ids,
                                                jitter,
                                            ),
                                        ),
                                    )
                                    .await;
                                    let claim_err = match claim_outcome {
                                        Ok(Ok(())) => None,
                                        Ok(Err(e)) => Some(format!("ERR_BATCH_INTERRUPTED|{e}")),
                                        Err(_) => Some("ERR_BATCH_TERMINATED".to_string()),
                                    };
                                    if let Some(reason) = claim_err {
                                        let _ = app_ar.emit(
                                            "qwitch://batch-progress",
                                            crate::scheduler::BatchProgressEvent {
                                                action: "claim".into(),
                                                running: false,
                                                total: claim_total,
                                                completed: claim_total,
                                                current_label: None,
                                                phase: "done".into(),
                                                jitter_seconds: None,
                                                summary_text: Some(reason),
                                                summary: None,
                                                outcome: Some(
                                                    crate::scheduler::BatchOutcome::Failure,
                                                ),
                                            },
                                        );
                                    }
                                }
                            }
                        }
                        drop(guard);
                    }
                });
            }

            let (menu, tray_tooltip) = build_tray_menu(app.handle(), &startup_settings.locale)?;

            #[cfg(target_os = "macos")]
            let tray_builder = TrayIconBuilder::with_id("qwitch-tray")
                .icon(tauri::include_image!("icons/tray-template.png"))
                .icon_as_template(true);
            #[cfg(not(target_os = "macos"))]
            let tray_builder = TrayIconBuilder::with_id("qwitch-tray")
                .icon(tauri::include_image!("icons/32x32.png"));

            tray_builder
                .menu(&menu)
                .show_menu_on_left_click(false)
                .tooltip(tray_tooltip)
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        position,
                        rect,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(win) = app.get_webview_window("tray") {
                            if win.is_visible().unwrap_or(false) {
                                let _ = win.hide();
                            } else {
                                let monitors = win.available_monitors().unwrap_or_default();
                                let point_in_mon = |m: &tauri::Monitor, px: f64, py: f64| -> bool {
                                    let mx = m.position().x as f64;
                                    let my = m.position().y as f64;
                                    let mw = m.size().width as f64;
                                    let mh = m.size().height as f64;
                                    px >= mx && px < mx + mw && py >= my && py < my + mh
                                };
                                let target_mon = monitors
                                    .iter()
                                    .find(|m| {
                                        (position.x != 0.0 || position.y != 0.0)
                                            && point_in_mon(m, position.x, position.y)
                                    })
                                    .cloned()
                                    .or_else(|| {
                                        monitors
                                            .iter()
                                            .find(|m| {
                                                let s = m.scale_factor();
                                                let (rx, ry) = match rect.position {
                                                    Position::Physical(p) => {
                                                        (p.x as f64, p.y as f64)
                                                    }
                                                    Position::Logical(p) => (p.x * s, p.y * s),
                                                };
                                                point_in_mon(m, rx, ry)
                                            })
                                            .cloned()
                                    })
                                    .or_else(|| win.current_monitor().ok().flatten())
                                    .or_else(|| app.primary_monitor().ok().flatten());

                                let scale = target_mon
                                    .as_ref()
                                    .map(|m| m.scale_factor())
                                    .or_else(|| win.scale_factor().ok())
                                    .unwrap_or(1.0);
                                let old_scale = win.scale_factor().unwrap_or(scale).max(0.5);
                                let (win_w, win_h) = match win.outer_size() {
                                    Ok(s) => (
                                        (s.width as f64 / old_scale) * scale,
                                        (s.height as f64 / old_scale) * scale,
                                    ),
                                    Err(_) => (384.0 * scale, 500.0 * scale),
                                };
                                let (icon_x, icon_y) = match rect.position {
                                    Position::Physical(p) => (p.x as f64, p.y as f64),
                                    Position::Logical(p) => (p.x * scale, p.y * scale),
                                };
                                let (icon_w, icon_h) = match rect.size {
                                    tauri::Size::Physical(s) => (s.width as f64, s.height as f64),
                                    tauri::Size::Logical(s) => (s.width * scale, s.height * scale),
                                };
                                let center_x = if icon_w > 0.0 {
                                    icon_x + icon_w / 2.0
                                } else {
                                    position.x
                                };
                                let raw_x = center_x - win_w / 2.0;

                                #[cfg(target_os = "macos")]
                                let raw_y = if icon_h > 0.0 {
                                    icon_y + icon_h + 2.0 * scale
                                } else {
                                    position.y + 18.0 * scale
                                };
                                #[cfg(not(target_os = "macos"))]
                                let raw_y = {
                                    let icon_center_y = if icon_h > 0.0 {
                                        icon_y + icon_h / 2.0
                                    } else {
                                        position.y
                                    };
                                    let in_top_half = target_mon
                                        .as_ref()
                                        .map(|m| {
                                            let my = m.position().y as f64;
                                            let mh = m.size().height as f64;
                                            icon_center_y < my + mh / 2.0
                                        })
                                        .unwrap_or(false);
                                    if in_top_half {
                                        if icon_h > 0.0 {
                                            icon_y + icon_h + 2.0 * scale
                                        } else {
                                            position.y + 18.0 * scale
                                        }
                                    } else if icon_h > 0.0 {
                                        icon_y - win_h - 2.0 * scale
                                    } else {
                                        position.y - win_h - 8.0 * scale
                                    }
                                };

                                let (x, y) = if let Some(mon) = target_mon {
                                    let mon_x = mon.position().x as f64;
                                    let mon_y = mon.position().y as f64;
                                    let mon_w = mon.size().width as f64;
                                    let mon_h = mon.size().height as f64;
                                    let margin = 4.0 * scale;
                                    let max_x =
                                        (mon_x + mon_w - win_w - margin).max(mon_x + margin);
                                    let max_y =
                                        (mon_y + mon_h - win_h - margin).max(mon_y + margin);
                                    (
                                        raw_x.clamp(mon_x + margin, max_x) as i32,
                                        raw_y.clamp(mon_y + margin, max_y) as i32,
                                    )
                                } else {
                                    (raw_x as i32, raw_y as i32)
                                };

                                if let Some(state) = app.try_state::<AppState>() {
                                    let now_ms = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_millis() as u64)
                                        .unwrap_or(0);
                                    state
                                        .tray_blur_suppress_until_ms
                                        .store(now_ms.saturating_add(300), Ordering::SeqCst);
                                }
                                let _ = win
                                    .set_position(Position::Physical(PhysicalPosition::new(x, y)));
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                    }
                })
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show_main" => {
                        commands::present_main_window(app);
                    }
                    "open_agents" => {
                        commands::present_main_window(app);
                        let _ =
                            app.emit("qwitch://navigate", serde_json::json!({ "nav": "agents" }));
                    }
                    "toggle_capsule" => {
                        let settings = app
                            .try_state::<AppState>()
                            .map(|s| commands::load_app_settings(&s.db))
                            .unwrap_or_default();
                        if !settings.capsule_enabled {
                            // 陈旧菜单兜底：功能未启用时只刷新菜单，不隐式拉起胶囊。
                            crate::refresh_tray_locale(app, &settings.locale);
                        } else if let Err(err) = capsule::toggle_capsule_visible(app, &settings) {
                            runtime_log::warn("capsule", &format!("tray toggle failed: {err}"));
                        }
                    }
                    "toggle_gateway" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(state) = app_handle.try_state::<AppState>() {
                                let _ctrl_guard = commands::gateway_control_lock().lock().await;
                                if state.gateway.is_running() {
                                    state.gateway.stop_server_and_wait().await;
                                } else if !commands::is_migration_frozen(&state.db) {
                                    let _ = state
                                        .gateway
                                        .start_server(
                                            Arc::clone(&state.db),
                                            state.master_key,
                                            crate::plugins::global_tool_adapters()
                                                .unwrap_or_default(),
                                        )
                                        .await;
                                }
                                let _ = app_handle.emit("qwitch://pool-workspace-updated", ());
                            }
                        });
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| match (window.label(), event) {
            ("main", WindowEvent::CloseRequested { api, .. }) => {
                let close_to_tray = window
                    .app_handle()
                    .try_state::<AppState>()
                    .map(|s| {
                        s.close_to_tray_cached
                            .load(std::sync::atomic::Ordering::Relaxed)
                    })
                    .unwrap_or(true);
                if close_to_tray {
                    api.prevent_close();
                    commands::hide_main_window_to_tray(window.app_handle());
                } else {
                    window.app_handle().exit(0);
                }
            }
            ("tray", WindowEvent::Focused(false)) => {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let suppress_blur = window
                    .app_handle()
                    .try_state::<AppState>()
                    .map(|s| {
                        s.switching_in_progress.load(Ordering::SeqCst)
                            || now_ms < s.tray_blur_suppress_until_ms.load(Ordering::SeqCst)
                    })
                    .unwrap_or(false);
                if !suppress_blur {
                    let _ = window.hide();
                }
            }
            ("capsule-drawer", WindowEvent::Focused(false)) => {
                capsule::collapse_if_expanded(window.app_handle());
            }
            ("capsule-drawer", WindowEvent::Moved(pos)) => {
                capsule::schedule_persist_drawer_position(window.app_handle(), pos.x, pos.y);
            }
            ("capsule", WindowEvent::Moved(pos)) => {
                capsule::schedule_persist_capsule_position(window.app_handle(), pos.x, pos.y);
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            commands::show_main_window,
            commands::quit_app,
            commands::get_app_settings,
            commands::save_app_settings,
            commands::list_adapters,
            commands::list_external_adapters,
            commands::request_plugin_trust,
            commands::request_client_path_trust,
            commands::list_plugins_cmd,
            commands::toggle_plugin_cmd,
            commands::add_plugin_cmd,
            commands::remove_plugin_cmd,
            commands::purge_removed_plugin_data_cmd,
            commands::set_plugin_order_cmd,
            commands::reset_plugin_order_cmd,
            commands::set_plugin_permissions_cmd,
            commands::install_external_plugin_cmd,
            commands::remove_external_plugin_cmd,
            commands::detect_client_status,
            commands::detect_client_status_batch,
            commands::reconcile_active_accounts,
            commands::list_accounts,
            commands::get_account_summary,
            commands::import_local_account,
            commands::preview_local_account,
            commands::launch_tool_profile,
            commands::launch_tool_client,
            commands::inspect_profile_dir,
            commands::pick_folder,
            commands::pick_file,
            commands::add_account_by_token,
            commands::start_webview_oauth,
            commands::refresh_account_quota,
            commands::capture_local_session,
            commands::refresh_quota_batch,
            commands::switch_desktop_account,
            commands::delete_account,
            commands::update_account_status,
            commands::rename_account,
            commands::claim_daily_batch,
            commands::get_action_logs,
            commands::get_action_log_stats,
            commands::archive_action_logs,
            commands::unarchive_action_logs,
            commands::delete_action_logs,
            commands::export_action_logs,
            commands::get_pool_workspace_state,
            commands::detect_agent_running_cmd,
            commands::apply_account_preset_models_cmd,
            commands::apply_tool_preset_models_cmd,
            commands::refresh_upstream_models_cmd,
            commands::ensure_upstream_models_cmd,
            commands::toggle_gateway_server,
            commands::update_gateway_port_cmd,
            commands::check_gateway_port_available_cmd,
            commands::toggle_proxy_simulation_cmd,
            commands::create_routing_plan_cmd,
            commands::update_account_pool,
            commands::delete_account_pool,
            commands::update_agent_mounted_pools_cmd,
            commands::bind_agent_to_plan_cmd,
            commands::set_agent_default_model_cmd,
            commands::unbind_agent_cmd,
            commands::clear_agent_wiring_cmd,
            commands::clear_all_agent_wiring_cmd,
            commands::repair_agent_drift_cmd,
            commands::restart_agent_client_cmd,
            commands::toggle_agent_option_cmd,
            commands::detect_agent_environment_cmd,
            commands::run_pool_simulation_cmd,
            commands::set_agent_tool_models_cmd,
            commands::set_plan_tool_models_cmd,
            commands::clear_plan_config_cmd,
            commands::update_plan_tool_schedule_cmd,
            commands::list_api_providers_cmd,
            commands::save_api_provider_cmd,
            commands::delete_api_provider_cmd,
            commands::toggle_api_provider_cmd,
            commands::test_api_provider_cmd,
            commands::add_api_provider_key_cmd,
            commands::update_api_provider_key_cmd,
            commands::save_api_provider_models_cmd,
            update::check_app_update,
            update::download_and_install_update,
            update::open_update_url,
            commands::pick_backup_save_path,
            commands::export_encrypted_backup,
            commands::preview_encrypted_backup,
            commands::apply_encrypted_backup,
            commands::get_migration_freeze_status,
            commands::resume_after_migration_freeze,
            commands::get_gateway_usage_overview_cmd,
            commands::get_api_model_pricing_cmd,
            commands::save_api_model_pricing_cmd,
            commands::delete_api_model_pricing_cmd,
            commands::purge_gateway_usage_cmd,
            commands::export_gateway_usage_csv_cmd,
            commands::cockpit_get_snapshot,
            commands::cockpit_quick_switch,
            commands::cockpit_clear_override,
            commands::cockpit_pause_agent,
            commands::cockpit_resume_agent,
            commands::cockpit_dismiss_alert,
            commands::cockpit_select_plan,
            commands::capsule_set_mode,
            commands::capsule_hide,
            commands::capsule_toggle_visible,
            commands::capsule_set_exclude_capture,
            commands::capsule_open_main_target,
            commands::capsule_toggle_gateway,
            commands::capsule_set_pinned
        ])
        .build(tauri::generate_context!());

    match app_result {
        Ok(app) => app.run(move |app_handle, event| {
            if let tauri::RunEvent::Ready = &event {
                if let Some(warnings) = pending_migration_warning
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.take())
                {
                    let locale = app_handle
                        .try_state::<commands::AppState>()
                        .map(|s| i18n::resolve_locale(&commands::load_app_settings(&s.db).locale))
                        .unwrap_or_else(|| i18n::resolve_locale("system"));
                    let detail = i18n::migration_warning_detail(locale, &warnings);
                    let (title, desc) = i18n::startup_security_warning_dialog(locale, &detail);
                    let app_warn = app_handle.clone();
                    // 延后到异步任务中再弹窗，避免在 RunEvent::Ready 首帧阻塞 WebView2 引导。
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        #[cfg(target_os = "macos")]
                        {
                            let app_c = app_warn.clone();
                            let _ = app_warn.run_on_main_thread(move || {
                                let mut dialog = rfd::MessageDialog::new()
                                    .set_title(title)
                                    .set_description(desc)
                                    .set_level(rfd::MessageLevel::Warning);
                                if let Some(win) = app_c.get_webview_window("main") {
                                    dialog = dialog.set_parent(&win);
                                }
                                dialog.show();
                            });
                        }
                        #[cfg(not(target_os = "macos"))]
                        {
                            let mut dialog = rfd::AsyncMessageDialog::new()
                                .set_title(title)
                                .set_description(desc)
                                .set_level(rfd::MessageLevel::Warning);
                            if let Some(win) = app_warn.get_webview_window("main") {
                                dialog = dialog.set_parent(&win);
                            }
                            let _ = dialog.show().await;
                        }
                    });
                }
            }

            // 退出前把 WAL 合并回主库并清空 -wal：避免残留大体积 -wal 占用磁盘，
            // 也让下次启动直接读主库。覆盖所有退出路径（菜单退出 / 关闭窗口 / exit()）。
            if let tauri::RunEvent::Exit = event {
                capsule::destroy_capsule(app_handle);
                // 退出前先回收外部插件的 daemon 常驻进程，避免遗留子进程。
                crate::plugins::shutdown_daemon_pools(None);
                if let Some(state) = app_handle.try_state::<commands::AppState>() {
                    state.gateway.stop_server();
                    let db = std::sync::Arc::clone(&state.db);
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        db.checkpoint_wal_truncate();
                        let _ = tx.send(());
                    });
                    let _ = rx.recv_timeout(std::time::Duration::from_secs(3));
                }
                return;
            }

            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen {
                has_visible_windows,
                ..
            } = event
            {
                if !has_visible_windows {
                    commands::present_main_window(app_handle);
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app_handle, event);
        }),
        Err(e) => {
            // GUI 下 panic 用户看不到原因：用原生错误弹窗展示恢复指引
            let locale = i18n::resolve_locale("system");
            let (title, hint) =
                i18n::startup_fatal_dialog(locale, &e.to_string(), cfg!(target_os = "macos"));
            rfd::MessageDialog::new()
                .set_title(title)
                .set_description(hint)
                .set_level(rfd::MessageLevel::Error)
                .show();
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::settings_missing_gateway_port;

    #[cfg(unix)]
    #[test]
    fn panic_log_is_created_and_tightened_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("qwitch-panic-log-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("panic.log");
        std::fs::write(&path, b"old\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        drop(super::open_panic_log(&dir).expect("open panic log"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_port_migration_detects_camel_case_gateway_port() {
        assert!(settings_missing_gateway_port(r#"{"theme":"dark"}"#));
        assert!(!settings_missing_gateway_port(
            r#"{"theme":"dark","gatewayPort":8187}"#
        ));
        assert!(!settings_missing_gateway_port(r#"{"gatewayPort":18425}"#));
        assert!(!settings_missing_gateway_port("not json"));
    }
}
