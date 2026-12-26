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
        .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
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
        .map_err(|e| format!("ERR_API_PROVIDER_LIST_FAILED|{e}"))?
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
    .map_err(|e| format!("ERR_API_PROVIDER_SAVE_FAILED|{e}"))??;
    state.gateway.invalidate_routing_snapshot();
    emit_api_provider_events(&app);
    Ok(saved)
}

/// 删除 API 厂商。
///
/// `purge_usage` 控制是否同时清除该厂商的历史用量与孤儿单价：
/// 默认 false —— 观测账本的价值是长期留存，删配置不该顺手删账本；
/// 但这必须是用户可选项，而不是"根本没得选"。
#[tauri::command]
pub async fn delete_api_provider_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    purge_usage: Option<bool>,
) -> Result<(), String> {
    let db = Arc::clone(&state.db);
    let plugins = Arc::clone(&state.plugins);
    let gateway = Arc::clone(&state.gateway);
    let purge = purge_usage.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        // 删库前先取出关联账号，逐个清理网关内存态（账号锁/冷却/路由快照）。
        let account_ids: Vec<String> = db
            .list_accounts(None)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|acc| acc.tool_id == id)
            .map(|acc| acc.id)
            .collect();
        db.delete_api_provider(&id).map_err(|e| e.to_string())?;
        if purge {
            db.purge_gateway_usage(&crate::storage::usage::UsagePurgeRequest {
                scope: "all".into(),
                from_date: None,
                to_date: None,
                tool_id: Some(id.clone()),
                agent_id: None,
                pool_id: None,
                model: None,
                include_traces: true,
                include_pricing: true,
            })
            .map_err(|e| e.to_string())?;
        }
        for account_id in account_ids {
            gateway.forget_account(&account_id);
        }
        gateway.invalidate_routing_snapshot();
        sync_api_providers_to_registry(&db, &plugins)?;
        Ok::<(), String>(())
    })
    .await
    .map_err(|e| format!("ERR_API_PROVIDER_DELETE_FAILED|{e}"))??;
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
    .map_err(|e| format!("ERR_API_PROVIDER_TOGGLE_FAILED|{e}"))??;
    state.gateway.invalidate_routing_snapshot();
    emit_api_provider_events(&app);
    Ok(providers)
}

/// 比较两个 Base URL 是否指向同一地址（忽略首尾空白、末尾斜杠与大小写）。
fn same_base_url(a: &str, b: &str) -> bool {
    fn norm(s: &str) -> String {
        s.trim().trim_end_matches('/').to_ascii_lowercase()
    }
    !norm(a).is_empty() && norm(a) == norm(b)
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
    // 表单里的 base_url 与库内不一致 = 「改完还没保存」的预演。
    // 这种请求绝不能拿库内真实 Key 去发未知地址，也不能回写账号状态/模型缓存。
    let mut probe_off_stored_base = false;

    if let Some(pid) = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    {
        let input_base_url = input.base_url.clone();
        let requested_aid = input
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let master_key = state.master_key;
        if let Ok((
            loaded_fallback_models,
            loaded_probe_off_stored_base,
            loaded_provider_account_ids,
            loaded_tested_account_id,
            loaded_tested_account_status,
            loaded_fallback_key,
        )) = crate::storage::db_call(&state.db, move |db| {
            let mut local_fallback_models = Vec::new();
            let mut local_probe_off_stored_base = false;
            if let Ok(Some(provider)) = db.get_api_provider(&pid) {
                local_fallback_models = provider.manual_models;
                local_probe_off_stored_base = !same_base_url(&provider.base_url, &input_base_url);
            }
            let mut local_provider_account_ids = Vec::new();
            let mut local_tested_account_id = None;
            let mut local_tested_account_status = None;
            let mut local_fallback_key = None;
            if let Ok(accounts) = db.list_accounts(Some(&pid)) {
                // 优先匹配显式指定的 accountId；否则跳过 Disabled，选第一把非禁用 Key
                let target_acc = if let Some(ref aid) = requested_aid {
                    accounts.iter().find(|a| a.id == *aid)
                } else {
                    accounts
                        .iter()
                        .find(|a| a.status != AccountStatus::Disabled)
                        .or_else(|| accounts.first())
                };

                for acc in &accounts {
                    local_provider_account_ids.push(acc.id.clone());
                }
                if let Some(acc) = target_acc {
                    // 预演路径（表单里的 base_url 与库内不一致）只允许用表单里新填的 Key：
                    // 既不取库内凭据，也不把结果回写到这个账号上。
                    if !local_probe_off_stored_base {
                        local_tested_account_id = Some(acc.id.clone());
                        local_tested_account_status = Some(acc.status.clone());
                        if let Ok((_, env)) = db.get_account_credential(&master_key, &acc.id) {
                            if let CredentialPayload::Token { access_token, .. } = env.payload {
                                if !access_token.trim().is_empty() {
                                    local_fallback_key = Some(access_token);
                                }
                            }
                        }
                    }
                }
            }
            Ok::<_, String>((
                local_fallback_models,
                local_probe_off_stored_base,
                local_provider_account_ids,
                local_tested_account_id,
                local_tested_account_status,
                local_fallback_key,
            ))
        })
        .await
        {
            fallback_models = loaded_fallback_models;
            probe_off_stored_base = loaded_probe_off_stored_base;
            provider_account_ids = loaded_provider_account_ids;
            tested_account_id = loaded_tested_account_id;
            tested_account_status = loaded_tested_account_status;
            if loaded_fallback_key.is_some() {
                fallback_key = loaded_fallback_key;
            }
        }
    }

    let typed_key = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if probe_off_stored_base && typed_key.is_none() {
        // 明确拒绝而不是静默用「或添加的 Key」：否则用户会以为测的是库内那把 Key，
        // 实际却把库内 Key 发到了表单里的新地址。
        return Ok(ApiProviderTestResult {
            ok: false,
            latency_ms: 0,
            discovered_models: Vec::new(),
            model_count: 0,
            endpoint_preview: crate::domain::build_upstream_endpoint(
                &input.base_url,
                input.wire_protocol,
            ),
            account_id: None,
            inference_verified: false,
            credential_rejected: false,
            http_status: None,
            error: Some("ERR_API_PROVIDER_KEY_REQUIRED_FOR_NEW_URL".into()),
        });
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

    if probe_off_stored_base {
        // 测试的是「还没保存的新 Base URL」：结果只回给弹窗，不写回厂商/账号/模型缓存，
        // 否则一次预演就会改写库内真实账号的状态（如 401 → expired 被调度器永久排除）。
        return Ok(result);
    }

    if let Some(pid) = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    {
        let ok = result.ok;
        let latency_ms = result.latency_ms;
        let error = result.error.clone();
        let write_back_account_status =
            should_write_back_account_status(probe_off_stored_base, typed_key.is_some());
        let next_status = if write_back_account_status {
            tested_account_id.as_ref().and_then(|_| {
                next_account_status_after_probe(
                    tested_account_status.clone(),
                    result.ok,
                    result.credential_rejected,
                    result.http_status,
                )
            })
        } else {
            None
        };
        let discovered_models = if result.ok && !result.discovered_models.is_empty() {
            Some(result.discovered_models.clone())
        } else {
            None
        };
        let _ = crate::storage::db_call(&state.db, move |db| {
            let _ =
                db.update_api_provider_test_result(pid.as_str(), ok, latency_ms, error.as_deref());
            if let (Some(aid), Some(status)) = (tested_account_id.as_deref(), next_status) {
                let _ = db.update_account_status_if_not_disabled(aid, status);
            }
            if let Some(models) = discovered_models.as_deref() {
                for aid in &provider_account_ids {
                    let _ = db.save_cached_account_models(aid, &pid, models);
                }
            }
            Ok::<_, String>(())
        })
        .await;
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
    .map_err(|e| format!("ERR_API_KEY_ADD_FAILED|{e}"))??;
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
    .map_err(|e| format!("ERR_API_KEY_UPDATE_FAILED|{e}"))??;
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
    .map_err(|e| format!("ERR_API_MODEL_CATALOG_SAVE_FAILED|{e}"))??;
    emit_api_provider_events(&app);
    Ok(saved)
}

/// 测试连接是否允许把结果写回库内账号状态。
///
/// 预演新 Base URL（`probe_off_stored_base`）或用户显式传入新 Key（`typed_key_present`）
/// 时，测的不是库内那把凭据，不能据此改写既有账号的 `expired` / `risk_paused` 状态。
fn should_write_back_account_status(probe_off_stored_base: bool, typed_key_present: bool) -> bool {
    !probe_off_stored_base && !typed_key_present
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

    /// 回归：编辑厂商时改了 Base URL 再点「测试连接」，不能把库内真实 Key 发往新地址。
    /// 判定边界：只有指向同一地址（忽略空白/末尾斜杠/大小写）才允许复用库内凭据。
    #[test]
    fn base_url_matching_gates_stored_credential_reuse() {
        assert!(same_base_url(
            "https://api.example.com/v1",
            "https://api.example.com/v1"
        ));
        assert!(same_base_url(
            "https://api.example.com/v1/",
            "https://api.example.com/v1"
        ));
        assert!(same_base_url(
            "  HTTPS://API.Example.com/v1  ",
            "https://api.example.com/v1"
        ));

        // 换主机 / 换路径 / 换协议 / 加端口：一律视为不同地址（不得复用库内 Key）
        assert!(!same_base_url(
            "https://api.example.com/v1",
            "https://evil.example.net/v1"
        ));
        assert!(!same_base_url(
            "https://api.example.com/v1",
            "https://api.example.com/v2"
        ));
        assert!(!same_base_url(
            "https://api.example.com/v1",
            "http://api.example.com/v1"
        ));
        assert!(!same_base_url(
            "https://api.example.com:8443/v1",
            "https://api.example.com/v1"
        ));
        // 空值不能算命中，否则空 Base URL 会被当成「与库内一致」
        assert!(!same_base_url("https://api.example.com/v1", ""));
        assert!(!same_base_url("", ""));
    }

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
    fn typed_key_probe_never_writes_back_account_status() {
        assert!(should_write_back_account_status(false, false));
        assert!(!should_write_back_account_status(false, true));
        assert!(!should_write_back_account_status(true, false));
        assert!(!should_write_back_account_status(true, true));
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
