use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL, Engine as _};
use chrono::{TimeZone, Utc};
use rand::RngCore;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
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

use crate::providers::codex_sub::paths::codex_auth_path;

const TOOL_ID: &str = "codex_sub";
const CODEX_USER_AGENT: &str = "codex_cli_rs/0.1.0";
const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
const OAUTH_AUTHORIZE_URL: &str = "https://auth.openai.com/oauth/authorize";
const OAUTH_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const CODEX_OAUTH_SCOPES: &str =
    "openid profile email offline_access api.connectors.read api.connectors.invoke";
pub const CODEX_CALLBACK_PORT: u16 = 1455;
const REFRESH_SKEW_MS: i64 = 5 * 60 * 1000;

pub struct CodexOAuthFlow {
    pub auth_url: String,
    pub redirect_uri: String,
    pub state: String,
    pub verifier: String,
    pub callback_port: u16,
}

pub struct CodexSubAdapter {
    manifest: AdapterManifest,
}

impl CodexSubAdapter {
    pub fn new() -> Self {
        Self {
            manifest: AdapterManifest {
                id: TOOL_ID.to_string(),
                name: "Codex Subscription".to_string(),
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

impl Default for CodexSubAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl CodexSubAdapter {
    pub fn create_oauth_flow(callback_port: u16) -> Result<CodexOAuthFlow, AdapterError> {
        let mut verifier_bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut verifier_bytes);
        let verifier = BASE64_URL.encode(verifier_bytes);
        let challenge = BASE64_URL.encode(Sha256::digest(verifier.as_bytes()));

        let mut state_bytes = [0u8; 16];
        rand::rngs::OsRng.fill_bytes(&mut state_bytes);
        let state = BASE64_URL.encode(state_bytes);

        let redirect_uri = format!("http://localhost:{callback_port}/auth/callback");
        let mut url =
            reqwest::Url::parse(OAUTH_AUTHORIZE_URL).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("Invalid Codex authorize URL: {e}"),
            })?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", CODEX_CLIENT_ID)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", CODEX_OAUTH_SCOPES)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("id_token_add_organizations", "true")
            .append_pair("codex_cli_simplified_flow", "true")
            .append_pair("state", &state)
            .append_pair("originator", "codex_cli_rs");

        Ok(CodexOAuthFlow {
            auth_url: url.to_string(),
            redirect_uri,
            state,
            verifier,
            callback_port,
        })
    }

    pub async fn exchange_oauth_code(
        code: &str,
        verifier: &str,
        redirect_uri: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let client = shared_http_client();
        let resp = client
            .post(OAUTH_TOKEN_URL)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, CODEX_USER_AGENT)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect_uri),
                ("client_id", CODEX_CLIENT_ID),
                ("code_verifier", verifier),
            ])
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "Codex OAuth token exchange failed: {}",
                    crate::gateway::format_reqwest_error_chain(e)
                ),
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_CODEX_SUB_CTX_OAUTH_EXCHANGE"));
        }
        let val: Value = serde_json::from_str(&body).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("Invalid Codex OAuth token JSON: {e}"),
        })?;
        let access_token =
            non_empty_str(val.get("access_token")).ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: "ERR_CODEX_MISSING_ACCESS_TOKEN".into(),
            })?;
        let refresh_token = non_empty_str(val.get("refresh_token"));
        let id_token = non_empty_str(val.get("id_token"));
        let account_id = id_token
            .as_deref()
            .and_then(decode_jwt_payload)
            .and_then(|c| {
                c.get("https://api.openai.com/auth")
                    .and_then(|a| non_empty_str(a.get("chatgpt_account_id")))
            });

        let mut tokens = serde_json::Map::new();
        tokens.insert("access_token".into(), Value::String(access_token));
        if let Some(rt) = refresh_token {
            tokens.insert("refresh_token".into(), Value::String(rt));
        }
        if let Some(id_tok) = id_token {
            tokens.insert("id_token".into(), Value::String(id_tok));
        }
        if let Some(acc_id) = account_id {
            tokens.insert("account_id".into(), Value::String(acc_id));
        }
        let auth_json = json!({
            "OPENAI_API_KEY": Value::Null,
            "auth_mode": "chatgpt",
            "tokens": Value::Object(tokens),
            "last_refresh": Utc::now().to_rfc3339(),
        });
        let raw = serde_json::to_string_pretty(&auth_json).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: e.to_string(),
        })?;
        parse_codex_auth_json(&raw)
    }

    fn pick_fresher_codex_candidate(
        cred: &CredentialEnvelope,
        disk_env: CredentialEnvelope,
    ) -> Option<CredentialEnvelope> {
        if disk_env.uid != cred.uid || CredentialEnvelope::is_fallback_uid(&cred.uid) {
            return None;
        }
        let cur_parts = token_parts(cred).ok()?;
        let disk_parts = token_parts(&disk_env).ok()?;
        let now_ms = Utc::now().timestamp_millis();
        if disk_parts.expires_at.is_some_and(|d| d <= now_ms + 60_000) {
            return None;
        }
        if let (Some(c), Some(d)) = (cur_parts.expires_at, disk_parts.expires_at) {
            if d <= c {
                return None;
            }
        }
        let is_fresher = disk_parts.access_token != cur_parts.access_token
            || disk_parts.refresh_token != cur_parts.refresh_token
            || match (cur_parts.expires_at, disk_parts.expires_at) {
                (Some(c), Some(d)) => d > c + 30_000,
                (None, Some(_)) => true,
                _ => false,
            };
        if !is_fresher {
            return None;
        }
        Some(disk_env)
    }

    fn try_reclaim_fresher_from_disk(cred: &CredentialEnvelope) -> Option<CredentialEnvelope> {
        let raw = std::fs::read_to_string(codex_auth_path()).ok()?;
        let disk_env = parse_codex_auth_json(&raw).ok()?;
        Self::pick_fresher_codex_candidate(cred, disk_env)
    }

    fn sync_refreshed_to_disk_if_active(updated: &CredentialEnvelope) {
        if CredentialEnvelope::is_fallback_uid(&updated.uid) {
            return;
        }
        let path = codex_auth_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return;
        };
        let Ok(disk_env) = parse_codex_auth_json(&raw) else {
            return;
        };
        if disk_env.uid != updated.uid {
            return;
        }
        if let Ok(bytes) = build_auth_json_bytes(updated) {
            if let Err(e) = write_private_file_atomic(&path, &bytes) {
                eprintln!("Codex 刷新后回写 auth.json 失败: {e}");
            }
        }
    }
}

fn non_empty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn decode_jwt_payload(token: &str) -> Option<Value> {
    let seg = token.split('.').nth(1)?;
    let bytes = BASE64_URL.decode(seg.as_bytes()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn jwt_exp_ms(token: &str) -> Option<i64> {
    let payload = decode_jwt_payload(token)?;
    let exp = payload.get("exp").and_then(Value::as_i64)?;
    Some(if exp < 10_000_000_000 {
        exp * 1000
    } else {
        exp
    })
}

fn hash_uid(seed: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(seed.as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    format!("codex-{}", &hex[..16])
}

fn epoch_to_rfc3339(v: Option<&Value>) -> Option<String> {
    let raw = v?;
    if let Some(s) = raw.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let num = raw
        .as_i64()
        .or_else(|| raw.as_f64().map(|f| f.round() as i64))?;
    let secs = if num > 10_000_000_000 {
        num / 1000
    } else {
        num
    };
    Utc.timestamp_opt(secs, 0)
        .single()
        .map(|dt| dt.to_rfc3339())
}

pub fn parse_codex_auth_json(raw: &str) -> Result<CredentialEnvelope, AdapterError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_CODEX_EMPTY_INPUT".into(),
        });
    }

    let doc: Value = serde_json::from_str(trimmed).map_err(|_| AdapterError::Unified {
        code: UnifiedErrorCode::InvalidCredential,
        message: "ERR_CODEX_INVALID_AUTH_JSON".into(),
    })?;

    let tokens = doc.get("tokens").unwrap_or(&doc);
    let access_token = non_empty_str(tokens.get("access_token"))
        .or_else(|| non_empty_str(doc.get("OPENAI_API_KEY")))
        .or_else(|| non_empty_str(doc.get("openaiApiKey")))
        .ok_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_CODEX_MISSING_ACCESS_TOKEN".into(),
        })?;
    let refresh_token = non_empty_str(tokens.get("refresh_token"));
    let id_token = non_empty_str(tokens.get("id_token"));
    let mut chatgpt_account_id = non_empty_str(tokens.get("account_id"));

    let claims = id_token
        .as_deref()
        .and_then(decode_jwt_payload)
        .or_else(|| decode_jwt_payload(&access_token));

    let email = claims.as_ref().and_then(|c| non_empty_str(c.get("email")));
    let sub = claims.as_ref().and_then(|c| non_empty_str(c.get("sub")));
    if chatgpt_account_id.is_none() {
        chatgpt_account_id = claims
            .as_ref()
            .and_then(|c| c.get("https://api.openai.com/auth"))
            .and_then(|a| non_empty_str(a.get("chatgpt_account_id")));
    }

    let uid = chatgpt_account_id
        .clone()
        .or_else(|| sub.clone())
        .or_else(|| email.clone())
        .unwrap_or_else(|| hash_uid(&access_token));

    let display_name = email.clone().or_else(|| chatgpt_account_id.clone());
    let expires_at = jwt_exp_ms(&access_token);

    let mut extra = HashMap::new();
    extra.insert("raw_auth_json".to_string(), trimmed.to_string());
    if let Some(acc_id) = chatgpt_account_id {
        extra.insert("chatgpt_account_id".to_string(), acc_id);
    }

    Ok(CredentialEnvelope {
        tool_id: TOOL_ID.to_string(),
        uid,
        display_name,
        display_email: email,
        payload: CredentialPayload::Token {
            access_token,
            refresh_token,
            expires_at,
            extra,
        },
    })
}

pub fn parse_wham_usage(val: &Value) -> QuotaSnapshot {
    let plan_name = non_empty_str(val.get("plan_type"));
    let rate = val.get("rate_limit");
    let mut buckets = Vec::new();

    if let Some(primary) = rate.and_then(|r| r.get("primary_window")) {
        let used = primary
            .get("used_percent")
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
            reset_at: epoch_to_rfc3339(primary.get("reset_at")),
            has_total: true,
        });
    }

    if let Some(secondary) = rate.and_then(|r| r.get("secondary_window")) {
        let used = secondary
            .get("used_percent")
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
            reset_at: epoch_to_rfc3339(secondary.get("reset_at")),
            has_total: true,
        });
    }

    QuotaSnapshot {
        plan_name,
        claim_status: ClaimStatus::Unsupported,
        buckets,
        fetched_at: Utc::now().to_rfc3339(),
    }
}

struct CodexTokenParts<'a> {
    access_token: &'a str,
    refresh_token: Option<&'a str>,
    expires_at: Option<i64>,
    account_id: Option<&'a str>,
}

fn token_parts(cred: &CredentialEnvelope) -> Result<CodexTokenParts<'_>, AdapterError> {
    match &cred.payload {
        CredentialPayload::Token {
            access_token,
            refresh_token,
            expires_at,
            extra,
        } => Ok(CodexTokenParts {
            access_token: access_token.as_str(),
            refresh_token: refresh_token.as_deref(),
            expires_at: *expires_at,
            account_id: extra.get("chatgpt_account_id").map(String::as_str),
        }),
        _ => Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_CODEX_INVALID_CREDENTIAL_PAYLOAD".into(),
        }),
    }
}

fn build_auth_json_bytes(cred: &CredentialEnvelope) -> Result<Vec<u8>, AdapterError> {
    if let CredentialPayload::Token {
        access_token,
        refresh_token,
        extra,
        ..
    } = &cred.payload
    {
        if let Some(raw) = extra.get("raw_auth_json").filter(|s| !s.trim().is_empty()) {
            if let Ok(mut doc) = serde_json::from_str::<Value>(raw) {
                if let Some(tokens_obj) = doc.get_mut("tokens").and_then(Value::as_object_mut) {
                    tokens_obj.insert("access_token".into(), Value::String(access_token.clone()));
                    if let Some(rt) = refresh_token {
                        tokens_obj.insert("refresh_token".into(), Value::String(rt.clone()));
                    }
                    return serde_json::to_vec_pretty(&doc).map_err(|e| AdapterError::Unified {
                        code: UnifiedErrorCode::InternalError,
                        message: e.to_string(),
                    });
                }
            }
        }
        let mut tokens = serde_json::Map::new();
        tokens.insert("access_token".into(), Value::String(access_token.clone()));
        if let Some(rt) = refresh_token {
            tokens.insert("refresh_token".into(), Value::String(rt.clone()));
        }
        if let Some(acc_id) = extra.get("chatgpt_account_id") {
            tokens.insert("account_id".into(), Value::String(acc_id.clone()));
        }
        let doc = json!({ "tokens": Value::Object(tokens) });
        serde_json::to_vec_pretty(&doc).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: e.to_string(),
        })
    } else {
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_CODEX_INVALID_CREDENTIAL_PAYLOAD".into(),
        })
    }
}

fn codex_auth_path_for(host: &dyn PlatformHost) -> PathBuf {
    host.client_config_dir(TOOL_ID)
        .unwrap_or_else(|_| crate::providers::codex_sub::paths::codex_home_dir())
        .join("auth.json")
}

#[async_trait]
impl ToolAdapter for CodexSubAdapter {
    fn manifest(&self) -> &AdapterManifest {
        &self.manifest
    }

    fn detect_local_active_uid(&self, host: &dyn PlatformHost) -> Option<String> {
        let raw = std::fs::read_to_string(codex_auth_path_for(host)).ok()?;
        parse_codex_auth_json(&raw).ok().map(|c| c.uid)
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let path = codex_auth_path_for(host);
        let raw = std::fs::read_to_string(&path).map_err(|_| AdapterError::Unified {
            code: UnifiedErrorCode::ClientNotFound,
            message: format!("ERR_CODEX_AUTH_NOT_FOUND|{}", path.display()),
        })?;
        parse_codex_auth_json(&raw)
    }

    async fn parse_manual_token(
        &self,
        raw_input: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_CODEX_EMPTY_INPUT".into(),
            });
        }
        if trimmed.starts_with('{') {
            return parse_codex_auth_json(trimmed);
        }
        let claims = decode_jwt_payload(trimmed);
        let email = claims.as_ref().and_then(|c| non_empty_str(c.get("email")));
        let account_id = claims
            .as_ref()
            .and_then(|c| c.get("https://api.openai.com/auth"))
            .and_then(|a| non_empty_str(a.get("chatgpt_account_id")));
        let uid = account_id
            .clone()
            .or_else(|| email.clone())
            .unwrap_or_else(|| hash_uid(trimmed));
        let mut extra = HashMap::new();
        if let Some(acc_id) = account_id {
            extra.insert("chatgpt_account_id".to_string(), acc_id);
        }
        Ok(CredentialEnvelope {
            tool_id: TOOL_ID.to_string(),
            uid,
            display_name: email.clone(),
            display_email: email,
            payload: CredentialPayload::Token {
                access_token: trimmed.to_string(),
                refresh_token: None,
                expires_at: jwt_exp_ms(trimmed),
                extra,
            },
        })
    }

    async fn inspect_quota(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let parts = token_parts(cred)?;
        let client = shared_http_client();
        let mut req = client
            .get(USAGE_URL)
            .header(AUTHORIZATION, format!("Bearer {}", parts.access_token))
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, CODEX_USER_AGENT);
        if let Some(acc_id) = parts.account_id.filter(|s| !s.trim().is_empty()) {
            req = req.header("ChatGPT-Account-Id", acc_id);
        }
        let resp = req.send().await.map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!(
                "Codex usage request failed: {}",
                crate::gateway::format_reqwest_error_chain(e)
            ),
        })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_CODEX_SUB_CTX_QUOTA"));
        }
        let val: Value = serde_json::from_str(&body).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("Invalid Codex usage JSON: {e}"),
        })?;
        Ok(parse_wham_usage(&val))
    }

    async fn claim_daily(
        &self,
        _cred: &CredentialEnvelope,
        _precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        Ok(ClaimResult {
            claimed: false,
            reward_summary: "Daily check-in is not supported for Codex subscriptions.".into(),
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
        let parts = token_parts(cred)?;
        if let Some(exp) = parts.expires_at {
            let now = Utc::now().timestamp_millis();
            if exp - now > REFRESH_SKEW_MS {
                return Ok(None);
            }
        }
        self.force_refresh_credential(cred).await
    }

    async fn force_refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let parts = token_parts(cred)?;
        if let Some(reclaimed) = Self::try_reclaim_fresher_from_disk(cred) {
            if let Ok(reclaimed_parts) = token_parts(&reclaimed) {
                let now_ms = Utc::now().timestamp_millis();
                if reclaimed_parts.access_token != parts.access_token
                    || reclaimed_parts
                        .expires_at
                        .is_some_and(|exp| exp - now_ms > REFRESH_SKEW_MS)
                {
                    return Ok(Some(reclaimed));
                }
            }
        }
        let Some(rt) = parts.refresh_token.filter(|s| !s.trim().is_empty()) else {
            return Ok(None);
        };
        let client = shared_http_client();
        let resp = client
            .post(OAUTH_TOKEN_URL)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(USER_AGENT, CODEX_USER_AGENT)
            .form(&[
                ("grant_type", "refresh_token"),
                ("client_id", CODEX_CLIENT_ID),
                ("refresh_token", rt),
            ])
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "Codex OAuth refresh failed: {}",
                    crate::gateway::format_reqwest_error_chain(e)
                ),
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            if matches!(status.as_u16(), 400 | 401) {
                if let Some(reclaimed) = Self::try_reclaim_fresher_from_disk(cred) {
                    return Ok(Some(reclaimed));
                }
            }
            if status.as_u16() == 400 {
                let lower = body.to_ascii_lowercase();
                if [
                    "invalid_grant",
                    "refresh_token_reused",
                    "refresh_token_expired",
                    "invalid_token",
                    "token_revoked",
                ]
                .iter()
                .any(|kw| lower.contains(kw))
                {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::AuthExpired,
                        message: format!(
                            "Codex OAuth refresh token expired or revoked (HTTP 400): {}",
                            body.chars().take(200).collect::<String>()
                        ),
                    });
                }
            }
            return Err(map_http_status(status, "ERR_CODEX_SUB_CTX_REFRESH"));
        }
        let val: Value = serde_json::from_str(&body).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("Invalid Codex OAuth refresh JSON: {e}"),
        })?;
        let new_access =
            non_empty_str(val.get("access_token")).ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: "ERR_CODEX_REFRESH_NO_ACCESS_TOKEN".into(),
            })?;
        let new_refresh = non_empty_str(val.get("refresh_token")).or_else(|| Some(rt.to_string()));
        let new_exp = jwt_exp_ms(&new_access).or_else(|| {
            val.get("expires_in")
                .and_then(Value::as_i64)
                .map(|secs| Utc::now().timestamp_millis() + secs * 1000)
        });

        let mut next = cred.clone();
        if let CredentialPayload::Token {
            access_token,
            refresh_token,
            expires_at,
            ..
        } = &mut next.payload
        {
            *access_token = new_access;
            *refresh_token = new_refresh;
            *expires_at = new_exp;
        }
        if let Ok(updated_bytes) = build_auth_json_bytes(&next) {
            if let Ok(updated_str) = String::from_utf8(updated_bytes) {
                if let CredentialPayload::Token { extra, .. } = &mut next.payload {
                    extra.insert("raw_auth_json".to_string(), updated_str);
                }
            }
        }
        Self::sync_refreshed_to_disk_if_active(&next);
        Ok(Some(next))
    }

    async fn backup_session(&self, host: &dyn PlatformHost) -> Result<SessionBackup, AdapterError> {
        let paths: Vec<PathBuf> = vec![codex_auth_path_for(host)];
        backup_files(&paths)
    }

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        let bytes = build_auth_json_bytes(cred)?;
        write_private_file_atomic(&codex_auth_path_for(host), &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::restore_files;
    use uuid::Uuid;

    fn fake_jwt(payload: &Value) -> String {
        let hdr = BASE64_URL.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let body = BASE64_URL.encode(payload.to_string().as_bytes());
        format!("{hdr}.{body}.sig")
    }

    #[test]
    fn parses_codex_auth_json_with_jwt_claims() {
        let id_tok = fake_jwt(&json!({
            "email": "dev@example.com",
            "sub": "user-123",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-abc"
            },
            "exp": 1893456000
        }));
        let raw = json!({
            "tokens": {
                "access_token": "acc-tok",
                "refresh_token": "ref-tok",
                "id_token": id_tok
            }
        })
        .to_string();

        let env = parse_codex_auth_json(&raw).expect("parse");
        assert_eq!(env.tool_id, "codex_sub");
        assert_eq!(env.uid, "acct-abc");
        assert_eq!(env.display_email.as_deref(), Some("dev@example.com"));
        if let CredentialPayload::Token {
            access_token,
            refresh_token,
            extra,
            ..
        } = &env.payload
        {
            assert_eq!(access_token, "acc-tok");
            assert_eq!(refresh_token.as_deref(), Some("ref-tok"));
            assert_eq!(
                extra.get("chatgpt_account_id").map(String::as_str),
                Some("acct-abc")
            );
        } else {
            panic!("expected token payload");
        }
    }

    #[test]
    fn parses_wham_usage_5h_and_7d_windows() {
        let payload = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": { "used_percent": 32.5, "reset_at": 1765300000 },
                "secondary_window": { "used_percent": 15.0, "reset_at": 1765800000 }
            }
        });
        let snap = parse_wham_usage(&payload);
        assert_eq!(snap.plan_name.as_deref(), Some("plus"));
        assert_eq!(snap.claim_status, ClaimStatus::Unsupported);
        assert_eq!(snap.buckets.len(), 2);
        assert_eq!(snap.buckets[0].key, "window_5h");
        assert!((snap.buckets[0].remaining - 67.5).abs() < 0.01);
        assert_eq!(snap.buckets[1].key, "window_7d");
        assert!((snap.buckets[1].remaining - 85.0).abs() < 0.01);
    }

    #[test]
    fn session_backup_and_restore_roundtrip() {
        let dir = std::env::temp_dir().join(format!("qwitch-codex-sub-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let auth_file = dir.join("auth.json");
        std::fs::write(&auth_file, r#"{"tokens":{"access_token":"orig"}}"#).expect("write");

        let backup = backup_files(std::slice::from_ref(&auth_file)).expect("backup");
        write_private_file_atomic(&auth_file, br#"{"tokens":{"access_token":"new"}}"#)
            .expect("overwrite");
        restore_files(&backup).expect("restore");

        let content = std::fs::read_to_string(&auth_file).expect("read");
        assert!(content.contains("orig"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_codex_pkce_oauth_flow() {
        let flow = CodexSubAdapter::create_oauth_flow(CODEX_CALLBACK_PORT).expect("flow");
        assert!(flow
            .auth_url
            .starts_with("https://auth.openai.com/oauth/authorize?"));
        let parsed = reqwest::Url::parse(&flow.auth_url).expect("url");
        let pairs: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            pairs.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            pairs.get("client_id").map(String::as_str),
            Some("app_EMoamEEZ73f0CkXaXp7hrann")
        );
        assert_eq!(
            pairs.get("redirect_uri").map(String::as_str),
            Some("http://localhost:1455/auth/callback")
        );
    }

    #[test]
    fn disk_reclaim_detects_fresher_codex_token_for_same_uid() {
        let old_jwt = fake_jwt(&json!({
            "email": "dev@example.com",
            "https://api.openai.com/auth": { "chatgpt_account_id": "acct-1" },
            "exp": 1700000000
        }));
        let new_jwt = fake_jwt(&json!({
            "email": "dev@example.com",
            "https://api.openai.com/auth": { "chatgpt_account_id": "acct-1" },
            "exp": 1893456000
        }));
        let old_env = parse_codex_auth_json(
            &json!({ "tokens": { "access_token": old_jwt, "refresh_token": "rt-1" } }).to_string(),
        )
        .expect("old");
        let new_env = parse_codex_auth_json(
            &json!({ "tokens": { "access_token": new_jwt, "refresh_token": "rt-2" } }).to_string(),
        )
        .expect("new");
        let other_env = parse_codex_auth_json(
            &json!({ "tokens": { "access_token": fake_jwt(&json!({
                "email": "other@example.com",
                "https://api.openai.com/auth": { "chatgpt_account_id": "acct-2" },
                "exp": 1893456000
            })), "refresh_token": "rt-3" } })
            .to_string(),
        )
        .expect("other");

        let reclaimed = CodexSubAdapter::pick_fresher_codex_candidate(&old_env, new_env.clone())
            .expect("should reclaim fresher token for same uid");
        assert_eq!(token_parts(&reclaimed).unwrap().refresh_token, Some("rt-2"));
        assert!(CodexSubAdapter::pick_fresher_codex_candidate(&new_env, old_env).is_none());
        assert!(CodexSubAdapter::pick_fresher_codex_candidate(&new_env, other_env).is_none());
    }
}
