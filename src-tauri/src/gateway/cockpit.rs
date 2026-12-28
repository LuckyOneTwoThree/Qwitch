//! 额度常驻感知与网关驾驶舱共享底座（M1/M2 共用单一真相源）。
//!
//! 本模块保持纯领域逻辑与轻量 trait 抽象，不直接依赖 `tauri::AppHandle`，
//! 方便在单元测试中完整覆盖瓶颈计算、多桶收敛、运行期 Override、熔断与周期去重。

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::domain::{
    AccountPool, AccountStatus, AccountSummary, AgentBindingStatus, AppSettingsDto, ClaimStatus,
    MemberTier, PoolMember, QuotaBucket, QuotaSnapshot,
};
use crate::gateway::scheduler::{
    collect_same_model_alternatives, find_model_policy, member_matches_model, model_ids_equivalent,
    select_candidates_for_request_with_override,
};
use crate::scheduler::AntiRiskScheduler;
use crate::storage::pools::StoredAgentBinding;
use crate::storage::QwitchDatabase;

/// 连续真实上游失败达到此阈值时，将健康状态升为 `error` 并置顶故障提示。
pub const CONSECUTIVE_FAILURE_ERROR_THRESHOLD: u32 = 3;
/// 连续失败计数衰减窗：超过此时长无新失败自动清零。
pub const FAILURE_DECAY_WINDOW_MS: i64 = 15 * 60 * 1000;
/// 被动单账号查额冷却窗（三级顺带刷新第 3 级）。
pub const PASSIVE_REFRESH_COOLDOWN_MS: i64 = 10 * 60 * 1000;
/// 「最近有流量」计划上下文选择窗口。
pub const RECENT_TRAFFIC_WINDOW_MS: i64 = 5 * 60 * 1000;
/// Agent 最近活跃状态窗口（10 分钟内有过请求视为 `active`）。
pub const AGENT_ACTIVE_WINDOW_MS: i64 = 10 * 60 * 1000;
/// Agent 实测输出速度展示有效期（24 小时无新有效样本自动隐藏）。
pub const AGENT_SPEED_STALE_MS: i64 = 24 * 60 * 60 * 1000;
/// 内存中保留的未关闭预警上限。
pub const MAX_ACTIVE_ALERTS: usize = 10;

/// 各 Agent 最近实测速度缓存：`agent_id -> (tps, ttft_ms, recorded_at_ms)`。
pub type AgentSpeedMap = HashMap<String, (u32, Option<u64>, i64)>;

/// 计算单次生成的输出 Token 速度（`tok/s`）。
/// 过滤掉过短样本（`< 8` 输出 tokens 或 `< 200ms` 生成时长），避免瞬时毛刺误导用户。
pub fn compute_output_tps(output_tokens: u64, gen_duration_ms: u64) -> Option<u32> {
    if output_tokens < 8 || gen_duration_ms < 200 {
        return None;
    }
    let tps = (output_tokens as f64 / (gen_duration_ms as f64 / 1000.0)).round();
    if !tps.is_finite() || tps <= 0.0 {
        return None;
    }
    Some((tps as u32).clamp(1, 9999))
}

/// 健康等级（严格绑定单一出口或故障状态，不跨工具聚合百分比）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum CockpitHealthLevel {
    Idle,
    Ok,
    Warn,
    Critical,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CockpitPlanOption {
    pub pool_id: String,
    pub pool_name: String,
    pub enabled: bool,
    pub has_in_flight: bool,
    pub last_traffic_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickSwitchCandidate {
    pub account_id: String,
    pub tool_id: String,
    pub label: String,
    pub tier: MemberTier,
    pub has_total: bool,
    pub remaining_percent: Option<u8>,
    pub quota_text: String,
    pub reset_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BottleneckSummary {
    pub pool_id: Option<String>,
    pub pool_name: Option<String>,
    pub model_id: Option<String>,
    pub account_id: String,
    pub tool_id: String,
    pub account_label: String,
    pub bucket_key: Option<String>,
    pub bucket_label: Option<String>,
    pub has_total: bool,
    pub remaining_percent: Option<u8>,
    pub quota_text: String,
    pub reset_at: Option<String>,
    pub fetched_at: Option<String>,
    pub consecutive_failures: u32,
    pub cooldown_until_ms: Option<i64>,
    pub same_model_alternatives: Vec<QuickSwitchCandidate>,
}

/// 进程内运行期手动切号 Override（不写 SQLite `pool_members.priority`）。
#[derive(Debug, Clone)]
pub struct ManualRouteOverride {
    pub pool_id: String,
    pub model_id: String,
    pub pinned_account_id: String,
    pub previous_account_id: String,
    pub pinned_at_ms: i64,
    pub previous_reset_at_at_switch: Option<String>,
    pub previous_bucket_key: Option<String>,
    /// 切走时原账号瓶颈桶的剩余百分比：仅当原账号当时确实偏低时，百分比回升才算恢复。
    pub previous_remaining_percent: Option<u8>,
    pub previous_recovered: bool,
    pub recovery_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManualRouteOverrideDto {
    pub pool_id: String,
    pub model_id: String,
    pub pinned_account_id: String,
    pub pinned_account_label: String,
    pub pinned_tool_id: String,
    pub previous_account_id: String,
    pub previous_account_label: String,
    pub pinned_at_ms: i64,
    pub previous_reset_at_at_switch: Option<String>,
    pub previous_recovered: bool,
    pub recovery_reason: Option<String>,
    /// 当 `pinned_account_id` 当前被硬过滤排除（冷却/过期/停用等）时为 `false`。
    pub effective: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InFlightRequestSummary {
    pub request_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub agent_name: String,
    pub pool_id: String,
    pub model: String,
    pub account_id: String,
    pub account_label: String,
    pub tool_id: String,
    pub started_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MiniAccountItem {
    pub account_id: String,
    pub tool_id: String,
    pub label: String,
    pub status: AccountStatus,
    pub has_total: bool,
    pub remaining_percent: Option<u8>,
    pub quota_text: String,
    pub reset_at: Option<String>,
    pub fetched_at: Option<String>,
    pub claim_status: ClaimStatus,
    #[serde(default)]
    pub pool_ids: Vec<String>,
}

/// 单个接入 Agent 的实时运行与额度摘要（多 Agent 并发 Focus Rail 与总览卡片数据源）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedAgentSummary {
    pub agent_id: String,
    pub agent_name: String,
    /// `"in_flight" | "paused" | "drifted" | "active" | "idle"`
    pub status: String,
    pub paused: bool,
    pub in_flight_count: usize,
    pub mounted_pool_ids: Vec<String>,
    pub active_pool_id: Option<String>,
    pub active_pool_name: Option<String>,
    pub active_model_id: Option<String>,
    pub active_account_id: Option<String>,
    pub active_account_label: Option<String>,
    pub active_tool_id: Option<String>,
    pub active_quota_text: Option<String>,
    pub active_remaining_percent: Option<u8>,
    pub active_has_total: bool,
    pub last_active_ms: Option<i64>,
    #[serde(default)]
    pub last_output_tps: Option<u32>,
    #[serde(default)]
    pub last_ttft_ms: Option<u64>,
    #[serde(default)]
    pub client_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottleneck: Option<BottleneckSummary>,
}

/// 进程内记录的 Agent 最近活动记录。
#[derive(Debug, Clone)]
pub struct AgentActivityRecord {
    pub pool_id: String,
    pub model_id: String,
    pub account_id: String,
    pub account_label: String,
    pub tool_id: String,
    pub last_active_ms: i64,
    pub last_output_tps: Option<u32>,
    pub last_ttft_ms: Option<u64>,
    pub last_speed_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CockpitAlertDto {
    pub id: String,
    /// `"low_quota" | "recovery" | "upstream_error"`
    pub kind: String,
    pub dedup_key: String,
    pub pool_id: Option<String>,
    pub pool_name: Option<String>,
    pub model_id: Option<String>,
    pub account_id: String,
    pub tool_id: String,
    pub account_label: String,
    pub bucket_label: Option<String>,
    pub remaining_percent: Option<u8>,
    pub quota_text: String,
    pub reset_at: Option<String>,
    pub fetched_at: Option<String>,
    pub recommended_account_id: Option<String>,
    pub recommended_account_label: Option<String>,
    pub previous_account_id: Option<String>,
    pub previous_account_label: Option<String>,
    pub recovery_reason: Option<String>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CockpitSnapshot {
    pub health_level: CockpitHealthLevel,
    #[serde(default)]
    pub gateway_running: bool,
    #[serde(default)]
    pub gateway_port: u16,
    #[serde(default)]
    pub connected_agents: Vec<ConnectedAgentSummary>,
    pub selected_pool_id: Option<String>,
    #[serde(default)]
    pub selected_agent_id: Option<String>,
    pub available_plans: Vec<CockpitPlanOption>,
    pub bottleneck: Option<BottleneckSummary>,
    pub active_overrides: Vec<ManualRouteOverrideDto>,
    pub in_flight_requests: Vec<InFlightRequestSummary>,
    pub paused_agents: Vec<String>,
    pub mini_accounts: Vec<MiniAccountItem>,
    pub active_alerts: Vec<CockpitAlertDto>,
    pub generated_at_ms: i64,
}

/// 供 `GatewayRuntime` 回调宿主层（Tauri 事件、原生通知与后台查额资源）。
/// 通过 trait 解耦，确保网关单测无需启动 Tauri runtime。
pub trait CockpitEventSink: Send + Sync {
    fn schedule_snapshot_emit(&self);
    fn emit_alert(&self, alert: &CockpitAlertDto);
    fn send_os_notification(&self, title: &str, body: &str);
    fn has_visible_consumer(&self) -> bool;
    fn db(&self) -> Option<Arc<QwitchDatabase>>;
    fn master_key(&self) -> Option<[u8; 32]>;
    fn scheduler(&self) -> Option<Arc<AntiRiskScheduler>>;
    fn backup_rwlock(&self) -> Option<Arc<tokio::sync::RwLock<()>>>;
}

/// 计算单账号当前最紧迫的额度桶（绝不跨账号/跨工具聚合百分比）。
///
/// 规则：
/// - 优先从 `has_total && total > 0` 的桶中选择 `remaining / total` 最低者；并列取 `reset_at` 最早者；
/// - 若所有桶均为 `has_total == false`（如 LobsterAI 跨池积分），返回剩余绝对值最小者且 `remaining_percent = None`。
#[derive(Debug, Clone)]
pub struct AccountBottleneckBucket {
    pub bucket_key: Option<String>,
    pub bucket_label: Option<String>,
    pub has_total: bool,
    pub remaining: f64,
    pub remaining_percent: Option<u8>,
    pub quota_text: String,
    pub reset_at: Option<String>,
}

fn format_number_compact(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    let rounded = v.round();
    if (v - rounded).abs() < 0.05 {
        format!("{:.0}", rounded.max(0.0))
    } else {
        format!("{:.1}", v.max(0.0))
    }
}

fn format_bucket_text(bucket: &QuotaBucket) -> String {
    let rem = format_number_compact(bucket.remaining);
    if bucket.has_total && bucket.total > 0.0 {
        let pct = ((bucket.remaining / bucket.total) * 100.0)
            .clamp(0.0, 100.0)
            .round() as u8;
        if bucket.unit.trim().is_empty() {
            format!("{pct}%")
        } else {
            format!("{pct}% ({rem}/{})", format_number_compact(bucket.total))
        }
    } else if bucket.unit.trim().is_empty() {
        rem
    } else {
        format!("{rem} {}", bucket.unit.trim())
    }
}

fn bucket_percent(bucket: &QuotaBucket) -> Option<u8> {
    if bucket.has_total && bucket.total > 0.0 {
        Some(
            ((bucket.remaining / bucket.total) * 100.0)
                .clamp(0.0, 100.0)
                .round() as u8,
        )
    } else {
        None
    }
}

pub fn pick_account_bottleneck_bucket(quota: Option<&QuotaSnapshot>) -> AccountBottleneckBucket {
    let Some(snap) = quota else {
        return AccountBottleneckBucket {
            bucket_key: None,
            bucket_label: None,
            has_total: false,
            remaining: f64::INFINITY,
            remaining_percent: None,
            quota_text: "--".to_string(),
            reset_at: None,
        };
    };

    let with_total: Vec<&QuotaBucket> = snap
        .buckets
        .iter()
        .filter(|b| b.has_total && b.total > 0.0)
        .collect();

    if !with_total.is_empty() {
        let best = with_total
            .into_iter()
            .min_by(|a, b| {
                let ra = (a.remaining / a.total).clamp(0.0, 1.0);
                let rb = (b.remaining / b.total).clamp(0.0, 1.0);
                ra.total_cmp(&rb).then_with(|| {
                    match (a.reset_at.as_deref(), b.reset_at.as_deref()) {
                        (Some(x), Some(y)) => x.cmp(y),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    }
                })
            })
            .expect("with_total non-empty");
        return AccountBottleneckBucket {
            bucket_key: Some(best.key.clone()),
            bucket_label: Some(best.label.clone()),
            has_total: true,
            remaining: best.remaining,
            remaining_percent: bucket_percent(best),
            quota_text: format_bucket_text(best),
            reset_at: best.reset_at.clone(),
        };
    }

    if let Some(best) = snap
        .buckets
        .iter()
        .min_by(|a, b| a.remaining.total_cmp(&b.remaining))
    {
        return AccountBottleneckBucket {
            bucket_key: Some(best.key.clone()),
            bucket_label: Some(best.label.clone()),
            has_total: false,
            remaining: best.remaining,
            remaining_percent: None,
            quota_text: format_bucket_text(best),
            reset_at: best.reset_at.clone(),
        };
    }

    AccountBottleneckBucket {
        bucket_key: None,
        bucket_label: None,
        has_total: false,
        remaining: f64::INFINITY,
        remaining_percent: None,
        quota_text: "--".to_string(),
        reset_at: None,
    }
}

/// 生成北京时间（CST +08:00）自然日字符串 `YYYY-MM-DD`。
pub fn cst_date_string(now_ms: i64) -> String {
    let offset = FixedOffset::east_opt(8 * 3600).expect("valid CST offset");
    DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_else(Utc::now)
        .with_timezone(&offset)
        .format("%Y-%m-%d")
        .to_string()
}

/// 生成低额度提醒去重键：有 `reset_at` 按重置周期去重，无则按 CST 自然日兜底。
pub fn low_quota_dedup_key(
    account_id: &str,
    bucket_key: Option<&str>,
    reset_at: Option<&str>,
    now_ms: i64,
) -> String {
    let bk = bucket_key.unwrap_or("default");
    if let Some(reset) = reset_at.map(str::trim).filter(|s| !s.is_empty()) {
        format!("low:{account_id}:{bk}:{reset}")
    } else {
        format!("low:{account_id}:{bk}:cst:{}", cst_date_string(now_ms))
    }
}

/// 生成恢复回切提醒去重键：每次手动切出最多提醒一次。
pub fn recovery_dedup_key(
    pool_id: &str,
    model_id: &str,
    previous_account_id: &str,
    pinned_at_ms: i64,
) -> String {
    format!("recover:{pool_id}:{model_id}:{previous_account_id}:{pinned_at_ms}")
}

/// 生成连续上游故障去重键（按 CST 小时聚合防轰炸）。
pub fn upstream_error_dedup_key(account_id: &str, now_ms: i64) -> String {
    let offset = FixedOffset::east_opt(8 * 3600).expect("valid CST offset");
    let hour = DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_else(Utc::now)
        .with_timezone(&offset)
        .format("%Y-%m-%d-%H")
        .to_string();
    format!("err:{account_id}:cst:{hour}")
}

/// 按时间衰减规则读取账号连续失败次数。
pub fn effective_failure_count(
    failures: &HashMap<String, (u32, i64, String)>,
    account_id: &str,
    now_ms: i64,
) -> u32 {
    match failures.get(account_id) {
        Some((count, last_ms, _)) if now_ms.saturating_sub(*last_ms) <= FAILURE_DECAY_WINDOW_MS => {
            *count
        }
        _ => 0,
    }
}

/// 按设计 §4.2 规则判定单个账号的健康等级。
fn account_health_level(
    bucket: &AccountBottleneckBucket,
    consecutive_failures: u32,
    cooldown_until_ms: Option<i64>,
    now_ms: i64,
    threshold_pct: u8,
) -> CockpitHealthLevel {
    if consecutive_failures >= CONSECUTIVE_FAILURE_ERROR_THRESHOLD {
        return CockpitHealthLevel::Error;
    }
    if cooldown_until_ms.is_some_and(|until| until > now_ms) {
        return CockpitHealthLevel::Critical;
    }
    if bucket.has_total {
        if let Some(pct) = bucket.remaining_percent {
            if pct == 0 {
                return CockpitHealthLevel::Critical;
            }
            if pct <= threshold_pct {
                return CockpitHealthLevel::Warn;
            }
            return CockpitHealthLevel::Ok;
        }
    } else if bucket.remaining.is_finite() && bucket.remaining <= 0.0 {
        return CockpitHealthLevel::Critical;
    }
    CockpitHealthLevel::Ok
}

/// `compute_cockpit_snapshot` 的运行态输入视图。
pub struct CockpitRuntimeView<'a> {
    pub gateway_running: bool,
    pub gateway_port: u16,
    pub cooldowns: &'a HashMap<String, i64>,
    pub manual_overrides: &'a HashMap<(String, String), ManualRouteOverride>,
    pub in_flight: &'a [InFlightRequestSummary],
    pub paused_agents: &'a HashSet<String>,
    pub consecutive_failures: &'a HashMap<String, (u32, i64, String)>,
    pub recent_pool_traffic: &'a HashMap<String, i64>,
    pub recent_model_by_pool: &'a HashMap<String, String>,
    pub recent_agent_activity: &'a HashMap<String, AgentActivityRecord>,
    pub session_affinity: Option<&'a HashMap<String, String>>,
    pub active_alerts: &'a [CockpitAlertDto],
    pub selected_pool_id: Option<&'a str>,
    pub selected_agent_id: Option<&'a str>,
    pub running_clients: Option<&'a HashSet<String>>,
    pub running_agents: Option<&'a HashSet<String>>,
    pub fallback_agent_speeds: Option<&'a AgentSpeedMap>,
}

fn pool_is_bound(pool_id: &str, bindings: &[StoredAgentBinding]) -> bool {
    bindings
        .iter()
        .any(|b| b.mounted_pool_ids.iter().any(|pid| pid == pool_id))
}

fn pool_disabled_models(pool: &AccountPool) -> HashSet<&str> {
    pool.model_policies
        .iter()
        .filter(|p| !p.enabled)
        .map(|p| p.model_id.as_str())
        .collect()
}

/// 汇总启用方案中受「跳过桌面端活跃账号」约束、需要探测桌面客户端运行态的出口工具 ID。
/// 胶囊快照与 `cockpit_quick_switch` 校验复用同一套探测口径，避免把真实可用的活跃账号误跳过。
pub fn active_desktop_client_tool_ids(pools: &[AccountPool]) -> HashSet<String> {
    let mut tools = HashSet::new();
    for pool in pools
        .iter()
        .filter(|p| p.enabled && p.skip_active_client_account)
    {
        for m in &pool.members {
            if m.enabled
                && m.is_active_on_client.unwrap_or(false)
                && !crate::plugins::registry::global_egress_concurrent_with_desktop_client(
                    &m.tool_id,
                )
            {
                tools.insert(m.tool_id.clone());
            }
        }
    }
    tools
}

fn member_has_active_model(m: &PoolMember, disabled_models: &HashSet<&str>) -> bool {
    m.enabled
        && m.supported_models
            .iter()
            .any(|mid| !disabled_models.contains(mid.as_str()))
}

fn max_account_any_cooldown(
    cooldowns: &HashMap<String, i64>,
    account_id: &str,
    member_cool: Option<i64>,
) -> Option<i64> {
    let model_prefix = format!("{account_id}::model::");
    cooldowns
        .iter()
        .filter(|(k, _)| k.starts_with(&model_prefix))
        .map(|(_, v)| *v)
        .chain(cooldowns.get(account_id).copied())
        .chain(member_cool)
        .max()
}

fn pool_urgency_rank(
    pool: &AccountPool,
    accounts_by_id: &HashMap<&str, &AccountSummary>,
    rt: &CockpitRuntimeView<'_>,
    now_ms: i64,
    threshold_pct: u8,
) -> CockpitHealthLevel {
    let disabled_models = pool_disabled_models(pool);
    let mut worst = CockpitHealthLevel::Idle;
    for m in &pool.members {
        if !member_has_active_model(m, &disabled_models) {
            continue;
        }
        if matches!(
            m.account_status.as_deref(),
            Some("disabled") | Some("expired") | Some("risk_paused")
        ) {
            continue;
        }
        let acc = accounts_by_id.get(m.account_id.as_str()).copied();
        let bucket = pick_account_bottleneck_bucket(acc.and_then(|a| a.latest_quota.as_ref()));
        let fails = effective_failure_count(rt.consecutive_failures, &m.account_id, now_ms);
        let cool = m
            .supported_models
            .iter()
            .filter(|mid| !disabled_models.contains(mid.as_str()))
            .filter_map(|mid| {
                account_cooldown_until(rt.cooldowns, &m.account_id, Some(mid), m.cooldown_until_ms)
            })
            .max();
        let lvl = account_health_level(&bucket, fails, cool, now_ms, threshold_pct);
        if lvl > worst {
            worst = lvl;
        }
    }
    worst
}

fn find_matching_manual_override<'a>(
    overrides: &'a HashMap<(String, String), ManualRouteOverride>,
    pool_id: &str,
    model_id: &str,
) -> Option<&'a ManualRouteOverride> {
    if let Some(exact) = overrides.get(&(pool_id.to_string(), model_id.to_string())) {
        return Some(exact);
    }
    overrides
        .values()
        .filter(|ov| ov.pool_id == pool_id && model_ids_equivalent(&ov.model_id, model_id))
        .max_by_key(|ov| ov.pinned_at_ms)
}

fn is_model_active_in_pool(pool: &AccountPool, model_id: &str) -> bool {
    let trimmed = model_id.trim();
    if trimmed.is_empty() {
        return false;
    }
    if find_model_policy(pool, trimmed).is_some_and(|p| !p.enabled) {
        return false;
    }
    pool.members.iter().any(|m| {
        m.enabled
            && !matches!(
                m.account_status.as_deref(),
                Some("disabled") | Some("expired") | Some("risk_paused")
            )
            && member_matches_model(m, trimmed)
    })
}

fn pick_model_for_pool(
    pool: &AccountPool,
    agent_id: Option<&str>,
    bindings: &[StoredAgentBinding],
    rt: &CockpitRuntimeView<'_>,
) -> Option<String> {
    let prefix = format!("{}::", pool.id);
    // 优先使用指定 Agent 的模型上下文，避免多 Agent 共享方案时互相覆盖。
    if let Some(aid) = agent_id {
        if let Some(req) = rt
            .in_flight
            .iter()
            .find(|r| r.agent_id == aid && r.pool_id == pool.id)
        {
            if !req.model.trim().is_empty() {
                return Some(req.model.clone());
            }
        }
        if let Some(act) = rt.recent_agent_activity.get(aid) {
            if act.pool_id == pool.id && is_model_active_in_pool(pool, &act.model_id) {
                return Some(act.model_id.clone());
            }
        }
        if let Some(b) = bindings.iter().find(|b| b.agent_id.as_str() == aid) {
            if let Some(key) = b.default_model_key.as_deref() {
                if let Some(model) = key.strip_prefix(&prefix) {
                    if is_model_active_in_pool(pool, model) {
                        return Some(model.to_string());
                    }
                }
            }
        }
    }
    if let Some(req) = rt.in_flight.iter().find(|r| r.pool_id == pool.id) {
        if !req.model.trim().is_empty() {
            return Some(req.model.clone());
        }
    }
    if let Some(m) = rt.recent_model_by_pool.get(&pool.id) {
        if is_model_active_in_pool(pool, m) {
            return Some(m.clone());
        }
    }
    for b in bindings {
        if let Some(key) = b.default_model_key.as_deref() {
            if let Some(model) = key.strip_prefix(&prefix) {
                if is_model_active_in_pool(pool, model) {
                    return Some(model.to_string());
                }
            }
        }
    }
    None
}

fn resolve_cockpit_session_key(
    pool_id: &str,
    model_id: &str,
    agent_id: Option<&str>,
    affinity_map: &HashMap<String, String>,
) -> String {
    if let Some(aid) = agent_id {
        let preferred = format!("{aid}::default");
        let preferred_full = format!("{pool_id}::{model_id}::{preferred}");
        if affinity_map.contains_key(&preferred_full) {
            return preferred;
        }
        let prefix = format!("{pool_id}::{model_id}::");
        let agent_prefix = format!("{prefix}{aid}::");
        if let Some(k) = affinity_map.keys().find(|k| k.starts_with(&agent_prefix)) {
            if let Some(suffix) = k.strip_prefix(&prefix) {
                return suffix.to_string();
            }
        }
        preferred
    } else {
        "default".to_string()
    }
}

fn member_to_quick_switch(
    m: &PoolMember,
    accounts_by_id: &HashMap<&str, &AccountSummary>,
) -> QuickSwitchCandidate {
    let acc = accounts_by_id.get(m.account_id.as_str()).copied();
    let bucket = pick_account_bottleneck_bucket(acc.and_then(|a| a.latest_quota.as_ref()));
    QuickSwitchCandidate {
        account_id: m.account_id.clone(),
        tool_id: m.tool_id.clone(),
        label: m.label.clone(),
        tier: m.tier,
        has_total: bucket.has_total,
        remaining_percent: bucket.remaining_percent,
        quota_text: if bucket.quota_text == "--" {
            m.quota_text.clone()
        } else {
            bucket.quota_text
        },
        reset_at: bucket.reset_at,
    }
}

type ScoredPoolMember<'a> = (
    &'a PoolMember,
    Option<&'a AccountSummary>,
    AccountBottleneckBucket,
    u32,
    Option<i64>,
    CockpitHealthLevel,
);

fn account_cooldown_until(
    cooldowns: &HashMap<String, i64>,
    account_id: &str,
    model_id: Option<&str>,
    member_cool: Option<i64>,
) -> Option<i64> {
    match model_id {
        Some(model_id) => crate::gateway::scheduler::effective_member_cooldown(
            cooldowns,
            account_id,
            model_id,
            member_cool,
        ),
        None => [cooldowns.get(account_id).copied(), member_cool]
            .into_iter()
            .flatten()
            .max(),
    }
}

fn score_pool_member<'a>(
    m: &'a PoolMember,
    accounts_by_id: &HashMap<&'a str, &'a AccountSummary>,
    rt: &CockpitRuntimeView<'_>,
    now_ms: i64,
    threshold_pct: u8,
    model_id: Option<&str>,
) -> ScoredPoolMember<'a> {
    let acc = accounts_by_id.get(m.account_id.as_str()).copied();
    let bucket = pick_account_bottleneck_bucket(acc.and_then(|a| a.latest_quota.as_ref()));
    let fails = effective_failure_count(rt.consecutive_failures, &m.account_id, now_ms);
    let cool = account_cooldown_until(rt.cooldowns, &m.account_id, model_id, m.cooldown_until_ms);
    let lvl = account_health_level(&bucket, fails, cool, now_ms, threshold_pct);
    (m, acc, bucket, fails, cool, lvl)
}

fn compute_pool_bottleneck(
    pool: &AccountPool,
    agent_id: Option<&str>,
    bindings: &[StoredAgentBinding],
    accounts_by_id: &HashMap<&str, &AccountSummary>,
    rt: &CockpitRuntimeView<'_>,
    now_ms: i64,
    threshold_pct: u8,
) -> Option<(BottleneckSummary, CockpitHealthLevel)> {
    let disabled_models = pool_disabled_models(pool);
    let mut model_id = pick_model_for_pool(pool, agent_id, bindings, rt);
    let all_enabled_members: Vec<&PoolMember> = pool
        .members
        .iter()
        .filter(|m| member_has_active_model(m, &disabled_models))
        .filter(|m| {
            !matches!(
                m.account_status.as_deref(),
                Some("disabled") | Some("expired") | Some("risk_paused")
            )
        })
        .collect();
    let candidate_members: Vec<&PoolMember> = if let Some(mid) = model_id.as_deref() {
        let matched: Vec<&PoolMember> = all_enabled_members
            .iter()
            .copied()
            .filter(|m| member_matches_model(m, mid))
            .collect();
        if matched.is_empty() {
            model_id = None;
            all_enabled_members
        } else {
            matched
        }
    } else {
        all_enabled_members
    };

    let score_member = |m, model_id: Option<&str>| {
        score_pool_member(m, accounts_by_id, rt, now_ms, threshold_pct, model_id)
    };

    let mut effective_model_id = model_id.or_else(|| {
        candidate_members
            .iter()
            .flat_map(|m| m.supported_models.iter())
            .find(|mid| {
                !disabled_models.contains(mid.as_str())
                    && find_model_policy(pool, mid).is_none_or(|p| p.enabled)
            })
            .cloned()
    });

    // 真实出口判定优先级：
    // 1. 当前在飞请求（匹配 pool_id 及指定 agent_id）
    // 2. 真实调度器 `select_candidates_for_request_with_override` 返回的首选可用候选
    // 3. 仅当无可用候选或无有效模型时，回退最差健康/最早恢复诊断视图
    let in_flight_picked = rt
        .in_flight
        .iter()
        .find(|r| r.pool_id == pool.id && agent_id.is_none_or(|aid| r.agent_id == aid))
        .and_then(|r| {
            pool.members
                .iter()
                .find(|m| m.account_id == r.account_id)
                .map(|m| {
                    if !r.model.trim().is_empty() {
                        effective_model_id = Some(r.model.clone());
                    }
                    score_member(m, effective_model_id.as_deref())
                })
        });

    let scheduler_picked = if in_flight_picked.is_none() {
        effective_model_id.clone().and_then(|mid| {
            let empty_affinity = HashMap::new();
            let affinity_map = rt.session_affinity.unwrap_or(&empty_affinity);
            let session_key = resolve_cockpit_session_key(&pool.id, &mid, agent_id, affinity_map);
            let pinned_override_id =
                find_matching_manual_override(rt.manual_overrides, &pool.id, &mid)
                    .map(|ov| ov.pinned_account_id.as_str());
            let mut plan = select_candidates_for_request_with_override(
                pool,
                &mid,
                Some(&session_key),
                rt.cooldowns,
                affinity_map,
                now_ms,
                None,
                rt.running_clients,
                pinned_override_id,
            );
            if plan.candidates.is_empty() {
                return None;
            }
            if plan.used_explicit_fallback {
                effective_model_id = Some(plan.effective_model.clone());
                if let Some(fb_ov) = find_matching_manual_override(
                    rt.manual_overrides,
                    &pool.id,
                    &plan.effective_model,
                ) {
                    if let Some(idx) = plan
                        .candidates
                        .iter()
                        .position(|c| c.account_id == fb_ov.pinned_account_id)
                    {
                        if idx > 0 {
                            let chosen = plan.candidates.remove(idx);
                            plan.candidates.insert(0, chosen);
                        }
                    }
                }
            }
            let winner_id = &plan.candidates[0].account_id;
            pool.members
                .iter()
                .find(|m| m.account_id == *winner_id)
                .map(|m| score_member(m, effective_model_id.as_deref()))
        })
    } else {
        None
    };

    let picked = in_flight_picked.or(scheduler_picked).or_else(|| {
        candidate_members
            .into_iter()
            .map(|m| score_member(m, effective_model_id.as_deref()))
            .max_by(|a, b| {
                // 全部候选被硬过滤阻塞时的诊断兜底：保证严格弱序（避免跨工具Equal破坏传递性）。
                // 依次按：最严重健康等级 -> 重置更早 -> 工具 ID -> 同工具内剩余百分比更低 -> 优先级更高。
                a.5.cmp(&b.5)
                    .then_with(
                        || match (a.2.reset_at.as_deref(), b.2.reset_at.as_deref()) {
                            (Some(ra), Some(rb)) => rb.cmp(ra),
                            (Some(_), None) => std::cmp::Ordering::Greater,
                            (None, Some(_)) => std::cmp::Ordering::Less,
                            (None, None) => std::cmp::Ordering::Equal,
                        },
                    )
                    .then_with(|| a.0.tool_id.cmp(&b.0.tool_id))
                    .then_with(|| match (a.2.remaining_percent, b.2.remaining_percent) {
                        (Some(pa), Some(pb)) => pb.cmp(&pa),
                        (Some(_), None) => std::cmp::Ordering::Greater,
                        (None, Some(_)) => std::cmp::Ordering::Less,
                        (None, None) => std::cmp::Ordering::Equal,
                    })
                    .then_with(|| b.0.priority.cmp(&a.0.priority))
            })
    });

    let (m, acc, bucket, fails, cool, lvl) = picked?;
    let effective_model_id = effective_model_id.or_else(|| {
        m.supported_models
            .iter()
            .find(|mid| !disabled_models.contains(mid.as_str()))
            .cloned()
    });
    let same_model_alternatives = if let Some(mid) = effective_model_id.as_deref() {
        collect_same_model_alternatives(
            pool,
            mid,
            &m.account_id,
            rt.cooldowns,
            now_ms,
            rt.running_clients,
        )
        .into_iter()
        .map(|alt| member_to_quick_switch(&alt, accounts_by_id))
        .collect()
    } else {
        Vec::new()
    };
    Some((
        BottleneckSummary {
            pool_id: Some(pool.id.clone()),
            pool_name: Some(pool.name.clone()),
            model_id: effective_model_id,
            account_id: m.account_id.clone(),
            tool_id: m.tool_id.clone(),
            account_label: m.label.clone(),
            bucket_key: bucket.bucket_key,
            bucket_label: bucket.bucket_label,
            has_total: bucket.has_total,
            remaining_percent: bucket.remaining_percent,
            quota_text: bucket.quota_text,
            reset_at: bucket.reset_at,
            fetched_at: acc
                .and_then(|a| a.latest_quota.as_ref())
                .map(|q| q.fetched_at.clone()),
            consecutive_failures: fails,
            cooldown_until_ms: cool.filter(|u| *u > now_ms),
            same_model_alternatives,
        },
        lvl,
    ))
}

/// 生成供主窗口轻处置条与 M2 悬浮胶囊共用的单一 `CockpitSnapshot`。
pub fn compute_cockpit_snapshot(
    pools: &[AccountPool],
    bindings: &[StoredAgentBinding],
    accounts: &[AccountSummary],
    settings: &AppSettingsDto,
    rt: &CockpitRuntimeView<'_>,
    now_ms: i64,
) -> CockpitSnapshot {
    let threshold_pct = settings.quota_alert_threshold_percent.clamp(5, 50);
    let accounts_by_id: HashMap<&str, &AccountSummary> =
        accounts.iter().map(|a| (a.id.as_str(), a)).collect();

    let in_flight_pools: HashSet<&str> = rt.in_flight.iter().map(|r| r.pool_id.as_str()).collect();
    let available_plans: Vec<CockpitPlanOption> = pools
        .iter()
        .filter(|p| p.enabled)
        .map(|p| CockpitPlanOption {
            pool_id: p.id.clone(),
            pool_name: p.name.clone(),
            enabled: p.enabled,
            has_in_flight: in_flight_pools.contains(p.id.as_str()),
            last_traffic_ms: rt.recent_pool_traffic.get(&p.id).copied(),
        })
        .collect();

    // 选择观察的活跃计划：用户显式选中（若聚焦了 Agent 则校验仍在其挂载列表） > 在飞请求 > 近 5 分钟流量（仅限已绑定） > 告警最急 > 首个已绑定启用计划
    let active_pools: Vec<&AccountPool> = pools.iter().filter(|p| p.enabled).collect();
    let selected_pool: Option<&AccountPool> = rt
        .selected_pool_id
        .and_then(|sel| {
            if let Some(aid) = rt.selected_agent_id {
                if let Some(b) = bindings.iter().find(|b| b.agent_id.as_str() == aid) {
                    if !b.mounted_pool_ids.is_empty()
                        && !b.mounted_pool_ids.iter().any(|pid| pid == sel)
                    {
                        return None;
                    }
                }
            }
            active_pools.iter().copied().find(|p| p.id == sel)
        })
        .or_else(|| {
            active_pools
                .iter()
                .copied()
                .find(|p| in_flight_pools.contains(p.id.as_str()))
        })
        .or_else(|| {
            active_pools
                .iter()
                .copied()
                .filter(|p| pool_is_bound(&p.id, bindings))
                .filter_map(|p| {
                    let ts = rt.recent_pool_traffic.get(&p.id).copied()?;
                    (now_ms.saturating_sub(ts) <= RECENT_TRAFFIC_WINDOW_MS).then_some((ts, p))
                })
                .max_by_key(|(ts, _)| *ts)
                .map(|(_, p)| p)
        })
        .or_else(|| {
            active_pools
                .iter()
                .copied()
                .filter(|p| pool_is_bound(&p.id, bindings))
                .max_by_key(|p| pool_urgency_rank(p, &accounts_by_id, rt, now_ms, threshold_pct))
                .filter(|p| {
                    pool_urgency_rank(p, &accounts_by_id, rt, now_ms, threshold_pct)
                        >= CockpitHealthLevel::Warn
                })
        })
        .or_else(|| {
            active_pools
                .iter()
                .copied()
                .find(|p| pool_is_bound(&p.id, bindings))
        });

    let mut health_level = CockpitHealthLevel::Idle;
    let bottleneck: Option<BottleneckSummary> = if let Some(pool) = selected_pool {
        if let Some((b, lvl)) = compute_pool_bottleneck(
            pool,
            rt.selected_agent_id,
            bindings,
            &accounts_by_id,
            rt,
            now_ms,
            threshold_pct,
        ) {
            health_level = lvl;
            Some(b)
        } else {
            None
        }
    } else {
        // 无活跃计划：退化为所有已启用账号中最早恢复 / 最紧迫单一出口。
        let picked = accounts
            .iter()
            .filter(|a| a.status == AccountStatus::Active)
            .map(|a| {
                let bucket = pick_account_bottleneck_bucket(a.latest_quota.as_ref());
                let fails = effective_failure_count(rt.consecutive_failures, &a.id, now_ms);
                let cool = max_account_any_cooldown(rt.cooldowns, &a.id, None);
                let lvl = account_health_level(&bucket, fails, cool, now_ms, threshold_pct);
                (a, bucket, fails, cool, lvl)
            })
            .max_by(|a, b| {
                a.4.cmp(&b.4)
                    .then_with(
                        || match (a.1.reset_at.as_deref(), b.1.reset_at.as_deref()) {
                            (Some(ra), Some(rb)) => rb.cmp(ra),
                            (Some(_), None) => std::cmp::Ordering::Greater,
                            (None, Some(_)) => std::cmp::Ordering::Less,
                            (None, None) => std::cmp::Ordering::Equal,
                        },
                    )
                    .then_with(|| match (a.1.remaining_percent, b.1.remaining_percent) {
                        (Some(pa), Some(pb)) => pb.cmp(&pa),
                        (Some(_), None) => std::cmp::Ordering::Greater,
                        (None, Some(_)) => std::cmp::Ordering::Less,
                        (None, None) => std::cmp::Ordering::Equal,
                    })
            });

        if let Some((a, bucket, fails, cool, lvl)) = picked {
            health_level = lvl;
            Some(BottleneckSummary {
                pool_id: None,
                pool_name: None,
                model_id: None,
                account_id: a.id.clone(),
                tool_id: a.tool_id.clone(),
                account_label: a.label.clone(),
                bucket_key: bucket.bucket_key,
                bucket_label: bucket.bucket_label,
                has_total: bucket.has_total,
                remaining_percent: bucket.remaining_percent,
                quota_text: bucket.quota_text,
                reset_at: bucket.reset_at,
                fetched_at: a.latest_quota.as_ref().map(|q| q.fetched_at.clone()),
                consecutive_failures: fails,
                cooldown_until_ms: cool.filter(|u| *u > now_ms),
                same_model_alternatives: Vec::new(),
            })
        } else {
            None
        }
    };

    // 构建活跃 Override 视图，标注 `effective` 是否仍通过全部硬过滤。
    let mut active_overrides: Vec<ManualRouteOverrideDto> = rt
        .manual_overrides
        .values()
        .map(|ov| {
            let pool_opt = pools.iter().find(|p| p.id == ov.pool_id);
            let effective = pool_opt.is_some_and(|pool| {
                collect_same_model_alternatives(
                    pool,
                    &ov.model_id,
                    "",
                    rt.cooldowns,
                    now_ms,
                    rt.running_clients,
                )
                .iter()
                .any(|m| m.account_id == ov.pinned_account_id)
            });
            let pinned_acc = accounts_by_id.get(ov.pinned_account_id.as_str()).copied();
            let prev_acc = accounts_by_id.get(ov.previous_account_id.as_str()).copied();
            ManualRouteOverrideDto {
                pool_id: ov.pool_id.clone(),
                model_id: ov.model_id.clone(),
                pinned_account_id: ov.pinned_account_id.clone(),
                pinned_account_label: pinned_acc
                    .map(|a| a.label.clone())
                    .unwrap_or_else(|| ov.pinned_account_id.clone()),
                pinned_tool_id: pinned_acc.map(|a| a.tool_id.clone()).unwrap_or_default(),
                previous_account_id: ov.previous_account_id.clone(),
                previous_account_label: prev_acc
                    .map(|a| a.label.clone())
                    .unwrap_or_else(|| ov.previous_account_id.clone()),
                pinned_at_ms: ov.pinned_at_ms,
                previous_reset_at_at_switch: ov.previous_reset_at_at_switch.clone(),
                previous_recovered: ov.previous_recovered,
                recovery_reason: ov.recovery_reason.clone(),
                effective,
            }
        })
        .collect();
    active_overrides.sort_by_key(|a| std::cmp::Reverse(a.pinned_at_ms));

    let mut paused_agents: Vec<String> = rt.paused_agents.iter().cloned().collect();
    paused_agents.sort();

    // 构建账号 -> 已启用号池 ID 列表，供胶囊按聚焦 Agent 的方案筛选账号。
    // 仅计入 enabled=true 且至少包含一个未禁用模型的成员（移出方案时仅清空 supported_models）。
    let mut account_pool_ids: HashMap<&str, Vec<String>> = HashMap::new();
    for pool in &active_pools {
        let disabled_models = pool_disabled_models(pool);
        for m in &pool.members {
            if !member_has_active_model(m, &disabled_models) {
                continue;
            }
            let entry = account_pool_ids.entry(m.account_id.as_str()).or_default();
            if !entry.iter().any(|id| id == &pool.id) {
                entry.push(pool.id.clone());
            }
        }
    }

    let mini_accounts: Vec<MiniAccountItem> = accounts
        .iter()
        .filter(|a| a.status != AccountStatus::Disabled)
        .map(|a| {
            let bucket = pick_account_bottleneck_bucket(a.latest_quota.as_ref());
            MiniAccountItem {
                account_id: a.id.clone(),
                tool_id: a.tool_id.clone(),
                label: a.label.clone(),
                status: a.status.clone(),
                has_total: bucket.has_total,
                remaining_percent: bucket.remaining_percent,
                quota_text: bucket.quota_text,
                reset_at: bucket.reset_at,
                fetched_at: a.latest_quota.as_ref().map(|q| q.fetched_at.clone()),
                claim_status: a
                    .latest_quota
                    .as_ref()
                    .map(|q| q.claim_status.clone())
                    .unwrap_or(ClaimStatus::Unknown),
                pool_ids: account_pool_ids
                    .get(a.id.as_str())
                    .cloned()
                    .unwrap_or_default(),
            }
        })
        .collect();

    let in_flight_requests: Vec<InFlightRequestSummary> = rt
        .in_flight
        .iter()
        .map(|r| {
            let mut copy = r.clone();
            if copy.agent_name.trim().is_empty() {
                copy.agent_name = crate::plugins::global_plugin_display_name(&r.agent_id)
                    .unwrap_or_else(|| r.agent_id.clone());
            }
            copy
        })
        .collect();

    // 汇总已接入或有运行态活动的 Agent。
    let pools_by_id: HashMap<&str, &AccountPool> = active_pools
        .iter()
        .copied()
        .map(|p| (p.id.as_str(), p))
        .collect();
    let bindings_by_id: HashMap<&str, &StoredAgentBinding> =
        bindings.iter().map(|b| (b.agent_id.as_str(), b)).collect();
    let mut agent_id_set: HashSet<String> = HashSet::new();
    for b in bindings {
        if !b.mounted_pool_ids.is_empty() {
            agent_id_set.insert(b.agent_id.as_str().to_string());
        }
    }
    for r in &in_flight_requests {
        agent_id_set.insert(r.agent_id.clone());
    }
    for pid in rt.paused_agents {
        agent_id_set.insert(pid.clone());
    }

    let mut connected_agents: Vec<ConnectedAgentSummary> = agent_id_set
        .into_iter()
        .map(|agent_id| {
            let binding = bindings_by_id.get(agent_id.as_str()).copied();
            let agent_name = crate::plugins::global_plugin_display_name(&agent_id)
                .unwrap_or_else(|| agent_id.clone());
            let matching_in_flight: Vec<&InFlightRequestSummary> = in_flight_requests
                .iter()
                .filter(|r| r.agent_id == agent_id)
                .collect();
            let in_flight_count = matching_in_flight.len();
            let paused = rt.paused_agents.contains(&agent_id);
            let activity = rt.recent_agent_activity.get(&agent_id);
            let binding_hit_ms = binding
                .and_then(|b| b.last_hit_at.as_deref())
                .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
                .map(|dt| dt.timestamp_millis());
            let last_active_ms = [activity.map(|a| a.last_active_ms), binding_hit_ms]
                .into_iter()
                .flatten()
                .max();
            let status = if in_flight_count > 0 {
                "in_flight"
            } else if paused {
                "paused"
            } else if binding.is_some_and(|b| b.status == AgentBindingStatus::Drifted) {
                "drifted"
            } else if last_active_ms
                .is_some_and(|ts| now_ms.saturating_sub(ts) <= AGENT_ACTIVE_WINDOW_MS)
            {
                "active"
            } else {
                "idle"
            }
            .to_string();

            let mounted_pool_ids = binding
                .map(|b| b.mounted_pool_ids.clone())
                .unwrap_or_default();

            let active_pool_id = matching_in_flight
                .first()
                .map(|r| r.pool_id.clone())
                .filter(|pid| pools_by_id.contains_key(pid.as_str()))
                .or_else(|| {
                    activity.map(|a| a.pool_id.clone()).filter(|pid| {
                        pools_by_id.contains_key(pid.as_str())
                            && mounted_pool_ids.iter().any(|m| m == pid)
                    })
                })
                .or_else(|| {
                    mounted_pool_ids
                        .iter()
                        .find(|pid| pools_by_id.contains_key(pid.as_str()))
                        .cloned()
                });
            let active_pool_name = active_pool_id
                .as_deref()
                .and_then(|pid| pools_by_id.get(pid))
                .map(|p| p.name.clone());

            let agent_bottleneck = active_pool_id
                .as_deref()
                .and_then(|pid| pools_by_id.get(pid).copied())
                .and_then(|pool| {
                    compute_pool_bottleneck(
                        pool,
                        Some(&agent_id),
                        bindings,
                        &accounts_by_id,
                        rt,
                        now_ms,
                        threshold_pct,
                    )
                    .map(|(b, _)| b)
                });

            let active_model_id = matching_in_flight
                .first()
                .filter(|r| active_pool_id.as_deref() == Some(r.pool_id.as_str()))
                .map(|r| r.model.clone())
                .filter(|m| !m.trim().is_empty())
                .or_else(|| agent_bottleneck.as_ref().and_then(|b| b.model_id.clone()))
                .or_else(|| {
                    let pool = active_pool_id
                        .as_deref()
                        .and_then(|pid| pools_by_id.get(pid).copied());
                    binding
                        .and_then(|b| b.default_model_key.as_deref())
                        .map(|key| {
                            key.split_once("::")
                                .map(|(_, m)| m)
                                .unwrap_or(key)
                                .to_string()
                        })
                        .filter(|m| {
                            !m.trim().is_empty()
                                && pool.is_none_or(|p| is_model_active_in_pool(p, m))
                        })
                });

            let (active_account_id, active_account_label, active_tool_id) = if let Some(req) =
                matching_in_flight
                    .first()
                    .filter(|r| !r.account_id.is_empty())
            {
                (
                    Some(req.account_id.clone()),
                    Some(req.account_label.clone()),
                    Some(req.tool_id.clone()),
                )
            } else if let Some(bn) = agent_bottleneck.as_ref() {
                (
                    Some(bn.account_id.clone()),
                    Some(bn.account_label.clone()),
                    Some(bn.tool_id.clone()),
                )
            } else {
                (None, None, None)
            };

            let (active_quota_text, active_remaining_percent, active_has_total) = active_account_id
                .as_deref()
                .and_then(|aid| accounts_by_id.get(aid).copied())
                .map(|acc| {
                    let b = pick_account_bottleneck_bucket(acc.latest_quota.as_ref());
                    (Some(b.quota_text), b.remaining_percent, b.has_total)
                })
                .unwrap_or((None, None, false));

            let (last_output_tps, last_ttft_ms) = activity
                .filter(|a| {
                    a.last_output_tps.is_some()
                        && a.last_speed_ms
                            .is_some_and(|ts| now_ms.saturating_sub(ts) <= AGENT_SPEED_STALE_MS)
                })
                .map(|a| (a.last_output_tps, a.last_ttft_ms))
                .or_else(|| {
                    rt.fallback_agent_speeds
                        .and_then(|m| m.get(&agent_id))
                        .filter(|(_, _, ts_ms)| {
                            *ts_ms > 0 && now_ms.saturating_sub(*ts_ms) <= AGENT_SPEED_STALE_MS
                        })
                        .map(|(tps, ttft, _)| (Some(*tps), *ttft))
                })
                .unwrap_or((None, None));

            let client_running = rt.running_agents.is_some_and(|set| set.contains(&agent_id));
            ConnectedAgentSummary {
                agent_id,
                agent_name,
                status,
                paused,
                in_flight_count,
                mounted_pool_ids,
                active_pool_id,
                active_pool_name,
                active_model_id,
                active_account_id,
                active_account_label,
                active_tool_id,
                active_quota_text,
                active_remaining_percent,
                active_has_total,
                last_active_ms,
                last_output_tps,
                last_ttft_ms,
                client_running,
                bottleneck: agent_bottleneck,
            }
        })
        .collect();

    connected_agents.sort_by(|a, b| {
        let rank = |s: &ConnectedAgentSummary| -> u8 {
            if s.in_flight_count > 0 {
                0
            } else if s.paused {
                1
            } else if s.status == "active" || s.client_running {
                2
            } else if s.status == "drifted" {
                3
            } else {
                4
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| b.in_flight_count.cmp(&a.in_flight_count))
            .then_with(|| b.last_active_ms.cmp(&a.last_active_ms))
            .then_with(|| a.agent_name.cmp(&b.agent_name))
    });

    CockpitSnapshot {
        health_level,
        gateway_running: rt.gateway_running,
        gateway_port: rt.gateway_port,
        connected_agents,
        selected_pool_id: selected_pool.map(|p| p.id.clone()),
        selected_agent_id: rt.selected_agent_id.map(str::to_string),
        available_plans,
        bottleneck,
        active_overrides,
        in_flight_requests,
        paused_agents,
        mini_accounts,
        active_alerts: rt.active_alerts.to_vec(),
        generated_at_ms: now_ms,
    }
}

/// 判断当前瓶颈是否需要发送低额度提醒。
///
/// 健康等级为 `Critical` 也可能来自冷却中（429 / 风控）或误触发，不能直接等同于低额度；
/// 必须按单一出口的真实口径判定：
/// - 有总量桶：剩余百分比 `<= 阈值`；
/// - 无总量余额型桶（积分等）：仅在真正耗尽（`Critical`）且非冷却、非连续失败导致时提醒。
pub fn bottleneck_needs_low_quota_alert(
    level: CockpitHealthLevel,
    bn: &BottleneckSummary,
    threshold_pct: u8,
    now_ms: i64,
) -> bool {
    let threshold = threshold_pct.clamp(5, 50);
    if bn.has_total {
        return bn.remaining_percent.is_some_and(|pct| pct <= threshold);
    }
    level == CockpitHealthLevel::Critical
        && bn.consecutive_failures < CONSECUTIVE_FAILURE_ERROR_THRESHOLD
        && !bn.cooldown_until_ms.is_some_and(|until| until > now_ms)
}

/// 检查手动切走的原账号是否已通过额度刷新恢复（`reset_at` 变更或剩余回到安全阈值 + 15% 以上）。
pub fn has_quota_recovered(
    ov: &ManualRouteOverride,
    quota: Option<&QuotaSnapshot>,
    threshold_pct: u8,
) -> bool {
    let Some(snap) = quota else {
        return false;
    };
    let bucket = if let Some(key) = ov.previous_bucket_key.as_deref() {
        let Some(found) = snap.buckets.iter().find(|b| b.key == key) else {
            return false;
        };
        found
    } else if let Some(first) = snap.buckets.iter().find(|b| b.has_total && b.total > 0.0) {
        first
    } else {
        return false;
    };
    if let (Some(old_reset), Some(new_reset)) = (
        ov.previous_reset_at_at_switch.as_deref(),
        bucket.reset_at.as_deref(),
    ) {
        if old_reset != new_reset {
            return true;
        }
    }
    if let Some(pct) = bucket_percent(bucket) {
        let threshold = threshold_pct.clamp(5, 50);
        let safe_line = threshold.saturating_add(15).min(100);
        let was_low = ov
            .previous_remaining_percent
            .is_some_and(|prev| prev <= threshold);
        if was_low && pct >= safe_line {
            return true;
        }
    }
    false
}

/// 判断一次失败是否应计入「连续真实上游失败」计数。
/// 排除客户端 400、用户手动暂停、以及下游主动断连。
pub fn is_countable_upstream_failure(status_code: Option<u16>, reason: &str) -> bool {
    if reason.contains("ERR_GATEWAY_AGENT_PAUSED")
        || reason.contains("ERR_GATEWAY_DOWNSTREAM_DISCONNECTED")
    {
        return false;
    }
    !matches!(
        status_code,
        Some(400) | Some(404) | Some(405) | Some(413) | Some(422)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AffinityMode, PoolStrategy};

    fn make_bucket(
        key: &str,
        rem: f64,
        total: f64,
        reset_at: Option<&str>,
        has_total: bool,
    ) -> QuotaBucket {
        QuotaBucket {
            key: key.into(),
            label: key.into(),
            used: (total - rem).max(0.0),
            total,
            remaining: rem,
            unit: "pts".into(),
            reset_at: reset_at.map(str::to_string),
            has_total,
        }
    }

    fn make_account(
        id: &str,
        tool_id: &str,
        label: &str,
        buckets: Vec<QuotaBucket>,
    ) -> AccountSummary {
        AccountSummary {
            id: id.into(),
            tool_id: tool_id.into(),
            label: label.into(),
            label_key: None,
            label_params: None,
            account_name: None,
            uid_masked: "u***".into(),
            email_masked: None,
            status: AccountStatus::Active,
            is_active_on_client: false,
            has_local_snapshot: false,
            has_api_token: true,
            device_id_masked: None,
            device_type: None,
            latest_quota: Some(QuotaSnapshot {
                plan_name: None,
                claim_status: ClaimStatus::Unknown,
                buckets,
                fetched_at: "2026-12-21T03:00:00Z".into(),
            }),
            last_claimed_at: None,
            credential_expires_at: None,
            renewal_mode: None,
            updated_at: "2026-12-21T03:00:00Z".into(),
        }
    }

    #[test]
    fn multi_bucket_picks_lowest_percent_then_earliest_reset_and_skips_no_total_percent() {
        let q = QuotaSnapshot {
            plan_name: None,
            claim_status: ClaimStatus::Unknown,
            buckets: vec![
                make_bucket("weekly", 30.0, 100.0, Some("2026-12-25T00:00:00Z"), true),
                make_bucket("5h_b", 15.0, 100.0, Some("2026-12-21T08:00:00Z"), true),
                make_bucket("5h_a", 15.0, 100.0, Some("2026-12-21T05:00:00Z"), true),
            ],
            fetched_at: "2026-12-21T03:00:00Z".into(),
        };
        let picked = pick_account_bottleneck_bucket(Some(&q));
        assert_eq!(picked.bucket_key.as_deref(), Some("5h_a"));
        assert_eq!(picked.remaining_percent, Some(15));

        let balance_only = QuotaSnapshot {
            plan_name: None,
            claim_status: ClaimStatus::Unknown,
            buckets: vec![make_bucket("credits", 120.0, 0.0, None, false)],
            fetched_at: "2026-12-21T03:00:00Z".into(),
        };
        let b = pick_account_bottleneck_bucket(Some(&balance_only));
        assert!(!b.has_total);
        assert_eq!(b.remaining_percent, None);
        assert_eq!(
            account_health_level(&b, 0, None, 1_000, 20),
            CockpitHealthLevel::Ok
        );
        let empty_balance = QuotaSnapshot {
            plan_name: None,
            claim_status: ClaimStatus::Unknown,
            buckets: vec![make_bucket("credits", 0.0, 0.0, None, false)],
            fetched_at: "2026-12-21T03:00:00Z".into(),
        };
        let eb = pick_account_bottleneck_bucket(Some(&empty_balance));
        assert_eq!(
            account_health_level(&eb, 0, None, 1_000, 20),
            CockpitHealthLevel::Critical
        );
    }

    #[test]
    fn dedup_keys_follow_reset_window_and_cst_day_fallback() {
        let now_ms = DateTime::parse_from_rfc3339("2026-12-21T02:00:00Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(
            low_quota_dedup_key("acc1", Some("5h"), Some("2026-12-21T05:00:00Z"), now_ms),
            "low:acc1:5h:2026-12-21T05:00:00Z"
        );
        assert_eq!(
            low_quota_dedup_key("acc1", Some("daily"), None, now_ms),
            "low:acc1:daily:cst:2026-12-21"
        );
        assert_eq!(
            recovery_dedup_key("p1", "claude-sonnet", "acc1", 999),
            "recover:p1:claude-sonnet:acc1:999"
        );
    }

    #[test]
    fn failure_counter_decays_after_15_minutes_and_excludes_client_400_and_pause() {
        let mut failures = HashMap::new();
        let now = 10_000_000_i64;
        failures.insert("a1".into(), (3, now - 60_000, "502".into()));
        assert_eq!(effective_failure_count(&failures, "a1", now), 3);
        failures.insert(
            "a2".into(),
            (3, now - FAILURE_DECAY_WINDOW_MS - 1, "502".into()),
        );
        assert_eq!(effective_failure_count(&failures, "a2", now), 0);

        assert!(!is_countable_upstream_failure(Some(400), "bad request"));
        assert!(!is_countable_upstream_failure(
            Some(403),
            "ERR_GATEWAY_AGENT_PAUSED"
        ));
        assert!(!is_countable_upstream_failure(
            None,
            "ERR_GATEWAY_DOWNSTREAM_DISCONNECTED|eof"
        ));
        assert!(is_countable_upstream_failure(Some(502), "bad gateway"));
    }

    #[test]
    fn snapshot_selects_bottleneck_and_marks_invalid_override_ineffective() {
        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "primary".into(),
            name: "Primary".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![
                PoolMember {
                    id: "m1".into(),
                    account_id: "a1".into(),
                    tool_id: "trae_cn".into(),
                    label: "A1".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["gpt-5".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 0,
                    quota_percent: 12,
                    quota_text: "12%".into(),
                    quota_sort_value: 12.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m2".into(),
                    account_id: "a2".into(),
                    tool_id: "trae_cn".into(),
                    label: "A2".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["gpt-5".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 1,
                    quota_percent: 80,
                    quota_text: "80%".into(),
                    quota_sort_value: 80.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        let accounts = vec![
            make_account(
                "a1",
                "trae_cn",
                "A1",
                vec![make_bucket("5h", 12.0, 100.0, None, true)],
            ),
            make_account(
                "a2",
                "trae_cn",
                "A2",
                vec![make_bucket("5h", 80.0, 100.0, None, true)],
            ),
        ];
        let mut cooldowns = HashMap::new();
        cooldowns.insert("a2".into(), now_ms + 60_000);
        let mut overrides = HashMap::new();
        overrides.insert(
            ("p1".into(), "gpt-5".into()),
            ManualRouteOverride {
                pool_id: "p1".into(),
                model_id: "gpt-5".into(),
                pinned_account_id: "a2".into(),
                previous_account_id: "a1".into(),
                pinned_at_ms: now_ms - 5_000,
                previous_reset_at_at_switch: None,
                previous_bucket_key: Some("5h".into()),
                previous_remaining_percent: Some(10),
                previous_recovered: false,
                recovery_reason: None,
            },
        );
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let agent_activity = HashMap::new();
        let paused = HashSet::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &agent_activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: None,
            selected_agent_id: None,
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &[pool],
            &[],
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        assert_eq!(snap.health_level, CockpitHealthLevel::Critical);
        assert_eq!(snap.active_overrides.len(), 1);
        assert!(!snap.active_overrides[0].effective);
    }

    fn make_bottleneck_for_alert(
        has_total: bool,
        remaining_percent: Option<u8>,
        consecutive_failures: u32,
        cooldown_until_ms: Option<i64>,
    ) -> BottleneckSummary {
        BottleneckSummary {
            pool_id: Some("p1".into()),
            pool_name: Some("Default".into()),
            model_id: Some("gpt-5".into()),
            account_id: "a1".into(),
            tool_id: "trae_cn".into(),
            account_label: "A1".into(),
            bucket_key: Some("5h".into()),
            bucket_label: Some("5h".into()),
            has_total,
            remaining_percent,
            quota_text: "85%".into(),
            reset_at: None,
            fetched_at: None,
            consecutive_failures,
            cooldown_until_ms,
            same_model_alternatives: Vec::new(),
        }
    }

    #[test]
    fn low_quota_alert_requires_actual_low_quota_not_cooldown_critical() {
        let now = 1_000_000_i64;
        let healthy_cooling = make_bottleneck_for_alert(true, Some(85), 0, Some(now + 60_000));
        assert!(!bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Critical,
            &healthy_cooling,
            20,
            now
        ));

        let healthy = make_bottleneck_for_alert(true, Some(21), 0, None);
        assert!(!bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Warn,
            &healthy,
            20,
            now
        ));

        let low = make_bottleneck_for_alert(true, Some(12), 0, None);
        assert!(bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Warn,
            &low,
            20,
            now
        ));
        let edge = make_bottleneck_for_alert(true, Some(20), 0, None);
        assert!(bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Critical,
            &edge,
            20,
            now
        ));

        // 无总量余额桶：冷却 / 连续失败触发的 Critical 不误判，真正耗尽才提醒
        let no_total_cooling = make_bottleneck_for_alert(false, None, 0, Some(now + 1));
        assert!(!bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Critical,
            &no_total_cooling,
            20,
            now
        ));
        let no_total_failing =
            make_bottleneck_for_alert(false, None, CONSECUTIVE_FAILURE_ERROR_THRESHOLD, None);
        assert!(!bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Critical,
            &no_total_failing,
            20,
            now
        ));
        let no_total_exhausted = make_bottleneck_for_alert(false, None, 0, None);
        assert!(bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Critical,
            &no_total_exhausted,
            20,
            now
        ));

        // 阈值按 5..=50 钳制
        assert!(bottleneck_needs_low_quota_alert(
            CockpitHealthLevel::Warn,
            &healthy,
            90,
            now
        ));
    }

    #[test]
    fn active_desktop_client_tools_respects_pool_switch_member_flags_and_capability() {
        fn member(id: &str, tool_id: &str, active: bool, enabled: bool) -> PoolMember {
            PoolMember {
                id: id.into(),
                account_id: format!("acc-{id}"),
                tool_id: tool_id.into(),
                label: id.into(),
                uid_masked: "u***".into(),
                supported_models: vec!["gpt-5".into()],
                tier: MemberTier::T1Primary,
                channel: crate::domain::UpstreamChannel::RustNative,
                enabled,
                priority: 0,
                quota_percent: 50,
                quota_text: "50%".into(),
                quota_sort_value: 50.0,
                cooldown_until_ms: None,
                is_active_on_client: Some(active),
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: None,
            }
        }
        fn pool(id: &str, enabled: bool, skip: bool, members: Vec<PoolMember>) -> AccountPool {
            AccountPool {
                id: id.into(),
                slug: id.into(),
                name: id.into(),
                description: String::new(),
                scene_tag: "coding".into(),
                enabled,
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::Session,
                skip_active_client_account: skip,
                cooldown_seconds: 60,
                auto_refresh_on_401: true,
                fallback_api_key_enabled: false,
                model_policies: Vec::new(),
                members,
                today_requests: 0,
                today_failovers: 0,
                cache_hit_rate: 0,
                created_at: "2026-12-01T00:00:00Z".into(),
            }
        }
        let pools = vec![
            pool(
                "p1",
                true,
                true,
                vec![
                    member("m1", "trae_cn", true, true),
                    // 具备并发能力，不受跳过约束
                    member("m2", "github_copilot", true, true),
                    member("m3", "workbuddy", true, true),
                    member("m4", "trae_cn", false, true),
                    member("m5", "claude_sub", true, false),
                ],
            ),
            // 未开启跳过开关的方案不参与探测
            pool(
                "p2",
                true,
                false,
                vec![member("m6", "workbuddy_ai", true, true)],
            ),
            // 已停用方案不参与探测
            pool(
                "p3",
                false,
                true,
                vec![member("m7", "minimax_code_cn", true, true)],
            ),
        ];
        let tools = active_desktop_client_tool_ids(&pools);
        assert_eq!(
            tools,
            HashSet::from(["trae_cn".to_string(), "workbuddy".to_string()])
        );
    }

    #[test]
    fn urgency_rank_ignores_expired_or_disabled_members_like_bottleneck() {
        let now_ms = 1_766_300_000_000_i64;
        let mut member = PoolMember {
            id: "m1".into(),
            account_id: "a1".into(),
            tool_id: "trae_cn".into(),
            label: "A1".into(),
            uid_masked: "u***".into(),
            supported_models: vec!["gpt-5".into()],
            tier: MemberTier::T1Primary,
            channel: crate::domain::UpstreamChannel::RustNative,
            enabled: true,
            priority: 0,
            quota_percent: 5,
            quota_text: "5%".into(),
            quota_sort_value: 5.0,
            cooldown_until_ms: None,
            is_active_on_client: Some(false),
            account_status: Some("expired".into()),
            code_arts_mode: None,
            last_latency_ms: None,
        };
        let mut pool = AccountPool {
            id: "p1".into(),
            slug: "p1".into(),
            name: "P1".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![member.clone()],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        let account = make_account(
            "a1",
            "trae_cn",
            "A1",
            vec![make_bucket("5h", 5.0, 100.0, None, true)],
        );
        let accounts_by_id: HashMap<&str, &AccountSummary> = HashMap::from([("a1", &account)]);
        let cooldowns = HashMap::new();
        let overrides = HashMap::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let activity = HashMap::new();
        let paused = HashSet::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: None,
            selected_agent_id: None,
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };

        assert_eq!(
            pool_urgency_rank(&pool, &accounts_by_id, &rt, now_ms, 20),
            CockpitHealthLevel::Idle
        );

        member.account_status = Some("active".into());
        pool.members = vec![member];
        assert_eq!(
            pool_urgency_rank(&pool, &accounts_by_id, &rt, now_ms, 20),
            CockpitHealthLevel::Warn
        );
    }

    #[test]
    fn recovery_detection_requires_previous_low_quota_or_reset_change() {
        let make_override = |prev_pct: Option<u8>| ManualRouteOverride {
            pool_id: "p1".into(),
            model_id: "gpt-5".into(),
            pinned_account_id: "a2".into(),
            previous_account_id: "a1".into(),
            pinned_at_ms: 1_000,
            previous_reset_at_at_switch: Some("2026-12-22T00:00:00Z".into()),
            previous_bucket_key: Some("5h".into()),
            previous_remaining_percent: prev_pct,
            previous_recovered: false,
            recovery_reason: None,
        };
        let snap_at = |reset: &str, rem: f64| QuotaSnapshot {
            plan_name: None,
            claim_status: ClaimStatus::Unknown,
            buckets: vec![make_bucket("5h", rem, 100.0, Some(reset), true)],
            fetched_at: "2026-12-21T03:00:00Z".into(),
        };

        let ov_low = make_override(Some(10));
        // 原账号确实低额度且回升到安全线以上 → 恢复
        assert!(has_quota_recovered(
            &ov_low,
            Some(&snap_at("2026-12-22T00:00:00Z", 40.0)),
            20
        ));
        assert!(!has_quota_recovered(
            &ov_low,
            Some(&snap_at("2026-12-22T00:00:00Z", 25.0)),
            20
        ));
        // 配额窗口重置时间变化 → 恢复
        assert!(has_quota_recovered(
            &ov_low,
            Some(&snap_at("2026-12-23T00:00:00Z", 25.0)),
            20
        ));

        // 切走时本来余量健康（如仅因冷却切走）→ 不因仍处高位而误报恢复
        let ov_healthy = make_override(Some(85));
        assert!(!has_quota_recovered(
            &ov_healthy,
            Some(&snap_at("2026-12-22T00:00:00Z", 90.0)),
            20
        ));

        // 无切走时百分比记录 → 不靠百分比推断恢复
        let ov_unknown = make_override(None);
        assert!(!has_quota_recovered(
            &ov_unknown,
            Some(&snap_at("2026-12-22T00:00:00Z", 90.0)),
            20
        ));

        // 显式记录的 previous_bucket_key 在新快照里缺失 → 不回退到其它桶误判恢复
        let other_bucket_snap = QuotaSnapshot {
            plan_name: None,
            claim_status: ClaimStatus::Unknown,
            buckets: vec![make_bucket(
                "monthly",
                100.0,
                100.0,
                Some("2026-12-29T00:00:00Z"),
                true,
            )],
            fetched_at: "2026-12-21T03:00:00Z".into(),
        };
        assert!(!has_quota_recovered(&ov_low, Some(&other_bucket_snap), 20));
    }

    #[test]
    fn pool_urgency_rank_detects_model_scoped_cooldown() {
        let now_ms = 1_766_300_000_000_i64;
        let mut cooldowns = HashMap::new();
        cooldowns.insert(
            crate::gateway::scheduler::model_cooldown_key("a1", "gpt-5"),
            now_ms + 60_000,
        );
        let overrides = HashMap::new();
        let paused = HashSet::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let activity = HashMap::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: None,
            selected_agent_id: None,
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let member = PoolMember {
            id: "m1".into(),
            account_id: "a1".into(),
            tool_id: "codex_sub".into(),
            label: "A1".into(),
            uid_masked: "u***".into(),
            supported_models: vec!["gpt-5".into()],
            tier: MemberTier::T1Primary,
            channel: crate::domain::UpstreamChannel::RustNative,
            enabled: true,
            priority: 100,
            quota_percent: 80,
            quota_text: "80%".into(),
            quota_sort_value: 80.0,
            cooldown_until_ms: None,
            is_active_on_client: Some(false),
            account_status: Some("active".into()),
            code_arts_mode: None,
            last_latency_ms: None,
        };
        let pool = AccountPool {
            id: "p1".into(),
            slug: "primary".into(),
            name: "Primary".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![member],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: String::new(),
        };
        let accounts_by_id = HashMap::new();
        assert_eq!(
            pool_urgency_rank(&pool, &accounts_by_id, &rt, now_ms, 20),
            CockpitHealthLevel::Critical
        );
    }

    #[test]
    fn manual_override_beats_affinity_and_clear_purges_session_affinity() {
        use crate::gateway::scheduler::select_candidates_for_request_with_override;
        use crate::gateway::GatewayRuntime;

        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "primary".into(),
            name: "Primary".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![
                PoolMember {
                    id: "m1".into(),
                    account_id: "a1".into(),
                    tool_id: "trae_cn".into(),
                    label: "A1".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["gpt-5".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 0,
                    quota_percent: 80,
                    quota_text: "80%".into(),
                    quota_sort_value: 80.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m2".into(),
                    account_id: "a2".into(),
                    tool_id: "trae_cn".into(),
                    label: "A2".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["gpt-5".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 1,
                    quota_percent: 80,
                    quota_text: "80%".into(),
                    quota_sort_value: 80.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        let mut affinity = HashMap::new();
        affinity.insert("p1::gpt-5::s1".into(), "a1".into());
        let cooldowns = HashMap::new();

        // Override beats session affinity.
        let plan = select_candidates_for_request_with_override(
            &pool,
            "gpt-5",
            Some("s1"),
            &cooldowns,
            &affinity,
            now_ms,
            None,
            None,
            Some("a2"),
        );
        assert_eq!(plan.candidates[0].account_id, "a2");
        assert!(!plan.cache_affinity_hit);

        // Hard filter still blocks cooling override (no cross-model/filter bypass).
        let mut cooling = HashMap::new();
        cooling.insert("a2".into(), now_ms + 60_000);
        let fallback_plan = select_candidates_for_request_with_override(
            &pool,
            "gpt-5",
            Some("s1"),
            &cooling,
            &affinity,
            now_ms,
            None,
            None,
            Some("a2"),
        );
        assert_eq!(fallback_plan.candidates[0].account_id, "a1");

        // Clearing override also purges matching (pool_id, model_id) affinity entries.
        let rt = Arc::new(GatewayRuntime::new());
        {
            let mut g = rt.inner.lock().unwrap();
            g.session_affinity
                .insert("p1::gpt-5::s1".into(), "a2".into());
            g.affinity_order.push_back("p1::gpt-5::s1".into());
            g.session_affinity
                .insert("p1::other-model::s1".into(), "a2".into());
            g.affinity_order.push_back("p1::other-model::s1".into());
        }
        rt.clear_manual_override("p1", "gpt-5");
        let g = rt.inner.lock().unwrap();
        assert!(!g.session_affinity.contains_key("p1::gpt-5::s1"));
        assert!(g.session_affinity.contains_key("p1::other-model::s1"));
    }

    #[tokio::test]
    async fn pause_agent_aborts_matching_in_flight_stream_and_toggles_state() {
        use crate::gateway::GatewayRuntime;

        let rt = Arc::new(GatewayRuntime::new());
        let (_g1, rx1) = rt.register_in_flight(InFlightRequestSummary {
            request_id: "r1".into(),
            agent_id: "claude_code".into(),
            agent_name: "Claude Code".into(),
            pool_id: "p1".into(),
            model: "claude-sonnet".into(),
            account_id: "a1".into(),
            account_label: "A1".into(),
            tool_id: "claude_sub".into(),
            started_at_ms: 1_000,
        });
        let (_g2, rx2) = rt.register_in_flight(InFlightRequestSummary {
            request_id: "r2".into(),
            agent_id: "opencode".into(),
            agent_name: "OpenCode".into(),
            pool_id: "p1".into(),
            model: "gpt-5".into(),
            account_id: "a2".into(),
            account_label: "A2".into(),
            tool_id: "trae_cn".into(),
            started_at_ms: 1_000,
        });

        assert!(!rt.is_agent_paused("claude_code"));
        assert_eq!(rt.pause_agent("claude_code"), 1);
        assert!(rt.is_agent_paused("claude_code"));
        assert!(*rx1.borrow());
        assert!(!*rx2.borrow());

        assert!(rt.resume_agent("claude_code"));
        assert!(!rt.is_agent_paused("claude_code"));
    }

    #[test]
    fn connected_agents_sorts_in_flight_paused_active_idle_and_populates_pool_ids() {
        use crate::domain::{AgentBindingOptions, AgentId};

        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "coding".into(),
            name: "Coding".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![PoolMember {
                id: "m1".into(),
                account_id: "a1".into(),
                tool_id: "trae_cn".into(),
                label: "A1".into(),
                uid_masked: "u***".into(),
                supported_models: vec!["gpt-5".into()],
                tier: MemberTier::T1Primary,
                channel: crate::domain::UpstreamChannel::RustNative,
                enabled: true,
                priority: 0,
                quota_percent: 65,
                quota_text: "65%".into(),
                quota_sort_value: 65.0,
                cooldown_until_ms: None,
                is_active_on_client: Some(false),
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: None,
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        let accounts = vec![make_account(
            "a1",
            "trae_cn",
            "A1",
            vec![make_bucket("5h", 65.0, 100.0, None, true)],
        )];
        let bindings = vec![
            StoredAgentBinding {
                agent_id: AgentId::new("idle_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: Some("p1::gpt-5".into()),
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("active_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: Some("p1::gpt-5".into()),
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("paused_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("flight_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
        ];
        let in_flight = vec![InFlightRequestSummary {
            request_id: "r1".into(),
            agent_id: "flight_agent".into(),
            agent_name: "Flight Agent".into(),
            pool_id: "p1".into(),
            model: "gpt-5".into(),
            account_id: "a1".into(),
            account_label: "A1".into(),
            tool_id: "trae_cn".into(),
            started_at_ms: now_ms - 1_000,
        }];
        let mut paused = HashSet::new();
        paused.insert("paused_agent".to_string());
        let mut activity = HashMap::new();
        activity.insert(
            "active_agent".to_string(),
            AgentActivityRecord {
                pool_id: "p1".into(),
                model_id: "gpt-5".into(),
                account_id: "a1".into(),
                account_label: "A1".into(),
                tool_id: "trae_cn".into(),
                last_active_ms: now_ms - 30_000,
                last_output_tps: None,
                last_ttft_ms: None,
                last_speed_ms: None,
            },
        );
        let cooldowns = HashMap::new();
        let overrides = HashMap::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &in_flight,
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: None,
            selected_agent_id: None,
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &[pool],
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        assert!(snap.gateway_running);
        assert_eq!(snap.gateway_port, 8187);
        assert_eq!(snap.mini_accounts[0].pool_ids, vec!["p1".to_string()]);
        let ids: Vec<&str> = snap
            .connected_agents
            .iter()
            .map(|a| a.agent_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec!["flight_agent", "paused_agent", "active_agent", "idle_agent"]
        );
        assert_eq!(snap.connected_agents[0].status, "in_flight");
        assert_eq!(snap.connected_agents[1].status, "paused");
        assert_eq!(snap.connected_agents[2].status, "active");
        assert_eq!(snap.connected_agents[3].status, "idle");
        assert_eq!(
            snap.connected_agents[3].active_model_id.as_deref(),
            Some("gpt-5")
        );
    }

    #[test]
    fn client_running_agent_ranks_above_plain_idle_agent() {
        use crate::domain::{AgentBindingOptions, AgentId};
        let now_ms = 1_766_300_000_000_i64;
        let bindings = vec![
            StoredAgentBinding {
                agent_id: AgentId::new("aaa_idle").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("zzz_running").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
        ];
        let mut running_agents = HashSet::new();
        running_agents.insert("zzz_running".to_string());
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &HashMap::new(),
            manual_overrides: &HashMap::new(),
            in_flight: &[],
            paused_agents: &HashSet::new(),
            consecutive_failures: &HashMap::new(),
            recent_pool_traffic: &HashMap::new(),
            recent_model_by_pool: &HashMap::new(),
            recent_agent_activity: &HashMap::new(),
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: None,
            selected_agent_id: None,
            running_clients: None,
            running_agents: Some(&running_agents),
            fallback_agent_speeds: None,
        };
        let snap =
            compute_cockpit_snapshot(&[], &bindings, &[], &AppSettingsDto::default(), &rt, now_ms);
        assert_eq!(snap.connected_agents[0].agent_id, "zzz_running");
        assert!(snap.connected_agents[0].client_running);
        assert_eq!(snap.connected_agents[1].agent_id, "aaa_idle");
        assert!(!snap.connected_agents[1].client_running);
    }

    #[test]
    fn bottleneck_and_alternatives_stay_scoped_to_active_model_provider() {
        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "coding".into(),
            name: "Coding".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![
                PoolMember {
                    id: "m_trae".into(),
                    account_id: "trae-1".into(),
                    tool_id: "trae_cn".into(),
                    label: "Trae-Main".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["trae_cn/glm-4.6".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 0,
                    quota_percent: 14,
                    quota_text: "14%".into(),
                    quota_sort_value: 14.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m_mm_1".into(),
                    account_id: "mm-1".into(),
                    tool_id: "minimax_code_cn".into(),
                    label: "MM-Main".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["minimax_code_cn/minimax-m3.1-flash".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 1,
                    quota_percent: 33,
                    quota_text: "33%".into(),
                    quota_sort_value: 33.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m_mm_2".into(),
                    account_id: "mm-2".into(),
                    tool_id: "minimax_code_cn".into(),
                    label: "MM-Backup".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["minimax_code_cn/minimax-m3.1-flash".into()],
                    tier: MemberTier::T2Backup,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 2,
                    quota_percent: 100,
                    quota_text: "100%".into(),
                    quota_sort_value: 100.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        let accounts = vec![
            make_account(
                "trae-1",
                "trae_cn",
                "Trae-Main",
                vec![make_bucket("5h", 14.0, 100.0, None, true)],
            ),
            make_account(
                "mm-1",
                "minimax_code_cn",
                "MM-Main",
                vec![make_bucket("5h", 33.0, 100.0, None, true)],
            ),
            make_account(
                "mm-2",
                "minimax_code_cn",
                "MM-Backup",
                vec![make_bucket("5h", 100.0, 100.0, None, true)],
            ),
        ];
        let cooldowns = HashMap::new();
        let overrides = HashMap::new();
        let failures = HashMap::new();
        let mut traffic = HashMap::new();
        traffic.insert("p1".into(), now_ms - 1_000);
        let mut models = HashMap::new();
        models.insert("p1".into(), "minimax_code_cn/minimax-m3.1-flash".into());
        let activity = HashMap::new();
        let paused = HashSet::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("p1"),
            selected_agent_id: None,
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &[pool],
            &[],
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let bn = snap.bottleneck.expect("bottleneck present");
        assert_eq!(bn.account_id, "mm-1");
        assert_eq!(bn.tool_id, "minimax_code_cn");
        let alt_ids: Vec<&str> = bn
            .same_model_alternatives
            .iter()
            .map(|a| a.account_id.as_str())
            .collect();
        assert_eq!(alt_ids, vec!["mm-2"]);
    }

    #[test]
    fn effective_manual_override_updates_hero_bottleneck_and_agent_active_account() {
        use crate::domain::{AgentBindingOptions, AgentId};

        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "coding".into(),
            name: "Coding".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![
                PoolMember {
                    id: "m1".into(),
                    account_id: "a1".into(),
                    tool_id: "minimax_code_cn".into(),
                    label: "Main-01".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["minimax_code_cn/minimax-m3.1-flash".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 0,
                    quota_percent: 20,
                    quota_text: "20%".into(),
                    quota_sort_value: 20.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m2".into(),
                    account_id: "a2".into(),
                    tool_id: "minimax_code_cn".into(),
                    label: "Backup-02".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["minimax_code_cn/minimax-m3.1-flash".into()],
                    tier: MemberTier::T2Backup,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 1,
                    quota_percent: 90,
                    quota_text: "90%".into(),
                    quota_sort_value: 90.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        let accounts = vec![
            make_account(
                "a1",
                "minimax_code_cn",
                "Main-01",
                vec![make_bucket("5h", 20.0, 100.0, None, true)],
            ),
            make_account(
                "a2",
                "minimax_code_cn",
                "Backup-02",
                vec![make_bucket("5h", 90.0, 100.0, None, true)],
            ),
        ];
        let bindings = vec![StoredAgentBinding {
            agent_id: AgentId::new("claude_code").unwrap(),
            mounted_pool_ids: vec!["p1".into()],
            default_model_key: Some("p1::minimax_code_cn/minimax-m3.1-flash".into()),
            options: AgentBindingOptions::default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        }];
        let mut overrides = HashMap::new();
        overrides.insert(
            ("p1".into(), "minimax_code_cn/minimax-m3.1-flash".into()),
            ManualRouteOverride {
                pool_id: "p1".into(),
                model_id: "minimax_code_cn/minimax-m3.1-flash".into(),
                pinned_account_id: "a2".into(),
                previous_account_id: "a1".into(),
                pinned_at_ms: now_ms - 2_000,
                previous_reset_at_at_switch: None,
                previous_bucket_key: Some("5h".into()),
                previous_remaining_percent: Some(10),
                previous_recovered: false,
                recovery_reason: None,
            },
        );
        let cooldowns = HashMap::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let activity = HashMap::new();
        let paused = HashSet::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("p1"),
            selected_agent_id: Some("claude_code"),
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &[pool],
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let bn = snap.bottleneck.expect("bottleneck present");
        assert_eq!(bn.account_id, "a2");
        assert_eq!(bn.account_label, "Backup-02");
        let alt_ids: Vec<&str> = bn
            .same_model_alternatives
            .iter()
            .map(|a| a.account_id.as_str())
            .collect();
        assert_eq!(alt_ids, vec!["a1"]);
        assert_eq!(
            snap.connected_agents[0].active_account_id.as_deref(),
            Some("a2")
        );
    }

    #[test]
    fn selected_agent_id_disambiguates_model_on_shared_pool() {
        use crate::domain::{AgentBindingOptions, AgentId};

        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "shared".into(),
            name: "Shared".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![
                PoolMember {
                    id: "m1".into(),
                    account_id: "t1".into(),
                    tool_id: "trae_cn".into(),
                    label: "Trae-1".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["trae_cn/glm-4.6".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 0,
                    quota_percent: 50,
                    quota_text: "50%".into(),
                    quota_sort_value: 50.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m2".into(),
                    account_id: "mm1".into(),
                    tool_id: "minimax_code_cn".into(),
                    label: "MM-1".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["minimax_code_cn/minimax-m3.1-flash".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 1,
                    quota_percent: 80,
                    quota_text: "80%".into(),
                    quota_sort_value: 80.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-01T00:00:00Z".into(),
        };
        let accounts = vec![
            make_account(
                "t1",
                "trae_cn",
                "Trae-1",
                vec![make_bucket("5h", 50.0, 100.0, None, true)],
            ),
            make_account(
                "mm1",
                "minimax_code_cn",
                "MM-1",
                vec![make_bucket("5h", 80.0, 100.0, None, true)],
            ),
        ];
        let bindings = vec![
            StoredAgentBinding {
                agent_id: AgentId::new("claude_code").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: Some("p1::trae_cn/glm-4.6".into()),
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("opencode").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: Some("p1::minimax_code_cn/minimax-m3.1-flash".into()),
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
        ];
        let cooldowns = HashMap::new();
        let overrides = HashMap::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let activity = HashMap::new();
        let paused = HashSet::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("p1"),
            selected_agent_id: Some("opencode"),
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &[pool],
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let bn = snap.bottleneck.expect("bottleneck present");
        assert_eq!(bn.account_id, "mm1");
        assert_eq!(
            bn.model_id.as_deref(),
            Some("minimax_code_cn/minimax-m3.1-flash")
        );
    }

    #[test]
    fn agent_speed_filters_short_samples_and_hides_stale_metrics() {
        use crate::domain::{AgentBindingOptions, AgentId};
        assert_eq!(compute_output_tps(7, 1000), None);
        assert_eq!(compute_output_tps(100, 199), None);
        assert_eq!(compute_output_tps(120, 2000), Some(60));
        assert_eq!(compute_output_tps(999_999, 200), Some(9999));

        let now_ms = 1_766_300_000_000_i64;
        let mut activity = HashMap::new();
        activity.insert(
            "fresh_agent".to_string(),
            AgentActivityRecord {
                pool_id: "p1".into(),
                model_id: "gpt-5".into(),
                account_id: "a1".into(),
                account_label: "A1".into(),
                tool_id: "trae_cn".into(),
                last_active_ms: now_ms - 10_000,
                last_output_tps: Some(68),
                last_ttft_ms: Some(1200),
                last_speed_ms: Some(now_ms - 10_000),
            },
        );
        activity.insert(
            "stale_agent".to_string(),
            AgentActivityRecord {
                pool_id: "p1".into(),
                model_id: "gpt-5".into(),
                account_id: "a1".into(),
                account_label: "A1".into(),
                tool_id: "trae_cn".into(),
                last_active_ms: now_ms - 5_000,
                last_output_tps: Some(45),
                last_ttft_ms: Some(900),
                last_speed_ms: Some(now_ms - AGENT_SPEED_STALE_MS - 1),
            },
        );
        let bindings = vec![
            StoredAgentBinding {
                agent_id: AgentId::new("fresh_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("stale_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
        ];
        let cooldowns = HashMap::new();
        let overrides = HashMap::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let paused = HashSet::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: None,
            selected_agent_id: None,
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap =
            compute_cockpit_snapshot(&[], &bindings, &[], &AppSettingsDto::default(), &rt, now_ms);
        let fresh = snap
            .connected_agents
            .iter()
            .find(|a| a.agent_id == "fresh_agent")
            .unwrap();
        let stale = snap
            .connected_agents
            .iter()
            .find(|a| a.agent_id == "stale_agent")
            .unwrap();
        assert_eq!(fresh.last_output_tps, Some(68));
        assert_eq!(fresh.last_ttft_ms, Some(1200));
        assert_eq!(stale.last_output_tps, None);
        assert_eq!(stale.last_ttft_ms, None);

        // SQLite fallback hydrates speed for agents without in-memory speed without altering status/last_active_ms.
        let mut fallback = HashMap::new();
        fallback.insert("stale_agent".to_string(), (52, Some(950), now_ms - 60_000));
        let bindings_with_db = vec![
            StoredAgentBinding {
                agent_id: AgentId::new("fresh_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("db_only_agent").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: None,
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
        ];
        fallback.insert(
            "db_only_agent".to_string(),
            (77, Some(600), now_ms - 3_600_000),
        );
        let rt_fb = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: None,
            selected_agent_id: None,
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: Some(&fallback),
        };
        let snap_fb = compute_cockpit_snapshot(
            &[],
            &bindings_with_db,
            &[],
            &AppSettingsDto::default(),
            &rt_fb,
            now_ms,
        );
        let db_only = snap_fb
            .connected_agents
            .iter()
            .find(|a| a.agent_id == "db_only_agent")
            .unwrap();
        assert_eq!(db_only.last_output_tps, Some(77));
        assert_eq!(db_only.last_ttft_ms, Some(600));
        assert_eq!(db_only.status, "idle");
        assert_eq!(db_only.last_active_ms, None);
    }

    #[test]
    fn empty_or_all_disabled_model_members_excluded_from_pool_ids_and_bottleneck() {
        use crate::domain::{AgentBindingOptions, AgentId, PoolModelPolicy};
        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "zcode".into(),
            name: "Zcode".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: vec![
                PoolModelPolicy {
                    model_id: "codearts/disabled-m".into(),
                    enabled: false,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
                PoolModelPolicy {
                    model_id: "trae_cn/active-m".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
            ],
            members: vec![
                PoolMember {
                    id: "m-empty".into(),
                    account_id: "a-empty".into(),
                    tool_id: "doubaowork".into(),
                    label: "Empty".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec![],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 0,
                    quota_percent: 5,
                    quota_text: "5%".into(),
                    quota_sort_value: 5.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m-disabled-model".into(),
                    account_id: "a-disabled-model".into(),
                    tool_id: "codearts".into(),
                    label: "DisabledModel".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["codearts/disabled-m".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 1,
                    quota_percent: 1,
                    quota_text: "1%".into(),
                    quota_sort_value: 1.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m-active".into(),
                    account_id: "a-active".into(),
                    tool_id: "trae_cn".into(),
                    label: "Active".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["trae_cn/active-m".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 2,
                    quota_percent: 80,
                    quota_text: "80%".into(),
                    quota_sort_value: 80.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-20T00:00:00Z".into(),
        };
        let accounts = vec![
            make_account(
                "a-empty",
                "doubaowork",
                "Empty",
                vec![make_bucket("daily", 5.0, 100.0, None, true)],
            ),
            make_account(
                "a-disabled-model",
                "codearts",
                "DisabledModel",
                vec![make_bucket("daily", 1.0, 100.0, None, true)],
            ),
            make_account(
                "a-active",
                "trae_cn",
                "Active",
                vec![make_bucket("daily", 80.0, 100.0, None, true)],
            ),
        ];
        let bindings = vec![StoredAgentBinding {
            agent_id: AgentId::new("zcode").unwrap(),
            mounted_pool_ids: vec!["p1".into()],
            default_model_key: None,
            options: AgentBindingOptions::default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        }];
        let cooldowns = HashMap::new();
        let overrides = HashMap::new();
        let paused = HashSet::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let activity = HashMap::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("p1"),
            selected_agent_id: Some("zcode"),
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &[pool],
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let pool_ids_of = |id: &str| {
            snap.mini_accounts
                .iter()
                .find(|a| a.account_id == id)
                .unwrap()
                .pool_ids
                .clone()
        };
        assert!(pool_ids_of("a-empty").is_empty());
        assert!(pool_ids_of("a-disabled-model").is_empty());
        assert_eq!(pool_ids_of("a-active"), vec!["p1".to_string()]);
        assert_eq!(snap.bottleneck.as_ref().unwrap().account_id, "a-active");
        assert_eq!(
            snap.connected_agents[0].active_account_id.as_deref(),
            Some("a-active")
        );
    }

    #[test]
    fn connected_agents_precomputes_per_agent_bottleneck_across_pools() {
        use crate::domain::{AgentBindingOptions, AgentId};
        let now_ms = 1_766_300_000_000_i64;
        let mk_pool = |id: &str, name: &str, acc_id: &str, label: &str, model: &str| AccountPool {
            id: id.into(),
            slug: id.into(),
            name: name.into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![PoolMember {
                id: format!("m-{acc_id}"),
                account_id: acc_id.into(),
                tool_id: "trae_cn".into(),
                label: label.into(),
                uid_masked: "u***".into(),
                supported_models: vec![model.into()],
                tier: MemberTier::T1Primary,
                channel: crate::domain::UpstreamChannel::RustNative,
                enabled: true,
                priority: 0,
                quota_percent: 60,
                quota_text: "60%".into(),
                quota_sort_value: 60.0,
                cooldown_until_ms: None,
                is_active_on_client: Some(false),
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: None,
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-20T00:00:00Z".into(),
        };
        let pools = vec![
            mk_pool("p1", "Plan 1", "a1", "Acc1", "trae_cn/m1"),
            mk_pool("p2", "Plan 2", "a2", "Acc2", "trae_cn/m2"),
        ];
        let accounts = vec![
            make_account(
                "a1",
                "trae_cn",
                "Acc1",
                vec![make_bucket("daily", 40.0, 100.0, None, true)],
            ),
            make_account(
                "a2",
                "trae_cn",
                "Acc2",
                vec![make_bucket("daily", 90.0, 100.0, None, true)],
            ),
        ];
        let bindings = vec![
            StoredAgentBinding {
                agent_id: AgentId::new("dsh").unwrap(),
                mounted_pool_ids: vec!["p1".into()],
                default_model_key: Some("p1::trae_cn/m1".into()),
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
            StoredAgentBinding {
                agent_id: AgentId::new("zcode").unwrap(),
                mounted_pool_ids: vec!["p2".into()],
                default_model_key: Some("p2::trae_cn/m2".into()),
                options: AgentBindingOptions::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            },
        ];
        let cooldowns = HashMap::new();
        let overrides = HashMap::new();
        let paused = HashSet::new();
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let activity = HashMap::new();
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("p1"),
            selected_agent_id: Some("dsh"),
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &pools,
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let dsh = snap
            .connected_agents
            .iter()
            .find(|a| a.agent_id == "dsh")
            .unwrap();
        let zcode = snap
            .connected_agents
            .iter()
            .find(|a| a.agent_id == "zcode")
            .unwrap();
        assert_eq!(dsh.bottleneck.as_ref().unwrap().account_id, "a1");
        assert_eq!(
            dsh.bottleneck.as_ref().unwrap().model_id.as_deref(),
            Some("trae_cn/m1")
        );
        assert_eq!(zcode.bottleneck.as_ref().unwrap().account_id, "a2");
        assert_eq!(
            zcode.bottleneck.as_ref().unwrap().model_id.as_deref(),
            Some("trae_cn/m2")
        );
    }

    #[test]
    fn rebind_ignores_stale_recent_activity_and_selected_pool_id() {
        use crate::domain::{AgentBindingOptions, AgentId};

        let now_ms = 1_766_300_000_000_i64;
        let mk_pool = |id: &str, name: &str, acc_id: &str, model: &str| AccountPool {
            id: id.into(),
            slug: id.into(),
            name: name.into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Session,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![PoolMember {
                id: format!("m-{acc_id}"),
                account_id: acc_id.into(),
                tool_id: "trae_cn".into(),
                label: acc_id.into(),
                uid_masked: "u***".into(),
                supported_models: vec![model.into()],
                tier: MemberTier::T1Primary,
                channel: crate::domain::UpstreamChannel::RustNative,
                enabled: true,
                priority: 0,
                quota_percent: 80,
                quota_text: "80%".into(),
                quota_sort_value: 80.0,
                cooldown_until_ms: None,
                is_active_on_client: Some(false),
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: None,
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-20T00:00:00Z".into(),
        };
        let pools = vec![
            mk_pool("pool-a", "Pool A", "acc-a", "trae_cn/model-a"),
            mk_pool("pool-b", "Pool B", "acc-b", "trae_cn/model-b"),
        ];
        let accounts = vec![
            make_account(
                "acc-a",
                "trae_cn",
                "Acc A",
                vec![make_bucket("daily", 80.0, 100.0, None, true)],
            ),
            make_account(
                "acc-b",
                "trae_cn",
                "Acc B",
                vec![make_bucket("daily", 90.0, 100.0, None, true)],
            ),
        ];
        // Agent already rebound to pool-b, while recent_agent_activity, recent_pool_traffic,
        // and selected_pool_id still point to pool-a.
        let bindings = vec![StoredAgentBinding {
            agent_id: AgentId::new("claude_code").unwrap(),
            mounted_pool_ids: vec!["pool-b".into()],
            default_model_key: Some("pool-b::trae_cn/model-b".into()),
            options: AgentBindingOptions::default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        }];
        let mut activity = HashMap::new();
        activity.insert(
            "claude_code".to_string(),
            AgentActivityRecord {
                pool_id: "pool-a".into(),
                model_id: "trae_cn/model-a".into(),
                account_id: "acc-a".into(),
                account_label: "Acc A".into(),
                tool_id: "trae_cn".into(),
                last_active_ms: now_ms - 5_000,
                last_output_tps: None,
                last_ttft_ms: None,
                last_speed_ms: None,
            },
        );
        let mut traffic = HashMap::new();
        traffic.insert("pool-a".into(), now_ms - 5_000);
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &HashMap::new(),
            manual_overrides: &HashMap::new(),
            in_flight: &[],
            paused_agents: &HashSet::new(),
            consecutive_failures: &HashMap::new(),
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &HashMap::new(),
            recent_agent_activity: &activity,
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("pool-a"),
            selected_agent_id: Some("claude_code"),
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &pools,
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let agent = snap
            .connected_agents
            .iter()
            .find(|a| a.agent_id == "claude_code")
            .unwrap();
        assert_eq!(agent.active_pool_id.as_deref(), Some("pool-b"));
        assert_eq!(agent.active_account_id.as_deref(), Some("acc-b"));
        assert_eq!(
            agent.bottleneck.as_ref().and_then(|b| b.pool_id.as_deref()),
            Some("pool-b")
        );
        assert_eq!(
            snap.bottleneck.as_ref().and_then(|b| b.pool_id.as_deref()),
            Some("pool-b")
        );
        assert_eq!(
            snap.bottleneck.as_ref().map(|b| b.account_id.as_str()),
            Some("acc-b")
        );
    }

    #[test]
    fn quota_first_picks_highest_healthy_candidate_and_skips_cooling() {
        use crate::domain::{AgentBindingOptions, AgentId};

        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "coding".into(),
            name: "Coding".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::QuotaFirst,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![
                PoolMember {
                    id: "m1".into(),
                    account_id: "cool-acc".into(),
                    tool_id: "trae_cn".into(),
                    label: "Cooling".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["trae_cn/deepseek-v4".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 0,
                    quota_percent: 99,
                    quota_text: "99%".into(),
                    quota_sort_value: 99.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m2".into(),
                    account_id: "low-acc".into(),
                    tool_id: "trae_cn".into(),
                    label: "Low".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["trae_cn/deepseek-v4".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 1,
                    quota_percent: 15,
                    quota_text: "15%".into(),
                    quota_sort_value: 15.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
                PoolMember {
                    id: "m3".into(),
                    account_id: "high-acc".into(),
                    tool_id: "trae_cn".into(),
                    label: "High".into(),
                    uid_masked: "u***".into(),
                    supported_models: vec!["trae_cn/deepseek-v4".into()],
                    tier: MemberTier::T1Primary,
                    channel: crate::domain::UpstreamChannel::RustNative,
                    enabled: true,
                    priority: 2,
                    quota_percent: 85,
                    quota_text: "85%".into(),
                    quota_sort_value: 85.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: None,
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-20T00:00:00Z".into(),
        };
        let accounts = vec![
            make_account(
                "cool-acc",
                "trae_cn",
                "Cooling",
                vec![make_bucket("5h", 99.0, 100.0, None, true)],
            ),
            make_account(
                "low-acc",
                "trae_cn",
                "Low",
                vec![make_bucket("5h", 15.0, 100.0, None, true)],
            ),
            make_account(
                "high-acc",
                "trae_cn",
                "High",
                vec![make_bucket("5h", 85.0, 100.0, None, true)],
            ),
        ];
        let bindings = vec![StoredAgentBinding {
            agent_id: AgentId::new("claude_code").unwrap(),
            mounted_pool_ids: vec!["p1".into()],
            default_model_key: Some("p1::trae_cn/deepseek-v4".into()),
            options: AgentBindingOptions::default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        }];
        let mut cooldowns = HashMap::new();
        cooldowns.insert("cool-acc".into(), now_ms + 60_000);
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &HashMap::new(),
            in_flight: &[],
            paused_agents: &HashSet::new(),
            consecutive_failures: &HashMap::new(),
            recent_pool_traffic: &HashMap::new(),
            recent_model_by_pool: &HashMap::new(),
            recent_agent_activity: &HashMap::new(),
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("p1"),
            selected_agent_id: Some("claude_code"),
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            &[pool],
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let agent = &snap.connected_agents[0];
        assert_eq!(
            snap.bottleneck.as_ref().map(|b| b.account_id.as_str()),
            Some("high-acc")
        );
        assert_eq!(
            agent.bottleneck.as_ref().map(|b| b.account_id.as_str()),
            Some("high-acc")
        );
        assert_eq!(agent.active_account_id.as_deref(), Some("high-acc"));
    }

    #[test]
    fn bottleneck_cooldown_is_scoped_to_effective_model() {
        use crate::domain::{AgentBindingOptions, AgentId};

        let now_ms = 1_766_300_000_000_i64;
        let pool = AccountPool {
            id: "p1".into(),
            slug: "coding".into(),
            name: "Coding".into(),
            description: String::new(),
            scene_tag: "coding".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::Off,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: Vec::new(),
            members: vec![PoolMember {
                id: "m1".into(),
                account_id: "acc-1".into(),
                tool_id: "trae_cn".into(),
                label: "A1".into(),
                uid_masked: "u***".into(),
                supported_models: vec!["trae_cn/model-a".into(), "trae_cn/model-b".into()],
                tier: MemberTier::T1Primary,
                channel: crate::domain::UpstreamChannel::RustNative,
                enabled: true,
                priority: 0,
                quota_percent: 85,
                quota_text: "85%".into(),
                quota_sort_value: 85.0,
                cooldown_until_ms: None,
                is_active_on_client: Some(false),
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: None,
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-20T00:00:00Z".into(),
        };
        let accounts = vec![make_account(
            "acc-1",
            "trae_cn",
            "A1",
            vec![make_bucket("5h", 85.0, 100.0, None, true)],
        )];
        let bindings = vec![StoredAgentBinding {
            agent_id: AgentId::new("claude_code").unwrap(),
            mounted_pool_ids: vec!["p1".into()],
            default_model_key: Some("p1::trae_cn/model-b".into()),
            options: AgentBindingOptions::default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        }];
        let mut cooldowns = HashMap::new();
        cooldowns.insert(
            crate::gateway::scheduler::model_cooldown_key("acc-1", "trae_cn/model-a"),
            now_ms + 60_000,
        );
        let rt = CockpitRuntimeView {
            gateway_running: true,
            gateway_port: 8187,
            cooldowns: &cooldowns,
            manual_overrides: &HashMap::new(),
            in_flight: &[],
            paused_agents: &HashSet::new(),
            consecutive_failures: &HashMap::new(),
            recent_pool_traffic: &HashMap::new(),
            recent_model_by_pool: &HashMap::new(),
            recent_agent_activity: &HashMap::new(),
            session_affinity: None,
            active_alerts: &[],
            selected_pool_id: Some("p1"),
            selected_agent_id: Some("claude_code"),
            running_clients: None,
            running_agents: None,
            fallback_agent_speeds: None,
        };
        let snap = compute_cockpit_snapshot(
            std::slice::from_ref(&pool),
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt,
            now_ms,
        );
        let bottleneck = snap.bottleneck.expect("bottleneck");
        assert_eq!(bottleneck.model_id.as_deref(), Some("trae_cn/model-b"));
        assert_eq!(bottleneck.cooldown_until_ms, None);
        assert_ne!(snap.health_level, CockpitHealthLevel::Critical);

        let mut cooldowns_b = HashMap::new();
        cooldowns_b.insert(
            crate::gateway::scheduler::model_cooldown_key("acc-1", "trae_cn/model-b"),
            now_ms + 60_000,
        );
        let rt_b = CockpitRuntimeView {
            cooldowns: &cooldowns_b,
            ..rt
        };
        let snap_b = compute_cockpit_snapshot(
            &[pool],
            &bindings,
            &accounts,
            &AppSettingsDto::default(),
            &rt_b,
            now_ms,
        );
        assert_eq!(snap_b.health_level, CockpitHealthLevel::Critical);
        assert_eq!(
            snap_b.bottleneck.and_then(|b| b.cooldown_until_ms),
            Some(now_ms + 60_000)
        );
    }

    #[test]
    fn manual_override_and_affinity_purge_match_scoped_and_bare_models() {
        use crate::gateway::GatewayRuntime;

        let rt = Arc::new(GatewayRuntime::new());
        {
            let mut g = rt.inner.lock().unwrap();
            g.manual_overrides.insert(
                ("p1".into(), "trae_cn/deepseek-v4".into()),
                ManualRouteOverride {
                    pool_id: "p1".into(),
                    model_id: "trae_cn/deepseek-v4".into(),
                    pinned_account_id: "acc-trae".into(),
                    previous_account_id: "acc-old".into(),
                    pinned_at_ms: 100,
                    previous_reset_at_at_switch: None,
                    previous_bucket_key: None,
                    previous_remaining_percent: None,
                    previous_recovered: false,
                    recovery_reason: None,
                },
            );
            g.session_affinity
                .insert("p1::deepseek-v4::s1".into(), "acc-old".into());
            g.affinity_order.push_back("p1::deepseek-v4::s1".into());
            g.session_affinity
                .insert("p1::workbuddy/deepseek-v4::s2".into(), "acc-wb".into());
            g.affinity_order
                .push_back("p1::workbuddy/deepseek-v4::s2".into());
        }
        assert_eq!(
            rt.manual_override_for("p1", "deepseek-v4").as_deref(),
            Some("acc-trae")
        );
        assert_eq!(
            rt.manual_override_for("p1", "trae_cn/deepseek-v4")
                .as_deref(),
            Some("acc-trae")
        );
        assert_eq!(rt.manual_override_for("p1", "workbuddy/deepseek-v4"), None);

        {
            let mut g = rt.inner.lock().unwrap();
            GatewayRuntime::purge_affinity_for_pool_model_locked(
                &mut g,
                "p1",
                "trae_cn/deepseek-v4",
            );
            assert!(!g.session_affinity.contains_key("p1::deepseek-v4::s1"));
            assert!(g
                .session_affinity
                .contains_key("p1::workbuddy/deepseek-v4::s2"));
        }
    }

    #[test]
    fn clear_runtime_stickiness_clears_matching_pool_tool_only() {
        use crate::gateway::GatewayRuntime;

        let rt = Arc::new(GatewayRuntime::new());
        let mk_override = |pool_id: &str, model_id: &str, pinned: &str| ManualRouteOverride {
            pool_id: pool_id.into(),
            model_id: model_id.into(),
            pinned_account_id: pinned.into(),
            previous_account_id: "prev".into(),
            pinned_at_ms: 100,
            previous_reset_at_at_switch: None,
            previous_bucket_key: None,
            previous_remaining_percent: None,
            previous_recovered: false,
            recovery_reason: None,
        };
        {
            let mut g = rt.inner.lock().unwrap();
            for (k, v) in [
                ("p1::workbuddy/deepseek-v4::s1", "wb-2"),
                ("p1::deepseek-v4::s2", "wb-1"),
                ("p1::trae_cn/glm-4.6::s3", "trae-1"),
                ("p2::workbuddy/deepseek-v4::s4", "wb-2"),
            ] {
                g.session_affinity.insert(k.into(), v.into());
                g.affinity_order.push_back(k.into());
            }
            g.manual_overrides.insert(
                ("p1".into(), "workbuddy/deepseek-v4".into()),
                mk_override("p1", "workbuddy/deepseek-v4", "wb-2"),
            );
            g.manual_overrides.insert(
                ("p1".into(), "deepseek-v4".into()),
                mk_override("p1", "deepseek-v4", "wb-1"),
            );
            g.manual_overrides.insert(
                ("p1".into(), "trae_cn/glm-4.6".into()),
                mk_override("p1", "trae_cn/glm-4.6", "trae-1"),
            );
            g.manual_overrides.insert(
                ("p2".into(), "workbuddy/deepseek-v4".into()),
                mk_override("p2", "workbuddy/deepseek-v4", "wb-2"),
            );
        }

        rt.clear_runtime_stickiness_for_pool_tool("p1", "workbuddy", &["wb-1".into()]);

        let g = rt.inner.lock().unwrap();
        assert!(!g
            .session_affinity
            .contains_key("p1::workbuddy/deepseek-v4::s1"));
        assert!(!g.session_affinity.contains_key("p1::deepseek-v4::s2"));
        assert!(g.session_affinity.contains_key("p1::trae_cn/glm-4.6::s3"));
        assert!(g
            .session_affinity
            .contains_key("p2::workbuddy/deepseek-v4::s4"));
        assert!(!g
            .affinity_order
            .iter()
            .any(|k| k == "p1::workbuddy/deepseek-v4::s1" || k == "p1::deepseek-v4::s2"));
        assert!(!g
            .manual_overrides
            .contains_key(&("p1".into(), "workbuddy/deepseek-v4".into())));
        assert!(!g
            .manual_overrides
            .contains_key(&("p1".into(), "deepseek-v4".into())));
        assert!(g
            .manual_overrides
            .contains_key(&("p1".into(), "trae_cn/glm-4.6".into())));
        assert!(g
            .manual_overrides
            .contains_key(&("p2".into(), "workbuddy/deepseek-v4".into())));
    }
}
