use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

use crate::adapter::write_private_file_atomic;
use crate::domain::{
    AccountPool, AgentBinding, AgentBindingOptions, AgentBindingStatus, AgentId,
    CredentialEnvelope, PoolMember, WireProtocolKind,
};
use crate::gateway::ir::IrRequest;
use crate::plugins::egress::{EgressTransport, StandardHttpEgress};
use crate::plugins::ingress::{IngressDetectInfo, IngressPlugin};
use crate::plugins::manifest::{DeclarativeWiringSpec, PluginManifest, PluginTransport};
use crate::storage::pools::StoredAgentBinding;
use crate::storage::QwitchDatabase;

pub struct DeclarativeEgressPlugin {
    inner: StandardHttpEgress,
}

impl DeclarativeEgressPlugin {
    pub fn from_manifest(manifest: &PluginManifest) -> Result<Self, String> {
        if manifest.transport != PluginTransport::Declarative {
            return Err(format!("插件 {} transport 不是 declarative", manifest.id));
        }
        let profile = manifest
            .egress_profile
            .as_ref()
            .ok_or_else(|| format!("声明式出口插件 {} 缺少 egressProfile", manifest.id))?;
        let http_spec = profile
            .declarative_http
            .as_ref()
            .ok_or_else(|| format!("声明式出口插件 {} 缺少 declarativeHttp", manifest.id))?;
        let headers: Vec<(String, String)> = http_spec
            .extra_headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let mut inner = StandardHttpEgress::new(manifest.id.clone(), http_spec.base_url.clone())
            .with_headers(headers)
            .with_auth(
                crate::domain::ApiAuthScheme::from_str_lossy(&http_spec.auth_scheme),
                None,
            );
        if let Some(wire) = profile.wire_protocols.first().copied() {
            inner = inner.with_protocol(wire);
        }
        Ok(Self { inner })
    }
}

#[async_trait]
impl EgressTransport for DeclarativeEgressPlugin {
    fn id(&self) -> &str {
        self.inner.id()
    }

    async fn send_stream(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<reqwest::Response, String> {
        self.inner
            .send_stream(member, cred, ir_req, upstream_model)
            .await
    }

    async fn call_buffered(
        &self,
        member: &PoolMember,
        cred: &CredentialEnvelope,
        ir_req: &IrRequest,
        upstream_model: &str,
    ) -> Result<(u16, String), String> {
        self.inner
            .call_buffered(member, cred, ir_req, upstream_model)
            .await
    }
}

#[derive(Debug, Clone)]
pub struct TemplateContext {
    pub base_url: String,
    pub port: u16,
    pub gateway_token: String,
    pub default_model: String,
    pub models_map: Value,
}

pub fn validate_declarative_config_path(raw: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("声明式入口配置路径不能为空".into());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(format!("声明式入口配置路径包含控制字符: {raw}"));
    }
    let normalized = trimmed.replace('\\', "/");
    let rest = normalized
        .strip_prefix("~/")
        .or_else(|| normalized.strip_prefix("%USERPROFILE%/"))
        .or_else(|| normalized.strip_prefix("%APPDATA%/"))
        .or_else(|| normalized.strip_prefix("%LOCALAPPDATA%/"))
        .ok_or_else(|| {
            format!(
                "声明式入口配置路径必须以 ~/、%USERPROFILE%/、%APPDATA%/ 或 %LOCALAPPDATA%/ 开头: {raw}"
            )
        })?;
    let mut has_normal = false;
    for comp in Path::new(rest).components() {
        match comp {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("声明式入口配置路径包含非法遍历或绝对段: {raw}"));
            }
        }
    }
    if !has_normal {
        return Err(format!("声明式入口配置路径缺少有效文件名: {raw}"));
    }
    let ext = Path::new(rest)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("json") | Some("jsonc")) {
        return Err(format!(
            "声明式入口配置路径仅允许 .json 或 .jsonc 文件: {raw}"
        ));
    }
    let norm_lower = normalized.to_ascii_lowercase();
    let rest_lower = rest.to_ascii_lowercase();
    if rest_lower == ".qwitch"
        || rest_lower.starts_with(".qwitch/")
        || rest_lower.contains("/.qwitch/")
        || rest_lower.contains("dev.qwitch.app")
        || rest_lower.contains("application support/qwitch")
        || rest_lower.contains(".local/share/qwitch")
        || ((norm_lower.starts_with("%appdata%/") || norm_lower.starts_with("%localappdata%/"))
            && (rest_lower == "qwitch" || rest_lower.starts_with("qwitch/")))
    {
        return Err(format!(
            "声明式入口配置路径禁止指向 Qwitch 自身数据目录: {raw}"
        ));
    }
    Ok(())
}

fn resolve_anchor_and_rel(
    raw: &str,
    base_dir_override: Option<&Path>,
) -> Result<(PathBuf, PathBuf), String> {
    validate_declarative_config_path(raw)?;
    let normalized = raw.trim().replace('\\', "/");
    let (prefix_kind, rest) = if let Some(rest) = normalized.strip_prefix("~/") {
        ("home", rest)
    } else if let Some(rest) = normalized.strip_prefix("%USERPROFILE%/") {
        ("home", rest)
    } else if let Some(rest) = normalized.strip_prefix("%APPDATA%/") {
        ("appdata", rest)
    } else if let Some(rest) = normalized.strip_prefix("%LOCALAPPDATA%/") {
        ("localappdata", rest)
    } else {
        return Err(format!("声明式入口配置路径缺少受控前缀: {raw}"));
    };

    if let Some(base) = base_dir_override {
        return Ok((base.to_path_buf(), PathBuf::from(rest)));
    }

    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .ok_or_else(|| "无法解析用户主目录（HOME/USERPROFILE 未设置）".to_string())?;
    let anchor = match prefix_kind {
        "appdata" => std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming")),
        "localappdata" => std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Local")),
        _ => home,
    };
    Ok((anchor, PathBuf::from(rest)))
}

pub struct DeclarativeIngressPlugin {
    id: String,
    name: String,
    subtitle: String,
    protocol: WireProtocolKind,
    spec: DeclarativeWiringSpec,
}

impl DeclarativeIngressPlugin {
    pub fn from_manifest(manifest: &PluginManifest) -> Result<Self, String> {
        if manifest.transport != PluginTransport::Declarative {
            return Err(format!("插件 {} transport 不是 declarative", manifest.id));
        }
        let profile = manifest
            .ingress_profile
            .as_ref()
            .ok_or_else(|| format!("声明式入口插件 {} 缺少 ingressProfile", manifest.id))?;
        let spec = profile
            .declarative_wiring
            .clone()
            .ok_or_else(|| format!("声明式入口插件 {} 缺少 declarativeWiring", manifest.id))?;
        let protocol = profile
            .wire_protocols
            .first()
            .copied()
            .unwrap_or(WireProtocolKind::OpenaiChat);
        let subtitle = format!(
            "声明式入口 · {} 补丁",
            spec.patch.format.trim().to_ascii_uppercase()
        );
        Ok(Self {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            subtitle,
            protocol,
            spec,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    fn configured_raw_paths(&self) -> &[String] {
        #[cfg(target_os = "windows")]
        return &self.spec.detect.windows_config_paths;
        #[cfg(not(target_os = "windows"))]
        return &self.spec.detect.macos_config_paths;
    }

    fn resolve_path_checked(
        raw: &str,
        base_dir_override: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let (anchor, rel) = resolve_anchor_and_rel(raw, base_dir_override)?;
        let target = anchor.join(&rel);

        // 沿途检查 anchor 之下的相对路径段与目标本身，拒绝任何符号链接（防止通过链接跳出受控目录）
        let mut probe = anchor.clone();
        for comp in rel.components() {
            probe.push(comp);
            if let Ok(meta) = std::fs::symlink_metadata(&probe) {
                if meta.file_type().is_symlink() {
                    return Err(format!("配置路径包含符号链接: {}", probe.display()));
                }
            }
        }

        // 若 anchor 已存在，对最深已存在祖先做 canonicalize 归属校验
        if anchor.exists() {
            let canonical_anchor =
                std::fs::canonicalize(&anchor).map_err(|e| format!("规范化配置根目录失败: {e}"))?;
            let mut ancestor = target.as_path();
            while !ancestor.exists() {
                match ancestor.parent() {
                    Some(p) => ancestor = p,
                    None => break,
                }
            }
            if ancestor.exists() {
                let canonical_existing = std::fs::canonicalize(ancestor)
                    .map_err(|e| format!("规范化目标路径失败: {e}"))?;
                if !canonical_existing.starts_with(&canonical_anchor) {
                    return Err(format!("目标路径越界: {}", target.display()));
                }
            }
        }

        Ok(target)
    }

    fn configured_paths(&self, base_dir_override: Option<&Path>) -> Vec<PathBuf> {
        self.configured_raw_paths()
            .iter()
            .filter_map(|p| Self::resolve_path_checked(p, base_dir_override).ok())
            .collect()
    }

    pub fn detect(&self, base_dir_override: Option<&Path>) -> IngressDetectInfo {
        let files = self.configured_paths(base_dir_override);
        let installed = base_dir_override.is_some()
            || files
                .iter()
                .any(|p| p.exists() || p.parent().is_some_and(|dir| dir.exists()));
        let primary_display = files
            .first()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        IngressDetectInfo {
            primary_display,
            files,
            installed,
            version: "declarative".into(),
        }
    }

    fn target_path(&self, base_dir_override: Option<&Path>) -> Result<PathBuf, String> {
        let idx = self.spec.patch.target_file_index;
        let raw_path = self
            .configured_raw_paths()
            .get(idx)
            .ok_or_else(|| format!("声明式入口 {} 缺少目标配置文件索引 {idx}", self.id))?;
        Self::resolve_path_checked(raw_path, base_dir_override)
    }

    fn ensure_supported_format(&self) -> Result<(), String> {
        let format_lower = self.spec.patch.format.trim().to_ascii_lowercase();
        if !matches!(format_lower.as_str(), "json" | "jsonc") {
            return Err(format!(
                "声明式入口 {} 暂不支持格式 {}（目前支持 json / jsonc）",
                self.id, self.spec.patch.format
            ));
        }
        Ok(())
    }

    fn render_patched_value(&self, ctx: &TemplateContext, target: &Path) -> Result<Value, String> {
        self.ensure_supported_format()?;
        let mut doc = if target.exists() {
            let raw = std::fs::read_to_string(target)
                .map_err(|e| format!("读取配置 {} 失败: {e}", target.display()))?;
            let stripped = strip_jsonc_comments(&raw);
            if stripped.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&stripped)
                    .map_err(|e| format!("解析 JSON/JSONC 配置 {} 失败: {e}", target.display()))?
            }
        } else {
            json!({})
        };

        for (dotted_key, tpl_val) in &self.spec.patch.set_keys {
            let rendered = render_template_value(tpl_val, ctx);
            apply_dotted_json_patch(&mut doc, dotted_key, rendered);
        }
        Ok(doc)
    }

    pub fn apply_patch_to_disk(
        &self,
        ctx: &TemplateContext,
        base_dir_override: Option<&Path>,
    ) -> Result<PathBuf, String> {
        let target = self.target_path(base_dir_override)?;
        let doc = self.render_patched_value(ctx, &target)?;
        let serialized =
            serde_json::to_string_pretty(&doc).map_err(|e| format!("序列化配置失败: {e}"))?;
        write_private_file_atomic(&target, serialized.as_bytes()).map_err(|e| e.to_string())?;
        Ok(target)
    }

    fn template_context(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
    ) -> TemplateContext {
        let exposed = crate::domain::compute_ingress_exposed_models(
            None,
            mounted_pool_ids,
            default_model_key,
            all_pools,
            chrono::Utc::now().timestamp_millis(),
        );
        let mut models_map = serde_json::Map::new();
        for m in &exposed {
            models_map.insert(
                m.wire_model_id.clone(),
                json!({ "name": m.display_name.clone() }),
            );
        }
        let default_model = exposed
            .iter()
            .find(|m| m.is_default)
            .or_else(|| exposed.first())
            .map(|m| m.wire_model_id.clone())
            .unwrap_or_else(|| "coding-main/deepseek-v4-pro".into());
        TemplateContext {
            base_url: format!("http://{host}:{port}"),
            port,
            gateway_token: crate::agent_wiring::agent_token_for_id(&self.id),
            default_model,
            models_map: Value::Object(models_map),
        }
    }

    pub fn check_drift(&self, port: u16, base_dir_override: Option<&Path>) -> Option<String> {
        let files = self.configured_paths(base_dir_override);
        let target = files.get(self.spec.patch.target_file_index)?;
        let content = std::fs::read_to_string(target).unwrap_or_default();
        let port_str = port.to_string();
        for assertion in &self.spec.patch.drift_assert_contains {
            let expected = assertion.replace("{{port}}", &port_str);
            if !content.contains(&expected) {
                return Some(format!(
                    "检测到 {} 配置缺少 `{expected}`，建议重新同步写入",
                    self.name
                ));
            }
        }
        None
    }

    pub fn is_running_in_snapshot(&self, snapshot: &str) -> bool {
        #[cfg(target_os = "windows")]
        let patterns = &self.spec.detect.windows_exe_names;
        #[cfg(not(target_os = "windows"))]
        let patterns = &self.spec.detect.macos_process_patterns;

        let lower = snapshot.to_ascii_lowercase();
        patterns
            .iter()
            .any(|p| !p.is_empty() && lower.contains(&p.to_ascii_lowercase()))
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        if snapshot.is_empty() {
            return Vec::new();
        }
        let mut pids = Vec::new();
        #[cfg(target_os = "macos")]
        {
            for line in snapshot.lines() {
                let trimmed = line.trim_start();
                if trimmed.is_empty()
                    || !self
                        .spec
                        .detect
                        .macos_process_patterns
                        .iter()
                        .any(|p| !p.is_empty() && trimmed.contains(p))
                {
                    continue;
                }
                if let Some(pid_token) = trimmed.split_whitespace().next() {
                    if let Ok(pid) = pid_token.parse::<u32>() {
                        pids.push(pid);
                    }
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let exes = &self.spec.detect.windows_exe_names;
            for line in snapshot.lines() {
                let trimmed = line.trim();
                if !trimmed.starts_with('"') {
                    continue;
                }
                let mut cols = trimmed.split(',');
                let img = cols.next().map(|c| c.trim_matches('"')).unwrap_or("");
                if !exes.iter().any(|exe| img.eq_ignore_ascii_case(exe)) {
                    continue;
                }
                if let Some(pid_col) = cols.next() {
                    if let Ok(pid) = pid_col.trim_matches('"').trim().parse::<u32>() {
                        pids.push(pid);
                    }
                }
            }
        }
        pids.sort_unstable();
        pids.dedup();
        pids
    }

    fn snippet_pair(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
    ) -> (String, String) {
        let before = self
            .target_path(None)
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let ctx = self.template_context(mounted_pool_ids, default_model_key, all_pools, host, port);
        let after = self
            .target_path(None)
            .ok()
            .and_then(|target| self.render_patched_value(&ctx, &target).ok())
            .and_then(|doc| serde_json::to_string_pretty(&doc).ok())
            .unwrap_or_default();
        (before, after)
    }

    fn existing_options(&self, db: &QwitchDatabase) -> AgentBindingOptions {
        db.get_stored_agent_bindings()
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .find(|b| b.agent_id.as_str() == self.id)
                    .map(|b| b.options)
            })
            .unwrap_or_default()
    }

    fn build_binding_dto(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        base_dir_override: Option<&Path>,
    ) -> AgentBinding {
        let (before_snippet, after_snippet) = self.snippet_pair(
            &stored.mounted_pool_ids,
            stored.default_model_key.as_deref(),
            all_pools,
            host,
            port,
        );
        let drift_reason = self.check_drift(port, base_dir_override);
        let status = if stored.mounted_pool_ids.is_empty() {
            AgentBindingStatus::Unbound
        } else if drift_reason.is_some() {
            AgentBindingStatus::Drifted
        } else {
            stored.status
        };
        let snapshot = crate::agent_wiring::take_process_snapshot();
        AgentBinding {
            agent_id: stored.agent_id.clone(),
            name: self.name.clone(),
            subtitle: self.subtitle.clone(),
            protocol: self.protocol,
            config_path: self
                .target_path(base_dir_override)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default(),
            installed: self.detect(base_dir_override).installed,
            running: snapshot
                .as_deref()
                .is_some_and(|s| self.is_running_in_snapshot(s)),
            version: "declarative".into(),
            status,
            mounted_pool_ids: stored.mounted_pool_ids.clone(),
            default_model_key: stored.default_model_key.clone(),
            drift_reason,
            proxy_warning: None,
            restart_hint: (status == AgentBindingStatus::NeedsRestart)
                .then(|| "配置已更新，重启目标客户端后生效".into()),
            last_hit_at: stored.last_hit_at.clone(),
            options: stored.options.clone(),
            gateway_token: Some(crate::agent_wiring::agent_token_for_id(&self.id)),
            before_snippet,
            after_snippet,
        }
    }
}

impl IngressPlugin for DeclarativeIngressPlugin {
    fn id(&self) -> &str {
        &self.id
    }

    fn display_name(&self) -> &str {
        &self.name
    }

    fn subtitle(&self) -> &str {
        &self.subtitle
    }

    fn protocol(&self) -> WireProtocolKind {
        self.protocol
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions::default()
    }

    fn build_snippets(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _options: &AgentBindingOptions,
        _is_drifted: bool,
    ) -> (String, String) {
        self.snippet_pair(mounted_pool_ids, default_model_key, all_pools, host, port)
    }

    fn is_running_in_snapshot(&self, snapshot: &str) -> bool {
        DeclarativeIngressPlugin::is_running_in_snapshot(self, snapshot)
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        DeclarativeIngressPlugin::pids_in_snapshot(self, snapshot)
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
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        let target = self.target_path(base_dir_override)?;
        let existed = target.exists();
        let original = if existed {
            std::fs::read(&target).ok()
        } else {
            None
        };
        db.save_agent_stash(
            master_key,
            &self.id,
            &target.to_string_lossy(),
            existed,
            original.as_deref(),
        )
        .map_err(|e| e.to_string())?;

        let ctx = self.template_context(mounted_pool_ids, default_model_key, all_pools, host, port);
        self.apply_patch_to_disk(&ctx, base_dir_override)?;

        let snapshot = crate::agent_wiring::take_process_snapshot();
        let running_pids = snapshot
            .as_deref()
            .map(|s| self.pids_in_snapshot(s))
            .unwrap_or_default();
        let mut stored_options = options.clone();
        let status = if running_pids.is_empty() {
            stored_options.pending_restart_pids = None;
            AgentBindingStatus::Bound
        } else {
            stored_options.pending_restart_pids = Some(running_pids);
            AgentBindingStatus::NeedsRestart
        };
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(&self.id)?,
            mounted_pool_ids: mounted_pool_ids.to_vec(),
            default_model_key: default_model_key.map(ToOwned::to_owned),
            options: stored_options,
            status,
            last_hit_at: None,
        };
        db.upsert_agent_binding(&stored)
            .map_err(|e| e.to_string())?;
        Ok(self.build_binding_dto(&stored, all_pools, host, port, base_dir_override))
    }

    fn clear_wiring(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        mode: &str,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        if mode != "force" {
            return self.unbind_and_restore(
                db,
                master_key,
                all_pools,
                host,
                port,
                false,
                base_dir_override,
            );
        }

        if let Ok(target) = self.target_path(base_dir_override) {
            if let Ok(raw) = std::fs::read_to_string(&target) {
                let stripped = strip_jsonc_comments(&raw);
                if let Ok(mut doc) = serde_json::from_str::<Value>(&stripped) {
                    for dotted_key in self.spec.patch.set_keys.keys() {
                        remove_dotted_json_key(&mut doc, dotted_key);
                    }
                    let serialized = serde_json::to_string_pretty(&doc)
                        .map_err(|e| format!("序列化配置失败: {e}"))?;
                    write_private_file_atomic(&target, serialized.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
            }
        }

        let _ = db.delete_agent_stashes(&self.id);
        let mut options = self.existing_options(db);
        options.pending_restart_pids = None;
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(&self.id)?,
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options,
            status: AgentBindingStatus::Unbound,
            last_hit_at: None,
        };
        db.upsert_agent_binding(&stored)
            .map_err(|e| e.to_string())?;
        Ok(self.build_binding_dto(&stored, all_pools, host, port, base_dir_override))
    }

    fn unbind_and_restore(
        &self,
        db: &QwitchDatabase,
        master_key: &[u8; 32],
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        let stashes = db
            .get_agent_stashes(master_key, &self.id)
            .map_err(|e| e.to_string())?;
        for item in &stashes {
            let p = PathBuf::from(&item.file_path);
            if item.original_existed {
                if let Some(bytes) = &item.original_content {
                    write_private_file_atomic(&p, bytes).map_err(|e| e.to_string())?;
                }
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
        let _ = db.delete_agent_stashes(&self.id);

        let mut options = self.existing_options(db);
        options.pending_restart_pids = None;
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(&self.id)?,
            mounted_pool_ids: Vec::new(),
            default_model_key: None,
            options,
            status: AgentBindingStatus::Unbound,
            last_hit_at: None,
        };
        db.upsert_agent_binding(&stored)
            .map_err(|e| e.to_string())?;
        Ok(self.build_binding_dto(&stored, all_pools, host, port, base_dir_override))
    }

    fn restart_client(&self, _options: &AgentBindingOptions) -> Result<String, String> {
        Err(format!(
            "声明式入口 {} 不支持自动重启客户端，请手动重启后生效",
            self.name
        ))
    }
}

pub fn render_template_value(tpl: &Value, ctx: &TemplateContext) -> Value {
    match tpl {
        Value::String(s) => {
            if s.trim() == "{{modelsMap}}" {
                return ctx.models_map.clone();
            }
            let replaced = s
                .replace("{{baseUrl}}", &ctx.base_url)
                .replace("{{port}}", &ctx.port.to_string())
                .replace("{{gatewayToken}}", &ctx.gateway_token)
                .replace("{{defaultModel}}", &ctx.default_model);
            Value::String(replaced)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| render_template_value(item, ctx))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), render_template_value(v, ctx));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

pub fn strip_jsonc_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escape = false;

    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }

        if c == '"' {
            in_string = true;
            out.push(c);
            continue;
        }

        if c == '/' {
            match chars.peek() {
                Some('/') => {
                    chars.next();
                    for nc in chars.by_ref() {
                        if nc == '\n' {
                            out.push('\n');
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '*' && chars.peek() == Some(&'/') {
                            chars.next();
                            break;
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }

        out.push(c);
    }

    out
}

pub fn apply_dotted_json_patch(doc: &mut Value, dotted_key: &str, value: Value) {
    let parts: Vec<&str> = dotted_key.split('.').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return;
    }
    if !doc.is_object() {
        *doc = json!({});
    }
    let mut cur = doc;
    for part in &parts[..parts.len() - 1] {
        let obj = cur.as_object_mut().expect("object");
        let entry = obj.entry((*part).to_string()).or_insert_with(|| json!({}));
        if !entry.is_object() {
            *entry = json!({});
        }
        cur = entry;
    }
    if let Some(obj) = cur.as_object_mut() {
        obj.insert(parts[parts.len() - 1].to_string(), value);
    }
}

/// 删除点分键对应的 JSON 值（仅清理叶子，不主动回收空的父对象）。
pub fn remove_dotted_json_key(doc: &mut Value, dotted_key: &str) {
    let parts: Vec<&str> = dotted_key.split('.').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return;
    }
    let mut cur = doc;
    for part in &parts[..parts.len() - 1] {
        let Some(next) = cur.get_mut(*part) else {
            return;
        };
        cur = next;
    }
    if let Some(obj) = cur.as_object_mut() {
        obj.remove(parts[parts.len() - 1]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::manifest::{
        DeclarativeWiringDetect, DeclarativeWiringPatch, IngressProfile, PluginBrand, PluginKind,
    };
    use std::collections::HashMap;

    fn sample_declarative_ingress() -> PluginManifest {
        let mut set_keys = HashMap::new();
        set_keys.insert(
            "providers.qwitch.baseURL".to_string(),
            json!("{{baseUrl}}/v1"),
        );
        set_keys.insert(
            "providers.qwitch.apiKey".to_string(),
            json!("{{gatewayToken}}"),
        );
        set_keys.insert(
            "providers.qwitch.models".to_string(),
            json!("{{modelsMap}}"),
        );

        PluginManifest {
            schema_version: 2,
            id: "qoder_ide".into(),
            name: "Qoder IDE".into(),
            version: "1.0.0".into(),
            kind: PluginKind::Ingress,
            transport: PluginTransport::Declarative,
            platforms: Vec::new(),
            brand: PluginBrand::default(),
            entry: None,
            egress_profile: None,
            ingress_profile: Some(IngressProfile {
                declarative_wiring: Some(DeclarativeWiringSpec {
                    detect: DeclarativeWiringDetect {
                        macos_config_paths: vec!["~/.qoder/config.jsonc".into()],
                        windows_config_paths: vec!["%USERPROFILE%\\.qoder\\config.jsonc".into()],
                        macos_process_patterns: vec!["/Applications/Qoder.app/".into()],
                        windows_exe_names: vec!["Qoder.exe".into()],
                    },
                    patch: DeclarativeWiringPatch {
                        format: "jsonc".into(),
                        target_file_index: 0,
                        set_keys,
                        drift_assert_contains: vec!["qwitch".into(), ":{{port}}".into()],
                    },
                }),
                ..Default::default()
            }),
        }
    }

    #[test]
    fn strips_jsonc_comments_preserving_urls_and_patches_nested_keys() {
        let raw = r#"{
            // comment with http://example.com
            "existing": "https://example.com/v1", /* block comment */
            "keep": true
        }"#;
        let stripped = strip_jsonc_comments(raw);
        let mut val: Value = serde_json::from_str(&stripped).unwrap();
        assert_eq!(val["existing"], "https://example.com/v1");
        apply_dotted_json_patch(
            &mut val,
            "providers.qwitch.baseURL",
            json!("http://127.0.0.1:8187/v1"),
        );
        assert_eq!(val["keep"], true);
        assert_eq!(
            val["providers"]["qwitch"]["baseURL"],
            "http://127.0.0.1:8187/v1"
        );
    }

    #[test]
    fn declarative_ingress_patches_checks_drift_and_matches_process() {
        let root =
            std::env::temp_dir().join(format!("qwitch_decl_ingress_{}", uuid::Uuid::new_v4()));
        let cfg_dir = root.join(".qoder");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.jsonc"),
            "// initial comment\n{\"theme\": \"dark\"}\n",
        )
        .unwrap();

        let plugin =
            DeclarativeIngressPlugin::from_manifest(&sample_declarative_ingress()).unwrap();
        let detect = plugin.detect(Some(&root));
        assert!(detect.installed);

        let ctx = TemplateContext {
            base_url: "http://127.0.0.1:8187".into(),
            port: 8187,
            gateway_token: "qwitch-bind-qoder-dev".into(),
            default_model: "gpt-5.4".into(),
            models_map: json!({ "gpt-5.4": { "name": "GPT-5.4" } }),
        };
        let written = plugin.apply_patch_to_disk(&ctx, Some(&root)).unwrap();
        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&written).unwrap()).unwrap();
        assert_eq!(updated["theme"], "dark");
        assert_eq!(
            updated["providers"]["qwitch"]["baseURL"],
            "http://127.0.0.1:8187/v1"
        );
        assert_eq!(
            updated["providers"]["qwitch"]["models"]["gpt-5.4"]["name"],
            "GPT-5.4"
        );
        assert!(plugin.check_drift(8187, Some(&root)).is_none());
        assert!(plugin.check_drift(9999, Some(&root)).is_some());

        #[cfg(target_os = "macos")]
        assert!(plugin.is_running_in_snapshot("123 /Applications/Qoder.app/Contents/MacOS/Qoder"));
        #[cfg(not(target_os = "macos"))]
        assert!(plugin.is_running_in_snapshot("Qoder.exe 1234"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn declarative_ingress_trait_applies_stashes_clears_and_restores() {
        let root = std::env::temp_dir().join(format!("qwitch_decl_trait_{}", uuid::Uuid::new_v4()));
        let cfg_dir = root.join(".qoder");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let config_path = cfg_dir.join("config.jsonc");
        let original = "// original comment\n{\"theme\": \"dark\"}\n";
        std::fs::write(&config_path, original).unwrap();

        let plugin =
            DeclarativeIngressPlugin::from_manifest(&sample_declarative_ingress()).unwrap();
        let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
        let key = [7u8; 32];
        let pools: Vec<AccountPool> = Vec::new();

        let binding = plugin
            .apply_wiring(
                &db,
                &key,
                &["pool-1".to_string()],
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(&root),
            )
            .expect("apply declarative wiring");
        assert_eq!(binding.agent_id.as_str(), "qoder_ide");
        assert_eq!(binding.mounted_pool_ids, vec!["pool-1".to_string()]);
        assert!(matches!(
            binding.status,
            AgentBindingStatus::Bound | AgentBindingStatus::NeedsRestart
        ));

        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(updated["theme"], "dark");
        assert_eq!(
            updated["providers"]["qwitch"]["baseURL"],
            "http://127.0.0.1:8187/v1"
        );

        // 外部 AgentID 的 stash 必须以原始 ID 落库，并可读回。
        let stashes = db
            .get_agent_stashes(&key, "qoder_ide")
            .expect("read stashes");
        assert_eq!(stashes.len(), 1);
        assert_eq!(
            stashes[0].original_content.as_deref(),
            Some(original.as_bytes())
        );

        let cleared = plugin
            .clear_wiring(
                &db,
                &key,
                "restore",
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(&root),
            )
            .expect("clear declarative wiring");
        assert_eq!(cleared.status, AgentBindingStatus::Unbound);
        assert_eq!(
            std::fs::read_to_string(&config_path).unwrap(),
            original,
            "restore 必须逐字节还原原始配置"
        );

        let stored = db
            .get_stored_agent_bindings()
            .expect("read bindings")
            .into_iter()
            .find(|b| b.agent_id.as_str() == "qoder_ide")
            .expect("external binding persisted");
        assert!(stored.mounted_pool_ids.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validates_declarative_config_paths_against_traversal_and_absolute_escapes() {
        assert!(validate_declarative_config_path(
            "~/Library/Application Support/MyAgent/config.json"
        )
        .is_ok());
        assert!(validate_declarative_config_path("%APPDATA%\\MyAgent\\config.json").is_ok());
        assert!(validate_declarative_config_path("~/../../etc/passwd").is_err());
        assert!(validate_declarative_config_path("/etc/passwd").is_err());
        assert!(
            validate_declarative_config_path(r"C:\Windows\System32\drivers\etc\hosts").is_err()
        );
        assert!(validate_declarative_config_path("%APPDATA%/../evil.json").is_err());
        assert!(validate_declarative_config_path("   ").is_err());
        assert!(validate_declarative_config_path(
            "~/Library/Application Support/qwitch/plugins/p/manifest.json"
        )
        .is_err());
        assert!(
            validate_declarative_config_path("~/.local/share/qwitch/plugins/p/manifest.json")
                .is_err()
        );
        assert!(validate_declarative_config_path("%APPDATA%\\qwitch\\settings.json").is_err());
    }
}
