use chrono::Utc;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tokio::sync::{Mutex, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

use crate::adapter::{AdapterError, ToolAdapter};
use crate::domain::{AccountStatus, ClaimStatus, UnifiedErrorCode};
use crate::storage::QwitchDatabase;

#[derive(Debug, Clone)]
pub struct JitterConfig {
    pub min_ms: u64,
    pub max_ms: u64,
}

impl Default for JitterConfig {
    fn default() -> Self {
        Self {
            min_ms: 1500,
            max_ms: 3500,
        }
    }
}

/// 批次进度摘要的结构化载荷（与 `summary_text` 并行下发）。
///
/// `kind` 是语言无关的阶段/终态标识，前端按词典渲染摘要行；
/// `summary_text` 保留中文成品串（旧前端 / tray / 历史兼容），新前端只在
/// 结构化 `summary` 缺失时才回退到它。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchSummary {
    /// initializing / switch_cooldown / cold_switch_prep / switching /
    /// restoring / claim_done / cold_switch_claim_done / refresh_done
    pub kind: String,
    /// switching 阶段的目标账号名（用户数据，非界面文案）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub succeeded: u32,
    #[serde(default)]
    pub skipped: u32,
    #[serde(default)]
    pub failed: u32,
    /// 因风控熔断中止的工具数（claim_done / refresh_done）。
    #[serde(default)]
    pub breaker_tools: u32,
    /// 因设备日额度限制跳过的账号数（claim 类终态）。
    #[serde(default)]
    pub device_limit_skipped: u32,
    /// 冷切失败的账号数（cold_switch_claim_done）。
    #[serde(default)]
    pub switch_failed: u32,
}

impl BatchSummary {
    /// 中间态（无计数）摘要。
    pub fn stage(kind: &str) -> Option<Self> {
        Some(Self {
            kind: kind.to_string(),
            label: None,
            succeeded: 0,
            skipped: 0,
            failed: 0,
            breaker_tools: 0,
            device_limit_skipped: 0,
            switch_failed: 0,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchProgressEvent {
    pub action: String, // "claim" | "refresh"
    pub running: bool,
    pub total: usize,
    pub completed: usize,
    pub current_label: Option<String>,
    pub phase: String, // "checking" | "claiming" | "jitter_wait" | "done"
    pub jitter_seconds: Option<f64>,
    pub summary_text: Option<String>,
    /// 结构化摘要（见 [`BatchSummary`]）；缺省时前端回退 `summary_text`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<BatchSummary>,
    /// 终态归类，由后端权威给出（前端不再靠正则解析摘要文案）。
    /// 非终态事件为 None，序列化时省略该字段。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<BatchOutcome>,
}

/// 批量任务的终态归类。
///
/// 之前这张判断完全落在前端：`batchOutcome()` 靠正则匹配摘要文案（且对 refresh 直接
/// 短路返回 success），真机路径又从不设置 outcome，导致"有账号失败甚至任务 panic，
/// 横幅仍是绿色成功"。归类口径属于后端业务判定，应由后端给出结果、前端只负责渲染。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BatchOutcome {
    Success,
    Failure,
    AllSkipped,
}

impl BatchOutcome {
    /// 有失败/熔断/切号失败 → Failure；一个都没成功但有跳过 → AllSkipped；其余 Success。
    pub fn classify(succeeded: usize, skipped: usize, failed: usize, other_failed: usize) -> Self {
        if failed > 0 || other_failed > 0 {
            Self::Failure
        } else if succeeded == 0 && skipped > 0 {
            Self::AllSkipped
        } else {
            Self::Success
        }
    }
}

pub trait SchedulerEventSink: Send + Sync {
    fn emit_batch_progress(&self, event: BatchProgressEvent);
    fn emit_account_updated(&self, account_id: &str);
    fn emit_logs_updated(&self);
}

impl SchedulerEventSink for AppHandle {
    fn emit_batch_progress(&self, event: BatchProgressEvent) {
        let _ = self.emit("qwitch://batch-progress", event);
    }

    fn emit_account_updated(&self, account_id: &str) {
        let _ = self.emit("qwitch://account-updated", account_id);
    }

    fn emit_logs_updated(&self) {
        let _ = self.emit("qwitch://logs-updated", ());
    }
}

/// 桌面端冷切号能力抽象。
///
/// 供「签到写接口绑定桌面端当前登录账号」的工具做多账号串行冷切领取（切到账号 →
/// 领取 → 下一个）。批处理引擎通过本 trait 调用宿主提供的真实切号实现
/// （`commands::switch::perform_switch_core`），从而自身不依赖 Tauri `AppHandle`，
/// 可用测试替身完整回放编排逻辑。
///
/// 注意：豆包已改为卡片手动两级领取（`claim_requires_client_switch = false`），
/// 内置工具当前都不会再进入这条冷切批量路径，本引擎只对声明需要冷切的
/// 外部插件生效。
#[async_trait::async_trait]
pub trait ClientSwitcher: Send + Sync {
    /// 把本机桌面客户端切到目标账号（关→备份→写会话→拉起→存活确认→落盘活跃）。
    async fn switch_to(&self, account_id: &str) -> Result<(), String>;

    /// 读取当前本机桌面端"使用中"账号在库中的 account_id（用于冷切前判断是否需要真正切换）。
    fn current_active_account_id(&self, tool_id: &str) -> Option<String>;

    /// 切号哨兵当前是否被占用。冷切批次的重试间隔里复查，避免与用户手动切号
    /// 交叠：批量冷切走的是同一哨兵，但用户在重试窗口内手动切号会真值翻转。
    fn switching_busy(&self) -> bool {
        false
    }
}

/// 同一工具连续出现网络/服务端错误（5xx、超时、连接失败）达到该次数后，
/// 本批次熔断该工具剩余账号。
///
/// 动机：`map_http_status` 把 5xx 映射为 `NetworkError`，而熔断只对
/// `RiskTriggered | RateLimited` 生效，因此平台 500 会让调度器逐个账号继续打，
/// 既无退避也放大了失败面。连续阈值能在「偶发抖动」与「平台整体不可用」之间区分。
const CONSECUTIVE_NETWORK_ERROR_BREAKER: u32 = 3;

pub struct ExclusiveQueueGuard {
    _backup_write: OwnedRwLockWriteGuard<()>,
}

pub struct BatchQueueGuard {
    _backup_read: OwnedRwLockReadGuard<()>,
    _batch: OwnedMutexGuard<()>,
}

pub struct ToolQueueGuard {
    _backup_read: OwnedRwLockReadGuard<()>,
    _tool: OwnedMutexGuard<()>,
}

pub struct AntiRiskScheduler {
    backup_gate: Arc<RwLock<()>>,
    batch_lock: Arc<Mutex<()>>,
    tool_locks: std::sync::Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// 与网关共享的按账号凭据刷新单飞锁（lib.rs 启动时注入；测试构造保持 None）。
    /// 批量签到/查额在刷新凭据前必须持有它：轮换型 refreshToken（如 MiniMax/码道）
    /// 被两个路径并发消费时，后到者收 invalid_grant，账号会被误标为过期并冻结。
    refresh_gate: std::sync::OnceLock<Arc<crate::gateway::GatewayRuntime>>,
}

pub(crate) fn device_claim_marker_key(tool_id: &str, device_key: &str) -> String {
    format!("daily_claim_device_limit:{tool_id}:{device_key}")
}

pub(crate) fn device_claim_limit_used_today(db: &QwitchDatabase, marker_key: &str) -> bool {
    db.get_setting(marker_key)
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str::<String>(&json).ok())
        .is_some_and(|claimed_at| crate::storage::is_today_cst(&claimed_at))
}

fn remember_device_claim_limit(db: &QwitchDatabase, marker_key: &str) {
    if let Ok(value_json) = serde_json::to_string(&Utc::now().to_rfc3339()) {
        let _ = db.set_setting(marker_key, &value_json);
    }
}

/// 冷切批量领取的「不可领取」前置判定：返回 Some(原因) 表示该账号应跳过。
///
/// `text` 是中文成品（落 `message_sanitized`，保留检索与回落来源）；
/// `key` 是结构化渲染键（前端按语种渲染，见 src/domain/logText.ts）。
///
/// 缺本机快照的拦截不在此处：它只对「需要冷切」的账号有意义，而是否需要冷切
/// 由调用方结合 already_active 判断（在登账号无需快照即可领取）。
struct ClaimSkipReason {
    code: &'static str,
    key: &'static str,
}

fn claim_switch_skip_reason(summary: &crate::domain::AccountSummary) -> Option<ClaimSkipReason> {
    if summary.status != AccountStatus::Active {
        return Some(ClaimSkipReason {
            code: "ERR_SCHEDULER_SKIP_INACTIVE",
            key: "log.msg.claim.skippedInactive",
        });
    }
    if !summary.has_api_token {
        return Some(ClaimSkipReason {
            code: "ERR_SCHEDULER_SKIP_NOT_AUTHORIZED",
            key: "log.msg.claim.skippedNotAuthorized",
        });
    }
    None
}

/// 批次处理完成后，本机当前在登账号是否已不是原账号（需要切回）。
/// 若原账号本人也在本批次内被处理过，则同样需要切回。
fn switches_left_account(account_ids: &[String], restore_id: &str) -> bool {
    // 保守策略：只要发生过冷切（本批次非空）就尝试切回原账号，
    // 由 ClientSwitcher 内部对「已是目标账号」做幂等短路。
    !account_ids.is_empty() && !restore_id.is_empty()
}

/// 批量引擎运行在 async 上下文里；所有存储调用统一走阻塞池。
///
/// `QwitchDatabase` 内部是一把同步 `Mutex<Connection>`：批量的查额/签到与网关热路径
/// 共用同一把锁，若在 async 里直接同步调用，等锁的线程会占住 tokio worker，
/// 并发请求一多整个运行时（包括正在转发的 SSE 流）就会一起停摆。
/// 这里把每个存储调用包进 `spawn_blocking`（与 `gateway/db_blocking.rs` 同一规则）。
#[derive(Clone, Copy)]
struct AsyncDb<'a> {
    db: &'a Arc<QwitchDatabase>,
    refresh_gate: Option<&'a Arc<crate::gateway::GatewayRuntime>>,
}

impl<'a> AsyncDb<'a> {
    fn invalidate_routing_snapshot(&self) {
        if let Some(gate) = self.refresh_gate {
            gate.invalidate_routing_snapshot();
        }
    }
    async fn get_account_credential(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
    ) -> Result<
        (
            crate::domain::AccountSummary,
            crate::domain::CredentialEnvelope,
        ),
        String,
    > {
        let key = *master_key;
        let account_id = account_id.to_string();
        crate::storage::db_call(self.db, move |db| {
            db.get_account_credential(&key, &account_id)
        })
        .await
    }

    async fn get_account_summary(
        &self,
        account_id: &str,
    ) -> Result<crate::domain::AccountSummary, String> {
        let account_id = account_id.to_string();
        crate::storage::db_call(self.db, move |db| db.get_account_summary(&account_id)).await
    }

    async fn get_active_account_id(&self, tool_id: &str) -> Result<Option<String>, String> {
        let tool_id = tool_id.to_string();
        crate::storage::db_call(self.db, move |db| db.get_active_account_id(&tool_id)).await
    }

    async fn bind_account_credential(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
        label_override: Option<&str>,
        incoming: &crate::domain::CredentialEnvelope,
    ) -> Result<crate::domain::AccountSummary, String> {
        let key = *master_key;
        let account_id = account_id.to_string();
        let label_override = label_override.map(str::to_string);
        let incoming = incoming.clone();
        let res = crate::storage::db_call(self.db, move |db| {
            db.bind_account_credential(&key, &account_id, label_override.as_deref(), &incoming)
        })
        .await;
        if res.is_ok() {
            self.invalidate_routing_snapshot();
        }
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn append_action_log_keyed(
        &self,
        account_id: Option<&str>,
        tool_id: &str,
        action_type: &str,
        result_status: &str,
        error_code: Option<&UnifiedErrorCode>,
        message_sanitized: &str,
        message_key: Option<&str>,
        message_params: Option<&str>,
    ) -> Result<(), String> {
        let account_id = account_id.map(str::to_string);
        let tool_id = tool_id.to_string();
        let action_type = action_type.to_string();
        let result_status = result_status.to_string();
        let error_code = error_code.cloned();
        let message_sanitized = message_sanitized.to_string();
        let message_key = message_key.map(str::to_string);
        let message_params = message_params.map(str::to_string);
        crate::storage::db_call(self.db, move |db| {
            db.append_action_log_keyed(
                account_id.as_deref(),
                &tool_id,
                &action_type,
                &result_status,
                error_code.as_ref(),
                &message_sanitized,
                message_key.as_deref(),
                message_params.as_deref(),
            )
        })
        .await
    }

    async fn save_quota_snapshot(
        &self,
        account_id: &str,
        snapshot: &crate::domain::QuotaSnapshot,
    ) -> Result<(), String> {
        let account_id = account_id.to_string();
        let snapshot = snapshot.clone();
        crate::storage::db_call(self.db, move |db| {
            db.save_quota_snapshot(&account_id, &snapshot)
        })
        .await
    }

    async fn mark_account_claimed(&self, account_id: &str, claimed_at: &str) -> Result<(), String> {
        let account_id = account_id.to_string();
        let claimed_at = claimed_at.to_string();
        crate::storage::db_call(self.db, move |db| {
            db.mark_account_claimed(&account_id, &claimed_at)
        })
        .await
    }

    async fn sync_account_profile(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
        display_name: Option<&str>,
        display_email: Option<&str>,
    ) -> Result<bool, String> {
        let key = *master_key;
        let account_id = account_id.to_string();
        let display_name = display_name.map(str::to_string);
        let display_email = display_email.map(str::to_string);
        crate::storage::db_call(self.db, move |db| {
            db.sync_account_profile(
                &key,
                &account_id,
                display_name.as_deref(),
                display_email.as_deref(),
            )
        })
        .await
    }

    /// 迁移冻结中（导出/导入期间，后台批次需立即停手）。
    async fn is_migration_frozen(&self) -> bool {
        crate::storage::db_call(self.db, |db| {
            Ok::<_, String>(crate::commands::is_migration_frozen(db))
        })
        .await
        .unwrap_or(true)
    }

    async fn authorize_external_write(
        &self,
        account_id: Option<&str>,
        tool_id: &str,
        source: crate::plugins::manifest::PluginSource,
        capability: crate::plugins::PluginCapability,
    ) -> Result<(), (UnifiedErrorCode, String)> {
        let account_id = account_id.map(str::to_string);
        let tool_id = tool_id.to_string();
        crate::storage::db_call(self.db, move |db| {
            Ok::<_, String>(crate::plugins::authorize_external_write(
                db,
                account_id.as_deref(),
                &tool_id,
                source,
                capability,
            ))
        })
        .await
        .unwrap_or_else(|e| Err((UnifiedErrorCode::InternalError, e)))
    }

    /// 设备级每日额度的持久化标记是否今日已用过。
    async fn device_claim_limit_used_today(&self, marker_key: &str) -> bool {
        let key = marker_key.to_string();
        crate::storage::db_call(self.db, move |db| {
            Ok::<_, String>(device_claim_limit_used_today(db, &key))
        })
        .await
        .unwrap_or(false)
    }

    async fn remember_device_claim_limit(&self, marker_key: &str) {
        let key = marker_key.to_string();
        let _ = crate::storage::db_call(self.db, move |db| {
            remember_device_claim_limit(db, &key);
            Ok::<_, String>(())
        })
        .await;
    }

    async fn handle_adapter_failure(
        &self,
        account_id: &str,
        tool_id: &str,
        label: &str,
        action_type: &str,
        err: crate::adapter::AdapterError,
    ) -> UnifiedErrorCode {
        let account_id = account_id.to_string();
        let tool_id = tool_id.to_string();
        let label = label.to_string();
        let action_type = action_type.to_string();
        let code = crate::storage::db_call(self.db, move |db| {
            Ok::<_, String>(handle_adapter_failure(
                db,
                &account_id,
                &tool_id,
                &label,
                &action_type,
                err,
            ))
        })
        .await
        .unwrap_or(UnifiedErrorCode::InternalError);
        if matches!(
            code,
            UnifiedErrorCode::AuthExpired
                | UnifiedErrorCode::RiskTriggered
                | UnifiedErrorCode::RateLimited
        ) {
            self.invalidate_routing_snapshot();
        }
        code
    }
}

impl AntiRiskScheduler {
    pub fn new() -> Self {
        Self {
            backup_gate: Arc::new(RwLock::new(())),
            batch_lock: Arc::new(Mutex::new(())),
            tool_locks: std::sync::Mutex::new(HashMap::new()),
            refresh_gate: std::sync::OnceLock::new(),
        }
    }

    /// 注入与网关共享的凭据刷新单飞锁（生产启动时调用；测试可不注入）。
    pub fn set_refresh_gate(&self, gate: Arc<crate::gateway::GatewayRuntime>) {
        let _ = self.refresh_gate.set(gate);
    }

    fn tool_lock(&self, tool_id: &str) -> Arc<Mutex<()>> {
        let mut map = self.tool_locks.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(
            map.entry(tool_id.to_string())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    /// 备份导出/导入独占闸门：等待所有在途工具操作与批量任务退出后独占。
    /// 锁序：`backup_gate` -> `batch_lock` -> `tool_lock(tool_id)` -> `backup_rwlock` -> `refresh_lock`。
    pub async fn acquire_exclusive_guard(&self) -> ExclusiveQueueGuard {
        let _backup_write = Arc::clone(&self.backup_gate).write_owned().await;
        ExclusiveQueueGuard { _backup_write }
    }

    /// 批量任务队列锁（非阻塞重入拒绝）：持有期间允许其他工具的单账号交互请求并发，
    /// 同工具操作由 `tool_lock(tool_id)` 串行化，备份导出/导入由 `backup_gate` 互斥。
    pub fn try_acquire_batch_guard(&self) -> Option<BatchQueueGuard> {
        let _backup_read = Arc::clone(&self.backup_gate).try_read_owned().ok()?;
        let _batch = Arc::clone(&self.batch_lock).try_lock_owned().ok()?;
        Some(BatchQueueGuard {
            _backup_read,
            _batch,
        })
    }

    /// 单工具阻塞队列锁：与同工具批量单账号执行、切号、导入补查串行，不阻塞跨工具操作。
    pub async fn acquire_tool_guard(&self, tool_id: &str) -> ToolQueueGuard {
        let _backup_read = Arc::clone(&self.backup_gate).read_owned().await;
        let _tool = self.tool_lock(tool_id).lock_owned().await;
        ToolQueueGuard {
            _backup_read,
            _tool,
        }
    }

    /// 单工具非阻塞队列锁（切号使用）：同工具或备份占用时立即返回 None。
    pub fn try_acquire_tool_guard(&self, tool_id: &str) -> Option<ToolQueueGuard> {
        let _backup_read = Arc::clone(&self.backup_gate).try_read_owned().ok()?;
        let _tool = self.tool_lock(tool_id).try_lock_owned().ok()?;
        Some(ToolQueueGuard {
            _backup_read,
            _tool,
        })
    }

    /// 查额遇 `AuthExpired` 时加单飞锁强刷一次凭据并重试（与 `commands/accounts.rs` 同口径），
    /// 避免 accessToken 提前失效时被后台批量查额/签到直接误标为 `Expired`。
    async fn inspect_quota_with_auth_retry(
        &self,
        db: &Arc<QwitchDatabase>,
        master_key: &[u8; 32],
        adapter: &Arc<dyn ToolAdapter>,
        summary: &crate::domain::AccountSummary,
        cred: &mut crate::domain::CredentialEnvelope,
        action_name: &str,
    ) -> Result<crate::domain::QuotaSnapshot, crate::adapter::AdapterError> {
        let adb = AsyncDb {
            db,
            refresh_gate: self.refresh_gate.get(),
        };
        match adapter.inspect_quota(cred).await {
            Err(
                orig_err @ crate::adapter::AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    ..
                },
            ) => {
                let refreshed_opt = {
                    if adb.is_migration_frozen().await {
                        return Err(orig_err);
                    }
                    let _backup_read_guard = match self
                        .refresh_gate
                        .get()
                        .and_then(|gate| gate.backup_rwlock())
                    {
                        Some(rw) => Some(rw.read().await),
                        None => None,
                    };
                    let refresh_gate_lock = self
                        .refresh_gate
                        .get()
                        .map(|gate| gate.refresh_lock_for(&summary.id));
                    let _refresh_gate_guard = match &refresh_gate_lock {
                        Some(lock) => Some(lock.lock().await),
                        None => None,
                    };
                    if adb.is_migration_frozen().await {
                        return Err(orig_err);
                    }
                    let latest_cred = adb
                        .get_account_credential(master_key, &summary.id)
                        .await
                        .map(|(_, latest)| latest)
                        .unwrap_or_else(|_| cred.clone());
                    // 拿锁期间若已有并发任务完成刷新（凭据变化），直接复用新凭据重试查额，
                    // 避免对轮换型 Refresh Token 发起第二次无效/有害刷新。
                    let already_refreshed = serde_json::to_value(&latest_cred).ok()
                        != serde_json::to_value(&*cred).ok();
                    if already_refreshed {
                        match adapter.inspect_quota(&latest_cred).await {
                            Ok(q) => {
                                *cred = latest_cred;
                                return Ok(q);
                            }
                            Err(AdapterError::Unified {
                                code: UnifiedErrorCode::AuthExpired,
                                ..
                            }) => {}
                            Err(retry_err) => return Err(retry_err),
                        }
                    }
                    match adapter.force_refresh_credential(&latest_cred).await {
                        Ok(Some(refreshed)) => {
                            if let Err(e) = adb
                                .bind_account_credential(master_key, &summary.id, None, &refreshed)
                                .await
                            {
                                let _ = adb
                                    .append_action_log_keyed(
                                        Some(&summary.id),
                                        &summary.tool_id,
                                        action_name,
                                        "failed",
                                        Some(&UnifiedErrorCode::InternalError),
                                        &format!(
                                            "ERR_SCHEDULER_REFRESH_PERSIST_FAILED|{} / {e}",
                                            summary.label
                                        ),
                                        Some("log.msg.refreshRebindFailed"),
                                        Some(&crate::storage::log_params(&[
                                            ("label", &summary.label),
                                            ("detail", &e.to_string()),
                                        ])),
                                    )
                                    .await;
                            }
                            Some(refreshed)
                        }
                        Ok(None) => return Err(orig_err),
                        Err(err) => return Err(err),
                    }
                };
                if let Some(refreshed) = refreshed_opt {
                    *cred = refreshed;
                }
                adapter.inspect_quota(cred).await
            }
            other => other,
        }
    }

    /// 调用方必须已持有 `BatchQueueGuard`（见 `try_acquire_batch_guard()`）
    pub async fn run_daily_claim_batch(
        &self,
        app: &AppHandle,
        db: &Arc<QwitchDatabase>,
        master_key: &[u8; 32],
        adapters: &HashMap<String, Arc<dyn ToolAdapter>>,
        account_ids: Vec<String>,
        jitter: JitterConfig,
    ) -> Result<(), String> {
        self.run_daily_claim_batch_with_sink(
            app,
            db,
            master_key,
            adapters,
            account_ids,
            jitter,
            (1200, 2600),
        )
        .await
    }

    /// 可注入事件接收端的每日领取批量引擎，供集成与行为回归测试调用
    #[allow(clippy::too_many_arguments)]
    pub async fn run_daily_claim_batch_with_sink<S: SchedulerEventSink + ?Sized>(
        &self,
        sink: &S,
        db: &Arc<QwitchDatabase>,
        master_key: &[u8; 32],
        adapters: &HashMap<String, Arc<dyn ToolAdapter>>,
        account_ids: Vec<String>,
        jitter: JitterConfig,
        cross_device_cooldown_ms: (u64, u64),
    ) -> Result<(), String> {
        let adb = AsyncDb {
            db,
            refresh_gate: self.refresh_gate.get(),
        };
        let total = account_ids.len();
        if total == 0 {
            return Ok(());
        }

        sink.emit_batch_progress(BatchProgressEvent {
            action: "claim".into(),
            running: true,
            total,
            completed: 0,
            current_label: None,
            phase: "checking".into(),
            jitter_seconds: None,
            summary_text: Some("ERR_SCHEDULER_INITIALIZING_QUEUE".into()),
            summary: BatchSummary::stage("initializing"),
            outcome: None,
        });

        let mut claimed_count: usize = 0;
        let mut skipped_count: usize = 0;
        let mut failed_count: usize = 0;
        let mut device_limit_skipped_count: usize = 0;
        // 跨设备节流：记录上一个处理过的设备作用域，切换设备身份时额外冷却
        let mut last_device_scope: Option<String> = None;
        // 工具级熔断：同一工具出现风控/限流后，中止该工具剩余账号
        let mut risk_broken_tools: HashMap<String, ()> = HashMap::new();
        // 连续网络/服务端错误计数（5xx、超时、连接失败），达阈值才熔断
        let mut consecutive_network_errors: HashMap<String, u32> = HashMap::new();
        // 设备级每日额度：收到成功回包或 9095 后，阻止本机对同设备继续发领取请求。
        let mut device_limit_reached: HashMap<String, ()> = HashMap::new();
        let mut aborted_frozen = false;
        let mut completed_count: usize = total;

        for (idx, account_id) in account_ids.iter().enumerate() {
            let (summary, cred) = match adb.get_account_credential(master_key, account_id).await {
                Ok(pair) => pair,
                Err(e) => {
                    failed_count += 1;
                    let (tid, acc_label) = match adb.get_account_summary(account_id).await {
                        Ok(s) => (s.tool_id, Some(s.label)),
                        Err(_) => ("unknown".to_string(), None),
                    };
                    let msg = match acc_label {
                        Some(lbl) => {
                            format!("ERR_SCHEDULER_CREDENTIAL_READ_FAILED_LABEL|{lbl} / {e}")
                        }
                        None => format!("ERR_SCHEDULER_CREDENTIAL_READ_FAILED|{e}"),
                    };
                    let _ = adb
                        .append_action_log_keyed(
                            Some(account_id),
                            &tid,
                            "claim",
                            "failed",
                            Some(&UnifiedErrorCode::InternalError),
                            &msg,
                            Some("log.msg.credentialReadFailed"),
                            Some(&crate::storage::log_params(&[("detail", &e.to_string())])),
                        )
                        .await;
                    sink.emit_account_updated(account_id);
                    continue;
                }
            };

            if summary.status != AccountStatus::Active {
                skipped_count += 1;
                continue;
            }

            // 停用的插件不再参与批量领取：停用是用户对外置插件的 kill-switch。
            if !crate::plugins::registry::global_is_plugin_enabled(&summary.tool_id) {
                skipped_count += 1;
                sink.emit_account_updated(&summary.id);
                continue;
            }

            if !summary.has_api_token {
                skipped_count += 1;
                let _ = adb
                    .append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "claim",
                        "skipped",
                        None,
                        &format!("ERR_SCHEDULER_SKIP_NOT_AUTHORIZED|{}", summary.label),
                        Some("log.msg.claim.skippedNotAuthorized"),
                        Some(&crate::storage::log_params(&[("label", &summary.label)])),
                    )
                    .await;
                sink.emit_account_updated(&summary.id);
                continue;
            }

            let Some(adapter) = adapters.get(&summary.tool_id) else {
                skipped_count += 1;
                continue;
            };

            if !adapter.manifest().capabilities.supports_daily_claim {
                skipped_count += 1;
                continue;
            }

            if risk_broken_tools.contains_key(&summary.tool_id) {
                skipped_count += 1;
                let _ = adb
                    .append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "claim",
                        "skipped",
                        None,
                        &format!("ERR_SCHEDULER_SKIP_RISK_BREAKER|{}", summary.label),
                        Some("log.msg.claim.skippedRiskBreaker"),
                        Some(&crate::storage::log_params(&[("label", &summary.label)])),
                    )
                    .await;
                continue;
            }

            // 请求前按需刷新 OAuth 凭据（如 MiniMax accessToken），避免过期后整批 401。
            // 必须与网关 401 刷新、20 分钟保活共用同一把按账号单飞锁（refresh_gate）：
            // 轮换型 refreshToken 被并发消费时后到者收 invalid_grant，账号会被误标过期。
            let mut cred = {
                if adb.is_migration_frozen().await {
                    aborted_frozen = true;
                    completed_count = idx;
                    break;
                }
                let _tool_guard = self.tool_lock(&summary.tool_id).lock_owned().await;
                let _backup_read_guard = match self
                    .refresh_gate
                    .get()
                    .and_then(|gate| gate.backup_rwlock())
                {
                    Some(rw) => Some(rw.read().await),
                    None => None,
                };
                let refresh_gate_lock = self
                    .refresh_gate
                    .get()
                    .map(|gate| gate.refresh_lock_for(&summary.id));
                let _refresh_gate_guard = match &refresh_gate_lock {
                    Some(lock) => Some(lock.lock().await),
                    None => None,
                };
                // 拿到 backup_rwlock.read() 与 refresh_lock 后再复查一次冻结态：
                // 等待锁期间若导出/导入已置位冻结，不得继续消费一次性 refresh_token。
                if adb.is_migration_frozen().await {
                    aborted_frozen = true;
                    completed_count = idx;
                    break;
                }
                // 拿锁后重读最新凭据，防止等锁期间保活/网关刚轮换过 refresh_token
                let cred = adb
                    .get_account_credential(master_key, &summary.id)
                    .await
                    .map(|(_, latest)| latest)
                    .unwrap_or_else(|_| cred.clone());
                match adapter.refresh_credential(&cred).await {
                    Ok(Some(updated)) => {
                        if let Err(e) = adb
                            .bind_account_credential(master_key, &summary.id, None, &updated)
                            .await
                        {
                            let _ = adb
                                .append_action_log_keyed(
                                    Some(&summary.id),
                                    &summary.tool_id,
                                    "claim",
                                    "failed",
                                    Some(&UnifiedErrorCode::InternalError),
                                    &format!(
                                        "ERR_SCHEDULER_REFRESH_PERSIST_FAILED|{} / {e}",
                                        summary.label
                                    ),
                                    Some("log.msg.refreshRebindFailed"),
                                    Some(&crate::storage::log_params(&[
                                        ("label", &summary.label),
                                        ("detail", &e.to_string()),
                                    ])),
                                )
                                .await;
                        }
                        updated
                    }
                    Ok(None) => cred,
                    Err(err) => {
                        failed_count += 1;
                        let code = adb
                            .handle_adapter_failure(
                                &summary.id,
                                &summary.tool_id,
                                &summary.label,
                                "claim",
                                err,
                            )
                            .await;
                        update_tool_breaker(
                            code,
                            &summary.tool_id,
                            &mut risk_broken_tools,
                            &mut consecutive_network_errors,
                        );
                        sink.emit_account_updated(&summary.id);
                        continue;
                    }
                }
            };

            let device_key = adapter.daily_claim_device_key_for(&cred);
            let device_scope = device_key
                .as_deref()
                .map(|key| format!("{}:{key}", summary.tool_id));
            let device_marker_key = device_key
                .as_deref()
                .map(|key| device_claim_marker_key(&summary.tool_id, key));
            let batch_device_limit = device_scope
                .as_deref()
                .is_some_and(|scope| device_limit_reached.contains_key(scope));
            let persisted_device_limit = if batch_device_limit {
                false
            } else {
                match device_marker_key.as_deref() {
                    Some(key) => adb.device_claim_limit_used_today(key).await,
                    None => false,
                }
            };
            if persisted_device_limit || batch_device_limit {
                if let Some(scope) = device_scope.as_ref() {
                    device_limit_reached.insert(scope.clone(), ());
                }
                skipped_count += 1;
                device_limit_skipped_count += 1;
                sink.emit_account_updated(&summary.id);
                continue;
            }

            // 同出口 IP 多设备节流：切换到不同设备身份时额外冷却，避免短时间内
            // 以多个 device_id 集中领取而被关联风控。
            if let (Some(prev), Some(cur)) = (last_device_scope.as_deref(), device_scope.as_deref())
            {
                if prev != cur {
                    let min_c = cross_device_cooldown_ms.0.min(cross_device_cooldown_ms.1);
                    let max_c = cross_device_cooldown_ms.1.max(min_c);
                    let extra_ms = if max_c == 0 {
                        0
                    } else {
                        rand::thread_rng().gen_range(min_c..=max_c)
                    };
                    sink.emit_batch_progress(BatchProgressEvent {
                        action: "claim".into(),
                        running: true,
                        total,
                        completed: idx,
                        current_label: Some(summary.label.clone()),
                        phase: "jitter_wait".into(),
                        jitter_seconds: Some((extra_ms as f64) / 1000.0),
                        summary_text: Some("ERR_SCHEDULER_SWITCHING_DEVICE_COOLDOWN".into()),
                        summary: BatchSummary::stage("switch_cooldown"),
                        outcome: None,
                    });
                    if extra_ms > 0 {
                        tokio::time::sleep(Duration::from_millis(extra_ms)).await;
                    }
                }
            }
            if let Some(cur) = device_scope.as_ref() {
                last_device_scope = Some(cur.clone());
            }

            sink.emit_batch_progress(BatchProgressEvent {
                action: "claim".into(),
                running: true,
                total,
                completed: idx,
                current_label: Some(summary.label.clone()),
                phase: "checking".into(),
                jitter_seconds: None,
                summary_text: None,
                summary: None,
                outcome: None,
            });

            {
                let _tool_guard = self.tool_lock(&summary.tool_id).lock_owned().await;

                // 1. 幂等前置校验：先查状态再决定是否领取（Fail-Closed）
                let quota = match self
                    .inspect_quota_with_auth_retry(
                        db, master_key, adapter, &summary, &mut cred, "claim",
                    )
                    .await
                {
                    Ok(q) => {
                        // 请求成功即打断该工具的连续失败链
                        reset_tool_breaker_counter(
                            &summary.tool_id,
                            &mut consecutive_network_errors,
                        );
                        let _ = adb.save_quota_snapshot(&summary.id, &q).await;
                        q
                    }
                    Err(err) => {
                        failed_count += 1;
                        let code = adb
                            .handle_adapter_failure(
                                &summary.id,
                                &summary.tool_id,
                                &summary.label,
                                "claim",
                                err,
                            )
                            .await;
                        update_tool_breaker(
                            code,
                            &summary.tool_id,
                            &mut risk_broken_tools,
                            &mut consecutive_network_errors,
                        );
                        sink.emit_account_updated(&summary.id);
                        continue;
                    }
                };

                match quota.claim_status {
                    ClaimStatus::Claimed => {
                        skipped_count += 1;
                        let _ = adb
                            .append_action_log_keyed(
                                Some(&summary.id),
                                &summary.tool_id,
                                "claim",
                                "skipped",
                                None,
                                &format!("ERR_SCHEDULER_SKIP_ALREADY_CLAIMED|{}", summary.label),
                                Some("log.msg.claim.skippedAlreadyClaimed"),
                                Some(&crate::storage::log_params(&[("label", &summary.label)])),
                            )
                            .await;
                    }
                    ClaimStatus::Unsupported => {
                        skipped_count += 1;
                        let _ = adb
                            .append_action_log_keyed(
                                Some(&summary.id),
                                &summary.tool_id,
                                "claim",
                                "skipped",
                                None,
                                &format!("ERR_SCHEDULER_SKIP_NO_ACTIVITY|{}", summary.label),
                                Some("log.msg.claim.skippedNoCampaign"),
                                Some(&crate::storage::log_params(&[("label", &summary.label)])),
                            )
                            .await;
                    }
                    ClaimStatus::Unknown => {
                        skipped_count += 1;
                        let _ = adb
                            .append_action_log_keyed(
                                Some(&summary.id),
                                &summary.tool_id,
                                "claim",
                                "skipped",
                                None,
                                &format!("ERR_SCHEDULER_SKIP_UNKNOWN_STATUS|{}", summary.label),
                                Some("log.msg.claim.skippedUnknownStatus"),
                                Some(&crate::storage::log_params(&[("label", &summary.label)])),
                            )
                            .await;
                    }
                    ClaimStatus::Available => {
                        sink.emit_batch_progress(BatchProgressEvent {
                            action: "claim".into(),
                            running: true,
                            total,
                            completed: idx,
                            current_label: Some(summary.label.clone()),
                            phase: "claiming".into(),
                            jitter_seconds: None,
                            summary_text: None,
                            summary: None,
                            outcome: None,
                        });

                        // 2. 执行手动领取（复用前置快照，避免适配器重复查状态）。
                        //    外部插件默认无签到权限，必须先显式授权。
                        let claim_result = match adb
                            .authorize_external_write(
                                Some(&summary.id),
                                &summary.tool_id,
                                crate::plugins::registry::plugin_source_for(&summary.tool_id),
                                crate::plugins::PluginCapability::DailyClaim,
                            )
                            .await
                        {
                            Ok(()) => adapter.claim_daily(&cred, Some(&quota)).await,
                            Err((code, message)) => Err(AdapterError::Unified { code, message }),
                        };
                        match claim_result {
                            Ok(res) => {
                                reset_tool_breaker_counter(
                                    &summary.tool_id,
                                    &mut consecutive_network_errors,
                                );
                                let is_confirmed_claimed = res
                                    .updated_quota
                                    .as_ref()
                                    .is_some_and(|q| q.claim_status == ClaimStatus::Claimed);
                                let had_updated_quota = res.updated_quota.is_some();
                                if let Some(updated_q) = res.updated_quota.as_ref() {
                                    let _ = adb.save_quota_snapshot(&summary.id, updated_q).await;
                                }
                                if res.claimed {
                                    claimed_count += 1;
                                    // 部分适配器的领取结果不带新额度快照：领取后立即补一次
                                    // 查额并落库，让卡片水位马上反映领取结果，而不是等下一次
                                    // 手动/自动刷新（用户感知「跟没领一样」的根源）。
                                    if !had_updated_quota
                                        && adapter.manifest().capabilities.supports_quota_query
                                    {
                                        if let Ok(snapshot) = adapter.inspect_quota(&cred).await {
                                            let _ = adb
                                                .save_quota_snapshot(&summary.id, &snapshot)
                                                .await;
                                        }
                                    }
                                    if let (Some(scope), Some(marker_key)) =
                                        (device_scope.as_ref(), device_marker_key.as_deref())
                                    {
                                        device_limit_reached.insert(scope.clone(), ());
                                        adb.remember_device_claim_limit(marker_key).await;
                                    }
                                    let _ = adb
                                        .mark_account_claimed(&summary.id, &Utc::now().to_rfc3339())
                                        .await;
                                    let (key, params) = claim_log_keying(&res, &summary);
                                    let _ = adb
                                        .append_action_log_keyed(
                                            Some(&summary.id),
                                            &summary.tool_id,
                                            "claim",
                                            "success",
                                            None,
                                            &format!(
                                                "{} ({}) {}",
                                                summary.label,
                                                summary.uid_masked,
                                                res.reward_summary
                                            ),
                                            key,
                                            params.as_deref(),
                                        )
                                        .await;
                                } else {
                                    skipped_count += 1;
                                    if is_confirmed_claimed
                                        && !summary
                                            .last_claimed_at
                                            .as_deref()
                                            .is_some_and(crate::storage::is_today_cst)
                                    {
                                        let _ = adb
                                            .mark_account_claimed(
                                                &summary.id,
                                                &Utc::now().to_rfc3339(),
                                            )
                                            .await;
                                    }
                                    let (key, params) = claim_log_keying(&res, &summary);
                                    let _ = adb
                                        .append_action_log_keyed(
                                            Some(&summary.id),
                                            &summary.tool_id,
                                            "claim",
                                            "skipped",
                                            None,
                                            &format!("{} {}", summary.label, res.reward_summary),
                                            key,
                                            params.as_deref(),
                                        )
                                        .await;
                                }
                            }
                            Err(crate::adapter::AdapterError::Unified {
                                code: UnifiedErrorCode::DeviceDailyLimitReached,
                                message,
                            }) => {
                                skipped_count += 1;
                                device_limit_skipped_count += 1;
                                if let (Some(scope), Some(marker_key)) =
                                    (device_scope.as_ref(), device_marker_key.as_deref())
                                {
                                    device_limit_reached.insert(scope.clone(), ());
                                    adb.remember_device_claim_limit(marker_key).await;
                                }
                                let _ = adb
                                    .append_action_log_keyed(
                                        Some(&summary.id),
                                        &summary.tool_id,
                                        "claim",
                                        "skipped",
                                        Some(&UnifiedErrorCode::DeviceDailyLimitReached),
                                        &format!("{}：{message}", summary.label),
                                        Some("log.msg.claim.skippedDeviceDaily"),
                                        Some(&crate::storage::log_params(&[(
                                            "label",
                                            &summary.label,
                                        )])),
                                    )
                                    .await;
                            }
                            Err(err) => {
                                failed_count += 1;
                                let code = adb
                                    .handle_adapter_failure(
                                        &summary.id,
                                        &summary.tool_id,
                                        &summary.label,
                                        "claim",
                                        err,
                                    )
                                    .await;
                                update_tool_breaker(
                                    code,
                                    &summary.tool_id,
                                    &mut risk_broken_tools,
                                    &mut consecutive_network_errors,
                                );
                            }
                        }
                    }
                }
            }

            sink.emit_account_updated(&summary.id);

            // 3. 账号间随机抖动延迟（Jitter），避免突发流量
            if idx + 1 < total {
                let min = jitter.min_ms.min(jitter.max_ms);
                let max = jitter.max_ms.max(min);
                let wait_ms = if max == 0 {
                    0
                } else {
                    rand::thread_rng().gen_range(min..=max)
                };
                if wait_ms > 0 {
                    sink.emit_batch_progress(BatchProgressEvent {
                        action: "claim".into(),
                        running: true,
                        total,
                        completed: idx + 1,
                        current_label: None,
                        phase: "jitter_wait".into(),
                        jitter_seconds: Some((wait_ms as f64) / 1000.0),
                        summary_text: None,
                        summary: None,
                        outcome: None,
                    });
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
            }
        }

        let breaker_note = if risk_broken_tools.is_empty() {
            String::new()
        } else {
            format!("ERR_SCHEDULER_NOTE_BREAKER|{}", risk_broken_tools.len())
        };
        let device_limit_note = if device_limit_skipped_count == 0 {
            String::new()
        } else {
            format!("ERR_SCHEDULER_NOTE_DEVICE_LIMIT|{device_limit_skipped_count}")
        };
        let notes = [breaker_note, device_limit_note]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let detail = if notes.is_empty() {
            format!("{claimed_count} / {skipped_count} / {failed_count}")
        } else {
            format!("{claimed_count} / {skipped_count} / {failed_count} {notes}")
        };
        let summary_text = if aborted_frozen {
            format!("ERR_SCHEDULER_OPERATION_ABORTED|{detail}")
        } else {
            format!("ERR_SCHEDULER_CLAIM_DONE|{detail}")
        };
        let outcome = if aborted_frozen {
            BatchOutcome::Failure
        } else {
            BatchOutcome::classify(
                claimed_count,
                skipped_count,
                failed_count,
                risk_broken_tools.len(),
            )
        };
        sink.emit_batch_progress(BatchProgressEvent {
            action: "claim".into(),
            running: false,
            total,
            completed: completed_count,
            current_label: None,
            phase: "done".into(),
            jitter_seconds: None,
            summary_text: Some(summary_text),
            summary: Some(BatchSummary {
                kind: "claim_done".to_string(),
                label: None,
                succeeded: claimed_count as u32,
                skipped: skipped_count as u32,
                failed: failed_count as u32,
                breaker_tools: risk_broken_tools.len() as u32,
                device_limit_skipped: device_limit_skipped_count as u32,
                switch_failed: 0,
            }),
            outcome: Some(outcome),
        });
        sink.emit_logs_updated();

        Ok(())
    }

    /// 串行冷切批量领取（签到绑定桌面在登账号的工具）。
    ///
    /// 与 `run_daily_claim_batch_with_sink` 的纯网络循环不同：本引擎在领取前会先通过
    /// `switcher` 把本机桌面客户端切到目标账号，再调用 `claim_daily`（此时 `active_uid`
    /// 校验才会通过），逐账号串行执行、失败隔离，结束切回原始在登账号。
    ///
    /// 只有 `claim_requires_client_switch = true` 的工具会走这里；豆包已改为手动两级
    /// 领取（该标志为 false），因此内置工具当前都不进入本引擎，它只服务声明需要
    /// 冷切的外部插件。下方针对豆包写的 3s/6s 重试与设备级跳过也随之只对外部插件生效。
    /// 调用方必须已持有 `BatchQueueGuard`（见 `try_acquire_batch_guard()`），本函数内部**不再**获取批量队列锁，
    /// 但每个账号切换与领取期间会持有对应工具的 `tool_lock`，并在抖动睡眠前释放；每个账号切换时也会短暂持有切号哨兵（由 `switcher` 实现负责）。
    #[allow(clippy::too_many_arguments)]
    pub async fn run_daily_claim_switch_batch_with_sink<S, W>(
        &self,
        sink: &S,
        switcher: &W,
        db: &Arc<QwitchDatabase>,
        master_key: &[u8; 32],
        adapters: &HashMap<String, Arc<dyn ToolAdapter>>,
        account_ids: Vec<String>,
        jitter: JitterConfig,
    ) -> Result<(), String>
    where
        S: SchedulerEventSink + ?Sized,
        W: ClientSwitcher + ?Sized,
    {
        let adb = AsyncDb {
            db,
            refresh_gate: self.refresh_gate.get(),
        };
        let total = account_ids.len();
        if total == 0 {
            return Ok(());
        }

        // 记录批次开始前各工具本机在登账号，结束后逐一切回，避免把用户留在「批量临停账号」上。
        let mut original_active_by_tool: Vec<(String, String)> = Vec::new();
        let mut seen_tools: std::collections::HashSet<String> = std::collections::HashSet::new();
        for id in &account_ids {
            if let Ok(s) = adb.get_account_summary(id).await {
                if seen_tools.insert(s.tool_id.clone()) {
                    if let Ok(Some(active_id)) = adb.get_active_account_id(&s.tool_id).await {
                        original_active_by_tool.push((s.tool_id, active_id));
                    }
                }
            }
        }

        sink.emit_batch_progress(BatchProgressEvent {
            action: "claim".into(),
            running: true,
            total,
            completed: 0,
            current_label: None,
            phase: "checking".into(),
            jitter_seconds: None,
            summary_text: Some("ERR_SCHEDULER_PREPARING_COLD_SWITCH".into()),
            summary: BatchSummary::stage("cold_switch_prep"),
            outcome: None,
        });

        let mut claimed_count: usize = 0;
        let mut skipped_count: usize = 0;
        let mut failed_count: usize = 0;
        let mut device_limit_skipped_count: usize = 0;
        let mut switch_failed: Vec<String> = Vec::new();
        let mut risk_broken_tools: HashMap<String, ()> = HashMap::new();
        let mut consecutive_network_errors: HashMap<String, u32> = HashMap::new();
        let mut aborted_frozen = false;
        let mut completed_count: usize = total;

        for (idx, account_id) in account_ids.iter().enumerate() {
            if adb.is_migration_frozen().await {
                aborted_frozen = true;
                completed_count = idx;
                break;
            }
            let (summary, cred) = match adb.get_account_credential(master_key, account_id).await {
                Ok(pair) => pair,
                Err(e) => {
                    failed_count += 1;
                    let _ = adb
                        .append_action_log_keyed(
                            Some(account_id),
                            "unknown",
                            "claim",
                            "failed",
                            Some(&UnifiedErrorCode::InternalError),
                            &format!("ERR_SCHEDULER_CREDENTIAL_READ_FAILED|{e}"),
                            Some("log.msg.credentialReadFailed"),
                            Some(&crate::storage::log_params(&[("detail", &e.to_string())])),
                        )
                        .await;
                    sink.emit_account_updated(account_id);
                    continue;
                }
            };

            if !crate::plugins::registry::global_is_plugin_enabled(&summary.tool_id) {
                skipped_count += 1;
                sink.emit_account_updated(&summary.id);
                continue;
            }

            if risk_broken_tools.contains_key(&summary.tool_id) {
                skipped_count += 1;
                let _ = adb
                    .append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "claim",
                        "skipped",
                        None,
                        "ERR_SCHEDULER_SKIP_RISK_BREAKER_COLD_SWITCH",
                        Some("log.msg.claim.skippedRiskBreaker"),
                        Some(&crate::storage::log_params(&[("label", &summary.label)])),
                    )
                    .await;
                sink.emit_account_updated(&summary.id);
                continue;
            }
            // 若本机在登账号已是目标账号，跳过冷切，直接领取。
            // （必须在跳过判定之前计算：缺快照只拦「需要冷切」的账号，
            //   在登账号无需快照即可领取——旧顺序会把这种账号误跳过）
            let already_active = switcher
                .current_active_account_id(&summary.tool_id)
                .as_deref()
                == Some(summary.id.as_str());

            let skip = claim_switch_skip_reason(&summary).or({
                if !already_active && !summary.has_local_snapshot {
                    Some(ClaimSkipReason {
                        code: "ERR_SCHEDULER_SKIP_NO_SNAPSHOT",
                        key: "log.msg.claim.skippedNoSnapshot",
                    })
                } else {
                    None
                }
            });
            let adapter = adapters.get(&summary.tool_id);
            let (skip, adapter) = match (skip, adapter) {
                (Some(r), _) => (Some(r), adapter),
                (None, None) => (
                    Some(ClaimSkipReason {
                        code: "ERR_SCHEDULER_SKIP_NO_ADAPTER",
                        key: "log.msg.claim.skippedNoAdapter",
                    }),
                    None,
                ),
                (None, Some(a)) => (None, Some(a)),
            };
            let Some(adapter) = adapter else {
                skipped_count += 1;
                if let Some(r) = skip {
                    let _ = adb
                        .append_action_log_keyed(
                            Some(&summary.id),
                            &summary.tool_id,
                            "claim",
                            "skipped",
                            None,
                            &format!("{}|{}", r.code, summary.label),
                            Some(r.key),
                            Some(&crate::storage::log_params(&[("label", &summary.label)])),
                        )
                        .await;
                }
                sink.emit_account_updated(&summary.id);
                continue;
            };
            if let Some(r) = skip {
                skipped_count += 1;
                let _ = adb
                    .append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "claim",
                        "skipped",
                        None,
                        &format!("{}|{}", r.code, summary.label),
                        Some(r.key),
                        Some(&crate::storage::log_params(&[("label", &summary.label)])),
                    )
                    .await;
                sink.emit_account_updated(&summary.id);
                continue;
            }
            if !adapter.manifest().capabilities.supports_daily_claim {
                skipped_count += 1;
                sink.emit_account_updated(&summary.id);
                continue;
            }

            // 设备级每日额度：仅对「确实按设备限领」的工具生效（如 Trae CN）。
            // 豆包的 `daily_claim_device_key` 已返回 None（官方规则按账号每天一次），
            // 因此这里对豆包不产生任何设备级跳过。
            let device_marker_key = adapter
                .daily_claim_device_key_for(&cred)
                .as_deref()
                .map(|key| device_claim_marker_key(&summary.tool_id, key));
            let device_daily_used = match device_marker_key.as_deref() {
                Some(key) => adb.device_claim_limit_used_today(key).await,
                None => false,
            };
            if device_daily_used {
                skipped_count += 1;
                device_limit_skipped_count += 1;
                let _ = adb
                    .append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "claim",
                        "skipped",
                        None,
                        &format!("ERR_SCHEDULER_SKIP_DEVICE_LIMIT|{}", summary.label),
                        Some("log.msg.claim.skippedDeviceDaily"),
                        Some(&crate::storage::log_params(&[("label", &summary.label)])),
                    )
                    .await;
                sink.emit_account_updated(&summary.id);
                continue;
            }

            let _tool_guard = self.tool_lock(&summary.tool_id).lock_owned().await;

            if !already_active {
                sink.emit_batch_progress(BatchProgressEvent {
                    action: "claim".into(),
                    running: true,
                    total,
                    completed: idx,
                    current_label: Some(summary.label.clone()),
                    phase: "switching".into(),
                    jitter_seconds: None,
                    summary_text: Some(format!(
                        "ERR_SCHEDULER_SWITCHING_DESKTOP|{}",
                        summary.label
                    )),
                    summary: Some(BatchSummary {
                        kind: "switching".to_string(),
                        label: Some(summary.label.clone()),
                        succeeded: 0,
                        skipped: 0,
                        failed: 0,
                        breaker_tools: 0,
                        device_limit_skipped: 0,
                        switch_failed: 0,
                    }),
                    outcome: None,
                });
                if let Err(e) = switcher.switch_to(&summary.id).await {
                    failed_count += 1;
                    switch_failed.push(summary.label.clone());
                    let _ = adb
                        .append_action_log_keyed(
                            Some(&summary.id),
                            &summary.tool_id,
                            "claim",
                            "failed",
                            Some(&UnifiedErrorCode::InternalError),
                            &format!("ERR_SCHEDULER_COLD_SWITCH_FAILED|{} / {e}", summary.label),
                            Some("log.msg.claim.coldSwitchFailed"),
                            Some(&crate::storage::log_params(&[
                                ("label", &summary.label),
                                ("detail", &e.to_string()),
                            ])),
                        )
                        .await;
                    sink.emit_account_updated(&summary.id);
                    continue;
                }
            }

            sink.emit_batch_progress(BatchProgressEvent {
                action: "claim".into(),
                running: true,
                total,
                completed: idx,
                current_label: Some(summary.label.clone()),
                phase: "claiming".into(),
                jitter_seconds: None,
                summary_text: None,
                summary: None,
                outcome: None,
            });

            // 外部插件默认无签到权限：未授权时直接失败，且不进入冷切重试。
            let (mut claim_res, claim_authorized) = match adb
                .authorize_external_write(
                    Some(&summary.id),
                    &summary.tool_id,
                    crate::plugins::registry::plugin_source_for(&summary.tool_id),
                    crate::plugins::PluginCapability::DailyClaim,
                )
                .await
            {
                Ok(()) => (adapter.claim_daily(&cred, None).await, true),
                Err((code, message)) => (Err(AdapterError::Unified { code, message }), false),
            };
            // 刚冷切拉起的客户端，登录会话与活动数据就绪有滞后：
            // - Err(UnsupportedCapability)：写接口在客户端尚未完成「设备-账号」
            //   绑定切换就收到领取请求，带退避重试。
            // - Ok(claimed=false) 且提示「暂不支持每日签到」/「710010702」：可能是
            //   切号后活动数据未就绪的瞬时态，同样重查；「已签过」不重查。
            if claim_authorized && !already_active {
                // 冷切拉起后客户端要完成启动 + 登录同步（Cookie 可能轮换），
                // 每次重试都会经 claim_daily 重新读取实时 Cookie，窗口给足。
                for wait_ms in [3000u64, 6000u64] {
                    let needs_retry = match &claim_res {
                        Err(crate::adapter::AdapterError::Unified {
                            code: UnifiedErrorCode::UnsupportedCapability,
                            ..
                        }) => true,
                        Ok(result) if !result.claimed => matches!(
                            result.follow_up,
                            crate::adapter::ClaimFollowUp::NeedsClientSignIn
                                | crate::adapter::ClaimFollowUp::NotDelivered
                        ),
                        _ => false,
                    };
                    if !needs_retry {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    // 重试间隔内库可能被动过（备份导入会重写全部账号、用户可能手动
                    // 切号）：重试前复查迁移冻结与切号哨兵，命中则停止重试，避免
                    // 拿冻结前的旧凭据继续写。claim_daily 内部会重新读取实时 Cookie，
                    // 此处只放弃本轮重试。
                    if adb.is_migration_frozen().await || switcher.switching_busy() {
                        break;
                    }
                    claim_res = adapter.claim_daily(&cred, None).await;
                }
            }
            match claim_res {
                Ok(result) => {
                    reset_tool_breaker_counter(&summary.tool_id, &mut consecutive_network_errors);
                    if result.claimed {
                        claimed_count += 1;
                        let _ = adb
                            .mark_account_claimed(&summary.id, &Utc::now().to_rfc3339())
                            .await;
                        // 领取成功即占用本设备今日签到资格，剩余账号次日再试
                        if let Some(key) = device_marker_key.as_deref() {
                            adb.remember_device_claim_limit(key).await;
                        }
                        // 领取结果不带新额度快照时立即补查（同网络批量），卡片水位
                        // 马上反映领取结果
                        if result.updated_quota.is_none()
                            && adapter.manifest().capabilities.supports_quota_query
                        {
                            if let Ok(snapshot) = adapter.inspect_quota(&cred).await {
                                let _ = adb.save_quota_snapshot(&summary.id, &snapshot).await;
                            }
                        }
                    } else {
                        skipped_count += 1;
                        // 与网络批量对齐：上游幂等确认「今日已签」时补写签到标记，
                        // 否则卡片次日之前会一直显示「可领」。
                        let confirmed = result
                            .updated_quota
                            .as_ref()
                            .is_some_and(|q| q.claim_status == ClaimStatus::Claimed);
                        if confirmed
                            && !summary
                                .last_claimed_at
                                .as_deref()
                                .is_some_and(crate::storage::is_today_cst)
                        {
                            let _ = adb
                                .mark_account_claimed(&summary.id, &Utc::now().to_rfc3339())
                                .await;
                        }
                        // 710010702 不再写任何「当日拒绝」标记：它是 AGW 通用兜底码，
                        // 既可能是今天已签，也可能是账号资格/风控/请求时机问题。
                        // 用一次模糊失败把账号锁一整天，会把可重试的瞬时问题变成硬阻断。
                    }
                    let (key, params) = claim_log_keying(&result, &summary);
                    let _ = adb
                        .append_action_log_keyed(
                            Some(&summary.id),
                            &summary.tool_id,
                            "claim",
                            if result.claimed { "success" } else { "skipped" },
                            None,
                            &result.reward_summary,
                            key,
                            params.as_deref(),
                        )
                        .await;
                    if let Some(q) = result.updated_quota.as_ref() {
                        let _ = adb.save_quota_snapshot(&summary.id, q).await;
                    }
                    sink.emit_account_updated(&summary.id);
                }
                Err(crate::adapter::AdapterError::Unified {
                    code: UnifiedErrorCode::DeviceDailyLimitReached,
                    message,
                }) => {
                    skipped_count += 1;
                    device_limit_skipped_count += 1;
                    if let Some(key) = device_marker_key.as_deref() {
                        adb.remember_device_claim_limit(key).await;
                    }
                    let _ = adb
                        .append_action_log_keyed(
                            Some(&summary.id),
                            &summary.tool_id,
                            "claim",
                            "skipped",
                            Some(&UnifiedErrorCode::DeviceDailyLimitReached),
                            &format!("{}：{message}", summary.label),
                            Some("log.msg.claim.skippedDeviceDaily"),
                            Some(&crate::storage::log_params(&[("label", &summary.label)])),
                        )
                        .await;
                    sink.emit_account_updated(&summary.id);
                }
                Err(err) => {
                    failed_count += 1;
                    let crate::adapter::AdapterError::Unified { code, .. } = &err;
                    update_tool_breaker(
                        code.clone(),
                        &summary.tool_id,
                        &mut risk_broken_tools,
                        &mut consecutive_network_errors,
                    );
                    adb.handle_adapter_failure(
                        &summary.id,
                        &summary.tool_id,
                        &summary.label,
                        "claim",
                        err,
                    )
                    .await;
                    sink.emit_account_updated(&summary.id);
                }
            }

            drop(_tool_guard);

            // 账号间抖动，避免密集切号时序过于规律。
            if idx + 1 < total {
                let min_ms = jitter.min_ms;
                let max_ms = jitter.max_ms.max(min_ms);
                let wait_ms = if max_ms == 0 {
                    0
                } else {
                    rand::thread_rng().gen_range(min_ms..=max_ms)
                };
                if wait_ms > 0 {
                    sink.emit_batch_progress(BatchProgressEvent {
                        action: "claim".into(),
                        running: true,
                        total,
                        completed: idx + 1,
                        current_label: None,
                        phase: "jitter_wait".into(),
                        jitter_seconds: Some((wait_ms as f64) / 1000.0),
                        summary_text: None,
                        summary: None,
                        outcome: None,
                    });
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
            }
        }

        // 结束切回批次前在登账号（尽力而为，失败不影响已完成结果）。
        let mut restored_any = false;
        for (tool_id, restore_id) in &original_active_by_tool {
            let current_active = switcher.current_active_account_id(tool_id);
            let needs_restore = current_active.as_deref() != Some(restore_id.as_str())
                && switches_left_account(&account_ids, restore_id);
            if needs_restore {
                if !restored_any {
                    restored_any = true;
                    sink.emit_batch_progress(BatchProgressEvent {
                        action: "claim".into(),
                        running: true,
                        total,
                        completed: total,
                        current_label: None,
                        phase: "restoring".into(),
                        jitter_seconds: None,
                        summary_text: Some("ERR_SCHEDULER_RESTORING_DESKTOP".into()),
                        summary: BatchSummary::stage("restoring"),
                        outcome: None,
                    });
                }
                let _tool_guard = self.tool_lock(tool_id).lock_owned().await;
                if let Err(e) = switcher.switch_to(restore_id).await {
                    switch_failed.push(format!("{tool_id}:{restore_id}"));
                    let _ = adb
                        .append_action_log_keyed(
                            Some(restore_id),
                            tool_id,
                            "claim",
                            "failed",
                            Some(&UnifiedErrorCode::InternalError),
                            &format!("ERR_SCHEDULER_COLD_SWITCH_FAILED|{restore_id} / {e}"),
                            Some("log.msg.claim.coldSwitchFailed"),
                            Some(&crate::storage::log_params(&[
                                ("label", restore_id),
                                ("detail", &e.to_string()),
                            ])),
                        )
                        .await;
                }
            }
        }

        let switch_note = if switch_failed.is_empty() {
            String::new()
        } else {
            format!("ERR_SCHEDULER_NOTE_SWITCH_FAILED|{}", switch_failed.len())
        };
        let device_note = if device_limit_skipped_count > 0 {
            format!("ERR_SCHEDULER_NOTE_DEVICE_LIMIT|{device_limit_skipped_count}")
        } else {
            String::new()
        };
        let notes = [switch_note, device_note]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let detail = if notes.is_empty() {
            format!("{claimed_count} / {skipped_count} / {failed_count}")
        } else {
            format!("{claimed_count} / {skipped_count} / {failed_count} {notes}")
        };
        let summary_text = if aborted_frozen {
            format!("ERR_SCHEDULER_OPERATION_ABORTED|{detail}")
        } else {
            format!("ERR_SCHEDULER_COLD_SWITCH_CLAIM_DONE|{detail}")
        };
        let outcome = if aborted_frozen {
            BatchOutcome::Failure
        } else {
            BatchOutcome::classify(
                claimed_count,
                skipped_count,
                failed_count,
                switch_failed.len(),
            )
        };
        sink.emit_batch_progress(BatchProgressEvent {
            action: "claim".into(),
            running: false,
            total,
            completed: completed_count,
            current_label: None,
            phase: "done".into(),
            jitter_seconds: None,
            summary_text: Some(summary_text),
            summary: Some(BatchSummary {
                kind: "cold_switch_claim_done".to_string(),
                label: None,
                succeeded: claimed_count as u32,
                skipped: skipped_count as u32,
                failed: failed_count as u32,
                breaker_tools: risk_broken_tools.len() as u32,
                device_limit_skipped: device_limit_skipped_count as u32,
                switch_failed: switch_failed.len() as u32,
            }),
            // 冷切失败（切不过去 / 切不回）与异常一样，都意味着有账号没跑成
            outcome: Some(outcome),
        });
        sink.emit_logs_updated();
        Ok(())
    }

    /// 调用方必须已持有 `BatchQueueGuard`（见 `try_acquire_batch_guard()`）
    pub async fn run_quota_refresh_batch(
        &self,
        app: &AppHandle,
        db: &Arc<QwitchDatabase>,
        master_key: &[u8; 32],
        adapters: &HashMap<String, Arc<dyn ToolAdapter>>,
        account_ids: Vec<String>,
        jitter: JitterConfig,
    ) -> Result<(), String> {
        self.run_quota_refresh_batch_with_sink(app, db, master_key, adapters, account_ids, jitter)
            .await
    }

    /// 可注入事件接收端的批量查额引擎，供集成与行为回归测试调用
    pub async fn run_quota_refresh_batch_with_sink<S: SchedulerEventSink + ?Sized>(
        &self,
        sink: &S,
        db: &Arc<QwitchDatabase>,
        master_key: &[u8; 32],
        adapters: &HashMap<String, Arc<dyn ToolAdapter>>,
        account_ids: Vec<String>,
        jitter: JitterConfig,
    ) -> Result<(), String> {
        let adb = AsyncDb {
            db,
            refresh_gate: self.refresh_gate.get(),
        };
        let total = account_ids.len();
        if total == 0 {
            return Ok(());
        }

        sink.emit_batch_progress(BatchProgressEvent {
            action: "refresh".into(),
            running: true,
            total,
            completed: 0,
            current_label: None,
            phase: "checking".into(),
            jitter_seconds: None,
            summary_text: Some("ERR_SCHEDULER_INITIALIZING_QUEUE".into()),
            summary: BatchSummary::stage("initializing"),
            outcome: None,
        });

        let mut refreshed_count: usize = 0;
        let mut skipped_count: usize = 0;
        let mut failed_count: usize = 0;
        let mut risk_broken_tools: HashMap<String, ()> = HashMap::new();
        let mut consecutive_network_errors: HashMap<String, u32> = HashMap::new();
        let mut aborted_frozen = false;
        let mut completed_count: usize = total;

        for (idx, account_id) in account_ids.iter().enumerate() {
            let (summary, cred) = match adb.get_account_credential(master_key, account_id).await {
                Ok(pair) => pair,
                Err(e) => {
                    failed_count += 1;
                    let (tid, acc_label) = match adb.get_account_summary(account_id).await {
                        Ok(s) => (s.tool_id, Some(s.label)),
                        Err(_) => ("unknown".to_string(), None),
                    };
                    let msg = match acc_label {
                        Some(lbl) => {
                            format!("ERR_SCHEDULER_CREDENTIAL_READ_FAILED_LABEL|{lbl} / {e}")
                        }
                        None => format!("ERR_SCHEDULER_CREDENTIAL_READ_FAILED|{e}"),
                    };
                    let _ = adb
                        .append_action_log_keyed(
                            Some(account_id),
                            &tid,
                            "query",
                            "failed",
                            Some(&UnifiedErrorCode::InternalError),
                            &msg,
                            Some("log.msg.credentialReadFailed"),
                            Some(&crate::storage::log_params(&[("detail", &e.to_string())])),
                        )
                        .await;
                    sink.emit_account_updated(account_id);
                    continue;
                }
            };

            if summary.status != AccountStatus::Active || !summary.has_api_token {
                skipped_count += 1;
                continue;
            }

            // 停用的插件不再参与批量查额。
            if !crate::plugins::registry::global_is_plugin_enabled(&summary.tool_id) {
                skipped_count += 1;
                continue;
            }

            let Some(adapter) = adapters.get(&summary.tool_id) else {
                skipped_count += 1;
                continue;
            };

            if !adapter.manifest().capabilities.supports_quota_query {
                skipped_count += 1;
                continue;
            }

            if risk_broken_tools.contains_key(&summary.tool_id) {
                skipped_count += 1;
                let _ = adb
                    .append_action_log_keyed(
                        Some(&summary.id),
                        &summary.tool_id,
                        "query",
                        "skipped",
                        None,
                        &format!("ERR_SCHEDULER_SKIP_RISK_BREAKER|{}", summary.label),
                        Some("log.msg.claim.skippedRiskBreaker"),
                        Some(&crate::storage::log_params(&[("label", &summary.label)])),
                    )
                    .await;
                continue;
            }

            // 请求前按需刷新 OAuth 凭据（如 MiniMax accessToken）。
            // 同 claim 批量：与网关 401 刷新、保活循环共用按账号单飞锁（refresh_gate），
            // 防止轮换型 refreshToken 被并发双消费导致账号误标过期。
            let _tool_guard = self.tool_lock(&summary.tool_id).lock_owned().await;
            let mut cred = {
                if adb.is_migration_frozen().await {
                    aborted_frozen = true;
                    completed_count = idx;
                    break;
                }
                let _backup_read_guard = match self
                    .refresh_gate
                    .get()
                    .and_then(|gate| gate.backup_rwlock())
                {
                    Some(rw) => Some(rw.read().await),
                    None => None,
                };
                let refresh_gate_lock = self
                    .refresh_gate
                    .get()
                    .map(|gate| gate.refresh_lock_for(&summary.id));
                let _refresh_gate_guard = match &refresh_gate_lock {
                    Some(lock) => Some(lock.lock().await),
                    None => None,
                };
                // 拿到 backup_rwlock.read() 与 refresh_lock 后再复查一次冻结态：
                // 等待锁期间若导出/导入已置位冻结，不得继续消费一次性 refresh_token。
                if adb.is_migration_frozen().await {
                    aborted_frozen = true;
                    completed_count = idx;
                    break;
                }
                // 拿锁后重读最新凭据，防止等锁期间保活/网关刚轮换过 refresh_token
                let cred = adb
                    .get_account_credential(master_key, &summary.id)
                    .await
                    .map(|(_, latest)| latest)
                    .unwrap_or_else(|_| cred.clone());
                match adapter.refresh_credential(&cred).await {
                    Ok(Some(updated)) => {
                        if let Err(e) = adb
                            .bind_account_credential(master_key, &summary.id, None, &updated)
                            .await
                        {
                            let _ = adb
                                .append_action_log_keyed(
                                    Some(&summary.id),
                                    &summary.tool_id,
                                    "query",
                                    "failed",
                                    Some(&UnifiedErrorCode::InternalError),
                                    &format!(
                                        "ERR_SCHEDULER_REFRESH_PERSIST_FAILED|{} / {e}",
                                        summary.label
                                    ),
                                    Some("log.msg.refreshRebindFailed"),
                                    Some(&crate::storage::log_params(&[
                                        ("label", &summary.label),
                                        ("detail", &e.to_string()),
                                    ])),
                                )
                                .await;
                        }
                        updated
                    }
                    Ok(None) => cred,
                    Err(err) => {
                        failed_count += 1;
                        let code = adb
                            .handle_adapter_failure(
                                &summary.id,
                                &summary.tool_id,
                                &summary.label,
                                "query",
                                err,
                            )
                            .await;
                        update_tool_breaker(
                            code,
                            &summary.tool_id,
                            &mut risk_broken_tools,
                            &mut consecutive_network_errors,
                        );
                        sink.emit_account_updated(&summary.id);
                        continue;
                    }
                }
            };

            sink.emit_batch_progress(BatchProgressEvent {
                action: "refresh".into(),
                running: true,
                total,
                completed: idx,
                current_label: Some(summary.label.clone()),
                phase: "checking".into(),
                jitter_seconds: None,
                summary_text: None,
                summary: None,
                outcome: None,
            });

            match self
                .inspect_quota_with_auth_retry(
                    db, master_key, adapter, &summary, &mut cred, "query",
                )
                .await
            {
                Ok(snapshot) => {
                    reset_tool_breaker_counter(&summary.tool_id, &mut consecutive_network_errors);
                    refreshed_count += 1;
                    let _ = adb.save_quota_snapshot(&summary.id, &snapshot).await;
                    if let Some((name, email)) = adapter.fetch_account_profile(&cred).await {
                        let _ = adb
                            .sync_account_profile(
                                master_key,
                                &summary.id,
                                name.as_deref(),
                                email.as_deref(),
                            )
                            .await;
                    }
                    let _ = adb
                        .append_action_log_keyed(
                            Some(&summary.id),
                            &summary.tool_id,
                            "query",
                            "success",
                            None,
                            &format!(
                                "ERR_SCHEDULER_QUOTA_REFRESHED|{} / {}",
                                summary.label, summary.uid_masked
                            ),
                            Some("log.msg.query.refreshed"),
                            Some(&crate::storage::log_params(&[
                                ("label", &summary.label),
                                ("uid", &summary.uid_masked),
                            ])),
                        )
                        .await;
                }
                Err(err) => {
                    failed_count += 1;
                    let code = adb
                        .handle_adapter_failure(
                            &summary.id,
                            &summary.tool_id,
                            &summary.label,
                            "query",
                            err,
                        )
                        .await;
                    update_tool_breaker(
                        code,
                        &summary.tool_id,
                        &mut risk_broken_tools,
                        &mut consecutive_network_errors,
                    );
                }
            }

            drop(_tool_guard);

            sink.emit_account_updated(&summary.id);

            if idx + 1 < total {
                let min = jitter.min_ms.min(jitter.max_ms);
                let max = jitter.max_ms.max(min);
                let wait_ms = if max == 0 {
                    0
                } else {
                    rand::thread_rng().gen_range(min..=max)
                };
                if wait_ms > 0 {
                    sink.emit_batch_progress(BatchProgressEvent {
                        action: "refresh".into(),
                        running: true,
                        total,
                        completed: idx + 1,
                        current_label: None,
                        phase: "jitter_wait".into(),
                        jitter_seconds: Some((wait_ms as f64) / 1000.0),
                        summary_text: None,
                        summary: None,
                        outcome: None,
                    });
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                }
            }
        }

        let breaker_note = if risk_broken_tools.is_empty() {
            String::new()
        } else {
            format!("ERR_SCHEDULER_NOTE_BREAKER|{}", risk_broken_tools.len())
        };
        let detail = if breaker_note.is_empty() {
            format!("{refreshed_count} / {skipped_count} / {failed_count}")
        } else {
            format!("{refreshed_count} / {skipped_count} / {failed_count} {breaker_note}")
        };
        let summary_text = if aborted_frozen {
            format!("ERR_SCHEDULER_OPERATION_ABORTED|{detail}")
        } else {
            format!("ERR_SCHEDULER_REFRESH_DONE|{detail}")
        };
        let outcome = if aborted_frozen {
            BatchOutcome::Failure
        } else {
            BatchOutcome::classify(
                refreshed_count,
                skipped_count,
                failed_count,
                risk_broken_tools.len(),
            )
        };
        sink.emit_batch_progress(BatchProgressEvent {
            action: "refresh".into(),
            running: false,
            total,
            completed: completed_count,
            current_label: None,
            phase: "done".into(),
            jitter_seconds: None,
            summary_text: Some(summary_text),
            summary: Some(BatchSummary {
                kind: "refresh_done".to_string(),
                label: None,
                succeeded: refreshed_count as u32,
                skipped: skipped_count as u32,
                failed: failed_count as u32,
                breaker_tools: risk_broken_tools.len() as u32,
                device_limit_skipped: 0,
                switch_failed: 0,
            }),
            outcome: Some(outcome),
        });
        sink.emit_logs_updated();

        Ok(())
    }
}

impl Default for AntiRiskScheduler {
    fn default() -> Self {
        Self::new()
    }
}

/// 根据失败错误码决定是否熔断该工具，并维护「连续网络错误」计数。
///
/// * `RiskTriggered` / `RateLimited` → 立即熔断（平台明确拒绝）。
/// * `NetworkError` → 连续计数，达到阈值才熔断（区分抖动与整体不可用）。
/// * 其他错误码（含 `AuthExpired`）→ 只清计数，不熔断同工具后续账号。
///
/// 返回 `true` 表示该工具已熔断。
fn update_tool_breaker(
    code: UnifiedErrorCode,
    tool_id: &str,
    broken_tools: &mut HashMap<String, ()>,
    consecutive_network_errors: &mut HashMap<String, u32>,
) -> bool {
    if matches!(
        code,
        UnifiedErrorCode::RiskTriggered | UnifiedErrorCode::RateLimited
    ) {
        broken_tools.insert(tool_id.to_string(), ());
        consecutive_network_errors.remove(tool_id);
        return true;
    }
    if code == UnifiedErrorCode::NetworkError {
        let counter = consecutive_network_errors
            .entry(tool_id.to_string())
            .or_insert(0);
        *counter += 1;
        if *counter >= CONSECUTIVE_NETWORK_ERROR_BREAKER {
            broken_tools.insert(tool_id.to_string(), ());
            consecutive_network_errors.remove(tool_id);
            return true;
        }
        return false;
    }
    // 成功路径之外的「非网络类失败」会打断连续性
    consecutive_network_errors.remove(tool_id);
    false
}

/// 请求成功后重置该工具的连续网络错误计数。
fn reset_tool_breaker_counter(
    tool_id: &str,
    consecutive_network_errors: &mut HashMap<String, u32>,
) {
    if consecutive_network_errors.contains_key(tool_id) {
        consecutive_network_errors.remove(tool_id);
    }
}

fn handle_adapter_failure(
    db: &QwitchDatabase,
    account_id: &str,
    tool_id: &str,
    label: &str,
    action_type: &str,
    err: crate::adapter::AdapterError,
) -> UnifiedErrorCode {
    let crate::adapter::AdapterError::Unified { code, message } = err;
    // 状态落库失败必须留痕：DB 是单连接 + busy_timeout，写失败只可能是磁盘/库级故障，
    // 此时账号会一直停在 Active，调度按「正常」反复重试，现象与真实原因完全对不上。
    // （同一时刻 append_action_log 大概率也写不进去，所以只打一行 stderr，不做重试。）
    let mark = |status: AccountStatus| {
        if let Err(e) = db.update_account_status_if_not_disabled(account_id, status) {
            eprintln!("Qwitch 账号 {account_id}（{tool_id}）状态落库失败: {e}");
        }
    };
    match code {
        UnifiedErrorCode::AuthExpired => mark(AccountStatus::Expired),
        UnifiedErrorCode::RiskTriggered | UnifiedErrorCode::RateLimited => {
            mark(AccountStatus::RiskPaused)
        }
        _ => {}
    }
    let _ = db.append_action_log_keyed(
        Some(account_id),
        tool_id,
        action_type,
        "failed",
        Some(&code),
        &format!("ERR_SCHEDULER_OPERATION_ABORTED|{label} / {message}"),
        Some("log.msg.operationFailed"),
        // 失败行的原文是后端中文，只作为中文界面与工具的展示来源；
        // 其他语种按 errorCode 出摘要（见 src/domain/logText.ts）。
        Some(&crate::storage::log_params(&[("label", label)])),
    );
    code
}

/// 领取行的结构化日志键与参数：adapter 提供 `reward` 时按语义出文案
/// （`Granted` 需 amount/unit 齐全，缺一个就按「领取成功」无数量渲染）；
/// 缺省（外部插件 / 未迁移 provider）时返回 `None`，日志行回落 `reward_summary` 原文。
fn claim_log_keying(
    res: &crate::adapter::ClaimResult,
    summary: &crate::domain::AccountSummary,
) -> (Option<&'static str>, Option<String>) {
    use crate::adapter::RewardKind;
    let Some(reward) = &res.reward else {
        return (None, None);
    };
    let mut pairs: Vec<(&str, String)> = vec![
        ("label", summary.label.clone()),
        ("uid", summary.uid_masked.clone()),
    ];
    if let Some(amount) = &reward.amount {
        pairs.push(("amount", amount.clone()));
    }
    if let Some(unit) = &reward.unit {
        pairs.push(("unit", unit.clone()));
    }
    let refs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let key = match reward.kind {
        RewardKind::Granted => {
            if reward.amount.is_some() && reward.unit.is_some() {
                "log.msg.claim.rewardGranted"
            } else {
                "log.msg.claim.completed"
            }
        }
        RewardKind::AlreadyClaimed => "log.msg.claim.alreadyClaimed",
        RewardKind::NotSupported => "log.msg.claim.notSupported",
        RewardKind::NeedsClientConfirm => "log.msg.claim.needsClientConfirm",
    };
    (Some(key), Some(crate::storage::log_params(&refs)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{AdapterCapabilities, AdapterError, AdapterManifest, ClaimResult};
    use crate::domain::{AuthMethod, CredentialEnvelope, CredentialPayload, QuotaSnapshot};
    use crate::platform::PlatformHost;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex as StdMutex;

    /// 终态归类是后端业务判定，前端只渲染。这里锁定三个口径边界。
    #[test]
    fn batch_outcome_classification() {
        // 有异常 → 失败，哪怕也有成功
        assert_eq!(BatchOutcome::classify(3, 1, 2, 0), BatchOutcome::Failure);
        // 有熔断 / 冷切失败 → 也算失败
        assert_eq!(BatchOutcome::classify(3, 0, 0, 1), BatchOutcome::Failure);
        // 一个没成功但全是跳过 → 全部跳过（不是成功，也不是失败）
        assert_eq!(BatchOutcome::classify(0, 4, 0, 0), BatchOutcome::AllSkipped);
        // 有成功且无异常 → 成功
        assert_eq!(BatchOutcome::classify(2, 3, 0, 0), BatchOutcome::Success);
        // 边界：什么都没发生（0 成功 0 跳过 0 异常）按成功，避免空批次报红
        assert_eq!(BatchOutcome::classify(0, 0, 0, 0), BatchOutcome::Success);
    }

    /// 序列化口径必须与前端 `BatchProgressState.outcome` 完全一致。
    #[test]
    fn batch_outcome_serializes_kebab_case_and_omits_none() {
        assert_eq!(
            serde_json::to_string(&BatchOutcome::AllSkipped).unwrap(),
            "\"all-skipped\""
        );
        assert_eq!(
            serde_json::to_string(&BatchOutcome::Failure).unwrap(),
            "\"failure\""
        );
        let ev = BatchProgressEvent {
            action: "refresh".into(),
            running: true,
            total: 1,
            completed: 0,
            current_label: None,
            phase: "checking".into(),
            jitter_seconds: None,
            summary_text: None,
            summary: None,
            outcome: None,
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(
            !json.contains("outcome"),
            "非终态事件不应带 outcome: {json}"
        );
    }

    #[derive(Default)]
    struct MockEventSink {
        progress: StdMutex<Vec<BatchProgressEvent>>,
        updated: StdMutex<Vec<String>>,
        logs_updates: AtomicUsize,
    }

    impl SchedulerEventSink for MockEventSink {
        fn emit_batch_progress(&self, event: BatchProgressEvent) {
            self.progress.lock().unwrap().push(event);
        }

        fn emit_account_updated(&self, account_id: &str) {
            self.updated.lock().unwrap().push(account_id.to_string());
        }

        fn emit_logs_updated(&self) {
            self.logs_updates.fetch_add(1, Ordering::SeqCst);
        }
    }

    type InspectFn =
        Box<dyn FnMut(&CredentialEnvelope) -> Result<QuotaSnapshot, AdapterError> + Send>;
    type ClaimFn = Box<
        dyn FnMut(&CredentialEnvelope, Option<&QuotaSnapshot>) -> Result<ClaimResult, AdapterError>
            + Send,
    >;
    type RefreshFn = Box<
        dyn FnMut(&CredentialEnvelope) -> Result<Option<CredentialEnvelope>, AdapterError> + Send,
    >;
    type DeviceKeyFn = Box<dyn Fn(&CredentialEnvelope) -> Option<String> + Send + Sync>;

    struct MockAdapter {
        manifest: AdapterManifest,
        inspect_fn: StdMutex<InspectFn>,
        claim_fn: StdMutex<ClaimFn>,
        refresh_fn: StdMutex<RefreshFn>,
        device_key_fn: DeviceKeyFn,
    }

    impl MockAdapter {
        fn new(tool_id: &str) -> Self {
            Self {
                manifest: AdapterManifest {
                    id: tool_id.to_string(),
                    name: tool_id.to_string(),
                    version: "0.1.0".to_string(),
                    is_builtin: true,
                    capabilities: AdapterCapabilities {
                        auth_methods: vec![AuthMethod::TokenPaste],
                        supports_quota_query: true,
                        supports_daily_claim: true,
                        supports_client_switch: false,
                        claim_requires_client_switch: false,
                        supports_multi_instance: false,
                    },
                },
                inspect_fn: StdMutex::new(Box::new(|_| Ok(snapshot(ClaimStatus::Available)))),
                claim_fn: StdMutex::new(Box::new(|_, _| {
                    Ok(ClaimResult {
                        claimed: true,
                        follow_up: crate::adapter::ClaimFollowUp::None,
                        reward_summary: "+100 Credits".into(),
                        reward: None,
                        updated_quota: Some(snapshot(ClaimStatus::Claimed)),
                    })
                })),
                refresh_fn: StdMutex::new(Box::new(|_| Ok(None))),
                device_key_fn: Box::new(|_| None),
            }
        }
    }

    #[async_trait]
    impl ToolAdapter for MockAdapter {
        fn manifest(&self) -> &AdapterManifest {
            &self.manifest
        }

        fn daily_claim_device_key_for(&self, cred: &CredentialEnvelope) -> Option<String> {
            (self.device_key_fn)(cred)
        }

        async fn import_from_local(
            &self,
            _host: &dyn PlatformHost,
        ) -> Result<CredentialEnvelope, AdapterError> {
            unreachable!()
        }

        async fn parse_manual_token(
            &self,
            _raw_input: &str,
        ) -> Result<CredentialEnvelope, AdapterError> {
            unreachable!()
        }

        async fn inspect_quota(
            &self,
            cred: &CredentialEnvelope,
        ) -> Result<QuotaSnapshot, AdapterError> {
            (self.inspect_fn.lock().unwrap())(cred)
        }

        async fn claim_daily(
            &self,
            cred: &CredentialEnvelope,
            precheck: Option<&QuotaSnapshot>,
        ) -> Result<ClaimResult, AdapterError> {
            (self.claim_fn.lock().unwrap())(cred, precheck)
        }

        async fn refresh_credential(
            &self,
            cred: &CredentialEnvelope,
        ) -> Result<Option<CredentialEnvelope>, AdapterError> {
            (self.refresh_fn.lock().unwrap())(cred)
        }

        async fn apply_session(
            &self,
            _host: &dyn PlatformHost,
            _cred: &CredentialEnvelope,
        ) -> Result<(), AdapterError> {
            unreachable!()
        }
    }

    fn snapshot(status: ClaimStatus) -> QuotaSnapshot {
        QuotaSnapshot {
            plan_name: Some("Free".into()),
            claim_status: status,
            buckets: vec![],
            fetched_at: Utc::now().to_rfc3339(),
        }
    }

    fn token_env(tool_id: &str, uid: &str, tok: &str) -> CredentialEnvelope {
        CredentialEnvelope {
            tool_id: tool_id.to_string(),
            uid: uid.to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: tok.to_string(),
                refresh_token: None,
                expires_at: None,
                extra: Default::default(),
            },
        }
    }

    fn local_only_env(tool_id: &str, uid: &str) -> CredentialEnvelope {
        let mut files = HashMap::new();
        files.insert("storage.json".to_string(), "e30=".to_string());
        CredentialEnvelope {
            tool_id: tool_id.to_string(),
            uid: uid.to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        }
    }

    /// 真实豆包工作账号形态：本机快照且含 decrypted_token.txt，capability_flags = (true, true)。
    /// 冷切型工具只有带本机快照才能参与冷切领取，测试须用此形态而非纯 Token。
    fn doubao_snapshot_env(uid: &str, tok: &str) -> CredentialEnvelope {
        let mut files = HashMap::new();
        files.insert("storage.json".to_string(), "e30=".to_string());
        files.insert("decrypted_token.txt".to_string(), tok.to_string());
        CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid: uid.to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        }
    }

    fn open_test_db() -> (std::path::PathBuf, Arc<QwitchDatabase>, [u8; 32]) {
        let db_path =
            std::env::temp_dir().join(format!("qwitch_sched_{}.db", uuid::Uuid::new_v4()));
        let db = Arc::new(QwitchDatabase::open(&db_path).expect("open db"));
        (db_path, db, [9u8; 32])
    }

    #[tokio::test]
    async fn claim_batch_happy_path_idempotent_skip_and_fail_closed() {
        let (db_path, db, key) = open_test_db();
        let a_avail = db
            .upsert_account(&key, Some("avail"), &token_env("qoder_cn", "avail", "t1"))
            .unwrap()
            .id;
        let a_claimed = db
            .upsert_account(
                &key,
                Some("claimed"),
                &token_env("qoder_cn", "claimed", "t2"),
            )
            .unwrap()
            .id;
        let a_unknown = db
            .upsert_account(
                &key,
                Some("unknown"),
                &token_env("qoder_cn", "unknown", "t3"),
            )
            .unwrap()
            .id;
        let a_unsup = db
            .upsert_account(&key, Some("unsup"), &token_env("qoder_cn", "unsup", "t4"))
            .unwrap()
            .id;
        let a_disabled = db
            .upsert_account(&key, Some("disabled"), &token_env("qoder_cn", "dis", "t5"))
            .unwrap()
            .id;
        db.update_account_status(&a_disabled, AccountStatus::Disabled)
            .unwrap();
        let a_notoken = db
            .upsert_account(&key, Some("notok"), &local_only_env("qoder_cn", "notok"))
            .unwrap()
            .id;

        let claim_calls = Arc::new(StdMutex::new(Vec::<String>::new()));
        let claim_calls_inner = Arc::clone(&claim_calls);

        let mut adapter = MockAdapter::new("qoder_cn");
        adapter.inspect_fn = StdMutex::new(Box::new(|cred| {
            Ok(match cred.uid.as_str() {
                "avail" => snapshot(ClaimStatus::Available),
                "claimed" => snapshot(ClaimStatus::Claimed),
                "unknown" => snapshot(ClaimStatus::Unknown),
                "unsup" => snapshot(ClaimStatus::Unsupported),
                other => panic!("unexpected inspect for {other}"),
            })
        }));
        adapter.claim_fn = StdMutex::new(Box::new(move |cred, precheck| {
            assert_eq!(
                precheck.map(|q| &q.claim_status),
                Some(&ClaimStatus::Available)
            );
            claim_calls_inner.lock().unwrap().push(cred.uid.clone());
            Ok(ClaimResult {
                claimed: true,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "成功领取 +100".into(),
                reward: None,
                updated_quota: Some(snapshot(ClaimStatus::Claimed)),
            })
        }));

        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("qoder_cn".to_string(), Arc::new(adapter));

        let scheduler = AntiRiskScheduler::new();
        let sink = MockEventSink::default();
        scheduler
            .run_daily_claim_batch_with_sink(
                &sink,
                &db,
                &key,
                &adapters,
                vec![
                    a_avail.clone(),
                    a_claimed.clone(),
                    a_unknown.clone(),
                    a_unsup.clone(),
                    a_disabled.clone(),
                    a_notoken.clone(),
                ],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
                (0, 0),
            )
            .await
            .unwrap();

        assert_eq!(*claim_calls.lock().unwrap(), vec!["avail".to_string()]);
        let avail_sum = db.get_account_summary(&a_avail).unwrap();
        assert!(avail_sum.last_claimed_at.is_some());
        assert_eq!(
            avail_sum.latest_quota.as_ref().map(|q| &q.claim_status),
            Some(&ClaimStatus::Claimed)
        );
        let events = sink.progress.lock().unwrap();
        assert!(events.iter().any(|e| e.phase == "claiming"));
        let done = events.last().expect("done event");
        assert!(!done.running);
        assert_eq!(done.phase, "done");
        assert!(done
            .summary_text
            .as_deref()
            .unwrap()
            .contains("ERR_SCHEDULER_CLAIM_DONE|1 / 5 / 0"));
        assert!(sink.logs_updates.load(Ordering::SeqCst) >= 1);

        let _ = std::fs::remove_file(&db_path);
    }

    #[tokio::test]
    async fn claim_batch_circuit_breaker_isolates_tool_and_keeps_auth_expired_scoped() {
        let (db_path, db, key) = open_test_db();
        let a1 = db
            .upsert_account(&key, Some("a1"), &token_env("tool_a", "a1", "t1"))
            .unwrap()
            .id;
        let a2 = db
            .upsert_account(&key, Some("a2"), &token_env("tool_a", "a2", "t2"))
            .unwrap()
            .id;
        let b1 = db
            .upsert_account(&key, Some("b1"), &token_env("tool_b", "b1", "t3"))
            .unwrap()
            .id;

        let a_inspected = Arc::new(StdMutex::new(Vec::<String>::new()));
        let a_inspected_inner = Arc::clone(&a_inspected);
        let mut adapter_a = MockAdapter::new("tool_a");
        adapter_a.inspect_fn = StdMutex::new(Box::new(move |cred| {
            a_inspected_inner.lock().unwrap().push(cred.uid.clone());
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::RiskTriggered,
                message: "403 challenge".into(),
            })
        }));

        let adapter_b = MockAdapter::new("tool_b");
        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("tool_a".to_string(), Arc::new(adapter_a));
        adapters.insert("tool_b".to_string(), Arc::new(adapter_b));

        let scheduler = AntiRiskScheduler::new();
        let sink = MockEventSink::default();
        scheduler
            .run_daily_claim_batch_with_sink(
                &sink,
                &db,
                &key,
                &adapters,
                vec![a1.clone(), a2.clone(), b1.clone()],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
                (0, 0),
            )
            .await
            .unwrap();

        assert_eq!(*a_inspected.lock().unwrap(), vec!["a1".to_string()]);
        assert_eq!(
            db.get_account_summary(&a1).unwrap().status,
            AccountStatus::RiskPaused
        );
        assert_eq!(
            db.get_account_summary(&a2).unwrap().status,
            AccountStatus::Active
        );
        assert!(db
            .get_account_summary(&b1)
            .unwrap()
            .last_claimed_at
            .is_some());

        // 单独验证 401 AuthExpired 仅标记 Expired，不熔断同工具后续账号
        let c1 = db
            .upsert_account(&key, Some("c1"), &token_env("tool_c", "c1", "t4"))
            .unwrap()
            .id;
        let c2 = db
            .upsert_account(&key, Some("c2"), &token_env("tool_c", "c2", "t5"))
            .unwrap()
            .id;
        let mut adapter_c = MockAdapter::new("tool_c");
        adapter_c.inspect_fn = StdMutex::new(Box::new(|cred| {
            if cred.uid == "c1" {
                Err(AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    message: "401 expired".into(),
                })
            } else {
                Ok(snapshot(ClaimStatus::Available))
            }
        }));
        adapters.insert("tool_c".to_string(), Arc::new(adapter_c));
        scheduler
            .run_daily_claim_batch_with_sink(
                &MockEventSink::default(),
                &db,
                &key,
                &adapters,
                vec![c1.clone(), c2.clone()],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
                (0, 0),
            )
            .await
            .unwrap();
        assert_eq!(
            db.get_account_summary(&c1).unwrap().status,
            AccountStatus::Expired
        );
        assert!(db
            .get_account_summary(&c2)
            .unwrap()
            .last_claimed_at
            .is_some());

        let _ = std::fs::remove_file(&db_path);
    }

    #[tokio::test]
    async fn claim_batch_device_limit_blocks_same_device_and_cools_down_across_devices() {
        let (db_path, db, key) = open_test_db();
        let d1_a = db
            .upsert_account(&key, Some("d1_a"), &token_env("tool_dev", "d1_a", "dev-1"))
            .unwrap()
            .id;
        let d1_b = db
            .upsert_account(&key, Some("d1_b"), &token_env("tool_dev", "d1_b", "dev-1"))
            .unwrap()
            .id;
        let d2_a = db
            .upsert_account(&key, Some("d2_a"), &token_env("tool_dev", "d2_a", "dev-2"))
            .unwrap()
            .id;

        let inspected = Arc::new(StdMutex::new(Vec::<String>::new()));
        let inspected_inner = Arc::clone(&inspected);
        let mut adapter = MockAdapter::new("tool_dev");
        adapter.device_key_fn = Box::new(|cred| match &cred.payload {
            CredentialPayload::Token { access_token, .. } => Some(access_token.clone()),
            _ => None,
        });
        adapter.inspect_fn = StdMutex::new(Box::new(move |cred| {
            inspected_inner.lock().unwrap().push(cred.uid.clone());
            Ok(snapshot(ClaimStatus::Available))
        }));

        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("tool_dev".to_string(), Arc::new(adapter));

        let scheduler = AntiRiskScheduler::new();
        let sink = MockEventSink::default();
        scheduler
            .run_daily_claim_batch_with_sink(
                &sink,
                &db,
                &key,
                &adapters,
                vec![d1_a.clone(), d1_b.clone(), d2_a.clone()],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
                (0, 0),
            )
            .await
            .unwrap();

        assert_eq!(
            *inspected.lock().unwrap(),
            vec!["d1_a".to_string(), "d2_a".to_string()]
        );
        assert!(db
            .get_account_summary(&d1_a)
            .unwrap()
            .last_claimed_at
            .is_some());
        assert!(db
            .get_account_summary(&d1_b)
            .unwrap()
            .last_claimed_at
            .is_none());
        assert!(db
            .get_account_summary(&d2_a)
            .unwrap()
            .last_claimed_at
            .is_some());

        let events = sink.progress.lock().unwrap();
        assert!(events.iter().any(|e| {
            e.phase == "jitter_wait"
                && e.summary_text
                    .as_deref()
                    .is_some_and(|s| s == "ERR_SCHEDULER_SWITCHING_DEVICE_COOLDOWN")
        }));

        let _ = std::fs::remove_file(&db_path);
    }

    #[tokio::test]
    async fn refresh_batch_persists_rotated_credential_and_breaks_on_rate_limit() {
        let (db_path, db, key) = open_test_db();
        let a1 = db
            .upsert_account(&key, Some("a1"), &token_env("tool_r", "u1", "old_tok"))
            .unwrap()
            .id;
        let a2 = db
            .upsert_account(&key, Some("a2"), &token_env("tool_r", "u2", "tok_2"))
            .unwrap()
            .id;
        let a3 = db
            .upsert_account(&key, Some("a3"), &token_env("tool_r", "u3", "tok_3"))
            .unwrap()
            .id;

        let seen_tokens = Arc::new(StdMutex::new(Vec::<String>::new()));
        let seen_tokens_inner = Arc::clone(&seen_tokens);

        let mut adapter = MockAdapter::new("tool_r");
        adapter.refresh_fn = StdMutex::new(Box::new(|cred| {
            if cred.uid == "u1" {
                Ok(Some(token_env("tool_r", "u1", "rotated_tok")))
            } else {
                Ok(None)
            }
        }));
        adapter.inspect_fn = StdMutex::new(Box::new(move |cred| {
            let tok = match &cred.payload {
                CredentialPayload::Token { access_token, .. } => access_token.clone(),
                _ => String::new(),
            };
            seen_tokens_inner.lock().unwrap().push(tok);
            if cred.uid == "u2" {
                Err(AdapterError::Unified {
                    code: UnifiedErrorCode::RateLimited,
                    message: "429 too fast".into(),
                })
            } else {
                Ok(snapshot(ClaimStatus::Unsupported))
            }
        }));

        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("tool_r".to_string(), Arc::new(adapter));

        let scheduler = AntiRiskScheduler::new();
        let sink = MockEventSink::default();
        scheduler
            .run_quota_refresh_batch_with_sink(
                &sink,
                &db,
                &key,
                &adapters,
                vec![a1.clone(), a2.clone(), a3.clone()],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
            )
            .await
            .unwrap();

        assert_eq!(
            *seen_tokens.lock().unwrap(),
            vec!["rotated_tok".to_string(), "tok_2".to_string()]
        );
        let (_, saved_a1) = db.get_account_credential(&key, &a1).unwrap();
        match saved_a1.payload {
            CredentialPayload::Token { access_token, .. } => {
                assert_eq!(access_token, "rotated_tok");
            }
            _ => panic!("expected token payload"),
        }
        assert_eq!(
            db.get_account_summary(&a2).unwrap().status,
            AccountStatus::RiskPaused
        );
        assert_eq!(
            db.get_account_summary(&a3).unwrap().status,
            AccountStatus::Active
        );

        let _ = std::fs::remove_file(&db_path);
    }

    /// 回归（P1-1）：等待账号刷新单飞锁期间若导出/导入置位迁移冻结，
    /// 拿到 backup_rwlock.read() 与 refresh_lock 后必须复查并放弃刷新，
    /// 不得消费一次性 refresh_token。
    /// 回归（锁序 + 冻结）：导出持有 backup_rwlock 写锁期间刷新在等读锁；
    /// 等待期间置位冻结并释放写锁后，拿到读锁/refresh_lock 的刷新必须复查冻结并跳过，
    /// 同时整个流程不得死锁。
    #[tokio::test]
    async fn batch_refresh_skips_when_freeze_set_while_waiting_for_backup_write_lock() {
        let (db_path, db, key) = open_test_db();
        let a1 = db
            .upsert_account(&key, Some("a1"), &token_env("tool_f", "u1", "tok"))
            .unwrap()
            .id;

        let refresh_calls = Arc::new(AtomicUsize::new(0));
        let refresh_calls_inner = Arc::clone(&refresh_calls);
        let mut adapter = MockAdapter::new("tool_f");
        adapter.refresh_fn = StdMutex::new(Box::new(move |_| {
            refresh_calls_inner.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }));
        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("tool_f".to_string(), Arc::new(adapter));

        let gateway = Arc::new(crate::gateway::GatewayRuntime::new());
        let backup_lock = Arc::new(tokio::sync::RwLock::new(()));
        gateway.set_backup_rwlock(Arc::clone(&backup_lock));
        let scheduler = Arc::new(AntiRiskScheduler::new());
        scheduler.set_refresh_gate(Arc::clone(&gateway));

        // 模拟导出持写锁：刷新任务会停在 backup_rwlock.read().await
        let write_guard = backup_lock.write().await;
        let scheduler_task = Arc::clone(&scheduler);
        let db_task = Arc::clone(&db);
        let adapters_task = adapters.clone();
        let a1_task = a1.clone();
        let handle = tokio::spawn(async move {
            let sink = MockEventSink::default();
            scheduler_task
                .run_quota_refresh_batch_with_sink(
                    &sink,
                    &db_task,
                    &key,
                    &adapters_task,
                    vec![a1_task],
                    JitterConfig {
                        min_ms: 0,
                        max_ms: 0,
                    },
                )
                .await
                .unwrap();
        });

        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        crate::commands::set_migration_frozen(&db, true).unwrap();
        drop(write_guard);
        tokio::time::timeout(std::time::Duration::from_secs(5), handle)
            .await
            .expect("等待备份写锁的刷新任务必须在写锁释放后继续完成，不能死锁")
            .unwrap();

        assert_eq!(
            refresh_calls.load(Ordering::SeqCst),
            0,
            "等待备份写锁期间置位冻结后，拿到读锁时必须复查冻结并跳过 refresh_credential"
        );

        let _ = std::fs::remove_file(&db_path);
    }

    #[tokio::test]
    async fn batch_refresh_rechecks_migration_freeze_after_acquiring_locks() {
        let (db_path, db, key) = open_test_db();
        let a1 = db
            .upsert_account(&key, Some("a1"), &token_env("tool_f", "u1", "tok"))
            .unwrap()
            .id;

        let refresh_calls = Arc::new(AtomicUsize::new(0));
        let inspect_calls = Arc::new(AtomicUsize::new(0));
        let refresh_calls_inner = Arc::clone(&refresh_calls);
        let inspect_calls_inner = Arc::clone(&inspect_calls);

        let mut adapter = MockAdapter::new("tool_f");
        adapter.refresh_fn = StdMutex::new(Box::new(move |_| {
            refresh_calls_inner.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }));
        adapter.inspect_fn = StdMutex::new(Box::new(move |_| {
            inspect_calls_inner.fetch_add(1, Ordering::SeqCst);
            Ok(snapshot(ClaimStatus::Available))
        }));
        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("tool_f".to_string(), Arc::new(adapter));

        let gateway = Arc::new(crate::gateway::GatewayRuntime::new());
        gateway.set_backup_rwlock(Arc::new(tokio::sync::RwLock::new(())));
        let scheduler = Arc::new(AntiRiskScheduler::new());
        scheduler.set_refresh_gate(Arc::clone(&gateway));

        // 先占住账号单飞锁，模拟另一刷新路径正在执行，让批量任务卡在等锁处。
        let held_lock = gateway.refresh_lock_for(&a1);
        let held_guard = held_lock.lock().await;

        let scheduler_task = Arc::clone(&scheduler);
        let db_task = Arc::clone(&db);
        let adapters_task = adapters.clone();
        let a1_task = a1.clone();
        let handle = tokio::spawn(async move {
            let sink = MockEventSink::default();
            scheduler_task
                .run_quota_refresh_batch_with_sink(
                    &sink,
                    &db_task,
                    &key,
                    &adapters_task,
                    vec![a1_task],
                    JitterConfig {
                        min_ms: 0,
                        max_ms: 0,
                    },
                )
                .await
                .unwrap();
        });

        // 等批量任务推进到等锁，再置位迁移冻结，最后释放锁。
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        crate::commands::set_migration_frozen(&db, true).unwrap();
        drop(held_guard);
        handle.await.unwrap();

        assert_eq!(
            refresh_calls.load(Ordering::SeqCst),
            0,
            "冻结后在锁内复查应跳过 refresh_credential"
        );
        assert_eq!(
            inspect_calls.load(Ordering::SeqCst),
            0,
            "冻结后不应继续查额"
        );
        // 同一路径：claim 批量也必须跳过刷新。
        let claim_calls = Arc::new(AtomicUsize::new(0));
        let claim_calls_inner = Arc::clone(&claim_calls);
        let mut claim_adapter = MockAdapter::new("tool_f");
        claim_adapter.refresh_fn = StdMutex::new(Box::new(move |_| {
            claim_calls_inner.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        }));
        let mut claim_adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        claim_adapters.insert("tool_f".to_string(), Arc::new(claim_adapter));
        let sink = MockEventSink::default();
        scheduler
            .run_daily_claim_batch_with_sink(
                &sink,
                &db,
                &key,
                &claim_adapters,
                vec![a1.clone()],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
                (0, 0),
            )
            .await
            .unwrap();
        assert_eq!(
            claim_calls.load(Ordering::SeqCst),
            0,
            "冻结后 claim 批量不得调用 refresh_credential"
        );

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn consecutive_network_errors_break_only_after_threshold_and_reset_on_success() {
        let mut broken: HashMap<String, ()> = HashMap::new();
        let mut counters: HashMap<String, u32> = HashMap::new();

        for i in 0..CONSECUTIVE_NETWORK_ERROR_BREAKER - 1 {
            let tripped = update_tool_breaker(
                UnifiedErrorCode::NetworkError,
                "tool_a",
                &mut broken,
                &mut counters,
            );
            assert!(!tripped, "第 {i} 次网络错误不应熔断");
            assert!(!broken.contains_key("tool_a"));
        }

        reset_tool_breaker_counter("tool_a", &mut counters);
        assert!(!counters.contains_key("tool_a"));

        for _ in 0..CONSECUTIVE_NETWORK_ERROR_BREAKER {
            update_tool_breaker(
                UnifiedErrorCode::NetworkError,
                "tool_a",
                &mut broken,
                &mut counters,
            );
        }
        assert!(
            broken.contains_key("tool_a"),
            "连续 {} 次网络错误应熔断该工具",
            CONSECUTIVE_NETWORK_ERROR_BREAKER
        );
    }

    #[test]
    fn risk_and_rate_limit_break_immediately_while_auth_expired_does_not() {
        let mut broken: HashMap<String, ()> = HashMap::new();
        let mut counters: HashMap<String, u32> = HashMap::new();

        assert!(update_tool_breaker(
            UnifiedErrorCode::RiskTriggered,
            "tool_r",
            &mut broken,
            &mut counters
        ));
        assert!(broken.contains_key("tool_r"));

        let mut broken2: HashMap<String, ()> = HashMap::new();
        let mut counters2: HashMap<String, u32> = HashMap::new();
        assert!(!update_tool_breaker(
            UnifiedErrorCode::AuthExpired,
            "tool_x",
            &mut broken2,
            &mut counters2
        ));
        assert!(!broken2.contains_key("tool_x"));
    }

    #[test]
    fn breaker_is_isolated_per_tool() {
        let mut broken: HashMap<String, ()> = HashMap::new();
        let mut counters: HashMap<String, u32> = HashMap::new();

        for _ in 0..CONSECUTIVE_NETWORK_ERROR_BREAKER {
            update_tool_breaker(
                UnifiedErrorCode::NetworkError,
                "tool_a",
                &mut broken,
                &mut counters,
            );
        }
        assert!(broken.contains_key("tool_a"));
        assert!(
            !broken.contains_key("tool_b"),
            "熔断必须按工具隔离，不得影响其他工具"
        );
    }

    #[tokio::test]
    async fn queue_lock_rejects_concurrent_reentry() {
        let scheduler = AntiRiskScheduler::new();
        let guard = scheduler
            .try_acquire_batch_guard()
            .expect("first batch lock succeeds");
        assert!(scheduler.try_acquire_batch_guard().is_none());
        drop(guard);
        assert!(scheduler.try_acquire_batch_guard().is_some());
    }

    #[tokio::test]
    async fn tool_locks_isolate_different_tools_and_serialize_same_tool() {
        let scheduler = AntiRiskScheduler::new();
        let _batch_guard = scheduler
            .try_acquire_batch_guard()
            .expect("batch guard succeeds");
        let trae_guard = scheduler
            .try_acquire_tool_guard("trae_cn")
            .expect("trae_cn tool lock succeeds");

        // 同工具必须互斥
        assert!(scheduler.try_acquire_tool_guard("trae_cn").is_none());
        // 不同工具即使在批量运行期间也可并发操作
        let codex_guard = scheduler
            .try_acquire_tool_guard("codex")
            .expect("codex tool lock must not be blocked by trae_cn");
        drop(codex_guard);

        drop(trae_guard);
        assert!(scheduler.try_acquire_tool_guard("trae_cn").is_some());
    }

    #[tokio::test]
    async fn exclusive_guard_blocks_batch_and_tool_guards() {
        let scheduler = AntiRiskScheduler::new();
        let exclusive = scheduler.acquire_exclusive_guard().await;
        assert!(scheduler.try_acquire_batch_guard().is_none());
        assert!(scheduler.try_acquire_tool_guard("trae_cn").is_none());
        drop(exclusive);
        assert!(scheduler.try_acquire_batch_guard().is_some());
        assert!(scheduler.try_acquire_tool_guard("trae_cn").is_some());
    }

    /// 可回放的冷切号替身：记录切换顺序、可注入指定账号切换失败。
    #[derive(Default)]
    struct MockSwitcher {
        switches: StdMutex<Vec<String>>,
        active: StdMutex<Option<String>>,
        fail_for: StdMutex<Vec<String>>,
    }

    #[async_trait]
    impl ClientSwitcher for MockSwitcher {
        async fn switch_to(&self, account_id: &str) -> Result<(), String> {
            if self
                .fail_for
                .lock()
                .unwrap()
                .iter()
                .any(|x| x == account_id)
            {
                return Err(format!("mock switch fail for {account_id}"));
            }
            self.switches.lock().unwrap().push(account_id.to_string());
            *self.active.lock().unwrap() = Some(account_id.to_string());
            Ok(())
        }

        fn current_active_account_id(&self, _tool_id: &str) -> Option<String> {
            self.active.lock().unwrap().clone()
        }
    }

    #[tokio::test]
    async fn switch_batch_switches_then_claims_isolates_and_restores() {
        let (db_path, db, key) = open_test_db();
        // 两个可领取账号（doubao 工具），均为 Token 凭据（可切换工具）。
        let a1 = db
            .upsert_account(&key, Some("acc1"), &doubao_snapshot_env("uid1", "t1"))
            .unwrap()
            .id;
        let a2 = db
            .upsert_account(&key, Some("acc2"), &doubao_snapshot_env("uid2", "t2"))
            .unwrap()
            .id;

        let claim_calls = Arc::new(StdMutex::new(Vec::<String>::new()));
        let claim_calls_inner = Arc::clone(&claim_calls);
        let mut adapter = MockAdapter::new("doubaowork");
        adapter.claim_fn = StdMutex::new(Box::new(move |cred, _pre| {
            claim_calls_inner.lock().unwrap().push(cred.uid.clone());
            Ok(ClaimResult {
                claimed: true,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "成功领取 +100".into(),
                reward: None,
                updated_quota: Some(snapshot(ClaimStatus::Claimed)),
            })
        }));
        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("doubaowork".to_string(), Arc::new(adapter));

        let switcher = MockSwitcher::default();
        // acc2 冷切失败 → 应被隔离为异常，不影响 acc1 领取，也不触发 acc2 的 claim。
        *switcher.fail_for.lock().unwrap() = vec![a2.clone()];

        let scheduler = AntiRiskScheduler::new();
        let sink = MockEventSink::default();
        scheduler
            .run_daily_claim_switch_batch_with_sink(
                &sink,
                &switcher,
                &db,
                &key,
                &adapters,
                vec![a1.clone(), a2.clone()],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
            )
            .await
            .unwrap();

        // 只有 acc1 真正领取；acc2 因切换失败被跳过。
        assert_eq!(*claim_calls.lock().unwrap(), vec!["uid1".to_string()]);
        // 发生过 acc1 冷切（acc2 失败未记录为成功切换）。
        assert_eq!(*switcher.switches.lock().unwrap(), vec![a1.clone()]);
        // acc1 领取成功并落盘。
        let s1 = db.get_account_summary(&a1).unwrap();
        assert!(s1.last_claimed_at.is_some());

        // 事件包含 switching / claiming / done，且汇总为 成功1 异常1。
        let events = sink.progress.lock().unwrap();
        assert!(events.iter().any(|e| e.phase == "switching"));
        assert!(events.iter().any(|e| e.phase == "claiming"));
        let done = events.last().expect("done event");
        assert!(!done.running);
        assert!(
            done.summary_text
                .as_deref()
                .unwrap()
                .contains("ERR_SCHEDULER_COLD_SWITCH_CLAIM_DONE|1 / 0 / 1")
                && done
                    .summary_text
                    .as_deref()
                    .unwrap()
                    .contains("ERR_SCHEDULER_NOTE_SWITCH_FAILED|1"),
            "summary: {:?}",
            done.summary_text
        );

        let _ = std::fs::remove_file(&db_path);
    }

    /// 缺本机快照的拦截改由调用方结合 already_active 门控（在登账号无需快照即可
    /// 领取，见 run_daily_claim_switch_batch_with_sink），skip_reason 只负责
    /// 状态/授权判定。
    #[test]
    fn claim_switch_skip_reason_flags_status_and_auth_only() {
        let base = || crate::domain::AccountSummary {
            id: "a".into(),
            tool_id: "doubao".into(),
            label: "豆包".into(),
            label_key: None,
            label_params: None,
            account_name: None,
            uid_masked: "u_1***".into(),
            email_masked: None,
            status: AccountStatus::Active,
            is_active_on_client: false,
            has_local_snapshot: true,
            has_api_token: true,
            device_id_masked: None,
            device_type: None,
            latest_quota: None,
            last_claimed_at: None,
            credential_expires_at: None,
            renewal_mode: None,
            updated_at: Utc::now().to_rfc3339(),
        };

        // 正常账号不跳过
        assert!(claim_switch_skip_reason(&base()).is_none());

        // 缺快照不再由 skip_reason 拦截（调用方按 already_active 门控）
        let mut no_snap = base();
        no_snap.has_local_snapshot = false;
        assert!(claim_switch_skip_reason(&no_snap).is_none());

        // 未授权仍跳过
        let mut unauth = base();
        unauth.has_api_token = false;
        unauth.has_local_snapshot = false;
        assert_eq!(
            claim_switch_skip_reason(&unauth)
                .expect("未授权应跳过")
                .code,
            "ERR_SCHEDULER_SKIP_NOT_AUTHORIZED"
        );
    }

    #[test]
    fn handle_adapter_failure_never_overwrites_disabled_account() {
        let dir = std::env::temp_dir().join(format!("qwitch-sched-dis-{}", uuid::Uuid::new_v4()));
        let key = [31u8; 32];
        let db = Arc::new(QwitchDatabase::open(&dir.join("qwitch.db")).expect("open"));
        let env = crate::domain::CredentialEnvelope {
            tool_id: "doubao".to_string(),
            uid: "u_dis".to_string(),
            display_name: Some("停用号".to_string()),
            display_email: None,
            payload: crate::domain::CredentialPayload::Token {
                access_token: "tok".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: std::collections::HashMap::new(),
            },
        };
        let acc = db
            .upsert_account(&key, Some("停用号"), &env)
            .expect("upsert");
        db.update_account_status(&acc.id, AccountStatus::Disabled)
            .expect("disable");

        handle_adapter_failure(
            &db,
            &acc.id,
            "doubao",
            "停用号",
            "query",
            crate::adapter::AdapterError::Unified {
                code: crate::domain::UnifiedErrorCode::AuthExpired,
                message: "401".into(),
            },
        );
        handle_adapter_failure(
            &db,
            &acc.id,
            "doubao",
            "停用号",
            "claim",
            crate::adapter::AdapterError::Unified {
                code: crate::domain::UnifiedErrorCode::RateLimited,
                message: "429".into(),
            },
        );

        assert_eq!(
            db.get_account_summary(&acc.id).expect("summary").status,
            AccountStatus::Disabled
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn inspect_quota_with_auth_retry_recovers_via_force_refresh() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct AuthRetryAdapter {
            manifest: crate::adapter::AdapterManifest,
            inspect_calls: AtomicUsize,
            force_refresh_calls: AtomicUsize,
        }

        #[async_trait::async_trait]
        impl ToolAdapter for AuthRetryAdapter {
            fn manifest(&self) -> &crate::adapter::AdapterManifest {
                &self.manifest
            }

            async fn import_from_local(
                &self,
                _host: &dyn crate::platform::PlatformHost,
            ) -> Result<crate::domain::CredentialEnvelope, crate::adapter::AdapterError>
            {
                unreachable!()
            }

            async fn parse_manual_token(
                &self,
                _raw_input: &str,
            ) -> Result<crate::domain::CredentialEnvelope, crate::adapter::AdapterError>
            {
                unreachable!()
            }

            async fn inspect_quota(
                &self,
                cred: &crate::domain::CredentialEnvelope,
            ) -> Result<crate::domain::QuotaSnapshot, crate::adapter::AdapterError> {
                let n = self.inspect_calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return Err(crate::adapter::AdapterError::Unified {
                        code: UnifiedErrorCode::AuthExpired,
                        message: "401".into(),
                    });
                }
                match &cred.payload {
                    crate::domain::CredentialPayload::Token { access_token, .. } => {
                        assert_eq!(access_token, "tok-refreshed");
                    }
                    _ => panic!("expected token"),
                }
                Ok(crate::domain::QuotaSnapshot {
                    plan_name: Some("free".into()),
                    claim_status: ClaimStatus::Unknown,
                    buckets: vec![],
                    fetched_at: Utc::now().to_rfc3339(),
                })
            }

            async fn claim_daily(
                &self,
                _cred: &crate::domain::CredentialEnvelope,
                _precheck: Option<&crate::domain::QuotaSnapshot>,
            ) -> Result<crate::adapter::ClaimResult, crate::adapter::AdapterError> {
                unreachable!()
            }

            async fn force_refresh_credential(
                &self,
                cred: &crate::domain::CredentialEnvelope,
            ) -> Result<Option<crate::domain::CredentialEnvelope>, crate::adapter::AdapterError>
            {
                self.force_refresh_calls.fetch_add(1, Ordering::SeqCst);
                let mut next = cred.clone();
                next.payload = crate::domain::CredentialPayload::Token {
                    access_token: "tok-refreshed".into(),
                    refresh_token: Some("rt-2".into()),
                    expires_at: None,
                    extra: HashMap::new(),
                };
                Ok(Some(next))
            }

            async fn apply_session(
                &self,
                _host: &dyn crate::platform::PlatformHost,
                _cred: &crate::domain::CredentialEnvelope,
            ) -> Result<(), crate::adapter::AdapterError> {
                unreachable!()
            }

            async fn backup_session(
                &self,
                _host: &dyn crate::platform::PlatformHost,
            ) -> Result<crate::adapter::SessionBackup, crate::adapter::AdapterError> {
                unreachable!()
            }
        }

        let dir = std::env::temp_dir().join(format!("qwitch-sched-retry-{}", uuid::Uuid::new_v4()));
        let key = [32u8; 32];
        let db = Arc::new(QwitchDatabase::open(&dir.join("qwitch.db")).expect("open"));
        let env = crate::domain::CredentialEnvelope {
            tool_id: "lobsterai".to_string(),
            uid: "u_retry".to_string(),
            display_name: Some("强刷重试号".to_string()),
            display_email: None,
            payload: crate::domain::CredentialPayload::Token {
                access_token: "tok-stale".to_string(),
                refresh_token: Some("rt-1".to_string()),
                expires_at: None,
                extra: HashMap::new(),
            },
        };
        let acc = db
            .upsert_account(&key, Some("强刷重试号"), &env)
            .expect("upsert");
        let summary = db.get_account_summary(&acc.id).expect("summary");

        let adapter_impl = Arc::new(AuthRetryAdapter {
            manifest: crate::adapter::AdapterManifest {
                id: "lobsterai".into(),
                name: "LobsterAI".into(),
                version: "0.1.0".into(),
                is_builtin: true,
                capabilities: crate::adapter::AdapterCapabilities {
                    auth_methods: vec![crate::domain::AuthMethod::WebviewOauth],
                    supports_quota_query: true,
                    supports_daily_claim: false,
                    supports_client_switch: false,
                    claim_requires_client_switch: false,
                    supports_multi_instance: false,
                },
            },
            inspect_calls: AtomicUsize::new(0),
            force_refresh_calls: AtomicUsize::new(0),
        });
        let adapter: Arc<dyn ToolAdapter> = adapter_impl.clone();

        let scheduler = AntiRiskScheduler::new();
        let mut cred = env;
        let snap = scheduler
            .inspect_quota_with_auth_retry(&db, &key, &adapter, &summary, &mut cred, "query")
            .await
            .expect("should recover after force refresh");
        assert_eq!(snap.plan_name.as_deref(), Some("free"));
        assert_eq!(adapter_impl.inspect_calls.load(Ordering::SeqCst), 2);
        assert_eq!(adapter_impl.force_refresh_calls.load(Ordering::SeqCst), 1);

        let (_, stored) = db.get_account_credential(&key, &acc.id).expect("stored");
        match stored.payload {
            crate::domain::CredentialPayload::Token { access_token, .. } => {
                assert_eq!(access_token, "tok-refreshed");
            }
            _ => panic!("expected token"),
        }
        assert_eq!(
            db.get_account_summary(&acc.id).expect("summary").status,
            AccountStatus::Active
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归（A3）：批量领取在持锁刷新段内重读凭据必须走阻塞池。
    ///
    /// 备份/迁移持住存储连接锁时，若在 async 任务里同步重读凭据，current_thread
    /// 运行时会被整段冻住；这里在第二次冻结态复查（第 4 次取连接锁）刚拿到锁时
    /// 让另一个线程抢占连接锁，验证心跳任务仍能被调度。
    #[tokio::test(flavor = "current_thread")]
    async fn claim_batch_credential_reread_does_not_block_worker_when_db_lock_held() {
        let (db_path, db, key) = open_test_db();
        let acc = db
            .upsert_account(&key, Some("a1"), &token_env("tool_lock", "u1", "tok"))
            .unwrap()
            .id;
        // 把冻结标记撑大，拉长第二次 is_migration_frozen 持锁窗口，让抢锁线程稳定命中。
        let huge = "f".repeat(256 * 1024);
        db.set_setting(crate::commands::MIGRATION_FREEZE_KEY, &huge)
            .unwrap();
        db.reset_lock_wait_stats();

        let mut adapter = MockAdapter::new("tool_lock");
        adapter.refresh_fn = StdMutex::new(Box::new(|_| Ok(None)));
        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("tool_lock".to_string(), Arc::new(adapter));

        let gateway = Arc::new(crate::gateway::GatewayRuntime::new());
        gateway.set_backup_rwlock(Arc::new(tokio::sync::RwLock::new(())));
        let scheduler = Arc::new(AntiRiskScheduler::new());
        scheduler.set_refresh_gate(Arc::clone(&gateway));

        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_bg = Arc::clone(&ticks);
        let heartbeat = tokio::spawn(async move {
            loop {
                ticks_bg.fetch_add(1, Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });

        let db_holder = Arc::clone(&db);
        let holder = std::thread::spawn(move || {
            while db_holder.lock_wait_snapshot().acquisitions < 4 {
                std::hint::spin_loop();
            }
            db_holder.hold_connection_lock_for_test(Duration::from_millis(600));
        });

        let scheduler_task = Arc::clone(&scheduler);
        let db_task = Arc::clone(&db);
        let adapters_task = adapters.clone();
        let acc_task = acc.clone();
        let before = ticks.load(Ordering::Relaxed);
        let started = std::time::Instant::now();
        let handle = tokio::spawn(async move {
            let sink = MockEventSink::default();
            scheduler_task
                .run_daily_claim_batch_with_sink(
                    &sink,
                    &db_task,
                    &key,
                    &adapters_task,
                    vec![acc_task],
                    JitterConfig {
                        min_ms: 0,
                        max_ms: 0,
                    },
                    (0, 0),
                )
                .await
                .unwrap();
        });
        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("批量领取必须在连接锁释放后完成")
            .unwrap();
        let waited = started.elapsed();
        let during = ticks.load(Ordering::Relaxed) - before;
        holder.join().unwrap();
        heartbeat.abort();
        let _ = std::fs::remove_file(&db_path);

        assert!(
            waited >= Duration::from_millis(300),
            "用例必须真的等到了连接锁释放，否则是空测：{waited:?}"
        );
        assert!(
            during >= 30,
            "等锁期间运行时被冻住：心跳只走了 {during} 次（同步重读凭据会让它停在 0）"
        );
    }

    #[tokio::test]
    async fn frozen_claim_batch_reports_partial_completed_and_failure_outcome() {
        let (db_path, db, key) = open_test_db();
        let a1 = db
            .upsert_account(&key, Some("a1"), &token_env("tool_f", "u1", "t1"))
            .unwrap()
            .id;
        let a2 = db
            .upsert_account(&key, Some("a2"), &token_env("tool_f", "u2", "t2"))
            .unwrap()
            .id;
        db.set_setting(crate::commands::MIGRATION_FREEZE_KEY, "true")
            .unwrap();

        let adapter = MockAdapter::new("tool_f");
        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("tool_f".to_string(), Arc::new(adapter));

        let scheduler = AntiRiskScheduler::new();
        let sink = MockEventSink::default();
        scheduler
            .run_daily_claim_batch_with_sink(
                &sink,
                &db,
                &key,
                &adapters,
                vec![a1, a2],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
                (0, 0),
            )
            .await
            .unwrap();
        let _ = std::fs::remove_file(&db_path);

        let events = sink.progress.lock().unwrap();
        let done = events.last().expect("done event");
        assert_eq!(done.total, 2);
        assert_eq!(done.completed, 0);
        assert_eq!(done.outcome, Some(BatchOutcome::Failure));
        assert!(done
            .summary_text
            .as_deref()
            .unwrap()
            .starts_with("ERR_SCHEDULER_OPERATION_ABORTED|"));
    }

    #[tokio::test]
    async fn switch_batch_counts_restore_failure_in_switch_failed() {
        let (db_path, db, key) = open_test_db();
        let a_orig = db
            .upsert_account(&key, Some("orig"), &doubao_snapshot_env("u0", "t0"))
            .unwrap()
            .id;
        let a1 = db
            .upsert_account(&key, Some("acc1"), &doubao_snapshot_env("u1", "t1"))
            .unwrap()
            .id;
        db.set_active_on_client("doubaowork", &a_orig).unwrap();

        let mut adapter = MockAdapter::new("doubaowork");
        adapter.claim_fn = StdMutex::new(Box::new(|_cred, _pre| {
            Ok(ClaimResult {
                claimed: true,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ok".into(),
                reward: None,
                updated_quota: Some(snapshot(ClaimStatus::Claimed)),
            })
        }));
        let mut adapters: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
        adapters.insert("doubaowork".to_string(), Arc::new(adapter));

        let switcher = MockSwitcher::default();
        *switcher.fail_for.lock().unwrap() = vec![a_orig.clone()];

        let scheduler = AntiRiskScheduler::new();
        let sink = MockEventSink::default();
        scheduler
            .run_daily_claim_switch_batch_with_sink(
                &sink,
                &switcher,
                &db,
                &key,
                &adapters,
                vec![a1],
                JitterConfig {
                    min_ms: 0,
                    max_ms: 0,
                },
            )
            .await
            .unwrap();
        let _ = std::fs::remove_file(&db_path);

        let events = sink.progress.lock().unwrap();
        let done = events.last().expect("done event");
        assert_eq!(done.outcome, Some(BatchOutcome::Failure));
        assert_eq!(done.summary.as_ref().unwrap().switch_failed, 1);
    }
}
