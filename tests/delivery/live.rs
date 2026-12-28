#[path = "live/browser.rs"]
mod browser;
#[path = "live/http.rs"]
mod http;
#[path = "live/process.rs"]
mod process;
#[path = "live/proxy.rs"]
mod proxy;
#[path = "live/recovery.rs"]
mod recovery;

use std::fs;
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;

use reqwest::StatusCode;
use uuid::Uuid;

use qrcardapio::infrastructure::database::queries::delivery_zones;

use crate::fixture::{PUBLISH, Shop, checkout, grant_preview};
use crate::orders::{assert_private_response, order_count, tracking_api};
use crate::support::harness;
use http::{Http, assert_status};
use process::Server;
use proxy::Proxy;

const MENU: &str = "/c/bistro-da-praca";
const ORDER_CENTER: &str = "/dashboard/delivery/orders";
const ZONE_FIELDS: &[(&str, &str)] = &[
    ("neighborhood", "Centro"),
    ("city", "São Paulo"),
    ("fee", "5,00"),
    ("eta_min_minutes", "20"),
    ("eta_max_minutes", "40"),
    ("is_active", "1"),
];

#[tokio::test]
#[ignore = "isolated real HTTP and backup/restore smoke test"]
async fn serves_and_recovers_delivery_preview_over_http() {
    let harness = harness(false).await;
    let granted = Shop::create(&harness, "delivery-live-alpha", 0).await;
    let ungranted = Shop::create(&harness, "delivery-live-beta", 0).await;
    grant_preview(&harness, &granted).await;

    let root = tempfile::tempdir().unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_qrcardapio"));
    let cwd = root.path();
    // Stop dotenvy's search at the fixture directory, including when TMPDIR is customized.
    fs::write(cwd.join(".env"), "").unwrap();
    let active_data = cwd.join("active-data");
    symlink(harness.dir.path(), &active_data).unwrap();
    let restored_data = cwd.join("restored-data");

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let backend = listener.local_addr().unwrap();
    let proxy = Proxy::start(&active_data, backend, &static_dir()).await;
    let direct_origin = format!("http://{backend}");
    let origin = proxy.as_ref().map_or(direct_origin.as_str(), Proxy::origin);
    let http = Http::new(origin);
    let storefront = granted.storefront();

    drop(listener);
    let mut server = Server::start(binary, cwd, &active_data, backend, origin);
    server.wait_ready(&http).await;

    let denied = http.form(&ungranted.owner, PUBLISH, &[]).await;
    assert_status(&denied, StatusCode::FORBIDDEN);
    assert_status(
        &http.get(&ungranted.storefront()).await,
        StatusCode::NOT_FOUND,
    );
    let zone = http
        .form(&granted.owner, "/dashboard/delivery/zones", ZONE_FIELDS)
        .await;
    assert_status(&zone, StatusCode::SEE_OTHER);
    let zone_id = delivery_zones::list_active_for_establishment(&harness.pool, &granted.id)
        .await
        .unwrap()
        .pop()
        .expect("published Delivery zone")
        .id;
    let publication = http.form(&granted.owner, PUBLISH, &[]).await;
    assert_status(&publication, StatusCode::SEE_OTHER);
    fs::write(
        active_data.join("storefronts/.tmp/smoke-staged.txt"),
        "synthetic staged file",
    )
    .unwrap();
    assert_status(
        &http.get("/s/.tmp/smoke-staged.txt").await,
        StatusCode::NOT_FOUND,
    );
    let version = granted.catalog_version(&harness).await;
    let before = http.publication(&storefront, version).await;

    let quote = granted.quote(version, Some(&zone_id), None);
    let priced = http
        .json(&granted.api("quotes"), &quote, None, StatusCode::OK)
        .await;
    assert_eq!(priced["items_subtotal_centavos"], 4_500);
    assert_eq!(priced["delivery_fee_centavos"], 500);
    assert_eq!(priced["total_centavos"], 5_000);
    let input = checkout(&quote, &priced, Some(&zone_id));
    let orders = granted.api("orders");
    let key = Uuid::new_v4();
    let receipt = http
        .json(&orders, &input, Some(key), StatusCode::CREATED)
        .await;
    assert_eq!(
        http.json(&orders, &input, Some(key), StatusCode::CREATED)
            .await,
        receipt
    );
    assert_eq!(order_count(&harness, &granted).await, 1);
    let tracking = tracking_api(&granted, &receipt);
    let placed = http.tracking(&tracking).await;
    assert_eq!(placed["state"], "placed");
    assert_private_response(&placed, &receipt);
    assert_status(
        &http
            .get(&ungranted.api(&format!("orders/{}", receipt["order_id"].as_str().unwrap())))
            .await,
        StatusCode::NOT_FOUND,
    );

    let internal_id: String =
        sqlx::query_scalar("SELECT id FROM orders WHERE establishment_id = ? AND public_id = ?")
            .bind(&granted.id)
            .bind(receipt["order_id"].as_str().unwrap())
            .fetch_one(&harness.pool)
            .await
            .unwrap();
    let transition = format!("{ORDER_CENTER}/{internal_id}/transition");
    let placed_version = placed["version"].as_i64().unwrap().to_string();
    let action = [
        ("to", "accepted"),
        ("expected_version", placed_version.as_str()),
    ];
    assert_status(
        &http.form(&ungranted.owner, &transition, &action).await,
        StatusCode::NOT_FOUND,
    );
    assert_status(
        &http.form(&granted.owner, &transition, &action).await,
        StatusCode::SEE_OTHER,
    );
    let accepted = http.tracking(&tracking).await;
    assert_eq!(accepted["state"], "accepted");
    assert_eq!(accepted["totals"]["total_centavos"], 5_000);

    let backup = recovery::backup(binary, cwd, &active_data, &cwd.join("backups"), origin);
    let later = http
        .json(&orders, &input, Some(Uuid::new_v4()), StatusCode::CREATED)
        .await;
    let later_tracking = tracking_api(&granted, &later);
    assert_eq!(http.tracking(&later_tracking).await["state"], "placed");
    fs::remove_dir_all(active_data.join("storefronts").join(granted.slug)).unwrap();
    assert_status(&http.get(&storefront).await, StatusCode::NOT_FOUND);
    drop(server);

    recovery::restore(binary, cwd, &backup, &restored_data, origin);
    let next_data = cwd.join("next-data");
    symlink(&restored_data, &next_data).unwrap();
    fs::rename(next_data, &active_data).unwrap();
    let mut server = Server::start(binary, cwd, &active_data, backend, origin);
    server.wait_ready(&http).await;
    assert_eq!(http.publication(&storefront, version).await, before);
    let mut restored = http.tracking(&tracking).await;
    // The clock of the answer is the only field that changes between the two reads.
    restored["server_now_unix"] = accepted["server_now_unix"].clone();
    assert_eq!(restored, accepted);
    assert_status(&http.get(&later_tracking).await, StatusCode::NOT_FOUND);
    assert_eq!(
        http.json(&orders, &input, Some(key), StatusCode::CREATED)
            .await,
        receipt
    );
    let after = http.get_owner(&granted.owner, ORDER_CENTER).await;
    assert_status(&after, StatusCode::OK);
    assert_eq!(after.headers()[reqwest::header::CACHE_CONTROL], "no-store");
    let dashboard = after.text().await.unwrap();
    assert!(dashboard.contains(receipt["order_id"].as_str().unwrap()));
    assert!(!dashboard.contains(later["order_id"].as_str().unwrap()));
    println!("QR Delivery: HTTP, checkout, tenant scope, backup and restore verified");
}

fn static_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("static")
}

fn command(binary: &Path, cwd: &Path, data_dir: &Path) -> Command {
    let mut command = Command::new(binary);
    command
        .current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("DATA_DIR", data_dir)
        .env("STATIC_DIR", static_dir())
        .env("DB_SYNCHRONOUS", "FULL")
        .env("COOKIE_SECURE", "false")
        .env("LOG_LEVEL", "info");
    command
}
