use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

use super::agent_id::{AgentId, TargetAgentId};

/// 实时探测得到的 `标准模型 ID -> 上游真实 wire ID` 注册表。
///
/// 背景：上游真实模型 ID 往往是大小写敏感的（如 `DeepSeek-V4-Pro`），
/// 而网关内部以归一化后的标准 ID（`deepseek-v4-pro`）做调度。
/// 静态映射表只覆盖已知模型，静态目录之外的实时模型一旦被归一化，
/// 还原出来的 wire ID 就与上游不一致 —— 请求会被上游拒绝或静默降级。
///
/// 这里用进程内注册表承接实时探测结果：探测成功即登记，
/// 网关解析 wire ID 时「静态表优先、未命中再查注册表」。
static LIVE_WIRE_IDS: RwLock<Option<HashMap<(String, String), String>>> = RwLock::new(None);
/// 实时/本地/预设探测得到的 `(tool_id, canonical_model_id) -> (context_window, max_output_tokens, is_authoritative)`。
/// `is_authoritative = true` 表示来自真实探测、本机读取或人工填写（`"live" | "client" | "manual"`），
/// 不允许被非权威的 `"preset"` 条目覆盖。
type ModelLimitEntry = (Option<u64>, Option<u64>, bool);
type LiveModelLimits = HashMap<(String, String), ModelLimitEntry>;

static LIVE_MODEL_LIMITS: RwLock<Option<LiveModelLimits>> = RwLock::new(None);
/// 实时探测得到的 `(tool_id, canonical_model_id) -> upstream_model_name`（如 Trae `model_detail_list[].model_name`）。
static LIVE_UPSTREAM_MODEL_NAMES: RwLock<Option<HashMap<(String, String), String>>> =
    RwLock::new(None);
type LiveReasoningLevels = HashMap<(String, String), Vec<String>>;
/// 实时探测得到的 `(tool_id, canonical_model_id) -> 上游思考档位`（Trae / 豆包）。
static LIVE_REASONING_LEVELS: RwLock<Option<LiveReasoningLevels>> = RwLock::new(None);
/// 实时探测得到的 `(tool_id, canonical_model_id) -> 上游思考档位对应的实际取值`，
/// 与 `LIVE_REASONING_LEVELS` 同序（目前仅豆包按 `level` 值发送）。
static LIVE_REASONING_LEVEL_IDS: RwLock<Option<LiveReasoningLevels>> = RwLock::new(None);

/// 拆分模型 ID 末尾的上下文档位后缀（目前仅识别 `@max`，如 `"qwen4-max@max"` -> `("qwen4-max", Some("max"))`）。
/// 保留其他含 `@` 的第三方/版本化模型 ID（如 Vertex AI `claude-3-5-sonnet-v2@20241022`）不被误截断。
pub fn split_model_tier_suffix(bare_model_id: &str) -> (&str, Option<&str>) {
    let trimmed = bare_model_id.trim();
    if let Some((base, tier)) = trimmed.rsplit_once('@') {
        if !base.is_empty() && tier.eq_ignore_ascii_case("max") {
            return (base, Some(tier));
        }
    }
    (trimmed, None)
}

#[derive(Debug, Clone, Default)]
pub struct TraeRouteMeta {
    pub config_name: String,
    pub model_name: Option<String>,
    pub is_max: bool,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    /// 模型声明的上游思考档位（light/medium/high/extra_high/max）；空表示不发送。
    pub reasoning_levels: Vec<String>,
}

/// 工具 ID 别名归一：注册与查询使用同一套 key 规则。
fn wire_registry_tool_key(tool_id: &str) -> &str {
    crate::providers::canonical_id(tool_id)
}

/// 登记一次实时探测/本机读取/人工维护得到的模型 wire ID（排除纯静态兜底 `"catalog"` 与预设 `"preset"`），
/// 并同步登记可用的上下文/输出上限供 `compute_agent_exposed_models` 与 Agent 写入使用。
pub fn register_live_wire_ids(tool_id: &str, models: &[UpstreamModelOption]) {
    let key = wire_registry_tool_key(tool_id).to_string();
    {
        let mut guard = match LIVE_WIRE_IDS.write() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let map = guard.get_or_insert_with(HashMap::new);
        for model in models {
            if !matches!(model.source.as_str(), "live" | "client" | "manual") {
                continue;
            }
            let wire = model.vendor_wire_id.trim();
            if wire.is_empty() {
                continue;
            }
            map.insert((key.clone(), model.id.clone()), wire.to_string());
        }
    }
    let mut limits_guard = match LIVE_MODEL_LIMITS.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let limits_map = limits_guard.get_or_insert_with(HashMap::new);
    for model in models {
        let is_authoritative = matches!(model.source.as_str(), "live" | "client" | "manual");
        let is_preset = model.source == "preset";
        if !is_authoritative && !is_preset {
            continue;
        }
        if model.context_window.is_none() && model.max_output_tokens.is_none() {
            continue;
        }
        let k = (key.clone(), model.id.clone());
        if !is_authoritative
            && limits_map
                .get(&k)
                .is_some_and(|(_, _, existing_auth)| *existing_auth)
        {
            continue;
        }
        limits_map.insert(
            k,
            (
                model.context_window,
                model.max_output_tokens,
                is_authoritative,
            ),
        );
    }
    let mut names_guard = match LIVE_UPSTREAM_MODEL_NAMES.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let names_map = names_guard.get_or_insert_with(HashMap::new);
    for model in models {
        if !matches!(model.source.as_str(), "live" | "client" | "manual") {
            continue;
        }
        if let Some(name) = model
            .upstream_model_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            names_map.insert(
                (key.clone(), model.id.to_ascii_lowercase()),
                name.to_string(),
            );
        }
    }
    let mut levels_guard = match LIVE_REASONING_LEVELS.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let levels_map = levels_guard.get_or_insert_with(HashMap::new);
    let mut ids_guard = match LIVE_REASONING_LEVEL_IDS.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let ids_map = ids_guard.get_or_insert_with(HashMap::new);
    for model in models {
        if !matches!(model.source.as_str(), "live" | "client" | "manual") {
            continue;
        }
        // 空档位不覆盖已有非空值：静态回退/旧快照不得抹掉真实探测到的档位。
        if model.reasoning_levels.is_empty() {
            continue;
        }
        let canonical = model.id.to_ascii_lowercase();
        let wire = model.vendor_wire_id.trim().to_ascii_lowercase();
        let mut keys = vec![canonical.clone()];
        // 豆包网关用的是 vendor wire id（model_item_key），必须同时可按它查到档位。
        if !wire.is_empty() && wire != canonical {
            keys.push(wire);
        }
        for k in keys {
            levels_map.insert((key.clone(), k.clone()), model.reasoning_levels.clone());
            // ids 与档位成对：无 ids 时移除旧值，避免用旧 ids 错配新档位。
            if model.reasoning_level_ids.is_empty() {
                ids_map.remove(&(key.clone(), k));
            } else {
                ids_map.insert((key.clone(), k), model.reasoning_level_ids.clone());
            }
        }
    }
}

/// 解析 Trae 上游请求路由元信息（基础 `config_name`、`__dev`/`__max` `model_name` 与上下文窗口上限）。
pub fn resolve_trae_route_meta(tool_id: &str, bare_model_id: &str) -> TraeRouteMeta {
    let key = wire_registry_tool_key(tool_id).to_string();
    let trimmed = bare_model_id.trim();
    let (base_id, tier) = split_model_tier_suffix(trimmed);
    let is_max = tier.is_some_and(|t| t.eq_ignore_ascii_case("max"));
    let config_name = resolve_vendor_wire_model_id(tool_id, base_id);
    let lookup_id = trimmed.to_ascii_lowercase();
    let registered_name = LIVE_UPSTREAM_MODEL_NAMES.read().ok().and_then(|guard| {
        guard
            .as_ref()
            .and_then(|map| map.get(&(key, lookup_id)).cloned())
    });
    let model_name = registered_name.or_else(|| {
        if is_max && !config_name.is_empty() {
            Some(format!("{config_name}__max"))
        } else {
            None
        }
    });
    let (context_window, max_output_tokens) = resolve_model_limits(Some(tool_id), trimmed);
    let reasoning_levels = live_reasoning_levels(tool_id, trimmed).unwrap_or_default();
    TraeRouteMeta {
        config_name,
        model_name,
        is_max,
        context_window,
        max_output_tokens,
        reasoning_levels,
    }
}

/// 查询指定工具下某模型的实际上下文窗口与最大输出上限（优先实时/人工登记，缺失字段用 models.dev 兜底，并防输出>上下文倒挂）。
pub fn resolve_model_limits(
    tool_id: Option<&str>,
    canonical_model_id: &str,
) -> (Option<u64>, Option<u64>) {
    let cid = canonical_model_id.trim().to_ascii_lowercase();
    let mut ctx: Option<u64> = None;
    let mut out: Option<u64> = None;
    if let Some(tid) = tool_id {
        let key = wire_registry_tool_key(tid).to_string();
        if let Ok(guard) = LIVE_MODEL_LIMITS.read() {
            if let Some(map) = guard.as_ref() {
                if let Some(&(c, o, _)) = map.get(&(key, cid.clone())) {
                    ctx = c.filter(|&n| n > 0);
                    out = o.filter(|&n| n > 0);
                }
            }
        }
    }
    let (base_cid, tier_suffix) = split_model_tier_suffix(&cid);
    let lookup_meta_id = if tier_suffix.is_none() {
        cid.as_str()
    } else {
        base_cid
    };
    if let Some(meta) = crate::domain::model_meta::lookup(lookup_meta_id) {
        if tier_suffix.is_none() && ctx.is_none() && meta.context > 0 {
            ctx = Some(meta.context);
        }
        if out.is_none() && (tier_suffix.is_none() || ctx.is_some()) {
            out = meta.output.filter(|&n| n > 0);
        }
    }
    if let (Some(c), Some(o)) = (ctx, out) {
        if o > c {
            out = None;
        }
    }
    (ctx, out)
}

/// 查询实时探测登记的 wire ID（不存在则返回 `None`）。
pub fn live_wire_model_id(tool_id: &str, canonical_model_id: &str) -> Option<String> {
    let key = wire_registry_tool_key(tool_id).to_string();
    let guard = LIVE_WIRE_IDS.read().ok()?;
    let map = guard.as_ref()?;
    map.get(&(key, canonical_model_id.to_string())).cloned()
}

/// 查询实时探测登记的模型思考档位（不存在则返回 `None`）。
pub fn live_reasoning_levels(tool_id: &str, canonical_model_id: &str) -> Option<Vec<String>> {
    let key = wire_registry_tool_key(tool_id).to_string();
    let guard = LIVE_REASONING_LEVELS.read().ok()?;
    let map = guard.as_ref()?;
    map.get(&(key, canonical_model_id.trim().to_ascii_lowercase()))
        .cloned()
}

/// 查询实时探测登记的思考档位实际取值（与 `live_reasoning_levels` 同序，不存在则返回 `None`）。
pub fn live_reasoning_level_ids(tool_id: &str, canonical_model_id: &str) -> Option<Vec<String>> {
    let key = wire_registry_tool_key(tool_id).to_string();
    let guard = LIVE_REASONING_LEVEL_IDS.read().ok()?;
    let map = guard.as_ref()?;
    map.get(&(key, canonical_model_id.trim().to_ascii_lowercase()))
        .cloned()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PoolStrategy {
    QuotaFirst,
    Drain,
    Order,
    RoundRobin,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AffinityMode {
    AutoCache,
    Session,
    Turn,
    Off,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamChannel {
    RustNative,
    OpencodeBridge,
    ApiKey,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentBindingStatus {
    Bound,
    Drifted,
    Unbound,
    NeedsRestart,
    /// 已绑定方案，但方案当前没有任何可用模型（暴露集合为空）。
    ///
    /// 这种状态下后端会主动还原 Agent 原始配置、但保留绑定关系，等方案重新启用模型后
    /// 自动接回。它不是「配置漂移」：配置文件被抹掉是**我们自己**做的，不该提示用户
    /// 去「修复漂移」（修复也修不了，反而会写入非法空模型列表）。
    PausedEmptyPlan,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum WireProtocolKind {
    OpenaiChat,
    AnthropicMessages,
    OpenaiResponses,
}

impl WireProtocolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenaiChat => "openai_chat",
            Self::AnthropicMessages => "anthropic_messages",
            Self::OpenaiResponses => "openai_responses",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "anthropic_messages" => Self::AnthropicMessages,
            "openai_responses" => Self::OpenaiResponses,
            _ => Self::OpenaiChat,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CodeArtsAuthMode {
    ClientReadonly,
    IsolatedOauth,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemberTier {
    #[serde(rename = "t1_primary")]
    T1Primary,
    #[serde(rename = "t2_backup")]
    T2Backup,
    #[serde(rename = "t3_fallback")]
    T3Fallback,
}

impl MemberTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::T1Primary => "t1_primary",
            Self::T2Backup => "t2_backup",
            Self::T3Fallback => "t3_fallback",
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            Self::T1Primary => 1,
            Self::T2Backup => 2,
            Self::T3Fallback => 3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolModelPolicy {
    pub model_id: String,
    pub enabled: bool,
    pub fallback_model_id: Option<String>,
    pub claude_alias_id: Option<String>,
    /// 池子级默认思考档；`None` 表示跟随客户端。
    /// 取值：off / auto / minimal / low / medium / high / xhigh / max
    #[serde(default)]
    pub default_thinking: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolMember {
    pub id: String,
    pub account_id: String,
    pub tool_id: String,
    pub label: String,
    pub uid_masked: String,
    pub supported_models: Vec<String>,
    pub tier: MemberTier,
    pub channel: UpstreamChannel,
    pub enabled: bool,
    pub priority: usize,
    pub quota_percent: u8,
    pub quota_text: String,
    /// 同工具内可比的排序值：有可信总量时=剩余百分比，否则=绝对剩余。
    /// 余额型额度（如 LobsterAI 跨池积分）没有总量，只按百分比排序会全部并列。
    #[serde(default)]
    pub quota_sort_value: f64,
    pub cooldown_until_ms: Option<i64>,
    pub is_active_on_client: Option<bool>,
    pub account_status: Option<String>,
    pub code_arts_mode: Option<CodeArtsAuthMode>,
    pub last_latency_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountPool {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub scene_tag: String,
    pub enabled: bool,
    pub strategy: PoolStrategy,
    pub affinity_mode: AffinityMode,
    pub skip_active_client_account: bool,
    pub cooldown_seconds: u64,
    #[serde(rename = "autoRefreshOn401")]
    pub auto_refresh_on_401: bool,
    pub fallback_api_key_enabled: bool,
    pub model_policies: Vec<PoolModelPolicy>,
    pub members: Vec<PoolMember>,
    pub today_requests: u64,
    pub today_failovers: u64,
    pub cache_hit_rate: u8,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AgentBindingOptions {
    pub claude_isolated_twin: Option<bool>,
    pub codex_preserve_table: Option<bool>,
    pub dsh_dual_creds_written: Option<bool>,
    pub opencode_schema_version: Option<String>,
    /// 写入配置时记录当时仍在运行的进程 PID，用于在用户手动关闭/重启后自动消除「待重启生效」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_restart_pids: Option<Vec<u32>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentBinding {
    pub agent_id: crate::domain::AgentId,
    pub name: String,
    pub subtitle: String,
    pub protocol: WireProtocolKind,
    pub config_path: String,
    pub installed: bool,
    /// 目标应用当前是否在运行（用于 UI 显示「启动 / 重启」）
    pub running: bool,
    pub version: String,
    pub status: AgentBindingStatus,
    pub mounted_pool_ids: Vec<String>,
    pub default_model_key: Option<String>,
    pub drift_reason: Option<String>,
    pub proxy_warning: Option<String>,
    pub restart_hint: Option<String>,
    pub last_hit_at: Option<String>,
    pub options: AgentBindingOptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_token: Option<String>,
    /// 网关地址/端口变化后是否需要重启该客户端才能生效。
    /// 桌面客户端会缓存配置；CLI/声明式入口通常按请求读取，无需重启。
    #[serde(default)]
    pub requires_restart_on_gateway_change: bool,
    pub before_snippet: String,
    pub after_snippet: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentExposedModel {
    pub key: String,
    pub pool_id: String,
    pub pool_name: String,
    pub model_id: String,
    pub display_name: String,
    pub wire_model_id: String,
    pub is_claude_disguised: bool,
    pub account_count: usize,
    pub healthy_account_count: usize,
    pub tier_summary: String,
    pub is_default: bool,
    pub collision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// 该模型当前挂载的上游是否支持请求级思考控制。
    #[serde(default)]
    pub supports_reasoning: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum RoutingAttemptOutcome {
    #[serde(rename = "ok")]
    Ok,
    #[serde(rename = "429_cooldown")]
    Cooldown429,
    #[serde(rename = "401_refreshed")]
    Refreshed401,
    #[serde(rename = "auth_expired")]
    AuthExpired,
    #[serde(rename = "skipped_active")]
    SkippedActive,
    #[serde(rename = "skipped_incompatible")]
    SkippedIncompatible,
    /// 上游返回了既非 429、也非鉴权失效的真实错误（HTTP 4xx/5xx）、请求未到达，
    /// 或这一轮被上游中断（HTTP 200 + 错误帧 / 传输层中断）而没能正常完成。
    ///
    /// 此前这类失败被错误地贴上 `Cooldown429` 标签，掩盖了诸如「端点 404 / 协议不匹配」
    /// 的真实原因，排查时被误导为限流；流式中断则一度被乐观记成 `ok`，与 failed 的
    /// 轨迹自相矛盾。现单独成类，detail 里保留真实状态码与响应片段。
    #[serde(rename = "http_error")]
    HttpError,
    /// 空回合自动追问：同一账号在首轮「只思考、没作答」后追加的一次上游请求。
    /// 它不是故障转移，不计入 Failover 判定；detail 标明追问结果。
    #[serde(rename = "follow_up")]
    FollowUp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingAttempt {
    pub account_label: String,
    pub tool_id: String,
    pub model: String,
    pub tier: Option<MemberTier>,
    pub outcome: RoutingAttemptOutcome,
    pub latency_ms: Option<u64>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RoutingTraceStatus {
    Success,
    FailoverSuccess,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    Measured,
    Estimated,
    #[default]
    Unmeasured,
}

impl UsageSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Estimated => "estimated",
            Self::Unmeasured => "unmeasured",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "measured" => Self::Measured,
            "estimated" => Self::Estimated,
            _ => Self::Unmeasured,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiModelPriceEntry {
    pub input_per_1m: f64,
    pub output_per_1m: f64,
    #[serde(default)]
    pub cache_read_per_1m: Option<f64>,
    #[serde(default = "default_price_currency")]
    pub currency: String,
}

fn default_price_currency() -> String {
    "USD".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingTraceItem {
    pub id: String,
    pub timestamp: String,
    /// 开放的 Agent 标识（内置与外部入口插件均可记录，不再被折叠成内置枚举）。
    pub agent_id: AgentId,
    pub pool_id: String,
    pub pool_name: String,
    pub incoming_protocol: WireProtocolKind,
    pub upstream_protocol: WireProtocolKind,
    pub requested_model: String,
    pub final_account_label: String,
    #[serde(default)]
    pub final_account_id: String,
    pub final_tool_id: String,
    pub final_model: String,
    pub status: RoutingTraceStatus,
    pub cache_affinity_hit: bool,
    pub ttft_ms: u64,
    pub total_tokens: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub usage_source: UsageSource,
    /// 上游是否返回过缓存分项（不暴露给前端，仅用于用量账本统计口径）。
    #[serde(default, skip_serializing)]
    pub cache_reported: bool,
    /// 上游是否明确表示不统计提示缓存（不暴露给前端，仅用于用量账本口径）。
    #[serde(default, skip_serializing)]
    pub cache_unknown: bool,
    /// 是否为路由演练（模拟）生成的轨迹：仅作展示，不计入用量账本与历史回填。
    #[serde(default)]
    pub simulated: bool,
    pub attempts: Vec<RoutingAttempt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GatewayRuntimeState {
    pub running: bool,
    pub host: String,
    pub port: u16,
    pub bridge_runtime: String,
    pub bridge_version: String,
    pub global_proxy_detected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContextWindowTier {
    pub key: String,
    pub label: String,
    pub tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamModelOption {
    /// 跨工具统一归一化后的标准模型 ID（例如 "deepseek-v4-pro", "glm-5.3"）
    pub id: String,
    /// 人类可读的标准展示名（例如 "DeepSeek-V4-Pro", "GLM-5.3"）
    pub display_name: String,
    /// 该上游工具实际发请求时使用的底层模型 ID（例如 Qoder CN 为 "dmodel", Trae CN 为 "DeepSeek-V4-Pro"）
    pub vendor_wire_id: String,
    /// 上游明细中的精确模型名（例如 Trae `model_detail_list[].model_name` 里的 `DeepSeek-V4.1-Flash__max`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_model_name: Option<String>,
    /// 积分消耗倍率（如 Some(0.5), Some(0.0)），未知时为 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_multiplier: Option<f64>,
    /// 是否为 0 积分免费模型
    #[serde(default)]
    pub is_free: bool,
    /// 上下文窗口（tokens）；未知为 None（不猜）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// 单次最大输出 tokens；未知为 None
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// 多档位上下文窗口（如 Trae `dev`/`max`）；仅当存在多个档位时填充
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_window_tiers: Vec<ContextWindowTier>,
    /// 上下文窗口来源（`"live"` / `"manual"` / `"preset"` / `"meta"`）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_source: Option<String>,
    /// Trae 模型声明的思考档位（上游拼写 light/medium/high/extra_high/max）；空表示未声明。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_levels: Vec<String>,
    /// 上游推理档位对应的实际取值（与 `reasoning_levels` 同序；数字或字符串文本）。
    /// 仅用于需要按 level 值发送的上游（如豆包），空表示未采集。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_level_ids: Vec<String>,
    /// 模型家族分类（"DeepSeek" | "GLM" | "Kimi" | "Qwen" | "MiniMax" | "Doubao" | "Hunyuan" | "Step" | "MiMo" | "Pangu" | "Claude" | "GPT" | "Other"）
    pub family: String,
    /// 数据来源（"live" 表示实时接口探测，"catalog" 表示真实协议目录兜底）
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpstreamAccountCandidate {
    pub account_id: String,
    pub tool_id: String,
    pub label: String,
    pub uid_masked: String,
    pub channel: UpstreamChannel,
    pub default_models: Vec<String>,
    #[serde(default)]
    pub model_options: Vec<UpstreamModelOption>,
    pub default_tier: MemberTier,
    pub quota_percent: u8,
    pub quota_text: String,
    /// 结构化额度文案：前端优先按 key + params 渲染，`quota_text` 仅作旧前端回退。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_text_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_text_params: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub quota_sort_value: f64,
    pub is_active_on_client: Option<bool>,
    pub account_status: String,
    pub code_arts_mode: Option<CodeArtsAuthMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePoolMemberInput {
    pub account_id: String,
    pub supported_models: Vec<String>,
    pub tier: MemberTier,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePoolInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub description: String,
    pub scene_tag: String,
    pub strategy: PoolStrategy,
    pub affinity_mode: AffinityMode,
    pub skip_active_client_account: bool,
    pub cooldown_seconds: u64,
    #[serde(rename = "autoRefreshOn401")]
    pub auto_refresh_on_401: bool,
    pub fallback_api_key_enabled: bool,
    pub members: Vec<CreatePoolMemberInput>,
    pub enabled_model_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePoolPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub strategy: Option<PoolStrategy>,
    pub affinity_mode: Option<AffinityMode>,
    pub skip_active_client_account: Option<bool>,
    pub cooldown_seconds: Option<u64>,
    #[serde(rename = "autoRefreshOn401")]
    pub auto_refresh_on_401: Option<bool>,
    pub fallback_api_key_enabled: Option<bool>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SimulationFailureMode {
    #[serde(rename = "none")]
    None,
    #[serde(rename = "429_first")]
    First429,
    #[serde(rename = "401_refresh")]
    Refresh401,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPoolSimulationInput {
    /// 开放 Agent 标识（含 claude_code / minimax_code 与外部入口插件）。
    pub agent_id: AgentId,
    pub pool_id: String,
    pub model_id: String,
    pub prompt: String,
    pub failure_mode: SimulationFailureMode,
    pub session_key: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPoolSimulationResult {
    pub trace: RoutingTraceItem,
    pub cooled_member_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PoolWorkspaceState {
    pub gateway: GatewayRuntimeState,
    pub pools: Vec<AccountPool>,
    pub candidates: Vec<UpstreamAccountCandidate>,
    pub agent_bindings: Vec<AgentBinding>,
    pub traces: Vec<RoutingTraceItem>,
    /// toolId -> 后端权威显示名（[`tool_display_name`]）。
    ///
    /// 前端展示「暴露给客户端的模型」时必须用这份名字：对外模型 ID 的 API 厂商前缀
    /// 与 `/v1/models` 的 `display_name` 都由后端生成，界面再按 i18n 词典另起一套名字，
    /// 会出现「界面里看到的厂商名 ≠ 客户端下拉里看到的厂商名」。
    #[serde(default)]
    pub tool_display_names: std::collections::BTreeMap<String, String>,
}

pub fn split_scoped_model_id(raw: &str) -> (Option<&str>, &str) {
    if let Some((prefix, rest)) = raw.trim().split_once('/') {
        if crate::plugins::registry::is_registered_egress_id(prefix) && !rest.trim().is_empty() {
            return (Some(prefix), rest.trim());
        }
    }
    (None, raw.trim())
}

pub fn format_scoped_model_id(tool_id: &str, model_id: &str) -> String {
    let (_, bare) = split_scoped_model_id(model_id);
    format!("{tool_id}/{bare}")
}

/// Hermes Agent 配置里模型键的别名分隔符。
///
/// Hermes 桌面端渲染模型名时只保留最后一个 `/` 之后的片段（其前端 `ri()`），
/// `workbuddy/deepseek-v4.1-flash` 会显示成 `DeepSeek V4.1 Flash`，不同订阅下的同名模型
/// 完全无法区分。写入 Hermes 配置时把 wire ID 中的 `/` 编码为该分隔符，让显示名保留订阅
/// 前缀；网关解析模型时再还原。
pub const HERMES_MODEL_ALIAS_SEPARATOR: &str = "::";

/// 把对外 wire 模型 ID 编码为 Hermes 配置里使用的模型键。
///
/// 仅当 ID 含 `/` 且本身不含分隔符时编码，否则原样返回（原样 ID 仍可被网关精确解析）。
pub fn encode_hermes_model_key(wire_model_id: &str) -> String {
    if wire_model_id.contains('/') && !wire_model_id.contains(HERMES_MODEL_ALIAS_SEPARATOR) {
        wire_model_id.replace('/', HERMES_MODEL_ALIAS_SEPARATOR)
    } else {
        wire_model_id.to_string()
    }
}

/// 把 Hermes 配置里的模型键还原为对外 wire 模型 ID；不含分隔符时返回 `None`。
pub fn decode_hermes_model_key(raw: &str) -> Option<String> {
    raw.contains(HERMES_MODEL_ALIAS_SEPARATOR)
        .then(|| raw.replace(HERMES_MODEL_ALIAS_SEPARATOR, "/"))
}

pub fn tool_short_display_name(tool_id: &str) -> &'static str {
    if let Some(provider) = crate::providers::find(tool_id) {
        return provider.short_name;
    }
    match tool_id {
        "custom_api_key" => "Standard API",
        _ => "Subscription tool",
    }
}

/// 动态解析工具/API 厂商展示名（内置表优先，其次查询 PluginRegistry 全局名称映射）。
pub fn tool_display_name(tool_id: &str) -> String {
    if let Some(provider) = crate::providers::find(tool_id) {
        return provider.display_name.to_string();
    }
    match tool_id {
        "custom_api_key" => "Standard API".to_string(),
        _ => crate::plugins::registry::global_plugin_display_name(tool_id)
            .unwrap_or_else(|| tool_id.to_string()),
    }
}

/// 收集前端展示暴露模型所需的 `toolId -> 显示名` 映射（全部经 [`tool_display_name`] 解析）。
///
/// 覆盖内置厂商（规范 id + 历史别名）、号池成员与模型策略里出现的 scoped tool id、
/// 以及候选账号的 tool id。外部插件与 API 厂商走注册表解析；注册表未发布时回退原始 id，
/// 与后端生成对外模型 ID 时用的是同一条解析路径，因此两端名字不会漂移。
pub fn collect_tool_display_names(
    pools: &[AccountPool],
    candidates: &[UpstreamAccountCandidate],
) -> std::collections::BTreeMap<String, String> {
    let mut ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    ids.insert("custom_api_key".to_string());
    for provider in crate::providers::all() {
        ids.insert(provider.id.to_string());
        for alias in provider.aliases {
            ids.insert((*alias).to_string());
        }
    }
    for pool in pools {
        for member in &pool.members {
            ids.insert(member.tool_id.clone());
        }
        for policy in &pool.model_policies {
            if let Some(tid) = split_scoped_model_id(&policy.model_id).0 {
                ids.insert(tid.to_string());
            }
        }
    }
    for candidate in candidates {
        ids.insert(candidate.tool_id.clone());
    }
    ids.into_iter()
        .map(|id| {
            let name = tool_display_name(&id);
            (id, name)
        })
        .collect()
}

pub fn is_anthropic_model_name(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    [
        "claude",
        "sonnet",
        "opus",
        "haiku",
        "fable",
        "mythos",
        "anthropic",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

pub fn build_claude_model_alias(pool_slug: &str, model_id: &str) -> String {
    let (scoped_tid, bare) = split_scoped_model_id(model_id);
    if is_anthropic_model_name(bare) && scoped_tid.is_none() {
        return bare.to_string();
    }
    let seed = format!("{pool_slug}/{model_id}");
    let mut hash: u32 = 2166136261;
    for b in seed.as_bytes() {
        hash ^= *b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    format!("mythos-qwitch-{hash:06x}")[..20].to_string()
}

pub fn default_channel_for_tool(tool_id: &str) -> UpstreamChannel {
    if crate::domain::is_api_provider_tool_id(tool_id) {
        return UpstreamChannel::ApiKey;
    }
    if let Some(provider) = crate::providers::find(tool_id) {
        return provider.channel;
    }
    match tool_id {
        "custom_api_key" => UpstreamChannel::ApiKey,
        _ => UpstreamChannel::OpencodeBridge,
    }
}

struct CanonicalModelSpec {
    canonical_id: &'static str,
    display_name: &'static str,
    family: &'static str,
}

const CANONICAL_MODEL_SPECS: &[CanonicalModelSpec] = &[
    CanonicalModelSpec {
        canonical_id: "deepseek-v4-pro",
        display_name: "DeepSeek-V4-Pro",
        family: "DeepSeek",
    },
    CanonicalModelSpec {
        canonical_id: "deepseek-v4.1-flash",
        display_name: "DeepSeek-V4.1-Flash",
        family: "DeepSeek",
    },
    CanonicalModelSpec {
        canonical_id: "glm-5.3",
        display_name: "GLM-5.3",
        family: "GLM",
    },
    CanonicalModelSpec {
        canonical_id: "glm-5.3-flash",
        display_name: "GLM-5.3-Flash",
        family: "GLM",
    },
    CanonicalModelSpec {
        canonical_id: "glm-5.2",
        display_name: "GLM-5.2",
        family: "GLM",
    },
    CanonicalModelSpec {
        canonical_id: "kimi-k3.1-pro",
        display_name: "Kimi-K3.1-Pro",
        family: "Kimi",
    },
    CanonicalModelSpec {
        canonical_id: "kimi-k3",
        display_name: "Kimi-K3",
        family: "Kimi",
    },
    CanonicalModelSpec {
        canonical_id: "kimi-k2.8-preview",
        display_name: "Kimi-K2.8-Preview",
        family: "Kimi",
    },
    CanonicalModelSpec {
        canonical_id: "kimi-k2.7-code",
        display_name: "Kimi-K2.7-Code",
        family: "Kimi",
    },
    CanonicalModelSpec {
        canonical_id: "minimax-m3.1-flash",
        display_name: "MiniMax-M3.1-Flash",
        family: "MiniMax",
    },
    CanonicalModelSpec {
        canonical_id: "minimax-m3",
        display_name: "MiniMax-M3",
        family: "MiniMax",
    },
    CanonicalModelSpec {
        canonical_id: "minimax-m2.7",
        display_name: "MiniMax-M2.7",
        family: "MiniMax",
    },
    CanonicalModelSpec {
        canonical_id: "minimax-m2.7-highspeed",
        display_name: "MiniMax-M2.7-Highspeed",
        family: "MiniMax",
    },
    CanonicalModelSpec {
        canonical_id: "qwen4-max",
        display_name: "Qwen4-Max",
        family: "Qwen",
    },
    CanonicalModelSpec {
        canonical_id: "qwen3.8-max",
        display_name: "Qwen3.8-Max",
        family: "Qwen",
    },
    CanonicalModelSpec {
        canonical_id: "qwen3.8-flash",
        display_name: "Qwen3.8-Flash",
        family: "Qwen",
    },
    CanonicalModelSpec {
        canonical_id: "step-5-preview",
        display_name: "Step-5-Preview",
        family: "Step",
    },
    CanonicalModelSpec {
        canonical_id: "mimo-v2.6-pro",
        display_name: "MiMo-V2.6-Pro",
        family: "MiMo",
    },
    CanonicalModelSpec {
        canonical_id: "mimo-v2.6-flash",
        display_name: "MiMo-V2.6-Flash",
        family: "MiMo",
    },
    CanonicalModelSpec {
        canonical_id: "hy4flash-free",
        display_name: "Hy4-Flash-Free",
        family: "Hunyuan",
    },
    CanonicalModelSpec {
        canonical_id: "hy4std",
        display_name: "Hy4",
        family: "Hunyuan",
    },
    CanonicalModelSpec {
        canonical_id: "hy4flash",
        display_name: "Hy4-Flash",
        family: "Hunyuan",
    },
    CanonicalModelSpec {
        canonical_id: "space-bunny",
        display_name: "Space-Bunny",
        family: "Hunyuan",
    },
    CanonicalModelSpec {
        canonical_id: "doubao-seed-2.1-pro",
        display_name: "Doubao-Seed-2.1-Pro",
        family: "Doubao",
    },
    CanonicalModelSpec {
        canonical_id: "doubao-seed-2.1-turbo",
        display_name: "Doubao-Seed-2.1-Turbo",
        family: "Doubao",
    },
    CanonicalModelSpec {
        canonical_id: "doubao-seed-code",
        display_name: "Doubao-Seed-Code",
        family: "Doubao",
    },
    CanonicalModelSpec {
        canonical_id: "openpangu-coder-pro",
        display_name: "openPangu-Coder-Pro",
        family: "Pangu",
    },
    CanonicalModelSpec {
        canonical_id: "fast",
        display_name: "Fast",
        family: "Other",
    },
    CanonicalModelSpec {
        canonical_id: "auto",
        display_name: "Auto",
        family: "Other",
    },
];

/// 是否为归一化标准模型 ID（供各厂商 wire 映射复用）。
pub(crate) fn is_canonical_model_id(model_id: &str) -> bool {
    CANONICAL_MODEL_SPECS
        .iter()
        .any(|s| s.canonical_id == model_id)
}

/// 工具层原始模型 ID / Qoder 槽位 Key -> 跨工具标准 Canonical ID 的对齐表
fn map_raw_to_canonical_id(
    tool_id: &str,
    raw_id: &str,
    raw_display_name: Option<&str>,
) -> Option<&'static str> {
    let trimmed = raw_id.trim();
    let lower = trimmed.to_ascii_lowercase();
    let display_lower = raw_display_name.unwrap_or("").trim().to_ascii_lowercase();

    // 1. Qoder CN 专有底层槽位 key 映射
    if tool_id == "qoder_cn" || tool_id == "qoder" {
        match lower.as_str() {
            "dmodel" => return Some("deepseek-v4-pro"),
            "dfmodel" => return Some("deepseek-v4.1-flash"),
            "gmodel" => return Some("glm-5.3"),
            "gfmodel" => return Some("glm-5.3-flash"),
            "kmodel_latest" => return Some("kimi-k3.1-pro"),
            "kmodel" => return Some("kimi-k2.8-preview"),
            "mmodel" => return Some("minimax-m3.1-flash"),
            "qmodel_latest" => return Some("qwen4-max"),
            "qmodel_38max" => return Some("qwen3.8-max"),
            "qfmodel" => return Some("qwen3.8-flash"),
            "jmodel" => return Some("step-5-preview"),
            "fast" => return Some("fast"),
            _ => {}
        }
    }

    // 2. 跨工具标准 ID 与常见别名映射
    match lower.as_str() {
        "deepseek-v4-pro" | "deepseek-v4-pro-official" => Some("deepseek-v4-pro"),
        "deepseek-v4.1-flash"
        | "deepseek-v4-flash"
        | "deepseek-v4-flash-official"
        | "deepseek-flash" => Some("deepseek-v4.1-flash"),
        "glm-5.3" => Some("glm-5.3"),
        "glm-5.3-flash" => Some("glm-5.3-flash"),
        "glm-5.2" => Some("glm-5.2"),
        "kimi-k3.1-pro" => Some("kimi-k3.1-pro"),
        "kimi-k3" | "kimi-k3-1" => Some("kimi-k3"),
        "kimi-k2.8-preview" => Some("kimi-k2.8-preview"),
        "kimi-k2.7-code" => Some("kimi-k2.7-code"),
        "minimax-m3.1-flash" | "minimax-m3.1-flash-preview" | "m3.1-flash-preview" => {
            Some("minimax-m3.1-flash")
        }
        "minimax-m3" => Some("minimax-m3"),
        "minimax-m2.7" => Some("minimax-m2.7"),
        "minimax-m2.7-highspeed" => Some("minimax-m2.7-highspeed"),
        "qwen4-max" | "qwen-4-max" => Some("qwen4-max"),
        "qwen3.8-max" | "qwen-3.8-max" | "qwen3.8-max-preview" => Some("qwen3.8-max"),
        "qwen3.8-flash" | "qwen-3.8-flash" => Some("qwen3.8-flash"),
        "step-5-preview" => Some("step-5-preview"),
        "mimo-v2.6-pro" | "xiaomi-mimo-v2.6-pro" => Some("mimo-v2.6-pro"),
        "mimo-v2.6-flash" => Some("mimo-v2.6-flash"),
        "hy4flash-free" => Some("hy4flash-free"),
        "hy4std" => Some("hy4std"),
        "hy4flash" => Some("hy4flash"),
        "space-bunny" => Some("space-bunny"),
        "doubao-seed-2.1-pro" | "seed-2.1-pro" | "seed-2.1-pro-0915" | "seed-code-pro-0430" => {
            Some("doubao-seed-2.1-pro")
        }
        "doubao-seed-2.1-turbo" | "seed-2.1-turbo" | "doubao-seed-2.0-code" => {
            Some("doubao-seed-2.1-turbo")
        }
        "doubao-seed-code" | "doubao_1_6" | "seed-code" => Some("doubao-seed-code"),
        "openpangu-coder-pro" => Some("openpangu-coder-pro"),
        "fast" => Some("fast"),
        "auto" => Some("auto"),
        _ => {
            // 如果原始 ID 未命中（如动态新模型），结合展示名匹配常见规范名称
            match display_lower.as_str() {
                "deepseek-v4-pro" => Some("deepseek-v4-pro"),
                "deepseek-v4.1-flash" | "deepseek-flash" => Some("deepseek-v4.1-flash"),
                "glm-5.3" => Some("glm-5.3"),
                "glm-5.3-flash" => Some("glm-5.3-flash"),
                "glm-5.2" => Some("glm-5.2"),
                "kimi-k3.1-pro" => Some("kimi-k3.1-pro"),
                "kimi-k3" => Some("kimi-k3"),
                "kimi-k2.8-preview" => Some("kimi-k2.8-preview"),
                "minimax-m3.1-flash" | "m3.1-flash-preview" => Some("minimax-m3.1-flash"),
                "minimax-m3" => Some("minimax-m3"),
                "qwen4-max" => Some("qwen4-max"),
                "qwen3.8-max" => Some("qwen3.8-max"),
                "qwen3.8-flash" => Some("qwen3.8-flash"),
                "step-5-preview" => Some("step-5-preview"),
                "xiaomi mimo-v2.6-pro" | "mimo-v2.6-pro" => Some("mimo-v2.6-pro"),
                _ => None,
            }
        }
    }
}

pub fn infer_model_family(model_id: &str) -> String {
    let lower = model_id.to_ascii_lowercase();
    if lower.contains("deepseek") || lower == "dmodel" || lower == "dfmodel" {
        "DeepSeek".into()
    } else if lower.contains("glm") || lower == "gmodel" || lower == "gfmodel" {
        "GLM".into()
    } else if lower.contains("kimi") || lower == "kmodel" || lower == "kmodel_latest" {
        "Kimi".into()
    } else if lower.contains("minimax") || lower.contains("m3.") || lower == "mmodel" {
        "MiniMax".into()
    } else if lower.contains("qwen") || lower.starts_with("qm") || lower == "qfmodel" {
        "Qwen".into()
    } else if lower.contains("doubao") || lower.contains("seed") {
        "Doubao".into()
    } else if lower.starts_with("hy") || lower.contains("hunyuan") || lower.contains("bunny") {
        "Hunyuan".into()
    } else if lower.contains("step") || lower == "jmodel" {
        "Step".into()
    } else if lower.contains("mimo") {
        "MiMo".into()
    } else if lower.contains("pangu") {
        "Pangu".into()
    } else if is_anthropic_model_name(&lower) {
        "Claude".into()
    } else if lower.contains("gpt")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
    {
        "GPT".into()
    } else if lower.contains("grok") {
        "Grok".into()
    } else if lower.contains("gemini") {
        "Gemini".into()
    } else {
        "Other".into()
    }
}

pub fn normalize_upstream_model(
    tool_id: &str,
    raw_id: &str,
    raw_display_name: Option<&str>,
    credit_multiplier: Option<f64>,
    is_free: bool,
    source: &str,
) -> UpstreamModelOption {
    let wire = raw_id.trim().to_string();
    let canonical = map_raw_to_canonical_id(tool_id, &wire, raw_display_name);
    if let Some(cid) = canonical {
        if let Some(spec) = CANONICAL_MODEL_SPECS.iter().find(|s| s.canonical_id == cid) {
            return enrich_model_meta(UpstreamModelOption {
                id: spec.canonical_id.to_string(),
                display_name: spec.display_name.to_string(),
                vendor_wire_id: wire,
                upstream_model_name: None,
                credit_multiplier,
                is_free,
                context_window: None,
                max_output_tokens: None,
                context_window_tiers: Vec::new(),
                context_source: None,
                reasoning_levels: Vec::new(),
                reasoning_level_ids: Vec::new(),
                family: spec.family.to_string(),
                source: source.to_string(),
            });
        }
    }

    let normalized_id = wire.to_ascii_lowercase();
    let display_name = raw_display_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "-")
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| wire.clone());
    enrich_model_meta(UpstreamModelOption {
        id: normalized_id.clone(),
        display_name,
        vendor_wire_id: wire,
        upstream_model_name: None,
        credit_multiplier,
        is_free,
        context_window: None,
        max_output_tokens: None,
        context_window_tiers: Vec::new(),
        context_source: None,
        reasoning_levels: Vec::new(),
        reasoning_level_ids: Vec::new(),
        family: infer_model_family(&normalized_id),
        source: source.to_string(),
    })
}

/// 用内嵌的 models.dev 快照补齐上下文窗口 / 最大输出。
///
/// 只在 id 命中且原字段为 `None` 时补：不覆盖实时探测/预设已给出的真实上限，
/// 未命中保持 None，UI 不显示，避免把猜的数字当成上游事实。
pub fn enrich_model_meta(mut model: UpstreamModelOption) -> UpstreamModelOption {
    if let Some(meta) = crate::domain::model_meta::lookup(&model.id) {
        if model.context_window.is_none() && meta.context > 0 {
            model.context_window = Some(meta.context);
            if model.context_source.is_none() {
                model.context_source = Some("meta".to_string());
            }
        }
        if model.max_output_tokens.is_none() {
            model.max_output_tokens = meta.output;
        }
    }
    if let (Some(ctx), Some(out)) = (model.context_window, model.max_output_tokens) {
        if out > ctx {
            model.max_output_tokens = None;
        }
    }
    model
}

/// 将上游实时探测 / 手工填写的上下文与输出上限写入 `UpstreamModelOption`，
/// 同时处理多档位记录并防止 `max_output_tokens > context_window` 倒挂。
pub fn apply_live_context_limits(
    opt: &mut UpstreamModelOption,
    ctx: Option<u64>,
    max_out: Option<u64>,
    tiers: Vec<ContextWindowTier>,
    source: &str,
) {
    if let Some(c) = ctx.filter(|&n| n > 0) {
        opt.context_window = Some(c);
        opt.context_source = Some(source.to_string());
    }
    if let Some(o) = max_out.filter(|&n| n > 0) {
        opt.max_output_tokens = Some(o);
    }
    if tiers.len() > 1 {
        opt.context_window_tiers = tiers;
    }
    if let (Some(c), Some(o)) = (opt.context_window, opt.max_output_tokens) {
        if o > c {
            opt.max_output_tokens = None;
        }
    }
}

pub fn normalize_canonical_model_id(tool_id: &str, raw_or_canonical: &str) -> String {
    let (scoped_tid, bare) = split_scoped_model_id(raw_or_canonical);
    let effective_tid = scoped_tid.unwrap_or(tool_id);
    let canonical_bare =
        normalize_upstream_model(effective_tid, bare, None, None, false, "catalog").id;
    if scoped_tid.is_some() {
        format!("{effective_tid}/{canonical_bare}")
    } else {
        canonical_bare
    }
}

/// 同一账号拉取结果去重：若多个变体对齐到同一标准 ID（如 `deepseek-v4.1-flash` 与 `DeepSeek-V4-Flash-Official`），
/// 优先保留 `vendor_wire_id` 更直接一致（大小写忽略相等）的条目。
pub fn dedup_model_options(options: Vec<UpstreamModelOption>) -> Vec<UpstreamModelOption> {
    let mut out: Vec<UpstreamModelOption> = Vec::with_capacity(options.len());
    let mut idx_by_id: HashMap<String, usize> = HashMap::new();
    for mut opt in options {
        if let Some(&pos) = idx_by_id.get(&opt.id) {
            let existing = &mut out[pos];
            let incoming_exact = existing.vendor_wire_id.to_ascii_lowercase() != existing.id
                && opt.vendor_wire_id.to_ascii_lowercase() == opt.id;
            let incoming_cheaper = match (opt.credit_multiplier, existing.credit_multiplier) {
                (Some(a), Some(b)) => a < b && opt.vendor_wire_id.to_ascii_lowercase() == opt.id,
                _ => false,
            };
            if incoming_exact || incoming_cheaper {
                if opt.context_window_tiers.is_empty() && !existing.context_window_tiers.is_empty()
                {
                    opt.context_window_tiers = existing.context_window_tiers.clone();
                }
                if opt.reasoning_levels.is_empty() && !existing.reasoning_levels.is_empty() {
                    opt.reasoning_levels = existing.reasoning_levels.clone();
                }
                if opt.reasoning_level_ids.is_empty() && !existing.reasoning_level_ids.is_empty() {
                    opt.reasoning_level_ids = existing.reasoning_level_ids.clone();
                }
                if opt.upstream_model_name.is_none() {
                    opt.upstream_model_name = existing.upstream_model_name.clone();
                }
                if opt.max_output_tokens.is_none() {
                    opt.max_output_tokens = existing.max_output_tokens;
                }
                if opt.context_source.as_deref() != Some("live")
                    && existing.context_source.as_deref() == Some("live")
                {
                    opt.context_window = existing.context_window;
                    opt.context_source = existing.context_source.clone();
                    if let Some(m) = existing.max_output_tokens {
                        opt.max_output_tokens = Some(m);
                    }
                }
                *existing = opt;
            } else {
                if existing.context_window_tiers.is_empty() && !opt.context_window_tiers.is_empty()
                {
                    existing.context_window_tiers = opt.context_window_tiers;
                }
                if existing.reasoning_levels.is_empty() && !opt.reasoning_levels.is_empty() {
                    existing.reasoning_levels = opt.reasoning_levels;
                }
                if existing.reasoning_level_ids.is_empty() && !opt.reasoning_level_ids.is_empty() {
                    existing.reasoning_level_ids = opt.reasoning_level_ids;
                }
                if existing.upstream_model_name.is_none() {
                    existing.upstream_model_name = opt.upstream_model_name;
                }
                if existing.max_output_tokens.is_none() {
                    existing.max_output_tokens = opt.max_output_tokens;
                }
                if existing.context_source.as_deref() != Some("live")
                    && opt.context_source.as_deref() == Some("live")
                {
                    existing.context_window = opt.context_window;
                    existing.context_source = opt.context_source;
                    if let Some(m) = opt.max_output_tokens {
                        existing.max_output_tokens = Some(m);
                    }
                    if let (Some(c), Some(o)) =
                        (existing.context_window, existing.max_output_tokens)
                    {
                        if o > c {
                            existing.max_output_tokens = None;
                        }
                    }
                }
            }
        } else {
            idx_by_id.insert(opt.id.clone(), out.len());
            out.push(opt);
        }
    }
    out
}

/// 将号池内归一化标准模型 ID（或原始 ID）还原为指定上游工具 API 所需的真实 `vendor_wire_id`
pub fn resolve_vendor_wire_model_id(tool_id: &str, canonical_or_raw_model_id: &str) -> String {
    let trimmed = canonical_or_raw_model_id.trim();
    let (base_trimmed, tier_suffix) = split_model_tier_suffix(trimmed);
    if tier_suffix.is_some() {
        return resolve_vendor_wire_model_id(tool_id, base_trimmed);
    }
    let lower = trimmed.to_ascii_lowercase();
    let cid = map_raw_to_canonical_id(tool_id, trimmed, None).unwrap_or(lower.as_str());

    // 优先使用实时探测/客户端读取登记的真实 wire ID，避免静态表猜测值遮蔽上游新命名。
    if let Some(live_wire) = live_wire_model_id(tool_id, cid) {
        return live_wire;
    }

    let mapped = crate::providers::find(tool_id).and_then(|provider| (provider.wire_model_id)(cid));
    mapped.unwrap_or_else(|| trimmed.to_string())
}

fn catalog_opt(
    tool_id: &str,
    raw_id: &str,
    rate: Option<f64>,
    is_free: bool,
) -> UpstreamModelOption {
    normalize_upstream_model(tool_id, raw_id, None, rate, is_free, "catalog")
}

/// 经各厂商真实线上协议报文核验的兜底模型目录（在网络不可达或尚无在线缓存时启用）
pub fn default_model_options_for_tool(tool_id: &str) -> Vec<UpstreamModelOption> {
    // 静态目录只对规范 ID 生效：历史别名（trae/qoder）沿用旧兜底，避免行为漂移。
    if let Some(provider) = crate::providers::find(tool_id) {
        if provider.id == tool_id {
            return (provider.default_models)(tool_id);
        }
    }
    match tool_id {
        "custom_api_key" => vec![
            catalog_opt(tool_id, "deepseek-v4-pro", None, false),
            catalog_opt(tool_id, "glm-5.3", None, false),
            catalog_opt(tool_id, "deepseek-chat", None, false),
            catalog_opt(tool_id, "claude-sonnet-4.6", None, false),
        ],
        _ => vec![
            catalog_opt(tool_id, "deepseek-v4-pro", None, false),
            catalog_opt(tool_id, "glm-5.3", None, false),
        ],
    }
}

pub fn default_models_for_tool(tool_id: &str) -> Vec<String> {
    default_model_options_for_tool(tool_id)
        .into_iter()
        .map(|m| m.id)
        .collect()
}

/// 内置「推荐目录」：给没有自动探测能力的工具做一键套用。
///
/// 与 `default_model_options_for_tool`（静态兜底）的区别：
/// - 兜底是系统**自动**展示的猜测，来源标记 `catalog`，UI 标「未探测」；
/// - 推荐目录必须由用户显式点一次「套用」，来源标记 `preset`，UI 标「内置预设」，
///   语义是「我认可这组模型可用」。
pub fn recommended_model_options_for_tool(tool_id: &str) -> Vec<UpstreamModelOption> {
    // 目录来自 resources/model_presets.json：加模型、改输出上限都不必重新编译
    crate::domain::model_meta::preset_entries(tool_id)
        .iter()
        .map(|entry| {
            let mut m = normalize_upstream_model(
                tool_id,
                &entry.id,
                entry.name.as_deref(),
                None,
                false,
                "preset",
            );
            // 预设里的 context/output 优先于元数据快照：这些数字来自上游官方配置
            if let Some(ctx) = entry.context {
                m.context_window = Some(ctx);
                m.context_source = Some("preset".to_string());
            }
            if let Some(out) = entry.output {
                m.max_output_tokens = Some(out);
            }
            if let (Some(ctx), Some(out)) = (m.context_window, m.max_output_tokens) {
                if out > ctx {
                    m.max_output_tokens = None;
                }
            }
            m
        })
        .collect()
}

pub fn upstream_model_protocol(tool_id: &str, model_id: &str) -> WireProtocolKind {
    // 保留 custom_api_key 未在注册表固定声明协议时的模型名启发式分流
    if tool_id == "custom_api_key" {
        if let Some(proto) = crate::plugins::registry::global_egress_profile(tool_id)
            .and_then(|p| p.wire_protocols.first().copied())
        {
            if proto != WireProtocolKind::OpenaiChat || !is_anthropic_model_name(model_id) {
                return proto;
            }
        }
        return if is_anthropic_model_name(model_id) {
            WireProtocolKind::AnthropicMessages
        } else {
            WireProtocolKind::OpenaiChat
        };
    }
    if let Some(proto) = crate::plugins::registry::global_egress_profile(tool_id)
        .and_then(|p| p.wire_protocols.first().copied())
    {
        return proto;
    }
    // 未初始化全局注册表（如纯单测环境）时的内置工具确定性兜底
    match tool_id {
        "codex_sub" => WireProtocolKind::OpenaiResponses,
        "minimax_code_cn" => WireProtocolKind::AnthropicMessages,
        _ => WireProtocolKind::OpenaiChat,
    }
}

/// 与 [`upstream_model_protocol`] 相同，但多协议出口会按入口协议协商：
/// 入口协议在出口支持列表内时优先同协议直通，否则按声明优先级取首个。
pub fn upstream_model_protocol_for_incoming(
    tool_id: &str,
    model_id: &str,
    incoming_protocol: WireProtocolKind,
) -> WireProtocolKind {
    if tool_id == "custom_api_key" {
        if let Some(protocols) = crate::plugins::registry::global_egress_profile(tool_id)
            .map(|p| p.wire_protocols)
            .filter(|p| !p.is_empty())
        {
            let proto =
                crate::plugins::manifest::select_egress_protocol(&protocols, incoming_protocol);
            if proto != WireProtocolKind::OpenaiChat || !is_anthropic_model_name(model_id) {
                return proto;
            }
        }
        return if is_anthropic_model_name(model_id) {
            WireProtocolKind::AnthropicMessages
        } else {
            WireProtocolKind::OpenaiChat
        };
    }
    if let Some(protocols) = crate::plugins::registry::global_egress_profile(tool_id)
        .map(|p| p.wire_protocols)
        .filter(|p| !p.is_empty())
    {
        return crate::plugins::manifest::select_egress_protocol(&protocols, incoming_protocol);
    }
    // 未初始化全局注册表（如纯单测环境）时的内置工具确定性兜底
    match tool_id {
        "codex_sub" => WireProtocolKind::OpenaiResponses,
        "minimax_code_cn" => WireProtocolKind::AnthropicMessages,
        _ => WireProtocolKind::OpenaiChat,
    }
}

pub fn sync_pool_model_policies(
    slug: &str,
    members: &[PoolMember],
    existing: &[PoolModelPolicy],
    enabled_override: Option<&[String]>,
) -> Vec<PoolModelPolicy> {
    let existing_map: HashMap<&str, &PoolModelPolicy> =
        existing.iter().map(|p| (p.model_id.as_str(), p)).collect();
    let enabled_set: Option<HashSet<&str>> =
        enabled_override.map(|ids| ids.iter().map(|s| s.as_str()).collect());

    let mut unique_ids = Vec::new();
    let mut seen = HashSet::new();
    for m in members {
        for model_id in &m.supported_models {
            if seen.insert(model_id.clone()) {
                unique_ids.push(model_id.clone());
            }
        }
    }

    unique_ids
        .into_iter()
        .map(|model_id| {
            if let Some(prev) = existing_map.get(model_id.as_str()) {
                let mut cloned = (*prev).clone();
                if cloned.claude_alias_id.is_none() {
                    cloned.claude_alias_id = Some(build_claude_model_alias(slug, &model_id));
                }
                cloned
            } else {
                let enabled = enabled_set
                    .as_ref()
                    .map(|set| set.contains(model_id.as_str()))
                    .unwrap_or(true);
                PoolModelPolicy {
                    claude_alias_id: Some(build_claude_model_alias(slug, &model_id)),
                    model_id,
                    enabled,
                    fallback_model_id: None,
                    default_thinking: None,
                }
            }
        })
        .collect()
}

pub fn make_default_model_key(pool_id: &str, model_id: &str) -> String {
    format!("{pool_id}::{model_id}")
}

pub fn compute_pool_serving_accounts(
    pool: &AccountPool,
    model_id: &str,
    now_ms: i64,
) -> (usize, usize, String) {
    let (scoped_tid, bare_model) = split_scoped_model_id(model_id);
    let serving: Vec<&PoolMember> = pool
        .members
        .iter()
        .filter(|m| {
            scoped_tid.is_none_or(|tid| m.tool_id == tid)
                && m.supported_models
                    .iter()
                    .any(|id| id == model_id || split_scoped_model_id(id).1 == bare_model)
        })
        .collect();

    let mut healthy = 0usize;
    let mut t1 = 0usize;
    let mut t2 = 0usize;
    let mut t3 = 0usize;
    for m in &serving {
        match m.tier {
            MemberTier::T1Primary => t1 += 1,
            MemberTier::T2Backup => t2 += 1,
            MemberTier::T3Fallback => t3 += 1,
        }
        let cooled = m.cooldown_until_ms.is_some_and(|until| until > now_ms);
        // 码道不参与切号流程，桌面端活跃不构成跳过理由
        // 与网关调度口径一致：声明了「可与桌面端并发」的出口不因桌面端活跃而跳过。
        let skipped = pool.skip_active_client_account
            && m.is_active_on_client.unwrap_or(false)
            && !crate::plugins::registry::global_egress_concurrent_with_desktop_client(&m.tool_id);
        let paused = matches!(
            m.account_status.as_deref(),
            Some("risk_paused") | Some("expired") | Some("disabled")
        );
        // API Key 兜底关闭时，custom_api_key 成员不计入可用（与 gateway 调度口径一致）
        // API Key 兜底关闭时，兜底档的按量账号不计入可用（与 gateway 调度口径一致）
        let api_key_disabled = crate::domain::is_fallback_api_key_member(&m.tool_id, m.tier)
            && !pool.fallback_api_key_enabled;
        if m.enabled && !paused && !cooled && !skipped && !api_key_disabled {
            healthy += 1;
        }
    }

    let mut parts = Vec::new();
    if t1 > 0 {
        parts.push(format!("T1×{t1}"));
    }
    if t2 > 0 {
        parts.push(format!("T2×{t2}"));
    }
    if t3 > 0 {
        parts.push(format!("T3×{t3}"));
    }
    let tier_summary = if parts.is_empty() {
        "No members".to_string()
    } else {
        parts.join(" · ")
    };
    (serving.len(), healthy, tier_summary)
}

pub fn tool_supports_reasoning(tool_id: &str) -> bool {
    let canonical = crate::providers::canonical_id(tool_id);
    if matches!(
        canonical,
        "codearts"
            | "qoder_cn"
            | "minimax_code_cn"
            | "codex_sub"
            | "workbuddy"
            | "workbuddy_ai"
            | "lobsterai"
            | "github_copilot"
    ) {
        return true;
    }
    if crate::domain::is_api_provider_tool_id(tool_id) {
        return crate::plugins::registry::global_egress_profile(tool_id)
            .is_none_or(|p| p.provides.thinking);
    }
    crate::plugins::registry::global_egress_profile(tool_id).is_some_and(|p| p.provides.thinking)
}

/// 池名可能是 ERR 码（默认方案 / Agent 方案由前端按语种本地化）。
/// 后端把池名写进 `/v1/models`、客户端配置与 429 文案时不能暴露裸码：
/// 带 detail 的取 detail（如 Agent 显示名），默认方案回落 `Default`。
pub fn display_pool_name(name: &str) -> String {
    if !name.starts_with("ERR_") {
        return name.to_string();
    }
    let (code, detail) = match name.split_once('|') {
        Some((c, d)) => (c, d.trim()),
        None => (name, ""),
    };
    if !detail.is_empty() {
        return detail.to_string();
    }
    match code {
        "ERR_POOL_DEFAULT_PLAN_NAME" => "Default".to_string(),
        _ => name.to_string(),
    }
}

pub fn compute_agent_exposed_models(
    agent_id: TargetAgentId,
    mounted_pool_ids: &[String],
    default_model_key: Option<&str>,
    all_pools: &[AccountPool],
    now_ms: i64,
) -> Vec<AgentExposedModel> {
    compute_ingress_exposed_models(
        Some(&AgentId::from(agent_id)),
        mounted_pool_ids,
        default_model_key,
        all_pools,
        now_ms,
    )
}

/// 与 [`compute_agent_exposed_models`] 相同，但接受开放 `AgentId` 或 `None`：
/// 只有内置 Agent 语义（如 Claude 伪装 ID）才按 [`AgentId::builtin`] 分支，
/// 外部声明式入口与 `None` 统一使用通用 wire ID。
///
/// 对外 wire ID 在同一次计算内保证唯一：
/// 1. 同一内部策略 id 出现在多个池时，沿用 `<pool_slug>/` 前缀消歧；
/// 2. 不同厂商的**显示名前缀**撞车（两个 API 厂商同名，或 API 厂商显示名与内置厂商 id 相同）
///    时，改用内部 tool id 做前缀——显示名由用户可改且不唯一，只有内部 id 唯一；
/// 3. 其余形态（`<tool_id>/<model>`、`<pool_slug>/<model_id>`）天然唯一。
pub fn compute_ingress_exposed_models(
    agent_id: Option<&AgentId>,
    mounted_pool_ids: &[String],
    default_model_key: Option<&str>,
    all_pools: &[AccountPool],
    now_ms: i64,
) -> Vec<AgentExposedModel> {
    compute_ingress_exposed_models_with(
        agent_id,
        mounted_pool_ids,
        default_model_key,
        all_pools,
        now_ms,
        &tool_display_name,
    )
}

/// 计算某个策略的对外 wire ID。
///
/// `use_tool_id_prefix` 为真时，API 厂商不用显示名而用内部 tool id 做前缀，
/// 用于消除显示名撞车造成的重复对外 ID（网关按 `<tool_id>/<model>` 精确匹配同样能解析）。
fn build_exposed_wire_id(
    agent_id: Option<TargetAgentId>,
    pool_slug: &str,
    policy: &PoolModelPolicy,
    collision: bool,
    use_tool_id_prefix: bool,
    display_name_of: &dyn Fn(&str) -> String,
) -> String {
    let (scoped_tid, bare_model) = split_scoped_model_id(&policy.model_id);
    if agent_id == Some(TargetAgentId::ClaudeDesktop) {
        if scoped_tid.is_some() && is_anthropic_model_name(bare_model) && !collision {
            return bare_model.to_string();
        }
        return policy
            .claude_alias_id
            .clone()
            .unwrap_or_else(|| build_claude_model_alias(pool_slug, &policy.model_id));
    }
    match scoped_tid {
        Some(tid) => {
            // 对外模型 ID 的前缀：内置厂商沿用稳定 id（客户端配置已依赖它），
            // API 厂商的内部 id 是 `api_custom_<hash>` 这类哈希，客户端模型下拉会显示成乱码，
            // 这里换成厂商显示名（允许中文），网关侧按显示名前缀反查回内部 id。
            let prefix = if !use_tool_id_prefix && crate::domain::is_api_provider_tool_id(tid) {
                display_name_of(tid)
            } else {
                tid.to_string()
            };
            if collision {
                format!("{pool_slug}/{prefix}/{bare_model}")
            } else {
                format!("{prefix}/{bare_model}")
            }
        }
        None => format!("{pool_slug}/{}", policy.model_id),
    }
}

/// 与 [`compute_ingress_exposed_models`] 相同，但可注入厂商显示名解析（测试用）。
fn compute_ingress_exposed_models_with(
    agent_id: Option<&AgentId>,
    mounted_pool_ids: &[String],
    default_model_key: Option<&str>,
    all_pools: &[AccountPool],
    now_ms: i64,
    display_name_of: &dyn Fn(&str) -> String,
) -> Vec<AgentExposedModel> {
    let builtin_agent = agent_id.and_then(AgentId::builtin);
    struct Raw<'a> {
        pool: &'a AccountPool,
        policy: &'a PoolModelPolicy,
        total: usize,
        healthy: usize,
        tier_summary: String,
    }

    let mut raw_items = Vec::new();
    for pid in mounted_pool_ids {
        let Some(pool) = all_pools.iter().find(|p| &p.id == pid && p.enabled) else {
            continue;
        };
        for policy in &pool.model_policies {
            if !policy.enabled {
                continue;
            }
            let (total, healthy, tier_summary) =
                compute_pool_serving_accounts(pool, &policy.model_id, now_ms);
            if total == 0 {
                continue;
            }
            raw_items.push(Raw {
                pool,
                policy,
                total,
                healthy,
                tier_summary,
            });
        }
    }

    let mut model_counts: HashMap<&str, usize> = HashMap::new();
    for item in &raw_items {
        *model_counts
            .entry(item.policy.model_id.as_str())
            .or_insert(0) += 1;
    }
    let internal_collision = |model_id: &str| model_counts.get(model_id).copied().unwrap_or(0) > 1;

    let keys: Vec<String> = raw_items
        .iter()
        .map(|item| make_default_model_key(&item.pool.id, &item.policy.model_id))
        .collect();
    let has_explicit_default = default_model_key.is_some_and(|dk| keys.iter().any(|k| k == dk));

    // 先按「显示名前缀」算出基础 wire ID 并统计撞车：撞车条目稍后改用内部 tool id 前缀。
    let base_wire_ids: Vec<String> = raw_items
        .iter()
        .map(|item| {
            build_exposed_wire_id(
                builtin_agent,
                &item.pool.slug,
                item.policy,
                internal_collision(&item.policy.model_id),
                false,
                display_name_of,
            )
        })
        .collect();
    let mut wire_counts: HashMap<&str, usize> = HashMap::new();
    for wire in &base_wire_ids {
        *wire_counts.entry(wire.as_str()).or_insert(0) += 1;
    }

    raw_items
        .into_iter()
        .enumerate()
        .map(|(idx, item)| {
            let key = keys[idx].clone();
            let collision = internal_collision(&item.policy.model_id);
            let wire_collision = wire_counts
                .get(base_wire_ids[idx].as_str())
                .copied()
                .unwrap_or(0)
                > 1;
            let (scoped_tid, bare_model) = split_scoped_model_id(&item.policy.model_id);
            let mut display_name = if let Some(tid) = scoped_tid {
                let (base_model, tier_suffix) = split_model_tier_suffix(bare_model);
                let base_label = default_model_options_for_tool(tid)
                    .into_iter()
                    .find(|o| o.id == base_model)
                    .map(|o| o.display_name)
                    .or_else(|| {
                        CANONICAL_MODEL_SPECS
                            .iter()
                            .find(|s| s.canonical_id == base_model)
                            .map(|s| s.display_name.to_string())
                    })
                    .unwrap_or_else(|| base_model.to_string());
                let human_label = match tier_suffix {
                    Some("max") => format!("{base_label} (MAX)"),
                    Some(other) if !other.is_empty() => format!("{base_label} ({other})"),
                    _ => base_label,
                };
                let base_name = format!("{} · {}", display_name_of(tid), human_label);
                if collision {
                    format!("{base_name} · {}", display_pool_name(&item.pool.name))
                } else {
                    base_name
                }
            } else if collision {
                format!(
                    "{} · {}",
                    item.policy.model_id,
                    display_pool_name(&item.pool.name)
                )
            } else {
                item.policy.model_id.clone()
            };
            let wire_model_id = build_exposed_wire_id(
                builtin_agent,
                &item.pool.slug,
                item.policy,
                collision,
                wire_collision,
                display_name_of,
            );
            // 显示名前缀撞车时，展示名补上内部 tool id，界面才能区分两个同名厂商。
            let collision = if wire_collision
                && scoped_tid.is_some()
                && builtin_agent != Some(TargetAgentId::ClaudeDesktop)
            {
                display_name = format!("{display_name} · {}", scoped_tid.unwrap_or_default());
                true
            } else {
                collision
            };
            let is_claude_disguised =
                builtin_agent == Some(TargetAgentId::ClaudeDesktop) && wire_model_id != bare_model;
            let is_default = if has_explicit_default {
                default_model_key == Some(key.as_str())
            } else {
                idx == 0
            };
            let (context_window, max_output_tokens) = resolve_model_limits(scoped_tid, bare_model);
            let supports_reasoning = item.pool.members.iter().any(|m| {
                m.enabled
                    && scoped_tid.is_none_or(|tid| {
                        crate::providers::canonical_id(&m.tool_id)
                            == crate::providers::canonical_id(tid)
                    })
                    && m.supported_models.iter().any(|s| {
                        s == &item.policy.model_id || split_scoped_model_id(s).1 == bare_model
                    })
                    && (tool_supports_reasoning(&m.tool_id)
                        || (matches!(
                            crate::providers::canonical_id(&m.tool_id),
                            "trae_cn" | "doubaowork"
                        ) && live_reasoning_levels(&m.tool_id, bare_model)
                            .is_some_and(|levels| !levels.is_empty())))
            });
            AgentExposedModel {
                key,
                pool_id: item.pool.id.clone(),
                pool_name: display_pool_name(&item.pool.name),
                model_id: item.policy.model_id.clone(),
                display_name,
                wire_model_id,
                is_claude_disguised,
                account_count: item.total,
                healthy_account_count: item.healthy,
                tier_summary: item.tier_summary,
                is_default,
                collision,
                context_window,
                max_output_tokens,
                supports_reasoning,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn display_pool_name_resolves_err_coded_plan_names() {
        assert_eq!(super::display_pool_name("主力池"), "主力池");
        assert_eq!(
            super::display_pool_name("ERR_POOL_DEFAULT_PLAN_NAME"),
            "Default"
        );
        assert_eq!(
            super::display_pool_name("ERR_POOL_AGENT_PLAN_NAME|Claude Code"),
            "Claude Code"
        );
        assert_eq!(
            super::display_pool_name("ERR_POOL_AGENT_PLAN_NAME_MULTI|Codex"),
            "Codex"
        );
        assert_eq!(
            super::display_pool_name("ERR_POOL_NEEDS_ACTIVE_MEMBER"),
            "ERR_POOL_NEEDS_ACTIVE_MEMBER"
        );
    }

    use super::*;

    #[test]
    fn claude_alias_preserves_anthropic_names_and_disguises_others() {
        assert_eq!(
            build_claude_model_alias("coding-main", "claude-sonnet-4.6"),
            "claude-sonnet-4.6"
        );
        let disguised = build_claude_model_alias("coding-main", "deepseek-v4");
        assert!(disguised.starts_with("mythos-qwitch-"));
        assert_eq!(disguised.len(), 20);
    }

    #[test]
    fn normalizes_cross_tool_models_and_resolves_vendor_wire_ids() {
        let wb = normalize_upstream_model(
            "workbuddy",
            "deepseek-v4-pro",
            Some("DeepSeek-V4-Pro"),
            Some(0.51),
            false,
            "live",
        );
        let qd = normalize_upstream_model(
            "qoder_cn",
            "dmodel",
            Some("DeepSeek-V4-Pro"),
            Some(0.5),
            false,
            "live",
        );
        let tr = normalize_upstream_model(
            "trae_cn",
            "DeepSeek-V4-Pro",
            Some("DeepSeek-V4-Pro"),
            Some(0.72),
            false,
            "live",
        );

        assert_eq!(wb.id, "deepseek-v4-pro");
        assert_eq!(qd.id, "deepseek-v4-pro");
        assert_eq!(tr.id, "deepseek-v4-pro");
        assert_eq!(qd.vendor_wire_id, "dmodel");

        assert_eq!(
            resolve_vendor_wire_model_id("qoder_cn", "deepseek-v4-pro"),
            "dmodel"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("qoder_cn", "glm-5.3"),
            "gmodel"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("qoder_cn", "kimi-k3.1-pro"),
            "kmodel_latest"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("workbuddy", "kimi-k3"),
            "kimi-k3-1"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("trae_cn", "deepseek-v4-pro"),
            "DeepSeek-V4-Pro"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("trae_cn", "deepseek-v4.1-flash"),
            "deepseek-v4.1-flash"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("minimax_code_cn", "minimax-m3.1-flash"),
            "MiniMax-M3.1-Flash"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("codearts", "deepseek-v4.1-flash"),
            "deepseek-v4.1-flash"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("codearts", "kimi-k3.1-pro"),
            "kimi-k3.1-pro"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("doubaowork", "glm-5.4"),
            "person-glm-5-4"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("doubaowork", "qwen4-max"),
            "person-qwen4-max"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("doubaowork", "qwen3.8-max"),
            "person-qwen3-8-max"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("doubaowork", "qwen3.8-flash"),
            "person-qwen3-8-flash"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("doubaowork", "mimo-v2.6-pro"),
            "person-mimo-v2-6-pro"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("doubaowork", "mimo-v2.6-flash"),
            "person-mimo-v2-6-flash"
        );

        let wb_defaults = default_models_for_tool("workbuddy");
        assert!(wb_defaults.contains(&"deepseek-v4-pro".to_string()));
        assert!(!wb_defaults.contains(&"claude-sonnet-4.6".to_string()));
    }

    #[test]
    fn workbuddy_ai_keeps_wire_model_id_identity_and_international_catalog() {
        // 国际版不能沿用国行的 kimi-k3 -> kimi-k3-1 重写。
        assert_eq!(
            resolve_vendor_wire_model_id("workbuddy_ai", "kimi-k3"),
            "kimi-k3"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("workbuddy_ai", "gpt-6.3-astra"),
            "gpt-6.3-astra"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("workbuddy", "kimi-k3"),
            "kimi-k3-1"
        );

        let defaults = default_model_options_for_tool("workbuddy_ai");
        assert_eq!(defaults.len(), 31);
        let sg = defaults
            .iter()
            .find(|m| m.id == "deepseek-v4.1-flash-sg")
            .unwrap();
        assert_eq!(sg.credit_multiplier, Some(0.11));
        assert_eq!(sg.family, "DeepSeek");
        let free = defaults.iter().find(|m| m.id == "hy4flash-free").unwrap();
        assert!(free.is_free);
        let gpt = defaults.iter().find(|m| m.id == "gpt-6.3-astra").unwrap();
        assert_eq!(gpt.family, "GPT");
        let grok = defaults.iter().find(|m| m.id == "grok-4.7").unwrap();
        assert_eq!(grok.family, "Grok");
        let gemini = defaults
            .iter()
            .find(|m| m.id == "gemini-3.8-flash")
            .unwrap();
        assert_eq!(gemini.family, "Gemini");
        // 名称里含 "hy" 的 Gemini 不能被误判成混元。
        assert_eq!(infer_model_family("gemini-4-hydrogen"), "Gemini");
        assert_eq!(infer_model_family("hy4flash-free"), "Hunyuan");
        assert_eq!(infer_model_family("space-bunny"), "Hunyuan");
        assert_eq!(infer_model_family("hunyuan-turbos-latest"), "Hunyuan");
    }

    #[test]
    fn member_tier_serde_matches_frontend_strings() {
        assert_eq!(
            serde_json::to_string(&MemberTier::T1Primary).unwrap(),
            r#""t1_primary""#
        );
        assert_eq!(
            serde_json::to_string(&MemberTier::T2Backup).unwrap(),
            r#""t2_backup""#
        );
        assert_eq!(
            serde_json::to_string(&MemberTier::T3Fallback).unwrap(),
            r#""t3_fallback""#
        );
    }

    #[test]
    fn scoped_model_ids_separate_tools_cleanly_in_agent_menu() {
        let pool = AccountPool {
            id: "pool-agent-opencode".into(),
            slug: "opencode".into(),
            name: "OpenCode 专属路由".into(),
            description: "".into(),
            scene_tag: "Agent".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: true,
            model_policies: vec![
                PoolModelPolicy {
                    model_id: "workbuddy/deepseek-v4-pro".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
                PoolModelPolicy {
                    model_id: "qoder_cn/deepseek-v4-pro".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
            ],
            members: vec![
                PoolMember {
                    id: "m1".into(),
                    account_id: "a1".into(),
                    tool_id: "workbuddy".into(),
                    label: "WB 主号".into(),
                    uid_masked: "u1".into(),
                    supported_models: vec!["workbuddy/deepseek-v4-pro".into()],
                    tier: MemberTier::T1Primary,
                    channel: UpstreamChannel::OpencodeBridge,
                    enabled: true,
                    priority: 1,
                    quota_percent: 80,
                    quota_text: "".into(),
                    quota_sort_value: 80.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: Some(400),
                },
                PoolMember {
                    id: "m2".into(),
                    account_id: "a2".into(),
                    tool_id: "qoder_cn".into(),
                    label: "Qoder 主号".into(),
                    uid_masked: "u2".into(),
                    supported_models: vec!["qoder_cn/deepseek-v4-pro".into()],
                    tier: MemberTier::T1Primary,
                    channel: UpstreamChannel::OpencodeBridge,
                    enabled: true,
                    priority: 2,
                    quota_percent: 60,
                    quota_text: "".into(),
                    quota_sort_value: 60.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: Some(420),
                },
            ],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "".into(),
        };

        let exposed = compute_agent_exposed_models(
            TargetAgentId::Opencode,
            &["pool-agent-opencode".to_string()],
            None,
            &[pool],
            1000,
        );
        assert_eq!(exposed.len(), 2);
        assert_eq!(exposed[0].wire_model_id, "workbuddy/deepseek-v4-pro");
        assert_eq!(exposed[0].display_name, "WorkBuddy · DeepSeek-V4-Pro");
        assert_eq!(exposed[0].account_count, 1);
        assert_eq!(exposed[1].wire_model_id, "qoder_cn/deepseek-v4-pro");
        assert_eq!(exposed[1].display_name, "Qoder CN · DeepSeek-V4-Pro");
        assert_eq!(exposed[1].account_count, 1);
    }

    #[test]
    fn exposed_model_collision_suffix_never_exposes_raw_err_pool_name() {
        let pools = vec![
            golden_pool(
                "pool-1",
                "coding",
                "ERR_POOL_AGENT_PLAN_NAME|Claude Code",
                &["workbuddy/deepseek-v4-pro"],
            ),
            golden_pool(
                "pool-2",
                "backup",
                "ERR_POOL_DEFAULT_PLAN_NAME",
                &["workbuddy/deepseek-v4-pro"],
            ),
        ];
        let exposed = compute_agent_exposed_models(
            TargetAgentId::Opencode,
            &["pool-1".to_string(), "pool-2".to_string()],
            None,
            &pools,
            1000,
        );
        assert_eq!(exposed.len(), 2);
        for m in &exposed {
            assert!(
                !m.display_name.contains("ERR_"),
                "展示名不能带裸 ERR 码: {}",
                m.display_name
            );
            assert!(
                !m.pool_name.contains("ERR_"),
                "池名不能带裸 ERR 码: {}",
                m.pool_name
            );
        }
        assert_eq!(
            exposed[0].display_name,
            "WorkBuddy · DeepSeek-V4-Pro · Claude Code"
        );
        assert_eq!(exposed[0].pool_name, "Claude Code");
        assert_eq!(
            exposed[1].display_name,
            "WorkBuddy · DeepSeek-V4-Pro · Default"
        );
        assert_eq!(exposed[1].pool_name, "Default");
    }

    #[test]
    fn duplicate_display_name_prefixes_fall_back_to_internal_tool_id() {
        // 两个 API 厂商同名时，显示名前缀会算出同一个对外 ID；网关反查只命中第一个，
        // 另一个厂商的模型永远不可达且不报错。这里必须退回内部 tool id 前缀，
        // 并让展示名也能区分。
        let member = |id: &str, tool_id: &str| PoolMember {
            id: id.into(),
            account_id: format!("acc-{id}"),
            tool_id: tool_id.into(),
            label: format!("{tool_id} 主号"),
            uid_masked: "u".into(),
            supported_models: vec![format!("{tool_id}/deepseek-v3")],
            tier: MemberTier::T1Primary,
            channel: UpstreamChannel::ApiKey,
            enabled: true,
            priority: 1,
            quota_percent: 80,
            quota_text: "".into(),
            quota_sort_value: 80.0,
            cooldown_until_ms: None,
            is_active_on_client: Some(false),
            account_status: Some("active".into()),
            code_arts_mode: None,
            last_latency_ms: Some(400),
        };
        let pool = AccountPool {
            id: "pool-api".into(),
            slug: "api".into(),
            name: "API 池".into(),
            description: "".into(),
            scene_tag: "Agent".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: true,
            model_policies: vec![
                PoolModelPolicy {
                    model_id: "api_custom_a/deepseek-v3".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
                PoolModelPolicy {
                    model_id: "api_custom_b/deepseek-v3".into(),
                    enabled: true,
                    fallback_model_id: None,
                    claude_alias_id: None,
                    default_thinking: None,
                },
            ],
            members: vec![member("m1", "api_custom_a"), member("m2", "api_custom_b")],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "".into(),
        };

        let exposed = compute_ingress_exposed_models_with(
            Some(&AgentId::from(TargetAgentId::Opencode)),
            &["pool-api".to_string()],
            None,
            &[pool],
            1000,
            &|_| "同名厂商".to_string(),
        );
        assert_eq!(exposed.len(), 2);
        let mut ids: Vec<&str> = exposed.iter().map(|m| m.wire_model_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(
            ids,
            vec!["api_custom_a/deepseek-v3", "api_custom_b/deepseek-v3"]
        );
        assert_ne!(exposed[0].display_name, exposed[1].display_name);
        assert!(exposed.iter().all(|m| m.collision));
    }

    #[test]
    fn live_wire_registry_restores_probed_wire_id_for_unknown_models() {
        // 静态映射表未收录的实时模型：归一化后的标准 ID 往往不是上游真实 ID，
        // 实时探测登记后必须能还原出大小写敏感的真实 ID。
        let live = UpstreamModelOption {
            id: "kimi-k4-preview".into(),
            display_name: "Kimi K4 Preview".into(),
            vendor_wire_id: "Kimi-K4-Preview".into(),
            upstream_model_name: None,
            credit_multiplier: None,
            is_free: false,
            context_window: None,
            max_output_tokens: None,
            context_window_tiers: Vec::new(),
            context_source: None,
            reasoning_levels: Vec::new(),
            reasoning_level_ids: Vec::new(),
            family: "Kimi".into(),
            source: "live".into(),
        };
        register_live_wire_ids("trae_cn", std::slice::from_ref(&live));
        assert_eq!(
            resolve_vendor_wire_model_id("trae_cn", "kimi-k4-preview"),
            "Kimi-K4-Preview"
        );

        // 工具别名（qoder ↔ qoder_cn）共用同一份注册表
        register_live_wire_ids("qoder_cn", std::slice::from_ref(&live));
        assert_eq!(
            resolve_vendor_wire_model_id("qoder", "kimi-k4-preview"),
            "Kimi-K4-Preview"
        );
    }

    #[test]
    fn resolve_trae_route_meta_carries_registered_reasoning_levels() {
        let base = UpstreamModelOption {
            id: "reason-levels-base".into(),
            display_name: "Base".into(),
            vendor_wire_id: "Base-Wire".into(),
            upstream_model_name: Some("Base-Wire__dev".into()),
            credit_multiplier: None,
            is_free: false,
            context_window: None,
            max_output_tokens: None,
            context_window_tiers: Vec::new(),
            context_source: None,
            reasoning_levels: vec!["light".into(), "high".into(), "extra_high".into()],
            reasoning_level_ids: Vec::new(),
            family: "Other".into(),
            source: "live".into(),
        };
        let mut max = base.clone();
        max.id = "reason-levels-base@max".into();
        max.upstream_model_name = Some("Base-Wire__max".into());
        register_live_wire_ids("trae_cn", &[base, max]);

        let levels = |meta: TraeRouteMeta| {
            meta.reasoning_levels
                .iter()
                .map(String::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            levels(resolve_trae_route_meta("trae_cn", "reason-levels-base")),
            vec![
                "light".to_string(),
                "high".to_string(),
                "extra_high".to_string()
            ]
        );
        let max_meta = resolve_trae_route_meta("trae_cn", "reason-levels-base@max");
        assert!(max_meta.is_max);
        assert_eq!(
            levels(max_meta),
            vec![
                "light".to_string(),
                "high".to_string(),
                "extra_high".to_string()
            ],
            "@max 应继承基础模型的档位"
        );

        // 静态目录条目不是权威来源，不得登记档位
        let catalog = UpstreamModelOption {
            id: "catalog-levels-only".into(),
            display_name: "Catalog".into(),
            vendor_wire_id: "catalog-levels-only".into(),
            upstream_model_name: None,
            credit_multiplier: None,
            is_free: false,
            context_window: None,
            max_output_tokens: None,
            context_window_tiers: Vec::new(),
            context_source: None,
            reasoning_levels: vec!["high".into()],
            reasoning_level_ids: Vec::new(),
            family: "Other".into(),
            source: "catalog".into(),
        };
        register_live_wire_ids("trae_cn", &[catalog]);
        assert!(resolve_trae_route_meta("trae_cn", "catalog-levels-only")
            .reasoning_levels
            .is_empty());
    }

    #[test]
    fn doubao_reasoning_levels_registered_by_vendor_wire_id_with_ids() {
        let model = UpstreamModelOption {
            id: "doubao-2.1-pro".into(),
            display_name: "豆包 2.1 Pro".into(),
            vendor_wire_id: "person-doubao-2-1-pro".into(),
            upstream_model_name: None,
            credit_multiplier: None,
            is_free: false,
            context_window: None,
            max_output_tokens: None,
            context_window_tiers: Vec::new(),
            context_source: None,
            reasoning_levels: vec!["low".into(), "high".into()],
            reasoning_level_ids: vec!["1".into(), "3".into()],
            family: "Doubao".into(),
            source: "live".into(),
        };
        register_live_wire_ids("doubaowork", std::slice::from_ref(&model));

        // 网关实际拿到的是 vendor wire id，必须能按它查到档位与 level 值。
        assert_eq!(
            live_reasoning_levels("doubaowork", "person-doubao-2-1-pro"),
            Some(vec!["low".to_string(), "high".to_string()])
        );
        assert_eq!(
            live_reasoning_level_ids("doubaowork", "person-doubao-2-1-pro"),
            Some(vec!["1".to_string(), "3".to_string()])
        );
        // canonical id 同样可查。
        assert_eq!(
            live_reasoning_levels("doubaowork", "doubao-2.1-pro"),
            Some(vec!["low".to_string(), "high".to_string()])
        );
        // 不跨工具串号。
        assert!(live_reasoning_levels("trae_cn", "person-doubao-2-1-pro").is_none());
    }

    #[test]
    fn live_wire_registry_ignores_catalog_entries_and_keeps_static_priority() {
        // 静态兜底目录里的 wire ID 是猜测值，不得覆盖静态映射表
        let catalog = UpstreamModelOption {
            id: "deepseek-v4-pro".into(),
            display_name: "DeepSeek-V4-Pro".into(),
            vendor_wire_id: "deepseek-v4-pro".into(),
            upstream_model_name: None,
            credit_multiplier: None,
            is_free: false,
            context_window: None,
            max_output_tokens: None,
            context_window_tiers: Vec::new(),
            context_source: None,
            reasoning_levels: Vec::new(),
            reasoning_level_ids: Vec::new(),
            family: "DeepSeek".into(),
            source: "catalog".into(),
        };
        register_live_wire_ids("trae_cn", std::slice::from_ref(&catalog));
        // 静态表命中优先：仍返回静态映射的 `DeepSeek-V4-Pro`
        assert_eq!(
            resolve_vendor_wire_model_id("trae_cn", "deepseek-v4-pro"),
            "DeepSeek-V4-Pro"
        );
    }

    #[test]
    fn model_metadata_fills_context_and_output_only_when_known() {
        use crate::domain::normalize_upstream_model;
        // 命中：上下文/输出上限来自 models.dev 快照
        let known = normalize_upstream_model(
            "codearts",
            "deepseek-v4.1-flash",
            None,
            None,
            false,
            "client",
        );
        assert_eq!(known.context_window, Some(1_000_000));
        assert_eq!(known.max_output_tokens, Some(384_000));

        // 未命中：保持 None，绝不猜
        let unknown = normalize_upstream_model(
            "trae_cn",
            "codewise-nes-a4-027-aide",
            None,
            None,
            false,
            "live",
        );
        assert_eq!(unknown.context_window, None);
        assert_eq!(unknown.max_output_tokens, None);

        // 大小写不敏感（豆包静态表用展示名当 id）
        let upper = normalize_upstream_model(
            "doubaowork",
            "Doubao-Seed-2.1-Pro",
            None,
            None,
            false,
            "preset",
        );
        assert!(upper.context_window.is_some());
    }

    #[test]
    fn presets_come_from_data_file_and_cover_all_three_tools() {
        for tool in ["codearts", "lobsterai", "doubaowork"] {
            let preset = recommended_model_options_for_tool(tool);
            assert!(!preset.is_empty(), "{tool} 应有内置推荐目录");
            assert!(
                preset.iter().all(|m| m.source == "preset"),
                "{tool} 的推荐目录来源必须标成 preset"
            );
        }
        // 没有预设的工具返回空，UI 会退到静态兜底
        assert!(recommended_model_options_for_tool("workbuddy").is_empty());
        assert!(crate::domain::model_meta::known_model_count() > 20);
    }

    #[test]
    fn enrich_model_meta_preserves_existing_live_limits() {
        let live_with_limits = UpstreamModelOption {
            id: "deepseek-v4.1-flash".into(),
            display_name: "DeepSeek-V4.1-Flash".into(),
            vendor_wire_id: "deepseek-v4.1-flash".into(),
            upstream_model_name: None,
            credit_multiplier: None,
            is_free: false,
            context_window: Some(128_000),
            max_output_tokens: Some(16_384),
            context_window_tiers: Vec::new(),
            context_source: Some("live".into()),
            reasoning_levels: Vec::new(),
            reasoning_level_ids: Vec::new(),
            family: "DeepSeek".into(),
            source: "live".into(),
        };
        let enriched = enrich_model_meta(live_with_limits);
        assert_eq!(enriched.context_window, Some(128_000));
        assert_eq!(enriched.max_output_tokens, Some(16_384));

        let without_limits = UpstreamModelOption {
            id: "deepseek-v4.1-flash".into(),
            display_name: "DeepSeek-V4.1-Flash".into(),
            vendor_wire_id: "deepseek-v4.1-flash".into(),
            upstream_model_name: None,
            credit_multiplier: None,
            is_free: false,
            context_window: None,
            max_output_tokens: None,
            context_window_tiers: Vec::new(),
            context_source: None,
            reasoning_levels: Vec::new(),
            reasoning_level_ids: Vec::new(),
            family: "DeepSeek".into(),
            source: "live".into(),
        };
        let filled = enrich_model_meta(without_limits);
        assert_eq!(filled.context_window, Some(1_000_000));
        assert_eq!(filled.max_output_tokens, Some(384_000));
        assert_eq!(filled.context_source.as_deref(), Some("meta"));
    }

    #[test]
    fn live_wire_registry_ignores_preset_entries() {
        let preset = UpstreamModelOption {
            id: "preset-only-model".into(),
            display_name: "Preset Only".into(),
            vendor_wire_id: "preset-wire-id".into(),
            upstream_model_name: None,
            credit_multiplier: None,
            is_free: false,
            context_window: None,
            max_output_tokens: None,
            context_window_tiers: Vec::new(),
            context_source: None,
            reasoning_levels: Vec::new(),
            reasoning_level_ids: Vec::new(),
            family: "Test".into(),
            source: "preset".into(),
        };
        register_live_wire_ids("doubaowork", std::slice::from_ref(&preset));
        assert_eq!(live_wire_model_id("doubaowork", "preset-only-model"), None);
    }

    #[test]
    fn apply_live_context_limits_prevents_output_exceeding_context() {
        let mut opt =
            normalize_upstream_model("trae_cn", "DeepSeek-V4.1-Flash", None, None, false, "live");
        // models.dev 初始填了 1M / 384K
        assert_eq!(opt.max_output_tokens, Some(384_000));

        // 实时探测发现标准档仅 256K，384K 输出倒挂必须被清除
        apply_live_context_limits(
            &mut opt,
            Some(256_000),
            None,
            vec![
                ContextWindowTier {
                    key: "dev".into(),
                    label: "标准".into(),
                    tokens: 256_000,
                },
                ContextWindowTier {
                    key: "max".into(),
                    label: "MAX".into(),
                    tokens: 1_000_000,
                },
            ],
            "live",
        );
        assert_eq!(opt.context_window, Some(256_000));
        assert_eq!(opt.max_output_tokens, None);
        assert_eq!(opt.context_window_tiers.len(), 2);
        assert_eq!(opt.context_source.as_deref(), Some("live"));
    }

    #[test]
    fn resolve_model_limits_prefers_authoritative_live_over_preset_and_meta() {
        let mut live =
            normalize_upstream_model("trae_cn", "deepseek-v4.1-flash", None, None, false, "live");
        apply_live_context_limits(&mut live, Some(256_000), None, Vec::new(), "live");
        register_live_wire_ids("trae_cn", std::slice::from_ref(&live));

        let (ctx, out) = resolve_model_limits(Some("trae_cn"), "deepseek-v4.1-flash");
        assert_eq!(ctx, Some(256_000));
        // 384_000 > 256_000 倒挂被防护
        assert_eq!(out, None);

        // preset 不得覆盖已有的 authoritative live 条目
        let mut preset = live.clone();
        preset.source = "preset".into();
        preset.context_window = Some(512_000);
        register_live_wire_ids("trae_cn", std::slice::from_ref(&preset));
        let (ctx_after, _) = resolve_model_limits(Some("trae_cn"), "deepseek-v4.1-flash");
        assert_eq!(ctx_after, Some(256_000));
    }

    #[test]
    fn split_model_tier_suffix_only_splits_max_and_preserves_version_tags() {
        assert_eq!(
            split_model_tier_suffix("deepseek-v4.1-flash@max"),
            ("deepseek-v4.1-flash", Some("max"))
        );
        assert_eq!(
            split_model_tier_suffix("claude-3-5-sonnet-v2@20241022"),
            ("claude-3-5-sonnet-v2@20241022", None)
        );
        assert_eq!(
            resolve_vendor_wire_model_id("api_vertex", "claude-3-5-sonnet-v2@20241022"),
            "claude-3-5-sonnet-v2@20241022"
        );
        assert_eq!(
            resolve_vendor_wire_model_id("trae_cn", "deepseek-v4.1-flash@max"),
            resolve_vendor_wire_model_id("trae_cn", "deepseek-v4.1-flash")
        );
    }

    #[test]
    fn dedup_model_options_preserves_upstream_model_name_and_max_output() {
        let mut a = normalize_upstream_model(
            "trae_cn",
            "DeepSeek-V4.1-Flash-Official",
            None,
            None,
            false,
            "live",
        );
        a.id = "deepseek-v4.1-flash".into();
        a.upstream_model_name = Some("DeepSeek-V4.1-Flash__dev".into());
        a.max_output_tokens = Some(32_768);

        let mut b =
            normalize_upstream_model("trae_cn", "deepseek-v4.1-flash", None, None, false, "live");
        b.upstream_model_name = None;
        b.max_output_tokens = None;

        let deduped = dedup_model_options(vec![a, b]);
        assert_eq!(deduped.len(), 1);
        assert_eq!(
            deduped[0].upstream_model_name.as_deref(),
            Some("DeepSeek-V4.1-Flash__dev")
        );
        assert_eq!(deduped[0].max_output_tokens, Some(32_768));
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ExposedGoldenFixture {
        note: String,
        now_ms: i64,
        display_names: std::collections::BTreeMap<String, String>,
        /// 内置厂商（规范 id 与历史别名）在后端的静态显示名。
        /// 前端展示名走 i18n 词典，允许按语言不同；比对时只把这一段替换成占位符，
        /// 池名前缀、撞车后缀与模型名仍逐字节比对。
        tool_display_names: std::collections::BTreeMap<String, String>,
        cases: Vec<ExposedGoldenCase>,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ExposedGoldenCase {
        name: String,
        agent_id: TargetAgentId,
        mounted_pool_ids: Vec<String>,
        default_model_key: Option<String>,
        pools: Vec<AccountPool>,
        expected: Vec<AgentExposedModel>,
    }

    fn golden_pool(id: &str, slug: &str, name: &str, model_ids: &[&str]) -> AccountPool {
        let model_policies = model_ids
            .iter()
            .map(|model_id| PoolModelPolicy {
                model_id: (*model_id).to_string(),
                enabled: true,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            })
            .collect();
        let members = model_ids
            .iter()
            .enumerate()
            .map(|(idx, model_id)| {
                let (scoped_tid, _bare) = split_scoped_model_id(model_id);
                PoolMember {
                    id: format!("m{idx}"),
                    account_id: format!("acc-{idx}"),
                    tool_id: scoped_tid.unwrap_or("custom_api_key").to_string(),
                    label: format!("成员 {idx}"),
                    uid_masked: "u".into(),
                    supported_models: vec![(*model_id).to_string()],
                    tier: MemberTier::T1Primary,
                    channel: UpstreamChannel::OpencodeBridge,
                    enabled: true,
                    priority: idx,
                    quota_percent: 80,
                    quota_text: "".into(),
                    quota_sort_value: 80.0,
                    cooldown_until_ms: None,
                    is_active_on_client: Some(false),
                    account_status: Some("active".into()),
                    code_arts_mode: None,
                    last_latency_ms: Some(400),
                }
            })
            .collect();
        AccountPool {
            id: id.into(),
            slug: slug.into(),
            name: name.into(),
            description: "".into(),
            scene_tag: "Agent".into(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: true,
            model_policies,
            members,
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "".into(),
        }
    }

    fn build_exposed_models_golden() -> ExposedGoldenFixture {
        let now_ms = 1_000;
        let display_names: std::collections::BTreeMap<String, String> = [
            ("api_custom_a", "同名厂商"),
            ("api_custom_b", "同名厂商"),
            ("api_custom_c", "书生"),
        ]
        .into_iter()
        .map(|(id, name)| (id.to_string(), name.to_string()))
        .collect();
        let resolve = |tid: &str| {
            display_names
                .get(tid)
                .cloned()
                .unwrap_or_else(|| tool_display_name(tid))
        };
        let tool_display_names: std::collections::BTreeMap<String, String> =
            crate::providers::all()
                .iter()
                .flat_map(|provider| {
                    std::iter::once((provider.id.to_string(), provider.display_name.to_string()))
                        .chain(
                            provider.aliases.iter().map(|alias| {
                                (alias.to_string(), provider.display_name.to_string())
                            }),
                        )
                })
                .collect();

        let mut cases = Vec::new();
        let mut push_case = |name: &str,
                             agent_id: TargetAgentId,
                             pools: Vec<AccountPool>,
                             default_model_key: Option<String>| {
            let mounted_pool_ids: Vec<String> = pools.iter().map(|p| p.id.clone()).collect();
            let expected = compute_ingress_exposed_models_with(
                Some(&AgentId::from(agent_id)),
                &mounted_pool_ids,
                default_model_key.as_deref(),
                &pools,
                now_ms,
                &resolve,
            );
            cases.push(ExposedGoldenCase {
                name: name.into(),
                agent_id,
                mounted_pool_ids,
                default_model_key,
                pools,
                expected,
            });
        };

        push_case(
            "builtin-two-tools",
            TargetAgentId::Opencode,
            vec![golden_pool(
                "pool-1",
                "coding",
                "主力池",
                &["workbuddy/deepseek-v4-pro", "qoder_cn/deepseek-v4-pro"],
            )],
            None,
        );
        push_case(
            "same-model-in-two-pools",
            TargetAgentId::Opencode,
            vec![
                golden_pool("pool-1", "coding", "主力池", &["workbuddy/deepseek-v4-pro"]),
                golden_pool("pool-2", "backup", "备用池", &["workbuddy/deepseek-v4-pro"]),
            ],
            None,
        );
        push_case(
            "api-provider-display-prefix",
            TargetAgentId::Opencode,
            vec![golden_pool(
                "pool-3",
                "api",
                "API 池",
                &["api_custom_c/golden-model"],
            )],
            None,
        );
        push_case(
            "duplicate-display-names",
            TargetAgentId::Opencode,
            vec![golden_pool(
                "pool-4",
                "api-dup",
                "同名池",
                &["api_custom_a/golden-model", "api_custom_b/golden-model"],
            )],
            None,
        );
        push_case(
            "unscoped-model",
            TargetAgentId::Opencode,
            vec![golden_pool("pool-5", "bare", "裸模型池", &["golden-model"])],
            None,
        );
        push_case(
            "claude-desktop-alias",
            TargetAgentId::ClaudeDesktop,
            vec![golden_pool(
                "pool-6",
                "claude",
                "Claude 池",
                &["workbuddy/claude-sonnet-4.6", "workbuddy/golden-model"],
            )],
            None,
        );
        push_case(
            "explicit-default-model-key",
            TargetAgentId::Opencode,
            vec![golden_pool(
                "pool-7",
                "default",
                "默认池",
                &["workbuddy/deepseek-v4-pro", "qoder_cn/glm-5.3"],
            )],
            Some(make_default_model_key("pool-7", "qoder_cn/glm-5.3")),
        );

        ExposedGoldenFixture {
            note: "对外暴露模型的跨端契约：由 Rust 实现生成，前端 `src/data/mockPoolData.golden.test.ts` 用同一份输入复算并逐字段比对。改实现后用 QWITCH_WRITE_EXPOSED_GOLDEN=1 重新生成并人工 diff。".into(),
            now_ms,
            display_names,
            tool_display_names,
            cases,
        }
    }

    /// 跨端契约：对外暴露模型（`/v1/models`、客户端配置片段、界面列表共用同一套计算）。
    ///
    /// - 默认：重新计算并与仓库里的 golden fixture 逐字节比对；
    /// - `QWITCH_WRITE_EXPOSED_GOLDEN=1`：把当前实现的结果写回 fixture（确认是有意变更后再用）。
    #[test]
    fn exposed_models_golden_fixture_is_up_to_date() {
        let fixture = build_exposed_models_golden();
        let json = serde_json::to_string_pretty(&fixture).expect("serialize golden fixture");
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repo root")
            .join("src/data/__fixtures__/exposedModels.golden.json");
        if std::env::var("QWITCH_WRITE_EXPOSED_GOLDEN").as_deref() == Ok("1") {
            std::fs::create_dir_all(path.parent().expect("fixture dir")).expect("mkdir");
            std::fs::write(&path, format!("{json}\n")).expect("write golden fixture");
            return;
        }
        let committed = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!(
                "读取 golden fixture 失败（{e}）：{}；确认实现后用 QWITCH_WRITE_EXPOSED_GOLDEN=1 生成",
                path.display()
            )
        });
        assert_eq!(
            committed.trim_end(),
            json,
            "golden fixture 与当前 Rust 实现不一致：确认每一处变化都是预期的，再用 QWITCH_WRITE_EXPOSED_GOLDEN=1 重新生成并人工 diff"
        );
    }

    /// 工作区快照下发的厂商名必须与后端生成对外模型 ID 用的是同一套解析。
    #[test]
    fn collect_tool_display_names_covers_builtin_aliases_and_pool_scopes() {
        let pools = vec![golden_pool(
            "pool-1",
            "coding",
            "主力池",
            &["workbuddy/deepseek-v4-pro", "api_custom_x/golden-model"],
        )];
        let names = collect_tool_display_names(&pools, &[]);

        // 内置厂商：规范 id 与历史别名都映射到同一个显示名。
        for provider in crate::providers::all() {
            assert_eq!(
                names.get(provider.id).map(String::as_str),
                Some(provider.display_name),
                "{} 的显示名应来自内置厂商表",
                provider.id
            );
            for alias in provider.aliases {
                assert_eq!(
                    names.get(*alias).map(String::as_str),
                    Some(provider.display_name),
                    "别名 {alias} 应解析到 {} 的显示名",
                    provider.id
                );
            }
        }
        // 号池策略里出现的 scoped tool id 也要在映射里（未登记的插件由 tool_display_name 决定回退）。
        assert!(
            names.contains_key("api_custom_x"),
            "策略里的 scoped tool id 应被收集"
        );
        assert_eq!(
            names.get("custom_api_key").map(String::as_str),
            Some("Standard API")
        );
        // 每个条目都必须与后端单点解析一致，前端才不会与 `/v1/models` 漂移。
        for (tool_id, name) in &names {
            assert_eq!(name, &tool_display_name(tool_id));
        }
    }
}
