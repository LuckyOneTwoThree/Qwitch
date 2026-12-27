use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::domain::UnifiedErrorCode;
use crate::plugins::manifest::PluginSource;
use crate::storage::QwitchDatabase;

/// 外部插件可申请的写操作能力。
///
/// 默认全部关闭：未显式授权前，内核拒绝外部插件执行对应动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginCapability {
    /// 写回客户端会话（冷切）。
    ClientSwitch,
    /// 每日签到 / 领取。
    DailyClaim,
}

impl PluginCapability {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClientSwitch => "client_switch",
            Self::DailyClaim => "daily_claim",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ClientSwitch => "ERR_PLUGIN_CAPABILITY_CLIENT_SWITCH",
            Self::DailyClaim => "ERR_PLUGIN_CAPABILITY_DAILY_CLAIM",
        }
    }
}

const WRITE_WINDOW: Duration = Duration::from_secs(60);
const MAX_WRITES_PER_WINDOW: usize = 60;

fn write_events() -> &'static Mutex<HashMap<String, VecDeque<Instant>>> {
    static EVENTS: OnceLock<Mutex<HashMap<String, VecDeque<Instant>>>> = OnceLock::new();
    EVENTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn prune_expired_events(guard: &mut HashMap<String, VecDeque<Instant>>, now: Instant) {
    guard.retain(|_, events| {
        while events
            .front()
            .is_some_and(|at| now.duration_since(*at) >= WRITE_WINDOW)
        {
            events.pop_front();
        }
        !events.is_empty()
    });
}

fn check_write_rate_at(
    tool_id: &str,
    capability: PluginCapability,
    now: Instant,
) -> Result<(), u64> {
    let key = format!("{}:{tool_id}", capability.as_str());
    let mut guard = write_events().lock().unwrap_or_else(|e| e.into_inner());
    prune_expired_events(&mut guard, now);
    let events = guard.entry(key).or_default();
    if events.len() >= MAX_WRITES_PER_WINDOW {
        let retry = events
            .front()
            .map(|at| (WRITE_WINDOW - now.duration_since(*at)).as_secs().max(1))
            .unwrap_or(1);
        return Err(retry);
    }
    events.push_back(now);
    Ok(())
}

/// 外部插件写操作限流：每个 `(能力, 插件)` 在滑动窗口内最多 N 次。
///
/// 返回 `Err(retry_after_secs)` 表示已超限。
pub fn check_write_rate(tool_id: &str, capability: PluginCapability) -> Result<(), u64> {
    check_write_rate_at(tool_id, capability, Instant::now())
}

#[allow(clippy::too_many_arguments)]
fn append_plugin_audit_log(
    db: &QwitchDatabase,
    account_id: Option<&str>,
    tool_id: &str,
    capability: PluginCapability,
    result_status: &str,
    error_code: Option<&UnifiedErrorCode>,
    message: &str,
    message_key: Option<&str>,
    message_params: Option<&str>,
) {
    if let Err(err) = db.append_action_log_keyed(
        account_id,
        tool_id,
        "plugin_permission",
        result_status,
        error_code,
        message,
        message_key,
        message_params,
    ) {
        crate::runtime_log::warn(
            "plugins",
            &format!(
                "ERR_PLUGIN_AUDIT_LOG_FAILED|{tool_id} ({}) {result_status}: {err}",
                capability.as_str()
            ),
        );
    }
}

/// 外部插件写操作统一闸门：授权校验 + 限流 + 审计日志。
///
/// 判据是**记录来源**（`PluginSource::External`），而不是适配器来源：
/// 外部插件覆盖内置 ID 且为声明式（不自带 adapter）时，启动期会把内置 adapter
/// 补挂到这条 External 记录上，若按 `adapter.manifest().is_builtin` 判定，
/// 用户看到的是「外部插件」但授权 / 限流 / 审计三道闸门会被整体跳过。
pub fn authorize_external_write(
    db: &QwitchDatabase,
    account_id: Option<&str>,
    tool_id: &str,
    source: PluginSource,
    capability: PluginCapability,
) -> Result<(), (UnifiedErrorCode, String)> {
    if source == PluginSource::Builtin {
        return Ok(());
    }

    // 权限写入/展示都用原始 plugin_id，读取也必须优先用精确 ID：
    // 厂商别名 `trae` / `qoder` 是合法的外部插件名，`canonical_id("trae")` 会归一成
    // `trae_cn`，导致外部插件 `trae` 的授权永远读不到。仅当精确 ID 不是一条外部
    // 插件记录时，才回退到规范工具 ID（兼容老库里按规范 ID 存下的别名账号权限）。
    let key = crate::plugins::registry::permission_lookup_id(tool_id);
    let granted = db.plugin_permissions(&key).unwrap_or_default();
    if !granted.contains(&capability) {
        let message = format!(
            "ERR_PLUGIN_PERMISSION_DENIED|{tool_id} ({})",
            capability.label()
        );
        append_plugin_audit_log(
            db,
            account_id,
            tool_id,
            capability,
            "denied",
            Some(&UnifiedErrorCode::UnsupportedCapability),
            &message,
            Some("log.msg.plugin.denied"),
            Some(&crate::storage::log_params(&[
                ("toolId", tool_id),
                ("capability", capability.as_str()),
            ])),
        );
        return Err((UnifiedErrorCode::UnsupportedCapability, message));
    }

    if let Err(retry_after) = check_write_rate(tool_id, capability) {
        let message = format!(
            "ERR_PLUGIN_RATE_LIMITED|{tool_id} ({}) / {retry_after}s",
            capability.label()
        );
        append_plugin_audit_log(
            db,
            account_id,
            tool_id,
            capability,
            "rate_limited",
            Some(&UnifiedErrorCode::RateLimited),
            &message,
            Some("log.msg.plugin.rateLimited"),
            Some(&crate::storage::log_params(&[
                ("toolId", tool_id),
                ("capability", capability.as_str()),
                ("retryAfter", &retry_after.to_string()),
            ])),
        );
        return Err((UnifiedErrorCode::RateLimited, message));
    }

    append_plugin_audit_log(
        db,
        account_id,
        tool_id,
        capability,
        "allowed",
        None,
        &format!(
            "ERR_PLUGIN_PERMISSION_ALLOWED|{tool_id} ({})",
            capability.label()
        ),
        Some("log.msg.plugin.allowed"),
        Some(&crate::storage::log_params(&[
            ("toolId", tool_id),
            ("capability", capability.as_str()),
        ])),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::QwitchDatabase;

    #[test]
    fn denies_unless_explicitly_granted_and_records_audit() {
        let dir = std::env::temp_dir().join(format!("qwitch_perm_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        db.upsert_plugin_state(&crate::storage::plugins::StoredPluginState {
            plugin_id: "acct_sub".into(),
            kind: "egress".into(),
            source: "external".into(),
            enabled: true,
            added: true,
            pinned_hash: None,
            overrides_builtin: false,
            migrated_from_v1: false,
            permissions: Vec::new(),
            installed_at: "2026-12-04T00:00:00Z".into(),
            updated_at: "2026-12-04T00:00:00Z".into(),
        })
        .unwrap();

        let denied = authorize_external_write(
            &db,
            None,
            "acct_sub",
            PluginSource::External,
            PluginCapability::DailyClaim,
        );
        assert!(denied.is_err());
        let logs = db
            .list_action_logs(crate::domain::LogScope::All, 10, 0, None)
            .unwrap();
        assert!(logs
            .iter()
            .any(|l| l.action_type == "plugin_permission" && l.result_status == "denied"));

        db.set_plugin_permissions("acct_sub", &[PluginCapability::DailyClaim])
            .unwrap();
        assert!(authorize_external_write(
            &db,
            None,
            "acct_sub",
            PluginSource::External,
            PluginCapability::DailyClaim
        )
        .is_ok());
        // 内置适配器不需要授权。
        assert!(authorize_external_write(
            &db,
            None,
            "trae_cn",
            PluginSource::Builtin,
            PluginCapability::DailyClaim
        )
        .is_ok());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_rate_limit_blocks_after_window_capacity() {
        let tool = format!("rate_{}", uuid::Uuid::new_v4());
        for _ in 0..MAX_WRITES_PER_WINDOW {
            assert!(check_write_rate(&tool, PluginCapability::ClientSwitch).is_ok());
        }
        assert!(check_write_rate(&tool, PluginCapability::ClientSwitch).is_err());
    }

    #[test]
    fn write_rate_limit_prunes_empty_keys_after_window() {
        let tool = format!("prune_{}", uuid::Uuid::new_v4());
        let start = Instant::now();
        assert!(check_write_rate_at(&tool, PluginCapability::ClientSwitch, start).is_ok());
        let key = format!("client_switch:{tool}");
        assert!(write_events().lock().unwrap().contains_key(&key));

        let other = format!("prune_other_{}", uuid::Uuid::new_v4());
        assert!(check_write_rate_at(
            &other,
            PluginCapability::ClientSwitch,
            start + WRITE_WINDOW + Duration::from_secs(1)
        )
        .is_ok());
        let guard = write_events().lock().unwrap();
        assert!(
            !guard.contains_key(&key),
            "expired empty key must be pruned"
        );
        assert!(guard.contains_key(&format!("client_switch:{other}")));
    }

    #[test]
    fn audit_log_failure_is_logged_and_does_not_block_write() {
        let dir = std::env::temp_dir().join(format!("qwitch_perm_audit_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::runtime_log::init(&dir);
        let db = QwitchDatabase::open(&dir.join("qwitch.db")).unwrap();
        db.upsert_plugin_state(&crate::storage::plugins::StoredPluginState {
            plugin_id: "audit_fail".into(),
            kind: "egress".into(),
            source: "external".into(),
            enabled: true,
            added: true,
            pinned_hash: None,
            overrides_builtin: false,
            migrated_from_v1: false,
            permissions: Vec::new(),
            installed_at: "2026-12-04T00:00:00Z".into(),
            updated_at: "2026-12-04T00:00:00Z".into(),
        })
        .unwrap();
        db.set_plugin_permissions("audit_fail", &[PluginCapability::DailyClaim])
            .unwrap();
        {
            let conn = rusqlite::Connection::open(dir.join("qwitch.db")).unwrap();
            conn.execute_batch(
                "CREATE TRIGGER fail_action_logs BEFORE INSERT ON action_logs
                 BEGIN SELECT RAISE(ABORT, 'audit insert blocked'); END;",
            )
            .unwrap();
        }
        assert!(authorize_external_write(
            &db,
            None,
            "audit_fail",
            PluginSource::External,
            PluginCapability::DailyClaim
        )
        .is_ok());
        let log = std::fs::read_to_string(dir.join("logs/qwitch.log")).unwrap_or_default();
        assert!(
            log.contains("ERR_PLUGIN_AUDIT_LOG_FAILED"),
            "expected audit failure in runtime log, got: {log}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
