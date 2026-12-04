use chrono::Utc;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::domain::WireProtocolKind;
use crate::plugins::{
    commit_staged_plugin, discard_staged_plugin, remove_external_plugin_dir, stage_dir_plugin,
    stage_json_plugin, stage_zip_plugin, sync_global_registry_snapshot, BridgeMatrix,
    CompatibilityEngine, CompatibilityReport, DeclarativeEgressPlugin, EgressTransport, PluginKind,
    PluginManifest, PluginRecord, PluginSource, PluginTransport, ProbeCapabilities,
    SubprocessPluginHost,
};
use crate::storage::plugins::{StoredCapabilityProbe, StoredPluginState};

use super::AppState;

const PROBE_TTL_DAYS: i64 = 7;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginItemDto {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: PluginKind,
    pub transport: PluginTransport,
    pub source: PluginSource,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_hash: Option<String>,
    pub overrides_builtin: bool,
    pub short_tagline: String,
    pub wire_protocols: Vec<WireProtocolKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provides_tools: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requires_tools: Option<bool>,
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
        kind: rec.manifest.kind,
        transport: rec.manifest.transport,
        source: rec.source,
        enabled: rec.enabled,
        pinned_hash: rec.pinned_hash.clone(),
        overrides_builtin: rec.overrides_builtin,
        short_tagline: rec.manifest.brand.short_tagline.clone(),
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

fn list_dtos_from_registry(
    plugins: &std::sync::RwLock<crate::plugins::PluginRegistry>,
) -> Result<Vec<PluginItemDto>, String> {
    let reg = plugins.read().map_err(|_| "插件注册表锁异常".to_string())?;
    Ok(reg
        .list_all()
        .into_iter()
        .filter(|r| !crate::domain::is_api_provider_tool_id(&r.manifest.id))
        .map(record_to_dto)
        .collect())
}

#[tauri::command]
pub async fn list_plugins_cmd(state: State<'_, AppState>) -> Result<Vec<PluginItemDto>, String> {
    let plugins = Arc::clone(&state.plugins);
    tokio::task::spawn_blocking(move || list_dtos_from_registry(&plugins))
        .await
        .map_err(|e| format!("读取插件列表任务失败: {e}"))?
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
    let dtos = tokio::task::spawn_blocking(move || {
        let (kind_str, src_str) = {
            let reg = plugins.read().map_err(|_| "插件注册表锁异常".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("找不到插件: {plugin_id}"))?;
            if rec.source == PluginSource::Builtin
                && rec.manifest.kind == PluginKind::Egress
                && !enabled
            {
                return Err("内置工具主插件不可禁用".to_string());
            }
            (kind_to_str(rec.manifest.kind), source_to_str(rec.source))
        };

        db.set_plugin_enabled(&plugin_id, kind_str, src_str, enabled)
            .map_err(|e| e.to_string())?;

        {
            let mut reg = plugins
                .write()
                .map_err(|_| "插件注册表锁异常".to_string())?;
            reg.set_enabled(&plugin_id, enabled)?;
            sync_global_registry_snapshot(&reg);
        }

        list_dtos_from_registry(&plugins)
    })
    .await
    .map_err(|e| format!("切换插件状态任务失败: {e}"))??;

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
        return Err(format!("插件路径不存在: {}", src.display()));
    }
    let data_dir = state.host.qwitch_data_dir().map_err(|e| e.to_string())?;

    let builtin_ids: HashSet<String> = {
        let reg = state
            .plugins
            .read()
            .map_err(|_| "插件注册表锁异常".to_string())?;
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
            Err("仅支持导入插件目录、.zip 压缩包或声明式 .json 文件".into())
        }
    })
    .await
    .map_err(|e| format!("暂存插件任务失败: {e}"))??;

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
        .map_err(|e| format!("调度安装确认框失败: {e}"))?;
        rx.await.map_err(|e| format!("安装确认框执行失败: {e}"))?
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
            .map_err(|e| format!("提交插件目录任务失败: {e}"))??;

    let transport = build_external_egress_transport(&manifest, &final_dir, &hash);
    let now = Utc::now().to_rfc3339();
    let stored = StoredPluginState {
        plugin_id: manifest.id.clone(),
        kind: kind_to_str(manifest.kind).to_string(),
        source: "external".to_string(),
        enabled: true,
        pinned_hash: Some(hash.clone()),
        overrides_builtin,
        migrated_from_v1: false,
        installed_at: now.clone(),
        updated_at: now,
    };

    state
        .db
        .upsert_plugin_state(&stored)
        .map_err(|e| e.to_string())?;

    let dto = {
        let mut reg = state
            .plugins
            .write()
            .map_err(|_| "插件注册表锁异常".to_string())?;
        reg.register_external(manifest.clone(), hash, final_dir, true)?;
        if let Some(tr) = transport {
            reg.register_egress_transport(tr);
        }
        sync_global_registry_snapshot(&reg);
        let rec = reg
            .get(&manifest.id)
            .ok_or_else(|| "注册插件后读取失败".to_string())?;
        record_to_dto(rec)
    };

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
    tokio::task::spawn_blocking(move || {
        let data_dir = host.qwitch_data_dir().map_err(|e| e.to_string())?;
        {
            let reg = plugins.read().map_err(|_| "插件注册表锁异常".to_string())?;
            let rec = reg
                .get(&plugin_id)
                .ok_or_else(|| format!("找不到插件: {plugin_id}"))?;
            if rec.source != PluginSource::External {
                return Err("默认内置插件不可物理删除，请改用「停用」开关".into());
            }
        }
        remove_external_plugin_dir(&data_dir, &plugin_id)?;
        let restored_builtin = {
            let mut reg = plugins
                .write()
                .map_err(|_| "插件注册表锁异常".to_string())?;
            reg.remove_external(&plugin_id);
            let restored = reg
                .get(&plugin_id)
                .is_some_and(|r| r.source == PluginSource::Builtin);
            sync_global_registry_snapshot(&reg);
            restored
        };

        if restored_builtin {
            let _ = db.delete_plugin_state(&plugin_id);
        } else {
            db.delete_plugin_state(&plugin_id)
                .map_err(|e| e.to_string())?;
        }
        let _ = app.emit("qwitch://pool-workspace-updated", ());
        list_dtos_from_registry(&plugins)
    })
    .await
    .map_err(|e| format!("后台任务执行失败: {e}"))?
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
    tokio::task::spawn_blocking(move || {
        let (ingress, egress_profiles) = {
            let reg = plugins.read().map_err(|_| "插件注册表锁异常".to_string())?;
            let ingress = reg
                .ingress_profile(&agent_id)
                .ok_or_else(|| format!("未找到已启用的入口插件: {agent_id}"))?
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
            let report =
                CompatibilityEngine::evaluate(&ingress, &egress, probe_caps.as_ref(), &matrix);
            out.insert(egress_id, report);
        }

        Ok(out)
    })
    .await
    .map_err(|e| format!("兼容性检查任务失败: {e}"))?
}

#[tauri::command]
pub async fn probe_egress_capabilities_cmd(
    state: State<'_, AppState>,
    egress_plugin_id: String,
    model_id: String,
) -> Result<StoredCapabilityProbe, String> {
    let plugins = Arc::clone(&state.plugins);
    let db = Arc::clone(&state.db);
    tokio::task::spawn_blocking(move || {
        let profile = {
            let reg = plugins.read().map_err(|_| "插件注册表锁异常".to_string())?;
            reg.egress_profile(&egress_plugin_id)
                .ok_or_else(|| format!("未找到已启用的出口插件: {egress_plugin_id}"))?
                .clone()
        };

        let has_active_account = db
            .list_accounts(Some(&egress_plugin_id))
            .map(|list| {
                list.iter()
                    .any(|a| a.status == crate::domain::AccountStatus::Active && a.has_api_token)
            })
            .unwrap_or(false);

        let (caps, error_summary) = if has_active_account || egress_plugin_id == "custom_api_key" {
            (
                ProbeCapabilities {
                    streaming: Some(profile.provides.streaming),
                    tools: Some(profile.provides.tools),
                    system_prompt_ok: Some(true),
                    vision: Some(profile.provides.vision),
                },
                None,
            )
        } else {
            (
                ProbeCapabilities::default(),
                Some(format!(
                    "未检测到 {} 的活跃在线凭据，已保留静态能力声明",
                    egress_plugin_id
                )),
            )
        };

        let probe = StoredCapabilityProbe {
            egress_plugin_id,
            model_id,
            probe_json: serde_json::to_string(&caps).map_err(|e| e.to_string())?,
            verified_at: Utc::now().to_rfc3339(),
            error_summary,
        };
        db.upsert_capability_probe(&probe)
            .map_err(|e| e.to_string())?;
        Ok(probe)
    })
    .await
    .map_err(|e| format!("能力探测任务失败: {e}"))?
}
