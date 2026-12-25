use async_trait::async_trait;
use base64::{
    engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD as BASE64_URL},
    Engine as _,
};
use chrono::{TimeZone, Utc};
use reqwest::header::{ACCEPT, CONTENT_TYPE, USER_AGENT};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

use crate::adapter::common::{
    hash_fallback_uid, is_idempotent_claimed_phrase, is_valid_path_segment, json_uid_to_string,
    map_business_code, map_http_status, merge_post_claim_quota, shared_http_client,
};
use crate::adapter::{
    AdapterCapabilities, AdapterError, AdapterManifest, ClaimResult, SessionBackup, ToolAdapter,
};
use crate::domain::{
    AuthMethod, ClaimStatus, CredentialEnvelope, CredentialPayload, QuotaBucket, QuotaSnapshot,
    UnifiedErrorCode,
};
use crate::platform::PlatformHost;

const DEFAULT_SERVER_BASE: &str = "https://lobsterai-server.youdao.com";
const DEFAULT_PORTAL_LOGIN_URL: &str = "https://lobsterai.youdao.com/portal#/login";
const CLIENT_VERSION: &str = "2026.11.20";
const USER_AGENT_VALUE: &str = "LobsterAI/2026.11.20";
const LOBSTERAI_DB_FILE: &str = "lobsterai.sqlite";
const SNAPSHOT_TOKEN_FILE: &str = "decrypted_token.txt";
const SNAPSHOT_REFRESH_FILE: &str = "decrypted_refresh_token.txt";

const KV_AUTH_TOKENS: &str = "auth_tokens";
const KV_AUTH_USER: &str = "auth_user";
const KV_ENTERPRISE_CONTEXT: &str = "enterprise_account_context";
const EXTRA_AUTH_USER_JSON: &str = "auth_user_json";
const EXTRA_YID: &str = "yid";

/// accessToken 过期前 25 分钟主动刷新（覆盖 20 分钟后台保活巡检周期），避免查额/签到遇到 401。
const REFRESH_SKEW_SECS: i64 = 25 * 60;

#[derive(Debug, Clone)]
struct LobsterTokens {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<i64>,
    extra: HashMap<String, String>,
}

/// LobsterAI（网易有道桌面 AI Agent）内置适配器。
pub struct LobsterAiAdapter {
    manifest: AdapterManifest,
    http: reqwest::Client,
    server_base: String,
    host: Option<std::sync::Arc<dyn PlatformHost>>,
}

impl LobsterAiAdapter {
    pub fn new() -> Self {
        Self::with_server_base(DEFAULT_SERVER_BASE)
    }

    pub fn with_host(mut self, host: std::sync::Arc<dyn PlatformHost>) -> Self {
        self.host = Some(host);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_base_url(server_base: impl Into<String>) -> Self {
        Self::with_server_base(server_base)
    }

    fn with_server_base(server_base: impl Into<String>) -> Self {
        Self {
            manifest: AdapterManifest {
                id: "lobsterai".to_string(),
                name: "LobsterAI".to_string(),
                version: "0.1.0".to_string(),
                is_builtin: true,
                capabilities: AdapterCapabilities {
                    auth_methods: vec![
                        AuthMethod::LocalImport,
                        AuthMethod::WebviewOauth,
                        AuthMethod::TokenPaste,
                    ],
                    supports_quota_query: true,
                    supports_daily_claim: true,
                    supports_client_switch: true,
                    claim_requires_client_switch: false,
                    supports_multi_instance: false,
                },
            },
            http: shared_http_client().clone(),
            server_base: server_base.into().trim_end_matches('/').to_string(),
            host: None,
        }
    }

    /// 构造官方桌面授权登录入口 URL（经由 Qwitch 内置 WebView loop-back 拦截回调）。
    /// 对带 Hash 路由的门户地址（如 `.../portal#/login`），将参数写入 fragment 内查询串。
    pub fn build_oauth_login_url(redirect_uri: &str, state: &str) -> Result<String, AdapterError> {
        append_login_params(
            DEFAULT_PORTAL_LOGIN_URL,
            &[
                ("source", "electron"),
                ("redirect_uri", redirect_uri),
                ("state", state),
            ],
        )
    }

    /// 通过授权回调一次性 `authCode` 换取双令牌并构建可落盘凭据。
    pub async fn exchange_auth_code(code: &str) -> Result<CredentialEnvelope, AdapterError> {
        Self::new().exchange_auth_code_with_base(code).await
    }

    pub(crate) async fn exchange_auth_code_with_base(
        &self,
        code: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let clean = code.trim();
        if clean.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_OAUTH_AUTHCODE_MISSING".into(),
            });
        }
        let body = Self::keyfrom_body(serde_json::json!({ "authCode": clean }));
        let resp = self
            .post_json(
                "/api/auth/exchange",
                None,
                &body,
                "ERR_LOBSTERAI_CTX_EXCHANGE_TOKEN",
            )
            .await?;
        let data = Self::check_api_envelope(&resp, "ERR_LOBSTERAI_CTX_EXCHANGE_TOKEN")?;
        let access_token = data
            .get("accessToken")
            .and_then(non_empty_str)
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_LOBSTERAI_OAUTH_MISSING_ACCESS_TOKEN".into(),
            })?;
        let refresh_token = data.get("refreshToken").and_then(non_empty_str);
        let user_from_exchange = data.get("user").filter(|v| v.is_object()).cloned();
        let user = match user_from_exchange {
            Some(u) => Some(u),
            None => self.fetch_user_profile(&access_token).await.ok(),
        };
        Self::build_envelope(access_token, refresh_token, user.as_ref())
    }

    fn db_path(host: &dyn PlatformHost) -> Result<PathBuf, AdapterError> {
        let dir = host
            .client_config_dir("lobsterai")
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
        Ok(dir.join(LOBSTERAI_DB_FILE))
    }

    fn sidecar_paths(db_path: &Path) -> [PathBuf; 3] {
        let raw = db_path.as_os_str().to_string_lossy();
        [
            db_path.to_path_buf(),
            PathBuf::from(format!("{raw}-wal")),
            PathBuf::from(format!("{raw}-shm")),
        ]
    }

    fn read_kv_ro(db_path: &Path, key: &str) -> Result<Option<String>, AdapterError> {
        let conn = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_LOBSTERAI_DB_OPEN_FAILED|{e}"),
        })?;
        let _ = conn.busy_timeout(Duration::from_millis(2000));
        conn.query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .optional()
        .map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_LOBSTERAI_KV_READ_FAILED|{key} / {e}"),
        })
    }

    /// 仅解包 JWT payload（不校验服务端签名），用于读取标准 `exp` / `sub` / `yid` / `type`。
    fn decode_jwt_claims(token: &str) -> Option<Value> {
        let payload = token.split('.').nth(1)?;
        let bytes = BASE64_URL
            .decode(payload.trim_end_matches('=').as_bytes())
            .ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn jwt_exp_secs(token: &str) -> Option<i64> {
        Self::decode_jwt_claims(token)
            .and_then(|v| v.get("exp").and_then(int_field))
            .map(normalize_epoch_secs)
    }

    fn effective_refresh_skew_secs(token: &str) -> i64 {
        if let Some(claims) = Self::decode_jwt_claims(token) {
            let exp = claims
                .get("exp")
                .and_then(int_field)
                .map(normalize_epoch_secs);
            let iat = claims
                .get("iat")
                .and_then(int_field)
                .map(normalize_epoch_secs);
            if let (Some(e), Some(i)) = (exp, iat) {
                if e > i {
                    return ((e - i) / 3).clamp(60, REFRESH_SKEW_SECS);
                }
            }
        }
        10 * 60
    }

    fn extract_tokens(cred: &CredentialEnvelope) -> Result<LobsterTokens, AdapterError> {
        match &cred.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                extra,
            } => {
                let at = access_token.trim();
                if at.is_empty() {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_LOBSTERAI_MISSING_ACCESS_TOKEN".into(),
                    });
                }
                Ok(LobsterTokens {
                    access_token: at.to_string(),
                    refresh_token: refresh_token
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    expires_at: expires_at.map(normalize_epoch_secs),
                    extra: extra.clone(),
                })
            }
            CredentialPayload::LocalSnapshot { files } => {
                let at = files
                    .get(SNAPSHOT_TOKEN_FILE)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_LOBSTERAI_SNAPSHOT_MISSING_TOKEN".into(),
                    })?;
                let rt = files
                    .get(SNAPSHOT_REFRESH_FILE)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                Ok(LobsterTokens {
                    access_token: at,
                    refresh_token: rt,
                    expires_at: None,
                    extra: HashMap::new(),
                })
            }
            CredentialPayload::Cookies { .. } => Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_LOBSTERAI_COOKIE_UNSUPPORTED".into(),
            }),
        }
    }

    fn keyfrom_body(mut extra: Value) -> Value {
        let obj = extra.as_object_mut();
        if let Some(map) = obj {
            map.insert(
                "firstKeyfrom".to_string(),
                Value::String("official".to_string()),
            );
            map.insert(
                "latestKeyfrom".to_string(),
                Value::String("official".to_string()),
            );
            map.insert(
                "version".to_string(),
                Value::String(CLIENT_VERSION.to_string()),
            );
        }
        extra
    }

    fn check_api_envelope<'a>(body: &'a Value, context: &str) -> Result<&'a Value, AdapterError> {
        let code = body.get("code").and_then(int_field);
        if code != Some(0) {
            if let Some(c) = code {
                return Err(Self::map_lobster_error_code(c, body, context));
            }
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_LOBSTERAI_MISSING_BUSINESS_CODE|{context}"),
            });
        }
        body.get("data").ok_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_LOBSTERAI_MISSING_DATA|{context}"),
        })
    }

    fn map_lobster_error_code(code: i64, body: &Value, context: &str) -> AdapterError {
        if matches!(code, 401 | 40100 | 40101 | 51102) {
            return AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: format!("ERR_LOBSTERAI_AUTH_EXPIRED_CODE|{context} / {code}"),
            };
        }
        if let Some(err) = map_business_code(code, context) {
            return err;
        }
        let msg = body
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("ERR_ADAPTER_UNKNOWN_BUSINESS_ERROR");
        AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_LOBSTERAI_BUSINESS_CODE|{context} / {code} / {msg}"),
        }
    }

    fn current_activity_platform() -> &'static str {
        #[cfg(target_os = "windows")]
        {
            "win32"
        }
        #[cfg(target_os = "macos")]
        {
            "darwin"
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            "linux"
        }
    }

    fn build_envelope(
        access_token: String,
        refresh_token: Option<String>,
        user_json: Option<&Value>,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let clean_access = access_token.trim().to_string();
        if clean_access.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_LOBSTERAI_ACCESS_TOKEN_EMPTY".into(),
            });
        }
        let clean_refresh = refresh_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let claims = Self::decode_jwt_claims(&clean_access);
        let uid = user_json
            .and_then(|u| u.get("id"))
            .and_then(json_uid_to_string)
            .or_else(|| {
                user_json
                    .and_then(|u| u.get("yid"))
                    .and_then(json_uid_to_string)
            })
            .or_else(|| {
                claims
                    .as_ref()
                    .and_then(|c| c.get("sub").or_else(|| c.get("yid")))
                    .and_then(json_uid_to_string)
            })
            .unwrap_or_else(|| hash_fallback_uid("lobsterai", clean_access.as_bytes()));

        let display_name = user_json
            .and_then(|u| {
                u.get("nickname")
                    .or_else(|| u.get("name"))
                    .or_else(|| u.get("username"))
            })
            .and_then(non_empty_str);

        let display_email = user_json
            .and_then(|u| u.get("email"))
            .and_then(non_empty_str)
            .filter(|e| e.contains('@'));

        let expires_at = Self::jwt_exp_secs(&clean_access);

        let mut extra = HashMap::new();
        if let Some(user_val) = user_json.filter(|v| v.is_object()) {
            if let Ok(serialized) = serde_json::to_string(user_val) {
                extra.insert(EXTRA_AUTH_USER_JSON.to_string(), serialized);
            }
        }
        if let Some(yid) = user_json
            .and_then(|u| u.get("yid"))
            .and_then(json_uid_to_string)
            .or_else(|| {
                claims
                    .as_ref()
                    .and_then(|c| c.get("yid"))
                    .and_then(json_uid_to_string)
            })
        {
            extra.insert(EXTRA_YID.to_string(), yid);
        }

        Ok(CredentialEnvelope {
            tool_id: "lobsterai".to_string(),
            uid,
            display_name,
            display_email,
            payload: CredentialPayload::Token {
                access_token: clean_access,
                refresh_token: clean_refresh,
                expires_at,
                extra,
            },
        })
    }

    async fn send_json_request(
        &self,
        method: reqwest::Method,
        path_and_query: &str,
        bearer: Option<&str>,
        json_body: Option<&Value>,
        context: &str,
    ) -> Result<Value, AdapterError> {
        let url = format!("{}{path_and_query}", self.server_base);
        let mut req = self
            .http
            .request(method, &url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, USER_AGENT_VALUE)
            .header("Cache-Control", "no-store");
        if let Some(token) = bearer {
            req = req.bearer_auth(token);
        }
        if let Some(body) = json_body {
            req = req.header(CONTENT_TYPE, "application/json").json(body);
        }

        let resp = req.send().await.map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!(
                "ERR_LOBSTERAI_CONTEXT_FAILED|{context} / {}",
                e.without_url()
            ),
        })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_status(status, context));
        }
        resp.json::<Value>()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "ERR_LOBSTERAI_PARSE_CONTEXT_FAILED|{context} / {}",
                    e.without_url()
                ),
            })
    }

    async fn authed_get(
        &self,
        path_and_query: &str,
        token: &str,
        context: &str,
    ) -> Result<Value, AdapterError> {
        self.send_json_request(
            reqwest::Method::GET,
            path_and_query,
            Some(token),
            None,
            context,
        )
        .await
    }

    async fn post_json(
        &self,
        path_and_query: &str,
        token: Option<&str>,
        body: &Value,
        context: &str,
    ) -> Result<Value, AdapterError> {
        self.send_json_request(
            reqwest::Method::POST,
            path_and_query,
            token,
            Some(body),
            context,
        )
        .await
    }

    async fn fetch_user_profile(&self, token: &str) -> Result<Value, AdapterError> {
        let raw = self
            .authed_get("/api/user/profile", token, "ERR_LOBSTERAI_CTX_USER_PROFILE")
            .await?;
        let data = Self::check_api_envelope(&raw, "ERR_LOBSTERAI_CTX_USER_PROFILE")?;
        Ok(data.clone())
    }

    async fn request_token_refresh(
        &self,
        refresh_token: &str,
    ) -> Result<(String, Option<String>), AdapterError> {
        let body = Self::keyfrom_body(serde_json::json!({ "refreshToken": refresh_token }));
        let resp = self
            .post_json(
                "/api/auth/refresh",
                None,
                &body,
                "ERR_LOBSTERAI_CTX_REFRESH_TOKEN",
            )
            .await?;
        let data = Self::check_api_envelope(&resp, "ERR_LOBSTERAI_CTX_REFRESH_TOKEN")?;
        let next_access = data
            .get("accessToken")
            .and_then(non_empty_str)
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "ERR_LOBSTERAI_REFRESH_MISSING_ACCESS_TOKEN".into(),
            })?;
        let next_refresh = data.get("refreshToken").and_then(non_empty_str);
        Ok((next_access, next_refresh))
    }

    async fn fetch_quota_data(&self, token: &str) -> Result<Value, AdapterError> {
        let raw = self
            .authed_get("/api/user/quota", token, "ERR_LOBSTERAI_CTX_QUOTA")
            .await?;
        Ok(Self::check_api_envelope(&raw, "ERR_LOBSTERAI_CTX_QUOTA")?.clone())
    }

    /// 拉取 `profile-summary`：跨池总积分 `totalCreditsRemaining` + `creditItems` 明细。
    async fn fetch_profile_summary(&self, token: &str) -> Result<Value, AdapterError> {
        let raw = self
            .authed_get(
                "/api/user/profile-summary",
                token,
                "ERR_LOBSTERAI_CTX_CREDIT_DETAILS",
            )
            .await?;
        Ok(Self::check_api_envelope(&raw, "ERR_LOBSTERAI_CTX_CREDIT_DETAILS")?.clone())
    }

    async fn fetch_daily_checkin_slot(
        &self,
        token: &str,
    ) -> Result<Option<(String, i64)>, AdapterError> {
        let platform = Self::current_activity_platform();
        let query_url = reqwest::Url::parse_with_params(
            &format!("{}/api/client-activities/slot", self.server_base),
            &[
                ("placement", "desktop_sidebar"),
                ("clientVersion", CLIENT_VERSION),
                ("containerApiVersion", "2"),
                ("platform", platform),
            ],
        )
        .map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_LOBSTERAI_ACTIVITY_SLOT_QUERY_BUILD_FAILED|{e}"),
        })?;
        let path_q = match query_url.query() {
            Some(q) => format!("{}?{q}", query_url.path()),
            None => query_url.path().to_string(),
        };
        let raw = self
            .authed_get(&path_q, token, "ERR_LOBSTERAI_CTX_CHECKIN_ACTIVITY")
            .await?;
        let data = Self::check_api_envelope(&raw, "ERR_LOBSTERAI_CTX_CHECKIN_ACTIVITY")?;
        if data.get("slotState").and_then(|v| v.as_str()) != Some("available") {
            return Ok(None);
        }
        let Some(activity) = data.get("activity").filter(|v| v.is_object()) else {
            return Ok(None);
        };
        if activity.get("activityType").and_then(|v| v.as_str()) != Some("daily_check_in") {
            return Ok(None);
        }
        let Some(code) = activity.get("activityCode").and_then(non_empty_str) else {
            return Ok(None);
        };
        if !is_valid_path_segment(&code) {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "ERR_LOBSTERAI_INVALID_ACTIVITY_CODE".into(),
            });
        }
        let Some(revision) = activity
            .get("configRevision")
            .and_then(int_field)
            .filter(|r| *r > 0)
        else {
            return Ok(None);
        };
        Ok(Some((code, revision)))
    }

    async fn fetch_daily_checkin_context(
        &self,
        token: &str,
        activity_code: &str,
        config_revision: i64,
    ) -> Result<Value, AdapterError> {
        let path = format!(
            "/api/client-activities/{activity_code}/context?configRevision={config_revision}"
        );
        let raw = self
            .authed_get(&path, token, "ERR_LOBSTERAI_CTX_CHECKIN_CONTEXT")
            .await?;
        Ok(Self::check_api_envelope(&raw, "ERR_LOBSTERAI_CTX_CHECKIN_CONTEXT")?.clone())
    }

    async fn probe_daily_checkin_status(&self, token: &str) -> Result<ClaimStatus, AdapterError> {
        let Some((activity_code, revision)) = self.fetch_daily_checkin_slot(token).await? else {
            return Ok(ClaimStatus::Unsupported);
        };
        let context = self
            .fetch_daily_checkin_context(token, &activity_code, revision)
            .await?;
        Ok(Self::claim_status_from_context(&context))
    }

    fn claim_status_from_context(context: &Value) -> ClaimStatus {
        let Some(state) = context.get("state").filter(|v| v.is_object()) else {
            return ClaimStatus::Unknown;
        };
        if state
            .get("claimedToday")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return ClaimStatus::Claimed;
        }
        let lifecycle = context.get("lifecycleState").and_then(|v| v.as_str());
        let completed = state
            .get("completed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if lifecycle != Some("active") || completed {
            return ClaimStatus::Unsupported;
        }
        let can_check_in = context
            .get("actions")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.iter().any(|item| item.as_str() == Some("check_in")));
        if can_check_in {
            ClaimStatus::Available
        } else {
            ClaimStatus::Unknown
        }
    }

    fn build_quota_snapshot(
        raw_quota: &Value,
        profile_summary: Option<&Value>,
        claim_status: ClaimStatus,
    ) -> QuotaSnapshot {
        let mut total = 0.0;
        let mut used = 0.0;
        let mut explicit_remaining: Option<f64> = None;
        let mut plan_name = String::from("ERR_PLAN_FREE");

        let sub_status = raw_quota
            .get("subscriptionStatus")
            .and_then(|v| v.as_str())
            .map(str::to_ascii_lowercase);
        let default_status_plan = match sub_status.as_deref() {
            Some("enterprise") => "ERR_PLAN_TEAM",
            Some("active") => "ERR_PLAN_SUBSCRIPTION",
            _ => "ERR_PLAN_FREE",
        };

        if let Some(limit) = opt_amount_field(raw_quota.get("limit")) {
            total = limit;
            used = amount_field(raw_quota.get("used"));
            plan_name = raw_quota
                .get("planName")
                .and_then(non_empty_str)
                .unwrap_or_else(|| "ERR_PLAN_TEAM".to_string());
        } else if let Some(free_total) =
            opt_amount_field(raw_quota.get("freeCreditsTotal")).filter(|&v| v > 0.0)
        {
            total = free_total;
            used = amount_field(raw_quota.get("freeCreditsUsed"));
            // `freeCreditsRemaining` 是服务端算好的权威剩余值，比 `total - used` 更准
            // （两者会因服务端四舍五入出现 ~1e-5 级偏差，且退订/重置时可能不同步）。
            explicit_remaining = opt_amount_field(raw_quota.get("freeCreditsRemaining"));
            plan_name = raw_quota
                .get("planName")
                .and_then(non_empty_str)
                .unwrap_or_else(|| "ERR_PLAN_FREE".to_string());
        } else if let Some(monthly_limit) = opt_amount_field(raw_quota.get("monthlyCreditsLimit")) {
            total = monthly_limit;
            used = amount_field(raw_quota.get("monthlyCreditsUsed"));
            plan_name = raw_quota
                .get("planName")
                .and_then(non_empty_str)
                .unwrap_or_else(|| "ERR_PLAN_SUBSCRIPTION".to_string());
        } else if let Some(daily_limit) = opt_amount_field(raw_quota.get("dailyCreditsLimit")) {
            total = daily_limit;
            used = amount_field(raw_quota.get("dailyCreditsUsed"));
            plan_name = raw_quota
                .get("planName")
                .and_then(non_empty_str)
                .unwrap_or_else(|| "ERR_PLAN_FREE".to_string());
        } else if let Some(credits_limit) = opt_amount_field(raw_quota.get("creditsLimit")) {
            total = credits_limit;
            used = amount_field(raw_quota.get("creditsUsed"));
            explicit_remaining = opt_amount_field(raw_quota.get("creditsRemaining"));
            plan_name = raw_quota
                .get("planName")
                .and_then(non_empty_str)
                .unwrap_or_else(|| default_status_plan.to_string());
        } else if let Some(raw_plan) = raw_quota.get("planName").and_then(non_empty_str) {
            plan_name = raw_plan;
        }

        let remaining = explicit_remaining
            .unwrap_or_else(|| (total - used).max(0.0))
            .max(0.0);

        let reset_at = [
            "expiresAt",
            "resetAt",
            "periodEnd",
            "freeCreditsExpiresAt",
            "nextResetAt",
        ]
        .iter()
        .find_map(|key| parse_timestamp_rfc3339(raw_quota.get(*key)));

        // 以 `profile-summary.creditItems` 为准拆桶：`/api/user/quota` 只描述**免费
        // 额度池**（300 起、按天扣），而用户真正能花的积分还包括签到/邀请/活动发放，
        // 集中体现在 `totalCreditsRemaining` 里。旧实现只报免费池，于是「积分不准」。
        let mut buckets = Self::credit_item_buckets(profile_summary);

        if let Some(total_remaining) =
            profile_summary.and_then(|s| opt_amount_field(s.get("totalCreditsRemaining")))
        {
            // 跨池「剩余」是服务端算好的可信值；但「已发放总量」根本无法观测：
            // 过期条目会从 `creditItems` 里消失，免费池 used 也只代表免费池消耗。
            // 旧实现用 `total_remaining + 免费池 used` 反推总量，得到的是
            // 「361 / 661 积分 · 55%」这种一对客户端就发现对不上的读数。
            // 因此这里只报剩余，并标记 `has_total = false`，前端不再画百分比。
            buckets.insert(
                0,
                QuotaBucket {
                    key: "credits".to_string(),
                    label: "ERR_QUOTA_BUCKET_AVAILABLE_CREDITS".to_string(),
                    used: 0.0,
                    total: total_remaining,
                    remaining: total_remaining,
                    unit: "Credits".to_string(),
                    reset_at: reset_at.clone(),
                    has_total: false,
                },
            );
        } else {
            buckets.insert(
                0,
                QuotaBucket {
                    key: "credits".to_string(),
                    label: "ERR_QUOTA_BUCKET_AVAILABLE_CREDITS".to_string(),
                    used,
                    total,
                    remaining,
                    unit: "Credits".to_string(),
                    reset_at,
                    has_total: total > 0.0,
                },
            );
        }

        QuotaSnapshot {
            plan_name: Some(plan_name),
            claim_status,
            buckets,
            fetched_at: Utc::now().to_rfc3339(),
        }
    }

    /// 把 `profile-summary.creditItems` 拆成明细桶（免费池/签到奖励/邀请奖励）。
    fn credit_item_buckets(profile_summary: Option<&Value>) -> Vec<QuotaBucket> {
        let Some(items) = profile_summary
            .and_then(|s| s.get("creditItems"))
            .and_then(|v| v.as_array())
        else {
            return Vec::new();
        };
        let mut out: Vec<QuotaBucket> = Vec::new();
        for item in items {
            let Some(credits) = opt_amount_field(item.get("creditsRemaining")) else {
                continue;
            };
            if credits <= 0.0 {
                continue;
            }
            let kind = item
                .get("type")
                .and_then(non_empty_str)
                .unwrap_or_else(|| "credits".to_string());
            let label = item
                .get("label")
                .and_then(non_empty_str)
                .unwrap_or_else(|| kind.clone());
            let reset_at = parse_timestamp_rfc3339(item.get("expiresAt"));
            // 按类型 + 名称合并（同一类每日签到不同天过期时间不同，必须累加到同一行，并保留最早过期时间）
            let key = format!("{kind}::{label}");
            if let Some(existing) = out.iter_mut().find(|b| b.key == key) {
                existing.total += credits;
                existing.remaining += credits;
                match (&existing.reset_at, &reset_at) {
                    (None, Some(r)) => existing.reset_at = Some(r.clone()),
                    (Some(cur), Some(r)) if r < cur => existing.reset_at = Some(r.clone()),
                    _ => {}
                }
                continue;
            }
            out.push(QuotaBucket {
                key,
                label,
                used: 0.0,
                total: credits,
                remaining: credits,
                unit: "Credits".to_string(),
                reset_at,
                // 明细条目只有剩余值，没有「已用」，进度条会恒为 100%
                has_total: false,
            });
        }
        // 过期时间近的排前面，让用户先看到快过期的积分
        out.sort_by(|a, b| match (&a.reset_at, &b.reset_at) {
            (Some(x), Some(y)) => x.cmp(y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        out
    }

    async fn post_checkin_action(
        &self,
        token: &str,
        activity_code: &str,
        config_revision: i64,
    ) -> Result<Value, AdapterError> {
        let path = format!("/api/client-activities/{activity_code}/actions/check_in");
        let body = serde_json::json!({
            "configRevision": config_revision,
            "idempotencyKey": Uuid::new_v4().to_string(),
            "payload": {}
        });
        let raw = self
            .post_json(&path, Some(token), &body, "ERR_LOBSTERAI_CTX_CLAIM_CHECKIN")
            .await?;
        Ok(raw)
    }

    fn format_claim_reward_summary(data: &Value) -> String {
        let credits = opt_amount_field(
            data.pointer("/result/creditsGranted")
                .or_else(|| data.pointer("/context/state/rewardCredits")),
        )
        .filter(|c| *c > 0.0);
        let claimed_days = data
            .pointer("/context/state/claimedDays")
            .and_then(int_field);
        let total_days = data.pointer("/context/state/totalDays").and_then(int_field);

        let base = match credits {
            Some(c) if (c.fract()).abs() < f64::EPSILON => {
                format!("ERR_LOBSTERAI_CLAIM_SUCCESS|{}", c as i64)
            }
            Some(c) => format!("ERR_LOBSTERAI_CLAIM_SUCCESS|{c:.2}"),
            None => "ERR_CLAIM_COMPLETED".to_string(),
        };
        match (claimed_days, total_days) {
            // 服务端把「每日签到」活动配成 36500 天（等价永久），直接展示会出现
            // 「第 1/36500 天」这种一眼就是错的读数。超过一年就不再报总天数。
            (Some(d), Some(t)) if t > 0 && t <= 366 => {
                if credits.is_some() {
                    format!("ERR_LOBSTERAI_CLAIM_WITH_DAY|{base}ERR_LOBSTERAI_CLAIM_DAY|{d}/{t}")
                } else {
                    format!("ERR_LOBSTERAI_CLAIM_COMPLETED_WITH_DAY|{d}/{t}")
                }
            }
            (Some(d), _) if d > 0 => {
                if credits.is_some() {
                    format!("ERR_LOBSTERAI_CLAIM_WITH_STREAK|{base}ERR_LOBSTERAI_CLAIM_STREAK|{d}")
                } else {
                    format!("ERR_LOBSTERAI_CLAIM_COMPLETED_WITH_STREAK|{d}")
                }
            }
            _ => base,
        }
    }

    fn push_unique_uid(out: &mut Vec<String>, candidate: Option<String>) {
        if let Some(uid) = candidate {
            let trimmed = uid.trim();
            if !trimmed.is_empty()
                && !CredentialEnvelope::is_fallback_uid(trimmed)
                && !out.iter().any(|existing| existing == trimmed)
            {
                out.push(trimmed.to_string());
            }
        }
    }

    fn credential_yid(cred: &CredentialEnvelope) -> Option<&str> {
        match &cred.payload {
            CredentialPayload::Token { extra, .. } => extra
                .get(EXTRA_YID)
                .map(String::as_str)
                .filter(|s| !s.is_empty()),
            _ => None,
        }
    }

    async fn try_reclaim_fresher_from_disk(
        &self,
        cred: &CredentialEnvelope,
        cur_access_token: &str,
    ) -> Option<CredentialEnvelope> {
        let host = self.host.as_deref()?;
        if CredentialEnvelope::is_fallback_uid(&cred.uid) {
            return None;
        }
        if !self
            .detect_local_active_uids(host)
            .iter()
            .any(|u| u == &cred.uid)
        {
            return None;
        }
        let incoming = self.import_from_local(host).await.ok()?;
        let same_account = incoming.uid == cred.uid
            || Self::credential_yid(&incoming) == Some(cred.uid.as_str())
            || Self::credential_yid(cred) == Some(incoming.uid.as_str());
        if !same_account {
            return None;
        }
        let incoming_tokens = Self::extract_tokens(&incoming).ok()?;
        if incoming_tokens.access_token == cur_access_token {
            return None;
        }
        let now_secs = Utc::now().timestamp();
        let cur_exp = Self::extract_tokens(cred)
            .ok()
            .and_then(|t| t.expires_at.or_else(|| Self::jwt_exp_secs(&t.access_token)));
        let incoming_exp = incoming_tokens
            .expires_at
            .or_else(|| Self::jwt_exp_secs(&incoming_tokens.access_token));
        if incoming_exp.is_some_and(|e| e <= now_secs + 60) {
            return None;
        }
        if let (Some(c), Some(n)) = (cur_exp, incoming_exp) {
            if n <= c {
                return None;
            }
        }
        Some(cred.merge_from(&incoming))
    }

    fn sync_refreshed_to_disk_if_active(&self, updated: &CredentialEnvelope) {
        if CredentialEnvelope::is_fallback_uid(&updated.uid) {
            return;
        }
        let Some(host) = self.host.as_deref() else {
            return;
        };
        if !self
            .detect_local_active_uids(host)
            .iter()
            .any(|u| u == &updated.uid)
        {
            return;
        }
        let Ok(tokens) = Self::extract_tokens(updated) else {
            return;
        };
        let Ok(db_path) = Self::db_path(host) else {
            return;
        };
        if !db_path.is_file() {
            return;
        }
        let auth_tokens_json = serde_json::json!({
            "accessToken": tokens.access_token,
            "refreshToken": tokens.refresh_token.unwrap_or_default(),
        })
        .to_string();
        let mut conn = match Connection::open(&db_path) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("LobsterAI 刷新后打开本地数据库失败: {e}");
                return;
            }
        };
        let _ = conn.busy_timeout(Duration::from_millis(2000));
        let now_ms = Utc::now().timestamp_millis();
        let tx = match conn.transaction() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("LobsterAI 刷新后开启回写事务失败: {e}");
                return;
            }
        };
        if let Err(e) = tx.execute(
            "INSERT INTO kv (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               updated_at = excluded.updated_at",
            rusqlite::params![KV_AUTH_TOKENS, auth_tokens_json, now_ms],
        ) {
            eprintln!("LobsterAI 刷新后回写 auth_tokens 失败: {e}");
            return;
        }
        if let Err(e) = tx.commit() {
            eprintln!("LobsterAI 刷新后提交 auth_tokens 事务失败: {e}");
        }
    }

    async fn refresh_credential_inner(
        &self,
        cred: &CredentialEnvelope,
        force: bool,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let tokens = match Self::extract_tokens(cred) {
            Ok(t) => t,
            Err(_) => return Ok(None),
        };
        let Some(rt) = tokens.refresh_token.clone().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };

        if !force {
            let exp_secs = tokens
                .expires_at
                .or_else(|| Self::jwt_exp_secs(&tokens.access_token));
            let now_secs = Utc::now().timestamp();
            if let Some(exp) = exp_secs {
                let skew = Self::effective_refresh_skew_secs(&tokens.access_token);
                if exp - now_secs > skew {
                    return Ok(None);
                }
            } else {
                // 无 exp 时不盲目提前刷新
                return Ok(None);
            }
        }

        if let Some(reclaimed) = self
            .try_reclaim_fresher_from_disk(cred, &tokens.access_token)
            .await
        {
            return Ok(Some(reclaimed));
        }

        let (next_access, rotated_refresh) = match self.request_token_refresh(&rt).await {
            Ok(pair) => pair,
            Err(
                err @ AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    ..
                },
            ) => {
                if let Some(reclaimed) = self
                    .try_reclaim_fresher_from_disk(cred, &tokens.access_token)
                    .await
                {
                    return Ok(Some(reclaimed));
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        let next_refresh = rotated_refresh.unwrap_or(rt);
        let next_expires_at = Self::jwt_exp_secs(&next_access);

        let updated = CredentialEnvelope {
            tool_id: "lobsterai".to_string(),
            uid: cred.uid.clone(),
            display_name: cred.display_name.clone(),
            display_email: cred.display_email.clone(),
            payload: CredentialPayload::Token {
                access_token: next_access,
                refresh_token: Some(next_refresh),
                expires_at: next_expires_at,
                extra: tokens.extra,
            },
        };
        self.sync_refreshed_to_disk_if_active(&updated);
        Ok(Some(updated))
    }
}

impl Default for LobsterAiAdapter {
    fn default() -> Self {
        Self::new()
    }
}

fn normalize_epoch_secs(ts: i64) -> i64 {
    if ts >= 1_000_000_000_000 {
        ts / 1000
    } else {
        ts
    }
}

fn int_field(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

fn opt_amount_field(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    let val = v
        .as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
    val.is_finite().then_some(val)
}

fn amount_field(v: Option<&Value>) -> f64 {
    opt_amount_field(v).unwrap_or(0.0)
}

fn non_empty_str(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_timestamp_rfc3339(v: Option<&Value>) -> Option<String> {
    let val = v?;
    if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
            return Some(dt.with_timezone(&Utc).to_rfc3339());
        }
        if let Ok(n) = s.parse::<i64>() {
            return epoch_num_to_rfc3339(n);
        }
        // 服务端会给出**无时区偏移**的本地时间（`2026-12-05T23:51:14`）和**纯日期**
        // （`freeCreditsExpiresAt: "2026-12-05"`）。旧实现只认严格 RFC3339，
        // 这两种全都解析失败 → `resetAt` 恒为 null → UI 上「过期时间」全空。
        // 该服务端是国内服务，无偏移一律按 Asia/Shanghai (+08:00) 解释。
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
            if let Some(dt) = chrono::TimeZone::from_local_datetime(
                &chrono::FixedOffset::east_opt(8 * 3600)?,
                &naive,
            )
            .single()
            {
                return Some(dt.with_timezone(&Utc).to_rfc3339());
            }
        }
        if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
            // 纯日期按当日 23:59:59 算，符合「xx 日到期」的语义（当日仍可用）
            let naive = date.and_hms_opt(23, 59, 59)?;
            if let Some(dt) = chrono::TimeZone::from_local_datetime(
                &chrono::FixedOffset::east_opt(8 * 3600)?,
                &naive,
            )
            .single()
            {
                return Some(dt.with_timezone(&Utc).to_rfc3339());
            }
        }
        return None;
    }
    int_field(val).and_then(epoch_num_to_rfc3339)
}

fn epoch_num_to_rfc3339(n: i64) -> Option<String> {
    if n <= 0 {
        return None;
    }
    if n >= 1_000_000_000_000 {
        Utc.timestamp_millis_opt(n)
            .single()
            .map(|dt| dt.to_rfc3339())
    } else {
        Utc.timestamp_opt(n, 0).single().map(|dt| dt.to_rfc3339())
    }
}

fn strip_bearer_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"bearer "))
    {
        trimmed[7..].trim()
    } else {
        trimmed
    }
}

fn finalize_claimed_quota(
    inspected: Option<QuotaSnapshot>,
    precheck: Option<&QuotaSnapshot>,
) -> Option<QuotaSnapshot> {
    let mut quota = merge_post_claim_quota(inspected, precheck, true);
    if let Some(ref mut q) = quota {
        // LobsterAI 每日签到每人每天仅一次：确认领取或已签后即使后端活动上下文缓存延迟，也强制收口为 Claimed
        q.claim_status = ClaimStatus::Claimed;
    }
    quota
}

#[async_trait]
impl ToolAdapter for LobsterAiAdapter {
    fn manifest(&self) -> &AdapterManifest {
        &self.manifest
    }

    fn detect_local_active_uids(&self, host: &dyn PlatformHost) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(db_path) = Self::db_path(host) else {
            return out;
        };
        if !db_path.is_file() {
            return out;
        }
        if let Ok(Some(raw_user)) = Self::read_kv_ro(&db_path, KV_AUTH_USER) {
            if let Ok(user_val) = serde_json::from_str::<Value>(&raw_user) {
                Self::push_unique_uid(&mut out, user_val.get("id").and_then(json_uid_to_string));
                Self::push_unique_uid(&mut out, user_val.get("yid").and_then(json_uid_to_string));
            }
        }
        if let Ok(Some(raw_tokens)) = Self::read_kv_ro(&db_path, KV_AUTH_TOKENS) {
            if let Ok(tokens_val) = serde_json::from_str::<Value>(&raw_tokens) {
                if let Some(at) = tokens_val.get("accessToken").and_then(non_empty_str) {
                    if let Some(claims) = Self::decode_jwt_claims(&at) {
                        Self::push_unique_uid(
                            &mut out,
                            claims.get("sub").and_then(json_uid_to_string),
                        );
                        Self::push_unique_uid(
                            &mut out,
                            claims.get("yid").and_then(json_uid_to_string),
                        );
                    }
                }
            }
        }
        out
    }

    fn detect_local_active_uid(&self, host: &dyn PlatformHost) -> Option<String> {
        self.detect_local_active_uids(host).into_iter().next()
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let db_path = Self::db_path(host)?;
        if !db_path.is_file() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: "ERR_LOBSTERAI_DB_NOT_FOUND_INSTALL".into(),
            });
        }

        let raw_tokens =
            Self::read_kv_ro(&db_path, KV_AUTH_TOKENS)?.ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_LOBSTERAI_CLIENT_NOT_LOGGED_IN".into(),
            })?;
        let tokens_val: Value =
            serde_json::from_str(&raw_tokens).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_LOBSTERAI_LOCAL_CREDENTIAL_INVALID|{e}"),
            })?;
        let access_token = tokens_val
            .get("accessToken")
            .and_then(non_empty_str)
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_LOBSTERAI_LOCAL_CREDENTIAL_MISSING_ACCESS_TOKEN".into(),
            })?;
        let refresh_token = tokens_val.get("refreshToken").and_then(non_empty_str);

        let local_user = Self::read_kv_ro(&db_path, KV_AUTH_USER)?
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .filter(|v| v.is_object());

        let user_json = match local_user {
            Some(u) => Some(u),
            None => self.fetch_user_profile(&access_token).await.ok(),
        };

        Self::build_envelope(access_token, refresh_token, user_json.as_ref())
    }

    async fn parse_manual_token(
        &self,
        raw_input: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_LOBSTERAI_TOKEN_OR_JSON_EMPTY".into(),
            });
        }

        let (mut access_token, mut refresh_token, local_user) = if trimmed.starts_with('{') {
            let val: Value = serde_json::from_str(trimmed).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_ADAPTER_JSON_INVALID|{e}"),
            })?;
            let access = val
                .get("accessToken")
                .or_else(|| val.get("access_token"))
                .or_else(|| val.get("token"))
                .and_then(non_empty_str);
            let refresh = val
                .get("refreshToken")
                .or_else(|| val.get("refresh_token"))
                .and_then(non_empty_str);
            let user = val.get("user").filter(|v| v.is_object()).cloned();
            let (at, rt) = match (access, refresh) {
                (Some(at), rt) => (at, rt),
                (None, Some(rt)) => {
                    let (new_at, rotated_rt) = self.request_token_refresh(&rt).await?;
                    (new_at, Some(rotated_rt.unwrap_or(rt)))
                }
                (None, None) => {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_LOBSTERAI_JSON_MISSING_TOKENS".into(),
                    });
                }
            };
            (at, rt, user)
        } else {
            let clean = strip_bearer_prefix(trimmed);
            if clean.is_empty() {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_LOBSTERAI_TOKEN_EMPTY".into(),
                });
            }
            let is_refresh_jwt = Self::decode_jwt_claims(clean)
                .and_then(|c| c.get("type").and_then(|v| v.as_str()).map(str::to_string))
                .is_some_and(|t| t == "refresh");
            if is_refresh_jwt {
                let (new_at, rotated_rt) = self.request_token_refresh(clean).await?;
                (
                    new_at,
                    Some(rotated_rt.unwrap_or_else(|| clean.to_string())),
                    None,
                )
            } else {
                (clean.to_string(), None, None)
            }
        };

        // 用服务端 profile 校验凭据并补全权威用户信息
        let fetched_user = match self.fetch_user_profile(&access_token).await {
            Ok(u) => Some(u),
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            }) => {
                // 若同时提供了 refreshToken，则尝试续期后再校验一次
                if let Some(rt) = refresh_token.clone() {
                    let (new_at, rotated_rt) =
                        self.request_token_refresh(&rt).await.map_err(|e| match e {
                            AdapterError::Unified {
                                code: UnifiedErrorCode::AuthExpired,
                                ..
                            } => AdapterError::Unified {
                                code: UnifiedErrorCode::InvalidCredential,
                                message: "ERR_LOBSTERAI_TOKEN_INVALID_OR_EXPIRED".into(),
                            },
                            other => other,
                        })?;
                    access_token = new_at;
                    refresh_token = Some(rotated_rt.unwrap_or(rt));
                    Some(
                        self.fetch_user_profile(&access_token)
                            .await
                            .map_err(|e| match e {
                                AdapterError::Unified {
                                    code: UnifiedErrorCode::AuthExpired,
                                    ..
                                } => AdapterError::Unified {
                                    code: UnifiedErrorCode::InvalidCredential,
                                    message: "ERR_LOBSTERAI_TOKEN_INVALID_OR_EXPIRED".into(),
                                },
                                other => other,
                            })?,
                    )
                } else {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_LOBSTERAI_TOKEN_INVALID_OR_EXPIRED".into(),
                    });
                }
            }
            Err(err) => return Err(err),
        };

        let user = fetched_user.or(local_user);
        Self::build_envelope(access_token, refresh_token, user.as_ref())
    }

    async fn inspect_quota(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let tokens = Self::extract_tokens(cred)?;
        let raw_quota = self.fetch_quota_data(&tokens.access_token).await?;

        // `profile-summary` 才给出**跨池总量**与分项明细（免费/签到/邀请），
        // `/api/user/quota` 只描述免费池。认证类错误向上熔断，其余降级为无明细。
        let profile_summary = match self.fetch_profile_summary(&tokens.access_token).await {
            Ok(summary) => Some(summary),
            Err(
                e @ AdapterError::Unified {
                    code:
                        UnifiedErrorCode::AuthExpired
                        | UnifiedErrorCode::RiskTriggered
                        | UnifiedErrorCode::RateLimited,
                    ..
                },
            ) => return Err(e),
            Err(_) => None,
        };

        // 活动槽位探测属于附加状态：认证/风控/限流错误向上熔断，普通网络波动退化为 Unknown
        let claim_status = match self.probe_daily_checkin_status(&tokens.access_token).await {
            Ok(status) => status,
            Err(
                e @ AdapterError::Unified {
                    code:
                        UnifiedErrorCode::AuthExpired
                        | UnifiedErrorCode::RiskTriggered
                        | UnifiedErrorCode::RateLimited,
                    ..
                },
            ) => return Err(e),
            Err(_) => ClaimStatus::Unknown,
        };

        Ok(Self::build_quota_snapshot(
            &raw_quota,
            profile_summary.as_ref(),
            claim_status,
        ))
    }

    async fn claim_daily(
        &self,
        cred: &CredentialEnvelope,
        precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        let tokens = Self::extract_tokens(cred)?;

        // 前置已完成核实且今日已签/无活动时直接幂等返回
        if let Some(q) = precheck {
            match q.claim_status {
                ClaimStatus::Claimed => {
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::None,
                        reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                        reward: None,
                        updated_quota: Some(q.clone()),
                    });
                }
                ClaimStatus::Unsupported => {
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::None,
                        reward_summary: "ERR_LOBSTERAI_CLAIM_NO_CAMPAIGN".into(),
                        reward: None,
                        updated_quota: None,
                    });
                }
                ClaimStatus::Available | ClaimStatus::Unknown => {}
            }
        }

        let Some((mut activity_code, mut config_revision)) =
            self.fetch_daily_checkin_slot(&tokens.access_token).await?
        else {
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ERR_LOBSTERAI_CLAIM_NO_CAMPAIGN".into(),
                reward: None,
                updated_quota: self.inspect_quota(cred).await.ok(),
            });
        };

        let context = self
            .fetch_daily_checkin_context(&tokens.access_token, &activity_code, config_revision)
            .await?;
        let state = context.get("state").filter(|v| v.is_object());
        if state
            .and_then(|s| s.get("claimedToday"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        {
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                reward: None,
                updated_quota: finalize_claimed_quota(
                    self.inspect_quota(cred).await.ok(),
                    precheck,
                ),
            });
        }
        if state
            .and_then(|s| s.get("completed"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || context.get("lifecycleState").and_then(|v| v.as_str()) != Some("active")
        {
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ERR_LOBSTERAI_CLAIM_PERIOD_DONE".into(),
                reward: None,
                updated_quota: self.inspect_quota(cred).await.ok(),
            });
        }

        let mut raw_claim = self
            .post_checkin_action(&tokens.access_token, &activity_code, config_revision)
            .await?;
        let mut code = raw_claim.get("code").and_then(int_field);

        // 51106 RevisionMismatch：重拉一次 slot 后重试一次
        if code == Some(51106) {
            if let Some((fresh_code, fresh_rev)) =
                self.fetch_daily_checkin_slot(&tokens.access_token).await?
            {
                activity_code = fresh_code;
                config_revision = fresh_rev;
                raw_claim = self
                    .post_checkin_action(&tokens.access_token, &activity_code, config_revision)
                    .await?;
                code = raw_claim.get("code").and_then(int_field);
            }
        }

        if code == Some(0) {
            let data = raw_claim.get("data").unwrap_or(&Value::Null);
            let reward_summary = Self::format_claim_reward_summary(data);
            let refreshed = finalize_claimed_quota(self.inspect_quota(cred).await.ok(), precheck);
            return Ok(ClaimResult {
                claimed: true,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary,
                reward: None,
                updated_quota: refreshed,
            });
        }

        let msg = raw_claim
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if code == Some(51104) || is_idempotent_claimed_phrase(msg) {
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                reward: None,
                updated_quota: finalize_claimed_quota(
                    self.inspect_quota(cred).await.ok(),
                    precheck,
                ),
            });
        }

        if matches!(code, Some(51100 | 51101)) {
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ERR_LOBSTERAI_CLAIM_NO_CAMPAIGN".into(),
                reward: None,
                updated_quota: self.inspect_quota(cred).await.ok(),
            });
        }

        match code {
            Some(c) => Err(Self::map_lobster_error_code(
                c,
                &raw_claim,
                "ERR_LOBSTERAI_CTX_CLAIM_CHECKIN",
            )),
            None => Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "ERR_LOBSTERAI_CLAIM_MISSING_BUSINESS_CODE".into(),
            }),
        }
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

    async fn fetch_account_profile(
        &self,
        cred: &CredentialEnvelope,
    ) -> Option<(Option<String>, Option<String>)> {
        let tokens = Self::extract_tokens(cred).ok()?;
        let profile = self.fetch_user_profile(&tokens.access_token).await.ok()?;
        let user = profile.get("user").unwrap_or(&profile);
        let name = user
            .get("nickname")
            .or_else(|| user.get("name"))
            .or_else(|| user.get("username"))
            .and_then(non_empty_str);
        let email = user
            .get("email")
            .and_then(non_empty_str)
            .filter(|e| e.contains('@'));
        (name.is_some() || email.is_some()).then_some((name, email))
    }

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        let tokens = Self::extract_tokens(cred)?;
        let db_path = Self::db_path(host)?;
        if !db_path.is_file() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: "ERR_LOBSTERAI_DB_NOT_FOUND_START".into(),
            });
        }

        let auth_tokens_json = serde_json::json!({
            "accessToken": tokens.access_token,
            "refreshToken": tokens.refresh_token.unwrap_or_default(),
        })
        .to_string();

        let auth_user_val = tokens
            .extra
            .get(EXTRA_AUTH_USER_JSON)
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| {
                let id_val = cred
                    .uid
                    .parse::<i64>()
                    .map(Value::from)
                    .unwrap_or_else(|_| Value::String(cred.uid.clone()));
                let mut map = Map::new();
                map.insert("id".to_string(), id_val);
                map.insert(
                    "nickname".to_string(),
                    Value::String(
                        cred.display_name
                            .clone()
                            .unwrap_or_else(|| cred.uid.clone()),
                    ),
                );
                map.insert("status".to_string(), Value::String("active".to_string()));
                if let Some(yid) = tokens.extra.get(EXTRA_YID) {
                    map.insert("yid".to_string(), Value::String(yid.clone()));
                }
                Value::Object(map)
            });
        let auth_user_json = auth_user_val.to_string();

        let mut conn = Connection::open(&db_path).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_LOBSTERAI_DB_OPEN_FAILED|{e}"),
        })?;
        let _ = conn.busy_timeout(Duration::from_millis(3000));

        let now_ms = Utc::now().timestamp_millis();
        let tx = conn.transaction().map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_LOBSTERAI_DB_TX_BEGIN_FAILED|{e}"),
        })?;
        for (key, value) in [
            (KV_AUTH_TOKENS, auth_tokens_json),
            (KV_AUTH_USER, auth_user_json),
        ] {
            tx.execute(
                "INSERT INTO kv (key, value, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET
                   value = excluded.value,
                   updated_at = excluded.updated_at",
                rusqlite::params![key, value, now_ms],
            )
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_LOBSTERAI_SESSION_WRITE_FAILED|{key} / {e}"),
            })?;
        }
        tx.execute("DELETE FROM kv WHERE key = ?1", [KV_ENTERPRISE_CONTEXT])
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_LOBSTERAI_ENTERPRISE_CONTEXT_CLEAR_FAILED|{e}"),
            })?;
        tx.commit().map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_LOBSTERAI_SESSION_COMMIT_FAILED|{e}"),
        })?;

        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        Ok(())
    }

    async fn backup_session(&self, host: &dyn PlatformHost) -> Result<SessionBackup, AdapterError> {
        let db_path = Self::db_path(host)?;
        let paths = Self::sidecar_paths(&db_path);
        crate::adapter::backup_files(&paths)
    }
}

fn set_url_query_params(url: &mut reqwest::Url, params: &[(&str, &str)]) {
    let mut merged: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !params.iter().any(|(pk, _)| *pk == k.as_ref()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    for (k, v) in params {
        merged.push(((*k).to_string(), (*v).to_string()));
    }
    url.set_query(None);
    if !merged.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (k, v) in &merged {
            pairs.append_pair(k, v);
        }
    }
}

fn append_login_params(base_url: &str, params: &[(&str, &str)]) -> Result<String, AdapterError> {
    let mut parsed = reqwest::Url::parse(base_url).map_err(|e| AdapterError::Unified {
        code: UnifiedErrorCode::InternalError,
        message: format!("ERR_LOBSTERAI_AUTH_URL_BUILD_FAILED|{e}"),
    })?;
    if let Some(frag) = parsed
        .fragment()
        .filter(|f| !f.is_empty())
        .map(str::to_string)
    {
        let (hash_path, hash_query) = frag.split_once('?').unwrap_or((&frag, ""));
        let mut dummy = reqwest::Url::parse("https://placeholder.local/").map_err(|e| {
            AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_LOBSTERAI_AUTH_URL_PARAMS_BUILD_FAILED|{e}"),
            }
        })?;
        if !hash_query.is_empty() {
            dummy.set_query(Some(hash_query));
        }
        set_url_query_params(&mut dummy, params);
        let next_fragment = match dummy.query().filter(|q| !q.is_empty()) {
            Some(q) => format!("{hash_path}?{q}"),
            None => hash_path.to_string(),
        };
        parsed.set_fragment(Some(&next_fragment));
    } else {
        set_url_query_params(&mut parsed, params);
    }
    Ok(parsed.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{KeyExpectation, ScopedPlatformHost};
    use async_trait::async_trait;
    use std::sync::Arc;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 天数/连续天数必须各自成码：旧格式 `SUCCESS|5 / 3 / 30` 会被前端当成
    /// 一个嵌套码整体渲染，丢掉「第 3/30 天」/「已连续 3 天」的语义。
    #[test]
    fn claim_reward_summary_keeps_day_and_streak_as_separate_codes() {
        let with_day = serde_json::json!({
            "result": { "creditsGranted": 5 },
            "context": { "state": { "claimedDays": 3, "totalDays": 30 } }
        });
        assert_eq!(
            LobsterAiAdapter::format_claim_reward_summary(&with_day),
            "ERR_LOBSTERAI_CLAIM_WITH_DAY|ERR_LOBSTERAI_CLAIM_SUCCESS|5ERR_LOBSTERAI_CLAIM_DAY|3/30"
        );

        let with_streak = serde_json::json!({
            "result": { "creditsGranted": 5 },
            "context": { "state": { "claimedDays": 3, "totalDays": 36500 } }
        });
        assert_eq!(
            LobsterAiAdapter::format_claim_reward_summary(&with_streak),
            "ERR_LOBSTERAI_CLAIM_WITH_STREAK|ERR_LOBSTERAI_CLAIM_SUCCESS|5ERR_LOBSTERAI_CLAIM_STREAK|3"
        );

        let base_only = serde_json::json!({ "result": { "creditsGranted": 5 } });
        assert_eq!(
            LobsterAiAdapter::format_claim_reward_summary(&base_only),
            "ERR_LOBSTERAI_CLAIM_SUCCESS|5"
        );

        // 无奖励（creditsGranted 缺失/为 0）时不能把 ERR_CLAIM_COMPLETED 与天数码
        // 首尾相接（会粘成一个未知码），改用带天数的完成码。
        let no_reward_day = serde_json::json!({
            "context": { "state": { "claimedDays": 3, "totalDays": 30 } }
        });
        assert_eq!(
            LobsterAiAdapter::format_claim_reward_summary(&no_reward_day),
            "ERR_LOBSTERAI_CLAIM_COMPLETED_WITH_DAY|3/30"
        );
        let no_reward_streak = serde_json::json!({
            "context": { "state": { "claimedDays": 3, "totalDays": 36500 } }
        });
        assert_eq!(
            LobsterAiAdapter::format_claim_reward_summary(&no_reward_streak),
            "ERR_LOBSTERAI_CLAIM_COMPLETED_WITH_STREAK|3"
        );
        let no_reward_only = serde_json::json!({ "context": { "state": {} } });
        assert_eq!(
            LobsterAiAdapter::format_claim_reward_summary(&no_reward_only),
            "ERR_CLAIM_COMPLETED"
        );
    }

    struct DummyHost {
        root: PathBuf,
    }

    #[async_trait]
    impl PlatformHost for DummyHost {
        fn qwitch_data_dir(&self) -> Result<PathBuf, crate::platform::HostError> {
            Ok(self.root.join("qwitch"))
        }

        fn client_config_dir(&self, tool_id: &str) -> Result<PathBuf, crate::platform::HostError> {
            Ok(self.root.join(tool_id))
        }

        fn detect_client_executable(&self, _tool_id: &str) -> Option<PathBuf> {
            None
        }

        fn is_client_running(&self, _tool_id: &str) -> Result<bool, crate::platform::HostError> {
            Ok(false)
        }

        async fn terminate_client_gracefully(
            &self,
            _tool_id: &str,
            _timeout_ms: u64,
        ) -> Result<(), crate::platform::HostError> {
            Ok(())
        }

        fn launch_client(
            &self,
            _executable: &Path,
            _args: &[String],
        ) -> Result<(), crate::platform::HostError> {
            Ok(())
        }

        fn get_or_create_master_key(
            &self,
            _expectation: &KeyExpectation,
        ) -> Result<[u8; 32], crate::platform::HostError> {
            Ok([0u8; 32])
        }

        fn set_launch_at_login(&self, _enabled: bool) -> Result<(), String> {
            Ok(())
        }
    }

    fn make_jwt(claims: Value) -> String {
        let hdr = BASE64_URL.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
        let body = BASE64_URL.encode(serde_json::to_vec(&claims).unwrap());
        format!("{hdr}.{body}.sig")
    }

    fn seed_lobster_sqlite(dir: &Path, tokens: Option<&Value>, user: Option<&Value>) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let db_path = dir.join(LOBSTERAI_DB_FILE);
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE kv (
               key TEXT PRIMARY KEY,
               value TEXT NOT NULL,
               updated_at INTEGER NOT NULL
             );
             CREATE TABLE cowork_sessions (id TEXT PRIMARY KEY, title TEXT);
             INSERT INTO cowork_sessions (id, title) VALUES ('sess-1', '保留聊天记录');",
        )
        .unwrap();
        if let Some(t) = tokens {
            conn.execute(
                "INSERT INTO kv (key, value, updated_at) VALUES (?1, ?2, 1000)",
                rusqlite::params![KV_AUTH_TOKENS, t.to_string()],
            )
            .unwrap();
        }
        if let Some(u) = user {
            conn.execute(
                "INSERT INTO kv (key, value, updated_at) VALUES (?1, ?2, 1000)",
                rusqlite::params![KV_AUTH_USER, u.to_string()],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO kv (key, value, updated_at) VALUES (?1, '{\"orgId\":9}', 1000)",
            rusqlite::params![KV_ENTERPRISE_CONTEXT],
        )
        .unwrap();
        db_path
    }

    #[tokio::test]
    async fn sqlite_detect_import_backup_apply_and_restore_roundtrip() {
        let root = std::env::temp_dir().join(format!("qwitch_lobster_sqlite_{}", Uuid::new_v4()));
        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let scoped = ScopedPlatformHost::new(Arc::clone(&host), "lobsterai", root.join("client"));

        let exp = Utc::now().timestamp() + 3600;
        let at_a = make_jwt(
            serde_json::json!({ "sub": "10001", "yid": "y_10001", "type": "access", "exp": exp }),
        );
        let rt_a =
            make_jwt(serde_json::json!({ "sub": "10001", "type": "refresh", "exp": exp + 86400 }));
        let user_a = serde_json::json!({
            "id": 10001,
            "yid": "y_10001",
            "nickname": "龙虾一号",
            "avatarUrl": "https://example.com/a.png",
            "status": "active"
        });
        let db_path = seed_lobster_sqlite(
            &root.join("client"),
            Some(&serde_json::json!({ "accessToken": at_a, "refreshToken": rt_a })),
            Some(&user_a),
        );

        let adapter = LobsterAiAdapter::new();
        assert_eq!(
            adapter.detect_local_active_uid(&scoped).as_deref(),
            Some("10001")
        );
        assert_eq!(
            adapter.detect_local_active_uids(&scoped),
            vec!["10001".to_string(), "y_10001".to_string()]
        );

        let imported = adapter.import_from_local(&scoped).await.expect("import");
        assert_eq!(imported.tool_id, "lobsterai");
        assert_eq!(imported.uid, "10001");
        assert_eq!(imported.display_name.as_deref(), Some("龙虾一号"));
        assert_eq!(imported.capability_flags(), (true, true));

        let backup = adapter.backup_session(&scoped).await.expect("backup");
        assert_eq!(backup.len(), 3);

        // 切换到账号 B
        let at_b = make_jwt(
            serde_json::json!({ "sub": "20002", "yid": "y_20002", "type": "access", "exp": exp }),
        );
        let rt_b =
            make_jwt(serde_json::json!({ "sub": "20002", "type": "refresh", "exp": exp + 86400 }));
        let user_b = serde_json::json!({ "id": 20002, "yid": "y_20002", "nickname": "龙虾二号", "status": "active" });
        let cred_b =
            LobsterAiAdapter::build_envelope(at_b.clone(), Some(rt_b.clone()), Some(&user_b))
                .expect("cred_b");

        adapter
            .apply_session(&scoped, &cred_b)
            .await
            .expect("apply_session");
        assert_eq!(
            adapter.detect_local_active_uid(&scoped).as_deref(),
            Some("20002")
        );

        // 验证其它业务表未被破坏且 enterprise_account_context 已清理
        let conn = Connection::open(&db_path).unwrap();
        let session_title: String = conn
            .query_row(
                "SELECT title FROM cowork_sessions WHERE id = 'sess-1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(session_title, "保留聊天记录");
        let ent_ctx: Option<String> = conn
            .query_row(
                "SELECT value FROM kv WHERE key = ?1",
                [KV_ENTERPRISE_CONTEXT],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert!(ent_ctx.is_none());
        drop(conn);

        // 回滚恢复到账号 A
        adapter
            .restore_session(&scoped, &backup)
            .await
            .expect("restore_session");
        assert_eq!(
            adapter.detect_local_active_uid(&scoped).as_deref(),
            Some("10001")
        );
        assert_eq!(
            adapter.detect_local_active_uids(&scoped),
            vec!["10001".to_string(), "y_10001".to_string()]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn parse_manual_token_supports_json_access_jwt_refresh_jwt_and_rejects_expired() {
        let server = MockServer::start().await;
        let adapter = LobsterAiAdapter::with_base_url(server.uri());
        let exp = Utc::now().timestamp() + 3600;
        let access_jwt =
            make_jwt(serde_json::json!({ "sub": "30003", "type": "access", "exp": exp }));
        let refresh_jwt =
            make_jwt(serde_json::json!({ "sub": "30003", "type": "refresh", "exp": exp + 86400 }));

        Mock::given(method("GET"))
            .and(path("/api/user/profile"))
            .and(header(
                "authorization",
                format!("Bearer {access_jwt}").as_str(),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "id": 30003, "yid": "y_30003", "nickname": "测试虾" }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/api/auth/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "accessToken": access_jwt,
                    "refreshToken": "rt-rotated"
                }
            })))
            .mount(&server)
            .await;

        // 1. JSON auth_tokens
        let json_env = adapter
            .parse_manual_token(
                &serde_json::json!({ "accessToken": access_jwt, "refreshToken": refresh_jwt })
                    .to_string(),
            )
            .await
            .expect("json paste");
        assert_eq!(json_env.uid, "30003");
        assert_eq!(json_env.display_name.as_deref(), Some("测试虾"));

        // 2. 裸 accessToken
        let bearer_env = adapter
            .parse_manual_token(&format!("Bearer {access_jwt}"))
            .await
            .expect("bearer paste");
        assert_eq!(bearer_env.uid, "30003");

        // 3. 裸 refreshToken 自动先换取 accessToken
        let rt_env = adapter
            .parse_manual_token(&refresh_jwt)
            .await
            .expect("refresh jwt paste");
        assert_eq!(rt_env.uid, "30003");
        if let CredentialPayload::Token { refresh_token, .. } = rt_env.payload {
            assert_eq!(refresh_token.as_deref(), Some("rt-rotated"));
        } else {
            panic!("expected Token payload");
        }

        // 4. 失效 Token 返回 InvalidCredential
        Mock::given(method("GET"))
            .and(path("/api/user/profile"))
            .and(header("authorization", "Bearer bad-token"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        let err = adapter.parse_manual_token("bad-token").await.unwrap_err();
        assert!(matches!(
            err,
            AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn inspect_quota_handles_all_quota_shapes_and_activity_states() {
        let server = MockServer::start().await;
        let adapter = LobsterAiAdapter::with_base_url(server.uri());
        let exp = Utc::now().timestamp() + 3600;
        let cred = LobsterAiAdapter::build_envelope(
            make_jwt(serde_json::json!({ "sub": "5001", "exp": exp })),
            Some("rt-5001".into()),
            None,
        )
        .unwrap();

        // Case 1: Free credits + available daily check-in
        Mock::given(method("GET"))
            .and(path("/api/user/quota"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "freeCreditsTotal": 300,
                    "freeCreditsUsed": 120,
                    "subscriptionStatus": "free",
                    "freeCreditsExpiresAt": "2026-12-06T00:00:00Z"
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/client-activities/slot"))
            .and(query_param("placement", "desktop_sidebar"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "slotState": "available",
                    "activity": {
                        "placement": "desktop_sidebar",
                        "activityType": "daily_check_in",
                        "activityCode": "daily_checkin_2026",
                        "configRevision": 3
                    }
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/client-activities/daily_checkin_2026/context"))
            .and(query_param("configRevision", "3"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "activityCode": "daily_checkin_2026",
                    "configRevision": 3,
                    "lifecycleState": "active",
                    "state": {
                        "totalDays": 30,
                        "claimedDays": 4,
                        "remainingDays": 26,
                        "claimedToday": false,
                        "completed": false,
                        "rewardCredits": 100
                    },
                    "actions": ["check_in"]
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let q1 = adapter.inspect_quota(&cred).await.expect("quota free");
        assert_eq!(q1.plan_name.as_deref(), Some("ERR_PLAN_FREE"));
        assert_eq!(q1.claim_status, ClaimStatus::Available);
        assert_eq!(q1.buckets[0].total, 300.0);
        assert_eq!(q1.buckets[0].used, 120.0);
        assert_eq!(q1.buckets[0].remaining, 180.0);
        assert!(q1.buckets[0].reset_at.is_some());

        // Case 2: Monthly subscription + no active slot -> Unsupported
        Mock::given(method("GET"))
            .and(path("/api/user/quota"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "monthlyCreditsLimit": 3000,
                    "monthlyCreditsUsed": 500,
                    "planName": "Pro 月卡",
                    "subscriptionStatus": "active"
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/client-activities/slot"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "slotState": "empty" }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let q2 = adapter.inspect_quota(&cred).await.expect("quota monthly");
        assert_eq!(q2.plan_name.as_deref(), Some("Pro 月卡"));
        assert_eq!(q2.claim_status, ClaimStatus::Unsupported);
        assert_eq!(q2.buckets[0].remaining, 2500.0);

        // Case 3: Generic creditsLimit / Team limit
        let team_snapshot = LobsterAiAdapter::build_quota_snapshot(
            &serde_json::json!({ "limit": 10000, "used": 250 }),
            None,
            ClaimStatus::Claimed,
        );
        assert_eq!(team_snapshot.plan_name.as_deref(), Some("ERR_PLAN_TEAM"));
        assert_eq!(team_snapshot.buckets[0].remaining, 9750.0);

        let generic_snapshot = LobsterAiAdapter::build_quota_snapshot(
            &serde_json::json!({
                "creditsLimit": 500,
                "creditsUsed": 100,
                "creditsRemaining": 400,
                "subscriptionStatus": "active"
            }),
            None,
            ClaimStatus::Available,
        );
        assert_eq!(
            generic_snapshot.plan_name.as_deref(),
            Some("ERR_PLAN_SUBSCRIPTION")
        );
        assert_eq!(generic_snapshot.buckets[0].remaining, 400.0);
    }

    /// 真实线上响应：`/api/user/quota` 只描述免费池（300），而用户实有 1004.21 积分
    /// （含每日签到与邀请奖励）。旧实现只报免费池 → 界面显示「剩余 104」，比实际少 900。
    #[test]
    fn protocol_fixture_lobsterai_quota_matches_golden() {
        use crate::protocol_fixtures::{
            assert_protocol_golden, normalize_quota, pretty_json, read_protocol_json,
        };

        let fixture = read_protocol_json("quota/upstream/lobsterai.json");
        let snap = LobsterAiAdapter::build_quota_snapshot(
            &fixture["raw_quota"],
            Some(&fixture["profile_summary"]),
            ClaimStatus::Claimed,
        );
        assert_protocol_golden(
            "quota/lobsterai.golden.json",
            &pretty_json(&normalize_quota(&snap)),
        );
    }

    #[test]
    fn build_quota_snapshot_aggregates_profile_summary_credit_items() {
        let raw_quota = serde_json::json!({
            "freeCreditsTotal": 300,
            "dailyCreditsUsed": 194.43022,
            "freeCreditsRemaining": 104.21328,
            "freeCreditsUsed": 195.78672,
            "freeCreditsExpiresAt": "2026-12-05",
            "hasPaidCredits": true,
            "planName": "免费",
            "subscriptionStatus": "free",
            "freeCreditsExpired": false
        });
        let profile_summary = serde_json::json!({
            "totalCreditsRemaining": 1004.21328,
            "availableResetCount": 0,
            "creditItems": [
                { "type": "free", "label": "新用户赠送", "creditsRemaining": 104.21328,
                  "expiresAt": "2026-12-05T23:51:14" },
                { "type": "campaign", "label": "每日登录奖励", "creditsRemaining": 100.0,
                  "expiresAt": "2026-12-22T10:15:00" },
                { "type": "campaign", "label": "每日登录奖励", "creditsRemaining": 100.0,
                  "expiresAt": "2026-12-21T08:30:00" },
                { "type": "invitation", "label": "邀请奖励", "creditsRemaining": 300.0,
                  "expiresAt": "2026-12-26T13:28:55" }
            ],
            "creditsResetCampaign": { "enabled": true, "active": false, "identity": "free" }
        });

        let snap = LobsterAiAdapter::build_quota_snapshot(
            &raw_quota,
            Some(&profile_summary),
            ClaimStatus::Claimed,
        );

        // 主桶必须是跨池总量，而不是免费池剩余
        assert_eq!(snap.buckets[0].key, "credits");
        assert!((snap.buckets[0].remaining - 1004.21328).abs() < 1e-6);
        // 跨池「已发放总量」不可观测：总数字段不再拼免费池已用，只复述剩余，
        // 并用 has_total=false 告诉前端不要画百分比进度条。
        assert!((snap.buckets[0].total - 1004.21328).abs() < 1e-6);
        assert_eq!(snap.buckets[0].used, 0.0);
        assert!(!snap.buckets[0].has_total);
        // resetAt 必须解析出来（免费池到期日是纯日期，旧的严格 RFC3339 解析会全丢）
        assert_eq!(
            snap.buckets[0].reset_at.as_deref(),
            Some("2026-12-05T15:59:59+00:00")
        );

        // 明细：同类型同名称的签到奖励跨天自动累加，并保留最早过期时间，过期早的排前面
        let detail_keys: Vec<&str> = snap.buckets[1..].iter().map(|b| b.key.as_str()).collect();
        assert_eq!(detail_keys.len(), 3, "got {detail_keys:?}");
        assert!((snap.buckets[1].remaining - 104.21328).abs() < 1e-6);
        assert!((snap.buckets[2].remaining - 200.0).abs() < 1e-6);
        assert!(
            snap.buckets[2]
                .reset_at
                .as_deref()
                .is_some_and(|t| t.starts_with("2026-12-21T00:30:00")),
            "expected earliest reset_at, got {:?}",
            snap.buckets[2].reset_at
        );
        assert!((snap.buckets[3].remaining - 300.0).abs() < 1e-6);
        assert_eq!(snap.buckets[3].label, "邀请奖励");
        assert!(snap.buckets[1..].iter().all(|b| !b.has_total));
        // 明细应严格按过期时间升序
        let resets: Vec<&str> = snap.buckets[1..]
            .iter()
            .filter_map(|b| b.reset_at.as_deref())
            .collect();
        let mut sorted = resets.clone();
        sorted.sort_unstable();
        assert_eq!(resets, sorted);
    }

    /// `profile-summary` 拉不到时必须退回免费池单桶，不能把积分显示成 0。
    #[test]
    fn build_quota_snapshot_falls_back_without_profile_summary() {
        let raw_quota = serde_json::json!({
            "freeCreditsTotal": 300,
            "freeCreditsUsed": 120,
            "freeCreditsRemaining": 180,
            "planName": "免费"
        });
        let snap = LobsterAiAdapter::build_quota_snapshot(&raw_quota, None, ClaimStatus::Available);
        assert_eq!(snap.buckets.len(), 1);
        assert_eq!(snap.buckets[0].total, 300.0);
        // 权威剩余值优先，不做 total - used 的二次运算
        assert_eq!(snap.buckets[0].remaining, 180.0);
    }

    #[test]
    fn parse_timestamp_accepts_date_only_and_offset_less_local_time() {
        // 严格 RFC3339
        assert_eq!(
            super::parse_timestamp_rfc3339(Some(&serde_json::json!("2026-12-05T00:00:00Z")))
                .as_deref(),
            Some("2026-12-05T00:00:00+00:00")
        );
        // 无偏移本地时间：按 Asia/Shanghai 解释
        assert_eq!(
            super::parse_timestamp_rfc3339(Some(&serde_json::json!("2026-12-05T23:51:14")))
                .as_deref(),
            Some("2026-12-05T15:51:14+00:00")
        );
        // 纯日期：当日 23:59:59(+08:00)
        assert_eq!(
            super::parse_timestamp_rfc3339(Some(&serde_json::json!("2026-12-05"))).as_deref(),
            Some("2026-12-05T15:59:59+00:00")
        );
        // epoch 秒/毫秒
        assert!(super::parse_timestamp_rfc3339(Some(&serde_json::json!(1797994310))).is_some());
        assert!(
            super::parse_timestamp_rfc3339(Some(&serde_json::json!(1797994310958i64))).is_some()
        );
        // 明显非法值不猜
        assert_eq!(
            super::parse_timestamp_rfc3339(Some(&serde_json::json!("not-a-date"))),
            None
        );
    }

    #[tokio::test]
    async fn claim_daily_handles_revision_retry_idempotent_already_claimed_and_login_required() {
        let server = MockServer::start().await;
        let adapter = LobsterAiAdapter::with_base_url(server.uri());
        let exp = Utc::now().timestamp() + 3600;
        let cred = LobsterAiAdapter::build_envelope(
            make_jwt(serde_json::json!({ "sub": "6001", "exp": exp })),
            Some("rt-6001".into()),
            None,
        )
        .unwrap();

        // Revision mismatch (51106) -> reload slot -> success
        Mock::given(method("GET"))
            .and(path("/api/client-activities/slot"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "slotState": "available",
                    "activity": {
                        "activityType": "daily_check_in",
                        "activityCode": "daily_v1",
                        "configRevision": 1
                    }
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/client-activities/daily_v1/context"))
            .and(query_param("configRevision", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "activityCode": "daily_v1",
                    "configRevision": 1,
                    "lifecycleState": "active",
                    "state": { "claimedToday": false, "completed": false, "totalDays": 30, "claimedDays": 0 },
                    "actions": ["check_in"]
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/client-activities/daily_v1/actions/check_in"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 51106,
                "message": "revision mismatch"
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        // Second slot + action (with revision 2)
        Mock::given(method("GET"))
            .and(path("/api/client-activities/slot"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "slotState": "available",
                    "activity": {
                        "activityType": "daily_check_in",
                        "activityCode": "daily_v1",
                        "configRevision": 2
                    }
                }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/client-activities/daily_v1/actions/check_in"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "context": {
                        "state": { "totalDays": 30, "claimedDays": 1, "claimedToday": true, "rewardCredits": 100 }
                    },
                    "result": { "activityCode": "daily_v1", "actionId": "check_in", "creditsGranted": 100 }
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/user/quota"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "monthlyCreditsLimit": 3000, "monthlyCreditsUsed": 0 }
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/client-activities/daily_v1/context"))
            .and(query_param("configRevision", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "lifecycleState": "active",
                    "state": { "claimedToday": false, "completed": false, "totalDays": 30, "claimedDays": 1 },
                    "actions": ["check_in"]
                }
            })))
            .mount(&server)
            .await;

        let res = adapter
            .claim_daily(&cred, None)
            .await
            .expect("claim after revision retry");
        assert!(res.claimed);
        assert!(res.reward_summary.contains("ERR_LOBSTERAI_CLAIM_SUCCESS"));
        assert_eq!(
            res.updated_quota.as_ref().map(|q| &q.claim_status),
            Some(&ClaimStatus::Claimed)
        );

        // Next call: 51104 AlreadyClaimed -> idempotent claimed: false + Claimed status
        Mock::given(method("POST"))
            .and(path("/api/client-activities/daily_v1/actions/check_in"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 51104,
                "message": "already claimed"
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let idem = adapter
            .claim_daily(&cred, None)
            .await
            .expect("51104 idempotent");
        assert!(!idem.claimed);
        assert_eq!(
            idem.updated_quota.as_ref().map(|q| &q.claim_status),
            Some(&ClaimStatus::Claimed)
        );

        // Next call: 51102 LoginRequired -> AuthExpired
        Mock::given(method("POST"))
            .and(path("/api/client-activities/daily_v1/actions/check_in"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 51102,
                "message": "login required"
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let auth_err = adapter.claim_daily(&cred, None).await.unwrap_err();
        assert!(matches!(
            auth_err,
            AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn refresh_credential_rotates_near_expiry_skips_fresh_and_errors_on_40101() {
        let server = MockServer::start().await;
        let adapter = LobsterAiAdapter::with_base_url(server.uri());

        // 1. Fresh token -> Ok(None)
        let fresh_exp = Utc::now().timestamp() + 3600;
        let fresh_cred = LobsterAiAdapter::build_envelope(
            make_jwt(serde_json::json!({ "sub": "7001", "exp": fresh_exp })),
            Some("rt-keep".into()),
            Some(&serde_json::json!({ "id": 7001, "nickname": "新鲜虾" })),
        )
        .unwrap();
        assert!(adapter
            .refresh_credential(&fresh_cred)
            .await
            .expect("fresh")
            .is_none());

        // 1b. Force refresh bypasses fresh exp (e.g. 401 retry)
        let force_exp = Utc::now().timestamp() + 7200;
        let force_at = make_jwt(serde_json::json!({ "sub": "7001", "exp": force_exp }));
        Mock::given(method("POST"))
            .and(path("/api/auth/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "accessToken": force_at,
                    "refreshToken": "rt-forced"
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let forced = adapter
            .force_refresh_credential(&fresh_cred)
            .await
            .expect("force refresh ok")
            .expect("force refresh returns updated");
        match &forced.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                ..
            } => {
                assert_eq!(access_token, &force_at);
                assert_eq!(refresh_token.as_deref(), Some("rt-forced"));
            }
            _ => panic!("expected Token"),
        }

        // 2. Near-expiry token -> refreshes and preserves auth_user_json
        let soon_exp = Utc::now().timestamp() + 60;
        let next_exp = Utc::now().timestamp() + 7200;
        let next_at = make_jwt(serde_json::json!({ "sub": "7001", "exp": next_exp }));
        let near_cred = LobsterAiAdapter::build_envelope(
            make_jwt(serde_json::json!({ "sub": "7001", "exp": soon_exp })),
            Some("rt-old".into()),
            Some(&serde_json::json!({ "id": 7001, "yid": "y_7001", "nickname": "快过期虾" })),
        )
        .unwrap();

        Mock::given(method("POST"))
            .and(path("/api/auth/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "accessToken": next_at,
                    "refreshToken": "rt-new"
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let updated = adapter
            .refresh_credential(&near_cred)
            .await
            .expect("refresh ok")
            .expect("should return updated envelope");
        match &updated.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                extra,
            } => {
                assert_eq!(access_token, &next_at);
                assert_eq!(refresh_token.as_deref(), Some("rt-new"));
                assert_eq!(*expires_at, Some(next_exp));
                assert!(extra.contains_key(EXTRA_AUTH_USER_JSON));
            }
            _ => panic!("expected Token"),
        }

        // 3. Terminal 40101 -> AuthExpired
        Mock::given(method("POST"))
            .and(path("/api/auth/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 40101,
                "message": "refresh token expired"
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let err = adapter.refresh_credential(&near_cred).await.unwrap_err();
        assert!(matches!(
            err,
            AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn exchange_auth_code_returns_complete_envelope() {
        let server = MockServer::start().await;
        let adapter = LobsterAiAdapter::with_base_url(server.uri());
        let exp = Utc::now().timestamp() + 3600;
        let access = make_jwt(serde_json::json!({ "sub": "8001", "yid": "y_8001", "exp": exp }));

        Mock::given(method("POST"))
            .and(path("/api/auth/exchange"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "accessToken": access,
                    "refreshToken": "rt-8001",
                    "user": {
                        "id": 8001,
                        "yid": "y_8001",
                        "nickname": "OAuth龙虾",
                        "status": "active"
                    }
                }
            })))
            .mount(&server)
            .await;

        let env = adapter
            .exchange_auth_code_with_base("auth-code-xyz")
            .await
            .expect("exchange");
        assert_eq!(env.tool_id, "lobsterai");
        assert_eq!(env.uid, "8001");
        assert_eq!(env.display_name.as_deref(), Some("OAuth龙虾"));
        assert_eq!(env.capability_flags(), (true, true));
    }

    #[test]
    fn build_oauth_login_url_targets_portal_hash_route() {
        let redirect_uri = "http://127.0.0.1:47821/auth/callback";
        let state = "nonce-abc-123";
        let raw = LobsterAiAdapter::build_oauth_login_url(redirect_uri, state)
            .expect("build oauth login url");
        let parsed = reqwest::Url::parse(&raw).expect("valid url");

        assert_eq!(parsed.scheme(), "https");
        assert_eq!(parsed.host_str(), Some("lobsterai.youdao.com"));
        assert_eq!(parsed.path(), "/portal");
        assert!(parsed.query().is_none(), "portal query 应放在 Hash 路由内");

        let frag = parsed.fragment().expect("portal hash fragment");
        let (hash_path, hash_query) = frag.split_once('?').expect("fragment query");
        assert_eq!(hash_path, "/login");

        let dummy = reqwest::Url::parse(&format!("https://placeholder.local/?{hash_query}"))
            .expect("parse fragment query");
        let params: HashMap<String, String> = dummy
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(params.get("source").map(String::as_str), Some("electron"));
        assert_eq!(
            params.get("redirect_uri").map(String::as_str),
            Some(redirect_uri)
        );
        assert_eq!(params.get("state").map(String::as_str), Some(state));
    }

    #[test]
    fn strip_bearer_prefix_handles_multibyte_utf8_without_panicking() {
        assert_eq!(strip_bearer_prefix("请粘贴令牌内容"), "请粘贴令牌内容");
        assert_eq!(strip_bearer_prefix("Bearer tok_123"), "tok_123");
    }

    #[tokio::test]
    async fn refresh_credential_syncs_rotated_tokens_to_disk_only_when_uid_matches() {
        let root = std::env::temp_dir().join(format!("qwitch_lobster_sync_{}", Uuid::new_v4()));
        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let scoped: Arc<dyn PlatformHost> = Arc::new(ScopedPlatformHost::new(
            Arc::clone(&host),
            "lobsterai",
            root.join("client"),
        ));

        let old_exp = Utc::now().timestamp() + 600; // 10 分钟，处于 25 分钟窗口内
        let next_exp = Utc::now().timestamp() + 7200;
        let old_at = make_jwt(serde_json::json!({ "sub": "7001", "exp": old_exp }));
        let next_at = make_jwt(serde_json::json!({ "sub": "7001", "exp": next_exp }));
        let db_path = seed_lobster_sqlite(
            &root.join("client"),
            Some(&serde_json::json!({
                "accessToken": old_at,
                "refreshToken": "rt-disk-old"
            })),
            Some(&serde_json::json!({
                "id": 7001,
                "nickname": "同号龙虾"
            })),
        );

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/auth/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "accessToken": next_at,
                    "refreshToken": "rt-rotated-new"
                }
            })))
            .mount(&server)
            .await;

        let adapter = LobsterAiAdapter::with_base_url(server.uri()).with_host(Arc::clone(&scoped));
        let cred_same = LobsterAiAdapter::build_envelope(
            old_at.clone(),
            Some("rt-disk-old".into()),
            Some(&serde_json::json!({ "id": 7001, "nickname": "同号龙虾" })),
        )
        .unwrap();

        let refreshed = adapter
            .refresh_credential(&cred_same)
            .await
            .expect("refresh ok")
            .expect("should refresh within 25m skew");
        match &refreshed.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                ..
            } => {
                assert_eq!(access_token, &next_at);
                assert_eq!(refresh_token.as_deref(), Some("rt-rotated-new"));
            }
            _ => panic!("expected Token"),
        }

        // 同 uid：磁盘 auth_tokens 已同步更新，auth_user 保持不变
        let disk_tokens: Value = serde_json::from_str(
            &LobsterAiAdapter::read_kv_ro(&db_path, KV_AUTH_TOKENS)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(disk_tokens["accessToken"].as_str(), Some(next_at.as_str()));
        assert_eq!(disk_tokens["refreshToken"].as_str(), Some("rt-rotated-new"));
        let disk_user: Value = serde_json::from_str(
            &LobsterAiAdapter::read_kv_ro(&db_path, KV_AUTH_USER)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(disk_user["id"].as_i64(), Some(7001));

        // 异 uid：刷新后不得覆盖磁盘上 7001 的会话
        let other_old_at = make_jwt(serde_json::json!({ "sub": "9999", "exp": old_exp }));
        let cred_other = LobsterAiAdapter::build_envelope(
            other_old_at,
            Some("rt-other".into()),
            Some(&serde_json::json!({ "id": 9999, "nickname": "别号龙虾" })),
        )
        .unwrap();
        let _ = adapter
            .refresh_credential(&cred_other)
            .await
            .expect("other refresh ok")
            .expect("other should refresh");

        let disk_tokens_after: Value = serde_json::from_str(
            &LobsterAiAdapter::read_kv_ro(&db_path, KV_AUTH_TOKENS)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            disk_tokens_after["refreshToken"].as_str(),
            Some("rt-rotated-new")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn try_reclaim_ignores_older_or_expired_disk_token() {
        let root =
            std::env::temp_dir().join(format!("qwitch_lobster_no_downgrade_{}", Uuid::new_v4()));
        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let scoped: Arc<dyn PlatformHost> = Arc::new(ScopedPlatformHost::new(
            Arc::clone(&host),
            "lobsterai",
            root.join("client"),
        ));

        let now = Utc::now().timestamp();
        let disk_old_at = make_jwt(serde_json::json!({ "sub": "7002", "exp": now - 600 }));
        let cur_fresh_at = make_jwt(serde_json::json!({ "sub": "7002", "exp": now + 3600 }));
        let _ = seed_lobster_sqlite(
            &root.join("client"),
            Some(&serde_json::json!({
                "accessToken": disk_old_at,
                "refreshToken": "rt-disk-expired"
            })),
            Some(&serde_json::json!({
                "id": 7002,
                "nickname": "旧盘龙虾"
            })),
        );
        let adapter = LobsterAiAdapter::new().with_host(Arc::clone(&scoped));
        let cur_cred = LobsterAiAdapter::build_envelope(
            cur_fresh_at.clone(),
            Some("rt-db-fresh".into()),
            Some(&serde_json::json!({ "id": 7002, "nickname": "库新龙虾" })),
        )
        .unwrap();
        assert!(adapter
            .try_reclaim_fresher_from_disk(&cur_cred, &cur_fresh_at)
            .await
            .is_none());

        // 短寿命 JWT 的 skew 会被夹紧在 TTL/3 内，不会每次都触发刷新
        let short_jwt = make_jwt(serde_json::json!({ "iat": now, "exp": now + 900 }));
        assert_eq!(
            LobsterAiAdapter::effective_refresh_skew_secs(&short_jwt),
            300
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn detect_local_active_uids_and_sync_match_legacy_yid_account() {
        let root =
            std::env::temp_dir().join(format!("qwitch_lobster_legacy_yid_{}", Uuid::new_v4()));
        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let scoped: Arc<dyn PlatformHost> = Arc::new(ScopedPlatformHost::new(
            Arc::clone(&host),
            "lobsterai",
            root.join("client"),
        ));

        let now = Utc::now().timestamp();
        let disk_at = make_jwt(
            serde_json::json!({ "sub": "88001", "yid": "urs-legacy@163.com", "exp": now + 1800 }),
        );
        let db_path = seed_lobster_sqlite(
            &root.join("client"),
            Some(&serde_json::json!({
                "accessToken": disk_at,
                "refreshToken": "rt-old"
            })),
            Some(&serde_json::json!({
                "id": 88001,
                "yid": "urs-legacy@163.com",
                "nickname": "历史 YID 账号"
            })),
        );

        let adapter = LobsterAiAdapter::new().with_host(Arc::clone(&scoped));
        assert_eq!(
            adapter.detect_local_active_uids(scoped.as_ref()),
            vec!["88001".to_string(), "urs-legacy@163.com".to_string()]
        );

        // 模拟库内历史账号以 yid 作为 uid 建档：刷新写回磁盘仍应匹配成功
        let updated_at = make_jwt(
            serde_json::json!({ "sub": "88001", "yid": "urs-legacy@163.com", "exp": now + 7200 }),
        );
        let legacy_updated = CredentialEnvelope {
            tool_id: "lobsterai".to_string(),
            uid: "urs-legacy@163.com".to_string(),
            display_name: Some("历史 YID 账号".to_string()),
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: updated_at.clone(),
                refresh_token: Some("rt-new".to_string()),
                expires_at: Some(now + 7200),
                extra: HashMap::new(),
            },
        };
        adapter.sync_refreshed_to_disk_if_active(&legacy_updated);

        let disk_tokens: Value = serde_json::from_str(
            &LobsterAiAdapter::read_kv_ro(&db_path, KV_AUTH_TOKENS)
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            disk_tokens["accessToken"].as_str(),
            Some(updated_at.as_str())
        );
        assert_eq!(disk_tokens["refreshToken"].as_str(), Some("rt-new"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
