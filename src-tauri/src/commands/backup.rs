use chrono::Utc;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::{AppHandle, Emitter, State};
use zeroize::Zeroizing;

use crate::storage::backup::{
    decode_encrypted_backup_owned, encode_encrypted_backup_bytes, write_backup_file_atomic,
    ApplyBackupResult, BackupConflictStrategy, BackupError, BackupMode, BackupPreviewReport,
    ExportBackupResult, LARGE_SNAPSHOT_MAX_CIPHER_BYTES,
};

use super::{is_migration_frozen, set_migration_frozen, AppState};

/// backup_rwlock 写锁的最长等待时间。网关 401 刷新在 read guard 内做网络请求
/// （可达数十秒，多账号并发 401 时更久），超过这个时限导出/导入按超时失败，
/// 给用户明确反馈而不是无限期卡住。
const BACKUP_LOCK_WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

fn ensure_backup_extension(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.ends_with(".qwitch-backup") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.qwitch-backup")
    }
}

/// 选择加密备份保存路径（macOS 必须在主线程调用 rfd）。
#[tauri::command]
pub async fn pick_backup_save_path(app: AppHandle) -> Option<String> {
    let default_name = format!(
        "qwitch-backup-{}.qwitch-backup",
        Utc::now().format("%Y%m%d")
    );
    #[cfg(target_os = "macos")]
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let app_c = app.clone();
        let spawn = app.run_on_main_thread(move || {
            let mut dialog = rfd::FileDialog::new()
                .add_filter("Qwitch Backup", &["qwitch-backup"])
                .set_file_name(&default_name);
            if let Some(win) = app_c.get_webview_window("main") {
                dialog = dialog.set_parent(&win);
            }
            let picked = dialog
                .save_file()
                .map(|p| ensure_backup_extension(&p.to_string_lossy()));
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
        tokio::task::spawn_blocking(move || {
            rfd::FileDialog::new()
                .add_filter("Qwitch Backup", &["qwitch-backup"])
                .set_file_name(&default_name)
                .save_file()
                .map(|p| ensure_backup_extension(&p.to_string_lossy()))
        })
        .await
        .ok()
        .flatten()
    }
}

async fn restore_gateway_if_needed(
    app: &AppHandle,
    state: &AppState,
    was_running: bool,
) -> Result<(), String> {
    let _ctrl_guard = super::pools::gateway_control_lock().lock().await;
    if !was_running || state.gateway.is_running() {
        return Ok(());
    }
    let res = state
        .gateway
        .start_server(
            Arc::clone(&state.db),
            state.master_key,
            crate::plugins::global_tool_adapters().unwrap_or_default(),
        )
        .await;
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    res.map(|_| ())
}

#[tauri::command]
pub async fn export_encrypted_backup(
    app: AppHandle,
    state: State<'_, AppState>,
    file_path: String,
    mode: BackupMode,
    include_large_snapshots: bool,
    passphrase: String,
    freeze_after_export: bool,
) -> Result<ExportBackupResult, String> {
    let pass = Zeroizing::new(passphrase);
    if pass.chars().count() < crate::storage::backup::MIN_PASSPHRASE_LEN {
        return Err(BackupError::PassphraseTooShort.to_string());
    }
    if state.switching_in_progress.load(Ordering::SeqCst) {
        return Err(BackupError::Busy.to_string());
    }

    let target_path = PathBuf::from(ensure_backup_extension(&file_path));
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;

    // 1. 持调度器队列锁 + 全局写锁，原子读取 11 表快照后立即释放。
    //    锁序必须与批量任务（scheduler）一致：先 queue_lock 再 backup_rwlock——
    //    批量在持有 queue_lock 期间逐账号取 backup_rwlock.read()，若备份命令
    //    反序先取 write 锁会与之互相等待（tokio RwLock 写优先 → 死锁）。
    //    write 锁必须带超时：网关 401 刷新在 read guard 内做网络请求（可达数十秒，
    //    多账号并发时更久），无限等待会让导出按钮看起来永久卡死且无任何反馈。
    // 若勾选「导出后冻结旧机」，必须在快照前先停服并在持写锁期间置位冻结，
    // 防止 PBKDF2 加密与写盘窗口内保活/自动刷新/401 刷新消费刚打进备份的一次性 Refresh Token。
    let was_gateway_running = {
        let _ctrl_guard = super::pools::gateway_control_lock().lock().await;
        let running = state.gateway.is_running();
        if freeze_after_export && running {
            state.gateway.stop_server_and_wait().await;
        }
        running
    };

    let snapshot_res: Result<(crate::storage::backup::BackupPayload, bool), String> = async {
        let _queue_guard = tokio::time::timeout(
            BACKUP_LOCK_WAIT_TIMEOUT,
            state.scheduler.acquire_exclusive_guard(),
        )
        .await
        .map_err(|_| {
            crate::runtime_log::warn("backup", "export: wait exclusive scheduler guard timed out");
            BackupError::LockTimeout.to_string()
        })?;
        let _backup_write_guard =
            tokio::time::timeout(BACKUP_LOCK_WAIT_TIMEOUT, state.backup_rwlock.write())
                .await
                .map_err(|_| {
                    crate::runtime_log::warn(
                        "backup",
                        "export: wait backup_rwlock write timed out (in-flight refresh?)",
                    );
                    BackupError::LockTimeout.to_string()
                })?;
        if state.switching_in_progress.load(Ordering::SeqCst) {
            return Err(BackupError::Busy.to_string());
        }
        let db_snap = Arc::clone(&db);
        let (prev_frozen, payload) = crate::storage::db_call(&db_snap, move |db| {
            let prev_frozen = is_migration_frozen(db);
            let payload = db
                .build_backup_payload(&master_key, mode, include_large_snapshots)
                .map_err(|e| e.to_string())?;
            if freeze_after_export {
                set_migration_frozen(db, true).map_err(|e| e.to_string())?;
            }
            Ok::<_, String>((prev_frozen, payload))
        })
        .await?;
        Ok((payload, prev_frozen))
    }
    .await;

    let (payload, prev_frozen) = match snapshot_res {
        Ok(pair) => pair,
        Err(err) => {
            if freeze_after_export {
                let _ = restore_gateway_if_needed(&app, &state, was_gateway_running).await;
            }
            return Err(err);
        }
    };

    let needs_reauth_labels: Vec<String> = payload
        .accounts
        .iter()
        .filter(|a| a.needs_reauth)
        .map(|a| a.label.clone())
        .collect();
    let accounts_count = payload.accounts.len();
    let api_providers_count = payload.api_providers.len();
    let pools_count = payload.account_pools.len();

    // 2. 在 blocking 线程池执行压缩、PBKDF2 派生、AES-GCM 加密与 fsync 原子写盘
    let write_path = target_path.clone();
    let write_res = tokio::task::spawn_blocking(move || -> Result<u64, String> {
        let (bytes, _header) = encode_encrypted_backup_bytes(
            &master_key,
            mode,
            include_large_snapshots,
            pass.as_str(),
            &payload,
        )
        .map_err(|e| e.to_string())?;
        write_backup_file_atomic(&write_path, &bytes).map_err(|e| e.to_string())?;
        Ok(bytes.len() as u64)
    })
    .await
    .map_err(|e| format!("ERR_BACKUP_TASK_FAILED|{e}"));

    let file_size_bytes = match write_res {
        Ok(Ok(size)) => size,
        Ok(Err(e)) => {
            if freeze_after_export {
                let _ = crate::storage::db_call(&state.db, move |db| {
                    set_migration_frozen(db, prev_frozen).map_err(|err| err.to_string())
                })
                .await;
                let _ = restore_gateway_if_needed(&app, &state, was_gateway_running).await;
            }
            return Err(e);
        }
        Err(e) => {
            if freeze_after_export {
                let _ = crate::storage::db_call(&state.db, move |db| {
                    set_migration_frozen(db, prev_frozen).map_err(|err| err.to_string())
                })
                .await;
                let _ = restore_gateway_if_needed(&app, &state, was_gateway_running).await;
            }
            return Err(e);
        }
    };

    // 3. 落盘成功后，广播冻结状态变更（写锁释放前已完成冻结落库）
    let frozen = if freeze_after_export {
        let _ = app.emit("qwitch://migration-freeze-changed", true);
        let _ = app.emit("qwitch://pool-workspace-updated", ());
        true
    } else {
        crate::storage::db_call(&state.db, |db| Ok::<_, String>(is_migration_frozen(db)))
            .await
            .unwrap_or(false)
    };

    Ok(ExportBackupResult {
        file_path: target_path.to_string_lossy().to_string(),
        mode,
        file_size_bytes,
        accounts_count,
        api_providers_count,
        pools_count,
        needs_reauth_labels,
        frozen,
    })
}

fn read_backup_file_bounded(path: &PathBuf) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let max_file_len =
        (LARGE_SNAPSHOT_MAX_CIPHER_BYTES + crate::storage::backup::MAX_HEADER_BYTES + 64) as u64;
    let file = std::fs::File::open(path).map_err(|e| BackupError::Io(e.to_string()).to_string())?;
    let meta = file
        .metadata()
        .map_err(|e| BackupError::Io(e.to_string()).to_string())?;
    if meta.len() == 0 {
        return Err(BackupError::InvalidMagic.to_string());
    }
    // 不信任 stat 与 read 之间的大小：按实际读取字节数截断到上限 +1，超限即拒绝，
    // 防止文件在检查后被替换/追加导致无界分配。
    let mut buf = Vec::with_capacity(meta.len().min(4 * 1024 * 1024) as usize);
    file.take(max_file_len + 1)
        .read_to_end(&mut buf)
        .map_err(|e| BackupError::Io(e.to_string()).to_string())?;
    if buf.len() as u64 > max_file_len {
        return Err(BackupError::PayloadTooLarge.to_string());
    }
    Ok(buf)
}

#[tauri::command]
pub async fn preview_encrypted_backup(
    state: State<'_, AppState>,
    file_path: String,
    passphrase: String,
) -> Result<BackupPreviewReport, String> {
    let pass = Zeroizing::new(passphrase);
    let path = PathBuf::from(file_path.trim());
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let current_port = state.gateway.runtime_state().port;

    tokio::task::spawn_blocking(move || -> Result<BackupPreviewReport, String> {
        let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let raw = read_backup_file_bounded(&path)?;
        let (header, payload) =
            decode_encrypted_backup_owned(raw, pass.as_str()).map_err(|e| e.to_string())?;
        let mut report = db
            .preview_backup_payload(&master_key, &header, &payload, current_port)
            .map_err(|e| e.to_string())?;
        report.backup_file_size_bytes = file_size;
        Ok(report)
    })
    .await
    .map_err(|e| format!("ERR_BACKUP_TASK_FAILED|{e}"))?
}

#[tauri::command]
pub async fn apply_encrypted_backup(
    app: AppHandle,
    state: State<'_, AppState>,
    file_path: String,
    passphrase: String,
    conflict_strategy: BackupConflictStrategy,
) -> Result<ApplyBackupResult, String> {
    let pass = Zeroizing::new(passphrase);
    if state.switching_in_progress.load(Ordering::SeqCst) {
        return Err(BackupError::Busy.to_string());
    }

    let path = PathBuf::from(file_path.trim());
    // 先在阻塞线程池读取并解密校验备份文件，再停服与获取排他锁：
    // 口令错误或文件损坏时绝不停止正在运行的网关，也不持排他锁跑 600k PBKDF2。
    let (header, payload) = tokio::task::spawn_blocking(move || {
        let raw = read_backup_file_bounded(&path)?;
        decode_encrypted_backup_owned(raw, pass.as_str()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_BACKUP_TASK_FAILED|{e}"))??;

    let was_gateway_running = {
        let _ctrl_guard = super::pools::gateway_control_lock().lock().await;
        let running = state.gateway.is_running();
        if running {
            // 与 pools.rs 的池重建同款：等 accept 循环与已接受连接排空（上限 3s）。
            // 只发同步停止信号的话，in-flight 流式请求仍持旧凭据，可能在导入事务
            // 进行中/结束后继续写 routing trace 或对已替换账号 bind 凭据。
            state.gateway.stop_server_and_wait().await;
            let _ = app.emit("qwitch://pool-workspace-updated", ());
        }
        running
    };

    let db = Arc::clone(&state.db);
    let data_dir = match state.host.qwitch_data_dir() {
        Ok(dir) => dir,
        Err(e) => {
            let _ = restore_gateway_if_needed(&app, &state, was_gateway_running).await;
            return Err(e.to_string());
        }
    };
    let rollback_probe_dir = data_dir.clone();
    let master_key = state.master_key;
    let current_port = state.gateway.runtime_state().port;

    let apply_res: Result<ApplyBackupResult, String> = async {
        // 锁序：wiring_write_gate -> scheduler_exclusive_guard -> backup_rwlock -> refresh_lock
        let _wiring_gate = super::pools::wiring_write_gate().lock().await;
        // 锁序与批量任务一致：先 backup_gate 写闸门再 backup_rwlock（见 export 中注释）
        let _queue_guard = tokio::time::timeout(
            BACKUP_LOCK_WAIT_TIMEOUT,
            state.scheduler.acquire_exclusive_guard(),
        )
        .await
        .map_err(|_| {
            crate::runtime_log::warn("backup", "import: wait exclusive scheduler guard timed out");
            BackupError::LockTimeout.to_string()
        })?;
        let _backup_write_guard =
            tokio::time::timeout(BACKUP_LOCK_WAIT_TIMEOUT, state.backup_rwlock.write())
                .await
                .map_err(|_| {
                    crate::runtime_log::warn(
                        "backup",
                        "import: wait backup_rwlock write timed out (in-flight refresh?)",
                    );
                    BackupError::LockTimeout.to_string()
                })?;
        if state.switching_in_progress.load(Ordering::SeqCst) {
            return Err(BackupError::Busy.to_string());
        }

        tokio::task::spawn_blocking(move || -> Result<ApplyBackupResult, String> {
            db.apply_backup_payload(
                &data_dir,
                &master_key,
                &header,
                &payload,
                conflict_strategy,
                current_port,
            )
            .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("ERR_BACKUP_TASK_FAILED|{e}"))?
    }
    .await;

    let result = match apply_res {
        Ok(res) => res,
        Err(err) => {
            if let Err(restart_err) =
                restore_gateway_if_needed(&app, &state, was_gateway_running).await
            {
                crate::runtime_log::error(
                    "backup",
                    &format!("import failed and gateway restart also failed: {restart_err}"),
                );
            }
            let bak = rollback_probe_dir.join("qwitch.db.pre-import.bak");
            if bak.exists() {
                return Err(format!(
                    "{err}|ERR_BACKUP_IMPORT_ROLLBACK_AVAILABLE|{}",
                    bak.display()
                ));
            }
            return Err(err);
        }
    };

    // 提交后内存态水合与同步：
    // 1) 导入的 plugin_states 覆盖了内置插件的 added/enabled，必须重新应用到内存注册表，
    //    否则列表/网关调度/路由会一直沿用导入前的旧状态直到重启；
    // 2) API 厂商重建；
    // 3) 发布快照并失效路由快照缓存（导入后的方案/绑定/插件状态均已变化）。
    let stored_plugin_states =
        crate::storage::db_call(&state.db, |db| db.list_plugin_states()).await;
    let providers = crate::storage::db_call(&state.db, |db| db.list_api_providers()).await;
    if let Ok(mut reg) = state.plugins.write() {
        // 读取失败时跳过对应同步，而不是把空列表喂给 sync_api_providers：
        // 后者会先清空全部 api_* 记录，一次瞬时读失败会打掉整个 API 资产路由。
        if let Ok(states) = &stored_plugin_states {
            reg.apply_stored_states(states);
        }
        if let Ok(providers) = &providers {
            reg.sync_api_providers(providers);
        }
        crate::plugins::sync_global_registry_snapshot(&reg);
    }
    state.gateway.invalidate_routing_snapshot();
    let _ = crate::storage::db_call(&state.db, |db| db.hydrate_live_model_registries()).await;
    if let Err(err) = state.gateway.set_port(result.effective_gateway_port) {
        eprintln!("[backup] 导入后同步网关端口失败: {err}");
    }
    state
        .close_to_tray_cached
        .store(result.effective_close_to_tray, Ordering::Relaxed);

    let _ = app.emit("qwitch://account-updated", ());
    let _ = app.emit("qwitch://logs-updated", ());
    let _ = app.emit("qwitch://plugins-updated", ());
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    let _ = app.emit("qwitch://api-providers-updated", ());
    let settings = super::load_app_settings(&state.db);
    state
        .gateway
        .set_passive_refresh_enabled(settings.quota_alert_enabled || settings.capsule_enabled);
    state
        .capsule_pinned
        .store(settings.capsule_pinned, Ordering::SeqCst);
    state
        .capsule_exclude_capture
        .store(settings.capsule_exclude_from_capture, Ordering::SeqCst);
    crate::refresh_tray_locale(&app, &settings.locale);
    let _ = app.emit("qwitch://settings-updated", settings);

    // 导入前网关在运行：导入事务提交并同步端口后必须重新拉起，否则会静默停摆。
    // 启动失败明确上报给调用方（并留日志），不能吞掉错误假装成功。
    if let Err(err) = restore_gateway_if_needed(&app, &state, was_gateway_running).await {
        eprintln!("[backup] 导入完成但网关重启失败: {err}");
        return Err(err);
    }

    Ok(result)
}

#[tauri::command]
pub async fn get_migration_freeze_status(state: State<'_, AppState>) -> Result<bool, String> {
    Ok(is_migration_frozen(&state.db))
}

#[tauri::command]
pub async fn resume_after_migration_freeze(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    set_migration_frozen(&state.db, false).map_err(|e| e.to_string())?;
    let _ = app.emit("qwitch://migration-freeze-changed", false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_backup_extension_appends_suffix_once_and_trims_whitespace() {
        assert_eq!(ensure_backup_extension("/tmp/a"), "/tmp/a.qwitch-backup");
        assert_eq!(
            ensure_backup_extension("  /tmp/a  "),
            "/tmp/a.qwitch-backup"
        );
        assert_eq!(
            ensure_backup_extension("/tmp/a.qwitch-backup"),
            "/tmp/a.qwitch-backup"
        );
    }

    #[test]
    fn read_backup_file_bounded_rejects_empty_and_oversized_and_reads_normal() {
        let dir = std::env::temp_dir().join(format!("qwitch-cmd-backup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        // 空文件：按魔数缺失拒绝
        let empty = dir.join("empty.qwitch-backup");
        std::fs::write(&empty, b"").unwrap();
        let err = read_backup_file_bounded(&empty).unwrap_err();
        assert!(err.contains("ERR_BACKUP_INVALID_MAGIC"), "{err}");

        // 正常文件：原样读回
        let ok_file = dir.join("ok.qwitch-backup");
        std::fs::write(&ok_file, b"hello").unwrap();
        assert_eq!(read_backup_file_bounded(&ok_file).unwrap(), b"hello");

        // 超过上限：拒绝（稀疏文件，不实际占用磁盘）
        let big = dir.join("big.qwitch-backup");
        let max_file_len = (LARGE_SNAPSHOT_MAX_CIPHER_BYTES
            + crate::storage::backup::MAX_HEADER_BYTES
            + 64) as u64;
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(max_file_len + 1).unwrap();
        let err = read_backup_file_bounded(&big).unwrap_err();
        assert!(err.contains("ERR_BACKUP_PAYLOAD_TOO_LARGE"), "{err}");

        // 不存在的文件：IO 错误
        let err = read_backup_file_bounded(&dir.join("missing.qwitch-backup")).unwrap_err();
        assert!(err.contains("ERR_BACKUP_IO"), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
