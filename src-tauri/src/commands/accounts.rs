use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::adapter::AdapterError;
use crate::domain::{AccountStatus, AccountSummary, AuthMethod, QuotaSnapshot, UnifiedErrorCode};
use crate::scheduler::JitterConfig;
use crate::storage::QwitchDatabase;

use super::profile::resolve_import_host;
use super::{load_app_settings, schedule_import_quota_check, AppState};

#[tauri::command]
pub async fn list_accounts(
    state: State<'_, AppState>,
    tool_id: Option<String>,
) -> Result<Vec<AccountSummary>, String> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        db.list_accounts(tool_id.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_ACCOUNTS_LIST_FAILED|{e}"))?
}

/// 单账号增量刷新：供前端在 `qwitch://account-updated` 事件后定向更新单卡，
/// 避免每次事件都全量 `list_accounts` 拉取重渲染整棵账号树。
#[tauri::command]
pub async fn get_account_summary(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<AccountSummary, String> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        db.get_account_summary(&account_id)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_ACCOUNTS_SUMMARY_FAILED|{e}"))?
}

#[tauri::command]
pub async fn import_local_account(
    app: AppHandle,
    state: State<'_, AppState>,
    tool_id: String,
    label: String,
    target_account_id: Option<String>,
    profile_dir: Option<String>,
    device_platform: Option<String>,
) -> Result<AccountSummary, String> {
    if !crate::plugins::global_is_plugin_enabled(&tool_id) {
        return Err(format!("ERR_PLUGIN_DISABLED|{tool_id}"));
    }
    let adapter = super::tool_adapter(&state, &tool_id)
        .ok_or_else(|| format!("ERR_ADAPTER_NOT_REGISTERED|{tool_id}"))?;
    if !adapter
        .manifest()
        .capabilities
        .auth_methods
        .contains(&AuthMethod::LocalImport)
    {
        return Err(format!("ERR_TOOL_LOCAL_IMPORT_UNSUPPORTED|{tool_id}"));
    }

    let is_external_profile = profile_dir
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());

    let base_host = Arc::clone(&state.host);
    let tool_for_resolve = tool_id.clone();
    let profile_for_resolve = profile_dir.clone();
    let (host, _temp_guard) = tokio::task::spawn_blocking(move || {
        resolve_import_host(
            &base_host,
            &tool_for_resolve,
            profile_for_resolve.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("ERR_IMPORT_DIR_PARSE_FAILED|{e}"))??;

    let mut envelope = adapter
        .import_from_local(host.as_ref())
        .await
        .map_err(|e| e.to_string())?;
    drop(_temp_guard);
    if envelope.tool_id != tool_id {
        return Err(format!(
            "ERR_TOOL_ID_MISMATCH|{tool_id} ≠ {}",
            envelope.tool_id
        ));
    }

    // 外部设备 profile：设备身份来自来源设备，因此绝不能再沿用本机探测到的机型/系统版本。
    // 即使同 OS 也一律丢弃宿主机元数据，避免出现「外部 device_id + 本机机型」的矛盾指纹。
    if is_external_profile {
        let current = if cfg!(target_os = "macos") {
            "mac"
        } else if cfg!(target_os = "windows") {
            "win"
        } else {
            "linux"
        };
        let plat = device_platform
            .as_deref()
            .map(str::trim)
            .filter(|p| matches!(*p, "mac" | "win" | "linux"))
            .unwrap_or(current);
        envelope.override_device_platform(plat, true);
    }

    let target_id = target_account_id.filter(|s| !s.trim().is_empty());
    // 若用户从本机重导入一个原本绑定了外部隔离设备 profile 的 Trae 账号，
    // 必须保留其原有的 trae_device.json，避免本机设备身份静默覆盖隔离设备身份。
    if !is_external_profile && matches!(tool_id.as_str(), "trae" | "trae_cn") {
        let existing_cred = if let Some(ref acc_id) = target_id {
            state
                .db
                .get_account_credential(&state.master_key, acc_id)
                .ok()
                .map(|(_, c)| c)
        } else if !envelope.uid.trim().is_empty()
            && !crate::domain::CredentialEnvelope::is_fallback_uid(&envelope.uid)
        {
            state
                .db
                .find_account_id_by_uid(&state.master_key, &tool_id, &envelope.uid)
                .ok()
                .flatten()
                .and_then(|(id, _)| {
                    state
                        .db
                        .get_account_credential(&state.master_key, &id)
                        .ok()
                        .map(|(_, c)| c)
                })
        } else {
            None
        };
        if let Some(existing) = existing_cred {
            crate::commands::preserve_isolated_trae_device_identity(&existing, &mut envelope);
        }
    }
    let summary = if let Some(ref acc_id) = target_id {
        let label_override = (!label.trim().is_empty()).then_some(label.as_str());
        state
            .db
            .bind_account_credential(&state.master_key, acc_id, label_override, &envelope)
            .map_err(|e| e.to_string())?
    } else {
        let label_override = (!label.trim().is_empty()).then_some(label.trim());
        state
            .db
            .upsert_account(&state.master_key, label_override, &envelope)
            .map_err(|e| e.to_string())?
    };

    let cred_for_quota = state
        .db
        .get_account_credential(&state.master_key, &summary.id)
        .map(|(_, env)| env)
        .unwrap_or(envelope);
    schedule_import_quota_check(
        &app,
        &state.db,
        &state.master_key,
        &adapter,
        &summary,
        &cred_for_quota,
        &state.scheduler,
        &state.gateway,
    )
    .await;

    // 仅“真·本机导入”才把该账号标记为本机使用中；外部设备 profile 只是采集设备身份，
    // 并不代表本机客户端当前登录的是它，否则会出现“状态错 / 切号按钮被误禁”。
    if !is_external_profile {
        let _ = state.db.set_active_on_client(&tool_id, &summary.id);
    }

    let (log_msg, log_key) = if target_id.is_some() {
        (
            format!(
                "ERR_ACCOUNT_IMPORT_SNAPSHOT_UPDATED|{} / {}",
                summary.label, summary.uid_masked
            ),
            "log.msg.import.snapshotUpdated",
        )
    } else if is_external_profile {
        (
            format!(
                "ERR_ACCOUNT_IMPORT_EXTERNAL_PROFILE|{} / {}",
                summary.label, summary.uid_masked
            ),
            "log.msg.import.fromExternalProfile",
        )
    } else {
        (
            format!(
                "ERR_ACCOUNT_IMPORT_LOCAL|{} / {}",
                summary.label, summary.uid_masked
            ),
            "log.msg.import.fromLocal",
        )
    };
    let _ = state.db.append_action_log_keyed(
        Some(&summary.id),
        &tool_id,
        "import",
        "success",
        None,
        &log_msg,
        Some(log_key),
        Some(&crate::storage::log_params(&[
            ("label", &summary.label),
            ("uid", &summary.uid_masked),
        ])),
    );
    let _ = app.emit("qwitch://account-updated", &summary.id);
    let _ = app.emit("qwitch://logs-updated", ());
    state
        .db
        .get_account_summary(&summary.id)
        .map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalAccountPreview {
    pub tool_id: String,
    pub uid_masked: String,
    pub display_name: Option<String>,
    pub is_fallback_uid: bool,
    pub matches_target: bool,
    pub matched_account_id: Option<String>,
    pub matched_account_label: Option<String>,
}

/// 只读预检本机客户端当前登录账号，用于「关联本机」前判断归属，
/// 避免用户在错误的卡片上反复触发绑定失败。
#[tauri::command]
pub async fn preview_local_account(
    state: State<'_, AppState>,
    tool_id: String,
    account_id: Option<String>,
    profile_dir: Option<String>,
) -> Result<LocalAccountPreview, String> {
    if !crate::plugins::global_is_plugin_enabled(&tool_id) {
        return Err(format!("ERR_PLUGIN_DISABLED|{tool_id}"));
    }
    let adapter = super::tool_adapter(&state, &tool_id)
        .ok_or_else(|| format!("ERR_ADAPTER_NOT_REGISTERED|{tool_id}"))?;
    if !adapter
        .manifest()
        .capabilities
        .auth_methods
        .contains(&AuthMethod::LocalImport)
    {
        return Err(format!("ERR_TOOL_LOCAL_IMPORT_UNSUPPORTED|{tool_id}"));
    }

    let base_host = Arc::clone(&state.host);
    let tool_for_resolve = tool_id.clone();
    let profile_for_resolve = profile_dir.clone();
    let (host, _temp_guard) = tokio::task::spawn_blocking(move || {
        resolve_import_host(
            &base_host,
            &tool_for_resolve,
            profile_for_resolve.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("ERR_IMPORT_DIR_PARSE_FAILED|{e}"))??;

    let envelope = adapter
        .import_from_local(host.as_ref())
        .await
        .map_err(|e| e.to_string())?;
    drop(_temp_guard);
    let matched = state
        .db
        .find_account_id_by_uid(&state.master_key, &tool_id, &envelope.uid)
        .map_err(|e| e.to_string())?;
    let matches_target = account_id.as_deref().is_some_and(|id| {
        state
            .db
            .get_account_credential(&state.master_key, id)
            .map(|(_, target)| target.uid == envelope.uid)
            .unwrap_or(false)
    });

    Ok(LocalAccountPreview {
        uid_masked: crate::storage::crypto::mask_uid(&envelope.uid),
        is_fallback_uid: crate::domain::CredentialEnvelope::is_fallback_uid(&envelope.uid),
        matches_target,
        matched_account_id: matched.as_ref().map(|(id, _)| id.clone()),
        matched_account_label: matched.map(|(_, label)| label),
        tool_id: envelope.tool_id,
        display_name: envelope.display_name,
    })
}

#[tauri::command]
pub async fn add_account_by_token(
    app: AppHandle,
    state: State<'_, AppState>,
    tool_id: String,
    label: String,
    raw_input: String,
    target_account_id: Option<String>,
) -> Result<AccountSummary, String> {
    if !crate::plugins::global_is_plugin_enabled(&tool_id) {
        return Err(format!("ERR_PLUGIN_DISABLED|{tool_id}"));
    }
    let adapter = super::tool_adapter(&state, &tool_id)
        .ok_or_else(|| format!("ERR_ADAPTER_NOT_REGISTERED|{tool_id}"))?;
    if !adapter
        .manifest()
        .capabilities
        .auth_methods
        .contains(&AuthMethod::TokenPaste)
    {
        return Err(format!("ERR_TOOL_TOKEN_IMPORT_UNSUPPORTED|{tool_id}"));
    }

    let envelope = adapter
        .parse_manual_token(&raw_input)
        .await
        .map_err(|e| e.to_string())?;
    if envelope.tool_id != tool_id {
        return Err(format!(
            "ERR_TOOL_ID_MISMATCH|{tool_id} ≠ {}",
            envelope.tool_id
        ));
    }

    let target_id = target_account_id.filter(|s| !s.trim().is_empty());
    let summary = if let Some(ref acc_id) = target_id {
        let label_override = (!label.trim().is_empty()).then_some(label.as_str());
        state
            .db
            .bind_account_credential(&state.master_key, acc_id, label_override, &envelope)
            .map_err(|e| e.to_string())?
    } else {
        let label_override = (!label.trim().is_empty()).then_some(label.trim());
        state
            .db
            .upsert_account(&state.master_key, label_override, &envelope)
            .map_err(|e| e.to_string())?
    };

    let cred_for_quota = state
        .db
        .get_account_credential(&state.master_key, &summary.id)
        .map(|(_, env)| env)
        .unwrap_or(envelope);
    schedule_import_quota_check(
        &app,
        &state.db,
        &state.master_key,
        &adapter,
        &summary,
        &cred_for_quota,
        &state.scheduler,
        &state.gateway,
    )
    .await;

    let (log_msg, log_key) = if target_id.is_some() {
        (
            format!(
                "ERR_ACCOUNT_IMPORT_CREDENTIAL_UPDATED|{} / {}",
                summary.label, summary.uid_masked
            ),
            "log.msg.import.credentialUpdated",
        )
    } else {
        (
            format!(
                "ERR_ACCOUNT_IMPORT_MANUAL_CREDENTIAL|{} / {}",
                summary.label, summary.uid_masked
            ),
            "log.msg.import.manualCredential",
        )
    };
    let _ = state.db.append_action_log_keyed(
        Some(&summary.id),
        &tool_id,
        "import",
        "success",
        None,
        &log_msg,
        Some(log_key),
        Some(&crate::storage::log_params(&[
            ("label", &summary.label),
            ("uid", &summary.uid_masked),
        ])),
    );
    let _ = app.emit("qwitch://account-updated", &summary.id);
    let _ = app.emit("qwitch://logs-updated", ());
    state
        .db
        .get_account_summary(&summary.id)
        .map_err(|e| e.to_string())
}

/// 采集「本机当前登录账号」的会话快照，绑定到指定账号上。
///
/// 用途：Qoder 的 `auth.v1.dat` 为 Chromium Safe Storage 加密，本项目不实现
/// 该加密链路，因此「在线授权得到的 Token 账号」无法自动获得可写入的快照。
/// 本命令让用户在 Qoder 客户端里手动登录目标账号后，采集当时的原始字节存为
/// 该账号的 LocalSnapshot —— `apply_session` 只做原样写回，无需解密即可切号。
///
/// 安全：采集前校验本机当前登录 uid 与目标账号一致，避免把 A 的快照绑到 B 上。
#[tauri::command]
pub async fn capture_local_session(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<(), String> {
    if super::is_migration_frozen(&state.db) {
        return Err("ERR_MIGRATION_FROZEN".into());
    }
    let db_meta = Arc::clone(&state.db);
    let aid_meta = account_id.clone();
    let initial_summary = crate::storage::db_call(&db_meta, move |db| {
        db.get_account_summary(&aid_meta).map_err(|e| e.to_string())
    })
    .await?;
    let _queue_guard = state
        .scheduler
        .acquire_tool_guard(&initial_summary.tool_id)
        .await;
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let aid = account_id.clone();
    let (summary, cred) = crate::storage::db_call(&db, move |db| {
        if super::is_migration_frozen(db) {
            return Err("ERR_MIGRATION_FROZEN".to_string());
        }
        db.get_account_credential(&master_key, &aid)
            .map_err(|e| e.to_string())
    })
    .await?;

    if crate::providers::canonical_id(&summary.tool_id) != "qoder_cn" {
        return Err(format!(
            "ERR_TOOL_SESSION_SNAPSHOT_UNSUPPORTED|{}",
            summary.tool_id
        ));
    }
    if !crate::plugins::global_is_plugin_enabled(&summary.tool_id) {
        return Err(format!("ERR_PLUGIN_DISABLED|{}", summary.tool_id));
    }

    // 采集需要读取客户端文件，放到阻塞线程池
    let host_for_capture = Arc::clone(&state.host);
    let target_uid = cred.uid.clone();
    let snapshot = tokio::task::spawn_blocking(move || {
        let adapter = crate::adapter::qoder::QoderAdapter::with_host(Arc::clone(&host_for_capture));
        adapter.capture_session_snapshot(host_for_capture.as_ref(), &target_uid)
    })
    .await
    .map_err(|e| format!("ERR_ACCOUNT_CAPTURE_FAILED|{e}"))?
    .map_err(|e| e.to_string())?;

    // 合并进既有凭据：保留 Token（查额/签到用），补上 LocalSnapshot（切号用）
    let merged = cred.merge_from(&snapshot);
    let summary_for_bind = summary.clone();
    crate::storage::db_call(&db, move |db| {
        if super::is_migration_frozen(db) {
            return Err("ERR_MIGRATION_FROZEN".to_string());
        }
        db.bind_account_credential(&master_key, &summary_for_bind.id, None, &merged)
            .map_err(|e| e.to_string())?;
        let _ = db.append_action_log_keyed(
            Some(&summary_for_bind.id),
            &summary_for_bind.tool_id,
            "import",
            "success",
            None,
            &format!(
                "ERR_ACCOUNT_SNAPSHOT_CAPTURED|{} / {}",
                summary_for_bind.label, summary_for_bind.uid_masked
            ),
            Some("log.msg.import.snapshotCaptured"),
            Some(&crate::storage::log_params(&[
                ("label", &summary_for_bind.label),
                ("uid", &summary_for_bind.uid_masked),
            ])),
        );
        Ok::<(), String>(())
    })
    .await?;
    state.gateway.invalidate_routing_snapshot();
    let _ = app.emit("qwitch://account-updated", &summary.id);
    let _ = app.emit("qwitch://logs-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn refresh_account_quota(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<QuotaSnapshot, String> {
    // 先取工具级队列锁再读数据库凭据，避免同工具批量任务刚轮换刷新令牌后此处拿到过期副本，
    // 同时不阻塞其他工具的交互操作或被跨工具批量抖动拖住
    if super::is_migration_frozen(&state.db) {
        return Err("ERR_MIGRATION_FROZEN".into());
    }
    let tool_id = state
        .db
        .get_account_summary(&account_id)
        .map_err(|e| e.to_string())?
        .tool_id;
    let _queue_guard = state.scheduler.acquire_tool_guard(&tool_id).await;

    let (summary, cred) = state
        .db
        .get_account_credential(&state.master_key, &account_id)
        .map_err(|e| e.to_string())?;

    if !crate::plugins::global_is_plugin_enabled(&summary.tool_id) {
        return Err(format!("ERR_PLUGIN_DISABLED|{}", summary.tool_id));
    }
    let adapter = super::tool_adapter(&state, &summary.tool_id)
        .ok_or_else(|| format!("ERR_ADAPTER_NOT_REGISTERED|{}", summary.tool_id))?;
    if !adapter.manifest().capabilities.supports_quota_query {
        return Err(format!(
            "ERR_TOOL_QUOTA_QUERY_UNSUPPORTED|{}",
            summary.tool_id
        ));
    }

    // 请求前按需刷新 OAuth 凭据（如 MiniMax accessToken），刷新结果立即加密落盘。
    //
    // 这里必须与「后台保活循环 / 网关 401 刷新」共享同一把**账号级单飞锁**：
    // 旋转型 refresh_token（码道 CodeArts、MiniMax 等）一旦被并发消费，
    // 后到的一方拿到的一定是 invalid_grant，账号随即被标记过期并冻结 6 小时。
    // 这正是「码道在线凭据老是过期、要反复重新授权」的主要来源。
    let cred = {
        // 锁序：backup_rwlock.read() -> refresh_lock（与网关 401 刷新/保活/备份一致）。
        let _backup_read_guard = state.backup_rwlock.read().await;
        if super::is_migration_frozen(&state.db) {
            return Err("ERR_MIGRATION_FROZEN".into());
        }
        let refresh_lock = state.gateway.refresh_lock_for(&summary.id);
        let _refresh_guard = refresh_lock.lock().await;
        // 拿到 backup_rwlock.read() 与 refresh_lock 后再复查一次冻结态：
        // 等待锁期间若导出/导入已置位冻结，不得继续消费一次性 refresh_token。
        if super::is_migration_frozen(&state.db) {
            return Err("ERR_MIGRATION_FROZEN".into());
        }
        // 在拿到单飞锁后再重读一次最新凭据，避免并发保活/网关刷新刚轮换过 refresh_token 后拿到旧副本
        let cred = state
            .db
            .get_account_credential(&state.master_key, &summary.id)
            .map(|(_, latest)| latest)
            .unwrap_or(cred);
        match adapter.refresh_credential(&cred).await {
            Ok(Some(updated)) => {
                if let Err(e) =
                    state
                        .db
                        .bind_account_credential(&state.master_key, &summary.id, None, &updated)
                {
                    let _ = state.db.append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "query",
                        "failed",
                        Some(&UnifiedErrorCode::InternalError),
                        &format!("ERR_ACCOUNT_REFRESH_PERSIST_FAILED|{} / {e}", summary.label),
                        Some("log.msg.refreshRebindFailed"),
                        Some(&crate::storage::log_params(&[
                            ("label", &summary.label),
                            ("detail", &e.to_string()),
                        ])),
                    );
                }
                updated
            }
            Ok(None) => cred,
            Err(AdapterError::Unified { code, message }) => {
                if matches!(code, UnifiedErrorCode::AuthExpired) {
                    let _ = state
                        .db
                        .update_account_status_if_not_disabled(&summary.id, AccountStatus::Expired);
                } else if matches!(
                    code,
                    UnifiedErrorCode::RiskTriggered | UnifiedErrorCode::RateLimited
                ) {
                    let _ = state.db.update_account_status_if_not_disabled(
                        &summary.id,
                        AccountStatus::RiskPaused,
                    );
                }
                let _ = state.db.append_action_log_keyed(
                    Some(&summary.id),
                    &summary.tool_id,
                    "query",
                    "failed",
                    Some(&code),
                    &format!("ERR_ACCOUNT_REFRESH_FAILED|{} / {message}", summary.label),
                    // 失败行接键：zh/tw 原文（含 adapter 详情），en 按「动作 + 码摘要」
                    Some("log.msg.operationFailed"),
                    Some(&crate::storage::log_params(&[("label", &summary.label)])),
                );
                let _ = app.emit("qwitch://account-updated", &summary.id);
                let _ = app.emit("qwitch://logs-updated", ());
                return Err(unified_error_string(code, message));
            }
        }
    };

    let mut active_cred = cred.clone();
    let inspect_result = match adapter.inspect_quota(&active_cred).await {
        Err(
            orig_err @ AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            },
        ) => {
            // 锁序：backup_rwlock.read() -> refresh_lock；拿到锁后再复查冻结态。
            let _backup_read_guard = state.backup_rwlock.read().await;
            if super::is_migration_frozen(&state.db) {
                return Err("ERR_MIGRATION_FROZEN".into());
            }
            let lock = state.gateway.refresh_lock_for(&summary.id);
            let _guard = lock.lock().await;
            if super::is_migration_frozen(&state.db) {
                return Err("ERR_MIGRATION_FROZEN".into());
            }
            let prev_cred_json = serde_json::to_value(&cred).ok();
            let latest_cred = state
                .db
                .get_account_credential(&state.master_key, &summary.id)
                .map(|(_, c)| c)
                .unwrap_or(cred);
            let already_refreshed = serde_json::to_value(&latest_cred).ok() != prev_cred_json;
            let retry_outcome = if already_refreshed {
                match adapter.inspect_quota(&latest_cred).await {
                    Ok(q) => {
                        active_cred = latest_cred.clone();
                        Some(Ok(q))
                    }
                    Err(AdapterError::Unified {
                        code: UnifiedErrorCode::AuthExpired,
                        ..
                    }) => None,
                    Err(retry_err) => {
                        active_cred = latest_cred.clone();
                        Some(Err(retry_err))
                    }
                }
            } else {
                None
            };
            if let Some(outcome) = retry_outcome {
                outcome
            } else {
                match adapter.force_refresh_credential(&latest_cred).await {
                    Ok(Some(refreshed)) => {
                        // 刷新成功但落库失败时，内存用的是新令牌、库里还是旧的。若上游已轮换
                        // refreshToken，下次刷新会直接失败（账号永久失效），所以必须留痕，
                        // 不能像过去那样静默丢弃。
                        if let Err(e) = state.db.bind_account_credential(
                            &state.master_key,
                            &summary.id,
                            None,
                            &refreshed,
                        ) {
                            eprintln!(
                                "Qwitch 账号 {} 刷新后的凭据落库失败（本次内存态已用新令牌，重启后会回退旧令牌）: {e}",
                                summary.id
                            );
                        }
                        active_cred = refreshed;
                        adapter.inspect_quota(&active_cred).await
                    }
                    Ok(None) => Err(orig_err),
                    Err(err) => Err(err),
                }
            }
        }
        other => other,
    };

    match inspect_result {
        Ok(snapshot) => {
            state
                .db
                .save_quota_snapshot(&summary.id, &snapshot)
                .map_err(|e| format!("ERR_ACCOUNT_QUOTA_PERSIST_FAILED|{e}"))?;
            state.gateway.evaluate_cockpit_alerts_async();
            if let Some((name, email)) = adapter.fetch_account_profile(&active_cred).await {
                let _ = state.db.sync_account_profile(
                    &state.master_key,
                    &summary.id,
                    name.as_deref(),
                    email.as_deref(),
                );
            }
            if matches!(
                summary.status,
                AccountStatus::Expired | AccountStatus::RiskPaused
            ) {
                let _ = state
                    .db
                    .update_account_status_if_not_disabled(&summary.id, AccountStatus::Active);
            }
            let _ = state.db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "query",
                "success",
                None,
                &format!(
                    "ERR_ACCOUNT_QUOTA_REFRESHED|{} / {}",
                    summary.label, summary.uid_masked
                ),
                Some("log.msg.query.refreshed"),
                Some(&crate::storage::log_params(&[
                    ("label", &summary.label),
                    ("uid", &summary.uid_masked),
                ])),
            );
            let _ = app.emit("qwitch://account-updated", &summary.id);
            let _ = app.emit("qwitch://logs-updated", ());
            Ok(snapshot)
        }
        Err(AdapterError::Unified { code, message }) => {
            if matches!(code, UnifiedErrorCode::AuthExpired) {
                let _ = state
                    .db
                    .update_account_status_if_not_disabled(&summary.id, AccountStatus::Expired);
            } else if matches!(
                code,
                UnifiedErrorCode::RiskTriggered | UnifiedErrorCode::RateLimited
            ) {
                let _ = state
                    .db
                    .update_account_status_if_not_disabled(&summary.id, AccountStatus::RiskPaused);
            }
            let _ = state.db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "query",
                "failed",
                Some(&code),
                &format!("ERR_ACCOUNT_QUERY_FAILED|{} / {message}", summary.label),
                // 失败行接键：zh/tw 原文（含 adapter 详情），en 按「动作 + 码摘要」
                Some("log.msg.operationFailed"),
                Some(&crate::storage::log_params(&[("label", &summary.label)])),
            );
            let _ = app.emit("qwitch://account-updated", &summary.id);
            let _ = app.emit("qwitch://logs-updated", ());
            Err(unified_error_string(code, message))
        }
    }
}

/// 保留 `ERR_UNIFIED_<CODE>|` 前缀，避免前端丢失统一错误码语义或显示裸英文消息。
fn unified_error_string(code: UnifiedErrorCode, message: String) -> String {
    AdapterError::Unified { code, message }.to_string()
}

fn reject_while_switching_in_progress(switching: bool) -> Result<(), String> {
    if switching {
        return Err("ERR_SWITCH_IN_PROGRESS".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn delete_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<(), String> {
    if super::is_migration_frozen(&state.db) {
        return Err("ERR_MIGRATION_FROZEN".into());
    }
    reject_while_switching_in_progress(
        state
            .switching_in_progress
            .load(std::sync::atomic::Ordering::SeqCst),
    )?;
    let db_meta = Arc::clone(&state.db);
    let aid_meta = account_id.clone();
    let initial_summary = crate::storage::db_call(&db_meta, move |db| {
        db.get_account_summary(&aid_meta).map_err(|e| e.to_string())
    })
    .await?;
    let _queue_guard = state
        .scheduler
        .acquire_tool_guard(&initial_summary.tool_id)
        .await;
    let db = Arc::clone(&state.db);
    let gateway = Arc::clone(&state.gateway);
    let aid = account_id.clone();
    crate::storage::db_call(&db, move |db| {
        if super::is_migration_frozen(db) {
            return Err("ERR_MIGRATION_FROZEN".to_string());
        }
        let summary = db.get_account_summary(&aid).map_err(|e| e.to_string())?;
        db.delete_account(&aid).map_err(|e| e.to_string())?;
        gateway.forget_account(&aid);
        let _ = db.append_action_log_keyed(
            None,
            &summary.tool_id,
            "import",
            "success",
            None,
            &format!(
                "ERR_ACCOUNT_DELETED|{} / {}",
                summary.label, summary.uid_masked
            ),
            Some("log.msg.import.accountDeleted"),
            Some(&crate::storage::log_params(&[
                ("label", &summary.label),
                ("uid", &summary.uid_masked),
            ])),
        );
        Ok::<(), String>(())
    })
    .await?;
    let _ = app.emit("qwitch://account-updated", &account_id);
    let _ = app.emit("qwitch://logs-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn update_account_status(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    status: AccountStatus,
) -> Result<(), String> {
    let db = Arc::clone(&state.db);
    let aid = account_id.clone();
    tokio::task::spawn_blocking(move || {
        db.update_account_status(&aid, status.clone())
            .map_err(|e| e.to_string())?;
        if let Ok(summary) = db.get_account_summary(&aid) {
            let status_slug = match status {
                AccountStatus::Active => "active",
                AccountStatus::Expired => "expired",
                AccountStatus::RiskPaused => "risk_paused",
                AccountStatus::Disabled => "disabled",
            };
            let _ = db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "import",
                "success",
                None,
                &format!(
                    "ERR_ACCOUNT_STATUS_CHANGED|{} / {} / {status_slug}",
                    summary.label, summary.uid_masked
                ),
                Some("log.msg.import.statusChanged"),
                Some(&crate::storage::log_params(&[
                    ("label", &summary.label),
                    ("uid", &summary.uid_masked),
                    ("status", status_slug),
                ])),
            );
        }
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| format!("ERR_ACCOUNT_STATUS_UPDATE_FAILED|{e}"))??;
    let _ = app.emit("qwitch://account-updated", &account_id);
    let _ = app.emit("qwitch://logs-updated", ());
    Ok(())
}

#[tauri::command]
pub async fn rename_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    label: String,
) -> Result<AccountSummary, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let summary = tokio::task::spawn_blocking(move || {
        let restoring = label.trim().is_empty();
        let summary = db
            .update_account_alias(&master_key, &account_id, &label)
            .map_err(|e| e.to_string())?;
        let (log_msg, log_key) = if restoring {
            (
                format!(
                    "ERR_ACCOUNT_ALIAS_RESTORED|{} / {}",
                    summary.uid_masked, summary.label
                ),
                "log.msg.import.aliasRestored",
            )
        } else {
            (
                format!(
                    "ERR_ACCOUNT_ALIAS_SET|{} / {}",
                    summary.uid_masked, summary.label
                ),
                "log.msg.import.aliasSet",
            )
        };
        let _ = db.append_action_log_keyed(
            Some(&summary.id),
            &summary.tool_id,
            "import",
            "success",
            None,
            &log_msg,
            Some(log_key),
            Some(&crate::storage::log_params(&[
                ("label", &summary.label),
                ("uid", &summary.uid_masked),
            ])),
        );
        Ok::<AccountSummary, String>(summary)
    })
    .await
    .map_err(|e| format!("ERR_ACCOUNT_RENAME_FAILED|{e}"))??;
    let _ = app.emit("qwitch://account-updated", &summary.id);
    let _ = app.emit("qwitch://logs-updated", ());
    Ok(summary)
}

fn dedup_account_ids(ids: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

/// Trae CN 按设备限制每日签到次数；只在 Trae CN 账号内部把当前客户端账号排在前面，
/// 并保持其他工具账号在原队列位置，避免混合批次被意外重排。
fn prioritize_active_trae_account_on_client(db: &QwitchDatabase, ids: Vec<String>) -> Vec<String> {
    let mut result = ids.clone();
    let mut trae_positions = Vec::new();
    let mut active_trae = Vec::new();
    let mut remaining_trae = Vec::new();

    for (index, id) in ids.into_iter().enumerate() {
        if let Ok(summary) = db.get_account_summary(&id) {
            if crate::providers::canonical_id(&summary.tool_id) == "trae_cn" {
                trae_positions.push(index);
                if summary.is_active_on_client {
                    active_trae.push(id);
                } else {
                    remaining_trae.push(id);
                }
            }
        }
    }

    active_trae.extend(remaining_trae);
    for (index, id) in trae_positions.into_iter().zip(active_trae) {
        result[index] = id;
    }
    result
}

#[tauri::command]
pub async fn refresh_quota_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    account_ids: Vec<String>,
) -> Result<(), String> {
    if super::is_migration_frozen(&state.db) {
        return Err("ERR_MIGRATION_FROZEN".into());
    }
    let account_ids = dedup_account_ids(account_ids);
    if account_ids.is_empty() {
        return Ok(());
    }
    if account_ids.len() > 200 {
        return Err("ERR_BATCH_TOO_MANY_ACCOUNTS|200".into());
    }
    let settings = load_app_settings(&state.db);
    let jitter = JitterConfig {
        min_ms: settings.jitter_min_ms,
        max_ms: settings.jitter_max_ms.max(settings.jitter_min_ms),
    };
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let adapters = super::tool_adapter_map(&state);
    let scheduler = Arc::clone(&state.scheduler);
    // 重入即拒绝：快速双击/双窗口并发不再排队覆盖进度
    let guard = scheduler
        .try_acquire_batch_guard()
        .ok_or_else(|| "ERR_BATCH_IN_PROGRESS".to_string())?;

    // 与领取一致：拿到锁后立即广播启动，避免前端二次点击穿透
    let _ = app.emit(
        "qwitch://batch-progress",
        crate::scheduler::BatchProgressEvent {
            action: "refresh".into(),
            running: true,
            summary: crate::scheduler::BatchSummary::stage("initializing"),
            total: account_ids.len(),
            completed: 0,
            current_label: None,
            phase: "checking".into(),
            jitter_seconds: None,
            summary_text: None,
            outcome: None,
        },
    );

    let gateway_for_cockpit = Arc::clone(&state.gateway);
    tokio::spawn(async move {
        let _guard = guard;
        let total = account_ids.len();
        // 前端以 `batchProgress.running` 为守卫，收不到 `running=false` 就会永久卡在
        // 运行态，因此 panic 必须补发终态。但**正常完成时不能补发**：调度器已经发出过
        // 一条带真实计数的终态（"成功 N 个，跳过 M 个，异常 K 个"），再补一条通用文案
        // 会被前端整体替换掉，用户就看不到真实统计了。
        let outcome = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(
            scheduler.run_quota_refresh_batch(
                &app,
                &db,
                &master_key,
                &adapters,
                account_ids,
                jitter,
            ),
        ))
        .await;
        if let Some(reason) = terminal_needed(&outcome) {
            emit_batch_terminal(&app, "refresh", total, &reason);
        }
        gateway_for_cockpit.evaluate_cockpit_alerts_async();
    });

    Ok(())
}

/// 判断是否需要在命令层补发终态事件。
///
/// - `Ok(Ok(()))`：调度器正常跑完，终态（含计数与 outcome）已由它自己发出 → 不补发。
/// - `Ok(Err(e))`：调度器返回错误，可能中途提前退出、终态没发出去 → 必须补发。
/// - `Err(_)`：panic → 必须补发，否则前端永久卡在运行态。
fn terminal_needed(
    outcome: &Result<Result<(), String>, Box<dyn std::any::Any + Send>>,
) -> Option<String> {
    match outcome {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(format!("ERR_BATCH_INTERRUPTED|{e}")),
        Err(_) => Some("ERR_BATCH_TERMINATED".to_string()),
    }
}

/// 批量任务的终态事件兜底：仅在调度器异常退出（Err / panic）时调用。
///
/// 前端以 `batchProgress.running` 为守卫（见 `useAccountStore`），收不到 `running=false`
/// 就会永久卡在运行态：用户看不到失败原因，也无法再次发起批量。
fn emit_batch_terminal(app: &AppHandle, action: &str, total: usize, reason: &str) {
    eprintln!("Qwitch 批量{action}任务未发出终态，补发：{reason}");
    let _ = app.emit(
        "qwitch://batch-progress",
        crate::scheduler::BatchProgressEvent {
            action: action.to_string(),
            running: false,
            total,
            completed: total,
            current_label: None,
            phase: "done".into(),
            jitter_seconds: None,
            summary_text: Some(reason.to_string()),
            summary: None,
            // 走到这里说明调度器没给出终态（panic / 提前 Err），一律按失败呈现
            outcome: Some(crate::scheduler::BatchOutcome::Failure),
        },
    );
}

#[tauri::command]
pub async fn claim_daily_batch(
    app: AppHandle,
    state: State<'_, AppState>,
    account_ids: Vec<String>,
) -> Result<(), String> {
    if super::is_migration_frozen(&state.db) {
        return Err("ERR_MIGRATION_FROZEN".into());
    }
    let account_ids = dedup_account_ids(account_ids);
    if account_ids.is_empty() {
        return Ok(());
    }
    if account_ids.len() > 200 {
        return Err("ERR_BATCH_TOO_MANY_ACCOUNTS|200".into());
    }
    // Trae CN 设备级每日签到仅一次：当前客户端活跃账号优先领取。
    let account_ids = prioritize_active_trae_account_on_client(state.db.as_ref(), account_ids);
    let settings = load_app_settings(&state.db);
    let jitter = JitterConfig {
        min_ms: settings.jitter_min_ms,
        max_ms: settings.jitter_max_ms.max(settings.jitter_min_ms),
    };
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let adapters = super::tool_adapter_map(&state);
    let scheduler = Arc::clone(&state.scheduler);
    let host = Arc::clone(&state.host);
    let switching_in_progress = Arc::clone(&state.switching_in_progress);
    let tray_blur_suppress_until_ms = Arc::clone(&state.tray_blur_suppress_until_ms);
    let gateway = Arc::clone(&state.gateway);
    let guard = scheduler
        .try_acquire_batch_guard()
        .ok_or_else(|| "ERR_BATCH_IN_PROGRESS".to_string())?;

    let total = account_ids.len();
    // 拿到锁后立刻广播「已启动」，再 spawn 后台执行。
    //
    // 否则存在竞态窗口：后端 `spawn` 后立即返回 `Ok(())`，而首个进度事件要等
    // 后台任务真正开始才发出。前端在此期间 `batchProgress.running` 仍为 false，
    // 用户二次点击会穿透双守卫、被 `try_lock_owned` 拒绝，看到「已有批量任务正在进行」
    // 的红色错误提示。先发事件可让前端立即进入运行态。
    let _ = app.emit(
        "qwitch://batch-progress",
        crate::scheduler::BatchProgressEvent {
            action: "claim".into(),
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

    tokio::spawn(async move {
        let _guard = guard;
        let total_for_terminal = total;

        // 一次批量拉取账号摘要建表，避免下面 panic 兜底与分组排序各自反复单行查库。
        let summary_by_id: std::collections::HashMap<String, AccountSummary> = db
            .list_accounts(None)
            .unwrap_or_default()
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect();

        // panic 兜底准备：批次中途 panic 会跳过 run_daily_claim_switch_batch_with_sink
        // 内部的恢复循环（用户被留在临停账号上）。这里在进入批次前独立记录各工具在
        // 登账号，catch_unwind 返回 Err 时尽力切回；正常结束路径不受影响。
        let panic_backup_active_by_tool: Vec<(String, String)> = {
            let mut list = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for id in &account_ids {
                if let Some(s) = summary_by_id.get(id) {
                    let needs_switch = adapters
                        .get(&s.tool_id)
                        .map(|a| a.manifest().capabilities.claim_requires_client_switch)
                        .unwrap_or(false);
                    if needs_switch && seen.insert(s.tool_id.clone()) {
                        if let Ok(Some(active_id)) = db.get_active_account_id(&s.tool_id) {
                            list.push((s.tool_id.clone(), active_id));
                        }
                    }
                }
            }
            list
        };
        let switcher_for_panic_restore = crate::commands::switch::AppStateClientSwitcher {
            app: app.clone(),
            db: Arc::clone(&db),
            master_key,
            host: Arc::clone(&host),
            switching_in_progress: Arc::clone(&switching_in_progress),
            tray_blur_suppress_until_ms: Arc::clone(&tray_blur_suppress_until_ms),
            gateway: Arc::clone(&gateway),
            force_kill: true,
        };

        let outcome = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(async {
            // 按「是否需要冷切桌面端」分流，并在各自组内按用户设置的 egress 插件顺序排序
            // （未自定义时沿用 providers::ALL 默认顺序，同工具内保持原有账号顺序）：
            // 豆包等签到绑定本机在登账号的工具必须串行冷切后领取；其余纯网络工具沿用并发批处理。
            let (switch_ids, network_ids): (Vec<String>, Vec<String>) = {
                let mut switch_entries: Vec<(String, String)> = Vec::new();
                let mut network_entries: Vec<(String, String)> = Vec::new();
                for id in &account_ids {
                    let (tool_id, needs_switch) = summary_by_id
                        .get(id)
                        .map(|s| {
                            let sw = adapters
                                .get(&s.tool_id)
                                .map(|a| a.manifest().capabilities.claim_requires_client_switch)
                                .unwrap_or(false);
                            (s.tool_id.clone(), sw)
                        })
                        .unwrap_or_else(|| (String::new(), false));
                    if needs_switch {
                        switch_entries.push((id.clone(), tool_id));
                    } else {
                        network_entries.push((id.clone(), tool_id));
                    }
                }
                let mut default_egress_ids: Vec<String> = crate::providers::all()
                    .iter()
                    .map(|p| p.id.to_string())
                    .collect();
                let mut extra_ids: Vec<String> = adapters
                    .keys()
                    .filter(|id| !default_egress_ids.iter().any(|d| d == *id))
                    .cloned()
                    .collect();
                extra_ids.sort();
                default_egress_ids.extend(extra_ids);
                let stored_egress_order = db.list_plugin_orders("egress").unwrap_or_default();
                (
                    sort_claim_entries_by_egress_order(
                        switch_entries,
                        &default_egress_ids,
                        &stored_egress_order,
                    ),
                    sort_claim_entries_by_egress_order(
                        network_entries,
                        &default_egress_ids,
                        &stored_egress_order,
                    ),
                )
            };

            struct ChainedClaimSink<'a>(&'a AppHandle);
            impl crate::scheduler::SchedulerEventSink for ChainedClaimSink<'_> {
                fn emit_batch_progress(&self, mut event: crate::scheduler::BatchProgressEvent) {
                    if event.phase == "done" && !event.running {
                        event.running = true;
                        event.phase = "checking".into();
                        event.summary_text = Some("ERR_ACCOUNT_CHAIN_CLAIM_STAGE".into());
                    }
                    let _ = self.0.emit("qwitch://batch-progress", event);
                }

                fn emit_account_updated(&self, account_id: &str) {
                    let _ = self.0.emit("qwitch://account-updated", account_id);
                }

                fn emit_logs_updated(&self) {
                    let _ = self.0.emit("qwitch://logs-updated", ());
                }
            }

            if !network_ids.is_empty() {
                if !switch_ids.is_empty() {
                    let sink = ChainedClaimSink(&app);
                    scheduler
                        .run_daily_claim_batch_with_sink(
                            &sink,
                            &db,
                            &master_key,
                            &adapters,
                            network_ids,
                            jitter.clone(),
                            (1200, 2600),
                        )
                        .await?;
                } else {
                    scheduler
                        .run_daily_claim_batch(
                            &app,
                            &db,
                            &master_key,
                            &adapters,
                            network_ids,
                            jitter.clone(),
                        )
                        .await?;
                }
            }

            if !switch_ids.is_empty() {
                let switcher = crate::commands::switch::AppStateClientSwitcher {
                    app: app.clone(),
                    db: Arc::clone(&db),
                    master_key,
                    host: Arc::clone(&host),
                    switching_in_progress: Arc::clone(&switching_in_progress),
                    tray_blur_suppress_until_ms: Arc::clone(&tray_blur_suppress_until_ms),
                    gateway: Arc::clone(&gateway),
                    force_kill: true,
                };
                // panic 兜底：批次中途 panic 会跳过 run_daily_claim_switch_batch_with_sink
                // 内部的恢复循环（用户被留在临停账号上）。这里在进入批次前独立记录各
                // 工具在登账号，catch_unwind 返回 Err 时尽力切回。
                // （记录已提前到 catch_unwind 外：panic_backup_active_by_tool）
                scheduler
                    .run_daily_claim_switch_batch_with_sink(
                        &app,
                        &switcher,
                        &db,
                        &master_key,
                        &adapters,
                        switch_ids,
                        jitter,
                    )
                    .await?;
            }
            Ok::<(), String>(())
        }))
        .await;
        // 领取路径由网络批与冷切批各发一次带计数的终态，命令层兜 panic 与调度器提前 Err：
        // 每条 `run_*_batch` 自己负责在正常结束时发出终态。
        match outcome {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                emit_batch_terminal(&app, "claim", total_for_terminal, &err);
            }
            Err(_) => {
                // 尽力恢复：批次前记录的在登账号逐一切回（失败不影响终态事件）。
                for (_tool_id, restore_id) in &panic_backup_active_by_tool {
                    let _ = crate::scheduler::ClientSwitcher::switch_to(
                        &switcher_for_panic_restore,
                        restore_id,
                    )
                    .await;
                }
                emit_batch_terminal(
                    &app,
                    "claim",
                    total_for_terminal,
                    "ERR_ACCOUNT_BATCH_ABORTED",
                );
            }
        }
    });

    Ok(())
}

fn sort_claim_entries_by_egress_order(
    mut entries: Vec<(String, String)>,
    default_egress_ids: &[String],
    stored_egress_order: &[String],
) -> Vec<String> {
    let rank_map = crate::plugins::order::order_index(default_egress_ids, stored_egress_order);
    entries.sort_by_key(|(_, tool_id)| {
        let canonical = crate::providers::canonical_id(tool_id);
        rank_map
            .get(canonical)
            .or_else(|| rank_map.get(tool_id.as_str()))
            .copied()
            .unwrap_or(u32::MAX)
    });
    entries.into_iter().map(|(id, _)| id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：正常完成时命令层**不能**再补一条通用终态，否则会覆盖调度器刚发出的
    /// 「成功 N / 跳过 M / 异常 K」统计（前端是整体替换，不是合并）。
    #[test]
    fn delete_account_rejects_while_switching_in_progress() {
        assert_eq!(reject_while_switching_in_progress(false), Ok(()));
        assert_eq!(
            reject_while_switching_in_progress(true),
            Err("ERR_SWITCH_IN_PROGRESS".to_string())
        );
    }

    #[test]
    fn refresh_quota_failure_preserves_unified_error_prefix() {
        let err = unified_error_string(UnifiedErrorCode::AuthExpired, "token expired".to_string());
        assert!(err.starts_with("ERR_UNIFIED_AUTH_EXPIRED|"), "{err}");
        assert!(err.contains("token expired"), "{err}");
    }

    #[test]
    fn terminal_event_only_sent_when_scheduler_never_finished() {
        let ok: Result<Result<(), String>, Box<dyn std::any::Any + Send>> = Ok(Ok(()));
        assert_eq!(terminal_needed(&ok), None, "正常完成不应补发终态");

        let failed: Result<Result<(), String>, Box<dyn std::any::Any + Send>> =
            Ok(Err("队列忙".to_string()));
        let reason = terminal_needed(&failed).expect("调度器 Err 必须补发终态");
        assert!(reason.contains("队列忙"), "{reason}");

        let panicked: Result<Result<(), String>, Box<dyn std::any::Any + Send>> =
            Err(Box::new("boom"));
        let reason = terminal_needed(&panicked).expect("panic 必须补发终态");
        assert!(reason.contains("ERR_BATCH_TERMINATED"), "{reason}");
    }

    #[test]
    fn claim_batch_prioritizes_active_client_account() {
        let db_path = std::env::temp_dir().join(format!("qwitch_prio_{}.db", uuid::Uuid::new_v4()));
        let db = QwitchDatabase::open(&db_path).expect("open db");
        let master_key = [5u8; 32];
        let mut ids = Vec::new();
        for (uid, label) in [("u1", "one"), ("u2", "two"), ("u3", "three")] {
            let env = crate::domain::CredentialEnvelope {
                tool_id: "trae_cn".to_string(),
                uid: uid.to_string(),
                display_name: None,
                display_email: None,
                payload: crate::domain::CredentialPayload::Token {
                    access_token: "tok".to_string(),
                    refresh_token: None,
                    expires_at: None,
                    extra: Default::default(),
                },
            };
            ids.push(
                db.upsert_account(&master_key, Some(label), &env)
                    .expect("insert")
                    .id,
            );
        }
        db.set_active_on_client("trae_cn", &ids[1])
            .expect("set active");

        let ordered = prioritize_active_trae_account_on_client(
            &db,
            vec![ids[0].clone(), ids[1].clone(), ids[2].clone()],
        );
        assert_eq!(
            ordered,
            vec![ids[1].clone(), ids[0].clone(), ids[2].clone()]
        );

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn claim_entries_follow_egress_order_and_keep_within_tool_order() {
        let default_ids: Vec<String> = crate::providers::all()
            .iter()
            .map(|p| p.id.to_string())
            .chain(["ext_plugin".to_string()])
            .collect();

        let entries = vec![
            ("c1".into(), "codearts".into()),
            ("w1".into(), "workbuddy".into()),
            ("w2".into(), "workbuddy".into()),
            ("t1".into(), "trae_cn".into()),
            ("q1".into(), "qoder".into()),
            ("e1".into(), "ext_plugin".into()),
            ("u1".into(), "unknown_tool".into()),
        ];

        // 1. 未自定义排序时：按 providers::ALL（trae_cn -> workbuddy -> qoder_cn -> ... -> codearts -> ext_plugin）
        let default_sorted = sort_claim_entries_by_egress_order(entries.clone(), &default_ids, &[]);
        assert_eq!(
            default_sorted,
            vec!["t1", "w1", "w2", "q1", "c1", "e1", "u1"]
        );

        // 2. 自定义 egress 排序时：按用户排序优先，同工具内保持原序，别名映射至规范厂商位次，未知工具排末尾
        let stored = vec![
            "workbuddy".into(),
            "ext_plugin".into(),
            "qoder_cn".into(),
            "trae_cn".into(),
        ];
        let custom_sorted = sort_claim_entries_by_egress_order(entries, &default_ids, &stored);
        assert_eq!(
            custom_sorted,
            vec!["w1", "w2", "e1", "q1", "t1", "c1", "u1"]
        );
    }
}
