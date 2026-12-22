pub mod api_providers;
pub mod backup;
pub mod cockpit;
pub mod crypto;
mod logs;
pub use logs::log_params;
pub mod model_discovery;
pub mod plugins;
pub mod pools;
mod settings;
pub mod usage;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use rusqlite::{params, types::Value, Connection, OptionalExtension};
use std::path::Path;
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

use crate::domain::{
    AccountStatus, AccountSummary, ActionLogCleanupRequest, ActionLogItem, ActionLogStats,
    ClaimStatus, CredentialEnvelope, CredentialPayload, LogScope, QuotaBucket, QuotaSnapshot,
    UnifiedErrorCode,
};

/// 码道独立授权标记在凭据 extra 中的键（与 adapter/codearts.rs 保持一致）。
const CODEARTS_MODE_EXTRA_KEY: &str = "codearts_mode";
/// LocalSnapshot 形态下承载该标记的文件名。
const ISOLATED_OAUTH_MARKER_FILE: &str = "isolated_oauth.json";

/// 当前 schema 版本，写入 `PRAGMA user_version`。
///
/// 用途有三（`init_schema` 本身仍是幂等的、每次打开都会跑，版本号不改变这一点）：
///  1. **升级前快照**：版本落后且库里已有数据时，先 `VACUUM INTO` 一份
///     `qwitch.db.bak-v<旧版本>-<时间戳>`，迁移失败可回退；
///  2. **降级保护**：版本高于本构建时拒绝打开，避免旧代码写坏新结构的数据；
///  3. **未来有序迁移的锚点**：新增表结构/索引/启动期数据迁移时 +1，并在此登记
///     对应步骤，不要再只靠「CREATE IF NOT EXISTS + 幂等加列」堆叠。
const SCHEMA_VERSION: i64 = 6;
/// 升级前快照最多保留几份（按修改时间淘汰更旧的）。
const SCHEMA_SNAPSHOT_KEEP: usize = 3;
/// 快照文件名前缀，便于扫描与淘汰。
const SCHEMA_SNAPSHOT_PREFIX: &str = "qwitch.db.bak-v";

fn incoming_codearts_isolated(envelope: &CredentialEnvelope) -> bool {
    match &envelope.payload {
        CredentialPayload::Token { extra, .. } => {
            extra.get(CODEARTS_MODE_EXTRA_KEY).map(String::as_str) == Some("isolated_oauth")
        }
        _ => false,
    }
}

/// 存储层错误。
///
/// 面向客户端的四种「技术性失败」直接以「错误码 + `|` + 明细」的形式进入
/// `Display`（具体码见各变体的 `#[error]` 字符串）：命令层一律
/// `map_err(|e| e.to_string())`，所以改这一处就能让全部命令
/// 一次性带上错误码，前端按码渲染当前语种文案，把原始技术细节放进 `{detail}`。
/// `Validation` 例外——它的内容要么已经是 `ERR_*` 业务码，要么是就地写的中文
/// 校验提示（属存量文案，按 `docs/I18N_GUIDE.md` 的迁移规则逐步收敛），
/// 再套一层码只会让码里套码。
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("ERR_STORAGE_SQLITE|{0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("ERR_STORAGE_CRYPTO|{0}")]
    Crypto(String),
    #[error("ERR_STORAGE_SERDE|{0}")]
    Serde(#[from] serde_json::Error),
    #[error("ERR_STORAGE_NOT_FOUND|{0}")]
    NotFound(String),
    #[error("{0}")]
    Validation(String),
}

/// 幂等添加列：仅吞掉「列已存在」错误，其余真实错误向上传播。
fn exec_add_column(conn: &rusqlite::Connection, sql: &str) -> Result<(), StorageError> {
    match conn.execute(sql, []) {
        Ok(_) => Ok(()),
        Err(e) => {
            if e.to_string().contains("duplicate column name") {
                Ok(())
            } else {
                Err(StorageError::Sqlite(e))
            }
        }
    }
}

pub struct QwitchDatabase {
    conn: Mutex<Connection>,
    db_path: std::path::PathBuf,
    lock_wait: LockWaitStats,
}

/// 连接锁等待的观测值（原子累加，不额外取锁）。
///
/// 存储层是单 `Mutex<Connection>`：读写串行。要不要把它拆成「写连接 + 读连接组」
/// 属于结构性改造，代价很高，因此先用数字说话——只有等锁确实在拖慢请求时，
/// 才值得付那份复杂度。`contended` 统计「等过 >1ms 的次数」，
/// `slow` 统计「等过 >50ms 的次数」（用户能感知的门槛）。
#[derive(Debug, Default)]
pub struct LockWaitStats {
    acquisitions: std::sync::atomic::AtomicU64,
    contended: std::sync::atomic::AtomicU64,
    slow: std::sync::atomic::AtomicU64,
    total_us: std::sync::atomic::AtomicU64,
    max_us: std::sync::atomic::AtomicU64,
}

/// `lock_wait_snapshot` 的返回值：给诊断界面 / 测试读取的一份拷贝。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockWaitSnapshot {
    pub acquisitions: u64,
    pub contended: u64,
    pub slow: u64,
    pub total_us: u64,
    pub max_us: u64,
}

impl LockWaitStats {
    fn record(&self, wait: std::time::Duration) {
        use std::sync::atomic::Ordering::Relaxed;
        let us = wait.as_micros() as u64;
        self.acquisitions.fetch_add(1, Relaxed);
        self.total_us.fetch_add(us, Relaxed);
        if us >= 1_000 {
            self.contended.fetch_add(1, Relaxed);
        }
        if us >= 50_000 {
            self.slow.fetch_add(1, Relaxed);
        }
        self.max_us.fetch_max(us, Relaxed);
    }

    fn snapshot(&self) -> LockWaitSnapshot {
        use std::sync::atomic::Ordering::Relaxed;
        LockWaitSnapshot {
            acquisitions: self.acquisitions.load(Relaxed),
            contended: self.contended.load(Relaxed),
            slow: self.slow.load(Relaxed),
            total_us: self.total_us.load(Relaxed),
            max_us: self.max_us.load(Relaxed),
        }
    }
}

/// 默认展示名：优先官方昵称，其次脱敏邮箱/手机号/UID，绝不落明文 PII
pub fn default_account_label(envelope: &CredentialEnvelope) -> String {
    if let Some(name) = envelope
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !name.contains(' ')
            && name
                .split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
        {
            return crypto::mask_email(name);
        }
        if name.len() == 11 && name.starts_with('1') && name.chars().all(|c| c.is_ascii_digit()) {
            return crypto::mask_phone(name);
        }
        return name.to_string();
    }
    if let Some(email) = envelope
        .display_email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return crypto::mask_email(email);
    }
    if !envelope.uid.trim().is_empty() {
        return crypto::mask_uid(&envelope.uid);
    }
    format!("{} 账号", envelope.tool_id)
}

/// 仅当 label 是「{tool_id} 账号」兜底自动标签时，返回结构化渲染键与参数。
fn auto_label_meta(label: &str, tool_id: &str, is_auto: bool) -> (Option<String>, Option<String>) {
    if is_auto && label == format!("{tool_id} 账号") {
        (
            Some("account.autoLabel".to_string()),
            Some(serde_json::json!({ "tool": tool_id }).to_string()),
        )
    } else {
        (None, None)
    }
}

/// 在 Tokio 阻塞池中执行一次同步存储调用，避免等锁占用 async worker 线程。
pub async fn db_call<T, E, F>(db: &std::sync::Arc<QwitchDatabase>, f: F) -> Result<T, String>
where
    F: FnOnce(&QwitchDatabase) -> Result<T, E> + Send + 'static,
    E: std::fmt::Display + Send + 'static,
    T: Send + 'static,
{
    let db = std::sync::Arc::clone(db);
    tokio::task::spawn_blocking(move || f(&db))
        .await
        .map_err(|e| format!("Storage task exited abnormally: {e}"))?
        .map_err(|e| e.to_string())
}

impl QwitchDatabase {
    /// 取连接锁；锁中毒时直接接管内部值继续使用。
    ///
    /// 中毒只说明「此前有代码在持锁时 panic 过」，SQLite 本身不会留下半提交状态：
    /// 单条语句要么已提交要么未提交，`Transaction` 在栈展开时也会回滚。
    /// 反过来，把中毒当成永久错误会让之后**每一次**存储调用都失败——
    /// 用户侧表现就是「整个应用突然什么都读不出来，只能重启」。
    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        let started = std::time::Instant::now();
        let guard = self.conn.lock().unwrap_or_else(|poisoned| {
            eprintln!("[storage] 连接锁曾中毒，已接管连接继续使用");
            poisoned.into_inner()
        });
        self.lock_wait.record(started.elapsed());
        guard
    }

    /// 连接锁等待的累计观测（只读快照）。
    pub fn lock_wait_snapshot(&self) -> LockWaitSnapshot {
        self.lock_wait.snapshot()
    }

    /// 清空观测值：测试与「从此刻开始观察」的场景用。
    #[cfg(test)]
    pub fn reset_lock_wait_stats(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        self.lock_wait.acquisitions.store(0, Relaxed);
        self.lock_wait.contended.store(0, Relaxed);
        self.lock_wait.slow.store(0, Relaxed);
        self.lock_wait.total_us.store(0, Relaxed);
        self.lock_wait.max_us.store(0, Relaxed);
    }

    /// 测试用：持住连接锁一段时间，模拟备份 / 迁移这类长操作。
    ///
    /// 只在测试构建里存在，用于验证「等锁的调用方不会占住 tokio worker」。
    #[cfg(test)]
    pub fn hold_connection_lock_for_test(&self, dur: std::time::Duration) {
        let _guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::sleep(dur);
    }

    pub fn open(db_path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| StorageError::Crypto(e.to_string()))?;
        }
        let conn = Connection::open(db_path)?;
        let _ = conn.busy_timeout(std::time::Duration::from_millis(5000));
        let db = Self {
            conn: Mutex::new(conn),
            db_path: db_path.to_path_buf(),
            lock_wait: LockWaitStats::default(),
        };
        db.guard_schema_version_and_snapshot()?;
        db.init_schema()?;
        db.stamp_schema_version()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for suffix in ["", "-wal", "-shm"] {
                let p = std::path::PathBuf::from(format!("{}{suffix}", db_path.display()));
                if p.exists() {
                    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
        Ok(db)
    }

    /// 打开前的版本守卫与升级前快照。
    ///
    /// - 库由更高版本创建 → 拒绝打开，不改动任何文件（避免旧代码写坏新结构的数据）；
    /// - 版本落后且库里已有表 → 先 `VACUUM INTO` 一份快照，迁移失败可回退；
    /// - 全新空库 → 没有可丢的数据，直接跳过。
    ///
    /// 快照失败只告警不阻断：`init_schema` 全是幂等建表/加列，快照是兜底而非前置条件，
    /// 为它把应用变成不可用得不偿失。
    fn guard_schema_version_and_snapshot(&self) -> Result<(), StorageError> {
        let conn = self.conn();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StorageError::Validation(format!(
                "数据库由更高版本的 Qwitch 创建（schema v{version}，当前构建支持到 v{SCHEMA_VERSION}）。\
                 已保留全部数据文件且未做任何修改，请升级应用后再打开。"
            )));
        }
        if version >= SCHEMA_VERSION {
            return Ok(());
        }
        let has_tables: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
                           WHERE type = 'table' AND name NOT LIKE 'sqlite_%')",
            [],
            |r| r.get(0),
        )?;
        if !has_tables {
            return Ok(());
        }

        let stamp = Utc::now().format("%Y%m%dT%H%M%SZ");
        let unique = Uuid::new_v4().simple().to_string();
        let snapshot = self.db_path.with_file_name(format!(
            "{SCHEMA_SNAPSHOT_PREFIX}{version}-{stamp}-{}.db",
            &unique[..8]
        ));
        // 先以 0o600 预创建空文件再用 SQLite Backup API 拷贝，消除 VACUUM INTO 的 0o644 全局可读窗口。
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(&snapshot);
        }
        let backup_res = (|| -> Result<(), rusqlite::Error> {
            let mut dst = Connection::open(&snapshot)?;
            let backup = rusqlite::backup::Backup::new(&conn, &mut dst)?;
            backup.run_to_completion(1024, std::time::Duration::ZERO, None)
        })();
        match backup_res {
            Ok(()) => {
                Self::prune_schema_snapshots(self.db_path.parent());
            }
            Err(e) => {
                crate::runtime_log::error(
                    "storage",
                    &format!("pre-upgrade schema snapshot failed: {e}"),
                );
                let _ = std::fs::remove_file(&snapshot);
            }
        }
        Ok(())
    }

    /// 淘汰超出保留份数的旧快照（按修改时间保留最新 `SCHEMA_SNAPSHOT_KEEP` 份）。
    fn prune_schema_snapshots(dir: Option<&Path>) {
        let Some(dir) = dir else { return };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut snapshots: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(SCHEMA_SNAPSHOT_PREFIX)
            })
            .filter_map(|e| {
                let modified = e.metadata().ok()?.modified().ok()?;
                Some((modified, e.path()))
            })
            .collect();
        if snapshots.len() <= SCHEMA_SNAPSHOT_KEEP {
            return;
        }
        snapshots.sort_by_key(|(modified, _)| *modified);
        let remove_count = snapshots.len() - SCHEMA_SNAPSHOT_KEEP;
        for (_, path) in snapshots.into_iter().take(remove_count) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// 把当前 schema 版本写进 `PRAGMA user_version`。
    ///
    /// 只在 `init_schema` 成功之后调用：中途失败时版本号保持落后，下次启动会重新
    /// 走「快照 + 幂等补齐」，不会把半迁移状态误标成已完成。
    fn stamp_schema_version(&self) -> Result<(), StorageError> {
        let conn = self.conn();
        // PRAGMA 不支持参数绑定；SCHEMA_VERSION 是编译期整数常量，没有注入面。
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION}"))?;
        Ok(())
    }

    /// 执行一次 PASSIVE checkpoint（不阻塞读者，不强制截断）。
    ///
    /// 由调用方按周期或事件驱动触发；失败不影响业务（返回 bool 供日志）。
    pub fn checkpoint_wal_passive(&self) -> bool {
        let conn = self.conn();
        conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
            .is_ok()
    }

    /// 退出前 TRUNCATE checkpoint：把 WAL 内容全部合并回主库并清空 -wal，
    /// 让下次启动直接读主库，也避免残留的 -wal 长期占用磁盘。
    pub fn checkpoint_wal_truncate(&self) -> bool {
        let conn = self.conn();
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .is_ok()
    }

    fn init_schema(&self) -> Result<(), StorageError> {
        let mut conn = self.conn();
        let prior_version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA busy_timeout = 5000;
            -- WAL 增长治理：限制单次 WAL 文件大小，配合周期性 PASSIVE checkpoint，
            -- 避免长时间运行后 -wal 无限增长（实测曾达主库体积的 20 倍）。
            PRAGMA journal_size_limit = 4194304;
            -- 每 1000 页（约 4MB，默认页大小 4096）触发一次自动 checkpoint
            PRAGMA wal_autocheckpoint = 1000;
            -- 删除的记录所在页用 0 覆写，避免已删除的凭据/日志残留在空闲页
            PRAGMA secure_delete = ON;

            CREATE TABLE IF NOT EXISTS accounts (
                id TEXT PRIMARY KEY,
                tool_id TEXT NOT NULL,
                label TEXT NOT NULL,
                uid_masked TEXT NOT NULL,
                uid_hash TEXT NOT NULL,
                email_masked TEXT,
                status TEXT NOT NULL DEFAULT 'active',
                is_active_on_client INTEGER NOT NULL DEFAULT 0,
                has_local_snapshot INTEGER NOT NULL DEFAULT 1,
                has_api_token INTEGER NOT NULL DEFAULT 1,
                device_id_masked TEXT,
                device_type TEXT,
                encrypted_credential BLOB NOT NULL,
                last_claimed_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                UNIQUE(tool_id, uid_hash)
            );

            CREATE TABLE IF NOT EXISTS quota_snapshots (
                id TEXT PRIMARY KEY,
                account_id TEXT NOT NULL,
                plan_name TEXT,
                claim_status TEXT NOT NULL DEFAULT 'unknown',
                buckets_json TEXT NOT NULL,
                fetched_at TEXT NOT NULL,
                FOREIGN KEY (account_id) REFERENCES accounts(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS action_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                account_id TEXT,
                tool_id TEXT NOT NULL,
                action_type TEXT NOT NULL,
                result_status TEXT NOT NULL,
                error_code TEXT,
                message_sanitized TEXT NOT NULL,
                created_at TEXT NOT NULL,
                archived_at TEXT
            );

            CREATE TABLE IF NOT EXISTS app_settings (
                key TEXT PRIMARY KEY,
                value_json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_accounts_tool ON accounts(tool_id);
            CREATE INDEX IF NOT EXISTS idx_quota_account ON quota_snapshots(account_id, fetched_at DESC);
            CREATE INDEX IF NOT EXISTS idx_logs_created ON action_logs(created_at DESC);
            ",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE accounts ADD COLUMN has_local_snapshot INTEGER NOT NULL DEFAULT 1",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE accounts ADD COLUMN has_api_token INTEGER NOT NULL DEFAULT 1",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE accounts ADD COLUMN device_id_masked TEXT",
        )?;
        exec_add_column(&conn, "ALTER TABLE accounts ADD COLUMN device_type TEXT")?;
        exec_add_column(
            &conn,
            "ALTER TABLE accounts ADD COLUMN credential_expires_at TEXT",
        )?;
        exec_add_column(&conn, "ALTER TABLE accounts ADD COLUMN renewal_mode TEXT")?;
        exec_add_column(&conn, "ALTER TABLE accounts ADD COLUMN account_name TEXT")?;
        // 自动标签的结构化渲染键；自定义备注保持 label 原文，这两个字段为空。
        exec_add_column(&conn, "ALTER TABLE accounts ADD COLUMN label_key TEXT")?;
        exec_add_column(
            &conn,
            "ALTER TABLE accounts ADD COLUMN label_params_json TEXT",
        )?;
        // 历史自动标签回填：只处理精确的「{tool_id} 账号」兜底串，自定义备注不动。
        {
            let mut stmt = conn.prepare(
                "SELECT id, tool_id FROM accounts
                 WHERE label_key IS NULL AND label = tool_id || ' 账号'",
            )?;
            let rows: Vec<(String, String)> = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(stmt);
            for (id, tool_id) in rows {
                let params_json = serde_json::json!({ "tool": tool_id }).to_string();
                conn.execute(
                    "UPDATE accounts SET label_key = 'account.autoLabel', label_params_json = ?1 WHERE id = ?2",
                    params![params_json, id],
                )?;
            }
        }
        exec_add_column(&conn, "ALTER TABLE action_logs ADD COLUMN archived_at TEXT")?;
        // 多语日志：结构化渲染所需的键与参数。历史行留空，前端回落 message_sanitized。
        exec_add_column(&conn, "ALTER TABLE action_logs ADD COLUMN message_key TEXT")?;
        exec_add_column(
            &conn,
            "ALTER TABLE action_logs ADD COLUMN message_params TEXT",
        )?;
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_logs_archived_id ON action_logs(archived_at, id DESC)",
            [],
        );
        // 支撑日志统计的 COUNT(*) 子查询（archived_at + result_status 覆盖扫描）
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_logs_archived_status ON action_logs(archived_at, result_status)",
            [],
        );

        // v0.6 号池网关与 Agent 指向表（增量扩展，不影响已有 4 张核心表）
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS account_pools (
                id TEXT PRIMARY KEY,
                slug TEXT NOT NULL UNIQUE,
                name TEXT NOT NULL,
                description TEXT NOT NULL DEFAULT '',
                scene_tag TEXT NOT NULL DEFAULT '自定义',
                strategy TEXT NOT NULL DEFAULT 'quota_first',
                affinity_mode TEXT NOT NULL DEFAULT 'auto_cache',
                skip_active_client_account INTEGER NOT NULL DEFAULT 0,
                cooldown_seconds INTEGER NOT NULL DEFAULT 60,
                auto_refresh_on_401 INTEGER NOT NULL DEFAULT 1,
                fallback_api_key_enabled INTEGER NOT NULL DEFAULT 1,
                enabled INTEGER NOT NULL DEFAULT 1,
                today_requests INTEGER NOT NULL DEFAULT 0,
                today_failovers INTEGER NOT NULL DEFAULT 0,
                cache_hit_rate INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS pool_model_policies (
                pool_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                fallback_model_id TEXT,
                claude_alias_id TEXT,
                default_thinking TEXT,
                PRIMARY KEY (pool_id, model_id),
                FOREIGN KEY (pool_id) REFERENCES account_pools(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS pool_members (
                id TEXT PRIMARY KEY,
                pool_id TEXT NOT NULL,
                account_id TEXT NOT NULL,
                supported_models_json TEXT NOT NULL,
                tier TEXT NOT NULL DEFAULT 't1_primary',
                priority INTEGER NOT NULL DEFAULT 0,
                enabled INTEGER NOT NULL DEFAULT 1,
                last_latency_ms INTEGER,
                FOREIGN KEY (pool_id) REFERENCES account_pools(id) ON DELETE CASCADE,
                FOREIGN KEY (account_id) REFERENCES accounts(id) ON DELETE CASCADE,
                UNIQUE(pool_id, account_id)
            );

            CREATE TABLE IF NOT EXISTS agent_bindings (
                agent_id TEXT PRIMARY KEY,
                mounted_pool_ids_json TEXT NOT NULL DEFAULT '[]',
                default_model_key TEXT,
                binding_token_hash TEXT NOT NULL DEFAULT '',
                options_json TEXT NOT NULL DEFAULT '{}',
                status TEXT NOT NULL DEFAULT 'unbound',
                last_hit_at TEXT,
                last_checked_at TEXT,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS agent_config_stashes (
                agent_id TEXT NOT NULL,
                file_path TEXT NOT NULL,
                original_existed INTEGER NOT NULL,
                original_content_encrypted BLOB,
                captured_at TEXT NOT NULL,
                PRIMARY KEY (agent_id, file_path)
            );

            CREATE TABLE IF NOT EXISTS gateway_request_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                trace_id TEXT NOT NULL,
                agent_id TEXT NOT NULL,
                pool_id TEXT NOT NULL,
                pool_name TEXT NOT NULL,
                incoming_protocol TEXT NOT NULL,
                upstream_protocol TEXT NOT NULL,
                requested_model TEXT NOT NULL,
                final_account_label TEXT NOT NULL,
                final_tool_id TEXT NOT NULL,
                final_model TEXT NOT NULL,
                status TEXT NOT NULL,
                cache_affinity_hit INTEGER NOT NULL DEFAULT 0,
                ttft_ms INTEGER NOT NULL DEFAULT 0,
                total_tokens INTEGER NOT NULL DEFAULT 0,
                attempts_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS account_discovered_models (
                account_id   TEXT PRIMARY KEY,
                tool_id      TEXT NOT NULL,
                models_json  TEXT NOT NULL,
                updated_at   TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS plugin_states (
                plugin_id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                source TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                added INTEGER NOT NULL DEFAULT 1,
                pinned_hash TEXT,
                overrides_builtin INTEGER NOT NULL DEFAULT 0,
                migrated_from_v1 INTEGER NOT NULL DEFAULT 0,
                permissions TEXT NOT NULL DEFAULT '[]',
                installed_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS plugin_builtin_restore (
                plugin_id TEXT PRIMARY KEY,
                added INTEGER NOT NULL,
                enabled INTEGER NOT NULL,
                saved_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS plugin_capability_probes (
                egress_plugin_id TEXT NOT NULL,
                model_id TEXT NOT NULL,
                probe_json TEXT NOT NULL,
                verified_at TEXT NOT NULL,
                error_summary TEXT,
                PRIMARY KEY (egress_plugin_id, model_id)
            );

            -- 插件展示优先级：出口/入口各自独立排序，hybrid 在两个方向各有一行。
            CREATE TABLE IF NOT EXISTS plugin_orders (
                direction TEXT NOT NULL,
                plugin_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (direction, plugin_id)
            );

            CREATE TABLE IF NOT EXISTS api_providers (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                preset_id TEXT,
                base_url TEXT NOT NULL,
                wire_protocol TEXT NOT NULL DEFAULT 'openai_chat',
                auth_scheme TEXT NOT NULL DEFAULT 'bearer',
                auth_header_name TEXT,
                extra_headers_json TEXT NOT NULL DEFAULT '{}',
                models_path TEXT,
                manual_models_json TEXT NOT NULL DEFAULT '[]',
                allow_lan_http INTEGER NOT NULL DEFAULT 0,
                accent_color TEXT,
                icon TEXT,
                enabled INTEGER NOT NULL DEFAULT 1,
                last_test_status TEXT,
                last_test_latency_ms INTEGER,
                last_test_error TEXT,
                last_tested_at TEXT,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_pool_members_pool ON pool_members(pool_id, priority ASC);
            CREATE INDEX IF NOT EXISTS idx_pool_members_account ON pool_members(account_id);
            CREATE INDEX IF NOT EXISTS idx_gateway_logs_id ON gateway_request_logs(id DESC);
            -- 今日趋势按 created_at 区间查流水；没有这条索引时只能全表扫，
            -- 而该表是滚动表，扫全表既慢又容易被误读成数据丢失。
            CREATE INDEX IF NOT EXISTS idx_gateway_logs_created ON gateway_request_logs(created_at);
            ",
        )?;
        conn.execute_batch(
            "DROP INDEX IF EXISTS idx_gateway_logs_id;
             CREATE INDEX IF NOT EXISTS idx_gateway_logs_trace_id ON gateway_request_logs(trace_id);",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE account_pools ADD COLUMN stats_date TEXT",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE pool_model_policies ADD COLUMN default_thinking TEXT",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE plugin_states ADD COLUMN migrated_from_v1 INTEGER NOT NULL DEFAULT 0",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE plugin_states ADD COLUMN permissions TEXT NOT NULL DEFAULT '[]'",
        )?;
        // 老数据默认视为“已添加”，避免升级后内置插件集体消失。
        exec_add_column(
            &conn,
            "ALTER TABLE plugin_states ADD COLUMN added INTEGER NOT NULL DEFAULT 1",
        )?;
        // v0.12 P0-B：扩展网关请求流水明细列 + 永久日聚合表
        for col_sql in [
            "ALTER TABLE gateway_request_logs ADD COLUMN final_account_id TEXT NOT NULL DEFAULT ''",
            "ALTER TABLE gateway_request_logs ADD COLUMN input_tokens INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE gateway_request_logs ADD COLUMN output_tokens INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE gateway_request_logs ADD COLUMN cache_read_tokens INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE gateway_request_logs ADD COLUMN cache_write_tokens INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE gateway_request_logs ADD COLUMN reasoning_tokens INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE gateway_request_logs ADD COLUMN duration_ms INTEGER NOT NULL DEFAULT 0",
            "ALTER TABLE gateway_request_logs ADD COLUMN usage_source TEXT NOT NULL DEFAULT 'unmeasured'",
            // v3：标记路由演练轨迹，使其不进入用量账本回填。
            "ALTER TABLE gateway_request_logs ADD COLUMN is_simulation INTEGER NOT NULL DEFAULT 0",
            // v4：上游明确不统计缓存的请求标记（从命中率分母中剔除）。
            "ALTER TABLE gateway_request_logs ADD COLUMN cache_unknown INTEGER NOT NULL DEFAULT 0",
        ] {
            exec_add_column(&conn, col_sql)?;
        }
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS gateway_usage_daily (
                date                 TEXT NOT NULL,
                tool_id              TEXT NOT NULL DEFAULT '',
                account_id           TEXT NOT NULL DEFAULT '',
                pool_id              TEXT NOT NULL DEFAULT '',
                agent_id             TEXT NOT NULL DEFAULT '',
                model                TEXT NOT NULL DEFAULT '',
                account_label        TEXT NOT NULL DEFAULT '',
                pool_name            TEXT NOT NULL DEFAULT '',
                request_count        INTEGER NOT NULL DEFAULT 0,
                success_count        INTEGER NOT NULL DEFAULT 0,
                failover_count       INTEGER NOT NULL DEFAULT 0,
                failed_count         INTEGER NOT NULL DEFAULT 0,
                measured_count       INTEGER NOT NULL DEFAULT 0,
                cache_eligible_count INTEGER NOT NULL DEFAULT 0,
                cache_unknown_count  INTEGER NOT NULL DEFAULT 0,
                cache_unknown_tokens INTEGER NOT NULL DEFAULT 0,
                input_tokens         INTEGER NOT NULL DEFAULT 0,
                output_tokens        INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens    INTEGER NOT NULL DEFAULT 0,
                cache_write_tokens   INTEGER NOT NULL DEFAULT 0,
                reasoning_tokens     INTEGER NOT NULL DEFAULT 0,
                ttft_sum_ms          INTEGER NOT NULL DEFAULT 0,
                ttft_count           INTEGER NOT NULL DEFAULT 0,
                ttft_hist_json       TEXT NOT NULL DEFAULT '[0,0,0,0,0,0,0,0,0,0]',
                gen_output_tokens    INTEGER NOT NULL DEFAULT 0,
                gen_duration_ms      INTEGER NOT NULL DEFAULT 0,
                estimated_tokens     INTEGER NOT NULL DEFAULT 0,
                updated_at           TEXT NOT NULL,
                PRIMARY KEY (date, tool_id, account_id, pool_id, agent_id, model)
            );
            CREATE INDEX IF NOT EXISTS idx_usage_daily_date ON gateway_usage_daily(date DESC);
            ",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE gateway_usage_daily ADD COLUMN estimated_tokens INTEGER NOT NULL DEFAULT 0",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE gateway_usage_daily ADD COLUMN cache_unknown_count INTEGER NOT NULL DEFAULT 0",
        )?;
        exec_add_column(
            &conn,
            "ALTER TABLE gateway_usage_daily ADD COLUMN cache_unknown_tokens INTEGER NOT NULL DEFAULT 0",
        )?;
        // v6：额度预警与恢复回切通知的周期去重表（独立于主 DDL 块，避免扰动 i18n 基线哈希）。
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS quota_alert_dedup (
                dedup_key TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                triggered_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_quota_alert_dedup_triggered
                ON quota_alert_dedup(triggered_at);
            ",
        )?;
        if prior_version < 5 {
            // 归一化存量 quota_snapshots.fetched_at 为标准 UTC RFC3339（...Z），
            // 确保去掉 julianday(...) 后字典序仍严格等价于时间序，从而直接命中 idx_quota_account。
            let non_utc: Vec<(String, String)> = {
                let mut stmt = conn.prepare(
                    "SELECT id, fetched_at FROM quota_snapshots WHERE fetched_at NOT LIKE '%Z'",
                )?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                rows
            };
            for (id, raw) in non_utc {
                if let Ok(dt) = DateTime::parse_from_rfc3339(&raw) {
                    let norm = dt
                        .with_timezone(&Utc)
                        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
                    let _ = conn.execute(
                        "UPDATE quota_snapshots SET fetched_at = ?1 WHERE id = ?2",
                        params![norm, id],
                    );
                }
            }
        }
        usage::backfill_usage_daily_from_logs(&mut conn)?;
        // 豆包「设备每日一次 / 当日被拒」标记已废弃：官方规则是按账号每天一次，
        // 这两类 key（`doubaowork_claim_reject:<id>` 与
        // `daily_claim_device_limit:doubaowork:*`）不再有任何读取点。
        // 启动时清一次，避免老版本留下的行永久占着 KV 表。
        let _ = conn.execute(
            "DELETE FROM app_settings
             WHERE key LIKE 'doubaowork_claim_reject:%'
                OR key LIKE 'daily_claim_device_limit:doubaowork:%'",
            [],
        );
        if prior_version < 2 {
            // v2：缓存命中率只统计上游确实返回缓存分项的请求。
            // 旧版把「已计量且有输入」都算作可统计，Trae 等不返回缓存分项的上游
            // 会被展示成真实 0% 命中并触发低命中告警；历史聚合没有逐请求标记，
            // 对整行缓存读/写均为 0 的记录清零 eligibility，让面板显示不可计算。
            conn.execute(
                "UPDATE gateway_usage_daily
                 SET cache_eligible_count = 0
                 WHERE cache_eligible_count > 0
                   AND cache_read_tokens = 0
                   AND cache_write_tokens = 0",
                [],
            )?;
        }
        if prior_version < 4 {
            // v4：缓存读写均为 0 的历史行属于「上游不统计缓存」（Trae CN / WorkBuddy
            // 等恒 0 上游，以及压根未返回缓存分项的上游），单列 unknown 并从命中率
            // 分母剔除。必须在 v2 之后执行：v2 已把零缓存行的 eligible 清零，这里
            // 才能统一接管所有厂商（含 v1 直接升上来的非 Trae 行）。
            conn.execute(
                "UPDATE gateway_usage_daily
                 SET cache_unknown_count = measured_count,
                     cache_unknown_tokens = input_tokens + cache_read_tokens + cache_write_tokens,
                     cache_eligible_count = 0
                 WHERE measured_count > 0
                   AND (input_tokens + cache_read_tokens + cache_write_tokens) > 0
                   AND cache_read_tokens = 0
                   AND cache_write_tokens = 0",
                [],
            )?;
            conn.execute(
                "UPDATE gateway_request_logs
                 SET cache_unknown = 1
                 WHERE usage_source = 'measured'
                   AND (input_tokens + cache_read_tokens + cache_write_tokens) > 0
                   AND cache_read_tokens = 0
                   AND cache_write_tokens = 0",
                [],
            )?;
        }
        Ok(())
    }

    pub fn upsert_account(
        &self,
        master_key: &[u8; 32],
        label_override: Option<&str>,
        envelope: &CredentialEnvelope,
    ) -> Result<AccountSummary, StorageError> {
        let now = Utc::now().to_rfc3339();
        let uid_hash = crypto::compute_uid_hash_hmac(master_key, &envelope.tool_id, &envelope.uid);

        let conn = self.conn();
        // 账号写入与新号自动入池必须在同一事务里：账号行已 INSERT 而池成员行
        // 还没写完时崩溃，新号会一直缺席已配置的号池（下次导入同号走 UPDATE 分支
        // 不会重试入池）。查询/合并可以先于事务进行（只读），事务从首个写入前开启。
        let tx = conn.unchecked_transaction()?;

        let by_hash: Option<(String, String, Vec<u8>)> = tx
            .query_row(
                "SELECT id, label, encrypted_credential FROM accounts WHERE tool_id = ?1 AND uid_hash = ?2",
                params![envelope.tool_id, uid_hash],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;

        // 真实 UID 首次到来时，旧行存的是 HMAC(合成 fallback uid)，按 uid_hash 永远查不到。
        // 若此时直接 INSERT，就会多出一条重复账号（两条都进号池候选，旧凭据还会引发上游 401）。
        // 用「同一份凭据」做身份证据把它找回来，走合并分支把 uid_hash 升级成真实 UID。
        let existing = match by_hash {
            Some(row) => Some(row),
            None if !CredentialEnvelope::is_fallback_uid(&envelope.uid) => {
                self.find_fallback_row_by_credential_locked(&tx, master_key, envelope)?
            }
            None => None,
        };

        let account_id = match existing {
            Some((id, stored_label, old_blob)) => {
                let aad = crypto::credential_aad(&envelope.tool_id, &id);
                let old_env = crypto::decrypt_credential(master_key, &aad, &old_blob).ok();
                let mut merged = match &old_env {
                    Some(old_env) => old_env.merge_from(envelope),
                    None => envelope.clone(),
                };
                // 码道：本机快照 + OAuth 授权重新导入时，合并会保留快照形态，
                // 「独立授权」标记只存在于 incoming 的 extra 里；不补回来账号会一直是
                // 只读凭据（不参与网关），用户会以为授权没生效。
                if merged.tool_id == "codearts" && incoming_codearts_isolated(envelope) {
                    if let CredentialPayload::LocalSnapshot { files } = &mut merged.payload {
                        if !files.contains_key(ISOLATED_OAUTH_MARKER_FILE) {
                            let marker = serde_json::json!({
                                "mode": "isolated_oauth",
                                "authorized_at": now,
                            });
                            if let Ok(bytes) = serde_json::to_vec(&marker) {
                                files.insert(ISOLATED_OAUTH_MARKER_FILE.to_string(), {
                                    use base64::Engine as _;
                                    base64::engine::general_purpose::STANDARD.encode(bytes)
                                });
                            }
                        }
                    }
                }
                let uid_masked = crypto::mask_uid(&merged.uid);
                let email_masked = merged.display_email.as_deref().map(crypto::mask_email);
                let encrypted_cred = crypto::encrypt_credential(master_key, &aad, &merged)?;
                let caps = merged.account_capabilities();
                let (cred_expires_at, renewal_mode) = merged.renewal_metadata();
                let (dev_masked, dev_type) = merged
                    .device_identity()
                    .map(|(m, t)| (Some(m), t))
                    .unwrap_or((None, None));

                // 若旧 label 只是“自动生成”（等于旧默认昵称/UID脱敏），允许在本次拿到更准确的
                // 昵称/邮箱后刷新；用户自定义的备注（与之不同）则保持不变。
                let new_default = default_account_label(&merged);
                let label_was_auto = old_env
                    .as_ref()
                    .map(|e| stored_label == default_account_label(e))
                    .unwrap_or(false);
                let effective_label: String = match label_override {
                    Some(lo) => lo.to_string(),
                    None => {
                        if label_was_auto && !new_default.is_empty() {
                            new_default.clone()
                        } else {
                            stored_label
                        }
                    }
                };
                let (label_key, label_params) = auto_label_meta(
                    &effective_label,
                    &merged.tool_id,
                    label_was_auto && label_override.is_none(),
                );
                let account_name = (!new_default.is_empty()).then_some(new_default);

                let incoming_has_token = envelope.account_capabilities().has_api_token;
                let status_sql = if incoming_has_token {
                    "CASE WHEN status IN ('disabled', 'risk_paused') THEN status ELSE 'active' END"
                } else {
                    "CASE WHEN status IN ('disabled', 'risk_paused', 'expired') THEN status ELSE 'active' END"
                };
                let update_sql = format!(
                    "UPDATE accounts
                     SET label = ?1, account_name = ?2, uid_masked = ?3, email_masked = ?4,
                         status = {status_sql},
                         encrypted_credential = ?5, has_local_snapshot = ?6, has_api_token = ?7,
                         device_id_masked = ?8, device_type = ?9,
                         credential_expires_at = ?10, renewal_mode = ?11, updated_at = ?12,
                         uid_hash = ?14, label_key = ?15, label_params_json = ?16
                     WHERE id = ?13"
                );
                // uid_hash 必须跟随合并后的权威 uid 同步刷新：否则某账号曾以 fallback UID 落库、
                // 之后以真实 UID 再次导入时，查找键 (tool_id, uid_hash) 仍匹配不到旧行，
                // 会走 INSERT 生成重复账号。这里与 uid_masked 一致地取 merged.uid。
                let merged_uid_hash =
                    crypto::compute_uid_hash_hmac(master_key, &merged.tool_id, &merged.uid);
                tx.execute(
                    &update_sql,
                    params![
                        effective_label,
                        account_name,
                        uid_masked,
                        email_masked,
                        encrypted_cred,
                        caps.has_local_snapshot as i64,
                        caps.has_api_token as i64,
                        dev_masked,
                        dev_type,
                        cred_expires_at,
                        renewal_mode,
                        now,
                        id,
                        merged_uid_hash,
                        label_key,
                        label_params
                    ],
                )?;
                id
            }
            None => {
                let id = Uuid::new_v4().to_string();
                let default_label = default_account_label(envelope);
                let label = label_override.unwrap_or(&default_label);
                let (label_key, label_params) =
                    auto_label_meta(label, &envelope.tool_id, label_override.is_none());
                let account_name = (!default_label.is_empty()).then_some(default_label.as_str());
                let uid_masked = crypto::mask_uid(&envelope.uid);
                let email_masked = envelope.display_email.as_deref().map(crypto::mask_email);
                let aad = crypto::credential_aad(&envelope.tool_id, &id);
                let encrypted_cred = crypto::encrypt_credential(master_key, &aad, envelope)?;
                let caps = envelope.account_capabilities();
                let (cred_expires_at, renewal_mode) = envelope.renewal_metadata();
                let (dev_masked, dev_type) = envelope
                    .device_identity()
                    .map(|(m, t)| (Some(m), t))
                    .unwrap_or((None, None));

                tx.execute(
                    "INSERT INTO accounts (
                        id, tool_id, label, account_name, uid_masked, uid_hash, email_masked,
                        status, is_active_on_client, has_local_snapshot, has_api_token,
                        device_id_masked, device_type,
                        encrypted_credential, last_claimed_at,
                        credential_expires_at, renewal_mode, created_at, updated_at,
                        label_key, label_params_json
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', 0, ?8, ?9, ?10, ?11, ?12, NULL, ?13, ?14, ?15, ?15, ?16, ?17)",
                    params![
                        id,
                        envelope.tool_id,
                        label,
                        account_name,
                        uid_masked,
                        uid_hash,
                        email_masked,
                        caps.has_local_snapshot as i64,
                        caps.has_api_token as i64,
                        dev_masked,
                        dev_type,
                        encrypted_cred,
                        cred_expires_at,
                        renewal_mode,
                        now,
                        label_key,
                        label_params
                    ],
                )?;

                // 自动将新授权/导入的订阅账号同步加入已配置了同工具的号池，继承该工具的模型集合，
                // 避免新号添加后在 Agent 方案中不参与调度。
                let mut pool_stmt = tx.prepare(
                    "SELECT pm.pool_id, pm.supported_models_json, pm.tier
                     FROM pool_members pm
                     JOIN accounts a ON a.id = pm.account_id
                     WHERE a.tool_id = ?1
                     ORDER BY pm.pool_id, pm.priority",
                )?;
                let pool_rows: Vec<(String, String, String)> = pool_stmt
                    .query_map(params![envelope.tool_id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                drop(pool_stmt);

                let mut grouped: Vec<(String, Vec<String>, String)> = Vec::new();
                for (pool_id, models_json, tier) in pool_rows {
                    let models: Vec<String> =
                        serde_json::from_str(&models_json).unwrap_or_default();
                    match grouped.last_mut() {
                        Some(last) if last.0 == pool_id => {
                            for model in models {
                                if !last.1.contains(&model) {
                                    last.1.push(model);
                                }
                            }
                        }
                        _ => grouped.push((pool_id, models, tier)),
                    }
                }
                for (pool_id, models, tier) in grouped {
                    let max_prio: i64 = tx.query_row(
                        "SELECT COALESCE(MAX(priority), 0) FROM pool_members WHERE pool_id = ?1",
                        params![pool_id],
                        |r| r.get(0),
                    )?;
                    let pm_id = format!("pm-{}", &Uuid::new_v4().simple().to_string()[..10]);
                    let supported_models_json = serde_json::to_string(&models)?;
                    tx.execute(
                        "INSERT OR IGNORE INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1)",
                        params![
                            pm_id,
                            pool_id,
                            id,
                            supported_models_json,
                            tier,
                            max_prio + 1
                        ],
                    )?;
                }
                id
            }
        };

        tx.commit()?;
        // conn guard 必须在此显式释放：tx 借用 conn，guard 到此仍被视作活跃借用，
        // 不 drop 的话下面的 get_account_summary 再次 lock 同一把 Mutex 会自锁死
        // （与 apply_doubaowork_claim_block 的「独立作用域再算提示」同一教训）。
        drop(conn);
        // commit 已成功 = 账号一定建成了。summary 只是回显用的提示数据，若并发
        // 撞上 delete_account（Not Found）之类失败，不应把整个导入判成失败——
        // 调用方按 Err 处理会重试导入，反而制造与刚才并发删除同样的竞态。
        match self.get_account_summary(&account_id) {
            Ok(summary) => Ok(summary),
            Err(err) => {
                eprintln!(
                    "[storage] upsert_account committed but summary readback failed ({err}); \
                     returning minimal summary"
                );
                Ok(AccountSummary {
                    id: account_id.clone(),
                    tool_id: envelope.tool_id.clone(),
                    label: String::new(),
                    label_key: None,
                    label_params: None,
                    account_name: None,
                    uid_masked: String::new(),
                    email_masked: None,
                    status: AccountStatus::Active,
                    is_active_on_client: false,
                    has_local_snapshot: false,
                    has_api_token: true,
                    device_id_masked: None,
                    device_type: None,
                    latest_quota: None,
                    last_claimed_at: None,
                    credential_expires_at: None,
                    renewal_mode: None,
                    updated_at: String::new(),
                })
            }
        }
    }

    pub fn bind_account_credential(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
        label_override: Option<&str>,
        incoming: &CredentialEnvelope,
    ) -> Result<AccountSummary, StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();

        let existing: Option<(String, String, Vec<u8>)> = conn
            .query_row(
                "SELECT tool_id, label, encrypted_credential FROM accounts WHERE id = ?1",
                params![account_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;

        let (existing_tool_id, existing_label, old_blob) =
            existing.ok_or_else(|| StorageError::NotFound(account_id.to_string()))?;

        if existing_tool_id != incoming.tool_id {
            return Err(StorageError::Crypto(format!(
                "凭据工具类型不匹配：期望 {existing_tool_id}，实际 {}",
                incoming.tool_id
            )));
        }

        let old_env = crypto::decrypt_credential(
            master_key,
            &crypto::credential_aad(&incoming.tool_id, account_id),
            &old_blob,
        )?;

        // 双方均为真实 UID 且不一致 → 凭据属于另一个账号，拒绝串号绑定
        let old_uid_real =
            !old_env.uid.trim().is_empty() && !CredentialEnvelope::is_fallback_uid(&old_env.uid);
        let incoming_uid_real =
            !incoming.uid.trim().is_empty() && !CredentialEnvelope::is_fallback_uid(&incoming.uid);
        if old_uid_real && incoming_uid_real && old_env.uid != incoming.uid {
            let incoming_name = incoming
                .display_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("未知账号");
            return Err(StorageError::Crypto(format!(
                "凭据归属不匹配：目标账号 {existing_label}（{}），本机当前账号 {incoming_name}（{}）。已拒绝绑定，请先在客户端切换到目标账号，或在对应账号卡片上操作。",
                crypto::mask_uid(&old_env.uid),
                crypto::mask_uid(&incoming.uid)
            )));
        }

        let incoming_isolated = incoming_codearts_isolated(incoming);
        let mut merged = old_env.merge_from(incoming);
        if merged.tool_id == "codearts" && incoming_isolated {
            if let CredentialPayload::LocalSnapshot { files } = &mut merged.payload {
                if !files.contains_key(ISOLATED_OAUTH_MARKER_FILE) {
                    let marker = serde_json::json!({
                        "mode": "isolated_oauth",
                        "authorized_at": now,
                    });
                    if let Ok(bytes) = serde_json::to_vec(&marker) {
                        files.insert(ISOLATED_OAUTH_MARKER_FILE.to_string(), {
                            use base64::Engine as _;
                            base64::engine::general_purpose::STANDARD.encode(bytes)
                        });
                    }
                }
            }
        }
        let uid_hash = crypto::compute_uid_hash_hmac(master_key, &merged.tool_id, &merged.uid);

        let conflict: Option<String> = conn
            .query_row(
                "SELECT id FROM accounts WHERE tool_id = ?1 AND uid_hash = ?2 AND id != ?3",
                params![merged.tool_id, uid_hash, account_id],
                |row| row.get(0),
            )
            .optional()?;
        if conflict.is_some() {
            return Err(StorageError::Crypto(
                "该凭据对应的账号已绑定在列表中，请勿重复绑定".into(),
            ));
        }

        let uid_masked = crypto::mask_uid(&merged.uid);
        let email_masked = merged.display_email.as_deref().map(crypto::mask_email);
        let aad = crypto::credential_aad(&merged.tool_id, account_id);
        let encrypted_cred = crypto::encrypt_credential(master_key, &aad, &merged)?;
        let caps = merged.account_capabilities();
        let (cred_expires_at, renewal_mode) = merged.renewal_metadata();
        let (dev_masked, dev_type) = merged
            .device_identity()
            .map(|(m, t)| (Some(m), t))
            .unwrap_or((None, None));
        let incoming_has_token = incoming.account_capabilities().has_api_token;
        // 旧的自动生成 label（等于旧默认昵称/脱敏 UID）允许在拿到更准昵称后刷新；自定义备注保持。
        let label_was_auto = existing_label == default_account_label(&old_env);
        let new_default = default_account_label(&merged);
        let effective_label: String = match label_override.map(str::trim).filter(|s| !s.is_empty())
        {
            Some(lo) => lo.to_string(),
            None => {
                if label_was_auto && !new_default.is_empty() {
                    new_default.clone()
                } else {
                    existing_label.clone()
                }
            }
        };
        let account_name = (!new_default.is_empty()).then_some(new_default);

        let (label_key, label_params) = auto_label_meta(
            &effective_label,
            &merged.tool_id,
            label_was_auto && label_override.is_none(),
        );

        let status_sql = if incoming_has_token {
            "CASE WHEN status = 'disabled' THEN 'disabled' ELSE 'active' END"
        } else {
            "CASE WHEN status IN ('disabled', 'risk_paused', 'expired') THEN status ELSE 'active' END"
        };
        let update_sql = format!(
            "UPDATE accounts
             SET label = ?1, account_name = ?2, uid_masked = ?3, uid_hash = ?4, email_masked = ?5,
                 status = {status_sql},
                 encrypted_credential = ?6,
                 has_local_snapshot = ?7, has_api_token = ?8,
                 device_id_masked = ?9, device_type = ?10,
                 credential_expires_at = ?11, renewal_mode = ?12, updated_at = ?13,
                 label_key = ?14, label_params_json = ?15
             WHERE id = ?16"
        );
        conn.execute(
            &update_sql,
            params![
                effective_label,
                account_name,
                uid_masked,
                uid_hash,
                email_masked,
                encrypted_cred,
                caps.has_local_snapshot as i64,
                caps.has_api_token as i64,
                dev_masked,
                dev_type,
                cred_expires_at,
                renewal_mode,
                now,
                label_key,
                label_params,
                account_id
            ],
        )?;

        drop(conn);
        self.get_account_summary(account_id)
    }

    /// 同步账号最新资料（昵称、邮箱）到加密凭据与展示摘要。
    /// 若用户未自定义备注（`label == default_account_label(old_env)`），则同步刷新 `label`；
    /// 若用户手动改过备注，则仅更新底层 `encrypted_credential` 与 `email_masked`，保留自定义备注。
    pub fn sync_account_profile(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
        display_name: Option<&str>,
        display_email: Option<&str>,
    ) -> Result<bool, StorageError> {
        let new_name = display_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let new_email = display_email
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if new_name.is_none() && new_email.is_none() {
            return Ok(false);
        }

        let conn = self.conn();
        let existing: Option<(String, String, Vec<u8>)> = conn
            .query_row(
                "SELECT tool_id, label, encrypted_credential FROM accounts WHERE id = ?1",
                params![account_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((tool_id, existing_label, old_blob)) = existing else {
            return Ok(false);
        };

        let old_env = crypto::decrypt_credential(
            master_key,
            &crypto::credential_aad(&tool_id, account_id),
            &old_blob,
        )?;
        let name_changed = new_name
            .as_ref()
            .is_some_and(|n| old_env.display_name.as_deref() != Some(n.as_str()));
        let email_changed = new_email
            .as_ref()
            .is_some_and(|e| old_env.display_email.as_deref() != Some(e.as_str()));
        if !name_changed && !email_changed {
            return Ok(false);
        }

        let label_was_auto = existing_label == default_account_label(&old_env);
        let mut updated_env = old_env;
        if let Some(n) = new_name {
            updated_env.display_name = Some(n);
        }
        if let Some(e) = new_email {
            updated_env.display_email = Some(e);
        }

        let aad = crypto::credential_aad(&tool_id, account_id);
        let encrypted_cred = crypto::encrypt_credential(master_key, &aad, &updated_env)?;
        let platform_name = default_account_label(&updated_env);
        let effective_label = if label_was_auto {
            platform_name.clone()
        } else {
            existing_label
        };
        let account_name = (!platform_name.is_empty()).then_some(platform_name);
        let email_masked = updated_env.display_email.as_deref().map(crypto::mask_email);
        let now = Utc::now().to_rfc3339();

        let (label_key, label_params) = auto_label_meta(&effective_label, &tool_id, label_was_auto);

        conn.execute(
            "UPDATE accounts
             SET label = ?1, account_name = ?2, email_masked = ?3, encrypted_credential = ?4,
                 updated_at = ?5, label_key = ?6, label_params_json = ?7
             WHERE id = ?8",
            params![
                effective_label,
                account_name,
                email_masked,
                encrypted_cred,
                now,
                label_key,
                label_params,
                account_id
            ],
        )?;
        Ok(true)
    }

    /// 为历史上尚未记录 `account_name` 的账号回填平台原始用户名。
    pub fn backfill_account_names(&self, master_key: &[u8; 32]) -> Result<usize, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, tool_id, encrypted_credential FROM accounts WHERE account_name IS NULL",
        )?;
        let rows: Vec<(String, String, Vec<u8>)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .filter_map(Result::ok)
            .collect();
        drop(stmt);

        let mut updated = 0usize;
        for (id, tool_id, blob) in rows {
            if let Ok(env) = crypto::decrypt_credential(
                master_key,
                &crypto::credential_aad(&tool_id, &id),
                &blob,
            ) {
                let name = default_account_label(&env);
                if !name.is_empty() {
                    let _ = conn.execute(
                        "UPDATE accounts SET account_name = ?1 WHERE id = ?2",
                        params![name, id],
                    );
                    updated += 1;
                }
            }
        }
        Ok(updated)
    }

    /// 设置账号本地别名；若传入空字符串，则自动恢复为该账号当前的平台原用户名。
    pub fn update_account_alias(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
        alias: &str,
    ) -> Result<AccountSummary, StorageError> {
        {
            let conn = self.conn();
            let existing: Option<(String, Vec<u8>)> = conn
                .query_row(
                    "SELECT tool_id, encrypted_credential FROM accounts WHERE id = ?1",
                    params![account_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let (tool_id, blob) =
                existing.ok_or_else(|| StorageError::NotFound(account_id.to_string()))?;
            let env = crypto::decrypt_credential(
                master_key,
                &crypto::credential_aad(&tool_id, account_id),
                &blob,
            )?;
            let platform_name = default_account_label(&env);
            let trimmed = alias.trim();
            let effective_label = if trimmed.is_empty() {
                platform_name.clone()
            } else {
                trimmed.to_string()
            };
            let account_name = (!platform_name.is_empty()).then_some(platform_name);
            let (label_key, label_params) =
                auto_label_meta(&effective_label, &tool_id, trimmed.is_empty());
            let now = Utc::now().to_rfc3339();
            conn.execute(
                "UPDATE accounts SET label = ?1, account_name = ?2, updated_at = ?3, label_key = ?5, label_params_json = ?6 WHERE id = ?4",
                params![effective_label, account_name, now, account_id, label_key, label_params],
            )?;
        }
        self.get_account_summary(account_id)
    }

    pub fn get_account_summary(&self, account_id: &str) -> Result<AccountSummary, StorageError> {
        // 查询收敛在独立作用域（同 list_accounts，避免与 apply 阶段的自锁死）。
        let summary = {
            let conn = self.conn();
            let mut stmt = conn.prepare(
                "SELECT a.id, a.tool_id, a.label, a.uid_masked, a.email_masked, a.status,
                    a.is_active_on_client, a.has_local_snapshot, a.has_api_token,
                    a.last_claimed_at, a.updated_at,
                    q.plan_name, q.claim_status, q.buckets_json, q.fetched_at, a.device_id_masked, a.device_type,
                    a.credential_expires_at, a.renewal_mode, a.account_name, a.label_key, a.label_params_json
             FROM accounts a
             LEFT JOIN quota_snapshots q ON q.id = (
                 SELECT q2.id FROM quota_snapshots q2
                 WHERE q2.account_id = a.id
                 ORDER BY julianday(q2.fetched_at) DESC, q2.fetched_at DESC, q2.rowid DESC
                 LIMIT 1
             )
             WHERE a.id = ?1",
            )?;

            stmt.query_row(params![account_id], map_account_row)
                .optional()?
                .ok_or_else(|| StorageError::NotFound(account_id.to_string()))?
        };
        Ok(summary)
    }

    pub fn list_accounts(
        &self,
        tool_id: Option<&str>,
    ) -> Result<Vec<AccountSummary>, StorageError> {
        let results = {
            let conn = self.conn();
            let mut results: Vec<AccountSummary> = Vec::new();

            if let Some(tid) = tool_id {
                let mut stmt = conn.prepare(
                "SELECT a.id, a.tool_id, a.label, a.uid_masked, a.email_masked, a.status,
                        a.is_active_on_client, a.has_local_snapshot, a.has_api_token,
                        a.last_claimed_at, a.updated_at,
                        q.plan_name, q.claim_status, q.buckets_json, q.fetched_at, a.device_id_masked, a.device_type,
                        a.credential_expires_at, a.renewal_mode, a.account_name, a.label_key, a.label_params_json
                 FROM accounts a
                 LEFT JOIN quota_snapshots q ON q.id = (
                     SELECT q2.id FROM quota_snapshots q2
                     WHERE q2.account_id = a.id
                     ORDER BY julianday(q2.fetched_at) DESC, q2.fetched_at DESC, q2.rowid DESC
                     LIMIT 1
                 )
                 WHERE a.tool_id = ?1
                 ORDER BY a.is_active_on_client DESC, julianday(a.created_at) ASC, a.rowid ASC",
            )?;
                let rows = stmt.query_map(params![tid], map_account_row)?;
                for row in rows {
                    results.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                "SELECT a.id, a.tool_id, a.label, a.uid_masked, a.email_masked, a.status,
                        a.is_active_on_client, a.has_local_snapshot, a.has_api_token,
                        a.last_claimed_at, a.updated_at,
                        q.plan_name, q.claim_status, q.buckets_json, q.fetched_at, a.device_id_masked, a.device_type,
                        a.credential_expires_at, a.renewal_mode, a.account_name, a.label_key, a.label_params_json
                 FROM accounts a
                 LEFT JOIN quota_snapshots q ON q.id = (
                     SELECT q2.id FROM quota_snapshots q2
                     WHERE q2.account_id = a.id
                     ORDER BY julianday(q2.fetched_at) DESC, q2.fetched_at DESC, q2.rowid DESC
                     LIMIT 1
                 )
                 ORDER BY a.tool_id ASC, a.is_active_on_client DESC, julianday(a.created_at) ASC, a.rowid ASC",
            )?;
                let rows = stmt.query_map([], map_account_row)?;
                for row in rows {
                    results.push(row?);
                }
            }

            results
        };

        Ok(results)
    }

    /// 按「同一份凭据」查找仍是 fallback uid 的旧行。
    ///
    /// 归因：`upsert_account` 按 `(tool_id, uid_hash)` 查行，而 fallback 行存的是
    /// HMAC(合成 uid)。真实 UID 到来时必然查不到 → 走 INSERT 生成重复账号；
    /// 同时 UPDATE 里的 `uid_hash = ?14` 只在「已按该 hash 查到行」时才执行，那时
    /// merged.uid ≡ 入参 uid，所以那条「刷新 uid_hash」的修复实际是空操作。
    ///
    /// 这里用凭据本身作身份证据：同一工具下解密各行，`access_token` 完全一致、
    /// 且旧行仍是 fallback uid 的，视为同一条账号记录。多个候选时不猜（返回 None）。
    fn find_fallback_row_by_credential_locked(
        &self,
        conn: &rusqlite::Connection,
        master_key: &[u8; 32],
        incoming: &CredentialEnvelope,
    ) -> Result<Option<(String, String, Vec<u8>)>, StorageError> {
        let CredentialPayload::Token { access_token, .. } = &incoming.payload else {
            // 快照类凭据没有可比的短凭据，保守跳过（宁可新增也不误合并）
            return Ok(None);
        };
        if access_token.trim().is_empty() {
            return Ok(None);
        }
        let mut stmt = conn
            .prepare("SELECT id, label, encrypted_credential FROM accounts WHERE tool_id = ?1")?;
        let rows = stmt
            .query_map(params![incoming.tool_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;

        let mut hit: Option<(String, String, Vec<u8>)> = None;
        for (id, label, blob) in rows {
            let aad = crypto::credential_aad(&incoming.tool_id, &id);
            let Ok(old) = crypto::decrypt_credential(master_key, &aad, &blob) else {
                continue;
            };
            if !CredentialEnvelope::is_fallback_uid(&old.uid) {
                continue;
            }
            let CredentialPayload::Token {
                access_token: old_token,
                ..
            } = &old.payload
            else {
                continue;
            };
            if old_token == access_token {
                if hit.is_some() {
                    // 多行同凭据：数据已经异常，不在这里猜
                    return Ok(None);
                }
                hit = Some((id, label, blob));
            }
        }
        Ok(hit)
    }

    /// 按真实 UID 查找已存在的账号（用于关联本机前的归属预检）
    pub fn find_account_id_by_uid(
        &self,
        master_key: &[u8; 32],
        tool_id: &str,
        uid: &str,
    ) -> Result<Option<(String, String)>, StorageError> {
        let conn = self.conn();
        let uid_hash = crypto::compute_uid_hash_hmac(master_key, tool_id, uid);
        let found = conn
            .query_row(
                "SELECT id, label FROM accounts WHERE tool_id = ?1 AND uid_hash = ?2",
                params![tool_id, uid_hash],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(found)
    }

    pub fn get_account_credential(
        &self,
        master_key: &[u8; 32],
        account_id: &str,
    ) -> Result<(AccountSummary, CredentialEnvelope), StorageError> {
        let summary = self.get_account_summary(account_id)?;
        let blob: Vec<u8> = {
            let conn = self.conn();
            conn.query_row(
                "SELECT encrypted_credential FROM accounts WHERE id = ?1",
                params![account_id],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StorageError::NotFound(account_id.to_string()))?
        };

        let aad = crypto::credential_aad(&summary.tool_id, account_id);
        let envelope = match crypto::decrypt_credential(master_key, &aad, &blob) {
            Ok(env) => env,
            Err(e) => {
                // 解密失败不等于凭据过期：可能是主密钥不匹配或数据损坏，
                // 静默标记 Expired 会掩盖密钥事故并误导用户重新授权
                return Err(StorageError::Crypto(format!(
                    "{} ({}): 凭据解密失败（主密钥不匹配或数据损坏），请检查密钥状态后重试 ({e})",
                    summary.label, summary.uid_masked
                )));
            }
        };
        Ok((summary, envelope))
    }

    /// 一次性迁移：旧版明文 PII 标签（含复合标签）与历史日志分页脱敏；
    /// 仅在存在待迁移记录时创建 0600 临时备份，事务提交后清理明文备份文件并写入完成标记
    /// 将历史无盐 `SHA-256(tool_id:uid)` 的 `uid_hash` 一次性平滑升级为
    /// `HMAC-SHA256(master_key, tool_id:uid)`。
    ///
    /// 以 `app_settings.storage.uid_hash_algo` 标记保证幂等：新装库（无账号）
    /// 首次也会打标，避免后续误重算；旧库逐行解密 `encrypted_credential` 取真实
    /// uid 重算哈希（新旧哈希对同一 (tool_id, uid) 为双射，不会引入唯一冲突）。
    pub fn migrate_uid_hash(&self, master_key: &[u8; 32]) -> Result<(), StorageError> {
        const FLAG: &str = "storage.uid_hash_algo";
        const ALGO: &str = "hmac-sha256-v1";
        if self.get_setting(FLAG)?.as_deref() == Some(ALGO) {
            return Ok(());
        }

        let (updates, failed_any): (Vec<(String, String)>, bool) = {
            let conn = self.conn();
            let mut stmt =
                conn.prepare("SELECT id, tool_id, uid_hash, encrypted_credential FROM accounts")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;

            let mut updates = Vec::new();
            let mut failed_any = false;
            for (id, tool_id, stored_hash, blob) in rows {
                let env = match crypto::decrypt_credential(
                    master_key,
                    &crypto::credential_aad(&tool_id, &id),
                    &blob,
                ) {
                    Ok(env) => env,
                    // 无法解密的密文保持原样，且不写完成标记，待恢复/主密钥就绪后重试。
                    Err(_) => {
                        failed_any = true;
                        continue;
                    }
                };
                let new_hash = crypto::compute_uid_hash_hmac(master_key, &tool_id, &env.uid);
                if stored_hash != new_hash {
                    updates.push((id, new_hash));
                }
            }
            (updates, failed_any)
        };

        if !updates.is_empty() {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            {
                let mut upd = tx.prepare("UPDATE accounts SET uid_hash = ?1 WHERE id = ?2")?;
                for (id, new_hash) in &updates {
                    upd.execute(params![new_hash, id])?;
                }
            }
            tx.commit()?;
        }
        if !failed_any {
            self.set_setting(FLAG, ALGO)?;
        }
        Ok(())
    }

    /// 旧格式（无 AAD）密文的账号 id 列表设置键。
    ///
    /// 迁移时解密失败的行无法重封装，会**永久**停留在「解密忽略 AAD」的兼容路径上，
    /// 即跨账号密文移植仍可成功。此处显式记录这些行，供启动告警与后续重试，
    /// 而不是静默 `continue` 后假装迁移完成。
    const LEGACY_CRED_IDS_KEY: &str = "storage.cred_aad_legacy_ids";

    /// 返回仍未升级到 AAD 格式的账号 id（供启动告警与 UI 提示）。
    pub fn legacy_aad_account_ids(&self) -> Vec<String> {
        self.get_setting(Self::LEGACY_CRED_IDS_KEY)
            .ok()
            .flatten()
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
            .unwrap_or_default()
    }

    pub fn migrate_credential_aad(&self, master_key: &[u8; 32]) -> Result<(), StorageError> {
        const FLAG: &str = "storage.cred_aad";
        const ALGO: &str = "aad-v1";
        let already_done = self.get_setting(FLAG)?.as_deref() == Some(ALGO);
        // 已完成迁移也要重试此前失败的行（可能因临时密钥问题失败）
        if already_done && self.legacy_aad_account_ids().is_empty() {
            return Ok(());
        }

        let (updates, failed_ids): (Vec<(String, Vec<u8>)>, Vec<String>) = {
            let conn = self.conn();
            let mut stmt =
                conn.prepare("SELECT id, tool_id, encrypted_credential FROM accounts")?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;

            let mut updates = Vec::new();
            let mut failed_ids = Vec::new();
            for (id, tool_id, blob) in rows {
                if crypto::is_aad_sealed(&blob) {
                    continue;
                }
                let aad = crypto::credential_aad(&tool_id, &id);
                let env = match crypto::decrypt_credential(master_key, &aad, &blob) {
                    Ok(env) => env,
                    Err(_) => {
                        // 记录而非静默跳过：该行仍处于「AAD 可被绕过」状态
                        failed_ids.push(id);
                        continue;
                    }
                };
                let new_blob = crypto::encrypt_credential(master_key, &aad, &env)?;
                updates.push((id, new_blob));
            }
            (updates, failed_ids)
        };

        if !updates.is_empty() {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            {
                let mut upd =
                    tx.prepare("UPDATE accounts SET encrypted_credential = ?1 WHERE id = ?2")?;
                for (id, blob) in &updates {
                    upd.execute(params![blob, id])?;
                }
            }
            tx.commit()?;
        }
        // 记录仍未升级的行：这些行仍可被跨账号密文移植解密，启动时会据此告警，
        // 且下次启动继续尝试重封装。
        //
        // 顺序很重要：先写清单，**最后**才写完成标记。反过来写的话，两次 set_setting
        // 之间一旦进程被杀，完成标记已是「已迁移」而清单还是旧值（可能为空），下次启动
        // 会走 `already_done && 清单为空` 的早退分支，这些行就永久停留在「AAD 可被绕过」
        // 的兼容路径上，且不再告警。
        let failed_json = serde_json::to_string(&failed_ids)?;
        self.set_setting(Self::LEGACY_CRED_IDS_KEY, &failed_json)?;
        self.set_setting(FLAG, ALGO)?;
        Ok(())
    }

    pub fn migrate_legacy_pii(&self, master_key: &[u8; 32]) -> Result<(), StorageError> {
        self.migrate_legacy_pii_params()?;
        const FLAG: &str = "migration.pii_v1";
        if self.get_setting(FLAG)?.is_some() {
            return Ok(());
        }

        let (account_updates, log_updates) = {
            let conn = self.conn();
            let mut acc_stmt =
                conn.prepare("SELECT id, tool_id, label, encrypted_credential FROM accounts")?;
            let acc_rows = acc_stmt
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Vec<u8>>(3)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()?;

            let mut acc_updates = Vec::new();
            for (id, tool_id, label, blob) in acc_rows {
                let mut new_label = crypto::sanitize_log_message(&label);
                if let Ok(env) = crypto::decrypt_credential(
                    master_key,
                    &crypto::credential_aad(&tool_id, &id),
                    &blob,
                ) {
                    if !env.uid.trim().is_empty() && new_label == env.uid {
                        new_label = crypto::mask_uid(&env.uid);
                    }
                }
                if new_label != label {
                    acc_updates.push((id, new_label));
                }
            }

            let mut lg_updates = Vec::new();
            let mut last_id = 0i64;
            let mut log_stmt = conn.prepare(
                "SELECT id, message_sanitized FROM action_logs WHERE id > ?1 ORDER BY id ASC LIMIT 500",
            )?;
            loop {
                let batch = log_stmt
                    .query_map(params![last_id], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                if batch.is_empty() {
                    break;
                }
                for (id, msg) in batch {
                    last_id = id;
                    let sanitized = crypto::sanitize_log_message(&msg);
                    if sanitized != msg {
                        lg_updates.push((id, sanitized));
                    }
                }
            }

            (acc_updates, lg_updates)
        };

        if account_updates.is_empty() && log_updates.is_empty() {
            self.set_setting(FLAG, "\"done\"")?;
            return Ok(());
        }

        let backup = self.db_path.with_extension("db.pre-pii-migration.bak");
        let created_backup = if !backup.exists() && self.db_path.exists() {
            // 先以 0o600 创建空备份文件再写入，避免默认 umask 产生短暂全局可读窗口。
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                let _ = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&backup)
                    .map_err(|e| {
                        StorageError::Crypto(format!(
                            "ERR_STORAGE_MIGRATION_BACKUP_FILE_FAILED|{e}"
                        ))
                    })?;
            }
            // 改用 SQLite 在线 Backup API 生成一致性快照（含 WAL 状态），
            // 避免 WAL 模式下直接 fs::copy 主库文件造成快照不一致/丢 WAL 页。
            let conn = self.conn();
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
            let backup_res = (|| -> Result<(), StorageError> {
                let mut dest = Connection::open(&backup).map_err(|e| {
                    StorageError::Crypto(format!("ERR_STORAGE_MIGRATION_BACKUP_DB_FAILED|{e}"))
                })?;
                let backup_op = rusqlite::backup::Backup::new(&conn, &mut dest).map_err(|e| {
                    StorageError::Crypto(format!("ERR_STORAGE_MIGRATION_BACKUP_INIT_FAILED|{e}"))
                })?;
                backup_op
                    .run_to_completion(1024, std::time::Duration::ZERO, None)
                    .map_err(|e| {
                        StorageError::Crypto(format!(
                            "ERR_STORAGE_MIGRATION_BACKUP_COPY_FAILED|{e}"
                        ))
                    })?;
                Ok(())
            })();
            if let Err(e) = backup_res {
                let _ = std::fs::remove_file(&backup);
                return Err(e);
            }
            true
        } else {
            false
        };

        // 单事务原子提交数据迁移与完成标记；若事务失败会自动回滚，清理临时备份避免遗留未脱敏数据
        let tx_res: Result<(), StorageError> = (|| {
            let mut conn = self.conn();
            let tx = conn.transaction()?;
            for (id, new_label) in account_updates {
                tx.execute(
                    "UPDATE accounts SET label = ?1 WHERE id = ?2",
                    params![new_label, id],
                )?;
            }
            for (id, sanitized) in log_updates {
                tx.execute(
                    "UPDATE action_logs SET message_sanitized = ?1 WHERE id = ?2",
                    params![sanitized, id],
                )?;
            }
            let now = Utc::now().to_rfc3339();
            tx.execute(
                "INSERT INTO app_settings (key, value_json, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![FLAG, "\"done\"", now],
            )?;
            tx.commit()?;
            Ok(())
        })();

        if created_backup || backup.exists() {
            let _ = std::fs::remove_file(&backup);
        }
        tx_res
    }

    /// 一次性存量清理：`action_logs.message_params` 中的邮箱/手机号/令牌脱敏。
    pub fn migrate_legacy_pii_params(&self) -> Result<(), StorageError> {
        const FLAG: &str = "migration.pii_params_v1";
        if self.get_setting(FLAG)?.is_some() {
            return Ok(());
        }

        let updates = {
            let conn = self.conn();
            let mut updates = Vec::new();
            let mut last_id = 0i64;
            let mut stmt = conn.prepare(
                "SELECT id, message_params FROM action_logs WHERE message_params IS NOT NULL AND id > ?1 ORDER BY id ASC LIMIT 500",
            )?;
            loop {
                let batch = stmt
                    .query_map(params![last_id], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                if batch.is_empty() {
                    break;
                }
                for (id, raw) in batch {
                    last_id = id;
                    let sanitized = logs::sanitize_message_params_json(&raw);
                    if sanitized != raw {
                        updates.push((id, sanitized));
                    }
                }
            }
            updates
        };

        let mut conn = self.conn();
        let tx = conn.transaction()?;
        for (id, sanitized) in updates {
            tx.execute(
                "UPDATE action_logs SET message_params = ?1 WHERE id = ?2",
                params![sanitized, id],
            )?;
        }
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "INSERT INTO app_settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![FLAG, "\"done\"", now],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 取最近若干条账号密文样本，用于主密钥多样本容错校验。
    /// 查询失败必须向上传播（Fail-Closed），不得与"没有账号"混淆
    /// 取若干条凭据密文样本及其 AAD（`tool_id:account_id`），用于启动期主密钥校验。
    pub fn credential_sample_blobs(
        &self,
        limit: usize,
    ) -> Result<Vec<crypto::AadBlob>, StorageError> {
        let conn = self.conn();
        let lim = limit.max(1) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, tool_id, encrypted_credential FROM accounts ORDER BY updated_at DESC, rowid DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![lim], |row| {
                let id: String = row.get(0)?;
                let tool_id: String = row.get(1)?;
                let blob: Vec<u8> = row.get(2)?;
                Ok((crypto::credential_aad(&tool_id, &id), blob))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 严格解析 `key_id` 文件内容。
    ///
    /// 只有「32 位小写十六进制」才被视为有效指纹；空文件、截断内容、编码损坏、
    /// 写入中途断电留下的半截数据一律返回 `None`，按「指纹缺失」处理。
    /// 这避免了把损坏文件误判成「指纹冲突」而拒绝启动（密钥其实完全正确）。
    pub(crate) fn parse_key_fingerprint(raw: &str) -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.len() == 32 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
            Some(trimmed.to_ascii_lowercase())
        } else {
            None
        }
    }

    /// 原子写入 `key_id`：同目录临时文件 + `fsync` + `rename`。
    ///
    /// 直接 `fs::write` 在断电/崩溃时会留下空文件或截断内容，随后被误判为指纹冲突。
    /// 临时文件以 `0600` 创建，`rename` 在同一文件系统内是原子的，因此读者要么看到
    /// 旧内容，要么看到完整新内容，不会看到中间态。
    fn write_key_fingerprint_atomic(
        data_dir: &Path,
        fingerprint: &str,
    ) -> Result<(), StorageError> {
        use std::io::Write;

        let path = data_dir.join("key_id");
        let tmp = data_dir.join(format!(".key_id.tmp-{}", Uuid::new_v4()));

        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let write_result = (|| -> std::io::Result<()> {
            let mut file = opts.open(&tmp)?;
            file.write_all(fingerprint.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();

        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(StorageError::Crypto(format!(
                "写入密钥指纹临时文件失败: {e}"
            )));
        }

        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(StorageError::Crypto(format!(
                "ERR_STORAGE_KEY_FINGERPRINT_REPLACE_FAILED|{e}"
            )));
        }

        // rename 后同步目录项，确保崩溃后目录条目也落盘（Unix 有效，Windows 忽略）
        #[cfg(unix)]
        {
            if let Ok(dir) = std::fs::File::open(data_dir) {
                let _ = dir.sync_all();
            }
        }

        Ok(())
    }

    /// 启动时校验主密钥指纹与多条密文样本；首次生成或清理孤儿 key_id 前
    /// 必须确认是否存在无法解密的既有账号数据，避免把错误密钥"祝福"为合法密钥
    pub fn verify_or_init_key_fingerprint(
        &self,
        data_dir: &Path,
        master_key: &[u8; 32],
    ) -> Result<(), StorageError> {
        let fingerprint = crypto::key_fingerprint(master_key);
        let path = data_dir.join("key_id");
        let samples = self.credential_sample_blobs(5)?;
        let has_accounts = !samples.is_empty();
        let any_sample_decrypts = samples
            .iter()
            .any(|(aad, blob)| crypto::decrypt_credential(master_key, aad, blob).is_ok());
        let data_dir_str = data_dir.display();

        // 严格解析既有指纹：空文件/截断/非 hex 一律视为「缺失」而非「冲突」，
        // 否则一次写入中断就会让正确的主密钥永久无法启动。
        let existing = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| Self::parse_key_fingerprint(&raw));

        if let Some(existing) = existing {
            if existing == fingerprint {
                if has_accounts && !any_sample_decrypts {
                    return Err(StorageError::Crypto(format!(
                        "key_id 指纹匹配但当前主密钥无法解密任何抽样账号凭据（指纹与数据不一致）。\
                         已拒绝启动，请检查 {data_dir_str}/key_id、{data_dir_str}/master.key 或系统钥匙串后恢复完整备份。"
                    )));
                }
                return Ok(());
            }
            if !has_accounts {
                Self::write_key_fingerprint_atomic(data_dir, &fingerprint)?;
                return Ok(());
            }
            if any_sample_decrypts {
                return Err(StorageError::Crypto(format!(
                    "当前主密钥可以解密既有凭据，但与本地指纹文件冲突：{data_dir_str}/key_id。\
                     已拒绝启动；若刚从备份重建数据库且确认主密钥正确，请清理该 key_id 文件后重试。"
                )));
            }
            return Err(StorageError::Crypto(format!(
                "主密钥与本地密钥指纹 (key_id) 及数据库凭据均不匹配。\
                 已拒绝启动，请从系统钥匙串或 {data_dir_str}/master.key 备份恢复原密钥。"
            )));
        }

        if has_accounts && !any_sample_decrypts {
            return Err(StorageError::Crypto(format!(
                "主密钥无法解密既有账号凭据且缺少密钥指纹记录。\
                 已拒绝启动，请恢复原系统钥匙串条目或 {data_dir_str}/master.key 备份。"
            )));
        }

        Self::write_key_fingerprint_atomic(data_dir, &fingerprint)?;
        Ok(())
    }

    pub fn update_account_status(
        &self,
        account_id: &str,
        status: AccountStatus,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let now = Utc::now().to_rfc3339();
        let status_str = serialize_account_status(&status);
        let affected = conn.execute(
            "UPDATE accounts SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status_str, now, account_id],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound(account_id.to_string()));
        }
        Ok(())
    }

    /// 非用户显式操作（探测/保活/网关/调度失败）写状态时，绝不覆写手动 `disabled` 账号。
    pub fn update_account_status_if_not_disabled(
        &self,
        account_id: &str,
        status: AccountStatus,
    ) -> Result<bool, StorageError> {
        let conn = self.conn();
        let now = Utc::now().to_rfc3339();
        let status_str = serialize_account_status(&status);
        let affected = conn.execute(
            "UPDATE accounts SET status = ?1, updated_at = ?2 WHERE id = ?3 AND status != 'disabled'",
            params![status_str, now, account_id],
        )?;
        Ok(affected > 0)
    }

    pub fn update_account_label(
        &self,
        account_id: &str,
        label: &str,
    ) -> Result<AccountSummary, StorageError> {
        let trimmed = label.trim();
        if trimmed.is_empty() {
            return Err(StorageError::Crypto(
                "ERR_STORAGE_ACCOUNT_NOTE_EMPTY".into(),
            ));
        }
        {
            let conn = self.conn();
            let now = Utc::now().to_rfc3339();
            let affected = conn.execute(
                "UPDATE accounts SET label = ?1, label_key = NULL, label_params_json = NULL, updated_at = ?2 WHERE id = ?3",
                params![trimmed, now, account_id],
            )?;
            if affected == 0 {
                return Err(StorageError::NotFound(account_id.to_string()));
            }
        }
        self.get_account_summary(account_id)
    }

    pub fn mark_account_claimed(
        &self,
        account_id: &str,
        claimed_at: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let now = Utc::now().to_rfc3339();
        conn.execute(
            "UPDATE accounts SET last_claimed_at = ?1, updated_at = ?2 WHERE id = ?3",
            params![claimed_at, now, account_id],
        )?;
        Ok(())
    }

    pub fn set_active_on_client(
        &self,
        tool_id: &str,
        active_account_id: &str,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "UPDATE accounts SET is_active_on_client = 0 WHERE tool_id = ?1",
            params![tool_id],
        )?;
        let affected = tx.execute(
            "UPDATE accounts SET is_active_on_client = 1 WHERE id = ?1 AND tool_id = ?2",
            params![active_account_id, tool_id],
        )?;
        if affected == 0 {
            return Err(StorageError::NotFound(active_account_id.to_string()));
        }
        tx.commit()?;
        Ok(())
    }

    /// 清除某工具下所有账号的“本机使用中”标记（当本机当前登录账号不在库中时使用）
    pub fn clear_active_on_client(&self, tool_id: &str) -> Result<usize, StorageError> {
        let conn = self.conn();
        let affected = conn.execute(
            "UPDATE accounts SET is_active_on_client = 0 WHERE tool_id = ?1 AND is_active_on_client != 0",
            params![tool_id],
        )?;
        Ok(affected)
    }

    /// 查询某工具当前被标记为“本机使用中”的账号 ID
    pub fn get_active_account_id(&self, tool_id: &str) -> Result<Option<String>, StorageError> {
        let conn = self.conn();
        conn.query_row(
            "SELECT id FROM accounts WHERE tool_id = ?1 AND is_active_on_client != 0 LIMIT 1",
            params![tool_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn delete_account(&self, account_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        // `account_discovered_models` 没有外键（历史表结构），不显式清会留下孤儿行：
        // 一是白占空间，二是新增同厂商 Key 时会被「继承模型缓存」的查询捞到，
        // 把已删账号的模型集当成别人的缓存继承过来。`quota_snapshots` / `pool_members`
        // 有 ON DELETE CASCADE，由外键负责。
        tx.execute(
            "DELETE FROM account_discovered_models WHERE account_id = ?1",
            params![account_id],
        )?;
        // 豆包「当日被拒」标记按账号 id 存在 app_settings 里；删号不回收到会让
        // KV 表随「导入-删除」循环无限增长，且新账号碰巧复用 id 时会继承旧阻断。
        tx.execute(
            "DELETE FROM app_settings WHERE key = ?1",
            params![doubaowork_claim_reject_key(account_id)],
        )?;
        let affected = tx.execute("DELETE FROM accounts WHERE id = ?1", params![account_id])?;
        if affected == 0 {
            return Err(StorageError::NotFound(account_id.to_string()));
        }
        tx.commit()?;
        Ok(())
    }

    /// 按工具 ID 批量删除账号（单事务），返回被删除的账号 ID 供调用方清理内存态。
    ///
    /// 与 [`Self::delete_account`] 保持一致的关联清理，避免清理已移除插件时
    /// 中途失败留下「部分账号已删、部分未删」的不可重入状态。
    pub fn delete_accounts_for_tool_ids(
        &self,
        tool_ids: &[String],
    ) -> Result<Vec<String>, StorageError> {
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        let mut ids = Vec::new();
        {
            let mut stmt = tx.prepare("SELECT id FROM accounts WHERE tool_id = ?1")?;
            for tool_id in tool_ids {
                let rows = stmt.query_map(params![tool_id], |row| row.get::<_, String>(0))?;
                for row in rows {
                    ids.push(row?);
                }
            }
        }
        for id in &ids {
            tx.execute(
                "DELETE FROM account_discovered_models WHERE account_id = ?1",
                params![id],
            )?;
            tx.execute(
                "DELETE FROM app_settings WHERE key = ?1",
                params![doubaowork_claim_reject_key(id)],
            )?;
            tx.execute("DELETE FROM accounts WHERE id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(ids)
    }

    /// 清理某工具的全部账号模型缓存（历史孤儿无外键，清理已移除插件时必须显式删除）。
    pub fn delete_discovered_models_for_tool(&self, tool_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM account_discovered_models WHERE tool_id = ?1",
            params![tool_id],
        )?;
        Ok(())
    }

    pub fn save_quota_snapshot(
        &self,
        account_id: &str,
        snapshot: &QuotaSnapshot,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        let id = Uuid::new_v4().to_string();
        let claim_str = serialize_claim_status(&snapshot.claim_status);
        let buckets_json = serde_json::to_string(&snapshot.buckets)?;
        let normalized_fetched_at = DateTime::parse_from_rfc3339(&snapshot.fetched_at)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now())
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

        // 插入与裁剪放同一事务：分开执行时，裁剪失败会留下超过 20 条的历史快照
        // （本次插入已生效），长期运行会让额度快照表持续膨胀。
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO quota_snapshots (id, account_id, plan_name, claim_status, buckets_json, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id,
                account_id,
                snapshot.plan_name,
                claim_str,
                buckets_json,
                normalized_fetched_at
            ],
        )?;
        // 单账号最多保留最近 20 条额度快照，防止长期运行导致数据库膨胀
        tx.execute(
            "DELETE FROM quota_snapshots
             WHERE account_id = ?1
               AND id NOT IN (
                   SELECT id FROM quota_snapshots
                   WHERE account_id = ?1
                   ORDER BY fetched_at DESC, rowid DESC
                   LIMIT 20
               )",
            params![account_id],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn map_account_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountSummary> {
    let status_str: String = row.get(5)?;
    let last_claimed_at: Option<String> = row.get(9)?;
    let updated_at: String = row.get(10)?;
    let plan_name: Option<String> = row.get(11)?;
    let claim_str_opt: Option<String> = row.get(12)?;
    let buckets_json_opt: Option<String> = row.get(13)?;
    let fetched_at_opt: Option<String> = row.get(14)?;

    let latest_quota = match (claim_str_opt, buckets_json_opt, fetched_at_opt) {
        (Some(claim_str), Some(buckets_json), Some(fetched_at)) => {
            let buckets: Vec<QuotaBucket> = serde_json::from_str(&buckets_json).unwrap_or_default();
            let raw_claim_status = parse_claim_status(&claim_str);
            let row_tool_id: String = row.get(1)?;
            let normalized_claim_status = normalize_daily_claim_status(
                raw_claim_status,
                &fetched_at,
                last_claimed_at.as_deref(),
                &row_tool_id,
            );
            Some(QuotaSnapshot {
                plan_name,
                claim_status: normalized_claim_status,
                buckets,
                fetched_at,
            })
        }
        _ => None,
    };

    Ok(AccountSummary {
        id: row.get(0)?,
        tool_id: row.get(1)?,
        label: row.get(2)?,
        label_key: row.get(20)?,
        label_params: row.get(21)?,
        account_name: row.get(19)?,
        uid_masked: row.get(3)?,
        email_masked: row.get(4)?,
        status: parse_account_status(&status_str),
        is_active_on_client: row.get::<_, i64>(6)? != 0,
        has_local_snapshot: row.get::<_, i64>(7)? != 0,
        has_api_token: row.get::<_, i64>(8)? != 0,
        device_id_masked: row.get(15)?,
        device_type: row.get(16)?,
        latest_quota,
        last_claimed_at,
        credential_expires_at: row.get(17)?,
        renewal_mode: row.get(18)?,
        updated_at,
    })
}

/// 历史遗留：豆包「按设备每日一次」领取阻断的设置 key。
///
/// 已废弃——710010702 是 AGW 通用兜底码，不再据此写/读任何当日阻断标记。
/// 保留本函数只为删号时回收老版本可能留下的行（`init_schema` 启动时也会整体清一次）。
pub fn doubaowork_claim_reject_key(account_id: &str) -> String {
    format!("doubaowork_claim_reject:{account_id}")
}

fn cst_offset() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).expect("UTC+8 fixed offset must be valid")
}

pub fn is_same_cst_day(iso_str: &str, now_cst_date: NaiveDate) -> bool {
    DateTime::parse_from_rfc3339(iso_str)
        .map(|dt| dt.with_timezone(&cst_offset()).date_naive() == now_cst_date)
        .unwrap_or(false)
}

pub fn is_today_cst(iso_str: &str) -> bool {
    let today_cst = Utc::now().with_timezone(&cst_offset()).date_naive();
    is_same_cst_day(iso_str, today_cst)
}

pub fn normalize_daily_claim_status(
    raw_status: ClaimStatus,
    fetched_at: &str,
    last_claimed_at: Option<&str>,
    tool_id: &str,
) -> ClaimStatus {
    let today_cst = Utc::now().with_timezone(&cst_offset()).date_naive();
    normalize_daily_claim_status_on_date(
        raw_status,
        fetched_at,
        last_claimed_at,
        today_cst,
        tool_id,
    )
}

const CLAIM_CACHE_GRACE_SECS: i64 = 120;

fn is_fresh_post_claim_snapshot(fetched_at: &str, last_claimed_at: Option<&str>) -> bool {
    let Some(claimed_raw) = last_claimed_at else {
        return false;
    };
    let (Ok(fetched_dt), Ok(claimed_dt)) = (
        chrono::DateTime::parse_from_rfc3339(fetched_at),
        chrono::DateTime::parse_from_rfc3339(claimed_raw),
    ) else {
        return false;
    };
    fetched_dt.signed_duration_since(claimed_dt).num_seconds() > CLAIM_CACHE_GRACE_SECS
}

fn normalize_daily_claim_status_on_date(
    raw_status: ClaimStatus,
    fetched_at: &str,
    last_claimed_at: Option<&str>,
    today_cst: NaiveDate,
    tool_id: &str,
) -> ClaimStatus {
    // 每日重置型工具（Trae/WorkBuddy/MiniMax/LobsterAI/豆包工作）在刚领完的短宽限窗内
    // 以 last_claimed_at 兜底屏蔽服务端缓存延迟；超过宽限窗后若服务端仍明确返回 Available，
    // 以服务端真实状态为准，防止假成功或未入账被永久掩盖为「今日已领」。
    // Qoder 活动按周期而非自然日，不适用"今日已领即 Claimed"覆盖。
    let daily_reset_tool = matches!(
        tool_id,
        "trae"
            | "trae_cn"
            | "workbuddy"
            | "workbuddy_ai"
            | "minimax_code_cn"
            | "lobsterai"
            | "doubaowork"
            | "codearts"
    );
    let claimed_today = last_claimed_at
        .map(|ts| is_same_cst_day(ts, today_cst))
        .unwrap_or(false);
    match raw_status {
        ClaimStatus::Unsupported => ClaimStatus::Unsupported,
        ClaimStatus::Unknown => {
            if daily_reset_tool && claimed_today {
                ClaimStatus::Claimed
            } else {
                ClaimStatus::Unknown
            }
        }
        ClaimStatus::Claimed => {
            if is_same_cst_day(fetched_at, today_cst) || claimed_today {
                ClaimStatus::Claimed
            } else {
                ClaimStatus::Unknown
            }
        }
        ClaimStatus::Available => {
            if daily_reset_tool
                && claimed_today
                && !is_fresh_post_claim_snapshot(fetched_at, last_claimed_at)
            {
                ClaimStatus::Claimed
            } else if is_same_cst_day(fetched_at, today_cst) {
                ClaimStatus::Available
            } else {
                ClaimStatus::Unknown
            }
        }
    }
}

fn parse_account_status(s: &str) -> AccountStatus {
    match s {
        "active" => AccountStatus::Active,
        "expired" => AccountStatus::Expired,
        "risk_paused" => AccountStatus::RiskPaused,
        "disabled" => AccountStatus::Disabled,
        _ => AccountStatus::Active,
    }
}

fn serialize_account_status(s: &AccountStatus) -> &'static str {
    match s {
        AccountStatus::Active => "active",
        AccountStatus::Expired => "expired",
        AccountStatus::RiskPaused => "risk_paused",
        AccountStatus::Disabled => "disabled",
    }
}

fn parse_claim_status(s: &str) -> ClaimStatus {
    match s {
        "available" => ClaimStatus::Available,
        "claimed" => ClaimStatus::Claimed,
        "unsupported" => ClaimStatus::Unsupported,
        _ => ClaimStatus::Unknown,
    }
}

fn serialize_claim_status(s: &ClaimStatus) -> &'static str {
    match s {
        ClaimStatus::Unknown => "unknown",
        ClaimStatus::Available => "available",
        ClaimStatus::Claimed => "claimed",
        ClaimStatus::Unsupported => "unsupported",
    }
}

fn serialize_error_code(c: &UnifiedErrorCode) -> &'static str {
    match c {
        UnifiedErrorCode::AuthExpired => "AUTH_EXPIRED",
        UnifiedErrorCode::RiskTriggered => "RISK_TRIGGERED",
        UnifiedErrorCode::RateLimited => "RATE_LIMITED",
        UnifiedErrorCode::DeviceDailyLimitReached => "DEVICE_DAILY_LIMIT_REACHED",
        UnifiedErrorCode::NetworkError => "NETWORK_ERROR",
        UnifiedErrorCode::ClientRunning => "CLIENT_RUNNING",
        UnifiedErrorCode::ClientNotFound => "CLIENT_NOT_FOUND",
        UnifiedErrorCode::UnsupportedCapability => "UNSUPPORTED_CAPABILITY",
        UnifiedErrorCode::InvalidCredential => "INVALID_CREDENTIAL",
        UnifiedErrorCode::InternalError => "INTERNAL_ERROR",
    }
}

fn parse_error_code(s: &str) -> Option<UnifiedErrorCode> {
    match s {
        "AUTH_EXPIRED" => Some(UnifiedErrorCode::AuthExpired),
        "RISK_TRIGGERED" => Some(UnifiedErrorCode::RiskTriggered),
        "RATE_LIMITED" => Some(UnifiedErrorCode::RateLimited),
        "DEVICE_DAILY_LIMIT_REACHED" => Some(UnifiedErrorCode::DeviceDailyLimitReached),
        "NETWORK_ERROR" => Some(UnifiedErrorCode::NetworkError),
        "CLIENT_RUNNING" => Some(UnifiedErrorCode::ClientRunning),
        "CLIENT_NOT_FOUND" => Some(UnifiedErrorCode::ClientNotFound),
        "UNSUPPORTED_CAPABILITY" => Some(UnifiedErrorCode::UnsupportedCapability),
        "INVALID_CREDENTIAL" => Some(UnifiedErrorCode::InvalidCredential),
        "INTERNAL_ERROR" => Some(UnifiedErrorCode::InternalError),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
