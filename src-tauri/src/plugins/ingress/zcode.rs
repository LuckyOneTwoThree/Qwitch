use serde_json::{json, Value};
use std::path::Path;

use crate::adapter::write_private_file_atomic;
use crate::domain::{AgentBindingOptions, AgentExposedModel, TargetAgentId, WireProtocolKind};

use super::common::{
    client_reasoning_levels, effective_agent_limits, exposed_model_supports_vision, has_port_ref,
    home_dir, AgentPaths, BuiltinAgentLogic, WriteCtx,
};
use super::IngressPlugin;

#[cfg(target_os = "macos")]
use super::common::restart_macos_app;

pub struct ZcodePlugin;

fn write_zcode_provider(
    config_path: &Path,
    rules_path: &Path,
    base_url: &str,
    token: &str,
    exposed: &[AgentExposedModel],
) -> Result<(), String> {
    // ZCode config.json：OpenCode 形状的 provider，kind=anthropic，baseURL 根地址
    let mut doc: Value = match std::fs::read_to_string(config_path) {
        Ok(s) if !s.trim().is_empty() => {
            serde_json::from_str(&s).map_err(|e| format!("ERR_ZCODE_CONFIG_PARSE_FAILED|{e}"))?
        }
        _ => json!({}),
    };
    let mut models = serde_json::Map::new();
    for m in exposed {
        let (ctx, out) = effective_agent_limits(m, 200_000, 64_000);
        let input_modalities = if exposed_model_supports_vision(m) {
            json!(["text", "image"])
        } else {
            json!(["text"])
        };
        models.insert(
            m.wire_model_id.clone(),
            json!({"name": m.display_name, "limit": {"context": ctx, "output": out}, "modalities": {"input": input_modalities, "output": ["text"]}}),
        );
    }
    if let Some(obj) = doc.as_object_mut() {
        let provider = obj
            .entry("provider")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(provider) = provider {
            provider.insert(
                "qwitch".into(),
                json!({"name": "Qwitch 号池网关", "kind": "anthropic", "options": {"apiKey": token, "baseURL": base_url}, "enabled": true, "source": "custom", "models": models}),
            );
        }
    }
    write_private_file_atomic(
        config_path,
        serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())?;

    // ZCode 3.14+ provider_config.json：rules 形式
    let mut rules: Value = match std::fs::read_to_string(rules_path) {
        Ok(s) if !s.trim().is_empty() => {
            serde_json::from_str(&s).map_err(|e| format!("ERR_ZCODE_RULES_PARSE_FAILED|{e}"))?
        }
        _ => json!({"schemaVersion": 1, "config": {}}),
    };
    let ids: Vec<Value> = exposed
        .iter()
        .map(|m| Value::String(m.wire_model_id.clone()))
        .collect();
    if let Some(root) = rules.as_object_mut() {
        root.entry("schemaVersion").or_insert_with(|| json!(1));
        let cfg = root
            .entry("config")
            .or_insert_with(|| json!({}))
            .as_object_mut();
        if let Some(cfg) = cfg {
            let pcr = cfg
                .entry("providerConfigRules")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(pcr) = pcr {
                let arr = pcr
                    .entry("providerRules")
                    .or_insert_with(|| json!([]))
                    .as_array_mut();
                if let Some(arr) = arr {
                    arr.retain(|v| v.get("providerId").and_then(Value::as_str) != Some("qwitch"));
                    arr.push(json!({
                        "providerId": "qwitch",
                        "providerName": "Qwitch 号池网关",
                        "enabled": true,
                        "config": {
                            "group": "standard-personal",
                            "access": {"type": "api-key", "apiKey": token},
                            "api": {"type": "anthropic-messages", "baseUrl": base_url},
                            "personalModelIds": ids.clone(),
                            "modelOrder": ids
                        }
                    }));
                }
            }
            let mcr = cfg
                .entry("modelConfigRules")
                .or_insert_with(|| json!({}))
                .as_object_mut();
            if let Some(mcr) = mcr {
                let arr = mcr
                    .entry("providerModelRules")
                    .or_insert_with(|| json!([]))
                    .as_array_mut();
                if let Some(arr) = arr {
                    arr.retain(|v| v.get("providerId").and_then(Value::as_str) != Some("qwitch"));
                    for m in exposed {
                        let mut config = json!({"enabled": true});
                        let levels = client_reasoning_levels(m);
                        if !levels.is_empty() {
                            // ZCode 内置 modelApiRules 会把 reasoningLevel 映射为
                            // Anthropic thinking / output_config.effort，网关已支持解析。
                            config["optionSpecs"] = json!({"reasoningLevel": {"values": levels}});
                        }
                        arr.push(json!({
                            "providerId": "qwitch",
                            "modelId": m.wire_model_id.clone(),
                            "config": config
                        }));
                    }
                }
                mcr.entry("manualProviderModelRules")
                    .or_insert_with(|| json!([]));
            }
        }
    }
    write_private_file_atomic(
        rules_path,
        serde_json::to_string_pretty(&rules)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())
}

fn remove_qwitch_from_zcode(config_path: &Path, rules_path: &Path) -> Result<(), String> {
    if let Ok(raw) = std::fs::read_to_string(config_path) {
        if !raw.trim().is_empty() {
            if let Ok(mut doc) = serde_json::from_str::<Value>(&raw) {
                if let Some(pm) = doc.get_mut("provider").and_then(|v| v.as_object_mut()) {
                    pm.remove("qwitch");
                }
                write_private_file_atomic(
                    config_path,
                    serde_json::to_string_pretty(&doc)
                        .map_err(|e| e.to_string())?
                        .as_bytes(),
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    if let Ok(raw) = std::fs::read_to_string(rules_path) {
        if !raw.trim().is_empty() {
            if let Ok(mut rules) = serde_json::from_str::<Value>(&raw) {
                if let Some(cfg) = rules.get_mut("config").and_then(|v| v.as_object_mut()) {
                    if let Some(pcr) = cfg
                        .get_mut("providerConfigRules")
                        .and_then(|v| v.as_object_mut())
                    {
                        if let Some(arr) =
                            pcr.get_mut("providerRules").and_then(|v| v.as_array_mut())
                        {
                            arr.retain(|v| {
                                v.get("providerId").and_then(Value::as_str) != Some("qwitch")
                            });
                        }
                    }
                    if let Some(mcr) = cfg
                        .get_mut("modelConfigRules")
                        .and_then(|v| v.as_object_mut())
                    {
                        for key in ["providerModelRules", "manualProviderModelRules"] {
                            if let Some(arr) = mcr.get_mut(key).and_then(|v| v.as_array_mut()) {
                                arr.retain(|v| {
                                    v.get("providerId").and_then(Value::as_str) != Some("qwitch")
                                });
                            }
                        }
                    }
                }
                write_private_file_atomic(
                    rules_path,
                    serde_json::to_string_pretty(&rules)
                        .map_err(|e| e.to_string())?
                        .as_bytes(),
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

impl BuiltinAgentLogic for ZcodePlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::Zcode
    }

    fn display_name(&self) -> &'static str {
        "ZCode"
    }

    fn subtitle(&self) -> &'static str {
        "ZCode 桌面版 · Anthropic Messages 自定义 provider"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::AnthropicMessages
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions::default()
    }

    fn resolve_paths(
        &self,
        _options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths {
        let home = home_dir();
        let dir = if let Some(base) = base_dir_override {
            base.join("zcode")
        } else {
            home.join(".zcode")
        };
        let installed = base_dir_override.is_some() || dir.exists();
        AgentPaths {
            primary_display: "~/.zcode/v2/config.json".into(),
            files: vec![
                dir.join("v2/config.json"),
                dir.join("v2/provider_config.json"),
            ],
            installed,
            version: "ZCode".into(),
        }
    }

    fn build_snippets(
        &self,
        _exposed: &[AgentExposedModel],
        _default_wire: &str,
        base_url: &str,
        token: &str,
        _options: &AgentBindingOptions,
        _is_drifted: bool,
    ) -> (String, String) {
        let after_json = json!({
            "provider": {"qwitch": {"name": "Qwitch 号池网关", "kind": "anthropic", "options": {"apiKey": token, "baseURL": base_url}, "enabled": true, "source": "custom"}}
        });
        (
            "// ~/.zcode/v2/config.json".to_string(),
            format!(
                "// ~/.zcode/v2/config.json\n{}",
                serde_json::to_string_pretty(&after_json).unwrap_or_default()
            ),
        )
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
        let cfg = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
        let rules = paths
            .files
            .get(1)
            .map(|p| std::fs::read_to_string(p).unwrap_or_default())
            .unwrap_or_default();
        let cfg_ok = cfg.contains("qwitch") && has_port_ref(&cfg, port);
        let rules_ok = rules.contains("qwitch") && has_port_ref(&rules, port);
        if !cfg_ok || (!rules.trim().is_empty() && !rules_ok) {
            return Some("ERR_ZCODE_CONFIG_DRIFT".into());
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        let rules_path = paths
            .files
            .get(1)
            .cloned()
            .unwrap_or_else(|| paths.files[0].with_file_name("provider_config.json"));
        write_zcode_provider(
            &paths.files[0],
            &rules_path,
            ctx.base_url,
            ctx.token,
            ctx.exposed,
        )
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        _options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let cfg = paths.files.first().ok_or("ERR_ZCODE_CONFIG_PATH_MISSING")?;
        if cfg.exists() {
            let doc = super::common::read_json_for_check(cfg)?;
            let entry = doc
                .get("provider")
                .and_then(|v| v.get("qwitch"))
                .ok_or("ERR_ZCODE_PROVIDER_MISSING")?;
            match entry.get("kind").and_then(Value::as_str) {
                Some("anthropic") | Some("openai") | Some("openai-compatible") => {}
                other => return Err(format!("ERR_ZCODE_KIND_INVALID|{other:?}")),
            }
        }
        if let Some(rules) = paths.files.get(1) {
            if rules.exists() {
                let doc = super::common::read_json_for_check(rules)?;
                if doc.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
                    return Err("ERR_ZCODE_SCHEMA_VERSION_INVALID".into());
                }
            }
        }
        Ok(())
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        let rules = paths
            .files
            .get(1)
            .cloned()
            .unwrap_or_else(|| paths.files[0].with_file_name("provider_config.json"));
        remove_qwitch_from_zcode(&paths.files[0], &rules)
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &["/Applications/ZCode.app/"]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["ZCode.exe"]
    }

    fn requires_restart_on_gateway_change(&self) -> bool {
        true
    }

    fn restart_on_apply(&self) -> bool {
        true
    }

    fn restart_process(&self, _options: &AgentBindingOptions) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            restart_macos_app("ZCode", "dev.zcode.app", "/Applications/ZCode.app/");
        }
        #[cfg(target_os = "windows")]
        {
            super::common::restart_windows_app(self.agent(), self.running_exe_names(), false)?;
        }
        Ok(())
    }
}

impl IngressPlugin for ZcodePlugin {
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
