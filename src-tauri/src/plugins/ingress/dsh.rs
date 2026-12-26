use std::path::Path;

use crate::adapter::write_private_file_atomic;
use crate::domain::{AgentBindingOptions, AgentExposedModel, TargetAgentId, WireProtocolKind};

use super::common::{
    client_reasoning_levels, effective_agent_limits, escape_yaml_double_quoted,
    exposed_model_supports_vision, has_port_ref, AgentPaths, BuiltinAgentLogic, WriteCtx,
};
use super::paths;
use super::IngressPlugin;

#[cfg(target_os = "macos")]
use super::common::restart_macos_app;

pub struct DshPlugin;

/// 构建 DSH `llm-pi-ai` provider 的模型清单 YAML。
pub(crate) fn build_dsh_models_yaml(exposed: &[AgentExposedModel], default_wire: &str) -> String {
    if exposed.is_empty() {
        format!(
            "          - id: \"{}\"\n            name: \"Qwitch Default\"\n            contextWindow: 200000\n            maxTokens: 64000\n            input: [text, image]",
            escape_yaml_double_quoted(default_wire)
        )
    } else {
        exposed
            .iter()
            .map(|m| {
                let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                let input_spec = if exposed_model_supports_vision(m) {
                    "[text, image]"
                } else {
                    "[text]"
                };
                format!(
                    "          - id: \"{}\"\n            name: \"{}\"\n            contextWindow: {ctx}\n            maxTokens: {out}\n            input: {input_spec}{}",
                    escape_yaml_double_quoted(&m.wire_model_id),
                    escape_yaml_double_quoted(&m.display_name),
                    dsh_reasoning_yaml(m)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn dsh_reasoning_yaml(m: &AgentExposedModel) -> String {
    let levels = client_reasoning_levels(m);
    if levels.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n            reasoningEfforts:");
    for level in levels {
        out.push_str(&format!("\n              {level}: \"{level}\""));
    }
    out
}

fn upsert_env_key(existing: &str, key_name: &str, value: &str) -> String {
    let key_prefix = format!("{key_name}=");
    let export_prefix = format!("export {key_name}=");
    let mut replaced = false;
    let mut lines: Vec<String> = Vec::new();
    for line in existing.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with(&key_prefix) || trimmed.starts_with(&export_prefix) {
            if !replaced {
                lines.push(format!("{key_name}={value}"));
                replaced = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(format!("{key_name}={value}"));
    }
    let mut out = lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub(crate) fn upsert_dsh_credentials_yaml(existing: &str, key_name: &str, token: &str) -> String {
    let key_prefix = format!("{key_name}:");
    let mut replaced_existing = false;
    let mut lines: Vec<String> = Vec::new();

    for line in existing.lines() {
        if line.trim_start().starts_with(&key_prefix) {
            if !replaced_existing {
                lines.push(format!("  {key_name}: \"{token}\""));
                replaced_existing = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if replaced_existing {
        let mut repaired: Vec<String> = Vec::with_capacity(lines.len());
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if (trimmed == "refs: {}" || trimmed == "refs:{}")
                && lines
                    .get(idx + 1)
                    .is_some_and(|next| next.starts_with(' ') || next.starts_with('\t'))
            {
                repaired.push("refs:".to_string());
            } else {
                repaired.push(line.clone());
            }
        }
        let mut out = repaired.join("\n");
        if !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut inserted_in_refs = false;
    for line in &lines {
        let trimmed = line.trim();
        if !inserted_in_refs
            && (trimmed == "refs:" || trimmed == "refs: {}" || trimmed == "refs:{}")
        {
            out_lines.push("refs:".to_string());
            out_lines.push(format!("  {key_name}: \"{token}\""));
            inserted_in_refs = true;
        } else {
            out_lines.push(line.clone());
        }
    }

    if !inserted_in_refs {
        let has_version = out_lines
            .iter()
            .any(|l| l.trim_start().starts_with("version:"));
        if !has_version {
            out_lines.insert(0, "version: 1".to_string());
        }
        out_lines.push("refs:".to_string());
        out_lines.push(format!("  {key_name}: \"{token}\""));
    }

    let mut out = out_lines.join("\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn merge_dsh_cordis_patch(existing: &str, qwitch_entry: &str) -> String {
    let mut preserved: Vec<String> = Vec::new();
    let mut skipping_llm_pi_ai = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        let is_top_list_item =
            !line.starts_with(' ') && !line.starts_with('\t') && trimmed.starts_with("- ");
        if is_top_list_item {
            if trimmed == "- id: llm-pi-ai" || trimmed == "- id: \"llm-pi-ai\"" {
                skipping_llm_pi_ai = true;
                continue;
            }
            skipping_llm_pi_ai = false;
        }
        if !skipping_llm_pi_ai && (!trimmed.is_empty() || !preserved.is_empty()) {
            preserved.push(line.to_string());
        }
    }

    let mut out = qwitch_entry.trim_end().to_string();
    let preserved_body = preserved.join("\n").trim().to_string();
    if !preserved_body.is_empty() {
        out.push('\n');
        out.push_str(&preserved_body);
    }
    out.push('\n');
    out
}

fn remove_qwitch_from_dsh(paths: &AgentPaths) -> Result<(), String> {
    // .env 与 .credentials.yaml 去掉 QWITCH_GATEWAY_KEY 行
    for idx in [1usize, 2usize] {
        if let Some(p) = paths.files.get(idx) {
            if let Ok(raw) = std::fs::read_to_string(p) {
                if raw.contains("QWITCH_GATEWAY_KEY") {
                    let kept: Vec<&str> = raw
                        .lines()
                        .filter(|l| !l.trim_start().starts_with("QWITCH_GATEWAY_KEY"))
                        .collect();
                    let mut next = kept.join("\n");
                    if !next.is_empty() && !next.ends_with('\n') {
                        next.push('\n');
                    }
                    write_private_file_atomic(p, next.as_bytes()).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    // cordis.patch.yml 去掉包含 QWITCH_GATEWAY_KEY 的 `- id: llm-pi-ai` 段落
    if let Some(p) = paths.files.first() {
        if let Ok(raw) = std::fs::read_to_string(p) {
            if raw.contains("QWITCH_GATEWAY_KEY") {
                let lines: Vec<&str> = raw.lines().collect();
                let mut out: Vec<String> = Vec::new();
                let mut i = 0usize;
                while i < lines.len() {
                    if lines[i].trim_start().starts_with("- id: llm-pi-ai") {
                        let start = i;
                        let mut j = i + 1;
                        while j < lines.len() && !lines[j].starts_with("- id: ") {
                            j += 1;
                        }
                        let block = lines[start..j].join("\n");
                        if block.contains("QWITCH_GATEWAY_KEY") {
                            i = j;
                            continue;
                        }
                    }
                    out.push(lines[i].to_string());
                    i += 1;
                }
                write_private_file_atomic(p, out.join("\n").as_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    // agent-default-model 若是 Qwitch 写/选进去的（provider: qwitch），必须一并摘掉。
    // 否则还原后 DSH 仍以 qwitch 作为默认 provider，而 provider 定义与 API Key 都没了，
    // 启动即落到一个不存在的 provider 上（悬空引用）。
    if let Some(p) = paths.files.first() {
        if let Ok(raw) = std::fs::read_to_string(p) {
            if raw.contains("qwitch") {
                let lines: Vec<&str> = raw.lines().collect();
                let mut out: Vec<String> = Vec::new();
                let mut removed = false;
                let mut i = 0usize;
                while i < lines.len() {
                    if is_dsh_default_model_block_start(lines[i]) {
                        let start = i;
                        let mut j = i + 1;
                        while j < lines.len() && !lines[j].starts_with("- id: ") {
                            j += 1;
                        }
                        let block = lines[start..j].join("\n");
                        if yaml_block_uses_provider(&block, "qwitch") {
                            removed = true;
                            i = j;
                            continue;
                        }
                    }
                    out.push(lines[i].to_string());
                    i += 1;
                }
                if removed {
                    let mut next = out.join("\n");
                    if !next.is_empty() && !next.ends_with('\n') {
                        next.push('\n');
                    }
                    write_private_file_atomic(p, next.as_bytes()).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    Ok(())
}

/// `- id: agent-default-model`（允许行首空白与尾部注释）
fn is_dsh_default_model_block_start(line: &str) -> bool {
    let t = line.trim_start();
    t.strip_prefix("- id:").is_some_and(|rest| {
        let rest = rest.split('#').next().unwrap_or("").trim();
        rest.trim_matches(|c| c == '"' || c == '\'') == "agent-default-model"
    })
}

/// 该 YAML 段落的 `provider:` 是否等于给定值（忽略引号/行尾注释）
fn yaml_block_uses_provider(block: &str, provider: &str) -> bool {
    block.lines().any(|l| {
        let t = l.trim_start();
        let Some(rest) = t.strip_prefix("provider:") else {
            return false;
        };
        let v = rest.split('#').next().unwrap_or("").trim();
        v.trim_matches(|c| c == '"' || c == '\'') == provider
    })
}

impl BuiltinAgentLogic for DshPlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::Dsh
    }

    fn display_name(&self) -> &'static str {
        "DeepSeek Harness"
    }

    fn subtitle(&self) -> &'static str {
        "dsh Desktop & Web proxy · writes llm-pi-ai custom routing"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::OpenaiChat
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions {
            dsh_dual_creds_written: Some(false),
            ..Default::default()
        }
    }

    fn resolve_paths(
        &self,
        _options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths {
        let (dir, files) = paths::DSH.resolve_files(base_dir_override);
        let installed = paths::dir_installed(base_dir_override, &dir);
        AgentPaths {
            primary_display: paths::DSH.display.into(),
            files,
            installed,
            version: "0.2.x".into(),
        }
    }

    fn build_snippets(
        &self,
        exposed: &[AgentExposedModel],
        default_wire: &str,
        base_url: &str,
        token: &str,
        _options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String) {
        let before_creds = if is_drifted {
            include_str!("snippets/dsh_before_creds_drifted.txt")
        } else {
            "# ~/.dsh/.credentials.yaml\nrefs:\n  DEEPSEEK_API_KEY: \"sk-orig-***\""
        };
        let models_yaml = build_dsh_models_yaml(exposed, default_wire);
        let before = format!(
            "# ~/.dsh/profiles/desktop/cordis.patch.yml\n- id: llm-deepseek\n  config:\n    model: deepseek-chat\n\n{before_creds}"
        );
        let after = format!(
            "# ~/.dsh/profiles/desktop/cordis.patch.yml\n- id: llm-pi-ai\n  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n  config:\n    providers:\n      qwitch:\n        displayName: Qwitch\n        apiKeyEnv: QWITCH_GATEWAY_KEY\n        api: openai-completions\n        baseURL: \"{base_url}/v1\"\n        models:\n{models_yaml}\n        streamIdleTimeoutMs: 600000\n\n# ~/.dsh/.env & ~/.dsh/.credentials.yaml\nversion: 1\nrefs:\n  QWITCH_GATEWAY_KEY: \"{token}\""
        );
        (before, after)
    }

    fn check_drift(
        &self,
        mounted_pool_ids: &[String],
        paths: &AgentPaths,
        port: u16,
        _options: &AgentBindingOptions,
    ) -> Option<String> {
        if mounted_pool_ids.is_empty() {
            return None;
        }
        let patch_content = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
        let patch_ok = patch_content.contains("qwitch:")
            && patch_content.contains("baseURL:")
            && has_port_ref(&patch_content, port);
        let creds_text = std::fs::read_to_string(&paths.files[2]).unwrap_or_default();
        let creds_ok = creds_text.contains("QWITCH_GATEWAY_KEY")
            && !creds_text.contains("refs: {}\n  QWITCH_GATEWAY_KEY")
            && !creds_text.contains("refs:{}\n  QWITCH_GATEWAY_KEY");
        if !creds_ok {
            return Some("ERR_DSH_CREDENTIALS_DRIFT".into());
        }
        if !patch_ok {
            return Some("ERR_DSH_PATCH_NOT_SYNCED".into());
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        let models_yaml = build_dsh_models_yaml(ctx.exposed, ctx.default_wire);
        let existing_patch = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
        let qwitch_entry = format!(
            "- id: llm-pi-ai\n  name: \"@deepseek-ai/dsh-llm-pi-ai\"\n  config:\n    providers:\n      qwitch:\n        displayName: Qwitch\n        apiKeyEnv: QWITCH_GATEWAY_KEY\n        api: openai-completions\n        baseURL: \"{}/v1\"\n        models:\n{models_yaml}\n        streamIdleTimeoutMs: 600000\n",
            ctx.base_url
        );
        let patch_content = merge_dsh_cordis_patch(&existing_patch, &qwitch_entry);
        write_private_file_atomic(&paths.files[0], patch_content.as_bytes())
            .map_err(|e| e.to_string())?;

        // 双写 .env 与 .credentials.yaml（dsh 桌面版强依赖 .credentials.yaml）
        let existing_env = std::fs::read_to_string(&paths.files[1]).unwrap_or_default();
        let env_text = upsert_env_key(&existing_env, "QWITCH_GATEWAY_KEY", ctx.token);
        write_private_file_atomic(&paths.files[1], env_text.as_bytes())
            .map_err(|e| e.to_string())?;

        let creds_text = std::fs::read_to_string(&paths.files[2]).unwrap_or_default();
        let next_creds = upsert_dsh_credentials_yaml(&creds_text, "QWITCH_GATEWAY_KEY", ctx.token);
        write_private_file_atomic(&paths.files[2], next_creds.as_bytes())
            .map_err(|e| e.to_string())?;
        ctx.options.dsh_dual_creds_written = Some(true);
        Ok(())
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        _options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let patch = paths.files.first().ok_or("ERR_DSH_PATCH_PATH_MISSING")?;
        let raw = std::fs::read_to_string(patch).unwrap_or_default();
        if !raw.contains("qwitch:") || !raw.contains("apiKeyEnv: QWITCH_GATEWAY_KEY") {
            return Err("ERR_DSH_PATCH_PROVIDER_MISSING".into());
        }
        if let Some(env) = paths.files.get(1) {
            let env_raw = std::fs::read_to_string(env).unwrap_or_default();
            if !env_raw.contains("QWITCH_GATEWAY_KEY=") {
                return Err("ERR_DSH_ENV_KEY_MISSING".into());
            }
        }
        if let Some(creds) = paths.files.get(2) {
            let creds_raw = std::fs::read_to_string(creds).unwrap_or_default();
            if !creds_raw.is_empty() && !creds_raw.contains("QWITCH_GATEWAY_KEY") {
                return Err("ERR_DSH_CREDENTIALS_KEY_MISSING".into());
            }
        }
        Ok(())
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        remove_qwitch_from_dsh(paths)
    }

    fn dsh_creds_written(&self, paths: &AgentPaths) -> Option<bool> {
        let creds_written = paths
            .files
            .get(2)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .is_some_and(|c| c.contains("QWITCH_GATEWAY_KEY"));
        Some(creds_written)
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &["/Applications/DeepSeek Harness.app/"]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["DeepSeek Harness.exe"]
    }

    fn requires_restart_on_gateway_change(&self) -> bool {
        false
    }

    fn restart_on_apply(&self) -> bool {
        false
    }

    fn restart_process(&self, _options: &AgentBindingOptions) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            restart_macos_app(
                "DeepSeek Harness",
                "com.deepseek.dsh",
                "/Applications/DeepSeek Harness.app/",
            );
        }
        #[cfg(target_os = "windows")]
        {
            super::common::restart_windows_app(self.agent(), self.running_exe_names(), false)?;
        }
        Ok(())
    }
}

impl IngressPlugin for DshPlugin {
    fn id(&self) -> &str {
        self.agent().as_str()
    }

    fn display_name(&self) -> &str {
        <Self as BuiltinAgentLogic>::display_name(self)
    }

    fn subtitle(&self) -> &str {
        <Self as BuiltinAgentLogic>::subtitle(self)
    }

    fn protocol(&self) -> WireProtocolKind {
        <Self as BuiltinAgentLogic>::protocol(self)
    }

    fn default_options(&self) -> AgentBindingOptions {
        <Self as BuiltinAgentLogic>::default_options(self)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_snippets(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String) {
        crate::plugins::ingress::common::build_agent_config_snippets(
            self.agent(),
            mounted_pool_ids,
            default_model_key,
            all_pools,
            host,
            port,
            options,
            is_drifted,
        )
    }

    fn is_running_in_snapshot(&self, snapshot: &str) -> bool {
        crate::plugins::ingress::common::agent_running_in_snapshot(self.agent(), snapshot)
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        crate::plugins::ingress::common::agent_pids_in_snapshot(self.agent(), snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    fn binding_dto(
        &self,
        stored: &crate::storage::pools::StoredAgentBinding,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> crate::domain::AgentBinding {
        crate::plugins::ingress::common::build_agent_binding_dto(
            self.agent(),
            stored,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_wiring(
        &self,
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        options: &AgentBindingOptions,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::apply_agent_wiring(
            db,
            master_key,
            self.agent(),
            mounted_pool_ids,
            default_model_key,
            options,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn clear_wiring(
        &self,
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        mode: &str,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::clear_agent_wiring(
            db,
            master_key,
            self.agent(),
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
            mode,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn unbind_and_restore(
        &self,
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::unbind_and_restore_agent(
            db,
            master_key,
            self.agent(),
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
        )
    }

    fn restart_client(&self, options: &AgentBindingOptions) -> Result<String, String> {
        self.restart_process(options)?;
        Ok(self.id().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_dsh_cordis_patch_preserves_comments_outside_qwitch_section() {
        let existing = "# top comment\n- id: other-plugin\n  name: Other\n# keep me\n- id: llm-pi-ai\n  name: old\n  config:\n    providers:\n      qwitch:\n        apiKeyEnv: QWITCH_GATEWAY_KEY\n- id: tail\n  name: Tail\n";
        let merged = merge_dsh_cordis_patch(existing, "- id: llm-pi-ai\n  name: new\n");
        assert!(merged.contains("# top comment"), "{merged}");
        assert!(merged.contains("# keep me"), "{merged}");
        assert!(merged.contains("- id: other-plugin"), "{merged}");
        assert!(merged.contains("- id: tail"), "{merged}");
        assert!(merged.contains("name: new"), "{merged}");
        assert!(!merged.contains("name: old"), "{merged}");
        assert_eq!(merged.matches("- id: llm-pi-ai").count(), 1, "{merged}");
    }
}
