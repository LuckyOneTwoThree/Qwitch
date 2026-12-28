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
pub(crate) mod paths;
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

    /// 与 [`Self::binding_dto`] 相同，但允许调用方复用已采集的进程快照，
    /// 避免在批量列出绑定时为每个插件重复 spawn `pgrep` / `tasklist`。
    fn binding_dto_with_snapshot(
        &self,
        stored: &crate::storage::pools::StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
        _running_snapshot: Option<&str>,
    ) -> AgentBinding {
        self.binding_dto(
            stored,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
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
        Arc::new(common::BuiltinIngress(claude_desktop::ClaudeDesktopPlugin)),
        Arc::new(common::BuiltinIngress(codex_desktop::CodexDesktopPlugin)),
        Arc::new(common::BuiltinIngress(dsh::DshPlugin)),
        Arc::new(common::BuiltinIngress(opencode::OpencodePlugin)),
        Arc::new(common::BuiltinIngress(mimo::MimoPlugin)),
        Arc::new(minimax_code::MiniMaxCodePlugin),
        Arc::new(common::BuiltinIngress(zcode::ZcodePlugin)),
        Arc::new(common::BuiltinIngress(hermes::HermesPlugin)),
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
        // 内置入口插件清单与 `TargetAgentId` 封闭枚举的差异必须「显式列名」，
        // 而不是用 `len() + 2` 这种算术把差异糊掉（新增入口时无从察觉）。
        const BUILTIN_INGRESS_NOT_IN_TARGET_ENUM: [&str; 2] = ["claude_code", "minimax_code"];

        let map = create_builtin_ingress_plugins();
        let mut expected: std::collections::HashSet<String> = TargetAgentId::all()
            .into_iter()
            .map(|a| a.as_str().to_string())
            .collect();
        for id in BUILTIN_INGRESS_NOT_IN_TARGET_ENUM {
            assert!(
                expected.insert(id.to_string()),
                "{id} 已存在于 TargetAgentId，需从差异清单移除"
            );
        }
        let actual: std::collections::HashSet<String> = map.keys().cloned().collect();
        assert_eq!(actual, expected);
        for id in BUILTIN_INGRESS_NOT_IN_TARGET_ENUM {
            assert!(map.contains_key(id));
            assert!(is_builtin_ingress_id(id));
        }
        for id in TargetAgentId::all() {
            assert!(map.contains_key(id.as_str()));
        }
        assert!(is_builtin_ingress_id("opencode"));
        assert!(!is_builtin_ingress_id("qoder_ingress"));
    }
}
