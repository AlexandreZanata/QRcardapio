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
fn tables_guest_cart_reuses_storefront_halves_and_keeps_retry_key() {
    run("tables_consumer.mjs");
}

#[test]
fn tables_tickets_pauses_polling_while_printing_and_chimes() {
    run("tables_tickets.mjs");
}

#[test]
fn tables_staff_validates_visible_addons_and_renews_idempotency_key() {
    run("tables_staff.mjs");
}

#[test]
fn single_choice_groups_rules_and_local_dates_work() {
    run("addon_choices.mjs");
}

#[test]
fn analytics_script_formats_dates_rates_and_durations() {
    run("analytics_formats.mjs");
}

#[test]
fn fleet_offers_poll_safely_and_tracking_tolerates_legacy_bundles() {
    run("fleet_offers_and_tracking.mjs");
}

#[test]
fn storefront_coupon_schedules_and_order_ratings_work_safely() {
    run("storefront_growth.mjs");
}

#[test]
fn fleet_board_numbers_the_chosen_stops_and_refreshes_while_offers_can_appear() {
    run("fleet_board_trips.mjs");
}

#[test]
fn notify_worker_allows_only_surface_paths_and_renotifies() {
    run("notify_worker.mjs");
}

#[test]
fn storefront_notify_respects_legacy_pages_and_validates_order_ids() {
    run("storefront_notify.mjs");
}

#[test]
fn the_team_page_shows_the_state_of_this_browser_and_keeps_its_device() {
    run("notify_page.mjs");
}

#[test]
fn the_courier_button_turns_notices_on_and_off_as_it_says() {
    run("notify_courier.mjs");
}
