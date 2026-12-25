use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

use crate::commands::{load_app_settings, AppState, SETTINGS_KEY};
use crate::domain::AppSettingsDto;
use crate::gateway::cockpit::{pick_account_bottleneck_bucket, CockpitSnapshot};
use crate::gateway::scheduler::collect_same_model_alternatives;

/// 读取当前网关驾驶舱快照（主窗轻处置条与 M2 悬浮胶囊共用）。
#[tauri::command]
pub async fn cockpit_get_snapshot(state: State<'_, AppState>) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot())
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 快捷切换同模型可用出口：校验硬过滤与同模型锁后写入运行期 Override。
#[tauri::command]
pub async fn cockpit_quick_switch(
    state: State<'_, AppState>,
    pool_id: String,
    model_id: String,
    target_account_id: String,
    previous_account_id: String,
) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    tokio::task::spawn_blocking(move || {
        let cooldowns = gateway.cooldown_snapshot();
        let pools = db
            .list_pools(&master_key, &cooldowns)
            .map_err(|e| e.to_string())?;
        let pool = pools
            .iter()
            .find(|p| p.id == pool_id)
            .ok_or_else(|| "ERR_COCKPIT_OVERRIDE_INVALID_CANDIDATE".to_string())?;
        let now_ms = chrono::Utc::now().timestamp_millis();
        let running_clients = gateway.running_clients_for_pool_sync(pool);
        let eligible = collect_same_model_alternatives(
            pool,
            &model_id,
            "",
            &cooldowns,
            now_ms,
            Some(&running_clients),
        );
        if !eligible.iter().any(|m| m.account_id == target_account_id) {
            return Err("ERR_COCKPIT_OVERRIDE_INVALID_CANDIDATE".to_string());
        }
        let (prev_bucket_key, prev_reset_at, prev_remaining_percent) = db
            .list_accounts(None)
            .ok()
            .and_then(|accounts| {
                accounts
                    .into_iter()
                    .find(|a| a.id == previous_account_id)
                    .map(|a| {
                        let b = pick_account_bottleneck_bucket(a.latest_quota.as_ref());
                        (b.bucket_key, b.reset_at, b.remaining_percent)
                    })
            })
            .unwrap_or((None, None, None));
        gateway.set_manual_override(
            pool_id,
            model_id,
            target_account_id,
            previous_account_id,
            prev_reset_at,
            prev_bucket_key,
            prev_remaining_percent,
        );
        gateway.build_cockpit_snapshot()
    })
    .await
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 一键切回原账号：移除运行期 Override 并同步清理该 `(pool_id, model_id)` 的粘性亲和。
#[tauri::command]
pub async fn cockpit_clear_override(
    state: State<'_, AppState>,
    pool_id: String,
    model_id: String,
) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    gateway.clear_manual_override(&pool_id, &model_id);
    tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot())
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 一键暂停异常 Agent（仅本次运行有效，立即中止其在途请求且不改本地客户端配置）。
#[tauri::command]
pub async fn cockpit_pause_agent(
    state: State<'_, AppState>,
    agent_id: String,
) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    gateway.pause_agent(&agent_id);
    tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot())
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 一键恢复已暂停 Agent。
#[tauri::command]
pub async fn cockpit_resume_agent(
    state: State<'_, AppState>,
    agent_id: String,
) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    gateway.resume_agent(&agent_id);
    tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot())
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 关闭一条未读预警。
#[tauri::command]
pub async fn cockpit_dismiss_alert(
    state: State<'_, AppState>,
    alert_id: String,
) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    gateway.dismiss_cockpit_alert(&alert_id);
    tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot())
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 手动切换驾驶舱观察的路由计划与聚焦 Agent。
#[tauri::command]
pub async fn cockpit_select_plan(
    state: State<'_, AppState>,
    pool_id: Option<String>,
    agent_id: Option<String>,
) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    gateway.set_selected_cockpit_context(pool_id, agent_id);
    tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot())
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 切换悬浮胶囊形态：`collapsed` | `docked_left` | `docked_right` | `expanded`。
#[tauri::command]
pub async fn capsule_set_mode(
    app: AppHandle,
    mode: String,
    expanded_height: Option<f64>,
) -> Result<String, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_c = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(crate::capsule::set_capsule_mode(
            &app_c,
            &mode,
            expanded_height,
        ));
    })
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?;
    rx.await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 临时隐藏悬浮胶囊（会议/演示场景一键隐藏，不改变启用开关）。
#[tauri::command]
pub async fn capsule_hide(app: AppHandle) -> Result<(), String> {
    let app_c = app.clone();
    app.run_on_main_thread(move || {
        crate::capsule::hide_capsule(&app_c);
    })
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))
}

/// 切换悬浮胶囊可见性（托盘菜单与设置页快捷按钮调用）。
#[tauri::command]
pub async fn capsule_toggle_visible(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    let settings =
        crate::storage::db_call(&state.db, |db| Ok::<_, String>(load_app_settings(db))).await?;
    if !settings.capsule_enabled {
        return Ok(false);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_c = app.clone();
    app.run_on_main_thread(move || {
        let _ = tx.send(crate::capsule::toggle_capsule_visible(&app_c, &settings));
    })
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?;
    rx.await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 动态开关悬浮胶囊防截屏/录屏保护（立即生效并持久化）。
#[tauri::command]
pub async fn capsule_set_exclude_capture(
    app: AppHandle,
    state: State<'_, AppState>,
    exclude: bool,
) -> Result<AppSettingsDto, String> {
    let db = Arc::clone(&state.db);
    let updated = tokio::task::spawn_blocking(move || {
        let mut out = load_app_settings(&db);
        db.update_json_setting(SETTINGS_KEY, |raw| {
            let mut cur = raw
                .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                .unwrap_or_default();
            cur.capsule_exclude_from_capture = exclude;
            out = cur.clone();
            Ok(Some(serde_json::to_string(&cur)?))
        })
        .map_err(|e| e.to_string())?;
        Ok::<_, String>(out)
    })
    .await
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))??;

    crate::capsule::apply_capsule_content_protection(&app, exclude);
    let _ = app.emit("qwitch://settings-updated", &updated);
    Ok(updated)
}

/// 切换悬浮驾驶舱固定置顶常驻模式（立即生效并持久化）。
#[tauri::command]
pub async fn capsule_set_pinned(
    app: AppHandle,
    state: State<'_, AppState>,
    pinned: bool,
) -> Result<AppSettingsDto, String> {
    let db = Arc::clone(&state.db);
    let updated = tokio::task::spawn_blocking(move || {
        let mut out = load_app_settings(&db);
        db.update_json_setting(SETTINGS_KEY, |raw| {
            let mut cur = raw
                .and_then(|j| serde_json::from_str::<AppSettingsDto>(j).ok())
                .unwrap_or_default();
            cur.capsule_pinned = pinned;
            out = cur.clone();
            Ok(Some(serde_json::to_string(&cur)?))
        })
        .map_err(|e| e.to_string())?;
        Ok::<_, String>(out)
    })
    .await
    .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))??;

    let app_c = app.clone();
    let _ = app.run_on_main_thread(move || {
        crate::capsule::apply_capsule_pinned(&app_c, pinned);
    });
    let _ = app.emit("qwitch://settings-updated", &updated);
    Ok(updated)
}

/// 最小权限启停本地网关（供隔离悬浮驾驶舱窗口调用，不返回完整工作区状态）。
#[tauri::command]
pub async fn capsule_toggle_gateway(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<bool, String> {
    crate::commands::pools::toggle_gateway_running(&app, &state).await
}

/// 从悬浮胶囊唤起主窗口并导航至指定页面/Agent。
#[tauri::command]
pub fn capsule_open_main_target(
    app: AppHandle,
    nav: Option<String>,
    agent_id: Option<String>,
) -> Result<(), String> {
    crate::commands::present_main_window(&app);
    if nav.is_some() || agent_id.is_some() {
        let mut payload = serde_json::Map::new();
        if let Some(n) = nav {
            payload.insert("nav".to_string(), serde_json::Value::String(n));
        }
        if let Some(a) = agent_id {
            payload.insert("agentId".to_string(), serde_json::Value::String(a));
        }
        let _ = app.emit("qwitch://navigate", serde_json::Value::Object(payload));
    }
    Ok(())
}
