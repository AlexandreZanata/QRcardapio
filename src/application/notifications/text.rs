//! Localized notification payload builders. No personal data or free-text fields are included.

use serde_json::{Value, json};

use crate::domain::delivery::schedule::{format_scheduled_local, parse_scheduled_for};
use crate::domain::notifications::{COURIER_HOME_PATH, TEAM_HOME_PATH, team_order_path};
use crate::i18n::{Catalog, Locale};

fn tr(locale: Locale, key: &'static str) -> &'static str {
    Catalog::global().t(locale, key)
}

pub fn team_payload(title: &str, body: String, tag: &str, path: &str) -> Value {
    json!({
        "title": title,
        "body": body,
        "tag": tag,
        "path": path,
    })
}

pub fn courier_payload(title: &str, body: String, tag: &str) -> Value {
    json!({
        "title": title,
        "body": body,
        "tag": tag,
        "path": COURIER_HOME_PATH,
    })
}

pub fn customer_payload(title: &str, body: String, tag: &str, order_public_id: &str) -> Value {
    json!({
        "title": title,
        "body": body,
        "tag": tag,
        "order": order_public_id,
    })
}

/// `accepted_alone`: an automation of the owner already accepted the order.
/// `schedule`: chosen time of a scheduled order and the time zone of the unit.
pub fn new_order(
    locale: Locale,
    store_name: &str,
    order_id: &str,
    order_number: i64,
    channel: &str,
    accepted_alone: bool,
    schedule: Option<(&str, &str)>,
) -> Option<Value> {
    let path = team_order_path(channel)?;
    let num = order_number.to_string();
    let scheduled =
        schedule.and_then(|(raw, time_zone)| Some((parse_scheduled_for(raw).ok()?, time_zone)));
    let key = match (scheduled.is_some(), accepted_alone) {
        (false, false) => "notify.push.new_order_body",
        (false, true) => "notify.push.new_order_accepted_body",
        (true, false) => "notify.push.new_order_scheduled_body",
        (true, true) => "notify.push.new_order_scheduled_accepted_body",
    };
    let when = scheduled.map_or_else(String::new, |(scheduled_at, time_zone)| {
        format_scheduled_local(scheduled_at, time_zone, locale)
    });
    let body = tr(locale, key)
        .replace("{number}", &num)
        .replace("{when}", &when);
    Some(team_payload(
        store_name,
        body,
        &format!("order-{order_id}"),
        path,
    ))
}

pub fn order_cancelled(
    locale: Locale,
    store_name: &str,
    order_id: &str,
    order_number: i64,
    channel: &str,
) -> Option<Value> {
    let path = team_order_path(channel)?;
    let body = tr(locale, "notify.push.order_cancelled_body")
        .replace("{number}", &order_number.to_string());
    Some(team_payload(
        store_name,
        body,
        &format!("order-{order_id}"),
        path,
    ))
}

pub fn payment_refunded(
    locale: Locale,
    store_name: &str,
    order_id: &str,
    order_number: i64,
    channel: &str,
) -> Option<Value> {
    let path = team_order_path(channel)?;
    let body = tr(locale, "notify.push.payment_refunded_body")
        .replace("{number}", &order_number.to_string());
    Some(team_payload(
        store_name,
        body,
        &format!("order-{order_id}"),
        path,
    ))
}

pub fn low_rating(
    locale: Locale,
    store_name: &str,
    order_id: &str,
    order_number: i64,
    stars: i64,
) -> Value {
    let key = if stars <= 1 {
        "notify.push.low_rating_one"
    } else {
        "notify.push.low_rating_two"
    };
    let body = tr(locale, key).replace("{number}", &order_number.to_string());
    team_payload(
        store_name,
        body,
        &format!("rating-{order_id}"),
        "/dashboard/delivery/ratings",
    )
}

pub fn table_call(
    locale: Locale,
    store_name: &str,
    session_id: &str,
    table_label: &str,
    call_kind: &str,
) -> Value {
    let key = match call_kind {
        "help" => "notify.push.table_help_body",
        "bill" => "notify.push.table_bill_body",
        _ => "notify.push.table_call_body",
    };
    let body = tr(locale, key).replace("{table}", table_label);
    team_payload(
        store_name,
        body,
        &format!("call-{session_id}"),
        "/dashboard/tables",
    )
}

pub fn test_notice(locale: Locale, store_name: &str) -> Value {
    team_payload(
        store_name,
        tr(locale, "notify.push.test_body").to_owned(),
        "test",
        TEAM_HOME_PATH,
    )
}

pub fn courier_offer(
    locale: Locale,
    store_name: &str,
    delivery_id: &str,
    order_number: Option<i64>,
) -> Value {
    let body = match order_number {
        Some(num) => {
            tr(locale, "notify.push.courier_offer_order").replace("{number}", &num.to_string())
        }
        None => tr(locale, "notify.push.courier_offer_manual").to_owned(),
    };
    courier_payload(store_name, body, &format!("delivery-{delivery_id}"))
}

pub fn courier_assigned(
    locale: Locale,
    store_name: &str,
    delivery_id: &str,
    order_number: Option<i64>,
) -> Value {
    let body = match order_number {
        Some(num) => {
            tr(locale, "notify.push.courier_assigned_order").replace("{number}", &num.to_string())
        }
        None => tr(locale, "notify.push.courier_assigned_manual").to_owned(),
    };
    courier_payload(store_name, body, &format!("delivery-{delivery_id}"))
}

pub fn courier_trip(locale: Locale, store_name: &str, trip_id: &str, stop_count: i64) -> Value {
    let body = if stop_count == 1 {
        tr(locale, "notify.push.courier_trip_one").to_owned()
    } else {
        tr(locale, "notify.push.courier_trip_other").replace("{count}", &stop_count.to_string())
    };
    courier_payload(store_name, body, &format!("trip-{trip_id}"))
}

pub fn courier_removed(
    locale: Locale,
    store_name: &str,
    delivery_id: &str,
    order_number: Option<i64>,
) -> Value {
    let body = match order_number {
        Some(num) => {
            tr(locale, "notify.push.courier_removed_order").replace("{number}", &num.to_string())
        }
        None => tr(locale, "notify.push.courier_removed_manual").to_owned(),
    };
    courier_payload(store_name, body, &format!("delivery-{delivery_id}"))
}

pub fn customer_order_status(
    locale: Locale,
    store_name: &str,
    order_public_id: &str,
    order_number: i64,
    key: &'static str,
) -> Value {
    let body = tr(locale, key).replace("{number}", &order_number.to_string());
    customer_payload(
        store_name,
        body,
        &format!("order-{order_public_id}"),
        order_public_id,
    )
}
