use super::*;
use crate::domain::{
    CredentialPayload, RoutingTraceItem, RoutingTraceStatus, TargetAgentId, WireProtocolKind,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use std::collections::HashMap;

fn temp_db_path(tag: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("qwitch_test_{tag}_{}.db", Uuid::new_v4()))
}

#[test]
fn credential_aad_rejects_cross_account_swap_and_migrates_legacy() {
    let db = QwitchDatabase::open(&temp_db_path("aadbind")).expect("open db");
    let mk = [5u8; 32];
    let mk_env = |uid: &str| CredentialEnvelope {
        tool_id: "trae_cn".to_string(),
        uid: uid.to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "t".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let a = db.upsert_account(&mk, None, &mk_env("u_a")).expect("a");
    let b = db.upsert_account(&mk, None, &mk_env("u_b")).expect("b");
    assert!(db.get_account_credential(&mk, &a.id).is_ok());

    // 把 A 的密文移植到 B 行：AAD 绑定拒绝跨账号解密
    let a_blob: Vec<u8> = {
        let conn = db.conn.lock().expect("lock");
        conn.query_row(
            "SELECT encrypted_credential FROM accounts WHERE id = ?1",
            rusqlite::params![a.id],
            |r| r.get(0),
        )
        .expect("read a blob")
    };
    {
        let conn = db.conn.lock().expect("lock");
        conn.execute(
            "UPDATE accounts SET encrypted_credential = ?1 WHERE id = ?2",
            rusqlite::params![a_blob, b.id],
        )
        .expect("swap");
    }
    assert!(db.get_account_credential(&mk, &b.id).is_err());

    // 旧格式（无 AAD）行：迁移前可读，迁移后变为 QWA1 密封且仍可读
    let c = db.upsert_account(&mk, None, &mk_env("u_c")).expect("c");
    let legacy_blob = {
        use aes_gcm::{
            aead::{Aead, KeyInit},
            Aes256Gcm, Nonce,
        };
        let cipher = Aes256Gcm::new_from_slice(&mk).expect("cipher");
        let mut nonce = [0u8; 12];
        nonce[0] = 9;
        let pt = serde_json::to_vec(&mk_env("u_c")).expect("serde");
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce), pt.as_ref())
            .expect("legacy encrypt");
        let mut v = nonce.to_vec();
        v.extend_from_slice(&ct);
        v
    };
    {
        let conn = db.conn.lock().expect("lock");
        conn.execute(
            "UPDATE accounts SET encrypted_credential = ?1 WHERE id = ?2",
            rusqlite::params![legacy_blob, c.id],
        )
        .expect("downgrade to legacy");
    }
    assert!(
        db.get_account_credential(&mk, &c.id).is_ok(),
        "legacy readable before migration"
    );
    db.migrate_credential_aad(&mk).expect("migrate aad");
    let c_blob: Vec<u8> = {
        let conn = db.conn.lock().expect("lock");
        conn.query_row(
            "SELECT encrypted_credential FROM accounts WHERE id = ?1",
            rusqlite::params![c.id],
            |r| r.get(0),
        )
        .expect("read c blob")
    };
    assert!(crate::storage::crypto::is_aad_sealed(&c_blob));
    assert!(
        db.get_account_credential(&mk, &c.id).is_ok(),
        "legacy re-sealed and readable"
    );
}

#[test]
fn uid_hash_hmac_migration_upgrades_legacy_rows_and_preserves_lookup() {
    let db = QwitchDatabase::open(&temp_db_path("uidhashmig")).expect("open db");
    let mk = [7u8; 32];
    let env = CredentialEnvelope {
        tool_id: "trae_cn".to_string(),
        uid: "u_migrate_123".to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "t".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let created = db.upsert_account(&mk, None, &env).expect("insert");
    // 模拟旧库：把该行 uid_hash 回退成无盐 SHA-256（迁移标记此时尚未写入）
    let legacy = crate::storage::crypto::compute_uid_hash("trae_cn", "u_migrate_123");
    {
        let conn = db.conn.lock().expect("lock");
        conn.execute(
            "UPDATE accounts SET uid_hash = ?1 WHERE id = ?2",
            rusqlite::params![legacy, created.id],
        )
        .expect("rewrite uid_hash");
    }
    // 迁移前：HMAC 指纹查不到该账号
    assert!(db
        .find_account_id_by_uid(&mk, "trae_cn", "u_migrate_123")
        .expect("find before")
        .is_none());
    // 执行迁移
    db.migrate_uid_hash(&mk).expect("migrate");
    // 迁移后：HMAC 指纹可命中同一账号
    let found = db
        .find_account_id_by_uid(&mk, "trae_cn", "u_migrate_123")
        .expect("find after");
    assert_eq!(found.map(|(id, _)| id), Some(created.id.clone()));
    // 幂等：再次迁移不报错、结果不变
    db.migrate_uid_hash(&mk).expect("migrate idempotent");
    assert_eq!(
        db.get_setting("storage.uid_hash_algo")
            .expect("flag")
            .as_deref(),
        Some("hmac-sha256-v1")
    );
}

#[test]
fn reimport_refreshes_auto_label_to_nickname() {
    let db = QwitchDatabase::open(&temp_db_path("labelrefresh")).expect("open db");
    let mk = [3u8; 32];
    let base = CredentialEnvelope {
        tool_id: "workbuddy".to_string(),
        uid: "wb_12345678".to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "t".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let created = db.upsert_account(&mk, None, &base).expect("insert");
    assert_eq!(
        created.label,
        crate::storage::crypto::mask_uid("wb_12345678")
    );

    let mut with_name = base.clone();
    with_name.display_name = Some("小明明".to_string());
    let updated = db.upsert_account(&mk, None, &with_name).expect("reimport");
    assert_eq!(updated.label, "小明明");

    // 自定义备注不被覆盖
    let custom = db
        .upsert_account(&mk, Some("我的主力号"), &with_name)
        .expect("custom label");
    assert_eq!(custom.label, "我的主力号");
    let again = db
        .upsert_account(&mk, None, &with_name)
        .expect("keep custom");
    assert_eq!(again.label, "我的主力号");
}

#[test]
fn device_identity_persists_in_account_summary() {
    let db = QwitchDatabase::open(&temp_db_path("device")).expect("open db");
    let master_key = [9u8; 32];
    let mut files = HashMap::new();
    files.insert(
        "trae_device.json".to_string(),
        BASE64.encode(
            serde_json::to_vec(&serde_json::json!({
                "device_id": "93900972767536",
                "device_type": "mac"
            }))
            .unwrap(),
        ),
    );
    let env = CredentialEnvelope {
        tool_id: "trae_cn".to_string(),
        uid: "3704729780097880".to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::LocalSnapshot { files },
    };
    let created = db
        .upsert_account(&master_key, Some("Trae 设备B"), &env)
        .expect("upsert");
    assert_eq!(created.device_type.as_deref(), Some("mac"));
    assert_eq!(created.device_id_masked.as_deref(), Some("9390****7536"));
    let list = db.list_accounts(None).expect("list");
    assert_eq!(list[0].device_id_masked.as_deref(), Some("9390****7536"));
}

#[test]
fn database_upsert_merge_bind_switch_and_settings() {
    let db_path = temp_db_path("core");
    let db = QwitchDatabase::open(&db_path).expect("open db");
    let master_key = [42u8; 32];

    let mut files = HashMap::new();
    files.insert("auth.v1.dat".to_string(), BASE64.encode(b"v10encrypted"));

    let snap_env = CredentialEnvelope {
        tool_id: "qoder_cn".to_string(),
        uid: "qoder_cn_abcdef123456".to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::LocalSnapshot { files },
    };

    let created = db
        .upsert_account(&master_key, Some("Qoder 账号1"), &snap_env)
        .expect("insert snap");
    assert!(created.has_local_snapshot);
    assert!(!created.has_api_token);

    let token_env = CredentialEnvelope {
        tool_id: "qoder_cn".to_string(),
        uid: "qoder_cn_abcdef123456".to_string(),
        display_name: Some("Alice".to_string()),
        display_email: Some("alice@example.com".to_string()),
        payload: CredentialPayload::Token {
            access_token: "tok-merged-123".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };

    // 同 UID 再次 upsert 自动合并双轨凭据
    let upserted = db
        .upsert_account(&master_key, Some("Qoder 主力"), &token_env)
        .expect("merge upsert");
    assert_eq!(upserted.id, created.id);
    assert!(upserted.has_local_snapshot);
    assert!(upserted.has_api_token);

    // 另一个账号使用 bind_account_credential 从快照升级到双轨
    let mut files2 = HashMap::new();
    files2.insert("auth.v1.dat".to_string(), BASE64.encode(b"v10other"));
    let snap2 = CredentialEnvelope {
        tool_id: "qoder_cn".to_string(),
        uid: "qoder_cn_other999999".to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::LocalSnapshot { files: files2 },
    };
    let acc2 = db
        .upsert_account(&master_key, Some("Qoder 副号"), &snap2)
        .expect("acc2");
    let bind_tok = CredentialEnvelope {
        tool_id: "qoder_cn".to_string(),
        uid: "real_uid_9999".to_string(),
        display_name: Some("Bob".to_string()),
        display_email: Some("bob@example.com".to_string()),
        payload: CredentialPayload::Token {
            access_token: "tok-bob-456".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let bound = db
        .bind_account_credential(&master_key, &acc2.id, None, &bind_tok)
        .expect("bind");
    assert!(bound.has_local_snapshot);
    assert!(bound.has_api_token);
    assert_eq!(bound.label, "Qoder 副号");

    // set_active_on_client 互斥切换
    db.set_active_on_client("qoder_cn", &created.id)
        .expect("set active 1");
    db.set_active_on_client("qoder_cn", &acc2.id)
        .expect("set active 2");
    let all = db.list_accounts(Some("qoder_cn")).expect("list");
    assert_eq!(all.iter().filter(|a| a.is_active_on_client).count(), 1);
    assert!(
        all.iter()
            .find(|a| a.id == acc2.id)
            .unwrap()
            .is_active_on_client
    );

    // app_settings 读写
    db.set_setting("app.settings", r#"{"jitterMinMs":2000}"#)
        .expect("set setting");
    assert_eq!(
        db.get_setting("app.settings")
            .expect("get setting")
            .as_deref(),
        Some(r#"{"jitterMinMs":2000}"#)
    );

    // 删号必须回收按账号 id 存储的豆包拒绝标记，避免 app_settings 随导入/删除增长
    let reject_key = doubaowork_claim_reject_key(&acc2.id);
    db.set_setting(&reject_key, "\"2026-12-04T10:00:00+08:00\"")
        .expect("set reject marker");
    db.delete_account(&acc2.id).expect("delete account");
    assert!(
        db.get_setting(&reject_key)
            .expect("get reject marker")
            .is_none(),
        "删号后不应残留按账号 id 的 app_settings"
    );

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn list_accounts_keeps_creation_order_after_updates() {
    let db_path = temp_db_path("order");
    let db = QwitchDatabase::open(&db_path).expect("open db");
    let master_key = [9u8; 32];

    let mut ids = Vec::new();
    for (uid, label) in [
        ("u_first", "first"),
        ("u_second", "second"),
        ("u_third", "third"),
    ] {
        let env = CredentialEnvelope {
            tool_id: "trae_cn".to_string(),
            uid: uid.to_string(),
            display_name: None,
            display_email: None,
            payload: CredentialPayload::Token {
                access_token: "tok".to_string(),
                refresh_token: None,
                expires_at: None,
                extra: HashMap::new(),
            },
        };
        ids.push(
            db.upsert_account(&master_key, Some(label), &env)
                .expect("insert account")
                .id,
        );
    }

    // 模拟 later 账号被频繁更新：创建顺序与更新顺序相反
    {
        let conn = db.conn.lock().unwrap();
        conn.execute(
                "UPDATE accounts SET created_at='2026-01-01T00:00:03Z', updated_at='2026-01-03T00:00:00Z' WHERE label='third'",
                [],
            )
            .unwrap();
        conn.execute(
                "UPDATE accounts SET created_at='2026-01-01T00:00:02Z', updated_at='2026-01-02T00:00:00Z' WHERE label='second'",
                [],
            )
            .unwrap();
        conn.execute(
                "UPDATE accounts SET created_at='2026-01-01T00:00:01Z', updated_at='2026-01-01T00:00:00Z' WHERE label='first'",
                [],
            )
            .unwrap();
    }

    let labels: Vec<String> = db
        .list_accounts(Some("trae_cn"))
        .expect("list")
        .into_iter()
        .map(|a| a.label)
        .collect();
    assert_eq!(labels, vec!["first", "second", "third"]);

    // 本机正在使用的账号必须置顶，其余仍按添加时间升序
    db.set_active_on_client("trae_cn", &ids[1])
        .expect("set active");
    let labels_with_active: Vec<String> = db
        .list_accounts(Some("trae_cn"))
        .expect("list")
        .into_iter()
        .map(|a| a.label)
        .collect();
    assert_eq!(labels_with_active, vec!["second", "first", "third"]);

    let all_tools: Vec<String> = db
        .list_accounts(None)
        .expect("list all")
        .into_iter()
        .map(|a| a.label)
        .collect();
    assert_eq!(all_tools, vec!["second", "first", "third"]);

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn account_summary_quota_subquery_uses_quota_account_index() {
    let db_path = temp_db_path("quota_plan");
    let db = QwitchDatabase::open(&db_path).expect("open db");
    let plan: Vec<String> = {
        let conn = db.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "EXPLAIN QUERY PLAN SELECT a.id, q.fetched_at FROM accounts a
                 LEFT JOIN quota_snapshots q ON q.id = (
                     SELECT q2.id FROM quota_snapshots q2
                     WHERE q2.account_id = a.id
                     ORDER BY q2.fetched_at DESC, q2.rowid DESC
                     LIMIT 1
                 )
                 WHERE a.id = ?1",
            )
            .unwrap();
        let rows = stmt
            .query_map(params!["x"], |row| row.get::<_, String>(3))
            .unwrap();
        rows.map(|r| r.unwrap()).collect()
    };
    let joined = plan.join("\n");
    assert!(joined.contains("idx_quota_account"), "{joined}");
    assert!(
        !joined.contains("USE TEMP B-TREE FOR ORDER BY"),
        "quota subquery must not sort by expression: {joined}"
    );
    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn action_logs_archive_retention_restore_and_delete() {
    let db_path = temp_db_path("logs");
    let db = QwitchDatabase::open(&db_path).expect("open db");

    db.append_action_log(None, "trae_cn", "query", "success", None, "查额成功 1")
        .unwrap();
    db.append_action_log(None, "trae_cn", "claim", "skipped", None, "今日已签")
        .unwrap();
    db.append_action_log(None, "workbuddy", "claim", "success", None, "签到 +10")
        .unwrap();
    db.append_action_log(
        None,
        "qoder_cn",
        "query",
        "failed",
        Some(&UnifiedErrorCode::AuthExpired),
        "会话过期",
    )
    .unwrap();

    let stats = db.get_action_log_stats().unwrap();
    assert_eq!(stats.active_count, 4);
    assert_eq!(stats.archived_count, 0);
    assert_eq!(stats.failed_active_count, 1);
    assert_eq!(stats.noise_active_count, 2);

    // 仅归档冗余日常日志（query/success + skipped），保留签到成功与异常失败
    let archived_redundant = db
        .archive_action_logs(&ActionLogCleanupRequest {
            redundant_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(archived_redundant, 2);

    let active = db.list_action_logs(LogScope::Active, 50, 0, None).unwrap();
    assert_eq!(active.len(), 2);
    let archived = db
        .list_action_logs(LogScope::Archived, 50, 0, None)
        .unwrap();
    assert_eq!(archived.len(), 2);
    assert!(archived.iter().all(|item| item.archived_at.is_some()));

    // 按最大活跃条数策略保留最新 1 条，将较旧的 1 条自动归档
    let retained = db.apply_log_retention(0, 1).unwrap();
    assert_eq!(retained, 1);
    assert_eq!(
        db.list_action_logs(LogScope::Active, 50, 0, None)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.list_action_logs(LogScope::Archived, 50, 0, None)
            .unwrap()
            .len(),
        3
    );

    // 从归档恢复单条并彻底清空剩余已归档日志
    let restore_id = archived[0].id;
    let restored = db
        .unarchive_action_logs(&ActionLogCleanupRequest {
            ids: Some(vec![restore_id]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(restored, 1);
    assert_eq!(
        db.list_action_logs(LogScope::Active, 50, 0, None)
            .unwrap()
            .len(),
        2
    );

    let deleted = db
        .delete_action_logs(&ActionLogCleanupRequest {
            scope: Some(LogScope::Archived),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(deleted, 2);
    assert_eq!(
        db.list_action_logs(LogScope::Archived, 50, 0, None)
            .unwrap()
            .len(),
        0
    );

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn quota_snapshot_join_retention_and_rename_account() {
    let db_path = temp_db_path("snapshots");
    let db = QwitchDatabase::open(&db_path).expect("open db");
    let master_key = [9u8; 32];

    let env = CredentialEnvelope {
        tool_id: "trae_cn".to_string(),
        uid: "u_snap_123456".to_string(),
        display_name: Some("SnapUser".to_string()),
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "tok-1".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let acc = db
        .upsert_account(&master_key, Some("初始名称"), &env)
        .unwrap();

    let renamed = db.update_account_label(&acc.id, "新备注名").unwrap();
    assert_eq!(renamed.label, "新备注名");

    for i in 0..25 {
        let snap = QuotaSnapshot {
            plan_name: Some(format!("Plan-{i}")),
            claim_status: ClaimStatus::Available,
            buckets: vec![QuotaBucket {
                has_total: true,
                key: "k".into(),
                label: "额度".into(),
                used: i as f64,
                total: 100.0,
                remaining: (100 - i) as f64,
                unit: "Credits".into(),
                reset_at: None,
            }],
            fetched_at: format!("2026-11-18T12:{i:02}:00Z"),
        };
        db.save_quota_snapshot(&acc.id, &snap).unwrap();
    }

    let listed = db.list_accounts(Some("trae_cn")).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0]
            .latest_quota
            .as_ref()
            .and_then(|q| q.plan_name.as_deref()),
        Some("Plan-24")
    );

    let conn = db.conn.lock().unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM quota_snapshots WHERE account_id = ?1",
            params![acc.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 20);
    drop(conn);

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn cross_day_claim_status_resets_stale_snapshot_and_keeps_same_cst_day() {
    let db_path = temp_db_path("cross_day_claim");
    let db = QwitchDatabase::open(&db_path).expect("open db");
    let master_key = [7u8; 32];

    let env = CredentialEnvelope {
        tool_id: "trae_cn".to_string(),
        uid: "u_cross_day_1".to_string(),
        display_name: Some("CrossDayUser".to_string()),
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "tok-cross".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let acc = db
        .upsert_account(&master_key, Some("跨天账号"), &env)
        .unwrap();

    // 保存一条昨天 UTC+8 的已签到快照，经过数据库读取后今日应归零为 Unknown
    let yesterday_snap = QuotaSnapshot {
        plan_name: Some("Pro".into()),
        claim_status: ClaimStatus::Claimed,
        buckets: vec![],
        fetched_at: "2020-01-01T10:00:00+08:00".into(),
    };
    db.save_quota_snapshot(&acc.id, &yesterday_snap).unwrap();
    let loaded_yesterday = db.get_account_summary(&acc.id).unwrap();
    assert_eq!(
        loaded_yesterday
            .latest_quota
            .as_ref()
            .map(|q| &q.claim_status),
        Some(&ClaimStatus::Unknown)
    );

    // 保存一条今日 UTC+8 的已签到快照，应保持 Claimed
    let today_now_rfc3339 = Utc::now().to_rfc3339();
    let today_snap = QuotaSnapshot {
        plan_name: Some("Pro".into()),
        claim_status: ClaimStatus::Claimed,
        buckets: vec![],
        fetched_at: today_now_rfc3339.clone(),
    };
    db.save_quota_snapshot(&acc.id, &today_snap).unwrap();
    let loaded_today = db.get_account_summary(&acc.id).unwrap();
    assert_eq!(
        loaded_today.latest_quota.as_ref().map(|q| &q.claim_status),
        Some(&ClaimStatus::Claimed)
    );

    // 直接测试跨天 boundary（UTC 16:30 即 UTC+8 次日 00:30 vs 同日 15:30 即 UTC+8 当日 23:30）
    let today_cst = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
    assert!(is_same_cst_day("2026-11-17T16:30:00Z", today_cst));
    assert!(!is_same_cst_day("2026-11-17T15:30:00Z", today_cst));
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Claimed,
            "2026-11-17T15:30:00Z",
            Some("2026-11-17T15:00:00Z"),
            today_cst,
            "trae_cn"
        ),
        ClaimStatus::Unknown
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Claimed,
            "2026-11-17T16:30:00Z",
            None,
            today_cst,
            "trae_cn"
        ),
        ClaimStatus::Claimed
    );
    // 每日重置型工具：宽限窗内（60s）今日已领 + 服务端缓存仍返回 Available → 兜底 Claimed
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Available,
            "2026-11-18T01:01:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "workbuddy"
        ),
        ClaimStatus::Claimed
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Available,
            "2026-11-18T01:01:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "minimax_code_cn"
        ),
        ClaimStatus::Claimed
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Unknown,
            "2026-11-18T02:00:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "minimax_code_cn"
        ),
        ClaimStatus::Claimed
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Available,
            "2026-11-18T01:01:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "lobsterai"
        ),
        ClaimStatus::Claimed
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Unknown,
            "2026-11-18T02:00:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "lobsterai"
        ),
        ClaimStatus::Claimed
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Available,
            "2026-11-18T01:01:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "doubaowork"
        ),
        ClaimStatus::Claimed
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Unknown,
            "2026-11-18T02:00:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "doubaowork"
        ),
        ClaimStatus::Claimed
    );
    // 超过 120s 宽限窗后，服务端仍明确返回 Available → 以服务端真实状态为准
    for tool_id in ["minimax_code_cn", "workbuddy", "lobsterai", "doubaowork"] {
        assert_eq!(
            normalize_daily_claim_status_on_date(
                ClaimStatus::Available,
                "2026-11-18T02:00:00Z",
                Some("2026-11-18T01:00:00Z"),
                today_cst,
                tool_id
            ),
            ClaimStatus::Available,
            "stale local last_claimed_at must not mask fresh Available for {tool_id}"
        );
    }
    // Qoder 活动按周期：今日已领不覆盖新出现的 Available 活动
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Available,
            "2026-11-18T02:00:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "qoder_cn"
        ),
        ClaimStatus::Available
    );

    let _ = std::fs::remove_file(&db_path);
}

fn temp_data_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("qwitch_fp_test_{tag}_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn token_envelope(uid: &str) -> CredentialEnvelope {
    CredentialEnvelope {
        tool_id: "qoder_cn".to_string(),
        uid: uid.to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "tok-fingerprint-test".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    }
}

#[test]
fn key_fingerprint_guards_wrong_key_and_never_blesses_it() {
    let dir = temp_data_dir("guard");
    let db_path = dir.join("qwitch.db");
    let db = QwitchDatabase::open(&db_path).expect("open");
    let key_a = [1u8; 32];
    let key_b = [2u8; 32];

    // 空库：首次写入指纹，重复校验通过；空库孤儿 key_id 也允许重初始化
    db.verify_or_init_key_fingerprint(&dir, &key_a)
        .expect("init empty");
    assert!(dir.join("key_id").exists());
    db.verify_or_init_key_fingerprint(&dir, &key_a)
        .expect("same key");
    db.verify_or_init_key_fingerprint(&dir, &key_b)
        .expect("empty db resets orphan key_id");
    assert_eq!(
        std::fs::read_to_string(dir.join("key_id")).unwrap().trim(),
        crypto::key_fingerprint(&key_b)
    );
    db.verify_or_init_key_fingerprint(&dir, &key_a)
        .expect("reset back to key_a");

    // 有加密账号后指纹不匹配 → 拒绝，且解密失败不改写账号状态
    let acc = db
        .upsert_account(&key_a, Some("指纹测试"), &token_envelope("fp_user_1"))
        .expect("insert");
    assert!(db.verify_or_init_key_fingerprint(&dir, &key_b).is_err());
    let err = db
        .get_account_credential(&key_b, &acc.id)
        .expect_err("wrong key must fail");
    assert!(matches!(err, StorageError::Crypto(_)));
    let summary = db.get_account_summary(&acc.id).expect("summary");
    assert_eq!(
        summary.status,
        AccountStatus::Active,
        "解密失败不得改写账号状态"
    );

    let _ = std::fs::remove_dir_all(&dir);

    // 已有账号但无指纹记录：错误密钥不得被"祝福"写入指纹
    let dir = temp_data_dir("nobless");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    db.upsert_account(&key_a, Some("无指纹"), &token_envelope("fp_user_2"))
        .expect("insert");
    assert!(db.verify_or_init_key_fingerprint(&dir, &key_b).is_err());
    assert!(!dir.join("key_id").exists(), "错误密钥不得写入指纹");
    db.verify_or_init_key_fingerprint(&dir, &key_a)
        .expect("correct key blesses");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_id_matching_but_sample_undecryptable_is_rejected() {
    let dir = temp_data_dir("fpsplit");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let key_a = [41u8; 32];
    let key_b = [42u8; 32];
    db.upsert_account(&key_a, Some("数据属于A"), &token_envelope("fp_split_uid"))
        .expect("insert with A");
    // 伪造指向 B 的 key_id（部分备份恢复场景）：指纹匹配 B 但数据属于 A
    std::fs::write(dir.join("key_id"), crypto::key_fingerprint(&key_b)).unwrap();
    assert!(
        db.verify_or_init_key_fingerprint(&dir, &key_b).is_err(),
        "指纹匹配但样本解不开必须拒启"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reimport_preserves_custom_label_and_paused_status_and_rejects_uid_mismatch() {
    let db_path = temp_db_path("protect");
    let db = QwitchDatabase::open(&db_path).expect("open");
    let key = [21u8; 32];

    let env_a = token_envelope("real_uid_aaa111");
    let acc = db
        .upsert_account(&key, Some("主力号"), &env_a)
        .expect("insert");
    assert_eq!(acc.label, "主力号");

    // 显式停用后重新导入（无显式备注）：备注与停用状态均不被覆盖
    db.update_account_status(&acc.id, AccountStatus::Disabled)
        .expect("disable");
    let mut env_a2 = token_envelope("real_uid_aaa111");
    env_a2.display_name = Some("官方昵称".to_string());
    let again = db.upsert_account(&key, None, &env_a2).expect("reimport");
    assert_eq!(again.id, acc.id);
    assert_eq!(again.label, "主力号", "默认展示名不得覆盖用户自定义备注");
    assert_eq!(
        again.status,
        AccountStatus::Disabled,
        "重新导入不得复活已停用账号"
    );

    // 显式备注仍可覆盖
    let renamed = db
        .upsert_account(&key, Some("新备注"), &env_a2)
        .expect("rename via import");
    assert_eq!(renamed.label, "新备注");

    // risk_paused 同样保护
    db.update_account_status(&acc.id, AccountStatus::RiskPaused)
        .expect("pause");
    let paused = db
        .upsert_account(&key, None, &env_a2)
        .expect("reimport paused");
    assert_eq!(paused.status, AccountStatus::RiskPaused);

    // A 卡绑定 B 凭据：双方真实 UID 不一致必须拒绝
    let env_b = token_envelope("real_uid_bbb222");
    let err = db
        .bind_account_credential(&key, &acc.id, None, &env_b)
        .expect_err("must reject");
    assert!(
        err.to_string()
            .contains("ERR_STORAGE_CREDENTIAL_OWNER_MISMATCH|"),
        "unexpected error: {err}"
    );
    let summary = db.get_account_summary(&acc.id).expect("summary");
    assert_eq!(
        summary.uid_masked,
        crypto::mask_uid("real_uid_aaa111"),
        "拒绝后原账号身份不变"
    );

    // fallback UID 目标允许被真实 UID 升级
    let fallback_env = token_envelope("wb_manual_temp123");
    let fb = db
        .upsert_account(&key, None, &fallback_env)
        .expect("fallback insert");
    let bound = db
        .bind_account_credential(&key, &fb.id, None, &env_b)
        .expect("fallback bind ok");
    assert_eq!(bound.uid_masked, crypto::mask_uid("real_uid_bbb222"));

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn default_label_never_contains_plain_pii() {
    let mut env = token_envelope("user_plain_uid_99");
    env.display_name = None;
    env.display_email = Some("alice@example.com".to_string());
    assert_eq!(default_account_label(&env), "al***@example.com");

    env.display_email = Some("13812345678".to_string());
    assert_eq!(default_account_label(&env), "138****5678");

    env.display_email = None;
    assert_eq!(
        default_account_label(&env),
        crypto::mask_uid("user_plain_uid_99")
    );

    // 含空格的昵称也必须脱敏内嵌邮箱/手机号，不能整体跳过
    env.display_name = Some("张三 zhangsan@example.com".to_string());
    assert_eq!(default_account_label(&env), "张三 zh***@example.com");
    env.display_name = Some("13812345678 张三".to_string());
    assert_eq!(default_account_label(&env), "138****5678 张三");
    env.display_name = Some("Alice (alice@example.com)".to_string());
    assert_eq!(default_account_label(&env), "Alice (al***@example.com)");
    // 已脱敏串与普通昵称保持原样
    env.display_name = Some("WorkBuddy (138****5678)".to_string());
    assert_eq!(default_account_label(&env), "WorkBuddy (138****5678)");
    env.display_name = Some("Work @ Office".to_string());
    assert_eq!(default_account_label(&env), "Work @ Office");
}

#[test]
fn delete_logs_empty_request_defaults_to_active_scope() {
    let db_path = temp_db_path("delscope");
    let db = QwitchDatabase::open(&db_path).expect("open");
    db.append_action_log(None, "trae_cn", "import", "success", None, "活跃日志")
        .unwrap();
    db.append_action_log(None, "trae_cn", "claim", "success", None, "待归档日志")
        .unwrap();
    db.archive_action_logs(&ActionLogCleanupRequest {
        action_type: Some("claim".to_string()),
        ..Default::default()
    })
    .expect("archive");

    let deleted = db
        .delete_action_logs(&ActionLogCleanupRequest::default())
        .expect("delete");
    assert_eq!(deleted, 1, "空请求默认只删除活跃日志，不得清空归档");
    let archived = db
        .list_action_logs(LogScope::Archived, 100, 0, None)
        .expect("list");
    assert_eq!(archived.len(), 1);

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn legacy_pii_migration_masks_labels_and_logs_once() {
    let dir = temp_data_dir("pii");
    let db_path = dir.join("qwitch.db");
    let db = QwitchDatabase::open(&db_path).expect("open");
    let key = [31u8; 32];

    let env = token_envelope("legacy_uid_123456");
    db.upsert_account(&key, Some("alice@example.com"), &env)
        .expect("insert legacy label");
    let env_compound = token_envelope("legacy_uid_compound");
    db.upsert_account(&key, Some("Alice (alice@example.com)"), &env_compound)
        .expect("insert compound label");
    // 绕过写入即脱敏，直接插入旧版明文日志行，真实覆盖迁移路径
    db.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO action_logs (account_id, tool_id, action_type, result_status, error_code, message_sanitized, created_at)
                 VALUES (NULL, 'qoder_cn', 'import', 'success', NULL, ?1, ?2)",
                params![
                    "已导入 alice@example.com (13812345678)",
                    Utc::now().to_rfc3339()
                ],
            )
            .expect("insert legacy plaintext log");

    db.migrate_legacy_pii(&key).expect("migrate");

    let accs = db.list_accounts(None).expect("list");
    let labels: Vec<&str> = accs.iter().map(|a| a.label.as_str()).collect();
    assert!(labels.contains(&"al***@example.com"));
    assert!(labels.contains(&"Alice (al***@example.com)"));
    let logs = db
        .list_action_logs(LogScope::All, 100, 0, None)
        .expect("logs");
    assert!(!logs[0].message_sanitized.contains("alice@example.com"));
    assert!(!logs[0].message_sanitized.contains("13812345678"));
    assert!(
        !dir.join("qwitch.db.pre-pii-migration.bak").exists(),
        "迁移提交成功后必须清理含明文 PII 的临时备份"
    );

    // 幂等：标记后再次运行不改动（即使标签又被写成明文）
    db.upsert_account(&key, Some("bob@example.com"), &env)
        .expect("relabel");
    db.migrate_legacy_pii(&key).expect("migrate again");
    let accs = db.list_accounts(None).expect("list");
    let target_acc = accs
        .iter()
        .find(|a| a.uid_masked == crypto::mask_uid("legacy_uid_123456"))
        .expect("target acc exists");
    assert_eq!(
        target_acc.label, "bob@example.com",
        "已标记迁移不得重复执行"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn log_params_and_migration_sanitize_pii_in_message_params() {
    let dir = temp_data_dir("pii_params");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let key = [44u8; 32];

    let raw_params = crate::storage::log_params(&[
        ("label", "alice@corp.com"),
        ("detail", "Bearer sk-secret1234567890"),
    ]);
    assert!(!raw_params.contains("alice@corp.com"));
    assert!(!raw_params.contains("sk-secret1234567890"));

    // 模拟历史库直接写入未脱敏的 message_params
    {
        let conn = db.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO action_logs (account_id, tool_id, action_type, result_status, error_code, message_sanitized, message_key, message_params, created_at)
             VALUES (NULL, 'trae_cn', 'switch', 'failed', NULL, 'msg', 'log.key', ?1, '2026-12-01T00:00:00Z')",
            rusqlite::params![r#"{"label":"bob@example.com","detail":"Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig"}"#],
        )
        .unwrap();
    }

    db.migrate_legacy_pii(&key).expect("migrate");
    let logs = db.list_action_logs(LogScope::Active, 10, 0, None).unwrap();
    let stored = logs[0].message_params.as_deref().unwrap();
    assert!(
        !stored.contains("bob@example.com"),
        "email leaked: {stored}"
    );
    assert!(
        !stored.contains("eyJhbGciOiJIUzI1NiJ9"),
        "jwt leaked: {stored}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bind_recovers_paused_and_expired_with_token_clean_db_skips_bak_and_tz_snapshot_sort() {
    // 1. 干净空库执行 PII 迁移不生成冗余 .bak，且不误伤 "Work @ Office"
    let dir = temp_data_dir("clean_pii");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let key = [33u8; 32];
    let mut work_env = token_envelope("u_work_1");
    work_env.display_name = Some("Work @ Office".to_string());
    let acc = db.upsert_account(&key, None, &work_env).expect("insert");
    assert_eq!(acc.label, "Work @ Office");
    db.migrate_legacy_pii(&key).expect("clean migrate");
    assert!(!dir.join("qwitch.db.pre-pii-migration.bak").exists());
    assert_eq!(
        db.get_account_summary(&acc.id).unwrap().label,
        "Work @ Office"
    );
    let _ = std::fs::remove_dir_all(&dir);

    // 2. bind_account_credential 带 Token 恢复 Expired / RiskPaused，保留 Disabled；无 Token 仅快照不恢复
    let db_path = temp_db_path("bind_recover");
    let db = QwitchDatabase::open(&db_path).expect("open");
    let snap_only = CredentialEnvelope {
        tool_id: "qoder_cn".to_string(),
        uid: "qoder_cn_snap999999".to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::LocalSnapshot {
            files: HashMap::from([("auth.v1.dat".into(), BASE64.encode(b"dat"))]),
        },
    };
    let acc = db
        .upsert_account(&key, Some("暂停号"), &snap_only)
        .expect("insert");
    db.update_account_status(&acc.id, AccountStatus::RiskPaused)
        .expect("pause");
    let still_paused = db
        .bind_account_credential(&key, &acc.id, None, &snap_only)
        .expect("bind snap");
    assert_eq!(still_paused.status, AccountStatus::RiskPaused);

    let tok_env = token_envelope("real_uid_recover");
    let recovered = db
        .bind_account_credential(&key, &acc.id, None, &tok_env)
        .expect("bind token");
    assert_eq!(recovered.status, AccountStatus::Active);

    db.update_account_status(&acc.id, AccountStatus::Disabled)
        .expect("disable");
    let still_disabled = db
        .bind_account_credential(&key, &acc.id, None, &tok_env)
        .expect("bind disabled");
    assert_eq!(still_disabled.status, AccountStatus::Disabled);

    // 3. Unknown + 今日已签在每日重置型工具上返回 Claimed，Qoder 保持 Unknown
    let today_cst = NaiveDate::from_ymd_opt(2026, 11, 18).unwrap();
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Unknown,
            "2026-11-18T01:00:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "trae_cn"
        ),
        ClaimStatus::Claimed
    );
    assert_eq!(
        normalize_daily_claim_status_on_date(
            ClaimStatus::Unknown,
            "2026-11-18T01:00:00Z",
            Some("2026-11-18T01:00:00Z"),
            today_cst,
            "qoder_cn"
        ),
        ClaimStatus::Unknown
    );

    // 4. 不同时区时间戳统一归约成 UTC，按真实时间先后排序（含未归一化的历史原始行）
    let older_later_clock = QuotaSnapshot {
        plan_name: Some("Older".into()),
        claim_status: ClaimStatus::Available,
        buckets: vec![],
        fetched_at: "2026-11-18T11:00:00+08:00".into(), // UTC 03:00
    };
    let newer_earlier_clock = QuotaSnapshot {
        plan_name: Some("Newer".into()),
        claim_status: ClaimStatus::Claimed,
        buckets: vec![],
        fetched_at: "2026-11-18T04:00:00Z".into(), // UTC 04:00
    };
    db.save_quota_snapshot(&acc.id, &older_later_clock).unwrap();
    db.save_quota_snapshot(&acc.id, &newer_earlier_clock)
        .unwrap();
    let latest = db.get_account_summary(&acc.id).unwrap();
    assert_eq!(
        latest
            .latest_quota
            .as_ref()
            .and_then(|q| q.plan_name.as_deref()),
        Some("Newer")
    );

    // 模拟 v5 之前的旧库：直接插入未归一化 +08:00 历史行，并把 user_version 退回 4；
    // 重新打开时 v5 迁移会把 fetched_at 归一化为 UTC Z，之后按字典序排序仍等价时间序。
    {
        let conn = db.conn.lock().unwrap();
        conn.execute(
                "INSERT INTO quota_snapshots (id, account_id, plan_name, claim_status, buckets_json, fetched_at)
                 VALUES ('raw-older', ?1, 'LegacyOlder', 'available', '[]', '2026-11-19T11:30:00+08:00')",
                params![acc.id],
            )
            .unwrap();
        conn.execute(
                "INSERT INTO quota_snapshots (id, account_id, plan_name, claim_status, buckets_json, fetched_at)
                 VALUES ('raw-newer', ?1, 'LegacyNewer', 'claimed', '[]', '2026-11-19T05:00:00Z')",
                params![acc.id],
            )
            .unwrap();
        conn.execute_batch("PRAGMA user_version = 4").unwrap();
    }
    drop(db);
    let db = QwitchDatabase::open(&db_path).expect("reopen db for v5 migration");
    let latest_mixed = db.get_account_summary(&acc.id).unwrap();
    assert_eq!(
        latest_mixed
            .latest_quota
            .as_ref()
            .and_then(|q| q.plan_name.as_deref()),
        Some("LegacyNewer")
    );

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn orphan_key_id_with_empty_db_allows_reinit() {
    let dir = temp_data_dir("orphan_fp");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open empty db");
    let old_key = [51u8; 32];
    let new_key = [52u8; 32];
    std::fs::write(dir.join("key_id"), crypto::key_fingerprint(&old_key)).unwrap();

    db.verify_or_init_key_fingerprint(&dir, &new_key)
        .expect("empty db must overwrite orphan key_id");
    assert_eq!(
        std::fs::read_to_string(dir.join("key_id")).unwrap().trim(),
        crypto::key_fingerprint(&new_key)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_sample_allows_boot_when_first_row_corrupt_and_second_decrypts() {
    let dir = temp_data_dir("multisample");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let key_good = [61u8; 32];

    let acc_good = db
        .upsert_account(&key_good, Some("好账号"), &token_envelope("good_uid_1"))
        .expect("insert good");
    let acc_bad = db
        .upsert_account(&key_good, Some("损坏账号"), &token_envelope("bad_uid_2"))
        .expect("insert second");
    {
        // 把最新一条密文写坏（确保 credential_sample_blobs DESC 首位就是坏样本）
        let conn = db.conn.lock().unwrap();
        conn.execute(
                "UPDATE accounts SET encrypted_credential = ?1, updated_at = '2099-01-01T00:00:00Z' WHERE id = ?2",
                params![vec![9u8; 32], acc_bad.id],
            )
            .unwrap();
        conn.execute(
            "UPDATE accounts SET updated_at = '2026-01-01T00:00:00Z' WHERE id = ?1",
            params![acc_good.id],
        )
        .unwrap();
    }

    let samples = db.credential_sample_blobs(5).expect("samples");
    assert_eq!(samples.len(), 2);
    db.verify_or_init_key_fingerprint(&dir, &key_good)
        .expect("multi-sample verification must succeed via second healthy row");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn action_logs_before_id_cursor_avoids_drift_on_insert() {
    let db_path = temp_db_path("log_cursor");
    let db = QwitchDatabase::open(&db_path).expect("open");
    for i in 1..=5 {
        db.append_action_log(
            None,
            "trae_cn",
            "query",
            "success",
            None,
            &format!("条目 {i}"),
        )
        .unwrap();
    }
    let page1 = db.list_action_logs(LogScope::Active, 2, 0, None).unwrap();
    assert_eq!(page1.len(), 2);
    let cursor = page1.last().unwrap().id;

    // 翻页前插入两条新日志；游标分页下第二页不应出现重复或漏项
    db.append_action_log(None, "trae_cn", "query", "success", None, "新条目 6")
        .unwrap();
    db.append_action_log(None, "trae_cn", "query", "success", None, "新条目 7")
        .unwrap();

    let page2 = db
        .list_action_logs(LogScope::Active, 2, 0, Some(cursor))
        .unwrap();
    let page3 = db
        .list_action_logs(LogScope::Active, 2, 0, Some(page2.last().unwrap().id))
        .unwrap();
    assert_eq!(page2.len(), 2);
    assert_eq!(page3.len(), 1);
    let seen_ids: Vec<i64> = page1
        .iter()
        .chain(page2.iter())
        .chain(page3.iter())
        .map(|l| l.id)
        .collect();
    assert!(seen_ids.windows(2).all(|w| w[0] > w[1]));

    let _ = std::fs::remove_file(&db_path);
}

#[test]
fn apply_log_retention_purges_archived_beyond_window() {
    let db = QwitchDatabase::open(&temp_db_path("logpurge")).expect("open db");
    db.append_action_log(None, "trae_cn", "query", "success", None, "查额成功")
        .unwrap();
    // 标记为「已归档且归档时间极早」，模拟超过保留窗口的归档日志
    db.conn
        .lock()
        .expect("lock")
        .execute(
            "UPDATE action_logs SET archived_at = ?1",
            rusqlite::params!["2000-01-01T00:00:00+00:00"],
        )
        .expect("mark archived");
    assert_eq!(
        db.list_action_logs(LogScope::Archived, 50, 0, None)
            .unwrap()
            .len(),
        1
    );
    // 保留窗口 30 天：归档早于窗口 → 自动清底删除
    db.apply_log_retention(30, 0).unwrap();
    assert_eq!(
        db.list_action_logs(LogScope::Archived, 50, 0, None)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(db.get_action_log_stats().unwrap().archived_count, 0);
}

#[test]
fn corrupted_key_id_is_treated_as_missing_instead_of_conflict() {
    let dir = temp_data_dir("corrupt_keyid");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let key = [7u8; 32];
    let expected = crypto::key_fingerprint(&key);

    // 建立真实账号，使「指纹冲突」分支真正可达（空库会走重置路径，测不到问题）
    db.upsert_account(&key, Some("损坏指纹"), &token_envelope("corrupt_uid"))
        .expect("insert");
    db.verify_or_init_key_fingerprint(&dir, &key)
        .expect("init fingerprint");
    assert_eq!(
        std::fs::read_to_string(dir.join("key_id")).unwrap().trim(),
        expected
    );

    // 模拟写入中途断电留下的各种损坏形态：均应按「指纹缺失」重建，而不是拒绝启动
    for corrupted in [
        "",                                 // 空文件
        &expected[..16],                    // 截断一半
        &expected[..31],                    // 少一个字符
        "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz", // 非十六进制
        "\0\0\0\0",                         // 二进制垃圾
    ] {
        std::fs::write(dir.join("key_id"), corrupted.as_bytes()).expect("write corrupted");
        db.verify_or_init_key_fingerprint(&dir, &key)
            .unwrap_or_else(|e| panic!("损坏 key_id {corrupted:?} 不应导致拒启: {e}"));
        assert_eq!(
            std::fs::read_to_string(dir.join("key_id")).unwrap().trim(),
            expected,
            "损坏内容 {corrupted:?} 应被原子重建为正确指纹"
        );
    }

    // 重建后仍能正常解密既有凭据（证明未被误判为冲突而丢数据）
    let accounts = db.list_accounts(None).expect("list");
    assert_eq!(accounts.len(), 1);
    db.get_account_credential(&key, &accounts[0].id)
        .expect("credential still decryptable");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_id_write_leaves_no_temp_file_and_is_0600() {
    let dir = temp_data_dir("keyid_atomic");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let key = [9u8; 32];

    db.verify_or_init_key_fingerprint(&dir, &key)
        .expect("init fingerprint");

    // 原子写不得残留临时文件
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .expect("read dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with(".key_id.tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "原子写不应残留临时文件，实际残留: {leftovers:?}"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("key_id"))
            .expect("stat key_id")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "key_id 必须是 0600，实际 {mode:o}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn aad_migration_records_undecryptable_rows_and_retries_next_boot() {
    let dir = temp_data_dir("aad_legacy_track");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let key = [3u8; 32];

    // 一个正常账号 + 一个用「错误密钥」加密的坏行（模拟历史损坏/密钥错配）
    let good = db
        .upsert_account(&key, Some("正常"), &token_envelope("aad_good"))
        .expect("good");
    let bad = db
        .upsert_account(&key, Some("损坏"), &token_envelope("aad_bad"))
        .expect("bad");

    // 把 bad 的密文替换成无法用当前密钥解密的旧格式字节
    {
        let conn = db.conn.lock().expect("lock");
        conn.execute(
            "UPDATE accounts SET encrypted_credential = ?1 WHERE id = ?2",
            rusqlite::params![
                vec![0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14],
                &bad.id
            ],
        )
        .expect("corrupt blob");
    }

    db.migrate_credential_aad(&key).expect("migrate");

    // 正常行已升级为 AAD 格式
    {
        let conn = db.conn.lock().expect("lock");
        let blob: Vec<u8> = conn
            .query_row(
                "SELECT encrypted_credential FROM accounts WHERE id = ?1",
                rusqlite::params![&good.id],
                |r| r.get(0),
            )
            .expect("read good");
        assert!(crypto::is_aad_sealed(&blob), "可解密行必须升级为 QWA1");
    }

    // 坏行被显式记录，而不是静默跳过
    let legacy = db.legacy_aad_account_ids();
    assert_eq!(legacy, vec![bad.id.clone()], "无法解密的历史行必须被记录");

    // 再次调用迁移应继续尝试（不因已完成标志而提前返回）
    db.migrate_credential_aad(&key).expect("retry migrate");
    assert_eq!(
        db.legacy_aad_account_ids(),
        vec![bad.id.clone()],
        "仍无法解密的行应继续留在待升级列表"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wal_checkpoint_keeps_wal_bounded_under_many_writes() {
    let dir = temp_data_dir("wal_bound");
    let db_path = dir.join("qwitch.db");
    let db = QwitchDatabase::open(&db_path).expect("open");
    let key = [11u8; 32];

    // 大量写入制造 WAL 增长
    for i in 0..300 {
        db.upsert_account(
            &key,
            Some(&format!("acc{i}")),
            &token_envelope(&format!("wal_uid_{i}")),
        )
        .expect("write");
    }

    let wal_path = std::path::PathBuf::from(format!("{}-wal", db_path.display()));
    let wal_before = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

    // TRUNCATE checkpoint 后 WAL 应被清空/显著缩小
    assert!(db.checkpoint_wal_truncate(), "checkpoint 应成功");
    let wal_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);

    assert!(
        wal_after < wal_before.max(1),
        "TRUNCATE checkpoint 后 WAL 应收缩：before={wal_before} after={wal_after}"
    );
    assert!(
        wal_after <= 4096,
        "TRUNCATE 后 WAL 应接近空（当前 {wal_after} 字节）"
    );

    // 数据未丢失
    assert_eq!(db.list_accounts(None).expect("list").len(), 300);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wal_pragmas_are_applied() {
    let dir = temp_data_dir("wal_pragma");
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");
    let conn = db.conn.lock().expect("lock");

    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .expect("journal_mode");
    assert_eq!(mode.to_lowercase(), "wal");

    let secure: i64 = conn
        .query_row("PRAGMA secure_delete", [], |r| r.get(0))
        .expect("secure_delete");
    assert_eq!(secure, 1, "secure_delete 必须开启，避免删除数据残留空闲页");

    let limit: i64 = conn
        .query_row("PRAGMA journal_size_limit", [], |r| r.get(0))
        .expect("journal_size_limit");
    assert_eq!(limit, 4_194_304);

    let autockpt: i64 = conn
        .query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))
        .expect("wal_autocheckpoint");
    assert_eq!(autockpt, 1000);

    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn upsert_snapshot_only_preserves_expired_status() {
    let dir = temp_data_dir("upsert_expired");
    let key = [11u8; 32];
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");

    let mut snap_files = HashMap::new();
    snap_files.insert("doubaowork_profile.zip".to_string(), "AAAA".to_string());
    let mut env_tok = token_envelope("dw_u1");
    env_tok.tool_id = "doubaowork".to_string();
    let acc = db
        .upsert_account(&key, Some("豆包号"), &env_tok)
        .expect("insert");
    db.update_account_status(&acc.id, AccountStatus::Expired)
        .expect("mark expired");

    let env_snap = CredentialEnvelope {
        tool_id: "doubaowork".to_string(),
        uid: "dw_u1".to_string(),
        display_email: None,
        display_name: Some("豆包号".to_string()),
        payload: CredentialPayload::LocalSnapshot { files: snap_files },
    };
    db.upsert_account(&key, None, &env_snap)
        .expect("upsert snapshot only");

    let list = db.list_accounts(Some("doubaowork")).expect("list");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, AccountStatus::Expired);
    assert!(list[0].has_local_snapshot);
    assert!(list[0].has_api_token);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sync_account_profile_updates_auto_label_and_preserves_custom_remark() {
    let dir = temp_data_dir("sync_profile");
    let key = [19u8; 32];
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");

    let mut env1 = token_envelope("u_auto");
    env1.display_name = Some("旧昵称".to_string());
    let auto_acc = db.upsert_account(&key, None, &env1).expect("insert auto");
    assert_eq!(auto_acc.label, "旧昵称");

    let changed = db
        .sync_account_profile(&key, &auto_acc.id, Some("新昵称"), Some("new@example.com"))
        .expect("sync auto");
    assert!(changed);
    let updated_auto = db.get_account_summary(&auto_acc.id).expect("summary");
    assert_eq!(updated_auto.label, "新昵称");
    assert_eq!(
        updated_auto.email_masked.as_deref(),
        Some("ne***@example.com")
    );

    let mut env2 = token_envelope("u_custom");
    env2.display_name = Some("原昵称".to_string());
    let custom_acc = db
        .upsert_account(&key, Some("我的自定义备注"), &env2)
        .expect("insert custom");
    assert_eq!(custom_acc.label, "我的自定义备注");

    let changed_custom = db
        .sync_account_profile(&key, &custom_acc.id, Some("改名后的昵称"), None)
        .expect("sync custom");
    assert!(changed_custom);
    let updated_custom = db.get_account_summary(&custom_acc.id).expect("summary");
    assert_eq!(updated_custom.label, "我的自定义备注");
    assert_eq!(updated_custom.account_name.as_deref(), Some("改名后的昵称"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn auto_fallback_label_gets_structured_key_and_custom_alias_clears_it() {
    let dir = temp_data_dir("auto_label_key");
    let key = [31u8; 32];
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");

    let mut env = token_envelope("");
    env.uid.clear();
    env.display_name = None;
    env.display_email = None;
    let created = db.upsert_account(&key, None, &env).expect("insert");
    assert_eq!(created.label, format!("{} 账号", env.tool_id));
    assert_eq!(created.label_key.as_deref(), Some("account.autoLabel"));
    assert!(created
        .label_params
        .as_deref()
        .is_some_and(|p| p.contains(&env.tool_id)));

    let aliased = db
        .update_account_alias(&key, &created.id, "我的备注")
        .expect("set alias");
    assert_eq!(aliased.label, "我的备注");
    assert!(aliased.label_key.is_none());
    assert!(aliased.label_params.is_none());

    // update_account_label 与 sync_account_profile 同样必须清除旧的 autoLabel 元数据
    let mut env2 = token_envelope("");
    env2.tool_id = "workbuddy".into();
    env2.uid.clear();
    env2.display_name = None;
    env2.display_email = None;
    let created2 = db.upsert_account(&key, None, &env2).expect("insert 2");
    assert_eq!(created2.label_key.as_deref(), Some("account.autoLabel"));

    let updated = db
        .sync_account_profile(&key, &created2.id, Some("SyncedNick"), None)
        .expect("sync profile");
    assert!(updated);
    let after_sync = db.get_account_summary(&created2.id).expect("summary 2");
    assert_eq!(after_sync.label, "SyncedNick");
    assert!(after_sync.label_key.is_none());

    let mut env3 = token_envelope("");
    env3.tool_id = "trae_cn".into();
    env3.uid.clear();
    env3.display_name = None;
    env3.display_email = None;
    let created3 = db.upsert_account(&key, None, &env3).expect("insert 3");
    assert_eq!(created3.label_key.as_deref(), Some("account.autoLabel"));
    let relabeled = db
        .update_account_label(&created3.id, "ManualLabel")
        .expect("update_account_label");
    assert_eq!(relabeled.label, "ManualLabel");
    assert!(relabeled.label_key.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn account_alias_preserves_platform_name_and_restores_on_empty() {
    let dir = temp_data_dir("alias_restore");
    let key = [29u8; 32];
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");

    let mut env = token_envelope("u_alias");
    env.display_name = Some("原昵称".to_string());
    let created = db.upsert_account(&key, None, &env).expect("insert");
    assert_eq!(created.label, "原昵称");
    assert_eq!(created.account_name.as_deref(), Some("原昵称"));

    let aliased = db
        .update_account_alias(&key, &created.id, "主力号")
        .expect("set alias");
    assert_eq!(aliased.label, "主力号");
    assert_eq!(aliased.account_name.as_deref(), Some("原昵称"));

    db.sync_account_profile(&key, &created.id, Some("平台新昵称"), None)
        .expect("sync profile");
    let after_sync = db.get_account_summary(&created.id).expect("after sync");
    assert_eq!(after_sync.label, "主力号");
    assert_eq!(after_sync.account_name.as_deref(), Some("平台新昵称"));

    let restored = db
        .update_account_alias(&key, &created.id, "")
        .expect("restore");
    assert_eq!(restored.label, "平台新昵称");
    assert_eq!(restored.account_name.as_deref(), Some("平台新昵称"));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 回归：码道本机快照账号用 OAuth 重新授权时，合并会保留快照形态，
/// 必须把「独立授权」标记补进快照，否则账号仍是只读、无法参与网关，
/// 用户会以为授权没生效（同账号还会被当成两条）。
#[test]
fn codearts_oauth_reauth_marks_existing_local_snapshot_as_isolated() {
    let db = QwitchDatabase::open(&temp_db_path("codearts_reauth")).expect("open db");
    let mk = [7u8; 32];
    let uid = "c02b6539a92f4027bc7b95945aba38f7";

    let mut files = HashMap::new();
    files.insert(
        "decrypted_token.txt".to_string(),
        BASE64.encode(b"client-token"),
    );
    let local = CredentialEnvelope {
        tool_id: "codearts".to_string(),
        uid: uid.to_string(),
        display_name: Some("码道".to_string()),
        display_email: None,
        payload: CredentialPayload::LocalSnapshot { files },
    };
    let acc = db.upsert_account(&mk, None, &local).expect("seed local");

    let mut extra = HashMap::new();
    extra.insert("codearts_mode".to_string(), "isolated_oauth".to_string());
    extra.insert("codearts_code_verifier".to_string(), "v".to_string());
    let oauth = CredentialEnvelope {
        tool_id: "codearts".to_string(),
        uid: uid.to_string(),
        display_name: Some("码道".to_string()),
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: String::new(),
            refresh_token: Some("rt".to_string()),
            expires_at: None,
            extra,
        },
    };
    let merged = db.upsert_account(&mk, None, &oauth).expect("reauth");

    // 同一个账号：不能新增第二条
    assert_eq!(merged.id, acc.id);
    let count: i64 = {
        let conn = db.conn.lock().expect("lock");
        conn.query_row(
            "SELECT COUNT(*) FROM accounts WHERE tool_id = 'codearts'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(count, 1, "重复授权不得产生第二个账号");

    // 快照形态保留，但必须带上独立授权标记
    let (_, env) = db.get_account_credential(&mk, &acc.id).expect("load");
    match env.payload {
        CredentialPayload::LocalSnapshot { files } => {
            assert!(
                files.contains_key(ISOLATED_OAUTH_MARKER_FILE),
                "快照必须补回独立授权标记"
            );
            assert!(files.contains_key("decrypted_token.txt"));
        }
        other => panic!("期望保留快照形态，实际为 {other:?}"),
    }
    assert_eq!(
        db.detect_codearts_auth_mode(&acc.id),
        crate::domain::CodeArtsAuthMode::IsolatedOauth
    );
}

/// v7：码道鉴权模式缓存列在写入时落库，历史 NULL 行由启动回填恢复，
/// 列表读取不再逐账号解密凭据。
#[test]
fn codearts_mode_cache_is_written_and_backfilled() {
    let db = QwitchDatabase::open(&temp_db_path("codearts_mode_cache")).expect("open db");
    let mk = [9u8; 32];
    let uid = "c02b6539a92f4027bc7b95945aba38f7";

    let mut extra = HashMap::new();
    extra.insert("codearts_mode".to_string(), "isolated_oauth".to_string());
    let isolated = CredentialEnvelope {
        tool_id: "codearts".to_string(),
        uid: uid.to_string(),
        display_name: Some("码道".to_string()),
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "t".to_string(),
            refresh_token: None,
            expires_at: None,
            extra,
        },
    };
    let acc = db.upsert_account(&mk, None, &isolated).expect("seed");
    assert_eq!(
        db.detect_codearts_auth_mode(&acc.id),
        crate::domain::CodeArtsAuthMode::IsolatedOauth
    );

    // 模拟升级前旧行：缓存列为 NULL，回填后恢复为 isolated_oauth。
    {
        let conn = db.conn.lock().expect("lock");
        conn.execute(
            "UPDATE accounts SET codearts_mode = NULL WHERE id = ?1",
            rusqlite::params![acc.id],
        )
        .expect("clear cache");
    }
    assert_eq!(
        db.detect_codearts_auth_mode(&acc.id),
        crate::domain::CodeArtsAuthMode::ClientReadonly
    );
    assert_eq!(db.backfill_codearts_modes(&mk).expect("backfill"), 1);
    assert_eq!(
        db.detect_codearts_auth_mode(&acc.id),
        crate::domain::CodeArtsAuthMode::IsolatedOauth
    );

    let candidates = db.list_upstream_candidates(&mk).expect("candidates");
    let candidate = candidates
        .iter()
        .find(|c| c.account_id == acc.id)
        .expect("codearts candidate");
    assert_eq!(
        candidate.code_arts_mode,
        Some(crate::domain::CodeArtsAuthMode::IsolatedOauth)
    );
}

/// 回归：Agent 解绑后专属池休眠，再次为某个订阅工具勾选 1 个模型时，
/// 必须清空该休眠池内其他工具的历史残留模型；启动清理也应清除未绑定专属池与 doubaowork 残留。
#[test]
fn unbound_dedicated_pool_clears_stale_models_on_remount_and_cleanup() {
    let db = QwitchDatabase::open(&temp_db_path("unbound-pool-cleanup")).expect("open db");
    let mk = [7u8; 32];
    let env = |tool: &str, uid: &str| CredentialEnvelope {
        tool_id: tool.to_string(),
        uid: uid.to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "t".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let wb = db
        .upsert_account(&mk, None, &env("workbuddy", "u_wb"))
        .expect("wb");
    let qoder = db
        .upsert_account(&mk, None, &env("qoder_cn", "u_qoder"))
        .expect("qoder");
    let doubao = db
        .upsert_account(&mk, None, &env("doubaowork", "u_db"))
        .expect("doubao");

    let now = Utc::now().to_rfc3339();
    {
        let conn = db.conn.lock().expect("lock");
        conn.execute(
            "INSERT INTO account_pools (id, slug, name, description, scene_tag, strategy, affinity_mode, skip_active_client_account, cooldown_seconds, auto_refresh_on_401, fallback_api_key_enabled, enabled, today_requests, today_failovers, cache_hit_rate, created_at, updated_at)
             VALUES ('pool-agent-dsh','dsh','dsh','','','order','auto_cache',1,60,1,1,1,0,0,0,?1,?1),
                    ('pool-agent-mimo','mimo','mimo','','','order','auto_cache',1,60,1,1,1,0,0,0,?1,?1)",
            rusqlite::params![now],
        ).expect("pools");
        // dsh 已绑定，mimo 已解绑（无 agent_bindings 或 mounted_pool_ids=[]）
        conn.execute(
            "INSERT INTO agent_bindings (agent_id, mounted_pool_ids_json, default_model_key, options_json, status, updated_at)
             VALUES ('dsh','[\"pool-agent-dsh\"]',NULL,'{}','bound',?1),
                    ('mimo','[]',NULL,'{}','unbound',?1)",
            rusqlite::params![now],
        ).expect("bindings");
        conn.execute(
            "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled)
             VALUES ('m-dsh-wb','pool-agent-dsh',?1,'[\"workbuddy/deepseek-v4-pro\"]','t1_primary',1,1),
                    ('m-dsh-db','pool-agent-dsh',?2,'[\"doubaowork/auto\"]','t1_primary',2,1),
                    ('m-mimo-wb','pool-agent-mimo',?1,'[\"workbuddy/deepseek-v4-pro\"]','t1_primary',1,1),
                    ('m-mimo-qo','pool-agent-mimo',?3,'[\"qoder_cn/qwen3.8-max\"]','t1_primary',2,1)",
            rusqlite::params![wb.id, doubao.id, qoder.id],
        ).expect("members");
        conn.execute(
            "INSERT INTO pool_model_policies (pool_id, model_id, enabled)
             VALUES ('pool-agent-dsh','workbuddy/deepseek-v4-pro',1),
                    ('pool-agent-dsh','doubaowork/auto',1),
                    ('pool-agent-mimo','workbuddy/deepseek-v4-pro',1),
                    ('pool-agent-mimo','qoder_cn/qwen3.8-max',1)",
            [],
        )
        .expect("policies");
    }

    // 启动清理：清除未绑定池 mimo 全部模型，保留已绑定池 dsh 的模型（含已接入网关的 doubaowork）
    db.cleanup_unbound_dedicated_pools().expect("cleanup");
    let cands = db.list_upstream_candidates(&mk).expect("cands");
    let pools = db
        .list_pools_with_candidates(&cands, &HashMap::new())
        .expect("pools");
    let dsh_pool = pools
        .iter()
        .find(|p| p.id == "pool-agent-dsh")
        .expect("dsh");
    assert_eq!(dsh_pool.model_policies.len(), 2);
    let mimo_pool = pools
        .iter()
        .find(|p| p.id == "pool-agent-mimo")
        .expect("mimo");
    assert!(mimo_pool.model_policies.is_empty());

    // 模拟未绑定池仍带脏数据（例如内存/外部写入），ensure_agent_dedicated_pool 从未绑定恢复时必须清空旧模型
    {
        let conn = db.conn.lock().expect("lock");
        conn.execute(
            "UPDATE pool_members SET supported_models_json = '[\"qoder_cn/qwen3.8-max\"]' WHERE id = 'm-mimo-qo'",
            [],
        ).expect("dirty");
    }
    let (pool_id, _) = db
        .ensure_agent_dedicated_pool(&mk, crate::domain::TargetAgentId::Mimo)
        .expect("ensure");
    db.set_pool_tool_models(&mk, &pool_id, "workbuddy", &["deepseek-v4-pro".into()])
        .expect("set wb");

    let pools_after = db
        .list_pools_with_candidates(&cands, &HashMap::new())
        .expect("pools_after");
    let mimo_after = pools_after
        .iter()
        .find(|p| p.id == "pool-agent-mimo")
        .expect("mimo_after");
    let enabled_ids: Vec<&str> = mimo_after
        .model_policies
        .iter()
        .filter(|mp| mp.enabled)
        .map(|mp| mp.model_id.as_str())
        .collect();
    assert_eq!(enabled_ids, vec!["workbuddy/deepseek-v4-pro"]);
}

/// 回归：fallback → 真实 UID 曾产生重复账号（CHANGELOG 里那条「刷新 uid_hash」
/// 实为空操作）。真实 UID 到来时应把旧行的 uid_hash 升级，而不是新插一行。
#[test]
fn real_uid_upgrades_fallback_row_instead_of_inserting_duplicate() {
    let dir = temp_data_dir("fallback_uid_merge");
    let key = [12u8; 32];
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");

    // 1) 只有合成 uid（fallback）时先落一行
    let mut fallback = token_envelope("trae_cn_abc123def456");
    fallback.tool_id = "trae_cn".to_string();
    let first = db
        .upsert_account(&key, Some("我的 Trae"), &fallback)
        .expect("insert fallback");
    assert_eq!(db.list_accounts(Some("trae_cn")).expect("list").len(), 1);

    // 2) 同一份凭据再次导入，这次拿到了真实 UID
    let mut real = fallback.clone();
    real.uid = "user_real_uid_7788".to_string();
    let second = db
        .upsert_account(&key, None, &real)
        .expect("upsert real uid");

    let list = db.list_accounts(Some("trae_cn")).expect("list");
    assert_eq!(list.len(), 1, "同一凭据不得产生第二条账号: {list:?}");
    assert_eq!(second.id, first.id, "必须就地升级原行而不是新增");

    // 3) uid_hash 必须已指向真实 UID：按真实 UID 能查到这一行
    let found = db
        .find_account_id_by_uid(&key, "trae_cn", "user_real_uid_7788")
        .expect("find by uid");
    assert_eq!(found.map(|(id, _)| id), Some(first.id.clone()));

    // 4) 凭据里的 uid 也已是真实值，且自定义备注保留
    let (summary, env) = db.get_account_credential(&key, &first.id).expect("cred");
    assert_eq!(env.uid, "user_real_uid_7788");
    assert_eq!(summary.label, "我的 Trae");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 不同凭据不能被误合并：fallback 行与新凭据（不同 token）必须各自成行。
#[test]
fn different_credentials_are_not_merged_into_fallback_row() {
    let dir = temp_data_dir("fallback_uid_no_merge");
    let key = [13u8; 32];
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");

    let mut a = token_envelope("trae_cn_aaaaaaaaaaaa");
    a.tool_id = "trae_cn".to_string();
    a.payload = CredentialPayload::Token {
        access_token: "token-A".into(),
        refresh_token: None,
        expires_at: None,
        extra: HashMap::new(),
    };
    db.upsert_account(&key, Some("A"), &a).expect("insert A");

    let mut b = a.clone();
    b.uid = "user_b".into();
    b.payload = CredentialPayload::Token {
        access_token: "token-B".into(),
        refresh_token: None,
        expires_at: None,
        extra: HashMap::new(),
    };
    db.upsert_account(&key, Some("B"), &b).expect("insert B");

    assert_eq!(
        db.list_accounts(Some("trae_cn")).expect("list").len(),
        2,
        "不同凭据必须是两条账号"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reopen_purges_legacy_doubaowork_claim_markers_only() {
    let db_path = temp_db_path("legacy_markers");
    {
        let db = QwitchDatabase::open(&db_path).expect("open db");
        db.set_setting(
            "doubaowork_claim_reject:acc-1",
            "\"2026-12-04T10:00:00+08:00\"",
        )
        .expect("set reject");
        db.set_setting(
            "daily_claim_device_limit:doubaowork:doubaowork_desktop_client",
            "\"2026-12-04T10:00:00+08:00\"",
        )
        .expect("set device marker");
        // 其它工具的设备级标记仍在使用（Trae CN 按设备每日一次），不能被误删
        db.set_setting(
            "daily_claim_device_limit:trae_cn:trae_device",
            "\"2026-12-04T10:00:00+08:00\"",
        )
        .expect("set trae marker");
        db.set_setting("app.settings", r#"{"jitterMinMs":2000}"#)
            .expect("set app settings");
    }

    // 重开库：init_schema 会清掉已废弃的豆包标记
    let db = QwitchDatabase::open(&db_path).expect("reopen db");
    assert!(
        db.get_setting("doubaowork_claim_reject:acc-1")
            .expect("get reject")
            .is_none(),
        "废弃的豆包当日拒绝标记应在启动时清理"
    );
    assert!(
        db.get_setting("daily_claim_device_limit:doubaowork:doubaowork_desktop_client")
            .expect("get device marker")
            .is_none(),
        "废弃的豆包设备级标记应在启动时清理"
    );
    assert!(
        db.get_setting("daily_claim_device_limit:trae_cn:trae_device")
            .expect("get trae marker")
            .is_some(),
        "其它工具仍在使用的设备级标记不能被误删"
    );
    assert!(
        db.get_setting("app.settings")
            .expect("get app settings")
            .is_some(),
        "无关设置不能被误删"
    );

    let _ = std::fs::remove_file(&db_path);
}

/// 升级路径回归：旧版 1:1 专属池（`pool-agent-*`）必须无痛迁移为「方案」制度。
///
/// 这是发版风险最高的一步（会删除旧池、改写 agent_bindings），而此前只有「空库连跑两次」
/// 的幂等用例，真实升级场景（多个已绑定专属池 + 未绑定残留池）完全没有覆盖。
/// 本用例锁定三件事：同构池按配置指纹合并为同一方案、绑定与默认模型键前缀一并重写、
/// 无人引用的旧池被删除，且重复执行结果稳定。
#[test]
fn migrate_dedicated_pools_to_plans_dedupes_bindings_and_drops_unbound_legacy() {
    let db_path = temp_db_path("plan-migration");
    let db = QwitchDatabase::open(&db_path).expect("open db");
    let mk = [7u8; 32];
    let env = |tool: &str, uid: &str| CredentialEnvelope {
        tool_id: tool.to_string(),
        uid: uid.to_string(),
        display_name: None,
        display_email: None,
        payload: CredentialPayload::Token {
            access_token: "t".to_string(),
            refresh_token: None,
            expires_at: None,
            extra: HashMap::new(),
        },
    };
    let wb = db
        .upsert_account(&mk, None, &env("workbuddy", "u_wb"))
        .expect("wb");
    let qoder = db
        .upsert_account(&mk, None, &env("qoder_cn", "u_qoder"))
        .expect("qoder");

    let now = Utc::now().to_rfc3339();
    {
        let conn = db.conn.lock().expect("lock");
        // dsh / mimo 配置完全一致 → 应合并为同一方案并晋升内置默认方案；zcode 无人引用 → 删除
        conn.execute(
            "INSERT INTO account_pools (id, slug, name, description, scene_tag, strategy, affinity_mode, skip_active_client_account, cooldown_seconds, auto_refresh_on_401, fallback_api_key_enabled, enabled, today_requests, today_failovers, cache_hit_rate, created_at, updated_at)
             VALUES ('pool-agent-dsh','dsh','dsh','','','order','auto_cache',1,60,1,1,1,0,0,0,?1,?1),
                    ('pool-agent-mimo','mimo','mimo','','','order','auto_cache',1,60,1,1,1,0,0,0,?1,?1),
                    ('pool-agent-zcode','zcode','zcode','','','order','auto_cache',0,120,1,0,1,0,0,0,?1,?1)",
            rusqlite::params![now],
        )
        .expect("pools");
        conn.execute(
            "INSERT INTO agent_bindings (agent_id, mounted_pool_ids_json, default_model_key, options_json, status, updated_at)
             VALUES ('dsh','[\"pool-agent-dsh\"]','pool-agent-dsh::workbuddy/deepseek-v4-pro','{}','bound',?1),
                    ('mimo','[\"pool-agent-mimo\"]',NULL,'{}','bound',?1)",
            rusqlite::params![now],
        )
        .expect("bindings");
        conn.execute(
            "INSERT INTO pool_members (id, pool_id, account_id, supported_models_json, tier, priority, enabled)
             VALUES ('m-dsh-wb','pool-agent-dsh',?1,'[\"workbuddy/deepseek-v4-pro\"]','t1_primary',1,1),
                    ('m-dsh-qo','pool-agent-dsh',?2,'[\"qoder_cn/qwen3.8-max\"]','t1_primary',2,1),
                    ('m-mimo-wb','pool-agent-mimo',?1,'[\"workbuddy/deepseek-v4-pro\"]','t1_primary',1,1),
                    ('m-mimo-qo','pool-agent-mimo',?2,'[\"qoder_cn/qwen3.8-max\"]','t1_primary',2,1),
                    ('m-zcode-wb','pool-agent-zcode',?1,'[\"workbuddy/deepseek-v4-pro\"]','t1_primary',1,1)",
            rusqlite::params![wb.id, qoder.id],
        )
        .expect("members");
        conn.execute(
            "INSERT INTO pool_model_policies (pool_id, model_id, enabled)
             VALUES ('pool-agent-dsh','workbuddy/deepseek-v4-pro',1),
                    ('pool-agent-dsh','qoder_cn/qwen3.8-max',1),
                    ('pool-agent-mimo','workbuddy/deepseek-v4-pro',1),
                    ('pool-agent-mimo','qoder_cn/qwen3.8-max',1)",
            [],
        )
        .expect("policies");
    }

    db.migrate_dedicated_pools_to_plans(&mk).expect("migrate");

    let cands = db.list_upstream_candidates(&mk).expect("cands");
    let pools = db
        .list_pools_with_candidates(&cands, &HashMap::new())
        .expect("pools");
    let leftovers: Vec<&str> = pools
        .iter()
        .filter(|p| p.id.starts_with("pool-agent-"))
        .map(|p| p.id.as_str())
        .collect();
    assert!(
        leftovers.is_empty(),
        "旧专属池应全部消失，仍残留: {leftovers:?}"
    );

    let default_plan = pools
        .iter()
        .find(|p| p.id == crate::storage::pools::DEFAULT_PLAN_ID)
        .expect("合并组应晋升为内置默认方案");
    assert_eq!(
        default_plan.members.len(),
        2,
        "同构池合并后成员应去重为 2 个，而不是按池数量翻倍"
    );
    let merged_models: Vec<&str> = default_plan
        .members
        .iter()
        .flat_map(|m| m.supported_models.iter().map(|s| s.as_str()))
        .collect();
    assert!(merged_models.contains(&"workbuddy/deepseek-v4-pro"));
    assert!(merged_models.contains(&"qoder_cn/qwen3.8-max"));

    let bindings = db.get_stored_agent_bindings().expect("bindings");
    let dsh = bindings
        .iter()
        .find(|b| b.agent_id.as_str() == "dsh")
        .expect("dsh binding");
    let mimo = bindings
        .iter()
        .find(|b| b.agent_id.as_str() == "mimo")
        .expect("mimo binding");
    assert_eq!(
        dsh.mounted_pool_ids,
        vec![crate::storage::pools::DEFAULT_PLAN_ID.to_string()]
    );
    assert_eq!(
        mimo.mounted_pool_ids,
        vec![crate::storage::pools::DEFAULT_PLAN_ID.to_string()],
        "同构旧池的两个 Agent 必须落到同一方案，而不是各自一份"
    );
    assert_eq!(
        dsh.default_model_key.as_deref(),
        Some("pool-default::workbuddy/deepseek-v4-pro"),
        "默认模型键的号池前缀必须同步重写，否则默认模型会指向已删除的旧池"
    );

    // 幂等：再跑一次不应新增方案
    let before = pools.len();
    db.migrate_dedicated_pools_to_plans(&mk)
        .expect("migrate again");
    let after = db
        .list_pools_with_candidates(&cands, &HashMap::new())
        .expect("pools after");
    assert_eq!(after.len(), before, "重复迁移不应再产生新方案");

    let _ = std::fs::remove_file(&db_path);
}

/// schema 版本守卫与升级前快照的回归。
///
/// 三条硬约束：
///  1. 全新空库不产生快照（没有可丢的数据）；
///  2. 版本落后的既有库必须先快照再升级，且快照内容可用；
///  3. 库由更高版本创建时拒绝打开，且一个字节都不改。
#[test]
fn schema_version_guard_snapshots_before_upgrade_and_refuses_downgrade() {
    fn sandbox(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("qwitch_schema_{tag}_{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        dir
    }
    fn snapshots(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(SCHEMA_SNAPSHOT_PREFIX))
            })
            .collect();
        found.sort();
        found
    }
    fn user_version(db: &QwitchDatabase) -> i64 {
        db.conn
            .lock()
            .expect("lock")
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("user_version")
    }

    // --- 1. 全新库：直接盖章，不留快照 ---
    let dir = sandbox("fresh");
    let db_path = dir.join("qwitch.db");
    let db = QwitchDatabase::open(&db_path).expect("fresh open");
    assert_eq!(user_version(&db), SCHEMA_VERSION);
    assert!(snapshots(&dir).is_empty(), "空库首装不应产生快照");
    drop(db);
    // 已是当前版本：再次打开同样不该补快照
    let db = QwitchDatabase::open(&db_path).expect("reopen");
    assert_eq!(user_version(&db), SCHEMA_VERSION);
    assert!(snapshots(&dir).is_empty(), "当前版本重开不应产生快照");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);

    // --- 2. 版本落后的既有库：先快照，再升级 ---
    let dir = sandbox("legacy");
    let db_path = dir.join("qwitch.db");
    {
        let raw = rusqlite::Connection::open(&db_path).expect("raw open");
        raw.execute_batch(
            "CREATE TABLE legacy_probe (id INTEGER PRIMARY KEY, note TEXT);
             INSERT INTO legacy_probe (id, note) VALUES (1, 'keep-me');",
        )
        .expect("seed legacy db");
    }
    let db = QwitchDatabase::open(&db_path).expect("legacy open");
    assert_eq!(user_version(&db), SCHEMA_VERSION, "升级后必须盖章");
    let snaps = snapshots(&dir);
    assert_eq!(snaps.len(), 1, "落后版本必须恰好产生一份快照");
    assert!(
        snaps[0]
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(&format!("{SCHEMA_SNAPSHOT_PREFIX}0-"))),
        "快照名应带上旧版本号，实际 {:?}",
        snaps[0].file_name()
    );
    // 快照必须是可打开的完整副本，且带着升级前的数据
    let snap = rusqlite::Connection::open(&snaps[0]).expect("open snapshot");
    let note: String = snap
        .query_row("SELECT note FROM legacy_probe WHERE id = 1", [], |r| {
            r.get(0)
        })
        .expect("snapshot keeps pre-upgrade rows");
    assert_eq!(note, "keep-me");
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);

    // --- 3. 更高版本创建的库：拒绝打开且不改动任何文件 ---
    let dir = sandbox("newer");
    let db_path = dir.join("qwitch.db");
    {
        let raw = rusqlite::Connection::open(&db_path).expect("raw open");
        raw.execute_batch(
            "CREATE TABLE accounts (id TEXT PRIMARY KEY);
             PRAGMA user_version = 999;",
        )
        .expect("seed newer db");
    }
    let before = std::fs::read(&db_path).expect("read before");
    let err = match QwitchDatabase::open(&db_path) {
        Ok(_) => panic!("必须拒绝降级打开"),
        Err(e) => e,
    };
    assert!(
        err.to_string()
            .starts_with("ERR_STORAGE_SCHEMA_TOO_NEW|999 > "),
        "错误信息应说明版本不匹配，实际：{err}"
    );
    assert!(snapshots(&dir).is_empty(), "拒绝打开时不应产生快照");
    let after = std::fs::read(&db_path).expect("read after");
    assert_eq!(before, after, "拒绝打开不得改动数据库文件");
    let raw = rusqlite::Connection::open(&db_path).expect("reopen raw");
    let version: i64 = raw
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("user_version");
    assert_eq!(version, 999, "版本号不得被旧构建改写");
    drop(raw);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 快照只保留最新几份，避免每次 schema 升级都永久堆积一份整库副本。
#[test]
fn schema_snapshots_are_pruned_to_keep_limit() {
    let dir = std::env::temp_dir().join(format!("qwitch_schema_prune_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let db_path = dir.join("qwitch.db");
    {
        let raw = rusqlite::Connection::open(&db_path).expect("raw open");
        raw.execute_batch("CREATE TABLE legacy_probe (id INTEGER PRIMARY KEY);")
            .expect("seed legacy db");
    }
    // 造 3 份「旧快照」，mtime 明确早于本次升级、且 old0 最旧，保证淘汰顺序确定
    for (idx, age_secs) in [10_000u64, 20_000, 30_000].into_iter().enumerate() {
        let path = dir.join(format!("{SCHEMA_SNAPSHOT_PREFIX}0-old{idx}.db"));
        std::fs::write(&path, b"old").expect("write fake snapshot");
        let file = std::fs::File::options()
            .write(true)
            .open(&path)
            .expect("open fake snapshot");
        file.set_modified(
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(age_secs),
        )
        .expect("set mtime");
    }
    let db = QwitchDatabase::open(&db_path).expect("legacy open");
    drop(db);

    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("read dir")
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(str::to_string))
        .filter(|n| n.starts_with(SCHEMA_SNAPSHOT_PREFIX))
        .collect();
    names.sort();
    assert_eq!(
        names.len(),
        SCHEMA_SNAPSHOT_KEEP,
        "快照总数应被裁到保留上限，实际 {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.contains("old0")),
        "最旧的快照必须被淘汰，实际 {names:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 锁中毒不能让存储层「永久变砖」。
///
/// 现实触发路径：某个持有连接锁的路径 panic（第三方 crate、断言、OOM 边界上的
/// 代码都可能在持锁时炸）。一旦把中毒当成永久错误，之后每一次读写都返回
/// LockPoisoned，用户只能重启应用。SQLite 连接本身没有半提交状态，直接接管
/// 内部值是更合理的处置。
#[test]
fn poisoned_connection_lock_is_recovered_instead_of_bricking_storage() {
    let db = QwitchDatabase::open(&temp_db_path("poison")).expect("open db");
    db.set_setting("probe", "1").expect("warmup write");

    std::thread::scope(|scope| {
        let handle = scope.spawn(|| {
            let _guard = db.conn.lock().expect("hold lock");
            panic!("模拟持锁期间 panic");
        });
        assert!(handle.join().is_err(), "子线程应 panic");
    });
    assert!(db.conn.lock().is_err(), "锁应处于中毒状态");

    // 关键断言：中毒之后存储层照常可用。
    assert_eq!(
        db.get_setting("probe").expect("poisoned lock recovered"),
        Some("1".to_string())
    );
    db.set_setting("probe", "2")
        .expect("poisoned lock recovered on write");
}

/// 观测契约一：等锁要能被量到。
///
/// 存储层是单 `Mutex<Connection>`，读写串行。拆「写连接 + 读连接组」是结构性
/// 改造，代价很高——先有数字再决定。这个用例证明：锁被别的线程持住时，
/// 等锁时长确实会进 `contended` / `slow` 桶，且 `max_us` 如实反映最坏等待。
#[test]
fn lock_wait_observation_flags_contention() {
    let db = QwitchDatabase::open(&temp_db_path("lockwait")).expect("open db");
    db.reset_lock_wait_stats();

    std::thread::scope(|scope| {
        let holder = scope.spawn(|| {
            db.hold_connection_lock_for_test(std::time::Duration::from_millis(180));
        });
        std::thread::sleep(std::time::Duration::from_millis(10));
        db.set_setting("probe", "1").expect("write while held");
        holder.join().expect("holder thread");
    });

    let snap = db.lock_wait_snapshot();
    assert!(snap.slow >= 1, "应记录到一次 >50ms 的等锁，实际 {snap:?}");
    assert!(snap.max_us >= 50_000, "max_us 应反映最坏等待：{snap:?}");
}

/// 观测契约二：一次请求收尾的「轨迹 + 用量」写入只取一次连接锁。
///
/// 把写放大钉在当前水平：将来若把 trace/usage 改成批量提交，这个数字应当下调，
/// 而不是在无人察觉的情况下变多。
#[test]
fn trace_and_usage_write_acquires_lock_once() {
    let db = QwitchDatabase::open(&temp_db_path("writeamp")).expect("open db");
    let trace = RoutingTraceItem {
        id: "tr-writeamp".into(),
        timestamp: "10:00:00".into(),
        agent_id: TargetAgentId::Opencode.into(),
        pool_id: "pool-1".into(),
        pool_name: "池".into(),
        incoming_protocol: WireProtocolKind::OpenaiChat,
        upstream_protocol: WireProtocolKind::OpenaiChat,
        requested_model: "m".into(),
        final_account_label: "A".into(),
        final_account_id: "acc-1".into(),
        final_tool_id: "trae_cn".into(),
        final_model: "m".into(),
        status: RoutingTraceStatus::Success,
        cache_affinity_hit: false,
        ttft_ms: 12,
        total_tokens: 8,
        input_tokens: 5,
        output_tokens: 3,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        reasoning_tokens: 0,
        duration_ms: 20,
        usage_source: crate::domain::UsageSource::Measured,
        cache_reported: true,
        cache_unknown: false,
        simulated: false,
        attempts: Vec::new(),
    };

    db.reset_lock_wait_stats();
    db.append_and_finalize_routing_trace(&trace)
        .expect("write trace + usage");
    assert_eq!(
        db.lock_wait_snapshot().acquisitions,
        1,
        "轨迹与用量必须在同一个事务、同一次取锁内写完"
    );
}

/// 存储错误进入 `Display` 时就带码：命令层统一 `map_err(|e| e.to_string())`，
/// 因此这一处决定了几十个命令返回给前端的字符串形态。前端按码渲染当前语种文案，
/// 原始技术细节留在 `|` 之后，供排障与日志使用。
#[test]
fn storage_errors_carry_wire_codes() {
    assert!(StorageError::NotFound("pool-1".into())
        .to_string()
        .starts_with("ERR_STORAGE_NOT_FOUND|"));
    assert!(StorageError::Crypto("boom".into())
        .to_string()
        .starts_with("ERR_STORAGE_CRYPTO|"));
    // Validation 例外：内容要么已是业务码，要么是就地写的中文校验提示，不再套码。
    assert_eq!(
        StorageError::Validation("ERR_PLAN_NAME_REQUIRED".into()).to_string(),
        "ERR_PLAN_NAME_REQUIRED"
    );
}

#[test]
fn update_account_status_if_not_disabled_preserves_manual_disabled() {
    let dir = temp_data_dir("disabled_guard");
    let key = [21u8; 32];
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open");

    let disabled_acc = db
        .upsert_account(&key, Some("停用号"), &token_envelope("u_dis"))
        .expect("insert disabled");
    db.update_account_status(&disabled_acc.id, AccountStatus::Disabled)
        .expect("mark disabled");

    assert!(
        !db.update_account_status_if_not_disabled(&disabled_acc.id, AccountStatus::Expired)
            .expect("guard expired"),
        "disabled 账号不应被改写为 expired"
    );
    assert!(
        !db.update_account_status_if_not_disabled(&disabled_acc.id, AccountStatus::RiskPaused)
            .expect("guard risk"),
        "disabled 账号不应被改写为 risk_paused"
    );
    assert_eq!(
        db.get_account_summary(&disabled_acc.id)
            .expect("summary")
            .status,
        AccountStatus::Disabled
    );

    let active_acc = db
        .upsert_account(&key, Some("正常号"), &token_envelope("u_act"))
        .expect("insert active");
    assert!(
        db.update_account_status_if_not_disabled(&active_acc.id, AccountStatus::Expired)
            .expect("mark active expired"),
        "active 账号应正常更新为 expired"
    );
    assert_eq!(
        db.get_account_summary(&active_acc.id)
            .expect("summary")
            .status,
        AccountStatus::Expired
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// v3 → v4 迁移：历史上缓存读写均为 0 的已计量行归入 cache_unknown 并从
/// 命中率分母剔除（旧表未持久化 cache_reported，零缓存行无法区分真实 0% 命中
/// 与上游未上报，统一按未统计处理）；有真实缓存读写的行保留可统计。
#[test]
fn schema_v4_migration_marks_uncounted_cache_providers_as_unknown() {
    let dir = std::env::temp_dir().join(format!("qwitch_schema_v4_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let db_path = dir.join("qwitch.db");
    {
        let raw = rusqlite::Connection::open(&db_path).expect("raw open");
        raw.execute_batch(
            "CREATE TABLE gateway_usage_daily (
                date TEXT NOT NULL, tool_id TEXT NOT NULL DEFAULT '',
                account_id TEXT NOT NULL DEFAULT '', pool_id TEXT NOT NULL DEFAULT '',
                agent_id TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '',
                account_label TEXT NOT NULL DEFAULT '', pool_name TEXT NOT NULL DEFAULT '',
                request_count INTEGER NOT NULL DEFAULT 0, success_count INTEGER NOT NULL DEFAULT 0,
                failover_count INTEGER NOT NULL DEFAULT 0, failed_count INTEGER NOT NULL DEFAULT 0,
                measured_count INTEGER NOT NULL DEFAULT 0, cache_eligible_count INTEGER NOT NULL DEFAULT 0,
                input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens INTEGER NOT NULL DEFAULT 0, cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                reasoning_tokens INTEGER NOT NULL DEFAULT 0, ttft_sum_ms INTEGER NOT NULL DEFAULT 0,
                ttft_count INTEGER NOT NULL DEFAULT 0,
                ttft_hist_json TEXT NOT NULL DEFAULT '[0,0,0,0,0,0,0,0,0,0]',
                gen_output_tokens INTEGER NOT NULL DEFAULT 0, gen_duration_ms INTEGER NOT NULL DEFAULT 0,
                estimated_tokens INTEGER NOT NULL DEFAULT 0, updated_at TEXT NOT NULL,
                PRIMARY KEY (date, tool_id, account_id, pool_id, agent_id, model)
             );
             INSERT INTO gateway_usage_daily
                (date, tool_id, account_id, pool_id, agent_id, model, request_count, measured_count,
                 cache_eligible_count, input_tokens, updated_at)
             VALUES
                ('2026-12-17', 'trae_cn', 'a1', 'p1', 'zcode', 'm1', 2, 2, 2, 1000, '2026-12-17T00:00:00Z'),
                ('2026-12-17', 'workbuddy', 'a2', 'p1', 'zcode', 'm2', 1, 1, 1, 500, '2026-12-17T00:00:00Z'),
                ('2026-12-17', 'claude_sub', 'a3', 'p1', 'zcode', 'm3', 1, 1, 1, 400, '2026-12-17T00:00:00Z'),
                ('2026-12-17', 'trae_cn', 'a1', 'p1', 'zcode', 'm4', 1, 1, 1, 300, '2026-12-17T00:00:00Z');
             UPDATE gateway_usage_daily SET cache_read_tokens = 200 WHERE model = 'm4';
             PRAGMA user_version = 3;",
        )
        .expect("seed v3 db");
    }
    let db = QwitchDatabase::open(&db_path).expect("upgrade v3 -> v4");
    let conn = db.conn.lock().expect("lock");
    let read = |model: &str| -> (i64, i64, i64) {
        conn.query_row(
            "SELECT cache_eligible_count, cache_unknown_count, cache_unknown_tokens
             FROM gateway_usage_daily WHERE model = ?1",
            [model],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row")
    };
    assert_eq!(read("m1"), (0, 2, 1000));
    assert_eq!(read("m2"), (0, 1, 500));
    // 有真实缓存读取的 Trae 行保留可统计
    assert_eq!(read("m4"), (1, 0, 0));
    // 其它厂商的零缓存历史行同样归入 unknown
    assert_eq!(read("m3"), (0, 1, 400));
    drop(conn);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// v1 → v4 迁移顺序回归：旧版把非 Trae 厂商的零缓存行也标成 eligible，
/// v2 清零 eligibility 后 v4 必须把这些行同样归入 cache_unknown，而不是留下
/// unknown_tokens=0 继续稀释命中率分母。
#[test]
fn schema_v4_migration_from_v1_marks_non_trae_zero_cache_rows_unknown() {
    let dir = std::env::temp_dir().join(format!("qwitch_schema_v1_v4_{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let db_path = dir.join("qwitch.db");
    {
        let raw = rusqlite::Connection::open(&db_path).expect("raw open");
        raw.execute_batch(
            "CREATE TABLE gateway_usage_daily (
                date TEXT NOT NULL, tool_id TEXT NOT NULL DEFAULT '',
                account_id TEXT NOT NULL DEFAULT '', pool_id TEXT NOT NULL DEFAULT '',
                agent_id TEXT NOT NULL DEFAULT '', model TEXT NOT NULL DEFAULT '',
                account_label TEXT NOT NULL DEFAULT '', pool_name TEXT NOT NULL DEFAULT '',
                request_count INTEGER NOT NULL DEFAULT 0, success_count INTEGER NOT NULL DEFAULT 0,
                failover_count INTEGER NOT NULL DEFAULT 0, failed_count INTEGER NOT NULL DEFAULT 0,
                measured_count INTEGER NOT NULL DEFAULT 0, cache_eligible_count INTEGER NOT NULL DEFAULT 0,
                input_tokens INTEGER NOT NULL DEFAULT 0, output_tokens INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens INTEGER NOT NULL DEFAULT 0, cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                reasoning_tokens INTEGER NOT NULL DEFAULT 0, ttft_sum_ms INTEGER NOT NULL DEFAULT 0,
                ttft_count INTEGER NOT NULL DEFAULT 0,
                ttft_hist_json TEXT NOT NULL DEFAULT '[0,0,0,0,0,0,0,0,0,0]',
                gen_output_tokens INTEGER NOT NULL DEFAULT 0, gen_duration_ms INTEGER NOT NULL DEFAULT 0,
                updated_at TEXT NOT NULL,
                PRIMARY KEY (date, tool_id, account_id, pool_id, agent_id, model)
             );
             INSERT INTO gateway_usage_daily
                (date, tool_id, account_id, pool_id, agent_id, model, request_count, measured_count,
                 cache_eligible_count, input_tokens, updated_at)
             VALUES
                ('2026-12-17', 'api_custom', 'a1', 'p1', 'opencode', 'm1', 3, 3, 3, 900, '2026-12-17T00:00:00Z');
             PRAGMA user_version = 1;",
        )
        .expect("seed v1 db");
    }
    let db = QwitchDatabase::open(&db_path).expect("upgrade v1 -> v4");
    let conn = db.conn.lock().expect("lock");
    let (eligible, unknown_count, unknown_tokens): (i64, i64, i64) = conn
        .query_row(
            "SELECT cache_eligible_count, cache_unknown_count, cache_unknown_tokens
             FROM gateway_usage_daily WHERE model = 'm1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .expect("row");
    assert_eq!(eligible, 0);
    assert_eq!(unknown_count, 3);
    assert_eq!(unknown_tokens, 900);
    drop(conn);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quota_alert_dedup_is_idempotent_prunes_old_and_upgrades_v5_to_v6() {
    let dir = std::env::temp_dir().join(format!("qwitch_dedup_test_{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&dir);
    let db_path = dir.join("qwitch.db");
    {
        let raw = rusqlite::Connection::open(&db_path).expect("seed v5");
        raw.execute_batch("PRAGMA user_version = 5;")
            .expect("set v5");
    }
    let db = QwitchDatabase::open(&db_path).expect("upgrade v5 -> v6");
    let ver: i64 = db
        .conn
        .lock()
        .expect("lock")
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("user_version");
    assert_eq!(ver, SCHEMA_VERSION);

    assert!(!db.has_quota_alert_dedup("k1").expect("has before"));
    assert!(db
        .record_quota_alert_dedup("k1", "low_quota")
        .expect("first insert"));
    assert!(!db
        .record_quota_alert_dedup("k1", "low_quota")
        .expect("duplicate insert"));
    assert!(db.has_quota_alert_dedup("k1").expect("has after"));

    let old_ts = (chrono::Utc::now() - chrono::Duration::days(45)).to_rfc3339();
    db.conn
        .lock()
        .expect("lock")
        .execute(
            "INSERT INTO quota_alert_dedup (dedup_key, kind, triggered_at) VALUES (?1, ?2, ?3)",
            rusqlite::params!["old-key", "recovery", old_ts],
        )
        .expect("seed old row");
    assert_eq!(db.prune_quota_alert_dedup(30).expect("prune"), 1);
    assert!(!db.has_quota_alert_dedup("old-key").expect("old pruned"));
    assert!(db.has_quota_alert_dedup("k1").expect("fresh kept"));

    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 跨端契约：领取规则（每日重置型工具清单）由 Rust 实现生成 golden fixture，
/// 前端 `src/domain/selectors.golden.test.ts` 用同一份 fixture 校验
/// `getEffectiveClaimStatus` 与硬编码工具清单。
///
/// - 默认：重新计算并与仓库里的 golden fixture 逐字节比对；
/// - `QWITCH_WRITE_CLAIM_RULES_GOLDEN=1`：把当前实现的结果写回 fixture（确认是有意变更后再用）。
#[test]
fn claim_rules_golden_fixture_is_up_to_date() {
    let providers: Vec<serde_json::Value> = crate::providers::all()
        .iter()
        .map(|provider| {
            serde_json::json!({
                "id": provider.id,
                "aliases": provider.aliases,
            })
        })
        .collect();
    let daily_reset_tools: Vec<&str> = crate::providers::all()
        .iter()
        .flat_map(|provider| std::iter::once(provider.id).chain(provider.aliases.iter().copied()))
        .filter(|tool_id| is_daily_reset_tool(tool_id))
        .collect();
    let fixture = serde_json::json!({
        "note": "领取规则的跨端契约：由 Rust 实现生成，前端 `src/domain/selectors.golden.test.ts` 用同一份 fixture 校验每日重置型工具清单与硬编码工具 id。改实现后用 QWITCH_WRITE_CLAIM_RULES_GOLDEN=1 重新生成并人工 diff。",
        "providers": providers,
        "dailyResetTools": daily_reset_tools,
    });
    let json = serde_json::to_string_pretty(&fixture).expect("serialize claim rules golden");
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("repo root")
        .join("src/data/__fixtures__/claimRules.golden.json");
    if std::env::var("QWITCH_WRITE_CLAIM_RULES_GOLDEN").as_deref() == Ok("1") {
        std::fs::create_dir_all(path.parent().expect("fixture dir")).expect("mkdir");
        std::fs::write(&path, format!("{json}\n")).expect("write claim rules golden");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "读取 golden fixture 失败（{e}）：{}；确认实现后用 QWITCH_WRITE_CLAIM_RULES_GOLDEN=1 生成",
            path.display()
        )
    });
    assert_eq!(
        committed.trim_end(),
        json,
        "golden fixture 与当前 Rust 实现不一致：确认每一处变化都是预期的，再用 QWITCH_WRITE_CLAIM_RULES_GOLDEN=1 重新生成并人工 diff"
    );
}

#[test]
fn verify_or_init_key_fingerprint_protects_stashes_when_accounts_empty() {
    let dir = std::env::temp_dir().join(format!("qwitch-stash-key-{}", uuid::Uuid::new_v4()));
    let _ = std::fs::create_dir_all(&dir);
    let db = QwitchDatabase::open(&dir.join("qwitch.db")).expect("open db");
    let orig_key = [0x11u8; 32];
    let wrong_key = [0x22u8; 32];

    db.verify_or_init_key_fingerprint(&dir, &orig_key)
        .expect("init original key");
    let orig_fp = std::fs::read_to_string(dir.join("key_id")).expect("read key_id");

    // 账号表为空，但存在加密的 agent_config_stashes 行
    db.save_agent_stash(
        &orig_key,
        "opencode",
        "/tmp/opencode.json",
        true,
        Some(b"{\"provider\":\"orig\"}"),
    )
    .expect("save stash");

    // 用错误主密钥启动时必须拒绝，不得静默覆盖 key_id
    let err = db
        .verify_or_init_key_fingerprint(&dir, &wrong_key)
        .expect_err("wrong key must be rejected");
    assert!(
        err.to_string().contains("ERR_STORAGE_MASTER_KEY_MISMATCH"),
        "unexpected error: {err}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("key_id")).expect("key_id intact"),
        orig_fp
    );

    // 正确主密钥仍可通过校验
    db.verify_or_init_key_fingerprint(&dir, &orig_key)
        .expect("original key still valid");

    let _ = std::fs::remove_dir_all(&dir);
}
