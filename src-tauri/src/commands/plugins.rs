use chrono::Utc;
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::adapter::ToolAdapter;
use crate::domain::{
    AgentBindingStatus, CredentialEnvelope, MemberTier, PoolMember, UpstreamChannel,
    WireProtocolKind,
};
use crate::gateway::ir::{IrMessage, IrPart, IrRequest, IrRole};
use crate::gateway::GatewayRuntime;
use crate::plugins::{
    commit_staged_plugin, discard_staged_plugin, order_index, remove_external_plugin_dir,
    stage_dir_plugin, stage_json_plugin, stage_zip_plugin, sync_global_registry_snapshot,
    BridgeMatrix, CompatibilityEngine, CompatibilityReport, DeclarativeEgressPlugin,
    DeclarativeIngressPlugin, EgressAccountCapabilities, EgressProfile, EgressTransport,
    IngressPlugin, IngressProfile, PluginBrand, PluginCapability, PluginKind, PluginManifest,
    PluginRecord, PluginSource, PluginTransport, ProbeCapabilities, RuntimeStreamingProfile,
    SubprocessPluginHost,
};
use crate::storage::plugins::{StoredCapabilityProbe, StoredPluginState};
use crate::storage::QwitchDatabase;

use super::{AppState, SETTINGS_KEY};

const PROBE_TTL_DAYS: i64 = 7;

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
        short_tagline: rec.manifest.brand.short_tagline.clone(),
        brand: rec.manifest.brand.clone(),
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

pub(crate) fn build_external_egress_transport(
    manifest: &PluginManifest,
    dir: &Path,
    hash: &str,
) -> Option<Arc<dyn EgressTransport>> {
    if !matches!(manifest.kind, PluginKind::Egress | PluginKind::Hybrid) {
        return None;
    }
    match manifest.transport {
        PluginTransport::Declarative => DeclarativeEgressPlugin::from_manifest(manifest)
            .ok()
            .map(|p| Arc::new(p) as Arc<dyn EgressTransport>),
        PluginTransport::Subprocess => {
            SubprocessPluginHost::new(manifest.clone(), dir.to_path_buf(), hash.to_string())
                .ok()
                .map(|p| Arc::new(p) as Arc<dyn EgressTransport>)
        }
        PluginTransport::Builtin => None,
    }
}

/// 为外部 Subprocess Egress/Hybrid 插件构建模型发现器。
///
/// 与 egress host 共用同一 `(plugin_id, pinned_hash)` daemon 池 key，
/// 因此即使各自持有 host 句柄，实际子进程仍会复用。
pub(crate) fn build_external_model_discoverer(
    manifest: &PluginManifest,
    plugin_dir: &std::path::Path,
    pinned_hash: &str,
) -> Option<Arc<dyn crate::plugins::ModelDiscoverer>> {
    if !matches!(manifest.kind, PluginKind::Egress | PluginKind::Hybrid)
        || manifest.transport != PluginTransport::Subprocess
    {
        return None;
    }
    SubprocessPluginHost::new(
        manifest.clone(),
        plugin_dir.to_path_buf(),
        pinned_hash.to_string(),
    )
    .ok()
    .map(|host| Arc::new(host) as Arc<dyn crate::plugins::ModelDiscoverer>)
}

/// 为外部 Subprocess Egress/Hybrid 插件构建账号适配器。
///
/// 与 egress host / discoverer 共用同一 `(plugin_id, pinned_hash)` daemon 池 key，
/// Daemon 模式下实际子进程仍会复用。
pub(crate) fn build_external_tool_adapter(
    manifest: &PluginManifest,
    plugin_dir: &std::path::Path,
    pinned_hash: &str,
) -> Option<Arc<dyn ToolAdapter>> {
    if !matches!(manifest.kind, PluginKind::Egress | PluginKind::Hybrid)
        || manifest.transport != PluginTransport::Subprocess
    {
        return None;
    }
    SubprocessPluginHost::new(
        manifest.clone(),
        plugin_dir.to_path_buf(),
        pinned_hash.to_string(),
    )
    .ok()
    .map(|host| Arc::new(host) as Arc<dyn ToolAdapter>)
}

/// 从清单构建外部入口插件。非入口插件返回 `Ok(None)`；
/// 入口插件的非声明式 transport 明确报错（Phase 2 不支持 Subprocess/Hybrid）。
pub(crate) fn build_external_ingress_plugin(
    manifest: &PluginManifest,
) -> Result<Option<Arc<dyn IngressPlugin>>, String> {
    if !matches!(manifest.kind, PluginKind::Ingress | PluginKind::Hybrid) {
        return Ok(None);
    }
    if manifest.kind == PluginKind::Hybrid {
        return Err(format!("ERR_PLUGIN_HYBRID_UNSUPPORTED|{}", manifest.id));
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
    );

    let level = if staged.overrides_builtin {
        rfd::MessageLevel::Warning
    } else {
        rfd::MessageLevel::Info
    };
    #[cfg(target_os = "macos")]
    let confirmed = {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let app_c = app.clone();
        app.run_on_main_thread(move || {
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
        })
        .map_err(|e| format!("ERR_PLUGIN_INSTALL_DIALOG_FAILED|{e}"))?;
        rx.await
            .map_err(|e| format!("ERR_PLUGIN_INSTALL_CONFIRM_FAILED|{e}"))?
    };
    #[cfg(not(target_os = "macos"))]
    let confirmed = {
        let mut dialog = rfd::AsyncMessageDialog::new()
            .set_title(title)
            .set_description(detail)
            .set_level(level)
            .set_buttons(rfd::MessageButtons::YesNo);
        if let Some(win) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&win);
        }
        dialog.show().await == rfd::MessageDialogResult::Yes
    };
    if !confirmed {
        discard_staged_plugin(&staged);
        return Err(crate::i18n::plugin_install_cancelled(locale).into());
    }

    let manifest = staged.manifest.clone();
    let hash = staged.content_hash.clone();
    let overrides_builtin = staged.overrides_builtin;
    let data_dir_commit = data_dir.clone();
    let final_dir =
        tokio::task::spawn_blocking(move || commit_staged_plugin(staged, &data_dir_commit))
            .await
            .map_err(|e| format!("ERR_PLUGIN_DIR_SUBMIT_FAILED|{e}"))??;

    let transport = build_external_egress_transport(&manifest, &final_dir, &hash);
    let discoverer = build_external_model_discoverer(&manifest, &final_dir, &hash);
    let tool_adapter = build_external_tool_adapter(&manifest, &final_dir, &hash);
    let now = Utc::now().to_rfc3339();
    let stored = StoredPluginState {
        plugin_id: manifest.id.clone(),
        kind: kind_to_str(manifest.kind).to_string(),
        source: "external".to_string(),
        enabled: true,
        added: true,
        pinned_hash: Some(hash.clone()),
        overrides_builtin,
        migrated_from_v1: false,
        permissions: Vec::new(),
        installed_at: now.clone(),
        updated_at: now,
    };

    state
        .db
        .upsert_plugin_state(&stored)
        .map_err(|e| e.to_string())?;

    let mut dto = {
        let mut reg = state
            .plugins
            .write()
            .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
        // 覆盖安装前先回收旧版本的 daemon 进程，避免新旧两版同时驻留。
        crate::plugins::shutdown_daemon_pools(Some(&manifest.id));
        reg.register_external(manifest.clone(), hash, final_dir, true)?;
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
        record_to_dto(rec)
    };
    // 同版本覆盖保留既有授权（存储层按 pinned_hash 判定）；新版本或新装为空。
    dto.permissions = state
        .db
        .plugin_permissions(&manifest.id)
        .unwrap_or_default();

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
) -> Result<Vec<PluginItemDto>, String> {
    let host = Arc::clone(&state.host);
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let gateway = Arc::clone(&state.gateway);
    let builtin_adapters = Arc::clone(&state.builtin_adapters);
    let master_key = state.master_key;
    tokio::task::spawn_blocking(move || {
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
        remove_external_plugin_dir(&data_dir, &plugin_id)?;
        // 卸载后立即回收该插件的 daemon 进程，不等待空闲超时。
        crate::plugins::shutdown_daemon_pools(Some(&plugin_id));
        let restored_builtin = {
            let mut reg = plugins
                .write()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            reg.remove_external(&plugin_id);
            let restored = reg
                .get(&plugin_id)
                .is_some_and(|r| r.source == PluginSource::Builtin);
            if restored {
                // 外部实现已从磁盘删除，必须重新挂回内置账号适配器，
                // 否则本会话内该工具的导入/额度/签到/切号都会打到已删除目录。
                if let Some(adapter) = builtin_adapters.get(&plugin_id) {
                    if adapter.manifest().is_builtin {
                        reg.register_tool_adapter(&plugin_id, Arc::clone(adapter));
                    }
                }
            }
            sync_global_registry_snapshot(&reg);
            restored
        };

        if restored_builtin {
            let _ = db.delete_plugin_state(&plugin_id);
        } else {
            db.delete_plugin_state(&plugin_id)
                .map_err(|e| e.to_string())?;
            // 物理卸载：连排序与能力探测缓存一并清理。
            let _ = db.delete_plugin_orders_for(&plugin_id);
            let _ = db.delete_capability_probes_for_plugin(&plugin_id);
        }

        // v1 迁移来源的插件还可能在 <data_dir>/adapters/<id> 留有旧目录，并在
        // app_settings 中保留信任记录。不清掉的话，下次启动会重新迁移并自动启用，
        // 表现为「卸载后重启复活」。
        if crate::adapter::is_valid_adapter_id(&plugin_id) {
            let legacy_dir = data_dir.join("adapters").join(&plugin_id);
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
        let orders = load_plugin_orders(&db);
        let mut dtos = list_dtos_from_registry(&plugins, &orders)?;
        apply_plugin_permissions(&mut dtos, &db);
        Ok(dtos)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_BACKGROUND_TASK_FAILED|{e}"))?
}

fn is_probe_fresh(verified_at: &str) -> bool {
    let Ok(ts) = chrono::DateTime::parse_from_rfc3339(verified_at) else {
        return false;
    };
    Utc::now()
        .signed_duration_since(ts.with_timezone(&Utc))
        .num_days()
        < PROBE_TTL_DAYS
}

#[tauri::command]
pub async fn check_agent_egress_compatibility_cmd(
    state: State<'_, AppState>,
    agent_id: String,
    egress_plugin_ids: Vec<String>,
) -> Result<HashMap<String, CompatibilityReport>, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    // 兼容判定必须反映网关**当前**的运行时能力：Responses 增量流式开关一旦关闭，
    // Codex 的跨协议文本就会退回整段缓冲，徽标必须跟着变，不能与运行时脱钩。
    let runtime_profile = RuntimeStreamingProfile {
        responses_incremental: state.gateway.responses_streaming(),
        // 私有上游（Trae / Qoder）逐帧转换开关也要反映在徽标上：关掉时它们退回
        // 读全量再转换，正文成块到达，徽标不能继续显示「增量」。
        private_upstream_incremental: crate::gateway::priv_streaming_enabled(),
    };
    tokio::task::spawn_blocking(move || {
        let (ingress, egress_profiles) = {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let ingress = reg
                .ingress_profile(&agent_id)
                .ok_or_else(|| format!("ERR_PLUGIN_INGRESS_NOT_ENABLED|{agent_id}"))?
                .clone();
            let mut egress_profiles = Vec::with_capacity(egress_plugin_ids.len());
            for egress_id in egress_plugin_ids {
                if let Some(egress) = reg.egress_profile(&egress_id) {
                    egress_profiles.push((egress_id, egress.clone()));
                }
            }
            (ingress, egress_profiles)
        };

        let probes = db.list_capability_probes(None).unwrap_or_default();
        let matrix = BridgeMatrix::default_kernel();
        let mut out = HashMap::new();

        for (egress_id, egress) in egress_profiles {
            let probe_caps = probes
                .iter()
                .find(|p| p.egress_plugin_id == egress_id && is_probe_fresh(&p.verified_at))
                .and_then(|p| serde_json::from_str::<ProbeCapabilities>(&p.probe_json).ok());
            let report = CompatibilityEngine::evaluate(
                &ingress,
                &egress,
                probe_caps.as_ref(),
                &matrix,
                runtime_profile,
            );
            out.insert(egress_id, report);
        }

        Ok(out)
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_COMPAT_CHECK_FAILED|{e}"))?
}

/// 构造极轻能力探针请求：基础流式 + 极简 `ping` tool + system prompt。
///
/// 三者同时命中：任何一项不被上游接受，都会在响应里体现，用于实测覆写静态
/// `provides`；不包含图像，避免把昂贵的多模态请求塞进探针。
fn build_probe_request(profile: &EgressProfile, model_id: &str) -> IrRequest {
    let incoming_protocol = profile
        .wire_protocols
        .first()
        .copied()
        .unwrap_or(WireProtocolKind::OpenaiChat);
    let tools = vec![json!({
        "type": "function",
        "function": {
            "name": "qwitch_probe_ping",
            "description": "Return the word ping. Used only as a capability probe.",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }
    })];
    IrRequest {
        incoming_protocol,
        model: model_id.to_string(),
        stream: true,
        system_prompt: Some(
            "You are a connectivity probe. Reply with the single word: ping.".to_string(),
        ),
        messages: vec![IrMessage {
            role: IrRole::User,
            parts: vec![IrPart::Text("ping".to_string())],
        }],
        tools,
        tool_choice: None,
        max_tokens: Some(8),
        temperature: Some(0.0),
        thinking: None,
        session: None,
    }
}

fn probe_member(summary: &crate::domain::AccountSummary, model_id: &str) -> PoolMember {
    PoolMember {
        id: format!("probe:{}", summary.id),
        account_id: summary.id.clone(),
        tool_id: summary.tool_id.clone(),
        label: summary.label.clone(),
        uid_masked: summary.uid_masked.clone(),
        supported_models: vec![model_id.to_string()],
        tier: MemberTier::T1Primary,
        channel: UpstreamChannel::RustNative,
        enabled: true,
        priority: 0,
        quota_percent: 0,
        quota_text: String::new(),
        quota_sort_value: 0.0,
        cooldown_until_ms: None,
        is_active_on_client: Some(false),
        account_status: Some("active".to_string()),
        code_arts_mode: None,
        last_latency_ms: None,
    }
}

/// 把探针响应翻译成能力结论。
///
/// - 2xx：请求同时携带流式、tool 与 system prompt，视为三项均可用；
/// - 400/404/405/415/422：按错误体语义只降级对应能力（覆写静态 `provides`）；
/// - 其它状态（401/403/429/5xx 等）：保留静态声明（返回全空能力 + 错误摘要），
///   交由兼容性引擎判定为 `Unverified`，绝不误判为已验证。
fn classify_probe_response(status: u16, body: &str) -> (ProbeCapabilities, Option<String>) {
    if (200..300).contains(&status) {
        return (
            ProbeCapabilities {
                streaming: Some(true),
                tools: Some(true),
                system_prompt_ok: Some(true),
                vision: None,
            },
            None,
        );
    }

    let client_error = matches!(status, 400 | 404 | 405 | 415 | 422);
    if client_error {
        let lower = body.to_ascii_lowercase();
        let mentions = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
        let mut caps = ProbeCapabilities::default();
        let mut downgraded = false;
        if mentions(&["tool", "function"]) {
            caps.tools = Some(false);
            downgraded = true;
        }
        if mentions(&[
            "system prompt",
            "system message",
            "system role",
            "role: system",
            "system is not",
        ]) {
            caps.system_prompt_ok = Some(false);
            downgraded = true;
        }
        if mentions(&["stream", "event-stream", "sse"]) {
            caps.streaming = Some(false);
            downgraded = true;
        }
        if downgraded {
            return (caps, Some(format!("ERR_PLUGIN_PROBE_MEASURED|{status}")));
        }
    }

    let summary: String = body.chars().take(200).collect();
    (
        ProbeCapabilities::default(),
        Some(format!(
            "能力探针返回 {status}，已保留静态能力声明: {summary}"
        )),
    )
}

/// 真实轻量探针：通过 `EgressTransport` 发往上游并读取响应。
async fn probe_egress_capabilities_with(
    transport: &dyn EgressTransport,
    member: &PoolMember,
    cred: &CredentialEnvelope,
    profile: &EgressProfile,
    model_id: &str,
) -> (ProbeCapabilities, Option<String>) {
    let request = build_probe_request(profile, model_id);
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        transport.send_stream(member, cred, &request, model_id),
    )
    .await;

    let resp = match outcome {
        Ok(Ok(resp)) => resp,
        Ok(Err(e)) => {
            return (
                ProbeCapabilities::default(),
                Some(format!("ERR_PLUGIN_PROBE_FAILED|{e}")),
            );
        }
        Err(_) => {
            return (
                ProbeCapabilities::default(),
                Some("ERR_PLUGIN_PROBE_TIMEOUT".to_string()),
            );
        }
    };

    let status = resp.status().as_u16();
    // 探针只关心状态与少量错误正文，读取上限由网关统一约束。
    let body = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        crate::gateway::read_bounded_response_text(resp, &member.tool_id),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or_default();
    classify_probe_response(status, &body)
}

#[tauri::command]
pub async fn probe_egress_capabilities_cmd(
    state: State<'_, AppState>,
    egress_plugin_id: String,
    model_id: String,
) -> Result<StoredCapabilityProbe, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    let db_lookup = Arc::clone(&db);
    let master_key = state.master_key;
    let probe_id = egress_plugin_id.clone();
    let probe_model = model_id.clone();

    let (profile, transport, credential, cached) = tokio::task::spawn_blocking(move || {
        let (profile, transport) = {
            let reg = plugins
                .read()
                .map_err(|_| "ERR_PLUGIN_REGISTRY_LOCK".to_string())?;
            let profile = reg
                .egress_profile(&probe_id)
                .ok_or_else(|| format!("ERR_PLUGIN_EGRESS_NOT_ENABLED|{probe_id}"))?
                .clone();
            (profile, reg.get_egress_transport(&probe_id))
        };

        // 7 天缓存：成功探针直接复用，失败探针保留重试机会。
        if let Ok(Some(existing)) = db_lookup.get_capability_probe(&probe_id, &probe_model) {
            if is_probe_fresh(&existing.verified_at) && existing.error_summary.is_none() {
                return Ok::<_, String>((profile, transport, None, Some(existing)));
            }
        }

        let credential = db_lookup
            .list_accounts(Some(&probe_id))
            .unwrap_or_default()
            .into_iter()
            .find(|a| a.status == crate::domain::AccountStatus::Active && a.has_api_token)
            .and_then(|summary| {
                db_lookup
                    .get_account_credential(&master_key, &summary.id)
                    .ok()
            });
        Ok((profile, transport, credential, None))
    })
    .await
    .map_err(|e| format!("ERR_PLUGIN_PROBE_TASK_FAILED|{e}"))??;

    if let Some(existing) = cached {
        return Ok(existing);
    }

    let (caps, error_summary) = match (transport, credential) {
        (Some(transport), Some((summary, cred))) => {
            let member = probe_member(&summary, &model_id);
            probe_egress_capabilities_with(transport.as_ref(), &member, &cred, &profile, &model_id)
                .await
        }
        _ if egress_plugin_id == "custom_api_key" => (
            ProbeCapabilities {
                streaming: Some(profile.provides.streaming),
                tools: Some(profile.provides.tools),
                system_prompt_ok: Some(true),
                vision: Some(profile.provides.vision),
            },
            None,
        ),
        _ => (
            ProbeCapabilities::default(),
            Some(format!(
                "未检测到 {} 的活跃在线凭据，已保留静态能力声明",
                egress_plugin_id
            )),
        ),
    };

    let probe = StoredCapabilityProbe {
        egress_plugin_id,
        model_id,
        probe_json: serde_json::to_string(&caps).map_err(|e| e.to_string())?,
        verified_at: Utc::now().to_rfc3339(),
        error_summary,
    };
    let stored = probe.clone();
    tokio::task::spawn_blocking(move || db.upsert_capability_probe(&probe))
        .await
        .map_err(|e| format!("ERR_PLUGIN_PROBE_PERSIST_FAILED|{e}"))?
        .map_err(|e| e.to_string())?;
    Ok(stored)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{AgentBindingOptions, AgentId, CredentialPayload};
    use crate::storage::pools::StoredAgentBinding;
    use async_trait::async_trait;
    use serde_json::json;

    fn test_ingress_manifest(id: &str) -> PluginManifest {
        serde_json::from_value(json!({
            "id": id,
            "name": "T2.3 Probe",
            "version": "1.0.0",
            "kind": "ingress",
            "transport": "declarative",
            "ingressProfile": {
                "wireProtocols": ["openai_chat"],
                "declarativeWiring": {
                    "detect": {
                        "macosConfigPaths": ["~/.t23-probe/config.json"],
                        "windowsConfigPaths": ["%USERPROFILE%\\.t23-probe\\config.json"],
                        "macosProcessPatterns": ["T23Probe"],
                        "windowsExeNames": ["T23Probe.exe"]
                    },
                    "patch": {
                        "format": "json",
                        "targetFileIndex": 0,
                        "setKeys": { "providers.qwitch.baseURL": "{{baseUrl}}/v1" },
                        "driftAssertContains": ["qwitch"]
                    }
                }
            }
        }))
        .expect("valid test manifest")
    }

    #[test]
    fn plugin_dto_carries_brand_profiles_and_compat_metadata() {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "id": "ext_meta",
            "name": "Ext",
            "version": "1.2.3",
            "kind": "egress",
            "transport": "subprocess",
            "brand": {
                "shortTagline": "short",
                "tagline": "long",
                "icon": "data:image/png;base64,AA",
                "accentColor": "#123456"
            },
            "minQwitchVersion": "0.9.14",
            "reasoningEfforts": ["low", "high"],
            "egressProfile": {
                "accountCapabilities": {
                    "supportsQuotaQuery": true,
                    "supportsDailyClaim": false
                }
            }
        }))
        .expect("valid metadata manifest");
        let rec = PluginRecord {
            manifest,
            source: PluginSource::External,
            enabled: true,
            added: true,
            pinned_hash: None,
            overrides_builtin: false,
            plugin_dir: None,
        };

        let dto = record_to_dto(&rec);
        assert_eq!(dto.brand.icon.as_deref(), Some("data:image/png;base64,AA"));
        assert_eq!(dto.brand.accent_color.as_deref(), Some("#123456"));
        assert_eq!(dto.min_qwitch_version.as_deref(), Some("0.9.14"));
        assert_eq!(dto.reasoning_efforts, vec!["low", "high"]);
        let caps = dto.account_capabilities.as_ref().expect("caps");
        assert!(caps.supports_quota_query);
        assert!(!caps.supports_daily_claim);
        assert!(dto.egress_profile.is_some());
        assert!(dto.ingress_profile.is_none());
    }

    /// 出口插件缺少可构建的 transport 时，安装流程必须中止而不是装出僵尸插件。
    #[test]
    fn egress_transport_build_fails_without_declarative_http() {
        let manifest: PluginManifest = serde_json::from_value(json!({
            "id": "zombie_egress",
            "name": "Zombie Egress",
            "version": "1.0.0",
            "kind": "egress",
            "transport": "declarative",
            "egressProfile": { "wireProtocols": ["openai_chat"] }
        }))
        .expect("valid manifest");
        assert!(
            build_external_egress_transport(&manifest, Path::new("/tmp"), "hash").is_none(),
            "缺少 declarativeHttp 的出口插件不应构建出 transport"
        );
    }

    #[test]
    fn bound_ingress_is_unbound_before_disable_or_remove() {
        let root = std::env::temp_dir().join(format!("qwitch_t23_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
        let plugin = DeclarativeIngressPlugin::from_manifest(&test_ingress_manifest("t23_probe"))
            .expect("build ingress plugin");
        let agent_id = AgentId::new("t23_probe").unwrap();
        db.upsert_agent_binding(&StoredAgentBinding {
            agent_id: agent_id.clone(),
            mounted_pool_ids: vec!["pool-1".into()],
            default_model_key: None,
            options: AgentBindingOptions::default(),
            status: AgentBindingStatus::Bound,
            last_hit_at: None,
        })
        .unwrap();

        let gateway = GatewayRuntime::new();
        let restored =
            unbind_ingress_before_removal(&db, &plugin, &[7u8; 32], &gateway).expect("unbind");
        assert!(restored);

        let stored = db
            .get_stored_agent_bindings()
            .unwrap()
            .into_iter()
            .find(|b| b.agent_id == agent_id)
            .expect("binding kept");
        assert!(stored.mounted_pool_ids.is_empty());
        assert_eq!(stored.status, AgentBindingStatus::Unbound);

        assert!(
            !unbind_ingress_before_removal(&db, &plugin, &[7u8; 32], &gateway).unwrap(),
            "已还原后再次调用应为 no-op"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unsupported_ingress_transport_is_rejected() {
        let mut manifest = test_ingress_manifest("t23_probe");
        manifest.transport = PluginTransport::Subprocess;
        let err = build_external_ingress_plugin(&manifest)
            .err()
            .expect("must reject subprocess ingress");
        // 错误码化后文案在词典里，这里断言码本身点名了「不支持」这种契约
        assert!(
            err.contains("ERR_PLUGIN_TRANSPORT_UNSUPPORTED"),
            "unexpected error: {err}"
        );

        manifest.kind = PluginKind::Hybrid;
        manifest.transport = PluginTransport::Declarative;
        let err = build_external_ingress_plugin(&manifest)
            .err()
            .expect("must reject hybrid ingress");
        assert!(
            err.contains("ERR_PLUGIN_HYBRID_UNSUPPORTED"),
            "unexpected error: {err}"
        );
    }

    struct FakeProbeTransport {
        outcome: Result<(u16, String), String>,
    }

    #[async_trait]
    impl EgressTransport for FakeProbeTransport {
        fn id(&self) -> &str {
            "fake_probe"
        }

        async fn send_stream(
            &self,
            _member: &PoolMember,
            _cred: &CredentialEnvelope,
            _ir_req: &IrRequest,
            _upstream_model: &str,
        ) -> Result<reqwest::Response, String> {
            let (status, body) = self.outcome.as_ref().map_err(|e| e.clone())?;
            let http_resp = http::Response::builder()
                .status(reqwest::StatusCode::from_u16(*status).unwrap())
                .header("content-type", "text/event-stream")
                .body(reqwest::Body::from(body.clone()))
                .map_err(|e| e.to_string())?;
            Ok(reqwest::Response::from(http_resp))
        }

        async fn call_buffered(
            &self,
            _member: &PoolMember,
            _cred: &CredentialEnvelope,
            _ir_req: &IrRequest,
            _upstream_model: &str,
        ) -> Result<(u16, String), String> {
            self.outcome.clone()
        }
    }

    fn probe_test_member() -> PoolMember {
        PoolMember {
            id: "probe:acc".into(),
            account_id: "acc".into(),
            tool_id: "acct_sub_test".into(),
            label: "probe".into(),
            uid_masked: "u***1".into(),
            supported_models: vec!["m".into()],
            tier: MemberTier::T1Primary,
            channel: UpstreamChannel::RustNative,
            enabled: true,
            priority: 0,
            quota_percent: 0,
            quota_text: String::new(),
            quota_sort_value: 0.0,
            cooldown_until_ms: None,
            is_active_on_client: Some(false),
            account_status: Some("active".into()),
            code_arts_mode: None,
            last_latency_ms: None,
        }
    }

    fn probe_test_cred() -> CredentialEnvelope {
        CredentialEnvelope {
            tool_id: "acct_sub_test".into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok".into(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        }
    }

    fn probe_test_profile() -> EgressProfile {
        EgressProfile {
            wire_protocols: vec![WireProtocolKind::OpenaiChat],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn successful_probe_marks_stream_tools_and_system_prompt_supported() {
        let transport = FakeProbeTransport {
            outcome: Ok((200, "data: ping\n".into())),
        };
        let (caps, error) = probe_egress_capabilities_with(
            &transport,
            &probe_test_member(),
            &probe_test_cred(),
            &probe_test_profile(),
            "m",
        )
        .await;
        assert_eq!(caps.streaming, Some(true));
        assert_eq!(caps.tools, Some(true));
        assert_eq!(caps.system_prompt_ok, Some(true));
        assert_eq!(caps.vision, None);
        assert!(error.is_none());
    }

    #[tokio::test]
    async fn probe_capability_error_downgrades_only_matching_capability() {
        let transport = FakeProbeTransport {
            outcome: Ok((
                400,
                r#"{"error":{"message":"tools are not supported"}}"#.into(),
            )),
        };
        let (caps, error) = probe_egress_capabilities_with(
            &transport,
            &probe_test_member(),
            &probe_test_cred(),
            &probe_test_profile(),
            "m",
        )
        .await;
        assert_eq!(caps.tools, Some(false));
        assert_eq!(caps.streaming, None);
        assert_eq!(caps.system_prompt_ok, None);
        assert_eq!(caps.vision, None);
        assert!(error.is_some());
    }

    #[tokio::test]
    async fn transient_probe_failure_falls_back_to_static_declaration() {
        for outcome in [
            Ok((401, r#"{"error":"invalid token"}"#.to_string())),
            Err("network down".to_string()),
        ] {
            let transport = FakeProbeTransport { outcome };
            let (caps, error) = probe_egress_capabilities_with(
                &transport,
                &probe_test_member(),
                &probe_test_cred(),
                &probe_test_profile(),
                "m",
            )
            .await;
            assert_eq!(caps.streaming, None);
            assert_eq!(caps.tools, None);
            assert_eq!(caps.system_prompt_ok, None);
            assert_eq!(caps.vision, None);
            assert!(error.is_some());
        }
    }
}
