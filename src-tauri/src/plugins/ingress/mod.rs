use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::domain::{AccountPool, AgentBinding, AgentBindingOptions, WireProtocolKind};
use crate::storage::QwitchDatabase;

pub(crate) mod claude_code;
pub(crate) mod claude_desktop;
pub(crate) mod codex_desktop;
pub(crate) mod common;
pub(crate) mod dsh;
pub(crate) mod hermes;
pub(crate) mod hermes_config;
pub(crate) mod mimo;
pub(crate) mod minimax_code;
pub(crate) mod opencode;
pub(crate) mod zcode;

#[derive(Debug, Clone)]
pub struct IngressDetectInfo {
    pub primary_display: String,
    pub files: Vec<PathBuf>,
    pub installed: bool,
    pub version: String,
}

#[allow(clippy::too_many_arguments)]
pub trait IngressPlugin: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn subtitle(&self) -> &str;
    fn protocol(&self) -> WireProtocolKind;
    fn default_options(&self) -> AgentBindingOptions;

    fn build_snippets(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String);

    fn is_running_in_snapshot(&self, snapshot: &str) -> bool;
    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32>;

    /// 把已存储的绑定渲染成给前端的 DTO（不写盘）。
    ///
    /// 内置与声明式入口各自复用既有 DTO 构建逻辑，列表因此可以完全由注册表驱动。
    fn binding_dto(
        &self,
        stored: &crate::storage::pools::StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> AgentBinding;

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
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String>;

    fn clear_wiring(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        mode: &str,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String>;

    fn unbind_and_restore(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String>;

    fn restart_client(&self, options: &AgentBindingOptions) -> Result<String, String>;
}

/// 是否为内置入口插件 ID（以 `create_builtin_ingress_plugins()` 为唯一来源）。
pub fn is_builtin_ingress_id(agent_id: &str) -> bool {
    static IDS: std::sync::OnceLock<std::collections::HashSet<String>> = std::sync::OnceLock::new();
    IDS.get_or_init(|| create_builtin_ingress_plugins().into_keys().collect())
        .contains(agent_id)
}

pub fn create_builtin_ingress_plugins() -> HashMap<String, Arc<dyn IngressPlugin>> {
    let plugins: Vec<Arc<dyn IngressPlugin>> = vec![
        Arc::new(claude_code::ClaudeCodePlugin),
        Arc::new(claude_desktop::ClaudeDesktopPlugin),
        Arc::new(codex_desktop::CodexDesktopPlugin),
        Arc::new(dsh::DshPlugin),
        Arc::new(opencode::OpencodePlugin),
        Arc::new(mimo::MimoPlugin),
        Arc::new(minimax_code::MiniMaxCodePlugin),
        Arc::new(zcode::ZcodePlugin),
        Arc::new(hermes::HermesPlugin),
    ];
    plugins
        .into_iter()
        .map(|plugin| (plugin.id().to_string(), plugin))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::TargetAgentId;

    #[test]
    fn registers_all_builtin_ingress_plugins() {
        let map = create_builtin_ingress_plugins();
        for id in [
            "claude_code",
            "codex_desktop",
            "claude_desktop",
            "dsh",
            "opencode",
            "mimo",
            "minimax_code",
            "zcode",
            "hermes",
        ] {
            assert!(map.contains_key(id), "missing builtin ingress plugin {id}");
            assert_eq!(map[id].id(), id);
        }
    }

    #[test]
    fn builtin_plugin_ids_match_target_agent_ids() {
        let map = create_builtin_ingress_plugins();
        assert_eq!(map.len(), TargetAgentId::all().len() + 2);
        for id in TargetAgentId::all() {
            assert!(map.contains_key(id.as_str()));
        }
        assert!(map.contains_key("claude_code"));
        assert!(map.contains_key("minimax_code"));
        assert!(is_builtin_ingress_id("claude_code"));
        assert!(is_builtin_ingress_id("minimax_code"));
        assert!(is_builtin_ingress_id("opencode"));
        assert!(!is_builtin_ingress_id("qoder_ingress"));
    }
}
