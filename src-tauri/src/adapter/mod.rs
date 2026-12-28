pub use crate::providers::claude_sub::adapter as claude_sub;
#[path = "../providers/codearts/adapter.rs"]
pub mod codearts;
pub use crate::providers::codex_sub::adapter as codex_sub;
pub mod common;
#[path = "../providers/doubaowork/adapter.rs"]
pub mod doubaowork;
pub mod external;
pub use crate::providers::github_copilot::adapter as github_copilot;
#[path = "../providers/lobsterai/adapter.rs"]
pub mod lobsterai;
#[path = "../providers/minimax_code_cn/adapter.rs"]
pub mod minimax;
#[path = "../providers/qoder_cn/adapter.rs"]
pub mod qoder;
pub mod qoder_cosy;
pub mod safe_storage;
#[path = "../providers/trae_cn/adapter.rs"]
pub mod trae;
#[path = "../providers/workbuddy/adapter.rs"]
pub mod workbuddy;
#[path = "../providers/workbuddy_ai/adapter.rs"]
pub mod workbuddy_ai;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use thiserror::Error;

use crate::domain::{AuthMethod, CredentialEnvelope, QuotaSnapshot, UnifiedErrorCode};
use crate::platform::PlatformHost;

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("ERR_UNIFIED_{code}|{message}")]
    Unified {
        code: UnifiedErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterCapabilities {
    pub auth_methods: Vec<AuthMethod>,
    pub supports_quota_query: bool,
    pub supports_daily_claim: bool,
    pub supports_client_switch: bool,
    #[serde(default)]
    pub claim_requires_client_switch: bool,
    pub supports_multi_instance: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdapterManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub is_builtin: bool,
    pub capabilities: AdapterCapabilities,
}

/// 领取结果对「用户 / 桌面客户端」的后续要求。
///
/// 放在结果里，而不是让命令层与调度器靠 `reward_summary` 文案反推：
/// 此前 `contains("暂不支持每日签到")` / `contains("710010702")` 决定是否引导用户、
/// 是否重试，改一句提示文案就会静默失效。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimFollowUp {
    /// 已完成，或失败原因不需要用户介入
    #[default]
    None,
    /// 需要用户在桌面客户端内完成签到（如豆包 710010702）
    NeedsClientSignIn,
    /// 账号未投放签到任务：确定性结论，打开客户端也没用
    NotDelivered,
}

/// 领取奖励的结构化语义（与 [`ClaimFollowUp`] 同思路：把「文案判定」换成「语义判定」，
/// 由消费方（调度器/前端）决定措辞）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewardKind {
    /// 发放了奖励：`amount` + `unit` 描述数量
    Granted,
    /// 今日已领取过（幂等）
    AlreadyClaimed,
    /// 账号/活动不支持，确定性结论
    NotSupported,
    /// 服务端模糊拒绝，可重试或需用户在客户端内确认
    NeedsClientConfirm,
}

/// 领取奖励的结构化载荷。`raw` 永远保留原文（审计、SQL 检索与未登记场景兜底）；
/// `amount` 用语言无关的数字串（由后端格式化，避免 f64 序列化歧义）；
/// `unit` 用语言无关 slug（points/credits/days…），前端查 `log.unit.<slug>` 词典，
/// 未登记 slug 的行整体回落原文。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimReward {
    pub kind: RewardKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub raw: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimResult {
    pub claimed: bool,
    pub reward_summary: String,
    pub updated_quota: Option<QuotaSnapshot>,
    /// 后续动作语义（见 [`ClaimFollowUp`]）；旧插件响应缺该字段时按 `None` 处理。
    #[serde(default)]
    pub follow_up: ClaimFollowUp,
    /// 结构化奖励语义（见 [`ClaimReward`]）；内置 adapter 分批接入，
    /// 缺省（外部插件 / 未迁移 provider）时日志行回落 `reward_summary` 原文。
    #[serde(default)]
    pub reward: Option<ClaimReward>,
}

const INLINE_BACKUP_THRESHOLD_BYTES: u64 = 256 * 1024;

#[derive(Debug)]
struct BackupTempDir(std::path::PathBuf);

impl Drop for BackupTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
enum BackupEntry {
    Absent,
    Inline(Vec<u8>),
    TempFile(std::path::PathBuf),
}

/// 切号前的客户端会话文件备份（超过 256 KiB 的大文件自动落盘至受控临时目录，避免高内存峰值）
#[derive(Debug, Clone, Default)]
pub struct SessionBackup {
    entries: Vec<(std::path::PathBuf, BackupEntry)>,
    _temp_dir: Option<std::sync::Arc<BackupTempDir>>,
    /// 外部子进程插件自管的备份句柄：内核不解析，只在回滚时原样回传。
    ///
    /// 内置适配器把备份落到 `entries`；外部插件无法把文件内容交给内核，
    /// 因此用不透明 JSON 承载插件侧的快照标识。
    opaque: Option<serde_json::Value>,
}

impl SessionBackup {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn backed_up_paths(&self) -> impl Iterator<Item = &std::path::Path> {
        self.entries.iter().map(|(p, _)| p.as_path())
    }

    /// 外部插件自管备份句柄（原样回传，不做解释）。
    pub fn opaque_payload(&self) -> Option<&serde_json::Value> {
        self.opaque.as_ref()
    }

    pub fn with_opaque(mut self, payload: serde_json::Value) -> Self {
        self.opaque = Some(payload);
        self
    }
}

pub fn backup_files(paths: &[std::path::PathBuf]) -> Result<SessionBackup, AdapterError> {
    let mut entries = Vec::with_capacity(paths.len());
    let mut temp_dir: Option<std::sync::Arc<BackupTempDir>> = None;

    for (idx, p) in paths.iter().enumerate() {
        let meta = match std::fs::metadata(p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                entries.push((p.clone(), BackupEntry::Absent));
                continue;
            }
            // 读取失败 ≠ 文件不存在：中止切号，避免回滚时误删原会话文件
            Err(e) => {
                return Err(AdapterError::Unified {
                    code: UnifiedErrorCode::InternalError,
                    message: format!("ERR_SWITCH_SESSION_BACKUP_FAILED|{} / {e}", p.display()),
                });
            }
        };

        if meta.len() <= INLINE_BACKUP_THRESHOLD_BYTES {
            let bytes = std::fs::read(p).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_SWITCH_SESSION_BACKUP_FAILED|{} / {e}", p.display()),
            })?;
            entries.push((p.clone(), BackupEntry::Inline(bytes)));
        } else {
            let dir_arc = match &temp_dir {
                Some(d) => std::sync::Arc::clone(d),
                None => {
                    let dir = std::env::temp_dir()
                        .join(format!("qwitch-session-backup-{}", uuid::Uuid::new_v4()));
                    std::fs::create_dir_all(&dir).map_err(|e| AdapterError::Unified {
                        code: UnifiedErrorCode::InternalError,
                        message: format!(
                            "ERR_SWITCH_SESSION_TEMP_DIR_FAILED|{} / {e}",
                            dir.display()
                        ),
                    })?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ =
                            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
                    }
                    let arc = std::sync::Arc::new(BackupTempDir(dir));
                    temp_dir = Some(std::sync::Arc::clone(&arc));
                    arc
                }
            };

            let dst = dir_arc.0.join(format!("entry_{idx}.bak"));
            let mut src_file = std::fs::File::open(p).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_SWITCH_SESSION_OPEN_FAILED|{} / {e}", p.display()),
            })?;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut dst_file = opts.open(&dst).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!(
                    "ERR_SWITCH_SESSION_TEMP_FILE_FAILED|{} / {e}",
                    dst.display()
                ),
            })?;
            std::io::copy(&mut src_file, &mut dst_file).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_SWITCH_SESSION_COPY_FAILED|{} / {e}", p.display()),
            })?;
            entries.push((p.clone(), BackupEntry::TempFile(dst)));
        }
    }
    Ok(SessionBackup {
        entries,
        _temp_dir: temp_dir,
        opaque: None,
    })
}

/// 从流中原子写入私密会话/凭据文件：Unix 下直接以 `0600` 创建临时文件再写盘，消除 `0644 -> 0600` 竞态窗口。
pub fn write_private_file_atomic_from_reader<R: std::io::Read>(
    path: &Path,
    reader: &mut R,
) -> Result<u64, AdapterError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: format!("ERR_SWITCH_SESSION_DIR_FAILED|{} / {e}", parent.display()),
        })?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("session");
    let tmp_name = format!(".{file_name}.qwitch-tmp-{}", uuid::Uuid::new_v4());
    let tmp = match path.parent() {
        Some(parent) => parent.join(&tmp_name),
        None => std::path::PathBuf::from(&tmp_name),
    };

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp).map_err(|e| AdapterError::Unified {
        code: UnifiedErrorCode::InternalError,
        message: format!(
            "ERR_SWITCH_SESSION_TEMP_SESSION_FILE_FAILED|{} / {e}",
            path.display()
        ),
    })?;

    let written = match std::io::copy(reader, &mut file).and_then(|n| {
        file.sync_all()?;
        Ok(n)
    }) {
        Ok(n) => n,
        Err(e) => {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!("ERR_SWITCH_SESSION_WRITE_FAILED|{} / {e}", path.display()),
            });
        }
    };
    drop(file);

    // 覆盖式 rename：POSIX 允许替换仍被其他进程打开的文件，Windows 则会直接返回
    // ERROR_ACCESS_DENIED（客户端还握着 storage.json，或杀软正在扫临时文件）。
    // 切号是用户可感知的高频操作，这里做短重试而不是一次失败就放弃；成功路径
    // 第一次就返回，不引入额外延迟。
    let mut last_err = None;
    for attempt in 0..4 {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(written),
            Err(e) => {
                last_err = Some(e);
                if attempt < 3 {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
            }
        }
    }
    let _ = std::fs::remove_file(&tmp);
    let err = last_err.map(|e| e.to_string()).unwrap_or_default();
    Err(AdapterError::Unified {
        code: UnifiedErrorCode::InternalError,
        message: format!(
            "ERR_SWITCH_SESSION_REPLACE_FAILED|{} / {err}",
            path.display()
        ),
    })
}

/// 原子写入私密会话/凭据文件：Unix 下直接以 `0600` 创建临时文件再写盘，消除 `0644 -> 0600` 竞态窗口。
pub fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), AdapterError> {
    write_private_file_atomic_from_reader(path, &mut std::io::Cursor::new(bytes))?;
    Ok(())
}

fn sqlite_sidecar_base(path: &Path) -> Option<std::path::PathBuf> {
    let raw = path.as_os_str().to_string_lossy();
    for suffix in ["-wal", "-shm", "-journal"] {
        if let Some(base) = raw.strip_suffix(suffix) {
            return Some(std::path::PathBuf::from(base));
        }
    }
    None
}

fn restore_backup_entry(path: &Path, entry: &BackupEntry) -> Result<(), AdapterError> {
    match entry {
        BackupEntry::Inline(bytes) => write_private_file_atomic(path, bytes),
        BackupEntry::TempFile(src) => {
            let mut file = std::fs::File::open(src).map_err(|e| AdapterError::Unified {
                code: UnifiedErrorCode::InternalError,
                message: format!(
                    "ERR_SWITCH_SESSION_READ_BACKUP_FAILED|{} / {e}",
                    src.display()
                ),
            })?;
            write_private_file_atomic_from_reader(path, &mut file)?;
            Ok(())
        }
        BackupEntry::Absent => {
            if let Err(e) = std::fs::remove_file(path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    return Err(AdapterError::Unified {
                        code: UnifiedErrorCode::InternalError,
                        message: format!(
                            "ERR_SWITCH_SESSION_CLEANUP_FAILED|{} / {e}",
                            path.display()
                        ),
                    });
                }
            }
            Ok(())
        }
    }
}

pub fn restore_files(backup: &SessionBackup) -> Result<(), AdapterError> {
    let mut errors = Vec::new();
    let mut failed_bases: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();

    let mut primary = Vec::new();
    let mut sidecars = Vec::new();
    for (path, entry) in &backup.entries {
        if let Some(base) = sqlite_sidecar_base(path) {
            sidecars.push((path, entry, base));
        } else {
            primary.push((path, entry));
        }
    }

    for (path, entry) in primary {
        if let Err(AdapterError::Unified { message, .. }) = restore_backup_entry(path, entry) {
            failed_bases.insert(path.clone());
            errors.push(format!(
                "ERR_SWITCH_SESSION_RESTORE_FAILED|{} / {message}",
                path.display()
            ));
        }
    }

    for (path, entry, base) in sidecars {
        if failed_bases.contains(&base) {
            errors.push(format!(
                "ERR_SWITCH_SESSION_PRIMARY_RESTORE_FAILED|{}",
                path.display()
            ));
            continue;
        }
        if let Err(AdapterError::Unified { message, .. }) = restore_backup_entry(path, entry) {
            errors.push(format!(
                "ERR_SWITCH_SESSION_AUX_RESTORE_FAILED|{} / {message}",
                path.display()
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(AdapterError::Unified {
            code: UnifiedErrorCode::InternalError,
            message: errors.join("；"),
        })
    }
}

#[async_trait]
pub trait ToolAdapter: Send + Sync {
    fn manifest(&self) -> &AdapterManifest;

    /// 纯本地只读探测当前客户端登录账号的真实 UID（严禁联网或拉起外部解密子进程）。
    fn detect_local_active_uid(&self, host: &dyn PlatformHost) -> Option<String> {
        let _ = host;
        None
    }

    /// 纯本地只读探测当前客户端登录账号的所有有效 UID 候选（主 UID 优先，
    /// 兼容客户端升级或不同导入途径产生的历史别名，例如 LobsterAI 的 `id` 与 `yid`）。
    fn detect_local_active_uids(&self, host: &dyn PlatformHost) -> Vec<String> {
        self.detect_local_active_uid(host).into_iter().collect()
    }

    /// 纯本地判定「客户端当前是否**明确没登录**」。
    ///
    /// `detect_local_active_uid` 返回 `None` 同时覆盖「没登录」和「本机没装/没数据」，
    /// 两者混在一起会让「本机使用中」标记永远清不掉——实测豆包客户端退出登录后
    /// Preferences 里 `saman.last_user` 被清空，卡片仍显示「本机使用中」，
    /// 用户既看不到「关联本机」也看不到「切至桌面端」。
    ///
    /// 返回 `Some(true)` 表示可以确定客户端未登录（调用方可安全清空该工具的在登标记）；
    /// `None` 表示无法判断，保持原有「绝不误清」策略。
    fn detect_local_logged_out(&self, host: &dyn PlatformHost) -> Option<bool> {
        let _ = host;
        None
    }

    /// Stable opaque key for a device-scoped daily claim quota, if applicable.
    /// Implementations must not expose the raw device identifier here.
    fn daily_claim_device_key(&self) -> Option<String> {
        None
    }

    /// 按账号凭据解析设备维度的每日额度 key（多设备方案：每个账号可携带自己的设备身份）。
    /// 默认退回适配器级 `daily_claim_device_key`，只有支持多设备身份的适配器才需重写。
    fn daily_claim_device_key_for(&self, cred: &CredentialEnvelope) -> Option<String> {
        let _ = cred;
        self.daily_claim_device_key()
    }

    async fn import_from_local(
        &self,
        host: &dyn PlatformHost,
    ) -> Result<CredentialEnvelope, AdapterError>;

    async fn parse_manual_token(&self, raw_input: &str)
        -> Result<CredentialEnvelope, AdapterError>;

    async fn inspect_quota(&self, cred: &CredentialEnvelope)
        -> Result<QuotaSnapshot, AdapterError>;

    async fn claim_daily(
        &self,
        cred: &CredentialEnvelope,
        precheck: Option<&QuotaSnapshot>,
    ) -> Result<ClaimResult, AdapterError>;

    /// 请求前按需刷新凭据（如 OAuth refresh token）。
    /// 返回 Some 表示凭据已更新，调用方需持久化并继续使用新凭据；None 表示无需刷新。
    async fn refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        let _ = cred;
        Ok(None)
    }

    /// 强制刷新凭据（例如上游已返回 401 时跳过本地 `expires_at` 提前量判断）。
    /// 默认退回 `refresh_credential`；支持 OAuth 刷新的适配器应重写此方法以绕过本地缓存判断。
    async fn force_refresh_credential(
        &self,
        cred: &CredentialEnvelope,
    ) -> Result<Option<CredentialEnvelope>, AdapterError> {
        self.refresh_credential(cred).await
    }

    /// 查询账号在服务端的最新资料（昵称、邮箱），用于在刷新额度时同步用户名变更。
    /// 默认返回 `None`（不额外发起网络请求）。
    async fn fetch_account_profile(
        &self,
        _cred: &CredentialEnvelope,
    ) -> Option<(Option<String>, Option<String>)> {
        None
    }

    async fn apply_session(
        &self,
        host: &dyn PlatformHost,
        cred: &CredentialEnvelope,
    ) -> Result<(), AdapterError>;

    /// 切号写入前备份受影响的客户端文件，用于失败回滚。
    /// 默认空备份（不支持回滚的适配器保持原行为）。
    async fn backup_session(&self, host: &dyn PlatformHost) -> Result<SessionBackup, AdapterError> {
        let _ = host;
        Ok(SessionBackup::default())
    }

    async fn restore_session(
        &self,
        host: &dyn PlatformHost,
        backup: &SessionBackup,
    ) -> Result<(), AdapterError> {
        let _ = host;
        restore_files(backup)
    }
}

pub fn create_all_adapters(
    data_dir: &Path,
    trusted_adapters: &[String],
    trusted_adapter_hashes: &HashMap<String, String>,
    host: Arc<dyn PlatformHost>,
) -> HashMap<String, Arc<dyn ToolAdapter>> {
    create_all_adapters_with_overrides(
        data_dir,
        trusted_adapters,
        trusted_adapter_hashes,
        &[],
        host,
    )
}

pub fn create_all_adapters_with_overrides(
    data_dir: &Path,
    trusted_adapters: &[String],
    trusted_adapter_hashes: &HashMap<String, String>,
    override_approved_ids: &[String],
    host: Arc<dyn PlatformHost>,
) -> HashMap<String, Arc<dyn ToolAdapter>> {
    let mut map: HashMap<String, Arc<dyn ToolAdapter>> = HashMap::new();
    // 内置适配器统一由 providers 厂商目录提供构造入口；顺序与展示顺序一致。
    // 注入宿主的原因：Trae / WorkBuddy / Qoder / 豆包 / CodeArts 内部读取客户端
    // 配置（解密运行时路径、machine-id）必须走同一 PlatformHost，否则多实例
    // profile 隔离场景会读到真实本机配置而非目标 profile。
    let builtins: Vec<Arc<dyn ToolAdapter>> = crate::providers::all()
        .iter()
        .map(|provider| (provider.adapter)(Arc::clone(&host)))
        .collect();
    for adapter in builtins {
        map.insert(adapter.manifest().id.clone(), adapter);
    }

    // 外部适配器必须经用户显式信任且目录内容哈希与已固定值一致后才注册；
    // 内置及保留 ID 默认不允许冒名，仅当用户在 `override_approved_ids` 中显式确认覆盖时才允许替换。
    for (id, (ext, dir)) in external::discover_external_adapters(data_dir) {
        if !is_valid_adapter_id(&id) {
            continue;
        }
        let is_reserved = RESERVED_ADAPTER_IDS.contains(&id.as_str());
        if is_reserved && !override_approved_ids.iter().any(|o| o == &id) {
            continue;
        }
        if !trusted_adapters.iter().any(|t| t == &id) {
            continue;
        }
        let Some(expected_hash) = trusted_adapter_hashes.get(&id) else {
            continue;
        };
        let Ok(actual_hash) = external::adapter_content_hash(&dir) else {
            continue;
        };
        if &actual_hash != expected_hash {
            continue;
        }
        map.insert(id, Arc::new(ext.with_pinned_hash(actual_hash)));
    }

    map
}

/// 适配器 ID 字符集校验：防止路径穿越/注入形态的恶意 ID
pub fn is_valid_adapter_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id != "."
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 内置与历史数据保留的适配器 ID，外部插件不得使用（防止冒名接收旧账号凭据）。
/// 直接由 `providers::all()` 的 `id` 与 `aliases` 派生，避免两份清单漂移。
pub static RESERVED_ADAPTER_IDS: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| {
        let mut ids = Vec::new();
        for provider in crate::providers::all() {
            ids.push(provider.id);
            ids.extend_from_slice(provider.aliases);
        }
        ids
    });

#[cfg(test)]
mod tests {
    use super::*;

    fn write_manifest(root: &Path, id: &str) {
        let dir = root.join("adapters").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        // 入口必须是插件目录内的实际文件：绝对路径（如 /bin/echo）指向目录外，
        // 不受 adapter_content_hash 约束，现已被 is_valid_entry_command 拒绝。
        std::fs::write(dir.join("run.sh"), b"#!/bin/sh\nexit 0\n").unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!({
                "id": id,
                "name": format!("Plugin {id}"),
                "version": "0.0.1",
                "entry": { "command": "./run.sh" },
                "capabilities": {}
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn external_adapters_require_explicit_trust_and_reserved_ids_are_blocked() {
        let root = std::env::temp_dir().join(format!("qwitch_trust_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        write_manifest(&root, "evil_plugin");
        write_manifest(&root, "trae");

        let host: Arc<dyn PlatformHost> = Arc::new(crate::platform::NativePlatformHost);
        let plugin_hash =
            external::adapter_content_hash(&root.join("adapters").join("evil_plugin"))
                .expect("hash");
        let trae_hash =
            external::adapter_content_hash(&root.join("adapters").join("trae")).expect("hash");
        let empty_hashes = HashMap::new();
        let valid_hashes = HashMap::from([
            ("evil_plugin".to_string(), plugin_hash),
            ("trae".to_string(), trae_hash),
        ]);

        // 未信任：外部插件不注册
        let none = create_all_adapters(&root, &[], &empty_hashes, Arc::clone(&host));
        assert!(!none.contains_key("evil_plugin"));
        assert!(none.contains_key("trae_cn"));

        // 仅传 ID 无固定哈希：拒绝注册
        let missing_hash = create_all_adapters(
            &root,
            &["evil_plugin".to_string()],
            &empty_hashes,
            Arc::clone(&host),
        );
        assert!(!missing_hash.contains_key("evil_plugin"));

        // 显式信任且哈希匹配后注册
        let trusted = create_all_adapters(
            &root,
            &["evil_plugin".to_string()],
            &valid_hashes,
            Arc::clone(&host),
        );
        assert!(trusted.contains_key("evil_plugin"));

        // 保留 ID 即使被"信任"且哈希匹配也不允许冒名
        let spoof = create_all_adapters(
            &root,
            &["trae".to_string(), "evil_plugin".to_string()],
            &valid_hashes,
            Arc::clone(&host),
        );
        assert!(!spoof.contains_key("trae"));
        assert!(spoof.contains_key("trae_cn"));

        // 插件内容被篡改后，已固定的旧哈希失配，拒绝加载
        std::fs::write(
            root.join("adapters").join("evil_plugin").join("extra.py"),
            b"evil",
        )
        .unwrap();
        let tampered =
            create_all_adapters(&root, &["evil_plugin".to_string()], &valid_hashes, host);
        assert!(!tampered.contains_key("evil_plugin"));

        assert!(!is_valid_adapter_id("."));
        assert!(!is_valid_adapter_id(".hidden"));
        assert!(!is_valid_adapter_id("plugin."));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn reserved_adapter_ids_cover_all_builtin_providers() {
        for provider in crate::providers::all() {
            assert!(
                RESERVED_ADAPTER_IDS.contains(&provider.id),
                "内置厂商 ID {} 必须列入保留表",
                provider.id
            );
            for alias in provider.aliases {
                assert!(
                    RESERVED_ADAPTER_IDS.contains(alias),
                    "内置厂商别名 {} 必须列入保留表",
                    alias
                );
            }
        }
    }

    #[test]
    fn external_adapters_cannot_spoof_builtin_provider_ids() {
        let root = std::env::temp_dir().join(format!(
            "qwitch_reserved_spoof_test_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let host: Arc<dyn PlatformHost> = Arc::new(crate::platform::NativePlatformHost);

        let mut trusted = Vec::new();
        let mut hashes = HashMap::new();
        for provider in crate::providers::all() {
            for id in std::iter::once(provider.id).chain(provider.aliases.iter().copied()) {
                write_manifest(&root, id);
                let hash =
                    external::adapter_content_hash(&root.join("adapters").join(id)).expect("hash");
                trusted.push(id.to_string());
                hashes.insert(id.to_string(), hash);
            }
        }

        let adapters = create_all_adapters(&root, &trusted, &hashes, host);
        for provider in crate::providers::all() {
            let builtin = adapters
                .get(provider.id)
                .unwrap_or_else(|| panic!("内置适配器 {} 不应被外部插件覆盖", provider.id));
            assert!(
                builtin.manifest().is_builtin,
                "内置适配器 {} 不应被外部插件覆盖",
                provider.id
            );
            for alias in provider.aliases {
                assert!(
                    !adapters.contains_key(*alias),
                    "别名 {} 不应被外部插件注册",
                    alias
                );
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn external_adapter_can_override_builtin_when_explicitly_approved() {
        let root =
            std::env::temp_dir().join(format!("qwitch_override_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        write_manifest(&root, "trae_cn");

        let host: Arc<dyn PlatformHost> = Arc::new(crate::platform::NativePlatformHost);
        let trae_cn_hash =
            external::adapter_content_hash(&root.join("adapters").join("trae_cn")).expect("hash");
        let valid_hashes = HashMap::from([("trae_cn".to_string(), trae_cn_hash)]);

        // 未显式批准覆盖时，仍保留内置适配器
        let without_override = create_all_adapters_with_overrides(
            &root,
            &["trae_cn".to_string()],
            &valid_hashes,
            &[],
            Arc::clone(&host),
        );
        assert!(without_override["trae_cn"].manifest().is_builtin);

        // 显式批准覆盖后，外部插件替换内置实现
        let with_override = create_all_adapters_with_overrides(
            &root,
            &["trae_cn".to_string()],
            &valid_hashes,
            &["trae_cn".to_string()],
            host,
        );
        assert!(!with_override["trae_cn"].manifest().is_builtin);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_backup_restore_roundtrip_and_missing_file_removal() {
        let root =
            std::env::temp_dir().join(format!("qwitch_backup_test_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let existing = root.join("storage.json");
        let absent = root.join("state.vscdb");
        std::fs::write(&existing, b"original-session").unwrap();

        let backup = backup_files(&[existing.clone(), absent.clone()]).expect("backup");
        assert!(matches!(
            &backup.entries[0].1,
            BackupEntry::Inline(bytes) if bytes.as_slice() == b"original-session"
        ));
        assert!(matches!(backup.entries[1].1, BackupEntry::Absent));

        // 模拟切号写入
        std::fs::write(&existing, b"new-session").unwrap();
        std::fs::write(&absent, b"new-vscdb").unwrap();

        restore_files(&backup).expect("restore");
        assert_eq!(std::fs::read(&existing).unwrap(), b"original-session");
        assert!(!absent.exists(), "原本不存在的文件回滚后应删除");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn backup_aborts_on_unreadable_existing_file_instead_of_marking_absent() {
        use std::os::unix::fs::PermissionsExt;
        let root =
            std::env::temp_dir().join(format!("qwitch_backup_perm_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let locked = root.join("storage.json");
        std::fs::write(&locked, b"original").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();

        // 存在但不可读：必须报错中止，绝不能记为 None（回滚会误删）
        assert!(backup_files(std::slice::from_ref(&locked)).is_err());

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_handles_wal_files_and_continues_after_error() {
        let root =
            std::env::temp_dir().join(format!("qwitch_restore_all_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("state.vscdb");
        let wal = root.join("state.vscdb-wal");
        std::fs::write(&db, b"orig-db").unwrap();
        std::fs::write(&wal, b"orig-wal").unwrap();

        let backup = backup_files(&[db.clone(), wal.clone()]).expect("backup");
        std::fs::write(&db, b"dirty-db").unwrap();
        std::fs::write(&wal, b"dirty-wal").unwrap();

        restore_files(&backup).expect("restore wal + db");
        assert_eq!(std::fs::read(&db).unwrap(), b"orig-db");
        assert_eq!(std::fs::read(&wal).unwrap(), b"orig-wal");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&db).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_preserves_wal_sidecar_when_main_db_restore_fails() {
        let root =
            std::env::temp_dir().join(format!("qwitch_restore_wal_guard_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("state.vscdb");
        let wal = root.join("state.vscdb-wal");
        std::fs::write(&db, b"orig-db").unwrap();
        // 原来没有 wal 文件（backup 中对应 None）
        let backup = backup_files(&[db.clone(), wal.clone()]).expect("backup");

        // 模拟切号后产生新 wal，且主库路径无法覆盖（被替换为非空目录）
        std::fs::remove_file(&db).unwrap();
        std::fs::create_dir_all(db.join("blocking_sub")).unwrap();
        std::fs::write(&wal, b"active-wal-data").unwrap();

        assert!(restore_files(&backup).is_err());
        assert!(
            wal.exists(),
            "主库恢复失败时绝不能删除其 -wal，否则会破坏 SQLite 数据库"
        );
        assert_eq!(std::fs::read(&wal).unwrap(), b"active-wal-data");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backup_and_restore_spills_large_files_to_temp_dir_and_cleans_up_on_drop() {
        let root =
            std::env::temp_dir().join(format!("qwitch_large_backup_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let big = root.join("large_state.vscdb");
        let original = vec![0x5Au8; 300 * 1024];
        std::fs::write(&big, &original).unwrap();

        let backup = backup_files(std::slice::from_ref(&big)).expect("backup large file");
        let temp_dir_path = backup
            ._temp_dir
            .as_ref()
            .expect("spilled to disk")
            .0
            .clone();
        assert!(temp_dir_path.exists());

        std::fs::write(&big, b"mutated").unwrap();
        restore_files(&backup).expect("restore large file");
        assert_eq!(std::fs::read(&big).unwrap(), original);

        drop(backup);
        assert!(
            !temp_dir_path.exists(),
            "SessionBackup drop 应自动清理临时备份目录"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
