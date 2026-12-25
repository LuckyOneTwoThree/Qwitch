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