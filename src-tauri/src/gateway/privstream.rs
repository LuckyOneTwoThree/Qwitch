//! 私有协议上游的逐帧 SSE 转换（Trae CN / Qoder CN）。
//!
//! Trae CN / Qoder CN 的对话上游是各家 IDE agent 的私有 SSE：正文、思考与工具调用
//! 混在同一种事件里。网关原先的做法是「读全量 → 整段转成 OpenAI
//! `chat.completion.chunk` → 合成一个一次性响应」，于是客户端（Codex / Claude Code）
//! 看到的正文永远是**一整块一次性出现**——上游明明在逐帧吐字，网关却把它压成了
//! 一个整包。
//!
//! 这里改成「边收上游事件、边转换、边下发」：
//!
//! - [`SseBlockReader`] 把上游字节流切成完整事件块（容忍 CRLF 与跨 chunk 的半截事件）；
//! - Trae 事件按 [`super::trae::trae_event_parts`] 的字段语义拆成正文 / 思考 / 原生调用；
//! - Qoder 事件先剥外层信封，内层本身就是标准 OpenAI chunk；
//! - 正文里混进来的工具调用标记（DSML / `<tool_call>`）由 [`TextHold`] 扣住，
//!   流尾再决定它是「结构化调用」还是「普通文本」。
//!
//! 转换结果与原先的整段转换**语义等价**，区别只在于到达时间：正文按上游增量逐块
//! 下发；工具调用仍在流尾整块下发（Trae 的参数分片要先合并成完整 JSON，客户端才对得上）。

use serde_json::{json, Value};
use uuid::Uuid;

use super::textcalls::{has_marker_start, split_text_calls, MarkerStartScanner, TextCall};

/// 单个上游 SSE 事件块的字节上限（防止畸形流无限撑爆内存）。
const MAX_SSE_BLOCK_BYTES: usize = 8 * 1024 * 1024;

/// 预读上游首帧的等待上限。
///
/// 必须覆盖实测最坏首字延迟：Trae / Qoder 冷启动或长思考时首帧也可能到几十秒，
/// 过短会把健康账号的正常慢启动误判成故障（错误响应 → 冷却 → 故障转移）。
const PEEK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

// ---------------------------------------------------------------------------
// SSE 分块
// ---------------------------------------------------------------------------

/// 增量 SSE 事件块读取器。
///
/// 上游按空行切事件；这里容忍 CRLF、跨 chunk 的半截事件与跨 chunk 的多字节字符
/// （按字节切分，只在事件块完整时才解码成字符串）。
///
/// 已切出但还没被消费的事件块留在队列里：预读（peek）阶段只「看」不「吃」，
/// 否则同一个 chunk 里决定性事件之后的块会被丢掉——上游那一轮的后续内容就凭空
/// 消失了（表现为正文只剩第一段）。
#[derive(Debug, Default)]
pub(crate) struct SseBlockReader {
    buf: Vec<u8>,
    /// 已切出、尚未消费的事件块
    pending: std::collections::VecDeque<String>,
    /// 缓冲超过上限：说明上游没给空行分隔（或畸形流），必须中断而不是无限攒内存。
    overflowed: bool,
}

impl SseBlockReader {
    /// 推入一段上游字节，把新切出的事件块放进队列。
    pub(crate) fn push(&mut self, chunk: &[u8]) {
        // CR 不会出现在 UTF-8 多字节序列里，逐字节丢弃是安全的；
        // 统一之后只需要找 "\n\n" 一种分帧符。
        self.buf
            .extend(chunk.iter().copied().filter(|b| *b != b'\r'));
        let mut cursor = 0usize;
        while let Some(rel) = find_subslice(&self.buf[cursor..], b"\n\n") {
            let end = cursor + rel + 2;
            self.pending
                .push_back(String::from_utf8_lossy(&self.buf[cursor..end]).to_string());
            cursor = end;
        }
        if cursor > 0 {
            self.buf.drain(..cursor);
        }
        if self.buf.len() > MAX_SSE_BLOCK_BYTES {
            self.overflowed = true;
        }
    }

    /// 取走一个已切出、尚未消费的事件块。
    pub(crate) fn pop_block(&mut self) -> Option<String> {
        self.pending.pop_front()
    }

    /// 已切出、尚未消费的事件块（只读视图）。
    pub(crate) fn pending(&self) -> &std::collections::VecDeque<String> {
        &self.pending
    }

    /// 上游流结束：残留的半块也算一个事件（上游没给结尾空行时很常见）。
    pub(crate) fn finish(&mut self) {
        if self.buf.iter().all(|b| b.is_ascii_whitespace()) {
            self.buf.clear();
            return;
        }
        let text = String::from_utf8_lossy(&self.buf).to_string();
        self.buf.clear();
        self.pending.push_back(text);
    }

    /// 缓冲是否已经超限。
    pub(crate) fn overflowed(&self) -> bool {
        self.overflowed
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

// ---------------------------------------------------------------------------
// 预读
// ---------------------------------------------------------------------------

/// 预读上游流的结果。
pub(crate) struct PeekResult {
    /// 首个事件块就是错误时的错误信息
    pub(crate) error: Option<(Option<String>, String)>,
    /// 是否已经读到流尾
    pub(crate) eof: bool,
}

/// 预读上游流，直到出现第一个「有内容或出错」的事件块。
///
/// 为什么要预读：Trae / Qoder 出错时也回 HTTP 200（`event:error` / 信封里的
/// `statusCodeValue != 200`），此时响应头还没发给客户端，必须先把错误变成真正的
/// 非 2xx 响应，交给上层的 429 / 鉴权 / HttpError 分支处理（必要时切换账号重试）。
/// 一旦开始下发正文就改不了状态码了，所以错误必须在这一步拦住。
///
/// **预读只看不吃**：已切出的事件块仍留在读取器队列里，由转换任务按序消费。
/// 预读阶段把块「取走」会让同一 chunk 里决定性事件之后的块凭空消失。
pub(crate) async fn peek_upstream_stream<F, G>(
    resp: &mut reqwest::Response,
    reader: &mut SseBlockReader,
    detect_error: F,
    is_decisive: G,
) -> Result<PeekResult, String>
where
    F: Fn(&str) -> Option<(Option<String>, String)>,
    G: Fn(&str) -> bool,
{
    let deadline = tokio::time::Instant::now() + PEEK_TIMEOUT;
    let mut total_bytes: u64 = 0;
    loop {
        // 已收到的块里只要有一个是错误，就必须立刻报出来（否则错误会被当成正文）。
        for block in reader.pending() {
            if let Some(err) = detect_error(block) {
                return Ok(PeekResult {
                    error: Some(err),
                    eof: false,
                });
            }
        }
        // 队列里只要有决定性事件（正文/出错）就可以开始下发了。
        //
        // 必须扫**整个队列**而不是只看队首：Trae 的首块往往是 `event:metadata` /
        // `event:timing_cost` / `event:progress_notice` 这类控制事件，它们永远不会
        // 变成决定性事件。只看队首会让预读一路读到流尾，把整段上游响应吞进队列，
        // 结果就是「上游明明在逐帧吐字、客户端却一次性收到」——正是本轮要消灭的现象。
        if reader.pending().iter().any(|b| is_decisive(b)) {
            return Ok(PeekResult {
                error: None,
                eof: false,
            });
        }
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err(format!(
                "Timed out waiting for the first upstream frame ({}s)",
                PEEK_TIMEOUT.as_secs()
            ));
        }
        let remain = deadline - now;
        match tokio::time::timeout(remain, resp.chunk()).await {
            Err(_) => {
                return Err(format!(
                    "Timed out waiting for the first upstream frame ({}s)",
                    PEEK_TIMEOUT.as_secs()
                ))
            }
            Ok(Err(e)) => {
                return Err(format!(
                    "Failed to read the upstream stream: {}",
                    super::io_frames::format_reqwest_error_chain(e)
                ))
            }
            Ok(Ok(None)) => {
                reader.finish();
                for block in reader.pending() {
                    if let Some(err) = detect_error(block) {
                        return Ok(PeekResult {
                            error: Some(err),
                            eof: true,
                        });
                    }
                }
                return Ok(PeekResult {
                    error: None,
                    eof: true,
                });
            }
            Ok(Ok(Some(bytes))) => {
                total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                if total_bytes > super::io_frames::MAX_UPSTREAM_BODY {
                    return Err("Upstream stream response exceeded the size limit".to_string());
                }
                reader.push(&bytes);
                if reader.overflowed() {
                    return Err("Upstream SSE frame exceeded the size limit".to_string());
                }
            }
        }
    }
}
// ---------------------------------------------------------------------------
// 正文扣留（工具调用标记）
// ---------------------------------------------------------------------------

/// 正文扣留缓冲。
///
/// 有些上游不把调用放进结构化 `tool_calls`，而是让模型把调用**写进正文**
/// （DSML 标记 / `<tool_call>` JSON 块）。这类正文不能原样下发：客户端只认结构化
/// 调用，整段标记会被当成普通回复显示。
///
/// 做法与 `textguard` 一致：命中标记前把正文扣住，等流尾再决定它是「结构化调用」
/// 还是「普通文本」；一旦开始扣留就一直扣到流结束（标记可能跨帧，边收边发会把半截
/// 标签漏出去）。
pub(crate) struct TextHold {
    tool_names: Vec<String>,
    /// 已开始扣留正文
    holding: bool,
    held: String,
    /// 扣留缓冲的增量标记扫描器
    scan: MarkerStartScanner,
    /// 已经下发过的正文里是否出现过非空白字符
    has_non_ws: bool,
}

impl TextHold {
    pub(crate) fn new(tool_names: Vec<String>) -> Self {
        Self {
            tool_names,
            holding: false,
            held: String::new(),
            scan: MarkerStartScanner::new(),
            has_non_ws: false,
        }
    }

    /// 收到一段正文增量，返回应当**立刻**下发的正文（可能为空）。
    pub(crate) fn push(&mut self, text: &str) -> String {
        if text.is_empty() {
            return String::new();
        }
        if self.tool_names.is_empty() {
            self.note_text(text);
            return text.to_string();
        }
        if !self.holding {
            if !has_marker_start(text) {
                self.note_text(text);
                return text.to_string();
            }
            self.holding = true;
            self.held.clear();
            self.held.push_str(text);
            self.scan = MarkerStartScanner::new();
            return String::new();
        }
        self.held.push_str(text);
        // 扣留期间每帧都要判一次「整份缓冲是否还像标记」：攒出来的内容证明它不是
        // 标记（比如正好在一行 `a <` 处断帧）时立刻放回；超过 8 MiB 上限也放回以防内存膨胀。
        if self.held.len() <= 8 * 1024 * 1024 && self.scan.check(&self.held) {
            return String::new();
        }
        let held = std::mem::take(&mut self.held);
        self.holding = false;
        self.scan = MarkerStartScanner::new();
        self.note_text(&held);
        held
    }

    /// 流尾结算：把扣住的正文拆成「正文 + 结构化调用」。
    ///
    /// `native_present` 表示上游已经用结构化通道给了调用：此时正文里的标记只剥掉，
    /// 不再重复下发同一次调用。
    pub(crate) fn finish(&mut self, native_present: bool) -> (String, Vec<TextCall>) {
        let held = std::mem::take(&mut self.held);
        self.holding = false;
        self.scan = MarkerStartScanner::new();
        let split = split_text_calls(&held, &self.tool_names);
        self.note_text(&split.text);
        if native_present {
            (split.text, Vec::new())
        } else {
            (split.text, split.calls)
        }
    }

    /// 不消费地看一眼扣住的内容会被拆成什么（用于「这一轮是不是空回合」的判定）。
    pub(crate) fn peek(&self) -> (String, Vec<TextCall>) {
        if self.held.is_empty() {
            return (String::new(), Vec::new());
        }
        let split = split_text_calls(&self.held, &self.tool_names);
        (split.text, split.calls)
    }

    /// 丢弃扣留缓冲（追问重发时用：第一轮的正文要整个作废）。
    pub(crate) fn reset(&mut self) {
        self.holding = false;
        self.held.clear();
        self.scan = MarkerStartScanner::new();
        self.has_non_ws = false;
    }

    fn note_text(&mut self, text: &str) {
        if !self.has_non_ws && text.chars().any(|c| !c.is_whitespace()) {
            self.has_non_ws = true;
        }
    }
}

// ---------------------------------------------------------------------------
// OpenAI chunk 帧
// ---------------------------------------------------------------------------

/// OpenAI `chat.completion.chunk` 帧构造器。
pub(crate) struct ChunkWriter {
    id: String,
    created: i64,
    model: String,
}

impl ChunkWriter {
    pub(crate) fn new(prefix: &str, model: &str) -> Self {
        Self {
            id: format!(
                "chatcmpl-{prefix}-{}",
                &Uuid::new_v4().simple().to_string()[..12]
            ),
            created: chrono::Utc::now().timestamp(),
            model: model.to_string(),
        }
    }

    /// 造一帧 chunk。`finish_reason` 传 `Value::Null` 表示「还没结束」。
    pub(crate) fn frame(
        &self,
        delta: Value,
        finish_reason: Value,
        usage: Option<&Value>,
    ) -> Vec<u8> {
        let mut payload = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish_reason }],
        });
        if let Some(u) = usage {
            payload["usage"] = u.clone();
        }
        format!("data: {payload}\n\n").into_bytes()
    }
}

/// 收尾帧：`finish_reason` + usage。
fn finish_bytes(chunks: &ChunkWriter, finish_reason: &str, usage: Option<&Value>) -> Vec<u8> {
    chunks.frame(json!({}), Value::String(finish_reason.to_string()), usage)
}

/// `[DONE]` 结束标记。
fn done_bytes() -> Vec<u8> {
    b"data: [DONE]\n\n".to_vec()
}

/// 中断时下发的一帧结构化错误。
///
/// 必须走 SSE 数据帧而不是直接断流：跨协议 relay 只认内容事件，错误帧被静默丢弃后
/// 客户端会把这一轮判成「成功但内容为空」，既不重试、观测页也看不到错误。
fn error_frame(message: &str) -> Vec<u8> {
    let payload = json!({
        "error": {
            "message": message,
            "type": "upstream_stream_interrupted",
            "code": "upstream_stream_interrupted",
        }
    });
    format!("data: {payload}\n\n").into_bytes()
}

// ---------------------------------------------------------------------------
// 转换任务的输出通道
// ---------------------------------------------------------------------------

/// 转换结果的出口：把字节块投递给下游的响应体。
pub(crate) struct SseSink {
    tx: tokio::sync::mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
}

impl SseSink {
    /// 投递一批字节。返回 false 表示客户端已经断开，调用方应尽快收摊。
    pub(crate) async fn send(&self, bytes: Vec<u8>) -> bool {
        if bytes.is_empty() {
            return true;
        }
        self.tx.send(Ok(bytes)).await.is_ok()
    }

    /// 等待客户端断开（响应体接收端被丢弃）。
    pub(crate) async fn closed(&self) {
        self.tx.closed().await;
    }
}

/// 建一条 SSE 响应体通道：返回「写入端」与最终的响应。
pub(crate) fn sse_channel() -> (
    SseSink,
    tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
) {
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(64);
    (SseSink { tx }, rx)
}

/// 用通道收尾的字节流包一个 200 SSE 响应。
pub(crate) fn sse_response(
    rx: tokio::sync::mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
) -> Result<reqwest::Response, String> {
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    let http_resp = http::Response::builder()
        .status(reqwest::StatusCode::OK)
        .header("content-type", "text/event-stream; charset=utf-8")
        .header("cache-control", "no-cache")
        .body(reqwest::Body::wrap_stream(stream))
        .map_err(|e| format!("ERR_PRIVSTREAM_SSE_CONSTRUCT_FAILED|{e}"))?;
    Ok(reqwest::Response::from(http_resp))
}

// ---------------------------------------------------------------------------
// Trae
// ---------------------------------------------------------------------------

fn merge_usage_into(
    target: &mut serde_json::Map<String, Value>,
    source: serde_json::Map<String, Value>,
) {
    for (k, v) in source {
        match (target.get_mut(&k), v) {
            (Some(Value::Number(n)), Value::Number(m)) => {
                if let (Some(x), Some(y)) = (n.as_u64(), m.as_u64()) {
                    *n = serde_json::Number::from(x.saturating_add(y));
                }
            }
            (Some(Value::Object(inner)), Value::Object(other)) => {
                merge_usage_into(inner, other);
            }
            (Some(existing), other) => {
                *existing = other;
            }
            (None, other) => {
                target.insert(k, other);
            }
        }
    }
}

fn merge_usage_values(a: Option<Value>, b: Option<Value>) -> Option<Value> {
    match (a, b) {
        (None, None) => None,
        (Some(v), None) | (None, Some(v)) => Some(v),
        (Some(Value::Object(mut a)), Some(Value::Object(b))) => {
            merge_usage_into(&mut a, b);
            Some(Value::Object(a))
        }
        (Some(_), Some(b)) => Some(b),
    }
}

/// Trae 原生 SSE → OpenAI chunk 的逐帧转换器。
pub(crate) struct TraeStreamWriter {
    chunks: ChunkWriter,
    tool_names: Vec<String>,
    hold: TextHold,
    /// 原生结构化调用（分片合并后的累积结果，流尾整块下发）
    native: Vec<super::trae::TraeNativeCall>,
    /// 上游给的结束原因
    finish_reason: Option<String>,
    usage: Option<Value>,
    carried_usage: Option<Value>,
    /// 是否见过上游的终止事件
    terminated: bool,
}

impl TraeStreamWriter {
    pub(crate) fn new(model: &str, tool_names: Vec<String>) -> Self {
        Self {
            chunks: ChunkWriter::new("trae", model),
            tool_names: tool_names.clone(),
            hold: TextHold::new(tool_names),
            native: Vec::new(),
            finish_reason: None,
            usage: None,
            carried_usage: None,
            terminated: false,
        }
    }

    /// 首帧：声明 assistant 角色。
    pub(crate) fn role_frame(&self) -> Vec<u8> {
        self.chunks.frame(
            json!({ "role": "assistant", "content": "" }),
            Value::Null,
            None,
        )
    }

    /// 吃一个上游事件块，返回要下发的字节。
    pub(crate) fn on_block(&mut self, block: &str) -> Vec<u8> {
        let (event, data_line) = super::trae::trae_event_of(block);
        if data_line.is_empty() {
            return Vec::new();
        }
        if data_line == "[DONE]" {
            self.terminated = true;
            return Vec::new();
        }
        let Ok(v) = serde_json::from_str::<Value>(&data_line) else {
            return Vec::new();
        };
        // 只有 output 事件承载模型增量；metadata/timing_cost/extra_info/token_usage/done
        // 等控制事件不能当正文读（extra_info.content 是全量答案 JSON，会污染输出）。
        let is_output = event == "output" || event.is_empty();
        if !is_output {
            self.apply_control_event(&event, &v);
            return Vec::new();
        }
        let parts = super::trae::trae_event_parts(&v);
        let mut out = Vec::new();
        if let Some(r) = parts.reasoning {
            out.extend(
                self.chunks
                    .frame(json!({ "reasoning_content": r }), Value::Null, None),
            );
        }
        if !parts.text.is_empty() && !super::trae::trae_is_ide_progress(&parts.text) {
            let ready = self.hold.push(&parts.text);
            if !ready.is_empty() {
                out.extend(
                    self.chunks
                        .frame(json!({ "content": ready }), Value::Null, None),
                );
            }
        }
        if !parts.tool_calls.is_empty() {
            // 原生调用在流尾整块下发：参数要先合并成完整 JSON，客户端才对得上。
            super::trae::merge_trae_native_calls(&mut self.native, &parts.tool_calls);
        }
        if let Some(u) = v.get("usage").and_then(super::trae::tokens_of_trae) {
            self.usage = Some(u);
        }
        if let Some(fr) = v.get("finish_reason").and_then(Value::as_str) {
            self.terminated = true;
            self.finish_reason = Some(super::trae::trae_normalize_finish_reason(fr));
        }
        out
    }

    /// 控制事件（token_usage / done / finish_reason）。
    fn apply_control_event(&mut self, event: &str, v: &Value) {
        if event == "token_usage" {
            if let Some(u) = super::trae::tokens_of_trae(v) {
                self.usage = Some(u);
            }
        }
        if matches!(event, "done" | "response_done" | "stream_done") {
            self.terminated = true;
            if let Some(u) = v.get("usage").and_then(super::trae::tokens_of_trae) {
                self.usage = Some(u);
            }
        }
        if let Some(fr) = v.get("finish_reason").and_then(Value::as_str) {
            self.terminated = true;
            self.finish_reason = Some(super::trae::trae_normalize_finish_reason(fr));
        }
    }

    /// 这一轮是不是「什么都没写」：没有正文、没有原生调用、文本反解也没得出调用。
    ///
    /// Trae 偶尔只思考就收尾，客户端会判空响应、整轮作废（Agent 场景还要重发
    /// 16k+ 上下文）。网关内追问一次更省，且能保住已有的思考。
    pub(crate) fn is_empty_turn(&self) -> bool {
        if !self.native.is_empty() {
            return false;
        }
        let (text, calls) = self.hold.peek();
        !self.hold.has_non_ws && text.trim().is_empty() && calls.is_empty()
    }

    /// 追问重发前把上一轮的状态作废（正文/调用/结束原因以新一轮为准）。
    pub(crate) fn reset_for_retry(&mut self) {
        self.hold.reset();
        self.native.clear();
        self.finish_reason = None;
        self.carried_usage = merge_usage_values(self.carried_usage.take(), self.usage.take());
        self.terminated = false;
    }

    /// 正常收尾：正文 + 调用 + 结束帧 + `[DONE]`。
    pub(crate) fn settle(&mut self) -> Vec<u8> {
        let native_present = !self.native.is_empty();
        let (text, calls) = self.hold.finish(native_present);
        let mut out = Vec::new();
        if !text.is_empty() {
            out.extend(
                self.chunks
                    .frame(json!({ "content": text }), Value::Null, None),
            );
        }
        let mut finish_reason = self
            .finish_reason
            .clone()
            .unwrap_or_else(|| "stop".to_string());
        if !self.terminated {
            // 上游没给终止事件（done / [DONE] / 显式 finish_reason）就断了：这一轮是
            // 截断的。照旧发 finish_reason:"stop" 会让客户端把半截回复当完整回合写进
            // 会话历史，按 OpenAI 语义改成 "length"。
            eprintln!(
                "Qwitch Trae 上游流缺少终止事件，按截断处理（finish_reason=length，model={}）",
                self.chunks.model
            );
            finish_reason = "length".to_string();
        }
        if native_present {
            out.extend(self.native_tool_call_frames());
            if !matches!(finish_reason.as_str(), "length" | "content_filter") {
                finish_reason = "tool_calls".to_string();
            }
        } else if !calls.is_empty() {
            out.extend(self.text_tool_call_frames(&calls));
            if !matches!(finish_reason.as_str(), "length" | "content_filter") {
                finish_reason = "tool_calls".to_string();
            }
        }
        let usage = merge_usage_values(self.carried_usage.take(), self.usage.take());
        out.extend(finish_bytes(&self.chunks, &finish_reason, usage.as_ref()));
        out.extend(done_bytes());
        out
    }

    /// 中断收尾：把已解析出的正文与调用补发，但**不**补发 `finish_reason` 收尾帧。
    ///
    /// 中断场景下调用方随后会补一帧结构化 error；若这里也发正常收尾帧，客户端会据
    /// 首个 `finish_reason` 判定本轮已完成并落历史，随后的 error 帧被忽略。
    pub(crate) fn settle_aborted(&mut self) -> Vec<u8> {
        let native_present = !self.native.is_empty();
        let (text, calls) = self.hold.finish(native_present);
        let mut out = Vec::new();
        if !text.is_empty() {
            out.extend(
                self.chunks
                    .frame(json!({ "content": text }), Value::Null, None),
            );
        }
        if native_present {
            out.extend(self.native_tool_call_frames());
        } else if !calls.is_empty() {
            out.extend(self.text_tool_call_frames(&calls));
        }
        out
    }

    /// 原生调用的下发帧：与 OpenAI 流式工具调用同形（首帧给 id/name，次帧给参数）。
    fn native_tool_call_frames(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, call) in self.native.iter().enumerate() {
            if call.name.is_empty() {
                continue;
            }
            let index = call.index.unwrap_or(i as u64);
            let call_id = if call.id.is_empty() {
                format!("call_{}", &Uuid::new_v4().simple().to_string()[..12])
            } else {
                call.id.clone()
            };
            let name = super::declared_tool_name(&self.tool_names, &call.name);
            out.extend(self.chunks.frame(
                json!({ "tool_calls": [{
                    "index": index,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": name, "arguments": "" },
                }]}),
                Value::Null,
                None,
            ));
            out.extend(self.chunks.frame(
                json!({ "tool_calls": [{
                    "index": index,
                    "function": { "arguments": call.arguments },
                }]}),
                Value::Null,
                None,
            ));
        }
        out
    }

    /// 正文反解出来的调用：同形下发。
    fn text_tool_call_frames(&self, calls: &[TextCall]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, call) in calls.iter().enumerate() {
            let call_id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
            out.extend(self.chunks.frame(
                json!({ "tool_calls": [{
                    "index": i,
                    "id": call_id,
                    "type": "function",
                    "function": { "name": call.name, "arguments": "" },
                }]}),
                Value::Null,
                None,
            ));
            out.extend(self.chunks.frame(
                json!({ "tool_calls": [{
                    "index": i,
                    "function": { "arguments": call.arguments },
                }]}),
                Value::Null,
                None,
            ));
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Trae 转换任务
// ---------------------------------------------------------------------------

/// Trae 私有 SSE → OpenAI chunk 的逐帧转换任务。
pub(crate) async fn run_trae_stream(
    resp: reqwest::Response,
    reader: SseBlockReader,
    mut writer: TraeStreamWriter,
    sink: SseSink,
    retry_ctx: Option<super::trae::TraeRetryCtx>,
    trace_path: Option<std::path::PathBuf>,
    follow_up: Option<super::FollowUpTracker>,
) {
    if !sink.send(writer.role_frame()).await {
        return;
    }
    let mut reader = reader;
    let mut resp = Some(resp);
    let mut retried = false;
    let mut follow_up_started: Option<std::time::Instant> = None;
    // 排障落盘：把上游原始事件块追加到指定文件（只在本地排障时开）。
    let trace_file = trace_path.and_then(|p| {
        let _ = std::fs::write(&p, b"");
        std::fs::OpenOptions::new().append(true).open(&p).ok()
    });
    let dump = |block: &str| {
        if let Some(f) = trace_file.as_ref() {
            use std::io::Write;
            let mut f = f;
            let _ = f.write_all(block.as_bytes());
            let _ = f.write_all(b"\n");
        }
    };

    loop {
        let mut interrupted: Option<String> = None;
        // 预读阶段切出的事件块在这里按序消费
        while let Some(block) = reader.pop_block() {
            dump(&block);
            if let Some((_, msg)) = super::trae::trae_block_error(&block) {
                interrupted = Some(msg);
                break;
            }
            let out = writer.on_block(&block);
            if !sink.send(out).await {
                return;
            }
        }
        // 继续读上游直到流尾
        let mut total_bytes: u64 = 0;
        if interrupted.is_none() {
            if let Some(r) = resp.as_mut() {
                // 下游保活：TextHold 把正文扣到流尾等场景下，转换输出可长达数分钟
                // 零字节，客户端会因长静默断连。这里与 mod.rs 的 relay 保活同节奏
                // （15s 一帧 SSE 注释），只在等上游 chunk 时插入。注意保活 tick
                // **不重置**空闲超时：上游真断流仍按 SSE_RELAY_IDLE_TIMEOUT 判定。
                let mut keepalive =
                    tokio::time::interval(super::sse_frames::SSE_CLIENT_KEEPALIVE_INTERVAL);
                keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                keepalive.tick().await; // 第一个 tick 立即完成，消费掉
                let mut idle_deadline =
                    tokio::time::Instant::now() + super::io_frames::SSE_RELAY_IDLE_TIMEOUT;
                'read_trae: loop {
                    tokio::select! {
                        _ = sink.closed() => {
                            return;
                        }
                        _ = keepalive.tick() => {
                            if !sink.send(b": keep-alive\n\n".to_vec()).await {
                                return;
                            }
                        }
                        item = r.chunk() => {
                            match item {
                                Ok(Some(bytes)) => {
                                    idle_deadline =
                                        tokio::time::Instant::now() + super::io_frames::SSE_RELAY_IDLE_TIMEOUT;
                                    total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                                    if total_bytes > super::io_frames::MAX_UPSTREAM_BODY {
                                        interrupted = Some("ERR_GATEWAY_STREAM_SIZE_LIMIT".to_string());
                                        break 'read_trae;
                                    }
                                    reader.push(&bytes);
                                    while let Some(block) = reader.pop_block() {
                                        dump(&block);
                                        if let Some((_, msg)) = super::trae::trae_block_error(&block) {
                                            interrupted = Some(msg);
                                            break 'read_trae;
                                        }
                                        let out = writer.on_block(&block);
                                        if !sink.send(out).await {
                                            return;
                                        }
                                    }
                                    if reader.overflowed() {
                                        interrupted = Some("ERR_GATEWAY_SSE_FRAME_LIMIT".to_string());
                                        break 'read_trae;
                                    }
                                }
                                Ok(None) => break 'read_trae,
                                Err(e) => {
                                    interrupted = Some(format!(
                                        "ERR_GATEWAY_STREAM_TRUNCATED|{}",
                                        super::io_frames::format_reqwest_error_chain(e)
                                    ));
                                    break 'read_trae;
                                }
                            }
                        }
                        _ = tokio::time::sleep_until(idle_deadline) => {
                            interrupted = Some(super::io_frames::SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                            break 'read_trae;
                        }
                    }
                }
                if interrupted.is_none() {
                    reader.finish();
                    while let Some(block) = reader.pop_block() {
                        dump(&block);
                        if let Some((_, msg)) = super::trae::trae_block_error(&block) {
                            interrupted = Some(msg);
                            break;
                        }
                        let out = writer.on_block(&block);
                        if !sink.send(out).await {
                            return;
                        }
                    }
                }
            }
        }
        if let Some(msg) = interrupted {
            if let Some(started) = follow_up_started.take() {
                if let Some(tracker) = follow_up.as_ref() {
                    tracker.record(super::FollowUpRecord {
                        latency_ms: started.elapsed().as_millis() as u64,
                        detail: "ERR_GATEWAY_EMPTY_TURN_FOLLOW_UP|interrupted".into(),
                    });
                }
            }
            // 上游中断：补发已解析出的正文与调用，但不伪造正常收尾，随后给一帧错误。
            let tail = writer.settle_aborted();
            if !sink.send(tail).await {
                return;
            }
            sink.send(error_frame(&msg)).await;
            return;
        }
        // 空回合兜底：模型只思考、没写正文也没发调用就收尾。客户端会判 EMPTY_RESPONSE
        // 并退避重试，但它要重发整段（Agent 场景 16k+）上下文；在网关内追问一次更省。
        // 追问只有一次，再空就照实交回给客户端。
        if !retried && writer.is_empty_turn() {
            if let Some(ctx) = retry_ctx.as_ref() {
                retried = true;
                writer.reset_for_retry();
                let started = std::time::Instant::now();
                match tokio::select! {
                    _ = sink.closed() => return,
                    res = retry_trae_turn(ctx) => res,
                } {
                    Ok((r2, rd2)) => {
                        follow_up_started = Some(started);
                        resp = Some(r2);
                        reader = rd2;
                        continue;
                    }
                    Err(_) => {
                        if let Some(tracker) = follow_up.as_ref() {
                            tracker.record(super::FollowUpRecord {
                                latency_ms: started.elapsed().as_millis() as u64,
                                detail: "ERR_GATEWAY_EMPTY_TURN_FOLLOW_UP|failed".into(),
                            });
                        }
                        // 追问失败：照实交回空回合，客户端自己决定要不要重试。
                    }
                }
            }
        }
        if let Some(started) = follow_up_started.take() {
            let still_empty = writer.is_empty_turn();
            if let Some(tracker) = follow_up.as_ref() {
                tracker.record(super::FollowUpRecord {
                    latency_ms: started.elapsed().as_millis() as u64,
                    detail: format!(
                        "ERR_GATEWAY_EMPTY_TURN_FOLLOW_UP|{}",
                        if still_empty { "empty" } else { "ok" }
                    ),
                });
            }
        }
        let tail = writer.settle();
        sink.send(tail).await;
        return;
    }
}

/// 追问一次：重发同一对话（换 `request_id`），并预读新流的首帧。
async fn retry_trae_turn(
    ctx: &super::trae::TraeRetryCtx,
) -> Result<(reqwest::Response, SseBlockReader), String> {
    let mut retry_body = ctx.body.clone();
    // request_id 每请求唯一，重发必须换新的（session_id 保持不变，仍是同一对话）
    retry_body["request_id"] = json!(Uuid::new_v4().to_string());
    if let Some(msgs) = retry_body.get_mut("messages").and_then(Value::as_array_mut) {
        msgs.push(json!({
            "role": "user",
            "content": super::trae::trae_text_blocks(super::trae::TRAE_THINK_ON),
        }));
        // Trae 不接受相邻同角色消息，合并规则与正常请求一致
        let merged = super::trae::merge_trae_consecutive_roles(std::mem::take(msgs));
        *msgs = merged;
    }
    let mut resp = super::io_frames::send_with_head_timeout(
        super::trae::trae_request_builder(ctx, &retry_body),
        "Trae follow-up ",
    )
    .await?;
    if !resp.status().is_success() {
        return Err(format!(
            "Trae follow-up returned HTTP {}",
            resp.status().as_u16()
        ));
    }
    let mut reader = SseBlockReader::default();
    let peek = peek_upstream_stream(
        &mut resp,
        &mut reader,
        super::trae::trae_block_error,
        super::trae::trae_block_is_decisive,
    )
    .await?;
    if let Some((code, msg)) = peek.error {
        return Err(format!(
            "Trae follow-up failed: {} ({})",
            msg,
            code.unwrap_or_default()
        ));
    }
    Ok((resp, reader))
}

// ---------------------------------------------------------------------------
// Qoder
// ---------------------------------------------------------------------------

/// Qoder 私有 SSE → OpenAI chunk 的逐帧转换器。
///
/// Qoder 的外层信封是 `{statusCodeValue, body:"<OpenAI chunk JSON 字符串>"}`，
/// 剥掉信封后内层本身就是标准 OpenAI chunk：正文、思考、工具调用都能直接透传。
pub(crate) struct QoderStreamWriter {
    chunks: ChunkWriter,
    tool_names: Vec<String>,
    hold: TextHold,
    /// 上游是否用结构化通道给了调用
    saw_native: bool,
    /// 旧式 `delta.function_call`（单调用、无 index/id）的补 id
    legacy_call_id: Option<String>,
    finish_reason: Option<Value>,
    usage: Option<Value>,
}

impl QoderStreamWriter {
    pub(crate) fn new(model: &str, tool_names: Vec<String>) -> Self {
        Self {
            chunks: ChunkWriter::new("qoder", model),
            tool_names: tool_names.clone(),
            hold: TextHold::new(tool_names),
            saw_native: false,
            legacy_call_id: None,
            finish_reason: None,
            usage: None,
        }
    }

    /// 首帧：声明 assistant 角色。
    pub(crate) fn role_frame(&self) -> Vec<u8> {
        self.chunks.frame(
            json!({ "role": "assistant", "content": "" }),
            Value::Null,
            None,
        )
    }

    /// 吃一个上游事件块，返回要下发的字节。
    pub(crate) fn on_block(&mut self, block: &str) -> Vec<u8> {
        let (_, data_line) = super::trae::trae_event_of(block);
        if data_line.is_empty() {
            return Vec::new();
        }
        let Ok(env) = serde_json::from_str::<Value>(&data_line) else {
            return Vec::new();
        };
        let inner = env.get("body").and_then(Value::as_str).unwrap_or("");
        if inner.trim() == "[DONE]" {
            return Vec::new();
        }
        let Ok(chunk) = serde_json::from_str::<Value>(inner.trim()) else {
            return Vec::new();
        };
        // usage 既可能挂在有 choices 的帧上，也可能在只带 usage 的 choices:[] 帧上
        if let Some(u) = chunk.get("usage").filter(|u| !u.is_null()) {
            self.usage = Some(u.clone());
        }
        let delta = chunk
            .pointer("/choices/0/delta")
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(f) = chunk
            .pointer("/choices/0/finish_reason")
            .filter(|f| f.is_string())
        {
            self.finish_reason = Some(f.clone());
        }
        let mut out = Vec::new();
        if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str) {
            if !r.is_empty() {
                out.extend(
                    self.chunks
                        .frame(json!({ "reasoning_content": r }), Value::Null, None),
                );
            }
        }
        // 结构化调用可能挂在 `delta.tool_calls`（OpenAI 形状），也可能被上游提到
        // `choices[0].tool_calls`（部分兼容层这么发）；两种都当原生通道透传
        let native_calls = delta
            .get("tool_calls")
            .or_else(|| chunk.pointer("/choices/0/tool_calls"))
            .filter(|v| v.as_array().is_some_and(|arr| !arr.is_empty()))
            .cloned();
        if let Some(tc) = native_calls {
            self.saw_native = true;
            out.extend(
                self.chunks
                    .frame(json!({ "tool_calls": tc }), Value::Null, None),
            );
        } else if let Some(fc) = delta.get("function_call").filter(|v| v.is_object()) {
            // 单调用旧形态：首片给 id/name，后续片只给 arguments
            self.saw_native = true;
            let name = fc.get("name").and_then(Value::as_str).unwrap_or("");
            let args = super::tool_arguments_to_string(fc.get("arguments"), "");
            if self.legacy_call_id.is_some() {
                if !args.is_empty() {
                    out.extend(self.chunks.frame(
                        json!({ "tool_calls": [{ "index": 0, "function": { "arguments": args } }] }),
                        Value::Null,
                        None,
                    ));
                }
            } else if !name.is_empty() {
                let id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                self.legacy_call_id = Some(id.clone());
                out.extend(self.chunks.frame(
                    json!({ "tool_calls": [{
                        "index": 0, "id": id, "type": "function",
                        "function": { "name": super::declared_tool_name(&self.tool_names, name), "arguments": "" },
                    }]}),
                    Value::Null,
                    None,
                ));
                if !args.is_empty() {
                    out.extend(self.chunks.frame(
                        json!({ "tool_calls": [{ "index": 0, "function": { "arguments": args } }] }),
                        Value::Null,
                        None,
                    ));
                }
            }
        }
        if let Some(c) = delta.get("content").and_then(Value::as_str) {
            if !c.is_empty() {
                let ready = self.hold.push(c);
                if !ready.is_empty() {
                    out.extend(
                        self.chunks
                            .frame(json!({ "content": ready }), Value::Null, None),
                    );
                }
            }
        }
        out
    }

    /// 正常收尾：正文 + 调用 + 结束帧 + `[DONE]`。
    pub(crate) fn settle(&mut self) -> Vec<u8> {
        let native_present = self.saw_native;
        let (text, calls) = self.hold.finish(native_present);
        let mut out = Vec::new();
        if !text.is_empty() {
            out.extend(
                self.chunks
                    .frame(json!({ "content": text }), Value::Null, None),
            );
        }
        let mut finish = self.finish_reason.clone();
        let preserve_finish = matches!(
            finish.as_ref().and_then(Value::as_str),
            Some("length" | "max_tokens" | "content_filter" | "refusal")
        );
        if !native_present && !calls.is_empty() {
            for (i, call) in calls.iter().enumerate() {
                let call_id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                out.extend(self.chunks.frame(
                    json!({ "tool_calls": [{
                        "index": i, "id": call_id, "type": "function",
                        "function": { "name": call.name, "arguments": "" }}]}),
                    Value::Null,
                    None,
                ));
                out.extend(self.chunks.frame(
                    json!({ "tool_calls": [{
                        "index": i, "function": { "arguments": call.arguments }}]}),
                    Value::Null,
                    None,
                ));
            }
            if !preserve_finish {
                finish = Some(json!("tool_calls"));
            }
        }
        // 原生通道给了调用 → 结束原因必须**无条件**标成 tool_calls。
        //
        // 上游 Qoder 常常在已经给出结构化调用之后仍然报 `finish_reason:"stop"`；
        // 旧实现只在「上游完全没报结束原因」时才纠正，于是这类回合以 stop 收尾。
        // 客户端按 OpenAI 语义把 stop 当成「本轮没有工具调用」→ 整条工具调用被丢弃，
        // Agent 卡住不执行（Trae 路径一直是无条件纠正的，这里对齐）。
        if native_present && !preserve_finish {
            finish = Some(json!("tool_calls"));
        }
        let finish = finish.unwrap_or_else(|| json!("stop"));
        out.extend(finish_bytes(
            &self.chunks,
            finish.as_str().unwrap_or("stop"),
            self.usage.as_ref(),
        ));
        out.extend(done_bytes());
        out
    }

    /// 中断收尾：补发已解析出的正文与工具调用，但不伪造收尾帧。
    pub(crate) fn settle_aborted(&mut self) -> Vec<u8> {
        let native_present = self.saw_native;
        let (text, calls) = self.hold.finish(native_present);
        let mut out = Vec::new();
        if !text.is_empty() {
            out.extend(
                self.chunks
                    .frame(json!({ "content": text }), Value::Null, None),
            );
        }
        if !native_present && !calls.is_empty() {
            for (i, call) in calls.iter().enumerate() {
                let call_id = format!("call_{}", &Uuid::new_v4().simple().to_string()[..12]);
                out.extend(self.chunks.frame(
                    json!({ "tool_calls": [{
                        "index": i, "id": call_id, "type": "function",
                        "function": { "name": call.name, "arguments": "" }}]}),
                    Value::Null,
                    None,
                ));
                out.extend(self.chunks.frame(
                    json!({ "tool_calls": [{
                        "index": i, "function": { "arguments": call.arguments }}]}),
                    Value::Null,
                    None,
                ));
            }
        }
        out
    }
}

/// Qoder 私有 SSE → OpenAI chunk 的逐帧转换任务。
pub(crate) async fn run_qoder_stream(
    resp: reqwest::Response,
    reader: SseBlockReader,
    mut writer: QoderStreamWriter,
    sink: SseSink,
) {
    if !sink.send(writer.role_frame()).await {
        return;
    }
    let mut reader = reader;
    let mut resp = Some(resp);
    let mut total_bytes: u64 = 0;
    let mut interrupted: Option<String> = None;
    while let Some(block) = reader.pop_block() {
        if let Some((_, msg)) = super::qoder::qoder_block_error(&block) {
            interrupted = Some(msg);
            break;
        }
        let out = writer.on_block(&block);
        if !sink.send(out).await {
            return;
        }
    }
    if interrupted.is_none() {
        if let Some(r) = resp.as_mut() {
            // 下游保活：与 run_trae_stream 同款（15s 一帧 SSE 注释，不重置空闲超时）。
            let mut keepalive =
                tokio::time::interval(super::sse_frames::SSE_CLIENT_KEEPALIVE_INTERVAL);
            keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            keepalive.tick().await; // 第一个 tick 立即完成，消费掉
            let mut idle_deadline =
                tokio::time::Instant::now() + super::io_frames::SSE_RELAY_IDLE_TIMEOUT;
            'read_qoder: loop {
                tokio::select! {
                    _ = sink.closed() => {
                        return;
                    }
                    _ = keepalive.tick() => {
                        if !sink.send(b": keep-alive\n\n".to_vec()).await {
                            return;
                        }
                    }
                    item = r.chunk() => {
                        match item {
                            Ok(Some(bytes)) => {
                                idle_deadline =
                                    tokio::time::Instant::now() + super::io_frames::SSE_RELAY_IDLE_TIMEOUT;
                                total_bytes = total_bytes.saturating_add(bytes.len() as u64);
                                if total_bytes > super::io_frames::MAX_UPSTREAM_BODY {
                                    interrupted = Some("ERR_GATEWAY_STREAM_SIZE_LIMIT".to_string());
                                    break 'read_qoder;
                                }
                                reader.push(&bytes);
                                while let Some(block) = reader.pop_block() {
                                    if let Some((_, msg)) = super::qoder::qoder_block_error(&block) {
                                        interrupted = Some(msg);
                                        break 'read_qoder;
                                    }
                                    let out = writer.on_block(&block);
                                    if !sink.send(out).await {
                                        return;
                                    }
                                }
                                if reader.overflowed() {
                                    interrupted = Some("ERR_GATEWAY_SSE_FRAME_LIMIT".to_string());
                                    break 'read_qoder;
                                }
                            }
                            Ok(None) => break 'read_qoder,
                            Err(e) => {
                                interrupted = Some(format!(
                                    "ERR_GATEWAY_STREAM_TRUNCATED|{}",
                                    super::io_frames::format_reqwest_error_chain(e)
                                ));
                                break 'read_qoder;
                            }
                        }
                    }
                    _ = tokio::time::sleep_until(idle_deadline) => {
                        interrupted = Some(super::io_frames::SSE_IDLE_TIMEOUT_MESSAGE.to_string());
                        break 'read_qoder;
                    }
                }
            }
            if interrupted.is_none() {
                reader.finish();
                while let Some(block) = reader.pop_block() {
                    if let Some((_, msg)) = super::qoder::qoder_block_error(&block) {
                        interrupted = Some(msg);
                        break;
                    }
                    let out = writer.on_block(&block);
                    if !sink.send(out).await {
                        return;
                    }
                }
            }
        }
    }
    if let Some(msg) = interrupted {
        let tail = writer.settle_aborted();
        if !sink.send(tail).await {
            return;
        }
        sink.send(error_frame(&msg)).await;
        return;
    }
    let tail = writer.settle();
    sink.send(tail).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 把一段 OpenAI SSE 归约成可比较的摘要。
    ///
    /// 逐帧路径与整段路径的 `id` / `created` 不同、帧的切分也不同，但**语义**必须
    /// 完全一致：正文、思考、工具调用、结束原因。
    #[derive(Debug, Default, PartialEq)]
    struct Summary {
        content: String,
        reasoning: String,
        calls: Vec<(String, String, String)>,
        finish: String,
    }

    fn summarize(sse: &str) -> Summary {
        let mut s = Summary::default();
        for line in sse.lines() {
            let Some(data) = line.strip_prefix("data: ") else {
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
            {
                s.content.push_str(c);
            }
            if let Some(r) = v
                .pointer("/choices/0/delta/reasoning_content")
                .and_then(Value::as_str)
            {
                s.reasoning.push_str(r);
            }
            for (_idx, id, name, args) in super::super::relay::openai_frame_tool_calls(&v) {
                // 调用 id 是每次新生成的随机值，比较时只保留「有没有 id」
                s.calls.push((
                    if id.is_empty() { "" } else { "<id>" }.to_string(),
                    name,
                    args,
                ));
            }
            if let Some(f) = v
                .pointer("/choices/0/finish_reason")
                .and_then(Value::as_str)
                .filter(|f| !f.is_empty())
            {
                s.finish = f.to_string();
            }
        }
        s
    }

    fn feed_trae(raw: &str, tool_names: &[&str]) -> String {
        let names: Vec<String> = tool_names.iter().map(|s| s.to_string()).collect();
        let mut writer = TraeStreamWriter::new("m", names);
        let mut out = writer.role_frame();
        let mut reader = SseBlockReader::default();
        reader.push(raw.as_bytes());
        reader.finish();
        while let Some(block) = reader.pop_block() {
            out.extend(writer.on_block(&block));
        }
        out.extend(writer.settle());
        String::from_utf8_lossy(&out).to_string()
    }

    fn feed_qoder(raw: &str, tool_names: &[&str]) -> String {
        let names: Vec<String> = tool_names.iter().map(|s| s.to_string()).collect();
        let mut writer = QoderStreamWriter::new("m", names);
        let mut out = writer.role_frame();
        let mut reader = SseBlockReader::default();
        reader.push(raw.as_bytes());
        reader.finish();
        while let Some(block) = reader.pop_block() {
            out.extend(writer.on_block(&block));
        }
        out.extend(writer.settle());
        String::from_utf8_lossy(&out).to_string()
    }

    const TRAE_SAMPLE: &str = concat!(
        "event: output\ndata: {\"response\":\"\",\"reasoning_content\":\"思考\"}\n\n",
        "event: output\ndata: {\"response\":\"豆包\",\"reasoning_content\":\"\"}\n\n",
        "event: output\ndata: {\"response\":\"你好\",\"reasoning_content\":\"\"}\n\n",
        "event: extra_info\ndata: {\"content\":\"{\\\"reasoning_content\\\":\\\"应为噪声\\\"}\"}\n\n",
        "event: token_usage\ndata: {\"prompt_tokens\":9,\"completion_tokens\":4,\"total_tokens\":13}\n\n",
        "event: done\ndata: {\"finish_reason\":\"stop\"}\n\n",
    );

    /// 逐帧路径与整段路径必须给出**同样的语义结果**。
    #[test]
    fn trae_stream_matches_buffered_conversion() {
        let buffered = super::super::trae::render_trae_turn(
            super::super::trae::parse_trae_sse(TRAE_SAMPLE),
            "m",
            &[],
        );
        let streamed = feed_trae(TRAE_SAMPLE, &[]);
        assert_eq!(
            summarize(&streamed),
            summarize(&buffered),
            "逐帧与整段语义不一致\nstreamed:\n{streamed}\nbuffered:\n{buffered}"
        );
        // extra_info 里的全量答案不能混进正文
        assert!(!streamed.contains("应为噪声"), "{streamed}");
        assert!(streamed.contains("豆包"), "{streamed}");
        assert!(streamed.contains("你好"), "{streamed}");
        assert!(streamed.trim_end().ends_with("data: [DONE]"), "{streamed}");
    }

    /// 正文必须逐帧下发：三个 output 事件要产生三段正文，而不是合并成一整块。
    #[test]
    fn trae_stream_emits_text_incrementally() {
        let streamed = feed_trae(TRAE_SAMPLE, &[]);
        let content_chunks = streamed
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .filter(|v| {
                v.pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| !c.is_empty())
            })
            .count();
        assert_eq!(
            content_chunks, 2,
            "正文应按上游增量分块下发，而不是合成一整块：{streamed}"
        );
    }

    /// 正文里写着 DSML 调用时：正文必须先扣住，流尾再转成结构化调用。
    #[test]
    fn trae_stream_holds_dsml_and_emits_tool_call_at_end() {
        let call = concat!(
            "<｜｜DSML｜｜ calls>\n",
            "<｜｜DSML｜｜ invoke name=\"bash\">\n",
            "<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n",
            "</｜｜DSML｜｜ invoke>\n",
            "</｜｜DSML｜｜ calls>"
        );
        let raw = format!(
            "event: output\ndata: {}\n\nevent: done\ndata: {{\"finish_reason\":\"stop\"}}\n\n",
            json!({ "response": call })
        );
        let streamed = feed_trae(&raw, &["bash"]);
        assert!(!streamed.contains("DSML"), "标记不能漏给客户端：{streamed}");
        assert!(streamed.contains("\"tool_calls\""), "{streamed}");
        assert!(streamed.contains("\"name\":\"bash\""), "{streamed}");
        assert!(
            streamed.contains("\"finish_reason\":\"tool_calls\""),
            "{streamed}"
        );
        // 与整段路径一致
        let buffered = super::super::trae::render_trae_turn(
            super::super::trae::parse_trae_sse(&raw),
            "m",
            &["bash".to_string()],
        );
        assert_eq!(summarize(&streamed), summarize(&buffered));
    }

    /// 原生结构化调用：参数分片先合并，流尾整块下发。
    #[test]
    fn trae_stream_merges_native_tool_call_arguments() {
        let raw = concat!(
            "event: output\ndata: {\"response\":\"\",\"tool_calls\":[{\"index\":0,\"id\":\"call_00\",\"type\":\"function\",\"function_call\":{\"name\":\"bash\",\"arguments\":\"{\\\"command\\\":\"}}]}\n\n",
            "event: output\ndata: {\"response\":\"\",\"tool_calls\":[{\"index\":0,\"function_call\":{\"arguments\":\"\\\"pwd\\\"}\"}}]}\n\n",
            "event: done\ndata: {\"finish_reason\":\"stop\"}\n\n",
        );
        let streamed = feed_trae(raw, &["bash"]);
        assert!(streamed.contains("\"name\":\"bash\""), "{streamed}");
        assert!(
            streamed.contains("{\\\"command\\\":\\\"pwd\\\"}"),
            "参数分片必须合并成完整 JSON：{streamed}"
        );
        assert!(
            streamed.contains("\"finish_reason\":\"tool_calls\""),
            "{streamed}"
        );
        let buffered = super::super::trae::render_trae_turn(
            super::super::trae::parse_trae_sse(raw),
            "m",
            &["bash".to_string()],
        );
        assert_eq!(summarize(&streamed), summarize(&buffered));
    }

    const QODER_SAMPLE: &str = concat!(
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"role\\\":\\\"assistant\\\",\\\"content\\\":\\\"\\\"}}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"你好\\\"}}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"content\\\":\\\"世界\\\"}}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[],\\\"usage\\\":{\\\"prompt_tokens\\\":10,\\\"completion_tokens\\\":3,\\\"total_tokens\\\":13}}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"[DONE]\",\"statusCode\":\"OK\"}\n\n",
    );

    #[test]
    fn qoder_stream_matches_buffered_conversion() {
        let buffered = super::super::qoder::qoder_sse_to_openai(QODER_SAMPLE, "m", &[]);
        let streamed = feed_qoder(QODER_SAMPLE, &[]);
        assert_eq!(
            summarize(&streamed),
            summarize(&buffered),
            "逐帧与整段语义不一致\nstreamed:\n{streamed}\nbuffered:\n{buffered}"
        );
        assert!(streamed.contains("你好"), "{streamed}");
        assert!(streamed.contains("世界"), "{streamed}");
        assert!(streamed.trim_end().ends_with("data: [DONE]"), "{streamed}");
    }

    /// 上游给了结构化调用、却又报 `finish_reason:"stop"` 时，结束原因必须**纠正**成
    /// `tool_calls`。
    ///
    /// 旧实现只在「上游完全没报结束原因」时才纠正，于是这类回合以 stop 收尾；
    /// 客户端按 OpenAI 语义把 stop 当成「本轮没有工具调用」→ 整条工具调用被丢弃，
    /// Agent 卡住不执行。
    const QODER_NATIVE_CALL_WITH_STOP: &str = concat!(
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{\\\"tool_calls\\\":[{\\\"index\\\":0,\\\"id\\\":\\\"call_x\\\",\\\"type\\\":\\\"function\\\",\\\"function\\\":{\\\"name\\\":\\\"bash\\\",\\\"arguments\\\":\\\"{}\\\"}}]}}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"{\\\"choices\\\":[{\\\"delta\\\":{},\\\"finish_reason\\\":\\\"stop\\\"}]}\"}\n\n",
        "data: {\"statusCodeValue\":200,\"body\":\"[DONE]\",\"statusCode\":\"OK\"}\n\n",
    );

    #[test]
    fn qoder_native_tool_call_overrides_upstream_stop_finish_reason() {
        let streamed = feed_qoder(QODER_NATIVE_CALL_WITH_STOP, &["bash"]);
        assert!(
            streamed.contains("\"tool_calls\""),
            "原生调用应透传: {streamed}"
        );
        assert!(
            streamed.contains("\"finish_reason\":\"tool_calls\""),
            "有原生调用却以 stop 收尾，客户端会丢弃工具调用: {streamed}"
        );
        assert!(
            !streamed.contains("\"finish_reason\":\"stop\""),
            "结束原因未被纠正: {streamed}"
        );
        // 整段路径必须给出同样的语义
        let buffered = super::super::qoder::qoder_sse_to_openai(
            QODER_NATIVE_CALL_WITH_STOP,
            "m",
            &["bash".to_string()],
        );
        assert!(
            buffered.contains("\"finish_reason\":\"tool_calls\""),
            "整段路径同样要纠正: {buffered}"
        );
        assert_eq!(
            summarize(&streamed),
            summarize(&buffered),
            "逐帧与整段语义不一致\nstreamed:\n{streamed}\nbuffered:\n{buffered}"
        );
    }

    #[test]
    fn qoder_stream_emits_text_incrementally() {
        let streamed = feed_qoder(QODER_SAMPLE, &[]);
        let content_chunks = streamed
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .filter_map(|d| serde_json::from_str::<Value>(d.trim()).ok())
            .filter(|v| {
                v.pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                    .is_some_and(|c| !c.is_empty())
            })
            .count();
        assert_eq!(content_chunks, 2, "正文应按上游增量分块下发：{streamed}");
    }

    /// 普通正文不能被扣住：没有标记就必须立刻下发。
    #[test]
    fn plain_text_is_not_held_back() {
        let mut hold = TextHold::new(vec!["bash".to_string()]);
        assert_eq!(hold.push("你好，世界"), "你好，世界");
        assert_eq!(hold.push("，继续"), "，继续");
    }

    /// 半个标记（正文恰好断在 `<`）必须扣住，等下一帧确认。
    #[test]
    fn partial_marker_is_held_until_resolved() {
        let mut hold = TextHold::new(vec!["bash".to_string()]);
        assert_eq!(hold.push("a <"), "");
        // 证明不是标记后立刻放回
        assert_eq!(hold.push("b"), "a <b");
    }

    /// 事件块读取器必须容忍跨 chunk 的半截事件与 CRLF。
    #[test]
    fn block_reader_handles_split_and_crlf() {
        let mut reader = SseBlockReader::default();
        // 第一个事件块跨 chunk（CRLF 结尾）
        reader.push(b"event: output\r\ndata: {\"a\":1}\r\n\r");
        assert!(
            reader.pending().is_empty(),
            "半截事件不能提前吐出来：{:?}",
            reader.pending()
        );
        reader.push(b"\ndata: {\"b\":2}\n\n");
        assert_eq!(reader.pending().len(), 2, "{:?}", reader.pending());
        let first = reader.pop_block().unwrap();
        assert!(first.contains("\"a\":1"), "{first}");
        let second = reader.pop_block().unwrap();
        assert!(second.contains("\"b\":2"), "{second}");
    }

    #[test]
    fn qoder_settle_aborted_flushes_parsed_tool_calls() {
        let mut writer = QoderStreamWriter::new("gpt-5", vec!["bash".to_string()]);
        let inner = json!({
            "choices": [{
                "delta": {
                    "content": "<tool_call>{\"name\":\"bash\",\"arguments\":{\"cmd\":\"ls\"}}</tool_call>"
                }
            }]
        })
        .to_string();
        let block = format!("data: {}\n\n", json!({ "body": inner }));
        let _ = writer.on_block(&block);
        let aborted = String::from_utf8_lossy(&writer.settle_aborted()).to_string();
        assert!(
            aborted.contains("\"tool_calls\"") && aborted.contains("\"bash\""),
            "中断收尾必须补发已解析的工具调用：{aborted}"
        );
        assert!(
            !aborted.contains("[DONE]"),
            "中断收尾不能伪造 [DONE]：{aborted}"
        );
    }
}
