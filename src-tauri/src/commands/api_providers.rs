use std::sync::{Arc, RwLock};
use tauri::{AppHandle, Emitter, State};

use crate::domain::{
    AccountStatus, AccountSummary, AddApiProviderKeyInput, ApiManualModelEntry, ApiProviderRecord,
    ApiProviderTestInput, ApiProviderTestResult, CredentialPayload, SaveApiProviderInput,
    UpdateApiProviderKeyInput,
};
use crate::plugins::{sync_global_registry_snapshot, PluginRegistry};
use crate::storage::QwitchDatabase;

use super::AppState;

fn sync_api_providers_to_registry(
    db: &QwitchDatabase,
    plugins: &RwLock<PluginRegistry>,
) -> Result<Vec<ApiProviderRecord>, String> {
    let providers = db.list_api_providers().map_err(|e| e.to_string())?;
    let mut reg = plugins
        .write()
        .map_err(|_| "插件注册表锁异常".to_string())?;
    reg.sync_api_providers(&providers);
    sync_global_registry_snapshot(&reg);
    Ok(providers)
}

fn emit_api_provider_events(app: &AppHandle) {
    let _ = app.emit("qwitch://api-providers-updated", ());
    let _ = app.emit("qwitch://account-updated", ());
    let _ = app.emit("qwitch://pool-workspace-updated", ());
}

#[tauri::command]
pub async fn list_api_providers_cmd(
    state: State<'_, AppState>,
) -> Result<Vec<ApiProviderRecord>, String> {
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || db.list_api_providers().map_err(|e| e.to_string()))
        .await
        .map_err(|e| format!("读取 API 厂商任务失败: {e}"))?
}

#[tauri::command]
pub async fn save_api_provider_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    input: SaveApiProviderInput,
) -> Result<ApiProviderRecord, String> {
    let db = Arc::clone(&state.db);
    let plugins = Arc::clone(&state.plugins);
    let master_key = state.master_key;
    let saved = tokio::task::spawn_blocking(move || {
        let saved = db
            .upsert_api_provider(&master_key, input)
            .map_err(|e| e.to_string())?;
        sync_api_providers_to_registry(&db, &plugins)?;
        Ok::<ApiProviderRecord, String>(saved)
    })
    .await
    .map_err(|e| format!("保存 API 厂商任务失败: {e}"))??;
    emit_api_provider_events(&app);
    Ok(saved)
}

#[tauri::command]
pub async fn delete_api_provider_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    let db = Arc::clone(&state.db);
    let plugins = Arc::clone(&state.plugins);
    tokio::task::spawn_blocking(move || {
        db.delete_api_provider(&id).map_err(|e| e.to_string())?;
        sync_api_providers_to_registry(&db, &plugins)?;
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| format!("删除 API 厂商任务失败: {e}"))??;
    emit_api_provider_events(&app);
    Ok(())
}

#[tauri::command]
pub async fn toggle_api_provider_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<Vec<ApiProviderRecord>, String> {
    let db = Arc::clone(&state.db);
    let plugins = Arc::clone(&state.plugins);
    let providers = tokio::task::spawn_blocking(move || {
        db.set_api_provider_enabled(&id, enabled)
            .map_err(|e| e.to_string())?;
        sync_api_providers_to_registry(&db, &plugins)
    })
    .await
    .map_err(|e| format!("切换 API 厂商任务失败: {e}"))??;
    emit_api_provider_events(&app);
    Ok(providers)
}

#[tauri::command]
pub async fn test_api_provider_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    input: ApiProviderTestInput,
) -> Result<ApiProviderTestResult, String> {
    let mut fallback_key: Option<String> = None;
    let mut tested_account_id: Option<String> = None;
    let mut tested_account_status: Option<AccountStatus> = None;
    let mut provider_account_ids: Vec<String> = Vec::new();
    let mut fallback_models: Vec<ApiManualModelEntry> = Vec::new();

    if let Some(pid) = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(Some(provider)) = state.db.get_api_provider(pid) {
            fallback_models = provider.manual_models;
        }
        if let Ok(accounts) = state.db.list_accounts(Some(pid)) {
            let requested_aid = input
                .account_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());

            // 优先匹配显式指定的 accountId；否则跳过 Disabled，选第一把非禁用 Key
            let target_acc = if let Some(aid) = requested_aid {
                accounts.iter().find(|a| a.id == aid)
            } else {
                accounts
                    .iter()
                    .find(|a| a.status != AccountStatus::Disabled)
                    .or_else(|| accounts.first())
            };

            for acc in &accounts {
                provider_account_ids.push(acc.id.clone());
            }
            if let Some(acc) = target_acc {
                tested_account_id = Some(acc.id.clone());
                tested_account_status = Some(acc.status.clone());
                if let Ok((_, env)) = state.db.get_account_credential(&state.master_key, &acc.id) {
                    if let CredentialPayload::Token { access_token, .. } = env.payload {
                        if !access_token.trim().is_empty() {
                            fallback_key = Some(access_token);
                        }
                    }
                }
            }
        }
    }

    let mut result = crate::storage::model_discovery::test_api_provider_connection(
        &input,
        fallback_key.as_deref(),
        &fallback_models,
    )
    .await;
    if result.account_id.is_none() {
        result.account_id = tested_account_id.clone();
    }

    if let Some(pid) = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = state.db.update_api_provider_test_result(
            pid,
            result.ok,
            result.latency_ms,
            result.error.as_deref(),
        );
        if let Some(ref aid) = tested_account_id {
            if let Some(next_status) = next_account_status_after_probe(
                tested_account_status.clone(),
                result.ok,
                result.credential_rejected,
                result.http_status,
            ) {
                let _ = state.db.update_account_status(aid, next_status);
            }
        }
        if result.ok && !result.discovered_models.is_empty() {
            for aid in provider_account_ids {
                let _ = state
                    .db
                    .save_cached_account_models(&aid, pid, &result.discovered_models);
            }
        }
        emit_api_provider_events(&app);
    }

    Ok(result)
}

#[tauri::command]
pub async fn add_api_provider_key_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    input: AddApiProviderKeyInput,
) -> Result<AccountSummary, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let summary = tokio::task::spawn_blocking(move || {
        db.add_api_provider_key(&master_key, input)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("添加 API Key 任务失败: {e}"))??;
    emit_api_provider_events(&app);
    Ok(summary)
}

#[tauri::command]
pub async fn update_api_provider_key_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    input: UpdateApiProviderKeyInput,
) -> Result<AccountSummary, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let summary = tokio::task::spawn_blocking(move || {
        db.update_api_provider_key(&master_key, input)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("更新 API Key 任务失败: {e}"))??;
    emit_api_provider_events(&app);
    Ok(summary)
}

#[tauri::command]
pub async fn save_api_provider_models_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    models: Vec<ApiManualModelEntry>,
) -> Result<ApiProviderRecord, String> {
    let db = Arc::clone(&state.db);
    let plugins = Arc::clone(&state.plugins);
    let saved = tokio::task::spawn_blocking(move || {
        let saved = db
            .save_api_provider_manual_models(&id, models)
            .map_err(|e| e.to_string())?;
        sync_api_providers_to_registry(&db, &plugins)?;
        Ok::<ApiProviderRecord, String>(saved)
    })
    .await
    .map_err(|e| format!("保存 API 模型目录任务失败: {e}"))??;
    emit_api_provider_events(&app);
    Ok(saved)
}

/// 测试连接结束后应写入的账号状态（`None` = 保持原状）。
///
/// 只有「上游明确拒绝这把 Key」才降级：网络超时、5xx、模型未开通（400/404）都只算
/// 本次测试失败。误把可用 Key 标成 `expired` / `risk_paused` 会让它立刻被调度器
/// 排除（见 `gateway/scheduler.rs` 的 `collect_for_model`），而用户几乎无从察觉。
fn next_account_status_after_probe(
    current: Option<AccountStatus>,
    ok: bool,
    credential_rejected: bool,
    http_status: Option<u16>,
) -> Option<AccountStatus> {
    // 手动禁用是用户的明确意图，任何测试结果都不应改写
    if current == Some(AccountStatus::Disabled) {
        return None;
    }
    if ok {
        return matches!(
            current,
            Some(AccountStatus::Expired | AccountStatus::RiskPaused)
        )
        .then_some(AccountStatus::Active);
    }
    if !credential_rejected {
        return None;
    }
    Some(match http_status {
        // 401 凭据失效、402 余额/配额耗尽：都属于「Key 本身不能再用于路由」
        Some(401) | Some(402) => AccountStatus::Expired,
        _ => AccountStatus::RiskPaused,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_failure_only_downgrades_on_credential_rejection() {
        // 网络超时 / 5xx / 模型未开通：保持原状态
        for status in [None, Some(400), Some(404), Some(429), Some(500), Some(503)] {
            assert_eq!(
                next_account_status_after_probe(Some(AccountStatus::Active), false, false, status),
                None,
                "非凭据类失败不得改写账号状态（http_status={status:?}）"
            );
        }
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::Active), false, true, Some(401)),
            Some(AccountStatus::Expired)
        );
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::Active), false, true, Some(402)),
            Some(AccountStatus::Expired)
        );
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::Active), false, true, Some(403)),
            Some(AccountStatus::RiskPaused)
        );
    }

    #[test]
    fn probe_success_restores_paused_or_expired_but_never_disabled() {
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::Expired), true, false, None),
            Some(AccountStatus::Active)
        );
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::RiskPaused), true, false, None),
            Some(AccountStatus::Active)
        );
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::Active), true, false, None),
            None
        );
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::Disabled), true, false, None),
            None
        );
        assert_eq!(
            next_account_status_after_probe(Some(AccountStatus::Disabled), false, true, Some(401)),
            None
        );
    }
}
