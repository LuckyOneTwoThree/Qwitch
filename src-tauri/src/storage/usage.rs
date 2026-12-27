//! P0-B：网关用量与性能面板存储层（`gateway_usage_daily` 永久日聚合 + 明细回填 + 多维查询 + CSV 导出）。

use chrono::{DateTime, Duration, TimeZone, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::domain::{
    is_api_provider_tool_id, ApiModelPriceEntry, RoutingAttempt, RoutingTraceItem,
    RoutingTraceStatus, UsageSource,
};
use crate::storage::{cst_offset, QwitchDatabase, StorageError};

pub const USAGE_PRICING_SETTING_KEY: &str = "usage.api_model_pricing";
const USAGE_DAILY_BACKFILLED_KEY: &str = "storage.usage_daily_backfilled";

/// 10 桶固定 TTFT 直方图边界（单位 ms），最后一桶为 `> 30000ms`。
pub const TTFT_BUCKET_BOUNDS_MS: [u64; 9] = [200, 500, 1000, 2000, 3000, 5000, 8000, 15000, 30000];
const TTFT_BUCKET_PREV_BOUNDS_MS: [u64; 10] =
    [0, 200, 500, 1000, 2000, 3000, 5000, 8000, 15000, 30000];
const TTFT_BUCKET_UPPER_BOUNDS_MS: [u64; 10] =
    [200, 500, 1000, 2000, 3000, 5000, 8000, 15000, 30000, 60000];

pub fn ttft_bucket_index(ttft_ms: u64) -> usize {
    for (idx, bound) in TTFT_BUCKET_BOUNDS_MS.iter().enumerate() {
        if ttft_ms <= *bound {
            return idx;
        }
    }
    9
}

pub fn parse_hist(json_raw: &str) -> [u64; 10] {
    let mut arr = [0u64; 10];
    if let Ok(vec) = serde_json::from_str::<Vec<u64>>(json_raw) {
        for (i, v) in vec.into_iter().take(10).enumerate() {
            arr[i] = v;
        }
    }
    arr
}

pub fn merge_hist(dst: &mut [u64; 10], src: &[u64; 10]) {
    for i in 0..10 {
        dst[i] = dst[i].saturating_add(src[i]);
    }
}

pub fn estimate_p95_ms(hist: &[u64; 10]) -> u64 {
    let total: u64 = hist.iter().sum();
    if total == 0 {
        return 0;
    }
    let target = (total as f64) * 0.95;
    let mut cumulative = 0u64;
    for i in 0..10 {
        let count = hist[i];
        let next = cumulative + count;
        if (next as f64) >= target && count > 0 {
            let lo = TTFT_BUCKET_PREV_BOUNDS_MS[i] as f64;
            let hi = TTFT_BUCKET_UPPER_BOUNDS_MS[i] as f64;
            let frac = ((target - cumulative as f64) / count as f64).clamp(0.0, 1.0);
            return (lo + (hi - lo) * frac).round() as u64;
        }
        cumulative = next;
    }
    TTFT_BUCKET_UPPER_BOUNDS_MS[9]
}

pub(crate) fn beijing_date_from_rfc3339(raw: &str) -> String {
    let dt = DateTime::parse_from_rfc3339(raw.trim())
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    dt.with_timezone(&cst_offset())
        .format("%Y-%m-%d")
        .to_string()
}

pub(crate) fn beijing_today() -> String {
    Utc::now()
        .with_timezone(&cst_offset())
        .format("%Y-%m-%d")
        .to_string()
}

/// 把北京时间的某一天零点换算成 UTC 的 RFC3339 字符串（`plus_days` 用于取"次日零点"）。
///
/// `gateway_request_logs.created_at` 存的是 UTC RFC3339，而聚合表按北京日期切日；
/// 想让流水查询走索引并和聚合口径对齐，就必须在 SQL 里用 UTC 边界，而不是 `date(created_at)`。
pub(crate) fn bj_midnight_utc(date: &str, plus_days: i64) -> Option<String> {
    let day = chrono::NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d").ok()?;
    let day = day + Duration::days(plus_days);
    let naive = day.and_hms_opt(0, 0, 0)?;
    cst_offset()
        .from_local_datetime(&naive)
        .single()
        .map(|dt| dt.with_timezone(&Utc).to_rfc3339())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageKpiSummary {
    pub total_requests: u64,
    pub success_count: u64,
    pub failover_count: u64,
    pub failed_count: u64,
    pub measured_count: u64,
    pub measured_coverage_pct: u8,
    /// 上游实际返回了缓存分项的已计量请求数；为 0 时命中率不可计算。
    pub cache_eligible_count: u64,
    /// 上游不统计提示缓存的已计量请求数（已从命中率分母中剔除）。
    pub cache_unknown_count: u64,
    /// 上述未统计缓存请求占用的输入 token 数（已从命中率分母中剔除）。
    pub cache_unknown_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub estimated_tokens: u64,
    pub cache_hit_rate_pct: u8,
    pub avg_ttft_ms: u64,
    pub p95_ttft_ms: u64,
    pub avg_output_tps: u64,
    pub estimated_api_costs: HashMap<String, f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTrendBucket {
    pub label: String,
    pub request_count: u64,
    pub failed_count: u64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub total_tokens: u64,
    pub estimated_tokens: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBreakdownRow {
    pub key: String,
    pub label: String,
    pub tool_id: String,
    pub deleted: bool,
    pub is_api_asset: bool,
    /// 每笔费用**按币种分桶**。此前是单个 f64 + 一个"首个币种"标签，
    /// 当同一聚合行内混有 USD 与 CNY 定价的模型时会把两种货币直接相加，
    /// 得出的数字既不属 USD 也不属 CNY。
    pub estimated_costs: BTreeMap<String, f64>,
    pub request_count: u64,
    pub failover_count: u64,
    pub failed_count: u64,
    pub measured_count: u64,
    pub cache_eligible_count: u64,
    pub cache_unknown_count: u64,
    pub cache_unknown_tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub estimated_tokens: u64,
    pub cache_hit_rate_pct: u8,
    pub avg_ttft_ms: u64,
    pub p95_ttft_ms: u64,
    pub avg_output_tps: u64,
}

/// 「API 参考单价」弹窗的一条模型条目。
///
/// 此前弹窗直接消费 `Vec<String>`（该表全历史 DISTINCT 出来的模型名），
/// 于是**厂商删了、模型还在**：删除只发生在上游配置层，观测账本对此一无所知。
/// 现在把"该模型是否还有存活厂商在提供""最近一次调用是什么时候"一并带给前端，
/// 由前端把已删除厂商的历史模型折叠起来，而不是平铺成"当前可配置的模型"。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiModelOption {
    pub model: String,
    /// 仍被某个存活 `api_*` 厂商提供（依据 `api_providers` 表）
    pub live: bool,
    /// 所选时间窗内是否发生过调用
    pub in_window: bool,
    /// 最近一次调用日期（`YYYY-MM-DD`）；仅存在于单价配置、从未调用时为空串
    pub last_seen: String,
    /// 当前已配置的参考单价（无配置时为 None）
    pub price: Option<ApiModelPriceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayUsageOverview {
    pub days: u32,
    pub kpi: UsageKpiSummary,
    pub trend: Vec<UsageTrendBucket>,
    pub by_account: Vec<UsageBreakdownRow>,
    pub by_pool: Vec<UsageBreakdownRow>,
    pub by_agent: Vec<UsageBreakdownRow>,
    pub by_model: Vec<UsageBreakdownRow>,
    /// 按厂商（`tool_id`）归因。此前只有 account/pool/agent/model 四维，
    /// 已删除厂商的消耗只能混在「全部厂商」里，用户看不出"删掉的那家还占多少"。
    pub by_tool: Vec<UsageBreakdownRow>,
    pub api_model_options: Vec<ApiModelOption>,
}

/// 「清理观测数据」的范围。
///
/// 之所以不做成"只清全部"，是因为观测账本的价值恰恰是长期留存：
/// 用户大多数时候想清的是"某段时间"或"某个已下线厂商"，而不是把历史全抹掉。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsagePurgeScope {
    Today,
    Last7Days,
    Last30Days,
    All,
    /// 自定义区间（`from_date` ~ `to_date`，两端含）
    Range,
}

impl UsagePurgeScope {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "today" => Self::Today,
            "last7" => Self::Last7Days,
            "last30" => Self::Last30Days,
            "range" => Self::Range,
            _ => Self::All,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePurgeRequest {
    pub scope: String,
    /// `scope = range` 时的起始日（`YYYY-MM-DD`，含）
    pub from_date: Option<String>,
    /// `scope = range` 时的结束日（`YYYY-MM-DD`，含）；缺省为今天
    pub to_date: Option<String>,
    /// 只清某个厂商（可以填已删除厂商的 `tool_id`，用于清理孤儿历史）
    pub tool_id: Option<String>,
    /// 只清某个 Agent 的用量（与页面上方筛选器保持一致，避免清掉看不见的数据）
    pub agent_id: Option<String>,
    /// 只清某个号池的用量
    pub pool_id: Option<String>,
    /// 只清某个模型
    pub model: Option<String>,
    /// 是否联动清理 `gateway_request_logs` 中同区间的明细
    pub include_traces: bool,
    /// 是否顺带移除"已无任何调用记录"的参考单价条目
    pub include_pricing: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePurgeResult {
    pub deleted_daily_rows: usize,
    pub deleted_trace_rows: usize,
    pub deleted_pricing_entries: usize,
}

/// 首次启动时把已有 `gateway_request_logs` 历史行一次性回填进 `gateway_usage_daily`。
pub(crate) fn backfill_usage_daily_from_logs(conn: &mut Connection) -> Result<(), StorageError> {
    let already: Option<String> = conn
        .query_row(
            "SELECT value_json FROM app_settings WHERE key = ?1",
            params![USAGE_DAILY_BACKFILLED_KEY],
            |r| r.get(0),
        )
        .optional()?;
    if already.is_some() {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let daily_count: i64 =
        tx.query_row("SELECT COUNT(*) FROM gateway_usage_daily", [], |r| r.get(0))?;
    if daily_count == 0 {
        let mut stmt = tx.prepare(
            "SELECT created_at, final_tool_id, final_account_id, final_account_label,
                    pool_id, pool_name, agent_id, final_model, status, ttft_ms,
                    total_tokens, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, duration_ms, usage_source,
                    cache_unknown
             FROM gateway_request_logs
             WHERE is_simulation = 0",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, i64>(9)?.max(0) as u64,
                    r.get::<_, i64>(10)?.max(0) as u64,
                    r.get::<_, i64>(11)?.max(0) as u64,
                    r.get::<_, i64>(12)?.max(0) as u64,
                    r.get::<_, i64>(13)?.max(0) as u64,
                    r.get::<_, i64>(14)?.max(0) as u64,
                    r.get::<_, i64>(15)?.max(0) as u64,
                    r.get::<_, i64>(16)?.max(0) as u64,
                    r.get::<_, String>(17)?,
                    r.get::<_, i64>(18)? != 0,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        for (
            created_at,
            tool_id,
            account_id,
            account_label,
            pool_id,
            pool_name,
            agent_id,
            model,
            status_raw,
            ttft_ms,
            total_tokens,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
            duration_ms,
            usage_source_raw,
            cache_unknown,
        ) in rows
        {
            let date = beijing_date_from_rfc3339(&created_at);
            let status = match status_raw.as_str() {
                "failover_success" => RoutingTraceStatus::FailoverSuccess,
                "failed" => RoutingTraceStatus::Failed,
                _ => RoutingTraceStatus::Success,
            };
            let source = if input_tokens == 0 && output_tokens == 0 && total_tokens > 0 {
                UsageSource::Estimated
            } else {
                UsageSource::from_str_lossy(&usage_source_raw)
            };
            let eff_input = if input_tokens == 0 && output_tokens == 0 && total_tokens > 0 {
                total_tokens
            } else {
                input_tokens
            };
            record_usage_daily_conn(
                &tx,
                &date,
                &tool_id,
                &account_id,
                &pool_id,
                &agent_id,
                &model,
                &account_label,
                &pool_name,
                status,
                ttft_ms,
                duration_ms.saturating_sub(ttft_ms),
                eff_input,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                reasoning_tokens,
                source,
                // 历史流水没有缓存分项标记：按「未上报缓存分项」处理，零缓存行
                // 自动归入 cache_unknown，不稀释命中率分母。
                false,
                cache_unknown,
            )?;
        }
    }

    let now = Utc::now().to_rfc3339();
    tx.execute(
        "INSERT INTO app_settings (key, value_json, updated_at)
         VALUES (?1, '\"done\"', ?2)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        params![USAGE_DAILY_BACKFILLED_KEY, now],
    )?;
    tx.commit()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn record_usage_daily_conn(
    conn: &Connection,
    date: &str,
    tool_id: &str,
    account_id: &str,
    pool_id: &str,
    agent_id: &str,
    model: &str,
    account_label: &str,
    pool_name: &str,
    status: RoutingTraceStatus,
    ttft_ms: u64,
    gen_duration_ms: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    reasoning_tokens: u64,
    usage_source: UsageSource,
    cache_reported: bool,
    cache_unknown: bool,
) -> Result<(), StorageError> {
    let now = Utc::now().to_rfc3339();
    let is_success = status != RoutingTraceStatus::Failed;
    let is_failover = status == RoutingTraceStatus::FailoverSuccess;
    let is_failed = status == RoutingTraceStatus::Failed;
    let is_measured = usage_source == UsageSource::Measured;
    let total_input = input_tokens + cache_read_tokens + cache_write_tokens;
    // 上游不统计缓存（显式标记、厂商级 CountsNoCache、或压根未返回缓存分项）的请求，
    // 其缓存读 0 不代表未命中：单列 unknown 并从命中率分母中剔除，否则这些请求的
    // 输入 token 会把混合窗口的命中率稀释成失真值。有真实缓存读写时一律按已统计计。
    let no_cache_tokens = cache_read_tokens.saturating_add(cache_write_tokens) == 0;
    let effective_unknown = is_measured
        && total_input > 0
        && no_cache_tokens
        && (!cache_reported
            || crate::providers::cache_is_unknown(
                tool_id,
                cache_unknown,
                cache_read_tokens,
                cache_write_tokens,
            ));
    let cache_eligible = is_measured && cache_reported && !effective_unknown && total_input > 0;
    let cache_unknown_count = if effective_unknown { 1u64 } else { 0u64 };
    let cache_unknown_tokens = if effective_unknown { total_input } else { 0u64 };
    let (measured_in, measured_out, measured_cr, measured_cw, measured_reas) = if is_measured {
        (
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
        )
    } else {
        (0, 0, 0, 0, 0)
    };
    let est_tokens = if usage_source == UsageSource::Estimated {
        input_tokens + output_tokens + cache_read_tokens + cache_write_tokens
    } else {
        0
    };
    let ttft_count = if is_success && ttft_ms > 0 {
        1i64
    } else {
        0i64
    };
    let ttft_sum = if ttft_count > 0 { ttft_ms as i64 } else { 0i64 };

    let existing_hist_raw: Option<String> = conn
        .query_row(
            "SELECT ttft_hist_json FROM gateway_usage_daily
             WHERE date = ?1 AND tool_id = ?2 AND account_id = ?3
               AND pool_id = ?4 AND agent_id = ?5 AND model = ?6",
            params![date, tool_id, account_id, pool_id, agent_id, model],
            |r| r.get(0),
        )
        .optional()?;
    let mut hist = existing_hist_raw
        .as_deref()
        .map(parse_hist)
        .unwrap_or([0u64; 10]);
    if ttft_count > 0 {
        let idx = ttft_bucket_index(ttft_ms);
        hist[idx] = hist[idx].saturating_add(1);
    }
    let hist_json = serde_json::to_string(&hist.to_vec())?;

    const MIN_TPS_OUTPUT_TOKENS: u64 = 5;
    const MIN_TPS_GEN_DURATION_MS: u64 = 50;
    let (gen_out, gen_ms) = if is_success
        && output_tokens >= MIN_TPS_OUTPUT_TOKENS
        && gen_duration_ms >= MIN_TPS_GEN_DURATION_MS
    {
        (output_tokens, gen_duration_ms)
    } else {
        (0, 0)
    };

    conn.execute(
        "INSERT INTO gateway_usage_daily (
            date, tool_id, account_id, pool_id, agent_id, model,
            account_label, pool_name,
            request_count, success_count, failover_count, failed_count,
            measured_count, cache_eligible_count, cache_unknown_count, cache_unknown_tokens,
            input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
            ttft_sum_ms, ttft_count, ttft_hist_json,
            gen_output_tokens, gen_duration_ms, estimated_tokens, updated_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
            1, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
            ?16, ?17, ?18, ?19, ?20,
            ?21, ?22, ?23, ?24, ?25, ?26, ?27
         )
         ON CONFLICT(date, tool_id, account_id, pool_id, agent_id, model) DO UPDATE SET
            account_label = CASE WHEN excluded.account_label != '' THEN excluded.account_label ELSE gateway_usage_daily.account_label END,
            pool_name = CASE WHEN excluded.pool_name != '' THEN excluded.pool_name ELSE gateway_usage_daily.pool_name END,
            request_count = gateway_usage_daily.request_count + 1,
            success_count = gateway_usage_daily.success_count + excluded.success_count,
            failover_count = gateway_usage_daily.failover_count + excluded.failover_count,
            failed_count = gateway_usage_daily.failed_count + excluded.failed_count,
            measured_count = gateway_usage_daily.measured_count + excluded.measured_count,
            cache_eligible_count = gateway_usage_daily.cache_eligible_count + excluded.cache_eligible_count,
            cache_unknown_count = gateway_usage_daily.cache_unknown_count + excluded.cache_unknown_count,
            cache_unknown_tokens = gateway_usage_daily.cache_unknown_tokens + excluded.cache_unknown_tokens,
            input_tokens = gateway_usage_daily.input_tokens + excluded.input_tokens,
            output_tokens = gateway_usage_daily.output_tokens + excluded.output_tokens,
            cache_read_tokens = gateway_usage_daily.cache_read_tokens + excluded.cache_read_tokens,
            cache_write_tokens = gateway_usage_daily.cache_write_tokens + excluded.cache_write_tokens,
            reasoning_tokens = gateway_usage_daily.reasoning_tokens + excluded.reasoning_tokens,
            ttft_sum_ms = gateway_usage_daily.ttft_sum_ms + excluded.ttft_sum_ms,
            ttft_count = gateway_usage_daily.ttft_count + excluded.ttft_count,
            ttft_hist_json = excluded.ttft_hist_json,
            gen_output_tokens = gateway_usage_daily.gen_output_tokens + excluded.gen_output_tokens,
            gen_duration_ms = gateway_usage_daily.gen_duration_ms + excluded.gen_duration_ms,
            estimated_tokens = gateway_usage_daily.estimated_tokens + excluded.estimated_tokens,
            updated_at = excluded.updated_at",
        params![
            date,
            tool_id,
            account_id,
            pool_id,
            agent_id,
            model,
            account_label,
            pool_name,
            is_success as i64,
            is_failover as i64,
            is_failed as i64,
            is_measured as i64,
            cache_eligible as i64,
            cache_unknown_count as i64,
            cache_unknown_tokens as i64,
            measured_in as i64,
            measured_out as i64,
            measured_cr as i64,
            measured_cw as i64,
            measured_reas as i64,
            ttft_sum,
            ttft_count,
            hist_json,
            gen_out as i64,
            gen_ms as i64,
            est_tokens as i64,
            now
        ],
    )?;
    Ok(())
}

#[derive(Default)]
struct AggBucket {
    label: String,
    tool_id: String,
    request_count: u64,
    success_count: u64,
    failover_count: u64,
    failed_count: u64,
    measured_count: u64,
    cache_eligible_count: u64,
    cache_unknown_count: u64,
    cache_unknown_tokens: u64,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    reasoning_tokens: u64,
    ttft_sum_ms: u64,
    ttft_count: u64,
    hist: [u64; 10],
    gen_output_tokens: u64,
    gen_duration_ms: u64,
    estimated_tokens: u64,
    /// 费用按币种分桶累加：`USD -> 1.23`、`CNY -> 8.90`。
    /// 绝不允许跨币种相加——旧实现只用一个 f64，等于把 1.23 美元和 8.90 元当成同一笔钱。
    estimated_costs: BTreeMap<String, f64>,
}

impl AggBucket {
    fn to_row(&self, key: String, deleted: bool, is_api_asset: bool) -> UsageBreakdownRow {
        let total_tokens = self.input_tokens
            + self.cache_read_tokens
            + self.cache_write_tokens
            + self.output_tokens;
        let total_input = self.input_tokens + self.cache_read_tokens + self.cache_write_tokens;
        let counted_input = total_input.saturating_sub(self.cache_unknown_tokens);
        let cache_hit_rate_pct = if counted_input > 0 {
            ((self.cache_read_tokens as f64 / counted_input as f64) * 100.0).round() as u8
        } else {
            0
        };
        let avg_ttft_ms = self.ttft_sum_ms.checked_div(self.ttft_count).unwrap_or(0);
        let p95_ttft_ms = estimate_p95_ms(&self.hist);
        let avg_output_tps = self
            .gen_output_tokens
            .saturating_mul(1000)
            .checked_div(self.gen_duration_ms)
            .unwrap_or(0);
        UsageBreakdownRow {
            key,
            label: if self.label.is_empty() {
                "-".into()
            } else {
                self.label.clone()
            },
            tool_id: self.tool_id.clone(),
            deleted,
            is_api_asset,
            request_count: self.request_count,
            failover_count: self.failover_count,
            failed_count: self.failed_count,
            measured_count: self.measured_count,
            cache_eligible_count: self.cache_eligible_count,
            cache_unknown_count: self.cache_unknown_count,
            cache_unknown_tokens: self.cache_unknown_tokens,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens,
            total_tokens,
            estimated_tokens: self.estimated_tokens,
            cache_hit_rate_pct,
            avg_ttft_ms,
            p95_ttft_ms,
            avg_output_tps,
            estimated_costs: self
                .estimated_costs
                .iter()
                .map(|(cur, amt)| (cur.clone(), (amt * 10000.0).round() / 10000.0))
                .collect(),
        }
    }
}

fn csv_escape(raw: &str) -> String {
    let trimmed = raw.trim();
    let safe = if trimmed.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{raw}")
    } else {
        raw.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

impl QwitchDatabase {
    /// 流式请求二阶段收尾：单事务回填 `gateway_request_logs` 明细列与状态 + 原子累加 `gateway_usage_daily`。
    #[allow(clippy::too_many_arguments)]
    pub fn finalize_routing_trace(
        &self,
        trace: &RoutingTraceItem,
        final_status: RoutingTraceStatus,
        attempts: Option<&[RoutingAttempt]>,
        input_tokens: u64,
        output_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        reasoning_tokens: u64,
        duration_ms: u64,
        actual_ttft_ms: u64,
        gen_duration_ms: u64,
        usage_source: UsageSource,
    ) -> Result<(), StorageError> {
        let total_tokens = input_tokens + cache_read_tokens + cache_write_tokens + output_tokens;
        let status_str = match final_status {
            RoutingTraceStatus::Success => "success",
            RoutingTraceStatus::FailoverSuccess => "failover_success",
            RoutingTraceStatus::Failed => "failed",
        };
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(atts) = attempts {
            let att_json = crate::storage::pools::attempts_json_for_storage(atts)?;
            tx.execute(
                "UPDATE gateway_request_logs
                 SET status = ?1, attempts_json = ?2,
                     total_tokens = ?3, input_tokens = ?4, output_tokens = ?5,
                     cache_read_tokens = ?6, cache_write_tokens = ?7, reasoning_tokens = ?8,
                     duration_ms = ?9, ttft_ms = ?10, usage_source = ?11, cache_unknown = ?13
                 WHERE trace_id = ?12",
                params![
                    status_str,
                    att_json,
                    total_tokens as i64,
                    input_tokens as i64,
                    output_tokens as i64,
                    cache_read_tokens as i64,
                    cache_write_tokens as i64,
                    reasoning_tokens as i64,
                    duration_ms as i64,
                    actual_ttft_ms as i64,
                    usage_source.as_str(),
                    trace.id,
                    trace.cache_unknown as i64
                ],
            )?;
        } else {
            tx.execute(
                "UPDATE gateway_request_logs
                 SET status = ?1,
                     total_tokens = ?2, input_tokens = ?3, output_tokens = ?4,
                     cache_read_tokens = ?5, cache_write_tokens = ?6, reasoning_tokens = ?7,
                     duration_ms = ?8, ttft_ms = ?9, usage_source = ?10, cache_unknown = ?12
                 WHERE trace_id = ?11",
                params![
                    status_str,
                    total_tokens as i64,
                    input_tokens as i64,
                    output_tokens as i64,
                    cache_read_tokens as i64,
                    cache_write_tokens as i64,
                    reasoning_tokens as i64,
                    duration_ms as i64,
                    actual_ttft_ms as i64,
                    usage_source.as_str(),
                    trace.id,
                    trace.cache_unknown as i64
                ],
            )?;
        }

        let trace_created_at: Option<String> = tx
            .query_row(
                "SELECT created_at FROM gateway_request_logs WHERE trace_id = ?1",
                params![trace.id],
                |row| row.get(0),
            )
            .optional()?;
        let today = trace_created_at
            .as_deref()
            .map(beijing_date_from_rfc3339)
            .unwrap_or_else(beijing_today);
        record_usage_daily_conn(
            &tx,
            &today,
            &trace.final_tool_id,
            &trace.final_account_id,
            &trace.pool_id,
            trace.agent_id.as_str(),
            &trace.final_model,
            &trace.final_account_label,
            &trace.pool_name,
            final_status,
            actual_ttft_ms,
            gen_duration_ms,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
            usage_source,
            trace.cache_reported,
            trace.cache_unknown,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 缓冲成功/失败/直通路径：单事务写入 `gateway_request_logs` 并累加 `gateway_usage_daily`。
    pub fn append_and_finalize_routing_trace(
        &self,
        trace: &RoutingTraceItem,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::insert_routing_trace_conn(&tx, trace)?;
        let today = beijing_today();
        record_usage_daily_conn(
            &tx,
            &today,
            &trace.final_tool_id,
            &trace.final_account_id,
            &trace.pool_id,
            trace.agent_id.as_str(),
            &trace.final_model,
            &trace.final_account_label,
            &trace.pool_name,
            trace.status,
            trace.ttft_ms,
            trace.duration_ms.saturating_sub(trace.ttft_ms),
            trace.input_tokens,
            trace.output_tokens,
            trace.cache_read_tokens,
            trace.cache_write_tokens,
            trace.reasoning_tokens,
            trace.usage_source,
            trace.cache_reported,
            trace.cache_unknown,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 流式请求延迟落盘：单锁单事务直接以最终状态写入日志、日聚合与池统计，避免中断流先落 Success 再改 Failed。
    #[allow(clippy::too_many_arguments)]
    pub fn record_stream_routing_trace(
        &self,
        trace: &RoutingTraceItem,
        pool_stats: Option<(&str, bool, bool)>,
        gen_duration_ms: u64,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        Self::insert_routing_trace_conn(&tx, trace)?;
        if let Some((pool_id, failover_occurred, cache_hit)) = pool_stats {
            Self::increment_pool_stats_conn(&tx, pool_id, failover_occurred, cache_hit)?;
        }
        let today = beijing_today();
        record_usage_daily_conn(
            &tx,
            &today,
            &trace.final_tool_id,
            &trace.final_account_id,
            &trace.pool_id,
            trace.agent_id.as_str(),
            &trace.final_model,
            &trace.final_account_label,
            &trace.pool_name,
            trace.status,
            trace.ttft_ms,
            gen_duration_ms,
            trace.input_tokens,
            trace.output_tokens,
            trace.cache_read_tokens,
            trace.cache_write_tokens,
            trace.reasoning_tokens,
            trace.usage_source,
            trace.cache_reported,
            trace.cache_unknown,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 读取各 Agent 最近一条有效的实测输出速度与首字耗时（用于重启/空闲后回填驾驶舱）。
    /// 返回 `agent_id -> (tps, ttft_ms, created_at_ms)`。
    pub fn latest_agent_speeds(
        &self,
        cutoff_iso: &str,
    ) -> Result<crate::gateway::cockpit::AgentSpeedMap, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT agent_id, output_tokens, duration_ms, ttft_ms, created_at
             FROM gateway_request_logs
             WHERE is_simulation = 0
               AND created_at >= ?1
               AND status IN ('success', 'failover_success')
               AND output_tokens >= 8
               AND duration_ms > 0
             ORDER BY id DESC
             LIMIT 1000",
        )?;
        let rows = stmt.query_map([cutoff_iso], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?.max(0) as u64,
                r.get::<_, i64>(2)?.max(0) as u64,
                r.get::<_, i64>(3)?.max(0) as u64,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (agent_id, output_tokens, duration_ms, ttft_ms, created_at) = row?;
            if agent_id.trim().is_empty() || out.contains_key(&agent_id) {
                continue;
            }
            let Ok(dt) = chrono::DateTime::parse_from_rfc3339(&created_at) else {
                continue;
            };
            let ts_ms = dt.timestamp_millis();
            if ts_ms <= 0 {
                continue;
            }
            let gen_ms = if duration_ms > ttft_ms.saturating_add(200) {
                duration_ms - ttft_ms
            } else {
                duration_ms
            };
            let Some(tps) = crate::gateway::cockpit::compute_output_tps(output_tokens, gen_ms)
            else {
                continue;
            };
            out.insert(agent_id, (tps, (ttft_ms > 0).then_some(ttft_ms), ts_ms));
        }
        Ok(out)
    }

    pub fn get_api_model_pricing(
        &self,
    ) -> Result<HashMap<String, ApiModelPriceEntry>, StorageError> {
        let raw = self.get_setting(USAGE_PRICING_SETTING_KEY)?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<HashMap<String, ApiModelPriceEntry>>(&s).ok())
            .unwrap_or_default())
    }

    pub fn save_api_model_pricing(
        &self,
        pricing: &HashMap<String, ApiModelPriceEntry>,
    ) -> Result<(), StorageError> {
        let cleaned: HashMap<String, ApiModelPriceEntry> = pricing
            .iter()
            .filter(|(k, v)| {
                !k.trim().is_empty()
                    && (v.input_per_1m > 0.0
                        || v.output_per_1m > 0.0
                        || v.cache_read_per_1m.unwrap_or(0.0) > 0.0)
            })
            .map(|(k, v)| (k.trim().to_string(), v.clone()))
            .collect();
        let json = serde_json::to_string(&cleaned)?;
        self.set_setting(USAGE_PRICING_SETTING_KEY, &json)
    }

    /// 显式删除某条参考单价。
    ///
    /// `save_api_model_pricing` 会把"三项全 0"的条目过滤掉，那是隐式删除；
    /// 但用户在弹窗里想做的就是"把这个模型从我的清单里拿掉"，
    /// 让这个动作依赖"把 3 个输入框都清空再保存"是不可接受的。
    pub fn delete_api_model_pricing(&self, model: &str) -> Result<bool, StorageError> {
        let model = model.trim().to_string();
        if model.is_empty() {
            return Err(StorageError::Validation(
                "ERR_USAGE_PRICING_MODEL_EMPTY|empty".into(),
            ));
        }
        let mut removed = false;
        self.update_json_setting(USAGE_PRICING_SETTING_KEY, |current| {
            let mut map: HashMap<String, ApiModelPriceEntry> = current
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            removed = map.remove(&model).is_some();
            Ok(Some(serde_json::to_string(&map)?))
        })?;
        Ok(removed)
    }

    /// 清理观测账本。
    ///
    /// 此前 `gateway_usage_daily` 是"只写不删"的永久表，全仓没有任何删除通道，
    /// 用户清理历史只能删库。这里把"清多少、清谁"做成一等能力：
    /// 时间范围 × 厂商 × 模型，可选联动明细流水与孤儿单价。
    ///
    /// 语义要点：
    /// - **单事务**：聚合行与流水行要么一起删掉，要么都不动；
    /// - **幂等**：重复清理返回 0 行，不是错误；
    /// - **不缩文件**：SQLite 删行不归还磁盘，UI 需说明（此处刻意不 VACUUM，
    ///   写入期 VACUUM 会整库重写并长时间阻塞网关写入）。
    pub fn purge_gateway_usage(
        &self,
        req: &UsagePurgeRequest,
    ) -> Result<UsagePurgeResult, StorageError> {
        let scope = UsagePurgeScope::parse(&req.scope);
        let today = Utc::now().with_timezone(&cst_offset()).date_naive();
        let fmt = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();

        let (from_date, to_date): (Option<String>, Option<String>) = match scope {
            UsagePurgeScope::All => (None, None),
            UsagePurgeScope::Today => (Some(fmt(today)), Some(fmt(today))),
            UsagePurgeScope::Last7Days => (Some(fmt(today - Duration::days(6))), Some(fmt(today))),
            UsagePurgeScope::Last30Days => {
                (Some(fmt(today - Duration::days(29))), Some(fmt(today)))
            }
            UsagePurgeScope::Range => {
                let from_raw = req.from_date.as_deref().unwrap_or("").trim();
                let from =
                    chrono::NaiveDate::parse_from_str(from_raw, "%Y-%m-%d").map_err(|_| {
                        StorageError::Validation("ERR_USAGE_PURGE_BAD_RANGE|from".into())
                    })?;
                let to = match req
                    .to_date
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(raw) => {
                        chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|_| {
                            StorageError::Validation("ERR_USAGE_PURGE_BAD_RANGE|to".into())
                        })?
                    }
                    None => today,
                };
                if from > to {
                    return Err(StorageError::Validation(
                        "ERR_USAGE_PURGE_BAD_RANGE|order".into(),
                    ));
                }
                (Some(fmt(from)), Some(fmt(to)))
            }
        };

        let tool = req
            .tool_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let agent = req
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let pool = req
            .pool_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let model = req
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // 单价必须在同一写事务内读取，避免并发 save/delete_api_model_pricing 丢失更新。
        let pricing_before: HashMap<String, ApiModelPriceEntry> = if req.include_pricing {
            let raw: Option<String> = tx
                .query_row(
                    "SELECT value_json FROM app_settings WHERE key = ?1",
                    params![USAGE_PRICING_SETTING_KEY],
                    |r| r.get(0),
                )
                .optional()?;
            raw.and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        let deleted_daily_rows = tx.execute(
            "DELETE FROM gateway_usage_daily
             WHERE (?1 IS NULL OR date >= ?1)
               AND (?2 IS NULL OR date <= ?2)
               AND (?3 IS NULL OR tool_id = ?3)
               AND (?4 IS NULL OR agent_id = ?4)
               AND (?5 IS NULL OR pool_id = ?5)
               AND (?6 IS NULL OR model = ?6)",
            params![from_date, to_date, tool, agent, pool, model],
        )?;

        let mut deleted_trace_rows = 0usize;
        if req.include_traces {
            let start_iso = from_date.as_deref().and_then(|d| bj_midnight_utc(d, 0));
            let end_iso = to_date.as_deref().and_then(|d| bj_midnight_utc(d, 1));
            deleted_trace_rows = tx.execute(
                "DELETE FROM gateway_request_logs
                 WHERE (?1 IS NULL OR created_at >= ?1)
                   AND (?2 IS NULL OR created_at < ?2)
                   AND (?3 IS NULL OR final_tool_id = ?3)
                   AND (?4 IS NULL OR agent_id = ?4)
                   AND (?5 IS NULL OR pool_id = ?5)
                   AND (?6 IS NULL OR final_model = ?6)",
                params![start_iso, end_iso, tool, agent, pool, model],
            )?;
        }

        let mut deleted_pricing_entries = 0usize;
        if req.include_pricing {
            let mut remaining: HashSet<String> = HashSet::new();
            {
                let mut stmt = tx.prepare(
                    "SELECT DISTINCT model FROM gateway_usage_daily
                     WHERE tool_id LIKE 'api_%' AND model != ''",
                )?;
                for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                    remaining.insert(row?);
                }
            }
            let kept: HashMap<String, ApiModelPriceEntry> = pricing_before
                .iter()
                .filter(|(m, _)| remaining.contains(*m))
                .map(|(m, v)| (m.clone(), v.clone()))
                .collect();
            deleted_pricing_entries = pricing_before.len().saturating_sub(kept.len());
            if deleted_pricing_entries > 0 {
                let json = serde_json::to_string(&kept)?;
                tx.execute(
                    "INSERT INTO app_settings (key, value_json, updated_at)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json,
                                                   updated_at = excluded.updated_at",
                    params![USAGE_PRICING_SETTING_KEY, json, Utc::now().to_rfc3339()],
                )?;
            }
        }

        tx.commit()?;
        Ok(UsagePurgeResult {
            deleted_daily_rows,
            deleted_trace_rows,
            deleted_pricing_entries,
        })
    }

    pub fn query_gateway_usage_overview(
        &self,
        days: u32,
        agent_id: Option<&str>,
        pool_id: Option<&str>,
        tool_id: Option<&str>,
    ) -> Result<GatewayUsageOverview, StorageError> {
        let norm_days = match days {
            1 => 1,
            30 => 30,
            _ => 7,
        };
        let pricing = self.get_api_model_pricing()?;

        let today_bj = Utc::now().with_timezone(&cst_offset()).date_naive();
        let start_date = (today_bj - Duration::days((norm_days - 1) as i64))
            .format("%Y-%m-%d")
            .to_string();
        let today_str = today_bj.format("%Y-%m-%d").to_string();

        let conn = self.conn();

        // 现存账号 / 号池名称映射（用于判断 deleted 与展示最新改名）
        let mut live_accounts: HashMap<String, String> = HashMap::new();
        let mut live_accounts_by_tool_label: HashMap<(String, String), Option<String>> =
            HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT id, tool_id, label FROM accounts")?;
            for row in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (id, tid, label) = row?;
                live_accounts.insert(id.clone(), label.clone());
                live_accounts_by_tool_label
                    .entry((tid, label))
                    .and_modify(|slot| *slot = None)
                    .or_insert_with(|| Some(id));
            }
        }
        let mut live_pools: HashMap<String, String> = HashMap::new();
        {
            let mut stmt = conn.prepare("SELECT id, name FROM account_pools")?;
            for row in
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            {
                let (id, name) = row?;
                live_pools.insert(id, name);
            }
        }

        // ---- 单价弹窗数据源：模型 × 厂商 × 最近调用日 ----
        //
        // 旧实现是「全历史 DISTINCT model」，于是删掉的 api_* 厂商留下的模型
        // 会永久霸占"当前可配置模型"清单。这里补两个判定：
        //   1. live：`api_providers` 表里是否还有这个厂商；
        //   2. last_seen：最后一次调用日期，用于"是否落在当前时间窗内"。
        // 历史仍然保留（账本的价值），只是不再冒充"现存模型"。
        let live_api_ids: HashSet<String> = {
            let mut stmt = conn.prepare("SELECT id FROM api_providers")?;
            let mut ids = HashSet::new();
            for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                ids.insert(row?);
            }
            ids
        };
        let mut api_model_meta: HashMap<String, (bool, String)> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT model, tool_id, MAX(date) FROM gateway_usage_daily
                 WHERE tool_id LIKE 'api_%' AND model != ''
                 GROUP BY model, tool_id",
            )?;
            for row in stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })? {
                let (model, tid, last_seen) = row?;
                let slot = api_model_meta
                    .entry(model)
                    .or_insert_with(|| (false, String::new()));
                slot.0 = slot.0 || live_api_ids.contains(&tid);
                if last_seen > slot.1 {
                    slot.1 = last_seen;
                }
            }
        }
        // 单价配置里仍然存在、但账本中已无任何调用的条目也要列出来——
        // 否则它们在弹窗里不可见，也就永远删不掉（用户口中"删过的还显示"的另一半）。
        for model in pricing.keys() {
            api_model_meta
                .entry(model.clone())
                .or_insert_with(|| (false, String::new()));
        }
        let mut api_model_options: Vec<ApiModelOption> = api_model_meta
            .into_iter()
            .map(|(model, (live, last_seen))| ApiModelOption {
                live,
                in_window: !last_seen.is_empty() && last_seen >= start_date,
                price: pricing.get(&model).cloned(),
                model,
                last_seen,
            })
            .collect();
        api_model_options.sort_by(|a, b| {
            b.live
                .cmp(&a.live)
                .then_with(|| b.in_window.cmp(&a.in_window))
                .then_with(|| b.last_seen.cmp(&a.last_seen))
                .then_with(|| a.model.cmp(&b.model))
        });

        let mut stmt = conn.prepare(
            "SELECT date, tool_id, account_id, pool_id, agent_id, model,
                    account_label, pool_name,
                    request_count, success_count, failover_count, failed_count,
                    measured_count, cache_eligible_count,
                    cache_unknown_count, cache_unknown_tokens,
                    input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens,
                    ttft_sum_ms, ttft_count, ttft_hist_json,
                    gen_output_tokens, gen_duration_ms, estimated_tokens
             FROM gateway_usage_daily
             WHERE date >= ?1
               AND (?2 IS NULL OR agent_id = ?2)
               AND (?3 IS NULL OR pool_id = ?3)
               AND (?4 IS NULL OR tool_id = ?4)",
        )?;
        let rows = stmt
            .query_map(params![start_date, agent_id, pool_id, tool_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, i64>(8)?.max(0) as u64,
                    r.get::<_, i64>(9)?.max(0) as u64,
                    r.get::<_, i64>(10)?.max(0) as u64,
                    r.get::<_, i64>(11)?.max(0) as u64,
                    r.get::<_, i64>(12)?.max(0) as u64,
                    r.get::<_, i64>(13)?.max(0) as u64,
                    r.get::<_, i64>(14)?.max(0) as u64,
                    r.get::<_, i64>(15)?.max(0) as u64,
                    r.get::<_, i64>(16)?.max(0) as u64,
                    r.get::<_, i64>(17)?.max(0) as u64,
                    r.get::<_, i64>(18)?.max(0) as u64,
                    r.get::<_, i64>(19)?.max(0) as u64,
                    r.get::<_, i64>(20)?.max(0) as u64,
                    r.get::<_, i64>(21)?.max(0) as u64,
                    r.get::<_, i64>(22)?.max(0) as u64,
                    r.get::<_, String>(23)?,
                    r.get::<_, i64>(24)?.max(0) as u64,
                    r.get::<_, i64>(25)?.max(0) as u64,
                    r.get::<_, i64>(26)?.max(0) as u64,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut total_requests = 0u64;
        let mut success_count = 0u64;
        let mut failover_count = 0u64;
        let mut failed_count = 0u64;
        let mut measured_count = 0u64;
        let mut cache_eligible_count = 0u64;
        let mut cache_unknown_count = 0u64;
        let mut cache_unknown_tokens = 0u64;
        let mut total_in = 0u64;
        let mut total_out = 0u64;
        let mut total_cr = 0u64;
        let mut total_cw = 0u64;
        let mut total_reas = 0u64;
        let mut ttft_sum_ms = 0u64;
        let mut ttft_count = 0u64;
        let mut total_hist = [0u64; 10];
        let mut gen_out_sum = 0u64;
        let mut gen_dur_sum = 0u64;
        let mut total_estimated_tokens = 0u64;
        let mut estimated_api_costs: HashMap<String, f64> = HashMap::new();

        let mut daily_map: BTreeMap<String, UsageTrendBucket> = BTreeMap::new();
        let mut acc_map: HashMap<String, AggBucket> = HashMap::new();
        let mut pool_map: HashMap<String, AggBucket> = HashMap::new();
        let mut agent_map: HashMap<String, AggBucket> = HashMap::new();
        let mut model_map: HashMap<String, AggBucket> = HashMap::new();
        let mut tool_map: HashMap<String, AggBucket> = HashMap::new();

        for (
            date,
            tid,
            aid,
            pid,
            agid,
            model,
            acc_snap,
            pool_snap,
            reqs,
            succ,
            fo,
            fail,
            meas,
            ce,
            cu_cnt,
            cu_tok,
            inp,
            outp,
            cr,
            cw,
            reas,
            t_sum,
            t_cnt,
            hist_raw,
            g_out,
            g_dur,
            est_tok,
        ) in rows
        {
            let hist = parse_hist(&hist_raw);
            total_requests += reqs;
            success_count += succ;
            failover_count += fo;
            failed_count += fail;
            measured_count += meas;
            cache_eligible_count += ce;
            cache_unknown_count += cu_cnt;
            cache_unknown_tokens += cu_tok;
            total_in += inp;
            total_out += outp;
            total_cr += cr;
            total_cw += cw;
            total_reas += reas;
            ttft_sum_ms += t_sum;
            ttft_count += t_cnt;
            merge_hist(&mut total_hist, &hist);
            gen_out_sum += g_out;
            gen_dur_sum += g_dur;
            total_estimated_tokens += est_tok;

            let is_api = is_api_provider_tool_id(&tid);
            let mut row_cost: Option<(f64, String)> = None;
            if is_api {
                if let Some(price) = pricing.get(&model) {
                    let cr_rate = price.cache_read_per_1m.unwrap_or(price.input_per_1m * 0.1);
                    let cost = (inp as f64 / 1_000_000.0) * price.input_per_1m
                        + (outp as f64 / 1_000_000.0) * price.output_per_1m
                        + (cr as f64 / 1_000_000.0) * cr_rate
                        + (cw as f64 / 1_000_000.0) * price.input_per_1m;
                    let cur = price.currency.clone();
                    *estimated_api_costs.entry(cur.clone()).or_insert(0.0) += cost;
                    row_cost = Some((cost, cur));
                }
            }

            if norm_days > 1 {
                let tb = daily_map
                    .entry(date.clone())
                    .or_insert_with(|| UsageTrendBucket {
                        label: date.clone(),
                        request_count: 0,
                        failed_count: 0,
                        input_tokens: 0,
                        cache_read_tokens: 0,
                        cache_write_tokens: 0,
                        output_tokens: 0,
                        total_tokens: 0,
                        estimated_tokens: 0,
                    });
                tb.request_count += reqs;
                tb.failed_count += fail;
                tb.input_tokens += inp;
                tb.cache_read_tokens += cr;
                tb.cache_write_tokens += cw;
                tb.output_tokens += outp;
                tb.total_tokens += inp + cr + cw + outp;
                tb.estimated_tokens += est_tok;
            }

            let resolved_aid = if aid.is_empty() {
                live_accounts_by_tool_label
                    .get(&(tid.clone(), acc_snap.clone()))
                    .and_then(|opt| opt.clone())
            } else {
                None
            };
            let acc_key = if let Some(ref rid) = resolved_aid {
                rid.clone()
            } else if aid.is_empty() {
                format!("{tid}::{acc_snap}")
            } else {
                aid.clone()
            };
            let acc_label = resolved_aid
                .as_ref()
                .and_then(|rid| live_accounts.get(rid))
                .or_else(|| live_accounts.get(&aid))
                .cloned()
                .unwrap_or_else(|| acc_snap.clone());
            let pool_label = live_pools
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| pool_snap.clone());

            let accum =
                |map: &mut HashMap<String, AggBucket>, k: String, lbl: String, tool: String| {
                    let b = map.entry(k).or_default();
                    if b.label.is_empty() {
                        b.label = lbl;
                    }
                    if b.tool_id.is_empty() {
                        b.tool_id = tool;
                    }
                    b.request_count += reqs;
                    b.success_count += succ;
                    b.failover_count += fo;
                    b.failed_count += fail;
                    b.measured_count += meas;
                    b.cache_eligible_count += ce;
                    b.cache_unknown_count += cu_cnt;
                    b.cache_unknown_tokens += cu_tok;
                    b.input_tokens += inp;
                    b.output_tokens += outp;
                    b.cache_read_tokens += cr;
                    b.cache_write_tokens += cw;
                    b.reasoning_tokens += reas;
                    b.ttft_sum_ms += t_sum;
                    b.ttft_count += t_cnt;
                    merge_hist(&mut b.hist, &hist);
                    b.gen_output_tokens += g_out;
                    b.gen_duration_ms += g_dur;
                    b.estimated_tokens += est_tok;
                    if let Some((c, ref cur)) = row_cost {
                        *b.estimated_costs.entry(cur.clone()).or_insert(0.0) += c;
                    }
                };

            accum(&mut acc_map, acc_key, acc_label, tid.clone());
            accum(&mut pool_map, pid.clone(), pool_label, String::new());
            accum(&mut agent_map, agid.clone(), agid.clone(), String::new());
            accum(&mut model_map, model.clone(), model.clone(), tid.clone());
            // 按厂商归因：label 先放 tool_id，前端有品牌名时再覆盖；
            // 厂商已删除时正好回落到原始 id，配合 deleted 徽标说明"这是历史残留"。
            accum(&mut tool_map, tid.clone(), tid.clone(), tid.clone());
        }

        // 趋势桶补齐
        let trend = if norm_days == 1 {
            let mut hourly: Vec<UsageTrendBucket> = (0..24)
                .map(|h| UsageTrendBucket {
                    label: format!("{h:02}:00"),
                    request_count: 0,
                    failed_count: 0,
                    input_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    estimated_tokens: 0,
                })
                .collect();
            // 「今日」趋势此前把整张流水表扫一遍再在 Rust 里逐行判日期：
            // ① 无法走索引；② 流水表只滚动保留 ~2000 行，当日请求超过 2000 时
            // 趋势会被悄悄截断，而 KPI 来自日聚合表仍然准确——同一屏两个数字打架。
            // 现在把北京日界换算成 UTC 边界下推到 SQL，并保留 Rust 侧日期校验兜底。
            let day_start_utc = bj_midnight_utc(&today_str, 0);
            let day_end_utc = bj_midnight_utc(&today_str, 1);
            let mut h_stmt = conn.prepare(
                "SELECT created_at, status, input_tokens, cache_read_tokens,
                        cache_write_tokens, output_tokens, usage_source, total_tokens
                 FROM gateway_request_logs
                 WHERE is_simulation = 0
                   AND (?1 IS NULL OR agent_id = ?1)
                   AND (?2 IS NULL OR pool_id = ?2)
                   AND (?3 IS NULL OR final_tool_id = ?3)
                   AND (?4 IS NULL OR created_at >= ?4)
                   AND (?5 IS NULL OR created_at < ?5)",
            )?;
            let bj = cst_offset();
            for row in h_stmt.query_map(
                params![agent_id, pool_id, tool_id, day_start_utc, day_end_utc],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?.max(0) as u64,
                        r.get::<_, i64>(3)?.max(0) as u64,
                        r.get::<_, i64>(4)?.max(0) as u64,
                        r.get::<_, i64>(5)?.max(0) as u64,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?.max(0) as u64,
                    ))
                },
            )? {
                let (created_at, status_raw, inp, cr, cw, outp, src_raw, tot_tok) = row?;
                let Ok(dt) = DateTime::parse_from_rfc3339(created_at.trim()) else {
                    continue;
                };
                let dt_bj = dt.with_timezone(&bj);
                if dt_bj.format("%Y-%m-%d").to_string() != today_str {
                    continue;
                }
                let hour = dt_bj
                    .format("%H")
                    .to_string()
                    .parse::<usize>()
                    .unwrap_or(0)
                    .min(23);
                let b = &mut hourly[hour];
                b.request_count += 1;
                if status_raw == "failed" {
                    b.failed_count += 1;
                }
                if UsageSource::from_str_lossy(&src_raw) == UsageSource::Measured {
                    b.input_tokens += inp;
                    b.cache_read_tokens += cr;
                    b.cache_write_tokens += cw;
                    b.output_tokens += outp;
                    b.total_tokens += inp + cr + cw + outp;
                } else if tot_tok > 0 {
                    b.estimated_tokens += tot_tok;
                }
            }
            hourly
        } else {
            let mut out = Vec::with_capacity(norm_days as usize);
            for offset in (0..norm_days).rev() {
                let d = (today_bj - Duration::days(offset as i64))
                    .format("%Y-%m-%d")
                    .to_string();
                let item = daily_map.remove(&d).unwrap_or(UsageTrendBucket {
                    label: d,
                    request_count: 0,
                    failed_count: 0,
                    input_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    output_tokens: 0,
                    total_tokens: 0,
                    estimated_tokens: 0,
                });
                out.push(item);
            }
            out
        };

        let sort_rows = |mut v: Vec<UsageBreakdownRow>| -> Vec<UsageBreakdownRow> {
            v.sort_by(|a, b| {
                (b.total_tokens + b.estimated_tokens)
                    .cmp(&(a.total_tokens + a.estimated_tokens))
                    .then_with(|| b.request_count.cmp(&a.request_count))
            });
            v
        };

        let by_account = sort_rows(
            acc_map
                .into_iter()
                .map(|(k, b)| {
                    let deleted = !k.contains("::") && !live_accounts.contains_key(&k);
                    let is_api = is_api_provider_tool_id(&b.tool_id);
                    b.to_row(k, deleted, is_api)
                })
                .collect(),
        );
        let by_pool = sort_rows(
            pool_map
                .into_iter()
                .map(|(k, b)| {
                    let deleted =
                        !k.is_empty() && k != "codex-native" && !live_pools.contains_key(&k);
                    b.to_row(k, deleted, false)
                })
                .collect(),
        );
        let by_agent = sort_rows(
            agent_map
                .into_iter()
                .map(|(k, b)| b.to_row(k, false, false))
                .collect(),
        );
        let by_model = sort_rows(
            model_map
                .into_iter()
                .map(|(k, b)| {
                    let is_api = is_api_provider_tool_id(&b.tool_id);
                    b.to_row(k, false, is_api)
                })
                .collect(),
        );
        // 按厂商：已下线的 api_* 厂商在这里会显示成「已删除」，
        // 用户因此能直接看到"删掉的那家还占了多少 token / 多少钱"。
        let by_tool = sort_rows(
            tool_map
                .into_iter()
                .map(|(k, b)| {
                    let is_api = is_api_provider_tool_id(&k);
                    let deleted = is_api && !live_api_ids.contains(&k);
                    b.to_row(k, deleted, is_api)
                })
                .collect(),
        );

        let total_tokens = total_in + total_cr + total_cw + total_out;
        let total_input = total_in + total_cr + total_cw;
        // 命中率分母剔除上游未统计缓存的请求（与 magpie Totals.HitRate 同口径）。
        let counted_input = total_input.saturating_sub(cache_unknown_tokens);
        let cache_hit_rate_pct = if counted_input > 0 {
            ((total_cr as f64 / counted_input as f64) * 100.0).round() as u8
        } else {
            0
        };
        let measured_coverage_pct = if total_requests > 0 {
            ((measured_count as f64 / total_requests as f64) * 100.0).round() as u8
        } else {
            0
        };
        let avg_ttft_ms = ttft_sum_ms.checked_div(ttft_count).unwrap_or(0);
        let p95_ttft_ms = estimate_p95_ms(&total_hist);
        let avg_output_tps = gen_out_sum
            .saturating_mul(1000)
            .checked_div(gen_dur_sum)
            .unwrap_or(0);

        for val in estimated_api_costs.values_mut() {
            *val = (*val * 10000.0).round() / 10000.0;
        }

        Ok(GatewayUsageOverview {
            days: norm_days,
            kpi: UsageKpiSummary {
                total_requests,
                success_count,
                failover_count,
                failed_count,
                measured_count,
                measured_coverage_pct,
                cache_eligible_count,
                cache_unknown_count,
                cache_unknown_tokens,
                input_tokens: total_in,
                output_tokens: total_out,
                cache_read_tokens: total_cr,
                cache_write_tokens: total_cw,
                reasoning_tokens: total_reas,
                total_tokens,
                estimated_tokens: total_estimated_tokens,
                cache_hit_rate_pct,
                avg_ttft_ms,
                p95_ttft_ms,
                avg_output_tps,
                estimated_api_costs,
            },
            trend,
            by_account,
            by_pool,
            by_agent,
            by_model,
            by_tool,
            api_model_options,
        })
    }

    pub fn export_gateway_usage_csv(
        &self,
        days: u32,
        agent_id: Option<&str>,
        pool_id: Option<&str>,
        tool_id: Option<&str>,
    ) -> Result<String, StorageError> {
        let norm_days = match days {
            1 => 1,
            30 => 30,
            _ => 7,
        };
        let today_bj = Utc::now().with_timezone(&cst_offset()).date_naive();
        let start_date = (today_bj - Duration::days((norm_days - 1) as i64))
            .format("%Y-%m-%d")
            .to_string();

        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT date, tool_id, account_label, pool_name, agent_id, model,
                    request_count, success_count, failover_count, failed_count,
                    input_tokens, cache_read_tokens, cache_write_tokens, output_tokens,
                    reasoning_tokens, ttft_sum_ms, ttft_count, ttft_hist_json,
                    gen_output_tokens, gen_duration_ms,
                    cache_eligible_count, cache_unknown_count, cache_unknown_tokens
             FROM gateway_usage_daily
             WHERE date >= ?1
               AND (?2 IS NULL OR agent_id = ?2)
               AND (?3 IS NULL OR pool_id = ?3)
               AND (?4 IS NULL OR tool_id = ?4)
             ORDER BY date DESC, (input_tokens + cache_read_tokens + cache_write_tokens + output_tokens) DESC",
        )?;

        let mut csv = String::from("\u{FEFF}date,tool_id,account_label,pool_name,agent_id,model,requests,success,failover,failed,input_tokens,cache_read_tokens,cache_write_tokens,output_tokens,reasoning_tokens,total_tokens,cache_hit_rate_pct,avg_ttft_ms,p95_ttft_ms,avg_output_tps\n");
        for row in stmt.query_map(params![start_date, agent_id, pool_id, tool_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?.max(0) as u64,
                r.get::<_, i64>(7)?.max(0) as u64,
                r.get::<_, i64>(8)?.max(0) as u64,
                r.get::<_, i64>(9)?.max(0) as u64,
                r.get::<_, i64>(10)?.max(0) as u64,
                r.get::<_, i64>(11)?.max(0) as u64,
                r.get::<_, i64>(12)?.max(0) as u64,
                r.get::<_, i64>(13)?.max(0) as u64,
                r.get::<_, i64>(14)?.max(0) as u64,
                r.get::<_, i64>(15)?.max(0) as u64,
                r.get::<_, i64>(16)?.max(0) as u64,
                r.get::<_, String>(17)?,
                r.get::<_, i64>(18)?.max(0) as u64,
                r.get::<_, i64>(19)?.max(0) as u64,
                r.get::<_, i64>(20)?.max(0) as u64,
                r.get::<_, i64>(21)?.max(0) as u64,
                r.get::<_, i64>(22)?.max(0) as u64,
            ))
        })? {
            let (
                date,
                tid,
                acc_lbl,
                pool_name,
                ag_id,
                model,
                reqs,
                succ,
                fo,
                fail,
                inp,
                cr,
                cw,
                outp,
                reas,
                t_sum,
                t_cnt,
                hist_raw,
                g_out,
                g_dur,
                ce,
                _cu_cnt,
                cu_tok,
            ) = row?;
            let total = inp + cr + cw + outp;
            let total_in = inp + cr + cw;
            let counted_in = total_in.saturating_sub(cu_tok);
            let hit_pct = if ce > 0 && counted_in > 0 {
                ((cr as f64 / counted_in as f64) * 100.0).round() as u64
            } else {
                0
            };
            let avg_ttft = t_sum.checked_div(t_cnt).unwrap_or(0);
            let p95_ttft = estimate_p95_ms(&parse_hist(&hist_raw));
            let tps = g_out.saturating_mul(1000).checked_div(g_dur).unwrap_or(0);
            csv.push_str(&format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                csv_escape(&date),
                csv_escape(&tid),
                csv_escape(&acc_lbl),
                csv_escape(&pool_name),
                csv_escape(&ag_id),
                csv_escape(&model),
                reqs,
                succ,
                fo,
                fail,
                inp,
                cr,
                cw,
                outp,
                reas,
                total,
                hit_pct,
                avg_ttft,
                p95_ttft,
                tps,
            ));
        }
        Ok(csv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        CredentialEnvelope, CredentialPayload, RoutingAttemptOutcome, TargetAgentId,
        WireProtocolKind,
    };
    use uuid::Uuid;

    fn temp_db(name: &str) -> (QwitchDatabase, [u8; 32], std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("qwitch-usage-db-{name}-{}", Uuid::new_v4()));
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open temp db");
        (db, [42u8; 32], dir)
    }

    #[test]
    fn histogram_p95_estimates_accurately_across_buckets() {
        let mut hist = [0u64; 10];
        // 90 requests in [200, 500], 10 requests in [1000, 2000] -> P95 = 1500ms
        hist[1] = 90;
        hist[3] = 10;
        let p95 = estimate_p95_ms(&hist);
        assert!((1400..=1600).contains(&p95), "p95={p95}");
    }

    #[test]
    fn finalize_routing_trace_updates_logs_and_daily_and_retains_deleted_account_history() {
        let (db, key, dir) = temp_db("finalize");
        let acc = db
            .upsert_account(
                &key,
                Some("TempAcc"),
                &CredentialEnvelope {
                    tool_id: "trae_cn".into(),
                    uid: "u-temp".into(),
                    display_name: Some("TempAcc".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "t".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra: HashMap::new(),
                    },
                },
            )
            .unwrap();

        let trace = RoutingTraceItem {
            id: "tr-1".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::ClaudeDesktop.into(),
            pool_id: "pool-1".into(),
            pool_name: "Coding Pool".into(),
            incoming_protocol: WireProtocolKind::AnthropicMessages,
            upstream_protocol: WireProtocolKind::AnthropicMessages,
            requested_model: "claude-sonnet".into(),
            final_account_label: "TempAcc".into(),
            final_account_id: acc.id.clone(),
            final_tool_id: "trae_cn".into(),
            final_model: "claude-sonnet".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 400,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: UsageSource::Unmeasured,
            cache_reported: true,
            cache_unknown: false,
            simulated: false,
            attempts: vec![RoutingAttempt {
                account_label: "TempAcc".into(),
                tool_id: "trae_cn".into(),
                model: "claude-sonnet".into(),
                tier: None,
                outcome: RoutingAttemptOutcome::Ok,
                latency_ms: Some(400),
                detail: "ok".into(),
            }],
        };

        db.append_routing_trace(&trace).unwrap();
        db.finalize_routing_trace(
            &trace,
            RoutingTraceStatus::Success,
            None,
            200,
            100,
            800,
            0,
            20,
            12400,
            400,
            2000,
            UsageSource::Measured,
        )
        .unwrap();

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov.kpi.total_requests, 1);
        assert_eq!(ov.kpi.total_tokens, 1100);
        assert_eq!(ov.kpi.cache_hit_rate_pct, 80); // 800 / (200 + 800) = 80%
        assert_eq!(ov.kpi.cache_eligible_count, 1);
        assert_eq!(ov.by_account[0].cache_eligible_count, 1);
        assert_eq!(ov.kpi.avg_output_tps, 50); // 100 * 1000 / (2400 - 400) = 50
        assert!(!ov.by_account[0].deleted);

        // 删号后聚合历史依然保留且标注 deleted = true
        db.delete_account(&acc.id).unwrap();
        let ov2 = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov2.kpi.total_tokens, 1100);
        assert_eq!(ov2.by_account.len(), 1);
        assert!(ov2.by_account[0].deleted);
        assert_eq!(ov2.by_account[0].label, "TempAcc");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finalize_routing_trace_attributes_usage_to_trace_created_day() {
        let (db, _key, dir) = temp_db("finalize_midnight");
        let trace = RoutingTraceItem {
            id: "tr-midnight".into(),
            timestamp: "23:59:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "P1".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "deepseek-v4".into(),
            final_account_label: "Trae".into(),
            final_account_id: "a1".into(),
            final_tool_id: "trae_cn".into(),
            final_model: "deepseek-v4".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 100,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: UsageSource::Unmeasured,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts: vec![],
        };
        db.append_routing_trace(&trace).unwrap();
        // 2026-01-01T15:59:00Z = 北京时间 2026-01-01 23:59；收尾发生在次日也应归到开始日。
        db.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE gateway_request_logs SET created_at = ?1 WHERE trace_id = ?2",
                rusqlite::params!["2026-01-01T15:59:00Z", "tr-midnight"],
            )
            .unwrap();
        db.finalize_routing_trace(
            &trace,
            RoutingTraceStatus::Success,
            None,
            10,
            5,
            0,
            0,
            0,
            1000,
            100,
            900,
            UsageSource::Measured,
        )
        .unwrap();

        let date: String = db
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT date FROM gateway_usage_daily WHERE tool_id = 'trae_cn'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(date, "2026-01-01");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_cache_fields_are_not_counted_as_cache_eligible() {
        let (db, _key, dir) = temp_db("cache_eligible_unknown");
        let trace = RoutingTraceItem {
            id: "tr-trae-no-cache".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "P1".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "deepseek-v4".into(),
            final_account_label: "Trae".into(),
            final_account_id: "a1".into(),
            final_tool_id: "trae_cn".into(),
            final_model: "deepseek-v4".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 100,
            total_tokens: 1005,
            input_tokens: 1000,
            output_tokens: 5,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 500,
            usage_source: UsageSource::Measured,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts: vec![],
        };
        db.append_and_finalize_routing_trace(&trace).unwrap();

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov.kpi.measured_count, 1);
        assert_eq!(ov.kpi.cache_eligible_count, 0);
        assert_eq!(ov.by_tool[0].cache_eligible_count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn providers_that_never_count_cache_are_excluded_from_hit_rate_denominator() {
        let (db, _key, dir) = temp_db("cache_unknown_excluded");
        let make_trace = |id: &str, tool: &str, input: u64, cr: u64, cw: u64| RoutingTraceItem {
            id: id.into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "P1".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "m".into(),
            final_account_label: "A".into(),
            final_account_id: "a1".into(),
            final_tool_id: tool.into(),
            final_model: "m".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 100,
            total_tokens: input + cr + cw + 5,
            input_tokens: input,
            output_tokens: 5,
            cache_read_tokens: cr,
            cache_write_tokens: cw,
            reasoning_tokens: 0,
            duration_ms: 500,
            usage_source: UsageSource::Measured,
            cache_reported: true,
            cache_unknown: false,
            simulated: false,
            attempts: vec![],
        };

        // Trae 的缓存字段恒为 0：应归入 unknown，不进分母。
        db.append_and_finalize_routing_trace(&make_trace("tr-trae", "trae_cn", 1000, 0, 0))
            .unwrap();
        // 真实统计缓存的厂商：80% 命中。
        db.append_and_finalize_routing_trace(&make_trace("tr-anth", "claude_sub", 200, 800, 0))
            .unwrap();

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov.kpi.measured_count, 2);
        assert_eq!(ov.kpi.cache_eligible_count, 1);
        assert_eq!(ov.kpi.cache_unknown_count, 1);
        assert_eq!(ov.kpi.cache_unknown_tokens, 1000);
        // 命中率 = 800 / (200 + 800) = 80%，不被 Trae 的 1000 稀释成 40%
        assert_eq!(ov.kpi.cache_hit_rate_pct, 80);
        let trae_row = ov.by_tool.iter().find(|r| r.key == "trae_cn").unwrap();
        assert_eq!(trae_row.cache_eligible_count, 0);
        assert_eq!(trae_row.cache_unknown_count, 1);
        assert_eq!(trae_row.cache_hit_rate_pct, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_cache_unknown_marks_any_provider_request_as_uncounted() {
        let (db, _key, dir) = temp_db("cache_unknown_explicit");
        let trace = RoutingTraceItem {
            id: "tr-explicit".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "P1".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "m".into(),
            final_account_label: "A".into(),
            final_account_id: "a1".into(),
            final_tool_id: "api_custom".into(),
            final_model: "m".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 100,
            total_tokens: 1005,
            input_tokens: 1000,
            output_tokens: 5,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 500,
            usage_source: UsageSource::Measured,
            cache_reported: true,
            cache_unknown: true,
            simulated: false,
            attempts: vec![],
        };
        db.append_and_finalize_routing_trace(&trace).unwrap();

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov.kpi.cache_eligible_count, 0);
        assert_eq!(ov.kpi.cache_unknown_count, 1);
        assert_eq!(ov.kpi.cache_unknown_tokens, 1000);
        // 全部请求都未统计缓存时，命中率没有可计算的分母。
        assert_eq!(ov.kpi.cache_hit_rate_pct, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn today_hourly_trend_excludes_simulated_traces() {
        let (db, _key, dir) = temp_db("hourly-sim");
        let mut trace = RoutingTraceItem {
            id: "tr-sim-today".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "P1".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "m".into(),
            final_account_label: "A".into(),
            final_account_id: "a1".into(),
            final_tool_id: "trae_cn".into(),
            final_model: "m".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 100,
            total_tokens: 100,
            input_tokens: 100,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 100,
            usage_source: UsageSource::Estimated,
            cache_reported: false,
            cache_unknown: false,
            simulated: true,
            attempts: vec![],
        };
        db.append_routing_trace(&trace).unwrap();
        let ov = db
            .query_gateway_usage_overview(1, None, None, None)
            .unwrap();
        let total_requests: u64 = ov.trend.iter().map(|b| b.request_count).sum();
        let total_estimated: u64 = ov.trend.iter().map(|b| b.estimated_tokens).sum();
        assert_eq!(total_requests, 0, "模拟轨迹不得进入今日趋势");
        assert_eq!(total_estimated, 0, "模拟轨迹的估算 token 不得进入今日趋势");

        // 真实轨迹仍正常计入
        trace.id = "tr-real-today".into();
        trace.simulated = false;
        trace.usage_source = UsageSource::Measured;
        db.append_routing_trace(&trace).unwrap();
        let ov2 = db
            .query_gateway_usage_overview(1, None, None, None)
            .unwrap();
        let total_requests2: u64 = ov2.trend.iter().map(|b| b.request_count).sum();
        assert_eq!(total_requests2, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn csv_export_escapes_formula_injection() {
        let (db, _key, dir) = temp_db("csv");
        let trace = RoutingTraceItem {
            id: "tr-csv".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "=CMD()".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "gpt-5".into(),
            final_account_label: "+evil".into(),
            final_account_id: "a1".into(),
            final_tool_id: "api_test".into(),
            final_model: "gpt-5".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 300,
            total_tokens: 150,
            input_tokens: 100,
            output_tokens: 50,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 1300,
            usage_source: UsageSource::Measured,
            cache_reported: true,
            cache_unknown: false,
            simulated: false,
            attempts: vec![],
        };
        db.append_and_finalize_routing_trace(&trace).unwrap();
        let csv = db.export_gateway_usage_csv(7, None, None, None).unwrap();
        assert!(csv.contains("'=CMD()"));
        assert!(csv.contains("'+evil"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn estimated_usage_accumulates_separately_without_polluting_measured_metrics() {
        let (db, _key, dir) = temp_db("estimated");
        let trace = RoutingTraceItem {
            id: "tr-est".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "Pool1".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "gpt-5".into(),
            final_account_label: "Acc1".into(),
            final_account_id: "a1".into(),
            final_tool_id: "trae_cn".into(),
            final_model: "gpt-5".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 200,
            total_tokens: 450,
            input_tokens: 300,
            output_tokens: 150,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 1000,
            usage_source: UsageSource::Estimated,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts: vec![],
        };
        db.append_and_finalize_routing_trace(&trace).unwrap();
        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov.kpi.total_requests, 1);
        assert_eq!(ov.kpi.measured_count, 0);
        assert_eq!(ov.kpi.input_tokens, 0);
        assert_eq!(ov.kpi.total_tokens, 0);
        assert_eq!(ov.kpi.cache_hit_rate_pct, 0);
        assert_eq!(ov.kpi.estimated_tokens, 450);
        assert_eq!(ov.by_account[0].estimated_tokens, 450);
        assert_eq!(ov.trend.last().unwrap().estimated_tokens, 450);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_empty_account_id_merges_with_live_account_by_tool_and_label() {
        let (db, key, dir) = temp_db("merge_legacy");
        let acc = db
            .upsert_account(
                &key,
                Some("TempAcc"),
                &CredentialEnvelope {
                    tool_id: "trae_cn".into(),
                    uid: "u-merge".into(),
                    display_name: Some("TempAcc".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "tok".into(),
                        refresh_token: None,
                        expires_at: None,
                        extra: HashMap::new(),
                    },
                },
            )
            .unwrap();

        // 老版本日志：final_account_id 为空串，只有 tool_id + label + total_tokens
        let legacy_trace = RoutingTraceItem {
            id: "tr-legacy".into(),
            timestamp: "09:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "p1".into(),
            pool_name: "Pool1".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "gpt-5".into(),
            final_account_label: "TempAcc".into(),
            final_account_id: String::new(),
            final_tool_id: "trae_cn".into(),
            final_model: "gpt-5".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 200,
            total_tokens: 300,
            input_tokens: 300,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: UsageSource::Estimated,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts: vec![],
        };
        db.append_and_finalize_routing_trace(&legacy_trace).unwrap();

        // 新版本日志：带真实 account_id
        let new_trace = RoutingTraceItem {
            id: "tr-new".into(),
            final_account_id: acc.id.clone(),
            total_tokens: 150,
            input_tokens: 100,
            output_tokens: 50,
            duration_ms: 1200,
            usage_source: UsageSource::Measured,
            cache_reported: true,
            ..legacy_trace
        };
        db.append_and_finalize_routing_trace(&new_trace).unwrap();

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov.by_account.len(), 1);
        assert_eq!(ov.by_account[0].key, acc.id);
        assert_eq!(ov.by_account[0].request_count, 2);
        assert_eq!(ov.by_account[0].total_tokens, 150);
        assert_eq!(ov.by_account[0].estimated_tokens, 300);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finalize_routing_trace_updates_ttft_and_filters_short_tps_samples() {
        let dir = std::env::temp_dir().join(format!("qwitch-usage-tps-{}", uuid::Uuid::new_v4()));
        let db = QwitchDatabase::open(&dir).unwrap();
        let key = [5u8; 32];
        let env = crate::domain::CredentialEnvelope {
            tool_id: "workbuddy".into(),
            uid: "wb-tps".into(),
            display_name: Some("WB".into()),
            display_email: None,
            payload: crate::domain::CredentialPayload::Token {
                access_token: "tok".into(),
                refresh_token: None,
                expires_at: None,
                extra: std::collections::HashMap::new(),
            },
        };
        let acc = db.upsert_account(&key, Some("WB-TPS"), &env).unwrap();

        let make_trace = |id: &str| RoutingTraceItem {
            id: id.into(),
            timestamp: "11:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "pool-tps".into(),
            pool_name: "默认".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "workbuddy/glm-5".into(),
            final_account_label: "WB-TPS".into(),
            final_account_id: acc.id.clone(),
            final_tool_id: "workbuddy".into(),
            final_model: "glm-5".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 200,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: UsageSource::Unmeasured,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts: vec![],
        };

        // 1. 极短输出（output_tokens < 5）：不应污染 avg_output_tps，但 TTFT 应更新为真实首字耗时
        let t_short = make_trace("tr-short");
        db.append_routing_trace(&t_short).unwrap();
        db.finalize_routing_trace(
            &t_short,
            RoutingTraceStatus::Success,
            None,
            100,
            3,
            0,
            0,
            0,
            1500,
            1400,
            100,
            UsageSource::Measured,
        )
        .unwrap();

        // 2. 极短吐字耗时（gen_duration_ms < 50）：不应拉高为极端值
        let t_fast = make_trace("tr-fast");
        db.append_routing_trace(&t_fast).unwrap();
        db.finalize_routing_trace(
            &t_fast,
            RoutingTraceStatus::Success,
            None,
            100,
            20,
            0,
            0,
            0,
            510,
            500,
            10,
            UsageSource::Measured,
        )
        .unwrap();

        // 3. 正常样本：120 tokens / 1000ms = 120 tok/s
        let t_norm = make_trace("tr-norm");
        db.append_routing_trace(&t_norm).unwrap();
        db.finalize_routing_trace(
            &t_norm,
            RoutingTraceStatus::Success,
            None,
            200,
            120,
            0,
            0,
            0,
            2600,
            1500,
            1000,
            UsageSource::Measured,
        )
        .unwrap();

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov.kpi.avg_output_tps, 120);
        // (1400 + 500 + 1500) / 3 = 1133
        assert_eq!(ov.kpi.avg_ttft_ms, 1133);

        // 验证 gateway_request_logs 中 ttft_ms 已更新为真实首字耗时
        let logs = db.list_routing_traces(10).unwrap();
        let short_log = logs.iter().find(|r| r.id == "tr-short").unwrap();
        assert_eq!(short_log.ttft_ms, 1400);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn seed_daily(db: &QwitchDatabase, date: &str, tool: &str, model: &str, label: &str) {
        let conn = db.conn.lock().unwrap();
        record_usage_daily_conn(
            &conn,
            date,
            tool,
            "acc-1",
            "pool-1",
            "claude-desktop",
            model,
            label,
            "Coding Pool",
            RoutingTraceStatus::Success,
            120,
            1000,
            10,
            5,
            0,
            0,
            0,
            UsageSource::Measured,
            true,
            false,
        )
        .unwrap();
    }

    fn make_api_provider(db: &QwitchDatabase, key: &[u8; 32], id: &str) {
        db.upsert_api_provider(
            key,
            crate::domain::SaveApiProviderInput {
                id: Some(id.to_string()),
                name: "Acme".into(),
                preset_id: None,
                base_url: "https://api.example.com".into(),
                wire_protocol: WireProtocolKind::OpenaiChat,
                auth_scheme: Default::default(),
                auth_header_name: None,
                extra_headers: HashMap::new(),
                models_path: None,
                manual_models: Vec::new(),
                allow_lan_http: false,
                accent_color: None,
                icon: None,
                enabled: Some(true),
                initial_api_key: None,
                initial_key_label: None,
            },
        )
        .unwrap();
    }

    #[test]
    fn api_model_options_marks_deleted_provider_models_as_history() {
        let (db, key, dir) = temp_db("api-model-options");
        let today = beijing_today();
        make_api_provider(&db, &key, "api_acme");
        seed_daily(&db, &today, "api_acme", "acme-pro", "Acme");
        seed_daily(&db, &today, "trae_cn", "trae-model", "Trae");

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(
            ov.api_model_options.len(),
            1,
            "订阅模型的调用不应进入单价弹窗"
        );
        assert!(ov.api_model_options[0].live);
        assert!(ov.api_model_options[0].in_window);
        assert_eq!(ov.api_model_options[0].last_seen, today);

        // 删厂商：配置层清掉，观测层仍保留历史，但不再冒充"当前模型"
        db.delete_api_provider("api_acme").unwrap();
        let ov2 = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert_eq!(ov2.api_model_options.len(), 1);
        assert!(
            !ov2.api_model_options[0].live,
            "厂商已删除，模型必须标记为历史"
        );
        assert_eq!(ov2.by_tool.len(), 2);
        let acme = ov2
            .by_tool
            .iter()
            .find(|r| r.tool_id == "api_acme")
            .unwrap();
        assert!(acme.deleted);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_by_scope_and_tool_keeps_older_rows() {
        let (db, _key, dir) = temp_db("purge-scope");
        let today = Utc::now().with_timezone(&cst_offset()).date_naive();
        let today_s = today.format("%Y-%m-%d").to_string();
        let old_s = (today - Duration::days(20)).format("%Y-%m-%d").to_string();
        seed_daily(&db, &today_s, "api_acme", "acme-pro", "Acme");
        seed_daily(&db, &old_s, "api_acme", "acme-pro", "Acme");

        let result = db
            .purge_gateway_usage(&UsagePurgeRequest {
                scope: "last7".into(),
                from_date: None,
                to_date: None,
                tool_id: Some("api_acme".into()),
                agent_id: None,
                pool_id: None,
                model: None,
                include_traces: true,
                include_pricing: false,
            })
            .unwrap();
        assert_eq!(result.deleted_daily_rows, 1);

        // 范围外的 20 天前那行必须原样保留
        let ov = db
            .query_gateway_usage_overview(30, None, None, None)
            .unwrap();
        assert_eq!(ov.kpi.total_requests, 1);
        assert_eq!(ov.trend.last().unwrap().request_count, 0);

        // 幂等：再清一次应当 0 行而不是报错
        let again = db
            .purge_gateway_usage(&UsagePurgeRequest {
                scope: "last7".into(),
                from_date: None,
                to_date: None,
                tool_id: Some("api_acme".into()),
                agent_id: None,
                pool_id: None,
                model: None,
                include_traces: true,
                include_pricing: false,
            })
            .unwrap();
        assert_eq!(again.deleted_daily_rows, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_all_with_pricing_drops_entries_without_remaining_calls() {
        let (db, _key, dir) = temp_db("purge-pricing");
        let today = beijing_today();
        seed_daily(&db, &today, "api_acme", "acme-pro", "Acme");

        let mut pricing = HashMap::new();
        pricing.insert(
            "acme-pro".to_string(),
            ApiModelPriceEntry {
                input_per_1m: 1.0,
                output_per_1m: 2.0,
                cache_read_per_1m: None,
                currency: "USD".into(),
            },
        );
        pricing.insert(
            "orphan-model".to_string(),
            ApiModelPriceEntry {
                input_per_1m: 3.0,
                output_per_1m: 4.0,
                cache_read_per_1m: None,
                currency: "CNY".into(),
            },
        );
        db.save_api_model_pricing(&pricing).unwrap();

        // 孤儿单价（账本里从无调用）也要出现在弹窗清单里，否则永远删不掉
        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        assert!(ov
            .api_model_options
            .iter()
            .any(|o| o.model == "orphan-model"));

        let result = db
            .purge_gateway_usage(&UsagePurgeRequest {
                scope: "all".into(),
                from_date: None,
                to_date: None,
                tool_id: None,
                agent_id: None,
                pool_id: None,
                model: None,
                include_traces: false,
                include_pricing: true,
            })
            .unwrap();
        assert_eq!(result.deleted_daily_rows, 1);
        assert_eq!(result.deleted_pricing_entries, 2);
        assert!(db.get_api_model_pricing().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn estimated_costs_never_mix_currencies() {
        let (db, _key, dir) = temp_db("currency-bucket");
        let today = beijing_today();
        seed_daily(&db, &today, "api_acme", "usd-model", "Acme");
        seed_daily(&db, &today, "api_acme", "cny-model", "Acme");

        let mut pricing = HashMap::new();
        pricing.insert(
            "usd-model".to_string(),
            ApiModelPriceEntry {
                input_per_1m: 10.0,
                output_per_1m: 0.0,
                cache_read_per_1m: Some(0.0),
                currency: "USD".into(),
            },
        );
        pricing.insert(
            "cny-model".to_string(),
            ApiModelPriceEntry {
                input_per_1m: 20.0,
                output_per_1m: 0.0,
                cache_read_per_1m: Some(0.0),
                currency: "CNY".into(),
            },
        );
        db.save_api_model_pricing(&pricing).unwrap();

        let ov = db
            .query_gateway_usage_overview(7, None, None, None)
            .unwrap();
        let account = &ov.by_account[0];
        // 每次调用 input=10 tokens：USD 10/1M*10 = 0.0001，CNY 20/1M*10 = 0.0002
        assert!((account.estimated_costs["USD"] - 0.0001).abs() < 1e-9);
        assert!((account.estimated_costs["CNY"] - 0.0002).abs() < 1e-9);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn latest_agent_speeds_picks_newest_valid_real_trace_per_agent() {
        let (db, _key, dir) = temp_db("latest-agent-speeds");
        let make = |id: &str,
                    agent: &str,
                    status: RoutingTraceStatus,
                    simulated: bool,
                    out_tok: u64,
                    dur_ms: u64,
                    ttft_ms: u64| RoutingTraceItem {
            id: id.into(),
            timestamp: "12:00:00".into(),
            agent_id: crate::domain::AgentId::new(agent).unwrap(),
            pool_id: "pool-s".into(),
            pool_name: "Default".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "gpt-5".into(),
            final_account_label: "Acc".into(),
            final_account_id: "acc-1".into(),
            final_tool_id: "workbuddy".into(),
            final_model: "gpt-5".into(),
            status,
            cache_affinity_hit: false,
            ttft_ms,
            total_tokens: out_tok,
            input_tokens: 0,
            output_tokens: out_tok,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: dur_ms,
            usage_source: UsageSource::Measured,
            cache_reported: false,
            cache_unknown: false,
            simulated,
            attempts: vec![],
        };

        // Older valid trace for opencode: 100 tok over (2500 - 500)ms = 50 tok/s
        db.append_routing_trace(&make(
            "s-old",
            "opencode",
            RoutingTraceStatus::Success,
            false,
            100,
            2500,
            500,
        ))
        .unwrap();
        // Newer valid trace for opencode: 160 tok over (2800 - 800)ms = 80 tok/s
        db.append_routing_trace(&make(
            "s-new",
            "opencode",
            RoutingTraceStatus::FailoverSuccess,
            false,
            160,
            2800,
            800,
        ))
        .unwrap();
        // Ignored traces: simulated, failed, short output (<8)
        db.append_routing_trace(&make(
            "s-sim",
            "opencode",
            RoutingTraceStatus::Success,
            true,
            500,
            1000,
            100,
        ))
        .unwrap();
        db.append_routing_trace(&make(
            "s-fail",
            "opencode",
            RoutingTraceStatus::Failed,
            false,
            500,
            1000,
            100,
        ))
        .unwrap();
        db.append_routing_trace(&make(
            "s-short",
            "opencode",
            RoutingTraceStatus::Success,
            false,
            4,
            1000,
            100,
        ))
        .unwrap();
        // Valid trace for claude_code with zero TTFT: 100 tok / 2000ms = 50 tok/s
        db.append_routing_trace(&make(
            "s-cc",
            "claude_code",
            RoutingTraceStatus::Success,
            false,
            100,
            2000,
            0,
        ))
        .unwrap();

        let cutoff = (chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
        let speeds = db.latest_agent_speeds(&cutoff).unwrap();
        let (oc_tps, oc_ttft, oc_ts) = speeds["opencode"];
        assert_eq!(oc_tps, 80);
        assert_eq!(oc_ttft, Some(800));
        assert!(oc_ts > 0);
        let (cc_tps, cc_ttft, _) = speeds["claude_code"];
        assert_eq!(cc_tps, 50);
        assert_eq!(cc_ttft, None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
