use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use async_trait::async_trait;
use base64::{
    engine::general_purpose::{STANDARD as BASE64, URL_SAFE_NO_PAD as BASE64_URL},
    Engine as _,
};
use chrono::{DateTime, SecondsFormat, Utc};
use rand::RngCore;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256, Sha512};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::adapter::common::{map_http_status, shared_http_client};
use crate::adapter::{
    AdapterCapabilities, AdapterError, AdapterManifest, ClaimResult, ToolAdapter,
};
use crate::domain::{
    AuthMethod, ClaimStatus, CredentialEnvelope, CredentialPayload, QuotaBucket, QuotaSnapshot,
    UnifiedErrorCode,
};
use crate::platform::PlatformHost;

const STORAGE_JSON: &str = "storage.json";
const STATE_VSCDB: &str = "state.vscdb";
const SNAPSHOT_AUTH_KEY: &str = "icube_auth_entries.json";
const SNAPSHOT_VSCDB_KEY: &str = "icube_vscdb_entries.json";
const SNAPSHOT_SERVERDATA_KEY: &str = "icube_serverdata_entries.json";
const DECRYPTED_TOKEN_FILE: &str = "decrypted_token.txt";
const DECRYPTED_REFRESH_TOKEN_FILE: &str = "decrypted_refresh_token.txt";
/// 账号级设备身份（多设备方案）：随账号快照加密保存，用于按账号而非整机签发签到设备头
const DEVICE_SNAPSHOT_KEY: &str = "trae_device.json";
const PRIMARY_AUTH_KEY: &str = "iCubeAuthInfo://icube.cloudide";
const USERTAG_KEY: &str = "iCubeAuthInfo://usertag";
const DEVICE_CRED_PREFIX: &str = "iCubeAuthInfo://icube-dc:";
const SERVER_DATA_PREFIX: &str = "iCubeServerData://";
const DEFAULT_TRAE_APP_VERSION: &str = "3.4.22";
const CLAIM_CODE_DEVICE_ALREADY_CHECKED_IN: i64 = 9095;
const REFRESH_SKEW_SECS: i64 = 10 * 60;
const TRAE_CN_CLIENT_ID: &str = "ono9krqynydwx5";
const TRAE_GLOBAL_CLIENT_ID: &str = "7f00001";

struct TraeDeviceHeaders {
    device_id: String,
    device_brand: Option<String>,
    device_type: String,
    os_version: Option<String>,
    app_version: String,
}

/// 网关对话（`/api/agent/v3/llm_utils_chat`）所需的账号级身份信息。
pub struct TraeChatIdentity {
    pub device_id: String,
    pub uid: String,
    pub device_type: String,
    pub os_version: String,
    pub device_brand: Option<String>,
}

impl TraeDeviceHeaders {
    /// 与 Trae CN 客户端 `ob()` 完全对齐的设备请求头。
    /// 服务端签到下单强依赖 `x-device-id`，缺失时返回业务码 9004。
    fn apply(&self, headers: &mut HeaderMap) {
        Self::insert(headers, "x-device-id", Some(self.device_id.as_str()));
        Self::insert(headers, "x-device-brand", self.device_brand.as_deref());
        Self::insert(headers, "x-device-type", Some(self.device_type.as_str()));
        Self::insert(headers, "x-os-version", self.os_version.as_deref());
        Self::insert(headers, "x-app-version", Some(self.app_version.as_str()));
    }

    fn insert(headers: &mut HeaderMap, name: &'static str, value: Option<&str>) {
        let Some(value) = value.and_then(TraeAdapter::sanitize_header_value) else {
            return;
        };
        if let Ok(header_value) = HeaderValue::from_str(&value) {
            headers.insert(HeaderName::from_static(name), header_value);
        }
    }
}

/// 账号级设备身份的持久化形态（存入快照 `trae_device.json`，随凭据 AES-GCM 加密）
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct TraeDeviceIdentity {
    device_id: String,
    #[serde(default)]
    device_brand: Option<String>,
    #[serde(default)]
    device_type: Option<String>,
    #[serde(default)]
    os_version: Option<String>,
    #[serde(default)]
    app_version: Option<String>,
}

impl TraeDeviceIdentity {
    fn to_headers(&self) -> Option<TraeDeviceHeaders> {
        let device_id = self.device_id.trim();
        if device_id.is_empty() {
            return None;
        }
        Some(TraeDeviceHeaders {
            device_id: device_id.to_string(),
            device_brand: self.device_brand.clone(),
            device_type: self
                .device_type
                .clone()
                .unwrap_or_else(|| TraeAdapter::device_type_tag().to_string()),
            os_version: self.os_version.clone(),
            app_version: self
                .app_version
                .clone()
                .unwrap_or_else(|| DEFAULT_TRAE_APP_VERSION.to_string()),
        })
    }
}

pub struct TraeOAuthFlow {
    pub auth_url: String,
    pub device_id: String,
    pub machine_id: String,
    pub callback_port: u16,
}

pub struct TraeAdapter {
    is_cn: bool,
    manifest: AdapterManifest,
    http: reqwest::Client,
    host: Option<Arc<dyn PlatformHost>>,
    device_cache: OnceLock<Option<Arc<TraeDeviceHeaders>>>,
    #[cfg(test)]
    api_base_override: Option<String>,
}

impl TraeAdapter {
    fn new_inner(is_cn: bool, host: Option<Arc<dyn PlatformHost>>) -> Self {
        let (id, name) = if is_cn {
            ("trae_cn".to_string(), "Trae CN".to_string())
        } else {
            ("trae".to_string(), "Trae".to_string())
        };
        let http = shared_http_client().clone();

        Self {
            is_cn,
            manifest: AdapterManifest {
                id,
                name,
                version: "0.1.0".to_string(),
                is_builtin: true,
                capabilities: AdapterCapabilities {
                    auth_methods: vec![
                        AuthMethod::LocalImport,
                        AuthMethod::WebviewOauth,
                        AuthMethod::TokenPaste,
                    ],
                    supports_quota_query: true,
                    supports_daily_claim: is_cn,
                    supports_client_switch: true,
                    claim_requires_client_switch: false,
                    supports_multi_instance: false,
                },
            },
            http,
            host,
            device_cache: OnceLock::new(),
            #[cfg(test)]
            api_base_override: None,
        }
    }

    pub fn new(is_cn: bool) -> Self {
        Self::new_inner(is_cn, None)
    }

    pub fn with_host(is_cn: bool, host: Arc<dyn PlatformHost>) -> Self {
        Self::new_inner(is_cn, Some(host))
    }

    #[cfg(test)]
    pub(crate) fn with_api_base(is_cn: bool, base: impl Into<String>) -> Self {
        let mut adapter = Self::new_inner(is_cn, None);
        adapter.api_base_override = Some(base.into().trim_end_matches('/').to_string());
        adapter
    }

    fn tool_id(&self) -> &str {
        if self.is_cn {
            "trae_cn"
        } else {
            "trae"
        }
    }

    fn sanitize_header_value(raw: &str) -> Option<String> {
        let cleaned: String = raw
            .chars()
            .filter(|c| c.is_ascii() && !c.is_ascii_control())
            .collect();
        let trimmed = cleaned.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    }

    /// 从 storage.json 的 `iCubeAuthInfo://icube-dc:<deviceId>` 键名解析本机设备 ID
    fn device_id_from_storage(storage_path: &Path) -> Option<String> {
        let raw = std::fs::read(storage_path).ok()?;
        let value: Value = serde_json::from_slice(&raw).ok()?;
        value
            .as_object()?
            .keys()
            .find_map(|key| key.strip_prefix(DEVICE_CRED_PREFIX))
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    }

    /// 兜底：aha 设备注册信息（`<app>/aha/TinyStorage`，与客户端同为 tc 加密）
    fn device_id_from_aha(config_dir: &Path) -> Option<String> {
        let app_dir = config_dir.parent()?.parent()?;
        let raw = std::fs::read_to_string(app_dir.join("aha").join("TinyStorage")).ok()?;
        let value: Value = serde_json::from_str(&raw).ok()?;
        let encoded = value
            .get("tiny_storage_data")?
            .get("aha.device.device_id")?
            .as_str()?;
        let decoded = Self::decrypt_tc_string(encoded)?;
        decoded
            .get("device_id_str")
            .or_else(|| decoded.get("device_id"))
            .and_then(crate::adapter::common::json_uid_to_string)
            .filter(|id| id != "0" && !id.trim().is_empty())
    }

    fn device_type_tag() -> &'static str {
        if cfg!(target_os = "macos") {
            "mac"
        } else if cfg!(target_os = "windows") {
            "win"
        } else {
            "linux"
        }
    }

    fn detect_device_brand() -> Option<String> {
        static CACHE: OnceLock<Option<String>> = OnceLock::new();
        CACHE
            .get_or_init(Self::detect_device_brand_uncached)
            .clone()
    }

    #[cfg(target_os = "macos")]
    fn detect_device_brand_uncached() -> Option<String> {
        let output = std::process::Command::new("sysctl")
            .args(["-n", "hw.model"])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Self::sanitize_header_value(&String::from_utf8_lossy(&output.stdout))
    }

    #[cfg(target_os = "windows")]
    fn detect_device_brand_uncached() -> Option<String> {
        // 与 macOS 的 `hw.model` 对应：取 OEM 厂商名（LENOVO / Dell Inc. 等）。
        // 只读注册表，不 spawn 子进程，避免在 GPU 指纹链路里引入控制台闪烁。
        use winreg::enums::HKEY_LOCAL_MACHINE;
        use winreg::RegKey;
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let bios = hklm.open_subkey(r"HARDWARE\DESCRIPTION\System\BIOS").ok()?;
        let brand: String = bios.get_value("SystemManufacturer").ok()?;
        Self::sanitize_header_value(&brand)
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fn detect_device_brand_uncached() -> Option<String> {
        None
    }

    fn detect_os_version() -> Option<String> {
        static CACHE: OnceLock<Option<String>> = OnceLock::new();
        CACHE.get_or_init(Self::detect_os_version_uncached).clone()
    }

    #[cfg(target_os = "macos")]
    fn detect_os_version_uncached() -> Option<String> {
        let output = std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let version = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if version.is_empty() {
            return None;
        }
        Some(format!("macOS {version}"))
    }

    #[cfg(target_os = "windows")]
    fn detect_os_version_uncached() -> Option<String> {
        // 只取 ASCII 字段拼装（`DisplayVersion` = 23H2，`CurrentBuildNumber` = 22631）。
        // `ProductName` 在中文系统是本地化文本（"Windows 11 专业版"），直接塞进
        // HTTP header 会因非 ASCII 被上游判成畸形请求，故不用。
        use winreg::enums::HKEY_LOCAL_MACHINE;
        use winreg::RegKey;
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let current = hklm
            .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
            .ok()?;
        let display: String = current.get_value("DisplayVersion").unwrap_or_default();
        let build: String = current.get_value("CurrentBuildNumber").unwrap_or_default();
        if display.trim().is_empty() && build.trim().is_empty() {
            return None;
        }
        let mut parts = vec!["Windows".to_string()];
        if !display.trim().is_empty() {
            parts.push(display.trim().to_string());
        }
        if !build.trim().is_empty() {
            parts.push(build.trim().to_string());
        }
        Self::sanitize_header_value(&parts.join(" "))
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    fn detect_os_version_uncached() -> Option<String> {
        None
    }

    /// 从指定 `User/globalStorage` 目录解析设备 ID：优先解密 `aha/TinyStorage`，回退读取 `storage.json`。
    pub(crate) fn read_device_id_from_config_dir(config_dir: &Path) -> Option<String> {
        Self::device_id_from_aha(config_dir)
            .or_else(|| Self::device_id_from_storage(&config_dir.join(STORAGE_JSON)))
    }

    fn resolve_device_headers(&self) -> Option<TraeDeviceHeaders> {
        let host = self.host.as_ref()?;
        let config_dir = host.client_config_dir(self.tool_id()).ok()?;
        let device_id = Self::read_device_id_from_config_dir(&config_dir)?;
        Some(TraeDeviceHeaders {
            device_id,
            device_brand: Self::detect_device_brand(),
            device_type: Self::device_type_tag().to_string(),
            os_version: Self::detect_os_version(),
            app_version: DEFAULT_TRAE_APP_VERSION.to_string(),
        })
    }

    /// 仅缓存成功解析的结果：若本机尚无 Trae 设备标识，后续登录后可重新探测
    fn device_headers(&self) -> Option<Arc<TraeDeviceHeaders>> {
        if let Some(cached) = self.device_cache.get() {
            return cached.clone();
        }
        let resolved = Arc::new(self.resolve_device_headers()?);
        let _ = self.device_cache.set(Some(Arc::clone(&resolved)));
        Some(resolved)
    }

    /// 从账号快照或 OAuth extra 里取该账号自己的设备身份（多设备方案核心）。
    /// 没有则返回 None，调用方回退到本机整机设备头（保持旧行为）。
    fn device_from_cred(&self, cred: &CredentialEnvelope) -> Option<Arc<TraeDeviceHeaders>> {
        match &cred.payload {
            CredentialPayload::LocalSnapshot { files } => {
                let b64 = files.get(DEVICE_SNAPSHOT_KEY)?;
                let bytes = BASE64.decode(b64).ok()?;
                let identity: TraeDeviceIdentity = serde_json::from_slice(&bytes).ok()?;
                identity.to_headers().map(Arc::new)
            }
            CredentialPayload::Token { extra, .. } => {
                let device_id = extra
                    .get("device_id")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())?;
                let identity = TraeDeviceIdentity {
                    device_id: device_id.to_string(),
                    device_brand: extra
                        .get("device_brand")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                    device_type: extra
                        .get("device_type")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                    os_version: extra
                        .get("os_version")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                    app_version: extra
                        .get("app_version")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty()),
                };
                identity.to_headers().map(Arc::new)
            }
            _ => None,
        }
    }

    /// 供网关 `send_trae_stream` 使用的对话身份：设备 id、uid、app 版本与平台指纹。
    /// 从账号快照 `trae_device.json` 或 OAuth Token `extra` 取设备字段，从 Cloud-IDE-JWT
    /// 的 `data.id` 取 uid。任缺失则由调用方回退到本机平台默认值。
    pub fn chat_request_identity(cred: &CredentialEnvelope, token: &str) -> TraeChatIdentity {
        let default_os = Self::detect_os_version().unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                "macOS".to_string()
            } else if cfg!(target_os = "windows") {
                "Windows 10".to_string()
            } else {
                "Linux".to_string()
            }
        });
        let mut id = TraeChatIdentity {
            device_id: String::new(),
            uid: String::new(),
            device_type: Self::device_type_tag().to_string(),
            os_version: default_os,
            device_brand: Self::detect_device_brand(),
        };
        match &cred.payload {
            CredentialPayload::LocalSnapshot { files } => {
                if let Some(b64) = files.get(DEVICE_SNAPSHOT_KEY) {
                    if let Ok(bytes) = BASE64.decode(b64) {
                        if let Ok(identity) = serde_json::from_slice::<TraeDeviceIdentity>(&bytes) {
                            id.device_id = identity.device_id.clone();
                            if let Some(v) = identity
                                .device_type
                                .as_deref()
                                .and_then(Self::sanitize_header_value)
                            {
                                id.device_type = v;
                            }
                            if let Some(v) = identity
                                .os_version
                                .as_deref()
                                .and_then(Self::sanitize_header_value)
                            {
                                id.os_version = v;
                            }
                            if let Some(v) = identity
                                .device_brand
                                .as_deref()
                                .and_then(Self::sanitize_header_value)
                            {
                                id.device_brand = Some(v);
                            }
                        }
                    }
                }
            }
            CredentialPayload::Token { extra, .. } => {
                if let Some(did) = extra
                    .get("device_id")
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    id.device_id = did.to_string();
                }
                if let Some(v) = extra
                    .get("device_type")
                    .map(String::as_str)
                    .and_then(Self::sanitize_header_value)
                {
                    id.device_type = v;
                }
                if let Some(v) = extra
                    .get("os_version")
                    .map(String::as_str)
                    .and_then(Self::sanitize_header_value)
                {
                    id.os_version = v;
                }
                if let Some(v) = extra
                    .get("device_brand")
                    .map(String::as_str)
                    .and_then(Self::sanitize_header_value)
                {
                    id.device_brand = Some(v);
                }
            }
            _ => {}
        }
        if let Some(claims) = Self::extract_jwt_claims(token) {
            if let Some(uid) = claims
                .pointer("/data/id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| claims.get("id").and_then(Value::as_str).map(str::to_string))
            {
                id.uid = uid;
            }
        }
        id
    }

    fn extract_jwt_claims(token: &str) -> Option<Value> {
        let mut parts = token.split('.');
        let _header = parts.next()?;
        let payload_b64 = parts.next()?;
        let bytes = BASE64_URL.decode(payload_b64).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn hash_fallback_uid(prefix: &str, raw: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        let hex_digest = hex::encode(hasher.finalize());
        format!("{prefix}_{}", &hex_digest[..12])
    }

    fn tc_mask_a(is_private: bool) -> [u8; 64] {
        const OPE: [u8; 64] = [
            82, 9, 106, 213, 48, 54, 165, 56, 191, 64, 163, 158, 129, 243, 215, 251, 124, 227, 57,
            130, 155, 47, 255, 135, 52, 142, 67, 68, 196, 222, 233, 203, 84, 123, 148, 50, 166,
            194, 35, 61, 238, 76, 149, 11, 66, 250, 195, 78, 8, 46, 161, 102, 40, 217, 36, 178,
            118, 91, 162, 73, 109, 139, 209, 37,
        ];
        const APE: [u8; 64] = [
            31, 221, 168, 51, 136, 7, 199, 49, 177, 18, 16, 89, 39, 128, 236, 95, 96, 81, 127, 169,
            25, 181, 74, 13, 45, 229, 122, 159, 147, 201, 156, 239, 160, 224, 59, 77, 174, 42, 245,
            176, 200, 235, 187, 60, 131, 83, 153, 97, 23, 43, 4, 126, 186, 119, 214, 38, 225, 105,
            20, 99, 85, 33, 12, 125,
        ];
        const RPE: [u8; 64] = [
            191, 192, 216, 250, 122, 246, 220, 97, 31, 254, 98, 27, 8, 72, 71, 176, 135, 99, 96,
            18, 127, 101, 203, 104, 211, 102, 191, 125, 37, 72, 150, 156, 51, 229, 121, 35, 17,
            153, 141, 177, 110, 131, 150, 128, 172, 255, 254, 6, 18, 140, 55, 62, 236, 249, 135,
            64, 135, 12, 117, 4, 89, 149, 168, 209,
        ];
        const NPE: [u8; 64] = [
            246, 204, 26, 232, 232, 70, 129, 109, 223, 146, 169, 242, 23, 241, 105, 145, 50, 196,
            165, 42, 254, 120, 3, 54, 244, 207, 209, 85, 53, 6, 138, 106, 175, 148, 31, 204, 186,
            186, 165, 182, 87, 142, 49, 10, 39, 110, 26, 154, 86, 56, 173, 125, 18, 64, 198, 225,
            99, 99, 83, 82, 191, 134, 76, 170,
        ];
        let mut out = [0u8; 64];
        if is_private {
            for i in 0..64 {
                out[i] = RPE[i] ^ NPE[i];
            }
        } else {
            for i in 0..64 {
                out[i] = OPE[i] ^ APE[i];
            }
        }
        out
    }

    fn decrypt_tc_string(b64_str: &str) -> Option<Value> {
        let raw = BASE64.decode(b64_str.trim()).ok()?;
        if raw.len() <= 6 + 32 + 64 {
            return None;
        }
        let is_private = if raw[0] == 18
            && raw[1] == 57
            && raw[2] == 32
            && raw[3] == 32
            && raw[4] == 2
            && raw[5] == 3
        {
            true
        } else if raw[0] == 116
            && raw[1] == 99
            && raw[2] == 5
            && raw[3] == 16
            && raw[4] == 0
            && raw[5] == 0
        {
            false
        } else {
            return None;
        };

        let seed = &raw[6..38];
        let ct = &raw[38..];
        if ct.is_empty() || ct.len() % 16 != 0 {
            return None;
        }

        let o = Sha512::digest(seed);
        let a = Self::tc_mask_a(is_private);
        let mut hasher = Sha512::new();
        hasher.update(o);
        hasher.update(a);
        let c = hasher.finalize();

        let aes_key = &c[0..16];
        let iv = &c[16..32];
        let cipher = Aes128::new_from_slice(aes_key).ok()?;

        let mut dec = Vec::with_capacity(ct.len());
        let mut prev = iv;
        for chunk in ct.as_chunks::<16>().0 {
            let mut block = [0u8; 16];
            block.copy_from_slice(chunk);
            cipher.decrypt_block(GenericArray::from_mut_slice(&mut block));
            for i in 0..16 {
                block[i] ^= prev[i];
            }
            dec.extend_from_slice(&block);
            prev = chunk;
        }

        let pad = *dec.last()? as usize;
        if pad == 0 || pad > 16 || dec.len() < pad {
            return None;
        }
        if !dec[dec.len() - pad..].iter().all(|&b| b as usize == pad) {
            return None;
        }
        dec.truncate(dec.len() - pad);
        if dec.len() <= 64 {
            return None;
        }

        let expected_hash = &dec[0..64];
        let body = &dec[64..];
        if Sha512::digest(body).as_slice() != expected_hash {
            return None;
        }
        serde_json::from_slice::<Value>(body).ok()
    }

    fn encrypt_tc_string(plaintext: &str) -> Option<String> {
        let mut seed = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut seed);

        let o = Sha512::digest(seed);
        let a = Self::tc_mask_a(false);
        let mut hasher = Sha512::new();
        hasher.update(o);
        hasher.update(a);
        let c = hasher.finalize();

        let aes_key = &c[0..16];
        let iv = &c[16..32];
        let cipher = Aes128::new_from_slice(aes_key).ok()?;

        let body = plaintext.as_bytes();
        let digest = Sha512::digest(body);
        let mut plain = Vec::with_capacity(64 + body.len() + 16);
        plain.extend_from_slice(&digest);
        plain.extend_from_slice(body);
        let pad = 16 - (plain.len() % 16);
        plain.resize(plain.len() + pad, pad as u8);

        let mut out = Vec::with_capacity(6 + 32 + plain.len());
        out.extend_from_slice(&[116, 99, 5, 16, 0, 0]);
        out.extend_from_slice(&seed);

        let mut prev = [0u8; 16];
        prev.copy_from_slice(iv);
        for chunk in plain.as_chunks::<16>().0 {
            let mut block = [0u8; 16];
            for i in 0..16 {
                block[i] = chunk[i] ^ prev[i];
            }
            cipher.encrypt_block(GenericArray::from_mut_slice(&mut block));
            out.extend_from_slice(&block);
            prev = block;
        }

        Some(BASE64.encode(out))
    }

    fn parse_auth_entries_from_storage(
        storage_val: &Value,
    ) -> Result<Map<String, Value>, AdapterError> {
        let obj = storage_val
            .as_object()
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_TRAE_STORAGE_ROOT_NOT_OBJECT".into(),
            })?;

        let mut auth_entries = Map::new();
        for (k, v) in obj {
            if k.starts_with("iCubeAuthInfo://") {
                auth_entries.insert(k.clone(), v.clone());
            }
        }

        let has_login_entry = auth_entries
            .keys()
            .any(|k| !k.starts_with(DEVICE_CRED_PREFIX) && k.as_str() != USERTAG_KEY);
        if auth_entries.is_empty() || !has_login_entry {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: "ERR_TRAE_CLIENT_NOT_LOGGED_IN".into(),
            });
        }

        Ok(auth_entries)
    }

    fn extract_identity_from_json(
        tool_id: &str,
        parsed: &Value,
        raw_for_hash: &str,
    ) -> (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) {
        let uid = parsed
            .get("userId")
            .or_else(|| parsed.get("uid"))
            .or_else(|| parsed.pointer("/account/uid"))
            .and_then(crate::adapter::common::json_uid_to_string)
            .unwrap_or_else(|| Self::hash_fallback_uid(tool_id, raw_for_hash));
        let email = parsed
            .get("email")
            .or_else(|| parsed.pointer("/account/email"))
            .or_else(|| parsed.pointer("/account/nonPlainTextMobile"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let name = parsed
            .pointer("/account/username")
            .or_else(|| parsed.pointer("/account/nickname"))
            .or_else(|| parsed.get("nickName"))
            .or_else(|| parsed.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let token = parsed
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let refresh_token = parsed
            .get("refreshToken")
            .or_else(|| parsed.get("refresh_token"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        (uid, name, email, token, refresh_token)
    }

    fn extract_identity_from_auth_entries(
        tool_id: &str,
        entries: &Map<String, Value>,
    ) -> (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    ) {
        let primary = entries.get(PRIMARY_AUTH_KEY).or_else(|| {
            entries
                .iter()
                .find(|(k, _)| !k.starts_with(DEVICE_CRED_PREFIX) && k.as_str() != USERTAG_KEY)
                .map(|(_, v)| v)
        });

        if let Some(val) = primary {
            if let Some(raw_str) = val.as_str() {
                if raw_str.trim_start().starts_with('{') {
                    if let Ok(parsed) = serde_json::from_str::<Value>(raw_str) {
                        return Self::extract_identity_from_json(tool_id, &parsed, raw_str);
                    }
                } else if let Some(parsed) = Self::decrypt_tc_string(raw_str) {
                    return Self::extract_identity_from_json(tool_id, &parsed, raw_str);
                }
                // 无法解密时生成稳定指纹 UID 用于防重复绑定，原样保留密文用于冷切换
                return (
                    Self::hash_fallback_uid(tool_id, raw_str),
                    None,
                    None,
                    None,
                    None,
                );
            }
        }

        let serialized = serde_json::to_string(entries).unwrap_or_default();
        (
            Self::hash_fallback_uid(tool_id, &serialized),
            None,
            None,
            None,
            None,
        )
    }

    fn read_vscdb_auth_entries(vscdb_path: &std::path::Path) -> Option<Map<String, Value>> {
        let conn = rusqlite::Connection::open_with_flags(
            vscdb_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .ok()?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(2000));
        let mut stmt = conn
            .prepare("SELECT key, value FROM ItemTable WHERE key LIKE 'iCubeAuthInfo://%'")
            .ok()?;
        let mut rows = stmt.query([]).ok()?;
        let mut entries = Map::new();
        while let Ok(Some(row)) = rows.next() {
            let Ok(key) = row.get::<_, String>(0) else {
                continue;
            };
            let Ok(val_ref) = row.get_ref(1) else {
                continue;
            };
            let val_str = match val_ref {
                rusqlite::types::ValueRef::Text(b) | rusqlite::types::ValueRef::Blob(b) => {
                    String::from_utf8_lossy(b).to_string()
                }
                _ => continue,
            };
            entries.insert(key, Value::String(val_str));
        }
        if entries.is_empty() {
            None
        } else {
            Some(entries)
        }
    }

    fn apply_vscdb_auth_entries(
        vscdb_path: &std::path::Path,
        entries: &Map<String, Value>,
    ) -> Result<(), AdapterError> {
        if !vscdb_path.is_file() {
            return Ok(());
        }
        let mut conn =
            rusqlite::Connection::open(vscdb_path).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_TRAE_VSCDB_OPEN_FAILED|{e}"),
            })?;
        let _ = conn.busy_timeout(Duration::from_millis(5000));
        let tx = conn.transaction().map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_TRAE_VSCDB_TX_BEGIN_FAILED|{e}"),
        })?;
        tx.execute(
            "DELETE FROM ItemTable WHERE key LIKE 'iCubeAuthInfo://%' \
             AND key NOT LIKE 'iCubeAuthInfo://icube-dc:%' \
             AND key != 'iCubeAuthInfo://usertag'",
            [],
        )
        .map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_TRAE_VSCDB_CLEAR_OLD_AUTH_FAILED|{e}"),
        })?;
        for (k, v) in entries {
            if k.starts_with(DEVICE_CRED_PREFIX) {
                continue;
            }
            let val_str = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let sql = if k.as_str() == USERTAG_KEY {
                "INSERT OR IGNORE INTO ItemTable (key, value) VALUES (?1, ?2)"
            } else {
                "INSERT OR REPLACE INTO ItemTable (key, value) VALUES (?1, ?2)"
            };
            tx.execute(sql, rusqlite::params![k, val_str])
                .map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: format!("ERR_TRAE_VSCDB_WRITE_AUTH_FAILED|{e}"),
                })?;
        }
        tx.commit().map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_TRAE_VSCDB_TX_COMMIT_FAILED|{e}"),
        })?;
        Ok(())
    }

    fn base_api_url(&self) -> &str {
        #[cfg(test)]
        if let Some(ref ovr) = self.api_base_override {
            return ovr.as_str();
        }
        if self.is_cn {
            "https://api.trae.cn"
        } else {
            "https://api.trae.ai"
        }
    }

    fn build_api_headers(
        &self,
        token: &str,
        device: Option<Arc<TraeDeviceHeaders>>,
    ) -> Result<HeaderMap, AdapterError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let auth_val = HeaderValue::from_str(&format!("Cloud-IDE-JWT {token}")).map_err(|_| {
            AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_TRAE_TOKEN_INVALID_CHARS".into(),
            }
        })?;
        headers.insert(AUTHORIZATION, auth_val);
        if self.is_cn {
            headers.insert("X-User-Region", HeaderValue::from_static("CN"));
        }
        // 优先用账号自带设备身份（多设备），否则回退本机整机设备
        if let Some(device) = device.or_else(|| self.device_headers()) {
            device.apply(&mut headers);
        }
        Ok(headers)
    }

    fn extract_token_from_cred(&self, cred: &CredentialEnvelope) -> (Option<String>, bool) {
        let mut token_opt: Option<String> = None;
        let mut is_encrypted_local = false;

        match &cred.payload {
            CredentialPayload::Token { access_token, .. } => {
                token_opt = Some(access_token.clone());
            }
            CredentialPayload::LocalSnapshot { files } => {
                // 优先读取经 OAuth/续期/回吸写入的 decrypted_token.txt，
                // 避免旧的桌面端快照 icube_auth_entries.json 中的过期 JWT 覆盖新凭据。
                if let Some(tok_b64) = files.get(DECRYPTED_TOKEN_FILE) {
                    if let Ok(bytes) = BASE64.decode(tok_b64) {
                        if let Ok(tok) = String::from_utf8(bytes) {
                            if !tok.trim().is_empty() {
                                token_opt = Some(tok.trim().to_string());
                            }
                        }
                    }
                }
                if token_opt.is_none() {
                    if let Some(b64) = files.get(SNAPSHOT_AUTH_KEY) {
                        if let Ok(bytes) = BASE64.decode(b64) {
                            if let Ok(entries) =
                                serde_json::from_slice::<Map<String, Value>>(&bytes)
                            {
                                let (_, _, _, tok, _) = Self::extract_identity_from_auth_entries(
                                    self.tool_id(),
                                    &entries,
                                );
                                if tok.is_some() {
                                    token_opt = tok;
                                } else {
                                    is_encrypted_local = true;
                                }
                            }
                        }
                    }
                }
            }
            CredentialPayload::Cookies { .. } => {}
        }

        (token_opt, is_encrypted_local)
    }

    fn parse_checkin_status_from_body(
        body: &Value,
    ) -> Result<(ClaimStatus, Option<i64>), AdapterError> {
        if let Some(code) = body.get("code").and_then(|v| v.as_i64()) {
            if code != 0 {
                let msg = body
                    .get("message")
                    .or_else(|| body.get("msg"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("ERR_TRAE_CHECKIN_STATUS_QUERY_FAILED");
                let lower = msg.to_lowercase();
                if code == 401
                    || lower.contains("unauthorized")
                    || lower.contains("token")
                    || lower.contains("expired")
                {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::AuthExpired,
                        message: format!("ERR_TRAE_CN_AUTH_EXPIRED|{code}: {msg}"),
                    });
                }
                return Ok((ClaimStatus::Unknown, None));
            }
        }
        let data = body.get("data").filter(|v| v.is_object()).unwrap_or(body);

        let enabled = data.get("enable").and_then(|v| v.as_bool());
        let credits = data
            .get("credits")
            .or_else(|| data.get("extra_credits"))
            .and_then(|v| v.as_i64());

        if enabled == Some(false) {
            return Ok((ClaimStatus::Unsupported, credits));
        }

        let checked_in = data
            .get("checked_in")
            .and_then(|v| v.as_bool())
            .or_else(|| data.get("did_checked_in").and_then(|v| v.as_bool()));

        let claim_status = match checked_in {
            Some(true) => ClaimStatus::Claimed,
            Some(false) => ClaimStatus::Available,
            None => ClaimStatus::Unknown,
        };

        Ok((claim_status, credits))
    }

    async fn fetch_checkin_status(
        &self,
        token: &str,
        device: Option<Arc<TraeDeviceHeaders>>,
    ) -> Result<(ClaimStatus, Option<i64>), AdapterError> {
        if !self.is_cn {
            return Ok((ClaimStatus::Unsupported, None));
        }

        let url = format!(
            "{}/trae/api/v2/ug/checkin_credits/status",
            self.base_api_url()
        );
        let headers = self.build_api_headers(token, device)?;
        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .json(&serde_json::json!({ "req_source": 1 }))
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "ERR_TRAE_CN_CHECKIN_STATUS_REQUEST_FAILED|{}",
                    e.without_url()
                ),
            })?;

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_TRAE_CN_CTX_CHECKIN_STATUS"));
        }

        let body: Value = resp.json().await.map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_TRAE_CN_CHECKIN_STATUS_PARSE_FAILED|{e}"),
        })?;
        if let Some(code) = body.get("code").and_then(|v| v.as_i64()) {
            if let Some(err) =
                crate::adapter::common::map_business_code(code, "ERR_TRAE_CN_CTX_CHECKIN_STATUS")
            {
                return Err(err);
            }
        }
        Self::parse_checkin_status_from_body(&body)
    }

    async fn fetch_entitlement_quota(
        &self,
        token: &str,
        device: Option<Arc<TraeDeviceHeaders>>,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let url = format!(
            "{}/trae/api/v2/pay/user_current_entitlement_list",
            self.base_api_url()
        );
        let headers = self.build_api_headers(token, device)?;

        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .json(&serde_json::json!({
                "require_usage": true,
                "full_data": true
            }))
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_TRAE_QUOTA_REQUEST_FAILED|{}", e.without_url()),
            })?;

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_TRAE_CTX_QUOTA"));
        }

        let body: Value = resp.json().await.map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_TRAE_QUOTA_PARSE_FAILED|{e}"),
        })?;

        Self::parse_entitlement_quota_body(&body)
    }

    fn parse_entitlement_quota_body(body: &Value) -> Result<QuotaSnapshot, AdapterError> {
        if let Some(code) = body.get("code").and_then(|v| v.as_i64()) {
            if code != 0 {
                if let Some(err) =
                    crate::adapter::common::map_business_code(code, "ERR_TRAE_CTX_QUOTA")
                {
                    return Err(err);
                }
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::NetworkError,
                    message: format!("ERR_TRAE_QUOTA_BUSINESS_CODE|{code}"),
                });
            }
        }

        let mut used = 0.0_f64;
        let mut total = 0.0_f64;
        let mut plan_name: Option<String> = None;
        let mut reset_at: Option<String> = None;
        let mut has_usage_data = false;

        if let Some(summary) = body
            .get("usage_summary")
            .or_else(|| body.pointer("/data/usage_summary"))
        {
            has_usage_data = true;
            used = summary
                .get("consumed_amount")
                .or_else(|| summary.get("used"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            total = summary
                .get("total_amount")
                .or_else(|| summary.get("total"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
        }

        let packs = body
            .get("user_entitlement_pack_list")
            .or_else(|| body.pointer("/data/user_entitlement_pack_list"))
            .and_then(|v| v.as_array());

        if let Some(packs) = packs {
            has_usage_data = true;
            // 优先从主订阅包 (product_type == 0) 读取套餐名与过期时间
            for pack in packs {
                let is_base_plan = pack
                    .pointer("/entitlement_base_info/product_type")
                    .and_then(|v| v.as_i64())
                    == Some(0);
                if is_base_plan {
                    if plan_name.is_none() {
                        plan_name = pack
                            .get("display_desc")
                            .or_else(|| {
                                pack.pointer("/entitlement_base_info/product_extra/package_name")
                            })
                            .or_else(|| pack.pointer("/entitlement_base_info/package_name"))
                            .or_else(|| pack.pointer("/entitlement_base_info/product_name"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                    }
                    if reset_at.is_none() {
                        if let Some(end_ts) = pack
                            .pointer("/entitlement_base_info/end_time")
                            .or_else(|| pack.get("expire_time"))
                            .and_then(|v| v.as_i64())
                            .filter(|ts| *ts > 0)
                        {
                            let secs = if end_ts > 1_000_000_000_000 {
                                end_ts / 1000
                            } else {
                                end_ts
                            };
                            if let Some(dt) = chrono::DateTime::from_timestamp(secs, 0) {
                                reset_at = Some(dt.to_rfc3339());
                            }
                        }
                    }
                }
            }

            let need_pack_usage = total <= 0.0;
            for pack in packs {
                if need_pack_usage {
                    if let Some(usage) = pack.get("usage") {
                        used += usage
                            .get("used")
                            .or_else(|| usage.get("consumed_amount"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0);
                        total += usage
                            .get("total")
                            .or_else(|| usage.get("total_amount"))
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0);
                    }
                }
                if plan_name.is_none() {
                    plan_name = pack
                        .pointer("/entitlement_base_info/product_extra/package_name")
                        .or_else(|| pack.pointer("/entitlement_base_info/package_name"))
                        .or_else(|| pack.pointer("/entitlement_base_info/product_name"))
                        .or_else(|| pack.get("package_name"))
                        .or_else(|| pack.get("product_name"))
                        .or_else(|| pack.get("display_desc"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                }
                if reset_at.is_none() {
                    if let Some(end_ts) = pack
                        .pointer("/entitlement_base_info/end_time")
                        .or_else(|| pack.get("end_time"))
                        .or_else(|| pack.get("expire_time"))
                        .and_then(|v| v.as_i64())
                        .filter(|ts| *ts > 0)
                    {
                        let secs = if end_ts > 1_000_000_000_000 {
                            end_ts / 1000
                        } else {
                            end_ts
                        };
                        if let Some(dt) = chrono::DateTime::from_timestamp(secs, 0) {
                            reset_at = Some(dt.to_rfc3339());
                        }
                    }
                }
            }
        }

        let total_balance = body
            .get("total_balance")
            .or_else(|| body.pointer("/data/total_balance"))
            .and_then(|v| v.as_f64());

        if total_balance.is_some() {
            has_usage_data = true;
        }

        if total <= 0.0 {
            if let Some(bal) = total_balance.filter(|b| *b >= 0.0) {
                total = bal + used;
            }
        }

        if !has_usage_data && total <= 0.0 {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "ERR_TRAE_QUOTA_NO_USAGE_DATA".into(),
            });
        }

        let remaining = total_balance.unwrap_or_else(|| (total - used).max(0.0));
        Ok(QuotaSnapshot {
            plan_name,
            claim_status: ClaimStatus::Unsupported,
            buckets: vec![QuotaBucket {
                key: "trae_credits".into(),
                label: "ERR_QUOTA_BUCKET_AVAILABLE_CREDITS".into(),
                used,
                total,
                remaining,
                unit: "Credits".into(),
                reset_at,
                has_total: true,
            }],
            fetched_at: Utc::now().to_rfc3339(),
        })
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

    /// 构造与 Trae CN 客户端一致的登录态载荷。
    /// `expiredAt` 是客户端判定"是否已登录"的硬性字段，缺失会导致启动后直接回到登录页。
    fn build_token_auth_entry(
        &self,
        cred: &CredentialEnvelope,
        access_token: &str,
        refresh_token: Option<&str>,
        expires_at: Option<i64>,
    ) -> Result<Value, AdapterError> {
        let expires_secs = expires_at
            .or_else(|| {
                Self::extract_jwt_claims(access_token)
                    .and_then(|claims| claims.get("exp").and_then(|v| v.as_i64()))
            })
            .map(|n| if n >= 10_000_000_000 { n / 1000 } else { n });
        let expired_at = expires_secs
            .and_then(|secs| DateTime::from_timestamp(secs, 0))
            .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_TRAE_TOKEN_MISSING_EXP".into(),
            })?;

        let mut account = Map::new();
        account.insert(
            "username".into(),
            Value::String(cred.display_name.clone().unwrap_or_default()),
        );
        account.insert(
            "email".into(),
            Value::String(cred.display_email.clone().unwrap_or_default()),
        );
        if self.is_cn {
            account.insert("scope".into(), Value::String("marscode".into()));
            account.insert("loginScope".into(), Value::String("trae".into()));
            account.insert("userTag".into(), Value::String("cn".into()));
            account.insert("storeRegion".into(), Value::String("CN".into()));
            account.insert("migrateToSG".into(), Value::Bool(false));
        }

        let mut payload = Map::new();
        payload.insert("token".into(), Value::String(access_token.to_string()));
        if let Some(refresh) = refresh_token {
            payload.insert("refreshToken".into(), Value::String(refresh.to_string()));
        }
        payload.insert("expiredAt".into(), Value::String(expired_at));
        payload.insert(
            "tokenReleaseAt".into(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        payload.insert("userId".into(), Value::String(cred.uid.clone()));
        payload.insert(
            "host".into(),
            Value::String(self.base_api_url().to_string()),
        );
        if self.is_cn {
            payload.insert(
                "userRegion".into(),
                serde_json::json!({ "region": "CN", "_aiRegion": "CN" }),
            );
        }
        payload.insert("account".into(), Value::Object(account));

        Ok(Value::Object(payload))
    }

    /// 将刷新后的 token 覆盖进客户端原始主认证条目，保留其余客户端字段
    /// （host / userRegion / account.* 等），避免用精简构造器重建导致字段丢失。
    fn patch_primary_auth_entry(
        entry: &Value,
        fresh_token: &str,
        fresh_refresh: Option<&str>,
        expires_at: Option<i64>,
    ) -> Option<Value> {
        let raw = entry.as_str()?;
        let mut parsed = if raw.trim_start().starts_with('{') {
            serde_json::from_str::<Value>(raw).ok()?
        } else {
            Self::decrypt_tc_string(raw)?
        };
        let obj = parsed.as_object_mut()?;
        obj.insert("token".to_string(), Value::String(fresh_token.to_string()));
        if let Some(rt) = fresh_refresh {
            obj.insert("refreshToken".to_string(), Value::String(rt.to_string()));
        }
        let exp_secs = expires_at
            .or_else(|| {
                Self::extract_jwt_claims(fresh_token)
                    .and_then(|c| c.get("exp").and_then(|v| v.as_i64()))
            })
            .map(|n| if n >= 10_000_000_000 { n / 1000 } else { n });
        if let Some(dt) = exp_secs.and_then(|secs| DateTime::from_timestamp(secs, 0)) {
            obj.insert(
                "expiredAt".to_string(),
                Value::String(dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }
        obj.insert(
            "tokenReleaseAt".to_string(),
            Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if obj
            .get("refreshExpiredAt")
            .and_then(|v| v.as_str())
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .is_some_and(|dt| dt.timestamp() <= Utc::now().timestamp())
        {
            obj.remove("refreshExpiredAt");
        }
        Some(parsed)
    }

    /// 提取 Trae 凭据里访问令牌的 JWT `exp` 秒级时间戳（供切号前判断是否临期需要预刷新）。
    pub(crate) fn token_exp_secs(cred: &CredentialEnvelope) -> Option<i64> {
        let tok = match &cred.payload {
            CredentialPayload::Token {
                access_token,
                expires_at,
                ..
            } => {
                if let Some(exp) = expires_at {
                    return Some(if *exp >= 10_000_000_000 {
                        *exp / 1000
                    } else {
                        *exp
                    });
                }
                Some(access_token.clone())
            }
            CredentialPayload::LocalSnapshot { files } => files
                .get(DECRYPTED_TOKEN_FILE)
                .and_then(|b64| BASE64.decode(b64).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            CredentialPayload::Cookies { .. } => None,
        }?;
        Self::extract_jwt_claims(&tok).and_then(|c| c.get("exp").and_then(|v| v.as_i64()))
    }

    fn collect_server_entries(root: &Value) -> Map<String, Value> {
        root.as_object()
            .map(|obj| {
                obj.iter()
                    .filter(|(k, _)| k.starts_with(SERVER_DATA_PREFIX))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 跨账号切换时 `iCubeServerData://*`（套餐/签到/活动缓存）必须随账号替换，
    /// 否则新账号启动时会先展示上一个账号的套餐与签到状态。
    fn apply_server_entries(
        root_obj: &mut Map<String, Value>,
        entries: Option<Map<String, Value>>,
    ) {
        root_obj.retain(|k, _| !k.starts_with(SERVER_DATA_PREFIX));
        if let Some(entries) = entries {
            for (k, v) in entries {
                root_obj.insert(k, v);
            }
        }
    }

    fn extract_access_token_str(cred: &CredentialEnvelope) -> Option<String> {
        match &cred.payload {
            CredentialPayload::Token { access_token, .. } => {
                let t = access_token.trim();
                (!t.is_empty()).then(|| t.to_string())
            }
            CredentialPayload::LocalSnapshot { files } => files
                .get(DECRYPTED_TOKEN_FILE)
                .and_then(|b64| BASE64.decode(b64).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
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
        if self.detect_local_active_uid(host).as_deref() != Some(cred.uid.as_str()) {
            return None;
        }
        let incoming = self.import_from_local(host).await.ok()?;
        if incoming.uid != cred.uid {
            return None;
        }
        let cur_tok = Self::extract_access_token_str(cred);
        let new_tok = Self::extract_access_token_str(&incoming)?;
        if cur_tok.as_deref() == Some(new_tok.as_str()) {
            return None;
        }
        let now_secs = Utc::now().timestamp();
        let cur_exp = Self::token_exp_secs(cred);
        let incoming_exp = Self::token_exp_secs(&incoming);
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

    fn classify_exchange_token_error(code: &str, msg: &str) -> UnifiedErrorCode {
        let code_norm = code.trim().to_ascii_lowercase();
        let msg_norm = msg.to_ascii_lowercase();
        // 先匹配限流关键词，避免 "token rate limit" 等限流消息被宽泛的 "token" 误判为 AuthExpired。
        if ["429", "rate", "limit", "throttl", "too many"]
            .iter()
            .any(|kw| code_norm.contains(kw) || msg_norm.contains(kw))
        {
            return UnifiedErrorCode::RateLimited;
        }
        if matches!(code_norm.as_str(), "10101" | "401" | "40100" | "40101")
            || [
                "expired",
                "revoked",
                "unauthorized",
                "invalid_grant",
                "invalid grant",
                "invalid token",
                "invalid_token",
                "invalid refresh",
                "login required",
                "not logged in",
                "session invalid",
                "session expired",
            ]
            .iter()
            .any(|kw| code_norm.contains(kw) || msg_norm.contains(kw))
        {
            return UnifiedErrorCode::AuthExpired;
        }
        UnifiedErrorCode::NetworkError
    }

    async fn refresh_credential_inner(
        &self,
        cred: &CredentialEnvelope,
        force: bool,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let (access_token, rt, expires_at): (String, String, Option<i64>) = match &cred.payload {
            CredentialPayload::Token {
                access_token,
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
                (access_token.clone(), rt, *expires_at)
            }
            CredentialPayload::LocalSnapshot { files } => {
                let rt_from_file = files
                    .get(DECRYPTED_REFRESH_TOKEN_FILE)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                // 兼容历史版本导入的快照：若尚未写入 decrypted_refresh_token.txt，
                // 尝试从 icube_auth_entries.json 解密提取 refreshToken 作为兜底。
                let rt_from_snapshot = if rt_from_file.is_none() {
                    files
                        .get(SNAPSHOT_AUTH_KEY)
                        .and_then(|b64| BASE64.decode(b64).ok())
                        .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok())
                        .and_then(|entries| {
                            Self::extract_identity_from_auth_entries(self.tool_id(), &entries).4
                        })
                } else {
                    None
                };
                let Some(rt) = rt_from_file.or(rt_from_snapshot) else {
                    return Ok(None);
                };
                let access_token = self.extract_token_from_cred(cred).0.unwrap_or_default();
                (access_token, rt, None)
            }
            CredentialPayload::Cookies { .. } => return Ok(None),
        };

        let exp_secs = expires_at
            .map(|e| if e >= 10_000_000_000 { e / 1000 } else { e })
            .or_else(|| {
                Self::extract_jwt_claims(&access_token)
                    .and_then(|c| c.get("exp").and_then(|v| v.as_i64()))
            });
        let now_secs = Utc::now().timestamp();
        if !force {
            let Some(exp) = exp_secs else {
                return Ok(None);
            };
            if exp - now_secs > REFRESH_SKEW_SECS {
                return Ok(None);
            }
        }

        if let Some(reclaimed) = self.try_reclaim_fresher_from_disk(cred).await {
            return Ok(Some(reclaimed));
        }

        let client_id = if self.is_cn {
            TRAE_CN_CLIENT_ID
        } else {
            TRAE_GLOBAL_CLIENT_ID
        };
        let url = format!(
            "{}/cloudide/api/v3/trae/oauth/ExchangeToken",
            self.base_api_url()
        );
        let resp = self
            .http
            .post(&url)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .json(&serde_json::json!({
                "ClientID": client_id,
                "RefreshToken": rt,
                "ClientSecret": "-",
                "UserID": ""
            }))
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_TRAE_REFRESH_FAILED|{}", e.without_url()),
            })?;

        let status = resp.status();
        if status.as_u16() == 401 {
            if let Some(reclaimed) = self.try_reclaim_fresher_from_disk(cred).await {
                return Ok(Some(reclaimed));
            }
            let err_text = resp.text().await.unwrap_or_default();
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: format!(
                    "ERR_TRAE_REFRESH_TOKEN_EXPIRED|{}",
                    err_text.chars().take(120).collect::<String>()
                ),
            });
        }
        if matches!(status.as_u16(), 400 | 403) {
            let err_text = resp.text().await.unwrap_or_default();
            let parsed_err = serde_json::from_str::<Value>(&err_text).ok();
            let err_obj = parsed_err
                .as_ref()
                .and_then(|v| v.pointer("/ResponseMetadata/Error"))
                .filter(|v| !v.is_null());
            let (err_code, err_msg) = if let Some(obj) = err_obj {
                let code = obj
                    .get("Code")
                    .and_then(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .or_else(|| v.as_i64().map(|n| n.to_string()))
                    })
                    .unwrap_or_else(|| status.as_str().to_string());
                let msg = obj
                    .get("Message")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&err_text)
                    .to_string();
                (code, msg)
            } else {
                (status.as_str().to_string(), err_text.clone())
            };
            let classified = Self::classify_exchange_token_error(&err_code, &err_msg);
            if matches!(classified, UnifiedErrorCode::AuthExpired) {
                if let Some(reclaimed) = self.try_reclaim_fresher_from_disk(cred).await {
                    return Ok(Some(reclaimed));
                }
            }
            return Err(AdapterError::Unified {
                code: classified,
                message: format!(
                    "ERR_TRAE_REFRESH_HTTP_FAILED|{}: {}",
                    status.as_u16(),
                    err_msg.chars().take(120).collect::<String>()
                ),
            });
        }
        if !status.is_success() {
            return Err(map_http_status(status, "ERR_TRAE_CTX_REFRESH"));
        }

        let body: Value = resp.json().await.map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_TRAE_REFRESH_PARSE_FAILED|{e}"),
        })?;
        if let Some(err_obj) = body
            .pointer("/ResponseMetadata/Error")
            .filter(|v| !v.is_null())
        {
            let err_code = err_obj
                .get("Code")
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            let msg = err_obj
                .get("Message")
                .and_then(|v| v.as_str())
                .unwrap_or("ExchangeToken failed");
            let unified = Self::classify_exchange_token_error(&err_code, msg);
            let message = if matches!(unified, UnifiedErrorCode::AuthExpired) {
                format!("ERR_TRAE_REFRESH_TOKEN_INVALID|{msg}")
            } else {
                format!("ERR_TRAE_REFRESH_FAILED|{}", msg)
            };
            return Err(AdapterError::Unified {
                code: unified,
                message,
            });
        }

        let res = body
            .get("Result")
            .or_else(|| body.get("result"))
            .unwrap_or(&body);
        let new_token = res
            .get("Token")
            .or_else(|| res.get("token"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_TRAE_REFRESH_MISSING_TOKEN".into(),
            })?
            .to_string();
        let new_refresh = res
            .get("RefreshToken")
            .or_else(|| res.get("refresh_token"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(rt.as_str())
            .to_string();
        let new_expires_at = res
            .get("TokenExpireAt")
            .or_else(|| res.get("token_expire_at"))
            .and_then(|v| v.as_i64())
            .map(|e| if e >= 10_000_000_000 { e / 1000 } else { e })
            .or_else(|| {
                Self::extract_jwt_claims(&new_token)
                    .and_then(|c| c.get("exp").and_then(|v| v.as_i64()))
            });

        let mut updated = cred.clone();
        match &mut updated.payload {
            CredentialPayload::Token {
                access_token: at,
                refresh_token: rt_slot,
                expires_at: exp_slot,
                ..
            } => {
                *at = new_token;
                *rt_slot = Some(new_refresh);
                *exp_slot = new_expires_at;
            }
            CredentialPayload::LocalSnapshot { files } => {
                files.insert(
                    DECRYPTED_TOKEN_FILE.to_string(),
                    BASE64.encode(new_token.as_bytes()),
                );
                files.insert(
                    DECRYPTED_REFRESH_TOKEN_FILE.to_string(),
                    BASE64.encode(new_refresh.as_bytes()),
                );
            }
            CredentialPayload::Cookies { .. } => {}
        }

        if let Some(res_user_info) = res
            .get("UserInfo")
            .or_else(|| res.get("user_info"))
            .and_then(|v| {
                if let Some(s) = v.as_str() {
                    serde_json::from_str::<Value>(s).ok()
                } else if v.is_object() {
                    Some(v.clone())
                } else {
                    None
                }
            })
        {
            if let Some(n) = ["ScreenName", "screenName", "NickName", "nickname", "name"]
                .iter()
                .find_map(|k| res_user_info.get(*k).and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                updated.display_name = Some(n.to_string());
            }
            if let Some(e) = ["Email", "email"]
                .iter()
                .find_map(|k| res_user_info.get(*k).and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                updated.display_email = Some(e.to_string());
            }
        }
        Ok(Some(updated))
    }

    pub fn create_oauth_flow(callback_port: u16) -> Result<TraeOAuthFlow, AdapterError> {
        let mut rng = rand::thread_rng();
        let mut digits = [0u8; 16];
        rng.fill_bytes(&mut digits);
        let device_id: String = digits
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let d = if i == 0 { 1 + (b % 9) } else { b % 10 };
                char::from(b'0' + d)
            })
            .collect();

        let mut machine_bytes = [0u8; 16];
        rng.fill_bytes(&mut machine_bytes);
        let machine_id: String = machine_bytes.iter().map(|b| format!("{b:02x}")).collect();
        let trace_id = uuid::Uuid::new_v4().to_string();
        let callback_url = format!("http://127.0.0.1:{callback_port}/authorize");

        // 探测失败时的兜底必须与真实平台一致：此前不分平台一律回落 Apple/macOS，
        // 会让 Windows 上的授权请求同时带 `x_device_type=win` 与 `x_device_brand=Apple`，
        // 自相矛盾，比不伪装更容易被判异常。
        #[cfg(target_os = "macos")]
        let (default_brand, default_os) = ("Apple", "macOS");
        #[cfg(target_os = "windows")]
        let (default_brand, default_os) = ("Generic", "Windows");
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let (default_brand, default_os) = ("Generic", "Linux");
        let device_brand = Self::detect_device_brand().unwrap_or_else(|| default_brand.to_string());
        let os_version = Self::detect_os_version().unwrap_or_else(|| default_os.to_string());

        let mut url = reqwest::Url::parse("https://www.trae.cn/authorization").map_err(|e| {
            AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_TRAE_AUTH_URL_BUILD_FAILED|{e}"),
            }
        })?;
        url.query_pairs_mut()
            .append_pair("login_version", "1")
            .append_pair("auth_from", "solo")
            .append_pair("login_channel", "native_ide")
            .append_pair("plugin_version", "2.3.24254")
            .append_pair("auth_type", "local")
            .append_pair("client_id", TRAE_CN_CLIENT_ID)
            .append_pair("redirect", "0")
            .append_pair("login_trace_id", &trace_id)
            .append_pair("auth_callback_url", &callback_url)
            .append_pair("machine_id", &machine_id)
            .append_pair("device_id", &device_id)
            .append_pair("x_device_id", &device_id)
            .append_pair("x_machine_id", &machine_id)
            .append_pair("x_device_brand", &device_brand)
            .append_pair("x_device_type", Self::device_type_tag())
            .append_pair("x_os_version", &os_version)
            .append_pair("x_env", "")
            .append_pair("x_app_version", DEFAULT_TRAE_APP_VERSION)
            .append_pair("x_app_type", "stable")
            .append_pair("hide_saas_login", "false");

        Ok(TraeOAuthFlow {
            auth_url: url.to_string(),
            device_id,
            machine_id,
            callback_port,
        })
    }

    pub async fn exchange_oauth_callback(
        &self,
        callback_url: &reqwest::Url,
        device_id: &str,
        machine_id: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let query_param = |key: &str| -> Option<String> {
            callback_url
                .query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };

        if let Some(err) = query_param("error") {
            let desc = query_param("error_description").unwrap_or(err);
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: format!("ERR_TRAE_AUTH_FAILED|{desc}"),
            });
        }

        let user_jwt: Option<Value> =
            query_param("userJwt").and_then(|raw| serde_json::from_str(&raw).ok());
        let user_info: Option<Value> =
            query_param("userInfo").and_then(|raw| serde_json::from_str(&raw).ok());

        let str_field = |obj: Option<&Value>, keys: &[&str]| -> Option<String> {
            let obj = obj?;
            keys.iter()
                .find_map(|k| obj.get(*k).and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };

        let mut token = str_field(user_jwt.as_ref(), &["Token", "token"]).unwrap_or_default();
        let mut refresh_token = str_field(
            user_jwt.as_ref(),
            &["RefreshToken", "refreshToken", "refresh_token"],
        )
        .or_else(|| query_param("refreshToken"));
        let mut expires_at = user_jwt
            .as_ref()
            .and_then(|v| {
                v.get("TokenExpireAt")
                    .or_else(|| v.get("tokenExpireAt"))
                    .or_else(|| v.get("token_expire_at"))
            })
            .and_then(|v| v.as_i64())
            .map(|e| if e >= 10_000_000_000 { e / 1000 } else { e });
        let client_id = str_field(user_jwt.as_ref(), &["ClientID", "clientId"])
            .or_else(|| query_param("clientId"))
            .unwrap_or_else(|| {
                if self.is_cn {
                    TRAE_CN_CLIENT_ID.to_string()
                } else {
                    TRAE_GLOBAL_CLIENT_ID.to_string()
                }
            });
        let mut uid = user_info
            .as_ref()
            .and_then(|v| {
                v.get("UserID")
                    .or_else(|| v.get("userId"))
                    .or_else(|| v.get("uid"))
            })
            .and_then(crate::adapter::common::json_uid_to_string)
            .or_else(|| query_param("userId"));
        let mut name = str_field(
            user_info.as_ref(),
            &[
                "ScreenName",
                "screenName",
                "NickName",
                "nickName",
                "nickname",
                "username",
                "name",
            ],
        );
        let mut email = str_field(user_info.as_ref(), &["Email", "email"]);
        let host_hint =
            query_param("host").or_else(|| str_field(user_info.as_ref(), &["Host", "host"]));

        if token.is_empty() {
            if let Some(rt) = refresh_token.as_deref() {
                let exchange_url = format!(
                    "{}/cloudide/api/v3/trae/oauth/ExchangeToken",
                    self.base_api_url()
                );
                let resp = self
                    .http
                    .post(&exchange_url)
                    .header(ACCEPT, "application/json")
                    .header(CONTENT_TYPE, "application/json")
                    .json(&serde_json::json!({
                        "ClientID": client_id,
                        "RefreshToken": rt,
                        "ClientSecret": "-",
                        "UserID": ""
                    }))
                    .send()
                    .await
                    .map_err(|e| AdapterError::Unified {
                        code: UnifiedErrorCode::NetworkError,
                        message: format!("ERR_TRAE_EXCHANGE_TOKEN_FAILED|{}", e.without_url()),
                    })?;

                let status = resp.status();
                if matches!(status.as_u16(), 400 | 401 | 403) {
                    let err_text = resp.text().await.unwrap_or_default();
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::AuthExpired,
                        message: format!(
                            "ERR_TRAE_EXCHANGE_TOKEN_REJECTED|{}",
                            err_text.chars().take(120).collect::<String>()
                        ),
                    });
                }
                if !status.is_success() {
                    return Err(map_http_status(status, "ERR_TRAE_CTX_EXCHANGE_TOKEN"));
                }

                let body: Value = resp.json().await.map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::NetworkError,
                    message: format!("ERR_TRAE_EXCHANGE_PARSE_FAILED|{e}"),
                })?;
                if let Some(err_obj) = body
                    .pointer("/ResponseMetadata/Error")
                    .filter(|v| !v.is_null())
                {
                    let err_code = err_obj
                        .get("Code")
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| v.as_i64().map(|n| n.to_string()))
                        })
                        .unwrap_or_default();
                    let msg = err_obj
                        .get("Message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("ExchangeToken failed");
                    return Err(AdapterError::Unified {
                        code: Self::classify_exchange_token_error(&err_code, msg),
                        message: format!("ERR_TRAE_EXCHANGE_TOKEN_ERROR|{msg}"),
                    });
                }

                let res = body
                    .get("Result")
                    .or_else(|| body.get("result"))
                    .unwrap_or(&body);
                if let Some(new_tok) = str_field(Some(res), &["Token", "token"]) {
                    token = new_tok;
                }
                if let Some(new_rt) = str_field(Some(res), &["RefreshToken", "refresh_token"]) {
                    refresh_token = Some(new_rt);
                }
                if expires_at.is_none() {
                    expires_at = res
                        .get("TokenExpireAt")
                        .or_else(|| res.get("token_expire_at"))
                        .and_then(|v| v.as_i64())
                        .map(|e| if e >= 10_000_000_000 { e / 1000 } else { e });
                }
                let res_user_info = res
                    .get("UserInfo")
                    .or_else(|| res.get("user_info"))
                    .and_then(|v| {
                        if let Some(s) = v.as_str() {
                            serde_json::from_str::<Value>(s).ok()
                        } else if v.is_object() {
                            Some(v.clone())
                        } else {
                            None
                        }
                    });
                if uid.is_none() {
                    uid = res_user_info
                        .as_ref()
                        .and_then(|v| {
                            v.get("UserID")
                                .or_else(|| v.get("userId"))
                                .or_else(|| v.get("uid"))
                        })
                        .and_then(crate::adapter::common::json_uid_to_string);
                }
                if name.is_none() {
                    name = str_field(
                        res_user_info.as_ref(),
                        &["ScreenName", "screenName", "NickName", "nickname", "name"],
                    );
                }
                if email.is_none() {
                    email = str_field(res_user_info.as_ref(), &["Email", "email"]);
                }
            }
        }

        if token.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_TRAE_AUTH_CALLBACK_MISSING_TOKEN".into(),
            });
        }

        let claims = Self::extract_jwt_claims(&token);
        let final_uid = uid
            .or_else(|| {
                claims.as_ref().and_then(|c| {
                    c.get("userId")
                        .or_else(|| c.get("sub"))
                        .or_else(|| c.get("uid"))
                        .and_then(crate::adapter::common::json_uid_to_string)
                })
            })
            .unwrap_or_else(|| Self::hash_fallback_uid(self.tool_id(), &token));
        let final_name = name.or_else(|| str_field(claims.as_ref(), &["name", "nickname"]));
        let final_email = email.or_else(|| str_field(claims.as_ref(), &["email"]));
        let final_expires_at = expires_at.or_else(|| {
            claims
                .as_ref()
                .and_then(|c| c.get("exp").and_then(|v| v.as_i64()))
        });

        let mut extra = HashMap::new();
        extra.insert("device_id".to_string(), device_id.to_string());
        extra.insert("machine_id".to_string(), machine_id.to_string());
        extra.insert("client_id".to_string(), client_id);
        if let Some(h) = host_hint {
            extra.insert("host".to_string(), h);
        }

        Ok(CredentialEnvelope {
            tool_id: self.tool_id().to_string(),
            uid: final_uid,
            display_name: final_name,
            display_email: final_email,
            payload: CredentialPayload::Token {
                access_token: token,
                refresh_token,
                expires_at: final_expires_at,
                extra,
            },
        })
    }
}

#[async_trait]
impl ToolAdapter for TraeAdapter {
    fn manifest(&self) -> &AdapterManifest {
        &self.manifest
    }

    fn detect_local_active_uid(&self, host: &dyn PlatformHost) -> Option<String> {
        let config_dir = host.client_config_dir(self.tool_id()).ok()?;
        let raw = std::fs::read(config_dir.join(STORAGE_JSON)).ok()?;
        let storage_val: Value = serde_json::from_slice(&raw).ok()?;
        let auth_entries = Self::parse_auth_entries_from_storage(&storage_val).ok()?;
        let (uid, _, _, _, _) =
            Self::extract_identity_from_auth_entries(self.tool_id(), &auth_entries);
        let trimmed = uid.trim();
        if trimmed.is_empty() || CredentialEnvelope::is_fallback_uid(trimmed) {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    fn daily_claim_device_key(&self) -> Option<String> {
        if !self.is_cn {
            return None;
        }
        let device = self.device_headers()?;
        let mut hasher = Sha256::new();
        hasher.update(device.device_id.as_bytes());
        Some(hex::encode(hasher.finalize()))
    }

    /// 多设备方案：优先按账号自带设备身份生成本地去重 key，
    /// 使不同设备的账号互不干扰；无账号设备时回退整机设备 key。
    fn daily_claim_device_key_for(&self, cred: &CredentialEnvelope) -> Option<String> {
        if !self.is_cn {
            return None;
        }
        if let Some(device) = self.device_from_cred(cred) {
            let mut hasher = Sha256::new();
            hasher.update(device.device_id.as_bytes());
            return Some(hex::encode(hasher.finalize()));
        }
        self.daily_claim_device_key()
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let config_dir =
            host.client_config_dir(self.tool_id())
                .map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: e.to_string(),
                })?;
        let storage_path = config_dir.join(STORAGE_JSON);
        if !storage_path.is_file() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: format!("ERR_TRAE_SESSION_FILE_NOT_FOUND|{}", storage_path.display()),
            });
        }

        let raw = std::fs::read(&storage_path).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_TRAE_STORAGE_READ_FAILED|{e}"),
        })?;
        let storage_val: Value =
            serde_json::from_slice(&raw).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_TRAE_STORAGE_PARSE_FAILED|{e}"),
            })?;

        let auth_entries = Self::parse_auth_entries_from_storage(&storage_val)?;
        let (uid, name, email, token_opt, refresh_opt) =
            Self::extract_identity_from_auth_entries(self.tool_id(), &auth_entries);

        let entries_bytes =
            serde_json::to_vec(&auth_entries).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;

        let mut files = HashMap::new();
        files.insert(SNAPSHOT_AUTH_KEY.to_string(), BASE64.encode(entries_bytes));
        if let Some(tok) = token_opt {
            files.insert(
                DECRYPTED_TOKEN_FILE.to_string(),
                BASE64.encode(tok.as_bytes()),
            );
        }
        if let Some(rt) = refresh_opt {
            files.insert(
                DECRYPTED_REFRESH_TOKEN_FILE.to_string(),
                BASE64.encode(rt.as_bytes()),
            );
        }

        let vscdb_path = config_dir.join(STATE_VSCDB);
        if vscdb_path.is_file() {
            if let Some(vscdb_entries) = Self::read_vscdb_auth_entries(&vscdb_path) {
                if let Ok(vscdb_bytes) = serde_json::to_vec(&vscdb_entries) {
                    files.insert(SNAPSHOT_VSCDB_KEY.to_string(), BASE64.encode(vscdb_bytes));
                }
            }
        }

        let server_entries = Self::collect_server_entries(&storage_val);
        if !server_entries.is_empty() {
            if let Ok(server_bytes) = serde_json::to_vec(&server_entries) {
                files.insert(
                    SNAPSHOT_SERVERDATA_KEY.to_string(),
                    BASE64.encode(server_bytes),
                );
            }
        }

        // 采集本机（或指定 profile）的设备身份，随账号快照保存 —— 多设备签到的关键
        let device_identity = Self::device_id_from_aha(&config_dir)
            .or_else(|| Self::device_id_from_storage(&config_dir.join(STORAGE_JSON)))
            .map(|device_id| TraeDeviceIdentity {
                device_id,
                device_brand: Self::detect_device_brand(),
                device_type: Some(Self::device_type_tag().to_string()),
                os_version: Self::detect_os_version(),
                app_version: Some(DEFAULT_TRAE_APP_VERSION.to_string()),
            });
        if let Some(identity) = device_identity {
            if let Ok(identity_bytes) = serde_json::to_vec(&identity) {
                files.insert(
                    DEVICE_SNAPSHOT_KEY.to_string(),
                    BASE64.encode(identity_bytes),
                );
            }
        }

        Ok(CredentialEnvelope {
            tool_id: self.tool_id().to_string(),
            uid,
            display_name: name,
            display_email: email,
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
                message: "ERR_TRAE_TOKEN_EMPTY".into(),
            });
        }

        if trimmed.starts_with('{') {
            let val: Value = serde_json::from_str(trimmed).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_TRAE_JSON_INVALID|{e}"),
            })?;

            if let Some(obj) = val.as_object() {
                if obj.keys().any(|k| k.starts_with("iCubeAuthInfo://")) {
                    let entries = Self::parse_auth_entries_from_storage(&val)?;
                    let (uid, name, email, token_opt, refresh_opt) =
                        Self::extract_identity_from_auth_entries(self.tool_id(), &entries);
                    let entries_bytes =
                        serde_json::to_vec(&entries).map_err(|e| AdapterError::Unified {
                            code: UnifiedErrorCode::InternalError,
                            message: e.to_string(),
                        })?;
                    let mut files = HashMap::new();
                    files.insert(SNAPSHOT_AUTH_KEY.to_string(), BASE64.encode(entries_bytes));
                    if let Some(tok) = token_opt {
                        files.insert(
                            DECRYPTED_TOKEN_FILE.to_string(),
                            BASE64.encode(tok.as_bytes()),
                        );
                    }
                    if let Some(rt) = refresh_opt {
                        files.insert(
                            DECRYPTED_REFRESH_TOKEN_FILE.to_string(),
                            BASE64.encode(rt.as_bytes()),
                        );
                    }
                    let server_entries = Self::collect_server_entries(&val);
                    if !server_entries.is_empty() {
                        if let Ok(server_bytes) = serde_json::to_vec(&server_entries) {
                            files.insert(
                                SNAPSHOT_SERVERDATA_KEY.to_string(),
                                BASE64.encode(server_bytes),
                            );
                        }
                    }
                    return Ok(CredentialEnvelope {
                        tool_id: self.tool_id().to_string(),
                        uid,
                        display_name: name,
                        display_email: email,
                        payload: CredentialPayload::LocalSnapshot { files },
                    });
                }
            }

            let token = val
                .get("token")
                .or_else(|| val.get("accessToken"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_TRAE_JSON_MISSING_TOKEN".into(),
                })?;

            let claims = Self::extract_jwt_claims(token);
            let uid = val
                .get("userId")
                .or_else(|| val.get("uid"))
                .or_else(|| val.get("user_id"))
                .and_then(crate::adapter::common::json_uid_to_string)
                .or_else(|| {
                    claims.as_ref().and_then(|c| {
                        c.get("userId")
                            .or_else(|| c.get("sub"))
                            .or_else(|| c.get("uid"))
                            .and_then(crate::adapter::common::json_uid_to_string)
                    })
                })
                .unwrap_or_else(|| Self::hash_fallback_uid(self.tool_id(), token));

            let email = val
                .get("email")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| {
                    claims
                        .as_ref()
                        .and_then(|c| c.get("email").and_then(|v| v.as_str()))
                        .map(|s| s.to_string())
                });

            let name = val
                .get("name")
                .or_else(|| val.get("nickName"))
                .or_else(|| val.get("nickname"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    claims.as_ref().and_then(|c| {
                        c.get("name")
                            .or_else(|| c.get("nickname"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                    })
                });

            return Ok(CredentialEnvelope {
                tool_id: self.tool_id().to_string(),
                uid,
                display_name: name,
                display_email: email,
                payload: CredentialPayload::Token {
                    access_token: token.to_string(),
                    refresh_token: val
                        .get("refreshToken")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    expires_at: claims
                        .as_ref()
                        .and_then(|c| c.get("exp").and_then(|v| v.as_i64())),
                    extra: HashMap::new(),
                },
            });
        }

        let clean_token = trimmed
            .strip_prefix("Cloud-IDE-JWT ")
            .or_else(|| trimmed.strip_prefix("Bearer "))
            .unwrap_or(trimmed)
            .trim()
            .to_string();
        if clean_token.is_empty() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_TRAE_TOKEN_EMPTY".into(),
            });
        }

        let claims = Self::extract_jwt_claims(&clean_token);
        let uid = claims
            .as_ref()
            .and_then(|c| {
                c.get("userId")
                    .or_else(|| c.get("sub"))
                    .or_else(|| c.get("uid"))
                    .and_then(crate::adapter::common::json_uid_to_string)
            })
            .unwrap_or_else(|| Self::hash_fallback_uid(self.tool_id(), &clean_token));

        let email = claims
            .as_ref()
            .and_then(|c| c.get("email").and_then(|v| v.as_str()))
            .map(|s| s.to_string());

        let name = claims.as_ref().and_then(|c| {
            c.get("name")
                .or_else(|| c.get("nickname"))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });

        let expires_at = claims
            .as_ref()
            .and_then(|c| c.get("exp").and_then(|v| v.as_i64()));

        Ok(CredentialEnvelope {
            tool_id: self.tool_id().to_string(),
            uid,
            display_name: name,
            display_email: email,
            payload: CredentialPayload::Token {
                access_token: clean_token,
                refresh_token: None,
                expires_at,
                extra: HashMap::new(),
            },
        })
    }

    async fn inspect_quota(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let (token_opt, is_encrypted_local) = self.extract_token_from_cred(cred);

        if let Some(token) = token_opt {
            let device = self.device_from_cred(cred);
            if let Some(claims) = Self::extract_jwt_claims(&token) {
                if let Some(exp) = claims.get("exp").and_then(|v| v.as_i64()) {
                    if exp <= Utc::now().timestamp() {
                        return Err(AdapterError::Unified {
                            code: UnifiedErrorCode::AuthExpired,
                            message: "ERR_TRAE_TOKEN_EXPIRED".into(),
                        });
                    }
                }
            }

            let mut quota = self.fetch_entitlement_quota(&token, device.clone()).await?;
            if self.is_cn {
                match self.fetch_checkin_status(&token, device).await {
                    Ok((cs, _)) => quota.claim_status = cs,
                    Err(
                        e @ AdapterError::Unified {
                            code: UnifiedErrorCode::AuthExpired,
                            ..
                        },
                    ) => {
                        return Err(e);
                    }
                    Err(
                        e @ AdapterError::Unified {
                            code: UnifiedErrorCode::RateLimited | UnifiedErrorCode::RiskTriggered,
                            ..
                        },
                    ) => {
                        return Err(e);
                    }
                    Err(_) => quota.claim_status = ClaimStatus::Unknown,
                }
            }
            return Ok(quota);
        }

        Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: if is_encrypted_local {
                "ERR_TRAE_LOCAL_SESSION_NO_ONLINE_TOKEN".into()
            } else {
                "ERR_TRAE_MISSING_ONLINE_TOKEN".into()
            },
        })
    }

    async fn claim_daily(
        &self,
        cred: &CredentialEnvelope,
        precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        if !self.is_cn {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::UnsupportedCapability,
                message: "ERR_TRAE_INTL_CLAIM_UNSUPPORTED".into(),
            });
        }

        let (token_opt, _) = self.extract_token_from_cred(cred);
        let token = token_opt.ok_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_TRAE_MISSING_CLAIM_TOKEN".into(),
        })?;
        // 账号自带设备身份（多设备方案）；无则回退本机整机设备
        let device = self.device_from_cred(cred);

        // 调度器已完成幂等前置查时直接复用快照，避免重复请求平台
        let (current_status, credits_hint) = match precheck {
            Some(q) => (q.claim_status.clone(), None),
            None => self.fetch_checkin_status(&token, device.clone()).await?,
        };
        if current_status == ClaimStatus::Claimed {
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                reward: None,
                updated_quota: match precheck {
                    Some(q) => Some(q.clone()),
                    None => self.inspect_quota(cred).await.ok(),
                },
            });
        }
        if current_status == ClaimStatus::Unsupported {
            return Ok(ClaimResult {
                claimed: false,
                follow_up: crate::adapter::ClaimFollowUp::None,
                reward_summary: "ERR_CLAIM_NOT_SUPPORTED".into(),
                reward: None,
                updated_quota: None,
            });
        }
        if current_status != ClaimStatus::Available {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "ERR_TRAE_CN_CLAIM_STATUS_UNKNOWN".into(),
            });
        }

        let url = format!(
            "{}/trae/api/v2/ug/checkin_credits/claim",
            self.base_api_url()
        );
        let headers = self.build_api_headers(&token, device.clone())?;
        // 签到下单强依赖设备标识：缺少时请求必然返回 9004，提前给出可操作提示
        if !headers.contains_key("x-device-id") {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: "ERR_TRAE_CN_DEVICE_ID_MISSING".into(),
            });
        }
        let resp = self
            .http
            .post(&url)
            .headers(headers)
            .json(&serde_json::json!({ "req_source": 1 }))
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_TRAE_CN_CLAIM_REQUEST_FAILED|{}", e.without_url()),
            })?;

        let status = resp.status();
        if !status.is_success() {
            // 400/409 可能承载"今日已签"幂等响应，先识别再走通用错误
            if status.as_u16() == 400 || status.as_u16() == 409 {
                let err_text = resp.text().await.unwrap_or_default();
                if crate::adapter::common::is_idempotent_claimed_phrase(&err_text) {
                    let mut refreshed = match self.inspect_quota(cred).await {
                        Ok(q) => q,
                        Err(_) => precheck.cloned().unwrap_or(QuotaSnapshot {
                            plan_name: None,
                            claim_status: ClaimStatus::Claimed,
                            buckets: Vec::new(),
                            fetched_at: Utc::now().to_rfc3339(),
                        }),
                    };
                    refreshed.claim_status = ClaimStatus::Claimed;
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::None,
                        reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                        reward: None,
                        updated_quota: Some(refreshed),
                    });
                }
            }
            return Err(map_http_status(status, "ERR_TRAE_CN_CTX_CLAIM"));
        }

        let body: Value = resp.json().await.map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_TRAE_CN_CLAIM_PARSE_FAILED|{e}"),
        })?;
        let Some(code) = body.get("code").and_then(|v| v.as_i64()) else {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: "ERR_TRAE_CN_CLAIM_MISSING_STATUS_CODE".into(),
            });
        };
        if code != 0 {
            // 9095：同一设备每天仅能签到一次，其他账号再签会命中该业务码
            if code == CLAIM_CODE_DEVICE_ALREADY_CHECKED_IN {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::DeviceDailyLimitReached,
                    message: "ERR_TRAE_CN_DEVICE_DAILY_LIMIT".into(),
                });
            }
            if let Some(err) =
                crate::adapter::common::map_business_code(code, "ERR_TRAE_CN_CTX_CLAIM")
            {
                return Err(err);
            }
            let msg = body
                .get("message")
                .or_else(|| body.get("msg"))
                .and_then(|v| v.as_str())
                .unwrap_or("ERR_TRAE_CN_CLAIM_FAILED");
            if crate::adapter::common::is_idempotent_claimed_phrase(msg) {
                let mut refreshed = match self.inspect_quota(cred).await {
                    Ok(q) => q,
                    Err(_) => precheck.cloned().unwrap_or(QuotaSnapshot {
                        plan_name: None,
                        claim_status: ClaimStatus::Claimed,
                        buckets: Vec::new(),
                        fetched_at: Utc::now().to_rfc3339(),
                    }),
                };
                refreshed.claim_status = ClaimStatus::Claimed;
                return Ok(ClaimResult {
                    claimed: false,
                    follow_up: crate::adapter::ClaimFollowUp::None,
                    reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                    reward: None,
                    updated_quota: Some(refreshed),
                });
            }
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_TRAE_CN_CLAIM_ERROR|{code}: {msg}"),
            });
        }

        let gained_opt = body
            .pointer("/data/credits")
            .or_else(|| body.get("credits"))
            .and_then(|v| v.as_i64())
            .or(credits_hint);
        let refreshed =
            Self::merge_post_claim_quota(self.inspect_quota(cred).await.ok(), precheck, true);
        let reward_summary = match gained_opt {
            Some(g) => format!("ERR_TRAE_CN_CLAIM_SUCCESS|{g}"),
            None => "ERR_CLAIM_COMPLETED".to_string(),
        };

        Ok(ClaimResult {
            claimed: true,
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

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        let (auth_entries, server_entries, snapshot_vscdb): (
            Map<String, Value>,
            Option<Map<String, Value>>,
            Option<Map<String, Value>>,
        ) = match &cred.payload {
            CredentialPayload::LocalSnapshot { files } => {
                let b64 = files
                    .get(SNAPSHOT_AUTH_KEY)
                    .ok_or_else(|| AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_TRAE_SNAPSHOT_MISSING_AUTH_ENTRY".into(),
                    })?;
                let bytes = BASE64.decode(b64).map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: format!("ERR_TRAE_SNAPSHOT_DECODE_FAILED|{e}"),
                })?;
                let mut entries: Map<String, Value> =
                    serde_json::from_slice(&bytes).map_err(|e| AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: format!("ERR_TRAE_SNAPSHOT_DESERIALIZE_FAILED|{e}"),
                    })?;
                // 切号必须使用刷新后的权威 token：`refresh_credential_inner` 只更新
                // decrypted_token.txt / decrypted_refresh_token.txt，并不回写旧的
                // icube_auth_entries.json。若继续写旧快照，客户端会拿到已轮换失效的
                // refreshToken，启动后直接跳「重新登录」。此处用最新 token 重建主条目，
                // 构造失败时保留旧快照，避免阻断切号。
                if let Some(fresh_token) = files
                    .get(DECRYPTED_TOKEN_FILE)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                {
                    let fresh_refresh = files
                        .get(DECRYPTED_REFRESH_TOKEN_FILE)
                        .and_then(|b64| BASE64.decode(b64).ok())
                        .and_then(|bytes| String::from_utf8(bytes).ok())
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty());
                    let exp = Self::extract_jwt_claims(&fresh_token)
                        .and_then(|c| c.get("exp").and_then(|v| v.as_i64()));
                    // 定位客户端实际使用的登录条目：优先标准主键，否则取首个非设备/非
                    // usertag 的认证条目，避免在非标准 profile 上凭空插入第二个主键。
                    let primary_key = entries
                        .keys()
                        .find(|k| k.as_str() == PRIMARY_AUTH_KEY)
                        .cloned()
                        .or_else(|| {
                            entries
                                .keys()
                                .find(|k| {
                                    !k.starts_with(DEVICE_CRED_PREFIX) && k.as_str() != USERTAG_KEY
                                })
                                .cloned()
                        });
                    if let Some(primary_key) = primary_key {
                        // 优先在原条目上只替换 token 相关字段，保留客户端自有的 host /
                        // userRegion / account.* 等字段；原条目无法解析时再退回精简构造器。
                        let payload = entries
                            .get(&primary_key)
                            .and_then(|old| {
                                Self::patch_primary_auth_entry(
                                    old,
                                    &fresh_token,
                                    fresh_refresh.as_deref(),
                                    exp,
                                )
                            })
                            .or_else(|| {
                                self.build_token_auth_entry(
                                    cred,
                                    &fresh_token,
                                    fresh_refresh.as_deref(),
                                    exp,
                                )
                                .ok()
                            });
                        if let Some(payload) = payload {
                            let entry_val = if self.is_cn {
                                Self::encrypt_tc_string(&payload.to_string())
                                    .unwrap_or_else(|| payload.to_string())
                            } else {
                                payload.to_string()
                            };
                            entries.insert(primary_key, Value::String(entry_val));
                        }
                    }
                }
                let server = files
                    .get(SNAPSHOT_SERVERDATA_KEY)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok());
                let vscdb = files
                    .get(SNAPSHOT_VSCDB_KEY)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| serde_json::from_slice::<Map<String, Value>>(&bytes).ok());
                (entries, server, vscdb)
            }
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                ..
            } => {
                let payload = self.build_token_auth_entry(
                    cred,
                    access_token,
                    refresh_token.as_deref(),
                    *expires_at,
                )?;
                let entry_val = if self.is_cn {
                    Self::encrypt_tc_string(&payload.to_string())
                        .unwrap_or_else(|| payload.to_string())
                } else {
                    payload.to_string()
                };
                let mut map = Map::new();
                map.insert(PRIMARY_AUTH_KEY.to_string(), Value::String(entry_val));
                (map, None, None)
            }
            CredentialPayload::Cookies { .. } => {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::UnsupportedCapability,
                    message: "ERR_TRAE_COOKIE_SWITCH_UNSUPPORTED".into(),
                });
            }
        };

        let config_dir =
            host.client_config_dir(self.tool_id())
                .map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: e.to_string(),
                })?;
        std::fs::create_dir_all(&config_dir).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_TRAE_CONFIG_DIR_CREATE_FAILED|{e}"),
        })?;

        let storage_path = config_dir.join(STORAGE_JSON);
        let mut root_obj = if storage_path.is_file() {
            let existing = std::fs::read(&storage_path).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_TRAE_EXISTING_STORAGE_READ_FAILED|{e}"),
            })?;
            let parsed =
                serde_json::from_slice::<Value>(&existing).map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: format!("ERR_TRAE_EXISTING_STORAGE_PARSE_FAILED|{e}"),
                })?;
            parsed
                .as_object()
                .cloned()
                .ok_or_else(|| AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: "ERR_TRAE_EXISTING_STORAGE_ROOT_NOT_OBJECT".into(),
                })?
        } else {
            Map::new()
        };

        // 仅清理并替换账号级登录态；设备密钥（icube-dc）与 usertag 属于本机，
        // 切号时必须保留本机条目并过滤外部快照里的 icube-dc:*，避免污染本机设备身份
        let preserved: Vec<(String, Value)> = root_obj
            .iter()
            .filter(|(k, _)| k.starts_with(DEVICE_CRED_PREFIX) || k.as_str() == USERTAG_KEY)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        root_obj.retain(|k, _| !k.starts_with("iCubeAuthInfo://"));
        for (k, v) in preserved {
            root_obj.insert(k, v);
        }
        for (k, v) in &auth_entries {
            if k.starts_with(DEVICE_CRED_PREFIX)
                || (k.as_str() == USERTAG_KEY && root_obj.contains_key(USERTAG_KEY))
            {
                continue;
            }
            root_obj.insert(k.clone(), v.clone());
        }
        Self::apply_server_entries(&mut root_obj, server_entries);

        let serialized =
            serde_json::to_vec_pretty(&root_obj).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;

        crate::adapter::write_private_file_atomic(&storage_path, &serialized)?;

        // 以最终 storage.json 中的账号态为准覆盖 vscdb，同时保留快照里的历史非设备条目
        let mut vscdb_entries = snapshot_vscdb.unwrap_or_default();
        vscdb_entries.retain(|k, _| {
            !k.starts_with(DEVICE_CRED_PREFIX)
                && !(k.as_str() == USERTAG_KEY && root_obj.contains_key(USERTAG_KEY))
        });
        for (k, v) in root_obj
            .iter()
            .filter(|(k, _)| k.starts_with("iCubeAuthInfo://"))
        {
            vscdb_entries.insert(k.clone(), v.clone());
        }
        Self::apply_vscdb_auth_entries(&config_dir.join(STATE_VSCDB), &vscdb_entries)?;

        Ok(())
    }

    async fn backup_session(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<crate::adapter::SessionBackup, AdapterError> {
        let config_dir =
            host.client_config_dir(self.tool_id())
                .map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: e.to_string(),
                })?;
        crate::adapter::backup_files(&[
            config_dir.join(STORAGE_JSON),
            config_dir.join(STATE_VSCDB),
            config_dir.join(format!("{STATE_VSCDB}-wal")),
            config_dir.join(format!("{STATE_VSCDB}-shm")),
            config_dir.join(format!("{STATE_VSCDB}-journal")),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows 设备指纹要原样进 HTTP header，因此只允许 ASCII，且 OS 版本必须以
    /// `Windows` 开头。回归：早期实现仅在 macOS 上探测，其他平台返回 None，调用方
    /// 又回落成 Apple/macOS，导致 Windows 请求同时声明 win 平台与 Apple 品牌。
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_device_fingerprint_is_ascii_when_available() {
        if let Some(brand) = TraeAdapter::detect_device_brand() {
            assert!(!brand.trim().is_empty());
            assert!(brand.is_ascii(), "device brand must be ASCII: {brand}");
        }
        if let Some(os_version) = TraeAdapter::detect_os_version() {
            assert!(
                os_version.is_ascii(),
                "os version must be ASCII: {os_version}"
            );
            assert!(os_version.starts_with("Windows"), "got: {os_version}");
        }
    }

    struct TestHost(std::path::PathBuf);

    #[async_trait]
    impl PlatformHost for TestHost {
        fn qwitch_data_dir(&self) -> Result<std::path::PathBuf, crate::platform::HostError> {
            Ok(self.0.clone())
        }
        fn client_config_dir(
            &self,
            _tool_id: &str,
        ) -> Result<std::path::PathBuf, crate::platform::HostError> {
            Ok(self.0.clone())
        }
        fn detect_client_executable(&self, _tool_id: &str) -> Option<std::path::PathBuf> {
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
            _executable: &std::path::Path,
            _args: &[String],
        ) -> Result<(), crate::platform::HostError> {
            Ok(())
        }
        fn get_or_create_master_key(
            &self,
            _expectation: &crate::platform::KeyExpectation,
        ) -> Result<[u8; 32], crate::platform::HostError> {
            Ok([0u8; 32])
        }
        fn set_launch_at_login(&self, _enabled: bool) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn trae_checkin_parser_is_fail_closed_when_fields_missing() {
        let missing = serde_json::json!({ "code": 0, "data": { "enable": true } });
        let (cs, _) = TraeAdapter::parse_checkin_status_from_body(&missing).unwrap();
        assert_eq!(cs, ClaimStatus::Unknown);

        let avail = serde_json::json!({ "code": 0, "data": { "checked_in": false, "enable": true, "credits": 50 } });
        let (cs2, cr2) = TraeAdapter::parse_checkin_status_from_body(&avail).unwrap();
        assert_eq!(cs2, ClaimStatus::Available);
        assert_eq!(cr2, Some(50));

        let disabled = serde_json::json!({ "code": 0, "data": { "enable": false } });
        let (cs3, _) = TraeAdapter::parse_checkin_status_from_body(&disabled).unwrap();
        assert_eq!(cs3, ClaimStatus::Unsupported);

        let err_body = serde_json::json!({ "code": 401, "message": "Token expired" });
        assert!(matches!(
            TraeAdapter::parse_checkin_status_from_body(&err_body),
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn trae_corrupt_storage_json_aborts_apply_session_and_missing_token_errors() {
        let adapter = TraeAdapter::new(true);
        assert!(adapter
            .manifest()
            .capabilities
            .auth_methods
            .contains(&AuthMethod::TokenPaste));

        // 无法解出 Token 时不伪造 100% session_health 快照
        let mut files = HashMap::new();
        files.insert(
            SNAPSHOT_AUTH_KEY.to_string(),
            BASE64.encode(br#"{"iCubeAuthInfo://icube.cloudide":"encrypted-unreadable"}"#),
        );
        let no_tok_cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "trae_cn_123".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        assert!(matches!(
            adapter.inspect_quota(&no_tok_cred).await,
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                ..
            })
        ));

        // parse_manual_token 支持数字型 userId
        let numeric_json = serde_json::json!({ "token": "tok-abc-123", "userId": 424242 });
        let parsed = adapter
            .parse_manual_token(&numeric_json.to_string())
            .await
            .expect("numeric userId");
        assert_eq!(parsed.uid, "424242");

        // 现有 storage.json 损坏时不得覆盖为 {}
        let dir = std::env::temp_dir().join(format!("qwitch_trae_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(STORAGE_JSON), b"{corrupt json").unwrap();
        let host = TestHost(dir.clone());
        let tok_cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u_1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok-1".to_string(),
                refresh_token: None,
                // 有效期内才进入 storage.json 读取路径，保持"损坏配置中止切号"的测试意图
                expires_at: Some(Utc::now().timestamp() + 3600),
                extra: HashMap::new(),
            },
        };
        assert!(adapter.apply_session(&host, &tok_cred).await.is_err());
        assert_eq!(
            std::fs::read(dir.join(STORAGE_JSON)).unwrap(),
            b"{corrupt json"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trae_token_auth_entry_matches_client_required_fields() {
        let adapter = TraeAdapter::new(true);
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "3704729780097880".to_string(),
            display_name: Some("lemontree".to_string()),
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE3OTYwMDU1MzR9.sig".to_string(),
                refresh_token: None,
                expires_at: Some(1796005534),
                extra: HashMap::new(),
            },
        };
        let entry = adapter
            .build_token_auth_entry(
                &cred,
                "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE3OTYwMDU1MzR9.sig",
                None,
                Some(1796005534),
            )
            .expect("token entry");
        // 客户端以 expiredAt 判定是否已登录，缺失会直接回到登录页
        assert_eq!(
            entry.get("expiredAt").and_then(|v| v.as_str()),
            Some("2026-11-30T02:25:34.000Z")
        );
        assert_eq!(
            entry.pointer("/account/scope").and_then(|v| v.as_str()),
            Some("marscode")
        );
        assert_eq!(
            entry
                .pointer("/userRegion/_aiRegion")
                .and_then(|v| v.as_str()),
            Some("CN")
        );
        assert_eq!(
            entry.get("host").and_then(|v| v.as_str()),
            Some("https://api.trae.cn")
        );

        // 无 exp 的 Token 必须失败，避免写入客户端无法识别的登录态
        let no_exp = adapter
            .build_token_auth_entry(&cred, "opaque-token", None, None)
            .unwrap_err();
        assert!(matches!(
            no_exp,
            AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                ..
            }
        ));
    }

    #[test]
    fn trae_device_id_and_server_entries_helpers() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_dev_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = serde_json::json!({
            "iCubeAuthInfo://icube-dc:93900972767536": "dc",
            "iCubeAuthInfo://icube.cloudide": "auth",
            "iCubeServerData://icube.cloudide": "{\"entitlementInfo\":{}}",
            "iCubeLastVersion": "3.4.22"
        });
        std::fs::write(dir.join(STORAGE_JSON), storage.to_string()).unwrap();
        assert_eq!(
            TraeAdapter::device_id_from_storage(&dir.join(STORAGE_JSON)).as_deref(),
            Some("93900972767536")
        );

        let root = serde_json::from_value::<Value>(storage).unwrap();
        let server = TraeAdapter::collect_server_entries(&root);
        assert_eq!(server.len(), 1);
        assert!(server.contains_key("iCubeServerData://icube.cloudide"));

        let mut merged = Map::new();
        merged.insert(
            "iCubeServerData://icube.cloudide".to_string(),
            Value::String("stale".into()),
        );
        merged.insert("keep".to_string(), Value::Bool(true));
        TraeAdapter::apply_server_entries(&mut merged, Some(server));
        assert_eq!(
            merged.get("iCubeServerData://icube.cloudide"),
            root.get("iCubeServerData://icube.cloudide")
        );
        assert_eq!(merged.get("keep"), Some(&Value::Bool(true)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trae_device_headers_resolve_from_local_storage() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_hdr_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(STORAGE_JSON),
            serde_json::json!({
                "iCubeAuthInfo://icube-dc:93900972767536": "dc",
                "iCubeAuthInfo://icube.cloudide": "auth"
            })
            .to_string(),
        )
        .unwrap();

        let adapter = TraeAdapter::with_host(true, Arc::new(TestHost(dir.clone())));
        let headers = adapter.build_api_headers("tok", None).expect("headers");
        assert_eq!(
            headers.get("x-device-id").and_then(|v| v.to_str().ok()),
            Some("93900972767536")
        );
        assert_eq!(
            headers.get("x-device-type").and_then(|v| v.to_str().ok()),
            Some(TraeAdapter::device_type_tag())
        );
        assert_eq!(
            headers.get("x-user-region").and_then(|v| v.to_str().ok()),
            Some("CN")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trae_per_account_device_headers_and_key() {
        let adapter = TraeAdapter::new(true);
        let identity = serde_json::json!({
            "device_id": "55500011122233",
            "device_brand": "MacBookPro18,3",
            "device_type": "mac",
            "os_version": "macOS 14.2.1",
            "app_version": "3.4.22"
        });
        let mut files = HashMap::new();
        files.insert(
            DEVICE_SNAPSHOT_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&identity).unwrap()),
        );
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u_per_acc".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };

        // 1) 账号设备身份被正确解析
        let dev = adapter.device_from_cred(&cred).expect("device from cred");
        assert_eq!(dev.device_id, "55500011122233");
        assert_eq!(dev.device_type, "mac");

        // 2) 组装请求头时用的是账号设备，而非本机整机设备
        let headers = adapter
            .build_api_headers("tok", adapter.device_from_cred(&cred))
            .expect("headers");
        assert_eq!(
            headers.get("x-device-id").and_then(|v| v.to_str().ok()),
            Some("55500011122233")
        );
        assert_eq!(
            headers.get("x-device-brand").and_then(|v| v.to_str().ok()),
            Some("MacBookPro18,3")
        );

        // 3) 每账号设备 key 稳定；不同设备 -> 不同 key（互不熔断）
        let k1 = adapter.daily_claim_device_key_for(&cred).expect("key");
        assert_eq!(k1, adapter.daily_claim_device_key_for(&cred).expect("key"));
        let mut files2 = HashMap::new();
        files2.insert(
            DEVICE_SNAPSHOT_KEY.to_string(),
            BASE64.encode(
                serde_json::to_vec(&serde_json::json!({"device_id":"99988877766655"})).unwrap(),
            ),
        );
        let cred2 = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u2".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files: files2 },
        };
        assert_ne!(
            k1,
            adapter.daily_claim_device_key_for(&cred2).expect("key2")
        );
    }

    #[tokio::test]
    async fn trae_token_switch_writes_complete_session_and_preserves_device_entries() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_switch_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let existing = serde_json::json!({
            "iCubeAuthInfo://icube-dc:93900972767536": "dc-keep",
            "iCubeAuthInfo://usertag": "usertag-keep",
            "iCubeAuthInfo://icube.cloudide": "old-primary",
            "iCubeServerData://icube.cloudide": "stale-server",
            "editor.fontSize": 14
        });
        std::fs::write(dir.join(STORAGE_JSON), existing.to_string()).unwrap();

        let adapter = TraeAdapter::new(true);
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "3704729780097880".to_string(),
            display_name: Some("lemontree".to_string()),
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE3OTYwMDU1MzR9.sig".to_string(),
                refresh_token: None,
                expires_at: Some(1796005534),
                extra: HashMap::new(),
            },
        };
        adapter
            .apply_session(&TestHost(dir.clone()), &cred)
            .await
            .expect("token switch");

        let root: Value = serde_json::from_slice(&std::fs::read(dir.join(STORAGE_JSON)).unwrap())
            .expect("storage json");
        // 设备密钥与 usertag 保留，账号级登录态被替换
        assert_eq!(
            root.get("iCubeAuthInfo://icube-dc:93900972767536"),
            Some(&Value::String("dc-keep".into()))
        );
        assert_eq!(
            root.get("iCubeAuthInfo://usertag"),
            Some(&Value::String("usertag-keep".into()))
        );
        // 旧账号的套餐/签到缓存必须清掉，避免新账号启动时展示旧数据
        assert!(root.get("iCubeServerData://icube.cloudide").is_none());
        assert_eq!(root.get("editor.fontSize"), Some(&Value::from(14)));

        let primary = root
            .get(PRIMARY_AUTH_KEY)
            .and_then(|v| v.as_str())
            .expect("primary auth");
        let decoded = TraeAdapter::decrypt_tc_string(primary).expect("decrypt auth entry");
        assert_eq!(
            decoded.get("expiredAt").and_then(|v| v.as_str()),
            Some("2026-11-30T02:25:34.000Z")
        );
        assert_eq!(
            decoded.pointer("/account/scope").and_then(|v| v.as_str()),
            Some("marscode")
        );
        let release_at = decoded
            .get("tokenReleaseAt")
            .and_then(|v| v.as_str())
            .expect("tokenReleaseAt must be updated");
        assert_ne!(release_at, "2020-01-01T00:00:00.000Z");
        assert!(decoded.get("refreshExpiredAt").is_none());
        assert_eq!(
            decoded.get("userId").and_then(|v| v.as_str()),
            Some("3704729780097880")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn protocol_fixture_trae_quota_matches_golden() {
        use crate::protocol_fixtures::{
            assert_protocol_golden, normalize_quota, pretty_json, read_protocol_json,
        };

        let body = read_protocol_json("quota/upstream/trae_cn.json");
        let snap = TraeAdapter::parse_entitlement_quota_body(&body).expect("解析 Trae 额度样本");
        assert_protocol_golden(
            "quota/trae_cn.golden.json",
            &pretty_json(&normalize_quota(&snap)),
        );
    }

    #[test]
    fn trae_entitlement_allows_zero_credit_account_and_rejects_empty_schema() {
        let zero_body = serde_json::json!({
            "code": 0,
            "usage_summary": { "consumed_amount": 0, "total_amount": 0 },
            "user_entitlement_pack_list": [],
            "total_balance": 0
        });
        let snap = TraeAdapter::parse_entitlement_quota_body(&zero_body)
            .expect("zero credit must succeed");
        assert_eq!(snap.buckets.len(), 1);
        assert_eq!(snap.buckets[0].total, 0.0);
        assert_eq!(snap.buckets[0].remaining, 0.0);

        let empty_body = serde_json::json!({ "code": 0 });
        assert!(TraeAdapter::parse_entitlement_quota_body(&empty_body).is_err());
    }

    #[tokio::test]
    async fn trae_external_snapshot_switch_does_not_leak_foreign_device_key() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_ext_sw_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let existing = serde_json::json!({
            "iCubeAuthInfo://icube-dc:93900972767536": "local-dc",
            "iCubeAuthInfo://usertag": "local-usertag",
            "iCubeAuthInfo://icube.cloudide": "old-local-auth"
        });
        std::fs::write(dir.join(STORAGE_JSON), existing.to_string()).unwrap();

        let ext_entries = serde_json::json!({
            "iCubeAuthInfo://icube-dc:11100022233344": "foreign-dc",
            "iCubeAuthInfo://usertag": "foreign-usertag",
            "iCubeAuthInfo://icube.cloudide": "foreign-auth-entry"
        });
        let mut files = HashMap::new();
        files.insert(
            SNAPSHOT_AUTH_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&ext_entries).unwrap()),
        );
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u_foreign".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };

        let adapter = TraeAdapter::new(true);
        adapter
            .apply_session(&TestHost(dir.clone()), &cred)
            .await
            .expect("apply external snapshot");

        let root: Value = serde_json::from_slice(&std::fs::read(dir.join(STORAGE_JSON)).unwrap())
            .expect("storage json");
        assert_eq!(
            root.get("iCubeAuthInfo://icube-dc:93900972767536"),
            Some(&Value::String("local-dc".into()))
        );
        assert!(
            root.get("iCubeAuthInfo://icube-dc:11100022233344")
                .is_none(),
            "foreign icube-dc key must not pollute local storage.json"
        );
        assert_eq!(
            root.get("iCubeAuthInfo://usertag"),
            Some(&Value::String("local-usertag".into()))
        );
        assert_eq!(
            root.get(PRIMARY_AUTH_KEY),
            Some(&Value::String("foreign-auth-entry".into()))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn trae_snapshot_switch_prefers_refreshed_decrypted_token() {
        let dir =
            std::env::temp_dir().join(format!("qwitch_trae_fresh_sw_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(STORAGE_JSON),
            serde_json::json!({
                "iCubeAuthInfo://icube-dc:93900972767536": "dc-keep",
                "iCubeAuthInfo://usertag": "usertag-keep",
                "iCubeAuthInfo://icube.cloudide": "stale-primary"
            })
            .to_string(),
        )
        .unwrap();

        // 快照仍停留在旧登录态；刷新后的权威 token 只存在于 decrypted_token.txt。
        let stale_payload = serde_json::json!({
            "token": "stale-token",
            "refreshToken": "stale-refresh",
            "expiredAt": "2020-01-01T00:00:00.000Z",
            "tokenReleaseAt": "2020-01-01T00:00:00.000Z",
            "refreshExpiredAt": "2020-02-01T00:00:00.000Z",
            "host": "https://client.example",
            "userId": "3704729780097880",
            "account": { "scope": "marscode" }
        });
        let stale_entry = TraeAdapter::encrypt_tc_string(&stale_payload.to_string()).unwrap();
        let snapshot_entries = serde_json::json!({
            "iCubeAuthInfo://icube.cloudide": stale_entry
        });
        let fresh_token = "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE3OTYwMDU1MzR9.fresh";
        let mut files = HashMap::new();
        files.insert(
            SNAPSHOT_AUTH_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&snapshot_entries).unwrap()),
        );
        files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode(fresh_token.as_bytes()),
        );
        files.insert(
            DECRYPTED_REFRESH_TOKEN_FILE.to_string(),
            BASE64.encode(b"fresh-refresh"),
        );
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "3704729780097880".to_string(),
            display_name: Some("lemontree".to_string()),
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };

        TraeAdapter::new(true)
            .apply_session(&TestHost(dir.clone()), &cred)
            .await
            .expect("snapshot switch");

        let root: Value = serde_json::from_slice(&std::fs::read(dir.join(STORAGE_JSON)).unwrap())
            .expect("storage json");
        let primary = root
            .get(PRIMARY_AUTH_KEY)
            .and_then(|v| v.as_str())
            .expect("primary auth");
        let decoded = TraeAdapter::decrypt_tc_string(primary).expect("decrypt auth entry");
        assert_eq!(
            decoded.get("token").and_then(|v| v.as_str()),
            Some(fresh_token),
            "切号必须写入刷新后的新 token，而不是旧快照"
        );
        assert_eq!(
            decoded.get("refreshToken").and_then(|v| v.as_str()),
            Some("fresh-refresh")
        );
        // 客户端原始主条目里的其它字段必须保留，不能被精简构造器抹掉
        assert_eq!(
            decoded.get("host").and_then(|v| v.as_str()),
            Some("https://client.example")
        );
        assert_eq!(
            decoded.pointer("/account/scope").and_then(|v| v.as_str()),
            Some("marscode")
        );
        let release_at = decoded
            .get("tokenReleaseAt")
            .and_then(|v| v.as_str())
            .expect("tokenReleaseAt must be updated");
        assert_ne!(release_at, "2020-01-01T00:00:00.000Z");
        assert!(decoded.get("refreshExpiredAt").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_auth_entries_rejects_logged_out_device_only_storage() {
        let logged_out = serde_json::json!({
            "iCubeAuthInfo://icube-dc:93900972767536": "local-dc",
            "iCubeAuthInfo://usertag": "local-usertag"
        });
        assert!(matches!(
            TraeAdapter::parse_auth_entries_from_storage(&logged_out),
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn trae_refresh_exchanges_token_forces_fresh_and_maps_400_to_expired() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let adapter = TraeAdapter::with_api_base(true, server.uri());

        let fresh_cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "tr-1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "jwt-1".into(),
                refresh_token: Some("rt-1".into()),
                expires_at: Some(Utc::now().timestamp() + 3600),
                extra: HashMap::new(),
            },
        };
        assert!(adapter
            .refresh_credential(&fresh_cred)
            .await
            .expect("fresh skip")
            .is_none());

        let near_cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "tr-1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "jwt-1".into(),
                refresh_token: Some("rt-1".into()),
                expires_at: Some(Utc::now().timestamp() + 60),
                extra: HashMap::new(),
            },
        };
        let next_exp = Utc::now().timestamp() + 86_400;
        Mock::given(method("POST"))
            .and(path("/cloudide/api/v3/trae/oauth/ExchangeToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "Result": {
                    "Token": "jwt-2",
                    "RefreshToken": "rt-2",
                    "TokenExpireAt": next_exp
                }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let updated = adapter
            .refresh_credential(&near_cred)
            .await
            .expect("exchange ok")
            .expect("updated envelope");
        match &updated.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                ..
            } => {
                assert_eq!(access_token, "jwt-2");
                assert_eq!(refresh_token.as_deref(), Some("rt-2"));
                assert_eq!(*expires_at, Some(next_exp));
            }
            _ => panic!("expected Token"),
        }

        Mock::given(method("POST"))
            .and(path("/cloudide/api/v3/trae/oauth/ExchangeToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "Result": {
                    "Token": "jwt-forced",
                    "RefreshToken": "rt-forced",
                    "TokenExpireAt": next_exp
                }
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
                assert_eq!(access_token, "jwt-forced");
            }
            _ => panic!("expected Token"),
        }

        Mock::given(method("POST"))
            .and(path("/cloudide/api/v3/trae/oauth/ExchangeToken"))
            .respond_with(ResponseTemplate::new(400).set_body_json(serde_json::json!({
                "ResponseMetadata": {
                    "Error": { "Code": "10101", "Message": "refresh token is not matched to the client" }
                }
            })))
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
    }

    #[test]
    fn create_oauth_flow_builds_valid_authorization_url() {
        let flow = TraeAdapter::create_oauth_flow(43210).expect("flow");
        assert_eq!(flow.callback_port, 43210);
        assert_eq!(flow.device_id.len(), 16);
        assert!(flow.device_id.chars().all(|c| c.is_ascii_digit()));
        assert!(!flow.device_id.starts_with('0'));
        assert_eq!(flow.machine_id.len(), 32);
        assert!(flow.machine_id.chars().all(|c| c.is_ascii_hexdigit()));

        let parsed: reqwest::Url = flow.auth_url.parse().expect("valid url");
        assert_eq!(parsed.host_str(), Some("www.trae.cn"));
        assert_eq!(parsed.path(), "/authorization");
        let params: HashMap<String, String> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            params.get("client_id").map(String::as_str),
            Some(TRAE_CN_CLIENT_ID)
        );
        assert_eq!(
            params.get("login_channel").map(String::as_str),
            Some("native_ide")
        );
        assert_eq!(
            params.get("auth_callback_url").map(String::as_str),
            Some("http://127.0.0.1:43210/authorize")
        );
        assert_eq!(params.get("device_id"), Some(&flow.device_id));
        assert_eq!(params.get("machine_id"), Some(&flow.machine_id));
    }

    #[tokio::test]
    async fn exchange_oauth_callback_parses_user_jwt_and_user_info() {
        let adapter = TraeAdapter::new(true);
        let mut cb: reqwest::Url = "http://127.0.0.1:43210/authorize".parse().unwrap();
        let exp = Utc::now().timestamp() + 7200;
        let jwt_json = serde_json::json!({
            "Token": "jwt-direct-1",
            "RefreshToken": "rt-direct-1",
            "TokenExpireAt": exp,
            "ClientID": TRAE_CN_CLIENT_ID
        })
        .to_string();
        let info_json = serde_json::json!({
            "UserID": "u-trae-1",
            "ScreenName": "Alice",
            "Email": "alice@example.com",
            "Host": "https://api.trae.cn"
        })
        .to_string();
        cb.query_pairs_mut()
            .append_pair("userJwt", &jwt_json)
            .append_pair("userInfo", &info_json);

        let env = adapter
            .exchange_oauth_callback(&cb, "1234567890123456", "0123456789abcdef0123456789abcdef")
            .await
            .expect("callback parsed");
        assert_eq!(env.tool_id, "trae_cn");
        assert_eq!(env.uid, "u-trae-1");
        assert_eq!(env.display_name.as_deref(), Some("Alice"));
        assert_eq!(env.display_email.as_deref(), Some("alice@example.com"));
        match env.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                extra,
            } => {
                assert_eq!(access_token, "jwt-direct-1");
                assert_eq!(refresh_token.as_deref(), Some("rt-direct-1"));
                assert_eq!(expires_at, Some(exp));
                assert_eq!(
                    extra.get("device_id").map(String::as_str),
                    Some("1234567890123456")
                );
                assert_eq!(
                    extra.get("host").map(String::as_str),
                    Some("https://api.trae.cn")
                );
            }
            _ => panic!("expected Token"),
        }
    }

    #[tokio::test]
    async fn exchange_oauth_callback_exchanges_refresh_token_when_jwt_missing() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let next_exp = Utc::now().timestamp() + 7200;
        Mock::given(method("POST"))
            .and(path("/cloudide/api/v3/trae/oauth/ExchangeToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "Result": {
                    "Token": "jwt-exchanged",
                    "RefreshToken": "rt-exchanged",
                    "TokenExpireAt": next_exp * 1000,
                    "UserInfo": serde_json::json!({
                        "UserID": "u-trae-2",
                        "ScreenName": "Bob"
                    }).to_string()
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let adapter = TraeAdapter::with_api_base(true, server.uri());
        let cb: reqwest::Url = "http://127.0.0.1:43210/authorize?refreshToken=rt-old"
            .parse()
            .unwrap();
        let env = adapter
            .exchange_oauth_callback(&cb, "1234567890123456", "0123456789abcdef0123456789abcdef")
            .await
            .expect("exchange ok");
        assert_eq!(env.uid, "u-trae-2");
        assert_eq!(env.display_name.as_deref(), Some("Bob"));
        match env.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                ..
            } => {
                assert_eq!(access_token, "jwt-exchanged");
                assert_eq!(refresh_token.as_deref(), Some("rt-exchanged"));
                assert_eq!(expires_at, Some(next_exp));
            }
            _ => panic!("expected Token"),
        }
    }

    #[test]
    fn extract_token_prefers_decrypted_token_over_stale_snapshot_entry() {
        let adapter = TraeAdapter::new(true);
        let mut auth_entries = Map::new();
        auth_entries.insert(
            PRIMARY_AUTH_KEY.to_string(),
            Value::String(serde_json::json!({ "token": "stale-desktop-jwt" }).to_string()),
        );
        let mut files = HashMap::new();
        files.insert(
            SNAPSHOT_AUTH_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&auth_entries).unwrap()),
        );
        files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode(b"fresh-oauth-jwt"),
        );

        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u-1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let (tok, is_enc) = adapter.extract_token_from_cred(&cred);
        assert_eq!(tok.as_deref(), Some("fresh-oauth-jwt"));
        assert!(!is_enc);
    }

    #[tokio::test]
    async fn refresh_credential_updates_local_snapshot_decrypted_tokens() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let next_exp = Utc::now().timestamp() + 7200;
        Mock::given(method("POST"))
            .and(path("/cloudide/api/v3/trae/oauth/ExchangeToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "Result": {
                    "Token": "jwt-snap-new",
                    "RefreshToken": "rt-snap-new",
                    "TokenExpireAt": next_exp
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let adapter = TraeAdapter::with_api_base(true, server.uri());
        let mut files = HashMap::new();
        files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode(b"jwt-snap-old"),
        );
        files.insert(
            DECRYPTED_REFRESH_TOKEN_FILE.to_string(),
            BASE64.encode(b"rt-snap-old"),
        );
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u-snap".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };

        let refreshed = adapter
            .force_refresh_credential(&cred)
            .await
            .expect("refresh ok")
            .expect("updated envelope");
        match &refreshed.payload {
            CredentialPayload::LocalSnapshot { files } => {
                assert_eq!(
                    BASE64
                        .decode(files.get(DECRYPTED_TOKEN_FILE).unwrap())
                        .unwrap(),
                    b"jwt-snap-new"
                );
                assert_eq!(
                    BASE64
                        .decode(files.get(DECRYPTED_REFRESH_TOKEN_FILE).unwrap())
                        .unwrap(),
                    b"rt-snap-new"
                );
            }
            _ => panic!("expected LocalSnapshot"),
        }
    }

    #[tokio::test]
    async fn import_from_local_extracts_refresh_token_and_legacy_snapshot_refreshes() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_imp_rt_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let auth_payload = serde_json::json!({
            "token": "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE5MDAwMDAwMDB9.old",
            "refreshToken": "rt-from-storage",
            "userId": "3704729780097880",
            "account": { "username": "alice" }
        });
        let encrypted_entry = TraeAdapter::encrypt_tc_string(&auth_payload.to_string()).unwrap();
        std::fs::write(
            dir.join(STORAGE_JSON),
            serde_json::json!({
                "iCubeAuthInfo://icube.cloudide": encrypted_entry
            })
            .to_string(),
        )
        .unwrap();

        let host = TestHost(dir.clone());
        let adapter = TraeAdapter::new(true);
        let env = adapter
            .import_from_local(&host)
            .await
            .expect("import_from_local ok");
        match &env.payload {
            CredentialPayload::LocalSnapshot { files } => {
                assert_eq!(
                    BASE64
                        .decode(files.get(DECRYPTED_REFRESH_TOKEN_FILE).expect("rt file"))
                        .unwrap(),
                    b"rt-from-storage"
                );
            }
            _ => panic!("expected LocalSnapshot"),
        }

        // 模拟历史版本导入的快照（没有 decrypted_refresh_token.txt，只有 icube_auth_entries.json）
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/cloudide/api/v3/trae/oauth/ExchangeToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "Result": {
                    "Token": "jwt-legacy-refreshed",
                    "RefreshToken": "rt-legacy-refreshed",
                    "TokenExpireAt": Utc::now().timestamp() + 7200
                }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let mut legacy_files = HashMap::new();
        let mut entries = Map::new();
        entries.insert(PRIMARY_AUTH_KEY.to_string(), Value::String(encrypted_entry));
        legacy_files.insert(
            SNAPSHOT_AUTH_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&entries).unwrap()),
        );
        let legacy_cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "3704729780097880".to_string(),
            display_name: Some("alice".to_string()),
            display_email: None,
            payload: CredentialPayload::LocalSnapshot {
                files: legacy_files,
            },
        };
        let adapter_srv = TraeAdapter::with_api_base(true, server.uri());
        let refreshed = adapter_srv
            .force_refresh_credential(&legacy_cred)
            .await
            .expect("legacy refresh ok")
            .expect("updated envelope");
        match &refreshed.payload {
            CredentialPayload::LocalSnapshot { files } => {
                assert_eq!(
                    BASE64
                        .decode(files.get(DECRYPTED_REFRESH_TOKEN_FILE).unwrap())
                        .unwrap(),
                    b"rt-legacy-refreshed"
                );
            }
            _ => panic!("expected LocalSnapshot"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_vscdb_auth_entries_preserves_device_and_usertag_keys() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_vscdb_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join(STATE_VSCDB);
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value TEXT)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
                rusqlite::params!["iCubeAuthInfo://icube-dc:999", "local-dc"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
                rusqlite::params!["iCubeAuthInfo://usertag", "local-usertag"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO ItemTable (key, value) VALUES (?1, ?2)",
                rusqlite::params!["iCubeAuthInfo://icube.cloudide", "old-account"],
            )
            .unwrap();
        }

        let mut new_entries = Map::new();
        new_entries.insert(
            "iCubeAuthInfo://icube-dc:111".to_string(),
            Value::String("foreign-dc".to_string()),
        );
        new_entries.insert(
            "iCubeAuthInfo://usertag".to_string(),
            Value::String("foreign-usertag".to_string()),
        );
        new_entries.insert(
            "iCubeAuthInfo://icube.cloudide".to_string(),
            Value::String("new-account".to_string()),
        );
        TraeAdapter::apply_vscdb_auth_entries(&db_path, &new_entries).unwrap();

        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let dc: String = conn
            .query_row(
                "SELECT value FROM ItemTable WHERE key = 'iCubeAuthInfo://icube-dc:999'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let foreign_dc: Option<String> = conn
            .query_row(
                "SELECT value FROM ItemTable WHERE key = 'iCubeAuthInfo://icube-dc:111'",
                [],
                |r| r.get(0),
            )
            .ok();
        let usertag: String = conn
            .query_row(
                "SELECT value FROM ItemTable WHERE key = 'iCubeAuthInfo://usertag'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let primary: String = conn
            .query_row(
                "SELECT value FROM ItemTable WHERE key = 'iCubeAuthInfo://icube.cloudide'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(dc, "local-dc");
        assert!(foreign_dc.is_none());
        assert_eq!(usertag, "local-usertag");
        assert_eq!(primary, "new-account");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归：切到「本机已在登的同一个账号」时，磁盘上的会话比库里更新
    /// （客户端自刷新已轮换 refreshToken）。若跳过回吸直接 apply_session，
    /// 就会用库里的旧 RT 覆盖磁盘上的新 RT，客户端启动刷新必失败并跳「重新登录」。
    ///
    /// 该用例锁定修复后的不变量：同账号回吸 → `merge_from` 让磁盘 token 胜出
    /// → `apply_session` 写回磁盘后再次导入，仍是磁盘那份新 RT。
    #[tokio::test]
    async fn same_account_reclaim_preserves_disk_rotated_refresh_token() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_same_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let disk_entry = TraeAdapter::encrypt_tc_string(
            &serde_json::json!({
                "token": "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE5MDAwMDAwMDB9.disk",
                "refreshToken": "rt-disk",
                "userId": "3704729780097880",
                "account": { "username": "alice" }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join(STORAGE_JSON),
            serde_json::json!({ PRIMARY_AUTH_KEY: disk_entry }).to_string(),
        )
        .unwrap();

        // 库里的旧凭据：refreshToken 已被客户端消费
        let db_entry = TraeAdapter::encrypt_tc_string(
            &serde_json::json!({
                "token": "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE5MDAwMDAwMDB9.db",
                "refreshToken": "rt-db",
                "userId": "3704729780097880",
                "account": { "username": "alice" }
            })
            .to_string(),
        )
        .unwrap();
        let mut db_auth = Map::new();
        db_auth.insert(PRIMARY_AUTH_KEY.to_string(), Value::String(db_entry));
        let mut db_files = HashMap::new();
        db_files.insert(
            SNAPSHOT_AUTH_KEY.to_string(),
            BASE64.encode(serde_json::to_vec(&db_auth).unwrap()),
        );
        db_files.insert(
            DECRYPTED_TOKEN_FILE.to_string(),
            BASE64.encode(b"old-db-token"),
        );
        db_files.insert(
            DECRYPTED_REFRESH_TOKEN_FILE.to_string(),
            BASE64.encode(b"rt-db"),
        );
        let stored = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "3704729780097880".to_string(),
            display_name: Some("alice".to_string()),
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files: db_files },
        };

        let host = TestHost(dir.clone());
        let adapter = TraeAdapter::new(true);

        let disk_env = adapter
            .import_from_local(&host)
            .await
            .expect("import disk session");
        let merged = stored.merge_from(&disk_env);

        let rt_of = |env: &CredentialEnvelope| -> String {
            match &env.payload {
                CredentialPayload::LocalSnapshot { files } => files
                    .get(DECRYPTED_REFRESH_TOKEN_FILE)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .expect("refresh token file"),
                _ => panic!("expected LocalSnapshot"),
            }
        };
        assert_eq!(
            rt_of(&merged),
            "rt-disk",
            "回吸必须让磁盘上的新 refreshToken 胜出，不能退回库里的旧值"
        );

        adapter
            .apply_session(&host, &merged)
            .await
            .expect("apply session");
        let after = adapter
            .import_from_local(&host)
            .await
            .expect("re-import after apply");
        assert_eq!(
            rt_of(&after),
            "rt-disk",
            "写回磁盘后仍必须是客户端刚轮换出的新 refreshToken"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn reclaim_skips_expired_disk_token() {
        let dir = std::env::temp_dir().join(format!("qwitch_trae_old_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let disk_entry = TraeAdapter::encrypt_tc_string(
            &serde_json::json!({
                "token": "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE1MDAwMDAwMDB9.old",
                "refreshToken": "rt-disk-expired",
                "userId": "3704729780097880",
                "account": { "username": "alice" }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join(STORAGE_JSON),
            serde_json::json!({ PRIMARY_AUTH_KEY: disk_entry }).to_string(),
        )
        .unwrap();
        let cur_cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "3704729780097880".to_string(),
            display_name: Some("alice".to_string()),
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "eyJhbGciOiJIUzI1NiJ9.eyJleHAiOjE5MDAwMDAwMDB9.fresh".to_string(),
                refresh_token: Some("rt-cur".to_string()),
                expires_at: Some(1_900_000_000),
                extra: HashMap::new(),
            },
        };
        let host = Arc::new(TestHost(dir.clone()));
        let adapter = TraeAdapter::with_host(true, host);
        assert!(adapter
            .try_reclaim_fresher_from_disk(&cur_cred)
            .await
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exchange_token_error_classification_avoids_false_auth_expired() {
        assert_eq!(
            TraeAdapter::classify_exchange_token_error("InternalError", "upstream timeout"),
            UnifiedErrorCode::NetworkError
        );
        assert_eq!(
            TraeAdapter::classify_exchange_token_error("429", "too many requests"),
            UnifiedErrorCode::RateLimited
        );
        assert_eq!(
            TraeAdapter::classify_exchange_token_error(
                "10101",
                "refresh token is not matched to the client"
            ),
            UnifiedErrorCode::AuthExpired
        );
        assert_eq!(
            TraeAdapter::classify_exchange_token_error("10999", "token rate limit exceeded"),
            UnifiedErrorCode::RateLimited
        );
    }

    #[test]
    fn token_payload_extra_provides_device_identity() {
        let mut extra = HashMap::new();
        extra.insert("device_id".to_string(), "dev-oauth-1".to_string());
        extra.insert("app_version".to_string(), "2.3.4".to_string());
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok".to_string(),
                refresh_token: None,
                expires_at: None,
                extra,
            },
        };
        let adapter = TraeAdapter::new(true);
        let headers = adapter.device_from_cred(&cred).expect("device from extra");
        assert_eq!(headers.device_id, "dev-oauth-1");
        let chat_id = TraeAdapter::chat_request_identity(&cred, "tok");
        assert_eq!(chat_id.device_id, "dev-oauth-1");
    }

    #[test]
    fn snapshot_device_identity_populates_chat_platform_headers() {
        let mut files = HashMap::new();
        let dev_json = serde_json::json!({
            "device_id": "999888777",
            "device_brand": "Mac15,12",
            "device_type": "mac",
            "os_version": "macOS 15.2",
            "app_version": "3.4.42"
        });
        files.insert(
            DEVICE_SNAPSHOT_KEY.to_string(),
            BASE64.encode(dev_json.to_string().as_bytes()),
        );
        let cred = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: "u1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let chat_id = TraeAdapter::chat_request_identity(&cred, "tok");
        assert_eq!(chat_id.device_id, "999888777");
        assert_eq!(chat_id.device_type, "mac");
        assert_eq!(chat_id.os_version, "macOS 15.2");
        assert_eq!(chat_id.device_brand.as_deref(), Some("Mac15,12"));
    }
}
