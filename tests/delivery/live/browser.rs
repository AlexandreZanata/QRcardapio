use std::env;
use std::fs;
use std::io::Seek;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::process::Command;

use super::{Proxy, Server, command, http::Http, static_dir};
use crate::fixture::{PUBLISH, Shop, grant_preview};
use crate::orders::{order_count, tracking_api};
use crate::support::harness;

#[tokio::test]
#[ignore = "requires Python Playwright and Chromium for an isolated browser smoke test"]
async fn qualifies_delivery_in_chromium() {
    let harness = harness(false).await;
    let alpha = Shop::create(&harness, "delivery-browser-alpha", 0).await;
    let beta = Shop::create(&harness, "delivery-browser-beta", 0).await;
    grant_preview(&harness, &alpha).await;
    grant_preview(&harness, &beta).await;

    let root = tempfile::tempdir().expect("isolate browser fixture processes");
    let cwd = root.path();
    let data_dir = harness.dir.path();
    fs::write(cwd.join(".env"), "").expect("stop dotenv search at the fixture directory");
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("reserve app port");
    let address = listener.local_addr().expect("get app address");
    let proxy = Proxy::start(data_dir, address, &static_dir()).await;
    let direct_origin = format!("http://{address}");
    let origin = proxy.as_ref().map_or(direct_origin.as_str(), Proxy::origin);
    let http = Http::new(origin);
    drop(listener);

    let binary = Path::new(env!("CARGO_BIN_EXE_qrcardapio"));
    let mut server = Server::start(binary, cwd, data_dir, address, origin);
    server.wait_ready(&http).await;
    for shop in [&alpha, &beta] {
        let publication = http.form(&shop.owner, PUBLISH, &[]).await;
        assert_eq!(publication.status(), StatusCode::SEE_OTHER, "{}", shop.slug);
        assert_eq!(http.get(&shop.storefront()).await.status(), StatusCode::OK);
    }

    let mut input = tempfile::tempfile_in(cwd).expect("open isolated browser input");
    serde_json::to_writer(
        &input,
        &json!({
            "origin": origin,
            "storefronts": [alpha.storefront(), beta.storefront()],
            "owner_session": alpha.owner.raw_session_token,
        }),
    )
    .expect("encode synthetic browser fixture");
    input.rewind().expect("rewind browser input");
    let runner = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/delivery/live/browser.py");
    let mut process = Command::from(command(Path::new("python3"), cwd, data_dir));
    process
        .arg(runner)
        .env("TMPDIR", cwd)
        .env("XDG_CONFIG_HOME", cwd.join("config"))
        .env("XDG_DATA_HOME", cwd.join("data"))
        .stdin(Stdio::from(input))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(browser) = env::var_os("QR_DELIVERY_SMOKE_CHROMIUM") {
        assert!(
            Path::new(&browser).is_absolute(),
            "QR_DELIVERY_SMOKE_CHROMIUM must be an absolute path"
        );
        process.env("QR_DELIVERY_SMOKE_CHROMIUM", browser);
    }

    let child = process.spawn().expect("start Python browser runner");
    let output = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output())
        .await
        .expect("browser runner did not finish in 120 seconds")
        .expect("read browser runner output");
    assert!(
        output.status.success(),
        "browser runner exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr),
    );
    let result: Value = serde_json::from_slice(&output.stdout).expect("browser runner result JSON");
    let tracking = tracking_api(&alpha, &result);
    let order_id = result["order_id"].as_str().unwrap();
    assert_eq!(result["state"], "accepted");
    assert_eq!(http.tracking(&tracking).await["state"], result["state"]);
    assert_eq!(
        http.get(&beta.api(&format!("orders/{order_id}")))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(order_count(&harness, &alpha).await, 1);
    assert_eq!(order_count(&harness, &beta).await, 0);
    println!("QR Delivery: isolated Chromium storefront and order center flow verified");
}
