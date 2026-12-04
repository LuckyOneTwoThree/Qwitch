//! 插件注册表的原子只读快照（Phase 0）。
//!
//! 现状是 `registry.rs` 里四张 `GLOBAL_*` 静态表依次写入，读侧可能观察到
//! 「新 profile + 旧 transport」的混合状态。本模块先引入单一快照类型与
//! 发布/读取 API，但**不接管现有生产路径**；Phase 1 再逐步把调用方切过来。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::adapter::ToolAdapter;
use crate::domain::CredentialEnvelope;

use super::egress::EgressTransport;
use super::ingress::IngressPlugin;
use super::manifest::EgressProfile;
use super::registry::{PluginRecord, PluginRegistry};

/// 外部插件 `models.discover` 返回的一条模型记录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredModel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_id: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
}

/// 模型目录探测能力（Phase 1 接入 `storage/model_discovery.rs`）。
#[async_trait]
pub trait ModelDiscoverer: Send + Sync {
    fn id(&self) -> &str;

    async fn discover_models(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Vec<DiscoveredModel>, String>;
}

/// 某一代插件注册表的不可变视图。
pub struct RegistrySnapshot {
    pub generation: u64,
    pub records: HashMap<String, PluginRecord>,
    pub egress_profiles: HashMap<String, EgressProfile>,
    pub egress_transports: HashMap<String, Arc<dyn EgressTransport>>,
    pub tool_adapters: HashMap<String, Arc<dyn ToolAdapter>>,
    pub model_discoverers: HashMap<String, Arc<dyn ModelDiscoverer>>,
    pub ingress_plugins: HashMap<String, Arc<dyn IngressPlugin>>,
    pub display_names: HashMap<String, String>,
    pub disabled: HashSet<String>,
}

impl RegistrySnapshot {
    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        !self.disabled.contains(plugin_id)
    }

    pub fn record(&self, plugin_id: &str) -> Option<&PluginRecord> {
        self.records.get(plugin_id)
    }
}

static GLOBAL_SNAPSHOT: RwLock<Option<Arc<RegistrySnapshot>>> = RwLock::new(None);
static GLOBAL_SNAPSHOT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// 从当前注册表构建并原子发布一份新快照，返回快照代次。
pub fn publish_registry_snapshot(registry: &PluginRegistry) -> u64 {
    let generation = GLOBAL_SNAPSHOT_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let snapshot = Arc::new(registry.build_snapshot(generation));
    let mut guard = GLOBAL_SNAPSHOT.write().unwrap_or_else(|e| e.into_inner());
    *guard = Some(snapshot);
    generation
}

pub fn global_registry_snapshot() -> Option<Arc<RegistrySnapshot>> {
    GLOBAL_SNAPSHOT
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Arc::clone)
}

pub fn global_tool_adapter(tool_id: &str) -> Option<Arc<dyn ToolAdapter>> {
    let snapshot = global_registry_snapshot()?;
    if !snapshot.is_enabled(tool_id) {
        return None;
    }
    snapshot.tool_adapters.get(tool_id).cloned()
}

/// 与 [`global_tool_adapter`] 相同，但不做停用过滤。
///
/// T1.3 迁移读路径时使用：旧 `AppState.adapters` 本身不过滤停用状态，
/// 账号层是否允许操作由上层能力校验决定，避免迁移改变既有行为。
pub fn global_tool_adapter_handle(tool_id: &str) -> Option<Arc<dyn ToolAdapter>> {
    global_registry_snapshot()?
        .tool_adapters
        .get(tool_id)
        .cloned()
}

/// 一次性取出当前全部适配器句柄，供批量任务/列表类命令使用。
///
/// 返回 `None` 表示快照尚未建立或没有任何适配器，调用方应回退到启动期的
/// legacy `AppState.adapters`；正常启动后快照一定包含全部内置与受信外部适配器。
pub fn global_tool_adapters() -> Option<Arc<HashMap<String, Arc<dyn ToolAdapter>>>> {
    let snapshot = global_registry_snapshot()?;
    if snapshot.tool_adapters.is_empty() {
        return None;
    }
    Some(Arc::new(snapshot.tool_adapters.clone()))
}

pub fn global_model_discoverer(tool_id: &str) -> Option<Arc<dyn ModelDiscoverer>> {
    let snapshot = global_registry_snapshot()?;
    if !snapshot.is_enabled(tool_id) {
        return None;
    }
    snapshot.model_discoverers.get(tool_id).cloned()
}

pub fn global_ingress_plugin(agent_id: &str) -> Option<Arc<dyn IngressPlugin>> {
    let snapshot = global_registry_snapshot()?;
    if !snapshot.is_enabled(agent_id) {
        return None;
    }
    snapshot.ingress_plugins.get(agent_id).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_exposes_builtin_egress_and_ingress() {
        let registry = PluginRegistry::new_with_builtins();
        let snapshot = registry.build_snapshot(1);

        assert_eq!(snapshot.generation, 1);
        assert_eq!(snapshot.records.len(), 13);
        for id in [
            "trae_cn",
            "workbuddy",
            "qoder_cn",
            "minimax_code_cn",
            "lobsterai",
            "doubaowork",
            "codearts",
        ] {
            assert!(snapshot.egress_profiles.contains_key(id), "missing {id}");
            assert!(snapshot.egress_transports.contains_key(id), "missing {id}");
        }
        for id in [
            "codex_desktop",
            "claude_desktop",
            "dsh",
            "opencode",
            "mimo",
            "zcode",
        ] {
            assert!(snapshot.ingress_plugins.contains_key(id), "missing {id}");
        }
        // Phase 0 尚未把 ToolAdapter/ModelDiscoverer 注入注册表。
        assert!(snapshot.tool_adapters.is_empty());
        assert!(snapshot.model_discoverers.is_empty());
    }

    #[test]
    fn publish_replaces_snapshot_and_tracks_disabled_plugins() {
        let mut registry = PluginRegistry::new_with_builtins();
        registry.set_enabled("trae_cn", false).expect("disable");

        let generation = publish_registry_snapshot(&registry);
        let snapshot = global_registry_snapshot().expect("snapshot");
        assert!(snapshot.generation >= generation);
        assert!(snapshot.disabled.contains("trae_cn"));
        assert!(!snapshot.is_enabled("trae_cn"));
        assert!(snapshot.is_enabled("workbuddy"));
        assert!(global_tool_adapter("trae_cn").is_none());
        assert!(global_model_discoverer("trae_cn").is_none());
    }
}
