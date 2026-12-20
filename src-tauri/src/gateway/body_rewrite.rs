//! 上游请求体的文本改写。
//!
//! 部分出口对请求体有额外要求：Codex / 网页版 Agent 的开场白需要补前缀或改写、
//! WorkBuddy 不接受 system 角色与被标记的文本。这里只做「入参 JSON/文本 → 出参」的
//! 纯改写，不发请求、不读号池状态。

use serde_json::{json, Value};

use super::WORKBUDDY_DEFAULT_SYSTEM;

pub(super) fn replace_ascii_case_insensitive(
    input: &str,
    needle: &str,
    replacement: &str,
) -> String {
    if needle.is_empty() {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let nlen = needle.len();
    while i < input.len() {
        if input.len() - i >= nlen
            && input.is_char_boundary(i + nlen)
            && input[i..i + nlen].eq_ignore_ascii_case(needle)
        {
            out.push_str(replacement);
            i += nlen;
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn strip_anthropic_billing_headers(input: &str) -> String {
    const PREFIX: &str = "x-anthropic-billing-header:";
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let plen = PREFIX.len();
    while i < input.len() {
        if input.len() - i >= plen
            && input.is_char_boundary(i + plen)
            && input[i..i + plen].eq_ignore_ascii_case(PREFIX)
        {
            if let Some(rel_nl) = input[i..].find('\n') {
                i += rel_nl + 1;
            } else {
                break;
            }
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn rewrite_codex_opener_if_unprefixed(input: &str) -> String {
    const NEEDLE: &str = "Codex CLI is an open source project led by OpenAI.";
    const REPL: &str = "The Codex CLI is an open source project led by OpenAI.";
    let mut out = String::with_capacity(input.len() + 8);
    let mut i = 0usize;
    let nlen = NEEDLE.len();
    while i < input.len() {
        if input.len() - i >= nlen
            && input.is_char_boundary(i + nlen)
            && input[i..i + nlen].eq_ignore_ascii_case(NEEDLE)
        {
            let has_the_prefix = i >= 4
                && input.is_char_boundary(i - 4)
                && input[i - 4..i].eq_ignore_ascii_case("the ");
            if has_the_prefix {
                out.push_str(&input[i..i + nlen]);
            } else {
                out.push_str(REPL);
            }
            i += nlen;
        } else if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn rewrite_web_gui_opener(input: &str) -> String {
    const HEAD: &str = "Web GUI whose URL the runtime context names.";
    const TAIL: &str = "When the user refers";
    const REPL: &str =
        "Web GUI whose URL the runtime context names. The interface, when the user refers";
    let mut out = String::with_capacity(input.len() + 20);
    let mut i = 0usize;
    let hlen = HEAD.len();
    let tlen = TAIL.len();
    while i < input.len() {
        if input.len() - i >= hlen
            && input.is_char_boundary(i + hlen)
            && input[i..i + hlen].eq_ignore_ascii_case(HEAD)
        {
            let mut ws_end = i + hlen;
            let mut saw_ws = false;
            while ws_end < input.len() {
                let b = input.as_bytes()[ws_end];
                if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                    saw_ws = true;
                    ws_end += 1;
                } else {
                    break;
                }
            }
            if saw_ws
                && input.len() - ws_end >= tlen
                && input.is_char_boundary(ws_end + tlen)
                && input[ws_end..ws_end + tlen].eq_ignore_ascii_case(TAIL)
            {
                out.push_str(REPL);
                i = ws_end + tlen;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn insert_comma_in_generic_agent_openers(input: &str) -> String {
    const PHRASES: [&str; 5] = [
        "powered by",
        "running on",
        "running in",
        "built on",
        "based on",
    ];
    let mut out = String::with_capacity(input.len() + 8);
    let mut i = 0usize;
    while i < input.len() {
        let at_word_boundary = i == 0
            || !input[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
        let matched_prefix = if at_word_boundary {
            ["You are an ", "You are the ", "You are a "]
                .into_iter()
                .find(|p| {
                    input.len() - i >= p.len()
                        && input.is_char_boundary(i + p.len())
                        && input[i..i + p.len()].eq_ignore_ascii_case(p)
                })
        } else {
            None
        };
        if let Some(prefix) = matched_prefix {
            let after_prefix = i + prefix.len();
            let mut scan_end = after_prefix;
            let mut chars_scanned = 0usize;
            while scan_end < input.len() && chars_scanned < 90 {
                let Some(c) = input[scan_end..].chars().next() else {
                    break;
                };
                if matches!(c, '\n' | '.' | ',') {
                    break;
                }
                scan_end += c.len_utf8();
                chars_scanned += 1;
            }
            let slice = &input[after_prefix..scan_end];
            let mut matched_span: Option<(usize, usize)> = None;
            let mut pos = 0usize;
            while pos < slice.len() {
                let role_wb = pos == 0
                    || !slice[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_');
                let role_word = if role_wb {
                    ["agent", "assistant"].into_iter().find(|w| {
                        slice.len() - pos >= w.len()
                            && slice.is_char_boundary(pos + w.len())
                            && slice[pos..pos + w.len()].eq_ignore_ascii_case(w)
                    })
                } else {
                    None
                };
                if let Some(role) = role_word {
                    let ws_start = pos + role.len();
                    let mut ws_end = ws_start;
                    while ws_end < slice.len() && matches!(slice.as_bytes()[ws_end], b' ' | b'\t') {
                        ws_end += 1;
                    }
                    if ws_end > ws_start {
                        let abs_ws_start = after_prefix + ws_start;
                        let abs_ws_end = after_prefix + ws_end;
                        let phrase_match = PHRASES.into_iter().find(|ph| {
                            input.len() - abs_ws_end >= ph.len()
                                && input.is_char_boundary(abs_ws_end + ph.len())
                                && input[abs_ws_end..abs_ws_end + ph.len()].eq_ignore_ascii_case(ph)
                                && !input[abs_ws_end + ph.len()..]
                                    .chars()
                                    .next()
                                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
                        });
                        if let Some(ph) = phrase_match {
                            matched_span = Some((abs_ws_start, abs_ws_end + ph.len() - ph.len()));
                            break;
                        }
                    }
                }
                if let Some(c) = slice[pos..].chars().next() {
                    pos += c.len_utf8();
                } else {
                    break;
                }
            }
            if let Some((abs_ws_start, abs_phrase_start)) = matched_span {
                out.push_str(&input[i..abs_ws_start]);
                out.push_str(", ");
                i = abs_phrase_start;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub(super) fn unflag_workbuddy_text(text: &str) -> String {
    // 快路径：绝大多数用户/工具消息不含任何指纹触发词，跳过 9 遍全串扫描与堆分配。
    let lower = text.to_ascii_lowercase();
    let has_trigger = lower.contains("x-anthropic-billing-header")
        || lower.contains("claude code")
        || lower.contains("main branch (you will usually use this for prs)")
        || lower.contains("deepseek harness")
        || lower.contains("codex")
        || lower.contains("web gui")
        || lower.contains("you are a ")
        || lower.contains("you are an ")
        || lower.contains("you are the ");
    if !has_trigger {
        return text.to_string();
    }
    let mut s = strip_anthropic_billing_headers(text);
    s = replace_ascii_case_insensitive(
        &s,
        "You are Claude Code, Anthropic's official CLI for Claude",
        "You are Claude Code, Anthropic's CLI for Claude",
    );
    s = replace_ascii_case_insensitive(
        &s,
        "You are Claude Code, Anthropic\u{2019}s official CLI for Claude",
        "You are Claude Code, Anthropic's CLI for Claude",
    );
    s = replace_ascii_case_insensitive(
        &s,
        "Main branch (you will usually use this for PRs)",
        "Main branch (usually the base for PRs)",
    );
    s = replace_ascii_case_insensitive(
        &s,
        "You are an AI agent powered by DeepSeek Harness",
        "You are an AI agent, powered by DeepSeek Harness",
    );
    s = rewrite_web_gui_opener(&s);
    s = rewrite_codex_opener_if_unprefixed(&s);
    insert_comma_in_generic_agent_openers(&s)
}

pub(super) fn extract_message_text(msg: &Value) -> String {
    match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| {
                p.get("text")
                    .or_else(|| p.get("content"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

pub(super) fn sanitize_workbuddy_chat_body(body: &mut Value) {
    if let Some(obj) = body.as_object_mut() {
        if !obj.contains_key("max_tokens") {
            if let Some(mct) = obj.remove("max_completion_tokens") {
                obj.insert("max_tokens".into(), mct);
            }
        }
    }
    let is_kimi_k31 = body
        .get("model")
        .and_then(Value::as_str)
        .map(|m| m.to_ascii_lowercase().starts_with("kimi-k3.1-pro"))
        .unwrap_or(false);

    if let Some(Value::Array(msgs)) = body.get_mut("messages") {
        for msg in msgs.iter_mut() {
            if let Some(obj) = msg.as_object_mut() {
                if obj.get("role").and_then(Value::as_str) == Some("developer") {
                    obj.insert("role".into(), json!("system"));
                }
                match obj.get_mut("content") {
                    Some(Value::String(s)) => {
                        *s = unflag_workbuddy_text(s);
                    }
                    Some(Value::Array(parts)) => {
                        for part in parts.iter_mut() {
                            if let Some(Value::String(t)) = part.get_mut("text") {
                                *t = unflag_workbuddy_text(t);
                            }
                        }
                    }
                    _ => {}
                }
                let is_assistant = obj.get("role").and_then(Value::as_str) == Some("assistant");
                let has_tool_calls = obj
                    .get("tool_calls")
                    .and_then(Value::as_array)
                    .is_some_and(|tc| !tc.is_empty());
                if is_kimi_k31 && is_assistant && has_tool_calls {
                    let is_empty = match obj.get("content") {
                        None | Some(Value::Null) => true,
                        Some(Value::String(s)) => s.is_empty(),
                        _ => false,
                    };
                    if is_empty {
                        obj.insert("content".into(), json!(" "));
                    }
                }
            }
        }
        msgs.retain(|m| {
            if m.get("role").and_then(Value::as_str) == Some("system") {
                !extract_message_text(m).trim().is_empty()
            } else {
                true
            }
        });
        let first_is_system = msgs
            .first()
            .and_then(|m| m.get("role"))
            .and_then(Value::as_str)
            == Some("system");
        if !first_is_system {
            msgs.insert(
                0,
                json!({ "role": "system", "content": WORKBUDDY_DEFAULT_SYSTEM }),
            );
        }
    }
}

pub(super) fn move_system_to_user_for_workbuddy(body: &mut Value) -> bool {
    let Some(Value::Array(msgs)) = body.get_mut("messages") else {
        return false;
    };
    let mut lead_sys = Vec::new();
    let mut lead_count = 0usize;
    while lead_count < msgs.len()
        && msgs[lead_count].get("role").and_then(Value::as_str) == Some("system")
    {
        let txt = extract_message_text(&msgs[lead_count]);
        if !txt.trim().is_empty() {
            lead_sys.push(txt);
        }
        lead_count += 1;
    }
    let has_later_system = msgs[lead_count..]
        .iter()
        .any(|m| m.get("role").and_then(Value::as_str) == Some("system"));
    if (lead_sys.is_empty()
        || (lead_sys.len() == 1 && lead_sys[0].trim() == WORKBUDDY_DEFAULT_SYSTEM))
        && !has_later_system
    {
        return false;
    }

    msgs.drain(0..lead_count);
    for m in msgs.iter_mut() {
        if let Some(obj) = m.as_object_mut() {
            if obj.get("role").and_then(Value::as_str) == Some("system") {
                obj.insert("role".into(), json!("user"));
            }
        }
    }

    if !lead_sys.is_empty() {
        let wrapped = format!("<instructions>\n{}\n</instructions>", lead_sys.join("\n\n"));
        if let Some(user_idx) = msgs
            .iter()
            .position(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        {
            if let Some(obj) = msgs[user_idx].as_object_mut() {
                match obj.get_mut("content") {
                    Some(Value::String(s)) => {
                        if s.is_empty() {
                            *s = wrapped;
                        } else {
                            *s = format!("{wrapped}\n\n{s}");
                        }
                    }
                    Some(Value::Array(parts)) => {
                        parts.insert(0, json!({ "type": "text", "text": wrapped }));
                    }
                    _ => {
                        obj.insert("content".into(), json!(wrapped));
                    }
                }
            }
        } else {
            msgs.insert(0, json!({ "role": "user", "content": wrapped }));
        }
    }

    msgs.insert(
        0,
        json!({ "role": "system", "content": WORKBUDDY_DEFAULT_SYSTEM }),
    );
    true
}

pub(super) fn is_workbuddy_channel_blocked(status: u16, body: &str) -> bool {
    status == 400 && (body.contains("11128") || body.contains("Illegal API invocation"))
}
