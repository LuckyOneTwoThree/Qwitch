use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use super::snapshot::{ModelDiscoverer, RegistrySnapshot};
use crate::adapter::ToolAdapter;
use crate::domain::{is_api_provider_tool_id, ApiProviderRecord, AuthMethod, WireProtocolKind};
use crate::plugins::egress::{
    create_builtin_egress_transports, EgressTransport, StandardHttpEgress,
};
use crate::plugins::ingress::{create_builtin_ingress_plugins, IngressPlugin};
use crate::plugins::manifest::{
    EgressAccountCapabilities, EgressConstraints, EgressProfile, EgressProvides, IngressOptional,
    IngressProfile, IngressQuirks, IngressRequires, ModelIdPolicy, PluginBrand, PluginKind,
    PluginManifest, PluginSource, PluginTransport,
};
use crate::storage::plugins::StoredPluginState;

/// 为 v1 外部适配器生成最小但诚实的 v2 manifest。
fn v1_adapter_shim_manifest(adapter: &crate::adapter::AdapterManifest, id: &str) -> PluginManifest {
    let caps = &adapter.capabilities;
    PluginManifest {
        schema_version: crate::plugins::MANIFEST_SCHEMA_VERSION,
        min_qwitch_version: None,
        reasoning_efforts: None,
        id: id.to_string(),
        name: adapter.name.clone(),
        version: adapter.version.clone(),
        kind: PluginKind::Egress,
        transport: PluginTransport::Subprocess,
        platforms: Vec::new(),
        brand: PluginBrand::default(),
        entry: None,
        egress_profile: Some(EgressProfile {
            wire_protocols: Vec::new(),
            auth_methods: caps.auth_methods.clone(),
            account_capabilities: EgressAccountCapabilities {
                supports_quota_query: caps.supports_quota_query,
                supports_daily_claim: caps.supports_daily_claim,
                supports_client_switch: caps.supports_client_switch,
                claim_requires_client_switch: caps.claim_requires_client_switch,
                supports_multi_instance: caps.supports_multi_instance,
                concurrent_with_desktop_client: false,
                // v1 适配器按既有约定把明文令牌写入 `decrypted_token.txt`；
                // 无查额/签到能力的适配器不声明令牌文件。令牌切号能力未知，保守关闭。
                local_snapshot_token_files: if caps.supports_quota_query
                    || caps.supports_daily_claim
                {
                    vec!["decrypted_token.txt".to_string()]
                } else {
                    Vec::new()
                },
                ..Default::default()
            },
            provides: EgressProvides::default(),
            constraints: EgressConstraints::default(),
            declarative_http: None,
            default_models: Vec::new(),
        }),
        ingress_profile: None,
    }
}

#[derive(Debug, Clone)]
pub struct PluginRecord {
    pub manifest: PluginManifest,
    pub source: PluginSource,
    pub enabled: bool,
    /// 是否已加入用户插件集合；内置插件移除后置 false，注册表仍保留 manifest。
    pub added: bool,
    pub pinned_hash: Option<String>,
    pub overrides_builtin: bool,
    pub plugin_dir: Option<PathBuf>,
}

/// 一个 Egress 插件的能力句柄集合（Phase 1）。
///
/// `adapter` / `transport` / `discoverer` 三者可以独立存在：
/// v1 外部适配器只有 adapter，旧式内置出口只有 transport，Phase 3 才逐步补齐。
#[derive(Clone)]
pub struct RegisteredEgress {
    /// v2 插件清单；v1 外部适配器没有 v2 manifest，因此允许为空。
    pub manifest: Option<PluginManifest>,
    pub adapter: Option<Arc<dyn ToolAdapter>>,
    pub transport: Option<Arc<dyn EgressTransport>>,
    pub discoverer: Option<Arc<dyn ModelDiscoverer>>,
}

pub struct PluginRegistry {
    builtins: HashMap<String, PluginManifest>,
    records: HashMap<String, PluginRecord>,
    egress_transports: HashMap<String, Arc<dyn EgressTransport>>,
    registered_egress: HashMap<String, RegisteredEgress>,
    ingress_plugins: HashMap<String, Arc<dyn IngressPlugin>>,
}

/// 全局读表的单一不可变视图。
///
/// 四类信息必须一次性替换，读侧才不会看到「新 profile + 旧 transport」这种
/// 半代混合状态。
struct GlobalRegistryView {
    egress_profiles: HashMap<String, EgressProfile>,
    egress_transports: HashMap<String, Arc<dyn EgressTransport>>,
    disabled_plugins: HashSet<String>,
    /// 当前注册表中存在且处于启用态的插件 ID（已规范化）；不在集合中的 ID 视为不可用。
    enabled_plugins: HashSet<String>,
    display_names: HashMap<String, String>,
}

static GLOBAL_REGISTRY_VIEW: RwLock<Option<Arc<GlobalRegistryView>>> = RwLock::new(None);

/// 测试用：串行化会发布全局注册表快照的用例，避免并发测试读到临时状态。
#[cfg(test)]
pub(crate) static GLOBAL_REGISTRY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 测试用全局注册表守卫：独占发布权、发布 `registry`，Drop 时精确还原旧状态。
///
/// 全局快照是进程级单例；并行测试若直接发布「停用了 trae_cn」之类临时状态，
/// 其它测试（如网关选号检查 `global_is_plugin_enabled`）会瞬间读到并误判为无可用账号。
/// 统一经本守卫发布：写入者互斥，且临时快照只停用自己注册的测试专用插件，
/// 不会影响真实内置插件；测试结束恢复原值，不把状态泄漏给后续用例。
#[cfg(test)]
pub(crate) struct GlobalRegistryTestGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    previous_view: Option<Arc<GlobalRegistryView>>,
    previous_snapshot: Option<Arc<super::snapshot::RegistrySnapshot>>,
}

#[cfg(test)]
impl GlobalRegistryTestGuard {
    pub(crate) fn lock_and_publish(registry: &PluginRegistry) -> Self {
        let lock = GLOBAL_REGISTRY_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous_view = GLOBAL_REGISTRY_VIEW
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let previous_snapshot = super::snapshot::swap_global_snapshot(None);
        sync_global_registry_snapshot(registry);
        Self {
            _lock: lock,
            previous_view,
            previous_snapshot,
        }
    }
}

#[cfg(test)]
impl Drop for GlobalRegistryTestGuard {
    fn drop(&mut self) {
        *GLOBAL_REGISTRY_VIEW
            .write()
            .unwrap_or_else(|e| e.into_inner()) = self.previous_view.clone();
        let _ = super::snapshot::swap_global_snapshot(self.previous_snapshot.clone());
    }
}

fn global_registry_view() -> Option<Arc<GlobalRegistryView>> {
    GLOBAL_REGISTRY_VIEW
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().cloned())
}

fn ingress_manifest(
    id: &str,
    name: &str,
    tagline: &str,
    icon: &str,
    profile: IngressProfile,
) -> PluginManifest {
    PluginManifest {
        schema_version: crate::plugins::MANIFEST_SCHEMA_VERSION,
        min_qwitch_version: None,
        reasoning_efforts: None,
        id: id.to_string(),
        name: name.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        kind: PluginKind::Ingress,
        transport: PluginTransport::Builtin,
        platforms: Vec::new(),
        brand: PluginBrand {
            short_tagline: tagline.to_string(),
            tagline: Some(tagline.to_string()),
            icon: Some(icon.to_string()),
            accent_color: None,
        },
        entry: None,
        egress_profile: None,
        ingress_profile: Some(profile),
    }
}

fn standard_egress_provides() -> EgressProvides {
    EgressProvides {
        streaming: true,
        tools: true,
        tool_choice: true,
        vision: false,
        thinking: true,
        encrypted_reasoning: false,
        json_schema: true,
        count_tokens: false,
        compact: false,
    }
}

pub fn builtin_default_manifests() -> Vec<PluginManifest> {
    // 出口清单以 `providers::all()` 为唯一来源（含顺序）：新增厂商只改 `ALL`
    // 即可在插件中心、账号列表与调度处同时出现，避免两份手抄清单漂移。
    let mut out: Vec<PluginManifest> = crate::providers::all()
        .iter()
        .map(|p| (p.manifest)())
        .collect();
    out.extend([
        // --- Builtin Ingress Plugins ---
        ingress_manifest(
            "dsh",
            "DeepSeek Harness",
            "DeepSeek Desktop/CLI Agent",
            "/icons/agent-dsh.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::OpenaiChat],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: false,
                    compact: false,
                },
                quirks: IngressQuirks::default(),
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "opencode",
            "OpenCode",
            "OpenCode CLI / Desktop",
            "/icons/agent-opencode.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::OpenaiChat],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: false,
                    compact: false,
                },
                quirks: IngressQuirks::default(),
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "codex_desktop",
            "Codex (CLI & Desktop)",
            "OpenAI Codex CLI / ChatGPT Desktop",
            "/icons/agent-codex.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::OpenaiResponses],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: false,
                    compact: true,
                },
                quirks: IngressQuirks {
                    supports_custom_base_url: true,
                    model_id_policy: ModelIdPolicy::Scoped,
                    requires_ws_426_fallback: true,
                    supports_own_auth_passthrough: true,
                },
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "claude_code",
            "Claude Code CLI",
            "Anthropic Claude Code CLI · ~/.claude/settings.json",
            "/icons/agent-claude.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::AnthropicMessages],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: true,
                    compact: false,
                },
                quirks: IngressQuirks {
                    supports_custom_base_url: true,
                    model_id_policy: ModelIdPolicy::Scoped,
                    requires_ws_426_fallback: false,
                    supports_own_auth_passthrough: true,
                },
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "claude_desktop",
            "Claude Desktop",
            "Anthropic Claude Desktop (3p)",
            "/icons/agent-claude.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::AnthropicMessages],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: true,
                    compact: false,
                },
                quirks: IngressQuirks {
                    supports_custom_base_url: true,
                    model_id_policy: ModelIdPolicy::AnthropicWhitelistAlias,
                    requires_ws_426_fallback: false,
                    supports_own_auth_passthrough: false,
                },
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "mimo",
            "MiMo Code",
            "Xiaomi MiMo Code coding assistant",
            "/icons/agent-mimo.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::OpenaiChat],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: false,
                    compact: false,
                },
                quirks: IngressQuirks::default(),
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "minimax_code",
            "MiniMax Code",
            "MiniMax Code Desktop / mcode CLI · ~/.minimax/config.yaml",
            "/icons/minimax-code.png?v=2",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::OpenaiChat],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: false,
                    compact: false,
                },
                quirks: IngressQuirks::default(),
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "zcode",
            "ZCode",
            "Zhipu ZCode coding assistant",
            "/icons/agent-zcode.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::AnthropicMessages],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: false,
                    compact: false,
                },
                quirks: IngressQuirks::default(),
                declarative_wiring: None,
            },
        ),
        ingress_manifest(
            "hermes",
            "Hermes Agent",
            "Nous Hermes Agent · ~/.hermes/config.yaml providers.qwitch",
            "/icons/agent-hermes.png",
            IngressProfile {
                wire_protocols: vec![WireProtocolKind::OpenaiChat],
                requires: IngressRequires {
                    streaming: true,
                    tools: true,
                    vision: false,
                    thinking: false,
                },
                optional: IngressOptional {
                    vision: true,
                    thinking: true,
                    tool_choice: true,
                    count_tokens: false,
                    compact: false,
                },
                quirks: IngressQuirks::default(),
                declarative_wiring: None,
            },
        ),
    ]);
    out
}

impl PluginRegistry {
    pub fn new_with_builtins() -> Self {
        let mut builtins = HashMap::new();
        let mut records = HashMap::new();
        for manifest in builtin_default_manifests() {
            let id = manifest.id.clone();
            builtins.insert(id.clone(), manifest.clone());
            records.insert(
                id,
                PluginRecord {
                    manifest,
                    source: PluginSource::Builtin,
                    enabled: true,
                    added: true,
                    pinned_hash: None,
                    overrides_builtin: false,
                    plugin_dir: None,
                },
            );
        }
        let egress_transports = create_builtin_egress_transports();
        let ingress_plugins = create_builtin_ingress_plugins();
        let mut registered_egress = HashMap::new();
        for (id, transport) in &egress_transports {
            if let Some(record) = records.get(id) {
                registered_egress.insert(
                    id.clone(),
                    RegisteredEgress {
                        manifest: Some(record.manifest.clone()),
                        adapter: None,
                        transport: Some(Arc::clone(transport)),
                        discoverer: None,
                    },
                );
            }
        }
        Self {
            builtins,
            records,
            egress_transports,
            registered_egress,
            ingress_plugins,
        }
    }

    pub fn is_enabled(&self, plugin_id: &str) -> bool {
        self.records
            .get(plugin_id)
            .is_some_and(|r| r.added && r.enabled)
    }

    pub fn register_egress_transport(&mut self, transport: Arc<dyn EgressTransport>) {
        let id = transport.id().to_string();
        self.egress_transports
            .insert(id.clone(), Arc::clone(&transport));
        let manifest = self.records.get(&id).map(|r| r.manifest.clone());
        self.registered_egress
            .entry(id)
            .and_modify(|entry| {
                entry.transport = Some(Arc::clone(&transport));
                if let Some(manifest) = &manifest {
                    entry.manifest = Some(manifest.clone());
                }
            })
            .or_insert(RegisteredEgress {
                manifest,
                adapter: None,
                transport: Some(transport),
                discoverer: None,
            });
    }

    /// 把 v1 `<data_dir>/adapters/` 的外部适配器包装成统一注册表条目（Phase 1 T1.4）。
    ///
    /// 不删除、不移动 v1 目录；只在内存中生成一份诚实的 shim manifest：
    /// `provides` 全部为 false，账号能力按 `AdapterCapabilities` 映射。
    /// 返回 `true` 表示本次新插入了 shim，调用方应持久化 `migrated_from_v1` 标记。
    pub fn register_external_adapter_shim(
        &mut self,
        adapter: Arc<dyn ToolAdapter>,
        enabled: bool,
        pinned_hash: Option<String>,
    ) -> bool {
        let id = adapter.manifest().id.clone();
        if !crate::plugins::manifest::is_valid_plugin_id(&id) {
            return false;
        }
        if self.records.contains_key(&id) {
            // 已有 v2 记录（内置或外部插件），只补挂 adapter，不重复迁移。
            self.register_tool_adapter(&id, adapter);
            return false;
        }
        let manifest = v1_adapter_shim_manifest(adapter.manifest(), &id);
        let registered_manifest = manifest.clone();
        self.records.insert(
            id.clone(),
            PluginRecord {
                manifest,
                source: PluginSource::External,
                enabled,
                added: true,
                pinned_hash,
                overrides_builtin: false,
                plugin_dir: None,
            },
        );
        self.registered_egress.insert(
            id,
            RegisteredEgress {
                manifest: Some(registered_manifest),
                adapter: Some(adapter),
                transport: None,
                discoverer: None,
            },
        );
        true
    }

    /// 把账号适配器挂到对应的 Egress 句柄上（Phase 1 双写入口）。
    pub fn register_tool_adapter(&mut self, tool_id: &str, adapter: Arc<dyn ToolAdapter>) {
        self.ensure_registered_egress(tool_id);
        if let Some(entry) = self.registered_egress.get_mut(tool_id) {
            entry.adapter = Some(adapter);
        }
    }

    /// 把模型探测能力挂到对应的 Egress 句柄上（Phase 3 接入）。
    pub fn register_model_discoverer(
        &mut self,
        tool_id: &str,
        discoverer: Arc<dyn ModelDiscoverer>,
    ) {
        self.ensure_registered_egress(tool_id);
        if let Some(entry) = self.registered_egress.get_mut(tool_id) {
            entry.discoverer = Some(discoverer);
        }
    }

    pub fn get_registered_egress(&self, tool_id: &str) -> Option<&RegisteredEgress> {
        self.registered_egress.get(tool_id)
    }

    pub fn has_tool_adapter(&self, tool_id: &str) -> bool {
        self.registered_egress
            .get(tool_id)
            .and_then(|entry| entry.adapter.as_ref())
            .is_some()
    }

    /// 启动期补挂内置 adapter。
    ///
    /// 外部 v2 插件记录已经注册了自己的 adapter 时，绝不能被内置实现覆盖，
    /// 否则重启后账号导入/额度/签到/切号会静默切回内置逻辑，并绕过
    /// `is_builtin` 权限闸门。仅当外部记录没有 adapter（如声明式覆盖）时，
    /// 才补挂内置 adapter 作为账号能力兜底。
    pub fn register_startup_builtin_adapter(
        &mut self,
        tool_id: &str,
        adapter: Arc<dyn ToolAdapter>,
    ) {
        match self.records.get(tool_id).map(|record| record.source) {
            Some(PluginSource::Builtin) | None => {
                self.register_tool_adapter(tool_id, adapter);
            }
            Some(_) => {
                if !self.has_tool_adapter(tool_id) {
                    self.register_tool_adapter(tool_id, adapter);
                }
            }
        }
    }

    fn ensure_registered_egress(&mut self, tool_id: &str) {
        if self.registered_egress.contains_key(tool_id) {
            return;
        }
        // v1 外部适配器可能没有 v2 plugin record；此时仍建立 adapter-only 句柄。
        let manifest = self.records.get(tool_id).map(|r| r.manifest.clone());
        let transport = self.egress_transports.get(tool_id).cloned();
        self.registered_egress.insert(
            tool_id.to_string(),
            RegisteredEgress {
                manifest,
                adapter: None,
                transport,
                discoverer: None,
            },
        );
    }

    pub fn register_ingress_plugin(&mut self, plugin: Arc<dyn IngressPlugin>) {
        self.ingress_plugins.insert(plugin.id().to_string(), plugin);
    }

    pub fn get_egress_transport(&self, tool_id: &str) -> Option<Arc<dyn EgressTransport>> {
        // 必须先把历史别名归一成规范 ID 再校验启用状态。
        // 否则 `is_enabled("trae")` 会因为「无记录即启用」而放行已停用的 `trae_cn`。
        let key = canonical_tool_lookup_key(tool_id);
        if !self.is_enabled(key) {
            return None;
        }
        self.egress_transports.get(key).cloned()
    }

    pub fn get_ingress_plugin(&self, agent_id: &str) -> Option<Arc<dyn IngressPlugin>> {
        if !self.is_enabled(agent_id) {
            return None;
        }
        self.ingress_plugins.get(agent_id).cloned()
    }

    /// 不受 enabled 状态影响地读取已注册入口插件。
    ///
    /// 卸载/停用前需要先执行 `unbind_and_restore`，此时插件可能已处于停用态，
    /// 不能复用 `get_ingress_plugin` 的启用过滤。
    pub fn get_registered_ingress_plugin(&self, agent_id: &str) -> Option<Arc<dyn IngressPlugin>> {
        self.ingress_plugins.get(agent_id).cloned()
    }

    pub fn list_enabled_ingress_plugins(&self) -> Vec<Arc<dyn IngressPlugin>> {
        let mut out: Vec<Arc<dyn IngressPlugin>> = self
            .ingress_plugins
            .values()
            .filter(|p| self.is_enabled(p.id()))
            .cloned()
            .collect();
        out.sort_by(|a, b| a.id().cmp(b.id()));
        out
    }

    /// 构建一份不可变快照。Phase 0 只增加读模型，不改变现有生产路径；
    /// Phase 1 起由 `publish_registry_snapshot` 在每次写操作后统一发布。
    pub fn build_snapshot(&self, generation: u64) -> RegistrySnapshot {
        let mut egress_profiles = HashMap::new();
        let mut egress_transports = HashMap::new();
        let mut tool_adapters = HashMap::new();
        let mut model_discoverers = HashMap::new();
        let mut ingress_plugins = HashMap::new();
        let mut display_names = HashMap::new();
        let mut disabled = HashSet::new();

        for rec in self.records.values() {
            let id = &rec.manifest.id;
            display_names.insert(id.clone(), rec.manifest.name.clone());
            let is_enabled = rec.enabled && rec.added;
            if !is_enabled {
                disabled.insert(id.clone());
            }
            if matches!(rec.manifest.kind, PluginKind::Egress | PluginKind::Hybrid) {
                if is_enabled {
                    if let Some(profile) = &rec.manifest.egress_profile {
                        egress_profiles.insert(id.clone(), profile.clone());
                    }
                }
                // 句柄存在时以其 transport 为准：None 表示热覆盖后尚未重新注册，
                // 此时不能回退到旧 transport，否则会把上一版插件的能力泄漏出去。
                let transport = match self.registered_egress.get(id) {
                    Some(entry) => entry.transport.clone(),
                    None => self.egress_transports.get(id).cloned(),
                };
                if let Some(transport) = transport {
                    egress_transports.insert(id.clone(), transport);
                }
            }
            if matches!(rec.manifest.kind, PluginKind::Ingress | PluginKind::Hybrid) {
                if let Some(plugin) = self.ingress_plugins.get(id) {
                    ingress_plugins.insert(id.clone(), Arc::clone(plugin));
                }
            }
        }

        for (id, entry) in &self.registered_egress {
            if let Some(adapter) = &entry.adapter {
                tool_adapters.insert(id.clone(), Arc::clone(adapter));
            }
            if let Some(discoverer) = &entry.discoverer {
                model_discoverers.insert(id.clone(), Arc::clone(discoverer));
            }
        }

        RegistrySnapshot {
            generation,
            records: self.records.clone(),
            egress_profiles,
            egress_transports,
            tool_adapters,
            model_discoverers,
            ingress_plugins,
            display_names,
            disabled,
        }
    }

    pub fn apply_stored_states(&mut self, states: &[StoredPluginState]) {
        for st in states {
            if let Some(rec) = self.records.get_mut(&st.plugin_id) {
                rec.added = st.added;
                rec.enabled = st.added && st.enabled;
            }
        }
    }

    /// 外部同 ID 覆盖插件卸载后，把内置插件恢复为被覆盖前的用户状态。
    ///
    /// 只在当前记录确实是内置实现时生效，避免误改外部插件的状态。
    pub fn restore_builtin_state(&mut self, plugin_id: &str, added: bool, enabled: bool) {
        if let Some(rec) = self.records.get_mut(plugin_id) {
            if rec.source == PluginSource::Builtin {
                rec.added = added;
                rec.enabled = added && enabled;
            }
        }
    }

    pub fn register_external(
        &mut self,
        manifest: PluginManifest,
        pinned_hash: String,
        dir: PathBuf,
        enabled: bool,
    ) -> Result<(), String> {
        if !crate::plugins::manifest::is_valid_plugin_id(&manifest.id) {
            return Err(format!("ERR_PLUGIN_ID_INVALID_REGISTRY|{}", manifest.id));
        }
        let overrides_builtin = self.builtins.contains_key(&manifest.id);
        let id = manifest.id.clone();
        // 外部同 ID 覆盖时先摘掉旧入口插件，无论新插件是什么 kind：
        // 跨类型覆盖（如 Egress 覆盖内置 Ingress ID）也不能让旧入口继续响应。
        self.ingress_plugins.remove(&id);
        // 同 ID 热覆盖时必须同时摘掉旧 transport 句柄与旧注册视图，
        // 否则新插件传输层构建失败时，网关仍会继续使用上一版（甚至内置）transport。
        self.egress_transports.remove(&id);
        let prev_was_builtin = self
            .records
            .get(&id)
            .is_some_and(|r| r.source == PluginSource::Builtin);
        let previous = self.registered_egress.remove(&id);
        let new_is_ingress = manifest.kind == PluginKind::Ingress;
        self.records.insert(
            id.clone(),
            PluginRecord {
                manifest,
                source: PluginSource::External,
                enabled,
                added: true,
                pinned_hash: Some(pinned_hash),
                overrides_builtin,
                plugin_dir: Some(dir),
            },
        );
        if let Some(mut entry) = previous {
            entry.manifest = self.records.get(&id).map(|r| r.manifest.clone());
            entry.transport = None;
            entry.discoverer = None;
            if !prev_was_builtin || new_is_ingress {
                entry.adapter = None;
            }
            self.registered_egress.insert(id, entry);
        }
        Ok(())
    }

    /// 卸载外部插件；若存在同 ID 官方内置插件，自动无损恢复内置版本。
    pub fn remove_external(&mut self, plugin_id: &str) -> bool {
        let is_ext = self
            .records
            .get(plugin_id)
            .is_some_and(|r| r.source == PluginSource::External);
        if !is_ext {
            return false;
        }
        self.egress_transports.remove(plugin_id);
        // 卸下外部入口实现；若存在同 ID 内置入口，恢复内置版本。
        self.ingress_plugins.remove(plugin_id);
        if self.builtins.contains_key(plugin_id) {
            if let Some(builtin_ingress) = create_builtin_ingress_plugins().remove(plugin_id) {
                self.ingress_plugins
                    .insert(plugin_id.to_string(), builtin_ingress);
            }
        }
        self.registered_egress.remove(plugin_id);
        if let Some(builtin) = self.builtins.get(plugin_id) {
            self.records.insert(
                plugin_id.to_string(),
                PluginRecord {
                    manifest: builtin.clone(),
                    source: PluginSource::Builtin,
                    enabled: true,
                    added: true,
                    pinned_hash: None,
                    overrides_builtin: false,
                    plugin_dir: None,
                },
            );
            for (tid, transport) in super::create_builtin_egress_transports() {
                if tid == plugin_id {
                    self.egress_transports
                        .insert(plugin_id.to_string(), Arc::clone(&transport));
                    if let Some(record) = self.records.get(plugin_id) {
                        self.registered_egress.insert(
                            plugin_id.to_string(),
                            RegisteredEgress {
                                manifest: Some(record.manifest.clone()),
                                // 外部实现已被卸载，绝不能继续复用它的账号适配器/探测句柄，
                                // 否则会跨到已删除的插件目录。内置实现由命令层重新挂回。
                                adapter: None,
                                transport: Some(transport),
                                discoverer: None,
                            },
                        );
                    }
                    break;
                }
            }
        } else {
            self.records.remove(plugin_id);
        }
        true
    }

    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool) -> Result<(), String> {
        let Some(rec) = self.records.get_mut(plugin_id) else {
            return Err(format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"));
        };
        if !rec.added {
            return Err(format!("ERR_PLUGIN_NOT_ADDED_ID|{plugin_id}"));
        }
        rec.enabled = enabled;
        Ok(())
    }

    /// 添加/移除内置插件：添加即启用；移除后保留 manifest 供“可添加”区展示。
    pub fn set_added(&mut self, plugin_id: &str, added: bool) -> Result<(), String> {
        let Some(rec) = self.records.get_mut(plugin_id) else {
            return Err(format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"));
        };
        rec.added = added;
        rec.enabled = added;
        Ok(())
    }

    pub fn get(&self, plugin_id: &str) -> Option<&PluginRecord> {
        self.records.get(plugin_id)
    }

    pub fn list_all(&self) -> Vec<&PluginRecord> {
        let mut out: Vec<&PluginRecord> = self.records.values().collect();
        out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        out
    }

    pub fn list_enabled_egress(&self) -> Vec<&PluginRecord> {
        let mut out: Vec<&PluginRecord> = self
            .records
            .values()
            .filter(|r| {
                r.added
                    && r.enabled
                    && matches!(r.manifest.kind, PluginKind::Egress | PluginKind::Hybrid)
            })
            .collect();
        out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        out
    }

    pub fn list_enabled_ingress(&self) -> Vec<&PluginRecord> {
        let mut out: Vec<&PluginRecord> = self
            .records
            .values()
            .filter(|r| {
                r.added
                    && r.enabled
                    && matches!(r.manifest.kind, PluginKind::Ingress | PluginKind::Hybrid)
            })
            .collect();
        out.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        out
    }

    pub fn egress_profile(&self, tool_id: &str) -> Option<&EgressProfile> {
        self.records
            .get(tool_id)
            .filter(|r| r.added && r.enabled)
            .and_then(|r| r.manifest.egress_profile.as_ref())
    }

    pub fn ingress_profile(&self, agent_id: &str) -> Option<&IngressProfile> {
        self.records
            .get(agent_id)
            .filter(|r| r.added && r.enabled)
            .and_then(|r| r.manifest.ingress_profile.as_ref())
    }

    pub fn egress_ids(&self) -> HashSet<String> {
        self.records
            .values()
            .filter(|r| matches!(r.manifest.kind, PluginKind::Egress | PluginKind::Hybrid))
            .map(|r| r.manifest.id.clone())
            .collect()
    }

    pub fn concurrent_with_desktop_client(&self, tool_id: &str) -> bool {
        self.egress_profile(tool_id)
            .is_some_and(|p| p.account_capabilities.concurrent_with_desktop_client)
    }

    /// 将 SQLite 中的用户级 API 厂商配置热同步进插件注册表（`api_<slug>`）。
    pub fn sync_api_providers(&mut self, providers: &[ApiProviderRecord]) {
        let old_ids: Vec<String> = self
            .records
            .keys()
            .filter(|id| is_api_provider_tool_id(id))
            .cloned()
            .collect();
        for id in old_ids {
            self.records.remove(&id);
            self.egress_transports.remove(&id);
            // 同步移除 Egress 句柄，否则快照仍会带上已删除 API 厂商的适配器/探测器。
            self.registered_egress.remove(&id);
        }

        for p in providers {
            let extra_headers: Vec<(String, String)> = p
                .extra_headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let transport = StandardHttpEgress::new(p.id.clone(), p.base_url.clone())
                .with_headers(extra_headers)
                .with_protocol(p.wire_protocol)
                .with_auth(p.auth_scheme, p.auth_header_name.clone())
                .with_allow_lan_http(p.allow_lan_http);
            self.egress_transports
                .insert(p.id.clone(), Arc::new(transport));

            let profile = EgressProfile {
                wire_protocols: vec![p.wire_protocol],
                auth_methods: vec![AuthMethod::TokenPaste],
                account_capabilities: EgressAccountCapabilities {
                    concurrent_with_desktop_client: true,
                    ..Default::default()
                },
                provides: EgressProvides {
                    vision: true,
                    encrypted_reasoning: true,
                    ..standard_egress_provides()
                },
                constraints: EgressConstraints::default(),
                declarative_http: None,
                default_models: p.manual_models.iter().map(|m| m.id.clone()).collect(),
            };
            let manifest = PluginManifest {
                schema_version: crate::plugins::MANIFEST_SCHEMA_VERSION,
                min_qwitch_version: None,
                reasoning_efforts: None,
                id: p.id.clone(),
                name: p.name.clone(),
                version: "1.0.0".to_string(),
                kind: PluginKind::Egress,
                transport: PluginTransport::Declarative,
                platforms: Vec::new(),
                brand: PluginBrand {
                    short_tagline: format!("API · {}", p.name),
                    tagline: Some(p.base_url.clone()),
                    icon: p.icon.clone(),
                    accent_color: p.accent_color.clone(),
                },
                entry: None,
                egress_profile: Some(profile),
                ingress_profile: None,
            };
            self.records.insert(
                p.id.clone(),
                PluginRecord {
                    manifest,
                    source: PluginSource::Builtin,
                    enabled: p.enabled,
                    added: true,
                    pinned_hash: None,
                    overrides_builtin: false,
                    plugin_dir: None,
                },
            );
        }
    }
}

/// 历史别名归一：单一真相源是 `providers::canonical_id`，注册表不再维护厂商字面量。
fn canonical_tool_lookup_key(tool_id: &str) -> &str {
    crate::providers::canonical_id(tool_id)
}

/// 将运行期可变 `PluginRegistry` 的 Egress Profile 与 Transport 快照同步至全局读表，
/// 供 `split_scoped_model_id`、`scheduler` 与 `gateway` 高频路径零锁阻塞读取。
///
/// Phase 1（T1.2）起，本函数同时发布一份带单调代次的 [`RegistrySnapshot`]；
/// 启动、安装、启停、卸载与 API Provider 同步都经由这里，保证新增/移除的
/// `ToolAdapter` / `ModelDiscoverer` 句柄不会遗漏。旧静态表暂时保留，供 T1.3 前的
/// 生产读路径继续使用。
pub fn sync_global_registry_snapshot(registry: &PluginRegistry) {
    let mut view = GlobalRegistryView {
        egress_profiles: HashMap::new(),
        egress_transports: HashMap::new(),
        disabled_plugins: HashSet::new(),
        enabled_plugins: HashSet::new(),
        display_names: HashMap::new(),
    };
    for rec in registry.records.values() {
        view.display_names
            .insert(rec.manifest.id.clone(), rec.manifest.name.clone());
        if !rec.enabled || !rec.added {
            view.disabled_plugins.insert(rec.manifest.id.clone());
            continue;
        }
        view.enabled_plugins.insert(rec.manifest.id.clone());
        if matches!(rec.manifest.kind, PluginKind::Egress | PluginKind::Hybrid) {
            if let Some(profile) = &rec.manifest.egress_profile {
                view.egress_profiles
                    .insert(rec.manifest.id.clone(), profile.clone());
            }
            if let Some(tr) = registry.egress_transports.get(&rec.manifest.id) {
                view.egress_transports
                    .insert(rec.manifest.id.clone(), Arc::clone(tr));
            }
        }
    }
    {
        // 持锁期间一并发布不可变快照，消除新旧视图/快照并发分裂窗口。
        let mut guard = GLOBAL_REGISTRY_VIEW
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::new(view));
        super::snapshot::publish_registry_snapshot(registry);
    }
}

pub fn global_plugin_display_name(tool_id: &str) -> Option<String> {
    let key = canonical_tool_lookup_key(tool_id);
    if let Some(view) = global_registry_view() {
        return view
            .display_names
            .get(tool_id)
            .or_else(|| view.display_names.get(key))
            .cloned();
    }
    None
}

/// 是否为内置入口插件（含 `claude_code` / `minimax_code` 这类直接实现 `IngressPlugin`
/// 而不在 `TargetAgentId` 枚举中的内置入口）。以插件注册表的内置清单为唯一来源。
pub fn is_builtin_ingress_plugin(plugin_id: &str) -> bool {
    crate::plugins::ingress::is_builtin_ingress_id(plugin_id)
}

pub fn global_is_plugin_enabled(plugin_id: &str) -> bool {
    let key = canonical_tool_lookup_key(plugin_id);
    if let Some(view) = global_registry_view() {
        // 只认「注册表里存在且启用」的插件；已卸载/从未注册的 ID 不得被视为启用，
        // 否则孤立账号与候选会继续进入调度与工作区，请求时才发现无可用 transport。
        return (view.enabled_plugins.contains(plugin_id) || view.enabled_plugins.contains(key))
            && !view.disabled_plugins.contains(plugin_id)
            && !view.disabled_plugins.contains(key);
    }
    true
}

/// 该工具 ID 的**记录来源**是否为外部插件。
///
/// 权限闸门必须按记录来源判定，而不是按 `adapter.manifest().is_builtin`：外部插件
/// 覆盖内置 ID 且本身是声明式（不自带 adapter）时，启动期会把内置 adapter 补挂到
/// 这条 External 记录上，此时 adapter 的 `is_builtin` 为 true，按适配器判定会让
/// 判断该工具 ID（含历史别名 `trae`/`qoder`）当前是否指向外部插件记录。
///
/// 安装器已禁止外部插件直接以别名作为 ID，但老库账号的 `tool_id` 仍可能是
/// `trae`/`qoder`；外部插件覆盖规范 ID `trae_cn`/`qoder_cn` 后，若仅做精确键查找
/// 会误判为 `Builtin` 并绕过授权/限流/审计闸门。因此先查精确键，未命中再回退 `canonical_id`。
///
/// 注册表快照尚未建立（测试 / 启动早期）时返回 `false`（按内置放行），与判定前一致。
pub(crate) fn snapshot_plugin_is_external(
    snapshot: &crate::plugins::snapshot::RegistrySnapshot,
    plugin_id: &str,
) -> bool {
    snapshot
        .records
        .get(plugin_id)
        .or_else(|| {
            snapshot
                .records
                .get(crate::providers::canonical_id(plugin_id))
        })
        .is_some_and(|rec| rec.source == PluginSource::External)
}

pub fn global_plugin_is_external(plugin_id: &str) -> bool {
    crate::plugins::snapshot::global_registry_snapshot()
        .is_some_and(|snapshot| snapshot_plugin_is_external(&snapshot, plugin_id))
}

/// 权限读写用的插件键。
///
/// 优先使用精确 ID（若确为外部插件记录，兼容历史遗留外部记录），
/// 否则回退到规范工具 ID（与安装器禁止别名覆盖的规则及老库权限键一致）。
pub fn permission_lookup_id(tool_id: &str) -> String {
    if let Some(snapshot) = crate::plugins::snapshot::global_registry_snapshot() {
        if let Some(rec) = snapshot.records.get(tool_id) {
            if rec.source == PluginSource::External {
                return tool_id.to_string();
            }
        }
    }
    crate::providers::canonical_id(tool_id).to_string()
}

/// 该工具 ID 的记录来源（用于权限闸门判定）。
///
/// 注册表快照未建立时按内置处理，保持与旧的 `adapter.is_builtin` 判定在启动早期一致。
pub fn plugin_source_for(tool_id: &str) -> PluginSource {
    if global_plugin_is_external(tool_id) {
        PluginSource::External
    } else {
        PluginSource::Builtin
    }
}

/// 内置 Egress Transport 的静态兜底表：`providers::all()` 是唯一来源。
///
/// 高频路径（每请求 `global_egress_transport`）在注册表快照尚未发布时会走到这里，
/// 若每次 miss 都重建整张表会产生持续分配；用 `OnceLock` 缓存一次即可。
fn builtin_egress_transports() -> &'static HashMap<String, Arc<dyn EgressTransport>> {
    static CACHE: std::sync::OnceLock<HashMap<String, Arc<dyn EgressTransport>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(create_builtin_egress_transports)
}

pub fn global_egress_transport(tool_id: &str) -> Option<Arc<dyn EgressTransport>> {
    let key = canonical_tool_lookup_key(tool_id);
    if let Some(view) = global_registry_view() {
        return view
            .egress_transports
            .get(tool_id)
            .or_else(|| view.egress_transports.get(key))
            .cloned();
    }
    builtin_egress_transports().get(key).cloned()
}

fn builtin_egress_fallback_map() -> HashMap<String, EgressProfile> {
    let mut map = HashMap::new();
    for m in builtin_default_manifests() {
        if matches!(m.kind, PluginKind::Egress | PluginKind::Hybrid) {
            if let Some(p) = m.egress_profile {
                map.insert(m.id, p);
            }
        }
    }
    #[cfg(test)]
    {
        map.insert(
            "no_tools_test_egress".to_string(),
            EgressProfile {
                provides: EgressProvides {
                    tools: false,
                    tool_choice: false,
                    ..standard_egress_provides()
                },
                ..Default::default()
            },
        );
    }
    map
}

pub fn is_registered_egress_id(id: &str) -> bool {
    let key = canonical_tool_lookup_key(id);
    // 停用（enabled=false）不等于「未注册」：已停用/待清理插件的 scoped 模型 ID
    // 仍必须能被正确拆分，否则 `split_scoped_model_id` 会退化为整串当模型名，
    // `format_scoped_model_id` 还会产生双重前缀。快照的 records 保留全部记录，
    // 不受 enabled 过滤，因此以它作为最权威的判定来源。
    if let Some(snapshot) = crate::plugins::snapshot::global_registry_snapshot() {
        let is_egress = |record_id: &str| {
            snapshot
                .records
                .get(record_id)
                .is_some_and(|r| matches!(r.manifest.kind, PluginKind::Egress | PluginKind::Hybrid))
        };
        if is_egress(key) || is_egress(id) {
            return true;
        }
    }
    if let Some(view) = global_registry_view() {
        return view.egress_profiles.contains_key(key) || view.egress_profiles.contains_key(id);
    }
    // 厂商集合来自 provider 表（含历史别名），不再在注册表里重复维护 7 个字面量。
    crate::providers::find(key).is_some() || is_api_provider_tool_id(id)
}

pub fn global_egress_profile(tool_id: &str) -> Option<EgressProfile> {
    let key = canonical_tool_lookup_key(tool_id);
    if let Some(view) = global_registry_view() {
        return view
            .egress_profiles
            .get(tool_id)
            .or_else(|| view.egress_profiles.get(key))
            .cloned();
    }
    builtin_egress_fallback_map().get(key).cloned()
}

pub fn global_egress_concurrent_with_desktop_client(tool_id: &str) -> bool {
    global_egress_profile(tool_id)
        .is_some_and(|p| p.account_capabilities.concurrent_with_desktop_client)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{AdapterCapabilities, AdapterError, AdapterManifest, ClaimResult};
    use crate::domain::{AuthMethod, CredentialEnvelope, QuotaSnapshot, UnifiedErrorCode};
    use crate::platform::PlatformHost;
    use crate::plugins::snapshot::DiscoveredModel;

    struct StubAdapter {
        manifest: AdapterManifest,
    }

    impl StubAdapter {
        fn new(id: &str) -> Self {
            Self::with_builtin(id, false)
        }

        fn with_builtin(id: &str, is_builtin: bool) -> Self {
            Self {
                manifest: AdapterManifest {
                    id: id.to_string(),
                    name: "stub".into(),
                    version: "0".into(),
                    is_builtin,
                    capabilities: AdapterCapabilities {
                        auth_methods: Vec::<AuthMethod>::new(),
                        supports_quota_query: false,
                        supports_daily_claim: false,
                        supports_client_switch: false,
                        claim_requires_client_switch: false,
                        supports_multi_instance: false,
                    },
                },
            }
        }

        fn err() -> AdapterError {
            AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: "stub".into(),
            }
        }
    }

    #[async_trait::async_trait]
    impl ToolAdapter for StubAdapter {
        fn manifest(&self) -> &AdapterManifest {
            &self.manifest
        }

        async fn import_from_local(
            &self,
            _host: &dyn PlatformHost,
        ) -> Result<CredentialEnvelope, AdapterError> {
            Err(Self::err())
        }

        async fn parse_manual_token(
            &self,
            _raw_input: &str,
        ) -> Result<CredentialEnvelope, AdapterError> {
            Err(Self::err())
        }

        async fn inspect_quota(
            &self,
            _cred: &CredentialEnvelope,
        ) -> Result<QuotaSnapshot, AdapterError> {
            Err(Self::err())
        }

        async fn claim_daily(
            &self,
            _cred: &CredentialEnvelope,
            _precheck: Option<&QuotaSnapshot>,
        ) -> Result<ClaimResult, AdapterError> {
            Err(Self::err())
        }

        async fn apply_session(
            &self,
            _host: &dyn PlatformHost,
            _cred: &CredentialEnvelope,
        ) -> Result<(), AdapterError> {
            Ok(())
        }
    }

    struct StubDiscoverer;

    #[async_trait::async_trait]
    impl ModelDiscoverer for StubDiscoverer {
        fn id(&self) -> &str {
            "trae_cn"
        }

        async fn discover_models(
            &self,
            _cred: &CredentialEnvelope,
        ) -> Result<Vec<DiscoveredModel>, String> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn registered_egress_tracks_builtin_transport_and_snapshot_fields() {
        let registry = PluginRegistry::new_with_builtins();
        let entry = registry
            .get_registered_egress("trae_cn")
            .expect("builtin registered egress");
        assert!(entry.transport.is_some());
        assert!(entry.adapter.is_none());
        assert!(entry.discoverer.is_none());

        let snapshot = registry.build_snapshot(5);
        assert!(snapshot.egress_transports.contains_key("trae_cn"));
        assert!(snapshot.tool_adapters.is_empty());
        assert!(snapshot.model_discoverers.is_empty());
    }

    #[test]
    fn builtin_egress_manifests_track_providers_all_in_order() {
        // 插件中心的内置出口顺序必须与 providers::ALL（唯一真相源）完全一致。
        let from_manifests: Vec<String> = builtin_default_manifests()
            .into_iter()
            .filter(|m| matches!(m.kind, PluginKind::Egress))
            .map(|m| m.id)
            .collect();
        let from_providers: Vec<String> = crate::providers::all()
            .iter()
            .map(|p| p.id.to_string())
            .collect();
        assert_eq!(from_manifests, from_providers);
    }

    #[test]
    fn registering_adapter_and_discoverer_populates_snapshot() {
        let mut registry = PluginRegistry::new_with_builtins();
        registry.register_tool_adapter("trae_cn", Arc::new(StubAdapter::new("trae_cn")));
        registry.register_model_discoverer("trae_cn", Arc::new(StubDiscoverer));

        let snapshot = registry.build_snapshot(6);
        assert_eq!(snapshot.generation, 6);
        assert!(snapshot.tool_adapters.contains_key("trae_cn"));
        assert!(snapshot.model_discoverers.contains_key("trae_cn"));
        assert!(snapshot.egress_transports.contains_key("trae_cn"));
        assert!(registry
            .get_registered_egress("trae_cn")
            .expect("registered egress")
            .adapter
            .is_some());
    }

    #[test]
    fn external_override_preserves_adapter_and_hides_stale_transport() {
        let mut registry = PluginRegistry::new_with_builtins();
        registry.register_tool_adapter("trae_cn", Arc::new(StubAdapter::new("trae_cn")));
        let manifest = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        registry
            .register_external(manifest, "hash".into(), PathBuf::from("/tmp"), true)
            .expect("register external");

        let entry = registry
            .get_registered_egress("trae_cn")
            .expect("preserved entry");
        assert!(entry.adapter.is_some(), "内置账号能力应被保留");
        assert!(entry.transport.is_none(), "旧 transport 必须等待重新注册");

        let snapshot = registry.build_snapshot(7);
        assert!(snapshot.tool_adapters.contains_key("trae_cn"));
        assert!(
            !snapshot.egress_transports.contains_key("trae_cn"),
            "热覆盖期间不得回落旧 transport"
        );
    }

    #[test]
    fn v1_adapter_shim_is_registered_once_and_keeps_ability() {
        let mut registry = PluginRegistry::new_with_builtins();
        let adapter: Arc<dyn ToolAdapter> = Arc::new(StubAdapter::new("legacy_ext"));

        assert!(registry.register_external_adapter_shim(
            Arc::clone(&adapter),
            true,
            Some("hash".into())
        ));
        assert!(!registry.register_external_adapter_shim(adapter, true, Some("hash".into())));

        let record = registry.get("legacy_ext").expect("v1 shim record");
        assert_eq!(record.source, PluginSource::External);
        assert!(record.manifest.egress_profile.is_some());
        assert!(registry
            .get_registered_egress("legacy_ext")
            .expect("shim handle")
            .adapter
            .is_some());

        let snapshot = registry.build_snapshot(8);
        assert!(snapshot.tool_adapters.contains_key("legacy_ext"));
    }

    /// 回归（P2-4）：未注册/已卸载的插件 ID 不得被当成启用，否则孤立账号会继续参与调度。
    #[test]
    fn global_is_plugin_enabled_rejects_unregistered_ids() {
        let mut registry = PluginRegistry::new_with_builtins();
        registry
            .set_enabled("claude_code", false)
            .expect("disable claude_code");
        let _guard = GlobalRegistryTestGuard::lock_and_publish(&registry);
        assert!(crate::plugins::global_is_plugin_enabled("trae_cn"));
        assert!(!crate::plugins::global_is_plugin_enabled("claude_code"));
        assert!(
            !crate::plugins::global_is_plugin_enabled("removed_external_plugin"),
            "未注册的外部插件 ID 不得被当作启用"
        );
    }

    /// 回归（P2-1）：备份导入后重新应用 plugin_states 必须立刻改变内存注册表的启用态，
    /// 使列表与网关调度不再沿用导入前状态。
    #[test]
    fn apply_stored_states_updates_enabled_immediately() {
        let mut registry = PluginRegistry::new_with_builtins();
        let state = |plugin_id: &str, enabled: bool, added: bool| StoredPluginState {
            plugin_id: plugin_id.to_string(),
            kind: "ingress".into(),
            source: "builtin".into(),
            enabled,
            added,
            pinned_hash: None,
            overrides_builtin: false,
            migrated_from_v1: false,
            permissions: Vec::new(),
            installed_at: String::new(),
            updated_at: String::new(),
        };

        registry.apply_stored_states(&[state("claude_code", false, true)]);
        let snap = registry.build_snapshot(1);
        assert!(!snap.is_enabled("claude_code"));
        assert!(snap.is_enabled("opencode"));

        // 再导入一份把 claude_code 重新启用的状态（模拟覆盖导入）也必须立刻生效
        registry.apply_stored_states(&[state("claude_code", true, true)]);
        let snap = registry.build_snapshot(2);
        assert!(snap.is_enabled("claude_code"));
        // 移除（added=false）同样视为停用
        registry.apply_stored_states(&[state("claude_code", true, false)]);
        let snap = registry.build_snapshot(3);
        assert!(!snap.is_enabled("claude_code"));
    }

    #[test]
    fn sync_global_registry_snapshot_publishes_snapshot() {
        // 只停用本用例新建的测试专用插件，绝不改动 trae_cn 等真实内置插件：
        // 全局快照是进程级共享状态，停用真实内置会让并行网关测试误判「无可用账号」。
        let mut registry = PluginRegistry::new_with_builtins();
        let mut manifest = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        manifest.id = "snapshot_toggle_test".into();
        manifest.transport = PluginTransport::Declarative;
        registry
            .register_external(manifest, "h-snapshot".into(), PathBuf::from("/tmp"), true)
            .expect("register test egress");
        registry.register_tool_adapter(
            "snapshot_toggle_test",
            Arc::new(StubAdapter::new("snapshot_toggle_test")),
        );
        registry
            .set_enabled("snapshot_toggle_test", false)
            .expect("disable test plugin");

        let before = crate::plugins::global_registry_snapshot()
            .map(|snapshot| snapshot.generation)
            .unwrap_or(0);
        let _guard = GlobalRegistryTestGuard::lock_and_publish(&registry);

        let snapshot = crate::plugins::global_registry_snapshot().expect("published snapshot");
        assert!(snapshot.generation > before);
        assert!(snapshot.disabled.contains("snapshot_toggle_test"));
        assert!(snapshot.tool_adapters.contains_key("snapshot_toggle_test"));
        assert!(!snapshot.disabled.contains("trae_cn"));
        // 批量读路径使用的整体视图同样来自快照。
        let adapters = crate::plugins::global_tool_adapters().expect("global adapter map");
        assert!(adapters.contains_key("snapshot_toggle_test"));
        // 禁用后，新建模的按能力查询必须返回 None；未被本用例触碰的真实内置插件
        // 在发布期间仍必须保持可用（不得因测试误停用而影响并行网关用例）。
        assert!(crate::plugins::global_tool_adapter("snapshot_toggle_test").is_none());
        assert!(crate::plugins::global_is_plugin_enabled("trae_cn"));
    }

    #[test]
    fn hot_override_clears_stale_transport_and_cross_type_ingress() {
        let mut reg = PluginRegistry::new_with_builtins();
        assert!(reg.get_egress_transport("trae_cn").is_some());
        assert!(reg.get_registered_ingress_plugin("opencode").is_some());

        // 无法构建新 transport 的外部 Egress 覆盖内置出口时，旧 transport 必须被摘除，
        // 否则网关会继续用上一版（甚至内置）传输层转发流量。
        let mut egress_override = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        egress_override.transport = PluginTransport::Declarative;
        egress_override.egress_profile = None;
        reg.register_external(egress_override, "h1".into(), PathBuf::from("/tmp"), true)
            .expect("register external egress override");
        assert!(
            reg.get_egress_transport("trae_cn").is_none(),
            "热覆盖后旧 transport 必须失效"
        );

        // 跨类型覆盖内置入口（用 Egress 插件占用 opencode ID）必须摘除旧入口插件。
        let mut cross_type = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        cross_type.id = "opencode".into();
        cross_type.kind = PluginKind::Egress;
        cross_type.egress_profile = None;
        cross_type.ingress_profile = None;
        reg.register_external(cross_type, "h2".into(), PathBuf::from("/tmp"), true)
            .expect("register cross-type override");
        assert!(
            reg.get_registered_ingress_plugin("opencode").is_none(),
            "跨类型覆盖必须摘除旧入口插件"
        );
    }

    #[test]
    fn disabled_external_egress_still_counts_as_registered() {
        let mut reg = PluginRegistry::new_with_builtins();
        let mut manifest = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        manifest.id = "ext_disabled_test".into();
        manifest.transport = PluginTransport::Declarative;
        reg.register_external(manifest, "h3".into(), PathBuf::from("/tmp"), true)
            .expect("register external egress");
        let _guard = GlobalRegistryTestGuard::lock_and_publish(&reg);

        reg.set_enabled("ext_disabled_test", false)
            .expect("disable external egress");
        sync_global_registry_snapshot(&reg);

        assert!(
            is_registered_egress_id("ext_disabled_test"),
            "停用插件仍应参与 scoped 模型 ID 拆分，避免清理模型配置时产生损坏 ID"
        );
    }

    #[test]
    fn external_override_and_restore_builtin_works_cleanly() {
        let mut reg = PluginRegistry::new_with_builtins();
        reg.register_tool_adapter("trae_cn", Arc::new(StubAdapter::new("trae_cn")));
        assert!(reg.get("trae_cn").is_some());
        assert_eq!(reg.get("trae_cn").unwrap().source, PluginSource::Builtin);

        let mut ext = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .unwrap();
        ext.version = "9.9.9".to_string();
        ext.transport = PluginTransport::Subprocess;

        reg.register_external(ext, "deadbeef".into(), PathBuf::from("/tmp/trae_cn"), true)
            .unwrap();
        let overridden = reg.get("trae_cn").unwrap();
        assert_eq!(overridden.source, PluginSource::External);
        assert!(overridden.overrides_builtin);
        assert_eq!(overridden.manifest.version, "9.9.9");

        // 卸载覆盖插件后自动恢复内置版本
        assert!(reg.remove_external("trae_cn"));
        let restored = reg.get("trae_cn").unwrap();
        assert_eq!(restored.source, PluginSource::Builtin);
        assert!(!restored.overrides_builtin);
        // 外部目录已删除，恢复后的句柄不得继续持有外部 adapter/discoverer，
        // 由命令层从内置适配器表重新挂回安全的实现。
        let handle = reg
            .get_registered_egress("trae_cn")
            .expect("restored handle");
        assert!(handle.adapter.is_none(), "不得复用已卸载的外部 adapter");
        assert!(
            handle.discoverer.is_none(),
            "不得复用已卸载的外部 discoverer"
        );
    }

    #[test]
    fn restore_builtin_state_restores_covered_builtin_only() {
        let mut reg = PluginRegistry::new_with_builtins();
        let mut ext = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .unwrap();
        ext.transport = PluginTransport::Subprocess;
        reg.register_external(ext, "deadbeef".into(), PathBuf::from("/tmp/trae_cn"), true)
            .unwrap();

        // 外部记录仍然生效时，恢复接口不得改写它。
        reg.restore_builtin_state("trae_cn", false, false);
        let overridden = reg.get("trae_cn").unwrap();
        assert_eq!(overridden.source, PluginSource::External);
        assert!(overridden.enabled);

        assert!(reg.remove_external("trae_cn"));
        // 恢复用户覆盖前的「已添加但停用」状态，而不是无条件启用。
        reg.restore_builtin_state("trae_cn", true, false);
        let restored = reg.get("trae_cn").unwrap();
        assert_eq!(restored.source, PluginSource::Builtin);
        assert!(restored.added);
        assert!(!restored.enabled);
    }

    #[test]
    fn snapshot_reports_external_override_only_when_enabled() {
        let mut reg = PluginRegistry::new_with_builtins();
        let mut ext = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "opencode")
            .expect("builtin opencode manifest");
        ext.version = "9.9.9".into();
        reg.register_external(ext, "deadbeef".into(), PathBuf::from("/tmp/opencode"), true)
            .expect("register external override");

        let enabled = reg.build_snapshot(1);
        assert!(
            enabled.is_external_override("opencode"),
            "启用的外部覆盖必须绕过内置短路"
        );

        reg.set_enabled("opencode", false)
            .expect("disable override");
        let disabled = reg.build_snapshot(2);
        assert!(
            !disabled.is_external_override("opencode"),
            "停用后必须回退到内置实现"
        );
        assert!(!disabled.is_external_override("trae_cn"));
    }

    #[test]
    fn disabling_plugin_hides_it_from_enabled_lists_and_transports() {
        let mut reg = PluginRegistry::new_with_builtins();
        assert!(reg.is_enabled("trae_cn"));
        assert!(reg.get_egress_transport("trae_cn").is_some());
        assert!(reg.get_ingress_plugin("opencode").is_some());

        reg.set_enabled("trae_cn", false).unwrap();
        assert!(!reg.is_enabled("trae_cn"));
        assert!(reg.get_egress_transport("trae_cn").is_none());
        // 历史别名不能绕过停用校验。
        assert!(reg.get_egress_transport("trae").is_none());
        assert!(!reg
            .list_enabled_egress()
            .iter()
            .any(|r| r.manifest.id == "trae_cn"));
        // T4.5：停用不是删除，内置 Egress 记录仍在（只读归档），可随时恢复。
        assert!(reg.get("trae_cn").is_some());

        reg.set_enabled("trae_cn", true).unwrap();
        assert!(reg.is_enabled("trae_cn"));
        assert!(reg.get_egress_transport("trae_cn").is_some());
        assert!(reg
            .list_enabled_egress()
            .iter()
            .any(|r| r.manifest.id == "trae_cn"));

        reg.set_enabled("opencode", false).unwrap();
        assert!(reg.get_ingress_plugin("opencode").is_none());
        assert!(!reg
            .list_enabled_ingress_plugins()
            .iter()
            .any(|p| p.id() == "opencode"));
    }

    #[test]
    fn startup_builtin_adapter_does_not_override_external_v2_adapter() {
        let mut registry = PluginRegistry::new_with_builtins();
        let manifest = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        registry
            .register_external(manifest, "hash".into(), PathBuf::from("/tmp"), true)
            .expect("register external override");
        registry.register_tool_adapter("trae_cn", Arc::new(StubAdapter::new("trae_cn")));

        registry.register_startup_builtin_adapter(
            "trae_cn",
            Arc::new(StubAdapter::with_builtin("trae_cn", true)),
        );

        let adapter = registry
            .get_registered_egress("trae_cn")
            .expect("external entry")
            .adapter
            .clone()
            .expect("adapter present");
        assert!(
            !adapter.manifest().is_builtin,
            "外部 v2 adapter 不得在启动期被内置实现覆盖"
        );
    }

    #[test]
    fn startup_builtin_adapter_falls_back_when_external_has_no_adapter() {
        let mut registry = PluginRegistry::new_with_builtins();
        let manifest = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae manifest");
        registry
            .register_external(manifest, "hash".into(), PathBuf::from("/tmp"), true)
            .expect("register external override");
        assert!(!registry.has_tool_adapter("trae_cn"));

        registry.register_startup_builtin_adapter(
            "trae_cn",
            Arc::new(StubAdapter::with_builtin("trae_cn", true)),
        );

        let adapter = registry
            .get_registered_egress("trae_cn")
            .expect("external entry")
            .adapter
            .clone()
            .expect("fallback adapter");
        assert!(
            adapter.manifest().is_builtin,
            "声明式覆盖没有账号 adapter 时应保留内置兜底"
        );
    }

    #[test]
    fn startup_builtin_adapter_still_registers_for_builtin_record() {
        let mut registry = PluginRegistry::new_with_builtins();
        registry.register_startup_builtin_adapter(
            "trae_cn",
            Arc::new(StubAdapter::with_builtin("trae_cn", true)),
        );
        assert!(registry.has_tool_adapter("trae_cn"));
        assert!(registry
            .get_registered_egress("trae_cn")
            .and_then(|entry| entry.adapter.as_ref())
            .is_some_and(|adapter| adapter.manifest().is_builtin));
    }

    #[test]
    fn alias_account_inherits_external_source_when_canonical_is_overridden() {
        let mut registry = PluginRegistry::new_with_builtins();
        let mut manifest = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "trae_cn")
            .expect("builtin trae_cn manifest");
        manifest.version = "9.9.9".into();
        registry
            .register_external(manifest, "hash".into(), PathBuf::from("/tmp"), true)
            .expect("register external override");
        let snapshot = registry.build_snapshot(1);
        assert!(snapshot_plugin_is_external(&snapshot, "trae_cn"));
        assert!(
            snapshot_plugin_is_external(&snapshot, "trae"),
            "历史别名 trae 必须继承外部覆盖记录的 External 来源，不能绕过权限闸门"
        );
        assert!(!snapshot_plugin_is_external(&snapshot, "qoder"));
    }

    #[test]
    fn disabled_external_override_still_reports_has_external_override() {
        let mut reg = PluginRegistry::new_with_builtins();
        let mut ext = builtin_default_manifests()
            .into_iter()
            .find(|m| m.id == "opencode")
            .expect("builtin opencode manifest");
        ext.version = "9.9.9".into();
        reg.register_external(
            ext,
            "deadbeef".into(),
            PathBuf::from("/tmp/opencode"),
            false,
        )
        .expect("register disabled external override");
        let snap = reg.build_snapshot(1);
        assert!(snap.has_external_override("opencode"));
        assert!(!snap.is_enabled("opencode"));
    }
}
