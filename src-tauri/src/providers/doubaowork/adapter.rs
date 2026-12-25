use async_trait::async_trait;
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::{TimeZone, Utc};
use reqwest::header::{ACCEPT, CONTENT_TYPE, COOKIE, REFERER, USER_AGENT};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::adapter::common::{
    is_idempotent_claimed_phrase, json_uid_to_string, map_business_code, map_http_status,
    merge_post_claim_quota, shared_http_client,
};
use crate::adapter::{
    AdapterCapabilities, AdapterError, AdapterManifest, ClaimResult, SessionBackup, ToolAdapter,
};
use crate::domain::{
    AuthMethod, ClaimStatus, CredentialEnvelope, CredentialPayload, QuotaBucket, QuotaSnapshot,
    UnifiedErrorCode,
};
use crate::platform::PlatformHost;

const DEFAULT_WEB_BASE: &str = "https://www.doubao.com";
const DEFAULT_ACCOUNTS_BASE: &str = "https://accounts.doubao.com";
const AID: &str = "1044603";
const DOUBAO_BASE_QUERY_PARAMS: &[(&str, &str)] = &[
    ("aid", "1044603"),
    ("real_aid", "1044603"),
    ("device_platform", "web"),
    ("doubao_device_platform", "desktop"),
    ("web_platform", "desktop"),
    ("pkg_type", "release_version"),
    ("version_code", "20800"),
    ("pc_version", "2.38.11"),
    ("doubao_pc_version", "2.38.11"),
    // 与官方 `DoubaoWork.app` 2.37.19 的 `UniParamsInit` 对齐：main.js 里
    // `runtime: () => uh.web` / `runtime_version: () => "3.46.7"`，并非 local_web。
    ("runtime", "web"),
    ("runtime_version", "3.46.7"),
    ("language", "zh"),
    ("region", "CN"),
    ("sys_region", "CN"),
    ("samantha_web", "1"),
    ("use-olympus-account", "1"),
];
const DEFAULT_CHECKIN_SCENE: &str = "pc_incentive_task_mvp_v3";
/// 豆包探索计划的 campaign group（客户端 `async/59729.js` 中 `d.$`）。
const CAMPAIGN_GROUP_CODE: &str = "pc_incentive_task_mvp_v3";
/// 每日签到在 campaign 内的 item 编码（客户端 `daily_signin` 卡片 `task_code`）。
const DAILY_SIGNIN_ITEM_CODE: &str = "daily_signin";
pub(crate) const DOUBAO_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

const SNAPSHOT_ZIP_KEY: &str = "doubaowork_profile.zip";
const SNAPSHOT_TOKEN_FILE: &str = "decrypted_token.txt";
/// 快照属于哪个 Chromium profile（`Default` / `Profile 2`）：切号时要把它写回
/// `Local State.profile.last_used`，否则客户端启动后仍停在另一个账号。
const SNAPSHOT_PROFILE_FILE: &str = "profile_dir.txt";
const DEFAULT_PROFILE_NAME: &str = "Default";

/// 历史设备级每日签到标记的 key。现已不再使用：官方活动规则只规定
/// 「每日签到每天可领取 1 次、次日刷新」（按账号），没有设备配额；
/// 早期把 710010702 归因为「按设备每日一次」属误判，故不再写/读该标记。
/// 老库里的残留行由 storage::init_schema 启动时清理。
pub const DOUBAOWORK_DEVICE_CLAIM_KEY: &str = "doubaowork_desktop_client";

const MAX_SNAPSHOT_ZIP_BYTES: usize = 80 * 1024 * 1024;
const MAX_SNAPSHOT_ENTRIES: usize = 500;
const MAX_SNAPSHOT_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DIR_DEPTH: usize = 12;

/// 固定附属文件（WAL/journal）。`profile` 为 Chromium profile 目录名。
fn fixed_sidecars(profile: &str) -> Vec<String> {
    [
        format!("{profile}/Cookies-journal"),
        format!("{profile}/Cookies-wal"),
        format!("{profile}/Cookies-shm"),
        format!("{profile}/Network/Cookies-journal"),
        format!("{profile}/Network/Cookies-wal"),
        format!("{profile}/Network/Cookies-shm"),
        "sdk_storage/common.db-wal".to_string(),
        "sdk_storage/common.db-shm".to_string(),
    ]
    .into_iter()
    .collect()
}

/// 豆包工作（DoubaoWork）内置适配器（双轨模式：本机快照切号 + WebView/Cookie 查额签到）。
pub struct DoubaoWorkAdapter {
    manifest: AdapterManifest,
    http: reqwest::Client,
    web_base: String,
    accounts_base: String,
    host: Option<Arc<dyn PlatformHost>>,
}

#[derive(Debug, Default)]
struct DoubaoDeviceParams {
    device_id: Option<String>,
    install_id: Option<String>,
    web_id: Option<String>,
}

fn sanitize_device_param(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty()
        || s.len() > 64
        || matches!(s, "0" | "-1")
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    Some(s.to_string())
}

/// v3 detail 里签到任务的形态分类。
///
/// `daily_checkin_state` 返回 `None` 有三种成因，含义完全不同；判定「未投放」这个
/// **终态**（UI 会隐藏领取入口）之前必须用 [`DoubaoWorkAdapter::daily_checkin_shape`]
/// 区分，否则会把「数据没就绪」误判成「账号没有签到任务」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DailyCheckinShape {
    /// 读到了权威的 `daily_signin.daily_checkin`：`(已签, 连续天数)`
    State(bool, i64),
    /// 任务列表非空且**确实不含** `daily_signin`：账号未投放签到任务（终态）
    NotDelivered,
    /// 任务列表缺失/为空，或含 `daily_signin` 但缺 `daily_checkin`：
    /// 活动数据未下发 / 服务端降级 / 结构不完整，不能下结论
    Indeterminate,
}

impl DoubaoWorkAdapter {
    pub fn new() -> Self {
        Self::with_bases(DEFAULT_WEB_BASE, DEFAULT_ACCOUNTS_BASE, None)
    }

    pub fn with_host(host: Arc<dyn PlatformHost>) -> Self {
        Self::with_bases(DEFAULT_WEB_BASE, DEFAULT_ACCOUNTS_BASE, Some(host))
    }

    #[cfg(test)]
    pub(crate) fn with_base_urls(
        web_base: impl Into<String>,
        accounts_base: impl Into<String>,
    ) -> Self {
        Self::with_bases(web_base, accounts_base, None)
    }

    #[cfg(test)]
    pub(crate) fn with_base_urls_and_host(
        web_base: impl Into<String>,
        accounts_base: impl Into<String>,
        host: Arc<dyn PlatformHost>,
    ) -> Self {
        Self::with_bases(web_base, accounts_base, Some(host))
    }

    fn with_bases(
        web_base: impl Into<String>,
        accounts_base: impl Into<String>,
        host: Option<Arc<dyn PlatformHost>>,
    ) -> Self {
        Self {
            manifest: AdapterManifest {
                id: "doubaowork".to_string(),
                name: "Doubao Work".to_string(),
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
                    // 领取不再强制冷切：`claim_daily` 在账号非桌面在登时用凭据快照
                    // 走纯 HTTP（不杀/不启客户端），失败再由前端引导「打开客户端签到」。
                    // 因此这里为 false，批量领取不会再为豆包串行冷切全部账号。
                    claim_requires_client_switch: false,
                    supports_multi_instance: false,
                },
            },
            http: shared_http_client().clone(),
            web_base: web_base.into().trim_end_matches('/').to_string(),
            accounts_base: accounts_base.into().trim_end_matches('/').to_string(),
            host,
        }
    }

    /// 校验 Cookie 串并查询豆包账号信息，返回可落盘的 `Token` 凭据信封。
    pub async fn verify_cookie_and_build_envelope(
        cookie_header: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        Self::new().verify_cookie_with_base(cookie_header).await
    }

    pub(crate) async fn verify_cookie_with_base(
        &self,
        cookie_header: &str,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let normalized = normalize_cookie_header(cookie_header)?;
        let query_path = format!("/passport/account/info/v2/?aid={AID}&account_sdk_source=web");

        let body = match self
            .get_with_cookie(
                &self.web_base,
                &query_path,
                &normalized,
                "ERR_DOUBAOWORK_CTX_VERIFY_LOGIN",
            )
            .await
        {
            Ok(v) => v,
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                ..
            }) => {
                self.get_with_cookie(
                    &self.accounts_base,
                    &query_path,
                    &normalized,
                    "ERR_DOUBAOWORK_CTX_VERIFY_LOGIN",
                )
                .await?
            }
            Err(err) => return Err(err),
        };

        let message = body
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_ascii_lowercase);
        let data = body.get("data").unwrap_or(&Value::Null);
        let passport_err = data.get("error_code").and_then(int_field).unwrap_or(0);

        if message.as_deref() == Some("error") || passport_err != 0 {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: "ERR_DOUBAOWORK_COOKIE_NOT_LOGGED_IN".into(),
            });
        }

        let uid = data
            .get("user_id_str")
            .and_then(json_uid_to_string)
            .or_else(|| data.get("user_id").and_then(json_uid_to_string))
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_DOUBAOWORK_ACCOUNT_MISSING_USER_ID".into(),
            })?;

        let display_name = data
            .get("screen_name")
            .or_else(|| data.get("name"))
            .or_else(|| data.get("user_name"))
            .and_then(non_empty_str);
        let display_email = data
            .get("email")
            .and_then(non_empty_str)
            .filter(|e| e.contains('@'));

        let mut extra = HashMap::new();
        if let Some(sec_uid) = data.get("sec_user_id").and_then(non_empty_str) {
            extra.insert("sec_user_id".to_string(), sec_uid);
        }

        Ok(CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid,
            display_name,
            display_email,
            payload: CredentialPayload::Token {
                access_token: normalized,
                refresh_token: None,
                expires_at: None,
                extra,
            },
        })
    }

    fn resolve_profile_root(host: &dyn PlatformHost) -> Result<PathBuf, AdapterError> {
        let dir = host
            .client_config_dir("doubaowork")
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: e.to_string(),
            })?;
        if dir.join("Default").join("Preferences").is_file() {
            return Ok(dir);
        }
        let win_nested = dir.join("User Data");
        if win_nested.join("Default").join("Preferences").is_file() {
            return Ok(win_nested);
        }
        Ok(dir)
    }

    fn is_profile_dir_name(name: &str) -> bool {
        name == DEFAULT_PROFILE_NAME
            || name
                .strip_prefix("Profile ")
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    }

    /// 客户端「多账号」= Chromium 多 profile（`Default` / `Profile 2` …）。
    ///
    /// 当前账号由 `Local State` 的 `profile.last_used` 指定；只看 `Default` 会把
    /// 第二个账号误判成第一个（实测：用户已切到 `Profile 2`，我们仍报 `Default` 的账号）。
    fn active_profile_name(profile_root: &Path) -> String {
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(bytes) = std::fs::read(profile_root.join("Local State")) {
            if let Ok(val) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(last) = val.pointer("/profile/last_used").and_then(|v| v.as_str()) {
                    candidates.push(last.to_string());
                }
                if let Some(list) = val
                    .pointer("/profile/last_active_profiles")
                    .and_then(|v| v.as_array())
                {
                    for item in list {
                        if let Some(name) = item.as_str() {
                            candidates.push(name.to_string());
                        }
                    }
                }
            }
        }
        candidates.push(DEFAULT_PROFILE_NAME.to_string());
        for name in &candidates {
            if Self::is_profile_dir_name(name)
                && profile_root.join(name).join("Preferences").is_file()
            {
                return name.clone();
            }
        }
        // 兜底：任何一个真实存在的 profile（Default 缺失时也能工作）
        if let Some(first) = Self::list_profile_names(profile_root).into_iter().next() {
            return first;
        }
        DEFAULT_PROFILE_NAME.to_string()
    }

    /// 枚举用户数据根下真实存在的 profile 目录名（含 Default）。
    fn list_profile_names(profile_root: &Path) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(profile_root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if Self::is_profile_dir_name(&name)
                    && profile_root.join(&name).join("Preferences").is_file()
                {
                    out.push(name);
                }
            }
        }
        out.sort();
        out
    }

    /// 把 `Local State.profile.last_used` 指向指定 profile。
    ///
    /// 只改这一个字段：`Local State` 里还有设备标识等机器级状态，整份替换风险更大。
    fn set_active_profile(profile_root: &Path, profile: &str) -> Result<(), AdapterError> {
        let state_path = profile_root.join("Local State");
        let mut val: Value = match std::fs::read(&state_path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_DOUBAOWORK_LOCAL_STATE_CORRUPTED|{e}"),
            })?,
            // 文件不存在（从未启动过）才允许新建
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
            Err(e) => {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: format!("ERR_DOUBAOWORK_LOCAL_STATE_READ_FAILED|{e}"),
                })
            }
        };
        if !val.is_object() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_DOUBAOWORK_LOCAL_STATE_NOT_OBJECT".into(),
            });
        }
        if val.get("profile").map(|v| v.is_object()) != Some(true) {
            val["profile"] = serde_json::json!({});
        }
        val["profile"]["last_used"] = Value::String(profile.to_string());
        let bytes = serde_json::to_vec(&val).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_DOUBAOWORK_LOCAL_STATE_SERIALIZE_FAILED|{e}"),
        })?;
        let original_perms = std::fs::metadata(&state_path).ok().map(|m| m.permissions());
        crate::adapter::write_private_file_atomic(&state_path, &bytes)?;
        // 原子写会把权限收敛成 0600；客户端原本可能是 0644，这里恢复原权限，
        // 避免给客户端的文件留下非预期 ACL 变化
        if let Some(perms) = original_perms {
            let _ = std::fs::set_permissions(&state_path, perms);
        }
        Ok(())
    }

    /// 纯本地只读提取某个 profile 的 `Preferences` 里明文 `saman.last_user`。
    fn read_last_user(profile_dir: &Path) -> Option<(String, Option<String>)> {
        let pref_path = profile_dir.join("Preferences");
        let bytes = std::fs::read(pref_path).ok()?;
        let val: Value = serde_json::from_slice(&bytes).ok()?;
        let last_user = val.pointer("/saman/last_user")?;
        let uid = last_user
            .get("user_id_str")
            .and_then(json_uid_to_string)
            .or_else(|| last_user.get("user_id").and_then(json_uid_to_string))
            .or_else(|| last_user.get("sec_user_id").and_then(json_uid_to_string))?;
        // 客户端登出后会把 `user_id` / `sec_user_id` 写成空串，不能当成「有登录记录」
        if uid.trim().is_empty() {
            return None;
        }
        let name = last_user
            .get("name")
            .or_else(|| last_user.get("user_name"))
            .and_then(non_empty_str);
        Some((uid, name))
    }

    fn is_real_file(path: &Path) -> bool {
        std::fs::symlink_metadata(path)
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false)
    }

    fn is_real_dir(path: &Path) -> bool {
        std::fs::symlink_metadata(path)
            .map(|m| !m.file_type().is_symlink() && m.is_dir())
            .unwrap_or(false)
    }

    /// 枚举需要纳入切号快照的核心认证文件（排除 140MB 沙箱与 37MB 插件目录）。
    fn collect_session_relative_paths(profile_root: &Path, profile: &str) -> Vec<String> {
        let mut rels = Vec::new();
        let fixed = [
            format!("{profile}/Preferences"),
            format!("{profile}/Cookies"),
            format!("{profile}/Cookies-journal"),
            format!("{profile}/Cookies-wal"),
            format!("{profile}/Cookies-shm"),
            format!("{profile}/Network/Cookies"),
            format!("{profile}/Network/Cookies-journal"),
            format!("{profile}/Network/Cookies-wal"),
            format!("{profile}/Network/Cookies-shm"),
            "sdk_storage/common.db".to_string(),
            "sdk_storage/common.db-wal".to_string(),
            "sdk_storage/common.db-shm".to_string(),
        ];
        for rel in fixed {
            if Self::is_real_file(&profile_root.join(&rel)) {
                rels.push(rel);
            }
        }

        // LevelDB 会话与持久化状态（跳过 LOCK 与符号链接）
        for dir_rel in [
            format!("{profile}/Local Storage/leveldb"),
            format!("{profile}/saman_shell_persistent_storage_v1"),
        ] {
            let dir_path = profile_root.join(&dir_rel);
            if !Self::is_real_dir(&dir_path) {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(&dir_path) {
                for entry in entries.flatten() {
                    let file_name = entry.file_name();
                    let name = file_name.to_string_lossy();
                    if name == "LOCK" || !Self::is_real_file(&entry.path()) {
                        continue;
                    }
                    let rel = format!("{dir_rel}/{name}");
                    if is_allowed_snapshot_rel_path(&rel) {
                        rels.push(rel);
                    }
                }
            }
        }

        // aha/users/**（跳过 cache 与符号链接）
        let aha_users = profile_root.join("aha").join("users");
        if Self::is_real_dir(&aha_users) {
            collect_files_recursive(&aha_users, "aha/users", 0, &mut rels);
        }

        // sdk_storage/<user_hash>/cookie_store.db*
        let sdk_dir = profile_root.join("sdk_storage");
        if Self::is_real_dir(&sdk_dir) {
            if let Ok(entries) = std::fs::read_dir(&sdk_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !Self::is_real_dir(&path) {
                        continue;
                    }
                    let sub_name = entry.file_name().to_string_lossy().to_string();
                    if matches!(sub_name.as_str(), "log" | "settings") {
                        continue;
                    }
                    for db_name in [
                        "cookie_store.db",
                        "cookie_store.db-wal",
                        "cookie_store.db-shm",
                    ] {
                        if Self::is_real_file(&path.join(db_name)) {
                            let rel = format!("sdk_storage/{sub_name}/{db_name}");
                            if is_allowed_snapshot_rel_path(&rel) {
                                rels.push(rel);
                            }
                        }
                    }
                }
            }
        }

        rels.sort();
        rels.dedup();
        rels
    }

    fn build_profile_zip(profile_root: &Path, rels: &[String]) -> Result<Vec<u8>, AdapterError> {
        if rels.len() > MAX_SNAPSHOT_ENTRIES {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!(
                    "ERR_DOUBAOWORK_SNAPSHOT_TOO_MANY_ENTRIES|{} / {MAX_SNAPSHOT_ENTRIES}",
                    rels.len()
                ),
            });
        }
        let mut cursor = Cursor::new(Vec::new());
        let mut total_uncompressed: u64 = 0;
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        {
            let mut writer = ZipWriter::new(&mut cursor);
            for rel in rels {
                if !is_allowed_snapshot_rel_path(rel) {
                    continue;
                }
                let src = profile_root.join(rel);
                if !Self::is_real_file(&src) {
                    continue;
                }
                let bytes = std::fs::read(&src).map_err(|e| AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: format!("ERR_DOUBAOWORK_SESSION_FILE_READ_FAILED|{rel} / {e}"),
                })?;
                total_uncompressed = total_uncompressed.saturating_add(bytes.len() as u64);
                if total_uncompressed > MAX_SNAPSHOT_UNCOMPRESSED_BYTES {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::InternalError,
                        message: "ERR_DOUBAOWORK_SNAPSHOT_UNCOMPRESSED_TOO_LARGE".into(),
                    });
                }
                writer
                    .start_file(rel, opts)
                    .map_err(|e| AdapterError::Unified {
                        code: UnifiedErrorCode::InternalError,
                        message: format!("ERR_DOUBAOWORK_SNAPSHOT_ENTRY_WRITE_FAILED|{rel} / {e}"),
                    })?;
                writer
                    .write_all(&bytes)
                    .map_err(|e| AdapterError::Unified {
                        code: UnifiedErrorCode::InternalError,
                        message: format!("ERR_DOUBAOWORK_SNAPSHOT_COMPRESS_FAILED|{rel} / {e}"),
                    })?;
            }
            writer.finish().map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_DOUBAOWORK_SNAPSHOT_PACKAGE_FAILED|{e}"),
            })?;
        }
        let zip_bytes = cursor.into_inner();
        if zip_bytes.len() > MAX_SNAPSHOT_ZIP_BYTES {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!(
                    "ERR_DOUBAOWORK_SNAPSHOT_TOO_LARGE|{:.1}",
                    zip_bytes.len() as f64 / 1024.0 / 1024.0
                ),
            });
        }
        Ok(zip_bytes)
    }

    fn remove_file_if_present(path: &Path, context: &str) -> Result<(), AdapterError> {
        if let Err(e) = std::fs::remove_file(path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: format!("{context}|{} / {e}", path.display()),
                });
            }
        }
        Ok(())
    }

    fn clear_dir_files_except_lock(dir: &Path) -> Result<(), AdapterError> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(());
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy() == "LOCK" || !Self::is_real_file(&path) {
                continue;
            }
            Self::remove_file_if_present(&path, "ERR_DOUBAOWORK_CLEANUP_OLD_CACHE_FAILED")?;
        }
        Ok(())
    }

    /// 清理所有瞬态 LevelDB 段与 SQLite WAL/SHM 附属日志，供切号与回滚共用。
    fn clean_session_ephemeral_files(
        profile_root: &Path,
        profile: &str,
    ) -> Result<(), AdapterError> {
        Self::clear_dir_files_except_lock(
            &profile_root.join(format!("{profile}/Local Storage/leveldb")),
        )?;
        Self::clear_dir_files_except_lock(
            &profile_root.join(format!("{profile}/saman_shell_persistent_storage_v1")),
        )?;
        for sidecar in fixed_sidecars(profile) {
            Self::remove_file_if_present(
                &profile_root.join(&sidecar),
                "ERR_DOUBAOWORK_CLEANUP_OLD_SIDECAR_FAILED",
            )?;
        }
        let sdk_dir = profile_root.join("sdk_storage");
        if Self::is_real_dir(&sdk_dir) {
            if let Ok(entries) = std::fs::read_dir(&sdk_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !Self::is_real_dir(&path) {
                        continue;
                    }
                    let sub_name = entry.file_name().to_string_lossy().to_string();
                    if matches!(sub_name.as_str(), "log" | "settings") {
                        continue;
                    }
                    for wal_name in ["cookie_store.db-wal", "cookie_store.db-shm"] {
                        Self::remove_file_if_present(
                            &path.join(wal_name),
                            "ERR_DOUBAOWORK_CLEANUP_SDK_WAL_FAILED",
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    fn extract_cookie(cred: &CredentialEnvelope) -> Result<String, AdapterError> {
        match &cred.payload {
            CredentialPayload::Token { access_token, .. } => normalize_cookie_header(access_token),
            CredentialPayload::LocalSnapshot { files } => {
                let raw = files
                    .get(SNAPSHOT_TOKEN_FILE)
                    .and_then(|b64| BASE64.decode(b64).ok())
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .ok_or_else(|| AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_DOUBAOWORK_NOT_AUTHORIZED_ONLINE".into(),
                    })?;
                normalize_cookie_header(&raw)
            }
            CredentialPayload::Cookies { cookies, .. } => {
                if cookies.is_empty() {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_DOUBAOWORK_COOKIE_SET_EMPTY".into(),
                    });
                }
                let joined = cookies
                    .iter()
                    .map(|(k, v)| format!("{}={}", k.trim(), v.trim()))
                    .collect::<Vec<_>>()
                    .join("; ");
                normalize_cookie_header(&joined)
            }
        }
    }

    pub(crate) fn extract_cookie_header(cred: &CredentialEnvelope) -> Result<String, String> {
        Self::extract_cookie(cred).map_err(|e| e.to_string())
    }

    async fn get_with_cookie(
        &self,
        base: &str,
        path_and_query: &str,
        cookie: &str,
        context: &str,
    ) -> Result<Value, AdapterError> {
        let (body, _) = self
            .get_with_cookie_and_set_cookies(base, path_and_query, cookie, context)
            .await?;
        Ok(body)
    }

    async fn get_with_cookie_and_set_cookies(
        &self,
        base: &str,
        path_and_query: &str,
        cookie: &str,
        context: &str,
    ) -> Result<(Value, Vec<String>), AdapterError> {
        let url = format!("{base}{path_and_query}");
        let resp = self
            .http
            .get(&url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, DOUBAO_USER_AGENT)
            .header(REFERER, format!("{DEFAULT_WEB_BASE}/"))
            .header(COOKIE, cookie)
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "ERR_DOUBAOWORK_CONTEXT_FAILED|{context} / {}",
                    e.without_url()
                ),
            })?;
        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_status(status, context));
        }
        let set_cookies: Vec<String> = resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_string))
            .collect();
        let body = resp
            .json::<Value>()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "ERR_DOUBAOWORK_PARSE_CONTEXT_FAILED|{context} / {}",
                    e.without_url()
                ),
            })?;
        Ok((body, set_cookies))
    }

    async fn post_with_cookie(
        &self,
        path_and_query: &str,
        cookie: &str,
        body: &Value,
        context: &str,
    ) -> Result<Value, AdapterError> {
        let url = format!("{}{path_and_query}", self.web_base);
        let resp = self
            .http
            .post(&url)
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, "application/json")
            .header(USER_AGENT, DOUBAO_USER_AGENT)
            .header("agw-js-conv", "str")
            .header("Origin", DEFAULT_WEB_BASE)
            .header(REFERER, format!("{DEFAULT_WEB_BASE}/chat/"))
            .header(COOKIE, cookie)
            .json(body)
            .send()
            .await
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!(
                    "ERR_DOUBAOWORK_CONTEXT_FAILED|{context} / {}",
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
                    "ERR_DOUBAOWORK_PARSE_CONTEXT_FAILED|{context} / {}",
                    e.without_url()
                ),
            })
    }

    fn check_agw_code(body: &Value, context: &str, allow_200: bool) -> Result<(), AdapterError> {
        let code = body.get("code").and_then(int_field);
        let is_ok = match code {
            Some(0) => true,
            Some(200) if allow_200 => true,
            _ => false,
        };
        if is_ok {
            return Ok(());
        }
        if let Some(c) = code {
            if matches!(
                c,
                401 | 1009 | 7 | 8 | 401001 | 710012001 | 710012006 | 710012020
            ) {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    message: format!("ERR_DOUBAOWORK_AUTH_EXPIRED_CODE|{context} / {c}"),
                });
            }
            if c == 710022002 {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::RiskTriggered,
                    message: format!("ERR_DOUBAOWORK_RISK_TRIGGERED_CODE|{context} / {c}"),
                });
            }
            if c == 710012007 {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::RateLimited,
                    message: format!("ERR_DOUBAOWORK_RATE_LIMITED_CODE|{context} / {c}"),
                });
            }
            // 710010702 / 710010202 / 710010101 是 AGW 网关侧的通用兜底码：
            // 上游业务 handler 未注册、参数契约不匹配或该入口对该端不开放时统一返回
            // 「系统错误」，并不代表登录态、风控或限流。此处必须降级为
            // `UnsupportedCapability`，否则会被当成 `NetworkError` 累计计数、
            // 进而把整个 doubaowork 工具误熔断，并让调度器对同一接口反复重试。
            if matches!(c, 710010702 | 710010202 | 710010101 | 625002002) {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::UnsupportedCapability,
                    message: format!("ERR_DOUBAOWORK_ENTRY_UNAVAILABLE_CODE|{context} / {c}"),
                });
            }
            if let Some(err) = map_business_code(c, context) {
                return Err(err);
            }
            let msg = body
                .get("msg")
                .or_else(|| body.get("message"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("ERR_ADAPTER_UNKNOWN_BUSINESS_ERROR");
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                message: format!("ERR_DOUBAOWORK_BUSINESS_CODE|{context} / {c} / {msg}"),
            });
        }
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_DOUBAOWORK_MISSING_BUSINESS_CODE|{context}"),
        })
    }

    /// 读取本机豆包工作 `Local State` 中的桌面设备标识（`/aha/device/device_id`、`install_id`）。
    fn read_local_device_params(&self) -> DoubaoDeviceParams {
        let Some(host) = self.host.as_deref() else {
            return default_local_device_params();
        };
        let Ok(profile_root) = Self::resolve_profile_root(host) else {
            return default_local_device_params();
        };
        read_device_params_from_state_file(&profile_root.join("Local State"))
    }

    /// 从客户端 Cookies 库读出豆包域的在线 Cookie 头（macOS safeStorage 解密）。
    ///
    /// `Default/Preferences` 的 `saman.last_user` 只代表「客户端自己记着的登录态」：
    /// 客户端被登出、异常退出、或会话由其它途径写入时它会变成空串，但 Cookies 库里
    /// 仍然可能有可用的 passport 会话。「关联本机」必须在两者之间兜底，否则用户明明
    /// 刚登录过，也会被判成「桌面端尚未登录」。
    fn read_client_cookie_header(profile_dir: &Path) -> Result<String, AdapterError> {
        if !cfg!(target_os = "macos") {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::UnsupportedCapability,
                message: "ERR_DOUBAOWORK_COOKIE_DECRYPT_UNSUPPORTED".into(),
            });
        }
        let db_path = cookie_db_path(profile_dir).ok_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::ClientNotFound,
            message: "ERR_DOUBAOWORK_COOKIE_DB_NOT_FOUND".into(),
        })?;
        let password = crate::adapter::safe_storage::macos_safe_storage_password("DoubaoWork")?;
        let conn = rusqlite::Connection::open_with_flags(
            &db_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_DOUBAOWORK_COOKIE_DB_READ_FAILED|{e}"),
        })?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(2000));

        let mut stmt = conn
            .prepare(
                "SELECT host_key, name, value, encrypted_value FROM cookies
                 WHERE host_key LIKE '%doubao%' ORDER BY length(host_key) ASC",
            )
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_DOUBAOWORK_COOKIE_QUERY_FAILED|{e}"),
            })?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                ))
            })
            .map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_DOUBAOWORK_COOKIE_ROW_READ_FAILED|{e}"),
            })?;

        let mut cookies: HashMap<String, String> = HashMap::new();
        for row in rows.flatten() {
            let (host_key, name, plain, encrypted) = row;
            let value = if encrypted.is_empty() {
                plain
            } else {
                match Self::decrypt_client_cookie(&host_key, &encrypted, &password) {
                    Some(v) => v,
                    None => continue,
                }
            };
            if value.is_empty() || name.is_empty() {
                continue;
            }
            if name.chars().any(|c| c.is_control()) || value.chars().any(|c| c.is_control()) {
                continue;
            }
            cookies.insert(name, value);
        }

        // 只有真正带着登录会话的 Cookie 才有意义，否则别把它当成「已登录」
        let has_session = ["sessionid", "sessionid_ss", "sid_tt"]
            .iter()
            .any(|k| cookies.get(*k).is_some_and(|v| !v.is_empty()));
        if !has_session {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_DOUBAOWORK_COOKIE_NO_SESSION".into(),
            });
        }

        let header = cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        normalize_cookie_header(&header)
    }

    /// 解密单条 Chromium Cookie：`v10/v11` 信封 + 32 字节 `SHA256(host_key)` 前缀。
    fn decrypt_client_cookie(host_key: &str, encrypted: &[u8], password: &str) -> Option<String> {
        let body = if encrypted.starts_with(b"v10") || encrypted.starts_with(b"v11") {
            &encrypted[3..]
        } else if encrypted.starts_with(b"v20") {
            // App-Bound 加密：密钥绑定客户端可执行文件，本进程无法解
            return None;
        } else {
            encrypted
        };
        let plain =
            crate::adapter::safe_storage::decrypt_safe_storage(body, password, "Doubao Work")
                .ok()?;
        let digest = Sha256::digest(host_key.as_bytes());
        let value = if plain.len() > digest.len() && plain[..digest.len()] == digest[..] {
            &plain[digest.len()..]
        } else {
            &plain[..]
        };
        String::from_utf8(value.to_vec()).ok()
    }

    /// 构造与官方 `DoubaoWork.app` 2.37.19 (`local_web`) 对齐的公共查询串，
    /// 优先从凭据 `extra` 提取设备标识，缺失时回退本机 `Local State`。
    fn build_doubao_query(&self, cred: Option<&CredentialEnvelope>) -> String {
        build_doubao_query_with_local(cred, self.read_local_device_params())
    }

    async fn fetch_quota_summary(
        &self,
        cookie: &str,
        cred: &CredentialEnvelope,
    ) -> Result<Value, AdapterError> {
        let query = self.build_doubao_query(Some(cred));
        let path = format!("/alice/commerce/sale/subscription/quota/summary/?{query}");
        let raw = self
            .post_with_cookie(
                &path,
                cookie,
                &serde_json::json!({ "product_line": "membership" }),
                "ERR_DOUBAOWORK_CTX_QUOTA_QUERY",
            )
            .await?;
        Self::check_agw_code(&raw, "ERR_DOUBAOWORK_CTX_QUOTA_QUERY", false)?;
        Ok(raw.get("data").cloned().unwrap_or(Value::Null))
    }

    async fn fetch_landing_page(
        &self,
        cookie: &str,
        cred: &CredentialEnvelope,
    ) -> Result<Value, AdapterError> {
        let query = self.build_doubao_query(Some(cred));
        let path = format!("/alice/ug/campaign/landing/get?{query}");
        let raw = self
            .post_with_cookie(
                &path,
                cookie,
                &serde_json::json!({}),
                "ERR_DOUBAOWORK_CTX_CHECKIN_STATUS",
            )
            .await?;
        Self::check_agw_code(&raw, "ERR_DOUBAOWORK_CTX_CHECKIN_STATUS", true)?;
        Ok(raw.get("data").cloned().unwrap_or(Value::Null))
    }

    /// 拉取 campaign v3 详情：这是签到状态的**权威源**。
    /// `landing/get` 只负责投放卡片（`chosen_type` / `landing_cards`），
    /// 真正记录「今天签没签」的是 v3 detail 里 `daily_checkin.checked_in_today`。
    async fn fetch_campaign_v3_detail(
        &self,
        cookie: &str,
        cred: &CredentialEnvelope,
    ) -> Result<Value, AdapterError> {
        let query = self.build_doubao_query(Some(cred));
        let path = format!("/alice/ug/campaign/v3/detail/?{query}");
        let raw = self
            .post_with_cookie(
                &path,
                cookie,
                &serde_json::json!({ "campaign_group_code": CAMPAIGN_GROUP_CODE }),
                "ERR_DOUBAOWORK_CTX_CHECKIN_STATUS",
            )
            .await?;
        Self::check_agw_code(&raw, "ERR_DOUBAOWORK_CTX_CHECKIN_STATUS", true)?;
        Ok(raw.get("data").cloned().unwrap_or(Value::Null))
    }

    /// 从 v3 detail 中读 `daily_signin.daily_checkin`。
    ///
    /// 返回 `(checked_in_today, continuous_days)`；结构缺失时返回 `None`。
    /// 注意 `None` 有**三种**成因，含义完全不同，判定终态前必须用
    /// [`Self::daily_checkin_shape`] 区分，不能只看「任务列表是否为空」。
    fn daily_checkin_state(v3: &Value) -> Option<(bool, i64)> {
        let tasks = v3.get("tasks").and_then(|v| v.as_array())?;
        let task = tasks.iter().find(|t| {
            t.get("campaign_code")
                .and_then(non_empty_str)
                .is_some_and(|c| c == DAILY_SIGNIN_ITEM_CODE)
        })?;
        let checkin = task.get("daily_checkin")?;
        let checked = checkin
            .get("checked_in_today")
            .is_some_and(|v| v.as_bool() == Some(true) || int_field(v) == Some(1));
        let days = checkin
            .get("continuous_days")
            .and_then(int_field)
            .unwrap_or(0);
        Some((checked, days))
    }

    fn daily_checkin_shape(v3: &Value) -> DailyCheckinShape {
        if let Some((checked, days)) = Self::daily_checkin_state(v3) {
            return DailyCheckinShape::State(checked, days);
        }
        let tasks = v3.get("tasks").and_then(|v| v.as_array());
        let has_tasks = tasks.is_some_and(|list| !list.is_empty());
        // 关键：有 daily_signin 任务却读不到 daily_checkin，属于结构不完整，
        // 绝不能判成「未投放」——账号大概率是投放了签到任务的。
        let has_signin_task = tasks.is_some_and(|list| {
            list.iter().any(|t| {
                t.get("campaign_code")
                    .and_then(non_empty_str)
                    .is_some_and(|c| c == DAILY_SIGNIN_ITEM_CODE)
            })
        });
        if has_tasks && !has_signin_task {
            DailyCheckinShape::NotDelivered
        } else {
            DailyCheckinShape::Indeterminate
        }
    }

    /// 任务列表里出现过的 `campaign_code`，用于诊断日志。
    fn v3_task_codes(v3: &Value) -> Vec<String> {
        v3.get("tasks")
            .and_then(|v| v.as_array())
            .map(|list| {
                list.iter()
                    .filter_map(|t| t.get("campaign_code").and_then(non_empty_str))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 每日签到的写接口：`POST /alice/ug/campaign/landing/checkin`。
    ///
    /// 官方客户端 2.37.19 的侧边栏签到按钮（`s2-ug-sidebar-popup-host` /
    /// `s2-ug-sidebar-landing-popup`）就是调它，`interactionType` 为 `CheckIn`。
    /// 早期误以为它已废弃（因为实测恒返回 AGW 兜底码 `710010702`）；现在已知
    /// 710010702 是通用兜底码（今天已签 / 未获资格 / 风控 / 时机不对都会返回），
    /// 正常账号可用。
    async fn post_landing_checkin_claim(
        &self,
        cookie: &str,
        cred: &CredentialEnvelope,
        precheck: Option<&QuotaSnapshot>,
        current_days: i64,
    ) -> Result<ClaimResult, AdapterError> {
        let landing = self.fetch_landing_page(cookie, cred).await?;
        let candidates = match Self::extract_landing_scene(&landing) {
            Some(scene) => [serde_json::json!({ "scene": scene }), serde_json::json!({})],
            None => [
                serde_json::json!({}),
                serde_json::json!({ "scene": DEFAULT_CHECKIN_SCENE }),
            ],
        };
        let query = self.build_doubao_query(Some(cred));
        let checkin_path = format!("/alice/ug/campaign/landing/checkin?{query}");
        let mut last_err: Option<AdapterError> = None;

        for body in candidates {
            let raw = match self
                .post_with_cookie(
                    &checkin_path,
                    cookie,
                    &body,
                    "ERR_DOUBAOWORK_CTX_CLAIM_CHECKIN",
                )
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    if is_terminal_claim_error(&err) {
                        return Err(err);
                    }
                    last_err = Some(err);
                    continue;
                }
            };

            let code = raw.get("code").and_then(int_field);
            let msg = raw
                .get("msg")
                .or_else(|| raw.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let data = raw.get("data").unwrap_or(&Value::Null);
            let checked_in = data
                .get("checked_in")
                .is_some_and(|v| v.as_bool() == Some(true) || int_field(v) == Some(1));

            if matches!(code, Some(0 | 200)) && checked_in {
                let days = data.get("continuous_days").and_then(int_field).unwrap_or(0);
                let reward_summary = if days > 0 {
                    format!("ERR_DOUBAOWORK_CLAIM_SUCCESS_STREAK|{days}")
                } else {
                    "ERR_CLAIM_COMPLETED".to_string()
                };
                return Ok(ClaimResult {
                    claimed: true,
                    follow_up: crate::adapter::ClaimFollowUp::None,
                    reward_summary: reward_summary.clone(),
                    reward: Some(crate::adapter::ClaimReward {
                        kind: crate::adapter::RewardKind::Granted,
                        amount: (days > 0).then(|| days.to_string()),
                        unit: (days > 0).then(|| "days".to_string()),
                        raw: reward_summary,
                    }),
                    updated_quota: finalize_claimed_quota(
                        self.inspect_quota(cred).await.ok(),
                        precheck,
                    ),
                });
            }

            let nested_msg = data
                .get("msg")
                .or_else(|| data.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if is_idempotent_claimed_phrase(msg) || is_idempotent_claimed_phrase(nested_msg) {
                return Ok(ClaimResult {
                    claimed: false,
                    follow_up: crate::adapter::ClaimFollowUp::None,
                    reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                    reward: Some(crate::adapter::ClaimReward {
                        kind: crate::adapter::RewardKind::AlreadyClaimed,
                        amount: None,
                        unit: None,
                        raw: "ERR_CLAIM_ALREADY_CLAIMED".to_string(),
                    }),
                    updated_quota: finalize_claimed_quota(
                        self.inspect_quota(cred).await.ok(),
                        precheck,
                    ),
                });
            }

            if raw.get("code").and_then(int_field) != Some(0) {
                // 按字符截断而非字节：AGW 错误响应几乎必含中文，字节切片落在
                // 多字节字符中间会 panic 并击穿整个批量任务（跳过 done 事件与
                // 切回原账号的恢复逻辑）。
                let dump: String = crate::storage::crypto::sanitize_log_message(&raw.to_string())
                    .chars()
                    .take(500)
                    .collect();
                eprintln!("[doubaowork][claim] checkin 响应异常：{dump}");
            }
            let attempt_err =
                match Self::check_agw_code(&raw, "ERR_DOUBAOWORK_CTX_CLAIM_CHECKIN", true) {
                    Ok(()) => AdapterError::Unified {
                        code: UnifiedErrorCode::NetworkError,
                        message: if msg.trim().is_empty() {
                            "ERR_DOUBAOWORK_CLAIM_NOT_COMPLETED".into()
                        } else {
                            format!("ERR_DOUBAOWORK_CLAIM_NOT_COMPLETED_MSG|{msg}")
                        },
                    },
                    // 710010702 是服务端发放校验抛异常后的 AGW 兜底码：今天已签过、
                    // 账号未获活动资格、被风控、请求时机不对都会返回它。这里给出可执行
                    // 的原因提示，而不是含糊的「系统错误」。
                    Err(AdapterError::Unified {
                        code: UnifiedErrorCode::UnsupportedCapability,
                        message,
                    }) => AdapterError::Unified {
                        code: UnifiedErrorCode::UnsupportedCapability,
                        message: format!("ERR_DOUBAOWORK_CLAIM_HINT|{message}"),
                    },
                    Err(err) => err,
                };
            if is_terminal_claim_error(&attempt_err) {
                return Err(attempt_err);
            }
            last_err = Some(attempt_err);
        }

        Err(last_err.unwrap_or_else(|| AdapterError::Unified {
            code: UnifiedErrorCode::NetworkError,
            message: format!("ERR_DOUBAOWORK_CLAIM_NOT_COMPLETED_STREAK|{current_days}"),
        }))
    }

    /// 读取客户端 Cookies 库中「当前在登 profile」的实时 Cookie。
    ///
    /// 快照里的 decrypted_token.txt 是导入时抓取的静态副本，客户端在之后的使用中
    /// 可能已经轮换 session；签到写接口的「设备↔当前会话」绑定跟随客户端正在使用
    /// 的 sid，因此领取时应优先使用实时会话。读取失败（Windows DPAPI、库被锁、
    /// 解密失败）由调用方回退到快照 Cookie。
    fn live_client_cookie(&self) -> Option<String> {
        let host = self.host.as_deref()?;
        let profile_root = match Self::resolve_profile_root(host) {
            Ok(root) => root,
            Err(e) => {
                eprintln!("[doubaowork][claim] 实时 Cookie：profile root 解析失败: {e}");
                return None;
            }
        };
        let profile_dir = profile_root.join(Self::active_profile_name(&profile_root));
        let header = match Self::read_client_cookie_header(&profile_dir) {
            Ok(header) => header,
            Err(e) => {
                eprintln!("[doubaowork][claim] 实时 Cookie：读取失败（{e}），回退快照");
                return None;
            }
        };
        match normalize_cookie_header(&header) {
            Ok(normalized) if !normalized.is_empty() => Some(normalized),
            Ok(_) => {
                eprintln!("[doubaowork][claim] 实时 Cookie：归一化后为空，回退快照");
                None
            }
            Err(e) => {
                eprintln!("[doubaowork][claim] 实时 Cookie：归一化失败（{e}），回退快照");
                None
            }
        }
    }

    /// 选择本次请求使用的 Cookie。
    ///
    /// 桌面端当前登录的正是本账号时，优先用客户端 Cookies 库里的**实时会话**：
    /// 服务端的活动投放/签到绑定跟随客户端正在使用的 sid，快照里的旧 Cookie
    /// 可能仍能鉴权，却拿不到 `daily_signin` 任务（表现为「暂无签到活动」）。
    /// 其他账号一律用各自凭据快照，绝不把桌面端别的账号的会话混用。
    fn effective_cookie(&self, cred: &CredentialEnvelope) -> Result<String, AdapterError> {
        let snapshot = Self::extract_cookie(cred);
        let matches_local_desktop = self
            .host
            .as_deref()
            .and_then(|host| self.detect_local_active_uid(host))
            .is_some_and(|active_uid| active_uid == cred.uid);
        if matches_local_desktop {
            if let Some(live) = self.live_client_cookie() {
                return Ok(live);
            }
            eprintln!("[doubaowork] 实时 Cookie 不可用，回退凭据快照");
        }
        snapshot
    }

    fn parse_quota_summary(data: &Value) -> (String, Vec<QuotaBucket>) {
        let mut buckets = Vec::new();
        append_section_buckets(
            data.get("incentive_quota_section"),
            "incentive",
            &mut buckets,
        );
        append_section_buckets(data.get("quota_package_section"), "package", &mut buckets);

        let ent_len_before = buckets.len();
        append_section_buckets(
            data.get("enterprise_window_limit_section"),
            "window",
            &mut buckets,
        );
        let has_enterprise = buckets.len() > ent_len_before;

        let win_len_before = buckets.len();
        append_section_buckets(data.get("window_limit_section"), "window", &mut buckets);
        let has_personal_paid = buckets.len() > win_len_before;

        // 兜底：窗口段只回了百分比（服务端未给出绝对额度，常见于套餐/订阅数据
        // 尚未就绪的瞬间）时，用顶层 `quota_blance_usage` 的绝对值补桶。
        // 旧实现只在「完全没有桶」时才走这里，于是「有一个 100% 桶」会把真实
        // 绝对额度彻底挡掉。
        if !buckets.iter().any(|b| b.unit != "%") {
            append_balance_usage_buckets(data, &mut buckets);
        }

        // 桶序决定 UI 主读数（`AccountCard` 取 `buckets[0]`）。插入顺序是
        // incentive → package → window，会让「活动赠送额度」压在主套餐额度头上。
        // 排序规则：绝对额度桶优先于百分比桶，同组内 window（订阅/月度额度）
        // 优先于 package，最后才是 incentive 活动奖励。
        buckets.sort_by_key(bucket_display_rank);

        let member_type = data
            .pointer("/member_info/member_type")
            .and_then(int_field)
            .unwrap_or(0);
        let sub_status = data
            .pointer("/member_info/status")
            .and_then(int_field)
            .unwrap_or(0);

        // 套餐名判定：`member_info.member_type` / `member_info.status` 在现行的
        // 订阅制账号上**根本不返回**（实测只有 hasActiveSubscription 等布尔位），
        // 所以旧逻辑会把「免费体验」误标成「专业版」。以服务端展示名为主，
        // 布尔位只在展示名缺失时兜底。
        let plan_name = if has_enterprise || matches!(member_type, 1 | 2) {
            "ERR_PLAN_ENTERPRISE".to_string()
        } else if let Some(display) = subscription_display_name(data) {
            display
        } else {
            let active = data
                .pointer("/member_info/hasActiveSubscription")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if has_personal_paid || sub_status == 3 || active {
                "ERR_PLAN_PRO".to_string()
            } else {
                "ERR_PLAN_FREE".to_string()
            }
        };

        (plan_name, buckets)
    }

    fn claim_status_from_landing(data: &Value) -> ClaimStatus {
        let chosen_type = data.get("chosen_type").and_then(int_field).unwrap_or(0);
        match chosen_type {
            // 2 = CompleteCheckinPage
            2 => ClaimStatus::Claimed,
            // 1 = MainPage：必须包含 button_type == 2 (CheckIn) 的按钮才认为今日可签
            1 => {
                let has_checkin_btn = data
                    .pointer("/main_page_info/buttons")
                    .and_then(|v| v.as_array())
                    .is_some_and(|btns| {
                        btns.iter()
                            .any(|b| b.get("button_type").and_then(int_field) == Some(2))
                    });
                if has_checkin_btn {
                    ClaimStatus::Available
                } else {
                    ClaimStatus::Unknown
                }
            }
            // 3 = Cards：卡片必须包含 interaction_type == 2 (CheckIn) 按钮才可签（避免已签/占位卡误判）
            3 => {
                let has_signin_card = data
                    .get("landing_cards")
                    .and_then(|v| v.as_array())
                    .is_some_and(|cards| {
                        cards.iter().any(|card| {
                            card.get("buttons")
                                .and_then(|v| v.as_array())
                                .is_some_and(|btns| {
                                    btns.iter().any(|b| {
                                        b.get("interaction_type").and_then(int_field) == Some(2)
                                    })
                                })
                        })
                    });
                if has_signin_card {
                    ClaimStatus::Available
                } else {
                    ClaimStatus::Unknown
                }
            }
            _ => ClaimStatus::Unknown,
        }
    }

    fn extract_landing_scene(data: &Value) -> Option<String> {
        data.get("campaign_group_code")
            .and_then(non_empty_str)
            .or_else(|| {
                data.pointer("/extra_params/campaign_group_code")
                    .and_then(non_empty_str)
            })
    }
}

impl Default for DoubaoWorkAdapter {
    fn default() -> Self {
        Self::new()
    }
}

fn collect_files_recursive(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DIR_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(name.as_str(), "cache" | "Cache" | "LOCK") {
            continue;
        }
        let path = entry.path();
        let rel = format!("{prefix}/{name}");
        if DoubaoWorkAdapter::is_real_dir(&path) {
            collect_files_recursive(&path, &rel, depth + 1, out);
        } else if DoubaoWorkAdapter::is_real_file(&path) && is_allowed_snapshot_rel_path(&rel) {
            out.push(rel);
        }
    }
}

/// 严格白名单校验快照内相对路径，彻底阻断路径穿越与工作区外写入。
pub(crate) fn is_allowed_snapshot_rel_path(rel: &str) -> bool {
    let norm = rel.replace('\\', "/");
    if norm.is_empty() || norm.starts_with('/') || norm.contains('\0') {
        return false;
    }
    let path = Path::new(&norm);
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                if seg.to_string_lossy().contains(':') {
                    return false;
                }
            }
            _ => return false,
        }
    }
    // 多账号客户端：Default / Profile N 都是合法 profile 目录
    let is_profile_segment = |seg: &str| {
        seg == "Default"
            || seg
                .strip_prefix("Profile ")
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    };
    if let Some((profile, rest)) = norm.split_once('/') {
        if is_profile_segment(profile) {
            return matches!(
                rest,
                "Preferences"
                    | "Cookies"
                    | "Cookies-journal"
                    | "Cookies-wal"
                    | "Cookies-shm"
                    | "Network/Cookies"
                    | "Network/Cookies-journal"
                    | "Network/Cookies-wal"
                    | "Network/Cookies-shm"
            ) || ((rest.starts_with("Local Storage/leveldb/")
                || rest.starts_with("saman_shell_persistent_storage_v1/"))
                && !rest.ends_with("/LOCK"));
        }
    }
    norm == "sdk_storage/common.db"
        || norm == "sdk_storage/common.db-wal"
        || norm == "sdk_storage/common.db-shm"
        || (norm.starts_with("aha/users/") && !norm.contains("/cache/"))
        || (norm.starts_with("sdk_storage/")
            && (norm.ends_with("/cookie_store.db")
                || norm.ends_with("/cookie_store.db-wal")
                || norm.ends_with("/cookie_store.db-shm")))
}

fn is_valid_cookie_kv(k: &str, v: &str) -> bool {
    !k.is_empty()
        && !v.is_empty()
        && k.bytes()
            .all(|b| b > 0x20 && b < 0x7f && !matches!(b, b';' | b'='))
        && v.bytes().all(|b| (0x20..=0x7e).contains(&b) && b != b';')
        && reqwest::header::HeaderValue::from_str(&format!("{k}={v}")).is_ok()
}

/// 标准化用户粘贴的 Cookie / JSON / cURL，确保无 CRLF 注入且至少包含有效豆包会话键。
pub(crate) fn normalize_cookie_header(raw: &str) -> Result<String, AdapterError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_DOUBAOWORK_COOKIE_EMPTY".into(),
        });
    }

    let extracted = if trimmed.starts_with('{') {
        let val: Value = serde_json::from_str(trimmed).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: format!("ERR_ADAPTER_JSON_INVALID|{e}"),
        })?;
        if let Some(s) = val
            .get("cookie")
            .or_else(|| val.get("Cookie"))
            .and_then(|v| v.as_str())
        {
            s.to_string()
        } else if let Some(obj) = val
            .get("cookies")
            .and_then(|v| v.as_object())
            .or_else(|| val.as_object())
        {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|vs| format!("{}={}", k.trim(), vs.trim())))
                .collect::<Vec<_>>()
                .join("; ")
        } else {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_DOUBAOWORK_JSON_MISSING_COOKIE".into(),
            });
        }
    } else if trimmed.starts_with("curl ")
        || trimmed.contains("Cookie:")
        || trimmed.contains("cookie:")
        || trimmed.contains(" -b ")
    {
        extract_cookie_from_text(trimmed)
    } else {
        trimmed.to_string()
    };

    let clean = strip_cookie_prefix(&extracted).trim();
    if clean.chars().any(|c| matches!(c, '\r' | '\n' | '\0')) {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_DOUBAOWORK_COOKIE_INVALID_CHARS".into(),
        });
    }

    let mut pairs = Vec::new();
    let mut has_session_key = false;
    for part in clean.split(';') {
        let seg = part.trim();
        let Some((name, val)) = seg.split_once('=') else {
            continue;
        };
        let k = name.trim();
        let v = val.trim();
        if k.is_empty() || v.is_empty() {
            continue;
        }
        let is_session = matches!(k, "sessionid" | "sessionid_ss" | "sid_tt");
        if !is_valid_cookie_kv(k, v) {
            if is_session {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_DOUBAOWORK_COOKIE_INVALID_SESSION_CHARS".into(),
                });
            }
            // 跳过含中文/控制字节的辅助 Cookie，避免污染 HTTP 请求头
            continue;
        }
        if is_session {
            has_session_key = true;
        }
        pairs.push(format!("{k}={v}"));
    }

    if !has_session_key || pairs.is_empty() {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_DOUBAOWORK_COOKIE_MISSING_SESSION".into(),
        });
    }

    let joined = pairs.join("; ");
    if reqwest::header::HeaderValue::from_str(&joined).is_err() {
        return Err(AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: "ERR_DOUBAOWORK_COOKIE_INVALID_HEADER".into(),
        });
    }
    Ok(joined)
}

fn strip_cookie_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"cookie:"))
    {
        trimmed[7..].trim()
    } else {
        trimmed
    }
}

fn extract_cookie_from_text(raw: &str) -> String {
    // 提取 curl `-H 'Cookie: ...'` / `-H "cookie: ..."` / `-b '...'` 中的 Cookie 值
    for marker in [
        "-H 'Cookie:",
        "-H 'cookie:",
        "-H \"Cookie:",
        "-H \"cookie:",
        "--header 'Cookie:",
        "--header \"Cookie:",
    ] {
        if let Some(pos) = raw.find(marker) {
            let quote = if marker.contains('\'') { '\'' } else { '"' };
            let rest = &raw[pos + marker.len()..];
            if let Some(end) = rest.find(quote) {
                return rest[..end].trim().to_string();
            }
        }
    }
    for marker in ["-b '", "-b \"", "--cookie '", "--cookie \""] {
        if let Some(pos) = raw.find(marker) {
            let quote = marker.chars().last().unwrap_or('\'');
            let rest = &raw[pos + marker.len()..];
            if let Some(end) = rest.find(quote) {
                return rest[..end].trim().to_string();
            }
        }
    }
    for line in raw.lines() {
        let l = line.trim();
        if l.as_bytes()
            .get(..7)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"cookie:"))
        {
            return l[7..].trim().to_string();
        }
    }
    raw.to_string()
}

/// 读取服务端给出的套餐展示名（`current_subscription.display.short_name`）。
///
/// 实测响应：`{ product_name: "个人订阅", short_name: "免费体验" }`。
/// 缺 `short_name` 时退回 `product_name`，两者都空则返回 `None` 交由调用方兜底。
fn subscription_display_name(data: &Value) -> Option<String> {
    let display = data.pointer("/current_subscription/display")?;
    display
        .get("short_name")
        .and_then(non_empty_str)
        .or_else(|| display.get("product_name").and_then(non_empty_str))
}

/// 用顶层 `quota_blance_usage` 的绝对额度拆桶。
///
/// 该字段形如：
/// ```json
/// [{ "category": 1, "title": "套餐", "total_amount": "2,142",
///    "used_amount": "19", "used_percent": 0 }, …]
/// ```
/// 是服务端唯一同时给出 `total` 与 `used` 绝对值的扁平列表；当
/// `window_limit_section` / `incentive_quota_section` 都缺失时（体验套餐常见），
/// 它仍然能还原真实水位，比「百分比兜底」准确得多。
fn append_balance_usage_buckets(data: &Value, out: &mut Vec<QuotaBucket>) {
    let Some(items) = data.get("quota_blance_usage").and_then(|v| v.as_array()) else {
        return;
    };
    for (idx, item) in items.iter().enumerate() {
        let Some(total) = opt_amount_field(item.get("total_amount")).filter(|t| *t > 0.0) else {
            continue;
        };
        let used = opt_amount_field(item.get("used_amount")).unwrap_or(0.0);
        let remaining = (total - used).max(0.0);
        let title = item
            .get("title")
            .and_then(non_empty_str)
            .unwrap_or_else(|| "ERR_QUOTA_BUCKET_QUOTA".to_string());
        out.push(QuotaBucket {
            key: format!("balance_usage_{idx}"),
            label: title,
            used,
            total,
            remaining,
            unit: "Credits".to_string(),
            reset_at: item
                .get("end_time")
                .and_then(int_field)
                .and_then(epoch_num_to_rfc3339),
            has_total: true,
        });
    }
}

/// 桶在 UI 里的展示顺位（越小越靠前，会被 `AccountCard` 取作主读数）。
///
/// 订阅/月度额度是用户真正关心的主额度；活动奖励只是附加，必须排在后面，
/// 否则「活动赠送额度 200」会盖住「每月额度 2,142」。
fn bucket_display_rank(b: &QuotaBucket) -> (u8, u8) {
    // 百分比桶永远排最后：它信息量最低，不该占据主读数位置。
    let absolute = u8::from(b.unit == "%");
    let family = if b.key.starts_with("balance_usage_") {
        4
    } else if b.key.starts_with("window_") {
        0
    } else if b.key.starts_with("package_") {
        1
    } else if b.key.starts_with("incentive_") {
        2
    } else {
        3
    };
    (absolute, family)
}

fn append_section_buckets(section: Option<&Value>, kind_hint: &str, out: &mut Vec<QuotaBucket>) {
    let Some(groups) = section
        .and_then(|s| s.get("window_limit_groups"))
        .and_then(|v| v.as_array())
    else {
        return;
    };
    let section_exhausted = section
        .and_then(|s| s.get("usage_exhausted"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    for (g_idx, group) in groups.iter().enumerate() {
        let group_name = group.get("feature_group_name").and_then(non_empty_str);
        let Some(limits) = group.get("window_limits").and_then(|v| v.as_array()) else {
            continue;
        };
        for (l_idx, item) in limits.iter().enumerate() {
            let window_type = item.get("window_type").and_then(int_field).unwrap_or(0);
            let unlimited = item
                .pointer("/exemption/active")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let base_label = match (kind_hint, window_type) {
                ("incentive", _) => "ERR_DOUBAOWORK_BUCKET_INCENTIVE",
                ("package", _) => "ERR_DOUBAOWORK_BUCKET_PACKAGE",
                (_, 1) => "ERR_DOUBAOWORK_BUCKET_CURRENT_WINDOW",
                (_, 2) => "ERR_DOUBAOWORK_BUCKET_LAST_7_DAYS",
                (_, 3) => "ERR_DOUBAOWORK_BUCKET_SUBSCRIPTION_TOTAL",
                (_, 4) => "ERR_DOUBAOWORK_BUCKET_MONTHLY",
                _ => "ERR_QUOTA_BUCKET_AVAILABLE",
            };
            let label = match &group_name {
                Some(gn) if !gn.is_empty() && gn != base_label => {
                    format!("ERR_DOUBAOWORK_BUCKET_WITH_GROUP|{base_label} / {gn}")
                }
                _ => base_label.to_string(),
            };

            let (used, total, remaining, unit) = match (
                opt_amount_field(item.get("used_amount")),
                opt_amount_field(item.get("total_amount")),
                opt_amount_field(item.get("used_percent")),
            ) {
                (Some(u), Some(t), _) if t > 0.0 => {
                    let rem = (t - u).max(0.0);
                    (u, t, rem, "Credits".to_string())
                }
                (_, _, Some(pct)) => {
                    let clamped = if section_exhausted && !unlimited {
                        100.0
                    } else {
                        pct.clamp(0.0, 100.0)
                    };
                    (clamped, 100.0, (100.0 - clamped).max(0.0), "%".to_string())
                }
                _ => continue,
            };

            let raw_end = if unlimited {
                item.pointer("/exemption/end_time").and_then(int_field)
            } else {
                item.get("end_time").and_then(int_field)
            };
            let reset_at = raw_end.and_then(epoch_num_to_rfc3339);
            // 只有百分比桶说明服务端没返回绝对额度，此时 total 恒为 100，
            // 前端不应再把它当成「总量」画进度条
            let has_total = unit != "%";

            out.push(QuotaBucket {
                key: format!("{kind_hint}_{window_type}_{g_idx}_{l_idx}"),
                label,
                used,
                total,
                remaining,
                unit,
                reset_at,
                has_total,
            });
        }
    }
}

fn int_field(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
}

/// 将服务端响应中的 `Set-Cookie` 增量合并进现有 Cookie 串。
/// 仅当键值有实际变更或新增时返回 `Some(merged)`，无变化则返回 `None`。
fn merge_set_cookies(existing: &str, set_cookies: &[String]) -> Option<String> {
    if set_cookies.is_empty() {
        return None;
    }
    let mut pairs: Vec<(String, String)> = Vec::new();
    for part in existing.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                pairs.push((key.to_string(), v.trim().to_string()));
            }
        }
    }
    let before = pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");

    let mut changed = false;
    for raw_sc in set_cookies {
        let lower = raw_sc.to_ascii_lowercase();
        if lower.contains("max-age=0") {
            continue;
        }
        let Some(first_seg) = raw_sc.split(';').next() else {
            continue;
        };
        let Some((k, v)) = first_seg.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.is_empty()
            || val.is_empty()
            || key.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
            || val.chars().any(|c| matches!(c, '\r' | '\n' | '\0'))
        {
            continue;
        }
        if let Some(pos) = pairs.iter().position(|(ek, _)| ek == key) {
            if pairs[pos].1 != val {
                pairs[pos].1 = val.to_string();
                changed = true;
            }
        } else {
            pairs.push((key.to_string(), val.to_string()));
            changed = true;
        }
    }

    if !changed {
        return None;
    }
    let merged = pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    (merged != before).then_some(merged)
}

/// 解析服务端金额字段。
///
/// 豆包的额度接口会把千分位写成**字符串**（如 `"2,142"`、`"1,234.50"`），
/// 直接 `str::parse::<f64>()` 会失败，调用方随即掉进「按 used_percent 折算」的
/// 兜底分支 —— 而兜底分支的 `total` 恒为 100，于是 UI 永远显示「剩余 100%」，
/// 真实额度被彻底丢掉。这里先剥掉千分位逗号（以及全角逗号、空白）再解析。
pub(crate) fn opt_amount_field(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    let val = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => parse_decimal_str(s),
        _ => None,
    }?;
    val.is_finite().then_some(val)
}

/// 解析可能带千分位分隔符的十进制字符串。
fn parse_decimal_str(raw: &str) -> Option<f64> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '，' | '_' | ' ' | '\u{00a0}'))
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    cleaned.parse::<f64>().ok()
}

fn non_empty_str(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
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

fn is_terminal_claim_error(err: &AdapterError) -> bool {
    matches!(
        err,
        AdapterError::Unified {
            code: UnifiedErrorCode::AuthExpired
                | UnifiedErrorCode::RiskTriggered
                | UnifiedErrorCode::RateLimited,
            ..
        }
    )
}

fn finalize_claimed_quota(
    inspected: Option<QuotaSnapshot>,
    precheck: Option<&QuotaSnapshot>,
) -> Option<QuotaSnapshot> {
    let mut quota = merge_post_claim_quota(inspected, precheck, true);
    if let Some(ref mut q) = quota {
        // 豆包工作每日签到成功/已完成页即收敛为 Claimed
        q.claim_status = ClaimStatus::Claimed;
    }
    quota
}

/// 定位某个 profile 下实际生效的 Cookies 库（新版 Chromium 会挪到 `<profile>/Network/`）。
fn cookie_db_path(profile_dir: &Path) -> Option<PathBuf> {
    for rel in ["Network/Cookies", "Cookies"] {
        let p = profile_dir.join(rel);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn read_device_params_from_state_file(state_path: &Path) -> DoubaoDeviceParams {
    if !DoubaoWorkAdapter::is_real_file(state_path) {
        return DoubaoDeviceParams::default();
    }
    let Ok(bytes) = std::fs::read(state_path) else {
        return DoubaoDeviceParams::default();
    };
    let Ok(val) = serde_json::from_slice::<Value>(&bytes) else {
        return DoubaoDeviceParams::default();
    };
    DoubaoDeviceParams {
        device_id: val
            .pointer("/aha/device/device_id")
            .and_then(|v| v.as_str())
            .and_then(sanitize_device_param),
        install_id: val
            .pointer("/aha/device/install_id")
            .and_then(|v| v.as_str())
            .and_then(sanitize_device_param),
        web_id: None,
    }
}

fn default_local_device_params() -> DoubaoDeviceParams {
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        candidates
            .push(PathBuf::from(home).join("Library/Application Support/DoubaoWork/Local State"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("DoubaoWork/User Data/Local State"));
    }
    for path in candidates {
        let params = read_device_params_from_state_file(&path);
        if params.device_id.is_some() || params.install_id.is_some() {
            return params;
        }
    }
    DoubaoDeviceParams::default()
}

fn build_doubao_query_with_local(
    cred: Option<&CredentialEnvelope>,
    local: DoubaoDeviceParams,
) -> String {
    let extra = cred.and_then(|c| match &c.payload {
        CredentialPayload::Token { extra, .. } => Some(extra),
        _ => None,
    });
    let extra_param = |key: &str| {
        extra
            .and_then(|map| map.get(key))
            .and_then(|v| sanitize_device_param(v))
    };

    let device_id = extra_param("device_id").or(local.device_id);
    let install_id = extra_param("iid").or(local.install_id);
    let web_id = extra_param("web_id").or(local.web_id);
    let web_tab_id = Uuid::new_v4().to_string();

    let mut params: Vec<(&str, &str)> = DOUBAO_BASE_QUERY_PARAMS.to_vec();
    params.push(("web_tab_id", &web_tab_id));
    if let Some(did) = device_id.as_deref() {
        params.push(("device_id", did));
        params.push(("web_id", web_id.as_deref().unwrap_or(did)));
        params.push(("tea_uuid", did));
    } else if let Some(wid) = web_id.as_deref() {
        params.push(("web_id", wid));
        params.push(("tea_uuid", wid));
    }
    if let Some(iid) = install_id.as_deref() {
        params.push(("iid", iid));
    }

    reqwest::Url::parse_with_params(DEFAULT_WEB_BASE, &params)
        .ok()
        .and_then(|u| u.query().map(str::to_string))
        .unwrap_or_default()
}

/// 供模型发现等跨模块请求复用豆包工作 `/alice/*` 公共查询参数。
pub(crate) fn build_doubao_query_for_cred(cred: &CredentialEnvelope) -> String {
    build_doubao_query_with_local(Some(cred), default_local_device_params())
}

#[async_trait]
impl ToolAdapter for DoubaoWorkAdapter {
    fn manifest(&self) -> &AdapterManifest {
        &self.manifest
    }

    /// 豆包客户端登出时会把 `saman.last_user` 清成空串，这是客户端自己的判断，
    /// 可以据此安全清空「本机使用中」标记（否则卡片会一直假性显示在登）。
    fn detect_local_logged_out(&self, host: &dyn PlatformHost) -> Option<bool> {
        let profile_root = Self::resolve_profile_root(host).ok()?;
        let profile_dir = profile_root.join(Self::active_profile_name(&profile_root));
        if !profile_dir.join("Preferences").is_file() {
            return None;
        }
        Some(Self::read_last_user(&profile_dir).is_none())
    }

    /// 不再返回设备维度标记：官方活动规则为「每日签到每天可领取 1 次、次日刷新」
    /// （按账号），没有设备配额。早期按设备限制的结论已被真机数据推翻，
    /// 返回 None 即让调度器/摘要层彻底跳过设备级封锁。
    fn daily_claim_device_key(&self) -> Option<String> {
        None
    }

    fn detect_local_active_uid(&self, host: &dyn PlatformHost) -> Option<String> {
        let profile_root = Self::resolve_profile_root(host).ok()?;
        // 多账号客户端：当前账号在 `Local State.profile.last_used` 指定的 profile 里
        let profile_dir = profile_root.join(Self::active_profile_name(&profile_root));
        let (uid, _) = Self::read_last_user(&profile_dir)?;
        if CredentialEnvelope::is_fallback_uid(&uid) {
            None
        } else {
            Some(uid)
        }
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError> {
        let profile_root = Self::resolve_profile_root(host)?;
        // 多账号客户端：只认 `Local State` 指向的那个 profile
        let profile = Self::active_profile_name(&profile_root);
        let profile_dir = profile_root.join(&profile);
        if !profile_dir.join("Preferences").is_file() {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::ClientNotFound,
                message: format!("ERR_DOUBAOWORK_CLIENT_LOGIN_DATA_NOT_FOUND|{profile}"),
            });
        }
        let last_user = Self::read_last_user(&profile_dir);
        let cookie = Self::read_client_cookie_header(&profile_dir).ok();

        // 身份来源优先级：`saman.last_user`（客户端自报）→ Cookies 里的 passport 会话。
        // 客户端登出会清空 last_user，但 Cookie 可能仍然可用（网页登录 / 刚被写入），
        // 此时直接用 Cookie 打一次 passport 拿真实 uid，比甩一句「尚未登录」有用。
        let (uid, display_name) = match last_user {
            Some(pair) => pair,
            None => match cookie.as_deref() {
                Some(header) => match self.verify_cookie_with_base(header).await {
                    Ok(probe) => (probe.uid, probe.display_name),
                    // 联网失败 ≠ 登录态失效：区分开，避免用户被误导去重新登录
                    Err(AdapterError::Unified {
                        code: UnifiedErrorCode::NetworkError,
                        ..
                    }) => {
                        return Err(AdapterError::Unified {
                            code: UnifiedErrorCode::NetworkError,
                            message: "ERR_DOUBAOWORK_COOKIE_VERIFY_OFFLINE".into(),
                        })
                    }
                    Err(e) => {
                        return Err(AdapterError::Unified {
                            code: UnifiedErrorCode::InvalidCredential,
                            message: format!("ERR_DOUBAOWORK_CLIENT_NO_VALID_LOGIN|{e}"),
                        })
                    }
                },
                None => {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::InvalidCredential,
                        message: "ERR_DOUBAOWORK_DESKTOP_NOT_LOGGED_IN".into(),
                    });
                }
            },
        };

        let rels = Self::collect_session_relative_paths(&profile_root, &profile);
        let zip_bytes = Self::build_profile_zip(&profile_root, &rels)?;

        let mut files = HashMap::new();
        files.insert(SNAPSHOT_ZIP_KEY.to_string(), BASE64.encode(&zip_bytes));
        files.insert(
            SNAPSHOT_PROFILE_FILE.to_string(),
            BASE64.encode(profile.as_bytes()),
        );
        // 顺手把在线 Cookie 也固化进快照：关联本机后立刻能查额/签到，
        // 不必再单独走一次「在线授权」把 Cookie 补上。
        if let Some(header) = cookie {
            files.insert(
                SNAPSHOT_TOKEN_FILE.to_string(),
                BASE64.encode(header.as_bytes()),
            );
        }

        Ok(CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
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
        self.verify_cookie_with_base(raw_input).await
    }

    async fn inspect_quota(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<QuotaSnapshot, AdapterError> {
        let cookie = self.effective_cookie(cred)?;
        let summary_data = self.fetch_quota_summary(&cookie, cred).await?;
        let (mut plan_name, mut buckets) = Self::parse_quota_summary(&summary_data);

        // 降级响应自愈：账号刚导入、试用套餐刚下发时，服务端会先只回百分比
        // （`used_percent` 恒定 0），落库后就变成「剩余 100%」且再也不变。
        // 这里只在这种异常形态下多等一拍重取一次（正常响应零额外开销）。
        if !buckets.is_empty() && buckets.iter().all(|b| b.unit == "%") {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            if let Ok(retry) = self.fetch_quota_summary(&cookie, cred).await {
                let (retry_plan, retry_buckets) = Self::parse_quota_summary(&retry);
                if retry_buckets.iter().any(|b| b.unit != "%") {
                    plan_name = retry_plan;
                    buckets = retry_buckets;
                }
            }
        }

        // 每日签到状态探测：以 campaign v3 detail 的 `daily_checkin` 为权威源，
        // `landing/get` 只作为补充（它只反映卡片投放，不反映已签事实）。
        // 认证/风控/限流错误向上熔断，其余异常降级为 Unknown。
        //
        // 注意 `Unsupported` 是「账号确实没有投放签到任务」的终态，UI 会隐藏领取
        // 入口。只有「任务列表非空、且确实不含 daily_signin」才配得上这个结论；
        // 任务列表缺失/为空，或含 daily_signin 却缺 daily_checkin（活动数据尚未下发、
        // 新一天刷新窗口、服务端降级）必须判为 Unknown，否则卡片会像「已领/无活动」
        // 一样静默，用户无从重试。
        let mut claim_status = match self.fetch_campaign_v3_detail(&cookie, cred).await {
            Ok(v3) => match Self::daily_checkin_shape(&v3) {
                DailyCheckinShape::State(true, _) => ClaimStatus::Claimed,
                DailyCheckinShape::State(false, _) => ClaimStatus::Available,
                DailyCheckinShape::NotDelivered => {
                    eprintln!(
                        "[doubaowork][quota] v3 有任务但没有 daily_signin：codes={:?}，判为未投放",
                        Self::v3_task_codes(&v3)
                    );
                    ClaimStatus::Unsupported
                }
                DailyCheckinShape::Indeterminate => {
                    eprintln!(
                        "[doubaowork][quota] v3 签到数据未就绪（任务列表缺失/为空，或 daily_signin 缺 daily_checkin）：codes={:?}，判为待核实",
                        Self::v3_task_codes(&v3)
                    );
                    ClaimStatus::Unknown
                }
            },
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

        // landing 只作为「已签」的旁证：它说 Available/Unsupported 都不可信
        // （只反映卡片投放），不能据此把账号判成终态。
        if claim_status == ClaimStatus::Unknown {
            claim_status = match self.fetch_landing_page(&cookie, cred).await {
                Ok(landing) => match Self::claim_status_from_landing(&landing) {
                    ClaimStatus::Claimed => ClaimStatus::Claimed,
                    _ => ClaimStatus::Unknown,
                },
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
        }

        // 曾经按「活动试用天数 > 20 天」把账号直接判为不可领。真机数据证伪：
        // 持有 30 天活动赠送套餐的账号（主-01）每天都能在客户端里正常签到，
        // 试用天数与签到资格没有因果关系，故不再据此拦截。

        Ok(QuotaSnapshot {
            plan_name: Some(plan_name),
            claim_status,
            buckets,
            fetched_at: Utc::now().to_rfc3339(),
        })
    }

    async fn claim_daily(
        &self,
        cred: &CredentialEnvelope,
        precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError> {
        // 在登账号用客户端实时会话，其余账号用各自快照（见 effective_cookie）。
        let cookie = self.effective_cookie(cred)?;

        if let Some(q) = precheck {
            match q.claim_status {
                ClaimStatus::Claimed => {
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::None,
                        reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                        reward: Some(crate::adapter::ClaimReward {
                            kind: crate::adapter::RewardKind::AlreadyClaimed,
                            amount: None,
                            unit: None,
                            raw: "ERR_CLAIM_ALREADY_CLAIMED".to_string(),
                        }),
                        updated_quota: Some(q.clone()),
                    });
                }
                ClaimStatus::Unsupported => {
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::NotDelivered,
                        reward_summary: "ERR_CLAIM_NOT_SUPPORTED".into(),
                        reward: Some(crate::adapter::ClaimReward {
                            kind: crate::adapter::RewardKind::NotSupported,
                            amount: None,
                            unit: None,
                            raw: "ERR_CLAIM_NOT_SUPPORTED".to_string(),
                        }),
                        updated_quota: None,
                    });
                }
                ClaimStatus::Available | ClaimStatus::Unknown => {}
            }
        }

        // 先看权威源：v3 detail 里已签就直接幂等返回，避免多打一次写接口。
        let mut current_days: i64 = 0;
        match self.fetch_campaign_v3_detail(&cookie, cred).await {
            Ok(v3) => match Self::daily_checkin_shape(&v3) {
                DailyCheckinShape::State(true, _days) => {
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::None,
                        reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                        reward: Some(crate::adapter::ClaimReward {
                            kind: crate::adapter::RewardKind::AlreadyClaimed,
                            amount: None,
                            unit: None,
                            raw: "ERR_CLAIM_ALREADY_CLAIMED".to_string(),
                        }),
                        updated_quota: finalize_claimed_quota(
                            self.inspect_quota(cred).await.ok(),
                            precheck,
                        ),
                    });
                }
                DailyCheckinShape::State(false, days) => current_days = days,
                DailyCheckinShape::NotDelivered => {
                    // 只有「任务列表非空且确实不含 daily_signin」才是真的未投放；
                    // 打开客户端也没用，直接如实回报。
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::NotDelivered,
                        reward_summary: "ERR_CLAIM_NOT_SUPPORTED".into(),
                        reward: Some(crate::adapter::ClaimReward {
                            kind: crate::adapter::RewardKind::NotSupported,
                            amount: None,
                            unit: None,
                            raw: "ERR_CLAIM_NOT_SUPPORTED".to_string(),
                        }),
                        updated_quota: None,
                    });
                }
                DailyCheckinShape::Indeterminate => {
                    // 任务列表缺失/为空，或 daily_signin 缺 daily_checkin：活动数据
                    // 未下发/服务端降级，不能据此下结论，继续走写接口——写接口才是
                    // 发放与否的权威。
                    eprintln!(
                        "[doubaowork][claim] v3 签到数据未就绪（codes={:?}），跳过状态预判，继续尝试写接口",
                        Self::v3_task_codes(&v3)
                    );
                }
            },
            Err(
                e @ AdapterError::Unified {
                    code:
                        UnifiedErrorCode::AuthExpired
                        | UnifiedErrorCode::RiskTriggered
                        | UnifiedErrorCode::RateLimited,
                    ..
                },
            ) => return Err(e),
            Err(_) => {
                // v3 detail 不可用时退回 landing 投放判断，避免误判为「可领」
                let landing = self.fetch_landing_page(&cookie, cred).await?;
                if Self::claim_status_from_landing(&landing) == ClaimStatus::Claimed {
                    return Ok(ClaimResult {
                        claimed: false,
                        follow_up: crate::adapter::ClaimFollowUp::None,
                        reward_summary: "ERR_CLAIM_ALREADY_CLAIMED".into(),
                        reward: Some(crate::adapter::ClaimReward {
                            kind: crate::adapter::RewardKind::AlreadyClaimed,
                            amount: None,
                            unit: None,
                            raw: "ERR_CLAIM_ALREADY_CLAIMED".to_string(),
                        }),
                        updated_quota: finalize_claimed_quota(
                            self.inspect_quota(cred).await.ok(),
                            precheck,
                        ),
                    });
                }
            }
        }

        // 写接口：`landing/checkin`。
        // 官方客户端 2.37.19 的侧边栏签到按钮（`s2-ug-sidebar-popup-host`）就是调它。
        match self
            .post_landing_checkin_claim(&cookie, cred, precheck, current_days)
            .await
        {
            Ok(res) => Ok(res),
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::UnsupportedCapability,
                ..
            }) => {
                // 710010702 是 AGW 通用兜底码：账号今天已签过、账号未获活动资格、
                // 被风控、或写请求时机不对，都会返回它。过去把它一律归因为
                // 「设备每日一次」并把账号锁一整天，实测站不住（官方规则是
                // 按账号每天一次；同机多账号也存在同日都签到的记录）。
                // 这里只如实回报，不写任何当日阻断标记。
                Ok(ClaimResult {
                    claimed: false,
                    follow_up: crate::adapter::ClaimFollowUp::NeedsClientSignIn,
                    reward_summary: "ERR_DOUBAOWORK_CLAIM_NEEDS_CLIENT|710010702".into(),
                    reward: Some(crate::adapter::ClaimReward {
                        kind: crate::adapter::RewardKind::NeedsClientConfirm,
                        amount: None,
                        unit: None,
                        raw: "ERR_DOUBAOWORK_CLAIM_NEEDS_CLIENT|710010702".to_string(),
                    }),
                    updated_quota: None,
                })
            }
            Err(err) => Err(err),
        }
    }

    /// 豆包工作 Cookie 轻量保活与 `Set-Cookie` 续期回写：
    /// 定期触达 `/passport/account/info/v2/` 维持服务端滑动会话，并把响应 `Set-Cookie`
    /// 中续期/轮换的 Cookie 合并回本地凭据；缺少在线 Cookie（纯本地切号快照）时静默跳过。
    async fn refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let cookie = match Self::extract_cookie(cred) {
            Ok(c) => c,
            Err(_) => return Ok(None),
        };
        let query_path = format!("/passport/account/info/v2/?aid={AID}&account_sdk_source=web");
        let (body, set_cookies) = match self
            .get_with_cookie_and_set_cookies(
                &self.web_base,
                &query_path,
                &cookie,
                "ERR_DOUBAOWORK_CTX_KEEPALIVE",
            )
            .await
        {
            Ok(pair) => pair,
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                ..
            }) => {
                self.get_with_cookie_and_set_cookies(
                    &self.accounts_base,
                    &query_path,
                    &cookie,
                    "ERR_DOUBAOWORK_CTX_KEEPALIVE",
                )
                .await?
            }
            Err(err) => return Err(err),
        };

        let message = body
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_ascii_lowercase);
        let data = body.get("data").unwrap_or(&Value::Null);
        let passport_err = data.get("error_code").and_then(int_field).unwrap_or(0);
        if message.as_deref() == Some("error") || passport_err != 0 {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                message: "ERR_DOUBAOWORK_COOKIE_EXPIRED".into(),
            });
        }

        let screen_name = data
            .get("screen_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let merged_cookie = merge_set_cookies(&cookie, &set_cookies);
        let name_changed = screen_name
            .as_ref()
            .is_some_and(|n| cred.display_name.as_deref() != Some(n.as_str()));
        if merged_cookie.is_none() && !name_changed {
            return Ok(None);
        }

        let mut updated = cred.clone();
        if let Some(n) = screen_name {
            updated.display_name = Some(n);
        }
        if let Some(merged_cookie) = merged_cookie {
            match &mut updated.payload {
                CredentialPayload::Token { access_token, .. } => {
                    *access_token = merged_cookie;
                }
                CredentialPayload::LocalSnapshot { files } => {
                    files.insert(
                        SNAPSHOT_TOKEN_FILE.to_string(),
                        BASE64.encode(merged_cookie.as_bytes()),
                    );
                }
                CredentialPayload::Cookies { cookies, .. } => {
                    cookies.clear();
                    for pair in merged_cookie.split(';') {
                        if let Some((k, v)) = pair.split_once('=') {
                            let key = k.trim();
                            if !key.is_empty() {
                                cookies.insert(key.to_string(), v.trim().to_string());
                            }
                        }
                    }
                }
            }
        }
        Ok(Some(updated))
    }

    async fn fetch_account_profile(
        &self,
        cred: &CredentialEnvelope,
    ) -> Option<(Option<String>, Option<String>)> {
        let cookie = Self::extract_cookie(cred).ok()?;
        let query_path = format!("/passport/account/info/v2/?aid={AID}&account_sdk_source=web");
        let (body, _) = match self
            .get_with_cookie_and_set_cookies(
                &self.web_base,
                &query_path,
                &cookie,
                "ERR_DOUBAOWORK_CTX_ACCOUNT_PROFILE",
            )
            .await
        {
            Ok(pair) => pair,
            Err(AdapterError::Unified {
                code: UnifiedErrorCode::NetworkError,
                ..
            }) => self
                .get_with_cookie_and_set_cookies(
                    &self.accounts_base,
                    &query_path,
                    &cookie,
                    "ERR_DOUBAOWORK_CTX_ACCOUNT_PROFILE",
                )
                .await
                .ok()?,
            Err(_) => return None,
        };
        let message = body
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::to_ascii_lowercase);
        let data = body.get("data").unwrap_or(&Value::Null);
        let passport_err = data.get("error_code").and_then(int_field).unwrap_or(0);
        if message.as_deref() == Some("error") || passport_err != 0 {
            return None;
        }
        let screen_name = data
            .get("screen_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)?;
        Some((Some(screen_name), None))
    }

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError> {
        let CredentialPayload::LocalSnapshot { files } = &cred.payload else {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::UnsupportedCapability,
                message: "ERR_DOUBAOWORK_MISSING_DESKTOP_SNAPSHOT".into(),
            });
        };

        let zip_b64 = files
            .get(SNAPSHOT_ZIP_KEY)
            .ok_or_else(|| AdapterError::Unified {
                code: UnifiedErrorCode::UnsupportedCapability,
                message: "ERR_DOUBAOWORK_MISSING_DESKTOP_SNAPSHOT".into(),
            })?;
        let zip_bytes = BASE64.decode(zip_b64).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InvalidCredential,
            message: format!("ERR_DOUBAOWORK_SNAPSHOT_DECODE_FAILED|{e}"),
        })?;
        if zip_bytes.len() > MAX_SNAPSHOT_ZIP_BYTES {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_DOUBAOWORK_SNAPSHOT_SIZE_LIMIT".into(),
            });
        }

        let mut archive =
            ZipArchive::new(Cursor::new(zip_bytes)).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_DOUBAOWORK_SNAPSHOT_FORMAT_INVALID|{e}"),
            })?;
        if archive.len() > MAX_SNAPSHOT_ENTRIES {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: "ERR_DOUBAOWORK_SNAPSHOT_TOO_MANY_ENTRIES_WRITE".into(),
            });
        }

        // 快照属于哪个 profile：老快照没有这个文件，按 Default 处理
        let profile = files
            .get(SNAPSHOT_PROFILE_FILE)
            .and_then(|b64| BASE64.decode(b64).ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .map(|name| name.trim().to_string())
            .filter(|name| Self::is_profile_dir_name(name))
            .unwrap_or_else(|| DEFAULT_PROFILE_NAME.to_string());
        let prefs_rel = format!("{profile}/Preferences");

        // 第一遍：只校验路径合法性与总解压体积上限，不把全部文件读入内存
        let mut declared_total: u64 = 0;
        let mut has_prefs = false;
        for idx in 0..archive.len() {
            let entry = archive.by_index(idx).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_DOUBAOWORK_SNAPSHOT_ENTRY_READ_FAILED|{e}"),
            })?;
            if entry.is_dir() || entry.is_symlink() {
                continue;
            }
            let Some(enclosed) = entry.enclosed_name() else {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_DOUBAOWORK_SNAPSHOT_INVALID_PATH".into(),
                });
            };
            let rel_str = enclosed.to_string_lossy().replace('\\', "/");
            if !is_allowed_snapshot_rel_path(&rel_str) {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: format!("ERR_DOUBAOWORK_SNAPSHOT_RESTRICTED_PATH|{rel_str}"),
                });
            }
            if rel_str == prefs_rel {
                has_prefs = true;
            }
            declared_total = declared_total.saturating_add(entry.size());
            if declared_total > MAX_SNAPSHOT_UNCOMPRESSED_BYTES {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_DOUBAOWORK_SNAPSHOT_UNCOMPRESSED_LIMIT".into(),
                });
            }
        }

        if !has_prefs {
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_DOUBAOWORK_SNAPSHOT_MISSING_PREFERENCES|{prefs_rel}"),
            });
        }

        let profile_root = Self::resolve_profile_root(host)?;
        // 清理目标 profile 遗留的 LevelDB 段与 SQLite WAL 附属日志，避免跨号混用崩溃
        Self::clean_session_ephemeral_files(&profile_root, &profile)?;

        // 第二遍：逐条目流式解压并原子落盘，避免整包解压驻留内存
        let mut total_bytes: u64 = 0;
        for idx in 0..archive.len() {
            let mut entry = archive.by_index(idx).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                message: format!("ERR_DOUBAOWORK_SNAPSHOT_ENTRY_READ_FAILED|{e}"),
            })?;
            if entry.is_dir() || entry.is_symlink() {
                continue;
            }
            let Some(enclosed) = entry.enclosed_name() else {
                continue;
            };
            let rel_str = enclosed.to_string_lossy().replace('\\', "/");
            let remaining_cap = MAX_SNAPSHOT_UNCOMPRESSED_BYTES.saturating_sub(total_bytes);
            let mut limited = entry.by_ref().take(remaining_cap.saturating_add(1));
            let written = crate::adapter::write_private_file_atomic_from_reader(
                &profile_root.join(&rel_str),
                &mut limited,
            )?;
            total_bytes = total_bytes.saturating_add(written);
            if total_bytes > MAX_SNAPSHOT_UNCOMPRESSED_BYTES {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InvalidCredential,
                    message: "ERR_DOUBAOWORK_SNAPSHOT_UNCOMPRESSED_LIMIT".into(),
                });
            }
        }

        // 关键一步：把客户端的「当前 profile」指向这份快照，
        // 否则重启后它仍然打开原来那个账号。
        Self::set_active_profile(&profile_root, &profile)?;
        Ok(())
    }

    async fn backup_session(&self, host: &dyn PlatformHost) -> Result<SessionBackup, AdapterError> {
        let profile_root = Self::resolve_profile_root(host)?;
        // 回滚必须能复原「切号前那个账号」：多 profile 客户端里它可能在别的目录，
        // 因此这里备份所有 profile 的会话文件 + Local State（记录 last_used）。
        let mut rels: Vec<String> = vec!["Local State".to_string()];
        let mut profiles = Self::list_profile_names(&profile_root);
        if profiles.is_empty() {
            profiles.push(Self::active_profile_name(&profile_root));
        }
        for profile in &profiles {
            rels.extend(Self::collect_session_relative_paths(&profile_root, profile));
            for base in [
                format!("{profile}/Preferences"),
                format!("{profile}/Cookies"),
                format!("{profile}/Network/Cookies"),
                "sdk_storage/common.db".to_string(),
            ]
            .into_iter()
            .chain(fixed_sidecars(profile))
            {
                rels.push(base);
            }
        }
        rels.sort();
        rels.dedup();
        let paths: Vec<PathBuf> = rels.into_iter().map(|r| profile_root.join(r)).collect();
        crate::adapter::backup_files(&paths)
    }

    async fn restore_session(
        &self,
        host: &dyn PlatformHost,
        backup: &SessionBackup,
    ) -> Result<(), AdapterError> {
        let profile_root = Self::resolve_profile_root(host)?;
        // 只清理「备份里确实存在」的 profile：备份之后新建的 profile 不归本次切号管，
        // 清它的 WAL/LevelDB 会让那个账号白白重新加载本地缓存。
        let mut profiles: Vec<String> = backup
            .backed_up_paths()
            .filter_map(|path| {
                path.strip_prefix(&profile_root)
                    .ok()
                    .and_then(|rel| rel.components().next())
                    .map(|c| c.as_os_str().to_string_lossy().to_string())
                    .filter(|name| Self::is_profile_dir_name(name))
            })
            .collect();
        profiles.sort();
        profiles.dedup();
        if profiles.is_empty() {
            profiles = Self::list_profile_names(&profile_root);
            if profiles.is_empty() {
                profiles.push(Self::active_profile_name(&profile_root));
            }
        }
        for profile in &profiles {
            Self::clean_session_ephemeral_files(&profile_root, profile)?;
        }
        crate::adapter::restore_files(backup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{KeyExpectation, ScopedPlatformHost};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// 有状态的 `v3/detail` 响应器：前 `pending_before` 次返回「未签」，
    /// 之后返回「已签」。用于真实模拟平台异步落账，避免多个同路径 mock 匹配顺序不确定。
    struct CheckinStateResponder {
        calls: std::sync::atomic::AtomicUsize,
        pending_before: usize,
        days: i64,
    }

    impl CheckinStateResponder {
        fn new(pending_before: usize, days: i64) -> Self {
            Self {
                calls: std::sync::atomic::AtomicUsize::new(0),
                pending_before,
                days,
            }
        }
    }

    impl wiremock::Respond for CheckinStateResponder {
        fn respond(&self, _request: &wiremock::Request) -> ResponseTemplate {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let checked = n >= self.pending_before;
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "campaign_code": "pc_incentive_task_mvp_v3",
                    "tasks": [{
                        "campaign_code": "daily_signin",
                        "campaign_group_code": "pc_incentive_task_mvp_v3",
                        "task_status": if checked { 3 } else { 1 },
                        "reward_mode": 2,
                        "daily_checkin": {
                            "checked_in_today": checked,
                            "continuous_days": if checked { self.days } else { 0 },
                            "total_days": if checked { self.days } else { 0 },
                            "reward": { "reward_amount": 400, "reward_type": "quota_grant" }
                        }
                    }]
                }
            }))
        }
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

    fn seed_doubao_profile(dir: &Path, uid: &str, name: &str, ldb_file: &str, cookie_bytes: &[u8]) {
        std::fs::create_dir_all(dir.join("Default/Local Storage/leveldb")).unwrap();
        std::fs::create_dir_all(dir.join("Default/saman_shell_persistent_storage_v1")).unwrap();
        std::fs::create_dir_all(dir.join("aha/users/u_hash")).unwrap();
        std::fs::create_dir_all(dir.join("sdk_storage/u_hash")).unwrap();
        // Should be ignored (140MB sandbox / cache)
        std::fs::create_dir_all(dir.join("Default/sandbox_envs_dir")).unwrap();
        std::fs::write(dir.join("Default/sandbox_envs_dir/big.bin"), b"ignored").unwrap();

        let prefs = serde_json::json!({
            "saman": {
                "last_user": {
                    "user_id": uid,
                    "sec_user_id": format!("sec_{uid}"),
                    "name": name
                }
            }
        });
        std::fs::write(dir.join("Default/Preferences"), prefs.to_string()).unwrap();
        std::fs::write(dir.join("Default/Cookies"), cookie_bytes).unwrap();
        std::fs::write(
            dir.join("Default/Local Storage/leveldb").join(ldb_file),
            b"ldb-data",
        )
        .unwrap();
        std::fs::write(
            dir.join("Default/saman_shell_persistent_storage_v1/000003.log"),
            b"saman-ldb",
        )
        .unwrap();
        std::fs::write(dir.join("aha/users/u_hash/Preferences"), b"{}").unwrap();
        std::fs::write(dir.join("sdk_storage/common.db"), b"sqlite-common").unwrap();
        std::fs::write(
            dir.join("sdk_storage/u_hash/cookie_store.db"),
            b"sqlite-cookie",
        )
        .unwrap();
        std::fs::write(
            dir.join("sdk_storage/u_hash/cookie_store.db-wal"),
            b"sqlite-wal",
        )
        .unwrap();
    }

    #[test]
    fn cookie_normalization_handles_raw_json_curl_and_blocks_injection() {
        assert_eq!(
            normalize_cookie_header("Cookie: sessionid=abc123; odin_tt=xyz; foo=bar").unwrap(),
            "sessionid=abc123; odin_tt=xyz; foo=bar"
        );

        let from_json =
            normalize_cookie_header(r#"{"sessionid_ss":"ss-val","passport_csrf_token":"tok"}"#)
                .unwrap();
        assert!(from_json.contains("sessionid_ss=ss-val"));

        let from_curl = normalize_cookie_header(
            "curl 'https://www.doubao.com/' -H 'Accept: application/json' -H 'Cookie: sid_tt=t123; foo=1'",
        )
        .unwrap();
        assert_eq!(from_curl, "sid_tt=t123; foo=1");

        // 辅助 Cookie 含非 ASCII 字节时自动剔除，关键会话键含非 ASCII 时直接拒绝
        let skipped_non_ascii =
            normalize_cookie_header("sessionid=abc123; cn_tip=中文提示; odin_tt=ok").unwrap();
        assert_eq!(skipped_non_ascii, "sessionid=abc123; odin_tt=ok");
        assert!(normalize_cookie_header("sessionid=中文会话").is_err());

        assert!(normalize_cookie_header("foo=bar; baz=1").is_err());
        assert!(normalize_cookie_header("sessionid=abc\r\nEvil: 1").is_err());
    }

    /// 多账号：客户端用 Chromium 多 profile 存两个账号，当前账号由
    /// `Local State.profile.last_used` 指定。只看 `Default` 会把第二个账号
    /// 误判成第一个（实测就是这样「关联时报登录的是另一个账号」）。
    #[tokio::test]
    async fn multi_profile_client_reports_and_snapshots_active_account() {
        let root = std::env::temp_dir().join(format!("qwitch_doubao_multi_{}", Uuid::new_v4()));
        let write_prefs = |dir: &Path, uid: &str, name: &str| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(
                dir.join("Preferences"),
                serde_json::json!({
                    "saman": { "last_user": { "user_id": uid, "name": name } }
                })
                .to_string(),
            )
            .unwrap();
        };
        // DummyHost 的 client_config_dir = root/<tool_id>
        let base = root.join("doubaowork");
        write_prefs(&base.join("Default"), "111111111111", "账号A");
        write_prefs(&base.join("Profile 2"), "222222222222", "账号B");
        // 客户端切到第二个账号
        std::fs::write(
            base.join("Local State"),
            serde_json::json!({
                "profile": {
                    "last_used": "Profile 2",
                    "info_cache": { "Default": {}, "Profile 2": {} }
                }
            })
            .to_string(),
        )
        .unwrap();

        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let adapter = DoubaoWorkAdapter::with_host(Arc::clone(&host));

        assert_eq!(
            adapter.detect_local_active_uid(host.as_ref()).as_deref(),
            Some("222222222222"),
            "必须跟随 Local State.profile.last_used，而不是固定 Default"
        );

        // 导入要带上 profile 归属，切号时才能写回正确的目录 + 更新 last_used
        let env = adapter
            .import_from_local(host.as_ref())
            .await
            .expect("import");
        assert_eq!(env.uid, "222222222222");
        let files = match &env.payload {
            CredentialPayload::LocalSnapshot { files } => files.clone(),
            other => panic!("unexpected payload {other:?}"),
        };
        let profile_b64 = files
            .get(SNAPSHOT_PROFILE_FILE)
            .expect("missing profile marker");
        let profile = String::from_utf8(BASE64.decode(profile_b64).unwrap()).unwrap();
        assert_eq!(profile, "Profile 2");

        // 切号写回后 last_used 必须指向快照所属 profile
        std::fs::write(
            base.join("Local State"),
            serde_json::json!({ "profile": { "last_used": "Default" } }).to_string(),
        )
        .unwrap();
        adapter
            .apply_session(host.as_ref(), &env)
            .await
            .expect("apply");
        let state: Value =
            serde_json::from_slice(&std::fs::read(base.join("Local State")).unwrap()).unwrap();
        assert_eq!(
            state.pointer("/profile/last_used").and_then(|v| v.as_str()),
            Some("Profile 2")
        );
        // 其它机器级字段必须原样保留
        assert_eq!(
            adapter.detect_local_active_uid(host.as_ref()).as_deref(),
            Some("222222222222")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 客户端登出后会把 `user_id` / `sec_user_id` 写成空串，不能当成「有登录记录」。
    #[test]
    fn read_last_user_treats_empty_uid_as_logged_out() {
        let root = std::env::temp_dir().join(format!("qwitch_doubao_empty_{}", Uuid::new_v4()));
        // DummyHost 的 client_config_dir = root/<tool_id>，profile 要放在这一层
        let profile = root.join("doubaowork");
        std::fs::create_dir_all(profile.join("Default")).unwrap();
        std::fs::write(
            profile.join("Default/Preferences"),
            serde_json::json!({
                "saman": { "last_user": { "user_id": "", "sec_user_id": "", "name": "" } }
            })
            .to_string(),
        )
        .unwrap();
        assert!(DoubaoWorkAdapter::read_last_user(&profile).is_none());

        // 明确登出：校准任务据此清掉「本机使用中」
        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let adapter = DoubaoWorkAdapter::with_host(Arc::clone(&host));
        assert_eq!(adapter.detect_local_logged_out(host.as_ref()), Some(true));
        let _ = std::fs::remove_dir_all(&root);

        // 没有 Preferences（未安装/未启动）→ 无法判断，保持「绝不误清」
        let empty = std::env::temp_dir().join(format!("qwitch_doubao_nopref_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&empty).unwrap();
        let host2: Arc<dyn PlatformHost> = Arc::new(DummyHost {
            root: empty.clone(),
        });
        let adapter2 = DoubaoWorkAdapter::with_host(Arc::clone(&host2));
        assert_eq!(adapter2.detect_local_logged_out(host2.as_ref()), None);
        let _ = std::fs::remove_dir_all(&empty);
    }

    /// 客户端 Cookie 是 `v10` 信封 + 32 字节 `SHA256(host_key)` 前缀，读取时必须剥掉。
    #[test]
    fn decrypt_client_cookie_strips_host_digest_and_rejects_app_bound() {
        let host = ".doubao.com";
        let value = "sessionid-value";
        let mut plain = Vec::new();
        plain.extend_from_slice(Sha256::digest(host.as_bytes()).as_slice());
        plain.extend_from_slice(value.as_bytes());
        let encrypted =
            crate::adapter::safe_storage::encrypt_safe_storage(&plain, "pw", "test").unwrap();
        assert_eq!(
            DoubaoWorkAdapter::decrypt_client_cookie(host, &encrypted, "pw").as_deref(),
            Some(value)
        );
        // App-Bound（v20）无法在本进程解密，必须显式跳过而不是当作明文
        assert!(DoubaoWorkAdapter::decrypt_client_cookie(host, b"v20abcdef", "pw").is_none());
        // 口令不匹配：返回 None，不 panic
        assert!(DoubaoWorkAdapter::decrypt_client_cookie(host, &encrypted, "wrong").is_none());
    }

    #[test]
    fn read_last_user_prefers_user_id_str_and_zero_total_falls_back_to_percent() {
        let root = std::env::temp_dir().join(format!("qwitch_doubao_uidstr_{}", Uuid::new_v4()));
        std::fs::create_dir_all(root.join("Default")).unwrap();
        std::fs::write(
            root.join("Default/Preferences"),
            serde_json::json!({
                "saman": {
                    "last_user": {
                        "user_id_str": "9007199254740993123",
                        "user_id": 9007199254740992000u64,
                        "sec_user_id": "sec_fallback",
                        "name": "测试用户"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let (uid, name) = DoubaoWorkAdapter::read_last_user(&root.join("Default")).unwrap();
        assert_eq!(uid, "9007199254740993123");
        assert_eq!(name.as_deref(), Some("测试用户"));
        let _ = std::fs::remove_dir_all(&root);

        let mut buckets = Vec::new();
        let section = serde_json::json!({
            "usage_exhausted": false,
            "window_limit_groups": [{
                "feature_group_name": "兜底组",
                "window_limits": [{
                    "window_type": 2,
                    "used_amount": 0,
                    "total_amount": 0,
                    "used_percent": 35
                }]
            }]
        });
        append_section_buckets(Some(&section), "enterprise", &mut buckets);
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].unit, "%");
        assert_eq!(buckets[0].remaining, 65.0);
    }

    /// 线上真实响应：`total_amount` / `used_amount` 是带千分位的**字符串**。
    /// 旧实现 `str::parse::<f64>()` 失败后掉进「百分比兜底」，把 2,323 额度报成 100%。
    #[test]
    fn protocol_fixture_doubao_quota_matches_golden() {
        use crate::protocol_fixtures::{assert_protocol_golden, pretty_json, read_protocol_json};

        let data = read_protocol_json("quota/upstream/doubaowork.json");
        let (plan_name, buckets) = DoubaoWorkAdapter::parse_quota_summary(&data);
        let value = serde_json::json!({
            "plan_name": plan_name,
            "buckets": serde_json::to_value(&buckets).expect("serialize buckets"),
        });
        assert_protocol_golden("quota/doubaowork.golden.json", &pretty_json(&value));
    }

    #[test]
    fn parse_quota_summary_reads_thousand_separated_amount_strings() {
        let data = serde_json::json!({
            "quota_remaining_amount": "2,323",
            "quota_blance_usage": [
                { "category": 1, "title": "套餐", "total_amount": "2,142", "used_amount": "19" },
                { "category": 3, "title": "赠送", "total_amount": "200", "used_amount": "0" }
            ],
            "current_subscription": {
                "display": { "product_name": "个人订阅", "short_name": "免费体验" },
                "sku_key": "doubao_personal_exp_work",
                "status": 3,
                "is_gift": true
            },
            "member_info": { "hasActiveSubscription": false },
            "window_limit_section": {
                "window_limit_groups": [{
                    "feature_group_name": "monthly_quota",
                    "window_limits": [{
                        "window_type": 4,
                        "total_amount": "2,142",
                        "used_amount": "19",
                        "used_percent": 0,
                        "less_than_one_percent": true,
                        "end_time": 1797869570235i64
                    }]
                }]
            },
            "incentive_quota_section": {
                "window_limit_groups": [{
                    "feature_group_name": "活动赠送额度",
                    "window_limits": [{
                        "window_type": 3,
                        "total_amount": "200",
                        "used_amount": "0",
                        "end_time": 1798263517817i64
                    }]
                }]
            }
        });

        let (plan_name, buckets) = DoubaoWorkAdapter::parse_quota_summary(&data);
        // 服务端展示名优先，不能被 status=3 误判成「专业版」
        assert_eq!(plan_name, "免费体验");
        assert_eq!(buckets.len(), 2);

        // 主桶必须是绝对额度，不能是 % 兜底
        assert_eq!(buckets[0].unit, "Credits");
        assert_eq!(buckets[0].total, 2142.0);
        assert_eq!(buckets[0].used, 19.0);
        assert_eq!(buckets[0].remaining, 2123.0);
        assert!(buckets[0].reset_at.is_some());

        assert_eq!(buckets[1].total, 200.0);
        assert_eq!(buckets[1].remaining, 200.0);
    }

    /// 只有赠送额度、两个 window section 全空时，用 `quota_blance_usage` 兜底拆桶，
    /// 而不是吐出一个 total=100 的假百分比桶。
    #[test]
    fn parse_quota_summary_falls_back_to_balance_usage_when_sections_absent() {
        let data = serde_json::json!({
            "quota_remaining_amount": "400",
            "quota_blance_usage": [
                { "category": 3, "title": "赠送", "total_amount": "400", "used_amount": "0" }
            ],
            "current_subscription": { "display": { "short_name": "免费体验" } },
            "member_info": {},
            "window_limit_section": {},
            "incentive_quota_section": {}
        });

        let (plan_name, buckets) = DoubaoWorkAdapter::parse_quota_summary(&data);
        assert_eq!(plan_name, "免费体验");
        assert_eq!(buckets.len(), 1);
        assert_eq!(buckets[0].key, "balance_usage_0");
        assert_eq!(buckets[0].label, "赠送");
        assert_eq!(buckets[0].unit, "Credits");
        assert_eq!(buckets[0].total, 400.0);
        assert_eq!(buckets[0].remaining, 400.0);
    }

    /// 窗口段只回百分比时，顶层 `quota_blance_usage` 的绝对额度必须能补进来，
    /// 否则 UI 会把「剩余 100%」当成真实水位（实测套餐开通瞬间就是这种响应）。
    #[test]
    fn parse_quota_summary_merges_balance_usage_when_window_is_percent_only() {
        let data = serde_json::json!({
            "quota_blance_usage": [
                { "category": 1, "title": "套餐", "total_amount": "2,142", "used_amount": "19" }
            ],
            "window_limit_section": {
                "usage_exhausted": false,
                "window_limit_groups": [{
                    "feature_group_name": "",
                    "window_limits": [{
                        "window_type": 4,
                        "used_percent": 0,
                        "less_than_one_percent": true,
                        "end_time": 1797869570235i64
                    }]
                }]
            },
            "incentive_quota_section": {},
            "current_subscription": { "display": { "short_name": "免费体验" } },
            "member_info": {}
        });

        let (_, buckets) = DoubaoWorkAdapter::parse_quota_summary(&data);
        let absolute = buckets
            .iter()
            .find(|b| b.unit == "Credits")
            .expect("必须补出绝对额度桶");
        assert_eq!(absolute.total, 2142.0);
        assert_eq!(absolute.remaining, 2123.0);
        assert!(absolute.has_total);
        // 绝对额度桶要占主读数位；百分比桶降级为附注且不参与进度条
        assert_eq!(buckets[0].unit, "Credits");
        let percent = buckets
            .iter()
            .find(|b| b.unit == "%")
            .expect("百分比桶保留");
        assert!(!percent.has_total);
    }

    #[test]
    fn opt_amount_field_handles_thousand_separators_and_junk() {
        assert_eq!(
            super::opt_amount_field(Some(&serde_json::json!("2,142"))),
            Some(2142.0)
        );
        assert_eq!(
            super::opt_amount_field(Some(&serde_json::json!("1,234.50"))),
            Some(1234.5)
        );
        assert_eq!(
            super::opt_amount_field(Some(&serde_json::json!("2，142"))),
            Some(2142.0)
        );
        assert_eq!(
            super::opt_amount_field(Some(&serde_json::json!(300))),
            Some(300.0)
        );
        assert_eq!(super::opt_amount_field(Some(&serde_json::json!(""))), None);
        assert_eq!(super::opt_amount_field(Some(&serde_json::json!("—"))), None);
        assert_eq!(super::opt_amount_field(None), None);
    }

    #[tokio::test]
    async fn scoped_zip_snapshot_detect_import_apply_and_restore_roundtrip() {
        let root = std::env::temp_dir().join(format!("qwitch_doubao_zip_{}", Uuid::new_v4()));
        let profile_dir = root.join("doubaowork");
        seed_doubao_profile(
            &profile_dir,
            "111222",
            "豆包一号",
            "000005.ldb",
            b"cookies-a",
        );

        // Prepare second account snapshot in another temp profile (with Account B distinct leveldb + cookie_store wal)
        let profile_b = root.join("profile_b");
        seed_doubao_profile(&profile_b, "333444", "豆包二号", "000009.ldb", b"cookies-b");
        std::fs::create_dir_all(profile_b.join("sdk_storage/u_b_only")).unwrap();
        std::fs::write(
            profile_b.join("sdk_storage/u_b_only/cookie_store.db-wal"),
            b"wal-b",
        )
        .unwrap();

        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let host_b = ScopedPlatformHost::new(Arc::clone(&host), "doubaowork", profile_b.clone());

        let adapter = DoubaoWorkAdapter::new();
        assert_eq!(
            adapter.detect_local_active_uid(host.as_ref()).as_deref(),
            Some("111222")
        );

        let env_a = adapter
            .import_from_local(host.as_ref())
            .await
            .expect("import a");
        assert_eq!(env_a.capability_flags(), (true, false));

        let env_b = adapter.import_from_local(&host_b).await.expect("import b");
        assert_eq!(env_b.uid, "333444");

        let backup = adapter
            .backup_session(host.as_ref())
            .await
            .expect("backup a");
        adapter
            .apply_session(host.as_ref(), &env_b)
            .await
            .expect("apply b");

        assert_eq!(
            adapter.detect_local_active_uid(host.as_ref()).as_deref(),
            Some("333444")
        );
        assert_eq!(
            std::fs::read(profile_dir.join("Default/Cookies")).unwrap(),
            b"cookies-b"
        );
        assert!(
            !profile_dir
                .join("Default/Local Storage/leveldb/000005.ldb")
                .exists(),
            "旧账号 LevelDB 段应在写入前清理"
        );
        assert!(profile_dir
            .join("Default/Local Storage/leveldb/000009.ldb")
            .is_file());
        // sandbox_envs_dir must stay untouched & excluded from snapshot
        assert!(profile_dir
            .join("Default/sandbox_envs_dir/big.bin")
            .is_file());

        // 恢复原会话 A
        adapter
            .restore_session(host.as_ref(), &backup)
            .await
            .expect("restore a");
        assert_eq!(
            adapter.detect_local_active_uid(host.as_ref()).as_deref(),
            Some("111222")
        );
        assert_eq!(
            std::fs::read(profile_dir.join("Default/Cookies")).unwrap(),
            b"cookies-a"
        );
        assert!(
            !profile_dir
                .join("Default/Local Storage/leveldb/000009.ldb")
                .exists(),
            "回滚时必须清除 B 账号留下的 LevelDB 段"
        );
        assert!(
            !profile_dir
                .join("sdk_storage/u_b_only/cookie_store.db-wal")
                .exists(),
            "回滚时必须清除 B 账号留下的 WAL 附属文件"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn apply_session_rejects_zip_slip_path_traversal() {
        let root = std::env::temp_dir().join(format!("qwitch_doubao_evilzip_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let host = DummyHost { root: root.clone() };
        let mut cur = Cursor::new(Vec::new());
        {
            let mut w = ZipWriter::new(&mut cur);
            w.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"evil").unwrap();
            w.finish().unwrap();
        }
        let mut files = HashMap::new();
        files.insert(
            SNAPSHOT_ZIP_KEY.to_string(),
            BASE64.encode(cur.into_inner()),
        );
        let env = CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid: "999".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::LocalSnapshot { files },
        };
        let err = DoubaoWorkAdapter::new()
            .apply_session(&host, &env)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            AdapterError::Unified {
                code: UnifiedErrorCode::InvalidCredential,
                ..
            }
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn verify_cookie_inspect_quota_and_claim_daily_integration() {
        let server = MockServer::start().await;
        let adapter = DoubaoWorkAdapter::with_base_urls(server.uri(), server.uri());

        Mock::given(method("GET"))
            .and(path("/passport/account/info/v2/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "message": "success",
                "data": {
                    "user_id_str": "778899",
                    "screen_name": "豆包打工人",
                    "email": "worker@example.com"
                }
            })))
            .mount(&server)
            .await;

        let cred = adapter
            .verify_cookie_with_base("sessionid=real-session; odin_tt=abc")
            .await
            .expect("verify cookie");
        assert_eq!(cred.tool_id, "doubaowork");
        assert_eq!(cred.uid, "778899");
        assert_eq!(cred.display_name.as_deref(), Some("豆包打工人"));

        Mock::given(method("POST"))
            .and(path("/alice/commerce/sale/subscription/quota/summary/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "member_info": { "status": 3, "member_type": 0 },
                    "incentive_quota_section": {
                        "window_limit_groups": [{
                            "feature_group_name": "日常签到激励",
                            "window_limits": [{
                                "window_type": 3,
                                "used_amount": "120",
                                "total_amount": "1000",
                                "used_percent": 12
                            }]
                        }]
                    },
                    "window_limit_section": {
                        "window_limit_groups": [{
                            "feature_group_name": "豆包工作会员",
                            "window_limits": [{
                                "window_type": 1,
                                "used_percent": 25,
                                "end_time": 1795400000
                            }]
                        }]
                    }
                }
            })))
            .mount(&server)
            .await;

        // v3 detail 是签到状态的权威源。前 2 次（inspect_quota + claim 前置复核）未签，
        // 领取后回查（第 3 次起）已签，由有状态 responder 模拟平台异步落账。
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/v3/detail/"))
            .respond_with(CheckinStateResponder::new(2, 5))
            .mount(&server)
            .await;

        let quota = adapter.inspect_quota(&cred).await.expect("inspect quota");
        assert_eq!(quota.plan_name.as_deref(), Some("ERR_PLAN_PRO"));
        assert_eq!(quota.claim_status, ClaimStatus::Available);
        assert_eq!(quota.buckets.len(), 2);
        assert_eq!(quota.buckets[0].remaining, 880.0);
        assert_eq!(quota.buckets[1].unit, "%");

        // 未超限：无活动赠送套餐，走真实写接口 landing/checkin
        Mock::given(method("POST"))
            .and(path("/alice/commerce/sale/subscription/list/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "groups": [] }
            })))
            .mount(&server)
            .await;

        // 写接口内部会先读 landing 拿 scene
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/get"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "chosen_type": 3,
                    "landing_cards": [{
                        "card_code": "daily_signin",
                        "buttons": [{ "interaction_type": 2, "button_id": "checkin" }]
                    }]
                }
            })))
            .mount(&server)
            .await;

        // 官方客户端签到按钮走的写接口
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/checkin"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "checked_in": true, "continuous_days": 5 }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let claimed = adapter
            .claim_daily(&cred, Some(&quota))
            .await
            .expect("claim daily");
        assert!(claimed.claimed);
        assert!(claimed
            .reward_summary
            .contains("ERR_DOUBAOWORK_CLAIM_SUCCESS_STREAK"));
        assert_eq!(
            claimed.updated_quota.as_ref().map(|q| &q.claim_status),
            Some(&ClaimStatus::Claimed)
        );

        // 再领一次：v3 detail 已 checked_in -> 幂等跳过，不再打写接口
        let idem = adapter
            .claim_daily(&cred, None)
            .await
            .expect("already claimed");
        assert!(!idem.claimed);
        assert_eq!(
            idem.updated_quota.as_ref().map(|q| &q.claim_status),
            Some(&ClaimStatus::Claimed)
        );

        // Cards (chosen_type = 3) detection: requires interaction_type == 2 CheckIn button
        let cards_with_btn = DoubaoWorkAdapter::claim_status_from_landing(&serde_json::json!({
            "chosen_type": 3,
            "landing_cards": [{ "card_code": "daily_signin", "buttons": [{ "interaction_type": 2 }] }]
        }));
        assert_eq!(cards_with_btn, ClaimStatus::Available);

        let cards_without_btn = DoubaoWorkAdapter::claim_status_from_landing(&serde_json::json!({
            "chosen_type": 3,
            "landing_cards": [{ "card_code": "daily_signin", "buttons": [] }]
        }));
        assert_eq!(cards_without_btn, ClaimStatus::Unknown);
    }

    #[test]
    fn extract_landing_scene_ignores_campaign_code_and_reads_group_code() {
        let only_campaign_code = serde_json::json!({
            "chosen_type": 1,
            "extra_params": { "campaign_code": "sub_task_only" }
        });
        assert_eq!(
            DoubaoWorkAdapter::extract_landing_scene(&only_campaign_code),
            None
        );

        let top_group_code = serde_json::json!({
            "campaign_group_code": "pc_incentive_task_mvp_v3",
            "extra_params": { "campaign_code": "sub_task_only" }
        });
        assert_eq!(
            DoubaoWorkAdapter::extract_landing_scene(&top_group_code).as_deref(),
            Some("pc_incentive_task_mvp_v3")
        );

        let extra_group_code = serde_json::json!({
            "extra_params": {
                "campaign_code": "sub_task_only",
                "campaign_group_code": "extra_group_v1"
            }
        });
        assert_eq!(
            DoubaoWorkAdapter::extract_landing_scene(&extra_group_code).as_deref(),
            Some("extra_group_v1")
        );
    }

    #[test]
    fn daily_checkin_state_reads_authoritative_v3_field() {
        let v3 = serde_json::json!({
            "tasks": [
                { "campaign_code": "points_milestone_500", "task_status": 1 },
                {
                    "campaign_code": "daily_signin",
                    "task_status": 3,
                    "daily_checkin": { "checked_in_today": true, "continuous_days": 7 }
                }
            ]
        });
        assert_eq!(DoubaoWorkAdapter::daily_checkin_state(&v3), Some((true, 7)));

        let not_checked = serde_json::json!({
            "tasks": [{
                "campaign_code": "daily_signin",
                "daily_checkin": { "checked_in_today": false, "continuous_days": 0 }
            }]
        });
        assert_eq!(
            DoubaoWorkAdapter::daily_checkin_state(&not_checked),
            Some((false, 0))
        );

        // 无签到任务投放 -> None（区别于「没签」）
        let no_task = serde_json::json!({ "tasks": [{ "campaign_code": "points_milestone_500" }] });
        assert_eq!(DoubaoWorkAdapter::daily_checkin_state(&no_task), None);
    }

    #[test]
    fn daily_checkin_shape_separates_not_delivered_from_indeterminate() {
        use DailyCheckinShape::*;

        // 权威字段齐全
        let full = serde_json::json!({
            "tasks": [{
                "campaign_code": "daily_signin",
                "daily_checkin": { "checked_in_today": false, "continuous_days": 3 }
            }]
        });
        assert_eq!(
            DoubaoWorkAdapter::daily_checkin_shape(&full),
            State(false, 3)
        );

        // 任务列表非空且确实没有 daily_signin -> 未投放（终态）
        let other_tasks = serde_json::json!({
            "tasks": [{ "campaign_code": "points_milestone_500" }]
        });
        assert_eq!(
            DoubaoWorkAdapter::daily_checkin_shape(&other_tasks),
            NotDelivered
        );

        // 回归：任务列表非空且**含** daily_signin，但缺 daily_checkin —— 属结构不完整，
        // 过去只看 has_tasks 会误判成未投放（终态，UI 隐藏领取入口）。
        let signin_without_state = serde_json::json!({
            "tasks": [{ "campaign_code": "daily_signin", "task_status": 1 }]
        });
        assert_eq!(
            DoubaoWorkAdapter::daily_checkin_shape(&signin_without_state),
            Indeterminate
        );

        // 任务列表缺失 / 为空 -> 数据未就绪
        assert_eq!(
            DoubaoWorkAdapter::daily_checkin_shape(&serde_json::json!({})),
            Indeterminate
        );
        assert_eq!(
            DoubaoWorkAdapter::daily_checkin_shape(&serde_json::json!({ "tasks": [] })),
            Indeterminate
        );
    }

    /// 回归：v3 含 daily_signin 但缺 daily_checkin 时，`inspect_quota` 不能判成
    /// `Unsupported`（终态会隐藏领取入口），`claim_daily` 也不能直接回「暂不支持」
    /// 而跳过写接口。
    /// 回归：领取结果的「后续动作」必须结构化（`follow_up`），
    /// 不能靠 command / scheduler 去匹配 `reward_summary` 文案——
    /// 改一句提示就会静默失效。
    #[tokio::test]
    async fn claim_reports_follow_up_instead_of_relying_on_text() {
        use crate::adapter::ClaimFollowUp;

        let cred = CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid: "778899".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "sessionid=valid-cookie; odin_tt=xyz".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        };

        // 1) 任务列表非空但没有 daily_signin → NotDelivered（且不应打写接口）
        let server = MockServer::start().await;
        let adapter = DoubaoWorkAdapter::with_base_urls(server.uri(), server.uri());
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/v3/detail/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "tasks": [{ "campaign_code": "points_milestone_500" }] }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/checkin"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"code": 0})))
            .expect(0)
            .mount(&server)
            .await;

        let not_delivered = adapter.claim_daily(&cred, None).await.expect("claim");
        assert!(!not_delivered.claimed);
        assert_eq!(not_delivered.follow_up, ClaimFollowUp::NotDelivered);

        // 2) 写接口返回 710010702 → NeedsClientSignIn
        let server2 = MockServer::start().await;
        let adapter2 = DoubaoWorkAdapter::with_base_urls(server2.uri(), server2.uri());
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/v3/detail/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "tasks": [{
                        "campaign_code": "daily_signin",
                        "daily_checkin": { "checked_in_today": false, "continuous_days": 0 }
                    }]
                }
            })))
            .mount(&server2)
            .await;
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/get"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "chosen_type": 3,
                    "landing_cards": [{
                        "card_code": "daily_signin",
                        "buttons": [{ "interaction_type": 2, "button_id": "checkin" }]
                    }]
                }
            })))
            .mount(&server2)
            .await;
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/checkin"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "code": 710010702, "msg": "system error" })),
            )
            .mount(&server2)
            .await;

        let needs_client = adapter2.claim_daily(&cred, None).await.expect("claim");
        assert!(!needs_client.claimed);
        assert_eq!(needs_client.follow_up, ClaimFollowUp::NeedsClientSignIn);
        // 文案仍可读，但语义不再依赖它
        assert!(needs_client.reward_summary.contains("710010702"));
    }

    #[tokio::test]
    async fn incomplete_daily_checkin_keeps_claim_reachable() {
        let server = MockServer::start().await;
        let adapter = DoubaoWorkAdapter::with_base_urls(server.uri(), server.uri());
        let cred = CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid: "778899".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "sessionid=valid-cookie; odin_tt=xyz".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        };

        Mock::given(method("POST"))
            .and(path("/alice/commerce/sale/subscription/quota/summary/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "member_info": { "status": 3, "member_type": 0 } }
            })))
            .mount(&server)
            .await;

        // daily_signin 任务在，但 daily_checkin 字段缺失（服务端降级/结构不完整）
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/v3/detail/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "tasks": [{ "campaign_code": "daily_signin", "task_status": 1 }] }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/get"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "chosen_type": 3,
                    "landing_cards": [{
                        "card_code": "daily_signin",
                        "buttons": [{ "interaction_type": 2, "button_id": "checkin" }]
                    }]
                }
            })))
            .mount(&server)
            .await;

        // 关键断言 1：状态必须是「待核实」而不是「未投放」
        let quota = adapter.inspect_quota(&cred).await.expect("inspect");
        assert_eq!(
            quota.claim_status,
            ClaimStatus::Unknown,
            "daily_signin 存在但缺 daily_checkin 时不能判为未投放"
        );

        // 关键断言 2：claim_daily 仍要打写接口（写接口才是发放与否的权威）
        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/checkin"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "checked_in": true, "continuous_days": 1 }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let claimed = adapter.claim_daily(&cred, None).await.expect("claim");
        assert!(claimed.claimed, "summary={}", claimed.reward_summary);
    }

    #[tokio::test]
    async fn claim_daily_attaches_local_state_device_id_and_client_runtime() {
        use wiremock::matchers::{header, query_param};

        let root = std::env::temp_dir().join(format!("qwitch_doubao_did_{}", Uuid::new_v4()));
        let profile_dir = root.join("doubaowork");
        std::fs::create_dir_all(profile_dir.join("Default")).unwrap();
        std::fs::write(
            profile_dir.join("Default/Preferences"),
            r#"{"saman":{"last_user":{"user_id":"778899"}}}"#,
        )
        .unwrap();
        std::fs::write(
            profile_dir.join("Local State"),
            serde_json::json!({
                "aha": {
                    "device": {
                        "device_id": "284592019582341",
                        "install_id": "4910283746192045"
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let server = MockServer::start().await;
        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let adapter = DoubaoWorkAdapter::with_base_urls_and_host(
            server.uri(),
            server.uri(),
            Arc::clone(&host),
        );
        let cred = CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid: "778899".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "sessionid=valid-cookie; odin_tt=xyz".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        };

        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/v3/detail/"))
            .and(header("agw-js-conv", "str"))
            .and(query_param("device_id", "284592019582341"))
            .and(query_param("iid", "4910283746192045"))
            .and(query_param("web_id", "284592019582341"))
            .and(query_param("tea_uuid", "284592019582341"))
            .and(query_param("runtime", "web"))
            .and(query_param("runtime_version", "3.46.7"))
            .respond_with(CheckinStateResponder::new(1, 1))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/alice/commerce/sale/subscription/list/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "groups": [] }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/get"))
            .and(header("agw-js-conv", "str"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "chosen_type": 3,
                    "landing_cards": [{
                        "card_code": "daily_signin",
                        "buttons": [{ "interaction_type": 2, "button_id": "checkin" }]
                    }]
                }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/checkin"))
            .and(header("agw-js-conv", "str"))
            .and(query_param("device_id", "284592019582341"))
            .and(query_param("iid", "4910283746192045"))
            .and(query_param("web_id", "284592019582341"))
            .and(query_param("tea_uuid", "284592019582341"))
            .and(query_param("runtime", "web"))
            .and(query_param("runtime_version", "3.46.7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "checked_in": true, "continuous_days": 1 }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let res = adapter
            .claim_daily(&cred, None)
            .await
            .expect("claim with client-aligned device params");
        assert!(res.claimed);

        let recorded = server.received_requests().await.unwrap();
        let checkin_req = recorded
            .iter()
            .find(|r| r.url.path() == "/alice/ug/campaign/landing/checkin")
            .expect("recorded checkin request");
        let web_tab_id = checkin_req
            .url
            .query_pairs()
            .find(|(k, _)| k == "web_tab_id")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_default();
        assert!(!web_tab_id.is_empty(), "应生成非空 web_tab_id");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn claim_daily_succeeds_without_matching_local_desktop_account() {
        use wiremock::matchers::header;

        let root = std::env::temp_dir().join(format!("qwitch_doubao_pure_{}", Uuid::new_v4()));
        let profile_dir = root.join("doubaowork");
        std::fs::create_dir_all(profile_dir.join("Default")).unwrap();
        // 本地桌面端登录的是另一个账号 "other_desktop_uid"
        std::fs::write(
            profile_dir.join("Default/Preferences"),
            r#"{"saman":{"last_user":{"user_id":"other_desktop_uid"}}}"#,
        )
        .unwrap();

        let server = MockServer::start().await;
        let host: Arc<dyn PlatformHost> = Arc::new(DummyHost { root: root.clone() });
        let adapter = DoubaoWorkAdapter::with_base_urls_and_host(
            server.uri(),
            server.uri(),
            Arc::clone(&host),
        );
        // 领取不再要求冷切：非桌面在登账号走快照 Cookie 的纯 HTTP 领取。
        assert!(!adapter.manifest().capabilities.claim_requires_client_switch);

        let cred = CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid: "non_desktop_uid".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "sessionid=snapshot-only-cookie; odin_tt=abc".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        };

        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/v3/detail/"))
            .and(header(
                "cookie",
                "sessionid=snapshot-only-cookie; odin_tt=abc",
            ))
            .respond_with(CheckinStateResponder::new(1, 1))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/alice/commerce/sale/subscription/list/"))
            .and(header(
                "cookie",
                "sessionid=snapshot-only-cookie; odin_tt=abc",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "groups": [] }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/get"))
            .and(header(
                "cookie",
                "sessionid=snapshot-only-cookie; odin_tt=abc",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": {
                    "chosen_type": 3,
                    "landing_cards": [{
                        "card_code": "daily_signin",
                        "buttons": [{ "interaction_type": 2, "button_id": "checkin" }]
                    }]
                }
            })))
            .mount(&server)
            .await;

        Mock::given(method("POST"))
            .and(path("/alice/ug/campaign/landing/checkin"))
            .and(header(
                "cookie",
                "sessionid=snapshot-only-cookie; odin_tt=abc",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": 0,
                "data": { "checked_in": true, "continuous_days": 3 }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let res = adapter
            .claim_daily(&cred, None)
            .await
            .expect("pure-HTTP claim should succeed without switching desktop client");
        assert!(res.claimed);
        assert!(res
            .reward_summary
            .contains("ERR_DOUBAOWORK_CLAIM_SUCCESS_STREAK"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_agw_code_maps_doubao_d_a9_auth_risk_and_rate_limit_codes() {
        for code in [710012001i64, 710012006, 710012020] {
            let err = DoubaoWorkAdapter::check_agw_code(
                &serde_json::json!({ "code": code, "msg": "auth" }),
                "测试",
                true,
            )
            .unwrap_err();
            assert!(matches!(
                err,
                AdapterError::Unified {
                    code: UnifiedErrorCode::AuthExpired,
                    ..
                }
            ));
        }

        let risk_err = DoubaoWorkAdapter::check_agw_code(
            &serde_json::json!({ "code": 710022002, "msg": "blocked" }),
            "测试",
            true,
        )
        .unwrap_err();
        assert!(matches!(
            risk_err,
            AdapterError::Unified {
                code: UnifiedErrorCode::RiskTriggered,
                ..
            }
        ));

        let rate_err = DoubaoWorkAdapter::check_agw_code(
            &serde_json::json!({ "code": 710012007, "msg": "wait" }),
            "测试",
            true,
        )
        .unwrap_err();
        assert!(matches!(
            rate_err,
            AdapterError::Unified {
                code: UnifiedErrorCode::RateLimited,
                ..
            }
        ));
    }

    #[test]
    fn merge_set_cookies_updates_adds_and_skips_unchanged() {
        let base = "sessionid=old_s; sid_tt=old_s; extra=keep";
        assert!(merge_set_cookies(base, &[]).is_none());
        assert!(merge_set_cookies(base, &["sessionid=old_s; Path=/; HttpOnly".into()]).is_none());

        // Max-Age=0 清退头不应误删现有有效会话
        assert!(merge_set_cookies(base, &["sessionid=; Max-Age=0; Path=/".into()]).is_none());

        let merged = merge_set_cookies(
            base,
            &[
                "sessionid=new_s; Path=/; HttpOnly".into(),
                "uid_tt=u123; Path=/; Secure".into(),
            ],
        )
        .expect("should merge rotated and new cookies");
        assert_eq!(
            merged,
            "sessionid=new_s; sid_tt=old_s; extra=keep; uid_tt=u123"
        );
    }

    #[tokio::test]
    async fn refresh_credential_merges_set_cookie_and_detects_expired() {
        let server = MockServer::start().await;
        let adapter = DoubaoWorkAdapter::with_base_urls(server.uri(), server.uri());
        let cred = CredentialEnvelope {
            tool_id: "doubaowork".to_string(),
            uid: "u_db_1".to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "sessionid=old_sid; sid_tt=old_sid".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        };

        // 1. 服务端下发 Set-Cookie 轮换 -> 返回更新后的 CredentialEnvelope
        Mock::given(method("GET"))
            .and(path("/passport/account/info/v2/"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("set-cookie", "sessionid=new_sid; Path=/; HttpOnly")
                    .set_body_json(serde_json::json!({
                        "message": "success",
                        "data": { "user_id_str": "u_db_1", "error_code": 0 }
                    })),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let updated = adapter
            .refresh_credential(&cred)
            .await
            .expect("keepalive ok")
            .expect("should return updated cookie");
        match &updated.payload {
            CredentialPayload::Token { access_token, .. } => {
                assert!(access_token.contains("sessionid=new_sid"));
                assert!(access_token.contains("sid_tt=old_sid"));
            }
            _ => panic!("expected Token"),
        }

        // 2. 无 Set-Cookie 变更 -> Ok(None)
        Mock::given(method("GET"))
            .and(path("/passport/account/info/v2/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "message": "success",
                "data": { "user_id_str": "u_db_1", "error_code": 0 }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert!(adapter
            .refresh_credential(&updated)
            .await
            .expect("keepalive ok")
            .is_none());

        // 3. error_code != 0 -> AuthExpired
        Mock::given(method("GET"))
            .and(path("/passport/account/info/v2/"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "message": "error",
                "data": { "error_code": 10008 }
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let err = adapter.refresh_credential(&updated).await.unwrap_err();
        assert!(matches!(
            err,
            AdapterError::Unified {
                code: UnifiedErrorCode::AuthExpired,
                ..
            }
        ));
    }

    #[test]
    fn cookie_prefix_helpers_handle_multibyte_utf8_without_panicking() {
        assert_eq!(strip_cookie_prefix("请输入Cookie值"), "请输入Cookie值");
        assert_eq!(strip_cookie_prefix("Cookie: sid=abc"), "sid=abc");
        assert_eq!(
            extract_cookie_from_text("请粘贴包含非ASCII字符的说明"),
            "请粘贴包含非ASCII字符的说明"
        );
        assert_eq!(extract_cookie_from_text("说明\ncookie: sid=xyz"), "sid=xyz");
    }
}
