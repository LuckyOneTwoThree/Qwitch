use async_trait::async_trait;
use base64::{
    engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD as BASE64_URL},
    Engine as _,
};
use chrono::Utc;
use rand::Rng;
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::adapter::common::{map_http_status, shared_http_client};
use crate::adapter::{
    AdapterCapabilities, AdapterError, AdapterManifest, ClaimResult, ToolAdapter,
};
use crate::domain::{
    AuthMethod, ClaimStatus, CredentialEnvelope, CredentialPayload, QuotaBucket, QuotaSnapshot,
    UnifiedErrorCode,
};
use crate::platform::PlatformHost;

const DEFAULT_BASE_URL: &str = "https://openapi.qoder.com.cn";
const QODER_WEB_BASE: &str = "https://qoder.cn";
const QODER_CLIENT_ID: &str = "e883ade2-e6e3-4d6d-adf7-f92ceff5fdcb";
const AUTH_DAT_FILE: &str = "auth.v1.dat";
const MACHINE_ID_FILE: &str = "auth.machine-id";
const APP_STATUS_SNAPSHOT_KEY: &str = "qoder_app_status.json";
const REFRESH_SKEW_MS: i64 = 10 * 60 * 1000;

#[cfg(target_os = "windows")]
const LOCAL_STATE_FILE: &str = "Local State";

pub struct QoderAdapter {
    manifest: AdapterManifest,
    http: reqwest::Client,
    base_url: String,
    /// 注入的平台宿主。为 None 时回退到 `NativePlatformHost`。
    ///
    /// 历史实现在 `read_local_machine_id_fallback` 内自造 `NativePlatformHost`，
    /// 使多实例 profile 隔离场景读不到目标 profile 的 machine-id。
    host: Option<Arc<dyn PlatformHost>>,
}

impl QoderAdapter {
    /// 注入平台宿主（用于多实例 profile 等隔离场景）。
    pub fn with_host(host: Arc<dyn PlatformHost>) -> Self {
        let mut adapter = Self::new();
        adapter.host = Some(host);
        adapter
    }

    #[cfg(test)]
    pub(crate) fn with_base_url(base: impl Into<String>) -> Self {
        let mut adapter = Self::new();
        adapter.base_url = base.into().trim_end_matches('/').to_string();
        adapter
    }

    /// 采集「当前本机客户端登录账号」的会话快照，用于后续冷切换。
    ///
    /// 背景：Qoder 的 `auth.v1.dat` 是 Chromium Safe Storage 加密（`v10` 前缀），
    /// 本项目不实现该加密链路，因此无法为「在线授权得到的 Token 账号」生成可写入
    /// 的快照。但 `apply_session` 的实现是**原样写回字节**，并不需要解密——
    /// 于是可行的路径是：让用户在 Qoder 客户端里手动登录目标账号，再由本方法
    /// 采集当时的 `auth.v1.dat` 字节，存为该账号的 LocalSnapshot。
    ///
    /// **安全前提**：必须确认本机当前登录的正是目标账号，否则会把 A 账号的快照
    /// 错误绑定到 B 账号上（切号时会把 B 登成 A）。因此这里比对
    /// `detect_local_active_uid` 与 `expected_uid`，不一致即拒绝采集。
    pub fn capture_session_snapshot(
        &self,
        host: &dyn PlatformHost,
        expected_uid: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let expected = expected_uid.trim();
        if expected.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_QODER_MISSING_TARGET_UID".into(),
            });
        }

        // 1. 身份校验：本机当前登录的必须是目标账号（兼容 avatar_uid 与 sqlite_uid 双候选）
        let local_uids = self.detect_local_active_uids(host);
        let Some(local_uid) = local_uids.first() else {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: "ERR_QODER_LOCAL_ACCOUNT_UNKNOWN".into(),
            });
        };

        if !local_uids.iter().any(|u| u == expected) {
            let masked_local = crate::storage::crypto::mask_uid(local_uid);
            let masked_expected = crate::storage::crypto::mask_uid(expected);
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!(
                    "ERR_QODER_LOCAL_ACCOUNT_MISMATCH|{masked_local} / {masked_expected}"
                ),
            });
        }

        // 2. 采集原始字节（不解密，直接作为快照保存）
        let config_dir = host
            .client_config_dir("qoder_cn")
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
        let auth_path = config_dir.join(AUTH_DAT_FILE);
        if !auth_path.is_file() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: format!("ERR_QODER_AUTH_FILE_NOT_FOUND|{}", auth_path.display()),
            });
        }

        let raw_dat = std::fs::read(&auth_path).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_QODER_AUTH_READ_FAILED|{e}"),
        })?;

        let mut files = HashMap::new();
        files.insert(AUTH_DAT_FILE.to_string(), BASE64.encode(&raw_dat));

        if let Ok(mid_bytes) = std::fs::read(config_dir.join(MACHINE_ID_FILE)) {
            files.insert(MACHINE_ID_FILE.to_string(), BASE64.encode(mid_bytes));
        }

        // 状态快照（含头像 URL 等）在切号时一并写回，保证 UI 一致
        if let Some(dot_dir) = Self::qoder_dot_dir() {
            if let Ok(status_bytes) = std::fs::read(dot_dir.join(".qoder-app-status.json")) {
                files.insert(
                    APP_STATUS_SNAPSHOT_KEY.to_string(),
                    BASE64.encode(&status_bytes),
                );
            }
        }

        Ok(CredentialEnvelope {
            tool_id: "qoder_cn".to_string(),
            uid: expected.to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        })
    }

    /// 优先使用注入的宿主，否则回退到本机实现。
    fn host_or_native(&self) -> Arc<dyn PlatformHost> {
        self.host
            .clone()
            .unwrap_or_else(|| Arc::new(crate::platform::NativePlatformHost))
    }

    pub fn new() -> Self {
        let http = shared_http_client().clone();

        Self {
            host: None,
            base_url: DEFAULT_BASE_URL.to_string(),
            manifest: AdapterManifest {
                id: "qoder_cn".to_string(),
                name: "Qoder CN".to_string(),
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
            http,
        }
    }

    fn hash_uid(prefix: &str, data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        let hex_digest = hex::encode(hasher.finalize());
        format!("{prefix}_{}", &hex_digest[..12])
    }

    #[cfg(target_os = "windows")]
    async fn try_decrypt_windows_auth_dat(
        config_dir: &std::path::Path,
        raw_dat: &[u8],
    ) -> Option<Value> {
        use aes_gcm::{
            aead::{Aead, KeyInit},
            Aes256Gcm, Nonce,
        };

        if raw_dat.len() < 3 + 12 + 16 + 2 || &raw_dat[..3] != b"v10" {
            return None;
        }
        let local_state_bytes = std::fs::read(config_dir.join(LOCAL_STATE_FILE)).ok()?;
        let local_state: Value = serde_json::from_slice(&local_state_bytes).ok()?;
        let enc_key_b64 = local_state.pointer("/os_crypt/encrypted_key")?.as_str()?;
        let enc_key_blob = BASE64.decode(enc_key_b64).ok()?;
        if enc_key_blob.len() <= 5 || &enc_key_blob[..5] != b"DPAPI" {
            return None;
        }
        let dpapi_b64 = BASE64.encode(&enc_key_blob[5..]);

        let ps_script = format!(
            "Add-Type -AssemblyName System.Security; \
             $b=[Convert]::FromBase64String('{dpapi_b64}'); \
             $u=[System.Security.Cryptography.ProtectedData]::Unprotect($b,$null,'CurrentUser'); \
             [Convert]::ToBase64String($u)"
        );
        let ps_bin = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .map(|r| {
                r.join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe")
            })
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("powershell"));
        let mut cmd = tokio::process::Command::new(ps_bin);
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &ps_script]);
        cmd.creation_flags(0x0800_0000);
        cmd.kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(10), cmd.output())
            .await
            .ok()?
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let aes_key_b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let aes_key = BASE64.decode(aes_key_b64).ok()?;
        let cipher = Aes256Gcm::new_from_slice(&aes_key).ok()?;
        let nonce = Nonce::from_slice(&raw_dat[3..15]);
        let plaintext = cipher.decrypt(nonce, &raw_dat[15..]).ok()?;
        serde_json::from_slice::<Value>(&plaintext).ok()
    }

    /// macOS 上解析 Qoder 的 `auth.v1.dat`。
    ///
    /// 真实 Qoder macOS 客户端用 Chromium Safe Storage 加密（`v10` 前缀 +
    /// Keychain 派生的 AES-128-CBC），本适配器**尚未实现**该解密链路：
    /// 这里只处理未加密的明文 JSON（部分开发版/降级版本会落明文）。
    ///
    /// 因此当返回 `None` 且原始数据以 `v10` 开头时，调用方必须明确告知用户
    /// 「本平台本地导入不可用，请改用在线授权」，而不是笼统提示「未完成授权」——
    /// 后者会让用户反复重试一个不可能成功的操作。
    #[cfg(target_os = "macos")]
    fn try_decrypt_macos_auth_dat(raw_dat: &[u8]) -> Option<Value> {
        if raw_dat.len() > 3 && &raw_dat[..3] == b"v10" {
            // 加密载荷：当前未实现 Safe Storage 解密
            if let Ok(val) = serde_json::from_slice::<Value>(&raw_dat[3..]) {
                return Some(val);
            }
            return None;
        }
        serde_json::from_slice::<Value>(raw_dat).ok()
    }

    /// 判断 macOS 上的 `auth.v1.dat` 是否为「已加密但本平台无法解密」的形态。
    #[cfg(target_os = "macos")]
    fn macos_auth_is_encrypted_but_unsupported(raw_dat: &[u8]) -> bool {
        raw_dat.len() > 3
            && &raw_dat[..3] == b"v10"
            && serde_json::from_slice::<Value>(&raw_dat[3..]).is_err()
    }

    fn build_headers(token: &str, machine_id: Option<&str>) -> Result<HeaderMap, AdapterError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(USER_AGENT, HeaderValue::from_static("Qoder/claim"));
        headers.insert("Cosy-ClientType", HeaderValue::from_static("10"));
        let auth = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_QODER_TOKEN_INVALID_HEADER".into(),
            }
        })?;
        headers.insert(AUTHORIZATION, auth);
        if let Some(mid) = machine_id.filter(|s| !s.trim().is_empty()) {
            if let Ok(v) = HeaderValue::from_str(mid.trim()) {
                headers.insert("Cosy-MachineId", v);
            }
        }
        Ok(headers)
    }

    fn read_local_machine_id_fallback(host: &dyn PlatformHost) -> Option<String> {
        let config_dir = host.client_config_dir("qoder_cn").ok()?;
        for name in [MACHINE_ID_FILE, "machineid"] {
            if let Ok(raw) = std::fs::read_to_string(config_dir.join(name)) {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }

    /// 转发到共享实现（见 `adapter::common::merge_post_claim_quota`）。
    /// 保留此薄封装以免改动调用点与既有测试。
    fn merge_post_claim_quota(
        inspected: Option<QuotaSnapshot>,
        precheck: Option<&QuotaSnapshot>,
        confirmed_claimed: bool,
    ) -> Option<QuotaSnapshot> {
        crate::adapter::common::merge_post_claim_quota(inspected, precheck, confirmed_claimed)
    }

    fn extract_token_and_machine_id(
        cred: &CredentialEnvelope,
        host: &dyn PlatformHost,
    ) -> Result<(String, Option<String>), AdapterError> {
        match &cred.payload {
            CredentialPayload::Token {
                access_token,
                extra,
                ..
            } => {
                let machine_id = extra
                    .get("machine_id")
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .or_else(|| Self::read_local_machine_id_fallback(host));
                Ok((access_token.clone(), machine_id))
            }
            CredentialPayload::LocalSnapshot { files } => {
                let machine_id = files
                    .get(MACHINE_ID_FILE)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok());

                if let Some(tok_b64) = files.get("decrypted_token.txt") {
                    if let Ok(bytes) = BASE64.decode(tok_b64) {
                        if let Ok(tok) = String::from_utf8(bytes) {
                            if !tok.trim().is_empty() {
                                return Ok((tok.trim().to_string(), machine_id));
                            }
                        }
                    }
                }

                Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_QODER_NOT_AUTHORIZED_ONLINE".into(),
                })
            }
            CredentialPayload::Cookies { .. } => Err(AdapterError::Unified {
                code: UnifiedErrorCode::UnsupportedCapability,
                message: "ERR_QODER_COOKIE_UNSUPPORTED".into(),
            }),
        }
    }

    async fn fetch_campaigns(&self, headers: &HeaderMap) -> Result<Value, AdapterError> {
        let url = format!("{}/sash/api/v1/me/campaigns", self.base_url);
        let resp = self
            .http
            .get(&url)
            .headers(headers.clone())
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_QODER_CAMPAIGN_FETCH_FAILED|{e}"),
            })?;

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_QODER_CTX_QUERY_CAMPAIGNS"));
        }

        resp.json::<Value>()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_QODER_CAMPAIGN_PARSE_FAILED|{e}"),
            })
            .and_then(|body| {
                if let Some(code) = body.get("code").and_then(|v| v.as_i64()) {
                    if code != 0 {
                        if let Some(err) = crate::adapter::common::map_business_code(
                            code,
                            "ERR_QODER_CTX_QUERY_CAMPAIGNS",
                        ) {
                            return Err(err);
                        }
                        return Err(AdapterError::Unified {
                            code: UnifiedErrorCode::NetworkError,
                            message: format!("ERR_QODER_CAMPAIGN_BUSINESS_CODE|{code}"),
                        });
                    }
                }
                Ok(body)
            })
    }

    fn analyze_campaigns(payload: &Value) -> (Vec<Value>, Vec<Value>, f64, f64) {
        let now = Utc::now().timestamp() as f64;
        let rows = payload
            .get("campaigns")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        let mut claimable = Vec::new();
        let mut claimed = Vec::new();
        let mut claimable_credits = 0.0;
        let mut claimed_credits = 0.0;

        for row in rows {
            if row.get("actionType").and_then(|v| v.as_str()) != Some("CLAIM_BENEFIT") {
                continue;
            }
            let normalize_ts = |ts: f64| {
                if ts > 1_000_000_000_000.0 {
                    ts / 1000.0
                } else {
                    ts
                }
            };
            if let Some(start) = row
                .get("startAt")
                .and_then(|v| v.as_f64())
                .map(normalize_ts)
            {
                if now < start {
                    continue;
                }
            }
            if let Some(end) = row.get("endAt").and_then(|v| v.as_f64()).map(normalize_ts) {
                if now >= end {
                    continue;
                }
            }

            let amount = row
                .pointer("/benefit/amount")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);

            match row.get("claimStatus").and_then(|v| v.as_str()) {
                Some("CLAIMABLE") => {
                    claimable_credits += amount;
                    claimable.push(row);
                }
                Some("CLAIMED") => {
                    claimed_credits += amount;
                    claimed.push(row);
                }
                _ => {}
            }
        }

        (claimable, claimed, claimable_credits, claimed_credits)
    }

    fn qoder_dot_dir() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
        #[cfg(not(target_os = "windows"))]
        let home = std::env::var_os("HOME");
        home.map(|h| PathBuf::from(h).join(".qoder-cn"))
    }

    fn extract_uid_from_avatar_url(avatar_url: &str) -> Option<String> {
        let marker = "/users/";
        let idx = avatar_url.find(marker)?;
        let rest = &avatar_url[idx + marker.len()..];
        let seg = rest.split('/').next()?.trim();
        if seg.len() >= 8 {
            Some(seg.to_string())
        } else {
            None
        }
    }

    fn read_uid_from_main_sqlite(config_dir: &std::path::Path) -> Option<String> {
        let db_path = config_dir.join("main.sqlite");
        if !db_path.is_file() {
            return None;
        }
        let conn = rusqlite::Connection::open_with_flags(
            db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(2000));
        for query in [
            "SELECT account_id FROM plugin_inventory_meta WHERE account_id IS NOT NULL AND account_id != '' ORDER BY rowid DESC LIMIT 1",
            "SELECT account_id FROM agent_profiles WHERE account_id IS NOT NULL AND account_id != '' ORDER BY rowid DESC LIMIT 1",
        ] {
            if let Ok(uid) = conn.query_row(query, [], |row| row.get::<_, String>(0)) {
                let trimmed = uid.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
        None
    }

    pub fn create_pkce_device_flow(host: &dyn PlatformHost) -> (String, String, String, String) {
        const CHARSET: &[u8] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~";
        let verifier: String = {
            let mut rng = rand::thread_rng();
            (0..64)
                .map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char)
                .collect()
        };
        let challenge = BASE64_URL.encode(Sha256::digest(verifier.as_bytes()));
        let nonce = Uuid::new_v4().to_string();

        let machine_id = host
            .client_config_dir("qoder_cn")
            .ok()
            .and_then(|d| std::fs::read_to_string(d.join(MACHINE_ID_FILE)).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                Self::qoder_dot_dir()
                    .and_then(|d| std::fs::read_to_string(d.join(".auth").join("machine_id")).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let machine_token = Self::qoder_dot_dir()
            .and_then(|d| std::fs::read(d.join("umid-cache.json")).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|v| {
                v.pointer("/info/machineToken")
                    .and_then(|t| t.as_str())
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty());

        let mut params = vec![
            ("challenge", challenge),
            ("challenge_method", "S256".to_string()),
            ("nonce", nonce.clone()),
            ("machine_id", machine_id.clone()),
            ("client_id", QODER_CLIENT_ID.to_string()),
        ];
        if let Some(mt) = machine_token {
            params.push(("machine_token", mt));
        }

        let auth_url = reqwest::Url::parse_with_params(
            &format!("{QODER_WEB_BASE}/device/selectAccounts"),
            &params,
        )
        .map(|u| u.to_string())
        .unwrap_or_else(|_| format!("{QODER_WEB_BASE}/users/sign-in"));

        (auth_url, nonce, verifier, machine_id)
    }

    pub async fn poll_pkce_device_token(
        nonce: &str,
        verifier: &str,
        machine_id: &str,
    ) -> Result<Option<CredentialEnvelope>, String> {
        let http = shared_http_client();

        let poll_url = reqwest::Url::parse_with_params(
            &format!("{DEFAULT_BASE_URL}/api/v1/deviceToken/poll"),
            &[
                ("nonce", nonce),
                ("verifier", verifier),
                ("challenge_method", "S256"),
            ],
        )
        .map_err(|e| format!("ERR_QODER_POLL_URL_BUILD_FAILED|{e}"))?;

        let resp = http
            .get(poll_url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "qoder/0.5.14")
            .send()
            .await
            .map_err(|e| format!("ERR_QODER_POLL_FAILED|{}", e.without_url()))?;

        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!("ERR_QODER_POLL_HTTP|{}", resp.status().as_u16()));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("ERR_QODER_AUTH_RESPONSE_PARSE_FAILED|{e}"))?;
        let Some(token) = body
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };

        let refresh_token = body
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut uid_opt = body
            .get("user_id")
            .and_then(crate::adapter::common::json_uid_to_string);
        let mut name_opt = body
            .get("user_name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut email_opt: Option<String> = None;

        if let Ok(info_resp) = http
            .get(format!("{DEFAULT_BASE_URL}/api/v1/userinfo"))
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "qoder/0.5.14")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
        {
            if info_resp.status().is_success() {
                if let Ok(info) = info_resp.json::<Value>().await {
                    if let Some(u) = info
                        .get("id")
                        .or_else(|| info.get("user_id"))
                        .or_else(|| info.get("uid"))
                        .and_then(crate::adapter::common::json_uid_to_string)
                    {
                        uid_opt = Some(u);
                    }
                    if let Some(n) = info
                        .get("name")
                        .or_else(|| info.get("username"))
                        .or_else(|| info.get("user_name"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        name_opt = Some(n.to_string());
                    }
                    email_opt = info
                        .get("email")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
            }
        }

        let uid = uid_opt.unwrap_or_else(|| Self::hash_uid("qoder_cn", token.as_bytes()));
        let mut extra = HashMap::new();
        if !machine_id.trim().is_empty() {
            extra.insert("machine_id".to_string(), machine_id.trim().to_string());
        }
        let expires_at = Self::parse_token_expiry_ms(&body);

        Ok(Some(CredentialEnvelope {
            tool_id: "qoder_cn".to_string(),
            uid,
            display_name: name_opt,
            display_email: email_opt,
            payload: CredentialPayload::Token {
                access_token: token.to_string(),
                refresh_token,
                expires_at,
                extra,
            },
        }))
    }

    fn build_quota_snapshot(payload: &Value) -> QuotaSnapshot {
        let has_campaigns = payload
            .get("campaigns")
            .and_then(|v| v.as_array())
            .is_some();
        let (claimable, claimed, claimable_credits, claimed_credits) =
            Self::analyze_campaigns(payload);

        let claim_status = if !has_campaigns {
            ClaimStatus::Unknown
        } else if !claimable.is_empty() {
            ClaimStatus::Available
        } else if !claimed.is_empty() {
            ClaimStatus::Claimed
        } else {
            ClaimStatus::Unsupported
        };

        let total_window = claimable_credits + claimed_credits;
        // 如实反映活动窗口额度，不做 100 地板虚报；无额度数据时不造 bucket
        let buckets = if total_window <= 0.0 {
            Vec::new()
        } else {
            match claim_status {
                ClaimStatus::Claimed => vec![QuotaBucket {
                    key: "daily_credits".into(),
                    label: "ERR_QODER_BUCKET_CLAIMED".into(),
                    used: 0.0,
                    total: total_window,
                    remaining: claimed_credits,
                    unit: "Credits".into(),
                    reset_at: None,
                    has_total: true,
                }],
                ClaimStatus::Available => vec![QuotaBucket {
                    key: "daily_credits".into(),
                    label: "ERR_QODER_BUCKET_CLAIMABLE".into(),
                    used: 0.0,
                    total: total_window,
                    remaining: claimable_credits,
                    unit: "Credits".into(),
                    reset_at: None,
                    has_total: true,
                }],
                ClaimStatus::Unsupported | ClaimStatus::Unknown => Vec::new(),
            }
        };

        QuotaSnapshot {
            plan_name: None,
            claim_status,
            buckets,
            fetched_at: Utc::now().to_rfc3339(),
        }
    }

    fn parse_token_expiry_ms(body: &Value) -> Option<i64> {
        if let Some(s) = body
            .get("expires_at")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
                return Some(dt.timestamp_millis());
            }
        }
        if let Some(n) = body.get("expires_at").and_then(|v| v.as_i64()) {
            if n > 0 {
                return Some(if n < 10_000_000_000 {
                    n.saturating_mul(1000)
                } else {
                    n
                });
            }
        }
        if let Some(ei) = body.get("expires_in").and_then(|v| v.as_i64()) {
            if ei > 0 {
                // expires_in 是相对 TTL（秒）；只有明显处于毫秒级量纲（>= 1e10）时才直接按毫秒处理，
                // 避免 90 天 / 365 天等长有效期（秒）被误当成毫秒。
                let delta_ms = if ei >= 10_000_000_000 {
                    ei
                } else {
                    ei.saturating_mul(1000)
                };
                return Some(Utc::now().timestamp_millis().saturating_add(delta_ms));
            }
        }
        None
    }

    fn extract_access_token_str(cred: &CredentialEnvelope) -> Option<String> {
        match &cred.payload {
            CredentialPayload::Token { access_token, .. } => {
                let t = access_token.trim();
                (!t.is_empty()).then(|| t.to_string())
            }
            CredentialPayload::LocalSnapshot { files } => files
                .get("decrypted_token.txt")
                .and_then(|b64| BASE64.decode(b64).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            _ => None,
        }
    }

    fn token_exp_ms_opt(cred: &CredentialEnvelope) -> Option<i64> {
        let jwt_exp_ms = |tok: &str| -> Option<i64> {
            let payload_b64 = tok.trim().split('.').nth(1)?;
            let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(payload_b64)
                .or_else(|_| BASE64.decode(payload_b64))
                .ok()?;
            let claims: Value = serde_json::from_slice(&decoded).ok()?;
            let exp = claims.get("exp").and_then(Value::as_i64)?;
            Some(if exp < 10_000_000_000 {
                exp.saturating_mul(1000)
            } else {
                exp
            })
        };
        match &cred.payload {
            CredentialPayload::Token {
                access_token,
                expires_at,
                ..
            } => expires_at
                .map(|e| {
                    if e < 10_000_000_000 {
                        e.saturating_mul(1000)
                    } else {
                        e
                    }
                })
                .or_else(|| jwt_exp_ms(access_token)),
            CredentialPayload::LocalSnapshot { files } => files
                .get("decrypted_expires_at.txt")
                .and_then(|b64| BASE64.decode(b64).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .and_then(|s| s.trim().parse::<i64>().ok())
                .map(|e| {
                    if e < 10_000_000_000 {
                        e.saturating_mul(1000)
                    } else {
                        e
                    }
                })
                .or_else(|| Self::extract_access_token_str(cred).and_then(|t| jwt_exp_ms(&t))),
            _ => None,
        }
    }

    async fn try_reclaim_fresher_from_disk(
        &self,
        cred: &CredentialEnvelope,
    ) -> Option<CredentialEnvelope> {
        let host = self.host.as_deref()?;
        if CredentialEnvelope::is_fallback_uid(&cred.uid) {
            return None;
        }
        let local_uids = self.detect_local_active_uids(host);
        if !local_uids.iter().any(|u| u == &cred.uid) {
            return None;
        }
        let mut incoming = self.import_from_local(host).await.ok()?;
        if !local_uids.iter().any(|u| u == &incoming.uid) {
            return None;
        }
        // 双候选 UID 命中时保持库内既有主键 UID，避免刷新后 UID 漂移
        if incoming.uid != cred.uid {
            incoming.uid = cred.uid.clone();
        }
        let cur_tok = Self::extract_access_token_str(cred);
        let new_tok = Self::extract_access_token_str(&incoming)?;
        if cur_tok.as_deref() == Some(new_tok.as_str()) {
            return None;
        }
        let now_ms = chrono::Utc::now().timestamp_millis();
        let cur_exp = Self::token_exp_ms_opt(cred);
        let incoming_exp = Self::token_exp_ms_opt(&incoming);
        if incoming_exp.is_some_and(|e| e <= now_ms + 60_000) {
            return None;
        }
        if let (Some(c), Some(n)) = (cur_exp, incoming_exp) {
            if n <= c {
                return None;
            }
        }
        Some(cred.merge_from(&incoming))
    }

    async fn refresh_credential_inner(
        &self,
        cred: &CredentialEnvelope,
        force: bool,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let (rt, expires_at) = match &cred.payload {
            CredentialPayload::Token {
                refresh_token,
                expires_at,
                ..
            } => {
                let Some(rt) = refresh_token
                    .as_ref()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                else {
                    return Ok(None);
                };
                (rt, *expires_at)
            }
            CredentialPayload::LocalSnapshot { files } => {
                let Some(rt) = files
                    .get("decrypted_refresh_token.txt")
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                else {
                    return Ok(None);
                };
                let snapshot_exp = files
                    .get("decrypted_expires_at.txt")
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .and_then(|s| s.trim().parse::<i64>().ok())
                    .or_else(|| {
                        let tok = files
                            .get("decrypted_token.txt")
                            .and_then(|b64| BASE64.decode(b64).ok())
                            .and_then(|bytes| String::from_utf8(bytes).ok())?;
                        let payload_b64 = tok.trim().split('.').nth(1)?;
                        let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .decode(payload_b64)
                            .or_else(|_| BASE64.decode(payload_b64))
                            .ok()?;
                        let claims: Value = serde_json::from_slice(&decoded).ok()?;
                        claims.get("exp").and_then(Value::as_i64)
                    });
                (rt, snapshot_exp)
            }
            _ => return Ok(None),
        };

        let now_ms = chrono::Utc::now().timestamp_millis();
        if !force {
            let Some(exp) = expires_at.map(|e| {
                if e < 10_000_000_000 {
                    e.saturating_mul(1000)
                } else {
                    e
                }
            }) else {
                return Ok(None);
            };
            if exp - now_ms >= REFRESH_SKEW_MS {
                return Ok(None);
            }
        }

        if let Some(reclaimed) = self.try_reclaim_fresher_from_disk(cred).await {
            return Ok(Some(reclaimed));
        }

        let url = format!("{}/api/v1/deviceToken/refresh", self.base_url);
        let resp = self
            .http
            .post(&url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "qoder/0.5.14")
            .json(&serde_json::json!({ "refresh_token": rt }))
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_QODER_REFRESH_FAILED|{}", e.without_url()),
            })?;

        let status = resp.status();
        if status.as_u16() == 401 || status.as_u16() == 403 {
            if let Some(reclaimed) = self.try_reclaim_fresher_from_disk(cred).await {
                return Ok(Some(reclaimed));
            }
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: "ERR_QODER_REFRESH_TOKEN_EXPIRED".into(),
            });
        }
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_QODER_CTX_REFRESH"));
        }

        let body: Value = resp.json().await.map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_QODER_REFRESH_PARSE_FAILED|{e}"),
        })?;
        if let Some(code) = body.get("code").and_then(|v| v.as_i64()) {
            if code != 0 {
                if let Some(err) =
                    crate::adapter::common::map_business_code(code, "ERR_QODER_CTX_REFRESH")
                {
                    return Err(err);
                }
                let msg = body
                    .get("message")
                    .or_else(|| body.get("msg"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::NetworkError,
                    message: format!("ERR_QODER_REFRESH_BUSINESS_ERROR|{code}: {msg}"),
                });
            }
        }
        let token = body
            .get("token")
            .or_else(|| body.get("device_token"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_QODER_REFRESH_MISSING_TOKEN".into(),
            })?
            .to_string();
        let new_refresh = body
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(rt.as_str())
            .to_string();
        let new_expires_at = Self::parse_token_expiry_ms(&body);

        let mut updated = cred.clone();
        match &mut updated.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token: rt_slot,
                expires_at: exp_slot,
                ..
            } => {
                *access_token = token;
                *rt_slot = Some(new_refresh);
                *exp_slot = new_expires_at;
            }
            CredentialPayload::LocalSnapshot { files } => {
                files.insert(
                    "decrypted_token.txt".to_string(),
                    BASE64.encode(token.as_bytes()),
                );
                files.insert(
                    "decrypted_refresh_token.txt".to_string(),
                    BASE64.encode(new_refresh.as_bytes()),
                );
                if let Some(exp) = new_expires_at {
                    files.insert(
                        "decrypted_expires_at.txt".to_string(),
                        BASE64.encode(exp.to_string().as_bytes()),
                    );
                } else {
                    files.remove("decrypted_expires_at.txt");
                }
            }
            _ => {}
        }
        Ok(Some(updated))
    }
}

impl Default for QoderAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ToolAdapter for QoderAdapter {
    fn manifest(&self) -> &AdapterManifest {
        &self.manifest
    }

    fn detect_local_active_uids(&self, host: &dyn PlatformHost) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(config_dir) = host.client_config_dir("qoder_cn") else {
            return out;
        };
        if !config_dir.join(AUTH_DAT_FILE).is_file() {
            return out;
        }
        let mut push_unique = |candidate: Option<String>| {
            if let Some(uid) = candidate {
                let trimmed = uid.trim();
                if !trimmed.is_empty()
                    && !CredentialEnvelope::is_fallback_uid(trimmed)
                    && !out.iter().any(|existing| existing == trimmed)
                {
                    out.push(trimmed.to_string());
                }
            }
        };
        if let Some(dot_dir) = Self::qoder_dot_dir() {
            if let Ok(status_bytes) = std::fs::read(dot_dir.join(".qoder-app-status.json")) {
                if let Ok(status_json) = serde_json::from_slice::<Value>(&status_bytes) {
                    push_unique(
                        status_json
                            .get("avatar_url")
                            .and_then(|v| v.as_str())
                            .and_then(Self::extract_uid_from_avatar_url),
                    );
                }
            }
        }
        push_unique(Self::read_uid_from_main_sqlite(&config_dir));
        out
    }

    fn detect_local_active_uid(&self, host: &dyn PlatformHost) -> Option<String> {
        self.detect_local_active_uids(host).into_iter().next()
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let config_dir = host
            .client_config_dir("qoder_cn")
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
        let auth_path = config_dir.join(AUTH_DAT_FILE);
        if !auth_path.is_file() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: format!("ERR_QODER_LOCAL_AUTH_NOT_FOUND|{}", auth_path.display()),
            });
        }

        let raw_dat = std::fs::read(&auth_path).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_QODER_AUTH_READ_FAILED|{e}"),
        })?;

        let mut files = HashMap::new();
        files.insert(AUTH_DAT_FILE.to_string(), BASE64.encode(&raw_dat));

        if let Ok(mid_bytes) = std::fs::read(config_dir.join(MACHINE_ID_FILE)) {
            files.insert(MACHINE_ID_FILE.to_string(), BASE64.encode(mid_bytes));
        }

        #[allow(unused_mut)]
        let mut uid = Self::hash_uid("qoder_cn", &raw_dat);
        let mut display_name: Option<String> = None;

        if let Some(dot_dir) = Self::qoder_dot_dir() {
            let status_path = dot_dir.join(".qoder-app-status.json");
            if let Ok(status_bytes) = std::fs::read(&status_path) {
                files.insert(
                    APP_STATUS_SNAPSHOT_KEY.to_string(),
                    BASE64.encode(&status_bytes),
                );
                if let Ok(status_json) = serde_json::from_slice::<Value>(&status_bytes) {
                    if let Some(n) = status_json
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                    {
                        display_name = Some(n);
                    }
                    if let Some(avatar_uid) = status_json
                        .get("avatar_url")
                        .and_then(|v| v.as_str())
                        .and_then(Self::extract_uid_from_avatar_url)
                    {
                        uid = avatar_uid;
                    }
                }
            }
        }

        if uid.starts_with("qoder_cn_") {
            if let Some(sql_uid) = Self::read_uid_from_main_sqlite(&config_dir) {
                uid = sql_uid;
            }
        }

        #[cfg(target_os = "windows")]
        {
            if let Some(sess) = Self::try_decrypt_windows_auth_dat(&config_dir, &raw_dat).await {
                if let Some(tok) = sess.get("token").and_then(|v| v.as_str()) {
                    files.insert(
                        "decrypted_token.txt".to_string(),
                        BASE64.encode(tok.as_bytes()),
                    );
                    if uid.starts_with("qoder_cn_") {
                        uid = Self::hash_uid("qoder_cn", tok.as_bytes());
                    }
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            match Self::try_decrypt_macos_auth_dat(&raw_dat) {
                Some(sess) => {
                    if let Some(tok) = sess.get("token").and_then(|v| v.as_str()) {
                        files.insert(
                            "decrypted_token.txt".to_string(),
                            BASE64.encode(tok.as_bytes()),
                        );
                        if uid.starts_with("qoder_cn_") {
                            uid = Self::hash_uid("qoder_cn", tok.as_bytes());
                        }
                    }
                }
                None => {
                    // macOS 上 auth.v1.dat 为 Chromium Safe Storage 加密，本项目未实现
                    // 解密，因此拿不到 decrypted_token（→ has_api_token = false，
                    // 无法查额/签到）。
                    //
                    // **但这不妨碍本地导入与切号**：LocalSnapshot 的 can_switch 无条件
                    // 为 true，apply_session 也只是原样写回 auth.v1.dat 字节。
                    // 因此这里不返回错误，而是继续走「仅快照」路径 —— 用户仍可通过
                    // 本地导入纳管该账号并一键切回它。
                    //
                    // 需要查额/签到时，再对该账号做一次在线授权补充 Token 即可
                    // （两轨凭据会自动合并：Token 提供 API 能力，快照提供切号能力）。
                    let _ = Self::macos_auth_is_encrypted_but_unsupported(&raw_dat);
                }
            }
        }

        Ok(CredentialEnvelope {
            tool_id: "qoder_cn".to_string(),
            uid,
            display_name,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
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
                message: "ERR_QODER_TOKEN_EMPTY".into(),
            });
        }

        let (token, uid_opt, email_opt, name_opt, machine_id_opt) = if trimmed.starts_with('{') {
            let val: Value = serde_json::from_str(trimmed).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_ADAPTER_JSON_INVALID|{e}"),
            })?;
            let tok = val
                .get("token")
                .or_else(|| val.get("accessToken"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_QODER_JSON_MISSING_TOKEN".into(),
                })?
                .to_string();
            let uid = val
                .get("userId")
                .or_else(|| val.get("uid"))
                .or_else(|| val.get("user_id"))
                .and_then(crate::adapter::common::json_uid_to_string);
            let email = val
                .get("email")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let name = val
                .get("name")
                .or_else(|| val.get("nickName"))
                .or_else(|| val.get("nickname"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let machine_id = val
                .get("machineId")
                .or_else(|| val.get("machine_id"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            (tok, uid, email, name, machine_id)
        } else {
            let clean = trimmed
                .strip_prefix("Bearer ")
                .unwrap_or(trimmed)
                .trim()
                .to_string();
            if clean.is_empty() {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_QODER_TOKEN_EMPTY".into(),
                });
            }
            (clean, None, None, None, None)
        };

        let uid = uid_opt.unwrap_or_else(|| Self::hash_uid("qoder_cn", token.as_bytes()));
        let mut extra = HashMap::new();
        if let Some(mid) = machine_id_opt {
            extra.insert("machine_id".to_string(), mid);
        }

        Ok(CredentialEnvelope {
            tool_id: "qoder_cn".to_string(),
            uid,
            display_name: name_opt,
            display_email: email_opt,
            payload: CredentialPayload::Token {
                access_token: token,
                refresh_token: None,
                expires_at: None,
                extra,
            },
        })
    }

    async fn inspect_quota(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let host = self.host_or_native();
        let (token, machine_id) = Self::extract_token_and_machine_id(cred, &*host)?;
        let headers = Self::build_headers(&token, machine_id.as_deref())?;
        let payload = self.fetch_campaigns(&headers).await?;
        Ok(Self::build_quota_snapshot(&payload))
    }

    async fn claim_daily(
        &self,
        cred: &CredentialEnvelope,
        precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        let host = self.host_or_native();
        let (token, machine_id) = Self::extract_token_and_machine_id(cred, &*host)?;
        let headers = Self::build_headers(&token, machine_id.as_deref())?;
        let payload = self.fetch_campaigns(&headers).await?;
        let has_campaigns = payload
            .get("campaigns")
            .and_then(|v| v.as_array())
            .is_some();
        if !has_campaigns {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "ERR_QODER_CAMPAIGN_LIST_INVALID".into(),
            });
        }
        let (claimable, claimed, _, _) = Self::analyze_campaigns(&payload);

        if claimable.is_empty() {
            let msg = if !claimed.is_empty() {
                "ERR_QODER_CLAIM_ALREADY_CLAIMED".to_string()
            } else {
                "ERR_QODER_CLAIM_NO_CAMPAIGN".to_string()
            };
            // 直接基于本次已拉取的最新活动列表构建快照，避免复用过时 precheck 或重复查额
            let refreshed = Some(Self::build_quota_snapshot(&payload));
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: msg,
                reward: None,
                updated_quota: refreshed,
            });
        }

        let mut total_gained = 0.0;
        let mut claimed_any = false;
        let mut saw_already_claimed = false;
        let mut skipped_invalid_cid = false;
        let mut skipped_missing_cid = false;
        let mut partial_failure_note: Option<String> = None;
        for (idx, campaign) in claimable.into_iter().enumerate() {
            let Some(cid) = campaign
                .get("campaignId")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                skipped_missing_cid = true;
                continue;
            };
            if !crate::adapter::common::is_valid_path_segment(cid) {
                skipped_invalid_cid = true;
                continue;
            }
            if idx > 0 {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            let url = format!("{}/sash/api/v1/me/campaigns/{cid}/claim", self.base_url);
            let resp = match self.http.post(&url).headers(headers.clone()).send().await {
                Ok(r) => r,
                Err(e) => {
                    let err = AdapterError::Unified {
                        code: UnifiedErrorCode::NetworkError,
                        message: format!("ERR_QODER_CLAIM_FAILED|{e}"),
                    };
                    if claimed_any || saw_already_claimed {
                        partial_failure_note =
                            Some("ERR_QODER_CLAIM_PARTIAL_REQUEST_FAILED".into());
                        break;
                    }
                    return Err(err);
                }
            };

            let status = resp.status();
            if !status.is_success() {
                if status.as_u16() == 400 || status.as_u16() == 409 {
                    let err_text = resp.text().await.unwrap_or_default();
                    if crate::adapter::common::is_idempotent_claimed_phrase(&err_text) {
                        saw_already_claimed = true;
                        continue;
                    }
                }
                let err = map_http_status(status, "ERR_QODER_CTX_CLAIM_CREDITS");
                if claimed_any || saw_already_claimed {
                    partial_failure_note =
                        Some(format!("ERR_QODER_CLAIM_PARTIAL_HTTP|{}", status.as_u16()));
                    break;
                }
                return Err(err);
            }

            let body: Value = match resp.json().await {
                Ok(b) => b,
                Err(e) => {
                    let err = AdapterError::Unified {
                        code: UnifiedErrorCode::NetworkError,
                        message: format!("ERR_QODER_CLAIM_PARSE_FAILED|{e}"),
                    };
                    if claimed_any || saw_already_claimed {
                        partial_failure_note = Some("ERR_QODER_CLAIM_PARTIAL_PARSE_FAILED".into());
                        break;
                    }
                    return Err(err);
                }
            };
            let data = body.get("data").filter(|v| v.is_object()).unwrap_or(&body);
            let status_str = data
                .get("status")
                .or_else(|| data.get("claimStatus"))
                .or_else(|| body.get("status"))
                .or_else(|| body.get("claimStatus"))
                .and_then(|v| v.as_str());
            let api_code = body.get("code").and_then(|v| v.as_i64());
            if let Some(c) = api_code {
                if let Some(err) =
                    crate::adapter::common::map_business_code(c, "ERR_QODER_CTX_CLAIM_CREDITS")
                {
                    if claimed_any || saw_already_claimed {
                        partial_failure_note =
                            Some(format!("ERR_QODER_CLAIM_PARTIAL_BUSINESS_CODE|{c}"));
                        break;
                    }
                    return Err(err);
                }
            }
            if status_str == Some("CLAIMED") || (status_str.is_none() && api_code == Some(0)) {
                claimed_any = true;
                if let Some(amt) = data
                    .pointer("/benefit/amount")
                    .or_else(|| campaign.pointer("/benefit/amount"))
                    .and_then(|v| v.as_f64())
                {
                    total_gained += amt;
                }
            } else if claimed_any || saw_already_claimed {
                partial_failure_note = Some("ERR_QODER_CLAIM_PARTIAL_MISSING_CONFIRMATION".into());
                break;
            } else {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::NetworkError,
                    message: "ERR_QODER_CLAIM_MISSING_CONFIRMATION".into(),
                });
            }
        }

        if (skipped_invalid_cid || skipped_missing_cid) && !claimed_any && !saw_already_claimed {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: if skipped_missing_cid {
                    "ERR_QODER_CAMPAIGN_MISSING_ID".into()
                } else {
                    "ERR_QODER_CAMPAIGN_INVALID_ID".into()
                },
            });
        }

        // 领取成功或确认已领但领后查额失败/返回 Unknown/Unsupported 时合成 Claimed；
        // 若领后查额返回 Available（多活动/新活动仍可领），必须保留 Available，不得隐藏剩余活动
        let confirmed_claimed = claimed_any || saw_already_claimed;
        let refreshed = Self::merge_post_claim_quota(
            self.inspect_quota(cred).await.ok(),
            precheck,
            confirmed_claimed,
        );
        let base_summary = if total_gained > 0.0 {
            format!("ERR_QODER_CLAIM_SUCCESS|{}", total_gained as i64)
        } else if claimed_any {
            "ERR_QODER_CLAIM_COMPLETED".into()
        } else {
            "ERR_QODER_CLAIM_ALREADY_CLAIMED_SHORT".into()
        };
        let reward_summary = match partial_failure_note {
            Some(note) => format!("{base_summary} ({note})"),
            None => base_summary,
        };
        Ok(ClaimResult {
            claimed: claimed_any,
            follow_up: crate::adapter::ClaimFollowUp::None,
            reward_summary,
            reward: None,
            updated_quota: refreshed,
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

    async fn fetch_account_profile(
        &self,
        cred: &CredentialEnvelope,
    ) -> Option<(Option<String>, Option<String>)> {
        let token = match &cred.payload {
            CredentialPayload::Token { access_token, .. } => access_token.trim().to_string(),
            CredentialPayload::LocalSnapshot { files } => files
                .get("decrypted_token.txt")
                .and_then(|b64| BASE64.decode(b64).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(|s| s.trim().to_string())
                .unwrap_or_default(),
            CredentialPayload::Cookies { .. } => return None,
        };
        if token.is_empty() {
            return None;
        }
        let resp = self
            .http
            .get(format!("{DEFAULT_BASE_URL}/api/v1/userinfo"))
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, "qoder/0.5.14")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let info: Value = resp.json().await.ok()?;
        let name = info
            .get("name")
            .or_else(|| info.get("username"))
            .or_else(|| info.get("user_name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let email = info
            .get("email")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        (name.is_some() || email.is_some()).then_some((name, email))
    }

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        let CredentialPayload::LocalSnapshot { files } = &cred.payload else {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::UnsupportedCapability,
                message: "ERR_QODER_SNAPSHOT_MISSING".into(),
            });
        };

        let dat_b64 = files
            .get(AUTH_DAT_FILE)
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_QODER_SNAPSHOT_MISSING_AUTH_DAT".into(),
            })?;
        let dat_bytes = BASE64.decode(dat_b64).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: format!("ERR_QODER_AUTH_DAT_DECODE_FAILED|{e}"),
        })?;

        let config_dir = host
            .client_config_dir("qoder_cn")
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
        std::fs::create_dir_all(&config_dir).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_QODER_CONFIG_DIR_CREATE_FAILED|{e}"),
        })?;

        let target = config_dir.join(AUTH_DAT_FILE);
        crate::adapter::write_private_file_atomic(&target, &dat_bytes)?;

        if let Some(status_b64) = files.get(APP_STATUS_SNAPSHOT_KEY) {
            if let (Ok(status_bytes), Some(dot_dir)) =
                (BASE64.decode(status_b64), Self::qoder_dot_dir())
            {
                let status_target = dot_dir.join(".qoder-app-status.json");
                let _ = crate::adapter::write_private_file_atomic(&status_target, &status_bytes);
            }
        } else if let Some(dot_dir) = Self::qoder_dot_dir() {
            let _ = std::fs::remove_file(dot_dir.join(".qoder-app-status.json"));
        }

        Ok(())
    }

    async fn backup_session(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<crate::adapter::SessionBackup, AdapterError> {
        let config_dir = host
            .client_config_dir("qoder_cn")
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
        let mut paths = vec![config_dir.join(AUTH_DAT_FILE)];
        if let Some(dot_dir) = Self::qoder_dot_dir() {
            paths.push(dot_dir.join(".qoder-app-status.json"));
        }
        crate::adapter::backup_files(&paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qoder_snapshot_claimed_stays_healthy_and_missing_campaigns_is_unknown() {
        let missing = serde_json::json!({});
        let snap_missing = QoderAdapter::build_quota_snapshot(&missing);
        assert_eq!(snap_missing.claim_status, ClaimStatus::Unknown);
        assert!(snap_missing.buckets.is_empty());

        let claimed_payload = serde_json::json!({
            "campaigns": [
                {
                    "campaignId": "c1",
                    "actionType": "CLAIM_BENEFIT",
                    "claimStatus": "CLAIMED",
                    "benefit": { "amount": 100.0 }
                }
            ]
        });
        let snap_claimed = QoderAdapter::build_quota_snapshot(&claimed_payload);
        assert_eq!(snap_claimed.claim_status, ClaimStatus::Claimed);
        assert_eq!(snap_claimed.buckets.len(), 1);
        assert_eq!(snap_claimed.buckets[0].remaining, 100.0);
        assert_eq!(snap_claimed.buckets[0].total, 100.0);
        assert_eq!(snap_claimed.buckets[0].label, "ERR_QODER_BUCKET_CLAIMED");

        // 非整百额度如实展示，不做 100 地板虚报
        let partial = serde_json::json!({
            "campaigns": [
                {
                    "campaignId": "c2",
                    "actionType": "CLAIM_BENEFIT",
                    "claimStatus": "CLAIMED",
                    "benefit": { "amount": 50.0 }
                }
            ]
        });
        let snap_partial = QoderAdapter::build_quota_snapshot(&partial);
        assert_eq!(snap_partial.buckets[0].remaining, 50.0);
        assert_eq!(snap_partial.buckets[0].total, 50.0);

        // amount 缺失不伪造额度桶
        let no_amount = serde_json::json!({
            "campaigns": [
                {
                    "campaignId": "c3",
                    "actionType": "CLAIM_BENEFIT",
                    "claimStatus": "CLAIMED"
                }
            ]
        });
        let snap_no_amount = QoderAdapter::build_quota_snapshot(&no_amount);
        assert_eq!(snap_no_amount.claim_status, ClaimStatus::Claimed);
        assert!(snap_no_amount.buckets.is_empty());
    }

    #[tokio::test]
    async fn qoder_numeric_uid_and_token_paste_capability() {
        let adapter = QoderAdapter::new();
        assert!(adapter
            .manifest()
            .capabilities
            .auth_methods
            .contains(&AuthMethod::TokenPaste));
        let env = adapter
            .parse_manual_token(r#"{"token":"qd-tok-123","userId":998877,"machineId":"mid-abc"}"#)
            .await
            .expect("numeric uid");
        assert_eq!(env.uid, "998877");
        if let CredentialPayload::Token { extra, .. } = &env.payload {
            assert_eq!(extra.get("machine_id").map(String::as_str), Some("mid-abc"));
        } else {
            panic!("expected Token payload");
        }
    }

    #[test]
    fn protocol_fixture_qoder_quota_matches_golden() {
        use crate::protocol_fixtures::{
            assert_protocol_golden, normalize_quota, pretty_json, read_protocol_json,
        };

        let payload = read_protocol_json("quota/upstream/qoder_cn.json");
        let snap = QoderAdapter::build_quota_snapshot(&payload);
        assert_protocol_golden(
            "quota/qoder_cn.golden.json",
            &pretty_json(&normalize_quota(&snap)),
        );
    }

    #[test]
    fn qoder_post_claim_quota_preserves_available_and_upgrades_unknown() {
        let pre = QuotaSnapshot {
            plan_name: Some("Pro".into()),
            claim_status: ClaimStatus::Available,
            buckets: vec![],
            fetched_at: "2026-11-18T00:00:00Z".into(),
        };

        // 领后查额仍返回 Available（多活动/新活动可领）：必须保留 Available
        let inspected_avail = QuotaSnapshot {
            plan_name: None,
            claim_status: ClaimStatus::Available,
            buckets: vec![],
            fetched_at: "2026-11-18T00:01:00Z".into(),
        };
        assert_eq!(
            QoderAdapter::merge_post_claim_quota(Some(inspected_avail), Some(&pre), true)
                .unwrap()
                .claim_status,
            ClaimStatus::Available
        );

        // 领后查额返回 Unknown / Unsupported 且已确认领取过：升格为 Claimed
        let inspected_unk = QuotaSnapshot {
            plan_name: None,
            claim_status: ClaimStatus::Unknown,
            buckets: vec![],
            fetched_at: "2026-11-18T00:01:00Z".into(),
        };
        assert_eq!(
            QoderAdapter::merge_post_claim_quota(Some(inspected_unk), Some(&pre), true)
                .unwrap()
                .claim_status,
            ClaimStatus::Claimed
        );

        // 领后查额失败（None）且已确认领取：合成 Claimed 快照并保留套餐名
        let synthetic = QoderAdapter::merge_post_claim_quota(None, Some(&pre), true).unwrap();
        assert_eq!(synthetic.claim_status, ClaimStatus::Claimed);
        assert_eq!(synthetic.plan_name.as_deref(), Some("Pro"));

        // 空可领活动列表 + 已领活动列表应产出 Claimed（不滞留 Available）
        let fresh_payload = serde_json::json!({
            "campaigns": [
                {
                    "campaignId": "c1",
                    "actionType": "CLAIM_BENEFIT",
                    "claimStatus": "CLAIMED",
                    "benefit": { "amount": 50 }
                }
            ]
        });
        let fresh_snap = QoderAdapter::build_quota_snapshot(&fresh_payload);
        assert_eq!(fresh_snap.claim_status, ClaimStatus::Claimed);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_auth_tests {
    use super::QoderAdapter;

    #[test]
    fn plaintext_auth_dat_still_parses() {
        let raw = br#"{"token":"plain-token-abc"}"#.to_vec();
        let parsed = QoderAdapter::try_decrypt_macos_auth_dat(&raw).expect("plaintext json");
        assert_eq!(
            parsed.get("token").and_then(|v| v.as_str()),
            Some("plain-token-abc")
        );
        assert!(!QoderAdapter::macos_auth_is_encrypted_but_unsupported(&raw));
    }

    #[test]
    fn v10_encrypted_payload_is_detected_as_unsupported() {
        // v10 前缀 + 非 JSON 的二进制密文（真实 Chromium Safe Storage 形态）
        let mut raw = b"v10".to_vec();
        raw.extend_from_slice(&[0x9f, 0x2a, 0x00, 0xff, 0x13, 0x88, 0x44, 0x01]);
        assert!(QoderAdapter::try_decrypt_macos_auth_dat(&raw).is_none());
        assert!(
            QoderAdapter::macos_auth_is_encrypted_but_unsupported(&raw),
            "v10 + 非 JSON 必须被识别为「加密但本平台不支持」"
        );
    }
}

#[cfg(test)]
mod capture_snapshot_tests {
    use super::QoderAdapter;
    use crate::adapter::AdapterError;
    use crate::domain::UnifiedErrorCode;

    /// 空 UID 必须在读取任何文件前就被拒绝（否则会把任意快照绑到空账号）。
    #[test]
    fn empty_expected_uid_is_rejected() {
        let host = crate::platform::NativePlatformHost;
        let adapter = QoderAdapter::new();
        let err = adapter
            .capture_session_snapshot(&host, "   ")
            .expect_err("空 UID 必须拒绝");
        match err {
            AdapterError::Unified { code, .. } => {
                assert_eq!(code, UnifiedErrorCode::InvalidCredential);
            }
        }
    }

    /// UID 不匹配时必须拒绝采集 —— 这是防止「把 A 的快照绑到 B 上」的核心保护。
    /// 用一个几乎不可能与本机真实账号相同的 UID 来触发该分支。
    #[test]
    fn mismatched_uid_is_rejected_before_writing() {
        let host = crate::platform::NativePlatformHost;
        let adapter = QoderAdapter::new();
        let result =
            adapter.capture_session_snapshot(&host, "00000000-0000-0000-0000-000000000000");
        // 本机未登录时返回 ClientNotFound；已登录时返回 InvalidCredential（不匹配）。
        // 两种情况都必须失败，绝不能成功。
        match result {
            Err(AdapterError::Unified { code, .. }) => {
                assert!(
                    matches!(
                        code,
                        UnifiedErrorCode::InvalidCredential | UnifiedErrorCode::ClientNotFound
                    ),
                    "不匹配的 UID 必须以凭据/客户端错误拒绝，实际 {code:?}"
                );
            }
            Ok(_) => panic!("不匹配的 UID 绝不能采集成功"),
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    mod local_import_regression_tests {
        use super::QoderAdapter;
        use crate::adapter::ToolAdapter;
        use crate::domain::{CredentialEnvelope, CredentialPayload};
        use crate::platform::{NativePlatformHost, PlatformHost};

        /// 回归：macOS 上 auth.v1.dat 为 v10 加密，但**不得阻断本地导入**。
        ///
        /// 历史缺陷：曾在此返回 UnsupportedCapability，导致本地导入彻底不可用。
        /// 实际上 LocalSnapshot 的 can_switch 无条件为 true，apply_session 也只做
        /// 原样写回字节，因此本地导入本应可用（只是无法查额/签到）。
        #[tokio::test]
        async fn encrypted_auth_dat_does_not_block_local_import() {
            let host = NativePlatformHost;
            let config_dir = match host.client_config_dir("qoder_cn") {
                Ok(d) => d,
                Err(_) => return, // CI 环境无客户端，跳过
            };
            if !config_dir.join("auth.v1.dat").is_file() {
                return; // 本机未安装/未登录 Qoder，跳过
            }

            let adapter = QoderAdapter::new();
            let env = adapter
                .import_from_local(&host)
                .await
                .expect("v10 加密不应阻断本地导入");

            // 必须产出 LocalSnapshot（而非报错），且携带 auth.v1.dat 原始字节
            match &env.payload {
                CredentialPayload::LocalSnapshot { files } => {
                    assert!(
                        files.contains_key("auth.v1.dat"),
                        "快照必须包含 auth.v1.dat 原始字节"
                    );
                }
                _ => panic!("本地导入应产出 LocalSnapshot"),
            }

            // 关键：LocalSnapshot 必须可切号（can_switch = true）
            let (can_switch, _has_token) = env.capability_flags();
            assert!(can_switch, "本地导入的账号必须支持切号");

            // uid 必须能解析出来（来自 main.sqlite 或 status 文件），不能是空
            assert!(!env.uid.trim().is_empty(), "本地导入必须解析出 uid");
            assert!(
                !CredentialEnvelope::is_fallback_uid(&env.uid) || env.uid.starts_with("qoder_cn_"),
                "uid 解析结果异常: {}",
                env.uid
            );
        }
    }

    #[tokio::test]
    async fn qoder_refresh_rotates_device_token_and_maps_401_vs_500() {
        use super::*;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let adapter = QoderAdapter::with_base_url(server.uri());

        let fresh_cred = CredentialEnvelope {
            tool_id: "qoder_cn".to_string(),
            uid: "qd-1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "dt-1".into(),
                refresh_token: Some("drt-1".into()),
                expires_at: Some(Utc::now().timestamp_millis() + 3_600_000),
                extra: HashMap::new(),
            },
        };
        assert!(adapter
            .refresh_credential(&fresh_cred)
            .await
            .expect("fresh skip")
            .is_none());

        let near_cred = CredentialEnvelope {
            tool_id: "qoder_cn".to_string(),
            uid: "qd-1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "dt-1".into(),
                refresh_token: Some("drt-1".into()),
                expires_at: Some(Utc::now().timestamp_millis() + 60_000),
                extra: HashMap::new(),
            },
        };

        let next_rfc3339 = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
        Mock::given(method("POST"))
            .and(path("/api/v1/deviceToken/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "device_token": "dt-2",
                "refresh_token": "drt-2",
                "expires_at": next_rfc3339
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let updated = adapter
            .refresh_credential(&near_cred)
            .await
            .expect("refresh ok")
            .expect("updated envelope");
        match &updated.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                ..
            } => {
                assert_eq!(access_token, "dt-2");
                assert_eq!(refresh_token.as_deref(), Some("drt-2"));
                assert!(expires_at.unwrap_or(0) > Utc::now().timestamp_millis() + 3_600_000);
            }
            _ => panic!("expected Token"),
        }

        Mock::given(method("POST"))
            .and(path("/api/v1/deviceToken/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "device_token": "dt-forced",
                "refresh_token": "drt-forced",
                "expires_in": 7200
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let forced = adapter
            .force_refresh_credential(&fresh_cred)
            .await
            .expect("force ok")
            .expect("forced envelope");
        match &forced.payload {
            CredentialPayload::Token { access_token, .. } => {
                assert_eq!(access_token, "dt-forced");
            }
            _ => panic!("expected Token"),
        }

        Mock::given(method("POST"))
            .and(path("/api/v1/deviceToken/refresh"))
            .respond_with(ResponseTemplate::new(401))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert!(matches!(
            adapter.refresh_credential(&near_cred).await,
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            })
        ));

        Mock::given(method("POST"))
            .and(path("/api/v1/deviceToken/refresh"))
            .respond_with(ResponseTemplate::new(500))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert!(matches!(
            adapter.refresh_credential(&near_cred).await,
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn force_refresh_updates_local_snapshot_tokens() {
        use super::*;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/deviceToken/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "new_snap_tok",
                "refresh_token": "new_snap_rt",
                "expires_in": 3600
            })))
            .mount(&server)
            .await;

        let adapter = QoderAdapter::with_base_url(server.uri());
        let mut files = std::collections::HashMap::new();
        files.insert(
            "decrypted_token.txt".to_string(),
            BASE64.encode(b"old_snap_tok"),
        );
        files.insert(
            "decrypted_refresh_token.txt".to_string(),
            BASE64.encode(b"old_snap_rt"),
        );
        let cred = CredentialEnvelope {
            tool_id: "qoder_cn".into(),
            uid: "u_snap".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };

        let refreshed = adapter
            .force_refresh_credential(&cred)
            .await
            .expect("refresh ok")
            .expect("should return updated envelope");
        match refreshed.payload {
            CredentialPayload::LocalSnapshot { files } => {
                assert_eq!(
                    BASE64
                        .decode(files.get("decrypted_token.txt").unwrap())
                        .unwrap(),
                    b"new_snap_tok"
                );
                assert_eq!(
                    BASE64
                        .decode(files.get("decrypted_refresh_token.txt").unwrap())
                        .unwrap(),
                    b"new_snap_rt"
                );
                assert!(files.contains_key("decrypted_expires_at.txt"));
            }
            _ => panic!("expected LocalSnapshot"),
        }
    }

    #[tokio::test]
    async fn local_snapshot_near_expiry_rotates_via_non_forced_refresh() {
        use super::*;
        use crate::adapter::ToolAdapter;
        use crate::domain::{CredentialEnvelope, CredentialPayload};
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/v1/deviceToken/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "rotated_tok",
                "refresh_token": "rotated_rt",
                "expires_in": 7200
            })))
            .mount(&server)
            .await;

        let adapter = QoderAdapter::with_base_url(server.uri());
        let mut files = std::collections::HashMap::new();
        files.insert("decrypted_token.txt".to_string(), BASE64.encode(b"old_tok"));
        files.insert(
            "decrypted_refresh_token.txt".to_string(),
            BASE64.encode(b"old_rt"),
        );
        let near_exp = Utc::now().timestamp_millis() + 60_000;
        files.insert(
            "decrypted_expires_at.txt".to_string(),
            BASE64.encode(near_exp.to_string().as_bytes()),
        );
        let cred = CredentialEnvelope {
            tool_id: "qoder_cn".into(),
            uid: "u_snap_exp".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };

        let refreshed = adapter
            .refresh_credential(&cred)
            .await
            .expect("refresh ok")
            .expect("near-expiry snapshot must proactively refresh");
        match refreshed.payload {
            CredentialPayload::LocalSnapshot { files } => {
                assert_eq!(
                    BASE64
                        .decode(files.get("decrypted_token.txt").unwrap())
                        .unwrap(),
                    b"rotated_tok"
                );
            }
            _ => panic!("expected LocalSnapshot"),
        }
    }

    #[test]
    fn parse_token_expiry_ms_treats_large_seconds_ttl_as_seconds() {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let ttl_secs = 86_400_i64 * 90;
        let parsed = QoderAdapter::parse_token_expiry_ms(&serde_json::json!({
            "expires_in": ttl_secs
        }))
        .expect("expires_in parsed");
        assert!(
            parsed >= now_ms + (ttl_secs - 60) * 1000,
            "90-day TTL in seconds must not be misread as ms: parsed={parsed} now_ms={now_ms}"
        );
    }
}
