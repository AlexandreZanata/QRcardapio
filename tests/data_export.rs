//! Integration tests for full establishment data export and schema coverage guard (ADR-034).

#[path = "data_export/content.rs"]
mod content;
#[path = "data_export/page.rs"]
mod page;
#[path = "data_export/recovery.rs"]
mod recovery;
#[path = "commercial/support.rs"]
mod support;
#[path = "data_export/sweep.rs"]
mod sweep;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration as StdDuration, SystemTime};

use axum::http::{StatusCode, header};
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use sha2::{Digest, Sha256};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use qrcardapio::app::{AppState, build_router};
use qrcardapio::application::auth::{AuthSuccess, register_owner};
use qrcardapio::application::data_export::{self, RequestExportOutcome, worker, writer};
use qrcardapio::config::Config;
use qrcardapio::domain::data_export::{
    EXCLUDED_TABLES, MAX_ATTEMPTS, RETRY_PAUSE_SECONDS, exported_tables,
};
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::database::queries::{customer_privacy, data_export as export_q};
use qrcardapio::infrastructure::database::{init_pool, open_pool_at};
use qrcardapio::infrastructure::security::PasswordService;
use support::{assign_role_via_invite, config, get, harness, owner, post_form};

async fn body(response: axum::response::Response) -> String {
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap()
}

/// Asks for an export and returns the id of the new job.
async fn queue(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    owner: &AuthSuccess,
    at: DateTime<Utc>,
) -> String {
    match data_export::request_export(pool, est_id, &owner.account.id, at)
        .await
        .unwrap()
    {
        RequestExportOutcome::Queued(id) => id,
        other => panic!("expected a queued job, got {other:?}"),
    }
}

async fn state(pool: &sqlx::SqlitePool, est_id: &str, job_id: &str) -> String {
    export_q::get_job_for_est(pool, est_id, job_id)
        .await
        .unwrap()
        .unwrap()
        .state
}

fn export_file(cfg: &Config, est_id: &str, job_id: &str) -> PathBuf {
    cfg.data_exports_dir()
        .join(est_id)
        .join(format!("{job_id}.json"))
}

async fn add_customer(pool: &sqlx::SqlitePool, est_id: &str, name: &str, phone: &str) -> String {
    let id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, ?, ?, datetime('now'), datetime('now'))",
    )
    .bind(&id)
    .bind(est_id)
    .bind(name)
    .bind(phone)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn invite_member(
    pool: &sqlx::SqlitePool,
    est_id: &str,
    owner: &AuthSuccess,
    email: &str,
    role: &str,
) -> AuthSuccess {
    let mut invitee = register_owner(
        pool,
        &PasswordService::new(),
        email,
        "TestPassword123",
        "TestPassword123",
        Locale::PtBr,
    )
    .await
    .unwrap();
    assign_role_via_invite(
        pool,
        est_id,
        owner,
        MemberRole::Owner,
        &mut invitee,
        role,
        None,
    )
    .await;
    invitee
}

#[tokio::test]
async fn schema_guard_classifies_every_establishment_table_and_blocks_secret_columns() {
    let h = harness(false).await;
    let exported = exported_tables();
    let exported_map: BTreeMap<_, _> = exported.iter().map(|t| (t.table, t)).collect();
    assert_eq!(
        exported_map.len(),
        exported.len(),
        "duplicate table in exported_tables()"
    );

    let mut excluded_map: BTreeMap<&str, &str> = BTreeMap::new();
    for (table, reason) in EXCLUDED_TABLES {
        assert!(
            !reason.trim().is_empty(),
            "excluded table {table} needs a reason"
        );
        assert!(
            excluded_map.insert(*table, *reason).is_none(),
            "duplicate excluded table {table}"
        );
    }

    let db_tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&h.pool)
    .await
    .unwrap();
    let db_set: BTreeSet<&str> = db_tables.iter().map(String::as_str).collect();

    for table in exported_map.keys() {
        assert!(
            db_set.contains(table),
            "exported table {table} missing from schema"
        );
    }
    for table in excluded_map.keys() {
        assert!(
            db_set.contains(table),
            "excluded table {table} missing from schema"
        );
    }
    for table in exported_map.keys() {
        assert!(
            !excluded_map.contains_key(table),
            "table {table} is both exported and excluded"
        );
    }

    let sensitive = [
        "hash",
        "token",
        "secret",
        "password",
        "idempotency",
        "lease",
        "endpoint",
        "p256dh",
        "pin",
    ];
    for table in &db_tables {
        let cols: Vec<String> = sqlx::query_scalar(AssertSqlSafe(format!(
            "SELECT name FROM pragma_table_info('{table}')"
        )))
        .fetch_all(&h.pool)
        .await
        .unwrap();
        let has_est_col = cols.iter().any(|c| c.ends_with("establishment_id"));
        if has_est_col {
            assert!(
                exported_map.contains_key(table.as_str())
                    || excluded_map.contains_key(table.as_str()),
                "table '{table}' has an *establishment_id column and is neither exported nor excluded"
            );
        }
        if let Some(spec) = exported_map.get(table.as_str()) {
            let db_cols: BTreeSet<&str> = cols.iter().map(String::as_str).collect();
            let mut listed: BTreeSet<&str> = BTreeSet::new();
            for col in spec.columns {
                assert!(
                    listed.insert(*col),
                    "{table}: duplicate exported column {col}"
                );
                for word in col.to_ascii_lowercase().split('_') {
                    assert!(
                        !sensitive.contains(&word),
                        "exported column {table}.{col} contains forbidden word '{word}'"
                    );
                }
            }
            for (col, reason) in spec.omitted {
                assert!(
                    !reason.trim().is_empty(),
                    "{table}.{col} omission needs reason"
                );
                assert!(
                    listed.insert(*col),
                    "{table}: duplicate omitted column {col}"
                );
            }
            assert_eq!(
                listed, db_cols,
                "column mismatch for exported table {table}"
            );
        }
    }
}

#[tokio::test]
async fn export_omits_secrets_isolates_tenants_is_valid_json_and_hashes_photos() {
    let h = harness(false).await;
    let (own_a, est_a) = owner(&h.pool, "exp-a").await;
    let (_own_b, est_b) = owner(&h.pool, "exp-b").await;

    sqlx::query(
        "INSERT INTO custom_domains (id, establishment_id, hostname, verification_token, status, created_at, updated_at)
         VALUES (?, ?, 'a.example.com', 'SECRET_DOMAIN_TOKEN_XYZ_0123456789', 'pending', datetime('now'), datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_a)
    .execute(&h.pool)
    .await
    .unwrap();
    let secret_connect_hash = format!("SECRET_CONNECT_HASH_XYZ_{}", "0".repeat(40));
    sqlx::query(
        "INSERT INTO connect_credentials (id, establishment_id, label, prefix, secret_hash, last4, created_by, created_at)
         VALUES (?, ?, 'ERP', 'qrc_abcdefghijkl', ?, '1234', ?, datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_a)
    .bind(&secret_connect_hash)
    .bind(&own_a.account.id)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'TenantBOnlyName', '+5511911112222', datetime('now'), datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_b)
    .execute(&h.pool)
    .await
    .unwrap();

    let (cook, _) = owner(&h.pool, "exp-cook").await;
    sqlx::query(
        "INSERT INTO establishment_member_roles VALUES (?, ?, 'kitchen_operator', datetime('now'))",
    )
    .bind(&est_a)
    .bind(&cook.account.id)
    .execute(&h.pool)
    .await
    .unwrap();

    let est_media_dir = h.dir.path().join("media").join(&est_a);
    std::fs::create_dir_all(&est_media_dir).unwrap();
    let photo_bytes = b"fake-jpeg-bytes-for-sha256-check";
    std::fs::write(est_media_dir.join("present_800.jpg"), photo_bytes).unwrap();
    let expected_hash = hex::encode(Sha256::digest(photo_bytes));
    sqlx::query(
        "INSERT INTO media_assets (id, establishment_id, kind, content_hash, mime_type, width, height, byte_size, filename_large, filename_thumb, created_at)
         VALUES (?, ?, 'product_image', '0123456789abcdef', 'image/jpeg', 800, 600, 32, 'present_800.jpg', 'missing_400.jpg', datetime('now'))",
    )
    .bind(Uuid::now_v7().to_string())
    .bind(&est_a)
    .execute(&h.pool)
    .await
    .unwrap();

    let cfg = config(&h.dir, false);
    let now = Utc::now();
    let RequestExportOutcome::Queued(job_id) =
        data_export::request_export(&h.pool, &est_a, &own_a.account.id, now)
            .await
            .unwrap()
    else {
        panic!("expected queued job");
    };
    assert!(worker::run_next(&h.pool, &cfg, now).await.unwrap());

    let path = cfg
        .data_exports_dir()
        .join(&est_a)
        .join(format!("{job_id}.json"));
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("SECRET_DOMAIN_TOKEN_XYZ"));
    assert!(!raw.contains("SECRET_CONNECT_HASH_XYZ"));
    assert!(!raw.contains("TenantBOnlyName"));
    assert!(!raw.contains("0123456789abcdef"));

    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(doc["format"], "qrcardapio-establishment-export");
    assert_eq!(doc["version"], 1);
    assert_eq!(doc["complete"], true);
    assert_eq!(
        doc["sections"]["profile"]["establishments"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        doc["sections"]["profile"]["custom_domains"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        doc["sections"]["catalog"]["media_assets"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        doc["sections"]["team_and_contracts"]["establishment_members"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        doc["sections"]["team_and_contracts"]["establishment_members"][0]["email"],
        own_a.account.email
    );
    let staff = &doc["sections"]["team_and_contracts"]["establishment_member_roles"][0];
    assert_eq!(staff["member_role"], "kitchen_operator");
    assert_eq!(staff["email"], cook.account.email);
    // Every exported table array matches the live row count for tenant A.
    for spec in exported_tables() {
        let count_sql = match spec.filter {
            qrcardapio::domain::data_export::TableFilter::ByEstablishmentId => {
                format!(
                    "SELECT COUNT(*) FROM {} WHERE establishment_id = ?",
                    spec.table
                )
            }
            qrcardapio::domain::data_export::TableFilter::EstablishmentsById => {
                format!("SELECT COUNT(*) FROM {} WHERE id = ?", spec.table)
            }
            qrcardapio::domain::data_export::TableFilter::ContractItemsByEstablishment => {
                format!(
                    "SELECT COUNT(*) FROM {} WHERE contract_id IN (SELECT id FROM commercial_contracts WHERE establishment_id = ?)",
                    spec.table
                )
            }
            qrcardapio::domain::data_export::TableFilter::MembersWithEmail => {
                format!(
                    "SELECT COUNT(*) FROM {} WHERE establishment_id = ?",
                    spec.table
                )
            }
        };
        let db_count: i64 = sqlx::query_scalar(AssertSqlSafe(count_sql))
            .bind(&est_a)
            .fetch_one(&h.pool)
            .await
            .unwrap();
        let json_count = doc["sections"][spec.section][spec.table]
            .as_array()
            .unwrap()
            .len() as i64;
        assert_eq!(
            json_count, db_count,
            "row count mismatch for {}",
            spec.table
        );
    }
    let photos = doc["photos"].as_array().unwrap();
    assert_eq!(photos.len(), 2);
    let present = photos
        .iter()
        .find(|p| p["file"] == "present_800.jpg")
        .unwrap();
    let missing = photos
        .iter()
        .find(|p| p["file"] == "missing_400.jpg")
        .unwrap();
    assert_eq!(present["sha256"], expected_hash);
    assert!(missing["sha256"].is_null());
}

#[tokio::test]
async fn export_streams_20000_orders_with_bounded_buffer_and_works_with_one_connection() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut cfg = config(&dir, false);
    cfg.db_max_connections = 1;
    let pool = init_pool(&cfg).await.unwrap();
    let (_own, est_id) = owner(&pool, "big-est").await;

    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    sqlx::query(
        "INSERT INTO catalog_snapshots (establishment_id, channel, version, content_hash, snapshot_json, published_at, is_current)
         VALUES (?, 'storefront', 1, ?, '{}', datetime('now'), 1)",
    )
    .bind(&est_id)
    .bind("0".repeat(64))
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 20000)
         INSERT INTO orders (
            id, establishment_id, public_id, business_date, order_number,
            channel, fulfillment, catalog_channel, catalog_version, state, version,
            items_subtotal_centavos, discount_centavos, delivery_fee_centavos, total_centavos,
            acceptance_deadline_at, placed_at, updated_at
         )
         SELECT 'ord-' || n, ?, printf('%032x', n), date('now'), n,
                'delivery', 'pickup', 'storefront', 1, 'completed', 2,
                1500, 0, 0, 1500, datetime('now'), datetime('now'), datetime('now')
         FROM seq",
    )
    .bind(&est_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO order_items (
            id, establishment_id, order_id, position, product_id, name, name_en, name_es,
            base_price_centavos, unit_price_centavos, quantity, line_total_centavos
         )
         SELECT id || '-item', establishment_id, id, 0, 'product', 'Lanche', 'Snack', 'Bocadillo',
                1500, 1500, 1, 1500
         FROM orders WHERE establishment_id = ?",
    )
    .bind(&est_id)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let single = open_pool_at(&cfg.db_path(), 1, cfg.db_synchronous)
        .await
        .unwrap();
    let stats =
        writer::write_establishment_export(&single, &cfg, &est_id, "job-big", Utc::now(), &|_| {
            Box::pin(async {})
        })
        .await
        .unwrap();
    assert!(stats.row_count >= 40_000);
    let raw = std::fs::read_to_string(export_file(&cfg, &est_id, "job-big")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    for table in ["orders", "order_items"] {
        let rows = doc["sections"]["orders"][table].as_array().unwrap();
        assert_eq!(rows.len(), 20_000, "{table}");
    }
    assert!(
        stats.max_buffered_bytes <= 512 * 1024,
        "buffer exceeded 512 KiB: {}",
        stats.max_buffered_bytes
    );
    single.close().await;
    pool.close().await;
}

#[tokio::test]
async fn export_limits_permissions_csrf_headers_expiry_sweep_orphans_erasure_and_retries() {
    let h = harness(true).await;
    let cfg = config(&h.dir, true);
    let (own_a, est_a) = owner(&h.pool, "est-perm-a").await;
    let (own_b, est_b) = owner(&h.pool, "est-perm-b").await;
    let manager = invite_member(&h.pool, &est_a, &own_a, "mgr-exp@test.com", "manager").await;
    let app = build_router(AppState::new(cfg.clone(), h.pool.clone()));

    // Permissions: owner 200 (even without active plan), manager 403, link shown only to owner.
    assert_eq!(
        get(&app, &own_a, "/dashboard/settings/data-export")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        get(&app, &manager, "/dashboard/settings/data-export")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let own_settings = body(get(&app, &own_a, "/dashboard/settings").await).await;
    assert!(own_settings.contains("/dashboard/settings/data-export"));
    let mgr_settings = body(get(&app, &manager, "/dashboard/settings").await).await;
    assert!(!mgr_settings.contains("/dashboard/settings/data-export"));

    // CSRF rejected on POST.
    let bad_csrf = post_form(
        &app,
        &own_a,
        "/dashboard/settings/data-export",
        "_csrf=wrong".to_owned(),
    )
    .await;
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);

    // Double click returns the existing active job; 3rd counted job in 24h is refused.
    let now = Utc::now();
    let j1 = match data_export::request_export(&h.pool, &est_a, &own_a.account.id, now)
        .await
        .unwrap()
    {
        RequestExportOutcome::Queued(id) => id,
        _ => panic!("expected queued"),
    };
    let j1_dup = data_export::request_export(&h.pool, &est_a, &own_a.account.id, now)
        .await
        .unwrap();
    assert_eq!(j1_dup, RequestExportOutcome::AlreadyActive(j1.clone()));
    let history: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT actor_kind, actor_account_id, subject_id FROM establishment_audit_entries
         WHERE establishment_id = ? AND action = 'data.exported'",
    )
    .bind(&est_a)
    .fetch_all(&h.pool)
    .await
    .unwrap();
    assert_eq!(
        history,
        [(
            "member".to_owned(),
            Some(own_a.account.id.clone()),
            Some(j1.clone())
        )],
        "one row for the export, none for the repeated click"
    );
    assert!(worker::run_next(&h.pool, &cfg, now).await.unwrap());

    // Download headers & cross-tenant 404.
    let dl = get(
        &app,
        &own_a,
        &format!("/dashboard/settings/data-export/{j1}"),
    )
    .await;
    assert_eq!(dl.status(), StatusCode::OK);
    assert_eq!(dl.headers().get(header::CACHE_CONTROL).unwrap(), "no-store");
    assert!(
        dl.headers()
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(
        get(
            &app,
            &own_b,
            &format!("/dashboard/settings/data-export/{j1}")
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // Missing ready file redirects back to export page cleanly.
    let j1_path = cfg
        .data_exports_dir()
        .join(&est_a)
        .join(format!("{j1}.json"));
    std::fs::remove_file(&j1_path).unwrap();
    let missing_res = get(
        &app,
        &own_a,
        &format!("/dashboard/settings/data-export/{j1}"),
    )
    .await;
    assert_eq!(missing_res.status(), StatusCode::SEE_OTHER);
    std::fs::write(&j1_path, b"{}").unwrap();

    // 2nd job succeeds; 3rd job in 24h refused.
    let _j2 = match data_export::request_export(&h.pool, &est_a, &own_a.account.id, now)
        .await
        .unwrap()
    {
        RequestExportOutcome::Queued(id) => id,
        _ => panic!("expected queued"),
    };
    assert!(worker::run_next(&h.pool, &cfg, now).await.unwrap());
    assert!(
        data_export::request_export(&h.pool, &est_a, &own_a.account.id, now)
            .await
            .is_err()
    );

    // Customer page shows erasure warning when a ready export exists.
    let cust_id = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Apagar', '+5511933330001', datetime('now'), datetime('now'))",
    )
    .bind(&cust_id)
    .bind(&est_a)
    .execute(&h.pool)
    .await
    .unwrap();
    let cust_html = body(get(&app, &own_a, &format!("/dashboard/customers/{cust_id}")).await).await;
    assert!(cust_html.contains("data_export.erase_customer_warning"));

    // Erasure discards ready jobs, refuses download, deletes file, and frees quota.
    let erase_res = post_form(
        &app,
        &own_a,
        &format!("/dashboard/customers/{cust_id}/erase"),
        format!("_csrf={}&confirm=1", own_a.csrf_token),
    )
    .await;
    assert_eq!(erase_res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        export_q::get_job_for_est(&h.pool, &est_a, &j1)
            .await
            .unwrap()
            .unwrap()
            .state,
        "discarded"
    );
    assert_eq!(
        get(
            &app,
            &own_a,
            &format!("/dashboard/settings/data-export/{j1}")
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );
    assert!(!j1_path.exists());

    // Erase while running also transitions to discarded.
    let j3 = match data_export::request_export(&h.pool, &est_a, &own_a.account.id, now)
        .await
        .unwrap()
    {
        RequestExportOutcome::Queued(id) => id,
        _ => panic!("expected queued"),
    };
    sqlx::query("UPDATE data_export_jobs SET state = 'running', attempts = 1 WHERE id = ?")
        .bind(&j3)
        .execute(&h.pool)
        .await
        .unwrap();
    let cust2 = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO customers (id, establishment_id, name, phone_e164, created_at, updated_at)
         VALUES (?, ?, 'Apagar2', '+5511933330002', datetime('now'), datetime('now'))",
    )
    .bind(&cust2)
    .bind(&est_a)
    .execute(&h.pool)
    .await
    .unwrap();
    customer_privacy::erase(&h.pool, &est_a, &cust2, &now.to_rfc3339())
        .await
        .unwrap();
    assert_eq!(
        export_q::get_job_for_est(&h.pool, &est_a, &j3)
            .await
            .unwrap()
            .unwrap()
            .state,
        "discarded"
    );

    // Stale running recovery: fails at MAX_ATTEMPTS, requeues below MAX_ATTEMPTS.
    let j_fail = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO data_export_jobs (id, establishment_id, requested_by, state, attempts, requested_at)
         VALUES (?, ?, ?, 'running', ?, ?)",
    )
    .bind(&j_fail)
    .bind(&est_a)
    .bind(&own_a.account.id)
    .bind(MAX_ATTEMPTS)
    .bind(now.timestamp())
    .execute(&h.pool)
    .await
    .unwrap();
    assert!(!worker::run_next(&h.pool, &cfg, now).await.unwrap());
    assert_eq!(
        export_q::get_job_for_est(&h.pool, &est_a, &j_fail)
            .await
            .unwrap()
            .unwrap()
            .state,
        "failed"
    );

    let j_retry = Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO data_export_jobs (id, establishment_id, requested_by, state, attempts, requested_at)
         VALUES (?, ?, ?, 'running', 1, ?)",
    )
    .bind(&j_retry)
    .bind(&est_a)
    .bind(&own_a.account.id)
    .bind(now.timestamp())
    .execute(&h.pool)
    .await
    .unwrap();
    // Failing job for est_b retries up to MAX_ATTEMPTS, becomes failed, and never stops est_a's job.
    let blocking_path = cfg.data_exports_dir().join(&est_b);
    std::fs::create_dir_all(blocking_path.parent().unwrap()).unwrap();
    std::fs::write(&blocking_path, b"block-dir").unwrap();
    let j_block = match data_export::request_export(
        &h.pool,
        &est_b,
        &own_b.account.id,
        now - Duration::seconds(5),
    )
    .await
    .unwrap()
    {
        RequestExportOutcome::Queued(id) => id,
        _ => panic!("expected queued"),
    };
    // The older job goes first, and the stale one is queued again in the same step.
    let recovery = now - Duration::seconds(RETRY_PAUSE_SECONDS);
    assert!(worker::run_next(&h.pool, &cfg, recovery).await.unwrap());
    assert_eq!(
        export_q::get_job_for_est(&h.pool, &est_a, &j_retry)
            .await
            .unwrap()
            .unwrap()
            .state,
        "queued"
    );
    // Both wait for their next attempt. The pause of the stale job ends first, and it runs while
    // the failed job still waits.
    assert!(!worker::run_next(&h.pool, &cfg, recovery).await.unwrap());
    assert!(worker::run_next(&h.pool, &cfg, now).await.unwrap());
    for attempt in 2..=MAX_ATTEMPTS {
        assert!(
            !worker::run_next(&h.pool, &cfg, Utc::now()).await.unwrap(),
            "attempt {attempt} must wait"
        );
        let later = Utc::now() + Duration::seconds(RETRY_PAUSE_SECONDS + 1);
        assert!(worker::run_next(&h.pool, &cfg, later).await.unwrap());
    }
    std::fs::remove_file(&blocking_path).unwrap();
    assert_eq!(
        export_q::get_job_for_est(&h.pool, &est_b, &j_block)
            .await
            .unwrap()
            .unwrap()
            .state,
        "failed"
    );
    assert_eq!(
        export_q::get_job_for_est(&h.pool, &est_a, &j_retry)
            .await
            .unwrap()
            .unwrap()
            .state,
        "ready"
    );

    // Expiry sweep (idempotent).
    let file_path = cfg
        .data_exports_dir()
        .join(&est_a)
        .join(format!("{j_retry}.json"));
    assert!(file_path.exists());
    let future = now + Duration::days(8);
    data_export::sweep(&h.pool, &cfg, future).await.unwrap();
    data_export::sweep(&h.pool, &cfg, future).await.unwrap();
    assert!(!file_path.exists());
    assert_eq!(
        export_q::get_job_for_est(&h.pool, &est_a, &j_retry)
            .await
            .unwrap()
            .unwrap()
            .state,
        "expired"
    );

    // Orphan file kept when fresh, removed after > 1 hour.
    let orphan_dir = cfg.data_exports_dir().join(&est_a);
    std::fs::create_dir_all(&orphan_dir).unwrap();
    let fresh_orphan = orphan_dir.join("fresh-orphan.json");
    let stale_orphan = orphan_dir.join("stale-orphan.json");
    std::fs::write(&fresh_orphan, b"{}").unwrap();
    let stale_file = std::fs::File::create(&stale_orphan).unwrap();
    stale_file
        .set_modified(SystemTime::now() - StdDuration::from_secs(7_200))
        .unwrap();
    data_export::sweep(&h.pool, &cfg, future).await.unwrap();
    assert!(fresh_orphan.exists());
    assert!(!stale_orphan.exists());
}
