use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::adapter::write_private_file_atomic;
use crate::domain::{AgentBindingOptions, AgentExposedModel, TargetAgentId, WireProtocolKind};

use super::common::{
    client_reasoning_levels, effective_agent_limits, has_port_ref, home_dir, parse_jsonc_lenient,
    remove_qwitch_from_opencode_like, verify_opencode_like_provider, AgentPaths, BuiltinAgentLogic,
    WriteCtx,
};
use super::IngressPlugin;

pub struct OpencodePlugin;

/// OpenCode 的 provider 配置形状在 2.x 换代过一次：
/// - 1.x：`provider.<id>.{npm, options}`（2.x 起标记 deprecated，但仍被兼容读取）
/// - 2.x：`providers.<id>.{package, settings}`（1.x 完全不认，写了会被静默忽略）
///
/// 因此不能只依赖用户手选项：未显式指定时按探测到的 CLI 版本推断，避免把 2.x 形状写进 1.x
/// 安装（provider 不出现、模型选不到，且没有任何报错），反之亦然。
pub(crate) fn opencode_uses_legacy_provider_section(
    explicit: Option<&str>,
    detected_version: &str,
) -> bool {
    match explicit {
        Some("v1") => return true,
        Some("v2") => return false,
        _ => {}
    }
    match opencode_major_version(detected_version) {
        Some(major) => major < 2,
        // 版本拿不到（CLI 未安装/输出异常）时按当前主线 2.x 处理
        None => false,
    }
}

/// 从 `opencode --version` 输出里取主版本号（容忍 `v` 前缀、`2.x` 这类占位值）
fn opencode_major_version(version: &str) -> Option<u32> {
    let digits: String = version
        .trim()
        .trim_start_matches('v')
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

/// OpenCode v2 的模型变体：客户端可在模型选择器里切换，`body` 会合并进请求体。
pub(crate) fn opencode_reasoning_variants(m: &AgentExposedModel) -> Option<Value> {
    let levels = client_reasoning_levels(m);
    if levels.is_empty() {
        return None;
    }
    Some(Value::Array(
        levels
            .iter()
            .map(|level| json!({ "id": level, "body": { "reasoning_effort": level } }))
            .collect(),
    ))
}

impl BuiltinAgentLogic for OpencodePlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::Opencode
    }

    fn display_name(&self) -> &'static str {
        "OpenCode"
    }

    fn subtitle(&self) -> &'static str {
        "CLI / TUI / OpenChamber 编码代理 · 支持多号池同列切换"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::OpenaiChat
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions {
            opencode_schema_version: Some("v2".into()),
            ..Default::default()
        }
    }

    fn resolve_paths(
        &self,
        _options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths {
        let home = home_dir();
        let dir = if let Some(base) = base_dir_override {
            base.join("opencode")
        } else if let Ok(custom) = std::env::var("OPENCODE_CONFIG_DIR") {
            PathBuf::from(custom)
        } else {
            home.join(".config/opencode")
        };
        let cfg_file = ["opencode.jsonc", "opencode.json", "config.json"]
            .iter()
            .map(|name| dir.join(name))
            .find(|p| p.exists())
            .unwrap_or_else(|| dir.join("opencode.jsonc"));
        let mut version_cmd = Command::new("opencode");
        version_cmd.arg("--version");
        crate::platform::hide_console_std(&mut version_cmd);
        let version = crate::platform::run_command_with_timeout(
            version_cmd,
            std::time::Duration::from_secs(5),
        )
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "2.x".into());
        let installed = base_dir_override.is_some() || dir.exists();
        AgentPaths {
            primary_display: "~/.config/opencode/opencode.jsonc".into(),
            files: vec![cfg_file],
            installed,
            version,
        }
    }

    fn build_snippets(
        &self,
        exposed: &[AgentExposedModel],
        default_wire: &str,
        base_url: &str,
        token: &str,
        options: &AgentBindingOptions,
        _is_drifted: bool,
    ) -> (String, String) {
        let schema_v1 = options.opencode_schema_version.as_deref() == Some("v1");
        let before =
            "// ~/.config/opencode/opencode.jsonc\n{\n  \"model\": \"deepseek/deepseek-chat\"\n}"
                .to_string();
        let after_json = if schema_v1 {
            let mut map = serde_json::Map::new();
            for m in exposed {
                let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                map.insert(
                    m.wire_model_id.clone(),
                    json!({
                        "name": m.display_name,
                        "limit": { "context": ctx, "output": out },
                        "modalities": { "input": ["text", "image"], "output": ["text"] },
                        "tool_call": true
                    }),
                );
            }
            json!({
                "model": format!("qwitch/{default_wire}"),
                "provider": {
                    "qwitch": {
                        "npm": "@ai-sdk/openai-compatible",
                        "name": "Qwitch 号池网关",
                        "options": {
                            "baseURL": format!("{base_url}/v1"),
                            "apiKey": token
                        },
                        "models": map
                    }
                }
            })
        } else {
            let mut map = serde_json::Map::new();
            for m in exposed {
                let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
                map.insert(
                    m.wire_model_id.clone(),
                    json!({
                        "name": m.display_name,
                        "capabilities": {
                            "tools": true,
                            "input": ["text", "image"],
                            "output": ["text"]
                        },
                        "limit": { "context": ctx, "output": out }
                    }),
                );
            }
            json!({
                "model": format!("qwitch/{default_wire}"),
                "providers": {
                    "qwitch": {
                        "name": "Qwitch 号池网关",
                        "package": "aisdk:@ai-sdk/openai-compatible",
                        "settings": {
                            "baseURL": format!("{base_url}/v1"),
                            "apiKey": token
                        },
                        "models": map
                    }
                }
            })
        };
        let after = format!(
            "// ~/.config/opencode/opencode.jsonc\n{}",
            serde_json::to_string_pretty(&after_json).unwrap_or_default()
        );
        (before, after)
    }

    fn check_drift(
        &self,
        mounted_pool_ids: &[String],
        paths: &AgentPaths,
        port: u16,
        options: &AgentBindingOptions,
    ) -> Option<String> {
        if mounted_pool_ids.is_empty() {
            return None;
        }
        let content = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
        // 与写入路径保持一致：options 未显式指定版本时按探测到的客户端版本回退。
        let wants_v1 = opencode_uses_legacy_provider_section(
            options.opencode_schema_version.as_deref(),
            &paths.version,
        );
        let has_key = if wants_v1 {
            content.contains("\"provider\"")
        } else {
            content.contains("\"providers\"")
        };
        if !has_key || !content.contains("\"qwitch\"") || !has_port_ref(&content, port) {
            return Some("ERR_OPENCODE_CONFIG_DRIFT".into());
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        let mut doc: Value = match std::fs::read_to_string(&paths.files[0]) {
            Ok(s) if !s.trim().is_empty() => parse_jsonc_lenient(&s)?,
            _ => json!({}),
        };
        let is_v1 = opencode_uses_legacy_provider_section(
            ctx.options.opencode_schema_version.as_deref(),
            &paths.version,
        );
        if let Some(obj) = doc.as_object_mut() {
            obj.insert(
                "model".into(),
                Value::String(format!("qwitch/{}", ctx.default_wire)),
            );
            if is_v1 {
                if let Some(pm) = obj.get_mut("providers").and_then(Value::as_object_mut) {
                    pm.remove("qwitch");
                }
                let mut models_map = serde_json::Map::new();
                for m in ctx.exposed {
                    let (ctx_win, out) = effective_agent_limits(m, 200_000, 64_000);
                    models_map.insert(
                        m.wire_model_id.clone(),
                        json!({
                            "name": m.display_name,
                            "limit": { "context": ctx_win, "output": out },
                            "modalities": { "input": ["text", "image"], "output": ["text"] },
                            "tool_call": true
                        }),
                    );
                }
                let provider_map = obj
                    .entry("provider")
                    .or_insert_with(|| json!({}))
                    .as_object_mut();
                if let Some(pm) = provider_map {
                    pm.insert(
                        "qwitch".into(),
                        json!({
                            "npm": "@ai-sdk/openai-compatible",
                            "name": "Qwitch 号池网关",
                            "options": {
                                "baseURL": format!("{}/v1", ctx.base_url),
                                "apiKey": ctx.token
                            },
                            "models": models_map
                        }),
                    );
                }
            } else {
                if let Some(pm) = obj.get_mut("provider").and_then(Value::as_object_mut) {
                    pm.remove("qwitch");
                }
                let mut models_map = serde_json::Map::new();
                for m in ctx.exposed {
                    let (ctx_win, out) = effective_agent_limits(m, 200_000, 64_000);
                    let mut entry = json!({
                        "name": m.display_name,
                        "capabilities": {
                            "tools": true,
                            "input": ["text", "image"],
                            "output": ["text"]
                        },
                        "limit": { "context": ctx_win, "output": out }
                    });
                    if let Some(variants) = opencode_reasoning_variants(m) {
                        entry["variants"] = variants;
                    }
                    models_map.insert(m.wire_model_id.clone(), entry);
                }
                let providers_map = obj
                    .entry("providers")
                    .or_insert_with(|| json!({}))
                    .as_object_mut();
                if let Some(pm) = providers_map {
                    pm.insert(
                        "qwitch".into(),
                        json!({
                            "name": "Qwitch 号池网关",
                            "package": "aisdk:@ai-sdk/openai-compatible",
                            "settings": {
                                "baseURL": format!("{}/v1", ctx.base_url),
                                "apiKey": ctx.token
                            },
                            "models": models_map
                        }),
                    );
                }
            }
        }
        write_private_file_atomic(
            &paths.files[0],
            serde_json::to_string_pretty(&doc)
                .map_err(|e| e.to_string())?
                .as_bytes(),
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let path = paths
            .files
            .first()
            .ok_or("ERR_OPENCODE_CONFIG_PATH_MISSING")?;
        let doc = super::common::read_jsonc_for_check(path)?;
        let legacy = opencode_uses_legacy_provider_section(
            options.opencode_schema_version.as_deref(),
            &paths.version,
        );
        verify_opencode_like_provider(&doc, legacy, "OpenCode", path)
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        remove_qwitch_from_opencode_like(&paths.files[0])
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &["/opencode"]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["opencode.exe"]
    }

    fn requires_restart_on_gateway_change(&self) -> bool {
        false
    }

    fn restart_on_apply(&self) -> bool {
        false
    }

    fn restart_process(&self, _options: &AgentBindingOptions) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            super::common::restart_windows_app(self.agent(), self.running_exe_names(), false)?;
        }
        Ok(())
    }
}

impl IngressPlugin for OpencodePlugin {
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
