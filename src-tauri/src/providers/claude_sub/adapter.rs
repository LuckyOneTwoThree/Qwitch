use async_trait::async_trait;
use chrono::Utc;
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::adapter::common::{map_http_status, shared_http_client};
use crate::adapter::{
    backup_files, write_private_file_atomic, AdapterCapabilities, AdapterError, AdapterManifest,
    ClaimFollowUp, ClaimResult, ClaimReward, RewardKind, SessionBackup, ToolAdapter,
};
use crate::domain::{
    AuthMethod, ClaimStatus, CredentialEnvelope, CredentialPayload, QuotaBucket, QuotaSnapshot,
    UnifiedErrorCode,
};
use crate::platform::PlatformHost;

use crate::providers::claude_sub::paths::claude_credentials_path;

const TOOL_ID: &str = "claude_sub";
const CLAUDE_USER_AGENT: &str = "claude-code/2.1.0";
const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

pub struct ClaudeSubAdapter {
    manifest: AdapterManifest,
}

impl ClaudeSubAdapter {
    pub fn new() -> Self {
        Self {
            manifest: AdapterManifest {
                id: TOOL_ID.to_string(),
                name: "Claude Pro / Max".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                is_builtin: true,
                capabilities: AdapterCapabilities {
                    auth_methods: vec![
                        AuthMethod::LocalImport,
                        AuthMethod::WebviewOauth,
                        AuthMethod::TokenPaste,
                    ],
                    supports_quota_query: true,
                    supports_daily_claim: false,
                    supports_client_switch: true,
                    claim_requires_client_switch: false,
                    supports_multi_instance: false,
                },
            },
        }
    }
}

impl Default for ClaudeSubAdapter {
    fn default() -> Self {
        Self::new()
    }
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn hash_uid(seed: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    format!("claude-{}", &hex[..16])
}

pub fn parse_claude_credentials_json(raw: &str) -> Result<CredentialEnvelope, AdapterError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_CLAUDE_SUB_EMPTY_INPUT".into(),
        });
    }

    let doc: Value = serde_json::from_str(trimmed).map_err(|_| AdapterError::Unified {
        code: UnifiedErrorCode::InvalidCredential,
        message: "ERR_CLAUDE_SUB_INVALID_JSON".into(),
    })?;

    let oauth = doc.get("claudeAiOauth").unwrap_or(&doc);
    let access_token = non_empty_str(oauth.get("accessToken"))
        .or_else(|| non_empty_str(oauth.get("access_token")))
        .ok_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_CLAUDE_SUB_MISSING_ACCESS_TOKEN".into(),
        })?;
    let refresh_token = non_empty_str(oauth.get("refreshToken"))
        .or_else(|| non_empty_str(oauth.get("refresh_token")));
    // 统一归一化为毫秒时间戳：部分导出的凭据文件用 Unix 秒（< 1e10），直接与 timestamp_millis() 比较会误判已过期。
    let expires_at = oauth
        .get("expiresAt")
        .and_then(Value::as_i64)
        .or_else(|| oauth.get("expires_at").and_then(Value::as_i64))
        .map(|n| {
            if n > 0 && n < 10_000_000_000 {
                n.saturating_mul(1000)
            } else {
                n
            }
        });
    let sub_type = non_empty_str(oauth.get("subscriptionType"));
    let rate_tier = non_empty_str(oauth.get("rateLimitTier"));

    let explicit_uid = non_empty_str(doc.get("qwitchAccountUid"));
    let uid = explicit_uid
        .clone()
        .unwrap_or_else(|| hash_uid(refresh_token.as_deref().unwrap_or(&access_token)));
    let display_name = sub_type.clone().or_else(|| rate_tier.clone());

    let mut extra = HashMap::new();
    extra.insert("raw_credentials_json".to_string(), trimmed.to_string());
    if let Some(eu) = explicit_uid {
        extra.insert("qwitch_account_uid".to_string(), eu);
    }
    if let Some(sub) = sub_type {
        extra.insert("subscription_type".to_string(), sub);
    }

    Ok(CredentialEnvelope {
        tool_id: TOOL_ID.to_string(),
        uid,
        display_name,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token,
            refresh_token,
            expires_at,
            extra,
        },
    })
}

pub fn parse_claude_oauth_usage(val: &Value, plan_hint: Option<&str>) -> QuotaSnapshot {
    let mut buckets = Vec::new();

    if let Some(five) = val.get("five_hour") {
        let used = five
            .get("utilization")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);
        let remaining = (100.0 - used).clamp(0.0, 100.0);
        buckets.push(QuotaBucket {
            key: "window_5h".to_string(),
            label: "5h Window".to_string(),
            used,
            total: 100.0,
            remaining,
            unit: "%".to_string(),
            reset_at: non_empty_str(five.get("resets_at")),
            has_total: true,
        });
    }

    if let Some(seven) = val.get("seven_day") {
        let used = seven
            .get("utilization")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);
        let remaining = (100.0 - used).clamp(0.0, 100.0);
        buckets.push(QuotaBucket {
            key: "window_7d".to_string(),
            label: "7d Window".to_string(),
            used,
            total: 100.0,
            remaining,
            unit: "%".to_string(),
            reset_at: non_empty_str(seven.get("resets_at")),
            has_total: true,
        });
    }

    QuotaSnapshot {
        plan_name: plan_hint.map(str::to_string),
        claim_status: ClaimStatus::Unsupported,
        buckets,
        fetched_at: Utc::now().to_rfc3339(),
    }
}

#[cfg(target_os = "macos")]
fn claude_dir_keychain_service(dir: &std::path::Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(dir.to_string_lossy().as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    format!("Claude Code-credentials-{}", &hex[..8])
}

pub fn find_claude_cli_binary() -> Option<PathBuf> {
    let bin_name = if cfg!(target_os = "windows") {
        "claude.exe"
    } else {
        "claude"
    };
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(target_os = "windows")]
            {
                let cmd_cand = dir.join("claude.cmd");
                if cmd_cand.is_file() {
                    return Some(cmd_cand);
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let mut candidates = vec![
            home.join(".local/bin/claude"),
            home.join(".claude/local/claude"),
            home.join(".npm-global/bin/claude"),
            home.join(".bun/bin/claude"),
            PathBuf::from("/opt/homebrew/bin/claude"),
            PathBuf::from("/usr/local/bin/claude"),
        ];
        if let Ok(entries) = std::fs::read_dir(home.join(".nvm/versions/node")) {
            for entry in entries.flatten() {
                candidates.push(entry.path().join("bin/claude"));
            }
        }
        for c in candidates {
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

pub struct ClaudeCliOAuthSession {
    pub child: tokio::process::Child,
    pub config_dir: PathBuf,
    pub auth_url: String,
    pub callback_port: Option<u16>,
}

impl Drop for ClaudeCliOAuthSession {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        ClaudeSubAdapter::cleanup_isolated_dir(&self.config_dir);
    }
}

fn extract_loopback_callback_port(auth_url: &str) -> Option<u16> {
    let parsed = reqwest::Url::parse(auth_url).ok()?;
    let redirect = parsed
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .map(|(_, v)| v.into_owned())?;
    let r_url = reqwest::Url::parse(&redirect).ok()?;
    let host = r_url.host_str()?.to_ascii_lowercase();
    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]") {
        r_url.port()
    } else {
        None
    }
}

struct IsolatedDirGuard {
    path: PathBuf,
    armed: bool,
}

impl IsolatedDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for IsolatedDirGuard {
    fn drop(&mut self) {
        if self.armed {
            ClaudeSubAdapter::cleanup_isolated_dir(&self.path);
        }
    }
}

impl ClaudeSubAdapter {
    pub async fn start_cli_oauth_login() -> Result<ClaudeCliOAuthSession, AdapterError> {
        let cli = find_claude_cli_binary().ok_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::ClientNotFound,
            message: "ERR_CLAUDE_CLI_REQUIRED_FOR_OAUTH".into(),
        })?;
        let config_dir =
            std::env::temp_dir().join(format!("qwitch-claude-oauth-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&config_dir).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("Failed to create temporary Claude config dir: {e}"),
        })?;
        let mut dir_guard = IsolatedDirGuard::new(config_dir.clone());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&config_dir, std::fs::Permissions::from_mode(0o700));
        }

        let opened_file = config_dir.join(".opened-url");
        #[cfg(target_os = "windows")]
        let opener_path = {
            let p = config_dir.join("open-url.cmd");
            let body = format!(
                "@echo off\r\nsetlocal EnableDelayedExpansion\r\nset \"URL=%~1\"\r\n>\"{}\" echo(!URL!\r\n",
                opened_file.display()
            );
            std::fs::write(&p, body).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
            p
        };
        #[cfg(not(target_os = "windows"))]
        let opener_path = {
            use std::os::unix::fs::PermissionsExt;
            let p = config_dir.join("open-url.sh");
            let escaped_out = opened_file.to_string_lossy().replace('\'', "'\\''");
            let body = format!("#!/bin/sh\nprintf '%s' \"$1\" > '{escaped_out}'\n");
            std::fs::write(&p, body).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700));
            p
        };

        let mut cmd = tokio::process::Command::new(&cli);
        cmd.args(["auth", "login", "--claudeai"])
            .current_dir(&config_dir)
            .env_remove("CLAUDECODE")
            .env_remove("CLAUDE_CODE_ENTRYPOINT")
            .env_remove("CLAUDE_SECURESTORAGE_CONFIG_DIR")
            .env("CLAUDE_CONFIG_DIR", &config_dir)
            .env("BROWSER", &opener_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("Failed to start claude auth login: {e}"),
        })?;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while tokio::time::Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(&opened_file) {
                let url = raw.trim().to_string();
                if url.starts_with("https://") {
                    let callback_port = extract_loopback_callback_port(&url);
                    dir_guard.disarm();
                    return Ok(ClaudeCliOAuthSession {
                        child,
                        config_dir,
                        auth_url: url,
                        callback_port,
                    });
                }
            }
            if let Ok(Some(status)) = child.try_wait() {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    message: format!("claude auth login exited early (status: {status})"),
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }

        let _ = child.start_kill();
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: "Timed out waiting for claude auth login URL".into(),
        })
    }

    pub fn read_isolated_credentials(
        config_dir: &std::path::Path,
    ) -> Result<CredentialEnvelope, AdapterError> {
        #[cfg(target_os = "macos")]
        let raw = find_macos_keychain_password(&claude_dir_keychain_service(config_dir))
            .or_else(|| std::fs::read_to_string(config_dir.join(".credentials.json")).ok());
        #[cfg(not(target_os = "macos"))]
        let raw = std::fs::read_to_string(config_dir.join(".credentials.json")).ok();

        let raw = raw.ok_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::AuthExpired,
            message: "ERR_CLAUDE_SUB_NOT_SIGNED_IN".into(),
        })?;
        let mut env = parse_claude_credentials_json(&raw)?;
        if let Ok(profile_raw) = std::fs::read_to_string(config_dir.join(".claude.json")) {
            if let Ok(profile) = serde_json::from_str::<Value>(&profile_raw) {
                if let Some(email) = profile
                    .get("oauthAccount")
                    .and_then(|a| non_empty_str(a.get("emailAddress")))
                {
                    env.display_email = Some(email.clone());
                    if env.display_name.is_none() {
                        env.display_name = Some(email);
                    }
                }
            }
        }
        Ok(env)
    }

    pub fn cleanup_isolated_dir(config_dir: &std::path::Path) {
        #[cfg(target_os = "macos")]
        {
            let svc = claude_dir_keychain_service(config_dir);
            let mut cmd = std::process::Command::new("security");
            cmd.args(["delete-generic-password", "-s", &svc]);
            let _ =
                crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(3));
        }
        let _ = std::fs::remove_dir_all(config_dir);
    }
}

#[cfg(target_os = "macos")]
fn find_macos_keychain_password(service: &str) -> Option<String> {
    let mut cmd = std::process::Command::new("security");
    cmd.args(["find-generic-password", "-s", service, "-w"]);
    let output =
        crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(5)).ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}

#[cfg(target_os = "macos")]
fn macos_claude_keychain_services() -> Vec<String> {
    let mut services = Vec::new();
    let dir_svc =
        claude_dir_keychain_service(&crate::providers::claude_sub::paths::claude_config_dir());
    services.push(dir_svc);
    let legacy = "Claude Code-credentials".to_string();
    if !services.contains(&legacy) {
        services.push(legacy);
    }
    services
}

#[cfg(target_os = "macos")]
fn read_macos_claude_keychain_fast() -> Option<String> {
    let account = std::env::var("USER").unwrap_or_else(|_| "default".to_string());
    for svc in macos_claude_keychain_services() {
        if let Ok(entry) = keyring::Entry::new(&svc, &account) {
            if let Ok(pw) = entry.get_password() {
                let trimmed = pw.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn read_macos_claude_keychain() -> Option<String> {
    if let Some(raw) = read_macos_claude_keychain_fast() {
        return Some(raw);
    }
    if let Some(raw) = find_macos_keychain_password("Claude Code-credentials") {
        return Some(raw);
    }
    // Newer Claude Code builds may suffix the Keychain service name with a config-dir hash.
    let mut dump_cmd = std::process::Command::new("security");
    dump_cmd.args(["dump-keychain"]);
    let dump_out =
        crate::platform::run_command_with_timeout(dump_cmd, std::time::Duration::from_secs(5))
            .ok()?;
    if !dump_out.status.success() {
        return None;
    }
    let dump_str = String::from_utf8_lossy(&dump_out.stdout);
    for line in dump_str.lines() {
        if let Some(idx) = line.find("\"svce\"<blob>=\"") {
            let rest = &line[idx + 14..];
            if let Some(end) = rest.find('"') {
                let svc = &rest[..end];
                if svc.starts_with("Claude Code-credentials") {
                    if let Some(raw) = find_macos_keychain_password(svc) {
                        return Some(raw);
                    }
                }
            }
        }
    }
    None
}

fn build_credentials_json_bytes(cred: &CredentialEnvelope) -> Result<Vec<u8>, AdapterError> {
    if let CredentialPayload::Token {
        access_token,
        refresh_token,
        expires_at,
        extra,
    } = &cred.payload
    {
        if let Some(raw) = extra
            .get("raw_credentials_json")
            .filter(|s| !s.trim().is_empty())
        {
            if let Ok(mut doc) = serde_json::from_str::<Value>(raw) {
                if let Some(obj) = doc.as_object_mut() {
                    // raw_credentials_json 只是首次导入时的原始文档快照，可能落后于
                    // payload 中已更新/轮换的令牌（粘贴新 token、OAuth 更新、合并刷新等）。
                    // 输出前必须以 payload 的 access/refresh/expires 为准覆盖，否则磁盘与
                    // Keychain 会被旧快照里的过期令牌写回，导致刚更新的账号立刻失效。
                    let target = match obj.get_mut("claudeAiOauth") {
                        Some(Value::Object(o)) => o,
                        _ => obj,
                    };
                    let set_token_pair =
                        |target: &mut serde_json::Map<String, Value>,
                         camel: &str,
                         snake: &str,
                         value: Option<&str>,
                         remove_if_none: bool| {
                            let has_camel = target.contains_key(camel);
                            let has_snake = target.contains_key(snake);
                            match value {
                                Some(v) => {
                                    if has_snake && !has_camel {
                                        target.insert(snake.into(), Value::String(v.to_string()));
                                    } else {
                                        target.insert(camel.into(), Value::String(v.to_string()));
                                        if has_snake {
                                            target
                                                .insert(snake.into(), Value::String(v.to_string()));
                                        }
                                    }
                                }
                                None if remove_if_none => {
                                    target.remove(camel);
                                    target.remove(snake);
                                }
                                None => {}
                            }
                        };
                    set_token_pair(
                        target,
                        "accessToken",
                        "access_token",
                        Some(access_token.as_str()),
                        false,
                    );
                    // payload 没有 refresh_token 时必须同时清掉旧快照里的值，
                    // 否则已轮换/撤销的旧刷新令牌会被原样写回磁盘与 Keychain。
                    set_token_pair(
                        target,
                        "refreshToken",
                        "refresh_token",
                        refresh_token.as_deref(),
                        true,
                    );
                    match expires_at {
                        Some(exp) => {
                            // 两个键都可能存在（旧快照混用 camel/snake），全部覆盖成同一值。
                            if target.contains_key("expires_at") {
                                target.insert("expires_at".into(), json!(exp));
                            }
                            if target.contains_key("expiresAt")
                                || !target.contains_key("expires_at")
                            {
                                target.insert("expiresAt".into(), json!(exp));
                            }
                        }
                        None => {
                            target.remove("expiresAt");
                            target.remove("expires_at");
                        }
                    }
                    obj.insert("qwitchAccountUid".into(), Value::String(cred.uid.clone()));
                    return serde_json::to_vec_pretty(&doc).map_err(|e| AdapterError::Unified {
                        code: UnifiedErrorCode::InternalError,
                        message: e.to_string(),
                    });
                }
            }
            return Ok(raw.as_bytes().to_vec());
        }
        let mut oauth = serde_json::Map::new();
        oauth.insert("accessToken".into(), Value::String(access_token.clone()));
        if let Some(rt) = refresh_token {
            oauth.insert("refreshToken".into(), Value::String(rt.clone()));
        }
        if let Some(exp) = expires_at {
            oauth.insert("expiresAt".into(), json!(exp));
        }
        let doc = json!({
            "qwitchAccountUid": cred.uid,
            "claudeAiOauth": Value::Object(oauth),
        });
        serde_json::to_vec_pretty(&doc).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: e.to_string(),
        })
    } else {
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::AuthExpired,
            message: "ERR_CLAUDE_SUB_INVALID_CREDENTIAL".into(),
        })
    }
}

#[cfg(target_os = "macos")]
fn write_macos_claude_keychain(raw_json: &str) -> Result<(), AdapterError> {
    let account = std::env::var("USER").unwrap_or_else(|_| "default".to_string());
    let services = macos_claude_keychain_services();
    for (idx, svc) in services.iter().enumerate() {
        let entry = keyring::Entry::new(svc, &account).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("Keychain entry init failed ({svc}): {e}"),
        })?;
        if let Err(e) = entry.set_password(raw_json) {
            if idx == 0 {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: format!("Keychain write failed ({svc}): {e}"),
                });
            }
            crate::runtime_log::warn(
                "claude_sub",
                &format!("secondary Keychain write failed ({svc}): {e}"),
            );
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn snapshot_macos_claude_keychain() -> Vec<(String, Option<String>)> {
    let account = std::env::var("USER").unwrap_or_else(|_| "default".to_string());
    macos_claude_keychain_services()
        .into_iter()
        .map(|svc| {
            let prev = keyring::Entry::new(&svc, &account)
                .ok()
                .and_then(|e| e.get_password().ok());
            (svc, prev)
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn restore_macos_claude_keychain(entries: &[(String, Option<String>)]) {
    let account = std::env::var("USER").unwrap_or_else(|_| "default".to_string());
    for (svc, prev) in entries {
        if let Ok(entry) = keyring::Entry::new(svc, &account) {
            match prev {
                Some(pw) => {
                    let _ = entry.set_password(pw);
                }
                None => {
                    let _ = entry.delete_credential();
                }
            }
        }
    }
}

fn claude_profile_json_paths() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let home = crate::plugins::ingress::common::home_dir();
    if !home.as_os_str().is_empty() {
        candidates.push(home.join(".claude.json"));
    }
    let cfg_profile = crate::providers::claude_sub::paths::claude_config_dir().join(".claude.json");
    if !candidates.contains(&cfg_profile) {
        candidates.push(cfg_profile);
    }
    candidates
}

fn read_local_claude_profile_identity() -> (Option<String>, Option<String>) {
    for path in claude_profile_json_paths() {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(oauth) = val.get("oauthAccount") else {
            continue;
        };
        let uuid = non_empty_str(oauth.get("accountUuid"));
        let email = non_empty_str(oauth.get("emailAddress"));
        if uuid.is_some() || email.is_some() {
            return (uuid, email);
        }
    }
    (None, None)
}

fn is_synthetic_claude_uid(uid: &str) -> bool {
    let Some(suffix) = uid.strip_prefix("claude-") else {
        return false;
    };
    suffix.len() == 16 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sync_local_claude_profile_identity(cred: &CredentialEnvelope) -> Result<(), AdapterError> {
    // 合成回退哈希（claude-<16位hex>）不是官方 accountUuid，绝不能写进 ~/.claude.json 覆盖真实身份。
    let uuid = if is_synthetic_claude_uid(&cred.uid) {
        None
    } else {
        cred.uid
            .strip_prefix("claude-")
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let email = cred
        .display_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    for path in claude_profile_json_paths() {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(root) = doc.as_object_mut() else {
            continue;
        };
        if uuid.is_none() && email.is_none() {
            // 无真实身份信息时不要误删现有 ~/.claude.json 身份字段。
            continue;
        }
        let mut oauth = root
            .get("oauthAccount")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        if let Some(u) = uuid {
            oauth.insert("accountUuid".into(), Value::String(u.to_string()));
        }
        if let Some(em) = email {
            oauth.insert("emailAddress".into(), Value::String(em.to_string()));
        }
        root.insert("oauthAccount".into(), Value::Object(oauth));
        let bytes = serde_json::to_vec_pretty(&doc).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: e.to_string(),
        })?;
        write_private_file_atomic(&path, &bytes)?;
    }
    Ok(())
}

fn has_explicit_qwitch_uid(env: &CredentialEnvelope) -> bool {
    matches!(
        &env.payload,
        CredentialPayload::Token { extra, .. } if extra.contains_key("qwitch_account_uid")
    )
}

fn enrich_local_identity(env: &mut CredentialEnvelope) {
    // 若凭据文件已携带 Qwitch 写入的账号 UID，绝不用可能滞后的 ~/.claude.json 覆写它，
    // 防止切号后把 B 账号的 token 误归属到 A 账号。
    if has_explicit_qwitch_uid(env) {
        return;
    }
    let (uuid, email) = read_local_claude_profile_identity();
    if let Some(u) = uuid {
        env.uid = format!("claude-{u}");
    } else if let Some(em) = &email {
        env.uid = em.clone();
    }
    if let Some(em) = email {
        env.display_email = Some(em.clone());
        if env.display_name.is_none() {
            env.display_name = Some(em);
        }
    }
}

fn is_same_local_claude_account(cred: &CredentialEnvelope, disk_env: &CredentialEnvelope) -> bool {
    if has_explicit_qwitch_uid(disk_env) {
        return disk_env.uid == cred.uid;
    }
    disk_env.uid == cred.uid
        || (cred.display_email.is_some() && disk_env.display_email == cred.display_email)
}

fn claude_config_dir_for(host: &dyn PlatformHost) -> PathBuf {
    host.client_config_dir(TOOL_ID)
        .unwrap_or_else(|_| crate::providers::claude_sub::paths::claude_config_dir())
}

fn claude_credentials_path_for(host: &dyn PlatformHost) -> PathBuf {
    claude_config_dir_for(host).join(".credentials.json")
}

fn is_default_claude_config_dir(dir: &std::path::Path) -> bool {
    dir == crate::providers::claude_sub::paths::claude_config_dir()
}

#[async_trait]
impl ToolAdapter for ClaudeSubAdapter {
    fn manifest(&self) -> &AdapterManifest {
        &self.manifest
    }

    fn detect_local_active_uid(&self, host: &dyn PlatformHost) -> Option<String> {
        // 同步热路径禁止触发 macOS Keychain 弹窗/阻塞，只读取目标配置目录下的凭据文件。
        let raw = std::fs::read_to_string(claude_credentials_path_for(host)).ok()?;
        let mut env = parse_claude_credentials_json(&raw).ok()?;
        enrich_local_identity(&mut env);
        Some(env.uid)
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let dir = claude_config_dir_for(host);
        let path = dir.join(".credentials.json");
        #[cfg(target_os = "macos")]
        if is_default_claude_config_dir(&dir) {
            if let Some(raw) = read_macos_claude_keychain() {
                let mut env = parse_claude_credentials_json(&raw)?;
                enrich_local_identity(&mut env);
                return Ok(env);
            }
        }
        if let Ok(raw) = std::fs::read_to_string(&path) {
            let mut env = parse_claude_credentials_json(&raw)?;
            enrich_local_identity(&mut env);
            return Ok(env);
        }
        let client_present = dir.exists()
            || (is_default_claude_config_dir(&dir)
                && crate::plugins::ingress::common::has_cli_binary_on_path("claude"));
        if client_present {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: "ERR_CLAUDE_SUB_NOT_SIGNED_IN".into(),
            });
        }
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::ClientNotFound,
            message: format!("ERR_CLAUDE_SUB_CREDENTIALS_NOT_FOUND|{}", path.display()),
        })
    }

    async fn parse_manual_token(
        &self,
        raw_input: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_CLAUDE_SUB_EMPTY_INPUT".into(),
            });
        }
        if trimmed.starts_with('{') {
            return parse_claude_credentials_json(trimmed);
        }
        Ok(CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: hash_uid(trimmed),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: trimmed.to_string(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        })
    }

    async fn inspect_quota(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let (access_token, plan_hint) = match &cred.payload {
            CredentialPayload::Token {
                access_token,
                extra,
                ..
            } => (
                access_token.as_str(),
                extra.get("subscription_type").map(String::as_str),
            ),
            _ => {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_CLAUDE_SUB_INVALID_CREDENTIAL".into(),
                })
            }
        };

        let client = shared_http_client();
        let resp = client
            .get(USAGE_URL)
            .header(AUTHORIZATION, format!("Bearer {access_token}"))
            .header("anthropic-beta", "oauth-2025-04-20")
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, CLAUDE_USER_AGENT)
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "Claude OAuth usage request failed: {}",
                    crate::gateway::format_reqwest_error_chain(e)
                ),
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_CLAUDE_SUB_CTX_QUOTA"));
        }
        let val: Value = serde_json::from_str(&body).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("Invalid Claude OAuth usage JSON: {e}"),
        })?;
        Ok(parse_claude_oauth_usage(&val, plan_hint))
    }

    async fn claim_daily(
        &self,
        _cred: &CredentialEnvelope,
        _precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        Ok(ClaimResult {
            claimed: false,
            reward_summary: "Daily check-in is not supported for Claude subscriptions.".into(),
            updated_quota: None,
            follow_up: ClaimFollowUp::None,
            reward: Some(ClaimReward {
                kind: RewardKind::NotSupported,
                amount: None,
                unit: None,
                raw: "Daily check-in unsupported".into(),
            }),
        })
    }

    async fn refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        self.refresh_credential_inner(cred, false).await
    }

    async fn force_refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        self.refresh_credential_inner(cred, true).await
    }

    async fn backup_session(&self, host: &dyn PlatformHost) -> Result<SessionBackup, AdapterError> {
        let dir = claude_config_dir_for(host);
        let mut paths: Vec<PathBuf> = vec![dir.join(".credentials.json")];
        if is_default_claude_config_dir(&dir) {
            for profile in claude_profile_json_paths() {
                if profile.exists() && !paths.contains(&profile) {
                    paths.push(profile);
                }
            }
        }
        let backup = backup_files(&paths)?;
        #[cfg(target_os = "macos")]
        let backup = if is_default_claude_config_dir(&dir) {
            let kc = snapshot_macos_claude_keychain();
            backup.with_opaque(serde_json::json!({ "macos_keychain": kc }))
        } else {
            backup
        };
        Ok(backup)
    }

    async fn restore_session(
        &self,
        host: &dyn PlatformHost,
        backup: &SessionBackup,
    ) -> Result<(), AdapterError> {
        #[cfg(not(target_os = "macos"))]
        let _ = host;
        let res = crate::adapter::restore_files(backup);
        #[cfg(target_os = "macos")]
        if is_default_claude_config_dir(&claude_config_dir_for(host)) {
            if let Some(entries) = backup
                .opaque_payload()
                .and_then(|v| v.get("macos_keychain"))
                .and_then(|v| {
                    serde_json::from_value::<Vec<(String, Option<String>)>>(v.clone()).ok()
                })
            {
                restore_macos_claude_keychain(&entries);
            }
        }
        res
    }

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        let dir = claude_config_dir_for(host);
        let bytes = build_credentials_json_bytes(cred)?;
        write_private_file_atomic(&dir.join(".credentials.json"), &bytes)?;
        if is_default_claude_config_dir(&dir) {
            #[cfg(target_os = "macos")]
            write_macos_claude_keychain(&String::from_utf8_lossy(&bytes))?;
            sync_local_claude_profile_identity(cred)?;
        }
        Ok(())
    }
}

impl ClaudeSubAdapter {
    async fn refresh_credential_inner(
        &self,
        cred: &CredentialEnvelope,
        force: bool,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let CredentialPayload::Token {
            expires_at: cur_exp,
            ..
        } = &cred.payload
        else {
            return Ok(None);
        };
        if !force {
            if let Some(exp) = cur_exp {
                if exp - Utc::now().timestamp_millis() > 5 * 60 * 1000 {
                    return Ok(None);
                }
            } else {
                return Ok(None);
            }
        }

        // 只读回吸本机 Claude Code 最新凭据（macOS 优先 Keychain，其次 .credentials.json）
        #[cfg(target_os = "macos")]
        let raw = read_macos_claude_keychain()
            .or_else(|| std::fs::read_to_string(claude_credentials_path()).ok());
        #[cfg(not(target_os = "macos"))]
        let raw = std::fs::read_to_string(claude_credentials_path()).ok();

        let Some(raw) = raw else {
            return Ok(None);
        };
        let Ok(mut disk_env) = parse_claude_credentials_json(&raw) else {
            return Ok(None);
        };
        enrich_local_identity(&mut disk_env);

        if !is_same_local_claude_account(cred, &disk_env) {
            return Ok(None);
        }

        Ok(Self::pick_fresher_claude_candidate(
            cred,
            disk_env,
            Utc::now().timestamp_millis(),
        ))
    }

    fn pick_fresher_claude_candidate(
        cred: &CredentialEnvelope,
        mut disk_env: CredentialEnvelope,
        now_ms: i64,
    ) -> Option<CredentialEnvelope> {
        let CredentialPayload::Token {
            access_token: cur_at,
            expires_at: cur_exp,
            ..
        } = &cred.payload
        else {
            return None;
        };
        let CredentialPayload::Token {
            access_token: disk_at,
            expires_at: disk_exp,
            ..
        } = &disk_env.payload
        else {
            return None;
        };

        if disk_exp.is_some_and(|d| d <= now_ms + 60_000) {
            return None;
        }
        if let (Some(c), Some(d)) = (*cur_exp, *disk_exp) {
            if d <= c {
                return None;
            }
        }

        let is_fresher = disk_at != cur_at
            || match (*cur_exp, *disk_exp) {
                (Some(c), Some(d)) => d > c + 30_000,
                (None, Some(_)) => true,
                _ => false,
            };
        if !is_fresher {
            return None;
        }
        // 保留库内既有 UID，避免历史账号裂行
        disk_env.uid = cred.uid.clone();
        Some(disk_env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::restore_files;
    use uuid::Uuid;

    #[test]
    fn parses_claude_credentials_json() {
        let raw = json!({
            "claudeAiOauth": {
                "accessToken": "sk-ant-oat01-test",
                "refreshToken": "sk-ant-ort01-test",
                "expiresAt": 1893456000000i64,
                "subscriptionType": "max",
                "rateLimitTier": "default_claude_max_5x"
            }
        })
        .to_string();

        let env = parse_claude_credentials_json(&raw).expect("parse");
        assert_eq!(env.tool_id, "claude_sub");
        assert_eq!(env.display_name.as_deref(), Some("max"));
        assert!(env.uid.starts_with("claude-"));
    }

    #[test]
    fn parses_claude_oauth_usage_5h_and_7d() {
        let payload = json!({
            "five_hour": { "utilization": 22.0, "resets_at": "2026-12-09T14:00:00Z" },
            "seven_day": { "utilization": 40.5, "resets_at": "2026-12-15T00:00:00Z" }
        });
        let snap = parse_claude_oauth_usage(&payload, Some("max"));
        assert_eq!(snap.plan_name.as_deref(), Some("max"));
        assert_eq!(snap.claim_status, ClaimStatus::Unsupported);
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].key, "window_5h");
        assert!((snap.buckets[0].remaining - 78.0).abs() < 0.01);
        assert_eq!(snap.buckets[1].key, "window_7d");
        assert!((snap.buckets[1].remaining - 59.5).abs() < 0.01);
    }

    #[test]
    fn session_backup_and_restore_roundtrip() {
        let dir = std::env::temp_dir().join(format!("qwitch-claude-sub-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let cred_file = dir.join(".credentials.json");
        std::fs::write(&cred_file, r#"{"claudeAiOauth":{"accessToken":"orig"}}"#).expect("write");

        let backup = backup_files(std::slice::from_ref(&cred_file)).expect("backup");
        write_private_file_atomic(&cred_file, br#"{"claudeAiOauth":{"accessToken":"new"}}"#)
            .expect("overwrite");
        restore_files(&backup).expect("restore");

        let content = std::fs::read_to_string(&cred_file).expect("read");
        assert!(content.contains("orig"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_qwitch_uid_prevents_cross_account_contamination() {
        let cred_a = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-a".to_string(),
            display_name: Some("A".to_string()),
            display_email: Some("a@example.com".to_string()),
            payload: CredentialPayload::Token {
                access_token: "token-a".to_string(),
                refresh_token: Some("rt-a".to_string()),
                expires_at: Some(1_900_000_000_000),
                extra: HashMap::new(),
            },
        };
        let cred_b = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-b".to_string(),
            display_name: Some("B".to_string()),
            display_email: Some("b@example.com".to_string()),
            payload: CredentialPayload::Token {
                access_token: "token-b".to_string(),
                refresh_token: Some("rt-b".to_string()),
                expires_at: Some(1_900_000_000_000),
                extra: HashMap::new(),
            },
        };

        let bytes_b = build_credentials_json_bytes(&cred_b).expect("build b");
        let mut parsed_b =
            parse_claude_credentials_json(&String::from_utf8_lossy(&bytes_b)).expect("parse b");
        enrich_local_identity(&mut parsed_b);
        assert_eq!(parsed_b.uid, "claude-account-b");
        assert!(!is_same_local_claude_account(&cred_a, &parsed_b));
        assert!(is_same_local_claude_account(&cred_b, &parsed_b));
    }

    /// 回归（P2-2）：raw_credentials_json 不得遮蔽 payload 中更新后的令牌字段。
    /// 粘贴新 token / OAuth 更新 / 合并刷新后写盘，必须落新值而不是旧快照。
    #[test]
    fn raw_credentials_json_does_not_shadow_updated_tokens() {
        let old_raw = json!({
            "claudeAiOauth": {
                "accessToken": "old-access",
                "refreshToken": "old-refresh",
                "expiresAt": 1000i64,
                "subscriptionType": "max"
            }
        })
        .to_string();
        let mut extra = HashMap::new();
        extra.insert("raw_credentials_json".to_string(), old_raw);
        let cred = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-x".to_string(),
            display_name: Some("max".to_string()),
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "new-access".to_string(),
                refresh_token: Some("new-refresh".to_string()),
                expires_at: Some(2_000_000_000_000),
                extra,
            },
        };

        let bytes = build_credentials_json_bytes(&cred).expect("build");
        let parsed = parse_claude_credentials_json(&String::from_utf8_lossy(&bytes))
            .expect("parse written bytes");
        match parsed.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                extra,
            } => {
                assert_eq!(access_token, "new-access");
                assert_eq!(refresh_token.as_deref(), Some("new-refresh"));
                assert_eq!(expires_at, Some(2_000_000_000_000));
                // 非令牌元数据应保留
                assert_eq!(
                    extra.get("subscription_type").map(String::as_str),
                    Some("max")
                );
            }
            _ => panic!("expected token payload"),
        }
        let doc: Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(doc["qwitchAccountUid"], json!("claude-account-x"));
    }

    #[test]
    fn raw_credentials_json_drops_stale_refresh_when_payload_has_none() {
        let old_raw = json!({
            "claudeAiOauth": {
                "accessToken": "old-access",
                "refreshToken": "revoked-refresh",
                "expiresAt": 1000i64,
                "expires_at": 1000i64
            }
        })
        .to_string();
        let mut extra = HashMap::new();
        extra.insert("raw_credentials_json".to_string(), old_raw);
        let cred = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-z".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "new-access".to_string(),
                refresh_token: None,
                expires_at: Some(3_000_000_000_000),
                extra,
            },
        };
        let bytes = build_credentials_json_bytes(&cred).expect("build");
        let doc: Value = serde_json::from_slice(&bytes).expect("json");
        let oauth = &doc["claudeAiOauth"];
        assert!(oauth.get("refreshToken").is_none());
        assert!(oauth.get("refresh_token").is_none());
        assert_eq!(oauth["expiresAt"], json!(3_000_000_000_000i64));
        assert_eq!(oauth["expires_at"], json!(3_000_000_000_000i64));
    }

    /// raw 文档使用根级 snake_case 字段时同样要以 payload 覆盖。
    #[test]
    fn raw_credentials_json_root_snake_case_is_updated_from_payload() {
        let old_raw = json!({
            "access_token": "old-access",
            "refresh_token": "old-refresh",
            "expires_at": 1000i64
        })
        .to_string();
        let mut extra = HashMap::new();
        extra.insert("raw_credentials_json".to_string(), old_raw);
        let cred = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-y".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "new-access".to_string(),
                refresh_token: Some("new-refresh".to_string()),
                expires_at: Some(2_000_000_000_000),
                extra,
            },
        };
        let bytes = build_credentials_json_bytes(&cred).expect("build");
        let parsed = parse_claude_credentials_json(&String::from_utf8_lossy(&bytes))
            .expect("parse written bytes");
        match parsed.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                ..
            } => {
                assert_eq!(access_token, "new-access");
                assert_eq!(refresh_token.as_deref(), Some("new-refresh"));
                assert_eq!(expires_at, Some(2_000_000_000_000));
            }
            _ => panic!("expected token payload"),
        }
    }

    #[test]
    fn claude_reclaim_rejects_expired_or_older_disk_token() {
        let now_ms = 2_000_000_000_000i64;
        let cur = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-z".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "cur-fresh".to_string(),
                refresh_token: Some("rt-cur".to_string()),
                expires_at: Some(now_ms + 3_600_000),
                extra: HashMap::new(),
            },
        };
        let expired_disk = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-z".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "disk-old".to_string(),
                refresh_token: Some("rt-old".to_string()),
                expires_at: Some(now_ms - 60_000),
                extra: HashMap::new(),
            },
        };
        let fresher_disk = CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid: "claude-account-z".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "disk-newer".to_string(),
                refresh_token: Some("rt-newer".to_string()),
                expires_at: Some(now_ms + 7_200_000),
                extra: HashMap::new(),
            },
        };
        assert!(
            ClaudeSubAdapter::pick_fresher_claude_candidate(&cur, expired_disk, now_ms).is_none()
        );
        assert!(
            ClaudeSubAdapter::pick_fresher_claude_candidate(&cur, fresher_disk, now_ms).is_some()
        );
    }

    #[test]
    fn parse_credentials_normalizes_seconds_and_guards_synthetic_uid() {
        let raw = r#"{"claudeAiOauth":{"accessToken":"tok","expiresAt":1750000000}}"#;
        let env = parse_claude_credentials_json(raw).expect("parse ok");
        match env.payload {
            CredentialPayload::Token { expires_at, .. } => {
                assert_eq!(expires_at, Some(1_750_000_000_000));
            }
            _ => panic!("expected Token"),
        }
        assert!(is_synthetic_claude_uid("claude-0123456789abcdef"));
        assert!(!is_synthetic_claude_uid(
            "claude-550e8400-e29b-41d4-a716-446655440000"
        ));
    }
}
