#[path = "../providers/doubaowork/protocol.rs"]
pub(crate) mod doubao;
pub mod ir;
mod privstream;
mod reasoning;
pub mod scheduler;
pub(crate) mod textcalls;
pub(crate) mod textguard;

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::adapter::common::{
    limited_redirect_long_running_http_client, limited_redirect_streaming_http_client,
    long_running_http_client, streaming_http_client,
};
use crate::adapter::ToolAdapter;
use crate::agent_wiring::{
    agent_id_from_token, agent_id_str_from_token, detect_bridge_runtime, detect_global_proxy_active,
};
use crate::domain::{
    compute_ingress_exposed_models, resolve_trae_route_meta, resolve_vendor_wire_model_id,
    upstream_model_protocol, AccountPool, CredentialEnvelope, CredentialPayload,
    GatewayRuntimeState, PoolMember, RoutingAttempt, RoutingAttemptOutcome, RoutingTraceItem,
    RoutingTraceStatus, RunPoolSimulationInput, RunPoolSimulationResult, SimulationFailureMode,
    TargetAgentId, TraeRouteMeta, WireProtocolKind,
};
use crate::storage::QwitchDatabase;

use ir::{
    declared_tool_names, parse_anthropic_messages_request, parse_openai_chat_request,
    parse_openai_responses_json, parse_openai_responses_request, parse_openai_responses_sse,
    to_anthropic_messages_response, to_anthropic_messages_sse, to_openai_chat_response,
    to_openai_chat_sse, to_openai_responses_response, to_openai_responses_sse,
    to_upstream_anthropic_body, to_upstream_openai_chat_body, to_upstream_openai_responses_body,
    tool_calls_disabled, IrRequest, IrResponse, IrUsage,
};
use reasoning::plan_thinking;
use scheduler::{select_candidates_for_request_with_context, RequestFeatures};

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
    /// P0-A 备份/导入全局读写闸门：所有凭据刷新路径持读锁，导出/导入持写锁。
    backup_rwlock: std::sync::OnceLock<Arc<tokio::sync::RwLock<()>>>,
}

/// 路由快照缓存条目；TTL 很短，仅用于吸收同一波并发请求的重复读取。
struct RoutingSnapshotCache {
    fetched_at_ms: i64,
    pools: Vec<AccountPool>,
    bindings: Vec<crate::storage::pools::StoredAgentBinding>,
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
    db: &QwitchDatabase,
    master_key: &[u8; 32],
    account_id: &str,
    tool_id: &str,
    patch: &Value,
) -> Result<bool, String> {
    let lock = runtime.refresh_lock_for(account_id);
    let _guard = lock.lock().await;
    let (summary, mut env) = db
        .get_account_credential(master_key, account_id)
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
    db.bind_account_credential(master_key, account_id, None, &env)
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
    /// 存储层错误不会被吞成空快照，而是原样返回给调用方，由网关回 500。
    pub fn routing_snapshot(
        &self,
        load: impl FnOnce() -> Result<
            (
                Vec<AccountPool>,
                Vec<crate::storage::pools::StoredAgentBinding>,
            ),
            String,
        >,
    ) -> Result<
        (
            Vec<AccountPool>,
            Vec<crate::storage::pools::StoredAgentBinding>,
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
                    return Ok((cache.pools.clone(), cache.bindings.clone()));
                }
            }
        }
        let (pools, bindings) = load()?;
        let mut g = self
            .routing_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *g = Some(RoutingSnapshotCache {
            fetched_at_ms: now,
            pools: pools.clone(),
            bindings: bindings.clone(),
        });
        Ok((pools, bindings))
    }

    /// 号池 / Agent 绑定发生变更后主动清空快照缓存。
    pub fn invalidate_routing_snapshot(&self) {
        *self
            .routing_snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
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
        let fb = pool
            .model_policies
            .iter()
            .find(|p| p.model_id == requested_model)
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
        let _ = db.hydrate_live_model_registries();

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
        let conn_sem = Arc::new(tokio::sync::Semaphore::new(MAX_GATEWAY_CONCURRENT_CONNS));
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
                        // 并发额度满了先短暂排队（吸收 Agent 的突发并发），仍拿不到再回
                        // 503 + Retry-After，让客户端知道该重试而不是当成硬失败。
                        let permit = match tokio::time::timeout(
                            std::time::Duration::from_secs(2),
                            conn_sem.clone().acquire_owned(),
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
                                continue;
                            }
                        };
                        let rt = Arc::clone(&runtime);
                        let db_c = Arc::clone(&db);
                        let ad_c = Arc::clone(&_adapters);
                        tokio::spawn(async move {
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
        let cooldowns = self.cooldown_snapshot();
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

        let affinity_session_key =
            scoped_affinity_session_key(Some(input.agent_id), input.session_key.as_deref());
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
                        self.set_member_cooldown(
                            &first.account_id,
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
                                first.tier.short_label(),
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
                                second.tier.short_label(),
                                effective_model
                            ),
                        });
                    } else {
                        let only = &plan.candidates[0];
                        cooled_member_id = Some(only.id.clone());
                        self.set_member_cooldown(
                            &only.account_id,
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
                                    &self.cooldown_snapshot(),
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
                                first.tier.short_label(),
                                effective_model
                            )
                        },
                    });
                }
            }
        }

        if let Some(ref winner) = final_member {
            if pool.affinity_mode != crate::domain::AffinityMode::Off {
                let aff_key = format!("{}::{}::{}", pool.id, effective_model, affinity_session_key);
                let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                record_affinity_inner(&mut g, aff_key, winner.account_id.clone());
            }
        }

        let incoming_protocol = match input.agent_id {
            TargetAgentId::CodexDesktop => WireProtocolKind::OpenaiResponses,
            TargetAgentId::ClaudeDesktop => WireProtocolKind::AnthropicMessages,
            TargetAgentId::Dsh | TargetAgentId::Opencode | TargetAgentId::Mimo => {
                WireProtocolKind::OpenaiChat
            }
            TargetAgentId::Zcode => WireProtocolKind::AnthropicMessages,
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
            agent_id: input.agent_id,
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
            attempts,
        };

        log_db_result("append_routing_trace", db.append_routing_trace(&trace));
        log_db_result(
            "increment_pool_stats",
            db.increment_pool_stats(
                &pool.id,
                status == RoutingTraceStatus::FailoverSuccess,
                cache_affinity_hit,
            ),
        );

        Ok(RunPoolSimulationResult {
            trace,
            cooled_member_id,
        })
    }
}

/// Format current local time as `HH:MM:SS` for routing trace entries.
fn now_local_hms() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// 失败或无候选成员时，从请求模型前缀或最后一次尝试推断归属订阅工具 ID，
/// 避免所有失败记录在「路由观测」里都被错标成 `custom_api_key`。
fn infer_trace_tool_id(requested_model: &str, attempts: &[RoutingAttempt]) -> String {
    if let (Some(tid), _) = crate::domain::split_scoped_model_id(requested_model) {
        return tid.to_string();
    }
    if let Some(last) = attempts.last() {
        return last.tool_id.clone();
    }
    "custom_api_key".to_string()
}

/// 记录 best-effort 持久化失败（路由 trace / 统计），避免 `let _` 完全吞错。
fn log_db_result<T, E: std::fmt::Display>(ctx: &str, r: Result<T, E>) {
    if let Err(e) = r {
        eprintln!("[qwitch][gateway] {ctx} 写入失败: {e}");
    }
}

/// 判定一次上游响应是否为「永久性鉴权失败」——这类失败重试无意义，
/// 应立即标记账号过期并返回可操作提示，而不是当作限流反复空转。
///
/// 覆盖：
/// - HTTP 401（所有工具的通用语义）
/// - 华为云 APIG.0301 `verify ak sk signature fail` / `the access key ... is not found`
/// - 华为云 STS 错误码（STS.0601 / 5_1806 token 过期）
fn is_auth_expired_response(code: u16, body: &str) -> bool {
    if code == 401 {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("apig.0301")
        || lower.contains("apig.0602")
        || lower.contains("security token has expired")
        || lower.contains("verify ak sk signature")
        || lower.contains("access key") && lower.contains("not found")
        || lower.contains("sts.0601")
        || lower.contains("5_1806")
        || lower.contains("incorrect iam authentication")
}

/// 判定一次上游响应是否为「限流 / 并发会话数上限」——可短暂冷却并尝试 Failover 下一账号。
fn is_concurrency_limit_response(code: u16, body: &str) -> bool {
    if code == 429 {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("tm.00001041") || body.contains("并发会话数已达上限")
}

/// 判定一次上游响应是否为「风控 / 人机验证挑战」——需要把账号冷却一段时间，
/// 而不是当作普通 HTTP 错误。
///
/// 豆包工作这类把网页接口当 API 用的出口会返回 403 + 「风控」「人机验证」文案。
/// 插件自己在内存里记了 5 分钟挑战态（`providers/doubaowork/protocol.rs`），
/// 但**网关的号池冷却层完全不知情**：403 既不匹配限流判定、也不匹配鉴权失效判定，
/// 于是落进普通 HttpError 分支——账号仍是第一优先级、仍被计为「可用」，
/// 每个请求都先打它一次、立刻 403、再切下一个号（白跑一次），
/// 号池 UI 上也看不到任何冷却态。
fn is_risk_challenge_response(code: u16, body: &str) -> bool {
    if code != 403 && code != 429 {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    body.contains("风控")
        || body.contains("人机验证")
        || body.contains("验证") && body.contains("captcha")
        || lower.contains("captcha")
        || lower.contains("challenge")
        || lower.contains("risk_control")
}

/// 判定一次上游响应是否为「豆包内容安全审核拦截」。
///
/// 豆包网页出口的审核话术是以正常流（200）或 502 下发的固定文案，与账号状态无关、
/// 且**概率性**触发——同一账号原样重发通常就过。因此这类失败既不冷却账号、
/// 也不标记过期，只当作可重试的上游错误：先同号重试一次，再交给号池换号。
fn is_doubao_moderation_block(code: u16, body: &str) -> bool {
    code == 502 && body.contains(crate::gateway::doubao::DOUBAO_MODERATION_MARKER)
}

/// 账号级不可用（封禁 / 停用）的默认冷却时长。
///
/// 上游通常会在文案里给出确切的恢复时间（见 [`account_unusable_recovery_ms`]），
/// 只有拿不到时间戳时才用这个兜底值：半小时。
const ACCOUNT_UNUSABLE_COOLDOWN_MS: i64 = 30 * 60 * 1000;

/// 账号级不可用时，冷却时长的上限（30 天）。
///
/// 上游给的时间戳不一定可信（写错年份、写成本地时间当 UTC……）。超过这个上限就
/// 按上限算，避免一个手滑的日期把账号永久踢出调度。
const ACCOUNT_UNUSABLE_COOLDOWN_MAX_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// 判定一条上游错误文案是不是「**这个账号**用不了了」。
///
/// 真机证据（`gateway_request_logs` id=1918，lobsterai 账号被厂商封禁）：
/// 「账号暂时无法使用相关服务，预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复。
///   请通过有道龙虾官方客户端或官网使用服务，勿通过第三方反向代理或插件转接、
///   共享本账号的服务额度。再次出现异常使用可能导致永久停用。」
///
/// 这类失败与「请求本身有问题」不同：换账号重试没有意义（封禁的是账号），
/// 重试同一个账号也没有意义（要等恢复时间）。不识别它的话，被封的账号会一直
/// 排在第一优先级，每次请求都先白打它一次再失败。
///
/// 注意只匹配「账号…无法使用 / 封禁 / 停用」这类**账号状态**表述；
/// 「勿通过第三方反向代理」只是厂商的合规提示，可能是任何错误都带的一句套话，
/// 不能单独作为判据（否则一次普通错误就会把好账号冷却掉）。
fn is_account_unusable_message(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    msg.contains("账号暂时无法使用")
        || msg.contains("账号无法使用")
        || msg.contains("账号不可用")
        || msg.contains("账号已被封禁")
        || msg.contains("账号被封禁")
        || msg.contains("账号已封禁")
        || msg.contains("账号已被停用")
        || msg.contains("账号已停用")
        || msg.contains("账号已被限制")
        || msg.contains("账号异常")
        || lower.contains("account has been banned")
        || lower.contains("account is banned")
        || lower.contains("account is unavailable")
        || lower.contains("account temporarily unavailable")
        || lower.contains("account has been suspended")
        || lower.contains("account suspended")
}

/// 从上游文案里解析「账号恢复时间」，用于把冷却精确到那一刻。
///
/// 形如「预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复」。
/// 文案里的时区偏移从 `(UTC+08:00)` 里读；读不到就按 +08:00（实测文案如此）。
fn account_unusable_recovery_ms(msg: &str) -> Option<i64> {
    const DT_LEN: usize = 19; // "2026-12-09 09:47:47"
                              // 逐字符边界推进：中文文案里多字节字符很常见，按字节盲切会 panic。
    for (i, _) in msg.char_indices() {
        if i + DT_LEN > msg.len() {
            break;
        }
        if !msg.is_char_boundary(i + DT_LEN) {
            continue;
        }
        let window = &msg[i..i + DT_LEN];
        let shape_ok = window
            .as_bytes()
            .iter()
            .enumerate()
            .all(|(idx, b)| match idx {
                4 | 7 => *b == b'-',
                10 => *b == b' ',
                13 | 16 => *b == b':',
                _ => b.is_ascii_digit(),
            });
        if shape_ok {
            let tail = &msg[i + DT_LEN..];
            // 「恢复」二字必须紧邻时间戳（最多 24 个字符内），避免误抓别处的时间
            if let Some(rel) = tail.find("恢复") {
                if rel <= 24 {
                    let naive =
                        chrono::NaiveDateTime::parse_from_str(window, "%Y-%m-%d %H:%M:%S").ok()?;
                    // 时区提示写在时间戳与「恢复」之间：形如 " (UTC+08:00) "
                    let offset = parse_utc_offset_hint(&tail[..rel]).unwrap_or(8 * 3600);
                    let utc_secs = naive.and_utc().timestamp() - offset;
                    return Some(utc_secs * 1000);
                }
            }
        }
    }
    None
}

/// 从 `(UTC+08:00)` / `(UTC-05:00)` 里解析时区偏移秒数。
fn parse_utc_offset_hint(text: &str) -> Option<i64> {
    let start = text.find("(UTC")?;
    let rest = &text[start..];
    let end = rest.find(')')?;
    let inner = &rest[4..end]; // "+08:00" / "-05:00"
    let sign = match inner.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let body = &inner[1..];
    let (hh, mm) = body.split_once(':')?;
    let hh: i64 = hh.parse().ok()?;
    let mm: i64 = mm.parse().ok()?;
    Some(sign * (hh * 3600 + mm * 60))
}

/// 将上游报告「暂时不可用/封禁」的账号精确冷却到恢复时间并写入操作日志。
fn cool_unusable_account(
    runtime: &GatewayRuntime,
    db: &QwitchDatabase,
    cand: &PoolMember,
    reason: &str,
) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let until = account_unusable_recovery_ms(reason)
        .filter(|t| *t > now_ms && *t - now_ms <= ACCOUNT_UNUSABLE_COOLDOWN_MAX_MS)
        .unwrap_or(now_ms + ACCOUNT_UNUSABLE_COOLDOWN_MS);
    runtime.set_member_cooldown(&cand.account_id, until);
    let _ = db.append_action_log_keyed(
        Some(&cand.account_id),
        &cand.tool_id,
        "upstream_account_ban",
        "failed",
        None,
        &format!(
            "上游报告该账号暂时无法使用相关服务，已置入冷却（{}）：{}",
            chrono::DateTime::from_timestamp_millis(until)
                .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                .unwrap_or_else(|| "未知".into()),
            reason
        ),
        None,
        None,
    );
}

/// 429 的冷却时长。
///
/// 网页侧限流（豆包工作 / 码道这类把网页接口当 API 用的出口）恢复很快，
/// 用号池默认的 60s 会把一次瞬时 429 放大成「整池冷却 → 后续请求秒失败」的黑洞。
fn rate_limit_cooldown_secs(pool: &AccountPool, tool_id: &str, is_session_cap: bool) -> u64 {
    if is_session_cap {
        return pool.cooldown_seconds.min(15);
    }
    match crate::providers::find(tool_id).and_then(|p| p.cooldown_cap_secs) {
        Some(cap) => pool.cooldown_seconds.min(cap),
        None => pool.cooldown_seconds,
    }
}

/// 传输层瞬时错误（连接被拒 / 超时 / 握手失败 / 连接被重置）。
///
/// 这类错误在同一个账号上重试一次往往就过（真机日志里 lobsterai 的
/// `error sending request` 就是这种），但旧逻辑把它当终态直接 break，
/// 于是单账号号池的每一次抖动都变成一次用户可见的报错。
fn is_transient_transport_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "error sending request",
        "connection reset",
        "connection refused",
        "connection closed",
        "broken pipe",
        "timed out",
        "timeout",
        "tls",
        "handshake",
        "dns",
        "unexpected eof",
        "incomplete message",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 全池冷却时的最大等待时长：在此之内宁可不报错、慢一点等账号恢复。
const COOLDOWN_GRACE_MS: u64 = 15_000;

/// 从上游错误体里提炼一段人类可读的凭据失效原因（尽量含 error_code/error_msg）。
fn auth_expired_reason(tool_id: &str, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        let msg = v
            .get("error_msg")
            .or_else(|| v.get("message"))
            .or_else(|| v.get("error_description"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let code = v
            .get("error_code")
            .or_else(|| v.get("code"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        if !msg.is_empty() || !code.is_empty() {
            let base = if code.is_empty() {
                msg.to_string()
            } else if msg.is_empty() {
                code.to_string()
            } else {
                format!("{code}: {msg}")
            };
            let base = redact_secrets(&base);
            if tool_id == "codearts" {
                return format!("ERR_GATEWAY_CODEARTS_CREDENTIAL_EXPIRED|{base}");
            }
            return base;
        }
    }
    let snippet = redact_secrets(&body.chars().take(160).collect::<String>());
    snippet
}

/// 上游错误体 → 可直接进 `RoutingAttempt.detail` / 回给客户端的片段。
///
/// `detail` 会随 `attempts_json` 落进 SQLite 并在观测页展示，同一段文本还会被当作
/// 失败摘要回给客户端，因此上游原文必须先截断再脱敏。之前只有鉴权失效分支走了
/// `auth_expired_reason`（内部脱敏），通用 `HttpError` 两处直接切了原文。
fn redact_upstream_body(body: &str, take: usize) -> String {
    let snippet: String = body.chars().take(take).collect();
    redact_secrets(&snippet)
}

/// 上游错误体里常回显请求里的凭据（Bearer、access_token、api_key、JWT、sk- 前缀密钥等）。
/// 这些串会随 routing attempt 落库并在观测页展示，必须在入库前抹掉。
pub(crate) fn redact_secrets(input: &str) -> String {
    const SENSITIVE_KEYS: [&str; 8] = [
        "access_token",
        "refresh_token",
        "client_secret",
        "authorization",
        "api_key",
        "apikey",
        "token",
        "secret",
    ];
    fn starts_with_ci(rest: &str, key: &str) -> bool {
        rest.as_bytes()
            .get(..key.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(key.as_bytes()))
    }
    fn is_ident_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b == b'_'
    }
    fn is_value_delimiter(b: u8) -> bool {
        b.is_ascii_whitespace()
            || matches!(
                b,
                b'"' | b'\'' | b'&' | b',' | b'}' | b']' | b';' | b'<' | b'>'
            )
    }

    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let rest = &input[i..];
        // 词边界：避免把 `mytoken=...` 里的 token 半截当敏感键
        let boundary = i == 0 || !is_ident_byte(bytes[i - 1]);
        // Bearer <token>
        // 必须走 `starts_with_ci`（内部按 `as_bytes().get(..len)` 比较）：直接对 `&str`
        // 下标切片 `rest[..7]` 会在第 7 字节落在多字节字符中间时 panic
        // （如 "认证失败：凭据已过期"，第 7 字节是 '失' 的第 2 个字节）。上游中文鉴权
        // 错误体极常见，这条一旦 panic 就是连接任务直接 unwinding、既不 failover 也不落观测。
        if boundary && starts_with_ci(rest, "bearer ") {
            out.push_str("Bearer ***");
            let mut j = i + 7;
            while j < bytes.len() && !is_value_delimiter(bytes[j]) {
                j += 1;
            }
            i = j;
            continue;
        }
        // key=value / "key":"value" / Authorization: Bearer ...（后两者交给上面的 Bearer 分支）
        if boundary {
            if let Some(key) = SENSITIVE_KEYS.iter().find(|k| starts_with_ci(rest, k)) {
                let mut j = i + key.len();
                // JSON 形态：键名后面先跟一个闭合引号，再跟冒号
                if bytes.get(j) == Some(&b'"') {
                    j += 1;
                }
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if matches!(bytes.get(j), Some(b'=') | Some(b':')) {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    // 值的起始引号（JSON / 带引号字符串）
                    if bytes.get(j) == Some(&b'"') {
                        j += 1;
                    }
                    let value_start = j;
                    while j < bytes.len() && !is_value_delimiter(bytes[j]) {
                        j += 1;
                    }
                    if j > value_start {
                        out.push_str("***");
                        i = j;
                        continue;
                    }
                }
            }
        }
        // sk- 前缀密钥与 JWT（eyJ...）等长串
        if boundary && (rest.starts_with("sk-") || rest.starts_with("eyJ")) {
            let mut j = i;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric()
                    || bytes[j] == b'-'
                    || bytes[j] == b'_'
                    || bytes[j] == b'.')
            {
                j += 1;
            }
            if j - i >= 16 {
                out.push_str("***");
                i = j;
                continue;
            }
        }
        // 其余字符按 UTF-8 边界原样复制
        let ch = rest.chars().next().unwrap_or('?');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn is_valid_loopback_host(host: &str) -> bool {
    let trimmed = host.trim();
    let bare = if let Some(rest) = trimmed.strip_prefix('[') {
        match rest.find(']') {
            Some(end) => &rest[..end],
            None => return false,
        }
    } else {
        trimmed.split(':').next().unwrap_or("")
    };
    bare == "127.0.0.1" || bare == "::1" || bare.eq_ignore_ascii_case("localhost")
}

fn is_session_cap_body(body_txt: &str) -> bool {
    let lower = body_txt.to_ascii_lowercase();
    lower.contains("tm.00001041") || body_txt.contains("并发会话数已达上限")
}

/// 记录会话亲和：容量 4096，超限时按插入顺序淘汰最早键，而不是全表清空——
/// 全清会把所有活跃会话的 Prompt Cache 亲和一次打掉，高峰期命中率雪崩。
fn record_affinity_inner(g: &mut GatewayInner, key: String, account_id: String) {
    const AFFINITY_CAP: usize = 4096;
    if !g.session_affinity.contains_key(&key) && g.session_affinity.len() >= AFFINITY_CAP {
        while g.session_affinity.len() >= AFFINITY_CAP {
            match g.affinity_order.pop_front() {
                Some(oldest) => {
                    g.session_affinity.remove(&oldest);
                }
                None => break,
            }
        }
    }
    if g.session_affinity.insert(key.clone(), account_id).is_none() {
        g.affinity_order.push_back(key);
    }
}

/// 将会话亲和性键按调用方 Agent 隔离，避免多个 Agent 共享同一方案时
/// 无 session header 的默认会话互相串号。
fn scoped_affinity_session_key(agent: Option<TargetAgentId>, session_key: Option<&str>) -> String {
    let raw = session_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default");
    match agent {
        Some(a) => format!("{}::{}", a.as_str(), raw),
        None => raw.to_string(),
    }
}

#[cfg(test)]
mod affinity_scope_tests {
    use super::scoped_affinity_session_key;
    use crate::domain::TargetAgentId;

    #[test]
    fn shared_plan_isolates_default_sessions_across_agents() {
        let claude_key = scoped_affinity_session_key(Some(TargetAgentId::ClaudeDesktop), None);
        let codex_key = scoped_affinity_session_key(Some(TargetAgentId::CodexDesktop), None);
        assert_ne!(claude_key, codex_key);
        assert_eq!(claude_key, "claude_desktop::default");
        assert_eq!(codex_key, "codex_desktop::default");

        let explicit = scoped_affinity_session_key(Some(TargetAgentId::Dsh), Some("conv-42"));
        assert_eq!(explicit, "dsh::conv-42");
        assert_eq!(scoped_affinity_session_key(None, None), "default");
    }
}

fn record_session_affinity(
    runtime: &GatewayRuntime,
    pool: &AccountPool,
    effective_model: &str,
    session_key: Option<&str>,
    winner_account_id: &str,
) {
    if pool.affinity_mode != crate::domain::AffinityMode::Off {
        let aff_key = format!(
            "{}::{}::{}",
            pool.id,
            effective_model,
            session_key.unwrap_or("default")
        );
        let mut g = runtime.inner.lock().unwrap_or_else(|e| e.into_inner());
        record_affinity_inner(&mut g, aff_key, winner_account_id.to_string());
    }
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &[(&str, &str)],
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    // 头与正文都必须限时写：慢读/挂起客户端会让 write_all 永久阻塞并一直占着并发 permit。
    write_client_frame(stream, head.as_bytes()).await?;
    write_client_frame(stream, body).await
}

/// 解释「请求的模型没有任何号池能接」的原因，产出可操作提示。
///
/// 默认文案 "No active pool matches requested model" 对用户毫无指导意义。真实场景里
/// 最常见的一种是：账号**已经进了号池**，但成员一个模型都没开放——号池成员的初始
/// `supported_models` 就是空的，等用户在「Agent 绑定 → 工具 → 勾选模型」里按工具
/// 勾选。此时若只说「没有匹配的号池」，用户会误以为是账号没加进池子，反复折腾账号。
fn diagnose_unmatched_model(pools: &[AccountPool], raw_model: &str) -> String {
    let trimmed = raw_model.trim();
    let (tool_id, bare) = crate::domain::split_scoped_model_id(trimmed);
    let Some(tool_id) = tool_id else {
        return format!("ERR_GATEWAY_MODEL_NOT_AVAILABLE|{trimmed}");
    };
    let mut has_member = false;
    let mut has_member_with_models = false;
    for p in pools.iter().filter(|p| p.enabled) {
        for m in p.members.iter().filter(|m| m.tool_id == tool_id) {
            has_member = true;
            if m.enabled && !m.supported_models.is_empty() {
                has_member_with_models = true;
            }
        }
    }
    if has_member && !has_member_with_models {
        return format!("ERR_GATEWAY_MODEL_NOT_ENABLED|{tool_id} / {bare}");
    }
    if has_member {
        return format!("ERR_GATEWAY_MODEL_NOT_OPEN|{tool_id} / {bare}");
    }
    format!("ERR_GATEWAY_POOL_TOOL_NO_ACCOUNT|{tool_id} / {trimmed}")
}

/// 构造「请求的模型没有可用出口」的 404 响应体。
fn unmatched_model_body(pools: &[AccountPool], raw_model: &str) -> String {
    let msg = diagnose_unmatched_model(pools, raw_model);
    json!({
        "error": { "message": msg, "type": "model_not_available" },
        "message": msg,
        "hint": msg,
    })
    .to_string()
}

/// 对外模型 ID 是否命中「厂商显示名/模型」形式。
///
/// API 厂商对客户端暴露的是显示名前缀（如 `书生/sage-s2.1-flash`），
/// 内部策略仍以 `api_custom_<hash>/<model>` 为键；这里负责把两种形式对齐。
fn matches_display_prefixed_model(
    display_prefix: &str,
    bare_model: &str,
    requested: &str,
    pool_slug: &str,
) -> bool {
    requested == format!("{display_prefix}/{bare_model}")
        || requested == format!("{pool_slug}/{display_prefix}/{bare_model}")
}

fn resolve_target_pool_and_model(
    pools: &[AccountPool],
    agent_id: Option<TargetAgentId>,
    raw_model: &str,
) -> Option<(AccountPool, String)> {
    let trimmed_raw = raw_model.trim();
    // 1. 优先精确匹配 `<tool_id>/<model_id>` 工具作用域策略
    if let (Some(tid), bare) = crate::domain::split_scoped_model_id(trimmed_raw) {
        for p in pools.iter().filter(|p| p.enabled) {
            if p.model_policies
                .iter()
                .any(|pol| pol.enabled && pol.model_id == trimmed_raw)
            {
                return Some((p.clone(), trimmed_raw.to_string()));
            }
            let has_tool_member = p.members.iter().any(|m| {
                m.enabled
                    && m.tool_id == tid
                    && m.supported_models.iter().any(|s| {
                        s == trimmed_raw || crate::domain::split_scoped_model_id(s).1 == bare
                    })
            });
            if has_tool_member
                && p.model_policies
                    .iter()
                    .any(|pol| pol.enabled && (pol.model_id == trimmed_raw || pol.model_id == bare))
            {
                return Some((p.clone(), trimmed_raw.to_string()));
            }
        }
    }
    // 1.5 对外模型 ID 用厂商显示名做前缀（API 厂商），先反查回内部 scoped 策略 id；
    //     必须在按池 slug 解包之前，否则 `书生/xxx` 会被当成池 slug 处理。
    //     放在精确 tool id 匹配之后：显示名由用户可改且不唯一，内部 id 命中必须优先。
    for p in pools.iter().filter(|p| p.enabled) {
        for pol in p.model_policies.iter().filter(|pol| pol.enabled) {
            let (scoped_tid, bare) = crate::domain::split_scoped_model_id(&pol.model_id);
            let Some(tid) = scoped_tid else { continue };
            if !crate::domain::is_api_provider_tool_id(tid) {
                continue;
            }
            if matches_display_prefixed_model(
                &crate::domain::tool_display_name(tid),
                bare,
                trimmed_raw,
                &p.slug,
            ) {
                return Some((p.clone(), pol.model_id.clone()));
            }
        }
    }
    // 2. 尝试解包 `<pool_slug>/<model_or_scoped_id>`
    if let Some((slug, model)) = trimmed_raw.split_once('/') {
        if let Some(p) = pools.iter().find(|p| p.slug == slug && p.enabled) {
            let disabled = p
                .model_policies
                .iter()
                .any(|pol| !pol.enabled && pol.model_id == model);
            if !disabled {
                return Some((p.clone(), model.to_string()));
            }
        }
    }
    // 3. Claude Desktop 伪装 ID `mythos-qwitch-*` 反向映射回池与模型
    if agent_id == Some(TargetAgentId::ClaudeDesktop) {
        for p in pools.iter().filter(|p| p.enabled) {
            for pol in &p.model_policies {
                if pol.enabled && pol.claude_alias_id.as_deref() == Some(trimmed_raw) {
                    return Some((p.clone(), pol.model_id.clone()));
                }
            }
        }
    }
    // 4. 按启用池顺序精确匹配 model_id
    for p in pools.iter().filter(|p| p.enabled) {
        if p.model_policies
            .iter()
            .any(|pol| pol.enabled && pol.model_id == trimmed_raw)
        {
            return Some((p.clone(), trimmed_raw.to_string()));
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CodexOwnAuth {
    upstream_url: String,
    bearer_token: String,
    account_id: Option<String>,
}

fn resolve_codex_own_auth(
    path: &str,
    headers: &HashMap<String, String>,
    auth_token: &str,
    codex_home_override: Option<&Path>,
) -> Option<CodexOwnAuth> {
    let codex_home = codex_home_override
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| PathBuf::from(h).join(".codex"))
        });

    let chatgpt_endpoint = || {
        if path.ends_with("/compact") {
            "https://chatgpt.com/backend-api/codex/responses/compact".to_string()
        } else {
            "https://chatgpt.com/backend-api/codex/responses".to_string()
        }
    };

    if let Some(dir) = codex_home {
        let auth_path = dir.join("auth.json");
        if let Ok(raw) = std::fs::read_to_string(&auth_path) {
            if let Ok(doc) = serde_json::from_str::<Value>(&raw) {
                if let Some(access_token) = doc
                    .get("tokens")
                    .and_then(|t| t.get("access_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let account_id = headers
                        .get("chatgpt-account-id")
                        .cloned()
                        .or_else(|| {
                            doc.get("tokens")
                                .and_then(|t| t.get("account_id"))
                                .and_then(Value::as_str)
                                .map(String::from)
                        })
                        .filter(|s| !s.trim().is_empty());
                    return Some(CodexOwnAuth {
                        upstream_url: chatgpt_endpoint(),
                        bearer_token: access_token.to_string(),
                        account_id,
                    });
                }
                if let Some(api_key) = doc
                    .get("OPENAI_API_KEY")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(CodexOwnAuth {
                        upstream_url: format!("https://api.openai.com{path}"),
                        bearer_token: api_key.to_string(),
                        account_id: None,
                    });
                }
            }
        }
    }

    let trimmed_auth = auth_token.trim();
    if !trimmed_auth.is_empty()
        && !trimmed_auth.starts_with("qwitch-bind-")
        && !trimmed_auth.eq_ignore_ascii_case("qwitch")
    {
        let account_id = headers
            .get("chatgpt-account-id")
            .cloned()
            .filter(|s| !s.trim().is_empty());
        let upstream_url = if account_id.is_some() {
            chatgpt_endpoint()
        } else {
            format!("https://api.openai.com{path}")
        };
        return Some(CodexOwnAuth {
            upstream_url,
            bearer_token: trimmed_auth.to_string(),
            account_id,
        });
    }

    None
}

async fn forward_codex_own_signin_request(
    stream: &mut TcpStream,
    auth: &CodexOwnAuth,
    headers: &HashMap<String, String>,
    body_bytes: &[u8],
) -> Result<(u16, usize), String> {
    // 直通全程可能持续数分钟：这里不做总超时（改用逐块读 + 空闲判定），
    // 否则一次长回答会在 300s 处被腰斩，客户端表现为「莫名中断」。
    let client = crate::adapter::common::streaming_http_client();

    let mut req = client
        .post(&auth.upstream_url)
        .bearer_auth(&auth.bearer_token)
        .body(body_bytes.to_vec());
    if let Some(acc_id) = &auth.account_id {
        req = req.header("ChatGPT-Account-Id", acc_id);
    }
    if !headers.contains_key("content-type") {
        req = req.header("content-type", "application/json");
    }
    for (k, v) in headers {
        if matches!(
            k.as_str(),
            "content-type"
                | "accept"
                | "user-agent"
                | "originator"
                | "openai-beta"
                | "session_id"
                | "conversation_id"
        ) || k.starts_with("x-codex-")
            || k.starts_with("x-oai-")
        {
            req = req.header(k, v);
        }
    }

    let mut resp = tokio::time::timeout(std::time::Duration::from_secs(120), req.send())
        .await
        .map_err(|_| "ERR_GATEWAY_CODEX_TIMEOUT_120".to_string())?
        .map_err(|e| format!("ERR_GATEWAY_CODEX_UPSTREAM_FAILED|{e}"))?;
    let status = resp.status();
    let status_code = status.as_u16();
    let status_line = format!(
        "{status_code} {}",
        status.canonical_reason().unwrap_or("OK")
    );
    let header_ct = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // SSE 直通流式回写：Codex 桌面端对「长时间无输出」很敏感，旧的整段缓冲
    // 会让一次长回答在生成期间完全静默。
    let is_sse = header_ct
        .as_deref()
        .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
    if is_sse {
        let head = format!(
            "HTTP/1.1 {status_line}\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\nX-Accel-Buffering: no\r\n\r\n"
        );
        write_client_frame(stream, head.as_bytes())
            .await
            .map_err(|e| format!("ERR_GATEWAY_CODEX_WRITEBACK_FAILED|{e}"))?;
        let mut total = 0usize;
        let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiResponses);
        let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        keepalive.tick().await;
        let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
        let mut tail_bytes: Vec<u8> = Vec::with_capacity(4);
        let mut at_frame_boundary = true;
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(idle_deadline) => {
                    let frame = json!({
                        "type": "error",
                        "error": { "type": "api_error", "message": SSE_IDLE_TIMEOUT_MESSAGE }
                    });
                    let _ = write_client_frame(
                        stream,
                        format!("event: error\ndata: {frame}\n\n").as_bytes(),
                    )
                    .await;
                    break;
                }
                _ = keepalive.tick() => {
                    if at_frame_boundary
                        && write_client_frame(stream, keepalive_bytes).await.is_err()
                    {
                        break;
                    }
                }
                res = resp.chunk() => match res {
                    Ok(Some(chunk)) => {
                        idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                        total = total.saturating_add(chunk.len());
                        if total as u64 > MAX_UPSTREAM_BODY {
                            break;
                        }
                        if write_client_frame(stream, &chunk).await.is_err() {
                            break;
                        }
                        at_frame_boundary = update_sse_frame_boundary(&mut tail_bytes, &chunk);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let frame = json!({
                            "type": "error",
                            "error": { "type": "api_error", "message": format!("Upstream stream interrupted: {}", format_reqwest_error_chain(e)) }
                        });
                        let _ = write_client_frame(
                            stream,
                            format!("event: error\ndata: {frame}\n\n").as_bytes(),
                        )
                        .await;
                        break;
                    }
                }
            }
        }
        return Ok((status_code, total));
    }

    let resp_bytes = read_bounded_response_bytes(
        resp,
        MAX_UPSTREAM_BODY,
        std::time::Duration::from_secs(60),
        "Codex",
    )
    .await?;
    let content_type = header_ct.unwrap_or_else(|| {
        if resp_bytes.starts_with(b"event:") || resp_bytes.starts_with(b"data:") {
            "text/event-stream; charset=utf-8".to_string()
        } else {
            "application/json".to_string()
        }
    });
    let resp_len = resp_bytes.len();
    write_http_response(
        stream,
        &status_line,
        &content_type,
        &resp_bytes,
        &[("Cache-Control", "no-cache")],
    )
    .await
    .map_err(|e| format!("ERR_GATEWAY_CODEX_WRITEBACK_FAILED|{e}"))?;
    Ok((status_code, resp_len))
}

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
            if env.tool_id == "workbuddy" {
                let domain = extra
                    .get("domain")
                    .cloned()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "copilot.tencent.com".into());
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

fn replace_ascii_case_insensitive(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let nlen = needle.len();
    while i < input.len() {
        if input.len() - i >= nlen
            && input.is_char_boundary(i + nlen)
            && input[i..i + nlen].eq_ignore_ascii_case(needle)
        {
            out.push_str(replacement);
            i += nlen;
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn strip_anthropic_billing_headers(input: &str) -> String {
    const PREFIX: &str = "x-anthropic-billing-header:";
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let plen = PREFIX.len();
    while i < input.len() {
        if input.len() - i >= plen
            && input.is_char_boundary(i + plen)
            && input[i..i + plen].eq_ignore_ascii_case(PREFIX)
        {
            if let Some(rel_nl) = input[i..].find('\n') {
                i += rel_nl + 1;
            } else {
                break;
            }
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn rewrite_codex_opener_if_unprefixed(input: &str) -> String {
    const NEEDLE: &str = "Codex CLI is an open source project led by OpenAI.";
    const REPL: &str = "The Codex CLI is an open source project led by OpenAI.";
    let mut out = String::with_capacity(input.len() + 8);
    let mut i = 0usize;
    let nlen = NEEDLE.len();
    while i < input.len() {
        if input.len() - i >= nlen
            && input.is_char_boundary(i + nlen)
            && input[i..i + nlen].eq_ignore_ascii_case(NEEDLE)
        {
            let has_the_prefix = i >= 4
                && input.is_char_boundary(i - 4)
                && input[i - 4..i].eq_ignore_ascii_case("the ");
            if has_the_prefix {
                out.push_str(&input[i..i + nlen]);
            } else {
                out.push_str(REPL);
            }
            i += nlen;
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn rewrite_web_gui_opener(input: &str) -> String {
    const HEAD: &str = "Web GUI whose URL the runtime context names.";
    const TAIL: &str = "When the user refers";
    const REPL: &str =
        "Web GUI whose URL the runtime context names. The interface, when the user refers";
    let mut out = String::with_capacity(input.len() + 20);
    let mut i = 0usize;
    let hlen = HEAD.len();
    let tlen = TAIL.len();
    while i < input.len() {
        if input.len() - i >= hlen
            && input.is_char_boundary(i + hlen)
            && input[i..i + hlen].eq_ignore_ascii_case(HEAD)
        {
            let mut ws_end = i + hlen;
            let mut saw_ws = false;
            while ws_end < input.len() {
                let b = input.as_bytes()[ws_end];
                if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                    saw_ws = true;
                    ws_end += 1;
                } else {
                    break;
                }
            }
            if saw_ws
                && input.len() - ws_end >= tlen
                && input.is_char_boundary(ws_end + tlen)
                && input[ws_end..ws_end + tlen].eq_ignore_ascii_case(TAIL)
            {
                out.push_str(REPL);
                i = ws_end + tlen;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn insert_comma_in_generic_agent_openers(input: &str) -> String {
    const PHRASES: [&str; 5] = [
        "powered by",
        "running on",
        "running in",
        "built on",
        "based on",
    ];
    let mut out = String::with_capacity(input.len() + 8);
    let mut i = 0usize;
    while i < input.len() {
        let at_word_boundary = i == 0
            || !input[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let matched_prefix = if at_word_boundary {
            ["You are an ", "You are the ", "You are a "]
                .into_iter()
                .find(|p| {
                    input.len() - i >= p.len()
                        && input.is_char_boundary(i + p.len())
                        && input[i..i + p.len()].eq_ignore_ascii_case(p)
                })
        } else {
            None
        };
        if let Some(prefix) = matched_prefix {
            let after_prefix = i + prefix.len();
            let mut scan_end = after_prefix;
            let mut chars_scanned = 0usize;
            while scan_end < input.len() && chars_scanned < 90 {
                let Some(c) = input[scan_end..].chars().next() else {
                    break;
                };
                if matches!(c, '\n' | '.' | ',') {
                    break;
                }
                scan_end += c.len_utf8();
                chars_scanned += 1;
            }
            let slice = &input[after_prefix..scan_end];
            let mut matched_span: Option<(usize, usize)> = None;
            let mut pos = 0usize;
            while pos < slice.len() {
                let role_wb = pos == 0
                    || !slice[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_');
                let role_word = if role_wb {
                    ["agent", "assistant"].into_iter().find(|w| {
                        slice.len() - pos >= w.len()
                            && slice.is_char_boundary(pos + w.len())
                            && slice[pos..pos + w.len()].eq_ignore_ascii_case(w)
                    })
                } else {
                    None
                };
                if let Some(role) = role_word {
                    let ws_start = pos + role.len();
                    let mut ws_end = ws_start;
                    while ws_end < slice.len() && matches!(slice.as_bytes()[ws_end], b' ' | b'\t') {
                        ws_end += 1;
                    }
                    if ws_end > ws_start {
                        let abs_ws_start = after_prefix + ws_start;
                        let abs_ws_end = after_prefix + ws_end;
                        let phrase_match = PHRASES.into_iter().find(|ph| {
                            input.len() - abs_ws_end >= ph.len()
                                && input.is_char_boundary(abs_ws_end + ph.len())
                                && input[abs_ws_end..abs_ws_end + ph.len()].eq_ignore_ascii_case(ph)
                                && !input[abs_ws_end + ph.len()..]
                                    .chars()
                                    .next()
                                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
                        });
                        if let Some(ph) = phrase_match {
                            matched_span = Some((abs_ws_start, abs_ws_end + ph.len() - ph.len()));
                            break;
                        }
                    }
                }
                if let Some(c) = slice[pos..].chars().next() {
                    pos += c.len_utf8();
                } else {
                    break;
                }
            }
            if let Some((abs_ws_start, abs_phrase_start)) = matched_span {
                out.push_str(&input[i..abs_ws_start]);
                out.push_str(", ");
                i = abs_phrase_start;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn unflag_workbuddy_text(text: &str) -> String {
    let mut s = strip_anthropic_billing_headers(text);
    s = replace_ascii_case_insensitive(
        &s,
        "You are Claude Code, Anthropic's official CLI for Claude",
        "You are Claude Code, Anthropic's CLI for Claude",
    );
    s = replace_ascii_case_insensitive(
        &s,
        "You are Claude Code, Anthropic\u{2019}s official CLI for Claude",
        "You are Claude Code, Anthropic's CLI for Claude",
    );
    s = replace_ascii_case_insensitive(
        &s,
        "Main branch (you will usually use this for PRs)",
        "Main branch (usually the base for PRs)",
    );
    s = replace_ascii_case_insensitive(
        &s,
        "You are an AI agent powered by DeepSeek Harness.",
        "You are an AI agent, powered by DeepSeek Harness.",
    );
    s = replace_ascii_case_insensitive(
        &s,
        "You are an AI agent powered by DeepSeek Harness",
        "You are an AI agent, powered by DeepSeek Harness",
    );
    s = rewrite_web_gui_opener(&s);
    s = rewrite_codex_opener_if_unprefixed(&s);
    insert_comma_in_generic_agent_openers(&s)
}

fn extract_message_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                p.get("text")
                    .or_else(|| p.get("content"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn sanitize_workbuddy_chat_body(body: &mut Value) {
    if let Some(obj) = body.as_object_mut() {
        if !obj.contains_key("max_tokens") {
            if let Some(mct) = obj.remove("max_completion_tokens") {
                obj.insert("max_tokens".into(), mct);
            }
        }
    }
    let is_kimi_k31 = body
        .get("model")
        .and_then(Value::as_str)
        .map(|m| m.to_ascii_lowercase().starts_with("kimi-k3.1-pro"))
        .unwrap_or(false);

    if let Some(Value::Array(msgs)) = body.get_mut("messages") {
        for msg in msgs.iter_mut() {
            if let Some(obj) = msg.as_object_mut() {
                if obj.get("role").and_then(Value::as_str) == Some("developer") {
                    obj.insert("role".into(), json!("system"));
                }
                match obj.get_mut("content") {
                    Some(Value::String(s)) => {
                        *s = unflag_workbuddy_text(s);
                    }
                    Some(Value::Array(parts)) => {
                        for part in parts.iter_mut() {
                            if let Some(Value::String(t)) = part.get_mut("text") {
                                *t = unflag_workbuddy_text(t);
                            }
                        }
                    }
                    _ => {}
                }
                let is_assistant = obj.get("role").and_then(Value::as_str) == Some("assistant");
                let has_tool_calls = obj
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .is_some_and(|tc| !tc.is_empty());
                if is_kimi_k31 && is_assistant && has_tool_calls {
                    let is_empty = match obj.get("content") {
                        None | Some(Value::Null) => true,
                        Some(Value::String(s)) => s.is_empty(),
                        _ => false,
                    };
                    if is_empty {
                        obj.insert("content".into(), json!(" "));
                    }
                }
            }
        }
        msgs.retain(|m| {
            if m.get("role").and_then(Value::as_str) == Some("system") {
                !extract_message_text(m).trim().is_empty()
            } else {
                true
            }
        });
        let first_is_system = msgs
            .first()
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("system");
        if !first_is_system {
            msgs.insert(
                0,
                json!({ "role": "system", "content": WORKBUDDY_DEFAULT_SYSTEM }),
            );
        }
    }
}

fn move_system_to_user_for_workbuddy(body: &mut Value) -> bool {
    let Some(Value::Array(msgs)) = body.get_mut("messages") else {
        return false;
    };
    let mut lead_sys = Vec::new();
    let mut lead_count = 0usize;
    while lead_count < msgs.len()
        && msgs[lead_count].get("role").and_then(Value::as_str) == Some("system")
    {
        let txt = extract_message_text(&msgs[lead_count]);
        if !txt.trim().is_empty() {
            lead_sys.push(txt);
        }
        lead_count += 1;
    }
    let has_later_system = msgs[lead_count..]
        .iter()
        .any(|m| m.get("role").and_then(Value::as_str) == Some("system"));
    if (lead_sys.is_empty()
        || (lead_sys.len() == 1 && lead_sys[0].trim() == WORKBUDDY_DEFAULT_SYSTEM))
        && !has_later_system
    {
        return false;
    }

    msgs.drain(0..lead_count);
    for m in msgs.iter_mut() {
        if let Some(obj) = m.as_object_mut() {
            if obj.get("role").and_then(Value::as_str) == Some("system") {
                obj.insert("role".into(), json!("user"));
            }
        }
    }

    if !lead_sys.is_empty() {
        let wrapped = format!("<instructions>\n{}\n</instructions>", lead_sys.join("\n\n"));
        if let Some(user_idx) = msgs
            .iter()
            .position(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        {
            if let Some(obj) = msgs[user_idx].as_object_mut() {
                match obj.get_mut("content") {
                    Some(Value::String(s)) => {
                        if s.is_empty() {
                            *s = wrapped;
                        } else {
                            *s = format!("{wrapped}\n\n{s}");
                        }
                    }
                    Some(Value::Array(parts)) => {
                        parts.insert(0, json!({ "type": "text", "text": wrapped }));
                    }
                    _ => {
                        obj.insert("content".into(), json!(wrapped));
                    }
                }
            }
        } else {
            msgs.insert(0, json!({ "role": "user", "content": wrapped }));
        }
    }

    msgs.insert(
        0,
        json!({ "role": "system", "content": WORKBUDDY_DEFAULT_SYSTEM }),
    );
    true
}

fn is_workbuddy_channel_blocked(status: u16, body: &str) -> bool {
    status == 400 && (body.contains("11128") || body.contains("Illegal API invocation"))
}

/// 解析账号的上游 base_url / token / 额外请求头（统一校验 base_url）。
#[allow(clippy::type_complexity)]
const MAX_UPSTREAM_BODY: u64 = 64 * 1024 * 1024;
const SSE_RELAY_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
/// 下游 SSE 保活帧间隔：防止长思考或工具参数攒块期间，客户端因长时间零字节输出而主动断连。
const SSE_CLIENT_KEEPALIVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

/// 按目标客户端协议生成 SSE 保活帧（Anthropic 使用标准 `event: ping`，其余使用 SSE 注释帧）。
fn sse_keepalive_frame(protocol: WireProtocolKind) -> &'static [u8] {
    match protocol {
        WireProtocolKind::AnthropicMessages => b"event: ping\ndata: {\"type\":\"ping\"}\n\n",
        _ => b": keep-alive\n\n",
    }
}

/// 维护裸分片透传流的最后 4 字节，判断是否正处于 SSE 帧边界（空流、`\n\n` 或 `\r\n\r\n`）。
fn update_sse_frame_boundary(tail: &mut Vec<u8>, chunk: &[u8]) -> bool {
    if chunk.len() >= 4 {
        tail.clear();
        tail.extend_from_slice(&chunk[chunk.len() - 4..]);
    } else {
        tail.extend_from_slice(chunk);
        if tail.len() > 4 {
            let drop_n = tail.len() - 4;
            tail.drain(..drop_n);
        }
    }
    tail.is_empty() || tail.ends_with(b"\n\n") || tail.ends_with(b"\r\n\r\n")
}
/// 等待上游返回 HTTP 响应头的超时（流式客户端不设总超时，建连后若上游一直不回响应头需兜底）。
pub(crate) const SSE_RESPONSE_HEAD_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(180);
/// 空闲超时提示文案：与 [`SSE_RELAY_IDLE_TIMEOUT`] 绑定，避免改超时常量时文案仍是旧值。
const SSE_IDLE_TIMEOUT_MESSAGE: &str = "Upstream sent no data for 180 seconds; stream interrupted";
const MAX_SSE_LINE_BUF_BYTES: usize = 8 * 1024 * 1024;

/// 展开 `reqwest::Error` 的 `source()` 链并脱敏截断，避免 `error decoding response body`
/// 掩盖底层的 `unexpected EOF` / `connection reset` / `timed out` / `RST_STREAM` 原因。
pub(crate) fn format_reqwest_error_chain(err: reqwest::Error) -> String {
    use std::error::Error;
    let err = err.without_url();
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(src) = cur {
        let msg = src.to_string();
        if !msg.trim().is_empty() && parts.last().is_none_or(|prev| prev != &msg) {
            parts.push(msg);
        }
        cur = src.source();
    }
    redact_upstream_body(&parts.join(": "), 320)
}

/// 为不设总超时的流式请求加上响应头等待超时（180s）。
pub(crate) async fn send_with_head_timeout(
    req: reqwest::RequestBuilder,
    label: &str,
) -> Result<reqwest::Response, String> {
    match tokio::time::timeout(SSE_RESPONSE_HEAD_TIMEOUT, req.send()).await {
        Ok(Ok(resp)) => Ok(resp),
        Ok(Err(e)) => {
            let detail = format_reqwest_error_chain(e);
            if label.is_empty() {
                Err(format!("ERR_GATEWAY_UPSTREAM_REQUEST_FAILED|{detail}"))
            } else {
                Err(format!(
                    "ERR_GATEWAY_UPSTREAM_REQUEST_FAILED|{label} / {detail}"
                ))
            }
        }
        Err(_) => {
            if label.is_empty() {
                Err("ERR_GATEWAY_UPSTREAM_HEADER_TIMEOUT_180".to_string())
            } else {
                Err(format!("ERR_GATEWAY_UPSTREAM_HEADER_TIMEOUT_180|{label}"))
            }
        }
    }
}
/// 向客户端写一帧的写超时：慢读/挂起客户端（TCP 窗口为 0）会让 write_all 永久阻塞，
/// 从而一直持有连接信号量 permit；128 个这类连接即可耗尽并发额度导致新连接 503。
/// 超时即丢弃该连接（I/O 错误返回，连接任务结束并释放 permit）。
const CLIENT_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// 带超时地向客户端写入一整块并 flush。超时返回 TimedOut I/O 错误，供调用方终止连接释放资源。
async fn write_client_frame(stream: &mut TcpStream, bytes: &[u8]) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    match tokio::time::timeout(CLIENT_WRITE_TIMEOUT, async {
        stream.write_all(bytes).await?;
        stream.flush().await
    })
    .await
    {
        Ok(r) => r,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "Write to client timed out (likely a slow or stalled connection); connection closed",
        )),
    }
}

async fn read_bounded_response_bytes(
    mut resp: reqwest::Response,
    max_bytes: u64,
    idle_timeout: std::time::Duration,
    label: &str,
) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|len| len > max_bytes) {
        return Err(format!(
            "Upstream response body from {label} exceeded {} MB and was rejected",
            max_bytes / (1024 * 1024)
        ));
    }
    let mut bytes = Vec::new();
    loop {
        match tokio::time::timeout(idle_timeout, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                if (bytes.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
                    return Err(format!(
                        "Upstream response body from {label} exceeded {} MB and was rejected",
                        max_bytes / (1024 * 1024)
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => {
                return Err(format!(
                    "Failed to read response from {label}: {}",
                    format_reqwest_error_chain(e)
                ))
            }
            Err(_) => return Err(format!("Timed out reading response from {label}")),
        }
    }
    Ok(bytes)
}

/// 精确解析 http(s) URL 的主机名（处理端口 / userinfo / IPv6 方括号），
/// 防 `http://127.0.0.1.evil.com` 这类 starts_with 前缀绕过。
fn http_host_of(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.host_str()
        .map(|h| {
            h.trim_matches(|c| c == '[' || c == ']')
                .to_ascii_lowercase()
        })
        .filter(|h| !h.is_empty())
}

pub(crate) fn is_loopback_http_url(raw: &str) -> bool {
    match http_host_of(raw) {
        Some(host) => {
            host == "localhost"
                || host
                    .parse::<std::net::Ipv4Addr>()
                    .map(|ip| ip.is_loopback())
                    .unwrap_or(false)
                || host
                    .parse::<std::net::Ipv6Addr>()
                    .map(|ip| ip.is_loopback())
                    .unwrap_or(false)
        }
        None => false,
    }
}

pub(crate) fn is_lan_http_url(raw: &str) -> bool {
    let Some(host) = http_host_of(raw) else {
        return false;
    };
    if host.ends_with(".local") || host == "host.docker.internal" {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let octets = ip.octets();
        return octets[0] == 10
            || (octets[0] == 172 && (16..=31).contains(&octets[1]))
            || (octets[0] == 192 && octets[1] == 168)
            || octets[0] == 127;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
        // 唯一本地 fc00::/7、链路本地 fe80::/10、回环 ::1 视为局域网可达
        return ip.is_unique_local() || ip.is_loopback() || (ip.segments()[0] & 0xffc0) == 0xfe80;
    }
    false
}

fn validate_custom_base_url_with_lan(
    label: &str,
    custom_base: Option<String>,
    default_base: String,
    allow_lan_http: bool,
) -> Result<String, String> {
    let candidate = custom_base.unwrap_or(default_base);
    let trimmed = candidate.trim();
    let Ok(parsed) = reqwest::Url::parse(trimmed) else {
        return Err(format!("Invalid base_url format for account {label}"));
    };
    let is_https = parsed.scheme() == "https" && parsed.host_str().is_some();
    let is_loopback_http = parsed.scheme() == "http" && is_loopback_http_url(trimmed);
    let is_allowed_lan = parsed.scheme() == "http" && allow_lan_http && is_lan_http_url(trimmed);
    if !(is_https || is_loopback_http || is_allowed_lan) {
        return Err(format!(
            "Invalid base_url for account {label} (only https or localhost http is supported; for LAN http, enable \"Allow LAN HTTP\" in the vendor app)"
        ));
    }
    Ok(trimmed.to_string())
}

fn validate_custom_base_url(
    label: &str,
    custom_base: Option<String>,
    default_base: String,
) -> Result<String, String> {
    validate_custom_base_url_with_lan(label, custom_base, default_base, false)
}

/// 从「以 SSE 形式返回的」缓冲体里找出第一帧结构化错误。
///
/// 豆包工作这类出口在流式实现下会把上游错误写成 `data: {"error":…}`，
/// 缓冲路径（如 Codex Responses 带 tools）若直接交给
/// `parse_upstream_response_body` 会得到「成功的空回复」——比报错更难排查。
pub(crate) fn first_sse_error_frame(raw: &str) -> Option<(u16, String)> {
    for line in raw.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        // `"error": null` / `{}` / `""` / `[]` 在部分兼容实现里是正常帧的字段，不能当错误
        let Some(err) = v.get("error").filter(|e| match e {
            Value::Null => false,
            Value::Object(o) => !o.is_empty(),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            _ => true,
        }) else {
            continue;
        };
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err.as_str())
            .unwrap_or("上游流式错误")
            .to_string();
        let code = match err.get("type").and_then(Value::as_str) {
            Some("rate_limit_cooldown") => 429,
            Some("auth_expired") => 401,
            _ => 502,
        };
        return Some((code, msg));
    }
    None
}

/// 2xx 的响应体里也可能写着错误：上游把鉴权失效 / 限流 / 内部错误塞进 200 的 body
/// （或以 `data: {"error":…}` 帧收尾）。原样交给解析器会得到「成功的空回复」——
/// 比报错更难排查，而且不会冷却、不会切号。这里把它还原成可路由的错误状态码，
/// 让缓冲路径与真实 4xx/5xx 走同一套冷却 / 标过期 / 故障转移逻辑。
fn error_code_in_success_body(body_txt: &str) -> Option<u16> {
    let trimmed = body_txt.trim();
    if let Some((code, _)) = first_sse_error_frame(trimmed) {
        return Some(code);
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return None;
    };
    if !v.is_object() {
        return None;
    }
    // `"error": null` / `"error": {}` 在部分兼容实现里是正常响应的字段，不能当错误
    let has_error_field = v.get("error").is_some_and(|e| match e {
        Value::Null => false,
        Value::Object(o) => !o.is_empty(),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => true,
    });
    let type_is_error = v.get("type").and_then(Value::as_str) == Some("error")
        || v.get("object").and_then(Value::as_str) == Some("error");
    if !has_error_field && !type_is_error {
        return None;
    }
    if is_auth_expired_response(200, trimmed) {
        Some(401)
    } else if is_concurrency_limit_response(200, trimmed) || looks_like_rate_limit_body(trimmed) {
        Some(429)
    } else if looks_like_auth_error_body(trimmed) {
        // 显式鉴权类错误类型（如 `{"error":{"type":"auth_expired"}}`）：不依赖厂商
        // 错误码 needle，直接按 401 处理，才能进入单飞刷新分支而不是当成通用 502。
        Some(401)
    } else {
        Some(502)
    }
}

/// 2xx 响应体里的错误是否属于「限流」类（可冷却 + Failover）。
///
/// 注意不含 `overloaded`：Anthropic 的 overloaded_error 属于服务端过载，走通用 502
/// failover 即可（保持既有语义），不属于需要给该账号打冷却的限流。
fn looks_like_rate_limit_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    [
        "rate_limit",
        "too many requests",
        "throttl",
        "insufficient_quota",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 2xx 响应体里的错误是否属于「凭据/鉴权」类。
///
/// `is_auth_expired_response` 只认华为云一类厂商错误码；而多数兼容实现用
/// `error.type` / `error.code` 表达鉴权失效（`auth_expired`、`authentication_error`、
/// `invalid_api_key`…）。这类体若不识成 401，就会被归成通用 502，既不触发
/// `auto_refresh_on_401` 单飞刷新，也不会把账号标过期。
fn looks_like_auth_error_body(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    [
        "auth_expired",
        "authentication_error",
        "invalid_api_key",
        "invalid_token",
        "token_expired",
        "unauthorized",
        "permission_denied",
        "insufficient_permissions",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 把 2xx 响应体里的错误还原成可路由的错误状态码。
///
/// 必须在「是否要单飞刷新」判定**之前**执行：否则 200 + 鉴权错误体的响应会在刷新
/// 判定时以 `(200, ...)` 落空（`is_auth_expired_response(200, ..)` 不命中厂商码），
/// 等还原成 401 时刷新早已错过。
fn normalize_success_body_error(res: &mut Result<(u16, String), String>) {
    if let Ok((code, body)) = res {
        if (200..300).contains(code) {
            if let Some(err_code) = error_code_in_success_body(body) {
                let body = body.clone();
                *res = Ok((err_code, body));
            }
        }
    }
}

pub(super) async fn read_bounded_response_text(
    mut resp: reqwest::Response,
    label: &str,
) -> Result<String, String> {
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_UPSTREAM_BODY)
    {
        return Err(format!(
            "Upstream response body from {label} exceeded {} MB and was rejected",
            MAX_UPSTREAM_BODY / (1024 * 1024)
        ));
    }
    let mut bytes = Vec::new();
    loop {
        match tokio::time::timeout(SSE_RELAY_IDLE_TIMEOUT, resp.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                if bytes.len() as u64 + chunk.len() as u64 > MAX_UPSTREAM_BODY {
                    return Err(format!(
                        "Upstream response body from {label} exceeded {} MB and was rejected",
                        MAX_UPSTREAM_BODY / (1024 * 1024)
                    ));
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => {
                return Err(format!(
                    "Failed to read response from {label}: {}",
                    format_reqwest_error_chain(e)
                ))
            }
            Err(_) => {
                return Err(format!(
                    "Timed out reading response from {label} ({}s)",
                    SSE_RELAY_IDLE_TIMEOUT.as_secs()
                ))
            }
        }
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

pub(crate) fn is_denied_custom_header(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "x-api-key"
            | "anthropic-version"
            | "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "content-type"
    )
}

type UpstreamAuthResult = (String, String, Vec<(&'static str, String)>);

fn resolve_upstream_auth_with_default(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    default_base: &str,
) -> Result<UpstreamAuthResult, String> {
    let (token_opt, custom_base, extra_headers) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let base_url = validate_custom_base_url(&member.label, custom_base, default_base.to_string())?;
    Ok((base_url, token, extra_headers))
}

pub(crate) struct StandardHttpOptions<'a> {
    pub default_base: &'a str,
    pub plugin_headers: &'a [(String, String)],
    pub explicit_protocol: Option<WireProtocolKind>,
    pub auth_scheme: crate::domain::ApiAuthScheme,
    pub auth_header_name: Option<&'a str>,
    pub allow_lan_http: bool,
}

impl<'a> StandardHttpOptions<'a> {
    pub fn default_with_base(default_base: &'a str) -> Self {
        Self {
            default_base,
            plugin_headers: &[],
            explicit_protocol: None,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            allow_lan_http: false,
        }
    }
}

/// 标准 HTTP 上游的鉴权解析结果：
/// `(base_url, token, 协议级固定头, 凭据 extra 声明的追加头)`
type StandardHttpAuthParts = (
    String,
    String,
    Vec<(&'static str, String)>,
    Vec<(String, String)>,
);

fn resolve_standard_http_auth(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    opts: &StandardHttpOptions<'_>,
) -> Result<StandardHttpAuthParts, String> {
    let (token_opt, custom_base, extra_headers) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let mut allow_lan = opts.allow_lan_http;
    let mut cred_extra_headers: Vec<(String, String)> = Vec::new();
    if let CredentialPayload::Token { extra, .. } = &cred.payload {
        if extra.get("allow_lan_http").map(String::as_str) == Some("true") {
            allow_lan = true;
        }
        if let Some(raw_json) = extra.get("extra_headers_json") {
            if let Ok(map) =
                serde_json::from_str::<std::collections::HashMap<String, String>>(raw_json)
            {
                // 危险头 denylist：这些头由内核按协议/鉴权方案统一注入或由传输层
                // 控制，用户自定义值会破坏鉴权/分帧语义（reqwest header() 是
                // append 语义，同名头会出现两个值）
                for (k, v) in map {
                    if !k.trim().is_empty() && !v.trim().is_empty() && !is_denied_custom_header(&k)
                    {
                        cred_extra_headers.push((k.trim().to_string(), v));
                    }
                }
            }
        }
    }
    let base_url = validate_custom_base_url_with_lan(
        &member.label,
        custom_base,
        opts.default_base.to_string(),
        allow_lan,
    )?;
    Ok((base_url, token, extra_headers, cred_extra_headers))
}

fn apply_standard_http_auth(
    mut req: reqwest::RequestBuilder,
    protocol: WireProtocolKind,
    token: &str,
    opts: &StandardHttpOptions<'_>,
) -> reqwest::RequestBuilder {
    match opts.auth_scheme {
        crate::domain::ApiAuthScheme::XApiKey => {
            req = req.header("x-api-key", token);
            if protocol == WireProtocolKind::AnthropicMessages {
                req = req.header("anthropic-version", "2023-06-01");
            }
            req
        }
        crate::domain::ApiAuthScheme::CustomHeader => {
            let hdr = opts
                .auth_header_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Authorization");
            if hdr.eq_ignore_ascii_case("authorization") {
                req.bearer_auth(token)
            } else {
                req = req.header(hdr, token);
                if protocol == WireProtocolKind::AnthropicMessages {
                    req = req.header("anthropic-version", "2023-06-01");
                }
                req
            }
        }
        crate::domain::ApiAuthScheme::Bearer => {
            if opts.explicit_protocol.is_none() && protocol == WireProtocolKind::AnthropicMessages {
                req.header("x-api-key", token)
                    .header("anthropic-version", "2023-06-01")
            } else {
                req = req.bearer_auth(token);
                if protocol == WireProtocolKind::AnthropicMessages {
                    req = req.header("anthropic-version", "2023-06-01");
                }
                req
            }
        }
    }
}

/// 以流式（SSE）方式向上游发起「与客户端同协议」的请求，返回未读取 body 的响应，
/// 供调用方在首字节前完成状态判定后直接透传给客户端。
/// 无注册 transport 时是否允许回退到标准 HTTP 转发。
///
/// 仅 API 厂商账号（`api_*`）与标准 API Key 兜底没有插件传输层，
/// 其余工具（尤其是外部 Egress 插件）缺失 transport 时必须 fail-closed，
/// 不能静默把流量/凭据发往默认的 `api.openai.com`。
fn standard_http_fallback_allowed(tool_id: &str) -> bool {
    crate::domain::is_api_provider_tool_id(tool_id) || tool_id == "custom_api_key"
}

async fn send_upstream_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
) -> Result<reqwest::Response, String> {
    if !crate::plugins::registry::global_is_plugin_enabled(&member.tool_id) {
        return Err(format!(
            "Egress channel {} is disabled; request rejected",
            member.tool_id
        ));
    }
    if let Some(transport) = crate::plugins::registry::global_egress_transport(&member.tool_id) {
        return transport
            .send_stream_with_patch(member, cred, ir_req, upstream_model, auth_patch_tx)
            .await;
    }
    if !standard_http_fallback_allowed(&member.tool_id) {
        return Err(format!(
            "Egress plugin {} provides no usable transport; request rejected (reinstall or enable the plugin)",
            member.tool_id
        ));
    }
    send_standard_http_stream(
        member,
        cred,
        ir_req,
        upstream_model,
        StandardHttpOptions::default_with_base("https://api.openai.com"),
    )
    .await
}

pub(crate) async fn send_standard_http_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    opts: StandardHttpOptions<'_>,
) -> Result<reqwest::Response, String> {
    let client = limited_redirect_streaming_http_client();
    let (_, bare) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare);
    let (base_url, token, extra_headers, cred_extra_headers) =
        resolve_standard_http_auth(member, cred, &opts)?;
    let protocol = opts
        .explicit_protocol
        .unwrap_or_else(|| upstream_model_protocol(&member.tool_id, &wire_model));
    let constraints =
        crate::plugins::registry::global_egress_profile(&member.tool_id).map(|p| p.constraints);
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(ir_req.thinking, &member.tool_id, protocol, max_output);
    let url = crate::domain::build_upstream_endpoint(&base_url, protocol);
    let body = match protocol {
        WireProtocolKind::AnthropicMessages => {
            to_upstream_anthropic_body(ir_req, &wire_model, true, thinking.anthropic_budget)
        }
        WireProtocolKind::OpenaiResponses => to_upstream_openai_responses_body(
            ir_req,
            &wire_model,
            true,
            constraints.as_ref(),
            thinking.responses_effort,
        ),
        WireProtocolKind::OpenaiChat => {
            to_upstream_openai_chat_body(ir_req, &wire_model, true, thinking.chat_effort)
        }
    };
    let mut req = client
        .post(&url)
        .json(&body)
        .header("Accept", "text/event-stream");
    req = apply_standard_http_auth(req, protocol, &token, &opts);
    for (k, v) in opts.plugin_headers {
        if !k.trim().is_empty() && !v.trim().is_empty() && !is_denied_custom_header(k) {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    // 厂商级 extra_headers（plugin_headers）与凭据级 extra_headers_json 可能是
    // 同一份配置（两路下发）：同名头去重，避免 reqwest append 语义出现重复值
    for (k, v) in &cred_extra_headers {
        if opts
            .plugin_headers
            .iter()
            .any(|(pk, _)| pk.eq_ignore_ascii_case(k))
        {
            continue;
        }
        req = req.header(k.as_str(), v.as_str());
    }
    for (k, v) in &extra_headers {
        req = req.header(*k, v);
    }
    send_with_head_timeout(req, "").await
}

pub(crate) async fn send_minimax_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<reqwest::Response, String> {
    let client = streaming_http_client();
    let (_, bare) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare);
    let (base_url, token, extra_headers) = resolve_upstream_auth_with_default(
        member,
        cred,
        "https://agent.minimax.cn/mavis/api/v1/llm",
    )?;
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v1/messages");
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(
        ir_req.thinking,
        &member.tool_id,
        WireProtocolKind::AnthropicMessages,
        max_output,
    );
    let body = to_upstream_anthropic_body(ir_req, &wire_model, true, thinking.anthropic_budget);
    let mut req = client
        .post(&url)
        .json(&body)
        .header("Accept", "text/event-stream")
        .bearer_auth(&token)
        .header("x-api-key", "minimax-agent")
        .header("anthropic-version", "2023-06-01")
        .header("X-Mavis-Session-Id", Uuid::new_v4().to_string());
    for (k, v) in &extra_headers {
        req = req.header(*k, v);
    }
    send_with_head_timeout(req, "").await
}

/// 码道 CodeArts 的对话上游。
///
/// 协议依据 magpie 的 `opencode-codearts-auth`：`POST {snap-access}/api/v2/chat/completions`，
/// OpenAI 兼容，**上游始终流式**（码道只对流式计费），鉴权用 SDK-HMAC-SHA256
/// 对「含请求体哈希」的规范请求签名。会话用 `x-ot-session-id` 区分，每账号 3 个并发。
pub(crate) async fn send_codearts_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::codearts::CodeArtsAdapter;

    let thinking = plan_thinking(
        ir_req.thinking,
        "codearts",
        WireProtocolKind::OpenaiChat,
        None,
    );
    let mut body = to_upstream_openai_chat_body(ir_req, wire_model, true, None);
    // 码道把思考单独放在 reasoning_content，不开 thinking 就拿不到。
    // 显式 Off 时省略该字段；其余情况保持原有“默认开启”。
    if thinking.codearts_enabled != Some(false) && body.get("thinking").is_none() {
        body["thinking"] = serde_json::json!({ "type": "enabled" });
    }
    // 输出预算上限 65536（上游硬限制，超了会被拒）
    if let Some(max) = body.get("max_tokens").and_then(Value::as_u64) {
        if max > 65536 {
            body["max_tokens"] = serde_json::json!(65536u64);
        }
    }
    let body_bytes = serde_json::to_vec(&body)
        .map_err(|e| format!("ERR_GATEWAY_CODEARTS_SERIALIZE_FAILED|{e}"))?;
    let bases = CodeArtsAdapter::snap_base_urls(cred);
    let mut last_err = String::new();

    for base in bases {
        let url = format!("{base}/api/v2/chat/completions");
        let signed = CodeArtsAdapter::signed_request_headers(cred, "POST", &url, &body_bytes)?;

        let mut req = client
            .post(&url)
            .header("Accept", "text/event-stream")
            // 每账号一个稳定会话 id，避免同一账号被码道当成 3 个不同会话
            .header("x-ot-session-id", member.account_id.clone())
            .body(body_bytes.clone());
        for (k, v) in signed {
            req = req.header(k, v);
        }
        match tokio::time::timeout(SSE_RESPONSE_HEAD_TIMEOUT, req.send()).await {
            Ok(Ok(resp)) => return Ok(resp),
            Ok(Err(e)) => {
                last_err = format!(
                    "ERR_GATEWAY_CODEARTS_REQUEST_FAILED|{}",
                    format_reqwest_error_chain(e)
                );
            }
            Err(_) => {
                last_err = "ERR_GATEWAY_CODEARTS_HEADER_TIMEOUT_180".to_string();
            }
        }
    }

    Err(last_err)
}

/// Trae 的 `llm_utils_chat` 请求体。
///
/// 两条容易踩空的约定（协议依据 magpie 的 `opencode-trae-auth`）：
/// - `content` 必须是「内容块数组」（`LLMRawMessageContent`）：传字符串会触发 Go 反序列化
///   错误，只给 `text` 字段则被服务端判 4001 参数非法；
/// - `tools[].function.parameters` 必须是 **JSON 字符串**，传对象会被判 4001。
///
/// 工具回合也必须按 Trae 的原生形状回灌：assistant 带 `tool_calls`
/// （`function_call.{name,arguments}`），tool 回合带 `tool_call_id`。少了它们，上游认不出
/// 「这条结果是哪一次调用」，模型只能在正文里把调用写出来——那正是 DSML 乱码的来源。
/// 由会话 key 派生**稳定**、UUID 形态的 Trae `session_id`：同一对话多轮得到同一个值，
/// 使 Trae 把它们当作同一会话（保留上下文与工具链）。用 SHA-256 前 16 字节拼成 UUID 文本，
/// 设置版本位为 4，仅借用 UUID 形态，非随机。
fn stable_session_uuid(session_key: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"qwitch-trae-session|");
    hasher.update(session_key.as_bytes());
    let d = hasher.finalize();
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    // 版本位 4 / variant 位，保证形态合法
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn build_trae_body_with_route(ir_req: &IrRequest, route: &TraeRouteMeta) -> Result<Value, String> {
    let openai_body = to_upstream_openai_chat_body(ir_req, &route.config_name, true, None);
    let tools: Vec<Value> = openai_body
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let tool_choice = openai_body.get("tool_choice").cloned();
    // tool_choice:"none" 时上游不再看工具声明，历史调用也退回文本形态
    let native =
        !tools.is_empty() && !matches!(tool_choice.as_ref().and_then(Value::as_str), Some("none"));

    let mut messages: Vec<Value> = Vec::new();
    if let Some(arr) = openai_body.get("messages").and_then(Value::as_array) {
        for m in arr {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user");
            let mut text = trae_message_text(m);
            match role {
                "assistant" => {
                    let raw_calls = m
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if raw_calls.is_empty() {
                        messages.push(json!({ "role": role, "content": trae_text_blocks(&text) }));
                        continue;
                    }
                    if native {
                        let calls: Vec<Value> =
                            raw_calls.iter().filter_map(trae_call_entry).collect();
                        if !calls.is_empty() {
                            messages.push(json!({
                                "role": "assistant",
                                "content": if text.is_empty() {
                                    Value::Null
                                } else {
                                    trae_text_blocks(&text)
                                },
                                "tool_calls": calls,
                            }));
                            continue;
                        }
                    }
                    // 没有原生工具通道时，把历史调用写成文本，模型才知道自己调过什么
                    for c in &raw_calls {
                        if let Some(line) = trae_text_call_line(c) {
                            text.push('\n');
                            text.push_str(&line);
                        }
                    }
                    messages.push(json!({ "role": role, "content": trae_text_blocks(&text) }));
                }
                "tool" => {
                    let id = m.get("tool_call_id").and_then(Value::as_str).unwrap_or("");
                    if native && !id.is_empty() {
                        // Trae 拒绝没有正文的结果回合（4027：调用读作未应答）
                        let text = if text.is_empty() {
                            "(no output)".to_string()
                        } else {
                            text
                        };
                        messages.push(json!({
                            "role": "tool",
                            "tool_call_id": id,
                            "content": trae_text_blocks(&text),
                        }));
                    } else {
                        let id = if id.is_empty() { "?" } else { id };
                        let text = format!("Result of the tool (call {id}):\n{text}");
                        messages
                            .push(json!({ "role": "user", "content": trae_text_blocks(&text) }));
                    }
                }
                _ => messages.push(json!({ "role": role, "content": trae_text_blocks(&text) })),
            }
        }
    }
    if messages.is_empty() {
        return Err("Trae request body is empty (no valid conversation messages)".to_string());
    }
    // Trae 不接受两条同角色消息相邻（agent 常产生「我先看一下」+ 紧接着的调用、或多段
    // assistant 轮）。按 Trae 自己的做法折叠：连续 assistant 合并正文并拼接 tool_calls，
    // 连续 user 合并正文；tool 回合自成一条、不与任何消息合并。不合并时上游可能错位解析、
    // 工具链断裂。
    let messages = merge_trae_consecutive_roles(messages);

    // session_id 必须**同一对话的多轮保持一致**：Trae 按请求携带的 session 计数会话，
    // 一次用户发送里跨多步（回传 tool 结果、重试、另一函数作答）算同一会话；若每轮换新
    // UUID，Trae 会把每轮当成全新对话、丢掉上下文，多轮 Agent 任务会退化成「回个短句、
    // 不干活」。这里用会话 key 的稳定哈希生成 UUID 形态的 session_id；无会话 key 时回退随机。
    let session_id = match ir_req
        .session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(sk) => stable_session_uuid(sk),
        None => {
            // 客户端没带会话标识时只能回退随机：Trae 会把每轮当新会话，多轮 Agent 任务会
            // 退化成「回个短句、不干活」。这里不猜内容哈希兜底（会把两段无关对话串成同一
            // 会话，风险更大），只留痕便于定位是哪个客户端没带会话头。
            eprintln!(
                "Qwitch Trae 请求缺少会话标识（x-conversation-id / x-session-id），session_id 回退随机，多轮上下文可能丢失（model={}）",
                ir_req.model
            );
            Uuid::new_v4().to_string()
        }
    };
    let mut body = json!({
        "messages": messages,
        "function": "chat_v3",
        "config_name": route.config_name,
        "model": route.config_name,
        "stream": true,
        "request_id": Uuid::new_v4().to_string(),
        "session_id": session_id,
    });

    if let Some(model_name) = route
        .model_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["model_name"] = json!(model_name);
    }
    // Trae 只接受模型 `reasoning_effort_config` 声明过的档位；未声明/未指定时保持默认。
    if let Some(effort) = ir_req
        .thinking
        .and_then(|mode| reasoning::trae_reasoning_effort(mode, &route.reasoning_levels))
    {
        body["reasoning_effort"] = json!(effort);
    }
    let most_out = route.max_output_tokens.filter(|&n| n > 0);
    // Trae 的 `llm_utils_chat` 在请求未带 max_tokens 时会把同一模型的回复**砍在 2000
    // 输出 token**（magpie/opencode-trae-auth index.mjs 真实抓包注释：enterprise 席位
    // "every reply stopped at exactly 2000 output tokens"）。Agent 场景常不显式给
    // max_tokens，若不兜底，模型会在 2000 token 处突兀停住，表现为「回复很短、任务没做完」。
    // 因此这里**始终**下发 max_tokens：显式值按模型上限收敛，否则用模型上限，再否则给
    // 一个足够大的安全默认，避免 2000 截断。
    const TRAE_DEFAULT_MAX_TOKENS: u64 = 8192;
    let effective_max = if let Some(asked) = ir_req.max_tokens.filter(|&n| n > 0) {
        most_out.map(|m| asked.min(m)).unwrap_or(asked)
    } else if let Some(most) = most_out {
        most
    } else {
        // 元数据缺 max_output_tokens 时退回安全默认值；但仍按 context_window 收敛，
        // 避免小窗口模型收到超过其上下文上限的 max_tokens 而直接 400。
        route
            .context_window
            .map(|win| TRAE_DEFAULT_MAX_TOKENS.min((win / 2).max(512)))
            .unwrap_or(TRAE_DEFAULT_MAX_TOKENS)
    };
    body["max_tokens"] = json!(effective_max);
    if route.is_max {
        if let Some(win) = route.context_window.filter(|&w| w > 0) {
            let out_budget = body.get("max_tokens").and_then(Value::as_u64).unwrap_or(0);
            let prompt_max = win.saturating_sub(out_budget);
            body["user_message_context"] = json!({
                "model_info": {
                    "prompt_max_tokens": prompt_max
                }
            });
        }
    }
    if let Some(t) = ir_req.temperature {
        body["temperature"] = json!(t);
    }
    if native {
        let wire_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                let f = t.get("function").filter(|v| v.is_object()).unwrap_or(t);
                let name = f.get("name").cloned().unwrap_or(Value::Null);
                let description = f.get("description").cloned().unwrap_or(json!(""));
                let parameters = f.get("parameters").cloned().unwrap_or_else(|| json!({}));
                let parameters = if parameters.is_string() {
                    parameters
                } else {
                    json!(parameters.to_string())
                };
                json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": description,
                        "parameters": parameters,
                    }
                })
            })
            .collect();
        body["tools"] = Value::Array(wire_tools);
        if let Some(choice) = tool_choice {
            body["tool_choice"] = trae_tool_choice(&choice);
        }
    }
    Ok(body)
}

#[cfg(test)]
fn build_trae_body(ir_req: &IrRequest, wire_model: &str) -> Result<Value, String> {
    build_trae_body_with_route(
        ir_req,
        &TraeRouteMeta {
            config_name: wire_model.to_string(),
            ..Default::default()
        },
    )
}

/// 提取 Trae 文本内容块；非文本块（图片/音频/附件）用占位符保留，
/// 避免多模态输入被静默丢弃后模型对「看不见的附件」胡答。
fn trae_part_text(part: &Value) -> Option<String> {
    if let Some(text) = part.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    match part.get("type").and_then(Value::as_str) {
        Some("image_url") | Some("image") => Some("[图片]".to_string()),
        Some("input_audio") | Some("audio") => Some("[音频]".to_string()),
        Some("file") => Some("[附件]".to_string()),
        _ => None,
    }
}

fn trae_message_text(m: &Value) -> String {
    match m.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(trae_part_text)
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// 构造 Trae 的文本内容块数组：`[{ "type": "text", "text": ... }]`。
/// 带 `type` 是 Trae `LLMRawMessageContent` 的规范形态（参考 magpie 抓包实现），
/// 工具轮/tool 回合缺 `type` 更易被服务端读成异常。
fn trae_text_blocks(text: &str) -> Value {
    json!([{ "type": "text", "text": text }])
}

/// 折叠 Trae 请求里**连续同角色**的消息：Trae 不接受两条同角色消息相邻。
/// - 连续 `assistant`：正文以空行拼接，`tool_calls` 追加到同一列表（保留各自的 function_call）；
/// - 连续 `user`：正文以空行拼接；
/// - `tool` 回合自成一条，绝不与相邻消息合并（工具结果必须紧随其调用、不可被打断）；
/// - `system` 不参与合并。
fn merge_trae_consecutive_roles(messages: Vec<Value>) -> Vec<Value> {
    fn blocks_text(v: &Value) -> String {
        match v.get("content") {
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(trae_part_text)
                .collect::<Vec<_>>()
                .join("\n\n"),
            Some(Value::String(s)) => s.clone(),
            _ => String::new(),
        }
    }
    let mut out: Vec<Value> = Vec::new();
    for m in messages {
        let role = m
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mergeable = role == "assistant" || role == "user";
        if mergeable {
            if let Some(last) = out.last_mut() {
                let last_role = last.get("role").and_then(Value::as_str).unwrap_or("");
                if last_role == role {
                    // 合并正文
                    let merged_text = {
                        let lt = blocks_text(last);
                        let mt = blocks_text(&m);
                        match (lt.is_empty(), mt.is_empty()) {
                            (true, true) => String::new(),
                            (true, false) => mt,
                            (false, true) => lt,
                            (false, false) => format!("{lt}\n\n{mt}"),
                        }
                    };
                    // 合并 tool_calls（仅 assistant 会有）
                    let mut merged_calls: Vec<Value> = last
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    if let Some(mc) = m.get("tool_calls").and_then(Value::as_array) {
                        merged_calls.extend(mc.iter().cloned());
                    }
                    let content = if merged_text.is_empty() && !merged_calls.is_empty() {
                        Value::Null
                    } else {
                        trae_text_blocks(&merged_text)
                    };
                    let mut obj = json!({ "role": role, "content": content });
                    if !merged_calls.is_empty() {
                        obj["tool_calls"] = Value::Array(merged_calls);
                    }
                    *last = obj;
                    continue;
                }
            }
        }
        out.push(m);
    }
    out
}

/// 一条历史 `tool_calls[*]` 转成 Trae 的回合条目。
fn trae_call_entry(c: &Value) -> Option<Value> {
    let name = c
        .pointer("/function/name")
        .or_else(|| c.pointer("/function_call/name"))
        .and_then(Value::as_str)?;
    let args = c
        .pointer("/function/arguments")
        .or_else(|| c.pointer("/function_call/arguments"))
        .cloned()
        .unwrap_or_else(|| json!("{}"));
    let args = match args {
        Value::String(s) => s,
        v => v.to_string(),
    };
    let id = c
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]));
    Some(json!({
        "id": id,
        "type": "function",
        "function_call": { "name": name, "arguments": args },
    }))
}

/// 无原生工具通道时，把一条调用写成 `<tool_call>` 文本（Trae 系客户端惯用形态）。
fn trae_text_call_line(c: &Value) -> Option<String> {
    let name = c.pointer("/function/name").and_then(Value::as_str)?;
    let args = match c
        .pointer("/function/arguments")
        .cloned()
        .unwrap_or_else(|| json!("{}"))
    {
        Value::String(s) => serde_json::from_str::<Value>(&s).unwrap_or(json!(s)),
        v => v,
    };
    Some(format!(
        "<tool_call>{}</tool_call>",
        json!({ "name": name, "arguments": args })
    ))
}

fn trae_tool_choice(choice: &Value) -> Value {
    match choice {
        Value::String(s) => json!(s),
        Value::Object(_) => choice
            .pointer("/function/name")
            .or_else(|| choice.get("name"))
            .and_then(Value::as_str)
            .map(|n| json!(n))
            .unwrap_or_else(|| json!("auto")),
        _ => json!("auto"),
    }
}

/// 「只思考、没作答」时追问的一句话。
///
/// 措辞对齐参考实现（magpie `opencode-trae-auth` 的 `THINK_ON`）：明确告诉模型上一轮是
/// 在思考里耗尽/中断的，要求别再从头推理，直接给正文或发调用——否则它很可能把同一段
/// 思考再写一遍，又得到一轮空回答。
const TRAE_THINK_ON: &str = "Your previous reply ended while you were still reasoning, before any answer was written. Do not start the reasoning over: keep what is left of it short, then write the answer or make the tool call directly.";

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

async fn send_trae_stream_buffered(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::trae::TraeAdapter;

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let host = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://trae-api-cn.mchost.guru".to_string(),
    )?;
    let host = host.trim_end_matches('/').to_string();
    let identity = TraeAdapter::chat_request_identity(cred, &token);

    // 对话消息：Trae 要求 [{role, content: [{text:string}, ...]}]——content 必须是
    // 「内容块数组」（LLMRawMessageContent），string 会触发 Go 反序列化错误，而
    // 用 text 字段则被服务端判为 4001 参数非法。
    let route = resolve_trae_route_meta(&member.tool_id, wire_model);
    let body = build_trae_body_with_route(ir_req, &route)?;

    let app_version = if identity.app_version.trim().is_empty() {
        "0.1.69".to_string()
    } else {
        identity.app_version.clone()
    };
    let device_id = identity.device_id.clone();
    let uid = identity.uid.clone();

    let url = format!("{host}/api/agent/v3/llm_utils_chat");
    // 头一整套每次都得带齐，所以做成可复用的构造器（空回合追问要再发一次）
    let build = |body: &Value| {
        let mut req = client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("Authorization", format!("Cloud-IDE-JWT {token}"))
            .header("X-Cloudide-Token", &token)
            .header("x-ide-token", &token)
            .header("x-app-id", "6eefa01c-1036-4c7e-9ca5-d891f63bfcd8")
            .header("x-app-version", &app_version)
            .header("x-app-version-code", "20260917")
            .header("x-ide-version", &app_version)
            .header("x-ide-version-code", "20260917")
            .header("x-ide-version-type", "stable")
            .header("x-device-type", "windows")
            .header("x-os-version", "Windows 10")
            .header("x-system-type", "Windows")
            .header("x-device-cpu", "AMD")
            .header("x-request-id", Uuid::new_v4().to_string())
            .json(body);
        if !device_id.trim().is_empty() {
            req = req
                .header("x-device-id", &device_id)
                .header("x-machine-id", &device_id);
        }
        if !uid.trim().is_empty() {
            req = req.header("x-uid", &uid);
        }
        req
    };

    let resp = send_with_head_timeout(build(&body), "Trae ").await?;
    let status = resp.status();
    let raw = read_bounded_response_text(resp, "Trae").await?;
    // 排障开关：Trae 的 token_usage 事件字段名一直没定死（用量恒记 0），
    // 需要时设 `QWITCH_TRACE_TRAE_RAW=/tmp/trae.sse` 落一份原始 SSE 看清楚。
    // 注意：该文件含完整对话内容，只在本地排障时开。
    if let Some(path) = std::env::var_os("QWITCH_TRACE_TRAE_RAW") {
        if !path.is_empty() {
            let _ = std::fs::write(std::path::PathBuf::from(path), raw.as_bytes());
        }
    }

    // 若 HTTP 非 2xx 或首个有效事件是 event:error，则合成一个非 2xx 响应喂给上层的失败分支
    if let Some((code, msg)) = trae_first_error(status.as_u16(), &raw) {
        let http_status = match code.as_deref() {
            Some("429") | Some("4290") => reqwest::StatusCode::TOO_MANY_REQUESTS,
            Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
            _ => {
                if status.is_success() {
                    reqwest::StatusCode::BAD_REQUEST
                } else {
                    status
                }
            }
        };
        let body_bytes = serde_json::to_vec(&json!({
            "error": { "message": msg, "code": code, "type": "trae_error" }
        }))
        .unwrap_or_default();
        return Ok(synthetic_response(
            http_status,
            "application/json",
            body_bytes,
        ));
    }

    // `tool_choice:"none"` 时不做任何反解：客户端已明确要求不要调用工具
    let tool_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let mut turn = parse_trae_sse(&raw);
    // 空回合兜底：模型只思考、没写正文也没发调用就收尾。客户端会判 EMPTY_RESPONSE 并
    // 退避重试，但它要重发整段（Agent 场景 16k+）上下文；在网关内追问一次更省，
    // 且能保住已有的思考，不让这一轮白烧。追问只有一次，再空就照实交回给客户端。
    if turn.is_empty(&tool_names) {
        let mut retry_body = body.clone();
        // request_id 每请求唯一，重发必须换新的（session_id 保持不变，仍是同一对话）
        retry_body["request_id"] = json!(Uuid::new_v4().to_string());
        if let Some(msgs) = retry_body.get_mut("messages").and_then(Value::as_array_mut) {
            msgs.push(json!({
                "role": "user",
                "content": trae_text_blocks(TRAE_THINK_ON),
            }));
            // Trae 不接受相邻同角色消息，合并规则与正常请求一致
            let merged = merge_trae_consecutive_roles(std::mem::take(msgs));
            *msgs = merged;
        }
        if let Ok(resp) = send_with_head_timeout(build(&retry_body), "Trae ").await {
            if resp.status().is_success() {
                if let Ok(next_raw) = read_bounded_response_text(resp, "Trae").await {
                    if trae_first_error(200, &next_raw).is_none() {
                        turn.absorb(parse_trae_sse(&next_raw));
                    }
                }
            }
        }
    }

    // 正常：把 Trae 原生 SSE 转成 OpenAI chat.completion.chunk SSE 字节
    if !turn.terminated {
        // 上游没给终止事件（done / [DONE] / 显式 finish_reason）就断了：这一轮是截断的。
        // 照旧发 finish_reason:"stop" 会让客户端把半截回复当完整回合写进会话历史。
        // 按 OpenAI 语义改成 "length"，客户端会按「被截断」处理（续写或重试）。
        eprintln!(
            "Qwitch Trae 上游流缺少终止事件，按截断处理（finish_reason=length，model={}）",
            ir_req.model
        );
        turn.finish_reason = "length".to_string();
    }
    let openai_sse = render_trae_turn(turn, &ir_req.model, &tool_names);
    Ok(synthetic_response(
        reqwest::StatusCode::OK,
        "text/event-stream; charset=utf-8",
        openai_sse.into_bytes(),
    ))
}

/// Trae CN 对话上游：IDE agent 私有协议 `POST {host}/api/agent/v3/llm_utils_chat`。
///
/// 协议依据 magpie 的 `opencode-trae-auth`：
/// - 鉴权头 `Authorization: Cloud-IDE-JWT {token}`，另需 `x-app-id`、`x-device-id`、
///   `x-uid`、`x-app-version(-code)`、`x-ide-version(-code)(-type)`、`x-device-*`、
///   `x-system-type` 等一整套 IDE 头（缺 `x-app-version-code` 会报
///   `binding: expr_path=app_version_code`）；
/// - 请求体 `{messages:[{role,content:[{text}],tool_calls?}], function:"chat_v3", config_name,
///   model, stream:true, request_id, session_id, tools?}`，其中 `tools[].function.parameters`
///   必须是 JSON **字符串**；
/// - 响应是 Trae 原生 SSE（`event:output/delta/token_usage/done/error`），且**即便出错也返回
///   HTTP 200 + `event:error`**。因此这里先预读首帧：遇错误事件即合成一个非 2xx 响应交给
///   上层的 429/鉴权/HttpError 分支处理；正常则把原生 SSE **逐帧**转成 OpenAI
///   `chat.completion.chunk` 下发（正文按上游增量逐块到达，客户端不用干等整轮生成完）。
pub(crate) async fn send_trae_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::trae::TraeAdapter;

    if !priv_streaming_enabled() {
        return send_trae_stream_buffered(client, member, cred, ir_req, wire_model).await;
    }

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let host = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://trae-api-cn.mchost.guru".to_string(),
    )?;
    let host = host.trim_end_matches('/').to_string();
    let identity = TraeAdapter::chat_request_identity(cred, &token);

    // 对话消息：Trae 要求 [{role, content: [{text:string}, ...]}]——content 必须是
    // 「内容块数组」（LLMRawMessageContent），string 会触发 Go 反序列化错误，而
    // 用 text 字段则被服务端判为 4001 参数非法。
    let route = resolve_trae_route_meta(&member.tool_id, wire_model);
    let body = build_trae_body_with_route(ir_req, &route)?;

    let app_version = if identity.app_version.trim().is_empty() {
        "0.1.69".to_string()
    } else {
        identity.app_version.clone()
    };
    let device_id = identity.device_id.clone();
    let uid = identity.uid.clone();
    let url = format!("{host}/api/agent/v3/llm_utils_chat");

    // 首轮与「空回合追问」共用同一套请求构造：头必须完全一致（缺一个 IDE 头就被判
    // 参数非法），request_id 每次新建。
    let ctx = TraeRetryCtx {
        client: client.clone(),
        url,
        token,
        app_version,
        device_id,
        uid,
        body: body.clone(),
    };

    let mut resp = send_with_head_timeout(trae_request_builder(&ctx, &body), "Trae ").await?;
    let status = resp.status();
    if !status.is_success() {
        let raw = read_bounded_response_text(resp, "Trae").await?;
        return Ok(trae_error_response(status.as_u16(), None, raw.trim()));
    }

    // 预读首帧：Trae 出错也回 HTTP 200 + `event:error`，必须在发出响应头**之前**拦住，
    // 否则状态码改不了，上层的 429 / 鉴权 / 故障转移分支全都走不到。
    let mut reader = privstream::SseBlockReader::default();
    let peek = privstream::peek_upstream_stream(
        &mut resp,
        &mut reader,
        trae_block_error,
        trae_block_is_decisive,
    )
    .await?;
    if let Some((code, msg)) = peek.error {
        return Ok(trae_error_response(status.as_u16(), code, &msg));
    }
    if peek.eof {
        // 上游可能回一个非 SSE 的纯 JSON 错误体（HTTP 200）
        let plain: String = reader.pending().iter().cloned().collect();
        if let Some((code, msg)) = trae_plain_json_error(&plain) {
            return Ok(trae_error_response(status.as_u16(), code, &msg));
        }
    }

    // `tool_choice:"none"` 时不做任何反解：客户端已明确要求不要调用工具
    let tool_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let writer = privstream::TraeStreamWriter::new(&ir_req.model, tool_names);
    let (sink, rx) = privstream::sse_channel();
    // 排障开关：Trae 的 token_usage 事件字段名一直没定死（用量恒记 0），
    // 需要时设 `QWITCH_TRACE_TRAE_RAW=/tmp/trae.sse` 落一份原始 SSE 看清楚。
    // 注意：该文件含完整对话内容，只在本地排障时开。
    let trace_path = std::env::var_os("QWITCH_TRACE_TRAE_RAW")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from);
    tokio::spawn(privstream::run_trae_stream(
        resp,
        reader,
        writer,
        sink,
        Some(ctx),
        trace_path,
    ));
    privstream::sse_response(rx)
}

/// Trae 追问一次所需的上下文（重发请求必须带同一套 IDE 头）。
pub(crate) struct TraeRetryCtx {
    pub(crate) client: reqwest::Client,
    pub(crate) url: String,
    pub(crate) token: String,
    pub(crate) app_version: String,
    pub(crate) device_id: String,
    pub(crate) uid: String,
    pub(crate) body: Value,
}

/// 构造一次 Trae 对话请求（首轮与「空回合追问」共用，保证头一致）。
pub(crate) fn trae_request_builder(ctx: &TraeRetryCtx, body: &Value) -> reqwest::RequestBuilder {
    let mut req = ctx
        .client
        .post(&ctx.url)
        .header("Content-Type", "application/json")
        .header("Accept", "text/event-stream")
        .header("Authorization", format!("Cloud-IDE-JWT {}", ctx.token))
        .header("X-Cloudide-Token", &ctx.token)
        .header("x-ide-token", &ctx.token)
        .header("x-app-id", "6eefa01c-1036-4c7e-9ca5-d891f63bfcd8")
        .header("x-app-version", &ctx.app_version)
        .header("x-app-version-code", "20260917")
        .header("x-ide-version", &ctx.app_version)
        .header("x-ide-version-code", "20260917")
        .header("x-ide-version-type", "stable")
        .header("x-device-type", "windows")
        .header("os-version", "Windows 10")
        .header("x-system-type", "Windows")
        .header("x-device-cpu", "AMD")
        .header("x-request-id", Uuid::new_v4().to_string())
        .json(body);
    if !ctx.device_id.trim().is_empty() {
        req = req
            .header("x-device-id", &ctx.device_id)
            .header("x-machine-id", &ctx.device_id);
    }
    if !ctx.uid.trim().is_empty() {
        req = req.header("x-uid", &ctx.uid);
    }
    req
}

/// 把 Trae 的错误合成为一个非 2xx 响应，交给上层的 429 / 鉴权 / HttpError 分支处理。
fn trae_error_response(status: u16, code: Option<String>, msg: &str) -> reqwest::Response {
    let http_status = match code.as_deref() {
        Some("429") | Some("4290") => reqwest::StatusCode::TOO_MANY_REQUESTS,
        Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
        _ => {
            if (200..300).contains(&status) {
                reqwest::StatusCode::BAD_REQUEST
            } else {
                reqwest::StatusCode::from_u16(status).unwrap_or(reqwest::StatusCode::BAD_GATEWAY)
            }
        }
    };
    let body_bytes = serde_json::to_vec(&json!({
        "error": { "message": msg, "code": code, "type": "trae_error" }
    }))
    .unwrap_or_default();
    synthetic_response(http_status, "application/json", body_bytes)
}

/// 非 SSE 的纯 JSON 错误响应（如网关返回 HTTP 200 但 body 是
/// `{"code":105,"message":"..."}` 或 `{"error":{...}}`）。
fn trae_plain_json_error(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return None;
    };
    if !(v.get("error").is_some()
        || (v.get("code").is_some() && v.get("message").is_some() && v.get("content").is_none()))
    {
        return None;
    }
    let code = v.get("code").or_else(|| v.pointer("/error/code")).map(|c| {
        c.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| c.to_string())
    });
    let msg = v
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| v.get("message").and_then(Value::as_str))
        .unwrap_or("Trae 返回错误")
        .to_string();
    Some((code, msg))
}

/// Qoder CN 对话上游：COSY 签名私有协议 `/algo/api/v2/service/pro/sse/agent_chat_generation`。
///
/// - 请求体是 `encodeBody(JSON)`（打乱 base64 + 首尾三分之一互换）；
/// - 鉴权 `Authorization: Bearer COSY.{payload}.{sig}`，`Cosy-Key` 包裹 AES 密钥；
/// - 响应 SSE 每帧 `data: {statusCodeValue, body:"<OpenAI chunk JSON 字符串>"}`。
///
/// 这里先预读首帧：`statusCodeValue != 200` 或帧内 error 即合成非 2xx 交给上层失败分支；
/// 正常则把内层 chunk **逐帧**还原成 OpenAI SSE 下发（正文按上游增量逐块到达）。
async fn send_qoder_stream_buffered(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::qoder_cosy;

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let api = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://gateway.qoder.com.cn".to_string(),
    )?;
    let api = api.trim_end_matches('/').to_string();

    // machine_id / 身份信息从凭据里取
    let (machine_id, disp_name, disp_email) = extract_qoder_identity(cred);

    let model_key = wire_model;
    let model_source = "system";
    let display_name = model_key;

    let thinking = plan_thinking(
        ir_req.thinking,
        "qoder_cn",
        WireProtocolKind::OpenaiChat,
        None,
    );
    let plaintext = qoder_cosy::build_qoder_body(
        ir_req,
        model_key,
        model_source,
        display_name,
        200_000,
        thinking.qoder_enabled,
        thinking.qoder_effort,
    );
    let wire_body = qoder_cosy::encode_body(&plaintext.to_string());

    let url = format!("{api}{}", qoder_cosy::CHAT_PATH);
    let headers = qoder_cosy::cosy_headers(
        &url,
        &cred.uid,
        disp_name.as_deref().unwrap_or(""),
        disp_email.as_deref().unwrap_or(""),
        &token,
        &machine_id,
        &wire_body,
        true,
        Some(model_key),
        Some(model_source),
    )?;

    let mut req = client.post(&url).body(wire_body);
    for (k, v) in headers {
        req = req.header(k, v);
    }

    let resp = send_with_head_timeout(req, "Qoder ").await?;
    let status = resp.status();
    let raw = read_bounded_response_text(resp, "Qoder").await?;

    // 先判定是否整体失败（HTTP 非 2xx，或 SSE 帧里 statusCodeValue != 200 / 帧内 error）
    if let Some((code, msg)) = qoder_first_error(status.as_u16(), &raw) {
        let http_status = match code.as_deref() {
            Some("429") => reqwest::StatusCode::TOO_MANY_REQUESTS,
            Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
            // Qoder 登录过期 / 需要重新登录
            Some("105") => reqwest::StatusCode::UNAUTHORIZED,
            _ => {
                if status.is_success() {
                    reqwest::StatusCode::BAD_REQUEST
                } else {
                    status
                }
            }
        };
        let body_bytes = serde_json::to_vec(&json!({
            "error": { "message": msg, "code": code, "type": "qoder_error" }
        }))
        .unwrap_or_default();
        return Ok(synthetic_response(
            http_status,
            "application/json",
            body_bytes,
        ));
    }

    let qoder_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let openai_sse = qoder_sse_to_openai(&raw, &ir_req.model, &qoder_names);
    Ok(synthetic_response(
        reqwest::StatusCode::OK,
        "text/event-stream; charset=utf-8",
        openai_sse.into_bytes(),
    ))
}

pub(crate) async fn send_qoder_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    use crate::adapter::qoder_cosy;

    if !priv_streaming_enabled() {
        return send_qoder_stream_buffered(client, member, cred, ir_req, wire_model).await;
    }

    let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(cred);
    let token =
        token_opt.ok_or_else(|| format!("ERR_GATEWAY_ACCOUNT_MISSING_TOKEN|{}", member.label))?;
    let api = validate_custom_base_url(
        &member.label,
        custom_base,
        "https://gateway.qoder.com.cn".to_string(),
    )?;
    let api = api.trim_end_matches('/').to_string();

    // machine_id / 身份信息从凭据里取
    let (machine_id, disp_name, disp_email) = extract_qoder_identity(cred);

    let model_key = wire_model;
    let model_source = "system";
    let display_name = model_key;

    let thinking = plan_thinking(
        ir_req.thinking,
        "qoder_cn",
        WireProtocolKind::OpenaiChat,
        None,
    );
    let plaintext = qoder_cosy::build_qoder_body(
        ir_req,
        model_key,
        model_source,
        display_name,
        200_000,
        thinking.qoder_enabled,
        thinking.qoder_effort,
    );
    let wire_body = qoder_cosy::encode_body(&plaintext.to_string());

    let url = format!("{api}{}", qoder_cosy::CHAT_PATH);
    let headers = qoder_cosy::cosy_headers(
        &url,
        &cred.uid,
        disp_name.as_deref().unwrap_or(""),
        disp_email.as_deref().unwrap_or(""),
        &token,
        &machine_id,
        &wire_body,
        true,
        Some(model_key),
        Some(model_source),
    )?;

    let mut req = client.post(&url).body(wire_body);
    for (k, v) in headers {
        req = req.header(k, v);
    }

    let mut resp = send_with_head_timeout(req, "Qoder ").await?;
    let status = resp.status();
    if !status.is_success() {
        let raw = read_bounded_response_text(resp, "Qoder").await?;
        return Ok(qoder_error_response(status.as_u16(), None, raw.trim()));
    }

    // 预读首帧：Qoder 出错也回 HTTP 200（信封里 statusCodeValue != 200，或内层 chunk
    // 自带 error），必须在发出响应头**之前**拦住，否则状态码改不了。
    let mut reader = privstream::SseBlockReader::default();
    let peek = privstream::peek_upstream_stream(
        &mut resp,
        &mut reader,
        qoder_block_error,
        qoder_block_is_decisive,
    )
    .await?;
    if let Some((code, msg)) = peek.error {
        return Ok(qoder_error_response(status.as_u16(), code, &msg));
    }
    if peek.eof {
        // 上游可能回一个非 SSE 的纯 JSON 错误体（HTTP 200）
        let plain: String = reader.pending().iter().cloned().collect();
        if let Some((code, msg)) = qoder_plain_json_error(&plain) {
            return Ok(qoder_error_response(status.as_u16(), code, &msg));
        }
    }

    let qoder_names = if tool_calls_disabled(&ir_req.tool_choice) {
        Vec::new()
    } else {
        declared_tool_names(&ir_req.tools)
    };
    let writer = privstream::QoderStreamWriter::new(&ir_req.model, qoder_names);
    let (sink, rx) = privstream::sse_channel();
    tokio::spawn(privstream::run_qoder_stream(resp, reader, writer, sink));
    privstream::sse_response(rx)
}

/// 把 Qoder 的错误合成为一个非 2xx 响应，交给上层的 429 / 鉴权 / HttpError 分支处理。
fn qoder_error_response(status: u16, code: Option<String>, msg: &str) -> reqwest::Response {
    let http_status = match code.as_deref() {
        Some("429") => reqwest::StatusCode::TOO_MANY_REQUESTS,
        Some("401") | Some("403") => reqwest::StatusCode::UNAUTHORIZED,
        // Qoder 登录过期 / 需要重新登录
        Some("105") => reqwest::StatusCode::UNAUTHORIZED,
        _ => {
            if (200..300).contains(&status) {
                reqwest::StatusCode::BAD_REQUEST
            } else {
                reqwest::StatusCode::from_u16(status).unwrap_or(reqwest::StatusCode::BAD_GATEWAY)
            }
        }
    };
    let body_bytes = serde_json::to_vec(&json!({
        "error": { "message": msg, "code": code, "type": "qoder_error" }
    }))
    .unwrap_or_default();
    synthetic_response(http_status, "application/json", body_bytes)
}

/// 非 SSE 的纯 JSON 错误响应（HTTP 200 但 body 是 `{"code":105,"message":"..."}`）。
fn qoder_plain_json_error(raw: &str) -> Option<(Option<String>, String)> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return None;
    };
    let has_choices = v.get("choices").is_some_and(Value::is_array);
    if has_choices
        || !(v.get("error").is_some() || (v.get("code").is_some() && v.get("message").is_some()))
    {
        return None;
    }
    let code = v.get("code").or_else(|| v.pointer("/error/code")).map(|c| {
        c.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| c.to_string())
    });
    let msg = v
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| v.get("message").and_then(Value::as_str))
        .unwrap_or("Qoder 返回错误")
        .to_string();
    Some((code, msg))
}

/// 从 Qoder 凭据里取 (machine_id, display_name, display_email)。
fn extract_qoder_identity(cred: &CredentialEnvelope) -> (String, Option<String>, Option<String>) {
    let machine_id = match &cred.payload {
        CredentialPayload::Token { extra, .. } => extra
            .get("machine_id")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default(),
        CredentialPayload::LocalSnapshot { files } => files
            .get("auth.machine-id")
            .and_then(|b64| {
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, b64).ok()
            })
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default(),
        _ => String::new(),
    };
    (
        machine_id,
        cred.display_name.clone(),
        cred.display_email.clone(),
    )
}

/// 从 Qoder SSE 文本里提取首个错误。`status` 为 HTTP 状态码。
fn qoder_first_error(status: u16, raw: &str) -> Option<(Option<String>, String)> {
    if !(200..300).contains(&status) {
        let msg = raw.trim();
        let msg = if msg.is_empty() {
            format!("HTTP {status}")
        } else {
            msg.chars().take(512).collect()
        };
        return Some((Some(status.to_string()), msg));
    }
    for block in raw.replace("\r\n", "\n").split("\n\n") {
        if let Some(err) = qoder_block_error(block) {
            return Some(err);
        }
    }
    // 非 SSE 纯 JSON 错误响应（如网关返回 HTTP 200 但 body 为 {"code":105,"message":"..."} 或 {"error":{...}}）
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            let has_choices = v.get("choices").is_some_and(Value::is_array);
            if !has_choices
                && (v.get("error").is_some()
                    || (v.get("code").is_some() && v.get("message").is_some()))
            {
                let msg = v
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| v.get("message").and_then(Value::as_str))
                    .unwrap_or("Qoder 返回错误")
                    .to_string();
                let code = v.get("code").or_else(|| v.pointer("/error/code")).map(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| c.to_string())
                });
                return Some((code, msg));
            }
        }
    }
    None
}

/// 从一个 Qoder SSE 事件块里识别错误。
///
/// Qoder 的错误有两层：外层信封的 `statusCodeValue != 200`，以及内层 chunk 自己带的
/// `error` / `code`+`message`（且没有 choices）。逐帧路径要在发出响应头**之前**拦住
/// 错误，否则状态码改不了，客户端只能看到一个「成功但没内容」的响应。
fn qoder_block_error(block: &str) -> Option<(Option<String>, String)> {
    for line in block.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(env) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(sc) = env.get("statusCodeValue").and_then(Value::as_u64) {
            if sc != 200 {
                let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
                let msg = if inner.trim().is_empty() {
                    data.to_string()
                } else {
                    inner.chars().take(512).collect()
                };
                return Some((Some(sc.to_string()), msg));
            }
        }
        // 帧内 body 里带 error 且无 choices
        let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
        if let Ok(chunk) = serde_json::from_str::<Value>(inner.trim()) {
            let has_choices = chunk.get("choices").map(|c| c.is_array()).unwrap_or(false);
            if !has_choices
                && (chunk.get("error").is_some()
                    || (chunk.get("code").is_some() && chunk.get("message").is_some()))
            {
                let msg = chunk
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .or_else(|| chunk.get("message").and_then(Value::as_str))
                    .unwrap_or("Qoder 返回错误")
                    .to_string();
                let code = chunk
                    .get("code")
                    .or_else(|| chunk.pointer("/error/code"))
                    .map(|c| {
                        c.as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| c.to_string())
                    });
                return Some((code, msg));
            }
        }
    }
    None
}

/// 这个事件块是否「有内容或出错」：预读时据此判断能否开始下发。
fn qoder_block_is_decisive(block: &str) -> bool {
    for line in block.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        if data == "[DONE]" {
            return true;
        }
        let Ok(env) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if env
            .get("statusCodeValue")
            .and_then(Value::as_u64)
            .is_some_and(|sc| sc != 200)
        {
            return true;
        }
        let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
        let Ok(chunk) = serde_json::from_str::<Value>(inner.trim()) else {
            continue;
        };
        let has_choices = chunk.get("choices").map(|c| c.is_array()).unwrap_or(false);
        let is_error = !has_choices
            && (chunk.get("error").is_some()
                || (chunk.get("code").is_some() && chunk.get("message").is_some()));
        if is_error {
            return true;
        }
        if has_choices || chunk.get("usage").is_some() {
            return true;
        }
    }
    false
}

/// 把 Qoder SSE（外层信封包内层 OpenAI chunk）还原成标准 OpenAI SSE 文本。
fn qoder_sse_to_openai(raw: &str, model: &str, tool_names: &[String]) -> String {
    let id = format!(
        "chatcmpl-qoder-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    );
    let created = chrono::Utc::now().timestamp();
    let mut out = String::new();
    let mut wrote_role = false;
    let mut last_usage: Option<Value> = None;
    let mut finish_reason: Option<Value> = None;
    let mut text_all = String::new();
    // 上游已经用结构化方式给了调用：此时不再按文本反解，避免同一次调用下发两遍
    let mut saw_native = false;
    // 旧式 `delta.function_call`（单调用、无 index/id）需要自己编号并补 id
    let mut legacy_call_id: Option<String> = None;

    for line in raw.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() {
            continue;
        }
        let Ok(env) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
        if inner.trim() == "[DONE]" {
            break;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(inner.trim()) else {
            continue;
        };
        // usage 既可能挂在有 choices 的帧上，也可能在只带 usage 的 choices:[] 帧上
        if let Some(u) = chunk.get("usage").filter(|u| !u.is_null()) {
            last_usage = Some(u.clone());
        }
        let delta = chunk
            .pointer("/choices/0/delta")
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(f) = chunk
            .pointer("/choices/0/finish_reason")
            .filter(|f| f.is_string())
        {
            finish_reason = Some(f.clone());
        }

        if !wrote_role {
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]})
            ));
            wrote_role = true;
        }

        let mut out_delta = serde_json::Map::new();
        if let Some(c) = delta.get("content").and_then(Value::as_str) {
            if !c.is_empty() {
                // 正文先攒着：Qoder 侧也可能把调用写成文本，流尾统一反解
                text_all.push_str(c);
            }
        }
        if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str) {
            if !r.is_empty() {
                out_delta.insert("reasoning_content".into(), json!(r));
            }
        }
        // 结构化调用可能挂在 `delta.tool_calls`（OpenAI 形状），也可能被上游提到
        // `choices[0].tool_calls`（部分兼容层这么发）；两种都当原生通道透传
        let native_calls = delta
            .get("tool_calls")
            .or_else(|| chunk.pointer("/choices/0/tool_calls"))
            .filter(|v| v.as_array().is_some_and(|arr| !arr.is_empty()))
            .cloned();
        if let Some(tc) = native_calls {
            saw_native = true;
            out_delta.insert("tool_calls".into(), tc);
        } else if let Some(fc) = delta.get("function_call").filter(|v| v.is_object()) {
            // 单调用旧形态：首片给 id/name，后续片只给 arguments
            saw_native = true;
            let name = fc.get("name").and_then(Value::as_str).unwrap_or("");
            let args = fc.get("arguments").and_then(Value::as_str).unwrap_or("");
            if legacy_call_id.is_some() {
                if !args.is_empty() {
                    out_delta.insert(
                        "tool_calls".into(),
                        json!([{ "index": 0, "function": { "arguments": args } }]),
                    );
                }
            } else if !name.is_empty() {
                let id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                legacy_call_id = Some(id.clone());
                out_delta.insert(
                    "tool_calls".into(),
                    json!([{
                        "index": 0, "id": id, "type": "function",
                        "function": { "name": declared_tool_name(tool_names, name), "arguments": "" },
                    }]),
                );
            }
        }
        if !out_delta.is_empty() {
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":Value::Object(out_delta),"finish_reason":Value::Null}]})
            ));
        }
    }
    if !wrote_role {
        out.push_str(&format!(
            "data: {}\n\n",
            json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                   "choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null}]})
        ));
    }
    // 正文统一在流尾反解：Qoder 侧同样可能把调用写成 DeepSeek DSML 文本
    let split = textcalls::split_text_calls(&text_all, tool_names);
    if !split.text.is_empty() {
        out.push_str(&format!(
            "data: {}\n\n",
            json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                   "choices":[{"index":0,"delta":{"content":split.text},"finish_reason":Value::Null}]})
        ));
    }
    if !saw_native && !split.calls.is_empty() {
        for (i, call) in split.calls.iter().enumerate() {
            let call_id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":{"tool_calls":[{
                           "index": i, "id": call_id, "type": "function",
                           "function": { "name": call.name, "arguments": "" }}]},"finish_reason":Value::Null}]})
            ));
            out.push_str(&format!(
                "data: {}\n\n",
                json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
                       "choices":[{"index":0,"delta":{"tool_calls":[{
                           "index": i, "function": { "arguments": call.arguments }}]},"finish_reason":Value::Null}]})
            ));
        }
        finish_reason = Some(json!("tool_calls"));
    }
    // 原生通道给了调用 → 结束原因必须**无条件**标成 tool_calls。
    //
    // 上游 Qoder 常常在已经给出结构化调用之后仍然报 `finish_reason:"stop"`；
    // 旧实现只在「上游完全没报结束原因」时才纠正，于是这类回合以 stop 收尾。
    // 客户端按 OpenAI 语义把 stop 当成「本轮没有工具调用」→ 整条工具调用被丢弃，
    // Agent 卡住不执行（Trae 路径一直是无条件纠正的，这里对齐）。
    if saw_native {
        finish_reason = Some(json!("tool_calls"));
    }
    // 结束帧：带上 finish_reason 与累积到的 usage（Qoder 的 usage 常在 finish 之后的
    // 独立 choices:[] 帧里，所以统一在循环后一次性发出）
    let finish = finish_reason.unwrap_or_else(|| json!("stop"));
    let mut end = json!({"id": id, "object":"chat.completion.chunk","created":created,"model":model,
           "choices":[{"index":0,"delta":{},"finish_reason":finish}]});
    if let Some(u) = &last_usage {
        end["usage"] = u.clone();
    }
    out.push_str(&format!("data: {}\n\n", end));
    out.push_str("data: [DONE]\n\n");
    out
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

/// 从 Trae 原生 SSE 文本（或非 2xx / 纯 JSON 错误响应）里提取首个错误的 (code, message)。
fn trae_first_error(status: u16, raw: &str) -> Option<(Option<String>, String)> {
    let normalized = raw.replace("\r\n", "\n");
    if !(200..300).contains(&status) {
        if let Ok(v) = serde_json::from_str::<Value>(normalized.trim()) {
            let code = v
                .get("code")
                .or_else(|| v.pointer("/error/code"))
                .map(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| c.to_string())
                })
                .or_else(|| Some(status.to_string()));
            let msg = v
                .pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| v.get("message").and_then(Value::as_str))
                .unwrap_or_else(|| normalized.trim())
                .chars()
                .take(512)
                .collect();
            return Some((code, msg));
        }
        let msg = normalized.trim();
        let msg = if msg.is_empty() {
            format!("HTTP {status}")
        } else {
            msg.chars().take(512).collect()
        };
        return Some((Some(status.to_string()), msg));
    }
    for block in normalized.split("\n\n") {
        if let Some(err) = trae_block_error(block) {
            return Some(err);
        }
    }
    // 非 SSE 纯 JSON 错误响应
    let trimmed = normalized.trim();
    if trimmed.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            if v.get("error").is_some()
                || (v.get("code").is_some()
                    && v.get("message").is_some()
                    && v.get("content").is_none())
            {
                let code = v.get("code").or_else(|| v.pointer("/error/code")).map(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| c.to_string())
                });
                let msg = v
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| v.get("message").and_then(Value::as_str))
                    .unwrap_or("Trae 返回错误")
                    .to_string();
                return Some((code, msg));
            }
        }
    }
    None
}

/// Trae 一轮回答的全部素材（解析与渲染分开，是为了「空回合追问」能复用解析结果）。
#[derive(Debug, Default)]
struct TraeTurn {
    /// 正文（`response` / `content` / `delta.content`，已过滤 IDE 自己的进度提示）
    text: String,
    /// 思考增量（`reasoning_content` / `reasoning`）
    reasoning: Vec<String>,
    /// 原生结构化调用（`output.tool_calls` 分片合并后）
    native: Vec<TraeNativeCall>,
    /// OpenAI 语义的结束原因
    finish_reason: String,
    /// 是否见过上游的终止事件（`done` / `response_done` / `stream_done` / `[DONE]`）
    /// 或显式 `finish_reason`。缺终止事件说明上游流被截断，不能当正常收尾交给客户端。
    terminated: bool,
    usage: Option<Value>,
}

impl TraeTurn {
    /// 这一轮是否「什么都没写」：没有正文（或正文只剩调用标记壳）、没有原生调用、
    /// 文本反解也没得出调用。Trae 偶尔只思考就收尾，客户端会判空响应、整轮作废。
    fn is_empty(&self, tool_names: &[String]) -> bool {
        if !self.native.is_empty() {
            return false;
        }
        let split = textcalls::split_text_calls(&self.text, tool_names);
        split.text.trim().is_empty() && split.calls.is_empty()
    }

    /// 追问一轮后接上前一轮的思考，正文/调用/结束原因以新一轮为准。
    fn absorb(&mut self, next: TraeTurn) {
        self.reasoning.extend(next.reasoning);
        self.text = next.text;
        self.native = next.native;
        self.finish_reason = next.finish_reason;
        self.terminated = next.terminated;
        if next.usage.is_some() {
            self.usage = next.usage;
        }
    }
}

/// 逐事件解析 Trae 原生 SSE。
///
/// 只有 `output`（或无事件名）承载模型增量；`metadata` / `timing_cost` / `extra_info` /
/// `token_usage` / `done` 是控制事件，`extra_info.content` 虽然含全量答案，但它是重复的
/// JSON 串，当正文读会污染输出。
fn parse_trae_sse(raw: &str) -> TraeTurn {
    let normalized = raw.replace("\r\n", "\n");
    let mut turn = TraeTurn {
        finish_reason: "stop".to_string(),
        ..Default::default()
    };

    for block in normalized.split("\n\n") {
        let (event, data_line) = trae_event_of(block);
        if data_line.is_empty() {
            continue;
        }
        if data_line == "[DONE]" {
            turn.terminated = true;
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&data_line) else {
            continue;
        };
        // 只有 output 事件承载模型增量；metadata/timing_cost/extra_info/token_usage/done
        // 等控制事件不能当正文读（extra_info.content 是全量答案 JSON，会污染输出）。
        let is_output = event == "output" || event.is_empty();
        if !is_output {
            // 仍处理 usage / finish 控制事件
            if event == "token_usage" {
                if let Some(u) = tokens_of_trae(&v) {
                    turn.usage = Some(u);
                }
            }
            if event == "done" || event == "response_done" || event == "stream_done" {
                turn.terminated = true;
                if let Some(u) = v.get("usage").and_then(tokens_of_trae) {
                    turn.usage = Some(u);
                }
            }
            if let Some(fr) = v.get("finish_reason").and_then(Value::as_str) {
                turn.terminated = true;
                turn.finish_reason = trae_normalize_finish_reason(fr);
            }
            continue;
        }
        // 统一取文本增量：response / content / delta.content / delta(字符串)
        let parts = trae_event_parts(&v);
        if let Some(r) = parts.reasoning {
            turn.reasoning.push(r);
        }
        if !parts.text.is_empty() && !trae_is_ide_progress(&parts.text) {
            turn.text.push_str(&parts.text);
        }
        if !parts.tool_calls.is_empty() {
            merge_trae_native_calls(&mut turn.native, &parts.tool_calls);
        }
        if let Some(u) = v.get("usage").and_then(tokens_of_trae) {
            turn.usage = Some(u);
        }
        if let Some(fr) = v.get("finish_reason").and_then(Value::as_str) {
            turn.terminated = true;
            turn.finish_reason = trae_normalize_finish_reason(fr);
        }
    }
    turn
}

/// 从一个 SSE 事件块里取出 `event:` 与 `data:`。
///
/// 取值规则与整段解析完全一致：同名出现时以最后一个为准。
fn trae_event_of(block: &str) -> (String, String) {
    let mut event = String::new();
    let mut data_line = String::new();
    for line in block.lines() {
        if let Some(ev) = line.strip_prefix("event:") {
            event = ev.trim().to_string();
        } else if let Some(d) = line.strip_prefix("data:") {
            data_line = d.trim().to_string();
        }
    }
    (event, data_line)
}

/// Trae 一个 `output` 事件里的增量素材。
struct TraeEventParts {
    /// 正文增量
    text: String,
    /// 思考增量
    reasoning: Option<String>,
    /// 原生工具调用分片
    tool_calls: Vec<Value>,
}

/// 从一个 Trae 事件体里取出正文 / 思考 / 原生调用分片。
///
/// 逐帧路径（`privstream`）与整段路径（`parse_trae_sse`）共用这一套字段语义，
/// 否则两条路径会读出不同的正文。
fn trae_event_parts(v: &Value) -> TraeEventParts {
    // 统一取文本增量：response / content / delta.content / delta(字符串)
    let delta_obj = v.get("delta").cloned().unwrap_or(Value::Null);
    let reasoning = [
        v.get("reasoning_content"),
        v.get("reasoning"),
        delta_obj.get("reasoning_content"),
        delta_obj.get("reasoning"),
    ]
    .into_iter()
    .flatten()
    .find_map(|x| x.as_str().filter(|s| !s.is_empty()).map(str::to_string));
    let text = v
        .get("response")
        .and_then(Value::as_str)
        .or_else(|| v.get("content").and_then(Value::as_str))
        .or_else(|| delta_obj.get("content").and_then(Value::as_str))
        .or_else(|| v.get("delta").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    let tool_calls = v
        .get("tool_calls")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    TraeEventParts {
        text,
        reasoning,
        tool_calls,
    }
}

/// IDE 自己的进度提示不是模型正文，不能当回复内容下发。
fn trae_is_ide_progress(text: &str) -> bool {
    text.starts_with("Building prompt:") || text.starts_with("Completed building prompt")
}

/// 把上游的结束原因归一成 OpenAI 语义。
fn trae_normalize_finish_reason(fr: &str) -> String {
    match fr.to_lowercase().as_str() {
        "length" | "max_tokens" | "max_output_tokens" | "max_length" => "length".to_string(),
        "content_filter" | "sensitive" => "content_filter".to_string(),
        _ => "stop".to_string(),
    }
}

/// 从一个 Trae 原生 SSE 事件块里识别错误事件。
///
/// 逐帧路径要在发出响应头**之前**拦住错误（Trae 出错也回 HTTP 200 + `event:error`），
/// 否则状态码改不了，客户端只能看到一个「成功但没内容」的响应。
fn trae_block_error(block: &str) -> Option<(Option<String>, String)> {
    let (event, data_line) = trae_event_of(block);
    if data_line.is_empty() || data_line == "[DONE]" {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(&data_line) else {
        return None;
    };
    let is_error = event == "error"
        || (v.get("code").is_some() && v.get("message").is_some() && v.get("content").is_none());
    if !is_error {
        return None;
    }
    let code = v.get("code").map(|c| {
        c.as_str()
            .map(str::to_string)
            .unwrap_or_else(|| c.to_string())
    });
    let msg = v
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Trae 返回错误")
        .to_string();
    Some((code, msg))
}

/// 这个事件块是否「有内容或出错」：预读时据此判断能否开始下发。
fn trae_block_is_decisive(block: &str) -> bool {
    let (event, data_line) = trae_event_of(block);
    if data_line.is_empty() {
        return false;
    }
    if data_line == "[DONE]" {
        return true;
    }
    match event.as_str() {
        // 无事件名的 SSE 按 output 处理
        "" | "output" | "error" | "done" | "response_done" | "stream_done" => true,
        _ => false,
    }
}
/// 把解析结果渲染成 OpenAI `chat.completion.chunk` SSE：role → 思考/正文 → 调用 →
/// 带 usage 的收尾帧 → `[DONE]`。
///
/// 正文里写出来的工具调用（DSML / `<tool_call>`）在这里读成结构化 `tool_calls`：
/// 客户端只认结构，不转换就会把标记当正文显示（见 `textcalls` 模块）。
fn render_trae_turn(turn: TraeTurn, model: &str, tool_names: &[String]) -> String {
    let id = format!(
        "chatcmpl-trae-{}",
        &Uuid::new_v4().simple().to_string()[..12]
    );
    let created = chrono::Utc::now().timestamp();
    let mut out = String::new();
    let mut finish_reason = turn.finish_reason.clone();
    let push_chunk =
        |out: &mut String, delta: Value, finish: Option<&str>, usage: &Option<Value>| {
            let mut payload = json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
            });
            if let Some(u) = usage {
                payload["usage"] = u.clone();
            }
            out.push_str("data: ");
            out.push_str(&payload.to_string());
            out.push_str("\n\n");
        };
    let split = textcalls::split_text_calls(&turn.text, tool_names);
    let no_usage: Option<Value> = None;
    push_chunk(
        &mut out,
        json!({ "role": "assistant", "content": "" }),
        None,
        &no_usage,
    );
    for r in turn.reasoning {
        push_chunk(&mut out, json!({ "reasoning_content": r }), None, &no_usage);
    }
    if !split.text.is_empty() {
        push_chunk(&mut out, json!({ "content": split.text }), None, &no_usage);
    }
    if turn.native.is_empty() {
        if !split.calls.is_empty() {
            // 与 OpenAI 流式工具调用同形：首帧给 id/name，次帧给 arguments
            for (i, call) in split.calls.iter().enumerate() {
                let call_id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                push_chunk(
                    &mut out,
                    json!({ "tool_calls": [{
                        "index": i,
                        "id": call_id,
                        "type": "function",
                        "function": { "name": call.name, "arguments": "" },
                    }]}),
                    None,
                    &no_usage,
                );
                push_chunk(
                    &mut out,
                    json!({ "tool_calls": [{
                        "index": i,
                        "function": { "arguments": call.arguments },
                    }]}),
                    None,
                    &no_usage,
                );
            }
            finish_reason = "tool_calls".to_string();
        }
    } else {
        // 原生调用优先：`split.text` 已把正文里的 DSML 剥掉，此时再按文本反解
        // 只会和原生通道重复下发同一次调用
        for (i, call) in turn.native.iter().enumerate() {
            if call.name.is_empty() {
                continue;
            }
            let index = call.index.unwrap_or(i as u64);
            let call_id = if call.id.is_empty() {
                format!("call_{}", &Uuid::new_v4().simple().to_string()[..12])
            } else {
                call.id.clone()
            };
            let name = declared_tool_name(tool_names, &call.name);
            push_chunk(
                &mut out,
                json!({ "tool_calls": [{
                    "index": index,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": "" },
                }]}),
                None,
                &no_usage,
            );
            push_chunk(
                &mut out,
                json!({ "tool_calls": [{
                    "index": index,
                    "function": { "arguments": call.arguments },
                }]}),
                None,
                &no_usage,
            );
        }
        finish_reason = "tool_calls".to_string();
    }
    // 结束帧
    let mut end = json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{ "index": 0, "delta": {}, "finish_reason": finish_reason }],
    });
    if let Some(u) = &turn.usage {
        end["usage"] = u.clone();
    }
    out.push_str("data: ");
    out.push_str(&end.to_string());
    out.push_str("\n\n");
    out.push_str("data: [DONE]\n\n");
    out
}

#[cfg(test)]
fn trae_sse_to_openai(raw: &str, model: &str, _wire_model: &str, tool_names: &[String]) -> String {
    render_trae_turn(parse_trae_sse(raw), model, tool_names)
}

/// Trae 原生工具调用的一条累积记录（`data.tool_calls` 分片合并后）。
#[derive(Debug, Default, Clone)]
struct TraeNativeCall {
    index: Option<u64>,
    id: String,
    name: String,
    arguments: String,
}

/// 把 `output` 事件里的 `tool_calls` 分片合并成完整调用。
///
/// Trae 只在首片带 `id`/`type`/`name`，后续片只带 `arguments` 的新增片段；换模型时
/// 参数也可能按「到目前为止的全量」重复下发。两种形态都要吃得下，否则参数会被拼成
/// 两截 JSON，或被覆盖成最后一片。
fn merge_trae_native_calls(acc: &mut Vec<TraeNativeCall>, frames: &[Value]) {
    for frame in frames {
        if !frame.is_object() {
            continue;
        }
        // 参考实现（opencode-trae-auth）用的是 `function_call`，OpenAI 形状是
        // `function`；同一份代码里两种都要认
        let function = frame
            .get("function")
            .or_else(|| frame.get("function_call"))
            .unwrap_or(frame);
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| frame.get("tool_name").and_then(Value::as_str))
            .unwrap_or("");
        let arguments = match function.get("arguments") {
            Some(Value::String(s)) => s.clone(),
            Some(v @ Value::Object(_)) => v.to_string(),
            _ => String::new(),
        };
        let id = frame.get("id").and_then(Value::as_str).unwrap_or("");
        let index = frame.get("index").and_then(Value::as_u64);
        // 空片（Trae 会补一帧全是空串的收尾）没有信息量
        if name.is_empty() && id.is_empty() && arguments.is_empty() && index.is_none() {
            continue;
        }
        let slot = if id.is_empty() {
            None
        } else {
            acc.iter().position(|c| c.id == id)
        };
        let slot = slot
            .or_else(|| index.and_then(|i| acc.iter().position(|c| c.index == Some(i))))
            // 既无 id 也无 index 的纯参片段：归给最后一条还没写完的调用
            .or_else(|| acc.iter().rposition(|c| !is_complete_json(&c.arguments)));
        let Some(at) = slot else {
            if name.is_empty() {
                continue; // 首片（带名字的那片）丢了，无从归属
            }
            acc.push(TraeNativeCall {
                index,
                id: id.to_string(),
                name: name.to_string(),
                arguments,
            });
            continue;
        };
        let call = &mut acc[at];
        if call.id.is_empty() && !id.is_empty() {
            call.id = id.to_string();
        }
        if call.index.is_none() {
            call.index = index;
        }
        // 名字同样按「增量还是全量」处理：以已有名字开头视为同一名字更完整的快照
        if !name.is_empty()
            && (call.name.is_empty() || (name.starts_with(&call.name) && name != call.name))
        {
            call.name = name.to_string();
        }
        merge_trae_arguments(&mut call.arguments, &arguments);
    }
}

fn merge_trae_arguments(accumulated: &mut String, next: &str) {
    merge_tool_arguments(accumulated, next);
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

fn tokens_of_trae(u: &Value) -> Option<Value> {
    // Trae 不同模型/版本给的是 prompt/completion，也可能是 input/output
    let num = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| u.get(*k).and_then(Value::as_u64))
            .unwrap_or(0)
    };
    let prompt = num(&[
        "prompt_tokens",
        "input_tokens",
        "promptTokens",
        "inputTokens",
    ]);
    let completion = num(&[
        "completion_tokens",
        "output_tokens",
        "completionTokens",
        "outputTokens",
    ]);
    if prompt == 0 && completion == 0 {
        return None;
    }
    let total = num(&["total_tokens", "totalTokens"]);
    let total = if total == 0 {
        prompt + completion
    } else {
        total
    };
    let mut out = json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": total,
    });
    let cache_read = num(&[
        "cache_read_input_tokens",
        "cached_tokens",
        "cacheReadInputTokens",
    ]);
    if cache_read > 0 {
        out["cache_read_input_tokens"] = json!(cache_read);
        out["prompt_tokens_details"] = json!({ "cached_tokens": cache_read });
    }
    let cache_write = num(&["cache_creation_input_tokens", "cacheCreationInputTokens"]);
    if cache_write > 0 {
        out["cache_creation_input_tokens"] = json!(cache_write);
    }
    let reasoning = num(&["reasoning_tokens", "reasoningTokens"]);
    if reasoning > 0 {
        out["completion_tokens_details"] = json!({ "reasoning_tokens": reasoning });
    }
    Some(out)
}

async fn write_sse_head(stream: &mut TcpStream) -> std::io::Result<()> {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\nX-Accel-Buffering: no\r\n\r\n";
    write_client_frame(stream, head.as_bytes()).await
}

async fn write_sse_frame(
    stream: &mut TcpStream,
    event: Option<&str>,
    data: &str,
) -> std::io::Result<()> {
    let mut out = String::new();
    if let Some(ev) = event {
        out.push_str("event: ");
        out.push_str(ev);
        out.push('\n');
    }
    out.push_str("data: ");
    out.push_str(data);
    out.push_str("\n\n");
    write_client_frame(stream, out.as_bytes()).await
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

/// 跨 TCP 分块保持 UTF-8 多字节字符与 `\r\n` 换行符完整性的流式解码器。
#[derive(Default)]
struct Utf8SseDecoder {
    pending: Vec<u8>,
}

impl Utf8SseDecoder {
    fn push_chunk(&mut self, bytes: &[u8], out: &mut String) {
        self.pending.extend_from_slice(bytes);
        loop {
            match std::str::from_utf8(&self.pending) {
                Ok(valid) => {
                    if let Some(prefix) = valid.strip_suffix('\r') {
                        if !prefix.is_empty() {
                            out.push_str(&prefix.replace("\r\n", "\n"));
                        }
                        self.pending.clear();
                        self.pending.push(b'\r');
                    } else {
                        if !valid.is_empty() {
                            out.push_str(&valid.replace("\r\n", "\n"));
                        }
                        self.pending.clear();
                    }
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        if let Ok(prefix) = std::str::from_utf8(&self.pending[..valid_up_to]) {
                            out.push_str(&prefix.replace("\r\n", "\n"));
                        }
                    }
                    if let Some(bad_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        self.pending.drain(..valid_up_to + bad_len);
                    } else {
                        self.pending.drain(..valid_up_to);
                        break;
                    }
                }
            }
        }
    }

    fn finish(&mut self, out: &mut String) {
        if !self.pending.is_empty() {
            out.push_str(&String::from_utf8_lossy(&self.pending).replace("\r\n", "\n"));
            self.pending.clear();
        }
    }
}

#[derive(Default)]
struct OpenAiToAnthropicState {
    next_block: usize,
    thinking_idx: Option<usize>,
    text_idx: Option<usize>,
    stop_reason: String,
    usage: StreamUsage,
    tools: Vec<(i64, String, String, String)>,
    timing: StreamTiming,
}

/// 从一帧 OpenAI 形状的数据里取出结构化调用，容忍上游用过的三种历史形态：
///
/// - `choices[0].delta.tool_calls`：标准流式；
/// - `choices[0].tool_calls`：部分兼容层把调用提到 choice 级别，不在 delta 里；
/// - `choices[0].delta.function_call`：旧式单调用，没有 index/id（固定按 0 号归并）。
///
/// 返回 `(index, id, name, arguments_delta)`，空字段留空串由调用方决定怎么合并。
/// 只读这几种形状是历史遗留：任何一条漏读，整轮调用就变成「只有文字/只有思考」。
fn openai_frame_tool_calls(v: &Value) -> Vec<(i64, String, String, String)> {
    let choice = v.pointer("/choices/0");
    let delta = choice.and_then(|c| c.get("delta"));
    let mut out: Vec<(i64, String, String, String)> = Vec::new();
    let arrays = [
        delta.and_then(|d| d.get("tool_calls")),
        choice.and_then(|c| c.get("tool_calls")),
    ];
    for arr in arrays.into_iter().flatten() {
        let Some(arr) = arr.as_array() else { continue };
        for tc in arr {
            let index = tc.get("index").and_then(Value::as_i64).unwrap_or(0);
            let id = tc.get("id").and_then(Value::as_str).unwrap_or("");
            let name = tc
                .pointer("/function/name")
                .or_else(|| tc.pointer("/function_call/name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let args = tc
                .pointer("/function/arguments")
                .or_else(|| tc.pointer("/function_call/arguments"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if id.is_empty() && name.is_empty() && args.is_empty() {
                continue;
            }
            out.push((index, id.to_string(), name.to_string(), args.to_string()));
        }
    }
    if let Some(fc) = delta
        .and_then(|d| d.get("function_call"))
        .filter(|v| v.is_object())
    {
        let name = fc.get("name").and_then(Value::as_str).unwrap_or("");
        let args = fc.get("arguments").and_then(Value::as_str).unwrap_or("");
        if !name.is_empty() || !args.is_empty() {
            out.push((0, String::new(), name.to_string(), args.to_string()));
        }
    }
    out
}

/// 从上游 SSE 数据帧里识别「错误帧」，返回可读错误描述。
///
/// 上游经常用 HTTP 200 + SSE 错误帧回报失败（`{"error":{...}}`、
/// `{"type":"error","error":{...}}`、Responses 的 `response.failed`）。跨协议 relay 的
/// 四个 drain 只认内容事件，这些帧原本落进 `_ => {}` 被静默丢弃，随后照常补
/// `finish_reason` + `[DONE]`：客户端把本轮判成「成功但内容为空」、不重试，
/// trace 也停在 Success，观测页完全看不到错误。
///
/// 命中时由 relay 统一走「中断」分支：按目标协议下发 error 帧、不伪造收尾，
/// 并把 StreamOutcome 记为 aborted（从而把 trace 改记为 failed）。
/// 工具调用 id 兜底：部分兼容层只回参数不回 id，空 id 会让客户端无法把调用与结果配对。
/// 流式帧与 `response.completed` 里的 call_id 必须用同一套兜底，否则两处对不上。
fn tool_call_id_or_index(id: &str, index: usize) -> String {
    if id.trim().is_empty() {
        format!("call_{index}")
    } else {
        id.to_string()
    }
}

fn sse_error_frame_message(v: &Value) -> Option<String> {
    let type_is_error = matches!(
        v.get("type").and_then(Value::as_str),
        Some("error") | Some("response.failed")
    );
    // `"error": null` / `"error": {}` 在部分兼容实现里是正常字段，不能当错误
    let error_is_empty = match v.get("error") {
        None | Some(Value::Null) => true,
        Some(Value::Object(o)) => o.is_empty(),
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    };
    if !type_is_error && error_is_empty {
        return None;
    }
    let pick = |vals: &[Option<&Value>]| -> Option<String> {
        vals.iter().flatten().find_map(|x| {
            x.as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
        })
    };
    let message = pick(&[
        v.pointer("/error/message"),
        v.pointer("/error/msg"),
        v.pointer("/response/error/message"),
        v.get("message"),
        v.pointer("/error"),
        v.pointer("/response/error/message"),
    ])
    .or_else(|| {
        pick(&[
            v.pointer("/error/code"),
            v.pointer("/error/type"),
            v.pointer("/response/error/code"),
        ])
    });
    let message = message.unwrap_or_else(|| "上游返回错误帧".to_string());
    // 错误描述同样可能回显请求凭据，进 trace 前先脱敏
    Some(redact_secrets(&message))
}

async fn drain_openai_events_to_anthropic(
    buf: &mut String,
    stream: &mut TcpStream,
    st: &mut OpenAiToAnthropicState,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            if let Some(r) = v
                .pointer("/choices/0/delta/reasoning_content")
                .or_else(|| v.pointer("/choices/0/delta/reasoning"))
                .and_then(Value::as_str)
            {
                if !r.is_empty() {
                    if let Some(ti) = st.text_idx.take() {
                        write_sse_frame(
                            stream,
                            Some("content_block_stop"),
                            &json!({"type":"content_block_stop","index":ti}).to_string(),
                        )
                        .await?;
                    }
                    if st.thinking_idx.is_none() {
                        let bi = st.next_block;
                        st.next_block += 1;
                        st.thinking_idx = Some(bi);
                        write_sse_frame(
                            stream,
                            Some("content_block_start"),
                            &json!({"type":"content_block_start","index":bi,"content_block":{"type":"thinking","thinking":""}}).to_string(),
                        )
                        .await?;
                    }
                    let bi = st.thinking_idx.unwrap_or(0);
                    st.timing.mark_token();
                    write_sse_frame(
                        stream,
                        Some("content_block_delta"),
                        &json!({"type":"content_block_delta","index":bi,"delta":{"type":"thinking_delta","thinking":r}}).to_string(),
                    )
                    .await?;
                }
            }
            if let Some(t) = v
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
            {
                if !t.is_empty() {
                    if let Some(thi) = st.thinking_idx.take() {
                        write_sse_frame(
                            stream,
                            Some("content_block_stop"),
                            &json!({"type":"content_block_stop","index":thi}).to_string(),
                        )
                        .await?;
                    }
                    if st.text_idx.is_none() {
                        let bi = st.next_block;
                        st.next_block += 1;
                        st.text_idx = Some(bi);
                        write_sse_frame(
                            stream,
                            Some("content_block_start"),
                            &json!({"type":"content_block_start","index":bi,"content_block":{"type":"text","text":""}}).to_string(),
                        )
                        .await?;
                    }
                    let bi = st.text_idx.unwrap_or(0);
                    st.timing.mark_token();
                    write_sse_frame(
                        stream,
                        Some("content_block_delta"),
                        &json!({"type":"content_block_delta","index":bi,"delta":{"type":"text_delta","text":t}}).to_string(),
                    )
                    .await?;
                }
            }
            for (oi, id, name, args) in openai_frame_tool_calls(&v) {
                if !name.is_empty() || !args.is_empty() {
                    st.timing.mark_token();
                }
                if !st.tools.iter().any(|e| e.0 == oi) {
                    st.tools
                        .push((oi, String::new(), String::new(), String::new()));
                }
                if let Some(slot) = st.tools.iter_mut().find(|e| e.0 == oi) {
                    if !id.is_empty() {
                        slot.1 = id;
                    }
                    if !name.is_empty() {
                        slot.2 = name;
                    }
                    merge_tool_arguments(&mut slot.3, &args);
                }
            }
            if let Some(fr) = v
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
            {
                st.stop_reason = map_finish_openai_to_anthropic(fr).to_string();
            }
            if let Some(u) = ir::extract_usage_from_value(&v, WireProtocolKind::OpenaiChat) {
                st.usage.merge(StreamUsage::from(u));
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

/// OpenAI Chat 上游 → Anthropic 客户端（文本实时增量，工具块末尾整块给出以保证顺序语义）。
async fn relay_openai_chat_to_anthropic(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let msg_id = format!("msg_{}", &Uuid::new_v4().simple().to_string()[..12]);
    write_sse_frame(
        stream,
        Some("message_start"),
        &json!({"type":"message_start","message":{"id":msg_id,"type":"message","role":"assistant","model":model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":0,"output_tokens":0}}}).to_string(),
    )
    .await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    let mut st = OpenAiToAnthropicState {
        stop_reason: "end_turn".into(),
        ..Default::default()
    };
    // 上游中途断流/传输错误必须显式上报：旧实现 `while let Ok(..)` 会静默吞掉
    // Err 并伪造正常收尾帧，客户端把截断内容当作完整回合写入会话历史。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::AnthropicMessages);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_openai_events_to_anthropic(&mut buf, stream, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) = drain_openai_events_to_anthropic(&mut buf, stream, &mut st).await? {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(thi) = st.thinking_idx.take() {
        write_sse_frame(
            stream,
            Some("content_block_stop"),
            &json!({"type":"content_block_stop","index":thi}).to_string(),
        )
        .await?;
    }
    if let Some(ti) = st.text_idx {
        write_sse_frame(
            stream,
            Some("content_block_stop"),
            &json!({"type":"content_block_stop","index":ti}).to_string(),
        )
        .await?;
    }
    if let Some(err) = upstream_interrupted {
        // Anthropic 客户端：以 error 事件终止本轮，不伪造 message_delta/message_stop。
        // 但上游中断前已解析出的工具调用必须补发（否则整轮工具调用作废），
        // 只发 tool_use 的 block 帧、不发正常收尾。
        let tools = st.tools.clone();
        for (_oi, id, name, args) in &tools {
            let bi = st.next_block;
            st.next_block += 1;
            let id = tool_call_id_or_index(id, bi);
            write_sse_frame(
                stream,
                Some("content_block_start"),
                &json!({"type":"content_block_start","index":bi,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}).to_string(),
            )
            .await?;
            if !args.is_empty() {
                write_sse_frame(
                    stream,
                    Some("content_block_delta"),
                    &json!({"type":"content_block_delta","index":bi,"delta":{"type":"input_json_delta","partial_json":args}}).to_string(),
                )
                .await?;
            }
            write_sse_frame(
                stream,
                Some("content_block_stop"),
                &json!({"type":"content_block_stop","index":bi}).to_string(),
            )
            .await?;
        }
        write_sse_frame(
            stream,
            Some("error"),
            &json!({"type":"error","error":{"type":"api_error","message":format!("Upstream stream interrupted; this reply is incomplete: {err}")}}).to_string(),
        )
        .await?;
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    let tools = st.tools.clone();
    for (idx, (_oi, id, name, args)) in tools.iter().enumerate() {
        let id = if id.is_empty() {
            format!("call_{idx}")
        } else {
            id.clone()
        };
        let bi = st.next_block;
        st.next_block += 1;
        write_sse_frame(
            stream,
            Some("content_block_start"),
            &json!({"type":"content_block_start","index":bi,"content_block":{"type":"tool_use","id":id,"name":name,"input":{}}}).to_string(),
        )
        .await?;
        if !args.is_empty() {
            write_sse_frame(
                stream,
                Some("content_block_delta"),
                &json!({"type":"content_block_delta","index":bi,"delta":{"type":"input_json_delta","partial_json":args}}).to_string(),
            )
            .await?;
        }
        write_sse_frame(
            stream,
            Some("content_block_stop"),
            &json!({"type":"content_block_stop","index":bi}).to_string(),
        )
        .await?;
    }
    let stop = if tools.is_empty() {
        st.stop_reason.clone()
    } else {
        "tool_use".to_string()
    };
    write_sse_frame(
        stream,
        Some("message_delta"),
        // message_start 里的 input_tokens 只能先填 0（OpenAI 上游的 usage 到流尾才知道），
        // 所以收尾帧必须把 input_tokens 一并带上，否则客户端的上下文占用统计恒为 0，
        // 会一直不触发压缩直到被上游拒掉。
        &json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"input_tokens":st.usage.input,"output_tokens":st.usage.output,"cache_read_input_tokens":st.usage.cache_read,"cache_creation_input_tokens":st.usage.cache_write}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("message_stop"),
        &json!({"type":"message_stop"}).to_string(),
    )
    .await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

#[derive(Default)]
struct AnthropicToOpenAiState {
    stop_reason: String,
    usage: StreamUsage,
    tools: Vec<(i64, String, String, String)>,
    timing: StreamTiming,
}

async fn drain_anthropic_events_to_openai(
    buf: &mut String,
    stream: &mut TcpStream,
    id: &str,
    model: &str,
    st: &mut AnthropicToOpenAiState,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                "content_block_start" => {
                    if v.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use")
                    {
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        let idv = v
                            .pointer("/content_block/id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = v
                            .pointer("/content_block/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !st.tools.iter().any(|e| e.0 == bi) {
                            st.tools.push((bi, idv, name, String::new()));
                        }
                        // Anthropic 允许把工具参数的完整对象直接放在
                        // `content_block.input` 里。只认 `input_json_delta` 的实现会把这
                        // 部分参数整个丢掉 —— 不发增量帧的上游于是交出「参数为空」的
                        // 工具调用，客户端拿到空参数直接失败。
                        if let Some(seed) = anthropic_tool_input_seed(&v) {
                            if let Some(e) = st.tools.iter_mut().find(|e| e.0 == bi) {
                                merge_tool_arguments(&mut e.3, &seed);
                            }
                        }
                    }
                }
                "content_block_delta" => {
                    if let Some(t) = v.pointer("/delta/thinking").and_then(Value::as_str) {
                        if !t.is_empty() {
                            st.timing.mark_token();
                            let chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"reasoning_content":t},"finish_reason":null}]});
                            write_sse_frame(stream, None, &chunk.to_string()).await?;
                        }
                    }
                    if let Some(t) = v.pointer("/delta/text").and_then(Value::as_str) {
                        if !t.is_empty() {
                            st.timing.mark_token();
                            let chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"content":t},"finish_reason":null}]});
                            write_sse_frame(stream, None, &chunk.to_string()).await?;
                        }
                    }
                    if let Some(pj) = v.pointer("/delta/partial_json").and_then(Value::as_str) {
                        if !pj.is_empty() {
                            st.timing.mark_token();
                        }
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        if let Some(e) = st.tools.iter_mut().find(|e| e.0 == bi) {
                            merge_tool_arguments(&mut e.3, pj);
                        }
                    }
                }
                "message_delta" => {
                    if let Some(sr) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                        st.stop_reason = map_stop_anthropic_to_openai(sr).to_string();
                    }
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                "message_start" => {
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                _ => {}
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

/// Anthropic 上游 → OpenAI Chat 客户端（文本实时增量，工具调用末尾整块给出）。
async fn relay_anthropic_to_openai_chat(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let id = format!("chatcmpl-{}", &Uuid::new_v4().simple().to_string()[..12]);
    write_sse_frame(stream, None, &json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}).to_string()).await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    let mut st = AnthropicToOpenAiState {
        stop_reason: "stop".into(),
        ..Default::default()
    };
    // 上游中途断流/传输错误必须显式上报（原因同 relay_openai_chat_to_anthropic）。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiChat);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_anthropic_events_to_openai(&mut buf, stream, &id, model, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) =
            drain_anthropic_events_to_openai(&mut buf, stream, &id, model, &mut st).await?
        {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(err) = upstream_interrupted {
        // OpenAI Chat 客户端：以兼容的 error 块终止，不伪造 finish_reason 正常收尾。
        // 但中断前已解析出的工具调用必须先补发（finish_reason 仍保持 null，交由后续 error 终止）。
        let tools = st.tools.clone();
        for (i, (_bi, tid, name, args)) in tools.iter().enumerate() {
            let tid = tool_call_id_or_index(tid, i);
            let first = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"id":tid,"type":"function","function":{"name":name,"arguments":""}}]},"finish_reason":null}]});
            write_sse_frame(stream, None, &first.to_string()).await?;
            if !args.is_empty() {
                let args_chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"function":{"arguments":args}}]},"finish_reason":null}]});
                write_sse_frame(stream, None, &args_chunk.to_string()).await?;
            }
        }
        write_sse_frame(
            stream,
            None,
            &json!({"error":{"message":format!("Upstream stream interrupted; this reply is incomplete: {err}"),"type":"api_error"}}).to_string(),
        )
        .await?;
        // 中断只发 error，不补 `[DONE]`（0.9.14 契约）：[DONE] 是「本轮正常结束」的
        // 信号，跟在 error 后面会让部分客户端把截断内容当完整回合落历史。
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    let tools = st.tools.clone();
    for (i, (_bi, tid, name, args)) in tools.iter().enumerate() {
        let tid = tool_call_id_or_index(tid, i);
        let first = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"id":tid,"type":"function","function":{"name":name,"arguments":""}}]},"finish_reason":null}]});
        write_sse_frame(stream, None, &first.to_string()).await?;
        if !args.is_empty() {
            let args_chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{"tool_calls":[{"index":i,"function":{"arguments":args}}]},"finish_reason":null}]});
            write_sse_frame(stream, None, &args_chunk.to_string()).await?;
        }
    }
    let finish = if tools.is_empty() {
        st.stop_reason.clone()
    } else {
        "tool_calls".to_string()
    };
    let final_chunk = json!({"id":id,"object":"chat.completion.chunk","created":chrono::Utc::now().timestamp(),"model":model,"choices":[{"index":0,"delta":{},"finish_reason":finish}],"usage":{"prompt_tokens":st.usage.input.saturating_add(st.usage.cache_read).saturating_add(st.usage.cache_write),"completion_tokens":st.usage.output,"total_tokens":st.usage.total()}});
    write_sse_frame(stream, None, &final_chunk.to_string()).await?;
    write_sse_frame(stream, None, "[DONE]").await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

#[derive(Default)]
struct ResponsesAccum {
    resp_id: String,
    text: String,
    /// 上游思考增量：Responses 客户端也应看到 reasoning item，而不是被静默丢弃。
    reasoning_started: bool,
    reasoning_text: String,
    /// (上游工具序号/块序号, call_id, name, arguments)
    tools: Vec<(i64, String, String, String)>,
    message_started: bool,
    /// 各 item 在 Responses `output` 数组里的稳定序号（reasoning / message / function_call）
    reasoning_index: usize,
    message_index: usize,
    next_output_index: usize,
    usage: StreamUsage,
    finish_reason: Option<String>,
    timing: StreamTiming,
}

fn new_responses_accum() -> ResponsesAccum {
    ResponsesAccum {
        resp_id: Uuid::new_v4().simple().to_string()[..12].to_string(),
        ..Default::default()
    }
}

fn resp_tool_slot(st: &mut ResponsesAccum, idx: i64) -> &mut (i64, String, String, String) {
    if let Some(pos) = st.tools.iter().position(|e| e.0 == idx) {
        &mut st.tools[pos]
    } else {
        st.tools
            .push((idx, String::new(), String::new(), String::new()));
        let last = st.tools.len() - 1;
        &mut st.tools[last]
    }
}

async fn responses_emit_created(
    st: &ResponsesAccum,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    let in_progress = json!({"id":format!("resp_{}", st.resp_id),"object":"response","status":"in_progress","model":model,"output":[]});
    write_sse_frame(
        stream,
        Some("response.created"),
        &json!({"type":"response.created","response":in_progress}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.in_progress"),
        &json!({"type":"response.in_progress","response":in_progress}).to_string(),
    )
    .await
}

async fn responses_ensure_reasoning(
    st: &mut ResponsesAccum,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if st.reasoning_started {
        return Ok(());
    }
    st.reasoning_started = true;
    st.reasoning_index = st.next_output_index;
    st.next_output_index += 1;
    let item_id = format!("rs_{}", st.resp_id);
    let idx = st.reasoning_index;
    write_sse_frame(
        stream,
        Some("response.output_item.added"),
        &json!({"type":"response.output_item.added","output_index":idx,"item":{"id":item_id,"type":"reasoning","summary":[]}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_part.added"),
        &json!({"type":"response.reasoning_summary_part.added","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":""}}).to_string(),
    )
    .await
}

async fn responses_reasoning_delta(
    st: &mut ResponsesAccum,
    delta: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if delta.is_empty() {
        return Ok(());
    }
    responses_ensure_reasoning(st, stream).await?;
    let item_id = format!("rs_{}", st.resp_id);
    let idx = st.reasoning_index;
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_text.delta"),
        &json!({"type":"response.reasoning_summary_text.delta","item_id":item_id,"output_index":idx,"summary_index":0,"delta":delta}).to_string(),
    )
    .await?;
    st.reasoning_text.push_str(delta);
    Ok(())
}

/// 收尾 reasoning item：先于 message/tool 的 done 帧下发，保证 output 顺序与流一致。
async fn responses_finish_reasoning(
    st: &ResponsesAccum,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if !st.reasoning_started {
        return Ok(());
    }
    let item_id = format!("rs_{}", st.resp_id);
    let idx = st.reasoning_index;
    let text = st.reasoning_text.clone();
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_text.done"),
        &json!({"type":"response.reasoning_summary_text.done","item_id":item_id,"output_index":idx,"summary_index":0,"text":text}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.reasoning_summary_part.done"),
        &json!({"type":"response.reasoning_summary_part.done","item_id":item_id,"output_index":idx,"summary_index":0,"part":{"type":"summary_text","text":text}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.output_item.done"),
        &json!({"type":"response.output_item.done","output_index":idx,"item":{"id":item_id,"type":"reasoning","summary":[{"type":"summary_text","text":text}]}}).to_string(),
    )
    .await
}

async fn responses_ensure_message(
    st: &mut ResponsesAccum,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if st.message_started {
        return Ok(());
    }
    st.message_started = true;
    st.message_index = st.next_output_index;
    st.next_output_index += 1;
    let idx = st.message_index;
    let msg_id = format!("msg_{}", st.resp_id);
    write_sse_frame(
        stream,
        Some("response.output_item.added"),
        &json!({"type":"response.output_item.added","output_index":idx,"item":{"id":msg_id,"type":"message","status":"in_progress","role":"assistant","content":[]}}).to_string(),
    )
    .await?;
    write_sse_frame(
        stream,
        Some("response.content_part.added"),
        &json!({"type":"response.content_part.added","item_id":msg_id,"output_index":idx,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}).to_string(),
    )
    .await
}

async fn responses_text_delta(
    st: &mut ResponsesAccum,
    model: &str,
    delta: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    if delta.is_empty() {
        return Ok(());
    }
    let _ = model;
    responses_ensure_message(st, stream).await?;
    let msg_id = format!("msg_{}", st.resp_id);
    let idx = st.message_index;
    write_sse_frame(
        stream,
        Some("response.output_text.delta"),
        &json!({"type":"response.output_text.delta","item_id":msg_id,"output_index":idx,"content_index":0,"delta":delta}).to_string(),
    )
    .await?;
    st.text.push_str(delta);
    Ok(())
}

/// 把累积的工具调用按 Responses 的 function_call item 帧形态下发（正常收尾与中断补发共用）。
async fn responses_emit_tools(
    st: &mut ResponsesAccum,
    stream: &mut TcpStream,
    output_index: &mut usize,
) -> std::io::Result<()> {
    st.tools.sort_by_key(|e| e.0);
    for (i, (_idx, call_id, name, args)) in st.tools.iter().enumerate() {
        // 上游部分兼容层只回参数、不回 id：空 call_id 会让客户端工具调用无法配对。
        let call_id = tool_call_id_or_index(call_id, i);
        let fc_id = format!("fc_{i}_{}", st.resp_id);
        write_sse_frame(
            stream,
            Some("response.output_item.added"),
            &json!({"type":"response.output_item.added","output_index":*output_index,"item":{"id":fc_id,"type":"function_call","status":"in_progress","call_id":call_id,"name":name,"arguments":""}}).to_string(),
        )
        .await?;
        if !args.is_empty() {
            write_sse_frame(
                stream,
                Some("response.function_call_arguments.delta"),
                &json!({"type":"response.function_call_arguments.delta","item_id":fc_id,"output_index":*output_index,"delta":args}).to_string(),
            )
            .await?;
        }
        write_sse_frame(
            stream,
            Some("response.function_call_arguments.done"),
            &json!({"type":"response.function_call_arguments.done","item_id":fc_id,"output_index":*output_index,"arguments":args}).to_string(),
        )
        .await?;
        write_sse_frame(
            stream,
            Some("response.output_item.done"),
            &json!({"type":"response.output_item.done","output_index":*output_index,"item":{"id":fc_id,"type":"function_call","status":"completed","call_id":call_id,"name":name,"arguments":args}}).to_string(),
        )
        .await?;
        *output_index += 1;
    }
    Ok(())
}

async fn responses_finish(
    st: &mut ResponsesAccum,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<()> {
    responses_finish_reasoning(st, stream).await?;
    let msg_id = format!("msg_{}", st.resp_id);
    if st.message_started {
        let idx = st.message_index;
        write_sse_frame(
            stream,
            Some("response.output_text.done"),
            &json!({"type":"response.output_text.done","item_id":msg_id,"output_index":idx,"content_index":0,"text":st.text}).to_string(),
        )
        .await?;
        write_sse_frame(
            stream,
            Some("response.content_part.done"),
            &json!({"type":"response.content_part.done","item_id":msg_id,"output_index":idx,"content_index":0,"part":{"type":"output_text","text":st.text,"annotations":[]}}).to_string(),
        )
        .await?;
        write_sse_frame(
            stream,
            Some("response.output_item.done"),
            &json!({"type":"response.output_item.done","output_index":idx,"item":{"id":msg_id,"type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":st.text,"annotations":[]}]}}).to_string(),
        )
        .await?;
    }
    let mut output_index = st.next_output_index;
    st.tools.sort_by_key(|e| e.0);
    responses_emit_tools(st, stream, &mut output_index).await?;
    let ir = IrResponse {
        id: st.resp_id.clone(),
        model: model.to_string(),
        text: st.text.clone(),
        thinking: if st.reasoning_text.is_empty() {
            None
        } else {
            Some(st.reasoning_text.clone())
        },
        tool_calls: st
            .tools
            .iter()
            .enumerate()
            .map(|(i, (_oi, c, n, a))| (tool_call_id_or_index(c, i), n.clone(), a.clone()))
            .collect(),
        finish_reason: if !st.tools.is_empty() {
            "tool_calls".into()
        } else {
            st.finish_reason.clone().unwrap_or_else(|| "stop".into())
        },
        usage: IrUsage {
            input_tokens: st.usage.input.saturating_add(st.usage.cache_read),
            output_tokens: st.usage.output,
            ..Default::default()
        },
    };
    let full = to_openai_responses_response(&ir);
    let end_event = if full.get("status").and_then(Value::as_str) == Some("incomplete") {
        "response.incomplete"
    } else {
        "response.completed"
    };
    write_sse_frame(
        stream,
        Some(end_event),
        &json!({"type":end_event,"response":full}).to_string(),
    )
    .await
}

async fn drain_openai_events_to_responses(
    buf: &mut String,
    model: &str,
    stream: &mut TcpStream,
    st: &mut ResponsesAccum,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            if let Some(t) = v
                .pointer("/choices/0/delta/content")
                .and_then(Value::as_str)
            {
                if !t.is_empty() {
                    st.timing.mark_token();
                }
                responses_text_delta(st, model, t, stream).await?;
            }
            // Responses 客户端也应拿到思考增量；此前 reasoning_content 被整段丢弃。
            if let Some(r) = v
                .pointer("/choices/0/delta/reasoning_content")
                .or_else(|| v.pointer("/choices/0/delta/reasoning"))
                .and_then(Value::as_str)
            {
                if !r.is_empty() {
                    st.timing.mark_token();
                }
                responses_reasoning_delta(st, r, stream).await?;
            }
            for (oi, id, name, args) in openai_frame_tool_calls(&v) {
                if !name.is_empty() || !args.is_empty() {
                    st.timing.mark_token();
                }
                let slot = resp_tool_slot(st, oi);
                if !id.is_empty() {
                    slot.1 = id;
                }
                if !name.is_empty() {
                    slot.2 = name;
                }
                merge_tool_arguments(&mut slot.3, &args);
            }
            if let Some(fr) = v
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
            {
                st.finish_reason = Some(fr.to_string());
            }
            if let Some(u) = ir::extract_usage_from_value(&v, WireProtocolKind::OpenaiChat) {
                st.usage.merge(StreamUsage::from(u));
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

async fn drain_anthropic_events_to_responses(
    buf: &mut String,
    model: &str,
    stream: &mut TcpStream,
    st: &mut ResponsesAccum,
) -> std::io::Result<Option<String>> {
    let mut cursor = 0usize;
    let mut err: Option<String> = None;
    'frames: while let Some(rel) = buf[cursor..].find("\n\n") {
        let block = &buf[cursor..cursor + rel];
        cursor += rel + 2;
        for line in block.lines() {
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            // 上游用 200 + 错误帧回报失败时必须立刻中断，否则会被静默丢弃。
            // 但**不能直接 return**：已处理过的块还没从 buf 里消费掉，relay 的流尾
            // 会再 drain 一次，把同样的正文重复下发给客户端。
            if let Some(msg) = sse_error_frame_message(&v) {
                err = Some(msg);
                break 'frames;
            }
            match v.get("type").and_then(Value::as_str).unwrap_or("") {
                "content_block_start" => {
                    if v.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use")
                    {
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        let idv = v
                            .pointer("/content_block/id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = v
                            .pointer("/content_block/name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let slot = resp_tool_slot(st, bi);
                        slot.1 = idv;
                        slot.2 = name;
                        // 完整参数可能直接放在 content_block.input 里（见
                        // anthropic_tool_input_seed 的说明）。
                        if let Some(seed) = anthropic_tool_input_seed(&v) {
                            merge_tool_arguments(&mut resp_tool_slot(st, bi).3, &seed);
                        }
                    }
                }
                "content_block_delta" => {
                    if let Some(t) = v.pointer("/delta/text").and_then(Value::as_str) {
                        if !t.is_empty() {
                            st.timing.mark_token();
                        }
                        responses_text_delta(st, model, t, stream).await?;
                    }
                    if v.pointer("/delta/type").and_then(Value::as_str) == Some("thinking_delta") {
                        if let Some(t) = v.pointer("/delta/thinking").and_then(Value::as_str) {
                            if !t.is_empty() {
                                st.timing.mark_token();
                            }
                            responses_reasoning_delta(st, t, stream).await?;
                        }
                    }
                    if let Some(pj) = v.pointer("/delta/partial_json").and_then(Value::as_str) {
                        if !pj.is_empty() {
                            st.timing.mark_token();
                        }
                        let bi = v.get("index").and_then(Value::as_i64).unwrap_or(0);
                        merge_tool_arguments(&mut resp_tool_slot(st, bi).3, pj);
                    }
                }
                "message_start" => {
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                "message_delta" => {
                    if let Some(sr) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                        st.finish_reason = Some(sr.to_string());
                    }
                    if let Some(u) =
                        ir::extract_usage_from_value(&v, WireProtocolKind::AnthropicMessages)
                    {
                        st.usage.merge(StreamUsage::from(u));
                    }
                }
                _ => {}
            }
        }
    }
    if cursor > 0 {
        buf.drain(..cursor);
    }
    Ok(err)
}

/// OpenAI Chat 上游 → OpenAI Responses 客户端（文本实时增量，工具末尾整块）。
async fn relay_openai_chat_to_responses(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let mut st = new_responses_accum();
    responses_emit_created(&st, model, stream).await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    // 上游中途断流/传输错误必须显式上报（原因同 relay_openai_chat_to_anthropic）。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiResponses);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_openai_events_to_responses(&mut buf, model, stream, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) =
            drain_openai_events_to_responses(&mut buf, model, stream, &mut st).await?
        {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(err) = upstream_interrupted {
        // Responses 客户端：response.failed 显式终止，不伪造 response.completed。
        // 中断前已解析出的工具调用以 function_call item 帧补发，避免整轮工具调用作废。
        responses_finish_reasoning(&st, stream).await?;
        let mut tool_index = st.next_output_index;
        responses_emit_tools(&mut st, stream, &mut tool_index).await?;
        write_sse_frame(
            stream,
            Some("response.failed"),
            &json!({"type":"response.failed","response":{"id":format!("resp_{}",st.resp_id),"object":"response","status":"failed","model":model,"error":{"code":"upstream_stream_interrupted","message":format!("Upstream stream interrupted; this reply is incomplete: {err}")}}}).to_string(),
        )
        .await?;
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    responses_finish(&mut st, model, stream).await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

/// Anthropic 上游 → OpenAI Responses 客户端（文本实时增量，工具末尾整块）。
async fn relay_anthropic_to_responses(
    mut resp: reqwest::Response,
    model: &str,
    stream: &mut TcpStream,
) -> std::io::Result<StreamOutcome> {
    write_sse_head(stream).await?;
    let mut st = new_responses_accum();
    responses_emit_created(&st, model, stream).await?;
    let mut buf = String::new();
    let mut decoder = Utf8SseDecoder::default();
    // 上游中途断流/传输错误必须显式上报（原因同 relay_openai_chat_to_anthropic）。
    let mut upstream_interrupted: Option<String> = None;
    let mut total_bytes: u64 = 0;
    let keepalive_bytes = sse_keepalive_frame(WireProtocolKind::OpenaiResponses);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(idle_deadline) => {
                upstream_interrupted = Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                break;
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
            }
            res = resp.chunk() => match res {
                Ok(Some(bytes)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        upstream_interrupted = Some(
                            "Upstream stream response exceeded the size limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                    decoder.push_chunk(&bytes, &mut buf);
                    if let Some(msg) =
                        drain_anthropic_events_to_responses(&mut buf, model, stream, &mut st).await?
                    {
                        upstream_interrupted = Some(msg);
                        break;
                    }
                    if buf.len() > MAX_SSE_LINE_BUF_BYTES {
                        upstream_interrupted = Some(
                            "A single upstream stream frame exceeded the buffer limit; interrupted"
                                .to_string(),
                        );
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    upstream_interrupted = Some(format_reqwest_error_chain(e));
                    break;
                }
            }
        }
    }
    if upstream_interrupted.is_none() {
        decoder.finish(&mut buf);
        if !buf.trim().is_empty() && !buf.ends_with("\n\n") {
            buf.push_str("\n\n");
        }
        if let Some(msg) =
            drain_anthropic_events_to_responses(&mut buf, model, stream, &mut st).await?
        {
            upstream_interrupted.get_or_insert(msg);
        }
    }
    if let Some(err) = upstream_interrupted {
        // Responses 客户端：response.failed 显式终止，不伪造 response.completed。
        // 中断前已解析出的工具调用以 function_call item 帧补发，避免整轮工具调用作废。
        responses_finish_reasoning(&st, stream).await?;
        let mut tool_index = st.next_output_index;
        responses_emit_tools(&mut st, stream, &mut tool_index).await?;
        write_sse_frame(
            stream,
            Some("response.failed"),
            &json!({"type":"response.failed","response":{"id":format!("resp_{}",st.resp_id),"object":"response","status":"failed","model":model,"error":{"code":"upstream_stream_interrupted","message":format!("Upstream stream interrupted; this reply is incomplete: {err}")}}}).to_string(),
        )
        .await?;
        return Ok(StreamOutcome::aborted(st.usage, err).with_timing(st.timing));
    }
    responses_finish(&mut st, model, stream).await?;
    Ok(StreamOutcome::ok(st.usage).with_timing(st.timing))
}

/// 流式用量：含净输入、缓存读/写、输出与推理分量及是否上游实报标记。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub reasoning: u64,
    pub measured: bool,
}

impl From<IrUsage> for StreamUsage {
    fn from(u: IrUsage) -> Self {
        Self {
            input: u.input_tokens,
            output: u.output_tokens,
            cache_read: u.cache_read_tokens,
            cache_write: u.cache_write_tokens,
            reasoning: u.reasoning_tokens,
            measured: u.measured,
        }
    }
}

impl StreamUsage {
    pub(crate) fn total(&self) -> u64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.output)
    }

    fn merge(&mut self, other: Self) {
        self.input = self.input.max(other.input);
        self.output = self.output.max(other.output);
        self.cache_read = self.cache_read.max(other.cache_read);
        self.cache_write = self.cache_write.max(other.cache_write);
        self.reasoning = self.reasoning.max(other.reasoning);
        self.measured |= other.measured;
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct StreamTiming {
    pub first_token_at: Option<std::time::Instant>,
    pub last_token_at: Option<std::time::Instant>,
}

impl StreamTiming {
    fn mark_token(&mut self) {
        let now = std::time::Instant::now();
        self.first_token_at.get_or_insert(now);
        self.last_token_at = Some(now);
    }
}

/// 一次流式转发的结果：用量 + 是否被上游中断。
///
/// 中断（断流 / 空闲超时 / 超限）时客户端拿到的是「部分内容 + error 帧」，本轮并没有
/// 正常完成。调用方必须据此把路由观测改记为失败，否则观测页会把截断的请求统计成成功。
#[derive(Debug, Default, Clone)]
pub(crate) struct StreamOutcome {
    pub usage: StreamUsage,
    /// 上游中断原因；`None` 表示正常收尾
    pub interrupted: Option<String>,
    pub timing: StreamTiming,
}

impl StreamOutcome {
    fn ok(usage: StreamUsage) -> Self {
        Self {
            usage,
            interrupted: None,
            timing: StreamTiming::default(),
        }
    }

    fn aborted(usage: StreamUsage, reason: impl Into<String>) -> Self {
        Self {
            usage,
            interrupted: Some(reason.into()),
            timing: StreamTiming::default(),
        }
    }

    fn with_timing(mut self, timing: StreamTiming) -> Self {
        self.timing = timing;
        self
    }
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// 从一帧里取用量。只有帧内出现 `usage` 字样才解析，避免热路径上逐帧 JSON 解析。
fn usage_of_frame(frame: &[u8], protocol: WireProtocolKind) -> Option<StreamUsage> {
    if !bytes_contain(frame, b"usage") {
        return None;
    }
    let text = std::str::from_utf8(frame).ok()?;
    let payload = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("data:"))?
        .trim();
    let v: Value = serde_json::from_str(payload).ok()?;
    ir::extract_usage_from_value(&v, protocol).map(StreamUsage::from)
}

/// 快速判断当前 SSE 帧是否携带实际生成增量（文本 / 思考 / 工具参数），用于精确打点首字与末字时刻。
fn frame_has_token_delta(frame: &[u8], protocol: WireProtocolKind) -> bool {
    if !bytes_contain(frame, b"delta") {
        return false;
    }
    let Ok(text) = std::str::from_utf8(frame) else {
        return false;
    };
    let Some(payload) = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("data:"))
        .map(str::trim)
    else {
        return false;
    };
    if payload.is_empty() || payload == "[DONE]" {
        return false;
    }
    let Ok(v) = serde_json::from_str::<Value>(payload) else {
        return false;
    };
    match protocol {
        WireProtocolKind::OpenaiChat => {
            let Some(delta) = v.pointer("/choices/0/delta") else {
                return false;
            };
            if ["content", "reasoning_content", "reasoning"]
                .iter()
                .any(|k| {
                    delta
                        .get(k)
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty())
                })
            {
                return true;
            }
            delta
                .get("tool_calls")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter().any(|item| {
                        item.pointer("/function/name")
                            .and_then(Value::as_str)
                            .is_some_and(|s| !s.is_empty())
                            || item
                                .pointer("/function/arguments")
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                    })
                })
        }
        WireProtocolKind::AnthropicMessages => {
            if v.get("type").and_then(Value::as_str) != Some("content_block_delta") {
                return false;
            }
            let Some(delta) = v.get("delta") else {
                return false;
            };
            ["text", "thinking", "partial_json"].iter().any(|k| {
                delta
                    .get(k)
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            })
        }
        WireProtocolKind::OpenaiResponses => {
            v.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.ends_with(".delta"))
                && v.get("delta")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        }
    }
}

/// 切出下一个完整 SSE 帧（以空行为界，兼容 `\r\n`）。
fn take_sse_frame(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut i = 0;
    while i < buf.len() {
        if buf[i] == b'\n' {
            if buf.get(i + 1) == Some(&b'\n') {
                return Some(buf.drain(..i + 2).collect());
            }
            if buf.get(i + 1) == Some(&b'\r') && buf.get(i + 2) == Some(&b'\n') {
                return Some(buf.drain(..i + 3).collect());
            }
        }
        i += 1;
    }
    None
}

/// 构造「上游流中断」的终止帧。
///
/// OpenAI Chat 分支**不再**补 `data: [DONE]`：`[DONE]` 是正常收尾信号，跟在 error 后面
/// 会让部分客户端忽略错误、把截断内容当完整回合落库。中断语义统一为「只发 error，
/// 随后由连接关闭终止」。
///
/// Responses 分支必须给 `response.failed`：Responses 客户端只认自己协议里的失败事件，
/// 收到 OpenAI Chat 形状的 `data: {"error":{...}}` 会当成未知事件忽略，
/// 于是流以「没有 response.completed」结束——客户端表现为挂起或一句无信息量的报错。
fn stream_interrupt_frame(protocol: WireProtocolKind, model: &str, msg: &str) -> String {
    match protocol {
        WireProtocolKind::AnthropicMessages => format!(
            "event: error\ndata: {}\n\n",
            json!({
                "type": "error",
                "error": { "type": "api_error", "message": msg }
            })
        ),
        WireProtocolKind::OpenaiResponses => format!(
            "event: response.failed\ndata: {}\n\n",
            json!({
                "type": "response.failed",
                "response": {
                    "id": format!("resp_{}", &Uuid::new_v4().simple().to_string()[..12]),
                    "object": "response",
                    "status": "failed",
                    "model": model,
                    "error": { "code": "upstream_stream_interrupted", "message": msg }
                }
            })
        ),
        _ => format!(
            "data: {}\n\n",
            json!({
                "error": { "message": msg, "type": "stream_interrupted" }
            })
        ),
    }
}

/// 构造「上游以错误帧回报失败」时的终止帧。
///
/// 与 [`stream_interrupt_frame`] 的区别：中断是「传输断了」，上游错误是「上游明确说失败」。
/// 两者的 OpenAI 形状都是 `data: {"error":{...}}`，但错误类型要区分开——
/// 客户端据此判断「可重试」还是「本轮彻底失败」。
fn upstream_error_frame(protocol: WireProtocolKind, model: &str, msg: &str) -> String {
    match protocol {
        WireProtocolKind::AnthropicMessages => format!(
            "event: error\ndata: {}\n\n",
            json!({
                "type": "error",
                "error": { "type": "api_error", "message": msg }
            })
        ),
        WireProtocolKind::OpenaiResponses => format!(
            "event: response.failed\ndata: {}\n\n",
            json!({
                "type": "response.failed",
                "response": {
                    "id": format!("resp_{}", &Uuid::new_v4().simple().to_string()[..12]),
                    "object": "response",
                    "status": "failed",
                    "model": model,
                    "error": { "code": "upstream_error", "message": msg }
                }
            })
        ),
        _ => format!(
            "data: {}\n\n",
            json!({
                "error": { "message": msg, "type": "api_error" }
            })
        ),
    }
}

/// 识别「上游以 HTTP 200 + SSE 错误帧回报失败」。
///
/// 同协议透传路径此前把错误帧原样丢给客户端：OpenAI 形状的客户端收到的是
/// Anthropic 形状的 `event: error`（`{"type":"error","error":{...}}`），
/// 多数客户端只认 `data:` 里的 `choices`/`error`，于是表现为「成功但内容为空」——
/// 客户端不重试、网关还把这一轮记成 success，观测页完全看不到错误。
/// 真机实证：LobsterAI 账号被上游限流时返回的正是这种帧，网关轨迹记的是「成功」。
///
/// 跨协议的四个 relay 已经用 [`sse_error_frame_message`] 处理过同一类帧，
/// 这里把同协议透传补齐，口径保持一致。
fn upstream_error_frame_message(frame: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(frame).ok()?;
    for line in text.lines() {
        let Some(data) = line.trim().strip_prefix("data:") else {
            continue;
        };
        let data = data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        if let Some(msg) = sse_error_frame_message(&v) {
            return Some(msg);
        }
    }
    None
}

/// 将上游 SSE 响应逐帧转发给客户端（无 Content-Length，Connection: close）。
///
/// `guard` 存在时逐帧过一遍文本工具调用护栏（只对带 `tools` 的 OpenAI Chat 请求生效）；
/// 不存在时输出字节与上游完全一致，只是按帧重组。两种情形都会顺手收集 `usage`。
async fn relay_sse_stream(
    mut resp: reqwest::Response,
    stream: &mut TcpStream,
    protocol: WireProtocolKind,
    model: &str,
    mut guard: Option<textguard::TextCallGuard>,
) -> std::io::Result<StreamOutcome> {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nConnection: close\r\nX-Accel-Buffering: no\r\n\r\n";
    write_client_frame(stream, head.as_bytes()).await?;
    let mut total_bytes: u64 = 0;
    let mut pending: Vec<u8> = Vec::new();
    let mut usage = StreamUsage::default();
    let mut timing = StreamTiming::default();
    let keepalive_bytes = sse_keepalive_frame(protocol);
    let mut keepalive = tokio::time::interval(SSE_CLIENT_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    keepalive.tick().await;
    let mut idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
    loop {
        let interrupted_msg = tokio::select! {
            _ = tokio::time::sleep_until(idle_deadline) => {
                Some(SSE_IDLE_TIMEOUT_MESSAGE.to_string())
            }
            _ = keepalive.tick() => {
                write_client_frame(stream, keepalive_bytes).await?;
                continue;
            }
            res = resp.chunk() => match res {
                Ok(Some(chunk)) => {
                    idle_deadline = tokio::time::Instant::now() + SSE_RELAY_IDLE_TIMEOUT;
                    total_bytes = total_bytes.saturating_add(chunk.len() as u64);
                    if total_bytes > MAX_UPSTREAM_BODY {
                        Some("上游流式响应超过大小上限，已中断".to_string())
                    } else {
                        pending.extend_from_slice(&chunk);
                        while let Some(frame) = take_sse_frame(&mut pending) {
                            // 上游以 200 + 错误帧回报失败：必须显式终止，不能当正常内容透传。
                            // 1) 客户端拿到目标协议的 error 帧（原始帧可能是另一种协议的形状，
                            //    OpenAI 客户端多半解析不出来，只剩「成功但内容为空」）；
                            // 2) StreamOutcome 记为 aborted → 调用方把路由轨迹改记为失败，
                            //    否则观测页会把这一轮统计成成功。
                            if let Some(msg) = upstream_error_frame_message(&frame) {
                                // 与「流中断」分支保持一致：上游明确报错前，护栏可能已经扣住了
                                // 正文与待合成的 tool_calls。先补发这些内容，再补错误帧——
                                // 否则已经生成的这一段会凭空消失（上一版就是直接早退）。
                                if let Some(g) = guard.as_mut() {
                                    let tail = g.on_abort();
                                    if !tail.is_empty() {
                                        let _ = write_client_frame(stream, &tail).await;
                                    }
                                }
                                let _ = write_client_frame(
                                    stream,
                                    upstream_error_frame(protocol, model, &msg).as_bytes(),
                                )
                                .await;
                                return Ok(StreamOutcome::aborted(usage, msg).with_timing(timing));
                            }
                            if frame_has_token_delta(&frame, protocol) {
                                timing.mark_token();
                            }
                            if let Some(u) = usage_of_frame(&frame, protocol) {
                                usage.merge(u);
                            }
                            let out = match guard.as_mut() {
                                Some(g) => g.on_frame(&frame),
                                None => frame,
                            };
                            if !out.is_empty() {
                                write_client_frame(stream, &out).await?;
                            }
                        }
                        if pending.len() > MAX_SSE_LINE_BUF_BYTES {
                            Some("上游 SSE 单帧超过大小上限，已中断".to_string())
                        } else {
                            None
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => Some(format!("上游流式传输中断：{}", format_reqwest_error_chain(e))),
            }
        };
        if let Some(msg) = interrupted_msg {
            // 上游中断前护栏可能已扣住正文与待合成的 tool_calls：必须先补发，
            // 否则已生成的内容和工具调用会随中断一起丢失，客户端只拿到一个 error 帧，
            // 整轮请求（含已经解析出的工具调用）直接作废。
            // 若未超单帧缓冲上限且能形成独立边界，则先补发；超限的残缺原始缓冲不再裸写。
            if !pending.is_empty() && pending.len() <= MAX_SSE_LINE_BUF_BYTES {
                let mut out = match guard.as_mut() {
                    Some(g) => g.on_frame(&pending),
                    None => pending,
                };
                if !out.is_empty() {
                    if guard.is_none() && !out.ends_with(b"\n\n") && !out.ends_with(b"\n\r\n") {
                        out.extend_from_slice(b"\n\n");
                    }
                    let _ = write_client_frame(stream, &out).await;
                }
            }
            if let Some(g) = guard.as_mut() {
                // 中断场景：只补发被扣留的正文 + 已解析 tool_calls，绝不补发 finish_reason
                // 正常收尾帧。否则客户端会据首个 finish 判定本轮已完成并落历史，紧随其后的
                // error 帧被忽略或造成状态冲突（违反「中断不伪造收尾」契约）。
                let tail = g.on_abort();
                if !tail.is_empty() {
                    let _ = write_client_frame(stream, &tail).await;
                }
            }
            // 上游流中途断开时补一帧结构化错误再收尾。旧逻辑直接 break，
            // 客户端只看到连接被截断，于是报「unexpected end of stream」
            // 这类与真实原因无关的协议错误。
            let frame = stream_interrupt_frame(protocol, model, &msg);
            let _ = write_client_frame(stream, frame.as_bytes()).await;
            return Ok(StreamOutcome::aborted(usage, msg).with_timing(timing));
        }
    }
    // 残余（上游没给结尾空行）也走一遍错误检测、用量提取与护栏
    if !pending.is_empty() {
        if let Some(msg) = upstream_error_frame_message(&pending) {
            if let Some(g) = guard.as_mut() {
                let tail = g.on_abort();
                if !tail.is_empty() {
                    let _ = write_client_frame(stream, &tail).await;
                }
            }
            let _ = write_client_frame(
                stream,
                upstream_error_frame(protocol, model, &msg).as_bytes(),
            )
            .await;
            return Ok(StreamOutcome::aborted(usage, msg).with_timing(timing));
        }
        if frame_has_token_delta(&pending, protocol) {
            timing.mark_token();
        }
        if let Some(u) = usage_of_frame(&pending, protocol) {
            usage.merge(u);
        }
        let mut out = match guard.as_mut() {
            Some(g) => g.on_frame(&pending),
            None => pending,
        };
        if !out.is_empty() {
            if guard.is_none() && !out.ends_with(b"\n\n") && !out.ends_with(b"\n\r\n") {
                out.extend_from_slice(b"\n\n");
            }
            write_client_frame(stream, &out).await?;
        }
    }
    if let Some(g) = guard.as_mut() {
        let tail = g.on_end();
        if !tail.is_empty() {
            write_client_frame(stream, &tail).await?;
        }
    }
    Ok(StreamOutcome::ok(usage).with_timing(timing))
}

async fn call_upstream_member(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
) -> Result<(u16, String), String> {
    if !crate::plugins::registry::global_is_plugin_enabled(&member.tool_id) {
        return Err(format!(
            "Egress channel {} is disabled; request rejected",
            member.tool_id
        ));
    }
    if let Some(transport) = crate::plugins::registry::global_egress_transport(&member.tool_id) {
        return transport
            .call_buffered_with_patch(member, cred, ir_req, upstream_model, auth_patch_tx)
            .await;
    }
    if !standard_http_fallback_allowed(&member.tool_id) {
        return Err(format!(
            "Egress plugin {} provides no usable transport; request rejected (reinstall or enable the plugin)",
            member.tool_id
        ));
    }
    call_standard_http_buffered(
        member,
        cred,
        ir_req,
        upstream_model,
        StandardHttpOptions::default_with_base("https://api.openai.com"),
    )
    .await
}

pub(crate) async fn call_standard_http_buffered(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
    opts: StandardHttpOptions<'_>,
) -> Result<(u16, String), String> {
    let client = limited_redirect_long_running_http_client();
    let (base_url, token, extra_headers, cred_extra_headers) =
        resolve_standard_http_auth(member, cred, &opts)?;
    let (_, bare_upstream_model) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare_upstream_model);
    let protocol = opts
        .explicit_protocol
        .unwrap_or_else(|| upstream_model_protocol(&member.tool_id, &wire_model));
    let constraints =
        crate::plugins::registry::global_egress_profile(&member.tool_id).map(|p| p.constraints);
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(ir_req.thinking, &member.tool_id, protocol, max_output);
    let url = crate::domain::build_upstream_endpoint(&base_url, protocol);
    let body = match protocol {
        WireProtocolKind::AnthropicMessages => {
            to_upstream_anthropic_body(ir_req, &wire_model, false, thinking.anthropic_budget)
        }
        WireProtocolKind::OpenaiResponses => to_upstream_openai_responses_body(
            ir_req,
            &wire_model,
            false,
            constraints.as_ref(),
            thinking.responses_effort,
        ),
        WireProtocolKind::OpenaiChat => {
            to_upstream_openai_chat_body(ir_req, &wire_model, false, thinking.chat_effort)
        }
    };
    let mut req = client.post(&url).json(&body);
    req = apply_standard_http_auth(req, protocol, &token, &opts);
    for (k, v) in opts.plugin_headers {
        if !k.trim().is_empty() && !v.trim().is_empty() && !is_denied_custom_header(k) {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    // 厂商级 extra_headers（plugin_headers）与凭据级 extra_headers_json 可能是
    // 同一份配置（两路下发）：同名头去重，避免 reqwest append 语义出现重复值
    for (k, v) in &cred_extra_headers {
        if opts
            .plugin_headers
            .iter()
            .any(|(pk, _)| pk.eq_ignore_ascii_case(k))
        {
            continue;
        }
        req = req.header(k.as_str(), v.as_str());
    }
    for (k, v) in &extra_headers {
        req = req.header(*k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("上游请求失败: {}", e.without_url()))?;
    let code = resp.status().as_u16();
    let text = read_bounded_response_text(resp, "standard_http").await?;
    Ok((code, text))
}

pub(crate) async fn call_minimax_buffered(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<(u16, String), String> {
    let client = long_running_http_client();
    let (base_url, token, extra_headers) = resolve_upstream_auth_with_default(
        member,
        cred,
        "https://agent.minimax.cn/mavis/api/v1/llm",
    )?;
    let (_, bare_upstream_model) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare_upstream_model);
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v1/messages");
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(
        ir_req.thinking,
        &member.tool_id,
        WireProtocolKind::AnthropicMessages,
        max_output,
    );
    let body = to_upstream_anthropic_body(ir_req, &wire_model, false, thinking.anthropic_budget);
    let mut req = client
        .post(&url)
        .json(&body)
        .bearer_auth(&token)
        .header("x-api-key", "minimax-agent")
        .header("anthropic-version", "2023-06-01")
        .header("X-Mavis-Session-Id", Uuid::new_v4().to_string());
    for (k, v) in &extra_headers {
        req = req.header(*k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("上游请求失败: {}", e.without_url()))?;
    let code = resp.status().as_u16();
    let text = read_bounded_response_text(resp, "minimax").await?;
    Ok((code, text))
}

/// 以流式方式向 WorkBuddy 上游发起请求，返回未读取 body 的响应。
///
/// 与 `call_workbuddy_buffered` 保持相同的请求头、请求体清洗与「11128 渠道封禁后
/// 把 system 挪进 user 重试一次」策略，但成功时直接把 SSE 响应交给调用方逐帧转发，
/// 避免整段缓冲后才下发导致的 TTFB 劣化。
pub(crate) async fn send_workbuddy_stream(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<reqwest::Response, String> {
    let client = streaming_http_client();
    let (base_url, token, extra_headers) =
        resolve_upstream_auth_with_default(member, cred, "https://copilot.tencent.com")?;
    let (_, bare_upstream_model) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare_upstream_model);
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(
        ir_req.thinking,
        &member.tool_id,
        WireProtocolKind::OpenaiChat,
        max_output,
    );
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v2/chat/completions");
    let mut body = to_upstream_openai_chat_body(ir_req, &wire_model, true, thinking.chat_effort);
    sanitize_workbuddy_chat_body(&mut body);

    for attempt in 0..2 {
        let mut req = client
            .post(&url)
            .json(&body)
            .bearer_auth(&token)
            .header("X-Conversation-ID", Uuid::new_v4().simple().to_string())
            .header(
                "X-Conversation-Request-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header(
                "X-Conversation-Message-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header("X-Request-ID", Uuid::new_v4().simple().to_string())
            .header("Accept", "text/event-stream");
        for (k, v) in &extra_headers {
            req = req.header(*k, v);
        }

        let resp = send_with_head_timeout(req, "").await?;
        if resp.status().is_success() || attempt == 1 {
            return Ok(resp);
        }
        let code = resp.status().as_u16();
        // 只有 400 可能是渠道封禁（11128）；其它状态码的响应体不在这里消费，
        // 原样交还上层做 401 刷新 / 429 冷却 / 故障转移。
        if code != 400 {
            return Ok(resp);
        }
        let text = read_bounded_response_text(resp, "workbuddy").await?;
        if is_workbuddy_channel_blocked(code, &text) && move_system_to_user_for_workbuddy(&mut body)
        {
            continue;
        }
        return Err(format!("WorkBuddy upstream returned HTTP {code}: {text}"));
    }
    unreachable!()
}

pub(crate) async fn call_workbuddy_buffered(
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    upstream_model: &str,
) -> Result<(u16, String), String> {
    let client = long_running_http_client();
    let (base_url, token, extra_headers) =
        resolve_upstream_auth_with_default(member, cred, "https://copilot.tencent.com")?;
    let (_, bare_upstream_model) = crate::domain::split_scoped_model_id(upstream_model);
    let wire_model = resolve_vendor_wire_model_id(&member.tool_id, bare_upstream_model);
    let max_output =
        crate::domain::resolve_model_limits(Some(member.tool_id.as_str()), &wire_model).1;
    let thinking = plan_thinking(
        ir_req.thinking,
        &member.tool_id,
        WireProtocolKind::OpenaiChat,
        max_output,
    );
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/v2/chat/completions");
    let mut body = to_upstream_openai_chat_body(ir_req, &wire_model, true, thinking.chat_effort);
    sanitize_workbuddy_chat_body(&mut body);

    for attempt in 0..2 {
        let mut req = client
            .post(&url)
            .json(&body)
            .bearer_auth(&token)
            .header("X-Conversation-ID", Uuid::new_v4().simple().to_string())
            .header(
                "X-Conversation-Request-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header(
                "X-Conversation-Message-ID",
                Uuid::new_v4().simple().to_string(),
            )
            .header("X-Request-ID", Uuid::new_v4().simple().to_string())
            .header("Accept", "text/event-stream");
        for (k, v) in &extra_headers {
            req = req.header(*k, v);
        }

        let resp = send_with_head_timeout(req, "").await?;
        let code = resp.status().as_u16();
        let text = read_bounded_response_text(resp, "workbuddy").await?;
        if attempt == 0
            && is_workbuddy_channel_blocked(code, &text)
            && move_system_to_user_for_workbuddy(&mut body)
        {
            continue;
        }
        return Ok((code, text));
    }
    unreachable!()
}

/// 缓冲路径的统一出口：解析上游响应，再把「写在正文里的工具调用」读成结构化调用。
///
/// 缓冲路径（WorkBuddy / 码道 / 龙虾 / API 资产）拿到的是一整段文本，路上没有流式护栏，
/// 上游若把调用写进正文，客户端就只会看到一堆标记、且拿不到任何调用。规则与流式护栏
/// 一致：不自洽就原文交回，绝不吞正文。
fn parse_upstream_response_body(body_txt: &str, model: &str, tool_names: &[String]) -> IrResponse {
    let mut resp = parse_upstream_response_body_raw(body_txt, model);
    let split = textcalls::split_text_calls(&resp.text, tool_names);
    if split.text != resp.text {
        resp.text = split.text;
    }
    if resp.tool_calls.is_empty() && !split.calls.is_empty() {
        resp.tool_calls = split
            .calls
            .into_iter()
            .enumerate()
            .map(|(i, c)| (format!("call_{i}"), c.name, c.arguments))
            .collect();
    }
    // 有调用就必须以 tool_calls 收尾：上游常把带调用的回答也报成 stop，
    // 客户端据此判定「本轮只是普通回复」，工具不会被执行
    if !resp.tool_calls.is_empty()
        && (resp.finish_reason.is_empty() || resp.finish_reason == "stop")
    {
        resp.finish_reason = "tool_calls".to_string();
    }
    resp
}

fn parse_upstream_response_body_raw(body_txt: &str, model: &str) -> IrResponse {
    let trimmed_body = body_txt.trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(trimmed_body) {
        if parsed.is_object() {
            if let Some(ir_resp) = parse_openai_responses_json(&parsed, model) {
                return ir_resp;
            }
            let mut text = parsed
                .pointer("/choices/0/message/content")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default();
            let mut thinking = parsed
                .pointer("/choices/0/message/reasoning_content")
                .or_else(|| parsed.pointer("/choices/0/message/reasoning"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_default();
            let mut tool_calls: Vec<(String, String, String)> = parsed
                .pointer("/choices/0/message/tool_calls")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .filter_map(|(idx, tc)| {
                            let name = tc
                                .pointer("/function/name")
                                .or_else(|| tc.pointer("/function_call/name"))
                                .and_then(Value::as_str)?;
                            let id = tc
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("call_{idx}"));
                            let args = tc
                                .pointer("/function/arguments")
                                .or_else(|| tc.pointer("/function_call/arguments"))
                                .and_then(Value::as_str)
                                .unwrap_or("{}")
                                .to_string();
                            Some((id, name.to_string(), args))
                        })
                        .collect()
                })
                .unwrap_or_default();
            // 旧式单调用 `message.function_call`（OpenAI 早期的函数调用形态，仍在上游流通）
            if let Some(fc) = parsed
                .pointer("/choices/0/message/function_call")
                .filter(|v| v.is_object())
            {
                if let Some(name) = fc.get("name").and_then(Value::as_str) {
                    let args = fc
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string();
                    tool_calls.push((format!("call_{}", tool_calls.len()), name.to_string(), args));
                }
            }
            // 正文有时以内容块数组下发（`[{type:"text",text:"…"}]`），只认字符串会整段丢失
            if text.is_empty() {
                if let Some(parts) = parsed
                    .pointer("/choices/0/message/content")
                    .and_then(Value::as_array)
                {
                    for part in parts {
                        if let Some(s) = part.get("text").and_then(Value::as_str) {
                            text.push_str(s);
                        }
                    }
                }
            }

            if let Some(blocks) = parsed.get("content").and_then(Value::as_array) {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(s) = block.get("text").and_then(Value::as_str) {
                                text.push_str(s);
                            }
                        }
                        Some("thinking") => {
                            if let Some(s) = block.get("thinking").and_then(Value::as_str) {
                                thinking.push_str(s);
                            }
                        }
                        Some("tool_use") => {
                            if let Some(name) = block.get("name").and_then(Value::as_str) {
                                let id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| format!("call_{}", tool_calls.len()));
                                let args = block
                                    .get("input")
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "{}".into());
                                tool_calls.push((id, name.to_string(), args));
                            }
                        }
                        _ => {}
                    }
                }
            }

            let finish_reason = parsed
                .pointer("/choices/0/finish_reason")
                .or_else(|| parsed.get("stop_reason"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    if tool_calls.is_empty() {
                        "stop".into()
                    } else {
                        "tool_calls".into()
                    }
                });
            let usage = ir::extract_usage_auto(&parsed).unwrap_or_default();
            return IrResponse {
                id: Uuid::new_v4().simple().to_string()[..12].to_string(),
                model: model.to_string(),
                text,
                thinking: if thinking.is_empty() {
                    None
                } else {
                    Some(thinking)
                },
                tool_calls,
                finish_reason,
                usage,
            };
        }
    }

    if let Some(ir_resp) = parse_openai_responses_sse(body_txt, model) {
        return ir_resp;
    }

    let mut text = String::new();
    let mut thinking = String::new();
    let mut tool_calls_map: std::collections::BTreeMap<usize, (String, String, String)> =
        std::collections::BTreeMap::new();
    let mut finish_reason: Option<String> = None;
    let mut sse_usage = StreamUsage::default();
    let mut saw_sse_data = false;

    for line in body_txt.lines() {
        let trimmed = line.trim();
        let Some(raw_data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = raw_data.trim();
        if data.is_empty() || data == "[DONE]" {
            saw_sse_data = true;
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        saw_sse_data = true;

        if let Some(u) = ir::extract_usage_auto(&chunk) {
            sse_usage.merge(StreamUsage::from(u));
        }

        if let Some(c0) = chunk.pointer("/choices/0") {
            if let Some(fr) = c0.get("finish_reason").and_then(Value::as_str) {
                finish_reason = Some(fr.to_string());
            }
            if let Some(delta) = c0.get("delta") {
                if let Some(s) = delta.get("content").and_then(Value::as_str) {
                    text.push_str(s);
                }
                if let Some(r) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                {
                    thinking.push_str(r);
                }
            }
            for (oi, id, name, args) in openai_frame_tool_calls(&chunk) {
                let idx = oi.max(0) as usize;
                let entry = tool_calls_map
                    .entry(idx)
                    .or_insert_with(|| (format!("call_{idx}"), String::new(), String::new()));
                if !id.is_empty() {
                    entry.0 = id;
                }
                if !name.is_empty() {
                    entry.1 = name;
                }
                merge_tool_arguments(&mut entry.2, &args);
            }
        }

        match chunk.get("type").and_then(Value::as_str) {
            Some("message_start") => {}
            Some("content_block_start") => {
                let idx = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if chunk.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use")
                {
                    let id = chunk
                        .pointer("/content_block/id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{idx}"));
                    let name = chunk
                        .pointer("/content_block/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    tool_calls_map.insert(idx, (id, name, String::new()));
                    // 非流式上游也可能把完整参数放在 content_block.input 里。
                    if let Some(seed) = anthropic_tool_input_seed(&chunk) {
                        if let Some(entry) = tool_calls_map.get_mut(&idx) {
                            merge_tool_arguments(&mut entry.2, &seed);
                        }
                    }
                }
            }
            Some("content_block_delta") => {
                let idx = chunk.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = chunk.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(s) = delta.get("text").and_then(Value::as_str) {
                                text.push_str(s);
                            }
                        }
                        Some("thinking_delta") => {
                            if let Some(s) = delta.get("thinking").and_then(Value::as_str) {
                                thinking.push_str(s);
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(s) = delta.get("partial_json").and_then(Value::as_str) {
                                let entry = tool_calls_map.entry(idx).or_insert_with(|| {
                                    (format!("call_{idx}"), String::new(), String::new())
                                });
                                merge_tool_arguments(&mut entry.2, s);
                            }
                        }
                        _ => {
                            if let Some(s) = delta.get("text").and_then(Value::as_str) {
                                text.push_str(s);
                            }
                        }
                    }
                }
            }
            Some("message_delta") => {
                if let Some(sr) = chunk.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    finish_reason = Some(sr.to_string());
                }
            }
            _ => {}
        }
    }

    if !saw_sse_data && !trimmed_body.is_empty() {
        text = body_txt.to_string();
    }

    let tool_calls: Vec<(String, String, String)> = tool_calls_map
        .into_values()
        .filter(|(_, name, _)| !name.is_empty())
        .collect();
    let final_finish = finish_reason.unwrap_or_else(|| {
        if tool_calls.is_empty() {
            "stop".into()
        } else {
            "tool_calls".into()
        }
    });

    IrResponse {
        id: Uuid::new_v4().simple().to_string()[..12].to_string(),
        model: model.to_string(),
        text,
        thinking: if thinking.is_empty() {
            None
        } else {
            Some(thinking)
        },
        tool_calls,
        finish_reason: final_finish,
        usage: IrUsage {
            input_tokens: sse_usage.input,
            output_tokens: sse_usage.output,
            cache_read_tokens: sse_usage.cache_read,
            cache_write_tokens: sse_usage.cache_write,
            reasoning_tokens: sse_usage.reasoning,
            measured: sse_usage.measured,
        },
    }
}

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const CONN_READ_TIMEOUT_SECS: u64 = 30;

fn conn_read_timeout() -> std::time::Duration {
    std::time::Duration::from_secs(CONN_READ_TIMEOUT_SECS)
}

fn conn_timeout_err() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "connection read timeout")
}

async fn read_exact_incremental<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    target: &mut Vec<u8>,
    len: usize,
) -> std::io::Result<()> {
    let mut remaining = len;
    let mut tmp = [0u8; 8192];
    while remaining > 0 {
        let to_read = remaining.min(tmp.len());
        let n = tokio::time::timeout(conn_read_timeout(), reader.read(&mut tmp[..to_read]))
            .await
            .map_err(|_| conn_timeout_err())??;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected eof while reading request body",
            ));
        }
        target.extend_from_slice(&tmp[..n]);
        remaining -= n;
    }
    Ok(())
}

/// `read_line_capped` 的错误：`TooLong` 由调用方映射为对应 HTTP 响应码（414/431）。
enum ReadLineError {
    Io(std::io::Error),
    TooLong,
}

/// 单行限量读取。`read_line` 会先把整行（无长度上限）读进内存、之后调用方才检查
/// 总量上限——一条不带换行的超长行可以在检查生效前把内存撑爆（防护形同虚设，
/// 本机任意进程无需令牌即可触发）。这里用 `take(cap + 1)` 限量读取，超限即报错。
async fn read_line_capped(
    reader: &mut BufReader<&mut TcpStream>,
    cap: usize,
    out: &mut String,
) -> Result<usize, ReadLineError> {
    let mut raw: Vec<u8> = Vec::with_capacity(256);
    let mut taken = (&mut *reader).take((cap + 1) as u64);
    let n = tokio::time::timeout(conn_read_timeout(), taken.read_until(b'\n', &mut raw))
        .await
        .map_err(|_| ReadLineError::Io(conn_timeout_err()))?
        .map_err(ReadLineError::Io)?;
    if raw.len() > cap {
        return Err(ReadLineError::TooLong);
    }
    out.push_str(&String::from_utf8_lossy(&raw));
    Ok(n)
}

/// 读取 `Transfer-Encoding: chunked` 请求体，带总大小上限与逐块读超时。
async fn read_chunked_body(reader: &mut BufReader<&mut TcpStream>) -> std::io::Result<Vec<u8>> {
    let mut body: Vec<u8> = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = match read_line_capped(reader, 1024, &mut size_line).await {
            Ok(n) => n,
            Err(ReadLineError::TooLong) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "chunk size line too long",
                ));
            }
            Err(ReadLineError::Io(e)) => return Err(e),
        };
        if n == 0 {
            break;
        }
        let size_str = size_line.trim().split(';').next().unwrap_or("").trim();
        if size_str.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "empty chunk size",
            ));
        }
        let size = usize::from_str_radix(size_str, 16).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid chunk size")
        })?;
        if size == 0 {
            break;
        }
        if body.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunked body exceeds limit",
            ));
        }
        read_exact_incremental(reader, &mut body, size).await?;
        let mut crlf = [0u8; 2];
        tokio::time::timeout(conn_read_timeout(), reader.read_exact(&mut crlf))
            .await
            .map_err(|_| conn_timeout_err())??;
    }
    Ok(body)
}

async fn handle_http_connection(
    mut stream: TcpStream,
    runtime: Arc<GatewayRuntime>,
    db: Arc<QwitchDatabase>,
    master_key: [u8; 32],
    _adapters: Arc<HashMap<String, Arc<dyn ToolAdapter>>>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(&mut stream);
    let mut request_line = String::new();
    let n = match read_line_capped(&mut reader, MAX_REQUEST_LINE_BYTES, &mut request_line).await {
        Ok(n) => n,
        Err(ReadLineError::TooLong) => {
            return write_http_response(
                stream_from_reader(reader),
                "414 URI Too Long",
                "application/json",
                br#"{"error":"Request line too long"}"#,
                &[],
            )
            .await;
        }
        Err(ReadLineError::Io(e)) => return Err(e),
    };
    if n == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain",
            b"Bad Request",
            &[],
        )
        .await;
    }
    let method = parts[0].to_string();
    let full_target = parts[1];
    let (path, _query_str) = match full_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q),
        None => (full_target.to_string(), ""),
    };

    let mut headers: HashMap<String, String> = HashMap::new();
    let mut content_len: usize = 0;
    let mut header_bytes = request_line.len();
    loop {
        let mut line = String::new();
        let n = match read_line_capped(&mut reader, MAX_HEADER_BYTES, &mut line).await {
            Ok(n) => n,
            Err(ReadLineError::TooLong) => {
                return write_http_response(
                    stream_from_reader(reader),
                    "431 Request Header Fields Too Large",
                    "application/json",
                    br#"{"error":"Headers too large"}"#,
                    &[],
                )
                .await;
            }
            Err(ReadLineError::Io(e)) => return Err(e),
        };
        if n == 0 {
            break;
        }
        header_bytes += n;
        if header_bytes > MAX_HEADER_BYTES {
            return write_http_response(
                stream_from_reader(reader),
                "431 Request Header Fields Too Large",
                "application/json",
                br#"{"error":"Headers too large"}"#,
                &[],
            )
            .await;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                let Ok(parsed) = val.parse::<usize>() else {
                    return write_http_response(
                        stream_from_reader(reader),
                        "400 Bad Request",
                        "application/json",
                        br#"{"error":"Invalid Content-Length"}"#,
                        &[],
                    )
                    .await;
                };
                content_len = parsed;
            }
            headers.insert(key, val);
        }
    }

    // 环回安全校验：防 DNS Rebinding 与浏览器跨站注入
    let host_hdr = headers.get("host").map(String::as_str).unwrap_or("");
    if !is_valid_loopback_host(host_hdr) {
        return write_http_response(
            stream_from_reader(reader),
            "403 Forbidden",
            "application/json",
            br#"{"error":"Invalid Host header"}"#,
            &[],
        )
        .await;
    }
    let has_browser_origin = headers.contains_key("origin");
    let cross_site = headers
        .get("sec-fetch-site")
        .is_some_and(|s| s.eq_ignore_ascii_case("cross-site"));
    if has_browser_origin || cross_site {
        return write_http_response(
            stream_from_reader(reader),
            "403 Forbidden",
            "application/json",
            br#"{"error":"Browser cross-origin blocked"}"#,
            &[],
        )
        .await;
    }

    // 强制鉴权前置：未授权请求在读 body 之前就拒绝。body 上限 16MB，旧顺序
    // 先读满再 401，本机任意进程（无需令牌）可白白消耗内存与 IO。
    let auth_token = headers
        .get("authorization")
        .and_then(|s| {
            s.strip_prefix("Bearer ")
                .or_else(|| s.strip_prefix("bearer "))
        })
        .or_else(|| headers.get("x-api-key").map(String::as_str))
        .unwrap_or("");
    // 调用方身份只接受网关绑定令牌：内置 Agent，或注册表中已启用的外部 Ingress 插件。
    // 外部 Ingress 同样需要参与鉴权，否则其注入的客户端配置永远无法访问网关。
    let caller_agent_id = match agent_id_from_token(auth_token) {
        Some(builtin) => Some(builtin.as_str().to_string()),
        None => crate::plugins::snapshot::global_registry_snapshot().and_then(|snapshot| {
            let candidates = snapshot
                .ingress_plugins
                .keys()
                .filter(|id| snapshot.is_enabled(id))
                .cloned()
                .collect::<Vec<_>>();
            agent_id_str_from_token(auth_token, &candidates)
        }),
    };
    let Some(caller_agent_id) = caller_agent_id else {
        return write_http_response(
            stream_from_reader(reader),
            "401 Unauthorized",
            "application/json",
            br#"{"error":"Missing or invalid gateway binding token"}"#,
            &[],
        )
        .await;
    };
    // 插件停用/移除后，即使客户端仍持有旧 token，也必须立即拒绝。
    if !crate::plugins::registry::global_is_plugin_enabled(&caller_agent_id) {
        return write_http_response(
            stream_from_reader(reader),
            "403 Forbidden",
            "application/json",
            br#"{"error":"Agent plugin is disabled"}"#,
            &[],
        )
        .await;
    }

    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let body_bytes: Vec<u8> = if is_chunked {
        match read_chunked_body(&mut reader).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                return write_http_response(
                    stream_from_reader(reader),
                    "413 Payload Too Large",
                    "application/json",
                    br#"{"error":"Request body too large"}"#,
                    &[],
                )
                .await;
            }
            Err(e) => return Err(e),
        }
    } else {
        if content_len > MAX_BODY_BYTES {
            return write_http_response(
                stream_from_reader(reader),
                "413 Payload Too Large",
                "application/json",
                br#"{"error":"Request body too large"}"#,
                &[],
            )
            .await;
        }
        let mut buf = Vec::with_capacity(content_len.min(64 * 1024));
        if content_len > 0 {
            read_exact_incremental(&mut reader, &mut buf, content_len).await?;
        }
        buf
    };
    let stream = stream_from_reader(reader);

    // WebSocket Upgrade 426 降级（Codex Desktop Responses 自动降级 HTTP SSE）
    if headers
        .get("upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
    {
        return write_http_response(
            stream,
            "426 Upgrade Required",
            "application/json",
            br#"{"error":"WebSocket disabled; use HTTP SSE POST"}"#,
            &[("Upgrade", "HTTP/1.1"), ("Connection", "Upgrade")],
        )
        .await;
    }

    // 调用方身份已经在鉴权阶段由绑定令牌唯一确定，不再信任 query、User-Agent
    // 或 actor 头等客户端可伪造的 ambient 信息。
    let caller_agent = TargetAgentId::from_id(&caller_agent_id);

    let cooldowns = runtime.cooldown_snapshot();
    // 号池与 Agent 绑定走 1.5s TTL 快照缓存：同一波并发请求只需查询一次 SQLite
    // 并解密一次凭据；存储失败时返回脱敏 500，而不是把空号池伪装成「无可用账号」。
    let (pools, stored_bindings) = match runtime.routing_snapshot(|| {
        let pools = db
            .list_pools(&master_key, &cooldowns)
            .map_err(|e| e.to_string())?;
        let bindings = db.get_stored_agent_bindings().map_err(|e| e.to_string())?;
        Ok((pools, bindings))
    }) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            eprintln!("[qwitch][gateway] 读取路由快照失败: {e}");
            return write_http_response(
                stream,
                "500 Internal Server Error",
                "application/json",
                br#"{"error":"gateway storage unavailable"}"#,
                &[],
            )
            .await;
        }
    };

    // 跨池隔离：
    // - 绑定记录存在但 mounted_pool_ids 为空：说明该 Agent 已被显式解绑，必须拒绝，
    //   否则客户端持有的旧 token 仍可路由到全部号池；
    // - 外部 Ingress 完全没有绑定记录：同样拒绝。外部入口由用户显式安装并挂载，
    //   不存在「旧客户端默认全池」的兼容需求；
    // - 内置 Agent 没有绑定记录：保留旧客户端的默认全池行为；
    // - 绑定记录非空：把可路由范围收敛到挂载池，避免跨池同名模型串用。
    let mounted_for_caller: Option<Vec<String>> = stored_bindings
        .iter()
        .find(|b| b.agent_id.as_str() == caller_agent_id.as_str())
        .map(|b| b.mounted_pool_ids.clone());
    let unmounted = mounted_for_caller
        .as_ref()
        .is_some_and(|ids| ids.is_empty())
        || (mounted_for_caller.is_none() && caller_agent.is_none());
    if unmounted {
        return write_http_response(
            stream,
            "403 Forbidden",
            "application/json",
            br#"{"error":"Agent has no mounted pools"}"#,
            &[],
        )
        .await;
    }
    let routed_pools: Vec<AccountPool> = match &mounted_for_caller {
        Some(ids) => pools
            .iter()
            .filter(|p| ids.iter().any(|id| id == &p.id))
            .cloned()
            .collect(),
        None => pools.clone(),
    };

    if method == "GET" && path == "/v1/models" {
        let mounted_ids = mounted_for_caller.clone().unwrap_or_else(|| {
            pools
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.id.clone())
                .collect()
        });
        let exposed = compute_ingress_exposed_models(
            caller_agent,
            &mounted_ids,
            None,
            &pools,
            chrono::Utc::now().timestamp_millis(),
        );
        let first_id = exposed.first().map(|m| m.wire_model_id.clone());
        let last_id = exposed.last().map(|m| m.wire_model_id.clone());
        let data: Vec<Value> = exposed
            .into_iter()
            .map(|m| {
                let (scoped_tid, bare_mid) = crate::domain::split_scoped_model_id(&m.model_id);
                let tool_id = scoped_tid.map(ToOwned::to_owned).or_else(|| {
                    pools
                        .iter()
                        .find(|p| p.id == m.pool_id)
                        .and_then(|p| {
                            p.members.iter().find(|mb| {
                                mb.supported_models.iter().any(|s| {
                                    s == &m.model_id
                                        || crate::domain::split_scoped_model_id(s).1 == bare_mid
                                })
                            })
                        })
                        .map(|mb| mb.tool_id.clone())
                });
                let mut item = json!({
                    "id": m.wire_model_id,
                    "object": "model",
                    "type": "model",
                    "name": m.display_name,
                    "display_name": m.display_name,
                    "created": 1735689600,
                    "created_at": "2025-01-01T00:00:00Z",
                    "owned_by": format!("qwitch:{}", m.pool_id),
                    "vendor_wire_id": resolve_vendor_wire_model_id(
                        tool_id.as_deref().unwrap_or("workbuddy"),
                        bare_mid,
                    )
                });
                // tool_id 未知时不硬编码兜底，直接省略该字段，避免给客户端错误的归属信息
                if let Some(tid) = tool_id {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("tool_id".into(), json!(tid));
                    }
                }
                if let Some(obj) = item.as_object_mut() {
                    if let Some(ctx) = m.context_window {
                        obj.insert("context_window".into(), json!(ctx));
                    }
                    if let Some(max_out) = m.max_output_tokens {
                        obj.insert("max_output_tokens".into(), json!(max_out));
                    }
                    obj.insert("supports_reasoning".into(), json!(m.supports_reasoning));
                }
                item
            })
            .collect();
        let out = json!({
            "object": "list",
            "data": data,
            "has_more": false,
            "first_id": first_id,
            "last_id": last_id
        });
        return write_http_response(
            stream,
            "200 OK",
            "application/json",
            out.to_string().as_bytes(),
            &[],
        )
        .await;
    }

    if method == "POST" && path == "/v1/messages/count_tokens" {
        // 按字符数估而不是按字节数/4：中文一个汉字占 3 字节 UTF-8，按字节算会把中文内容
        // 低估到 1/3 以下，Agent 据此裁剪上下文时会过早截断。
        let est = String::from_utf8_lossy(&body_bytes).chars().count().max(16) as u64;
        let out = json!({ "input_tokens": est, "estimated": true });
        return write_http_response(
            stream,
            "200 OK",
            "application/json",
            out.to_string().as_bytes(),
            &[],
        )
        .await;
    }

    let body_json: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(_) => {
            return write_http_response(
                stream,
                "400 Bad Request",
                "application/json",
                br#"{"error":"Invalid JSON body"}"#,
                &[],
            )
            .await;
        }
    };

    let ir_req = match path.as_str() {
        "/v1/messages" => parse_anthropic_messages_request(&body_json),
        "/v1/responses" | "/v1/responses/compact" => parse_openai_responses_request(&body_json),
        "/v1/chat/completions" => parse_openai_chat_request(&body_json),
        _ => {
            return write_http_response(
                stream,
                "404 Not Found",
                "application/json",
                br#"{"error":"Unsupported gateway path"}"#,
                &[],
            )
            .await;
        }
    };

    let ir_req = match ir_req {
        Ok(r) => r,
        Err(msg) => {
            let err = json!({ "error": { "message": msg } });
            return write_http_response(
                stream,
                "400 Bad Request",
                "application/json",
                err.to_string().as_bytes(),
                &[],
            )
            .await;
        }
    };

    let (pool, requested_model) =
        match resolve_target_pool_and_model(&routed_pools, caller_agent, &ir_req.model) {
            Some(found) => found,
            None => {
                // 自有登录直通必须同时满足：调用方是 Codex 桌面端 + 路径是 Responses。
                // 旧条件「任意 Agent 的 /v1/responses 未匹配模型」会读 ~/.codex/auth.json
                // 把请求静默转发到用户个人 ChatGPT/OpenAI 计费；非 Responses 路径对
                // ChatGPT 令牌分支也构造不出正确端点，一并收敛。
                if caller_agent == Some(TargetAgentId::CodexDesktop)
                    && matches!(path.as_str(), "/v1/responses" | "/v1/responses/compact")
                {
                    if let Some(own_auth) =
                        resolve_codex_own_auth(&path, &headers, auth_token, None)
                    {
                        let t_start = std::time::Instant::now();
                        match forward_codex_own_signin_request(
                            stream,
                            &own_auth,
                            &headers,
                            &body_bytes,
                        )
                        .await
                        {
                            Ok((code, resp_len)) => {
                                let ok = (200..300).contains(&code);
                                let latency_ms = t_start.elapsed().as_millis() as u64;
                                let trace = RoutingTraceItem {
                                    id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
                                    timestamp: now_local_hms(),
                                    agent_id: TargetAgentId::CodexDesktop,
                                    pool_id: "codex-native".into(),
                                    pool_name: "Codex 自有账号直通".into(),
                                    incoming_protocol: ir_req.incoming_protocol,
                                    upstream_protocol: WireProtocolKind::OpenaiResponses,
                                    requested_model: ir_req.model.clone(),
                                    final_account_label: "Codex 自有登录态".into(),
                                    final_account_id: "codex-native".into(),
                                    final_tool_id: "codex".into(),
                                    final_model: ir_req.model.clone(),
                                    status: if ok {
                                        RoutingTraceStatus::Success
                                    } else {
                                        RoutingTraceStatus::Failed
                                    },
                                    cache_affinity_hit: false,
                                    ttft_ms: latency_ms,
                                    total_tokens: (resp_len / 4) as u64,
                                    input_tokens: (resp_len / 4) as u64,
                                    output_tokens: 0,
                                    cache_read_tokens: 0,
                                    cache_write_tokens: 0,
                                    reasoning_tokens: 0,
                                    duration_ms: latency_ms,
                                    usage_source: crate::domain::UsageSource::Estimated,
                                    attempts: vec![RoutingAttempt {
                                        account_label: "Codex 自有登录态".into(),
                                        tool_id: "codex".into(),
                                        model: ir_req.model.clone(),
                                        tier: None,
                                        outcome: if ok {
                                            RoutingAttemptOutcome::Ok
                                        } else if code == 401 || code == 403 {
                                            RoutingAttemptOutcome::Refreshed401
                                        } else {
                                            RoutingAttemptOutcome::HttpError
                                        },
                                        latency_ms,
                                        detail: format!("HTTP {code} -> {}", own_auth.upstream_url),
                                    }],
                                };
                                log_db_result(
                                    "append_and_finalize_routing_trace",
                                    db.append_and_finalize_routing_trace(&trace),
                                );
                                return Ok(());
                            }
                            Err(msg) => {
                                let err = json!({ "error": { "message": msg } });
                                return write_http_response(
                                    stream,
                                    "502 Bad Gateway",
                                    "application/json",
                                    err.to_string().as_bytes(),
                                    &[],
                                )
                                .await;
                            }
                        }
                    }
                }

                if caller_agent == Some(TargetAgentId::CodexDesktop) {
                    if let Some(found) = routed_pools.iter().find(|p| p.enabled).and_then(|p| {
                        p.model_policies
                            .iter()
                            .find(|m| m.enabled)
                            .map(|m| (p.clone(), m.model_id.clone()))
                    }) {
                        found
                    } else {
                        return write_http_response(
                            stream,
                            "404 Not Found",
                            "application/json",
                            br#"{"error":"No active pool matches requested model"}"#,
                            &[],
                        )
                        .await;
                    }
                } else {
                    return write_http_response(
                        stream,
                        "404 Not Found",
                        "application/json",
                        unmatched_model_body(&routed_pools, &ir_req.model).as_bytes(),
                        &[],
                    )
                    .await;
                }
            }
        };

    // 客户端未显式指定思考档时，用池子/模型策略里的默认值补全
    let ir_req = reasoning::with_pool_default(ir_req, &pool, &requested_model);

    // P2-9：RoundRobin 用进程内原子游标替代 today_requests 快照，避免并发请求同序惊群
    let mut pool = pool;
    if matches!(pool.strategy, crate::domain::PoolStrategy::RoundRobin) {
        pool.today_requests = runtime.next_round_robin(&pool.id);
    }

    let session_key = headers
        .get("x-conversation-id")
        .or_else(|| headers.get("x-session-id"))
        .cloned();
    // 把会话标识带进 IR，供 Trae 等需要会话粘性的上游生成稳定 session_id。
    // 必须在 with_pool_default 之后（ir_req 已是最终形态），单处赋值即可。
    let ir_req = {
        let mut r = ir_req;
        r.session = session_key.clone();
        r
    };
    let affinity_session_key = scoped_affinity_session_key(caller_agent, session_key.as_deref());
    let affinity_snap =
        runtime.lookup_affinity_subset(&pool, &requested_model, Some(&affinity_session_key));
    let now = chrono::Utc::now().timestamp_millis();
    let req_features = RequestFeatures {
        has_tools: !ir_req.tools.is_empty(),
        has_images: ir_req.has_images(),
        stream: ir_req.stream,
        incoming_protocol: ir_req.incoming_protocol,
    };
    let running_clients = runtime.running_clients_for_pool(&pool).await;
    let mut plan = select_candidates_for_request_with_context(
        &pool,
        &requested_model,
        Some(&affinity_session_key),
        &cooldowns,
        &affinity_snap,
        now,
        Some(&req_features),
        Some(&running_clients),
    );

    // 冷却宽限：池内账号全在冷却时不立刻判死，而是等最早一个账号恢复再重排一次。
    // Agent 客户端（Claude Code / Codex / opencode 等）把 5xx 当致命错误直接终止会话，
    // 一次 15s~60s 的冷却会被放大成一条可见报错 + 用户手动重试。把它变成「慢一点但成功」。
    let mut cooldown_retry_after_secs: Option<u64> = None;
    if plan.candidates.is_empty()
        && !plan.skipped_attempts.iter().any(|a| {
            matches!(
                a.outcome,
                RoutingAttemptOutcome::SkippedActive | RoutingAttemptOutcome::SkippedIncompatible
            )
        })
    {
        if let Some(until) = crate::gateway::scheduler::next_available_at(
            &pool,
            &plan.effective_model,
            &cooldowns,
            now,
        ) {
            let wait_ms = (until - now).max(0) as u64;
            if wait_ms <= COOLDOWN_GRACE_MS {
                // 并发请求会在同一时刻等完冷却、再一起打向同一个账号，形成新的
                // 429 风暴。加一点抖动把唤醒时间摊开。
                let jitter_ms = {
                    use rand::Rng;
                    rand::thread_rng().gen_range(0..=400u64)
                };
                tokio::time::sleep(std::time::Duration::from_millis(wait_ms + 60 + jitter_ms))
                    .await;
                let cooldowns_after = runtime.cooldown_snapshot();
                let running_clients_after = runtime.running_clients_for_pool(&pool).await;
                plan = select_candidates_for_request_with_context(
                    &pool,
                    &requested_model,
                    Some(&affinity_session_key),
                    &cooldowns_after,
                    &affinity_snap,
                    chrono::Utc::now().timestamp_millis(),
                    Some(&req_features),
                    Some(&running_clients_after),
                );
            } else {
                cooldown_retry_after_secs = Some(wait_ms.div_ceil(1000).max(1));
            }
            if plan.candidates.is_empty() && cooldown_retry_after_secs.is_none() {
                // 等过一轮仍无候选：把新的恢复时间告诉客户端，避免它盲目重试
                let now_after = chrono::Utc::now().timestamp_millis();
                let snapshot = runtime.cooldown_snapshot();
                if let Some(until) = crate::gateway::scheduler::next_available_at(
                    &pool,
                    &plan.effective_model,
                    &snapshot,
                    now_after,
                ) {
                    cooldown_retry_after_secs =
                        Some(((until - now_after).max(0) as u64).div_ceil(1000).max(1));
                }
            }
        }
    }

    if plan.candidates.is_empty() {
        let msg = plan
            .diagnostic_reason
            .unwrap_or_else(|| "ERR_GATEWAY_NO_MEMBER".into());
        let tool_id = infer_trace_tool_id(&requested_model, &plan.skipped_attempts);
        let attempts = if plan.skipped_attempts.is_empty() {
            vec![RoutingAttempt {
                account_label: "号池调度".into(),
                tool_id: tool_id.clone(),
                model: requested_model.clone(),
                tier: None,
                outcome: RoutingAttemptOutcome::HttpError,
                latency_ms: 0,
                detail: msg.clone(),
            }]
        } else {
            plan.skipped_attempts
        };
        let trace = RoutingTraceItem {
            id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
            timestamp: now_local_hms(),
            agent_id: caller_agent.unwrap_or(TargetAgentId::Opencode),
            pool_id: pool.id.clone(),
            pool_name: pool.name.clone(),
            incoming_protocol: ir_req.incoming_protocol,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model,
            final_account_label: "无可用候选账号".into(),
            final_account_id: String::new(),
            final_tool_id: tool_id,
            final_model: "—".into(),
            status: RoutingTraceStatus::Failed,
            cache_affinity_hit: false,
            ttft_ms: 0,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: crate::domain::UsageSource::Unmeasured,
            attempts,
        };
        log_db_result(
            "append_and_finalize_routing_trace",
            db.append_and_finalize_routing_trace(&trace),
        );
        if let Some(secs) = cooldown_retry_after_secs {
            // 429 + Retry-After 是「可重试」语义：Claude Code / Codex / opencode 等
            // 客户端会按退避重试，而 503 往往被当成致命错误直接终止会话。
            let friendly = format!(
                "{} 的账号暂时都在冷却中（约 {secs} 秒后恢复），请稍候重试；若持续出现请检查号池额度与限流",
                pool.name
            );
            let err = json!({
                "error": {
                    "message": friendly,
                    "type": "rate_limit_cooldown",
                    "code": "cooldown",
                    "retry_after": secs,
                },
                "message": friendly,
                "error_type": "rate_limit_cooldown",
                "retry_after": secs,
            });
            let retry_after = secs.to_string();
            return write_http_response(
                stream,
                "429 Too Many Requests",
                "application/json",
                err.to_string().as_bytes(),
                &[("Retry-After", retry_after.as_str())],
            )
            .await;
        }
        let err = json!({
            "error": { "message": msg.clone(), "type": "no_available_account" },
            "message": msg,
            "hint": "请在号池里确认该模型仍有可用账号（未禁用/未过期），或稍后再试",
        });
        return write_http_response(
            stream,
            "503 Service Unavailable",
            "application/json",
            err.to_string().as_bytes(),
            &[],
        )
        .await;
    }

    let mut attempts = plan.skipped_attempts;
    let mut final_ir_resp: Option<(IrResponse, PoolMember)> = None;
    let t_start = std::time::Instant::now();
    // 收集“凭据失效”这类永久性鉴权失败的账号与文案；若整个池只因它失败，
    // 最终返回 503 + 精确指引，而不是误导性的 502 first byte。
    let mut auth_expired_hits: Vec<(String, String)> = Vec::new();
    // 豆包审核拦截的同号重试预算：**整个请求**只重试一次。
    // 每个候选都重试一次会让上游请求量翻倍（延迟也翻倍），而真正被拦的内容换号也过不了；
    // 一次同号重试足以覆盖「概率性误拦、重发即过」，之后直接交给号池换号。
    let mut moderation_retries = 0u8;

    let mut attempted_fallback = plan.used_explicit_fallback;
    'attempt_rounds: loop {
        for cand in &plan.candidates {
            let Ok((_, mut cred)) = db.get_account_credential(&master_key, &cand.account_id) else {
                continue;
            };
            let t_hop = std::time::Instant::now();
            let upstream_proto = upstream_model_protocol(&cand.tool_id, &plan.effective_model);
            // 流式策略：同协议直接透传；OpenAI Chat <-> Anthropic Messages 支持带 tools 增量翻译
            // （文本/思考实时下发，tool_calls 在流尾整块发出）；Responses 跨协议携带 tools 仍走缓冲。
            enum StreamKind {
                Passthrough,
                OpenAiClientAnthropicUpstream,
                AnthropicClientOpenAiUpstream,
                ResponsesFromOpenAi,
                ResponsesFromAnthropic,
            }
            let stream_kind = if ir_req.stream {
                if ir_req.incoming_protocol == upstream_proto {
                    Some(StreamKind::Passthrough)
                } else if ir_req.incoming_protocol == WireProtocolKind::OpenaiChat
                    && upstream_proto == WireProtocolKind::AnthropicMessages
                {
                    Some(StreamKind::OpenAiClientAnthropicUpstream)
                } else if ir_req.incoming_protocol == WireProtocolKind::AnthropicMessages
                    && upstream_proto == WireProtocolKind::OpenaiChat
                {
                    Some(StreamKind::AnthropicClientOpenAiUpstream)
                } else if runtime.responses_streaming()
                    && ir_req.incoming_protocol == WireProtocolKind::OpenaiResponses
                {
                    // Responses 客户端 → Chat/Anthropic 上游：走逐帧中继，正文增量下发。
                    //
                    // 这里**不能**再按 `ir_req.tools.is_empty()` 过滤：Responses 的
                    // function_call 事件序列（output_item.added →
                    // function_call_arguments.delta → … → output_item.done）已经完整实现，
                    // 工具调用以整块形式在正文之后给出，与 Chat↔Anthropic 的行为一致。
                    //
                    // v0.9.0 之前的门禁把所有带 tools 的请求（即 Codex 的全部真实请求）
                    // 挡在增量流式之外，导致 Codex 永远只能拿到整段缓冲的响应，
                    // 而当时的集成测试因为缓冲路径同样会发 response.output_text.delta
                    // 而没能发现这个回退。
                    match upstream_proto {
                        WireProtocolKind::OpenaiChat => Some(StreamKind::ResponsesFromOpenAi),
                        WireProtocolKind::AnthropicMessages => {
                            Some(StreamKind::ResponsesFromAnthropic)
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(kind) = stream_kind {
                let mut did_auth_refresh = false;
                let mut transient_retried = false;
                let auth_patch_tx = spawn_auth_patch_sink(
                    Arc::clone(&runtime),
                    Arc::clone(&db),
                    master_key,
                    cand.account_id.clone(),
                    cand.tool_id.clone(),
                );
                let mut stream_res = send_upstream_stream(
                    cand,
                    &cred,
                    &ir_req,
                    &plan.effective_model,
                    Some(&auth_patch_tx),
                )
                .await;
                loop {
                    match stream_res {
                        Ok(resp) if resp.status().is_success() => {
                            record_session_affinity(
                                &runtime,
                                &pool,
                                &plan.effective_model,
                                Some(&affinity_session_key),
                                &cand.account_id,
                            );
                            let actual_affinity_hit = plan.cache_affinity_hit
                                && plan
                                    .candidates
                                    .first()
                                    .is_some_and(|c| c.account_id == cand.account_id);
                            let detail = match kind {
                                // Trae / Qoder 的上游是私有 SSE，网关要逐帧转成 OpenAI
                                // chunk（不是字节透传）：排障时按透传理解会误判首字节
                                // 延迟的来源。逐帧转换关闭时才是「读全量再转换」。
                                StreamKind::Passthrough
                                    if matches!(cand.tool_id.as_str(), "trae_cn" | "qoder_cn") =>
                                {
                                    if priv_streaming_enabled() {
                                        "私有上游逐帧转换后转发（Trae/Qoder 原生 SSE → OpenAI chunk，正文增量下发）"
                                    } else {
                                        "网关缓冲转换后转发（上游私有 SSE → OpenAI chunk，非逐帧透传）"
                                    }
                                }
                                StreamKind::Passthrough => {
                                    "网关实时流式透传成功（首字节后锁定上游）"
                                }
                                StreamKind::OpenAiClientAnthropicUpstream => {
                                    "跨协议增量流式（Anthropic 上游 → OpenAI 客户端）"
                                }
                                StreamKind::AnthropicClientOpenAiUpstream => {
                                    "跨协议增量流式（OpenAI 上游 → Anthropic 客户端）"
                                }
                                // 同上：跨协议桥接本身是增量的，但 Trae / Qoder 的上游
                                // 要先被网关转成 OpenAI chunk。逐帧转换开启时正文也是增量
                                // 到达的；关掉时才会成块到达。明细里必须写清楚，否则排障
                                // 会把首字节延迟归错因。
                                StreamKind::ResponsesFromOpenAi
                                    if matches!(cand.tool_id.as_str(), "trae_cn" | "qoder_cn") =>
                                {
                                    if priv_streaming_enabled() {
                                        "跨协议增量流式（OpenAI 上游 → Responses 客户端）｜私有上游已逐帧转换，正文增量到达"
                                    } else {
                                        "跨协议增量流式（OpenAI 上游 → Responses 客户端）｜上游为读全量再转换，正文成块到达"
                                    }
                                }
                                StreamKind::ResponsesFromOpenAi => {
                                    "跨协议增量流式（OpenAI 上游 → Responses 客户端）"
                                }
                                StreamKind::ResponsesFromAnthropic => {
                                    "跨协议增量流式（Anthropic 上游 → Responses 客户端）"
                                }
                            };
                            attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::Ok,
                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                detail: detail.into(),
                            });
                            if let Some(note) = reasoning::trace_note(
                                ir_req.thinking,
                                &cand.tool_id,
                                upstream_proto,
                                &plan.effective_model,
                            ) {
                                if let Some(last) = attempts.last_mut() {
                                    if !last.detail.is_empty() {
                                        last.detail.push_str(" | ");
                                    }
                                    last.detail.push_str(&note);
                                }
                            }
                            let trace = RoutingTraceItem {
                                id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
                                timestamp: now_local_hms(),
                                agent_id: caller_agent.unwrap_or(TargetAgentId::Opencode),
                                pool_id: pool.id.clone(),
                                pool_name: pool.name.clone(),
                                incoming_protocol: ir_req.incoming_protocol,
                                upstream_protocol: upstream_proto,
                                requested_model: ir_req.model.clone(),
                                final_account_label: cand.label.clone(),
                                final_account_id: cand.account_id.clone(),
                                final_tool_id: cand.tool_id.clone(),
                                final_model: plan.effective_model.clone(),
                                // FailoverSuccess 只统计真实的上游尝试：护栏跳过
                                // （SkippedActive/SkippedIncompatible）不应把「一次直连成功」
                                // 记成「切换后成功」，否则观测页的 Failover 统计虚高
                                status: if attempts
                                    .iter()
                                    .filter(|a| {
                                        !matches!(
                                            a.outcome,
                                            RoutingAttemptOutcome::SkippedActive
                                                | RoutingAttemptOutcome::SkippedIncompatible
                                        )
                                    })
                                    .count()
                                    > 1
                                {
                                    RoutingTraceStatus::FailoverSuccess
                                } else {
                                    RoutingTraceStatus::Success
                                },
                                cache_affinity_hit: actual_affinity_hit,
                                ttft_ms: t_hop.elapsed().as_millis() as u64,
                                total_tokens: 0,
                                input_tokens: 0,
                                output_tokens: 0,
                                cache_read_tokens: 0,
                                cache_write_tokens: 0,
                                reasoning_tokens: 0,
                                duration_ms: 0,
                                usage_source: crate::domain::UsageSource::Unmeasured,
                                // 留一份给流结束后的中断回填用（中断时要把原因追加到最后一次尝试上）
                                attempts: attempts.clone(),
                            };
                            log_db_result("append_routing_trace", db.append_routing_trace(&trace));
                            log_db_result(
                                "increment_pool_stats",
                                db.increment_pool_stats(
                                    &pool.id,
                                    trace.status == RoutingTraceStatus::FailoverSuccess,
                                    actual_affinity_hit,
                                ),
                            );
                            let relay_res = match kind {
                                StreamKind::Passthrough => {
                                    // 带 tools 的 OpenAI Chat 同协议透传要过一遍文本工具调用护栏：
                                    // 上游若把调用写进正文（DSML），客户端只会看到一堆标签。
                                    // `tool_choice:"none"` 时挂上反而是错的（会把标记变成真调用）。
                                    let guard = (ir_req.incoming_protocol
                                        == WireProtocolKind::OpenaiChat
                                        && !ir_req.tools.is_empty()
                                        && !tool_calls_disabled(&ir_req.tool_choice))
                                    .then(|| {
                                        textguard::TextCallGuard::new(
                                            declared_tool_names(&ir_req.tools),
                                            &ir_req.model,
                                        )
                                    });
                                    relay_sse_stream(
                                        resp,
                                        stream,
                                        ir_req.incoming_protocol,
                                        &ir_req.model,
                                        guard,
                                    )
                                    .await
                                }
                                StreamKind::OpenAiClientAnthropicUpstream => {
                                    relay_anthropic_to_openai_chat(resp, &ir_req.model, stream)
                                        .await
                                }
                                StreamKind::AnthropicClientOpenAiUpstream => {
                                    relay_openai_chat_to_anthropic(resp, &ir_req.model, stream)
                                        .await
                                }
                                StreamKind::ResponsesFromOpenAi => {
                                    relay_openai_chat_to_responses(resp, &ir_req.model, stream)
                                        .await
                                }
                                StreamKind::ResponsesFromAnthropic => {
                                    relay_anthropic_to_responses(resp, &ir_req.model, stream).await
                                }
                            };
                            let duration_ms = t_start.elapsed().as_millis() as u64;
                            let hop_duration_ms = t_hop.elapsed().as_millis() as u64;
                            match relay_res {
                                Ok(outcome) => {
                                    let actual_ttft_ms = outcome
                                        .timing
                                        .first_token_at
                                        .map(|t| {
                                            t.saturating_duration_since(t_hop).as_millis() as u64
                                        })
                                        .unwrap_or(trace.ttft_ms);
                                    let gen_duration_ms = match (
                                        outcome.timing.first_token_at,
                                        outcome.timing.last_token_at,
                                    ) {
                                        (Some(first), Some(last)) if last > first => {
                                            last.saturating_duration_since(first).as_millis() as u64
                                        }
                                        _ => hop_duration_ms.saturating_sub(actual_ttft_ms),
                                    };
                                    let usage_source = if outcome.usage.measured {
                                        crate::domain::UsageSource::Measured
                                    } else {
                                        crate::domain::UsageSource::Unmeasured
                                    };
                                    let final_status = if let Some(reason) = &outcome.interrupted {
                                        if let Some(last) = attempts.last_mut() {
                                            last.detail.push_str(&format!(
                                                " | ERR_GATEWAY_STREAM_INTERRUPTED|{reason}"
                                            ));
                                            last.outcome = RoutingAttemptOutcome::HttpError;
                                        }
                                        if is_account_unusable_message(reason) {
                                            cool_unusable_account(&runtime, &db, cand, reason);
                                        }
                                        RoutingTraceStatus::Failed
                                    } else {
                                        trace.status
                                    };
                                    log_db_result(
                                        "finalize_routing_trace",
                                        db.finalize_routing_trace(
                                            &trace,
                                            final_status,
                                            if outcome.interrupted.is_some() {
                                                Some(&attempts)
                                            } else {
                                                None
                                            },
                                            outcome.usage.input,
                                            outcome.usage.output,
                                            outcome.usage.cache_read,
                                            outcome.usage.cache_write,
                                            outcome.usage.reasoning,
                                            duration_ms,
                                            actual_ttft_ms,
                                            gen_duration_ms,
                                            usage_source,
                                        ),
                                    );
                                    return Ok(());
                                }
                                Err(io_err) => {
                                    if let Some(last) = attempts.last_mut() {
                                        last.detail.push_str(&format!(
                                            " | ERR_GATEWAY_DOWNSTREAM_DISCONNECTED|{io_err}"
                                        ));
                                        last.outcome = RoutingAttemptOutcome::HttpError;
                                    }
                                    log_db_result(
                                        "finalize_routing_trace_io_err",
                                        db.finalize_routing_trace(
                                            &trace,
                                            RoutingTraceStatus::Failed,
                                            Some(&attempts),
                                            0,
                                            0,
                                            0,
                                            0,
                                            0,
                                            duration_ms,
                                            trace.ttft_ms,
                                            0,
                                            crate::domain::UsageSource::Unmeasured,
                                        ),
                                    );
                                    return Err(io_err);
                                }
                            }
                        }
                        Ok(resp) => {
                            let code = resp.status().as_u16();
                            let body_txt = tokio::time::timeout(
                                std::time::Duration::from_secs(30),
                                read_bounded_response_text(resp, &cand.tool_id),
                            )
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_default();
                            if is_concurrency_limit_response(code, &body_txt) {
                                let is_session_cap = is_session_cap_body(&body_txt);
                                let cool_sec =
                                    rate_limit_cooldown_secs(&pool, &cand.tool_id, is_session_cap);
                                runtime.set_member_cooldown(
                                    &cand.account_id,
                                    chrono::Utc::now().timestamp_millis()
                                        + (cool_sec as i64) * 1000,
                                );
                                attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::Cooldown429,
                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                detail: if is_session_cap {
                                    format!("并发会话数已达上限(3个)，请关闭码道桌面端或其它并发会话后重试（冷却 {cool_sec}s）")
                                } else {
                                    format!(
                                        "HTTP 429 限流，置入 {cool_sec}s 冷却并切换下一账号"
                                    )
                                },
                            });
                                break;
                            } else if is_risk_challenge_response(code, &body_txt) {
                                // 风控 / 人机验证：账号要冷却一段时间。
                                // 不冷却的话，这个账号仍是第一优先级、仍被计为「可用」，
                                // 每个请求都先打它一次、立刻 403、再切下一个号（白跑一次）。
                                let cool_sec = pool.cooldown_seconds.max(60);
                                runtime.set_member_cooldown(
                                    &cand.account_id,
                                    chrono::Utc::now().timestamp_millis()
                                        + (cool_sec as i64) * 1000,
                                );
                                attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::Cooldown429,
                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                detail: format!(
                                    "上游风控/人机验证（HTTP {code}），置入 {cool_sec}s 冷却并切换下一账号"
                                ),
                            });
                                break;
                            } else if is_account_unusable_message(&body_txt) {
                                cool_unusable_account(&runtime, &db, cand, &body_txt);
                                attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::Cooldown429,
                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                detail: format!(
                                    "上游报告账号暂时不可用（HTTP {code}），已置入冷却并切换下一账号"
                                ),
                            });
                                break;
                            } else if is_auth_expired_response(code, &body_txt) {
                                // 部分上游（如华为云 APIG.0602）用 HTTP 400 返回 token 过期；
                                // 首次命中时尝试单飞刷新/本机回吸并重试一次，仍失效再标过期。
                                if !did_auth_refresh
                                    && pool.auto_refresh_on_401
                                    && !crate::commands::is_migration_frozen(&db)
                                    && !crate::domain::is_api_provider_tool_id(&cand.tool_id)
                                    && cand.tool_id != "custom_api_key"
                                {
                                    did_auth_refresh = true;
                                    if let Some(adapter) =
                                        crate::plugins::global_tool_adapter(&cand.tool_id)
                                    {
                                        let _backup_read_guard = match runtime.backup_rwlock() {
                                            Some(rw) => Some(rw.read().await),
                                            None => None,
                                        };
                                        let lock = runtime.refresh_lock_for(&cand.account_id);
                                        let guard = lock.lock().await;
                                        let prev_json = serde_json::to_value(&cred).ok();
                                        let mut already_refreshed = false;
                                        if let Ok((_, fresh)) =
                                            db.get_account_credential(&master_key, &cand.account_id)
                                        {
                                            if serde_json::to_value(&fresh).ok() != prev_json {
                                                cred = fresh;
                                                already_refreshed = true;
                                            }
                                        }
                                        if already_refreshed {
                                            drop(guard);
                                            attempts.push(RoutingAttempt {
                                                account_label: cand.label.clone(),
                                                tool_id: cand.tool_id.clone(),
                                                model: plan.effective_model.clone(),
                                                tier: Some(cand.tier),
                                                outcome: RoutingAttemptOutcome::Refreshed401,
                                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                                detail: format!(
                                                    "HTTP {code} 复用并发单飞已刷新的最新凭据重试"
                                                ),
                                            });
                                            stream_res = send_upstream_stream(
                                                cand,
                                                &cred,
                                                &ir_req,
                                                &plan.effective_model,
                                                Some(&auth_patch_tx),
                                            )
                                            .await;
                                            continue;
                                        }
                                        let refreshed_res =
                                            adapter.force_refresh_credential(&cred).await;
                                        if let Ok(Some(refreshed)) = refreshed_res {
                                            // 刷新成功但落库失败时，内存用的是新令牌、库里还是旧的。
                                            // 若上游已轮换 refreshToken，重启后下次刷新会直接失败（账号永久失效），
                                            // 所以必须留痕，不能静默丢弃。
                                            let bind_err = db
                                                .bind_account_credential(
                                                    &master_key,
                                                    &cand.account_id,
                                                    None,
                                                    &refreshed,
                                                )
                                                .err();
                                            if let Some(e) = &bind_err {
                                                eprintln!(
                                                "Qwitch 账号 {} 刷新后的凭据落库失败（本次内存态已用新令牌，重启后会回退旧令牌）: {e}",
                                                cand.account_id
                                            );
                                                let _ = db.append_action_log(
                                                Some(&cand.account_id),
                                                &cand.tool_id,
                                                "gateway_refresh",
                                                "failed",
                                                Some(
                                                    &crate::domain::UnifiedErrorCode::InternalError,
                                                ),
                                                &format!(
                                                    "{} 刷新后的凭据落库失败（本次请求已用新令牌，重启后会回退旧令牌）：{e}",
                                                    cand.label
                                                ),
                                            );
                                            }
                                            cred = refreshed;
                                            drop(guard);
                                            attempts.push(RoutingAttempt {
                                            account_label: cand.label.clone(),
                                            tool_id: cand.tool_id.clone(),
                                            model: plan.effective_model.clone(),
                                            tier: Some(cand.tier),
                                            outcome: RoutingAttemptOutcome::Refreshed401,
                                            latency_ms: t_hop.elapsed().as_millis() as u64,
                                            detail: if bind_err.is_some() {
                                                format!(
                                                    "HTTP {code} 凭据过期单飞刷新成功，但回写加密库失败（已留痕）"
                                                )
                                            } else {
                                                format!(
                                                    "HTTP {code} 凭据过期单飞刷新并回写加密库"
                                                )
                                            },
                                        });
                                            stream_res = send_upstream_stream(
                                                cand,
                                                &cred,
                                                &ir_req,
                                                &plan.effective_model,
                                                Some(&auth_patch_tx),
                                            )
                                            .await;
                                            continue;
                                        }
                                    }
                                }
                                let _ = db.update_account_status(
                                    &cand.account_id,
                                    crate::domain::AccountStatus::Expired,
                                );
                                runtime.invalidate_routing_snapshot();
                                let reason = auth_expired_reason(&cand.tool_id, &body_txt);
                                auth_expired_hits.push((cand.label.clone(), reason.clone()));
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::AuthExpired,
                                    latency_ms: t_hop.elapsed().as_millis() as u64,
                                    detail: format!(
                                        "ERR_GATEWAY_CREDENTIAL_EXPIRED|{code} / {reason}"
                                    ),
                                });
                                break;
                            } else {
                                attempts.push(RoutingAttempt {
                                    account_label: cand.label.clone(),
                                    tool_id: cand.tool_id.clone(),
                                    model: plan.effective_model.clone(),
                                    tier: Some(cand.tier),
                                    outcome: RoutingAttemptOutcome::HttpError,
                                    latency_ms: t_hop.elapsed().as_millis() as u64,
                                    detail: format!(
                                        "ERR_GATEWAY_HTTP_ERROR|{code} / {}",
                                        redact_upstream_body(&body_txt, 120)
                                    ),
                                });
                                break;
                            }
                        }
                        Err(e) if !transient_retried && is_transient_transport_error(&e) => {
                            // 连接层抖动（握手失败 / 连接被重置 / 瞬时超时）在同一账号上
                            // 重试一次通常就恢复；不重试会让单账号号池的每次抖动都变成报错。
                            transient_retried = true;
                            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                            stream_res = send_upstream_stream(
                                cand,
                                &cred,
                                &ir_req,
                                &plan.effective_model,
                                Some(&auth_patch_tx),
                            )
                            .await;
                            continue;
                        }
                        Err(e) => {
                            attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::HttpError,
                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                detail: format!("ERR_GATEWAY_UPSTREAM_UNREACHABLE|{e}"),
                            });
                            break;
                        }
                    }
                }
                continue;
            }
            let auth_patch_tx = spawn_auth_patch_sink(
                Arc::clone(&runtime),
                Arc::clone(&db),
                master_key,
                cand.account_id.clone(),
                cand.tool_id.clone(),
            );
            let mut res = call_upstream_member(
                cand,
                &cred,
                &ir_req,
                &plan.effective_model,
                Some(&auth_patch_tx),
            )
            .await;
            // 先还原 2xx 错误体，再判「是否需要单飞刷新」——顺序反了就会漏掉
            // 「HTTP 200 + 鉴权错误体」这种上游（见 normalize_success_body_error 注释）。
            normalize_success_body_error(&mut res);

            if let Ok((code, ref body_txt)) = res {
                if is_auth_expired_response(code, body_txt)
                    && pool.auto_refresh_on_401
                    && !crate::commands::is_migration_frozen(&db)
                    && !crate::domain::is_api_provider_tool_id(&cand.tool_id)
                    && cand.tool_id != "custom_api_key"
                {
                    if let Some(adapter) = crate::plugins::global_tool_adapter(&cand.tool_id) {
                        let _backup_read_guard = match runtime.backup_rwlock() {
                            Some(rw) => Some(rw.read().await),
                            None => None,
                        };
                        let lock = runtime.refresh_lock_for(&cand.account_id);
                        let guard = lock.lock().await;
                        let prev_json = serde_json::to_value(&cred).ok();
                        let mut already_refreshed = false;
                        if let Ok((_, fresh)) =
                            db.get_account_credential(&master_key, &cand.account_id)
                        {
                            if serde_json::to_value(&fresh).ok() != prev_json {
                                cred = fresh;
                                already_refreshed = true;
                            }
                        }
                        if already_refreshed {
                            drop(guard);
                            attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::Refreshed401,
                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                detail: "ERR_GATEWAY_AUTH_REUSE".into(),
                            });
                            res = call_upstream_member(
                                cand,
                                &cred,
                                &ir_req,
                                &plan.effective_model,
                                Some(&auth_patch_tx),
                            )
                            .await;
                            normalize_success_body_error(&mut res);
                        } else if let Ok(Some(refreshed)) =
                            adapter.force_refresh_credential(&cred).await
                        {
                            // 同上：落库失败必须留痕，否则上游轮换 refreshToken 后账号会永久失效。
                            let bind_err = db
                                .bind_account_credential(
                                    &master_key,
                                    &cand.account_id,
                                    None,
                                    &refreshed,
                                )
                                .err();
                            if let Some(e) = &bind_err {
                                eprintln!(
                                "Qwitch 账号 {} 刷新后的凭据落库失败（本次内存态已用新令牌，重启后会回退旧令牌）: {e}",
                                cand.account_id
                            );
                                let _ = db.append_action_log(
                                Some(&cand.account_id),
                                &cand.tool_id,
                                "gateway_refresh",
                                "failed",
                                Some(&crate::domain::UnifiedErrorCode::InternalError),
                                &format!(
                                    "{} 刷新后的凭据落库失败（本次请求已用新令牌，重启后会回退旧令牌）：{e}",
                                    cand.label
                                ),
                            );
                            }
                            cred = refreshed;
                            drop(guard);
                            attempts.push(RoutingAttempt {
                                account_label: cand.label.clone(),
                                tool_id: cand.tool_id.clone(),
                                model: plan.effective_model.clone(),
                                tier: Some(cand.tier),
                                outcome: RoutingAttemptOutcome::Refreshed401,
                                latency_ms: t_hop.elapsed().as_millis() as u64,
                                detail: if bind_err.is_some() {
                                    "401 单飞强制刷新凭据成功，但回写加密库失败（已留痕）".into()
                                } else {
                                    "401 单飞强制刷新凭据并回写加密库".into()
                                },
                            });
                            res = call_upstream_member(
                                cand,
                                &cred,
                                &ir_req,
                                &plan.effective_model,
                                Some(&auth_patch_tx),
                            )
                            .await;
                            normalize_success_body_error(&mut res);
                        }
                    }
                }
            }

            if let Err(e) = &res {
                if is_transient_transport_error(e) {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    res = call_upstream_member(
                        cand,
                        &cred,
                        &ir_req,
                        &plan.effective_model,
                        Some(&auth_patch_tx),
                    )
                    .await;
                    normalize_success_body_error(&mut res);
                }
            }

            // 豆包侧是**概率性**内容审核：同一账号、同一句话原样重发往往直接通过
            // （真机证据：第一次被拦、重发通过）。先在同一账号上补一次重试，
            // 再交给号池换号——否则单账号池会被一次误判直接判死。
            // 重试预算按请求计（不是按候选计）：N 个候选全被拦时不至于打 2N 次上游。
            if let Ok((code, body_txt)) = &res {
                if moderation_retries < 1 && is_doubao_moderation_block(*code, body_txt) {
                    moderation_retries += 1;
                    // 间隔不能太短：上游对「同账号 + 同内容」的审核结论有短期缓存，
                    // 400ms 内原样重发大概率再撞同一条判定。1.5s + 抖动既跨过一个典型
                    // 判定窗口，又不让并发请求在同一时刻集体重放。
                    let jitter =
                        u64::from(cand.label.as_bytes().first().copied().unwrap_or(0)) % 700;
                    tokio::time::sleep(std::time::Duration::from_millis(1500 + jitter)).await;
                    res = call_upstream_member(
                        cand,
                        &cred,
                        &ir_req,
                        &plan.effective_model,
                        Some(&auth_patch_tx),
                    )
                    .await;
                    normalize_success_body_error(&mut res);
                }
            }

            match res {
                Ok((code, body_txt)) if (200..300).contains(&code) => {
                    let buffered_names = if tool_calls_disabled(&ir_req.tool_choice) {
                        Vec::new()
                    } else {
                        declared_tool_names(&ir_req.tools)
                    };
                    let ir_resp =
                        parse_upstream_response_body(&body_txt, &ir_req.model, &buffered_names);
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::Ok,
                        latency_ms: t_hop.elapsed().as_millis() as u64,
                        detail: format!("ERR_GATEWAY_ROUTE_OK|{code}"),
                    });
                    final_ir_resp = Some((ir_resp, cand.clone()));
                    break;
                }
                Ok((code, err_body)) if is_concurrency_limit_response(code, &err_body) => {
                    let is_session_cap = is_session_cap_body(&err_body);
                    let cool_sec = rate_limit_cooldown_secs(&pool, &cand.tool_id, is_session_cap);
                    runtime.set_member_cooldown(
                        &cand.account_id,
                        chrono::Utc::now().timestamp_millis() + (cool_sec as i64) * 1000,
                    );
                    attempts.push(RoutingAttempt {
                    account_label: cand.label.clone(),
                    tool_id: cand.tool_id.clone(),
                    model: plan.effective_model.clone(),
                    tier: Some(cand.tier),
                    outcome: RoutingAttemptOutcome::Cooldown429,
                    latency_ms: t_hop.elapsed().as_millis() as u64,
                    detail: if is_session_cap {
                        format!("并发会话数已达上限(3个)，请关闭码道桌面端或其它并发会话后重试（冷却 {cool_sec}s）")
                    } else {
                        format!(
                            "HTTP 429 限流，置入 {cool_sec}s 冷却并切换下一账号"
                        )
                    },
                });
                }
                Ok((code, err_body)) if is_risk_challenge_response(code, &err_body) => {
                    let cool_sec = pool.cooldown_seconds.max(60);
                    runtime.set_member_cooldown(
                        &cand.account_id,
                        chrono::Utc::now().timestamp_millis() + (cool_sec as i64) * 1000,
                    );
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::Cooldown429,
                        latency_ms: t_hop.elapsed().as_millis() as u64,
                        detail: format!(
                            "上游风控/人机验证（HTTP {code}），置入 {cool_sec}s 冷却并切换下一账号"
                        ),
                    });
                }
                Ok((code, err_body)) if is_account_unusable_message(&err_body) => {
                    cool_unusable_account(&runtime, &db, cand, &err_body);
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::Cooldown429,
                        latency_ms: t_hop.elapsed().as_millis() as u64,
                        detail: format!(
                            "上游报告账号暂时不可用（HTTP {code}），已置入冷却并切换下一账号"
                        ),
                    });
                }
                Ok((code, err_body)) if is_auth_expired_response(code, &err_body) => {
                    // 永久性鉴权失败（401 / 华为云 APIG.0301）：标记当前账号过期后继续 Failover 下一健康备号。
                    let _ = db.update_account_status(
                        &cand.account_id,
                        crate::domain::AccountStatus::Expired,
                    );
                    runtime.invalidate_routing_snapshot();
                    let reason = auth_expired_reason(&cand.tool_id, &err_body);
                    auth_expired_hits.push((cand.label.clone(), reason.clone()));
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::AuthExpired,
                        latency_ms: t_hop.elapsed().as_millis() as u64,
                        detail: format!("ERR_GATEWAY_CREDENTIAL_EXPIRED|{code} / {reason}"),
                    });
                    continue;
                }
                Ok((code, err_body)) => {
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::HttpError,
                        latency_ms: t_hop.elapsed().as_millis() as u64,
                        detail: format!("HTTP {code}: {}", redact_upstream_body(&err_body, 80)),
                    });
                }
                Err(e) => {
                    attempts.push(RoutingAttempt {
                        account_label: cand.label.clone(),
                        tool_id: cand.tool_id.clone(),
                        model: plan.effective_model.clone(),
                        tier: Some(cand.tier),
                        outcome: RoutingAttemptOutcome::HttpError,
                        latency_ms: t_hop.elapsed().as_millis() as u64,
                        detail: e,
                    });
                }
            }
        }
        if final_ir_resp.is_some() || attempted_fallback {
            break 'attempt_rounds;
        }
        attempted_fallback = true;
        let Some(fb) = crate::gateway::scheduler::find_model_policy(&pool, &requested_model)
            .and_then(|p| p.fallback_model_id.as_deref())
            .filter(|fb| {
                crate::gateway::scheduler::find_model_policy(&pool, fb).is_none_or(|p| p.enabled)
            })
        else {
            break 'attempt_rounds;
        };
        let cooldowns_fb = runtime.cooldown_snapshot();
        let running_fb = runtime.running_clients_for_pool(&pool).await;
        let fb_plan = select_candidates_for_request_with_context(
            &pool,
            fb,
            session_key.as_deref(),
            &cooldowns_fb,
            &affinity_snap,
            chrono::Utc::now().timestamp_millis(),
            Some(&req_features),
            Some(&running_fb),
        );
        if fb_plan.candidates.is_empty() {
            attempts.extend(fb_plan.skipped_attempts);
            break 'attempt_rounds;
        }
        plan = crate::gateway::scheduler::SchedulePlan {
            used_explicit_fallback: true,
            ..fb_plan
        };
        attempts.extend(std::mem::take(&mut plan.skipped_attempts));
    }

    let Some((ir_resp, winner)) = final_ir_resp else {
        // 而不是永远只有一句误导性的 "All pool candidates failed before first byte"。
        let first_detail = attempts
            .iter()
            .find(|a| a.outcome == RoutingAttemptOutcome::HttpError)
            .map(|a| format!("{}@{}: {}", a.tool_id, a.account_label, a.detail.clone()))
            .or_else(|| {
                attempts
                    .iter()
                    .find(|a| a.outcome == RoutingAttemptOutcome::Cooldown429)
                    .map(|a| a.detail.clone())
            })
            .unwrap_or_else(|| "无可用候选账号".to_string());
        let moderation_details: Vec<&String> = attempts
            .iter()
            .filter(|a| {
                !matches!(
                    a.outcome,
                    RoutingAttemptOutcome::SkippedActive
                        | RoutingAttemptOutcome::SkippedIncompatible
                )
            })
            .map(|a| &a.detail)
            .collect();
        let moderation_blocked = !moderation_details.is_empty()
            && moderation_details
                .iter()
                .all(|d| d.contains(crate::gateway::doubao::DOUBAO_MODERATION_MARKER));
        let final_tool_id = infer_trace_tool_id(&requested_model, &attempts);
        let trace = RoutingTraceItem {
            id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
            timestamp: now_local_hms(),
            agent_id: caller_agent.unwrap_or(TargetAgentId::Opencode),
            pool_id: pool.id.clone(),
            pool_name: pool.name.clone(),
            incoming_protocol: ir_req.incoming_protocol,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model,
            final_account_label: "全部候选均失败".into(),
            final_account_id: String::new(),
            final_tool_id,
            final_model: "—".into(),
            status: RoutingTraceStatus::Failed,
            cache_affinity_hit: false,
            ttft_ms: t_start.elapsed().as_millis() as u64,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: t_start.elapsed().as_millis() as u64,
            usage_source: crate::domain::UsageSource::Unmeasured,
            attempts,
        };
        log_db_result(
            "append_and_finalize_routing_trace",
            db.append_and_finalize_routing_trace(&trace),
        );
        // 若本次失败全部/主要源于凭据失效，返回可操作的 503 与精确文案，
        // 而不是误导性的 502 "first byte"。
        if !auth_expired_hits.is_empty() {
            let first_label = &auth_expired_hits[0].0;
            let first_reason = &auth_expired_hits[0].1;
            let summary =
                format!("凭据失效（{first_label}）：{first_reason}，请重新登录或导入该账号");
            let payload = serde_json::json!({
                "error": {
                    "message": summary,
                    "type": "auth_expired",
                },
                "message": summary,
                "error_type": "auth_expired",
                "account": first_label,
                "reason": first_reason,
                "hint": "请在对应客户端重新登录以刷新临时凭据，再回 Qwitch 重新导入该账号",
            })
            .to_string();
            return write_http_response(
                stream,
                "503 Service Unavailable",
                "application/json",
                payload.as_bytes(),
                &[],
            )
            .await;
        }
        // 抽一条最具体的失败明细，让客户端直接看到真实原因。
        let summary = format!("全部候选账号均失败：{first_detail}");
        // 全部失败且失败明细清一色是豆包内容审核话术：这是**请求内容**被上游概率性
        // 审核拦截，不是账号坏了、也不是网关挂了。给客户端一个可区分的 error_type，
        // 免得用户以为要去重新登录，也免得把审核话术当成正常回复显示。
        if moderation_blocked {
            let payload = serde_json::json!({
                "error": {
                    "message": crate::gateway::doubao::DOUBAO_MODERATION_ERROR,
                    "type": "content_filter",
                },
                "message": crate::gateway::doubao::DOUBAO_MODERATION_ERROR,
                "error_type": "content_filter",
                "detail": first_detail,
                "hint": "所有候选账号都被豆包内容安全审核拦截（已逐个重试）。请精简或改写提示词后重试，或更换模型。",
            })
            .to_string();
            return write_http_response(
                stream,
                "502 Bad Gateway",
                "application/json",
                payload.as_bytes(),
                &[],
            )
            .await;
        }
        let payload = serde_json::json!({
            "error": {
                "message": summary,
                "type": "all_candidates_failed",
            },
            "message": summary,
            "error_type": "all_candidates_failed",
            "detail": first_detail,
            "hint": "常见原因：上游账号限流/并发会话数已满、凭据过期，或模型映射不匹配。",
        })
        .to_string();
        return write_http_response(
            stream,
            "502 Bad Gateway",
            "application/json",
            payload.as_bytes(),
            &[],
        )
        .await;
    };

    record_session_affinity(
        &runtime,
        &pool,
        &plan.effective_model,
        Some(&affinity_session_key),
        &winner.account_id,
    );
    let actual_affinity_hit = plan.cache_affinity_hit
        && plan
            .candidates
            .first()
            .is_some_and(|c| c.account_id == winner.account_id);
    if let Some(note) = reasoning::trace_note(
        ir_req.thinking,
        &winner.tool_id,
        upstream_model_protocol(&winner.tool_id, &plan.effective_model),
        &plan.effective_model,
    ) {
        if let Some(last) = attempts.last_mut() {
            if !last.detail.is_empty() {
                last.detail.push_str(" | ");
            }
            last.detail.push_str(&note);
        }
    }
    let trace = RoutingTraceItem {
        id: format!("tr-{}", &Uuid::new_v4().simple().to_string()[..8]),
        timestamp: now_local_hms(),
        agent_id: caller_agent.unwrap_or(TargetAgentId::Opencode),
        pool_id: pool.id.clone(),
        pool_name: pool.name.clone(),
        incoming_protocol: ir_req.incoming_protocol,
        upstream_protocol: upstream_model_protocol(&winner.tool_id, &plan.effective_model),
        requested_model,
        final_account_label: winner.label.clone(),
        final_account_id: winner.account_id.clone(),
        final_tool_id: winner.tool_id.clone(),
        final_model: plan.effective_model.clone(),
        // 同流式路径：护栏跳过不计入 Failover 判定
        status: if attempts
            .iter()
            .filter(|a| {
                !matches!(
                    a.outcome,
                    RoutingAttemptOutcome::SkippedActive
                        | RoutingAttemptOutcome::SkippedIncompatible
                )
            })
            .count()
            > 1
        {
            RoutingTraceStatus::FailoverSuccess
        } else {
            RoutingTraceStatus::Success
        },
        cache_affinity_hit: actual_affinity_hit,
        ttft_ms: t_start.elapsed().as_millis() as u64,
        total_tokens: ir_resp.usage.input_tokens
            + ir_resp.usage.cache_read_tokens
            + ir_resp.usage.cache_write_tokens
            + ir_resp.usage.output_tokens,
        input_tokens: ir_resp.usage.input_tokens,
        output_tokens: ir_resp.usage.output_tokens,
        cache_read_tokens: ir_resp.usage.cache_read_tokens,
        cache_write_tokens: ir_resp.usage.cache_write_tokens,
        reasoning_tokens: ir_resp.usage.reasoning_tokens,
        duration_ms: t_start.elapsed().as_millis() as u64,
        usage_source: if ir_resp.usage.measured {
            crate::domain::UsageSource::Measured
        } else {
            crate::domain::UsageSource::Unmeasured
        },
        attempts,
    };
    log_db_result(
        "append_and_finalize_routing_trace",
        db.append_and_finalize_routing_trace(&trace),
    );
    log_db_result(
        "increment_pool_stats",
        db.increment_pool_stats(
            &pool.id,
            trace.status == RoutingTraceStatus::FailoverSuccess,
            actual_affinity_hit,
        ),
    );

    if ir_req.stream {
        let sse = match ir_req.incoming_protocol {
            WireProtocolKind::AnthropicMessages => to_anthropic_messages_sse(&ir_resp),
            WireProtocolKind::OpenaiResponses => to_openai_responses_sse(&ir_resp),
            WireProtocolKind::OpenaiChat => to_openai_chat_sse(&ir_resp),
        };
        write_http_response(
            stream,
            "200 OK",
            "text/event-stream; charset=utf-8",
            sse.as_bytes(),
            &[("Cache-Control", "no-cache")],
        )
        .await
    } else {
        let payload = match ir_req.incoming_protocol {
            WireProtocolKind::AnthropicMessages => to_anthropic_messages_response(&ir_resp),
            WireProtocolKind::OpenaiResponses => to_openai_responses_response(&ir_resp),
            WireProtocolKind::OpenaiChat => to_openai_chat_response(&ir_resp),
        };
        write_http_response(
            stream,
            "200 OK",
            "application/json",
            payload.to_string().as_bytes(),
            &[],
        )
        .await
    }
}

fn stream_from_reader(reader: BufReader<&mut TcpStream>) -> &mut TcpStream {
    reader.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        AffinityMode, CreatePoolInput, CreatePoolMemberInput, MemberTier, PoolStrategy,
    };
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn trae_sse_to_openai_emits_text_and_done() {
        // output 事件承载增量；extra_info/metadata/timing_cost 等控制事件即使带 content
        // 也不能当正文（extra_info.content 是全量答案 JSON，必须忽略）。
        let raw = "event: output\ndata: {\"response\":\"你好\"}\n\nevent: output\ndata: {\"content\":\"世界\"}\n\nevent: extra_info\ndata: {\"content\":\"{\\\"reasoning_content\\\":\\\"全量答案\\\"}\"}\n\nevent: metadata\ndata: {\"model\":\"\"}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n";
        let sse = trae_sse_to_openai(raw, "trae-model", "trae-model", &[]);
        assert!(sse.contains("\"object\":\"chat.completion.chunk\""));
        assert!(sse.contains("你好"));
        assert!(sse.contains("世界"));
        assert!(
            !sse.contains("全量答案"),
            "extra_info.content must be ignored: {sse}"
        );
        assert!(sse.contains("\"finish_reason\":\"stop\""));
        assert!(sse.trim_end().ends_with("data: [DONE]"));
    }

    #[test]
    fn trae_sse_to_openai_reads_text_call_into_tool_calls() {
        // 真实形态：模型把调用写进正文（双全角竖线、标签名前一个空格、闭合漏竖线），
        // 客户端只认 tool_calls，这里必须读成结构并把标记从正文剥净。
        let call = concat!(
            "<｜｜DSML｜｜ calls>\n",
            "<｜｜DSML｜｜ invoke name=\"bash\">\n",
            "<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n",
            "</｜｜DSML｜｜ invoke>\n",
            "</｜｜DSML｜｜ calls>"
        );
        let raw = format!(
            "event: output\ndata: {}\n\nevent: done\ndata: {{\"finish_reason\":\"stop\"}}\n\n",
            json!({ "response": call })
        );
        let names = vec!["bash".to_string()];
        let sse = trae_sse_to_openai(&raw, "trae-model", "trae-model", &names);
        assert!(!sse.contains("DSML"), "标记必须剥净: {sse}");
        assert!(
            sse.contains("\"finish_reason\":\"tool_calls\""),
            "应结束于工具调用: {sse}"
        );
        assert!(sse.contains("\"name\":\"bash\""), "{sse}");
        assert!(sse.contains("pwd"), "参数要下发: {sse}");
    }

    /// 真实字节（2026-12-04 抓包，QWITCH_TRACE_TRAE_RAW）：Trae 在 tools 生效时
    /// 不回正文，而是把调用放在 `output` 事件的 `tool_calls` 里，参数分片追加、
    /// 只有首片带 id/name。漏读这条通道 → 该轮只剩 reasoning，客户端判 EMPTY_RESPONSE。
    #[test]
    fn trae_sse_to_openai_keeps_native_tool_calls() {
        let raw = concat!(
            "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"Let me run ls.\",\"tool_calls\":null}\n\n",
            "event: output\ndata: {\"response\":\"\",\"reasoning_content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"call_00_rfq7l7ir6wzq19o5sxd7amai\",\"type\":\"function\",\"function_call\":{\"name\":\"bash\",\"arguments\":\"\"}}]}\n\n",
            "event: output\ndata: {\"response\":\"\",\"reasoning_content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"\",\"type\":\"\",\"function_call\":{\"name\":\"\",\"arguments\":\"{\\\"command\\\": \\\"pwd \\\"\"}}]}\n\n",
            "event: output\ndata: {\"response\":\"\",\"reasoning_content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"\",\"type\":\"\",\"function_call\":{\"name\":\"\",\"arguments\":\"&& ls -la\\\", \\\"description\\\": \\\"列出根目录\\\"}\"}}]}\n\n",
            "event: token_usage\ndata: {\"prompt_tokens\":16877,\"completion_tokens\":195}\n\n",
            "event: done\ndata: {\"finish_reason\":\"stop\"}\n\n"
        );
        let names = vec!["bash".to_string()];
        let sse = trae_sse_to_openai(raw, "trae-model", "trae-model", &names);
        assert!(
            sse.contains("\"finish_reason\":\"tool_calls\""),
            "原生调用必须把收尾改成 tool_calls: {sse}"
        );
        assert!(sse.contains("\"name\":\"bash\""), "{sse}");
        assert!(
            sse.contains("call_00_rfq7l7ir6wzq19o5sxd7amai"),
            "Trae 给的调用 id 要原样下发（客户端按它对 tool 结果）: {sse}"
        );
        assert!(sse.contains("ls -la"), "参数分片必须拼全: {sse}");
        assert!(sse.contains("列出根目录"), "参数分片必须拼全: {sse}");
        assert!(sse.contains("Let me run ls."), "思考不能丢: {sse}");
    }

    #[test]
    fn trae_native_arguments_merge_fragments_and_snapshots() {
        let mut acc: Vec<TraeNativeCall> = Vec::new();
        let piece = |args: &str| json!({ "index": 0, "function_call": { "arguments": args } });
        merge_trae_native_calls(
            &mut acc,
            &[json!({
                "index": 0, "id": "call_1", "function_call": { "name": "bash", "arguments": "" }
            })],
        );
        // 增量片段
        merge_trae_native_calls(&mut acc, &[piece("{\"command\":")]);
        merge_trae_native_calls(&mut acc, &[piece("\"ls\"")]);
        merge_trae_native_calls(&mut acc, &[piece("}")]);
        // 全量快照（到目前为止的完整参数再来一遍，只是多了 description）
        let full = "{\"command\":\"ls\",\"description\":\"列目录\"}";
        merge_trae_native_calls(&mut acc, &[piece(full)]);
        assert_eq!(acc.len(), 1);
        assert_eq!(acc[0].name, "bash");
        assert_eq!(acc[0].id, "call_1");
        let args: Value = serde_json::from_str(&acc[0].arguments).expect("参数必须是完整 JSON");
        assert_eq!(args["command"], "ls");
        assert_eq!(args["description"], "列目录");
    }

    #[test]
    fn trae_sse_to_openai_reads_usage_from_input_output_keys() {
        let raw = "event: output\ndata: {\"response\":\"hi\"}\n\nevent: token_usage\ndata: {\"input_tokens\":9020,\"output_tokens\":199}\n\nevent: done\ndata: {}\n\n";
        let sse = trae_sse_to_openai(raw, "trae-model", "trae-model", &[]);
        assert!(sse.contains("\"prompt_tokens\":9020"), "{sse}");
        assert!(sse.contains("\"completion_tokens\":199"), "{sse}");
        assert!(sse.contains("\"total_tokens\":9219"), "{sse}");
    }

    #[test]
    fn build_trae_body_keeps_tools_and_native_tool_turns() {
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash".to_string(),
            stream: true,
            system_prompt: Some("sys".to_string()),
            messages: vec![
                IrMessage {
                    role: IrRole::User,
                    parts: vec![IrPart::Text("列目录".to_string())],
                },
                IrMessage {
                    role: IrRole::Assistant,
                    parts: vec![IrPart::ToolCall {
                        id: "call_1".to_string(),
                        name: "bash".to_string(),
                        args_json: "{\"command\":\"pwd\"}".to_string(),
                    }],
                },
                IrMessage {
                    role: IrRole::Tool,
                    parts: vec![IrPart::ToolResult {
                        call_id: "call_1".to_string(),
                        content: "/tmp".to_string(),
                        is_error: false,
                    }],
                },
            ],
            tools: vec![json!({
                "type": "function",
                "function": {
                    "name": "bash",
                    "description": "run a command",
                    "parameters": {"type": "object", "properties": {"command": {"type": "string"}}}
                }
            })],
            tool_choice: Some(json!("auto")),
            max_tokens: Some(1024),
            temperature: None,
            thinking: None,
            session: None,
        };
        let body = build_trae_body(&ir, "deepseek-v4.1-flash").expect("应能构造请求体");
        // Trae 只认字符串形态的 parameters，传对象会被判 4001
        assert!(
            body["tools"][0]["function"]["parameters"].is_string(),
            "parameters 必须是 JSON 字符串: {body}"
        );
        assert_eq!(body["tools"][0]["function"]["name"], "bash");
        assert_eq!(body["tool_choice"], "auto");
        let msgs = body["messages"].as_array().expect("messages");
        let assistant = msgs
            .iter()
            .find(|m| m["role"] == "assistant")
            .expect("assistant 回合");
        assert_eq!(assistant["tool_calls"][0]["function_call"]["name"], "bash");
        assert_eq!(assistant["tool_calls"][0]["id"], "call_1");
        let tool = msgs
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("tool 回合");
        assert_eq!(tool["tool_call_id"], "call_1");
        assert!(tool["content"].is_array(), "content 必须是块数组: {body}");
        // 内容块必须是带 type 的规范形态 {type:"text", text:...}
        assert_eq!(
            tool["content"][0]["type"], "text",
            "content 块需带 type: {body}"
        );
    }

    #[test]
    fn build_trae_body_always_sends_max_tokens_default() {
        // 回归：Agent 常不显式给 max_tokens。若不兜底，Trae 会把回复砍在 2000 token
        // （表现为「回复很短、任务没做完」）。这里断言无任何上限时仍下发一个足够大的值。
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("hi".to_string())],
            }],
            tools: vec![],
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
        };
        let route = TraeRouteMeta {
            config_name: "deepseek-v4.1-flash".to_string(),
            ..Default::default()
        };
        let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
        let mt = body["max_tokens"].as_u64().expect("必须带 max_tokens");
        assert!(mt > 2000, "max_tokens 必须大于 2000 以免被截断，实际 {mt}");
    }

    #[test]
    fn build_trae_body_session_id_stable_per_session() {
        // 回归：同一会话多轮必须得到同一 session_id（否则 Trae 每轮当新对话、丢上下文，
        // 多轮工具任务退化成「回个短句不干活」）；不同会话必须不同。
        fn make(session: Option<&str>) -> Value {
            use crate::gateway::ir::{IrMessage, IrPart, IrRole};
            let ir = IrRequest {
                incoming_protocol: WireProtocolKind::OpenaiChat,
                model: "trae_cn/deepseek-v4.1-flash".to_string(),
                stream: true,
                system_prompt: None,
                messages: vec![IrMessage {
                    role: IrRole::User,
                    parts: vec![IrPart::Text("hi".to_string())],
                }],
                tools: vec![],
                tool_choice: None,
                max_tokens: None,
                temperature: None,
                thinking: None,
                session: session.map(str::to_string),
            };
            let route = TraeRouteMeta {
                config_name: "deepseek-v4.1-flash".to_string(),
                ..Default::default()
            };
            build_trae_body_with_route(&ir, &route).expect("构造请求体")
        }
        let a1 = make(Some("conv-abc"))["session_id"]
            .as_str()
            .unwrap()
            .to_string();
        let a2 = make(Some("conv-abc"))["session_id"]
            .as_str()
            .unwrap()
            .to_string();
        let b = make(Some("conv-xyz"))["session_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(a1, a2, "同一会话两轮 session_id 必须一致");
        assert_ne!(a1, b, "不同会话 session_id 必须不同");
    }

    #[test]
    fn build_trae_body_clamps_default_max_tokens_by_context_window() {
        // 回归：模型元数据缺 max_output_tokens 时不能用 8192 硬顶；
        // 小上下文模型必须按窗口收敛，否则上游直接 400。
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        fn make(context_window: Option<u64>) -> Value {
            let ir = IrRequest {
                incoming_protocol: WireProtocolKind::OpenaiChat,
                model: "trae_cn/m".to_string(),
                stream: true,
                system_prompt: None,
                messages: vec![IrMessage {
                    role: IrRole::User,
                    parts: vec![IrPart::Text("hi".to_string())],
                }],
                tools: vec![],
                tool_choice: None,
                max_tokens: None,
                temperature: None,
                thinking: None,
                session: None,
            };
            let route = TraeRouteMeta {
                config_name: "m".to_string(),
                context_window,
                ..Default::default()
            };
            build_trae_body_with_route(&ir, &route).expect("构造请求体")
        }
        assert_eq!(make(Some(4096))["max_tokens"].as_u64(), Some(2048));
        assert_eq!(make(Some(200_000))["max_tokens"].as_u64(), Some(8192));
        assert_eq!(make(None)["max_tokens"].as_u64(), Some(8192));
    }

    #[test]
    fn build_trae_body_keeps_multimodal_placeholder() {
        // 回归：Trae 只吃文本，图片/附件块不能静默消失，至少要留占位符。
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/m".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![
                    IrPart::Text("看这张图".to_string()),
                    IrPart::Image {
                        media_type: "image/png".to_string(),
                        data_base64: Some("aGVsbG8=".to_string()),
                        url: None,
                    },
                ],
            }],
            tools: vec![],
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
        };
        let route = TraeRouteMeta {
            config_name: "m".to_string(),
            ..Default::default()
        };
        let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
        let text = body["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap_or("");
        assert!(text.contains("看这张图"), "{body}");
        assert!(text.contains("[图片]"), "图片块不能被静默丢弃: {body}");
    }

    #[test]
    fn build_trae_body_merges_consecutive_same_role() {
        // 回归：Trae 不接受两条同角色相邻消息；连续 assistant / 连续 user 必须折叠。
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![
                IrMessage {
                    role: IrRole::User,
                    parts: vec![IrPart::Text("第一段".to_string())],
                },
                IrMessage {
                    role: IrRole::User,
                    parts: vec![IrPart::Text("第二段".to_string())],
                },
                IrMessage {
                    role: IrRole::Assistant,
                    parts: vec![IrPart::Text("a1".to_string())],
                },
                IrMessage {
                    role: IrRole::Assistant,
                    parts: vec![IrPart::Text("a2".to_string())],
                },
            ],
            tools: vec![],
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
        };
        let route = TraeRouteMeta {
            config_name: "deepseek-v4.1-flash".to_string(),
            ..Default::default()
        };
        let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
        let msgs = body["messages"].as_array().expect("messages");
        // 两条 user 应折叠成一条，两条 assistant 折叠成一条 → 共 2 条
        assert_eq!(msgs.len(), 2, "连续同角色消息必须折叠: {body}");
        assert_eq!(msgs[0]["role"], "user");
        let u = msgs[0]["content"][0]["text"].as_str().unwrap();
        assert!(
            u.contains("第一段") && u.contains("第二段"),
            "user 正文需合并: {body}"
        );
        assert_eq!(msgs[1]["role"], "assistant");
        let a = msgs[1]["content"][0]["text"].as_str().unwrap();
        assert!(
            a.contains("a1") && a.contains("a2"),
            "assistant 正文需合并: {body}"
        );
    }

    #[test]
    fn build_trae_body_without_tools_flattens_calls_to_text() {
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/m".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::Assistant,
                parts: vec![IrPart::ToolCall {
                    id: "call_9".to_string(),
                    name: "bash".to_string(),
                    args_json: "{\"command\":\"ls\"}".to_string(),
                }],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
        };
        let body = build_trae_body(&ir, "m").expect("应能构造请求体");
        assert!(body.get("tools").is_none(), "没有声明工具就不发 tools");
        let text = body["messages"][0]["content"][0]["text"]
            .as_str()
            .expect("文本块");
        assert!(text.contains("<tool_call>"), "应降级成文本形态: {text}");
        assert!(text.contains("ls"), "{text}");
    }

    #[test]
    fn build_trae_body_with_route_configures_max_mode() {
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash@max".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("hello".to_string())],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
        };
        let route = TraeRouteMeta {
            config_name: "deepseek-v4.1-flash".to_string(),
            model_name: Some("DeepSeek-V4.1-Flash__max".to_string()),
            is_max: true,
            context_window: Some(1_000_000),
            max_output_tokens: Some(65_536),
            reasoning_levels: Vec::new(),
        };
        let body = build_trae_body_with_route(&ir, &route).expect("应能构造 MAX 请求体");
        assert_eq!(body["config_name"], "deepseek-v4.1-flash");
        assert_eq!(body["model"], "deepseek-v4.1-flash");
        assert_eq!(body["model_name"], "DeepSeek-V4.1-Flash__max");
        assert_eq!(body["max_tokens"], 65_536);
        assert_eq!(
            body["user_message_context"]["model_info"]["prompt_max_tokens"],
            1_000_000 - 65_536
        );
    }

    #[test]
    fn build_trae_body_with_route_sends_only_declared_reasoning_effort() {
        use crate::gateway::ir::{IrMessage, IrPart, IrRole, ReasoningEffort, ThinkingMode};

        let ir = |thinking| IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash".to_string(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("hello".to_string())],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking,
            session: None,
        };
        let route = TraeRouteMeta {
            config_name: "deepseek-v4.1-flash".to_string(),
            model_name: None,
            is_max: false,
            context_window: None,
            max_output_tokens: None,
            reasoning_levels: vec!["light".into(), "high".into(), "extra_high".into()],
        };

        let high = build_trae_body_with_route(
            &ir(Some(ThinkingMode::Effort(ReasoningEffort::High))),
            &route,
        )
        .expect("应能构造请求体");
        assert_eq!(high["reasoning_effort"], "high");

        let low = build_trae_body_with_route(
            &ir(Some(ThinkingMode::Effort(ReasoningEffort::Low))),
            &route,
        )
        .expect("应能构造请求体");
        assert_eq!(low["reasoning_effort"], "light");

        // 模型未声明的档位不发，交给上游默认
        let medium = build_trae_body_with_route(
            &ir(Some(ThinkingMode::Effort(ReasoningEffort::Medium))),
            &route,
        )
        .expect("应能构造请求体");
        assert!(medium.get("reasoning_effort").is_none());

        // 未指定思考时请求体保持原行为
        let none = build_trae_body_with_route(&ir(None), &route).expect("应能构造请求体");
        assert!(none.get("reasoning_effort").is_none());

        // 模型没有声明任何档位时不发送
        let mut no_levels = route.clone();
        no_levels.reasoning_levels.clear();
        let empty = build_trae_body_with_route(
            &ir(Some(ThinkingMode::Effort(ReasoningEffort::High))),
            &no_levels,
        )
        .expect("应能构造请求体");
        assert!(empty.get("reasoning_effort").is_none());
    }

    #[test]
    fn trae_first_error_detects_error_event() {
        let raw = "event: error\ndata: {\"code\":4001,\"message\":\"param is invalid\"}\n\n";
        let (code, msg) = trae_first_error(200, raw).expect("应识别错误事件");
        assert_eq!(code.as_deref(), Some("4001"));
        assert!(msg.contains("param is invalid"));
        // 正常输出不算错误
        let ok = "event: output\ndata: {\"response\":\"hi\"}\n\nevent: done\ndata: {}\n\n";
        assert!(trae_first_error(200, ok).is_none());
    }

    #[test]
    fn qoder_sse_to_openai_unwraps_envelope() {
        // 贴近真实的 Qoder SSE：文本帧 + finish 帧（delta.content 空）+ 仅 usage 的 choices:[] 帧
        // + [DONE] + 末尾 event:finish 元信息帧。
        let raw = concat!(
            "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"你好\\\"},\\\"index\\\":0}]}\"}\n\n",
            "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"世界\\\"},\\\"index\\\":0}]}\"}\n\n",
            "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"\\\"},\\\"finish_reason\\\":\\\"stop\\\",\\\"index\\\":0}]}\"}\n\n",
            "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[],\\\"usage\\\":{\\\"prompt_tokens\\\":10,\\\"completion_tokens\\\":3,\\\"total_tokens\\\":13}}\"}\n\n",
            "data: {\"statusCodeValue\":200,\"body\":\"[DONE]\",\"statusCode\":\"OK\"}\n\n",
            "event:finish\ndata: {\"firstTokenDuration\":356}\n\n",
        );
        let sse = qoder_sse_to_openai(raw, "qoder-model", &[]);
        assert!(sse.contains("\"object\":\"chat.completion.chunk\""));
        assert!(sse.contains("你好"));
        assert!(sse.contains("世界"));
        assert!(sse.contains("\"finish_reason\":\"stop\""));
        assert!(sse.contains("\"total_tokens\":13"));
        assert!(!sse.contains("\"tool_calls\":null"));
        assert!(sse.trim_end().ends_with("data: [DONE]"));
    }

    #[test]
    fn qoder_first_error_detects_non_200_frame() {
        // HTTP 200 但帧内 statusCodeValue=400
        let raw = "data: {\"statusCodeValue\":400,\"body\":\"bad model\"}\n\n";
        let (code, msg) = qoder_first_error(200, raw).expect("应识别非 200 帧");
        assert_eq!(code.as_deref(), Some("400"));
        assert!(msg.contains("bad model"));
        // 正常帧不算错误
        let ok = "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"x\\\"}}]}\"}\n\n";
        assert!(qoder_first_error(200, ok).is_none());
    }

    #[tokio::test]
    async fn gateway_lobsterai_routes_via_api_proxy_and_streams() {
        // 有道龙虾：上游是 {base}/v1/chat/completions（base=.../api/proxy），OpenAI 兼容 SSE
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/proxy/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"龙虾\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2,\"total_tokens\":7}}\n\n",
                        "data: [DONE]\n\n"
                    )),
            )
            .mount(&mock)
            .await;

        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "lobsterai",
            "deepseek-flash",
            format!("{}/api/proxy", mock.uri()),
            "lobster",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("龙虾"), "body: {body}");
        assert!(body.contains("你好"), "body: {body}");

        // 校验请求带上了 LobsterAI 客户端头
        let received = mock.received_requests().await.unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(
            received[0]
                .headers
                .get("user-agent")
                .unwrap()
                .to_str()
                .unwrap(),
            "LobsterAI/2026.11.20"
        );
        assert!(received[0]
            .headers
            .get("x-lobsterai-client-capabilities")
            .is_some());
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn gateway_trae_builds_content_array_and_converts_sse() {
        // Trae CN：POST /api/agent/v3/llm_utils_chat，请求消息 content 必须是数组块，
        // 响应 event:output 承载增量，extra_info 的 content 必须忽略。
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/agent/v3/llm_utils_chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"思考\"}\n\n",
                        "event: output\ndata: {\"response\":\"豆包\",\"reasoning_content\":\"\"}\n\n",
                        "event: output\ndata: {\"response\":\"你好\",\"reasoning_content\":\"\"}\n\n",
                        "event: extra_info\ndata: {\"content\":\"{\\\"reasoning_content\\\":\\\"应为噪声\\\"}\"}\n\n",
                        "event: token_usage\ndata: {\"prompt_tokens\":9,\"completion_tokens\":4,\"total_tokens\":13}\n\n",
                        "event: done\ndata: {\"finish_reason\":\"stop\"}\n\n",
                    )),
            )
            .mount(&mock)
            .await;

        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "trae_cn",
            "Doubao-Seed-2.1-Turbo",
            mock.uri(),
            "trae",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("豆包"), "body: {body}");
        assert!(body.contains("你好"), "body: {body}");
        assert!(body.contains("思考"), "reasoning should stream: {body}");
        assert!(
            !body.contains("应为噪声"),
            "extra_info must be ignored: {body}"
        );
        assert!(body.contains("\"finish_reason\":\"stop\""), "body: {body}");
        assert!(body.contains("\"total_tokens\":13"), "body: {body}");
        assert!(body.trim_end().ends_with("data: [DONE]"), "body: {body}");

        // 校验上游请求体：messages[].content 是数组块，function/config_name/model 正确
        let received = mock.received_requests().await.unwrap();
        assert_eq!(received.len(), 1);
        let req_json: Value = serde_json::from_slice(&received[0].body).unwrap();
        assert_eq!(req_json["function"], "chat_v3");
        assert_eq!(req_json["config_name"], "Doubao-Seed-2.1-Turbo");
        assert_eq!(req_json["stream"], true);
        assert!(
            req_json["messages"][0]["content"].is_array(),
            "content must be array: {req_json}"
        );
        assert!(received[0].headers.get("authorization").is_some());
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn gateway_trae_passes_tools_and_converts_text_calls() {
        // 端到端复现线上现象：客户端带 tools 请求 → 上游只回「正文里写着 DSML 的调用」。
        // 期望：请求侧把 tools 发出去（parameters 是字符串），响应侧把标记读成 tool_calls。
        let mock = MockServer::start().await;
        let call = concat!(
            "<｜｜DSML｜｜ calls>\n",
            "<｜｜DSML｜｜ invoke name=\"bash\">\n",
            "<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n",
            "</｜｜DSML｜｜ invoke>\n",
            "</｜｜DSML｜｜ calls>"
        );
        Mock::given(method("POST"))
            .and(path("/api/agent/v3/llm_utils_chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(format!(
                        "event: output\ndata: {}\n\nevent: done\ndata: {{\"finish_reason\":\"stop\"}}\n\n",
                        json!({ "response": call })
                    )),
            )
            .mount(&mock)
            .await;

        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "trae_cn",
            "Doubao-Seed-2.1-Turbo",
            mock.uri(),
            "trae",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "messages": [{ "role": "user", "content": "列目录" }],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "bash",
                        "description": "run a command",
                        "parameters": { "type": "object", "properties": { "command": { "type": "string" } } }
                    }
                }],
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(!body.contains("DSML"), "标记必须剥净: {body}");
        assert!(
            body.contains("\"finish_reason\":\"tool_calls\""),
            "应结束于工具调用: {body}"
        );
        assert!(body.contains("\"name\":\"bash\""), "{body}");
        assert!(body.contains("pwd"), "{body}");

        let received = mock.received_requests().await.unwrap();
        assert_eq!(received.len(), 1);
        let req_json: Value = serde_json::from_slice(&received[0].body).unwrap();
        assert!(
            req_json["tools"][0]["function"]["parameters"].is_string(),
            "parameters 必须是 JSON 字符串: {req_json}"
        );
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn gateway_trae_asks_again_when_first_reply_only_reasons() {
        // 线上真实形态：Trae 只回了 reasoning 就 done，正文与调用都为空。
        // 期望网关自己追问一次（带 THINK_ON），并把第二次的正文交给客户端，
        // 不要把一个空回合丢给客户端去退避重试。
        let mock = MockServer::start().await;
        let reasoning_only = "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"Let me look.\",\"tool_calls\":null}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n";
        Mock::given(method("POST"))
            .and(path("/api/agent/v3/llm_utils_chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(reasoning_only),
            )
            .up_to_n_times(1)
            .mount(&mock)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/agent/v3/llm_utils_chat"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "event: output\ndata: {\"response\":\"根目录有 src 和 docs。\"}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n",
                    ),
            )
            .mount(&mock)
            .await;

        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "trae_cn",
            "Doubao-Seed-2.1-Turbo",
            mock.uri(),
            "trae",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "messages": [{ "role": "user", "content": "根目录有什么" }],
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(
            body.contains("根目录有 src 和 docs。"),
            "追问得到的正文必须下发: {body}"
        );
        assert!(body.contains("Let me look."), "第一轮的思考不能丢: {body}");

        let received = mock.received_requests().await.unwrap();
        assert_eq!(received.len(), 2, "空回合必须只追问一次");
        let retry: Value = serde_json::from_slice(&received[1].body).unwrap();
        let msgs = retry["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 1, "相邻 user 消息要合并成一条: {retry}");
        assert!(
            msgs[0]["content"][0]["text"]
                .as_str()
                .is_some_and(|t| t.contains("Do not start the reasoning over")),
            "追问要明确告诉模型别再从头推理: {retry}"
        );
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn qoder_reads_legacy_function_call_and_top_level_tool_calls() {
        // 旧式 `delta.function_call`：无 index/id，首片带 name，后续片只带参数片段
        let legacy = concat!(
            "data: {\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"function_call\\\":{\\\"name\\\":\\\"bash\\\",\\\"arguments\\\":\\\"\\\"}},\\\"index\\\":0}]}\"}\n\n",
            "data: {\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"function_call\\\":{\\\"arguments\\\":\\\"{\\\\\\\"command\\\\\\\":\\\\\\\"ls\\\\\\\"}\\\"}},\\\"index\\\":0}]}\"}\n\n",
            "data: {\"body\":\"[DONE]\"}\n\n",
        );
        let sse = qoder_sse_to_openai(legacy, "qoder-model", &["bash".to_string()]);
        assert!(sse.contains("\"name\":\"bash\""), "{sse}");
        assert!(sse.contains("\"finish_reason\":\"tool_calls\""), "{sse}");
        assert!(sse.contains("command"), "参数分片要下发: {sse}");
        assert_eq!(
            sse.matches("\"id\":\"call_").count(),
            1,
            "只补一次 id: {sse}"
        );

        // 有些兼容层把 tool_calls 提到 choices[0]（而不是 delta 内）
        let top_level = "data: {\"body\":\"{\\\"choices\\\":[{\\\"tool_calls\\\":[{\\\"index\\\":0,\\\"id\\\":\\\"call_x\\\",\\\"type\\\":\\\"function\\\",\\\"function\\\":{\\\"name\\\":\\\"bash\\\",\\\"arguments\\\":\\\"{}\\\"}}],\\\"index\\\":0}]}\"}\n\ndata: {\"body\":\"[DONE]\"}\n\n";
        let sse = qoder_sse_to_openai(top_level, "qoder-model", &["bash".to_string()]);
        assert!(sse.contains("\"tool_calls\""), "{sse}");
        assert!(sse.contains("call_x"), "调用 id 要透传: {sse}");
        assert!(sse.contains("\"finish_reason\":\"tool_calls\""), "{sse}");
    }

    #[tokio::test]
    async fn gateway_passthrough_reads_text_calls_and_backfills_usage() {
        // 同协议透传 + 带 tools 的请求：上游把调用写成正文（不做 DSML 解析的中转就是这样），
        // 网关要在护栏里读成 tool_calls；顺带把流式用量回填进 trace。
        let root = std::env::temp_dir().join(format!("qwitch-guard-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [5u8; 32];
        let mock_upstream = MockServer::start().await;
        let call = r#"<｜｜DSML｜｜ calls>
<｜｜DSML｜｜ invoke name="bash">
<｜｜DSML｜｜ parameter name="command" string="true">pwd</｜｜DSML｜｜ parameter>
</｜｜DSML｜｜ invoke>
</｜｜DSML｜｜ calls>"#;
        let sse = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}),
            json!({"choices":[{"index":0,"delta":{"content":call},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7,"total_tokens":18}}),
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse),
            )
            .mount(&mock_upstream)
            .await;

        let mut extra = HashMap::new();
        extra.insert("base_url".into(), mock_upstream.uri());
        let acc = db
            .upsert_account(
                &key,
                Some("透传护栏"),
                &CredentialEnvelope {
                    tool_id: "custom_api_key".into(),
                    uid: "sk-guard".into(),
                    display_name: Some("透传护栏".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "sk-guard".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra,
                    },
                },
            )
            .unwrap();
        db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Guard Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Off,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["deepseek-v4-pro".into()],
                    tier: MemberTier::T3Fallback,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();
        let rt = Arc::new(GatewayRuntime::new());
        {
            rt.inner.lock().unwrap().port = 0;
        }
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");

        let body = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": "deepseek-v4-pro",
                "stream": true,
                "messages": [{ "role": "user", "content": "看下目录" }],
                "tools": [{"type":"function","function":{"name":"bash","parameters":{"type":"object","properties":{"command":{"type":"string"}}}}}]
            }))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!body.contains("DSML"), "标记必须剥净: {body}");
        assert!(body.contains("\"name\":\"bash\""), "{body}");
        assert!(body.contains("pwd"), "{body}");
        assert!(body.contains("\"finish_reason\":\"tool_calls\""), "{body}");

        // 用量回填是流结束之后写的，给一拍再读
        let mut total = 0u64;
        for _ in 0..40 {
            total = db
                .list_routing_traces(1)
                .unwrap()
                .first()
                .map(|t| t.total_tokens)
                .unwrap_or(0);
            if total > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        assert_eq!(total, 18, "流式用量应回填到 trace");

        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn qoder_sse_to_openai_reads_text_calls() {
        // Qoder 侧同样可能把调用写成文本：转换器也要能反解，而不是塞进正文
        let inner = json!({"choices":[{"delta":{"content":"<｜DSML｜｜invoke name=\"read\"｜><｜DSML｜｜parameter name=\"path\" string=\"true\">a.rs</｜DSML｜｜parameter｜></｜DSML｜｜invoke｜>"},"index":0}],"model":"auto"});
        let raw = format!(
            "data:{}\n\ndata:{}\n\n",
            json!({"body": inner.to_string(), "statusCodeValue": 200, "statusCode": "OK"}),
            json!({"body": "{\"choices\":[],\"usage\":{\"prompt_tokens\":9,\"completion_tokens\":3,\"total_tokens\":12}}", "statusCodeValue": 200, "statusCode": "OK"}),
        );
        let names = vec!["read".to_string()];
        let sse = qoder_sse_to_openai(&raw, "qoder-model", &names);
        assert!(!sse.contains("DSML"), "标记必须剥净: {sse}");
        assert!(sse.contains("\"name\":\"read\""), "{sse}");
        assert!(sse.contains("a.rs"), "{sse}");
        assert!(sse.contains("\"finish_reason\":\"tool_calls\""), "{sse}");
        assert!(sse.contains("\"total_tokens\":12"), "{sse}");
    }

    #[tokio::test]
    async fn gateway_qoder_streams_and_converts_real_sse_shape() {
        // 用 wiremock 模拟 Qoder 的 COSY 端点，返回真实信封格式（文本帧 + usage 帧 + [DONE] + event:finish）
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(
                "/algo/api/v2/service/pro/sse/agent_chat_generation",
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"你好\\\",\\\"role\\\":\\\"assistant\\\"},\\\"index\\\":0}],\\\"model\\\":\\\"auto\\\",\\\"object\\\":\\\"chat.completion.chunk\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                        "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"世界\\\"},\\\"index\\\":0}],\\\"model\\\":\\\"auto\\\",\\\"object\\\":\\\"chat.completion.chunk\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                        "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"\\\"},\\\"finish_reason\\\":\\\"stop\\\",\\\"index\\\":0}],\\\"model\\\":\\\"auto\\\",\\\"object\\\":\\\"chat.completion.chunk\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                        "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"{\\\"choices\\\":[],\\\"usage\\\":{\\\"prompt_tokens\\\":8,\\\"completion_tokens\\\":2,\\\"total_tokens\\\":10},\\\"model\\\":\\\"auto\\\"}\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                        "data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"[DONE]\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                        "event:finish\ndata:{\"firstTokenDuration\":100}\n\n",
                    )),
            )
            .mount(&mock)
            .await;

        let (_db, rt, port, root, model_id) =
            spawn_gateway_with_custom_account("qoder_cn", "dfmodel", mock.uri(), "qoder").await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("chat.completion.chunk"), "body: {body}");
        assert!(body.contains("你好"), "body: {body}");
        assert!(body.contains("世界"), "body: {body}");
        assert!(body.contains("\"finish_reason\":\"stop\""), "body: {body}");
        assert!(body.contains("\"total_tokens\":10"), "body: {body}");
        assert!(body.trim_end().ends_with("data: [DONE]"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn classifies_auth_expired_responses() {
        // 华为云 APIG.0301 两条真实文案（signature fail / access key not found）
        assert!(is_auth_expired_response(
            401,
            r#"{"error_msg":"Incorrect IAM authentication information: verify ak sk signature fail","error_code":"APIG.0301"}"#
        ));
        assert!(is_auth_expired_response(
            401,
            r#"{"error_msg":"Incorrect IAM authentication information: the access key HSTXXXX is not found","error_code":"APIG.0301"}"#
        ));
        // 裸 401 无体也算
        assert!(is_auth_expired_response(401, ""));
        // 429/500/普通 4xx 不算
        assert!(!is_auth_expired_response(429, "rate limited"));
        assert!(!is_auth_expired_response(500, "boom"));
        assert!(!is_auth_expired_response(400, "bad request"));
    }

    #[test]
    fn auth_expired_reason_extracts_error_code_and_hint() {
        let r = auth_expired_reason(
            "codearts",
            r#"{"error_msg":"the access key HSTXXXX is not found","error_code":"APIG.0301"}"#,
        );
        assert!(r.contains("APIG.0301"));
        assert!(r.contains("access key"));
        assert!(r.contains("ERR_GATEWAY_CODEARTS_CREDENTIAL_EXPIRED"));
    }

    #[test]
    fn redacts_credentials_in_upstream_error_bodies() {
        // JSON 键值（上游错误体最常见形态）：键名后的闭合引号 + 冒号不能挡住脱敏
        let json_body = r#"{"access_token":"at-1234567890","refresh_token":"rt-abcdef"}"#;
        let redacted = redact_secrets(json_body);
        assert!(!redacted.contains("at-1234567890"), "{redacted}");
        assert!(!redacted.contains("rt-abcdef"), "{redacted}");
        assert!(redacted.contains("***"), "{redacted}");

        // URL query / header / Bearer
        let mixed = "GET /v1?api_key=sk-abcdefghijklmnopqrstuvwxyz&x=1 Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig";
        let redacted = redact_secrets(mixed);
        assert!(!redacted.contains("sk-abcdefghijklmnopqrstuvwxyz"));
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9.payload.sig"));
        assert!(redacted.contains("***"));
        assert!(redacted.contains("x=1"), "普通参数不能被误删: {redacted}");
        assert!(
            redact_secrets("Bearer abcdefghijklmnop").contains("Bearer ***"),
            "Bearer 前缀应保留形状便于排查"
        );

        // 普通文本与形似敏感键的单词（tokenizer / tokens）不应被误伤
        let plain = "total tokens: 42, tokenizer ready";
        assert_eq!(redact_secrets(plain), plain);

        // error_msg 里回显的凭据也必须脱敏，不能只处理无 JSON 结构的兜底片段
        let r = auth_expired_reason(
            "custom_api_key",
            r#"{"message":"invalid token: Bearer sk-abcdefghijklmnopqrstuvwxyz"}"#,
        );
        assert!(!r.contains("sk-abcdefghijklmnopqrstuvwxyz"), "{r}");
    }

    /// 回归：`redact_secrets` 曾用 `rest[..7]` 对 `&str` 做字节下标切片，只要第 7 个字节
    /// 落在多字节字符中间就 panic（`byte index 7 is not a char boundary`）。
    /// 上游中文鉴权错误体（豆包 / Trae CN / 码道 / 智谱等）几乎全是这种形态，一旦命中就是
    /// 连接任务直接 unwinding：既不 failover，也不写路由观测。
    #[test]
    fn redact_secrets_never_panics_on_non_ascii_bodies() {
        // 每个案件都是「字节长度 > 7 且第 7 字节落在字符内部」的形态
        let cases = [
            "认证失败：凭据已过期",
            "额度刷新失败",
            "凭证已失效，请重新登录",
            "鉴权异常 Bearer abcdefghijklmnop",
            "🔒🔑 未授权",
            "错误",
            "",
            "a",
            "Bearer ",
            "Bearer 中文令牌",
            "日本語のエラーメッセージです",
            "Ошибка авторизации",
            "허가되지 않은 요청",
        ];
        for case in cases {
            // 能跑完即通过：旧实现会在其中若干个上 panic
            let out = redact_secrets(case);
            assert!(
                out.chars().count() <= case.chars().count() + 8,
                "脱敏后不应显著变长: {case} -> {out}"
            );
        }

        // Bearer 分支在非 ASCII 前缀下仍要正确工作
        assert!(redact_secrets("Bearer 中文令牌 abc").contains("Bearer ***"));
        assert!(redact_secrets("bearer 中文令牌 abc").contains("Bearer ***"));
        // 大小写不敏感必须保留（原来靠 eq_ignore_ascii_case）
        assert!(redact_secrets("BEARER sk-abcdefghijklmnop").contains("Bearer ***"));
        // 非词边界的伪 Bearer 不应被吃掉
        assert_eq!(redact_secrets("xBearing ok"), "xBearing ok");
    }

    /// 回归：通用 HttpError 分支曾把上游错误体原文塞进 detail——既写进
    /// `gateway_request_logs.attempts_json`，又被当作失败摘要回给客户端。
    #[test]
    fn upstream_error_detail_is_redacted_before_storage_and_client() {
        let body = r#"{"error":{"message":"bad request"},"received":{"Authorization":"Bearer sk-abcdefghijklmnop","api_key":"ak-1234567890"}}"#;
        let detail = redact_upstream_body(body, 200);
        assert!(!detail.contains("sk-abcdefghijklmnop"), "{detail}");
        assert!(!detail.contains("ak-1234567890"), "{detail}");
        assert!(detail.contains("***"), "{detail}");
        // 中文错误体不能因为脱敏而 panic（与 P0 同一函数）
        let zh = redact_upstream_body("认证失败：凭据已过期，token 已吊销", 200);
        assert!(zh.contains("认证失败"), "{zh}");
        // 超长正文按字符截断，不会切在字节中间
        let long = "失".repeat(300);
        assert_eq!(redact_upstream_body(&long, 10).chars().count(), 10);
    }

    #[test]
    fn auth_expired_reason_handles_chinese_upstream_error_body() {
        let r = auth_expired_reason(
            "doubaowork",
            r#"{"error_msg":"认证失败：凭据已过期，请重新登录","error_code":"10001"}"#,
        );
        assert!(r.contains("认证失败"), "{r}");
        assert!(r.contains("10001"), "{r}");

        // 完全不带 JSON 结构的中文错误体走兜底片段分支
        let r = auth_expired_reason("trae", "额度刷新失败：登录态已失效");
        assert!(r.contains("额度刷新失败"), "{r}");
    }

    /// 流式帧与 completed 里的 call_id 必须用同一套兜底，否则客户端配不上调用与结果。
    #[test]
    fn empty_tool_call_ids_fall_back_to_stable_index() {
        assert_eq!(tool_call_id_or_index("call_abc", 3), "call_abc");
        assert_eq!(tool_call_id_or_index("", 0), "call_0");
        assert_eq!(tool_call_id_or_index("   ", 2), "call_2");
        // 同一次响应里两处（流式帧 / completed）用同一 index 必须得到同一个 id
        let ids: Vec<String> = (0..3).map(|i| tool_call_id_or_index("", i)).collect();
        assert_eq!(ids, vec!["call_0", "call_1", "call_2"]);
    }

    /// 回归：跨协议 relay 的 drain 只认内容事件，上游 200 + SSE 错误帧会落进
    /// `_ => {}` 被静默丢弃，随后照常补 finish_reason + [DONE]，客户端把截断的
    /// 本轮当成成功空回复，trace 也停在 Success。
    #[test]
    fn sse_error_frames_are_detected_in_all_upstream_shapes() {
        // OpenAI Chat 风格
        assert!(sse_error_frame_message(&json!({
            "error": {"message": "rate limit exceeded", "type": "rate_limit_error"}
        }))
        .is_some_and(|m| m.contains("rate limit")));
        // Anthropic 风格
        assert!(sse_error_frame_message(&json!({
            "type": "error",
            "error": {"type": "overloaded_error", "message": "Overloaded"}
        }))
        .is_some_and(|m| m.contains("Overloaded")));
        // Responses 风格
        assert!(sse_error_frame_message(&json!({
            "type": "response.failed",
            "response": {"status": "failed", "error": {"code": "server_error", "message": "boom"}}
        }))
        .is_some_and(|m| m.contains("boom")));
        // 只有 code、没有 message
        assert!(
            sse_error_frame_message(&json!({"error": {"code": "invalid_api_key"}}))
                .is_some_and(|m| m.contains("invalid_api_key"))
        );
        // 字符串形态
        assert!(sse_error_frame_message(&json!({"error": "unauthorized"})).is_some());

        // 正常帧不能被误判
        assert!(sse_error_frame_message(&json!({
            "choices": [{"delta": {"content": "hi"}, "finish_reason": null}]
        }))
        .is_none());
        assert!(sse_error_frame_message(&json!({"error": null})).is_none());
        assert!(sse_error_frame_message(&json!({"error": {}})).is_none());
        assert!(sse_error_frame_message(&json!({"type": "message_delta"})).is_none());

        // 错误文案里的凭据同样要脱敏后才能进 trace / 回客户端
        let msg = sse_error_frame_message(&json!({
            "error": {"message": "bad key Bearer sk-abcdefghijklmnopqrst", "code": "401"}
        }))
        .expect("should detect");
        assert!(!msg.contains("sk-abcdefghijklmnopqrst"), "{msg}");
    }

    /// drain 命中错误帧必须立刻中止并回传错误，而不是继续按成功收尾。
    #[tokio::test]
    async fn drain_aborts_on_upstream_error_frame() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let accept = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            // 保持连接存活，避免对端写失败
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            drop(sock);
        });
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();

        let mut buf = String::from(
            "data: {\"choices\":[{\"delta\":{\"content\":\"好\"}}]}\n\ndata: {\"error\":{\"message\":\"quota exhausted\",\"type\":\"insufficient_quota\"}}\n\n",
        );
        let mut st = OpenAiToAnthropicState {
            stop_reason: "end_turn".into(),
            ..Default::default()
        };
        let err = drain_openai_events_to_anthropic(&mut buf, &mut client, &mut st)
            .await
            .expect("no io error")
            .expect("必须识别出错误帧");
        assert!(err.contains("quota exhausted"), "{err}");

        // 已处理的块必须从缓冲区消费掉：relay 在中断分支前还会再 drain 一次流尾，
        // 残留的块会把同样的正文重复下发给客户端。
        assert!(buf.trim().is_empty(), "错误帧后的缓冲必须已消费: {buf:?}");
        let again = drain_openai_events_to_anthropic(&mut buf, &mut client, &mut st)
            .await
            .expect("no io error");
        assert!(again.is_none(), "流尾不应再次识别到错误并重复处理");
        accept.abort();
    }

    #[tokio::test]
    async fn gateway_serves_models_blocks_browser_origin_and_downgrades_ws_to_426() {
        let root = std::env::temp_dir().join(format!("qwitch-gw-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [4u8; 32];

        let mock_upstream = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "choices": [{ "message": { "content": "pong from mock upstream" } }],
                "usage": { "prompt_tokens": 12, "completion_tokens": 8 }
            })))
            .mount(&mock_upstream)
            .await;

        let mut extra = HashMap::new();
        extra.insert("base_url".into(), mock_upstream.uri());
        let acc = db
            .upsert_account(
                &key,
                Some("API兜底"),
                &CredentialEnvelope {
                    tool_id: "custom_api_key".into(),
                    uid: "sk-test".into(),
                    display_name: Some("API兜底".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "sk-test-token".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra,
                    },
                },
            )
            .unwrap();

        let _pool = db
            .create_pool(
                &key,
                &CreatePoolInput {
                    id: None,
                    name: "Gateway Pool".into(),
                    description: "".into(),
                    scene_tag: "Coding".into(),
                    strategy: PoolStrategy::Order,
                    affinity_mode: AffinityMode::AutoCache,
                    skip_active_client_account: false,
                    cooldown_seconds: 60,
                    auto_refresh_on_401: false,
                    fallback_api_key_enabled: true,
                    members: vec![CreatePoolMemberInput {
                        account_id: acc.id,
                        supported_models: vec!["deepseek-v4-pro".into()],
                        tier: MemberTier::T3Fallback,
                    }],
                    enabled_model_ids: None,
                },
            )
            .unwrap();

        let rt = Arc::new(GatewayRuntime::new());
        {
            rt.inner.lock().unwrap().port = 0; // ephemeral port for test
        }
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");

        let client = reqwest::Client::new();

        // 0. /v1/models 返回兼容 Anthropic / OpenAI / DSH 的完整字段并支持 User-Agent 识别 Claude
        let models_resp = client
            .get(format!("http://127.0.0.1:{port}/v1/models"))
            .header("User-Agent", "ClaudeDesktop/2.7")
            .bearer_auth("qwitch-bind-claude-desktop")
            .send()
            .await
            .unwrap();
        assert_eq!(models_resp.status().as_u16(), 200);
        let models_json: Value = models_resp.json().await.unwrap();
        assert_eq!(models_json["has_more"], false);
        assert_eq!(models_json["data"][0]["type"], "model");
        assert_eq!(models_json["data"][0]["name"], "deepseek-v4-pro");
        assert_eq!(models_json["data"][0]["display_name"], "deepseek-v4-pro");
        assert!(models_json["data"][0]["id"]
            .as_str()
            .unwrap()
            .starts_with("mythos-qwitch-"));

        // 1. 浏览器 Origin 请求必须被 403 拦截
        let evil = client
            .get(format!("http://127.0.0.1:{port}/v1/models"))
            .header("Origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(evil.status().as_u16(), 403);

        // 1b. 缺少 / 伪造绑定令牌必须 401（防止任意本机进程白嫖）
        let no_token = client
            .get(format!("http://127.0.0.1:{port}/v1/models"))
            .send()
            .await
            .unwrap();
        assert_eq!(no_token.status().as_u16(), 401);
        let bad_token = client
            .get(format!("http://127.0.0.1:{port}/v1/models"))
            .bearer_auth("qwitch-bind-evil")
            .send()
            .await
            .unwrap();
        assert_eq!(bad_token.status().as_u16(), 401);

        // 2. Codex WebSocket 升级返回 426（鉴权已前置：无令牌的 WS 会先得 401）
        let ws = client
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-opencode")
            .header("Upgrade", "websocket")
            .send()
            .await
            .unwrap();
        assert_eq!(ws.status().as_u16(), 426);

        // 3. OpenAI Chat 正常请求打通上游 Mock 并写库 trace
        let chat = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": "gateway-pool/deepseek-v4-pro",
                "messages": [{ "role": "user", "content": "ping" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(chat.status().as_u16(), 200);
        let body: Value = chat.json().await.unwrap();
        assert_eq!(
            body["choices"][0]["message"]["content"],
            "pong from mock upstream"
        );

        let traces = db.list_routing_traces(10).unwrap();
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].final_model, "deepseek-v4-pro");

        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn gateway_streams_openai_chat_sse_passthrough() {
        let root = std::env::temp_dir().join(format!("qwitch-gw-stream-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [9u8; 32];

        let mock_upstream = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: [DONE]\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock_upstream)
            .await;

        let mut extra = HashMap::new();
        extra.insert("base_url".into(), mock_upstream.uri());
        let acc = db
            .upsert_account(
                &key,
                Some("流式兜底"),
                &CredentialEnvelope {
                    tool_id: "custom_api_key".into(),
                    uid: "sk-stream".into(),
                    display_name: Some("流式兜底".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "sk-stream".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra,
                    },
                },
            )
            .unwrap();
        db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Stream Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Off,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec!["deepseek-v4-pro".into()],
                    tier: MemberTier::T3Fallback,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();

        let rt = Arc::new(GatewayRuntime::new());
        {
            rt.inner.lock().unwrap().port = 0;
        }
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");

        let client = reqwest::Client::new();
        let resp = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": "deepseek-v4-pro",
                "stream": true,
                "messages": [{ "role": "user", "content": "ping" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(
            body.contains("data:"),
            "expected SSE passthrough, got: {body}"
        );

        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn accepts_chunked_request_body() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let root = std::env::temp_dir().join(format!("qwitch-gw-chunked-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [11u8; 32];
        let rt = Arc::new(GatewayRuntime::new());
        {
            rt.inner.lock().unwrap().port = 0;
        }
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");

        // 用一个足够大的请求体，验证 chunked 解析（若被忽略则估算会退化为最小值 16）
        let body = format!("{{\"model\":\"x\",\"padding\":\"{}\"}}", "a".repeat(300));
        let chunked = format!("{:x}\r\n{}\r\n0\r\n\r\n", body.len(), body);
        let req = format!(
            "POST /v1/messages/count_tokens HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer qwitch-bind-opencode\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{chunked}"
        );
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.unwrap();
        let text = String::from_utf8_lossy(&resp);
        assert!(text.starts_with("HTTP/1.1 200"), "resp: {text}");
        assert!(
            !text.contains("\"input_tokens\":16"),
            "chunked body should be parsed (est > 16), resp: {text}"
        );

        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    async fn spawn_gateway_with_custom_account(
        tool_id: &str,
        model_id: &str,
        base_url: String,
        tag: &str,
    ) -> (
        Arc<QwitchDatabase>,
        Arc<GatewayRuntime>,
        u16,
        std::path::PathBuf,
        String,
    ) {
        let root = std::env::temp_dir().join(format!("qwitch-cross-{tag}-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [21u8; 32];
        let mut extra = HashMap::new();
        extra.insert("base_url".into(), base_url);
        let acc = db
            .upsert_account(
                &key,
                Some("跨协议账号"),
                &CredentialEnvelope {
                    tool_id: tool_id.into(),
                    uid: format!("uid-{tag}"),
                    display_name: Some("跨协议账号".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "tok-cross".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra,
                    },
                },
            )
            .unwrap();
        db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: format!("Cross {tag}"),
                description: String::new(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Off,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id,
                    supported_models: vec![model_id.into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();
        let rt = Arc::new(GatewayRuntime::new());
        {
            rt.inner.lock().unwrap().port = 0;
        }
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");
        let actual_model = db
            .list_pools(&key, &HashMap::new())
            .unwrap()
            .into_iter()
            .flat_map(|p| p.model_policies)
            .map(|p| p.model_id)
            .next()
            .unwrap_or_else(|| model_id.to_string());
        (db, rt, port, root, actual_model)
    }

    #[tokio::test]
    async fn gateway_rejects_agent_with_empty_mounted_pools() {
        // 显式解绑后，客户端若仍持有旧 token，不允许回落到全部号池。
        let (db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "trae_cn",
            "Doubao-Seed-2.1-Turbo",
            "http://127.0.0.1:1".into(),
            "unbound",
        )
        .await;
        db.upsert_agent_binding(&crate::storage::pools::StoredAgentBinding {
            agent_id: crate::domain::AgentId::new("opencode").expect("agent id"),
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options: Default::default(),
            status: crate::domain::AgentBindingStatus::Unbound,
            last_hit_at: None,
        })
        .expect("seed empty binding");
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({"model": model_id, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 403);
        let body = resp.text().await.unwrap();
        assert!(body.contains("no mounted pools"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cross_protocol_openai_client_from_anthropic_upstream_streams() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) =
            spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "a")
                .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("chat.completion.chunk"), "body: {body}");
        assert!(body.contains("Hello"), "body: {body}");
        assert!(body.contains("[DONE]"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cross_protocol_anthropic_client_from_openai_upstream_streams() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) =
            spawn_gateway_with_custom_account("custom_api_key", "deepseek-v4-pro", mock.uri(), "b")
                .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .bearer_auth("qwitch-bind-claude-desktop")
            .json(&json!({"model": model_id, "stream": true, "max_tokens": 64, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("content_block_delta"), "body: {body}");
        assert!(body.contains("Hi"), "body: {body}");
        assert!(body.contains("message_stop"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cross_protocol_tool_calls_openai_client_from_anthropic_upstream() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}\n\nevent: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":3}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) =
            spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "cta")
                .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "messages": [{"role": "user", "content": "read a.txt"}],
                "tools": [{"type": "function", "function": {"name": "read_file", "parameters": {"type": "object", "properties": {}}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("tool_calls"), "body: {body}");
        assert!(body.contains("read_file"), "body: {body}");
        assert!(body.contains("a.txt"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn openai_dual_channel_tool_arguments_are_not_duplicated() {
        // 回归：同一帧里 `delta.tool_calls` 与 `choices[0].tool_calls` 双通道各给一份参数，
        // 旧实现无差别 push_str → 参数被拼成 `{"path":"a.txt"}{"path":"a.txt"}`，
        // 客户端解析非法 JSON，工具调用整轮失败。
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]},\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            mock.uri(),
            "dc1",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .bearer_auth("qwitch-bind-claude-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "read a.txt"}],
                "tools": [{"name": "read_file", "input_schema": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("tool_use"), "body: {body}");
        assert_eq!(
            body.matches("a.txt").count(),
            1,
            "工具参数被重复下发（双通道拼接）：{body}"
        );
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn openai_repeated_full_snapshot_tool_arguments_replace_instead_of_concatenating() {
        // 回归：上游每帧回**全量快照**而不是分片时，旧实现把完整 JSON 一段段拼起来，
        // 客户端拿到的是非法 JSON。
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\",\\\"mode\\\":\\\"r\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            mock.uri(),
            "dc2",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .bearer_auth("qwitch-bind-claude-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "read a.txt"}],
                "tools": [{"name": "read_file", "input_schema": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("tool_use"), "body: {body}");
        assert_eq!(
            body.matches("a.txt").count(),
            1,
            "全量快照被当成增量拼接了：{body}"
        );
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn anthropic_tool_input_in_content_block_start_reaches_openai_client() {
        // 回归：Anthropic 上游把完整参数放在 `content_block.input`、不发
        // `input_json_delta` 时，旧实现交出「参数为空」的工具调用 → 客户端拿到空参数
        // 直接失败。
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5}}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{\"path\":\"a.txt\"}}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":3}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) =
            spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "cai")
                .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "messages": [{"role": "user", "content": "read a.txt"}],
                "tools": [{"type": "function", "function": {"name": "read_file", "parameters": {"type": "object", "properties": {}}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("tool_calls"), "body: {body}");
        assert!(body.contains("read_file"), "body: {body}");
        assert!(
            body.contains("a.txt"),
            "content_block.input 里的工具参数被丢掉了：{body}"
        );
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn cross_protocol_tool_calls_anthropic_client_from_openai_upstream() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            mock.uri(),
            "ctb",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .bearer_auth("qwitch-bind-claude-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "read a.txt"}],
                "tools": [{"name": "read_file", "input_schema": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("tool_use"), "body: {body}");
        assert!(body.contains("read_file"), "body: {body}");
        assert!(body.contains("a.txt"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn responses_client_streams_from_anthropic_upstream_with_tools() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\nevent: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_9\",\"name\":\"read_file\"}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"b.txt\\\"}\"}}\n\nevent: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":4}}\n\nevent: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) =
            spawn_gateway_with_custom_account("minimax_code_cn", "MiniMax-M2.5", mock.uri(), "rsa")
                .await;
        rt.set_responses_streaming(true);
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-codex-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "input": "read b.txt",
                "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("response.created"), "body: {body}");
        assert!(body.contains("response.output_text.delta"), "body: {body}");
        assert!(body.contains("Hi"), "body: {body}");
        assert!(body.contains("function_call"), "body: {body}");
        assert!(body.contains("read_file"), "body: {body}");
        assert!(body.contains("response.completed"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn responses_client_streams_from_openai_upstream_with_tools() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"Hey\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_7\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"c.txt\\\"}\"}}]}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":6,\"completion_tokens\":3}}\n\ndata: [DONE]\n\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            mock.uri(),
            "rsb",
        )
        .await;
        rt.set_responses_streaming(true);
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-codex-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "input": "read c.txt",
                "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("response.output_text.delta"), "body: {body}");
        assert!(body.contains("Hey"), "body: {body}");
        assert!(body.contains("function_call"), "body: {body}");
        assert!(body.contains("read_file"), "body: {body}");
        assert!(body.contains("response.completed"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 起一个「分两段落」的 OpenAI Chat 上游：先发一段正文增量，停顿 `gap_ms`
    /// 之后才发工具调用与收尾帧。
    ///
    /// 用它把「增量下发」与「整段缓冲」区分开：
    /// - 增量路径：客户端在停顿结束前就能收到第一帧；
    /// - 缓冲路径：客户端要等上游完全结束才一次性收到。
    ///
    /// wiremock 做不到这一点（`set_body_raw` 一次发完，`set_delay` 延迟的是整个响应），
    /// 所以这里用裸 TCP 模拟 SSE 上游。
    async fn spawn_trickling_chat_upstream(gap_ms: u64) -> String {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            // 读完请求头即可（不校验内容，也不等待请求体）。
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            loop {
                match sock.read(&mut tmp).await {
                    Ok(0) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                )
                .await;
            // 第一段：正文增量
            let _ = sock
                .write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n")
                .await;
            let _ = sock.flush().await;
            // 停顿：客户端此时是否已经收到东西，正是「增量 vs 缓冲」的判据。
            tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
            // 第二段：工具调用 + 收尾
            let _ = sock
                .write_all(
                    b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.txt\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
                )
                .await;
            let _ = sock.write_all(b"data: [DONE]\n\n").await;
            let _ = sock.flush().await;
        });
        format!("http://{addr}")
    }

    // 记录本次请求「响应头到达耗时」，供增量/缓冲两条用例断言。
    thread_local! {
        static HEAD_AT: std::cell::RefCell<std::time::Duration> =
            const { std::cell::RefCell::new(std::time::Duration::from_millis(0)) };
    }

    async fn codex_responses_request(
        client: &reqwest::Client,
        port: u16,
        model_id: &str,
    ) -> reqwest::Response {
        let started = std::time::Instant::now();
        let resp = client
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-codex-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "input": "read a.txt",
                "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        HEAD_AT.with(|h| *h.borrow_mut() = started.elapsed());
        resp
    }

    /// Codex（Responses 客户端）带 tools 的请求必须逐帧下发。
    ///
    /// 这条用例专门盯住 v0.9.0 的回退：门禁 `tools.is_empty()` 会把所有带 tools 的
    /// 请求（即 Codex 的全部真实请求）挡在增量流式之外，退化成整段缓冲；而当时的
    /// 集成测试因为缓冲路径同样会发 `response.output_text.delta`，没能发现。
    #[tokio::test]
    async fn codex_responses_with_tools_streams_before_upstream_finishes() {
        let gap_ms = 2500u64;
        let base_url = spawn_trickling_chat_upstream(gap_ms).await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            base_url,
            "trickle",
        )
        .await;
        let client = reqwest::Client::new();
        let mut resp = codex_responses_request(&client, port, &model_id).await;
        assert_eq!(resp.status().as_u16(), 200);

        // 上游要停顿 gap_ms；增量路径下客户端必须在此之前就拿到第一帧。
        // 判据是**响应头到达时间**，不是首帧到达时间：
        // 增量路径下网关先写 SSE 响应头再逐帧补正文，客户端因此能提前拿到响应；
        // 缓冲路径下网关一次性写「头 + 整段正文」，响应头必然等到上游全部结束才到。
        let head_at = HEAD_AT.with(|h| *h.borrow());
        assert!(
            head_at < std::time::Duration::from_millis(1200),
            "响应头在上游停顿结束前就下发了，但首个 SSE 帧不是增量形态：{head_at:?}"
        );

        // 首帧应当只是一小段（response.created / 首个 delta），不能是整段正文。
        let first = resp.chunk().await.unwrap().expect("首个 SSE 帧");
        assert!(
            first.len() < 2048,
            "首个 SSE 帧就是完整响应（{} 字节），说明退化成了整段缓冲",
            first.len()
        );
        let mut body = String::from_utf8_lossy(&first).to_string();
        while let Some(chunk) = resp.chunk().await.unwrap() {
            body.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(body.contains("response.output_text.delta"), "body: {body}");
        assert!(body.contains("function_call"), "body: {body}");
        assert!(body.contains("read_file"), "body: {body}");
        assert!(body.contains("response.completed"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 急停开关必须真的把 Codex 退回整段缓冲（而不是悄悄继续增量）。
    /// 这条同时锁住兼容判定所依赖的事实：徽标降级必须与真实行为一致。
    #[tokio::test]
    async fn codex_responses_with_tools_falls_back_to_buffered_when_streaming_disabled() {
        let gap_ms = 2500u64;
        let base_url = spawn_trickling_chat_upstream(gap_ms).await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            base_url,
            "trickle-off",
        )
        .await;
        rt.set_responses_streaming(false);
        let client = reqwest::Client::new();
        let mut resp = codex_responses_request(&client, port, &model_id).await;
        assert_eq!(resp.status().as_u16(), 200);

        // 急停开关生效时，响应头必须等到上游整段结束才下发。
        let head_at = HEAD_AT.with(|h| *h.borrow());
        assert!(
            head_at >= std::time::Duration::from_millis(2000),
            "关闭增量流式后响应头仍提前下发，急停开关失效：{head_at:?}"
        );

        let mut body = String::new();
        while let Some(chunk) = resp.chunk().await.unwrap() {
            body.push_str(&String::from_utf8_lossy(&chunk));
        }
        // 缓冲路径仍必须给出完整响应（只是到达得晚）。
        assert!(body.contains("response.completed"), "body: {body}");
        assert!(body.contains("read_file"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 私有上游逐帧开关是**全局**状态：并发测试会互相影响，所以用一把测试锁串行化，
    /// 并在退出时把开关恢复成默认（逐帧），避免失败用例把状态留给别的测试。
    ///
    /// 用 tokio 的异步锁：`std::sync::MutexGuard` 不能跨 await 持有（clippy 会拦）。
    static PRIV_STREAMING_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    struct PrivStreamingReset;
    impl Drop for PrivStreamingReset {
        fn drop(&mut self) {
            crate::gateway::set_priv_streaming(true);
        }
    }

    async fn lock_priv_streaming() -> (tokio::sync::MutexGuard<'static, ()>, PrivStreamingReset) {
        let guard = PRIV_STREAMING_TEST_LOCK.lock().await;
        (guard, PrivStreamingReset)
    }

    /// 起一个「分两段落」的 Trae 私有上游：先发一段正文，停顿 `gap_ms` 之后才发第二段。
    ///
    /// 用它把「增量下发」与「整段缓冲」区分开：
    /// - 逐帧路径：客户端在停顿结束前就能收到第一段正文；
    /// - 缓冲路径：客户端要等上游完全结束才一次性收到。
    ///
    /// wiremock 做不到这一点（`set_body_raw` 一次发完，`set_delay` 延迟的是整个响应），
    /// 所以这里用裸 TCP 模拟 SSE 上游。
    async fn spawn_trickling_trae_upstream(gap_ms: u64) -> String {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            // 读完请求头与请求体（Trae 的请求体带整套 IDE 头，必须读完再回响应，
            // 否则客户端写请求体时可能收到 RST）。
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut content_length = 0usize;
            let head_end = loop {
                match sock.read(&mut tmp).await {
                    Ok(0) => return,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break at + 4;
                        }
                    }
                    Err(_) => return,
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            for line in head.lines() {
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            while buf.len() < head_end + content_length {
                match sock.read(&mut tmp).await {
                    Ok(0) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(_) => break,
                }
            }
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                )
                .await;
            // 先发控制事件：真实 Trae 上游第一块永远是 metadata/timing_cost 这类
            // 控制事件，正文（event:output）在后面。若预读只认「队首块」，
            // 就会一路读到流尾把整段吞掉，退化成整段缓冲——这条用例专门守它。
            let _ = sock
                .write_all(
                    b"id:1\nevent:metadata\ndata:{\"model\":\"\",\"session_id\":\"probe\"}\n\n",
                )
                .await;
            let _ = sock
                .write_all(b"id:2\nevent:timing_cost\ndata:{\"name\":\"llm_raw_chat_v2\",\"queue_timing\":19}\n\n")
                .await;
            let _ = sock.flush().await;
            // 第一段：正文增量
            let _ = sock
                .write_all(
                    "event: output\ndata: {\"response\":\"\u{7b2c}\u{4e00}\u{6bb5}\"}\n\n"
                        .as_bytes(),
                )
                .await;
            let _ = sock.flush().await;
            // 停顿：客户端此时是否已经收到正文，正是「增量 vs 缓冲」的判据。
            tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
            // 第二段：正文 + 收尾
            let _ = sock
                .write_all(
                    "event: output\ndata: {\"response\":\"\u{7b2c}\u{4e8c}\u{6bb5}\"}\n\n"
                        .as_bytes(),
                )
                .await;
            let _ = sock
                .write_all(b"event: done\ndata: {\"finish_reason\":\"stop\"}\n\n")
                .await;
            let _ = sock.flush().await;
        });
        format!("http://{addr}")
    }

    /// 起一个「分两段落」的 **OpenAI 形状** SSE 上游：先发一段正文，
    /// 停顿 `gap_ms` 之后才发第二段并收尾。
    ///
    /// 用途：验证**跨协议**桥接是否真的逐帧增量。普通上游（码道/龙虾/MiniMax/
    /// 豆包工作等）走的是 `relay_openai_chat_to_anthropic` /
    /// `relay_openai_chat_to_responses`；这两条路径此前只有「内容存在」断言，
    /// 没有「增量到达」断言——整段缓冲同样能通过那些断言，
    /// 于是「正文一次性出现」这类问题在这里没有任何防线。
    async fn spawn_trickling_openai_upstream(gap_ms: u64) -> String {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                let mut content_length = 0usize;
                let head_end = loop {
                    match sock.read(&mut tmp).await {
                        Ok(0) => return,
                        Ok(n) => {
                            buf.extend_from_slice(&tmp[..n]);
                            if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break at + 4;
                            }
                        }
                        Err(_) => return,
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                for line in head.lines() {
                    let lower = line.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
                while buf.len() < head_end + content_length {
                    match sock.read(&mut tmp).await {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        Err(_) => break,
                    }
                }
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                let _ = sock
                    .write_all(
                        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\u{7b2c}\u{4e00}\u{6bb5}\"}}]}\n\n"
                            .as_bytes(),
                    )
                    .await;
                let _ = sock.flush().await;
                // 停顿：客户端此时是否已经收到正文，正是「增量 vs 缓冲」的判据。
                tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
                let _ = sock
                    .write_all(
                        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\u{7b2c}\u{4e8c}\u{6bb5}\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                            .as_bytes(),
                    )
                    .await;
                let _ = sock.flush().await;
            }
        });
        format!("http://{addr}")
    }

    /// Anthropic 客户端（Claude Desktop / Claude Code）接 OpenAI 形状上游时，
    /// 正文必须**逐帧**到达，而不是等上游整段结束才一次性给出。
    ///
    /// 这条用例直接盯住用户反馈的现象（「正文一次性出现」）。
    #[tokio::test]
    async fn anthropic_client_receives_openai_upstream_text_incrementally() {
        let gap_ms = 2500u64;
        let base_url = spawn_trickling_openai_upstream(gap_ms).await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            base_url,
            "trickle-anthropic",
        )
        .await;
        let client = reqwest::Client::new();
        let started = std::time::Instant::now();
        let mut resp = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .bearer_auth("qwitch-bind-claude-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "max_tokens": 64,
                "messages": [{"role": "user", "content": "hi"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);

        let mut body = String::new();
        let mut first_at = None;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            body.push_str(&String::from_utf8_lossy(&chunk));
            if first_at.is_none() && body.contains("\u{7b2c}\u{4e00}\u{6bb5}") {
                first_at = Some(started.elapsed());
            }
        }
        let first_at = first_at.expect("应收到第一段正文");
        assert!(
            first_at < std::time::Duration::from_millis(1500),
            "跨协议正文仍是整块到达（第一段直到上游停顿结束才到）：{first_at:?}"
        );
        assert!(body.contains("content_block_delta"), "body: {body}");
        assert!(body.contains("\u{7b2c}\u{4e8c}\u{6bb5}"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Responses 客户端（Codex 桌面端）接 OpenAI 形状上游时，
    /// 正文同样必须逐帧到达。
    #[tokio::test]
    async fn responses_client_receives_openai_upstream_text_incrementally() {
        let gap_ms = 2500u64;
        let base_url = spawn_trickling_openai_upstream(gap_ms).await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "custom_api_key",
            "deepseek-v4-pro",
            base_url,
            "trickle-responses",
        )
        .await;
        rt.set_responses_streaming(true);
        let client = reqwest::Client::new();
        let started = std::time::Instant::now();
        let mut resp = client
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-codex-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "input": "hi"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);

        let mut body = String::new();
        let mut first_at = None;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            body.push_str(&String::from_utf8_lossy(&chunk));
            if first_at.is_none() && body.contains("\u{7b2c}\u{4e00}\u{6bb5}") {
                first_at = Some(started.elapsed());
            }
        }
        let first_at = first_at.expect("应收到第一段正文");
        assert!(
            first_at < std::time::Duration::from_millis(1500),
            "跨协议正文仍是整块到达（第一段直到上游停顿结束才到）：{first_at:?}"
        );
        assert!(body.contains("response.output_text.delta"), "body: {body}");
        assert!(body.contains("response.completed"), "body: {body}");
        assert!(body.contains("\u{7b2c}\u{4e8c}\u{6bb5}"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 起一个「分两段落」的 Qoder 私有上游（外层信封 + 内层 OpenAI chunk）。
    async fn spawn_trickling_qoder_upstream(gap_ms: u64) -> String {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut content_length = 0usize;
            let head_end = loop {
                match sock.read(&mut tmp).await {
                    Ok(0) => return,
                    Ok(n) => {
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break at + 4;
                        }
                    }
                    Err(_) => return,
                }
            };
            let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
            for line in head.lines() {
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            while buf.len() < head_end + content_length {
                match sock.read(&mut tmp).await {
                    Ok(0) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(_) => break,
                }
            }
            let _ = sock
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
                )
                .await;
            let frame = |text: &str| {
                let inner = json!({
                    "choices": [{"delta": {"content": text}, "index": 0}],
                    "model": "auto",
                    "object": "chat.completion.chunk"
                });
                format!(
                    "data:{}\n\n",
                    json!({
                        "headers": {"Content-Type": ["application/json"]},
                        "body": inner.to_string(),
                        "statusCodeValue": 200,
                        "statusCode": "OK"
                    })
                )
            };
            let _ = sock.write_all(frame("第一段").as_bytes()).await;
            let _ = sock.flush().await;
            tokio::time::sleep(std::time::Duration::from_millis(gap_ms)).await;
            let _ = sock.write_all(frame("第二段").as_bytes()).await;
            let _ = sock
                .write_all(
                    b"data:{\"headers\":{\"Content-Type\":[\"application/json\"]},\"body\":\"[DONE]\",\"statusCodeValue\":200,\"statusCode\":\"OK\"}\n\n",
                )
                .await;
            let _ = sock.flush().await;
        });
        format!("http://{addr}")
    }

    /// Qoder 私有上游同样必须逐帧下发（与 Trae 走同一套逐帧转换器）。
    #[tokio::test]
    async fn qoder_upstream_streams_text_before_upstream_finishes() {
        let (_guard, _reset) = lock_priv_streaming().await;
        let gap_ms = 2500u64;
        let base_url = spawn_trickling_qoder_upstream(gap_ms).await;
        let (_db, rt, port, root, model_id) =
            spawn_gateway_with_custom_account("qoder_cn", "dfmodel", base_url, "qoder-trickle")
                .await;
        let client = reqwest::Client::new();
        let started = std::time::Instant::now();
        let mut resp = client
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-codex-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "input": "hi",
                "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);

        let mut body = String::new();
        let mut first_text_at = None;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            body.push_str(&String::from_utf8_lossy(&chunk));
            if first_text_at.is_none() && body.contains("第一段") {
                first_text_at = Some(started.elapsed());
            }
        }
        let first_text_at = first_text_at.expect("应收到第一段正文");
        assert!(
            first_text_at < std::time::Duration::from_millis(1500),
            "第一段正文必须在上游停顿结束前到达，否则说明仍是整段缓冲：{first_text_at:?}"
        );
        assert!(body.contains("第二段"), "body: {body}");
        assert!(body.contains("response.output_text.delta"), "body: {body}");
        assert!(body.contains("response.completed"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Trae 私有上游必须逐帧下发：Codex（Responses 客户端）在上游还在生成时就能拿到
    /// 第一段正文，而不是等整轮结束后一次性收到。
    ///
    /// 这条用例直接盯住用户反馈的现象（「接 Trae CN 时正文是一次性出现的」）。
    #[tokio::test]
    async fn trae_upstream_streams_text_before_upstream_finishes() {
        let (_guard, _reset) = lock_priv_streaming().await;
        let gap_ms = 2500u64;
        let base_url = spawn_trickling_trae_upstream(gap_ms).await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "trae_cn",
            "Doubao-Seed-2.1-Turbo",
            base_url,
            "trae-trickle",
        )
        .await;
        let client = reqwest::Client::new();
        let started = std::time::Instant::now();
        let mut resp = client
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-codex-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "input": "hi",
                "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);

        let mut body = String::new();
        let mut first_text_at = None;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            body.push_str(&String::from_utf8_lossy(&chunk));
            if first_text_at.is_none() && body.contains("第一段") {
                first_text_at = Some(started.elapsed());
            }
        }
        let first_text_at = first_text_at.expect("应收到第一段正文");
        assert!(
            first_text_at < std::time::Duration::from_millis(1500),
            "第一段正文必须在上游停顿结束前到达，否则说明仍是整段缓冲：{first_text_at:?}"
        );
        assert!(body.contains("第二段"), "body: {body}");
        assert!(body.contains("response.output_text.delta"), "body: {body}");
        assert!(body.contains("response.completed"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 急停开关必须真的把 Trae/Qoder 退回整段缓冲（而不是悄悄继续增量）。
    /// 兼容徽标依赖这个事实，两者不能脱钩。
    #[tokio::test]
    async fn trae_private_streaming_kill_switch_falls_back_to_buffered() {
        let (_guard, _reset) = lock_priv_streaming().await;
        let gap_ms = 2500u64;
        let base_url = spawn_trickling_trae_upstream(gap_ms).await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "trae_cn",
            "Doubao-Seed-2.1-Turbo",
            base_url,
            "trae-trickle-off",
        )
        .await;
        rt.set_priv_streaming(false);
        let client = reqwest::Client::new();
        let started = std::time::Instant::now();
        let mut resp = client
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .bearer_auth("qwitch-bind-codex-desktop")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "input": "hi",
                "tools": [{"type": "function", "name": "read_file", "parameters": {"type": "object", "properties": {}}}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);

        let mut body = String::new();
        let mut first_text_at = None;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            body.push_str(&String::from_utf8_lossy(&chunk));
            if first_text_at.is_none() && body.contains("第一段") {
                first_text_at = Some(started.elapsed());
            }
        }
        let first_text_at = first_text_at.expect("应收到第一段正文");
        assert!(
            first_text_at >= std::time::Duration::from_millis(2000),
            "关闭逐帧转换后正文仍提前到达，急停开关失效：{first_text_at:?}"
        );
        assert!(body.contains("第二段"), "body: {body}");
        assert!(body.contains("response.completed"), "body: {body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 真机探针（手动执行）：用本机真实 Trae 账号发一次短请求，打印上游每一帧的到达时间。
    ///
    /// 用途：验证「Trae 上游真的逐帧吐字」。如果上游把整段响应一次写完，网关再怎么
    /// 逐帧转换也救不了「正文一次性出现」——这决定了本轮改造是否真的解决问题。
    ///
    /// 默认跳过（手动跑：`cargo test --lib probe_real_trae -- --ignored --nocapture`）：
    /// 会访问真实上游并消耗一点账号额度。
    #[tokio::test]
    #[ignore = "需要本机真实账号与外网，手动执行"]
    async fn probe_real_trae_upstream_frame_timing() {
        let home = std::env::var("HOME").unwrap_or_default();
        let data_dir =
            std::path::PathBuf::from(format!("{home}/Library/Application Support/qwitch"));
        let key_hex = std::fs::read_to_string(data_dir.join("master.key")).expect("读 master.key");
        let key_bytes = hex::decode(key_hex.trim()).expect("master.key 必须是 hex");
        let mut key = [0u8; 32];
        key.copy_from_slice(&key_bytes);
        let db = crate::storage::QwitchDatabase::open(&data_dir.join("qwitch.db")).expect("开库");
        let account_id = std::env::var("QWITCH_PROBE_ACCOUNT")
            .unwrap_or_else(|_| "56d555ba-4a98-4ec3-a25c-2463cbefd63b".to_string());
        let cred = db
            .get_account_credential(&key, &account_id)
            .expect("取 Trae 凭据")
            .1;
        let member = crate::domain::PoolMember {
            id: "probe".into(),
            account_id: account_id.clone(),
            tool_id: "trae_cn".into(),
            label: "探针账号".into(),
            uid_masked: String::new(),
            supported_models: vec!["trae_cn/deepseek-v4.1-flash".into()],
            tier: crate::domain::MemberTier::T1Primary,
            channel: crate::domain::UpstreamChannel::RustNative,
            enabled: true,
            priority: 1,
            quota_percent: 100,
            quota_text: String::new(),
            quota_sort_value: 0.0,
            cooldown_until_ms: None,
            is_active_on_client: None,
            account_status: None,
            code_arts_mode: None,
            last_latency_ms: None,
        };
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let wire_model = std::env::var("QWITCH_PROBE_WIRE_MODEL")
            .unwrap_or_else(|_| "deepseek-v4.1-flash".to_string());
        let scoped_model = format!("trae_cn/{wire_model}");
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: scoped_model,
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text(
                    std::env::var("QWITCH_PROBE_PROMPT").unwrap_or_else(|_| {
                        "用一句话说明什么是编译器，不要调用任何工具。".to_string()
                    }),
                )],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: Some(format!("probe-{}", Uuid::new_v4())),
        };
        let client = long_running_http_client();
        let started = std::time::Instant::now();
        let mut resp = send_trae_stream(client, &member, &cred, &ir, &wire_model)
            .await
            .expect("上游请求失败");
        eprintln!("探针：响应头到达 {:?}", started.elapsed());
        let mut frames = 0usize;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            frames += 1;
            eprintln!(
                "[{:?}] 帧#{frames} {} 字节：{}",
                started.elapsed(),
                chunk.len(),
                String::from_utf8_lossy(&chunk).trim()
            );
        }
        eprintln!("探针：共 {frames} 帧，总耗时 {:?}", started.elapsed());
    }

    /// 真机探针（手动执行）：Qoder CN 私有上游的逐帧到达时间。
    ///
    /// 与 Trae 探针对照：Qoder 的上游是 OpenAI 形状的 chunk，理论上是真流式。
    #[tokio::test]
    #[ignore = "需要本机真实账号与外网，手动执行"]
    async fn probe_real_qoder_upstream_frame_timing() {
        let home = std::env::var("HOME").unwrap_or_default();
        let data_dir =
            std::path::PathBuf::from(format!("{home}/Library/Application Support/qwitch"));
        let key_hex = std::fs::read_to_string(data_dir.join("master.key")).expect("读 master.key");
        let key_bytes = hex::decode(key_hex.trim()).expect("master.key 必须是 hex");
        let mut key = [0u8; 32];
        key.copy_from_slice(&key_bytes);
        let db = crate::storage::QwitchDatabase::open(&data_dir.join("qwitch.db")).expect("开库");
        let account_id = std::env::var("QWITCH_PROBE_ACCOUNT")
            .unwrap_or_else(|_| "54d7c8ea-cda8-43c8-9ff9-9f6278a4cfc4".to_string());
        let cred = db
            .get_account_credential(&key, &account_id)
            .expect("取 Qoder 凭据")
            .1;
        let member = crate::domain::PoolMember {
            id: "probe".into(),
            account_id: account_id.clone(),
            tool_id: "qoder_cn".into(),
            label: "探针账号".into(),
            uid_masked: String::new(),
            supported_models: vec!["qoder_cn/dfmodel".into()],
            tier: crate::domain::MemberTier::T1Primary,
            channel: crate::domain::UpstreamChannel::OpencodeBridge,
            enabled: true,
            priority: 1,
            quota_percent: 100,
            quota_text: String::new(),
            quota_sort_value: 0.0,
            cooldown_until_ms: None,
            is_active_on_client: None,
            account_status: None,
            code_arts_mode: None,
            last_latency_ms: None,
        };
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: format!(
                "qoder_cn/{}",
                std::env::var("QWITCH_PROBE_WIRE_MODEL").unwrap_or_else(|_| "dfmodel".to_string())
            ),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text(
                    std::env::var("QWITCH_PROBE_PROMPT").unwrap_or_else(|_| {
                        "请详细写一篇 600 字左右的中文短文，介绍一下编译器的历史，不要调用任何工具。"
                            .to_string()
                    }),
                )],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
        };
        let client = long_running_http_client();
        let started = std::time::Instant::now();
        let wire_model =
            std::env::var("QWITCH_PROBE_WIRE_MODEL").unwrap_or_else(|_| "dfmodel".to_string());
        let mut resp = send_qoder_stream(client, &member, &cred, &ir, &wire_model)
            .await
            .expect("上游请求失败");
        eprintln!("探针：响应头到达 {:?}", started.elapsed());
        let mut frames = 0usize;
        while let Some(chunk) = resp.chunk().await.unwrap() {
            frames += 1;
            if frames <= 3 || frames.is_multiple_of(50) {
                eprintln!(
                    "[{:?}] 帧#{frames} {} 字节：{}",
                    started.elapsed(),
                    chunk.len(),
                    String::from_utf8_lossy(&chunk).trim()
                );
            }
        }
        eprintln!("探针：共 {frames} 帧，总耗时 {:?}", started.elapsed());
    }

    /// 真机探针（手动执行）：**绕开网关的转换器**，直接读 Trae 上游的原始字节流，
    /// 打印每个网络分块的到达时间与长度。
    ///
    /// 用途：把「上游本来就不流式」与「网关把它压成整块」这两件事彻底分开。
    /// - 若原始分块也全部集中在末尾 → 上游（服务端/中间代理）整块投递，网关侧
    ///   再怎么做逐帧转换也救不了；
    /// - 若原始分块是分散的 → 是网关侧的问题。
    #[tokio::test]
    #[ignore = "需要本机真实账号与外网，手动执行"]
    async fn probe_real_trae_raw_upstream_chunk_timing() {
        use futures_util::StreamExt;
        let home = std::env::var("HOME").unwrap_or_default();
        let data_dir =
            std::path::PathBuf::from(format!("{home}/Library/Application Support/qwitch"));
        let key_hex = std::fs::read_to_string(data_dir.join("master.key")).expect("读 master.key");
        let key_bytes = hex::decode(key_hex.trim()).expect("master.key 必须是 hex");
        let mut key = [0u8; 32];
        key.copy_from_slice(&key_bytes);
        let db = crate::storage::QwitchDatabase::open(&data_dir.join("qwitch.db")).expect("开库");
        let account_id = std::env::var("QWITCH_PROBE_ACCOUNT")
            .unwrap_or_else(|_| "56d555ba-4a98-4ec3-a25c-2463cbefd63b".to_string());
        let cred = db
            .get_account_credential(&key, &account_id)
            .expect("取 Trae 凭据")
            .1;
        use crate::adapter::trae::TraeAdapter;
        let (token_opt, custom_base, _extra) = extract_bearer_and_base_url(&cred);
        let token = token_opt.expect("token");
        let host = validate_custom_base_url(
            "探针",
            custom_base,
            "https://trae-api-cn.mchost.guru".to_string(),
        )
        .expect("host");
        let host = host.trim_end_matches('/').to_string();
        let identity = TraeAdapter::chat_request_identity(&cred, &token);
        let app_version = if identity.app_version.trim().is_empty() {
            "0.1.69".to_string()
        } else {
            identity.app_version.clone()
        };
        let ctx = TraeRetryCtx {
            client: long_running_http_client().clone(),
            url: format!("{host}/api/agent/v3/llm_utils_chat"),
            token,
            app_version,
            device_id: identity.device_id.clone(),
            uid: identity.uid.clone(),
            body: Value::Null,
        };
        use crate::gateway::ir::{IrMessage, IrPart, IrRole};
        let ir = IrRequest {
            incoming_protocol: WireProtocolKind::OpenaiChat,
            model: "trae_cn/deepseek-v4.1-flash".into(),
            stream: true,
            system_prompt: None,
            messages: vec![IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text(
                    std::env::var("QWITCH_PROBE_PROMPT").unwrap_or_else(|_| {
                        "请详细写一篇 600 字左右的中文短文，介绍一下编译器的历史，不要调用任何工具。"
                            .to_string()
                    }),
                )],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: Some(format!("probe-raw-{}", Uuid::new_v4())),
        };
        let route = resolve_trae_route_meta("trae_cn", "deepseek-v4.1-flash");
        let body = build_trae_body_with_route(&ir, &route).expect("构造请求体");
        let ctx = TraeRetryCtx {
            body: body.clone(),
            ..ctx
        };
        let started = std::time::Instant::now();
        let resp = trae_request_builder(&ctx, &body)
            .send()
            .await
            .expect("上游请求失败");
        eprintln!(
            "探针：响应头到达 {:?}，status={}，content-length={:?}",
            started.elapsed(),
            resp.status(),
            resp.content_length()
        );
        let mut stream = resp.bytes_stream();
        let mut chunks = 0usize;
        let mut total = 0usize;
        let mut dump: Vec<u8> = Vec::new();
        let mut chunk_log: Vec<String> = Vec::new();
        while let Some(item) = stream.next().await {
            let bytes = item.expect("读上游字节");
            chunks += 1;
            total += bytes.len();
            chunk_log.push(format!(
                "[{:?}] #{chunks} {} 字节",
                started.elapsed(),
                bytes.len()
            ));
            if chunks <= 3 {
                eprintln!(
                    "--- 上游分块#{chunks} 原文（{} 字节）---\n{}\n--- 结束 ---",
                    bytes.len(),
                    String::from_utf8_lossy(&bytes)
                );
            }
            dump.extend_from_slice(&bytes);
        }
        let _ = std::fs::write("/tmp/trae_raw_sse.txt", &dump);
        eprintln!(
            "探针：前 12 个分块的到达时刻：\n{}",
            chunk_log
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
        eprintln!(
            "探针：上游共 {chunks} 个网络分块 / {total} 字节，总耗时 {:?}",
            started.elapsed()
        );
    }

    /// 真机探针（手动执行）：起一个**真实网关**（真实库 + 真实账号 + 真实上游），
    /// 按出口逐个测量「客户端收到每一帧的时刻」。
    ///
    /// 用途：一次性回答「除 Trae 外，其他出口还有没有『正文一次性出现』的问题」。
    /// 判据：首个正文帧的时刻 ≪ 总耗时 ⇒ 逐帧；两者接近 ⇒ 整段缓冲。
    #[tokio::test]
    #[ignore = "需要本机真实账号与外网，手动执行"]
    async fn probe_real_gateway_egress_stream_timing() {
        let home = std::env::var("HOME").unwrap_or_default();
        let data_dir =
            std::path::PathBuf::from(format!("{home}/Library/Application Support/qwitch"));
        let key_hex = std::fs::read_to_string(data_dir.join("master.key")).expect("读 master.key");
        let key_bytes = hex::decode(key_hex.trim()).expect("master.key 必须是 hex");
        let mut key = [0u8; 32];
        key.copy_from_slice(&key_bytes);
        let db = Arc::new(
            crate::storage::QwitchDatabase::open(&data_dir.join("qwitch.db")).expect("开库"),
        );
        let rt = Arc::new(GatewayRuntime::new());
        rt.inner.lock().unwrap().port = 0;
        let port = rt
            .start_server(
                Arc::clone(&db),
                key,
                crate::plugins::global_tool_adapters().unwrap_or_default(),
            )
            .await
            .expect("启动网关");
        eprintln!("探针：真实网关已启动，端口 {port}");

        let targets: [(&str, &str); 7] = [
            ("lobsterai", "deepseek-v4.1-flash"),
            ("minimax_code_cn", "minimax-m3.1-flash"),
            ("codearts", "deepseek-v4.1-flash-1017"),
            ("doubaowork", "deepseek-v4.1-flash"),
            ("trae_cn", "deepseek-v4.1-flash"),
            ("workbuddy", "deepseek-v4.1-flash"),
            ("qoder_cn", "dfmodel"),
        ];
        let client = reqwest::Client::new();
        for (tool, model) in targets {
            let model_key = format!("{tool}/{model}");
            let started = std::time::Instant::now();
            let sent = client
                .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .bearer_auth("qwitch-bind-opencode")
                .json(&json!({
                    "model": model_key,
                    "stream": true,
                    "messages": [{"role": "user", "content": "请写一段 300 字左右的中文短文，介绍编译器历史，不要调用任何工具。"}]
                }))
                .send()
                .await;
            let mut resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("{tool}: 请求失败 {e}");
                    continue;
                }
            };
            let ok = resp.status().is_success();
            if !ok {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                eprintln!(
                    "{tool}: HTTP {status} {}",
                    body.chars().take(160).collect::<String>()
                );
                continue;
            }
            let mut head_at = None;
            let mut first_content_at = None;
            let mut frames = 0usize;
            while let Some(chunk) = resp.chunk().await.unwrap() {
                frames += 1;
                let text = String::from_utf8_lossy(&chunk);
                if head_at.is_none() {
                    head_at = Some(started.elapsed());
                }
                if first_content_at.is_none()
                    && (text.contains("\"content\"") || text.contains("content_block_delta"))
                {
                    first_content_at = Some(started.elapsed());
                }
            }
            let total = started.elapsed();
            let detail = db
                .list_routing_traces(1)
                .unwrap()
                .first()
                .and_then(|t| t.attempts.first().map(|a| a.detail.clone()))
                .unwrap_or_default();
            eprintln!(
                "{tool}: 头 {:?} / 首个正文 {:?} / {frames} 帧 / 总 {:?}｜{}",
                head_at.unwrap_or_default(),
                first_content_at.unwrap_or_default(),
                total,
                detail.chars().take(90).collect::<String>()
            );
        }
        rt.stop_server();
    }

    /// 真机探针（手动执行）：把某个出口的**每一帧**连同到达时刻打印出来。
    ///
    /// 用途：正文「一次性到达」时，要看上游到底发了什么帧、是什么形状。
    /// 用法：QWITCH_PROBE_MODEL=minimax_code_cn/minimax-m3.1-flash cargo test --lib probe_real_gateway_frames -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "需要本机真实账号与外网，手动执行"]
    async fn probe_real_gateway_frames() {
        let home = std::env::var("HOME").unwrap_or_default();
        let data_dir =
            std::path::PathBuf::from(format!("{home}/Library/Application Support/qwitch"));
        let key_hex = std::fs::read_to_string(data_dir.join("master.key")).expect("读 master.key");
        let key_bytes = hex::decode(key_hex.trim()).expect("master.key 必须是 hex");
        let mut key = [0u8; 32];
        key.copy_from_slice(&key_bytes);
        let db = Arc::new(
            crate::storage::QwitchDatabase::open(&data_dir.join("qwitch.db")).expect("开库"),
        );
        let rt = Arc::new(GatewayRuntime::new());
        rt.inner.lock().unwrap().port = 0;
        let port = rt
            .start_server(
                Arc::clone(&db),
                key,
                crate::plugins::global_tool_adapters().unwrap_or_default(),
            )
            .await
            .expect("启动网关");
        let model_key = std::env::var("QWITCH_PROBE_MODEL")
            .unwrap_or_else(|_| "minimax_code_cn/minimax-m3.1-flash".to_string());
        let client = reqwest::Client::new();
        let started = std::time::Instant::now();
        let mut resp = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": model_key,
                "stream": true,
                "messages": [{"role": "user", "content": "请写一段 200 字左右的中文短文，介绍编译器历史，不要调用任何工具。"}]
            }))
            .send()
            .await
            .expect("请求失败");
        let mut frames = 0usize;
        let mut tail: Vec<String> = Vec::new();
        while let Some(chunk) = resp.chunk().await.unwrap() {
            frames += 1;
            let text = String::from_utf8_lossy(&chunk);
            let preview = text
                .chars()
                .take(150)
                .collect::<String>()
                .replace('\n', " ");
            let line = format!("[{:?}] #{frames} {preview}", started.elapsed());
            if frames <= 25 {
                eprintln!("{line}");
            } else {
                tail.push(line);
                if tail.len() > 12 {
                    tail.remove(0);
                }
            }
        }
        eprintln!("---- 最后 12 帧 ----");
        for l in tail {
            eprintln!("{l}");
        }
        eprintln!("探针：共 {frames} 帧，总耗时 {:?}", started.elapsed());
        rt.stop_server();
    }

    #[tokio::test]
    async fn cross_protocol_parses_crlf_sse_frames() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        "event: message_start\r\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":2}}}\r\n\r\nevent: content_block_delta\r\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\r\n\r\nevent: message_delta\r\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\r\n\r\nevent: message_stop\r\ndata: {\"type\":\"message_stop\"}\r\n\r\n",
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "minimax_code_cn",
            "MiniMax-M2.5",
            mock.uri(),
            "crlf",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({"model": model_id, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(
            body.contains("Hi"),
            "CRLF SSE should be parsed, body: {body}"
        );
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn codex_unmatched_model_resolves_own_signin_and_forwards_upstream() {
        assert!(resolve_target_pool_and_model(
            &[],
            Some(TargetAgentId::CodexDesktop),
            "gpt-6-luna"
        )
        .is_none());

        let tmp = std::env::temp_dir().join(format!("qwitch-codex-own-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("auth.json"),
            serde_json::to_string_pretty(&json!({
                "auth_mode": "chatgpt",
                "OPENAI_API_KEY": null,
                "tokens": {
                    "access_token": "oauth-jwt-sample",
                    "account_id": "acc-uuid-123"
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let headers = HashMap::new();
        let resolved = resolve_codex_own_auth(
            "/v1/responses",
            &headers,
            "qwitch-bind-codex-desktop",
            Some(&tmp),
        )
        .expect("should resolve ChatGPT OAuth from auth.json");
        assert_eq!(
            resolved.upstream_url,
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(resolved.bearer_token, "oauth-jwt-sample");
        assert_eq!(resolved.account_id.as_deref(), Some("acc-uuid-123"));

        let compact = resolve_codex_own_auth(
            "/v1/responses/compact",
            &headers,
            "qwitch-bind-codex-desktop",
            Some(&tmp),
        )
        .expect("compact endpoint");
        assert_eq!(
            compact.upstream_url,
            "https://chatgpt.com/backend-api/codex/responses/compact"
        );

        let mock_chatgpt = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/backend-api/codex/responses"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n",
                    ),
            )
            .mount(&mock_chatgpt)
            .await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let auth_override = CodexOwnAuth {
            upstream_url: format!("{}/backend-api/codex/responses", mock_chatgpt.uri()),
            bearer_token: resolved.bearer_token.clone(),
            account_id: resolved.account_id.clone(),
        };
        let mut req_headers = HashMap::new();
        req_headers.insert("content-type".into(), "application/json".into());
        req_headers.insert("x-codex-turn-metadata".into(), "turn-1".into());
        req_headers.insert("x-openai-actor-authorization".into(), "qwitch".into());

        let srv = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            // 先读完客户端发来的 HTTP 请求头，避免 Windows (Winsock) 在接收缓冲区仍有未读数据时
            // 关闭连接发送 TCP RST (WSAECONNRESET / 10054) 导致 reqwest 读响应失败。
            let mut req_buf = Vec::new();
            let mut chunk = [0u8; 1024];
            while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") && req_buf.len() < 8192 {
                let n = s.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                req_buf.extend_from_slice(&chunk[..n]);
            }
            let res = forward_codex_own_signin_request(
                &mut s,
                &auth_override,
                &req_headers,
                br#"{"model":"gpt-6-luna","input":[]}"#,
            )
            .await
            .expect("forward");
            assert_eq!(res.0, 200);
            let _ = tokio::io::AsyncWriteExt::shutdown(&mut s).await;
        });

        let client = reqwest::Client::new();
        let resp = client.get(format!("http://{addr}/")).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        assert!(resp.text().await.unwrap().contains("response.completed"));
        srv.await.unwrap();

        let received = mock_chatgpt.received_requests().await.unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(
            received[0]
                .headers
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            "Bearer oauth-jwt-sample"
        );
        assert_eq!(
            received[0]
                .headers
                .get("chatgpt-account-id")
                .unwrap()
                .to_str()
                .unwrap(),
            "acc-uuid-123"
        );
        assert_eq!(
            received[0]
                .headers
                .get("x-codex-turn-metadata")
                .unwrap()
                .to_str()
                .unwrap(),
            "turn-1"
        );
        assert!(received[0]
            .headers
            .get("x-openai-actor-authorization")
            .is_none());

        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn openai_frame_tool_calls_reads_all_historical_shapes() {
        // 标准流式
        let v = json!({"choices":[{"delta":{"tool_calls":[
            {"index":0,"id":"call_a","function":{"name":"bash","arguments":"{\"c\":"}}]}}]});
        let out = openai_frame_tool_calls(&v);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, "call_a");
        assert_eq!(out[0].2, "bash");

        // 调用被提到 choice 级别（部分兼容层）
        let v = json!({"choices":[{"tool_calls":[
            {"index":1,"id":"call_b","function":{"name":"read","arguments":"{}"}}]}]});
        let out = openai_frame_tool_calls(&v);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].0, 1);
        assert_eq!(out[0].2, "read");

        // 旧式单调用 `delta.function_call`
        let v = json!({"choices":[{"delta":{"function_call":{"name":"bash","arguments":"{}\""}}}]});
        let out = openai_frame_tool_calls(&v);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].2, "bash");

        // 纯文本帧不应造出调用
        assert!(
            openai_frame_tool_calls(&json!({"choices":[{"delta":{"content":"hi"}}]})).is_empty()
        );
    }

    #[test]
    fn tool_argument_merge_distinguishes_snapshot_from_fragment() {
        // 增量分片：必须拼接
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"pa");
        merge_tool_arguments(&mut acc, "th\":\"a.txt\"}");
        assert_eq!(acc, "{\"path\":\"a.txt\"}");

        // 全量快照重复下发：必须替换而不是拼接（否则拼出非法 JSON）
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
        merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
        assert_eq!(acc, "{\"path\":\"a.txt\"}");

        // 全量快照逐帧变长：后一帧是更完整的快照，必须替换而不是拼接
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
        merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\",\"mode\":\"r\"}");
        assert_eq!(acc, "{\"path\":\"a.txt\",\"mode\":\"r\"}");

        // 同一分片重复下发：忽略
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"pa");
        merge_tool_arguments(&mut acc, "{\"pa");
        assert_eq!(acc, "{\"pa");

        // 空对象占位（Anthropic content_block_start.input = {}）→ 用真实参数替换
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{}");
        merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
        assert_eq!(acc, "{\"path\":\"a.txt\"}");

        // 空分片忽略
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
        merge_tool_arguments(&mut acc, "");
        assert_eq!(acc, "{\"path\":\"a.txt\"}");
    }

    #[test]
    fn tool_argument_merge_keeps_complete_json_when_tail_fragment_arrives() {
        // 回归：累计已是完整 JSON、再来尾片段时，旧实现把参数**整体替换**成那个片段
        // （参数丢失）；现在必须两者都保留。
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"path\":\"a.txt\"}");
        merge_tool_arguments(&mut acc, ",\"mode\":\"r\"}");
        assert!(
            acc.contains("\"path\":\"a.txt\""),
            "完整 JSON 被尾片段覆盖了: {acc}"
        );
        assert!(acc.contains("\"mode\":\"r\""), "尾片段被丢弃了: {acc}");

        // Trae 原生调用路径走同一个合并函数，语义必须一致
        let mut acc = String::new();
        merge_trae_arguments(&mut acc, "{\"path\":\"a.txt\"}");
        merge_trae_arguments(&mut acc, ",\"mode\":\"r\"}");
        assert!(
            acc.contains("\"path\":\"a.txt\""),
            "Trae 路径下完整 JSON 被尾片段覆盖了: {acc}"
        );
    }

    #[test]
    fn tool_argument_merge_preserves_braces_and_nested_objects() {
        // 后续增量 token 是 `{` 或 `{"` 时，不能被 `accumulated.starts_with(next)` 静默吞掉
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"code\":\"fn f() ");
        merge_tool_arguments(&mut acc, "{");
        merge_tool_arguments(&mut acc, " return 1; }\"}");
        assert_eq!(acc, "{\"code\":\"fn f() { return 1; }\"}");

        // 嵌套对象内层分片本身是合法 JSON 对象时，外层尚未闭合，不能把外层覆盖掉
        let mut acc = String::new();
        merge_tool_arguments(&mut acc, "{\"config\":");
        merge_tool_arguments(&mut acc, "{\"debug\":true}");
        merge_tool_arguments(&mut acc, "}");
        assert_eq!(acc, "{\"config\":{\"debug\":true}}");
    }

    #[test]
    fn anthropic_tool_input_seed_ignores_empty_placeholder() {
        // 空对象只是「参数走增量帧」的信号，不能当成真实参数
        assert!(anthropic_tool_input_seed(&json!({"content_block":{"input":{}}})).is_none());
        assert!(anthropic_tool_input_seed(&json!({"content_block":{"type":"tool_use"}})).is_none());
        let seed = anthropic_tool_input_seed(&json!({"content_block":{"input":{"path":"a.txt"}}}))
            .expect("seed");
        assert!(seed.contains("\"path\":\"a.txt\""), "{seed}");
    }

    #[test]
    fn buffered_parse_reads_legacy_and_block_shapes() {
        // 旧式 message.function_call
        let ir = parse_upstream_response_body(
            r#"{"choices":[{"message":{"content":"","function_call":{"name":"bash","arguments":"{\"command\":\"ls\"}"}},"finish_reason":"stop"}]}"#,
            "custom/model",
            &["bash".to_string()],
        );
        assert_eq!(ir.tool_calls.len(), 1);
        assert_eq!(ir.tool_calls[0].1, "bash");
        assert_eq!(ir.finish_reason, "tool_calls");

        // 正文是内容块数组
        let ir = parse_upstream_response_body(
            r#"{"choices":[{"message":{"content":[{"type":"text","text":"你好"},{"type":"text","text":"，世界"}]},"finish_reason":"stop"}]}"#,
            "custom/model",
            &[],
        );
        assert_eq!(ir.text, "你好，世界");

        // 正文里写出来的 DSML 调用（缓冲路径没有流式护栏，必须在这里反解）
        let dsml = "<｜DSML｜｜ calls>\n<｜DSML｜｜ invoke name=\"bash\"><｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜DSML｜｜ parameter></｜DSML｜｜ invoke>\n</｜DSML｜｜ calls>";
        let ir = parse_upstream_response_body(
            &json!({"choices":[{"message":{"content":dsml},"finish_reason":"stop"}]}).to_string(),
            "custom/model",
            &["bash".to_string()],
        );
        assert_eq!(ir.tool_calls.len(), 1, "缓冲路径必须反解出调用");
        assert_eq!(ir.text, "", "标记不能留在正文里");
        assert_eq!(ir.finish_reason, "tool_calls");
    }

    #[tokio::test]
    async fn workbuddy_uses_v2_stream_and_parses_sse_and_json_responses() {
        let sse_sample = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think-\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"world\",\"tool_calls\":[{\"index\":0,\"id\":\"call_wb_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":22}}\n\n",
            "data: [DONE]\n\n"
        );
        let sse_ir = parse_upstream_response_body(sse_sample, "workbuddy/hy4flash-free", &[]);
        assert_eq!(sse_ir.text, "hello world");
        assert_eq!(sse_ir.thinking.as_deref(), Some("think-"));
        assert_eq!(sse_ir.finish_reason, "tool_calls");
        assert_eq!(sse_ir.usage.input_tokens, 11);
        assert_eq!(sse_ir.usage.output_tokens, 22);
        assert_eq!(sse_ir.tool_calls.len(), 1);
        assert_eq!(sse_ir.tool_calls[0].0, "call_wb_1");
        assert_eq!(sse_ir.tool_calls[0].1, "read_file");
        assert_eq!(sse_ir.tool_calls[0].2, "{\"path\":\"a.rs\"}");

        let json_ir = parse_upstream_response_body(
            r#"{"choices":[{"message":{"content":"plain ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#,
            "custom/model",
            &[],
        );
        assert_eq!(json_ir.text, "plain ok");
        assert_eq!(json_ir.usage.input_tokens, 3);
        assert_eq!(json_ir.usage.output_tokens, 4);

        let root = std::env::temp_dir().join(format!("qwitch-wb-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [7u8; 32];

        let mock_wb = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"step1\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"wb-pong\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":15,\"completion_tokens\":9}}\n\n",
                        "data: [DONE]\n\n"
                    )),
            )
            .mount(&mock_wb)
            .await;

        let mut extra = HashMap::new();
        extra.insert("base_url".into(), mock_wb.uri());
        let acc = db
            .upsert_account(
                &key,
                Some("WB 账号"),
                &CredentialEnvelope {
                    tool_id: "workbuddy".into(),
                    uid: "wb-uid-1".into(),
                    display_name: Some("WB 账号".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "wb-jwt-token".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra,
                    },
                },
            )
            .unwrap();

        let _pool = db
            .create_pool(
                &key,
                &CreatePoolInput {
                    id: None,
                    name: "WB Pool".into(),
                    description: "".into(),
                    scene_tag: "Coding".into(),
                    strategy: PoolStrategy::Order,
                    affinity_mode: AffinityMode::AutoCache,
                    skip_active_client_account: false,
                    cooldown_seconds: 60,
                    auto_refresh_on_401: false,
                    fallback_api_key_enabled: false,
                    members: vec![CreatePoolMemberInput {
                        account_id: acc.id,
                        supported_models: vec!["workbuddy/hy4flash-free".into()],
                        tier: MemberTier::T1Primary,
                    }],
                    enabled_model_ids: None,
                },
            )
            .unwrap();

        let rt = Arc::new(GatewayRuntime::new());
        rt.inner.lock().unwrap().port = 0;
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");

        let client = reqwest::Client::new();
        let resp = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-dsh")
            .json(&json!({
                "model": "workbuddy/hy4flash-free",
                "messages": [{ "role": "user", "content": "hi" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["choices"][0]["message"]["content"], "wb-pong");

        let received = mock_wb.received_requests().await.unwrap();
        assert_eq!(received.len(), 1);
        let req_json: Value = serde_json::from_slice(&received[0].body).unwrap();
        assert_eq!(req_json["stream"], true);
        assert_eq!(req_json["model"], "hy4flash-free");
        assert_eq!(
            received[0]
                .headers
                .get("user-agent")
                .unwrap()
                .to_str()
                .unwrap(),
            "WorkBuddy/5.9.3 WorkBuddy/5.9.3 CLI/2.165.0"
        );
        assert_eq!(
            received[0]
                .headers
                .get("x-domain")
                .unwrap()
                .to_str()
                .unwrap(),
            "copilot.tencent.com"
        );
        assert_eq!(
            received[0]
                .headers
                .get("x-product")
                .unwrap()
                .to_str()
                .unwrap(),
            "SaaS"
        );
        assert!(received[0].headers.get("x-conversation-id").is_some());

        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 回归：同协议透传必须拦截「上游 HTTP 200 + SSE 错误帧」。
    ///
    /// 真机形态（LobsterAI 账号被上游限流）：上游回 HTTP 200，正文是一个
    /// `event: error` 帧（Anthropic 形状 `{"type":"error","error":{...}}`）。
    /// 旧实现把它原样透传给 OpenAI 客户端——客户端只认 `data:` 里的 choices，
    /// 于是表现为「成功但内容为空」，不重试；网关还把这一轮记成 success，
    /// 观测页完全看不到错误。
    ///
    /// 期望：客户端拿到 OpenAI 形状的 error 帧 + 原始错误文案，轨迹记为 failed。
    #[tokio::test]
    async fn passthrough_converts_upstream_error_frame_into_client_error() {
        let root = std::env::temp_dir().join(format!("qwitch-lob-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [9u8; 32];

        let mock = MockServer::start().await;
        // 恢复时间必须相对当前时间生成，否则夹具过期后会被当成「已恢复」而走默认冷却。
        let offset = chrono::FixedOffset::east_opt(8 * 3600).unwrap();
        let recovery = chrono::Utc::now().with_timezone(&offset) + chrono::Duration::hours(2);
        let recovery_str = recovery.format("%Y-%m-%d %H:%M:%S").to_string();
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(format!(
                        "event: error\n\
                         data: {{\"type\":\"error\",\"error\":{{\"message\":\"账号暂时无法使用相关服务，预计于 {} (UTC+08:00) 恢复。请通过有道龙虾官方客户端或官网使用服务，勿通过第三方反向代理或插件转接、共享本账号的服务额度。再次出现异常使用可能导致永久停用。\"}}}}\n\n",
                        recovery_str
                    )),
            )
            .mount(&mock)
            .await;

        let mut extra = HashMap::new();
        extra.insert("base_url".into(), mock.uri());
        extra.insert("allow_lan_http".into(), "true".into());
        let acc = db
            .upsert_account(
                &key,
                Some("龙虾账号"),
                &CredentialEnvelope {
                    tool_id: "lobsterai".into(),
                    uid: "lob-uid-1".into(),
                    display_name: Some("龙虾账号".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "lob-token".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra,
                    },
                },
            )
            .unwrap();

        db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "龙虾 Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: false,
                members: vec![CreatePoolMemberInput {
                    account_id: acc.id.clone(),
                    supported_models: vec!["lobsterai/deepseek-v4.1-flash".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .unwrap();

        let rt = Arc::new(GatewayRuntime::new());
        rt.inner.lock().unwrap().port = 0;
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");

        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-dsh")
            .json(&json!({
                "model": "lobsterai/deepseek-v4.1-flash",
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        // 客户端要拿到 OpenAI 形状的 error，并保留上游原始文案
        assert!(body.contains("\"error\""), "{body}");
        assert!(body.contains("账号暂时无法使用相关服务"), "{body}");
        // 不能把另一种协议形状的原始错误帧原样透传
        assert!(!body.contains("event: error"), "{body}");
        // 失败的一轮不能记成成功
        let traces = db.list_routing_traces(5).unwrap();
        let last = traces.first().expect("应有路由轨迹");
        assert_eq!(last.status, RoutingTraceStatus::Failed, "{last:?}");
        // attempt 也不能留在「ok」：这一轮既没完成也没正常收尾
        assert!(
            last.attempts
                .iter()
                .all(|a| a.outcome != RoutingAttemptOutcome::Ok),
            "失败的一轮里不该有 ok 的 attempt: {last:?}"
        );
        // 账号级封禁 → 该账号必须被冷却，且冷却到上游给出的恢复时间为止。
        // 不冷却的话，被封的账号仍是第一优先级，之后每个请求都先白打它一次。
        let cooldowns = rt.cooldown_snapshot();
        let until = cooldowns
            .get(&acc.id)
            .copied()
            .unwrap_or_else(|| panic!("被封禁的账号必须进入冷却: {cooldowns:?}"));
        let expected = recovery.timestamp();
        assert_eq!(until, expected * 1000, "冷却应精确到上游给出的恢复时间");

        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 真机探针（手动执行）：对比「客户端配置里写入的模型目录」与「网关 /v1/models
    /// 实际暴露的模型」，验证三方一致性。
    ///
    /// 客户端配置（opencode.jsonc / qwitch_models.json）里的模型 ID 必须与网关暴露的
    /// wire_model_id 完全一致：不一致时，客户端要么列出用不了的模型（点了就 404），
    /// 要么用户选不到真正能用的那个。
    ///
    /// 用法：`cargo test --lib probe_real_gateway_model_catalog -- --ignored --nocapture --test-threads=1`
    #[tokio::test]
    #[ignore = "需要本机真实账号与外网，手动执行"]
    async fn probe_real_gateway_model_catalog_consistency() {
        let home = std::env::var("HOME").unwrap_or_default();
        let data_dir =
            std::path::PathBuf::from(format!("{home}/Library/Application Support/qwitch"));
        let key_hex = std::fs::read_to_string(data_dir.join("master.key")).expect("读 master.key");
        let key_bytes = hex::decode(key_hex.trim()).expect("master.key 必须是 hex");
        let mut key = [0u8; 32];
        key.copy_from_slice(&key_bytes);
        let db = Arc::new(
            crate::storage::QwitchDatabase::open(&data_dir.join("qwitch.db")).expect("开库"),
        );
        let rt = Arc::new(GatewayRuntime::new());
        rt.inner.lock().unwrap().port = 0;
        let port = rt
            .start_server(
                Arc::clone(&db),
                key,
                crate::plugins::global_tool_adapters().unwrap_or_default(),
            )
            .await
            .expect("启动网关");

        let client = reqwest::Client::new();
        async fn fetch(client: &reqwest::Client, port: u16, token: &str) -> (u16, Vec<String>) {
            let resp = client
                .get(format!("http://127.0.0.1:{port}/v1/models"))
                .bearer_auth(token)
                .send()
                .await
                .expect("请求 /v1/models");
            let status = resp.status();
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let ids: Vec<String> = body
                .get("data")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            (status.as_u16(), ids)
        }

        let (status, oc_ids) = fetch(&client, port, "qwitch-bind-opencode").await;
        eprintln!(
            "探针：/v1/models（opencode 绑定）status={status}，{} 个模型",
            oc_ids.len()
        );
        for id in &oc_ids {
            eprintln!("  · {id}");
        }

        // opencode 配置里写入的模型 key
        let cfg_path = std::path::PathBuf::from(&home).join(".config/opencode/opencode.jsonc");
        if let Ok(raw) = std::fs::read_to_string(&cfg_path) {
            if let Ok(doc) = crate::plugins::ingress::common::parse_jsonc_lenient(&raw) {
                let configured: Vec<String> = doc
                    .get("providers")
                    .and_then(|p| p.get("qwitch"))
                    .and_then(|q| q.get("models"))
                    .and_then(Value::as_object)
                    .map(|m| m.keys().cloned().collect())
                    .unwrap_or_default();
                eprintln!("探针：opencode 配置里写入 {} 个模型", configured.len());
                for id in &configured {
                    if !oc_ids.contains(id) {
                        eprintln!("  ✗ 配置里有、网关没暴露：{id}");
                    }
                }
                for id in &oc_ids {
                    if !configured.contains(id) {
                        eprintln!("  ✗ 网关暴露了、配置里没有：{id}");
                    }
                }
            }
        }

        // Codex 的模型目录文件
        let catalog = std::path::PathBuf::from(&home).join(".codex/qwitch_models.json");
        if let Ok(raw) = std::fs::read_to_string(&catalog) {
            if let Ok(doc) = serde_json::from_str::<Value>(&raw) {
                let slugs: Vec<String> = doc
                    .get("models")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|m| m.get("slug").and_then(Value::as_str))
                            .filter(|s| s.contains('/'))
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                eprintln!("探针：Codex 模型目录里 {} 个 Qwitch 模型", slugs.len());
                for id in &slugs {
                    if !oc_ids.contains(id) {
                        eprintln!("  ✗ 目录里有、网关没暴露：{id}");
                    }
                }
                for id in &oc_ids {
                    if !slugs.contains(id) {
                        eprintln!("  ✗ 网关暴露了、Codex 目录里没有：{id}");
                    }
                }
            }
        }
        rt.stop_server();
    }

    /// Anthropic 上游 → OpenAI Chat 客户端：**收尾帧必须带 usage**。
    ///
    /// 缺 usage 会让客户端（opencode / Codex）自己统计的上下文占用恒为 0，
    /// 于是永远不触发压缩，直到被上游以「上下文过长」直接拒掉。
    /// （另外两条 relay——→ Anthropic、→ Responses——都带 usage，唯独这条丢。）
    #[tokio::test]
    async fn anthropic_upstream_usage_reaches_openai_chat_client() {
        let mock = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_raw(
                        concat!(
                            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":11}}}\n\n",
                            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
                            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
                            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                        ),
                        "text/event-stream",
                    ),
            )
            .mount(&mock)
            .await;
        let (_db, rt, port, root, model_id) = spawn_gateway_with_custom_account(
            "minimax_code_cn",
            "MiniMax-M2.5",
            mock.uri(),
            "usage",
        )
        .await;
        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-opencode")
            .json(&json!({
                "model": model_id,
                "stream": true,
                "messages": [{"role": "user", "content": "hi"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        assert!(body.contains("\"usage\""), "收尾帧必须带 usage：{body}");
        assert!(body.contains("\"prompt_tokens\":11"), "{body}");
        assert!(body.contains("\"completion_tokens\":7"), "{body}");
        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 回归：号池的**故障转移**是它存在的核心价值，必须有测试守护。
    ///
    /// 场景：同工具两个账号，优先级靠前的那个被上游限流（HTTP 429），
    /// 网关应当给它置入冷却并切到下一个账号把请求做完，
    /// 而不是把 429 直接甩给用户（那样号池就等于没配）。
    #[tokio::test]
    async fn gateway_fails_over_to_next_account_after_upstream_429() {
        let root = std::env::temp_dir().join(format!("qwitch-fo-{}", Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&root.join("qwitch.db")).unwrap());
        let key = [11u8; 32];

        // 账号 A：上游直接 429（限流）
        let mock_a = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("content-type", "application/json")
                    .set_body_string(r#"{"error":{"message":"rate limited"}}"#),
            )
            .mount(&mock_a)
            .await;
        // 账号 B：上游正常返回内容
        let mock_b = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"b-ok\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: [DONE]\n\n"
                    )),
            )
            .mount(&mock_b)
            .await;

        let mk_acc = |label: &str, uid: &str, base: String| {
            let mut extra = HashMap::new();
            extra.insert("base_url".into(), base);
            extra.insert("allow_lan_http".into(), "true".into());
            db.upsert_account(
                &key,
                Some(label),
                &CredentialEnvelope {
                    tool_id: "lobsterai".into(),
                    uid: uid.into(),
                    display_name: Some(label.into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: format!("tok-{uid}"),
                        refresh_token: None,
                        expires_at: None,
                        extra,
                    },
                },
            )
            .unwrap()
        };
        let acc_a = mk_acc("A 号", "uid-a", mock_a.uri());
        let acc_b = mk_acc("B 号", "uid-b", mock_b.uri());

        db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "龙虾 Pool".into(),
                description: "".into(),
                scene_tag: "Coding".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: false,
                fallback_api_key_enabled: false,
                members: vec![
                    CreatePoolMemberInput {
                        account_id: acc_a.id,
                        supported_models: vec!["lobsterai/deepseek-v4.1-flash".into()],
                        tier: MemberTier::T1Primary,
                    },
                    CreatePoolMemberInput {
                        account_id: acc_b.id,
                        supported_models: vec!["lobsterai/deepseek-v4.1-flash".into()],
                        tier: MemberTier::T1Primary,
                    },
                ],
                enabled_model_ids: None,
            },
        )
        .unwrap();

        let rt = Arc::new(GatewayRuntime::new());
        rt.inner.lock().unwrap().port = 0;
        let port = rt
            .start_server(Arc::clone(&db), key, Arc::new(HashMap::new()))
            .await
            .expect("start gateway");

        let resp = reqwest::Client::new()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth("qwitch-bind-dsh")
            .json(&json!({
                "model": "lobsterai/deepseek-v4.1-flash",
                "stream": true,
                "messages": [{ "role": "user", "content": "hi" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let body = resp.text().await.unwrap();
        // 关键断言：用户拿到的是 B 号的内容，而不是 A 号的 429
        assert!(body.contains("b-ok"), "{body}");

        // 轨迹里必须留下「A 被限流 → 切到 B」的证据
        let traces = db.list_routing_traces(5).unwrap();
        let last = traces.first().expect("应有路由轨迹");
        let detail = last.attempts[0].detail.clone();
        assert!(detail.contains("429"), "{detail}");
        assert!(last.attempts.len() >= 2, "{:?}", last.attempts);
        assert_eq!(
            last.attempts[1].account_label, "B 号",
            "{:?}",
            last.attempts
        );
        assert_eq!(last.status, RoutingTraceStatus::FailoverSuccess, "{last:?}");

        rt.stop_server();
        let _ = std::fs::remove_dir_all(root);
    }

    /// 回归：正常内容帧不能被误判成错误帧。
    #[test]
    fn account_unusable_message_recognizes_real_upstream_ban_text() {
        // 真机原文（gateway_request_logs id=1918，lobsterai）
        let real = "账号暂时无法使用相关服务，预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复。请通过有道龙虾官方客户端或官网使用服务，勿通过第三方反向代理或插件转接、共享本账号的服务额度。再次出现异常使用可能导致永久停用。";
        assert!(is_account_unusable_message(real), "{real}");

        // 请求级 / 模型级错误**不是**账号级问题，不能据此冷却账号
        for msg in [
            "上下文过长，请压缩上下文后重试",
            "model_not_found: 模型不存在",
            "invalid_api_key",
            "勿通过第三方反向代理使用本服务", // 只是合规提示，不能单独判据
            "ERR_GATEWAY_STREAM_TRUNCATED|connection reset by peer",
        ] {
            assert!(
                !is_account_unusable_message(msg),
                "不该判成账号不可用: {msg}"
            );
        }
    }

    #[test]
    fn account_unusable_recovery_time_is_parsed_from_upstream_text() {
        let real = "账号暂时无法使用相关服务，预计于 2026-12-09 09:47:47 (UTC+08:00) 恢复。请通过有道龙虾官方客户端或官网使用服务。";
        let expected = chrono::NaiveDate::from_ymd_opt(2026, 12, 9)
            .expect("date")
            .and_hms_opt(9, 47, 47)
            .expect("time")
            .and_utc()
            .timestamp()
            - 8 * 3600;
        assert_eq!(
            account_unusable_recovery_ms(real),
            Some(expected * 1000),
            "应按文案里的 (UTC+08:00) 解析"
        );

        // 没有时间戳 → 交给调用方用兜底冷却
        assert_eq!(
            account_unusable_recovery_ms("账号暂时无法使用相关服务"),
            None
        );
        // 时间戳离「恢复」太远 → 不认（避免误抓别处的日期）
        assert_eq!(
            account_unusable_recovery_ms("2026-12-09 09:47:47 是别处的日期，与本条错误无关"),
            None
        );
    }

    #[test]
    fn account_unusable_recovery_time_handles_other_utc_offsets() {
        let expected = chrono::NaiveDate::from_ymd_opt(2026, 12, 9)
            .expect("date")
            .and_hms_opt(9, 47, 47)
            .expect("time")
            .and_utc()
            .timestamp()
            + 5 * 3600; // UTC-05:00 → 真实时刻比 UTC 晚 5 小时
        assert_eq!(
            account_unusable_recovery_ms(
                "账号已被封禁，预计于 2026-12-09 09:47:47 (UTC-05:00) 恢复"
            ),
            Some(expected * 1000)
        );
    }

    #[test]
    fn upstream_error_frame_detection_ignores_normal_chunks() {
        let ok = b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
        assert!(upstream_error_frame_message(ok).is_none());
        let usage = b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2}}\n\n";
        assert!(upstream_error_frame_message(usage).is_none());
        let done = b"data: [DONE]\n\n";
        assert!(upstream_error_frame_message(done).is_none());
        // 上游错误帧要能识别出来（Anthropic 形状）
        let err = b"event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"boom\"}}\n\n";
        assert_eq!(upstream_error_frame_message(err).as_deref(), Some("boom"));
        // OpenAI 形状的错误帧同样要能识别
        let err2 = b"data: {\"error\":{\"message\":\"rate limited\"}}\n\n";
        assert_eq!(
            upstream_error_frame_message(err2).as_deref(),
            Some("rate limited")
        );
    }

    /// 回归：404 必须指出「账号在池里但没开放模型」这个真实原因，
    /// 否则用户会去反复折腾账号，而问题其实在「勾选模型」这一步。
    #[test]
    fn unmatched_model_diagnosis_points_at_model_selection() {
        let member = PoolMember {
            id: "pm-1".into(),
            account_id: "acc-1".into(),
            tool_id: "workbuddy".into(),
            label: "WB".into(),
            uid_masked: String::new(),
            supported_models: vec![],
            tier: MemberTier::T1Primary,
            channel: crate::domain::UpstreamChannel::OpencodeBridge,
            enabled: true,
            priority: 1,
            quota_percent: 100,
            quota_text: String::new(),
            quota_sort_value: 0.0,
            cooldown_until_ms: None,
            is_active_on_client: None,
            account_status: None,
            code_arts_mode: None,
            last_latency_ms: None,
        };
        let pool = AccountPool {
            id: "pool-1".into(),
            slug: "opencode".into(),
            name: "OpenCode Pool".into(),
            description: String::new(),
            scene_tag: String::new(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: false,
            enabled: true,
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            members: vec![member],
            model_policies: vec![],
            created_at: String::new(),
        };
        let pools = vec![pool];
        let msg = diagnose_unmatched_model(&pools, "workbuddy/deepseek-v4.1-flash");
        assert!(msg.contains("workbuddy"), "{msg}");
        assert!(msg.contains("ERR_GATEWAY_MODEL_NOT_ENABLED"), "{msg}");

        // 该工具压根没有账号时，提示也要指向号池
        let msg2 = diagnose_unmatched_model(&pools, "qoder_cn/dfmodel");
        assert!(msg2.contains("ERR_GATEWAY_POOL_TOOL_NO_ACCOUNT"), "{msg2}");
    }

    #[test]
    fn display_prefixed_api_model_matches_display_name_forms() {
        // API 厂商对客户端暴露「厂商显示名/模型」，内部策略仍是 `api_custom_<hash>/<model>`
        assert!(matches_display_prefixed_model(
            "书生",
            "sage-s2.1-flash",
            "书生/sage-s2.1-flash",
            "coding-main",
        ));
        // 同名模型跨池冲突时，对外 ID 会带池 slug
        assert!(matches_display_prefixed_model(
            "书生",
            "sage-s2.1-flash",
            "coding-main/书生/sage-s2.1-flash",
            "coding-main",
        ));
        // 客户端仍持有旧哈希 ID 时不算显示名命中，由精确匹配兜底
        assert!(!matches_display_prefixed_model(
            "书生",
            "sage-s2.1-flash",
            "api_custom_b7bcbcfc/sage-s2.1-flash",
            "coding-main",
        ));
    }

    #[test]
    fn workbuddy_sanitizes_flagged_openers_headers_developer_and_kimi_tool_calls() {
        let mut body = json!({
            "model": "kimi-k3.1-pro-preview",
            "max_completion_tokens": 2048,
            "messages": [
                { "role": "system", "content": "x-anthropic-billing-header: cc=1\n" },
                {
                    "role": "developer",
                    "content": concat!(
                        "You are Claude Code, Anthropic\u{2019}s official CLI for Claude.\n",
                        "Main branch (you will usually use this for PRs)\n",
                        "You are an AI agent powered by DeepSeek Harness.\n",
                        "Codex CLI is an open source project led by OpenAI.\n",
                        "Web GUI whose URL the runtime context names.  When the user refers to UI.\n",
                        "You are an AI agent powered by CustomHarness."
                    )
                },
                {
                    "role": "assistant",
                    "content": "",
                    "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "ls", "arguments": "{}" } }]
                },
                {
                    "role": "user",
                    "content": [{ "type": "text", "text": "You are Claude Code, Anthropic's official CLI for Claude" }]
                }
            ]
        });

        sanitize_workbuddy_chat_body(&mut body);

        assert_eq!(body["max_tokens"], 2048);
        assert!(body.get("max_completion_tokens").is_none());

        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "system");
        let sys_txt = msgs[0]["content"].as_str().unwrap();
        assert!(!sys_txt.contains("x-anthropic-billing-header"));
        assert!(sys_txt.contains("You are Claude Code, Anthropic's CLI for Claude."));
        assert!(sys_txt.contains("Main branch (usually the base for PRs)"));
        assert!(sys_txt.contains("You are an AI agent, powered by DeepSeek Harness."));
        assert!(sys_txt.contains("The Codex CLI is an open source project led by OpenAI."));
        assert!(sys_txt.contains("Web GUI whose URL the runtime context names. The interface, when the user refers to UI."));
        assert!(sys_txt.contains("You are an AI agent, powered by CustomHarness."));
        // Ensure already-prefixed Codex opener stays idempotent
        assert_eq!(
            unflag_workbuddy_text("The Codex CLI is an open source project led by OpenAI."),
            "The Codex CLI is an open source project led by OpenAI."
        );

        assert_eq!(msgs[1]["content"], " ");
        assert_eq!(
            msgs[2]["content"][0]["text"],
            "You are Claude Code, Anthropic's CLI for Claude"
        );

        let mut no_sys = json!({
            "model": "hy4flash-free",
            "messages": [{ "role": "user", "content": "hi" }]
        });
        sanitize_workbuddy_chat_body(&mut no_sys);
        assert_eq!(no_sys["messages"][0]["role"], "system");
        assert_eq!(no_sys["messages"][0]["content"], WORKBUDDY_DEFAULT_SYSTEM);
    }

    #[test]
    fn workbuddy_move_system_to_user_wraps_instructions_and_is_idempotent() {
        let mut body = json!({
            "model": "hy4flash-free",
            "messages": [
                { "role": "system", "content": "Rule A" },
                { "role": "user", "content": "hello" },
                { "role": "system", "content": "late note" }
            ]
        });

        assert!(move_system_to_user_for_workbuddy(&mut body));
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(
            msgs[0],
            json!({ "role": "system", "content": WORKBUDDY_DEFAULT_SYSTEM })
        );
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(
            msgs[1]["content"],
            "<instructions>\nRule A\n</instructions>\n\nhello"
        );
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"], "late note");

        assert!(!move_system_to_user_for_workbuddy(&mut body));
    }

    #[tokio::test]
    async fn workbuddy_retries_once_with_system_as_user_on_11128() {
        let mock_wb = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2/chat/completions"))
            .respond_with(ResponseTemplate::new(400).set_body_string(
                r#"{"code":11128,"msg":"Illegal API invocation from an unapproved channel"}"#,
            ))
            .up_to_n_times(1)
            .mount(&mock_wb)
            .await;
        Mock::given(method("POST"))
            .and(path("/v2/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"recovered-11128\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    ),
            )
            .mount(&mock_wb)
            .await;

        let mut extra = HashMap::new();
        extra.insert("base_url".into(), mock_wb.uri());
        let cred = CredentialEnvelope {
            tool_id: "workbuddy".into(),
            uid: "wb-uid-retry".into(),
            display_name: Some("WB".into()),
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "wb-tok".into(),
                refresh_token: None,
                expires_at: None,
                extra,
            },
        };
        let member = PoolMember {
            id: "mem-1".into(),
            account_id: "acc-1".into(),
            tool_id: "workbuddy".into(),
            label: "WB".into(),
            uid_masked: "wb-***".into(),
            supported_models: vec!["workbuddy/hy4flash-free".into()],
            tier: MemberTier::T1Primary,
            channel: crate::domain::UpstreamChannel::RustNative,
            enabled: true,
            priority: 0,
            quota_percent: 100,
            quota_text: "100%".into(),
            quota_sort_value: 100.0,
            cooldown_until_ms: None,
            is_active_on_client: None,
            account_status: None,
            code_arts_mode: None,
            last_latency_ms: None,
        };
        let ir_req = IrRequest {
            incoming_protocol: WireProtocolKind::AnthropicMessages,
            model: "workbuddy/hy4flash-free".into(),
            stream: true,
            system_prompt: Some("Custom Agent Prompt".into()),
            messages: vec![crate::gateway::ir::IrMessage {
                role: crate::gateway::ir::IrRole::User,
                parts: vec![crate::gateway::ir::IrPart::Text("ping".into())],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: Some(128),
            temperature: None,
            thinking: None,
            session: None,
        };

        let (code, body_txt) =
            call_upstream_member(&member, &cred, &ir_req, "workbuddy/hy4flash-free", None)
                .await
                .unwrap();
        assert_eq!(code, 200);
        assert!(body_txt.contains("recovered-11128"));

        let received = mock_wb.received_requests().await.unwrap();
        assert_eq!(received.len(), 2);
        let req1: Value = serde_json::from_slice(&received[0].body).unwrap();
        let req2: Value = serde_json::from_slice(&received[1].body).unwrap();
        assert_eq!(req1["messages"][0]["content"], "Custom Agent Prompt");
        assert_eq!(req2["messages"][0]["content"], WORKBUDDY_DEFAULT_SYSTEM);
        assert_eq!(req2["messages"][1]["role"], "user");
        assert_eq!(
            req2["messages"][1]["content"],
            "<instructions>\nCustom Agent Prompt\n</instructions>\n\nping"
        );
    }

    #[test]
    fn utf8_sse_decoder_preserves_split_multibyte_chars_and_crlf() {
        let sample = "data: {\"text\":\"你好世界🚀\"}\r\n\r\ndata: [DONE]\r\n\r\n";
        let raw = sample.as_bytes();

        // 1-byte chunks split every 3-byte CJK char, 4-byte emoji, and \r\n pair.
        let mut decoder1 = Utf8SseDecoder::default();
        let mut out1 = String::new();
        for b in raw.chunks(1) {
            decoder1.push_chunk(b, &mut out1);
        }
        decoder1.finish(&mut out1);
        assert!(!out1.contains('\u{FFFD}'));
        assert_eq!(out1, sample.replace("\r\n", "\n"));

        // 2-byte chunks also split across UTF-8 & CRLF boundaries.
        let mut decoder2 = Utf8SseDecoder::default();
        let mut out2 = String::new();
        for b in raw.chunks(2) {
            decoder2.push_chunk(b, &mut out2);
        }
        decoder2.finish(&mut out2);
        assert!(!out2.contains('\u{FFFD}'));
        assert_eq!(out2, sample.replace("\r\n", "\n"));
    }

    /// 回归：200 + 鉴权错误体必须先还原成 401，才能进入单飞刷新。
    /// 旧实现把归一化放在刷新判定之后，导致这类响应落到通用 502。
    #[test]
    fn success_body_with_auth_error_normalizes_to_401_before_refresh_gate() {
        // 厂商码形态（裸 error_code/error_msg 无 error 字段的由更前面的 needle 判定覆盖，
        // 这里统一在带 error 字段的错误体上验证）
        let mut res: Result<(u16, String), String> = Ok((
            200,
            r#"{"error":{"code":"APIG.0602","message":"security token has expired"}}"#.to_string(),
        ));
        normalize_success_body_error(&mut res);
        assert_eq!(res.as_ref().unwrap().0, 401);

        // 显式鉴权类型（无厂商码）：此前会被归成 502，刷新判定永远命不中
        let mut res: Result<(u16, String), String> = Ok((
            200,
            r#"{"error":{"type":"auth_expired","message":"凭据已过期"}}"#.to_string(),
        ));
        normalize_success_body_error(&mut res);
        assert_eq!(res.as_ref().unwrap().0, 401, "auth_expired 必须映射到 401");

        // 限流仍走 429
        let mut res: Result<(u16, String), String> = Ok((
            200,
            r#"{"error":{"type":"rate_limit_exceeded"}}"#.to_string(),
        ));
        normalize_success_body_error(&mut res);
        assert_eq!(res.as_ref().unwrap().0, 429);

        // 普通错误体仍是 502，不会被当成鉴权问题
        let mut res: Result<(u16, String), String> = Ok((
            200,
            r#"{"error":{"type":"invalid_request_error"}}"#.to_string(),
        ));
        normalize_success_body_error(&mut res);
        assert_eq!(res.as_ref().unwrap().0, 502);

        // 正常 2xx 不动
        let mut res: Result<(u16, String), String> = Ok((
            200,
            r#"{"choices":[{"message":{"content":"hi"}}]}"#.to_string(),
        ));
        normalize_success_body_error(&mut res);
        assert_eq!(res.as_ref().unwrap().0, 200);
    }

    /// 豆包审核拦截要先同号重试一次，所以判定必须精确：只认 502 + 固定话术前缀。
    #[test]
    fn is_doubao_moderation_block_matches_only_the_notice() {
        let body = format!(
            "{{\"error\":{{\"message\":\"{}\"}}}}",
            crate::gateway::doubao::DOUBAO_MODERATION_ERROR
        );
        assert!(is_doubao_moderation_block(502, &body));
        assert!(
            !is_doubao_moderation_block(400, &body),
            "只有 502 才走同号重试"
        );
        assert!(!is_doubao_moderation_block(
            502,
            "{\"error\":{\"message\":\"upstream exploded\"}}"
        ));
    }

    #[test]
    fn is_auth_expired_response_recognizes_codearts_apig_0602() {
        assert!(is_auth_expired_response(
            400,
            r#"{"error_msg":"Bad request: the security token has expired","error_code":"APIG.0602","request_id":"abc"}"#,
        ));
    }

    #[test]
    fn is_concurrency_limit_response_recognizes_codearts_tm_00001041() {
        assert!(is_concurrency_limit_response(
            400,
            r#"{"error_code":"TM.00001041","error_msg":"并发会话数已达上限(3个)，请关闭部分会话后重试。"}"#,
        ));
    }

    #[test]
    fn url_validation_blocks_authority_confusion_and_invalid_defaults() {
        for bad in [
            "http://attacker.com?@127.0.0.1",
            "http://attacker.com#@127.0.0.1",
            "http://attacker.com?@192.168.1.1",
            "http://attacker.com#@localhost",
            "ftp://127.0.0.1/file",
        ] {
            assert!(!is_loopback_http_url(bad), "loopback must reject {bad}");
            assert!(!is_lan_http_url(bad), "lan must reject {bad}");
            assert!(
                validate_custom_base_url_with_lan(
                    "test",
                    Some(bad.to_string()),
                    "https://api.deepseek.com".to_string(),
                    true,
                )
                .is_err(),
                "validate must reject {bad}"
            );
        }

        // default_base must also be validated when custom_base is None
        assert!(validate_custom_base_url_with_lan(
            "test",
            None,
            "http://attacker.com".to_string(),
            true,
        )
        .is_err());

        // Valid loopback, LAN (when enabled), and HTTPS URLs pass
        assert!(is_loopback_http_url("http://127.0.0.1:11434"));
        assert!(is_loopback_http_url("http://[::1]:11434"));
        assert!(is_lan_http_url("http://192.168.1.10:8080"));
        assert!(validate_custom_base_url_with_lan(
            "ollama",
            Some("http://127.0.0.1:11434".to_string()),
            "https://api.openai.com".to_string(),
            false,
        )
        .is_ok());
        assert!(validate_custom_base_url_with_lan(
            "lan",
            Some("http://192.168.1.10:8080".to_string()),
            "https://api.openai.com".to_string(),
            true,
        )
        .is_ok());
        assert!(validate_custom_base_url_with_lan(
            "deepseek",
            None,
            "https://api.deepseek.com".to_string(),
            false,
        )
        .is_ok());
    }

    #[test]
    fn classifies_transient_transport_errors() {
        // 真机日志里 lobsterai 的原话：这类抖动重试一次往往就过
        assert!(is_transient_transport_error(
            "上游请求失败: error sending request for url (https://lobsterai-server.youdao.com/api/proxy/v1/chat/completions)"
        ));
        assert!(is_transient_transport_error("connection reset by peer"));
        assert!(is_transient_transport_error("operation timed out"));
        assert!(!is_transient_transport_error(
            "上游 HTTP 400: invalid model"
        ));
        assert!(!is_transient_transport_error("凭据失效"));
    }

    #[test]
    fn stream_interrupt_frame_never_appends_done_for_openai() {
        // 中断是失败语义：不能再补正常收尾的 [DONE]，否则客户端会把截断当完整回合。
        let openai = stream_interrupt_frame(WireProtocolKind::OpenaiChat, "m", "上游断开");
        assert!(openai.contains("stream_interrupted"), "{openai}");
        assert!(!openai.contains("[DONE]"), "{openai}");

        let anthropic =
            stream_interrupt_frame(WireProtocolKind::AnthropicMessages, "m", "上游断开");
        assert!(anthropic.starts_with("event: error"), "{anthropic}");
        assert!(anthropic.contains("\"type\":\"error\""), "{anthropic}");
    }

    #[test]
    fn detects_error_frames_inside_buffered_sse() {
        let raw = "data: {\"id\":\"x\",\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"error\":{\"message\":\"上游超时\",\"type\":\"stream_interrupted\"}}\n\ndata: [DONE]\n\n";
        let (code, msg) = first_sse_error_frame(raw).expect("应识别错误帧");
        assert_eq!(code, 502);
        assert!(msg.contains("上游超时"));

        let cooldown =
            "data: {\"error\":{\"message\":\"都在冷却\",\"type\":\"rate_limit_cooldown\"}}\n\n";
        assert_eq!(first_sse_error_frame(cooldown).unwrap().0, 429);

        // 正常流不应误报
        let ok = "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\ndata: [DONE]\n\n";
        assert!(first_sse_error_frame(ok).is_none());
    }

    /// 回归：2xx 的响应体里写着错误时，必须还原成可路由的错误状态码，
    /// 否则缓冲路径会把它解析成「成功的空回复」，既不冷却也不切号。
    #[test]
    fn success_body_with_error_payload_is_remapped_to_error_status() {
        // 普通 JSON 错误体
        assert_eq!(
            error_code_in_success_body(
                r#"{"error":{"message":"上游内部错误","type":"server_error"}}"#
            ),
            Some(502)
        );
        // Anthropic 形态
        assert_eq!(
            error_code_in_success_body(r#"{"type":"error","error":{"message":"overloaded"}}"#),
            Some(502)
        );
        // 错误体里带鉴权失效特征 → 401，才能触发标过期与刷新
        assert_eq!(
            error_code_in_success_body(
                r#"{"error":{"message":"APIG.0301 verify ak sk signature fail"}}"#
            ),
            Some(401)
        );
        // 错误体里带限流特征 → 429，才能触发冷却与故障转移
        assert_eq!(
            error_code_in_success_body(r#"{"error":{"message":"并发会话数已达上限"}}"#),
            Some(429)
        );
        // SSE 形态的错误帧
        assert_eq!(
            error_code_in_success_body(
                "data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\ndata: {\"error\":{\"message\":\"上游超时\"}}\n\n"
            ),
            Some(502)
        );
        // 正常响应体不得误报
        assert_eq!(
            error_code_in_success_body(
                r#"{"id":"x","choices":[{"message":{"content":"你好"},"finish_reason":"stop"}]}"#
            ),
            None
        );
        // `"error": null` / 空对象在兼容实现里是正常字段
        assert_eq!(
            error_code_in_success_body(r#"{"id":"x","error":null,"choices":[]}"#),
            None
        );
        assert_eq!(
            error_code_in_success_body(r#"{"id":"x","error":{},"choices":[]}"#),
            None
        );
        // 非 JSON（纯文本 / 空体）不猜
        assert_eq!(error_code_in_success_body(""), None);
        assert_eq!(error_code_in_success_body("ok"), None);
    }

    /// Phase 0 回归基线：SSE 转写结果的语义快照（去掉随机 id / created 后比对）。
    pub(crate) fn phase0_normalize_sse(raw: &str) -> String {
        let mut chunks = Vec::new();
        for line in raw.lines() {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                chunks.push(serde_json::Value::String("[DONE]".into()));
                continue;
            }
            let Ok(mut value) = serde_json::from_str::<serde_json::Value>(data) else {
                continue;
            };
            if let Some(obj) = value.as_object_mut() {
                if obj.contains_key("id") {
                    obj.insert("id".into(), serde_json::json!("chatcmpl-FIXED"));
                }
                if obj.contains_key("created") {
                    obj.insert("created".into(), serde_json::json!(0));
                }
            }
            chunks.push(value);
        }
        serde_json::to_string_pretty(&chunks).expect("序列化 SSE 语义快照")
    }

    pub(crate) fn phase0_assert_sse_golden(name: &str, actual: &str) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/sse")
            .join(name);
        if std::env::var_os("PHASE0_UPDATE_GOLDEN").is_some() {
            std::fs::create_dir_all(path.parent().expect("fixture dir"))
                .expect("create fixture dir");
            std::fs::write(&path, actual).expect("write sse fixture");
            return;
        }
        let expected = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取 SSE 基线 {} 失败: {e}", path.display()));
        assert_eq!(actual, expected, "SSE 基线漂移: {}", path.display());
    }

    /// T4.1：读取固定上游 SSE 样本，保证录制与回放使用同一份输入。
    pub(crate) fn phase0_upstream_sse(name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/sse/upstream")
            .join(name);
        std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("读取上游 SSE 样本 {} 失败: {e}", path.display()))
    }

    #[test]
    fn phase0_trae_sse_transcript_matches_golden() {
        let raw = phase0_upstream_sse("trae_cn.txt");
        let sse = trae_sse_to_openai(&raw, "trae-model", "trae-model", &[]);
        phase0_assert_sse_golden("trae_cn.json", &phase0_normalize_sse(&sse));
    }

    #[test]
    fn phase0_qoder_sse_transcript_matches_golden() {
        let raw = phase0_upstream_sse("qoder_cn.txt");
        let sse = qoder_sse_to_openai(&raw, "qoder-model", &[]);
        phase0_assert_sse_golden("qoder_cn.json", &phase0_normalize_sse(&sse));
    }

    /// OpenAI 兼容上游（码道 / WorkBuddy / 有道龙虾）走同一条 SSE 解析 →
    /// 下游 `chat.completion.chunk` 渲染链路，只是样本不同。
    fn phase0_openai_compatible_sse_transcript(vendor: &str, model: &str) {
        let raw = phase0_upstream_sse(&format!("{vendor}.txt"));
        let ir_resp = parse_upstream_response_body(&raw, model, &[]);
        let sse = to_openai_chat_sse(&ir_resp);
        phase0_assert_sse_golden(&format!("{vendor}.json"), &phase0_normalize_sse(&sse));
    }

    #[test]
    fn phase0_codearts_sse_transcript_matches_golden() {
        phase0_openai_compatible_sse_transcript("codearts", "codearts/codearts-x");
    }

    #[test]
    fn phase0_workbuddy_sse_transcript_matches_golden() {
        phase0_openai_compatible_sse_transcript("workbuddy", "workbuddy/workbuddy-x");
    }

    #[test]
    fn phase0_lobsterai_sse_transcript_matches_golden() {
        phase0_openai_compatible_sse_transcript("lobsterai", "lobsterai/lobsterai-x");
    }

    /// MiniMax 上游是 Anthropic Messages SSE，经跨协议解析后渲染成 OpenAI SSE。
    #[test]
    fn phase0_minimax_sse_transcript_matches_golden() {
        let raw = phase0_upstream_sse("minimax_code_cn.txt");
        let ir_resp = parse_upstream_response_body(&raw, "minimax_code_cn/MiniMax-M2.5", &[]);
        let sse = to_openai_chat_sse(&ir_resp);
        phase0_assert_sse_golden("minimax_code_cn.json", &phase0_normalize_sse(&sse));
    }

    /// T4.1 门禁：有上游 SSE 样本的 7 个内置 Egress 都必须同时具备上游样本与 golden。
    ///
    /// 注意 `providers::ALL` 共 10 个厂商，其中 codex_sub / github_copilot / claude_sub
    /// 暂无上游 SSE 样本（订阅型直连，无独立上游 SSE 可录），不在本清单内——新增
    /// 厂商若录了样本应同时加入这里与 providers::ALL。
    #[test]
    fn phase4_goldens_cover_all_sampled_builtin_egress_vendors() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sse");
        let sampled: std::collections::HashSet<String> = [
            "trae_cn",
            "workbuddy",
            "qoder_cn",
            "minimax_code_cn",
            "lobsterai",
            "doubaowork",
            "codearts",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        // 门禁本义：凡 fixtures 里录了上游样本的厂商都必须有 golden，防漏配。
        let upstream_dir = dir.join("upstream");
        let mut recorded = std::collections::HashSet::new();
        for entry in std::fs::read_dir(&upstream_dir).expect("read upstream fixtures") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("txt") {
                if let Some(stem) = path.file_stem().and_then(|e| e.to_str()) {
                    recorded.insert(stem.to_string());
                }
            }
        }
        assert_eq!(
            recorded, sampled,
            "fixtures 上游样本清单与本测试的厂商清单不一致，请同步更新"
        );
        for vendor in sampled {
            let upstream = dir.join("upstream").join(format!("{vendor}.txt"));
            assert!(
                upstream.is_file(),
                "缺少上游 SSE 样本: {}",
                upstream.display()
            );
            let golden = dir.join(format!("{vendor}.json"));
            assert!(golden.is_file(), "缺少 SSE golden: {}", golden.display());
        }
    }

    /// Phase 0 回归基线：上游错误分类矩阵（成功 / 业务 400 / 401 / 403 / 429 / 5xx / 传输错误）。
    #[test]
    fn phase0_upstream_error_matrix_is_stable() {
        let cases: &[(u16, &str, bool, bool, bool)] = &[
            (200, r#"{"choices":[]}"#, false, false, false),
            (
                400,
                r#"{"error":{"code":"invalid_model"}}"#,
                false,
                false,
                false,
            ),
            (401, "", true, false, false),
            (403, "forbidden", false, false, false),
            (429, "", false, true, false),
            (500, "internal error", false, false, false),
            (0, "error sending request for url", false, false, true),
        ];
        for &(code, body, auth_expired, limit, transient) in cases {
            assert_eq!(
                is_auth_expired_response(code, body),
                auth_expired,
                "auth matrix drift code={code} body={body:?}"
            );
            assert_eq!(
                is_concurrency_limit_response(code, body),
                limit,
                "limit matrix drift code={code} body={body:?}"
            );
            assert_eq!(
                is_transient_transport_error(body),
                transient,
                "transient matrix drift code={code} body={body:?}"
            );
        }
    }

    /// T3.1：插件回传的 authPatch 必须在账号单飞锁内合并并加密落盘。
    #[tokio::test]
    async fn egress_auth_patch_updates_encrypted_credential() {
        let root = std::env::temp_dir().join(format!("qwitch_auth_patch_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = QwitchDatabase::open(&root.join("qwitch.db")).unwrap();
        let key = [9u8; 32];
        let acc = db
            .upsert_account(
                &key,
                Some("auth-patch"),
                &CredentialEnvelope {
                    tool_id: "custom_api_key".into(),
                    uid: "sk-orig".into(),
                    display_name: None,
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "sk-orig".into(),
                        refresh_token: Some("r1".into()),
                        expires_at: Some(1_000),
                        extra: HashMap::new(),
                    },
                },
            )
            .unwrap();
        let runtime = GatewayRuntime::new();
        let patch = json!({
            "accessToken": "sk-new",
            "refreshToken": "r2",
            "expiresAt": 1_900_000_000i64,
        });

        let changed =
            persist_egress_auth_patch(&runtime, &db, &key, &acc.id, "custom_api_key", &patch)
                .await
                .expect("persist auth patch");
        assert!(changed);

        let (_, env) = db.get_account_credential(&key, &acc.id).unwrap();
        match env.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                ..
            } => {
                assert_eq!(access_token, "sk-new");
                assert_eq!(refresh_token.as_deref(), Some("r2"));
                assert_eq!(expires_at, Some(1_900_000_000_000));
            }
            other => panic!("unexpected payload: {other:?}"),
        }

        // 相同补丁再次写入应为 no-op，避免无意义地重写密文。
        assert!(
            !persist_egress_auth_patch(&runtime, &db, &key, &acc.id, "custom_api_key", &patch,)
                .await
                .unwrap()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn format_reqwest_error_chain_expands_decode_source_and_strips_url() {
        use tokio::io::AsyncWriteExt;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let _ = sock
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n")
                .await;
            let _ = sock.flush().await;
            let _ = sock.shutdown().await;
            drop(sock);
        });

        let mut resp = reqwest::Client::new()
            .get(format!("http://{addr}/v1/chat?api_key=sk-secret-value-123"))
            .send()
            .await
            .unwrap();
        let first = resp.chunk().await.unwrap();
        assert_eq!(first.as_deref(), Some(&b"hello"[..]));
        let err = resp
            .chunk()
            .await
            .expect_err("truncated chunked stream must error");
        let plain = err.to_string();
        let chain = format_reqwest_error_chain(err);

        assert!(
            chain.contains("error decoding response body"),
            "expected outer decode message, got: {chain}"
        );
        assert!(
            chain.contains(": "),
            "expected expanded source chain beyond outer message, got: {chain}"
        );
        assert!(
            !chain.contains("sk-secret-value-123"),
            "must not leak URL query secret, got: {chain} (raw: {plain})"
        );

        let _ = server.await;
    }

    #[test]
    fn sse_keepalive_frame_matches_target_protocol() {
        assert_eq!(
            sse_keepalive_frame(WireProtocolKind::AnthropicMessages),
            b"event: ping\ndata: {\"type\":\"ping\"}\n\n"
        );
        assert_eq!(
            sse_keepalive_frame(WireProtocolKind::OpenaiChat),
            b": keep-alive\n\n"
        );
        assert_eq!(
            sse_keepalive_frame(WireProtocolKind::OpenaiResponses),
            b": keep-alive\n\n"
        );
    }

    #[test]
    fn update_sse_frame_boundary_tracks_split_delimiters() {
        let mut tail = Vec::with_capacity(4);
        assert!(!update_sse_frame_boundary(&mut tail, b"data: {\"a\":"));
        assert!(!update_sse_frame_boundary(&mut tail, b"1}\n"));
        assert!(update_sse_frame_boundary(&mut tail, b"\n"));
        assert!(!update_sse_frame_boundary(
            &mut tail,
            b"data: {\"b\":2}\r\n"
        ));
        assert!(update_sse_frame_boundary(&mut tail, b"\r\n"));
        assert!(!update_sse_frame_boundary(&mut tail, b"data: next"));
    }

    #[test]
    fn frame_has_token_delta_detects_content_across_protocols() {
        assert!(!frame_has_token_delta(
            b"data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
            WireProtocolKind::OpenaiChat
        ));
        assert!(!frame_has_token_delta(
            b"data: [DONE]\n\n",
            WireProtocolKind::OpenaiChat
        ));
        assert!(!frame_has_token_delta(
            b"data: {\"choices\":[],\"usage\":{\"completion_tokens\":10}}\n\n",
            WireProtocolKind::OpenaiChat
        ));
        assert!(frame_has_token_delta(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            WireProtocolKind::OpenaiChat
        ));
        assert!(frame_has_token_delta(
            b"data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think\"}}]}\n\n",
            WireProtocolKind::OpenaiChat
        ));
        assert!(frame_has_token_delta(
            b"data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"name\":\"read\"}}]}}]}\n\n",
            WireProtocolKind::OpenaiChat
        ));

        assert!(!frame_has_token_delta(
            b"event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\"}}\n\n",
            WireProtocolKind::AnthropicMessages
        ));
        assert!(!frame_has_token_delta(
            b"event: ping\ndata: {\"type\":\"ping\"}\n\n",
            WireProtocolKind::AnthropicMessages
        ));
        assert!(!frame_has_token_delta(
            b"event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            WireProtocolKind::AnthropicMessages
        ));
        assert!(frame_has_token_delta(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            WireProtocolKind::AnthropicMessages
        ));
        assert!(frame_has_token_delta(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"...\"}}\n\n",
            WireProtocolKind::AnthropicMessages
        ));
        assert!(frame_has_token_delta(
            b"event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"a\\\":1}\"}}\n\n",
            WireProtocolKind::AnthropicMessages
        ));

        assert!(!frame_has_token_delta(
            b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{}}\n\n",
            WireProtocolKind::OpenaiResponses
        ));
        assert!(frame_has_token_delta(
            b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n",
            WireProtocolKind::OpenaiResponses
        ));
    }
}
