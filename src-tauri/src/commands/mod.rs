mod accounts;
mod api_providers;
mod backup;
mod cockpit;
mod logs;
mod oauth;
mod plugins;
mod pools;
mod profile;
mod settings;
mod switch;
mod usage;

pub use accounts::*;
pub use api_providers::*;
pub use backup::*;
pub use cockpit::*;
pub use logs::*;
pub use oauth::*;
pub use plugins::*;
pub use pools::*;
pub use profile::*;
pub use settings::*;
pub use switch::*;
pub use usage::*;

use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager};

use crate::adapter::{AdapterError, ToolAdapter};
use crate::domain::{AccountStatus, AccountSummary, AppSettingsDto, UnifiedErrorCode};
use crate::gateway::GatewayRuntime;
use crate::platform::PlatformHost;
use crate::scheduler::AntiRiskScheduler;
use crate::storage::QwitchDatabase;

pub(crate) const SETTINGS_KEY: &str = "app.settings";
pub(crate) const MIGRATION_FREEZE_KEY: &str = "migration.keepalive_paused";

pub fn is_migration_frozen(db: &QwitchDatabase) -> bool {
    db.get_setting(MIGRATION_FREEZE_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<bool>(&raw).ok())
        .unwrap_or(false)
}

pub fn set_migration_frozen(
    db: &QwitchDatabase,
    frozen: bool,
) -> Result<(), crate::storage::StorageError> {
    let val = if frozen { "true" } else { "false" };
    db.set_setting(MIGRATION_FREEZE_KEY, val)
}

pub fn load_app_settings(db: &QwitchDatabase) -> AppSettingsDto {
    db.get_setting(SETTINGS_KEY)
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str::<AppSettingsDto>(&json).ok())
        .unwrap_or_default()
}

pub fn set_macos_dock_visible(app: &AppHandle, visible: bool) {
    #[cfg(target_os = "macos")]
    {
        let policy = if visible {
            tauri::ActivationPolicy::Regular
        } else {
            tauri::ActivationPolicy::Accessory
        };
        let _ = app.set_activation_policy(policy);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, visible);
    }
}

pub fn present_main_window(app: &AppHandle) {
    if let Some(tray) = app.get_webview_window("tray") {
        let _ = tray.hide();
    }
    set_macos_dock_visible(app, true);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

pub fn hide_main_window_to_tray(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.hide();
    }
    let has_other_visible = app.webview_windows().iter().any(|(label, w)| {
        label != "main"
            && label != "tray"
            && label != "capsule"
            && label != "capsule-drawer"
            && w.is_visible().unwrap_or(false)
    });
    if !has_other_visible {
        set_macos_dock_visible(app, false);
    }
}

/// 解析客户端可执行文件路径（自定义路径优先，其次自动探测）。
///
/// **安全**：无论来自设置还是自动探测，返回前都经
/// `platform::validate_client_executable` 复核（名称白名单 + bundle 结构 +
/// 受信任安装目录）。校验不通过的自定义路径会被忽略并回退到自动探测，
/// 避免「设置里写入任意二进制 → 启动时执行」的路径。
pub(crate) fn resolve_client_executable(
    host: &dyn PlatformHost,
    settings: &AppSettingsDto,
    tool_id: &str,
) -> Option<PathBuf> {
    if let Some(custom) = settings
        .custom_client_paths
        .get(tool_id)
        .map(|s| crate::platform::normalize_client_path(s))
        .filter(|s| !s.is_empty())
    {
        let p = crate::platform::resolve_client_executable_candidate(
            tool_id,
            std::path::Path::new(custom),
        );
        if crate::platform::client_path_exists(&p)
            && crate::platform::validate_client_executable(tool_id, &p).is_ok()
        {
            return Some(p);
        }
    }
    let detected = host.detect_client_executable(tool_id)?;
    if crate::platform::validate_client_executable(tool_id, &detected).is_ok() {
        Some(detected)
    } else {
        // 自动探测结果同样不可信（例如被同名程序污染的 PATH）
        None
    }
}

/// 状态查询用：返回 `(已校验可用的可执行路径, 已发现但待确认信任的候选路径)`。
///
/// 自定义路径优先且需通过与启动前相同的完整校验；否则只做一次自动发现扫描，
/// 同时区分「可信可用」与「已找到但不在受信任安装根内（待确认）」。
pub(crate) fn resolve_client_status_paths(
    host: &dyn PlatformHost,
    settings: &AppSettingsDto,
    tool_id: &str,
) -> (Option<PathBuf>, Option<PathBuf>) {
    if let Some(custom) = settings
        .custom_client_paths
        .get(tool_id)
        .map(|s| crate::platform::normalize_client_path(s))
        .filter(|s| !s.is_empty())
    {
        let p = crate::platform::resolve_client_executable_candidate(
            tool_id,
            std::path::Path::new(custom),
        );
        if crate::platform::client_path_exists(&p)
            && crate::platform::validate_client_executable(tool_id, &p).is_ok()
        {
            return (Some(p), None);
        }
    }
    host.resolve_detected_client_paths(tool_id)
}

/// 外部插件信任的一次性挑战票据存储类型：`adapter_id -> (ticket, content_hash, issued_at_ms)`。
pub type PluginTrustTicketMap = HashMap<String, (String, String, u64)>;

/// 自定义客户端路径信任的一次性挑战票据存储类型：
/// `tool_id -> (ticket, 审批时绑定的「规范化路径 + 文件指纹」, issued_at_ms)`。
pub type ClientPathTrustTicketMap = HashMap<String, (String, String, u64)>;

pub struct AppState {
    pub db: Arc<QwitchDatabase>,
    pub master_key: [u8; 32],
    pub host: Arc<dyn PlatformHost>,
    /// 启动期构建的内置账号适配器（含 v1 迁移 shim）。
    ///
    /// 外部插件覆盖同 ID 内置实现后，内置 adapter 会被替换；卸载覆盖插件时
    /// 需要用它把内置实现重新挂回，避免指向已删除的外部插件目录。
    pub builtin_adapters: Arc<HashMap<String, Arc<dyn ToolAdapter>>>,
    pub plugins: Arc<std::sync::RwLock<crate::plugins::PluginRegistry>>,
    pub scheduler: Arc<AntiRiskScheduler>,
    pub gateway: Arc<GatewayRuntime>,
    pub oauth_flow_seq: Arc<AtomicU64>,
    /// 已被消费的 OAuth 回调 nonce 集合。
    ///
    /// `oauth_flow_seq` 只能判定「是否为最新流」，无法阻止同一个 nonce 被重复投递：
    /// 授权页内任意脚本都能读到 nonce 并反复构造回调，从而向凭据库注入不同 token
    /// （账号投毒）。此集合记录已消费的 nonce，命中即拒绝，实现一次性语义。
    pub consumed_oauth_nonces: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    pub switching_in_progress: Arc<AtomicBool>,
    pub backup_rwlock: Arc<tokio::sync::RwLock<()>>,
    pub close_to_tray_cached: Arc<AtomicBool>,
    pub last_reconcile_ms: Arc<AtomicU64>,
    pub tray_blur_suppress_until_ms: Arc<AtomicU64>,
    pub capsule_mode: Arc<std::sync::atomic::AtomicU8>,
    pub capsule_dock_side: Arc<std::sync::atomic::AtomicU8>,
    pub capsule_blur_suppress_until_ms: Arc<AtomicU64>,
    pub capsule_pos_save_gen: Arc<AtomicU64>,
    pub capsule_close_gen: Arc<AtomicU64>,
    pub capsule_exclude_capture: Arc<AtomicBool>,
    pub capsule_pinned: Arc<AtomicBool>,
    /// 外部插件信任的一次性挑战票据：`adapter_id -> (challenge, 审批时 content_hash, 签发时间 ms)`。
    ///
    /// 信任决策不能只凭渲染进程的入参，否则一次前端污染即可自我批准插件加载。
    /// 流程：前端请求 → 后端弹原生确认框 → 用户确认后签发与当时哈希绑定的短时效票据 →
    /// 前端携带票据保存设置。票据一次性消费且校验哈希未被偷换。
    pub plugin_trust_tickets: Arc<std::sync::Mutex<PluginTrustTicketMap>>,
    /// 自定义客户端路径信任的一次性挑战票据：`tool_id -> (challenge, 审批时 (规范化路径 + 文件指纹) 绑定值, 签发时间 ms)`。
    ///
    /// 与插件信任同构：不在目录白名单内的自定义路径必须先经原生确认弹窗，
    /// 前端携带票据保存设置；后端校验绑定值未被偷换并一次性消费后，
    /// 才把规范化路径写入 `trusted_client_paths`。
    pub client_path_trust_tickets: Arc<std::sync::Mutex<ClientPathTrustTicketMap>>,
}

/// 从插件快照读取账号适配器。
pub fn tool_adapter(_state: &AppState, tool_id: &str) -> Option<Arc<dyn ToolAdapter>> {
    crate::plugins::global_tool_adapter_handle(tool_id)
}

/// 批量任务/列表命令使用的一次性适配器视图。
pub fn tool_adapter_map(_state: &AppState) -> Arc<HashMap<String, Arc<dyn ToolAdapter>>> {
    crate::plugins::global_tool_adapters().unwrap_or_default()
}

/// 信任票据有效期（毫秒）。用户从「点击启用」到「保存设置」通常数秒内完成。
pub const PLUGIN_TRUST_TICKET_TTL_MS: u64 = 120_000;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct TrustTicketPolicy {
    store_unavailable: &'static str,
    missing: &'static str,
    invalid: &'static str,
    changed: &'static str,
    timeout: &'static str,
    ttl_ms: u64,
    case_insensitive: bool,
}

const PLUGIN_TRUST_POLICY: TrustTicketPolicy = TrustTicketPolicy {
    store_unavailable: "ERR_PLUGIN_TRUST_STORE_UNAVAILABLE",
    missing: "ERR_PLUGIN_TRUST_TICKET_MISSING",
    invalid: "ERR_PLUGIN_TRUST_TICKET_INVALID",
    changed: "ERR_PLUGIN_TRUST_CONTENT_CHANGED",
    timeout: "ERR_PLUGIN_TRUST_TIMEOUT",
    ttl_ms: PLUGIN_TRUST_TICKET_TTL_MS,
    case_insensitive: true,
};

const CLIENT_PATH_TRUST_POLICY: TrustTicketPolicy = TrustTicketPolicy {
    store_unavailable: "ERR_CLIENT_PATH_TRUST_STORE_UNAVAILABLE",
    missing: "ERR_CLIENT_PATH_TRUST_TICKET_MISSING",
    invalid: "ERR_CLIENT_PATH_TRUST_TICKET_INVALID",
    changed: "ERR_CLIENT_PATH_TRUST_CHANGED",
    timeout: "ERR_CLIENT_PATH_TRUST_TIMEOUT",
    ttl_ms: CLIENT_PATH_TRUST_TICKET_TTL_MS,
    case_insensitive: false,
};

fn issue_trust_ticket(
    store: &std::sync::Mutex<HashMap<String, (String, String, u64)>>,
    key: &str,
    binding: &str,
) -> String {
    let ticket = uuid::Uuid::new_v4().to_string();
    if let Ok(mut map) = store.lock() {
        map.insert(
            key.to_string(),
            (ticket.clone(), binding.to_string(), now_ms()),
        );
    }
    ticket
}

fn consume_trust_ticket(
    store: &std::sync::Mutex<HashMap<String, (String, String, u64)>>,
    key: &str,
    ticket: &str,
    expected_binding: &str,
    policy: &TrustTicketPolicy,
) -> Result<(), String> {
    let mut map = store
        .lock()
        .map_err(|_| policy.store_unavailable.to_string())?;
    let Some((expected, approved_binding, issued_at)) = map.get(key).cloned() else {
        return Err(format!("{}|{key}", policy.missing));
    };
    if expected != ticket.trim() {
        return Err(format!("{}|{key}", policy.invalid));
    }
    let binding_matches = if policy.case_insensitive {
        approved_binding.eq_ignore_ascii_case(expected_binding.trim())
    } else {
        approved_binding == expected_binding.trim()
    };
    if !binding_matches {
        map.remove(key);
        return Err(format!("{}|{key}", policy.changed));
    }
    if now_ms().saturating_sub(issued_at) > policy.ttl_ms {
        map.remove(key);
        return Err(format!("{}|{key}", policy.timeout));
    }
    map.remove(key);
    Ok(())
}

/// 签发一次性信任票据（绑定当时磁盘 content_hash，并覆盖此前未消费票据）。
pub fn issue_plugin_trust_ticket(
    store: &std::sync::Mutex<PluginTrustTicketMap>,
    adapter_id: &str,
    content_hash: &str,
) -> String {
    issue_trust_ticket(store, adapter_id, content_hash)
}

/// 校验并消费信任票据。票据必须匹配、哈希与审批时一致、未过期且仅能使用一次。
pub fn consume_plugin_trust_ticket(
    store: &std::sync::Mutex<PluginTrustTicketMap>,
    adapter_id: &str,
    ticket: &str,
    expected_hash: &str,
) -> Result<(), String> {
    consume_trust_ticket(
        store,
        adapter_id,
        ticket,
        expected_hash,
        &PLUGIN_TRUST_POLICY,
    )
}

/// 自定义客户端路径信任票据有效期（毫秒）。与插件信任一致：从确认到保存通常数秒内完成。
pub const CLIENT_PATH_TRUST_TICKET_TTL_MS: u64 = 120_000;

/// 票据绑定值的唯一构造口径：规范化路径 + 文件 SHA-256 指纹。
///
/// 签发（`request_client_path_trust`）与消费（`save_app_settings`）必须调用同一个
/// 函数，避免两处拼接格式漂移导致票据永远无法匹配。
pub fn client_path_trust_binding(canonical_path: &str, fingerprint: &str) -> String {
    format!("{canonical_path}\n{fingerprint}")
}

/// 签发自定义客户端路径信任票据（覆盖该工具此前的未消费票据）。
pub fn issue_client_path_trust_ticket(
    store: &std::sync::Mutex<ClientPathTrustTicketMap>,
    tool_id: &str,
    binding: &str,
) -> String {
    issue_trust_ticket(store, tool_id, binding)
}

/// 校验并消费自定义客户端路径信任票据。
///
/// 票据必须匹配、审批时绑定的路径与指纹未被偷换、未过期，且仅能使用一次。
pub fn consume_client_path_trust_ticket(
    store: &std::sync::Mutex<ClientPathTrustTicketMap>,
    tool_id: &str,
    ticket: &str,
    expected_binding: &str,
) -> Result<(), String> {
    consume_trust_ticket(
        store,
        tool_id,
        ticket,
        expected_binding,
        &CLIENT_PATH_TRUST_POLICY,
    )
}

pub(crate) async fn confirm_modal_dialog(
    app: &AppHandle,
    title: String,
    detail: String,
    level: rfd::MessageLevel,
    schedule_err: &str,
    failed_err: &str,
) -> Result<bool, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_c = app.clone();
    app.run_on_main_thread(move || {
        let mut dialog = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(detail)
            .set_level(level)
            .set_buttons(rfd::MessageButtons::YesNo);
        if let Some(win) = app_c.get_webview_window("main") {
            dialog = dialog.set_parent(&win);
        }
        let result = dialog.show();
        let _ = tx.send(result == rfd::MessageDialogResult::Yes);
    })
    .map_err(|e| format!("{schedule_err}|{e}"))?;
    rx.await.map_err(|e| format!("{failed_err}|{e}"))
}

pub(crate) async fn pick_save_file(
    app: &AppHandle,
    filter_label: &str,
    extensions: &[&str],
    default_name: &str,
) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let app_c = app.clone();
        let filter_label = filter_label.to_string();
        let extensions: Vec<String> = extensions.iter().map(|s| s.to_string()).collect();
        let default_name = default_name.to_string();
        let spawn = app.run_on_main_thread(move || {
            let ext_refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
            let mut dialog = rfd::FileDialog::new()
                .add_filter(&filter_label, &ext_refs)
                .set_file_name(&default_name);
            if let Some(win) = app_c.get_webview_window("main") {
                dialog = dialog.set_parent(&win);
            }
            let picked = dialog.save_file().map(|p| p.to_string_lossy().to_string());
            let _ = tx.send(picked);
        });
        if spawn.is_err() {
            return None;
        }
        rx.await.ok().flatten()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        let filter_label = filter_label.to_string();
        let extensions: Vec<String> = extensions.iter().map(|s| s.to_string()).collect();
        let default_name = default_name.to_string();
        tokio::task::spawn_blocking(move || {
            let ext_refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
            rfd::FileDialog::new()
                .add_filter(&filter_label, &ext_refs)
                .set_file_name(&default_name)
                .save_file()
                .map(|p| p.to_string_lossy().to_string())
        })
        .await
        .ok()
        .flatten()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchProgressEvent {
    pub account_id: String,
    pub phase: String,
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

#[tauri::command]
pub fn show_main_window(app: AppHandle) {
    present_main_window(&app);
}

pub(crate) fn is_valid_oauth_uid(uid: &str) -> bool {
    let s = uid.trim();
    if s.len() < 2 || s.len() > 128 {
        return false;
    }
    if s.chars()
        .any(|c| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '{' | '}' | '"' | '\''))
    {
        return false;
    }
    !matches!(
        s.to_ascii_lowercase().as_str(),
        "0" | "-1" | "null" | "undefined" | "none" | "guest" | "anonymous"
    )
}

fn log_import_rebind_failed(
    db: &QwitchDatabase,
    summary: &AccountSummary,
    e: &dyn std::fmt::Display,
) {
    let _ = db.append_action_log_keyed(
        Some(&summary.id),
        &summary.tool_id,
        "query",
        "failed",
        Some(&UnifiedErrorCode::InternalError),
        &format!("ERR_IMPORT_REFRESH_PERSIST_FAILED|{} / {e}", summary.label),
        Some("log.msg.import.rebindFailed"),
        Some(&crate::storage::log_params(&[
            ("label", &summary.label),
            ("detail", &e.to_string()),
        ])),
    );
}

pub(crate) async fn record_import_quota_check(
    db: &Arc<QwitchDatabase>,
    master_key: &[u8; 32],
    adapter: &Arc<dyn ToolAdapter>,
    summary: &AccountSummary,
    cred: &crate::domain::CredentialEnvelope,
    gateway: &Arc<GatewayRuntime>,
) {
    if !summary.has_api_token || !adapter.manifest().capabilities.supports_quota_query {
        return;
    }
    if is_migration_frozen(db) {
        return;
    }
    // 锁序：backup_rwlock.read() -> refresh_lock；拿到锁后再复查冻结态，
    // 避免等待锁期间导出/导入置位冻结后仍消费一次性 refresh_token。
    let _backup_read_guard = match gateway.backup_rwlock() {
        Some(rw) => Some(rw.read().await),
        None => None,
    };
    if is_migration_frozen(db) {
        return;
    }
    let refresh_lock = gateway.refresh_lock_for(&summary.id);
    let _refresh_guard = refresh_lock.lock().await;
    if is_migration_frozen(db) {
        return;
    }
    let current_cred = db
        .get_account_credential(master_key, &summary.id)
        .map(|(_, c)| c)
        .unwrap_or_else(|_| cred.clone());
    let effective_cred = match adapter.refresh_credential(&current_cred).await {
        Ok(Some(updated)) => {
            // 刷新成功但落库失败时，内存用的是新令牌、库里还是旧的；若上游已轮换
            // refreshToken，下次刷新会直接失败（账号永久失效），所以必须留痕。
            if let Err(e) = db.bind_account_credential(master_key, &summary.id, None, &updated) {
                eprintln!(
                    "Qwitch 账号 {} 导入后刷新凭据落库失败（本次内存态已用新令牌，重启后会回退旧令牌）: {e}",
                    summary.id
                );
                log_import_rebind_failed(db, summary, &e);
            }
            updated
        }
        Ok(None) => current_cred,
        Err(AdapterError::Unified { code, message }) => {
            let status = match code {
                UnifiedErrorCode::AuthExpired => Some(AccountStatus::Expired),
                UnifiedErrorCode::RiskTriggered | UnifiedErrorCode::RateLimited => {
                    Some(AccountStatus::RiskPaused)
                }
                _ => None,
            };
            if let Some(status) = status {
                let _ = db.update_account_status_if_not_disabled(&summary.id, status);
            }
            let _ = db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "query",
                "failed",
                Some(&code),
                &format!(
                    "ERR_IMPORT_REFRESH_BEFORE_QUOTA_FAILED|{} / {message}",
                    summary.label
                ),
                // 失败行接键：zh/tw 原文（含 adapter 详情），en 按「动作 + 码摘要」
                Some("log.msg.operationFailed"),
                Some(&crate::storage::log_params(&[("label", &summary.label)])),
            );
            return;
        }
    };
    let inspect_result = match adapter.inspect_quota(&effective_cred).await {
        Err(
            orig_err @ AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            },
        ) if !is_migration_frozen(db) => {
            let latest_cred = db
                .get_account_credential(master_key, &summary.id)
                .map(|(_, c)| c)
                .unwrap_or_else(|_| effective_cred.clone());
            match adapter.force_refresh_credential(&latest_cred).await {
                Ok(Some(refreshed)) => {
                    if let Err(e) =
                        db.bind_account_credential(master_key, &summary.id, None, &refreshed)
                    {
                        log_import_rebind_failed(db, summary, &e);
                    }
                    adapter.inspect_quota(&refreshed).await
                }
                Ok(None) => Err(orig_err),
                Err(err) => Err(err),
            }
        }
        other => other,
    };
    match inspect_result {
        Ok(snapshot) => {
            if matches!(
                summary.status,
                AccountStatus::Expired | AccountStatus::RiskPaused
            ) {
                let _ =
                    db.update_account_status_if_not_disabled(&summary.id, AccountStatus::Active);
            }
            let _ = db.save_quota_snapshot(&summary.id, &snapshot);
        }
        Err(AdapterError::Unified { code, message }) => {
            let status = match code {
                UnifiedErrorCode::AuthExpired => Some(AccountStatus::Expired),
                UnifiedErrorCode::RiskTriggered | UnifiedErrorCode::RateLimited => {
                    Some(AccountStatus::RiskPaused)
                }
                _ => None,
            };
            if let Some(status) = status {
                let _ = db.update_account_status_if_not_disabled(&summary.id, status);
            }
            let _ = db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "query",
                "failed",
                Some(&code),
                &format!(
                    "ERR_IMPORT_QUOTA_QUERY_FAILED|{} / {message}",
                    summary.label
                ),
                // 失败行接键：zh/tw 原文（含 adapter 详情），en 按「动作 + 码摘要」
                Some("log.msg.operationFailed"),
                Some(&crate::storage::log_params(&[("label", &summary.label)])),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn schedule_import_quota_check(
    app: &AppHandle,
    db: &Arc<QwitchDatabase>,
    master_key: &[u8; 32],
    adapter: &Arc<dyn ToolAdapter>,
    summary: &AccountSummary,
    cred: &crate::domain::CredentialEnvelope,
    scheduler: &Arc<AntiRiskScheduler>,
    gateway: &Arc<GatewayRuntime>,
) {
    if !summary.has_api_token || !adapter.manifest().capabilities.supports_quota_query {
        return;
    }
    if let Some(guard) = scheduler.try_acquire_tool_guard(&summary.tool_id) {
        record_import_quota_check(db, master_key, adapter, summary, cred, gateway).await;
        drop(guard);
        return;
    }

    let app_bg = app.clone();
    let db_bg = Arc::clone(db);
    let key_bg = *master_key;
    let adapter_bg = Arc::clone(adapter);
    let account_id_bg = summary.id.clone();
    let tool_id_bg = summary.tool_id.clone();
    let scheduler_bg = Arc::clone(scheduler);
    let gateway_bg = Arc::clone(gateway);
    tokio::spawn(async move {
        let _guard = scheduler_bg.acquire_tool_guard(&tool_id_bg).await;
        let Ok((latest_summary, latest_cred)) = crate::storage::db_call(&db_bg, {
            let account_id_bg = account_id_bg.clone();
            move |db| {
                db.get_account_credential(&key_bg, &account_id_bg)
                    .map_err(|e| e.to_string())
            }
        })
        .await
        else {
            return;
        };
        record_import_quota_check(
            &db_bg,
            &key_bg,
            &adapter_bg,
            &latest_summary,
            &latest_cred,
            &gateway_bg,
        )
        .await;
        let _ = app_bg.emit("qwitch://account-updated", &latest_summary.id);
        let _ = app_bg.emit("qwitch://logs-updated", ());
    });
}
