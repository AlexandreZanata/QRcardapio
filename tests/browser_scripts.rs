//! Behaviour of browser scripts, run in Node with a minimal fake page and server.

use std::path::Path;
use std::process::Command;

/// Node is only a test tool here. Without it the test reports the skip and passes.
fn run(script: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipped: node is not installed");
        return;
    }
    let output = Command::new("node")
        .arg(root.join("tests/browser_scripts").join(script))
        .arg(root.join("static/js"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn an_order_without_an_answer_is_sent_again_and_the_coupon_survives() {
    run("storefront_checkout.mjs");
}

#[test]
fn a_staff_notification_opens_only_the_known_order_pages() {
    run("staff_worker.mjs");
}

#[test]
fn a_kitchen_board_never_hides_a_new_order() {
    run("kitchen_display.mjs");
}

#[test]
fn order_center_refresh_preserves_edited_form_values() {
    run("delivery_order_center.mjs");
}

#[test]
fn storefront_supports_legacy_bundles_and_skips_empty_half_dialog() {
    run("storefront_legacy_and_halves.mjs");
}

#[test]
fn fleet_offers_poll_safely_and_tracking_tolerates_legacy_bundles() {
    run("fleet_offers_and_tracking.mjs");
}
