//! 插件注册表的原子只读快照（Phase 0）。
//!
//! `registry.rs` 现在通过单一的 `GlobalRegistryView` 一次性发布 profile/transport/
//! disabled/display-name，读侧不会再看到「新 profile + 旧 transport」的混合状态。
//! 本模块保留带单调代次的不可变快照，承载 ToolAdapter / ModelDiscoverer /
//! IngressPlugin 等句柄，并继续作为高频读路径的权威来源。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::adapter::ToolAdapter;
use crate::domain::CredentialEnvelope;
use crate::providers::canonical_id;

use super::egress::EgressTransport;
use super::ingress::IngressPlugin;
use super::manifest::{EgressAccountCapabilities, EgressProfile, TokenSwitchPolicy};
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
        let canonical = canonical_id(plugin_id);
        self.records.contains_key(canonical)
            && !self.disabled.contains(canonical)
            && self.records.get(canonical).is_some_and(|r| r.added)
    }

    pub fn record(&self, plugin_id: &str) -> Option<&PluginRecord> {
        self.records.get(canonical_id(plugin_id))
    }

    /// 该内置 ID 当前是否由外部插件记录覆盖（**不**过滤停用态）。
    ///
    /// 用于确保用户停用「覆盖了内置 ID 的外部入口插件」时，不会静默回退并复活内置实现。
    pub fn has_external_override(&self, plugin_id: &str) -> bool {
        let plugin_id = canonical_id(plugin_id);
        self.records.get(plugin_id).is_some_and(|record| {
            record.overrides_builtin && record.source == super::manifest::PluginSource::External
        })
    }

    /// 该内置 ID 当前是否由已启用的外部插件覆盖。
    ///
    /// 覆盖安装后注册表记录属于外部插件，调用方不能再用内置实现短路，
    /// 否则列表展示与挂载/解绑操作会绕开用户实际安装的入口插件。
    pub fn is_external_override(&self, plugin_id: &str) -> bool {
        let plugin_id = canonical_id(plugin_id);
        self.records.get(plugin_id).is_some_and(|record| {
            record.overrides_builtin
                && record.source == super::manifest::PluginSource::External
                && self.is_enabled(plugin_id)
        })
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

/// 测试专用：替换全局快照并返回旧快照，供用例在结束时精确还原。
#[cfg(test)]
pub(crate) fn swap_global_snapshot(
    snapshot: Option<Arc<RegistrySnapshot>>,
) -> Option<Arc<RegistrySnapshot>> {
    let mut guard = GLOBAL_SNAPSHOT.write().unwrap_or_else(|e| e.into_inner());
    std::mem::replace(&mut *guard, snapshot)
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
    let tool_id = canonical_id(tool_id);
    if !snapshot.is_enabled(tool_id) {
        return None;
    }
    snapshot.tool_adapters.get(tool_id).cloned()
}

/// 与 [`global_tool_adapter`] 相同，但不做停用过滤。
///
/// 账号适配器查询不在这里过滤停用状态，是否允许操作由上层能力校验决定。
pub fn global_tool_adapter_handle(tool_id: &str) -> Option<Arc<dyn ToolAdapter>> {
    global_registry_snapshot()?
        .tool_adapters
        .get(canonical_id(tool_id))
        .cloned()
}

/// 一次性取出当前全部适配器句柄，供批量任务/列表类命令使用。
///
/// 返回 `None` 表示快照尚未建立或没有任何适配器；正常启动后快照一定包含
/// 全部内置与受信外部适配器。
pub fn global_tool_adapters() -> Option<Arc<HashMap<String, Arc<dyn ToolAdapter>>>> {
    let snapshot = global_registry_snapshot()?;
    if snapshot.tool_adapters.is_empty() {
        return None;
    }
    Some(Arc::new(snapshot.tool_adapters.clone()))
}

pub fn global_model_discoverer(tool_id: &str) -> Option<Arc<dyn ModelDiscoverer>> {
    let snapshot = global_registry_snapshot()?;
    let tool_id = canonical_id(tool_id);
    if !snapshot.is_enabled(tool_id) {
        return None;
    }
    snapshot.model_discoverers.get(tool_id).cloned()
}

pub fn global_ingress_plugin(agent_id: &str) -> Option<Arc<dyn IngressPlugin>> {
    let snapshot = global_registry_snapshot()?;
    // 与 is_enabled 保持一致地做 canonical 归一，避免别名查询绕过启用检查后取不到句柄。
    let agent_id = canonical_id(agent_id);
    if !snapshot.is_enabled(agent_id) {
        return None;
    }
    snapshot.ingress_plugins.get(agent_id).cloned()
}

/// 纯令牌凭据携带完整会话快照的 `extra` 键（码道切号依赖它还原本机会话）。
const SESSION_SNAPSHOT_EXTRA: &str = "session_snapshot_b64";

fn builtin_capabilities() -> &'static HashMap<String, EgressAccountCapabilities> {
    static BUILTIN: std::sync::OnceLock<HashMap<String, EgressAccountCapabilities>> =
        std::sync::OnceLock::new();
    BUILTIN.get_or_init(|| {
        super::registry::builtin_default_manifests()
            .into_iter()
            .filter_map(|manifest| {
                manifest
                    .egress_profile
                    .map(|profile| (manifest.id, profile.account_capabilities))
            })
            .collect()
    })
}

/// 取某工具声明的账号能力：优先当前注册表快照（含外部插件），
/// 测试或快照未建立时回退到内置清单。未知工具返回 `None`。
///
/// 已停用 / 未加入的插件不暴露能力声明：与 `GlobalRegistryView` 对停用的处理保持一致，
/// 避免停用插件的账号仍被当作具备切换/令牌能力。
fn declared_capabilities(tool_id: &str) -> Option<EgressAccountCapabilities> {
    let key = canonical_id(tool_id);
    if let Some(snapshot) = global_registry_snapshot() {
        // 快照的 `record()` 会做 canonical 归一，先精确查记录，再判断是否停用。
        let disabled = snapshot.disabled.contains(key) || snapshot.disabled.contains(tool_id);
        if disabled {
            return None;
        }
        if let Some(rec) = snapshot.record(key) {
            return rec
                .manifest
                .egress_profile
                .as_ref()
                .map(|profile| profile.account_capabilities.clone());
        }
    }
    builtin_capabilities().get(key).cloned()
}

/// 按 manifest 声明与凭据形态解析账号能力。
///
/// 未知插件（无 manifest）不再乐观兜底：`can_switch` 恒为 `false`，
/// `has_api_token` 只在凭据形态本身可判定时（Token / Cookies）为真。
pub fn resolve_account_capabilities(
    tool_id: &str,
    payload: &crate::domain::CredentialPayload,
) -> crate::domain::AccountCapabilities {
    resolve_account_capabilities_with(declared_capabilities(tool_id).as_ref(), payload)
}

fn resolve_account_capabilities_with(
    declared: Option<&EgressAccountCapabilities>,
    payload: &crate::domain::CredentialPayload,
) -> crate::domain::AccountCapabilities {
    use crate::domain::{AccountCapabilities, CredentialPayload};

    match payload {
        CredentialPayload::Token { extra, .. } => {
            let can_switch = match declared.map(|c| c.token_switch).unwrap_or_default() {
                TokenSwitchPolicy::Never => false,
                TokenSwitchPolicy::Always => true,
                TokenSwitchPolicy::RequiresSessionSnapshot => {
                    extra.contains_key(SESSION_SNAPSHOT_EXTRA)
                }
            };
            AccountCapabilities {
                has_local_snapshot: can_switch,
                can_switch,
                has_api_token: true,
            }
        }
        CredentialPayload::LocalSnapshot { files } => {
            let can_switch = declared.is_some_and(|c| c.supports_client_switch);
            let has_api_token = declared.is_some_and(|c| {
                c.local_snapshot_token_files
                    .iter()
                    .any(|file| files.contains_key(file))
            });
            AccountCapabilities {
                has_local_snapshot: true,
                can_switch,
                has_api_token,
            }
        }
        CredentialPayload::Cookies { .. } => AccountCapabilities {
            has_local_snapshot: false,
            can_switch: false,
            has_api_token: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_exposes_builtin_egress_and_ingress() {
        let registry = PluginRegistry::new_with_builtins();
        let snapshot = registry.build_snapshot(1);

        assert_eq!(snapshot.generation, 1);
        assert_eq!(snapshot.records.len(), 20);
        for id in [
            "trae_cn",
            "workbuddy",
            "workbuddy_ai",
            "qoder_cn",
            "minimax_code_cn",
            "lobsterai",
            "doubaowork",
            "codearts",
            "codex_sub",
            "github_copilot",
            "claude_sub",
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
            "hermes",
        ] {
            assert!(snapshot.ingress_plugins.contains_key(id), "missing {id}");
        }
        // Phase 0 尚未把 ToolAdapter/ModelDiscoverer 注入注册表。
        assert!(snapshot.tool_adapters.is_empty());
        assert!(snapshot.model_discoverers.is_empty());
    }

    #[test]
    fn legacy_tool_aliases_resolve_to_canonical_ids() {
        let mut registry = PluginRegistry::new_with_builtins();
        registry
            .set_enabled("trae_cn", false)
            .expect("disable trae");
        let snapshot = registry.build_snapshot(1);

        // 老库账号 tool_id 可能仍是 "trae"/"qoder"：停用与查表都必须按规范 ID 判定。
        assert!(!snapshot.is_enabled("trae"));
        assert!(!snapshot.is_enabled("trae_cn"));
        assert!(snapshot.is_enabled("qoder"));
        assert!(snapshot.record("trae").is_some());
        assert!(snapshot.record("qoder").is_some());
    }

    #[test]
    fn snapshot_egress_profiles_skip_disabled_plugins() {
        let mut registry = PluginRegistry::new_with_builtins();
        registry
            .set_enabled("trae_cn", false)
            .expect("disable trae");
        let snapshot = registry.build_snapshot(1);
        assert!(snapshot.disabled.contains("trae_cn"));
        assert!(!snapshot.egress_profiles.contains_key("trae_cn"));
        assert!(snapshot.egress_profiles.contains_key("workbuddy"));
    }

    #[test]
    fn publish_replaces_snapshot_and_tracks_disabled_plugins() {
        // 全局快照是进程级共享状态：只停用本用例新建的测试专用插件并走守卫发布，
        // 结束后还原，避免并行网关/引导测试读到「trae_cn 被停用」的临时状态。
        let mut registry = PluginRegistry::new_with_builtins();
        let mut manifest = crate::plugins::registry::builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        manifest.id = "snapshot_publish_test".into();
        manifest.transport = crate::plugins::manifest::PluginTransport::Declarative;
        registry
            .register_external(
                manifest,
                "h-snap-test".into(),
                std::path::PathBuf::from("/tmp"),
                true,
            )
            .expect("register test plugin");
        registry
            .set_enabled("snapshot_publish_test", false)
            .expect("disable test plugin");

        let before = global_registry_snapshot()
            .map(|snapshot| snapshot.generation)
            .unwrap_or(0);
        let _guard = crate::plugins::registry::GlobalRegistryTestGuard::lock_and_publish(&registry);
        let snapshot = global_registry_snapshot().expect("snapshot");
        assert!(snapshot.generation > before);
        assert!(snapshot.disabled.contains("snapshot_publish_test"));
        assert!(!snapshot.is_enabled("snapshot_publish_test"));
        assert!(snapshot.is_enabled("trae_cn"));
        assert!(snapshot.is_enabled("workbuddy"));
        assert!(global_tool_adapter("snapshot_publish_test").is_none());
        assert!(global_model_discoverer("snapshot_publish_test").is_none());
    }

    fn token_payload(extra: &[(&str, &str)]) -> crate::domain::CredentialPayload {
        use crate::domain::CredentialPayload;
        CredentialPayload::Token {
            access_token: "tok".into(),
            refresh_token: None,
            expires_at: None,
            extra: extra
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn snapshot_payload(files: &[&str]) -> crate::domain::CredentialPayload {
        use crate::domain::CredentialPayload;
        CredentialPayload::LocalSnapshot {
            files: files
                .iter()
                .map(|f| (f.to_string(), "x".to_string()))
                .collect(),
        }
    }

    /// T3.4 验收：未知插件 + LocalSnapshot 不得被误判为可切号/可查额。
    #[test]
    fn unknown_plugin_local_snapshot_is_not_misjudged() {
        let caps = resolve_account_capabilities(
            "unknown_external_plugin",
            &snapshot_payload(&["auth.v1.dat"]),
        );
        assert!(caps.has_local_snapshot);
        assert!(!caps.can_switch, "未知插件不得被判定为可切号");
        assert!(!caps.has_api_token, "未知插件不得被判定为可查额");
    }

    #[test]
    fn builtin_capabilities_follow_manifest_and_payload_shape() {
        // Trae：快照里的 decrypted_token 使查额可用，且支持本机切号。
        let trae = resolve_account_capabilities(
            "trae_cn",
            &snapshot_payload(&["auth.v1.dat", "decrypted_token.txt"]),
        );
        assert!(trae.has_local_snapshot && trae.can_switch && trae.has_api_token);

        // Qoder：快照可切号，但纯加密快照没有可查额令牌。
        let qoder = resolve_account_capabilities("qoder", &snapshot_payload(&["auth.v1.dat"]));
        assert!(qoder.has_local_snapshot && qoder.can_switch);
        assert!(!qoder.has_api_token);

        // 纯令牌：WorkBuddy / Codex Sub / Claude Sub 可写回，Qoder 不可写回。
        assert!(resolve_account_capabilities("workbuddy", &token_payload(&[])).can_switch);
        let codex_caps = resolve_account_capabilities("codex_sub", &token_payload(&[]));
        assert!(codex_caps.has_local_snapshot && codex_caps.can_switch);
        let claude_caps = resolve_account_capabilities("claude_sub", &token_payload(&[]));
        assert!(claude_caps.has_local_snapshot && claude_caps.can_switch);
        assert!(!resolve_account_capabilities("qoder_cn", &token_payload(&[])).can_switch);

        // 码道：只有带完整会话快照的令牌才能切号。
        assert!(
            resolve_account_capabilities(
                "codearts",
                &token_payload(&[("session_snapshot_b64", "snap")])
            )
            .can_switch
        );
        assert!(!resolve_account_capabilities("codearts", &token_payload(&[])).can_switch);
    }

    /// 外部插件的能力完全由 manifest 声明决定。
    #[test]
    fn external_manifest_declaration_drives_capabilities() {
        let declared = EgressAccountCapabilities {
            supports_client_switch: true,
            token_switch: TokenSwitchPolicy::Always,
            local_snapshot_token_files: vec!["session.json".into()],
            ..Default::default()
        };
        let snap = resolve_account_capabilities_with(
            Some(&declared),
            &snapshot_payload(&["session.json"]),
        );
        assert!(snap.has_local_snapshot && snap.can_switch && snap.has_api_token);
        assert!(resolve_account_capabilities_with(Some(&declared), &token_payload(&[])).can_switch);

        // 未声明该快照文件时不得推断有令牌。
        let no_token =
            resolve_account_capabilities_with(Some(&declared), &snapshot_payload(&["other.dat"]));
        assert!(!no_token.has_api_token);
    }
}
