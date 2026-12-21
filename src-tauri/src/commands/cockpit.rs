use std::sync::Arc;
use tauri::State;

use crate::commands::AppState;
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
        let eligible =
            collect_same_model_alternatives(pool, &model_id, "", &cooldowns, now_ms, None);
        if !eligible.iter().any(|m| m.account_id == target_account_id) {
            return Err("ERR_COCKPIT_OVERRIDE_INVALID_CANDIDATE".to_string());
        }
        let (prev_bucket_key, prev_reset_at) = db
            .list_accounts(None)
            .ok()
            .and_then(|accounts| {
                accounts
                    .into_iter()
                    .find(|a| a.id == previous_account_id)
                    .map(|a| {
                        let b = pick_account_bottleneck_bucket(a.latest_quota.as_ref());
                        (b.bucket_key, b.reset_at)
                    })
            })
            .unwrap_or((None, None));
        gateway.set_manual_override(
            pool_id,
            model_id,
            target_account_id,
            previous_account_id,
            prev_reset_at,
            prev_bucket_key,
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

/// 手动切换驾驶舱观察的路由计划。
#[tauri::command]
pub async fn cockpit_select_plan(
    state: State<'_, AppState>,
    pool_id: Option<String>,
) -> Result<CockpitSnapshot, String> {
    let gateway = Arc::clone(&state.gateway);
    gateway.set_selected_cockpit_pool(pool_id);
    tokio::task::spawn_blocking(move || gateway.build_cockpit_snapshot())
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}
