use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use crate::domain::{
    apply_live_context_limits, dedup_model_options, default_model_options_for_tool,
    normalize_upstream_model, ContextWindowTier, CredentialEnvelope, CredentialPayload,
    UpstreamModelOption,
};

/// 探测超时。
///
/// 历史实现为 4s，海外/中转上游（OpenRouter、Anthropic 兼容站、火山方舟等）
/// 在冷链路上经常超过该阈值，导致「探测失败 → 回退静态表 → 缓存锁死旧模型」。
const DISCOVERY_TIMEOUT_SECS: u64 = 10;

/// 推理探测（真的发一次补全）的超时。推理型模型哪怕只回 1 个 token，
/// 也可能先思考十几秒；沿用目录探测的 10s 会把可用 Key 判成超时。
const INFERENCE_PROBE_TIMEOUT_SECS: u64 = 20;

/// 推理探测最多换几个候选模型重试（仅限 400/404/422 这类「换模型可能好」的错误）。
const MAX_INFERENCE_PROBE_ATTEMPTS: usize = 2;

/// 各适配器写入 LocalSnapshot 时使用的键名。
/// 必须与 adapter/*.rs 中的常量保持一致，否则本机导入账号一律探测失败。
const WORKBUDDY_AUTH_FILENAME: &str = "workbuddy-desktop.info";
const WORKBUDDY_AI_AUTH_FILENAME: &str = "workbuddy-desktop-ai.info";
const WORKBUDDY_SESSION_FILENAME: &str = "session.json";
const TRAE_AUTH_ENTRIES_KEY: &str = "icube_auth_entries.json";
const TRAE_DEVICE_KEY: &str = "trae_device.json";
const QODER_MACHINE_ID_FILE: &str = "auth.machine-id";
const MINIMAX_AUTH_JSON: &str = "auth.json";
const DECRYPTED_TOKEN_FILE: &str = "decrypted_token.txt";

/// WorkBuddy 上游版本号（与 gateway 实际发起的请求保持一致）。
/// 网关侧已升级到 5.9.3，探测侧停留在 5.5.6 会被服务端版本门控拒绝。
const WORKBUDDY_USER_AGENT: &str = "WorkBuddy/5.9.3 WorkBuddy/5.9.3 CLI/2.165.0";
/// Trae CN 客户端版本号（与 adapter 中的 DEFAULT_TRAE_APP_VERSION 对齐）。
const TRAE_APP_VERSION: &str = "3.4.22";
const TRAE_SOLO_CLIENT_VERSION: &str = "0.1.69";
const TRAE_SOLO_CLIENT_VERSION_CODE: &str = "20260917";
const TRAE_APP_ID: &str = "6eefa01c-1036-4c7e-9ca5-d891f63bfcd8";
const TRAE_CHAT_FUNCTIONS: &[&str] = &[
    "chat_v3",
    "solo_work_lite",
    "solo_agent",
    "solo_agent_lite",
    "solo_coder",
];
/// 有道龙虾服务端（与 adapter/lobsterai.rs 保持一致）
const LOBSTERAI_SERVER_BASE: &str = "https://lobsterai-server.youdao.com";
const LOBSTERAI_USER_AGENT: &str = "LobsterAI/2026.11.20";
const LOBSTERAI_CLIENT_VERSION: &str = "2026.11.20";
const LOBSTERAI_CLIENT_CAPABILITIES: &str =
    "virtual-models-v1,kimi-k3-agentic-v1,thinking-level-control-v1,upstream-error-details-v1,context-window-selection-v1";
/// 豆包工作 `brief_list` 动作条查询使用的官方 bot_id
const DOUBAO_BRIEF_LIST_BOT_ID: &str = "7338286299411103781";

pub(crate) fn discovery_http_client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(DISCOVERY_TIMEOUT_SECS))
                .redirect(crate::adapter::common::same_host_redirect_policy())
                .build()
                .map_err(|e| format!("ERR_MODEL_PROBE_HTTP_CLIENT_FAILED|{e}"))
        })
        .clone()
}

/// 推理探测单独用更长的超时：/models 只是列目录，秒级返回；而真实补全哪怕只要 1 个
/// token，推理型模型也可能先「想」十几秒。沿用 10s 的目录超时会把可用 Key 判成超时。
fn inference_http_client() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(INFERENCE_PROBE_TIMEOUT_SECS))
                .redirect(crate::adapter::common::same_host_redirect_policy())
                .build()
                .map_err(|e| format!("ERR_MODEL_INFER_HTTP_CLIENT_FAILED|{e}"))
        })
        .clone()
}

/// 推理探测的候选模型：显式指定 > 该 Key 自己列出的模型 > 厂商预设模型。
///
/// 显式指定时只探测该模型（用户就是想知道这一个通不通），不再拿别的模型顶替；
/// 否则去重后最多取 3 个，实际只会用到前 `MAX_INFERENCE_PROBE_ATTEMPTS` 个。
fn candidate_probe_models(
    explicit: Option<&str>,
    fallback_models: &[crate::domain::ApiManualModelEntry],
    discovered: &[UpstreamModelOption],
) -> Vec<String> {
    fn push(out: &mut Vec<String>, candidate: Option<&str>) {
        let Some(id) = candidate.map(str::trim).filter(|s| !s.is_empty()) else {
            return;
        };
        if !out.iter().any(|existing| existing == id) {
            out.push(id.to_string());
        }
    }

    let mut out: Vec<String> = Vec::new();
    if let Some(id) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(id.to_string());
        return out;
    }
    for m in discovered {
        let wire = m.vendor_wire_id.trim();
        push(&mut out, Some(if wire.is_empty() { &m.id } else { wire }));
    }
    for m in fallback_models {
        let wire = m.vendor_wire_id.as_deref().map(str::trim).unwrap_or("");
        push(&mut out, Some(if wire.is_empty() { &m.id } else { wire }));
    }

    out.truncate(3);
    out
}

/// 判断是否为应被过滤的噪声变体。
///
/// 历史实现包含 `lower.ends_with("-max")`，把 `qwen4-max`、`qwen3.8-max`、
/// `gpt-4-max` 等**正常主力模型**一并过滤掉。静态目录里这些模型是明确存在的
/// （见 domain/pools.rs 的 qoder_cn / trae_cn 目录），一旦实时探测把它们滤掉，
/// 实时结果反而比静态兜底更差 —— 这正是「部分工具模型不完整」的直接原因之一。
/// 现已移除该规则；噪声过滤只保留自动路由、搜索/子智能体等确实不应作为
/// 手动可选模型的伪条目。
fn is_noise_variant_id(raw_id: &str) -> bool {
    let lower = raw_id.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower == "default"
        // 纯自动路由入口（不是可选模型）
        || lower == "auto"
        || lower.contains("_advisor")
        || lower.ends_with("-auto")
        || lower.contains("subagent")
        || lower.contains("sub_agent")
        || lower.contains("search_agent")
        || lower == "sagitta"
        || lower == "aquila"
        || lower == "doubao-for-auto"
        || lower == "minimax-image"
        || lower.starts_with("minimax-hailuo")
        // Trae 内部测试/变体/自定义槽位/搜索子代理
        || lower.ends_with("__dev")
        || lower.ends_with("__max")
        || lower.starts_with("custom_model")
        || lower.contains("explore-agent")
        || lower.starts_with("file-search")
        // WorkBuddy 多模态/补全/内部路由预设
        || lower.contains("-video-")
        || lower.ends_with("-video")
        || lower.contains("-image-")
        || lower.ends_with("-image")
        || lower.starts_with("codewise-")
        || lower == "completion"
        || lower == "completions"
        || lower.ends_with("-completion")
        || lower.ends_with("-completions")
        || lower.starts_with("default-1.")
        || lower.starts_with("hy4-preview-")
        || matches!(
            lower.as_str(),
            "fast-model" | "balanced-model" | "deep-model" | "quick-answer" | "wb-lite"
        )
}

/// 一次账号模型探测的结果。
///
/// 关键点：必须区分「实时探测成功」与「回退到静态目录」。
/// 历史实现把两者混为一谈，导致回退出来的静态表被当作探测成功写入缓存，
/// 并向前端弹出绿色的「已完成全部上游账号真实模型目录探测」——
/// 用户看到的是一次**并不存在**的成功。
#[derive(Debug, Clone)]
pub struct ProbeOutcome {
    /// 最终可用的模型列表（实时或回退）。
    pub models: Vec<UpstreamModelOption>,
    /// 数据来源："live"（本次实时探测）/ "cache"（本机二级目录缓存）/ "catalog"（静态兜底目录）。
    pub source: &'static str,
    /// 实时探测失败时的原因，用于向用户如实反馈。
    pub error: Option<String>,
}

impl ProbeOutcome {
    fn live(models: Vec<UpstreamModelOption>) -> Self {
        Self {
            models,
            source: "live",
            error: None,
        }
    }

    /// 来自本机客户端的权威目录（例如码道的内核配置）。
    /// 它不是 HTTP 实时探测，但同样是该账号的真实可用模型，允许落库。
    fn from_client(models: Vec<UpstreamModelOption>) -> Self {
        Self {
            models,
            source: "client",
            error: None,
        }
    }

    fn fallback(
        models: Vec<UpstreamModelOption>,
        source: &'static str,
        error: Option<String>,
    ) -> Self {
        Self {
            models,
            source,
            error,
        }
    }

    /// 是否为本次实时探测的真实结果（只有它才允许写入 live 缓存）。
    pub fn is_live(&self) -> bool {
        self.source == "live"
    }

    /// 是否为「可落库的权威目录」：实时探测，或本机客户端自带的真实清单。
    /// 回退的 cache / catalog 永远不算。
    pub fn is_authoritative(&self) -> bool {
        matches!(self.source, "live" | "client")
    }
}

fn as_opt_f64(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// magpie 的 provider 目录缓存候选路径。
///
/// magpie 在 macOS/Linux 上写 `~/.config/magpie/`；Windows 原生构建按 Electron 惯例
/// 落在 `%APPDATA%\magpie\`（个别版本用 `%LOCALAPPDATA%`）。此前只拼 `~/.config`，
/// 导致 Windows 上这条「二级真实目录缓存」永远命不中，模型列表只能退回内置/在线探测。
fn magpie_provider_cache_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        paths.push(
            PathBuf::from(home)
                .join(".config")
                .join("magpie")
                .join("plugin-providers.json"),
        );
    }
    if let Some(roaming) = std::env::var_os("APPDATA") {
        paths.push(
            PathBuf::from(roaming)
                .join("magpie")
                .join("plugin-providers.json"),
        );
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        paths.push(
            PathBuf::from(local)
                .join("magpie")
                .join("plugin-providers.json"),
        );
    }
    paths
}

/// 解析多档位上下文窗口对象（如 Trae `{"dev": 256000, "max": 1000000}`），按 tokens 升序去重。
fn parse_context_window_tiers(val: &Value) -> Vec<ContextWindowTier> {
    let Some(map) = val.as_object() else {
        return Vec::new();
    };
    let mut tiers = Vec::new();
    let mut seen_keys = HashSet::new();
    for (k, v) in map {
        let key = k.trim().to_ascii_lowercase();
        if key.is_empty() || !seen_keys.insert(key.clone()) {
            continue;
        }
        let Some(tokens) = v.as_u64().filter(|&n| n > 0) else {
            continue;
        };
        tiers.push(ContextWindowTier {
            // label 保持语言无关（上游档位 key），展示侧按 key 查词典；
            // 写死中文会让英文界面直接漏出。
            label: key.clone(),
            key,
            tokens,
        });
    }
    tiers.sort_by(|a, b| a.tokens.cmp(&b.tokens).then_with(|| a.key.cmp(&b.key)));
    tiers
}

/// 仅当多档位存在至少两个不同的有效 token 上限时，才视为真多档位（过滤 dev == max 同值伪多档）。
fn has_distinct_tiers(tiers: &[ContextWindowTier]) -> bool {
    let mut distinct = HashSet::new();
    for t in tiers {
        if t.tokens > 0 {
            distinct.insert(t.tokens);
            if distinct.len() >= 2 {
                return true;
            }
        }
    }
    false
}

/// 解析 Trae `reasoning_effort_config.options` 中本网关认识的档位（上游拼写）。
/// 条目没有该配置或全部是未知档位时返回空，表示「不发 reasoning_effort，用上游默认」。
fn extract_trae_reasoning_levels(obj: &Map<String, Value>) -> Vec<String> {
    let Some(options) = obj
        .get("reasoning_effort_config")
        .and_then(|cfg| cfg.get("options"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut levels: Vec<String> = Vec::new();
    for option in options {
        let Some(name) = option.as_str().map(str::trim) else {
            continue;
        };
        let understood = matches!(name, "light" | "medium" | "high" | "extra_high" | "max");
        if understood && !levels.iter().any(|existing| existing == name) {
            levels.push(name.to_string());
        }
    }
    levels
}

/// 从 Trae `model_detail_list` 中提取指定后缀（`__dev` / `__max`）的 `(model_name, max_tokens)`。
fn extract_trae_detail_limit(
    obj: &Map<String, Value>,
    suffix: &str,
) -> Option<(String, Option<u64>)> {
    let list = obj.get("model_detail_list")?.as_array()?;
    for item in list {
        let Some(name) = item
            .get("model_name")
            .or_else(|| item.get("config_name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if name.to_ascii_lowercase().ends_with(suffix) {
            let max_out = [
                item.get("max_tokens"),
                item.get("max_output_tokens"),
                item.get("maxTokens"),
            ]
            .into_iter()
            .flatten()
            .find_map(|v| v.as_u64().filter(|&n| n > 0));
            return Some((name.to_string(), max_out));
        }
    }
    None
}

/// 从上游模型 JSON 节点提取实测上下文窗口、最大输出与多档位信息。
fn extract_live_context_limits(obj: &Value) -> (Option<u64>, Option<u64>, Vec<ContextWindowTier>) {
    let tiers = obj
        .get("context_window_tokens")
        .map(parse_context_window_tiers)
        .unwrap_or_default();

    let scalar_ctx = [
        obj.pointer("/limit/context"),
        obj.get("context_window"),
        obj.get("contextWindow"),
        obj.get("context_length"),
        obj.get("contextLength"),
        obj.get("max_context_length"),
        obj.get("maxContextLength"),
        obj.get("max_context_tokens"),
        obj.get("maxContextTokens"),
        obj.get("max_input_tokens"),
        obj.get("maxInputTokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_u64().filter(|&n| n > 0));

    // Trae 网关 `chat_v3` 当前命中标准档（dev），因此多档位存在时以 dev 档或最小档作为有效默认上下文
    let effective_ctx = if !tiers.is_empty() {
        tiers
            .iter()
            .find(|t| t.key == "dev")
            .or_else(|| tiers.first())
            .map(|t| t.tokens)
    } else {
        scalar_ctx
    };

    let max_out = [
        obj.pointer("/limit/output"),
        obj.get("max_output_tokens"),
        obj.get("maxOutputTokens"),
        obj.get("max_tokens"),
        obj.get("maxTokens"),
        obj.get("max_completion_tokens"),
        obj.get("maxCompletionTokens"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_u64().filter(|&n| n > 0));

    (effective_ctx, max_out, tiers)
}

/// 从本地 magpie provider 缓存读取已探测的线上模型目录（二级真实目录缓存）
pub fn load_magpie_provider_models(tool_id: &str) -> Option<Vec<UpstreamModelOption>> {
    let provider = crate::providers::find(tool_id)?;
    // 历史别名（trae/qoder）也要能读到同一份本机缓存；`find` 已覆盖别名。
    if provider.id != crate::providers::canonical_id(tool_id) {
        return None;
    }
    let provider_id = provider.discovery_provider_id?;

    let raw = magpie_provider_cache_paths()
        .into_iter()
        .find_map(|p| std::fs::read_to_string(p).ok())?;
    let root: Value = serde_json::from_str(&raw).ok()?;
    let providers = root.as_array()?;

    let entry = providers
        .iter()
        .find(|item| item.get("id").and_then(|v| v.as_str()) == Some(provider_id))?;
    let models = entry.get("models").and_then(|v| v.as_array())?;

    let mut parsed = Vec::new();
    for m in models {
        let Some(raw_id) = m.get("id").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        if is_noise_variant_id(raw_id) {
            continue;
        }
        let display = m.get("name").and_then(|v| v.as_str());
        let rate = as_opt_f64(m.get("rate"));
        let is_free = m.get("free").and_then(|v| v.as_bool()).unwrap_or(false)
            || rate.is_some_and(|r| r == 0.0 && raw_id.contains("free"));
        let mut opt = normalize_upstream_model(tool_id, raw_id, display, rate, is_free, "cache");
        let (ctx, max_out, tiers) = extract_live_context_limits(m);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        parsed.push(opt);
    }

    let deduped = dedup_model_options(parsed);
    if deduped.is_empty() {
        None
    } else {
        Some(deduped)
    }
}

/// 解析 WorkBuddy `/v3/config` 真实响应中的可用模型列表。
///
/// 历史实现只要在 `data.agents` 中命中名为 `cli` 的 agent，就**只输出该 agent
/// 的模型**并丢弃 `data.models` 中的其余条目 —— 服务端按 agent 维度下发模型时，
/// `data.models` 往往包含其它 agent/端（web、ide 等）之外的完整目录，于是实时
/// 探测结果天然少于静态兜底。现改为：**合并 `data.models` 全量条目**，并把
/// `cli` agent 声明的模型排到最前（CLI 场景优先），不再丢弃任何条目。
pub fn parse_workbuddy_v3_config(body: &Value) -> Vec<UpstreamModelOption> {
    parse_workbuddy_v3_config_for("workbuddy", body)
}

fn parse_workbuddy_credits_rate(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix('x')
        .or_else(|| trimmed.strip_prefix('X'))
        .unwrap_or(trimmed);
    rest.split_whitespace()
        .next()
        .and_then(|token| token.parse::<f64>().ok())
}

pub fn parse_workbuddy_v3_config_for(tool_id: &str, body: &Value) -> Vec<UpstreamModelOption> {
    let data = body.get("data").unwrap_or(body);
    let mut cli_model_ids: Vec<String> = Vec::new();
    let mut fallback_agent_ids: Vec<String> = Vec::new();
    if let Some(agents) = data.get("agents").and_then(|v| v.as_array()) {
        for ag in agents {
            let name = ag.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let Some(arr) = ag.get("models").and_then(|v| v.as_array()) else {
                continue;
            };
            let ids: Vec<String> = arr
                .iter()
                .filter_map(|v| {
                    v.as_str()
                        .map(ToOwned::to_owned)
                        .or_else(|| v.get("id").and_then(|x| x.as_str()).map(ToOwned::to_owned))
                })
                .collect();
            if ids.is_empty() {
                continue;
            }
            if name.eq_ignore_ascii_case("cli") {
                cli_model_ids.extend(ids);
            } else {
                fallback_agent_ids.extend(ids);
            }
        }
    }

    let mut details_by_id: HashMap<String, &Value> = HashMap::new();
    let mut ordered_models: Vec<(String, Option<&Value>)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 先收全量 `data.models`（数组或对象两种形态都支持）
    match data.get("models") {
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(id) = item
                    .get("id")
                    .or_else(|| item.get("modelId"))
                    .and_then(|v| v.as_str())
                {
                    details_by_id.insert(id.to_string(), item);
                    if seen.insert(id.to_string()) {
                        ordered_models.push((id.to_string(), Some(item)));
                    }
                }
            }
        }
        Some(Value::Object(map)) => {
            for (k, item) in map {
                details_by_id.insert(k.clone(), item);
                if seen.insert(k.clone()) {
                    ordered_models.push((k.clone(), Some(item)));
                }
            }
        }
        _ => {}
    }

    // CLI agent 声明的模型排前（CLI 场景优先），已存在的不重复插入
    let mut ordered: Vec<(String, Option<&Value>)> = Vec::with_capacity(ordered_models.len());
    let mut ordered_seen: HashSet<String> = HashSet::new();
    for id in cli_model_ids.iter().chain(fallback_agent_ids.iter()) {
        if ordered_seen.insert(id.clone()) {
            let detail = details_by_id.get(id).copied();
            ordered.push((id.clone(), detail));
        }
    }
    for (id, detail) in ordered_models {
        if ordered_seen.insert(id.clone()) {
            ordered.push((id, detail));
        }
    }

    let mut out = Vec::new();
    for (raw_id, detail_opt) in ordered {
        let trimmed_id = raw_id.trim();
        if is_noise_variant_id(trimmed_id) {
            continue;
        }
        let enabled = detail_opt
            .and_then(|d| d.get("enabled").or_else(|| d.get("enable")))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !enabled {
            continue;
        }
        let kind = detail_opt
            .and_then(|d| d.get("type"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        if matches!(
            kind.as_deref(),
            Some("image" | "video" | "audio" | "speech" | "embedding")
        ) {
            continue;
        }
        let display = detail_opt.and_then(|d| {
            d.get("name")
                .or_else(|| d.get("displayName"))
                .or_else(|| d.get("modelName"))
                .and_then(|v| v.as_str())
        });
        let rate = detail_opt.and_then(|d| {
            as_opt_f64(
                d.get("rate")
                    .or_else(|| d.get("creditRate"))
                    .or_else(|| d.get("multiplier"))
                    .or_else(|| d.get("priceFactor")),
            )
            .or_else(|| {
                // 国际版 `/v3/config` 用 `"credits": "x0.15"` / `"x1.33 credits"` 表示倍率。
                (tool_id == "workbuddy_ai")
                    .then(|| {
                        d.get("credits")
                            .and_then(|v| v.as_str())
                            .and_then(parse_workbuddy_credits_rate)
                    })
                    .flatten()
            })
        });
        let is_free = detail_opt
            .and_then(|d| d.get("free").or_else(|| d.get("isFree")))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || rate.is_some_and(|r| r == 0.0 && raw_id.contains("free"));
        let mut opt = normalize_upstream_model(tool_id, &raw_id, display, rate, is_free, "live");
        if let Some(detail) = detail_opt {
            let (ctx, max_out, tiers) = extract_live_context_limits(detail);
            apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        }
        out.push(opt);
    }

    dedup_model_options(out)
}

/// 解析 Qoder CN `/algo/api/v2/model/list?Encode=1` 真实响应。
///
/// 历史实现只遍历 `["app", "chat"]` 两个写死的场景桶，`code` / `agent` / `quest` /
/// `cli` 等桶里的模型全部被丢弃。现改为遍历 `data` 下**所有**值为数组的场景桶。
pub fn parse_qoder_model_list(body: &Value) -> Vec<UpstreamModelOption> {
    if body.get("success").and_then(Value::as_bool) == Some(false)
        || body
            .get("code")
            .and_then(Value::as_i64)
            .is_some_and(|c| c != 0)
    {
        return Vec::new();
    }
    let listing = body.get("data").unwrap_or(body);
    let mut combined: Vec<&Value> = Vec::new();
    let mut seen_keys = HashSet::new();

    // `data` 既可能是「场景名 -> 模型数组」的对象，也可能直接是模型数组。
    let mut scenes: Vec<(&str, &Value)> = Vec::new();
    match listing {
        Value::Object(map) => {
            for (scene, value) in map {
                if value.is_array() {
                    scenes.push((scene.as_str(), value));
                }
            }
        }
        Value::Array(arr) => {
            scenes.push(("", listing));
            let _ = arr;
        }
        _ => {}
    }

    // 场景顺序决定模型展示顺序：优先「对话/应用」场景（用户日常主用），
    // 其次编码场景，最后是 agent / quest 等附加场景。
    // 不排序的话 serde_json 的 BTreeMap 会按字母序把 `agent` 排在 `chat` 前面，
    // 导致对话主力模型被挤到列表末尾。
    scenes.sort_by_key(|(scene, _)| match *scene {
        "chat" => 0,
        "app" => 1,
        "code" => 2,
        "agent" => 3,
        "cli" => 4,
        "quest" => 5,
        _ => 6,
    });

    for (_scene, arr) in scenes {
        let Some(items) = arr.as_array() else {
            continue;
        };
        for item in items {
            let enabled = item.get("enable").and_then(|v| v.as_bool()).unwrap_or(true);
            if !enabled {
                continue;
            }
            let Some(key) = item.get("key").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            if is_noise_variant_id(key) {
                continue;
            }
            if seen_keys.insert(key.to_string()) {
                combined.push(item);
            }
        }
    }

    let mut out = Vec::new();
    for item in combined {
        let Some(key) = item.get("key").and_then(|v| v.as_str()).map(str::trim) else {
            continue;
        };
        let display = item.get("display_name").and_then(|v| v.as_str());
        let price = as_opt_f64(item.get("price_factor").or_else(|| item.get("priceFactor")));
        let promo = item.get("promotion").or_else(|| item.get("prommotion"));
        let promo_active = promo
            .and_then(|p| p.get("active"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let promo_before = promo.and_then(|p| {
            as_opt_f64(
                p.get("before_promotion_price_factor")
                    .or_else(|| p.get("beforePromotionPriceFactor")),
            )
        });
        let is_free = match price {
            Some(0.0) => !(promo_active && promo_before.is_some_and(|b| b > 0.0)),
            Some(_) => false,
            None => item
                .get("is_free")
                .or_else(|| item.get("isFree"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        };
        let mut opt = normalize_upstream_model("qoder_cn", key, display, price, is_free, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(item);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    }

    dedup_model_options(out)
}

fn parse_trae_consumption_rate(obj: &Map<String, Value>) -> Option<f64> {
    if let Some(raw_cfg) = obj.get("display_contact_config") {
        let owned_cfg: Option<Value> = match raw_cfg {
            Value::String(s) => serde_json::from_str::<Value>(s.trim()).ok(),
            Value::Object(_) => Some(raw_cfg.clone()),
            _ => None,
        };
        if let Some(cfg) = owned_cfg.as_ref().filter(|v| v.is_object()) {
            if cfg
                .pointer("/discount/enable")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                if let Some(rate) = as_opt_f64(cfg.pointer("/discount/data/consumption_rate")) {
                    return Some(rate);
                }
            }
            if cfg
                .pointer("/consumption_rate/enable")
                .and_then(Value::as_bool)
                != Some(false)
            {
                if let Some(rate) = as_opt_f64(cfg.pointer("/consumption_rate/data/rate")) {
                    return Some(rate);
                }
            }
        }
    }
    as_opt_f64(
        obj.get("rate")
            .or_else(|| obj.get("price_factor"))
            .or_else(|| obj.get("credit_cost")),
    )
}

fn push_trae_config_entry(obj: &Map<String, Value>, out: &mut Vec<UpstreamModelOption>) {
    let Some(raw_id) = obj
        .get("config_name")
        .or_else(|| obj.get("model_name"))
        .or_else(|| obj.get("model"))
        .or_else(|| obj.get("id"))
        .or_else(|| obj.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    if raw_id.contains(' ') || is_noise_variant_id(raw_id) {
        return;
    }
    if let Some(usage) = obj
        .get("usage")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if usage != "chat_completion" {
            return;
        }
    }
    if obj.get("config_switch").and_then(Value::as_bool) == Some(false)
        || obj.get("status").and_then(Value::as_bool) == Some(false)
        || obj.get("is_invisible_to_user").and_then(Value::as_bool) == Some(true)
    {
        return;
    }
    let enabled = obj
        .get("enabled")
        .or_else(|| obj.get("enable"))
        .or_else(|| obj.get("available"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !enabled {
        return;
    }
    let is_enterprise = obj.get("config_source").and_then(Value::as_i64) == Some(2);
    if !is_enterprise {
        let is_custom = obj.get("is_custom_model").and_then(Value::as_bool) == Some(true)
            || obj
                .get("display_config")
                .and_then(|d| d.get("is_custom_model"))
                .and_then(Value::as_bool)
                == Some(true);
        if is_custom || raw_id.to_ascii_lowercase().starts_with("custom_model") {
            return;
        }
    }

    let display = obj
        .get("display_name")
        .or_else(|| obj.get("displayName"))
        .or_else(|| {
            obj.get("display_config")
                .and_then(|d| d.get("display_name"))
        })
        .or_else(|| obj.get("name"))
        .and_then(Value::as_str);
    let rate = parse_trae_consumption_rate(obj);
    let is_free = obj
        .get("free")
        .or_else(|| obj.get("is_free"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut opt = normalize_upstream_model("trae_cn", raw_id, display, rate, is_free, "live");
    opt.reasoning_levels = extract_trae_reasoning_levels(obj);
    let obj_val = Value::Object(obj.clone());
    let (ctx, max_out, tiers) = extract_live_context_limits(&obj_val);
    apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");

    let dev_detail = extract_trae_detail_limit(obj, "__dev");
    let max_detail = extract_trae_detail_limit(obj, "__max");
    if let Some((dev_name, dev_max_out)) = dev_detail {
        opt.upstream_model_name = Some(dev_name);
        if let Some(m) = dev_max_out {
            opt.max_output_tokens = Some(m);
        }
        if let (Some(c), Some(o)) = (opt.context_window, opt.max_output_tokens) {
            if o > c {
                opt.max_output_tokens = None;
            }
        }
    }

    let dev_ctx = opt
        .context_window_tiers
        .iter()
        .find(|t| t.key == "dev")
        .map(|t| t.tokens)
        .or(opt.context_window)
        .unwrap_or(0);
    let max_ctx = opt
        .context_window_tiers
        .iter()
        .find(|t| t.key == "max")
        .map(|t| t.tokens)
        .unwrap_or(0);

    if !has_distinct_tiers(&opt.context_window_tiers) {
        opt.context_window_tiers.clear();
    }

    if let Some((max_name, max_out_limit)) = max_detail {
        if max_ctx > dev_ctx && max_ctx > 0 {
            opt.context_window_tiers.clear();
            let mut max_opt = opt.clone();
            max_opt.id = format!("{}@max", opt.id);
            max_opt.display_name = format!("{} (MAX)", opt.display_name);
            max_opt.upstream_model_name = Some(max_name);
            max_opt.context_window = Some(max_ctx);
            max_opt.max_output_tokens = max_out_limit.or(opt.max_output_tokens);
            if let (Some(c), Some(o)) = (max_opt.context_window, max_opt.max_output_tokens) {
                if o > c {
                    max_opt.max_output_tokens = None;
                }
            }
            max_opt.context_window_tiers.clear();
            max_opt.context_source = Some("live".to_string());
            out.push(opt);
            out.push(max_opt);
            return;
        }
    }

    out.push(opt);
}

/// 解析 Trae CN `/api/ide/v1/batch_get_detail_param` 与 `/get_detail_param` 响应。
///
/// 仅读取 `function_configs[].config_info_list[]` 或顶层 `config_info_list[]`，
/// 与 Trae IDE 客户端模型选择器对齐（不递归进入 `model_detail_list`，
/// 并剔除 `is_invisible_to_user`、非 `chat_completion`、已停用及个人自定义槽位）。
pub fn parse_trae_detail_param(body: &Value) -> Vec<UpstreamModelOption> {
    let mut raw = Vec::new();
    let collect_list = |arr: &[Value], raw: &mut Vec<UpstreamModelOption>| {
        for item in arr {
            if let Some(obj) = item.as_object() {
                push_trae_config_entry(obj, raw);
            }
        }
    };
    for groups in [
        body.get("function_configs").and_then(Value::as_array),
        body.pointer("/data/function_configs")
            .and_then(Value::as_array),
    ]
    .into_iter()
    .flatten()
    {
        for group in groups {
            if let Some(list) = group.get("config_info_list").and_then(Value::as_array) {
                collect_list(list, &mut raw);
            }
        }
    }
    for list in [
        body.get("config_info_list").and_then(Value::as_array),
        body.pointer("/data/config_info_list")
            .and_then(Value::as_array),
    ]
    .into_iter()
    .flatten()
    {
        collect_list(list, &mut raw);
    }
    dedup_model_options(raw)
}

/// 解析 MiniMax Code CN `/mavis/api/v1/models` 响应。
///
/// 实际线上接口返回 `providers[].config.models` 为 JSON Object（以模型 id 为 key，
/// 配合可选 `model_order` 排序数组）；同时兼容历史/测试的 JSON Array 与扁平 `data.models`。
pub fn parse_minimax_models(body: &Value) -> Vec<UpstreamModelOption> {
    let root = body.get("data").unwrap_or(body);
    let mut out = Vec::new();

    let push_entry = |raw_id: &str, m: &Value, out: &mut Vec<UpstreamModelOption>| {
        let raw_id = raw_id.trim();
        if is_noise_variant_id(raw_id) {
            return;
        }
        let enabled = m
            .get("enabled")
            .or_else(|| m.get("enable"))
            .or_else(|| m.get("available"))
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        if !enabled {
            return;
        }
        let kind = m
            .get("type")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .map(str::to_ascii_lowercase);
        if matches!(
            kind.as_deref(),
            Some("image" | "video" | "speech" | "audio" | "embedding")
        ) {
            return;
        }
        let display = m.get("name").and_then(|v| v.as_str());
        let mut opt =
            normalize_upstream_model("minimax_code_cn", raw_id, display, Some(0.0), false, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(m);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    };

    let push_models =
        |models: &Value, order_val: Option<&Value>, out: &mut Vec<UpstreamModelOption>| {
            if let Some(obj) = models.as_object() {
                let mut ordered_keys: Vec<String> = Vec::new();
                let mut seen = HashSet::new();
                if let Some(order_arr) = order_val.and_then(|v| v.as_array()) {
                    for k in order_arr.iter().filter_map(|v| v.as_str()) {
                        if obj.contains_key(k) && seen.insert(k.to_string()) {
                            ordered_keys.push(k.to_string());
                        }
                    }
                }
                for k in obj.keys() {
                    if seen.insert(k.clone()) {
                        ordered_keys.push(k.clone());
                    }
                }
                for k in ordered_keys {
                    if let Some(m) = obj.get(&k) {
                        push_entry(&k, m, out);
                    }
                }
                return;
            }
            if let Some(arr) = models.as_array() {
                for m in arr {
                    let Some(raw_id) = m.get("id").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    push_entry(raw_id, m, out);
                }
            }
        };

    if let Some(providers) = root.get("providers").and_then(|v| v.as_array()) {
        // 若存在 providerId == "minimax" 的主条目则优先解析它，否则回退遍历全部 provider
        let minimax_providers: Vec<&Value> = providers
            .iter()
            .filter(|p| {
                p.get("providerId").and_then(|v| v.as_str()) == Some("minimax")
                    || p.get("name").and_then(|v| v.as_str()) == Some("minimax")
            })
            .collect();
        let target_providers: Vec<&Value> = if minimax_providers.is_empty() {
            providers.iter().collect()
        } else {
            minimax_providers
        };
        for prov in target_providers {
            if let Some(models) = prov.pointer("/config/models") {
                push_models(models, prov.pointer("/config/model_order"), &mut out);
            }
        }
    }
    // 扁平结构：`data.models` / 根级 `models`
    for key in ["models", "model_list"] {
        if let Some(models) = root.get(key) {
            push_models(models, root.get("model_order"), &mut out);
        }
    }

    dedup_model_options(out)
}

/// 从常见响应结构中提取模型数组。
///
/// 兼容 `data` / `models` / `items` / `list` 以及根级数组，
/// 单条模型的 id 支持 `id` / `model` / `name`。
pub fn parse_openai_models_list(tool_id: &str, body: &Value) -> Vec<UpstreamModelOption> {
    let arr = ["data", "models", "items", "list"]
        .iter()
        .find_map(|k| body.get(*k).and_then(|v| v.as_array()))
        .or_else(|| body.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for m in arr {
        let Some(raw_id) = m
            .get("id")
            .or_else(|| m.get("model"))
            .or_else(|| m.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
        else {
            continue;
        };
        if raw_id.is_empty() {
            continue;
        }
        let display = m
            .get("display_name")
            .or_else(|| m.get("name"))
            .or_else(|| m.get("displayName"))
            .and_then(|v| v.as_str());
        let mut opt = normalize_upstream_model(tool_id, raw_id, display, None, false, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(&m);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    }
    dedup_model_options(out)
}

/// 拼接 OpenAI 兼容的 `/models` 端点。
///
/// 历史实现只在 `base_url` 以 `/v1` 结尾时才避免重复拼接，导致智谱
/// `/api/paas/v4`、火山方舟 `/api/v3`、Gemini `/v1beta/openai` 被拼成
/// `/v4/v1/models` 之类的非法路径并 404。现改为：路径中**任一段**已是版本号
/// （`v1` / `v3` / `v4` / `v1beta` …）时直接追加 `/models`。
pub fn build_models_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let path_part = trimmed
        .split_once("://")
        .map(|(_, rest)| rest.split_once('/').map(|(_, p)| p).unwrap_or(""))
        .unwrap_or(trimmed);
    let has_version = path_part.split('/').any(|seg| {
        let s = seg.to_ascii_lowercase();
        s.len() > 1 && s.starts_with('v') && s[1..].starts_with(|c: char| c.is_ascii_digit())
    });
    if has_version {
        format!("{trimmed}/models")
    } else {
        format!("{trimmed}/v1/models")
    }
}

/// 判断自定义网关是否使用 Anthropic 风格鉴权（`x-api-key` + `anthropic-version`）。
fn is_anthropic_style_base(base_url: &str) -> bool {
    base_url.to_ascii_lowercase().contains("anthropic")
}

fn extract_snapshot_file_json(files: &HashMap<String, String>, key: &str) -> Option<Value> {
    let b64 = files.get(key)?;
    let bytes = BASE64.decode(b64).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn extract_snapshot_plain_string(files: &HashMap<String, String>, key: &str) -> Option<String> {
    let b64 = files.get(key)?;
    let bytes = BASE64.decode(b64).ok()?;
    let s = String::from_utf8(bytes).ok()?.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// WorkBuddy 探测所需参数。
#[derive(Debug, Clone)]
struct WorkBuddyProbeParams {
    endpoint: String,
    token: String,
    uid: String,
    domain: Option<String>,
    enterprise_id: Option<String>,
}

/// WorkBuddy 探测所需参数：`(endpoint, token, uid, domain, enterprise_id)`。
///
/// 历史实现只认 `session.json`，而适配器实际写入的是 `workbuddy-desktop.info`，
/// 导致**所有本机导入的 WorkBuddy 账号**探测必然返回 `None`。
/// 现按适配器的真实键名读取，并用 `decrypted_token.txt`（适配器解密后落盘）
/// 作为 token 来源（`auth.accessToken` 在磁盘上是 sym-v1 密文对象，不可直读）。
fn extract_workbuddy_probe_params(cred: &CredentialEnvelope) -> Option<WorkBuddyProbeParams> {
    let tool_id = cred.tool_id.as_str();
    let is_ai = tool_id == "workbuddy_ai";
    let auth_filename = if is_ai {
        WORKBUDDY_AI_AUTH_FILENAME
    } else {
        WORKBUDDY_AUTH_FILENAME
    };
    let default_endpoint = if is_ai {
        "https://www.workbuddy.ai"
    } else {
        "https://copilot.tencent.com"
    };
    match &cred.payload {
        CredentialPayload::Token {
            access_token,
            extra,
            ..
        } => {
            if access_token.trim().is_empty() {
                return None;
            }
            let base = extra
                .get("endpoint")
                .or_else(|| extra.get("base_url"))
                .or_else(|| extra.get("domain"))
                .filter(|s| s.starts_with("http"))
                .cloned()
                .unwrap_or_else(|| default_endpoint.to_string());
            let domain = extra
                .get("domain")
                .cloned()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| is_ai.then(|| "www.workbuddy.ai".to_string()));
            let enterprise_id = extra
                .get("enterprise_id")
                .cloned()
                .filter(|s| !s.trim().is_empty());
            Some(WorkBuddyProbeParams {
                endpoint: base.trim_end_matches('/').to_string(),
                token: access_token.clone(),
                uid: cred.uid.clone(),
                domain,
                enterprise_id,
            })
        }
        CredentialPayload::LocalSnapshot { files } => {
            let sess = extract_snapshot_file_json(files, auth_filename)
                .or_else(|| extract_snapshot_file_json(files, WORKBUDDY_AUTH_FILENAME))
                .or_else(|| extract_snapshot_file_json(files, WORKBUDDY_SESSION_FILENAME));
            let token =
                extract_snapshot_plain_string(files, DECRYPTED_TOKEN_FILE).or_else(|| {
                    sess.as_ref()
                        .and_then(|s| s.pointer("/auth/accessToken"))
                        .and_then(|v| v.as_str())
                        .map(ToOwned::to_owned)
                })?;
            if token.trim().is_empty() {
                return None;
            }
            let base = sess
                .as_ref()
                .and_then(|s| s.pointer("/auth/endpoint"))
                .and_then(|v| v.as_str())
                .filter(|s| s.starts_with("http"))
                .unwrap_or(default_endpoint)
                .trim_end_matches('/')
                .to_string();
            let uid = sess
                .as_ref()
                .and_then(|s| s.pointer("/account/uid"))
                .and_then(|v| v.as_str())
                .unwrap_or(&cred.uid)
                .to_string();
            let domain = sess
                .as_ref()
                .and_then(|s| s.pointer("/auth/domain"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
                .or_else(|| is_ai.then(|| "www.workbuddy.ai".to_string()));
            let enterprise_id = sess
                .as_ref()
                .and_then(|s| s.pointer("/account/enterpriseId"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
                .filter(|s| !s.trim().is_empty());
            Some(WorkBuddyProbeParams {
                endpoint: base,
                token,
                uid,
                domain,
                enterprise_id,
            })
        }
        CredentialPayload::Cookies { .. } => None,
    }
}

/// 从 Trae 的 `icube_auth_entries.json` 快照中尽力提取明文 token。
///
/// 该文件中的值可能是加密串（需客户端二进制解密），此处只处理可直接解析的
/// JSON 明文形态；取不到时由调用方回退到 `decrypted_token.txt`。
fn extract_trae_token_from_auth_entries(files: &HashMap<String, String>) -> Option<String> {
    let raw = files.get(TRAE_AUTH_ENTRIES_KEY)?;
    let bytes = BASE64.decode(raw).ok()?;
    let entries: Map<String, Value> = serde_json::from_slice(&bytes).ok()?;
    let primary = entries
        .get("iCubeAuthInfo://icube.cloudide")
        .or_else(|| entries.values().next())?;
    let parsed = match primary {
        Value::String(s) if s.trim_start().starts_with('{') => {
            serde_json::from_str::<Value>(s).ok()?
        }
        other => other.clone(),
    };
    parsed
        .get("token")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

/// Trae 账号级设备身份（`trae_device.json`），用于补齐服务端版本门控所需的设备头。
fn extract_trae_device_headers(files: &HashMap<String, String>) -> Vec<(&'static str, String)> {
    let Some(dev) = extract_snapshot_file_json(files, TRAE_DEVICE_KEY) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push = |name: &'static str, value: Option<&Value>| {
        if let Some(v) = value
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push((name, v.to_string()));
        }
    };
    push("x-device-id", dev.get("device_id"));
    push("x-device-brand", dev.get("device_brand"));
    push("x-device-type", dev.get("device_type"));
    push("x-os-version", dev.get("os_version"));
    push("x-app-version", dev.get("app_version"));
    out
}

/// 通用凭据提取：`(token, base_url, machine_id)`。
///
/// 各工具的快照键名互不相同，历史实现只认 `decrypted_token.txt` / `machine_id`，
/// 导致 Trae 的 `icube_auth_entries.json`、Qoder 的 `auth.machine-id` 读不到。
fn extract_token_and_extra(
    cred: &CredentialEnvelope,
) -> (Option<String>, Option<String>, Option<String>) {
    match &cred.payload {
        CredentialPayload::Token {
            access_token,
            extra,
            ..
        } => (
            Some(access_token.clone()).filter(|s| !s.trim().is_empty()),
            extra.get("base_url").cloned(),
            extra.get("machine_id").cloned(),
        ),
        CredentialPayload::LocalSnapshot { files } => {
            let tok = extract_snapshot_plain_string(files, DECRYPTED_TOKEN_FILE)
                .or_else(|| extract_snapshot_plain_string(files, "access_token.txt"))
                .or_else(|| extract_trae_token_from_auth_entries(files))
                .or_else(|| extract_minimax_token_from_auth_json(files));
            let mid = extract_snapshot_plain_string(files, QODER_MACHINE_ID_FILE)
                .or_else(|| extract_snapshot_plain_string(files, "machine_id"));
            (tok, None, mid)
        }
        CredentialPayload::Cookies { .. } => (None, None, None),
    }
}

/// 从 MiniMax `auth.json` 快照的 records 中提取 access token（离线兜底）。
fn extract_minimax_token_from_auth_json(files: &HashMap<String, String>) -> Option<String> {
    let auth = extract_snapshot_file_json(files, MINIMAX_AUTH_JSON)?;
    let records = auth.get("records")?.as_object()?;
    records
        .values()
        .filter_map(|v| v.as_object())
        .filter_map(|rec| rec.get("accessToken").and_then(|v| v.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .max_by_key(|s| s.len())
        .map(ToOwned::to_owned)
}

/// 按单个账号凭据在线探测其真实的可用模型列表。
///
/// 返回值显式区分实时探测与回退来源，调用方据此决定是否写入 live 缓存、
/// 以及如何向用户反馈真实结果（而不是一律报成功）。
pub async fn probe_models_for_account(cred: &CredentialEnvelope) -> ProbeOutcome {
    // 外部/声明式插件通过注册表注入的 ModelDiscoverer 探测；内置工具未注册时
    // 继续走上游 HTTP 探测，保持既有行为不变。`global_model_discoverer` 已过滤停用插件。
    let discoverer = crate::plugins::global_model_discoverer(&cred.tool_id);
    probe_models_for_account_with(cred, discoverer.as_deref()).await
}

/// 可注入 `ModelDiscoverer` 的探测入口（供单测与后续探针复用）。
pub async fn probe_models_for_account_with(
    cred: &CredentialEnvelope,
    discoverer: Option<&dyn crate::plugins::snapshot::ModelDiscoverer>,
) -> ProbeOutcome {
    if let Some(discoverer) = discoverer {
        match discoverer.discover_models(cred).await {
            Ok(models) if !models.is_empty() => {
                let options: Vec<UpstreamModelOption> = models
                    .into_iter()
                    .map(|model| UpstreamModelOption {
                        id: model.id.clone(),
                        display_name: model.display_name,
                        vendor_wire_id: model.wire_id.unwrap_or_else(|| model.id.clone()),
                        context_window: model.context_window,
                        max_output_tokens: model.max_output_tokens,
                        source: "live".to_string(),
                        ..UpstreamModelOption::default()
                    })
                    .collect();
                crate::domain::register_live_wire_ids(&cred.tool_id, &options);
                return ProbeOutcome::live(options);
            }
            Ok(_) => {
                let (models, source) = fallback_models(cred);
                return ProbeOutcome::fallback(
                    models,
                    source,
                    Some("ERR_MODEL_CATALOG_EMPTY|plugin".to_string()),
                );
            }
            Err(err) => {
                let (models, source) = fallback_models(cred);
                return ProbeOutcome::fallback(models, source, Some(err));
            }
        }
    }

    match try_probe_live_models(cred).await {
        Ok(models) if !models.is_empty() => {
            // 实时结果登记到 wire-id 注册表：静态映射表未收录的模型，
            // 只有这里能拿到上游真实 ID（大小写敏感的 wire id）。
            crate::domain::register_live_wire_ids(&cred.tool_id, &models);
            if models.iter().all(|m| m.source == "client") {
                ProbeOutcome::from_client(models)
            } else {
                ProbeOutcome::live(models)
            }
        }
        Ok(_) => {
            let err = Some("ERR_MODEL_CATALOG_EMPTY|upstream".to_string());
            let (models, source) = fallback_models(cred);
            ProbeOutcome::fallback(models, source, err)
        }
        Err(e) => {
            let (models, source) = fallback_models(cred);
            ProbeOutcome::fallback(models, source, Some(e))
        }
    }
}

/// 实时探测失败时的回退顺序：本机二级目录缓存 → 静态兜底目录。
///
/// 返回值同时携带来源标记：`cache` 表示来自本机二级目录，`catalog` 表示静态兜底。
/// 二者都**不是**实时探测结果，因此都不允许写入 live 缓存。
fn fallback_models(cred: &CredentialEnvelope) -> (Vec<UpstreamModelOption>, &'static str) {
    if let Some(cached) = load_magpie_provider_models(&cred.tool_id) {
        return (cached, "cache");
    }
    (default_model_options_for_tool(&cred.tool_id), "catalog")
}

/// 有道龙虾：`GET /api/models/available`（桌面端模型选择器用的同一个接口）。
///
/// 返回的是「模型预设」列表，逐项可能带 `modelId` / `id`；不可用的预设
/// （`accessible == false`）要排除——它们在下拉框里也是灰的。
pub(crate) async fn probe_lobsterai_models(
    client: &reqwest::Client,
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let (token_opt, base_opt, _) = extract_token_and_extra(cred);
    let token = token_opt.ok_or_else(|| "ERR_MODEL_CATALOG_MISSING_TOKEN|lobsterai".to_string())?;
    let base = base_opt
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| LOBSTERAI_SERVER_BASE.to_string());
    if let Err(err) = crate::gateway::validate_custom_base_url(
        "lobsterai",
        Some(base.clone()),
        LOBSTERAI_SERVER_BASE.to_string(),
    ) {
        return Err(format!("ERR_MODEL_DISCOVERY_BASE_URL_INVALID|{err}"));
    }
    let resp = client
        .get(format!("{base}/api/models/available"))
        .bearer_auth(&token)
        .header("Accept", "application/json")
        .header("User-Agent", LOBSTERAI_USER_AGENT)
        .header(
            "X-LobsterAI-Client-Capabilities",
            LOBSTERAI_CLIENT_CAPABILITIES,
        )
        .header("X-LobsterAI-Client-Version", LOBSTERAI_CLIENT_VERSION)
        .header("Cache-Control", "no-store")
        .send()
        .await
        .map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|lobsterai / {}",
                e.without_url()
            )
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "ERR_MODEL_CATALOG_HTTP_LOBSTERAI|{}",
            resp.status()
        ));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|lobsterai / {}",
            e.without_url()
        )
    })?;
    let models = parse_lobsterai_models(&json);
    if models.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_LOBSTERAI".into())
    } else {
        Ok(models)
    }
}

/// 解析龙虾 `/api/models/available`：`{ code: 0, data: [ { modelId|id, displayName|name } ] }`。
pub(crate) fn parse_lobsterai_models(json: &Value) -> Vec<UpstreamModelOption> {
    if json.get("code").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return Vec::new();
    }
    let list = json.get("data").and_then(|d| {
        d.as_array()
            .or_else(|| d.get("list").and_then(Value::as_array))
    });
    let Some(items) = list else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if item.get("accessible").and_then(Value::as_bool) == Some(false)
            || item.get("enabled").and_then(Value::as_bool) == Some(false)
            || item.get("enable").and_then(Value::as_bool) == Some(false)
        {
            continue;
        }
        let id = ["modelId", "id", "model_id", "name"]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(id) = id else { continue };
        if is_noise_variant_id(id) || !seen.insert(id.to_string()) {
            continue;
        }
        let display = ["displayName", "display_name", "label", "name"]
            .iter()
            .find_map(|k| item.get(*k).and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut opt = normalize_upstream_model("lobsterai", id, display, None, false, "live");
        let (ctx, max_out, tiers) = extract_live_context_limits(item);
        apply_live_context_limits(&mut opt, ctx, max_out, tiers, "live");
        out.push(opt);
    }
    dedup_model_options(out)
}

fn doubao_label_to_id(label: &str) -> String {
    let text = label.trim();
    if text.is_empty() || text == "自动" {
        return "auto".to_string();
    }
    let replaced = text.replace("豆包", "doubao ").replace("高速", " fast ");
    let mut out = String::with_capacity(replaced.len());
    let mut prev_dash = false;
    for ch in replaced.chars() {
        let lc = ch.to_ascii_lowercase();
        if lc.is_ascii_lowercase() || lc.is_ascii_digit() || lc == '.' {
            out.push(lc);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        let mut h: u32 = 0;
        for ch in text.chars() {
            h = h.wrapping_mul(31).wrapping_add(ch as u32);
        }
        format!("model-{h:x}")
    } else if !trimmed.starts_with(|c: char| c.is_ascii_alphabetic()) {
        format!("model-{trimmed}")
    } else {
        trimmed
    }
}

fn extract_doubao_rate(item: &Value) -> Option<f64> {
    for key in [
        "rate",
        "credit_cost",
        "multiple",
        "price_factor",
        "consumption_rate",
    ] {
        if let Some(v) = as_opt_f64(item.get(key)) {
            if v > 0.0 {
                return Some(v);
            }
        }
    }
    for key in ["tag", "badge", "sub_title", "desc"] {
        if let Some(s) = item.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if let Some(num_part) = trimmed
                .strip_suffix('x')
                .or_else(|| trimmed.strip_suffix('X'))
                .or_else(|| trimmed.strip_suffix('倍'))
            {
                if let Ok(v) = num_part.trim().parse::<f64>() {
                    if v > 0.0 {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

/// 豆包推理强度名称 → 统一档位名；未知名称返回 None。
fn doubao_effort_name(raw: &str) -> Option<&'static str> {
    let raw = raw.trim();
    if raw == "低" {
        Some("low")
    } else if raw == "中" {
        Some("medium")
    } else if raw == "高" {
        Some("high")
    } else if raw == "极高" {
        Some("xhigh")
    } else if raw == "最高" {
        Some("max")
    } else {
        None
    }
}

/// 读取模型条目声明的推理档位：返回同序的（统一档位名, 上游 level 文本）。
///
/// 结构见 magpie `doubao.mjs#listOf`：`reasoning_effort_config.option_list[]`
/// 的每项含 `name`（低/中/高/极高/最高）与 `level`（上游真实取值）。
fn extract_doubao_reasoning_levels(item: &Value) -> (Vec<String>, Vec<String>) {
    let Some(opts) = item
        .pointer("/reasoning_effort_config/option_list")
        .and_then(Value::as_array)
    else {
        return (Vec::new(), Vec::new());
    };
    let mut levels = Vec::new();
    let mut ids = Vec::new();
    for opt in opts {
        let Some(name) = opt.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(normalized) = doubao_effort_name(name) else {
            continue;
        };
        let level = match opt.get("level") {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        if level.is_empty() {
            continue;
        }
        levels.push(normalized.to_string());
        ids.push(level);
    }
    (levels, ids)
}

/// 解析豆包工作 `POST /alice/slot/action_bar_v3/brief_list` 响应。
pub fn parse_doubao_brief_list(json: &Value) -> Vec<UpstreamModelOption> {
    if json.get("code").and_then(Value::as_i64).unwrap_or(0) != 0 {
        return Vec::new();
    }
    let Some(entries) = json.pointer("/data/entry_list").and_then(Value::as_array) else {
        return Vec::new();
    };
    let Some(deep_thinking) = entries
        .iter()
        .find(|e| e.get("action_bar_key").and_then(Value::as_str) == Some("coco_deep_thinking"))
    else {
        return Vec::new();
    };
    let Some(conf) = deep_thinking.pointer("/active_switch_conf/menu_conf_v2") else {
        return Vec::new();
    };
    let modes = conf
        .pointer("/mode_list/item_list")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mode = modes
        .iter()
        .find(|m| {
            m.get("mode_id").and_then(Value::as_str) == Some("3")
                || m.get("mode_id").and_then(Value::as_i64) == Some(3)
        })
        .or_else(|| {
            modes
                .iter()
                .find(|m| m.get("agent_mode").and_then(Value::as_i64) == Some(1))
        })
        .or_else(|| {
            modes.iter().find(|m| {
                let has_office = m
                    .get("conversation_mode_list")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some("office")));
                let def = m
                    .get("default_conversation_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("office");
                has_office && def == "office"
            })
        });

    let mut items: Vec<&Value> = mode
        .and_then(|m| m.pointer("/model_list/item_list"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().collect())
        .unwrap_or_default();

    if items.is_empty() {
        let all = conf
            .pointer("/model_list/item_list")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let support_keys: HashSet<String> = mode
            .and_then(|m| m.get("support_models"))
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| {
                        m.get("model_item_key").and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !support_keys.is_empty() {
            items = all
                .iter()
                .filter(|item| {
                    item.get("model_item_key")
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                        .is_some_and(|k| support_keys.contains(&k))
                })
                .collect();
        } else if mode.is_none() && modes.is_empty() {
            items = all.iter().collect();
        }
    }

    let mut out = Vec::new();
    for item in items {
        let Some(label) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let wire_key = item
            .get("model_item_key")
            .and_then(|v| {
                v.as_str()
                    .map(|s| s.trim().to_string())
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .filter(|s| !s.is_empty());
        let slug = doubao_label_to_id(label);
        let rate = extract_doubao_rate(item);
        let mut opt =
            normalize_upstream_model("doubaowork", &slug, Some(label), rate, false, "live");
        if let Some(k) = wire_key {
            opt.vendor_wire_id = k;
        }
        let (levels, level_ids) = extract_doubao_reasoning_levels(item);
        opt.reasoning_levels = levels;
        opt.reasoning_level_ids = level_ids;
        out.push(opt);
    }
    dedup_model_options(out)
}

pub(crate) async fn probe_doubao_work_live_models(
    client: &reqwest::Client,
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let cookie = crate::adapter::doubaowork::DoubaoWorkAdapter::extract_cookie_header(cred)?;
    let query = crate::adapter::doubaowork::build_doubao_query_for_cred(cred);
    let url = format!("https://www.doubao.com/alice/slot/action_bar_v3/brief_list?{query}");
    let resp = client
        .post(&url)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("User-Agent", crate::adapter::doubaowork::DOUBAO_USER_AGENT)
        .header("agw-js-conv", "str")
        .header("Origin", "https://www.doubao.com")
        .header("Referer", "https://www.doubao.com/chat/")
        .header("Cookie", cookie)
        .json(&json!({
            "bot_id": DOUBAO_BRIEF_LIST_BOT_ID,
            "language_code": "zh",
        }))
        .send()
        .await
        .map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|doubaowork / {}",
                e.without_url()
            )
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "ERR_MODEL_CATALOG_HTTP_DOUBAOWORK|{}",
            resp.status()
        ));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|doubaowork / {}",
            e.without_url()
        )
    })?;
    let models = parse_doubao_brief_list(&json);
    if models.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_DOUBAOWORK".into())
    } else {
        Ok(models)
    }
}

/// 豆包工作（DoubaoWork）的模型清单：优先调用实时 `brief_list` 接口，失败时回退 magpie 缓存。
///
/// 豆包工作**没有给第三方用的模型接口**（magpie 也是靠 CDP 驱动桌面端），
/// 但它自己的「工作任务」模型菜单是真实存在的：magpie 的 doubao-work 插件
/// 会把 `brief_list` 的结果缓存到 `magpie-doubao-work/<app>/models.json`。
/// 我们只读这份缓存（不启动、不驱动客户端），拿到的是该账号菜单里真实可选的模型。
pub(crate) fn probe_doubao_work_models() -> Result<Vec<UpstreamModelOption>, String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_dir = PathBuf::from(home);
        roots.push(home_dir.join("Library/Application Support/magpie-doubao-work"));
        roots.push(home_dir.join(".config/magpie-doubao-work"));
    }
    if let Some(roaming) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(roaming).join("magpie-doubao-work"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("magpie-doubao-work"));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in roots {
        for app in ["doubaowork", "doubao"] {
            let p = root.join(app).join("models.json");
            if p.is_file() {
                candidates.push(p);
            }
        }
    }
    if candidates.is_empty() {
        return Err("ERR_DOUBAOWORK_CACHE_MISSING".into());
    }
    // 新缓存优先（文件名固定，按修改时间排序）
    candidates.sort_by_key(|p| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .map(std::cmp::Reverse)
    });
    for path in candidates {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(models) = doubao_models_from_cache(&raw) {
            return Ok(models);
        }
    }
    Err("ERR_DOUBAOWORK_CACHE_INVALID".into())
}

/// 解析 magpie 的 `models.json`：`{ "models": { "<id>": { "label"|"name" } } }`。
fn doubao_models_from_cache(raw: &str) -> Option<Vec<UpstreamModelOption>> {
    let root: Value = serde_json::from_str(raw).ok()?;
    let map = root.get("models")?.as_object()?;
    let mut out = Vec::new();
    for (id, item) in map {
        // 注意：不能用 is_noise_variant_id 过滤——豆包工作的「自动」就是 id `auto`，
        // 是菜单里真实存在的一项，不是噪声变体。
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let label = item
            .get("label")
            .and_then(Value::as_str)
            .or_else(|| item.get("name").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mut opt = normalize_upstream_model("doubaowork", id, label, None, false, "client");
        if let Some(wire_key) = item
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            opt.vendor_wire_id = wire_key.to_string();
        }
        out.push(opt);
    }
    let mut out = dedup_model_options(out);
    if out.is_empty() {
        return None;
    }
    // JSON 对象在 serde 里是 BTreeMap，顺序不稳定；按展示名排序保证列表可复现
    out.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    Some(out)
}

/// 码道 CodeArts 的模型清单：从本机客户端内核日志里读取。
///
/// 码道没有对外可用的模型目录接口（本地内核 `/cag/model` 需要 IDE 私有的
/// `auth_token`，云端 inferhub 路径未公开），但 IDE 每次启动都会把完整配置
/// POST 给内核，其中 `multimodalModels` 就是该账号当前可用的模型列表。
/// 这份日志是本机明文、只读的，取模型名不涉及任何凭据。
pub(crate) fn probe_codearts_client_models() -> Result<Vec<UpstreamModelOption>, String> {
    let mut logs: Vec<PathBuf> = Vec::new();
    for dir in codearts_log_dirs() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("txt") {
                logs.push(path);
            }
        }
    }
    if logs.is_empty() {
        return Err("ERR_CODEARTS_LOG_MISSING".into());
    }
    // 新日志优先：配置在每次启动时写入
    logs.sort_by_key(|p| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .ok()
            .map(std::cmp::Reverse)
    });

    for path in logs.iter().take(5) {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(models) = codearts_models_from_kernel_log(&text) {
            return Ok(models);
        }
    }
    Err("ERR_CODEARTS_CATALOG_MISSING".into())
}

fn codearts_log_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(
            PathBuf::from(home).join("Library/Application Support/codearts/app-logs/logs/kernel"),
        );
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        dirs.push(PathBuf::from(appdata).join("codearts/app-logs/logs/kernel"));
    }
    dirs
}

/// 从内核日志里抽出模型清单（纯函数，便于单测）。
///
/// 日志行形如：`[init_post] config: {"multimodalModels":[...], ...}`。
/// 取最后一次出现的那行，解析失败则视为没有。
fn codearts_models_from_kernel_log(text: &str) -> Option<Vec<UpstreamModelOption>> {
    const MARKER: &str = "[init_post] config: ";
    let start = text.rfind(MARKER)? + MARKER.len();
    let rest = &text[start..];
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let cfg: Value = serde_json::from_str(rest[..line_end].trim_end()).ok()?;

    let mut raw_ids: Vec<String> = Vec::new();
    if let Some(list) = cfg.get("multimodalModels").and_then(Value::as_array) {
        raw_ids.extend(
            list.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        );
    }
    // 部分版本会把模型放在 provider.models（map 或数组）
    if let Some(models) = cfg.get("provider").and_then(|p| p.get("models")) {
        match models {
            Value::Array(items) => {
                for item in items {
                    if let Some(id) = item
                        .get("id")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                    {
                        raw_ids.push(id.trim().to_string());
                    }
                }
            }
            Value::Object(map) => raw_ids.extend(map.keys().map(|k| k.trim().to_string())),
            _ => {}
        }
    }

    let mut seen = HashSet::new();
    let models: Vec<UpstreamModelOption> = raw_ids
        .into_iter()
        .filter(|id| !is_noise_variant_id(id) && seen.insert(id.clone()))
        .map(|id| normalize_upstream_model("codearts", &id, None, None, false, "client"))
        .collect();
    let models = dedup_model_options(models);
    if models.is_empty() {
        None
    } else {
        Some(models)
    }
}

pub(crate) async fn probe_workbuddy_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let tool_id = if cred.tool_id == "workbuddy_ai" {
        "workbuddy_ai"
    } else {
        "workbuddy"
    };
    let params = extract_workbuddy_probe_params(cred)
        .ok_or_else(|| format!("ERR_MODEL_CATALOG_MISSING_TOKEN|{tool_id}"))?;
    let base = params.endpoint;
    let token = params.token;
    let uid = params.uid;
    let domain = params.domain;
    let enterprise_id = params.enterprise_id;
    let url = format!("{base}/v3/config");
    let mut req = client
        .get(&url)
        .bearer_auth(&token)
        .header("Accept", "application/json")
        .header("X-Product", "SaaS")
        .header("X-IDE-Type", "WorkBuddy")
        .header("X-IDE-Name", "WorkBuddy")
        .header("X-IDE-Version", "5.9.3")
        .header("User-Agent", WORKBUDDY_USER_AGENT)
        .header("X-Requested-With", "XMLHttpRequest");
    if !uid.trim().is_empty() && !CredentialEnvelope::is_fallback_uid(&uid) {
        req = req.header("X-User-Id", uid);
    }
    if let Some(dom) = domain.filter(|s| !s.trim().is_empty()) {
        req = req.header("X-Domain", dom);
    }
    // 企业版账号必须携带企业/租户标识，否则拿不到企业模型或直接被拒
    if let Some(eid) = enterprise_id.filter(|s| !s.trim().is_empty()) {
        req = req.header("X-Enterprise-Id", eid.clone());
        req = req.header("X-Tenant-Id", eid);
    }
    let resp = req.send().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_REQUEST_FAILED|{tool_id} / {}",
            e.without_url()
        )
    })?;
    if !resp.status().is_success() {
        return Err(format!(
            "ERR_MODEL_CATALOG_HTTP_WORKBUDDY|{}",
            resp.status()
        ));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|{tool_id} / {}",
            e.without_url()
        )
    })?;
    let parsed = parse_workbuddy_v3_config_for(tool_id, &json);
    if parsed.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_WORKBUDDY".into())
    } else {
        Ok(parsed)
    }
}

pub(crate) async fn probe_qoder_cn_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let (token_opt, _, mid_opt) = extract_token_and_extra(cred);
    let token = token_opt.ok_or_else(|| "ERR_MODEL_CATALOG_MISSING_TOKEN|qoder".to_string())?;
    let url = "https://gateway.qoder.com.cn/algo/api/v2/model/list?Encode=1";
    let machine_id = mid_opt.unwrap_or_default();
    let mut req = client.get(url);
    if let Ok(cosy_hdrs) = crate::adapter::qoder_cosy::cosy_headers(
        url,
        &cred.uid,
        cred.display_name.as_deref().unwrap_or(""),
        cred.display_email.as_deref().unwrap_or(""),
        &token,
        &machine_id,
        "",
        false,
        None,
        None,
    ) {
        for (k, v) in cosy_hdrs {
            req = req.header(k, v);
        }
    } else {
        req = req
            .bearer_auth(&token)
            .header("Accept", "application/json")
            .header("User-Agent", "Qoder/claim")
            .header("Cosy-ClientType", "10");
        if !machine_id.trim().is_empty() {
            req = req.header("Cosy-MachineId", machine_id);
        }
    }
    let resp = req.send().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_REQUEST_FAILED|qoder / {}",
            e.without_url()
        )
    })?;
    if !resp.status().is_success() {
        return Err(format!("ERR_MODEL_CATALOG_HTTP_QODER|{}", resp.status()));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("ERR_MODEL_CATALOG_PARSE_FAILED|qoder / {}", e.without_url()))?;
    let parsed = parse_qoder_model_list(&json);
    if parsed.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_QODER".into())
    } else {
        Ok(parsed)
    }
}

pub(crate) async fn probe_trae_cn_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let (token_opt, _, _) = extract_token_and_extra(cred);
    let token = token_opt.ok_or_else(|| "ERR_MODEL_CATALOG_MISSING_TOKEN|trae_cn".to_string())?;
    let device_headers = if let CredentialPayload::LocalSnapshot { files } = &cred.payload {
        extract_trae_device_headers(files)
    } else {
        Vec::new()
    };
    let build_trae_req = |url: &str| {
        let mut req = client
            .post(url)
            .header("Authorization", format!("Cloud-IDE-JWT {token}"))
            .header("X-Cloudide-Token", &token)
            .header("x-ide-token", &token)
            .header("x-uid", &cred.uid)
            .header("x-app-id", TRAE_APP_ID)
            .header("x-request-id", uuid::Uuid::new_v4().to_string())
            .header("x-app-version", TRAE_SOLO_CLIENT_VERSION)
            .header("x-app-version-code", TRAE_SOLO_CLIENT_VERSION_CODE)
            .header("x-ide-version", TRAE_SOLO_CLIENT_VERSION)
            .header("x-ide-version-code", TRAE_SOLO_CLIENT_VERSION_CODE)
            .header("x-ide-version-type", "stable")
            .header("Accept", "application/json")
            .header("X-User-Region", "CN");
        for (name, value) in &device_headers {
            if name.eq_ignore_ascii_case("x-app-version")
                || name.eq_ignore_ascii_case("x-app-version-code")
                || name.eq_ignore_ascii_case("x-ide-version")
                || name.eq_ignore_ascii_case("x-ide-version-code")
                || name.eq_ignore_ascii_case("x-app-id")
                || name.eq_ignore_ascii_case("x-uid")
                || name.eq_ignore_ascii_case("x-request-id")
            {
                continue;
            }
            req = req.header(*name, value);
        }
        req
    };

    let batch_url = "https://trae-api-cn.mchost.guru/api/ide/v1/batch_get_detail_param";
    let batch_resp = build_trae_req(batch_url)
        .json(&json!({
            "functions": TRAE_CHAT_FUNCTIONS,
            "agent_type": "",
            "current_config_info": { "config_name": "", "is_custom_model": false },
            "mode_type": 0,
            "access_type": 0,
            "ab_force_vids": "",
            "ab_autotest_advanced_mode": 0,
            "show_custom_model": true
        }))
        .send()
        .await
        .map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|trae_cn / {}",
                e.without_url()
            )
        })?;
    let batch_status = batch_resp.status();
    let mut parsed = if batch_status.is_success() {
        let json: Value = batch_resp.json().await.map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_PARSE_FAILED|trae_cn / {}",
                e.without_url()
            )
        })?;
        parse_trae_detail_param(&json)
    } else {
        Vec::new()
    };

    // batch_get_detail_param 无结果时，按 Magpie 同款方式逐个拉取 get_detail_param
    if parsed.is_empty() {
        let single_url = "https://trae-api-cn.mchost.guru/api/ide/v1/get_detail_param";
        let mut combined = Vec::new();
        for func_name in TRAE_CHAT_FUNCTIONS {
            let Ok(resp) = build_trae_req(single_url)
                .json(&json!({
                    "function": func_name,
                    "config_names": Value::Null,
                    "need_prompt": false,
                    "current_config_info": Value::Null,
                    "poly_prompt": true,
                    "mode_type": Value::Null,
                    "agent_type": Value::Null
                }))
                .send()
                .await
            else {
                continue;
            };
            if !resp.status().is_success() {
                continue;
            }
            if let Ok(json) = resp.json::<Value>().await {
                combined.extend(parse_trae_detail_param(&json));
            }
        }
        parsed = dedup_model_options(combined);
    }

    if parsed.is_empty() {
        if !batch_status.is_success() {
            return Err(format!("ERR_MODEL_CATALOG_HTTP_TRAE_CN|{batch_status}"));
        }
        Err("ERR_MODEL_CATALOG_EMPTY_TRAE_CN".into())
    } else {
        let _ = TRAE_APP_VERSION;
        Ok(parsed)
    }
}

pub(crate) async fn probe_minimax_code_cn_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    let (token_opt, _, _) = extract_token_and_extra(cred);
    let url = "https://agent.minimax.cn/mavis/api/v1/models?region=cn&buildEnv=prod";
    let send_minimax = |token: Option<&str>| {
        let mut req = client
            .get(url)
            .header("Accept", "application/json")
            .header("User-Agent", "MiniMaxAgent")
            .header("X-Mavis-Agent-Id", "main")
            .header("X-Mavis-Timezone-Offset", "28800");
        if let Some(t) = token.filter(|s| !s.trim().is_empty()) {
            req = req.bearer_auth(t);
        }
        req.send()
    };
    let mut resp = send_minimax(token_opt.as_deref()).await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_REQUEST_FAILED|minimax / {}",
            e.without_url()
        )
    })?;
    if matches!(resp.status().as_u16(), 401 | 403)
        && token_opt.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        resp = send_minimax(None).await.map_err(|e| {
            format!(
                "ERR_MODEL_CATALOG_REQUEST_FAILED|minimax-anonymous / {}",
                e.without_url()
            )
        })?;
    }
    if !resp.status().is_success() {
        return Err(format!("ERR_MODEL_CATALOG_HTTP_MINIMAX|{}", resp.status()));
    }
    let json: Value = resp.json().await.map_err(|e| {
        format!(
            "ERR_MODEL_CATALOG_PARSE_FAILED|minimax / {}",
            e.without_url()
        )
    })?;
    let parsed = parse_minimax_models(&json);
    if parsed.is_empty() {
        Err("ERR_MODEL_CATALOG_EMPTY_MINIMAX".into())
    } else {
        Ok(parsed)
    }
}

async fn try_probe_live_models(
    cred: &CredentialEnvelope,
) -> Result<Vec<UpstreamModelOption>, String> {
    let client = discovery_http_client()?;
    if let Some(provider) = crate::providers::find(&cred.tool_id) {
        if provider.id == cred.tool_id.as_str() {
            if let Some(probe) = provider.probe_models {
                return probe(cred).await;
            }
        }
    }
    match cred.tool_id.as_str() {
        "custom_api_key" => {
            let (token_opt, base_opt, _) = extract_token_and_extra(cred);
            let token = token_opt.ok_or_else(|| "ERR_CUSTOM_API_KEY_MISSING".to_string())?;
            let base = base_opt
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "https://api.openai.com".into());
            let anthropic_style = is_anthropic_style_base(&base);
            let mut all: Vec<UpstreamModelOption> = Vec::new();
            let mut next_after: Option<String> = None;
            for page in 0..10 {
                let url = build_models_endpoint(&base);
                let mut req = client.get(&url).header("Accept", "application/json");
                // 鉴权头按协议分开发送：同时发送 Bearer 与 x-api-key 会被部分严格
                // 中转站直接 400/403 拒收。
                if anthropic_style {
                    req = req
                        .header("x-api-key", &token)
                        .header("anthropic-version", "2023-06-01");
                } else {
                    req = req.bearer_auth(&token);
                }
                if let Some(after) = next_after.as_deref() {
                    req = req.query(&[("limit", "100"), ("after_id", after)]);
                }
                let resp = match req.send().await {
                    Ok(r) => r,
                    Err(e) => {
                        if page > 0 && !all.is_empty() {
                            break;
                        }
                        return Err(format!(
                            "ERR_CUSTOM_GATEWAY_FETCH_FAILED|{}",
                            e.without_url()
                        ));
                    }
                };
                if !resp.status().is_success() {
                    if page > 0 && !all.is_empty() {
                        break;
                    }
                    return Err(format!("ERR_CUSTOM_GATEWAY_HTTP|{}", resp.status()));
                }
                let json: Value = match resp.json().await {
                    Ok(j) => j,
                    Err(e) => {
                        if page > 0 && !all.is_empty() {
                            break;
                        }
                        return Err(format!("ERR_CUSTOM_GATEWAY_PARSE_FAILED|{e}"));
                    }
                };
                all.extend(parse_openai_models_list("custom_api_key", &json));
                // Anthropic 兼容分页
                let has_more = json
                    .get("has_more")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let last_id = json
                    .get("last_id")
                    .or_else(|| json.get("after_id"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned);
                if !has_more {
                    break;
                }
                match last_id {
                    Some(id) if next_after.as_deref() != Some(id.as_str()) => {
                        next_after = Some(id);
                    }
                    _ => break,
                }
            }
            let deduped = dedup_model_options(all);
            if deduped.is_empty() {
                Err("ERR_CUSTOM_GATEWAY_EMPTY".into())
            } else {
                Ok(deduped)
            }
        }
        other if crate::domain::is_api_provider_tool_id(other) => {
            let (token_opt, base_opt, _) = extract_token_and_extra(cred);
            let token = token_opt.ok_or_else(|| "ERR_API_ASSET_MISSING_KEY".to_string())?;
            let base = base_opt
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| "ERR_API_ASSET_MISSING_BASE_URL".to_string())?;
            let (auth_scheme, auth_header_name, models_path, extra_headers) =
                extract_api_provider_probe_meta(cred);
            // 凭据 extra 由 build_provider_extra 写入 wire_protocol 字符串；
            // try_probe_live_models 无 db 句柄，直接从凭据解析
            let wire_protocol = match &cred.payload {
                CredentialPayload::Token { extra, .. } => match extra
                    .get("wire_protocol")
                    .map(String::as_str)
                {
                    Some("anthropic_messages") => {
                        crate::domain::WireProtocolKind::AnthropicMessages
                    }
                    Some("openai_responses") => crate::domain::WireProtocolKind::OpenaiResponses,
                    _ => crate::domain::WireProtocolKind::OpenaiChat,
                },
                _ => crate::domain::WireProtocolKind::OpenaiChat,
            };
            probe_standard_models_list(
                &client,
                other,
                &base,
                &token,
                auth_scheme,
                wire_protocol,
                auth_header_name.as_deref(),
                models_path.as_deref(),
                &extra_headers,
            )
            .await
        }
        other => Err(format!("ERR_MODEL_CATALOG_UNSUPPORTED|{other}")),
    }
}

fn extract_api_provider_probe_meta(
    cred: &CredentialEnvelope,
) -> (
    crate::domain::ApiAuthScheme,
    Option<String>,
    Option<String>,
    HashMap<String, String>,
) {
    if let CredentialPayload::Token { extra, .. } = &cred.payload {
        let auth_scheme = extra
            .get("auth_scheme")
            .map(|s| crate::domain::ApiAuthScheme::from_str_lossy(s))
            .unwrap_or_default();
        let auth_header_name = extra
            .get("auth_header_name")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let models_path = extra
            .get("models_path")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let extra_headers = extra
            .get("extra_headers_json")
            .and_then(|s| serde_json::from_str::<HashMap<String, String>>(s).ok())
            .unwrap_or_default();
        return (auth_scheme, auth_header_name, models_path, extra_headers);
    }
    (
        crate::domain::ApiAuthScheme::Bearer,
        None,
        None,
        HashMap::new(),
    )
}

fn build_models_url_with_override(base: &str, models_path: Option<&str>) -> String {
    if let Some(mp) = models_path.map(str::trim).filter(|s| !s.is_empty()) {
        // 无论是否以 / 开头都拼接到 base 后：即使传入绝对 URL 也只会成为 base 下的路径，
        // 不会绕过 base_url 的白名单（https/loopback/局域网开关）。
        let b = base.trim().trim_end_matches('#').trim_end_matches('/');
        let p = mp.trim_start_matches('/');
        return format!("{b}/{p}");
    }
    build_models_endpoint(base.trim().trim_end_matches('#'))
}

struct ProbeModelsError {
    http_status: Option<u16>,
    message: String,
}

fn apply_standard_probe_headers(
    mut req: reqwest::RequestBuilder,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> reqwest::RequestBuilder {
    match auth_scheme {
        crate::domain::ApiAuthScheme::XApiKey => {
            req = req.header("x-api-key", token);
            // anthropic-version 仅对 Anthropic Messages 上游有意义，
            // 与网关 apply_standard_http_auth 同口径
            if wire_protocol == crate::domain::WireProtocolKind::AnthropicMessages {
                req = req.header("anthropic-version", "2023-06-01");
            }
        }
        crate::domain::ApiAuthScheme::CustomHeader => {
            let hdr = auth_header_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Authorization");
            if hdr.eq_ignore_ascii_case("authorization") {
                req = req.bearer_auth(token);
            } else {
                req = req.header(hdr, token);
            }
        }
        crate::domain::ApiAuthScheme::Bearer => {
            req = req.bearer_auth(token);
        }
    }
    if wire_protocol == crate::domain::WireProtocolKind::AnthropicMessages
        && auth_scheme != crate::domain::ApiAuthScheme::XApiKey
    {
        req = req.header("anthropic-version", "2023-06-01");
    }
    for (k, v) in extra_headers {
        if !k.trim().is_empty()
            && !v.trim().is_empty()
            && !crate::gateway::is_denied_custom_header(k)
        {
            req = req.header(k.as_str(), v.as_str());
        }
    }
    req
}

/// 把 reqwest 错误连同底层 cause 一起展开。
///
/// reqwest 对重定向/TLS/DNS 失败只暴露一层笼统文案（如 `error following redirect`），
/// 真正的原因（我们自己的「跨主机重定向已拒绝」、证书错误、解析失败）在 source 链里，
/// 直接 Display 会让用户和排障都看不到关键信息。
fn describe_reqwest_error(err: reqwest::Error) -> String {
    // 先收集 cause 链（`without_url` 会消费 err，之后就拿不到 source 了）
    let mut causes: Vec<String> = Vec::new();
    let mut source = std::error::Error::source(&err);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !text.is_empty() && !causes.iter().any(|existing| existing == &text) {
            causes.push(text);
        }
        source = cause.source();
    }
    let head = err.without_url().to_string();
    causes.retain(|cause| cause != &head);
    if causes.is_empty() {
        head
    } else {
        format!("{head}: {}", causes.join(": "))
    }
}

#[allow(clippy::too_many_arguments)]
async fn probe_standard_models_list(
    client: &reqwest::Client,
    tool_id: &str,
    base: &str,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    models_path: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> Result<Vec<UpstreamModelOption>, String> {
    probe_standard_models_list_detailed(
        client,
        tool_id,
        base,
        token,
        auth_scheme,
        wire_protocol,
        auth_header_name,
        models_path,
        extra_headers,
    )
    .await
    .map_err(|e| e.message)
}

#[allow(clippy::too_many_arguments)]
async fn probe_standard_models_list_detailed(
    client: &reqwest::Client,
    tool_id: &str,
    base: &str,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    models_path: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> Result<Vec<UpstreamModelOption>, ProbeModelsError> {
    let mut all: Vec<UpstreamModelOption> = Vec::new();
    let mut next_after: Option<String> = None;
    for page in 0..10 {
        let url = build_models_url_with_override(base, models_path);
        let req = apply_standard_probe_headers(
            client.get(&url).header("Accept", "application/json"),
            token,
            auth_scheme,
            wire_protocol,
            auth_header_name,
            extra_headers,
        );
        let req = if let Some(after) = next_after.as_deref() {
            req.query(&[("limit", "100"), ("after_id", after)])
        } else {
            req
        };
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                if page > 0 && !all.is_empty() {
                    break;
                }
                return Err(ProbeModelsError {
                    http_status: None,
                    message: format!(
                        "ERR_MODEL_CATALOG_REQUEST_FAILED|{}",
                        describe_reqwest_error(e)
                    ),
                });
            }
        };
        if !resp.status().is_success() {
            if page > 0 && !all.is_empty() {
                break;
            }
            let status = resp.status();
            let code = status.as_u16();
            if code == 404 || code == 405 {
                return Err(ProbeModelsError {
                    http_status: Some(code),
                    message: format!("ERR_MODEL_CATALOG_HTTP_UNSUPPORTED|{status}"),
                });
            }
            return Err(ProbeModelsError {
                http_status: Some(code),
                message: format!("ERR_MODEL_CATALOG_HTTP_ERROR|{status}"),
            });
        }
        let json: Value = match resp.json().await {
            Ok(j) => j,
            Err(e) => {
                if page > 0 && !all.is_empty() {
                    break;
                }
                return Err(ProbeModelsError {
                    http_status: None,
                    message: format!("ERR_MODEL_CATALOG_PARSE_FAILED|{}", e.without_url()),
                });
            }
        };
        all.extend(parse_openai_models_list(tool_id, &json));
        let has_more = json
            .get("has_more")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let last_id = json
            .get("last_id")
            .or_else(|| json.get("after_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if !has_more {
            break;
        }
        match last_id {
            Some(id) if next_after.as_deref() != Some(id.as_str()) => {
                next_after = Some(id);
            }
            _ => break,
        }
    }
    let deduped = dedup_model_options(all);
    if deduped.is_empty() {
        Err(ProbeModelsError {
            http_status: None,
            message: "ERR_MODEL_CATALOG_EMPTY_RESULT".into(),
        })
    } else {
        Ok(deduped)
    }
}

#[allow(clippy::too_many_arguments)]
async fn probe_standard_inference(
    client: &reqwest::Client,
    endpoint: &str,
    model_id: &str,
    token: &str,
    auth_scheme: crate::domain::ApiAuthScheme,
    wire_protocol: crate::domain::WireProtocolKind,
    auth_header_name: Option<&str>,
    extra_headers: &HashMap<String, String>,
) -> Result<(), (Option<u16>, String)> {
    let body = match wire_protocol {
        crate::domain::WireProtocolKind::OpenaiChat => json!({
            "model": model_id,
            "messages": [{"role": "user", "content": "hi"}],
            "max_tokens": 1,
            "stream": false
        }),
        crate::domain::WireProtocolKind::AnthropicMessages => json!({
            "model": model_id,
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "hi"}],
            "stream": false
        }),
        crate::domain::WireProtocolKind::OpenaiResponses => json!({
            "model": model_id,
            "input": "hi",
            "max_output_tokens": 16,
            "stream": false
        }),
    };
    let req = apply_standard_probe_headers(
        client
            .post(endpoint)
            .header("Accept", "application/json")
            .json(&body),
        token,
        auth_scheme,
        wire_protocol,
        auth_header_name,
        extra_headers,
    );
    let resp = req.send().await.map_err(|e| {
        (
            None,
            format!(
                "ERR_INFERENCE_PROBE_REQUEST_FAILED|{}",
                describe_reqwest_error(e)
            ),
        )
    })?;
    let status = resp.status();
    if status.is_success() {
        return Ok(());
    }
    let code = status.as_u16();
    let snippet = resp
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect::<String>();
    let snippet_clean = snippet.trim();
    let msg = if snippet_clean.is_empty() {
        format!("ERR_INFERENCE_PROBE_FAILED|{status} / {model_id}")
    } else {
        format!("ERR_INFERENCE_PROBE_FAILED|{status} / {model_id} / {snippet_clean}")
    };
    Err((Some(code), msg))
}

pub async fn test_api_provider_connection(
    input: &crate::domain::ApiProviderTestInput,
    fallback_key: Option<&str>,
    fallback_models: &[crate::domain::ApiManualModelEntry],
) -> crate::domain::ApiProviderTestResult {
    let endpoint_preview =
        crate::domain::build_upstream_endpoint(&input.base_url, input.wire_protocol);
    let key = input
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| fallback_key.map(str::trim).filter(|s| !s.is_empty()));
    let Some(token) = key else {
        return crate::domain::ApiProviderTestResult {
            ok: false,
            latency_ms: 0,
            discovered_models: Vec::new(),
            model_count: 0,
            endpoint_preview,
            account_id: input.account_id.clone(),
            inference_verified: false,
            credential_rejected: false,
            http_status: None,
            error: Some("ERR_MODEL_DISCOVERY_API_KEY_REQUIRED".into()),
        };
    };

    let base = input.base_url.trim();
    // 与网关 base_url 校验完全同口径（精确主机解析，防 127.0.0.1.evil.com
    // 前缀绕过；局域网需开启开关），避免「测试通过、实际路由被拒」
    let base_ok = base.starts_with("https://")
        || crate::gateway::is_loopback_http_url(base)
        || (input.allow_lan_http && crate::gateway::is_lan_http_url(base));
    if !base_ok {
        return crate::domain::ApiProviderTestResult {
            ok: false,
            latency_ms: 0,
            discovered_models: Vec::new(),
            model_count: 0,
            endpoint_preview,
            account_id: input.account_id.clone(),
            inference_verified: false,
            credential_rejected: false,
            http_status: None,
            error: Some("ERR_MODEL_DISCOVERY_BASE_URL_INVALID".into()),
        };
    }

    let tool_id = input
        .provider_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("api_preview");
    let client = match discovery_http_client() {
        Ok(c) => c,
        Err(err) => {
            return crate::domain::ApiProviderTestResult {
                ok: false,
                latency_ms: 0,
                discovered_models: Vec::new(),
                model_count: 0,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected: false,
                http_status: None,
                error: Some(err),
            };
        }
    };
    let started = std::time::Instant::now();
    let models_res = probe_standard_models_list_detailed(
        &client,
        tool_id,
        base,
        token,
        input.auth_scheme,
        input.wire_protocol,
        input.auth_header_name.as_deref(),
        input.models_path.as_deref(),
        &input.extra_headers,
    )
    .await;

    // 1) /models 明确返回 401/402/403 直接判凭据失效（列表接口不看模型，被拒就是 Key 本身被拒）
    if let Err(ref err) = models_res {
        if matches!(err.http_status, Some(401..=403)) {
            return crate::domain::ApiProviderTestResult {
                ok: false,
                latency_ms: started.elapsed().as_millis() as u64,
                discovered_models: Vec::new(),
                model_count: 0,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected: true,
                http_status: err.http_status,
                error: Some(err.message.clone()),
            };
        }
    }

    let discovered_models = models_res.as_ref().ok().cloned().unwrap_or_default();
    let model_count = discovered_models.len();

    // 2) 选候选模型验证真实推理端点（避免 /models 公开放行但 Key 无余额/无权限的假阳性）。
    //    聚合商/中转的 /models 常列出该 Key 实际无权使用的模型，因此首个模型报
    //    400/404 时会换下一个候选再试一次，而不是直接判失败。
    let candidates = candidate_probe_models(
        input.probe_model.as_deref(),
        fallback_models,
        &discovered_models,
    );

    if !candidates.is_empty() {
        let inference_client = match inference_http_client() {
            Ok(c) => c,
            Err(err) => {
                return crate::domain::ApiProviderTestResult {
                    ok: false,
                    latency_ms: started.elapsed().as_millis() as u64,
                    discovered_models,
                    model_count,
                    endpoint_preview,
                    account_id: input.account_id.clone(),
                    inference_verified: false,
                    credential_rejected: false,
                    http_status: None,
                    error: Some(err),
                };
            }
        };
        let mut last_err: Option<(Option<u16>, String)> = None;
        let mut verified = false;
        for model_id in candidates.iter().take(MAX_INFERENCE_PROBE_ATTEMPTS) {
            match probe_standard_inference(
                &inference_client,
                &endpoint_preview,
                model_id,
                token,
                input.auth_scheme,
                input.wire_protocol,
                input.auth_header_name.as_deref(),
                &input.extra_headers,
            )
            .await
            {
                Ok(()) => {
                    verified = true;
                    break;
                }
                Err((http_status, err_msg)) => {
                    // 只有「模型不可用」类错误值得换模型重试；鉴权/限流/5xx 换模型也没用
                    let retry_with_next_model = matches!(http_status, Some(400 | 404 | 422));
                    last_err = Some((http_status, err_msg));
                    if !retry_with_next_model {
                        break;
                    }
                }
            }
        }

        let latency_ms = started.elapsed().as_millis() as u64;
        if verified {
            return crate::domain::ApiProviderTestResult {
                ok: true,
                latency_ms,
                discovered_models,
                model_count,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: true,
                credential_rejected: false,
                http_status: None,
                error: None,
            };
        }
        if let Some((http_status, err_msg)) = last_err {
            // 401/402 是确定的凭据/计费问题；403 既可能是 Key 无权限也可能是该模型
            // 未开通，无法区分，因此只报失败、不动账号状态（交给人判断）。
            let credential_rejected = matches!(http_status, Some(401 | 402));
            return crate::domain::ApiProviderTestResult {
                ok: false,
                latency_ms,
                discovered_models,
                model_count,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected,
                http_status,
                error: Some(err_msg),
            };
        }
    }

    let latency_ms = started.elapsed().as_millis() as u64;
    match models_res {
        Ok(models) => {
            let count = models.len();
            crate::domain::ApiProviderTestResult {
                ok: true,
                latency_ms,
                discovered_models: models,
                model_count: count,
                endpoint_preview,
                account_id: input.account_id.clone(),
                inference_verified: false,
                credential_rejected: false,
                http_status: None,
                error: None,
            }
        }
        Err(err) => crate::domain::ApiProviderTestResult {
            ok: false,
            latency_ms,
            discovered_models: Vec::new(),
            model_count: 0,
            endpoint_preview,
            account_id: input.account_id.clone(),
            inference_verified: false,
            credential_rejected: false,
            http_status: err.http_status,
            error: Some(err.message),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_url_override_always_stays_under_base_host() {
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1", Some("/custom/models")),
            "https://api.example.com/v1/custom/models"
        );
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1/", Some("custom/models")),
            "https://api.example.com/v1/custom/models"
        );
        // 绝对 URL 也只会作为 base 下的路径，不会绕过 base_url 白名单
        assert_eq!(
            build_models_url_with_override(
                "https://api.example.com/v1",
                Some("https://evil.example.net/models")
            ),
            "https://api.example.com/v1/https://evil.example.net/models"
        );
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1", None),
            "https://api.example.com/v1/models"
        );
        assert_eq!(
            build_models_url_with_override("https://api.example.com/v1", Some("  ")),
            "https://api.example.com/v1/models"
        );
    }

    #[test]
    fn doubao_work_models_parsed_from_magpie_cache() {
        // 结构取自 magpie 插件真实缓存（magpie-doubao-work/<app>/models.json）
        let raw = r#"{"v":2,"at":1795590825420,"models":{
            "auto":{"label":"自动","name":"自动","key":"9","efforts":["低","中","高"]},
            "doubao-2.1-pro":{"label":"豆包 2.1 Pro","key":"5"},
            "deepseek-v4.1-flash":{"label":"DeepSeek V4.1 Flash","key":"person-deepseek-v4-1-flash-261017"},
            "glm-5.4":{"label":"GLM 5.4","key":"person-glm-5-4"},
            "qwen-4-max":{"label":"Qwen 4 Max","key":"person-qwen4-max"}
        }}"#;
        let models = doubao_models_from_cache(raw).expect("models");
        let mut ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
        ids.sort();
        assert_eq!(
            ids,
            vec![
                "auto",
                "deepseek-v4.1-flash",
                "doubao-2.1-pro",
                "glm-5.4",
                "qwen4-max"
            ]
        );
        assert!(models.iter().all(|m| m.source == "client"));
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "auto")
                .unwrap()
                .vendor_wire_id,
            "9"
        );
        let doubao_pro = models.iter().find(|m| m.id == "doubao-2.1-pro").unwrap();
        assert_eq!(doubao_pro.display_name, "豆包 2.1 Pro");
        assert_eq!(doubao_pro.vendor_wire_id, "5");
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "glm-5.4")
                .unwrap()
                .vendor_wire_id,
            "person-glm-5-4"
        );
        assert_eq!(
            models
                .iter()
                .find(|m| m.id == "qwen4-max")
                .unwrap()
                .vendor_wire_id,
            "person-qwen4-max"
        );
        // 上下文来自 models.dev 快照（如果有）
        let ds = models
            .iter()
            .find(|m| m.id == "deepseek-v4.1-flash")
            .unwrap();
        assert_eq!(ds.vendor_wire_id, "person-deepseek-v4-1-flash-261017");
        assert!(
            ds.context_window.is_some(),
            "DeepSeek V4.1 Flash 应有上下文窗口"
        );

        // 空 / 坏结构 → None，交给上层回退预设
        assert!(doubao_models_from_cache("{}").is_none());
        assert!(doubao_models_from_cache("not json").is_none());
    }

    #[test]
    fn lobsterai_models_parsed_from_available_endpoint() {
        let json = json!({
            "code": 0,
            "data": [
                { "presetId": "p1", "modelId": "glm-5.3", "displayName": "GLM-5.3" },
                { "presetId": "p2", "modelId": "kimi-k3.1-pro", "accessible": false },
                { "modelId": "deepseek-v4-pro" },
                { "modelId": "glm-5.3" },
                { "modelId": "auto" }
            ]
        });
        let models = parse_lobsterai_models(&json);
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["glm-5.3", "deepseek-v4-pro"],
            "不可用预设与噪声变体都要剔除，重复项去重"
        );
        assert!(models.iter().all(|m| m.source == "live"));
        assert_eq!(models[0].display_name, "GLM-5.3");

        // 业务错误码 / 空数据 → 空结果，交给上层回退
        assert!(parse_lobsterai_models(&json!({"code": 401, "data": []})).is_empty());
        assert!(parse_lobsterai_models(&json!({})).is_empty());
    }

    #[test]
    fn codearts_models_parsed_from_kernel_init_config() {
        // 码道没有模型接口，只能从内核启动配置里取真实清单
        let log = concat!(
            "2026-11-25 13:34:26 [INFO] [MainServe]: [init_post] config: ",
            r#"{"userName":"u","multimodalModels":["deepseek-v4.1-flash","glm-5.3-flash","kimi-k3"],"agent":{}}"#,
            "\n2026-11-25 13:34:27 [INFO] something else\n"
        );
        let models = codearts_models_from_kernel_log(log).expect("models");
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["deepseek-v4.1-flash", "glm-5.3-flash", "kimi-k3"]
        );
        assert!(models.iter().all(|m| m.source == "client"));
        // vendor wire id 必须原样保留（大小写敏感）
        assert_eq!(models[0].vendor_wire_id, "deepseek-v4.1-flash");

        // 没有 marker / JSON 损坏 → None，绝不返回猜测值
        assert!(codearts_models_from_kernel_log("no config here").is_none());
        assert!(codearts_models_from_kernel_log("[init_post] config: {not json}\n").is_none());
    }

    #[test]
    fn noise_filter_keeps_legitimate_max_models() {
        // 回归：`-max` 后缀是正常主力模型（Qwen-Max / DeepSeek-Max 等），
        // 历史实现把它们当作噪声滤掉，导致实时结果反而少于静态目录。
        for keep in [
            "qwen4-max",
            "qwen3.8-max",
            "Qwen3-Max",
            "deepseek-v4-max",
            "glm-5.3-max",
            "gpt-4-max",
        ] {
            assert!(
                !is_noise_variant_id(keep),
                "{keep} 是正常模型，不应被噪声过滤"
            );
        }
        for drop in [
            "auto",
            "default",
            "doubao-for-auto",
            "minimax-image",
            "search_agent_v2",
            "sub_agent",
        ] {
            assert!(is_noise_variant_id(drop), "{drop} 应被噪声过滤");
        }
    }

    #[test]
    fn parses_workbuddy_qoder_minimax_and_openai_model_payloads() {
        let wb_json = json!({
            "data": {
                "agents": [{ "name": "cli", "models": ["deepseek-v4-pro", "hy4flash-free", "glm-5.3"] }],
                "models": [
                    { "id": "deepseek-v4-pro", "name": "DeepSeek-V4-Pro", "rate": 0.51, "free": false },
                    { "id": "hy4flash-free", "name": "Hy4 flash", "rate": 0, "free": true },
                    { "id": "glm-5.3", "name": "GLM-5.3", "rate": 0.69, "free": false },
                    { "id": "qwen4-max", "name": "Qwen4 Max", "rate": 0.4, "free": false },
                    { "id": "unused-web-only", "name": "Unused", "rate": 1.0 }
                ]
            }
        });
        let wb = parse_workbuddy_v3_config(&wb_json);
        // 回归：命中 cli agent 后仍必须保留 data.models 中的**全部**模型
        // （含未被任何 agent 声明的 qwen4-max），不得再丢弃其余条目。
        assert_eq!(wb.len(), 5);
        assert_eq!(wb[0].id, "deepseek-v4-pro");
        assert_eq!(wb[0].credit_multiplier, Some(0.51));
        assert!(wb[1].is_free);
        assert_eq!(wb[1].id, "hy4flash-free");
        assert!(wb.iter().any(|m| m.id == "qwen4-max"));

        let qoder_json = json!({
            "data": {
                "chat": [
                    { "key": "dmodel", "display_name": "DeepSeek-V4-Pro", "enable": true, "price_factor": 0.5 },
                    { "key": "gmodel", "display_name": "GLM-5.3", "enable": true, "price_factor": 0.8 },
                    { "key": "kmodel_latest", "display_name": "Kimi-K3.1-Pro", "enable": false, "price_factor": 1.0 },
                    { "key": "auto", "display_name": "Auto", "enable": true, "price_factor": 0 }
                ],
                "code": [
                    { "key": "kmodel", "display_name": "Kimi-K2.8", "enable": true, "price_factor": 0.8 }
                ],
                "agent": [
                    { "key": "qmodel_38max", "display_name": "Qwen3.8 Max", "enable": true, "price_factor": 0.5 }
                ]
            }
        });
        let qd = parse_qoder_model_list(&qoder_json);
        // 回归：必须遍历全部场景桶（chat / code / agent），而非写死的 app+chat。
        assert_eq!(qd.len(), 4);
        assert_eq!(qd[0].id, "deepseek-v4-pro");
        assert_eq!(qd[0].vendor_wire_id, "dmodel");
        assert_eq!(qd[0].credit_multiplier, Some(0.5));
        assert_eq!(qd[1].id, "glm-5.3");
        assert_eq!(qd[1].vendor_wire_id, "gmodel");
        assert!(qd.iter().any(|m| m.vendor_wire_id == "kmodel"));
        assert!(qd.iter().any(|m| m.vendor_wire_id == "qmodel_38max"));

        let mm_json = json!({
            "providers": [{
                "name": "minimax",
                "config": {
                    "models": [
                        { "id": "MiniMax-M3.1-Flash-Preview", "name": "M3.1-Flash-Preview", "type": "chat" },
                        { "id": "MiniMax-Image", "name": "MiniMax Image", "type": "image" }
                    ]
                }
            }]
        });
        let mm = parse_minimax_models(&mm_json);
        assert_eq!(mm.len(), 1);
        assert_eq!(mm[0].id, "minimax-m3.1-flash");
        assert_eq!(mm[0].vendor_wire_id, "MiniMax-M3.1-Flash-Preview");

        // 回归：非 minimax provider 名与扁平 data.models 也必须被接受。
        let mm_flat = json!({
            "data": { "models": [
                { "id": "MiniMax-M3", "name": "M3", "type": "chat" },
                { "id": "MiniMax-Video", "name": "Video", "type": "video" }
            ] }
        });
        let mmf = parse_minimax_models(&mm_flat);
        assert_eq!(mmf.len(), 1);
        assert_eq!(mmf[0].id, "minimax-m3");
    }

    #[test]
    fn openai_parser_accepts_multiple_payload_shapes() {
        let data_shape = json!({ "data": [{ "id": "gpt-4o" }] });
        assert_eq!(
            parse_openai_models_list("custom_api_key", &data_shape).len(),
            1
        );

        let models_shape = json!({ "models": [{ "model": "glm-4" }] });
        assert_eq!(
            parse_openai_models_list("custom_api_key", &models_shape).len(),
            1
        );

        let items_shape = json!({ "items": [{ "name": "kimi-k2" }] });
        assert_eq!(
            parse_openai_models_list("custom_api_key", &items_shape).len(),
            1
        );

        let root_array = json!([{ "id": "deepseek-v3" }]);
        assert_eq!(
            parse_openai_models_list("custom_api_key", &root_array).len(),
            1
        );
    }

    #[test]
    fn models_endpoint_respects_versioned_base_urls() {
        assert_eq!(
            build_models_endpoint("https://api.openai.com"),
            "https://api.openai.com/v1/models"
        );
        assert_eq!(
            build_models_endpoint("https://api.openai.com/v1"),
            "https://api.openai.com/v1/models"
        );
        // 回归：智谱 / 火山 / Gemini 的版本化路径不得被拼成 `/v4/v1/models`。
        assert_eq!(
            build_models_endpoint("https://open.bigmodel.cn/api/paas/v4"),
            "https://open.bigmodel.cn/api/paas/v4/models"
        );
        assert_eq!(
            build_models_endpoint("https://ark.cn-beijing.volces.com/api/v3"),
            "https://ark.cn-beijing.volces.com/api/v3/models"
        );
        assert_eq!(
            build_models_endpoint("https://generativelanguage.googleapis.com/v1beta/openai"),
            "https://generativelanguage.googleapis.com/v1beta/openai/models"
        );
    }

    #[test]
    fn qoder_snapshot_reads_real_machine_id_key() {
        // 回归：适配器写入的键名是 `auth.machine-id`，历史实现读 `machine_id`。
        let mut files = HashMap::new();
        files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode("qk-token".as_bytes()),
        );
        files.insert(
            QODER_MACHINE_ID_FILE.to_string(),
            BASE64.encode("machine-123".as_bytes()),
        );
        let cred = CredentialEnvelope {
            tool_id: "qoder_cn".into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let (token, _, machine_id) = extract_token_and_extra(&cred);
        assert_eq!(token.as_deref(), Some("qk-token"));
        assert_eq!(machine_id.as_deref(), Some("machine-123"));
    }

    #[test]
    fn workbuddy_snapshot_reads_real_auth_filename_and_enterprise_id() {
        // 回归：适配器写入 `workbuddy-desktop.info`，历史实现只认 `session.json`。
        let sess = json!({
            "auth": { "accessToken": "wb-token", "endpoint": "https://copilot.tencent.com", "domain": "copilot.tencent.com" },
            "account": { "uid": "42", "enterpriseId": "ent-99" }
        });
        let mut files = HashMap::new();
        files.insert(
            WORKBUDDY_AUTH_FILENAME.to_string(),
            BASE64.encode(serde_json::to_vec(&sess).unwrap()),
        );
        files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode("wb-plain-token".as_bytes()),
        );
        let cred = CredentialEnvelope {
            tool_id: "workbuddy".into(),
            uid: "42".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let params = extract_workbuddy_probe_params(&cred).unwrap();
        let base = params.endpoint;
        let token = params.token;
        let uid = params.uid;
        let domain = params.domain;
        let enterprise_id = params.enterprise_id;
        assert_eq!(base, "https://copilot.tencent.com");
        assert_eq!(token, "wb-plain-token");
        assert_eq!(uid, "42");
        assert_eq!(domain.as_deref(), Some("copilot.tencent.com"));
        assert_eq!(enterprise_id.as_deref(), Some("ent-99"));
    }

    #[test]
    fn workbuddy_ai_snapshot_uses_international_auth_file_and_default_domain() {
        let sess = json!({
            "auth": { "accessToken": "wb-ai-token", "endpoint": "https://www.workbuddy.ai" },
            "account": { "uid": "77" }
        });
        let mut files = HashMap::new();
        files.insert(
            WORKBUDDY_AI_AUTH_FILENAME.to_string(),
            BASE64.encode(serde_json::to_vec(&sess).unwrap()),
        );
        let cred = CredentialEnvelope {
            tool_id: "workbuddy_ai".into(),
            uid: "77".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let params = extract_workbuddy_probe_params(&cred).unwrap();
        assert_eq!(params.endpoint, "https://www.workbuddy.ai");
        assert_eq!(params.token, "wb-ai-token");
        assert_eq!(params.uid, "77");
        assert_eq!(params.domain.as_deref(), Some("www.workbuddy.ai"));
    }

    #[test]
    fn workbuddy_ai_config_parses_credits_multiplier() {
        let body = json!({
            "data": {
                "agents": [{
                    "name": "cli",
                    "models": [
                        "deepseek-v4.1-flash-sg",
                        "hy4flash-free",
                        "gpt-6.3-astra"
                    ]
                }],
                "models": [{
                    "id": "deepseek-v4.1-flash-sg",
                    "credits": "x0.11"
                }, {
                    "id": "hy4flash-free",
                    "credits": "x0.00 credits"
                }, {
                    "id": "gpt-6.3-astra",
                    "credits": "x4.34 credits"
                }]
            }
        });
        let models = parse_workbuddy_v3_config_for("workbuddy_ai", &body);
        let sg = models
            .iter()
            .find(|m| m.id == "deepseek-v4.1-flash-sg")
            .unwrap();
        assert_eq!(sg.credit_multiplier, Some(0.11));
        assert_eq!(sg.vendor_wire_id, "deepseek-v4.1-flash-sg");
        let free = models.iter().find(|m| m.id == "hy4flash-free").unwrap();
        assert_eq!(free.credit_multiplier, Some(0.0));
        assert!(free.is_free);
        let gpt = models.iter().find(|m| m.id == "gpt-6.3-astra").unwrap();
        assert_eq!(gpt.credit_multiplier, Some(4.34));
        assert_eq!(gpt.family, "GPT");
    }

    #[test]
    fn trae_snapshot_reads_auth_entries_token() {
        let entries = json!({
            "iCubeAuthInfo://icube.cloudide": "{\"token\":\"trae-jwt\",\"userId\":\"7\"}"
        });
        let mut files = HashMap::new();
        files.insert(
            TRAE_AUTH_ENTRIES_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&entries).unwrap()),
        );
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".into(),
            uid: "7".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let (token, _, _) = extract_token_and_extra(&cred);
        assert_eq!(token.as_deref(), Some("trae-jwt"));
    }

    #[test]
    fn parse_trae_detail_param_reads_config_name_and_skips_custom_models() {
        let body = json!({
            "function_configs": [
                {
                    "function": "solo_agent",
                    "config_info_list": [
                        {
                            "config_name": "DeepSeek-V4.1-Flash",
                            "display_name": "DeepSeek V4.1 Flash",
                            "is_custom_model": false,
                            "enabled": true
                        },
                        {
                            "config_name": "my-custom-slot",
                            "display_name": "Custom",
                            "is_custom_model": true,
                            "enabled": true
                        }
                    ]
                }
            ]
        });
        let parsed = parse_trae_detail_param(&body);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "deepseek-v4.1-flash");
        assert_eq!(parsed[0].vendor_wire_id, "DeepSeek-V4.1-Flash");
        assert_eq!(parsed[0].source, "live");
    }

    #[test]
    fn parse_minimax_models_reads_object_map_and_model_order() {
        let body = json!({
            "providers": [
                {
                    "providerId": "minimax",
                    "config": {
                        "model_order": ["MiniMax-M3.1-Flash", "MiniMax-M3"],
                        "models": {
                            "MiniMax-M3": {
                                "name": "MiniMax M3",
                                "limit": { "context": 512000, "output": 64000 }
                            },
                            "MiniMax-M3.1-Flash": {
                                "name": "MiniMax M3.1 Flash",
                                "limit": { "context": 256000, "output": 32000 }
                            },
                            "hailuo-video-01": {
                                "name": "Video",
                                "type": "video"
                            }
                        }
                    }
                }
            ]
        });
        let parsed = parse_minimax_models(&body);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "minimax-m3.1-flash");
        assert_eq!(parsed[0].vendor_wire_id, "MiniMax-M3.1-Flash");
        assert_eq!(parsed[0].context_window, Some(256000));
        assert_eq!(parsed[0].max_output_tokens, Some(32000));
        assert_eq!(parsed[1].id, "minimax-m3");
        assert_eq!(parsed[1].context_window, Some(512000));
    }

    #[test]
    fn trae_noise_variants_are_filtered_while_real_models_remain() {
        let body = json!({
            "function_configs": [
                {
                    "function": "chat_v3",
                    "config_info_list": [
                        { "config_name": "DeepSeek-V4.1-Flash", "enabled": true },
                        { "config_name": "Qwen4-Max", "enabled": true },
                        { "config_name": "glm-5.3__dev", "enabled": true },
                        { "config_name": "glm-5.3__max", "enabled": true },
                        { "config_name": "custom_model_123", "enabled": true },
                        { "config_name": "file-search-v1", "enabled": true },
                        { "config_name": "solo-explore-agent", "enabled": true }
                    ]
                }
            ]
        });
        let parsed = parse_trae_detail_param(&body);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["deepseek-v4.1-flash", "qwen4-max"]);
    }

    #[test]
    fn workbuddy_filters_noise_and_non_chat_models() {
        let wb_json = json!({
            "data": {
                "models": [
                    { "id": "deepseek-v4-pro", "name": "DeepSeek-V4-Pro", "type": "chat" },
                    { "id": "hy4flash-free", "name": "Hy4 Flash", "free": true },
                    { "id": "codewise-nes-a4", "name": "Codewise" },
                    { "id": "hunyuan-video-v2", "name": "Video" },
                    { "id": "hunyuan-image-v1", "name": "Image" },
                    { "id": "fast-model", "name": "Fast" },
                    { "id": "custom-art", "name": "Art", "type": "image" }
                ]
            }
        });
        let parsed = parse_workbuddy_v3_config(&wb_json);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["deepseek-v4-pro", "hy4flash-free"]);
    }

    #[test]
    fn lobsterai_dedups_post_normalization_and_filters_disabled() {
        let json = json!({
            "code": 0,
            "data": [
                { "modelId": "DeepSeek-V4.1-Flash", "displayName": "DeepSeek V4.1 Flash" },
                { "modelId": "deepseek-v4.1-flash", "displayName": "DeepSeek V4.1 Flash" },
                { "modelId": "glm-5.3", "enabled": false }
            ]
        });
        let parsed = parse_lobsterai_models(&json);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["deepseek-v4.1-flash"]);
    }

    #[test]
    fn qoder_respects_error_codes_and_noise_filter() {
        assert!(parse_qoder_model_list(&json!({
            "code": 401,
            "data": { "chat": [{ "key": "dmodel", "enable": true }] }
        }))
        .is_empty());
        assert!(parse_qoder_model_list(&json!({
            "success": false,
            "data": { "chat": [{ "key": "dmodel", "enable": true }] }
        }))
        .is_empty());
    }

    #[test]
    fn parse_doubao_brief_list_extracts_work_task_models_including_mimo() {
        let body = json!({
            "code": 0,
            "data": {
                "entry_list": [
                    {
                        "action_bar_key": "coco_deep_thinking",
                        "active_switch_conf": {
                            "menu_conf_v2": {
                                "mode_list": {
                                    "item_list": [
                                        {
                                            "mode_id": "3",
                                            "agent_mode": 1,
                                            "model_list": {
                                                "item_list": [
                                                    { "name": "自动", "model_item_key": "9" },
                                                    { "name": "豆包 2.1 Pro", "model_item_key": "5" },
                                                    { "name": "MiMo V2.6 Pro", "model_item_key": "person-mimo-v2-6-pro" },
                                                    { "name": "MiMo V2.6 Flash", "model_item_key": "person-mimo-v2-6-flash" }
                                                ]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }
                ]
            }
        });
        let parsed = parse_doubao_brief_list(&body);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["auto", "doubao-2.1-pro", "mimo-v2.6-pro", "mimo-v2.6-flash"]
        );
        assert!(parsed.iter().all(|m| m.source == "live"));
        assert_eq!(parsed[0].vendor_wire_id, "9");
        assert_eq!(parsed[1].vendor_wire_id, "5");
        assert_eq!(parsed[2].vendor_wire_id, "person-mimo-v2-6-pro");
        assert_eq!(parsed[3].vendor_wire_id, "person-mimo-v2-6-flash");

        assert!(parse_doubao_brief_list(&json!({ "code": 710010702 })).is_empty());
    }

    #[test]
    fn parse_doubao_brief_list_collects_reasoning_levels_and_ids() {
        let body = json!({
            "code": 0,
            "data": {
                "entry_list": [{
                    "action_bar_key": "coco_deep_thinking",
                    "active_switch_conf": {
                        "menu_conf_v2": {
                            "mode_list": {
                                "item_list": [{
                                    "mode_id": "3",
                                    "agent_mode": 1,
                                    "model_list": {
                                        "item_list": [
                                            {
                                                "name": "豆包 2.1 Pro",
                                                "model_item_key": "5",
                                                "reasoning_effort_config": {
                                                    "default_level": 2,
                                                    "option_list": [
                                                        { "name": "低", "level": 1 },
                                                        { "name": "中", "level": 2 },
                                                        { "name": "高", "level": 3 },
                                                        { "name": "最高", "level": "max_id" },
                                                        { "name": "未知", "level": 9 }
                                                    ]
                                                }
                                            },
                                            { "name": "自动", "model_item_key": "9" }
                                        ]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        });
        let parsed = parse_doubao_brief_list(&body);
        let pro = parsed
            .iter()
            .find(|m| m.id == "doubao-2.1-pro")
            .expect("应解析出豆包 2.1 Pro");
        assert_eq!(pro.reasoning_levels, vec!["low", "medium", "high", "max"]);
        // 数字 level 转文本，字符串 level 原样保留；未知名称被跳过。
        assert_eq!(pro.reasoning_level_ids, vec!["1", "2", "3", "max_id"]);
        let auto = parsed
            .iter()
            .find(|m| m.id == "auto")
            .expect("应解析出自动");
        assert!(auto.reasoning_levels.is_empty());
        assert!(auto.reasoning_level_ids.is_empty());
    }

    #[test]
    fn parse_trae_detail_param_matches_ide_picker_visibility_and_ignores_model_detail_list() {
        let body = json!({
            "function_configs": [
                {
                    "function": "solo_agent",
                    "config_info_list": [
                        {
                            "config_name": "DeepSeek-V4.1-Flash",
                            "display_name": "DeepSeek V4.1 Flash",
                            "usage": "chat_completion",
                            "config_switch": true,
                            "status": true,
                            "is_invisible_to_user": false,
                            "is_custom_model": false,
                            "context_window_tokens": { "dev": 256000, "max": 1000000 },
                            "reasoning_effort_config": {
                                "options": ["light", "high", "extra_high", "turbo"]
                            },
                            "display_contact_config": r#"{"consumption_rate":{"enable":true,"data":{"rate":0.12}}}"#,
                            "model_detail_list": [
                                { "model_name": "DeepSeek-V4.1-Flash__dev", "max_tokens": 32768 },
                                { "model_name": "DeepSeek-V4.1-Flash__max", "max_tokens": 65536 }
                            ]
                        },
                        {
                            "config_name": "glm-5",
                            "display_name": "GLM-5",
                            "usage": "chat_completion",
                            "config_switch": true,
                            "status": true,
                            "context_window_tokens": { "dev": 200000, "max": 200000 },
                            "model_detail_list": [
                                { "model_name": "glm-5__dev", "max_tokens": 16384 },
                                { "model_name": "glm-5__max" }
                            ]
                        },
                        {
                            "config_name": "enterprise-qwen-max",
                            "display_name": "Enterprise Qwen Max",
                            "usage": "chat_completion",
                            "config_source": 2,
                            "is_custom_model": true,
                            "status": true
                        },
                        {
                            "config_name": "doubao-for-auto",
                            "usage": "chat_completion",
                            "is_invisible_to_user": true
                        },
                        {
                            "config_name": "hidden-channel",
                            "usage": "chat_completion",
                            "is_invisible_to_user": true
                        },
                        {
                            "config_name": "helper-summary",
                            "usage": "summary",
                            "status": true
                        },
                        {
                            "config_name": "switched-off-model",
                            "usage": "chat_completion",
                            "config_switch": false
                        },
                        {
                            "config_name": "personal-custom-slot",
                            "usage": "chat_completion",
                            "display_config": { "is_custom_model": true }
                        }
                    ]
                }
            ]
        });
        let parsed = parse_trae_detail_param(&body);
        let ids: Vec<&str> = parsed.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "deepseek-v4.1-flash",
                "deepseek-v4.1-flash@max",
                "glm-5",
                "enterprise-qwen-max"
            ]
        );
        assert_eq!(parsed[0].credit_multiplier, Some(0.12));
        assert_eq!(parsed[0].context_window, Some(256000));
        assert_eq!(parsed[0].context_source.as_deref(), Some("live"));
        assert_eq!(parsed[0].max_output_tokens, Some(32768));
        assert_eq!(
            parsed[0]
                .reasoning_levels
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["light", "high", "extra_high"]
        );
        assert_eq!(
            parsed[0].upstream_model_name.as_deref(),
            Some("DeepSeek-V4.1-Flash__dev")
        );
        assert!(parsed[0].context_window_tiers.is_empty());

        // MAX 档作为独立 @max 模型暴露，带真实 1M 上下文与 __max 上游明细名
        assert_eq!(parsed[1].vendor_wire_id, "DeepSeek-V4.1-Flash");
        assert_eq!(
            parsed[1].upstream_model_name.as_deref(),
            Some("DeepSeek-V4.1-Flash__max")
        );
        assert_eq!(parsed[1].context_window, Some(1_000_000));
        assert_eq!(parsed[1].max_output_tokens, Some(65536));
        assert_eq!(parsed[1].credit_multiplier, Some(0.12));
        // @max 克隆继承基础模型声明的思考档位
        assert_eq!(parsed[1].reasoning_levels, parsed[0].reasoning_levels);

        // dev == max 同值不拆分、不误标多档；且 __dev 实测 max_tokens 应覆盖 models.dev 静态值
        assert_eq!(parsed[2].context_window, Some(200000));
        assert_eq!(parsed[2].max_output_tokens, Some(16384));
        assert!(parsed[2].context_window_tiers.is_empty());
        // 未声明 reasoning_effort_config 的模型不发档位
        assert!(parsed[2].reasoning_levels.is_empty());
        assert!(parsed[3].reasoning_levels.is_empty());
    }

    #[tokio::test]
    async fn api_provider_probe_rejects_public_models_with_failing_inference() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{ "id": "deepseek-chat" }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string("invalid api key"))
            .mount(&server)
            .await;

        let input = crate::domain::ApiProviderTestInput {
            provider_id: Some("api_deepseek".into()),
            account_id: Some("acc-bad".into()),
            base_url: server.uri(),
            wire_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            extra_headers: HashMap::new(),
            models_path: None,
            allow_lan_http: false,
            api_key: Some("sk-bad-key".into()),
            probe_model: None,
        };
        let res = test_api_provider_connection(&input, None, &[]).await;
        assert!(!res.ok, "/models 200 但推理 401 时必须判失败");
        assert!(!res.inference_verified);
        assert_eq!(res.http_status, Some(401));
        assert!(
            res.credential_rejected,
            "推理端点 401 属于凭据被拒，应允许命令层降级账号状态"
        );
        assert_eq!(res.account_id.as_deref(), Some("acc-bad"));
    }

    #[tokio::test]
    async fn api_provider_probe_retries_next_model_on_model_level_error() {
        use wiremock::matchers::{body_string_contains, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        // 第一个候选模型（聚合商列出来了但该 Key 无权使用）→ 404
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{ "id": "gpt-4-legacy" }, { "id": "deepseek-chat" }]
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_string_contains("gpt-4-legacy"))
            .respond_with(ResponseTemplate::new(404).set_body_string("model not found"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_string_contains("deepseek-chat"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "x",
                "choices": [{ "message": { "role": "assistant", "content": "hi" } }]
            })))
            .mount(&server)
            .await;

        let input = crate::domain::ApiProviderTestInput {
            provider_id: Some("api_agg".into()),
            account_id: Some("acc-ok".into()),
            base_url: server.uri(),
            wire_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            extra_headers: HashMap::new(),
            models_path: None,
            allow_lan_http: false,
            api_key: Some("sk-good-key".into()),
            probe_model: None,
        };
        let res = test_api_provider_connection(&input, None, &[]).await;
        assert!(
            res.ok,
            "首个候选模型 404 时应换下一个候选重试，而不是判整把 Key 失败：{:?}",
            res.error
        );
        assert!(res.inference_verified);
        assert!(!res.credential_rejected);
        assert_eq!(res.model_count, 2);
    }

    #[tokio::test]
    async fn api_provider_probe_rejects_cross_host_redirect() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", "https://attacker.invalid/v1/models"),
            )
            .mount(&server)
            .await;

        let input = crate::domain::ApiProviderTestInput {
            provider_id: Some("api_relay".into()),
            account_id: Some("acc-relay".into()),
            base_url: server.uri(),
            wire_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            auth_scheme: crate::domain::ApiAuthScheme::Bearer,
            auth_header_name: None,
            extra_headers: HashMap::new(),
            models_path: None,
            allow_lan_http: false,
            api_key: Some("sk-relay-key".into()),
            probe_model: None,
        };
        let res = test_api_provider_connection(&input, None, &[]).await;
        assert!(!res.ok, "跨主机重定向必须判失败");
        assert!(!res.credential_rejected, "重定向被拒不是凭据问题");
        let err = res.error.unwrap_or_default();
        assert!(
            err.contains("ERR_ADAPTER_UNSAFE_REDIRECT"),
            "错误信息应说明是重定向被拒，实际：{err}"
        );
    }

    #[test]
    fn candidate_probe_models_dedupes_and_caps_candidates() {
        let discovered = vec![
            crate::domain::UpstreamModelOption {
                id: "api_x/a".into(),
                vendor_wire_id: "a".into(),
                ..Default::default()
            },
            crate::domain::UpstreamModelOption {
                id: "api_x/b".into(),
                vendor_wire_id: "b".into(),
                ..Default::default()
            },
        ];
        let manual = vec![
            crate::domain::ApiManualModelEntry {
                id: "a".into(),
                display_name: None,
                vendor_wire_id: None,
                context_window: None,
                max_output_tokens: None,
            },
            crate::domain::ApiManualModelEntry {
                id: "api_x/c".into(),
                display_name: None,
                vendor_wire_id: Some("c".into()),
                context_window: None,
                max_output_tokens: None,
            },
        ];

        // 显式指定时只探测该模型，不拿别的模型顶替
        assert_eq!(
            candidate_probe_models(Some("b"), &manual, &discovered),
            vec!["b".to_string()]
        );
        // 未指定时按「Key 自己列出的模型 → 厂商预设」排序并去重
        assert_eq!(
            candidate_probe_models(None, &manual, &discovered),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
        // 最多 3 个候选，避免给测试连接拖出十几秒
        let many: Vec<_> = (0..5)
            .map(|i| crate::domain::UpstreamModelOption {
                id: format!("api_x/m{i}"),
                vendor_wire_id: format!("m{i}"),
                ..Default::default()
            })
            .collect();
        assert_eq!(candidate_probe_models(None, &[], &many).len(), 3);
        assert!(candidate_probe_models(None, &[], &[]).is_empty());
    }

    /// T3.3：外部插件注入的 `ModelDiscoverer` 结果按 `live` 落库，并登记 wire ID。
    struct StubDiscoverer {
        models: Vec<crate::plugins::snapshot::DiscoveredModel>,
    }

    #[async_trait::async_trait]
    impl crate::plugins::snapshot::ModelDiscoverer for StubDiscoverer {
        fn id(&self) -> &str {
            "stub"
        }

        async fn discover_models(
            &self,
            _cred: &CredentialEnvelope,
        ) -> Result<Vec<crate::plugins::snapshot::DiscoveredModel>, String> {
            Ok(self.models.clone())
        }
    }

    fn stub_cred(tool_id: &str) -> CredentialEnvelope {
        CredentialEnvelope {
            tool_id: tool_id.into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok".into(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        }
    }

    #[tokio::test]
    async fn plugin_discoverer_models_are_live_and_register_wire_ids() {
        let tool_id = "t33_plugin_live";
        let cred = stub_cred(tool_id);
        let discoverer = StubDiscoverer {
            models: vec![crate::plugins::snapshot::DiscoveredModel {
                id: "gpt-5.4".into(),
                wire_id: Some("GPT-5.4-raw".into()),
                display_name: "GPT-5.4".into(),
                context_window: Some(400_000),
                max_output_tokens: Some(128_000),
            }],
        };

        let outcome = probe_models_for_account_with(&cred, Some(&discoverer)).await;
        assert!(outcome.is_live());
        assert!(outcome.is_authoritative());
        assert!(outcome.error.is_none());
        assert_eq!(outcome.models.len(), 1);
        assert_eq!(outcome.models[0].source, "live");
        assert_eq!(outcome.models[0].vendor_wire_id, "GPT-5.4-raw");
        // 探测结果需登记到进程内注册表，网关解析 wire ID 才能命中。
        assert_eq!(
            crate::domain::live_wire_model_id(tool_id, "gpt-5.4").as_deref(),
            Some("GPT-5.4-raw")
        );
        assert_eq!(
            crate::domain::resolve_model_limits(Some(tool_id), "gpt-5.4"),
            (Some(400_000), Some(128_000))
        );
    }

    #[tokio::test]
    async fn empty_plugin_discovery_falls_back_as_non_authoritative() {
        let tool_id = "t33_plugin_empty";
        let cred = stub_cred(tool_id);
        let discoverer = StubDiscoverer { models: Vec::new() };

        let outcome = probe_models_for_account_with(&cred, Some(&discoverer)).await;
        assert!(!outcome.is_authoritative());
        assert_eq!(outcome.source, "catalog");
        assert!(outcome
            .error
            .as_deref()
            .is_some_and(|e| e.contains("ERR_MODEL_CATALOG_EMPTY")));
    }

    /// 验收「入库测试」：插件探测结果只有 `live` 才允许写 `account_discovered_models`。
    #[tokio::test]
    async fn plugin_discovered_models_are_persisted_to_account_cache() {
        let tool_id = "t33_plugin_persist";
        let dir = std::env::temp_dir().join(format!("qwitch-models-{}", uuid::Uuid::new_v4()));
        let db =
            crate::storage::QwitchDatabase::open(&dir.join("qwitch.db")).expect("open temp db");
        let cred = stub_cred(tool_id);
        let account_id = db
            .upsert_account(&[7u8; 32], Some("T3.3"), &cred)
            .expect("seed account")
            .id;

        let discoverer = StubDiscoverer {
            models: vec![crate::plugins::snapshot::DiscoveredModel {
                id: "gpt-5.4".into(),
                wire_id: Some("GPT-5.4-raw".into()),
                display_name: "GPT-5.4".into(),
                context_window: None,
                max_output_tokens: None,
            }],
        };
        let outcome = probe_models_for_account_with(&cred, Some(&discoverer)).await;
        assert!(outcome.is_authoritative());
        db.save_cached_account_models(&account_id, tool_id, &outcome.models)
            .expect("persist live models");

        let map = db.load_cached_models_map().expect("load cache");
        let cached = map.get(&account_id).expect("models persisted");
        assert_eq!(cached.len(), 1);
        assert_eq!(cached[0].id, "gpt-5.4");
        assert_eq!(cached[0].vendor_wire_id, "GPT-5.4-raw");
        assert_eq!(cached[0].source, "live");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
