mod body_rewrite;
mod codex_signin;
mod db_blocking;
#[path = "../providers/doubaowork/protocol.rs"]
pub(crate) mod doubao;
mod http_ingress;
mod io_frames;
pub mod ir;
mod privstream;
mod qoder;
mod reasoning;
mod relay;
mod routing;
pub mod scheduler;
mod sse_frames;
pub(crate) mod textcalls;
pub(crate) mod textguard;
mod trae;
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
    upstream_model_protocol, AccountPool, CredentialEnvelope, CredentialPayload,
    GatewayRuntimeState, PoolMember, RoutingAttempt, RoutingAttemptOutcome, RoutingTraceItem,
    RoutingTraceStatus, RunPoolSimulationInput, RunPoolSimulationResult, SimulationFailureMode,
    WireProtocolKind,
};
use crate::storage::QwitchDatabase;

use db_blocking::db_call;
use http_ingress::handle_http_connection;
use io_frames::write_http_response;
pub(crate) use io_frames::{format_reqwest_error_chain, read_bounded_response_text};
pub(crate) use qoder::send_qoder_stream;
use routing::{log_db_result, now_local_hms, record_affinity_inner, scoped_affinity_session_key};
use scheduler::select_candidates_for_request_with_context;
pub(crate) use trae::send_trae_stream;
pub(crate) use upstream_call::{
    call_minimax_buffered, call_standard_http_buffered, call_workbuddy_buffered,
    send_workbuddy_stream,
};
pub(crate) use upstream_classify::{first_sse_error_frame, redact_secrets};
pub(crate) use upstream_send::{
    send_codearts_stream, send_minimax_stream, send_standard_http_stream, StandardHttpOptions,
};
use urlguard::validate_custom_base_url;
pub(crate) use urlguard::{is_denied_custom_header, is_lan_http_url, is_loopback_http_url};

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
    /// OpenAI Responses 协议跨协议增量流式开关（默认关闭，关闭时走缓冲+合成，保证 codex 稳定）
    responses_streaming: bool,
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
            }),
            lifecycle_lock: tokio::sync::Mutex::new(()),
            lifecycle_gen: std::sync::atomic::AtomicU64::new(0),
            refresh_locks: Mutex::new(HashMap::new()),
            routing_snapshot: Mutex::new(None),
            routing_snapshot_refresh_lock: tokio::sync::Mutex::new(()),
            routing_snapshot_gen: std::sync::atomic::AtomicU64::new(0),
            backup_rwlock: std::sync::OnceLock::new(),
        }
    }

    pub fn set_backup_rwlock(&self, lock: Arc<tokio::sync::RwLock<()>>) {
        let _ = self.backup_rwlock.set(lock);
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

    pub fn clear_member_cooldown(&self, account_id: &str) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.cooldowns.remove(account_id);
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
        cooldowns: HashMap<String, i64>,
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
            "bun_ready" => ("node_ready".into(), "Node v22 (回退)".into()),
            "node_ready" => ("missing".into(), "未检测到运行时".into()),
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
        self.invalidate_routing_snapshot();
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
                            tokio::spawn(async move {
                                let _permit = permit;
                                let _ = handle_http_connection(stream, rt, db_c, master_key, ad_c).await;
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
                                conn_sem_c.acquire_owned(),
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
                            let _permit = permit;
                            let _ = handle_http_connection(stream, rt, db_c, master_key, ad_c).await;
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

        Ok(bound_port)
    }

    pub fn stop_server(&self) {
        self.lifecycle_gen
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.running = false;
        if let Some(tx) = g.shutdown_tx.take() {
            let _ = tx.send(());
        }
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
                latency_ms: 12,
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
                            latency_ms: 185,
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
                            latency_ms: second.last_latency_ms.unwrap_or(560),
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
                                        latency_ms: 180,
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
                                        latency_ms: fb_m.last_latency_ms.unwrap_or(520),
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
                                latency_ms: 180,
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
                        latency_ms: 190,
                        detail: "ERR_GATEWAY_REFRESH_401".into(),
                    });
                    attempts.push(RoutingAttempt {
                        account_label: first.label.clone(),
                        tool_id: first.tool_id.clone(),
                        model: effective_model.clone(),
                        tier: Some(first.tier),
                        outcome: RoutingAttemptOutcome::Ok,
                        latency_ms: first.last_latency_ms.unwrap_or(520),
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
                        latency_ms: first.last_latency_ms.unwrap_or(540),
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
            .map(|m| upstream_model_protocol(&m.tool_id, &effective_model))
            .unwrap_or(WireProtocolKind::OpenaiChat);
        let ttft_ms: u64 = attempts.iter().map(|a| a.latency_ms).sum();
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
        "length" => "max_tokens",
        "tool_calls" => "tool_use",
        _ => "end_turn",
    }
}

fn map_stop_anthropic_to_openai(stop: &str) -> &'static str {
    match stop {
        "max_tokens" => "length",
        "tool_use" => "tool_calls",
        _ => "stop",
    }
}

#[cfg(test)]
mod tests;
