INSERT INTO plugin_states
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
               updated_at = excluded.updated_at