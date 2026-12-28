mod body_rewrite;
pub mod cockpit;
mod codex_signin;
mod db_blocking;
pub(crate) use crate::providers::doubaowork::protocol as doubao;
mod follow_up;
mod http_ingress;
pub(crate) mod io_frames;
pub mod ir;
mod privstream;
mod qoder;
pub(crate) mod reasoning;
mod relay;
mod routing;
pub mod scheduler;
mod sse_frames;
pub(crate) mod textcalls;
pub(crate) mod textguard;
mod trae;
mod trae_agent_v3;
mod upstream_call;
mod upstream_classify;
mod upstream_send;
mod urlguard;

use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::adapter::ToolAdapter;
use crate::agent_wiring::{detect_bridge_runtime, detect_global_proxy_active};
use crate::domain::{
    upstream_model_protocol_for_incoming, AccountPool, CredentialEnvelope, CredentialPayload,
    GatewayRuntimeState, PoolMember, RoutingAttempt, RoutingAttemptOutcome, RoutingTraceItem,
    RoutingTraceStatus, RunPoolSimulationInput, RunPoolSimulationResult, SimulationFailureMode,
    WireProtocolKind,
};
use crate::storage::QwitchDatabase;

use db_blocking::{db_best_effort, db_call};
pub(crate) use follow_up::FollowUpRecord;
pub use follow_up::FollowUpTracker;
use http_ingress::handle_http_connection;
use io_frames::write_http_response;
pub(crate) use io_frames::{format_reqwest_error_chain, read_bounded_response_text};
pub(crate) use qoder::send_qoder_stream;
use routing::{log_db_result, now_local_hms, record_affinity_inner, scoped_affinity_session_key};
use scheduler::select_candidates_for_request_with_context;
pub(crate) use trae::{send_trae_stream, send_trae_stream_with_tracker};
pub(crate) use upstream_call::{
    call_minimax_buffered, call_standard_http_buffered, call_workbuddy_buffered,
    send_workbuddy_stream,
};
pub(crate) use upstream_classify::{first_sse_error_frame, redact_secrets};
pub(crate) use upstream_send::{
    send_codearts_stream, send_minimax_stream, send_standard_http_stream, StandardHttpOptions,
};
pub(crate) use urlguard::validate_custom_base_url;
pub(crate) use urlguard::{is_denied_custom_header, is_lan_http_url, is_loopback_http_url};

struct InFlightEntry {
    summary: cockpit::InFlightRequestSummary,
    cancel_tx: tokio::sync::watch::Sender<bool>,
}

/// RAII 守卫：确保网关请求无论正常结束、报错还是 panic，都会从在途表注销并刷新驾驶舱快照。
pub struct InFlightGuard {
    runtime: Arc<GatewayRuntime>,
    request_id: String,
}

impl InFlightGuard {
    pub fn update_target(
        &self,
        pool_id: &str,
        model: &str,
        account_id: &str,
        account_label: &str,
        tool_id: &str,
    ) {
        {
            let now_ms = chrono::Utc::now().timestamp_millis();
            let mut g = self.runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut updated_agent = None;
            if let Some(entry) = g.in_flight.get_mut(&self.request_id) {
                entry.summary.pool_id = pool_id.to_string();
                entry.summary.model = model.to_string();
                entry.summary.account_id = account_id.to_string();
                entry.summary.account_label = account_label.to_string();
                entry.summary.tool_id = tool_id.to_string();
                updated_agent = Some(entry.summary.agent_id.clone());
            }
            if let Some(agent_id) = updated_agent {
                let (last_output_tps, last_ttft_ms, last_speed_ms) = g
                    .recent_agent_activity
                    .get(&agent_id)
                    .map(|prev| (prev.last_output_tps, prev.last_ttft_ms, prev.last_speed_ms))
                    .unwrap_or((None, None, None));
                g.recent_agent_activity.insert(
                    agent_id,
                    cockpit::AgentActivityRecord {
                        pool_id: pool_id.to_string(),
                        model_id: model.to_string(),
                        account_id: account_id.to_string(),
                        account_label: account_label.to_string(),
                        tool_id: tool_id.to_string(),
                        last_active_ms: now_ms,
                        last_output_tps,
                        last_ttft_ms,
                        last_speed_ms,
                    },
                );
            }
        }
        self.runtime.notify_cockpit_changed();
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        {
            let mut g = self.runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.in_flight.remove(&self.request_id);
        }
        self.runtime.notify_cockpit_changed();
    }
}

struct GatewayInner {
    running: bool,
    host: String,
    port: u16,
    cooldowns: HashMap<String, i64>,
    session_affinity: HashMap<String, String>,
    /// 会话亲和的插入顺序（与 session_affinity 同步维护），超限时按序淘汰最早键
    affinity_order: std::collections::VecDeque<String>,
    sim_proxy_override: Option<bool>,
    sim_bridge_override: Option<(String, String)>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    server_task: Option<tokio::task::JoinHandle<()>>,
    /// 每号池进程内轮询游标（避免并发请求读到同一 today_requests 快照而全部命中同一账号）
    rr_counters: HashMap<String, u64>,
    /// 桌面客户端进程运行态缓存（tool_id -> (is_running, fetched_at_ms)），避免每次路由都跑 ps/pgrep
    client_running_cache: HashMap<String, (bool, i64)>,
    /// 接入 Agent 进程运行态缓存（(fetched_at_ms, running_agent_ids)），供驾驶舱快照 3s 复用
    running_agents_cache: Option<(i64, std::collections::HashSet<String>)>,
    /// OpenAI Responses 协议跨协议增量流式开关（默认关闭，关闭时走缓冲+合成，保证 codex 稳定）
    responses_streaming: bool,
    /// 运行期手动切号 Override：`(pool_id, model_id) -> ManualRouteOverride`
    manual_overrides: HashMap<(String, String), cockpit::ManualRouteOverride>,
    /// 手动切号恢复定时器句柄（覆盖 / 清除 / 删号时立即 abort，避免泄漏最长 7 天睡眠任务）
    manual_override_timers: HashMap<(String, String), tokio::task::AbortHandle>,
    /// 运行期手动暂停的 Agent ID 集合（重启自动清空，不写本地配置文件）
    paused_agents: std::collections::HashSet<String>,
    /// 当前在途网关请求表（用于驾驶舱实时活动展示与一键中止在途 SSE 流）
    in_flight: HashMap<String, InFlightEntry>,
    /// 账号连续真实上游失败计数：`account_id -> (count, last_failure_ms, last_reason)`
    consecutive_failures: HashMap<String, (u32, i64, String)>,
    /// 各号池最近流量时间戳（ms）
    recent_pool_traffic: HashMap<String, i64>,
    /// 各号池最近实际服务模型 ID
    recent_model_by_pool: HashMap<String, String>,
    /// 各接入 Agent 最近活动记录
    recent_agent_activity: HashMap<String, cockpit::AgentActivityRecord>,
    /// 是否启用被动查额（随 `quota_alert_enabled || capsule_enabled` 同步，避免关闭时仍 spawn 任务读 DB）
    passive_refresh_enabled: bool,
    /// 各账号最近一次被动查额时间戳（ms）
    passive_refresh_last_ms: HashMap<String, i64>,
    /// 未关闭的驾驶舱预警（有界环形上限 `MAX_ACTIVE_ALERTS`）
    active_alerts: Vec<cockpit::CockpitAlertDto>,
    /// 用户手动指定观察的计划 ID
    selected_pool_id: Option<String>,
    /// 用户当前聚焦的接入 Agent ID（用于多 Agent 共享方案时消歧模型）
    selected_agent_id: Option<String>,
}

pub struct GatewayRuntime {
    inner: Mutex<GatewayInner>,
    /// 启停生命周期异步互斥锁，避免并发 start_server / stop_server 竞态
    lifecycle_lock: tokio::sync::Mutex<()>,
    /// 启停世代计数：同步 stop_server() 递增此值，防止与正在 bind 的异步 start_server() 竞态
    lifecycle_gen: std::sync::atomic::AtomicU64,
    /// 按 `account_id` 隔离的 RefreshSingleFlight 锁（完全独立于 AntiRiskScheduler 队列锁）
    refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// 路由快照缓存（号池 + Agent 绑定），避免每个请求都查 SQLite 并逐账号解密凭据
    routing_snapshot: Mutex<Option<RoutingSnapshotCache>>,
    /// 路由快照缓存未命中单飞锁，避免 TTL 到期瞬间 N 并发同时穿透 SQLite 并重复解密凭据
    routing_snapshot_refresh_lock: tokio::sync::Mutex<()>,
    /// 路由快照代际号：防止失效发生在 in-flight db_call 期间时被旧快照回写覆盖
    routing_snapshot_gen: std::sync::atomic::AtomicU64,
    /// P0-A 备份/导入全局读写闸门：所有凭据刷新路径持读锁，导出/导入持写锁。
    backup_rwlock: std::sync::OnceLock<Arc<tokio::sync::RwLock<()>>>,
    /// 驾驶舱事件/通知/后台资源回调（解耦 `tauri::AppHandle` 以便单测）
    cockpit_sink: std::sync::OnceLock<Arc<dyn cockpit::CockpitEventSink>>,
}

/// 路由快照缓存条目；TTL 很短，仅用于吸收同一波并发请求的重复读取。
struct RoutingSnapshotCache {
    fetched_at_ms: i64,
    pools: Arc<Vec<AccountPool>>,
    bindings: Arc<Vec<crate::storage::pools::StoredAgentBinding>>,
}

const ROUTING_SNAPSHOT_TTL_MS: i64 = 1_500;

impl Default for GatewayRuntime {
    fn default() -> Self {
        Self::new()
    }
}

fn normalize_auth_patch_expiry(value: &Value) -> Option<i64> {
    match value {
        Value::String(s) if !s.trim().is_empty() => chrono::DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|d| d.timestamp_millis()),
        Value::Number(n) => {
            let raw = n.as_i64()?;
            // 兼容秒/毫秒时间戳：毫秒级数值远大于 1e10。
            Some(if raw > 10_000_000_000 {
                raw
            } else {
                raw * 1000
            })
        }
        _ => None,
    }
}

/// 把插件回传的 `authPatch` 合并进 Token 凭据，返回是否发生变化。
fn apply_egress_auth_patch(env: &mut CredentialEnvelope, patch: &Value) -> Result<bool, String> {
    let CredentialPayload::Token {
        access_token,
        refresh_token,
        expires_at,
        ..
    } = &mut env.payload
    else {
        return Err("ERR_AUTHPATCH_TOKEN_ONLY".into());
    };
    let string_field = |names: &[&str]| {
        names.iter().find_map(|name| {
            patch
                .get(*name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
    };
    let mut changed = false;
    if let Some(next) = string_field(&["accessToken", "access_token"]) {
        if *access_token != next {
            *access_token = next;
            changed = true;
        }
    }
    if let Some(next) = string_field(&["refreshToken", "refresh_token"]) {
        if refresh_token.as_deref() != Some(next.as_str()) {
            *refresh_token = Some(next);
            changed = true;
        }
    }
    if let Some(raw) = patch.get("expiresAt").or_else(|| patch.get("expires_at")) {
        if let Some(next) = normalize_auth_patch_expiry(raw) {
            if *expires_at != Some(next) {
                *expires_at = Some(next);
                changed = true;
            }
        }
    }
    Ok(changed)
}

/// 在账号级单飞锁内读取凭据、应用补丁并加密落盘。
async fn persist_egress_auth_patch(
    runtime: &GatewayRuntime,
    db: &Arc<QwitchDatabase>,
    master_key: &[u8; 32],
    account_id: &str,
    tool_id: &str,
    patch: &Value,
) -> Result<bool, String> {
    if db_call(db, |db| {
        Ok::<_, String>(crate::commands::is_migration_frozen(db))
    })
    .await
    .unwrap_or(false)
    {
        return Ok(false);
    }
    let _backup_read_guard = match runtime.backup_rwlock() {
        Some(rw) => Some(rw.read().await),
        None => None,
    };
    let lock = runtime.refresh_lock_for(account_id);
    let _guard = lock.lock().await;
    if db_call(db, |db| {
        Ok::<_, String>(crate::commands::is_migration_frozen(db))
    })
    .await
    .unwrap_or(false)
    {
        return Ok(false);
    }
    let key = *master_key;
    let id = account_id.to_string();
    let (summary, mut env) = db_call(db, move |db| db.get_account_credential(&key, &id))
        .await
        .map_err(|e| format!("Failed to read credential: {e}"))?;
    if summary.tool_id != tool_id {
        return Err(format!(
            "ERR_AUTHPATCH_TOOL_MISMATCH|{tool_id} ≠ {}",
            summary.tool_id
        ));
    }
    if !apply_egress_auth_patch(&mut env, patch)? {
        return Ok(false);
    }
    let id = account_id.to_string();
    db_call(db, move |db| {
        db.bind_account_credential(&key, &id, None, &env)
    })
    .await
    .map_err(|e| format!("Failed to persist refreshed credential: {e}"))?;
    Ok(true)
}

/// 为一次上游调用创建 authPatch 接收通道；消费端异步落盘，不阻塞流式响应。
fn spawn_auth_patch_sink(
    runtime: Arc<GatewayRuntime>,
    db: Arc<QwitchDatabase>,
    master_key: [u8; 32],
    account_id: String,
    tool_id: String,
) -> crate::plugins::egress::AuthPatchSender {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(patch) = rx.recv().await {
            if let Err(err) =
                persist_egress_auth_patch(&runtime, &db, &master_key, &account_id, &tool_id, &patch)
                    .await
            {
                eprintln!("[gateway] authPatch 落盘失败: {err}");
            }
        }
    });
    tx
}

impl GatewayRuntime {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(GatewayInner {
                running: false,
                host: "127.0.0.1".into(),
                port: 8187,
                cooldowns: HashMap::new(),
                session_affinity: HashMap::new(),
                affinity_order: std::collections::VecDeque::new(),
                sim_proxy_override: None,
                sim_bridge_override: None,
                shutdown_tx: None,
                server_task: None,
                rr_counters: HashMap::new(),
                client_running_cache: HashMap::new(),
                running_agents_cache: None,
                // OpenAI Responses 跨协议增量流式：**默认开启**。
                //
                // 历史背景：该能力自 v0.8 起以环境变量 `QWITCH_GATEWAY_RESPONSES_STREAMING=1`
                // 灰度开启，默认关闭是为了「等真机 Codex 冒烟」。现在 Codex 桌面版的
                // 协议级行为已由集成测试覆盖（带 tools 的 Responses 请求逐帧下发），
                // 继续默认关闭只让 Codex 用户永远拿到整段缓冲的响应。
                //
                // 急停开关：设置 `QWITCH_GATEWAY_RESPONSES_STREAMING=0` 即可退回整段缓冲，
                // 兼容判定（compat 引擎）会同步降级徽标，不会出现「标签与行为脱钩」。
                responses_streaming: std::env::var("QWITCH_GATEWAY_RESPONSES_STREAMING")
                    .map(|v| !matches!(v.as_str(), "0" | "false" | "FALSE" | "no" | "off"))
                    .unwrap_or(true),
                manual_overrides: HashMap::new(),
                manual_override_timers: HashMap::new(),
                paused_agents: std::collections::HashSet::new(),
                in_flight: HashMap::new(),
                consecutive_failures: HashMap::new(),
                recent_pool_traffic: HashMap::new(),
                recent_model_by_pool: HashMap::new(),
                recent_agent_activity: HashMap::new(),
                passive_refresh_enabled: false,
                passive_refresh_last_ms: HashMap::new(),
                active_alerts: Vec::new(),
                selected_pool_id: None,
                selected_agent_id: None,
            }),
            lifecycle_lock: tokio::sync::Mutex::new(()),
            lifecycle_gen: std::sync::atomic::AtomicU64::new(0),
            refresh_locks: Mutex::new(HashMap::new()),
            routing_snapshot: Mutex::new(None),
            routing_snapshot_refresh_lock: tokio::sync::Mutex::new(()),
            routing_snapshot_gen: std::sync::atomic::AtomicU64::new(0),
            backup_rwlock: std::sync::OnceLock::new(),
            cockpit_sink: std::sync::OnceLock::new(),
        }
    }

    pub fn set_cockpit_sink(&self, sink: Arc<dyn cockpit::CockpitEventSink>) {
        let _ = self.cockpit_sink.set(sink);
    }

    pub fn set_backup_rwlock(&self, lock: Arc<tokio::sync::RwLock<()>>) {
        let _ = self.backup_rwlock.set(lock);
    }

    /// 同步被动查额开关（`quota_alert_enabled || capsule_enabled`）。
    pub fn set_passive_refresh_enabled(&self, enabled: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.passive_refresh_enabled = enabled;
    }

    pub(crate) fn backup_rwlock(&self) -> Option<&Arc<tokio::sync::RwLock<()>>> {
        self.backup_rwlock.get()
    }

    pub fn is_running(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).running
    }

    pub fn port(&self) -> u16 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).port
    }

    pub fn host(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .host
            .clone()
    }

    pub async fn running_clients_for_pool(
        &self,
        pool: &AccountPool,
    ) -> std::collections::HashSet<String> {
        use crate::platform::{NativePlatformHost, PlatformHost};
        let mut result = std::collections::HashSet::new();
        if !pool.skip_active_client_account {
            return result;
        }
        let target_tools: std::collections::HashSet<String> = pool
            .members
            .iter()
            .filter(|m| {
                m.enabled
                    && m.is_active_on_client.unwrap_or(false)
                    && !crate::plugins::registry::global_egress_concurrent_with_desktop_client(
                        &m.tool_id,
                    )
            })
            .map(|m| m.tool_id.clone())
            .collect();
        if target_tools.is_empty() {
            return result;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut misses = Vec::new();
        {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            for tid in target_tools {
                if let Some((running, cached_at)) = g.client_running_cache.get(&tid) {
                    if now_ms - *cached_at < 5_000 {
                        if *running {
                            result.insert(tid);
                        }
                        continue;
                    }
                }
                misses.push(tid);
            }
        }
        for tid in misses {
            let probe_tid = tid.clone();
            let running = tokio::task::spawn_blocking(move || {
                NativePlatformHost
                    .is_client_running(&probe_tid)
                    .unwrap_or(false)
            })
            .await
            .unwrap_or(false);
            let fetched_at = chrono::Utc::now().timestamp_millis();
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .client_running_cache
                .insert(tid.clone(), (running, fetched_at));
            if running {
                result.insert(tid);
            }
        }
        result
    }

    pub fn running_clients_for_pool_sync(
        &self,
        pool: &AccountPool,
    ) -> std::collections::HashSet<String> {
        if !pool.skip_active_client_account {
            return std::collections::HashSet::new();
        }
        let target_tools: std::collections::HashSet<String> = pool
            .members
            .iter()
            .filter(|m| {
                m.enabled
                    && m.is_active_on_client.unwrap_or(false)
                    && !crate::plugins::registry::global_egress_concurrent_with_desktop_client(
                        &m.tool_id,
                    )
            })
            .map(|m| m.tool_id.clone())
            .collect();
        self.running_clients_for_tools_sync(target_tools)
    }

    /// 批量同步探测指定出口工具的桌面客户端运行态（5s 缓存）。
    fn running_clients_for_tools_sync(
        &self,
        target_tools: std::collections::HashSet<String>,
    ) -> std::collections::HashSet<String> {
        use crate::platform::{NativePlatformHost, PlatformHost};
        let mut result = std::collections::HashSet::new();
        let now_ms = chrono::Utc::now().timestamp_millis();
        for tid in target_tools {
            let cached = {
                let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.client_running_cache
                    .get(&tid)
                    .filter(|(_, ts)| now_ms - *ts < 5_000)
                    .map(|(r, _)| *r)
            };
            let running = match cached {
                Some(r) => r,
                None => {
                    let r = NativePlatformHost.is_client_running(&tid).unwrap_or(false);
                    self.inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .client_running_cache
                        .insert(tid.clone(), (r, now_ms));
                    r
                }
            };
            if running {
                result.insert(tid);
            }
        }
        result
    }

    pub fn runtime_state(&self) -> GatewayRuntimeState {
        let (running, host, port, proxy_ovr, bridge_ovr) = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                g.running,
                g.host.clone(),
                g.port,
                g.sim_proxy_override,
                g.sim_bridge_override.clone(),
            )
        };
        let (bridge_runtime, bridge_version) = bridge_ovr.unwrap_or_else(detect_bridge_runtime);
        let global_proxy_detected = proxy_ovr.unwrap_or_else(detect_global_proxy_active);
        GatewayRuntimeState {
            running,
            host,
            port,
            bridge_runtime,
            bridge_version,
            global_proxy_detected,
        }
    }

    pub fn cooldown_snapshot(&self) -> HashMap<String, i64> {
        let now = chrono::Utc::now().timestamp_millis();
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.cooldowns.retain(|_, until| *until > now);
        g.cooldowns.clone()
    }

    pub fn set_member_cooldown(&self, account_id: &str, cooldown_until_ms: i64) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.cooldowns
                .insert(account_id.to_string(), cooldown_until_ms);
        }
        // 号池快照里已带冷却态，冷却变化后必须让缓存失效
        self.invalidate_routing_snapshot();
    }

    /// 仅冷却「账号 × 模型」（如 WorkBuddy 某模型每日额度用尽、MiniMax 1008），
    /// 同账号下其它模型继续可用。
    pub fn set_member_model_cooldown(
        &self,
        account_id: &str,
        model_id: &str,
        cooldown_until_ms: i64,
    ) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.cooldowns.insert(
                scheduler::model_cooldown_key(account_id, model_id),
                cooldown_until_ms,
            );
        }
        self.invalidate_routing_snapshot();
    }

    pub fn clear_member_cooldown(&self, account_id: &str) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let prefix = format!("{account_id}::model::");
            g.cooldowns
                .retain(|k, _| k != account_id && !k.starts_with(&prefix));
        }
        self.invalidate_routing_snapshot();
    }

    /// 读取路由快照（号池 + Agent 绑定），TTL 内直接复用缓存。
    ///
    /// 缓存未命中时把存储层查询放进阻塞池：号池快照要抢 `QwitchDatabase` 的同步锁，
    /// 不能占住 tokio worker。存储层错误不会被吞成空快照，而是原样返回给调用方，
    /// 由网关回 500。
    pub async fn routing_snapshot_async(
        &self,
        db: &Arc<QwitchDatabase>,
        master_key: [u8; 32],
    ) -> Result<
        (
            Arc<Vec<AccountPool>>,
            Arc<Vec<crate::storage::pools::StoredAgentBinding>>,
        ),
        String,
    > {
        let now = chrono::Utc::now().timestamp_millis();
        {
            let g = self
                .routing_snapshot
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(cache) = g.as_ref() {
                if now.saturating_sub(cache.fetched_at_ms) < ROUTING_SNAPSHOT_TTL_MS {
                    return Ok((Arc::clone(&cache.pools), Arc::clone(&cache.bindings)));
                }
            }
        }
        // 单飞合并：仅允许一个任务穿透 SQLite 刷新快照，其余并发请求等待并复用新快照。
        let _refresh_guard = self.routing_snapshot_refresh_lock.lock().await;
        let gen_before = {
            let now_locked = chrono::Utc::now().timestamp_millis();
            let g = self
                .routing_snapshot
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(cache) = g.as_ref() {
                if now_locked.saturating_sub(cache.fetched_at_ms) < ROUTING_SNAPSHOT_TTL_MS {
                    return Ok((Arc::clone(&cache.pools), Arc::clone(&cache.bindings)));
                }
            }
            self.routing_snapshot_gen
                .load(std::sync::atomic::Ordering::SeqCst)
        };
        // 必须在拿到单飞锁并读取 gen_before 之后现取 cooldowns，避免等待锁期间
        // 发生的 429 冷却被等锁任务用旧快照覆盖并缓存整整一个 TTL。
        let cooldowns = self.cooldown_snapshot();
        let (pools, bindings) = db_call(db, move |db| {
            let pools = db.list_pools(&master_key, &cooldowns)?;
            let bindings = db.get_stored_agent_bindings()?;
            Ok::<_, crate::storage::StorageError>((pools, bindings))
        })
        .await?;
        let fetched_at_ms = chrono::Utc::now().timestamp_millis();
        let pools = Arc::new(pools);
        let bindings = Arc::new(bindings);
        let mut g = self
            .routing_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if self
            .routing_snapshot_gen
            .load(std::sync::atomic::Ordering::SeqCst)
            == gen_before
        {
            *g = Some(RoutingSnapshotCache {
                fetched_at_ms,
                pools: Arc::clone(&pools),
                bindings: Arc::clone(&bindings),
            });
        }
        Ok((pools, bindings))
    }

    /// 号池 / Agent 绑定发生变更后主动清空快照缓存。
    pub fn invalidate_routing_snapshot(&self) {
        let mut g = self
            .routing_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.routing_snapshot_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *g = None;
    }

    pub fn set_port(&self, port: u16) -> Result<(), String> {
        if port < 1024 {
            return Err("ERR_PORT_TOO_LOW".into());
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.port = port;
        Ok(())
    }

    pub fn toggle_proxy_simulation(&self) -> bool {
        let current = self.runtime_state().global_proxy_detected;
        let next = !current;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.sim_proxy_override = Some(next);
        next
    }

    pub fn cycle_bridge_runtime(&self) -> (String, String) {
        let curr = self.runtime_state().bridge_runtime;
        let next = match curr.as_str() {
            "bun_ready" => (
                "node_ready".into(),
                "ERR_INGRESS_RUNTIME_NODE_FALLBACK|v22".into(),
            ),
            "node_ready" => ("missing".into(), "ERR_INGRESS_RUNTIME_MISSING".into()),
            _ => ("bun_ready".into(), "Bun 1.2.15".into()),
        };
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.sim_bridge_override = Some(next.clone());
        next
    }

    /// 返回该号池下一个轮询序号（进程内单调递增，避免并发同序）。
    pub fn next_round_robin(&self, pool_id: &str) -> u64 {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let c = g.rr_counters.entry(pool_id.to_string()).or_insert(0);
        let v = *c;
        *c = c.wrapping_add(1);
        v
    }

    /// 运行期切换私有上游（Trae / Qoder）逐帧转换（急停回滚用）。
    pub fn set_priv_streaming(&self, enabled: bool) {
        set_priv_streaming(enabled);
    }

    pub fn set_responses_streaming(&self, enabled: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.responses_streaming = enabled;
    }

    pub fn responses_streaming(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .responses_streaming
    }

    pub fn refresh_lock_for(&self, account_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.refresh_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(account_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// 账号被删除后回收以其为键的运行时状态，避免 `refresh_locks` 无界增长。
    pub fn forget_account(&self, account_id: &str) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.cooldowns.remove(account_id);
            let model_prefix = format!("{account_id}::model::");
            g.cooldowns.retain(|k, _| !k.starts_with(&model_prefix));
            g.consecutive_failures.remove(account_id);
            g.passive_refresh_last_ms.remove(account_id);
            let removed_keys: Vec<(String, String)> = g
                .manual_overrides
                .iter()
                .filter(|(_, ov)| {
                    ov.pinned_account_id == account_id || ov.previous_account_id == account_id
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in removed_keys {
                g.manual_overrides.remove(&k);
                if let Some(handle) = g.manual_override_timers.remove(&k) {
                    handle.abort();
                }
            }
            g.active_alerts.retain(|a| a.account_id != account_id);
            g.session_affinity.retain(|_, v| v != account_id);
            let live_affinity_keys: std::collections::HashSet<String> =
                g.session_affinity.keys().cloned().collect();
            g.affinity_order.retain(|k| live_affinity_keys.contains(k));
            g.recent_agent_activity
                .retain(|_, act| act.account_id != account_id);
        }
        {
            // 锁条目本身持有 1 个强引用；若 >1 说明仍有 in-flight 任务（网关 401
            // 刷新 / 保活）持有或即将持有这把锁。此时保留条目：同 uid 重导入会经
            // `or_insert_with` 复用同一实例，与旧持有者保持互斥；否则立即移除的
            // 新锁会让两者并发双消费轮换型 refreshToken（invalid_grant 误标 Expired）。
            // 代价只是「删除时恰好有刷新在途且之后不再重导入」这一极小概率下的
            // 单条目滞留，量级有界。
            let mut map = self.refresh_locks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(lock) = map.get(account_id) {
                if Arc::strong_count(lock) == 1 {
                    map.remove(account_id);
                }
            }
        }
        crate::gateway::doubao::forget_account(account_id);
        crate::gateway::trae_agent_v3::forget_account(account_id);
        self.invalidate_routing_snapshot();
        self.notify_cockpit_changed();
    }

    pub fn manual_override_for(&self, pool_id: &str, model_id: &str) -> Option<String> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ov) = g
            .manual_overrides
            .get(&(pool_id.to_string(), model_id.to_string()))
        {
            return Some(ov.pinned_account_id.clone());
        }
        g.manual_overrides
            .values()
            .filter(|ov| {
                ov.pool_id == pool_id
                    && crate::gateway::scheduler::model_ids_equivalent(&ov.model_id, model_id)
            })
            .max_by_key(|ov| ov.pinned_at_ms)
            .map(|ov| ov.pinned_account_id.clone())
    }

    fn purge_affinity_for_pool_model_locked(g: &mut GatewayInner, pool_id: &str, model_id: &str) {
        let matches = |k: &str| {
            let mut parts = k.splitn(3, "::");
            matches!(
                (parts.next(), parts.next()),
                (Some(pid), Some(mid))
                    if pid == pool_id
                        && crate::gateway::scheduler::model_ids_equivalent(mid, model_id)
            )
        };
        g.session_affinity.retain(|k, _| !matches(k));
        g.affinity_order.retain(|k| !matches(k));
    }

    /// 设置运行期手动切号 Override，同步清理该 `(pool_id, model_id)` 的粘性亲和，
    /// 并为处于冷却态或带 `previous_reset_at` 的原账号挂载零轮询的一次性恢复提示定时器。
    #[allow(clippy::too_many_arguments)]
    pub fn set_manual_override(
        self: &Arc<Self>,
        pool_id: String,
        model_id: String,
        pinned_account_id: String,
        previous_account_id: String,
        previous_reset_at_at_switch: Option<String>,
        previous_bucket_key: Option<String>,
        previous_remaining_percent: Option<u8>,
    ) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let ov_key = (pool_id.clone(), model_id.clone());
        let cooldown_until_ms = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev_handle) = g.manual_override_timers.remove(&ov_key) {
                prev_handle.abort();
            }
            Self::purge_affinity_for_pool_model_locked(&mut g, &pool_id, &model_id);
            let cool = crate::gateway::scheduler::effective_member_cooldown(
                &g.cooldowns,
                &previous_account_id,
                &model_id,
                None,
            )
            .filter(|u| *u > now_ms);
            g.manual_overrides.insert(
                ov_key.clone(),
                cockpit::ManualRouteOverride {
                    pool_id: pool_id.clone(),
                    model_id: model_id.clone(),
                    pinned_account_id,
                    previous_account_id: previous_account_id.clone(),
                    pinned_at_ms: now_ms,
                    previous_reset_at_at_switch: previous_reset_at_at_switch.clone(),
                    previous_bucket_key,
                    previous_remaining_percent,
                    previous_recovered: false,
                    recovery_reason: None,
                },
            );
            cool
        };
        self.notify_cockpit_changed();

        // 零轮询一次性恢复提醒定时器：仅在冷却结束或配额窗口 reset_at 时点触发。
        let spawned = if let Some(until_ms) = cooldown_until_ms {
            let rt = Arc::clone(self);
            let pid = pool_id;
            let mid = model_id;
            let prev_id = previous_account_id;
            let wait_ms = (until_ms - now_ms).max(0) as u64 + 500;
            Some(tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                rt.mark_override_recovered(&pid, &mid, &prev_id, now_ms, "cooldown_ended")
                    .await;
            }))
        } else if let Some(reset_str) = previous_reset_at_at_switch {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(reset_str.trim()) {
                let target_ms = dt.timestamp_millis() + 30_000;
                if target_ms > now_ms {
                    let wait_ms = ((target_ms - now_ms) as u64).min(7 * 24 * 3600 * 1000);
                    let rt = Arc::clone(self);
                    let pid = pool_id;
                    let mid = model_id;
                    let prev_id = previous_account_id;
                    Some(tokio::spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                        rt.mark_override_recovered(&pid, &mid, &prev_id, now_ms, "window_elapsed")
                            .await;
                    }))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(join) = spawned {
            let abort_handle = join.abort_handle();
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.manual_overrides
                .get(&ov_key)
                .is_some_and(|ov| ov.pinned_at_ms == now_ms)
            {
                g.manual_override_timers.insert(ov_key, abort_handle);
            } else {
                abort_handle.abort();
            }
        }
    }

    async fn previous_account_is_active(&self, account_id: &str) -> bool {
        let Some(sink) = self.cockpit_sink.get().cloned() else {
            return false;
        };
        let Some(db) = sink.db() else {
            return false;
        };
        let account_id = account_id.to_string();
        db_call(&db, move |db| {
            db.list_accounts(None)
                .map_err(|e| e.to_string())
                .map(|accounts| {
                    accounts
                        .into_iter()
                        .find(|a| a.id == account_id)
                        .is_some_and(|acc| acc.status == crate::domain::AccountStatus::Active)
                })
        })
        .await
        .unwrap_or(false)
    }

    async fn mark_override_recovered(
        self: &Arc<Self>,
        pool_id: &str,
        model_id: &str,
        previous_account_id: &str,
        pinned_at_ms: i64,
        reason: &str,
    ) {
        // 冷却被后续 429 延长时，cooldown_ended 的恢复提示需要顺延。
        // 原本用 `tokio::spawn` 递归重入本函数，改成循环顺延：async fn 自递归会
        // 让返回的 future 类型无法闭合（`Send` 证明陷入循环）而编译失败，
        // 且本函数本身已在独立任务里运行，直接 sleep 不会阻塞调用方。
        loop {
            let now_ms = chrono::Utc::now().timestamp_millis();
            // 冷却结束定时器到点（或配额窗口到点）时必须确认原账号仍为 active；
            // 冷却被后续 429 延长时，cooldown_ended 定时器顺延而不提前宣告恢复。
            if !self.previous_account_is_active(previous_account_id).await {
                return;
            }
            let extended_cooldown_until = {
                let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let key = (pool_id.to_string(), model_id.to_string());
                let Some(ov) = g.manual_overrides.get(&key) else {
                    return;
                };
                if ov.previous_account_id != previous_account_id
                    || ov.pinned_at_ms != pinned_at_ms
                    || ov.previous_recovered
                {
                    return;
                }
                crate::gateway::scheduler::effective_member_cooldown(
                    &g.cooldowns,
                    previous_account_id,
                    model_id,
                    None,
                )
                .filter(|until| *until > now_ms)
            };
            if let Some(until_ms) = extended_cooldown_until {
                if reason == "cooldown_ended" {
                    let wait_ms = (until_ms - now_ms).max(0) as u64 + 500;
                    tokio::time::sleep(std::time::Duration::from_millis(wait_ms)).await;
                    continue;
                }
                return;
            }
            let should_notify = {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let key = (pool_id.to_string(), model_id.to_string());
                let Some(ov) = g.manual_overrides.get_mut(&key) else {
                    return;
                };
                if ov.previous_account_id != previous_account_id
                    || ov.pinned_at_ms != pinned_at_ms
                    || ov.previous_recovered
                {
                    return;
                }
                ov.previous_recovered = true;
                ov.recovery_reason = Some(reason.to_string());
                true
            };
            if should_notify {
                self.emit_recovery_alert(
                    pool_id,
                    model_id,
                    previous_account_id,
                    pinned_at_ms,
                    reason,
                )
                .await;
                self.notify_cockpit_changed();
            }
            return;
        }
    }

    /// 清除运行期手动切号 Override 并同步清理对应 `(pool_id, model_id)` 的粘性亲和，
    /// 避免老会话继续被粘到备用账号。无需调用 `invalidate_routing_snapshot()`。
    pub fn clear_manual_override(&self, pool_id: &str, model_id: &str) -> bool {
        let removed = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let key = (pool_id.to_string(), model_id.to_string());
            let had = g.manual_overrides.remove(&key).is_some();
            if let Some(handle) = g.manual_override_timers.remove(&key) {
                handle.abort();
            }
            Self::purge_affinity_for_pool_model_locked(&mut g, pool_id, model_id);
            g.active_alerts.retain(|a| {
                !(a.kind == "recovery"
                    && a.pool_id.as_deref() == Some(pool_id)
                    && a.model_id.as_deref() == Some(model_id))
            });
            had
        };
        self.notify_cockpit_changed();
        removed
    }

    pub fn pause_agent(&self, agent_id: &str) -> usize {
        let aborted = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.paused_agents.insert(agent_id.to_string());
            let mut count = 0usize;
            for entry in g.in_flight.values() {
                if entry.summary.agent_id == agent_id {
                    let _ = entry.cancel_tx.send(true);
                    count += 1;
                }
            }
            count
        };
        self.notify_cockpit_changed();
        aborted
    }

    pub fn resume_agent(&self, agent_id: &str) -> bool {
        let removed = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.paused_agents.remove(agent_id)
        };
        self.notify_cockpit_changed();
        removed
    }

    pub fn is_agent_paused(&self, agent_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .paused_agents
            .contains(agent_id)
    }

    pub fn register_in_flight(
        self: &Arc<Self>,
        summary: cockpit::InFlightRequestSummary,
    ) -> (InFlightGuard, tokio::sync::watch::Receiver<bool>) {
        let request_id = summary.request_id.clone();
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        {
            let now_ms = chrono::Utc::now().timestamp_millis();
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if g.paused_agents.contains(&summary.agent_id) {
                let _ = cancel_tx.send(true);
            }
            if !summary.pool_id.is_empty() {
                let (last_output_tps, last_ttft_ms, last_speed_ms) = g
                    .recent_agent_activity
                    .get(&summary.agent_id)
                    .map(|prev| (prev.last_output_tps, prev.last_ttft_ms, prev.last_speed_ms))
                    .unwrap_or((None, None, None));
                g.recent_agent_activity.insert(
                    summary.agent_id.clone(),
                    cockpit::AgentActivityRecord {
                        pool_id: summary.pool_id.clone(),
                        model_id: summary.model.clone(),
                        account_id: summary.account_id.clone(),
                        account_label: summary.account_label.clone(),
                        tool_id: summary.tool_id.clone(),
                        last_active_ms: now_ms,
                        last_output_tps,
                        last_ttft_ms,
                        last_speed_ms,
                    },
                );
            }
            g.in_flight
                .insert(request_id.clone(), InFlightEntry { summary, cancel_tx });
        }
        self.notify_cockpit_changed();
        (
            InFlightGuard {
                runtime: Arc::clone(self),
                request_id,
            },
            cancel_rx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_upstream_success(
        &self,
        agent_id: &str,
        account_id: &str,
        account_label: &str,
        tool_id: &str,
        pool_id: &str,
        model_id: &str,
        output_tokens: u64,
        gen_duration_ms: u64,
        ttft_ms: u64,
    ) {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let measured_tps = cockpit::compute_output_tps(output_tokens, gen_duration_ms);
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.consecutive_failures.remove(account_id);
            g.recent_pool_traffic.insert(pool_id.to_string(), now_ms);
            g.recent_model_by_pool
                .insert(pool_id.to_string(), model_id.to_string());
            if !agent_id.trim().is_empty() {
                let (last_output_tps, last_ttft_ms, last_speed_ms) = if let Some(tps) = measured_tps
                {
                    (Some(tps), (ttft_ms > 0).then_some(ttft_ms), Some(now_ms))
                } else {
                    g.recent_agent_activity
                        .get(agent_id)
                        .map(|prev| (prev.last_output_tps, prev.last_ttft_ms, prev.last_speed_ms))
                        .unwrap_or((None, None, None))
                };
                g.recent_agent_activity.insert(
                    agent_id.to_string(),
                    cockpit::AgentActivityRecord {
                        pool_id: pool_id.to_string(),
                        model_id: model_id.to_string(),
                        account_id: account_id.to_string(),
                        account_label: account_label.to_string(),
                        tool_id: tool_id.to_string(),
                        last_active_ms: now_ms,
                        last_output_tps,
                        last_ttft_ms,
                        last_speed_ms,
                    },
                );
            }
        }
        self.notify_cockpit_changed();
    }

    pub fn record_upstream_failure(
        self: &Arc<Self>,
        account_id: &str,
        status_code: Option<u16>,
        reason: &str,
    ) {
        if !cockpit::is_countable_upstream_failure(status_code, reason) {
            return;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let hit_threshold = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let prev =
                cockpit::effective_failure_count(&g.consecutive_failures, account_id, now_ms);
            let next = prev.saturating_add(1);
            g.consecutive_failures.insert(
                account_id.to_string(),
                (next, now_ms, reason.chars().take(120).collect()),
            );
            next >= cockpit::CONSECUTIVE_FAILURE_ERROR_THRESHOLD
        };
        if hit_threshold {
            self.evaluate_cockpit_alerts_async();
        }
        self.notify_cockpit_changed();
    }

    pub fn dismiss_cockpit_alert(&self, alert_id: &str) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.active_alerts.retain(|a| a.id != alert_id);
        }
        self.notify_cockpit_changed();
    }

    pub fn set_selected_cockpit_context(&self, pool_id: Option<String>, agent_id: Option<String>) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.selected_pool_id = pool_id.filter(|s| !s.trim().is_empty());
            g.selected_agent_id = agent_id.filter(|s| !s.trim().is_empty());
        }
        self.notify_cockpit_changed();
    }

    pub fn set_selected_cockpit_pool(&self, pool_id: Option<String>) {
        self.set_selected_cockpit_context(pool_id, None);
    }

    /// 方案内某工具的账号顺位或启停调整后，清理关联的会话亲和与运行期手动切号锁定，
    /// 确保新设定的主号与顺位立即在驾驶舱和下一次真实请求中生效。
    pub fn clear_runtime_stickiness_for_pool_tool(
        &self,
        pool_id: &str,
        tool_id: &str,
        account_ids: &[String],
    ) {
        let acc_set: std::collections::HashSet<&str> =
            account_ids.iter().map(String::as_str).collect();
        let pool_prefix = format!("{pool_id}::");
        let tool_model_prefix = format!("{tool_id}/");
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let stale_keys: std::collections::HashSet<String> = g
            .session_affinity
            .iter()
            .filter_map(|(k, sticky_acc)| {
                if !k.starts_with(&pool_prefix) {
                    return None;
                }
                let model_seg = k.split("::").nth(1).unwrap_or("");
                if acc_set.contains(sticky_acc.as_str())
                    || model_seg.starts_with(&tool_model_prefix)
                {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect();
        if !stale_keys.is_empty() {
            g.session_affinity.retain(|k, _| !stale_keys.contains(k));
            g.affinity_order.retain(|k| !stale_keys.contains(k));
        }
        g.manual_overrides.retain(|_, ov| {
            if ov.pool_id != pool_id {
                return true;
            }
            let same_tool_model =
                crate::domain::split_scoped_model_id(&ov.model_id).0 == Some(tool_id);
            !(acc_set.contains(ov.pinned_account_id.as_str()) || same_tool_model)
        });
    }

    /// 配置/绑定变更后清理失效的驾驶舱运行态记忆（不抹除未受影响 Agent 的速度与活跃记录）。
    pub async fn prune_cockpit_runtime_after_config_change(&self) {
        if let Some(sink) = self.cockpit_sink.get().cloned() {
            if let (Some(db), Some(master_key)) = (sink.db(), sink.master_key()) {
                let cooldowns = self.cooldown_snapshot();
                let pools = db_call(&db, move |db| {
                    db.list_pools(&master_key, &cooldowns)
                        .map_err(|e| e.to_string())
                })
                .await;
                let bindings = db_call(&db, |db| {
                    db.get_stored_agent_bindings().map_err(|e| e.to_string())
                })
                .await;
                if let (Ok(pools), Ok(bindings)) = (pools, bindings) {
                    let enabled_pools: HashMap<&str, &AccountPool> = pools
                        .iter()
                        .filter(|p| p.enabled)
                        .map(|p| (p.id.as_str(), p))
                        .collect();
                    let bound_pool_ids: std::collections::HashSet<&str> = bindings
                        .iter()
                        .flat_map(|b| b.mounted_pool_ids.iter().map(|s| s.as_str()))
                        .collect();
                    let bindings_by_agent: HashMap<
                        &str,
                        &crate::storage::pools::StoredAgentBinding,
                    > = bindings.iter().map(|b| (b.agent_id.as_str(), b)).collect();
                    let model_active = |pool: &AccountPool, model_id: &str| {
                        !model_id.trim().is_empty()
                            && crate::gateway::scheduler::find_model_policy(pool, model_id)
                                .is_none_or(|p| p.enabled)
                    };

                    let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    g.recent_agent_activity.retain(|aid, act| {
                        let Some(b) = bindings_by_agent.get(aid.as_str()) else {
                            return false;
                        };
                        if !b.mounted_pool_ids.iter().any(|pid| pid == &act.pool_id) {
                            return false;
                        }
                        enabled_pools
                            .get(act.pool_id.as_str())
                            .is_some_and(|pool| model_active(pool, &act.model_id))
                    });
                    g.recent_model_by_pool.retain(|pid, mid| {
                        enabled_pools
                            .get(pid.as_str())
                            .is_some_and(|pool| model_active(pool, mid))
                    });
                    g.recent_pool_traffic.retain(|pid, _| {
                        enabled_pools.contains_key(pid.as_str())
                            && bound_pool_ids.contains(pid.as_str())
                    });
                    if let Some(sel) = g.selected_pool_id.as_deref() {
                        let pool_valid =
                            enabled_pools.contains_key(sel) && bound_pool_ids.contains(sel);
                        let agent_valid = g
                            .selected_agent_id
                            .as_deref()
                            .and_then(|aid| bindings_by_agent.get(aid).copied())
                            .is_none_or(|b| {
                                b.mounted_pool_ids.is_empty()
                                    || b.mounted_pool_ids.iter().any(|pid| pid == sel)
                            });
                        if !pool_valid || !agent_valid {
                            g.selected_pool_id = None;
                        }
                    }
                }
            }
        }
        self.invalidate_routing_snapshot();
    }

    pub fn build_cockpit_snapshot(&self) -> Result<cockpit::CockpitSnapshot, String> {
        let Some(sink) = self.cockpit_sink.get() else {
            return Ok(cockpit::CockpitSnapshot {
                health_level: cockpit::CockpitHealthLevel::Idle,
                gateway_running: self.is_running(),
                gateway_port: self.port(),
                connected_agents: Vec::new(),
                selected_pool_id: None,
                selected_agent_id: None,
                available_plans: Vec::new(),
                bottleneck: None,
                active_overrides: Vec::new(),
                in_flight_requests: Vec::new(),
                paused_agents: Vec::new(),
                mini_accounts: Vec::new(),
                active_alerts: Vec::new(),
                generated_at_ms: chrono::Utc::now().timestamp_millis(),
            });
        };
        let (Some(db), Some(master_key)) = (sink.db(), sink.master_key()) else {
            return Err("ERR_APP_STATE_NOT_READY".into());
        };
        let cooldowns = self.cooldown_snapshot();
        let pools = db
            .list_pools(&master_key, &cooldowns)
            .map_err(|e| e.to_string())?;
        let bindings = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;
        let accounts = db.list_accounts(None).map_err(|e| e.to_string())?;
        let settings = crate::commands::load_app_settings(&db);
        let now_ms = chrono::Utc::now().timestamp_millis();

        let (
            gateway_running,
            gateway_port,
            manual_overrides,
            in_flight,
            paused_agents,
            consecutive_failures,
            recent_pool_traffic,
            recent_model_by_pool,
            recent_agent_activity,
            session_affinity,
            active_alerts,
            selected_pool_id,
            selected_agent_id,
        ) = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (
                g.running,
                g.port,
                g.manual_overrides.clone(),
                g.in_flight
                    .values()
                    .map(|e| e.summary.clone())
                    .collect::<Vec<_>>(),
                g.paused_agents.clone(),
                g.consecutive_failures.clone(),
                g.recent_pool_traffic.clone(),
                g.recent_model_by_pool.clone(),
                g.recent_agent_activity.clone(),
                g.session_affinity.clone(),
                g.active_alerts.clone(),
                g.selected_pool_id.clone(),
                g.selected_agent_id.clone(),
            )
        };
        let needs_speed_fallback = bindings.iter().any(|b| {
            let id = b.agent_id.as_str();
            !recent_agent_activity.get(id).is_some_and(|a| {
                a.last_output_tps.is_some()
                    && a.last_speed_ms.is_some_and(|ts| {
                        now_ms.saturating_sub(ts) <= cockpit::AGENT_SPEED_STALE_MS
                    })
            })
        });
        let fallback_agent_speeds = if needs_speed_fallback {
            let cutoff_dt =
                chrono::DateTime::from_timestamp_millis(now_ms - cockpit::AGENT_SPEED_STALE_MS)
                    .unwrap_or_else(chrono::Utc::now);
            db.latest_agent_speeds(&cutoff_dt.to_rfc3339())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };
        let running_agents: std::collections::HashSet<String> = if bindings.is_empty() {
            std::collections::HashSet::new()
        } else {
            const RUNNING_AGENTS_TTL_MS: i64 = 3_000;
            let cached = {
                let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.running_agents_cache.as_ref().and_then(|(ts, set)| {
                    (now_ms.saturating_sub(*ts) <= RUNNING_AGENTS_TTL_MS).then(|| set.clone())
                })
            };
            if let Some(set) = cached {
                set
            } else {
                let mut set = std::collections::HashSet::new();
                if let Some(proc_snap) = crate::agent_wiring::take_process_snapshot() {
                    for b in &bindings {
                        if crate::agent_wiring::ingress_running_in_snapshot(&b.agent_id, &proc_snap)
                        {
                            set.insert(b.agent_id.as_str().to_string());
                        }
                    }
                }
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                g.running_agents_cache = Some((now_ms, set.clone()));
                set
            }
        };
        let desktop_active_tools = cockpit::active_desktop_client_tool_ids(&pools);
        let running_client_tools = if desktop_active_tools.is_empty() {
            std::collections::HashSet::new()
        } else {
            self.running_clients_for_tools_sync(desktop_active_tools)
        };
        let rt_view = cockpit::CockpitRuntimeView {
            gateway_running,
            gateway_port,
            cooldowns: &cooldowns,
            manual_overrides: &manual_overrides,
            in_flight: &in_flight,
            paused_agents: &paused_agents,
            consecutive_failures: &consecutive_failures,
            recent_pool_traffic: &recent_pool_traffic,
            recent_model_by_pool: &recent_model_by_pool,
            recent_agent_activity: &recent_agent_activity,
            session_affinity: Some(&session_affinity),
            active_alerts: &active_alerts,
            selected_pool_id: selected_pool_id.as_deref(),
            selected_agent_id: selected_agent_id.as_deref(),
            running_clients: Some(&running_client_tools),
            running_agents: Some(&running_agents),
            fallback_agent_speeds: Some(&fallback_agent_speeds),
        };
        Ok(cockpit::compute_cockpit_snapshot(
            &pools, &bindings, &accounts, &settings, &rt_view, now_ms,
        ))
    }

    /// 通知宿主层按 200ms 防抖重新计算并广播最新 `cockpit://snapshot`（仅在有可见消费者时）。
    pub fn notify_cockpit_changed(&self) {
        let Some(sink) = self.cockpit_sink.get() else {
            return;
        };
        if !sink.has_visible_consumer() {
            return;
        }
        sink.schedule_snapshot_emit();
    }

    fn push_alert_and_notify(&self, alert: cockpit::CockpitAlertDto, title: &str, body: &str) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.active_alerts.retain(|a| a.dedup_key != alert.dedup_key);
            g.active_alerts.insert(0, alert.clone());
            g.active_alerts.truncate(cockpit::MAX_ACTIVE_ALERTS);
        }
        if let Some(sink) = self.cockpit_sink.get() {
            sink.emit_alert(&alert);
            sink.send_os_notification(title, body);
        }
    }

    /// 恢复提醒的异步入口：在 Tokio 任务里把存储读取放进阻塞池，避免占住 worker。
    async fn emit_recovery_alert(
        &self,
        pool_id: &str,
        model_id: &str,
        previous_account_id: &str,
        pinned_at_ms: i64,
        reason: &str,
    ) {
        let Some(sink) = self.cockpit_sink.get().cloned() else {
            return;
        };
        let Some(db) = sink.db() else {
            return;
        };
        let Ok(settings) = db_call(&db, |db| {
            Ok::<_, String>(crate::commands::load_app_settings(db))
        })
        .await
        else {
            return;
        };
        if !settings.quota_alert_enabled || !settings.quota_recovery_alert_enabled {
            return;
        }
        let dedup_key =
            cockpit::recovery_dedup_key(pool_id, model_id, previous_account_id, pinned_at_ms);
        let Ok(recorded) = db_call(&db, {
            let dedup_key = dedup_key.clone();
            move |db| {
                db.record_quota_alert_dedup(&dedup_key, "recovery")
                    .map_err(|e| e.to_string())
            }
        })
        .await
        else {
            return;
        };
        if !recorded {
            return;
        }
        let Ok(accounts) =
            db_call(&db, |db| db.list_accounts(None).map_err(|e| e.to_string())).await
        else {
            return;
        };
        self.push_recovery_alert(
            &settings,
            &accounts,
            pool_id,
            model_id,
            previous_account_id,
            reason,
            dedup_key,
        );
    }

    /// 阻塞池上下文（`evaluate_cockpit_alerts_blocking`）里的同步版本。
    fn emit_recovery_alert_blocking(
        &self,
        pool_id: &str,
        model_id: &str,
        previous_account_id: &str,
        pinned_at_ms: i64,
        reason: &str,
    ) {
        let Some(sink) = self.cockpit_sink.get().cloned() else {
            return;
        };
        let Some(db) = sink.db() else {
            return;
        };
        let settings = crate::commands::load_app_settings(&db);
        if !settings.quota_alert_enabled || !settings.quota_recovery_alert_enabled {
            return;
        }
        let dedup_key =
            cockpit::recovery_dedup_key(pool_id, model_id, previous_account_id, pinned_at_ms);
        if !db
            .record_quota_alert_dedup(&dedup_key, "recovery")
            .unwrap_or(false)
        {
            return;
        }
        let accounts = db.list_accounts(None).unwrap_or_default();
        self.push_recovery_alert(
            &settings,
            &accounts,
            pool_id,
            model_id,
            previous_account_id,
            reason,
            dedup_key,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_recovery_alert(
        &self,
        settings: &crate::domain::AppSettingsDto,
        accounts: &[crate::domain::AccountSummary],
        pool_id: &str,
        model_id: &str,
        previous_account_id: &str,
        reason: &str,
        dedup_key: String,
    ) {
        let prev_acc = accounts.iter().find(|a| a.id == previous_account_id);
        let prev_label = prev_acc
            .map(|a| a.label.clone())
            .unwrap_or_else(|| previous_account_id.to_string());
        let tool_id = prev_acc.map(|a| a.tool_id.clone()).unwrap_or_default();
        let now_ms = chrono::Utc::now().timestamp_millis();
        let alert = cockpit::CockpitAlertDto {
            id: format!("ck-{}", &Uuid::new_v4().simple().to_string()[..8]),
            kind: "recovery".to_string(),
            dedup_key,
            pool_id: Some(pool_id.to_string()),
            pool_name: None,
            model_id: Some(model_id.to_string()),
            account_id: previous_account_id.to_string(),
            tool_id,
            account_label: prev_label.clone(),
            bucket_label: None,
            remaining_percent: None,
            quota_text: String::new(),
            reset_at: None,
            fetched_at: None,
            recommended_account_id: None,
            recommended_account_label: None,
            previous_account_id: Some(previous_account_id.to_string()),
            previous_account_label: Some(prev_label.clone()),
            recovery_reason: Some(reason.to_string()),
            created_at_ms: now_ms,
        };
        let locale = crate::i18n::resolve_locale(&settings.locale);
        let (title, body) =
            crate::i18n::cockpit_recovery_notification(locale, &prev_label, model_id, reason);
        self.push_alert_and_notify(alert, &title, &body);
    }

    /// 评估当前瓶颈/恢复/连续故障告警（在手动查额、429、连续失败>=3 或被动查额后调用）。
    /// 在 Tokio 运行时内自动将阻塞 SQLite 查询移至 `spawn_blocking`，避免卡住异步 worker。
    pub fn evaluate_cockpit_alerts_async(self: &Arc<Self>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let rt = Arc::clone(self);
            handle.spawn_blocking(move || {
                rt.evaluate_cockpit_alerts_blocking();
            });
        } else {
            self.evaluate_cockpit_alerts_blocking();
        }
    }

    fn evaluate_cockpit_alerts_blocking(&self) {
        let Some(sink) = self.cockpit_sink.get().cloned() else {
            return;
        };
        let Some(db) = sink.db() else {
            return;
        };
        // 在调用前先检查并标记已恢复的 Override（配额重置分支）。
        let mut recovered_events: Vec<(String, String, String, i64, String)> = Vec::new();
        let accounts_pre = db.list_accounts(None).unwrap_or_default();
        let settings_pre = crate::commands::load_app_settings(&db);
        let threshold_pre = settings_pre.quota_alert_threshold_percent.clamp(5, 50);
        if settings_pre.quota_alert_enabled && settings_pre.quota_recovery_alert_enabled {
            {
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                for ov in g.manual_overrides.values_mut() {
                    if ov.previous_recovered {
                        continue;
                    }
                    if let Some(acc) = accounts_pre.iter().find(|a| a.id == ov.previous_account_id)
                    {
                        if acc.status == crate::domain::AccountStatus::Active
                            && cockpit::has_quota_recovered(
                                ov,
                                acc.latest_quota.as_ref(),
                                threshold_pre,
                            )
                        {
                            ov.previous_recovered = true;
                            ov.recovery_reason = Some("quota_reset".to_string());
                            recovered_events.push((
                                ov.pool_id.clone(),
                                ov.model_id.clone(),
                                ov.previous_account_id.clone(),
                                ov.pinned_at_ms,
                                "quota_reset".to_string(),
                            ));
                        }
                    }
                }
            }
            for (pid, mid, prev_id, pinned_ms, reason) in recovered_events {
                self.emit_recovery_alert_blocking(&pid, &mid, &prev_id, pinned_ms, &reason);
            }
        }

        if !settings_pre.quota_alert_enabled {
            self.notify_cockpit_changed();
            return;
        }
        let Ok(snap) = self.build_cockpit_snapshot() else {
            return;
        };
        let Some(bn) = snap.bottleneck.clone() else {
            return;
        };
        let now_ms = chrono::Utc::now().timestamp_millis();
        let locale = crate::i18n::resolve_locale(&settings_pre.locale);
        let maybe_alert = match snap.health_level {
            cockpit::CockpitHealthLevel::Error => {
                let dk = cockpit::upstream_error_dedup_key(&bn.account_id, now_ms);
                let alt = bn.same_model_alternatives.first();
                Some((
                    dk,
                    "upstream_error",
                    crate::i18n::cockpit_error_notification(
                        locale,
                        &bn.account_label,
                        bn.consecutive_failures,
                        alt.map(|a| a.label.as_str()),
                    ),
                    alt.map(|a| (a.account_id.clone(), a.label.clone())),
                ))
            }
            cockpit::CockpitHealthLevel::Warn | cockpit::CockpitHealthLevel::Critical => {
                if !cockpit::bottleneck_needs_low_quota_alert(
                    snap.health_level,
                    &bn,
                    threshold_pre,
                    now_ms,
                ) {
                    None
                } else {
                    let dk = cockpit::low_quota_dedup_key(
                        &bn.account_id,
                        bn.bucket_key.as_deref(),
                        bn.reset_at.as_deref(),
                        now_ms,
                    );
                    let alt = bn.same_model_alternatives.first();
                    Some((
                        dk,
                        "low_quota",
                        crate::i18n::cockpit_low_quota_notification(
                            locale,
                            &bn.account_label,
                            &bn.quota_text,
                            bn.bucket_label.as_deref(),
                            alt.map(|a| a.label.as_str()),
                        ),
                        alt.map(|a| (a.account_id.clone(), a.label.clone())),
                    ))
                }
            }
            _ => None,
        };
        if let Some((dedup_key, kind, (title, body), rec)) = maybe_alert {
            let inserted = db
                .record_quota_alert_dedup(&dedup_key, kind)
                .unwrap_or(false);
            if inserted {
                let alert = cockpit::CockpitAlertDto {
                    id: format!("ck-{}", &Uuid::new_v4().simple().to_string()[..8]),
                    kind: kind.to_string(),
                    dedup_key,
                    pool_id: bn.pool_id.clone(),
                    pool_name: bn.pool_name.clone(),
                    model_id: bn.model_id.clone(),
                    account_id: bn.account_id.clone(),
                    tool_id: bn.tool_id.clone(),
                    account_label: bn.account_label.clone(),
                    bucket_label: bn.bucket_label.clone(),
                    remaining_percent: bn.remaining_percent,
                    quota_text: bn.quota_text.clone(),
                    reset_at: bn.reset_at.clone(),
                    fetched_at: bn.fetched_at.clone(),
                    recommended_account_id: rec.as_ref().map(|r| r.0.clone()),
                    recommended_account_label: rec.as_ref().map(|r| r.1.clone()),
                    previous_account_id: None,
                    previous_account_label: None,
                    recovery_reason: None,
                    created_at_ms: now_ms,
                };
                self.push_alert_and_notify(alert, &title, &body);
            }
        }
        self.notify_cockpit_changed();
    }

    /// 三级顺带刷新第 3 级：仅在用户开启了低额度提醒或胶囊时激活，
    /// 严格单账号、10 分钟冷却、走 `AntiRiskScheduler` 并发门禁与 `backup_rwlock.try_read()`。
    pub fn maybe_spawn_passive_quota_refresh(
        self: &Arc<Self>,
        account_id: String,
        tool_id: String,
    ) {
        let Some(sink) = self.cockpit_sink.get().cloned() else {
            return;
        };
        let (Some(db), Some(master_key), Some(scheduler), Some(backup_rwlock)) = (
            sink.db(),
            sink.master_key(),
            sink.scheduler(),
            sink.backup_rwlock(),
        ) else {
            return;
        };
        let now_ms = chrono::Utc::now().timestamp_millis();
        {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !g.passive_refresh_enabled {
                return;
            }
            if let Some(last) = g.passive_refresh_last_ms.get(&account_id).copied() {
                if now_ms.saturating_sub(last) < cockpit::PASSIVE_REFRESH_COOLDOWN_MS {
                    return;
                }
            }
        }
        let rt = Arc::clone(self);
        tokio::spawn(async move {
            let Ok(settings) = db_call(&db, |db| {
                Ok::<_, String>(crate::commands::load_app_settings(db))
            })
            .await
            else {
                return;
            };
            if !(settings.quota_alert_enabled || settings.capsule_enabled) {
                rt.set_passive_refresh_enabled(false);
                return;
            }
            let Ok(frozen) = db_call(&db, |db| {
                Ok::<_, String>(crate::commands::is_migration_frozen(db))
            })
            .await
            else {
                return;
            };
            if frozen {
                return;
            }
            // 严格遵守全局锁序：backup_gate/tool_lock -> backup_rwlock -> refresh_lock，
            // 且全部采用非阻塞 try_* 获取，避免与批量队列或备份导出/导入形成 AB-BA 死锁。
            let Some(_tool_guard) = scheduler.try_acquire_tool_guard(&tool_id) else {
                return;
            };
            let Ok(backup_guard) = backup_rwlock.try_read() else {
                return;
            };
            let Ok(accounts) =
                db_call(&db, |db| db.list_accounts(None).map_err(|e| e.to_string())).await
            else {
                return;
            };
            let Some(acc) = accounts.iter().find(|a| a.id == account_id) else {
                return;
            };
            if acc.status != crate::domain::AccountStatus::Active {
                return;
            }
            if let Some(q) = &acc.latest_quota {
                if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&q.fetched_at) {
                    if now_ms.saturating_sub(dt.timestamp_millis())
                        < cockpit::PASSIVE_REFRESH_COOLDOWN_MS
                    {
                        return;
                    }
                }
            }
            let Some(adapter) = crate::plugins::global_tool_adapter(&tool_id) else {
                return;
            };
            if !adapter.manifest().capabilities.supports_quota_query {
                return;
            }
            let _acct_lock = rt.refresh_lock_for(&account_id);
            let Ok(_single_flight) = _acct_lock.try_lock() else {
                return;
            };
            // 冷却时间戳只在全部前置条件通过并拿到单飞锁后登记，避免关闭提醒 /
            // 迁移冻结 / 备份占用等提前返回也白吃 10 分钟冷却窗。
            let now_check = chrono::Utc::now().timestamp_millis();
            {
                let mut g = rt.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(last) = g.passive_refresh_last_ms.get(&account_id).copied() {
                    if now_check.saturating_sub(last) < cockpit::PASSIVE_REFRESH_COOLDOWN_MS {
                        return;
                    }
                }
                g.passive_refresh_last_ms
                    .insert(account_id.clone(), now_check);
            }
            let Ok(cred) = db_call(&db, {
                let account_id = account_id.clone();
                move |db| {
                    db.get_account_credential(&master_key, &account_id)
                        .map(|(_, cred)| cred)
                        .map_err(|e| e.to_string())
                }
            })
            .await
            else {
                return;
            };
            let Ok(snap) = adapter.inspect_quota(&cred).await else {
                return;
            };
            db_best_effort(&db, "save_quota_snapshot", {
                let account_id = account_id.clone();
                move |db| db.save_quota_snapshot(&account_id, &snap)
            })
            .await;
            drop(backup_guard);
            rt.evaluate_cockpit_alerts_async();
        });
    }

    fn lookup_affinity_subset(
        &self,
        pool: &AccountPool,
        requested_model: &str,
        session_key: Option<&str>,
    ) -> HashMap<String, String> {
        if pool.affinity_mode == crate::domain::AffinityMode::Off {
            return HashMap::new();
        }
        let sk = session_key.unwrap_or("default");
        let k1 = format!("{}::{}::{}", pool.id, requested_model, sk);
        let fb = scheduler::find_model_policy(pool, requested_model)
            .and_then(|p| p.fallback_model_id.as_deref());
        let k2 = fb.map(|m| format!("{}::{}::{}", pool.id, m, sk));
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = HashMap::with_capacity(2);
        if let Some(v) = g.session_affinity.get(&k1) {
            out.insert(k1, v.clone());
        }
        if let Some(k2) = k2 {
            if let Some(v) = g.session_affinity.get(&k2) {
                out.insert(k2, v.clone());
            }
        }
        out
    }

    pub async fn start_server(
        self: &Arc<Self>,
        db: Arc<QwitchDatabase>,
        master_key: [u8; 32],
        _adapters: Arc<HashMap<String, Arc<dyn ToolAdapter>>>,
    ) -> Result<u16, String> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let gen_at_start = self.lifecycle_gen.load(std::sync::atomic::Ordering::SeqCst);
        let (host, port, already_running) = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (g.host.clone(), g.port, g.running)
        };
        if already_running {
            return Ok(port);
        }
        let _ = db_call(&db, |db| db.hydrate_live_model_registries()).await;

        // 同步版 `stop_server()` 只发关闭信号就返回，accept 循环此刻可能还没释放监听。
        // 若紧接着重新监听同一端口，就会撞上 EADDRINUSE（托盘快速「关→开」、改端口、
        // 清空 Agent 后立刻重启都会命中）。这里先把上一轮任务收干净再 bind。
        let stale_task = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.server_task.take()
        };
        if let Some(handle) = stale_task {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), handle).await;
        }

        let listener = TcpListener::bind(format!("{host}:{port}"))
            .await
            .map_err(|e| format!("ERR_GATEWAY_PORT_BIND_FAILED|{host}:{port}: {e}"))?;
        if self.lifecycle_gen.load(std::sync::atomic::Ordering::SeqCst) != gen_at_start {
            return Err("ERR_GATEWAY_STOPPED_DURING_START".into());
        }
        let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
        let (tx, mut rx) = oneshot::channel::<()>();

        const MAX_GATEWAY_CONCURRENT_CONNS: usize = 128;
        const MAX_GATEWAY_OVERFLOW_WAITERS: usize = 64;
        let conn_sem = Arc::new(tokio::sync::Semaphore::new(MAX_GATEWAY_CONCURRENT_CONNS));
        let overflow_sem = Arc::new(tokio::sync::Semaphore::new(MAX_GATEWAY_OVERFLOW_WAITERS));
        let runtime = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => {
                        break;
                    }
                    accepted = listener.accept() => {
                        let Ok((mut stream, _peer)) = accepted else {
                            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            continue;
                        };
                        let rt = Arc::clone(&runtime);
                        let db_c = Arc::clone(&db);
                        let ad_c = Arc::clone(&_adapters);
                        if let Ok(permit) = conn_sem.clone().try_acquire_owned() {
                            let sem = Arc::clone(&conn_sem);
                            tokio::spawn(async move {
                                let _ = handle_http_connection(
                                    stream,
                                    rt,
                                    db_c,
                                    master_key,
                                    ad_c,
                                    Some(permit),
                                    Some(sem),
                                )
                                .await;
                            });
                            continue;
                        }
                        // 并发满载时把排队与 503 回写放进独立任务，避免阻塞 accept 循环与停服信号。
                        let Ok(waiter_permit) = overflow_sem.clone().try_acquire_owned() else {
                            tokio::spawn(async move {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(1),
                                    write_http_response(
                                        &mut stream,
                                        "503 Service Unavailable",
                                        "application/json",
                                        br#"{"error":"Gateway connection limit reached"}"#,
                                        &[("Retry-After", "1")],
                                    ),
                                )
                                .await;
                            });
                            continue;
                        };
                        let conn_sem_c = Arc::clone(&conn_sem);
                        tokio::spawn(async move {
                            let _waiter = waiter_permit;
                            let permit = match tokio::time::timeout(
                                std::time::Duration::from_secs(2),
                                conn_sem_c.clone().acquire_owned(),
                            )
                            .await
                            {
                                Ok(Ok(permit)) => permit,
                                _ => {
                                    let _ = tokio::time::timeout(
                                        std::time::Duration::from_secs(1),
                                        write_http_response(
                                            &mut stream,
                                            "503 Service Unavailable",
                                            "application/json",
                                            br#"{"error":"Gateway connection limit reached"}"#,
                                            &[("Retry-After", "1")],
                                        ),
                                    )
                                    .await;
                                    return;
                                }
                            };
                            drop(_waiter);
                            let _ = handle_http_connection(
                                stream,
                                rt,
                                db_c,
                                master_key,
                                ad_c,
                                Some(permit),
                                Some(conn_sem_c),
                            )
                            .await;
                        });
                    }
                }
            }
        });

        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if self.lifecycle_gen.load(std::sync::atomic::Ordering::SeqCst) != gen_at_start {
                let _ = tx.send(());
                handle.abort();
                return Err("ERR_GATEWAY_STOPPED_DURING_START".into());
            }
            g.running = true;
            g.port = bound_port;
            g.shutdown_tx = Some(tx);
            g.server_task = Some(handle);
        }
        self.notify_cockpit_changed();

        Ok(bound_port)
    }

    pub fn stop_server(&self) {
        self.lifecycle_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.running = false;
            if let Some(tx) = g.shutdown_tx.take() {
                let _ = tx.send(());
            }
        }
        self.notify_cockpit_changed();
    }

    pub async fn stop_server_and_wait(&self) {
        let _lifecycle = self.lifecycle_lock.lock().await;
        // 与同步版 `stop_server` 保持同一语义：递增世代计数，令启动中的任务能感知到这次停止。
        self.lifecycle_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let handle = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.running = false;
            if let Some(tx) = g.shutdown_tx.take() {
                let _ = tx.send(());
            }
            g.server_task.take()
        };
        self.notify_cockpit_changed();
        if let Some(h) = handle {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(3), h).await;
        }
    }

    pub fn run_simulation(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        input: &RunPoolSimulationInput,
    ) -> Result<RunPoolSimulationResult, String> {
        let now = chrono::Utc::now().timestamp_millis();
        // 模拟只在本地副本上叠加冷却，不写入运行时真实冷却表，避免演练把生产账号打进冷却。
        let mut cooldowns = self.cooldown_snapshot();
        let pools = db
            .list_pools(master_key, &cooldowns)
            .map_err(|e| e.to_string())?;
        let pool = pools
            .iter()
            .find(|p| p.id == input.pool_id)
            .ok_or_else(|| format!("ERR_POOL_NOT_FOUND|{}", input.pool_id))?;

        let requested_model = if input.model_id.trim().is_empty() {
            pool.model_policies
                .iter()
                .find(|m| m.enabled)
                .map(|m| m.model_id.clone())
                .unwrap_or_else(|| "deepseek-v4-pro".into())
        } else {
            input.model_id.clone()
        };

        let affinity_session_key = scoped_affinity_session_key(
            Some(input.agent_id.as_str()),
            input.session_key.as_deref(),
        );
        let affinity_snap =
            self.lookup_affinity_subset(pool, &requested_model, Some(&affinity_session_key));
        let running_clients = self.running_clients_for_pool_sync(pool);

        let plan = select_candidates_for_request_with_context(
            pool,
            &requested_model,
            Some(&affinity_session_key),
            &cooldowns,
            &affinity_snap,
            now,
            None,
            Some(&running_clients),
        );

        let mut attempts = plan.skipped_attempts;
        let mut cooled_member_id = None;
        let mut final_member: Option<PoolMember> = None;
        let mut effective_model = plan.effective_model.clone();
        let mut status = RoutingTraceStatus::Success;

        if plan.candidates.is_empty() {
            status = RoutingTraceStatus::Failed;
            attempts.push(RoutingAttempt {
                account_label: pool.name.clone(),
                tool_id: "custom_api_key".into(),
                model: requested_model.clone(),
                tier: None,
                outcome: RoutingAttemptOutcome::Cooldown429,
                latency_ms: Some(12),
                detail: plan
                    .diagnostic_reason
                    .unwrap_or_else(|| "ERR_GATEWAY_NO_MEMBER".into()),
            });
        } else {
            match input.failure_mode {
                SimulationFailureMode::First429 => {
                    if plan.candidates.len() >= 2 {
                        let first = &plan.candidates[0];
                        let second = &plan.candidates[1];
                        cooled_member_id = Some(first.id.clone());
                        cooldowns.insert(
                            first.account_id.clone(),
                            now + (pool.cooldown_seconds as i64) * 1000,
                        );
                        final_member = Some(second.clone());
                        status = RoutingTraceStatus::FailoverSuccess;
                        attempts.push(RoutingAttempt {
                            account_label: first.label.clone(),
                            tool_id: first.tool_id.clone(),
                            model: effective_model.clone(),
                            tier: Some(first.tier),
                            outcome: RoutingAttemptOutcome::Cooldown429,
                            latency_ms: Some(185),
                            detail: format!(
                                "ERR_GATEWAY_FAILOVER_429|{} / {}s",
                                first.tier.as_str(),
                                pool.cooldown_seconds
                            ),
                        });
                        attempts.push(RoutingAttempt {
                            account_label: second.label.clone(),
                            tool_id: second.tool_id.clone(),
                            model: effective_model.clone(),
                            tier: Some(second.tier),
                            outcome: RoutingAttemptOutcome::Ok,
                            latency_ms: second.last_latency_ms,
                            detail: format!(
                                "ERR_GATEWAY_TAKEOVER_OK|{} / {}",
                                second.tier.as_str(),
                                effective_model
                            ),
                        });
                    } else {
                        let only = &plan.candidates[0];
                        cooled_member_id = Some(only.id.clone());
                        cooldowns.insert(
                            only.account_id.clone(),
                            now + (pool.cooldown_seconds as i64) * 1000,
                        );
                        let fallback_id =
                            crate::gateway::scheduler::find_model_policy(pool, &requested_model)
                                .and_then(|p| p.fallback_model_id.as_deref());
                        if !plan.used_explicit_fallback {
                            if let Some(fb) = fallback_id {
                                let fb_plan = select_candidates_for_request_with_context(
                                    pool,
                                    fb,
                                    Some(&affinity_session_key),
                                    &cooldowns,
                                    &affinity_snap,
                                    now,
                                    None,
                                    Some(&running_clients),
                                );
                                if let Some(fb_m) = fb_plan.candidates.first() {
                                    effective_model = fb.to_string();
                                    final_member = Some(fb_m.clone());
                                    status = RoutingTraceStatus::FailoverSuccess;
                                    attempts.push(RoutingAttempt {
                                        account_label: only.label.clone(),
                                        tool_id: only.tool_id.clone(),
                                        model: requested_model.clone(),
                                        tier: Some(only.tier),
                                        outcome: RoutingAttemptOutcome::Cooldown429,
                                        latency_ms: Some(180),
                                        detail: format!(
                                            "ERR_GATEWAY_EXPLICIT_FALLBACK_429|{requested_model} -> {effective_model}"
                                        ),
                                    });
                                    attempts.push(RoutingAttempt {
                                        account_label: fb_m.label.clone(),
                                        tool_id: fb_m.tool_id.clone(),
                                        model: effective_model.clone(),
                                        tier: Some(fb_m.tier),
                                        outcome: RoutingAttemptOutcome::Ok,
                                        latency_ms: fb_m.last_latency_ms,
                                        detail: format!(
                                            "ERR_GATEWAY_EXPLICIT_FALLBACK_OK|{effective_model}"
                                        ),
                                    });
                                }
                            }
                        }
                        if final_member.is_none() {
                            status = RoutingTraceStatus::Failed;
                            attempts.push(RoutingAttempt {
                                account_label: only.label.clone(),
                                tool_id: only.tool_id.clone(),
                                model: requested_model.clone(),
                                tier: Some(only.tier),
                                outcome: RoutingAttemptOutcome::Cooldown429,
                                latency_ms: Some(180),
                                detail: format!("ERR_GATEWAY_STRICT_MODEL_429|{requested_model}"),
                            });
                        }
                    }
                }
                SimulationFailureMode::Refresh401 => {
                    let first = &plan.candidates[0];
                    final_member = Some(first.clone());
                    status = RoutingTraceStatus::FailoverSuccess;
                    attempts.push(RoutingAttempt {
                        account_label: first.label.clone(),
                        tool_id: first.tool_id.clone(),
                        model: effective_model.clone(),
                        tier: Some(first.tier),
                        outcome: RoutingAttemptOutcome::Refreshed401,
                        latency_ms: Some(190),
                        detail: "ERR_GATEWAY_REFRESH_401".into(),
                    });
                    attempts.push(RoutingAttempt {
                        account_label: first.label.clone(),
                        tool_id: first.tool_id.clone(),
                        model: effective_model.clone(),
                        tier: Some(first.tier),
                        outcome: RoutingAttemptOutcome::Ok,
                        latency_ms: first.last_latency_ms,
                        detail: format!("ERR_GATEWAY_RETRY_NEW_TOKEN|{effective_model}"),
                    });
                }
                SimulationFailureMode::None => {
                    let first = &plan.candidates[0];
                    final_member = Some(first.clone());
                    status = if plan.used_explicit_fallback {
                        RoutingTraceStatus::FailoverSuccess
                    } else {
                        RoutingTraceStatus::Success
                    };
                    attempts.push(RoutingAttempt {
                        account_label: first.label.clone(),
                        tool_id: first.tool_id.clone(),
                        model: effective_model.clone(),
                        tier: Some(first.tier),
                        outcome: RoutingAttemptOutcome::Ok,
                        latency_ms: first.last_latency_ms,
                        detail: if plan.used_explicit_fallback {
                            format!("ERR_GATEWAY_PRIMARY_FALLBACK|{effective_model}")
                        } else if plan.cache_affinity_hit {
                            format!("ERR_GATEWAY_CACHE_AFFINITY|{}", first.label)
                        } else {
                            format!(
                                "ERR_GATEWAY_POLICY_HIT|{} / {}",
                                first.tier.as_str(),
                                effective_model
                            )
                        },
                    });
                }
            }
        }

        if let Some(ref winner) = final_member {
            // 只在显式提供测试会话键时记录亲和：无 session_key 的模拟会落到 "default"
            // 键上，污染真实默认会话的亲和记忆。
            let explicit_session = input
                .session_key
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
            if explicit_session && pool.affinity_mode != crate::domain::AffinityMode::Off {
                let aff_key = format!("{}::{}::{}", pool.id, effective_model, affinity_session_key);
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                record_affinity_inner(&mut g, aff_key, winner.account_id.clone());
            }
        }

        let incoming_protocol = match input.agent_id.as_str() {
            "codex_desktop" => WireProtocolKind::OpenaiResponses,
            "claude_desktop" | "claude_code" | "zcode" => WireProtocolKind::AnthropicMessages,
            _ => WireProtocolKind::OpenaiChat,
        };
        let upstream_protocol = final_member
            .as_ref()
            .map(|m| {
                upstream_model_protocol_for_incoming(
                    &m.tool_id,
                    &effective_model,
                    incoming_protocol,
                )
            })
            .unwrap_or(WireProtocolKind::OpenaiChat);
        let ttft_ms: u64 = attempts.iter().filter_map(|a| a.latency_ms).sum();
        let total_tokens = ((input.prompt.trim().len() as u64) * 38 + 2400).max(1200);
        let cache_affinity_hit = final_member.is_some()
            && plan.cache_affinity_hit
            && input.failure_mode == SimulationFailureMode::None;

        let trace = RoutingTraceItem {
            id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
            timestamp: now_local_hms(),
            agent_id: input.agent_id.clone(),
            pool_id: pool.id.clone(),
            pool_name: pool.name.clone(),
            incoming_protocol,
            upstream_protocol,
            requested_model: requested_model.clone(),
            final_account_label: final_member
                .as_ref()
                .map(|m| m.label.clone())
                .unwrap_or_else(|| "ERR_GATEWAY_NO_MEMBER".into()),
            final_account_id: final_member
                .as_ref()
                .map(|m| m.account_id.clone())
                .unwrap_or_default(),
            final_tool_id: final_member
                .as_ref()
                .map(|m| m.tool_id.clone())
                .unwrap_or_else(|| "custom_api_key".into()),
            final_model: if final_member.is_some() {
                effective_model
            } else {
                "—".into()
            },
            status,
            cache_affinity_hit,
            ttft_ms,
            total_tokens,
            input_tokens: total_tokens,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: ttft_ms,
            usage_source: crate::domain::UsageSource::Estimated,
            cache_reported: false,
            cache_unknown: false,
            simulated: true,
            attempts,
        };

        // 模拟只写一条可追溯的演练轨迹，不改动号池真实统计（today_requests / failover / 命中率），
        // 避免演练把观测页与号池指标刷高。
        log_db_result("append_routing_trace", db.append_routing_trace(&trace));

        Ok(RunPoolSimulationResult {
            trace,
            cooled_member_id,
        })
    }
}

/// 解析账号的上游 base_url / token / 额外请求头（统一校验 base_url）。
#[allow(clippy::type_complexity)]
fn extract_bearer_and_base_url(
    env: &CredentialEnvelope,
) -> (Option<String>, Option<String>, Vec<(&'static str, String)>) {
    match &env.payload {
        CredentialPayload::Token {
            access_token,
            extra,
            ..
        } => {
            let base_url = extra
                .get("base_url")
                .cloned()
                .filter(|s| !s.trim().is_empty());
            let mut headers = Vec::new();
            if env.tool_id == "workbuddy" || env.tool_id == "workbuddy_ai" {
                let default_domain = if env.tool_id == "workbuddy_ai" {
                    "www.workbuddy.ai"
                } else {
                    "copilot.tencent.com"
                };
                let domain = extra
                    .get("domain")
                    .cloned()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| default_domain.into());
                headers.push((
                    "User-Agent",
                    "WorkBuddy/5.9.3 WorkBuddy/5.9.3 CLI/2.165.0".into(),
                ));
                headers.push(("X-User-Id", env.uid.clone()));
                headers.push(("X-Domain", domain));
                headers.push(("X-Product", "SaaS".into()));
                headers.push(("X-IDE-Type", "WorkBuddy".into()));
                headers.push(("X-IDE-Name", "WorkBuddy".into()));
                headers.push(("X-IDE-Version", "5.9.3".into()));
                headers.push(("X-Requested-With", "XMLHttpRequest".into()));
                headers.push(("X-Agent-Intent", "craft".into()));
                headers.push(("X-Agent-Purpose", "conversation".into()));
                headers.push(("X-Agent-Type", "main".into()));
                headers.push(("X-Agent-Runtime", "local-agent".into()));
                headers.push(("X-Stainless-Retry-Count", "0".into()));
                headers.push(("X-Stainless-Timeout", "1200".into()));
                headers.push(("X-Stainless-Lang", "js".into()));
                headers.push(("X-Stainless-Package-Version", "6.25.0".into()));
                headers.push(("X-Stainless-OS", "MacOS".into()));
                headers.push(("X-Stainless-Arch", "arm64".into()));
                headers.push(("X-Stainless-Runtime", "node".into()));
                headers.push(("X-Stainless-Runtime-Version", "v22.21.1".into()));
            } else if env.tool_id == "minimax_code_cn" {
                headers.push(("User-Agent", "MiniMaxAgent".into()));
                headers.push(("X-Mavis-Agent-Id", "main".into()));
                headers.push(("X-Mavis-Timezone-Offset", "28800".into()));
                headers.push(("accept-encoding", "identity".into()));
            } else if env.tool_id == "qoder_cn" {
                headers.push(("Cosy-ClientType", "10".into()));
            } else if env.tool_id == "lobsterai" {
                headers.push(("User-Agent", "LobsterAI/2026.11.20".into()));
                headers.push((
                    "X-LobsterAI-Client-Capabilities",
                    "virtual-models-v1,kimi-k3-agentic-v1,thinking-level-control-v1,upstream-error-details-v1,context-window-selection-v1".into(),
                ));
                headers.push(("X-LobsterAI-Client-Version", "2026.11.20".into()));
            }
            (Some(access_token.clone()), base_url, headers)
        }
        CredentialPayload::LocalSnapshot { files } => {
            let tok = files
                .get("decrypted_token.txt")
                .and_then(|b64| {
                    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64).ok()
                })
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            (tok, None, Vec::new())
        }
        CredentialPayload::Cookies { user_agent, .. } => {
            let mut headers = Vec::new();
            if let Some(ua) = user_agent {
                headers.push(("User-Agent", ua.clone()));
            }
            (None, None, headers)
        }
    }
}

const WORKBUDDY_DEFAULT_SYSTEM: &str = "You are a helpful assistant.";

/// 私有协议上游是否走逐帧流式转换的**运行期覆盖**。
///
/// 取值 `-1` 表示「未覆盖」，此时用启动时读到的环境变量取值。
static PRIV_STREAMING_OVERRIDE: std::sync::atomic::AtomicI8 = std::sync::atomic::AtomicI8::new(-1);

/// 私有协议上游是否走逐帧流式转换的**启动时取值**（只读一次）。
static PRIV_STREAMING_DEFAULT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// 运行期切换逐帧流式转换（急停回滚用）。
pub(crate) fn set_priv_streaming(enabled: bool) {
    PRIV_STREAMING_OVERRIDE.store(
        if enabled { 1 } else { 0 },
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// Trae / Qoder 私有上游是否走逐帧流式转换。
///
/// 默认开启：正文按上游增量逐块下发，客户端不再等整段生成完才看到内容。
/// 急停开关：设 `QWITCH_GATEWAY_PRIV_STREAMING=0` 即退回整段缓冲转换（正文一次性
/// 到达），用于上游协议变动时快速回滚。
pub(crate) fn priv_streaming_enabled() -> bool {
    match PRIV_STREAMING_OVERRIDE.load(std::sync::atomic::Ordering::Relaxed) {
        -1 => *PRIV_STREAMING_DEFAULT.get_or_init(|| {
            std::env::var("QWITCH_GATEWAY_PRIV_STREAMING")
                .map(|v| !matches!(v.as_str(), "0" | "false" | "FALSE" | "no" | "off"))
                .unwrap_or(true)
        }),
        v => v == 1,
    }
}

/// 用 `http::Response<reqwest::Body>` 合成一个 `reqwest::Response`，供下游统一消费。
pub(crate) fn synthetic_response(
    status: reqwest::StatusCode,
    content_type: &str,
    body: Vec<u8>,
) -> reqwest::Response {
    let mut builder = http::Response::builder().status(status);
    if !content_type.is_empty() {
        if let Ok(val) = http::HeaderValue::from_str(content_type) {
            builder = builder.header(http::header::CONTENT_TYPE, val);
        } else {
            builder = builder.header(http::header::CONTENT_TYPE, "application/octet-stream");
        }
    }
    let resp = builder
        .body(reqwest::Body::from(body))
        // 兜底也必须是明确的失败状态：返回 200 空体等于向客户端谎报成功，
        // 会让 Agent 拿到一个「HTTP 200 但没有内容」的响应，比报错更难排查。
        .unwrap_or_else(|_| {
            let mut fallback = http::Response::new(reqwest::Body::from(
                br#"{"error":"failed to build synthetic gateway response"}"#.to_vec(),
            ));
            *fallback.status_mut() = http::StatusCode::INTERNAL_SERVER_ERROR;
            fallback.headers_mut().insert(
                http::header::CONTENT_TYPE,
                http::HeaderValue::from_static("application/json"),
            );
            fallback
        });
    reqwest::Response::from(resp)
}

/// 工具调用参数的「增量分片 / 全量快照」合并。
///
/// 上游对同一段 `arguments` 有两种下发方式：
/// - **增量分片**：`{"pa` + `th":"a"}`，必须拼接；
/// - **全量快照**：每帧都重复完整的 `{"path":"a"}`，必须**替换**而不是拼接。
///
/// 旧实现一律 `push_str`，于是下面两种常见上游形态都会把参数拼成
/// `{"path":"a"}{"path":"a"}` 这种非法 JSON，客户端解析失败 → 工具调用整轮崩掉：
/// 1. 同一帧里 `delta.tool_calls` 与 `choices[0].tool_calls` **双通道各给一份**；
/// 2. 上游每帧回**全量快照**而不是分片。
///
/// 另一类历史缺陷：累计值已经是完整 JSON、后续又来一个尾片段时，旧实现把整个参数
/// **替换**成那个片段（参数丢失）；这里改成保留并追加。
///
/// 判定顺序：
/// 1. 空片段 → 忽略；
/// 2. 累计为空 → 直接写入；
/// 3. 累计以新片段开头 → 同一段被重复下发，忽略；
/// 4. 新片段本身是完整 JSON 对象 → 全量快照，替换；
/// 5. 累计是空对象占位（Anthropic `content_block_start.input` 的 `{}`）→ 替换；
/// 6. 其余 → 增量分片，拼接。
fn merge_tool_arguments(accumulated: &mut String, next: &str) {
    if next.is_empty() {
        return;
    }
    if accumulated.is_empty() {
        accumulated.push_str(next);
        return;
    }
    if accumulated == next {
        return; // 完全相同的一段被重复下发
    }
    if is_empty_json_object(accumulated) {
        *accumulated = next.to_string(); // 占位空对象 → 用真实参数替换
        return;
    }
    if is_complete_json_object(next)
        && (is_complete_json_object(accumulated) || next.starts_with(accumulated.as_str()))
    {
        *accumulated = next.to_string(); // 全量快照
        return;
    }
    accumulated.push_str(next); // 增量片段
}

/// 把上游下发的 `function.arguments` 归一成 JSON 字符串。
///
/// 标准 OpenAI 形态是 JSON 字符串；但部分兼容层/中转会把 `arguments` 直接返回成
/// JSON 对象（或数组）。只认 `as_str()` 会把真实参数整段丢掉、静默替换成 `{}`，
/// 让客户端在错误前提下执行工具。这里兼容两种形态：字符串原样返回，对象/数组序列化。
/// 缺失或其它类型返回调用方给的兜底串（通常是 `"{}"` 或 `""`）。
pub(super) fn tool_arguments_to_string(value: Option<&Value>, default: &str) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(v @ (Value::Object(_) | Value::Array(_))) => v.to_string(),
        _ => default.to_string(),
    }
}

/// MiniMax 的 `X-Mavis-Session-Id`：同一会话请求必须保持一致。
///
/// 旧实现每请求随机生成 UUID，上游无法把同一对话的多轮请求关联到一个会话；
/// 这里在拿到会话标识（`ir_req.session`，由客户端会话头 / 对话指纹解析而来）时按它
/// 派生一个稳定的 UUID 形态值；没有会话标识时仍退回随机 UUID。
pub(super) fn minimax_session_id(session: Option<&str>) -> String {
    let Some(session) = session.filter(|s| !s.trim().is_empty()) else {
        return Uuid::new_v4().to_string();
    };
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(session.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    // 填入 UUID v4 的版本位与变体位，保持与原来随机 UUID 相同的格式。
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes).to_string()
}

/// 参数是否是一个完整的 JSON **对象**（工具参数必然是对象；数组/标量不算全量快照）。
fn is_complete_json_object(text: &str) -> bool {
    let trimmed = text.trim();
    if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
        return false;
    }
    matches!(serde_json::from_str::<Value>(trimmed), Ok(Value::Object(_)))
}

fn is_empty_json_object(text: &str) -> bool {
    text.trim() == "{}"
}

/// 从 Anthropic 的 `content_block_start` 里取出工具参数的完整对象
/// （`content_block.input`）。空对象占位（`{}`）不算——那只是「参数走增量帧」的信号。
fn anthropic_tool_input_seed(v: &Value) -> Option<String> {
    let obj = v
        .pointer("/content_block/input")
        .and_then(Value::as_object)?;
    if obj.is_empty() {
        return None;
    }
    Some(Value::Object(obj.clone()).to_string())
}

fn is_complete_json(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty() && serde_json::from_str::<Value>(trimmed).is_ok()
}

/// 模型可能把名字写成另一种大小写（`Bash` / `bash`）：下发客户端声明的那个写法。
fn declared_tool_name(tool_names: &[String], name: &str) -> String {
    tool_names
        .iter()
        .find(|n| n.eq_ignore_ascii_case(name))
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

fn map_finish_openai_to_anthropic(fr: &str) -> &'static str {
    match fr {
        "length" | "max_tokens" => "max_tokens",
        "tool_calls" | "tool_use" => "tool_use",
        "content_filter" | "refusal" => "refusal",
        _ => "end_turn",
    }
}

fn map_stop_anthropic_to_openai(stop: &str) -> &'static str {
    match stop {
        "max_tokens" | "length" => "length",
        "tool_use" | "tool_calls" => "tool_calls",
        "refusal" | "content_filter" => "content_filter",
        _ => "stop",
    }
}

#[cfg(test)]
pub(crate) mod tests;
