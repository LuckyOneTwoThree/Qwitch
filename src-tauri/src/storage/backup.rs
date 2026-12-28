//! P0-A：全资产加密备份与换机迁移存储层。
//!
//! - 容器格式：`.qwitch-backup` v1（8B Magic + u16 BE Version + u32 BE HeaderLen + Header JSON AAD + AES-256-GCM(Deflate(Payload JSON))）
//! - 密钥派生：PBKDF2-HMAC-SHA256（600,000 轮，基于 `ring::pbkdf2`），口令/密钥/明文缓冲使用 `zeroize` 清零
//! - 防压缩炸弹：`DeflateDecoder::take(max_decompressed_bytes + 1)`
//! - 跨机凭据清洗：按适配器协议剥离 OS 绑定密文并保留跨机可用凭据
//! - 原子导入：热备回滚点 `qwitch.db.pre-import.bak` + 单事务 `IMMEDIATE` 专用裸 SQL 写入

use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::Utc;
use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};
use rand::RngCore;
use ring::pbkdf2;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::num::NonZeroU32;
use std::path::Path;
use thiserror::Error;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::domain::{
    is_api_provider_tool_id, ApiModelPriceEntry, AppSettingsDto, CredentialEnvelope,
    CredentialPayload,
};
use crate::storage::usage::USAGE_PRICING_SETTING_KEY;
use crate::storage::{crypto, QwitchDatabase, StorageError};

pub const BACKUP_MAGIC: &[u8; 8] = b"QWBKP\x00\x01\x00";
pub const BACKUP_FORMAT_VERSION: u16 = 1;
pub const BACKUP_PAYLOAD_SCHEMA_VERSION: u32 = 1;
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

pub const STANDARD_MAX_CIPHER_BYTES: usize = 32 * 1024 * 1024;
pub const STANDARD_MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
pub const LARGE_SNAPSHOT_MAX_CIPHER_BYTES: usize = 512 * 1024 * 1024;
pub const LARGE_SNAPSHOT_MAX_DECOMPRESSED_BYTES: usize = 1024 * 1024 * 1024;

pub const PBKDF2_ITERATIONS_DEFAULT: u32 = 600_000;
pub const PBKDF2_ITERATIONS_MIN: u32 = 100_000;
pub const PBKDF2_ITERATIONS_MAX: u32 = 5_000_000;
pub const MIN_PASSPHRASE_LEN: usize = 8;

#[derive(Debug, Error)]
pub enum BackupError {
    #[error("ERR_BACKUP_PASSPHRASE_TOO_SHORT")]
    PassphraseTooShort,
    #[error("ERR_BACKUP_INVALID_MAGIC")]
    InvalidMagic,
    #[error("ERR_BACKUP_UNSUPPORTED_VERSION")]
    UnsupportedVersion,
    #[error("ERR_BACKUP_HEADER_TOO_LARGE")]
    HeaderTooLarge,
    #[error("ERR_BACKUP_INVALID_HEADER|{0}")]
    InvalidHeader(String),
    #[error("ERR_BACKUP_SCHEMA_TOO_NEW")]
    SchemaTooNew,
    #[error("ERR_BACKUP_AUTH_FAILED")]
    InvalidPassphraseOrCorrupted,
    #[error("ERR_BACKUP_PAYLOAD_TOO_LARGE")]
    PayloadTooLarge,
    #[error("ERR_BACKUP_SWITCHING_IN_PROGRESS")]
    Busy,
    /// backup_rwlock 在限期内等不到（网关 401 刷新在 read guard 内做网络请求
    /// 可达数十秒）。与 Busy 区分开：前者是切号互斥，这里应该提示稍后重试。
    #[error("ERR_BACKUP_LOCK_TIMEOUT")]
    LockTimeout,
    #[error("ERR_BACKUP_IO|{0}")]
    Io(String),
    #[error("ERR_BACKUP_STORAGE|{0}")]
    Storage(String),
    #[error("ERR_BACKUP_SERDE|{0}")]
    Serde(String),
}

impl From<StorageError> for BackupError {
    fn from(e: StorageError) -> Self {
        Self::Storage(e.to_string())
    }
}

impl From<rusqlite::Error> for BackupError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Storage(e.to_string())
    }
}

impl From<serde_json::Error> for BackupError {
    fn from(e: serde_json::Error) -> Self {
        Self::Serde(e.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupMode {
    Migration,
    DisasterRecovery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupConflictStrategy {
    Skip,
    Overwrite,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupKdfHeader {
    pub algorithm: String,
    pub iterations: u32,
    pub salt_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupCipherHeader {
    pub algorithm: String,
    pub nonce_b64: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupCounts {
    pub accounts: usize,
    pub api_providers: usize,
    pub account_pools: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupHeader {
    pub format_version: u16,
    pub app_version: String,
    pub schema_version: u32,
    pub backup_mode: BackupMode,
    #[serde(default)]
    pub includes_large_snapshots: bool,
    pub created_at: String,
    pub source_os: String,
    pub source_machine_hash: String,
    pub kdf: BackupKdfHeader,
    pub cipher: BackupCipherHeader,
    pub compression: String,
    #[serde(default)]
    pub counts: BackupCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupAccountRecord {
    pub id: String,
    pub tool_id: String,
    pub label: String,
    #[serde(default)]
    pub account_name: Option<String>,
    pub uid_masked: String,
    #[serde(default)]
    pub email_masked: Option<String>,
    pub status: String,
    #[serde(default)]
    pub device_id_masked: Option<String>,
    #[serde(default)]
    pub device_type: Option<String>,
    #[serde(default)]
    pub last_claimed_at: Option<String>,
    #[serde(default)]
    pub credential_expires_at: Option<String>,
    #[serde(default)]
    pub renewal_mode: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub envelope: CredentialEnvelope,
    #[serde(default)]
    pub needs_reauth: bool,
    #[serde(default)]
    pub cold_switch_needs_rebind: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupApiProviderRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub preset_id: Option<String>,
    pub base_url: String,
    pub wire_protocol: String,
    pub auth_scheme: String,
    #[serde(default)]
    pub auth_header_name: Option<String>,
    pub extra_headers_json: String,
    #[serde(default)]
    pub models_path: Option<String>,
    pub manual_models_json: String,
    pub allow_lan_http: bool,
    #[serde(default)]
    pub accent_color: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPoolRecord {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub description: String,
    pub scene_tag: String,
    pub strategy: String,
    pub affinity_mode: String,
    pub skip_active_client_account: bool,
    pub cooldown_seconds: i64,
    pub auto_refresh_on_401: bool,
    pub fallback_api_key_enabled: bool,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPoolMemberRecord {
    pub id: String,
    pub pool_id: String,
    pub account_id: String,
    pub supported_models_json: String,
    pub tier: String,
    pub priority: i64,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPoolModelPolicyRecord {
    pub pool_id: String,
    pub model_id: String,
    pub enabled: bool,
    #[serde(default)]
    pub fallback_model_id: Option<String>,
    #[serde(default)]
    pub claude_alias_id: Option<String>,
    #[serde(default)]
    pub default_thinking: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupDiscoveredModelsRecord {
    pub account_id: String,
    pub tool_id: String,
    pub models_json: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupAgentBindingRecord {
    pub agent_id: String,
    pub mounted_pool_ids: Vec<String>,
    #[serde(default)]
    pub default_model_key: Option<String>,
    pub options_json: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPluginStateRecord {
    pub plugin_id: String,
    pub kind: String,
    pub source: String,
    pub enabled: bool,
    pub added: bool,
    #[serde(default)]
    pub pinned_hash: Option<String>,
    pub overrides_builtin: bool,
    pub migrated_from_v1: bool,
    pub permissions: String,
    pub installed_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupPluginOrderRecord {
    pub direction: String,
    pub plugin_id: String,
    pub position: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupQuotaSnapshotRecord {
    pub id: String,
    pub account_id: String,
    #[serde(default)]
    pub plan_name: Option<String>,
    pub claim_status: String,
    pub buckets_json: String,
    pub fetched_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupUsageDailyRecord {
    pub date: String,
    pub tool_id: String,
    pub account_id: String,
    pub pool_id: String,
    pub agent_id: String,
    pub model: String,
    pub account_label: String,
    pub pool_name: String,
    pub request_count: i64,
    pub success_count: i64,
    pub failover_count: i64,
    pub failed_count: i64,
    pub measured_count: i64,
    pub cache_eligible_count: i64,
    #[serde(default)]
    pub cache_unknown_count: i64,
    #[serde(default)]
    pub cache_unknown_tokens: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub reasoning_tokens: i64,
    pub ttft_sum_ms: i64,
    pub ttft_count: i64,
    pub ttft_hist_json: String,
    pub gen_output_tokens: i64,
    pub gen_duration_ms: i64,
    #[serde(default)]
    pub estimated_tokens: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupPayload {
    #[serde(default)]
    pub accounts: Vec<BackupAccountRecord>,
    #[serde(default)]
    pub api_providers: Vec<BackupApiProviderRecord>,
    #[serde(default)]
    pub account_pools: Vec<BackupPoolRecord>,
    #[serde(default)]
    pub pool_members: Vec<BackupPoolMemberRecord>,
    #[serde(default)]
    pub pool_model_policies: Vec<BackupPoolModelPolicyRecord>,
    #[serde(default)]
    pub account_discovered_models: Vec<BackupDiscoveredModelsRecord>,
    #[serde(default)]
    pub agent_bindings: Vec<BackupAgentBindingRecord>,
    #[serde(default)]
    pub app_settings: Option<AppSettingsDto>,
    #[serde(default)]
    pub plugin_states: Vec<BackupPluginStateRecord>,
    #[serde(default)]
    pub plugin_orders: Vec<BackupPluginOrderRecord>,
    #[serde(default)]
    pub quota_snapshots: Vec<BackupQuotaSnapshotRecord>,
    #[serde(default)]
    pub external_plugin_hints: Vec<String>,
    #[serde(default)]
    pub gateway_usage_daily: Vec<BackupUsageDailyRecord>,
    /// 模型参考单价（`usage.api_model_pricing` 设置项），跨机迁移时一并保留。
    #[serde(default)]
    pub api_model_pricing: HashMap<String, ApiModelPriceEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportBackupResult {
    pub file_path: String,
    pub mode: BackupMode,
    pub file_size_bytes: u64,
    pub accounts_count: usize,
    pub api_providers_count: usize,
    pub pools_count: usize,
    pub needs_reauth_labels: Vec<String>,
    pub frozen: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPreviewAccountItem {
    pub tool_id: String,
    pub label: String,
    pub needs_reauth: bool,
    pub cold_switch_needs_rebind: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupPreviewReport {
    pub format_version: u16,
    pub app_version: String,
    pub backup_mode: BackupMode,
    pub created_at: String,
    pub source_os: String,
    pub is_same_machine: bool,
    pub downgraded_to_cross_machine: bool,
    pub new_accounts_count: usize,
    pub conflict_accounts_count: usize,
    pub needs_reauth_accounts: Vec<BackupPreviewAccountItem>,
    pub cold_switch_rebind_accounts: Vec<BackupPreviewAccountItem>,
    pub new_api_providers_count: usize,
    pub conflict_api_providers_count: usize,
    pub new_pools_count: usize,
    pub conflict_pools_count: usize,
    pub empty_dedicated_pools_to_merge: Vec<String>,
    pub agent_bindings_count: usize,
    pub external_plugin_hints: Vec<String>,
    pub backup_gateway_port: Option<u16>,
    pub gateway_port_conflict: bool,
    /// 备份是否包含大体积客户端快照（用于导入前提示内存/耗时风险）。
    #[serde(default)]
    pub includes_large_snapshots: bool,
    /// 备份文件字节数（由命令层填充，用于导入前提示大文件风险）。
    #[serde(default)]
    pub backup_file_size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyBackupResult {
    pub imported_accounts: usize,
    pub skipped_accounts: usize,
    pub overwritten_accounts: usize,
    pub imported_api_providers: usize,
    pub imported_pools: usize,
    pub merged_empty_pools: Vec<String>,
    pub needs_reauth_accounts: Vec<BackupPreviewAccountItem>,
    pub cold_switch_rebind_accounts: Vec<BackupPreviewAccountItem>,
    pub external_plugin_hints: Vec<String>,
    pub rollback_backup_path: Option<String>,
    pub gateway_port_conflict: bool,
    pub effective_gateway_port: u16,
    pub effective_close_to_tray: bool,
    pub downgraded_to_cross_machine: bool,
}

pub fn current_os_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

pub fn source_machine_hash(master_key: &[u8; 32]) -> String {
    let fp = crypto::key_fingerprint(master_key);
    let mut hasher = Sha256::new();
    hasher.update(b"qwitch-backup-machine:");
    hasher.update(fp.as_bytes());
    hex::encode(hasher.finalize())
}

fn derive_key_pbkdf2(
    passphrase: &str,
    salt: &[u8],
    iterations: u32,
) -> Result<Zeroizing<[u8; 32]>, BackupError> {
    if !(PBKDF2_ITERATIONS_MIN..=PBKDF2_ITERATIONS_MAX).contains(&iterations) {
        return Err(BackupError::InvalidHeader(
            "PBKDF2 iterations out of bounds".into(),
        ));
    }
    let nz = NonZeroU32::new(iterations)
        .ok_or_else(|| BackupError::InvalidHeader("PBKDF2 iterations must be > 0".into()))?;
    let mut key = Zeroizing::new([0u8; 32]);
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        nz,
        salt,
        passphrase.as_bytes(),
        key.as_mut(),
    );
    Ok(key)
}

fn max_limits(mode: BackupMode, includes_large_snapshots: bool) -> (usize, usize) {
    if mode == BackupMode::DisasterRecovery && includes_large_snapshots {
        (
            LARGE_SNAPSHOT_MAX_CIPHER_BYTES,
            LARGE_SNAPSHOT_MAX_DECOMPRESSED_BYTES,
        )
    } else {
        (STANDARD_MAX_CIPHER_BYTES, STANDARD_MAX_DECOMPRESSED_BYTES)
    }
}

/// 带写入总量上限的 writer：边序列化边压缩，避免先把整份 JSON 物化到内存。
struct BoundedJsonWriter<'a, W: Write> {
    inner: &'a mut W,
    written: usize,
    limit: usize,
    exceeded: bool,
}

impl<W: Write> Write for BoundedJsonWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.written.saturating_add(buf.len()) > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "backup payload exceeds limit",
            ));
        }
        let n = self.inner.write(buf)?;
        self.written += n;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// 带解压总量上限的 reader：超限时返回 `InvalidData`，供上层映射为 PayloadTooLarge。
struct BoundedReader<R: Read> {
    inner: R,
    read: u64,
    limit: u64,
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.read >= self.limit {
            let mut probe = [0u8; 1];
            if self.inner.read(&mut probe)? > 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "decompressed backup payload exceeds limit",
                ));
            }
            return Ok(0);
        }
        let remaining = (self.limit - self.read).min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..remaining])?;
        self.read += n as u64;
        Ok(n)
    }
}

/// 将 `BackupPayload` 编码并加密为 `.qwitch-backup` 二进制容器字节。
pub fn encode_encrypted_backup_bytes(
    master_key: &[u8; 32],
    mode: BackupMode,
    includes_large_snapshots: bool,
    passphrase: &str,
    payload: &BackupPayload,
) -> Result<(Vec<u8>, BackupHeader), BackupError> {
    if passphrase.chars().count() < MIN_PASSPHRASE_LEN {
        return Err(BackupError::PassphraseTooShort);
    }

    let mut salt = [0u8; 16];
    let mut nonce_bytes = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut salt);
    rand::thread_rng().fill_bytes(&mut nonce_bytes);

    let header = BackupHeader {
        format_version: BACKUP_FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        schema_version: BACKUP_PAYLOAD_SCHEMA_VERSION,
        backup_mode: mode,
        includes_large_snapshots,
        created_at: Utc::now().to_rfc3339(),
        source_os: current_os_name().to_string(),
        source_machine_hash: source_machine_hash(master_key),
        kdf: BackupKdfHeader {
            algorithm: "pbkdf2-hmac-sha256".to_string(),
            iterations: PBKDF2_ITERATIONS_DEFAULT,
            salt_b64: BASE64.encode(salt),
        },
        cipher: BackupCipherHeader {
            algorithm: "aes-256-gcm".to_string(),
            nonce_b64: BASE64.encode(nonce_bytes),
        },
        compression: "deflate".to_string(),
        counts: BackupCounts {
            accounts: payload.accounts.len(),
            api_providers: payload.api_providers.len(),
            account_pools: payload.account_pools.len(),
        },
    };

    let header_json = serde_json::to_vec(&header)?;
    if header_json.len() > MAX_HEADER_BYTES {
        return Err(BackupError::HeaderTooLarge);
    }

    let (max_cipher, max_decompressed) = max_limits(mode, includes_large_snapshots);
    // 边序列化边压缩：不再先物化整份 payload JSON（大快照场景可省下数百 MB 峰值）。
    // 写入上限必须与解码端 `max_limits` 的解压上限一致，否则标准模式导出的
    // >64MiB JSON 会「导出成功但永远无法导入」。
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    {
        let mut writer = BoundedJsonWriter {
            inner: &mut encoder,
            written: 0,
            limit: max_decompressed,
            exceeded: false,
        };
        if let Err(e) = serde_json::to_writer(&mut writer, payload) {
            return if writer.exceeded {
                Err(BackupError::PayloadTooLarge)
            } else if e.is_io() {
                Err(BackupError::Io(e.to_string()))
            } else {
                Err(BackupError::Serde(e.to_string()))
            };
        }
    }
    let mut compressed = Zeroizing::new(
        encoder
            .finish()
            .map_err(|e| BackupError::Io(e.to_string()))?,
    );

    let key = derive_key_pbkdf2(passphrase, &salt, header.kdf.iterations)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref())
        .map_err(|_| BackupError::InvalidPassphraseOrCorrupted)?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: compressed.as_ref(),
                aad: &header_json,
            },
        )
        .map_err(|_| BackupError::InvalidPassphraseOrCorrupted)?;
    compressed.zeroize();

    if ciphertext.len() > max_cipher {
        return Err(BackupError::PayloadTooLarge);
    }

    let mut out =
        Vec::with_capacity(BACKUP_MAGIC.len() + 2 + 4 + header_json.len() + ciphertext.len());
    out.extend_from_slice(BACKUP_MAGIC);
    out.extend_from_slice(&BACKUP_FORMAT_VERSION.to_be_bytes());
    out.extend_from_slice(&(header_json.len() as u32).to_be_bytes());
    out.extend_from_slice(&header_json);
    out.extend_from_slice(&ciphertext);

    Ok((out, header))
}

/// 解密并校验 `.qwitch-backup` 二进制容器（带 Deflate 压缩炸弹上限保护）。
///
/// 拥有 `raw` 的版本：解密完成后立即清零原始密文缓冲，再以流式解压 + JSON 反序列化，
/// 不再同时持有「密文 + 压缩缓冲 + 解压后整份 JSON + payload 结构」四份内存。
pub fn decode_encrypted_backup_owned(
    mut raw: Vec<u8>,
    passphrase: &str,
) -> Result<(BackupHeader, BackupPayload), BackupError> {
    if raw.len() < BACKUP_MAGIC.len() + 2 + 4 {
        return Err(BackupError::InvalidMagic);
    }
    if &raw[..BACKUP_MAGIC.len()] != BACKUP_MAGIC {
        return Err(BackupError::InvalidMagic);
    }
    let mut pos = BACKUP_MAGIC.len();
    let version = u16::from_be_bytes([raw[pos], raw[pos + 1]]);
    pos += 2;
    if version != BACKUP_FORMAT_VERSION {
        return Err(BackupError::UnsupportedVersion);
    }
    let header_len =
        u32::from_be_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]) as usize;
    pos += 4;
    if header_len == 0 || header_len > MAX_HEADER_BYTES {
        return Err(BackupError::HeaderTooLarge);
    }
    if raw.len() < pos + header_len {
        return Err(BackupError::InvalidHeader("Truncated header".into()));
    }
    let header_bytes = raw[pos..pos + header_len].to_vec();
    pos += header_len;

    let header: BackupHeader = serde_json::from_slice(&header_bytes)
        .map_err(|e| BackupError::InvalidHeader(e.to_string()))?;
    if header.schema_version > BACKUP_PAYLOAD_SCHEMA_VERSION {
        return Err(BackupError::SchemaTooNew);
    }
    if header.kdf.algorithm != "pbkdf2-hmac-sha256" {
        return Err(BackupError::InvalidHeader(
            "Unsupported KDF algorithm".into(),
        ));
    }
    if header.cipher.algorithm != "aes-256-gcm" {
        return Err(BackupError::InvalidHeader(
            "Unsupported cipher algorithm".into(),
        ));
    }
    if header.compression != "deflate" {
        return Err(BackupError::InvalidHeader(
            "Unsupported compression algorithm".into(),
        ));
    }

    let (max_cipher, max_decompressed) =
        max_limits(header.backup_mode, header.includes_large_snapshots);
    let ciphertext_len = raw.len() - pos;
    if ciphertext_len > max_cipher {
        return Err(BackupError::PayloadTooLarge);
    }

    let salt = BASE64
        .decode(header.kdf.salt_b64.as_bytes())
        .map_err(|_| BackupError::InvalidHeader("Invalid KDF salt".into()))?;
    let nonce_bytes = BASE64
        .decode(header.cipher.nonce_b64.as_bytes())
        .map_err(|_| BackupError::InvalidHeader("Invalid cipher nonce".into()))?;
    if nonce_bytes.len() != 12 {
        return Err(BackupError::InvalidHeader("Invalid nonce length".into()));
    }

    let key = derive_key_pbkdf2(passphrase, &salt, header.kdf.iterations)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref())
        .map_err(|_| BackupError::InvalidPassphraseOrCorrupted)?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let compressed = Zeroizing::new(
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &raw[pos..],
                    aad: &header_bytes,
                },
            )
            .map_err(|_| BackupError::InvalidPassphraseOrCorrupted)?,
    );
    // 解密完成即清零并释放原始密文缓冲，后续流式解压/反序列化不再持有它。
    raw.zeroize();
    drop(raw);

    let decoder = DeflateDecoder::new(std::io::Cursor::new(compressed.as_slice()));
    let bounded = BoundedReader {
        inner: decoder,
        read: 0,
        limit: max_decompressed as u64,
    };
    // serde_json::from_reader 的 IoRead 每次只读 1 字节；直接喂给 DeflateDecoder
    // 会让每个字节都触发一次解压调用，大备份导入慢到不可用。必须套 BufReader。
    let buffered = std::io::BufReader::with_capacity(64 * 1024, bounded);
    let payload: BackupPayload = match serde_json::from_reader(buffered) {
        Ok(payload) => payload,
        Err(e) if e.is_io() => {
            let kind = e.io_error_kind();
            if kind == Some(std::io::ErrorKind::InvalidData) {
                return Err(BackupError::PayloadTooLarge);
            }
            return Err(BackupError::InvalidPassphraseOrCorrupted);
        }
        Err(e) => return Err(BackupError::Serde(e.to_string())),
    };
    Ok((header, payload))
}

/// 解密并校验 `.qwitch-backup` 二进制容器（切片版本，兼容既有调用方与测试）。
pub fn decode_encrypted_backup_bytes(
    raw: &[u8],
    passphrase: &str,
) -> Result<(BackupHeader, BackupPayload), BackupError> {
    decode_encrypted_backup_owned(raw.to_vec(), passphrase)
}

/// 原子写备份文件（同目录临时文件 + `sync_all()` + Unix `0o600` + `rename`）。
pub fn write_backup_file_atomic(path: &Path, data: &[u8]) -> Result<(), BackupError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| BackupError::Io(e.to_string()))?;
    }
    let tmp_name = format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("backup"),
        Uuid::new_v4()
    );
    let tmp_path = path.with_file_name(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)?
        };
        #[cfg(not(unix))]
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;

        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(BackupError::Io(e.to_string()));
    }

    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(BackupError::Io(e.to_string()));
    }
    // rename 只保证目录项变更在内存里；再 fsync 父目录才能在掉电/崩溃后保住新文件名。
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

fn decode_snapshot_text(files: &HashMap<String, String>, key: &str) -> Option<String> {
    files
        .get(key)
        .and_then(|b64| BASE64.decode(b64).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn parse_expires_at(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if let Ok(n) = trimmed.parse::<i64>() {
        return Some(if n < 10_000_000_000 {
            n.saturating_mul(1000)
        } else {
            n
        });
    }
    chrono::DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub struct SanitizedCredential {
    pub envelope: CredentialEnvelope,
    pub status: String,
    pub needs_reauth: bool,
    pub cold_switch_needs_rebind: bool,
}

/// 跨机凭据安全清洗与降级引擎。
pub fn sanitize_credential_for_cross_machine(
    tool_id: &str,
    envelope: &CredentialEnvelope,
    current_status: &str,
) -> SanitizedCredential {
    let keep_non_active_status = |default_status: &str| -> String {
        if matches!(current_status, "disabled" | "risk_paused") {
            current_status.to_string()
        } else {
            default_status.to_string()
        }
    };

    if is_api_provider_tool_id(tool_id) {
        return SanitizedCredential {
            envelope: envelope.clone(),
            status: keep_non_active_status(current_status),
            needs_reauth: false,
            cold_switch_needs_rebind: false,
        };
    }

    match tool_id {
        "trae_cn" | "trae" => {
            let mut next = envelope.clone();
            let mut has_token = false;
            match &envelope.payload {
                CredentialPayload::Token { access_token, .. } => {
                    has_token = !access_token.trim().is_empty();
                }
                CredentialPayload::LocalSnapshot { files } => {
                    let mut kept = HashMap::new();
                    for k in [
                        "decrypted_token.txt",
                        "decrypted_refresh_token.txt",
                        "trae_device.json",
                    ] {
                        if let Some(v) = files.get(k) {
                            kept.insert(k.to_string(), v.clone());
                        }
                    }
                    has_token = decode_snapshot_text(&kept, "decrypted_token.txt").is_some();
                    next.payload = CredentialPayload::LocalSnapshot { files: kept };
                }
                CredentialPayload::Cookies { .. } => {}
            }
            let needs_reauth = !has_token;
            let status = if needs_reauth {
                keep_non_active_status("expired")
            } else {
                keep_non_active_status(current_status)
            };
            SanitizedCredential {
                envelope: next,
                status,
                needs_reauth,
                cold_switch_needs_rebind: false,
            }
        }
        "qoder_cn" => {
            let mut next = envelope.clone();
            let mut has_token = false;
            match &envelope.payload {
                CredentialPayload::Token { access_token, .. } => {
                    has_token = !access_token.trim().is_empty();
                }
                CredentialPayload::LocalSnapshot { files } => {
                    if let Some(tok) = decode_snapshot_text(files, "decrypted_token.txt") {
                        let rt = decode_snapshot_text(files, "decrypted_refresh_token.txt");
                        let exp = decode_snapshot_text(files, "decrypted_expires_at.txt")
                            .and_then(|s| parse_expires_at(&s));
                        let mut extra = HashMap::new();
                        if let Some(mid) = decode_snapshot_text(files, "auth.machine-id") {
                            extra.insert("machine_id".to_string(), mid);
                        }
                        next.payload = CredentialPayload::Token {
                            access_token: tok,
                            refresh_token: rt,
                            expires_at: exp,
                            extra,
                        };
                        has_token = true;
                    } else {
                        next.payload = CredentialPayload::LocalSnapshot {
                            files: HashMap::new(),
                        };
                    }
                }
                CredentialPayload::Cookies { .. } => {}
            }
            let needs_reauth = !has_token;
            let status = if needs_reauth {
                keep_non_active_status("expired")
            } else {
                keep_non_active_status(current_status)
            };
            SanitizedCredential {
                envelope: next,
                status,
                needs_reauth,
                cold_switch_needs_rebind: false,
            }
        }
        "minimax_code_cn" | "workbuddy" | "workbuddy_ai" | "lobsterai" => {
            let mut next = envelope.clone();
            let mut has_token = false;
            match &envelope.payload {
                CredentialPayload::Token { access_token, .. } => {
                    has_token = !access_token.trim().is_empty();
                }
                CredentialPayload::LocalSnapshot { files } => {
                    if let Some(tok) = decode_snapshot_text(files, "decrypted_token.txt") {
                        let rt = decode_snapshot_text(files, "decrypted_refresh_token.txt");
                        let exp = decode_snapshot_text(files, "decrypted_expires_at.txt")
                            .and_then(|s| parse_expires_at(&s));
                        let mut extra = HashMap::new();
                        if tool_id == "workbuddy" || tool_id == "workbuddy_ai" {
                            let auth_filename = if tool_id == "workbuddy_ai" {
                                "workbuddy-desktop-ai.info"
                            } else {
                                "workbuddy-desktop.info"
                            };
                            if let Some(info_raw) = decode_snapshot_text(files, auth_filename) {
                                if let Ok(info_json) =
                                    serde_json::from_str::<serde_json::Value>(&info_raw)
                                {
                                    for (ptr, key) in [
                                        ("/auth/endpoint", "endpoint"),
                                        ("/auth/domain", "domain"),
                                        ("/account/enterpriseId", "enterprise_id"),
                                    ] {
                                        if let Some(val) =
                                            info_json.pointer(ptr).and_then(|v| v.as_str())
                                        {
                                            let trimmed = val.trim();
                                            if !trimmed.is_empty() {
                                                extra.insert(key.to_string(), trimmed.to_string());
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        next.payload = CredentialPayload::Token {
                            access_token: tok,
                            refresh_token: rt,
                            expires_at: exp,
                            extra,
                        };
                        has_token = true;
                    } else {
                        next.payload = CredentialPayload::LocalSnapshot {
                            files: HashMap::new(),
                        };
                    }
                }
                CredentialPayload::Cookies { .. } => {}
            }
            let needs_reauth = !has_token;
            let status = if needs_reauth {
                keep_non_active_status("expired")
            } else {
                keep_non_active_status(current_status)
            };
            SanitizedCredential {
                envelope: next,
                status,
                needs_reauth,
                cold_switch_needs_rebind: false,
            }
        }
        "codearts" => {
            let is_isolated = matches!(
                &envelope.payload,
                CredentialPayload::Token { access_token, extra, .. }
                if !access_token.trim().is_empty()
                    && extra.get("codearts_mode").map(String::as_str) == Some("isolated_oauth")
            );
            if is_isolated {
                SanitizedCredential {
                    envelope: envelope.clone(),
                    status: keep_non_active_status(current_status),
                    needs_reauth: false,
                    cold_switch_needs_rebind: false,
                }
            } else {
                let mut next = envelope.clone();
                if matches!(&next.payload, CredentialPayload::LocalSnapshot { .. }) {
                    next.payload = CredentialPayload::LocalSnapshot {
                        files: HashMap::new(),
                    };
                }
                SanitizedCredential {
                    envelope: next,
                    status: keep_non_active_status("expired"),
                    needs_reauth: true,
                    cold_switch_needs_rebind: false,
                }
            }
        }
        "doubaowork" => {
            let mut next = envelope.clone();
            match &envelope.payload {
                CredentialPayload::Token { access_token, .. }
                    if !access_token.trim().is_empty() =>
                {
                    SanitizedCredential {
                        envelope: next,
                        status: keep_non_active_status(current_status),
                        needs_reauth: false,
                        cold_switch_needs_rebind: true,
                    }
                }
                CredentialPayload::LocalSnapshot { files } => {
                    if let Some(cookie_tok) = decode_snapshot_text(files, "decrypted_token.txt") {
                        next.payload = CredentialPayload::Token {
                            access_token: cookie_tok,
                            refresh_token: None,
                            expires_at: None,
                            extra: HashMap::new(),
                        };
                        SanitizedCredential {
                            envelope: next,
                            status: keep_non_active_status(current_status),
                            needs_reauth: false,
                            cold_switch_needs_rebind: true,
                        }
                    } else {
                        next.payload = CredentialPayload::LocalSnapshot {
                            files: HashMap::new(),
                        };
                        SanitizedCredential {
                            envelope: next,
                            status: keep_non_active_status("expired"),
                            needs_reauth: true,
                            cold_switch_needs_rebind: true,
                        }
                    }
                }
                CredentialPayload::Cookies { cookies, .. } if !cookies.is_empty() => {
                    SanitizedCredential {
                        envelope: next,
                        status: keep_non_active_status(current_status),
                        needs_reauth: false,
                        cold_switch_needs_rebind: true,
                    }
                }
                _ => {
                    next.payload = CredentialPayload::LocalSnapshot {
                        files: HashMap::new(),
                    };
                    SanitizedCredential {
                        envelope: next,
                        status: keep_non_active_status("expired"),
                        needs_reauth: true,
                        cold_switch_needs_rebind: true,
                    }
                }
            }
        }
        _ => {
            let mut next = envelope.clone();
            if let CredentialPayload::LocalSnapshot { files } = &next.payload {
                if let Some(tok) = decode_snapshot_text(files, "decrypted_token.txt") {
                    let rt = decode_snapshot_text(files, "decrypted_refresh_token.txt");
                    next.payload = CredentialPayload::Token {
                        access_token: tok,
                        refresh_token: rt,
                        expires_at: None,
                        extra: HashMap::new(),
                    };
                }
            }
            SanitizedCredential {
                envelope: next,
                status: keep_non_active_status(current_status),
                needs_reauth: false,
                cold_switch_needs_rebind: false,
            }
        }
    }
}

fn strip_large_snapshot_for_disaster_recovery(
    tool_id: &str,
    envelope: &CredentialEnvelope,
    current_status: &str,
) -> SanitizedCredential {
    if tool_id == "doubaowork" {
        if let CredentialPayload::LocalSnapshot { files } = &envelope.payload {
            if files.contains_key("doubaowork_profile.zip") {
                let mut stripped = files.clone();
                stripped.remove("doubaowork_profile.zip");
                let mut next = envelope.clone();
                next.payload = CredentialPayload::LocalSnapshot { files: stripped };
                let has_tok = decode_snapshot_text(files, "decrypted_token.txt").is_some();
                let status = if has_tok || matches!(current_status, "disabled" | "risk_paused") {
                    current_status.to_string()
                } else {
                    "expired".to_string()
                };
                return SanitizedCredential {
                    envelope: next,
                    status,
                    needs_reauth: !has_tok,
                    cold_switch_needs_rebind: true,
                };
            }
        }
    }
    SanitizedCredential {
        envelope: envelope.clone(),
        status: current_status.to_string(),
        needs_reauth: false,
        cold_switch_needs_rebind: false,
    }
}

fn sanitize_settings_for_export(mut settings: AppSettingsDto) -> AppSettingsDto {
    settings.custom_client_paths.clear();
    settings.trusted_client_paths.clear();
    settings.trusted_client_path_hashes.clear();
    settings.trusted_adapters.clear();
    settings.trusted_adapter_hashes.clear();
    settings.launch_at_login = false;
    settings.launch_at_login_warning = None;
    settings.capsule_position = None;
    settings.capsule_enabled = false;
    settings.capsule_pinned = false;
    settings
}

pub fn is_gateway_port_available_for_import(port: u16, current_gateway_port: u16) -> bool {
    if port == current_gateway_port {
        return true;
    }
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// 合并同主键的 `gateway_usage_daily` 行。
///
/// 计数器语义：所有 `*_count` / `*_tokens` / `ttft_sum_ms` / `gen_duration_ms` 均为
/// 该日该维度下的单调累计值，`ttft_hist_json` 为各延迟桶的累计计数数组。
/// - 同机（`same_machine = true`）：备份与本地是同一份历史的快照，按 `updated_at`
///   取新，避免旧备份把本地已累计的计数整体回退，也避免同机重复累加。
/// - 异机：两边代表不同机器上的独立请求，按字段累加计数并逐桶累加直方图，
///   展示名优先取非空值，`updated_at` 取较新者。
fn merge_usage_daily_record(
    local: &BackupUsageDailyRecord,
    incoming: &BackupUsageDailyRecord,
    same_machine: bool,
) -> BackupUsageDailyRecord {
    if same_machine {
        return if incoming.updated_at > local.updated_at {
            incoming.clone()
        } else {
            local.clone()
        };
    }
    let mut hist = crate::storage::usage::parse_hist(&local.ttft_hist_json);
    let incoming_hist = crate::storage::usage::parse_hist(&incoming.ttft_hist_json);
    crate::storage::usage::merge_hist(&mut hist, &incoming_hist);
    BackupUsageDailyRecord {
        date: local.date.clone(),
        tool_id: local.tool_id.clone(),
        account_id: local.account_id.clone(),
        pool_id: local.pool_id.clone(),
        agent_id: local.agent_id.clone(),
        model: local.model.clone(),
        account_label: if incoming.account_label.is_empty() {
            local.account_label.clone()
        } else {
            incoming.account_label.clone()
        },
        pool_name: if incoming.pool_name.is_empty() {
            local.pool_name.clone()
        } else {
            incoming.pool_name.clone()
        },
        request_count: local.request_count.saturating_add(incoming.request_count),
        success_count: local.success_count.saturating_add(incoming.success_count),
        failover_count: local.failover_count.saturating_add(incoming.failover_count),
        failed_count: local.failed_count.saturating_add(incoming.failed_count),
        measured_count: local.measured_count.saturating_add(incoming.measured_count),
        cache_eligible_count: local
            .cache_eligible_count
            .saturating_add(incoming.cache_eligible_count),
        cache_unknown_count: local
            .cache_unknown_count
            .saturating_add(incoming.cache_unknown_count),
        cache_unknown_tokens: local
            .cache_unknown_tokens
            .saturating_add(incoming.cache_unknown_tokens),
        input_tokens: local.input_tokens.saturating_add(incoming.input_tokens),
        output_tokens: local.output_tokens.saturating_add(incoming.output_tokens),
        cache_read_tokens: local
            .cache_read_tokens
            .saturating_add(incoming.cache_read_tokens),
        cache_write_tokens: local
            .cache_write_tokens
            .saturating_add(incoming.cache_write_tokens),
        reasoning_tokens: local
            .reasoning_tokens
            .saturating_add(incoming.reasoning_tokens),
        ttft_sum_ms: local.ttft_sum_ms.saturating_add(incoming.ttft_sum_ms),
        ttft_count: local.ttft_count.saturating_add(incoming.ttft_count),
        ttft_hist_json: serde_json::to_string(&hist.to_vec()).unwrap_or_else(|_| "[]".to_string()),
        gen_output_tokens: local
            .gen_output_tokens
            .saturating_add(incoming.gen_output_tokens),
        gen_duration_ms: local
            .gen_duration_ms
            .saturating_add(incoming.gen_duration_ms),
        estimated_tokens: local
            .estimated_tokens
            .saturating_add(incoming.estimated_tokens),
        updated_at: if incoming.updated_at > local.updated_at {
            incoming.updated_at.clone()
        } else {
            local.updated_at.clone()
        },
    }
}

fn backup_account_uid_hash(
    master_key: &[u8; 32],
    tool_id: &str,
    envelope: &CredentialEnvelope,
) -> String {
    if is_api_provider_tool_id(tool_id) {
        if let CredentialPayload::Token { access_token, .. } = &envelope.payload {
            let trimmed = access_token.trim();
            if !trimmed.is_empty() {
                return crypto::compute_uid_hash_hmac(master_key, tool_id, trimmed);
            }
        }
    }
    crypto::compute_uid_hash_hmac(master_key, tool_id, &envelope.uid)
}

impl QwitchDatabase {
    /// 从当前数据库读取各类数据并按备份模式构建 `BackupPayload`。
    pub fn build_backup_payload(
        &self,
        master_key: &[u8; 32],
        mode: BackupMode,
        include_large_snapshots: bool,
    ) -> Result<BackupPayload, BackupError> {
        let conn = self.conn();

        // 1. api_providers
        let mut api_stmt = conn.prepare(
            "SELECT id, name, preset_id, base_url, wire_protocol, auth_scheme,
                    auth_header_name, extra_headers_json, models_path, manual_models_json,
                    allow_lan_http, accent_color, icon, enabled, created_at, updated_at
             FROM api_providers ORDER BY created_at ASC",
        )?;
        let api_providers = api_stmt
            .query_map([], |row| {
                Ok(BackupApiProviderRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    preset_id: row.get(2)?,
                    base_url: row.get(3)?,
                    wire_protocol: row.get(4)?,
                    auth_scheme: row.get(5)?,
                    auth_header_name: row.get(6)?,
                    extra_headers_json: row.get(7)?,
                    models_path: row.get(8)?,
                    manual_models_json: row.get(9)?,
                    allow_lan_http: row.get::<_, i64>(10)? != 0,
                    accent_color: row.get(11)?,
                    icon: row.get(12)?,
                    enabled: row.get::<_, i64>(13)? != 0,
                    created_at: row.get(14)?,
                    updated_at: row.get(15)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        // 2. accounts
        let mut acc_stmt = conn.prepare(
            "SELECT id, tool_id, label, account_name, uid_masked, email_masked, status,
                    device_id_masked, device_type, encrypted_credential, last_claimed_at,
                    credential_expires_at, renewal_mode, created_at, updated_at
             FROM accounts ORDER BY created_at ASC",
        )?;
        let acc_rows = acc_stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Vec<u8>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, Option<String>>(11)?,
                row.get::<_, Option<String>>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
            ))
        })?;

        let mut accounts = Vec::new();
        for row_res in acc_rows {
            let (
                id,
                tool_id,
                label,
                account_name,
                uid_masked,
                email_masked,
                status,
                device_id_masked,
                device_type,
                encrypted_blob,
                last_claimed_at,
                credential_expires_at,
                renewal_mode,
                created_at,
                updated_at,
            ) = row_res?;

            let aad = crypto::credential_aad(&tool_id, &id);
            let envelope = crypto::decrypt_credential(master_key, &aad, &encrypted_blob)?;
            let sanitized = match mode {
                BackupMode::Migration => {
                    sanitize_credential_for_cross_machine(&tool_id, &envelope, &status)
                }
                BackupMode::DisasterRecovery => {
                    if include_large_snapshots {
                        SanitizedCredential {
                            envelope,
                            status,
                            needs_reauth: false,
                            cold_switch_needs_rebind: false,
                        }
                    } else {
                        strip_large_snapshot_for_disaster_recovery(&tool_id, &envelope, &status)
                    }
                }
            };

            accounts.push(BackupAccountRecord {
                id,
                tool_id,
                label,
                account_name,
                uid_masked,
                email_masked,
                status: sanitized.status,
                device_id_masked,
                device_type,
                last_claimed_at,
                credential_expires_at,
                renewal_mode,
                created_at,
                updated_at,
                envelope: sanitized.envelope,
                needs_reauth: sanitized.needs_reauth,
                cold_switch_needs_rebind: sanitized.cold_switch_needs_rebind,
            });
        }

        // 3. account_pools
        let mut pool_stmt = conn.prepare(
            "SELECT id, slug, name, description, scene_tag, strategy, affinity_mode,
                    skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                    fallback_api_key_enabled, enabled, created_at, updated_at
             FROM account_pools ORDER BY created_at ASC",
        )?;
        let account_pools = pool_stmt
            .query_map([], |row| {
                Ok(BackupPoolRecord {
                    id: row.get(0)?,
                    slug: row.get(1)?,
                    name: row.get(2)?,
                    description: row.get(3)?,
                    scene_tag: row.get(4)?,
                    strategy: row.get(5)?,
                    affinity_mode: row.get(6)?,
                    skip_active_client_account: row.get::<_, i64>(7)? != 0,
                    cooldown_seconds: row.get(8)?,
                    auto_refresh_on_401: row.get::<_, i64>(9)? != 0,
                    fallback_api_key_enabled: row.get::<_, i64>(10)? != 0,
                    enabled: row.get::<_, i64>(11)? != 0,
                    created_at: row.get(12)?,
                    updated_at: row.get(13)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        // 4. pool_members
        let mut pm_stmt = conn.prepare(
            "SELECT id, pool_id, account_id, supported_models_json, tier, priority, enabled
             FROM pool_members ORDER BY priority ASC",
        )?;
        let pool_members = pm_stmt
            .query_map([], |row| {
                Ok(BackupPoolMemberRecord {
                    id: row.get(0)?,
                    pool_id: row.get(1)?,
                    account_id: row.get(2)?,
                    supported_models_json: row.get(3)?,
                    tier: row.get(4)?,
                    priority: row.get(5)?,
                    enabled: row.get::<_, i64>(6)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        // 5. pool_model_policies
        let mut pmp_stmt = conn.prepare(
            "SELECT pool_id, model_id, enabled, fallback_model_id, claude_alias_id, default_thinking
             FROM pool_model_policies",
        )?;
        let pool_model_policies = pmp_stmt
            .query_map([], |row| {
                Ok(BackupPoolModelPolicyRecord {
                    pool_id: row.get(0)?,
                    model_id: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    fallback_model_id: row.get(3)?,
                    claude_alias_id: row.get(4)?,
                    default_thinking: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        // 6. account_discovered_models
        let mut dm_stmt = conn.prepare(
            "SELECT account_id, tool_id, models_json, updated_at FROM account_discovered_models",
        )?;
        let account_discovered_models = dm_stmt
            .query_map([], |row| {
                Ok(BackupDiscoveredModelsRecord {
                    account_id: row.get(0)?,
                    tool_id: row.get(1)?,
                    models_json: row.get(2)?,
                    updated_at: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        // 7. agent_bindings
        let mut ab_stmt = conn.prepare(
            "SELECT agent_id, mounted_pool_ids_json, default_model_key, options_json, updated_at
             FROM agent_bindings",
        )?;
        let agent_bindings = ab_stmt
            .query_map([], |row| {
                let pools_json: String = row.get(1)?;
                let mounted_pool_ids: Vec<String> =
                    serde_json::from_str(&pools_json).unwrap_or_default();
                Ok(BackupAgentBindingRecord {
                    agent_id: row.get(0)?,
                    mounted_pool_ids,
                    default_model_key: row.get(2)?,
                    options_json: row.get(3)?,
                    updated_at: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        // 8. app_settings (仅迁移 key = 'app.settings' 单行)
        let app_settings: Option<AppSettingsDto> = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'app.settings'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|raw| serde_json::from_str::<AppSettingsDto>(&raw).ok())
            .map(sanitize_settings_for_export);

        // 9. plugin_states (仅迁移 builtin；external 仅记录提示)
        let mut ps_stmt = conn.prepare(
            "SELECT plugin_id, kind, source, enabled, added, pinned_hash, overrides_builtin,
                    migrated_from_v1, permissions, installed_at, updated_at
             FROM plugin_states ORDER BY plugin_id ASC",
        )?;
        let mut plugin_states = Vec::new();
        let mut external_plugin_hints = Vec::new();
        for row_res in ps_stmt.query_map([], |row| {
            Ok(BackupPluginStateRecord {
                plugin_id: row.get(0)?,
                kind: row.get(1)?,
                source: row.get(2)?,
                enabled: row.get::<_, i64>(3)? != 0,
                added: row.get::<_, i64>(4)? != 0,
                pinned_hash: row.get(5)?,
                overrides_builtin: row.get::<_, i64>(6)? != 0,
                migrated_from_v1: row.get::<_, i64>(7)? != 0,
                permissions: row.get(8)?,
                installed_at: row.get(9)?,
                updated_at: row.get(10)?,
            })
        })? {
            let rec = row_res?;
            if rec.source == "external" {
                external_plugin_hints.push(rec.plugin_id);
            } else {
                plugin_states.push(rec);
            }
        }

        // 10. plugin_orders
        let mut po_stmt = conn.prepare(
            "SELECT direction, plugin_id, position, updated_at
             FROM plugin_orders ORDER BY direction ASC, position ASC",
        )?;
        let plugin_orders = po_stmt
            .query_map([], |row| {
                Ok(BackupPluginOrderRecord {
                    direction: row.get(0)?,
                    plugin_id: row.get(1)?,
                    position: row.get(2)?,
                    updated_at: row.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        // 10.5 api_model_pricing（独立 app_settings 键，不随 app.settings 导出）
        let api_model_pricing: HashMap<String, ApiModelPriceEntry> = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = ?1",
                params![USAGE_PRICING_SETTING_KEY],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        // 11. quota_snapshots (每账号最新一条)
        let mut qs_stmt = conn.prepare(
            "SELECT q.id, q.account_id, q.plan_name, q.claim_status, q.buckets_json, q.fetched_at
             FROM quota_snapshots q
             INNER JOIN (
                 SELECT account_id, MAX(fetched_at) AS max_fetched
                 FROM quota_snapshots
                 GROUP BY account_id
             ) latest ON q.account_id = latest.account_id AND q.fetched_at = latest.max_fetched",
        )?;
        let mut seen_acc = HashSet::new();
        let mut quota_snapshots = Vec::new();
        for row_res in qs_stmt.query_map([], |row| {
            Ok(BackupQuotaSnapshotRecord {
                id: row.get(0)?,
                account_id: row.get(1)?,
                plan_name: row.get(2)?,
                claim_status: row.get(3)?,
                buckets_json: row.get(4)?,
                fetched_at: row.get(5)?,
            })
        })? {
            let rec = row_res?;
            if seen_acc.insert(rec.account_id.clone()) {
                quota_snapshots.push(rec);
            }
        }

        // 12. gateway_usage_daily (最近 90 天)
        let cutoff_date = (Utc::now()
            .with_timezone(&crate::storage::cst_offset())
            .date_naive()
            - chrono::Duration::days(89))
        .format("%Y-%m-%d")
        .to_string();
        let mut usage_stmt = conn.prepare(
            "SELECT date, tool_id, account_id, pool_id, agent_id, model,
                    account_label, pool_name,
                    request_count, success_count, failover_count, failed_count,
                    measured_count, cache_eligible_count,
                    cache_unknown_count, cache_unknown_tokens,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                    ttft_sum_ms, ttft_count, ttft_hist_json,
                    gen_output_tokens, gen_duration_ms, estimated_tokens, updated_at
             FROM gateway_usage_daily
             WHERE date >= ?1
             ORDER BY date DESC",
        )?;
        let gateway_usage_daily = usage_stmt
            .query_map(params![cutoff_date], |r| {
                Ok(BackupUsageDailyRecord {
                    date: r.get(0)?,
                    tool_id: r.get(1)?,
                    account_id: r.get(2)?,
                    pool_id: r.get(3)?,
                    agent_id: r.get(4)?,
                    model: r.get(5)?,
                    account_label: r.get(6)?,
                    pool_name: r.get(7)?,
                    request_count: r.get(8)?,
                    success_count: r.get(9)?,
                    failover_count: r.get(10)?,
                    failed_count: r.get(11)?,
                    measured_count: r.get(12)?,
                    cache_eligible_count: r.get(13)?,
                    cache_unknown_count: r.get(14)?,
                    cache_unknown_tokens: r.get(15)?,
                    input_tokens: r.get(16)?,
                    output_tokens: r.get(17)?,
                    cache_read_tokens: r.get(18)?,
                    cache_write_tokens: r.get(19)?,
                    reasoning_tokens: r.get(20)?,
                    ttft_sum_ms: r.get(21)?,
                    ttft_count: r.get(22)?,
                    ttft_hist_json: r.get(23)?,
                    gen_output_tokens: r.get(24)?,
                    gen_duration_ms: r.get(25)?,
                    estimated_tokens: r.get(26)?,
                    updated_at: r.get(27)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(BackupPayload {
            accounts,
            api_providers,
            account_pools,
            pool_members,
            pool_model_policies,
            account_discovered_models,
            agent_bindings,
            app_settings,
            plugin_states,
            plugin_orders,
            quota_snapshots,
            external_plugin_hints,
            gateway_usage_daily,
            api_model_pricing,
        })
    }

    /// 阶段一：只读 Diff 预览。
    pub fn preview_backup_payload(
        &self,
        master_key: &[u8; 32],
        header: &BackupHeader,
        payload: &BackupPayload,
        current_gateway_port: u16,
    ) -> Result<BackupPreviewReport, BackupError> {
        let is_same_machine = header.source_machine_hash == source_machine_hash(master_key)
            && header.source_os == current_os_name();
        let downgraded_to_cross_machine =
            header.backup_mode == BackupMode::DisasterRecovery && !is_same_machine;
        let force_cross_machine = header.backup_mode == BackupMode::Migration || !is_same_machine;

        let conn = self.conn();

        let mut existing_accounts: HashSet<(String, String)> = HashSet::new();
        {
            let mut stmt = conn.prepare("SELECT tool_id, uid_hash FROM accounts")?;
            for row in
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            {
                existing_accounts.insert(row?);
            }
        }

        let mut new_accounts_count = 0usize;
        let mut conflict_accounts_count = 0usize;
        let mut needs_reauth_accounts = Vec::new();
        let mut cold_switch_rebind_accounts = Vec::new();

        for acc in &payload.accounts {
            let new_uid_hash = backup_account_uid_hash(master_key, &acc.tool_id, &acc.envelope);
            if existing_accounts.contains(&(acc.tool_id.clone(), new_uid_hash)) {
                conflict_accounts_count += 1;
            } else {
                new_accounts_count += 1;
            }

            let (needs_reauth, cold_rebind) = if force_cross_machine {
                let s =
                    sanitize_credential_for_cross_machine(&acc.tool_id, &acc.envelope, &acc.status);
                (s.needs_reauth, s.cold_switch_needs_rebind)
            } else {
                (acc.needs_reauth, acc.cold_switch_needs_rebind)
            };

            if needs_reauth {
                needs_reauth_accounts.push(BackupPreviewAccountItem {
                    tool_id: acc.tool_id.clone(),
                    label: acc.label.clone(),
                    needs_reauth: true,
                    cold_switch_needs_rebind: cold_rebind,
                });
            } else if cold_rebind {
                cold_switch_rebind_accounts.push(BackupPreviewAccountItem {
                    tool_id: acc.tool_id.clone(),
                    label: acc.label.clone(),
                    needs_reauth: false,
                    cold_switch_needs_rebind: true,
                });
            }
        }

        let mut existing_providers: HashSet<String> = HashSet::new();
        {
            let mut stmt = conn.prepare("SELECT id FROM api_providers")?;
            for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
                existing_providers.insert(row?);
            }
        }
        let mut new_api_providers_count = 0usize;
        let mut conflict_api_providers_count = 0usize;
        for p in &payload.api_providers {
            if existing_providers.contains(&p.id) {
                conflict_api_providers_count += 1;
            } else {
                new_api_providers_count += 1;
            }
        }

        let mut existing_pools: HashMap<String, usize> = HashMap::new();
        {
            let mut stmt = conn.prepare(
                "SELECT p.slug, COUNT(m.id)
                 FROM account_pools p
                 LEFT JOIN pool_members m ON m.pool_id = p.id
                 GROUP BY p.id",
            )?;
            for row in stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
            })? {
                let (slug, cnt) = row?;
                existing_pools.insert(slug, cnt);
            }
        }

        let mut new_pools_count = 0usize;
        let mut conflict_pools_count = 0usize;
        let mut empty_dedicated_pools_to_merge = Vec::new();
        for pool in &payload.account_pools {
            match existing_pools.get(&pool.slug) {
                Some(&0) => {
                    empty_dedicated_pools_to_merge.push(pool.slug.clone());
                }
                Some(_) => {
                    conflict_pools_count += 1;
                }
                None => {
                    new_pools_count += 1;
                }
            }
        }

        let backup_gateway_port = payload.app_settings.as_ref().map(|s| s.gateway_port);
        let gateway_port_conflict = backup_gateway_port
            .is_some_and(|p| !is_gateway_port_available_for_import(p, current_gateway_port));

        Ok(BackupPreviewReport {
            format_version: header.format_version,
            app_version: header.app_version.clone(),
            backup_mode: header.backup_mode,
            created_at: header.created_at.clone(),
            source_os: header.source_os.clone(),
            is_same_machine,
            downgraded_to_cross_machine,
            new_accounts_count,
            conflict_accounts_count,
            needs_reauth_accounts,
            cold_switch_rebind_accounts,
            new_api_providers_count,
            conflict_api_providers_count,
            new_pools_count,
            conflict_pools_count,
            empty_dedicated_pools_to_merge,
            agent_bindings_count: payload.agent_bindings.len(),
            external_plugin_hints: payload.external_plugin_hints.clone(),
            backup_gateway_port,
            gateway_port_conflict,
            includes_large_snapshots: header.includes_large_snapshots,
            backup_file_size_bytes: 0,
        })
    }

    /// 阶段二：原子导入（热备回滚点 + 单事务 `IMMEDIATE` 裸 SQL 写入）。
    pub fn apply_backup_payload(
        &self,
        data_dir: &Path,
        master_key: &[u8; 32],
        header: &BackupHeader,
        payload: &BackupPayload,
        strategy: BackupConflictStrategy,
        current_gateway_port: u16,
    ) -> Result<ApplyBackupResult, BackupError> {
        let is_same_machine = header.source_machine_hash == source_machine_hash(master_key)
            && header.source_os == current_os_name();
        let downgraded_to_cross_machine =
            header.backup_mode == BackupMode::DisasterRecovery && !is_same_machine;
        let force_cross_machine = header.backup_mode == BackupMode::Migration || !is_same_machine;

        let mut conn = self.conn();

        // 1. 目标库非空时生成热备回滚文件 qwitch.db.pre-import.bak
        // 判定「目标库非空」时不能只看账号/API 厂商/号池：只有设置、插件、
        // 绑定或用量数据的库同样会被导入改写，必须同样先生成回滚点。
        let existing_total: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM accounts)
                  + (SELECT COUNT(*) FROM api_providers)
                  + (SELECT COUNT(*) FROM account_pools)
                  + (SELECT COUNT(*) FROM app_settings)
                  + (SELECT COUNT(*) FROM plugin_states)
                  + (SELECT COUNT(*) FROM agent_bindings)
                  + (SELECT COUNT(*) FROM gateway_usage_daily)",
            [],
            |r| r.get(0),
        )?;
        let rollback_backup_path = if existing_total > 0 {
            let bak_path = data_dir.join("qwitch.db.pre-import.bak");
            if bak_path.exists() {
                let _ = std::fs::remove_file(&bak_path);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&bak_path)
                    .map_err(|e| {
                        BackupError::Io(format!("ERR_BACKUP_IMPORT_ROLLBACK_CREATE_FAILED|{e}"))
                    })?;
            }
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            let bak_res = (|| -> Result<(), BackupError> {
                let mut dest = Connection::open(&bak_path)?;
                let op = rusqlite::backup::Backup::new(&conn, &mut dest)?;
                op.run_to_completion(1024, std::time::Duration::ZERO, None)?;
                Ok(())
            })();
            if let Err(e) = bak_res {
                let _ = std::fs::remove_file(&bak_path);
                return Err(e);
            }
            Some(bak_path.to_string_lossy().to_string())
        } else {
            None
        };

        // 提前探测端口可用性（不阻塞 SQLite 事务）
        let backup_port_opt = payload.app_settings.as_ref().map(|s| s.gateway_port);
        let gateway_port_conflict = backup_port_opt
            .is_some_and(|p| !is_gateway_port_available_for_import(p, current_gateway_port));

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let now = Utc::now().to_rfc3339();

        // A. api_providers（必须在 accounts 之前写入）
        let mut imported_api_providers = 0usize;
        for p in &payload.api_providers {
            let exists: Option<String> = tx
                .query_row(
                    "SELECT id FROM api_providers WHERE id = ?1",
                    params![p.id],
                    |r| r.get(0),
                )
                .optional()?;
            match (exists, strategy) {
                (Some(_), BackupConflictStrategy::Skip) => {}
                (Some(_), BackupConflictStrategy::Overwrite) => {
                    tx.execute(
                        "UPDATE api_providers
                         SET name = ?2, preset_id = ?3, base_url = ?4, wire_protocol = ?5,
                             auth_scheme = ?6, auth_header_name = ?7, extra_headers_json = ?8,
                             models_path = ?9, manual_models_json = ?10, allow_lan_http = ?11,
                             accent_color = ?12, icon = ?13, enabled = ?14, updated_at = ?15
                         WHERE id = ?1",
                        params![
                            p.id,
                            p.name,
                            p.preset_id,
                            p.base_url,
                            p.wire_protocol,
                            p.auth_scheme,
                            p.auth_header_name,
                            p.extra_headers_json,
                            p.models_path,
                            p.manual_models_json,
                            p.allow_lan_http as i64,
                            p.accent_color,
                            p.icon,
                            p.enabled as i64,
                            now,
                        ],
                    )?;
                    imported_api_providers += 1;
                }
                (None, _) => {
                    tx.execute(
                        "INSERT INTO api_providers (
                            id, name, preset_id, base_url, wire_protocol, auth_scheme,
                            auth_header_name, extra_headers_json, models_path, manual_models_json,
                            allow_lan_http, accent_color, icon, enabled, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
                        params![
                            p.id,
                            p.name,
                            p.preset_id,
                            p.base_url,
                            p.wire_protocol,
                            p.auth_scheme,
                            p.auth_header_name,
                            p.extra_headers_json,
                            p.models_path,
                            p.manual_models_json,
                            p.allow_lan_http as i64,
                            p.accent_color,
                            p.icon,
                            p.enabled as i64,
                            p.created_at,
                            p.updated_at,
                        ],
                    )?;
                    imported_api_providers += 1;
                }
            }
        }

        // B. accounts（按 (tool_id, new_uid_hash) 匹配，维护 old_account_id -> new_account_id）
        let mut account_id_map: HashMap<String, String> = HashMap::new();
        let mut imported_accounts = 0usize;
        let mut skipped_accounts = 0usize;
        let mut overwritten_accounts = 0usize;
        let mut needs_reauth_accounts = Vec::new();
        let mut cold_switch_rebind_accounts = Vec::new();

        for acc in &payload.accounts {
            let mut sanitized = if force_cross_machine {
                sanitize_credential_for_cross_machine(&acc.tool_id, &acc.envelope, &acc.status)
            } else {
                SanitizedCredential {
                    envelope: acc.envelope.clone(),
                    status: acc.status.clone(),
                    needs_reauth: acc.needs_reauth,
                    cold_switch_needs_rebind: acc.cold_switch_needs_rebind,
                }
            };

            let new_uid_hash =
                backup_account_uid_hash(master_key, &acc.tool_id, &sanitized.envelope);
            if is_api_provider_tool_id(&acc.tool_id) {
                sanitized.envelope.uid = new_uid_hash.clone();
            }
            let existing_id: Option<String> = tx
                .query_row(
                    "SELECT id FROM accounts WHERE tool_id = ?1 AND uid_hash = ?2",
                    params![acc.tool_id, new_uid_hash],
                    |r| r.get(0),
                )
                .optional()?;

            let caps = sanitized.envelope.account_capabilities();
            let (credential_expires_at, renewal_mode) = sanitized.envelope.renewal_metadata();

            match (existing_id, strategy) {
                (Some(eid), BackupConflictStrategy::Skip) => {
                    account_id_map.insert(acc.id.clone(), eid);
                    skipped_accounts += 1;
                }
                (Some(eid), BackupConflictStrategy::Overwrite) => {
                    let aad = crypto::credential_aad(&acc.tool_id, &eid);
                    let blob = crypto::encrypt_credential(master_key, &aad, &sanitized.envelope)?;
                    tx.execute(
                        "UPDATE accounts
                         SET label = ?2, account_name = ?3, uid_masked = ?4, email_masked = ?5,
                             status = ?6, has_local_snapshot = ?7, has_api_token = ?8,
                             device_id_masked = ?9, device_type = ?10, encrypted_credential = ?11,
                             last_claimed_at = ?12, credential_expires_at = ?13, renewal_mode = ?14,
                             updated_at = ?15, label_key = NULL, label_params_json = NULL,
                             codearts_mode = ?16
                         WHERE id = ?1",
                        params![
                            eid,
                            acc.label,
                            acc.account_name,
                            acc.uid_masked,
                            acc.email_masked,
                            sanitized.status,
                            caps.has_local_snapshot as i64,
                            caps.has_api_token as i64,
                            acc.device_id_masked,
                            acc.device_type,
                            blob,
                            acc.last_claimed_at,
                            credential_expires_at,
                            renewal_mode,
                            now,
                            super::codearts_mode_from_envelope(&sanitized.envelope),
                        ],
                    )?;
                    account_id_map.insert(acc.id.clone(), eid);
                    overwritten_accounts += 1;
                    if sanitized.needs_reauth {
                        needs_reauth_accounts.push(BackupPreviewAccountItem {
                            tool_id: acc.tool_id.clone(),
                            label: acc.label.clone(),
                            needs_reauth: true,
                            cold_switch_needs_rebind: sanitized.cold_switch_needs_rebind,
                        });
                    } else if sanitized.cold_switch_needs_rebind {
                        cold_switch_rebind_accounts.push(BackupPreviewAccountItem {
                            tool_id: acc.tool_id.clone(),
                            label: acc.label.clone(),
                            needs_reauth: false,
                            cold_switch_needs_rebind: true,
                        });
                    }
                }
                (None, _) => {
                    let id_taken: Option<String> = tx
                        .query_row(
                            "SELECT id FROM accounts WHERE id = ?1",
                            params![acc.id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let target_id = if id_taken.is_some() {
                        Uuid::new_v4().to_string()
                    } else {
                        acc.id.clone()
                    };
                    let aad = crypto::credential_aad(&acc.tool_id, &target_id);
                    let blob = crypto::encrypt_credential(master_key, &aad, &sanitized.envelope)?;
                    let is_active_val: i64 = 0; // 导入后不假定本机客户端已登录该账号
                    tx.execute(
                        "INSERT INTO accounts (
                            id, tool_id, label, uid_masked, uid_hash, email_masked, status,
                            is_active_on_client, has_local_snapshot, has_api_token,
                            device_id_masked, device_type, encrypted_credential,
                            last_claimed_at, created_at, updated_at,
                            credential_expires_at, renewal_mode, account_name, codearts_mode
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
                        params![
                            target_id,
                            acc.tool_id,
                            acc.label,
                            acc.uid_masked,
                            new_uid_hash,
                            acc.email_masked,
                            sanitized.status,
                            is_active_val,
                            caps.has_local_snapshot as i64,
                            caps.has_api_token as i64,
                            acc.device_id_masked,
                            acc.device_type,
                            blob,
                            acc.last_claimed_at,
                            acc.created_at,
                            acc.updated_at,
                            credential_expires_at,
                            renewal_mode,
                            acc.account_name,
                            super::codearts_mode_from_envelope(&sanitized.envelope),
                        ],
                    )?;
                    account_id_map.insert(acc.id.clone(), target_id);
                    imported_accounts += 1;
                    if sanitized.needs_reauth {
                        needs_reauth_accounts.push(BackupPreviewAccountItem {
                            tool_id: acc.tool_id.clone(),
                            label: acc.label.clone(),
                            needs_reauth: true,
                            cold_switch_needs_rebind: sanitized.cold_switch_needs_rebind,
                        });
                    } else if sanitized.cold_switch_needs_rebind {
                        cold_switch_rebind_accounts.push(BackupPreviewAccountItem {
                            tool_id: acc.tool_id.clone(),
                            label: acc.label.clone(),
                            needs_reauth: false,
                            cold_switch_needs_rebind: true,
                        });
                    }
                }
            }
        }

        // C. account_pools（含空壳专属池自动合并规则）
        let mut pool_id_map: HashMap<String, String> = HashMap::new();
        let mut pools_to_populate: HashSet<String> = HashSet::new();
        let mut imported_pools = 0usize;
        let mut merged_empty_pools = Vec::new();

        for pool in &payload.account_pools {
            let existing: Option<(String, i64)> = tx
                .query_row(
                    "SELECT p.id, (SELECT COUNT(*) FROM pool_members m WHERE m.pool_id = p.id)
                     FROM account_pools p
                     WHERE p.slug = ?1",
                    params![pool.slug],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;

            match existing {
                Some((eid, 0)) => {
                    // 空壳专属池：即便策略为 skip，也合并配置与成员
                    tx.execute(
                        "UPDATE account_pools
                         SET name = ?2, description = ?3, scene_tag = ?4, strategy = ?5,
                             affinity_mode = ?6, skip_active_client_account = ?7,
                             cooldown_seconds = ?8, auto_refresh_on_401 = ?9,
                             fallback_api_key_enabled = ?10, enabled = ?11, updated_at = ?12
                         WHERE id = ?1",
                        params![
                            eid,
                            pool.name,
                            pool.description,
                            pool.scene_tag,
                            pool.strategy,
                            pool.affinity_mode,
                            pool.skip_active_client_account as i64,
                            pool.cooldown_seconds,
                            pool.auto_refresh_on_401 as i64,
                            pool.fallback_api_key_enabled as i64,
                            pool.enabled as i64,
                            now,
                        ],
                    )?;
                    pool_id_map.insert(pool.id.clone(), eid.clone());
                    pools_to_populate.insert(eid);
                    merged_empty_pools.push(pool.slug.clone());
                    imported_pools += 1;
                }
                Some((eid, _)) => {
                    pool_id_map.insert(pool.id.clone(), eid.clone());
                    if strategy == BackupConflictStrategy::Overwrite {
                        tx.execute(
                            "UPDATE account_pools
                             SET name = ?2, description = ?3, scene_tag = ?4, strategy = ?5,
                                 affinity_mode = ?6, skip_active_client_account = ?7,
                                 cooldown_seconds = ?8, auto_refresh_on_401 = ?9,
                                 fallback_api_key_enabled = ?10, enabled = ?11, updated_at = ?12
                             WHERE id = ?1",
                            params![
                                eid,
                                pool.name,
                                pool.description,
                                pool.scene_tag,
                                pool.strategy,
                                pool.affinity_mode,
                                pool.skip_active_client_account as i64,
                                pool.cooldown_seconds,
                                pool.auto_refresh_on_401 as i64,
                                pool.fallback_api_key_enabled as i64,
                                pool.enabled as i64,
                                now,
                            ],
                        )?;
                        tx.execute("DELETE FROM pool_members WHERE pool_id = ?1", params![eid])?;
                        tx.execute(
                            "DELETE FROM pool_model_policies WHERE pool_id = ?1",
                            params![eid],
                        )?;
                        pools_to_populate.insert(eid);
                        imported_pools += 1;
                    }
                }
                None => {
                    let id_taken: Option<String> = tx
                        .query_row(
                            "SELECT id FROM account_pools WHERE id = ?1",
                            params![pool.id],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let target_id = if id_taken.is_some() {
                        Uuid::new_v4().to_string()
                    } else {
                        pool.id.clone()
                    };
                    tx.execute(
                        "INSERT INTO account_pools (
                            id, slug, name, description, scene_tag, strategy, affinity_mode,
                            skip_active_client_account, cooldown_seconds, auto_refresh_on_401,
                            fallback_api_key_enabled, enabled, created_at, updated_at
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                        params![
                            target_id,
                            pool.slug,
                            pool.name,
                            pool.description,
                            pool.scene_tag,
                            pool.strategy,
                            pool.affinity_mode,
                            pool.skip_active_client_account as i64,
                            pool.cooldown_seconds,
                            pool.auto_refresh_on_401 as i64,
                            pool.fallback_api_key_enabled as i64,
                            pool.enabled as i64,
                            pool.created_at,
                            pool.updated_at,
                        ],
                    )?;
                    pool_id_map.insert(pool.id.clone(), target_id.clone());
                    pools_to_populate.insert(target_id);
                    imported_pools += 1;
                }
            }
        }

        // D. pool_members
        for m in &payload.pool_members {
            let Some(new_pool_id) = pool_id_map.get(&m.pool_id) else {
                continue;
            };
            if !pools_to_populate.contains(new_pool_id) {
                continue;
            }
            let Some(new_acc_id) = account_id_map.get(&m.account_id) else {
                continue;
            };
            let new_member_id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT OR IGNORE INTO pool_members (
                    id, pool_id, account_id, supported_models_json, tier, priority, enabled
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    new_member_id,
                    new_pool_id,
                    new_acc_id,
                    m.supported_models_json,
                    m.tier,
                    m.priority,
                    m.enabled as i64,
                ],
            )?;
        }

        // E. pool_model_policies
        for pol in &payload.pool_model_policies {
            let Some(new_pool_id) = pool_id_map.get(&pol.pool_id) else {
                continue;
            };
            if !pools_to_populate.contains(new_pool_id) {
                continue;
            }
            tx.execute(
                "INSERT OR REPLACE INTO pool_model_policies (
                    pool_id, model_id, enabled, fallback_model_id, claude_alias_id, default_thinking
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    new_pool_id,
                    pol.model_id,
                    pol.enabled as i64,
                    pol.fallback_model_id,
                    pol.claude_alias_id,
                    pol.default_thinking,
                ],
            )?;
        }

        // F. account_discovered_models
        for dm in &payload.account_discovered_models {
            let Some(new_acc_id) = account_id_map.get(&dm.account_id) else {
                continue;
            };
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM account_discovered_models WHERE account_id = ?1",
                    params![new_acc_id],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if !exists || strategy == BackupConflictStrategy::Overwrite {
                tx.execute(
                    "INSERT OR REPLACE INTO account_discovered_models (
                        account_id, tool_id, models_json, updated_at
                     ) VALUES (?1, ?2, ?3, ?4)",
                    params![new_acc_id, dm.tool_id, dm.models_json, dm.updated_at],
                )?;
            }
        }

        // G. quota_snapshots
        // Overwrite 语义是「用备份快照替换本地」：每个账号最多清理一次旧行，
        // 避免备份内同账号含多条快照时后续迭代把刚插入的快照删掉。
        let mut cleared_quota_accounts: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for qs in &payload.quota_snapshots {
            let Some(new_acc_id) = account_id_map.get(&qs.account_id) else {
                continue;
            };
            let has_any: bool = tx
                .query_row(
                    "SELECT 1 FROM quota_snapshots WHERE account_id = ?1 LIMIT 1",
                    params![new_acc_id],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if strategy == BackupConflictStrategy::Overwrite
                && cleared_quota_accounts.insert(new_acc_id.clone())
            {
                tx.execute(
                    "DELETE FROM quota_snapshots WHERE account_id = ?1",
                    params![new_acc_id],
                )?;
            }
            if !has_any || strategy == BackupConflictStrategy::Overwrite {
                let new_qs_id = Uuid::new_v4().to_string();
                let normalized_fetched_at = chrono::DateTime::parse_from_rfc3339(&qs.fetched_at)
                    .map(|dt| {
                        dt.with_timezone(&Utc)
                            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                    })
                    .unwrap_or_else(|_| qs.fetched_at.clone());
                tx.execute(
                    "INSERT INTO quota_snapshots (
                        id, account_id, plan_name, claim_status, buckets_json, fetched_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        new_qs_id,
                        new_acc_id,
                        qs.plan_name,
                        qs.claim_status,
                        qs.buckets_json,
                        normalized_fetched_at,
                    ],
                )?;
            }
        }

        // H. agent_bindings（重写 mounted_pool_ids_json；异机才清空 binding_token_hash 并置为 unbound）
        for ab in &payload.agent_bindings {
            let mapped_pools: Vec<String> = ab
                .mounted_pool_ids
                .iter()
                .filter_map(|pid| pool_id_map.get(pid).cloned())
                .collect();
            let pools_json = serde_json::to_string(&mapped_pools)?;
            let existing: Option<(String, String, Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT status, binding_token_hash, last_hit_at, last_checked_at
                     FROM agent_bindings WHERE agent_id = ?1",
                    params![ab.agent_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if existing.is_some() && strategy == BackupConflictStrategy::Skip {
                continue;
            }
            let (status, binding_token_hash, last_hit_at, last_checked_at) = match existing.as_ref()
            {
                // 同机导入：保留绑定状态、令牌哈希与命中时间，仅更新号池映射/选项。
                Some((status, hash, hit_at, checked_at)) if !force_cross_machine => (
                    status.clone(),
                    hash.clone(),
                    hit_at.clone(),
                    checked_at.clone(),
                ),
                _ => ("unbound".to_string(), String::new(), None, None),
            };
            let mapped_default_model_key = ab.default_model_key.as_ref().map(|k| {
                if let Some((old_pid, model_id)) = k.split_once("::") {
                    if let Some(new_pid) = pool_id_map.get(old_pid) {
                        return format!("{new_pid}::{model_id}");
                    }
                }
                k.clone()
            });
            tx.execute(
                "INSERT OR REPLACE INTO agent_bindings (
                    agent_id, mounted_pool_ids_json, default_model_key, binding_token_hash,
                    options_json, status, last_hit_at, last_checked_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    ab.agent_id,
                    pools_json,
                    mapped_default_model_key,
                    binding_token_hash,
                    ab.options_json,
                    status,
                    last_hit_at,
                    last_checked_at,
                    ab.updated_at,
                ],
            )?;
        }

        // 计算备份指纹：防止同一份跨机备份被重复导入时对 `gateway_usage_daily` 再次累加翻倍。
        const IMPORTED_FINGERPRINTS_KEY: &str = "backup.imported_fingerprints";
        const MAX_IMPORTED_FINGERPRINTS: usize = 64;
        let backup_fingerprint = {
            let mut hasher = Sha256::new();
            hasher.update(header.created_at.as_bytes());
            hasher.update(b"|");
            hasher.update(header.source_machine_hash.as_bytes());
            hasher.update(b"|");
            hasher.update(header.app_version.as_bytes());
            hasher.update(b"|");
            hasher.update(payload.gateway_usage_daily.len().to_le_bytes());
            hasher.update(b"|");
            if let Some(first) = payload.gateway_usage_daily.first() {
                hasher.update(first.date.as_bytes());
                hasher.update(b":");
                hasher.update(first.updated_at.as_bytes());
            }
            if let Some(last) = payload.gateway_usage_daily.last() {
                hasher.update(b":");
                hasher.update(last.date.as_bytes());
                hasher.update(b":");
                hasher.update(last.updated_at.as_bytes());
            }
            hex::encode(hasher.finalize())
        };
        let mut imported_fingerprints: Vec<String> = tx
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = ?1",
                params![IMPORTED_FINGERPRINTS_KEY],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();
        let usage_merge_idempotent = is_same_machine
            || imported_fingerprints
                .iter()
                .any(|fp| fp == &backup_fingerprint);

        // 先落 gateway_usage_daily (最近 90 天汇总，保留历史账本)
        // 与本地历史合并而不是 REPLACE / IGNORE：同键按更新时间取新，异机按字段累加。
        for u in &payload.gateway_usage_daily {
            let mapped_acc = account_id_map
                .get(&u.account_id)
                .cloned()
                .unwrap_or_else(|| u.account_id.clone());
            let mapped_pool = pool_id_map
                .get(&u.pool_id)
                .cloned()
                .unwrap_or_else(|| u.pool_id.clone());
            let incoming = BackupUsageDailyRecord {
                date: u.date.clone(),
                tool_id: u.tool_id.clone(),
                account_id: mapped_acc,
                pool_id: mapped_pool,
                agent_id: u.agent_id.clone(),
                model: u.model.clone(),
                account_label: u.account_label.clone(),
                pool_name: u.pool_name.clone(),
                request_count: u.request_count,
                success_count: u.success_count,
                failover_count: u.failover_count,
                failed_count: u.failed_count,
                measured_count: u.measured_count,
                cache_eligible_count: u.cache_eligible_count,
                cache_unknown_count: u.cache_unknown_count,
                cache_unknown_tokens: u.cache_unknown_tokens,
                input_tokens: u.input_tokens,
                output_tokens: u.output_tokens,
                cache_read_tokens: u.cache_read_tokens,
                cache_write_tokens: u.cache_write_tokens,
                reasoning_tokens: u.reasoning_tokens,
                ttft_sum_ms: u.ttft_sum_ms,
                ttft_count: u.ttft_count,
                ttft_hist_json: u.ttft_hist_json.clone(),
                gen_output_tokens: u.gen_output_tokens,
                gen_duration_ms: u.gen_duration_ms,
                estimated_tokens: u.estimated_tokens,
                updated_at: u.updated_at.clone(),
            };
            let existing: Option<BackupUsageDailyRecord> = tx
                .query_row(
                    "SELECT date, tool_id, account_id, pool_id, agent_id, model,
                            account_label, pool_name,
                            request_count, success_count, failover_count, failed_count,
                            measured_count, cache_eligible_count,
                            cache_unknown_count, cache_unknown_tokens,
                            input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                            ttft_sum_ms, ttft_count, ttft_hist_json,
                            gen_output_tokens, gen_duration_ms, estimated_tokens, updated_at
                     FROM gateway_usage_daily
                     WHERE date = ?1 AND tool_id = ?2 AND account_id = ?3
                       AND pool_id = ?4 AND agent_id = ?5 AND model = ?6",
                    params![
                        incoming.date,
                        incoming.tool_id,
                        incoming.account_id,
                        incoming.pool_id,
                        incoming.agent_id,
                        incoming.model,
                    ],
                    |r| {
                        Ok(BackupUsageDailyRecord {
                            date: r.get(0)?,
                            tool_id: r.get(1)?,
                            account_id: r.get(2)?,
                            pool_id: r.get(3)?,
                            agent_id: r.get(4)?,
                            model: r.get(5)?,
                            account_label: r.get(6)?,
                            pool_name: r.get(7)?,
                            request_count: r.get(8)?,
                            success_count: r.get(9)?,
                            failover_count: r.get(10)?,
                            failed_count: r.get(11)?,
                            measured_count: r.get(12)?,
                            cache_eligible_count: r.get(13)?,
                            cache_unknown_count: r.get(14)?,
                            cache_unknown_tokens: r.get(15)?,
                            input_tokens: r.get(16)?,
                            output_tokens: r.get(17)?,
                            cache_read_tokens: r.get(18)?,
                            cache_write_tokens: r.get(19)?,
                            reasoning_tokens: r.get(20)?,
                            ttft_sum_ms: r.get(21)?,
                            ttft_count: r.get(22)?,
                            ttft_hist_json: r.get(23)?,
                            gen_output_tokens: r.get(24)?,
                            gen_duration_ms: r.get(25)?,
                            estimated_tokens: r.get(26)?,
                            updated_at: r.get(27)?,
                        })
                    },
                )
                .optional()?;
            let merged = existing
                .map(|local| merge_usage_daily_record(&local, &incoming, usage_merge_idempotent))
                .unwrap_or(incoming);
            tx.execute(
                "INSERT OR REPLACE INTO gateway_usage_daily (
                    date, tool_id, account_id, pool_id, agent_id, model,
                    account_label, pool_name,
                    request_count, success_count, failover_count, failed_count,
                    measured_count, cache_eligible_count,
                    cache_unknown_count, cache_unknown_tokens,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                    ttft_sum_ms, ttft_count, ttft_hist_json,
                    gen_output_tokens, gen_duration_ms, estimated_tokens, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)",
                params![
                    merged.date,
                    merged.tool_id,
                    merged.account_id,
                    merged.pool_id,
                    merged.agent_id,
                    merged.model,
                    merged.account_label,
                    merged.pool_name,
                    merged.request_count,
                    merged.success_count,
                    merged.failover_count,
                    merged.failed_count,
                    merged.measured_count,
                    merged.cache_eligible_count,
                    merged.cache_unknown_count,
                    merged.cache_unknown_tokens,
                    merged.input_tokens,
                    merged.output_tokens,
                    merged.cache_read_tokens,
                    merged.cache_write_tokens,
                    merged.reasoning_tokens,
                    merged.ttft_sum_ms,
                    merged.ttft_count,
                    merged.ttft_hist_json,
                    merged.gen_output_tokens,
                    merged.gen_duration_ms,
                    merged.estimated_tokens,
                    merged.updated_at,
                ],
            )?;
        }

        // I. plugin_states (白名单仅 builtin) & plugin_orders
        for ps in &payload.plugin_states {
            if ps.source != "builtin" {
                continue;
            }
            let existing: Option<(String, String)> = tx
                .query_row(
                    "SELECT plugin_id, source FROM plugin_states WHERE plugin_id = ?1",
                    params![ps.plugin_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((_, existing_source)) = existing {
                // 不允许备份里的 builtin 记录覆盖本机当前生效的外部插件覆盖项，避免磁盘与 DB 不一致。
                if existing_source == "external" || strategy == BackupConflictStrategy::Skip {
                    continue;
                }
            }
            tx.execute(
                "INSERT OR REPLACE INTO plugin_states (
                    plugin_id, kind, source, enabled, added, pinned_hash,
                    overrides_builtin, migrated_from_v1, permissions, installed_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    ps.plugin_id,
                    ps.kind,
                    ps.source,
                    ps.enabled as i64,
                    ps.added as i64,
                    ps.pinned_hash,
                    ps.overrides_builtin as i64,
                    ps.migrated_from_v1 as i64,
                    ps.permissions,
                    ps.installed_at,
                    ps.updated_at,
                ],
            )?;
        }

        for po in &payload.plugin_orders {
            let exists: Option<i64> = tx
                .query_row(
                    "SELECT position FROM plugin_orders WHERE direction = ?1 AND plugin_id = ?2",
                    params![po.direction, po.plugin_id],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() && strategy == BackupConflictStrategy::Skip {
                continue;
            }
            tx.execute(
                "INSERT OR REPLACE INTO plugin_orders (direction, plugin_id, position, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![po.direction, po.plugin_id, po.position, po.updated_at],
            )?;
        }

        // J. app_settings (仅合并 app.settings，保留目标机本机敏感字段与不冲突端口)
        let current_settings: AppSettingsDto = tx
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = 'app.settings'",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .and_then(|raw| serde_json::from_str::<AppSettingsDto>(&raw).ok())
            .unwrap_or_default();

        let mut effective_settings = current_settings.clone();
        if let Some(ref incoming) = payload.app_settings {
            let has_existing_settings: bool = tx
                .query_row(
                    "SELECT 1 FROM app_settings WHERE key = 'app.settings'",
                    [],
                    |_| Ok(true),
                )
                .optional()?
                .unwrap_or(false);
            if !has_existing_settings || strategy == BackupConflictStrategy::Overwrite {
                let mut merged = incoming.clone();
                merged.custom_client_paths = current_settings.custom_client_paths;
                merged.trusted_client_paths = current_settings.trusted_client_paths;
                merged.trusted_client_path_hashes = current_settings.trusted_client_path_hashes;
                merged.trusted_adapters = current_settings.trusted_adapters;
                merged.trusted_adapter_hashes = current_settings.trusted_adapter_hashes;
                merged.launch_at_login = current_settings.launch_at_login;
                merged.launch_at_login_warning = current_settings.launch_at_login_warning;
                merged.capsule_enabled = current_settings.capsule_enabled;
                merged.capsule_pinned = current_settings.capsule_pinned;
                merged.capsule_position = current_settings.capsule_position.clone();
                merged.capsule_exclude_from_capture = current_settings.capsule_exclude_from_capture;
                if gateway_port_conflict {
                    merged.gateway_port = current_settings.gateway_port;
                }
                merged.gateway_port = merged.gateway_port.max(1024);
                let json = serde_json::to_string(&merged)?;
                tx.execute(
                    "INSERT INTO app_settings (key, value_json, updated_at)
                     VALUES ('app.settings', ?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                    params![json, now],
                )?;
                effective_settings = merged;
            }
        }

        // K. api_model_pricing：合并导入的参考单价（与本地已有条目按策略合并，不丢弃本机未冲突条目）
        if !payload.api_model_pricing.is_empty() {
            let current_pricing: HashMap<String, ApiModelPriceEntry> = tx
                .query_row(
                    "SELECT value_json FROM app_settings WHERE key = ?1",
                    params![USAGE_PRICING_SETTING_KEY],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            let mut merged_pricing = current_pricing;
            for (model, entry) in &payload.api_model_pricing {
                let key = model.trim();
                if key.is_empty() {
                    continue;
                }
                if strategy == BackupConflictStrategy::Overwrite
                    || !merged_pricing.contains_key(key)
                {
                    merged_pricing.insert(key.to_string(), entry.clone());
                }
            }
            let pricing_json = serde_json::to_string(&merged_pricing)?;
            tx.execute(
                "INSERT INTO app_settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![USAGE_PRICING_SETTING_KEY, pricing_json, now],
            )?;
        }

        // 记录已导入备份指纹，防止重复导入同一跨机备份再次累加每日用量。
        if !imported_fingerprints
            .iter()
            .any(|fp| fp == &backup_fingerprint)
        {
            imported_fingerprints.push(backup_fingerprint);
            if imported_fingerprints.len() > MAX_IMPORTED_FINGERPRINTS {
                let overflow = imported_fingerprints.len() - MAX_IMPORTED_FINGERPRINTS;
                imported_fingerprints.drain(0..overflow);
            }
            let fp_json = serde_json::to_string(&imported_fingerprints)?;
            tx.execute(
                "INSERT INTO app_settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![IMPORTED_FINGERPRINTS_KEY, fp_json, now],
            )?;
        }

        tx.commit()?;

        Ok(ApplyBackupResult {
            imported_accounts,
            skipped_accounts,
            overwritten_accounts,
            imported_api_providers,
            imported_pools,
            merged_empty_pools,
            needs_reauth_accounts,
            cold_switch_rebind_accounts,
            external_plugin_hints: payload.external_plugin_hints.clone(),
            rollback_backup_path,
            gateway_port_conflict,
            effective_gateway_port: effective_settings.gateway_port.max(1024),
            effective_close_to_tray: effective_settings.close_to_tray,
            downgraded_to_cross_machine,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        AgentId, ClaimStatus, CreatePoolInput, CreatePoolMemberInput, MemberTier, QuotaBucket,
        QuotaSnapshot, SaveApiProviderInput, TargetAgentId, WireProtocolKind,
    };
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("qwitch_backup_test_{}_{}", name, Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn invalid_header_error_keeps_detail_for_localization() {
        let err = BackupError::InvalidHeader("Truncated header".into());
        assert_eq!(
            err.to_string(),
            "ERR_BACKUP_INVALID_HEADER|Truncated header"
        );
    }

    #[test]
    fn crypto_rejects_wrong_passphrase_tampered_header_and_truncated_ciphertext() {
        let mk = [7u8; 32];
        let payload = BackupPayload {
            external_plugin_hints: vec!["ext-test".into()],
            ..Default::default()
        };
        let (encoded, _) = encode_encrypted_backup_bytes(
            &mk,
            BackupMode::Migration,
            false,
            "StrongPass!123",
            &payload,
        )
        .expect("encode ok");

        assert!(matches!(
            decode_encrypted_backup_bytes(&encoded, "WrongPass!123"),
            Err(BackupError::InvalidPassphraseOrCorrupted)
        ));

        // 篡改 Header 中任意 1 字节（Magic 8 + Version 2 + Len 4 = offset 14 起是 Header JSON）
        let mut tampered = encoded.clone();
        tampered[20] ^= 0x01;
        assert!(decode_encrypted_backup_bytes(&tampered, "StrongPass!123").is_err());

        // 截断密文
        let truncated = &encoded[..encoded.len() - 5];
        assert!(matches!(
            decode_encrypted_backup_bytes(truncated, "StrongPass!123"),
            Err(BackupError::InvalidPassphraseOrCorrupted)
        ));
    }

    #[test]
    fn deflate_bomb_is_rejected_before_oom() {
        // 编码端现在与解码端共用同一上限，正常路径已造不出超限压缩包；
        // 这里手工按容器格式构造 > 64 MiB 的压缩炸弹（压缩后仅 ~64 KiB），
        // 验证解码阶段在展开前就返回 PayloadTooLarge。
        let mk = [9u8; 32];
        let huge_str = "A".repeat(65 * 1024 * 1024);
        let payload_json = format!(r#"{{"external_plugin_hints":["{huge_str}"]}}"#);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload_json.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        assert!(compressed.len() < 1024 * 1024);

        let salt = [1u8; 16];
        let nonce_bytes = [2u8; 12];
        let header = BackupHeader {
            format_version: BACKUP_FORMAT_VERSION,
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            schema_version: BACKUP_PAYLOAD_SCHEMA_VERSION,
            backup_mode: BackupMode::Migration,
            includes_large_snapshots: false,
            created_at: Utc::now().to_rfc3339(),
            source_os: current_os_name().to_string(),
            source_machine_hash: source_machine_hash(&mk),
            kdf: BackupKdfHeader {
                algorithm: "pbkdf2-hmac-sha256".into(),
                iterations: PBKDF2_ITERATIONS_MIN,
                salt_b64: BASE64.encode(salt),
            },
            cipher: BackupCipherHeader {
                algorithm: "aes-256-gcm".into(),
                nonce_b64: BASE64.encode(nonce_bytes),
            },
            compression: "deflate".into(),
            counts: BackupCounts::default(),
        };
        let header_json = serde_json::to_vec(&header).unwrap();
        let key = derive_key_pbkdf2("BombGuard!123", &salt, header.kdf.iterations).unwrap();
        let cipher = Aes256Gcm::new_from_slice(key.as_ref()).unwrap();
        let ciphertext = cipher
            .encrypt(
                Nonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &compressed,
                    aad: &header_json,
                },
            )
            .unwrap();
        let mut encoded = Vec::new();
        encoded.extend_from_slice(BACKUP_MAGIC);
        encoded.extend_from_slice(&BACKUP_FORMAT_VERSION.to_be_bytes());
        encoded.extend_from_slice(&(header_json.len() as u32).to_be_bytes());
        encoded.extend_from_slice(&header_json);
        encoded.extend_from_slice(&ciphertext);
        assert!(encoded.len() < 1024 * 1024);

        let err = decode_encrypted_backup_bytes(&encoded, "BombGuard!123").unwrap_err();
        assert!(matches!(err, BackupError::PayloadTooLarge));
    }

    #[test]
    fn cross_machine_sanitization_matrix_works_for_all_special_adapters() {
        // 1. qoder_cn LocalSnapshot -> Token with expires_at & machine_id
        let mut qoder_files = HashMap::new();
        qoder_files.insert("decrypted_token.txt".into(), BASE64.encode("q-tok"));
        qoder_files.insert("decrypted_refresh_token.txt".into(), BASE64.encode("q-rt"));
        qoder_files.insert(
            "decrypted_expires_at.txt".into(),
            BASE64.encode("1799999999"),
        );
        qoder_files.insert("auth.machine-id".into(), BASE64.encode("mach-999"));
        qoder_files.insert("auth.v1.dat".into(), BASE64.encode("os-dpapi-secret"));
        let qoder_env = CredentialEnvelope {
            tool_id: "qoder_cn".into(),
            uid: "u1".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files: qoder_files },
        };
        let sq = sanitize_credential_for_cross_machine("qoder_cn", &qoder_env, "active");
        assert!(!sq.needs_reauth);
        match sq.envelope.payload {
            CredentialPayload::Token {
                access_token,
                refresh_token,
                expires_at,
                extra,
            } => {
                assert_eq!(access_token, "q-tok");
                assert_eq!(refresh_token.as_deref(), Some("q-rt"));
                assert_eq!(expires_at, Some(1_799_999_999_000));
                assert_eq!(
                    extra.get("machine_id").map(String::as_str),
                    Some("mach-999")
                );
            }
            _ => panic!("expected Token"),
        }

        // 2. trae_cn keeps trae_device.json & strips unrelated files
        let mut trae_files = HashMap::new();
        trae_files.insert("decrypted_token.txt".into(), BASE64.encode("t-tok"));
        trae_files.insert(
            "trae_device.json".into(),
            BASE64.encode("{\"device_id\":\"d1\"}"),
        );
        trae_files.insert("icube_auth_entries.json".into(), BASE64.encode("old-os"));
        let trae_env = CredentialEnvelope {
            tool_id: "trae_cn".into(),
            uid: "u2".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files: trae_files },
        };
        let st = sanitize_credential_for_cross_machine("trae_cn", &trae_env, "active");
        assert!(!st.needs_reauth);
        match st.envelope.payload {
            CredentialPayload::LocalSnapshot { files } => {
                assert!(files.contains_key("trae_device.json"));
                assert!(files.contains_key("decrypted_token.txt"));
                assert!(!files.contains_key("icube_auth_entries.json"));
            }
            _ => panic!("expected LocalSnapshot"),
        }

        // 3. doubaowork: with decrypted_token.txt -> Token (usable), without -> expired
        let mut db_files = HashMap::new();
        db_files.insert("doubaowork_profile.zip".into(), BASE64.encode("huge-zip"));
        db_files.insert("decrypted_token.txt".into(), BASE64.encode("sessionid=abc"));
        let db_env = CredentialEnvelope {
            tool_id: "doubaowork".into(),
            uid: "u3".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files: db_files },
        };
        let sd = sanitize_credential_for_cross_machine("doubaowork", &db_env, "active");
        assert!(!sd.needs_reauth);
        assert!(sd.cold_switch_needs_rebind);
        assert_eq!(sd.status, "active");
        assert!(matches!(
            sd.envelope.payload,
            CredentialPayload::Token { .. }
        ));

        let mut db_no_tok = HashMap::new();
        db_no_tok.insert("doubaowork_profile.zip".into(), BASE64.encode("huge-zip"));
        let db_env2 = CredentialEnvelope {
            tool_id: "doubaowork".into(),
            uid: "u4".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files: db_no_tok },
        };
        let sd2 = sanitize_credential_for_cross_machine("doubaowork", &db_env2, "active");
        assert!(sd2.needs_reauth);
        assert_eq!(sd2.status, "expired");

        // 4. codearts: isolated_oauth preserved, client_readonly marked needs_reauth
        let mut ca_extra = HashMap::new();
        ca_extra.insert("codearts_mode".into(), "isolated_oauth".into());
        let ca_iso = CredentialEnvelope {
            tool_id: "codearts".into(),
            uid: "u5".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "ca-tok".into(),
                refresh_token: Some("ca-rt".into()),
                expires_at: None,
                extra: ca_extra,
            },
        };
        assert!(!sanitize_credential_for_cross_machine("codearts", &ca_iso, "active").needs_reauth);
        let ca_local = CredentialEnvelope {
            tool_id: "codearts".into(),
            uid: "u6".into(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot {
                files: HashMap::new(),
            },
        };
        assert!(
            sanitize_credential_for_cross_machine("codearts", &ca_local, "risk_paused").status
                == "risk_paused"
        );
    }

    #[test]
    fn export_and_cross_machine_import_preserves_pools_merges_empty_dedicated_and_creates_rollback()
    {
        let src_dir = temp_dir("src");
        let dst_dir = temp_dir("dst");
        let src_db = QwitchDatabase::open(&src_dir.join("qwitch.db")).unwrap();
        let dst_db = QwitchDatabase::open(&dst_dir.join("qwitch.db")).unwrap();
        let src_key = [1u8; 32];
        let dst_key = [2u8; 32];

        // 源库准备：1 个 API provider + 2 个账号分属不同池 + 1 个专属池 + 1 个 external 插件
        let prov = src_db
            .upsert_api_provider(
                &src_key,
                SaveApiProviderInput {
                    id: None,
                    name: "MyRelay".into(),
                    preset_id: None,
                    base_url: "https://api.example.com".into(),
                    wire_protocol: WireProtocolKind::OpenaiChat,
                    auth_scheme: crate::domain::ApiAuthScheme::Bearer,
                    auth_header_name: None,
                    extra_headers: HashMap::new(),
                    models_path: None,
                    manual_models: vec![],
                    allow_lan_http: false,
                    accent_color: None,
                    icon: None,
                    enabled: Some(true),
                    initial_api_key: None,
                    initial_key_label: None,
                },
            )
            .unwrap();
        let acc1 = src_db
            .upsert_account(
                &src_key,
                Some("T1"),
                &CredentialEnvelope {
                    tool_id: "trae_cn".into(),
                    uid: "trae-u1".into(),
                    display_name: Some("T1".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "tok1".into(),
                        refresh_token: Some("rt1".into()),
                        expires_at: None,
                        extra: HashMap::new(),
                    },
                },
            )
            .unwrap();
        src_db
            .conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE accounts SET is_active_on_client = 1 WHERE id = ?1",
                params![acc1.id],
            )
            .unwrap();
        let acc2 = src_db
            .upsert_account(
                &src_key,
                Some("T2"),
                &CredentialEnvelope {
                    tool_id: "lobsterai".into(),
                    uid: "lob-u2".into(),
                    display_name: Some("T2".into()),
                    display_email: None,
                    payload: CredentialPayload::Token {
                        access_token: "tok2".into(),
                        refresh_token: Some("rt2".into()),
                        expires_at: None,
                        extra: HashMap::new(),
                    },
                },
            )
            .unwrap();
        let _ = src_db.save_quota_snapshot(
            &acc1.id,
            &QuotaSnapshot {
                plan_name: Some("Pro".into()),
                claim_status: ClaimStatus::Claimed,
                buckets: vec![QuotaBucket {
                    key: "daily".into(),
                    label: "Daily".into(),
                    used: 1.0,
                    total: 10.0,
                    remaining: 9.0,
                    unit: "req".into(),
                    reset_at: None,
                    has_total: true,
                }],
                fetched_at: Utc::now().to_rfc3339(),
            },
        );
        let (pool_codex_id, _) = src_db
            .ensure_agent_dedicated_pool(&src_key, TargetAgentId::CodexDesktop)
            .unwrap();
        src_db
            .add_members_to_pool(
                &src_key,
                &pool_codex_id,
                &[CreatePoolMemberInput {
                    account_id: acc1.id.clone(),
                    supported_models: vec!["gpt-5".into()],
                    tier: MemberTier::T1Primary,
                }],
            )
            .unwrap();
        let _pool_other = src_db
            .create_pool(
                &src_key,
                &CreatePoolInput {
                    id: None,
                    name: "Custom".into(),
                    description: "".into(),
                    scene_tag: "自定义".into(),
                    strategy: crate::domain::PoolStrategy::QuotaFirst,
                    affinity_mode: crate::domain::AffinityMode::AutoCache,
                    skip_active_client_account: false,
                    cooldown_seconds: 60,
                    auto_refresh_on_401: true,
                    fallback_api_key_enabled: true,
                    members: vec![CreatePoolMemberInput {
                        account_id: acc2.id.clone(),
                        supported_models: vec!["kimi".into()],
                        tier: MemberTier::T1Primary,
                    }],
                    enabled_model_ids: None,
                },
            )
            .unwrap();

        src_db
            .upsert_plugin_state(&crate::storage::plugins::StoredPluginState {
                plugin_id: "ext-third-party".into(),
                kind: "egress".into(),
                source: "external".into(),
                enabled: true,
                added: true,
                pinned_hash: Some("abc".into()),
                overrides_builtin: false,
                migrated_from_v1: false,
                permissions: vec![],
                installed_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
            })
            .unwrap();

        src_db
            .set_setting(
                "app.settings",
                &serde_json::to_string(&AppSettingsDto {
                    custom_client_paths: HashMap::from([(
                        "trae_cn".into(),
                        "/old/mac/path".into(),
                    )]),
                    trusted_client_paths: HashMap::from([(
                        "trae_cn".into(),
                        "/old/mac/path".into(),
                    )]),
                    gateway_port: 8199,
                    ..Default::default()
                })
                .unwrap(),
            )
            .unwrap();

        let payload = src_db
            .build_backup_payload(&src_key, BackupMode::Migration, false)
            .unwrap();
        assert!(payload
            .external_plugin_hints
            .contains(&"ext-third-party".to_string()));
        assert!(payload
            .app_settings
            .as_ref()
            .unwrap()
            .custom_client_paths
            .is_empty());
        assert!(payload
            .app_settings
            .as_ref()
            .unwrap()
            .trusted_client_paths
            .is_empty());

        let (bytes, header) = encode_encrypted_backup_bytes(
            &src_key,
            BackupMode::Migration,
            false,
            "SecretPass!99",
            &payload,
        )
        .unwrap();
        let (dec_header, dec_payload) =
            decode_encrypted_backup_bytes(&bytes, "SecretPass!99").unwrap();
        assert_eq!(dec_header.counts.accounts, 2);

        // 目标库先存在一个 0 成员的 codex-desktop 空壳专属池
        let (dst_empty_codex_id, _) = dst_db
            .ensure_agent_dedicated_pool(&dst_key, TargetAgentId::CodexDesktop)
            .unwrap();
        let dst_empty_codex_slug = dst_db
            .list_pools(&dst_key, &HashMap::new())
            .unwrap()
            .into_iter()
            .find(|p| p.id == dst_empty_codex_id)
            .unwrap()
            .slug;

        let preview = dst_db
            .preview_backup_payload(&dst_key, &dec_header, &dec_payload, 8187)
            .unwrap();
        assert!(!preview.is_same_machine);
        assert_eq!(preview.new_accounts_count, 2);
        assert_eq!(
            preview.empty_dedicated_pools_to_merge,
            vec![dst_empty_codex_slug.clone()]
        );

        let res = dst_db
            .apply_backup_payload(
                &dst_dir,
                &dst_key,
                &header,
                &dec_payload,
                BackupConflictStrategy::Skip,
                8187,
            )
            .unwrap();
        assert_eq!(res.imported_accounts, 2);
        assert_eq!(res.imported_api_providers, 1);
        assert!(res.rollback_backup_path.is_some());
        assert!(dst_dir.join("qwitch.db.pre-import.bak").exists());
        assert!(res.merged_empty_pools.contains(&dst_empty_codex_slug));

        // 验证目标库可正常用 dst_key 解密且 is_active_on_client == 0
        let dst_accounts = dst_db.list_accounts(None).unwrap();
        assert_eq!(dst_accounts.len(), 2);
        for a in &dst_accounts {
            assert!(!a.is_active_on_client);
            let (_, cred) = dst_db.get_account_credential(&dst_key, &a.id).unwrap();
            assert!(!cred.uid.is_empty());
        }

        // 验证空壳池合并后成员完整且 agent_bindings 指向目标池 ID
        let dst_pools = dst_db.list_pools(&dst_key, &HashMap::new()).unwrap();
        let merged = dst_pools
            .iter()
            .find(|p| p.id == dst_empty_codex_id)
            .unwrap();
        assert!(!merged.members.is_empty());
        assert!(merged.members.iter().any(|m| m.tool_id == "trae_cn"));
        let bindings = dst_db.get_stored_agent_bindings().unwrap();
        let codex_binding = bindings
            .iter()
            .find(|b| b.agent_id == AgentId::from(TargetAgentId::CodexDesktop))
            .unwrap();
        assert_eq!(
            codex_binding.mounted_pool_ids,
            vec![dst_empty_codex_id.clone()]
        );

        // 验证 external 插件未写入目标库
        let dst_plugins = dst_db.list_plugin_states().unwrap();
        assert!(!dst_plugins.iter().any(|p| p.plugin_id == "ext-third-party"));
        assert!(dst_db.get_api_provider(&prov.id).unwrap().is_some());

        let _ = std::fs::remove_dir_all(&src_dir);
        let _ = std::fs::remove_dir_all(&dst_dir);
    }

    #[test]
    fn workbuddy_sanitization_and_default_model_key_remap_and_renewal_metadata_work() {
        use base64::Engine as _;
        let mut wb_files = HashMap::new();
        wb_files.insert(
            "decrypted_token.txt".to_string(),
            base64::engine::general_purpose::STANDARD.encode("wb-tok-123"),
        );
        wb_files.insert(
            "workbuddy-desktop.info".to_string(),
            base64::engine::general_purpose::STANDARD.encode(
                r#"{"auth":{"endpoint":"https://copilot.tencent.com","domain":"tencent.com"},"account":{"enterpriseId":"ent-42"}}"#,
            ),
        );
        let wb_env = CredentialEnvelope {
            tool_id: "workbuddy".into(),
            uid: "wb-1".into(),
            display_name: Some("wb".into()),
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files: wb_files },
        };
        let sanitized = sanitize_credential_for_cross_machine("workbuddy", &wb_env, "active");
        assert!(!sanitized.needs_reauth);
        assert_eq!(sanitized.status, "active");
        match &sanitized.envelope.payload {
            CredentialPayload::Token {
                access_token,
                extra,
                ..
            } => {
                assert_eq!(access_token, "wb-tok-123");
                assert_eq!(
                    extra.get("endpoint").map(String::as_str),
                    Some("https://copilot.tencent.com")
                );
                assert_eq!(extra.get("domain").map(String::as_str), Some("tencent.com"));
                assert_eq!(
                    extra.get("enterprise_id").map(String::as_str),
                    Some("ent-42")
                );
            }
            other => panic!("expected Token payload for workbuddy, got {other:?}"),
        }
        let (_, renewal_mode) = sanitized.envelope.renewal_metadata();
        assert_ne!(renewal_mode, "local_snapshot");

        // 验证 agent_bindings.default_model_key 在空壳专属池合并时同步重映射
        let src_dir = temp_dir("remap-src");
        let dst_dir = temp_dir("remap-dst");
        let src_db = QwitchDatabase::open(&src_dir.join("qwitch.db")).unwrap();
        let dst_db = QwitchDatabase::open(&dst_dir.join("qwitch.db")).unwrap();
        let src_key = [1u8; 32];
        let dst_key = [2u8; 32];
        let (src_pool_id, _) = src_db
            .ensure_agent_dedicated_pool(&src_key, TargetAgentId::CodexDesktop)
            .unwrap();
        let (dst_pool_id, _) = dst_db
            .ensure_agent_dedicated_pool(&dst_key, TargetAgentId::CodexDesktop)
            .unwrap();
        let legacy_src_pool_id = "src-legacy-codex-pool".to_string();
        {
            let conn = src_db.conn.lock().unwrap();
            conn.execute(
                "UPDATE account_pools SET id = ?1 WHERE id = ?2",
                params![legacy_src_pool_id, src_pool_id],
            )
            .unwrap();
            conn.execute(
                "UPDATE agent_bindings SET mounted_pool_ids_json = ?1, default_model_key = ?2 WHERE agent_id = 'codex_desktop'",
                params![
                    serde_json::to_string(&vec![&legacy_src_pool_id]).unwrap(),
                    format!("{legacy_src_pool_id}::gpt-5.4"),
                ],
            )
            .unwrap();
        }

        let payload = src_db
            .build_backup_payload(&src_key, BackupMode::Migration, false)
            .unwrap();
        let (_bytes, header) = encode_encrypted_backup_bytes(
            &src_key,
            BackupMode::Migration,
            false,
            "SecretPass!99",
            &payload,
        )
        .unwrap();
        let res = dst_db
            .apply_backup_payload(
                &dst_dir,
                &dst_key,
                &header,
                &payload,
                BackupConflictStrategy::Overwrite,
                8187,
            )
            .unwrap();
        assert!(!res.merged_empty_pools.is_empty());
        let dst_bindings = dst_db.get_stored_agent_bindings().unwrap();
        let codex = dst_bindings
            .iter()
            .find(|b| b.agent_id == AgentId::from(TargetAgentId::CodexDesktop))
            .unwrap();
        assert_eq!(
            codex.default_model_key.as_deref(),
            Some(format!("{dst_pool_id}::gpt-5.4").as_str())
        );

        let _ = std::fs::remove_dir_all(&src_dir);
        let _ = std::fs::remove_dir_all(&dst_dir);
    }

    #[test]
    fn api_provider_key_backup_avoids_double_hash_on_same_and_cross_machine() {
        let dir_src = std::env::temp_dir().join(format!("qwitch_bk_api_src_{}", Uuid::new_v4()));
        let dir_dst = std::env::temp_dir().join(format!("qwitch_bk_api_dst_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir_src).unwrap();
        std::fs::create_dir_all(&dir_dst).unwrap();
        let src_db = QwitchDatabase::open(&dir_src.join("qwitch.db")).unwrap();
        let dst_db = QwitchDatabase::open(&dir_dst.join("qwitch.db")).unwrap();
        let src_key = [0x31u8; 32];
        let dst_key = [0x42u8; 32];

        let raw_key = "sk-test-api-provider-key-12345";
        let provider = src_db
            .upsert_api_provider(
                &src_key,
                crate::domain::SaveApiProviderInput {
                    id: None,
                    preset_id: None,
                    name: "Custom OpenAI".into(),
                    base_url: "https://api.example.com/v1".into(),
                    wire_protocol: crate::domain::WireProtocolKind::OpenaiChat,
                    auth_scheme: crate::domain::ApiAuthScheme::Bearer,
                    auth_header_name: None,
                    extra_headers: HashMap::new(),
                    models_path: None,
                    manual_models: Vec::new(),
                    allow_lan_http: false,
                    accent_color: None,
                    icon: None,
                    enabled: Some(true),
                    initial_api_key: Some(raw_key.into()),
                    initial_key_label: Some("Primary Key".into()),
                },
            )
            .unwrap();
        let created = src_db.list_accounts(Some(&provider.id)).unwrap().remove(0);

        let payload = src_db
            .build_backup_payload(&src_key, BackupMode::Migration, false)
            .unwrap();
        let (_bytes, header) = encode_encrypted_backup_bytes(
            &src_key,
            BackupMode::Migration,
            false,
            "SecretPass!99",
            &payload,
        )
        .unwrap();

        // 同机恢复预览必须识别为冲突，且 Skip/Overwrite 不得重复建号
        let same_preview = src_db
            .preview_backup_payload(&src_key, &header, &payload, 8187)
            .unwrap();
        assert_eq!(same_preview.conflict_accounts_count, 1);
        assert_eq!(same_preview.new_accounts_count, 0);

        let same_skip = src_db
            .apply_backup_payload(
                &dir_src,
                &src_key,
                &header,
                &payload,
                BackupConflictStrategy::Skip,
                8187,
            )
            .unwrap();
        assert_eq!(same_skip.skipped_accounts, 1);
        assert_eq!(same_skip.imported_accounts, 0);
        assert_eq!(src_db.list_accounts(None).unwrap().len(), 1);

        let same_overwrite = src_db
            .apply_backup_payload(
                &dir_src,
                &src_key,
                &header,
                &payload,
                BackupConflictStrategy::Overwrite,
                8187,
            )
            .unwrap();
        assert_eq!(same_overwrite.overwritten_accounts, 1);
        assert_eq!(same_overwrite.imported_accounts, 0);
        assert_eq!(src_db.list_accounts(None).unwrap().len(), 1);
        assert_eq!(src_db.list_accounts(None).unwrap()[0].id, created.id);

        // 跨机导入后 uid_hash 必须与新机 add_api_provider_key 的计算一致（可拦截重复 Key）
        let cross_res = dst_db
            .apply_backup_payload(
                &dir_dst,
                &dst_key,
                &header,
                &payload,
                BackupConflictStrategy::Overwrite,
                8187,
            )
            .unwrap();
        assert_eq!(cross_res.imported_accounts, 1);

        let dup_err = dst_db
            .add_api_provider_key(
                &dst_key,
                crate::domain::AddApiProviderKeyInput {
                    provider_id: provider.id.clone(),
                    label: Some("Dup".into()),
                    api_key: raw_key.into(),
                },
            )
            .unwrap_err();
        assert!(dup_err.to_string().contains("ERR_API_KEY_DUPLICATE"));

        let _ = std::fs::remove_dir_all(&dir_src);
        let _ = std::fs::remove_dir_all(&dir_dst);
    }

    fn test_backup_header(source_key: &[u8; 32], mode: BackupMode) -> BackupHeader {
        BackupHeader {
            format_version: BACKUP_FORMAT_VERSION,
            app_version: "test".into(),
            schema_version: BACKUP_PAYLOAD_SCHEMA_VERSION,
            backup_mode: mode,
            includes_large_snapshots: false,
            created_at: Utc::now().to_rfc3339(),
            source_os: current_os_name().to_string(),
            source_machine_hash: source_machine_hash(source_key),
            kdf: BackupKdfHeader {
                algorithm: "pbkdf2-hmac-sha256".into(),
                iterations: PBKDF2_ITERATIONS_MIN,
                salt_b64: String::new(),
            },
            cipher: BackupCipherHeader {
                algorithm: "aes-256-gcm".into(),
                nonce_b64: String::new(),
            },
            compression: "deflate".into(),
            counts: BackupCounts::default(),
        }
    }

    fn usage_record(
        date: &str,
        request_count: i64,
        hist: &str,
        updated_at: &str,
        label: &str,
    ) -> BackupUsageDailyRecord {
        BackupUsageDailyRecord {
            date: date.into(),
            tool_id: "trae_cn".into(),
            account_id: "acc-usage".into(),
            pool_id: "pool-usage".into(),
            agent_id: "agent-usage".into(),
            model: "m1".into(),
            account_label: label.into(),
            pool_name: "Pool".into(),
            request_count,
            success_count: request_count,
            failover_count: 0,
            failed_count: 0,
            measured_count: request_count,
            cache_eligible_count: 0,
            cache_unknown_count: 0,
            cache_unknown_tokens: 0,
            input_tokens: request_count * 10,
            output_tokens: request_count,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            reasoning_tokens: 0,
            ttft_sum_ms: request_count * 100,
            ttft_count: request_count,
            ttft_hist_json: hist.into(),
            gen_output_tokens: 0,
            gen_duration_ms: 0,
            estimated_tokens: 0,
            updated_at: updated_at.into(),
        }
    }

    fn insert_usage_row(db: &QwitchDatabase, row: &BackupUsageDailyRecord) {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO gateway_usage_daily (
                date, tool_id, account_id, pool_id, agent_id, model,
                account_label, pool_name,
                request_count, success_count, failover_count, failed_count,
                measured_count, cache_eligible_count,
                cache_unknown_count, cache_unknown_tokens,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                ttft_sum_ms, ttft_count, ttft_hist_json,
                gen_output_tokens, gen_duration_ms, estimated_tokens, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)",
            params![
                row.date,
                row.tool_id,
                row.account_id,
                row.pool_id,
                row.agent_id,
                row.model,
                row.account_label,
                row.pool_name,
                row.request_count,
                row.success_count,
                row.failover_count,
                row.failed_count,
                row.measured_count,
                row.cache_eligible_count,
                row.cache_unknown_count,
                row.cache_unknown_tokens,
                row.input_tokens,
                row.output_tokens,
                row.cache_read_tokens,
                row.cache_write_tokens,
                row.reasoning_tokens,
                row.ttft_sum_ms,
                row.ttft_count,
                row.ttft_hist_json,
                row.gen_output_tokens,
                row.gen_duration_ms,
                row.estimated_tokens,
                row.updated_at,
            ],
        )
        .unwrap();
    }

    fn read_usage_row(db: &QwitchDatabase, date: &str) -> Option<BackupUsageDailyRecord> {
        let conn = db.conn.lock().unwrap();
        conn.query_row(
            "SELECT date, tool_id, account_id, pool_id, agent_id, model,
                    account_label, pool_name,
                    request_count, success_count, failover_count, failed_count,
                    measured_count, cache_eligible_count,
                    cache_unknown_count, cache_unknown_tokens,
                    input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens,
                    ttft_sum_ms, ttft_count, ttft_hist_json,
                    gen_output_tokens, gen_duration_ms, estimated_tokens, updated_at
             FROM gateway_usage_daily WHERE date = ?1
               AND tool_id = 'trae_cn' AND account_id = 'acc-usage' AND pool_id = 'pool-usage'
               AND agent_id = 'agent-usage' AND model = 'm1'",
            params![date],
            |r| {
                Ok(BackupUsageDailyRecord {
                    date: r.get(0)?,
                    tool_id: r.get(1)?,
                    account_id: r.get(2)?,
                    pool_id: r.get(3)?,
                    agent_id: r.get(4)?,
                    model: r.get(5)?,
                    account_label: r.get(6)?,
                    pool_name: r.get(7)?,
                    request_count: r.get(8)?,
                    success_count: r.get(9)?,
                    failover_count: r.get(10)?,
                    failed_count: r.get(11)?,
                    measured_count: r.get(12)?,
                    cache_eligible_count: r.get(13)?,
                    cache_unknown_count: r.get(14)?,
                    cache_unknown_tokens: r.get(15)?,
                    input_tokens: r.get(16)?,
                    output_tokens: r.get(17)?,
                    cache_read_tokens: r.get(18)?,
                    cache_write_tokens: r.get(19)?,
                    reasoning_tokens: r.get(20)?,
                    ttft_sum_ms: r.get(21)?,
                    ttft_count: r.get(22)?,
                    ttft_hist_json: r.get(23)?,
                    gen_output_tokens: r.get(24)?,
                    gen_duration_ms: r.get(25)?,
                    estimated_tokens: r.get(26)?,
                    updated_at: r.get(27)?,
                })
            },
        )
        .optional()
        .unwrap()
    }

    #[test]
    fn same_machine_usage_import_merges_by_updated_at_without_rollback_or_drop() {
        let dir = temp_dir("usage-same-machine");
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        let mk = [0x55u8; 32];

        // 本地已有更新快照：10 次请求
        insert_usage_row(
            &db,
            &usage_record(
                "2026-12-16",
                10,
                "[2,0,0,0,0,0,0,0,0,0]",
                "2026-12-16T10:00:00Z",
                "local",
            ),
        );
        // 备份里同键是更旧快照（5 次）+ 另一天的独有行（3 次）
        let payload = BackupPayload {
            gateway_usage_daily: vec![
                usage_record(
                    "2026-12-16",
                    5,
                    "[1,0,0,0,0,0,0,0,0,0]",
                    "2026-12-16T09:00:00Z",
                    "backup-old",
                ),
                usage_record(
                    "2026-12-15",
                    3,
                    "[0,1,0,0,0,0,0,0,0,0]",
                    "2026-12-15T09:00:00Z",
                    "backup-only",
                ),
            ],
            ..Default::default()
        };
        let header = test_backup_header(&mk, BackupMode::DisasterRecovery);
        db.apply_backup_payload(
            &dir,
            &mk,
            &header,
            &payload,
            BackupConflictStrategy::Overwrite,
            8187,
        )
        .unwrap();
        let kept = read_usage_row(&db, "2026-12-16").unwrap();
        assert_eq!(kept.request_count, 10, "旧备份不得把本地计数回退");
        assert_eq!(kept.account_label, "local");
        assert_eq!(kept.ttft_hist_json, "[2,0,0,0,0,0,0,0,0,0]");
        let inserted = read_usage_row(&db, "2026-12-15").unwrap();
        assert_eq!(inserted.request_count, 3, "备份独有行必须落库");

        // 备份是更新快照时，即使 Skip 策略也应合并取新而非丢弃
        let newer = BackupPayload {
            gateway_usage_daily: vec![usage_record(
                "2026-12-16",
                12,
                "[5,0,0,0,0,0,0,0,0,0]",
                "2026-12-16T11:00:00Z",
                "backup-new",
            )],
            ..Default::default()
        };
        db.apply_backup_payload(
            &dir,
            &mk,
            &header,
            &newer,
            BackupConflictStrategy::Skip,
            8187,
        )
        .unwrap();
        let merged = read_usage_row(&db, "2026-12-16").unwrap();
        assert_eq!(merged.request_count, 12);
        assert_eq!(merged.account_label, "backup-new");
        assert_eq!(merged.ttft_hist_json, "[5,0,0,0,0,0,0,0,0,0]");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 回归（P2-3）：模型参考单价（独立 app_settings 键）必须随备份导出并在导入时合并，
    /// 且不能覆盖本地未冲突的条目（Skip）/ 覆盖同名条目（Overwrite）。
    #[test]
    fn backup_roundtrips_and_merges_api_model_pricing() {
        let dir = temp_dir("pricing");
        let src = QwitchDatabase::open(&dir.join("src.db")).unwrap();
        let dst = QwitchDatabase::open(&dir.join("dst.db")).unwrap();
        let src_key = [0x71u8; 32];
        let dst_key = [0x72u8; 32];

        let src_pricing = HashMap::from([
            (
                "vendor/model-a".to_string(),
                ApiModelPriceEntry {
                    input_per_1m: 1.5,
                    output_per_1m: 3.0,
                    cache_read_per_1m: Some(0.2),
                    currency: "USD".into(),
                },
            ),
            (
                "vendor/model-b".to_string(),
                ApiModelPriceEntry {
                    input_per_1m: 2.0,
                    output_per_1m: 4.0,
                    cache_read_per_1m: None,
                    currency: "CNY".into(),
                },
            ),
        ]);
        src.save_api_model_pricing(&src_pricing).unwrap();

        let dst_pricing = HashMap::from([
            (
                "vendor/model-a".to_string(),
                ApiModelPriceEntry {
                    input_per_1m: 9.0,
                    output_per_1m: 9.0,
                    cache_read_per_1m: None,
                    currency: "USD".into(),
                },
            ),
            (
                "vendor/local-only".to_string(),
                ApiModelPriceEntry {
                    input_per_1m: 0.5,
                    output_per_1m: 1.0,
                    cache_read_per_1m: None,
                    currency: "USD".into(),
                },
            ),
        ]);
        dst.save_api_model_pricing(&dst_pricing).unwrap();

        let payload = src
            .build_backup_payload(&src_key, BackupMode::Migration, false)
            .unwrap();
        assert_eq!(payload.api_model_pricing.len(), 2);
        assert!(payload.api_model_pricing.contains_key("vendor/model-b"));

        let header = test_backup_header(&src_key, BackupMode::Migration);

        // Skip：保留本地同名条目，补入本地缺失条目
        dst.apply_backup_payload(
            &dir,
            &dst_key,
            &header,
            &payload,
            BackupConflictStrategy::Skip,
            8187,
        )
        .unwrap();
        let after_skip = dst.get_api_model_pricing().unwrap();
        assert_eq!(after_skip["vendor/model-a"].input_per_1m, 9.0);
        assert_eq!(after_skip["vendor/model-b"].input_per_1m, 2.0);
        assert!(after_skip.contains_key("vendor/local-only"));

        // Overwrite：同名条目改为导入值
        dst.apply_backup_payload(
            &dir,
            &dst_key,
            &header,
            &payload,
            BackupConflictStrategy::Overwrite,
            8187,
        )
        .unwrap();
        let after_overwrite = dst.get_api_model_pricing().unwrap();
        assert_eq!(after_overwrite["vendor/model-a"].input_per_1m, 1.5);
        assert_eq!(after_overwrite["vendor/model-b"].currency, "CNY");
        assert!(after_overwrite.contains_key("vendor/local-only"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cross_machine_usage_import_accumulates_counters_and_histogram() {
        let dir = temp_dir("usage-cross-machine");
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        let local_key = [0x55u8; 32];
        let source_key = [0x66u8; 32];
        insert_usage_row(
            &db,
            &usage_record(
                "2026-12-16",
                4,
                "[1,0,0,0,0,0,0,0,0,0]",
                "2026-12-16T10:00:00Z",
                "local",
            ),
        );
        let payload = BackupPayload {
            gateway_usage_daily: vec![usage_record(
                "2026-12-16",
                6,
                "[0,2,0,0,0,0,0,0,0,0]",
                "2026-12-16T12:00:00Z",
                "source",
            )],
            ..Default::default()
        };
        let header = test_backup_header(&source_key, BackupMode::DisasterRecovery);
        db.apply_backup_payload(
            &dir,
            &local_key,
            &header,
            &payload,
            BackupConflictStrategy::Overwrite,
            8187,
        )
        .unwrap();
        let merged = read_usage_row(&db, "2026-12-16").unwrap();
        assert_eq!(merged.request_count, 10);
        assert_eq!(merged.input_tokens, 100);
        assert_eq!(merged.ttft_hist_json, "[1,2,0,0,0,0,0,0,0,0]");
        assert_eq!(merged.updated_at, "2026-12-16T12:00:00Z");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_machine_agent_bindings_preserve_status_hash_and_timestamps() {
        let dir = temp_dir("bindings-same-machine");
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        let mk = [0x55u8; 32];
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT OR REPLACE INTO agent_bindings (
                    agent_id, mounted_pool_ids_json, default_model_key, binding_token_hash,
                    options_json, status, last_hit_at, last_checked_at, updated_at
                 ) VALUES ('codex_desktop', '[\"old-pool\"]', 'old-pool::gpt-5', 'tok-hash',
                           '{\"a\":1}', 'bound', '2026-12-16T08:00:00Z', '2026-12-16T09:00:00Z',
                           '2026-12-16T09:00:00Z')",
                [],
            )
            .unwrap();
        }
        let payload = BackupPayload {
            agent_bindings: vec![BackupAgentBindingRecord {
                agent_id: "codex_desktop".into(),
                mounted_pool_ids: vec!["old-pool".into()],
                default_model_key: Some("old-pool::gpt-5.4".into()),
                options_json: "{\"b\":2}".into(),
                updated_at: "2026-12-17T00:00:00Z".into(),
            }],
            ..Default::default()
        };
        let same_header = test_backup_header(&mk, BackupMode::DisasterRecovery);
        db.apply_backup_payload(
            &dir,
            &mk,
            &same_header,
            &payload,
            BackupConflictStrategy::Overwrite,
            8187,
        )
        .unwrap();
        let (status, hash, hit, checked, options): (
            String,
            String,
            Option<String>,
            Option<String>,
            String,
        ) = {
            let conn = db.conn.lock().unwrap();
            conn.query_row(
                "SELECT status, binding_token_hash, last_hit_at, last_checked_at, options_json
                 FROM agent_bindings WHERE agent_id = 'codex_desktop'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .unwrap()
        };
        assert_eq!(status, "bound");
        assert_eq!(hash, "tok-hash");
        assert_eq!(hit.as_deref(), Some("2026-12-16T08:00:00Z"));
        assert_eq!(checked.as_deref(), Some("2026-12-16T09:00:00Z"));
        assert_eq!(options, "{\"b\":2}");

        // 异机导入仍应清空令牌哈希与绑定状态
        let cross_key = [0x77u8; 32];
        let cross_header = test_backup_header(&cross_key, BackupMode::DisasterRecovery);
        db.apply_backup_payload(
            &dir,
            &mk,
            &cross_header,
            &payload,
            BackupConflictStrategy::Overwrite,
            8187,
        )
        .unwrap();
        let (status, hash, hit, checked): (String, String, Option<String>, Option<String>) = {
            let conn = db.conn.lock().unwrap();
            conn.query_row(
                "SELECT status, binding_token_hash, last_hit_at, last_checked_at
                 FROM agent_bindings WHERE agent_id = 'codex_desktop'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
        };
        assert_eq!(status, "unbound");
        assert_eq!(hash, "");
        assert_eq!(hit, None);
        assert_eq!(checked, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwrite_backup_preserves_local_capsule_and_clamps_port() {
        let dir = std::env::temp_dir().join(format!("qwitch-bak-cap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        let mk = [0x42u8; 32];
        let pos = crate::domain::CapsuleWindowPos {
            x: 120,
            y: 240,
            edge_docked: None,
            monitor_name: None,
        };
        let local_settings = AppSettingsDto {
            capsule_enabled: true,
            capsule_pinned: true,
            capsule_position: Some(pos.clone()),
            capsule_exclude_from_capture: true,
            gateway_port: 8187,
            ..AppSettingsDto::default()
        };
        {
            let conn = db.conn.lock().unwrap();
            conn.execute(
                "INSERT INTO app_settings (key, value_json, updated_at)
                 VALUES ('app.settings', ?1, '2026-12-25T00:00:00Z')",
                params![serde_json::to_string(&local_settings).unwrap()],
            )
            .unwrap();
        }
        let incoming_settings = AppSettingsDto {
            capsule_enabled: false,
            capsule_pinned: false,
            capsule_position: None,
            capsule_exclude_from_capture: false,
            // 0 可成功 bind（走 OS 随机端口探测），不会触发冲突回退，
            // 从而真正覆盖落库前 `.max(1024)` 夹紧逻辑。
            gateway_port: 0,
            ..AppSettingsDto::default()
        };
        let payload = BackupPayload {
            app_settings: Some(incoming_settings),
            ..Default::default()
        };
        let other_key = [0x99u8; 32];
        let header = test_backup_header(&other_key, BackupMode::Migration);
        let res = db
            .apply_backup_payload(
                &dir,
                &mk,
                &header,
                &payload,
                BackupConflictStrategy::Overwrite,
                8187,
            )
            .unwrap();
        let saved: AppSettingsDto = {
            let conn = db.conn.lock().unwrap();
            let raw: String = conn
                .query_row(
                    "SELECT value_json FROM app_settings WHERE key = 'app.settings'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            serde_json::from_str(&raw).unwrap()
        };
        assert!(saved.capsule_enabled);
        assert!(saved.capsule_pinned);
        assert_eq!(saved.capsule_position, Some(pos));
        assert!(saved.capsule_exclude_from_capture);
        assert_eq!(saved.gateway_port, 1024);
        assert_eq!(res.effective_gateway_port, 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reimporting_same_cross_machine_backup_does_not_double_count_usage() {
        let dir = std::env::temp_dir().join(format!("qwitch-bak-idem-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        let mk = [0x42u8; 32];
        let other_key = [0x88u8; 32];
        let header = test_backup_header(&other_key, BackupMode::Migration);
        let payload = BackupPayload {
            gateway_usage_daily: vec![usage_record(
                "2026-12-20",
                10,
                "[1,0,0,0,0,0,0,0,0,0]",
                "2026-12-20T12:00:00Z",
                "acc-1",
            )],
            ..Default::default()
        };
        db.apply_backup_payload(
            &dir,
            &mk,
            &header,
            &payload,
            BackupConflictStrategy::Skip,
            8187,
        )
        .unwrap();
        // 第二次导入同一份跨机备份：不得再次累加成 20
        db.apply_backup_payload(
            &dir,
            &mk,
            &header,
            &payload,
            BackupConflictStrategy::Overwrite,
            8187,
        )
        .unwrap();
        let row = read_usage_row(&db, "2026-12-20").unwrap();
        assert_eq!(row.request_count, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overwrite_import_keeps_multiple_quota_snapshots_for_same_account() {
        let dir = std::env::temp_dir().join(format!("qwitch-bak-qs-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        let mk = [0x42u8; 32];
        let cred = crate::domain::CredentialEnvelope {
            tool_id: "trae_cn".into(),
            uid: "uid-multi-qs".into(),
            display_name: Some("Tester".into()),
            display_email: None,
            payload: crate::domain::CredentialPayload::Token {
                access_token: "tok-1".into(),
                refresh_token: None,
                expires_at: None,
                extra: std::collections::HashMap::new(),
            },
        };
        let acc = db.upsert_account(&mk, Some("Tester"), &cred).unwrap();
        let old_snap = crate::domain::QuotaSnapshot {
            plan_name: Some("old".into()),
            claim_status: crate::domain::ClaimStatus::Unknown,
            buckets: vec![],
            fetched_at: "2026-12-19T00:00:00Z".into(),
        };
        db.save_quota_snapshot(&acc.id, &old_snap).unwrap();

        let header = test_backup_header(&mk, BackupMode::Migration);
        let mut payload = db
            .build_backup_payload(&mk, BackupMode::Migration, true)
            .unwrap();
        payload.quota_snapshots = vec![
            BackupQuotaSnapshotRecord {
                id: "qs-1".into(),
                account_id: acc.id.clone(),
                plan_name: Some("snap-1".into()),
                claim_status: "unknown".into(),
                buckets_json: "[]".into(),
                fetched_at: "2026-12-20T01:00:00Z".into(),
            },
            BackupQuotaSnapshotRecord {
                id: "qs-2".into(),
                account_id: acc.id.clone(),
                plan_name: Some("snap-2".into()),
                claim_status: "claimed".into(),
                buckets_json: "[]".into(),
                fetched_at: "2026-12-20T02:00:00Z".into(),
            },
        ];

        db.apply_backup_payload(
            &dir,
            &mk,
            &header,
            &payload,
            BackupConflictStrategy::Overwrite,
            8187,
        )
        .unwrap();

        let conn = db.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT plan_name FROM quota_snapshots WHERE account_id = ?1 ORDER BY fetched_at ASC")
            .unwrap();
        let plans: Vec<String> = stmt
            .query_map(params![acc.id], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(plans, vec!["snap-1".to_string(), "snap-2".to_string()]);
        drop(stmt);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
