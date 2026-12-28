use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

use crate::adapter::write_private_file_atomic;
use crate::agent_wiring::agent_token_for_id;
use crate::domain::{
    compute_ingress_exposed_models, AccountPool, AgentBinding, AgentBindingOptions,
    AgentBindingStatus, AgentId, WireProtocolKind,
};
use crate::storage::pools::StoredAgentBinding;
use crate::storage::QwitchDatabase;

use super::common::{has_cli_binary_on_path, has_port_ref};
use super::paths;
use super::IngressPlugin;

const AGENT_ID: &str = "claude_code";

pub struct ClaudeCodePlugin;

impl ClaudeCodePlugin {
    fn resolve_settings_path(base_dir_override: Option<&Path>) -> (PathBuf, bool) {
        let (dir, settings_path) = paths::CLAUDE_CODE.resolve_primary(base_dir_override);
        let installed =
            paths::dir_installed(base_dir_override, &dir) || has_cli_binary_on_path("claude");
        (settings_path, installed)
    }

    fn default_wire_model(
        mounted_pool_ids: &[String],
        default_model_key: Option<&str>,
        all_pools: &[AccountPool],
    ) -> Option<String> {
        let exposed = compute_ingress_exposed_models(
            None,
            mounted_pool_ids,
            default_model_key,
            all_pools,
            chrono::Utc::now().timestamp_millis(),
        );
        exposed
            .iter()
            .find(|m| m.is_default)
            .or_else(|| exposed.first())
            .map(|m| m.wire_model_id.clone())
    }

    fn base_url_for_claude_code(host: &str, port: u16) -> String {
        // Claude Code CLI appends `/v1/messages` automatically; passing `/v1` here causes 404.
        format!("http://{host}:{port}")
    }

    fn patch_settings_json(
        raw: &str,
        base_url: &str,
        token: &str,
        default_model: Option<&str>,
    ) -> Result<String, String> {
        let mut doc: Value = if raw.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(raw)
                .map_err(|e| format!("ERR_CLAUDE_CODE_JSON_UNPARSEABLE|{e}"))?
        };
        let obj = doc
            .as_object_mut()
            .ok_or_else(|| "ERR_CLAUDE_CODE_JSON_NOT_OBJECT".to_string())?;
        let env_val = obj
            .entry("env".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        let env_obj = env_val
            .as_object_mut()
            .ok_or_else(|| "ERR_CLAUDE_CODE_ENV_NOT_OBJECT".to_string())?;

        env_obj.insert(
            "ANTHROPIC_BASE_URL".to_string(),
            Value::String(base_url.to_string()),
        );
        env_obj.insert(
            "ANTHROPIC_AUTH_TOKEN".to_string(),
            Value::String(token.to_string()),
        );
        if let Some(model) = default_model.filter(|m| !m.trim().is_empty()) {
            env_obj.insert(
                "ANTHROPIC_MODEL".to_string(),
                Value::String(model.to_string()),
            );
        } else {
            env_obj.remove("ANTHROPIC_MODEL");
        }

        let mut out = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        out.push('\n');
        Ok(out)
    }

    fn strip_qwitch_env_keys(raw: &str) -> Result<String, String> {
        if raw.trim().is_empty() {
            return Ok(String::new());
        }
        let mut doc: Value = serde_json::from_str(raw)
            .map_err(|e| format!("ERR_CLAUDE_CODE_JSON_UNPARSEABLE|{e}"))?;
        if let Some(obj) = doc.as_object_mut() {
            let remove_env =
                if let Some(env_obj) = obj.get_mut("env").and_then(Value::as_object_mut) {
                    env_obj.remove("ANTHROPIC_BASE_URL");
                    env_obj.remove("ANTHROPIC_AUTH_TOKEN");
                    env_obj.remove("ANTHROPIC_MODEL");
                    env_obj.is_empty()
                } else {
                    false
                };
            if remove_env {
                obj.remove("env");
            }
        }
        let mut out = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        out.push('\n');
        Ok(out)
    }

    fn restore_qwitch_env_keys_surgically(
        cur_raw: &str,
        orig_bytes: Option<&[u8]>,
    ) -> Option<Option<Vec<u8>>> {
        const QWITCH_ENV_KEYS: [&str; 3] = [
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_MODEL",
        ];
        let mut cur_doc: Value = serde_json::from_str(cur_raw).ok()?;
        let cur_obj = cur_doc.as_object_mut()?;
        let orig_doc: Option<Value> = orig_bytes
            .and_then(|b| std::str::from_utf8(b).ok())
            .and_then(|s| serde_json::from_str(s).ok());
        let orig_obj = orig_doc.as_ref().and_then(Value::as_object);

        // 仅当用户绑定后向文件添加了新键（顶层或 env 内），才走精准键级合并；
        // 否则按 stash 原样恢复，完整保留原文件空白与注释风格。
        let has_external_additions = cur_obj.keys().any(|k| {
            k != "env" && orig_obj.is_none_or(|o| !o.contains_key(k) || o.get(k) != cur_obj.get(k))
        }) || cur_obj
            .get("env")
            .and_then(Value::as_object)
            .is_some_and(|env_map| {
                let orig_env = orig_obj
                    .and_then(|o| o.get("env"))
                    .and_then(Value::as_object);
                env_map.iter().any(|(k, v)| {
                    !QWITCH_ENV_KEYS.contains(&k.as_str())
                        && orig_env.is_none_or(|oe| oe.get(k) != Some(v))
                })
            });
        if !has_external_additions {
            return None;
        }

        let orig_env = orig_obj
            .and_then(|o| o.get("env"))
            .and_then(Value::as_object);
        let remove_env =
            if let Some(env_obj) = cur_obj.get_mut("env").and_then(Value::as_object_mut) {
                for key in QWITCH_ENV_KEYS {
                    match orig_env.and_then(|oe| oe.get(key)) {
                        Some(orig_val) => {
                            env_obj.insert(key.to_string(), orig_val.clone());
                        }
                        None => {
                            env_obj.remove(key);
                        }
                    }
                }
                env_obj.is_empty()
            } else {
                false
            };
        if remove_env {
            cur_obj.remove("env");
        }
        if orig_bytes.is_none() && cur_obj.is_empty() {
            return Some(None);
        }
        let mut out = serde_json::to_string_pretty(&cur_doc).ok()?;
        out.push('\n');
        Some(Some(out.into_bytes()))
    }

    fn verify_written_file(path: &Path, expected_port: u16) -> Result<(), String> {
        let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let doc: Value = serde_json::from_str(&raw)
            .map_err(|e| format!("ERR_CLAUDE_CODE_SELFCHECK_PARSE|{e}"))?;
        let env_obj = doc
            .get("env")
            .and_then(Value::as_object)
            .ok_or_else(|| "ERR_CLAUDE_CODE_SELFCHECK_MISSING_ENV".to_string())?;
        let base_url = env_obj
            .get("ANTHROPIC_BASE_URL")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !has_port_ref(base_url, expected_port) || base_url.trim_end_matches('/').ends_with("/v1")
        {
            return Err("ERR_CLAUDE_CODE_SELFCHECK_BASE_URL".into());
        }
        let token = env_obj
            .get("ANTHROPIC_AUTH_TOKEN")
            .and_then(Value::as_str)
            .unwrap_or("");
        if token.trim().is_empty() {
            return Err("ERR_CLAUDE_CODE_SELFCHECK_TOKEN".into());
        }
        Ok(())
    }

    fn check_drift(mounted_pool_ids: &[String], settings_path: &Path, port: u16) -> Option<String> {
        if mounted_pool_ids.is_empty() {
            return None;
        }
        let Ok(raw) = std::fs::read_to_string(settings_path) else {
            return Some("ERR_CLAUDE_CODE_CONFIG_DRIFT".into());
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            return Some("ERR_CLAUDE_CODE_CONFIG_DRIFT".into());
        };
        let Some(env_obj) = doc.get("env").and_then(Value::as_object) else {
            return Some("ERR_CLAUDE_CODE_CONFIG_DRIFT".into());
        };
        let base_url = env_obj
            .get("ANTHROPIC_BASE_URL")
            .and_then(Value::as_str)
            .unwrap_or("");
        let token = env_obj
            .get("ANTHROPIC_AUTH_TOKEN")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !has_port_ref(base_url, port)
            || base_url.trim_end_matches('/').ends_with("/v1")
            || token.trim().is_empty()
        {
            return Some("ERR_CLAUDE_CODE_CONFIG_DRIFT".into());
        }
        None
    }

    fn existing_options(db: &QwitchDatabase) -> AgentBindingOptions {
        db.get_stored_agent_bindings()
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .find(|b| b.agent_id.as_str() == AGENT_ID)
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
        let (settings_path, installed) = Self::resolve_settings_path(base_dir_override);
        let (before_snippet, after_snippet) = self.build_snippets(
            &stored.mounted_pool_ids,
            stored.default_model_key.as_deref(),
            all_pools,
            host,
            port,
            &stored.options,
            false,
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
            let drift = Self::check_drift(&stored.mounted_pool_ids, &settings_path, port);
            if drift.is_some() {
                (AgentBindingStatus::Drifted, drift)
            } else {
                (stored.status, None)
            }
        };
        AgentBinding {
            agent_id: stored.agent_id.clone(),
            name: self.display_name().into(),
            subtitle: self.subtitle().into(),
            protocol: self.protocol(),
            config_path: settings_path.to_string_lossy().into_owned(),
            installed,
            running: false,
            version: "CLI".into(),
            status,
            mounted_pool_ids: stored.mounted_pool_ids.clone(),
            default_model_key: stored.default_model_key.clone(),
            drift_reason,
            proxy_warning: None,
            restart_hint: None,
            last_hit_at: stored.last_hit_at.clone(),
            options: stored.options.clone(),
            gateway_token: Some(agent_token_for_id(AGENT_ID)),
            requires_restart_on_gateway_change: false,
            before_snippet,
            after_snippet,
        }
    }
}

impl IngressPlugin for ClaudeCodePlugin {
    fn id(&self) -> &str {
        AGENT_ID
    }

    fn display_name(&self) -> &str {
        "Claude Code CLI"
    }

    fn subtitle(&self) -> &str {
        "Anthropic Claude Code CLI · ~/.claude/settings.json env"
    }

    fn protocol(&self) -> WireProtocolKind {
        WireProtocolKind::AnthropicMessages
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
        let base_url = Self::base_url_for_claude_code(host, port);
        let token = agent_token_for_id(AGENT_ID);
        let default_model =
            Self::default_wire_model(mounted_pool_ids, default_model_key, all_pools);
        let before = "// ~/.claude/settings.json\n{\n  \"env\": {}\n}".to_string();
        let mut env_map = Map::new();
        env_map.insert("ANTHROPIC_BASE_URL".into(), Value::String(base_url));
        env_map.insert("ANTHROPIC_AUTH_TOKEN".into(), Value::String(token));
        if let Some(m) = default_model {
            env_map.insert("ANTHROPIC_MODEL".into(), Value::String(m));
        }
        let doc = json!({ "env": Value::Object(env_map) });
        let after = serde_json::to_string_pretty(&doc).unwrap_or_default();
        (before, after)
    }

    fn is_running_in_snapshot(&self, _snapshot: &str) -> bool {
        false
    }

    fn pids_in_snapshot(&self, _snapshot: &str) -> Vec<u32> {
        Vec::new()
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
        self.build_binding_dto(stored, all_pools, host, port, base_dir_override)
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
        let (settings_path, _) = Self::resolve_settings_path(base_dir_override);
        let existed = settings_path.exists();
        let original = if existed {
            Some(std::fs::read(&settings_path).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let raw_before = original
            .as_deref()
            .map(|b| String::from_utf8(b.to_vec()))
            .transpose()
            .map_err(|_| "ERR_CLAUDE_CODE_NON_UTF8".to_string())?
            .unwrap_or_default();

        let base_url = Self::base_url_for_claude_code(host, port);
        let token = agent_token_for_id(AGENT_ID);
        let default_model =
            Self::default_wire_model(mounted_pool_ids, default_model_key, all_pools);
        let patched =
            Self::patch_settings_json(&raw_before, &base_url, &token, default_model.as_deref())?;

        let had_existing_stash = db
            .get_agent_stashes(master_key, AGENT_ID)
            .map(|list| !list.is_empty())
            .unwrap_or(false);
        db.save_agent_stash(
            master_key,
            AGENT_ID,
            &settings_path.to_string_lossy(),
            existed,
            original.as_deref(),
        )
        .map_err(|e| e.to_string())?;

        crate::plugins::ingress::common::verify_no_symlink_components(
            base_dir_override,
            &settings_path,
        )?;
        write_private_file_atomic(&settings_path, patched.as_bytes()).map_err(|e| e.to_string())?;

        if let Err(err) = Self::verify_written_file(&settings_path, port) {
            if let Some(orig) = original {
                let _ = write_private_file_atomic(&settings_path, &orig);
            } else {
                let _ = std::fs::remove_file(&settings_path);
            }
            if !had_existing_stash {
                let _ = db.delete_agent_stashes(AGENT_ID);
            }
            return Err(err);
        }

        let mut stored_options = options.clone();
        stored_options.pending_restart_pids = None;
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(AGENT_ID)?,
            mounted_pool_ids: mounted_pool_ids.to_vec(),
            default_model_key: default_model_key.map(ToOwned::to_owned),
            options: stored_options,
            status: AgentBindingStatus::Bound,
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

        let (settings_path, _) = Self::resolve_settings_path(base_dir_override);
        if let Ok(raw) = std::fs::read_to_string(&settings_path) {
            if !raw.trim().is_empty() {
                let stripped = Self::strip_qwitch_env_keys(&raw)?;
                write_private_file_atomic(&settings_path, stripped.as_bytes())
                    .map_err(|e| e.to_string())?;
            }
        }

        let _ = db.delete_agent_stashes(AGENT_ID);
        let mut options = Self::existing_options(db);
        options.pending_restart_pids = None;
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(AGENT_ID)?,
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
            .get_agent_stashes(master_key, AGENT_ID)
            .map_err(|e| e.to_string())?;
        if stashes.is_empty() {
            let (settings_path, _) = Self::resolve_settings_path(base_dir_override);
            if let Ok(raw) = std::fs::read_to_string(&settings_path) {
                if !raw.trim().is_empty() {
                    let stripped = Self::strip_qwitch_env_keys(&raw)?;
                    write_private_file_atomic(&settings_path, stripped.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
            }
        } else {
            for item in &stashes {
                let p = PathBuf::from(&item.file_path);
                crate::plugins::ingress::common::verify_no_symlink_components(
                    base_dir_override,
                    &p,
                )?;
                let orig_opt = if item.original_existed {
                    item.original_content.as_deref()
                } else {
                    None
                };
                if let Ok(cur_raw) = std::fs::read_to_string(&p) {
                    if let Some(merged) =
                        Self::restore_qwitch_env_keys_surgically(&cur_raw, orig_opt)
                    {
                        match merged {
                            Some(bytes) => {
                                write_private_file_atomic(&p, &bytes).map_err(|e| e.to_string())?;
                            }
                            None => {
                                let _ = std::fs::remove_file(&p);
                            }
                        }
                        continue;
                    }
                }
                if item.original_existed {
                    if let Some(bytes) = &item.original_content {
                        write_private_file_atomic(&p, bytes).map_err(|e| e.to_string())?;
                    }
                } else {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
        let _ = db.delete_agent_stashes(AGENT_ID);

        let mut options = Self::existing_options(db);
        options.pending_restart_pids = None;
        let stored = StoredAgentBinding {
            agent_id: AgentId::new(AGENT_ID)?,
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
        // Claude Code CLI reads ~/.claude/settings.json on each new invocation.
        Ok(AGENT_ID.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        AffinityMode, MemberTier, PoolMember, PoolModelPolicy, PoolStrategy, UpstreamChannel,
    };
    use uuid::Uuid;

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("qwitch-claude-code-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("mkdir tempdir");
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
        let master = [7u8; 32];
        (dir, db, master)
    }

    fn test_pool() -> AccountPool {
        AccountPool {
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
                label: "WorkBuddy 1".into(),
                uid_masked: "wb-1•••ab".into(),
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
                last_latency_ms: None,
            }],
            today_requests: 0,
            today_failovers: 0,
            cache_hit_rate: 0,
            created_at: "2026-12-09T00:00:00Z".into(),
        }
    }

    #[test]
    fn apply_wiring_preserves_existing_keys_and_omits_v1_suffix() {
        let (dir, db, master) = test_db();
        let claude_dir = dir.path().join("claude");
        std::fs::create_dir_all(&claude_dir).expect("mkdir");
        let settings_path = claude_dir.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"permissions":{"allow":["Bash"]},"env":{"CUSTOM_FLAG":"1"}}"#,
        )
        .expect("write initial");

        let plugin = ClaudeCodePlugin;
        let pools = vec![test_pool()];
        let binding = plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                Some("workbuddy/deepseek-v4-pro"),
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply_wiring");

        assert_eq!(binding.status, AgentBindingStatus::Bound);
        assert!(binding.drift_reason.is_none());

        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).expect("read"))
                .expect("json");
        assert_eq!(written["permissions"]["allow"][0], "Bash");
        assert_eq!(written["env"]["CUSTOM_FLAG"], "1");
        assert_eq!(
            written["env"]["ANTHROPIC_BASE_URL"],
            "http://127.0.0.1:8187"
        );
        assert!(written["env"]["ANTHROPIC_AUTH_TOKEN"]
            .as_str()
            .unwrap_or("")
            .starts_with("qwitch-bind-claude-code-"));
        assert_eq!(
            written["env"]["ANTHROPIC_MODEL"],
            "workbuddy/deepseek-v4-pro"
        );
    }

    #[test]
    fn apply_wiring_aborts_on_unparseable_json() {
        let (dir, db, master) = test_db();
        let claude_dir = dir.path().join("claude");
        std::fs::create_dir_all(&claude_dir).expect("mkdir");
        let settings_path = claude_dir.join("settings.json");
        std::fs::write(&settings_path, "{ broken json").expect("write broken");

        let plugin = ClaudeCodePlugin;
        let err = plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                None,
                &AgentBindingOptions::default(),
                &[test_pool()],
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect_err("should fail");
        assert!(err.contains("ERR_CLAUDE_CODE_JSON_UNPARSEABLE"));
        assert_eq!(
            std::fs::read_to_string(&settings_path).expect("read"),
            "{ broken json"
        );
    }

    #[test]
    fn drift_detection_and_unbind_restore_work() {
        let (dir, db, master) = test_db();
        let claude_dir = dir.path().join("claude");
        std::fs::create_dir_all(&claude_dir).expect("mkdir");
        let settings_path = claude_dir.join("settings.json");
        let original = "{\n  \"theme\": \"dark\"\n}\n";
        std::fs::write(&settings_path, original).expect("write");

        let plugin = ClaudeCodePlugin;
        let pools = vec![test_pool()];
        plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply");

        assert!(ClaudeCodePlugin::check_drift(&["pool-1".into()], &settings_path, 8187).is_none());
        assert!(ClaudeCodePlugin::check_drift(&["pool-1".into()], &settings_path, 9999).is_some());

        // Trailing /v1 must be flagged as drift
        std::fs::write(
            &settings_path,
            r#"{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:8187/v1","ANTHROPIC_AUTH_TOKEN":"tok"}}"#,
        )
        .expect("write bad url");
        assert!(ClaudeCodePlugin::check_drift(&["pool-1".into()], &settings_path, 8187).is_some());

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
            .expect("restore");
        assert_eq!(restored.status, AgentBindingStatus::Unbound);
        assert_eq!(
            std::fs::read_to_string(&settings_path).expect("read restored"),
            original
        );
    }

    #[test]
    fn force_clear_removes_only_qwitch_env_keys() {
        let (dir, db, master) = test_db();
        let claude_dir = dir.path().join("claude");
        std::fs::create_dir_all(&claude_dir).expect("mkdir");
        let settings_path = claude_dir.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"env":{"KEEP_ME":"yes","ANTHROPIC_BASE_URL":"http://127.0.0.1:8187","ANTHROPIC_AUTH_TOKEN":"tok","ANTHROPIC_MODEL":"m"}}"#,
        )
        .expect("write");

        let plugin = ClaudeCodePlugin;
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

        let after: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).expect("read"))
                .expect("json");
        assert_eq!(after["env"]["KEEP_ME"], "yes");
        assert!(after["env"].get("ANTHROPIC_BASE_URL").is_none());
        assert!(after["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
        assert!(after["env"].get("ANTHROPIC_MODEL").is_none());
    }

    #[test]
    fn unbind_preserves_external_user_edits_added_after_binding() {
        let (dir, db, master) = test_db();
        let claude_dir = dir.path().join("claude");
        std::fs::create_dir_all(&claude_dir).expect("mkdir");
        let settings_path = claude_dir.join("settings.json");
        std::fs::write(
            &settings_path,
            r#"{"env":{"ANTHROPIC_BASE_URL":"https://api.anthropic.com","KEEP":"1"}}"#,
        )
        .expect("write");

        let pools = vec![test_pool()];
        let plugin = ClaudeCodePlugin;
        plugin
            .apply_wiring(
                &db,
                &master,
                &["pool-1".into()],
                None,
                &AgentBindingOptions::default(),
                &pools,
                "127.0.0.1",
                8187,
                false,
                Some(dir.path()),
            )
            .expect("apply");

        // 模拟用户在绑定后手动新增 hooks 与自定义 env
        let mut doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).expect("read"))
                .expect("json");
        doc["hooks"] = serde_json::json!({ "PreToolUse": [{ "matcher": "Bash" }] });
        doc["env"]["USER_ADDED_VAR"] = serde_json::json!("custom");
        std::fs::write(&settings_path, serde_json::to_string_pretty(&doc).unwrap())
            .expect("write user edits");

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

        let after: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).expect("read"))
                .expect("json");
        assert_eq!(after["hooks"]["PreToolUse"][0]["matcher"], "Bash");
        assert_eq!(after["env"]["USER_ADDED_VAR"], "custom");
        assert_eq!(
            after["env"]["ANTHROPIC_BASE_URL"],
            "https://api.anthropic.com"
        );
        assert!(after["env"].get("ANTHROPIC_AUTH_TOKEN").is_none());
    }
}
