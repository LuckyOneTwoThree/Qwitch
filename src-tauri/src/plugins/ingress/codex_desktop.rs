use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::adapter::write_private_file_atomic;
use crate::domain::{
    split_scoped_model_id, upstream_model_protocol, AgentBindingOptions, AgentExposedModel,
    TargetAgentId, WireProtocolKind,
};

use super::common::{
    client_reasoning_levels, effective_agent_limits, escape_toml_basic_string,
    exposed_model_supports_vision, extract_toml_section_block, has_cli_binary_on_path,
    has_port_ref, home_dir, strip_toml_section, upsert_toml_key_line, AgentPaths,
    BuiltinAgentLogic, WriteCtx,
};
use super::IngressPlugin;

#[cfg(target_os = "macos")]
use super::common::{cmd_with, open_cmd, pgrep_exact, run_bounded};

pub struct CodexDesktopPlugin;

fn load_codex_builtin_models(codex_dir: &Path) -> Vec<Value> {
    for candidate in ["models_cache.json", "models_cache.codex_work_desktop.json"] {
        let path = codex_dir.join(candidate);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(arr) = doc.get("models").and_then(Value::as_array) {
            if !arr.is_empty() {
                return arr.clone();
            }
        }
    }
    Vec::new()
}

fn merge_codex_model_catalog(builtin_models: Vec<Value>, qwitch_entries: Vec<Value>) -> Vec<Value> {
    let mut seen_slugs = std::collections::HashSet::new();
    let mut merged = Vec::with_capacity(builtin_models.len() + qwitch_entries.len());

    for item in builtin_models {
        if let Some(slug) = item.get("slug").and_then(Value::as_str) {
            if !slug.trim().is_empty() {
                seen_slugs.insert(slug.to_string());
            }
        }
        merged.push(item);
    }

    let builtin_count = merged.len();
    let mut appended_idx = 0usize;
    for mut item in qwitch_entries {
        let slug = item
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !slug.is_empty() && !seen_slugs.insert(slug) {
            continue;
        }
        if let Some(obj) = item.as_object_mut() {
            obj.insert(
                "priority".into(),
                json!((builtin_count + appended_idx) as i64),
            );
        }
        appended_idx += 1;
        merged.push(item);
    }

    merged
}

fn remove_qwitch_from_codex(paths: &AgentPaths) -> Result<(), String> {
    if let Some(p) = paths.files.first() {
        if let Ok(raw) = std::fs::read_to_string(p) {
            let stripped = strip_toml_section(&raw, "[model_providers.qwitch]");
            let kept: Vec<&str> = stripped
                .lines()
                .filter(|l| {
                    let t = l.trim_start();
                    !(t.starts_with("model_provider = \"qwitch\"")
                        || (t.starts_with("model_catalog_json") && t.contains("qwitch_models")))
                })
                .collect();
            let mut next = kept.join("\n");
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            write_private_file_atomic(p, next.as_bytes()).map_err(|e| e.to_string())?;
        }
    }
    if let Some(catalog) = paths.files.get(1) {
        let _ = std::fs::remove_file(catalog);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn restart_codex_desktop_app() {
    // 真正退出并重新打开 GPT/Codex 桌面应用，确保它加载最新的 ~/.codex/config.toml
    // （仅 pkill app-server 会被桌面 supervisor 立即重新拉起，且 open -a 对已运行应用只是
    // 激活、不会重载配置，故必须“退出应用→重新打开”。）
    for name in ["ChatGPT", "Codex"] {
        let running = pgrep_exact(name);
        if !running {
            continue;
        }
        // 退出请求可能被应用自己的模态框（未保存文档、更新提示）挡住，
        // 无上限等待会把「接入 Agent」这条路径一起挂死；限时后下面还有轮询兜底。
        let mut quit_cmd = std::process::Command::new("osascript");
        quit_cmd.args(["-e", &format!("tell application \"{name}\" to quit")]);
        let _ =
            crate::platform::run_command_with_timeout(quit_cmd, std::time::Duration::from_secs(5));
        for _ in 0..24 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if !pgrep_exact(name) {
                break;
            }
        }
        if pgrep_exact(name) {
            let _ = run_bounded(
                cmd_with(std::process::Command::new("pkill"), |c| {
                    c.args(["-x", name])
                }),
                5,
            );
        }
    }
    for app in ["/Applications/ChatGPT.app", "/Applications/Codex.app"] {
        if std::path::Path::new(app).exists() {
            let _ = run_bounded(cmd_with(open_cmd(), |c| c.arg(app)), 5);
            break;
        }
    }
}

impl BuiltinAgentLogic for CodexDesktopPlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::CodexDesktop
    }

    fn display_name(&self) -> &'static str {
        "Codex (CLI & 桌面版)"
    }

    fn subtitle(&self) -> &'static str {
        "Codex CLI / Desktop · 独立 [model_providers.qwitch] Responses 端点"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::OpenaiResponses
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions {
            codex_preserve_table: Some(true),
            ..Default::default()
        }
    }

    fn resolve_paths(
        &self,
        _options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths {
        let home = home_dir();
        let codex_home = if let Some(base) = base_dir_override {
            base.join("codex")
        } else if let Ok(custom) = std::env::var("CODEX_HOME") {
            PathBuf::from(custom)
        } else {
            home.join(".codex")
        };
        let installed =
            base_dir_override.is_some() || codex_home.exists() || has_cli_binary_on_path("codex");
        AgentPaths {
            primary_display: "~/.codex/config.toml".into(),
            files: vec![
                codex_home.join("config.toml"),
                codex_home.join("qwitch_models.json"),
            ],
            installed,
            version: "Responses".into(),
        }
    }

    fn build_snippets(
        &self,
        exposed: &[AgentExposedModel],
        default_wire: &str,
        base_url: &str,
        token: &str,
        _options: &AgentBindingOptions,
        _is_drifted: bool,
    ) -> (String, String) {
        let catalog_lines = if exposed.is_empty() {
            "#   - (未挂载号池)".to_string()
        } else {
            exposed
                .iter()
                .map(|m| {
                    format!(
                        "#   - {} ({}, {})",
                        m.wire_model_id, m.display_name, m.tier_summary
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let before =
            "# ~/.codex/config.toml\nmodel = \"gpt-5.4\"\n# 未写入 Qwitch provider".to_string();
        let default_wire_escaped = escape_toml_basic_string(default_wire);
        let after = format!(
            "# ~/.codex/config.toml\n# qwitch:managed-start\nmodel_provider = \"qwitch\"\nmodel = \"{default_wire_escaped}\"\nmodel_catalog_json = \"~/.codex/qwitch_models.json\"\n# qwitch:managed-end\n\n[model_providers.qwitch]\nname = \"Qwitch Multi-Pool Gateway\"\nbase_url = \"{base_url}/v1\"\nwire_api = \"responses\"\nexperimental_bearer_token = \"{token}\"\nhttp_headers = {{ \"x-openai-actor-authorization\" = \"qwitch\" }}\nrequires_openai_auth = true\nstream_idle_timeout_ms = 600000\n# Catalog 模型清单:\n{catalog_lines}"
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
        let toml_ok = std::fs::read_to_string(&paths.files[0])
            .map(|c| {
                c.contains("[model_providers.qwitch]")
                    && c.contains("model_provider = \"qwitch\"")
                    && c.contains("model_catalog_json")
                    && c.contains("requires_openai_auth = true")
                    && has_port_ref(&c, port)
            })
            .unwrap_or(false);
        let catalog_ok = paths.files[1].is_file();
        if !toml_ok || !catalog_ok {
            return Some("ERR_CODEX_CONFIG_DRIFT".into());
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        let catalog_entries: Vec<Value> = ctx
            .exposed
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                let (ctx_win, _) = effective_agent_limits(m, 272_000, 64_000);
                let auto_compact = ((ctx_win as f64) * 0.90).round() as u64;
                let (tool_id, bare_model) = {
                    let parsed = split_scoped_model_id(&m.model_id);
                    if parsed.0.is_some() {
                        parsed
                    } else {
                        split_scoped_model_id(&m.wire_model_id)
                    }
                };
                let is_native_responses = tool_id.is_some_and(|tid| {
                    upstream_model_protocol(tid, bare_model) == WireProtocolKind::OpenaiResponses
                });
                let apply_patch_tool_type = if is_native_responses {
                    "freeform"
                } else {
                    "function"
                };
                // 只为真实支持思考控制的上游声明档位，避免客户端“能选但不生效”；
                // Codex CLI 的 ReasoningEffort 枚举以 xhigh 封顶，下发 "max" 会导致旧版本反序列化失败。
                let codex_levels: Vec<&'static str> = client_reasoning_levels(m)
                    .into_iter()
                    .filter(|l| matches!(*l, "low" | "medium" | "high" | "xhigh"))
                    .collect();
                let reasoning_levels = Value::Array(
                    codex_levels
                        .iter()
                        .map(|level| {
                            let desc = match *level {
                                "low" => "Fast responses with light reasoning",
                                "medium" => "Balances speed and reasoning depth",
                                "high" => "Deep reasoning for complex coding tasks",
                                "xhigh" => "Extra-high reasoning depth for hard engineering tasks",
                                _ => "Balanced reasoning depth",
                            };
                            json!({ "effort": level, "description": desc })
                        })
                        .collect(),
                );
                let default_reasoning_level = if codex_levels.contains(&"medium") {
                    json!("medium")
                } else if let Some(first) = codex_levels.first() {
                    json!(first)
                } else {
                    Value::Null
                };
                let input_modalities = if exposed_model_supports_vision(m) {
                    json!(["text", "image"])
                } else {
                    json!(["text"])
                };
                json!({
                    "slug": m.wire_model_id,
                    "display_name": m.display_name,
                    "description": format!("Qwitch {} ({})", m.pool_name, m.tier_summary),
                    "context_window": ctx_win,
                    "auto_compact_token_limit": auto_compact,
                    "base_instructions": "You are a helpful coding assistant.",
                    "default_reasoning_level": default_reasoning_level,
                    "supported_reasoning_levels": reasoning_levels,
                    "shell_type": "shell_command",
                    "visibility": "list",
                    "supported_in_api": true,
                    "priority": idx as i64,
                    "upgrade": Value::Null,
                    "supports_reasoning_summaries": false,
                    "default_reasoning_summary": "auto",
                    "support_verbosity": false,
                    "default_verbosity": Value::Null,
                    "apply_patch_tool_type": apply_patch_tool_type,
                    "truncation_policy": { "mode": "tokens", "limit": 10000 },
                    "supports_parallel_tool_calls": true,
                    "experimental_supported_tools": [],
                    "input_modalities": input_modalities,
                    "prefer_websockets": false
                })
            })
            .collect();
        let codex_dir = paths.files[0].parent().unwrap_or_else(|| Path::new("."));
        let builtin_models = load_codex_builtin_models(codex_dir);
        let merged_entries = merge_codex_model_catalog(builtin_models, catalog_entries);
        let catalog = json!({ "models": merged_entries });
        write_private_file_atomic(
            &paths.files[1],
            serde_json::to_string_pretty(&catalog)
                .map_err(|e| e.to_string())?
                .as_bytes(),
        )
        .map_err(|e| e.to_string())?;

        let catalog_path_escaped = paths.files[1]
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let existing = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
        let stripped = strip_toml_section(&existing, "[model_providers.qwitch]");
        let with_provider =
            upsert_toml_key_line(&stripped, "model_provider", "model_provider = \"qwitch\"");
        let with_catalog = upsert_toml_key_line(
            &with_provider,
            "model_catalog_json",
            &format!("model_catalog_json = \"{catalog_path_escaped}\""),
        );
        let default_wire_escaped = escape_toml_basic_string(ctx.default_wire);
        let mut with_model = upsert_toml_key_line(
            &with_catalog,
            "model",
            &format!("model = \"{default_wire_escaped}\""),
        );
        if !with_model.ends_with('\n') {
            with_model.push('\n');
        }
        with_model.push_str(&format!(
            "\n[model_providers.qwitch]\nname = \"Qwitch Multi-Pool Gateway\"\nbase_url = \"{}/v1\"\nwire_api = \"responses\"\nexperimental_bearer_token = \"{}\"\nhttp_headers = {{ \"x-openai-actor-authorization\" = \"qwitch\" }}\nrequires_openai_auth = true\nstream_idle_timeout_ms = 600000\n",
            ctx.base_url, ctx.token
        ));
        write_private_file_atomic(&paths.files[0], with_model.as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        _options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let cfg = paths.files.first().ok_or("ERR_CODEX_CONFIG_PATH_MISSING")?;
        let raw = std::fs::read_to_string(cfg).unwrap_or_default();
        if !raw.contains("[model_providers.qwitch]") {
            return Err("ERR_CODEX_PROVIDER_BLOCK_MISSING".into());
        }
        if !raw.lines().any(|l| {
            let t = l.trim();
            t == "wire_api = \"responses\"" || t == "wire_api = \"chat\""
        }) {
            return Err("ERR_CODEX_WIRE_API_INVALID".into());
        }
        if !raw.contains("model_provider = \"qwitch\"") {
            return Err("ERR_CODEX_MODEL_PROVIDER_NOT_QWITCH".into());
        }
        if let Some(catalog) = paths.files.get(1) {
            if catalog.exists() {
                let doc = super::common::read_json_for_check(catalog)?;
                let empty = match doc.get("models").and_then(Value::as_array) {
                    Some(arr) => arr.is_empty(),
                    None => true,
                };
                if empty {
                    return Err("ERR_CODEX_MODELS_EMPTY".into());
                }
            }
        }
        Ok(())
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        remove_qwitch_from_codex(paths)
    }

    fn restore_stashed(
        &self,
        p: &Path,
        original_existed: bool,
        original_content: Option<&[u8]>,
    ) -> Result<bool, String> {
        if p.file_name().and_then(|s| s.to_str()) != Some("config.toml") {
            return Ok(false);
        }
        let Ok(curr) = std::fs::read_to_string(p) else {
            return Ok(false);
        };
        // Codex 解绑保留 [model_providers.qwitch] 表，防止加载历史线程失败
        let mut restored = String::new();
        if original_existed {
            if let Some(orig_bytes) = original_content {
                restored = String::from_utf8_lossy(orig_bytes).to_string();
            }
        } else {
            for line in curr.lines() {
                let t = line.trim();
                if !t.starts_with("model_provider = \"qwitch\"")
                    && !t.starts_with("model = ")
                    && !t.starts_with("model=")
                    && !t.starts_with("model_catalog_json =")
                    && !t.starts_with("model_catalog_json=")
                {
                    restored.push_str(line);
                    restored.push('\n');
                }
            }
        }
        if !restored.contains("[model_providers.qwitch]") {
            if let Some(block) = extract_toml_section_block(&curr, "[model_providers.qwitch]") {
                if !restored.is_empty() && !restored.ends_with('\n') {
                    restored.push('\n');
                }
                restored.push('\n');
                restored.push_str(&block);
            }
        }
        write_private_file_atomic(p, restored.as_bytes()).map_err(|e| e.to_string())?;
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &["/Applications/ChatGPT.app/", "/Applications/Codex.app/"]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["Codex.exe", "ChatGPT.exe"]
    }

    fn requires_restart_on_gateway_change(&self) -> bool {
        true
    }

    fn restart_on_apply(&self) -> bool {
        true
    }

    fn restart_hint(&self) -> &'static str {
        "ERR_CODEX_RESTART_REQUIRED"
    }

    fn proxy_warning(&self, global_proxy: bool) -> Option<String> {
        if global_proxy {
            Some("ERR_CODEX_PROXY_HINT".into())
        } else {
            None
        }
    }

    fn restart_process(&self, _options: &AgentBindingOptions) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            // 先杀掉后台 app-server，再真正重启 GPT/Codex 桌面应用（退出→重开）
            let _ = run_bounded(
                cmd_with(std::process::Command::new("pkill"), |c| {
                    c.args(["-f", "codex.*app-server"])
                }),
                5,
            );
            restart_codex_desktop_app();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let mut pkill = std::process::Command::new("pkill");
            pkill.args(["-f", "codex.*app-server"]);
            let _ =
                crate::platform::run_command_with_timeout(pkill, std::time::Duration::from_secs(5));
        }
        #[cfg(target_os = "windows")]
        {
            if let Err(err) =
                super::common::restart_windows_app(self.agent(), self.running_exe_names(), false)
            {
                if !has_cli_binary_on_path("codex") {
                    return Err(err);
                }
            }
        }
        Ok(())
    }
}

impl IngressPlugin for CodexDesktopPlugin {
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
        Ok("codex_desktop".into())
    }
}
