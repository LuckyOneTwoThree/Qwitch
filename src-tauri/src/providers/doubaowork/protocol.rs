use chrono::Utc;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use uuid::Uuid;

use crate::adapter::doubaowork::DoubaoWorkAdapter;
use crate::domain::{CredentialEnvelope, PoolMember};

use crate::gateway::ir::{IrPart, IrRequest, IrRole};
use crate::gateway::read_bounded_response_text;

const DOUBAO_BASE: &str = "https://www.doubao.com";
const FALLBACK_BOT_ID: &str = "7338286299411103781";
const DOUBAO_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/147.0.0.0 Safari/537.36";
const MAX_PROMPT_BYTES: usize = 100 * 1024;
/// 会话（bot_id / web_id / ttwid）缓存时长。旧值 60s 意味着每个稍慢的请求前
/// 都要多打一次 `/alice/user/launch`，既加时延又白增上游请求量。
const LAUNCH_TTL_MS: i64 = 30 * 60_000;
const CHALLENGE_COOLDOWN_MS: i64 = 5 * 60_000;

const TOOL_INSTRUCTION: &str = include_str!("prompts/tool_instruction.txt");

/// 豆包内容安全审核的固定话术前缀。
///
/// 真机证据：同账号、同模型、同一句「你好」，第一次被上游拦下并返回这段固定话术，
/// 原样重发即通过；两次请求在网关里都被记成 success。也就是说这是**上游概率性
/// 内容审核**，既不是账号故障，也不是 401/403 风控——但旧实现把它当普通正文
/// 吐给了客户端，用户看到的是一句「涉嫌违规」的假回复。
///
/// 识别到它必须按「可重试的上游错误」处理：换号/重发，绝不作为正常回复下发。
pub(crate) const DOUBAO_MODERATION_MARKER: &str = include_str!("prompts/moderation_marker.txt");

/// 已知审核话术的稳定长前缀（只到「点击」为止）。
///
/// 用于「探测窗口到期」与「流已收尾」的**精确**判定：正文必须仍是这句话的前缀
/// 才算被拦。只看 14 字前缀会把「该内容涉嫌违反豆包使用规范，不过这是用户让我
/// 复述的」这类正常回答也判成被拦——多要求 17 个字，误判面几乎归零。
/// 故意不包含后面的引号（半角/全角引号在不同端上不一致）。
const MODERATION_NOTICE_HEAD: &str = include_str!("prompts/moderation_notice_head.txt");

/// 审核话术整段的长度上限。超过它的正文即使以该前缀开头，也算模型在正常讨论
/// 这句话（比如用户问「豆包这条提示是什么意思」），不能误判成本轮被拦。
const MODERATION_NOTICE_MAX_CHARS: usize = 200;

/// 首字预读阶段「正文仍可能是审核话术」的观察窗口。
///
/// 话术常常被拆成多个增量（先到「该内容」几个字），此时不能立刻把 200 交给客户端，
/// 否则话术就播出去了。但也不能无限等——正常回复若碰巧以这几个字开头，
/// 最多被拖这么久就照常放行。
///
/// 真机上审核话术通常秒级连吐（观测 0.3~1.2s 内出完整句），2.5s 足够把「在念话术」
/// 和「正常开头碰巧相同」分开；旧值 5s 会让每个以这三个字开头的正常请求白等 5 秒。
const MODERATION_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(2500);

/// 审核拦截的内部错误码：网关靠它（或 [`DOUBAO_MODERATION_MARKER`]）识别「同号重试」，
/// 并作为 `error_code` 下发给外部客户端。
pub(crate) const DOUBAO_MODERATION_ERROR: &str = "ERR_DOUBAOWORK_MODERATION_BLOCKED";

/// 审核拦截下发给外部客户端的可读文案：ERR 码只放进错误帧的 `code` 字段，
/// 不写进 `message`，避免 Claude Code / Codex 等把裸码直接展示给用户。
pub(crate) const DOUBAO_MODERATION_MESSAGE: &str = "Doubao content moderation blocked this request. Shorten or rewrite the prompt and try again, or switch models.";

#[derive(Debug, Clone)]
pub(crate) struct DoubaoModelSpec {
    pub key: String,
    pub item_id: u64,
    pub default_level: u8,
    pub mode_id: &'static str,
    pub agent_mode: u64,
    /// 客户端请求思考强度时，由 `doubao_effort` 选出的上游 `level` 值；
    /// `None` 表示保持模型默认（请求体输出与旧行为完全一致）。
    pub reasoning_effort: Option<Value>,
}

pub(crate) fn resolve_doubao_model_spec(wire_model: &str) -> DoubaoModelSpec {
    let trimmed = wire_model.trim();
    let lower = trimmed.to_ascii_lowercase();
    let (key, item_id, default_level) = match lower.as_str() {
        "9" | "auto" => ("9".to_string(), 9, 8),
        "5" | "doubao-2.1-pro" => ("5".to_string(), 5, 5),
        "seed-lite-7b" | "doubao-2.1-lite" => ("seed-lite-7b".to_string(), 10001, 5),
        "person-deepseek-v4-1-flash-261017" | "deepseek-v4.1-flash" | "deepseek-v4-1-flash" => {
            ("person-deepseek-v4-1-flash-261017".to_string(), 10001, 5)
        }
        "person-deepseek-v4-pro-ga-260813" | "deepseek-v4-pro" => {
            ("person-deepseek-v4-pro-ga-260813".to_string(), 10001, 5)
        }
        "person-kimi-k3-1-pro-261111" | "kimi-k3.1-pro" => {
            ("person-kimi-k3-1-pro-261111".to_string(), 10001, 5)
        }
        "person-kimi-k3-1-pro-highspeed-261111"
        | "kimi-k3.1-pro-fast"
        | "kimi-k3.1-pro-highspeed" => (
            "person-kimi-k3-1-pro-highspeed-261111".to_string(),
            10001,
            5,
        ),
        "person-kimi-k3-261111" | "kimi-k3" => ("person-kimi-k3-261111".to_string(), 10001, 5),
        "person-glm-5-3-261111" | "glm-5.3" => ("person-glm-5-3-261111".to_string(), 10001, 5),
        "person-glm-5-3-flash-261111" | "glm-5.3-flash" => {
            ("person-glm-5-3-flash-261111".to_string(), 10001, 5)
        }
        "person-glm-5-4" | "glm-5.4" => ("person-glm-5-4".to_string(), 10001, 5),
        "person-qwen4-max" | "qwen4-max" | "qwen-4-max" => {
            ("person-qwen4-max".to_string(), 10001, 5)
        }
        "person-qwen3-8-max" | "qwen3.8-max" | "qwen-3.8-max" => {
            ("person-qwen3-8-max".to_string(), 10001, 5)
        }
        "person-qwen3-8-flash" | "qwen3.8-flash" | "qwen-3.8-flash" => {
            ("person-qwen3-8-flash".to_string(), 10001, 5)
        }
        "person-mimo-v2-6-pro" | "mimo-v2.6-pro" => ("person-mimo-v2-6-pro".to_string(), 10001, 5),
        "person-mimo-v2-6-flash" | "mimo-v2.6-flash" => {
            ("person-mimo-v2-6-flash".to_string(), 10001, 5)
        }
        _ => (trimmed.to_string(), 10001, 5),
    };
    DoubaoModelSpec {
        key,
        item_id,
        default_level,
        mode_id: "3",
        agent_mode: 1,
        reasoning_effort: None,
    }
}

#[derive(Debug, Clone, Default)]
struct DoubaoSessionState {
    bot_id: String,
    web_id: Option<String>,
    ttwid: Option<String>,
    country: Option<String>,
    ready_at_ms: i64,
    challenge_until_ms: i64,
}

fn session_states() -> &'static Mutex<HashMap<String, DoubaoSessionState>> {
    static STATES: OnceLock<Mutex<HashMap<String, DoubaoSessionState>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cookie_value(cookie_header: &str, name: &str) -> Option<String> {
    cookie_header.split(';').find_map(|part| {
        let (k, v) = part.trim().split_once('=')?;
        if k.trim() == name {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
        None
    })
}

fn build_doubao_url(path: &str, state: &DoubaoSessionState, cookie_header: &str) -> String {
    let mut pairs: Vec<(&str, String)> = vec![
        ("aid", "497858".into()),
        ("real_aid", "497858".into()),
        ("device_platform", "web".into()),
        ("doubao_device_platform", "web".into()),
        ("version_code", "20800".into()),
        ("language", "zh".into()),
        ("samantha_web", "1".into()),
        ("use-olympus-account", "1".into()),
        ("pkg_type", "release_version".into()),
        ("web_platform", "browser".into()),
    ];
    if let Some(wid) = state.web_id.as_deref().filter(|s| !s.is_empty()) {
        pairs.push(("web_id", wid.to_string()));
        pairs.push(("device_id", wid.to_string()));
        pairs.push(("tea_uuid", wid.to_string()));
    }
    if let Some(fp) = cookie_value(cookie_header, "s_v_web_id") {
        pairs.push(("fp", fp));
    }
    if let Some(ttwid) = state
        .ttwid
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| cookie_value(cookie_header, "ttwid"))
    {
        pairs.push(("ttwid", ttwid));
    }
    if let Some(country) = state.country.as_deref().filter(|s| !s.is_empty()) {
        pairs.push(("region", country.to_string()));
        pairs.push(("sys_region", country.to_string()));
    }
    let parsed = reqwest::Url::parse_with_params(&format!("{DOUBAO_BASE}{path}"), pairs)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("{DOUBAO_BASE}{path}"));
    parsed
}

pub(crate) fn forget_account(account_id: &str) {
    if let Ok(mut map) = session_states().lock() {
        map.remove(account_id);
    }
    if let Ok(mut map) = account_sems().lock() {
        map.remove(account_id);
    }
}

fn note_challenge(account_id: &str) {
    let until = Utc::now().timestamp_millis() + CHALLENGE_COOLDOWN_MS;
    let mut map = session_states()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let entry = map.entry(account_id.to_string()).or_default();
    entry.challenge_until_ms = entry.challenge_until_ms.max(until);
}

fn challenge_remaining_ms(account_id: &str) -> i64 {
    let now = Utc::now().timestamp_millis();
    let map = session_states()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    map.get(account_id)
        .map(|s| (s.challenge_until_ms - now).max(0))
        .unwrap_or(0)
}

async fn ensure_session_state(
    client: &reqwest::Client,
    account_id: &str,
    cookie_header: &str,
) -> DoubaoSessionState {
    let now = Utc::now().timestamp_millis();
    {
        let map = session_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = map.get(account_id) {
            if !existing.bot_id.is_empty() && now - existing.ready_at_ms < LAUNCH_TTL_MS {
                return existing.clone();
            }
        }
    }

    // 会话启动失败不应当让整次对话失败：缓存里的旧 state 依旧可以发 chat，
    // 最坏情况是上游回 401/风控，那才是真正需要暴露给用户的错误。
    let cached = {
        let map = session_states()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        map.get(account_id).cloned()
    };
    let base_state = cached.clone().unwrap_or_else(|| DoubaoSessionState {
        bot_id: FALLBACK_BOT_ID.to_string(),
        ..Default::default()
    });
    let url = build_doubao_url("/alice/user/launch", &base_state, cookie_header);
    let resp = match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Agw-Js-Conv", "str")
            .header("Origin", DOUBAO_BASE)
            .header("Referer", format!("{DOUBAO_BASE}/chat/"))
            .header("User-Agent", DOUBAO_USER_AGENT)
            .header("Cookie", cookie_header)
            .json(&json!({}))
            .send(),
    )
    .await
    {
        Ok(Ok(resp)) => resp,
        _ => return base_state,
    };

    let status = resp.status().as_u16();
    let text = match tokio::time::timeout(
        std::time::Duration::from_secs(20),
        read_bounded_response_text(resp, "Doubao Work"),
    )
    .await
    {
        Ok(Ok(t)) => t,
        // 会话启动是「增强」而非「必须」：超时或读失败都退回缓存 state
        _ => return base_state,
    };
    let mut state = base_state;
    if (200..300).contains(&status) {
        if let Ok(v) = serde_json::from_str::<Value>(&text) {
            if let Some(data) = v.get("data") {
                if let Some(bot) = data.get("assistant_bot_id").and_then(|x| {
                    x.as_str()
                        .map(ToOwned::to_owned)
                        .or_else(|| x.as_u64().map(|n| n.to_string()))
                }) {
                    if bot.chars().all(|c| c.is_ascii_digit()) && !bot.is_empty() {
                        state.bot_id = bot;
                    }
                }
                let wid = data
                    .pointer("/config/web_id")
                    .or_else(|| data.get("web_id"))
                    .and_then(|x| {
                        x.as_str()
                            .map(ToOwned::to_owned)
                            .or_else(|| x.as_u64().map(|n| n.to_string()))
                    });
                if let Some(w) = wid.filter(|s| !s.is_empty()) {
                    state.web_id = Some(w);
                }
                if let Some(ttwid) = data
                    .pointer("/config/ttwid")
                    .or_else(|| data.get("ttwid"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    state.ttwid = Some(ttwid.to_string());
                }
                if let Some(country) = data
                    .get("country")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    state.country = Some(country.to_string());
                }
            }
        }
        state.ready_at_ms = now;
    }

    let mut map = session_states()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(prev) = map.get(account_id) {
        state.challenge_until_ms = prev.challenge_until_ms;
    }
    map.insert(account_id.to_string(), state.clone());
    state
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect()
    }
}

/// **单轮**纯文本对话（只有一条用户消息、没有可调用的工具）直发用户原文。
///
/// 旧实现连「你好」这种一句话也套上「你在一次 API 调用中扮演 assistant…」的包装词和
/// 一段 JSON，用户能在客户端里看到这段自述（真机反馈：「为什么发的每条都自己写了一段
/// 提示词」），而且越像注入式代理流量，越容易撞上上游的内容审核。
///
/// Agent 客户端（Claude Code / Codex）的首轮请求几乎总带一段 system 提示词且不起用工具，
/// 所以「无 tools + 单条用户消息」都直发；system 作为前置说明与用户正文以空行分隔拼接，
/// 而不是整段 JSON——这是最常触发「发个你好也被拦」的形态，必须覆盖。
///
/// 多轮、工具、图片仍走原有 JSON 包装路径：历史角色与工具调用语义靠它承载，
/// 格式改动没有真机验证前不扩散。
fn single_turn_plain_prompt(ir_req: &IrRequest) -> Option<String> {
    if !ir_req.tools.is_empty() && !crate::gateway::ir::tool_calls_disabled(&ir_req.tool_choice) {
        return None;
    }
    let [msg] = ir_req.messages.as_slice() else {
        return None;
    };
    if !matches!(msg.role, IrRole::User) {
        return None;
    }
    let mut text = String::new();
    for part in &msg.parts {
        match part {
            IrPart::Text(s) => text.push_str(s),
            // 图片与思考过程本来就不进 prompt（包装路径同理），保持一致
            IrPart::Thinking { .. } | IrPart::Image { .. } => {}
            // 出现工具调用/工具结果就不是纯对话，交给包装路径处理
            IrPart::ToolCall { .. } | IrPart::ToolResult { .. } => return None,
        }
    }
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    // 不带工具时 system 只是一段指令说明，前置成一个小节即可；保留原包装路径里的
    // 「不要复述指令」语义，避免模型把 system 当作用户问题回答一遍。
    let mut prompt = String::new();
    if let Some(sys) = ir_req
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        prompt.push_str(sys);
        prompt.push_str("\n\n");
    }
    prompt.push_str(text);
    if let Some(max_tokens) = ir_req.max_tokens {
        prompt.push_str(
            &include_str!("prompts/max_tokens_suffix.txt")
                .replace("{max_tokens}", &max_tokens.to_string()),
        );
    }
    if prompt.len() > MAX_PROMPT_BYTES {
        return None;
    }
    Some(prompt)
}

pub(crate) fn build_doubao_prompt(ir_req: &IrRequest) -> String {
    if let Some(plain) = single_turn_plain_prompt(ir_req) {
        return plain;
    }
    let mut preamble = String::from(include_str!("prompts/system_prompt.txt"));
    let tools_enabled =
        !ir_req.tools.is_empty() && !crate::gateway::ir::tool_calls_disabled(&ir_req.tool_choice);
    if tools_enabled {
        preamble.push_str(TOOL_INSTRUCTION);
        preamble.push('\n');
    }
    if let Some(max_tokens) = ir_req.max_tokens {
        preamble.push_str(
            &include_str!("prompts/max_tokens_suffix_preamble.txt")
                .replace("{max_tokens}", &max_tokens.to_string()),
        );
    }

    let mut instructions: Vec<Value> = Vec::new();
    if let Some(sys) = ir_req
        .system_prompt
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        instructions.push(json!({ "role": "system", "content": sys }));
    }

    let mut conversation: Vec<Value> = Vec::new();
    for msg in &ir_req.messages {
        let mut text = String::new();
        let mut calls: Vec<Value> = Vec::new();
        let mut tool_results: Vec<(String, String)> = Vec::new();
        for part in &msg.parts {
            match part {
                IrPart::Text(s) => text.push_str(s),
                IrPart::Thinking { .. } | IrPart::Image { .. } => {}
                IrPart::ToolCall {
                    id,
                    name,
                    args_json,
                } => {
                    calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args_json,
                        }
                    }));
                }
                IrPart::ToolResult {
                    call_id, content, ..
                } => {
                    tool_results.push((call_id.clone(), content.clone()));
                }
            }
        }
        if matches!(msg.role, IrRole::System) {
            if !text.trim().is_empty() {
                instructions.push(json!({ "role": "system", "content": text }));
            }
            continue;
        }
        if !tool_results.is_empty() {
            for (call_id, content) in tool_results {
                conversation.push(json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": content,
                }));
            }
            if text.trim().is_empty() && calls.is_empty() {
                continue;
            }
        }
        let role = match msg.role {
            IrRole::User => "user",
            IrRole::Assistant => "assistant",
            IrRole::Tool => "tool",
            IrRole::System => "system",
        };
        let mut obj = serde_json::Map::new();
        obj.insert("role".into(), json!(role));
        obj.insert("content".into(), json!(text));
        if !calls.is_empty() {
            obj.insert("tool_calls".into(), Value::Array(calls));
        }
        conversation.push(Value::Object(obj));
    }

    let tools_json: Vec<Value> = ir_req.tools.clone();

    let suffix = if tools_enabled {
        let choice_str = ir_req
            .tool_choice
            .as_ref()
            .map(Value::to_string)
            .unwrap_or_else(|| "\"auto\"".to_string());
        include_str!("prompts/tool_choice_suffix.txt").replace("{choice_str}", &choice_str)
    } else {
        String::new()
    };

    let render_payload = |conv: &[Value], inst: &[Value], tools: &[Value]| -> String {
        let mut root = serde_json::Map::new();
        root.insert("messages".into(), Value::Array(conv.to_vec()));
        if !inst.is_empty() {
            root.insert("instructions".into(), Value::Array(inst.to_vec()));
        }
        if !tools.is_empty() {
            root.insert("tools".into(), Value::Array(tools.to_vec()));
            root.insert(
                "tool_choice".into(),
                ir_req.tool_choice.clone().unwrap_or_else(|| json!("auto")),
            );
            root.insert("parallel_tool_calls".into(), json!(true));
        }
        format!("{preamble}{}{suffix}", Value::Object(root))
    };

    let prompt = render_payload(&conversation, &instructions, &tools_json);
    if prompt.len() <= MAX_PROMPT_BYTES {
        return prompt;
    }

    let compact = |hist_lim: usize, msg_lim: usize, inst_lim: usize, tool_lim: usize| -> String {
        let start = conversation.len().saturating_sub(hist_lim);
        let conv_c: Vec<Value> = conversation[start..]
            .iter()
            .map(|m| {
                let mut o = m.as_object().cloned().unwrap_or_default();
                if let Some(c) = o
                    .get("content")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                {
                    o.insert("content".into(), json!(truncate_chars(&c, msg_lim)));
                }
                Value::Object(o)
            })
            .collect();
        let inst_c: Vec<Value> = instructions
            .iter()
            .map(|i| {
                let role = i.get("role").and_then(Value::as_str).unwrap_or("system");
                let content = i.get("content").and_then(Value::as_str).unwrap_or("");
                json!({ "role": role, "content": truncate_chars(content, inst_lim) })
            })
            .collect();
        let tools_c: Vec<Value> = tools_json
            .iter()
            .take(tool_lim)
            .map(|t| {
                let f = t.get("function").unwrap_or(t);
                let name = f.get("name").and_then(Value::as_str).unwrap_or("");
                let desc = f.get("description").and_then(Value::as_str).unwrap_or("");
                // parameters 必须保留：旧实现在压缩时只留 name + description，
                // 模型拿不到参数 Schema 就只能瞎编，工具调用随即失败——这是
                // 「长上下文 + 工具」场景下报错最直接的来源。
                let params = f
                    .get("parameters")
                    .or_else(|| f.get("input_schema"))
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                json!({
                    "type": "function",
                    "function": {
                        "name": name,
                        "description": truncate_chars(desc, 120),
                        "parameters": params,
                    },
                })
            })
            .collect();
        render_payload(&conv_c, &inst_c, &tools_c)
    };

    let p1 = compact(12, 4000, 4000, 40);
    if p1.len() <= MAX_PROMPT_BYTES {
        return p1;
    }
    let p2 = compact(6, 2000, 2000, 20);
    if p2.len() <= MAX_PROMPT_BYTES {
        return p2;
    }

    let last_user = conversation
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .or_else(|| conversation.last())
        .cloned()
        .unwrap_or_else(|| json!({ "role": "user", "content": "" }));
    let last_content = last_user
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("");
    let minimal_tools: Vec<Value> = tools_json
        .iter()
        .take(10)
        .map(|t| {
            let f = t.get("function").unwrap_or(t);
            let name = f.get("name").and_then(Value::as_str).unwrap_or("");
            // 兜底路径也不能丢 parameters：没有 Schema 的工具对模型等同于
            // 「只能瞎猜参数」，调用必然失败。
            let params = f
                .get("parameters")
                .or_else(|| f.get("input_schema"))
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            json!({
                "type": "function",
                "function": { "name": name, "parameters": params },
            })
        })
        .collect();
    render_payload(
        &[json!({ "role": "user", "content": truncate_chars(last_content, 2000) })],
        &[],
        &minimal_tools,
    )
}

fn build_doubao_chat_body(
    bot_id: &str,
    local_conv_id: &str,
    prompt: &str,
    spec: &DoubaoModelSpec,
) -> Value {
    let now_ms = Utc::now().timestamp_millis();
    let now_sec = Utc::now().timestamp();
    // 客户端未指定思考强度时沿用旧的默认 level，保证请求体逐字节不变。
    let level = spec
        .reasoning_effort
        .clone()
        .unwrap_or_else(|| json!(spec.default_level));
    let level_text = match &level {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    json!({
        "client_meta": {
            "bot_id": bot_id,
            "conversation_id": "",
            "local_conversation_id": local_conv_id,
            "last_section_id": "",
            "last_message_index": 0,
            "local_permissions": []
        },
        "messages": [{
            "local_message_id": Uuid::new_v4().to_string(),
            "message_status": 0,
            "content_block": [{
                "block_type": 10000,
                "block_id": Uuid::new_v4().to_string(),
                "parent_id": "",
                "content": {
                    "text_block": {
                        "text": prompt,
                        "icon_url": "",
                        "icon_url_dark": "",
                        "summary": ""
                    },
                    "pc_event_block": ""
                },
                "meta_info": [],
                "extra_info": {},
                "append_fields": []
            }]
        }],
        "option": {
            "need_create_conversation": true,
            "send_message_scene": "",
            "create_time_ms": now_ms,
            "unique_key": Uuid::new_v4().to_string(),
            "agent_mode": spec.agent_mode,
            "need_deep_think": spec.item_id,
            "conversation_mode": 2,
            "conversation_init_option": { "need_ack_conversation": true },
            "conversation_init_ext": {
                "model_item_key": spec.key,
                "mode_id": spec.mode_id,
                "reasoning_effort": level_text.clone(),
            },
            "model_config": {
                "model_item_key": spec.key,
                "model_extra_params": {},
                "reasoning_effort": level.clone(),
            },
            "aggregate_params": {
                "conversation_mode": "2",
                "mode_id": spec.mode_id,
                "model_item_key": spec.key,
                "agent_mode": spec.agent_mode.to_string(),
                "reasoning_effort": level_text,
                "provider_id": ""
            },
            "sse_recv_event_options": { "support_chunk_delta": true },
            "support_lazy_fetch_stream": false,
            "recovery_option": {
                "is_recovery": false,
                "req_create_time_sec": now_sec,
                "append_sse_event_scene": 0
            },
            "message_from": 0,
            "scene_type": 0,
            "collect_id": "",
            "is_audio": false,
            "answer_with_suggest": false,
            "tts_switch": false,
            "click_clear_context": false,
            "from_suggest": false,
            "is_regen": false,
            "is_replace": false,
            "disable_sse_cache": false,
            "select_text_action": "",
            "start_seq": 0,
            "regen_query_id": [],
            "edit_query_id": [],
            "regen_instruction": "",
            "is_ai_playground": false,
            "is_old_user": false,
            "message_storage_type": 0,
            "related_deleted_message_ids": {},
            "connector_info_list": []
        },
        "chat_ability": {},
        "user_context": [],
        "ext": {
            "is_finish": "1",
            "agent_mode": spec.agent_mode.to_string(),
            "use_deep_think": spec.item_id.to_string()
        }
    })
}

#[derive(Debug, Clone)]
struct BlockState {
    block_type: u64,
    parent_id: String,
    text: String,
}

#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct DoubaoParsedStream {
    pub content: String,
    pub reasoning: String,
    pub conversation_id: Option<String>,
    pub error: Option<(u16, String)>,
}

/// 单个事件产生的增量：正文或思考过程。
#[derive(Debug, PartialEq, Eq)]
enum DoubaoDelta {
    Text(String),
    Reasoning(String),
}

/// 豆包事件流的增量解析状态机。
///
/// 同一份状态既服务「整段解析」（单元测试与回退路径），也服务「边收边转」的
/// 流式转发——后者把首字节从「整段生成结束」提前到「首个 token 到达」。
/// 实测同一账号同一模型的 TTFB 跨度是 3.5s ~ 398s，全缓冲期间客户端完全静默，
/// 这是「接入不流畅」最直观的来源。
#[derive(Debug, Default)]
struct DoubaoStreamState {
    blocks: HashMap<String, BlockState>,
    last_chunk: Option<(String, Value)>,
    conversation_id: Option<String>,
    error: Option<(u16, String)>,
    finished: bool,
    seen_events: Vec<String>,
}

impl DoubaoStreamState {
    fn apply_updates(
        &mut self,
        msg_id: &str,
        updates: &[Value],
        default_op: u64,
        out: &mut Vec<DoubaoDelta>,
    ) {
        for block in updates {
            let Some(block_id) = block.get("block_id").and_then(Value::as_str) else {
                continue;
            };
            let key = format!("{msg_id}:{block_id}");
            let op = block
                .get("patch_type")
                .and_then(Value::as_u64)
                .unwrap_or(default_op);
            if op == 3 || block.get("is_deleted").and_then(Value::as_bool) == Some(true) {
                self.blocks.remove(&key);
                continue;
            }
            if op != 1 && op != 2 {
                continue;
            }

            let block_type = block
                .get("block_type")
                .and_then(Value::as_u64)
                .or_else(|| self.blocks.get(&key).map(|p| p.block_type))
                .unwrap_or(10000);
            let parent_id = block
                .get("parent_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| self.blocks.get(&key).map(|p| p.parent_id.clone()))
                .unwrap_or_default();

            let mut delta_to_emit: Option<String> = None;
            let mut replace_full_text: Option<String> = None;
            if let Some(t) = block
                .pointer("/content/text_block/text")
                .and_then(Value::as_str)
            {
                if op == 1 {
                    if !t.is_empty() {
                        delta_to_emit = Some(t.to_string());
                    }
                } else {
                    // patch_type=2 = 上游给这一块的**全量文本**。
                    //
                    // 正常形态是「已下发文本的延长」（`t` 以 `cur_text` 开头）→ 只下发增量。
                    // 旧实现只认这一种形态：一旦 `t` 不是延长（上游改写或重置了这段文本），
                    // 就把整段**丢弃** → 客户端永远拿不到新文本，正文直接丢失。
                    // 这里补齐另外两种形态：
                    // - 上游截断（`cur_text` 以 `t` 开头）：不下发（追加协议没法撤回旧文本），
                    //   已下发的文本保持不变；
                    // - 上游改写（两者互不为前缀）：把新文本完整下发。客户端会看到
                    //   「旧文本 + 新文本」——协议只支持追加，撤回不了，但至少不丢内容。
                    let cur_text = self
                        .blocks
                        .get(&key)
                        .map(|p| p.text.clone())
                        .unwrap_or_default();
                    if let Some(d) = t.strip_prefix(cur_text.as_str()) {
                        if !d.is_empty() {
                            delta_to_emit = Some(d.to_string());
                        }
                        replace_full_text = Some(t.to_string());
                    } else if cur_text.starts_with(t) {
                        // 上游截断：不下发，也不缩短已下发文本
                        replace_full_text = Some(cur_text);
                    } else {
                        delta_to_emit = Some(t.to_string());
                        replace_full_text = Some(format!("{cur_text}{t}"));
                    }
                }
            }

            if let Some(delta) = delta_to_emit {
                let mut is_reasoning = block_type == 10040;
                let mut pid = parent_id.clone();
                let mut seen = HashSet::new();
                while !pid.is_empty() && seen.insert(pid.clone()) {
                    let pkey = format!("{msg_id}:{pid}");
                    let Some(parent) = self.blocks.get(&pkey) else {
                        break;
                    };
                    if parent.block_type == 10040 {
                        is_reasoning = true;
                        break;
                    }
                    pid = parent.parent_id.clone();
                }
                out.push(if is_reasoning {
                    DoubaoDelta::Reasoning(delta.clone())
                } else {
                    DoubaoDelta::Text(delta.clone())
                });
                let entry = self.blocks.entry(key).or_insert_with(|| BlockState {
                    block_type,
                    parent_id: parent_id.clone(),
                    text: String::new(),
                });
                entry.block_type = block_type;
                entry.parent_id = parent_id;
                if let Some(full) = replace_full_text {
                    entry.text = full;
                } else if op == 1 {
                    entry.text.push_str(&delta);
                }
            } else {
                let entry = self.blocks.entry(key).or_insert_with(|| BlockState {
                    block_type,
                    parent_id: parent_id.clone(),
                    text: String::new(),
                });
                entry.block_type = block_type;
                entry.parent_id = parent_id;
                if let Some(full) = replace_full_text {
                    entry.text = full;
                }
            }
        }
    }

    fn record_event(&mut self, event_name: &str) {
        if self.seen_events.len() < 12 && !self.seen_events.iter().any(|e| e == event_name) {
            self.seen_events.push(event_name.to_string());
        }
    }

    fn events_summary(&self) -> String {
        if self.seen_events.is_empty() {
            "ERR_DOUBAOWORK_NO_EVENTS".to_string()
        } else {
            self.seen_events.join(",")
        }
    }

    fn on_event(&mut self, event_name: &str, data: &Value, out: &mut Vec<DoubaoDelta>) {
        self.record_event(event_name);
        if event_name == "gateway-error" || event_name == "STREAM_ERROR" {
            let code = data
                .get("error_code")
                .or_else(|| data.get("code"))
                .map(|v| v.to_string().trim_matches('"').to_string())
                .unwrap_or_default();
            let msg = data
                .get("error_msg")
                .or_else(|| data.pointer("/error_details/error_message"))
                .or_else(|| data.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("ERR_DOUBAOWORK_STREAM_ERROR")
                .to_string();
            self.error = Some((classify_doubao_error_status(&code, &msg), msg));
            return;
        }

        if let Some(err_code) = data
            .get("error_code")
            .filter(|v| !v.is_null() && v.as_i64() != Some(0))
        {
            let code_s = err_code.to_string().trim_matches('"').to_string();
            let msg = data
                .get("error_msg")
                .or_else(|| data.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("ERR_DOUBAOWORK_UPSTREAM_ERROR")
                .to_string();
            self.error = Some((classify_doubao_error_status(&code_s, &msg), msg));
            return;
        }

        match event_name {
            "SSE_ACK" => {
                if let Some(cid) = data
                    .pointer("/ack_client_meta/conversation_id")
                    .and_then(|v| {
                        v.as_str()
                            .map(ToOwned::to_owned)
                            .or_else(|| v.as_u64().map(|n| n.to_string()))
                    })
                    .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
                {
                    self.conversation_id = Some(cid);
                }
            }
            "SSE_REPLY_END" => {
                if matches!(
                    data.get("end_type").and_then(Value::as_u64),
                    None | Some(1..=4)
                ) {
                    self.finished = true;
                }
            }
            "FULL_MSG_NOTIFY" => {
                if data.pointer("/message/user_type").and_then(Value::as_u64) == Some(2) {
                    if let Some(msg) = data.get("message") {
                        let mid = msg
                            .get("message_id")
                            .and_then(Value::as_str)
                            .unwrap_or("full")
                            .to_string();
                        let updates = blocks_from_holder(msg);
                        self.apply_updates(&mid, &updates, 2, out);
                    }
                }
            }
            "STREAM_MSG_NOTIFY" => {
                let mid = data
                    .pointer("/meta/message_id")
                    .and_then(Value::as_str)
                    .unwrap_or("stream")
                    .to_string();
                if let Some(content) = data.get("content") {
                    let updates = blocks_from_holder(content);
                    self.apply_updates(&mid, &updates, 2, out);
                }
            }
            "STREAM_CHUNK" => {
                let mid = data
                    .get("message_id")
                    .and_then(Value::as_str)
                    .unwrap_or("chunk")
                    .to_string();
                if let Some(patches) = data.get("patch_op").and_then(Value::as_array) {
                    for patch in patches {
                        if patch.get("patch_object").and_then(Value::as_u64) != Some(1) {
                            continue;
                        }
                        let op = patch.get("patch_type").and_then(Value::as_u64).unwrap_or(2);
                        if let Some(cbs) = patch
                            .pointer("/patch_value/content_block")
                            .and_then(Value::as_array)
                        {
                            self.apply_updates(&mid, cbs, op, out);
                            if let Some(chosen) = cbs
                                .iter()
                                .rev()
                                .find(|b| b.pointer("/content/text_block").is_some())
                                .or_else(|| cbs.last())
                            {
                                self.last_chunk = Some((mid.clone(), chosen.clone()));
                            }
                        }
                    }
                }
            }
            "CHUNK_DELTA" => {
                if let Some((mid, mut block)) = self.last_chunk.clone() {
                    if let Some(obj) = block.as_object_mut() {
                        obj.insert("patch_type".into(), json!(1));
                        obj.insert("content".into(), json!({ "text_block": data }));
                        self.apply_updates(&mid, &[Value::Object(obj.clone())], 1, out);
                    }
                }
            }
            _ => {}
        }
    }
}

fn blocks_from_holder(holder: &Value) -> Vec<Value> {
    if let Some(arr) = holder.get("content_block").and_then(Value::as_array) {
        return arr.clone();
    }
    if let Some(arr) = holder.get("content").and_then(Value::as_array) {
        return arr.clone();
    }
    if let Some(arr) = holder
        .pointer("/content/content_block")
        .and_then(Value::as_array)
    {
        return arr.clone();
    }
    if let Some(s) = holder.get("content").and_then(Value::as_str) {
        let t = s.trim();
        if t.starts_with('[') {
            if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(t) {
                return arr;
            }
        }
        if !t.is_empty() {
            return vec![json!({
                "block_id": "text-0",
                "block_type": 10000,
                "content": { "text_block": { "text": s } }
            })];
        }
    }
    Vec::new()
}

const MAX_DOUBAO_STREAM_BUFFER_BYTES: usize = 8 * 1024 * 1024;

/// 以空行切分 SSE 事件块，支持 CRLF，并容忍跨 chunk 的半截事件与跨 chunk 的
/// 多字节字符（按字节切分，只在事件块完整时才解码成字符串）。
#[derive(Debug, Default)]
struct SseEventBuffer {
    buf: Vec<u8>,
}

impl SseEventBuffer {
    fn push_bytes(&mut self, chunk: &[u8]) -> Vec<(String, String)> {
        // CR 不会出现在 UTF-8 多字节序列里，逐字节丢弃是安全的；
        // 统一之后只需要找 "\n\n" 一种分帧符。
        self.buf
            .extend(chunk.iter().copied().filter(|b| *b != b'\r'));
        // 一次遍历切出所有完整事件块，最后只 drain 一次：逐块 drain + 每次从头重扫
        // 在单个大 chunk 里会退化成 O(n²)（每个事件都要 memmove 整份剩余缓冲）。
        let mut out = Vec::new();
        let mut cursor = 0usize;
        while let Some(rel) = find_subslice(&self.buf[cursor..], b"\n\n") {
            let end = cursor + rel + 2;
            let text = String::from_utf8_lossy(&self.buf[cursor..end]).to_string();
            if let Some(ev) = parse_event_block(&text) {
                out.push(ev);
            }
            cursor = end;
        }
        if cursor > 0 {
            self.buf.drain(..cursor);
        }
        if self.buf.len() > MAX_DOUBAO_STREAM_BUFFER_BYTES {
            // 防止缺少 `\n\n` 分隔符的畸形流无限撑爆内存。
            // 保留点必须对齐到行首：否则会从 UTF-8 多字节字符中间切开，残留半个事件
            // 被 lossy 解码成一串 U+FFFD，还会污染紧随其后的正常事件。
            let keep_from = self.buf.len() - MAX_DOUBAO_STREAM_BUFFER_BYTES / 2;
            let aligned = self.buf[keep_from..]
                .iter()
                .position(|b| *b == b'\n')
                .map(|p| keep_from + p + 1)
                .unwrap_or(self.buf.len());
            self.buf.drain(..aligned);
        }
        out
    }

    #[cfg(test)]
    fn push(&mut self, chunk: &str) -> Vec<(String, String)> {
        self.push_bytes(chunk.as_bytes())
    }

    /// 流结束时冲刷尾部（可能没有空行结尾）的事件。
    fn flush(&mut self) -> Vec<(String, String)> {
        let rest = std::mem::take(&mut self.buf);
        let text = String::from_utf8_lossy(&rest).to_string();
        parse_event_block(&text).into_iter().collect()
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn parse_event_block(block: &str) -> Option<(String, String)> {
    let trimmed = block.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut event_name = "message".to_string();
    let mut data_lines: Vec<&str> = Vec::new();
    for line in trimmed.lines() {
        if let Some(rest) = line.strip_prefix("event:") {
            event_name = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.trim());
        }
    }
    if data_lines.is_empty() {
        return None;
    }
    Some((event_name, data_lines.join("\n")))
}

#[cfg(test)]
pub(crate) fn parse_doubao_sse(raw: &str) -> DoubaoParsedStream {
    let mut buffer = SseEventBuffer::default();
    let mut state = DoubaoStreamState::default();
    let mut deltas: Vec<DoubaoDelta> = Vec::new();
    let mut events = buffer.push(raw);
    events.extend(buffer.flush());
    for (name, data_str) in events {
        let Ok(data) = serde_json::from_str::<Value>(&data_str) else {
            continue;
        };
        state.on_event(&name, &data, &mut deltas);
        if state.error.is_some() || state.finished {
            break;
        }
    }
    let mut parsed = DoubaoParsedStream {
        conversation_id: state.conversation_id,
        error: state.error,
        ..Default::default()
    };
    for delta in deltas {
        match delta {
            DoubaoDelta::Text(t) => parsed.content.push_str(&t),
            DoubaoDelta::Reasoning(t) => parsed.reasoning.push_str(&t),
        }
    }
    parsed
}

fn classify_doubao_error_status(code_str: &str, msg: &str) -> u16 {
    let lower = msg.to_ascii_lowercase();
    let code_lower = code_str.to_ascii_lowercase();
    if code_str == "10006"
        || code_str == "10008"
        || code_str == "401"
        || lower.contains("login invalid")
        || lower.contains("not login")
        || lower.contains("unauthenticated")
    {
        return 401;
    }
    // 仅把明确的风控/人机挑战信号判为 403（会触发 5 分钟账号冷却）。
    // 旧的裸 "verify"/"验证" 子串匹配会把「参数验证失败」「签名验证错误」这类
    // 普通校验错误也当成风控，导致账号被误锁 5 分钟、请求被冷却拒绝。
    if lower.contains("captcha")
        || lower.contains("人机验证")
        || lower.contains("安全验证")
        || lower.contains("验证码")
        || lower.contains("滑块")
        || lower.contains("请完成验证")
        || lower.contains("风控")
        || lower.contains("human verification")
        || lower.contains("security check")
        || lower.contains("please verify")
        || lower.contains("challenge")
        || code_lower.contains("captcha")
        || code_str == "403"
    {
        return 403;
    }
    if code_str == "429" || lower.contains("rate limit") || lower.contains("too many") {
        return 429;
    }
    502
}

/// 首字预读失败：状态码、可直接展示的文案，以及本轮已在上游创建、需要清理的会话 id。
///
/// 会话 id 必须带出来：正常路径会在收尾时删掉临时会话，失败路径同样要删，
/// 否则每次被拦 / 超时都会在用户的豆包网页历史里留下一条垃圾会话。
type PeekError = (u16, String, Option<String>);

fn moderation_error(conversation_id: Option<String>) -> PeekError {
    (502, DOUBAO_MODERATION_ERROR.to_string(), conversation_id)
}

/// 整段正文是否就是豆包的内容审核话术（缓冲路径用：整段正文已拿到）。
///
/// 两级判据：
/// - 硬匹配：与已知话术措辞一致（前缀匹配到「点击」，见 [`MODERATION_NOTICE_HEAD`]）；
/// - 软匹配：措辞漂移的兜底（「该内容/该消息」开头 + 违规判定词 + 举报/反馈词 + 很短）。
///
/// 两种情况都要求整段不超过 [`MODERATION_NOTICE_MAX_CHARS`]，
/// 长回答即使是同题讨论也不会被当成被拦。
pub(crate) fn is_doubao_moderation_notice(text: &str) -> bool {
    let t = text.trim();
    if t.chars().count() > MODERATION_NOTICE_MAX_CHARS {
        return false;
    }
    if is_moderation_notice_head(t) {
        return true;
    }
    if looks_like_moderation_notice(t) {
        // 软匹配命中而硬匹配未命中＝上游换了措辞：留一条日志，别让识别静默退化。
        eprintln!(
            "[doubaowork] 审核话术疑似措辞漂移（硬匹配未命中，软匹配已拦截）：{}",
            t.chars().take(40).collect::<String>()
        );
        return true;
    }
    false
}

/// 正文是否仍严格走在**已知话术**上：必须以完整话术前缀开头，且尚未偏离话术长前缀。
///
/// 注意顺序：先要求「已说完 14 字前缀」，再要求「仍是长前缀的前缀 / 已包含长前缀」。
/// 只要求「是长前缀的前缀」会把只有一个「该」字的正常回复也当成话术。
fn is_moderation_notice_head(text: &str) -> bool {
    let t = text.trim_start();
    if !t.starts_with(DOUBAO_MODERATION_MARKER) {
        return false;
    }
    MODERATION_NOTICE_HEAD.starts_with(t) || t.starts_with(MODERATION_NOTICE_HEAD)
}

/// 措辞漂移的兜底判据。
///
/// 必须同时满足：短（整段 ≤ [`MODERATION_NOTICE_MAX_CHARS`]）、以「该内容/该消息」开头、
/// 含违规判定词，**并且**含审核话术的独有强特征——「长按」或「本条消息」。
///
/// 只有「违规词 + 反馈/举报词」是不够的：用户问「豆包为什么拦截」时，模型完全可能正常
/// 回答「该消息不符合豆包社区规范时，会提示你点击反馈按钮举报。」——四要素全中，
/// 却是正文。审核话术里一定出现的「长按本条消息」这类指代性短语，正常讨论几乎不会原样出现。
fn looks_like_moderation_notice(text: &str) -> bool {
    let t = text.trim();
    if t.chars().count() > MODERATION_NOTICE_MAX_CHARS {
        return false;
    }
    let head_ok = t.starts_with("该内容") || t.starts_with("该消息");
    let violation = t.contains("涉嫌违反") || t.contains("不符合") || t.contains("违反豆包");
    let strong_trait = t.contains("长按") || t.contains("本条消息");
    head_ok && violation && strong_trait
}

/// 首字预读阶段的审核探测结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModerationProbe {
    /// 与审核话术无关，按正常回复放行
    Idle,
    /// 仍可能发展成审核话术，继续观察
    Waiting,
    /// 已确认是审核话术
    Confirmed,
}

/// 根据已收到的正文判断是否命中审核话术。
///
/// `reply_finished` 为真表示上游已收尾：此时「仍走在已知话术上」即为结论，
/// 不必再等尾句；未收尾时只认话术尾句（`反馈` / `举报`）或软匹配，否则继续观察，
/// 避免把「模型正在讨论这句话」误判成被拦截。
fn classify_moderation_probe(text: &str, reply_finished: bool) -> ModerationProbe {
    let t = text.trim_start();
    if t.is_empty() {
        return ModerationProbe::Idle;
    }
    if DOUBAO_MODERATION_MARKER.starts_with(t) {
        // 还只是话术的前缀（「该内容」这种），继续观察；
        // 上游已收尾时：正好说完整个前缀按「截断的话术」处理，只说了一半则放行。
        if !reply_finished {
            return ModerationProbe::Waiting;
        }
        return if t.starts_with(DOUBAO_MODERATION_MARKER) {
            ModerationProbe::Confirmed
        } else {
            ModerationProbe::Idle
        };
    }
    if !t.starts_with(DOUBAO_MODERATION_MARKER) {
        // 已经偏离硬匹配：整段仍像审核话术（措辞漂移）就直接确认并留日志，否则放行
        return if is_doubao_moderation_notice(t) {
            ModerationProbe::Confirmed
        } else {
            ModerationProbe::Idle
        };
    }
    if t.chars().count() > MODERATION_NOTICE_MAX_CHARS {
        return ModerationProbe::Idle;
    }
    if !is_moderation_notice_head(t) {
        // 前缀对上了，但话术正文已经偏离（例如用户在让它复述这句话）→ 正常回答
        return ModerationProbe::Idle;
    }
    if reply_finished
        || t.starts_with(MODERATION_NOTICE_HEAD)
        || t.contains("反馈")
        || t.contains("举报")
    {
        // 已经说完整个长前缀，不必再等尾句（尾句可能还要几百毫秒才到）
        return ModerationProbe::Confirmed;
    }
    ModerationProbe::Waiting
}

/// 把新增的正文增量并入探测缓冲，返回当前结论。
fn refresh_moderation_probe(
    pending: &[DoubaoDelta],
    scanned: &mut usize,
    text: &mut String,
    reply_finished: bool,
) -> ModerationProbe {
    for delta in &pending[*scanned..] {
        if let DoubaoDelta::Text(t) = delta {
            // 超过判定上限的正文只可能是正常回答，不必再往缓冲里堆
            if text.chars().count() <= MODERATION_NOTICE_MAX_CHARS * 5 {
                text.push_str(t);
            }
        }
    }
    *scanned = pending.len();
    classify_moderation_probe(text, reply_finished)
}

/// 从 OpenAI Chat 的 SSE 文本里拼回整段正文（缓冲路径判定审核话术用）。
pub(crate) fn openai_sse_content_text(raw: &str) -> String {
    let mut out = String::new();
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
        if let Some(c) = v
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
        {
            out.push_str(c);
        }
    }
    out
}

fn extract_tool_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if v.get("tool_calls").is_some() {
            return Some(v);
        }
    }
    if let Some(start) = trimmed.find("```") {
        let after = &trimmed[start + 3..];
        let body = after
            .strip_prefix("json")
            .or_else(|| after.strip_prefix("JSON"))
            .unwrap_or(after);
        if let Some(end) = body.find("```") {
            if let Ok(v) = serde_json::from_str::<Value>(body[..end].trim()) {
                if v.get("tool_calls").is_some() {
                    return Some(v);
                }
            }
        }
    }
    if let (Some(l), Some(r)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if r > l {
            if let Ok(v) = serde_json::from_str::<Value>(&trimmed[l..=r]) {
                if v.get("tool_calls").is_some() {
                    return Some(v);
                }
            }
        }
    }
    None
}

#[cfg(test)]
fn build_openai_sse_response(model: &str, parsed: &DoubaoParsedStream, has_tools: bool) -> String {
    let id = format!("chatcmpl-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let created = Utc::now().timestamp();
    let mut sse = format!(
        "data: {}\n\n",
        json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": { "role": "assistant", "content": "" },
                "finish_reason": Value::Null
            }]
        })
    );

    if !parsed.reasoning.is_empty() {
        sse.push_str(&format!(
            "data: {}\n\n",
            json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "choices": [{
                    "index": 0,
                    "delta": { "reasoning_content": parsed.reasoning },
                    "finish_reason": Value::Null
                }]
            })
        ));
    }

    let mut finish_reason = "stop";
    let mut emitted_any_content = false;
    if has_tools {
        if let Some(tool_payload) = extract_tool_json(&parsed.content) {
            let text_content = tool_payload
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if let Some(calls) = tool_payload.get("tool_calls").and_then(Value::as_array) {
                if !calls.is_empty() {
                    let formatted: Vec<Value> = calls
                        .iter()
                        .filter_map(|c| {
                            let name = c.get("name").and_then(Value::as_str)?.trim();
                            if name.is_empty() {
                                return None;
                            }
                            let args = match c.get("arguments") {
                                Some(Value::String(s)) => s.clone(),
                                Some(v) => v.to_string(),
                                None => "{}".to_string(),
                            };
                            Some((name.to_string(), args))
                        })
                        .enumerate()
                        .map(|(idx, (name, args))| {
                            json!({
                                "index": idx,
                                "id": format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]),
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": args,
                                }
                            })
                        })
                        .collect();
                    if !formatted.is_empty() {
                        if !text_content.is_empty() {
                            emitted_any_content = true;
                            sse.push_str(&format!(
                                "data: {}\n\n",
                                json!({
                                    "id": id,
                                    "object": "chat.completion.chunk",
                                    "created": created,
                                    "model": model,
                                    "choices": [{
                                        "index": 0,
                                        "delta": { "content": text_content },
                                        "finish_reason": Value::Null
                                    }]
                                })
                            ));
                        }
                        finish_reason = "tool_calls";
                        sse.push_str(&format!(
                            "data: {}\n\n",
                            json!({
                                "id": id,
                                "object": "chat.completion.chunk",
                                "created": created,
                                "model": model,
                                "choices": [{
                                    "index": 0,
                                    "delta": { "tool_calls": formatted },
                                    "finish_reason": Value::Null
                                }]
                            })
                        ));
                    }
                }
            }
            if finish_reason != "tool_calls" && !text_content.is_empty() {
                emitted_any_content = true;
                sse.push_str(&format!(
                    "data: {}\n\n",
                    json!({
                        "id": id,
                        "object": "chat.completion.chunk",
                        "created": created,
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "delta": { "content": text_content },
                            "finish_reason": Value::Null
                        }]
                    })
                ));
            }
        }
    }

    if finish_reason != "tool_calls" && !emitted_any_content && !parsed.content.is_empty() {
        sse.push_str(&format!(
            "data: {}\n\n",
            json!({
                "id": id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "choices": [{
                    "index": 0,
                    "delta": { "content": parsed.content },
                    "finish_reason": Value::Null
                }]
            })
        ));
    }

    sse.push_str(&format!(
        "data: {}\n\n",
        json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": {},
                "finish_reason": finish_reason
            }]
        })
    ));
    sse.push_str("data: [DONE]\n\n");
    sse
}

fn synthetic_error_response(
    status: reqwest::StatusCode,
    msg: &str,
) -> Result<reqwest::Response, String> {
    let body_bytes = serde_json::to_vec(&json!({
        "error": { "message": msg, "type": "doubaowork_error" }
    }))
    .unwrap_or_default();
    let http_resp = http::Response::builder()
        .status(status)
        .header("content-type", "application/json")
        .body(body_bytes)
        .map_err(|e| format!("ERR_DOUBAOWORK_BUILD_ERROR_RESPONSE|{e}"))?;
    Ok(reqwest::Response::from(http_resp))
}

fn spawn_cleanup_conversation(
    client: reqwest::Client,
    state: DoubaoSessionState,
    cookie_header: String,
    conversation_id: String,
) {
    tokio::spawn(async move {
        let url = build_doubao_url(
            "/im/conversation/batch_del_user_conv",
            &state,
            &cookie_header,
        );
        let body = json!({
            "cmd": 4171,
            "sequence_id": Uuid::new_v4().to_string(),
            "channel": 2,
            "version": "1",
            "uplink_body": {
                "batch_delete_user_conversation_uplink_body": {
                    "conversation_id": [conversation_id],
                    "delete_all": false,
                    "conversation_type": 3
                }
            }
        });
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            client
                .post(&url)
                .header("Content-Type", "application/json; encoding=utf-8")
                .header("Agw-Js-Conv", "str")
                .header("Origin", DOUBAO_BASE)
                .header("Referer", format!("{DOUBAO_BASE}/chat/"))
                .header("User-Agent", DOUBAO_USER_AGENT)
                .header("Cookie", &cookie_header)
                .json(&body)
                .send(),
        )
        .await;
    });
}

/// 每个账号允许的并发上游请求数。
///
/// 旧实现用一把独占锁把同账号请求全部串行，Agent 并行发起子任务/多工具调用时，
/// 第 2 个请求要等第 1 个把整段回答生成完（实测 20s~398s）才轮到，表现为「卡住」。
/// 豆包每次请求都会新建会话，串行并非上游要求，只需要限制并发压力。
const MAX_CONCURRENT_PER_ACCOUNT: usize = 2;

/// 首帧预读超时：在此时间内必须拿到首个有效增量或明确错误，
/// 否则返回 502 让网关触发账号冷却或故障转移，而不是先吐假 200。
///
/// 必须覆盖实测最坏首字延迟：豆包网页出口冷启动/长思考时 TTFB 实测可达 398s，
/// 旧的 45s 会把健康账号的正常慢启动误判成故障（502 → 冷却 → 故障转移）。
const FIRST_EVENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(420);

/// 上游空闲超时：这么久没有任何数据就判定流已死，给客户端一个明确错误，
/// 而不是让它无限等待。
const STREAM_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// 保活注释帧间隔。
const KEEPALIVE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

fn account_sems() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>> {
    static SEMS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Semaphore>>>> = OnceLock::new();
    SEMS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn semaphore_for(account_id: &str) -> Arc<tokio::sync::Semaphore> {
    let mut map = account_sems()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    map.entry(account_id.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PER_ACCOUNT)))
        .clone()
}

#[derive(Debug, Default)]
struct RelayFlags {
    emitted: bool,
}

/// OpenAI Chat 增量帧的下发器。
struct SseEmitter {
    tx: tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
    id: String,
    created: i64,
    model: String,
    /// 下游（网关连接）已经断开：继续读上游没有意义，还会白占账号并发额度。
    closed: std::sync::atomic::AtomicBool,
}

impl SseEmitter {
    fn new(tx: tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>, model: &str) -> Self {
        Self {
            tx,
            id: format!("chatcmpl-{}", &Uuid::new_v4().simple().to_string()[..12]),
            created: Utc::now().timestamp(),
            model: model.to_string(),
            closed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::Relaxed)
    }

    async fn raw(&self, text: &str) {
        if self.is_closed() {
            return;
        }
        if self.tx.send(Ok(text.as_bytes().to_vec())).await.is_err() {
            self.closed
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    async fn chunk(&self, delta: Value, finish: Option<&str>) {
        let frame = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{
                "index": 0,
                "delta": delta,
                "finish_reason": finish,
            }]
        });
        self.raw(&format!("data: {frame}\n\n")).await;
    }

    async fn finish(&self, reason: &str) {
        self.chunk(json!({}), Some(reason)).await;
        self.raw("data: [DONE]\n\n").await;
    }

    async fn fail(&self, msg: &str) {
        self.fail_with_code(msg, None).await;
    }

    async fn fail_with_code(&self, msg: &str, code: Option<&str>) {
        // 中断只发 error，不补 `data: [DONE]`：`[DONE]` 是「本轮正常结束」的信号，
        // 跟在 error 后面会让部分客户端把截断内容当成完整回合落历史。
        // 这是 0.9.14 统一的中断语义（OpenAI Chat 同协议透传已按此实现）。
        let mut error = json!({ "message": msg, "type": "doubaowork_error" });
        if let Some(code) = code {
            error["code"] = json!(code);
        }
        let frame = json!({ "error": error });
        self.raw(&format!("data: {frame}\n\n")).await;
    }

    async fn fail_moderation(&self) {
        self.fail_with_code(DOUBAO_MODERATION_MESSAGE, Some(DOUBAO_MODERATION_ERROR))
            .await;
    }
}

/// 正文闸门：带 tools 时先憋住开头，避免把工具调用 JSON 当正文吐给客户端，
/// 同时保证普通回答的第一个 token 立刻下发。
struct ContentGate {
    hold: bool,
    /// 开头已经确认是 JSON/代码块：后面全部憋住，结尾统一判定工具调用。
    json_head: bool,
    buffered: String,
    /// 已经确认是空白的前缀长度，避免长 JSON 下反复扫描整个缓冲区（平方复杂度）。
    scanned: usize,
}

impl ContentGate {
    fn new(has_tools: bool) -> Self {
        Self {
            hold: has_tools,
            json_head: false,
            buffered: String::new(),
            scanned: 0,
        }
    }

    /// 返回本次可以立刻下发的正文（可能为空）。
    fn on_text(&mut self, delta: &str) -> Option<String> {
        if !self.hold {
            return Some(delta.to_string());
        }
        self.buffered.push_str(delta);
        if self.buffered.len() > MAX_DOUBAO_STREAM_BUFFER_BYTES {
            // 缓冲区超过 8 MiB 上限时降级为直接透传，避免恶意或超长响应 OOM
            self.hold = false;
            self.json_head = false;
            return Some(std::mem::take(&mut self.buffered));
        }
        if self.json_head {
            return None;
        }
        let tail = &self.buffered[self.scanned..];
        let Some((offset, ch)) = tail.char_indices().find(|(_, c)| !c.is_whitespace()) else {
            self.scanned = self.buffered.len();
            return None;
        };
        let idx = self.scanned + offset;
        if ch == '{' {
            self.json_head = true;
            return None;
        }
        if ch == '`' {
            let rest = &self.buffered[idx..];
            if rest.len() < 3 && "```".starts_with(rest) {
                // 还分不清是不是代码围栏：停在围栏起点，等下一个增量再判
                self.scanned = idx;
                return None;
            }
            if let Some(after) = rest.strip_prefix("```") {
                if let Some(nl) = after.find('\n') {
                    let lang = after[..nl].trim();
                    if lang.is_empty() || lang.eq_ignore_ascii_case("json") {
                        self.json_head = true;
                        return None;
                    }
                    self.hold = false;
                    return Some(std::mem::take(&mut self.buffered));
                }
                let lang = after.trim_start().to_ascii_lowercase();
                if lang.is_empty() || "json".starts_with(&lang) {
                    self.scanned = idx;
                    return None;
                }
                self.hold = false;
                return Some(std::mem::take(&mut self.buffered));
            }
        }
        self.hold = false;
        Some(std::mem::take(&mut self.buffered))
    }
}

enum EventOutcome {
    Continue,
    Stop,
    Failed,
    /// 正文确认为审核话术：上层必须中止本轮并转成可重试错误（不得补 `[DONE]`）。
    Moderation,
}

/// relay 阶段的审核兜底探针。
///
/// 首字预读只看开头一小段就放行；若上游是**慢首字**（预读窗口内一个字都没到，
/// `probe_text` 为空），话术会在 relay 阶段才吐出来，直接穿透成「正常回复」。
///
/// 探针只在「本次回复还没下发过任何正文」时生效，囤的字符数上限很小（话术判定上限），
/// 一旦判定出正文已偏离话术就一次性放出去——正常回复只在开头多等「第一帧增量」，
/// 与工具闸门的 JSON 憋停逻辑完全独立，不改变无工具路径的行为。
#[derive(Default)]
struct ModerationRelayGuard {
    /// 已经向客户端下发过正文：此后不再做判定。
    released: bool,
    /// 尚未下发时囤住的正文前缀。
    buffered: String,
}

impl ModerationRelayGuard {
    /// 吸收一段正文，返回可以下发的文本。
    ///
    /// `Err(())` 表示这段正文确认是审核话术，调用方必须中止本轮并转成错误帧。
    fn absorb(&mut self, delta: &str) -> Result<String, ()> {
        if self.released {
            return Ok(delta.to_string());
        }
        if self.buffered.chars().count() > MODERATION_NOTICE_MAX_CHARS {
            // 已经超出话术长度上限：只可能是正常回复，整体放行。
            self.released = true;
            let mut out = std::mem::take(&mut self.buffered);
            out.push_str(delta);
            return Ok(out);
        }
        self.buffered.push_str(delta);
        if is_doubao_moderation_notice(&self.buffered) {
            return Err(());
        }
        // 只有确认「仍可能是在念话术」时才继续囤；否则立刻放行。
        if is_moderation_notice_prefix(&self.buffered) {
            return Ok(String::new());
        }
        self.released = true;
        Ok(std::mem::take(&mut self.buffered))
    }

    /// 流收尾时的兜底：整段正文可能正好是话术，且一直囤在缓冲里。
    ///
    /// `Err(())` 表示被拦截；`Ok(Some(text))` 表示还有未下发的正文需要补发
    /// （例如回复只有「该」一个字就被上游截断）；`Ok(None)` 表示没有待补发内容。
    fn finish(self) -> Result<Option<String>, ()> {
        if self.buffered.trim().is_empty() {
            return Ok(None);
        }
        if is_doubao_moderation_notice(&self.buffered) {
            return Err(());
        }
        Ok(Some(self.buffered))
    }
}

/// 正文是否仍**可能**走向审核话术（用于决定要不要继续囤）。
///
/// 只负责「要不要再等下一帧」，判据必须**窄**：
/// - 还是话术的严格前缀（「该」/「该内」/「该内容涉嫌违反豆包使用规范」这类），
///   这期间分不清是被拦还是模型在复述；
/// - 一字不差地走完整个长前缀，或者软匹配成立。
///
/// 一旦正文**已越过标记但偏离了话术**（例如「该内容涉嫌违反豆包使用规范，不过这是
/// 你让我复述的」），就立刻返回 false 放行——否则探针会一直囤到收尾并误判成被拦。
fn is_moderation_notice_prefix(text: &str) -> bool {
    let t = text.trim_start();
    if t.is_empty() {
        // 只有空白：下一帧才分得清
        return true;
    }
    // 严格前缀阶段：还没说完 MARKER，此时无法区分。
    if DOUBAO_MODERATION_MARKER.starts_with(t) {
        return true;
    }
    // 已经说完标记：只有仍严格走在已知话术长前缀上才继续等。
    if t.starts_with(DOUBAO_MODERATION_MARKER) {
        return is_moderation_notice_head(t) || looks_like_moderation_notice(t);
    }
    // 软匹配的起手：以「该内容/该消息」开头，但还没走成硬前缀。
    if matches!(t, "该" | "该内" | "该内容" | "该消" | "该消息") {
        return true;
    }
    false
}

/// 下发增量。返回 `Err(())` 表示本次正文是审核话术，调用方必须中止转发。
async fn emit_deltas(
    emitter: &SseEmitter,
    gate: &mut ContentGate,
    flags: &mut RelayFlags,
    guard: &mut ModerationRelayGuard,
    deltas: Vec<DoubaoDelta>,
) -> Result<(), ()> {
    for delta in deltas {
        match delta {
            DoubaoDelta::Reasoning(t) => {
                flags.emitted = true;
                emitter.chunk(json!({ "reasoning_content": t }), None).await;
            }
            DoubaoDelta::Text(t) => {
                let out = guard.absorb(&t).map_err(|()| {
                    eprintln!(
                        "[doubaowork] relay 阶段截获审核话术（首字预读未覆盖，可能是慢首字）：{}",
                        guard.buffered.chars().take(40).collect::<String>()
                    );
                })?;
                if let Some(out) = gate.on_text(&out) {
                    if !out.is_empty() {
                        flags.emitted = true;
                        emitter.chunk(json!({ "content": out }), None).await;
                    }
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn apply_stream_event(
    emitter: &SseEmitter,
    state: &mut DoubaoStreamState,
    gate: &mut ContentGate,
    flags: &mut RelayFlags,
    guard: &mut ModerationRelayGuard,
    account_id: &str,
    name: &str,
    data_str: &str,
) -> EventOutcome {
    let Ok(data) = serde_json::from_str::<Value>(data_str) else {
        return EventOutcome::Continue;
    };
    let mut deltas: Vec<DoubaoDelta> = Vec::new();
    state.on_event(name, &data, &mut deltas);
    // 审核兜底必须排在 state.error 判定之前：话术本身就是 200 正常流，不会带 error。
    if emit_deltas(emitter, gate, flags, guard, deltas)
        .await
        .is_err()
    {
        emitter.fail_moderation().await;
        return EventOutcome::Moderation;
    }
    if let Some((status, msg)) = state.error.clone() {
        if status == 403 {
            note_challenge(account_id);
        }
        emitter.fail(&msg).await;
        return EventOutcome::Failed;
    }
    if state.finished {
        EventOutcome::Stop
    } else {
        EventOutcome::Continue
    }
}

fn tool_call_frames(text: &str) -> Option<(String, Vec<Value>)> {
    let payload = extract_tool_json(text)?;
    let text_content = payload
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let calls = payload.get("tool_calls").and_then(Value::as_array)?;
    let formatted: Vec<Value> = calls
        .iter()
        .filter_map(|c| {
            let name = c.get("name").and_then(Value::as_str)?.trim();
            if name.is_empty() {
                return None;
            }
            let args = match c.get("arguments") {
                Some(Value::String(s)) => s.clone(),
                Some(v) => v.to_string(),
                None => "{}".to_string(),
            };
            Some((name.to_string(), args))
        })
        .enumerate()
        .map(|(idx, (name, args))| {
            json!({
                "index": idx,
                "id": format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]),
                "type": "function",
                "function": { "name": name, "arguments": args },
            })
        })
        .collect();
    Some((text_content, formatted))
}

/// 收尾：处理被闸门憋住的正文，必要时补发工具调用，然后写结束帧。
async fn finish_doubao_stream(
    emitter: &SseEmitter,
    mut gate: ContentGate,
    guard: ModerationRelayGuard,
    flags: &mut RelayFlags,
) -> bool {
    // 收尾兜底：整段正文可能正好是话术，且此前一直囤在审核探针里。
    // 返回 false 表示本轮被审核拦截（已发错误帧），调用方不要再补结束帧。
    match guard.finish() {
        Err(()) => {
            emitter.fail_moderation().await;
            return false;
        }
        Ok(Some(pending)) => {
            // 探针里还囤着未下发的正文（例如只有「该」一个字就被上游截断）：
            // 正常回复，必须补发给客户端，不能静默丢掉。
            if let Some(out) = gate.on_text(&pending) {
                if !out.is_empty() {
                    flags.emitted = true;
                    emitter.chunk(json!({ "content": out }), None).await;
                }
            }
        }
        Ok(None) => {}
    }
    let mut reason = "stop";
    if gate.hold {
        let text = gate.buffered;
        // 关键：正文只能下发一次。旧写法在「tool_calls 为空数组」时会先发
        // text_content 再发一遍原文，客户端会看到重复内容。
        let mut content_sent = false;
        let mut tool_calls_sent = false;
        if let Some((text_content, calls)) = tool_call_frames(&text) {
            if !calls.is_empty() {
                if !text_content.is_empty() {
                    flags.emitted = true;
                    content_sent = true;
                    emitter
                        .chunk(json!({ "content": text_content }), None)
                        .await;
                }
                flags.emitted = true;
                tool_calls_sent = true;
                emitter.chunk(json!({ "tool_calls": calls }), None).await;
                reason = "tool_calls";
            } else if !text_content.is_empty() {
                flags.emitted = true;
                content_sent = true;
                emitter
                    .chunk(json!({ "content": text_content }), None)
                    .await;
            }
        }
        if !tool_calls_sent && !content_sent && !text.trim().is_empty() {
            // 收尾时同样做一次审核兜底：整段正文可能正好是话术。
            if is_doubao_moderation_notice(&text) {
                emitter.fail_moderation().await;
                return false;
            }
            flags.emitted = true;
            emitter.chunk(json!({ "content": text }), None).await;
        }
    }

    if !flags.emitted {
        emitter
            .fail("ERR_DOUBAOWORK_EMPTY_RESPONSE_MANUAL_CHECK")
            .await;
        return false;
    }
    emitter.finish(reason).await;
    true
}

#[derive(Debug, Default)]
struct PeekedDoubaoStream {
    buffer: SseEventBuffer,
    state: DoubaoStreamState,
    pending_deltas: Vec<DoubaoDelta>,
    eof: bool,
}

async fn peek_doubao_stream(
    resp: &mut reqwest::Response,
    account_id: &str,
) -> Result<PeekedDoubaoStream, PeekError> {
    let mut buffer = SseEventBuffer::default();
    let mut state = DoubaoStreamState::default();
    let mut pending_deltas: Vec<DoubaoDelta> = Vec::new();
    let deadline = tokio::time::Instant::now() + FIRST_EVENT_TIMEOUT;
    // 审核话术探测：话术常被拆成多个增量（先到「该内容」），此时立刻返回就是把
    // 话术当正常回复播出去。文本一旦偏离话术前缀，或观察窗口到期，立即放行。
    let mut probe_text = String::new();
    let mut probe_scanned = 0usize;
    let mut probe_deadline: Option<tokio::time::Instant> = None;

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err((
                502,
                format!(
                    "ERR_DOUBAOWORK_FIRST_EVENT_TIMEOUT|{} / {}",
                    FIRST_EVENT_TIMEOUT.as_secs(),
                    state.events_summary()
                ),
                state.conversation_id.clone(),
            ));
        }
        if probe_deadline.is_some_and(|pd| now >= pd) {
            return finish_moderation_probe(buffer, state, pending_deltas, &probe_text);
        }
        let mut remain = deadline - now;
        if let Some(pd) = probe_deadline {
            remain = remain.min(pd.saturating_duration_since(now));
        }
        let chunk = match tokio::time::timeout(remain, resp.chunk()).await {
            Err(_) => {
                if probe_deadline.is_some() {
                    return finish_moderation_probe(buffer, state, pending_deltas, &probe_text);
                }
                return Err((
                    502,
                    format!(
                        "ERR_DOUBAOWORK_FIRST_EVENT_TIMEOUT|{} / {}",
                        FIRST_EVENT_TIMEOUT.as_secs(),
                        state.events_summary()
                    ),
                    state.conversation_id.clone(),
                ));
            }
            Ok(Err(e)) => {
                return Err((
                    502,
                    format!(
                        "ERR_DOUBAOWORK_STREAM_READ_FAILED|{}",
                        crate::gateway::format_reqwest_error_chain(e)
                    ),
                    state.conversation_id.clone(),
                ));
            }
            Ok(Ok(Some(c))) => c,
            Ok(Ok(None)) => {
                for (name, data_str) in buffer.flush() {
                    if let Ok(data) = serde_json::from_str::<Value>(&data_str) {
                        state.on_event(&name, &data, &mut pending_deltas);
                    }
                }
                if let Some((status, msg)) = state.error.clone() {
                    if status == 403 {
                        note_challenge(account_id);
                    }
                    return Err((status, msg, state.conversation_id.clone()));
                }
                // 流已收尾：仍走在已知话术上就按拦截处理
                if matches!(
                    refresh_moderation_probe(
                        &pending_deltas,
                        &mut probe_scanned,
                        &mut probe_text,
                        true
                    ),
                    ModerationProbe::Confirmed
                ) {
                    return Err(moderation_error(state.conversation_id.clone()));
                }
                if pending_deltas.is_empty() {
                    return Err((
                        502,
                        format!("ERR_DOUBAOWORK_EMPTY_RESPONSE|{}", state.events_summary()),
                        state.conversation_id.clone(),
                    ));
                }
                return Ok(PeekedDoubaoStream {
                    buffer,
                    state,
                    pending_deltas,
                    eof: true,
                });
            }
        };

        for (name, data_str) in buffer.push_bytes(&chunk) {
            if let Ok(data) = serde_json::from_str::<Value>(&data_str) {
                state.on_event(&name, &data, &mut pending_deltas);
                if let Some((status, msg)) = state.error.clone() {
                    if status == 403 {
                        note_challenge(account_id);
                    }
                    return Err((status, msg, state.conversation_id.clone()));
                }
                // 注意：**不能**在这里因为 finished 就 break。
                // `push_bytes` 一次会把整个网络分块里的事件都取出来，break 掉的那部分
                // 已经从缓冲区 drain 走、再也不会被处理——排在结束事件之后的事件
                // （尤其是尾包里的错误事件与全文事件）会被静默吞掉，
                // 表现为「网关把这一轮记成成功，客户端拿到缺尾的内容」。
                // 正确做法是把这个分块里的事件全部处理完，
                // finished 的判断放到循环之外统一做。
            }
        }

        match refresh_moderation_probe(
            &pending_deltas,
            &mut probe_scanned,
            &mut probe_text,
            state.finished,
        ) {
            ModerationProbe::Confirmed => {
                return Err(moderation_error(state.conversation_id.clone()))
            }
            ModerationProbe::Waiting if !state.finished => {
                if probe_deadline.is_none() {
                    probe_deadline = Some(tokio::time::Instant::now() + MODERATION_PROBE_TIMEOUT);
                }
                continue;
            }
            // Idle，或上游已收尾但正文只是话术的前半截：按正常回复放行
            _ => {}
        }

        if !pending_deltas.is_empty() || state.finished {
            if state.finished && pending_deltas.is_empty() {
                return Err((
                    502,
                    format!("ERR_DOUBAOWORK_EMPTY_RESPONSE|{}", state.events_summary()),
                    state.conversation_id.clone(),
                ));
            }
            let eof = state.finished;
            return Ok(PeekedDoubaoStream {
                buffer,
                state,
                pending_deltas,
                eof,
            });
        }
    }
}

/// 探测窗口到期时的结论：正文仍走在**已知话术**上就按审核拦截处理，否则照常放行。
///
/// 这里用整句前缀（而不是 14 字前缀）判定：以话术前缀开头但已经转去讲别的内容，
/// 说明模型只是在正常讨论这句话，不能吞掉。
fn finish_moderation_probe(
    buffer: SseEventBuffer,
    state: DoubaoStreamState,
    pending_deltas: Vec<DoubaoDelta>,
    probe_text: &str,
) -> Result<PeekedDoubaoStream, PeekError> {
    if is_moderation_notice_head(probe_text) {
        return Err(moderation_error(state.conversation_id.clone()));
    }
    Ok(PeekedDoubaoStream {
        buffer,
        state,
        pending_deltas,
        eof: false,
    })
}

#[cfg(test)]
async fn relay_doubao_stream(
    resp: reqwest::Response,
    emitter: SseEmitter,
    has_tools: bool,
    account_id: String,
    cleanup: Option<(reqwest::Client, DoubaoSessionState, String)>,
) {
    relay_doubao_stream_from_peeked(
        resp,
        PeekedDoubaoStream::default(),
        emitter,
        has_tools,
        account_id,
        cleanup,
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
async fn relay_doubao_stream_from_peeked(
    mut resp: reqwest::Response,
    peeked: PeekedDoubaoStream,
    emitter: SseEmitter,
    has_tools: bool,
    account_id: String,
    cleanup: Option<(reqwest::Client, DoubaoSessionState, String)>,
) {
    let mut buffer = peeked.buffer;
    let mut state = peeked.state;
    let mut gate = ContentGate::new(has_tools);
    let mut flags = RelayFlags::default();
    let mut guard = ModerationRelayGuard::default();

    emitter
        .chunk(json!({ "role": "assistant", "content": "" }), None)
        .await;
    // 首字预读放行的增量里也可能已经是话术（预读窗口到期时正文正好囤到话术开头）
    if emit_deltas(
        &emitter,
        &mut gate,
        &mut flags,
        &mut guard,
        peeked.pending_deltas,
    )
    .await
    .is_err()
    {
        emitter.fail_moderation().await;
        if let Some((client, session, cookie)) = cleanup {
            if let Some(cid) = state.conversation_id.clone() {
                spawn_cleanup_conversation(client, session, cookie, cid);
            }
        }
        return;
    }

    let cleanup_now = |cleanup: Option<(reqwest::Client, DoubaoSessionState, String)>,
                       cid: Option<String>| {
        if let Some((client, session, cookie)) = cleanup {
            if let Some(cid) = cid {
                spawn_cleanup_conversation(client, session, cookie, cid);
            }
        }
    };
    if !peeked.eof && !state.finished {
        // 工具调用场景下正文要憋到整段结束才能判定（见 ContentGate），这段时间可能
        // 长达数十秒到数分钟。用独立任务定期下发 SSE 注释帧保活。
        let ping_tx = emitter.tx.clone();
        let ping_task = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(KEEPALIVE_INTERVAL);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                if ping_tx
                    .send(Ok(b": keep-alive\n\n".to_vec()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });

        let mut total_stream_bytes: u64 = 0;
        'outer: loop {
            if emitter.is_closed() {
                break;
            }
            let chunk = tokio::select! {
                _ = emitter.tx.closed() => {
                    ping_task.abort();
                    cleanup_now(cleanup, state.conversation_id.clone());
                    return;
                }
                res = tokio::time::timeout(STREAM_IDLE_TIMEOUT, resp.chunk()) => match res {
                    Err(_) => {
                        emitter
                            .fail(&format!(
                                "ERR_DOUBAOWORK_STREAM_IDLE_TIMEOUT|{}",
                                STREAM_IDLE_TIMEOUT.as_secs()
                            ))
                            .await;
                        ping_task.abort();
                        cleanup_now(cleanup, state.conversation_id.clone());
                        return;
                    }
                    Ok(Ok(Some(chunk))) => {
                        total_stream_bytes = total_stream_bytes.saturating_add(chunk.len() as u64);
                        if total_stream_bytes > crate::gateway::io_frames::MAX_UPSTREAM_BODY {
                            emitter.fail("ERR_GATEWAY_STREAM_SIZE_LIMIT").await;
                            ping_task.abort();
                            cleanup_now(cleanup, state.conversation_id.clone());
                            return;
                        }
                        chunk
                    }
                    Ok(Ok(None)) => break,
                    Ok(Err(e)) => {
                        emitter
                            .fail(&format!("ERR_DOUBAOWORK_STREAM_INTERRUPTED|{}", crate::gateway::format_reqwest_error_chain(e)))
                            .await;
                        ping_task.abort();
                        cleanup_now(cleanup, state.conversation_id.clone());
                        return;
                    }
                }
            };
            // 同上：这个网络分块里的事件必须全部处理完再退出。
            // `Stop` 只表示「上游已收尾」，不代表同一分块里排在它后面的事件可以丢
            // （尾包里的错误事件、全文事件都可能被一并吞掉）。
            let mut finished_here = false;
            for (name, data_str) in buffer.push_bytes(&chunk) {
                match apply_stream_event(
                    &emitter,
                    &mut state,
                    &mut gate,
                    &mut flags,
                    &mut guard,
                    &account_id,
                    &name,
                    &data_str,
                )
                .await
                {
                    EventOutcome::Continue => {}
                    EventOutcome::Stop => finished_here = true,
                    EventOutcome::Failed | EventOutcome::Moderation => {
                        ping_task.abort();
                        cleanup_now(cleanup, state.conversation_id.clone());
                        return;
                    }
                }
            }
            if finished_here {
                break 'outer;
            }
        }
        ping_task.abort();

        for (name, data_str) in buffer.flush() {
            match apply_stream_event(
                &emitter,
                &mut state,
                &mut gate,
                &mut flags,
                &mut guard,
                &account_id,
                &name,
                &data_str,
            )
            .await
            {
                EventOutcome::Continue | EventOutcome::Stop => {}
                EventOutcome::Failed | EventOutcome::Moderation => {
                    cleanup_now(cleanup, state.conversation_id.clone());
                    return;
                }
            }
        }
    }

    cleanup_now(cleanup, state.conversation_id.clone());

    finish_doubao_stream(&emitter, gate, guard, &mut flags).await;
}

pub(crate) async fn send_doubao_stream(
    client: &reqwest::Client,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    ir_req: &IrRequest,
    wire_model: &str,
) -> Result<reqwest::Response, String> {
    let cookie_header = DoubaoWorkAdapter::extract_cookie_header(cred)?;
    let left_ms = challenge_remaining_ms(&member.account_id);
    if left_ms > 0 {
        let mins = (left_ms + 59_999) / 60_000;
        return synthetic_error_response(
            reqwest::StatusCode::FORBIDDEN,
            &format!("ERR_DOUBAOWORK_CHALLENGE_COOLDOWN|{mins}"),
        );
    }

    // 并发闸门在真正发请求之前就取得，并把许可搬进转发任务——否则只是「读上游」
    // 排队，上游压力与 429 风险一点没减。
    let semaphore = semaphore_for(&member.account_id);
    let permit = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        semaphore.acquire_owned(),
    )
    .await
    .map_err(|_| "ERR_DOUBAOWORK_CONCURRENCY_QUEUE_TIMEOUT".to_string())?
    .map_err(|e| format!("ERR_DOUBAOWORK_CONCURRENCY_GATE_FAILED|{e}"))?;

    let state = ensure_session_state(client, &member.account_id, &cookie_header).await;
    let mut spec = resolve_doubao_model_spec(wire_model);
    if let Some(mode) = ir_req.thinking {
        let levels =
            crate::domain::live_reasoning_levels("doubaowork", wire_model).unwrap_or_default();
        let ids =
            crate::domain::live_reasoning_level_ids("doubaowork", wire_model).unwrap_or_default();
        if let Some((_name, value)) = crate::gateway::reasoning::doubao_effort(mode, &levels, &ids)
        {
            spec.reasoning_effort = Some(value);
        }
    }
    let prompt = build_doubao_prompt(ir_req);
    let local_conv_id = format!("local_{}", Uuid::new_v4().simple());
    let body = build_doubao_chat_body(&state.bot_id, &local_conv_id, &prompt, &spec);
    let url = build_doubao_url("/chat/completion", &state, &cookie_header);

    let mut resp = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("Agw-Js-Conv", "str")
            .header("Origin", DOUBAO_BASE)
            .header("Referer", format!("{DOUBAO_BASE}/chat/"))
            .header("User-Agent", DOUBAO_USER_AGENT)
            .header("Cookie", &cookie_header)
            .json(&body)
            .send(),
    )
    .await
    .map_err(|_| "ERR_DOUBAOWORK_UPSTREAM_HEADERS_TIMEOUT".to_string())?
    .map_err(|e| {
        format!(
            "ERR_DOUBAOWORK_UPSTREAM_REQUEST_FAILED|{}",
            crate::gateway::format_reqwest_error_chain(e)
        )
    })?;

    let status = resp.status();
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if !status.is_success() || !ctype.contains("text/event-stream") {
        // 流式客户端没有总超时，错误体读取必须自带上限，避免上游挂住连接
        let raw = match tokio::time::timeout(
            std::time::Duration::from_secs(30),
            read_bounded_response_text(resp, "Doubao Work"),
        )
        .await
        {
            Ok(r) => r?,
            Err(_) => {
                return synthetic_error_response(
                    reqwest::StatusCode::BAD_GATEWAY,
                    "ERR_DOUBAOWORK_UPSTREAM_ERROR_READ_TIMEOUT",
                )
            }
        };
        let (code_str, msg) = if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let c = v
                .get("code")
                .or_else(|| v.get("error_code"))
                .or_else(|| v.pointer("/error/code"))
                .map(|x| x.to_string().trim_matches('"').to_string())
                .unwrap_or_else(|| status.as_u16().to_string());
            let m = v
                .get("message")
                .or_else(|| v.get("error_msg"))
                .or_else(|| v.pointer("/error/message"))
                .and_then(Value::as_str)
                .unwrap_or(raw.trim())
                .to_string();
            (c, m)
        } else {
            (
                status.as_u16().to_string(),
                raw.trim().chars().take(300).collect(),
            )
        };
        let mapped = classify_doubao_error_status(&code_str, &msg);
        if mapped == 403 {
            note_challenge(&member.account_id);
        }
        let sc = reqwest::StatusCode::from_u16(mapped).unwrap_or(reqwest::StatusCode::BAD_GATEWAY);
        return synthetic_error_response(sc, &msg);
    }

    let peeked = match peek_doubao_stream(&mut resp, &member.account_id).await {
        Ok(p) => p,
        Err((code, msg, conversation_id)) => {
            // 失败路径同样要删掉本轮创建的上游会话：否则被拦/超时的每一次尝试都会
            // 在用户的豆包网页历史里留下一条空会话（重试还会翻倍）。
            if let Some(cid) = conversation_id {
                spawn_cleanup_conversation(
                    client.clone(),
                    state.clone(),
                    cookie_header.clone(),
                    cid,
                );
            }
            let sc =
                reqwest::StatusCode::from_u16(code).unwrap_or(reqwest::StatusCode::BAD_GATEWAY);
            return synthetic_error_response(sc, &msg);
        }
    };

    let has_tools =
        !ir_req.tools.is_empty() && !crate::gateway::ir::tool_calls_disabled(&ir_req.tool_choice);
    let model = ir_req.model.clone();
    let account_id = member.account_id.clone();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(64);
    let cleanup = Some((client.clone(), state, cookie_header));

    tokio::spawn(async move {
        let _permit = permit;
        let emitter = SseEmitter::new(tx, &model);
        relay_doubao_stream_from_peeked(resp, peeked, emitter, has_tools, account_id, cleanup)
            .await;
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let http_resp = http::Response::builder()
        .status(reqwest::StatusCode::OK)
        .header("content-type", "text/event-stream; charset=utf-8")
        .header("cache-control", "no-cache")
        .body(reqwest::Body::wrap_stream(stream))
        .map_err(|e| format!("ERR_DOUBAOWORK_BUILD_SSE_RESPONSE|{e}"))?;
    Ok(reqwest::Response::from(http_resp))
}

#[cfg(test)]
mod tests {

    /// 回归：中断只发 error，不补 `data: [DONE]`——后者是「本轮正常结束」的信号，
    /// 跟在 error 后面会让部分客户端把截断内容当成完整回合落历史。
    #[tokio::test]
    async fn sse_fail_emits_error_without_done() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let em = SseEmitter::new(tx, "doubao-pro");
        em.fail("上游流中断，本次回复不完整").await;
        drop(em);

        let mut out = Vec::new();
        while let Some(Ok(chunk)) = rx.recv().await {
            out.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("上游流中断"), "{text}");
        assert!(text.contains("\"error\""), "{text}");
        assert!(!text.contains("[DONE]"), "中断不得补 [DONE]: {text}");
    }

    /// 审核拦截错误帧：`message` 必须是可读文案，ERR 码只放在 `code` 字段，
    /// 否则外部客户端（Claude Code / Codex）会把裸码直接展示给用户。
    #[tokio::test]
    async fn sse_fail_moderation_emits_readable_message_and_code() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let em = SseEmitter::new(tx, "doubao-pro");
        em.fail_moderation().await;
        drop(em);

        let mut out = Vec::new();
        while let Some(Ok(chunk)) = rx.recv().await {
            out.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&out);
        let data = text.trim().strip_prefix("data: ").expect("SSE data frame");
        let v: Value = serde_json::from_str(data).expect("valid json frame");
        assert_eq!(
            v["error"]["message"].as_str(),
            Some(DOUBAO_MODERATION_MESSAGE)
        );
        assert!(
            !v["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .starts_with("ERR_"),
            "message 不能是裸 ERR 码: {text}"
        );
        assert_eq!(v["error"]["code"].as_str(), Some(DOUBAO_MODERATION_ERROR));
        assert!(!text.contains("[DONE]"), "被拦的一轮不能补正常收尾: {text}");
    }

    /// 正常收尾仍然要有 [DONE]，别把上面的修复扩大化。
    #[tokio::test]
    async fn sse_finish_still_emits_done() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let em = SseEmitter::new(tx, "doubao-pro");
        em.finish("stop").await;
        drop(em);
        let mut out = Vec::new();
        while let Some(Ok(chunk)) = rx.recv().await {
            out.extend_from_slice(&chunk);
        }
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("\"finish_reason\":\"stop\""), "{text}");
        assert!(text.contains("[DONE]"), "{text}");
    }

    use super::*;
    use crate::domain::WireProtocolKind;
    use crate::gateway::ir::IrMessage;

    #[test]
    fn sse_buffer_survives_split_chunks_and_multibyte_boundaries() {
        // 数据体里带中文，且按 5 字节一片喂入：多字节字符必然被切断，
        // 按字节分帧 + 整块解码才不会把它解成 U+FFFD。
        let event = "event: STREAM_CHUNK\ndata: {\"note\":\"你好世界\"}\n\n";
        let mut buf = SseEventBuffer::default();
        let mut events = Vec::new();
        for chunk in event.as_bytes().chunks(5) {
            events.extend(buf.push_bytes(chunk));
        }
        events.extend(buf.flush());
        assert_eq!(events.len(), 1, "应恰好切出一个事件: {events:?}");
        assert_eq!(events[0].0, "STREAM_CHUNK");
        assert!(
            events[0].1.contains("你好世界"),
            "多字节字符不应被截断: {events:?}"
        );
    }

    /// 协议样本库：豆包请求体形状快照（随机 id / 时间戳归一化后比对）。
    #[test]
    fn protocol_fixture_doubao_chat_body_matches_golden() {
        use crate::protocol_fixtures::{assert_protocol_golden, pretty_json};

        let spec = resolve_doubao_model_spec("deepseek-v4.1-flash");
        let mut body = build_doubao_chat_body("bot_fixed", "local_fixed", "你好", &spec);
        body["messages"][0]["local_message_id"] = json!("FIXED");
        body["messages"][0]["content_block"][0]["block_id"] = json!("FIXED");
        body["option"]["create_time_ms"] = json!(0);
        body["option"]["unique_key"] = json!("FIXED");
        body["option"]["recovery_option"]["req_create_time_sec"] = json!(0);
        assert_protocol_golden("requests/doubao_chat_body.golden.json", &pretty_json(&body));
    }

    #[test]
    fn chat_body_writes_reasoning_effort_in_three_places() {
        let mut spec = resolve_doubao_model_spec("5");
        spec.reasoning_effort = Some(json!(3));
        let body = build_doubao_chat_body("bot", "conv", "hi", &spec);
        let option = &body["option"];
        assert_eq!(
            option["conversation_init_ext"]["reasoning_effort"],
            json!("3")
        );
        assert_eq!(option["model_config"]["reasoning_effort"], json!(3));
        assert_eq!(option["aggregate_params"]["reasoning_effort"], json!("3"));

        // 字符串 level 值：model_config 保持字符串，另外两处同样发字符串。
        let mut spec = resolve_doubao_model_spec("5");
        spec.reasoning_effort = Some(json!("max_id"));
        let body = build_doubao_chat_body("bot", "conv", "hi", &spec);
        let option = &body["option"];
        assert_eq!(
            option["conversation_init_ext"]["reasoning_effort"],
            json!("max_id")
        );
        assert_eq!(option["model_config"]["reasoning_effort"], json!("max_id"));
        assert_eq!(
            option["aggregate_params"]["reasoning_effort"],
            json!("max_id")
        );

        // 未指定思考时保持旧行为：数字 5 + 字符串 "5"。
        let plain = resolve_doubao_model_spec("5");
        let body = build_doubao_chat_body("bot", "conv", "hi", &plain);
        let option = &body["option"];
        assert_eq!(
            option["conversation_init_ext"]["reasoning_effort"],
            json!("5")
        );
        assert_eq!(option["model_config"]["reasoning_effort"], json!(5));
        assert_eq!(option["aggregate_params"]["reasoning_effort"], json!("5"));
    }

    #[test]
    fn content_gate_waits_for_full_code_fence_prefix() {
        let mut gate = ContentGate::new(true);
        // 逐字符到达的代码围栏不能误判成普通正文
        assert_eq!(gate.on_text("`"), None);
        assert_eq!(gate.on_text("``"), None);
        assert_eq!(gate.on_text("json\n{\"tool_calls\":[]}"), None);
        assert!(gate.json_head, "应判定为工具调用 JSON 并继续憋住");
    }

    #[test]
    fn content_gate_skips_leading_whitespace_then_streams() {
        let mut gate = ContentGate::new(true);
        assert_eq!(gate.on_text("\n\n"), None);
        assert_eq!(gate.on_text("好的"), Some("\n\n好的".to_string()));
        assert!(!gate.hold);
    }

    #[test]
    fn content_gate_streams_plain_answer_immediately() {
        let mut gate = ContentGate::new(true);
        // 普通中文回答不带工具调用：第一个增量就必须放行，否则又要等整段生成
        assert_eq!(gate.on_text("我来").as_deref(), Some("我来"));
        assert!(!gate.hold);
        assert_eq!(gate.on_text("看一下").as_deref(), Some("看一下"));
    }

    #[test]
    fn content_gate_holds_json_looking_reply_for_tool_detection() {
        let mut gate = ContentGate::new(true);
        assert_eq!(gate.on_text("{\"content\":\"\","), None);
        assert!(gate.hold, "JSON 开头的正文应被憋住，等结尾判定工具调用");
        // 没有 tools 时不应憋任何东西
        let mut free = ContentGate::new(false);
        assert!(free.on_text("{\"content\":\"x\"}").is_some());
    }

    #[test]
    fn tool_call_frames_extracts_content_and_arguments() {
        let text = "{\"content\":\"查一下\",\"tool_calls\":[{\"name\":\"bash\",\"arguments\":{\"cmd\":\"ls\"}}]}";
        let (content, calls) = tool_call_frames(text).expect("应识别工具调用");
        assert_eq!(content, "查一下");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["function"]["name"], "bash");
        assert!(calls[0]["function"]["arguments"]
            .as_str()
            .unwrap()
            .contains("ls"));
    }

    fn sse_response_from(raw: &str) -> reqwest::Response {
        reqwest::Response::from(
            http::Response::builder()
                .status(200)
                .body(raw.as_bytes().to_vec())
                .expect("构造测试响应"),
        )
    }

    async fn drain_frames(resp: reqwest::Response, has_tools: bool) -> String {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(64);
        let emitter = SseEmitter::new(tx, "doubaowork/deepseek-v4.1-flash");
        relay_doubao_stream(resp, emitter, has_tools, "acc-test".into(), None).await;
        let mut out = String::new();
        while let Ok(item) = rx.try_recv() {
            if let Ok(bytes) = item {
                out.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
        out
    }

    #[tokio::test]
    async fn relay_keeps_events_after_reply_end_in_the_same_chunk() {
        // 同一个网络分块里排着：正文 → SSE_REPLY_END（结束）→ 错误事件。
        // 旧实现遇到 finished 就 break，而 push_bytes 已经把该分块里的事件全部 drain 走，
        // 于是排在结束事件之后的错误事件被静默吞掉——网关把这一轮记成成功，
        // 客户端拿到的是「正常结束但内容缺尾」的回复。
        let raw = concat!(
            "event: SSE_ACK\ndata: {\"ack_client_meta\":{\"conversation_id\":\"123\"}}\n\n",
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"你好\"}}}]}}]}\n\n",
            "event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n",
            "event: gateway-error\ndata: {\"error_code\":\"5001\",\"error_msg\":\"尾部错误\"}\n\n",
        );
        let out = drain_frames(sse_response_from(raw), false).await;
        assert!(
            out.contains("尾部错误"),
            "结束事件之后的错误不能被吞: {out}"
        );
        assert!(
            !out.contains("data: [DONE]"),
            "出错的一轮不能补正常收尾: {out}"
        );
    }

    #[tokio::test]
    async fn full_text_patch_extending_the_block_emits_only_the_suffix() {
        // 正常形态：patch_type=2 的全量文本是已下发文本的延长 → 只下发增量。
        let raw = concat!(
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":1,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"前半\"}}}]}}]}\n\n",
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"前半后半\"}}}]}}]}\n\n",
            "event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n",
        );
        let out = drain_frames(sse_response_from(raw), true).await;
        assert!(out.contains("\"content\":\"前半\""), "{out}");
        assert!(
            out.contains("\"content\":\"后半\""),
            "全量延长只应下发增量: {out}"
        );
        assert!(
            !out.contains("前半前半"),
            "全量文本不能整段再下发一遍: {out}"
        );
    }

    #[tokio::test]
    async fn full_text_patch_that_rewrites_the_block_is_not_dropped() {
        // 回归：patch_type=2 的全量文本若**不是**已下发文本的延长（旧实现只认这一种形态），
        // 旧实现把整段丢弃 → 客户端永远拿不到新文本，正文直接丢失。
        let raw = concat!(
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":1,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"旧正文\"}}}]}}]}\n\n",
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"全新正文\"}}}]}}]}\n\n",
            "event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n",
        );
        let out = drain_frames(sse_response_from(raw), true).await;
        assert!(out.contains("旧正文"), "{out}");
        assert!(
            out.contains("全新正文"),
            "上游改写后的全量文本不能被丢弃（正文丢失）: {out}"
        );
    }

    #[tokio::test]
    async fn truncated_full_text_patch_does_not_duplicate_the_old_text() {
        // 上游截断（全量文本是已下发文本的前缀）：不下发，否则客户端会看到两遍。
        let raw = concat!(
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":1,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"AAAA\"}}}]}}]}\n\n",
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"AA\"}}}]}}]}\n\n",
            "event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n",
        );
        let out = drain_frames(sse_response_from(raw), true).await;
        assert!(
            !out.contains("\"content\":\"AA\""),
            "上游截断不应把截断文本再下发一遍: {out}"
        );
        assert_eq!(
            out.matches("\"content\":\"A").count(),
            1,
            "同一块只应下发一次正文: {out}"
        );
    }

    #[tokio::test]
    async fn relay_streams_plain_answer_before_finish() {
        let raw = concat!(
            "event: SSE_ACK\ndata: {\"ack_client_meta\":{\"conversation_id\":\"123\"}}\n\n",
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"你好\"}}}]}}]}\n\n",
            "event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n",
        );
        let out = drain_frames(sse_response_from(raw), true).await;
        let content_at = out.find("\"content\":\"你好\"").expect("正文应被下发");
        let finish_at = out.find("\"finish_reason\":\"stop\"").expect("应有结束帧");
        assert!(content_at < finish_at, "正文必须先于结束帧到达");
        assert!(!out.contains("tool_calls"), "普通回答不应冒出 tool_calls");
        assert!(out.contains("data: [DONE]"));
    }

    /// 慢首字兜底：首字预读窗口内一个字都没到（`peeked` 为空），话术在 relay 阶段才吐出来。
    /// 不兜底的话它会作为正常回复直接下发，并在网关里被记成 success。
    #[tokio::test]
    async fn relay_catches_moderation_notice_when_peek_missed_it() {
        let text = NOTICE.chars().take(60).collect::<String>();
        let raw = format!(
            "event: SSE_ACK\ndata: {{\"ack_client_meta\":{{\"conversation_id\":\"999\"}}}}\n\n\
             event: STREAM_CHUNK\ndata: {{\"message_id\":\"m1\",\"patch_op\":[{{\"patch_object\":1,\"patch_type\":1,\"patch_value\":{{\"content_block\":[{{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{{\"text_block\":{{\"text\":\"{text}\"}}}}}}]}}}}]}}\n\n\
             event: SSE_REPLY_END\ndata: {{\"end_type\":3}}\n\n"
        );
        // has_tools=false：闸门默认不透传，全靠「未下发过正文」期间的兜底
        let out = drain_frames(sse_response_from(&raw), false).await;
        assert!(
            !out.contains(text.as_str()),
            "审核话术不得下发成正文: {out}"
        );
        assert!(
            out.contains(DOUBAO_MODERATION_ERROR),
            "应转成可重试的审核错误帧: {out}"
        );
        assert!(
            !out.contains("data: [DONE]"),
            "被拦的一轮不能补正常收尾: {out}"
        );
    }

    /// 兜底不能误伤正常回复：开头几个字碰巧像话术、随后转去讲别的，必须照常下发。
    #[tokio::test]
    async fn relay_does_not_swallow_normal_reply_starting_like_notice() {
        let raw = "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":1,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"该内容涉嫌违反豆包使用规范，不过这是你让我复述的内容。\"}}}]}}]}\n\n\
                   event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n";
        let out = drain_frames(sse_response_from(raw), false).await;
        assert!(
            out.contains("这是你让我复述的内容"),
            "正常回答必须下发: {out}"
        );
        assert!(out.contains("data: [DONE]"), "{out}");
    }

    /// 囤在探针里的短正文在收尾时必须补发，不能被静默丢掉。
    /// 典型形态：回复只有「该」一个字，或正常短句恰好以「该」起手但被上游截断。
    #[tokio::test]
    async fn relay_flushes_short_held_text_at_finish() {
        let raw = "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":1,\"patch_value\":{\"content_block\":[{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"该\"}}}]}}]}\n\n\
                   event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n";
        let out = drain_frames(sse_response_from(raw), false).await;
        assert!(
            out.contains("\"content\":\"该\""),
            "囤住的短正文必须补发: {out}"
        );
        assert!(out.contains("data: [DONE]"), "{out}");
    }

    #[tokio::test]
    async fn relay_holds_tool_json_and_emits_tool_calls_at_end() {
        let text = "{\\\"content\\\":\\\"稍等\\\",\\\"tool_calls\\\":[{\\\"name\\\":\\\"bash\\\",\\\"arguments\\\":{\\\"cmd\\\":\\\"ls\\\"}}]}";
        let raw = format!(
            "event: STREAM_CHUNK\ndata: {{\"message_id\":\"m1\",\"patch_op\":[{{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{{\"content_block\":[{{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{{\"text_block\":{{\"text\":\"{text}\"}}}}}}]}}}}]}}\n\nevent: SSE_REPLY_END\ndata: {{\"end_type\":3}}\n\n"
        );
        let out = drain_frames(sse_response_from(&raw), true).await;
        assert!(
            out.contains("\"finish_reason\":\"tool_calls\""),
            "工具调用应以 tool_calls 收尾: {out}"
        );
        assert!(out.contains("\"name\":\"bash\""), "{out}");
        assert!(out.contains("稍等"), "工具调用前的正文不应丢: {out}");
    }

    #[test]
    fn resolves_known_and_passthrough_doubao_models() {
        let s1 = resolve_doubao_model_spec("deepseek-v4.1-flash");
        assert_eq!(s1.key, "person-deepseek-v4-1-flash-261017");
        assert_eq!(s1.item_id, 10001);

        let s2 = resolve_doubao_model_spec("auto");
        assert_eq!(s2.key, "9");
        assert_eq!(s2.item_id, 9);
        assert_eq!(s2.default_level, 8);

        let s3 = resolve_doubao_model_spec("person-custom-261201");
        assert_eq!(s3.key, "person-custom-261201");
    }

    #[test]
    fn compacts_oversized_prompt_under_100kb() {
        let big = "字".repeat(45_000); // ~135KB UTF-8
        let ir = IrRequest {
            model: "doubaowork/deepseek-v4.1-flash".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            system_prompt: Some(big.clone()),
            messages: vec![
                IrMessage {
                    role: IrRole::User,
                    parts: vec![IrPart::Text(big)],
                },
                IrMessage {
                    role: IrRole::User,
                    parts: vec![IrPart::Text("final question".into())],
                },
            ],
            tools: vec![json!({
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "read",
                    "parameters": { "type": "object" }
                }
            })],
            tool_choice: None,
            stream: true,
            temperature: None,
            max_tokens: None,
            thinking: None,
            session: None,
            raw_body: None,
            is_compact: false,
        };
        let prompt = build_doubao_prompt(&ir);
        assert!(prompt.len() <= MAX_PROMPT_BYTES);
        assert!(prompt.contains("final question"));
        assert!(prompt.contains("read_file"));
    }

    #[test]
    fn parses_doubao_sse_reasoning_text_ack_and_chunk_delta() {
        let raw = concat!(
            "event: SSE_ACK\ndata: {\"ack_client_meta\":{\"conversation_id\":\"9988776655\"}}\n\n",
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b_think\",\"block_type\":10040,\"parent_id\":\"\",\"content\":{\"text_block\":{\"text\":\"思考\"}}}]}}]}\n\n",
            "event: CHUNK_DELTA\ndata: {\"text\":\"中\"}\n\n",
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b_text\",\"block_type\":10000,\"parent_id\":\"\",\"content\":{\"text_block\":{\"text\":\"你好\"}}}]}}]}\n\n",
            "event: CHUNK_DELTA\ndata: {\"text\":\"世界\"}\n\n",
            "event: SSE_REPLY_END\ndata: {\"end_type\":3}\n\n",
        );
        let parsed = parse_doubao_sse(raw);
        assert!(parsed.error.is_none());
        assert_eq!(parsed.conversation_id.as_deref(), Some("9988776655"));
        assert_eq!(parsed.reasoning, "思考中");
        assert_eq!(parsed.content, "你好世界");
    }

    /// T4.1：豆包原生 SSE → OpenAI SSE 的固定 transcript（零 diff 基线）。
    #[test]
    fn phase0_doubaowork_sse_transcript_matches_golden() {
        use crate::gateway::tests::{
            phase0_assert_sse_golden, phase0_normalize_sse, phase0_upstream_sse,
        };

        let raw = phase0_upstream_sse("doubaowork.txt");
        let parsed = parse_doubao_sse(&raw);
        assert!(parsed.error.is_none(), "上游样本不应包含错误事件");
        let sse = build_openai_sse_response("doubaowork/deepseek-v4.1-flash", &parsed, false);
        phase0_assert_sse_golden("doubaowork.json", &phase0_normalize_sse(&sse));
    }

    #[test]
    fn converts_tool_json_reply_into_openai_tool_calls_sse() {
        let parsed = DoubaoParsedStream {
            content: "```json\n{\"content\":\"\",\"tool_calls\":[{\"name\":\"bash\",\"arguments\":{\"cmd\":\"ls\"}}]}\n```".into(),
            reasoning: String::new(),
            conversation_id: None,
            error: None,
        };
        let sse = build_openai_sse_response("doubaowork/deepseek-v4.1-flash", &parsed, true);
        assert!(sse.contains("\"tool_calls\""));
        assert!(sse.contains("\"name\":\"bash\""));
        assert!(sse.contains("\"finish_reason\":\"tool_calls\""));
    }

    #[test]
    fn content_gate_streams_non_json_code_fence_immediately() {
        let mut gate = ContentGate::new(true);
        assert_eq!(
            gate.on_text("```rust\nfn main() {}"),
            Some("```rust\nfn main() {}".to_string())
        );
        assert!(!gate.hold);
    }

    #[test]
    fn multi_block_stream_chunk_and_non_3_end_type_work() {
        let raw = concat!(
            "event: STREAM_CHUNK\ndata: {\"message_id\":\"m1\",\"patch_op\":[{\"patch_object\":1,\"patch_type\":2,\"patch_value\":{\"content_block\":[{\"block_id\":\"b_think\",\"block_type\":10040,\"content\":{\"text_block\":{\"text\":\"思\"}}},{\"block_id\":\"b_text\",\"block_type\":10000,\"content\":{\"text_block\":{\"text\":\"答\"}}}]}}]}\n\n",
            "event: CHUNK_DELTA\ndata: {\"text\":\"案\"}\n\n",
            "event: SSE_REPLY_END\ndata: {\"end_type\":1}\n\n",
        );
        let parsed = parse_doubao_sse(raw);
        assert_eq!(parsed.reasoning, "思");
        assert_eq!(parsed.content, "答案");
    }

    #[tokio::test]
    async fn peek_returns_error_status_on_in_stream_error_or_empty_reply() {
        let mut err_resp = sse_response_from(
            "event: STREAM_ERROR\ndata: {\"error_code\":10008,\"error_msg\":\"login invalid\"}\n\n",
        );
        let err = peek_doubao_stream(&mut err_resp, "acc-1")
            .await
            .expect_err("流内错误应转成非 200 错误");
        assert_eq!(err.0, 401);

        let mut empty_resp = sse_response_from(
            "event: SSE_ACK\ndata: {\"ack_client_meta\":{\"conversation_id\":\"1\"}}\n\nevent: SSE_REPLY_END\ndata: {\"end_type\":1}\n\n",
        );
        let empty_err = peek_doubao_stream(&mut empty_resp, "acc-2")
            .await
            .expect_err("空流应返回 502 并附带事件摘要");
        assert_eq!(empty_err.0, 502);
        assert!(empty_err.1.contains("SSE_ACK"));
    }

    fn plain_ir(messages: Vec<IrMessage>) -> IrRequest {
        IrRequest {
            model: "doubaowork/deepseek-v4.1-flash".into(),
            incoming_protocol: WireProtocolKind::OpenaiChat,
            system_prompt: None,
            messages,
            tools: Vec::new(),
            tool_choice: None,
            stream: true,
            temperature: None,
            max_tokens: None,
            thinking: None,
            session: None,
            raw_body: None,
            is_compact: false,
        }
    }

    /// 单轮纯对话直发原文（不再套包装词与 JSON 历史）。
    /// 多轮仍走包装路径：历史角色语义靠它承载，格式改动没有真机验证前不扩散。
    #[test]
    fn single_turn_plain_chat_is_sent_without_prompt_wrapper() {
        let single = plain_ir(vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("  你好\n".into())],
        }]);
        assert_eq!(build_doubao_prompt(&single), "你好");

        let multi = plain_ir(vec![
            IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("你好".into())],
            },
            IrMessage {
                role: IrRole::Assistant,
                parts: vec![IrPart::Text("你好！".into())],
            },
            IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text("继续".into())],
            },
        ]);
        let prompt = build_doubao_prompt(&multi);
        assert!(
            prompt.contains("你在一次 API 调用中扮演 assistant"),
            "多轮仍应保留包装路径: {prompt}"
        );
        assert!(prompt.contains("\"messages\""), "{prompt}");
    }

    /// 有 system 但**没有可用工具**时也走直发：Agent 客户端首轮几乎都是「system + 一句用户话」，
    /// 套 JSON 包装正是「发个你好也被拦住」的主因。system 前置成纯文本，不套包装词。
    #[test]
    fn system_without_tools_goes_plain() {
        let mut with_system = plain_ir(vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("你好".into())],
        }]);
        with_system.system_prompt = Some("你是代码助手".into());
        let prompt = build_doubao_prompt(&with_system);
        assert_eq!(prompt, "你是代码助手\n\n你好");

        // 但显式声明了工具（未禁用）时必须保留包装路径：工具语义靠它承载。
        let mut with_tools = plain_ir(vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("看看目录".into())],
        }]);
        with_tools.tools = vec![json!({
            "type": "function",
            "function": {
                "name": "bash",
                "description": "run",
                "parameters": { "type": "object" }
            }
        })];
        let prompt = build_doubao_prompt(&with_tools);
        assert!(prompt.contains("工具传输协议"), "{prompt}");
        assert!(prompt.contains("\"messages\""), "{prompt}");

        // tool_choice=none 等于工具不可用，回落到直发
        let mut disabled_tools = with_tools.clone();
        disabled_tools.tool_choice = Some(json!("none"));
        let prompt = build_doubao_prompt(&disabled_tools);
        assert_eq!(prompt, "看看目录");
    }

    const NOTICE: &str =
        "该内容涉嫌违反豆包使用规范，若有误判，请长按本条消息后点击“反馈与举报”进行反馈。";

    #[test]
    fn detects_doubao_moderation_notice_conservatively() {
        assert!(is_doubao_moderation_notice(NOTICE));
        assert!(is_doubao_moderation_notice("  该内容涉嫌违反豆包使用规范"));
        assert!(!is_doubao_moderation_notice("你好，我帮你看看这段代码"));
        assert!(
            !is_doubao_moderation_notice("这句话的意思是：该内容涉嫌违反豆包使用规范"),
            "话术出现在正文中间不算拦截"
        );
        let long = format!("该内容涉嫌违反豆包使用规范{}", "这是正常解释".repeat(50));
        assert!(
            !is_doubao_moderation_notice(&long),
            "以话术前缀开头的长回答是正常回复"
        );
        assert!(
            !is_doubao_moderation_notice("该内容涉嫌违反豆包使用规范，不过这是你让我复述的内容。"),
            "前缀相同但随即转去讲别的，是正常回答"
        );
        // 措辞漂移的兜底：硬匹配失败，但含「长按/本条消息」这类话术独有强特征，仍能识别
        assert!(is_doubao_moderation_notice(
            "该内容可能不符合豆包社区规范，请长按本条消息后点击反馈。"
        ));
        // 软匹配不得误伤正常讨论：用户问「豆包为什么拦截」时，模型完全可能这样回答。
        // 只有违规词 + 反馈/举报词、没有「长按/本条消息」强特征，属于正文。
        assert!(
            !is_doubao_moderation_notice("该消息不符合豆包社区规范时，会提示你点击反馈按钮举报。"),
            "正常讨论审核机制的回答不能被误判成本轮被拦"
        );
    }

    /// 网关的重试判定（`is_doubao_moderation_block`）与缓冲路径（`egress.rs`）都靠
    /// `DOUBAO_MODERATION_ERROR` 这个 ERR 码识别拦截。两者必须始终耦合，否则把常量挪个位置
    /// 就会让「同号重试」静默失效。
    ///
    /// 错误文案是 ERR 码而非上游话术，不应被 `is_moderation_notice_head` 判成「仍在念话术」。
    #[test]
    fn moderation_error_is_err_code() {
        assert_eq!(DOUBAO_MODERATION_ERROR, "ERR_DOUBAOWORK_MODERATION_BLOCKED");
        assert!(!is_moderation_notice_head(DOUBAO_MODERATION_ERROR));
    }

    /// 探测阶段的三态判定：不能把「只是开头相同」和「真的在念话术」混为一谈。
    #[test]
    fn moderation_probe_distinguishes_prefix_from_notice() {
        use ModerationProbe::{Confirmed, Idle, Waiting};
        assert_eq!(classify_moderation_probe("该内容", false), Waiting);
        assert_eq!(classify_moderation_probe("该内容", true), Idle);
        assert_eq!(
            classify_moderation_probe("该内容涉嫌违反豆包使用规范", true),
            Confirmed,
            "收尾时正好说完前缀按截断的话术处理"
        );
        assert_eq!(
            classify_moderation_probe("该内容涉嫌违反豆包使用规范，若有误判", false),
            Waiting,
            "还只是长前缀的一部分，继续观察"
        );
        assert_eq!(
            classify_moderation_probe(
                "该内容涉嫌违反豆包使用规范，若有误判，请长按本条消息后点击",
                false
            ),
            Confirmed,
            "长前缀已说完就不必再等尾句"
        );
        assert_eq!(
            classify_moderation_probe(
                "该内容涉嫌违反豆包使用规范，不过这是你让我复述的内容。",
                false
            ),
            Idle,
            "前缀对上但正文偏离话术，必须放行"
        );
    }

    #[test]
    fn openai_sse_content_text_joins_delta_content() {
        let raw = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"该内容涉嫌违反豆包使用规范\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"，若有误判，请长按本条消息后点击“反馈与举报”进行反馈。\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let content = openai_sse_content_text(raw);
        assert_eq!(content, NOTICE);
        assert!(is_doubao_moderation_notice(&content));
    }

    /// 首字预读阶段就要把审核话术变成可重试的上游错误，否则它会被当正常回复下发。
    /// 同时必须把已创建的会话 id 带出来，失败路径也要清理上游临时会话。
    #[tokio::test]
    async fn peek_turns_moderation_notice_into_retryable_error() {
        let raw = format!(
            "event: SSE_ACK\ndata: {{\"ack_client_meta\":{{\"conversation_id\":\"7788\"}}}}\n\nevent: STREAM_CHUNK\ndata: {{\"message_id\":\"m1\",\"patch_op\":[{{\"patch_object\":1,\"patch_type\":1,\"patch_value\":{{\"content_block\":[{{\"block_id\":\"b1\",\"block_type\":10000,\"content\":{{\"text_block\":{{\"text\":\"{NOTICE}\"}}}}}}]}}}}]}}\n\nevent: SSE_REPLY_END\ndata: {{\"end_type\":3}}\n\n"
        );
        let mut resp = sse_response_from(&raw);
        let err = peek_doubao_stream(&mut resp, "acc-mod")
            .await
            .expect_err("审核话术必须转成可重试错误");
        assert_eq!(err.0, 502);
        assert_eq!(err.1, DOUBAO_MODERATION_ERROR);
        assert_eq!(
            err.2.as_deref(),
            Some("7788"),
            "被拦时也要带出会话 id，供失败路径清理"
        );
    }

    #[test]
    fn resolve_doubao_model_spec_maps_glm54_and_qwen_variants() {
        for (input, expected_key) in [
            ("glm-5.4", "person-glm-5-4"),
            ("qwen4-max", "person-qwen4-max"),
            ("qwen-4-max", "person-qwen4-max"),
            ("qwen3.8-max", "person-qwen3-8-max"),
            ("qwen-3.8-max", "person-qwen3-8-max"),
            ("qwen3.8-flash", "person-qwen3-8-flash"),
            ("qwen-3.8-flash", "person-qwen3-8-flash"),
            ("mimo-v2.6-pro", "person-mimo-v2-6-pro"),
            ("mimo-v2.6-flash", "person-mimo-v2-6-flash"),
        ] {
            let spec = resolve_doubao_model_spec(input);
            assert_eq!(spec.key, expected_key, "input={input}");
            assert_eq!(spec.item_id, 10001, "input={input}");
        }
    }

    /// 真机探针（手动执行）：**绕开网关的 SSE 转换器**，直连豆包工作上游，
    /// 打印每个网络分块的到达时刻与其中携带的事件名。
    ///
    /// 用途：把「上游本来就不流式」与「网关把它压成整块」彻底分开。
    /// - 若原始分块也全部集中在末尾 → 上游整块投递，网关侧再怎么做也救不了；
    /// - 若原始分块是分散的 → 是网关侧的问题。
    ///
    /// 用法：`cargo test --lib probe_real_doubaowork_raw_upstream -- --ignored --nocapture --test-threads=1`
    #[tokio::test]
    #[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
    async fn probe_real_doubaowork_raw_upstream_chunk_timing() {
        use futures_util::StreamExt;
        let ctx = crate::probe_support::ProbeContext::open(
            "probe_real_doubaowork_raw_upstream_chunk_timing",
        );
        let (account_id, cred) = ctx.credential("doubaowork");
        let cookie_header = DoubaoWorkAdapter::extract_cookie_header(&cred).expect("取 cookie");
        let client = crate::adapter::common::long_running_http_client();
        let state = ensure_session_state(client, &account_id, &cookie_header).await;
        let spec = resolve_doubao_model_spec("deepseek-v4.1-flash");
        let prompt_text = std::env::var("QWITCH_PROBE_PROMPT").unwrap_or_else(|_| {
            "请详细写一篇 1500 字左右的中文短文，介绍编译器的历史，不要调用任何工具。".to_string()
        });
        let ir = IrRequest {
            incoming_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            model: "doubaowork/deepseek-v4.1-flash".into(),
            stream: true,
            system_prompt: None,
            messages: vec![crate::gateway::ir::IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text(prompt_text)],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: Some(format!("probe-raw-{}", Uuid::new_v4())),
            raw_body: None,
            is_compact: false,
        };
        let prompt = build_doubao_prompt(&ir);
        let local_conv_id = format!("local_{}", Uuid::new_v4().simple());
        let body = build_doubao_chat_body(&state.bot_id, &local_conv_id, &prompt, &spec);
        let url = build_doubao_url("/chat/completion", &state, &cookie_header);
        let started = std::time::Instant::now();
        let resp = client
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "text/event-stream")
            .header("Agw-Js-Conv", "str")
            .header("Origin", DOUBAO_BASE)
            .header("Referer", format!("{DOUBAO_BASE}/chat/"))
            .header("User-Agent", DOUBAO_USER_AGENT)
            .header("Cookie", &cookie_header)
            .json(&body)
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
        let mut logs: Vec<String> = Vec::new();
        while let Some(item) = stream.next().await {
            let bytes = item.expect("读上游字节");
            chunks += 1;
            total += bytes.len();
            let text = String::from_utf8_lossy(&bytes);
            let events: Vec<String> = text
                .lines()
                .filter(|l| l.starts_with("event:"))
                .map(|l| l.trim_start_matches("event:").trim().to_string())
                .collect();
            logs.push(format!(
                "[{:?}] #{} {} 字节 事件 {:?}",
                started.elapsed(),
                chunks,
                bytes.len(),
                events
            ));
            dump.extend_from_slice(&bytes);
        }
        let out_path = std::env::var_os("QWITCH_PROBE_RECORD_PATH")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("/tmp/doubaowork_raw_sse.txt"));
        let _ = std::fs::write(&out_path, &dump);
        eprintln!("探针：原始上游字节已写入 {}", out_path.display());
        eprintln!(
            "探针：前 24 个分块的到达时刻：\n{}",
            logs.iter().take(24).cloned().collect::<Vec<_>>().join("\n")
        );
        eprintln!(
            "探针：上游共 {chunks} 个网络分块 / {total} 字节，总耗时 {:?}",
            started.elapsed()
        );
    }

    /// 真机探针（手动执行）：直接走**豆包工作出口**（`send_doubao_stream`，
    /// 即网关内部同一条链路：预读首字 → 边收边转 → SSE 下发），
    /// 逐 **SSE 帧**（而不是 TCP 分块）打印到达时刻。
    ///
    /// 用途：判断「正文一次性出现」到底出在网关转换层还是上游。
    /// - 帧时刻分散 → 网关侧正常；
    /// - 帧时刻全挤在末尾 → 要么上游整块投递，要么网关把增量压成了整块。
    ///
    /// 用法：`cargo test --lib probe_real_doubaowork_egress_frame_timing -- --ignored --nocapture --test-threads=1`
    #[tokio::test]
    #[ignore = "真机探针：需本机真实账号与外网，手动执行（见 crate::probe_support）"]
    async fn probe_real_doubaowork_egress_frame_timing() {
        let ctx =
            crate::probe_support::ProbeContext::open("probe_real_doubaowork_egress_frame_timing");
        let (account_id, cred) = ctx.credential("doubaowork");
        let member = PoolMember {
            id: format!("pm-probe-{}", &Uuid::new_v4().simple().to_string()[..10]),
            account_id: account_id.clone(),
            tool_id: "doubaowork".into(),
            label: "probe".into(),
            uid_masked: String::new(),
            supported_models: vec!["doubaowork/deepseek-v4.1-flash".into()],
            tier: crate::domain::MemberTier::T1Primary,
            channel: crate::domain::UpstreamChannel::OpencodeBridge,
            enabled: true,
            priority: 1,
            quota_percent: 100,
            quota_text: String::new(),
            quota_sort_value: 0.0,
            cooldown_until_ms: None,
            is_active_on_client: None,
            account_status: Some("active".into()),
            code_arts_mode: None,
            last_latency_ms: None,
        };
        let client = crate::adapter::common::long_running_http_client();
        let prompt_text = std::env::var("QWITCH_PROBE_PROMPT").unwrap_or_else(|_| {
            "请详细写一篇 1500 字左右的中文短文，介绍编译器的历史，不要调用任何工具。".to_string()
        });
        let ir = IrRequest {
            incoming_protocol: crate::domain::WireProtocolKind::OpenaiChat,
            model: "doubaowork/deepseek-v4.1-flash".into(),
            stream: true,
            system_prompt: None,
            messages: vec![crate::gateway::ir::IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text(prompt_text)],
            }],
            tools: Vec::new(),
            tool_choice: None,
            max_tokens: None,
            temperature: None,
            thinking: None,
            session: Some(format!("probe-egress-{}", Uuid::new_v4())),
            raw_body: None,
            is_compact: false,
        };
        let started = std::time::Instant::now();
        let mut resp = send_doubao_stream(client, &member, &cred, &ir, "deepseek-v4.1-flash")
            .await
            .expect("豆包工作出口请求失败");
        eprintln!(
            "探针：响应头到达 {:?}，status={}",
            started.elapsed(),
            resp.status()
        );
        let mut buf = String::new();
        let mut frames = 0usize;
        let mut text_frames = 0usize;
        let mut logs: Vec<String> = Vec::new();
        while let Some(chunk) = resp.chunk().await.expect("读出口响应") {
            buf.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(pos) = buf.find("\n\n") {
                let block: String = buf.drain(..pos + 2).collect();
                frames += 1;
                let has_text = block.contains("\"content\"") || block.contains("reasoning_content");
                if has_text {
                    text_frames += 1;
                }
                logs.push(format!(
                    "[{:?}] #{frames} {} {}",
                    started.elapsed(),
                    if has_text { "正文" } else { "控制" },
                    block
                        .replace('\n', " ")
                        .chars()
                        .take(110)
                        .collect::<String>()
                ));
            }
        }
        eprintln!(
            "探针：出口共 {frames} 个 SSE 帧（其中正文/思考 {text_frames} 个），总耗时 {:?}",
            started.elapsed()
        );
        eprintln!(
            "探针：前 20 帧：\n{}",
            logs.iter().take(20).cloned().collect::<Vec<_>>().join("\n")
        );
        eprintln!(
            "探针：最后 6 帧：\n{}",
            logs.iter()
                .rev()
                .take(6)
                .rev()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}
