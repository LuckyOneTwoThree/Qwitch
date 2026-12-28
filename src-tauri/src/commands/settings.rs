use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use base64::{
    engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD as BASE64_URL},
    Engine as _,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::adapter::{AdapterManifest, ToolAdapter};
use crate::domain::{
    AccountStatus, AppSettingsDto, AuthMethod, CredentialEnvelope, CredentialPayload,
};
use crate::platform::PlatformHost;
use crate::storage::QwitchDatabase;

use super::{load_app_settings, resolve_client_status_paths, AppState, SETTINGS_KEY};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientHostStatus {
    pub tool_id: String,
    pub executable_path: Option<String>,
    /// 自动发现但尚未通过信任校验的候选 exe（如安装在 `D:\Apps\...` 等非默认目录）。
    /// 前端只用作「已找到，确认信任后启用」提示；未确认前不会被执行。
    pub detected_untrusted_path: Option<String>,
    pub config_dir: Option<String>,
    /// 兼容字段：`Unknown` 按「在运行」处理（切号/终止需要保守口径）。
    /// UI 判断展示文案请用 `running_state`。
    pub is_running: bool,
    /// 三态探测结果：`running` / `stopped` / `unknown`（探测手段不可用）。
    pub running_state: crate::platform::RunningState,
}

#[tauri::command]
pub async fn list_adapters(state: State<'_, AppState>) -> Result<Vec<AdapterManifest>, String> {
    let plugins = Arc::clone(&state.plugins);
    let adapters = super::tool_adapter_map(&state);
    tokio::task::spawn_blocking(move || {
        let reg = plugins.read().ok();
        let mut list: Vec<AdapterManifest> = adapters
            .values()
            .filter(|a| reg.as_ref().is_none_or(|r| r.is_enabled(&a.manifest().id)))
            .map(|a| a.manifest().clone())
            .collect();
        list.sort_by(|a, b| b.is_builtin.cmp(&a.is_builtin).then(a.id.cmp(&b.id)));
        list
    })
    .await
    .map_err(|e| format!("ERR_ADAPTER_LIST_READ_FAILED|{e}"))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalAdapterInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub platforms: Vec<String>,
    pub trusted: bool,
    pub reserved: bool,
    pub content_hash: String,
    pub hash_mismatch: bool,
}

/// 请求用户确认信任某个外部插件（原生对话框，不经渲染进程）。
///
/// 返回一次性票据，前端需在 `save_app_settings` 的
/// `trustedAdapterTickets` 中回传该票据，后端校验并消费后才允许写入
/// `trusted_adapters`。这样即使渲染进程被完全控制，也无法单方面完成
/// 「信任插件 → 加载插件 → 插件读取本机凭据」的链路。
#[tauri::command]
pub async fn request_plugin_trust(
    app: AppHandle,
    state: State<'_, AppState>,
    adapter_id: String,
) -> Result<String, String> {
    let id = adapter_id.trim().to_string();
    if !crate::adapter::is_valid_adapter_id(&id)
        || crate::adapter::RESERVED_ADAPTER_IDS.contains(&id.as_str())
    {
        return Err(format!("ERR_PLUGIN_ID_INVALID|{id}"));
    }
    let data_dir = state.host.qwitch_data_dir().map_err(|e| e.to_string())?;
    let plugins = crate::adapter::external::scan_external_manifests(&data_dir);
    let (plugin_dir, found) = plugins
        .into_iter()
        .find(|(_, m)| m.id == id)
        .ok_or_else(|| format!("ERR_EXTERNAL_PLUGIN_NOT_FOUND|{id}"))?;
    let content_hash = crate::adapter::external::adapter_content_hash(&plugin_dir)?;
    let hash_preview = content_hash.chars().take(12).collect::<String>();
    let entry_summary = if found.entry.args.is_empty() {
        found.entry.command.clone()
    } else {
        format!("{} {}", found.entry.command, found.entry.args.join(" "))
    };

    let settings = load_app_settings(&state.db);
    let locale = crate::i18n::resolve_locale(&settings.locale);
    let already_trusted = settings.trusted_adapters.iter().any(|t| t == &id);
    let store = Arc::clone(&state.plugin_trust_tickets);
    let id_for_dialog = id.clone();
    let display = format!("{} ({})", found.name, found.version);

    let (title, detail) = crate::i18n::plugin_trust_dialog(
        locale,
        already_trusted,
        &display,
        &id_for_dialog,
        &entry_summary,
        &hash_preview,
    );
    // 原生模态对话框必须在主线程执行（macOS NSAlert / Windows TaskDialog 均要求）。
    //
    // 这里刻意**不用** rfd 的 AsyncMessageDialog：其 Windows 实现在独立线程上创建对话框，
    // 会失去对主窗口的模态性，用户可以在确认期间继续操作主窗口。插件信任确认是安全决策，
    // 必须保持模态，因此所有平台统一走主线程同步对话框。
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_c = app.clone();
    app.run_on_main_thread(move || {
        let mut dialog = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(detail)
            .set_level(rfd::MessageLevel::Warning)
            .set_buttons(rfd::MessageButtons::YesNo);
        if let Some(win) = app_c.get_webview_window("main") {
            dialog = dialog.set_parent(&win);
        }
        let result = dialog.show();
        let _ = tx.send(result == rfd::MessageDialogResult::Yes);
    })
    .map_err(|e| format!("ERR_TRUST_DIALOG_SCHEDULE_FAILED|{e}"))?;
    let confirmed = rx
        .await
        .map_err(|e| format!("ERR_TRUST_DIALOG_FAILED|{e}"))?;

    if !confirmed {
        return Err(crate::i18n::plugin_trust_cancelled(locale).into());
    }

    Ok(super::issue_plugin_trust_ticket(&store, &id, &content_hash))
}

/// 自定义路径的信任判定结果（保存校验与信任弹窗命令共用）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum ClientPathTrustStatus {
    /// 位于受信任安装根目录内：无需额外信任，也不保留旧信任条目。
    TrustedRoot,
    /// 不在白名单内，需要用户显式信任；附带规范化路径与文件指纹。
    NeedsTrust {
        canonical: String,
        fingerprint: String,
    },
}

/// 检查一个自定义客户端路径的信任状态（阻塞 IO：规范化 + 可选指纹）。
///
/// 错误口径与 `save_app_settings` 的历史文案保持一致：
/// 非法路径 → `ERR_CLIENT_PATH_INVALID`；名称/形态不符合 → `ERR_CLIENT_PATH_UNAVAILABLE`
/// 包裹 `validate_client_executable_shape` 的具体原因。
fn inspect_client_path_trust(tool: &str, raw_path: &str) -> Result<ClientPathTrustStatus, String> {
    let raw_path = crate::platform::normalize_client_path(raw_path);
    let raw = std::path::Path::new(raw_path);
    if !raw.is_absolute() {
        return Err(format!("ERR_CLIENT_PATH_INVALID|{tool}: {raw_path}"));
    }
    let p = crate::platform::resolve_client_executable_candidate(tool, raw);
    if !crate::platform::client_path_exists(&p) {
        return Err(format!("ERR_CLIENT_PATH_INVALID|{tool}: {raw_path}"));
    }
    crate::platform::validate_client_executable_shape(tool, &p)
        .map_err(|e| format!("ERR_CLIENT_PATH_UNAVAILABLE|{tool} / {e}"))?;
    let canonical = crate::platform::canonical_client_executable(&p)
        .map_err(|e| format!("ERR_CLIENT_PATH_UNAVAILABLE|{tool} / {e}"))?;
    crate::platform::validate_client_executable_shape(tool, &canonical)
        .map_err(|e| format!("ERR_CLIENT_PATH_UNAVAILABLE|{tool} / {e}"))?;
    if crate::platform::is_within_trusted_install_roots(&canonical)
        .map_err(|e| format!("ERR_CLIENT_PATH_UNAVAILABLE|{tool} / {e}"))?
    {
        return Ok(ClientPathTrustStatus::TrustedRoot);
    }
    let fingerprint = crate::platform::client_executable_fingerprint_fresh(&canonical)?;
    Ok(ClientPathTrustStatus::NeedsTrust {
        canonical: canonical.to_string_lossy().to_string(),
        fingerprint,
    })
}

/// 请求用户确认信任不在默认安装目录内的自定义客户端路径（原生模态对话框）。
///
/// 返回一次性票据；路径本就在受信任安装根目录内时**不弹窗**并返回空字符串，
/// 调用方无需把它放进 `trustedClientPathTickets`。票据绑定「tool + 规范化路径 +
/// 当时文件指纹」，由 `save_app_settings` 消费并复核，防止确认后、保存前被替换。
#[tauri::command]
pub async fn request_client_path_trust(
    app: AppHandle,
    state: State<'_, AppState>,
    tool_id: String,
    path: String,
) -> Result<String, String> {
    let tool = tool_id.trim().to_string();
    let raw_path = crate::platform::normalize_client_path(&path).to_string();
    if crate::platform::client_spec(&tool).is_none() {
        return Err(format!("ERR_CLIENT_PATH_UNSUPPORTED_TOOL|{tool}"));
    }

    // 规范化与流式指纹属于阻塞 IO，放进阻塞池，避免占用异步运行时工作线程。
    let inspected = {
        let tool = tool.clone();
        let raw_path = raw_path.clone();
        tokio::task::spawn_blocking(move || inspect_client_path_trust(&tool, &raw_path))
            .await
            .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
    }?;

    let ClientPathTrustStatus::NeedsTrust {
        canonical,
        fingerprint,
    } = inspected
    else {
        // 位于受信任安装根目录内：不需要用户确认，也不签发空票据
        return Ok(String::new());
    };

    let settings = load_app_settings(&state.db);
    if settings.trusted_client_paths.get(&tool).map(|s| s.trim()) == Some(canonical.as_str())
        && settings
            .trusted_client_path_hashes
            .get(&tool)
            .map(|h| h.trim().eq_ignore_ascii_case(&fingerprint))
            .unwrap_or(false)
    {
        // 已是当前可信路径且内容指纹未变：无需重复弹窗，直接放行。
        return Ok(String::new());
    }

    let locale = crate::i18n::resolve_locale(&settings.locale);
    let display = crate::plugins::global_plugin_display_name(&tool).unwrap_or_else(|| tool.clone());
    let hash_preview: String = fingerprint.chars().take(12).collect();
    // Windows 的 canonicalize 带 `\\?\` 扩展长度前缀，仅用于内部比较；弹窗展示剥离。
    let display_path = canonical.strip_prefix(r"\\?\").unwrap_or(&canonical);
    let (title, detail) =
        crate::i18n::client_path_trust_dialog(locale, &display, display_path, &hash_preview);

    // 原生模态对话框必须在主线程执行（与 request_plugin_trust 同一理由：
    // Windows 上 AsyncMessageDialog 会失去对主窗口的模态性）。
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_c = app.clone();
    app.run_on_main_thread(move || {
        let mut dialog = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(detail)
            .set_level(rfd::MessageLevel::Warning)
            .set_buttons(rfd::MessageButtons::YesNo);
        if let Some(win) = app_c.get_webview_window("main") {
            dialog = dialog.set_parent(&win);
        }
        let result = dialog.show();
        let _ = tx.send(result == rfd::MessageDialogResult::Yes);
    })
    .map_err(|e| format!("ERR_TRUST_DIALOG_SCHEDULE_FAILED|{e}"))?;
    let confirmed = rx
        .await
        .map_err(|e| format!("ERR_TRUST_DIALOG_FAILED|{e}"))?;

    if !confirmed {
        return Err(crate::i18n::client_path_trust_cancelled(locale).into());
    }

    let binding = super::client_path_trust_binding(&canonical, &fingerprint);
    Ok(super::issue_client_path_trust_ticket(
        &state.client_path_trust_tickets,
        &tool,
        &binding,
    ))
}

#[tauri::command]
pub async fn list_external_adapters(
    state: State<'_, AppState>,
) -> Result<Vec<ExternalAdapterInfo>, String> {
    let host = Arc::clone(&state.host);
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let data_dir = host.qwitch_data_dir().map_err(|e| e.to_string())?;
        let settings = load_app_settings(&db);
        let mut list: Vec<ExternalAdapterInfo> =
            crate::adapter::external::scan_external_manifests(&data_dir)
                .into_iter()
                .filter(|(_, m)| {
                    crate::adapter::is_valid_adapter_id(&m.id)
                        && (m.platforms.is_empty() || m.platforms.iter().any(|p| {
                            p == crate::adapter::external::ExternalAdapter::current_platform_tag()
                        }))
                })
                .map(|(dir, m)| {
                    let reserved = crate::adapter::RESERVED_ADAPTER_IDS.contains(&m.id.as_str());
                    let trusted = !reserved && settings.trusted_adapters.iter().any(|t| t == &m.id);
                    let content_hash = crate::adapter::external::adapter_content_hash_cached(&dir)
                        .unwrap_or_default();
                    let pinned_hash = settings
                        .trusted_adapter_hashes
                        .get(&m.id)
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let hash_mismatch = trusted
                        && (content_hash.is_empty()
                            || pinned_hash.is_none_or(|h| !h.eq_ignore_ascii_case(&content_hash)));
                    ExternalAdapterInfo {
                        trusted,
                        reserved,
                        content_hash,
                        hash_mismatch,
                        id: m.id,
                        name: m.name,
                        version: m.version,
                        platforms: m.platforms,
                    }
                })
                .collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        let mut seen = std::collections::HashSet::with_capacity(list.len());
        list.retain(|item| seen.insert(item.id.clone()));
        Ok(list)
    })
    .await
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

#[tauri::command]
pub async fn get_app_settings(state: State<'_, AppState>) -> Result<AppSettingsDto, String> {
    let db = Arc::clone(&state.db);
    let host = Arc::clone(&state.host);
    tokio::task::spawn_blocking(move || {
        let mut settings = load_app_settings(&db);
        let locale = crate::i18n::resolve_locale(&settings.locale);
        settings.launch_at_login_warning = crate::i18n::localize_launch_at_login_warning(
            locale,
            host.inspect_launch_at_login_warning(settings.launch_at_login),
        );
        Ok(settings)
    })
    .await
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 校验并固定外部插件信任列表及内容哈希；返回需要新建/重签并经原生确认票据的插件 ID 及最终规范化后的结果。
fn resolve_trusted_adapters_and_hashes(
    previous: &AppSettingsDto,
    requested_trusted: &[String],
    requested_hashes: &HashMap<String, String>,
    disk_hashes: &HashMap<String, String>,
    tickets: Option<&HashMap<String, String>>,
    ticket_store: &std::sync::Mutex<super::PluginTrustTicketMap>,
) -> Result<(Vec<String>, HashMap<String, String>), String> {
    let mut normalized_trusted = Vec::new();
    let mut seen_trusted = std::collections::HashSet::new();
    for raw_id in requested_trusted {
        let id = raw_id.trim();
        if id.is_empty() {
            continue;
        }
        if crate::adapter::RESERVED_ADAPTER_IDS.contains(&id)
            || !crate::adapter::is_valid_adapter_id(id)
        {
            return Err(format!("ERR_PLUGIN_ID_INVALID_FOR_TRUST|{id}"));
        }
        if seen_trusted.insert(id.to_string()) {
            normalized_trusted.push(id.to_string());
        }
    }

    let mut resolved_hashes = HashMap::new();
    let mut plugins_needing_ticket = Vec::new();

    for id in &normalized_trusted {
        let prev_trusted = previous.trusted_adapters.iter().any(|t| t == id);
        let requested_hash = requested_hashes
            .get(id)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let prev_hash = previous
            .trusted_adapter_hashes
            .get(id)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        // 若此前已信任且哈希未发生任何变化（未传新哈希或与历史哈希一致），
        // 视为无关设置保存（如切换主题），保持历史哈希且不打断用户。
        if prev_trusted {
            match (&prev_hash, &requested_hash) {
                (Some(ph), None) => {
                    resolved_hashes.insert(id.clone(), ph.clone());
                    continue;
                }
                (Some(ph), Some(rh)) if rh.eq_ignore_ascii_case(ph) => {
                    resolved_hashes.insert(id.clone(), ph.clone());
                    continue;
                }
                _ => {}
            }
        }

        let disk_hash = disk_hashes
            .get(id)
            .ok_or_else(|| format!("ERR_EXTERNAL_PLUGIN_TRUST_HASH_MISSING|{id}"))?
            .clone();
        if let Some(req) = requested_hash {
            if !req.eq_ignore_ascii_case(&disk_hash) {
                return Err(format!("ERR_PLUGIN_HASH_MISMATCH|{id}"));
            }
        }

        // 新增信任，或已信任插件内容发生变更/原哈希缺失需要重签：均强制校验原生确认票据。
        let needs_ticket = !prev_trusted
            || prev_hash
                .as_deref()
                .is_none_or(|ph| !ph.eq_ignore_ascii_case(&disk_hash));
        if needs_ticket {
            plugins_needing_ticket.push(id.clone());
        }
        resolved_hashes.insert(id.clone(), disk_hash);
    }

    // 先检查全部所需票据都存在且合法（通过预先校验后再一次性消费），避免中途报错留下半消费状态。
    if !plugins_needing_ticket.is_empty() {
        let tickets_map = tickets
            .ok_or_else(|| format!("ERR_PLUGIN_TRUST_REQUIRED|{}", plugins_needing_ticket[0]))?;
        for id in &plugins_needing_ticket {
            if !tickets_map.contains_key(id) {
                return Err(format!("ERR_PLUGIN_TRUST_REQUIRED|{id}"));
            }
        }
        for id in &plugins_needing_ticket {
            let ticket = tickets_map.get(id).expect("checked above");
            let expected_hash = resolved_hashes.get(id).map(String::as_str).unwrap_or("");
            super::consume_plugin_trust_ticket(ticket_store, id, ticket, expected_hash)?;
        }
    }

    Ok((normalized_trusted, resolved_hashes))
}

/// 计算 `trusted_client_paths` 中缺少内容指纹的条目并补录。
///
/// v0.12.0 及更早版本只记录路径、不记录指纹；升级后若直接按新校验逻辑走，
/// 这些已由用户经原生弹窗确认过的路径会立刻被判为 `ERR_CLIENT_PATH_TRUST_CHANGED`。
/// 启动时对仍存在且可计算指纹的路径补录一次，保持升级兼容；文件已不存在的条目
/// 保持缺失（启动校验会按路径不可用处理，等待用户重新配置/确认）。
fn collect_missing_trusted_hashes(
    settings: &AppSettingsDto,
    fingerprint: impl Fn(&str) -> Option<String>,
) -> HashMap<String, String> {
    let mut filled = HashMap::new();
    for (tool, path) in &settings.trusted_client_paths {
        if settings
            .trusted_client_path_hashes
            .get(tool)
            .is_some_and(|h| !h.trim().is_empty())
        {
            continue;
        }
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(hash) = fingerprint(trimmed).filter(|h| !h.trim().is_empty()) {
            filled.insert(tool.clone(), hash);
        }
    }
    filled
}

/// 启动期兼容迁移：为旧版 `trusted_client_paths` 补录内容指纹并落盘。
pub(crate) fn backfill_legacy_trusted_client_path_hashes(
    db: &QwitchDatabase,
    settings: &mut AppSettingsDto,
) -> usize {
    let filled = collect_missing_trusted_hashes(settings, |path| {
        let p = std::path::Path::new(path);
        if !crate::platform::client_path_exists(p) {
            return None;
        }
        crate::platform::client_executable_fingerprint(p).ok()
    });
    if filled.is_empty() {
        return 0;
    }
    let filled_for_db = filled.clone();
    let persisted = db.update_json_setting(SETTINGS_KEY, move |raw| {
        // 原值缺失或无法解析时不做写入，避免用空设置覆盖可能仍可人工恢复的数据。
        let Some(mut latest) = raw.and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
        else {
            return Ok(None);
        };
        for (tool, hash) in &filled_for_db {
            if !latest
                .trusted_client_path_hashes
                .get(tool)
                .is_some_and(|h| !h.trim().is_empty())
            {
                latest
                    .trusted_client_path_hashes
                    .insert(tool.clone(), hash.clone());
            }
        }
        Ok(Some(serde_json::to_string(&latest)?))
    });
    if persisted.is_ok() {
        for (tool, hash) in &filled {
            settings
                .trusted_client_path_hashes
                .insert(tool.clone(), hash.clone());
        }
    }
    filled.len()
}

/// 计算本次保存后应持久化的 `trusted_client_paths`（服务端权威，忽略前端传入值）。
///
/// 按 `custom_client_paths` 的新增/变更推导：
/// - 未变更的路径：沿用此前已信任条目（不打断用户、不要求重复确认）；
/// - 新路径位于受信任安装根目录内：不写信任项，并清除旧条目；
/// - 新路径在白名单外：必须携带该工具的一次性票据，校验「规范化路径 + 文件指纹」
///   绑定并消费后才写入规范化路径；
/// - 已清空/移除的路径：对应信任项自然消失。
type TrustedClientPathMaps = (HashMap<String, String>, HashMap<String, String>);

fn resolve_trusted_client_paths(
    previous: &AppSettingsDto,
    requested_paths: &HashMap<String, String>,
    tickets: Option<&HashMap<String, String>>,
    ticket_store: &std::sync::Mutex<super::ClientPathTrustTicketMap>,
    inspect: impl Fn(&str, &str) -> Result<ClientPathTrustStatus, String>,
) -> Result<TrustedClientPathMaps, String> {
    let mut resolved: HashMap<String, String> = HashMap::new();
    let mut resolved_hashes: HashMap<String, String> = HashMap::new();
    // (tool, ticket, binding)
    let mut pending_tickets: Vec<(String, String, String)> = Vec::new();

    for (tool, raw) in requested_paths {
        let trimmed = crate::platform::normalize_client_path(raw);
        if trimmed.is_empty() {
            continue;
        }
        let has_fresh_ticket = tickets
            .and_then(|m| m.get(tool))
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false);
        // 仅校验本次新增/修改的路径（或前端携带了新签发重签票据的路径）；历史失效路径不阻塞无关设置保存
        if !has_fresh_ticket
            && previous
                .custom_client_paths
                .get(tool)
                .map(|p| crate::platform::normalize_client_path(p))
                == Some(trimmed)
        {
            if let Some(existing) = previous.trusted_client_paths.get(tool) {
                if !existing.trim().is_empty() {
                    resolved.insert(tool.clone(), existing.clone());
                    if let Some(hash) = previous.trusted_client_path_hashes.get(tool) {
                        if !hash.trim().is_empty() {
                            resolved_hashes.insert(tool.clone(), hash.clone());
                        }
                    }
                }
            }
            continue;
        }
        match inspect(tool, trimmed)? {
            ClientPathTrustStatus::TrustedRoot => {}
            ClientPathTrustStatus::NeedsTrust {
                canonical,
                fingerprint,
            } => {
                let ticket = tickets
                    .and_then(|m| m.get(tool))
                    .map(|t| t.trim())
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| format!("ERR_CLIENT_PATH_TRUST_REQUIRED|{tool}"))?;
                let binding = super::client_path_trust_binding(&canonical, &fingerprint);
                pending_tickets.push((tool.clone(), ticket.to_string(), binding));
                resolved.insert(tool.clone(), canonical);
                resolved_hashes.insert(tool.clone(), fingerprint);
            }
        }
    }

    // 先确认所有所需票据都已提供，再逐个校验并消费；任一失败即整体报错，
    // 不会把未经确认的路径写入信任表。
    for (tool, ticket, binding) in pending_tickets {
        super::consume_client_path_trust_ticket(ticket_store, &tool, &ticket, &binding)?;
    }

    Ok((resolved, resolved_hashes))
}

/// 悬浮胶囊的运行期自管字段：仅由胶囊/托盘命令维护，主窗口的普通设置保存
/// 不得覆盖它们，否则会冲掉固定置顶状态与持久化坐标。
fn preserve_capsule_runtime_settings(settings: &mut AppSettingsDto, latest_prev: &AppSettingsDto) {
    settings.capsule_pinned = latest_prev.capsule_pinned;
    settings.capsule_position = latest_prev.capsule_position.clone();
}

#[tauri::command]
pub async fn save_app_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    mut settings: AppSettingsDto,
    // 每个「本次新增信任」或「重签变更内容哈希」的插件都必须携带原生确认签发的一次性票据。
    // 未提供时视为空表，等价于「无票据」，由下方逐项校验拒绝。
    trusted_adapter_tickets: Option<HashMap<String, String>>,
    // 每个「本次新增/修改且不在目录白名单内」的自定义客户端路径必须携带原生确认
    // 签发的一次性票据；否则返回 `ERR_CLIENT_PATH_TRUST_REQUIRED`。
    trusted_client_path_tickets: Option<HashMap<String, String>>,
) -> Result<AppSettingsDto, String> {
    let db = Arc::clone(&state.db);
    let host = Arc::clone(&state.host);
    let tickets_store = Arc::clone(&state.plugin_trust_tickets);
    let client_path_tickets_store = Arc::clone(&state.client_path_trust_tickets);
    let close_to_tray_cached = Arc::clone(&state.close_to_tray_cached);
    let gateway_for_cockpit = Arc::clone(&state.gateway);
    let app_for_emit = app.clone();
    let (settings, prev_capsule_enabled, prev_capsule_exclude) =
        tokio::task::spawn_blocking(move || {
            // 防风控抖动下限：不允许 0ms 连发
            settings.jitter_min_ms = settings.jitter_min_ms.max(500);
            settings.jitter_max_ms = settings.jitter_max_ms.max(settings.jitter_min_ms);
            settings.quota_alert_threshold_percent =
                settings.quota_alert_threshold_percent.clamp(5, 50);
            let previous = load_app_settings(&db);
            let locale_changed = settings.locale != previous.locale;
            let next_locale = settings.locale.clone();
            // 端口只能经由 update_gateway_port_cmd 变更；普通设置保存不得覆盖已持久化端口
            settings.gateway_port = previous.gateway_port.max(1024);
            // 自定义客户端路径：结构校验 + 白名单/用户显式信任判定（需票据的路径在
            // resolve 内校验并消费票据）；trusted_client_paths 完全由后端重算。
            for raw in settings.custom_client_paths.values_mut() {
                *raw = crate::platform::normalize_client_path(raw).to_string();
            }
            let (resolved_client_paths, resolved_client_hashes) = resolve_trusted_client_paths(
                &previous,
                &settings.custom_client_paths,
                trusted_client_path_tickets.as_ref(),
                &client_path_tickets_store,
                inspect_client_path_trust,
            )?;
            settings.trusted_client_paths = resolved_client_paths;
            settings.trusted_client_path_hashes = resolved_client_hashes;
            // 外部插件信任与内容哈希固定：规范化 trusted_adapters，并在首次信任或内容变更重签时强制票据校验
            let mut disk_hashes = HashMap::new();
            let has_non_empty_trusted = settings
                .trusted_adapters
                .iter()
                .any(|id| !id.trim().is_empty());
            if has_non_empty_trusted {
                let data_dir = host.qwitch_data_dir().map_err(|e| e.to_string())?;
                for (dir, m) in crate::adapter::external::scan_external_manifests(&data_dir) {
                    if let Ok(hash) = crate::adapter::external::adapter_content_hash_cached(&dir) {
                        disk_hashes.insert(m.id, hash);
                    }
                }
            }
            let (normalized_trusted, resolved_hashes) = resolve_trusted_adapters_and_hashes(
                &previous,
                &settings.trusted_adapters,
                &settings.trusted_adapter_hashes,
                &disk_hashes,
                trusted_adapter_tickets.as_ref(),
                &tickets_store,
            )?;
            settings.trusted_adapters = normalized_trusted;
            settings.trusted_adapter_hashes = resolved_hashes;
            // 运行时探测字段不落盘，仅在返回与广播时按真实系统状态填充
            settings.launch_at_login_warning = None;

            let prev_launch_at_login = previous.launch_at_login;
            let next_launch_at_login = settings.launch_at_login;
            db.update_json_setting(SETTINGS_KEY, |raw| {
                let latest_prev = raw
                    .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                    .unwrap_or_else(|| previous.clone());
                // 事务内以最新 gateway_port 为准，避免并发修改端口被本次保存覆盖
                settings.gateway_port = latest_prev.gateway_port.max(1024);
                preserve_capsule_runtime_settings(&mut settings, &latest_prev);
                let json = serde_json::to_string(&settings)?;
                Ok(Some(json))
            })
            .map_err(|e| e.to_string())?;

            // 仅当全部校验与 DB 落库成功后，才触碰 OS 开机自启配置；
            // 若 OS 配置失败，回滚 DB 内的 `launch_at_login` 以保持状态一致。
            if next_launch_at_login != prev_launch_at_login {
                if let Err(err) = host.set_launch_at_login(next_launch_at_login) {
                    let _ = db.update_json_setting(SETTINGS_KEY, |raw| {
                        let mut cur = raw
                            .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                            .unwrap_or_else(|| settings.clone());
                        cur.launch_at_login = prev_launch_at_login;
                        Ok(Some(serde_json::to_string(&cur)?))
                    });
                    return Err(err);
                }
            }
            close_to_tray_cached
                .store(settings.close_to_tray, std::sync::atomic::Ordering::Relaxed);
            let resolved_locale = crate::i18n::resolve_locale(&settings.locale);
            settings.launch_at_login_warning = crate::i18n::localize_launch_at_login_warning(
                resolved_locale,
                host.inspect_launch_at_login_warning(settings.launch_at_login),
            );
            crate::platform::sync_custom_client_paths(&settings.custom_client_paths);
            crate::platform::sync_trusted_client_paths(&settings.trusted_client_paths);
            crate::platform::sync_trusted_client_path_hashes(&settings.trusted_client_path_hashes);
            let _ = db.apply_log_retention(
                settings.log_archive_after_days,
                settings.log_max_active_count,
            );
            let prev_capsule_enabled = previous.capsule_enabled;
            let prev_capsule_exclude = previous.capsule_exclude_from_capture;
            let _ = app_for_emit.emit("qwitch://settings-updated", &settings);
            let _ = app_for_emit.emit("qwitch://logs-updated", ());
            gateway_for_cockpit.set_passive_refresh_enabled(
                settings.quota_alert_enabled || settings.capsule_enabled,
            );
            gateway_for_cockpit.notify_cockpit_changed();
            // 原生托盘菜单不在 WebView 内，语言切换后需主动重建（内部会调度到主线程）。
            if locale_changed {
                crate::refresh_tray_locale(&app_for_emit, &next_locale);
            }
            Ok((settings, prev_capsule_enabled, prev_capsule_exclude))
        })
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))??;

    if settings.capsule_enabled != prev_capsule_enabled {
        let app_c = app.clone();
        let settings_c = settings.clone();
        let _ = app.run_on_main_thread(move || {
            if settings_c.capsule_enabled {
                let _ = crate::capsule::ensure_capsule_open(&app_c, &settings_c);
            } else {
                crate::capsule::destroy_capsule(&app_c);
            }
        });
        // 托盘菜单按胶囊启用状态显隐入口，启用开关变化后需重建。
        crate::refresh_tray_locale(&app, &settings.locale);
    } else if settings.capsule_exclude_from_capture != prev_capsule_exclude {
        crate::capsule::apply_capsule_content_protection(
            &app,
            settings.capsule_exclude_from_capture,
        );
    }
    Ok(settings)
}

#[tauri::command]
pub async fn detect_client_status(
    state: State<'_, AppState>,
    tool_id: String,
) -> Result<ClientHostStatus, String> {
    let settings = load_app_settings(&state.db);
    let host = Arc::clone(&state.host);
    tokio::task::spawn_blocking(move || {
        let (executable_path, detected_untrusted_path) =
            resolve_client_status_paths(host.as_ref(), &settings, &tool_id);
        let executable_path = executable_path.map(|p| p.to_string_lossy().to_string());
        let detected_untrusted_path =
            detected_untrusted_path.map(|p| p.to_string_lossy().to_string());
        let config_dir = host
            .client_config_dir(&tool_id)
            .ok()
            .map(|p| p.to_string_lossy().to_string());
        let running_state = host
            .client_running_state(&tool_id)
            .map_err(|e| e.to_string())?;

        Ok(ClientHostStatus {
            tool_id,
            executable_path,
            detected_untrusted_path,
            config_dir,
            is_running: running_state.is_running_conservative(),
            running_state,
        })
    })
    .await
    .map_err(|e| format!("ERR_CLIENT_STATUS_PROBE_FAILED|{e}"))?
}

/// 批量探测多个工具客户端的运行状态。
///
/// 前端轮询会对每个可切换工具各发一次 `detect_client_status`，后端每次都会
/// spawn `ps`/`pgrep`；这里改为一次进程快照判定全部工具，显著降低轮询开销。
#[tauri::command]
pub async fn detect_client_status_batch(
    state: State<'_, AppState>,
    tool_ids: Vec<String>,
) -> Result<Vec<ClientHostStatus>, String> {
    let settings = load_app_settings(&state.db);
    let host = Arc::clone(&state.host);
    tokio::task::spawn_blocking(move || {
        let states = host
            .running_client_states(&tool_ids)
            .map_err(|e| e.to_string())?;
        Ok(tool_ids
            .into_iter()
            .map(|tool_id| {
                let (executable_path, detected_untrusted_path) =
                    resolve_client_status_paths(host.as_ref(), &settings, &tool_id);
                let executable_path = executable_path.map(|p| p.to_string_lossy().to_string());
                let detected_untrusted_path =
                    detected_untrusted_path.map(|p| p.to_string_lossy().to_string());
                let config_dir = host
                    .client_config_dir(&tool_id)
                    .ok()
                    .map(|p| p.to_string_lossy().to_string());
                let running_state = states
                    .get(&tool_id)
                    .copied()
                    .unwrap_or(crate::platform::RunningState::Stopped);
                ClientHostStatus {
                    tool_id,
                    executable_path,
                    detected_untrusted_path,
                    config_dir,
                    is_running: running_state.is_running_conservative(),
                    running_state,
                }
            })
            .collect())
    })
    .await
    .map_err(|e| format!("ERR_CLIENT_STATUS_PROBE_FAILED|{e}"))?
}

/// 校正“本机使用中”标记：纯本地只读探测各工具客户端当前真实登录账号，
/// 与本库账号比对后更新 is_active_on_client（读不到真实 uid 的工具跳过，绝不误清；禁止联网或拉起外部解密进程）。
#[tauri::command]
pub async fn reconcile_active_accounts(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if state.switching_in_progress.load(Ordering::SeqCst) || super::is_migration_frozen(&state.db) {
        return Ok(());
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let prev_ms = state.last_reconcile_ms.load(Ordering::Relaxed);
    if now_ms.saturating_sub(prev_ms) < 3_000 {
        return Ok(());
    }
    if state
        .last_reconcile_ms
        .compare_exchange(prev_ms, now_ms, Ordering::SeqCst, Ordering::Relaxed)
        .is_err()
    {
        return Ok(());
    }

    let host = Arc::clone(&state.host);
    let adapters = super::tool_adapter_map(&state);
    let candidates: Vec<(String, Arc<dyn ToolAdapter>)> = adapters
        .iter()
        .filter(|(tool_id, adapter)| {
            // 停用/移除的插件不得再触发本机活跃态扫描（外部插件会拉起子进程）。
            crate::plugins::registry::global_is_plugin_enabled(tool_id)
                && adapter
                    .manifest()
                    .capabilities
                    .auth_methods
                    .contains(&AuthMethod::LocalImport)
        })
        .map(|(k, v)| (k.clone(), Arc::clone(v)))
        .collect();

    let (detected, logged_out): (Vec<(String, Vec<String>)>, Vec<String>) =
        tokio::task::spawn_blocking(move || {
            let mut detected = Vec::new();
            let mut logged_out = Vec::new();
            for (tool_id, adapter) in candidates {
                let uids = adapter.detect_local_active_uids(host.as_ref());
                if !uids.is_empty() {
                    detected.push((tool_id, uids));
                } else if adapter.detect_local_logged_out(host.as_ref()) == Some(true) {
                    // 客户端明确登出：必须在下一轮把「本机使用中」清掉，
                    // 否则卡片会停在既不能关联本机、也不能切号的死胡同
                    logged_out.push(tool_id);
                }
            }
            (detected, logged_out)
        })
        .await
        .map_err(|e| format!("ERR_ACTIVE_ACCOUNT_PROBE_FAILED|{e}"))?;

    for (tool_id, uids) in detected {
        let valid_uids: Vec<&str> = uids
            .iter()
            .map(|u| u.trim())
            .filter(|u| !u.is_empty() && !crate::domain::CredentialEnvelope::is_fallback_uid(u))
            .collect();
        if valid_uids.is_empty() {
            continue;
        }
        let _backup_read_guard = state.backup_rwlock.read().await;
        if state.switching_in_progress.load(Ordering::SeqCst)
            || super::is_migration_frozen(&state.db)
        {
            return Ok(());
        }
        let current_active = state.db.get_active_account_id(&tool_id).ok().flatten();
        let mut matched_id: Option<String> = None;
        let mut saw_err = false;
        for uid in valid_uids {
            match state
                .db
                .find_account_id_by_uid(&state.master_key, &tool_id, uid)
            {
                Ok(Some((id, _))) => {
                    matched_id = Some(id);
                    break;
                }
                Ok(None) => {}
                Err(_) => saw_err = true,
            }
        }
        if let Some(id) = matched_id {
            if current_active.as_deref() != Some(id.as_str())
                && state.db.set_active_on_client(&tool_id, &id).is_ok()
            {
                let _ = app.emit("qwitch://account-updated", &id);
            }
            if let Some(adapter) = super::tool_adapter(&state, &tool_id) {
                let lock = state.gateway.refresh_lock_for(&id);
                let _guard = lock.lock().await;
                if state.switching_in_progress.load(Ordering::SeqCst) {
                    return Ok(());
                }
                if sync_active_local_credential_if_fresher(
                    &state.db,
                    &state.master_key,
                    &state.host,
                    &adapter,
                    &id,
                )
                .await
                {
                    let _ = app.emit("qwitch://account-updated", &id);
                    let _ = app.emit("qwitch://logs-updated", ());
                }
            }
        } else if !saw_err {
            if let Ok(cleared) = state.db.clear_active_on_client(&tool_id) {
                if cleared > 0 {
                    let _ = app.emit("qwitch://account-updated", &tool_id);
                }
            }
        }
    }

    // 客户端明确登出的工具：清掉遗留的「本机使用中」，让「关联本机 / 切至桌面端」重新出现
    for tool_id in logged_out {
        let _backup_read_guard = state.backup_rwlock.read().await;
        if state.switching_in_progress.load(Ordering::SeqCst)
            || super::is_migration_frozen(&state.db)
        {
            return Ok(());
        }
        if let Ok(cleared) = state.db.clear_active_on_client(&tool_id) {
            if cleared > 0 {
                let _ = state.db.append_action_log_keyed(
                    None,
                    &tool_id,
                    "reconcile",
                    "success",
                    None,
                    &format!("ERR_SETTINGS_CLIENT_LOGGED_OUT|{tool_id} / {cleared}"),
                    Some("log.msg.settings.clientLoggedOut"),
                    Some(&crate::storage::log_params(&[
                        ("toolId", &tool_id),
                        ("count", &cleared.to_string()),
                    ])),
                );
                let _ = app.emit("qwitch://account-updated", &tool_id);
            }
        }
    }
    Ok(())
}

/// 读取 Trae 账号快照里的原始 device_id（非脱敏），用于判断是否为隔离设备身份。
fn trae_snapshot_device_id(env: &CredentialEnvelope) -> Option<String> {
    let CredentialPayload::LocalSnapshot { files } = &env.payload else {
        return None;
    };
    let b64 = files.get("trae_device.json")?;
    let bytes = BASE64.decode(b64).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    value
        .get("device_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 保活同步时，若账号保存的设备身份与本机当前设备不同，则保留账号自身的设备身份，
/// 仅让 token 采用本机最新值。
pub(crate) fn preserve_isolated_trae_device_identity(
    stored: &CredentialEnvelope,
    incoming: &mut CredentialEnvelope,
) {
    let (Some(stored_dev), Some(incoming_dev)) = (
        trae_snapshot_device_id(stored),
        trae_snapshot_device_id(incoming),
    ) else {
        // 两侧有一侧读不到 device_id 就无法比对，保护会静默跳过：本机设备身份可能就此
        // 覆盖掉隔离设备的身份，导致多设备签到静默失效。必须留痕，不能无声返回。
        eprintln!(
            "Qwitch 账号 {} 保活同步未能比对设备身份（库内 device_id={}，本机 device_id={}），隔离设备身份保护已跳过",
            stored.uid,
            trae_snapshot_device_id(stored).is_some(),
            trae_snapshot_device_id(incoming).is_some()
        );
        return;
    };
    if stored_dev == incoming_dev {
        return;
    }
    let CredentialPayload::LocalSnapshot {
        files: stored_files,
    } = &stored.payload
    else {
        eprintln!(
            "Qwitch 账号 {} 库内凭据不是本机快照形态，隔离设备身份保护已跳过（device_id {} != {}）",
            stored.uid, stored_dev, incoming_dev
        );
        return;
    };
    let Some(device_blob) = stored_files.get("trae_device.json").cloned() else {
        eprintln!(
            "Qwitch 账号 {} 库内快照缺少 trae_device.json，隔离设备身份保护已跳过（device_id {} != {}）",
            stored.uid, stored_dev, incoming_dev
        );
        return;
    };
    if let CredentialPayload::LocalSnapshot {
        files: incoming_files,
    } = &mut incoming.payload
    {
        incoming_files.insert("trae_device.json".to_string(), device_blob);
    }
}

fn decode_jwt_exp_ms(token: &str) -> Option<i64> {
    let payload_b64 = token.split('.').nth(1)?;
    let bytes = BASE64_URL.decode(payload_b64.as_bytes()).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let exp = v.get("exp").and_then(|x| x.as_i64())?;
    Some(if exp < 10_000_000_000 {
        exp.saturating_mul(1000)
    } else {
        exp
    })
}

fn credential_expires_at_ms(cred: &CredentialEnvelope) -> Option<i64> {
    match &cred.payload {
        CredentialPayload::Token {
            access_token,
            expires_at,
            ..
        } => expires_at
            .map(|e| {
                if e < 10_000_000_000 {
                    e.saturating_mul(1000)
                } else {
                    e
                }
            })
            .or_else(|| decode_jwt_exp_ms(access_token)),
        CredentialPayload::LocalSnapshot { files } => {
            use base64::engine::general_purpose::STANDARD as BASE64;
            if let Some(raw_exp) = files.get("decrypted_expires_at.txt") {
                if let Some(exp) = BASE64
                    .decode(raw_exp)
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .and_then(|s| s.trim().parse::<i64>().ok())
                {
                    return Some(if exp < 10_000_000_000 {
                        exp.saturating_mul(1000)
                    } else {
                        exp
                    });
                }
            }
            let raw = files.get("decrypted_token.txt")?;
            let bytes = BASE64.decode(raw).ok()?;
            let tok = std::str::from_utf8(&bytes).ok()?;
            decode_jwt_exp_ms(tok)
        }
        CredentialPayload::Cookies { .. } => None,
    }
}

fn access_token_hint(cred: &CredentialEnvelope) -> Option<String> {
    match &cred.payload {
        CredentialPayload::Token { access_token, .. } => {
            (!access_token.trim().is_empty()).then(|| access_token.clone())
        }
        CredentialPayload::LocalSnapshot { files } => files.get("decrypted_token.txt").cloned(),
        CredentialPayload::Cookies { .. } => None,
    }
}

fn should_sync_local_credential(
    status: AccountStatus,
    stored_exp: Option<i64>,
    incoming_exp: Option<i64>,
    stored_tok: Option<&str>,
    incoming_tok: Option<&str>,
    now_ms: i64,
) -> bool {
    if let Some(new_e) = incoming_exp {
        // 绝不用已过期或临近过期的磁盘令牌反向覆盖库内有效凭据
        if new_e <= now_ms + 60_000 {
            return false;
        }
        if let Some(old_e) = stored_exp {
            return new_e > old_e + 60_000
                || (status == AccountStatus::Expired && new_e > now_ms + 60_000);
        }
        return true;
    }

    let token_changed = match (stored_tok, incoming_tok) {
        (Some(old_t), Some(new_t)) => old_t != new_t,
        (None, Some(_)) => true,
        _ => false,
    };
    token_changed
        && (status == AccountStatus::Expired
            || stored_exp.is_none_or(|old_e| old_e <= now_ms + 60_000))
}

/// 当本机活跃客户端里的凭据比 Qwitch 库中记录更新（或账号已标过期）时，
/// 静默将最新凭据回吸写入加密库，避免 CodeArts / 桌面客户端自刷新后 Qwitch 仍误报过期。
pub(crate) async fn sync_active_local_credential_if_fresher(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    host: &Arc<dyn PlatformHost>,
    adapter: &Arc<dyn ToolAdapter>,
    account_id: &str,
) -> bool {
    let Ok((summary, stored_cred)) = db.get_account_credential(master_key, account_id) else {
        return false;
    };
    if summary.status == AccountStatus::Disabled {
        return false;
    }
    if summary.tool_id == "codearts"
        && match &stored_cred.payload {
            // Token 形态：独立 OAuth 标记在 extra
            CredentialPayload::Token { extra, .. } => {
                extra.get("codearts_mode").map(String::as_str) == Some("isolated_oauth")
            }
            // LocalSnapshot 形态：独立 OAuth 标记是快照内的 marker 文件
            // （此前只排除 Token 形态，隔离账号被保活回吸成本机会话）
            CredentialPayload::LocalSnapshot { files, .. } => {
                files.contains_key("isolated_oauth.json")
            }
            _ => false,
        }
    {
        return false;
    }

    let now_ms = chrono::Utc::now().timestamp_millis();
    let stored_exp = credential_expires_at_ms(&stored_cred);
    let near_expiry = stored_exp.is_some_and(|exp| exp - now_ms <= 65 * 60 * 1000);
    if summary.status != AccountStatus::Expired && !near_expiry {
        return false;
    }

    let Ok(incoming) = adapter.import_from_local(host.as_ref()).await else {
        return false;
    };
    let stored_real = !stored_cred.uid.trim().is_empty()
        && !CredentialEnvelope::is_fallback_uid(&stored_cred.uid);
    let incoming_real =
        !incoming.uid.trim().is_empty() && !CredentialEnvelope::is_fallback_uid(&incoming.uid);
    if stored_real {
        if !incoming_real {
            return false;
        }
        if stored_cred.uid != incoming.uid {
            let active_uids = adapter.detect_local_active_uids(host.as_ref());
            let both_match = active_uids.iter().any(|u| u == &stored_cred.uid)
                && active_uids.iter().any(|u| u == &incoming.uid);
            if !both_match {
                return false;
            }
        }
    }

    let incoming_exp = credential_expires_at_ms(&incoming);
    let stored_tok = access_token_hint(&stored_cred);
    let incoming_tok = access_token_hint(&incoming);
    if !should_sync_local_credential(
        summary.status,
        stored_exp,
        incoming_exp,
        stored_tok.as_deref(),
        incoming_tok.as_deref(),
        now_ms,
    ) {
        return false;
    }

    let mut merged = stored_cred.merge_from(&incoming);
    // 次级 UID 账号（如龙虾旧 yid、MiniMax userID、Qoder sqlite_uid）保活回写后仍锚定原主键 UID
    if stored_real {
        merged.uid = stored_cred.uid.clone();
    }

    // Trae 的「隔离设备 profile」账号设备身份随凭据保存；本机保活同步只应刷新 token，
    // 不能用本机当前设备身份覆盖掉导入的外部设备身份，否则多设备签到会静默失效。
    if matches!(summary.tool_id.as_str(), "trae" | "trae_cn") {
        preserve_isolated_trae_device_identity(&stored_cred, &mut merged);
    }

    if db
        .bind_account_credential(master_key, account_id, None, &merged)
        .is_ok()
    {
        let _ = db.append_action_log_keyed(
            Some(account_id),
            &summary.tool_id,
            "keepalive",
            "success",
            None,
            &format!("ERR_SETTINGS_SYNCED_FROM_CLIENT|{}", summary.label),
            Some("log.msg.keepalive.syncedFromClient"),
            Some(&crate::storage::log_params(&[("label", &summary.label)])),
        );
        return true;
    }
    false
}

#[cfg(test)]
mod plugin_trust_ticket_tests {
    use super::super::{
        consume_plugin_trust_ticket, issue_plugin_trust_ticket, PluginTrustTicketMap,
        PLUGIN_TRUST_TICKET_TTL_MS,
    };
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[test]
    fn ticket_is_single_use_and_bound_to_adapter_id_and_hash() {
        let store: Mutex<PluginTrustTicketMap> = Mutex::new(HashMap::new());
        let ticket = issue_plugin_trust_ticket(&store, "my_plugin", "hash_v1");

        // 错配 adapter id 无效
        assert!(consume_plugin_trust_ticket(&store, "other_plugin", &ticket, "hash_v1").is_err());
        // 错配票据无效
        assert!(consume_plugin_trust_ticket(&store, "my_plugin", "bogus", "hash_v1").is_err());
        // 正确票据首次消费成功
        consume_plugin_trust_ticket(&store, "my_plugin", &ticket, "hash_v1")
            .expect("first consume");
        // 二次消费失败（一次性）
        assert!(
            consume_plugin_trust_ticket(&store, "my_plugin", &ticket, "hash_v1").is_err(),
            "票据必须一次性，重放应被拒绝"
        );

        // 审批后内容哈希变更必须拒绝并销毁原票据
        let ticket2 = issue_plugin_trust_ticket(&store, "my_plugin", "hash_v1");
        assert!(
            consume_plugin_trust_ticket(&store, "my_plugin", &ticket2, "hash_tampered").is_err()
        );
        assert!(consume_plugin_trust_ticket(&store, "my_plugin", &ticket2, "hash_v1").is_err());
    }

    #[test]
    fn reissuing_invalidates_previous_ticket() {
        let store: Mutex<PluginTrustTicketMap> = Mutex::new(HashMap::new());
        let first = issue_plugin_trust_ticket(&store, "p1", "h1");
        let second = issue_plugin_trust_ticket(&store, "p1", "h1");
        assert_ne!(first, second);
        assert!(consume_plugin_trust_ticket(&store, "p1", &first, "h1").is_err());
        consume_plugin_trust_ticket(&store, "p1", &second, "h1").expect("latest ticket valid");
    }

    #[test]
    fn expired_ticket_is_rejected() {
        let store: Mutex<PluginTrustTicketMap> = Mutex::new(HashMap::new());
        let ticket = issue_plugin_trust_ticket(&store, "p2", "h2");
        // 手动把签发时间回拨到超过 TTL
        {
            let mut map = store.lock().unwrap();
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64;
            map.insert(
                "p2".to_string(),
                (
                    ticket.clone(),
                    "h2".to_string(),
                    now - PLUGIN_TRUST_TICKET_TTL_MS - 1_000,
                ),
            );
        }
        assert!(consume_plugin_trust_ticket(&store, "p2", &ticket, "h2").is_err());
    }

    #[test]
    fn missing_ticket_is_rejected() {
        let store: Mutex<PluginTrustTicketMap> = Mutex::new(HashMap::new());
        assert!(consume_plugin_trust_ticket(&store, "never_issued", "x", "h").is_err());
    }

    #[test]
    fn re_signing_changed_plugin_requires_fresh_ticket() {
        use super::resolve_trusted_adapters_and_hashes;
        use crate::domain::AppSettingsDto;

        let store: Mutex<PluginTrustTicketMap> = Mutex::new(HashMap::new());
        let previous = AppSettingsDto {
            trusted_adapters: vec!["ext_demo".to_string()],
            trusted_adapter_hashes: HashMap::from([(
                "ext_demo".to_string(),
                "old_hash".to_string(),
            )]),
            ..Default::default()
        };
        let disk_hashes = HashMap::from([("ext_demo".to_string(), "new_hash".to_string())]);

        // 无关设置保存（未传新哈希或传回旧哈希）：保留旧哈希，无需票据
        let (trusted_keep, hashes_keep) = resolve_trusted_adapters_and_hashes(
            &previous,
            &["ext_demo".to_string()],
            &HashMap::new(),
            &disk_hashes,
            None,
            &store,
        )
        .expect("unrelated save should keep pinned hash without ticket");
        assert_eq!(trusted_keep, vec!["ext_demo".to_string()]);
        assert_eq!(
            hashes_keep.get("ext_demo").map(String::as_str),
            Some("old_hash")
        );

        // 插件内容被修改，试图静默重签为 new_hash 且不带票据：必须拒绝
        let req_new = HashMap::from([("ext_demo".to_string(), "new_hash".to_string())]);
        let err = resolve_trusted_adapters_and_hashes(
            &previous,
            &["ext_demo".to_string()],
            &req_new,
            &disk_hashes,
            None,
            &store,
        )
        .expect_err("resigning modified plugin without ticket must be rejected");
        assert!(err.contains("ERR_PLUGIN_TRUST_REQUIRED"));

        // 签发并携带原生确认票据后允许重签为 new_hash，且票据一次性消费
        let ticket = issue_plugin_trust_ticket(&store, "ext_demo", "new_hash");
        let tickets = HashMap::from([("ext_demo".to_string(), ticket)]);
        let (_, hashes_resigned) = resolve_trusted_adapters_and_hashes(
            &previous,
            &["ext_demo".to_string()],
            &req_new,
            &disk_hashes,
            Some(&tickets),
            &store,
        )
        .expect("resigning with valid ticket should succeed");
        assert_eq!(
            hashes_resigned.get("ext_demo").map(String::as_str),
            Some("new_hash")
        );
        // 重放同一票据失败
        assert!(resolve_trusted_adapters_and_hashes(
            &previous,
            &["ext_demo".to_string()],
            &req_new,
            &disk_hashes,
            Some(&tickets),
            &store,
        )
        .is_err());
    }

    #[test]
    fn reserved_builtin_ids_cannot_be_trusted() {
        use super::resolve_trusted_adapters_and_hashes;
        use crate::domain::AppSettingsDto;

        let store: Mutex<PluginTrustTicketMap> = Mutex::new(HashMap::new());
        let previous = AppSettingsDto::default();
        for provider in crate::providers::all() {
            for id in std::iter::once(provider.id).chain(provider.aliases.iter().copied()) {
                let err = resolve_trusted_adapters_and_hashes(
                    &previous,
                    &[id.to_string()],
                    &HashMap::new(),
                    &HashMap::new(),
                    None,
                    &store,
                )
                .expect_err("内置厂商 ID 不得被信任");
                assert!(
                    err.contains("ERR_PLUGIN_ID_INVALID_FOR_TRUST"),
                    "{id}: {err}"
                );
            }
        }
    }
}

#[cfg(test)]
mod trae_device_identity_tests {
    use super::preserve_isolated_trae_device_identity;
    use crate::domain::{CredentialEnvelope, CredentialPayload};
    use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
    use std::collections::HashMap;

    fn env_with_device(device_id: &str) -> CredentialEnvelope {
        let mut files = HashMap::new();
        files.insert(
            "trae_device.json".to_string(),
            BASE64.encode(
                serde_json::to_vec(&serde_json::json!({
                    "device_id": device_id,
                    "device_type": "mac"
                }))
                .unwrap(),
            ),
        );
        CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        }
    }

    fn device_id_of(env: &CredentialEnvelope) -> String {
        let CredentialPayload::LocalSnapshot { files } = &env.payload else {
            panic!("expected snapshot");
        };
        let bytes = BASE64
            .decode(files.get("trae_device.json").expect("device snapshot"))
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        value
            .get("device_id")
            .and_then(|v| v.as_str())
            .unwrap()
            .to_string()
    }

    #[test]
    fn keepalive_sync_preserves_isolated_device_identity() {
        let stored = env_with_device("11100022233344");
        let mut incoming = env_with_device("93900972767536");
        preserve_isolated_trae_device_identity(&stored, &mut incoming);
        assert_eq!(device_id_of(&incoming), "11100022233344");
    }

    #[test]
    fn keepalive_sync_keeps_local_identity_when_same_device() {
        let stored = env_with_device("93900972767536");
        let mut incoming = env_with_device("93900972767536");
        preserve_isolated_trae_device_identity(&stored, &mut incoming);
        assert_eq!(device_id_of(&incoming), "93900972767536");
    }
}

#[cfg(test)]
mod client_path_trust_tests {
    use super::{resolve_trusted_client_paths, ClientPathTrustStatus};
    use crate::commands::{
        client_path_trust_binding, consume_client_path_trust_ticket,
        issue_client_path_trust_ticket, ClientPathTrustTicketMap,
    };
    use crate::domain::AppSettingsDto;
    use std::collections::HashMap;
    use std::sync::Mutex;

    const CANONICAL: &str = "D:\\Apps\\WorkBuddy\\WorkBuddy.exe";

    fn previous_with(path: &str, trusted: Option<&str>) -> AppSettingsDto {
        let mut settings = AppSettingsDto::default();
        if !path.is_empty() {
            settings
                .custom_client_paths
                .insert("workbuddy".into(), path.into());
        }
        if let Some(trusted_path) = trusted {
            settings
                .trusted_client_paths
                .insert("workbuddy".into(), trusted_path.into());
            settings
                .trusted_client_path_hashes
                .insert("workbuddy".into(), "fp_v1".into());
        }
        settings
    }

    fn needs_trust() -> ClientPathTrustStatus {
        ClientPathTrustStatus::NeedsTrust {
            canonical: CANONICAL.into(),
            fingerprint: "fp_v1".into(),
        }
    }

    #[test]
    fn whitelisted_root_path_needs_no_ticket_and_clears_stale_trust() {
        let store: Mutex<ClientPathTrustTicketMap> = Mutex::new(HashMap::new());
        let previous = previous_with("", Some("D:\\old\\WorkBuddy.exe"));
        let requested = HashMap::from([(
            "workbuddy".to_string(),
            "C:\\Program Files\\WorkBuddy\\WorkBuddy.exe".to_string(),
        )]);
        let (resolved, resolved_hashes) =
            resolve_trusted_client_paths(&previous, &requested, None, &store, |_, _| {
                Ok(ClientPathTrustStatus::TrustedRoot)
            })
            .unwrap();
        assert!(resolved.is_empty(), "白名单内路径不应留下信任条目");
        assert!(resolved_hashes.is_empty());
    }

    #[test]
    fn non_whitelisted_path_requires_ticket_and_is_carried_once_trusted() {
        let store: Mutex<ClientPathTrustTicketMap> = Mutex::new(HashMap::new());
        let previous = AppSettingsDto::default();
        let requested = HashMap::from([("workbuddy".to_string(), CANONICAL.to_string())]);

        // 无票据：拒绝并给出明确的需信任错误码
        let err = resolve_trusted_client_paths(&previous, &requested, None, &store, |_, _| {
            Ok(needs_trust())
        })
        .unwrap_err();
        assert!(err.starts_with("ERR_CLIENT_PATH_TRUST_REQUIRED"), "{err}");

        // 有效票据：消费成功并写入规范化路径
        let ticket = issue_client_path_trust_ticket(
            &store,
            "workbuddy",
            &client_path_trust_binding(CANONICAL, "fp_v1"),
        );
        let tickets = HashMap::from([("workbuddy".to_string(), ticket)]);
        let (resolved, resolved_hashes) =
            resolve_trusted_client_paths(&previous, &requested, Some(&tickets), &store, |_, _| {
                Ok(needs_trust())
            })
            .unwrap();
        assert_eq!(
            resolved.get("workbuddy").map(String::as_str),
            Some(CANONICAL)
        );
        assert_eq!(
            resolved_hashes.get("workbuddy").map(String::as_str),
            Some("fp_v1")
        );

        // 路径未变更的后续保存：沿用已信任条目与哈希，不重新检查、不要求票据
        let previous_saved = previous_with(CANONICAL, Some(CANONICAL));
        let (resolved_again, resolved_hashes_again) =
            resolve_trusted_client_paths(&previous_saved, &requested, None, &store, |_, _| {
                panic!("未变更的自定义路径不应重新校验或要求弹窗")
            })
            .unwrap();
        assert_eq!(
            resolved_again.get("workbuddy").map(String::as_str),
            Some(CANONICAL)
        );
        assert_eq!(
            resolved_hashes_again.get("workbuddy").map(String::as_str),
            Some("fp_v1")
        );
    }

    #[test]
    fn tampered_file_between_confirm_and_save_is_rejected() {
        let store: Mutex<ClientPathTrustTicketMap> = Mutex::new(HashMap::new());
        let previous = AppSettingsDto::default();
        let requested = HashMap::from([("workbuddy".to_string(), CANONICAL.to_string())]);
        let ticket = issue_client_path_trust_ticket(
            &store,
            "workbuddy",
            &client_path_trust_binding(CANONICAL, "fp_old"),
        );
        let tickets = HashMap::from([("workbuddy".to_string(), ticket)]);
        let err =
            resolve_trusted_client_paths(&previous, &requested, Some(&tickets), &store, |_, _| {
                Ok(ClientPathTrustStatus::NeedsTrust {
                    canonical: CANONICAL.into(),
                    fingerprint: "fp_new".into(),
                })
            })
            .unwrap_err();
        assert!(err.starts_with("ERR_CLIENT_PATH_TRUST_CHANGED"), "{err}");
        // 绑定不一致后票据已销毁，不能重放
        assert!(consume_client_path_trust_ticket(
            &store,
            "workbuddy",
            &tickets["workbuddy"],
            &client_path_trust_binding(CANONICAL, "fp_new")
        )
        .is_err());
    }

    #[test]
    fn clearing_path_drops_trust_entry_without_validation() {
        let store: Mutex<ClientPathTrustTicketMap> = Mutex::new(HashMap::new());
        let previous = previous_with(CANONICAL, Some(CANONICAL));
        let requested = HashMap::from([("workbuddy".to_string(), "   ".to_string())]);
        let (resolved, resolved_hashes) =
            resolve_trusted_client_paths(&previous, &requested, None, &store, |_, _| {
                panic!("空路径不应触发校验")
            })
            .unwrap();
        assert!(resolved.is_empty());
        assert!(resolved_hashes.is_empty());
    }

    #[test]
    fn legacy_trusted_paths_without_hash_are_backfilled_once() {
        let mut settings = AppSettingsDto::default();
        settings
            .trusted_client_paths
            .insert("workbuddy".into(), CANONICAL.into());
        settings
            .trusted_client_paths
            .insert("trae_cn".into(), "D:\\Missing\\Trae.exe".into());
        settings
            .trusted_client_paths
            .insert("qoder_cn".into(), "D:\\Apps\\Qoder.exe".into());
        settings
            .trusted_client_path_hashes
            .insert("qoder_cn".into(), "fp_existing".into());

        let filled = super::collect_missing_trusted_hashes(&settings, |path| {
            if path == CANONICAL {
                Some("fp_backfilled".into())
            } else {
                None
            }
        });
        assert_eq!(
            filled.get("workbuddy").map(String::as_str),
            Some("fp_backfilled")
        );
        assert!(!filled.contains_key("trae_cn"), "文件缺失时不伪造指纹");
        assert!(!filled.contains_key("qoder_cn"), "已有指纹的条目不重复补录");
    }

    #[test]
    fn client_path_ticket_is_single_use_and_bound_to_tool() {
        let store: Mutex<ClientPathTrustTicketMap> = Mutex::new(HashMap::new());
        let binding = client_path_trust_binding(CANONICAL, "fp_v1");
        let ticket = issue_client_path_trust_ticket(&store, "workbuddy", &binding);

        // 错配工具无效
        assert!(consume_client_path_trust_ticket(&store, "trae_cn", &ticket, &binding).is_err());
        // 首次消费成功
        consume_client_path_trust_ticket(&store, "workbuddy", &ticket, &binding)
            .expect("first consume");
        // 二次消费失败（一次性）
        assert!(
            consume_client_path_trust_ticket(&store, "workbuddy", &ticket, &binding).is_err(),
            "票据必须一次性，重放应被拒绝"
        );
    }

    #[test]
    fn unchanged_path_with_fresh_ticket_updates_hash_instead_of_deadlocking() {
        let store: Mutex<ClientPathTrustTicketMap> = Mutex::new(HashMap::new());
        let mut previous = previous_with(CANONICAL, Some(CANONICAL));
        previous
            .trusted_client_path_hashes
            .insert("workbuddy".to_string(), "fp_old".to_string());
        let requested = HashMap::from([("workbuddy".to_string(), CANONICAL.to_string())]);
        let ticket = issue_client_path_trust_ticket(
            &store,
            "workbuddy",
            &client_path_trust_binding(CANONICAL, "fp_new"),
        );
        let tickets = HashMap::from([("workbuddy".to_string(), ticket)]);
        let (resolved, resolved_hashes) =
            resolve_trusted_client_paths(&previous, &requested, Some(&tickets), &store, |_, _| {
                Ok(ClientPathTrustStatus::NeedsTrust {
                    canonical: CANONICAL.into(),
                    fingerprint: "fp_new".into(),
                })
            })
            .unwrap();
        assert_eq!(
            resolved.get("workbuddy").map(String::as_str),
            Some(CANONICAL)
        );
        assert_eq!(
            resolved_hashes.get("workbuddy").map(String::as_str),
            Some("fp_new")
        );
    }
}

#[cfg(test)]
mod local_sync_tests {
    use super::*;

    #[test]
    fn should_sync_local_credential_rejects_expired_or_older_disk_tokens() {
        let now_ms = 2_000_000_000_000i64;
        let fresh_exp = now_ms + 30 * 60_000;
        let fresher_exp = now_ms + 120 * 60_000;
        let older_exp = now_ms + 10 * 60_000;
        let expired_exp = now_ms - 60_000;

        // 即使 token 字符串不同，磁盘是已过期或更旧令牌时也绝不回吸
        assert!(!should_sync_local_credential(
            AccountStatus::Active,
            Some(fresh_exp),
            Some(expired_exp),
            Some("tok-new"),
            Some("tok-old"),
            now_ms,
        ));
        assert!(!should_sync_local_credential(
            AccountStatus::Active,
            Some(fresh_exp),
            Some(older_exp),
            Some("tok-new"),
            Some("tok-older"),
            now_ms,
        ));
        assert!(!should_sync_local_credential(
            AccountStatus::Expired,
            Some(fresh_exp),
            Some(expired_exp),
            Some("tok-new"),
            Some("tok-old"),
            now_ms,
        ));

        // 磁盘令牌未过期且更晚过期时允许回吸
        assert!(should_sync_local_credential(
            AccountStatus::Active,
            Some(fresh_exp),
            Some(fresher_exp),
            Some("tok-old"),
            Some("tok-new"),
            now_ms,
        ));

        // 磁盘无法解析 exp，但库内尚有效时不允许仅因 token_changed 覆盖
        assert!(!should_sync_local_credential(
            AccountStatus::Active,
            Some(fresh_exp),
            None,
            Some("tok-new"),
            Some("tok-opaque"),
            now_ms,
        ));
    }

    #[test]
    fn credential_expires_at_ms_reads_decrypted_expires_at_from_snapshot() {
        use base64::engine::general_purpose::STANDARD as BASE64;
        let mut files = HashMap::new();
        files.insert(
            "decrypted_token.txt".to_string(),
            BASE64.encode(b"opaque-non-jwt"),
        );
        files.insert(
            "decrypted_expires_at.txt".to_string(),
            BASE64.encode(b"1800000000"),
        );
        let cred = CredentialEnvelope {
            tool_id: "qoder_cn".into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        assert_eq!(credential_expires_at_ms(&cred), Some(1_800_000_000_000));
    }
}

#[cfg(test)]
mod capsule_runtime_settings_tests {
    use super::preserve_capsule_runtime_settings;
    use crate::domain::{AppSettingsDto, CapsuleWindowPos};

    #[test]
    fn unrelated_settings_save_preserves_capsule_pin_and_position() {
        let latest_prev = AppSettingsDto {
            capsule_pinned: true,
            capsule_enabled: true,
            capsule_exclude_from_capture: true,
            capsule_position: Some(CapsuleWindowPos {
                x: 12,
                y: 34,
                edge_docked: Some("left".into()),
                monitor_name: Some("Main".into()),
            }),
            ..Default::default()
        };

        let mut incoming = AppSettingsDto {
            theme: "dark".into(),
            capsule_pinned: false,
            capsule_position: Some(CapsuleWindowPos {
                x: 999,
                y: 888,
                edge_docked: None,
                monitor_name: None,
            }),
            ..Default::default()
        };

        preserve_capsule_runtime_settings(&mut incoming, &latest_prev);

        assert!(incoming.capsule_pinned);
        let pos = incoming
            .capsule_position
            .as_ref()
            .expect("position preserved");
        assert_eq!((pos.x, pos.y), (12, 34));
        assert_eq!(pos.edge_docked.as_deref(), Some("left"));
        // 其余胶囊设置仍由设置页 / 胶囊命令正常写入，不应被本函数拦截
        assert!(!incoming.capsule_enabled);
        assert!(!incoming.capsule_exclude_from_capture);
    }
}
