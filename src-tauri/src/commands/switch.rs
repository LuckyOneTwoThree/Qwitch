use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State};

use crate::adapter::ToolAdapter;
use crate::domain::{AccountSummary, UnifiedErrorCode};
use crate::platform::PlatformHost;
use crate::storage::QwitchDatabase;

use super::{load_app_settings, resolve_client_executable, AppState, SwitchProgressEvent};

/// 切号结果。
///
/// 必须区分「切号完成」与「客户端存活已确认」：两者不是同一件事。
/// 快照写入成功但客户端未确认存活时，界面要如实告知，而不是一律报成功。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchDesktopAccountResult {
    /// 目标账号的会话快照是否已成功写入
    pub switched: bool,
    /// 是否确认到客户端主进程存活
    pub liveness_confirmed: bool,
    /// 存活未确认等需要用户知晓的补充说明
    pub note: Option<String>,
}

struct SwitchFlagGuard {
    flag: Arc<AtomicBool>,
}

impl SwitchFlagGuard {
    fn try_acquire(flag: Arc<AtomicBool>) -> Result<Self, String> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map_err(|_| "ERR_SWITCH_IN_PROGRESS".to_string())?;
        Ok(Self { flag })
    }
}

impl Drop for SwitchFlagGuard {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

async fn restore_session_note(
    adapter: &Arc<dyn ToolAdapter>,
    host: &dyn PlatformHost,
    backup: &crate::adapter::SessionBackup,
) -> String {
    match adapter.restore_session(host, backup).await {
        Ok(()) => "ERR_SWITCH_RESTORE_OK".to_string(),
        Err(e) => format!("ERR_SWITCH_RESTORE_FAILED|{e}"),
    }
}

fn log_switch_failure(
    db: &QwitchDatabase,
    app: &AppHandle,
    summary: &AccountSummary,
    code: UnifiedErrorCode,
    message: &str,
) {
    // 失败行接键：zh/tw 渲染原文（含 adapter 详情），en 按「动作 + 错误码摘要」，
    // 与 scheduler::handle_adapter_failure 同款（见 src/domain/logText.ts 的失败行特例）。
    let _ = db.append_action_log_keyed(
        Some(&summary.id),
        &summary.tool_id,
        "switch",
        "failed",
        Some(&code),
        &format!(
            "ERR_SWITCH_FAILED|{} ({}) / {message}",
            summary.label, summary.uid_masked
        ),
        Some("log.msg.operationFailed"),
        Some(&crate::storage::log_params(&[("label", &summary.label)])),
    );
    let _ = app.emit("qwitch://logs-updated", ());
}

async fn check_client_running_async(
    host: &Arc<dyn PlatformHost>,
    tool_id: &str,
) -> Result<bool, String> {
    let h = Arc::clone(host);
    let tid = tool_id.to_string();
    tokio::task::spawn_blocking(move || h.is_client_running(&tid))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

/// 最弱存活判定：客户端是否有任意进程存在（不要求识别出主进程）。
async fn client_process_present_async(
    host: &Arc<dyn PlatformHost>,
    tool_id: &str,
) -> Result<bool, String> {
    let h = Arc::clone(host);
    let tid = tool_id.to_string();
    tokio::task::spawn_blocking(move || h.client_process_present(&tid))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn switch_desktop_account(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
    force_kill: bool,
) -> Result<SwitchDesktopAccountResult, String> {
    let _switch_guard = SwitchFlagGuard::try_acquire(Arc::clone(&state.switching_in_progress))?;
    let tool_id = state
        .db
        .get_account_summary(&account_id)
        .map_err(|e| e.to_string())?
        .tool_id;
    let _queue_guard = state
        .scheduler
        .try_acquire_tool_guard(&tool_id)
        .ok_or_else(|| "ERR_SWITCH_BATCH_BUSY".to_string())?;

    let adapters = super::tool_adapter_map(&state);
    perform_switch_core(
        &app,
        &state.db,
        &state.master_key,
        &state.host,
        &adapters,
        &state.tray_blur_suppress_until_ms,
        &state.gateway,
        &account_id,
        force_kill,
    )
    .await
}

/// 切号核心实现（不含队列锁 / 切号哨兵获取，由调用方负责互斥）。
///
/// 单账号命令 `switch_desktop_account` 与批量冷切领取的 `ClientSwitcher` 共用本函数：
/// 都走「关客户端 → 备份会话 → 写新会话 → 拉起 → 存活确认 → 落盘活跃」的完整链路，
/// 保证行为一致，避免两套切号逻辑分叉。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn perform_switch_core(
    app: &AppHandle,
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    host: &Arc<dyn PlatformHost>,
    adapters: &HashMap<String, Arc<dyn ToolAdapter>>,
    tray_blur_suppress_until_ms: &AtomicU64,
    gateway: &Arc<crate::gateway::GatewayRuntime>,
    account_id: &str,
    force_kill: bool,
) -> Result<SwitchDesktopAccountResult, String> {
    if super::is_migration_frozen(db) {
        return Err("ERR_MIGRATION_FROZEN".into());
    }
    let (summary, mut cred) = db
        .get_account_credential(master_key, account_id)
        .map_err(|e| e.to_string())?;

    // 停用是用户对外置插件的唯一 kill-switch：即使它曾获授 client_switch 能力，
    // 停用后也不能再改写本机客户端会话文件。
    if !crate::plugins::registry::global_is_plugin_enabled(&summary.tool_id) {
        let msg = format!("ERR_PLUGIN_DISABLED|{}", summary.tool_id);
        log_switch_failure(
            db,
            app,
            &summary,
            UnifiedErrorCode::UnsupportedCapability,
            &msg,
        );
        return Err(msg);
    }

    let adapter = adapters
        .get(&summary.tool_id)
        .ok_or_else(|| format!("ERR_ADAPTER_NOT_REGISTERED|{}", summary.tool_id))?;
    if !adapter.manifest().capabilities.supports_client_switch {
        let msg = format!("ERR_SWITCH_UNSUPPORTED|{}", summary.tool_id);
        log_switch_failure(
            db,
            app,
            &summary,
            UnifiedErrorCode::UnsupportedCapability,
            &msg,
        );
        return Err(msg);
    }

    // 外部插件默认无写权限：冷切前必须已在插件中心显式授权。
    // 判据是记录来源，不能用 `adapter.manifest().is_builtin`：声明式外部插件覆盖内置
    // ID 时，启动期补挂的内置 adapter 仍是 is_builtin=true，会把闸门整体跳过。
    if let Err((code, msg)) = crate::plugins::authorize_external_write(
        db,
        Some(&summary.id),
        &summary.tool_id,
        crate::plugins::registry::plugin_source_for(&summary.tool_id),
        crate::plugins::PluginCapability::ClientSwitch,
    ) {
        log_switch_failure(db, app, &summary, code, &msg);
        return Err(msg);
    }

    let settings = load_app_settings(db);
    // claude_sub 与 codex_sub 为 CLI 凭据存储，不强依赖桌面 GUI 安装路径，
    // 也不杀停/重启 Claude Desktop 等无关桌面窗口。
    let is_cli_only = matches!(summary.tool_id.as_str(), "claude_sub" | "codex_sub");
    let exe = if is_cli_only {
        None
    } else {
        match resolve_client_executable(host.as_ref(), &settings, &summary.tool_id) {
            Some(path) => Some(path),
            None => {
                let msg = format!("ERR_SWITCH_CLIENT_NOT_FOUND|{}", summary.tool_id);
                log_switch_failure(db, app, &summary, UnifiedErrorCode::ClientNotFound, &msg);
                return Err(msg);
            }
        }
    };

    let running = if is_cli_only {
        false
    } else {
        match check_client_running_async(host, &summary.tool_id).await {
            Ok(r) => r,
            Err(e) => {
                log_switch_failure(db, app, &summary, UnifiedErrorCode::InternalError, &e);
                return Err(e);
            }
        }
    };

    if running && !force_kill {
        return Err("CLIENT_RUNNING".into());
    }

    // 注意：Trae 的 token 预刷新**不能**放在这里。
    // 预刷新会用库里的 refreshToken 向服务端换新令牌（一次性轮换），而本机在登账号的
    // 磁盘会话可能已经比库里更新（客户端自刷新过）。若先刷新再读磁盘，就会出现
    // 「库里换了新 RT，磁盘上仍是刚被消费掉的旧 RT」或反向回退的错配。
    // 正确顺序是：终止客户端 → 备份 → 回吸磁盘会话（权威） → 再决定是否预刷新
    // → 最后才写回磁盘。预刷新逻辑见下方回吸之后的分支。

    if running {
        let _ = app.emit(
            "qwitch://switch-progress",
            SwitchProgressEvent {
                account_id: summary.id.clone(),
                phase: "closing".into(),
            },
        );
        if let Err(e) = host
            .terminate_client_gracefully(&summary.tool_id, 3000)
            .await
        {
            let msg = e.to_string();
            log_switch_failure(db, app, &summary, UnifiedErrorCode::ClientRunning, &msg);
            return Err(msg);
        }
    }

    // 终止后备份权威会话（避免读到运行中半写文件）；备份失败则重拉原客户端
    let backup = match adapter.backup_session(host.as_ref()).await {
        Ok(b) => b,
        Err(e) => {
            if running {
                if let Some(exe_path) = exe.as_ref() {
                    let _ = host.launch_client(exe_path, &[]);
                }
            }
            let msg = if running {
                format!("ERR_SWITCH_BACKUP_FAILED_RESTARTED|{e}")
            } else {
                format!("ERR_SWITCH_BACKUP_FAILED_UNCHANGED|{e}")
            };
            log_switch_failure(db, app, &summary, UnifiedErrorCode::InternalError, &msg);
            return Err(msg);
        }
    };

    // 本机在登会话若就是「目标账号本人」，回吸会把磁盘上的最新会话并入 cred，
    // 此时不需要（也不应该）再预刷新：磁盘上的令牌就是客户端刚用过的最新一份，
    // 再刷新等于平白消费掉它。
    let mut cred_reclaimed_from_disk = false;

    // 码道切号前把即将被覆盖的本机在登会话回吸进对应账号库：
    // 码道客户端每 1 小时会自动轮换一次性 refreshToken，若直接覆盖而不先回存，
    // 等会儿再切回这个账号时库里只剩旧的已消费 refreshToken，客户端会直接跳「重新登录」。
    if summary.tool_id == "codearts" {
        // 回吸任何一步失败都必须留痕：码道 refreshToken 每小时轮换，回吸失败意味着
        // 库里只剩已被客户端消费的旧令牌，下次切回该账号会跳「重新登录」且无从排查。
        let reclaim_failure = |msg: String| {
            let _ = db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "switch",
                "failed",
                Some(&UnifiedErrorCode::InternalError),
                &msg,
                Some("log.msg.operationFailed"),
                Some(&crate::storage::log_params(&[("label", &summary.label)])),
            );
        };
        match crate::adapter::codearts::CodeArtsAdapter::snapshot_local_envelope(host.as_ref()) {
            Ok(outgoing_env) => {
                if outgoing_env.uid.trim().is_empty()
                    || crate::domain::CredentialEnvelope::is_fallback_uid(&outgoing_env.uid)
                {
                    // 本机在登会话无法归属到具体账号（无 UID / fallback UID），不回吸也不算失败
                } else {
                    match db.find_account_id_by_uid(master_key, "codearts", &outgoing_env.uid) {
                        Ok(Some((outgoing_id, _))) => {
                            if outgoing_id != summary.id {
                                // 锁序：backup_rwlock.read() -> refresh_lock；拿锁后复查冻结态，
                                // 冻结期间不写回凭据，避免与备份导入/导出交错。
                                let _backup_read_guard = match gateway.backup_rwlock() {
                                    Some(rw) => Some(rw.read().await),
                                    None => None,
                                };
                                let reclaim_lock = gateway.refresh_lock_for(&outgoing_id);
                                let _reclaim_guard = reclaim_lock.lock().await;
                                if super::is_migration_frozen(db) {
                                    reclaim_failure("ERR_MIGRATION_FROZEN".into());
                                    drop(_reclaim_guard);
                                    drop(_backup_read_guard);
                                    if let Some(exe_path) = exe.as_ref() {
                                        let _ = host.launch_client(exe_path, &[]);
                                    }
                                    return Err("ERR_MIGRATION_FROZEN".into());
                                }
                                match db.get_account_credential(master_key, &outgoing_id) {
                                    Ok((_, mut existing_cred)) => {
                                        let is_isolated = match &existing_cred.payload {
                                            crate::domain::CredentialPayload::Token {
                                                extra,
                                                ..
                                            } => {
                                                extra.get("codearts_mode").map(String::as_str)
                                                    == Some("isolated_oauth")
                                            }
                                            // LocalSnapshot 形态的隔离账号同样不吸收本机会话
                                            crate::domain::CredentialPayload::LocalSnapshot {
                                                files,
                                                ..
                                            } => files.contains_key("isolated_oauth.json"),
                                            _ => false,
                                        };
                                        let updated_cred = if is_isolated {
                                            // 独立 OAuth 账号保留 Qwitch 自持的 refreshToken 与 DPoP 密钥对，仅更新本机快照
                                            if let (
                                                crate::domain::CredentialPayload::Token {
                                                    extra: dst_extra,
                                                    ..
                                                },
                                                crate::domain::CredentialPayload::Token {
                                                    extra: src_extra,
                                                    ..
                                                },
                                            ) =
                                                (&mut existing_cred.payload, &outgoing_env.payload)
                                            {
                                                if let Some(snap) =
                                                    src_extra.get("session_snapshot_b64")
                                                {
                                                    dst_extra.insert(
                                                        "session_snapshot_b64".to_string(),
                                                        snap.clone(),
                                                    );
                                                }
                                            }
                                            existing_cred
                                        } else {
                                            existing_cred.merge_from(&outgoing_env)
                                        };
                                        if let Err(e) = db.bind_account_credential(
                                            master_key,
                                            &outgoing_id,
                                            None,
                                            &updated_cred,
                                        ) {
                                            reclaim_failure(format!(
                                                "ERR_SWITCH_CODEARTS_RECLAIM_WRITEBACK_FAILED|{e}"
                                            ));
                                        }
                                    }
                                    Err(e) => reclaim_failure(format!(
                                        "ERR_SWITCH_CODEARTS_RECLAIM_READ_FAILED|{e}"
                                    )),
                                }
                            }
                        }
                        Ok(None) => {
                            // 本机在登账号不在 Qwitch 库中，无需回吸
                        }
                        Err(e) => reclaim_failure(format!(
                            "ERR_SWITCH_CODEARTS_RECLAIM_LOOKUP_FAILED|{e}"
                        )),
                    }
                }
            }
            Err(e) => reclaim_failure(format!("ERR_SWITCH_CODEARTS_RECLAIM_SNAPSHOT_FAILED|{e}")),
        }
    } else if matches!(summary.tool_id.as_str(), "trae" | "trae_cn") {
        // Trae 桌面端使用期间可能自动刷新并轮换 refreshToken；切号覆盖前先回吸本机最新会话，
        // 同时保护被切走账号原有的隔离设备身份（trae_device.json），避免下次切回时跳「重新登录」。
        //
        // 回吸任何一步失败都必须留痕（与码道分支一致）：refreshToken 已被客户端轮换时，
        // 回吸失败意味着库里只剩已被消费的旧令牌，下次切回该账号会跳「重新登录」，
        // 若日志里没有任何线索就无从排查。
        let reclaim_failure = |msg: String| {
            let _ = db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "switch",
                "failed",
                Some(&UnifiedErrorCode::InternalError),
                &msg,
                Some("log.msg.operationFailed"),
                Some(&crate::storage::log_params(&[("label", &summary.label)])),
            );
        };
        match adapter.import_from_local(host.as_ref()).await {
            Ok(mut outgoing_env) => {
                if outgoing_env.uid.trim().is_empty()
                    || crate::domain::CredentialEnvelope::is_fallback_uid(&outgoing_env.uid)
                {
                    // 本机在登会话无法归属到具体账号（无 UID / fallback UID），不回吸也不算失败
                } else {
                    match db.find_account_id_by_uid(master_key, &summary.tool_id, &outgoing_env.uid)
                    {
                        Ok(Some((outgoing_id, _))) => {
                            // 无论本机在登的是「别的账号」还是「目标账号本人」，都要回吸：
                            // - 别的账号：避免它被覆盖后库里只剩已被客户端消费的旧 RT；
                            // - 目标账号本人（outgoing_id == summary.id）：磁盘上的令牌是客户端
                            //   刚自刷新过的最新一份，比库里更新。若不回吸而直接 apply_session，
                            //   就会用库里的旧 RT 覆盖磁盘上的新 RT，客户端启动即需重新登录。
                            // 锁序：backup_rwlock.read() -> refresh_lock；拿锁后复查冻结态。
                            let _backup_read_guard = match gateway.backup_rwlock() {
                                Some(rw) => Some(rw.read().await),
                                None => None,
                            };
                            let reclaim_lock = gateway.refresh_lock_for(&outgoing_id);
                            let _reclaim_guard = reclaim_lock.lock().await;
                            if super::is_migration_frozen(db) {
                                reclaim_failure("ERR_MIGRATION_FROZEN".into());
                                drop(_reclaim_guard);
                                drop(_backup_read_guard);
                                if let Some(exe_path) = exe.as_ref() {
                                    let _ = host.launch_client(exe_path, &[]);
                                }
                                return Err("ERR_MIGRATION_FROZEN".into());
                            }
                            match db.get_account_credential(master_key, &outgoing_id) {
                                Ok((_, existing_cred)) => {
                                    // 隔离设备账号：保留库里的 trae_device.json，
                                    // 只吸收磁盘上的 token / 认证条目
                                    crate::commands::preserve_isolated_trae_device_identity(
                                        &existing_cred,
                                        &mut outgoing_env,
                                    );
                                    let updated_cred = existing_cred.merge_from(&outgoing_env);
                                    let is_target = outgoing_id == summary.id;
                                    if let Err(e) = db.bind_account_credential(
                                        master_key,
                                        &outgoing_id,
                                        None,
                                        &updated_cred,
                                    ) {
                                        if is_target {
                                            // 目标账号落库失败不阻断切号：内存里的 cred 仍可用，
                                            // 最坏只是库内凭据滞后，下次保活会重新回吸。
                                            reclaim_failure(format!(
                                                "ERR_SWITCH_TRAE_RECLAIM_TARGET_WRITEBACK_FAILED|{e}"
                                            ));
                                        } else {
                                            reclaim_failure(format!(
                                                "ERR_SWITCH_TRAE_RECLAIM_WRITEBACK_FAILED|{e}"
                                            ));
                                        }
                                    }
                                    if is_target {
                                        // 用磁盘上的权威会话继续切号，后面的 apply_session
                                        // 等价于把磁盘内容原样写回，不会冲掉客户端刚轮换的 RT。
                                        cred = updated_cred;
                                        cred_reclaimed_from_disk = true;
                                    }
                                }
                                Err(e) => reclaim_failure(format!(
                                    "ERR_SWITCH_TRAE_RECLAIM_READ_FAILED|{e}"
                                )),
                            }
                        }
                        Ok(None) => {
                            // 本机在登账号不在 Qwitch 库中，无需回吸
                        }
                        Err(e) => {
                            reclaim_failure(format!("ERR_SWITCH_TRAE_RECLAIM_LOOKUP_FAILED|{e}"))
                        }
                    }
                }
            }
            Err(e) => reclaim_failure(format!("ERR_SWITCH_TRAE_RECLAIM_SNAPSHOT_FAILED|{e}")),
        }
    }

    // Trae CN 启动若发现 token 剩余寿命 <= 24h 会立刻触发 NEED_REFRESH；
    // 写会话前先静默预刷新到新鲜 token（并配合最新的 tokenReleaseAt），让客户端启动直接走 VALID_TOKEN。
    //
    // 必须放在回吸**之后**：此时 cred 已是最权威的一份（磁盘会话优先）。
    // 若刚才是从磁盘回吸到的目标账号会话，则跳过预刷新 —— 磁盘上的令牌就是客户端最新
    // 用过的那份，再刷新等于白消费一次，且失败时会把磁盘的新 RT 写坏。
    //
    // 关键时序：预刷新拿到的新 refreshToken 在这里**只保留在内存**（cred = updated），
    // 不立即落库。落库推迟到 `apply_session` 写盘成功之后（见下方 pending_rotate）。
    // 若在写盘前就把新 RT 落库、而 apply_session 又失败回滚到「预刷新前的旧磁盘会话」，
    // 就会造成「库里是新 RT、磁盘是已被消费的旧 RT」的错配，客户端下次启动直接跳重新登录。
    let mut pending_rotate: Option<crate::domain::CredentialEnvelope> = None;
    let _refresh_guard = if !cred_reclaimed_from_disk {
        // 锁序：backup_rwlock.read() -> refresh_lock；拿锁后再复查冻结态，
        // 冻结期间不得预刷新消费一次性 refreshToken。
        let _backup_read_guard = match gateway.backup_rwlock() {
            Some(rw) => Some(rw.read().await),
            None => None,
        };
        let lock = gateway.refresh_lock_for(&summary.id);
        let guard = lock.lock_owned().await;
        // 客户端关闭期间后台保活或网关 401 刷新可能已完成一次性 RT 轮换，必须在锁内重读最新凭据。
        if let Ok((_, latest_cred)) = db.get_account_credential(master_key, &summary.id) {
            cred = latest_cred;
        }
        if matches!(summary.tool_id.as_str(), "trae" | "trae_cn") && !super::is_migration_frozen(db)
        {
            let now_secs = chrono::Utc::now().timestamp();
            let needs_pre_refresh = crate::adapter::trae::TraeAdapter::token_exp_secs(&cred)
                .is_none_or(|exp| exp - now_secs <= 24 * 3600 + 300);
            if needs_pre_refresh {
                // 刷新失败（离线 / 令牌已被拒）沿用库内凭据继续切号，行为与历史一致。
                if let Ok(Some(updated)) = adapter.force_refresh_credential(&cred).await {
                    // 新 RT 仅为内存态；写盘成功后再持久化（见下方 apply 之后）。
                    pending_rotate = Some(updated.clone());
                    cred = updated;
                }
            }
        }
        Some((guard, _backup_read_guard))
    } else {
        None
    };

    if super::is_migration_frozen(db) {
        drop(_refresh_guard);
        if running {
            if let Some(exe_path) = exe.as_ref() {
                let _ = host.launch_client(exe_path, &[]);
            }
        }
        return Err("ERR_MIGRATION_FROZEN".into());
    }

    let _ = app.emit(
        "qwitch://switch-progress",
        SwitchProgressEvent {
            account_id: summary.id.clone(),
            phase: "writing".into(),
        },
    );

    if let Err(e) = adapter.apply_session(host.as_ref(), &cred).await {
        let note = restore_session_note(adapter, host.as_ref(), &backup).await;
        // 预刷新得到的新 RT 已被上游轮换，旧 RT 必然失效。若在这里把它丢掉，库与盘两侧
        // 都只剩失效的旧 RT，下次刷新必然失败，账号会永久失效、只能重新登录。因此即使
        // 写盘失败也要把新 RT 落库：磁盘停在回滚后的旧会话（客户端需重新登录），但库里
        // 留着有效 RT，下次切号/保活能自愈。
        if let Some(updated) = pending_rotate.take() {
            match db.bind_account_credential(master_key, &summary.id, None, &updated) {
                Ok(_) => {
                    let _ = db.append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "switch",
                        "failed",
                        Some(&UnifiedErrorCode::InternalError),
                        "ERR_SWITCH_ROLLBACK_RT_SAVED",
                        Some("log.msg.switch.rollbackRtSaved"),
                        None,
                    );
                }
                Err(bind_err) => {
                    let _ = db.append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "switch",
                        "failed",
                        Some(&UnifiedErrorCode::InternalError),
                        &format!("ERR_SWITCH_ROLLBACK_RT_BIND_FAILED|{bind_err}"),
                        Some("log.msg.switch.rollbackRtBindFailed"),
                        Some(&crate::storage::log_params(&[(
                            "detail",
                            &bind_err.to_string(),
                        )])),
                    );
                }
            }
        }
        if running {
            drop(_refresh_guard);
            if let Some(exe_path) = exe.as_ref() {
                let _ = host.launch_client(exe_path, &[]);
            }
        } else {
            drop(_refresh_guard);
        }
        // 写盘失败：磁盘已回滚到预刷新前的旧会话；已被这次刷新消费掉的旧 RT 会失效，
        // 靠上面落库的新 RT 在下次切号/保活时自愈，最坏需一次重新登录，但不会永久失效。
        let msg = format!("ERR_SWITCH_WRITE_SESSION_FAILED|{note} / {e}");
        log_switch_failure(db, app, &summary, UnifiedErrorCode::InternalError, &msg);
        return Err(msg);
    }

    // 写盘成功后才持久化预刷新得到的新 RT。此处若落库失败不能丢弃已轮换的新凭据：
    // 重试并留痕；最坏是库内凭据滞后（磁盘已是新 RT，客户端可用），下次保活会再次回吸。
    if let Some(updated) = pending_rotate.take() {
        let mut bound = db.bind_account_credential(master_key, &summary.id, None, &updated);
        if bound.is_err() {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            bound = db.bind_account_credential(master_key, &summary.id, None, &updated);
        }
        if let Err(e) = bound {
            let _ = db.append_action_log_keyed(
                Some(&summary.id),
                &summary.tool_id,
                "switch",
                "failed",
                Some(&UnifiedErrorCode::InternalError),
                &format!("ERR_SWITCH_RT_PERSIST_FAILED|{e}"),
                Some("log.msg.switch.rtPersistFailed"),
                Some(&crate::storage::log_params(&[("detail", &e.to_string())])),
            );
        }
    }
    drop(_refresh_guard);

    let liveness_confirmed = if let Some(exe_path) = exe.as_ref() {
        let _ = app.emit(
            "qwitch://switch-progress",
            SwitchProgressEvent {
                account_id: summary.id.clone(),
                phase: "launching".into(),
            },
        );

        if let Err(e) = host.launch_client(exe_path, &[]) {
            let note = restore_session_note(adapter, host.as_ref(), &backup).await;
            let relaunch_note = if running {
                match host.launch_client(exe_path, &[]) {
                    Ok(()) => format!(" / {}", "ERR_SWITCH_RELAUNCH_OK"),
                    Err(re) => format!(" / ERR_SWITCH_RELAUNCH_FAILED|{re}"),
                }
            } else {
                String::new()
            };
            let msg = format!("ERR_SWITCH_LAUNCH_FAILED|{note}{relaunch_note} / {e}");
            log_switch_failure(db, app, &summary, UnifiedErrorCode::InternalError, &msg);
            return Err(msg);
        }

        // 启动存活轮询：300ms 间隔、总超时 12s、连续两次探测存活才确认。
        //
        // 45s 是历史遗留的保守值：实测 Electron 客户端冷启动通常 1~3s，
        // 45s 只会让「启动失败」变成一次 45 秒的假死等待（期间 UI 一直停在
        // 「重启桌面端」），用户感知就是「切号卡死」。12s 足够覆盖慢启动，
        // 且探测本身已修成不依赖 `ps`，误判概率很低。
        let mut alive = false;
        for _ in 0..40 {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            if check_client_running_async(host, &summary.tool_id)
                .await
                .unwrap_or(false)
            {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                if check_client_running_async(host, &summary.tool_id)
                    .await
                    .unwrap_or(false)
                {
                    alive = true;
                    break;
                }
            }
        }
        if !alive {
            // 迟到进程二次确认：超时后才出现的进程视为启动成功，
            // 不回滚正在读取新会话的客户端
            alive = check_client_running_async(host, &summary.tool_id)
                .await
                .unwrap_or(false);
        }
        // 兜底：主进程未能识别，但客户端进程确实存在（例如 Electron 打包客户端
        // 的主二进制名为 `Electron`，极端情况下识别不出主进程）。
        // 此时**不得**回滚会话快照 —— 回滚会与正在运行的客户端抢同一个会话文件，
        // 把「切换其实已生效」变成「切换被撤销」。
        let mut confirmed = alive;
        if !alive {
            alive = client_process_present_async(host, &summary.tool_id)
                .await
                .unwrap_or(false);
            confirmed = false;
        }
        if !alive {
            let note = restore_session_note(adapter, host.as_ref(), &backup).await;
            // 失败后尽力把原客户端重新拉起，避免用户被留在“客户端已关闭”状态
            let relaunch_note = match host.launch_client(exe_path, &[]) {
                Ok(()) => "ERR_SWITCH_RELAUNCH_OK".to_string(),
                Err(e) => format!("ERR_SWITCH_RELAUNCH_FAILED|{e}"),
            };
            let msg = format!("ERR_SWITCH_ALIVE_TIMEOUT|{note} / {relaunch_note}");
            log_switch_failure(db, app, &summary, UnifiedErrorCode::InternalError, &msg);
            return Err(msg);
        }
        confirmed
    } else {
        true
    };

    // 活跃态落库失败不应把整次切号判为失败：此时会话已写入、客户端已拉起，切换事实上已生效。
    // 若这里 return Err，单账号场景会误导用户以为失败；更严重的是批量冷切的「切回原账号」
    // 判定读的是库内 is_active_on_client，一旦失真会错误跳过切回、把用户留在临停账号上。
    // 因此降级为 note 提示（并留痕），不影响返回结果。
    let mut set_active_err = db.set_active_on_client(&summary.tool_id, &summary.id).err();
    if set_active_err.is_some() {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        set_active_err = db.set_active_on_client(&summary.tool_id, &summary.id).err();
    }
    let active_flag_note = if let Some(e) = set_active_err {
        let _ = db.append_action_log_keyed(
            Some(&summary.id),
            &summary.tool_id,
            "switch",
            "success",
            None,
            &format!("ERR_SWITCH_ACTIVE_FLAG_SAVE_FAILED|{e}"),
            Some("log.msg.switch.activeFlagSaveFailed"),
            Some(&crate::storage::log_params(&[("detail", &e.to_string())])),
        );
        Some(format!("ERR_SWITCH_ACTIVE_STATE_PERSIST_FAILED|{e}"))
    } else {
        None
    };

    let note = combine_switch_notes(liveness_confirmed, active_flag_note);

    let _ = db.append_action_log_keyed(
        Some(&summary.id),
        &summary.tool_id,
        "switch",
        "success",
        None,
        &format!("ERR_SWITCH_DONE|{} / {}", summary.label, summary.uid_masked),
        Some("log.msg.switch.done"),
        Some(&crate::storage::log_params(&[
            ("label", &summary.label),
            ("uid", &summary.uid_masked),
        ])),
    );
    let _ = app.emit(
        "qwitch://switch-progress",
        SwitchProgressEvent {
            account_id: summary.id.clone(),
            phase: "done".into(),
        },
    );
    let _ = app.emit("qwitch://account-updated", &summary.id);
    let _ = app.emit("qwitch://logs-updated", ());

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    tray_blur_suppress_until_ms.store(now_ms.saturating_add(1800), Ordering::SeqCst);
    let app_for_tray = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1800)).await;
        if let Some(tray) = app_for_tray.get_webview_window("tray") {
            if tray.is_visible().unwrap_or(false) && !tray.is_focused().unwrap_or(false) {
                let _ = tray.hide();
            }
        }
    });

    Ok(SwitchDesktopAccountResult {
        switched: true,
        liveness_confirmed,
        note,
    })
}

/// 基于 `AppState` 的真实冷切号实现，供批量冷切领取引擎（`ClientSwitcher`）调用。
///
/// 每次 `switch_to` 复用 `perform_switch_core` 的完整链路，并独占切号哨兵，
/// 与手动切号命令互斥，避免批量与手动同时改本机会话文件。
pub(crate) struct AppStateClientSwitcher {
    pub app: AppHandle,
    pub db: Arc<QwitchDatabase>,
    pub master_key: [u8; 32],
    pub host: Arc<dyn PlatformHost>,
    pub switching_in_progress: Arc<AtomicBool>,
    pub tray_blur_suppress_until_ms: Arc<AtomicU64>,
    pub gateway: Arc<crate::gateway::GatewayRuntime>,
    pub force_kill: bool,
}

impl AppStateClientSwitcher {
    fn resolve_adapter(&self, tool_id: &str) -> Option<Arc<dyn ToolAdapter>> {
        crate::plugins::global_tool_adapter_handle(tool_id)
    }

    fn adapter_map(&self) -> Arc<HashMap<String, Arc<dyn ToolAdapter>>> {
        crate::plugins::global_tool_adapters().unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl crate::scheduler::ClientSwitcher for AppStateClientSwitcher {
    async fn switch_to(&self, account_id: &str) -> Result<(), String> {
        let _guard = SwitchFlagGuard::try_acquire(Arc::clone(&self.switching_in_progress))?;
        let adapters = self.adapter_map();
        perform_switch_core(
            &self.app,
            &self.db,
            &self.master_key,
            &self.host,
            &adapters,
            &self.tray_blur_suppress_until_ms,
            &self.gateway,
            account_id,
            self.force_kill,
        )
        .await?;

        // 豆包工作冷切后需要等客户端写回新账号活跃状态并完成网络会话预热，
        // 避免刚拉起进程就 0ms 打签到写接口触发 710010702。
        if let Ok((summary, cred)) = self.db.get_account_credential(&self.master_key, account_id) {
            if summary.tool_id == "doubaowork" {
                if let Some(adapter) = self.resolve_adapter(&summary.tool_id) {
                    for _ in 0..10 {
                        if adapter
                            .detect_local_active_uid(self.host.as_ref())
                            .as_deref()
                            == Some(cred.uid.as_str())
                        {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
            }
        }
        Ok(())
    }

    fn switching_busy(&self) -> bool {
        self.switching_in_progress
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    fn current_active_account_id(&self, tool_id: &str) -> Option<String> {
        // 优先用磁盘权威活跃态：批量冷切的「切回原账号」判定依赖此值，若只信库内标记，
        // 一旦 set_active_on_client 落库失败导致库内滞后，就会错误跳过切回、把用户留在
        // 临停账号上。适配器能识别本机在登 uid 时以磁盘为准，识别不到再退回库内标记。
        if let Some(adapter) = self.resolve_adapter(tool_id) {
            for uid in adapter.detect_local_active_uids(self.host.as_ref()) {
                let trimmed = uid.trim();
                if !trimmed.is_empty()
                    && !crate::domain::CredentialEnvelope::is_fallback_uid(trimmed)
                {
                    if let Ok(Some((id, _))) =
                        self.db
                            .find_account_id_by_uid(&self.master_key, tool_id, trimmed)
                    {
                        return Some(id);
                    }
                }
            }
        }
        self.db.get_active_account_id(tool_id).ok().flatten()
    }
}

/// 切号结果附带的提示码：存活未确认与活跃态落库失败同时出现时用 `|` 串接，
/// 让前端 `localizeBackendError` 能把第二个码当嵌套 detail 本地化。
fn combine_switch_notes(
    liveness_confirmed: bool,
    active_flag_note: Option<String>,
) -> Option<String> {
    let mut note = if liveness_confirmed {
        None
    } else {
        Some("ERR_SWITCH_LIVENESS_UNCONFIRMED".to_string())
    };
    if let Some(af) = active_flag_note {
        note = Some(match note {
            Some(n) => format!("{n}|{af}"),
            None => af,
        });
    }
    note
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_notes_join_with_pipe_so_nested_code_localizes() {
        assert_eq!(combine_switch_notes(true, None), None);
        assert_eq!(
            combine_switch_notes(false, None).as_deref(),
            Some("ERR_SWITCH_LIVENESS_UNCONFIRMED")
        );
        assert_eq!(
            combine_switch_notes(
                true,
                Some("ERR_SWITCH_ACTIVE_STATE_PERSIST_FAILED|disk full".into())
            )
            .as_deref(),
            Some("ERR_SWITCH_ACTIVE_STATE_PERSIST_FAILED|disk full")
        );
        assert_eq!(
            combine_switch_notes(
                false,
                Some("ERR_SWITCH_ACTIVE_STATE_PERSIST_FAILED|disk full".into())
            )
            .as_deref(),
            Some(
                "ERR_SWITCH_LIVENESS_UNCONFIRMED|ERR_SWITCH_ACTIVE_STATE_PERSIST_FAILED|disk full"
            )
        );
    }
    #[test]
    fn switch_guard_rejects_concurrent_acquire_and_resets_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        let first = SwitchFlagGuard::try_acquire(Arc::clone(&flag)).expect("first acquires");
        assert!(flag.load(Ordering::SeqCst));
        assert!(SwitchFlagGuard::try_acquire(Arc::clone(&flag)).is_err());
        drop(first);
        assert!(!flag.load(Ordering::SeqCst), "持有者结束后释放互斥");
        let _second =
            SwitchFlagGuard::try_acquire(Arc::clone(&flag)).expect("second acquires after release");
    }
}
