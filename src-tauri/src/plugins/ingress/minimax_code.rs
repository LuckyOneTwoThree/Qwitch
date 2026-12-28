use std::path::{Path, PathBuf};

use crate::adapter::write_private_file_atomic;
use crate::agent_wiring::agent_token_for_id;
use crate::domain::{
    compute_ingress_exposed_models, AccountPool, AgentBinding, AgentBindingOptions,
    AgentBindingStatus, AgentExposedModel, AgentId, WireProtocolKind,
};
use crate::storage::pools::StoredAgentBinding;
use crate::storage::QwitchDatabase;

use super::common::{
    cluster_exposed_models_by_vendor, effective_agent_limits, escape_yaml_double_quoted,
    has_cli_binary_on_path, has_port_ref,
};
use super::paths;
use super::IngressPlugin;

const AGENT_ID: &str = "minimax_code";
const MANAGED_START: &str = "  # qwitch:managed-start";
const MANAGED_END: &str = "  # qwitch:managed-end";

fn strip_yaml_comment(raw: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut prev_sig: Option<char> = None;
    let mut prev_was_space = true;
    let mut iter = raw.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if escaped {
            escaped = false;
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                if iter.peek().is_some_and(|(_, next)| *next == '\'') {
                    iter.next();
                } else {
                    in_single = false;
                }
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        let quote_start = matches!(ch, '"' | '\'')
            && (prev_sig.is_none()
                || prev_was_space
                || matches!(prev_sig, Some('{' | '[' | ',' | ':' | '-' | '?')));
        if quote_start {
            if ch == '"' {
                in_double = true;
            } else {
                in_single = true;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if ch == '#' && (prev_sig.is_none() || prev_was_space) {
            return &raw[..idx];
        }
        prev_sig = Some(ch);
        prev_was_space = ch.is_whitespace();
    }
    raw
}

fn find_top_level_colon(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut prev_sig: Option<char> = None;
    let mut prev_was_space = true;
    let mut iter = s.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if escaped {
            escaped = false;
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                if iter.peek().is_some_and(|(_, next)| *next == '\'') {
                    iter.next();
                } else {
                    in_single = false;
                }
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        let quote_start = matches!(ch, '"' | '\'')
            && (prev_sig.is_none()
                || prev_was_space
                || matches!(prev_sig, Some('{' | '[' | ',' | ':' | '-' | '?')));
        if quote_start {
            if ch == '"' {
                in_double = true;
            } else {
                in_single = true;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ':' if depth == 0 => return Some(idx),
            _ => {}
        }
        prev_sig = Some(ch);
        prev_was_space = ch.is_whitespace();
    }
    None
}

fn split_flow_mapping_entries(inner: &str) -> Result<Vec<String>, String> {
    let mut entries = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut prev_sig: Option<char> = None;
    let mut prev_was_space = true;
    let mut iter = inner.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if escaped {
            escaped = false;
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if in_single {
            if ch == '\'' {
                if iter.peek().is_some_and(|(_, next)| *next == '\'') {
                    iter.next();
                } else {
                    in_single = false;
                }
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        let quote_start = matches!(ch, '"' | '\'')
            && (prev_sig.is_none()
                || prev_was_space
                || matches!(prev_sig, Some('{' | '[' | ',' | ':' | '-' | '?')));
        if quote_start {
            if ch == '"' {
                in_double = true;
            } else {
                in_single = true;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        match ch {
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth < 0 {
                    return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|unbalanced flow mapping".into());
                }
            }
            ',' if depth == 0 => {
                let part = inner[start..idx].trim();
                if part.is_empty() {
                    return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|empty flow mapping entry".into());
                }
                entries.push(part.to_string());
                start = idx + 1;
            }
            _ => {}
        }
        prev_sig = Some(ch);
        prev_was_space = ch.is_whitespace();
    }
    if in_single || in_double || depth != 0 {
        return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|unbalanced flow mapping".into());
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        entries.push(tail.to_string());
    } else if entries.is_empty() && !inner.trim().is_empty() {
        return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|empty flow mapping entry".into());
    }
    for entry in &entries {
        let colon = find_top_level_colon(entry).ok_or_else(|| {
            "ERR_MINIMAX_CODE_YAML_UNSAFE|flow mapping entry is not key: value".to_string()
        })?;
        let key = entry[..colon].trim();
        if key.is_empty() || key.starts_with('?') {
            return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|flow mapping entry has invalid key".into());
        }
    }
    Ok(entries)
}

fn scan_yaml_line_flow(
    line: &str,
    stack: &mut Vec<char>,
    in_single: &mut bool,
    in_double: &mut bool,
    escaped: &mut bool,
) -> Result<(), String> {
    let mut prev_sig: Option<char> = None;
    let mut prev_was_space = true;
    let mut iter = line.chars().peekable();
    while let Some(ch) = iter.next() {
        if *escaped {
            *escaped = false;
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if *in_double {
            if ch == '\\' {
                *escaped = true;
            } else if ch == '"' {
                *in_double = false;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if *in_single {
            if ch == '\'' {
                if iter.peek() == Some(&'\'') {
                    iter.next();
                } else {
                    *in_single = false;
                }
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        let quote_start = matches!(ch, '"' | '\'')
            && (prev_sig.is_none()
                || prev_was_space
                || matches!(prev_sig, Some('{' | '[' | ',' | ':' | '-' | '?')));
        if quote_start {
            if ch == '"' {
                *in_double = true;
            } else {
                *in_single = true;
            }
            prev_sig = Some(ch);
            prev_was_space = false;
            continue;
        }
        if ch == '#' && (prev_sig.is_none() || prev_was_space) {
            break;
        }
        match ch {
            '{' => stack.push('}'),
            '[' => stack.push(']'),
            '}' | ']' => match stack.pop() {
                Some(expected) if expected == ch => {}
                _ => {
                    return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|unbalanced flow collection".into());
                }
            },
            _ => {}
        }
        prev_sig = Some(ch);
        prev_was_space = ch.is_whitespace();
    }
    Ok(())
}

fn is_block_scalar_header(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return false;
    }
    let value = if let Some(rest) = trimmed.strip_prefix("- ") {
        rest.trim()
    } else if let Some(idx) = find_top_level_colon(trimmed) {
        trimmed[idx + 1..].trim()
    } else {
        trimmed
    };
    let value = strip_yaml_comment(value).trim();
    let mut chars = value.chars();
    match chars.next() {
        Some('|') | Some('>') => chars.all(|c| matches!(c, '+' | '-' | '1'..='9')),
        _ => false,
    }
}

fn validate_yaml_flow_structure(content: &str) -> Result<(), String> {
    let mut stack: Vec<char> = Vec::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut block_scalar_parent_indent: Option<usize> = None;
    for line in content.lines() {
        let indent = line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        if let Some(parent) = block_scalar_parent_indent {
            if line.trim().is_empty() || indent > parent {
                continue;
            }
            block_scalar_parent_indent = None;
        }
        if stack.is_empty() && !in_single && !in_double && is_block_scalar_header(line) {
            block_scalar_parent_indent = Some(indent);
            continue;
        }
        scan_yaml_line_flow(
            line,
            &mut stack,
            &mut in_single,
            &mut in_double,
            &mut escaped,
        )?;
        if stack.is_empty() {
            in_single = false;
            in_double = false;
            escaped = false;
        }
    }
    if !stack.is_empty() || in_single || in_double {
        return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|unclosed flow collection or quote".into());
    }
    Ok(())
}

fn validate_custom_provider_section(content: &str) -> Result<(), String> {
    let lines: Vec<&str> = content.lines().collect();
    let mut headers = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("custom_provider:") {
            headers.push(idx);
        }
    }
    if headers.len() != 1 {
        return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|custom_provider must appear exactly once".into());
    }
    let idx = headers[0];
    if lines[idx].trim() != "custom_provider:" {
        return Err("ERR_MINIMAX_CODE_YAML_UNSAFE|custom_provider must be a block mapping".into());
    }
    for line in &lines[idx + 1..] {
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if find_top_level_colon(trimmed).is_none() {
            return Err(
                "ERR_MINIMAX_CODE_YAML_UNSAFE|stray top-level line inside custom_provider".into(),
            );
        }
        break;
    }
    for line in &lines[idx + 1..] {
        let indented = line.starts_with(' ') || line.starts_with('\t');
        let trimmed = line.trim();
        if !indented {
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            break;
        }
        let mut stack = Vec::new();
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        scan_yaml_line_flow(
            line,
            &mut stack,
            &mut in_single,
            &mut in_double,
            &mut escaped,
        )?;
        if !stack.is_empty() || in_single || in_double {
            return Err(
                "ERR_MINIMAX_CODE_YAML_UNSAFE|multi-line flow mapping inside custom_provider"
                    .into(),
            );
        }
    }
    Ok(())
}

pub struct MiniMaxCodePlugin;

impl MiniMaxCodePlugin {
    fn resolve_config_path(base_dir_override: Option<&Path>) -> (PathBuf, bool) {
        let (dir, config_path) = paths::MINIMAX_CODE.resolve_primary(base_dir_override);
        let installed = paths::dir_installed(base_dir_override, &dir)
            || has_cli_binary_on_path("mcode")
            || Path::new("/Applications/MiniMax Code.app").exists();
        (config_path, installed)
    }

    fn exposed_models(
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
    ) -> Vec<AgentExposedModel> {
        // 模型选择器只按列表顺序展示，按厂商聚簇让同厂商模型相邻。
        cluster_exposed_models_by_vendor(&compute_ingress_exposed_models(
            None,
            mounted_pool_ids,
            default_model_key,
            all_pools,
            chrono::Utc::now().timestamp_millis(),
        ))
    }

    fn default_wire_model(exposed: &[AgentExposedModel]) -> Option<String> {
        exposed
            .iter()
            .find(|m| m.is_default)
            .or_else(|| exposed.first())
            .map(|m| m.wire_model_id.clone())
    }

    fn build_qwitch_block(exposed: &[AgentExposedModel], base_url: &str, token: &str) -> String {
        let mut lines = vec![
            MANAGED_START.to_string(),
            "  qwitch:".to_string(),
            "    name: \"Qwitch Multi-Pool Gateway\"".to_string(),
            "    kind: custom".to_string(),
            "    enabled: true".to_string(),
            "    api: openai-completions".to_string(),
            "    options:".to_string(),
            format!("      baseURL: \"{}\"", escape_yaml_double_quoted(base_url)),
            format!("      apiKey: \"{}\"", escape_yaml_double_quoted(token)),
            "    models:".to_string(),
        ];

        if exposed.is_empty() {
            lines.push("      \"qwitch/default\":".to_string());
            lines.push("        name: \"Qwitch Default\"".to_string());
            lines.push("        enabled: true".to_string());
            lines.push("        limit:".to_string());
            lines.push("          context: 200000".to_string());
            lines.push("          output: 64000".to_string());
        } else {
            for m in exposed {
                let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                lines.push(format!(
                    "      \"{}\":",
                    escape_yaml_double_quoted(&m.wire_model_id)
                ));
                lines.push(format!(
                    "        name: \"{}\"",
                    escape_yaml_double_quoted(&m.display_name)
                ));
                lines.push("        enabled: true".to_string());
                lines.push("        limit:".to_string());
                lines.push(format!("          context: {ctx}"));
                lines.push(format!("          output: {out}"));
            }
        }
        lines.push(MANAGED_END.to_string());
        lines.join("\n")
    }

    fn strip_managed_qwitch_block(raw: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut in_managed = false;
        let mut in_custom_provider = false;
        let mut in_legacy_qwitch = false;

        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed == MANAGED_START.trim() {
                in_managed = true;
                continue;
            }
            if in_managed {
                if trimmed == MANAGED_END.trim() {
                    in_managed = false;
                }
                continue;
            }

            if !line.starts_with(' ')
                && !line.starts_with('\t')
                && !trimmed.is_empty()
                && !trimmed.starts_with('#')
            {
                in_custom_provider =
                    trimmed == "custom_provider:" || trimmed.starts_with("custom_provider:");
                in_legacy_qwitch = false;
            }

            if in_custom_provider {
                if line.starts_with("  qwitch:") {
                    in_legacy_qwitch = true;
                    continue;
                }
                if in_legacy_qwitch {
                    let is_child_or_blank = trimmed.is_empty() || line.starts_with("    ");
                    if is_child_or_blank {
                        continue;
                    }
                    in_legacy_qwitch = false;
                }
            }

            out.push(line.to_string());
        }
        out
    }

    pub(crate) fn patch_minimax_config_yaml(
        raw: &str,
        exposed: &[AgentExposedModel],
        base_url: &str,
        token: &str,
        default_model: Option<&str>,
    ) -> Result<String, String> {
        let mut lines = Self::strip_managed_qwitch_block(raw);
        let qwitch_block = Self::build_qwitch_block(exposed, base_url, token);

        // 先处理已有顶层 custom_provider：空值直接替换；单行内联 flow mapping
        // （`custom_provider: {other: ...}`）按顶层逗号安全展开为块映射后再合并，
        // 避免追加第二个同名键。多行 flow mapping、锚点/别名等无法安全合并的形态
        // 必须拒绝写入，不能丢弃用户原有配置。
        if let Some(idx) = lines.iter().position(|l| {
            if l.starts_with(' ') || l.starts_with('\t') {
                return false;
            }
            l.trim().starts_with("custom_provider:")
        }) {
            let line = lines[idx].clone();
            let rest =
                strip_yaml_comment(line.trim().strip_prefix("custom_provider:").unwrap_or(""))
                    .trim();
            let block_lines: Vec<String> = qwitch_block.lines().map(str::to_string).collect();
            if rest.is_empty() || rest == "{}" || rest == "null" || rest == "~" {
                lines[idx] = "custom_provider:".to_string();
                let insert_at = idx + 1;
                lines.splice(insert_at..insert_at, block_lines);
            } else if rest.starts_with('{') {
                if !rest.ends_with('}') {
                    return Err(
                        "ERR_MINIMAX_CODE_YAML_UNSAFE|multi-line or malformed custom_provider flow mapping"
                            .into(),
                    );
                }
                let inner = &rest[1..rest.len() - 1];
                let entries = split_flow_mapping_entries(inner)?;
                let mut replacement = vec!["custom_provider:".to_string()];
                replacement.extend(entries.into_iter().map(|entry| format!("  {entry}")));
                replacement.extend(block_lines);
                lines.splice(idx..=idx, replacement);
            } else {
                return Err(
                    "ERR_MINIMAX_CODE_YAML_UNSAFE|custom_provider uses an unsupported YAML form (anchor, alias, tag, or scalar)"
                        .into(),
                );
            }
        } else {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("custom_provider:".to_string());
            lines.extend(qwitch_block.lines().map(str::to_string));
        }

        if let Some(dm) = default_model.filter(|m| !m.trim().is_empty()) {
            let new_dm = format!("defaultModel: \"qwitch/{}\"", escape_yaml_double_quoted(dm));
            if let Some(dm_idx) = lines.iter().position(|l| {
                !l.starts_with(' ')
                    && !l.starts_with('\t')
                    && l.trim_start().starts_with("defaultModel:")
            }) {
                lines[dm_idx] = new_dm;
            } else {
                lines.push(new_dm);
            }
        }

        let mut out = lines.join("\n");
        if !out.ends_with('\n') {
            out.push('\n');
        }
        Ok(out)
    }

    pub(crate) fn strip_qwitch_from_minimax_yaml(raw: &str) -> String {
        let mut lines = Self::strip_managed_qwitch_block(raw);

        // Remove empty `custom_provider:` header if no other custom providers remain.
        if let Some(idx) = lines.iter().position(|l| {
            !l.starts_with(' ') && !l.starts_with('\t') && l.trim() == "custom_provider:"
        }) {
            let has_children = lines[idx + 1..]
                .iter()
                .take_while(|l| l.trim().is_empty() || l.starts_with(' ') || l.starts_with('\t'))
                .any(|l| !l.trim().is_empty() && !l.trim().starts_with('#'));
            if !has_children {
                lines.remove(idx);
            }
        }

        // Remove dangling `defaultModel: qwitch/...` so MiniMax Code doesn't break.
        lines.retain(|l| {
            let t = l.trim_start();
            !(!l.starts_with(' ')
                && !l.starts_with('\t')
                && t.starts_with("defaultModel:")
                && t.contains("qwitch/"))
        });

        let mut out = lines.join("\n");
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out
    }

    fn verify_written_file(
        path: &Path,
        expected_port: u16,
        expected_token: &str,
    ) -> Result<(), String> {
        let content = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        if !content.contains("custom_provider:")
            || !content.contains("qwitch:")
            || !content.contains("api: openai-completions")
            || !has_port_ref(&content, expected_port)
            || !content.contains(expected_token)
        {
            return Err("ERR_MINIMAX_CODE_SELFCHECK_FAILED".into());
        }
        if validate_yaml_flow_structure(&content).is_err()
            || validate_custom_provider_section(&content).is_err()
        {
            return Err("ERR_MINIMAX_CODE_SELFCHECK_FAILED".into());
        }
        Ok(())
    }

    fn check_drift(mounted_pool_ids: &[String], config_path: &Path, port: u16) -> Option<String> {
        if mounted_pool_ids.is_empty() {
            return None;
        }
        let Ok(content) = std::fs::read_to_string(config_path) else {
            return Some("ERR_MINIMAX_CODE_CONFIG_DRIFT".into());
        };
        let expected_token = agent_token_for_id(AGENT_ID);
        if !content.contains("custom_provider:")
            || !content.contains("qwitch:")
            || !has_port_ref(&content, port)
            || !content.contains(&expected_token)
        {
            return Some("ERR_MINIMAX_CODE_CONFIG_DRIFT".into());
        }
        None
    }

    fn existing_options(db: &QwitchDatabase) -> AgentBindingOptions {
        db.get_stored_agent_bindings()
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .find(|b| b.agent_id.as_str() == AGENT_ID)
                    .map(|b| b.options)
            })
            .unwrap_or_default()
    }

    fn build_binding_dto(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        base_dir_override: Option<&Path>,
        running_snapshot: Option<&str>,
    ) -> AgentBinding {
        let (config_path, installed) = Self::resolve_config_path(base_dir_override);
        let (before_snippet, after_snippet) = self.build_snippets(
            &stored.mounted_pool_ids,
            stored.default_model_key.as_deref(),
            all_pools,
            host,
            port,
            &stored.options,
            false,
        );
        let plan_empty = !stored.mounted_pool_ids.is_empty()
            && stored
                .mounted_pool_ids
                .iter()
                .any(|pid| all_pools.iter().any(|p| p.id == *pid))
            && crate::domain::compute_ingress_exposed_models(
                Some(&stored.agent_id),
                &stored.mounted_pool_ids,
                stored.default_model_key.as_deref(),
                all_pools,
                chrono::Utc::now().timestamp_millis(),
            )
            .is_empty();
        let (status, drift_reason) = if stored.mounted_pool_ids.is_empty() {
            (AgentBindingStatus::Unbound, None)
        } else if plan_empty {
            (AgentBindingStatus::PausedEmptyPlan, None)
        } else {
            let drift = Self::check_drift(&stored.mounted_pool_ids, &config_path, port);
            if drift.is_some() {
                (AgentBindingStatus::Drifted, drift)
            } else {
                (stored.status, None)
            }
        };
        let owned_snapshot = if running_snapshot.is_none() {
            crate::agent_wiring::take_process_snapshot()
        } else {
            None
        };
        let eff_snapshot = running_snapshot.or(owned_snapshot.as_deref());
        let running = eff_snapshot.is_some_and(|s| self.is_running_in_snapshot(s));
        AgentBinding {
            agent_id: stored.agent_id.clone(),
            name: self.display_name().into(),
            subtitle: self.subtitle().into(),
            protocol: self.protocol(),
            config_path: config_path.to_string_lossy().into_owned(),
            installed,
            running,
            version: "YAML".into(),
            status,
            mounted_pool_ids: stored.mounted_pool_ids.clone(),
            default_model_key: stored.default_model_key.clone(),
            drift_reason,
            proxy_warning: None,
            restart_hint: (status == AgentBindingStatus::NeedsRestart)
                .then(|| "ERR_MINIMAX_CODE_RESTART_REQUIRED".into()),
            last_hit_at: stored.last_hit_at.clone(),
            options: stored.options.clone(),
            gateway_token: Some(agent_token_for_id(AGENT_ID)),
            requires_restart_on_gateway_change: false,
            before_snippet,
            after_snippet,
        }
    }
}

impl IngressPlugin for MiniMaxCodePlugin {
    fn id(&self) -> &str {
        AGENT_ID
    }

    fn display_name(&self) -> &str {
        "MiniMax Code"
    }

    fn subtitle(&self) -> &str {
        "MiniMax Code / mcode CLI · ~/.minimax/config.yaml custom_provider"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::OpenaiChat
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions::default()
    }

    fn build_snippets(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _options: &AgentBindingOptions,
        _is_drifted: bool,
    ) -> (String, String) {
        let base_url = format!("http://{host}:{port}/v1");
        let token = agent_token_for_id(AGENT_ID);
        let exposed = Self::exposed_models(mounted_pool_ids, default_model_key, all_pools);
        let default_model = Self::default_wire_model(&exposed);
        let before = include_str!("snippets/minimax_before.txt").to_string();
        let after = Self::patch_minimax_config_yaml(
            "",
            &exposed,
            &base_url,
            &token,
            default_model.as_deref(),
        )
        .unwrap_or_default();
        (before, after)
    }

    fn is_running_in_snapshot(&self, snapshot: &str) -> bool {
        !self.pids_in_snapshot(snapshot).is_empty()
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        let mut pids = Vec::new();
        #[cfg(target_os = "macos")]
        {
            for line in snapshot.lines() {
                let trimmed = line.trim_start();
                let lower = trimmed.to_ascii_lowercase();
                if lower.contains("/applications/minimax code.app/") {
                    if let Some(pid_token) = trimmed.split_whitespace().next() {
                        if let Ok(pid) = pid_token.parse::<u32>() {
                            pids.push(pid);
                        }
                    }
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            for line in snapshot.lines() {
                let trimmed = line.trim();
                if !trimmed.starts_with('"') {
                    continue;
                }
                let mut cols = trimmed.split(',');
                let img = cols.next().map(|c| c.trim_matches('"')).unwrap_or("");
                if img.eq_ignore_ascii_case("MiniMax Code.exe") {
                    if let Some(pid_col) = cols.next() {
                        if let Ok(pid) = pid_col.trim_matches('"').trim().parse::<u32>() {
                            pids.push(pid);
                        }
                    }
                }
            }
        }
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    fn binding_dto(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> AgentBinding {
        self.build_binding_dto(stored, all_pools, host, port, base_dir_override, None)
    }

    fn binding_dto_with_snapshot(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
        running_snapshot: Option<&str>,
    ) -> AgentBinding {
        self.build_binding_dto(
            stored,
            all_pools,
            host,
            port,
            base_dir_override,
            running_snapshot,
        )
    }

    fn apply_wiring(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        options: &AgentBindingOptions,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        let (config_path, _) = Self::resolve_config_path(base_dir_override);
        let existed = config_path.exists();
        let original = if existed {
            Some(std::fs::read(&config_path).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let raw_before = original
            .as_deref()
            .map(|b| String::from_utf8(b.to_vec()))
            .transpose()
            .map_err(|_| "ERR_MINIMAX_CODE_NON_UTF8".to_string())?
            .unwrap_or_default();

        let base_url = format!("http://{host}:{port}/v1");
        let token = agent_token_for_id(AGENT_ID);
        let exposed = Self::exposed_models(mounted_pool_ids, default_model_key, all_pools);
        let default_model = Self::default_wire_model(&exposed);
        let patched = Self::patch_minimax_config_yaml(
            &raw_before,
            &exposed,
            &base_url,
            &token,
            default_model.as_deref(),
        )?;

        let had_existing_stash = db
            .get_agent_stashes(master_key, AGENT_ID)
            .map(|list| !list.is_empty())
            .unwrap_or(false);
        db.save_agent_stash(
            master_key,
            AGENT_ID,
            &config_path.to_string_lossy(),
            existed,
            original.as_deref(),
        )
        .map_err(|e| e.to_string())?;

        crate::plugins::ingress::common::verify_no_symlink_components(
            base_dir_override,
            &config_path,
        )?;
        write_private_file_atomic(&config_path, patched.as_bytes()).map_err(|e| e.to_string())?;

        if let Err(err) = Self::verify_written_file(&config_path, port, &token) {
            if let Some(orig) = original {
                let _ = write_private_file_atomic(&config_path, &orig);
            } else {
                let _ = std::fs::remove_file(&config_path);
            }
            if !had_existing_stash {
                let _ = db.delete_agent_stashes(AGENT_ID);
            }
            return Err(err);
        }

        let snapshot = crate::agent_wiring::take_process_snapshot();
        let mut stored_options = options.clone();
        let status = match snapshot.as_deref() {
            Some(s) => {
                let running_pids = self.pids_in_snapshot(s);
                if running_pids.is_empty() {
                    stored_options.pending_restart_pids = None;
                    AgentBindingStatus::Bound
                } else {
                    stored_options.pending_restart_pids = Some(running_pids);
                    AgentBindingStatus::NeedsRestart
                }
            }
            None => {
                stored_options.pending_restart_pids = None;
                AgentBindingStatus::NeedsRestart
            }
        };

        let stored = StoredAgentBinding {
            agent_id: AgentId::new(AGENT_ID)?,
            mounted_pool_ids: mounted_pool_ids.to_vec(),
            default_model_key: default_model_key.map(ToOwned::to_owned),
            options: stored_options,
            status,
            last_hit_at: None,
        };
        db.upsert_agent_binding(&stored)
            .map_err(|e| e.to_string())?;
        Ok(self.build_binding_dto(
            &stored,
            all_pools,
            host,
            port,
            base_dir_override,
            snapshot.as_deref(),
        ))
    }

    fn clear_wiring(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        mode: &str,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        if mode != "force" {
            return self.unbind_and_restore(
                db,
                master_key,
                all_pools,
                host,
                port,
                false,
                base_dir_override,
            );
        }

        let (config_path, _) = Self::resolve_config_path(base_dir_override);
        if let Ok(raw) = std::fs::read_to_string(&config_path) {
            if !raw.trim().is_empty() {
                let stripped = Self::strip_qwitch_from_minimax_yaml(&raw);
                write_private_file_atomic(&config_path, stripped.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }

        let _ = db.delete_agent_stashes(AGENT_ID);
        let mut options = Self::existing_options(db);
        options.pending_restart_pids = None;
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(AGENT_ID)?,
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options,
            status: AgentBindingStatus::Unbound,
            last_hit_at: None,
        };
        db.upsert_agent_binding(&stored)
            .map_err(|e| e.to_string())?;
        Ok(self.build_binding_dto(&stored, all_pools, host, port, base_dir_override, None))
    }

    fn unbind_and_restore(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        let stashes = db
            .get_agent_stashes(master_key, AGENT_ID)
            .map_err(|e| e.to_string())?;
        if stashes.is_empty() {
            let (config_path, _) = Self::resolve_config_path(base_dir_override);
            if let Ok(raw) = std::fs::read_to_string(&config_path) {
                if !raw.trim().is_empty() {
                    let stripped = Self::strip_qwitch_from_minimax_yaml(&raw);
                    write_private_file_atomic(&config_path, stripped.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
            }
        } else {
            for item in &stashes {
                let p = PathBuf::from(&item.file_path);
                crate::plugins::ingress::common::verify_no_symlink_components(
                    base_dir_override,
                    &p,
                )?;
                if item.original_existed {
                    if let Some(bytes) = &item.original_content {
                        write_private_file_atomic(&p, bytes).map_err(|e| e.to_string())?;
                    }
                } else {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        let _ = db.delete_agent_stashes(AGENT_ID);

        let mut options = Self::existing_options(db);
        options.pending_restart_pids = None;
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(AGENT_ID)?,
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options,
            status: AgentBindingStatus::Unbound,
            last_hit_at: None,
        };
        db.upsert_agent_binding(&stored)
            .map_err(|e| e.to_string())?;
        Ok(self.build_binding_dto(&stored, all_pools, host, port, base_dir_override, None))
    }

    fn restart_client(&self, _options: &AgentBindingOptions) -> Result<String, String> {
        #[cfg(target_os = "macos")]
        {
            if Path::new("/Applications/MiniMax Code.app").exists() {
                super::common::restart_macos_app(
                    "MiniMax Code",
                    "com.minimax.code",
                    "/Applications/MiniMax Code.app",
                );
            }
        }
        #[cfg(target_os = "windows")]
        {
            super::common::restart_windows_exes(&["MiniMax Code.exe"], &[])?;
        }
        Ok(AGENT_ID.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        AffinityMode, MemberTier, PoolMember, PoolModelPolicy, PoolStrategy, UpstreamChannel,
    };
    use uuid::Uuid;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("qwitch-minimax-code-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("mkdir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_db() -> (TempDirGuard, QwitchDatabase, [u8; 32]) {
        let dir = TempDirGuard::new();
        let db = QwitchDatabase::open(&dir.path().join("qwitch.db")).expect("open db");
        (dir, db, [9u8; 32])
    }

    fn test_pool() -> AccountPool {
        AccountPool {
            id: "pool-1".into(),
            slug: "pool-1".into(),
            name: "Test Pool".into(),
            description: String::new(),
            scene_tag: String::new(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: vec![PoolModelPolicy {
                model_id: "workbuddy/deepseek-v4-pro".into(),
                enabled: true,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            }],
            members: vec![PoolMember {
                id: "mem-1".into(),
                account_id: "acc-1".into(),
                tool_id: "workbuddy".into(),
                label: "WB 1".into(),
                uid_masked: "wb-1•••ab".into(),
                supported_models: vec!["workbuddy/deepseek-v4-pro".into()],
                tier: MemberTier::T1Primary,
                channel: UpstreamChannel::RustNative,
                enabled: true,
                priority: 1,
                quota_percent: 100,
                quota_text: "100%".into(),
                quota_sort_value: 100.0,
                cooldown_until_ms: None,
                is_active_on_client: None,
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: None,
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn apply_wiring_preserves_existing_provider_and_anchors() {
        let (dir, db, master) = test_db();
        let mm_dir = dir.path().join("minimax");
        std::fs::create_dir_all(&mm_dir).expect("mkdir");
        let cfg = mm_dir.join("config.yaml");
        let initial = "\
logLevel: info
provider:
  minimax:
    name: MiniMax
    models:
      MiniMax-M3:
        capabilities: &ref_0
          support_files_api: true
defaultModel: minimax/MiniMax-M3.1-Flash
permissionMode: bypassPermissions
";
        std::fs::write(&cfg, initial).expect("write initial");

        let plugin = MiniMaxCodePlugin;
        let pools = vec![test_pool()];
        let binding = plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                Some("workbuddy/deepseek-v4-pro"),
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply");

        assert!(matches!(
            binding.status,
            AgentBindingStatus::Bound | AgentBindingStatus::NeedsRestart
        ));
        let written = std::fs::read_to_string(&cfg).expect("read");
        assert!(written.contains("capabilities: &ref_0"));
        assert!(written.contains("permissionMode: bypassPermissions"));
        assert!(written.contains("custom_provider:"));
        assert!(written.contains("baseURL: \"http://127.0.0.1:8187/v1\""));
        assert!(written.contains("defaultModel: \"qwitch/workbuddy/deepseek-v4-pro\""));
    }

    fn sample_exposed() -> Vec<AgentExposedModel> {
        vec![AgentExposedModel {
            key: "pool-1::workbuddy/deepseek-v4-pro".into(),
            pool_id: "pool-1".into(),
            pool_name: "主力池".into(),
            model_id: "workbuddy/deepseek-v4-pro".into(),
            wire_model_id: "workbuddy/deepseek-v4-pro".into(),
            display_name: "WorkBuddy · DeepSeek-V4-Pro".into(),
            is_claude_disguised: false,
            is_default: true,
            account_count: 1,
            healthy_account_count: 1,
            tier_summary: "T1".into(),
            context_window: None,
            max_output_tokens: None,
            supports_reasoning: false,
            collision: false,
        }]
    }

    #[test]
    fn inline_flow_custom_provider_is_expanded_without_duplicate_key() {
        let exposed = sample_exposed();
        let raw = "custom_provider: {other_gw: {name: Other}}\ndefaultModel: minimax/MiniMax-M4\n";
        let patched = MiniMaxCodePlugin::patch_minimax_config_yaml(
            raw,
            &exposed,
            "http://127.0.0.1:8187/v1",
            "qwitch-bind-minimax-code-test",
            Some("workbuddy/deepseek-v4-pro"),
        )
        .expect("patch");
        assert_eq!(
            patched.matches("custom_provider:").count(),
            1,
            "不得出现重复的 custom_provider 键：\n{patched}"
        );
        assert!(patched.contains("other_gw:"));
        assert!(patched.contains("qwitch:"));
    }

    #[test]
    fn inline_flow_custom_provider_preserves_nested_commas_and_quotes() {
        let exposed = sample_exposed();
        let raw = "custom_provider: {other_gw: {name: Other, baseURL: \"http://x\", note: \"a, b # c\"}}\n";
        let patched = MiniMaxCodePlugin::patch_minimax_config_yaml(
            raw,
            &exposed,
            "http://127.0.0.1:8187/v1",
            "qwitch-bind-minimax-code-test",
            Some("workbuddy/deepseek-v4-pro"),
        )
        .expect("patch");
        assert_eq!(
            patched.matches("custom_provider:").count(),
            1,
            "不得出现重复的 custom_provider 键：\n{patched}"
        );
        assert!(
            patched
                .contains("  other_gw: {name: Other, baseURL: \"http://x\", note: \"a, b # c\"}"),
            "嵌套逗号/引号内的逗号必须完整保留：\n{patched}"
        );
        assert!(patched.contains("qwitch:"));

        let dir = TempDirGuard::new();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, &patched).expect("write");
        MiniMaxCodePlugin::verify_written_file(&path, 8187, "qwitch-bind-minimax-code-test")
            .expect("展开后的 YAML 必须通过自检");
    }

    #[test]
    fn multiline_flow_custom_provider_is_rejected_without_touching_file() {
        let (dir, db, master) = test_db();
        let mm_dir = dir.path().join("minimax");
        std::fs::create_dir_all(&mm_dir).expect("mkdir");
        let cfg = mm_dir.join("config.yaml");
        let initial = "\
custom_provider: {
  other_gw: {name: Other}
}
defaultModel: minimax/MiniMax-M4
";
        std::fs::write(&cfg, initial).expect("write");

        let err = MiniMaxCodePlugin::patch_minimax_config_yaml(
            initial,
            &sample_exposed(),
            "http://127.0.0.1:8187/v1",
            "qwitch-bind-minimax-code-test",
            Some("workbuddy/deepseek-v4-pro"),
        )
        .expect_err("多行 flow mapping 必须拒绝");
        assert!(
            err.starts_with("ERR_MINIMAX_CODE_YAML_UNSAFE|"),
            "unexpected err: {err}"
        );

        let err = MiniMaxCodePlugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                None,
                &AgentBindingOptions::default(),
                &[test_pool()],
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect_err("apply_wiring 必须拒绝多行 flow mapping");
        assert!(
            err.starts_with("ERR_MINIMAX_CODE_YAML_UNSAFE|"),
            "unexpected err: {err}"
        );
        assert_eq!(
            std::fs::read_to_string(&cfg).expect("read"),
            initial,
            "拒绝写入时不得改动用户原配置"
        );
    }

    #[test]
    fn anchor_or_alias_custom_provider_is_rejected() {
        for raw in [
            "custom_provider: &anchor\ndefaultModel: minimax/MiniMax-M4\n",
            "custom_provider: *alias\ndefaultModel: minimax/MiniMax-M4\n",
            "custom_provider: &anchor {other_gw: {name: Other}}\n",
            "custom_provider: !map {other_gw: {name: Other}}\n",
            "custom_provider: |\n  other_gw: {name: Other}\n",
        ] {
            let err = MiniMaxCodePlugin::patch_minimax_config_yaml(
                raw,
                &sample_exposed(),
                "http://127.0.0.1:8187/v1",
                "qwitch-bind-minimax-code-test",
                Some("workbuddy/deepseek-v4-pro"),
            )
            .expect_err("锚点/别名/标签/标量形态必须拒绝");
            assert!(
                err.starts_with("ERR_MINIMAX_CODE_YAML_UNSAFE|"),
                "raw={raw:?} err={err}"
            );
        }
    }

    #[test]
    fn verify_written_file_rejects_invalid_yaml() {
        let dir = TempDirGuard::new();
        let path = dir.path().join("config.yaml");
        let token = "qwitch-bind-minimax-code-test";
        let base = "\
custom_provider:
  # qwitch:managed-start
  qwitch:
    api: openai-completions
    options:
      baseURL: \"http://127.0.0.1:8187/v1\"
      apiKey: \"qwitch-bind-minimax-code-test\"
  # qwitch:managed-end
";
        std::fs::write(&path, base).expect("write valid");
        MiniMaxCodePlugin::verify_written_file(&path, 8187, token).expect("valid yaml");

        let stray_close = format!("{base}}}\n");
        std::fs::write(&path, stray_close).expect("write stray close");
        assert_eq!(
            MiniMaxCodePlugin::verify_written_file(&path, 8187, token).unwrap_err(),
            "ERR_MINIMAX_CODE_SELFCHECK_FAILED"
        );

        let unclosed_flow = "\
custom_provider:
  other_gw: {name: Other
  # qwitch:managed-start
  qwitch:
    api: openai-completions
    options:
      baseURL: \"http://127.0.0.1:8187/v1\"
      apiKey: \"qwitch-bind-minimax-code-test\"
  # qwitch:managed-end
";
        std::fs::write(&path, unclosed_flow).expect("write unclosed");
        assert_eq!(
            MiniMaxCodePlugin::verify_written_file(&path, 8187, token).unwrap_err(),
            "ERR_MINIMAX_CODE_SELFCHECK_FAILED"
        );

        let duplicate = format!("{base}custom_provider:\n  other: 1\n");
        std::fs::write(&path, duplicate).expect("write duplicate");
        assert_eq!(
            MiniMaxCodePlugin::verify_written_file(&path, 8187, token).unwrap_err(),
            "ERR_MINIMAX_CODE_SELFCHECK_FAILED"
        );
    }

    #[test]
    fn drift_check_flags_wrong_token() {
        let (dir, db, master) = test_db();
        let mm_dir = dir.path().join("minimax");
        std::fs::create_dir_all(&mm_dir).expect("mkdir");
        let cfg = mm_dir.join("config.yaml");
        let plugin = MiniMaxCodePlugin;
        let pools = vec![test_pool()];
        plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply");
        assert!(MiniMaxCodePlugin::check_drift(&["pool-1".into()], &cfg, 8187).is_none());
        let content = std::fs::read_to_string(&cfg).expect("read");
        let tampered = content.replace(
            &agent_token_for_id("minimax_code"),
            "qwitch-bind-minimax-code-wrong",
        );
        std::fs::write(&cfg, tampered).expect("write");
        assert!(MiniMaxCodePlugin::check_drift(&["pool-1".into()], &cfg, 8187).is_some());
    }

    #[test]
    fn apply_wiring_preserves_other_custom_providers() {
        let (dir, db, master) = test_db();
        let mm_dir = dir.path().join("minimax");
        std::fs::create_dir_all(&mm_dir).expect("mkdir");
        let cfg = mm_dir.join("config.yaml");
        let initial = "\
custom_provider:
  other_gw:
    name: \"Other\"
    enabled: true
";
        std::fs::write(&cfg, initial).expect("write");

        let plugin = MiniMaxCodePlugin;
        plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                None,
                &AgentBindingOptions::default(),
                &[test_pool()],
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply");

        let written = std::fs::read_to_string(&cfg).expect("read");
        assert!(written.contains("other_gw:"));
        assert!(written.contains("qwitch:"));
    }

    #[test]
    fn drift_detection_and_unbind_restore_work() {
        let (dir, db, master) = test_db();
        let mm_dir = dir.path().join("minimax");
        std::fs::create_dir_all(&mm_dir).expect("mkdir");
        let cfg = mm_dir.join("config.yaml");
        let initial = "logLevel: info\ndefaultModel: minimax/MiniMax-M4\n";
        std::fs::write(&cfg, initial).expect("write");

        let plugin = MiniMaxCodePlugin;
        let pools = vec![test_pool()];
        plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply");

        assert!(MiniMaxCodePlugin::check_drift(&["pool-1".into()], &cfg, 8187).is_none());
        assert!(MiniMaxCodePlugin::check_drift(&["pool-1".into()], &cfg, 9999).is_some());

        let restored = plugin
            .unbind_and_restore(
                &db,
                &master,
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("restore");
        assert_eq!(restored.status, AgentBindingStatus::Unbound);
        assert_eq!(std::fs::read_to_string(&cfg).expect("read"), initial);
    }

    #[test]
    fn force_clear_removes_qwitch_block_and_dangling_default_model() {
        let (dir, db, master) = test_db();
        let mm_dir = dir.path().join("minimax");
        std::fs::create_dir_all(&mm_dir).expect("mkdir");
        let cfg = mm_dir.join("config.yaml");
        std::fs::write(
            &cfg,
            "\
logLevel: info
custom_provider:
  # qwitch:managed-start
  qwitch:
    name: \"Qwitch Multi-Pool Gateway\"
  # qwitch:managed-end
defaultModel: \"qwitch/workbuddy/deepseek-v4-pro\"
",
        )
        .expect("write");

        let plugin = MiniMaxCodePlugin;
        plugin
            .clear_wiring(
                &db,
                &master,
                "force",
                &[],
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("force clear");

        let after = std::fs::read_to_string(&cfg).expect("read");
        assert!(after.contains("logLevel: info"));
        assert!(!after.contains("qwitch:"));
        assert!(!after.contains("custom_provider:"));
        assert!(!after.contains("defaultModel:"));
    }
}
