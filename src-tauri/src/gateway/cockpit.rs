//! 额度常驻感知与网关驾驶舱共享底座（M1/M2 共用单一真相源）。
//!
//! 本模块保持纯领域逻辑与轻量 trait 抽象，不直接依赖 `tauri::AppHandle`，
//! 方便在单元测试中完整覆盖瓶颈计算、多桶收敛、运行期 Override、熔断与周期去重。

use chrono::{DateTime, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::domain::{
    AccountPool, AccountStatus, AccountSummary, AppSettingsDto, ClaimStatus, MemberTier,
    PoolMember, QuotaBucket, QuotaSnapshot,
};
use crate::gateway::scheduler::collect_same_model_alternatives;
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
/// 内存中保留的未关闭预警上限。
pub const MAX_ACTIVE_ALERTS: usize = 10;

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
    pub selected_pool_id: Option<String>,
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

/// 一级顺带刷新：按严格白名单解析响应头中真正的周期配额字段。
/// 明确拒绝 RPM/TPM 速率限制头（如 `x-ratelimit-remaining-requests` / `-tokens`），
/// 防止把瞬时速率窗口误写入 `quota_snapshots`。
pub fn extract_quota_hint_from_headers(
    _tool_id: &str,
    headers: &reqwest::header::HeaderMap,
) -> Option<(f64, Option<f64>, Option<String>)> {
    // 仅识别明确语义为周期额度（quota/credit）且不含 request/token 速率词的头。
    let rem = headers
        .get("x-quota-remaining")
        .or_else(|| headers.get("x-credit-remaining"))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)?;
    let total = headers
        .get("x-quota-limit")
        .or_else(|| headers.get("x-credit-limit"))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0);
    let reset = headers
        .get("x-quota-reset")
        .or_else(|| headers.get("x-credit-reset"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Some((rem, total, reset))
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
    pub cooldowns: &'a HashMap<String, i64>,
    pub manual_overrides: &'a HashMap<(String, String), ManualRouteOverride>,
    pub in_flight: &'a [InFlightRequestSummary],
    pub paused_agents: &'a HashSet<String>,
    pub consecutive_failures: &'a HashMap<String, (u32, i64, String)>,
    pub recent_pool_traffic: &'a HashMap<String, i64>,
    pub recent_model_by_pool: &'a HashMap<String, String>,
    pub active_alerts: &'a [CockpitAlertDto],
    pub selected_pool_id: Option<&'a str>,
    pub running_clients: Option<&'a HashSet<String>>,
}

fn pool_is_bound(pool_id: &str, bindings: &[StoredAgentBinding]) -> bool {
    bindings
        .iter()
        .any(|b| b.mounted_pool_ids.iter().any(|pid| pid == pool_id))
}

fn pool_urgency_rank(
    pool: &AccountPool,
    accounts_by_id: &HashMap<&str, &AccountSummary>,
    rt: &CockpitRuntimeView<'_>,
    now_ms: i64,
    threshold_pct: u8,
) -> CockpitHealthLevel {
    let mut worst = CockpitHealthLevel::Idle;
    for m in &pool.members {
        if !m.enabled {
            continue;
        }
        let acc = accounts_by_id.get(m.account_id.as_str()).copied();
        let bucket = pick_account_bottleneck_bucket(acc.and_then(|a| a.latest_quota.as_ref()));
        let fails = effective_failure_count(rt.consecutive_failures, &m.account_id, now_ms);
        let cool = [
            rt.cooldowns.get(&m.account_id).copied(),
            m.cooldown_until_ms,
        ]
        .into_iter()
        .flatten()
        .max();
        let lvl = account_health_level(&bucket, fails, cool, now_ms, threshold_pct);
        if lvl > worst {
            worst = lvl;
        }
    }
    worst
}

fn pick_model_for_pool(pool: &AccountPool, rt: &CockpitRuntimeView<'_>) -> Option<String> {
    if let Some(req) = rt.in_flight.iter().find(|r| r.pool_id == pool.id) {
        return Some(req.model.clone());
    }
    if let Some(m) = rt.recent_model_by_pool.get(&pool.id) {
        return Some(m.clone());
    }
    pool.members
        .iter()
        .find(|m| m.enabled)
        .and_then(|m| m.supported_models.first().cloned())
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

    // 选择观察的活跃计划：用户显式选中 > 在飞请求 > 近 5 分钟流量 > 告警最急 > 首个已绑定启用计划
    let active_pools: Vec<&AccountPool> = pools.iter().filter(|p| p.enabled).collect();
    let selected_pool: Option<&AccountPool> = rt
        .selected_pool_id
        .and_then(|sel| active_pools.iter().copied().find(|p| p.id == sel))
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
        let model_id = pick_model_for_pool(pool, rt);
        let candidate_members: Vec<&PoolMember> = pool
            .members
            .iter()
            .filter(|m| m.enabled)
            .filter(|m| {
                !matches!(
                    m.account_status.as_deref(),
                    Some("disabled") | Some("expired") | Some("risk_paused")
                )
            })
            .collect();

        let scored = candidate_members.into_iter().map(|m| {
            let acc = accounts_by_id.get(m.account_id.as_str()).copied();
            let bucket = pick_account_bottleneck_bucket(acc.and_then(|a| a.latest_quota.as_ref()));
            let fails = effective_failure_count(rt.consecutive_failures, &m.account_id, now_ms);
            let cool = [
                rt.cooldowns.get(&m.account_id).copied(),
                m.cooldown_until_ms,
            ]
            .into_iter()
            .flatten()
            .max();
            let lvl = account_health_level(&bucket, fails, cool, now_ms, threshold_pct);
            (m, acc, bucket, fails, cool, lvl)
        });

        let picked = scored.max_by(|a, b| {
            // 优先最严重健康等级；同等级内按剩余百分比更低 / 重置更早排序。
            a.5.cmp(&b.5)
                .then_with(|| match (a.2.remaining_percent, b.2.remaining_percent) {
                    (Some(pa), Some(pb)) => pb.cmp(&pa),
                    (Some(_), None) => std::cmp::Ordering::Greater,
                    (None, Some(_)) => std::cmp::Ordering::Less,
                    (None, None) => std::cmp::Ordering::Equal,
                })
                .then_with(
                    || match (a.2.reset_at.as_deref(), b.2.reset_at.as_deref()) {
                        (Some(ra), Some(rb)) => rb.cmp(ra),
                        (Some(_), None) => std::cmp::Ordering::Greater,
                        (None, Some(_)) => std::cmp::Ordering::Less,
                        (None, None) => std::cmp::Ordering::Equal,
                    },
                )
                .then_with(|| b.0.priority.cmp(&a.0.priority))
        });

        if let Some((m, acc, bucket, fails, cool, lvl)) = picked {
            health_level = lvl;
            let same_model_alternatives = if let Some(mid) = model_id.as_deref() {
                collect_same_model_alternatives(
                    pool,
                    mid,
                    &m.account_id,
                    rt.cooldowns,
                    now_ms,
                    rt.running_clients,
                )
                .into_iter()
                .map(|alt| member_to_quick_switch(&alt, &accounts_by_id))
                .collect()
            } else {
                Vec::new()
            };
            Some(BottleneckSummary {
                pool_id: Some(pool.id.clone()),
                pool_name: Some(pool.name.clone()),
                model_id,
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
            })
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
                let cool = rt.cooldowns.get(&a.id).copied();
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
            }
        })
        .collect();

    CockpitSnapshot {
        health_level,
        selected_pool_id: selected_pool.map(|p| p.id.clone()),
        available_plans,
        bottleneck,
        active_overrides,
        in_flight_requests: rt.in_flight.to_vec(),
        paused_agents,
        mini_accounts,
        active_alerts: rt.active_alerts.to_vec(),
        generated_at_ms: now_ms,
    }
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
    let target_bucket = ov
        .previous_bucket_key
        .as_deref()
        .and_then(|key| snap.buckets.iter().find(|b| b.key == key));
    let bucket = match target_bucket {
        Some(b) => b,
        None => {
            if let Some(first) = snap.buckets.iter().find(|b| b.has_total && b.total > 0.0) {
                first
            } else {
                return false;
            }
        }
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
        let safe_line = threshold_pct.clamp(5, 50).saturating_add(15).min(100);
        if pct >= safe_line {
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
                previous_recovered: false,
                recovery_reason: None,
            },
        );
        let failures = HashMap::new();
        let traffic = HashMap::new();
        let models = HashMap::new();
        let paused = HashSet::new();
        let rt = CockpitRuntimeView {
            cooldowns: &cooldowns,
            manual_overrides: &overrides,
            in_flight: &[],
            paused_agents: &paused,
            consecutive_failures: &failures,
            recent_pool_traffic: &traffic,
            recent_model_by_pool: &models,
            active_alerts: &[],
            selected_pool_id: None,
            running_clients: None,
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

    #[test]
    fn header_parser_ignores_rpm_tpm_rate_limit_headers() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-ratelimit-remaining-requests", "42".parse().unwrap());
        headers.insert("x-ratelimit-remaining-tokens", "9000".parse().unwrap());
        assert!(extract_quota_hint_from_headers("openai", &headers).is_none());

        headers.insert("x-quota-remaining", "18".parse().unwrap());
        headers.insert("x-quota-limit", "100".parse().unwrap());
        assert_eq!(
            extract_quota_hint_from_headers("custom", &headers),
            Some((18.0, Some(100.0), None))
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
}
