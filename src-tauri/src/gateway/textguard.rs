//! 流式「文本工具调用」护栏。
//!
//! 同协议透传（`forward_sse_passthrough`）原本是纯字节搬运：上游把工具调用写成正文
//! （DeepSeek 的 DSML 标记），网关原样转给客户端，客户端只认结构化 `tool_calls`，于是
//! 整段标记被当成普通回复显示。本模块把这类帧在透传路径上改写掉。
//!
//! 设计原则是**热路径不解析**：
//! - 没有 `tools` 声明的请求根本不挂护栏；
//! - 挂了护栏也只对「正文里出现标记起点」的帧动手，其余帧逐字节原样转发；
//! - 一旦开始扣留，就一直扣到流结束——标记可能跨帧，边收边发会把半截标签漏出去。

use serde_json::{json, Value};

use super::textcalls::{has_marker_start, split_text_calls, MarkerStartScanner, TextCall};

pub(crate) struct TextCallGuard {
    tool_names: Vec<String>,
    /// 已开始扣留正文
    holding: bool,
    held: String,
    /// 上游自己给了结构化 `tool_calls`：不再从正文反解
    native_calls: bool,
    /// 记下的 chunk 身份，用于合成帧
    id: String,
    created: i64,
    model: String,
    usage: Option<Value>,
    finish_reason: Option<String>,
    finished: bool,
    /// 扣留期间是否剥离过上游的 `finish_reason` 且尚未透出去。
    ///
    /// 扣留中途若判定「不是标记」而提前放回正文，`holding` 会置假，`flush_held` 就不再
    /// 补发收尾帧；而放回时用的是 `frame_without_content`（会剥掉 `finish_reason`），
    /// 于是客户端整轮收不到任何终结帧——流看起来像是被截断了。记下这个状态，
    /// `on_end` 时把收尾帧补回来。
    finish_suppressed: bool,
    /// 扣留缓冲的增量标记扫描器（`held` 每次被清空时一并重置）
    marker_scan: MarkerStartScanner,
    /// 超限放回时已经下发过结构化 tool_calls：收尾帧必须用 `tool_calls` 而不是上游的 `stop`
    emitted_tool_calls: bool,
    /// 已下发的工具调用序号水位。
    ///
    /// 超限放回后若再次进入扣留，序号必须从这里接着排；否则新一轮从 0 开始会把先前
    /// 已发出的 `index: 0` 覆盖掉，客户端只看到最后一批调用。
    next_tool_index: usize,
}

impl TextCallGuard {
    pub(crate) fn new(tool_names: Vec<String>, model: &str) -> Self {
        Self {
            tool_names,
            holding: false,
            held: String::new(),
            native_calls: false,
            id: format!(
                "chatcmpl-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..12]
            ),
            created: chrono::Utc::now().timestamp(),
            model: model.to_string(),
            usage: None,
            finish_reason: None,
            finished: false,
            finish_suppressed: false,
            next_tool_index: 0,
            marker_scan: MarkerStartScanner::new(),
            emitted_tool_calls: false,
        }
    }

    /// 处理一个完整的 SSE 帧，返回需要写给客户端的字节。
    pub(crate) fn on_frame(&mut self, raw: &[u8]) -> Vec<u8> {
        let text = String::from_utf8_lossy(raw);
        let mut data_lines: Vec<&str> = Vec::new();
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
            }
        }
        let payload_joined;
        let payload = if data_lines.is_empty() {
            ""
        } else if data_lines.len() == 1 {
            data_lines[0].trim()
        } else {
            payload_joined = data_lines.join("\n");
            payload_joined.trim()
        };
        if payload == "[DONE]" {
            let mut out = self.on_end();
            out.extend_from_slice(raw);
            return out;
        }
        let Ok(v) = serde_json::from_str::<Value>(payload) else {
            // 心跳、event: 注释等控制帧
            return raw.to_vec();
        };
        if let Some(id) = v.get("id").and_then(Value::as_str) {
            self.id = id.to_string();
        }
        if let Some(created) = v.get("created").and_then(Value::as_i64) {
            self.created = created;
        }
        if let Some(model) = v.get("model").and_then(Value::as_str) {
            if !model.is_empty() {
                self.model = model.to_string();
            }
        }
        if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
            self.usage = Some(u.clone());
        }
        // 多选（n>1）不碰：护栏只处理单路增量；若正在扣留且遇到 usage-only 的 choices:[] 帧，
        // 先扣住不发，避免提前输出 usage 并在 on_end() 重复发送。
        let Some(choices) = v.get("choices").and_then(Value::as_array) else {
            return raw.to_vec();
        };
        if self.holding && choices.is_empty() {
            return Vec::new();
        }
        if choices.len() != 1 {
            return raw.to_vec();
        }
        let choice = &choices[0];

        // 收尾帧可能和最后一段正文同帧（不少上游就是这么发的），所以先记下结束原因，
        // 再走正文逻辑；带正文时整帧要按「扣留」处理，收尾帧留到 on_end 统一补。
        let finish = choice
            .get("finish_reason")
            .filter(|f| !f.is_null())
            .map(|f| f.as_str().unwrap_or("stop").to_string());
        if let Some(f) = &finish {
            self.finish_reason = Some(f.clone());
        }

        let delta = choice.get("delta");
        let native_calls = delta
            .and_then(|d| d.get("tool_calls"))
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
        if native_calls {
            self.native_calls = true;
            if self.holding {
                // 上游自己给了结构化调用：扣住的正文原样放回，不再反解
                let held = std::mem::take(&mut self.held);
                self.holding = false;
                self.marker_scan = MarkerStartScanner::new();
                if held.is_empty() {
                    return self.passthrough(raw.to_vec(), &finish);
                }
                // 放回前必须剥离正文里写出来的调用标记：上游已经用结构化通道给了调用，
                // 标记再原样回到正文，客户端就会看到一串 DSML 标签
                // （这正是本模块要消灭的现象）。只保留纯文本部分。
                let split = split_text_calls(&held, &self.tool_names);
                let mut out = Vec::new();
                if !split.text.is_empty() {
                    out.extend(self.content_frame(&split.text));
                }
                let raw_aligned = if finish.as_deref() == Some("stop") {
                    let mut fixed = v.clone();
                    if let Some(choice) = fixed.pointer_mut("/choices/0") {
                        choice["finish_reason"] = json!("tool_calls");
                    }
                    format!("data: {fixed}\n\n").into_bytes()
                } else {
                    raw.to_vec()
                };
                out.extend_from_slice(&raw_aligned);
                return self.passthrough(out, &finish);
            }
            return self.passthrough_with_aligned_finish(raw.to_vec(), &v, &finish);
        }

        let content = delta
            .and_then(|d| d.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if content.is_empty() {
            // 纯收尾帧或仅含 reasoning_content 的帧：扣住时保留 reasoning_content 并剥离正文/finish_reason
            return if self.holding {
                let has_reasoning = delta
                    .and_then(|d| d.get("reasoning_content").or_else(|| d.get("reasoning")))
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty());
                let out = if has_reasoning {
                    self.frame_without_content(&v)
                } else {
                    Vec::new()
                };
                self.suppressed(out, &finish)
            } else {
                self.passthrough_with_aligned_finish(raw.to_vec(), &v, &finish)
            };
        }
        if self.holding {
            const MAX_TEXTGUARD_HELD_BYTES: usize = 8 * 1024 * 1024;
            self.held.push_str(content);
            // 扣留期间每帧都要判一次「整份缓冲是否还像标记」：用增量扫描器，
            // 否则 8 MiB 上限下会退化成 O(n²) 且每帧分配一份小写副本。
            if self.held.len() <= MAX_TEXTGUARD_HELD_BYTES && self.marker_scan.check(&self.held) {
                let out = self.frame_without_content(&v);
                return self.suppressed(out, &finish);
            }
            // 攒出来的内容证明它不是标记（比如正好在一行 `a <` 处断帧），或已超过 8 MiB 缓冲上限：立刻放回
            let held = std::mem::take(&mut self.held);
            self.holding = false;
            self.marker_scan = MarkerStartScanner::new();
            let mut out = Vec::new();
            if held.len() > MAX_TEXTGUARD_HELD_BYTES {
                // 超限时不能整坨当正文回吐：扣留期间已经成形的工具调用会以 DSML 原文
                // 直接显示给用户。按流尾同样的方式拆成「正文 + 结构化 tool_calls」。
                let split = split_text_calls(&held, &self.tool_names);
                if !split.text.is_empty() {
                    out.extend(self.content_frame(&split.text));
                }
                for call in split.calls.iter() {
                    let index = self.next_tool_index;
                    self.next_tool_index += 1;
                    out.extend(self.tool_call_frames(index, call));
                }
                if !split.calls.is_empty() {
                    self.emitted_tool_calls = true;
                }
            } else {
                out.extend(self.content_frame(&held));
            }
            out.extend(self.frame_without_content(&v));
            return self.suppressed(out, &finish);
        }
        if !self.native_calls && has_marker_start(content) {
            self.holding = true;
            self.held.push_str(content);
            self.marker_scan = MarkerStartScanner::new();
            let out = self.frame_without_content(&v);
            return self.suppressed(out, &finish);
        }
        self.passthrough_with_aligned_finish(raw.to_vec(), &v, &finish)
    }

    /// 本帧原样透传：若它自带 `finish_reason`，此前被剥离的收尾帧就由它顶上，`on_end` 不再补发。
    fn passthrough(&mut self, out: Vec<u8>, finish: &Option<String>) -> Vec<u8> {
        if finish.is_some() {
            self.finish_suppressed = false;
        }
        out
    }

    /// 透传最后一帧，但**修正**收尾原因：本轮已经下发过结构化 tool_calls 时，
    /// 上游仍可能给 `finish_reason: "stop"`，照原样透出会让客户端把这一轮当成
    /// 「有正文、无工具调用」的普通回复，工具调用被丢弃。
    fn passthrough_with_aligned_finish(
        &mut self,
        raw: Vec<u8>,
        v: &Value,
        finish: &Option<String>,
    ) -> Vec<u8> {
        if finish.is_some() {
            self.finish_suppressed = false;
        }
        // 只修正 "stop"：它表示「正常说完」，与已下发的工具调用直接冲突。
        // "length"（被 max_tokens 截断）/"content_filter" 是另一类语义，必须原样保留，
        // 否则客户端会误以为本轮完整结束并照常执行调用。
        if !(self.emitted_tool_calls || self.native_calls) || finish.as_deref() != Some("stop") {
            return raw;
        }
        let mut fixed = v.clone();
        if let Some(choice) = fixed.pointer_mut("/choices/0") {
            choice["finish_reason"] = json!("tool_calls");
        }
        format!("data: {fixed}\n\n").into_bytes()
    }

    /// 本帧的 `finish_reason` 被剥离（或整帧丢弃）：收尾帧留给 `on_end` 统一补发。
    fn suppressed(&mut self, out: Vec<u8>, finish: &Option<String>) -> Vec<u8> {
        if finish.is_some() {
            self.finish_suppressed = true;
        }
        out
    }

    /// 流结束（或收到 `[DONE]`）时补齐：正文 + 调用 + 修正后的收尾帧。
    pub(crate) fn on_end(&mut self) -> Vec<u8> {
        self.flush_held(true)
    }

    /// 流在上游中断（断流/超时/超限）时调用：补齐被扣留的正文与已解析的 tool_calls，
    /// 但**不**补发 `finish_reason` 收尾帧。
    ///
    /// 中断场景下调用方随后会补一帧结构化 error；若这里也发正常收尾帧，客户端会据首个
    /// `finish_reason` 判定本轮已完成并落历史，随后的 error 帧被忽略或造成状态冲突，
    /// 违反「中断不伪造正常收尾」的契约。已生成的内容仍必须补发，否则整轮工具调用作废。
    pub(crate) fn on_abort(&mut self) -> Vec<u8> {
        self.flush_held(false)
    }

    fn flush_held(&mut self, emit_finish: bool) -> Vec<u8> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        if !self.holding {
            // 扣留已提前放回（判定不是标记 / 超过缓冲上限）：正文与调用都已下发，
            // 但放回时 `finish_reason` 被一并剥掉了。这里必须把收尾帧补回来，否则
            // 客户端整轮收不到任何终结帧，会把这一轮当成「被截断」。
            if emit_finish && self.finish_suppressed {
                let finish = if (self.emitted_tool_calls || self.native_calls)
                    && !matches!(
                        self.finish_reason.as_deref(),
                        Some("length" | "max_tokens" | "content_filter" | "refusal")
                    ) {
                    "tool_calls".to_string()
                } else {
                    self.finish_reason
                        .clone()
                        .unwrap_or_else(|| "stop".to_string())
                };
                return self.finish_frame(&finish);
            }
            return Vec::new();
        }
        let held = std::mem::take(&mut self.held);
        self.holding = false;
        self.finish_suppressed = false;
        self.marker_scan = MarkerStartScanner::new();
        let split = split_text_calls(&held, &self.tool_names);
        let mut out = Vec::new();
        if !split.text.is_empty() {
            out.extend(self.content_frame(&split.text));
        }
        for call in split.calls.iter() {
            let index = self.next_tool_index;
            self.next_tool_index += 1;
            out.extend(self.tool_call_frames(index, call));
        }
        if emit_finish {
            // 只要这一轮下发过任何结构化调用（含超限放回那批），收尾就必须是
            // `tool_calls`：否则客户端会以 `stop` 判定本轮已正常结束，丢掉工具调用。
            let finish = if (split.calls.is_empty()
                && !(self.emitted_tool_calls || self.native_calls))
                || matches!(
                    self.finish_reason.as_deref(),
                    Some("length" | "max_tokens" | "content_filter" | "refusal")
                ) {
                self.finish_reason
                    .clone()
                    .unwrap_or_else(|| "stop".to_string())
            } else {
                "tool_calls".to_string()
            };
            out.extend(self.finish_frame(&finish));
        }
        out
    }

    fn frame_without_content(&self, v: &Value) -> Vec<u8> {
        let mut stripped = v.clone();
        if let Some(choice) = stripped.pointer_mut("/choices/0") {
            if let Some(obj) = choice.as_object_mut() {
                // `finish_reason` 必须一并剥离。护栏扣留期间要等 `on_end` 统一补发
                // 「正文 + tool_calls + 修正后的 finish_reason」；若这里把上游的
                // `finish_reason` 透出去，客户端会提前判定流已结束，随后补发的正文与
                // tool_calls 就变成「finish 之后的数据」，被截断或直接丢弃。
                obj.remove("finish_reason");
                if let Some(delta) = obj.get_mut("delta").and_then(Value::as_object_mut) {
                    delta.remove("content");
                }
            }
        }
        // 空 delta 没有信息量，整帧丢掉
        let delta_empty = stripped
            .pointer("/choices/0/delta")
            .and_then(Value::as_object)
            .is_some_and(|o| o.is_empty());
        if delta_empty {
            return Vec::new();
        }
        format!("data: {stripped}\n\n").into_bytes()
    }

    fn base_frame(&self, delta: Value, finish: Value) -> Vec<u8> {
        let payload = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        });
        format!("data: {payload}\n\n").into_bytes()
    }

    fn content_frame(&self, text: &str) -> Vec<u8> {
        self.base_frame(json!({ "content": text }), Value::Null)
    }

    fn tool_call_frames(&self, index: usize, call: &TextCall) -> Vec<u8> {
        let call_id = format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let mut out = self.base_frame(
            json!({ "tool_calls": [{
                "index": index,
                "id": call_id,
                "type": "function",
                "function": { "name": call.name, "arguments": "" },
            }]}),
            Value::Null,
        );
        out.extend(self.base_frame(
            json!({ "tool_calls": [{
                "index": index,
                "function": { "arguments": call.arguments },
            }]}),
            Value::Null,
        ));
        out
    }

    fn finish_frame(&self, finish: &str) -> Vec<u8> {
        let mut payload = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{ "index": 0, "delta": {}, "finish_reason": finish }],
        });
        if let Some(u) = &self.usage {
            payload["usage"] = u.clone();
        }
        format!("data: {payload}\n\n").into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn frame(v: Value) -> Vec<u8> {
        format!("data: {v}\n\n").into_bytes()
    }

    fn chunk(delta: Value, finish: Value) -> Vec<u8> {
        frame(json!({
            "id": "chatcmpl-x",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "m",
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }],
        }))
    }

    fn feed(guard: &mut TextCallGuard, frames: Vec<Vec<u8>>) -> String {
        let mut out = Vec::new();
        for f in frames {
            out.extend(guard.on_frame(&f));
        }
        out.extend(guard.on_end());
        String::from_utf8_lossy(&out).to_string()
    }

    #[test]
    fn plain_text_is_forwarded_byte_identically() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let f = chunk(json!({ "content": "你好，世界" }), Value::Null);
        assert_eq!(guard.on_frame(&f), f, "普通正文必须逐字节原样转发");
        assert!(!guard.holding, "不应进入扣留态");
    }

    /// 回归：扣留期间透出的帧必须剥离 `finish_reason`。
    /// 上游常把最后一段正文 / reasoning_content 与 `finish_reason: "stop"` 放在同一帧，
    /// 若护栏只剥 `content` 而把 `finish_reason` 透出去，客户端会提前判定流已结束，
    /// 随后 `on_end` 补发的正文与 `tool_calls` 变成「finish 之后的数据」而被截断或丢弃。
    #[test]
    fn held_frames_never_leak_finish_reason_before_on_end() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        // 触发扣留：正文里出现完整标记
        let first = guard.on_frame(&chunk(
            json!({ "content": "<｜DSML｜｜invoke name=\"bash\"｜></｜DSML｜｜invoke｜>" }),
            Value::Null,
        ));
        assert!(guard.holding, "应进入扣留态");
        assert!(
            !String::from_utf8_lossy(&first).contains("finish_reason"),
            "扣留帧不得携带 finish_reason: {}",
            String::from_utf8_lossy(&first)
        );

        // 收尾帧与最后一段 reasoning_content 同帧：旧实现会把 finish_reason 透出去
        let tail_frame = frame(json!({
            "id": "chatcmpl-x", "object": "chat.completion.chunk", "created": 1, "model": "m",
            "choices": [{
                "index": 0,
                "delta": { "reasoning_content": "思考中" },
                "finish_reason": "stop"
            }]
        }));
        let out = guard.on_frame(&tail_frame);
        let out_str = String::from_utf8_lossy(&out).to_string();
        assert!(
            out_str.contains("reasoning_content"),
            "reasoning_content 必须保留: {out_str}"
        );
        assert!(
            !out_str.contains("finish_reason"),
            "扣留期间不得透出 finish_reason: {out_str}"
        );
        assert!(
            !out_str.contains("\"content\""),
            "正文必须被剥离: {out_str}"
        );

        // on_end 统一补发正文 + tool_calls + 修正后的收尾帧
        let end = String::from_utf8_lossy(&guard.on_end()).to_string();
        assert!(
            end.contains("\"finish_reason\":\"tool_calls\""),
            "on_end 必须补发修正后的 finish_reason: {end}"
        );
        assert!(
            end.contains("tool_calls"),
            "on_end 必须补发反解出的工具调用: {end}"
        );
    }

    /// 回归：扣留期间正文帧与 `finish_reason` 同帧时同样不得泄漏。
    #[test]
    fn held_content_frame_with_finish_reason_strips_both() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let out = guard.on_frame(&chunk(
            json!({ "content": "<｜DSML｜｜invoke name=\"bash\"｜>" }),
            json!("stop"),
        ));
        let out_str = String::from_utf8_lossy(&out).to_string();
        assert!(guard.holding, "应进入扣留态");
        assert!(
            !out_str.contains("finish_reason"),
            "扣留帧不得携带 finish_reason: {out_str}"
        );
        assert!(
            !out_str.contains("\"content\""),
            "正文必须被剥离: {out_str}"
        );
    }

    /// 回归：流在上游中断时，`on_abort` 必须补发被扣留的正文 + 已解析 tool_calls，
    /// 但**不得**补发 `finish_reason` 收尾帧（否则客户端会据首个 finish 判定完成，
    /// 紧随其后的 error 帧被忽略，违反「中断不伪造收尾」契约）。
    #[test]
    fn on_abort_replays_content_and_calls_but_never_emits_finish() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        // 触发扣留：正文里出现完整标记件
        let _ = guard.on_frame(&chunk(
            json!({ "content": "<｜DSML｜｜invoke name=\"bash\"｜></｜DSML｜｜invoke｜>" }),
            Value::Null,
        ));
        assert!(guard.holding, "应进入扣留态");

        let aborted = String::from_utf8_lossy(&guard.on_abort()).to_string();
        // tool_calls delta 帧会带 `finish_reason: null`（正常），真正禁止的是「终结性 finish」
        // （finish_reason 为 "tool_calls"/"stop" 等非 null 值）——那会让客户端提前判定完成。
        assert!(
            !aborted.contains("\"finish_reason\":\"tool_calls\"")
                && !aborted.contains("\"finish_reason\":\"stop\""),
            "中断补发不得携带终结性 finish_reason: {aborted}"
        );
        assert!(
            aborted.contains("tool_calls"),
            "中断补发仍必须保留已解析的工具调用，不能整轮作废: {aborted}"
        );

        // on_abort 已把 finished 置真，再次 on_end 应为空（幂等，不重复补发）
        assert!(
            guard.on_end().is_empty(),
            "on_abort 后 on_end 不应再补发任何帧"
        );
    }

    #[test]
    fn code_with_angle_brackets_is_not_held() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let f = chunk(
            json!({ "content": "泛型写作 Vec<T>，比较用 a < b" }),
            Value::Null,
        );
        assert_eq!(guard.on_frame(&f), f);
        assert!(!guard.holding, "不应进入扣留态");
    }

    #[test]
    fn dsml_across_frames_becomes_tool_calls() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let out = feed(
            &mut guard,
            vec![
                chunk(
                    json!({ "content": "<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name=\"bash\">\n" }),
                    Value::Null,
                ),
                chunk(
                    json!({ "content": "<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n" }),
                    Value::Null,
                ),
                chunk(
                    json!({ "content": "<｜｜DSML｜｜ parameter name=\"description\" string=\"true\">列目录</｜｜DSML｜｜ parameter>\n</｜｜DSML｜｜ invoke>\n</｜｜DSML｜｜ calls>" }),
                    Value::Null,
                ),
                chunk(json!({}), json!("stop")),
                b"data: [DONE]\n\n".to_vec(),
            ],
        );
        assert!(!out.contains("DSML"), "标记必须剥净: {out}");
        assert!(out.contains("\"finish_reason\":\"tool_calls\""), "{out}");
        assert!(out.contains("\"name\":\"bash\""), "{out}");
        assert!(out.contains("pwd"), "参数要下发: {out}");
        assert!(out.trim_end().ends_with("data: [DONE]"));
    }

    #[test]
    fn prose_then_call_keeps_prose_as_content() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let out = feed(
            &mut guard,
            vec![
                chunk(json!({ "content": "我看一下。" }), Value::Null),
                chunk(
                    json!({ "content": "<｜DSML｜｜invoke name=\"bash\"｜><｜DSML｜｜parameter name=\"command\" string=\"true\">ls</｜DSML｜｜parameter｜></｜DSML｜｜invoke｜>" }),
                    Value::Null,
                ),
                b"data: [DONE]\n\n".to_vec(),
            ],
        );
        assert!(out.contains("我看一下。"), "正文不能丢: {out}");
        assert!(out.contains("\"name\":\"bash\""), "{out}");
        assert!(!out.contains("DSML"), "{out}");
    }

    #[test]
    fn held_marker_text_is_stripped_when_upstream_switches_to_native_calls() {
        // 上游先在正文里写出 DSML 标记（护栏扣住），随后改用结构化 tool_calls：
        // 扣住的正文放回时必须剥离标记，否则用户会看到一串 DSML 标签
        // （这正是本模块存在的意义）。
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let marked = chunk(
            json!({ "content": "<｜DSML｜｜invoke name=\"bash\"｜><｜DSML｜｜parameter name=\"command\" string=\"true\">ls</｜DSML｜｜parameter｜></｜DSML｜｜invoke｜>" }),
            Value::Null,
        );
        let first = guard.on_frame(&marked);
        assert!(guard.holding, "标记开头应触发扣住");
        let native = chunk(
            json!({ "tool_calls": [{ "index": 0, "id": "call_1", "type": "function", "function": { "name": "bash", "arguments": "{}" } }] }),
            Value::Null,
        );
        let mut out = first;
        out.extend(guard.on_frame(&native));
        out.extend(guard.on_end());
        let text = String::from_utf8_lossy(&out).to_string();
        assert!(!text.contains("DSML"), "DSML 标记必须剥净: {text}");
        assert!(text.contains("\"name\":\"bash\""), "原生调用要下发: {text}");
    }

    #[test]
    fn native_tool_calls_disable_text_parsing() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let native = chunk(
            json!({ "tool_calls": [{ "index": 0, "id": "call_1", "type": "function", "function": { "name": "bash", "arguments": "{}" } }] }),
            Value::Null,
        );
        assert_eq!(guard.on_frame(&native), native);
        // 之后的正文里即使有标记也不再被改写：上游已经用结构化方式调用过
        let f = chunk(json!({ "content": "<｜｜DSML｜｜ calls>" }), Value::Null);
        assert_eq!(guard.on_frame(&f), f);
    }

    #[test]
    fn partial_marker_at_tail_is_held_until_next_frame() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let first = chunk(json!({ "content": "看这个 <｜" }), Value::Null);
        let out_first = guard.on_frame(&first);
        assert!(guard.holding, "半截标记要扣住");
        assert!(!String::from_utf8_lossy(&out_first).contains('｜'));
        // 下一帧证明它不是标记：扣住的正文立刻放回
        let second = chunk(json!({ "content": "不是标记" }), Value::Null);
        let mut out = out_first;
        out.extend(guard.on_frame(&second));
        out.extend(guard.on_end());
        let text = String::from_utf8_lossy(&out).to_string();
        assert!(text.contains("看这个"), "{text}");
        assert!(text.contains("不是标记"), "{text}");
    }

    #[test]
    fn finish_frame_carries_usage_through() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let out = feed(
            &mut guard,
            vec![
                chunk(
                    json!({ "content": "<｜DSML｜｜invoke name=\"bash\"｜></｜DSML｜｜invoke｜>" }),
                    Value::Null,
                ),
                frame(json!({
                    "id": "chatcmpl-x", "object": "chat.completion.chunk", "created": 1, "model": "m",
                    "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                    "usage": { "prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7 }
                })),
            ],
        );
        assert!(out.contains("\"total_tokens\":7"), "usage 不能丢: {out}");
        assert!(out.contains("\"finish_reason\":\"tool_calls\""), "{out}");
    }

    /// 回归：扣留中途判定「不是标记」而提前放回正文时，放回帧会剥掉 `finish_reason`，
    /// 而 `holding` 已置假、`flush_held` 不再补发收尾帧——客户端整轮收不到任何终结帧，
    /// 会把这一轮当成「被截断」。`on_end` 必须把收尾帧补回来。
    #[test]
    fn released_hold_still_emits_finish_frame_on_end() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        // `count < total` 尾部形似半截标记 → 进入扣留
        let first = guard.on_frame(&chunk(json!({ "content": "count < total" }), Value::Null));
        assert!(guard.holding, "尾部形似半截标记要扣住");
        assert!(first.is_empty() || !String::from_utf8_lossy(&first).contains("count"));

        // 下一帧证明它不是标记，且该帧自带 finish_reason：旧实现会把 finish_reason
        // 剥掉后放回，on_end 因 !holding 直接返回空 —— 收尾帧彻底丢失。
        let second = guard.on_frame(&chunk(json!({ "content": "。" }), json!("stop")));
        assert!(!guard.holding, "判定不是标记后应立刻放回");
        let released = String::from_utf8_lossy(&second).to_string();
        assert!(
            released.contains("count < total"),
            "正文必须放回: {released}"
        );
        assert!(
            !released.contains("\"finish_reason\":\"stop\""),
            "放回帧的 finish_reason 已被剥离: {released}"
        );

        let end = String::from_utf8_lossy(&guard.on_end()).to_string();
        assert!(
            end.contains("\"finish_reason\":\"stop\""),
            "on_end 必须补回被剥离的收尾帧: {end}"
        );
    }

    /// 回归：上游已经原样透出过带 `finish_reason` 的帧时，`on_end` 不得重复补发。
    #[test]
    fn passthrough_finish_reason_is_not_duplicated_on_end() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        // 扣留后被判定不是标记并放回（放回帧不带 finish_reason）
        let _ = guard.on_frame(&chunk(json!({ "content": "count < total" }), Value::Null));
        let _ = guard.on_frame(&chunk(json!({ "content": "。" }), Value::Null));
        assert!(!guard.holding);
        // 之后上游自己发了一帧带 finish_reason 的收尾帧：原样透传
        let tail = guard.on_frame(&chunk(json!({}), json!("stop")));
        assert!(String::from_utf8_lossy(&tail).contains("\"finish_reason\":\"stop\""));
        assert!(
            guard.on_end().is_empty(),
            "收尾帧已透传，on_end 不应重复补发"
        );
    }

    /// 回归：流在上游中断时，提前放回后同样不得补发终结性 finish_reason。
    #[test]
    fn released_hold_never_emits_finish_on_abort() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let _ = guard.on_frame(&chunk(json!({ "content": "count < total" }), Value::Null));
        let _ = guard.on_frame(&chunk(json!({ "content": "。" }), json!("stop")));
        let aborted = String::from_utf8_lossy(&guard.on_abort()).to_string();
        assert!(
            !aborted.contains("\"finish_reason\":\"stop\"")
                && !aborted.contains("\"finish_reason\":\"tool_calls\""),
            "中断路径不得伪造正常收尾: {aborted}"
        );
    }

    /// 回归：扣留缓冲超过 8 MiB 放回时，不能把已解析出的工具调用当 DSML 原文吐给用户。
    #[test]
    fn over_limit_release_splits_tool_calls_instead_of_leaking_dsml() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let call = "<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name=\"bash\">\n<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n</｜｜DSML｜｜ invoke>\n<｜｜DSML｜｜ calls>";
        let _ = guard.on_frame(&chunk(json!({ "content": call }), Value::Null));
        assert!(guard.holding, "含完整标记应进入扣留态");

        // 单帧把缓冲推过 8 MiB 上限，触发「超限放回」分支
        let huge = "x".repeat(8 * 1024 * 1024 + 1);
        let out = guard.on_frame(&chunk(json!({ "content": huge }), json!("stop")));
        let released = String::from_utf8_lossy(&out).to_string();
        assert!(
            !released.contains("DSML"),
            "标记不能以原文泄漏: {}",
            &released[..200.min(released.len())]
        );
        assert!(released.contains("tool_calls"), "应下发结构化调用");
        assert!(released.contains("pwd"), "调用参数必须保留");

        let end = String::from_utf8_lossy(&guard.on_end()).to_string();
        assert!(
            end.contains("\"finish_reason\":\"tool_calls\""),
            "超限放回后收尾帧必须是 tool_calls: {end}"
        );
    }

    const DSML_CALL: &str = "<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name=\"bash\">\n<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd</｜｜DSML｜｜ parameter>\n</｜｜DSML｜｜ invoke>\n<｜｜DSML｜｜ calls>";

    /// 回归：超限放回并下发过结构化 tool_calls 之后，上游若再给
    /// `finish_reason: "stop"`，照原样透出会让客户端把本轮当普通回复、丢掉工具调用。
    #[test]
    fn late_stop_finish_is_realigned_after_over_limit_tool_calls() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let _ = guard.on_frame(&chunk(json!({ "content": DSML_CALL }), Value::Null));
        assert!(guard.holding);

        let huge = "x".repeat(8 * 1024 * 1024 + 1);
        let out = guard.on_frame(&chunk(json!({ "content": huge }), Value::Null));
        assert!(String::from_utf8_lossy(&out).contains("tool_calls"));

        // 上游随后单独发一帧普通 stop 收尾
        let late = guard.on_frame(&chunk(json!({}), json!("stop")));
        let text = String::from_utf8_lossy(&late).to_string();
        assert!(
            text.contains("\"finish_reason\":\"tool_calls\""),
            "已发过 tool_calls 时收尾必须改写为 tool_calls: {text}"
        );
        assert!(!text.contains("\"finish_reason\":\"stop\""), "{text}");
    }

    /// 回归：超限放回后再次进入扣留，新一轮工具调用序号必须接着排，
    /// 不能从 0 重新开始覆盖先前已发出的调用。
    #[test]
    fn second_hold_continues_tool_index_instead_of_restarting() {
        let mut guard = TextCallGuard::new(names(&["bash"]), "m");
        let _ = guard.on_frame(&chunk(json!({ "content": DSML_CALL }), Value::Null));
        let huge = "x".repeat(8 * 1024 * 1024 + 1);
        let first = guard.on_frame(&chunk(json!({ "content": huge }), Value::Null));
        let first_text = String::from_utf8_lossy(&first).to_string();
        assert!(first_text.contains("\"index\":0"), "首批调用应为 index 0");

        // 再次形成标记 → 二次扣留
        let _ = guard.on_frame(&chunk(json!({ "content": DSML_CALL }), Value::Null));
        assert!(guard.holding, "应重新进入扣留态");
        let end = String::from_utf8_lossy(&guard.on_end()).to_string();
        assert!(end.contains("\"index\":1"), "二次调用序号必须接续: {end}");
        assert!(
            !end.contains("\"index\":0,\"type\":\"function\""),
            "不能覆盖先前已发出的 tool index 0（choices 层的 index:0 不算）: {end}"
        );
        assert!(
            end.contains("\"finish_reason\":\"tool_calls\""),
            "收尾必须是 tool_calls: {end}"
        );
    }
}
