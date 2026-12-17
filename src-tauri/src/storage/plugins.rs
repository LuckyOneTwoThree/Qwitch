use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::plugins::PluginCapability;
use crate::storage::{QwitchDatabase, StorageError};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StoredPluginState {
    pub plugin_id: String,
    pub kind: String,
    pub source: String,
    pub enabled: bool,
    /// 是否已加入用户的插件集合；移除内置插件时置 false 并保留账号/绑定数据。
    #[serde(default = "default_true")]
    pub added: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_hash: Option<String>,
    pub overrides_builtin: bool,
    /// 是否由 v1 `<data_dir>/adapters/` 一次性迁移而来（Phase 1 T1.4）。
    #[serde(default)]
    pub migrated_from_v1: bool,
    /// 外部插件已获授权的写操作能力；默认空（全部拒绝）。
    #[serde(default)]
    pub permissions: Vec<PluginCapability>,
    pub installed_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StoredCapabilityProbe {
    pub egress_plugin_id: String,
    pub model_id: String,
    pub probe_json: String,
    pub verified_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
}

impl QwitchDatabase {
    pub fn list_plugin_states(&self) -> Result<Vec<StoredPluginState>, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT plugin_id, kind, source, enabled, added, pinned_hash, overrides_builtin, migrated_from_v1, permissions, installed_at, updated_at
             FROM plugin_states
             ORDER BY plugin_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(StoredPluginState {
                plugin_id: row.get(0)?,
                kind: row.get(1)?,
                source: row.get(2)?,
                enabled: row.get::<_, i64>(3)? != 0,
                added: row.get::<_, i64>(4)? != 0,
                pinned_hash: row.get(5)?,
                overrides_builtin: row.get::<_, i64>(6)? != 0,
                migrated_from_v1: row.get::<_, i64>(7)? != 0,
                permissions: serde_json::from_str(&row.get::<_, String>(8)?).unwrap_or_default(),
                installed_at: row.get(9)?,
                updated_at: row.get(10)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_plugin_state(&self, state: &StoredPluginState) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO plugin_states
             (plugin_id, kind, source, enabled, added, pinned_hash, overrides_builtin, migrated_from_v1, permissions, installed_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(plugin_id) DO UPDATE SET
               kind = excluded.kind,
               source = excluded.source,
               enabled = excluded.enabled,
               added = excluded.added,
               pinned_hash = excluded.pinned_hash,
               overrides_builtin = excluded.overrides_builtin,
               migrated_from_v1 = excluded.migrated_from_v1,
               -- 同一版本内保留用户已授予的权限；覆盖安装新版本（pinned_hash 变化）时
               -- 必须重置为空，避免新代码静默继承旧版已被批准的高危写权限。
               permissions = CASE
                 WHEN plugin_states.pinned_hash IS excluded.pinned_hash
                   THEN plugin_states.permissions
                 ELSE excluded.permissions
               END,
               updated_at = excluded.updated_at",
            params![
                state.plugin_id,
                state.kind,
                state.source,
                if state.enabled { 1 } else { 0 },
                if state.added { 1 } else { 0 },
                state.pinned_hash,
                if state.overrides_builtin { 1 } else { 0 },
                if state.migrated_from_v1 { 1 } else { 0 },
                serde_json::to_string(&state.permissions).unwrap_or_else(|_| "[]".to_string()),
                state.installed_at,
                state.updated_at,
            ],
        )?;
        Ok(())
    }

    /// 读取外部插件已授权能力；未登记的插件返回空集合（默认拒绝）。
    pub fn plugin_permissions(
        &self,
        plugin_id: &str,
    ) -> Result<Vec<PluginCapability>, StorageError> {
        let conn = self.conn();
        let raw: Option<String> = conn
            .query_row(
                "SELECT permissions FROM plugin_states WHERE plugin_id = ?1",
                params![plugin_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default())
    }

    /// 覆盖写入外部插件授权集合（仅允许显式授予，默认空）。
    pub fn set_plugin_permissions(
        &self,
        plugin_id: &str,
        permissions: &[PluginCapability],
    ) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let raw = serde_json::to_string(permissions).unwrap_or_else(|_| "[]".to_string());
        let conn = self.conn();
        let changed = conn.execute(
            "UPDATE plugin_states SET permissions = ?1, updated_at = ?2 WHERE plugin_id = ?3",
            params![raw, now, plugin_id],
        )?;
        // 不允许「静默成功」：没有状态行时授权实际未落库，必须让调用方知道。
        if changed == 0 {
            return Err(StorageError::NotFound(format!(
                "plugin state not found: {plugin_id}"
            )));
        }
        Ok(())
    }

    pub fn set_plugin_enabled(
        &self,
        plugin_id: &str,
        kind: &str,
        source: &str,
        enabled: bool,
    ) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO plugin_states
             (plugin_id, kind, source, enabled, pinned_hash, overrides_builtin, migrated_from_v1, installed_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, NULL, 0, 0, ?5, ?5)
             ON CONFLICT(plugin_id) DO UPDATE SET
               enabled = excluded.enabled,
               updated_at = excluded.updated_at",
            params![plugin_id, kind, source, if enabled { 1 } else { 0 }, now],
        )?;
        Ok(())
    }

    /// 添加/移除内置插件：`added=true` 同时启用；`added=false` 同时停用并保留账号/绑定数据。
    pub fn set_plugin_added(
        &self,
        plugin_id: &str,
        kind: &str,
        source: &str,
        added: bool,
    ) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO plugin_states
             (plugin_id, kind, source, enabled, added, pinned_hash, overrides_builtin, migrated_from_v1, installed_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?4, NULL, 0, 0, ?5, ?5)
             ON CONFLICT(plugin_id) DO UPDATE SET
               added = excluded.added,
               enabled = excluded.enabled,
               updated_at = excluded.updated_at",
            params![plugin_id, kind, source, if added { 1 } else { 0 }, now],
        )?;
        Ok(())
    }

    /// 外部同 ID 覆盖插件卸载/回滚后，按内置插件重建状态行。
    ///
    /// 覆盖安装复用了同一个 `plugin_id` 主键，仅改 `added/enabled` 会残留外部
    /// 记录的 `source` / `pinned_hash` / `overrides_builtin` / `permissions`；
    /// 之后重装同哈希外部插件时 `upsert_plugin_state` 会因哈希相同保留旧授权，
    /// 导致新代码静默继承高危写权限。这里显式清理这些字段并恢复内置来源。
    pub fn restore_builtin_plugin_state(
        &self,
        plugin_id: &str,
        kind: &str,
        added: bool,
        enabled: bool,
    ) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO plugin_states
             (plugin_id, kind, source, enabled, added, pinned_hash, overrides_builtin, migrated_from_v1, permissions, installed_at, updated_at)
             VALUES (?1, ?2, 'builtin', ?3, ?4, NULL, 0, 0, '[]', ?5, ?5)
             ON CONFLICT(plugin_id) DO UPDATE SET
               kind = excluded.kind,
               source = 'builtin',
               enabled = excluded.enabled,
               added = excluded.added,
               pinned_hash = NULL,
               overrides_builtin = 0,
               migrated_from_v1 = 0,
               permissions = '[]',
               updated_at = excluded.updated_at",
            params![
                plugin_id,
                kind,
                if enabled { 1 } else { 0 },
                if added { 1 } else { 0 },
                now,
            ],
        )?;
        Ok(())
    }

    pub fn delete_plugin_state(&self, plugin_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM plugin_states WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        Ok(())
    }

    /// 记录内置插件被外部同 ID 覆盖前的 added/enabled 状态，供卸载时无损恢复。
    ///
    /// 覆盖安装会复用同一个 `plugin_id` 主键，若不先快照，用户此前对内置插件的
    /// 「停用/移除」状态会被外部插件状态覆盖且无法找回。
    pub fn save_builtin_restore_state(
        &self,
        plugin_id: &str,
        added: bool,
        enabled: bool,
    ) -> Result<(), StorageError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn();
        conn.execute(
            "INSERT INTO plugin_builtin_restore (plugin_id, added, enabled, saved_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(plugin_id) DO UPDATE SET
               added = excluded.added,
               enabled = excluded.enabled,
               saved_at = excluded.saved_at",
            params![
                plugin_id,
                if added { 1 } else { 0 },
                if enabled { 1 } else { 0 },
                now
            ],
        )?;
        Ok(())
    }

    /// 取出并删除内置插件恢复快照；没有快照时返回 `None`。
    pub fn take_builtin_restore_state(
        &self,
        plugin_id: &str,
    ) -> Result<Option<(bool, bool)>, StorageError> {
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        let state = tx
            .query_row(
                "SELECT added, enabled FROM plugin_builtin_restore WHERE plugin_id = ?1",
                params![plugin_id],
                |row| Ok((row.get::<_, i64>(0)? != 0, row.get::<_, i64>(1)? != 0)),
            )
            .optional()?;
        tx.execute(
            "DELETE FROM plugin_builtin_restore WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        tx.commit()?;
        Ok(state)
    }

    /// 读取某个方向（egress / ingress）的用户排序；未保存过时返回空数组。
    pub fn list_plugin_orders(&self, direction: &str) -> Result<Vec<String>, StorageError> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT plugin_id FROM plugin_orders WHERE direction = ?1 ORDER BY position ASC",
        )?;
        let rows = stmt.query_map(params![direction], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// 删除插件在两个方向上的排序记录（移除/卸载后避免留下孤儿数据）。
    pub fn delete_plugin_orders_for(&self, plugin_id: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM plugin_orders WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        Ok(())
    }

    /// 覆盖写入某个方向的完整排序（事务内先删后插，避免留下半套顺序）。
    pub fn set_plugin_orders(
        &self,
        direction: &str,
        ordered_ids: &[String],
    ) -> Result<(), StorageError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM plugin_orders WHERE direction = ?1",
            params![direction],
        )?;
        let now = Utc::now().to_rfc3339();
        {
            let mut stmt = tx.prepare(
                "INSERT INTO plugin_orders (direction, plugin_id, position, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (index, plugin_id) in ordered_ids.iter().enumerate() {
                stmt.execute(params![direction, plugin_id, index as i64, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 清除某个方向的用户排序，恢复内置默认顺序。
    pub fn clear_plugin_orders(&self, direction: &str) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM plugin_orders WHERE direction = ?1",
            params![direction],
        )?;
        Ok(())
    }

    pub fn get_capability_probe(
        &self,
        egress_plugin_id: &str,
        model_id: &str,
    ) -> Result<Option<StoredCapabilityProbe>, StorageError> {
        let conn = self.conn();
        conn.query_row(
            "SELECT egress_plugin_id, model_id, probe_json, verified_at, error_summary
             FROM plugin_capability_probes
             WHERE egress_plugin_id = ?1 AND model_id = ?2",
            params![egress_plugin_id, model_id],
            |row| {
                Ok(StoredCapabilityProbe {
                    egress_plugin_id: row.get(0)?,
                    model_id: row.get(1)?,
                    probe_json: row.get(2)?,
                    verified_at: row.get(3)?,
                    error_summary: row.get(4)?,
                })
            },
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_capability_probes(
        &self,
        egress_plugin_id: Option<&str>,
    ) -> Result<Vec<StoredCapabilityProbe>, StorageError> {
        let conn = self.conn();
        let mut out = Vec::new();
        if let Some(pid) = egress_plugin_id {
            let mut stmt = conn.prepare(
                "SELECT egress_plugin_id, model_id, probe_json, verified_at, error_summary
                 FROM plugin_capability_probes
                 WHERE egress_plugin_id = ?1
                 ORDER BY model_id ASC",
            )?;
            let rows = stmt.query_map(params![pid], |row| {
                Ok(StoredCapabilityProbe {
                    egress_plugin_id: row.get(0)?,
                    model_id: row.get(1)?,
                    probe_json: row.get(2)?,
                    verified_at: row.get(3)?,
                    error_summary: row.get(4)?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT egress_plugin_id, model_id, probe_json, verified_at, error_summary
                 FROM plugin_capability_probes
                 ORDER BY egress_plugin_id ASC, model_id ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(StoredCapabilityProbe {
                    egress_plugin_id: row.get(0)?,
                    model_id: row.get(1)?,
                    probe_json: row.get(2)?,
                    verified_at: row.get(3)?,
                    error_summary: row.get(4)?,
                })
            })?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    pub fn upsert_capability_probe(
        &self,
        probe: &StoredCapabilityProbe,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO plugin_capability_probes
             (egress_plugin_id, model_id, probe_json, verified_at, error_summary)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(egress_plugin_id, model_id) DO UPDATE SET
               probe_json = excluded.probe_json,
               verified_at = excluded.verified_at,
               error_summary = excluded.error_summary",
            params![
                probe.egress_plugin_id,
                probe.model_id,
                probe.probe_json,
                probe.verified_at,
                probe.error_summary,
            ],
        )?;
        Ok(())
    }

    pub fn delete_capability_probe(
        &self,
        egress_plugin_id: &str,
        model_id: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM plugin_capability_probes WHERE egress_plugin_id = ?1 AND model_id = ?2",
            params![egress_plugin_id, model_id],
        )?;
        Ok(())
    }

    /// 删除某个出口插件的全部能力探针缓存（清理已移除插件数据时使用）。
    pub fn delete_capability_probes_for_plugin(
        &self,
        egress_plugin_id: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn();
        conn.execute(
            "DELETE FROM plugin_capability_probes WHERE egress_plugin_id = ?1",
            params![egress_plugin_id],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_state_and_probe_crud_roundtrip() {
        let path =
            std::env::temp_dir().join(format!("qwitch_plugin_db_{}.db", uuid::Uuid::new_v4()));
        let db = QwitchDatabase::open(&path).unwrap();

        let state = StoredPluginState {
            plugin_id: "codex_sub".into(),
            kind: "egress".into(),
            source: "external".into(),
            enabled: true,
            added: true,
            pinned_hash: Some("abc123".into()),
            overrides_builtin: false,
            migrated_from_v1: true,
            permissions: vec![PluginCapability::DailyClaim],
            installed_at: "2026-11-28T00:00:00Z".into(),
            updated_at: "2026-11-28T00:00:00Z".into(),
        };
        db.upsert_plugin_state(&state).unwrap();
        let list = db.list_plugin_states().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0], state);
        assert!(list[0].migrated_from_v1);
        assert_eq!(
            db.plugin_permissions("codex_sub").unwrap(),
            vec![PluginCapability::DailyClaim]
        );

        // 同版本覆盖（pinned_hash 未变）保留已授权能力。
        db.upsert_plugin_state(&StoredPluginState {
            permissions: vec![],
            ..state.clone()
        })
        .unwrap();
        assert_eq!(
            db.plugin_permissions("codex_sub").unwrap(),
            vec![PluginCapability::DailyClaim]
        );

        // 新版本覆盖（内容哈希已变）必须重置旧授权，避免新代码静默继承写权限。
        db.upsert_plugin_state(&StoredPluginState {
            pinned_hash: Some("def456".into()),
            permissions: vec![],
            ..state.clone()
        })
        .unwrap();
        assert!(db.plugin_permissions("codex_sub").unwrap().is_empty());

        db.set_plugin_permissions("codex_sub", &[PluginCapability::ClientSwitch])
            .unwrap();
        assert_eq!(
            db.plugin_permissions("codex_sub").unwrap(),
            vec![PluginCapability::ClientSwitch]
        );

        db.set_plugin_enabled("codex_sub", "egress", "external", false)
            .unwrap();
        assert!(!db.list_plugin_states().unwrap()[0].enabled);

        // 移除内置插件：added=false 同时停用，状态行仍保留（账号/绑定数据不删）。
        db.set_plugin_added("trae_cn", "egress", "builtin", false)
            .unwrap();
        let trae = db
            .list_plugin_states()
            .unwrap()
            .into_iter()
            .find(|state| state.plugin_id == "trae_cn")
            .unwrap();
        assert!(!trae.added);
        assert!(!trae.enabled);

        db.set_plugin_added("trae_cn", "egress", "builtin", true)
            .unwrap();
        let trae = db
            .list_plugin_states()
            .unwrap()
            .into_iter()
            .find(|state| state.plugin_id == "trae_cn")
            .unwrap();
        assert!(trae.added);
        assert!(trae.enabled);

        let probe = StoredCapabilityProbe {
            egress_plugin_id: "codex_sub".into(),
            model_id: "gpt-5.4".into(),
            probe_json: r#"{"streaming":true,"tools":true}"#.into(),
            verified_at: "2026-11-28T00:00:00Z".into(),
            error_summary: None,
        };
        db.upsert_capability_probe(&probe).unwrap();
        db.upsert_capability_probe(&StoredCapabilityProbe {
            model_id: "gpt-5.4-mini".into(),
            ..probe.clone()
        })
        .unwrap();
        assert_eq!(
            db.get_capability_probe("codex_sub", "gpt-5.4").unwrap(),
            Some(probe)
        );
        assert_eq!(
            db.list_capability_probes(Some("codex_sub")).unwrap().len(),
            2
        );

        db.delete_capability_probes_for_plugin("codex_sub").unwrap();
        assert!(db
            .list_capability_probes(Some("codex_sub"))
            .unwrap()
            .is_empty());

        db.delete_plugin_state("codex_sub").unwrap();
        db.delete_plugin_state("trae_cn").unwrap();
        assert!(db.list_plugin_states().unwrap().is_empty());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn plugin_orders_are_direction_scoped_and_replaceable() {
        let path = std::env::temp_dir().join(format!(
            "qwitch_plugin_order_db_{}.db",
            uuid::Uuid::new_v4()
        ));
        let db = QwitchDatabase::open(&path).unwrap();

        assert!(db.list_plugin_orders("egress").unwrap().is_empty());

        let egress = vec![
            "trae_cn".to_string(),
            "qoder_cn".to_string(),
            "workbuddy".to_string(),
        ];
        let ingress = vec!["dsh".to_string(), "opencode".to_string()];
        db.set_plugin_orders("egress", &egress).unwrap();
        db.set_plugin_orders("ingress", &ingress).unwrap();

        assert_eq!(db.list_plugin_orders("egress").unwrap(), egress);
        assert_eq!(db.list_plugin_orders("ingress").unwrap(), ingress);

        // 覆盖写入必须整体替换，而不是追加。
        let reordered = vec![
            "workbuddy".to_string(),
            "trae_cn".to_string(),
            "qoder_cn".to_string(),
        ];
        db.set_plugin_orders("egress", &reordered).unwrap();
        assert_eq!(db.list_plugin_orders("egress").unwrap(), reordered);

        db.clear_plugin_orders("egress").unwrap();
        assert!(db.list_plugin_orders("egress").unwrap().is_empty());
        // 清空出口不影响入口。
        assert_eq!(db.list_plugin_orders("ingress").unwrap(), ingress);

        // 按插件删除：两个方向的孤儿记录都要清掉。
        db.set_plugin_orders("egress", &reordered).unwrap();
        db.set_plugin_orders(
            "ingress",
            &[
                "dsh".to_string(),
                "trae_cn".to_string(),
                "opencode".to_string(),
            ],
        )
        .unwrap();
        db.delete_plugin_orders_for("trae_cn").unwrap();
        assert_eq!(
            db.list_plugin_orders("egress").unwrap(),
            vec!["workbuddy".to_string(), "qoder_cn".to_string()]
        );
        assert_eq!(
            db.list_plugin_orders("ingress").unwrap(),
            vec!["dsh".to_string(), "opencode".to_string()]
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn restore_builtin_plugin_state_clears_external_source_hash_and_permissions() {
        let path = std::env::temp_dir().join(format!(
            "qwitch_plugin_restore_db_{}.db",
            uuid::Uuid::new_v4()
        ));
        let db = QwitchDatabase::open(&path).unwrap();
        let now = "2026-12-17T00:00:00Z";
        db.upsert_plugin_state(&StoredPluginState {
            plugin_id: "trae_cn".into(),
            kind: "egress".into(),
            source: "external".into(),
            enabled: true,
            added: true,
            pinned_hash: Some("samehash".into()),
            overrides_builtin: true,
            migrated_from_v1: false,
            permissions: vec![PluginCapability::ClientSwitch, PluginCapability::DailyClaim],
            installed_at: now.into(),
            updated_at: now.into(),
        })
        .unwrap();

        db.restore_builtin_plugin_state("trae_cn", "egress", true, false)
            .unwrap();

        let restored = db
            .list_plugin_states()
            .unwrap()
            .into_iter()
            .find(|s| s.plugin_id == "trae_cn")
            .unwrap();
        assert_eq!(restored.source, "builtin");
        assert_eq!(restored.kind, "egress");
        assert!(restored.added);
        assert!(!restored.enabled);
        assert_eq!(restored.pinned_hash, None);
        assert!(!restored.overrides_builtin);
        assert!(restored.permissions.is_empty());
        assert!(db.plugin_permissions("trae_cn").unwrap().is_empty());

        // 重装同哈希外部插件时不得继承已清理的旧高危权限。
        db.upsert_plugin_state(&StoredPluginState {
            plugin_id: "trae_cn".into(),
            kind: "egress".into(),
            source: "external".into(),
            enabled: true,
            added: true,
            pinned_hash: Some("samehash".into()),
            overrides_builtin: true,
            migrated_from_v1: false,
            permissions: vec![],
            installed_at: now.into(),
            updated_at: now.into(),
        })
        .unwrap();
        assert!(db.plugin_permissions("trae_cn").unwrap().is_empty());

        let _ = std::fs::remove_file(&path);
    }
}
