use chrono::Utc;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::adapter::ToolAdapter;
use crate::domain::{AgentBindingStatus, WireProtocolKind};
use crate::gateway::GatewayRuntime;
use crate::plugins::{
    commit_staged_plugin_guarded, discard_staged_plugin, order_index, remove_external_plugin_dir,
    resolve_plugin_brand_icon, stage_dir_plugin, stage_json_plugin, stage_zip_plugin,
    sync_global_registry_snapshot, CommittedPlugin, DeclarativeEgressPlugin,
    DeclarativeIngressPlugin, EgressAccountCapabilities, EgressProfile, EgressTransport,
    IngressPlugin, IngressProfile, PluginBrand, PluginCapability, PluginKind, PluginManifest,
    PluginRecord, PluginSource, PluginTransport, SubprocessPluginHost,
};
use crate::storage::plugins::StoredPluginState;
use crate::storage::QwitchDatabase;

use super::{AppState, SETTINGS_KEY};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginItemDto {
    pub id: String,
    pub name: String,
    pub version: String,
    /// 兼容字段：Egress 插件取出口位次，Ingress-only 插件取入口位次。
    pub order: u32,
    /// 出口方向的用户排序位次；非 Egress 插件为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_order: Option<u32>,
    /// 入口方向的用户排序位次；非 Ingress 插件为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress_order: Option<u32>,
    pub kind: PluginKind,
    pub transport: PluginTransport,
    pub source: PluginSource,
    pub enabled: bool,
    /// 是否已加入用户插件集合；false 时只在“可添加”区展示。
    pub added: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_hash: Option<String>,
    pub overrides_builtin: bool,
    pub short_tagline: String,
    /// 插件品牌全量信息（名称/标语/图标/品牌色），前端据此渲染图标与主题色。
    pub brand: PluginBrand,
    /// 上游账号能力（查额/签到/切号/令牌文件等）；仅 Egress 插件有值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_capabilities: Option<EgressAccountCapabilities>,
    /// 上游能力摘要；仅 Egress 插件有值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress_profile: Option<EgressProfile>,
    /// 下游（Agent）能力摘要；仅 Ingress 插件有值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ingress_profile: Option<IngressProfile>,
    /// 支持的思考档位；空数组表示前端不得显示思考强度控件。
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    /// 插件要求的最低 Qwitch 版本；内置插件为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_qwitch_version: Option<String>,
    pub wire_protocols: Vec<WireProtocolKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provides_tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_tools: Option<bool>,
    /// 外部插件已授权的写操作能力；内置插件恒为空。
    #[serde(default)]
    pub permissions: Vec<PluginCapability>,
    /// 安装时发现的清单告警（如未知字段，`ERR_PLUGIN_UNKNOWN_FIELD|...`）；
    /// 仅安装命令返回，列表查询为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn record_to_dto(rec: &PluginRecord) -> PluginItemDto {
    let mut wire_protocols = Vec::new();
    if let Some(ep) = &rec.manifest.egress_profile {
        wire_protocols.extend(ep.wire_protocols.iter().copied());
    }
    if let Some(ip) = &rec.manifest.ingress_profile {
        for p in &ip.wire_protocols {
            if !wire_protocols.contains(p) {
                wire_protocols.push(*p);
            }
        }
    }
    let mut brand = rec.manifest.brand.clone();
    if rec.source == PluginSource::External {
        if let (Some(dir), Some(icon)) = (rec.plugin_dir.as_deref(), brand.icon.as_deref()) {
            if let Some(inlined) = resolve_plugin_brand_icon(dir, icon) {
                brand.icon = Some(inlined);
            }
        }
    }
    PluginItemDto {
        id: rec.manifest.id.clone(),
        name: rec.manifest.name.clone(),
        version: rec.manifest.version.clone(),
        order: 0,
        egress_order: None,
        ingress_order: None,
        kind: rec.manifest.kind,
        transport: rec.manifest.transport,
        source: rec.source,
        enabled: rec.enabled,
        added: rec.added,
        pinned_hash: rec.pinned_hash.clone(),
        overrides_builtin: rec.overrides_builtin,
        short_tagline: brand.short_tagline.clone(),
        brand,
        account_capabilities: rec
            .manifest
            .egress_profile
            .as_ref()
            .map(|p| p.account_capabilities.clone()),
        egress_profile: rec.manifest.egress_profile.clone(),
        ingress_profile: rec.manifest.ingress_profile.clone(),
        reasoning_efforts: rec.manifest.reasoning_efforts.clone().unwrap_or_default(),
        min_qwitch_version: rec.manifest.min_qwitch_version.clone(),
        wire_protocols,
        provides_tools: rec
            .manifest
            .egress_profile
            .as_ref()
            .map(|p| p.provides.tools),
        requires_tools: rec
            .manifest
            .ingress_profile
            .as_ref()
            .map(|p| p.requires.tools),
        permissions: Vec::new(),
        warnings: Vec::new(),
    }
}

fn apply_plugin_permissions(dtos: &mut [PluginItemDto], db: &crate::storage::QwitchDatabase) {
    let Ok(states) = db.list_plugin_states() else {
        return;
    };
    let map: HashMap<&str, &[PluginCapability]> = states
        .iter()
        .map(|s| (s.plugin_id.as_str(), s.permissions.as_slice()))
        .collect();
    for dto in dtos {
        if let Some(perms) = map.get(dto.id.as_str()) {
            dto.permissions = perms.to_vec();
        }
    }
}

pub(crate) struct ExternalEgressComponents {
    pub(crate) transport: Option<Arc<dyn EgressTransport>>,
    pub(crate) discoverer: Option<Arc<dyn crate::plugins::ModelDiscoverer>>,
    pub(crate) tool_adapter: Option<Arc<dyn ToolAdapter>>,
}

/// 为外部 Egress/Hybrid 插件构建出口组件。
///
/// Subprocess 插件只构造**一个** `Arc<SubprocessPluginHost>` 并复用到
/// transport / discoverer / tool_adapter 三个槽位，避免重复实例化状态失同步。
pub(crate) fn build_external_egress_components(
    manifest: &PluginManifest,
    dir: &Path,
    hash: &str,
) -> ExternalEgressComponents {
    if !matches!(manifest.kind, PluginKind::Egress | PluginKind::Hybrid) {
        return ExternalEgressComponents {
            transport: None,
            discoverer: None,
            tool_adapter: None,
        };
    }
    match manifest.transport {
        PluginTransport::Declarative => ExternalEgressComponents {
            transport: DeclarativeEgressPlugin::from_manifest(manifest)
                .ok()
                .map(|p| Arc::new(p) as Arc<dyn EgressTransport>),
            discoverer: None,
            tool_adapter: None,
        },
        PluginTransport::Subprocess => {
            match SubprocessPluginHost::new(manifest.clone(), dir.to_path_buf(), hash.to_string()) {
                Ok(host) => {
                    let host = Arc::new(host);
                    ExternalEgressComponents {
                        transport: Some(Arc::clone(&host) as Arc<dyn EgressTransport>),
                        discoverer: Some(
                            Arc::clone(&host) as Arc<dyn crate::plugins::ModelDiscoverer>
                        ),
                        tool_adapter: Some(host as Arc<dyn ToolAdapter>),
                    }
                }
                Err(_) => ExternalEgressComponents {
                    transport: None,
                    discoverer: None,
                    tool_adapter: None,
                },
            }
        }
        PluginTransport::Builtin => ExternalEgressComponents {
            transport: None,
            discoverer: None,
            tool_adapter: None,
        },
    }
}

pub(crate) fn build_external_egress_transport(
    manifest: &PluginManifest,
    dir: &Path,
    hash: &str,
) -> Option<Arc<dyn EgressTransport>> {
    build_external_egress_components(manifest, dir, hash).transport
}

/// 从清单构建外部入口插件。非入口插件返回 `Ok(None)`；
/// 入口插件目前仅支持声明式 transport（Hybrid 的入口侧同样走声明式），
/// Subprocess/Builtin 入口明确报错。
pub(crate) fn build_external_ingress_plugin(
    manifest: &PluginManifest,
) -> Result<Option<Arc<dyn IngressPlugin>>, String> {
    if !matches!(manifest.kind, PluginKind::Ingress | PluginKind::Hybrid) {
        return Ok(None);
    }
    match manifest.transport {
        PluginTransport::Declarative => DeclarativeIngressPlugin::from_manifest(manifest)
            .map(|p| Some(Arc::new(p) as Arc<dyn IngressPlugin>)),
        PluginTransport::Subprocess | PluginTransport::Builtin => Err(format!(
            "ERR_PLUGIN_TRANSPORT_UNSUPPORTED|{} ({:?})",
            manifest.id, manifest.transport
        )),
    }
}

/// 判断某 Agent 是否存在需要清理的绑定（已挂载或非 Unbound 状态）。
fn binding_needs_unbind(db: &QwitchDatabase, agent_id: &str) -> Result<bool, String> {
    let Some(binding) = db
        .get_stored_agent_bindings()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|b| b.agent_id.as_str() == agent_id)
    else {
        return Ok(false);
    };
    Ok(!binding.mounted_pool_ids.is_empty() || binding.status != AgentBindingStatus::Unbound)
}

/// 停用/卸载入口插件前，若处于 bound/drifted 等状态，先执行 `unbind_and_restore`。
///
/// 返回是否真的执行了还原。失败会阻止后续停用/删除，避免留下半挂载配置。
fn unbind_ingress_before_removal(
    db: &QwitchDatabase,
    plugin: &dyn IngressPlugin,
    master_key: &[u8; 32],
    gateway: &GatewayRuntime,
) -> Result<bool, String> {
    if !binding_needs_unbind(db, plugin.id())? {
        return Ok(false);
    }
    let gw = gateway.runtime_state();
    let pools = db
        .list_pools(master_key, &gateway.cooldown_snapshot())
        .map_err(|e| e.to_string())?;
    plugin.unbind_and_restore(
        db,
        master_key,
        &pools,
        &gw.host,
        gw.port,
        gw.global_proxy_detected,
        None,
    )?;
    Ok(true)
}

fn kind_to_str(kind: PluginKind) -> &'static str {
    match kind {
        PluginKind::Egress => "egress",
        PluginKind::Ingress => "ingress",
        PluginKind::Hybrid => "hybrid",
    }
}

fn source_to_str(source: PluginSource) -> &'static str {
    match source {
        PluginSource::Builtin => "builtin",
        PluginSource::External => "external",
    }
}

/// 广播插件集合变更。
///
/// 主窗口与托盘是两个独立 webview，各自缓存插件目录；命令返回值只会更新
/// 发起方，因此所有插件写命令都必须额外 emit 该事件，让其他窗口重新拉取。
fn emit_plugins_updated(app: &AppHandle) {
    let _ = app.emit("qwitch://plugins-updated", ());
}

/// 某个方向的用户排序（来自 `plugin_orders` 表）。
#[derive(Debug, Default, Clone)]
struct PluginOrders {
    egress: Vec<String>,
    ingress: Vec<String>,
}

fn load_plugin_orders(db: &QwitchDatabase) -> PluginOrders {
    PluginOrders {
        egress: db.list_plugin_orders("egress").unwrap_or_default(),
        ingress: db.list_plugin_orders("ingress").unwrap_or_default(),
    }
}

fn normalize_plugin_direction(direction: &str) -> Result<&'static str, String> {
    match direction {
        "egress" => Ok("egress"),
        "ingress" => Ok("ingress"),
        _ => Err(format!("ERR_PLUGIN_DIRECTION_UNKNOWN|{direction}")),
    }
}

fn list_dtos_from_registry(
    plugins: &std::sync::RwLock<crate::plugins::PluginRegistry>,
    orders: &PluginOrders,
) -> Result<Vec<PluginItemDto>, String> {
    let reg = plugins
        .read()
        .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
    let mut dtos: Vec<PluginItemDto> = reg
        .list_all()
        .into_iter()
        .filter(|r| !crate::domain::is_api_provider_tool_id(&r.manifest.id))
        .map(record_to_dto)
        .collect();
    drop(reg);

    // 默认顺序以内置 manifest 的声明顺序为单一真相源，外部插件按 id 排在后面。
    // 用户排序只在默认顺序之上做「已保存的在前、新增的按默认顺序追加」的合并。
    let builtin_order: HashMap<String, u32> = crate::plugins::registry::builtin_default_manifests()
        .into_iter()
        .enumerate()
        .map(|(index, manifest)| (manifest.id, index as u32))
        .collect();
    dtos.sort_by(|a, b| {
        let rank = |id: &str| builtin_order.get(id).copied().unwrap_or(u32::MAX);
        rank(&a.id).cmp(&rank(&b.id)).then_with(|| a.id.cmp(&b.id))
    });

    let egress_default: Vec<String> = dtos
        .iter()
        .filter(|dto| matches!(dto.kind, PluginKind::Egress | PluginKind::Hybrid))
        .map(|dto| dto.id.clone())
        .collect();
    let ingress_default: Vec<String> = dtos
        .iter()
        .filter(|dto| matches!(dto.kind, PluginKind::Ingress | PluginKind::Hybrid))
        .map(|dto| dto.id.clone())
        .collect();
    let egress_index = order_index(&egress_default, &orders.egress);
    let ingress_index = order_index(&ingress_default, &orders.ingress);

    for dto in &mut dtos {
        dto.egress_order = egress_index.get(&dto.id).copied();
        dto.ingress_order = ingress_index.get(&dto.id).copied();
        dto.order = dto.egress_order.or(dto.ingress_order).unwrap_or(0);
    }
    Ok(dtos)
}

#[tauri::command]
pub async fn list_plugins_cmd(state: State<'_, AppState>) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_LIST_FAILED|{e}"))?
}

#[tauri::command]
pub async fn toggle_plugin_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    plugin_id: String,
    enabled: bool,
) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let gateway = Arc::clone(&state.gateway);
    let master_key = state.master_key;
    let _gate = super::pools::wiring_write_gate().lock().await;
    let dtos = tokio::task::spawn_blocking(move || {
        // API 供应商是账号配置的投影，不是可安装插件；插件中心不得启停它们。
        if crate::domain::is_api_provider_tool_id(&plugin_id) {
            return Err("ERR_PLUGIN_API_PROVIDER_MANAGED_ELSEWHERE".to_string());
        }
        let (kind_str, src_str, added) = {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"))?;
            // T4.5：内置 Egress 与外部插件同权，可停用/恢复。内置插件仍是只读归档
            // （不可物理删除），停用后仍保留 manifest 记录，重新开启即可恢复。
            (
                kind_to_str(rec.manifest.kind),
                source_to_str(rec.source),
                rec.added,
            )
        };
        if !added {
            return Err("ERR_PLUGIN_NOT_ADDED".to_string());
        }

        // 停用入口插件前先还原它写过的客户端配置，避免留下半挂载状态。
        if !enabled {
            let ingress = {
                let reg = plugins
                    .read()
                    .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
                reg.get_registered_ingress_plugin(&plugin_id)
            };
            if let Some(plugin) = ingress {
                unbind_ingress_before_removal(&db, plugin.as_ref(), &master_key, &gateway)?;
            }
            // 停用即回收 daemon 常驻进程：不该让停用插件的子进程继续存活。
            crate::plugins::shutdown_daemon_pools(Some(&plugin_id));
        }

        db.set_plugin_enabled(&plugin_id, kind_str, src_str, enabled)
            .map_err(|e| e.to_string())?;

        {
            let mut reg = plugins
                .write()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            reg.set_enabled(&plugin_id, enabled)?;
            sync_global_registry_snapshot(&reg);
        }

        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok::<Vec<PluginItemDto>, String>(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_TOGGLE_FAILED|{e}"))??;

    // 启停会改变可用工具与入口绑定，立即失效网关路由快照。
    state.gateway.invalidate_routing_snapshot();
    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    Ok(dtos)
}

/// 把内置插件加入用户插件集合；添加即启用。
#[tauri::command]
pub async fn add_plugin_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    plugin_id: String,
) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let _gate = super::pools::wiring_write_gate().lock().await;
    let dtos = tokio::task::spawn_blocking(move || {
        let (kind_str, src_str, is_builtin) = {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"))?;
            (
                kind_to_str(rec.manifest.kind),
                source_to_str(rec.source),
                matches!(rec.source, PluginSource::Builtin),
            )
        };
        if !is_builtin {
            return Err("ERR_PLUGIN_EXTERNAL_USE_IMPORT".to_string());
        }
        if crate::domain::is_api_provider_tool_id(&plugin_id) {
            return Err("ERR_PLUGIN_API_PROVIDER_PAGE".to_string());
        }
        db.set_plugin_added(&plugin_id, kind_str, src_str, true)
            .map_err(|e| e.to_string())?;
        {
            let mut reg = plugins
                .write()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            reg.set_added(&plugin_id, true)?;
            sync_global_registry_snapshot(&reg);
        }
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok::<Vec<PluginItemDto>, String>(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_ADD_FAILED|{e}"))??;

    state.gateway.invalidate_routing_snapshot();
    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    Ok(dtos)
}

/// 从用户插件集合移除内置插件：隐藏并停用，保留账号/绑定数据。
#[tauri::command]
pub async fn remove_plugin_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    plugin_id: String,
) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let gateway = Arc::clone(&state.gateway);
    let master_key = state.master_key;
    let _gate = super::pools::wiring_write_gate().lock().await;
    let dtos = tokio::task::spawn_blocking(move || {
        let (kind_str, src_str, is_builtin) = {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"))?;
            (
                kind_to_str(rec.manifest.kind),
                source_to_str(rec.source),
                matches!(rec.source, PluginSource::Builtin),
            )
        };
        if !is_builtin {
            return Err("ERR_PLUGIN_EXTERNAL_USE_UNINSTALL".to_string());
        }
        if crate::domain::is_api_provider_tool_id(&plugin_id) {
            return Err("ERR_PLUGIN_API_PROVIDER_PAGE".to_string());
        }

        // 移除入口插件等同于停用：只要仍处于 bound/drifted 状态就先还原客户端配置。
        // 这里按实际绑定状态判断，而不是按 enabled——否则曾漂移回挂载状态的插件
        // 在移除后会残留 Qwitch 配置。
        {
            let ingress = {
                let reg = plugins
                    .read()
                    .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
                reg.get_registered_ingress_plugin(&plugin_id)
            };
            if let Some(plugin) = ingress {
                unbind_ingress_before_removal(&db, plugin.as_ref(), &master_key, &gateway)?;
            }
        }

        db.set_plugin_added(&plugin_id, kind_str, src_str, false)
            .map_err(|e| e.to_string())?;
        // 移除后不再保留该插件的排序孤儿记录。
        let _ = db.delete_plugin_orders_for(&plugin_id);
        {
            let mut reg = plugins
                .write()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            reg.set_added(&plugin_id, false)?;
            sync_global_registry_snapshot(&reg);
        }
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok::<Vec<PluginItemDto>, String>(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_REMOVE_FAILED|{e}"))??;

    state.gateway.invalidate_routing_snapshot();
    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    Ok(dtos)
}

/// 清理「已移除」插件的残留数据（账号/凭据/模型缓存/能力探针）。
///
/// 只允许对 `added == false` 的内置插件执行；插件记录与停用状态保留，
/// 因此清理后仍能在「添加插件」里重新加入。该操作不可恢复。
#[tauri::command]
pub async fn purge_removed_plugin_data_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    plugin_id: String,
) -> Result<usize, String> {
    let db = Arc::clone(&state.db);
    let gateway = Arc::clone(&state.gateway);
    let plugins = Arc::clone(&state.plugins);
    let purged = tokio::task::spawn_blocking(move || {
        {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"))?;
            if rec.source != PluginSource::Builtin {
                return Err("ERR_PLUGIN_EXTERNAL_UNINSTALL_DIRECTLY".to_string());
            }
            if rec.added {
                return Err("ERR_PLUGIN_PURGE_ONLY_REMOVED".to_string());
            }
        }

        // 账号表可能仍残留历史别名（如 trae / qoder），一并清理。
        let mut tool_ids = vec![plugin_id.clone()];
        if let Some(provider) = crate::providers::find(&plugin_id) {
            tool_ids.extend(provider.aliases.iter().map(|alias| alias.to_string()));
        }

        // 账号删除与关联缓存清理放在同一事务里，避免中途失败留下半清理状态。
        let deleted_ids = db
            .delete_accounts_for_tool_ids(&tool_ids)
            .map_err(|e| e.to_string())?;
        let deleted = deleted_ids.len();
        for account_id in &deleted_ids {
            gateway.forget_account(account_id);
        }

        // 删号已按账号清过一遍；这里再按工具兜底清理历史孤儿缓存。
        for tool_id in &tool_ids {
            let _ = db.delete_discovered_models_for_tool(tool_id);
        }
        let _ = db.delete_capability_probes_for_plugin(&plugin_id);
        let _ = db.delete_plugin_orders_for(&plugin_id);
        Ok::<usize, String>(deleted)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_CLEANUP_FAILED|{e}"))??;

    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    let _ = app.emit("qwitch://account-updated", ());
    let _ = app.emit("qwitch://logs-updated", ());
    Ok(purged)
}

/// 覆盖写入某个方向的展示顺序。
///
/// 前端上移/下移后回传该方向的完整 id 列表；后端校验「全量、无重复、无未知 id」，
/// 避免部分更新把顺序写成空洞。
#[tauri::command]
pub async fn set_plugin_order_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    direction: String,
    ordered_ids: Vec<String>,
) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let dtos = tokio::task::spawn_blocking(move || {
        let direction = normalize_plugin_direction(&direction)?;
        let known: HashSet<String> = {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            reg.list_all()
                .into_iter()
                // 与“已添加”列表保持一致：API 厂商由独立页面管理；未添加的内置插件
                // 不占排序位，重新添加时会按默认顺序追加。
                .filter(|rec| rec.added)
                .filter(|rec| !crate::domain::is_api_provider_tool_id(&rec.manifest.id))
                .filter(|rec| match direction {
                    "egress" => {
                        matches!(rec.manifest.kind, PluginKind::Egress | PluginKind::Hybrid)
                    }
                    _ => matches!(rec.manifest.kind, PluginKind::Ingress | PluginKind::Hybrid),
                })
                .map(|rec| rec.manifest.id.clone())
                .collect()
        };
        let provided: HashSet<String> = ordered_ids.iter().cloned().collect();
        if provided.len() != ordered_ids.len() {
            return Err("ERR_PLUGIN_ORDER_DUPLICATE".to_string());
        }
        if provided != known {
            return Err("ERR_PLUGIN_ORDER_STALE".to_string());
        }
        db.set_plugin_orders(direction, &ordered_ids)
            .map_err(|e| e.to_string())?;
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok::<Vec<PluginItemDto>, String>(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_ORDER_WRITE_FAILED|{e}"))??;

    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    Ok(dtos)
}

/// 清除某个方向的用户排序，回退到内置 manifest 的默认顺序。
#[tauri::command]
pub async fn reset_plugin_order_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    direction: String,
) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let dtos = tokio::task::spawn_blocking(move || {
        let direction = normalize_plugin_direction(&direction)?;
        db.clear_plugin_orders(direction)
            .map_err(|e| e.to_string())?;
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok::<Vec<PluginItemDto>, String>(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_ORDER_RESET_FAILED|{e}"))??;

    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    Ok(dtos)
}

/// 覆盖写入外部插件授权集合；内置插件不需要授权。
#[tauri::command]
pub async fn set_plugin_permissions_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    plugin_id: String,
    permissions: Vec<PluginCapability>,
) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let dtos = tokio::task::spawn_blocking(move || {
        {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"))?;
            if rec.source != PluginSource::External {
                return Err("ERR_PLUGIN_BUILTIN_NO_TRUST".to_string());
            }
        }
        db.set_plugin_permissions(&plugin_id, &permissions)
            .map_err(|e| e.to_string())?;
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_TRUST_WRITE_FAILED|{e}"))??;

    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    Ok(dtos)
}

/// 覆盖安装/升级外部插件时继承旧记录的启用状态，避免用户此前停用的插件被静默重新启用。
fn inherited_external_enabled(existing: Option<&StoredPluginState>) -> bool {
    existing
        .filter(|st| st.source == "external")
        .map(|st| st.enabled)
        .unwrap_or(true)
}

/// 外部插件安装中途失败时的补偿回滚。
///
/// 目录在注册表登记之前就已提交，因此任一后续步骤失败都必须把注册表、状态行与新
/// 目录一起还原，避免出现「命令报错但插件已半安装」的僵尸状态。
///
/// - `db_state_written`：本次是否已写入外部插件状态行；
/// - `saved_restore_snapshot`：覆盖内置前是否保存过恢复快照。
fn rollback_failed_external_install(
    state: &AppState,
    plugin_id: &str,
    data_dir: &Path,
    db_state_written: bool,
    saved_restore_snapshot: bool,
    committed: Option<CommittedPlugin>,
) {
    let mut restored_builtin_kind = None;
    if let Ok(mut reg) = state.plugins.write() {
        reg.remove_external(plugin_id);
        if reg
            .get(plugin_id)
            .is_some_and(|rec| rec.source == PluginSource::Builtin)
        {
            restored_builtin_kind = reg
                .get(plugin_id)
                .map(|rec| kind_to_str(rec.manifest.kind).to_string());
            if let Some(adapter) = state.builtin_adapters.get(plugin_id) {
                if adapter.manifest().is_builtin {
                    reg.register_tool_adapter(plugin_id, Arc::clone(adapter));
                }
            }
        }
        sync_global_registry_snapshot(&reg);
    }

    if db_state_written {
        let restore = if saved_restore_snapshot {
            state
                .db
                .take_builtin_restore_state(plugin_id)
                .ok()
                .flatten()
        } else {
            None
        };
        match (restore, restored_builtin_kind.as_deref()) {
            (Some((added, enabled)), Some(kind)) => {
                let _ = state
                    .db
                    .restore_builtin_plugin_state(plugin_id, kind, added, enabled);
            }
            _ => {
                let _ = state.db.delete_plugin_state(plugin_id);
            }
        }
    } else if saved_restore_snapshot {
        // 尚未写入外部状态行：内置记录仍有效，只需丢弃临时快照。
        let _ = state.db.take_builtin_restore_state(plugin_id);
    }

    if let Some(c) = committed {
        c.restore_backup();
    } else {
        let _ = remove_external_plugin_dir(data_dir, plugin_id);
    }
    state.gateway.invalidate_routing_snapshot();
}

#[tauri::command]
pub async fn install_external_plugin_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    source_path: String,
) -> Result<PluginItemDto, String> {
    let src = Path::new(source_path.trim());
    if !src.exists() {
        return Err(format!("ERR_PLUGIN_PATH_MISSING|{}", src.display()));
    }
    let data_dir = state.host.qwitch_data_dir().map_err(|e| e.to_string())?;

    let builtin_ids: HashSet<String> = {
        let reg = state
            .plugins
            .read()
            .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
        reg.list_all()
            .into_iter()
            .filter(|r| r.source == PluginSource::Builtin || r.overrides_builtin)
            .map(|r| r.manifest.id.clone())
            .collect()
    };

    let src_owned = src.to_path_buf();
    let data_dir_stage = data_dir.clone();
    let builtin_ids_stage = builtin_ids.clone();
    let staged = tokio::task::spawn_blocking(move || {
        if src_owned.is_dir() {
            stage_dir_plugin(&src_owned, &data_dir_stage, &builtin_ids_stage)
        } else if src_owned
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            stage_zip_plugin(&src_owned, &data_dir_stage, &builtin_ids_stage)
        } else if src_owned
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        {
            stage_json_plugin(&src_owned, &data_dir_stage, &builtin_ids_stage)
        } else {
            Err("ERR_PLUGIN_IMPORT_TYPE_UNSUPPORTED".into())
        }
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_STAGE_FAILED|{e}"))??;

    // 入口插件必须在提交前确认可构建，避免装完后才发现 transport 不支持。
    let ingress_plugin = match build_external_ingress_plugin(&staged.manifest) {
        Ok(plugin) => plugin,
        Err(reason) => {
            discard_staged_plugin(&staged);
            return Err(reason);
        }
    };

    // 出口插件同理：无法构建 transport 时若继续安装，会得到一个「已启用但网关只会
    // 拒绝转发」的僵尸插件，用户既用不了也难以自查，因此直接在落盘前中止。
    if matches!(
        staged.manifest.kind,
        PluginKind::Egress | PluginKind::Hybrid
    ) && build_external_egress_transport(
        &staged.manifest,
        &staged.staging_dir,
        &staged.content_hash,
    )
    .is_none()
    {
        discard_staged_plugin(&staged);
        return Err(format!(
            "ERR_PLUGIN_EGRESS_TRANSPORT_UNBUILDABLE|{}",
            staged.manifest.id
        ));
    }

    let locale = crate::i18n::resolve_locale(&super::load_app_settings(&state.db).locale);
    let hash_preview: String = staged.content_hash.chars().take(12).collect();
    let kind_str = format!("{:?}", staged.manifest.kind);
    let transport_str = format!("{:?}", staged.manifest.transport);
    // 确认框必须展示「会执行什么 / 会把凭据发到哪里」：入口命令与 base_url
    let entry_command = staged.manifest.entry.as_ref().map(|e| {
        if e.args.is_empty() {
            e.command.clone()
        } else {
            format!("{} {}", e.command, e.args.join(" "))
        }
    });
    let base_url = staged
        .manifest
        .egress_profile
        .as_ref()
        .and_then(|p| p.declarative_http.as_ref())
        .map(|h| h.base_url.clone());
    let (title, detail) = crate::i18n::plugin_install_dialog(
        locale,
        staged.overrides_builtin,
        &staged.manifest.name,
        &staged.manifest.id,
        &staged.manifest.version,
        &kind_str,
        &transport_str,
        &hash_preview,
        entry_command.as_deref(),
        base_url.as_deref(),
        &staged.unknown_fields,
    );

    let level = if staged.overrides_builtin {
        rfd::MessageLevel::Warning
    } else {
        rfd::MessageLevel::Info
    };
    // 原生模态对话框必须在主线程执行（macOS NSAlert / Windows TaskDialog 均要求）。
    // 与信任确认弹窗一致，刻意不用 rfd 的 AsyncMessageDialog：其 Windows 实现在独立线程
    // 上创建对话框，会失去对主窗口的模态性；插件安装确认同样必须保持模态。
    let (tx, rx) = tokio::sync::oneshot::channel();
    let app_c = app.clone();
    if let Err(e) = app.run_on_main_thread(move || {
        let mut dialog = rfd::MessageDialog::new()
            .set_title(title)
            .set_description(detail)
            .set_level(level)
            .set_buttons(rfd::MessageButtons::YesNo);
        if let Some(win) = app_c.get_webview_window("main") {
            dialog = dialog.set_parent(&win);
        }
        let res = dialog.show();
        let _ = tx.send(res == rfd::MessageDialogResult::Yes);
    }) {
        discard_staged_plugin(&staged);
        return Err(format!("ERR_PLUGIN_INSTALL_DIALOG_FAILED|{e}"));
    }
    let confirmed = match rx.await {
        Ok(v) => v,
        Err(e) => {
            discard_staged_plugin(&staged);
            return Err(format!("ERR_PLUGIN_INSTALL_CONFIRM_FAILED|{e}"));
        }
    };
    if !confirmed {
        discard_staged_plugin(&staged);
        return Err(crate::i18n::plugin_install_cancelled(locale).into());
    }

    let manifest = staged.manifest.clone();
    let hash = staged.content_hash.clone();
    let overrides_builtin = staged.overrides_builtin;
    let unknown_fields = staged.unknown_fields.clone();

    // 覆盖安装须与挂载写路径串行化：若同 ID 已有已挂载的入口插件，先解绑恢复
    // 客户端配置文件，避免替换后原配置文件孤立留在磁盘上指向 Qwitch。
    let _wiring_gate = super::pools::wiring_write_gate().lock().await;
    let existing_ingress = state
        .plugins
        .read()
        .ok()
        .and_then(|reg| reg.get_ingress_plugin(&manifest.id));
    if let Some(existing) = existing_ingress {
        let db_unbind = Arc::clone(&state.db);
        let gateway_unbind = Arc::clone(&state.gateway);
        let master_key = state.master_key;
        let unbind_res = tokio::task::spawn_blocking(move || {
            unbind_ingress_before_removal(
                &db_unbind,
                existing.as_ref(),
                &master_key,
                &gateway_unbind,
            )
        })
        .await
        .map_err(|e| format!("ERR_BACKGROUND_TASK_FAILED|{e}"))?;
        if let Err(err) = unbind_res {
            discard_staged_plugin(&staged);
            return Err(err);
        }
    }

    let data_dir_commit = data_dir.clone();
    let committed =
        tokio::task::spawn_blocking(move || commit_staged_plugin_guarded(staged, &data_dir_commit))
            .await
            .map_err(|e| format!("ERR_PLUGIN_DIR_SUBMIT_FAILED|{e}"))??;
    let final_dir = committed.final_dir.clone();

    let components = build_external_egress_components(&manifest, &final_dir, &hash);
    let transport = components.transport;
    let discoverer = components.discoverer;
    let tool_adapter = components.tool_adapter;
    let existing_state = state
        .db
        .list_plugin_states()
        .ok()
        .and_then(|states| states.into_iter().find(|st| st.plugin_id == manifest.id));
    let install_enabled = inherited_external_enabled(existing_state.as_ref());
    let now = Utc::now().to_rfc3339();
    let stored = StoredPluginState {
        plugin_id: manifest.id.clone(),
        kind: kind_to_str(manifest.kind).to_string(),
        source: "external".to_string(),
        enabled: install_enabled,
        added: true,
        pinned_hash: Some(hash.clone()),
        overrides_builtin,
        migrated_from_v1: false,
        permissions: Vec::new(),
        installed_at: now.clone(),
        updated_at: now,
    };

    // 覆盖内置同 ID 时先快照内置插件当前的用户状态；卸载外部实现后据此恢复，
    // 避免把用户此前「停用/移除」的内置插件静默重新启用。重复覆盖安装时
    // 当前记录已是 External，不再覆盖首份快照。
    let mut saved_restore_snapshot = false;
    if overrides_builtin {
        let is_builtin_slot = state
            .plugins
            .read()
            .ok()
            .and_then(|reg| {
                reg.get(&manifest.id)
                    .map(|rec| rec.source == PluginSource::Builtin)
            })
            .unwrap_or(false);
        if is_builtin_slot {
            let previous = match state.db.list_plugin_states() {
                Ok(states) => states.into_iter().find(|st| st.plugin_id == manifest.id),
                Err(err) => {
                    rollback_failed_external_install(
                        state.inner(),
                        &manifest.id,
                        &data_dir,
                        false,
                        false,
                        Some(committed),
                    );
                    return Err(err.to_string());
                }
            };
            if let Some(previous) = previous {
                if let Err(err) = state.db.save_builtin_restore_state(
                    &manifest.id,
                    previous.added,
                    previous.enabled,
                ) {
                    rollback_failed_external_install(
                        state.inner(),
                        &manifest.id,
                        &data_dir,
                        false,
                        false,
                        Some(committed),
                    );
                    return Err(err.to_string());
                }
                saved_restore_snapshot = true;
            }
        }
    }

    if let Err(err) = state.db.upsert_plugin_state(&stored) {
        rollback_failed_external_install(
            state.inner(),
            &manifest.id,
            &data_dir,
            false,
            saved_restore_snapshot,
            Some(committed),
        );
        return Err(err.to_string());
    }

    let registration: Result<PluginItemDto, String> = (|| {
        let mut reg = state
            .plugins
            .write()
            .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
        // 覆盖安装前先回收旧版本的 daemon 进程，避免新旧两版同时驻留。
        crate::plugins::shutdown_daemon_pools(Some(&manifest.id));
        reg.register_external(manifest.clone(), hash, final_dir, install_enabled)?;
        if let Some(tr) = transport {
            reg.register_egress_transport(tr);
        }
        if let Some(plugin) = ingress_plugin {
            reg.register_ingress_plugin(plugin);
        }
        if let Some(discoverer) = discoverer {
            reg.register_model_discoverer(&manifest.id, discoverer);
        }
        if let Some(adapter) = tool_adapter {
            reg.register_tool_adapter(&manifest.id, adapter);
        }
        sync_global_registry_snapshot(&reg);
        let rec = reg
            .get(&manifest.id)
            .ok_or_else(|| "ERR_PLUGIN_REGISTER_READ_FAILED".to_string())?;
        Ok(record_to_dto(rec))
    })();
    let mut dto = match registration {
        Ok(dto) => {
            committed.commit_cleanup();
            dto
        }
        Err(err) => {
            rollback_failed_external_install(
                state.inner(),
                &manifest.id,
                &data_dir,
                true,
                saved_restore_snapshot,
                Some(committed),
            );
            return Err(err);
        }
    };
    // 同版本覆盖保留既有授权（存储层按 pinned_hash 判定）；新版本或新装为空。
    dto.permissions = state
        .db
        .plugin_permissions(&manifest.id)
        .unwrap_or_default();
    if !unknown_fields.is_empty() {
        dto.warnings.push(format!(
            "ERR_PLUGIN_UNKNOWN_FIELD|{}: {}",
            manifest.id,
            unknown_fields.join(", ")
        ));
    }

    state.gateway.invalidate_routing_snapshot();
    emit_plugins_updated(&app);
    let _ = app.emit("qwitch://pool-workspace-updated", ());
    Ok(dto)
}

#[tauri::command]
pub async fn remove_external_plugin_cmd(
    app: AppHandle,
    state: State<'_, AppState>,
    plugin_id: String,
    purge_accounts: Option<bool>,
) -> Result<Vec<PluginItemDto>, String> {
    let host = Arc::clone(&state.host);
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let gateway = Arc::clone(&state.gateway);
    let builtin_adapters = Arc::clone(&state.builtin_adapters);
    let master_key = state.master_key;
    let _gate = super::pools::wiring_write_gate().lock().await;
    tokio::task::spawn_blocking(move || {
        let mut accounts_purged = false;
        let data_dir = host.qwitch_data_dir().map_err(|e| e.to_string())?;
        let ingress = {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("ERR_PLUGIN_NOT_FOUND|{plugin_id}"))?;
            if rec.source != PluginSource::External {
                return Err("ERR_PLUGIN_BUILTIN_CANNOT_DELETE".into());
            }
            reg.get_registered_ingress_plugin(&plugin_id)
        };
        // 删除插件目录前先还原入口配置；失败则中止卸载。
        if let Some(plugin) = ingress {
            unbind_ingress_before_removal(&db, plugin.as_ref(), &master_key, &gateway)?;
        }
        // 先完成所有可能失败的 DB/注册表步骤，最后再删除插件目录：
        // 此前先删目录，若后续 take_builtin_restore_state/DB 写入失败，会留下
        // 「目录已删但注册表与 plugin_states 仍指向外部插件」的不一致状态。
        let restore_state = db
            .take_builtin_restore_state(&plugin_id)
            .map_err(|e| e.to_string())?;
        let (restored_builtin, restored_kind) = {
            let mut reg = plugins
                .write()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            reg.remove_external(&plugin_id);
            let restored = reg
                .get(&plugin_id)
                .is_some_and(|r| r.source == PluginSource::Builtin);
            if restored {
                // 恢复内置插件被外部覆盖前的状态（用户可能此前已停用/移除）。
                if let Some((added, enabled)) = restore_state {
                    reg.restore_builtin_state(&plugin_id, added, enabled);
                }
                // 外部实现已从磁盘删除，必须重新挂回内置账号适配器，
                // 否则本会话内该工具的导入/额度/签到/切号都会打到已删除目录。
                if let Some(adapter) = builtin_adapters.get(&plugin_id) {
                    if adapter.manifest().is_builtin {
                        reg.register_tool_adapter(&plugin_id, Arc::clone(adapter));
                    }
                }
            }
            sync_global_registry_snapshot(&reg);
            let kind = if restored {
                reg.get(&plugin_id)
                    .map(|r| kind_to_str(r.manifest.kind).to_string())
            } else {
                None
            };
            (restored, kind)
        };

        if restored_builtin {
            if let Some((added, enabled)) = restore_state {
                // 持久化恢复后的状态，否则重启时内置插件会回跳到默认「启用」。
                // 必须按内置插件重建整行：清理外部来源标记、固定哈希、覆盖标记与
                // 已授予权限，避免残留高危权限被后续同哈希外部重装继承。
                let kind = restored_kind.as_deref().unwrap_or("egress");
                db.restore_builtin_plugin_state(&plugin_id, kind, added, enabled)
                    .map_err(|e| e.to_string())?;
            } else {
                db.delete_plugin_state(&plugin_id)
                    .map_err(|e| e.to_string())?;
            }
        } else {
            db.delete_plugin_state(&plugin_id)
                .map_err(|e| e.to_string())?;
            // 物理卸载：连排序与能力探测缓存一并清理。
            let _ = db.delete_plugin_orders_for(&plugin_id);
            let _ = db.delete_capability_probes_for_plugin(&plugin_id);
        }
        // DB 与注册表均已提交后再删插件目录（唯一不可回滚的步骤放在最后）。
        remove_external_plugin_dir(&data_dir, &plugin_id)?;
        // 卸载后立即回收该插件的 daemon 进程，不等待空闲超时。
        crate::plugins::shutdown_daemon_pools(Some(&plugin_id));

        // 用户显式选择「同时删除账号」时才清理；覆盖内置的卸载会恢复内置实现，
        // 账号仍归属恢复后的工具，绝不能删。
        if purge_accounts.unwrap_or(false) && !restored_builtin {
            let mut tool_ids = vec![plugin_id.clone()];
            if let Some(provider) = crate::providers::find(&plugin_id) {
                tool_ids.extend(provider.aliases.iter().map(|alias| alias.to_string()));
            }
            if let Ok(deleted_ids) = db.delete_accounts_for_tool_ids(&tool_ids) {
                for account_id in &deleted_ids {
                    gateway.forget_account(account_id);
                }
            }
            for tool_id in &tool_ids {
                let _ = db.delete_discovered_models_for_tool(tool_id);
            }
            let _ = db.delete_capability_probes_for_plugin(&plugin_id);
            accounts_purged = true;
        }

        // v1 迁移来源的插件还可能在 <data_dir>/adapters/<id> 留有旧目录，并在
        // app_settings 中保留信任记录。不清掉的话，下次启动会重新迁移并自动启用，
        // 表现为「卸载后重启复活」。
        if crate::adapter::is_valid_adapter_id(&plugin_id) {
            let legacy_dir = data_dir.join("adapters").join(&plugin_id);
            crate::adapter::external::invalidate_adapter_hash_cache(&legacy_dir);
            if legacy_dir.exists() {
                let _ = std::fs::remove_dir_all(&legacy_dir);
            }
        }
        let _ = db.update_json_setting(SETTINGS_KEY, |raw| {
            let mut settings = raw
                .and_then(|j| serde_json::from_str::<crate::domain::AppSettingsDto>(j).ok())
                .unwrap_or_default();
            let trusted_before = settings.trusted_adapters.len();
            settings.trusted_adapters.retain(|id| id != &plugin_id);
            let hash_removed = settings.trusted_adapter_hashes.remove(&plugin_id).is_some();
            if settings.trusted_adapters.len() != trusted_before || hash_removed {
                Ok(Some(serde_json::to_string(&settings)?))
            } else {
                Ok(None)
            }
        });
        gateway.invalidate_routing_snapshot();
        emit_plugins_updated(&app);
        let _ = app.emit("qwitch://pool-workspace-updated", ());
        if accounts_purged {
            let _ = app.emit("qwitch://account-updated", ());
            let _ = app.emit("qwitch://logs-updated", ());
        }
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_BACKGROUND_TASK_FAILED|{e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AgentBindingOptions, AgentId};
    use crate::storage::pools::StoredAgentBinding;

    fn binding(
        agent_id: &str,
        mounted_pool_ids: Vec<String>,
        status: AgentBindingStatus,
    ) -> StoredAgentBinding {
        StoredAgentBinding {
            agent_id: AgentId::new(agent_id).expect("valid agent id"),
            mounted_pool_ids,
            default_model_key: None,
            options: AgentBindingOptions::default(),
            status,
            last_hit_at: None,
        }
    }

    #[test]
    fn plugin_direction_normalization_rejects_unknown_direction() {
        assert_eq!(normalize_plugin_direction("egress").unwrap(), "egress");
        assert_eq!(normalize_plugin_direction("ingress").unwrap(), "ingress");
        let err = normalize_plugin_direction("hybrid").unwrap_err();
        assert!(
            err.starts_with("ERR_PLUGIN_DIRECTION_UNKNOWN|hybrid"),
            "{err}"
        );
        assert!(normalize_plugin_direction("").is_err());
    }

    #[test]
    fn plugin_kind_and_source_wire_names_stay_stable() {
        assert_eq!(kind_to_str(PluginKind::Egress), "egress");
        assert_eq!(kind_to_str(PluginKind::Ingress), "ingress");
        assert_eq!(kind_to_str(PluginKind::Hybrid), "hybrid");
        assert_eq!(source_to_str(PluginSource::Builtin), "builtin");
        assert_eq!(source_to_str(PluginSource::External), "external");
    }

    #[test]
    fn overwrite_external_plugin_inherits_previous_enabled_state() {
        let state = |source: &str, enabled: bool| StoredPluginState {
            plugin_id: "demo".into(),
            kind: "ingress".into(),
            source: source.into(),
            enabled,
            added: true,
            pinned_hash: None,
            overrides_builtin: false,
            migrated_from_v1: false,
            permissions: Vec::new(),
            installed_at: "2026-12-04T00:00:00Z".into(),
            updated_at: "2026-12-04T00:00:00Z".into(),
        };
        assert!(inherited_external_enabled(None));
        assert!(inherited_external_enabled(Some(&state("external", true))));
        assert!(!inherited_external_enabled(Some(&state("external", false))));
        assert!(inherited_external_enabled(Some(&state("builtin", false))));
    }

    #[test]
    fn binding_needs_unbind_tracks_mounted_pools_and_non_unbound_status() {
        let dir = std::env::temp_dir().join(format!("qwitch-cmd-plugins-{}", uuid::Uuid::new_v4()));
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open temp db");
        // 无绑定记录：无需还原
        assert!(!binding_needs_unbind(&db, "claude_desktop").unwrap());

        // 已绑定且挂载方案：需要先还原
        db.upsert_agent_binding(&binding(
            "claude_desktop",
            vec!["pool-1".to_string()],
            AgentBindingStatus::Bound,
        ))
        .unwrap();
        assert!(binding_needs_unbind(&db, "claude_desktop").unwrap());

        // 未挂载任何方案且状态为 Unbound：无需还原
        db.upsert_agent_binding(&binding(
            "opencode",
            Vec::new(),
            AgentBindingStatus::Unbound,
        ))
        .unwrap();
        assert!(!binding_needs_unbind(&db, "opencode").unwrap());

        // 未挂载方案但状态非 Unbound（如 drifted）：仍需先还原，避免留下半挂载配置
        db.upsert_agent_binding(&binding(
            "codex_desktop",
            Vec::new(),
            AgentBindingStatus::Drifted,
        ))
        .unwrap();
        assert!(binding_needs_unbind(&db, "codex_desktop").unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_external_ingress_plugin_supports_declarative_hybrid_and_ignores_egress() {
        let egress: PluginManifest = serde_json::from_str(
            r#"{"schemaVersion":2,"id":"demo_egress","name":"Demo","version":"1.0.0","kind":"egress","transport":"declarative"}"#,
        )
        .unwrap();
        assert!(build_external_ingress_plugin(&egress).unwrap().is_none());

        let hybrid: PluginManifest = serde_json::from_str(
            r#"{
                "schemaVersion": 2,
                "id": "demo_hybrid",
                "name": "Demo",
                "version": "1.0.0",
                "kind": "hybrid",
                "transport": "declarative",
                "egressProfile": {
                    "wireProtocols": ["openai_chat"],
                    "declarativeHttp": { "baseUrl": "https://api.example.com" }
                },
                "ingressProfile": {
                    "wireProtocols": ["openai_chat"],
                    "declarativeWiring": {
                        "detect": {
                            "macosConfigPaths": ["~/.demo/config.json"],
                            "windowsConfigPaths": ["%USERPROFILE%\\.demo\\config.json"]
                        },
                        "patch": {
                            "format": "json",
                            "setKeys": { "providers.qwitch.baseURL": "{{baseUrl}}/v1" }
                        }
                    }
                }
            }"#,
        )
        .unwrap();
        let ingress = build_external_ingress_plugin(&hybrid)
            .expect("declarative hybrid 入口必须可构建")
            .expect("hybrid 必须返回入口插件");
        assert_eq!(ingress.id(), "demo_hybrid");
        assert!(
            build_external_egress_transport(&hybrid, &std::env::temp_dir(), "hash").is_some(),
            "declarative hybrid 出口也必须可构建"
        );

        let subprocess_hybrid: PluginManifest = serde_json::from_str(
            r#"{
                "schemaVersion": 2,
                "id": "demo_hybrid_sub",
                "name": "Demo Sub",
                "version": "1.0.0",
                "kind": "hybrid",
                "transport": "subprocess",
                "entry": { "command": "node", "args": ["plugin.mjs"] },
                "egressProfile": { "wireProtocols": ["openai_chat"] },
                "ingressProfile": { "wireProtocols": ["openai_chat"] }
            }"#,
        )
        .unwrap();
        let err = build_external_ingress_plugin(&subprocess_hybrid)
            .err()
            .expect("subprocess hybrid 入口必须被拒绝");
        assert!(
            err.starts_with("ERR_PLUGIN_TRANSPORT_UNSUPPORTED|demo_hybrid_sub"),
            "{err}"
        );
    }
}
