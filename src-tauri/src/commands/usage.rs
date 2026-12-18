use chrono::Utc;
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::{AppHandle, Emitter, State};

use crate::domain::ApiModelPriceEntry;
use crate::storage::usage::{GatewayUsageOverview, UsagePurgeRequest, UsagePurgeResult};

use super::AppState;

#[tauri::command]
pub async fn get_gateway_usage_overview_cmd(
    state: State<'_, AppState>,
    days: u32,
    agent_id: Option<String>,
    pool_id: Option<String>,
    tool_id: Option<String>,
) -> Result<GatewayUsageOverview, String> {
    let db = Arc::clone(&state.db);
    let ag = agent_id.filter(|s| !s.trim().is_empty() && s != "all");
    let pid = pool_id.filter(|s| !s.trim().is_empty() && s != "all");
    let tid = tool_id.filter(|s| !s.trim().is_empty() && s != "all");
    tokio::task::spawn_blocking(move || {
        db.query_gateway_usage_overview(days, ag.as_deref(), pid.as_deref(), tid.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_USAGE_TASK_FAILED|{e}"))?
}

#[tauri::command]
pub async fn get_api_model_pricing_cmd(
    state: State<'_, AppState>,
) -> Result<HashMap<String, ApiModelPriceEntry>, String> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || db.get_api_model_pricing().map_err(|e| e.to_string()))
        .await
        .map_err(|e| format!("ERR_USAGE_TASK_FAILED|{e}"))?
}

#[tauri::command]
pub async fn save_api_model_pricing_cmd(
    state: State<'_, AppState>,
    pricing: HashMap<String, ApiModelPriceEntry>,
) -> Result<(), String> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        db.save_api_model_pricing(&pricing)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_USAGE_TASK_FAILED|{e}"))?
}

/// 删除一条参考单价（显式删除，而不是"把价格改成 0"）。
#[tauri::command]
pub async fn delete_api_model_pricing_cmd(
    state: State<'_, AppState>,
    model: String,
) -> Result<bool, String> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        db.delete_api_model_pricing(&model)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_USAGE_TASK_FAILED|{e}"))?
}

/// 清理观测账本（聚合行 + 可选明细流水 + 可选孤儿单价）。
#[tauri::command]
pub async fn purge_gateway_usage_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    request: UsagePurgeRequest,
) -> Result<UsagePurgeResult, String> {
    let db = Arc::clone(&state.db);
    let result = tokio::task::spawn_blocking(move || {
        db.purge_gateway_usage(&request).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_USAGE_TASK_FAILED|{e}"))??;
    if result.deleted_trace_rows > 0 {
        let _ = app.emit("qwitch://pool-workspace-updated", ());
    }
    Ok(result)
}

#[tauri::command]
pub async fn export_gateway_usage_csv_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    days: u32,
    agent_id: Option<String>,
    pool_id: Option<String>,
    tool_id: Option<String>,
) -> Result<Option<String>, String> {
    let db = Arc::clone(&state.db);
    let ag = agent_id.filter(|s| !s.trim().is_empty() && s != "all");
    let pid = pool_id.filter(|s| !s.trim().is_empty() && s != "all");
    let tid = tool_id.filter(|s| !s.trim().is_empty() && s != "all");

    let csv_text = tokio::task::spawn_blocking(move || {
        db.export_gateway_usage_csv(days, ag.as_deref(), pid.as_deref(), tid.as_deref())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_USAGE_TASK_FAILED|{e}"))??;

    let default_name = format!("qwitch-usage-{}.csv", Utc::now().format("%Y%m%d"));
    let picked = {
        #[cfg(target_os = "macos")]
        {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let app_c = app.clone();
            let spawn = app.run_on_main_thread(move || {
                let mut dialog = rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name(&default_name);
                if let Some(win) = app_c.get_webview_window("main") {
                    dialog = dialog.set_parent(&win);
                }
                let path = dialog.save_file().map(|p| p.to_string_lossy().to_string());
                let _ = tx.send(path);
            });
            if spawn.is_err() {
                return Ok(None);
            }
            rx.await.ok().flatten()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = app;
            tokio::task::spawn_blocking(move || {
                rfd::FileDialog::new()
                    .add_filter("CSV", &["csv"])
                    .set_file_name(&default_name)
                    .save_file()
                    .map(|p| p.to_string_lossy().to_string())
            })
            .await
            .ok()
            .flatten()
        }
    };

    let Some(path) = picked else {
        return Ok(None);
    };
    let path_buf = std::path::PathBuf::from(&path);
    tokio::task::spawn_blocking(move || {
        crate::adapter::write_private_file_atomic(&path_buf, csv_text.as_bytes())
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("ERR_USAGE_TASK_FAILED|{e}"))??;

    Ok(Some(path))
}
