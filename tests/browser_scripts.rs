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
fn pos_operator_keypad_updates_pos_tokens_and_blocks_offline_switch() {
    run("pos_operator.mjs");
}

#[test]
fn pos_offline_queue_validates_sanitizes_orders_and_handles_answers() {
    run("pos_offline.mjs");
}

#[test]
fn pos_counter_recovers_from_refusals_discards_and_lost_answers() {
    run("pos_offline_recovery.mjs");
}

#[test]
fn pos_page_scripts_start_once_and_only_after_the_page_is_ready() {
    run("pos_page_start.mjs");
}

/// A module loaded by `<script type="module" src="/static/js/X.js">` gets `?v=<hash>` from
/// `version_static_assets`, so importing `./X.js` from another script would run it twice in browsers.
#[test]
fn loaded_module_scripts_are_never_imported_by_other_scripts() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut loaded: Vec<(String, String)> = Vec::new();
    collect_loaded_modules(&root.join("templates"), &mut loaded);
    assert!(!loaded.is_empty(), "expected template module scripts");

    let js_dir = root.join("static/js");
    for entry in std::fs::read_dir(&js_dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("js") {
            continue;
        }
        let source = std::fs::read_to_string(&path).unwrap();
        for (module_name, template_path) in &loaded {
            let needle_dq = format!("./{module_name}\"");
            let needle_sq = format!("./{module_name}'");
            assert!(
                !source.contains(&needle_dq) && !source.contains(&needle_sq),
                "{} imports {module_name}, which is loaded as a module script by {template_path}",
                path.display()
            );
        }
    }
}

fn collect_loaded_modules(dir: &Path, out: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_loaded_modules(&path, out);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("html") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for tag in text.split("<script").skip(1) {
            let Some((attrs, _)) = tag.split_once('>') else {
                continue;
            };
            if !attrs.contains("type=\"module\"") {
                continue;
            }
            let Some(after_src) = attrs.split("src=\"/static/js/").nth(1) else {
                continue;
            };
            let Some((file_part, _)) = after_src.split_once('"') else {
                continue;
            };
            let clean = file_part.split('?').next().unwrap_or(file_part);
            if clean.ends_with(".js") {
                out.push((clean.to_owned(), path.display().to_string()));
            }
        }
    }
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

#[test]
fn menu_hours_matches_schedule_rules_and_switches_language() {
    run("menu_hours.mjs");
}
