use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};
use tauri::{AppHandle, Emitter, State};

use crate::agent_wiring::{
    apply_agent_wiring_for, clear_agent_wiring_for, ingress_running_in_snapshot,
    inspect_all_agent_bindings, list_ingress_agent_ids, reconcile_pending_restarts_with_snapshot,
    restart_agent_process_for, take_process_snapshot, unbind_and_restore_agent_for,
};
use crate::commands::{AppState, SETTINGS_KEY};
use crate::domain::{
    compute_ingress_exposed_models, AccountPool, AgentBinding, AgentId, CreatePoolInput,
    MemberTier, PoolStrategy, PoolWorkspaceState, RunPoolSimulationInput, RunPoolSimulationResult,
    TargetAgentId, UpdatePoolPatch,
};
use crate::gateway::GatewayRuntime;
use crate::storage::model_discovery::ProbeOutcome;
use crate::storage::QwitchDatabase;

/// 单个账号的探测结果三元组：`(账号 ID, 工具 ID, 探测结果)`。
type AccountProbeResults = Vec<(String, String, ProbeOutcome)>;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClearAllAgentsResult {
    pub workspace: PoolWorkspaceState,
    pub cleared: Vec<String>,
    pub failed: Vec<String>,
}

/// 单个 Agent 的运行状态（轻量轮询专用）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunningState {
    pub agent_id: AgentId,
    pub running: bool,
    pub cleared_pending_restart: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayPortCheck {
    pub available: bool,
    pub in_use_by_self: bool,
    pub message: String,
}

/// 单个账号的模型探测结果明细。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamModelProbeItem {
    pub account_id: String,
    pub tool_id: String,
    /// "live"（本次实时探测成功）/ "cache"（本机二级目录）/ "catalog"（静态兜底）
    pub source: String,
    pub model_count: usize,
    /// 探测失败原因（回退时也会带上，便于向用户如实说明）
    pub error: Option<String>,
}

/// 「刷新真实模型」命令的返回体。
///
/// 不再只返回工作区快照：必须能区分「真的探测到了」与「回退到静态目录」，
/// 否则前端只能弹一个无条件成功的绿色提示。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshUpstreamModelsResult {
    pub workspace: PoolWorkspaceState,
    pub probed_count: usize,
    pub live_count: usize,
    pub fallback_count: usize,
    pub failed_count: usize,
    pub items: Vec<UpstreamModelProbeItem>,
}

/// TTL 感知的自动探测结果（导入 / OAuth 完成 / 首次进入 Agent 调度页时触发）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnsureUpstreamModelsResult {
    pub probed_count: usize,
    /// 因 live 缓存仍然新鲜而跳过探测的账号数
    pub skipped_count: usize,
    /// 缺少可用凭据、无法探测的账号数
    pub no_credential_count: usize,
    pub live_count: usize,
    pub fallback_count: usize,
    pub failed_count: usize,
}

fn build_workspace_state(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    gateway: &GatewayRuntime,
) -> Result<PoolWorkspaceState, String> {
    let gw_state = gateway.runtime_state();
    // 号池 / 绑定变更后工作区快照会被重建，同时让网关侧 TTL 缓存失效，
    // 避免刚改完配置的请求仍命中 1.5s 内的旧快照。
    gateway.invalidate_routing_snapshot();
    let cooldowns = gateway.cooldown_snapshot();
    // 候选账号只构建一次：`list_pools` 内部同样需要它，历史实现会重复构建两遍
    // （每遍都要逐账号解密凭据），是工作区快照的主要成本之一。
    let candidates: Vec<_> = db
        .list_upstream_candidates(master_key)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|c| crate::plugins::registry::global_is_plugin_enabled(&c.tool_id))
        .collect();
    let pools = db
        .list_pools_with_candidates(&candidates, &cooldowns)
        .map_err(|e| e.to_string())?;
    let agent_bindings: Vec<_> = inspect_all_agent_bindings(
        db,
        &pools,
        &gw_state.host,
        gw_state.port,
        gw_state.global_proxy_detected,
        None,
    )?
    .into_iter()
    .filter(|b| crate::plugins::registry::global_is_plugin_enabled(b.agent_id.as_str()))
    .collect();
    let traces = db.list_routing_traces(200).map_err(|e| e.to_string())?;

    Ok(PoolWorkspaceState {
        gateway: gw_state,
        pools,
        candidates,
        agent_bindings,
        traces,
    })
}

fn emit_workspace_updated(app: &AppHandle) {
    let _ = app.emit("qwitch://pool-workspace-updated", ());
}

/// 解析指定 Agent 当前应操作的方案 ID 与绑定记录：
/// - 若该 Agent 已绑定方案且方案仍存在，直接复用其绑定的方案；
/// - 否则确保内置「默认方案」(`pool-default`) 存在并返回它，不再隐式创建 `pool-agent-*` 专属池。
fn resolve_agent_plan_id_and_binding(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: &AgentId,
) -> Result<(String, crate::storage::pools::StoredAgentBinding), String> {
    let binding = db
        .get_stored_agent_bindings()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|b| b.agent_id == *agent_id)
        .unwrap_or(crate::storage::pools::StoredAgentBinding {
            agent_id: agent_id.clone(),
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options: Default::default(),
            status: crate::domain::AgentBindingStatus::Unbound,
            last_hit_at: None,
        });

    if let Some(bound_pool_id) = binding.mounted_pool_ids.first() {
        let exists = db
            .list_pools(master_key, &std::collections::HashMap::new())
            .map_err(|e| e.to_string())?
            .iter()
            .any(|p| p.id == *bound_pool_id);
        if exists {
            return Ok((bound_pool_id.clone(), binding));
        }
    }

    let default_pool = db
        .ensure_default_plan(master_key)
        .map_err(|e| e.to_string())?;
    Ok((default_pool, binding))
}

#[allow(clippy::too_many_arguments)]
fn apply_or_unbind_agent_models(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    agent_id: &AgentId,
    pool_id: &str,
    binding: &crate::storage::pools::StoredAgentBinding,
    default_model_key: Option<&str>,
    pools: &[AccountPool],
    gw: &crate::domain::GatewayRuntimeState,
) -> Result<(), String> {
    let mounted = vec![pool_id.to_string()];
    let exposed = compute_ingress_exposed_models(
        TargetAgentId::from_id(agent_id.as_str()),
        &mounted,
        default_model_key,
        pools,
        chrono::Utc::now().timestamp_millis(),
    );
    if exposed.is_empty() {
        if !binding.mounted_pool_ids.is_empty() {
            let _ = unbind_and_restore_agent_for(
                db,
                master_key,
                agent_id,
                pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
            )?;
        }
        return Ok(());
    }
    let _ = apply_agent_wiring_for(
        db,
        master_key,
        agent_id,
        &mounted,
        default_model_key,
        &binding.options,
        pools,
        &gw.host,
        gw.port,
        gw.global_proxy_detected,
        None,
    )?;
    Ok(())
}

/// 当某个方案的暴露模型集合或启用状态变化时，将变更扇出重写入所有引用该方案的 Agent 配置文件。
/// 若某个 Agent 的方案在变更后没有可用模型，会安全恢复其配置而不是写入非法空模型列表；
/// 仅跳过 `skip_agent_id`（调用方已单独接线该 Agent 时使用）。
fn fanout_rewire_agents_for_pool(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    gateway: &GatewayRuntime,
    pool_id: &str,
    skip_agent_id: Option<&AgentId>,
) -> Result<(), String> {
    let gw = gateway.runtime_state();
    let pools = db
        .list_pools(master_key, &gateway.cooldown_snapshot())
        .map_err(|e| e.to_string())?;
    let stored = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;
    for binding in stored {
        if skip_agent_id.is_some_and(|skip| *skip == binding.agent_id) {
            continue;
        }
        if !binding.mounted_pool_ids.iter().any(|id| id == pool_id) {
            continue;
        }
        let exposed = compute_ingress_exposed_models(
            TargetAgentId::from_id(binding.agent_id.as_str()),
            &binding.mounted_pool_ids,
            binding.default_model_key.as_deref(),
            &pools,
            chrono::Utc::now().timestamp_millis(),
        );
        if exposed.is_empty() {
            let _ = unbind_and_restore_agent_for(
                db,
                master_key,
                &binding.agent_id,
                &pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
            )?;
            // 仍保留 Agent 对该方案的绑定关系（status 为 Unbound），待用户向方案重新开启模型时自动恢复接线
            let mut preserved = binding.clone();
            preserved.default_model_key = None;
            preserved.status = crate::domain::AgentBindingStatus::Unbound;
            let _ = db.upsert_agent_binding(&preserved);
        } else {
            let _ = apply_agent_wiring_for(
                db,
                master_key,
                &binding.agent_id,
                &binding.mounted_pool_ids,
                binding.default_model_key.as_deref(),
                &binding.options,
                &pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
            )?;
        }
    }
    Ok(())
}

async fn run_pool_blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?
}

/// 「改号池 / 改 Agent 绑定 → 重写客户端配置文件」这条链路的**全局写闸门**。
///
/// `run_pool_blocking` 把闭包丢进 `spawn_blocking`，两条命令会真的**并行**跑：
/// 比如「设默认模型」与「勾选工具模型」几乎同时下发时，各自读一份号池快照，
/// 再各自重写**同一个** Agent 的客户端配置文件。后写的那份用的是**更旧**的快照
/// → 先写的那次改动被静默覆盖，用户表现为「刚勾的模型没生效 / 又变回去了」。
///
/// 这里用一把全局闸门把「读快照 → 落库 → 重写配置」整段串行化。号池/Agent 配置
/// 都是用户手动操作触发的（一次几十毫秒），串行化代价可以忽略；而配置文件的
/// 最后写入者不再随机。
static WIRING_WRITE_GATE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn wiring_write_gate() -> &'static tokio::sync::Mutex<()> {
    WIRING_WRITE_GATE.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// 需要重写客户端配置的命令统一走这里：闸门覆盖整个「读快照 → 落库 → 重写配置」
/// 临界区，避免并发命令用旧快照覆盖彼此的写入。
async fn run_gated_pool_blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let _gate = wiring_write_gate().lock().await;
    run_pool_blocking(f).await
}

#[tauri::command]
pub async fn get_pool_workspace_state(
    state: State<'_, AppState>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    run_pool_blocking(move || build_workspace_state(&db, &master_key, &gateway)).await
}

/// 轻量运行状态轮询：只回 6 个 Agent 的 `运行/未运行`。
///
/// 前端每 6 秒刷新按钮状态时曾调用 `get_pool_workspace_state`，
/// 每次都要构建 200KB 全量快照；此命令只做一次进程快照。
#[tauri::command]
pub async fn detect_agent_running_cmd(
    state: State<'_, AppState>,
) -> Result<Vec<AgentRunningState>, String> {
    let db = Arc::clone(&state.db);
    let plugins = Arc::clone(&state.plugins);
    tokio::task::spawn_blocking(move || {
        let snapshot = take_process_snapshot();
        // 采集失败时不对账：空快照会被 is_pending_restart_satisfied 判成「进程已关闭」，
        // 从而把全部 NeedsRestart 绑定误改写为 Bound 并落库。
        let cleared = match snapshot.as_deref() {
            Some(s) => reconcile_pending_restarts_with_snapshot(&db, s),
            None => Vec::new(),
        };
        let reg = plugins.read().ok();
        list_ingress_agent_ids()
            .into_iter()
            .filter(|agent_id| reg.as_ref().is_none_or(|r| r.is_enabled(agent_id.as_str())))
            .map(|agent_id| AgentRunningState {
                running: snapshot
                    .as_deref()
                    .is_some_and(|s| ingress_running_in_snapshot(&agent_id, s)),
                cleared_pending_restart: cleared.contains(&agent_id),
                agent_id,
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

/// 套用工具级「内置推荐目录」（码道 / 有道龙虾 / 豆包工作等无探测接口的工具）。
#[tauri::command]
pub async fn apply_account_preset_models_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let summary = db
            .get_account_summary(&account_id)
            .map_err(|e| e.to_string())?;
        db.save_preset_account_models(&account_id, &summary.tool_id)
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

/// 一轮模型探测的执行摘要。
struct ProbeRun {
    /// 实际发起探测并拿到结果的账号
    results: AccountProbeResults,
    /// 因 live 缓存仍然新鲜而跳过探测的账号
    fresh_skipped: usize,
    /// 缺少可用凭据、无法探测的账号
    no_credential: usize,
}

/// 对指定账号集合发起实时模型探测。
///
/// `stale_only = true` 时只探测「没有新鲜 live 缓存」的账号（TTL 由存储层判定），
/// 用于自动触发场景，避免每次进入页面都打一轮上游请求。
async fn probe_account_models(
    state: &AppState,
    account_id: Option<&str>,
    stale_only: bool,
) -> ProbeRun {
    let Ok(target_accounts) = state.db.list_accounts(None) else {
        return ProbeRun {
            results: Vec::new(),
            fresh_skipped: 0,
            no_credential: 0,
        };
    };
    let cached = state.db.load_cached_models_map().unwrap_or_default();

    let mut handles = Vec::new();
    let mut fresh_skipped = 0usize;
    let mut no_credential = 0usize;
    for acc in target_accounts {
        // 停用/移除插件的账号不再探测：外部插件会因此拉起子进程或发起上游请求。
        if !crate::plugins::registry::global_is_plugin_enabled(&acc.tool_id) {
            continue;
        }
        if let Some(fid) = account_id {
            if acc.id != fid {
                continue;
            }
        }
        if stale_only && cached.contains_key(&acc.id) {
            fresh_skipped += 1;
            continue;
        }
        let Ok((_, cred)) = state.db.get_account_credential(&state.master_key, &acc.id) else {
            no_credential += 1;
            continue;
        };
        let aid = acc.id.clone();
        let tid = acc.tool_id.clone();
        handles.push(tokio::spawn(async move {
            let discovered = crate::storage::model_discovery::probe_models_for_account(&cred).await;
            (aid, tid, discovered)
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(item) = h.await {
            results.push(item);
        }
    }
    ProbeRun {
        results,
        fresh_skipped,
        no_credential,
    }
}

/// 把探测结果落库（**只落权威来源**：实时探测 / 本机客户端）并统计真实结果。
///
/// 回退到静态目录 / 本机二级目录的结果一律不入库：
/// 一旦入库，「探测失败」会被固化成「探测成功」，模型目录从此锁死在旧版本。
fn persist_probe_results(
    db: &crate::storage::QwitchDatabase,
    results: &AccountProbeResults,
) -> (usize, usize, usize, Vec<UpstreamModelProbeItem>) {
    let mut live_count = 0usize;
    let mut fallback_count = 0usize;
    let mut failed_count = 0usize;
    let mut items = Vec::with_capacity(results.len());

    for (account_id, tool_id, outcome) in results {
        if outcome.is_authoritative() && !outcome.models.is_empty() {
            live_count += 1;
            if let Err(err) = db.save_cached_account_models(account_id, tool_id, &outcome.models) {
                // 落库失败不改变探测事实，但必须让调用方知道缓存没写进去。
                items.push(UpstreamModelProbeItem {
                    account_id: account_id.clone(),
                    tool_id: tool_id.clone(),
                    source: outcome.source.to_string(),
                    model_count: outcome.models.len(),
                    error: Some(format!("ERR_POOL_MODEL_CACHE_WRITE_FAILED|{err}")),
                });
                continue;
            }
        } else if outcome.models.is_empty() {
            failed_count += 1;
        } else {
            fallback_count += 1;
        }

        items.push(UpstreamModelProbeItem {
            account_id: account_id.clone(),
            tool_id: tool_id.clone(),
            source: outcome.source.to_string(),
            model_count: outcome.models.len(),
            error: outcome.error.clone(),
        });
    }

    (live_count, fallback_count, failed_count, items)
}

#[tauri::command]
pub async fn refresh_upstream_models_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: Option<String>,
) -> Result<RefreshUpstreamModelsResult, String> {
    let filter_id = account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let run = probe_account_models(&state, filter_id, false).await;
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let probed_count = run.results.len();
    let (live_count, fallback_count, failed_count, items, workspace) =
        run_pool_blocking(move || {
            let (live_count, fallback_count, failed_count, items) =
                persist_probe_results(&db, &run.results);
            let workspace = build_workspace_state(&db, &master_key, &gateway)?;
            Ok((live_count, fallback_count, failed_count, items, workspace))
        })
        .await?;

    emit_workspace_updated(&app);
    Ok(RefreshUpstreamModelsResult {
        workspace,
        probed_count,
        live_count,
        fallback_count,
        failed_count,
        items,
    })
}

/// TTL 感知的自动探测：只探测「缓存已过期或缺失」的账号。
///
/// 触发点：账号导入完成、OAuth 授权完成、首次进入 Agent 调度页。
/// 目的是让用户不必手动点「刷新真实模型」也能拿到完整目录，
/// 同时避免每次进入页面都打一轮上游请求。
#[tauri::command]
pub async fn ensure_upstream_models_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: Option<String>,
) -> Result<EnsureUpstreamModelsResult, String> {
    let filter_id = account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let run = probe_account_models(&state, filter_id, true).await;
    let probed_count = run.results.len();
    let db = Arc::clone(&state.db);
    let (live_count, fallback_count, failed_count, _items) =
        tokio::task::spawn_blocking(move || persist_probe_results(&db, &run.results))
            .await
            .map_err(|e| format!("ERR_POOL_PROBE_CACHE_TASK_FAILED|{e}"))?;

    if probed_count > 0 {
        emit_workspace_updated(&app);
    }

    Ok(EnsureUpstreamModelsResult {
        probed_count,
        skipped_count: run.fresh_skipped,
        no_credential_count: run.no_credential,
        live_count,
        fallback_count,
        failed_count,
    })
}

#[tauri::command]
pub async fn toggle_gateway_server(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PoolWorkspaceState, String> {
    if state.gateway.is_running() {
        state.gateway.stop_server_and_wait().await;
    } else {
        if super::is_migration_frozen(&state.db) {
            return Err("ERR_MIGRATION_FROZEN".into());
        }
        state
            .gateway
            .start_server(
                Arc::clone(&state.db),
                state.master_key,
                super::tool_adapter_map(&state),
            )
            .await?;
    }
    emit_workspace_updated(&app);
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    run_pool_blocking(move || build_workspace_state(&db, &master_key, &gateway)).await
}

#[tauri::command]
pub async fn check_gateway_port_available_cmd(
    state: State<'_, AppState>,
    port: u16,
) -> Result<GatewayPortCheck, String> {
    if port < 1024 {
        return Ok(GatewayPortCheck {
            available: false,
            in_use_by_self: false,
            message: "ERR_PORT_TOO_LOW".into(),
        });
    }
    let gateway = Arc::clone(&state.gateway);
    run_pool_blocking(move || {
        let cur_running = gateway.is_running();
        let cur_port = gateway.port();
        if cur_running && cur_port == port {
            return Ok(GatewayPortCheck {
                available: true,
                in_use_by_self: true,
                message: "ERR_GATEWAY_PORT_IN_USE_SELF".into(),
            });
        }
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                drop(listener);
                Ok(GatewayPortCheck {
                    available: true,
                    in_use_by_self: false,
                    message: "ERR_GATEWAY_PORT_AVAILABLE".into(),
                })
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(GatewayPortCheck {
                available: false,
                in_use_by_self: false,
                message: format!("ERR_PORT_IN_USE|{port}"),
            }),
            Err(e) => Ok(GatewayPortCheck {
                available: false,
                in_use_by_self: false,
                message: format!("ERR_PORT_CHECK_FAILED|{e}"),
            }),
        }
    })
    .await
}

/// 端口探测结果。
///
/// 仅用于**尽早给出可执行提示**，不构成「端口可用」的保证：探测与后续真正 bind
/// 之间存在天然时间窗（TOCTOU）。唯一权威始终是 `start_server` 内部的 bind，
/// 因此探测通过也不代表后面一定成功（启动失败后需重新探测以如实回报）。
enum PortProbe {
    Free,
    InUse,
    Unavailable(String),
}

fn probe_port(port: u16) -> PortProbe {
    match std::net::TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => {
            drop(listener);
            PortProbe::Free
        }
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => PortProbe::InUse,
        Err(e) => PortProbe::Unavailable(e.to_string()),
    }
}

#[tauri::command]
pub async fn update_gateway_port_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    port: u16,
) -> Result<PoolWorkspaceState, String> {
    if port < 1024 {
        return Err("ERR_PORT_TOO_LOW".into());
    }
    let was_running = state.gateway.is_running();
    let old_port = state.gateway.port();
    if was_running && old_port == port {
        let db = Arc::clone(&state.db);
        let master_key = state.master_key;
        let gateway = Arc::clone(&state.gateway);
        return run_pool_blocking(move || build_workspace_state(&db, &master_key, &gateway)).await;
    }
    if old_port != port {
        match run_pool_blocking(move || Ok::<PortProbe, String>(probe_port(port))).await? {
            PortProbe::Free => {}
            PortProbe::InUse => {
                return Err(format!("ERR_PORT_IN_USE|{port}"));
            }
            PortProbe::Unavailable(e) => return Err(format!("ERR_PORT_UNAVAILABLE|{port}: {e}")),
        }
    }
    if was_running {
        state.gateway.stop_server_and_wait().await;
    }
    state.gateway.set_port(port)?;
    if was_running {
        if let Err(e) = state
            .gateway
            .start_server(
                Arc::clone(&state.db),
                state.master_key,
                super::tool_adapter_map(&state),
            )
            .await
        {
            // 启动失败则回滚到旧端口并尽量恢复服务，避免「改端口把网关搞停」。
            //
            // 两处必须如实回报，不能想当然：
            // 1) 探测与真正 bind 之间有 TOCTOU 时间窗，失败后重新探测才能把
            //    「端口被抢占」如实说出来，而不是只丢一个 bind 原始错误；
            // 2) 回滚本身也可能失败（旧端口同样被占）。历史实现用 `let _ =` 丢弃回滚结果，
            //    却固定回报「已回滚到 {old_port}」—— 回滚失败时网关其实已停服，
            //    用户会误以为服务还在，属于误导性错误信息。
            let port_taken = run_pool_blocking(move || {
                Ok::<bool, String>(matches!(probe_port(port), PortProbe::InUse))
            })
            .await
            .unwrap_or(false);

            let set_port_err = state.gateway.set_port(old_port).err();
            let rollback_ok = if set_port_err.is_none() {
                state
                    .gateway
                    .start_server(
                        Arc::clone(&state.db),
                        state.master_key,
                        super::tool_adapter_map(&state),
                    )
                    .await
                    .is_ok()
            } else {
                false
            };

            let code = if port_taken {
                if rollback_ok {
                    format!("ERR_GATEWAY_PORT_TAKEN_ROLLED_BACK|{port} / {old_port}")
                } else {
                    match set_port_err {
                        Some(se) => format!(
                            "ERR_GATEWAY_PORT_TAKEN_ROLLBACK_FAILED|{port} / {old_port} / {se}"
                        ),
                        None => format!(
                            "ERR_GATEWAY_PORT_TAKEN_ROLLBACK_STILL_DOWN|{port} / {old_port}"
                        ),
                    }
                }
            } else if rollback_ok {
                format!("ERR_GATEWAY_PORT_START_FAILED_ROLLED_BACK|{port} / {old_port} / {e}")
            } else {
                match set_port_err {
                    Some(se) => format!(
                        "ERR_GATEWAY_PORT_START_FAILED_ROLLBACK_FAILED|{port} / {old_port} / {se}"
                    ),
                    None => format!(
                        "ERR_GATEWAY_PORT_START_FAILED_ROLLBACK_STILL_DOWN|{port} / {old_port}"
                    ),
                }
            };
            return Err(code);
        }
    }
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let (sync_errors, ws) = run_gated_pool_blocking(move || {
        // 先持久化已生效的端口，避免后续单个 Agent 写入失败导致运行时端口与持久化配置失步
        let _ = db.update_json_setting(SETTINGS_KEY, |raw| {
            let mut settings = raw
                .and_then(|j| serde_json::from_str::<crate::domain::AppSettingsDto>(j).ok())
                .unwrap_or_default();
            settings.gateway_port = port;
            Ok(Some(serde_json::to_string(&settings)?))
        });
        // 重新同步已挂载 Agent 配置端口（单个失败不中断其余 Agent，并汇总回报）
        let ws = build_workspace_state(&db, &master_key, &gateway)?;
        let mut sync_errors: Vec<String> = Vec::new();
        for b in &ws.agent_bindings {
            if !b.mounted_pool_ids.is_empty() {
                if let Err(err) = apply_agent_wiring_for(
                    &db,
                    &master_key,
                    &b.agent_id,
                    &b.mounted_pool_ids,
                    b.default_model_key.as_deref(),
                    &b.options,
                    &ws.pools,
                    &ws.gateway.host,
                    port,
                    ws.gateway.global_proxy_detected,
                    None,
                ) {
                    sync_errors.push(format!("{}：{}", b.name, err));
                }
            }
        }
        if !sync_errors.is_empty() {
            return Ok((sync_errors, ws));
        }
        let ws = build_workspace_state(&db, &master_key, &gateway)?;
        Ok((sync_errors, ws))
    })
    .await?;
    emit_workspace_updated(&app);
    if !sync_errors.is_empty() {
        return Err(format!(
            "ERR_GATEWAY_PORT_SYNC_PARTIAL|{port} ({})",
            sync_errors.join("；")
        ));
    }
    Ok(ws)
}

#[tauri::command]
pub async fn cycle_bridge_runtime_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_pool_blocking(move || {
        gateway.cycle_bridge_runtime();
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn toggle_proxy_simulation_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_pool_blocking(move || {
        gateway.toggle_proxy_simulation();
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn create_account_pool(
    app: AppHandle,
    state: State<'_, AppState>,
    input: CreatePoolInput,
) -> Result<AccountPool, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let created = run_gated_pool_blocking(move || {
        db.create_pool(&master_key, &input)
            .map_err(|e| e.to_string())
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(created)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRoutingPlanResult {
    pub pool: AccountPool,
    pub workspace: PoolWorkspaceState,
}

/// 创建新的调度方案（空白方案，或从已有方案克隆模型与账号策略）。
#[tauri::command]
pub async fn create_routing_plan_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    description: Option<String>,
    source_pool_id: Option<String>,
) -> Result<CreateRoutingPlanResult, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let desc = description.unwrap_or_default();
    let res = run_gated_pool_blocking(move || {
        let pool = db
            .create_routing_plan(&master_key, &name, &desc, source_pool_id.as_deref())
            .map_err(|e| e.to_string())?;
        let workspace = build_workspace_state(&db, &master_key, &gateway)?;
        Ok(CreateRoutingPlanResult { pool, workspace })
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(res)
}

#[tauri::command]
pub async fn update_account_pool(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    patch: UpdatePoolPatch,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.update_pool(&pool_id, &patch)
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn delete_account_pool(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let stored = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;
        db.delete_pool(&pool_id).map_err(|e| e.to_string())?;

        let remaining_pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;

        for b in stored {
            if b.mounted_pool_ids.contains(&pool_id) {
                let next_mounted: Vec<String> = b
                    .mounted_pool_ids
                    .into_iter()
                    .filter(|id| id != &pool_id)
                    .collect();
                apply_agent_wiring_for(
                    &db,
                    &master_key,
                    &b.agent_id,
                    &next_mounted,
                    b.default_model_key.as_deref(),
                    &b.options,
                    &remaining_pools,
                    &gw.host,
                    gw.port,
                    gw.global_proxy_detected,
                    None,
                )?;
            }
        }
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn toggle_account_pool_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.toggle_pool_enabled(&pool_id)
            .map_err(|e| e.to_string())?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, None)?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn reorder_account_pool_member(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    member_id: String,
    direction: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.reorder_pool_member(&pool_id, &member_id, &direction)
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn toggle_account_pool_member(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    member_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.toggle_pool_member(&pool_id, &member_id)
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn toggle_account_pool_member_model(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    member_id: String,
    model_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.toggle_pool_member_model(&pool_id, &member_id, &model_id)
            .map_err(|e| e.to_string())?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, None)?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn update_account_pool_member_tier(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    member_id: String,
    tier: MemberTier,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.update_pool_member_tier(&pool_id, &member_id, tier)
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn toggle_account_pool_model_enabled(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    model_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.toggle_pool_model_enabled(&pool_id, &model_id)
            .map_err(|e| e.to_string())?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, None)?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn set_account_pool_model_thinking(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    model_id: String,
    default_thinking: Option<String>,
) -> Result<PoolWorkspaceState, String> {
    let normalized = default_thinking
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(value) = normalized.as_deref() {
        let allowed = ["off", "auto", "minimal", "low", "medium", "high", "xhigh"];
        if !allowed.contains(&value) {
            return Err(format!("unsupported thinking level: {value}"));
        }
    }
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.set_pool_model_thinking(&pool_id, &model_id, normalized.as_deref())
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn set_account_pool_model_fallback(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    model_id: String,
    fallback_model_id: Option<String>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.set_pool_model_fallback(&pool_id, &model_id, fallback_model_id.as_deref())
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn add_account_pool_members(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    members: Vec<crate::domain::CreatePoolMemberInput>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.add_members_to_pool(&master_key, &pool_id, &members)
            .map_err(|e| e.to_string())?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, None)?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn remove_account_pool_member(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    member_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.remove_pool_member(&pool_id, &member_id)
            .map_err(|e| e.to_string())?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, None)?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn inject_pool_member_cooldown(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    member_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_pool_blocking(move || {
        let cooldowns = gateway.cooldown_snapshot();
        let pools = db
            .list_pools(&master_key, &cooldowns)
            .map_err(|e| e.to_string())?;
        let pool = pools
            .iter()
            .find(|p| p.id == pool_id)
            .ok_or_else(|| format!("ERR_POOL_NOT_FOUND|{pool_id}"))?;
        let member = pool
            .members
            .iter()
            .find(|m| m.id == member_id)
            .ok_or_else(|| format!("ERR_POOL_MEMBER_NOT_FOUND|{member_id}"))?;
        let until = chrono::Utc::now().timestamp_millis()
            + (pool.cooldown_seconds.clamp(10, 86_400) as i64) * 1000;
        gateway.set_member_cooldown(&member.account_id, until);
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn clear_pool_member_cooldown(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    member_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_pool_blocking(move || {
        let cooldowns = gateway.cooldown_snapshot();
        let pools = db
            .list_pools(&master_key, &cooldowns)
            .map_err(|e| e.to_string())?;
        if let Some(member) = pools
            .iter()
            .find(|p| p.id == pool_id)
            .and_then(|p| p.members.iter().find(|m| m.id == member_id))
        {
            gateway.clear_member_cooldown(&member.account_id);
        }
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn authorize_codearts_isolated_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    account_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.authorize_codearts_isolated(&master_key, &account_id)
            .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

fn update_agent_mounted_pools_sync(
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    gateway: &GatewayRuntime,
    agent_id: AgentId,
    mounted_pool_ids: Vec<String>,
    default_model_key: Option<String>,
) -> Result<PoolWorkspaceState, String> {
    let gw = gateway.runtime_state();
    let pools = db
        .list_pools(master_key, &gateway.cooldown_snapshot())
        .map_err(|e| e.to_string())?;
    let existing = db
        .get_stored_agent_bindings()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|b| b.agent_id == agent_id);
    let options = existing
        .as_ref()
        .map(|b| b.options.clone())
        .unwrap_or_default();
    let effective_default =
        default_model_key.or_else(|| existing.and_then(|b| b.default_model_key));

    let _binding: AgentBinding = apply_agent_wiring_for(
        db,
        master_key,
        &agent_id,
        &mounted_pool_ids,
        effective_default.as_deref(),
        &options,
        &pools,
        &gw.host,
        gw.port,
        gw.global_proxy_detected,
        None,
    )?;
    build_workspace_state(db, master_key, gateway)
}

#[tauri::command]
pub async fn update_agent_mounted_pools_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    mounted_pool_ids: Vec<String>,
    default_model_key: Option<String>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        update_agent_mounted_pools_sync(
            &db,
            &master_key,
            &gateway,
            agent_id,
            mounted_pool_ids,
            default_model_key,
        )
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

/// 将指定 Agent 绑定到某个调度方案，或传入 None/空字符串解除绑定（绝不清空任何方案）。
/// 若目标方案尚无暴露模型（如刚创建的空白方案），先安全恢复 Agent 旧配置，
/// 并仅记录其方案引用（status = Unbound），待方案开启模型后由扇出机制自动完成接线。
#[tauri::command]
pub async fn bind_agent_to_plan_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    pool_id: Option<String>,
    default_model_key: Option<String>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let target_pool_id = pool_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;

        let Some(pid) = target_pool_id else {
            unbind_and_restore_agent_for(
                &db,
                &master_key,
                &agent_id,
                &pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
            )?;
            return build_workspace_state(&db, &master_key, &gateway);
        };

        if !pools.iter().any(|p| p.id == pid) {
            return Err(format!("ERR_POOL_NOT_FOUND|{pid}"));
        }

        let existing = db
            .get_stored_agent_bindings()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|b| b.agent_id == agent_id);
        let options = existing
            .as_ref()
            .map(|b| b.options.clone())
            .unwrap_or_default();
        let prefix = format!("{pid}::");
        let effective_default = default_model_key.or_else(|| {
            existing
                .as_ref()
                .and_then(|b| b.default_model_key.clone())
                .filter(|k| k.starts_with(&prefix))
        });
        let mounted = vec![pid.clone()];
        let exposed = compute_ingress_exposed_models(
            TargetAgentId::from_id(agent_id.as_str()),
            &mounted,
            effective_default.as_deref(),
            &pools,
            chrono::Utc::now().timestamp_millis(),
        );

        if exposed.is_empty() {
            if existing
                .as_ref()
                .is_some_and(|b| !b.mounted_pool_ids.is_empty())
            {
                unbind_and_restore_agent_for(
                    &db,
                    &master_key,
                    &agent_id,
                    &pools,
                    &gw.host,
                    gw.port,
                    gw.global_proxy_detected,
                    None,
                )?;
            }
            let preserved = crate::storage::pools::StoredAgentBinding {
                agent_id: agent_id.clone(),
                mounted_pool_ids: mounted,
                default_model_key: None,
                options,
                status: crate::domain::AgentBindingStatus::Unbound,
                last_hit_at: existing.and_then(|b| b.last_hit_at),
            };
            db.upsert_agent_binding(&preserved)
                .map_err(|e| e.to_string())?;
        } else {
            apply_agent_wiring_for(
                &db,
                &master_key,
                &agent_id,
                &mounted,
                effective_default.as_deref(),
                &options,
                &pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
            )?;
        }
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn set_agent_default_model_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    model_key: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        let existing = db
            .get_stored_agent_bindings()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|b| b.agent_id == agent_id);
        let mut mounted = existing
            .as_ref()
            .map(|b| b.mounted_pool_ids.clone())
            .unwrap_or_default();
        if let Some((pid, _)) = model_key.split_once("::") {
            if !mounted.iter().any(|id| id == pid) {
                mounted.push(pid.to_string());
            }
        }
        let options = existing.map(|b| b.options).unwrap_or_default();
        let _ = apply_agent_wiring_for(
            &db,
            &master_key,
            &agent_id,
            &mounted,
            Some(&model_key),
            &options,
            &pools,
            &gw.host,
            gw.port,
            gw.global_proxy_detected,
            None,
        )?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn mount_pool_to_agents_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    agent_ids: Vec<AgentId>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        let stored_list = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;

        for agent_id in agent_ids {
            let existing = stored_list.iter().find(|b| b.agent_id == agent_id);
            let mut mounted = existing
                .map(|b| b.mounted_pool_ids.clone())
                .unwrap_or_default();
            if !mounted.contains(&pool_id) {
                mounted.push(pool_id.clone());
            }
            let options = existing.map(|b| b.options.clone()).unwrap_or_default();
            let def_key = existing.and_then(|b| b.default_model_key.clone());
            apply_agent_wiring_for(
                &db,
                &master_key,
                &agent_id,
                &mounted,
                def_key.as_deref(),
                &options,
                &pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
            )?;
        }
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn unmount_pool_from_agent_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    pool_id: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let (ws, changed) = run_gated_pool_blocking(move || {
        let stored_list = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;
        let Some(existing) = stored_list.into_iter().find(|b| b.agent_id == agent_id) else {
            return Ok((build_workspace_state(&db, &master_key, &gateway)?, false));
        };
        let next_mounted: Vec<String> = existing
            .mounted_pool_ids
            .into_iter()
            .filter(|id| id != &pool_id)
            .collect();
        let ws = update_agent_mounted_pools_sync(
            &db,
            &master_key,
            &gateway,
            agent_id,
            next_mounted,
            existing.default_model_key,
        )?;
        Ok((ws, true))
    })
    .await?;
    if changed {
        emit_workspace_updated(&app);
    }
    Ok(ws)
}

#[tauri::command]
pub async fn unbind_agent_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        unbind_and_restore_agent_for(
            &db,
            &master_key,
            &agent_id,
            &pools,
            &gw.host,
            gw.port,
            gw.global_proxy_detected,
            None,
        )?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn clear_agent_wiring_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    mode: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        clear_agent_wiring_for(
            &db,
            &master_key,
            &agent_id,
            &pools,
            &gw.host,
            gw.port,
            gw.global_proxy_detected,
            None,
            &mode,
        )?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn clear_all_agent_wiring_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    mode: String,
    stop_gateway: bool,
) -> Result<ClearAllAgentsResult, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let res = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        let mut cleared = Vec::new();
        let mut failed = Vec::new();
        for agent_id in list_ingress_agent_ids() {
            match clear_agent_wiring_for(
                &db,
                &master_key,
                &agent_id,
                &pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
                &mode,
            ) {
                Ok(_) => cleared.push(agent_id.as_str().to_string()),
                Err(e) => failed.push(format!("{}: {}", agent_id.as_str(), e)),
            }
        }
        if stop_gateway {
            gateway.stop_server();
        }
        let workspace = build_workspace_state(&db, &master_key, &gateway)?;
        Ok(ClearAllAgentsResult {
            workspace,
            cleared,
            failed,
        })
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(res)
}

#[tauri::command]
pub async fn repair_agent_drift_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        let existing = db
            .get_stored_agent_bindings()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|b| b.agent_id == agent_id)
            .ok_or_else(|| "ERR_AGENT_NO_POOL_MOUNTED".to_string())?;
        apply_agent_wiring_for(
            &db,
            &master_key,
            &agent_id,
            &existing.mounted_pool_ids,
            existing.default_model_key.as_deref(),
            &existing.options,
            &pools,
            &gw.host,
            gw.port,
            gw.global_proxy_detected,
            None,
        )?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn restart_agent_client_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = tokio::task::spawn_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        restart_agent_process_for(
            &db,
            &agent_id,
            &pools,
            &gw.host,
            gw.port,
            gw.global_proxy_detected,
            None,
        )?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await
    .map_err(|e| format!("ERR_CLIENT_RESTART_TASK_INTERRUPTED|{e}"))??;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn toggle_agent_option_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    key: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        let mut stored = db
            .get_stored_agent_bindings()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|b| b.agent_id == agent_id)
            .unwrap_or(crate::storage::pools::StoredAgentBinding {
                agent_id: agent_id.clone(),
                mounted_pool_ids: Vec::new(),
                default_model_key: None,
                options: Default::default(),
                status: crate::domain::AgentBindingStatus::Unbound,
                last_hit_at: None,
            });

        match key.as_str() {
            "claudeIsolatedTwin" => {
                stored.options.claude_isolated_twin =
                    Some(!stored.options.claude_isolated_twin.unwrap_or(false));
            }
            "codexPreserveTable" => {
                stored.options.codex_preserve_table =
                    Some(!stored.options.codex_preserve_table.unwrap_or(true));
            }
            "opencodeSchemaVersion" => {
                let next = if stored.options.opencode_schema_version.as_deref() == Some("v1") {
                    "v2"
                } else {
                    "v1"
                };
                stored.options.opencode_schema_version = Some(next.to_string());
            }
            _ => {}
        }

        if stored.mounted_pool_ids.is_empty() {
            db.upsert_agent_binding(&stored)
                .map_err(|e| e.to_string())?;
        } else {
            apply_agent_wiring_for(
                &db,
                &master_key,
                &stored.agent_id,
                &stored.mounted_pool_ids,
                stored.default_model_key.as_deref(),
                &stored.options,
                &pools,
                &gw.host,
                gw.port,
                gw.global_proxy_detected,
                None,
            )?;
        }
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn detect_agent_environment_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_pool_blocking(move || build_workspace_state(&db, &master_key, &gateway)).await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn run_pool_simulation_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    input: RunPoolSimulationInput,
) -> Result<RunPoolSimulationResult, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let res = run_pool_blocking(move || gateway.run_simulation(&db, &master_key, &input)).await?;
    emit_workspace_updated(&app);
    Ok(res)
}

#[tauri::command]
pub async fn set_agent_tool_models_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    tool_id: String,
    model_ids: Vec<String>,
    default_model_key: Option<String>,
    enable_listed: Option<bool>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let (pool_id, binding) =
            resolve_agent_plan_id_and_binding(&db, &master_key, &agent_id)?;
        db.set_pool_tool_models_with_reenable(
            &master_key,
            &pool_id,
            &tool_id,
            &model_ids,
            enable_listed.unwrap_or(false),
        )
        .map_err(|e| e.to_string())?;
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        let effective_default = default_model_key.or_else(|| binding.default_model_key.clone());
        apply_or_unbind_agent_models(
            &db,
            &master_key,
            &agent_id,
            &pool_id,
            &binding,
            effective_default.as_deref(),
            &pools,
            &gw,
        )?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, Some(&agent_id))?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

/// 「全部订阅」批量写入的一组模型方案。
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolModelPlanInput {
    pub tool_id: String,
    pub model_ids: Vec<String>,
    /// 该组方案希望成为默认模型时，给出完整的 `<poolId>::<tool>/<model>`
    #[serde(default)]
    pub default_model_key: Option<String>,
}

/// 一次写入某个 Agent 在多个订阅工具上的模型方案。
///
/// 逐条调用 `set_agent_tool_models_cmd` 时每条都会重建一次 workspace（~36ms + 200KB 回传），
/// 「全部订阅」在 6 Agent × 4 订阅下就是 24 次。这里合并成一次落库 + 一次接线 + 一次回传。
#[tauri::command]
pub async fn set_agent_tool_models_batch_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    entries: Vec<AgentToolModelPlanInput>,
) -> Result<PoolWorkspaceState, String> {
    if entries.is_empty() {
        let db = Arc::clone(&state.db);
        let master_key = state.master_key;
        let gateway = Arc::clone(&state.gateway);
        return run_pool_blocking(move || build_workspace_state(&db, &master_key, &gateway)).await;
    }
    // 上限仅用于防御异常调用（支持多工具批量同步与未来扩展）
    if entries.len() > 64 {
        return Err("ERR_POOL_MODEL_PLAN_TOO_MANY".to_string());
    }
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let gw = gateway.runtime_state();
        let (pool_id, binding) =
            resolve_agent_plan_id_and_binding(&db, &master_key, &agent_id)?;
        for entry in &entries {
            db.set_pool_tool_models(&master_key, &pool_id, &entry.tool_id, &entry.model_ids)
                .map_err(|e| {
                    format!("ERR_AGENT_MODEL_PLAN_WRITE_FAILED|{} / {e}", entry.tool_id)
                })?;
        }
        let pools = db
            .list_pools(&master_key, &gateway.cooldown_snapshot())
            .map_err(|e| e.to_string())?;
        let effective_default = entries
            .iter()
            .find_map(|e| e.default_model_key.clone())
            .or_else(|| binding.default_model_key.clone());
        apply_or_unbind_agent_models(
            &db,
            &master_key,
            &agent_id,
            &pool_id,
            &binding,
            effective_default.as_deref(),
            &pools,
            &gw,
        )?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, Some(&agent_id))?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

/// 直接编辑指定方案在某个工具下的暴露模型集合，并扇出重写所有引用该方案的 Agent 配置。
#[tauri::command]
pub async fn set_plan_tool_models_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    tool_id: String,
    model_ids: Vec<String>,
    enable_listed: Option<bool>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.set_pool_tool_models_with_reenable(
            &master_key,
            &pool_id,
            &tool_id,
            &model_ids,
            enable_listed.unwrap_or(false),
        )
        .map_err(|e| e.to_string())?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, None)?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn update_agent_tool_schedule_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    tool_id: String,
    ordered_account_ids: Vec<String>,
    enabled_account_ids: Vec<String>,
    strategy: Option<PoolStrategy>,
    skip_active_client_account: Option<bool>,
    cooldown_seconds: Option<u64>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        let (pool_id, _binding) =
            resolve_agent_plan_id_and_binding(&db, &master_key, &agent_id)?;
        db.update_pool_tool_account_schedule(
            &master_key,
            &pool_id,
            &tool_id,
            &ordered_account_ids,
            &enabled_account_ids,
            strategy,
            skip_active_client_account,
            cooldown_seconds,
        )
        .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolScheduleInput {
    pub tool_id: String,
    pub ordered_account_ids: Vec<String>,
    pub enabled_account_ids: Vec<String>,
}

/// 一次写入某个 Agent 在多个订阅工具上的账号调度方案。
///
/// 逐工具调用 `update_agent_tool_schedule_cmd` 时每次都会重建一次 workspace
/// （~36ms + 200KB 回传）并 emit 一次事件；「全部工具同步」在 6 Agent × 4 订阅下
/// 就是 24 次。这里合并成一次落库 + 一次快照，语义与单工具版本逐字一致。
#[tauri::command]
pub async fn update_agent_tool_schedule_batch_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    agent_id: AgentId,
    entries: Vec<AgentToolScheduleInput>,
    strategy: Option<PoolStrategy>,
    skip_active_client_account: Option<bool>,
    cooldown_seconds: Option<u64>,
) -> Result<PoolWorkspaceState, String> {
    if entries.len() > 64 {
        return Err("ERR_POOL_SCHEDULE_PLAN_TOO_MANY".to_string());
    }
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    if entries.is_empty() {
        return run_pool_blocking(move || build_workspace_state(&db, &master_key, &gateway)).await;
    }
    let ws = run_gated_pool_blocking(move || {
        let (pool_id, _binding) =
            resolve_agent_plan_id_and_binding(&db, &master_key, &agent_id)?;
        for entry in &entries {
            db.update_pool_tool_account_schedule(
                &master_key,
                &pool_id,
                &entry.tool_id,
                &entry.ordered_account_ids,
                &entry.enabled_account_ids,
                strategy,
                skip_active_client_account,
                cooldown_seconds,
            )
            .map_err(|e| {
                format!(
                    "ERR_AGENT_SCHEDULE_PLAN_WRITE_FAILED|{} / {e}",
                    entry.tool_id
                )
            })?;
        }
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

/// 直接编辑指定方案在某个工具下的账号调度顺序与策略（网关热生效，无需重写 Agent 配置文件）。
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn update_plan_tool_schedule_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    tool_id: String,
    ordered_account_ids: Vec<String>,
    enabled_account_ids: Vec<String>,
    strategy: Option<PoolStrategy>,
    skip_active_client_account: Option<bool>,
    cooldown_seconds: Option<u64>,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.update_pool_tool_account_schedule(
            &master_key,
            &pool_id,
            &tool_id,
            &ordered_account_ids,
            &enabled_account_ids,
            strategy,
            skip_active_client_account,
            cooldown_seconds,
        )
        .map_err(|e| e.to_string())?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[tauri::command]
pub async fn clear_plan_config_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    pool_id: String,
    scope: String,
) -> Result<PoolWorkspaceState, String> {
    let db = Arc::clone(&state.db);
    let master_key = state.master_key;
    let gateway = Arc::clone(&state.gateway);
    let ws = run_gated_pool_blocking(move || {
        db.clear_plan_config(&pool_id, &scope)
            .map_err(|e| e.to_string())?;
        fanout_rewire_agents_for_pool(&db, &master_key, &gateway, &pool_id, None)?;
        build_workspace_state(&db, &master_key, &gateway)
    })
    .await?;
    emit_workspace_updated(&app);
    Ok(ws)
}

#[cfg(test)]
mod port_probe_tests {
    use super::{probe_port, PortProbe};

    /// 占用中的端口必须被识别为 `InUse`；释放后必须回到 `Free`。
    ///
    /// 这条用例锁定的是 `update_gateway_port_cmd` 的提示语义：探测结果只用于
    /// 尽早给出可执行提示，`InUse` 时必须明确告知「被其它进程占用」，
    /// 而不是笼统地报一个 bind 原始错误。
    #[test]
    fn occupied_port_is_reported_as_in_use_then_free_after_release() {
        // 绑定 0 让内核分配一个空闲端口，避免与真实服务撞车
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral");
        let port = listener.local_addr().expect("local addr").port();

        assert!(
            matches!(probe_port(port), PortProbe::InUse),
            "端口 {port} 已被占用，探测必须返回 InUse"
        );

        drop(listener);
        // 端口刚释放的瞬间，同进程里并行跑的其它用例可能恰好抢到同一个临时端口，
        // 于是探测返回 InUse——那是调度竞态，不是探测逻辑回归。给一个很短的窗口重试，
        // 持续 InUse 才判失败。
        let mut probe = probe_port(port);
        for _ in 0..50 {
            if matches!(probe, PortProbe::Free) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            probe = probe_port(port);
        }
        assert!(
            matches!(probe, PortProbe::Free),
            "端口 {port} 释放后探测必须返回 Free（持续 InUse 多半是并行用例抢占了该临时端口）"
        );
    }
}

#[cfg(test)]
mod wiring_write_gate_tests {
    use super::run_gated_pool_blocking;

    /// 两条「改同一个 Agent 配置」的命令并发下发时，写入必须串行化。
    ///
    /// 旧实现把闭包丢进 `spawn_blocking`，两条命令真的并行跑：各自读一份旧快照、
    /// 各自重写同一份配置文件 → 后写的那份用旧快照把先写的那次改动整个覆盖掉
    /// （用户表现为「刚勾的模型没生效 / 又变回去了」）。
    #[tokio::test]
    async fn concurrent_agent_config_writes_are_serialized() {
        let dir = std::env::temp_dir().join(format!("qwitch-gate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("agent.json");

        let write = |tag: &'static str| {
            let path = path.clone();
            run_gated_pool_blocking(move || {
                // 「读快照 → 改 → 写回」：写回用的必须是最新快照
                let snapshot = std::fs::read_to_string(&path).unwrap_or_default();
                std::thread::sleep(std::time::Duration::from_millis(50));
                std::fs::write(&path, format!("{snapshot}\"{tag}\":1,"))
                    .map_err(|e| e.to_string())?;
                Ok(())
            })
        };

        let (ra, rb) = tokio::join!(write("a"), write("b"));
        ra.expect("a ok");
        rb.expect("b ok");

        let content = std::fs::read_to_string(&path).expect("read");
        assert!(
            content.contains("\"a\":1") && content.contains("\"b\":1"),
            "并发写同一份配置时有一次写入被旧快照覆盖了：{content}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
