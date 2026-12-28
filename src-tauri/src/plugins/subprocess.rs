use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;

use crate::adapter::external::{
    adapter_content_hash, is_valid_entry_args, is_valid_entry_command, resolve_exec_command,
    ALLOWED_PLUGIN_ENV_VARS,
};
use crate::adapter::{
    restore_files, AdapterCapabilities, AdapterError, AdapterManifest, ClaimResult, SessionBackup,
    ToolAdapter,
};
use crate::domain::{
    resolve_vendor_wire_model_id, split_scoped_model_id, CredentialEnvelope, PoolMember,
    QuotaSnapshot, UnifiedErrorCode, UpstreamModelOption, WireProtocolKind,
};
use crate::gateway::ir::{
    to_upstream_anthropic_body, to_upstream_openai_chat_body, to_upstream_openai_responses_body,
    IrRequest,
};
use crate::platform::PlatformHost;
use crate::plugins::egress::EgressTransport;
use crate::plugins::manifest::{
    select_egress_protocol, PluginEntry, PluginEntryMode, PluginManifest,
};

const MAX_SUBPROCESS_STREAM_BODY: usize = 64 * 1024 * 1024;
const MAX_SUBPROCESS_LINE_BYTES: usize = 8 * 1024 * 1024;
/// 增量流式的管道缓冲深度：够吸收插件突发输出，又不至于把整段响应堆在内存里
const MAX_SUBPROCESS_CHUNKS: usize = 32;
/// Daemon 模式单请求通道容量：兼顾小分片 SSE 突发与背压上限（另按 64MB 字节上限约束）
const MAX_DAEMON_PENDING_FRAMES: usize = 256;
/// Daemon 并发信号量等待上限，避免槽位长期打满时无限挂起
const DAEMON_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(30);

/// manifest `timeout_ms` 的 clamp 区间语义（见 docs/PLUGIN_ARCHITECTURE_DESIGN.md）：
/// - RPC 型调用（账号 RPC / discover_models）：clamp 到 1s–60s。manifest 声明的
///   timeout_ms 是「预期单次调用时长」，RPC 不允许挂太久。
/// - 流式/长调用（stream head / 长轮询）：clamp 到 180s–300s。head 阶段要等插件
///   转发上游首包，声明值过小会被抬到 180s 下限。
///
/// 注意这是「静默截断」：声明 120s 的 RPC 实际 60s 到期。插件作者应按路径类型声明。
const RPC_TIMEOUT_CLAMP: (u64, u64) = (1000, 60_000);
const STREAM_TIMEOUT_CLAMP: (u64, u64) = (180_000, 300_000);

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Result<Option<String>, String> {
    let mut buf = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .await
            .map_err(|e| format!("ERR_PLUGIN_OUTPUT_READ_FAILED|{e}"))?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if buf.len() + pos > max_bytes {
                return Err(format!("ERR_PLUGIN_LINE_TOO_LONG|{}", max_bytes));
            }
            buf.extend_from_slice(&available[..pos]);
            reader.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        if buf.len() + available.len() > max_bytes {
            return Err(format!("ERR_PLUGIN_LINE_TOO_LONG|{}", max_bytes));
        }
        let len = available.len();
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

#[derive(Debug, Clone)]
pub struct SubprocessStreamOutput {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    pub auth_patch: Option<Value>,
}

/// 插件返回的 JSON-RPC 错误。保留插件声明的错误码，供 `ToolAdapter` 映射到
/// [`UnifiedErrorCode`]；缺省或未知错误码一律降级为 `internal`。
#[derive(Debug, Clone)]
struct PluginRpcError {
    code: Option<String>,
    message: String,
}

impl PluginRpcError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }

    /// 插件未实现该方法（`unsupported_capability` 或 JSON-RPC `method not found`）。
    fn is_unsupported(&self) -> bool {
        matches!(
            self.code.as_deref(),
            Some("unsupported_capability" | "method_not_found" | "-32601")
        )
    }

    fn into_adapter_error(self) -> AdapterError {
        AdapterError::Unified {
            code: map_plugin_error_code(self.code.as_deref()),
            message: self.message,
        }
    }
}

fn map_plugin_error_code(code: Option<&str>) -> UnifiedErrorCode {
    match code.unwrap_or_default() {
        "auth_expired" => UnifiedErrorCode::AuthExpired,
        "risk_triggered" => UnifiedErrorCode::RiskTriggered,
        "rate_limited" => UnifiedErrorCode::RateLimited,
        "device_daily_limit_reached" => UnifiedErrorCode::DeviceDailyLimitReached,
        "network_error" => UnifiedErrorCode::NetworkError,
        "client_running" => UnifiedErrorCode::ClientRunning,
        "client_not_found" => UnifiedErrorCode::ClientNotFound,
        "unsupported_capability" => UnifiedErrorCode::UnsupportedCapability,
        "invalid_input" | "invalid_credential" => UnifiedErrorCode::InvalidCredential,
        _ => UnifiedErrorCode::InternalError,
    }
}

/// 解析单帧 JSON-RPC 响应：优先返回 `result`，`error` 则带上插件错误码。
fn parse_rpc_frame(frame: Value) -> Result<Value, PluginRpcError> {
    if let Some(err) = frame.get("error") {
        let code = err.get("code").map(|c| {
            c.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| c.to_string())
        });
        let message = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("ERR_PLUGIN_RETURNED_ERROR")
            .to_string();
        return Err(PluginRpcError { code, message });
    }
    Ok(frame.get("result").cloned().unwrap_or(Value::Null))
}

fn ensure_ok_result(value: &Value, method: &str) -> Result<(), AdapterError> {
    let ok = match value {
        Value::Null => true,
        Value::Bool(ok) => *ok,
        Value::Object(map) => map.get("ok").and_then(Value::as_bool).unwrap_or(true),
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_PLUGIN_METHOD_FAILED|{method}"),
        })
    }
}

fn credential_from_value(
    value: Value,
    expected_tool_id: &str,
) -> Result<CredentialEnvelope, AdapterError> {
    let cred: CredentialEnvelope =
        serde_json::from_value(value).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_PLUGIN_CREDENTIAL_PARSE_FAILED|{e}"),
        })?;
    if cred.tool_id != expected_tool_id {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: format!(
                "ERR_PLUGIN_CREDENTIAL_TOOL_ID_MISMATCH|{} / {}",
                cred.tool_id, expected_tool_id
            ),
        });
    }
    Ok(cred)
}

// ---------------------------------------------------------------------------
// Daemon 进程池
// ---------------------------------------------------------------------------

const DAEMON_MAX_CONCURRENCY: usize = 4;
const DAEMON_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(test)]
static DAEMON_IDLE_OVERRIDE: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();

fn daemon_idle_timeout() -> Duration {
    #[cfg(test)]
    if let Some(value) = DAEMON_IDLE_OVERRIDE.get() {
        return *value;
    }
    DAEMON_IDLE_TIMEOUT
}

#[cfg(test)]
pub(crate) fn set_daemon_idle_timeout_for_test(timeout: Duration) {
    let _ = DAEMON_IDLE_OVERRIDE.set(timeout);
}

fn jsonrpc_error_message(frame: &Value, fallback: &str) -> Option<String> {
    let err = frame.get("error")?;
    Some(
        err.get("message")
            .and_then(Value::as_str)
            .or_else(|| err.as_str())
            .unwrap_or(fallback)
            .to_string(),
    )
}

fn forward_safe_response_headers(
    mut builder: http::response::Builder,
    headers: &HashMap<String, String>,
) -> http::response::Builder {
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        let allow =
            lower == "retry-after" || lower == "x-request-id" || lower.starts_with("x-ratelimit-");
        if !allow {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            http::header::HeaderName::from_bytes(lower.as_bytes()),
            http::HeaderValue::from_str(v),
        ) {
            builder = builder.header(name, val);
        }
    }
    builder
}

struct PendingDaemonCall {
    tx: mpsc::Sender<(Value, usize)>,
    overflowed: Arc<AtomicBool>,
    queued_bytes: Arc<AtomicUsize>,
}

struct DaemonProcess {
    stdin_tx: mpsc::UnboundedSender<String>,
    pending: Arc<std::sync::Mutex<HashMap<String, PendingDaemonCall>>>,
    in_flight: Arc<AtomicUsize>,
    last_used: Arc<std::sync::Mutex<Instant>>,
    dead: Arc<AtomicBool>,
    child: Arc<AsyncMutex<tokio::process::Child>>,
}

impl DaemonProcess {
    fn is_alive(&self) -> bool {
        !self.dead.load(Ordering::SeqCst)
    }

    fn touch(&self) {
        if let Ok(mut last) = self.last_used.lock() {
            *last = Instant::now();
        }
    }

    fn send_abort(&self, request_id: &str) {
        let frame = json!({
            "jsonrpc": "2.0",
            "method": "abort",
            "params": { "id": request_id }
        });
        let _ = self.stdin_tx.send(frame.to_string());
    }

    async fn kill(&self) {
        self.dead.store(true, Ordering::SeqCst);
        let mut child = self.child.lock().await;
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
}

struct DaemonPool {
    key: String,
    slot: AsyncMutex<Option<Arc<DaemonProcess>>>,
    permits: Arc<Semaphore>,
    idle_timeout: Duration,
}

fn daemon_pools() -> &'static std::sync::Mutex<HashMap<String, Arc<DaemonPool>>> {
    static POOLS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Arc<DaemonPool>>>> =
        std::sync::OnceLock::new();
    POOLS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn daemon_pool_for(host: &SubprocessPluginHost) -> Arc<DaemonPool> {
    let key = format!("{}:{}", host.manifest.id, host.pinned_hash);
    let pools = daemon_pools();
    let mut guard = pools.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pool) = guard.get(&key) {
        return Arc::clone(pool);
    }
    let pool = Arc::new(DaemonPool {
        key: key.clone(),
        slot: AsyncMutex::new(None),
        permits: Arc::new(Semaphore::new(DAEMON_MAX_CONCURRENCY)),
        idle_timeout: daemon_idle_timeout(),
    });
    DaemonPool::start_reaper(&pool);
    guard.insert(key, Arc::clone(&pool));
    pool
}

/// 主动关闭指定插件（`None` 表示全部）的 daemon 进程池。
///
/// 停用/卸载/覆盖安装与应用退出时调用。移除池会丢弃进程句柄，
/// `kill_on_drop` 随即终止子进程；在途请求持有的句柄会在请求结束后释放。
pub fn shutdown_daemon_pools(plugin_id: Option<&str>) {
    let removed: Vec<Arc<DaemonPool>> = {
        let mut guard = daemon_pools().lock().unwrap_or_else(|e| e.into_inner());
        let keys: Vec<String> = guard
            .keys()
            .filter(|key| {
                plugin_id.is_none_or(|id| key.split_once(':').is_some_and(|(pid, _)| pid == id))
            })
            .cloned()
            .collect();
        keys.into_iter()
            .filter_map(|key| guard.remove(&key))
            .collect()
    };
    for pool in removed {
        let taken = match pool.slot.try_lock() {
            Ok(mut slot) => Ok(slot.take()),
            Err(_) => Err(Arc::clone(&pool)),
        };
        match taken {
            Ok(Some(process)) => {
                process.dead.store(true, Ordering::SeqCst);
                if let Ok(mut map) = process.pending.lock() {
                    for (_, entry) in map.drain() {
                        let _ = entry.tx.try_send((
                            json!({
                                "event": "error",
                                "message": "ERR_PLUGIN_DAEMON_SHUTDOWN"
                            }),
                            0,
                        ));
                    }
                }
                let killed = if let Ok(mut child) = process.child.try_lock() {
                    let _ = child.start_kill();
                    true
                } else {
                    false
                };
                if !killed {
                    tokio::spawn(async move { process.kill().await });
                }
            }
            Ok(None) => {}
            Err(pool) => {
                tokio::spawn(async move {
                    let mut slot = pool.slot.lock().await;
                    if let Some(process) = slot.take() {
                        process.dead.store(true, Ordering::SeqCst);
                        if let Ok(mut map) = process.pending.lock() {
                            for (_, entry) in map.drain() {
                                let _ = entry.tx.try_send((
                                    json!({
                                        "event": "error",
                                        "message": "ERR_PLUGIN_DAEMON_SHUTDOWN"
                                    }),
                                    0,
                                ));
                            }
                        }
                        process.kill().await;
                    }
                });
            }
        }
    }
}

impl DaemonPool {
    fn start_reaper(pool: &Arc<Self>) {
        let weak = Arc::downgrade(pool);
        let idle_timeout = pool.idle_timeout;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(idle_timeout).await;
                let Some(pool) = weak.upgrade() else {
                    break;
                };
                let process = {
                    let mut slot = pool.slot.lock().await;
                    let should_reap = slot.as_ref().is_some_and(|process| {
                        process.in_flight.load(Ordering::SeqCst) == 0
                            && process
                                .last_used
                                .lock()
                                .map(|last| last.elapsed() >= idle_timeout)
                                .unwrap_or(false)
                    });
                    if should_reap {
                        slot.take()
                    } else {
                        None
                    }
                };
                if let Some(process) = process {
                    process.kill().await;
                }
                // 池内无进程且没有其他持有者时，把 (plugin_id, pinned_hash) 条目
                // 从全局表移除并结束 reaper：否则每次升级/卸载都会留下一个
                // 永不释放的池与一条常驻定时任务。
                // 将 strong_count 检查移入 daemon_pools 锁内，消除与并发 daemon_pool_for 的竞态。
                let empty = pool.slot.lock().await.is_none();
                if empty {
                    let removed = {
                        let mut guard = daemon_pools().lock().unwrap_or_else(|e| e.into_inner());
                        if Arc::strong_count(&pool) <= 2 {
                            match guard.get(&pool.key) {
                                Some(existing) if Arc::ptr_eq(existing, &pool) => {
                                    guard.remove(&pool.key);
                                    true
                                }
                                _ => false,
                            }
                        } else {
                            false
                        }
                    };
                    if removed {
                        break;
                    }
                }
            }
        });
    }

    async fn spawn_process(
        &self,
        host: &SubprocessPluginHost,
    ) -> Result<Arc<DaemonProcess>, String> {
        let mut child = host
            .spawn_command()
            .spawn()
            .map_err(|e| format!("ERR_PLUGIN_DAEMON_START_FAILED|{} / {e}", host.manifest.id))?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("ERR_PLUGIN_DAEMON_MISSING_STDIN|{}", host.manifest.id))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("ERR_PLUGIN_DAEMON_MISSING_STDOUT|{}", host.manifest.id))?;

        let pending: Arc<std::sync::Mutex<HashMap<String, PendingDaemonCall>>> =
            Arc::new(std::sync::Mutex::new(HashMap::new()));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let last_used = Arc::new(std::sync::Mutex::new(Instant::now()));
        let dead = Arc::new(AtomicBool::new(false));
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();

        let writer_dead = Arc::clone(&dead);
        let writer_pending = Arc::clone(&pending);
        tokio::spawn(async move {
            while let Some(line) = stdin_rx.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err()
                    || stdin.write_all(b"\n").await.is_err()
                    || stdin.flush().await.is_err()
                {
                    break;
                }
            }
            writer_dead.store(true, Ordering::SeqCst);
            if let Ok(mut map) = writer_pending.lock() {
                // 写端断开后必须立刻通知在途请求，否则它们只能等到 120s 超时才失败。
                for (_, entry) in map.drain() {
                    let _ = entry.tx.try_send((
                        json!({
                            "event": "error",
                            "message": "ERR_PLUGIN_DAEMON_WRITE_FAILED"
                        }),
                        0,
                    ));
                }
            }
        });

        let reader_dead = Arc::clone(&dead);
        let reader_pending = Arc::clone(&pending);
        let reader_last_used = Arc::clone(&last_used);
        let reader_stdin_tx = stdin_tx.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                let line = match read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES).await {
                    Ok(Some(line)) => line,
                    _ => break,
                };
                // 每收到一帧就续期：长流式请求期间进程必须保持「正在使用」，
                // 否则会被空闲回收或下一次 acquire 当作过期进程替换掉。
                if let Ok(mut last) = reader_last_used.lock() {
                    *last = Instant::now();
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let Some(id) = frame.get("id").and_then(Value::as_str).map(str::to_string) else {
                    continue;
                };
                let frame_bytes = trimmed.len();
                let terminal = matches!(
                    frame.get("event").and_then(Value::as_str),
                    Some("done" | "error")
                );
                let entry_opt = reader_pending.lock().ok().and_then(|mut map| {
                    let entry = map.get(id.as_str()).map(|e| {
                        (
                            e.tx.clone(),
                            Arc::clone(&e.overflowed),
                            Arc::clone(&e.queued_bytes),
                        )
                    });
                    if terminal {
                        map.remove(id.as_str());
                    }
                    entry
                });
                if let Some((sender, overflowed, queued_bytes)) = entry_opt {
                    let next_bytes =
                        queued_bytes.fetch_add(frame_bytes, Ordering::SeqCst) + frame_bytes;
                    if next_bytes > MAX_SUBPROCESS_STREAM_BODY {
                        overflowed.store(true, Ordering::SeqCst);
                        if let Ok(mut map) = reader_pending.lock() {
                            map.remove(id.as_str());
                        }
                        let _ = reader_stdin_tx.send(
                            json!({
                                "jsonrpc": "2.0",
                                "method": "abort",
                                "params": { "id": id }
                            })
                            .to_string(),
                        );
                        continue;
                    }
                    if sender.try_send((frame, frame_bytes)).is_err() {
                        // 仅在通道满（背压超限）时记 overflowed 并通知子进程中止，
                        // 避免接收端已 drop 时误报背压。
                        queued_bytes.fetch_sub(frame_bytes, Ordering::SeqCst);
                        if !sender.is_closed() {
                            overflowed.store(true, Ordering::SeqCst);
                            if let Ok(mut map) = reader_pending.lock() {
                                map.remove(id.as_str());
                            }
                            let _ = reader_stdin_tx.send(
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "abort",
                                    "params": { "id": id }
                                })
                                .to_string(),
                            );
                        }
                    }
                }
            }
            reader_dead.store(true, Ordering::SeqCst);
            if let Ok(mut map) = reader_pending.lock() {
                for (_, entry) in map.drain() {
                    let _ = entry.tx.try_send((
                        json!({
                            "event": "error",
                            "message": "ERR_PLUGIN_DAEMON_PROCESS_EXITED"
                        }),
                        0,
                    ));
                }
            }
        });

        Ok(Arc::new(DaemonProcess {
            stdin_tx,
            pending,
            in_flight,
            last_used,
            dead,
            child: Arc::new(AsyncMutex::new(child)),
        }))
    }

    async fn acquire(
        &self,
        host: &SubprocessPluginHost,
    ) -> Result<(Arc<DaemonProcess>, OwnedSemaphorePermit), String> {
        let permit = tokio::time::timeout(
            DAEMON_ACQUIRE_TIMEOUT,
            Arc::clone(&self.permits).acquire_owned(),
        )
        .await
        .map_err(|_| "ERR_PLUGIN_DAEMON_ACQUIRE_TIMEOUT".to_string())?
        .map_err(|_| "ERR_PLUGIN_DAEMON_SEMAPHORE_CLOSED".to_string())?;
        let mut slot = self.slot.lock().await;
        if let Some(process) = slot.as_ref() {
            let in_flight = process.in_flight.load(Ordering::SeqCst);
            let idle = process
                .last_used
                .lock()
                .map(|last| last.elapsed())
                .unwrap_or(self.idle_timeout);
            // 有在途请求时不得回收/替换：即使超过空闲阈值也要复用，
            // 否则会杀掉正在输出的流式响应。
            if process.is_alive() && (in_flight > 0 || idle < self.idle_timeout) {
                process.touch();
                return Ok((Arc::clone(process), permit));
            }
        }
        if let Some(stale) = slot.take() {
            // 显式终止被替换的旧进程；kill_on_drop 只是兜底，主动回收更及时。
            tokio::spawn(async move { stale.kill().await });
        }
        let process = self.spawn_process(host).await?;
        *slot = Some(Arc::clone(&process));
        Ok((process, permit))
    }
}

struct DaemonCall {
    id: String,
    rx: mpsc::Receiver<(Value, usize)>,
    overflowed: Arc<AtomicBool>,
    queued_bytes: Arc<AtomicUsize>,
    process: Arc<DaemonProcess>,
    permit: Option<OwnedSemaphorePermit>,
    finished: bool,
}

impl DaemonCall {
    async fn next_frame(&mut self, timeout: Duration) -> Result<Value, String> {
        if self.overflowed.load(Ordering::SeqCst) {
            return Err("ERR_PLUGIN_DAEMON_BACKPRESSURE".to_string());
        }
        match tokio::time::timeout(timeout, self.rx.recv()).await {
            Ok(Some((frame, frame_bytes))) => {
                // 精确扣减入队时记录的原始字节数，避免 pretty-print 帧导致 queued_bytes 慢性泄漏。
                if frame_bytes > 0 {
                    let mut cur = self.queued_bytes.load(Ordering::SeqCst);
                    while self
                        .queued_bytes
                        .compare_exchange_weak(
                            cur,
                            cur.saturating_sub(frame_bytes),
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        )
                        .is_err()
                    {
                        cur = self.queued_bytes.load(Ordering::SeqCst);
                    }
                }
                Ok(frame)
            }
            Ok(None) => {
                if self.overflowed.load(Ordering::SeqCst) {
                    Err("ERR_PLUGIN_DAEMON_BACKPRESSURE".to_string())
                } else {
                    Err("ERR_PLUGIN_DAEMON_NO_RESPONSE".to_string())
                }
            }
            Err(_) => {
                self.process.send_abort(&self.id);
                Err("ERR_PLUGIN_DAEMON_RESPONSE_TIMEOUT".to_string())
            }
        }
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Ok(mut map) = self.process.pending.lock() {
            map.remove(&self.id);
        }
        self.process.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.process.touch();
        self.permit.take();
    }
}

impl Drop for DaemonCall {
    fn drop(&mut self) {
        if !self.finished {
            self.process.send_abort(&self.id);
            self.finished = true;
            if let Ok(mut map) = self.process.pending.lock() {
                map.remove(&self.id);
            }
            self.process.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.process.touch();
        }
    }
}

async fn open_daemon_call(
    host: &SubprocessPluginHost,
    request: Value,
) -> Result<DaemonCall, String> {
    host.verify_integrity_async().await?;
    let pool = daemon_pool_for(host);
    let (process, permit) = pool.acquire(host).await?;
    let id = request
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "ERR_PLUGIN_DAEMON_REQUEST_MISSING_ID".to_string())?
        .to_string();
    let (tx, rx) = mpsc::channel(MAX_DAEMON_PENDING_FRAMES);
    let overflowed = Arc::new(AtomicBool::new(false));
    let queued_bytes = Arc::new(AtomicUsize::new(0));
    {
        let mut map = process
            .pending
            .lock()
            .map_err(|_| "ERR_PLUGIN_DAEMON_LOCK_POISONED".to_string())?;
        // 在锁内二次确认进程仍存活，消除 acquire() 与插入 pending 之间的 TOCTOU 竞态。
        if !process.is_alive() {
            return Err("ERR_PLUGIN_DAEMON_EXITED".to_string());
        }
        map.insert(
            id.clone(),
            PendingDaemonCall {
                tx,
                overflowed: Arc::clone(&overflowed),
                queued_bytes: Arc::clone(&queued_bytes),
            },
        );
    }
    process.in_flight.fetch_add(1, Ordering::SeqCst);
    process.touch();
    let call = DaemonCall {
        id,
        rx,
        overflowed,
        queued_bytes,
        process,
        permit: Some(permit),
        finished: false,
    };
    if call.process.stdin_tx.send(request.to_string()).is_err() {
        return Err("ERR_PLUGIN_DAEMON_WRITE_REQUEST_FAILED".to_string());
    }
    Ok(call)
}

pub struct SubprocessPluginHost {
    manifest: PluginManifest,
    /// 由 `PluginManifest` 派生的账号适配器清单（供 `ToolAdapter` 同步读取）。
    adapter_manifest: AdapterManifest,
    plugin_dir: PathBuf,
    entry: PluginEntry,
    pinned_hash: String,
}

fn adapter_manifest_from_plugin(manifest: &PluginManifest) -> AdapterManifest {
    let profile = manifest.egress_profile.as_ref();
    let caps = profile.map(|p| &p.account_capabilities);
    AdapterManifest {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        is_builtin: false,
        capabilities: AdapterCapabilities {
            auth_methods: profile.map(|p| p.auth_methods.clone()).unwrap_or_default(),
            supports_quota_query: caps.is_some_and(|c| c.supports_quota_query),
            supports_daily_claim: caps.is_some_and(|c| c.supports_daily_claim),
            supports_client_switch: caps.is_some_and(|c| c.supports_client_switch),
            claim_requires_client_switch: caps.is_some_and(|c| c.claim_requires_client_switch),
            supports_multi_instance: caps.is_some_and(|c| c.supports_multi_instance),
        },
    }
}

impl SubprocessPluginHost {
    pub fn new(
        manifest: PluginManifest,
        plugin_dir: PathBuf,
        pinned_hash: String,
    ) -> Result<Self, String> {
        let entry = manifest
            .entry
            .clone()
            .ok_or_else(|| format!("ERR_PLUGIN_SUBPROCESS_ENTRY_MISSING|{}", manifest.id))?;
        let adapter_manifest = adapter_manifest_from_plugin(&manifest);
        Ok(Self {
            manifest,
            adapter_manifest,
            plugin_dir,
            entry,
            pinned_hash,
        })
    }

    /// 执行前实时校验插件目录完整性（与 v1 适配器安全红线一致：不使用 TTL 缓存，
    /// 防止缓存窗口内的磁盘篡改绕过校验，也不缓存瞬时 IO 错误）。
    pub async fn verify_integrity_async(&self) -> Result<(), String> {
        let plugin_dir = self.plugin_dir.clone();
        let entry = self.entry.clone();
        let plugin_id = self.manifest.id.clone();
        let pinned_hash = self.pinned_hash.clone();
        tokio::task::spawn_blocking(move || {
            if !is_valid_entry_command(&plugin_dir, &entry.command)
                || !is_valid_entry_args(&plugin_dir, &entry.command, &entry.args)
            {
                return Err(format!(
                    "ERR_EXTERNAL_ADAPTER_ENTRY_CHECK_FAILED|{plugin_id}"
                ));
            }
            let actual_hash = adapter_content_hash(&plugin_dir)
                .map_err(|e| format!("ERR_PLUGIN_INTEGRITY_CHECK_FAILED|{plugin_id} / {e}"))?;
            if !actual_hash.eq_ignore_ascii_case(&pinned_hash) {
                return Err(format!("ERR_PLUGIN_HASH_MISMATCH|{plugin_id}"));
            }
            Ok(())
        })
        .await
        .map_err(|e| format!("ERR_PLUGIN_INTEGRITY_TASK_FAILED|{e}"))?
    }

    fn spawn_command(&self) -> Command {
        let exec_cmd = resolve_exec_command(&self.plugin_dir, &self.entry.command);
        let mut cmd = Command::new(exec_cmd);
        cmd.args(&self.entry.args)
            .current_dir(&self.plugin_dir)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        for key in ALLOWED_PLUGIN_ENV_VARS {
            if let Some(val) = std::env::var_os(key) {
                cmd.env(key, val);
            }
        }
        crate::platform::hide_console_tokio(&mut cmd);
        cmd
    }

    fn rpc_timeout(&self) -> Duration {
        Duration::from_millis(
            self.entry
                .timeout_ms
                .clamp(RPC_TIMEOUT_CLAMP.0, RPC_TIMEOUT_CLAMP.1),
        )
    }

    /// 只读 host 描述：外部插件据此定位客户端配置，内核不暴露 `qwitch.db` 路径。
    fn host_descriptor(&self, host: &dyn PlatformHost) -> Value {
        let tool_id = &self.manifest.id;
        let config_dir = host
            .client_config_dir(tool_id)
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        json!({
            "toolId": tool_id,
            "os": std::env::consts::OS,
            "configDir": config_dir,
        })
    }

    /// 账号域 RPC 入口：Daemon 模式复用进程池，Oneshot 模式一请求一进程。
    async fn call_account_rpc(&self, method: &str, params: Value) -> Result<Value, PluginRpcError> {
        if self.entry.mode == PluginEntryMode::Daemon {
            self.call_account_rpc_daemon(method, params).await
        } else {
            self.call_account_rpc_oneshot(method, params).await
        }
    }

    async fn call_account_rpc_oneshot(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, PluginRpcError> {
        self.verify_integrity_async()
            .await
            .map_err(PluginRpcError::new)?;
        let req_id = Uuid::new_v4().to_string();
        let request = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        let mut child = self.spawn_command().spawn().map_err(|e| {
            PluginRpcError::new(format!(
                "ERR_PLUGIN_START_FAILED|{} / {e}",
                self.manifest.id
            ))
        })?;
        let timeout = self.rpc_timeout();
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();

        let result = tokio::time::timeout(timeout, async {
            if let Some(mut s) = stdin.take() {
                let mut line = request.to_string().into_bytes();
                line.push(b'\n');
                // 并发写入 stdin，避免大请求体撑满管道缓冲区时与 stdout 读取互相死锁。
                tokio::spawn(async move {
                    let _ = s.write_all(&line).await;
                    let _ = s.shutdown().await;
                });
            }
            let Some(out) = stdout else {
                return Err(PluginRpcError::new("ERR_PLUGIN_NO_STDOUT"));
            };
            let mut reader = BufReader::new(out);
            while let Some(line) = read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES)
                .await
                .map_err(PluginRpcError::new)?
            {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed: Value = serde_json::from_str(trimmed).map_err(|e| {
                    PluginRpcError::new(format!("ERR_PLUGIN_RESPONSE_PARSE_FAILED|{e}"))
                })?;
                if parsed.get("id").and_then(Value::as_str) != Some(req_id.as_str()) {
                    continue;
                }
                return parse_rpc_frame(parsed);
            }
            Err(PluginRpcError::new(format!(
                "ERR_PLUGIN_NO_RESPONSE_FOR_METHOD|{} / {method}",
                self.manifest.id
            )))
        })
        .await;

        // 请求结束（成功、失败或超时）都主动回收，避免继承管道的孙进程把 wait 挂死。
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        match result {
            Ok(inner) => inner,
            Err(_) => Err(PluginRpcError::new(format!(
                "ERR_PLUGIN_RPC_TIMEOUT|{} / {method}",
                self.manifest.id
            ))),
        }
    }

    async fn call_account_rpc_daemon(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, PluginRpcError> {
        let req_id = Uuid::new_v4().to_string();
        let request = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        let mut call = open_daemon_call(self, request)
            .await
            .map_err(PluginRpcError::new)?;
        let frame = call
            .next_frame(self.rpc_timeout())
            .await
            .map_err(PluginRpcError::new)?;
        call.finish();
        if let Some(event) = frame.get("event").and_then(Value::as_str) {
            let message = frame
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("ERR_PLUGIN_NO_ERROR_MESSAGE");
            return Err(PluginRpcError::new(format!(
                "ERR_PLUGIN_UNEXPECTED_EVENT|{method} / {event} / {message}"
            )));
        }
        parse_rpc_frame(frame)
    }

    pub async fn discover_models(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Vec<UpstreamModelOption>, String> {
        let value = self
            .call_account_rpc("discover_models", json!({ "credential": cred }))
            .await
            .map_err(|e| e.message)?;
        serde_json::from_value(value).map_err(|e| format!("ERR_PLUGIN_MODEL_LIST_PARSE_FAILED|{e}"))
    }

    /// 统一构造插件调用参数：协议、wire 模型、请求体与是否流式。
    fn build_invoke_request(
        &self,
        tool_id: &str,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> (WireProtocolKind, String, Value, bool) {
        let (_, bare) = split_scoped_model_id(upstream_model);
        let wire_model = resolve_vendor_wire_model_id(tool_id, bare);
        let profile = self.manifest.egress_profile.as_ref();
        let protocol = profile
            .map(|p| select_egress_protocol(&p.wire_protocols, ir_req.incoming_protocol))
            .unwrap_or(WireProtocolKind::OpenaiChat);
        let constraints = profile.map(|p| &p.constraints);
        let stream = constraints.is_some_and(|c| c.must_stream) || ir_req.stream;
        let body = match protocol {
            WireProtocolKind::AnthropicMessages => {
                to_upstream_anthropic_body(ir_req, &wire_model, stream, None)
            }
            WireProtocolKind::OpenaiResponses => {
                to_upstream_openai_responses_body(ir_req, &wire_model, stream, constraints, None)
            }
            WireProtocolKind::OpenaiChat => {
                to_upstream_openai_chat_body(ir_req, &wire_model, stream, None)
            }
        };
        (protocol, wire_model, body, stream)
    }

    fn invoke_stream_request(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
    ) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "invoke_stream",
            "params": {
                "requestId": request_id,
                "credential": cred,
                "protocol": protocol,
                "wireModel": wire_model,
                "body": body,
                "stream": stream
            }
        })
    }

    /// 以增量方式调用插件：等首帧 `head` 拿到状态码后立刻返回可流式读取的响应，
    /// 后续 `chunk` 由后台任务逐条解码后推入响应 body。
    ///
    /// 这样客户端不必等插件把整段 SSE 收完才看到首字节；客户端断开时 mpsc 接收端
    /// 被丢弃，后台任务随即退出并回收插件进程（`kill_on_drop` 兜底）。
    pub async fn invoke_stream_incremental(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
    ) -> Result<(u16, HashMap<String, String>, reqwest::Response), String> {
        self.invoke_stream_incremental_with_patch(
            request_id, cred, protocol, wire_model, body, stream, None,
        )
        .await
    }

    #[allow(clippy::type_complexity, clippy::too_many_arguments)]
    pub async fn invoke_stream_incremental_with_patch(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
        auth_patch_tx: Option<crate::plugins::egress::AuthPatchSender>,
    ) -> Result<(u16, HashMap<String, String>, reqwest::Response), String> {
        self.verify_integrity_async().await?;
        let req = self.invoke_stream_request(request_id, cred, protocol, wire_model, body, stream);
        let mut child = self
            .spawn_command()
            .spawn()
            .map_err(|e| format!("ERR_PLUGIN_START_FAILED|{} / {e}", self.manifest.id))?;
        let head_timeout = Duration::from_millis(
            self.entry
                .timeout_ms
                .clamp(STREAM_TIMEOUT_CLAMP.0, STREAM_TIMEOUT_CLAMP.1),
        );
        let mut stdin = child.stdin.take();
        let Some(stdout) = child.stdout.take() else {
            let _ = child.start_kill();
            return Err("ERR_PLUGIN_NO_STDOUT".to_string());
        };

        let head = tokio::time::timeout(head_timeout, async {
            if let Some(mut s) = stdin.take() {
                let mut line = req.to_string().into_bytes();
                line.push(b'\n');
                tokio::spawn(async move {
                    let _ = s.write_all(&line).await;
                    let _ = s.shutdown().await;
                });
            }
            let mut reader = BufReader::new(stdout);
            let mut status: u16 = 200;
            let mut headers: HashMap<String, String> = HashMap::new();
            // head 之前如果已经来了 chunk（协议未强制 head 必须首帧），先缓存下来，
            // 否则会在等待 head 的过程中丢掉首批增量；同时限制预缓存体积防止 OOM。
            let mut pending: Vec<Vec<u8>> = Vec::new();
            let mut pending_bytes: usize = 0;
            loop {
                let Some(line) = read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES).await?
                else {
                    return Err(format!(
                        "ERR_PLUGIN_EXITED_BEFORE_HEAD|{}",
                        self.manifest.id
                    ));
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(msg) = jsonrpc_error_message(&ev, "ERR_PLUGIN_INFERENCE_FAILED") {
                    return Err(msg);
                }
                match ev.get("event").and_then(Value::as_str) {
                    Some("auth_refreshed") => {
                        if let Some(patch) = ev.get("authPatch").cloned() {
                            if let Some(tx) = auth_patch_tx.as_ref() {
                                let _ = tx.send(patch);
                            }
                        }
                    }
                    Some("head") => {
                        if let Some(valid_code) = ev
                            .get("status")
                            .and_then(Value::as_u64)
                            .and_then(|c| u16::try_from(c).ok())
                            .filter(|c| (100..=599).contains(c))
                        {
                            status = valid_code;
                        }
                        if let Some(obj) = ev.get("headers").and_then(Value::as_object) {
                            for (k, v) in obj {
                                if let Some(vs) = v.as_str() {
                                    headers.insert(k.to_ascii_lowercase(), vs.to_string());
                                }
                            }
                        }
                        return Ok((status, headers, reader, pending, false));
                    }
                    Some("chunk") => {
                        if let Some(b64) = ev.get("dataBase64").and_then(Value::as_str) {
                            let bytes = BASE64
                                .decode(b64)
                                .map_err(|e| format!("ERR_PLUGIN_CHUNK_DECODE_FAILED|{e}"))?;
                            pending_bytes = pending_bytes.saturating_add(bytes.len());
                            if pending_bytes > MAX_SUBPROCESS_STREAM_BODY {
                                return Err("ERR_PLUGIN_STREAM_OUTPUT_TOO_LARGE".to_string());
                            }
                            pending.push(bytes);
                        }
                    }
                    Some("error") => {
                        let msg = ev
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("ERR_PLUGIN_INFERENCE_FAILED");
                        return Err(msg.to_string());
                    }
                    // 与 daemon 模式语义对齐：收到 head 前就 done 视为协议错误
                    Some("done") => {
                        return Err(format!(
                            "ERR_PLUGIN_DAEMON_ENDED_BEFORE_HEAD|{}",
                            self.manifest.id
                        ));
                    }
                    _ => {}
                }
            }
        })
        .await;

        let (status, headers, mut reader, pending, saw_done) = match head {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                return Err(e);
            }
            Err(_) => {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                return Err(format!("ERR_PLUGIN_EXECUTION_TIMEOUT|{}", self.manifest.id));
            }
        };

        let (tx, rx) =
            tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(MAX_SUBPROCESS_CHUNKS);
        let stream_auth_patch_tx = auth_patch_tx;
        tokio::spawn(async move {
            let mut child = child;
            let mut sent_bytes = 0usize;
            for bytes in pending {
                sent_bytes = sent_bytes.saturating_add(bytes.len());
                if sent_bytes > MAX_SUBPROCESS_STREAM_BODY {
                    let _ = tx
                        .send(Err(std::io::Error::other(
                            "ERR_PLUGIN_STREAM_OUTPUT_TOO_LARGE",
                        )))
                        .await;
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    return;
                }
                if tx.send(Ok(bytes)).await.is_err() {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    return;
                }
            }
            if saw_done {
                if tokio::time::timeout(Duration::from_secs(2), child.wait())
                    .await
                    .is_err()
                {
                    let _ = child.start_kill();
                    let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                }
                return;
            }
            const SUBPROCESS_STREAM_LINE_IDLE_TIMEOUT: Duration = Duration::from_secs(180);
            loop {
                let line_res = tokio::select! {
                    _ = tx.closed() => break,
                    timed = tokio::time::timeout(
                        SUBPROCESS_STREAM_LINE_IDLE_TIMEOUT,
                        read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES),
                    ) => match timed {
                        Ok(res) => res,
                        Err(_) => {
                            let _ = tx
                                .send(Err(std::io::Error::new(
                                    std::io::ErrorKind::TimedOut,
                                    "ERR_PLUGIN_STREAM_IDLE_TIMEOUT",
                                )))
                                .await;
                            break;
                        }
                    },
                };
                match line_res {
                    Ok(Some(line)) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if let Some(msg) = jsonrpc_error_message(&ev, "ERR_PLUGIN_INFERENCE_FAILED")
                        {
                            let _ = tx.send(Err(std::io::Error::other(msg))).await;
                            break;
                        }
                        match ev.get("event").and_then(Value::as_str) {
                            Some("auth_refreshed") => {
                                if let Some(patch) = ev.get("authPatch").cloned() {
                                    if let Some(tx) = stream_auth_patch_tx.as_ref() {
                                        let _ = tx.send(patch);
                                    }
                                }
                            }
                            Some("chunk") => {
                                let Some(b64) = ev.get("dataBase64").and_then(Value::as_str) else {
                                    continue;
                                };
                                let bytes = match BASE64.decode(b64) {
                                    Ok(b) => b,
                                    Err(e) => {
                                        let _ = tx
                                            .send(Err(std::io::Error::new(
                                                std::io::ErrorKind::InvalidData,
                                                format!("ERR_PLUGIN_CHUNK_DECODE_FAILED|{e}"),
                                            )))
                                            .await;
                                        break;
                                    }
                                };
                                sent_bytes = sent_bytes.saturating_add(bytes.len());
                                if sent_bytes > MAX_SUBPROCESS_STREAM_BODY {
                                    let _ = tx
                                        .send(Err(std::io::Error::other(
                                            "ERR_PLUGIN_STREAM_OUTPUT_TOO_LARGE",
                                        )))
                                        .await;
                                    break;
                                }
                                if tx.send(Ok(bytes)).await.is_err() {
                                    break;
                                }
                            }
                            Some("error") => {
                                let msg = ev
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("ERR_PLUGIN_INFERENCE_FAILED")
                                    .to_string();
                                let _ = tx.send(Err(std::io::Error::other(msg))).await;
                                break;
                            }
                            Some("done") => break,
                            _ => {}
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = tx.send(Err(std::io::Error::other(e))).await;
                        break;
                    }
                }
            }
            drop(tx);
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
        });

        let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        let fallback_ct = if stream {
            "text/event-stream; charset=utf-8"
        } else {
            "application/json"
        };
        let raw_ct = headers
            .get("content-type")
            .map(String::as_str)
            .unwrap_or(fallback_ct);
        let ct_header = http::HeaderValue::from_str(raw_ct)
            .unwrap_or_else(|_| http::HeaderValue::from_static(fallback_ct));
        let http_resp = forward_safe_response_headers(
            http::Response::builder()
                .status(
                    reqwest::StatusCode::from_u16(status)
                        .unwrap_or(reqwest::StatusCode::INTERNAL_SERVER_ERROR),
                )
                .header(http::header::CONTENT_TYPE, ct_header)
                .header("cache-control", "no-cache"),
            &headers,
        )
        .body(reqwest::Body::wrap_stream(body_stream))
        .map_err(|e| format!("ERR_PLUGIN_BUILD_STREAM_RESPONSE_FAILED|{e}"))?;
        Ok((status, headers, reqwest::Response::from(http_resp)))
    }

    pub async fn invoke_stream_raw(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
    ) -> Result<SubprocessStreamOutput, String> {
        self.verify_integrity_async().await?;
        let req = self.invoke_stream_request(request_id, cred, protocol, wire_model, body, stream);
        let mut child = self
            .spawn_command()
            .spawn()
            .map_err(|e| format!("ERR_PLUGIN_START_FAILED|{} / {e}", self.manifest.id))?;

        let timeout = Duration::from_millis(
            self.entry
                .timeout_ms
                .clamp(STREAM_TIMEOUT_CLAMP.0, STREAM_TIMEOUT_CLAMP.1),
        );
        let mut stdin = child.stdin.take();
        let stdout = child.stdout.take();

        let res = tokio::time::timeout(timeout, async {
            if let Some(mut s) = stdin.take() {
                let mut line = req.to_string().into_bytes();
                line.push(b'\n');
                tokio::spawn(async move {
                    let _ = s.write_all(&line).await;
                    let _ = s.shutdown().await;
                });
            }
            let Some(out) = stdout else {
                return Err("ERR_PLUGIN_NO_STDOUT".to_string());
            };
            let mut status: u16 = 200;
            let mut headers: HashMap<String, String> = HashMap::new();
            let mut acc_body: Vec<u8> = Vec::new();
            let mut auth_patch: Option<Value> = None;

            let mut reader = BufReader::new(out);
            while let Some(line) = read_bounded_line(&mut reader, MAX_SUBPROCESS_LINE_BYTES).await?
            {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(ev) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                if let Some(msg) = jsonrpc_error_message(&ev, "ERR_PLUGIN_INFERENCE_FAILED") {
                    return Err(msg);
                }
                match ev.get("event").and_then(Value::as_str) {
                    Some("head") => {
                        if let Some(valid_code) = ev
                            .get("status")
                            .and_then(Value::as_u64)
                            .and_then(|c| u16::try_from(c).ok())
                            .filter(|c| (100..=599).contains(c))
                        {
                            status = valid_code;
                        }
                        if let Some(obj) = ev.get("headers").and_then(Value::as_object) {
                            for (k, v) in obj {
                                if let Some(vs) = v.as_str() {
                                    headers.insert(k.to_ascii_lowercase(), vs.to_string());
                                }
                            }
                        }
                    }
                    Some("chunk") => {
                        if let Some(b64) = ev.get("dataBase64").and_then(Value::as_str) {
                            let bytes = BASE64
                                .decode(b64)
                                .map_err(|e| format!("ERR_PLUGIN_CHUNK_DECODE_FAILED|{e}"))?;
                            if acc_body.len() + bytes.len() > MAX_SUBPROCESS_STREAM_BODY {
                                return Err("ERR_PLUGIN_STREAM_OUTPUT_TOO_LARGE".into());
                            }
                            acc_body.extend_from_slice(&bytes);
                        }
                    }
                    Some("auth_refreshed") => {
                        if let Some(patch) = ev.get("authPatch") {
                            auth_patch = Some(patch.clone());
                        }
                    }
                    Some("error") => {
                        let msg = ev
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("ERR_PLUGIN_INFERENCE_FAILED");
                        return Err(msg.to_string());
                    }
                    Some("done") => {
                        return Ok(SubprocessStreamOutput {
                            status,
                            headers,
                            body: acc_body,
                            auth_patch,
                        });
                    }
                    _ => {}
                }
            }
            Err(format!(
                "ERR_PLUGIN_MISSING_DONE_FRAME|{}",
                self.manifest.id
            ))
        })
        .await;

        match res {
            Ok(inner) => {
                // 请求已返回；主动回收未退出的插件进程（原因同 discover_models）。
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                inner
            }
            Err(_) => {
                // 超时：先 start_kill 再 wait，防止插件不退出导致请求挂死。
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                Err(format!("ERR_PLUGIN_EXECUTION_TIMEOUT|{}", self.manifest.id))
            }
        }
    }

    /// 非流式调用，并把插件刷新后的 `authPatch` 回传给网关。
    #[allow(clippy::too_many_arguments)]
    pub async fn invoke_stream_raw_with_patch(
        &self,
        request_id: &str,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
        auth_patch_tx: Option<crate::plugins::egress::AuthPatchSender>,
    ) -> Result<SubprocessStreamOutput, String> {
        let out = self
            .invoke_stream_raw(request_id, cred, protocol, wire_model, body, stream)
            .await?;
        if let (Some(patch), Some(tx)) = (out.auth_patch.clone(), auth_patch_tx) {
            let _ = tx.send(patch);
        }
        Ok(out)
    }
}

impl SubprocessPluginHost {
    async fn daemon_send_stream(
        &self,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
        auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    ) -> Result<reqwest::Response, String> {
        let request_id = Uuid::new_v4().to_string();
        let request =
            self.invoke_stream_request(&request_id, cred, protocol, wire_model, body, stream);
        let mut call = open_daemon_call(self, request).await?;
        let head_timeout = Duration::from_millis(
            self.entry
                .timeout_ms
                .clamp(STREAM_TIMEOUT_CLAMP.0, STREAM_TIMEOUT_CLAMP.1),
        );
        let mut status = 502u16;
        let mut headers = HashMap::new();
        let mut pre_head_chunks: std::collections::VecDeque<Vec<u8>> =
            std::collections::VecDeque::new();
        let mut pre_head_bytes = 0usize;
        let deadline = tokio::time::Instant::now() + head_timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                call.finish();
                return Err("ERR_PLUGIN_DAEMON_RESPONSE_TIMEOUT".to_string());
            }
            let frame = call.next_frame(remaining).await?;
            if let Some(err) = frame.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ERR_PLUGIN_DAEMON_RETURNED_ERROR");
                call.finish();
                return Err(msg.to_string());
            }
            match frame.get("event").and_then(Value::as_str) {
                Some("head") => {
                    if let Some(code) = frame
                        .get("status")
                        .and_then(Value::as_u64)
                        .and_then(|c| u16::try_from(c).ok())
                        .filter(|c| (100..=599).contains(c))
                    {
                        status = code;
                    }
                    if let Some(obj) = frame.get("headers").and_then(Value::as_object) {
                        for (k, v) in obj {
                            if let Some(vs) = v.as_str() {
                                headers.insert(k.to_ascii_lowercase(), vs.to_string());
                            }
                        }
                    }
                    break;
                }
                Some("chunk") => {
                    if let Some(b64) = frame.get("dataBase64").and_then(Value::as_str) {
                        let bytes = BASE64.decode(b64).map_err(|e| {
                            call.finish();
                            format!("ERR_PLUGIN_CHUNK_DECODE_FAILED|{e}")
                        })?;
                        pre_head_bytes = pre_head_bytes.saturating_add(bytes.len());
                        if pre_head_bytes > MAX_SUBPROCESS_STREAM_BODY {
                            call.finish();
                            return Err("ERR_PLUGIN_STREAM_RESPONSE_TOO_LARGE".to_string());
                        }
                        pre_head_chunks.push_back(bytes);
                    }
                }
                Some("auth_refreshed") => {
                    if let (Some(patch), Some(tx)) =
                        (frame.get("authPatch").cloned(), auth_patch_tx)
                    {
                        let _ = tx.send(patch);
                    }
                }
                Some("done") => {
                    call.finish();
                    return Err("ERR_PLUGIN_DAEMON_ENDED_BEFORE_HEAD".to_string());
                }
                Some("error") => {
                    call.finish();
                    let msg = frame
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ERR_PLUGIN_DAEMON_RETURNED_ERROR")
                        .to_string();
                    return Err(msg);
                }
                _ => {}
            }
        }

        let patch_tx = auth_patch_tx.cloned();
        // 状态用 `Option` 包裹：一旦出错/结束就交还 `None`，后续轮询直接结束流，
        // 避免 unfold 在同一个坏调用上无限重复返回 Err。
        let body_stream = futures_util::stream::unfold(
            Some((call, pre_head_bytes, pre_head_chunks)),
            move |state| {
                let patch_tx = patch_tx.clone();
                async move {
                    let (mut call, mut sent_bytes, mut pre_head_chunks) = state?;
                    if let Some(bytes) = pre_head_chunks.pop_front() {
                        return Some((
                            Ok::<Vec<u8>, std::io::Error>(bytes),
                            Some((call, sent_bytes, pre_head_chunks)),
                        ));
                    }
                    loop {
                        let frame = match call.next_frame(Duration::from_secs(180)).await {
                            Ok(frame) => frame,
                            Err(err) => {
                                call.finish();
                                return Some((Err(std::io::Error::other(err)), None));
                            }
                        };
                        if let Some(err) = frame.get("error") {
                            call.finish();
                            let msg = err
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("ERR_PLUGIN_DAEMON_RETURNED_ERROR")
                                .to_string();
                            return Some((Err(std::io::Error::other(msg)), None));
                        }
                        match frame.get("event").and_then(Value::as_str) {
                            Some("auth_refreshed") => {
                                if let (Some(patch), Some(tx)) =
                                    (frame.get("authPatch").cloned(), patch_tx.as_ref())
                                {
                                    let _ = tx.send(patch);
                                }
                            }
                            Some("chunk") => {
                                let Some(b64) = frame.get("dataBase64").and_then(Value::as_str)
                                else {
                                    continue;
                                };
                                match BASE64.decode(b64) {
                                    Ok(bytes) => {
                                        sent_bytes = sent_bytes.saturating_add(bytes.len());
                                        if sent_bytes > MAX_SUBPROCESS_STREAM_BODY {
                                            call.finish();
                                            return Some((
                                                Err(std::io::Error::other(
                                                    "ERR_PLUGIN_STREAM_OUTPUT_TOO_LARGE",
                                                )),
                                                None,
                                            ));
                                        }
                                        return Some((
                                            Ok(bytes),
                                            Some((call, sent_bytes, pre_head_chunks)),
                                        ));
                                    }
                                    Err(e) => {
                                        call.finish();
                                        return Some((
                                            Err(std::io::Error::new(
                                                std::io::ErrorKind::InvalidData,
                                                format!("ERR_PLUGIN_CHUNK_DECODE_FAILED|{e}"),
                                            )),
                                            None,
                                        ));
                                    }
                                }
                            }
                            Some("error") => {
                                call.finish();
                                let msg = frame
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("ERR_PLUGIN_INFERENCE_FAILED")
                                    .to_string();
                                return Some((Err(std::io::Error::other(msg)), None));
                            }
                            Some("done") => {
                                call.finish();
                                return None;
                            }
                            _ => {}
                        }
                    }
                }
            },
        );

        let fallback_ct = if stream {
            "text/event-stream; charset=utf-8"
        } else {
            "application/json"
        };
        let content_type = headers
            .get("content-type")
            .and_then(|v| http::HeaderValue::from_str(v).ok())
            .unwrap_or_else(|| http::HeaderValue::from_static(fallback_ct));
        let http_resp = forward_safe_response_headers(
            http::Response::builder()
                .status(
                    reqwest::StatusCode::from_u16(status)
                        .unwrap_or(reqwest::StatusCode::INTERNAL_SERVER_ERROR),
                )
                .header("content-type", content_type)
                .header("cache-control", "no-cache"),
            &headers,
        )
        .body(reqwest::Body::wrap_stream(body_stream))
        .map_err(|e| format!("ERR_PLUGIN_BUILD_DAEMON_STREAM_RESPONSE_FAILED|{e}"))?;
        Ok(reqwest::Response::from(http_resp))
    }

    async fn daemon_call_buffered(
        &self,
        cred: &CredentialEnvelope,
        protocol: WireProtocolKind,
        wire_model: &str,
        body: &Value,
        stream: bool,
        auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    ) -> Result<(u16, String), String> {
        let request_id = Uuid::new_v4().to_string();
        let request =
            self.invoke_stream_request(&request_id, cred, protocol, wire_model, body, stream);
        let mut call = open_daemon_call(self, request).await?;
        let timeout = Duration::from_millis(
            self.entry
                .timeout_ms
                .clamp(STREAM_TIMEOUT_CLAMP.0, STREAM_TIMEOUT_CLAMP.1),
        );
        let mut status = 502u16;
        let mut body_bytes = Vec::new();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                call.finish();
                return Err("ERR_PLUGIN_DAEMON_RESPONSE_TIMEOUT".to_string());
            }
            let frame = call.next_frame(remaining).await?;
            if let Some(err) = frame.get("error") {
                call.finish();
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ERR_PLUGIN_DAEMON_RETURNED_ERROR");
                return Err(msg.to_string());
            }
            match frame.get("event").and_then(Value::as_str) {
                Some("head") => {
                    if let Some(code) = frame
                        .get("status")
                        .and_then(Value::as_u64)
                        .and_then(|c| u16::try_from(c).ok())
                        .filter(|c| (100..=599).contains(c))
                    {
                        status = code;
                    }
                }
                Some("auth_refreshed") => {
                    if let (Some(patch), Some(tx)) =
                        (frame.get("authPatch").cloned(), auth_patch_tx)
                    {
                        let _ = tx.send(patch);
                    }
                }
                Some("chunk") => {
                    let Some(b64) = frame.get("dataBase64").and_then(Value::as_str) else {
                        continue;
                    };
                    let bytes = BASE64
                        .decode(b64)
                        .map_err(|e| format!("ERR_PLUGIN_CHUNK_DECODE_FAILED|{e}"))?;
                    if body_bytes.len().saturating_add(bytes.len()) > MAX_SUBPROCESS_STREAM_BODY {
                        call.finish();
                        return Err("ERR_PLUGIN_OUTPUT_TOO_LARGE".to_string());
                    }
                    body_bytes.extend_from_slice(&bytes);
                }
                Some("error") => {
                    call.finish();
                    let msg = frame
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ERR_PLUGIN_INFERENCE_FAILED");
                    return Err(msg.to_string());
                }
                Some("done") => {
                    if let Some(code) = frame
                        .get("status")
                        .and_then(Value::as_u64)
                        .and_then(|c| u16::try_from(c).ok())
                        .filter(|c| (100..=599).contains(c))
                    {
                        status = code;
                    }
                    if let Some(text) = frame.get("body").and_then(Value::as_str) {
                        if body_bytes.len().saturating_add(text.len()) > MAX_SUBPROCESS_STREAM_BODY
                        {
                            call.finish();
                            return Err("ERR_PLUGIN_OUTPUT_TOO_LARGE".to_string());
                        }
                        body_bytes.extend_from_slice(text.as_bytes());
                    }
                    break;
                }
                _ => {
                    if let Some(result) = frame.get("result") {
                        let serialized = result.to_string();
                        if body_bytes.len().saturating_add(serialized.len())
                            > MAX_SUBPROCESS_STREAM_BODY
                        {
                            call.finish();
                            return Err("ERR_PLUGIN_OUTPUT_TOO_LARGE".to_string());
                        }
                        body_bytes.extend_from_slice(serialized.as_bytes());
                        break;
                    }
                }
            }
        }
        call.finish();
        Ok((status, String::from_utf8_lossy(&body_bytes).into_owned()))
    }
}

#[async_trait]
impl crate::plugins::snapshot::ModelDiscoverer for SubprocessPluginHost {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    async fn discover_models(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Vec<crate::plugins::snapshot::DiscoveredModel>, String> {
        let models = SubprocessPluginHost::discover_models(self, cred).await?;
        Ok(models
            .into_iter()
            .map(|m| crate::plugins::snapshot::DiscoveredModel {
                id: m.id,
                wire_id: Some(m.vendor_wire_id).filter(|w| !w.is_empty()),
                display_name: m.display_name,
                context_window: m.context_window,
                max_output_tokens: m.max_output_tokens,
            })
            .collect())
    }
}

#[async_trait]
impl EgressTransport for SubprocessPluginHost {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        if self.entry.mode == PluginEntryMode::Daemon {
            return self
                .daemon_send_stream(cred, protocol, &wire_model, &body, stream, None)
                .await;
        }
        let req_id = Uuid::new_v4().to_string();
        let (_, _, resp) = self
            .invoke_stream_incremental(&req_id, cred, protocol, &wire_model, &body, stream)
            .await?;
        Ok(resp)
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        if self.entry.mode == PluginEntryMode::Daemon {
            return self
                .daemon_call_buffered(cred, protocol, &wire_model, &body, stream, None)
                .await;
        }
        let req_id = Uuid::new_v4().to_string();
        let out = self
            .invoke_stream_raw(&req_id, cred, protocol, &wire_model, &body, stream)
            .await?;
        Ok((out.status, String::from_utf8_lossy(&out.body).to_string()))
    }

    async fn send_stream_with_patch(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    ) -> Result<reqwest::Response, String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        if self.entry.mode == PluginEntryMode::Daemon {
            return self
                .daemon_send_stream(cred, protocol, &wire_model, &body, stream, auth_patch_tx)
                .await;
        }
        let req_id = Uuid::new_v4().to_string();
        let (_, _, resp) = self
            .invoke_stream_incremental_with_patch(
                &req_id,
                cred,
                protocol,
                &wire_model,
                &body,
                stream,
                auth_patch_tx.cloned(),
            )
            .await?;
        Ok(resp)
    }

    async fn call_buffered_with_patch(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
        auth_patch_tx: Option<&crate::plugins::egress::AuthPatchSender>,
    ) -> Result<(u16, String), String> {
        let (protocol, wire_model, body, stream) =
            self.build_invoke_request(&member.tool_id, ir_req, upstream_model);
        if self.entry.mode == PluginEntryMode::Daemon {
            return self
                .daemon_call_buffered(cred, protocol, &wire_model, &body, stream, auth_patch_tx)
                .await;
        }
        let req_id = Uuid::new_v4().to_string();
        let out = self
            .invoke_stream_raw_with_patch(
                &req_id,
                cred,
                protocol,
                &wire_model,
                &body,
                stream,
                auth_patch_tx.cloned(),
            )
            .await?;
        Ok((out.status, String::from_utf8_lossy(&out.body).to_string()))
    }
}

#[async_trait]
impl ToolAdapter for SubprocessPluginHost {
    fn manifest(&self) -> &AdapterManifest {
        &self.adapter_manifest
    }

    // 以下同步探针按 `ToolAdapter` 契约严禁联网或拉起外部解密子进程；
    // 外部子进程插件无法在同步上下文内完成 RPC，故一律返回「无法判断」。
    fn detect_local_active_uid(&self, _host: &dyn PlatformHost) -> Option<String> {
        None
    }

    fn detect_local_logged_out(&self, _host: &dyn PlatformHost) -> Option<bool> {
        None
    }

    fn daily_claim_device_key(&self) -> Option<String> {
        None
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let value = self
            .call_account_rpc(
                "account.importLocal",
                json!({ "host": self.host_descriptor(host) }),
            )
            .await
            .map_err(PluginRpcError::into_adapter_error)?;
        credential_from_value(value, &self.manifest.id)
    }

    async fn parse_manual_token(
        &self,
        raw_input: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let value = self
            .call_account_rpc("account.parseToken", json!({ "rawInput": raw_input }))
            .await
            .map_err(PluginRpcError::into_adapter_error)?;
        credential_from_value(value, &self.manifest.id)
    }

    async fn inspect_quota(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let value = self
            .call_account_rpc("account.inspectQuota", json!({ "credential": cred }))
            .await
            .map_err(PluginRpcError::into_adapter_error)?;
        serde_json::from_value(value).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_PLUGIN_QUOTA_PARSE_FAILED|{e}"),
        })
    }

    async fn claim_daily(
        &self,
        cred: &CredentialEnvelope,
        precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        let device_key = self
            .daily_claim_device_key_for(cred)
            .unwrap_or_else(|| cred.uid.clone());
        let day = chrono::Utc::now().format("%Y-%m-%d");
        let mut params = json!({
            "credential": cred,
            "idempotencyKey": format!("{}:{day}:{device_key}", cred.tool_id),
        });
        if let Some(precheck) = precheck {
            params["precheck"] = serde_json::to_value(precheck).unwrap_or(Value::Null);
        }
        let value = self
            .call_account_rpc("account.claimDaily", params)
            .await
            .map_err(PluginRpcError::into_adapter_error)?;
        serde_json::from_value(value).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_PLUGIN_CLAIM_PARSE_FAILED|{e}"),
        })
    }

    async fn refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        self.account_refresh(cred, false).await
    }

    async fn force_refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        self.account_refresh(cred, true).await
    }

    async fn fetch_account_profile(
        &self,
        cred: &CredentialEnvelope,
    ) -> Option<(Option<String>, Option<String>)> {
        let value = self
            .call_account_rpc("account.fetchProfile", json!({ "credential": cred }))
            .await
            .ok()?;
        if value.is_null() {
            return None;
        }
        let name = value
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string);
        let email = value
            .get("email")
            .and_then(Value::as_str)
            .map(str::to_string);
        Some((name, email))
    }

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        let value = self
            .call_account_rpc(
                "account.applySession",
                json!({
                    "credential": cred,
                    "host": self.host_descriptor(host),
                }),
            )
            .await
            .map_err(PluginRpcError::into_adapter_error)?;
        ensure_ok_result(&value, "account.applySession")
    }

    async fn backup_session(&self, host: &dyn PlatformHost) -> Result<SessionBackup, AdapterError> {
        match self
            .call_account_rpc(
                "account.backupSession",
                json!({ "host": self.host_descriptor(host) }),
            )
            .await
        {
            Ok(value) => Ok(SessionBackup::default().with_opaque(value)),
            // 插件不提供备份不影响切号主流程：退化为无备份。
            Err(e) if e.is_unsupported() => Ok(SessionBackup::default()),
            Err(e) => Err(e.into_adapter_error()),
        }
    }

    async fn restore_session(
        &self,
        host: &dyn PlatformHost,
        backup: &SessionBackup,
    ) -> Result<(), AdapterError> {
        let Some(opaque) = backup.opaque_payload() else {
            return restore_files(backup);
        };
        let value = self
            .call_account_rpc(
                "account.restoreSession",
                json!({
                    "host": self.host_descriptor(host),
                    "backup": opaque,
                }),
            )
            .await
            .map_err(PluginRpcError::into_adapter_error)?;
        ensure_ok_result(&value, "account.restoreSession")
    }
}

impl SubprocessPluginHost {
    async fn account_refresh(
        &self,
        cred: &CredentialEnvelope,
        force: bool,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let value = match self
            .call_account_rpc(
                "account.refresh",
                json!({ "credential": cred, "force": force }),
            )
            .await
        {
            Ok(v) => v,
            Err(e) if e.is_unsupported() => return Ok(None),
            Err(e) => return Err(e.into_adapter_error()),
        };
        if value.is_null() {
            return Ok(None);
        }
        credential_from_value(value, &self.manifest.id).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AuthMethod, CredentialPayload};
    use crate::plugins::manifest::{
        EgressAccountCapabilities, EgressProfile, PluginBrand, PluginEntryMode, PluginKind,
        PluginTransport,
    };

    fn has_node() -> bool {
        std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn dummy_cred(tool_id: &str) -> CredentialEnvelope {
        CredentialEnvelope {
            tool_id: tool_id.into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok_test".into(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        }
    }

    fn sample_ir_request(incoming_protocol: WireProtocolKind) -> IrRequest {
        IrRequest {
            incoming_protocol,
            model: "m".into(),
            stream: true,
            system_prompt: None,
            messages: vec![crate::gateway::ir::IrMessage {
                role: crate::gateway::ir::IrRole::User,
                parts: vec![crate::gateway::ir::IrPart::Text("hi".into())],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: None,
            raw_body: None,
            is_compact: false,
        }
    }

    #[test]
    fn build_invoke_request_negotiates_protocol_with_incoming() {
        let dir = std::env::temp_dir().join(format!("qwitch_sub_proto_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = PluginManifest {
            schema_version: 2,
            min_qwitch_version: None,
            reasoning_efforts: None,
            id: "multi_proto_egress".into(),
            name: "Multi Proto".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Egress,
            transport: PluginTransport::Subprocess,
            platforms: Vec::new(),
            brand: PluginBrand::default(),
            entry: Some(PluginEntry {
                command: "node".into(),
                args: vec!["plugin.mjs".into()],
                mode: PluginEntryMode::Oneshot,
                timeout_ms: 10_000,
            }),
            egress_profile: Some(EgressProfile {
                wire_protocols: vec![
                    WireProtocolKind::OpenaiResponses,
                    WireProtocolKind::AnthropicMessages,
                ],
                ..Default::default()
            }),
            ingress_profile: None,
        };
        let host = SubprocessPluginHost::new(manifest, dir.clone(), "hash".into()).unwrap();

        let (protocol, _, body, _) = host.build_invoke_request(
            "multi_proto_egress",
            &sample_ir_request(WireProtocolKind::AnthropicMessages),
            "m",
        );
        assert_eq!(protocol, WireProtocolKind::AnthropicMessages);
        assert!(
            body.get("messages").is_some(),
            "Anthropic 请求体应包含 messages：{body}"
        );

        let (protocol, _, body, _) = host.build_invoke_request(
            "multi_proto_egress",
            &sample_ir_request(WireProtocolKind::OpenaiChat),
            "m",
        );
        assert_eq!(protocol, WireProtocolKind::OpenaiResponses);
        assert!(
            body.get("input").is_some(),
            "Responses 请求体应包含 input：{body}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn subprocess_host_discovers_models_streams_chunks_and_blocks_tampering() {
        if !has_node() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("qwitch_sub_host_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  if (req.method === 'discover_models') {
    process.stdout.write(JSON.stringify({
      jsonrpc: '2.0',
      id: req.id,
      result: [{
        id: 'gpt-5.4',
        displayName: 'GPT-5.4',
        vendorWireId: 'gpt-5.4',
        family: 'GPT',
        source: 'live'
      }]
    }) + '\n');
    process.exit(0);
  }
  if (req.method === 'invoke_stream') {
    process.stdout.write(JSON.stringify({ event: 'head', status: 200, headers: { 'content-type': 'text/event-stream' } }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'chunk', dataBase64: Buffer.from('hello ').toString('base64') }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'chunk', dataBase64: Buffer.from('codex').toString('base64') }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'auth_refreshed', authPatch: { accessToken: 'new_tok' } }) + '\n');
    process.stdout.write(JSON.stringify({ event: 'done' }) + '\n');
    process.exit(0);
  }
});
"#;
        std::fs::write(dir.join("plugin.mjs"), script).unwrap();
        let manifest = PluginManifest {
            schema_version: 2,
            min_qwitch_version: None,
            reasoning_efforts: None,
            id: "codex_sub_test".into(),
            name: "Codex Test".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Egress,
            transport: PluginTransport::Subprocess,
            platforms: Vec::new(),
            brand: PluginBrand::default(),
            entry: Some(PluginEntry {
                command: "node".into(),
                args: vec!["plugin.mjs".into()],
                mode: PluginEntryMode::Oneshot,
                timeout_ms: 10_000,
            }),
            egress_profile: None,
            ingress_profile: None,
        };
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        let hash = adapter_content_hash(&dir).unwrap();
        let host = SubprocessPluginHost::new(manifest.clone(), dir.clone(), hash.clone()).unwrap();
        let cred = dummy_cred("codex_sub_test");

        let models = host.discover_models(&cred).await.unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-5.4");

        // T3.3：`ModelDiscoverer` trait 需把桥接类型映射为插件契约里的
        // `DiscoveredModel`（wire_id 取 vendor wire id）。
        let trait_models =
            <SubprocessPluginHost as crate::plugins::snapshot::ModelDiscoverer>::discover_models(
                &host, &cred,
            )
            .await
            .unwrap();
        assert_eq!(trait_models.len(), 1);
        assert_eq!(trait_models[0].id, "gpt-5.4");
        assert_eq!(trait_models[0].wire_id.as_deref(), Some("gpt-5.4"));
        assert_eq!(trait_models[0].display_name, "GPT-5.4");

        let out = host
            .invoke_stream_raw(
                "r1",
                &cred,
                WireProtocolKind::OpenaiResponses,
                "gpt-5.4",
                &json!({"input":"hi"}),
                true,
            )
            .await
            .unwrap();
        assert_eq!(out.status, 200);
        assert_eq!(String::from_utf8_lossy(&out.body), "hello codex");
        assert_eq!(out.auth_patch.unwrap()["accessToken"], "new_tok");

        // 增量流式路径应在 head 到达后就返回可读响应，且 chunk 内容完整
        let (status, _, resp) = host
            .invoke_stream_incremental(
                "r2",
                &cred,
                WireProtocolKind::OpenaiResponses,
                "gpt-5.4",
                &json!({"input":"hi"}),
                true,
            )
            .await
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(resp.text().await.unwrap(), "hello codex");

        // 篡改脚本后必须拒绝执行。完整性结果有 10s TTL 缓存，插件变更在真实
        // 场景中会触发重载（新建 host），这里同样用新 host 验证重新哈希会拒绝。
        std::fs::write(dir.join("plugin.mjs"), "console.log('pwned');").unwrap();
        let reloaded = SubprocessPluginHost::new(manifest, dir.clone(), hash).unwrap();
        let tampered_err = reloaded.discover_models(&cred).await.unwrap_err();
        assert!(tampered_err.contains("ERR_PLUGIN_HASH_MISMATCH"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T3.2：daemon 进程池复用同一进程、按 id 多路复用，空闲超时后回收并按需重启。
    #[tokio::test]
    async fn daemon_pool_reuses_multiplexes_and_reaps_idle_process() {
        if !has_node() {
            return;
        }
        set_daemon_idle_timeout_for_test(Duration::from_millis(200));
        let dir = std::env::temp_dir().join(format!("qwitch_daemon_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let counter_name = format!("qwitch_daemon_starts_{}.txt", Uuid::new_v4());
        let counter_path = std::env::temp_dir().join(&counter_name);
        let script = r#"
import readline from 'node:readline';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
const counter = path.join(os.tmpdir(), process.argv[2]);
fs.appendFileSync(counter, 'start\n');
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  const req = JSON.parse(line);
  if (req.method === 'abort') return;
  const id = req.id;
  setTimeout(() => {
    process.stdout.write(JSON.stringify({ id, event: 'head', status: 200, headers: { 'content-type': 'application/json' } }) + '\n');
    process.stdout.write(JSON.stringify({ id, event: 'chunk', dataBase64: Buffer.from('ok').toString('base64') }) + '\n');
    process.stdout.write(JSON.stringify({ id, event: 'done' }) + '\n');
  }, 10);
});
"#;
        std::fs::write(dir.join("daemon.mjs"), script).unwrap();
        let manifest = PluginManifest {
            schema_version: 2,
            min_qwitch_version: None,
            reasoning_efforts: None,
            id: "daemon_pool_test".into(),
            name: "Daemon Test".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Egress,
            transport: PluginTransport::Subprocess,
            platforms: Vec::new(),
            brand: PluginBrand::default(),
            entry: Some(PluginEntry {
                command: "node".into(),
                args: vec!["daemon.mjs".into(), counter_name.clone()],
                mode: PluginEntryMode::Daemon,
                timeout_ms: 10_000,
            }),
            egress_profile: None,
            ingress_profile: None,
        };
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let hash = adapter_content_hash(&dir).unwrap();
        let pool_key = format!("daemon_pool_test:{hash}");
        let host = SubprocessPluginHost::new(manifest, dir.clone(), hash).unwrap();
        let cred = dummy_cred("daemon_pool_test");
        let starts = || {
            std::fs::read_to_string(&counter_path)
                .unwrap_or_default()
                .lines()
                .count()
        };

        let (status, body) = host
            .daemon_call_buffered(
                &cred,
                WireProtocolKind::OpenaiChat,
                "m",
                &json!({"input":"hi"}),
                false,
                None,
            )
            .await
            .unwrap();
        assert_eq!((status, body.as_str()), (200, "ok"));
        assert_eq!(starts(), 1, "首次调用应启动一个 daemon");

        // 并发两次调用应复用同一进程，并按 id 分发各自响应。
        let body_a = json!({"input":"a"});
        let body_b = json!({"input":"b"});
        let (a, b) = tokio::join!(
            host.daemon_call_buffered(
                &cred,
                WireProtocolKind::OpenaiChat,
                "m",
                &body_a,
                false,
                None
            ),
            host.daemon_call_buffered(
                &cred,
                WireProtocolKind::OpenaiChat,
                "m",
                &body_b,
                false,
                None
            ),
        );
        assert_eq!(a.unwrap().1, "ok");
        assert_eq!(b.unwrap().1, "ok");
        assert_eq!(starts(), 1, "并发调用不得重复启动进程");

        // 超过空闲阈值后进程应被回收；下一次调用重新拉起。
        tokio::time::sleep(Duration::from_millis(350)).await;
        let (status, body) = host
            .daemon_call_buffered(
                &cred,
                WireProtocolKind::OpenaiChat,
                "m",
                &json!({"input":"again"}),
                false,
                None,
            )
            .await
            .unwrap();
        assert_eq!((status, body.as_str()), (200, "ok"));
        assert_eq!(starts(), 2, "空闲回收后应重新启动 daemon");

        // 空闲后池条目本身也应被移除，避免升级/卸载留下永不释放的 reaper 任务。
        tokio::time::sleep(Duration::from_millis(900)).await;
        assert!(
            !daemon_pools()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&pool_key),
            "空闲 daemon 池应从全局表移除"
        );

        let _ = std::fs::remove_file(&counter_path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T3.5：外部 subprocess 插件通过 `ToolAdapter` 全方法 RPC 完成
    /// 导入 / 解析令牌 / 查额 / 签到 / 刷新 / 冷切（备份→写回→回滚）。
    #[tokio::test]
    async fn tool_adapter_imports_queries_claims_and_cold_switches() {
        if !has_node() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("qwitch_account_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  const id = req.id;
  const reply = (result) => {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, result }) + '\n');
    process.exit(0);
  };
  const reject = (code, message) => {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, error: { code, message } }) + '\n');
    process.exit(0);
  };
  const cred = (uid, token) => ({
    tool_id: 'acct_sub_test',
    uid,
    display_name: null,
    display_email: null,
    payload: {
      kind: 'token',
      access_token: token,
      refresh_token: null,
      expires_at: null,
      extra: {}
    }
  });
  switch (req.method) {
    case 'account.importLocal':
      return reply(cred('u-import', 'tok_import'));
    case 'account.parseToken':
      return reply(cred('u-parse', req.params.rawInput));
    case 'account.inspectQuota':
      return reply({
        planName: 'Pro',
        claimStatus: 'available',
        buckets: [],
        fetchedAt: '2026-12-04T00:00:00Z'
      });
    case 'account.claimDaily':
      if (!req.params.idempotencyKey) return reject('invalid_input', 'missing idempotencyKey');
      return reply({ claimed: true, rewardSummary: 'ok', updatedQuota: null });
    case 'account.refresh':
      return reply(cred('u-refreshed', req.params.force ? 'tok_forced' : 'tok_refreshed'));
    case 'account.fetchProfile':
      return reply({ name: 'New Name', email: 'a@b.c' });
    case 'account.applySession':
      return reply({ ok: true });
    case 'account.backupSession':
      return reply({ files: { 'session.json': 'orig' } });
    case 'account.restoreSession':
      if (!req.params.backup || req.params.backup.files['session.json'] !== 'orig') {
        return reject('internal', 'backup missing');
      }
      return reply({ ok: true });
    default:
      return reject('unsupported_capability', 'unsupported method');
  }
});
"#;
        std::fs::write(dir.join("account.mjs"), script).unwrap();
        let manifest = PluginManifest {
            schema_version: 2,
            min_qwitch_version: None,
            reasoning_efforts: None,
            id: "acct_sub_test".into(),
            name: "Account Test".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Egress,
            transport: PluginTransport::Subprocess,
            platforms: Vec::new(),
            brand: PluginBrand::default(),
            entry: Some(PluginEntry {
                command: "node".into(),
                args: vec!["account.mjs".into()],
                mode: PluginEntryMode::Oneshot,
                timeout_ms: 10_000,
            }),
            egress_profile: Some(EgressProfile {
                auth_methods: vec![AuthMethod::LocalImport, AuthMethod::TokenPaste],
                account_capabilities: EgressAccountCapabilities {
                    supports_quota_query: true,
                    supports_daily_claim: true,
                    supports_client_switch: true,
                    ..Default::default()
                },
                ..Default::default()
            }),
            ingress_profile: None,
        };
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        let hash = adapter_content_hash(&dir).unwrap();
        let adapter: Arc<dyn ToolAdapter> =
            Arc::new(SubprocessPluginHost::new(manifest, dir.clone(), hash).unwrap());
        let platform = crate::platform::NativePlatformHost;
        let cred = dummy_cred("acct_sub_test");

        // 清单派生的能力必须如实反映外部插件声明。
        assert_eq!(adapter.manifest().id, "acct_sub_test");
        assert!(!adapter.manifest().is_builtin);
        assert!(adapter.manifest().capabilities.supports_quota_query);
        assert!(adapter.manifest().capabilities.supports_daily_claim);
        assert!(adapter.manifest().capabilities.supports_client_switch);
        assert_eq!(adapter.manifest().capabilities.auth_methods.len(), 2);

        let imported = adapter.import_from_local(&platform).await.unwrap();
        assert_eq!(imported.uid, "u-import");

        let parsed = adapter.parse_manual_token("raw-token").await.unwrap();
        assert_eq!(parsed.uid, "u-parse");
        assert!(matches!(
            parsed.payload,
            CredentialPayload::Token {
                ref access_token,
                ..
            } if access_token == "raw-token"
        ));

        let quota = adapter.inspect_quota(&cred).await.unwrap();
        assert_eq!(quota.plan_name.as_deref(), Some("Pro"));

        let claim = adapter.claim_daily(&cred, Some(&quota)).await.unwrap();
        assert!(claim.claimed);

        let refreshed = adapter.refresh_credential(&cred).await.unwrap().unwrap();
        assert_eq!(refreshed.uid, "u-refreshed");
        let forced = adapter
            .force_refresh_credential(&cred)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(
            forced.payload,
            CredentialPayload::Token {
                ref access_token,
                ..
            } if access_token == "tok_forced"
        ));

        let profile = adapter.fetch_account_profile(&cred).await.unwrap();
        assert_eq!(profile.0.as_deref(), Some("New Name"));
        assert_eq!(profile.1.as_deref(), Some("a@b.c"));

        // 冷切：备份句柄由插件自管，内核只在回滚时原样回传。
        let backup = adapter.backup_session(&platform).await.unwrap();
        assert!(backup.opaque_payload().is_some());
        adapter.apply_session(&platform, &cred).await.unwrap();
        adapter.restore_session(&platform, &backup).await.unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jsonrpc_error_and_safe_header_forwarding_work() {
        let boom = ["ERR", "UPSTREAM", "BOOM"].join("_");
        let frame = json!({
            "jsonrpc": "2.0",
            "id": "1",
            "error": { "code": -32000, "message": boom }
        });
        assert_eq!(
            jsonrpc_error_message(&frame, "fallback").as_deref(),
            Some(boom.as_str())
        );
        assert!(jsonrpc_error_message(&json!({ "event": "done" }), "fallback").is_none());

        let mut headers = HashMap::new();
        headers.insert("retry-after".into(), "42".into());
        headers.insert("x-request-id".into(), "req-1".into());
        headers.insert("x-ratelimit-remaining".into(), "0".into());
        headers.insert("set-cookie".into(), "secret=1".into());
        let resp = forward_safe_response_headers(http::Response::builder().status(429), &headers)
            .body(())
            .unwrap();
        assert_eq!(resp.headers().get("retry-after").unwrap(), "42");
        assert_eq!(resp.headers().get("x-request-id").unwrap(), "req-1");
        assert_eq!(resp.headers().get("x-ratelimit-remaining").unwrap(), "0");
        assert!(resp.headers().get("set-cookie").is_none());
    }

    #[tokio::test]
    async fn daemon_queued_bytes_subtracts_exact_pushed_frame_len() {
        let (tx, rx) = mpsc::channel(4);
        let queued = Arc::new(AtomicUsize::new(0));
        let overflowed = Arc::new(AtomicBool::new(false));
        let mut child = tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .spawn()
            .unwrap();
        let (stdin_tx, _stdin_rx) = mpsc::unbounded_channel();
        let process = Arc::new(DaemonProcess {
            stdin_tx,
            pending: Arc::new(std::sync::Mutex::new(HashMap::new())),
            in_flight: Arc::new(AtomicUsize::new(1)),
            last_used: Arc::new(std::sync::Mutex::new(Instant::now())),
            dead: Arc::new(AtomicBool::new(true)),
            child: Arc::new(AsyncMutex::new({
                let _ = child.wait().await;
                tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "true" })
                    .spawn()
                    .unwrap()
            })),
        });
        let mut call = DaemonCall {
            id: "1".into(),
            rx,
            overflowed,
            queued_bytes: Arc::clone(&queued),
            process,
            permit: None,
            finished: true,
        };
        // 模拟带大量缩进/空白的 pretty-print JSON 帧（原长度远大于 compact 序列化长度）
        let raw_len = 512usize;
        queued.store(raw_len, Ordering::SeqCst);
        tx.send((json!({ "event": "chunk" }), raw_len))
            .await
            .unwrap();
        let _ = call.next_frame(Duration::from_secs(1)).await.unwrap();
        assert_eq!(queued.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn account_refresh_maps_unsupported_capability_to_ok_none() {
        if !has_node() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("qwitch_refresh_unsup_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = r#"
import readline from 'node:readline';
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.once('line', (line) => {
  const req = JSON.parse(line);
  process.stdout.write(JSON.stringify({
    jsonrpc: '2.0',
    id: req.id,
    error: { code: 'unsupported_capability', message: 'not supported' }
  }) + '\n');
});
"#;
        std::fs::write(dir.join("p.mjs"), script).unwrap();
        let manifest = PluginManifest {
            schema_version: 2,
            min_qwitch_version: None,
            reasoning_efforts: None,
            id: "refresh_unsup_test".into(),
            name: "Refresh Unsup".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Egress,
            transport: PluginTransport::Subprocess,
            platforms: Vec::new(),
            brand: PluginBrand::default(),
            entry: Some(PluginEntry {
                command: "node".into(),
                args: vec!["p.mjs".into()],
                mode: PluginEntryMode::Oneshot,
                timeout_ms: 10_000,
            }),
            egress_profile: None,
            ingress_profile: None,
        };
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let hash = adapter_content_hash(&dir).unwrap();
        let host = SubprocessPluginHost::new(manifest, dir.clone(), hash).unwrap();
        let cred = dummy_cred("refresh_unsup_test");
        let res = host.account_refresh(&cred, false).await.unwrap();
        assert!(res.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
