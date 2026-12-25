use std::cell::RefCell;

use serde_json::{json, Value};

use crate::domain::WireProtocolKind;
use crate::plugins::manifest::EgressConstraints;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IrRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone)]
pub enum IrPart {
    Text(String),
    Image {
        media_type: String,
        data_base64: Option<String>,
        url: Option<String>,
    },
    Thinking {
        text: String,
        signature: Option<String>,
        sealed_by: Option<WireProtocolKind>,
    },
    ToolCall {
        id: String,
        name: String,
        args_json: String,
    },
    ToolResult {
        call_id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone)]
pub struct IrMessage {
    pub role: IrRole,
    pub parts: Vec<IrPart>,
}

/// 归一化后的思考强度档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

impl ReasoningEffort {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "x_high" => Some(Self::XHigh),
            "max" | "ultra" => Some(Self::Max),
            _ => None,
        }
    }

    pub fn as_openai(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            // OpenAI Responses 与 Chat 协议最高只接受 xhigh，下发 "max" 会触发 HTTP 400。
            // Anthropic（to_budget）与 Trae/豆包有各自映射，仍保留完整 Max 语义。
            Self::XHigh | Self::Max => "xhigh",
        }
    }

    /// 转成 Anthropic `thinking.budget_tokens` 的初始预算。
    pub fn to_budget(self) -> u64 {
        match self {
            Self::Minimal => 1024,
            Self::Low => 2048,
            Self::Medium => 8192,
            Self::High => 16384,
            Self::XHigh => 32768,
            Self::Max => 65536,
        }
    }

    pub fn from_budget(budget: u64) -> Self {
        if budget <= 2048 {
            Self::Low
        } else if budget <= 8192 {
            Self::Medium
        } else if budget <= 16384 {
            Self::High
        } else if budget <= 32768 {
            Self::XHigh
        } else {
            Self::Max
        }
    }
}

/// 客户端请求的思考模式。
///
/// `Option<ThinkingMode>` 的 `None` 与 `Off` 语义不同：
/// - `None`：客户端没有表达，网关不得改变上游现有默认行为；
/// - `Off`：客户端显式要求关闭，按各上游能力尽量表达。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingMode {
    Off,
    /// 交给上游自行决定（Anthropic `adaptive` / 只开不设预算）。
    Auto,
    Effort(ReasoningEffort),
    /// Anthropic 原生 `budget_tokens`。
    Budget(u64),
}

impl ThinkingMode {
    pub fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// 用于路由 trace 与日志的人类可读标签。
    pub fn label(self) -> String {
        match self {
            Self::Off => "off".to_string(),
            Self::Auto => "auto".to_string(),
            Self::Effort(effort) => effort.as_openai().to_string(),
            Self::Budget(budget) => format!("budget:{budget}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct IrRequest {
    pub incoming_protocol: WireProtocolKind,
    pub model: String,
    pub stream: bool,
    pub system_prompt: Option<String>,
    pub messages: Vec<IrMessage>,
    pub tools: Vec<Value>,
    /// 原始 `tool_choice`（协议相关）；跨协议时由上游构造器翻译。
    pub tool_choice: Option<Value>,
    pub max_tokens: Option<u64>,
    pub temperature: Option<f64>,
    /// 客户端显式指定的思考模式；`None` 表示未指定。
    pub thinking: Option<ThinkingMode>,
    /// 会话/对话标识（网关从 `x-conversation-id` / `x-session-id` 解析）。
    ///
    /// Trae 的 `session_id` 需要**同一对话的多轮请求保持一致**：Trae 按请求携带的 session
    /// 计数会话，一次用户发送里跨多步（回传 tool 结果、重试、另一函数作答）算同一会话。
    /// 若每轮换新 session，Trae 会把每轮当成全新对话、丢失上下文，多轮工具任务会退化成
    /// 「回个短句、不干活」。其它上游可忽略此字段。
    pub session: Option<String>,
    /// 原始请求 JSON（仅来自网关 HTTP 入口解析时携带），用于同协议最小改写透传，
    /// 避免经 IR 重组丢失 `previous_response_id`、`cache_control`、`apply_patch`、
    /// `web_search`、`response_format`、`strict` 等高级协议语义。
    pub raw_body: Option<Value>,
    /// 是否为 `/v1/responses/compact` 紧凑化请求。
    pub is_compact: bool,
}

impl IrRequest {
    pub fn has_images(&self) -> bool {
        self.messages
            .iter()
            .any(|m| m.parts.iter().any(|p| matches!(p, IrPart::Image { .. })))
    }
}

#[derive(Debug, Clone, Default)]
pub struct IrUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub measured: bool,
    /// 上游用量载荷里是否真的出现了缓存分项字段（值可以为 0）。
    ///
    /// 用来区分「实测 0% 命中」与「上游根本没报缓存明细」：Trae 等上游只返回
    /// prompt/completion 时，把 0 当成真实命中率会误报低命中告警。
    pub cache_reported: bool,
    /// 上游明确表示「本厂商不统计提示缓存」（`magpie_cache_unknown`），
    /// 该请求的缓存读 0 不是未命中，应从命中率分母中剔除。
    pub cache_unknown: bool,
}

/// 从任意上游 JSON 载荷提取并按协议归一化为互斥用量分量：
/// - Anthropic：`input_tokens` 不含缓存，保留原值 + `cache_read_input_tokens` + `cache_creation_input_tokens`
/// - OpenAI Chat / Responses：`prompt_tokens` / `input_tokens` 已包含 `cached_tokens`，执行 `saturating_sub(cache_read)` 去重
pub(crate) fn extract_usage_from_value(v: &Value, protocol: WireProtocolKind) -> Option<IrUsage> {
    let usage_obj = match protocol {
        WireProtocolKind::AnthropicMessages => {
            v.pointer("/message/usage").or_else(|| v.pointer("/usage"))
        }
        WireProtocolKind::OpenaiResponses => {
            v.pointer("/response/usage").or_else(|| v.pointer("/usage"))
        }
        _ => v.pointer("/usage"),
    }?;
    if !usage_obj.is_object() {
        return None;
    }
    let num = |ptr: &str| usage_obj.pointer(ptr).and_then(Value::as_u64).unwrap_or(0);
    let present = |ptr: &str| usage_obj.pointer(ptr).and_then(Value::as_u64).is_some();
    let cache_reported = present("/cache_read_input_tokens")
        || present("/cache_creation_input_tokens")
        || present("/input_tokens_details/cached_tokens")
        || present("/prompt_tokens_details/cached_tokens")
        || present("/prompt_cache_hit_tokens");
    let cache_unknown = usage_obj
        .get("magpie_cache_unknown")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let (input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens) =
        match protocol {
            WireProtocolKind::AnthropicMessages => {
                let inp = num("/input_tokens").max(num("/prompt_tokens"));
                let outp = num("/output_tokens").max(num("/completion_tokens"));
                let cr =
                    num("/cache_read_input_tokens").max(num("/input_tokens_details/cached_tokens"));
                let cw = num("/cache_creation_input_tokens");
                let reas = num("/output_tokens_details/reasoning_tokens");
                (inp, outp, cr, cw, reas)
            }
            WireProtocolKind::OpenaiResponses => {
                let raw_in = num("/input_tokens").max(num("/prompt_tokens"));
                let outp = num("/output_tokens").max(num("/completion_tokens"));
                let cr = num("/input_tokens_details/cached_tokens")
                    .max(num("/prompt_tokens_details/cached_tokens"))
                    .max(num("/cache_read_input_tokens"));
                let cw = num("/cache_creation_input_tokens");
                let reas = num("/output_tokens_details/reasoning_tokens")
                    .max(num("/completion_tokens_details/reasoning_tokens"));
                (raw_in.saturating_sub(cr), outp, cr, cw, reas)
            }
            _ => {
                let raw_in = num("/prompt_tokens").max(num("/input_tokens"));
                let outp = num("/completion_tokens").max(num("/output_tokens"));
                let cr = num("/prompt_tokens_details/cached_tokens")
                    .max(num("/input_tokens_details/cached_tokens"))
                    .max(num("/prompt_cache_hit_tokens"))
                    .max(num("/cache_read_input_tokens"));
                let cw = num("/cache_creation_input_tokens");
                let reas = num("/completion_tokens_details/reasoning_tokens")
                    .max(num("/output_tokens_details/reasoning_tokens"));
                (raw_in.saturating_sub(cr), outp, cr, cw, reas)
            }
        };

    if input_tokens == 0
        && output_tokens == 0
        && cache_read_tokens == 0
        && cache_write_tokens == 0
        && reasoning_tokens == 0
    {
        return None;
    }

    Some(IrUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        reasoning_tokens,
        measured: true,
        cache_reported,
        cache_unknown,
    })
}

/// 根据响应 JSON 载荷特征自动判别协议后再提取用量，避免将 Anthropic 的
/// `input_tokens` 误按 OpenAI 口径扣除 `cache_read` 或漏掉 Responses 的 `/response/usage`。
pub(crate) fn extract_usage_auto(v: &Value) -> Option<IrUsage> {
    let is_responses = v.pointer("/response/usage").is_some()
        || v.get("object").and_then(Value::as_str) == Some("response");
    let is_anthropic = v.pointer("/message/usage").is_some()
        || v.get("type").and_then(Value::as_str) == Some("message")
        || v.pointer("/usage/cache_creation_input_tokens").is_some()
        || (!is_responses
            && v.pointer("/usage/input_tokens").is_some()
            && v.pointer("/usage/prompt_tokens").is_none());

    let protocol = if is_anthropic {
        WireProtocolKind::AnthropicMessages
    } else if is_responses {
        WireProtocolKind::OpenaiResponses
    } else {
        WireProtocolKind::OpenaiChat
    };

    extract_usage_from_value(v, protocol)
}

#[derive(Debug, Clone)]
pub struct IrResponse {
    pub id: String,
    pub model: String,
    pub text: String,
    pub thinking: Option<String>,
    pub tool_calls: Vec<(String, String, String)>,
    pub finish_reason: String,
    pub usage: IrUsage,
}

pub fn normalize_tool_call_id(id: &str) -> String {
    if id.len() <= 40 {
        return id.to_string();
    }
    let mut hash: u64 = 14695981039346656037;
    for b in id.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    format!("call_{hash:016x}")
}

/// 将任意来源的结束原因映射为 Anthropic `stop_reason`。
fn map_finish_to_anthropic_stop(finish: &str, has_tools: bool) -> &'static str {
    // 上游因 max_tokens 截断时，哪怕已经吐出部分工具调用，也必须如实报 max_tokens，
    // 否则客户端会把半截调用当完整工具调用去执行。
    if matches!(finish, "length" | "max_tokens") {
        return "max_tokens";
    }
    if matches!(finish, "content_filter" | "refusal") {
        return "refusal";
    }
    if has_tools {
        return "tool_use";
    }
    match finish {
        "tool_calls" | "tool_use" => "tool_use",
        "length" | "max_tokens" => "max_tokens",
        _ => "end_turn",
    }
}

/// 将任意来源的结束原因映射为 OpenAI `finish_reason`。
fn map_stop_to_openai_finish(stop: &str) -> &'static str {
    match stop {
        "tool_calls" | "tool_use" => "tool_calls",
        "length" | "max_tokens" => "length",
        "content_filter" | "refusal" => "content_filter",
        _ => "stop",
    }
}

/// 工具参数 JSON 解析失败记录：供路由轨迹与响应头向排障侧暴露。
#[derive(Debug, Clone)]
pub(crate) struct ToolArgParseFailure {
    pub(crate) tool_name: String,
}

thread_local! {
    static TOOL_ARG_PARSE_FAILURES: RefCell<Option<Vec<ToolArgParseFailure>>> =
        const { RefCell::new(None) };
}

fn record_tool_arg_parse_failure(failure: ToolArgParseFailure) {
    TOOL_ARG_PARSE_FAILURES.with(|sink| {
        if let Some(list) = sink.borrow_mut().as_mut() {
            list.push(failure);
        }
    });
}

/// 在同步转换期间收集工具参数解析失败；转换结束后返回结果与失败列表。
/// 未处于收集区间时只写运行日志，不保留状态，避免跨请求串扰。
pub(crate) fn collect_tool_arg_parse_failures<T>(
    f: impl FnOnce() -> T,
) -> (T, Vec<ToolArgParseFailure>) {
    let prev = TOOL_ARG_PARSE_FAILURES.with(|sink| sink.borrow_mut().replace(Vec::new()));
    let out = f();
    let failures = TOOL_ARG_PARSE_FAILURES
        .with(|sink| sink.borrow_mut().take())
        .unwrap_or_default();
    TOOL_ARG_PARSE_FAILURES.with(|sink| *sink.borrow_mut() = prev);
    (out, failures)
}

/// 把工具参数 JSON 字符串解析为对象；解析失败时退回 `{}` 并留日志。
///
/// 解析失败不能静默：退回 `{}` 后客户端会以为模型「要空参数」，与真实情况
/// （参数截断 / 非法 JSON）完全分不清。这里同时写运行日志（落盘 + 脱敏）并
/// 记录到当前收集器，由路由层补进轨迹明细与响应头；协议体仍保持 `{}` 不破坏兼容。
fn parse_tool_arguments(input: &str, tool_name: &str) -> Value {
    match serde_json::from_str(input) {
        Ok(v) => v,
        Err(e) => {
            let raw_preview: String = input.chars().take(200).collect();
            crate::runtime_log::warn(
                "gateway",
                &format!("ERR_GATEWAY_TOOL_ARGS_INVALID|{tool_name}: {e}; raw={raw_preview}"),
            );
            record_tool_arg_parse_failure(ToolArgParseFailure {
                tool_name: tool_name.to_string(),
            });
            json!({})
        }
    }
}

fn parse_thinking_mode_str(raw: &str) -> Option<ThinkingMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "none" | "off" | "disabled" | "false" => Some(ThinkingMode::Off),
        "auto" | "adaptive" | "enabled" | "on" | "true" => Some(ThinkingMode::Auto),
        other => ReasoningEffort::parse(other).map(ThinkingMode::Effort),
    }
}

/// OpenAI Chat 兼容协议里的思考表达：`reasoning_effort`、`thinking`、`enable_thinking`。
fn parse_chat_thinking(body: &Value) -> Option<ThinkingMode> {
    if let Some(raw) = body.get("reasoning_effort").and_then(Value::as_str) {
        if let Some(mode) = parse_thinking_mode_str(raw) {
            return Some(mode);
        }
    }
    if let Some(thinking) = body.get("thinking") {
        if let Some(raw) = thinking.as_str() {
            if let Some(mode) = parse_thinking_mode_str(raw) {
                return Some(mode);
            }
        } else if let Some(obj) = thinking.as_object() {
            if let Some(raw) = obj.get("type").and_then(Value::as_str) {
                if let Some(mode) = parse_thinking_mode_str(raw) {
                    if mode == ThinkingMode::Off {
                        return Some(ThinkingMode::Off);
                    }
                    if let Some(budget) = obj
                        .get("budget_tokens")
                        .and_then(Value::as_u64)
                        .filter(|b| *b > 0)
                    {
                        return Some(ThinkingMode::Budget(budget));
                    }
                    return Some(mode);
                }
            }
            if let Some(budget) = obj.get("budget_tokens").and_then(Value::as_u64) {
                return Some(if budget > 0 {
                    ThinkingMode::Budget(budget)
                } else {
                    ThinkingMode::Off
                });
            }
        } else if let Some(enabled) = thinking.as_bool() {
            return Some(if enabled {
                ThinkingMode::Auto
            } else {
                ThinkingMode::Off
            });
        }
    }
    body.get("enable_thinking")
        .and_then(Value::as_bool)
        .map(|enabled| {
            if enabled {
                ThinkingMode::Auto
            } else {
                ThinkingMode::Off
            }
        })
}

/// Anthropic Messages 的 `thinking` 对象，以及新版 `output_config.effort`。
fn parse_anthropic_thinking(body: &Value) -> Option<ThinkingMode> {
    if let Some(thinking) = body.get("thinking") {
        if let Some(obj) = thinking.as_object() {
            let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
            if kind.eq_ignore_ascii_case("disabled") {
                return Some(ThinkingMode::Off);
            }
            if kind.eq_ignore_ascii_case("enabled") {
                if let Some(budget) = obj.get("budget_tokens").and_then(Value::as_u64) {
                    if budget > 0 {
                        return Some(ThinkingMode::Budget(budget));
                    }
                }
                return Some(ThinkingMode::Auto);
            }
            if kind.eq_ignore_ascii_case("adaptive") {
                return Some(ThinkingMode::Auto);
            }
        } else if let Some(raw) = thinking.as_str() {
            if let Some(mode) = parse_thinking_mode_str(raw) {
                return Some(mode);
            }
        }
    }
    if let Some(raw) = body
        .pointer("/output_config/effort")
        .and_then(Value::as_str)
    {
        return parse_thinking_mode_str(raw);
    }
    None
}

/// OpenAI Responses 的 `reasoning.effort`。
fn parse_responses_thinking(body: &Value) -> Option<ThinkingMode> {
    let reasoning = body.get("reasoning")?;
    if let Some(raw) = reasoning.get("effort").and_then(Value::as_str) {
        return parse_thinking_mode_str(raw);
    }
    if reasoning.get("enabled").and_then(Value::as_bool) == Some(false) {
        return Some(ThinkingMode::Off);
    }
    if reasoning.is_object() {
        return Some(ThinkingMode::Auto);
    }
    None
}

pub fn parse_openai_chat_request(body: &Value) -> Result<IrRequest, String> {
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "ERR_GATEWAY_MISSING_MODEL_FIELD".to_string())?
        .to_string();
    let stream = body
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_tokens = body
        .get("max_tokens")
        .or_else(|| body.get("max_completion_tokens"))
        .and_then(|v| v.as_u64());
    let temperature = body.get("temperature").and_then(|v| v.as_f64());
    let tools = body
        .get("tools")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let tool_choice = body.get("tool_choice").cloned();

    let mut system_parts = Vec::new();
    let mut messages = Vec::new();
    if let Some(arr) = body.get("messages").and_then(|v| v.as_array()) {
        for msg in arr {
            let role_str = msg.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            let text = extract_text_from_value(msg.get("content"));
            match role_str {
                "system" | "developer" => {
                    if !text.is_empty() {
                        system_parts.push(text);
                    }
                }
                "tool" => {
                    let call_id = normalize_tool_call_id(
                        msg.get("tool_call_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("call_0"),
                    );
                    messages.push(IrMessage {
                        role: IrRole::Tool,
                        parts: vec![IrPart::ToolResult {
                            call_id,
                            content: text,
                            is_error: false,
                        }],
                    });
                }
                "assistant" => {
                    let mut parts = Vec::new();
                    if let Some(r) = msg
                        .get("reasoning_content")
                        .or_else(|| msg.get("reasoning"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        parts.push(IrPart::Thinking {
                            text: r.to_string(),
                            signature: None,
                            sealed_by: Some(WireProtocolKind::OpenaiChat),
                        });
                    }
                    if !text.is_empty() {
                        parts.push(IrPart::Text(text));
                    }
                    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                        for tc in tcs {
                            let id = normalize_tool_call_id(
                                tc.get("id").and_then(|v| v.as_str()).unwrap_or("call_0"),
                            );
                            let name = tc
                                .pointer("/function/name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool")
                                .to_string();
                            let args_json = super::tool_arguments_to_string(
                                tc.pointer("/function/arguments"),
                                "{}",
                            );
                            parts.push(IrPart::ToolCall {
                                id,
                                name,
                                args_json,
                            });
                        }
                    }
                    messages.push(IrMessage {
                        role: IrRole::Assistant,
                        parts,
                    });
                }
                _ => {
                    let mut parts = Vec::new();
                    if let Some(Value::Array(blocks)) = msg.get("content") {
                        for b in blocks {
                            match b.get("type").and_then(|v| v.as_str()) {
                                Some("text") => {
                                    if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                                        if !t.is_empty() {
                                            parts.push(IrPart::Text(t.to_string()));
                                        }
                                    }
                                }
                                Some("image_url") => {
                                    if let Some(img) = parse_image_url_part(b.get("image_url")) {
                                        parts.push(img);
                                    }
                                }
                                _ => {}
                            }
                        }
                    } else {
                        parts.push(IrPart::Text(text));
                    }
                    messages.push(IrMessage {
                        role: IrRole::User,
                        parts,
                    });
                }
            }
        }
    }

    Ok(IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiChat,
        model,
        stream,
        system_prompt: (!system_parts.is_empty()).then(|| system_parts.join("\n\n")),
        messages,
        tools,
        tool_choice,
        max_tokens,
        temperature,
        thinking: parse_chat_thinking(body),
        session: None,
        raw_body: Some(body.clone()),
        is_compact: false,
    })
}

pub fn parse_anthropic_messages_request(body: &Value) -> Result<IrRequest, String> {
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "ERR_GATEWAY_MISSING_MODEL_FIELD".to_string())?
        .to_string();
    let stream = body
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_tokens = body.get("max_tokens").and_then(|v| v.as_u64());
    let temperature = body.get("temperature").and_then(|v| v.as_f64());
    let system_prompt = body.get("system").map(|s| extract_text_from_value(Some(s)));
    let tools = body
        .get("tools")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let tool_choice = body.get("tool_choice").cloned();

    let mut messages = Vec::new();
    if let Some(arr) = body.get("messages").and_then(|v| v.as_array()) {
        for msg in arr {
            let role = match msg.get("role").and_then(|v| v.as_str()).unwrap_or("user") {
                "assistant" => IrRole::Assistant,
                _ => IrRole::User,
            };
            let mut parts = Vec::new();
            match msg.get("content") {
                Some(Value::String(s)) => parts.push(IrPart::Text(s.clone())),
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        let btype = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        match btype {
                            "text" => {
                                if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                                    parts.push(IrPart::Text(t.to_string()));
                                }
                            }
                            "image" => {
                                if let Some(src) = b.get("source") {
                                    let stype =
                                        src.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                    let media_type = src
                                        .get("media_type")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("image/png")
                                        .to_string();
                                    if stype == "base64" {
                                        if let Some(data) = src.get("data").and_then(|v| v.as_str())
                                        {
                                            parts.push(IrPart::Image {
                                                media_type,
                                                data_base64: Some(data.to_string()),
                                                url: None,
                                            });
                                        }
                                    } else if stype == "url" {
                                        if let Some(url) = src.get("url").and_then(|v| v.as_str()) {
                                            parts.push(IrPart::Image {
                                                media_type,
                                                data_base64: None,
                                                url: Some(url.to_string()),
                                            });
                                        }
                                    }
                                }
                            }
                            "thinking" => {
                                let text = b
                                    .get("thinking")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string();
                                let sig = b
                                    .get("signature")
                                    .and_then(|v| v.as_str())
                                    .map(String::from);
                                parts.push(IrPart::Thinking {
                                    text,
                                    signature: sig,
                                    sealed_by: Some(WireProtocolKind::AnthropicMessages),
                                });
                            }
                            "tool_use" => {
                                let id = normalize_tool_call_id(
                                    b.get("id").and_then(|v| v.as_str()).unwrap_or("call_0"),
                                );
                                let name = b
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("tool")
                                    .to_string();
                                let args_json = b
                                    .get("input")
                                    .map(|v| v.to_string())
                                    .unwrap_or_else(|| "{}".to_string());
                                parts.push(IrPart::ToolCall {
                                    id,
                                    name,
                                    args_json,
                                });
                            }
                            "tool_result" => {
                                let call_id = normalize_tool_call_id(
                                    b.get("tool_use_id")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("call_0"),
                                );
                                let content = extract_text_from_value(b.get("content"));
                                let is_error =
                                    b.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false);
                                parts.push(IrPart::ToolResult {
                                    call_id,
                                    content,
                                    is_error,
                                });
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            messages.push(IrMessage { role, parts });
        }
    }

    Ok(IrRequest {
        incoming_protocol: WireProtocolKind::AnthropicMessages,
        model,
        stream,
        system_prompt: system_prompt.filter(|s| !s.is_empty()),
        messages,
        tools,
        tool_choice,
        max_tokens,
        temperature,
        thinking: parse_anthropic_thinking(body),
        session: None,
        raw_body: Some(body.clone()),
        is_compact: false,
    })
}

pub fn parse_openai_responses_request(body: &Value) -> Result<IrRequest, String> {
    let model = body
        .get("model")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "ERR_GATEWAY_MISSING_MODEL_FIELD".to_string())?
        .to_string();
    let stream = body
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let max_tokens = body.get("max_output_tokens").and_then(|v| v.as_u64());
    let temperature = body.get("temperature").and_then(|v| v.as_f64());
    let mut system_prompt = body
        .get("instructions")
        .and_then(|v| v.as_str())
        .map(String::from)
        .filter(|s| !s.is_empty());
    let tools = body
        .get("tools")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let tool_choice = body.get("tool_choice").cloned();

    let mut messages = Vec::new();
    match body.get("input") {
        Some(Value::String(s)) => {
            messages.push(IrMessage {
                role: IrRole::User,
                parts: vec![IrPart::Text(s.clone())],
            });
        }
        Some(Value::Array(items)) => {
            for item in items {
                let itype = item
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("message");
                match itype {
                    "function_call" => {
                        let call_id = normalize_tool_call_id(
                            item.get("call_id")
                                .or_else(|| item.get("id"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("call_0"),
                        );
                        let name = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("tool")
                            .to_string();
                        let args_json =
                            super::tool_arguments_to_string(item.get("arguments"), "{}");
                        let part = IrPart::ToolCall {
                            id: call_id,
                            name,
                            args_json,
                        };
                        if let Some(last) =
                            messages.last_mut().filter(|m| m.role == IrRole::Assistant)
                        {
                            last.parts.push(part);
                        } else {
                            messages.push(IrMessage {
                                role: IrRole::Assistant,
                                parts: vec![part],
                            });
                        }
                    }
                    "function_call_output" => {
                        let call_id = normalize_tool_call_id(
                            item.get("call_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("call_0"),
                        );
                        let content = extract_text_from_value(item.get("output"));
                        messages.push(IrMessage {
                            role: IrRole::Tool,
                            parts: vec![IrPart::ToolResult {
                                call_id,
                                content,
                                is_error: false,
                            }],
                        });
                    }
                    "reasoning" => {
                        // 多轮回传的推理项不作为用户消息注入上下文
                    }
                    _ => {
                        let role_str = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
                        let text = extract_text_from_value(item.get("content"));
                        match role_str {
                            "system" | "developer" => {
                                if !text.is_empty() {
                                    system_prompt = Some(match system_prompt {
                                        Some(existing) if !existing.is_empty() => {
                                            format!("{existing}\n\n{text}")
                                        }
                                        _ => text,
                                    });
                                }
                            }
                            "assistant" => {
                                if !text.is_empty() {
                                    let part = IrPart::Text(text);
                                    if let Some(last) =
                                        messages.last_mut().filter(|m| m.role == IrRole::Assistant)
                                    {
                                        last.parts.push(part);
                                    } else {
                                        messages.push(IrMessage {
                                            role: IrRole::Assistant,
                                            parts: vec![part],
                                        });
                                    }
                                }
                            }
                            _ => {
                                let mut parts = Vec::new();
                                if let Some(Value::Array(blocks)) = item.get("content") {
                                    for b in blocks {
                                        match b.get("type").and_then(|v| v.as_str()) {
                                            Some("input_text") | Some("text") => {
                                                if let Some(t) =
                                                    b.get("text").and_then(|v| v.as_str())
                                                {
                                                    if !t.is_empty() {
                                                        parts.push(IrPart::Text(t.to_string()));
                                                    }
                                                }
                                            }
                                            Some("input_image") => {
                                                if let Some(img) = parse_image_url_part(
                                                    b.get("image_url").or(Some(b)),
                                                ) {
                                                    parts.push(img);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                if parts.is_empty() && !text.is_empty() {
                                    parts.push(IrPart::Text(text));
                                }
                                if !parts.is_empty() {
                                    messages.push(IrMessage {
                                        role: IrRole::User,
                                        parts,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    Ok(IrRequest {
        incoming_protocol: WireProtocolKind::OpenaiResponses,
        model,
        stream,
        system_prompt,
        messages,
        tools,
        tool_choice,
        max_tokens,
        temperature,
        thinking: parse_responses_thinking(body),
        session: None,
        raw_body: Some(body.clone()),
        is_compact: false,
    })
}

/// 判断 OpenAI Chat 上游模型是否已知接受 assistant 消息上的 `reasoning_content`。
/// 严格遵循 OpenAI schema 的上游（OpenAI 官方、Copilot、Azure、Gemini OpenAI 兼容层等）
/// 遇到未知字段会返回 HTTP 400，因此采用保守白名单。
fn supports_openai_chat_reasoning_content(upstream_model: &str) -> bool {
    let lower = upstream_model.to_ascii_lowercase();
    [
        "deepseek", "kimi", "moonshot", "glm", "qwen", "qwq", "minimax", "doubao", "seed",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// 同协议请求级最小改写透传：保留全部未知字段、原生 tools/items、`cache_control` 等，
/// 仅重写 `model`、`stream`（compact 请求剔除），按需补默认思考档，并严格叠加 `EgressConstraints`。
pub fn build_passthrough_upstream_body(
    raw_body: &Value,
    protocol: WireProtocolKind,
    upstream_model: &str,
    stream: bool,
    is_compact: bool,
    constraints: Option<&EgressConstraints>,
    thinking: &crate::gateway::reasoning::ThinkingPlan,
) -> Value {
    let mut body = raw_body.clone();
    let Some(map) = body.as_object_mut() else {
        return body;
    };
    map.insert("model".to_string(), json!(upstream_model));
    let effective_stream = stream || constraints.is_some_and(|c| c.must_stream);
    if is_compact {
        // `/v1/responses/compact` 为非流式专用端点，拒绝 stream / store / reasoning。
        map.remove("stream");
        map.remove("store");
        map.remove("reasoning");
    } else {
        map.insert("stream".to_string(), json!(effective_stream));
    }
    let mut injected_thinking = false;
    match protocol {
        WireProtocolKind::OpenaiResponses => {
            if !is_compact {
                if let Some(effort) = thinking.responses_effort {
                    if !map.contains_key("reasoning") {
                        map.insert("reasoning".to_string(), json!({ "effort": effort }));
                        injected_thinking = true;
                    }
                }
                if let Some(effort_val) = map
                    .get_mut("reasoning")
                    .and_then(Value::as_object_mut)
                    .and_then(|r| r.get_mut("effort"))
                {
                    if effort_val
                        .as_str()
                        .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "max" | "ultra"))
                    {
                        *effort_val = json!("xhigh");
                    }
                }
            }
        }
        WireProtocolKind::OpenaiChat => {
            if !is_compact {
                if effective_stream && !map.contains_key("stream_options") {
                    map.insert(
                        "stream_options".to_string(),
                        json!({ "include_usage": true }),
                    );
                }
                if let Some(effort) = thinking.chat_effort {
                    if !map.contains_key("reasoning_effort")
                        && !map.contains_key("thinking")
                        && !map.contains_key("enable_thinking")
                    {
                        map.insert("reasoning_effort".to_string(), json!(effort));
                        injected_thinking = true;
                    }
                }
                if !supports_openai_chat_reasoning_content(upstream_model) {
                    if let Some(effort_val) = map.get_mut("reasoning_effort") {
                        if effort_val.as_str().is_some_and(|s| {
                            matches!(s.to_ascii_lowercase().as_str(), "max" | "ultra")
                        }) {
                            *effort_val = json!("xhigh");
                        }
                    }
                }
            }
        }
        WireProtocolKind::AnthropicMessages => {
            if !is_compact {
                if let Some(budget) = thinking.anthropic_budget {
                    if !map.contains_key("thinking") {
                        let budget = budget.max(1024);
                        map.insert(
                            "thinking".to_string(),
                            json!({ "type": "enabled", "budget_tokens": budget }),
                        );
                        let min_max_tokens = budget.saturating_add(1024);
                        let current_max =
                            map.get("max_tokens").and_then(Value::as_u64).unwrap_or(0);
                        if current_max <= budget {
                            map.insert("max_tokens".to_string(), json!(min_max_tokens));
                        }
                        injected_thinking = true;
                    }
                }
                // Anthropic 启用 thinking 时不允许非 1 的 temperature、top_k 以及超出 [0.95, 1.0] 的 top_p。
                if map
                    .get("thinking")
                    .and_then(|t| t.get("type"))
                    .and_then(Value::as_str)
                    .is_some_and(|t| t == "enabled" || t == "adaptive")
                {
                    map.remove("temperature");
                    map.remove("top_k");
                    let invalid_top_p = map
                        .get("top_p")
                        .is_some_and(|v| !v.as_f64().is_some_and(|p| (0.95..=1.0).contains(&p)));
                    if invalid_top_p {
                        map.remove("top_p");
                    }
                }
            }
        }
    }
    if injected_thinking {
        map.remove("temperature");
    }
    if let Some(c) = constraints {
        if c.disallow_store && !is_compact {
            map.insert("store".to_string(), json!(false));
            // 强制 store: false 时（如 codex_sub）携带 previous_response_id 会触发 400；
            // 仅当 input 非空（携带了对话历史）时安全剥离，避免把空 input 变成无上下文请求。
            let has_non_empty_input = map.get("input").is_some_and(|v| match v {
                Value::Array(arr) => !arr.is_empty(),
                Value::String(s) => !s.trim().is_empty(),
                _ => false,
            });
            if map.contains_key("previous_response_id") && has_non_empty_input {
                map.remove("previous_response_id");
            }
        }
        if c.requires_instructions
            && map
                .get("instructions")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
        {
            map.insert(
                "instructions".to_string(),
                json!("You are a helpful assistant."),
            );
        }
        if c.strip_temperature_on_reasoning
            && (map.contains_key("reasoning")
                || map.contains_key("thinking")
                || map.contains_key("reasoning_effort"))
        {
            map.remove("temperature");
        }
    }
    body
}

fn parse_image_url_part(val: Option<&Value>) -> Option<IrPart> {
    let v = val?;
    let raw_url = match v {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => obj
            .get("url")
            .or_else(|| obj.get("image_url"))
            .and_then(Value::as_str)?,
        _ => return None,
    };
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("data:") {
        if let Some((meta, b64)) = rest.split_once(";base64,") {
            let media_type = if meta.is_empty() {
                "image/png".to_string()
            } else {
                meta.to_string()
            };
            return Some(IrPart::Image {
                media_type,
                data_base64: Some(b64.to_string()),
                url: None,
            });
        }
    }
    Some(IrPart::Image {
        media_type: "image/png".to_string(),
        data_base64: None,
        url: Some(trimmed.to_string()),
    })
}

fn extract_text_from_value(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    match v {
        Value::String(s) => s.clone(),
        Value::Array(arr) => arr
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .or_else(|| item.get("content"))
                    .and_then(|t| t.as_str())
                    .map(String::from)
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// 将任意入站协议的工具声明归一化为 `(name, description, parameters)` 三元组。
///
/// 支持三种入站形态：
/// - OpenAI Chat：`{ type:"function", function:{name,description,parameters} }`
/// - OpenAI Responses：`{ type:"function", name, description, parameters }`
/// - Anthropic Messages：`{ name, description, input_schema }`
fn canonical_tools(tools: &[Value]) -> Vec<(String, String, Value)> {
    let mut out = Vec::new();
    for t in tools {
        let func = t.get("function").filter(|v| v.is_object());
        let name = func
            .and_then(|f| f.get("name"))
            .or_else(|| t.get("name"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let Some(name) = name else { continue };
        let description = func
            .and_then(|f| f.get("description"))
            .or_else(|| t.get("description"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let parameters = func
            .and_then(|f| f.get("parameters"))
            .or_else(|| t.get("parameters"))
            .or_else(|| t.get("input_schema"))
            .cloned()
            .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
        out.push((name, description, parameters));
    }
    out
}

/// 客户端是否明确要求「不要调用工具」：OpenAI 用字符串 `"none"`，Anthropic 用
/// `{"type":"none"}`。这种请求即使声明了 tools，也不能把正文里的标记反解成调用——
/// 否则会违背客户端的显式约束。
pub(crate) fn tool_calls_disabled(choice: &Option<Value>) -> bool {
    match choice {
        Some(Value::String(s)) => s.eq_ignore_ascii_case("none"),
        Some(v) => v
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("none")),
        None => false,
    }
}

/// 本次请求声明过的工具名，协议无关。
///
/// 文本工具调用反解只认这些名字：模型在讲解场景里同样会写出字面标记，不能把
/// 它们变成真的调用。
pub(crate) fn declared_tool_names(tools: &[Value]) -> Vec<String> {
    canonical_tools(tools)
        .into_iter()
        .map(|(name, _, _)| name)
        .collect()
}

fn tools_to_openai_chat(tools: &[Value]) -> Vec<Value> {
    canonical_tools(tools)
        .into_iter()
        .map(|(name, description, parameters)| {
            json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": description,
                    "parameters": parameters
                }
            })
        })
        .collect()
}

fn tools_to_anthropic(tools: &[Value]) -> Vec<Value> {
    canonical_tools(tools)
        .into_iter()
        .map(|(name, description, parameters)| {
            json!({
                "name": name,
                "description": description,
                "input_schema": parameters
            })
        })
        .collect()
}

fn tool_choice_to_openai(choice: &Value) -> Option<Value> {
    match choice.get("type").and_then(|v| v.as_str()) {
        Some("auto") => Some(json!("auto")),
        Some("any") => Some(json!("required")),
        Some("none") => Some(json!("none")),
        Some("tool") => choice
            .get("name")
            .and_then(|v| v.as_str())
            .map(|n| json!({ "type": "function", "function": { "name": n } })),
        Some("function") if choice.get("function").is_none() => choice
            .get("name")
            .and_then(|v| v.as_str())
            .map(|n| json!({ "type": "function", "function": { "name": n } })),
        // 已是 OpenAI 形态（"auto"/"none"/{type:"function",...}）或未知 -> 原样透传
        _ => Some(choice.clone()),
    }
}

fn tool_choice_to_anthropic(choice: &Value) -> Option<Value> {
    if let Some(s) = choice.as_str() {
        return match s {
            "auto" => Some(json!({ "type": "auto" })),
            "required" => Some(json!({ "type": "any" })),
            "none" => Some(json!({ "type": "none" })),
            _ => None,
        };
    }
    if let Some(name) = choice
        .get("function")
        .and_then(|f| f.get("name"))
        .and_then(|v| v.as_str())
    {
        return Some(json!({ "type": "tool", "name": name }));
    }
    if choice.get("type").and_then(|v| v.as_str()) == Some("function") {
        if let Some(name) = choice.get("name").and_then(|v| v.as_str()) {
            return Some(json!({ "type": "tool", "name": name }));
        }
    }
    // 已是 Anthropic 形态
    choice.get("type").map(|_| choice.clone())
}

pub fn to_upstream_openai_chat_body(
    ir: &IrRequest,
    upstream_model: &str,
    stream: bool,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut msgs = Vec::new();
    if let Some(sys) = &ir.system_prompt {
        msgs.push(json!({ "role": "system", "content": sys }));
    }
    for msg in &ir.messages {
        match msg.role {
            IrRole::User => {
                // OpenAI 要求工具结果以独立 `role:"tool"` 消息紧跟 assistant tool_calls，
                // 且必须保留 `tool_call_id`；因此先输出工具结果，再输出普通用户文本。
                for p in &msg.parts {
                    if let IrPart::ToolResult {
                        call_id, content, ..
                    } = p
                    {
                        msgs.push(json!({
                            "role": "tool",
                            "tool_call_id": call_id,
                            "content": content
                        }));
                    }
                }
                let text: String = msg
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        IrPart::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let images: Vec<Value> = msg
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        IrPart::Image {
                            media_type,
                            data_base64,
                            url,
                        } => {
                            let target_url = if let Some(b64) = data_base64 {
                                format!("data:{media_type};base64,{b64}")
                            } else if let Some(u) = url {
                                u.clone()
                            } else {
                                return None;
                            };
                            Some(json!({
                                "type": "image_url",
                                "image_url": { "url": target_url }
                            }))
                        }
                        _ => None,
                    })
                    .collect();
                if !images.is_empty() {
                    let mut content_arr = Vec::new();
                    if !text.is_empty() {
                        content_arr.push(json!({ "type": "text", "text": text }));
                    }
                    content_arr.extend(images);
                    msgs.push(json!({ "role": "user", "content": content_arr }));
                } else if !text.is_empty() {
                    msgs.push(json!({ "role": "user", "content": text }));
                }
            }
            IrRole::Tool => {
                for p in &msg.parts {
                    if let IrPart::ToolResult {
                        call_id, content, ..
                    } = p
                    {
                        msgs.push(json!({
                            "role": "tool",
                            "tool_call_id": call_id,
                            "content": content
                        }));
                    }
                }
            }
            IrRole::Assistant => {
                let text: String = msg
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        IrPart::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                let tool_calls: Vec<Value> = msg
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        IrPart::ToolCall {
                            id,
                            name,
                            args_json,
                        } => Some(json!({
                            "id": id,
                            "type": "function",
                            "function": { "name": name, "arguments": args_json }
                        })),
                        _ => None,
                    })
                    .collect();
                let thinking: String = msg
                    .parts
                    .iter()
                    .filter_map(|p| match p {
                        IrPart::Thinking { text, .. } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                let mut obj = json!({
                    "role": "assistant",
                    "content": if text.is_empty() && !tool_calls.is_empty() { Value::Null } else { Value::String(text) }
                });
                if !thinking.is_empty() && supports_openai_chat_reasoning_content(upstream_model) {
                    obj.as_object_mut()
                        .unwrap()
                        .insert("reasoning_content".into(), Value::String(thinking));
                }
                if !tool_calls.is_empty() {
                    obj.as_object_mut()
                        .unwrap()
                        .insert("tool_calls".into(), Value::Array(tool_calls));
                }
                msgs.push(obj);
            }
            IrRole::System => {}
        }
    }

    let mut body = json!({
        "model": upstream_model,
        "messages": msgs,
        "stream": stream
    });
    if stream {
        body["stream_options"] = json!({ "include_usage": true });
    }
    if let Some(mt) = ir.max_tokens {
        body["max_tokens"] = json!(mt);
    }
    if let Some(temp) = ir.temperature {
        body["temperature"] = json!(temp);
    }
    let tools = tools_to_openai_chat(&ir.tools);
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
        if let Some(tc) = ir.tool_choice.as_ref().and_then(tool_choice_to_openai) {
            body["tool_choice"] = tc;
        }
    }
    if let Some(effort) = reasoning_effort {
        body["reasoning_effort"] = json!(effort);
        // 推理模型通常不接受自定义 temperature，显式开思考时一并剥离
        if let Some(obj) = body.as_object_mut() {
            obj.remove("temperature");
        }
    }
    body
}

pub fn to_upstream_anthropic_body(
    ir: &IrRequest,
    upstream_model: &str,
    stream: bool,
    thinking_budget: Option<u64>,
) -> Value {
    let mut msgs: Vec<Value> = Vec::new();
    for msg in &ir.messages {
        let role = match msg.role {
            IrRole::Assistant => "assistant",
            _ => "user",
        };
        let mut blocks = Vec::new();
        for p in &msg.parts {
            match p {
                IrPart::Text(t) if !t.is_empty() => {
                    blocks.push(json!({ "type": "text", "text": t }));
                }
                IrPart::Image {
                    media_type,
                    data_base64,
                    url,
                } => {
                    if let Some(b64) = data_base64 {
                        blocks.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": b64
                            }
                        }));
                    } else if let Some(u) = url {
                        blocks.push(json!({
                            "type": "image",
                            "source": {
                                "type": "url",
                                "url": u
                            }
                        }));
                    }
                }
                IrPart::Thinking {
                    text,
                    signature,
                    sealed_by,
                } => {
                    // 推理签名隔离：仅同源 Anthropic 协议原样透传 signature，跨源剥离防 400 invalid_encrypted_content
                    if *sealed_by == Some(WireProtocolKind::AnthropicMessages) {
                        if let Some(sig) = signature {
                            blocks.push(json!({
                                "type": "thinking",
                                "thinking": text,
                                "signature": sig
                            }));
                            continue;
                        }
                    }
                    if !text.is_empty() {
                        blocks.push(json!({ "type": "text", "text": format!("<thinking>{text}</thinking>") }));
                    }
                }
                IrPart::ToolCall {
                    id,
                    name,
                    args_json,
                } => {
                    let input: Value = parse_tool_arguments(args_json, name);
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": input
                    }));
                }
                IrPart::ToolResult {
                    call_id,
                    content,
                    is_error,
                } => {
                    blocks.push(json!({
                        "type": "tool_result",
                        "tool_use_id": call_id,
                        "content": content,
                        "is_error": is_error
                    }));
                }
                _ => {}
            }
        }
        if !blocks.is_empty() {
            let merged = msgs.last_mut().and_then(|last| {
                if last.get("role").and_then(Value::as_str) == Some(role) {
                    last.get_mut("content").and_then(Value::as_array_mut)
                } else {
                    None
                }
            });
            if let Some(arr) = merged {
                arr.extend(blocks);
            } else {
                msgs.push(json!({ "role": role, "content": blocks }));
            }
        }
    }

    // Chat Completions 客户端常不传 max_tokens；Anthropic 协议却必填。
    // 优先用模型目录里声明的输出上限，缺省才退回 4096 —— 否则长回答会被静默腰斩。
    let default_max_tokens = {
        let tool_id = crate::domain::split_scoped_model_id(&ir.model).0;
        let (_, out) = crate::domain::resolve_model_limits(tool_id, upstream_model);
        out.filter(|&n| n > 0).unwrap_or(4096)
    };
    let mut body = json!({
        "model": upstream_model,
        "max_tokens": ir.max_tokens.unwrap_or(default_max_tokens),
        "messages": msgs,
        "stream": stream
    });
    if let Some(sys) = &ir.system_prompt {
        body["system"] = json!(sys);
    }
    if let Some(t) = ir.temperature {
        body["temperature"] = json!(t);
    }
    let tools = tools_to_anthropic(&ir.tools);
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
        if let Some(tc) = ir.tool_choice.as_ref().and_then(tool_choice_to_anthropic) {
            body["tool_choice"] = tc;
        }
    }
    if let Some(budget) = thinking_budget.filter(|b| *b >= 1024) {
        // Anthropic 要求 budget_tokens < max_tokens；客户端只给预算没给上限时自动抬升
        let current = body
            .get("max_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(4096);
        let required = budget.saturating_add(1024);
        if current < required {
            body["max_tokens"] = json!(required);
        }
        body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
        // 开启思考时 Anthropic 要求 temperature 为 1，最安全的做法是直接不传
        if let Some(obj) = body.as_object_mut() {
            obj.remove("temperature");
        }
    }
    body
}

fn tools_to_openai_responses(tools: &[Value]) -> Vec<Value> {
    canonical_tools(tools)
        .into_iter()
        .map(|(name, description, parameters)| {
            json!({
                "type": "function",
                "name": name,
                "description": description,
                "parameters": parameters
            })
        })
        .collect()
}

fn tool_choice_to_openai_responses(choice: &Value) -> Option<Value> {
    if let Some(s) = choice.as_str() {
        return match s {
            "auto" | "required" | "none" => Some(json!(s)),
            _ => None,
        };
    }
    match choice.get("type").and_then(|v| v.as_str()) {
        Some("auto") => Some(json!("auto")),
        Some("any") | Some("required") => Some(json!("required")),
        Some("none") => Some(json!("none")),
        Some("tool") => choice
            .get("name")
            .and_then(|v| v.as_str())
            .map(|n| json!({ "type": "function", "name": n })),
        Some("function") => choice
            .get("function")
            .and_then(|f| f.get("name"))
            .or_else(|| choice.get("name"))
            .and_then(|v| v.as_str())
            .map(|n| json!({ "type": "function", "name": n })),
        _ => Some(choice.clone()),
    }
}

pub fn apply_egress_constraints(
    body: &mut Value,
    protocol: WireProtocolKind,
    constraints: &EgressConstraints,
) {
    if constraints.must_stream {
        body["stream"] = json!(true);
    }
    if protocol == WireProtocolKind::OpenaiResponses {
        if constraints.disallow_store {
            body["store"] = json!(false);
        }
        if constraints.requires_instructions
            && body
                .get("instructions")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
        {
            body["instructions"] = json!("You are a helpful coding assistant.");
        }
    }
    if constraints.strip_temperature_on_reasoning {
        if let Some(obj) = body.as_object_mut() {
            obj.remove("temperature");
        }
    }
}

pub fn to_upstream_openai_responses_body(
    ir: &IrRequest,
    upstream_model: &str,
    stream: bool,
    constraints: Option<&EgressConstraints>,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut input: Vec<Value> = Vec::new();
    for msg in &ir.messages {
        match msg.role {
            IrRole::User => {
                for p in &msg.parts {
                    if let IrPart::ToolResult {
                        call_id, content, ..
                    } = p
                    {
                        input.push(json!({
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": content
                        }));
                    }
                }
                let mut content_blocks: Vec<Value> = Vec::new();
                for p in &msg.parts {
                    match p {
                        IrPart::Text(t) if !t.is_empty() => {
                            content_blocks.push(json!({ "type": "input_text", "text": t }));
                        }
                        IrPart::Image {
                            media_type,
                            data_base64,
                            url,
                        } => {
                            let target_url = if let Some(b64) = data_base64 {
                                Some(format!("data:{media_type};base64,{b64}"))
                            } else {
                                url.clone()
                            };
                            if let Some(u) = target_url {
                                content_blocks.push(json!({
                                    "type": "input_image",
                                    "image_url": u
                                }));
                            }
                        }
                        _ => {}
                    }
                }
                if !content_blocks.is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": content_blocks
                    }));
                }
            }
            IrRole::Tool => {
                for p in &msg.parts {
                    if let IrPart::ToolResult {
                        call_id, content, ..
                    } = p
                    {
                        input.push(json!({
                            "type": "function_call_output",
                            "call_id": call_id,
                            "output": content
                        }));
                    }
                }
            }
            IrRole::Assistant => {
                let mut text_blocks: Vec<Value> = Vec::new();
                let mut fc_items: Vec<Value> = Vec::new();
                for p in &msg.parts {
                    match p {
                        IrPart::Text(t) if !t.is_empty() => {
                            text_blocks.push(json!({ "type": "output_text", "text": t }));
                        }
                        IrPart::ToolCall {
                            id,
                            name,
                            args_json,
                        } => {
                            fc_items.push(json!({
                                "type": "function_call",
                                "call_id": id,
                                "name": name,
                                "arguments": args_json
                            }));
                        }
                        _ => {}
                    }
                }
                if !text_blocks.is_empty() {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": text_blocks
                    }));
                }
                input.extend(fc_items);
            }
            IrRole::System => {}
        }
    }

    let mut body = json!({
        "model": upstream_model,
        "input": input,
        "stream": stream
    });
    if let Some(sys) = &ir.system_prompt {
        if !sys.trim().is_empty() {
            body["instructions"] = json!(sys);
        }
    }
    if let Some(mt) = ir.max_tokens {
        body["max_output_tokens"] = json!(mt);
    }
    if let Some(temp) = ir.temperature {
        body["temperature"] = json!(temp);
    }
    let tools = tools_to_openai_responses(&ir.tools);
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
        if let Some(tc) = ir
            .tool_choice
            .as_ref()
            .and_then(tool_choice_to_openai_responses)
        {
            body["tool_choice"] = tc;
        }
    }
    if let Some(effort) = reasoning_effort {
        body["reasoning"] = json!({ "effort": effort });
    }
    if let Some(c) = constraints {
        apply_egress_constraints(&mut body, WireProtocolKind::OpenaiResponses, c);
    }
    body
}

pub fn parse_openai_responses_json(parsed: &Value, model: &str) -> Option<IrResponse> {
    let is_responses = parsed.get("object").and_then(Value::as_str) == Some("response")
        || parsed.get("output").and_then(Value::as_array).is_some();
    if !is_responses {
        return None;
    }

    let mut text = String::new();
    let mut thinking = String::new();
    let mut tool_calls: Vec<(String, String, String)> = Vec::new();

    if let Some(output) = parsed.get("output").and_then(Value::as_array) {
        for item in output {
            match item.get("type").and_then(Value::as_str) {
                Some("message") => {
                    if let Some(content) = item.get("content").and_then(Value::as_array) {
                        for block in content {
                            if matches!(
                                block.get("type").and_then(Value::as_str),
                                Some("output_text") | Some("text")
                            ) {
                                if let Some(s) = block.get("text").and_then(Value::as_str) {
                                    text.push_str(s);
                                }
                            }
                        }
                    }
                }
                Some("reasoning") => {
                    if let Some(summary) = item.get("summary").and_then(Value::as_array) {
                        for s in summary {
                            if let Some(t) = s.get("text").and_then(Value::as_str) {
                                thinking.push_str(t);
                            }
                        }
                    }
                }
                Some("function_call") => {
                    if let Some(name) = item.get("name").and_then(Value::as_str) {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("call_0")
                            .to_string();
                        let args = super::tool_arguments_to_string(item.get("arguments"), "{}");
                        tool_calls.push((call_id, name.to_string(), args));
                    }
                }
                _ => {}
            }
        }
    }

    let status = parsed
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    let finish_reason = if status == "incomplete" {
        // Responses 的 `incomplete` 有多种原因：`max_output_tokens`（截断）与
        // `content_filter`（被审核拦截）语义完全不同。后者若误报为截断，客户端会
        // 反复重发被拦内容。按 `incomplete_details.reason` 区分，未知原因按截断处理。
        // 截断/审核优先于「有工具调用」：半截调用不能当正常 tool_calls 下发。
        match parsed
            .pointer("/incomplete_details/reason")
            .and_then(Value::as_str)
        {
            Some("content_filter") => "content_filter".to_string(),
            _ => "max_tokens".to_string(),
        }
    } else if !tool_calls.is_empty() {
        "tool_calls".to_string()
    } else {
        "stop".to_string()
    };

    let usage =
        extract_usage_from_value(parsed, WireProtocolKind::OpenaiResponses).unwrap_or_default();

    Some(IrResponse {
        id: parsed
            .get("id")
            .and_then(Value::as_str)
            .map(|s| s.trim_start_matches("resp_").to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string()[..12].to_string()),
        model: model.to_string(),
        text,
        thinking: if thinking.is_empty() {
            None
        } else {
            Some(thinking)
        },
        tool_calls,
        finish_reason,
        usage,
    })
}

pub fn parse_openai_responses_sse(raw: &str, model: &str) -> Option<IrResponse> {
    if !raw.contains("response.output_text")
        && !raw.contains("response.completed")
        && !raw.contains("response.output_item.")
        && !raw.contains("response.created")
    {
        return None;
    }

    let mut text = String::new();
    let mut thinking = String::new();
    let mut tool_calls_map: std::collections::BTreeMap<usize, (String, String, String)> =
        std::collections::BTreeMap::new();
    let mut completed_resp: Option<IrResponse> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        let Some(raw_data) = trimmed.strip_prefix("data:") else {
            continue;
        };
        let data = raw_data.trim();
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(ev) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        match ev.get("type").and_then(Value::as_str) {
            Some("response.output_text.delta") => {
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    text.push_str(d);
                }
            }
            Some("response.reasoning_summary_text.delta") => {
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    thinking.push_str(d);
                }
            }
            Some("response.output_item.added") => {
                let idx = ev.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if ev.pointer("/item/type").and_then(Value::as_str) == Some("function_call") {
                    let call_id = ev
                        .pointer("/item/call_id")
                        .or_else(|| ev.pointer("/item/id"))
                        .and_then(Value::as_str)
                        .unwrap_or("call_0")
                        .to_string();
                    let name = ev
                        .pointer("/item/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    tool_calls_map.insert(idx, (call_id, name, String::new()));
                }
            }
            Some("response.function_call_arguments.delta") => {
                let idx = ev.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(d) = ev.get("delta").and_then(Value::as_str) {
                    let entry = tool_calls_map
                        .entry(idx)
                        .or_insert_with(|| (format!("call_{idx}"), String::new(), String::new()));
                    entry.2.push_str(d);
                }
            }
            Some("response.output_item.done") => {
                let idx = ev.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if ev.pointer("/item/type").and_then(Value::as_str) == Some("function_call") {
                    let call_id = ev
                        .pointer("/item/call_id")
                        .or_else(|| ev.pointer("/item/id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = ev
                        .pointer("/item/name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let done_args =
                        super::tool_arguments_to_string(ev.pointer("/item/arguments"), "");
                    let done_args = (!done_args.is_empty()).then_some(done_args);
                    let entry = tool_calls_map.entry(idx).or_insert_with(|| {
                        let cid = if call_id.is_empty() {
                            format!("call_{idx}")
                        } else {
                            call_id.clone()
                        };
                        (cid, name.clone(), "{}".to_string())
                    });
                    if !call_id.is_empty() {
                        entry.0 = call_id;
                    }
                    if !name.is_empty() {
                        entry.1 = name;
                    }
                    if let Some(a) = done_args {
                        entry.2 = a.to_string();
                    }
                }
            }
            Some("response.completed" | "response.incomplete") => {
                if let Some(resp_obj) = ev.get("response") {
                    completed_resp = parse_openai_responses_json(resp_obj, model);
                }
            }
            _ => {}
        }
    }

    if let Some(mut comp) = completed_resp {
        if comp.text.is_empty() && !text.is_empty() {
            comp.text = text;
        }
        if comp.thinking.is_none() && !thinking.is_empty() {
            comp.thinking = Some(thinking);
        }
        if comp.tool_calls.is_empty() && !tool_calls_map.is_empty() {
            comp.tool_calls = tool_calls_map
                .into_values()
                .filter(|(_, n, _)| !n.is_empty())
                .collect();
            if !comp.tool_calls.is_empty()
                && !matches!(
                    comp.finish_reason.as_str(),
                    "length" | "max_tokens" | "content_filter" | "refusal"
                )
            {
                comp.finish_reason = "tool_calls".to_string();
            }
        }
        return Some(comp);
    }

    let tool_calls: Vec<(String, String, String)> = tool_calls_map
        .into_values()
        .filter(|(_, n, _)| !n.is_empty())
        .collect();
    let finish_reason = if tool_calls.is_empty() {
        "stop".to_string()
    } else {
        "tool_calls".to_string()
    };

    Some(IrResponse {
        id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
        model: model.to_string(),
        text,
        thinking: if thinking.is_empty() {
            None
        } else {
            Some(thinking)
        },
        tool_calls,
        finish_reason,
        usage: IrUsage::default(),
    })
}

fn openai_inclusive_input_tokens(usage: &IrUsage) -> u64 {
    usage
        .input_tokens
        .saturating_add(usage.cache_read_tokens)
        .saturating_add(usage.cache_write_tokens)
}

fn build_openai_chat_usage(usage: &IrUsage) -> Value {
    let total_in = openai_inclusive_input_tokens(usage);
    let mut obj = serde_json::Map::new();
    obj.insert("prompt_tokens".into(), json!(total_in));
    obj.insert("completion_tokens".into(), json!(usage.output_tokens));
    obj.insert(
        "total_tokens".into(),
        json!(total_in.saturating_add(usage.output_tokens)),
    );
    if usage.cache_read_tokens > 0 {
        obj.insert(
            "prompt_tokens_details".into(),
            json!({ "cached_tokens": usage.cache_read_tokens }),
        );
    }
    if usage.reasoning_tokens > 0 {
        obj.insert(
            "completion_tokens_details".into(),
            json!({ "reasoning_tokens": usage.reasoning_tokens }),
        );
    }
    Value::Object(obj)
}

fn build_openai_responses_usage(usage: &IrUsage) -> Value {
    let total_in = openai_inclusive_input_tokens(usage);
    let mut obj = serde_json::Map::new();
    obj.insert("input_tokens".into(), json!(total_in));
    obj.insert("output_tokens".into(), json!(usage.output_tokens));
    obj.insert(
        "total_tokens".into(),
        json!(total_in.saturating_add(usage.output_tokens)),
    );
    if usage.cache_read_tokens > 0 {
        obj.insert(
            "input_tokens_details".into(),
            json!({ "cached_tokens": usage.cache_read_tokens }),
        );
    }
    if usage.reasoning_tokens > 0 {
        obj.insert(
            "output_tokens_details".into(),
            json!({ "reasoning_tokens": usage.reasoning_tokens }),
        );
    }
    Value::Object(obj)
}

fn build_anthropic_usage(usage: &IrUsage, output_tokens: u64) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("input_tokens".into(), json!(usage.input_tokens));
    obj.insert("output_tokens".into(), json!(output_tokens));
    if usage.cache_read_tokens > 0 {
        obj.insert(
            "cache_read_input_tokens".into(),
            json!(usage.cache_read_tokens),
        );
    }
    if usage.cache_write_tokens > 0 {
        obj.insert(
            "cache_creation_input_tokens".into(),
            json!(usage.cache_write_tokens),
        );
    }
    Value::Object(obj)
}

pub fn to_openai_chat_response(resp: &IrResponse) -> Value {
    let has_tools = !resp.tool_calls.is_empty();
    let content = if resp.text.is_empty() && has_tools {
        Value::Null
    } else {
        json!(resp.text)
    };
    let mut message = serde_json::Map::new();
    message.insert("role".into(), json!("assistant"));
    message.insert("content".into(), content);
    if let Some(thinking) = &resp.thinking {
        if !thinking.is_empty() {
            message.insert("reasoning_content".into(), json!(thinking));
        }
    }
    if has_tools {
        let tc_arr: Vec<Value> = resp
            .tool_calls
            .iter()
            .map(|(id, name, args)| {
                json!({
                    "id": id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args
                    }
                })
            })
            .collect();
        message.insert("tool_calls".into(), Value::Array(tc_arr));
    }
    let finish_reason = if matches!(resp.finish_reason.as_str(), "length" | "max_tokens") {
        // 截断优先于「有工具调用」：半截调用不能当正常 tool_calls 下发。
        "length"
    } else if matches!(resp.finish_reason.as_str(), "content_filter" | "refusal") {
        "content_filter"
    } else if has_tools {
        "tool_calls"
    } else {
        map_stop_to_openai_finish(&resp.finish_reason)
    };
    json!({
        "id": format!("chatcmpl-{}", resp.id),
        "object": "chat.completion",
        "created": chrono::Utc::now().timestamp(),
        "model": resp.model,
        "choices": [{
            "index": 0,
            "message": Value::Object(message),
            "finish_reason": finish_reason
        }],
        "usage": build_openai_chat_usage(&resp.usage)
    })
}

pub fn to_anthropic_messages_response(resp: &IrResponse) -> Value {
    let mut content = Vec::new();
    if let Some(thinking) = &resp.thinking {
        if !thinking.is_empty() {
            content.push(json!({ "type": "thinking", "thinking": thinking }));
        }
    }
    if !resp.text.is_empty() || (resp.tool_calls.is_empty() && content.is_empty()) {
        content.push(json!({ "type": "text", "text": resp.text }));
    }
    for (id, name, args) in &resp.tool_calls {
        let input: Value = parse_tool_arguments(args, name);
        content.push(json!({ "type": "tool_use", "id": id, "name": name, "input": input }));
    }
    let stop_reason =
        map_finish_to_anthropic_stop(&resp.finish_reason, !resp.tool_calls.is_empty());
    json!({
        "id": format!("msg_{}", resp.id),
        "type": "message",
        "role": "assistant",
        "model": resp.model,
        "content": content,
        "stop_reason": stop_reason,
        "usage": build_anthropic_usage(&resp.usage, resp.usage.output_tokens)
    })
}

pub fn to_openai_responses_response(resp: &IrResponse) -> Value {
    let mut output = Vec::new();
    // 思考内容以 reasoning item 保留在 output 里，不能静默消失。
    if let Some(thinking) = resp.thinking.as_deref().filter(|t| !t.is_empty()) {
        output.push(json!({
            "id": format!("rs_{}", resp.id),
            "type": "reasoning",
            "summary": [{ "type": "summary_text", "text": thinking }]
        }));
    }
    let has_reasoning = resp.thinking.as_deref().is_some_and(|t| !t.is_empty());
    if !resp.text.is_empty() || (resp.tool_calls.is_empty() && !has_reasoning) {
        output.push(json!({
            "id": format!("msg_{}", resp.id),
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{
                "type": "output_text",
                "text": resp.text,
                "annotations": []
            }]
        }));
    }
    for (idx, (call_id, name, args)) in resp.tool_calls.iter().enumerate() {
        output.push(json!({
            "id": format!("fc_{idx}_{}", resp.id),
            "type": "function_call",
            "status": "completed",
            "call_id": call_id,
            "name": name,
            "arguments": args
        }));
    }
    let is_content_filter = matches!(resp.finish_reason.as_str(), "content_filter" | "refusal");
    let is_incomplete =
        matches!(resp.finish_reason.as_str(), "length" | "max_tokens") || is_content_filter;
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(format!("resp_{}", resp.id)));
    obj.insert("object".into(), json!("response"));
    obj.insert(
        "status".into(),
        json!(if is_incomplete {
            "incomplete"
        } else {
            "completed"
        }),
    );
    if is_incomplete {
        obj.insert(
            "incomplete_details".into(),
            json!({
                "reason": if is_content_filter {
                    "content_filter"
                } else {
                    "max_output_tokens"
                }
            }),
        );
    }
    obj.insert("model".into(), json!(resp.model));
    obj.insert("output".into(), json!(output));
    obj.insert("usage".into(), build_openai_responses_usage(&resp.usage));
    Value::Object(obj)
}

pub fn to_openai_chat_sse(resp: &IrResponse) -> String {
    let id = format!("chatcmpl-{}", resp.id);
    let created = chrono::Utc::now().timestamp();
    let mut out = String::new();
    let mut sent_role = false;

    if let Some(thinking) = &resp.thinking {
        if !thinking.is_empty() {
            let chunk = json!({
                "id": &id,
                "object": "chat.completion.chunk",
                "created": created,
                "model": resp.model,
                "choices": [{
                    "index": 0,
                    "delta": { "role": "assistant", "reasoning_content": thinking },
                    "finish_reason": Value::Null
                }]
            });
            out.push_str(&format!("data: {chunk}\n\n"));
            sent_role = true;
        }
    }

    let has_reasoning = resp.thinking.as_deref().is_some_and(|t| !t.is_empty());
    if !resp.text.is_empty() || (resp.tool_calls.is_empty() && !has_reasoning) {
        let mut delta = serde_json::Map::new();
        if !sent_role {
            delta.insert("role".into(), json!("assistant"));
            sent_role = true;
        }
        delta.insert("content".into(), json!(resp.text));
        let chunk = json!({
            "id": &id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": resp.model,
            "choices": [{
                "index": 0,
                "delta": Value::Object(delta),
                "finish_reason": Value::Null
            }]
        });
        out.push_str(&format!("data: {chunk}\n\n"));
    }

    if !resp.tool_calls.is_empty() {
        let tc_arr: Vec<Value> = resp
            .tool_calls
            .iter()
            .enumerate()
            .map(|(idx, (tc_id, name, args))| {
                json!({
                    "index": idx,
                    "id": tc_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args
                    }
                })
            })
            .collect();
        let mut delta = serde_json::Map::new();
        if !sent_role {
            delta.insert("role".into(), json!("assistant"));
        }
        delta.insert("tool_calls".into(), Value::Array(tc_arr));
        let chunk = json!({
            "id": &id,
            "object": "chat.completion.chunk",
            "created": created,
            "model": resp.model,
            "choices": [{
                "index": 0,
                "delta": Value::Object(delta),
                "finish_reason": Value::Null
            }]
        });
        out.push_str(&format!("data: {chunk}\n\n"));
    }

    let finish_reason = if matches!(resp.finish_reason.as_str(), "length" | "max_tokens") {
        // 截断优先于「有工具调用」：半截调用不能当正常 tool_calls 下发。
        "length"
    } else if matches!(resp.finish_reason.as_str(), "content_filter" | "refusal") {
        "content_filter"
    } else if resp.tool_calls.is_empty() {
        map_stop_to_openai_finish(&resp.finish_reason)
    } else {
        "tool_calls"
    };
    let final_chunk = json!({
        "id": &id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": resp.model,
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": finish_reason
        }],
        "usage": build_openai_chat_usage(&resp.usage)
    });
    out.push_str(&format!("data: {final_chunk}\n\ndata: [DONE]\n\n"));
    out
}

fn push_named_sse(out: &mut String, event_name: &str, payload: Value) {
    out.push_str("event: ");
    out.push_str(event_name);
    out.push_str("\ndata: ");
    out.push_str(&payload.to_string());
    out.push_str("\n\n");
}

pub fn to_anthropic_messages_sse(resp: &IrResponse) -> String {
    let mut out = String::new();
    let start = json!({
        "type": "message_start",
        "message": {
            "id": format!("msg_{}", resp.id),
            "type": "message",
            "role": "assistant",
            "model": resp.model,
            "content": [],
            "usage": build_anthropic_usage(&resp.usage, 0)
        }
    });
    push_named_sse(&mut out, "message_start", start);

    let mut block_idx = 0usize;
    if let Some(thinking) = &resp.thinking {
        if !thinking.is_empty() {
            push_named_sse(
                &mut out,
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": block_idx,
                    "content_block": { "type": "thinking", "thinking": "" }
                }),
            );
            push_named_sse(
                &mut out,
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": block_idx,
                    "delta": { "type": "thinking_delta", "thinking": thinking }
                }),
            );
            push_named_sse(
                &mut out,
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": block_idx }),
            );
            block_idx += 1;
        }
    }

    if !resp.text.is_empty() || (resp.tool_calls.is_empty() && block_idx == 0) {
        push_named_sse(
            &mut out,
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": block_idx,
                "content_block": { "type": "text", "text": "" }
            }),
        );
        if !resp.text.is_empty() {
            push_named_sse(
                &mut out,
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": block_idx,
                    "delta": { "type": "text_delta", "text": resp.text }
                }),
            );
        }
        push_named_sse(
            &mut out,
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": block_idx }),
        );
        block_idx += 1;
    }

    for (id, name, args) in &resp.tool_calls {
        push_named_sse(
            &mut out,
            "content_block_start",
            json!({
                "type": "content_block_start",
                "index": block_idx,
                "content_block": { "type": "tool_use", "id": id, "name": name, "input": {} }
            }),
        );
        if !args.is_empty() {
            push_named_sse(
                &mut out,
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": block_idx,
                    "delta": { "type": "input_json_delta", "partial_json": args }
                }),
            );
        }
        push_named_sse(
            &mut out,
            "content_block_stop",
            json!({ "type": "content_block_stop", "index": block_idx }),
        );
        block_idx += 1;
    }

    let stop_reason =
        map_finish_to_anthropic_stop(&resp.finish_reason, !resp.tool_calls.is_empty());
    push_named_sse(
        &mut out,
        "message_delta",
        json!({
            "type": "message_delta",
            "delta": { "stop_reason": stop_reason },
            "usage": { "output_tokens": resp.usage.output_tokens }
        }),
    );
    push_named_sse(&mut out, "message_stop", json!({ "type": "message_stop" }));
    out
}

pub fn to_openai_responses_sse(resp: &IrResponse) -> String {
    let full = to_openai_responses_response(resp);
    let mut out = String::new();
    let in_progress_resp = json!({
        "id": full["id"],
        "object": "response",
        "status": "in_progress",
        "model": resp.model,
        "output": []
    });
    push_named_sse(
        &mut out,
        "response.created",
        json!({
            "type": "response.created",
            "response": in_progress_resp
        }),
    );
    push_named_sse(
        &mut out,
        "response.in_progress",
        json!({
            "type": "response.in_progress",
            "response": in_progress_resp
        }),
    );

    let mut output_index = 0usize;
    // 思考增量必须与 `to_openai_responses_response` 的 output 顺序保持一致：
    // 那边把 reasoning 放在 output[0]、message 放在 output[1]、function_call 放 output[2..]。
    // 这里若跳过 reasoning，流式事件的 output_index 就会与最终
    // `response.completed.response.output` 的下标整体错位，客户端在流式阶段也收不到思考增量。
    if let Some(thinking) = resp.thinking.as_deref().filter(|t| !t.is_empty()) {
        let rs_id = format!("rs_{}", resp.id);
        push_named_sse(
            &mut out,
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": output_index,
                "item": {
                    "id": &rs_id,
                    "type": "reasoning",
                    "summary": []
                }
            }),
        );
        push_named_sse(
            &mut out,
            "response.reasoning_summary_part.added",
            json!({
                "type": "response.reasoning_summary_part.added",
                "item_id": &rs_id,
                "output_index": output_index,
                "summary_index": 0,
                "part": { "type": "summary_text", "text": "" }
            }),
        );
        push_named_sse(
            &mut out,
            "response.reasoning_summary_text.delta",
            json!({
                "type": "response.reasoning_summary_text.delta",
                "item_id": &rs_id,
                "output_index": output_index,
                "summary_index": 0,
                "delta": thinking
            }),
        );
        push_named_sse(
            &mut out,
            "response.reasoning_summary_text.done",
            json!({
                "type": "response.reasoning_summary_text.done",
                "item_id": &rs_id,
                "output_index": output_index,
                "summary_index": 0,
                "text": thinking
            }),
        );
        push_named_sse(
            &mut out,
            "response.reasoning_summary_part.done",
            json!({
                "type": "response.reasoning_summary_part.done",
                "item_id": &rs_id,
                "output_index": output_index,
                "summary_index": 0,
                "part": { "type": "summary_text", "text": thinking }
            }),
        );
        push_named_sse(
            &mut out,
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": output_index,
                "item": {
                    "id": &rs_id,
                    "type": "reasoning",
                    "summary": [{ "type": "summary_text", "text": thinking }]
                }
            }),
        );
        output_index += 1;
    }
    let has_reasoning = resp.thinking.as_deref().is_some_and(|t| !t.is_empty());
    if !resp.text.is_empty() || (resp.tool_calls.is_empty() && !has_reasoning) {
        let msg_id = format!("msg_{}", resp.id);
        push_named_sse(
            &mut out,
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": output_index,
                "item": {
                    "id": &msg_id,
                    "type": "message",
                    "status": "in_progress",
                    "role": "assistant",
                    "content": []
                }
            }),
        );
        push_named_sse(
            &mut out,
            "response.content_part.added",
            json!({
                "type": "response.content_part.added",
                "item_id": &msg_id,
                "output_index": output_index,
                "content_index": 0,
                "part": { "type": "output_text", "text": "", "annotations": [] }
            }),
        );
        if !resp.text.is_empty() {
            push_named_sse(
                &mut out,
                "response.output_text.delta",
                json!({
                    "type": "response.output_text.delta",
                    "item_id": &msg_id,
                    "output_index": output_index,
                    "content_index": 0,
                    "delta": resp.text
                }),
            );
        }
        push_named_sse(
            &mut out,
            "response.output_text.done",
            json!({
                "type": "response.output_text.done",
                "item_id": &msg_id,
                "output_index": output_index,
                "content_index": 0,
                "text": resp.text
            }),
        );
        push_named_sse(
            &mut out,
            "response.content_part.done",
            json!({
                "type": "response.content_part.done",
                "item_id": &msg_id,
                "output_index": output_index,
                "content_index": 0,
                "part": { "type": "output_text", "text": resp.text, "annotations": [] }
            }),
        );
        push_named_sse(
            &mut out,
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": output_index,
                "item": {
                    "id": &msg_id,
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [{ "type": "output_text", "text": resp.text, "annotations": [] }]
                }
            }),
        );
        output_index += 1;
    }

    for (idx, (call_id, name, args)) in resp.tool_calls.iter().enumerate() {
        let fc_id = format!("fc_{idx}_{}", resp.id);
        push_named_sse(
            &mut out,
            "response.output_item.added",
            json!({
                "type": "response.output_item.added",
                "output_index": output_index,
                "item": {
                    "id": &fc_id,
                    "type": "function_call",
                    "status": "in_progress",
                    "call_id": call_id,
                    "name": name,
                    "arguments": ""
                }
            }),
        );
        if !args.is_empty() {
            push_named_sse(
                &mut out,
                "response.function_call_arguments.delta",
                json!({
                    "type": "response.function_call_arguments.delta",
                    "item_id": &fc_id,
                    "output_index": output_index,
                    "delta": args
                }),
            );
        }
        push_named_sse(
            &mut out,
            "response.function_call_arguments.done",
            json!({
                "type": "response.function_call_arguments.done",
                "item_id": &fc_id,
                "output_index": output_index,
                "arguments": args
            }),
        );
        push_named_sse(
            &mut out,
            "response.output_item.done",
            json!({
                "type": "response.output_item.done",
                "output_index": output_index,
                "item": {
                    "id": &fc_id,
                    "type": "function_call",
                    "status": "completed",
                    "call_id": call_id,
                    "name": name,
                    "arguments": args
                }
            }),
        );
        output_index += 1;
    }

    let end_event = if full.get("status").and_then(Value::as_str) == Some("incomplete") {
        "response.incomplete"
    } else {
        "response.completed"
    };
    push_named_sse(
        &mut out,
        end_event,
        json!({
            "type": end_event,
            "response": full
        }),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_calls_disabled_reads_both_protocols() {
        assert!(tool_calls_disabled(&Some(json!("none"))));
        assert!(tool_calls_disabled(&Some(json!({ "type": "none" }))));
        assert!(!tool_calls_disabled(&Some(json!("auto"))));
        assert!(!tool_calls_disabled(&Some(
            json!({ "type": "function", "function": { "name": "bash" } })
        )));
        assert!(!tool_calls_disabled(&None));
    }

    #[test]
    fn parse_tool_arguments_failure_is_collected_for_trace() {
        let (value, failures) =
            collect_tool_arg_parse_failures(|| parse_tool_arguments("{not-json", "bash"));
        assert_eq!(value, json!({}));
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].tool_name, "bash");

        let (value, failures) =
            collect_tool_arg_parse_failures(|| parse_tool_arguments("{\"ok\":1}", "bash"));
        assert_eq!(value, json!({"ok": 1}));
        assert!(failures.is_empty());
    }

    #[test]
    fn parses_all_three_protocols_and_strips_cross_protocol_thinking_signatures() {
        let anthropic_req = parse_anthropic_messages_request(&json!({
            "model": "claude-sonnet-4.6",
            "system": "You are terse",
            "messages": [{
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "plan", "signature": "sig_secret" },
                    { "type": "text", "text": "hello" }
                ]
            }]
        }))
        .unwrap();
        assert_eq!(
            anthropic_req.system_prompt.as_deref(),
            Some("You are terse")
        );

        let chat_req = parse_openai_chat_request(&json!({
            "model": "deepseek-v4",
            "messages": [{ "role": "user", "content": "hi" }]
        }))
        .unwrap();
        let up_anth = to_upstream_anthropic_body(&chat_req, "MiniMax-M2.5", false, None);
        assert_eq!(up_anth["model"], "MiniMax-M2.5");

        let resp_req = parse_openai_responses_request(&json!({
            "model": "coding-main/claude-sonnet-4.6",
            "instructions": "Be brief",
            "input": "ping"
        }))
        .unwrap();
        assert_eq!(resp_req.system_prompt.as_deref(), Some("Be brief"));
        assert_eq!(resp_req.messages.len(), 1);
    }

    #[test]
    fn forwards_tools_and_tool_choice_across_protocols() {
        // Anthropic 入站 -> OpenAI Chat 上游
        let anth = parse_anthropic_messages_request(&json!({
            "model": "claude-sonnet-4.6",
            "max_tokens": 64,
            "messages": [{ "role": "user", "content": "list files" }],
            "tools": [{ "name": "read_file", "description": "read a file",
                        "input_schema": { "type": "object", "properties": { "path": { "type": "string" } } } }],
            "tool_choice": { "type": "tool", "name": "read_file" }
        }))
        .unwrap();
        let up_chat = to_upstream_openai_chat_body(&anth, "gpt-x", false, None);
        assert_eq!(up_chat["tools"][0]["type"], "function");
        assert_eq!(up_chat["tools"][0]["function"]["name"], "read_file");
        assert_eq!(
            up_chat["tools"][0]["function"]["parameters"]["type"],
            "object"
        );
        assert_eq!(up_chat["tool_choice"]["function"]["name"], "read_file");

        // OpenAI Chat 入站 -> Anthropic 上游
        let chat = parse_openai_chat_request(&json!({
            "model": "deepseek-v4",
            "messages": [{ "role": "user", "content": "go" }],
            "tools": [{ "type": "function", "function": { "name": "run", "description": "run cmd",
                        "parameters": { "type": "object", "properties": {} } } }],
            "tool_choice": "required"
        }))
        .unwrap();
        let up_anth = to_upstream_anthropic_body(&chat, "MiniMax-M2.5", false, None);
        assert_eq!(up_anth["tools"][0]["name"], "run");
        assert_eq!(up_anth["tools"][0]["input_schema"]["type"], "object");
        assert_eq!(up_anth["tool_choice"]["type"], "any");
    }

    #[test]
    fn openai_tool_result_keeps_call_id() {
        let anth = parse_anthropic_messages_request(&json!({
            "model": "claude",
            "messages": [
                { "role": "assistant", "content": [{ "type": "tool_use", "id": "call_1", "name": "read_file", "input": {} }] },
                { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "call_1", "content": "file body" }] }
            ]
        }))
        .unwrap();
        let up = to_upstream_openai_chat_body(&anth, "gpt", false, None);
        let msgs = up["messages"].as_array().unwrap();
        let tool_msg = msgs
            .iter()
            .find(|m| m["role"] == "tool")
            .expect("tool message present");
        assert_eq!(tool_msg["tool_call_id"], "call_1");
        assert_eq!(tool_msg["content"], "file body");
    }

    #[test]
    fn maps_finish_reasons_across_protocols() {
        let resp = IrResponse {
            id: "r".into(),
            model: "m".into(),
            text: "partial".into(),
            thinking: None,
            tool_calls: Vec::new(),
            finish_reason: "max_tokens".into(),
            usage: IrUsage {
                input_tokens: 1,
                output_tokens: 2,
                ..Default::default()
            },
        };
        assert_eq!(
            to_anthropic_messages_response(&resp)["stop_reason"],
            "max_tokens"
        );
        assert_eq!(
            to_openai_chat_response(&resp)["choices"][0]["finish_reason"],
            "length"
        );
    }

    #[test]
    fn tool_call_and_result_ids_stay_consistent_for_long_ids() {
        let long_id = format!("call_{}", "x".repeat(80));
        // Responses: function_call 与 function_call_output 的 call_id 必须归一化一致
        let req = parse_openai_responses_request(&json!({
            "model": "m",
            "input": [
                {"type": "function_call", "call_id": long_id, "name": "read_file", "arguments": "{}"},
                {"type": "function_call_output", "call_id": long_id, "output": "body"}
            ]
        }))
        .unwrap();
        let tc_id = match &req.messages[0].parts[0] {
            IrPart::ToolCall { id, .. } => id.clone(),
            _ => panic!("expect tool call"),
        };
        let tr_id = match &req.messages[1].parts[0] {
            IrPart::ToolResult { call_id, .. } => call_id.clone(),
            _ => panic!("expect tool result"),
        };
        assert_eq!(tc_id, tr_id);
        assert_eq!(tc_id, normalize_tool_call_id(&long_id));

        // Anthropic: tool_use 与 tool_result 的 id 必须归一化一致
        let req2 = parse_anthropic_messages_request(&json!({
            "model": "m",
            "messages": [
                {"role": "assistant", "content": [{"type": "tool_use", "id": long_id, "name": "read_file", "input": {}}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": long_id, "content": "body"}]}
            ]
        }))
        .unwrap();
        let a = match &req2.messages[0].parts[0] {
            IrPart::ToolCall { id, .. } => id.clone(),
            _ => panic!("expect tool use"),
        };
        let b = match &req2.messages[1].parts[0] {
            IrPart::ToolResult { call_id, .. } => call_id.clone(),
            _ => panic!("expect tool result"),
        };
        assert_eq!(a, b);
    }

    #[test]
    fn responses_sse_and_json_emit_full_lifecycle_and_function_calls() {
        let resp = IrResponse {
            id: "r1".into(),
            model: "hy4flash-free".into(),
            text: "Checking file".into(),
            thinking: None,
            tool_calls: vec![(
                "call_1".into(),
                "read_file".into(),
                "{\"path\":\"README.md\"}".into(),
            )],
            finish_reason: "tool_calls".into(),
            usage: IrUsage {
                input_tokens: 10,
                output_tokens: 5,
                ..Default::default()
            },
        };

        let json_out = to_openai_responses_response(&resp);
        let output = json_out["output"].as_array().unwrap();
        assert_eq!(output.len(), 2);
        assert_eq!(output[0]["type"], "message");
        assert_eq!(output[0]["content"][0]["type"], "output_text");
        assert_eq!(output[0]["content"][0]["text"], "Checking file");
        assert_eq!(output[1]["type"], "function_call");
        assert_eq!(output[1]["call_id"], "call_1");
        assert_eq!(output[1]["name"], "read_file");

        let sse = to_openai_responses_sse(&resp);
        let p_created = sse.find("event: response.created").unwrap();
        let p_in_prog = sse.find("event: response.in_progress").unwrap();
        let p_item_add = sse.find("event: response.output_item.added").unwrap();
        let p_part_add = sse.find("event: response.content_part.added").unwrap();
        let p_txt_delta = sse.find("event: response.output_text.delta").unwrap();
        let p_txt_done = sse.find("event: response.output_text.done").unwrap();
        let p_part_done = sse.find("event: response.content_part.done").unwrap();
        let p_item_done = sse.find("event: response.output_item.done").unwrap();
        let p_fc_delta = sse
            .find("event: response.function_call_arguments.delta")
            .unwrap();
        let p_fc_done = sse
            .find("event: response.function_call_arguments.done")
            .unwrap();
        let p_completed = sse.find("event: response.completed").unwrap();

        assert!(p_created < p_in_prog);
        assert!(p_in_prog < p_item_add);
        assert!(p_item_add < p_part_add);
        assert!(p_part_add < p_txt_delta);
        assert!(p_txt_delta < p_txt_done);
        assert!(p_txt_done < p_part_done);
        assert!(p_part_done < p_item_done);
        assert!(p_item_done < p_fc_delta);
        assert!(p_fc_delta < p_fc_done);
        assert!(p_fc_done < p_completed);
    }

    #[test]
    fn responses_response_keeps_thinking_as_reasoning_item() {
        let resp = IrResponse {
            id: "r2".into(),
            model: "m".into(),
            text: "答案".into(),
            thinking: Some("先想一下".into()),
            tool_calls: vec![],
            finish_reason: "stop".into(),
            usage: IrUsage {
                input_tokens: 1,
                output_tokens: 2,
                ..Default::default()
            },
        };
        let json_out = to_openai_responses_response(&resp);
        let output = json_out["output"].as_array().unwrap();
        assert_eq!(output[0]["type"], "reasoning", "{json_out}");
        assert_eq!(output[0]["summary"][0]["text"], "先想一下");
        assert_eq!(output[1]["type"], "message", "{json_out}");
        assert_eq!(output[1]["content"][0]["text"], "答案");
    }

    /// 回归：SSE 合成曾整个跳过 reasoning item，导致流式事件的 output_index 与
    /// `response.completed.response.output` 的下标错位，且客户端收不到思考增量。
    #[test]
    fn responses_sse_keeps_reasoning_and_keeps_indices_aligned() {
        let resp = IrResponse {
            id: "r3".into(),
            model: "m".into(),
            text: "答案".into(),
            thinking: Some("先想一下".into()),
            tool_calls: vec![(
                "call_9".into(),
                "read_file".into(),
                "{\"path\":\"a\"}".into(),
            )],
            finish_reason: "tool_calls".into(),
            usage: IrUsage {
                input_tokens: 1,
                output_tokens: 2,
                ..Default::default()
            },
        };
        let sse = to_openai_responses_sse(&resp);

        // 按 (event, data) 解析，避免依赖 JSON 键序
        let mut events: Vec<(String, Value)> = Vec::new();
        let mut cur: Option<String> = None;
        for line in sse.lines() {
            if let Some(name) = line.strip_prefix("event: ") {
                cur = Some(name.trim().to_string());
            } else if let Some(data) = line.strip_prefix("data: ") {
                if let (Some(name), Ok(v)) = (cur.clone(), serde_json::from_str::<Value>(data)) {
                    events.push((name, v));
                }
            }
        }

        // 1) 思考增量必须下发
        let delta = events
            .iter()
            .find(|(name, _)| name == "response.reasoning_summary_text.delta")
            .map(|(_, v)| v.clone())
            .expect("必须下发 reasoning 增量");
        assert_eq!(delta["delta"], "先想一下");
        assert_eq!(delta["output_index"], 0, "reasoning 占 output[0]");

        // 2) 各 item 的 output_index 与完成事件里的 output 下标一一对齐
        let added: Vec<(u64, String)> = events
            .iter()
            .filter(|(name, _)| name == "response.output_item.added")
            .map(|(_, v)| {
                (
                    v["output_index"].as_u64().unwrap_or(9),
                    v["item"]["type"].as_str().unwrap_or("").to_string(),
                )
            })
            .collect();
        assert_eq!(
            added,
            vec![
                (0, "reasoning".to_string()),
                (1, "message".to_string()),
                (2, "function_call".to_string()),
            ],
            "流式 output_index 必须与 completed.output 顺序一致"
        );

        // 3) completed 里的 output 顺序与流式事件一致
        let completed = events
            .iter()
            .find(|(name, _)| name == "response.completed")
            .map(|(_, v)| v.clone())
            .expect("completed 帧");
        let output = completed["response"]["output"]
            .as_array()
            .expect("output 数组");
        assert_eq!(output.len(), 3, "{completed}");
        assert_eq!(output[0]["type"], "reasoning", "{completed}");
        assert_eq!(output[1]["type"], "message", "{completed}");
        assert_eq!(output[2]["type"], "function_call", "{completed}");
        assert_eq!(output[2]["call_id"], "call_9", "{completed}");
    }

    #[test]
    fn anthropic_and_openai_chat_preserve_thinking_and_tool_calls() {
        let resp = IrResponse {
            id: "a1".into(),
            model: "deepseek-v4".into(),
            text: "Using tool".into(),
            thinking: Some("hmm".into()),
            tool_calls: vec![("toolu_1".into(), "bash".into(), "{\"cmd\":\"ls\"}".into())],
            finish_reason: "tool_calls".into(),
            usage: IrUsage {
                input_tokens: 12,
                output_tokens: 8,
                ..Default::default()
            },
        };

        let anth_json = to_anthropic_messages_response(&resp);
        assert_eq!(anth_json["stop_reason"], "tool_use");
        assert_eq!(anth_json["content"][0]["type"], "thinking");
        assert_eq!(anth_json["content"][1]["type"], "text");
        assert_eq!(anth_json["content"][2]["type"], "tool_use");
        assert_eq!(anth_json["content"][2]["id"], "toolu_1");

        let anth_sse = to_anthropic_messages_sse(&resp);
        assert!(anth_sse.contains("thinking_delta"));
        assert!(anth_sse.contains("text_delta"));
        assert!(anth_sse.contains("\"type\":\"tool_use\""));
        assert!(anth_sse.contains("input_json_delta"));
        assert!(anth_sse.contains("\"stop_reason\":\"tool_use\""));

        let chat_json = to_openai_chat_response(&resp);
        assert_eq!(chat_json["choices"][0]["finish_reason"], "tool_calls");
        assert_eq!(
            chat_json["choices"][0]["message"]["reasoning_content"],
            "hmm"
        );
        assert_eq!(
            chat_json["choices"][0]["message"]["tool_calls"][0]["id"],
            "toolu_1"
        );

        let chat_sse = to_openai_chat_sse(&resp);
        assert!(chat_sse.contains("\"reasoning_content\":\"hmm\""));
        assert!(chat_sse.contains("\"tool_calls\""));
        assert!(chat_sse.contains("\"index\":0"));
        assert!(chat_sse.contains("\"finish_reason\":\"tool_calls\""));
        assert!(chat_sse.contains("\"usage\""));
    }

    #[test]
    fn parallel_tool_results_merge_and_responses_items_normalize() {
        let req = json!({
            "model": "claude-sonnet-4-6",
            "tools": [{ "type": "function", "name": "read_file", "parameters": { "type": "object" } }],
            "tool_choice": { "type": "function", "name": "read_file" },
            "input": [
                { "role": "developer", "content": "Be concise." },
                { "role": "user", "content": "Read both" },
                { "role": "assistant", "content": "Reading..." },
                { "type": "function_call", "call_id": "c1", "name": "read_file", "arguments": "{\"p\":\"a\"}" },
                { "type": "function_call", "call_id": "c2", "name": "read_file", "arguments": "{\"p\":\"b\"}" },
                { "type": "function_call_output", "call_id": "c1", "output": "ok1" },
                { "type": "function_call_output", "call_id": "c2", "output": "ok2" }
            ]
        });
        let ir = parse_openai_responses_request(&req).expect("parse responses");
        assert_eq!(ir.system_prompt.as_deref(), Some("Be concise."));
        assert_eq!(ir.messages.len(), 4); // user, assistant (text + 2 calls), tool c1, tool c2
        assert_eq!(ir.messages[1].role, IrRole::Assistant);
        assert_eq!(ir.messages[1].parts.len(), 3);

        let anth = to_upstream_anthropic_body(&ir, "claude-sonnet-4-6", false, None);
        assert_eq!(anth["tool_choice"]["type"], "tool");
        assert_eq!(anth["tool_choice"]["name"], "read_file");
        let msgs = anth["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3); // user -> assistant -> single merged user with 2 tool_results
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[2]["role"], "user");
        assert_eq!(msgs[2]["content"].as_array().unwrap().len(), 2);

        let openai = to_upstream_openai_chat_body(&ir, "gpt-5", false, None);
        assert_eq!(openai["tool_choice"]["type"], "function");
        assert_eq!(openai["tool_choice"]["function"]["name"], "read_file");
    }

    #[test]
    fn openai_chat_with_tools_and_image_encodes_to_responses_with_constraints() {
        let chat = parse_openai_chat_request(&json!({
            "model": "gpt-5.4",
            "temperature": 0.7,
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": "Inspect this screenshot" },
                        { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
                    ]
                }
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "read file",
                    "parameters": { "type": "object", "properties": {} }
                }
            }],
            "tool_choice": "required"
        }))
        .unwrap();
        assert!(chat.has_images());

        let constraints = EgressConstraints {
            must_stream: true,
            requires_instructions: true,
            disallow_store: true,
            strip_temperature_on_reasoning: true,
            ..Default::default()
        };
        let body =
            to_upstream_openai_responses_body(&chat, "gpt-5.4", false, Some(&constraints), None);
        assert_eq!(body["model"], "gpt-5.4");
        assert_eq!(body["stream"], true);
        assert_eq!(body["store"], false);
        assert!(body["instructions"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(body.get("temperature").is_none());
        assert_eq!(body["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["name"], "read_file");
        assert_eq!(body["tool_choice"], "required");
        assert_eq!(body["input"][0]["content"][0]["type"], "input_text");
        assert_eq!(body["input"][0]["content"][1]["type"], "input_image");
        assert_eq!(
            body["input"][0]["content"][1]["image_url"],
            "data:image/png;base64,AAAA"
        );
    }

    #[test]
    fn parses_thinking_modes_from_all_three_protocols() {
        let chat = parse_openai_chat_request(&json!({
            "model": "m", "messages": [], "reasoning_effort": "high"
        }))
        .unwrap();
        assert_eq!(
            chat.thinking,
            Some(ThinkingMode::Effort(ReasoningEffort::High))
        );

        let chat_budget = parse_openai_chat_request(&json!({
            "model": "m", "messages": [],
            "thinking": { "type": "enabled", "budget_tokens": 4096 }
        }))
        .unwrap();
        assert_eq!(chat_budget.thinking, Some(ThinkingMode::Budget(4096)));

        let anth = parse_anthropic_messages_request(&json!({
            "model": "m", "max_tokens": 8192, "messages": [],
            "thinking": { "type": "enabled", "budget_tokens": 2048 }
        }))
        .unwrap();
        assert_eq!(anth.thinking, Some(ThinkingMode::Budget(2048)));

        let resp = parse_openai_responses_request(&json!({
            "model": "m", "input": [], "reasoning": { "effort": "low" }
        }))
        .unwrap();
        assert_eq!(
            resp.thinking,
            Some(ThinkingMode::Effort(ReasoningEffort::Low))
        );

        let off = parse_openai_chat_request(&json!({
            "model": "m", "messages": [], "reasoning_effort": "none"
        }))
        .unwrap();
        assert_eq!(off.thinking, Some(ThinkingMode::Off));
    }

    #[test]
    fn upstream_builders_emit_thinking_and_clamp_budget() {
        let ir = parse_openai_chat_request(&json!({
            "model": "m",
            "messages": [{ "role": "user", "content": "hi" }],
            "max_tokens": 2048,
            "temperature": 0.2
        }))
        .unwrap();

        let chat = to_upstream_openai_chat_body(&ir, "m", true, Some("high"));
        assert_eq!(chat["reasoning_effort"], "high");
        assert!(chat.get("temperature").is_none());

        let resp = to_upstream_openai_responses_body(&ir, "m", true, None, Some("low"));
        assert_eq!(resp["reasoning"]["effort"], "low");

        let anth = to_upstream_anthropic_body(&ir, "m", true, Some(8192));
        assert_eq!(anth["thinking"]["budget_tokens"], 8192);
        // 预算必须小于 max_tokens，自动抬升到 budget + 1024
        assert_eq!(anth["max_tokens"], 9216u64);
        assert!(anth.get("temperature").is_none());
    }

    #[test]
    fn truncated_response_with_tool_calls_keeps_length_finish_reason() {
        let mut resp = IrResponse {
            id: "r1".into(),
            model: "m".into(),
            text: String::new(),
            thinking: None,
            tool_calls: vec![("call_1".into(), "bash".into(), "{\"cmd\":\"ls\"}".into())],
            finish_reason: "length".into(),
            usage: IrUsage::default(),
        };
        let chat = to_openai_chat_response(&resp);
        assert_eq!(chat["choices"][0]["finish_reason"], "length");
        let anth = to_anthropic_messages_response(&resp);
        assert_eq!(anth["stop_reason"], "max_tokens");

        // 正常结束但有工具调用时仍报 tool_calls / tool_use。
        resp.finish_reason = "stop".into();
        let chat = to_openai_chat_response(&resp);
        assert_eq!(chat["choices"][0]["finish_reason"], "tool_calls");
        let anth = to_anthropic_messages_response(&resp);
        assert_eq!(anth["stop_reason"], "tool_use");
    }

    #[test]
    fn parses_responses_json_and_sse_back_into_chat_and_anthropic() {
        let resp_json = json!({
            "id": "resp_abc123",
            "object": "response",
            "status": "completed",
            "output": [
                { "type": "reasoning", "summary": [{ "type": "summary_text", "text": "thinking..." }] },
                { "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Done." }] },
                { "type": "function_call", "call_id": "call_99", "name": "bash", "arguments": "{\"cmd\":\"pwd\"}" }
            ],
            "usage": { "input_tokens": 15, "output_tokens": 9 }
        });
        let ir = parse_openai_responses_json(&resp_json, "gpt-5.4").expect("responses json");
        assert_eq!(ir.text, "Done.");
        assert_eq!(ir.thinking.as_deref(), Some("thinking..."));
        assert_eq!(ir.tool_calls.len(), 1);
        assert_eq!(ir.tool_calls[0].0, "call_99");

        let chat = to_openai_chat_response(&ir);
        assert_eq!(chat["choices"][0]["message"]["content"], "Done.");
        assert_eq!(
            chat["choices"][0]["message"]["tool_calls"][0]["id"],
            "call_99"
        );

        let anth = to_anthropic_messages_response(&ir);
        assert_eq!(anth["stop_reason"], "tool_use");

        let sse_raw = to_openai_responses_sse(&ir);
        let ir_from_sse = parse_openai_responses_sse(&sse_raw, "gpt-5.4").expect("responses sse");
        assert_eq!(ir_from_sse.text, "Done.");
        assert_eq!(ir_from_sse.tool_calls.len(), 1);
        assert_eq!(ir_from_sse.tool_calls[0].1, "bash");
    }

    #[test]
    fn incomplete_response_distinguishes_content_filter_from_max_tokens() {
        let filtered = json!({
            "id": "resp_1",
            "status": "incomplete",
            "incomplete_details": { "reason": "content_filter" },
            "output": [{ "type": "message", "content": [{ "type": "output_text", "text": "" }] }]
        });
        let ir = parse_openai_responses_json(&filtered, "gpt-5.4").expect("json");
        assert_eq!(ir.finish_reason, "content_filter");

        let truncated = json!({
            "id": "resp_2",
            "status": "incomplete",
            "incomplete_details": { "reason": "max_output_tokens" },
            "output": []
        });
        let ir = parse_openai_responses_json(&truncated, "gpt-5.4").expect("json");
        assert_eq!(ir.finish_reason, "max_tokens");

        // 缺少 incomplete_details 时保持既有兜底：按截断处理。
        let unknown = json!({ "id": "resp_3", "status": "incomplete", "output": [] });
        let ir = parse_openai_responses_json(&unknown, "gpt-5.4").expect("json");
        assert_eq!(ir.finish_reason, "max_tokens");
    }

    #[test]
    fn cache_reported_distinguishes_zero_report_from_absent_field() {
        let without = extract_usage_auto(&json!({
            "usage": { "prompt_tokens": 100, "completion_tokens": 5 }
        }))
        .unwrap();
        assert!(!without.cache_reported);

        let zero = extract_usage_auto(&json!({
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 5,
                "prompt_tokens_details": { "cached_tokens": 0 }
            }
        }))
        .unwrap();
        assert!(zero.cache_reported);
        assert_eq!(zero.cache_read_tokens, 0);
    }

    #[test]
    fn magpie_cache_unknown_flag_is_extracted_from_chat_and_anthropic_usage() {
        let chat = extract_usage_auto(&json!({
            "usage": {
                "prompt_tokens": 1717,
                "completion_tokens": 2,
                "magpie_cache_unknown": true
            }
        }))
        .unwrap();
        assert!(chat.cache_unknown);

        let anth = extract_usage_from_value(
            &json!({
                "usage": {
                    "input_tokens": 5,
                    "output_tokens": 1,
                    "magpie_cache_unknown": true
                }
            }),
            WireProtocolKind::AnthropicMessages,
        )
        .unwrap();
        assert!(anth.cache_unknown);

        let counted = extract_usage_auto(&json!({
            "usage": {
                "prompt_tokens": 1717,
                "completion_tokens": 2,
                "prompt_tokens_details": { "cached_tokens": 0 }
            }
        }))
        .unwrap();
        assert!(!counted.cache_unknown);
    }

    #[test]
    fn extract_usage_normalizes_cache_tokens_across_protocols() {
        // Anthropic: input_tokens 不含 cache_read/cache_write
        let anth = json!({
            "usage": {
                "input_tokens": 200,
                "output_tokens": 50,
                "cache_read_input_tokens": 800,
                "cache_creation_input_tokens": 100
            }
        });
        let u_anth = extract_usage_from_value(&anth, WireProtocolKind::AnthropicMessages).unwrap();
        assert_eq!(u_anth.input_tokens, 200);
        assert_eq!(u_anth.cache_read_tokens, 800);
        assert_eq!(u_anth.cache_write_tokens, 100);
        assert_eq!(u_anth.output_tokens, 50);
        assert!(u_anth.measured);

        // OpenAI Chat: prompt_tokens 已包含 cached_tokens，需扣除避免分母重复
        let oai = json!({
            "usage": {
                "prompt_tokens": 1000,
                "completion_tokens": 80,
                "prompt_tokens_details": { "cached_tokens": 750 },
                "completion_tokens_details": { "reasoning_tokens": 30 }
            }
        });
        let u_oai = extract_usage_from_value(&oai, WireProtocolKind::OpenaiChat).unwrap();
        assert_eq!(u_oai.input_tokens, 250);
        assert_eq!(u_oai.cache_read_tokens, 750);
        assert_eq!(u_oai.output_tokens, 80);
        assert_eq!(u_oai.reasoning_tokens, 30);

        // OpenAI Responses: input_tokens 已包含 cached_tokens
        let resp = json!({
            "response": {
                "usage": {
                    "input_tokens": 500,
                    "output_tokens": 40,
                    "input_tokens_details": { "cached_tokens": 400 },
                    "output_tokens_details": { "reasoning_tokens": 15 }
                }
            }
        });
        let u_resp = extract_usage_from_value(&resp, WireProtocolKind::OpenaiResponses).unwrap();
        assert_eq!(u_resp.input_tokens, 100);
        assert_eq!(u_resp.cache_read_tokens, 400);
        assert_eq!(u_resp.output_tokens, 40);
        assert_eq!(u_resp.reasoning_tokens, 15);
    }

    #[test]
    fn extract_usage_auto_detects_protocol_without_double_deduction() {
        let anth = json!({
            "type": "message",
            "usage": {
                "input_tokens": 200,
                "output_tokens": 50,
                "cache_read_input_tokens": 800
            }
        });
        let u_anth = extract_usage_auto(&anth).unwrap();
        assert_eq!(u_anth.input_tokens, 200);
        assert_eq!(u_anth.cache_read_tokens, 800);

        let oai = json!({
            "usage": {
                "prompt_tokens": 1000,
                "completion_tokens": 80,
                "prompt_tokens_details": { "cached_tokens": 750 }
            }
        });
        let u_oai = extract_usage_auto(&oai).unwrap();
        assert_eq!(u_oai.input_tokens, 250);
        assert_eq!(u_oai.cache_read_tokens, 750);

        let resp = json!({
            "response": {
                "usage": {
                    "input_tokens": 500,
                    "output_tokens": 40,
                    "input_tokens_details": { "cached_tokens": 400 }
                }
            }
        });
        let u_resp = extract_usage_auto(&resp).unwrap();
        assert_eq!(u_resp.input_tokens, 100);
        assert_eq!(u_resp.cache_read_tokens, 400);
    }

    #[test]
    fn to_upstream_openai_chat_body_sets_include_usage_only_when_streaming() {
        let ir = parse_openai_responses_request(&json!({
            "model": "gpt-5",
            "input": "hi"
        }))
        .unwrap();
        let streamed = to_upstream_openai_chat_body(&ir, "gpt-5", true, None);
        assert_eq!(streamed["stream_options"]["include_usage"], json!(true));
        let non_streamed = to_upstream_openai_chat_body(&ir, "gpt-5", false, None);
        assert!(non_streamed.get("stream_options").is_none());
    }

    #[test]
    fn buffered_serializers_preserve_prompt_cache_and_reasoning_usage() {
        let resp = IrResponse {
            id: "r1".into(),
            model: "gpt-5".into(),
            text: "ok".into(),
            thinking: None,
            tool_calls: Vec::new(),
            finish_reason: "stop".into(),
            usage: IrUsage {
                input_tokens: 200,
                output_tokens: 50,
                cache_read_tokens: 800,
                cache_write_tokens: 100,
                reasoning_tokens: 20,
                ..Default::default()
            },
        };

        let chat = to_openai_chat_response(&resp);
        assert_eq!(chat["usage"]["prompt_tokens"], json!(1100));
        assert_eq!(chat["usage"]["total_tokens"], json!(1150));
        assert_eq!(
            chat["usage"]["prompt_tokens_details"]["cached_tokens"],
            json!(800)
        );
        assert_eq!(
            chat["usage"]["completion_tokens_details"]["reasoning_tokens"],
            json!(20)
        );

        let responses = to_openai_responses_response(&resp);
        assert_eq!(responses["usage"]["input_tokens"], json!(1100));
        assert_eq!(responses["usage"]["total_tokens"], json!(1150));
        assert_eq!(
            responses["usage"]["input_tokens_details"]["cached_tokens"],
            json!(800)
        );
        assert_eq!(
            responses["usage"]["output_tokens_details"]["reasoning_tokens"],
            json!(20)
        );

        let anth = to_anthropic_messages_response(&resp);
        assert_eq!(anth["usage"]["input_tokens"], json!(200));
        assert_eq!(anth["usage"]["cache_read_input_tokens"], json!(800));
        assert_eq!(anth["usage"]["cache_creation_input_tokens"], json!(100));

        let chat_sse = to_openai_chat_sse(&resp);
        assert!(chat_sse.contains("\"prompt_tokens\":1100"));
        assert!(chat_sse.contains("\"cached_tokens\":800"));

        let anth_sse = to_anthropic_messages_sse(&resp);
        assert!(anth_sse.contains("\"cache_read_input_tokens\":800"));
        assert!(anth_sse.contains("\"cache_creation_input_tokens\":100"));
    }
}
