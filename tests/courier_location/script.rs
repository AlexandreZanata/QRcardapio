//! Behaviour of `static/js/fleet-courier.js`, run in Node with a minimal fake page.

use std::path::Path;
use std::process::Command;

/// Node is only a test tool here. Without it the test reports the skip and passes.
#[test]
fn the_page_stops_reading_the_position_when_sharing_ends() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipped: node is not installed");
        return;
    }
    let output = Command::new("node")
        .arg(root.join("tests/courier_location/script.mjs"))
        .arg(root.join("static/js/fleet-courier.js"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
