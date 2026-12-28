//! What is inside the file: every exported column of one establishment, at one moment.

use qrcardapio::application::data_export::DownloadLookup;
use qrcardapio::application::data_export::writer::ExportStep;
use qrcardapio::domain::data_export::{EXPORT_READY_DAYS, TableFilter};
use qrcardapio::error::AppError;
use sqlx::{Connection, SqliteConnection, sqlite::SqliteConnectOptions};

use super::*;

/// Written here and not read from the registry: a mistake there must not make them allowed.
const NEVER_IN_THE_FILE: [(&str, &str); 27] = [
    ("accounts", "password_hash"),
    ("commercial_contracts", "billing_reference"),
    ("connect_credentials", "secret_hash"),
    ("connect_external_orders", "credential_id"),
    ("connect_webhook_endpoints", "*"),
    ("custom_domains", "last_check_error"),
    ("custom_domains", "verification_token"),
    ("delivery_order_metadata", "cancel_token_hash"),
    ("entitlement_grants", "granted_by_account_id"),
    ("entitlement_grants", "reason"),
    ("entitlement_grants", "revoked_by_account_id"),
    ("fleet_deliveries", "proof_code_hash"),
    ("fleet_delivery_proof_codes", "*"),
    ("fleet_delivery_transitions", "idempotency_key"),
    ("kitchen_devices", "*"),
    ("loyalty_card_links", "*"),
    ("loyalty_ledger_entries", "idempotency_key"),
    ("loyalty_redemptions", "code_hash"),
    ("mcp_codes", "*"),
    ("mcp_grants", "*"),
    ("member_invitations", "*"),
    ("pos_cash_movements", "idempotency_key"),
    ("pos_sales", "idempotency_key"),
    ("pos_stock_movements", "idempotency_key"),
    ("table_qr_tokens", "*"),
    ("table_session_join_codes", "*"),
    ("table_session_participants", "token_hash"),
];

/// Fills every table of the schema with one row for each establishment. Each text column holds
/// its own name, so a value found in the file says where it came from.
async fn fill_every_table(cfg: &Config, establishments: [(&str, i64); 2]) {
    let options = SqliteConnectOptions::new()
        .filename(cfg.db_path())
        .foreign_keys(false)
        .pragma("ignore_check_constraints", "ON");
    let mut db = SqliteConnection::connect_with(&options).await.unwrap();
    let names = |kind: &str| {
        AssertSqlSafe(format!(
            "SELECT name FROM sqlite_master WHERE type = '{kind}'
             AND name NOT LIKE 'sqlite_%' AND name != '_sqlx_migrations'"
        ))
    };
    let triggers: Vec<String> = sqlx::query_scalar(names("trigger"))
        .fetch_all(&mut db)
        .await
        .unwrap();
    for trigger in triggers {
        sqlx::raw_sql(AssertSqlSafe(format!("DROP TRIGGER {trigger}")))
            .execute(&mut db)
            .await
            .unwrap();
    }
    let tables: Vec<String> = sqlx::query_scalar(names("table"))
        .fetch_all(&mut db)
        .await
        .unwrap();
    for table in tables {
        let columns: Vec<(String, String)> = sqlx::query_as(AssertSqlSafe(format!(
            "SELECT name, type FROM pragma_table_info('{table}')"
        )))
        .fetch_all(&mut db)
        .await
        .unwrap();
        sqlx::raw_sql(AssertSqlSafe(format!("DELETE FROM {table}")))
            .execute(&mut db)
            .await
            .unwrap();
        for (est, number) in establishments {
            let values: Vec<String> = columns
                .iter()
                .map(|(column, kind)| match kind.as_str() {
                    "TEXT" => format!("'{}'", value_of(est, &table, column)),
                    "BLOB" => format!("CAST('{}' AS BLOB)", value_of(est, &table, column)),
                    _ => number.to_string(),
                })
                .collect();
            let names: Vec<&str> = columns.iter().map(|(name, _)| name.as_str()).collect();
            sqlx::raw_sql(AssertSqlSafe(format!(
                "INSERT INTO {table} ({}) VALUES ({})",
                names.join(", "),
                values.join(", ")
            )))
            .execute(&mut db)
            .await
            .unwrap_or_else(|error| panic!("{table}: {error}"));
        }
    }
    db.close().await.unwrap();
}

/// Links are real where the export follows them. Every other value is `est::table::column`.
fn value_of(est: &str, table: &str, column: &str) -> String {
    match (table, column) {
        ("establishments", "id") => est.to_owned(),
        ("commercial_contract_items", "contract_id") => value_of(est, "commercial_contracts", "id"),
        ("establishment_members" | "establishment_member_roles", "account_id") => {
            value_of(est, "accounts", "id")
        }
        (_, column) if column.ends_with("establishment_id") => est.to_owned(),
        _ => format!("{est}::{table}::{column}"),
    }
}

#[tokio::test]
async fn the_file_has_every_listed_column_and_nothing_else() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    fill_every_table(&cfg, [("esta", 7), ("estb", 8)]).await;
    writer::write_establishment_export(&h.pool, &cfg, "esta", "job", Utc::now(), &|_| {
        Box::pin(async {})
    })
    .await
    .unwrap();
    let raw = std::fs::read_to_string(export_file(&cfg, "esta", "job")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();

    let mut listed = BTreeSet::from(["esta::accounts::id".to_owned()]);
    for spec in exported_tables() {
        let rows = doc["sections"][spec.section][spec.table]
            .as_array()
            .unwrap();
        assert_eq!(rows.len(), 1, "{}", spec.table);
        let row = rows[0].as_object().unwrap();
        let mut columns: BTreeSet<&str> = spec.columns.iter().copied().collect();
        if spec.filter == TableFilter::MembersWithEmail {
            columns.insert("email");
            listed.insert(value_of("esta", "accounts", "email"));
            assert_eq!(row["email"], "esta::accounts::email");
        }
        let keys: BTreeSet<&str> = row.keys().map(String::as_str).collect();
        assert_eq!(keys, columns, "{}", spec.table);
        for column in spec.columns {
            let expected = value_of("esta", spec.table, column);
            match row[*column].as_str() {
                Some(text) => assert_eq!(text, expected, "{}.{column}", spec.table),
                None => assert_eq!(row[*column].as_f64(), Some(7.0), "{}.{column}", spec.table),
            }
            listed.insert(expected);
        }
    }

    // Omitted columns, excluded tables and the other establishment were filled too.
    assert!(!raw.contains("estb"));
    for (table, column) in NEVER_IN_THE_FILE {
        let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?)")
            .bind(table)
            .fetch_all(&h.pool)
            .await
            .unwrap();
        let known = columns.iter().any(|name| column == "*" || name == column);
        assert!(known, "{table}.{column} is not in the schema");
        let secret = value_of("esta", table, column.trim_end_matches('*'));
        let leaked = raw.contains(&secret);
        assert!(!leaked, "{table}.{column} is in the file");
    }
    let found: BTreeSet<String> = raw
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
        .filter(|word| word.starts_with("esta::"))
        .map(str::to_owned)
        .collect();
    let unexpected: Vec<_> = found.difference(&listed).collect();
    assert!(unexpected.is_empty(), "{unexpected:?}");
    assert!(
        found.len() > 500,
        "only {} values were checked",
        found.len()
    );
}

/// The file shows one moment: what is written after its first table is not inside.
#[tokio::test]
async fn a_row_written_during_the_export_is_only_in_the_next_file() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let (_own, est) = owner(&h.pool, "exp-moment").await;
    writer::write_establishment_export(&h.pool, &cfg, &est, "first", Utc::now(), &|step| {
        let (pool, est) = (h.pool.clone(), est.clone());
        Box::pin(async move {
            if step == ExportStep::FirstTableWritten {
                add_customer(&pool, &est, "Chegou Depois", "+5511933330004").await;
            }
        })
    })
    .await
    .unwrap();
    writer::write_establishment_export(&h.pool, &cfg, &est, "second", Utc::now(), &|_| {
        Box::pin(async {})
    })
    .await
    .unwrap();
    let read = |job: &str| std::fs::read_to_string(export_file(&cfg, &est, job)).unwrap();
    assert!(!read("first").contains("Chegou Depois"));
    assert!(read("second").contains("Chegou Depois"));
}

/// The hourly sweep may be late, so the date alone refuses the download.
#[tokio::test]
async fn the_download_is_refused_after_seven_days_with_the_file_still_on_disk() {
    let h = harness(false).await;
    let cfg = config(&h.dir, false);
    let (own, est) = owner(&h.pool, "exp-late").await;
    let now = Utc::now();
    let job = queue(&h.pool, &est, &own, now).await;
    assert!(worker::run_next(&h.pool, &cfg, now).await.unwrap());
    let last_hour = now + Duration::days(EXPORT_READY_DAYS) - Duration::hours(1);
    let ready = data_export::find_download(&h.pool, &cfg, &est, &job, last_hour).await;
    assert!(matches!(ready, Ok(DownloadLookup::Ready { .. })));
    let late = now + Duration::days(8);
    let refused = data_export::find_download(&h.pool, &cfg, &est, &job, late).await;
    assert!(matches!(refused, Err(AppError::NotFound(_))));
    assert!(export_file(&cfg, &est, &job).exists());
}
