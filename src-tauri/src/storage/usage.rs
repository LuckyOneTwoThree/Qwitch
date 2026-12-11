//! P0-B：网关用量与性能面板存储层（`gateway_usage_daily` 永久日聚合 + 明细回填 + 多维查询 + CSV 导出）。

use chrono::{DateTime, Duration, Utc};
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageKpiSummary {
    pub total_requests: u64,
    pub success_count: u64,
    pub failover_count: u64,
    pub failed_count: u64,
    pub measured_count: u64,
    pub measured_coverage_pct: u8,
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
    pub request_count: u64,
    pub failover_count: u64,
    pub failed_count: u64,
    pub measured_count: u64,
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
    pub estimated_cost: Option<f64>,
    pub cost_currency: Option<String>,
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
    pub api_models: Vec<String>,
}

/// 首次启动时把已有 `gateway_request_logs` 历史行一次性回填进 `gateway_usage_daily`。
pub(crate) fn backfill_usage_daily_from_logs(conn: &Connection) -> Result<(), StorageError> {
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

    let daily_count: i64 =
        conn.query_row("SELECT COUNT(*) FROM gateway_usage_daily", [], |r| r.get(0))?;
    if daily_count == 0 {
        let mut stmt = conn.prepare(
            "SELECT created_at, final_tool_id, final_account_id, final_account_label,
                    pool_id, pool_name, agent_id, final_model, status, ttft_ms,
                    total_tokens, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, duration_ms, usage_source
             FROM gateway_request_logs",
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
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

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
                conn,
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
            )?;
        }
    }

    let now = Utc::now().to_rfc3339();
    conn.execute(
        "INSERT INTO app_settings (key, value_json, updated_at)
         VALUES (?1, '\"done\"', ?2)
         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
        params![USAGE_DAILY_BACKFILLED_KEY, now],
    )?;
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
) -> Result<(), StorageError> {
    let now = Utc::now().to_rfc3339();
    let is_success = status != RoutingTraceStatus::Failed;
    let is_failover = status == RoutingTraceStatus::FailoverSuccess;
    let is_failed = status == RoutingTraceStatus::Failed;
    let is_measured = usage_source == UsageSource::Measured;
    let total_input = input_tokens + cache_read_tokens + cache_write_tokens;
    let cache_eligible = is_measured && total_input > 0;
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
            measured_count, cache_eligible_count,
            input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
            ttft_sum_ms, ttft_count, ttft_hist_json,
            gen_output_tokens, gen_duration_ms, estimated_tokens, updated_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
            1, ?9, ?10, ?11, ?12, ?13,
            ?14, ?15, ?16, ?17, ?18,
            ?19, ?20, ?21, ?22, ?23, ?24, ?25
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
    estimated_cost: f64,
    cost_currency: Option<String>,
}

impl AggBucket {
    fn to_row(&self, key: String, deleted: bool, is_api_asset: bool) -> UsageBreakdownRow {
        let total_tokens = self.input_tokens
            + self.cache_read_tokens
            + self.cache_write_tokens
            + self.output_tokens;
        let total_input = self.input_tokens + self.cache_read_tokens + self.cache_write_tokens;
        let cache_hit_rate_pct = if total_input > 0 {
            ((self.cache_read_tokens as f64 / total_input as f64) * 100.0).round() as u8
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
            estimated_cost: self
                .cost_currency
                .as_ref()
                .map(|_| (self.estimated_cost * 10000.0).round() / 10000.0),
            cost_currency: self.cost_currency.clone(),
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
        let mut conn = self.conn.lock().map_err(|_| StorageError::LockPoisoned)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(atts) = attempts {
            let att_json = crate::storage::pools::attempts_json_for_storage(atts)?;
            tx.execute(
                "UPDATE gateway_request_logs
                 SET status = ?1, attempts_json = ?2,
                     total_tokens = ?3, input_tokens = ?4, output_tokens = ?5,
                     cache_read_tokens = ?6, cache_write_tokens = ?7, reasoning_tokens = ?8,
                     duration_ms = ?9, ttft_ms = ?10, usage_source = ?11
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
                    trace.id
                ],
            )?;
        } else {
            tx.execute(
                "UPDATE gateway_request_logs
                 SET status = ?1,
                     total_tokens = ?2, input_tokens = ?3, output_tokens = ?4,
                     cache_read_tokens = ?5, cache_write_tokens = ?6, reasoning_tokens = ?7,
                     duration_ms = ?8, ttft_ms = ?9, usage_source = ?10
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
                    trace.id
                ],
            )?;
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
            final_status,
            actual_ttft_ms,
            gen_duration_ms,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            reasoning_tokens,
            usage_source,
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 缓冲成功/失败/直通路径：单事务写入 `gateway_request_logs` 并累加 `gateway_usage_daily`。
    pub fn append_and_finalize_routing_trace(
        &self,
        trace: &RoutingTraceItem,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock().map_err(|_| StorageError::LockPoisoned)?;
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
        )?;
        tx.commit()?;
        Ok(())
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

        let conn = self.conn.lock().map_err(|_| StorageError::LockPoisoned)?;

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

        // 收集 api_* 资产已出现过的模型列表（供单价编辑弹窗）
        let mut api_models_set: HashSet<String> = HashSet::new();
        {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT model FROM gateway_usage_daily WHERE tool_id LIKE 'api_%' AND model != ''",
            )?;
            for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                api_models_set.insert(row?);
            }
        }
        let mut api_models: Vec<String> = api_models_set.into_iter().collect();
        api_models.sort();

        let mut stmt = conn.prepare(
            "SELECT date, tool_id, account_id, pool_id, agent_id, model,
                    account_label, pool_name,
                    request_count, success_count, failover_count, failed_count,
                    measured_count, input_tokens, output_tokens, cache_read_tokens,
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
                    r.get::<_, String>(20)?,
                    r.get::<_, i64>(21)?.max(0) as u64,
                    r.get::<_, i64>(22)?.max(0) as u64,
                    r.get::<_, i64>(23)?.max(0) as u64,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut total_requests = 0u64;
        let mut success_count = 0u64;
        let mut failover_count = 0u64;
        let mut failed_count = 0u64;
        let mut measured_count = 0u64;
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
                        b.estimated_cost += c;
                        if b.cost_currency.is_none() {
                            b.cost_currency = Some(cur.clone());
                        }
                    }
                };

            accum(&mut acc_map, acc_key, acc_label, tid.clone());
            accum(&mut pool_map, pid.clone(), pool_label, String::new());
            accum(&mut agent_map, agid.clone(), agid.clone(), String::new());
            accum(&mut model_map, model.clone(), model.clone(), tid.clone());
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
            let mut h_stmt = conn.prepare(
                "SELECT created_at, status, input_tokens, cache_read_tokens,
                        cache_write_tokens, output_tokens, usage_source, total_tokens
                 FROM gateway_request_logs
                 WHERE (?1 IS NULL OR agent_id = ?1)
                   AND (?2 IS NULL OR pool_id = ?2)
                   AND (?3 IS NULL OR final_tool_id = ?3)",
            )?;
            let bj = cst_offset();
            for row in h_stmt.query_map(params![agent_id, pool_id, tool_id], |r| {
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
            })? {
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

        let total_tokens = total_in + total_cr + total_cw + total_out;
        let total_input = total_in + total_cr + total_cw;
        let cache_hit_rate_pct = if total_input > 0 {
            ((total_cr as f64 / total_input as f64) * 100.0).round() as u8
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
            api_models,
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

        let conn = self.conn.lock().map_err(|_| StorageError::LockPoisoned)?;
        let mut stmt = conn.prepare(
            "SELECT date, tool_id, account_label, pool_name, agent_id, model,
                    request_count, success_count, failover_count, failed_count,
                    input_tokens, cache_read_tokens, cache_write_tokens, output_tokens,
                    reasoning_tokens, ttft_sum_ms, ttft_count, ttft_hist_json,
                    gen_output_tokens, gen_duration_ms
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
            ) = row?;
            let total = inp + cr + cw + outp;
            let total_in = inp + cr + cw;
            let hit_pct = if total_in > 0 {
                ((cr as f64 / total_in as f64) * 100.0).round() as u64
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
            agent_id: TargetAgentId::ClaudeDesktop,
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
            attempts: vec![RoutingAttempt {
                account_label: "TempAcc".into(),
                tool_id: "trae_cn".into(),
                model: "claude-sonnet".into(),
                tier: None,
                outcome: RoutingAttemptOutcome::Ok,
                latency_ms: 400,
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
    fn csv_export_escapes_formula_injection() {
        let (db, _key, dir) = temp_db("csv");
        let trace = RoutingTraceItem {
            id: "tr-csv".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode,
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
            agent_id: TargetAgentId::Opencode,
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
            agent_id: TargetAgentId::Opencode,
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
            agent_id: TargetAgentId::Opencode,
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
}
