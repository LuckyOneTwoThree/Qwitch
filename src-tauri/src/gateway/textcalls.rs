//! 文本工具调用反解。
//!
//! 有些上游不把调用放进结构化的 `tool_calls`，而是让模型把调用**写进正文**。
//! DeepSeek 系尤其如此：拿不到函数 schema 时它仍会按训练先验写出
//!
//! ```text
//! <｜｜DSML｜｜ calls>
//! <｜｜DSML｜｜ invoke name="bash">
//! <｜｜DSML｜｜ parameter name="command" string="true">pwd</｜｜DSML｜｜ parameter>
//! </｜｜DSML｜｜ invoke>
//! </｜｜DSML｜｜ calls>
//! ```
//!
//! 客户端只认结构化 `tool_calls`，这段文本会被当正文显示成一堆标签。解析因此必须按
//! 「标记」而不是按字面量匹配：同一个模型的真实输出里，竖线可以是单根或双根、全角或
//! 半角，标签名前会多一个空格，闭合标签会漏掉末尾那根竖线（magpie #2623 记录过同一
//! 个形态）。
//!
//! 解析原则：**宁可不解析，也不吞正文**。只要有任何一处不自洽（工具名没声明、参数
//! 没闭合、块里夹着无法归属的文本），就把原文原样交回，由调用方决定怎么处置。

use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextCall {
    pub name: String,
    /// 参数 JSON 对象（字符串形式，对齐 OpenAI `function.arguments`）
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextCallSplit {
    /// 剥掉调用标记后的正文
    pub text: String,
    pub calls: Vec<TextCall>,
}

impl TextCallSplit {
    fn untouched(raw: &str) -> Self {
        Self {
            text: raw.to_string(),
            calls: Vec::new(),
        }
    }
}

/// 把正文里写出来的工具调用读成结构化调用，并把标记从正文里剥掉。
///
/// `tool_names` 是本次请求声明过的工具名：名字对不上的调用一律不认（模型也会在讲解
/// 场景里写字面标记，不能把它们变成真的调用）。
pub(crate) fn split_text_calls(raw: &str, tool_names: &[String]) -> TextCallSplit {
    if tool_names.is_empty() {
        return TextCallSplit::untouched(raw);
    }
    if raw.contains("DSML") {
        return split_dsml(raw, tool_names);
    }
    if !raw.to_ascii_lowercase().contains("<tool_call") {
        return TextCallSplit::untouched(raw);
    }
    split_json_blocks(raw, tool_names)
}

fn split_dsml(raw: &str, tool_names: &[String]) -> TextCallSplit {
    let mut out = String::with_capacity(raw.len());
    let mut calls: Vec<TextCall> = Vec::new();
    let mut cur: Option<PendingCall> = None;
    let mut param: Option<PendingParam> = None;
    let mut touched = false;
    let mut junk = false;
    let mut bad = false;
    let mut in_block = false;
    let mut p = 0usize;

    while p < raw.len() {
        if let Some(tag) = dsml_tag_at(raw, p) {
            match tag.name.as_str() {
                "tool_calls" | "tool_call" | "calls" | "function_calls" => {
                    in_block = !tag.close;
                    touched = true;
                    p = tag.end;
                    continue;
                }
                "invoke" | "function" => {
                    finish_param(&mut param, &mut cur, false, &mut bad);
                    finish_call(&mut cur, &mut calls, tool_names, tag.close, &mut bad);
                    if !tag.close {
                        cur = Some(PendingCall {
                            name: tag.attr("name").unwrap_or_default(),
                            args: Map::new(),
                        });
                    }
                    touched = true;
                    p = tag.end;
                    continue;
                }
                "parameter" | "param" | "argument" => {
                    // 闭合标签收尾上一个参数；开出新参数则说明上一个没闭合
                    finish_param(&mut param, &mut cur, tag.close, &mut bad);
                    if !tag.close {
                        let declared = tag.attr("string").unwrap_or_default();
                        param = Some(PendingParam {
                            name: tag.attr("name").unwrap_or_default(),
                            // 没写 string 属性时先按 JSON 读，读不出来再当字符串
                            plain_text: declared.eq_ignore_ascii_case("true"),
                            buf: String::new(),
                        });
                    }
                    touched = true;
                    p = tag.end;
                    continue;
                }
                _ if in_block || cur.is_some() => {
                    touched = true;
                    p = tag.end;
                    continue;
                }
                _ => {
                    out.push_str(&raw[p..tag.end]);
                    p = tag.end;
                    continue;
                }
            }
        }

        if let Some((close, end)) = plain_block_tag_at(raw, p) {
            in_block = !close;
            touched = true;
            p = end;
            continue;
        }

        let Some(c) = char_at(raw, p) else {
            break;
        };
        if let Some(prm) = param.as_mut() {
            prm.buf.push(c);
        } else if in_block || cur.is_some() {
            // 块内游离文本（换行、读不懂的残渣）都不能当正文
            if !is_ws(c) {
                junk = true;
            }
            touched = true;
        } else {
            out.push(c);
        }
        p += c.len_utf8();
    }

    finish_param(&mut param, &mut cur, false, &mut bad);
    finish_call(&mut cur, &mut calls, tool_names, false, &mut bad);

    if bad {
        return TextCallSplit::untouched(raw);
    }
    if calls.is_empty() {
        // 只剩壳的标记（上游自己做了调用却留下 `</｜｜DSML｜｜ calls>`）可以清掉；
        // 块里有读不懂的内容则原文交回，宁可显示标记也不丢内容。
        if touched && !junk {
            return TextCallSplit {
                text: out,
                calls: Vec::new(),
            };
        }
        return TextCallSplit::untouched(raw);
    }
    TextCallSplit {
        text: out.trim().to_string(),
        calls,
    }
}

/// `<tool_call>{"name":"bash","arguments":{…}}</tool_call>` 这种 JSON 包裹形态。
fn split_json_blocks(raw: &str, tool_names: &[String]) -> TextCallSplit {
    // 只折叠 ASCII，字节长度不变，索引可以直接互用
    let lower = raw.to_ascii_lowercase();
    let mut out = String::new();
    let mut calls: Vec<TextCall> = Vec::new();
    let mut i = 0usize;
    while let Some(rel) = lower[i..].find("<tool_call") {
        let open = i + rel;
        let next_b = lower.as_bytes().get(open + "<tool_call".len()).copied();
        if !matches!(next_b, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')) {
            // 跳过 `<tool_calls>` 等包装标签，只匹配真正的 `<tool_call>` / `<tool_call ...>`
            let advance = open + "<tool_call".len();
            out.push_str(&raw[i..advance]);
            i = advance;
            continue;
        }
        let Some(gt_rel) = lower[open..].find('>') else {
            return TextCallSplit::untouched(raw);
        };
        let body_start = open + gt_rel + 1;
        let Some(close_rel) = lower[body_start..].find("</tool_call") else {
            return TextCallSplit::untouched(raw);
        };
        let body_end = body_start + close_rel;
        let Some(call) = json_call(&raw[body_start..body_end], tool_names) else {
            return TextCallSplit::untouched(raw);
        };
        let Some(close_gt_rel) = lower[body_end..].find('>') else {
            return TextCallSplit::untouched(raw);
        };
        out.push_str(&raw[i..open]);
        calls.push(call);
        i = body_end + close_gt_rel + 1;
    }
    out.push_str(&raw[i..]);
    if calls.is_empty() {
        return TextCallSplit::untouched(raw);
    }
    TextCallSplit {
        text: out.trim().to_string(),
        calls,
    }
}

fn json_call(payload: &str, tool_names: &[String]) -> Option<TextCall> {
    let v: Value = serde_json::from_str(payload.trim()).ok()?;
    let name = v
        .get("name")
        .or_else(|| v.get("tool"))
        .and_then(Value::as_str)
        .or_else(|| {
            v.get("function")
                .and_then(|f| f.get("name"))
                .and_then(Value::as_str)
        })?;
    let declared = tool_names
        .iter()
        .find(|n| n.eq_ignore_ascii_case(name))?
        .clone();
    let args = v
        .get("arguments")
        .or_else(|| v.get("parameters"))
        .or_else(|| v.get("args"))
        .or_else(|| v.get("function").and_then(|f| f.get("arguments")));
    let arguments = match args {
        Some(v @ Value::Object(_)) => v.to_string(),
        Some(Value::String(s)) => serde_json::from_str::<Value>(s.trim())
            .map(|_| s.trim().to_string())
            .unwrap_or_else(|_| "{}".to_string()),
        _ => "{}".to_string(),
    };
    Some(TextCall {
        name: declared,
        arguments,
    })
}

struct PendingCall {
    name: String,
    args: Map<String, Value>,
}

struct PendingParam {
    name: String,
    /// `string="true"`：整段按字符串取；否则先按 JSON 读
    plain_text: bool,
    buf: String,
}

fn finish_param(
    param: &mut Option<PendingParam>,
    cur: &mut Option<PendingCall>,
    closed: bool,
    bad: &mut bool,
) {
    let Some(prm) = param.take() else {
        return;
    };
    // 没闭合的参数说明这条调用被截断了（max_tokens 切断、上游断流）：半截参数的
    // 调用比不调用更危险（可能执行一条被截断的命令），整段原文交回。
    if !closed {
        *bad = true;
        return;
    }
    let name = prm.name.trim().to_string();
    if name.is_empty() {
        *bad = true;
        return;
    }
    let Some(call) = cur.as_mut() else {
        *bad = true;
        return;
    };
    let value = if prm.plain_text {
        Value::String(prm.buf)
    } else {
        serde_json::from_str::<Value>(prm.buf.trim()).unwrap_or(Value::String(prm.buf))
    };
    call.args.insert(name, value);
}

fn finish_call(
    cur: &mut Option<PendingCall>,
    calls: &mut Vec<TextCall>,
    tool_names: &[String],
    closed: bool,
    bad: &mut bool,
) {
    let Some(call) = cur.take() else {
        return;
    };
    if !closed {
        *bad = true;
        return;
    }
    let name = call.name.trim();
    if name.is_empty() {
        *bad = true;
        return;
    }
    let Some(declared) = tool_names
        .iter()
        .find(|n| n.eq_ignore_ascii_case(name))
        .cloned()
    else {
        *bad = true;
        return;
    };
    calls.push(TextCall {
        name: declared,
        arguments: Value::Object(call.args).to_string(),
    });
}

/// 这段正文是否值得「先扣住、等流结束再判断」。
///
/// 流式护栏用它决定要不要停止逐帧转发：命中完整标记（含 `DSML` 字样）或尾部还挂着
/// 半截标记前缀（`<`、`</`、`<|`、`<｜`…）时扣住，否则原样透传。
pub(crate) fn has_marker_start(text: &str) -> bool {
    if text.contains("DSML") || contains_tool_call_marker(text) {
        return true;
    }
    tail_has_partial_marker(text)
}

/// 大小写无关地找 `<tool_call`（只含 ASCII，等价于整份 `to_ascii_lowercase()` 后再找，
/// 但不分配整份副本）。
fn contains_tool_call_marker(hay: &str) -> bool {
    const NEEDLE: &[u8] = b"<tool_call";
    let bytes = hay.as_bytes();
    if bytes.len() < NEEDLE.len() {
        return false;
    }
    bytes
        .windows(NEEDLE.len())
        .any(|w| w.eq_ignore_ascii_case(NEEDLE))
}

/// 尾部是否挂着半截标记前缀。
///
/// 尾巴可能是刚写了一半的标记头。除了 `<` 之后的斜杠/空白/竖线，还要覆盖标记关键字
/// 本身被切断的情况：例如流分片恰停在 `<｜｜DS` / `<｜｜DSM`，此时尾部含字母 D/S/M/L
/// （或 `<tool_call` 的字母）也必须继续扣留，否则半截标记会被当正文放行、
/// 后续帧不再进扣留，导致工具调用退化成纯文本标签。
///
/// 只看尾部窗口：允许字符最多 16 个、每个最多 3 字节（`｜`），所以窗口内没有 `<`
/// 就意味着最后一个 `<` 距尾部超过 96 字节、尾缀必然超过 16 个字符，判定为「不是」。
fn tail_has_partial_marker(text: &str) -> bool {
    let mut start = text.len().saturating_sub(MARKER_TAIL_WINDOW_BYTES);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    let window = &text[start..];
    let Some(at) = window.rfind('<') else {
        return false;
    };
    let tail = &window[at + 1..];
    // 关键字前缀允许的最大长度（`tool_call` 较长，留足余量）
    tail.chars().count() <= 16
        && tail.chars().all(|c| {
            matches!(c, '/' | ' ' | '\t' | '\n' | '\r' | '|' | '｜')
                || "dsmltool_call".contains(c.to_ascii_lowercase())
        })
}

/// 尾部扫描窗口字节数（见 [`tail_has_partial_marker`]）。
const MARKER_TAIL_WINDOW_BYTES: usize = 96;
/// 增量扫描的重叠窗口：标记最长 10 字节（`<tool_call`），留 16 字节重叠足够跨帧命中。
const MARKER_OVERLAP_BYTES: usize = 16;

/// 扣留缓冲的增量版 [`has_marker_start`]。
///
/// 护栏在扣留期间每来一帧都要对**整份累积缓冲**判一次（上限 8 MiB），全量
/// `contains` + 整份 `to_ascii_lowercase()` 叠加起来是 O(n²) 且每帧分配一份副本。
/// 这里只扫新增部分（带重叠窗口兜住跨帧标记），并缓存「已确认出现完整标记」，
/// 单次判定均摊 O(新增字节)。
#[derive(Debug, Default)]
pub(crate) struct MarkerStartScanner {
    /// 已经扫过的字节数
    scanned: usize,
    /// 已确认缓冲里出现完整标记（`DSML` / `<tool_call`）：此后恒为 true
    confirmed: bool,
}

impl MarkerStartScanner {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// `text` 必须是同一份缓冲的「只增不改」版本（护栏的 `held` 正是如此）。
    pub(crate) fn check(&mut self, text: &str) -> bool {
        if self.confirmed {
            return true;
        }
        if text.len() < self.scanned {
            // 缓冲被重置/替换：重新全量扫
            self.scanned = 0;
        }
        let mut from = self.scanned.saturating_sub(MARKER_OVERLAP_BYTES);
        while from < text.len() && !text.is_char_boundary(from) {
            from += 1;
        }
        let window = &text[from..];
        if window.contains("DSML") || contains_tool_call_marker(window) {
            self.confirmed = true;
            return true;
        }
        self.scanned = text.len();
        tail_has_partial_marker(text)
    }
}

fn is_pipe(c: char) -> bool {
    matches!(c, '|' | '｜')
}

fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

fn char_at(s: &str, p: usize) -> Option<char> {
    s.get(p..).and_then(|rest| rest.chars().next())
}

fn skip_ws(s: &str, p: &mut usize) {
    while let Some(c) = char_at(s, *p) {
        if !is_ws(c) {
            break;
        }
        *p += c.len_utf8();
    }
}

fn skip_pipe_ws(s: &str, p: &mut usize) {
    while let Some(c) = char_at(s, *p) {
        if !(is_pipe(c) || is_ws(c)) {
            break;
        }
        *p += c.len_utf8();
    }
}

struct Tag {
    name: String,
    close: bool,
    attrs: Vec<(String, String)>,
    /// 标签结束（`>` 之后）的字节偏移
    end: usize,
}

impl Tag {
    fn attr(&self, key: &str) -> Option<String> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
    }
}

/// 读一个 DSML 标记：`<` + 可选 `/` + 至少一根竖线 + 竖线/空白 + `DSML` + 竖线/空白。
/// 返回（标记长度, 是否闭合）。标记之后才是标签名，标签名前可能还有一个空格。
fn dsml_mark_at(s: &str, start: usize) -> Option<(usize, bool)> {
    let mut p = start;
    if char_at(s, p)? != '<' {
        return None;
    }
    p += 1;
    skip_ws(s, &mut p);
    let mut close = false;
    if char_at(s, p) == Some('/') {
        close = true;
        p += 1;
        skip_ws(s, &mut p);
    }
    if !char_at(s, p).is_some_and(is_pipe) {
        return None;
    }
    skip_pipe_ws(s, &mut p);
    if !s.get(p..)?.starts_with("DSML") {
        return None;
    }
    p += 4;
    skip_pipe_ws(s, &mut p);
    Some((p - start, close))
}

fn dsml_tag_at(s: &str, i: usize) -> Option<Tag> {
    let (mark_len, close) = dsml_mark_at(s, i)?;
    let mut p = i + mark_len;
    skip_ws(s, &mut p);
    let name_start = p;
    while let Some(c) = char_at(s, p) {
        if c.is_ascii_alphanumeric() || c == '_' {
            p += c.len_utf8();
        } else {
            break;
        }
    }
    if p == name_start {
        return None;
    }
    let name = s.get(name_start..p)?.to_ascii_lowercase();
    let (attrs, end) = tag_attrs(s, p)?;
    Some(Tag {
        name,
        close,
        attrs,
        end,
    })
}

fn tag_attrs(s: &str, from: usize) -> Option<(Vec<(String, String)>, usize)> {
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut p = from;
    loop {
        // 原生形态的标签在 `>` 前还有一根竖线（`<｜DSML｜｜invoke name="bash"｜>`），
        // 双竖线形态则没有，所以属性区两端都按「竖线/空白」跳过
        skip_pipe_ws(s, &mut p);
        match char_at(s, p) {
            Some('>') => return Some((attrs, p + 1)),
            Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-' => {
                let key_start = p;
                while let Some(c) = char_at(s, p) {
                    if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':') {
                        p += c.len_utf8();
                    } else {
                        break;
                    }
                }
                let key = s.get(key_start..p)?.to_ascii_lowercase();
                skip_ws(s, &mut p);
                if char_at(s, p) != Some('=') {
                    continue;
                }
                p += 1;
                skip_ws(s, &mut p);
                if char_at(s, p) != Some('"') {
                    continue;
                }
                p += 1;
                let val_start = p;
                while let Some(c) = char_at(s, p) {
                    if c == '"' {
                        break;
                    }
                    p += c.len_utf8();
                }
                let value = s.get(val_start..p)?.to_string();
                if char_at(s, p) == Some('"') {
                    p += 1;
                }
                attrs.push((key, value));
            }
            _ => return None,
        }
    }
}

/// 纯文本包裹 `<tool_call>` / `</tool_call>` / `<function_calls>`：与 DSML 的 calls
/// 块同义，只是没有竖线标记。
fn plain_block_tag_at(s: &str, p: usize) -> Option<(bool, usize)> {
    const TAGS: [(&str, &str); 3] = [
        ("<tool_call>", "</tool_call>"),
        ("<tool_calls>", "</tool_calls>"),
        ("<function_calls>", "</function_calls>"),
    ];
    let rest = s.get(p..)?;
    for (open, close) in TAGS {
        if starts_with_ascii_ci(rest, close) {
            return Some((true, p + close.len()));
        }
        if starts_with_ascii_ci(rest, open) {
            return Some((false, p + open.len()));
        }
    }
    None
}

fn starts_with_ascii_ci(s: &str, pat: &str) -> bool {
    match s.get(..pat.len()) {
        Some(head) => head.eq_ignore_ascii_case(pat),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// 回归：标记关键字被流分片切断在字母中间（`<｜｜D` / `<｜｜DS` / `<｜｜DSM`）时，
    /// `has_marker_start` 必须仍判定为「可能延续」而继续扣留；否则半截标记会被当正文放行，
    /// 后续帧不再进扣留，工具调用退化成纯文本标签。
    #[test]
    fn marker_prefix_cut_mid_keyword_still_held() {
        for (cut, want) in [
            ("<", true),
            ("<｜", true),
            ("<｜｜", true),
            ("<｜｜D", true),
            ("<｜｜DS", true),
            ("<｜｜DSM", true),
            ("<｜｜DSML", true),
            ("<tool_c", true),
            ("<tool_cal", true),
            ("正常文本 a ", false),
            ("普通 <code> 片段", false),
        ] {
            assert_eq!(
                has_marker_start(&format!("前文一些字{cut}")),
                want,
                "prefix {cut:?} 的 has_marker_start 判定错误"
            );
        }
    }

    /// 回归：增量扫描器必须与全量 `has_marker_start` 逐帧等价（含标记跨帧、尾部半截、
    /// 缓冲被重置三种情形），否则护栏会在扣留期误放行或永久扣住。
    #[test]
    fn incremental_scanner_matches_full_scan_frame_by_frame() {
        let samples = [
            "普通正文，没有标记。",
            "count < total",
            "看这个 <｜",
            "前缀 <｜｜DS",
            "前缀 <｜｜DSML｜｜ calls>",
            "大写 <TOOL_CALL> 形态",
            "<|DSML|invoke name=\"read\">",
            "尾巴 <tool_c",
            "尾巴 <tool_cal",
            "中文与 emoji 🐧 混排 <",
            "超过十六个字符的尾巴 <abcdefghijklmnopq",
        ];
        for sample in samples {
            // 逐字符追加，模拟最坏情况的流式分片
            let mut scanner = MarkerStartScanner::new();
            let mut acc = String::new();
            for ch in sample.chars() {
                acc.push(ch);
                assert_eq!(
                    scanner.check(&acc),
                    has_marker_start(&acc),
                    "分片 {acc:?} 的增量判定与全量不一致"
                );
            }
        }

        // 跨帧标记：标记正好被重叠窗口外的分片切开
        let mut scanner = MarkerStartScanner::new();
        let mut acc = String::from("前面一大段正文，足够长，长到超过重叠窗口");
        assert_eq!(scanner.check(&acc), has_marker_start(&acc));
        acc.push_str("<tool_");
        assert_eq!(scanner.check(&acc), has_marker_start(&acc));
        acc.push_str("call>");
        assert!(scanner.check(&acc), "跨帧标记必须被识别");
        assert!(scanner.check(&acc), "已确认后恒为 true");

        // 缓冲被重置（护栏放回后重新扣留）：必须重新全量扫
        let mut scanner = MarkerStartScanner::new();
        assert!(scanner.check("<｜｜DSML｜｜ calls>"));
        scanner = MarkerStartScanner::new();
        assert!(!scanner.check("干净的新缓冲"));
    }

    /// 真实输出：双全角竖线、标签名前一个空格、闭合标签漏掉末尾竖线。
    const OBSERVED: &str = "<｜｜DSML｜｜ calls>\n<｜｜DSML｜｜ invoke name=\"bash\">\n<｜｜DSML｜｜ parameter name=\"command\" string=\"true\">pwd; ls -la | head -40</｜｜DSML｜｜ parameter>\n<｜｜DSML｜｜ parameter name=\"description\" string=\"true\">查看当前工作目录内容</｜｜DSML｜｜ parameter>\n</｜｜DSML｜｜ invoke>\n</｜｜DSML｜｜ calls>";

    /// DeepSeek 官方形态：单根全角竖线，闭合完整。
    const NATIVE: &str = "<｜DSML｜｜tool_calls｜>\n<｜DSML｜｜invoke name=\"bash\"｜>\n<｜DSML｜｜parameter name=\"command\" string=\"true\">pwd</｜DSML｜｜parameter｜>\n</｜DSML｜｜invoke｜>\n</｜DSML｜｜tool_calls｜>";

    /// 半角竖线：上游转码后常见的形态。
    const ASCII_PIPES: &str = "<|DSML|invoke name=\"read\"><|DSML|parameter name=\"path\" string=\"true\">a.txt</|DSML|parameter></|DSML|invoke>";

    #[test]
    fn reads_observed_double_pipe_form() {
        let split = split_text_calls(OBSERVED, &names(&["bash", "read"]));
        assert!(split.text.is_empty(), "text: {:?}", split.text);
        assert_eq!(split.calls.len(), 1);
        assert_eq!(split.calls[0].name, "bash");
        let args: Value = serde_json::from_str(&split.calls[0].arguments).unwrap();
        assert_eq!(args["command"], "pwd; ls -la | head -40");
        assert_eq!(args["description"], "查看当前工作目录内容");
    }

    #[test]
    fn reads_native_single_pipe_form() {
        let split = split_text_calls(NATIVE, &names(&["bash"]));
        assert_eq!(split.calls.len(), 1);
        assert_eq!(split.calls[0].name, "bash");
        let args: Value = serde_json::from_str(&split.calls[0].arguments).unwrap();
        assert_eq!(args["command"], "pwd");
    }

    #[test]
    fn reads_ascii_pipe_form() {
        let split = split_text_calls(ASCII_PIPES, &names(&["read"]));
        assert_eq!(split.calls.len(), 1);
        assert_eq!(split.calls[0].name, "read");
        let args: Value = serde_json::from_str(&split.calls[0].arguments).unwrap();
        assert_eq!(args["path"], "a.txt");
    }

    #[test]
    fn keeps_text_around_calls() {
        let raw = format!("我先看一下目录。\n{OBSERVED}\n看到了。");
        let split = split_text_calls(&raw, &names(&["bash"]));
        assert_eq!(split.calls.len(), 1);
        assert_eq!(split.text, "我先看一下目录。\n\n看到了。");
    }

    #[test]
    fn json_typed_parameter_is_decoded() {
        let raw = "<｜DSML｜｜invoke name=\"bash\"｜><｜DSML｜｜parameter name=\"limit\" string=\"false\">40</｜DSML｜｜parameter｜></｜DSML｜｜invoke｜>";
        let split = split_text_calls(raw, &names(&["bash"]));
        assert_eq!(split.calls.len(), 1);
        let args: Value = serde_json::from_str(&split.calls[0].arguments).unwrap();
        assert_eq!(args["limit"], 40);
    }

    #[test]
    fn multiple_invokes_in_one_block() {
        let raw = concat!(
            "<｜｜DSML｜｜ calls>\n",
            "<｜｜DSML｜｜ invoke name=\"read\"><｜｜DSML｜｜ parameter name=\"path\" string=\"true\">a</｜｜DSML｜｜ parameter></｜｜DSML｜｜ invoke>\n",
            "<｜｜DSML｜｜ invoke name=\"read\"><｜｜DSML｜｜ parameter name=\"path\" string=\"true\">b</｜｜DSML｜｜ parameter></｜｜DSML｜｜ invoke>\n",
            "</｜｜DSML｜｜ calls>"
        );
        let split = split_text_calls(raw, &names(&["read"]));
        assert_eq!(split.calls.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(&split.calls[1].arguments).unwrap()["path"],
            "b"
        );
    }

    #[test]
    fn reads_json_block_form() {
        let raw = "好，我来查。\n<tool_call>{\"name\":\"bash\",\"arguments\":{\"command\":\"pwd\"}}</tool_call>";
        let split = split_text_calls(raw, &names(&["bash"]));
        assert_eq!(split.calls.len(), 1);
        assert_eq!(split.text, "好，我来查。");
        let args: Value = serde_json::from_str(&split.calls[0].arguments).unwrap();
        assert_eq!(args["command"], "pwd");
    }

    #[test]
    fn unknown_tool_leaves_text_alone() {
        // 工具名对不上（模型在讲解这段标记、或纯属臆造）：原文交回，绝不吞内容。
        let raw = "<｜DSML｜｜invoke name=\"nonexistent\"｜><｜DSML｜｜parameter name=\"a\" string=\"true\">1</｜DSML｜｜parameter｜></｜DSML｜｜invoke｜>";
        let split = split_text_calls(raw, &names(&["bash"]));
        assert!(split.calls.is_empty());
        assert_eq!(split.text, raw);
    }

    #[test]
    fn unclosed_parameter_leaves_text_alone() {
        let raw = "<｜DSML｜｜invoke name=\"bash\"｜><｜DSML｜｜parameter name=\"command\" string=\"true\">pwd";
        let split = split_text_calls(raw, &names(&["bash"]));
        assert!(split.calls.is_empty());
        assert_eq!(split.text, raw);
    }

    #[test]
    fn lone_closing_wrapper_is_dropped() {
        // 上游自己做了原生调用，只在正文里留下包裹的闭合标记
        let split = split_text_calls("好</｜｜DSML｜｜ calls>", &names(&["bash"]));
        assert!(split.calls.is_empty());
        assert_eq!(split.text, "好");
    }

    #[test]
    fn prose_without_marks_is_untouched() {
        let raw = "直接说结论：用 ls 看一下就行。";
        let split = split_text_calls(raw, &names(&["bash"]));
        assert!(split.calls.is_empty());
        assert_eq!(split.text, raw);
    }

    #[test]
    fn no_declared_tools_means_no_parse() {
        let split = split_text_calls(OBSERVED, &[]);
        assert!(split.calls.is_empty());
        assert_eq!(split.text, OBSERVED);
    }

    #[test]
    fn declared_name_casing_wins() {
        let raw = "<｜DSML｜｜invoke name=\"Bash\"｜></｜DSML｜｜invoke｜>";
        let split = split_text_calls(raw, &names(&["bash"]));
        assert_eq!(split.calls.len(), 1);
        assert_eq!(split.calls[0].name, "bash");
    }

    #[test]
    fn omitted_string_attribute_parses_json_number_and_bool() {
        let raw = "<|DSML|invoke name=\"read\"><|DSML|parameter name=\"limit\">40</|DSML|parameter><|DSML|parameter name=\"recursive\">true</|DSML|parameter><|DSML|parameter name=\"path\">src/main.rs</|DSML|parameter></|DSML|invoke>";
        let split = split_text_calls(raw, &names(&["read"]));
        assert_eq!(split.calls.len(), 1);
        let args: Value = serde_json::from_str(&split.calls[0].arguments).unwrap();
        assert_eq!(args["limit"], serde_json::json!(40));
        assert_eq!(args["recursive"], serde_json::json!(true));
        assert_eq!(args["path"], serde_json::json!("src/main.rs"));
    }

    #[test]
    fn split_json_blocks_ignores_outer_tool_calls_wrapper() {
        let raw = "<tool_calls><tool_call>{\"name\":\"bash\",\"arguments\":{\"cmd\":\"ls\"}}</tool_call></tool_calls>";
        let split = split_text_calls(raw, &names(&["bash"]));
        assert_eq!(split.calls.len(), 1);
        assert_eq!(split.calls[0].name, "bash");
        assert!(split.calls[0].arguments.contains("\"cmd\":\"ls\""));
    }

    #[test]
    fn tail_has_partial_marker_catches_uppercase_tool_call() {
        assert!(tail_has_partial_marker("prefix <TOOL_"));
    }
}
