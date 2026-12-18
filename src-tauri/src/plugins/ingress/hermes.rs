use std::path::{Path, PathBuf};

use crate::adapter::write_private_file_atomic;
use crate::domain::{AgentBindingOptions, AgentExposedModel, TargetAgentId, WireProtocolKind};

use super::common::{
    agent_token, has_cli_binary_on_path, has_port_ref, home_dir, AgentPaths, BuiltinAgentLogic,
    WriteCtx,
};
use super::hermes_config::{
    has_top_level_keys, is_empty_shell, provider_points_to_qwitch, read_model_selection,
    read_qwitch_provider, remove_qwitch_provider, strip_qwitch_and_restore_model,
    write_hermes_config,
};
use super::IngressPlugin;

#[cfg(target_os = "macos")]
use super::common::restart_macos_app;

pub struct HermesPlugin;

const HERMES_APP_PATH: &str = "/Applications/Hermes Agent.app/";

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    PathBuf::from(raw)
}

fn is_named_profile_path(path: &Path) -> bool {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("profiles")
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !n.is_empty() && !n.starts_with('.'))
}

fn default_hermes_root() -> PathBuf {
    let suffix = std::env::var("HERMES_DATA_DIR_SUFFIX").unwrap_or_default();
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join("AppData").join("Local"));
        base.join(format!("hermes{suffix}"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        home_dir().join(format!(".hermes{suffix}"))
    }
}

/// 从 `~/Applications` 等路径缩短展示，非 home 下保留绝对路径。
fn display_path(path: &Path) -> String {
    let home = home_dir();
    if let Ok(rest) = path.strip_prefix(&home) {
        let rest = rest.to_string_lossy().replace('\\', "/");
        if rest.is_empty() {
            return "~".to_string();
        }
        return format!("~/{rest}");
    }
    path.to_string_lossy().into_owned()
}

#[cfg(any(target_os = "macos", test))]
fn extract_plist_string(plist: &str, key: &str) -> Option<String> {
    let marker = format!("<key>{key}</key>");
    let idx = plist.find(&marker)?;
    let rest = &plist[idx + marker.len()..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = rest[start..].find("</string>")?;
    let value = rest[start..start + end].trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn hermes_version() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(plist) =
            std::fs::read_to_string("/Applications/Hermes Agent.app/Contents/Info.plist")
        {
            if let Some(ver) = extract_plist_string(&plist, "CFBundleShortVersionString") {
                return ver;
            }
        }
    }
    "Hermes".into()
}

struct HermesLayout {
    primary_config: PathBuf,
    files: Vec<PathBuf>,
    installed: bool,
    version: String,
}

fn resolve_layout(base_dir_override: Option<&Path>) -> HermesLayout {
    let (root, primary_config) = if let Some(base) = base_dir_override {
        let root = base.join("hermes");
        (root.clone(), root.join("config.yaml"))
    } else if let Ok(raw) = std::env::var("HERMES_HOME") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = expand_tilde(trimmed);
            if is_named_profile_path(&path) {
                let root = path
                    .parent()
                    .and_then(|p| p.parent())
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| path.clone());
                (root, path.join("config.yaml"))
            } else {
                (path.clone(), path.join("config.yaml"))
            }
        } else {
            let root = default_hermes_root();
            let cfg = root.join("config.yaml");
            (root, cfg)
        }
    } else {
        let root = default_hermes_root();
        let cfg = root.join("config.yaml");
        (root, cfg)
    };

    let mut files = vec![primary_config.clone()];
    let profiles_dir = root.join("profiles");
    if let Ok(entries) = std::fs::read_dir(&profiles_dir) {
        let mut profile_configs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let dir = entry.path();
                let name = dir.file_name()?.to_str()?.to_string();
                if name.starts_with('.') || !dir.is_dir() {
                    return None;
                }
                let cfg = dir.join("config.yaml");
                (cfg.is_file() && cfg != primary_config).then_some(cfg)
            })
            .collect();
        profile_configs.sort();
        files.extend(profile_configs);
    }

    let installed = base_dir_override.is_some()
        || root.exists()
        || primary_config.exists()
        || Path::new(HERMES_APP_PATH).exists()
        || has_cli_binary_on_path("hermes");

    HermesLayout {
        primary_config,
        files,
        installed,
        version: hermes_version(),
    }
}

fn root_from_paths(paths: &AgentPaths) -> PathBuf {
    let Some(primary) = paths.files.first() else {
        return default_hermes_root();
    };
    let Some(dir) = primary.parent() else {
        return default_hermes_root();
    };
    let parent_is_profiles = dir
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        == Some("profiles");
    if parent_is_profiles {
        dir.parent()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| dir.to_path_buf())
    } else {
        dir.to_path_buf()
    }
}

fn env_truthy(name: &str) -> bool {
    match std::env::var(name) {
        Ok(value) => {
            let trimmed = value.trim().to_ascii_lowercase();
            !(trimmed.is_empty() || matches!(trimmed.as_str(), "0" | "false" | "no" | "off"))
        }
        Err(_) => false,
    }
}

fn managed_scope_dir() -> Option<PathBuf> {
    if let Ok(raw) = std::env::var("HERMES_MANAGED_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let dir = PathBuf::from("/etc/hermes");
        if dir.is_dir() {
            return Some(dir);
        }
    }
    None
}

fn check_write_guards(root: &Path) -> Result<(), String> {
    if let Ok(raw) = std::env::var("HERMES_CONFIG_BACKEND") {
        let backend = raw.trim();
        if !backend.is_empty() && !backend.eq_ignore_ascii_case("file") {
            return Err("ERR_HERMES_CONFIG_BACKEND_UNSUPPORTED".into());
        }
    }
    if env_truthy("HERMES_MANAGED") || root.join(".managed").exists() {
        return Err("ERR_HERMES_MANAGED".into());
    }
    if let Some(dir) = managed_scope_dir() {
        let cfg = dir.join("config.yaml");
        if let Ok(raw) = std::fs::read_to_string(&cfg) {
            if has_top_level_keys(&raw, &["model", "providers"]) {
                return Err("ERR_HERMES_MANAGED_CONFIG".into());
            }
        }
    }
    Ok(())
}

fn read_utf8_file(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| "ERR_HERMES_NON_UTF8".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("ERR_HERMES_IO|{e}")),
    }
}

impl BuiltinAgentLogic for HermesPlugin {
    fn agent(&self) -> TargetAgentId {
        TargetAgentId::Hermes
    }

    fn display_name(&self) -> &'static str {
        "Hermes Agent"
    }

    fn subtitle(&self) -> &'static str {
        "Nous Hermes Agent · ~/.hermes/config.yaml providers.qwitch"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::OpenaiChat
    }

    fn default_options(&self) -> AgentBindingOptions {
        AgentBindingOptions::default()
    }

    fn resolve_paths(
        &self,
        _options: &AgentBindingOptions,
        base_dir_override: Option<&Path>,
    ) -> AgentPaths {
        let layout = resolve_layout(base_dir_override);
        AgentPaths {
            primary_display: display_path(&layout.primary_config),
            files: layout.files,
            installed: layout.installed,
            version: layout.version,
        }
    }

    fn build_snippets(
        &self,
        exposed: &[AgentExposedModel],
        default_wire: &str,
        base_url: &str,
        token: &str,
        _options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String) {
        let base_url_v1 = format!("{}/v1", base_url.trim_end_matches('/'));
        let before = if is_drifted {
            "# ~/.hermes/config.yaml  [drift: Qwitch provider or port mismatch]\nmodel:\n  provider: nous\n  default: old-model"
        } else {
            "# ~/.hermes/config.yaml\nmodel:\n  provider: nous\n  default: old-model"
        };
        let body = write_hermes_config("", exposed, &base_url_v1, token, Some(default_wire))
            .unwrap_or_default();
        let after = format!("# ~/.hermes/config.yaml\n{}", body.trim_end());
        (before.to_string(), after)
    }

    fn check_drift(
        &self,
        mounted_pool_ids: &[String],
        paths: &AgentPaths,
        port: u16,
        _options: &AgentBindingOptions,
    ) -> Option<String> {
        if mounted_pool_ids.is_empty() {
            return None;
        }
        let expected_token = agent_token(TargetAgentId::Hermes);
        for (idx, file) in paths.files.iter().enumerate() {
            let Ok(raw) = std::fs::read_to_string(file) else {
                return Some("ERR_HERMES_CONFIG_DRIFT".into());
            };
            let Some(provider) = read_qwitch_provider(&raw) else {
                return Some("ERR_HERMES_CONFIG_DRIFT".into());
            };
            let base_ok = provider.base_url.as_deref().is_some_and(|base| {
                has_port_ref(base, port) && base.trim_end_matches('/').ends_with("/v1")
            });
            let token_ok = provider
                .api_key
                .as_deref()
                .is_some_and(|key| key == expected_token);
            if !base_ok || !token_ok {
                return Some("ERR_HERMES_CONFIG_DRIFT".into());
            }
            if idx == 0 {
                let selection = read_model_selection(&raw);
                let provider_ok = selection
                    .provider
                    .as_deref()
                    .is_some_and(provider_points_to_qwitch);
                let default_ok = selection
                    .default
                    .as_deref()
                    .is_some_and(|d| !d.trim().is_empty());
                if !provider_ok || !default_ok {
                    return Some("ERR_HERMES_CONFIG_DRIFT".into());
                }
            }
        }
        None
    }

    fn write_config(&self, paths: &AgentPaths, ctx: &mut WriteCtx<'_>) -> Result<(), String> {
        let root = root_from_paths(paths);
        check_write_guards(&root)?;
        if paths.files.is_empty() {
            return Err("ERR_HERMES_CONFIG_PATH_MISSING".into());
        }
        let base_url_v1 = format!("{}/v1", ctx.base_url.trim_end_matches('/'));
        for (idx, file) in paths.files.iter().enumerate() {
            let existing = read_utf8_file(file)?;
            if existing.is_none() && idx > 0 {
                // 命名 profile 只在配置文件已存在时追加 provider，不凭空创建新 profile。
                continue;
            }
            let raw = existing.unwrap_or_default();
            let patched = write_hermes_config(
                &raw,
                ctx.exposed,
                &base_url_v1,
                ctx.token,
                (idx == 0).then_some(ctx.default_wire),
            )?;
            write_private_file_atomic(file, patched.as_bytes()).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn verify_written(
        &self,
        paths: &AgentPaths,
        _options: &AgentBindingOptions,
    ) -> Result<(), String> {
        let primary = paths
            .files
            .first()
            .ok_or("ERR_HERMES_CONFIG_PATH_MISSING")?;
        let primary_raw = std::fs::read_to_string(primary)
            .map_err(|_| "ERR_HERMES_PROVIDER_BLOCK_MISSING".to_string())?;
        for file in &paths.files {
            let raw = std::fs::read_to_string(file)
                .map_err(|_| "ERR_HERMES_PROVIDER_BLOCK_MISSING".to_string())?;
            let provider = read_qwitch_provider(&raw)
                .ok_or("ERR_HERMES_PROVIDER_BLOCK_MISSING".to_string())?;
            let base = provider.base_url.as_deref().map(str::trim).unwrap_or("");
            if base.is_empty() || !base.contains("://") || !base.ends_with("/v1") {
                return Err("ERR_HERMES_BASE_URL_INVALID".into());
            }
            if provider
                .api_key
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
            {
                return Err("ERR_HERMES_TOKEN_MISSING".into());
            }
            if provider.api_mode.as_deref() != Some("chat_completions") {
                return Err("ERR_HERMES_API_MODE_INVALID".into());
            }
        }
        let selection = read_model_selection(&primary_raw);
        if !selection
            .provider
            .as_deref()
            .is_some_and(provider_points_to_qwitch)
        {
            return Err("ERR_HERMES_MODEL_PROVIDER_NOT_QWITCH".into());
        }
        if !selection
            .default
            .as_deref()
            .is_some_and(|d| !d.trim().is_empty())
        {
            return Err("ERR_HERMES_MODEL_DEFAULT_MISSING".into());
        }
        Ok(())
    }

    fn remove_qwitch(&self, paths: &AgentPaths) -> Result<(), String> {
        for (idx, file) in paths.files.iter().enumerate() {
            let Some(raw) = read_utf8_file(file)? else {
                continue;
            };
            let patched = if idx == 0 {
                strip_qwitch_and_restore_model(&raw, None)?
            } else {
                remove_qwitch_provider(&raw)?
            };
            if is_empty_shell(&patched) {
                let _ = std::fs::remove_file(file);
            } else if patched != raw {
                write_private_file_atomic(file, patched.as_bytes()).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn restore_stashed(
        &self,
        p: &Path,
        original_existed: bool,
        original_content: Option<&[u8]>,
    ) -> Result<bool, String> {
        let Some(current) = read_utf8_file(p)? else {
            return Ok(false);
        };
        let original = if original_existed {
            match original_content {
                Some(bytes) => match std::str::from_utf8(bytes) {
                    Ok(text) => Some(text.to_string()),
                    // 原始文件不是 UTF-8：交给通用分支按字节原样还原，避免行级改写引入损坏。
                    Err(_) => return Ok(false),
                },
                None => None,
            }
        } else {
            None
        };
        let patched = strip_qwitch_and_restore_model(&current, original.as_deref())?;
        if !original_existed && is_empty_shell(&patched) {
            let _ = std::fs::remove_file(p);
        } else if patched != current {
            write_private_file_atomic(p, patched.as_bytes()).map_err(|e| e.to_string())?;
        }
        Ok(true)
    }

    #[cfg(target_os = "macos")]
    fn running_patterns(&self) -> &'static [&'static str] {
        &[HERMES_APP_PATH]
    }

    #[cfg(not(target_os = "macos"))]
    fn running_exe_names(&self) -> &'static [&'static str] {
        &["Hermes Agent.exe", "hermes.exe"]
    }

    fn requires_restart_on_gateway_change(&self) -> bool {
        true
    }

    fn restart_on_apply(&self) -> bool {
        false
    }

    fn restart_hint(&self) -> &'static str {
        "ERR_HERMES_RESTART_REQUIRED"
    }

    fn restart_process(&self, _options: &AgentBindingOptions) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            restart_macos_app(
                "Hermes Agent",
                "com.nousresearch.hermes-bundled",
                HERMES_APP_PATH,
            );
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err("ERR_HERMES_MANUAL_RESTART".into())
        }
    }
}

impl IngressPlugin for HermesPlugin {
    fn id(&self) -> &str {
        self.agent().as_str()
    }

    fn display_name(&self) -> &str {
        <Self as BuiltinAgentLogic>::display_name(self)
    }

    fn subtitle(&self) -> &str {
        <Self as BuiltinAgentLogic>::subtitle(self)
    }

    fn protocol(&self) -> WireProtocolKind {
        <Self as BuiltinAgentLogic>::protocol(self)
    }

    fn default_options(&self) -> AgentBindingOptions {
        <Self as BuiltinAgentLogic>::default_options(self)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_snippets(
        &self,
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        options: &AgentBindingOptions,
        is_drifted: bool,
    ) -> (String, String) {
        crate::plugins::ingress::common::build_agent_config_snippets(
            self.agent(),
            mounted_pool_ids,
            default_model_key,
            all_pools,
            host,
            port,
            options,
            is_drifted,
        )
    }

    fn is_running_in_snapshot(&self, snapshot: &str) -> bool {
        crate::plugins::ingress::common::agent_running_in_snapshot(self.agent(), snapshot)
    }

    fn pids_in_snapshot(&self, snapshot: &str) -> Vec<u32> {
        crate::plugins::ingress::common::agent_pids_in_snapshot(self.agent(), snapshot)
    }

    #[allow(clippy::too_many_arguments)]
    fn binding_dto(
        &self,
        stored: &crate::storage::pools::StoredAgentBinding,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> crate::domain::AgentBinding {
        crate::plugins::ingress::common::build_agent_binding_dto(
            self.agent(),
            stored,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_wiring(
        &self,
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        options: &AgentBindingOptions,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::apply_agent_wiring(
            db,
            master_key,
            self.agent(),
            mounted_pool_ids,
            default_model_key,
            options,
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn clear_wiring(
        &self,
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        mode: &str,
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::clear_agent_wiring(
            db,
            master_key,
            self.agent(),
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
            mode,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn unbind_and_restore(
        &self,
        db: &crate::storage::QwitchDatabase,
        master_key: &[u8; 32],
        all_pools: &[crate::domain::AccountPool],
        host: &str,
        port: u16,
        global_proxy_detected: bool,
        base_dir_override: Option<&Path>,
    ) -> Result<crate::domain::AgentBinding, String> {
        crate::plugins::ingress::common::unbind_and_restore_agent(
            db,
            master_key,
            self.agent(),
            all_pools,
            host,
            port,
            global_proxy_detected,
            base_dir_override,
        )
    }

    fn restart_client(&self, options: &AgentBindingOptions) -> Result<String, String> {
        self.restart_process(options)?;
        Ok("hermes".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        AffinityMode, AgentBindingStatus, MemberTier, PoolMember, PoolModelPolicy, PoolStrategy,
        UpstreamChannel,
    };
    use crate::storage::QwitchDatabase;
    use uuid::Uuid;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new() -> Self {
            let dir =
                std::env::temp_dir().join(format!("qwitch-hermes-{}", Uuid::new_v4().simple()));
            std::fs::create_dir_all(&dir).expect("mkdir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_db() -> (TempDirGuard, QwitchDatabase, [u8; 32]) {
        let dir = TempDirGuard::new();
        let db = QwitchDatabase::open(&dir.path().join("qwitch.db")).expect("open db");
        (dir, db, [5u8; 32])
    }

    fn test_pool() -> crate::domain::AccountPool {
        crate::domain::AccountPool {
            id: "pool-1".into(),
            slug: "pool-1".into(),
            name: "Test Pool".into(),
            description: String::new(),
            scene_tag: String::new(),
            enabled: true,
            strategy: PoolStrategy::Order,
            affinity_mode: AffinityMode::AutoCache,
            skip_active_client_account: false,
            cooldown_seconds: 60,
            auto_refresh_on_401: true,
            fallback_api_key_enabled: false,
            model_policies: vec![PoolModelPolicy {
                model_id: "workbuddy/deepseek-v4-pro".into(),
                enabled: true,
                fallback_model_id: None,
                claude_alias_id: None,
                default_thinking: None,
            }],
            members: vec![PoolMember {
                id: "mem-1".into(),
                account_id: "acc-1".into(),
                tool_id: "workbuddy".into(),
                label: "acc".into(),
                uid_masked: "acc***".into(),
                supported_models: vec!["workbuddy/deepseek-v4-pro".into()],
                tier: MemberTier::T1Primary,
                channel: UpstreamChannel::RustNative,
                enabled: true,
                priority: 1,
                quota_percent: 100,
                quota_text: "100%".into(),
                quota_sort_value: 100.0,
                cooldown_until_ms: None,
                is_active_on_client: None,
                account_status: Some("active".into()),
                code_arts_mode: None,
                last_latency_ms: Some(10),
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn resolves_hermes_home_named_profile_layout() {
        let dir = TempDirGuard::new();
        // 通过 base_dir_override 的布局不给环境变量注入，这里直接验证识别函数。
        assert!(is_named_profile_path(Path::new("/tmp/root/profiles/coder")));
        assert!(!is_named_profile_path(Path::new("/tmp/root/profiles")));
        assert!(!is_named_profile_path(Path::new("/tmp/root/.hermes")));

        let base = dir.path();
        let layout = resolve_layout(Some(base));
        assert_eq!(layout.primary_config, base.join("hermes/config.yaml"));
        assert_eq!(layout.files.len(), 1);
        assert!(layout.installed);
    }

    #[test]
    fn apply_updates_primary_and_existing_profiles_only_provider() {
        let (dir, db, master) = test_db();
        let hermes_root = dir.path().join("hermes");
        let coder_dir = hermes_root.join("profiles/coder");
        std::fs::create_dir_all(&coder_dir).expect("mkdir profile");
        let primary_cfg = hermes_root.join("config.yaml");
        let profile_cfg = coder_dir.join("config.yaml");
        let primary_initial = "# my config\n_config_version: 59\nmodel:\n  provider: nous\n  default: old-model\n  base_url: https://example.com/v1\n";
        let profile_initial = "model:\n  provider: nous\n  default: profile-model\n";
        std::fs::write(&primary_cfg, primary_initial).expect("write primary");
        std::fs::write(&profile_cfg, profile_initial).expect("write profile");

        let plugin = HermesPlugin;
        let pools = vec![test_pool()];
        let mounted = vec!["pool-1".to_string()];
        let binding = plugin
            .apply_wiring(
                &db,
                &master,
                &mounted,
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply hermes");
        assert_eq!(binding.agent_id.as_str(), "hermes");
        assert_ne!(binding.status, AgentBindingStatus::Drifted);

        let primary_after = std::fs::read_to_string(&primary_cfg).expect("read primary");
        assert!(primary_after.contains("# my config"));
        assert!(primary_after.contains("_config_version: 59"));
        assert!(primary_after.contains("  provider: qwitch"));
        assert!(primary_after.contains("\"workbuddy::deepseek-v4-pro\""));
        assert!(primary_after.contains("base_url: https://example.com/v1"));
        assert!(primary_after.contains("127.0.0.1:8187/v1"));
        assert!(primary_after.contains(&agent_token(TargetAgentId::Hermes)));

        let profile_after = std::fs::read_to_string(&profile_cfg).expect("read profile");
        assert!(profile_after.contains("  qwitch:"));
        assert!(profile_after.contains("127.0.0.1:8187/v1"));
        // profile 的 model 块保持原样（只追加 provider）
        assert!(profile_after.contains("  provider: nous"));
        assert!(profile_after.contains("  default: profile-model"));

        let paths = plugin.resolve_paths(&AgentBindingOptions::default(), Some(dir.path()));
        assert_eq!(paths.files.len(), 2);
        assert!(plugin
            .check_drift(&mounted, &paths, 8187, &AgentBindingOptions::default())
            .is_none());
        assert!(plugin
            .check_drift(&mounted, &paths, 9999, &AgentBindingOptions::default())
            .is_some());

        // 解绑：主配置还原 model.provider/default，profile 仅删 qwitch；保留用户后续编辑。
        let edited_primary = format!("{primary_after}agent:\n  reasoning_effort: high\n");
        std::fs::write(&primary_cfg, &edited_primary).expect("edit primary");
        let restored = plugin
            .unbind_and_restore(
                &db,
                &master,
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("unbind");
        assert_eq!(restored.status, AgentBindingStatus::Unbound);
        let primary_restored = std::fs::read_to_string(&primary_cfg).expect("read restored");
        assert!(!primary_restored.contains("qwitch"));
        assert!(primary_restored.contains("  provider: nous"));
        assert!(primary_restored.contains("  default: old-model"));
        assert!(primary_restored.contains("agent:\n  reasoning_effort: high"));
        assert!(primary_restored.contains("_config_version: 59"));
        let profile_restored = std::fs::read_to_string(&profile_cfg).expect("read profile");
        assert_eq!(profile_restored, profile_initial);
    }

    #[test]
    fn restore_keeps_user_switched_model_provider_and_removes_created_file() {
        let (dir, db, master) = test_db();
        let hermes_root = dir.path().join("hermes");
        let plugin = HermesPlugin;
        let pools = vec![test_pool()];
        let mounted = vec!["pool-1".to_string()];

        // 主配置不存在：apply 创建，unbind 后应删除空壳文件。
        plugin
            .apply_wiring(
                &db,
                &master,
                &mounted,
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply");
        let primary_cfg = hermes_root.join("config.yaml");
        assert!(primary_cfg.exists());
        plugin
            .unbind_and_restore(
                &db,
                &master,
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("unbind");
        assert!(
            !primary_cfg.exists(),
            "empty shell created by us should be deleted"
        );

        // 用户把 model.provider 切到其它 provider：解绑只删 providers.qwitch，不动 model 块。
        std::fs::create_dir_all(&hermes_root).expect("mkdir");
        std::fs::write(
            &primary_cfg,
            "model:\n  provider: nous\n  default: user-choice\n",
        )
        .expect("seed");
        plugin
            .apply_wiring(
                &db,
                &master,
                &mounted,
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply2");
        let mut after_apply = std::fs::read_to_string(&primary_cfg).expect("read");
        after_apply = after_apply
            .replace("  provider: qwitch", "  provider: nous")
            .replace(
                "  default: \"workbuddy::deepseek-v4-pro\"",
                "  default: user-choice",
            );
        std::fs::write(&primary_cfg, after_apply).expect("switch away");
        plugin
            .unbind_and_restore(
                &db,
                &master,
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("unbind2");
        let after_restore = std::fs::read_to_string(&primary_cfg).expect("read2");
        assert!(!after_restore.contains("qwitch"));
        assert!(after_restore.contains("  provider: nous"));
        assert!(after_restore.contains("user-choice"));
    }

    #[test]
    fn force_clear_on_missing_config_is_noop_and_snippet_has_hermes_shape() {
        let (dir, db, master) = test_db();
        let plugin = HermesPlugin;
        plugin
            .clear_wiring(
                &db,
                &master,
                "force",
                &[],
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("force clear");
        assert!(!dir.path().join("hermes/config.yaml").exists());

        let pools = vec![test_pool()];
        let (before, after) = IngressPlugin::build_snippets(
            &plugin,
            &["pool-1".to_string()],
            None,
            &pools,
            "127.0.0.1",
            8187,
            &AgentBindingOptions::default(),
            false,
        );
        assert!(before.contains("~/.hermes/config.yaml"));
        assert!(after.contains("providers:"));
        assert!(after.contains("api_mode: chat_completions"));
        assert!(after.contains("model:\n  provider: qwitch"));
    }

    #[test]
    fn extracts_hermes_version_from_plist() {
        let plist = "<dict><key>CFBundleShortVersionString</key><string>1.0.4</string></dict>";
        assert_eq!(
            extract_plist_string(plist, "CFBundleShortVersionString").as_deref(),
            Some("1.0.4")
        );
        assert_eq!(extract_plist_string(plist, "Missing"), None);
    }
}
