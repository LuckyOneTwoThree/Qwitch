use chrono::{Duration, Utc};
use rusqlite::{params, OptionalExtension};

use super::{QwitchDatabase, StorageError};

impl QwitchDatabase {
    /// 判断指定周期去重键是否已触发过提醒。
    pub fn has_quota_alert_dedup(&self, dedup_key: &str) -> Result<bool, StorageError> {
        let conn = self.conn();
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM quota_alert_dedup WHERE dedup_key = ?1",
                params![dedup_key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// 原子登记周期去重键；返回 `true` 表示本次为首次写入（可发送通知），`false` 表示已存在（跳过）。
    pub fn record_quota_alert_dedup(
        &self,
        dedup_key: &str,
        kind: &str,
    ) -> Result<bool, StorageError> {
        let conn = self.conn();
        let now = Utc::now().to_rfc3339();
        let changed = conn.execute(
            "INSERT OR IGNORE INTO quota_alert_dedup (dedup_key, kind, triggered_at)
             VALUES (?1, ?2, ?3)",
            params![dedup_key, kind, now],
        )?;
        Ok(changed > 0)
    }

    /// 清理超过 `keep_days` 天的历史去重记录，避免表无限增长。
    pub fn prune_quota_alert_dedup(&self, keep_days: i64) -> Result<usize, StorageError> {
        let conn = self.conn();
        let cutoff = (Utc::now() - Duration::days(keep_days.max(1))).to_rfc3339();
        let deleted = conn.execute(
            "DELETE FROM quota_alert_dedup WHERE triggered_at < ?1",
            params![cutoff],
        )?;
        Ok(deleted)
    }
}
