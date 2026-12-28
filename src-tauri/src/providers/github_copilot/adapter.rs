use async_trait::async_trait;
use chrono::Utc;
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

use crate::adapter::common::{map_http_status, shared_http_client};
use crate::adapter::{
    AdapterCapabilities, AdapterError, AdapterManifest, ClaimFollowUp, ClaimResult, ClaimReward,
    RewardKind, ToolAdapter,
};
use crate::domain::{
    AuthMethod, ClaimStatus, CredentialEnvelope, CredentialPayload, QuotaBucket, QuotaSnapshot,
    UnifiedErrorCode,
};
use crate::platform::PlatformHost;

use crate::providers::github_copilot::paths::{copilot_config_candidates, gh_hosts_yml_path};

const TOOL_ID: &str = "github_copilot";
const COPILOT_USER_URL: &str = "https://api.github.com/copilot_internal/user";
const GITHUB_USER_URL: &str = "https://api.github.com/user";
const COPILOT_TOKEN_URL: &str = "https://api.github.com/copilot_internal/v2/token";
const DEFAULT_API_BASE: &str = "https://api.githubcopilot.com";
const COPILOT_OAUTH_CLIENT_ID: &str = "Iv1.b507a08c87ecfe98";
const GITHUB_DEVICE_CODE_URL: &str = "https://github.com/login/device/code";
const GITHUB_OAUTH_TOKEN_URL: &str = "https://github.com/login/oauth/access_token";

pub struct CopilotDeviceAuth {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_at_ms: i64,
    pub poll_interval_ms: u64,
}

impl CopilotDeviceAuth {
    pub fn is_expired(&self) -> bool {
        Utc::now().timestamp_millis() >= self.expires_at_ms
    }

    pub fn poll_interval_ms(&self) -> u64 {
        self.poll_interval_ms
    }
}

pub enum CopilotDevicePoll {
    Pending,
    SlowDown,
    Ready(Box<CredentialEnvelope>),
}

pub struct GithubCopilotAdapter {
    manifest: AdapterManifest,
}

impl GithubCopilotAdapter {
    pub fn new() -> Self {
        Self {
            manifest: AdapterManifest {
                id: TOOL_ID.to_string(),
                name: "GitHub Copilot".to_string(),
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
                    supports_client_switch: false,
                    claim_requires_client_switch: false,
                    supports_multi_instance: false,
                },
            },
        }
    }
}

impl Default for GithubCopilotAdapter {
    fn default() -> Self {
        Self::new()
    }
}

async fn fetch_github_user(oauth_token: &str) -> (Option<String>, Option<String>) {
    let client = shared_http_client();
    let Ok(resp) = client
        .get(GITHUB_USER_URL)
        .header(AUTHORIZATION, format!("Bearer {oauth_token}"))
        .header(ACCEPT, "application/vnd.github+json")
        .header(USER_AGENT, "Qwitch")
        .send()
        .await
    else {
        return (None, None);
    };
    if !resp.status().is_success() {
        return (None, None);
    }
    let Ok(val) = resp.json::<Value>().await else {
        return (None, None);
    };
    (
        non_empty_str(val.get("login")),
        non_empty_str(val.get("email")),
    )
}

impl GithubCopilotAdapter {
    pub async fn create_device_authorization() -> Result<CopilotDeviceAuth, AdapterError> {
        let client = shared_http_client();
        let resp = client
            .post(GITHUB_DEVICE_CODE_URL)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "Qwitch")
            .form(&[
                ("client_id", COPILOT_OAUTH_CLIENT_ID),
                ("scope", "read:user"),
            ])
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "GitHub device code request failed: {}",
                    crate::gateway::format_reqwest_error_chain(e)
                ),
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_COPILOT_CTX_DEVICE_CODE"));
        }
        let val: Value = serde_json::from_str(&body).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("Invalid GitHub device code JSON: {e}"),
        })?;
        let device_code =
            non_empty_str(val.get("device_code")).ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "GitHub device code response missing device_code".into(),
            })?;
        let user_code =
            non_empty_str(val.get("user_code")).ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "GitHub device code response missing user_code".into(),
            })?;
        let verification_uri = non_empty_str(val.get("verification_uri"))
            .unwrap_or_else(|| "https://github.com/login/device".to_string());
        let expires_in = val
            .get("expires_in")
            .and_then(Value::as_i64)
            .unwrap_or(900)
            .max(60);
        let interval = val
            .get("interval")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .max(2);
        Ok(CopilotDeviceAuth {
            device_code,
            user_code,
            verification_uri,
            expires_at_ms: Utc::now().timestamp_millis() + expires_in * 1000,
            poll_interval_ms: interval * 1000,
        })
    }

    pub async fn poll_device_authorization(
        auth: &CopilotDeviceAuth,
    ) -> Result<CopilotDevicePoll, AdapterError> {
        let client = shared_http_client();
        let resp = client
            .post(GITHUB_OAUTH_TOKEN_URL)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "Qwitch")
            .form(&[
                ("client_id", COPILOT_OAUTH_CLIENT_ID),
                ("device_code", auth.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "GitHub device token poll failed: {}",
                    crate::gateway::format_reqwest_error_chain(e)
                ),
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_COPILOT_CTX_DEVICE_POLL"));
        }
        let val: Value = serde_json::from_str(&body).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("Invalid GitHub device token JSON: {e}"),
        })?;
        if let Some(err_code) = non_empty_str(val.get("error")) {
            return match err_code.as_str() {
                "authorization_pending" => Ok(CopilotDevicePoll::Pending),
                "slow_down" => Ok(CopilotDevicePoll::SlowDown),
                "expired_token" => Err(AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    message: "GitHub device code expired; please retry".into(),
                }),
                "access_denied" => Err(AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    message: "GitHub sign-in was declined".into(),
                }),
                _ => Err(AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    message: format!("GitHub OAuth error: {err_code}"),
                }),
            };
        }
        let access_token =
            non_empty_str(val.get("access_token")).ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: "GitHub OAuth response missing access_token".into(),
            })?;
        let (login, email) = fetch_github_user(&access_token).await;
        let uid = login.clone().unwrap_or_else(|| hash_uid(&access_token));
        let mut extra = HashMap::new();
        extra.insert("auth_source".to_string(), "github_device_oauth".to_string());
        Ok(CopilotDevicePoll::Ready(Box::new(CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid,
            display_name: login,
            display_email: email,
            payload: CredentialPayload::Token {
                access_token,
                refresh_token: None,
                expires_at: None,
                extra,
            },
        })))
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
    format!("copilot-{}", &hex[..16])
}

pub fn parse_copilot_hosts_json(raw: &str) -> Result<CredentialEnvelope, AdapterError> {
    let doc: Value = serde_json::from_str(raw.trim()).map_err(|_| AdapterError::Unified {
        code: UnifiedErrorCode::InvalidCredential,
        message: "ERR_COPILOT_INVALID_HOSTS_JSON".into(),
    })?;

    let obj = doc.as_object().ok_or_else(|| AdapterError::Unified {
        code: UnifiedErrorCode::InvalidCredential,
        message: "ERR_COPILOT_HOSTS_NOT_OBJECT".into(),
    })?;

    for (_host, entry) in obj {
        if let Some(oauth_token) = non_empty_str(entry.get("oauth_token")) {
            let user = non_empty_str(entry.get("user"));
            let uid = user.clone().unwrap_or_else(|| hash_uid(&oauth_token));
            return Ok(CredentialEnvelope {
                tool_id: TOOL_ID.to_string(),
                uid,
                display_name: user,
                display_email: None,
                payload: CredentialPayload::Token {
                    access_token: oauth_token,
                    refresh_token: None,
                    expires_at: None,
                    extra: HashMap::new(),
                },
            });
        }
    }

    Err(AdapterError::Unified {
        code: UnifiedErrorCode::InvalidCredential,
        message: "ERR_COPILOT_MISSING_OAUTH_TOKEN".into(),
    })
}

/// 从 `gh` CLI 的 `hosts.yml` 中提取 `github.com` 下的 `user:`（新版 gh 将 token 存在系统钥匙串，
/// `hosts.yml` 可能不含 `oauth_token:`，需独立解析用户名）。
pub fn parse_gh_hosts_user(raw: &str) -> Option<String> {
    let mut in_github_com = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            in_github_com = trimmed.starts_with("github.com:");
            continue;
        }
        if !in_github_com {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("user:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

pub fn parse_gh_hosts_yml(raw: &str) -> Option<CredentialEnvelope> {
    let mut in_github_com = false;
    let mut oauth_token: Option<String> = None;
    let mut user: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            in_github_com = trimmed.starts_with("github.com:");
            continue;
        }
        if !in_github_com {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("oauth_token:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !val.is_empty() {
                oauth_token = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("user:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !val.is_empty() {
                user = Some(val.to_string());
            }
        }
    }

    let token = oauth_token?;
    let uid = user.clone().unwrap_or_else(|| hash_uid(&token));
    Some(CredentialEnvelope {
        tool_id: TOOL_ID.to_string(),
        uid,
        display_name: user,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: token,
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    })
}

fn read_gh_cli_token() -> Option<CredentialEnvelope> {
    let mut cmd = std::process::Command::new("gh");
    crate::platform::hide_console_std(&mut cmd);
    cmd.args(["auth", "token", "--hostname", "github.com"]);
    let output =
        crate::platform::run_command_with_timeout(cmd, std::time::Duration::from_secs(5)).ok()?;
    if !output.status.success() {
        return None;
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() {
        return None;
    }

    let user = std::fs::read_to_string(gh_hosts_yml_path())
        .ok()
        .and_then(|raw| parse_gh_hosts_user(&raw));
    let uid = user.clone().unwrap_or_else(|| hash_uid(&token));
    Some(CredentialEnvelope {
        tool_id: TOOL_ID.to_string(),
        uid,
        display_name: user,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: token,
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    })
}

pub fn parse_copilot_user_quota(val: &Value) -> QuotaSnapshot {
    let plan_name = non_empty_str(val.get("copilot_plan"));
    let reset_at = non_empty_str(val.get("quota_reset_date"));
    let mut buckets = Vec::new();

    if let Some(premium) = val
        .get("quota_snapshots")
        .and_then(|q| q.get("premium_interactions"))
    {
        let unlimited = premium
            .get("unlimited")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if unlimited {
            buckets.push(QuotaBucket {
                key: "premium_interactions".to_string(),
                label: "Premium Requests".to_string(),
                used: 0.0,
                total: 100.0,
                remaining: 100.0,
                unit: "%".to_string(),
                reset_at: reset_at.clone(),
                has_total: false,
            });
        } else {
            let entitlement = premium
                .get("entitlement")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .max(0.0);
            let remaining = premium
                .get("remaining")
                .and_then(Value::as_f64)
                .unwrap_or_else(|| {
                    let pct = premium
                        .get("percent_remaining")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    entitlement * (pct / 100.0)
                })
                .max(0.0);
            let used = (entitlement - remaining).max(0.0);
            buckets.push(QuotaBucket {
                key: "premium_interactions".to_string(),
                label: "Premium Requests".to_string(),
                used,
                total: entitlement,
                remaining,
                unit: "req".to_string(),
                reset_at,
                has_total: entitlement > 0.0,
            });
        }
    }

    QuotaSnapshot {
        plan_name,
        claim_status: ClaimStatus::Unsupported,
        buckets,
        fetched_at: Utc::now().to_rfc3339(),
    }
}

pub async fn exchange_copilot_token(oauth_token: &str) -> Result<(String, i64, String), String> {
    let client = shared_http_client();
    let resp = client
        .get(COPILOT_TOKEN_URL)
        .header(AUTHORIZATION, format!("token {oauth_token}"))
        .header(ACCEPT, "application/json")
        .header(USER_AGENT, "Qwitch")
        .header("Editor-Version", "vscode/1.99.0")
        .send()
        .await
        .map_err(|e| format!("Copilot token exchange failed: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "ERR_COPILOT_CTX_TOKEN_EXCHANGE|HTTP {}",
            status.as_u16()
        ));
    }
    let val: Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid Copilot token JSON: {e}"))?;
    let token = non_empty_str(val.get("token"))
        .ok_or_else(|| "Copilot token response missing `token`".to_string())?;
    let expires_at = val
        .get("expires_at")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| Utc::now().timestamp() + 1500);
    let api_base = val
        .get("endpoints")
        .and_then(|e| non_empty_str(e.get("api")))
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string());
    Ok((
        token,
        expires_at,
        api_base.trim_end_matches('/').to_string(),
    ))
}

#[async_trait]
impl ToolAdapter for GithubCopilotAdapter {
    fn manifest(&self) -> &AdapterManifest {
        &self.manifest
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        if let Ok(host_dir) = host.client_config_dir(TOOL_ID) {
            for filename in ["hosts.json", "apps.json"] {
                let candidate = host_dir.join(filename);
                if let Ok(raw) = std::fs::read_to_string(&candidate) {
                    if let Ok(env) = parse_copilot_hosts_json(&raw) {
                        return Ok(env);
                    }
                }
            }
        }
        for path in copilot_config_candidates() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(env) = parse_copilot_hosts_json(&raw) {
                    return Ok(env);
                }
            }
        }
        if let Ok(raw) = std::fs::read_to_string(gh_hosts_yml_path()) {
            if let Some(env) = parse_gh_hosts_yml(&raw) {
                return Ok(env);
            }
        }
        if let Some(env) = read_gh_cli_token() {
            return Ok(env);
        }
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::ClientNotFound,
            message: "ERR_COPILOT_LOCAL_CREDENTIALS_NOT_FOUND".into(),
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
                message: "ERR_COPILOT_EMPTY_INPUT".into(),
            });
        }
        if trimmed.starts_with('{') {
            return parse_copilot_hosts_json(trimmed);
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
        let oauth_token = match &cred.payload {
            CredentialPayload::Token { access_token, .. } => access_token.as_str(),
            _ => {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_COPILOT_INVALID_CREDENTIAL".into(),
                })
            }
        };
        let client = shared_http_client();
        let resp = client
            .get(COPILOT_USER_URL)
            .header(AUTHORIZATION, format!("token {oauth_token}"))
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "Qwitch")
            .header("Editor-Version", "vscode/1.99.0")
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "Copilot quota request failed: {}",
                    crate::gateway::format_reqwest_error_chain(e)
                ),
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_COPILOT_CTX_QUOTA"));
        }
        let val: Value = serde_json::from_str(&body).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("Invalid Copilot quota JSON: {e}"),
        })?;
        Ok(parse_copilot_user_quota(&val))
    }

    async fn claim_daily(
        &self,
        _cred: &CredentialEnvelope,
        _precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        Ok(ClaimResult {
            claimed: false,
            reward_summary: "Daily check-in is not supported for GitHub Copilot.".into(),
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

    async fn apply_session(
        &self,
        _host: &dyn PlatformHost,
        _cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::UnsupportedCapability,
            message: "ERR_COPILOT_CLIENT_SWITCH_UNSUPPORTED".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_copilot_hosts_json() {
        let raw = json!({
            "github.com:Iv1.b507a08c87ecfe98": {
                "user": "octocat",
                "oauth_token": "ghu_secret123"
            }
        })
        .to_string();

        let env = parse_copilot_hosts_json(&raw).expect("parse");
        assert_eq!(env.tool_id, "github_copilot");
        assert_eq!(env.uid, "octocat");
        assert_eq!(env.display_name.as_deref(), Some("octocat"));
        if let CredentialPayload::Token { access_token, .. } = &env.payload {
            assert_eq!(access_token, "ghu_secret123");
        } else {
            panic!("expected token");
        }
    }

    #[test]
    fn parses_copilot_user_quota_premium_requests() {
        let payload = json!({
            "copilot_plan": "individual",
            "quota_reset_date": "2026-01-01",
            "quota_snapshots": {
                "premium_interactions": {
                    "entitlement": 300,
                    "remaining": 240,
                    "percent_remaining": 80.0,
                    "unlimited": false
                }
            }
        });
        let snap = parse_copilot_user_quota(&payload);
        assert_eq!(snap.plan_name.as_deref(), Some("individual"));
        assert_eq!(snap.claim_status, ClaimStatus::Unsupported);
        assert_eq!(snap.buckets.len(), 1);
        assert_eq!(snap.buckets[0].key, "premium_interactions");
        assert_eq!(snap.buckets[0].total, 300.0);
        assert_eq!(snap.buckets[0].remaining, 240.0);
        assert_eq!(snap.buckets[0].used, 60.0);
        assert!(snap.buckets[0].has_total);
    }

    #[test]
    fn parses_gh_hosts_yml() {
        let yml = "\
github.com:
    git_protocol: https
    users:
        octocat:
    user: octocat
    oauth_token: gho_example_token_123
";
        let env = parse_gh_hosts_yml(yml).expect("parse gh hosts.yml");
        assert_eq!(env.tool_id, "github_copilot");
        assert_eq!(env.uid, "octocat");
        assert_eq!(env.display_name.as_deref(), Some("octocat"));
        if let CredentialPayload::Token { access_token, .. } = &env.payload {
            assert_eq!(access_token, "gho_example_token_123");
        } else {
            panic!("expected token");
        }
    }

    #[test]
    fn parses_gh_hosts_user_without_oauth_token() {
        let yml = "\
github.com:
    git_protocol: https
    user: keyring-octocat
";
        assert_eq!(parse_gh_hosts_user(yml).as_deref(), Some("keyring-octocat"));
        assert_eq!(parse_gh_hosts_user("gitlab.com:\n    user: other\n"), None);
    }
}
