use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::adapter::write_private_file_atomic;
use crate::domain::{AgentBindingOptions, AgentExposedModel, TargetAgentId, WireProtocolKind};

use super::common::{
    has_port_ref, home_dir, parse_jsonc_lenient, remove_qwitch_from_opencode_like,
    verify_opencode_like_provider, AgentPaths, BuiltinAgentLogic, WriteCtx,
};
use super::opencode::{
    clear_opencode_qwitch_providers, opencode_model_ref, opencode_qwitch_providers,
};
use super::IngressPlugin;

#[cfg(target_os = "macos")]
use super::common::restart_macos_app;

pub struct MimoPlugin;

#[allow(clippy::too_many_arguments)]
fn write_opencode_like_provider(
    path: &Path,
    base_url: &str,
    token: &str,
    exposed: &[AgentExposedModel],
    default_wire: &str,
    v1: bool,
) -> Result<(), String> {
    let mut doc: Value = match std::fs::read_to_string(path) {
        Ok(s) if !s.trim().is_empty() => parse_jsonc_lenient(&s)?,
        _ => json!({}),
    };
    if let Some(obj) = doc.as_object_mut() {
        obj.insert(
            "model".into(),
            Value::String(opencode_model_ref(exposed, default_wire)),
        );
        // 与 OpenCode 一致：按厂商拆 provider，并先清掉上一轮写入（含旧单 provider 形状）。
        clear_opencode_qwitch_providers(obj);
        let section = if v1 { "provider" } else { "providers" };
        let providers = opencode_qwitch_providers(exposed, base_url, token, v1);
        let pm = obj.entry(section).or_insert_with(|| json!({}));
        if let Some(pm) = pm.as_object_mut() {
            for (id, entry) in providers {
                pm.insert(id, entry);
            }
        }
    }
    write_private_file_atomic(
        path,
        serde_json::to_string_pretty(&doc)
            .map_err(|e| e.to_string())?
            .as_bytes(),
    )
    .map_err(|e| e.to_string())
}

impl BuiltinAgentLogic for MimoPlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::Mimo
    }

    fn display_name(&self) -> &'static str {
        "MiMo Code"
    }

    fn subtitle(&self) -> &'static str {
        "小米 MiMo / MiMo Code · OpenCode 兼容 provider，直连本地网关"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::OpenaiChat
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions {
            opencode_schema_version: Some("v1".into()),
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
            base.join("mimocode")
        } else if let Ok(custom) = std::env::var("MIMOCODE_CONFIG_DIR") {
            PathBuf::from(custom)
        } else {
            home.join(".config/mimocode")
        };
        let cfg_file = ["mimocode.jsonc", "mimocode.json", "config.json"]
            .iter()
            .map(|n| dir.join(n))
            .find(|p| p.exists())
            .unwrap_or_else(|| dir.join("mimocode.jsonc"));
        let installed = base_dir_override.is_some() || dir.exists();
        AgentPaths {
            primary_display: "~/.config/mimocode/mimocode.jsonc".into(),
            files: vec![cfg_file],
            installed,
            version: "MiMo Code".into(),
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
        let mut providers = serde_json::Map::new();
        for (id, entry) in opencode_qwitch_providers(exposed, base_url, token, true) {
            providers.insert(id, entry);
        }
        let mut doc = serde_json::Map::new();
        doc.insert(
            "model".into(),
            Value::String(opencode_model_ref(exposed, default_wire)),
        );
        doc.insert("provider".into(), Value::Object(providers));
        let after_json = Value::Object(doc);
        (
            "// ~/.config/mimocode/mimocode.jsonc".to_string(),
            format!(
                "// ~/.config/mimocode/mimocode.jsonc\n{}",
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
        let content = std::fs::read_to_string(&paths.files[0]).unwrap_or_default();
        // 按厂商拆分组后 provider id 是 `qwitch-<vendor>`，不能再匹配带引号的 `"qwitch"`。
        if !content.contains("\"qwitch") || !has_port_ref(&content, port) {
            return Some("ERR_MIMO_CONFIG_DRIFT".into());
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        let v1 = ctx.options.opencode_schema_version.as_deref() != Some("v2");
        write_opencode_like_provider(
            &paths.files[0],
            ctx.base_url,
            ctx.token,
            ctx.exposed,
            ctx.default_wire,
            v1,
        )
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let path = paths.files.first().ok_or("ERR_MIMO_CONFIG_PATH_MISSING")?;
        let doc = super::common::read_jsonc_for_check(path)?;
        let legacy = options.opencode_schema_version.as_deref() != Some("v2");
        verify_opencode_like_provider(&doc, legacy, "MiMo", path)
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        remove_qwitch_from_opencode_like(&paths.files[0])
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &["/Applications/Xiaomi MiMo.app/"]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["Xiaomi MiMo.exe"]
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
            restart_macos_app(
                "Xiaomi MiMo",
                "com.xiaomi.mimo.desktop",
                "/Applications/Xiaomi MiMo.app/",
            );
        }
        #[cfg(target_os = "windows")]
        {
            super::common::restart_windows_app(self.agent(), self.running_exe_names(), false)?;
        }
        Ok(())
    }
}

impl IngressPlugin for MimoPlugin {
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
