//! Hermes Agent `config.yaml` 的定点行级读写。
//!
//! Hermes 使用 YAML（且自身保存时会保留注释、追加 `_config_version` 等键），而仓库没有
//! 引入 YAML 解析 crate。这里只编辑顶层的 `providers` 与 `model` 两个块：
//! - 其它顶层键、注释、顺序、换行风格（LF/CRLF）原样保留；
//! - 对锚点/别名、非映射形态等无法安全行级改写的结构直接拒绝，绝不猜测或清空原文件；
//! - `providers.qwitch` 由本应用拥有，写入时整块替换，还原时仅删除该子块。

use super::common::escape_yaml_double_quoted;
use crate::domain::{encode_hermes_model_key, AgentExposedModel};

const PROVIDER_ID: &str = "qwitch";

#[derive(Debug, Clone)]
struct LineDoc {
    lines: Vec<String>,
    crlf: bool,
    trailing_newline: bool,
}

impl LineDoc {
    fn parse(raw: &str) -> Self {
        let crlf = raw.contains("\r\n");
        let trailing_newline = raw.ends_with('\n');
        let mut body = raw;
        if let Some(stripped) = body.strip_suffix('\n') {
            body = stripped;
        }
        if let Some(stripped) = body.strip_suffix('\r') {
            body = stripped;
        }
        let lines = if body.is_empty() {
            Vec::new()
        } else {
            body.split('\n')
                .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
                .collect()
        };
        Self {
            lines,
            crlf,
            trailing_newline,
        }
    }

    fn render(&self) -> String {
        if self.lines.is_empty() {
            return String::new();
        }
        let sep = if self.crlf { "\r\n" } else { "\n" };
        let mut out = self.lines.join(sep);
        if self.trailing_newline || !self.lines.is_empty() {
            out.push_str(sep);
        }
        out
    }
}

#[derive(Debug, Clone)]
struct Section {
    key: Option<String>,
    lines: Vec<String>,
}

/// 解析 YAML 行首（缩进之后）的 `key: value`。
///
/// 返回 `(key, indent_chars, colon 之后原始片段)`。支持单/双引号键；只接受冒号后跟空白或行尾
/// 的映射写法，避免把 `https://...` 这类标量误当键。
fn parse_key_line(line: &str) -> Option<(String, usize, &str)> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    if rest.is_empty() || rest.starts_with('#') || rest.starts_with("- ") || rest == "-" {
        return None;
    }

    let (key, after_key) = if let Some(stripped) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = stripped.char_indices();
        let mut closed_at = None;
        while let Some((idx, ch)) = chars.next() {
            match ch {
                '\\' => {
                    let (_, esc) = chars.next()?;
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        other => out.push(other),
                    }
                }
                '"' => {
                    closed_at = Some(idx + 1);
                    break;
                }
                other => out.push(other),
            }
        }
        let closed_at = closed_at?;
        (out, &stripped[closed_at..])
    } else if let Some(stripped) = rest.strip_prefix('\'') {
        let mut out = String::new();
        let bytes = stripped.as_bytes();
        let mut i = 0usize;
        let mut closed_at = None;
        while i < bytes.len() {
            let ch = stripped[i..].chars().next()?;
            if ch == '\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                closed_at = Some(i + 1);
                break;
            }
            out.push(ch);
            i += ch.len_utf8();
        }
        let closed_at = closed_at?;
        (out, &stripped[closed_at..])
    } else {
        let mut found = None;
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        for (idx, ch) in rest.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if in_double {
                if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_double = false;
                }
                continue;
            }
            if in_single {
                if ch == '\'' {
                    in_single = false;
                }
                continue;
            }
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => break,
                ':' => {
                    let next = rest[idx + 1..].chars().next();
                    if next.is_none() || next.is_some_and(char::is_whitespace) {
                        found = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        let idx = found?;
        (rest[..idx].trim_end().to_string(), &rest[idx..])
    };

    let after_key = after_key.trim_start();
    let after_colon = after_key.strip_prefix(':')?;
    Some((key, indent, after_colon))
}

fn top_level_key(line: &str) -> Option<String> {
    if line.starts_with([' ', '\t']) {
        return None;
    }
    parse_key_line(line).map(|(key, _, _)| key)
}

fn is_doc_marker(line: &str) -> bool {
    let t = line.trim();
    t == "---" || t == "..."
}

fn parse_sections(lines: Vec<String>) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    for line in lines {
        if let Some(key) = top_level_key(&line) {
            sections.push(Section {
                key: Some(key),
                lines: vec![line],
            });
        } else if is_doc_marker(&line) {
            sections.push(Section {
                key: None,
                lines: vec![line],
            });
        } else if let Some(last) = sections.last_mut() {
            last.lines.push(line);
        } else {
            sections.push(Section {
                key: None,
                lines: vec![line],
            });
        }
    }
    sections
}

fn render_sections(sections: Vec<Section>) -> Vec<String> {
    sections
        .into_iter()
        .flat_map(|section| section.lines.into_iter())
        .collect()
}

/// 去除行内注释并返回「有效值 + 原始注释片段（含 `#`）」。
fn split_value_comment(raw: &str) -> (&str, Option<&str>) {
    let bytes = raw.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => {
                let at_start = idx == 0;
                let prev_ws = idx > 0 && matches!(bytes[idx - 1], b' ' | b'\t');
                if at_start || prev_ws {
                    return (raw[..idx].trim_end(), Some(&raw[idx..]));
                }
            }
            _ => {}
        }
    }
    (raw.trim_end(), None)
}

fn unescape_double_quoted(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// 解析一个标量（单/双引号或裸标量）。无法完整引号闭合时按原样返回有效片段。
pub(crate) fn parse_yaml_scalar(raw: &str) -> String {
    let (cleaned, _) = split_value_comment(raw);
    let cleaned = cleaned.trim();
    if let Some(rest) = cleaned.strip_prefix('"') {
        let mut escaped = false;
        for (idx, ch) in rest.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return unescape_double_quoted(&rest[..idx]);
            }
        }
        return rest.to_string();
    }
    if let Some(rest) = cleaned.strip_prefix('\'') {
        let bytes = rest.as_bytes();
        let mut out = String::new();
        let mut i = 0usize;
        while i < bytes.len() {
            let Some(ch) = rest[i..].chars().next() else {
                break;
            };
            if ch == '\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                return out;
            }
            out.push(ch);
            i += ch.len_utf8();
        }
        return out;
    }
    cleaned.to_string()
}

fn value_is_null_or_empty(raw: &str) -> bool {
    let (cleaned, _) = split_value_comment(raw);
    let cleaned = cleaned.trim();
    cleaned.is_empty() || cleaned == "~" || cleaned.eq_ignore_ascii_case("null") || cleaned == "{}"
}

fn inline_flow_mapping(cleaned: &str) -> Option<&str> {
    let trimmed = cleaned.trim();
    let inner = trimmed.strip_prefix('{')?.strip_suffix('}')?;
    if inner.contains(['{', '}']) || inner.contains(['[', ']']) {
        return None;
    }
    Some(inner)
}

/// 把 `{a: 1, b: "x"}` 的内部解析成 `(原始键, 原始值)` 列表；仅用于规范化 `model` 内联映射。
fn parse_flow_mapping_pairs(inner: &str) -> Result<Vec<(String, String)>, String> {
    if inner.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut pairs = Vec::new();
    let mut start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let chars: Vec<(usize, char)> = inner.char_indices().collect();
    let mut split_at = Vec::new();
    for (i, ch) in &chars {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if *ch == '\\' {
                escaped = true;
            } else if *ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if *ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            ',' => {
                split_at.push(*i);
            }
            _ => {}
        }
    }
    split_at.push(inner.len());
    for end in split_at {
        let part = inner[start..end].trim();
        start = end + 1;
        if part.is_empty() {
            continue;
        }
        let colon =
            find_top_level_colon(part).ok_or_else(|| "ERR_HERMES_YAML_UNSAFE".to_string())?;
        let key = part[..colon].trim();
        let value = part[colon + 1..].trim();
        if key.is_empty() {
            return Err("ERR_HERMES_YAML_UNSAFE".into());
        }
        pairs.push((key.to_string(), value.to_string()));
    }
    Ok(pairs)
}

fn find_top_level_colon(s: &str) -> Option<usize> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            ':' => return Some(idx),
            _ => {}
        }
    }
    None
}

/// 拒绝锚点/别名等无法安全做行级删除/替换的结构（引号内与注释内不算）。
fn contains_anchor_or_alias(lines: &[String]) -> bool {
    for line in lines {
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        let mut prev: Option<char> = None;
        for ch in line.chars() {
            if escaped {
                escaped = false;
                prev = Some(ch);
                continue;
            }
            if in_double {
                if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_double = false;
                }
                prev = Some(ch);
                continue;
            }
            if in_single {
                if ch == '\'' {
                    in_single = false;
                }
                prev = Some(ch);
                continue;
            }
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' if prev.is_none() || prev.is_some_and(|p| p.is_whitespace()) => break,
                '&' | '*' => {
                    let at_token_start = prev
                        .is_none_or(|p| p.is_whitespace() || matches!(p, ':' | '-' | ',' | '['));
                    if at_token_start {
                        return true;
                    }
                }
                _ => {}
            }
            prev = Some(ch);
        }
    }
    false
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

fn indent_str(line: &str) -> String {
    let n = indent_of(line);
    line[..n].to_string()
}

fn is_blank_or_comment(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn detect_child_indent(body: &[String]) -> Option<(usize, String)> {
    body.iter()
        .find(|line| !is_blank_or_comment(line))
        .map(|line| {
            let n = indent_of(line);
            (n, indent_str(line))
        })
}

#[derive(Debug, Clone)]
struct ChildEntry {
    key: String,
    start: usize,
    end: usize,
}

/// 计算 body 中直接子项（缩进恰好为 `child_indent` 的键行）的跨度。
///
/// 每个跨度的尾部空行/注释不计入其中，避免把下一个兄弟项前的注释一起删掉。
fn child_entries(body: &[String], child_indent: usize) -> Result<Vec<ChildEntry>, String> {
    let mut entries = Vec::new();
    for (idx, line) in body.iter().enumerate() {
        if is_blank_or_comment(line) {
            continue;
        }
        let indent = indent_of(line);
        if indent < child_indent {
            return Err("ERR_HERMES_YAML_UNSAFE".into());
        }
        if indent > child_indent {
            continue;
        }
        let Some((key, _, _)) = parse_key_line(line) else {
            // 直接子项必须是映射键；列表项/裸值说明该块不是映射。
            return Err("ERR_HERMES_YAML_UNSAFE".into());
        };
        let mut end = body.len();
        for (next_idx, next_line) in body.iter().enumerate().skip(idx + 1) {
            if is_blank_or_comment(next_line) {
                continue;
            }
            if indent_of(next_line) <= child_indent {
                end = next_idx;
                break;
            }
        }
        while end > idx + 1 && is_blank_or_comment(&body[end - 1]) {
            end -= 1;
        }
        entries.push(ChildEntry {
            key,
            start: idx,
            end,
        });
    }
    Ok(entries)
}

fn header_parts(section: &Section) -> Result<(String, String, Option<String>), String> {
    let header = section.lines.first().ok_or("ERR_HERMES_YAML_UNSAFE")?;
    let (key, _, after_colon) = parse_key_line(header).ok_or("ERR_HERMES_YAML_UNSAFE")?;
    let (value, comment) = split_value_comment(after_colon.trim_start());
    Ok((
        key,
        value.trim().to_string(),
        comment.map(ToString::to_string),
    ))
}

fn format_header(key: &str, comment: Option<&str>) -> String {
    match comment {
        Some(c) if !c.trim().is_empty() => format!("{key}:  {c}"),
        _ => format!("{key}:"),
    }
}

fn provider_entry_lines(
    exposed: &[AgentExposedModel],
    base_url: &str,
    token: &str,
    child_indent: &str,
) -> Vec<String> {
    let i1 = child_indent;
    let i2 = format!("{child_indent}  ");
    let i3 = format!("{child_indent}    ");
    let mut lines = vec![
        format!("{i1}{PROVIDER_ID}:"),
        format!("{i2}name: Qwitch"),
        format!("{i2}base_url: \"{}\"", escape_yaml_double_quoted(base_url)),
        format!("{i2}api_key: \"{}\"", escape_yaml_double_quoted(token)),
        format!("{i2}api_mode: chat_completions"),
        format!("{i2}discover_models: false"),
    ];
    if exposed.is_empty() {
        lines.push(format!("{i2}models: {{}}"));
        return lines;
    }
    lines.push(format!("{i2}models:"));
    for m in exposed {
        // Hermes 桌面端显示模型名时会裁掉最后一个 `/` 之前的前缀，这里写入编码后的键以保留
        // 订阅前缀（网关侧解析时还原，见 `encode_hermes_model_key`）。
        let model_key = encode_hermes_model_key(&m.wire_model_id);
        let key = format!("{i3}\"{}\":", escape_yaml_double_quoted(&model_key));
        match m.context_window.filter(|&c| c > 0) {
            Some(ctx) => {
                lines.push(key);
                lines.push(format!("{i3}  context_length: {ctx}"));
            }
            None => {
                lines.push(format!(
                    "{i3}\"{}\": {{}}",
                    escape_yaml_double_quoted(&model_key)
                ));
            }
        }
    }
    lines
}

fn insert_at_end_before_trailing_blanks(body: &mut Vec<String>, lines: Vec<String>) {
    let mut pos = body.len();
    while pos > 0 && body[pos - 1].trim().is_empty() {
        pos -= 1;
    }
    body.splice(pos..pos, lines);
}

fn remove_entries_descending(body: &mut Vec<String>, entries: &[ChildEntry]) {
    let mut sorted: Vec<&ChildEntry> = entries.iter().collect();
    sorted.sort_by_key(|e| e.start);
    sorted.reverse();
    for entry in sorted {
        body.drain(entry.start..entry.end);
    }
}

fn update_providers_section(
    section: &mut Section,
    exposed: &[AgentExposedModel],
    base_url: &str,
    token: &str,
) -> Result<(), String> {
    let (key, value, comment) = header_parts(section)?;
    if key != "providers" {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    }
    let mut body: Vec<String>;
    if value.is_empty() || value_is_null_or_empty(&value) {
        section.lines[0] = format_header("providers", comment.as_deref());
        body = section.lines[1..].to_vec();
    } else {
        let Some(inner) = inline_flow_mapping(&value) else {
            return Err("ERR_HERMES_YAML_UNSAFE".into());
        };
        if !inner.trim().is_empty() {
            // 非空内联映射不在安全行级改写范围内，拒绝而不是丢掉用户其它 provider。
            return Err("ERR_HERMES_YAML_UNSAFE".into());
        }
        section.lines[0] = format_header("providers", comment.as_deref());
        body = section.lines[1..].to_vec();
    }

    if contains_anchor_or_alias(&body) {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    }
    let (child_indent, child_indent_str) =
        detect_child_indent(&body).unwrap_or((2, "  ".to_string()));
    let entries = child_entries(&body, child_indent)?;

    let qwitch_entries: Vec<ChildEntry> = entries
        .iter()
        .filter(|e| e.key == PROVIDER_ID)
        .cloned()
        .collect();
    let insert_pos = qwitch_entries.iter().map(|e| e.start).min();
    let new_lines = provider_entry_lines(exposed, base_url, token, &child_indent_str);

    if !qwitch_entries.is_empty() {
        // 先替换第一个，再删掉重复项，避免索引失效。
        let mut sorted: Vec<&ChildEntry> = qwitch_entries.iter().collect();
        sorted.sort_by_key(|e| e.start);
        let first = sorted[0];
        for extra in sorted.into_iter().skip(1).rev() {
            body.drain(extra.start..extra.end);
        }
        body.splice(first.start..first.end, new_lines);
    } else if let Some(pos) = insert_pos {
        body.splice(pos..pos, new_lines);
    } else {
        insert_at_end_before_trailing_blanks(&mut body, new_lines);
    }

    section.lines = std::iter::once(section.lines[0].clone())
        .chain(body)
        .collect();
    Ok(())
}

fn append_new_section(sections: &mut Vec<Section>, key: &str, child_lines: Vec<String>) {
    let mut lines = vec![format!("{key}:")];
    lines.extend(child_lines);
    sections.push(Section {
        key: Some(key.to_string()),
        lines,
    });
}

fn flow_model_body(value: &str, child_indent: &str) -> Result<Vec<String>, String> {
    let Some(inner) = inline_flow_mapping(value) else {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    };
    let pairs = parse_flow_mapping_pairs(inner)?;
    Ok(pairs
        .into_iter()
        .map(|(k, v)| format!("{child_indent}{k}: {v}"))
        .collect())
}

fn update_model_section(section: &mut Section, default_wire: &str) -> Result<(), String> {
    let (key, value, comment) = header_parts(section)?;
    if key != "model" {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    }
    let mut body: Vec<String>;
    if value_is_null_or_empty(&value) {
        section.lines[0] = format_header("model", comment.as_deref());
        body = section.lines[1..].to_vec();
    } else if value.starts_with('{') {
        let converted = flow_model_body(&value, "  ")?;
        section.lines[0] = format_header("model", comment.as_deref());
        body = converted;
    } else if value.starts_with(['[', '|', '>', '&', '*']) {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    } else {
        // 历史的 `model: <模型名>` 标量写法：按 Hermes 归一化语义等价于 model.default。
        section.lines[0] = format_header("model", comment.as_deref());
        body = vec![format!("  default: {value}")];
    }

    if contains_anchor_or_alias(&body) {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    }
    let (child_indent, child_indent_str) =
        detect_child_indent(&body).unwrap_or((2, "  ".to_string()));
    let entries = child_entries(&body, child_indent)?;

    let provider_line = format!("{child_indent_str}provider: {PROVIDER_ID}");
    let default_line = format!(
        "{child_indent_str}default: \"{}\"",
        escape_yaml_double_quoted(default_wire)
    );

    // 处理 default：整体替换其跨度（可能是 dict 形式的多行块）为标量。
    replace_child_entry(&mut body, &entries, "default", vec![default_line.clone()])?;

    // provider 的 entries 索引在替换 default 后可能变化，重新计算。
    let entries = child_entries(&body, child_indent)?;
    replace_child_entry(&mut body, &entries, "provider", vec![provider_line])?;

    // 再校验一次空块：如果除注释外没有子项，保留头部（通常不会发生，因为刚写了两个键）。
    section.lines = std::iter::once(section.lines[0].clone())
        .chain(body)
        .collect();
    Ok(())
}

fn replace_child_entry(
    body: &mut Vec<String>,
    entries: &[ChildEntry],
    key: &str,
    replacement: Vec<String>,
) -> Result<(), String> {
    let mut matched: Vec<&ChildEntry> = entries.iter().filter(|e| e.key == key).collect();
    matched.sort_by_key(|e| e.start);
    if let Some(first) = matched.first() {
        for extra in matched.iter().skip(1).rev() {
            body.drain(extra.start..extra.end);
        }
        body.splice(first.start..first.end, replacement);
    } else {
        insert_at_end_before_trailing_blanks(body, replacement);
    }
    Ok(())
}

/// 写入 / 更新 Hermes 配置。
///
/// - `model_default: Some(...)` 仅用于主配置文件：同时更新 `model.provider=qwitch` 与
///   `model.default` 为标量；`None` 用于命名 profile，仅写入 `providers.qwitch`。
/// - `base_url` 需已带 `/v1` 尾缀。
pub(crate) fn write_hermes_config(
    raw: &str,
    exposed: &[AgentExposedModel],
    base_url: &str,
    token: &str,
    model_default: Option<&str>,
) -> Result<String, String> {
    let mut doc = LineDoc::parse(raw);
    let mut sections = parse_sections(std::mem::take(&mut doc.lines));

    if let Some(idx) = sections
        .iter()
        .position(|s| s.key.as_deref() == Some("providers"))
    {
        update_providers_section(&mut sections[idx], exposed, base_url, token)?;
    } else {
        let lines = provider_entry_lines(exposed, base_url, token, "  ");
        append_new_section(&mut sections, "providers", lines);
    }

    if let Some(default_wire) = model_default {
        let default_key = encode_hermes_model_key(default_wire);
        if let Some(idx) = sections
            .iter()
            .position(|s| s.key.as_deref() == Some("model"))
        {
            update_model_section(&mut sections[idx], &default_key)?;
        } else {
            let lines = vec![
                format!("  provider: {PROVIDER_ID}"),
                format!("  default: \"{}\"", escape_yaml_double_quoted(&default_key)),
            ];
            append_new_section(&mut sections, "model", lines);
        }
    }

    doc.lines = render_sections(sections);
    doc.trailing_newline = true;
    Ok(doc.render())
}

fn remove_qwitch_from_providers(section: &mut Section) -> Result<(), String> {
    let (key, value, comment) = header_parts(section)?;
    if key != "providers" {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    }
    if !value.is_empty() && !value_is_null_or_empty(&value) {
        if let Some(inner) = inline_flow_mapping(&value) {
            if inner.trim().is_empty() {
                return Ok(());
            }
        }
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    }
    let mut body = section.lines[1..].to_vec();
    if contains_anchor_or_alias(&body) {
        return Err("ERR_HERMES_YAML_UNSAFE".into());
    }
    let Some((child_indent, _)) = detect_child_indent(&body) else {
        return Ok(());
    };
    let entries = child_entries(&body, child_indent)?;
    let qwitch: Vec<ChildEntry> = entries
        .iter()
        .filter(|e| e.key == PROVIDER_ID)
        .cloned()
        .collect();
    if qwitch.is_empty() {
        return Ok(());
    }
    remove_entries_descending(&mut body, &qwitch);
    let remaining_entries = child_entries(&body, child_indent)?;
    if remaining_entries.is_empty() && body.iter().all(|line| is_blank_or_comment(line)) {
        // 只剩注释/空行：去掉空块头，保留注释行不丢。
        section.lines = body;
    } else {
        let mut lines = vec![format_header("providers", comment.as_deref())];
        lines.extend(body);
        section.lines = lines;
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ModelSelection {
    pub provider: Option<String>,
    pub default: Option<String>,
}

pub(crate) fn provider_points_to_qwitch(provider: &str) -> bool {
    let p = provider.trim().to_ascii_lowercase();
    p == PROVIDER_ID || p == format!("custom:{PROVIDER_ID}")
}

pub(crate) fn read_model_selection(raw: &str) -> ModelSelection {
    let doc = LineDoc::parse(raw);
    let sections = parse_sections(doc.lines);
    let Some(section) = sections.iter().find(|s| s.key.as_deref() == Some("model")) else {
        return ModelSelection::default();
    };
    let Ok((_, value, _)) = header_parts(section) else {
        return ModelSelection::default();
    };

    let mut selection = ModelSelection::default();
    let mut body = section.lines[1..].to_vec();
    if value.starts_with('{') {
        if let Ok(inner) = parse_flow_mapping_pairs(
            value
                .trim()
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .unwrap_or(""),
        ) {
            for (k, v) in inner {
                let key = parse_yaml_scalar(&k);
                let scalar = parse_yaml_scalar(&v);
                match key.as_str() {
                    "provider" => selection.provider = Some(scalar),
                    "default" => selection.default = Some(scalar),
                    _ => {}
                }
            }
            return selection;
        }
        return selection;
    }
    if !value_is_null_or_empty(&value) {
        // 标量 model 等价于 default。
        selection.default = Some(parse_yaml_scalar(&value));
        return selection;
    }

    let Some((child_indent, _)) = detect_child_indent(&body) else {
        return selection;
    };
    let Ok(entries) = child_entries(&body, child_indent) else {
        return selection;
    };
    for entry in entries {
        let entry_lines: Vec<String> = {
            let span = &body[entry.start..entry.end];
            span.to_vec()
        };
        if entry_lines.is_empty() {
            continue;
        }
        let Some((_, _, after_colon)) = parse_key_line(&entry_lines[0]) else {
            continue;
        };
        let (val, _) = split_value_comment(after_colon.trim_start());
        match entry.key.as_str() {
            "provider" => {
                if !value_is_null_or_empty(val) {
                    selection.provider = Some(parse_yaml_scalar(val));
                }
            }
            "default" => {
                if value_is_null_or_empty(val) {
                    // dict 形式：取嵌套的 model/default 与 provider。
                    let nested_body = entry_lines[1..].to_vec();
                    if let Some((nested_indent, _)) = detect_child_indent(&nested_body) {
                        if let Ok(nested_entries) = child_entries(&nested_body, nested_indent) {
                            for nested in nested_entries {
                                let Some(line) = nested_body.get(nested.start) else {
                                    continue;
                                };
                                let Some((_, _, rest)) = parse_key_line(line) else {
                                    continue;
                                };
                                let (nv, _) = split_value_comment(rest.trim_start());
                                match nested.key.as_str() {
                                    "model" | "default" => {
                                        if !value_is_null_or_empty(nv) {
                                            selection.default = Some(parse_yaml_scalar(nv));
                                        }
                                    }
                                    "provider"
                                        if selection.provider.is_none()
                                            && !value_is_null_or_empty(nv) =>
                                    {
                                        selection.provider = Some(parse_yaml_scalar(nv));
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                } else {
                    selection.default = Some(parse_yaml_scalar(val));
                }
            }
            _ => {}
        }
    }
    let _ = &mut body;
    selection
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct QwitchProviderReadback {
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub api_mode: Option<String>,
}

/// 读取 `providers.qwitch` 的关键字段（只做行级只读解析，不修改内容）。
pub(crate) fn read_qwitch_provider(raw: &str) -> Option<QwitchProviderReadback> {
    let doc = LineDoc::parse(raw);
    let sections = parse_sections(doc.lines);
    let section = sections
        .iter()
        .find(|s| s.key.as_deref() == Some("providers"))?;
    let (_, value, _) = header_parts(section).ok()?;
    if value.starts_with('{') {
        let inner = inline_flow_mapping(&value)?;
        let pairs = parse_flow_mapping_pairs(inner).ok()?;
        // 内联 providers 形状在 Hermes 中非常少见；这里只识别顶层包含 qwitch 的简单形态。
        if !pairs
            .iter()
            .any(|(k, _)| parse_yaml_scalar(k) == PROVIDER_ID)
        {
            return None;
        }
        return None;
    }
    if !value.is_empty() && !value_is_null_or_empty(&value) {
        return None;
    }
    let body = section.lines[1..].to_vec();
    let (child_indent, _) = detect_child_indent(&body)?;
    let entries = child_entries(&body, child_indent).ok()?;
    let entry = entries.into_iter().find(|e| e.key == PROVIDER_ID)?;
    let entry_lines = body[entry.start..entry.end].to_vec();
    let mut out = QwitchProviderReadback::default();
    let nested_body = entry_lines[1..].to_vec();
    let Some((nested_indent, _)) = detect_child_indent(&nested_body) else {
        return Some(out);
    };
    let Ok(nested_entries) = child_entries(&nested_body, nested_indent) else {
        return Some(out);
    };
    for nested in nested_entries {
        let Some(line) = nested_body.get(nested.start) else {
            continue;
        };
        let Some((_, _, rest)) = parse_key_line(line) else {
            continue;
        };
        let (val, _) = split_value_comment(rest.trim_start());
        if value_is_null_or_empty(val) {
            continue;
        }
        let scalar = parse_yaml_scalar(val);
        match nested.key.as_str() {
            "base_url" => out.base_url = Some(scalar),
            "api_key" => out.api_key = Some(scalar),
            "api_mode" => out.api_mode = Some(scalar),
            _ => {}
        }
    }
    Some(out)
}

/// 仅移除 `providers.qwitch`（命名 profile 与 force cleanup 使用）。
pub(crate) fn remove_qwitch_provider(raw: &str) -> Result<String, String> {
    let mut doc = LineDoc::parse(raw);
    let mut sections = parse_sections(std::mem::take(&mut doc.lines));
    if let Some(idx) = sections
        .iter()
        .position(|s| s.key.as_deref() == Some("providers"))
    {
        remove_qwitch_from_providers(&mut sections[idx])?;
    }
    doc.lines = render_sections(sections);
    Ok(doc.render())
}

/// 从原始配置提取 model 下某个直接子项的原始行，用于还原时保留原格式/缩进。
fn extract_model_entry(raw: &str, key: &str) -> Option<(Vec<String>, usize)> {
    let doc = LineDoc::parse(raw);
    let sections = parse_sections(doc.lines);
    let section = sections
        .iter()
        .find(|s| s.key.as_deref() == Some("model"))?;
    let (_, value, _) = header_parts(section).ok()?;
    if !value_is_null_or_empty(&value) {
        if let Some(inner) = inline_flow_mapping(&value) {
            if let Ok(pairs) = parse_flow_mapping_pairs(inner) {
                if let Some((_, val)) = pairs.into_iter().find(|(k, _)| k == key) {
                    return Some((vec![format!("  {key}: {val}")], 2));
                }
            }
            return None;
        }
        if key == "default" {
            return Some((vec![format!("  default: {value}")], 2));
        }
        return None;
    }
    let body = section.lines[1..].to_vec();
    let (child_indent, _) = detect_child_indent(&body)?;
    let entries = child_entries(&body, child_indent).ok()?;
    let entry = entries.into_iter().find(|e| e.key == key)?;
    Some((body[entry.start..entry.end].to_vec(), child_indent))
}

/// 把原配置中的条目行按其原始子项缩进宽度，改排到当前 model 块的子项缩进下。
fn reindent_lines(lines: Vec<String>, from_indent: usize, to_indent: &str) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| {
            if line.trim().is_empty() {
                line
            } else {
                let n = indent_of(&line);
                let rest = if n >= from_indent {
                    &line[from_indent..]
                } else {
                    line.trim_start()
                };
                format!("{to_indent}{rest}")
            }
        })
        .collect()
}

fn restore_model_entries(
    section: &mut Section,
    provider_replacement: Option<(Vec<String>, usize)>,
    default_replacement: Option<(Vec<String>, usize)>,
) -> Result<(), String> {
    if section.lines.is_empty() {
        return Ok(());
    }
    let (_, value, comment) = header_parts(section)?;
    if !value_is_null_or_empty(&value) {
        // 内联 flow mapping：展开为块式子项后再替换/移除，避免把块式子项直接追加在
        // `model: {...}` 后面生成非法 YAML。
        let Some(inner) = inline_flow_mapping(&value) else {
            return Err("ERR_HERMES_YAML_UNSAFE".into());
        };
        let pairs = parse_flow_mapping_pairs(inner)?;
        let mut body: Vec<String> = Vec::new();
        let mut seen_provider = false;
        let mut seen_default = false;
        for (raw_key, raw_value) in pairs {
            let key = parse_yaml_scalar(&raw_key);
            match key.as_str() {
                "provider" => {
                    if seen_provider {
                        continue;
                    }
                    seen_provider = true;
                    if let Some((lines, from_indent)) = &provider_replacement {
                        body.extend(reindent_lines(lines.clone(), *from_indent, "  "));
                    }
                }
                "default" => {
                    if seen_default {
                        continue;
                    }
                    seen_default = true;
                    if let Some((lines, from_indent)) = &default_replacement {
                        body.extend(reindent_lines(lines.clone(), *from_indent, "  "));
                    }
                }
                _ => {
                    let key = raw_key.trim();
                    let value = raw_value.trim();
                    if value.is_empty() {
                        body.push(format!("  {key}:"));
                    } else {
                        body.push(format!("  {key}: {value}"));
                    }
                }
            }
        }
        if let Some((lines, from_indent)) = provider_replacement.as_ref().filter(|_| !seen_provider)
        {
            body.extend(reindent_lines(lines.clone(), *from_indent, "  "));
        }
        if let Some((lines, from_indent)) = default_replacement.as_ref().filter(|_| !seen_default) {
            body.extend(reindent_lines(lines.clone(), *from_indent, "  "));
        }
        if body.is_empty() {
            section.lines.clear();
        } else {
            let mut lines = vec![format_header("model", comment.as_deref())];
            lines.extend(body);
            section.lines = lines;
        }
        return Ok(());
    }

    let mut body = section.lines[1..].to_vec();
    let Some((child_indent, child_indent_str)) = detect_child_indent(&body) else {
        // 空块 / 仅注释块：没有既有子项缩进，替换条目统一按两空格缩进追加。
        let mut added = false;
        if let Some((lines, from_indent)) = &provider_replacement {
            body.extend(reindent_lines(lines.clone(), *from_indent, "  "));
            added = true;
        }
        if let Some((lines, from_indent)) = &default_replacement {
            body.extend(reindent_lines(lines.clone(), *from_indent, "  "));
            added = true;
        }
        if added {
            let mut lines = vec![section.lines[0].clone()];
            lines.extend(body);
            section.lines = lines;
        }
        return Ok(());
    };
    for (key, replacement) in [
        ("provider", provider_replacement),
        ("default", default_replacement),
    ] {
        let entries = child_entries(&body, child_indent)?;
        let mut matched: Vec<&ChildEntry> = entries.iter().filter(|e| e.key == key).collect();
        matched.sort_by_key(|e| e.start);
        if let Some(first) = matched.first() {
            let start = first.start;
            let end = first.end;
            for extra in matched.iter().skip(1).rev() {
                body.drain(extra.start..extra.end);
            }
            match &replacement {
                Some((lines, from_indent)) => {
                    let lines = reindent_lines(lines.clone(), *from_indent, &child_indent_str);
                    body.splice(start..end, lines);
                }
                None => {
                    body.drain(start..end);
                }
            }
        } else if let Some((lines, from_indent)) = &replacement {
            let lines = reindent_lines(lines.clone(), *from_indent, &child_indent_str);
            insert_at_end_before_trailing_blanks(&mut body, lines);
        }
    }
    let remaining_entries = child_entries(&body, child_indent)?;
    if remaining_entries.is_empty() && body.iter().all(|line| is_blank_or_comment(line)) {
        // 模型块已空：去掉空头，只保留注释/空行。
        section.lines = body;
    } else {
        let mut lines = vec![section.lines[0].clone()];
        lines.extend(body);
        section.lines = lines;
    }
    Ok(())
}

fn restore_model_block(raw_current: &str, original: Option<&str>) -> Result<String, String> {
    let current_selection = read_model_selection(raw_current);
    let Some(current_provider) = current_selection.provider.as_deref() else {
        return Ok(raw_current.to_string());
    };
    if !provider_points_to_qwitch(current_provider) {
        // 用户已经切到其它 provider：保持当前 model 块不动。
        return Ok(raw_current.to_string());
    }

    let mut doc = LineDoc::parse(raw_current);
    let mut sections = parse_sections(std::mem::take(&mut doc.lines));
    let Some(idx) = sections
        .iter()
        .position(|s| s.key.as_deref() == Some("model"))
    else {
        doc.lines = render_sections(sections);
        return Ok(doc.render());
    };

    let provider_replacement = original.and_then(|o| extract_model_entry(o, "provider"));
    let default_replacement = original.and_then(|o| extract_model_entry(o, "default"));

    restore_model_entries(
        &mut sections[idx],
        provider_replacement,
        default_replacement,
    )?;

    doc.lines = render_sections(sections);
    Ok(doc.render())
}

/// 外科式移除 Qwitch：只删 `providers.qwitch`，并在当前 `model.provider` 仍指向 Qwitch 时
/// 从 `original` 还原 `model.provider` / `model.default`；若用户已切走则保留当前 model 块。
pub(crate) fn strip_qwitch_and_restore_model(
    raw_current: &str,
    original: Option<&str>,
) -> Result<String, String> {
    let without_provider = remove_qwitch_provider(raw_current)?;
    restore_model_block(&without_provider, original)
}

/// 移除后是否只剩可安全删除的空壳（空行/文档标记/空映射）。
pub(crate) fn is_empty_shell(raw: &str) -> bool {
    raw.lines().all(|line| {
        let t = line.trim();
        t.is_empty() || t == "---" || t == "..." || t == "{}"
    })
}

/// 配置是否在顶层声明了任意给定键（用于识别 managed 配置是否接管了路由）。
pub(crate) fn has_top_level_keys(raw: &str, keys: &[&str]) -> bool {
    let doc = LineDoc::parse(raw);
    let sections = parse_sections(doc.lines);
    sections.iter().any(|section| {
        section
            .key
            .as_deref()
            .is_some_and(|key| keys.contains(&key))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exposed(models: &[(&str, Option<u64>)]) -> Vec<AgentExposedModel> {
        models
            .iter()
            .map(|(id, ctx)| AgentExposedModel {
                key: format!("pool/{id}"),
                model_id: (*id).to_string(),
                wire_model_id: (*id).to_string(),
                pool_id: "pool".into(),
                pool_name: "Pool".into(),
                display_name: (*id).to_string(),
                is_claude_disguised: false,
                account_count: 1,
                healthy_account_count: 1,
                tier_summary: "T1".into(),
                is_default: id == &models[0].0,
                collision: false,
                context_window: *ctx,
                max_output_tokens: Some(64000),
                supports_reasoning: true,
            })
            .collect()
    }

    #[test]
    fn encodes_slash_in_model_keys_so_hermes_keeps_subscription_prefix() {
        let models = exposed(&[
            ("workbuddy/deepseek-v4.1-flash", Some(1000000)),
            ("trae_cn/deepseek-v4.1-flash-1214@max", Some(1000000)),
            ("workbuddy_ai/deepseek-v4.1-flash", None),
            ("pool-1/prefix/bare", None),
            ("pool/a::b", None),
            ("already::encoded", None),
            ("bare-model", None),
        ]);
        let out = write_hermes_config(
            "",
            &models,
            "http://127.0.0.1:8187/v1",
            "tok",
            Some("workbuddy/deepseek-v4.1-flash"),
        )
        .expect("write");
        assert!(out.contains("\"workbuddy::deepseek-v4.1-flash\":"));
        assert!(out.contains("\"trae_cn::deepseek-v4.1-flash-1214@max\":"));
        assert!(out.contains("\"workbuddy_ai::deepseek-v4.1-flash\": {}"));
        assert!(out.contains("\"pool-1::prefix::bare\": {}"));
        // 含 `::` 的 ID 无法无歧义还原，保持原样
        assert!(out.contains("\"pool/a::b\": {}"));
        assert!(out.contains("\"already::encoded\": {}"));
        assert!(out.contains("\"bare-model\": {}"));
        assert!(out.contains("default: \"workbuddy::deepseek-v4.1-flash\""));
        assert!(!out.contains("\"workbuddy/deepseek-v4.1-flash\":"));
        assert!(!out.contains("default: \"workbuddy/deepseek-v4.1-flash\""));
    }

    #[test]
    fn writes_canonical_block_into_empty_file() {
        let models = exposed(&[
            ("workbuddy/deepseek-v4-pro", Some(200000)),
            ("workbuddy/kimi-k3", None),
        ]);
        let out = write_hermes_config(
            "",
            &models,
            "http://127.0.0.1:8187/v1",
            "qwitch-bind-hermes-dev",
            Some("workbuddy/deepseek-v4-pro"),
        )
        .expect("write");
        assert!(out.contains("providers:\n  qwitch:\n    name: Qwitch\n"));
        assert!(out.contains("base_url: \"http://127.0.0.1:8187/v1\""));
        assert!(out.contains("api_key: \"qwitch-bind-hermes-dev\""));
        assert!(out.contains("api_mode: chat_completions"));
        assert!(out.contains("discover_models: false"));
        assert!(
            out.contains("      \"workbuddy::deepseek-v4-pro\":\n        context_length: 200000")
        );
        assert!(out.contains("      \"workbuddy::kimi-k3\": {}"));
        assert!(!out.contains("reasoning_efforts"));
        assert!(
            out.contains("model:\n  provider: qwitch\n  default: \"workbuddy::deepseek-v4-pro\"")
        );
    }

    #[test]
    fn preserves_other_keys_comments_and_is_idempotent() {
        let raw = "# top comment\n_config_version: 59\n\nagent:\n  reasoning_effort: high\n\nproviders:\n  other:\n    name: Other\n    base_url: https://example.com\n  # sibling comment\n  qwitch:\n    name: old\n    base_url: \"http://127.0.0.1:1/v1\"\n  after:\n    name: After\n\nmodel:\n  base_url: https://example.com/v1\n  provider: nous\n  default: old\n# trailing\n";
        let models = exposed(&[("workbuddy/m1", None)]);
        let first = write_hermes_config(
            raw,
            &models,
            "http://127.0.0.1:8187/v1",
            "tok",
            Some("workbuddy/m1"),
        )
        .expect("write");
        assert!(first.contains("_config_version: 59"));
        assert!(first.contains("agent:\n  reasoning_effort: high"));
        assert!(first.contains("  other:\n    name: Other\n    base_url: https://example.com"));
        assert!(first.contains("  # sibling comment\n  qwitch:"));
        assert!(first.contains("  after:\n    name: After"));
        assert!(first.contains("  base_url: https://example.com/v1"));
        assert!(first.contains("  provider: qwitch"));
        assert!(first.contains("  default: \"workbuddy::m1\""));
        assert!(first.contains("# trailing"));
        // self-save format preserving everything skipped by Hermes
        assert!(first.contains("  # sibling comment"));
        let second = write_hermes_config(
            &first,
            &models,
            "http://127.0.0.1:8187/v1",
            "tok",
            Some("workbuddy/m1"),
        )
        .expect("rewrite");
        assert_eq!(first, second);
    }

    #[test]
    fn handles_missing_providers_null_and_empty_flow() {
        let models = exposed(&[("workbuddy/m1", None)]);
        for raw in [
            "",
            "model:\n  provider: nous\n",
            "providers:\n",
            "providers: null\n",
            "providers: {}\n",
            "providers: {} # keep\n",
        ] {
            let out = write_hermes_config(raw, &models, "http://127.0.0.1:9/v1", "tok", None)
                .expect("write");
            let rb = read_qwitch_provider(&out).expect("provider readable");
            assert_eq!(rb.base_url.as_deref(), Some("http://127.0.0.1:9/v1"));
            assert_eq!(rb.api_key.as_deref(), Some("tok"));
            assert_eq!(rb.api_mode.as_deref(), Some("chat_completions"));
        }
    }

    #[test]
    fn normalizes_dict_model_default_and_inline_model() {
        let models = exposed(&[("workbuddy/m1", None)]);
        let dict_default = "model:\n  provider: custom:nous\n  default:\n    model: old\n    provider: nous\n  other: keep\n";
        let out = write_hermes_config(
            dict_default,
            &models,
            "http://127.0.0.1:9/v1",
            "tok",
            Some("workbuddy/m1"),
        )
        .expect("write");
        assert!(out.contains("  provider: qwitch"));
        assert!(out.contains("  default: \"workbuddy::m1\""));
        assert!(out.contains("  other: keep"));
        assert!(!out.contains("old"));

        let inline = "model: {provider: nous, default: \"old\", other: keep}\n";
        let out = write_hermes_config(
            inline,
            &models,
            "http://127.0.0.1:9/v1",
            "tok",
            Some("workbuddy/m1"),
        )
        .expect("write");
        assert!(out.contains("model:"));
        assert!(out.contains("  provider: qwitch"));
        assert!(out.contains("  default: \"workbuddy::m1\""));
        assert!(out.contains("  other: keep"));
    }

    #[test]
    fn preserves_crlf_line_endings() {
        let raw = "# c\r\nproviders:\r\n  other:\r\n    name: X\r\n";
        let models = exposed(&[("m", None)]);
        let out =
            write_hermes_config(raw, &models, "http://127.0.0.1:9/v1", "tok", None).expect("write");
        assert!(out.contains("\r\n"));
        assert!(!out.replace("\r\n", "").contains('\n'));
    }

    #[test]
    fn quotes_special_model_keys_and_removes_only_qwitch() {
        let models = exposed(&[("中文 pool/\"a\"\\b", Some(123))]);
        let out =
            write_hermes_config("", &models, "http://127.0.0.1:9/v1", "tok", None).expect("write");
        assert!(out.contains("\"中文 pool::\\\"a\\\"\\\\b\":"));
        assert!(out.contains("context_length: 123"));
        let removed = remove_qwitch_provider(&out).expect("remove");
        assert!(!removed.contains("qwitch"));
        assert!(!is_empty_shell("# keep me\n"));
    }

    #[test]
    fn refuses_anchors_aliases_and_non_mapping_providers() {
        let models = exposed(&[("m", None)]);
        for raw in [
            "providers:\n  other: &anchor\n    name: X\n",
            "providers:\n  other: *anchor\n",
            "providers:\n  - name: list\n",
            "providers: [a, b]\n",
            "providers: {other: {name: X}}\n",
        ] {
            let err = write_hermes_config(raw, &models, "http://127.0.0.1:9/v1", "tok", None)
                .expect_err("must refuse");
            assert_eq!(err, "ERR_HERMES_YAML_UNSAFE", "{err}");
        }
    }

    #[test]
    fn removal_preserves_sibling_comments_other_providers_and_other_keys() {
        let raw = "providers:\n  other:\n    name: Other\n  # qwitch block comment\n  qwitch:\n    name: Qwitch\n    base_url: \"http://127.0.0.1:9/v1\"\n  # belongs to next\n  after:\n    name: After\nmodel:\n  provider: qwitch\n  default: \"m\"\n  context_length: 100\n";
        let out = strip_qwitch_and_restore_model(raw, None).expect("remove");
        assert!(!out.contains("qwitch:"));
        assert!(!out.contains("provider: qwitch"));
        assert!(!out.contains("default:"));
        assert!(out.contains("  other:\n    name: Other"));
        assert!(out.contains("  # belongs to next\n  after:\n    name: After"));
        assert!(out.contains("  context_length: 100"));
    }

    #[test]
    fn restore_keeps_user_switched_model_block() {
        let raw = "providers:\n  qwitch:\n    name: Qwitch\n  other:\n    name: X\nmodel:\n  provider: nous\n  default: user-choice\n";
        let original = "model:\n  provider: nous\n  default: original\n";
        let out = strip_qwitch_and_restore_model(raw, Some(original)).expect("restore");
        assert!(out.contains("  provider: nous"));
        assert!(out.contains("  default: user-choice"));
        assert!(!out.contains("qwitch"));
    }

    #[test]
    fn restore_restores_original_provider_and_default_when_still_qwitch() {
        let raw = "providers:\n  qwitch:\n    name: Qwitch\n  other:\n    name: X\nmodel:\n  provider: qwitch\n  default: \"workbuddy/m1\"\n  context_length: 200000\n";
        let original = "model:\n  provider: custom:nous\n  default:\n    model: old-model\n    provider: nous\n  context_length: 1000\n";
        let out = strip_qwitch_and_restore_model(raw, Some(original)).expect("restore");
        assert!(out.contains("  provider: custom:nous"));
        assert!(out.contains("  default:\n    model: old-model\n    provider: nous"));
        assert!(out.contains("  context_length: 200000"));
        assert!(out.contains("  other:\n    name: X"));
    }

    #[test]
    fn read_helpers_handle_quoted_scalars_and_dict_default() {
        let raw = "model:\n  provider: \"custom:qwitch\"\n  default:\n    model: \"m1\"\n";
        let sel = read_model_selection(raw);
        assert_eq!(sel.provider.as_deref(), Some("custom:qwitch"));
        assert_eq!(sel.default.as_deref(), Some("m1"));
        assert!(provider_points_to_qwitch(sel.provider.as_deref().unwrap()));
        let raw =
            "providers:\n  qwitch:\n    base_url: 'http://127.0.0.1:9/v1'\n    api_key: \"tok\"\n";
        let rb = read_qwitch_provider(raw).unwrap();
        assert_eq!(rb.base_url.as_deref(), Some("http://127.0.0.1:9/v1"));
        assert_eq!(rb.api_key.as_deref(), Some("tok"));
    }

    #[test]
    fn empty_shell_detection() {
        assert!(is_empty_shell(""));
        assert!(is_empty_shell("\n\n---\n"));
        assert!(is_empty_shell("{}\n"));
        assert!(!is_empty_shell("# comment\n"));
    }

    #[test]
    fn restore_preserves_scalar_and_inline_flow_model_syntax() {
        let cur = "providers:\n  qwitch:\n    name: Qwitch\nmodel:\n  provider: qwitch\n  default: \"workbuddy/m1\"\n";

        let scalar_orig = "model: claude-3-5-sonnet\n";
        let out_scalar = strip_qwitch_and_restore_model(cur, Some(scalar_orig)).expect("scalar");
        assert!(out_scalar.contains("default: claude-3-5-sonnet"));
        assert!(!out_scalar.contains("provider: qwitch"));

        let flow_orig = "model: {provider: nous, default: \"old-model\"}\n";
        let out_flow = strip_qwitch_and_restore_model(cur, Some(flow_orig)).expect("flow");
        assert!(out_flow.contains("provider: nous"));
        assert!(out_flow.contains("default: \"old-model\""));
    }

    #[test]
    fn restore_handles_single_entry_block_without_panicking() {
        let cur = "providers:\n  qwitch:\n    name: Qwitch\nmodel:\n  provider: qwitch\n";

        let out = strip_qwitch_and_restore_model(cur, None).expect("remove single entry");
        assert!(!out.contains("qwitch"), "{out}");
        assert!(!out.contains("provider:"), "{out}");
        assert!(!out.contains("model:"), "{out}");

        // 原配置只有 default（无 provider）：第一项移除后不能把后续恢复越界 panic
        let out = strip_qwitch_and_restore_model(cur, Some("model: claude-3-5-sonnet\n"))
            .expect("restore default");
        assert!(
            out.contains("model:\n  default: claude-3-5-sonnet"),
            "{out}"
        );
        assert!(!out.contains("provider: qwitch"), "{out}");
    }

    #[test]
    fn restore_handles_comment_only_remaining_block() {
        let cur = "providers:\n  qwitch:\n    name: Qwitch\nmodel:\n  provider: qwitch\n  # keep\n";
        let out = strip_qwitch_and_restore_model(cur, None).expect("comment only");
        assert!(out.contains("# keep"), "{out}");
        assert!(!out.contains("provider: qwitch"), "{out}");

        let out = strip_qwitch_and_restore_model(cur, Some("model:\n  default: old\n"))
            .expect("restore into comment block");
        assert!(out.contains("model:"), "{out}");
        assert!(out.contains("# keep"), "{out}");
        assert!(out.contains("default: old"), "{out}");
        assert!(!out.contains("provider: qwitch"), "{out}");
    }

    #[test]
    fn restore_expands_inline_flow_model_mapping_into_block_entries() {
        let cur = "providers:\n  qwitch:\n    name: Qwitch\nmodel: {provider: qwitch, default: \"workbuddy/m1\", base_url: https://example.com/v1}\n";
        let orig = "model:\n  provider: nous\n  default: old\n";
        let out = strip_qwitch_and_restore_model(cur, Some(orig)).expect("flow current");
        assert!(out.contains("model:\n"), "{out}");
        assert!(out.contains("  provider: nous"), "{out}");
        assert!(out.contains("  default: old"), "{out}");
        assert!(out.contains("  base_url: https://example.com/v1"), "{out}");
        assert!(!out.contains("provider: qwitch"), "{out}");
        assert!(!out.contains("model: {"), "{out}");

        // flow 里只有 provider 且原配置为空：整块清理且不残留非法缩进
        let minimal = "providers:\n  qwitch:\n    name: Qwitch\nmodel: {provider: qwitch}\n";
        let out = strip_qwitch_and_restore_model(minimal, None).expect("minimal flow");
        assert!(!out.contains("qwitch"), "{out}");
        assert!(!out.contains("model:"), "{out}");
    }
}
