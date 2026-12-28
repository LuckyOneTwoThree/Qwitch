use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::{Datelike, Utc};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

use super::cst_offset;
use crate::domain::{
    default_channel_for_tool, default_model_options_for_tool, format_scoped_model_id,
    normalize_canonical_model_id, split_scoped_model_id, sync_pool_model_policies, AccountPool,
    AccountStatus, AffinityMode, AgentBindingOptions, AgentBindingStatus, AgentId,
    CodeArtsAuthMode, CreatePoolInput, CreatePoolMemberInput, CredentialPayload, MemberTier,
    PoolMember, PoolModelPolicy, PoolStrategy, RoutingAttempt, RoutingTraceItem,
    RoutingTraceStatus, TargetAgentId, UpdatePoolPatch, UpstreamAccountCandidate,
    UpstreamModelOption, WireProtocolKind,
};
use crate::storage::model_discovery::load_magpie_provider_models;
use crate::storage::{crypto, QwitchDatabase, StorageError};

/// 内置默认方案的固定 ID（不可删除，供新接入 Agent 零配置直接选用）。
pub const DEFAULT_PLAN_ID: &str = "pool-default";
/// 内置默认方案的初始名称（允许用户重命名，ID 保持不变）。
pub const DEFAULT_PLAN_NAME: &str = "ERR_POOL_DEFAULT_PLAN_NAME";

/// 实时模型目录缓存的有效期（小时）。
///
/// 超过该时长的缓存视为过期并丢弃：上游模型目录会随版本发布而增删，
/// 长期沿用旧缓存会让用户始终看到一份「不完整且已过期」的模型列表。
const MODEL_CACHE_TTL_HOURS: i64 = 12;

/// 判断缓存条目是否仍在有效期内。
fn is_model_cache_fresh(updated_at: &str) -> bool {
    let Ok(ts) = chrono::DateTime::parse_from_rfc3339(updated_at) else {
        // 时间戳不可解析的历史条目按过期处理，避免脏数据长期生效
        return false;
    };
    let age = Utc::now().signed_duration_since(ts.with_timezone(&Utc));
    age.num_hours() < MODEL_CACHE_TTL_HOURS
}

#[derive(Debug, Clone)]
pub struct StoredAgentBinding {
    pub agent_id: AgentId,
    pub mounted_pool_ids: Vec<String>,
    pub default_model_key: Option<String>,
    pub options: AgentBindingOptions,
    pub status: AgentBindingStatus,
    pub last_hit_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RestoredStashFile {
    pub file_path: String,
    pub original_existed: bool,
    pub original_content: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IsolatedOauthMarker {
    mode: String,
    authorized_at: String,
}

fn slugify_pool_name(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.len() >= 3 {
        trimmed
    } else {
        format!("pool-{}", &Uuid::new_v4().simple().to_string()[..6])
    }
}

fn parse_strategy(raw: &str) -> PoolStrategy {
    match raw {
        "drain" | "order" => PoolStrategy::Order,
        "round_robin" => PoolStrategy::RoundRobin,
        _ => PoolStrategy::QuotaFirst,
    }
}

fn strategy_to_str(s: PoolStrategy) -> &'static str {
    match s {
        PoolStrategy::QuotaFirst => "quota_first",
        PoolStrategy::Drain => "drain",
        PoolStrategy::Order => "order",
        PoolStrategy::RoundRobin => "round_robin",
    }
}

fn parse_affinity(raw: &str) -> AffinityMode {
    match raw {
        "session" => AffinityMode::Session,
        "turn" => AffinityMode::Turn,
        "off" => AffinityMode::Off,
        _ => AffinityMode::AutoCache,
    }
}

fn affinity_to_str(a: AffinityMode) -> &'static str {
    match a {
        AffinityMode::AutoCache => "auto_cache",
        AffinityMode::Session => "session",
        AffinityMode::Turn => "turn",
        AffinityMode::Off => "off",
    }
}

fn parse_tier(raw: &str) -> MemberTier {
    match raw {
        "t2_backup" => MemberTier::T2Backup,
        "t3_fallback" => MemberTier::T3Fallback,
        _ => MemberTier::T1Primary,
    }
}

fn parse_binding_status(raw: &str) -> AgentBindingStatus {
    match raw {
        "bound" => AgentBindingStatus::Bound,
        "drifted" => AgentBindingStatus::Drifted,
        "needs_restart" => AgentBindingStatus::NeedsRestart,
        "paused_empty_plan" => AgentBindingStatus::PausedEmptyPlan,
        _ => AgentBindingStatus::Unbound,
    }
}

pub fn binding_status_to_str(s: AgentBindingStatus) -> &'static str {
    match s {
        AgentBindingStatus::Bound => "bound",
        AgentBindingStatus::Drifted => "drifted",
        AgentBindingStatus::NeedsRestart => "needs_restart",
        AgentBindingStatus::PausedEmptyPlan => "paused_empty_plan",
        AgentBindingStatus::Unbound => "unbound",
    }
}

fn parse_protocol(raw: &str) -> WireProtocolKind {
    match raw {
        "anthropic_messages" => WireProtocolKind::AnthropicMessages,
        "openai_responses" => WireProtocolKind::OpenaiResponses,
        _ => WireProtocolKind::OpenaiChat,
    }
}

fn protocol_to_str(p: WireProtocolKind) -> &'static str {
    match p {
        WireProtocolKind::OpenaiChat => "openai_chat",
        WireProtocolKind::AnthropicMessages => "anthropic_messages",
        WireProtocolKind::OpenaiResponses => "openai_responses",
    }
}

fn account_status_to_str(status: &AccountStatus) -> &'static str {
    match status {
        AccountStatus::Active => "active",
        AccountStatus::Expired => "expired",
        AccountStatus::RiskPaused => "risk_paused",
        AccountStatus::Disabled => "disabled",
    }
}

fn format_quota_stats(
    summary: &crate::domain::AccountSummary,
) -> (
    u8,
    String,
    Option<&'static str>,
    Option<std::collections::BTreeMap<String, String>>,
) {
    if crate::domain::is_api_provider_tool_id(&summary.tool_id)
        || summary.tool_id == "custom_api_key"
    {
        return (
            100,
            "ERR_POOL_QUOTA_API_KEY".to_string(),
            Some("pool.quota.apiKey"),
            None,
        );
    }
    if let Some(q) = &summary.latest_quota {
        if let Some(b) = q.buckets.first() {
            // 余额型桶（LobsterAI 跨池积分）没有可信总量：只报剩余，
            // 不拿「剩余 / 总量」冒充水位（否则号池里会出现「361/361 积分 · 100%」）
            if !b.has_total || b.total <= 0.0 {
                let text = format!("ERR_POOL_QUOTA_REMAINING|{:.0} {}", b.remaining, b.unit);
                let params = std::collections::BTreeMap::from([
                    ("remaining".to_string(), format!("{:.0}", b.remaining)),
                    ("unit".to_string(), b.unit.clone()),
                ]);
                return (100, text, Some("pool.quota.remaining"), Some(params));
            }
            let pct = ((b.remaining / b.total) * 100.0).round().clamp(0.0, 100.0) as u8;
            let text = format!("{:.0} / {:.0} {}", b.remaining, b.total, b.unit);
            let params = std::collections::BTreeMap::from([
                ("remaining".to_string(), format!("{:.0}", b.remaining)),
                ("total".to_string(), format!("{:.0}", b.total)),
                ("unit".to_string(), b.unit.clone()),
            ]);
            return (pct, text, Some("pool.quota.used"), Some(params));
        }
    }
    (
        0,
        "ERR_POOL_QUOTA_NOT_REFRESHED".to_string(),
        Some("pool.quota.notRefreshed"),
        None,
    )
}

/// 同一工具内可比的剩余额度排序值（同时用于网关 `QuotaFirst` 调度与前端「按剩余额度排序」）。
///
/// - 百分比窗口制（`unit == "%"`，如 Codex 5h/7d 窗口）且有总量 → 剩余百分比（0~100）；
/// - 其余所有积分/次数/余额制订阅（无论是否有总量，如 Trae/Qoder/WorkBuddy/CodeArts/MiniMax/Copilot/LobsterAI）→ 绝对剩余额度（`bucket.remaining.max(0.0)`）。
///
/// 排序仅发生在「同一工具」的候选之间，单位天然一致；按绝对剩余值可避免
/// `50/50 积分 (100%)` 排在 `200/1000 积分 (20%)` 前面的倒挂问题。
fn quota_sort_value(summary: &crate::domain::AccountSummary) -> f64 {
    let Some(bucket) = summary
        .latest_quota
        .as_ref()
        .and_then(|q| q.buckets.first())
    else {
        return 0.0;
    };
    if bucket.unit.trim() == "%" && bucket.has_total && bucket.total > 0.0 {
        ((bucket.remaining / bucket.total) * 100.0).clamp(0.0, 100.0)
    } else {
        bucket.remaining.max(0.0)
    }
}

pub(super) fn stash_aad(agent_id: &str, file_path: &str) -> Vec<u8> {
    format!("stash:{agent_id}:{file_path}").into_bytes()
}

/// 落库前对每条 attempt 的 `detail` 再做一次脱敏。
///
/// `detail` 会把上游错误体截断后拼进来，而上游错误体常回显请求里的
/// `Authorization` / `api_key` / `sk-` 密钥。这些明文一旦写进
/// `gateway_request_logs.attempts_json` 就会长期驻留，并原样显示在观测页。
/// 网关侧已在拼装 `detail` 时脱敏，这里是存储层的兜底（新增 attempt 构造点时不会再漏）。
pub(crate) fn attempts_json_for_storage(
    attempts: &[RoutingAttempt],
) -> Result<String, StorageError> {
    let redacted: Vec<RoutingAttempt> = attempts
        .iter()
        .map(|a| {
            let mut cloned = a.clone();
            cloned.detail = crate::gateway::redact_secrets(&a.detail);
            cloned
        })
        .collect();
    Ok(serde_json::to_string(&redacted)?)
}

impl QwitchDatabase {
    pub fn detect_codearts_auth_mode(&self, account_id: &str) -> CodeArtsAuthMode {
        let conn = self.conn();
        let mode: Option<String> = conn
            .query_row(
                "SELECT codearts_mode FROM accounts WHERE id = ?1",
                params![account_id],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        match mode.as_deref() {
            Some("isolated_oauth") => CodeArtsAuthMode::IsolatedOauth,
            _ => CodeArtsAuthMode::ClientReadonly,
        }
    }

    /// 一次性读取全部码道账号的鉴权模式缓存，避免逐账号查库/解密。
    fn codearts_auth_modes(&self) -> Result<HashMap<String, CodeArtsAuthMode>, StorageError> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT id, codearts_mode FROM accounts WHERE tool_id = 'codearts'")?;
        let rows = stmt.query_map([], |row| {
            let id: String = row.get(0)?;
            let mode: Option<String> = row.get(1)?;
            Ok((id, mode))
        })?;
        let mut modes = HashMap::new();
        for row in rows {
            let (id, mode) = row?;
            let parsed = match mode.as_deref() {
                Some("isolated_oauth") => CodeArtsAuthMode::IsolatedOauth,
                _ => CodeArtsAuthMode::ClientReadonly,
            };
            modes.insert(id, parsed);
        }
        Ok(modes)
    }

    pub fn authorize_codearts_isolated(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
    ) -> Result<(), StorageError> {
        let (summary, mut env) = self.get_account_credential(master_key, account_id)?;
        if summary.tool_id != "codearts" {
            return Err(StorageError::Validation(
                "ERR_CODEARTS_OAUTH_ISOLATION_REQUIRED".into(),
            ));
        }
        match &mut env.payload {
            CredentialPayload::Token { extra, .. } => {
                extra.insert("codearts_mode".into(), "isolated_oauth".into());
            }
            CredentialPayload::LocalSnapshot { files } => {
                let marker = IsolatedOauthMarker {
                    mode: "isolated_oauth".into(),
                    authorized_at: Utc::now().to_rfc3339(),
                };
                let bytes = serde_json::to_vec(&marker)?;
                files.insert("isolated_oauth.json".into(), BASE64.encode(bytes));
            }
            CredentialPayload::Cookies { .. } => {
                return Err(StorageError::Validation(
                    "ERR_COOKIE_CREDENTIAL_NO_OAUTH_ISOLATION".into(),
                ));
            }
        }

        let aad = crypto::credential_aad(&summary.tool_id, account_id);
        let blob = crypto::encrypt_credential(master_key, &aad, &env)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        conn.execute(
            "UPDATE accounts SET encrypted_credential = ?1, is_active_on_client = 0, updated_at = ?2, codearts_mode = 'isolated_oauth' WHERE id = ?3",
            params![blob, now, account_id],
        )?;
        Ok(())
    }

    /// 写入账号的**实时探测**模型缓存。
    ///
    /// 只允许写入 `source == "live"` 的结果：回退到静态目录的兜底列表一旦入库，
    /// 就会把「探测失败」固化成「探测成功」，导致模型目录被永久锁死在旧版本。
    pub fn save_cached_account_models(
        &self,
        account_id: &str,
        tool_id: &str,
        models: &[UpstreamModelOption],
    ) -> Result<(), StorageError> {
        if models.is_empty() {
            return Ok(());
        }
        if !models
            .iter()
            .all(|m| matches!(m.source.as_str(), "live" | "client"))
        {
            return Err(StorageError::Validation(
                "ERR_MODEL_CATALOG_SOURCE_REJECTED".into(),
            ));
        }
        let now = Utc::now().to_rfc3339();
        let json = serde_json::to_string(models)?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO account_discovered_models (account_id, tool_id, models_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(account_id) DO UPDATE SET
                tool_id = excluded.tool_id,
                models_json = excluded.models_json,
                updated_at = excluded.updated_at",
            params![account_id, tool_id, json, now],
        )?;
        Ok(())
    }

    /// 套用工具级「内置推荐目录」（source = preset）。
    pub fn save_preset_account_models(
        &self,
        account_id: &str,
        tool_id: &str,
    ) -> Result<usize, StorageError> {
        let models = crate::domain::recommended_model_options_for_tool(tool_id);
        if models.is_empty() {
            return Err(StorageError::Validation(format!(
                "ERR_POOL_NO_PRESET_CATALOG|{tool_id}"
            )));
        }
        let now = Utc::now().to_rfc3339();
        let json = serde_json::to_string(&models)?;
        let conn = self.conn();
        conn.execute(
            "INSERT INTO account_discovered_models (account_id, tool_id, models_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(account_id) DO UPDATE SET
                tool_id = excluded.tool_id,
                models_json = excluded.models_json,
                updated_at = excluded.updated_at",
            params![account_id, tool_id, json, now],
        )?;
        Ok(models.len())
    }

    /// 清空某账号的模型缓存（实时或人工），回到工具级兜底目录。
    pub fn clear_account_models(&self, account_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM account_discovered_models WHERE account_id = ?1",
            params![account_id],
        )?;
        Ok(())
    }

    /// 启动/启网关预热：把库里持久化过的所有可用模型清单（含超 12h UI 缓存 TTL 的记录）
    /// 注册到进程内 `LIVE_WIRE_IDS` / `LIVE_MODEL_LIMITS` / `LIVE_UPSTREAM_MODEL_NAMES`，
    /// 避免开机自启或托盘直启网关时 Trae `@max` 等路由元信息在打开 UI 前缺失。
    pub fn hydrate_live_model_registries(&self) -> Result<(), StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT a.tool_id, m.models_json
             FROM account_discovered_models m
             JOIN accounts a ON a.id = m.account_id",
        )?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        for (tool_id, raw_json) in rows {
            let Ok(list) = serde_json::from_str::<Vec<UpstreamModelOption>>(&raw_json) else {
                continue;
            };
            if list.is_empty() {
                continue;
            }
            if list
                .iter()
                .all(|m| matches!(m.source.as_str(), "live" | "client" | "manual" | "preset"))
            {
                crate::domain::register_live_wire_ids(&tool_id, &list);
            }
        }
        Ok(())
    }

    /// 读取账号的模型缓存（实时 + 人工）。
    ///
    /// - `source == "live"`：受 `MODEL_CACHE_TTL_HOURS` 约束，过期即丢弃，
    ///   避免一次失败探测把旧目录永久锁死；
    /// - `source == "manual"`：人工维护，不设 TTL，由用户显式覆盖或清空。
    pub fn load_cached_models_map(
        &self,
    ) -> Result<HashMap<String, Vec<UpstreamModelOption>>, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT m.account_id, a.tool_id, m.models_json, m.updated_at
             FROM account_discovered_models m
             JOIN accounts a ON a.id = m.account_id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut map = HashMap::new();
        for (aid, tool_id, raw_json, updated_at) in rows {
            let Ok(list) = serde_json::from_str::<Vec<UpstreamModelOption>>(&raw_json) else {
                continue;
            };
            if list.is_empty() {
                continue;
            }
            // 人工维护 / 内置预设：由用户显式确定，不随时间失效
            if list
                .iter()
                .all(|m| matches!(m.source.as_str(), "manual" | "preset"))
            {
                crate::domain::register_live_wire_ids(&tool_id, &list);
                map.insert(aid, list);
                continue;
            }
            if !is_model_cache_fresh(&updated_at) {
                continue;
            }
            if list
                .iter()
                .all(|m| matches!(m.source.as_str(), "live" | "client"))
            {
                crate::domain::register_live_wire_ids(&tool_id, &list);
                map.insert(aid, list);
            }
        }
        Ok(map)
    }

    pub fn list_upstream_candidates(
        &self,
        _master_key: &[u8; 32],
    ) -> Result<Vec<UpstreamAccountCandidate>, StorageError> {
        let accounts = self.list_accounts(None)?;
        let cached_map = self.load_cached_models_map().unwrap_or_default();
        let api_providers_map: HashMap<String, crate::domain::ApiProviderRecord> = self
            .list_api_providers()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect();
        let mut tool_cache: HashMap<String, Vec<UpstreamModelOption>> = HashMap::new();
        let codearts_modes = self.codearts_auth_modes().unwrap_or_default();
        let mut out = Vec::with_capacity(accounts.len());
        for acc in accounts {
            let (quota_percent, quota_text, quota_text_key, quota_text_params) =
                format_quota_stats(&acc);
            let quota_sort = quota_sort_value(&acc);
            let code_arts_mode = if acc.tool_id == "codearts" {
                Some(
                    *codearts_modes
                        .get(&acc.id)
                        .unwrap_or(&CodeArtsAuthMode::ClientReadonly),
                )
            } else {
                None
            };
            let default_tier = if acc.tool_id == "custom_api_key" {
                MemberTier::T3Fallback
            } else if code_arts_mode.is_some() {
                MemberTier::T2Backup
            } else {
                MemberTier::T1Primary
            };
            let model_options = if crate::domain::is_api_provider_tool_id(&acc.tool_id) {
                let mut merged: Vec<UpstreamModelOption> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                if let Some(provider) = api_providers_map.get(&acc.tool_id) {
                    for entry in &provider.manual_models {
                        let wire_id = entry
                            .vendor_wire_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(entry.id.trim());
                        let mut opt = crate::domain::normalize_upstream_model(
                            &acc.tool_id,
                            wire_id,
                            entry.display_name.as_deref(),
                            None,
                            false,
                            "manual",
                        );
                        crate::domain::apply_live_context_limits(
                            &mut opt,
                            entry.context_window.map(u64::from),
                            entry.max_output_tokens.map(u64::from),
                            Vec::new(),
                            "manual",
                        );
                        if seen.insert(opt.id.clone()) {
                            merged.push(opt);
                        }
                    }
                    crate::domain::register_live_wire_ids(&acc.tool_id, &merged);
                }
                if let Some(cached) = cached_map.get(&acc.id) {
                    for opt in cached.iter().cloned().map(crate::domain::enrich_model_meta) {
                        if seen.insert(opt.id.clone()) {
                            merged.push(opt);
                        }
                    }
                }
                merged
            } else if let Some(cached) = cached_map.get(&acc.id) {
                // 老缓存里没有 contextWindow/maxOutputTokens：读时补一次，
                // 不必等 12h TTL 过期或手动刷新才能看到规格
                cached
                    .iter()
                    .cloned()
                    .map(crate::domain::enrich_model_meta)
                    .collect()
            } else if let Some(shared) = tool_cache.get(&acc.tool_id) {
                shared.clone()
            } else {
                let resolved = load_magpie_provider_models(&acc.tool_id)
                    .unwrap_or_else(|| default_model_options_for_tool(&acc.tool_id));
                tool_cache.insert(acc.tool_id.clone(), resolved.clone());
                resolved
            };
            let default_models: Vec<String> = model_options.iter().map(|m| m.id.clone()).collect();
            out.push(UpstreamAccountCandidate {
                account_id: acc.id.clone(),
                tool_id: acc.tool_id.clone(),
                label: acc.label,
                uid_masked: acc.uid_masked,
                channel: default_channel_for_tool(&acc.tool_id),
                default_models,
                model_options,
                default_tier,
                quota_percent,
                quota_text,
                quota_text_key: quota_text_key.map(str::to_string),
                quota_text_params,
                quota_sort_value: quota_sort,
                is_active_on_client: Some(acc.is_active_on_client),
                account_status: account_status_to_str(&acc.status).to_string(),
                code_arts_mode,
            });
        }
        Ok(out)
    }

    pub fn list_pools(
        &self,
        master_key: &[u8; 32],
        cooldowns: &HashMap<String, i64>,
    ) -> Result<Vec<AccountPool>, StorageError> {
        let candidates = self.list_upstream_candidates(master_key)?;
        self.list_pools_with_candidates(&candidates, cooldowns)
    }

    /// 复用已构建的候选账号装配号池。
    ///
    /// `build_workspace_state` 需要同时返回 pools 与 candidates，直接调用
    /// `list_pools` 会把候选账号（含逐账号凭据解密）整体构建两遍；此处支持
    /// 外部传入一次性构建结果，避免重复开销。
    pub fn list_pools_with_candidates(
        &self,
        candidates: &[UpstreamAccountCandidate],
        cooldowns: &HashMap<String, i64>,
    ) -> Result<Vec<AccountPool>, StorageError> {
        let candidate_map: HashMap<String, UpstreamAccountCandidate> = candidates
            .iter()
            .cloned()
            .map(|c| (c.account_id.clone(), c))
            .collect();

        let conn = self.conn();
        let mut pool_stmt = conn.prepare(
            "SELECT id, slug, name, description, scene_tag, strategy, affinity_mode,
                    skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                    fallback_api_key_enabled, enabled, today_requests, today_failovers,
                    cache_hit_rate, created_at
             FROM account_pools
             ORDER BY CASE WHEN id = 'pool-default' THEN 0 ELSE 1 END, created_at ASC",
        )?;

        struct RawPool {
            id: String,
            slug: String,
            name: String,
            description: String,
            scene_tag: String,
            strategy: PoolStrategy,
            affinity_mode: AffinityMode,
            skip_active_client_account: bool,
            cooldown_seconds: u64,
            auto_refresh_on_401: bool,
            fallback_api_key_enabled: bool,
            enabled: bool,
            today_requests: u64,
            today_failovers: u64,
            cache_hit_rate: u8,
            created_at: String,
        }

        let raw_pools = pool_stmt
            .query_map([], |r| {
                Ok(RawPool {
                    id: r.get(0)?,
                    slug: r.get(1)?,
                    name: r.get(2)?,
                    description: r.get(3)?,
                    scene_tag: r.get(4)?,
                    strategy: parse_strategy(&r.get::<_, String>(5)?),
                    affinity_mode: parse_affinity(&r.get::<_, String>(6)?),
                    skip_active_client_account: r.get::<_, i64>(7)? != 0,
                    cooldown_seconds: r.get::<_, i64>(8)?.max(10) as u64,
                    auto_refresh_on_401: r.get::<_, i64>(9)? != 0,
                    fallback_api_key_enabled: r.get::<_, i64>(10)? != 0,
                    enabled: r.get::<_, i64>(11)? != 0,
                    today_requests: r.get::<_, i64>(12)?.max(0) as u64,
                    today_failovers: r.get::<_, i64>(13)?.max(0) as u64,
                    cache_hit_rate: r.get::<_, i64>(14)?.clamp(0, 100) as u8,
                    created_at: r.get(15)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut policies_stmt = conn.prepare(
            "SELECT pool_id, model_id, enabled, fallback_model_id, claude_alias_id, default_thinking
             FROM pool_model_policies",
        )?;
        let mut policies_by_pool: HashMap<String, Vec<PoolModelPolicy>> = HashMap::new();
        let policy_rows = policies_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                PoolModelPolicy {
                    model_id: r.get(1)?,
                    enabled: r.get::<_, i64>(2)? != 0,
                    fallback_model_id: r.get(3)?,
                    claude_alias_id: r.get(4)?,
                    default_thinking: r.get(5)?,
                },
            ))
        })?;
        for row in policy_rows {
            let (pid, pol) = row?;
            policies_by_pool.entry(pid).or_default().push(pol);
        }

        let mut members_stmt = conn.prepare(
            "SELECT id, pool_id, account_id, supported_models_json, tier, priority, enabled, last_latency_ms
             FROM pool_members
             ORDER BY priority ASC, id ASC",
        )?;
        let mut members_by_pool: HashMap<String, Vec<PoolMember>> = HashMap::new();
        let member_rows = members_stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(1)?,
                r.get::<_, String>(0)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)? != 0,
                r.get::<_, Option<i64>>(7)?,
            ))
        })?;

        for row in member_rows {
            let (pid, mid, account_id, models_json, tier_raw, priority, enabled, last_lat) = row?;
            let Some(cand) = candidate_map.get(&account_id) else {
                continue;
            };
            let raw_models: Vec<String> =
                serde_json::from_str(&models_json).unwrap_or_else(|_| cand.default_models.clone());
            let mut seen_norm = HashSet::new();
            let supported_models: Vec<String> = raw_models
                .into_iter()
                .map(|m| normalize_canonical_model_id(&cand.tool_id, &m))
                .filter(|m| seen_norm.insert(m.clone()))
                .collect();
            let tier = if cand.tool_id == "custom_api_key" {
                MemberTier::T3Fallback
            } else {
                parse_tier(&tier_raw)
            };
            let model_prefix = format!("{}::model::", cand.account_id);
            let model_cool = cooldowns
                .iter()
                .filter(|(k, _)| k.starts_with(&model_prefix))
                .map(|(_, v)| *v)
                .max();
            members_by_pool.entry(pid).or_default().push(PoolMember {
                id: mid,
                account_id: cand.account_id.clone(),
                tool_id: cand.tool_id.clone(),
                label: cand.label.clone(),
                uid_masked: cand.uid_masked.clone(),
                supported_models,
                tier,
                channel: cand.channel,
                enabled,
                priority: priority.max(1) as usize,
                quota_percent: cand.quota_percent,
                quota_text: cand.quota_text.clone(),
                quota_sort_value: cand.quota_sort_value,
                cooldown_until_ms: [cooldowns.get(&cand.account_id).copied(), model_cool]
                    .into_iter()
                    .flatten()
                    .max(),
                is_active_on_client: cand.is_active_on_client,
                account_status: Some(cand.account_status.clone()),
                code_arts_mode: cand.code_arts_mode,
                last_latency_ms: last_lat.map(|v| v.max(0) as u64),
            });
        }

        let mut pools = Vec::with_capacity(raw_pools.len());
        for rp in raw_pools {
            let members = members_by_pool.remove(&rp.id).unwrap_or_default();
            let existing_policies = policies_by_pool.remove(&rp.id).unwrap_or_default();
            let model_policies =
                sync_pool_model_policies(&rp.slug, &members, &existing_policies, None);
            pools.push(AccountPool {
                id: rp.id,
                slug: rp.slug,
                name: rp.name,
                description: rp.description,
                scene_tag: rp.scene_tag,
                enabled: rp.enabled,
                strategy: rp.strategy,
                affinity_mode: rp.affinity_mode,
                skip_active_client_account: rp.skip_active_client_account,
                cooldown_seconds: rp.cooldown_seconds,
                auto_refresh_on_401: rp.auto_refresh_on_401,
                fallback_api_key_enabled: rp.fallback_api_key_enabled,
                model_policies,
                members,
                today_requests: rp.today_requests,
                today_failovers: rp.today_failovers,
                cache_hit_rate: rp.cache_hit_rate,
                created_at: rp.created_at,
            });
        }
        Ok(pools)
    }

    pub fn create_pool(
        &self,
        master_key: &[u8; 32],
        input: &CreatePoolInput,
    ) -> Result<AccountPool, StorageError> {
        let candidates = self.list_upstream_candidates(master_key)?;
        let candidate_map: HashMap<String, UpstreamAccountCandidate> = candidates
            .into_iter()
            .map(|c| (c.account_id.clone(), c))
            .collect();

        let id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 64
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("pool-{}", &Uuid::new_v4().simple().to_string()[..10]));
        let mut slug = slugify_pool_name(&input.name);
        let now = Utc::now().to_rfc3339();

        let mut built_members = Vec::new();
        let mut seen_accounts: HashSet<String> = HashSet::new();
        for item in input.members.iter() {
            let Some(cand) = candidate_map.get(&item.account_id) else {
                continue;
            };
            // 同一账号重复入池：仅保留首次出现，避免唯一约束半写入
            if !seen_accounts.insert(cand.account_id.clone()) {
                continue;
            }
            // 码道现在由网关注入 SDK-HMAC-SHA256 签名直连，本机只读凭据也可入池；
            // 它不会被 Qwitch 主动刷新（避免与 IDE 互踢），STS 过期后需重新导入。
            let tier = if cand.tool_id == "custom_api_key" {
                MemberTier::T3Fallback
            } else {
                item.tier
            };
            let models = if item.supported_models.is_empty() {
                cand.default_models.clone()
            } else {
                let mut seen = HashSet::new();
                item.supported_models
                    .iter()
                    .map(|m| normalize_canonical_model_id(&cand.tool_id, m))
                    .filter(|m| seen.insert(m.clone()))
                    .collect()
            };
            built_members.push(PoolMember {
                id: format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]),
                account_id: cand.account_id.clone(),
                tool_id: cand.tool_id.clone(),
                label: cand.label.clone(),
                uid_masked: cand.uid_masked.clone(),
                supported_models: models,
                tier,
                channel: cand.channel,
                enabled: true,
                priority: built_members.len() + 1,
                quota_percent: cand.quota_percent,
                quota_text: cand.quota_text.clone(),
                quota_sort_value: cand.quota_sort_value,
                cooldown_until_ms: None,
                is_active_on_client: cand.is_active_on_client,
                account_status: Some(cand.account_status.clone()),
                code_arts_mode: cand.code_arts_mode,
                last_latency_ms: None,
            });
        }

        if built_members.is_empty() {
            return Err(StorageError::Validation(
                "ERR_POOL_NEEDS_ACTIVE_MEMBER".into(),
            ));
        }

        let conn = self.conn();
        let slug_exists: bool = conn
            .query_row(
                "SELECT 1 FROM account_pools WHERE slug = ?1",
                params![slug],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if slug_exists {
            slug = format!("{slug}-{}", &Uuid::new_v4().simple().to_string()[..4]);
        }

        let policies = sync_pool_model_policies(
            &slug,
            &built_members,
            &[],
            input.enabled_model_ids.as_deref(),
        );

        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO account_pools (
                id, slug, name, description, scene_tag, strategy, affinity_mode,
                skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                fallback_api_key_enabled, enabled, today_requests, today_failovers,
                cache_hit_rate, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1, 0, 0, 0, ?12, ?12)",
            params![
                id,
                slug,
                input.name.trim(),
                input.description.trim(),
                input.scene_tag.trim(),
                strategy_to_str(input.strategy),
                affinity_to_str(input.affinity_mode),
                input.skip_active_client_account as i64,
                input.cooldown_seconds.clamp(10, 86_400) as i64,
                input.auto_refresh_on_401 as i64,
                input.fallback_api_key_enabled as i64,
                now
            ],
        )?;

        for pol in &policies {
            tx.execute(
                "INSERT INTO pool_model_policies (pool_id, model_id, enabled, fallback_model_id, claude_alias_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    pol.model_id,
                    pol.enabled as i64,
                    pol.fallback_model_id,
                    pol.claude_alias_id
                ],
            )?;
        }

        for m in &built_members {
            let models_json = serde_json::to_string(&m.supported_models)?;
            tx.execute(
                "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled, last_latency_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
                params![
                    m.id,
                    id,
                    m.account_id,
                    models_json,
                    m.tier.as_str(),
                    m.priority as i64,
                    m.last_latency_ms.map(|v| v as i64)
                ],
            )?;
        }

        tx.commit()?;

        Ok(AccountPool {
            id,
            slug,
            name: input.name.trim().to_string(),
            description: input.description.trim().to_string(),
            scene_tag: input.scene_tag.clone(),
            enabled: true,
            strategy: input.strategy,
            affinity_mode: input.affinity_mode,
            skip_active_client_account: input.skip_active_client_account,
            cooldown_seconds: input.cooldown_seconds.clamp(10, 86_400),
            auto_refresh_on_401: input.auto_refresh_on_401,
            fallback_api_key_enabled: input.fallback_api_key_enabled,
            model_policies: policies,
            members: built_members,
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: now,
        })
    }

    #[allow(clippy::type_complexity)]
    pub fn update_pool(&self, pool_id: &str, patch: &UpdatePoolPatch) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        let current: Option<(String, String, String, String, i64, i64, i64, i64, i64)> = conn
            .query_row(
                "SELECT name, description, strategy, affinity_mode, skip_active_client_account,
                        cooldown_seconds, auto_refresh_on_401, fallback_api_key_enabled, enabled
                 FROM account_pools WHERE id = ?1",
                params![pool_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()?;
        let Some((name, desc, strat, aff, skip, cd, auto401, fb_key, enabled)) = current else {
            return Err(StorageError::NotFound(pool_id.to_string()));
        };

        conn.execute(
            "UPDATE account_pools
             SET name = ?1, description = ?2, strategy = ?3, affinity_mode = ?4,
                 skip_active_client_account = ?5, cooldown_seconds = ?6,
                 auto_refresh_on_401 = ?7, fallback_api_key_enabled = ?8,
                 enabled = ?9, updated_at = ?10
             WHERE id = ?11",
            params![
                patch.name.as_deref().unwrap_or(&name),
                patch.description.as_deref().unwrap_or(&desc),
                patch.strategy.map(strategy_to_str).unwrap_or(&strat),
                patch.affinity_mode.map(affinity_to_str).unwrap_or(&aff),
                patch
                    .skip_active_client_account
                    .map(|v| v as i64)
                    .unwrap_or(skip),
                patch
                    .cooldown_seconds
                    .map(|v| v.max(10) as i64)
                    .unwrap_or(cd),
                patch
                    .auto_refresh_on_401
                    .map(|v| v as i64)
                    .unwrap_or(auto401),
                patch
                    .fallback_api_key_enabled
                    .map(|v| v as i64)
                    .unwrap_or(fb_key),
                patch.enabled.map(|v| v as i64).unwrap_or(enabled),
                now,
                pool_id
            ],
        )?;
        Ok(())
    }

    /// 确保内置「默认方案」（`pool-default`）存在；若不存在则自动创建。
    pub fn ensure_default_plan(&self, master_key: &[u8; 32]) -> Result<String, StorageError> {
        {
            let conn = self.conn();
            let exists: bool = conn
                .query_row(
                    "SELECT 1 FROM account_pools WHERE id = ?1",
                    params![DEFAULT_PLAN_ID],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if exists {
                return Ok(DEFAULT_PLAN_ID.to_string());
            }
        }
        let candidates = self.list_upstream_candidates(master_key)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        let slug_in_use: bool = conn
            .query_row(
                "SELECT 1 FROM account_pools WHERE slug = 'default'",
                [],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        let slug = if slug_in_use {
            format!("default-{}", &Uuid::new_v4().simple().to_string()[..4])
        } else {
            "default".to_string()
        };
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO account_pools (
                id, slug, name, description, scene_tag, strategy, affinity_mode,
                skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                fallback_api_key_enabled, enabled, today_requests, today_failovers,
                cache_hit_rate, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, 'order', 'auto_cache', 1, 60, 1, 1, 1, 0, 0, 0, ?6, ?6)",
            params![
                DEFAULT_PLAN_ID,
                slug,
                DEFAULT_PLAN_NAME,
                "ERR_POOL_DEFAULT_PLAN_DESC",
                "ERR_POOL_DEFAULT_PLAN_NAME",
                now
            ],
        )?;
        for (idx, cand) in candidates.iter().enumerate() {
            let mid = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
            let tier = if cand.tool_id == "custom_api_key" {
                MemberTier::T3Fallback
            } else {
                MemberTier::T1Primary
            };
            tx.execute(
                "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled, last_latency_ms)
                 VALUES (?1, ?2, ?3, '[]', ?4, ?5, 1, NULL)",
                params![mid, DEFAULT_PLAN_ID, cand.account_id, tier.as_str(), (idx + 1) as i64],
            )?;
        }
        tx.commit()?;
        Ok(DEFAULT_PLAN_ID.to_string())
    }

    /// 创建一个新的策略方案（支持空白创建或从已有方案克隆）。
    ///
    /// 与旧版 `create_pool` 不同：允许在尚未导入任何账号时先创建空方案，
    /// 后续导入账号时会自动按工具加入已有方案。
    pub fn create_routing_plan(
        &self,
        master_key: &[u8; 32],
        name: &str,
        description: &str,
        source_pool_id: Option<&str>,
    ) -> Result<AccountPool, StorageError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(StorageError::Validation("ERR_PLAN_NAME_REQUIRED".into()));
        }
        let candidates = self.list_upstream_candidates(master_key)?;
        let source_pool = match source_pool_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(src_id) => {
                let pools = self.list_pools_with_candidates(&candidates, &HashMap::new())?;
                let found = pools
                    .into_iter()
                    .find(|p| p.id == src_id)
                    .ok_or_else(|| StorageError::NotFound(src_id.to_string()))?;
                Some(found)
            }
            None => None,
        };

        let id = format!("pool-plan-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let mut slug = slugify_pool_name(trimmed_name);
        let now = Utc::now().to_rfc3339();

        let strategy = source_pool
            .as_ref()
            .map(|p| p.strategy)
            .unwrap_or(PoolStrategy::Order);
        let affinity_mode = source_pool
            .as_ref()
            .map(|p| p.affinity_mode)
            .unwrap_or(AffinityMode::AutoCache);
        let skip_active = source_pool
            .as_ref()
            .map(|p| p.skip_active_client_account)
            .unwrap_or(true);
        let cooldown_seconds = source_pool
            .as_ref()
            .map(|p| p.cooldown_seconds)
            .unwrap_or(60)
            .clamp(10, 86_400);
        let auto_401 = source_pool
            .as_ref()
            .map(|p| p.auto_refresh_on_401)
            .unwrap_or(true);
        let fallback_key = source_pool
            .as_ref()
            .map(|p| p.fallback_api_key_enabled)
            .unwrap_or(true);
        let final_desc = if !description.trim().is_empty() {
            description.trim().to_string()
        } else {
            source_pool
                .as_ref()
                .map(|p| p.description.clone())
                .unwrap_or_default()
        };

        let mut built_members: Vec<PoolMember> = Vec::new();
        let mut seen_accounts: HashSet<String> = HashSet::new();
        if let Some(src) = &source_pool {
            for m in &src.members {
                if !seen_accounts.insert(m.account_id.clone()) {
                    continue;
                }
                let mut cloned = m.clone();
                cloned.id = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
                cloned.priority = built_members.len() + 1;
                // 冷却/是否活跃是运行期状态，不属于「方案配置」：从源方案克隆时不能带过去，
                // 否则新方案一开场就有一个根本不存在的「账号冷却中」。
                cloned.cooldown_until_ms = None;
                built_members.push(cloned);
            }
        }
        for cand in &candidates {
            if !seen_accounts.insert(cand.account_id.clone()) {
                continue;
            }
            built_members.push(PoolMember {
                id: format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]),
                account_id: cand.account_id.clone(),
                tool_id: cand.tool_id.clone(),
                label: cand.label.clone(),
                uid_masked: cand.uid_masked.clone(),
                supported_models: Vec::new(),
                tier: if cand.tool_id == "custom_api_key" {
                    MemberTier::T3Fallback
                } else {
                    MemberTier::T1Primary
                },
                channel: cand.channel,
                enabled: true,
                priority: built_members.len() + 1,
                quota_percent: cand.quota_percent,
                quota_text: cand.quota_text.clone(),
                quota_sort_value: cand.quota_sort_value,
                cooldown_until_ms: None,
                is_active_on_client: cand.is_active_on_client,
                account_status: Some(cand.account_status.clone()),
                code_arts_mode: cand.code_arts_mode,
                last_latency_ms: None,
            });
        }

        let conn = self.conn();
        let slug_exists: bool = conn
            .query_row(
                "SELECT 1 FROM account_pools WHERE slug = ?1",
                params![slug],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if slug_exists {
            slug = format!("{slug}-{}", &Uuid::new_v4().simple().to_string()[..4]);
        }

        let existing_policies = source_pool
            .as_ref()
            .map(|p| {
                p.model_policies
                    .iter()
                    .map(|pol| PoolModelPolicy {
                        model_id: pol.model_id.clone(),
                        enabled: pol.enabled,
                        fallback_model_id: pol.fallback_model_id.clone(),
                        claude_alias_id: Some(crate::domain::build_claude_model_alias(
                            &slug,
                            &pol.model_id,
                        )),
                        default_thinking: pol.default_thinking.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let policies = sync_pool_model_policies(&slug, &built_members, &existing_policies, None);

        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO account_pools (
                id, slug, name, description, scene_tag, strategy, affinity_mode,
                skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                fallback_api_key_enabled, enabled, today_requests, today_failovers,
                cache_hit_rate, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1, 0, 0, 0, ?12, ?12)",
            params![
                id,
                slug,
                trimmed_name,
                final_desc,
                "ERR_POOL_CUSTOM_PLAN_SCENE",
                strategy_to_str(strategy),
                affinity_to_str(affinity_mode),
                skip_active as i64,
                cooldown_seconds as i64,
                auto_401 as i64,
                fallback_key as i64,
                now
            ],
        )?;

        for pol in &policies {
            tx.execute(
                "INSERT INTO pool_model_policies (pool_id, model_id, enabled, fallback_model_id, claude_alias_id, default_thinking)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    pol.model_id,
                    pol.enabled as i64,
                    pol.fallback_model_id,
                    pol.claude_alias_id,
                    pol.default_thinking
                ],
            )?;
        }

        for m in &built_members {
            let models_json = serde_json::to_string(&m.supported_models)?;
            tx.execute(
                "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled, last_latency_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    m.id,
                    id,
                    m.account_id,
                    models_json,
                    m.tier.as_str(),
                    m.priority as i64,
                    m.enabled as i64,
                    m.last_latency_ms.map(|v| v as i64)
                ],
            )?;
        }
        tx.commit()?;

        Ok(AccountPool {
            id,
            slug,
            name: trimmed_name.to_string(),
            description: final_desc,
            scene_tag: "ERR_POOL_CUSTOM_PLAN_SCENE".to_string(),
            enabled: true,
            strategy,
            affinity_mode,
            skip_active_client_account: skip_active,
            cooldown_seconds,
            auto_refresh_on_401: auto_401,
            fallback_api_key_enabled: fallback_key,
            model_policies: policies,
            members: built_members,
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: now,
        })
    }

    /// 幂等迁移：将历史 1:1 Agent 专属池（`pool-agent-*`）无痛升级为多方案制度。
    ///
    /// - 未被任何 Agent 引用的旧专属池直接删除；
    /// - 已绑定的旧专属池按配置指纹去重：相同配置合并为同一方案，最大分组优先晋升为
    ///   内置「默认方案」（`pool-default`），其余差异化分组晋升为以 Agent 命名的独立方案；
    /// - 同步改写 `agent_bindings.mounted_pool_ids_json` 与 `default_model_key` 前缀；
    /// - 最终确保 `pool-default` 一定存在。
    pub fn migrate_dedicated_pools_to_plans(
        &self,
        master_key: &[u8; 32],
    ) -> Result<(), StorageError> {
        let pools = self.list_pools(master_key, &HashMap::new())?;
        let legacy_pools: Vec<AccountPool> = pools
            .iter()
            .filter(|p| p.id.starts_with("pool-agent-"))
            .cloned()
            .collect();

        if legacy_pools.is_empty() {
            self.ensure_default_plan(master_key)?;
            return Ok(());
        }

        let stored_bindings = self.get_stored_agent_bindings()?;
        let mut refs_by_legacy_id: HashMap<String, Vec<StoredAgentBinding>> = HashMap::new();
        for b in &stored_bindings {
            for pid in &b.mounted_pool_ids {
                if pid.starts_with("pool-agent-") {
                    refs_by_legacy_id
                        .entry(pid.clone())
                        .or_default()
                        .push(b.clone());
                }
            }
        }

        let mut unbound_legacy_ids: Vec<String> = Vec::new();
        let mut bound_groups: HashMap<String, Vec<AccountPool>> = HashMap::new();
        for lp in legacy_pools {
            let has_refs = refs_by_legacy_id.get(&lp.id).is_some_and(|v| !v.is_empty());
            if !has_refs {
                unbound_legacy_ids.push(lp.id);
                continue;
            }
            let sig = Self::pool_migration_signature(&lp);
            bound_groups.entry(sig).or_default().push(lp);
        }

        let mut ordered_groups: Vec<Vec<AccountPool>> = bound_groups.into_values().collect();
        for grp in &mut ordered_groups {
            grp.sort_by(|a, b| a.id.cmp(&b.id));
        }
        ordered_groups.sort_by(|a, b| {
            let count_a: usize = a
                .iter()
                .map(|p| refs_by_legacy_id.get(&p.id).map_or(0, Vec::len))
                .sum();
            let count_b: usize = b
                .iter()
                .map(|p| refs_by_legacy_id.get(&p.id).map_or(0, Vec::len))
                .sum();
            count_b.cmp(&count_a).then_with(|| a[0].id.cmp(&b[0].id))
        });

        let mut default_exists = pools.iter().any(|p| p.id == DEFAULT_PLAN_ID);
        let mut id_remap: HashMap<String, String> = HashMap::new();
        let now = Utc::now().to_rfc3339();

        // 整段迁移必须原子：新建方案 / 改写绑定 / 删除旧池要么全成，要么全不成。
        // 此前是三段独立事务 + 逐条 upsert_agent_binding，中途崩溃会留下「新方案已建、
        // 旧池仍在」的半成品，下次启动再跑一遍就会重复造方案。这里合并成单个事务。
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;

        for group in &ordered_groups {
            let rep = &group[0];
            let (target_id, target_slug, target_name, target_scene) = if !default_exists {
                default_exists = true;
                (
                    DEFAULT_PLAN_ID.to_string(),
                    "default".to_string(),
                    DEFAULT_PLAN_NAME.to_string(),
                    "ERR_POOL_DEFAULT_PLAN_NAME".to_string(),
                )
            } else {
                let first_agent_raw = rep.id.trim_start_matches("pool-agent-");
                let agent_display = TargetAgentId::from_id(first_agent_raw)
                    .map(Self::builtin_agent_display_name)
                    .or(match first_agent_raw {
                        "claude_code" => Some("Claude Code CLI"),
                        "minimax_code" => Some("MiniMax Code"),
                        _ => None,
                    })
                    .unwrap_or(first_agent_raw);
                let plan_name = if group.len() > 1 {
                    format!("ERR_POOL_AGENT_PLAN_NAME_MULTI|{agent_display}")
                } else {
                    format!("ERR_POOL_AGENT_PLAN_NAME|{agent_display}")
                };
                let pid = format!("pool-plan-{}", &Uuid::new_v4().simple().to_string()[..10]);
                let pslug = slugify_pool_name(&plan_name);
                (
                    pid,
                    pslug,
                    plan_name,
                    "ERR_POOL_CUSTOM_PLAN_SCENE".to_string(),
                )
            };

            {
                let slug_in_use: bool = tx
                    .query_row(
                        "SELECT 1 FROM account_pools WHERE slug = ?1 AND id != ?2",
                        params![target_slug, target_id],
                        |_| Ok(true),
                    )
                    .optional()?
                    .unwrap_or(false);
                let final_slug = if slug_in_use {
                    format!(
                        "{target_slug}-{}",
                        &Uuid::new_v4().simple().to_string()[..4]
                    )
                } else {
                    target_slug
                };
                tx.execute(
                    "INSERT INTO account_pools (
                        id, slug, name, description, scene_tag, strategy, affinity_mode,
                        skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                        fallback_api_key_enabled, enabled, today_requests, today_failovers,
                        cache_hit_rate, created_at, updated_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)",
                    params![
                        target_id,
                        final_slug,
                        target_name,
                        rep.description,
                        target_scene,
                        strategy_to_str(rep.strategy),
                        affinity_to_str(rep.affinity_mode),
                        rep.skip_active_client_account as i64,
                        rep.cooldown_seconds.clamp(10, 86_400) as i64,
                        rep.auto_refresh_on_401 as i64,
                        rep.fallback_api_key_enabled as i64,
                        rep.enabled as i64,
                        rep.today_requests as i64,
                        rep.today_failovers as i64,
                        rep.cache_hit_rate as i64,
                        now
                    ],
                )?;
                for m in &rep.members {
                    let mid = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
                    tx.execute(
                        "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled, last_latency_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        params![
                            mid,
                            target_id,
                            m.account_id,
                            serde_json::to_string(&m.supported_models)?,
                            m.tier.as_str(),
                            m.priority as i64,
                            m.enabled as i64,
                            m.last_latency_ms.map(|v| v as i64)
                        ],
                    )?;
                }
                for pol in &rep.model_policies {
                    let alias = crate::domain::build_claude_model_alias(&final_slug, &pol.model_id);
                    tx.execute(
                        "INSERT INTO pool_model_policies (pool_id, model_id, enabled, fallback_model_id, claude_alias_id, default_thinking)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            target_id,
                            pol.model_id,
                            pol.enabled as i64,
                            pol.fallback_model_id,
                            alias,
                            pol.default_thinking
                        ],
                    )?;
                }
            }

            for lp in group {
                id_remap.insert(lp.id.clone(), target_id.clone());
            }
        }

        for mut b in stored_bindings {
            let mut changed = false;
            let mut next_pools: Vec<String> = Vec::new();
            for pid in &b.mounted_pool_ids {
                if let Some(new_id) = id_remap.get(pid) {
                    changed = true;
                    if !next_pools.contains(new_id) {
                        next_pools.push(new_id.clone());
                    }
                } else if !next_pools.contains(pid) {
                    next_pools.push(pid.clone());
                }
            }
            if let Some(ref dk) = b.default_model_key {
                if let Some((old_pid, rest)) = dk.split_once("::") {
                    if let Some(new_id) = id_remap.get(old_pid) {
                        b.default_model_key = Some(format!("{new_id}::{rest}"));
                        changed = true;
                    }
                }
            }
            if changed {
                b.mounted_pool_ids = next_pools;
                // 与 upsert_agent_binding 同语义，但必须走当前事务，否则会二次加锁死锁。
                tx.execute(
                    "INSERT INTO agent_bindings (
                        agent_id, mounted_pool_ids_json, default_model_key, binding_token_hash,
                        options_json, status, last_hit_at, last_checked_at, updated_at
                     ) VALUES (?1, ?2, ?3, '', ?4, ?5, ?6, ?7, ?7)
                     ON CONFLICT(agent_id) DO UPDATE SET
                        mounted_pool_ids_json = excluded.mounted_pool_ids_json,
                        default_model_key = excluded.default_model_key,
                        options_json = excluded.options_json,
                        status = excluded.status,
                        last_hit_at = excluded.last_hit_at,
                        last_checked_at = excluded.last_checked_at,
                        updated_at = excluded.updated_at",
                    params![
                        b.agent_id.as_str(),
                        serde_json::to_string(&b.mounted_pool_ids)?,
                        b.default_model_key,
                        serde_json::to_string(&b.options)?,
                        binding_status_to_str(b.status),
                        b.last_hit_at,
                        now
                    ],
                )?;
            }
        }

        for old_id in unbound_legacy_ids.iter().chain(id_remap.keys()) {
            tx.execute(
                "DELETE FROM pool_model_policies WHERE pool_id = ?1",
                params![old_id],
            )?;
            tx.execute(
                "DELETE FROM pool_members WHERE pool_id = ?1",
                params![old_id],
            )?;
            tx.execute("DELETE FROM account_pools WHERE id = ?1", params![old_id])?;
        }
        tx.commit()?;
        drop(conn);

        self.ensure_default_plan(master_key)?;
        Ok(())
    }

    fn pool_migration_signature(pool: &AccountPool) -> String {
        let mut members: Vec<String> = pool
            .members
            .iter()
            .map(|m| {
                let mut models = m.supported_models.clone();
                models.sort();
                format!(
                    "{}:{}:{}:{}:{}",
                    m.account_id,
                    m.priority,
                    m.enabled as u8,
                    m.tier.as_str(),
                    models.join(",")
                )
            })
            .collect();
        members.sort();
        let mut policies: Vec<String> = pool
            .model_policies
            .iter()
            .map(|p| {
                format!(
                    "{}:{}:{}:{}",
                    p.model_id,
                    p.enabled as u8,
                    p.fallback_model_id.as_deref().unwrap_or(""),
                    p.default_thinking.as_deref().unwrap_or("")
                )
            })
            .collect();
        policies.sort();
        format!(
            "{}|{}|{}|{}|{}|{}|M[{}]|P[{}]",
            strategy_to_str(pool.strategy),
            affinity_to_str(pool.affinity_mode),
            pool.skip_active_client_account as u8,
            pool.cooldown_seconds,
            pool.auto_refresh_on_401 as u8,
            pool.fallback_api_key_enabled as u8,
            members.join(";"),
            policies.join(";")
        )
    }

    pub fn delete_pool(&self, pool_id: &str) -> Result<(), StorageError> {
        if pool_id == DEFAULT_PLAN_ID {
            return Err(StorageError::Validation(
                "ERR_PLAN_DEFAULT_UNDELETABLE".into(),
            ));
        }
        let conn = self.conn();
        let total_pools: i64 =
            conn.query_row("SELECT COUNT(*) FROM account_pools", [], |r| r.get(0))?;
        if total_pools <= 1 {
            return Err(StorageError::Validation("ERR_PLAN_LAST_REMAINING".into()));
        }
        let affected = conn.execute("DELETE FROM account_pools WHERE id = ?1", params![pool_id])?;
        if affected == 0 {
            return Err(StorageError::NotFound(pool_id.to_string()));
        }
        Ok(())
    }

    pub fn toggle_pool_enabled(&self, pool_id: &str) -> Result<bool, StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        let current: Option<i64> = conn
            .query_row(
                "SELECT enabled FROM account_pools WHERE id = ?1",
                params![pool_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(curr) = current else {
            return Err(StorageError::NotFound(pool_id.to_string()));
        };
        let next = curr == 0;
        conn.execute(
            "UPDATE account_pools SET enabled = ?1, updated_at = ?2 WHERE id = ?3",
            params![next as i64, now, pool_id],
        )?;
        Ok(next)
    }

    pub fn reorder_pool_member(
        &self,
        pool_id: &str,
        member_id: &str,
        direction: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id FROM pool_members WHERE pool_id = ?1 ORDER BY priority ASC, id ASC",
        )?;
        let mut ids: Vec<String> = stmt
            .query_map(params![pool_id], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);
        let Some(idx) = ids.iter().position(|id| id == member_id) else {
            return Err(StorageError::NotFound(member_id.to_string()));
        };
        let target_idx = if direction == "up" {
            idx.checked_sub(1)
        } else if idx + 1 < ids.len() {
            Some(idx + 1)
        } else {
            None
        };
        if let Some(tidx) = target_idx {
            ids.swap(idx, tidx);
            let tx = conn.unchecked_transaction()?;
            for (i, id) in ids.iter().enumerate() {
                tx.execute(
                    "UPDATE pool_members SET priority = ?1 WHERE id = ?2",
                    params![(i + 1) as i64, id],
                )?;
            }
            tx.commit()?;
        }
        Ok(())
    }

    pub fn toggle_pool_member(&self, pool_id: &str, member_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        let current: Option<i64> = conn
            .query_row(
                "SELECT enabled FROM pool_members WHERE id = ?1 AND pool_id = ?2",
                params![member_id, pool_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(curr) = current else {
            return Err(StorageError::NotFound(member_id.to_string()));
        };
        conn.execute(
            "UPDATE pool_members SET enabled = ?1 WHERE id = ?2",
            params![(curr == 0) as i64, member_id],
        )?;
        Ok(())
    }

    fn resync_pool_policies_locked(
        conn: &rusqlite::Connection,
        pool_id: &str,
    ) -> Result<(), StorageError> {
        let slug: String = conn.query_row(
            "SELECT slug FROM account_pools WHERE id = ?1",
            params![pool_id],
            |r| r.get(0),
        )?;

        let mut stmt = conn.prepare(
            "SELECT supported_models_json FROM pool_members WHERE pool_id = ?1 ORDER BY priority ASC",
        )?;
        let rows = stmt.query_map(params![pool_id], |r| r.get::<_, String>(0))?;
        let mut all_models = Vec::new();
        let mut seen = HashSet::new();
        for row in rows {
            let list: Vec<String> = serde_json::from_str(&row?).unwrap_or_default();
            for mid in list {
                if seen.insert(mid.clone()) {
                    all_models.push(mid);
                }
            }
        }

        // 现有策略行连同 enabled、降级目标、默认思考档一起读出来。
        let mut pstmt = conn.prepare(
            "SELECT model_id, enabled, fallback_model_id, default_thinking FROM pool_model_policies WHERE pool_id = ?1",
        )?;
        let existing: HashMap<String, (bool, bool)> = pstmt
            .query_map(params![pool_id], |r| {
                let mid: String = r.get(0)?;
                let enabled = r.get::<_, i64>(1)? != 0;
                let has_custom = r.get::<_, Option<String>>(2)?.is_some()
                    || r.get::<_, Option<String>>(3)?.is_some();
                Ok((mid, (enabled, has_custom)))
            })?
            .collect::<Result<HashMap<_, _>, _>>()?;

        for old_mid in existing.keys().filter(|mid| !seen.contains(*mid)) {
            // 只清理「自动生成、处于启用态、且未配置降级/思考档」的策略行。
            // **用户显式禁用（enabled=0）或配置了降级目标/默认思考档的行必须保留**：
            // 删掉之后重新勾选该模型时，enabled=0 会静默复活，降级目标与思考档也会丢失。
            if let Some(&(enabled, has_custom)) = existing.get(old_mid) {
                if !enabled || has_custom {
                    continue;
                }
            }
            conn.execute(
                "DELETE FROM pool_model_policies WHERE pool_id = ?1 AND model_id = ?2",
                params![pool_id, old_mid],
            )?;
        }
        for mid in all_models {
            if !existing.contains_key(&mid) {
                let alias = crate::domain::build_claude_model_alias(&slug, &mid);
                conn.execute(
                    "INSERT INTO pool_model_policies (pool_id, model_id, enabled, fallback_model_id, claude_alias_id)
                     VALUES (?1, ?2, 1, NULL, ?3)",
                    params![pool_id, mid, alias],
                )?;
            }
        }
        Ok(())
    }

    pub fn toggle_pool_member_model(
        &self,
        pool_id: &str,
        member_id: &str,
        model_id: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT pm.supported_models_json, a.tool_id
                 FROM pool_members pm
                 JOIN accounts a ON a.id = pm.account_id
                 WHERE pm.id = ?1 AND pm.pool_id = ?2",
                params![member_id, pool_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((raw_json, tool_id)) = row else {
            return Err(StorageError::NotFound(member_id.to_string()));
        };
        let norm_id = normalize_canonical_model_id(&tool_id, model_id);
        let mut seen = HashSet::new();
        let mut models: Vec<String> = serde_json::from_str::<Vec<String>>(&raw_json)
            .unwrap_or_default()
            .into_iter()
            .map(|m| normalize_canonical_model_id(&tool_id, &m))
            .filter(|m| seen.insert(m.clone()))
            .collect();
        if let Some(pos) = models.iter().position(|m| m == &norm_id) {
            if models.len() <= 1 {
                return Err(StorageError::Validation("ERR_MEMBER_NEEDS_MODEL".into()));
            }
            models.remove(pos);
        } else {
            models.push(norm_id);
        }
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE pool_members SET supported_models_json = ?1 WHERE id = ?2",
            params![serde_json::to_string(&models)?, member_id],
        )?;
        Self::resync_pool_policies_locked(&tx, pool_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn update_pool_member_tier(
        &self,
        pool_id: &str,
        member_id: &str,
        tier: MemberTier,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let tool_id: Option<String> = conn
            .query_row(
                "SELECT a.tool_id FROM pool_members pm
                 JOIN accounts a ON a.id = pm.account_id
                 WHERE pm.id = ?1 AND pm.pool_id = ?2",
                params![member_id, pool_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(tid) = tool_id else {
            return Err(StorageError::NotFound(member_id.to_string()));
        };
        if tid == "custom_api_key" && tier != MemberTier::T3Fallback {
            return Err(StorageError::Validation(
                "ERR_API_MEMBER_TIER_LOCKED".into(),
            ));
        }
        conn.execute(
            "UPDATE pool_members SET tier = ?1 WHERE id = ?2",
            params![tier.as_str(), member_id],
        )?;
        Ok(())
    }

    pub fn toggle_pool_model_enabled(
        &self,
        pool_id: &str,
        model_id: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let current: Option<i64> = conn
            .query_row(
                "SELECT enabled FROM pool_model_policies WHERE pool_id = ?1 AND model_id = ?2",
                params![pool_id, model_id],
                |r| r.get(0),
            )
            .optional()?;
        match current {
            Some(curr) => {
                conn.execute(
                    "UPDATE pool_model_policies SET enabled = ?1 WHERE pool_id = ?2 AND model_id = ?3",
                    params![(curr == 0) as i64, pool_id, model_id],
                )?;
            }
            None => {
                // 该模型来自成员 supported_models 但尚无显式 policy 行（list_pools 内存合成、
                // 默认视为开启）。首次切换时补一条 disabled 行落库，避免「可见不可切」。
                conn.execute(
                    "INSERT INTO pool_model_policies (pool_id, model_id, enabled, fallback_model_id, claude_alias_id)
                     VALUES (?1, ?2, 0, NULL, NULL)",
                    params![pool_id, model_id],
                )?;
            }
        }
        Ok(())
    }

    pub fn set_pool_model_thinking(
        &self,
        pool_id: &str,
        model_id: &str,
        default_thinking: Option<&str>,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let affected = conn.execute(
            "UPDATE pool_model_policies SET default_thinking = ?1 WHERE pool_id = ?2 AND model_id = ?3",
            params![default_thinking, pool_id, model_id],
        )?;
        if affected == 0 {
            // 影子 policy 尚未落库：插入一行（enabled=1）并写入默认思考档
            conn.execute(
                "INSERT INTO pool_model_policies (pool_id, model_id, enabled, fallback_model_id, claude_alias_id, default_thinking)
                 VALUES (?1, ?2, 1, NULL, NULL, ?3)",
                params![pool_id, model_id, default_thinking],
            )?;
        }
        Ok(())
    }

    pub fn set_pool_model_fallback(
        &self,
        pool_id: &str,
        model_id: &str,
        fallback_model_id: Option<&str>,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let affected = conn.execute(
            "UPDATE pool_model_policies SET fallback_model_id = ?1 WHERE pool_id = ?2 AND model_id = ?3",
            params![fallback_model_id, pool_id, model_id],
        )?;
        if affected == 0 {
            // 影子 policy 尚未落库：插入一行（enabled=1）并写入 fallback，避免 NotFound
            conn.execute(
                "INSERT INTO pool_model_policies (pool_id, model_id, enabled, fallback_model_id, claude_alias_id)
                 VALUES (?1, ?2, 1, ?3, NULL)",
                params![pool_id, model_id, fallback_model_id],
            )?;
        }
        Ok(())
    }

    pub fn clear_agent_dedicated_pool_models(
        &self,
        agent_id: TargetAgentId,
    ) -> Result<(), StorageError> {
        self.clear_agent_dedicated_pool_models_for(&AgentId::from(agent_id))
    }

    pub fn clear_agent_dedicated_pool_models_for(
        &self,
        agent_id: &AgentId,
    ) -> Result<(), StorageError> {
        let dedicated_id = format!("pool-agent-{}", agent_id.as_str());
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE pool_members SET supported_models_json = '[]' WHERE pool_id = ?1",
            params![dedicated_id],
        )?;
        tx.execute(
            "DELETE FROM pool_model_policies WHERE pool_id = ?1",
            params![dedicated_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn ensure_agent_dedicated_pool(
        &self,
        master_key: &[u8; 32],
        agent_id: TargetAgentId,
    ) -> Result<(String, StoredAgentBinding), StorageError> {
        let agent_name = Self::builtin_agent_display_name(agent_id);
        self.ensure_agent_dedicated_pool_for(master_key, &AgentId::from(agent_id), agent_name)
    }

    /// 仅确保 Agent 专属号池存在，不把未绑定的 Agent 静默标记为已绑定。
    pub fn ensure_agent_dedicated_pool_without_binding(
        &self,
        master_key: &[u8; 32],
        agent_id: TargetAgentId,
    ) -> Result<(String, StoredAgentBinding), StorageError> {
        let agent_name = Self::builtin_agent_display_name(agent_id);
        self.ensure_agent_dedicated_pool_without_binding_for(
            master_key,
            &AgentId::from(agent_id),
            agent_name,
        )
    }

    fn builtin_agent_display_name(agent_id: TargetAgentId) -> &'static str {
        match agent_id {
            TargetAgentId::ClaudeDesktop => "ERR_POOL_AGENT_CLAUDE_DESKTOP",
            TargetAgentId::Opencode => "OpenCode",
            TargetAgentId::Dsh => "DeepSeek Harness",
            TargetAgentId::CodexDesktop => "ERR_POOL_AGENT_CODEX_DESKTOP",
            TargetAgentId::Mimo => "MiMo Code",
            TargetAgentId::Zcode => "ZCode",
            TargetAgentId::Hermes => "Hermes Agent",
        }
    }

    /// 与 [`ensure_agent_dedicated_pool`] 相同，但接受开放 AgentId，
    /// 供外部 Ingress 插件复用专属号池与模型方案能力。
    pub fn ensure_agent_dedicated_pool_for(
        &self,
        master_key: &[u8; 32],
        agent_id: &AgentId,
        agent_name: &str,
    ) -> Result<(String, StoredAgentBinding), StorageError> {
        self.ensure_agent_dedicated_pool_for_inner(master_key, agent_id, agent_name, true)
    }

    /// 与 [`ensure_agent_dedicated_pool_for`] 相同，但当 Agent 尚未绑定时不自动挂载/写入绑定记录。
    pub fn ensure_agent_dedicated_pool_without_binding_for(
        &self,
        master_key: &[u8; 32],
        agent_id: &AgentId,
        agent_name: &str,
    ) -> Result<(String, StoredAgentBinding), StorageError> {
        self.ensure_agent_dedicated_pool_for_inner(master_key, agent_id, agent_name, false)
    }

    fn ensure_agent_dedicated_pool_for_inner(
        &self,
        master_key: &[u8; 32],
        agent_id: &AgentId,
        agent_name: &str,
        bind_if_unbound: bool,
    ) -> Result<(String, StoredAgentBinding), StorageError> {
        let dedicated_id = format!("pool-agent-{}", agent_id.as_str());
        let pools = self.list_pools(master_key, &HashMap::new())?;
        let stored_opt = self
            .get_stored_agent_bindings()?
            .into_iter()
            .find(|b| b.agent_id == *agent_id);

        if pools.iter().any(|p| p.id == dedicated_id) {
            if !bind_if_unbound {
                let binding = stored_opt.unwrap_or(StoredAgentBinding {
                    agent_id: agent_id.clone(),
                    mounted_pool_ids: Vec::new(),
                    default_model_key: None,
                    options: Default::default(),
                    status: AgentBindingStatus::Unbound,
                    last_hit_at: None,
                });
                return Ok((dedicated_id, binding));
            }
            let was_unbound = stored_opt
                .as_ref()
                .is_none_or(|b| b.mounted_pool_ids.is_empty());
            let mut binding = stored_opt.unwrap_or(StoredAgentBinding {
                agent_id: agent_id.clone(),
                mounted_pool_ids: vec![dedicated_id.clone()],
                default_model_key: None,
                options: Default::default(),
                status: AgentBindingStatus::Bound,
                last_hit_at: None,
            });
            if was_unbound {
                self.clear_agent_dedicated_pool_models_for(agent_id)?;
                binding.default_model_key = None;
            }
            if binding.mounted_pool_ids != vec![dedicated_id.clone()] || was_unbound {
                binding.mounted_pool_ids = vec![dedicated_id.clone()];
                self.upsert_agent_binding(&binding)?;
            }
            return Ok((dedicated_id, binding));
        }

        let now = Utc::now().to_rfc3339();
        let candidates = self.list_upstream_candidates(master_key)?;
        let candidate_map: HashMap<String, UpstreamAccountCandidate> = candidates
            .iter()
            .map(|c| (c.account_id.clone(), c.clone()))
            .collect();

        let source_pool = stored_opt
            .as_ref()
            .and_then(|b| b.mounted_pool_ids.first())
            .and_then(|pid| pools.iter().find(|p| &p.id == pid));

        let strategy = source_pool
            .map(|p| p.strategy)
            .unwrap_or(PoolStrategy::Order);
        let affinity_mode = source_pool
            .map(|p| p.affinity_mode)
            .unwrap_or(AffinityMode::AutoCache);
        let skip_active = source_pool
            .map(|p| p.skip_active_client_account)
            .unwrap_or(true);
        let cooldown_seconds = source_pool.map(|p| p.cooldown_seconds).unwrap_or(60);
        let auto_401 = source_pool.map(|p| p.auto_refresh_on_401).unwrap_or(true);
        let fallback_key = source_pool
            .map(|p| p.fallback_api_key_enabled)
            .unwrap_or(true);

        let mut built_members: Vec<PoolMember> = Vec::new();
        let mut seen_acc = HashSet::new();
        if let Some(src) = source_pool {
            let enabled_policies: HashSet<&str> = src
                .model_policies
                .iter()
                .filter(|mp| mp.enabled)
                .map(|mp| mp.model_id.as_str())
                .collect();
            for m in &src.members {
                if !seen_acc.insert(m.account_id.clone()) {
                    continue;
                }
                let scoped_models: Vec<String> = m
                    .supported_models
                    .iter()
                    .filter(|mid| {
                        enabled_policies.is_empty()
                            || enabled_policies.contains(mid.as_str())
                            || enabled_policies
                                .contains(format_scoped_model_id(&m.tool_id, mid).as_str())
                    })
                    .map(|mid| {
                        format_scoped_model_id(
                            &m.tool_id,
                            &normalize_canonical_model_id(&m.tool_id, split_scoped_model_id(mid).1),
                        )
                    })
                    .collect();
                let mut dedup_seen = HashSet::new();
                let scoped_models: Vec<String> = scoped_models
                    .into_iter()
                    .filter(|s| dedup_seen.insert(s.clone()))
                    .collect();
                let mut cloned = m.clone();
                cloned.id = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
                cloned.priority = built_members.len() + 1;
                cloned.supported_models = scoped_models;
                built_members.push(cloned);
            }
        }

        // 补齐其他已授权可用账号，初始开放为空（待用户按工具勾选），确保同工具切主备无需先加池
        for cand in &candidates {
            if !seen_acc.insert(cand.account_id.clone()) {
                continue;
            }
            built_members.push(PoolMember {
                id: format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]),
                account_id: cand.account_id.clone(),
                tool_id: cand.tool_id.clone(),
                label: cand.label.clone(),
                uid_masked: cand.uid_masked.clone(),
                supported_models: Vec::new(),
                tier: if cand.tool_id == "custom_api_key" {
                    MemberTier::T3Fallback
                } else {
                    MemberTier::T1Primary
                },
                channel: cand.channel,
                enabled: true,
                priority: built_members.len() + 1,
                quota_percent: cand.quota_percent,
                quota_text: cand.quota_text.clone(),
                quota_sort_value: cand.quota_sort_value,
                cooldown_until_ms: None,
                is_active_on_client: cand.is_active_on_client,
                account_status: Some(cand.account_status.clone()),
                code_arts_mode: cand.code_arts_mode,
                last_latency_ms: None,
            });
        }

        let slug = agent_id.as_str().to_string();
        let conn = self.conn();
        let slug_in_use: bool = conn
            .query_row(
                "SELECT 1 FROM account_pools WHERE slug = ?1 AND id != ?2",
                params![slug, dedicated_id],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        let final_slug = if slug_in_use {
            format!("{slug}-{}", &Uuid::new_v4().simple().to_string()[..4])
        } else {
            slug
        };

        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO account_pools (
                id, slug, name, description, scene_tag, strategy, affinity_mode,
                skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                fallback_api_key_enabled, enabled, today_requests, today_failovers,
                cache_hit_rate, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 1, 0, 0, 0, ?12, ?12)",
            params![
                dedicated_id,
                final_slug,
                format!("ERR_POOL_AGENT_DEDICATED_NAME|{agent_name}"),
                format!("ERR_POOL_AGENT_DEDICATED_DESC|{agent_name}"),
                "ERR_POOL_AGENT_DEDICATED_SCENE",
                strategy_to_str(strategy),
                affinity_to_str(affinity_mode),
                skip_active as i64,
                cooldown_seconds.clamp(10, 86_400) as i64,
                auto_401 as i64,
                fallback_key as i64,
                now
            ],
        )?;

        for m in &built_members {
            if !candidate_map.contains_key(&m.account_id) {
                continue;
            }
            tx.execute(
                "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled, last_latency_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    m.id,
                    dedicated_id,
                    m.account_id,
                    serde_json::to_string(&m.supported_models)?,
                    m.tier.as_str(),
                    m.priority as i64,
                    m.enabled as i64,
                    m.last_latency_ms.map(|v| v as i64)
                ],
            )?;
        }
        Self::resync_pool_policies_locked(&tx, &dedicated_id)?;
        tx.commit()?;
        drop(conn);

        let mut next_default_key = stored_opt
            .as_ref()
            .and_then(|b| b.default_model_key.clone());
        if let Some(dk) = next_default_key.as_deref() {
            if let Some((_, raw_mid)) = dk.split_once("::") {
                if let Some(src) = source_pool {
                    let (_, bare) = split_scoped_model_id(raw_mid);
                    if let Some(m) = src.members.iter().find(|mb| {
                        mb.supported_models
                            .iter()
                            .any(|s| s == raw_mid || split_scoped_model_id(s).1 == bare)
                    }) {
                        next_default_key = Some(format!(
                            "{dedicated_id}::{}",
                            format_scoped_model_id(&m.tool_id, bare)
                        ));
                    }
                }
            }
        }

        if !bind_if_unbound {
            let binding = stored_opt.unwrap_or(StoredAgentBinding {
                agent_id: agent_id.clone(),
                mounted_pool_ids: Vec::new(),
                default_model_key: None,
                options: Default::default(),
                status: AgentBindingStatus::Unbound,
                last_hit_at: None,
            });
            return Ok((dedicated_id, binding));
        }

        let binding = StoredAgentBinding {
            agent_id: agent_id.clone(),
            mounted_pool_ids: vec![dedicated_id.clone()],
            default_model_key: next_default_key,
            options: stored_opt.map(|b| b.options).unwrap_or_default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        };
        self.upsert_agent_binding(&binding)?;
        Ok((dedicated_id, binding))
    }

    pub fn set_pool_tool_models(
        &self,
        master_key: &[u8; 32],
        pool_id: &str,
        tool_id: &str,
        model_ids: &[String],
    ) -> Result<(), StorageError> {
        self.set_pool_tool_models_with_reenable(master_key, pool_id, tool_id, model_ids, false)
    }

    pub fn set_pool_tool_models_with_reenable(
        &self,
        master_key: &[u8; 32],
        pool_id: &str,
        tool_id: &str,
        model_ids: &[String],
        reenable_listed: bool,
    ) -> Result<(), StorageError> {
        let candidates = self.list_upstream_candidates(master_key)?;
        let mut seen = HashSet::new();
        let scoped_models: Vec<String> = model_ids
            .iter()
            .map(|m| {
                let (_, bare) = split_scoped_model_id(m);
                let canonical = normalize_canonical_model_id(tool_id, bare);
                format_scoped_model_id(tool_id, &canonical)
            })
            .filter(|m| seen.insert(m.clone()))
            .collect();
        let models_json = serde_json::to_string(&scoped_models)?;

        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        let max_prio: i64 = tx.query_row(
            "SELECT COALESCE(MAX(priority), 0) FROM pool_members WHERE pool_id = ?1",
            params![pool_id],
            |r| r.get(0),
        )?;
        let mut next_prio = max_prio + 1;

        for cand in candidates.iter().filter(|c| c.tool_id == tool_id) {
            let existing: Option<String> = tx
                .query_row(
                    "SELECT id FROM pool_members WHERE pool_id = ?1 AND account_id = ?2",
                    params![pool_id, cand.account_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(mid) = existing {
                tx.execute(
                    "UPDATE pool_members SET supported_models_json = ?1 WHERE id = ?2",
                    params![models_json, mid],
                )?;
            } else {
                let mid = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
                let tier = if tool_id == "custom_api_key" {
                    MemberTier::T3Fallback
                } else {
                    MemberTier::T1Primary
                };
                tx.execute(
                    "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                    params![mid, pool_id, cand.account_id, models_json, tier.as_str(), next_prio],
                )?;
                next_prio += 1;
            }
        }

        Self::resync_pool_policies_locked(&tx, pool_id)?;
        if reenable_listed {
            for mid in &scoped_models {
                tx.execute(
                    "UPDATE pool_model_policies SET enabled = 1 WHERE pool_id = ?1 AND model_id = ?2 AND enabled = 0",
                    params![pool_id, mid],
                )?;
            }
        }
        // 注意：批量/同步写入时 `reenable_listed == false`，**不能**把本次勾选的模型强制 enabled=1。
        // 新模型由上面的 resync 以默认 enabled=1 插入；而**已经被用户显式禁用**的模型
        // （enabled=0）必须保持禁用——否则用户在模型策略里关掉的模型，
        // 会被任何一次模型写入（哪怕是「同步方案」）静默复活。
        tx.commit()?;
        Ok(())
    }

    /// 快速清空指定路由方案的配置：
    /// - `scope = "models"`：清空该方案下所有工具已选模型与模型策略，保留账号启用状态、优先级与调度策略；
    /// - `scope = "all"`：在清空全部模型的基础上，同时重置账号调度策略（`order` / 跳过活跃号 / 冷却 60s）并恢复所有成员为启用状态与默认排序。
    ///
    /// 无论哪种范围，均保留方案实体及已绑定 Agent 关系。
    pub fn clear_plan_config(&self, pool_id: &str, scope: &str) -> Result<(), StorageError> {
        if !matches!(scope, "models" | "all") {
            return Err(StorageError::Validation(format!(
                "invalid clear_plan_config scope: {scope}"
            )));
        }

        let conn = self.conn();
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM account_pools WHERE id = ?1)",
                params![pool_id],
                |r| r.get(0),
            )
            .unwrap_or(false);
        if !exists {
            return Err(StorageError::NotFound(pool_id.to_string()));
        }

        let now = Utc::now().to_rfc3339();
        let tx = conn.unchecked_transaction()?;

        tx.execute(
            "UPDATE pool_members SET supported_models_json = '[]' WHERE pool_id = ?1",
            params![pool_id],
        )?;
        tx.execute(
            "DELETE FROM pool_model_policies WHERE pool_id = ?1",
            params![pool_id],
        )?;

        if scope == "all" {
            tx.execute(
                "UPDATE account_pools
                 SET strategy = 'order', skip_active_client_account = 1, cooldown_seconds = 60, updated_at = ?1
                 WHERE id = ?2",
                params![now, pool_id],
            )?;

            let mut stmt = tx.prepare(
                "SELECT id FROM pool_members WHERE pool_id = ?1 ORDER BY account_id ASC, id ASC",
            )?;
            let member_ids: Vec<String> = stmt
                .query_map(params![pool_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(stmt);

            for (idx, member_id) in member_ids.iter().enumerate() {
                tx.execute(
                    "UPDATE pool_members SET enabled = 1, priority = ?1 WHERE id = ?2",
                    params![(idx + 1) as i64, member_id],
                )?;
            }
        } else {
            tx.execute(
                "UPDATE account_pools SET updated_at = ?1 WHERE id = ?2",
                params![now, pool_id],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    /// 清理「已解绑但仍残留旧模型」的 Agent 专属池，以及不可路由工具 `doubaowork` 的残留策略，
    /// 避免重新为该 Agent 勾选 1 个工具的模型时，把休眠池里其他工具的旧模型一并带出。
    pub fn cleanup_unbound_dedicated_pools(&self) -> Result<(), StorageError> {
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;

        let mut stmt = tx.prepare("SELECT id FROM account_pools WHERE id LIKE 'pool-agent-%'")?;
        let pool_ids: Vec<String> = stmt
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        for pool_id in pool_ids {
            let agent_id = pool_id.trim_start_matches("pool-agent-");
            let mounted_raw: Option<String> = tx
                .query_row(
                    "SELECT mounted_pool_ids_json FROM agent_bindings WHERE agent_id = ?1",
                    params![agent_id],
                    |r| r.get(0),
                )
                .optional()?;
            let is_unbound = mounted_raw
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
                .is_none_or(|list| list.is_empty());
            if is_unbound {
                tx.execute(
                    "UPDATE pool_members SET supported_models_json = '[]' WHERE pool_id = ?1",
                    params![pool_id],
                )?;
                tx.execute(
                    "DELETE FROM pool_model_policies WHERE pool_id = ?1",
                    params![pool_id],
                )?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_pool_tool_account_schedule(
        &self,
        master_key: &[u8; 32],
        pool_id: &str,
        tool_id: &str,
        ordered_account_ids: &[String],
        enabled_account_ids: &[String],
        strategy: Option<PoolStrategy>,
        skip_active_client_account: Option<bool>,
        cooldown_seconds: Option<u64>,
    ) -> Result<(), StorageError> {
        let patch = UpdatePoolPatch {
            strategy,
            skip_active_client_account,
            cooldown_seconds,
            ..Default::default()
        };
        if strategy.is_some() || skip_active_client_account.is_some() || cooldown_seconds.is_some()
        {
            self.update_pool(pool_id, &patch)?;
        }

        let candidates = self.list_upstream_candidates(master_key)?;
        let enabled_set: HashSet<&str> = enabled_account_ids.iter().map(String::as_str).collect();
        let conn = self.conn();

        let mut stmt = conn.prepare(
            "SELECT pm.id, pm.account_id, a.tool_id, pm.priority
             FROM pool_members pm
             JOIN accounts a ON a.id = pm.account_id
             WHERE pm.pool_id = ?1
             ORDER BY pm.priority ASC, pm.id ASC",
        )?;
        let all_rows: Vec<(String, String, String, i64)> = stmt
            .query_map(params![pool_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut tool_member_by_acc: HashMap<String, String> = HashMap::new();
        let mut tool_slots: Vec<i64> = Vec::new();
        let mut member_prio_by_id: HashMap<String, i64> = HashMap::with_capacity(all_rows.len());
        for (mid, acc_id, tid, prio) in &all_rows {
            member_prio_by_id.insert(mid.clone(), *prio);
            if tid == tool_id {
                tool_member_by_acc.insert(acc_id.clone(), mid.clone());
                tool_slots.push(*prio);
            }
        }
        let mut next_prio = all_rows.iter().map(|r| r.3).max().unwrap_or(0) + 1;

        let inherited_models_json: String = {
            let existing = conn
                .query_row(
                    "SELECT pm.supported_models_json
                     FROM pool_members pm
                     JOIN accounts a ON a.id = pm.account_id
                     WHERE pm.pool_id = ?1 AND a.tool_id = ?2
                       AND pm.supported_models_json IS NOT NULL
                       AND TRIM(pm.supported_models_json) NOT IN ('', '[]')
                     ORDER BY pm.priority ASC, pm.id ASC
                     LIMIT 1",
                    params![pool_id, tool_id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?;
            existing.unwrap_or_else(|| "[]".to_string())
        };

        let tx = conn.unchecked_transaction()?;
        for cand in candidates.iter().filter(|c| c.tool_id == tool_id) {
            if !tool_member_by_acc.contains_key(&cand.account_id) {
                let mid = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
                let tier = if tool_id == "custom_api_key" {
                    MemberTier::T3Fallback
                } else {
                    MemberTier::T1Primary
                };
                tx.execute(
                    "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                    params![
                        mid,
                        pool_id,
                        cand.account_id,
                        inherited_models_json,
                        tier.as_str(),
                        next_prio
                    ],
                )?;
                tool_member_by_acc.insert(cand.account_id.clone(), mid.clone());
                member_prio_by_id.insert(mid, next_prio);
                tool_slots.push(next_prio);
                next_prio += 1;
            }
        }
        tool_slots.sort_unstable();

        let mut remaining_accs: Vec<(String, i64)> = tool_member_by_acc
            .iter()
            .map(|(aid, mid)| {
                let prio = member_prio_by_id.get(mid).copied().unwrap_or(i64::MAX);
                (aid.clone(), prio)
            })
            .collect();
        remaining_accs.sort_by_key(|(_, prio)| *prio);
        let mut final_acc_order: Vec<String> = Vec::new();
        for aid in ordered_account_ids {
            if tool_member_by_acc.contains_key(aid) && !final_acc_order.contains(aid) {
                final_acc_order.push(aid.clone());
            }
        }
        for (aid, _) in remaining_accs {
            if !final_acc_order.contains(&aid) {
                final_acc_order.push(aid);
            }
        }

        for (idx, aid) in final_acc_order.iter().enumerate() {
            if let Some(mid) = tool_member_by_acc.get(aid) {
                let prio = tool_slots.get(idx).copied().unwrap_or((idx + 1) as i64);
                let is_en = enabled_set.contains(aid.as_str()) as i64;
                if tool_id == "custom_api_key" {
                    tx.execute(
                        "UPDATE pool_members SET priority = ?1, enabled = ?2 WHERE id = ?3",
                        params![prio, is_en, mid],
                    )?;
                } else {
                    // 优先级队列把 idx=0 显示为主号，同时按 priority 展示顺序。
                    // 归一化历史 t2_backup 为 t1_primary，避免旧梯队压制排在前面的账号；
                    // 非首位显式设成 t3_fallback 的兜底 Key 保留原梯队。
                    tx.execute(
                        "UPDATE pool_members
                         SET priority = ?1,
                             enabled = ?2,
                             tier = CASE WHEN tier = 't3_fallback' AND ?4 != 0 THEN tier ELSE 't1_primary' END
                         WHERE id = ?3",
                        params![prio, is_en, mid, idx as i64],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn add_members_to_pool(
        &self,
        master_key: &[u8; 32],
        pool_id: &str,
        items: &[CreatePoolMemberInput],
    ) -> Result<(), StorageError> {
        let candidates = self.list_upstream_candidates(master_key)?;
        let candidate_map: HashMap<String, UpstreamAccountCandidate> = candidates
            .into_iter()
            .map(|c| (c.account_id.clone(), c))
            .collect();

        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        let max_prio: i64 = tx.query_row(
            "SELECT COALESCE(MAX(priority), 0) FROM pool_members WHERE pool_id = ?1",
            params![pool_id],
            |r| r.get(0),
        )?;
        let mut next_prio = max_prio + 1;

        for item in items {
            let Some(cand) = candidate_map.get(&item.account_id) else {
                continue;
            };
            // 同上：只读凭据可入池，但不会被主动刷新
            let incoming_models: Vec<String> = if item.supported_models.is_empty() {
                cand.default_models.clone()
            } else {
                let mut seen = HashSet::new();
                item.supported_models
                    .iter()
                    .map(|m| normalize_canonical_model_id(&cand.tool_id, m))
                    .filter(|m| seen.insert(m.clone()))
                    .collect()
            };

            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT id, supported_models_json FROM pool_members WHERE pool_id = ?1 AND account_id = ?2",
                    params![pool_id, item.account_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;

            if let Some((mid, raw_json)) = existing {
                let mut merged: Vec<String> = serde_json::from_str(&raw_json).unwrap_or_default();
                for m in incoming_models {
                    if !merged.contains(&m) {
                        merged.push(m);
                    }
                }
                tx.execute(
                    "UPDATE pool_members SET supported_models_json = ?1 WHERE id = ?2",
                    params![serde_json::to_string(&merged)?, mid],
                )?;
            } else {
                let mid = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
                let tier = if cand.tool_id == "custom_api_key" {
                    MemberTier::T3Fallback
                } else {
                    item.tier
                };
                tx.execute(
                    "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                    params![
                        mid,
                        pool_id,
                        item.account_id,
                        serde_json::to_string(&incoming_models)?,
                        tier.as_str(),
                        next_prio
                    ],
                )?;
                next_prio += 1;
            }
        }

        Self::resync_pool_policies_locked(&tx, pool_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove_pool_member(&self, pool_id: &str, member_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        let affected = tx.execute(
            "DELETE FROM pool_members WHERE id = ?1 AND pool_id = ?2",
            params![member_id, pool_id],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound(member_id.to_string()));
        }
        let remaining: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM pool_members WHERE pool_id = ?1 ORDER BY priority ASC, id ASC",
            )?;
            let rows = stmt
                .query_map(params![pool_id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            rows
        };
        for (i, id) in remaining.iter().enumerate() {
            tx.execute(
                "UPDATE pool_members SET priority = ?1 WHERE id = ?2",
                params![(i + 1) as i64, id],
            )?;
        }
        // 池内已无成员时自动禁用，避免 Agent 挂载一个永不可能成功的空池
        if remaining.is_empty() {
            tx.execute(
                "UPDATE account_pools SET enabled = 0 WHERE id = ?1",
                params![pool_id],
            )?;
        }
        Self::resync_pool_policies_locked(&tx, pool_id)?;
        tx.commit()?;
        Ok(())
    }

    pub fn increment_pool_stats(
        &self,
        pool_id: &str,
        failover_occurred: bool,
        cache_hit: bool,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        Self::increment_pool_stats_conn(&conn, pool_id, failover_occurred, cache_hit)
    }

    pub(crate) fn increment_pool_stats_conn(
        conn: &rusqlite::Connection,
        pool_id: &str,
        failover_occurred: bool,
        cache_hit: bool,
    ) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        // 观测页与「今日签到」都按北京时间展示/判定；统计日界若用 UTC，
        // 每天 00:00–08:00 的请求会被算到前一天，和用户看到的日期对不上。
        let today = Utc::now()
            .with_timezone(&cst_offset())
            .format("%Y-%m-%d")
            .to_string();
        let row: Option<(i64, i64, i64, Option<String>)> = conn
            .query_row(
                "SELECT today_requests, today_failovers, cache_hit_rate, stats_date FROM account_pools WHERE id = ?1",
                params![pool_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        if let Some((reqs, fails, old_rate, stats_date)) = row {
            // 跨日重置「today」统计，避免永久累计失真
            let same_day = stats_date.as_deref() == Some(today.as_str());
            let (base_reqs, base_fails, base_rate) = if same_day {
                (reqs, fails, old_rate)
            } else {
                (0, 0, 0)
            };
            let new_reqs = base_reqs + 1;
            let new_fails = if failover_occurred {
                base_fails + 1
            } else {
                base_fails
            };
            let hit_sample = if cache_hit { 100 } else { 0 };
            let new_rate = if base_reqs == 0 {
                hit_sample
            } else {
                ((base_rate * 4 + hit_sample) / 5).clamp(0, 100)
            };
            conn.execute(
                "UPDATE account_pools SET today_requests = ?1, today_failovers = ?2, cache_hit_rate = ?3, stats_date = ?4, updated_at = ?5 WHERE id = ?6",
                params![new_reqs, new_fails, new_rate, today, now, pool_id],
            )?;
        }
        Ok(())
    }

    pub fn get_stored_agent_bindings(&self) -> Result<Vec<StoredAgentBinding>, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT agent_id, mounted_pool_ids_json, default_model_key, options_json, status, last_hit_at
             FROM agent_bindings",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut out = Vec::new();
        for (aid, pools_json, def_key, opts_json, status_raw, last_hit) in rows {
            let Ok(agent_id) = AgentId::new(aid) else {
                continue;
            };
            let mounted_pool_ids: Vec<String> = serde_json::from_str(&pools_json)?;
            let options: AgentBindingOptions = serde_json::from_str(&opts_json)?;
            out.push(StoredAgentBinding {
                agent_id,
                mounted_pool_ids,
                default_model_key: def_key,
                options,
                status: parse_binding_status(&status_raw),
                last_hit_at: last_hit,
            });
        }
        Ok(out)
    }

    pub fn upsert_agent_binding(&self, binding: &StoredAgentBinding) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO agent_bindings (
                agent_id, mounted_pool_ids_json, default_model_key, binding_token_hash,
                options_json, status, last_hit_at, last_checked_at, updated_at
             ) VALUES (?1, ?2, ?3, '', ?4, ?5, ?6, ?7, ?7)
             ON CONFLICT(agent_id) DO UPDATE SET
                mounted_pool_ids_json = excluded.mounted_pool_ids_json,
                default_model_key = excluded.default_model_key,
                options_json = excluded.options_json,
                status = excluded.status,
                last_hit_at = excluded.last_hit_at,
                last_checked_at = excluded.last_checked_at,
                updated_at = excluded.updated_at",
            params![
                binding.agent_id.as_str(),
                serde_json::to_string(&binding.mounted_pool_ids)?,
                binding.default_model_key,
                serde_json::to_string(&binding.options)?,
                binding_status_to_str(binding.status),
                binding.last_hit_at,
                now
            ],
        )?;
        Ok(())
    }

    pub fn save_agent_stash(
        &self,
        master_key: &[u8; 32],
        agent_id: &str,
        file_path: &str,
        original_existed: bool,
        original_content: Option<&[u8]>,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        // 首次备份后不再覆盖原值 Stash，确保多次切换后仍能还原最初始配置
        let already: bool = conn
            .query_row(
                "SELECT 1 FROM agent_config_stashes WHERE agent_id = ?1 AND file_path = ?2",
                params![agent_id, file_path],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if already {
            return Ok(());
        }

        let encrypted: Option<Vec<u8>> = match original_content {
            Some(bytes) => Some(crypto::encrypt_bytes_with_aad(
                master_key,
                &stash_aad(agent_id, file_path),
                bytes,
            )?),
            None => None,
        };
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "INSERT INTO agent_config_stashes (
                agent_id, file_path, original_existed, original_content_encrypted, captured_at
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![agent_id, file_path, original_existed as i64, encrypted, now],
        )?;
        Ok(())
    }

    pub fn get_agent_stashes(
        &self,
        master_key: &[u8; 32],
        agent_id: &str,
    ) -> Result<Vec<RestoredStashFile>, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT file_path, original_existed, original_content_encrypted
             FROM agent_config_stashes WHERE agent_id = ?1",
        )?;
        let rows = stmt
            .query_map(params![agent_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, Option<Vec<u8>>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut out = Vec::with_capacity(rows.len());
        for (file_path, original_existed, blob_opt) in rows {
            let original_content = match blob_opt {
                Some(blob) => Some(crypto::decrypt_bytes_with_aad(
                    master_key,
                    &stash_aad(agent_id, &file_path),
                    &blob,
                )?),
                None => None,
            };
            out.push(RestoredStashFile {
                file_path,
                original_existed,
                original_content,
            });
        }
        Ok(out)
    }

    pub fn delete_agent_stashes(&self, agent_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM agent_config_stashes WHERE agent_id = ?1",
            params![agent_id],
        )?;
        Ok(())
    }

    pub fn append_routing_trace(&self, trace: &RoutingTraceItem) -> Result<(), StorageError> {
        let conn = self.conn();
        Self::insert_routing_trace_conn(&conn, trace)
    }

    pub(crate) fn insert_routing_trace_conn(
        conn: &rusqlite::Connection,
        trace: &RoutingTraceItem,
    ) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let status_str = match trace.status {
            RoutingTraceStatus::Success => "success",
            RoutingTraceStatus::FailoverSuccess => "failover_success",
            RoutingTraceStatus::Failed => "failed",
        };
        conn.execute(
            "INSERT INTO gateway_request_logs (
                trace_id, agent_id, pool_id, pool_name, incoming_protocol,
                upstream_protocol, requested_model, final_account_label,
                final_account_id, final_tool_id, final_model, status, cache_affinity_hit,
                ttft_ms, total_tokens, input_tokens, output_tokens,
                cache_read_tokens, cache_write_tokens, reasoning_tokens,
                duration_ms, usage_source, attempts_json, created_at, is_simulation, cache_unknown
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26)",
            params![
                trace.id,
                trace.agent_id.as_str(),
                trace.pool_id,
                trace.pool_name,
                protocol_to_str(trace.incoming_protocol),
                protocol_to_str(trace.upstream_protocol),
                trace.requested_model,
                trace.final_account_label,
                trace.final_account_id,
                trace.final_tool_id,
                trace.final_model,
                status_str,
                trace.cache_affinity_hit as i64,
                trace.ttft_ms as i64,
                trace.total_tokens as i64,
                trace.input_tokens as i64,
                trace.output_tokens as i64,
                trace.cache_read_tokens as i64,
                trace.cache_write_tokens as i64,
                trace.reasoning_tokens as i64,
                trace.duration_ms as i64,
                trace.usage_source.as_str(),
                attempts_json_for_storage(&trace.attempts)?,
                now,
                trace.simulated as i64,
                trace.cache_unknown as i64
            ],
        )?;
        static TRACE_INSERT_COUNT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        if TRACE_INSERT_COUNT
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .is_multiple_of(64)
        {
            let _ = conn.execute(
                "DELETE FROM gateway_request_logs
                 WHERE id < (SELECT id FROM gateway_request_logs ORDER BY id DESC LIMIT 1 OFFSET 1999)",
                [],
            );
        }
        Ok(())
    }

    /// 流式请求的用量是「转发过程中才知道」的：trace 先落库（total_tokens=0），
    /// 结束时再按上游给的 usage 回填一次。
    pub fn update_trace_tokens(
        &self,
        trace_id: &str,
        total_tokens: u64,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "UPDATE gateway_request_logs SET total_tokens = ?1 WHERE trace_id = ?2",
            params![total_tokens as i64, trace_id],
        )?;
        Ok(())
    }

    /// 流式请求的最终状态同样是「转发过程中才知道」的：trace 在首字节后按成功落库，
    /// 若上游中途断开/超时/超限，必须在结束时改记失败并回填 attempts（否则观测页会把
    /// 被截断的请求统计成成功）。
    pub fn update_trace_status(
        &self,
        trace_id: &str,
        status: RoutingTraceStatus,
        attempts: &[RoutingAttempt],
    ) -> Result<(), StorageError> {
        let status_str = match status {
            RoutingTraceStatus::Success => "success",
            RoutingTraceStatus::FailoverSuccess => "failover_success",
            RoutingTraceStatus::Failed => "failed",
        };
        let conn = self.conn();
        conn.execute(
            "UPDATE gateway_request_logs SET status = ?1, attempts_json = ?2 WHERE trace_id = ?3",
            params![status_str, attempts_json_for_storage(attempts)?, trace_id],
        )?;
        Ok(())
    }

    pub(crate) fn format_beijing_trace_timestamp(
        created_at_rfc3339: &str,
        now_utc: chrono::DateTime<Utc>,
    ) -> String {
        let bj = chrono::FixedOffset::east_opt(8 * 3600).expect("valid UTC+8 offset");
        let Ok(dt) = chrono::DateTime::parse_from_rfc3339(created_at_rfc3339.trim()) else {
            return created_at_rfc3339.to_string();
        };
        let dt_bj = dt.with_timezone(&bj);
        let now_bj = now_utc.with_timezone(&bj);
        if dt_bj.date_naive() == now_bj.date_naive() {
            dt_bj.format("%H:%M:%S").to_string()
        } else if dt_bj.year() == now_bj.year() {
            dt_bj.format("%m-%d %H:%M:%S").to_string()
        } else {
            dt_bj.format("%Y-%m-%d %H:%M:%S").to_string()
        }
    }

    pub fn list_routing_traces(&self, limit: usize) -> Result<Vec<RoutingTraceItem>, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT trace_id, created_at, agent_id, pool_id, pool_name,
                    incoming_protocol, upstream_protocol, requested_model,
                    final_account_label, final_account_id, final_tool_id, final_model, status,
                    cache_affinity_hit, ttft_ms, total_tokens,
                    input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, duration_ms, usage_source,
                    attempts_json, is_simulation, cache_unknown
             FROM gateway_request_logs
             ORDER BY id DESC
             LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit.max(1) as i64], |r| {
                let agent_raw: String = r.get(2)?;
                // 历史数据只含内置 ID；现在保留开放 ID（外部入口与 claude_code /
                // minimax_code），非法值才回退 opencode，避免被折叠成错误归属。
                let agent_id =
                    AgentId::new(agent_raw).unwrap_or_else(|_| TargetAgentId::Opencode.into());
                let created_at: String = r.get(1)?;
                let timestamp = Self::format_beijing_trace_timestamp(&created_at, Utc::now());
                let status = match r.get::<_, String>(12)?.as_str() {
                    "failover_success" => RoutingTraceStatus::FailoverSuccess,
                    "failed" => RoutingTraceStatus::Failed,
                    _ => RoutingTraceStatus::Success,
                };
                let attempts: Vec<RoutingAttempt> =
                    serde_json::from_str(&r.get::<_, String>(23)?).unwrap_or_default();
                Ok(RoutingTraceItem {
                    id: r.get(0)?,
                    timestamp,
                    agent_id,
                    pool_id: r.get(3)?,
                    pool_name: r.get(4)?,
                    incoming_protocol: parse_protocol(&r.get::<_, String>(5)?),
                    upstream_protocol: parse_protocol(&r.get::<_, String>(6)?),
                    requested_model: r.get(7)?,
                    final_account_label: r.get(8)?,
                    final_account_id: r.get(9)?,
                    final_tool_id: r.get(10)?,
                    final_model: r.get(11)?,
                    status,
                    cache_affinity_hit: r.get::<_, i64>(13)? != 0,
                    ttft_ms: r.get::<_, i64>(14)?.max(0) as u64,
                    total_tokens: r.get::<_, i64>(15)?.max(0) as u64,
                    input_tokens: r.get::<_, i64>(16)?.max(0) as u64,
                    output_tokens: r.get::<_, i64>(17)?.max(0) as u64,
                    cache_read_tokens: r.get::<_, i64>(18)?.max(0) as u64,
                    cache_write_tokens: r.get::<_, i64>(19)?.max(0) as u64,
                    reasoning_tokens: r.get::<_, i64>(20)?.max(0) as u64,
                    duration_ms: r.get::<_, i64>(21)?.max(0) as u64,
                    usage_source: crate::domain::UsageSource::from_str_lossy(
                        &r.get::<_, String>(22)?,
                    ),
                    cache_reported: false,
                    cache_unknown: r.get::<_, i64>(25)? != 0,
                    simulated: r.get::<_, i64>(24)? != 0,
                    attempts,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{CredentialEnvelope, RoutingAttemptOutcome};

    pub(super) fn temp_db(name: &str) -> (QwitchDatabase, [u8; 32], std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("qwitch-pool-db-{name}-{}", Uuid::new_v4()));
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open temp db");
        (db, [9u8; 32], dir)
    }

    pub(super) fn seed_account(
        db: &QwitchDatabase,
        key: &[u8; 32],
        tool_id: &str,
        uid: &str,
        label: &str,
    ) -> String {
        let env = CredentialEnvelope {
            tool_id: tool_id.to_string(),
            uid: uid.to_string(),
            display_name: Some(label.to_string()),
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: format!("tok-{uid}"),
                refresh_token: Some(format!("rt-{uid}")),
                expires_at: None,
                extra: HashMap::new(),
            },
        };
        db.upsert_account(key, Some(label), &env)
            .expect("seed account")
            .id
    }

    #[test]
    fn disabled_model_survives_member_model_resync() {
        // 用户禁用模型 B → 取消所有成员对 B 的勾选 → 再勾回来：
        // B 必须仍是「禁用」，不能被 resync 静默恢复成启用
        // （旧实现把不在成员并集里的 policy 行直接删掉，重新勾选时以 enabled=1 重建）。
        let (db, key, dir) = temp_db("disabled-resync");
        let wb_id = seed_account(&db, &key, "workbuddy", "wb_uid_1", "WB主号");
        db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "禁用保留池".into(),
                description: "".into(),
                scene_tag: "测试".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: true,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: wb_id,
                    supported_models: vec!["workbuddy/m1".into(), "workbuddy/m2".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .expect("create pool");
        let pool_id = db
            .list_pools(&key, &std::collections::HashMap::new())
            .expect("list pools")
            .into_iter()
            .find(|p| p.name == "禁用保留池")
            .expect("pool")
            .id;

        // 用户显式禁用 m2
        db.toggle_pool_model_enabled(&pool_id, "workbuddy/m2")
            .expect("disable model");

        // 取消所有成员对 m2 的勾选（此时 m2 不在成员并集里）
        db.set_pool_tool_models(&key, &pool_id, "workbuddy", &["workbuddy/m1".into()])
            .expect("shrink models");

        // 重新勾回来
        db.set_pool_tool_models(
            &key,
            &pool_id,
            "workbuddy",
            &["workbuddy/m1".into(), "workbuddy/m2".into()],
        )
        .expect("re-add models");

        let pools = db
            .list_pools(&key, &std::collections::HashMap::new())
            .expect("list pools");
        let pool = pools.iter().find(|p| p.id == pool_id).expect("pool");
        let m2 = pool
            .model_policies
            .iter()
            .find(|p| p.model_id == "workbuddy/m2")
            .expect("m2 策略行应仍在");
        assert!(
            !m2.enabled,
            "用户显式禁用的模型不能被 resync 静默恢复成启用"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn billable_api_accounts_keep_their_distinct_fallback_semantics() {
        // 两套按量 ID 的语义**不同**，必须守住差异：
        // - `custom_api_key`：历史迁移的「末位兜底」Key → 强制 T3，且受兜底开关约束；
        // - `api_*` 厂商账号：API 资产页新建的常规上游 → 默认 T1 平权，
        //   用户主动添加的上游，不该被「兜底 API Key」开关一刀切掉。
        // 早期实现把两者混为一谈（把 api_* 也锁 T3），会让用户主动加的按量上游
        // 变成兜底档；反向混同则会让付费 Key 抢在免费订阅号前面被调度。
        let (db, key, dir) = temp_db("api-tier");
        let api_id = seed_account(&db, &key, "api_deepseek", "api_uid_1", "按量厂商");
        let legacy_id = seed_account(&db, &key, "custom_api_key", "sk_uid_1", "旧按量 Key");
        let sub_id = seed_account(&db, &key, "workbuddy", "wb_uid_1", "订阅号");

        db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "混合池".into(),
                description: "".into(),
                scene_tag: "测试".into(),
                strategy: PoolStrategy::Order,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: true,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: sub_id.clone(),
                    supported_models: vec!["workbuddy/hy4flash-free".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        )
        .expect("create pool");

        let pool_id = db
            .list_pools(&key, &std::collections::HashMap::new())
            .expect("list pools")
            .into_iter()
            .find(|p| p.name == "混合池")
            .expect("pool")
            .id;

        db.set_pool_tool_models(
            &key,
            &pool_id,
            "api_deepseek",
            &["deepseek-chat".to_string()],
        )
        .expect("set api models");
        db.set_pool_tool_models(
            &key,
            &pool_id,
            "custom_api_key",
            &["deepseek-chat".to_string()],
        )
        .expect("set legacy models");

        let pools = db
            .list_pools(&key, &std::collections::HashMap::new())
            .expect("list pools");
        let pool = pools.iter().find(|p| p.id == pool_id).expect("pool");
        for m in &pool.members {
            if m.account_id == legacy_id {
                assert_eq!(
                    m.tier,
                    MemberTier::T3Fallback,
                    "旧按量 Key 必须锁在 T3 兜底档：{}",
                    m.label
                );
            }
            if m.account_id == api_id {
                assert_eq!(
                    m.tier,
                    MemberTier::T1Primary,
                    "API 厂商账号是用户主动添加的常规上游，应保持 T1 平权：{}",
                    m.label
                );
            }
            if m.account_id == sub_id {
                assert_eq!(m.tier, MemberTier::T1Primary, "订阅号保持 T1");
            }
        }

        // 旧按量 Key 不允许被改成 T1 主力；api_* 厂商账号则可以自由调整档位。
        let legacy_member = pool
            .members
            .iter()
            .find(|m| m.account_id == legacy_id)
            .expect("legacy member");
        let err = db
            .update_pool_member_tier(&pool_id, &legacy_member.id, MemberTier::T1Primary)
            .expect_err("旧按量 Key 不应允许设为 T1");
        assert!(
            format!("{err:?}").contains("ERR_API_MEMBER_TIER_LOCKED"),
            "{err:?}"
        );

        let api_member = pool
            .members
            .iter()
            .find(|m| m.account_id == api_id)
            .expect("api member");
        db.update_pool_member_tier(&pool_id, &api_member.id, MemberTier::T2Backup)
            .expect("api 厂商账号应可自由调整档位");

        // 兜底判定口径：旧 Key 恒为兜底；api_* 只有落到 T3 才是兜底。
        assert!(crate::domain::is_fallback_api_key_member(
            "custom_api_key",
            MemberTier::T1Primary
        ));
        assert!(!crate::domain::is_fallback_api_key_member(
            "api_deepseek",
            MemberTier::T1Primary
        ));
        assert!(crate::domain::is_fallback_api_key_member(
            "api_deepseek",
            MemberTier::T3Fallback
        ));
        assert!(!crate::domain::is_fallback_api_key_member(
            "workbuddy",
            MemberTier::T3Fallback
        ));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pool_crud_merges_models_enforces_api_key_tier_and_accepts_codearts() {
        let (db, key, dir) = temp_db("crud");
        let wb_id = seed_account(&db, &key, "workbuddy", "wb_uid_1", "WB主号");
        let ca_id = seed_account(&db, &key, "codearts", "ca_uid_1", "码道主号");
        let ak_id = seed_account(&db, &key, "custom_api_key", "sk_uid_1", "API兜底");

        // 码道现在由网关注入签名直连，本机只读凭据也可入池
        let bad = db.create_pool(
            &key,
            &CreatePoolInput {
                id: None,
                name: "Bad".into(),
                description: "".into(),
                scene_tag: "测试".into(),
                strategy: PoolStrategy::QuotaFirst,
                affinity_mode: AffinityMode::AutoCache,
                skip_active_client_account: false,
                cooldown_seconds: 60,
                auto_refresh_on_401: true,
                fallback_api_key_enabled: true,
                members: vec![CreatePoolMemberInput {
                    account_id: ca_id.clone(),
                    supported_models: vec!["openPangu-Coder-Pro".into()],
                    tier: MemberTier::T1Primary,
                }],
                enabled_model_ids: None,
            },
        );
        assert!(bad.is_ok(), "码道只读凭据可入池（网关用 AK/SK 签名调用）");

        // 签发独立 OAuth 后解锁
        db.authorize_codearts_isolated(&key, &ca_id)
            .expect("unlock");

        let pool = db
            .create_pool(
                &key,
                &CreatePoolInput {
                    id: None,
                    name: "主力多模型池".into(),
                    description: "全量测试".into(),
                    scene_tag: "Coding".into(),
                    strategy: PoolStrategy::QuotaFirst,
                    affinity_mode: AffinityMode::AutoCache,
                    skip_active_client_account: false,
                    cooldown_seconds: 60,
                    auto_refresh_on_401: true,
                    fallback_api_key_enabled: true,
                    members: vec![
                        CreatePoolMemberInput {
                            account_id: wb_id.clone(),
                            supported_models: vec!["deepseek-v4-pro".into()],
                            tier: MemberTier::T1Primary,
                        },
                        CreatePoolMemberInput {
                            account_id: ak_id.clone(),
                            supported_models: vec!["deepseek-v4-pro".into()],
                            tier: MemberTier::T1Primary, // 强锁 T3
                        },
                    ],
                    enabled_model_ids: None,
                },
            )
            .expect("create pool");

        assert_eq!(pool.members[1].tier, MemberTier::T3Fallback);

        // 追加同一账号的第二个模型 -> 合并而不是重复插行
        db.add_members_to_pool(
            &key,
            &pool.id,
            &[
                CreatePoolMemberInput {
                    account_id: wb_id.clone(),
                    supported_models: vec!["glm-5.3".into()],
                    tier: MemberTier::T1Primary,
                },
                CreatePoolMemberInput {
                    account_id: ca_id,
                    supported_models: vec!["openPangu-Coder-Pro".into()],
                    tier: MemberTier::T2Backup,
                },
            ],
        )
        .expect("merge & add");

        let pools = db.list_pools(&key, &HashMap::new()).expect("list pools");
        // 只读凭据现在也能建池，所以这里有两个池：按 id 取主力池，避免下标串池
        assert_eq!(pools.len(), 2);
        let main = pools.iter().find(|p| p.id == pool.id).expect("main pool");
        assert_eq!(main.members.len(), 3);
        let wb_member = main.members.iter().find(|m| m.account_id == wb_id).unwrap();
        assert_eq!(
            wb_member.supported_models,
            vec!["deepseek-v4-pro".to_string(), "glm-5.3".to_string()]
        );
        let ca_member = main
            .members
            .iter()
            .find(|m| m.tool_id == "codearts")
            .unwrap();
        assert_eq!(
            ca_member.supported_models,
            vec!["openpangu-coder-pro".to_string()]
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    /// Phase 0 回归基线：`stash_aad` 的字节流是存量 AES-256-GCM 密文的解密前提，
    /// `AgentId` 改造前后必须逐字节一致。
    #[test]
    fn phase0_stash_aad_golden_bytes_for_builtin_agents() {
        let cases = [
            (TargetAgentId::CodexDesktop, "codex_desktop"),
            (TargetAgentId::ClaudeDesktop, "claude_desktop"),
            (TargetAgentId::Dsh, "dsh"),
            (TargetAgentId::Opencode, "opencode"),
            (TargetAgentId::Mimo, "mimo"),
            (TargetAgentId::Zcode, "zcode"),
            (TargetAgentId::Hermes, "hermes"),
        ];
        let path = "/tmp/qwitch/phase0/config.json";
        for (agent, raw_id) in cases {
            let expected = format!("stash:{raw_id}:{path}");
            assert_eq!(stash_aad(raw_id, path), expected.as_bytes().to_vec());
            let migrated = crate::domain::AgentId::from(agent);
            assert_eq!(migrated.as_str(), raw_id);
            assert_eq!(format!("stash:{}:{path}", migrated.as_str()), expected);
        }
    }

    /// T2.4：存储边界必须接受并原样返回外部 Agent ID。
    ///
    /// 历史实现在读取时用 `TargetAgentId::from_id` 过滤，未知 ID 会被静默丢弃，
    /// 导致声明式 Ingress 的绑定永远读不回来。这里锁定「未知但合法」的 ID 可往返。
    #[test]
    fn agent_binding_roundtrips_external_agent_id() {
        let (db, _key, dir) = temp_db("external-agent-binding");
        let external = AgentId::new("qoder_ingress").expect("valid external id");
        db.upsert_agent_binding(&StoredAgentBinding {
            agent_id: external.clone(),
            mounted_pool_ids: vec!["pool-external".into()],
            default_model_key: None,
            options: AgentBindingOptions::default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        })
        .expect("upsert external binding");

        let stored = db
            .get_stored_agent_bindings()
            .expect("read bindings")
            .into_iter()
            .find(|b| b.agent_id == external)
            .expect("external binding must not be dropped");
        assert_eq!(stored.agent_id.as_str(), "qoder_ingress");
        assert!(stored.agent_id.builtin().is_none());
        assert_eq!(stored.mounted_pool_ids, vec!["pool-external".to_string()]);
        assert_eq!(stored.status, AgentBindingStatus::Bound);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn encrypted_stash_roundtrip_preserves_first_snapshot() {
        let (db, key, dir) = temp_db("stash");
        db.save_agent_stash(
            &key,
            TargetAgentId::Dsh.as_str(),
            "/tmp/test-dsh/.env",
            true,
            Some(b"DEEPSEEK_API_KEY=sk-orig\n"),
        )
        .expect("save stash");
        // 再次保存同一路径不应覆盖原值
        db.save_agent_stash(
            &key,
            TargetAgentId::Dsh.as_str(),
            "/tmp/test-dsh/.env",
            true,
            Some(b"OVERWRITTEN"),
        )
        .expect("ignore second");

        let restored = db
            .get_agent_stashes(&key, TargetAgentId::Dsh.as_str())
            .expect("get stashes");
        assert_eq!(restored.len(), 1);
        assert!(restored[0].original_existed);
        assert_eq!(
            restored[0].original_content.as_deref(),
            Some(b"DEEPSEEK_API_KEY=sk-orig\n".as_slice())
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn agent_dedicated_pool_supports_atomic_tool_models_clear_and_primary_promotion() {
        let (db, key, dir) = temp_db("agent_atomic");
        let wb1 = seed_account(&db, &key, "workbuddy", "wb_u1", "WB主号");
        let wb2 = seed_account(&db, &key, "workbuddy", "wb_u2", "WB副号");
        let qd1 = seed_account(&db, &key, "qoder_cn", "qd_u1", "Qoder主号");

        let (pool_id, _) = db
            .ensure_agent_dedicated_pool(&key, TargetAgentId::CodexDesktop)
            .expect("ensure pool");
        assert_eq!(pool_id, "pool-agent-codex_desktop");

        db.set_pool_tool_models(
            &key,
            &pool_id,
            "workbuddy",
            &["deepseek-v4-pro".into(), "glm-5.3".into()],
        )
        .expect("set workbuddy models");
        db.set_pool_tool_models(&key, &pool_id, "qoder_cn", &["qwen4-max".into()])
            .expect("set qoder models");

        db.update_pool_tool_account_schedule(
            &key,
            &pool_id,
            "workbuddy",
            &[wb2.clone(), wb1.clone()],
            std::slice::from_ref(&wb2),
            Some(PoolStrategy::Order),
            Some(true),
            Some(90),
        )
        .expect("promote wb2 to primary and disable wb1");

        let pools = db.list_pools(&key, &HashMap::new()).expect("list");
        let pool = pools.iter().find(|p| p.id == pool_id).unwrap();
        assert_eq!(pool.strategy, PoolStrategy::Order);
        assert_eq!(pool.cooldown_seconds, 90);
        let wb_members: Vec<&PoolMember> = pool
            .members
            .iter()
            .filter(|m| m.tool_id == "workbuddy")
            .collect();
        assert_eq!(wb_members[0].account_id, wb2);
        assert!(wb_members[0].enabled);
        assert_eq!(wb_members[1].account_id, wb1);
        assert!(!wb_members[1].enabled);

        // 清空 workbuddy 模型，不影响 qoder_cn 模型和 wb 账号队列顺序
        db.set_pool_tool_models(&key, &pool_id, "workbuddy", &[])
            .expect("clear workbuddy models");
        let pools_after = db
            .list_pools(&key, &HashMap::new())
            .expect("list after clear");
        let pool_after = pools_after.iter().find(|p| p.id == pool_id).unwrap();
        let policy_ids: Vec<&str> = pool_after
            .model_policies
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.model_id.as_str())
            .collect();
        assert_eq!(policy_ids, vec!["qoder_cn/qwen4-max"]);
        assert!(pool_after.members.iter().any(|m| m.account_id == qd1));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn create_pool_dedupes_duplicate_members_without_partial_rows() {
        let (db, key, dir) = temp_db("dedupe");
        let wb = seed_account(&db, &key, "workbuddy", "wb_dedupe", "WB");
        let input = CreatePoolInput {
            id: None,
            name: "Dedupe Pool".into(),
            description: String::new(),
            scene_tag: "Coding".into(),
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: false,
            fallback_api_key_enabled: false,
            members: vec![
                CreatePoolMemberInput {
                    account_id: wb.clone(),
                    supported_models: vec!["deepseek-v4-pro".into()],
                    tier: MemberTier::T1Primary,
                },
                CreatePoolMemberInput {
                    account_id: wb.clone(),
                    supported_models: vec!["deepseek-v4-pro".into()],
                    tier: MemberTier::T1Primary,
                },
            ],
            enabled_model_ids: None,
        };
        let pool = db
            .create_pool(&key, &input)
            .expect("create pool with duplicate member");
        assert_eq!(pool.members.len(), 1, "duplicate account must be deduped");
        let pools = db.list_pools(&key, &HashMap::new()).expect("list pools");
        let stored = pools
            .iter()
            .find(|p| p.id == pool.id)
            .expect("pool present");
        assert_eq!(
            stored.members.len(),
            1,
            "no partial duplicate row persisted"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn newly_created_pool_members_do_not_fabricate_latency() {
        let (db, key, dir) = temp_db("no_fake_latency");
        let wb = seed_account(&db, &key, "workbuddy", "wb_latency", "WB");

        let default_id = db.ensure_default_plan(&key).expect("default plan");
        let pools = db.list_pools(&key, &HashMap::new()).expect("list");
        let default_pool = pools
            .iter()
            .find(|p| p.id == default_id)
            .expect("default pool");
        assert!(default_pool
            .members
            .iter()
            .all(|m| m.last_latency_ms.is_none()));

        let pool = db
            .create_pool(
                &key,
                &CreatePoolInput {
                    id: None,
                    name: "Latency Pool".into(),
                    description: String::new(),
                    scene_tag: "Coding".into(),
                    strategy: PoolStrategy::Order,
                    affinity_mode: AffinityMode::AutoCache,
                    skip_active_client_account: false,
                    cooldown_seconds: 60,
                    auto_refresh_on_401: false,
                    fallback_api_key_enabled: false,
                    members: vec![CreatePoolMemberInput {
                        account_id: wb.clone(),
                        supported_models: vec!["deepseek-v4-pro".into()],
                        tier: MemberTier::T1Primary,
                    }],
                    enabled_model_ids: None,
                },
            )
            .expect("create pool");
        assert!(pool.members.iter().all(|m| m.last_latency_ms.is_none()));

        let plan = db
            .create_routing_plan(&key, "Latency Plan", "", None)
            .expect("create plan");
        assert!(plan.members.iter().all(|m| m.last_latency_ms.is_none()));

        let (dedicated_id, _) = db
            .ensure_agent_dedicated_pool(&key, TargetAgentId::CodexDesktop)
            .expect("dedicated pool");
        let pools = db.list_pools(&key, &HashMap::new()).expect("list");
        let dedicated = pools
            .iter()
            .find(|p| p.id == dedicated_id)
            .expect("dedicated pool");
        assert!(dedicated
            .members
            .iter()
            .all(|m| m.last_latency_ms.is_none()));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn increment_pool_stats_resets_on_new_day() {
        let (db, key, dir) = temp_db("statsday");
        let wb = seed_account(&db, &key, "workbuddy", "wb_stats", "WB");
        let pool = db
            .create_pool(
                &key,
                &CreatePoolInput {
                    id: None,
                    name: "Stats Pool".into(),
                    description: String::new(),
                    scene_tag: "Coding".into(),
                    strategy: PoolStrategy::Order,
                    affinity_mode: AffinityMode::AutoCache,
                    skip_active_client_account: false,
                    cooldown_seconds: 60,
                    auto_refresh_on_401: false,
                    fallback_api_key_enabled: false,
                    members: vec![CreatePoolMemberInput {
                        account_id: wb,
                        supported_models: vec!["deepseek-v4-pro".into()],
                        tier: MemberTier::T1Primary,
                    }],
                    enabled_model_ids: None,
                },
            )
            .unwrap();
        // 模拟「昨天」已累计 99 次
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "UPDATE account_pools SET today_requests = 99, stats_date = '2000-01-01' WHERE id = ?1",
                params![pool.id],
            )
            .unwrap();
        }
        db.increment_pool_stats(&pool.id, false, true).unwrap();
        let pools = db.list_pools(&key, &HashMap::new()).unwrap();
        let p = pools.iter().find(|p| p.id == pool.id).unwrap();
        assert_eq!(
            p.today_requests, 1,
            "stale stats_date must reset before increment"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn model_cache_accepts_only_live_and_expires_after_ttl() {
        let (db, key, dir) = temp_db("modelcache");
        let acc = seed_account(&db, &key, "workbuddy", "wb_uid_cache", "WB缓存号");

        let catalog = vec![crate::domain::normalize_upstream_model(
            "workbuddy",
            "deepseek-v4-pro",
            None,
            Some(0.51),
            false,
            "catalog",
        )];
        // 回退到静态目录的结果不得入库
        assert!(db
            .save_cached_account_models(&acc, "workbuddy", &catalog)
            .is_err());

        let live = vec![crate::domain::normalize_upstream_model(
            "workbuddy",
            "deepseek-v4-pro",
            None,
            Some(0.51),
            false,
            "live",
        )];
        db.save_cached_account_models(&acc, "workbuddy", &live)
            .expect("save live cache");

        let map = db.load_cached_models_map().expect("load map");
        assert_eq!(map.get(&acc).map(|m| m.len()), Some(1));

        // 超过 TTL 后视为过期，直接丢弃
        {
            let conn = db.conn.lock().expect("lock");
            let stale = (Utc::now() - chrono::Duration::hours(13)).to_rfc3339();
            conn.execute(
                "UPDATE account_discovered_models SET updated_at = ?1 WHERE account_id = ?2",
                rusqlite::params![stale, acc],
            )
            .expect("age cache");
        }
        let map = db.load_cached_models_map().expect("load map");
        assert!(!map.contains_key(&acc));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preset_models_apply_per_tool_and_do_not_expire() {
        let (db, key, dir) = temp_db("presetmodels");
        let acc = seed_account(&db, &key, "codearts", "ca_preset", "码道");

        let count = db
            .save_preset_account_models(&acc, "codearts")
            .expect("apply preset");
        assert_eq!(count, 5, "码道内置推荐目录应有 5 个模型");

        let map = db.load_cached_models_map().expect("load map");
        let list = map.get(&acc).expect("preset visible");
        assert!(list.iter().all(|m| m.source == "preset"));
        assert!(list
            .iter()
            .any(|m| m.vendor_wire_id == "deepseek-v4.1-flash"));

        // 预设由用户显式套用，不随 TTL 失效
        {
            let conn = db.conn.lock().expect("lock");
            conn.execute(
                "UPDATE account_discovered_models SET updated_at = '2000-01-01T00:00:00+00:00' WHERE account_id = ?1",
                rusqlite::params![acc],
            )
            .expect("age preset cache");
        }
        assert!(
            db.load_cached_models_map()
                .expect("load map")
                .contains_key(&acc),
            "preset catalog must not expire by TTL"
        );

        // 实时探测成功后覆盖预设（实时优先）
        let live = vec![crate::domain::normalize_upstream_model(
            "codearts",
            "glm-5.3-flash",
            None,
            None,
            false,
            "live",
        )];
        db.save_cached_account_models(&acc, "codearts", &live)
            .expect("save live");
        let map = db.load_cached_models_map().expect("load map");
        assert!(map
            .get(&acc)
            .expect("live map present")
            .iter()
            .all(|m| m.source == "live"));

        // 没有内置预设的工具必须报错，而不是写入空目录
        let wb = seed_account(&db, &key, "workbuddy", "wb_preset", "WB");
        assert!(db.save_preset_account_models(&wb, "workbuddy").is_err());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn beijing_trace_timestamp_formats_today_same_year_and_cross_year() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-26T01:45:00Z")
            .unwrap()
            .with_timezone(&Utc);
        // 当日（北京时间 2026-11-26 09:45:08）只显示时分秒
        assert_eq!(
            QwitchDatabase::format_beijing_trace_timestamp("2026-11-26T01:45:08Z", now),
            "09:45:08"
        );
        // UTC 前一天 17:00 已经是北京时间 2026-11-26 01:00，属于今日
        assert_eq!(
            QwitchDatabase::format_beijing_trace_timestamp("2026-11-25T17:00:00Z", now),
            "01:00:00"
        );
        // 昨日（北京时间 2026-11-25 18:19:17）带月-日
        assert_eq!(
            QwitchDatabase::format_beijing_trace_timestamp("2026-11-25T10:19:17Z", now),
            "11-25 18:19:17"
        );
        // 2025-12-31T20:00:00Z 转成北京时间是 2026-01-01 04:00:00（同一年，显示 MM-DD）
        assert_eq!(
            QwitchDatabase::format_beijing_trace_timestamp("2025-12-31T20:00:00Z", now),
            "01-01 04:00:00"
        );
        // 2025-12-31T15:00:00Z 转成北京时间是 2025-12-31 23:00:00（跨年，显示 YYYY-MM-DD）
        assert_eq!(
            QwitchDatabase::format_beijing_trace_timestamp("2025-12-31T15:00:00Z", now),
            "2025-12-31 23:00:00"
        );
    }

    /// 回归：流式请求的 trace 先按「成功」落库，上游中断时必须能改记失败并回填 attempts，
    /// 否则观测页会把被截断的请求统计成成功。
    #[test]
    fn simulated_trace_flag_roundtrips_and_is_excluded_from_usage_backfill() {
        let (db, _key, dir) = temp_db("simulated-trace");
        let trace = RoutingTraceItem {
            id: "tr-sim".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "pool-1".into(),
            pool_name: "池".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "m".into(),
            final_account_label: "A".into(),
            final_account_id: "acc-1".into(),
            final_tool_id: "trae_cn".into(),
            final_model: "m".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 12,
            total_tokens: 100,
            input_tokens: 100,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 100,
            usage_source: crate::domain::UsageSource::Estimated,
            cache_reported: false,
            cache_unknown: false,
            simulated: true,
            attempts: vec![],
        };
        db.append_routing_trace(&trace).unwrap();
        let listed = db.list_routing_traces(10).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].simulated, "模拟标记必须往返保留");

        // 清掉回填标记并清空日聚合，再执行一次回填：模拟轨迹不得进入用量账本。
        {
            let mut conn = db.conn.lock().unwrap();
            conn.execute("DELETE FROM gateway_usage_daily", []).unwrap();
            conn.execute(
                "DELETE FROM app_settings WHERE key = 'storage.usage_daily_backfilled'",
                [],
            )
            .unwrap();
            crate::storage::usage::backfill_usage_daily_from_logs(&mut conn).unwrap();
            let daily_count: i64 = conn
                .query_row("SELECT COUNT(*) FROM gateway_usage_daily", [], |r| r.get(0))
                .unwrap();
            assert_eq!(daily_count, 0, "模拟轨迹不得回填进用量日聚合");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn trace_status_can_be_downgraded_to_failed_after_stream_interruption() {
        let (db, _key, dir) = temp_db("trace-status");
        let trace = RoutingTraceItem {
            id: "tr-interrupt".into(),
            timestamp: "10:00:00".into(),
            agent_id: TargetAgentId::Opencode.into(),
            pool_id: "pool-1".into(),
            pool_name: "池".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            upstream_protocol: WireProtocolKind::OpenaiChat,
            requested_model: "m".into(),
            final_account_label: "A".into(),
            final_account_id: "acc-1".into(),
            final_tool_id: "trae_cn".into(),
            final_model: "m".into(),
            status: RoutingTraceStatus::Success,
            cache_affinity_hit: false,
            ttft_ms: 12,
            total_tokens: 0,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            duration_ms: 0,
            usage_source: crate::domain::UsageSource::Unmeasured,
            cache_reported: false,
            cache_unknown: false,
            simulated: false,
            attempts: vec![RoutingAttempt {
                account_label: "A".into(),
                tool_id: "trae_cn".into(),
                model: "m".into(),
                tier: None,
                outcome: RoutingAttemptOutcome::Ok,
                latency_ms: Some(12),
                detail: "网关实时流式透传成功".into(),
            }],
        };
        db.append_routing_trace(&trace).expect("append");
        db.update_trace_tokens("tr-interrupt", 42).expect("tokens");

        let mut attempts = trace.attempts.clone();
        attempts[0]
            .detail
            .push_str(" | 流中断：上游超过 180 秒无数据，已中断");
        db.update_trace_status("tr-interrupt", RoutingTraceStatus::Failed, &attempts)
            .expect("status");

        let traces = db.list_routing_traces(10).expect("list");
        let got = traces
            .iter()
            .find(|t| t.id == "tr-interrupt")
            .expect("trace 应存在");
        assert_eq!(got.status, RoutingTraceStatus::Failed);
        assert_eq!(got.total_tokens, 42, "用量回填不能被状态回填覆盖");
        assert!(
            got.attempts[0].detail.contains("流中断"),
            "中断原因必须回填到 attempts: {:?}",
            got.attempts[0].detail
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_agent_dedicated_pool_without_binding_keeps_unbound_status() {
        let (db, key, dir) = temp_db("unbound_pool");
        let _acc = seed_account(&db, &key, "workbuddy", "wb_unbound_1", "WB1");

        let (pool_id, binding) = db
            .ensure_agent_dedicated_pool_without_binding(&key, TargetAgentId::CodexDesktop)
            .expect("ensure pool without binding");
        assert_eq!(pool_id, "pool-agent-codex_desktop");
        assert!(binding.mounted_pool_ids.is_empty());
        assert_eq!(binding.status, AgentBindingStatus::Unbound);
        assert!(db
            .get_stored_agent_bindings()
            .expect("bindings")
            .into_iter()
            .all(|b| b.agent_id != AgentId::from(TargetAgentId::CodexDesktop)));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parse_strategy_normalizes_legacy_drain_to_order() {
        assert_eq!(parse_strategy("drain"), PoolStrategy::Order);
        assert_eq!(parse_strategy("order"), PoolStrategy::Order);
        assert_eq!(parse_strategy("quota_first"), PoolStrategy::QuotaFirst);
    }

    #[test]
    fn legacy_drain_strategy_in_db_reads_back_as_order() {
        let (db, _key, dir) = temp_db("legacy_drain_row");
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO account_pools (
                    id, slug, name, description, scene_tag, strategy, affinity_mode,
                    skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                    fallback_api_key_enabled, enabled, today_requests, today_failovers,
                    cache_hit_rate, created_at, updated_at
                 ) VALUES ('pool-legacy', 'legacy', '旧库升级池', '', '', 'drain', 'auto_cache',
                           1, 60, 1, 1, 1, 0, 0, 0, '2026-01-01T00:00:00+00:00', '2026-01-01T00:00:00+00:00')",
                [],
            )
            .expect("insert legacy drain row");
        }
        let pools = db.list_pools(&_key, &HashMap::new()).expect("list pools");
        let pool = pools.iter().find(|p| p.id == "pool-legacy").unwrap();
        assert_eq!(
            pool.strategy,
            PoolStrategy::Order,
            "旧库中的 drain 策略读入必须归一为 order"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resync_preserves_fallback_and_thinking_and_reenable_restores_disabled_model() {
        let (db, key, dir) = temp_db("policy_preserve");
        let _acc = seed_account(&db, &key, "workbuddy", "wb_pol_1", "WB");
        let (pool_id, _) = db
            .ensure_agent_dedicated_pool(&key, TargetAgentId::Opencode)
            .expect("ensure pool");

        db.set_pool_tool_models(&key, &pool_id, "workbuddy", &["workbuddy/m1".into()])
            .expect("init m1");
        db.set_pool_model_fallback(&pool_id, "workbuddy/m1", Some("workbuddy/m2"))
            .expect("set fallback");
        db.set_pool_model_thinking(&pool_id, "workbuddy/m1", Some("high"))
            .expect("set thinking");

        // 临时取消勾选 m1，再重新勾选回来，策略行应保留降级目标和默认思考档
        db.set_pool_tool_models(&key, &pool_id, "workbuddy", &[])
            .expect("uncheck m1");
        db.set_pool_tool_models(&key, &pool_id, "workbuddy", &["workbuddy/m1".into()])
            .expect("recheck m1");
        let pools_mid = db.list_pools(&key, &HashMap::new()).expect("list mid");
        let pool_mid = pools_mid.iter().find(|p| p.id == pool_id).unwrap();
        let m1_mid = pool_mid
            .model_policies
            .iter()
            .find(|p| p.model_id == "workbuddy/m1")
            .expect("m1 policy preserved");
        assert_eq!(m1_mid.fallback_model_id.as_deref(), Some("workbuddy/m2"));
        assert_eq!(m1_mid.default_thinking.as_deref(), Some("high"));

        // 显式禁用后，批量写（reenable=false）不复活；显式勾选（reenable=true）可恢复启用
        db.toggle_pool_model_enabled(&pool_id, "workbuddy/m1")
            .expect("disable m1");
        db.set_pool_tool_models_with_reenable(
            &key,
            &pool_id,
            "workbuddy",
            &["workbuddy/m1".into()],
            false,
        )
        .expect("batch write preserves disabled");
        let pools_batch = db.list_pools(&key, &HashMap::new()).expect("list batch");
        assert!(
            !pools_batch
                .iter()
                .find(|p| p.id == pool_id)
                .unwrap()
                .model_policies
                .iter()
                .find(|p| p.model_id == "workbuddy/m1")
                .unwrap()
                .enabled
        );

        db.set_pool_tool_models_with_reenable(
            &key,
            &pool_id,
            "workbuddy",
            &["workbuddy/m1".into()],
            true,
        )
        .expect("explicit check reenables");
        let pools_reenabled = db
            .list_pools(&key, &HashMap::new())
            .expect("list reenabled");
        assert!(
            pools_reenabled
                .iter()
                .find(|p| p.id == pool_id)
                .unwrap()
                .model_policies
                .iter()
                .find(|p| p.model_id == "workbuddy/m1")
                .unwrap()
                .enabled
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn upsert_account_auto_joins_existing_pools_for_same_tool() {
        let (db, key, dir) = temp_db("auto_join_pool");
        let _acc1 = seed_account(&db, &key, "workbuddy", "wb_join_1", "WB1");
        let (pool_id, _) = db
            .ensure_agent_dedicated_pool(&key, TargetAgentId::CodexDesktop)
            .expect("ensure pool");
        db.set_pool_tool_models(
            &key,
            &pool_id,
            "workbuddy",
            &["deepseek-v4-pro".into(), "glm-5.3".into()],
        )
        .expect("set models");

        let acc2 = seed_account(&db, &key, "workbuddy", "wb_join_2", "WB2");
        let pools = db.list_pools(&key, &HashMap::new()).expect("list pools");
        let pool = pools.iter().find(|p| p.id == pool_id).unwrap();
        let member2 = pool
            .members
            .iter()
            .find(|m| m.account_id == acc2)
            .expect("新授权的同工具账号应自动加入已配置的号池");
        assert!(member2.enabled);
        assert!(member2
            .supported_models
            .contains(&"workbuddy/deepseek-v4-pro".to_string()));
        assert!(member2
            .supported_models
            .contains(&"workbuddy/glm-5.3".to_string()));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clear_plan_config_models_and_all_scopes_work_atomically() {
        let (db, key, dir) = temp_db("clear-plan-config");
        let trae_1_id = seed_account(&db, &key, "traecn", "u-trae-1", "Trae 主号");
        let trae_2_id = seed_account(&db, &key, "traecn", "u-trae-2", "Trae 备号");
        let _wb_1_id = seed_account(&db, &key, "workbuddy", "u-wb-1", "WB 主号");

        db.ensure_default_plan(&key).expect("seed default plan");
        let pool_id = DEFAULT_PLAN_ID;

        db.set_pool_tool_models(
            &key,
            pool_id,
            "traecn",
            &[
                "traecn/doubao-seed-2.1-pro".to_string(),
                "traecn/deepseek-v3".to_string(),
            ],
        )
        .expect("set trae models");
        db.set_pool_tool_models(&key, pool_id, "workbuddy", &["workbuddy/glm-5".to_string()])
            .expect("set wb models");
        db.update_pool_tool_account_schedule(
            &key,
            pool_id,
            "traecn",
            &[trae_2_id.clone(), trae_1_id.clone()],
            std::slice::from_ref(&trae_2_id),
            Some(PoolStrategy::QuotaFirst),
            Some(false),
            Some(120),
        )
        .expect("customize schedule");

        // 1) scope = "models": 清空所有工具的模型与策略，但保留账号调度配置
        db.clear_plan_config(pool_id, "models")
            .expect("clear models only");
        let pool = db
            .list_pools(&key, &HashMap::new())
            .expect("list pools")
            .into_iter()
            .find(|p| p.id == pool_id)
            .expect("default pool exists");
        assert!(pool.model_policies.is_empty());
        assert!(pool.members.iter().all(|m| m.supported_models.is_empty()));
        assert_eq!(pool.strategy, PoolStrategy::QuotaFirst);
        assert!(!pool.skip_active_client_account);
        assert_eq!(pool.cooldown_seconds, 120);
        let trae_1 = pool
            .members
            .iter()
            .find(|m| m.account_id == trae_1_id)
            .expect("trae 1");
        assert!(!trae_1.enabled);

        // 重新写入模型后测试 scope = "all"
        db.set_pool_tool_models(&key, pool_id, "workbuddy", &["workbuddy/glm-5".to_string()])
            .expect("re-set wb models");
        db.clear_plan_config(pool_id, "all")
            .expect("clear all config");
        let reset_pool = db
            .list_pools(&key, &HashMap::new())
            .expect("list pools after reset")
            .into_iter()
            .find(|p| p.id == pool_id)
            .expect("default pool still exists");
        assert!(reset_pool.model_policies.is_empty());
        assert!(reset_pool
            .members
            .iter()
            .all(|m| m.supported_models.is_empty()));
        assert_eq!(reset_pool.strategy, PoolStrategy::Order);
        assert!(reset_pool.skip_active_client_account);
        assert_eq!(reset_pool.cooldown_seconds, 60);
        assert!(reset_pool.members.iter().all(|m| m.enabled));

        // 非法 scope 应返回校验错误
        assert!(db.clear_plan_config(pool_id, "unknown").is_err());

        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod redaction_tests {
    use super::tests::temp_db;
    use super::*;
    use crate::domain::RoutingAttemptOutcome;

    fn attempt(detail: &str) -> RoutingAttempt {
        RoutingAttempt {
            account_label: "账号 A".into(),
            tool_id: "doubaowork".into(),
            model: "doubao-pro".into(),
            tier: None,
            outcome: RoutingAttemptOutcome::HttpError,
            latency_ms: Some(12),
            detail: detail.to_string(),
        }
    }

    /// 上游错误体常回显请求凭据，落库前必须抹掉（此前只有鉴权失效分支做脱敏）。
    #[test]
    fn storage_redacts_credentials_in_attempt_details() {
        let attempts = vec![attempt(
            r#"上游 HTTP 400（非限流）: {"error":"invalid","echo":{"Authorization":"Bearer sk-abcdefghijklmnopqrst","api_key":"ak-1234567890"}}"#,
        )];
        let json = attempts_json_for_storage(&attempts).expect("serialize");
        assert!(!json.contains("sk-abcdefghijklmnopqrst"), "{json}");
        assert!(!json.contains("ak-1234567890"), "{json}");
        assert!(json.contains("***"), "{json}");
        // 结构本身必须仍然是合法 JSON，且非敏感内容保留
        let back: Vec<RoutingAttempt> = serde_json::from_str(&json).expect("valid json");
        assert_eq!(back.len(), 1);
        assert!(
            back[0].detail.contains("上游 HTTP 400"),
            "{:?}",
            back[0].detail
        );
    }

    #[test]
    fn storage_keeps_plain_details_untouched() {
        let attempts = vec![attempt("HTTP 429 限流，置入 30s 冷却并切换下一账号")];
        let json = attempts_json_for_storage(&attempts).expect("serialize");
        assert!(json.contains("HTTP 429 限流"), "{json}");
        assert!(!json.contains("***"), "{json}");
    }

    #[test]
    fn quota_sort_value_prefers_absolute_remaining_credits_over_percentage() {
        let make_summary = |unit: &str, remaining: f64, total: f64, has_total: bool| {
            crate::domain::AccountSummary {
                id: "acc".to_string(),
                tool_id: "qoder_cn".to_string(),
                label: "acc".to_string(),
                label_key: None,
                label_params: None,
                account_name: None,
                uid_masked: "u***1".to_string(),
                email_masked: None,
                status: crate::domain::AccountStatus::Active,
                is_active_on_client: false,
                has_local_snapshot: false,
                has_api_token: true,
                device_id_masked: None,
                device_type: None,
                latest_quota: Some(crate::domain::QuotaSnapshot {
                    plan_name: None,
                    claim_status: crate::domain::ClaimStatus::Unsupported,
                    buckets: vec![crate::domain::QuotaBucket {
                        key: "main".to_string(),
                        label: "main".to_string(),
                        used: (total - remaining).max(0.0),
                        total,
                        remaining,
                        unit: unit.to_string(),
                        reset_at: None,
                        has_total,
                    }],
                    fetched_at: "2026-12-10T00:00:00Z".to_string(),
                }),
                last_claimed_at: None,
                credential_expires_at: None,
                renewal_mode: None,
                updated_at: "2026-12-10T00:00:00Z".to_string(),
            }
        };

        let large_credit = make_summary("Credits", 200.0, 1000.0, true);
        let small_credit = make_summary("Credits", 50.0, 50.0, true);
        assert!(quota_sort_value(&large_credit) > quota_sort_value(&small_credit));
        assert_eq!(quota_sort_value(&large_credit), 200.0);
        assert_eq!(quota_sort_value(&small_credit), 50.0);

        let balance_only = make_summary("积分", 361.0, 0.0, false);
        assert_eq!(quota_sort_value(&balance_only), 361.0);

        let pct_window = make_summary("%", 80.0, 100.0, true);
        assert_eq!(quota_sort_value(&pct_window), 80.0);
    }

    #[test]
    fn routing_plan_lifecycle_default_protection_and_idempotent_migration() {
        let (db, key, dir) = temp_db("routing-plans");

        // 1) 确保内置默认方案存在且不可删除
        let def = db.ensure_default_plan(&key).expect("ensure default");
        assert_eq!(def, DEFAULT_PLAN_ID);
        assert!(
            db.delete_pool(DEFAULT_PLAN_ID).is_err(),
            "内置默认方案不可删除"
        );

        // 2) 创建空白方案与克隆方案
        let blank = db
            .create_routing_plan(&key, "省钱日常", "低倍率模型", None)
            .expect("create blank plan");
        assert_eq!(blank.name, "省钱日常");

        let cloned = db
            .create_routing_plan(&key, "省钱副本", "", Some(&blank.id))
            .expect("clone plan");
        assert_eq!(cloned.name, "省钱副本");
        assert_ne!(cloned.id, blank.id);

        // 自定义方案可删除
        db.delete_pool(&cloned.id).expect("delete custom plan");
        assert!(!db
            .list_pools(&key, &HashMap::new())
            .expect("list pools")
            .iter()
            .any(|p| p.id == cloned.id));

        // 3) 幂等迁移：重复执行 migrate_dedicated_pools_to_plans 结果稳定且保留默认方案
        db.migrate_dedicated_pools_to_plans(&key)
            .expect("first migration");
        db.migrate_dedicated_pools_to_plans(&key)
            .expect("second migration");
        let after = db.list_pools(&key, &HashMap::new()).expect("list after");
        assert!(after.iter().any(|p| p.id == DEFAULT_PLAN_ID));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_pool_tool_schedule_normalizes_t2_backup_so_primary_wins() {
        let (db, key, dir) = temp_db("normalize_tier");
        let acc1 = tests::seed_account(&db, &key, "workbuddy", "wb_t2", "WB-T2");
        let acc2 = tests::seed_account(&db, &key, "workbuddy", "wb_t1", "WB-T1");

        let pool_id = db.ensure_default_plan(&key).expect("ensure default");
        db.set_pool_tool_models(&key, &pool_id, "workbuddy", &["deepseek-v4".into()])
            .expect("set models");

        // 模拟历史数据：acc1 为 t2_backup，acc2 为 t1_primary
        db.conn()
            .execute(
                "UPDATE pool_members SET tier = 't2_backup' WHERE pool_id = ?1 AND account_id = ?2",
                params![pool_id, acc1],
            )
            .expect("mark acc1 t2_backup");
        db.conn()
            .execute(
                "UPDATE pool_members SET tier = 't1_primary' WHERE pool_id = ?1 AND account_id = ?2",
                params![pool_id, acc2],
            )
            .expect("mark acc2 t1_primary");

        // 把 acc1 排到首位（设为「主号」）
        db.update_pool_tool_account_schedule(
            &key,
            &pool_id,
            "workbuddy",
            &[acc1.clone(), acc2.clone()],
            &[acc1.clone(), acc2.clone()],
            Some(PoolStrategy::Order),
            Some(false),
            Some(60),
        )
        .expect("update schedule");

        let pools = db.list_pools(&key, &HashMap::new()).expect("list pools");
        let pool = pools.iter().find(|p| p.id == pool_id).unwrap();
        let m1 = pool.members.iter().find(|m| m.account_id == acc1).unwrap();
        let m2 = pool.members.iter().find(|m| m.account_id == acc2).unwrap();
        assert_eq!(m1.tier, MemberTier::T1Primary);
        assert_eq!(m2.tier, MemberTier::T1Primary);

        let plan = crate::gateway::scheduler::select_candidates_for_request(
            pool,
            "workbuddy/deepseek-v4",
            None,
            &HashMap::new(),
            &HashMap::new(),
            1_766_300_000_000,
        );
        assert_eq!(plan.candidates[0].account_id, acc1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
