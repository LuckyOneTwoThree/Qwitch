use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::HashMap;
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
            return Err(format!(
                "ERR_DECLARATIVE_TRANSPORT_REQUIRED|{}",
                manifest.id
            ));
        }
        let profile = manifest
            .egress_profile
            .as_ref()
            .ok_or_else(|| format!("ERR_DECLARATIVE_EGRESS_MISSING_PROFILE|{}", manifest.id))?;
        let http_spec = profile
            .declarative_http
            .as_ref()
            .ok_or_else(|| format!("ERR_DECLARATIVE_EGRESS_MISSING_HTTP|{}", manifest.id))?;
        let headers: Vec<(String, String)> = http_spec
            .extra_headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let inner = StandardHttpEgress::new(manifest.id.clone(), http_spec.base_url.clone())
            .with_headers(headers)
            .with_auth(
                crate::domain::ApiAuthScheme::from_str_lossy(&http_spec.auth_scheme),
                None,
            )
            .with_protocols(profile.wire_protocols.clone());
        Ok(Self { inner })
    }

    #[cfg(test)]
    pub(crate) fn protocol_for(&self, incoming: WireProtocolKind) -> Option<WireProtocolKind> {
        self.inner.protocol_for(incoming)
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
        return Err("ERR_DECLARATIVE_CONFIG_PATH_EMPTY".into());
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(format!("ERR_DECLARATIVE_PATH_CONTROL_CHARS|{raw}"));
    }
    let normalized = trimmed.replace('\\', "/");
    let (prefix, rest) = if let Some(rest) = normalized.strip_prefix("~/") {
        ("~/", rest)
    } else if let Some(rest) = normalized.strip_prefix("%USERPROFILE%/") {
        ("%USERPROFILE%/", rest)
    } else if let Some(rest) = normalized.strip_prefix("%APPDATA%/") {
        ("%APPDATA%/", rest)
    } else if let Some(rest) = normalized.strip_prefix("%LOCALAPPDATA%/") {
        ("%LOCALAPPDATA%/", rest)
    } else {
        return Err(format!("ERR_DECLARATIVE_PATH_PREFIX_REQUIRED|{raw}"));
    };
    let mut segments: Vec<String> = Vec::new();
    for comp in Path::new(rest).components() {
        match comp {
            Component::Normal(seg) => segments.push(seg.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("ERR_DECLARATIVE_PATH_TRAVERSAL|{raw}"));
            }
        }
    }
    if segments.is_empty() {
        return Err(format!("ERR_DECLARATIVE_PATH_NO_FILENAME|{raw}"));
    }
    // 必须先用归一化后的路径做数据目录黑名单检查：
    // `Application Support/./qwitch` 这类冗余段会在 OS 解析后落回 Qwitch 数据目录，
    // 但原始字符串并不包含 `application support/qwitch`，直接匹配会被绕过。
    let rest_normalized = segments.join("/");
    let ext = Path::new(&rest_normalized)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("json") | Some("jsonc")) {
        return Err(format!("ERR_DECLARATIVE_PATH_EXTENSION|{raw}"));
    }
    let rest_lower = rest_normalized.to_ascii_lowercase();
    let norm_lower = format!("{}{}", prefix.to_ascii_lowercase(), rest_lower);
    let is_windows_home_appdata_qwitch = (norm_lower.starts_with("~/")
        || norm_lower.starts_with("%userprofile%/"))
        && (rest_lower.starts_with("appdata/roaming/qwitch/")
            || rest_lower == "appdata/roaming/qwitch"
            || rest_lower.starts_with("appdata/local/qwitch/")
            || rest_lower == "appdata/local/qwitch");
    if rest_lower == ".qwitch"
        || rest_lower.starts_with(".qwitch/")
        || rest_lower.contains("/.qwitch/")
        || rest_lower.contains("dev.qwitch.app")
        || rest_lower.contains("application support/qwitch")
        || rest_lower.contains(".local/share/qwitch")
        || is_windows_home_appdata_qwitch
        || ((norm_lower.starts_with("%appdata%/") || norm_lower.starts_with("%localappdata%/"))
            && (rest_lower == "qwitch" || rest_lower.starts_with("qwitch/")))
    {
        return Err(format!("ERR_DECLARATIVE_PATH_IN_APP_DATA|{raw}"));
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
        return Err(format!("ERR_DECLARATIVE_PATH_UNCONTROLLED|{raw}"));
    };

    if let Some(base) = base_dir_override {
        return Ok((base.to_path_buf(), PathBuf::from(rest)));
    }

    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
        .ok_or_else(|| "ERR_DECLARATIVE_HOME_UNRESOLVED".to_string())?;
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
            return Err(format!(
                "ERR_DECLARATIVE_TRANSPORT_REQUIRED|{}",
                manifest.id
            ));
        }
        let profile = manifest
            .ingress_profile
            .as_ref()
            .ok_or_else(|| format!("ERR_DECLARATIVE_INGRESS_MISSING_PROFILE|{}", manifest.id))?;
        let spec = profile
            .declarative_wiring
            .clone()
            .ok_or_else(|| format!("ERR_DECLARATIVE_INGRESS_MISSING_WIRING|{}", manifest.id))?;
        let protocol = profile
            .wire_protocols
            .first()
            .copied()
            .unwrap_or(WireProtocolKind::OpenaiChat);
        let subtitle = format!(
            "Declarative ingress · {} patch",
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
                    return Err(format!("ERR_CONFIG_PATH_SYMLINK|{}", probe.display()));
                }
            }
        }

        // 若 anchor 已存在，对最深已存在祖先做 canonicalize 归属校验
        if anchor.exists() {
            let canonical_anchor = std::fs::canonicalize(&anchor)
                .map_err(|e| format!("ERR_DECLARATIVE_CONFIG_ROOT_CANONICALIZE_FAILED|{e}"))?;
            let mut ancestor = target.as_path();
            while !ancestor.exists() {
                match ancestor.parent() {
                    Some(p) => ancestor = p,
                    None => break,
                }
            }
            if ancestor.exists() {
                let canonical_existing = std::fs::canonicalize(ancestor)
                    .map_err(|e| format!("ERR_DECLARATIVE_TARGET_PATH_CANONICALIZE_FAILED|{e}"))?;
                if !canonical_existing.starts_with(&canonical_anchor) {
                    return Err(format!("ERR_TARGET_PATH_ESCAPE|{}", target.display()));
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
            .ok_or_else(|| format!("ERR_DECLARATIVE_TARGET_INDEX_MISSING|{} / {idx}", self.id))?;
        Self::resolve_path_checked(raw_path, base_dir_override)
    }

    fn ensure_supported_format(&self) -> Result<(), String> {
        let format_lower = self.spec.patch.format.trim().to_ascii_lowercase();
        if !matches!(format_lower.as_str(), "json" | "jsonc") {
            return Err(format!(
                "ERR_DECLARATIVE_FORMAT_UNSUPPORTED|{} ({})",
                self.id, self.spec.patch.format
            ));
        }
        Ok(())
    }

    fn ensure_not_symlink(target: &Path) -> Result<(), String> {
        if let Ok(meta) = std::fs::symlink_metadata(target) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "ERR_DECLARATIVE_SYMLINK_FORBIDDEN|{}",
                    target.display()
                ));
            }
        }
        Ok(())
    }

    fn render_patched_value(&self, ctx: &TemplateContext, target: &Path) -> Result<Value, String> {
        self.ensure_supported_format()?;
        Self::ensure_not_symlink(target)?;
        let mut doc = if target.exists() {
            let raw = std::fs::read_to_string(target).map_err(|e| {
                format!(
                    "ERR_DECLARATIVE_CONFIG_READ_FAILED|{} / {e}",
                    target.display()
                )
            })?;
            let stripped = strip_jsonc_comments(&raw);
            if stripped.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&stripped).map_err(|e| {
                    format!(
                        "ERR_DECLARATIVE_CONFIG_PARSE_FAILED|{} / {e}",
                        target.display()
                    )
                })?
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
        self.ensure_supported_format()?;
        let target = self.target_path(base_dir_override)?;
        Self::ensure_not_symlink(&target)?;
        let existing = if target.exists() {
            std::fs::read_to_string(&target).map_err(|e| {
                format!(
                    "ERR_DECLARATIVE_CONFIG_READ_FAILED|{} / {e}",
                    target.display()
                )
            })?
        } else {
            String::new()
        };
        // 空配置或只有注释时没有可保留的注释语义，直接走结构化生成；已有配置一律按
        // 字节区间补丁，任何无法安全定位（重复键/语法异常/路径穿过数组）都会中止写入。
        let patched =
            if existing.trim().is_empty() || strip_jsonc_comments(&existing).trim().is_empty() {
                let doc = self.render_patched_value(ctx, &target)?;
                serde_json::to_string_pretty(&doc)
                    .map_err(|e| format!("ERR_DECLARATIVE_CONFIG_SERIALIZE_FAILED|{e}"))?
            } else {
                patch_jsonc_preserving_comments(&existing, &self.rendered_patch_map(ctx))?
            };
        write_private_file_atomic(&target, patched.as_bytes()).map_err(|e| e.to_string())?;
        Ok(target)
    }

    fn rendered_patch_map(&self, ctx: &TemplateContext) -> HashMap<String, Value> {
        self.spec
            .patch
            .set_keys
            .iter()
            .map(|(k, v)| (k.clone(), render_template_value(v, ctx)))
            .collect()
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
        // 必须按原始路径索引解析，不能使用过滤后的 `configured_paths`：
        // 某个路径解析失败会让后续索引整体错位，漂移检查会读错文件。
        let raw_path = self
            .configured_raw_paths()
            .get(self.spec.patch.target_file_index)?;
        let target = Self::resolve_path_checked(raw_path, base_dir_override).ok()?;
        let content = std::fs::read_to_string(target).unwrap_or_default();
        let port_str = port.to_string();
        for assertion in &self.spec.patch.drift_assert_contains {
            let expected = assertion.replace("{{port}}", &port_str);
            if !content.contains(&expected) {
                return Some(format!(
                    "ERR_INGRESS_DECLARATIVE_DRIFT|{} / `{expected}`",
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
                let lower = trimmed.to_ascii_lowercase();
                if trimmed.is_empty()
                    || !self
                        .spec
                        .detect
                        .macos_process_patterns
                        .iter()
                        .any(|p| !p.is_empty() && lower.contains(&p.to_ascii_lowercase()))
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
        base_dir_override: Option<&Path>,
    ) -> (String, String) {
        let before = self
            .target_path(base_dir_override)
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let ctx = self.template_context(mounted_pool_ids, default_model_key, all_pools, host, port);
        let after = if before.trim().is_empty() {
            self.target_path(base_dir_override)
                .ok()
                .and_then(|target| self.render_patched_value(&ctx, &target).ok())
                .and_then(|doc| serde_json::to_string_pretty(&doc).ok())
        } else {
            patch_jsonc_preserving_comments(&before, &self.rendered_patch_map(&ctx)).ok()
        }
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
        running_snapshot: Option<&str>,
    ) -> AgentBinding {
        let (before_snippet, after_snippet) = self.snippet_pair(
            &stored.mounted_pool_ids,
            stored.default_model_key.as_deref(),
            all_pools,
            host,
            port,
            base_dir_override,
        );
        let plan_empty = !stored.mounted_pool_ids.is_empty()
            && stored
                .mounted_pool_ids
                .iter()
                .any(|pid| all_pools.iter().any(|p| p.id == *pid))
            && crate::domain::compute_ingress_exposed_models(
                Some(&stored.agent_id),
                &stored.mounted_pool_ids,
                stored.default_model_key.as_deref(),
                all_pools,
                chrono::Utc::now().timestamp_millis(),
            )
            .is_empty();
        let (status, drift_reason) = if stored.mounted_pool_ids.is_empty() {
            (AgentBindingStatus::Unbound, None)
        } else if plan_empty {
            (AgentBindingStatus::PausedEmptyPlan, None)
        } else {
            let drift = self.check_drift(port, base_dir_override);
            if drift.is_some() {
                (AgentBindingStatus::Drifted, drift)
            } else {
                (stored.status, None)
            }
        };
        let owned_snapshot = if running_snapshot.is_none() {
            crate::agent_wiring::take_process_snapshot()
        } else {
            None
        };
        let eff_snapshot = running_snapshot.or(owned_snapshot.as_deref());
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
            running: eff_snapshot.is_some_and(|s| self.is_running_in_snapshot(s)),
            version: "declarative".into(),
            status,
            mounted_pool_ids: stored.mounted_pool_ids.clone(),
            default_model_key: stored.default_model_key.clone(),
            drift_reason,
            proxy_warning: None,
            restart_hint: (status == AgentBindingStatus::NeedsRestart)
                .then(|| "ERR_INGRESS_DECLARATIVE_RESTART_HINT".into()),
            last_hit_at: stored.last_hit_at.clone(),
            options: stored.options.clone(),
            gateway_token: Some(crate::agent_wiring::agent_token_for_id(&self.id)),
            requires_restart_on_gateway_change: false,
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
        self.snippet_pair(
            mounted_pool_ids,
            default_model_key,
            all_pools,
            host,
            port,
            None,
        )
    }

    fn is_running_in_snapshot(&self, snapshot: &str) -> bool {
        DeclarativeIngressPlugin::is_running_in_snapshot(self, snapshot)
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        DeclarativeIngressPlugin::pids_in_snapshot(self, snapshot)
    }

    fn binding_dto(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> AgentBinding {
        self.build_binding_dto(stored, all_pools, host, port, base_dir_override, None)
    }

    fn binding_dto_with_snapshot(
        &self,
        stored: &StoredAgentBinding,
        all_pools: &[AccountPool],
        host: &str,
        port: u16,
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
        running_snapshot: Option<&str>,
    ) -> AgentBinding {
        self.build_binding_dto(
            stored,
            all_pools,
            host,
            port,
            base_dir_override,
            running_snapshot,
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
        _global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<AgentBinding, String> {
        let target = self.target_path(base_dir_override)?;
        Self::ensure_not_symlink(&target)?;
        let (existed, original) = match std::fs::read(&target) {
            Ok(bytes) => (true, Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (false, None),
            Err(e) => {
                return Err(format!(
                    "ERR_DECLARATIVE_CONFIG_READ_FAILED|{} / {e}",
                    target.display()
                ))
            }
        };
        let had_existing_stash = db
            .get_agent_stashes(master_key, &self.id)
            .map(|list| list.iter().any(|s| s.file_path == target.to_string_lossy()))
            .unwrap_or(false);
        db.save_agent_stash(
            master_key,
            &self.id,
            &target.to_string_lossy(),
            existed,
            original.as_deref(),
        )
        .map_err(|e| e.to_string())?;

        let ctx = self.template_context(mounted_pool_ids, default_model_key, all_pools, host, port);
        if let Err(err) = self.apply_patch_to_disk(&ctx, base_dir_override) {
            if !had_existing_stash {
                let _ = db.delete_agent_stashes(&self.id);
            }
            return Err(err);
        }

        let snapshot = crate::agent_wiring::take_process_snapshot();
        let mut stored_options = options.clone();
        let status = match snapshot.as_deref() {
            Some(s) => {
                let running_pids = self.pids_in_snapshot(s);
                if running_pids.is_empty() {
                    stored_options.pending_restart_pids = None;
                    AgentBindingStatus::Bound
                } else {
                    stored_options.pending_restart_pids = Some(running_pids);
                    AgentBindingStatus::NeedsRestart
                }
            }
            None => {
                // 快照采集失败：保守标记待重启，与 common::apply_agent_wiring 对齐。
                stored_options.pending_restart_pids = None;
                AgentBindingStatus::NeedsRestart
            }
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
        Ok(self.build_binding_dto(
            &stored,
            all_pools,
            host,
            port,
            base_dir_override,
            snapshot.as_deref(),
        ))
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
                if !raw.trim().is_empty() {
                    let keys: Vec<String> = self.spec.patch.set_keys.keys().cloned().collect();
                    let patched = remove_jsonc_keys_preserving_comments(&raw, &keys)?;
                    write_private_file_atomic(&target, patched.as_bytes())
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
        Ok(self.build_binding_dto(&stored, all_pools, host, port, base_dir_override, None))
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
        if stashes.is_empty() {
            if let Ok(target) = self.target_path(base_dir_override) {
                if let Ok(raw) = std::fs::read_to_string(&target) {
                    if !raw.trim().is_empty() {
                        let keys: Vec<String> = self.spec.patch.set_keys.keys().cloned().collect();
                        let patched = remove_jsonc_keys_preserving_comments(&raw, &keys)?;
                        write_private_file_atomic(&target, patched.as_bytes())
                            .map_err(|e| e.to_string())?;
                    }
                }
            }
        } else {
            for item in &stashes {
                let p = PathBuf::from(&item.file_path);
                crate::plugins::ingress::common::verify_no_symlink_components(
                    base_dir_override,
                    &p,
                )
                .map_err(|e| {
                    e.replacen(
                        "ERR_WIRING_SYMLINK_FORBIDDEN|",
                        "ERR_DECLARATIVE_SYMLINK_FORBIDDEN|",
                        1,
                    )
                })?;
                if item.original_existed {
                    if let Some(bytes) = &item.original_content {
                        write_private_file_atomic(&p, bytes).map_err(|e| e.to_string())?;
                    }
                } else {
                    let _ = std::fs::remove_file(&p);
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
        Ok(self.build_binding_dto(&stored, all_pools, host, port, base_dir_override, None))
    }

    fn restart_client(&self, _options: &AgentBindingOptions) -> Result<String, String> {
        Err(format!("ERR_DECLARATIVE_NO_AUTO_RESTART|{}", self.name))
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

/// JSONC 语法树节点：只记录字节区间与对象成员，用于按区间打补丁。
#[derive(Debug, Clone)]
struct JsoncNode {
    start: usize,
    end: usize,
    kind: JsoncKind,
}

#[derive(Debug, Clone)]
enum JsoncKind {
    Object(Vec<JsoncMember>),
    Array,
    Scalar,
}

#[derive(Debug, Clone)]
struct JsoncMember {
    key: String,
    key_start: usize,
    value: JsoncNode,
    /// 该成员之后的逗号字节位置（若存在）。
    comma_after: Option<usize>,
}

struct JsoncParser<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> JsoncParser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_trivia(&mut self) -> Result<(), String> {
        loop {
            while matches!(self.src.get(self.pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                self.pos += 1;
            }
            if self.src[self.pos..].starts_with(b"//") {
                self.pos += 2;
                while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
                    self.pos += 1;
                }
                continue;
            }
            if self.src[self.pos..].starts_with(b"/*") {
                self.pos += 2;
                while self.pos + 1 < self.src.len()
                    && !(self.src[self.pos] == b'*' && self.src[self.pos + 1] == b'/')
                {
                    self.pos += 1;
                }
                if self.pos + 1 >= self.src.len() {
                    return Err("ERR_JSONC_COMMENT_UNCLOSED".into());
                }
                self.pos += 2;
                continue;
            }
            return Ok(());
        }
    }

    fn scan_string(&mut self) -> Result<usize, String> {
        if self.peek() != Some(b'"') {
            return Err("ERR_JSONC_EXPECTED_STRING".into());
        }
        self.pos += 1;
        while let Some(c) = self.peek() {
            match c {
                b'\\' => {
                    self.pos += 1;
                    if self.pos >= self.src.len() {
                        return Err("ERR_JSONC_ESCAPE_INCOMPLETE".into());
                    }
                    self.pos += 1;
                }
                b'"' => {
                    self.pos += 1;
                    return Ok(self.pos);
                }
                b'\n' | b'\r' => return Err("ERR_JSONC_STRING_UNCLOSED".into()),
                _ => self.pos += 1,
            }
        }
        Err("ERR_JSONC_STRING_UNCLOSED".into())
    }

    fn parse_value(&mut self) -> Result<JsoncNode, String> {
        self.skip_trivia()?;
        let start = self.pos;
        match self.peek() {
            Some(b'{') => self.parse_object(),
            Some(b'[') => self.parse_array(),
            Some(b'"') => {
                let end = self.scan_string()?;
                Ok(JsoncNode {
                    start,
                    end,
                    kind: JsoncKind::Scalar,
                })
            }
            Some(_) => {
                while let Some(c) = self.peek() {
                    if matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n' | b'/') {
                        break;
                    }
                    self.pos += 1;
                }
                if self.pos == start {
                    return Err("ERR_JSONC_VALUE_INVALID".into());
                }
                let token = std::str::from_utf8(&self.src[start..self.pos])
                    .map_err(|_| "ERR_DECLARATIVE_JSONC_VALUE_NOT_UTF8".to_string())?;
                serde_json::from_str::<Value>(token)
                    .map_err(|e| format!("ERR_DECLARATIVE_JSONC_VALUE_INVALID|{token} / {e}"))?;
                Ok(JsoncNode {
                    start,
                    end: self.pos,
                    kind: JsoncKind::Scalar,
                })
            }
            None => Err("ERR_JSONC_UNEXPECTED_EOF".into()),
        }
    }

    fn parse_object(&mut self) -> Result<JsoncNode, String> {
        let start = self.pos;
        self.pos += 1; // {
        let mut members: Vec<JsoncMember> = Vec::new();
        loop {
            self.skip_trivia()?;
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsoncNode {
                        start,
                        end: self.pos,
                        kind: JsoncKind::Object(members),
                    });
                }
                Some(b'"') => {
                    let key_start = self.pos;
                    let key_end = self.scan_string()?;
                    let key_raw = std::str::from_utf8(&self.src[key_start..key_end])
                        .map_err(|_| "ERR_DECLARATIVE_JSONC_KEY_NOT_UTF8".to_string())?;
                    let key = serde_json::from_str::<String>(key_raw).map_err(|e| {
                        format!("ERR_DECLARATIVE_JSONC_KEY_INVALID|{key_raw} / {e}")
                    })?;
                    self.skip_trivia()?;
                    if self.peek() != Some(b':') {
                        return Err(format!("ERR_JSONC_MISSING_COLON|{key}"));
                    }
                    self.pos += 1;
                    let value = self.parse_value()?;
                    if members.iter().any(|m| m.key == key) {
                        return Err(format!("ERR_JSONC_DUPLICATE_KEY|{key}"));
                    }
                    self.skip_trivia()?;
                    let mut comma_after = None;
                    if self.peek() == Some(b',') {
                        comma_after = Some(self.pos);
                        self.pos += 1;
                    }
                    members.push(JsoncMember {
                        key,
                        key_start,
                        value,
                        comma_after,
                    });
                    // 尾随逗号允许，但成员之间必须用逗号分隔；去掉 serde 兜底后需自行校验。
                    if comma_after.is_none() && self.peek() != Some(b'}') {
                        return Err("ERR_JSONC_MISSING_COMMA".into());
                    }
                }
                Some(_) => return Err("ERR_JSONC_KEY_NOT_STRING".into()),
                None => return Err("ERR_JSONC_OBJECT_UNCLOSED".into()),
            }
        }
    }

    fn parse_array(&mut self) -> Result<JsoncNode, String> {
        let start = self.pos;
        self.pos += 1; // [
        loop {
            self.skip_trivia()?;
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(JsoncNode {
                    start,
                    end: self.pos,
                    kind: JsoncKind::Array,
                });
            }
            // 数组内部不参与点分键补丁，只需完整解析以保持区间正确。
            self.parse_value()?;
            self.skip_trivia()?;
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsoncNode {
                        start,
                        end: self.pos,
                        kind: JsoncKind::Array,
                    });
                }
                _ => return Err("ERR_JSONC_ARRAY_MISSING_SEPARATOR".into()),
            }
        }
    }
}

fn parse_jsonc_spans(raw: &str) -> Result<JsoncNode, String> {
    if strip_jsonc_comments(raw).trim().is_empty() {
        return Err("ERR_JSONC_EMPTY".into());
    }
    // 不再用 serde 二次校验：标准 JSON 解析器会拒绝 JSONC 的尾随逗号，
    // 而下面的解析器本身已逐值校验标量/键并拒绝重复键，严格度足够。
    let mut parser = JsoncParser::new(raw);
    let node = parser.parse_value()?;
    parser.skip_trivia()?;
    if parser.pos != raw.len() {
        return Err("ERR_JSONC_TRAILING_CONTENT".into());
    }
    Ok(node)
}

fn build_nested_value(path: &[&str], value: Value) -> Value {
    let mut nested = value;
    for part in path.iter().rev() {
        let mut map = serde_json::Map::new();
        map.insert((*part).to_string(), nested);
        nested = Value::Object(map);
    }
    nested
}

fn insert_jsonc_member(
    raw: &str,
    node: &JsoncNode,
    key: &str,
    value: &Value,
) -> Result<String, String> {
    let JsoncKind::Object(members) = &node.kind else {
        return Err("ERR_JSONC_PATH_NOT_OBJECT".into());
    };
    let close = node.end - 1;
    let close_line_start = raw[..close].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let close_prefix = &raw[close_line_start..close];
    // 单行对象（`{ ... }`）的 `}` 不在行首，此时不能把整行前缀当缩进。
    let close_indent = if close_prefix.chars().all(|c| c == ' ' || c == '\t') {
        close_prefix.to_string()
    } else {
        String::new()
    };
    let child_indent = members
        .first()
        .and_then(|first| {
            let line_start = raw[..first.key_start]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let candidate = &raw[line_start..first.key_start];
            (!candidate.is_empty() && candidate.chars().all(|c| c == ' ' || c == '\t'))
                .then(|| candidate.to_string())
        })
        .unwrap_or_else(|| format!("{close_indent}  "));
    let key_json = serde_json::to_string(key).map_err(|e| e.to_string())?;
    let value_json = serde_json::to_string(value).map_err(|e| e.to_string())?;

    if let Some(last) = members.last() {
        let insert_pos = last.comma_after.map(|c| c + 1).unwrap_or(last.value.end);
        let prefix = if last.comma_after.is_some() { "" } else { "," };
        let insertion = format!("{prefix}\n{child_indent}{key_json}: {value_json}");
        Ok(format!(
            "{}{}{}",
            &raw[..insert_pos],
            insertion,
            &raw[insert_pos..]
        ))
    } else {
        let insertion = format!("\n{child_indent}{key_json}: {value_json}\n{close_indent}");
        Ok(format!("{}{}{}", &raw[..close], insertion, &raw[close..]))
    }
}

fn patch_one_jsonc(raw: &str, parts: &[&str], value: &Value) -> Result<String, String> {
    let root = parse_jsonc_spans(raw)?;
    let mut node = &root;
    for (idx, part) in parts[..parts.len() - 1].iter().enumerate() {
        let JsoncKind::Object(members) = &node.kind else {
            return Err(format!(
                "ERR_JSONC_PATH_ACROSS_NON_OBJECT|{}",
                parts[..=idx].join(".")
            ));
        };
        match members.iter().find(|m| m.key == *part) {
            Some(member) => node = &member.value,
            None => {
                let nested = build_nested_value(&parts[idx + 1..], value.clone());
                return insert_jsonc_member(raw, node, part, &nested);
            }
        }
    }

    let JsoncKind::Object(members) = &node.kind else {
        return Err(format!("ERR_JSONC_PARENT_NOT_OBJECT|{}", parts.join(".")));
    };
    let leaf = parts[parts.len() - 1];
    match members.iter().find(|m| m.key == leaf) {
        Some(member) => {
            let encoded = serde_json::to_string(value).map_err(|e| e.to_string())?;
            Ok(format!(
                "{}{}{}",
                &raw[..member.value.start],
                encoded,
                &raw[member.value.end..]
            ))
        }
        None => insert_jsonc_member(raw, node, leaf, value),
    }
}

/// 以字节区间方式写入 JSONC，保留所有未被修改的注释与排版。
///
/// 无法安全定位（语法异常、重复键、路径穿过数组/标量）时返回 `Err`，
/// 调用方必须中止写入，禁止退化成全量重写丢注释。
pub fn patch_jsonc_preserving_comments(
    raw: &str,
    set_keys: &HashMap<String, Value>,
) -> Result<String, String> {
    let mut text = raw.to_string();
    let mut keys: Vec<&String> = set_keys.keys().collect();
    keys.sort();
    for key in keys {
        let parts: Vec<&str> = key.split('.').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        let value = set_keys
            .get(key)
            .ok_or_else(|| format!("ERR_DECLARATIVE_PATCH_VALUE_MISSING|{key}"))?;
        text = patch_one_jsonc(&text, &parts, value)?;
    }
    Ok(text)
}

fn remove_one_jsonc(raw: &str, parts: &[&str]) -> Result<String, String> {
    let root = parse_jsonc_spans(raw)?;
    let mut node = &root;
    for part in &parts[..parts.len() - 1] {
        let JsoncKind::Object(members) = &node.kind else {
            return Ok(raw.to_string());
        };
        let Some(member) = members.iter().find(|m| m.key == *part) else {
            return Ok(raw.to_string());
        };
        node = &member.value;
    }

    let JsoncKind::Object(members) = &node.kind else {
        return Ok(raw.to_string());
    };
    let leaf = parts[parts.len() - 1];
    let Some(index) = members.iter().position(|m| m.key == leaf) else {
        return Ok(raw.to_string());
    };
    let member = &members[index];
    // 先只删除成员自身（含行首缩进与行尾空白），注释行保持原样；
    // 再单独删除前一个成员尾随的逗号。若从逗号起删，会把上一行的注释一并吃掉。
    let mut start = member.key_start;
    let mut end = member.value.end;
    let line_start = raw[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if raw[line_start..start]
        .chars()
        .all(|c| c == ' ' || c == '\t')
    {
        start = line_start;
    }
    if let Some(comma) = member.comma_after {
        end = comma + 1;
    }
    while end < raw.len() && matches!(raw.as_bytes()[end], b' ' | b'\t' | b'\r') {
        end += 1;
    }
    let mut text = format!("{}{}", &raw[..start], &raw[end..]);
    // 被删成员没有尾随逗号时，前一个成员的逗号必须一起去掉，否则尾部留下悬空逗号。
    if member.comma_after.is_none() && index > 0 {
        if let Some(comma) = members[index - 1].comma_after {
            text.replace_range(comma..comma + 1, "");
        }
    }
    Ok(text)
}

/// 以字节区间方式删除 Qwitch 写入的键，保留其他键与注释。
pub fn remove_jsonc_keys_preserving_comments(raw: &str, keys: &[String]) -> Result<String, String> {
    let mut text = raw.to_string();
    let mut sorted: Vec<&String> = keys.iter().collect();
    sorted.sort();
    for key in sorted {
        let parts: Vec<&str> = key.split('.').filter(|s| !s.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        text = remove_one_jsonc(&text, &parts)?;
    }
    Ok(text)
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
            min_qwitch_version: None,
            reasoning_efforts: None,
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

    fn patch_map(pairs: Vec<(&str, Value)>) -> HashMap<String, Value> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    #[test]
    fn jsonc_patch_preserves_comments_and_formatting() {
        let raw = r#"{
  // 顶部注释
  "theme": "dark", /* inline */
  "providers": {
    // 旧地址
    "qwitch": { "baseURL": "http://old", "note": "keep" },
    "other": { "x": 1 } // 行尾注释
  },
  "list": [1, 2] // 数组注释
}
"#;
        let patched = patch_jsonc_preserving_comments(
            raw,
            &patch_map(vec![
                ("providers.qwitch.baseURL", json!("http://new/v1")),
                ("theme", json!("light")),
            ]),
        )
        .expect("patch");

        for needle in [
            "// 顶部注释",
            "/* inline */",
            "// 旧地址",
            "// 行尾注释",
            "// 数组注释",
            "\"note\": \"keep\"",
            "\"list\": [1, 2]",
        ] {
            assert!(
                patched.contains(needle),
                "注释/未修改内容丢失: {needle}\n{patched}"
            );
        }
        let parsed: Value = serde_json::from_str(&strip_jsonc_comments(&patched)).unwrap();
        assert_eq!(parsed["theme"], "light");
        assert_eq!(parsed["providers"]["qwitch"]["baseURL"], "http://new/v1");
        assert_eq!(parsed["providers"]["other"]["x"], 1);
    }

    #[test]
    fn jsonc_patch_inserts_missing_nested_keys_without_losing_comments() {
        let raw = r#"{
  // keep me
  "providers": {
    "qwitch": {
      "baseURL": "http://old" // url comment
    }
  }
}
"#;
        let patched = patch_jsonc_preserving_comments(
            raw,
            &patch_map(vec![
                ("providers.qwitch.apiKey", json!("sk-test")),
                ("newVendor.endpoint.url", json!("http://vendor")),
            ]),
        )
        .expect("insert patch");

        assert!(patched.contains("// keep me"));
        assert!(patched.contains("// url comment"));
        let parsed: Value = serde_json::from_str(&strip_jsonc_comments(&patched)).unwrap();
        assert_eq!(parsed["providers"]["qwitch"]["apiKey"], "sk-test");
        assert_eq!(parsed["providers"]["qwitch"]["baseURL"], "http://old");
        assert_eq!(parsed["newVendor"]["endpoint"]["url"], "http://vendor");
    }

    #[test]
    fn jsonc_patch_aborts_on_duplicate_keys() {
        let raw = r#"{"a": 1, "a": 2, // ambiguous
  "b": 3}"#;
        let err = patch_jsonc_preserving_comments(raw, &patch_map(vec![("b", json!(4))]))
            .expect_err("duplicate keys must abort");
        // 错误码化后文案进词典，断言码即可
        assert!(
            err.contains("ERR_JSONC_DUPLICATE_KEY"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn jsonc_patch_failure_leaves_file_untouched() {
        let root =
            std::env::temp_dir().join(format!("qwitch_decl_jsonc_fail_{}", uuid::Uuid::new_v4()));
        let cfg_dir = root.join(".qoder");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let config_path = cfg_dir.join("config.jsonc");
        let original = "{\"a\": 1, \"a\": 2}\n";
        std::fs::write(&config_path, original).unwrap();

        let plugin =
            DeclarativeIngressPlugin::from_manifest(&sample_declarative_ingress()).unwrap();
        let ctx = plugin.template_context(&[], None, &[], "127.0.0.1", 8187);
        let err = plugin
            .apply_patch_to_disk(&ctx, Some(&root))
            .expect_err("ambiguous config must abort");
        // 错误码化后文案进词典，断言码即可
        assert!(
            err.contains("ERR_JSONC_DUPLICATE_KEY"),
            "unexpected error: {err}"
        );
        assert_eq!(
            std::fs::read_to_string(&config_path).unwrap(),
            original,
            "失败时必须保持原文件不变"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn jsonc_remove_preserves_unrelated_comments() {
        let raw = r#"{
  // account section
  "providers": {
    "qwitch": {
      // injected
      "baseURL": "http://old",
      "apiKey": "sk-test" // secret
    },
    "other": { "x": 1 } // untouched
  }
}
"#;
        let patched =
            remove_jsonc_keys_preserving_comments(raw, &["providers.qwitch.baseURL".to_string()])
                .expect("remove key");
        assert!(patched.contains("// account section"));
        assert!(patched.contains("// untouched"));
        assert!(patched.contains("\"apiKey\": \"sk-test\""));
        let parsed: Value = serde_json::from_str(&strip_jsonc_comments(&patched)).unwrap();
        assert!(parsed["providers"]["qwitch"].get("baseURL").is_none());
        assert_eq!(parsed["providers"]["other"]["x"], 1);
    }

    #[test]
    fn jsonc_patch_accepts_trailing_comma() {
        let raw = r#"{
  "theme": "dark", // trailing comma is valid JSONC
}
"#;
        let patched =
            patch_jsonc_preserving_comments(raw, &patch_map(vec![("theme", json!("light"))]))
                .expect("trailing comma must parse");
        // 补丁只替换值，尾随逗号仍按 JSONC 语义保留。
        assert!(
            patched.contains("\"theme\": \"light\""),
            "patched: {patched}"
        );
        assert!(patched.contains("trailing comma"));
        assert!(parse_jsonc_spans(&patched).is_ok());
    }

    #[test]
    fn jsonc_remove_last_member_keeps_previous_line_comment() {
        let raw = "{\n  \"a\": 1, // keep a\n  \"b\": 2\n}\n";
        let patched = remove_jsonc_keys_preserving_comments(raw, &["b".to_string()])
            .expect("remove last member");
        assert!(patched.contains("// keep a"), "上一行注释被误删: {patched}");
        let parsed: Value = serde_json::from_str(&strip_jsonc_comments(&patched)).unwrap();
        assert_eq!(parsed["a"], 1);
        assert!(parsed.get("b").is_none());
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
        let written_raw = std::fs::read_to_string(&written).unwrap();
        // T2.2：写回保留注释，因此读取时先剥离注释再解析。
        let updated: Value = serde_json::from_str(&strip_jsonc_comments(&written_raw)).unwrap();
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

        let updated: Value = serde_json::from_str(&strip_jsonc_comments(
            &std::fs::read_to_string(&config_path).unwrap(),
        ))
        .unwrap();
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

    #[cfg(unix)]
    #[test]
    fn declarative_restore_rejects_symlink_target() {
        let root =
            std::env::temp_dir().join(format!("qwitch_decl_symlink_{}", uuid::Uuid::new_v4()));
        let cfg_dir = root.join(".qoder");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let config_path = cfg_dir.join("config.jsonc");
        let original = "{\"theme\": \"dark\"}\n";
        std::fs::write(&config_path, original).unwrap();

        let plugin =
            DeclarativeIngressPlugin::from_manifest(&sample_declarative_ingress()).unwrap();
        let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
        let key = [7u8; 32];
        let pools: Vec<AccountPool> = Vec::new();
        plugin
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

        let outside = root.join("outside.json");
        std::fs::write(&outside, "outside\n").unwrap();
        std::fs::remove_file(&config_path).unwrap();
        std::os::unix::fs::symlink(&outside, &config_path).unwrap();

        let err = plugin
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
            .expect_err("restore must reject symlink target");
        assert!(err.contains("ERR_DECLARATIVE_SYMLINK_FORBIDDEN"), "{err}");
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside\n");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn generic_dispatch_wires_and_clears_external_ingress() {
        let root =
            std::env::temp_dir().join(format!("qwitch_generic_dispatch_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = QwitchDatabase::open(&root.join("qwitch.db")).expect("open db");
        let key = [7u8; 32];

        let manifest = sample_declarative_ingress();
        let plugin = std::sync::Arc::new(
            DeclarativeIngressPlugin::from_manifest(&manifest).expect("declarative plugin"),
        );
        let mut registry = crate::plugins::PluginRegistry::new_with_builtins();
        registry
            .register_external(manifest, "hash".into(), root.clone(), true)
            .expect("register external ingress");
        registry.register_ingress_plugin(plugin);
        // 全局快照与其它测试共享：走守卫串行发布并在用例结束时精确还原，
        // 避免并行用例互相覆盖快照导致 list_ingress_agent_ids 断言偶发失败。
        let _global_guard =
            crate::plugins::registry::GlobalRegistryTestGuard::lock_and_publish(&registry);

        let agent_id = AgentId::new("qoder_ide").unwrap();
        let pools: Vec<AccountPool> = Vec::new();

        // 通用分派必须把外部 Agent 交给注册表中的 IngressPlugin，而不是拒绝。
        let binding = crate::agent_wiring::apply_agent_wiring_for(
            &db,
            &key,
            &agent_id,
            &["pool-1".to_string()],
            None,
            &AgentBindingOptions::default(),
            &pools,
            "127.0.0.1",
            8187,
            false,
            Some(&root),
        )
        .expect("generic dispatch applies external wiring");
        assert_eq!(binding.agent_id, agent_id);
        assert_eq!(binding.mounted_pool_ids, vec!["pool-1".to_string()]);
        assert!(root.join(".qoder/config.jsonc").exists());
        assert!(crate::agent_wiring::list_ingress_agent_ids()
            .iter()
            .any(|id| id == &agent_id));

        let cleared = crate::agent_wiring::clear_agent_wiring_for(
            &db,
            &key,
            &agent_id,
            &pools,
            "127.0.0.1",
            8187,
            false,
            Some(&root),
            "restore",
        )
        .expect("generic dispatch clears external wiring");
        assert_eq!(cleared.status, AgentBindingStatus::Unbound);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn declarative_egress_negotiates_protocol_with_incoming() {
        let manifest: PluginManifest = serde_json::from_str(
            r#"{
                "schemaVersion": 2,
                "id": "multi_proto_egress",
                "name": "Multi Proto",
                "version": "1.0.0",
                "kind": "egress",
                "transport": "declarative",
                "egressProfile": {
                    "wireProtocols": ["openai_responses", "anthropic_messages"],
                    "declarativeHttp": { "baseUrl": "https://api.example.com" }
                }
            }"#,
        )
        .unwrap();
        let plugin = DeclarativeEgressPlugin::from_manifest(&manifest).unwrap();
        assert_eq!(
            plugin.protocol_for(WireProtocolKind::AnthropicMessages),
            Some(WireProtocolKind::AnthropicMessages),
            "入口协议在出口支持列表内时必须同协议直通"
        );
        assert_eq!(
            plugin.protocol_for(WireProtocolKind::OpenaiChat),
            Some(WireProtocolKind::OpenaiResponses),
            "入口协议不在列表内时按声明优先级取首个"
        );

        let single: PluginManifest = serde_json::from_str(
            r#"{
                "schemaVersion": 2,
                "id": "single_proto_egress",
                "name": "Single Proto",
                "version": "1.0.0",
                "kind": "egress",
                "transport": "declarative",
                "egressProfile": {
                    "wireProtocols": ["anthropic_messages"],
                    "declarativeHttp": { "baseUrl": "https://api.example.com" }
                }
            }"#,
        )
        .unwrap();
        let plugin = DeclarativeEgressPlugin::from_manifest(&single).unwrap();
        assert_eq!(
            plugin.protocol_for(WireProtocolKind::OpenaiChat),
            Some(WireProtocolKind::AnthropicMessages)
        );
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
        // 冗余 `./` 段在 OS 解析后仍会落回 Qwitch 数据目录，必须按归一化路径拦截。
        assert!(validate_declarative_config_path(
            "~/Library/Application Support/./qwitch/plugins/p/manifest.json"
        )
        .is_err());
        assert!(validate_declarative_config_path("%APPDATA%/./qwitch/settings.json").is_err());
        assert!(validate_declarative_config_path(
            "~/.local/share/./qwitch/plugins/p/manifest.json"
        )
        .is_err());
        // 非 Qwitch 目录中的 `./` 仍应允许，避免过度拦截。
        assert!(validate_declarative_config_path(
            "~/Library/Application Support/./MyAgent/./config.json"
        )
        .is_ok());
    }
}
