//! Table money in the closing: what a drawer took after the bill has a line of its own, and
//! what came while the establishment did not hold the module belongs to no shift.

use chrono::{Duration, NaiveDate, SecondsFormat, Utc};
use qrcardapio::application::pos::late_payments::handle_payment_confirmed_with_catalog;
use qrcardapio::domain::billing::billing_now;
use qrcardapio::domain::commerce::order_payment::OfflineMethod;
use qrcardapio::domain::events::EventType;
use qrcardapio::infrastructure::database::queries::pos_sessions::PosCashSession;
use qrcardapio::infrastructure::events::dispatcher::{Consumer, dispatch_batch};

use crate::bill_refunds::{REFUNDS, refund_bill};
use crate::harness::*;
use crate::support::get;
use crate::table_bills::{
    PREVIEW, TABLE_BILLS, close_table, confirm_table_payment, expected_cash, serve_table,
    settle_table, with_tables,
};

const PAYMENTS: Consumer = Consumer {
    name: "pos.payment_confirmed",
    event_types: &[EventType::PaymentConfirmed],
    handle: |tx, event| Box::pin(handle_payment_confirmed_with_catalog(tx, event, &PREVIEW)),
};
const LATE: &str = "pos.report.late_payments_heading";
const NO_SESSION: [&str; 3] = [
    "pos.report.unattributed_heading",
    "pos.report.unattributed_payments_heading",
    "pos.report.unattributed_refunds_heading",
];

async fn dispatch(pos: &Pos) {
    for consumer in [TABLE_BILLS, PAYMENTS, REFUNDS] {
        dispatch_batch(&pos.pool, &[consumer], Utc::now())
            .await
            .unwrap();
    }
}

/// The session page and its printed report.
async fn pages(pos: &Pos, session: &PosCashSession) -> [String; 2] {
    let path = format!("/dashboard/pos/sessions/{}", session.id);
    [
        body(get(&pos.app, &pos.owner.login, &path).await).await,
        body(get(&pos.app, &pos.owner.login, &format!("{path}/report")).await).await,
    ]
}

/// The lines under a heading, up to the next one, or nothing when the page has no such list.
fn list<'a>(html: &'a str, heading: &str) -> &'a str {
    let rest = html.split_once(&format!("data-i18n=\"{heading}\""));
    rest.map_or("", |(_, rest)| {
        let end = rest.find("_heading\"").unwrap_or(rest.len());
        &rest[..end]
    })
}

/// A bill closed with its balance pending. Returns the table session, the order and its number.
async fn pending_bill(pos: &Pos, juice: &str, label: &str) -> (String, String, i64) {
    let (bill, order) = serve_table(pos, juice, label, OfflineMethod::Cash).await;
    close_table(pos, &bill).await;
    dispatch(pos).await;
    let number = sqlx::query_scalar("SELECT order_number FROM orders WHERE id = ?")
        .bind(&order)
        .fetch_one(&pos.pool)
        .await
        .unwrap();
    (bill, order, number)
}

#[tokio::test]
async fn a_payment_confirmed_late_has_a_line_in_the_closing_that_counts_it() {
    let (pos, juice) = with_tables("pos-late-line").await;
    let manager = pos.manager("manager-line@example.test").await;
    pos.operator(manager.id(), "MGR").await.unwrap();
    let session = pos.open_own(0).await;
    let register = pos.register("Caixa 2").await;
    let other = pos.open(&manager, &register, 0).await.unwrap();
    for html in pages(&pos, &session).await {
        assert!(!html.contains(LATE));
    }

    let mut lines = Vec::new();
    for (label, method, name) in [
        ("Mesa 1", OfflineMethod::PixOnDelivery, "pix"),
        ("Mesa 2", OfflineMethod::CardOnDelivery, "card"),
        ("Mesa 3", OfflineMethod::Cash, "cash"),
    ] {
        let (bill, order, number) = pending_bill(&pos, &juice, label).await;
        confirm_table_payment(&pos, &pos.owner, &bill, &order, method).await;
        dispatch(&pos).await;
        lines.push((number, name));
    }
    // Given back before any drawer took it, so there is nothing to look for.
    let (bill, order, returned) = pending_bill(&pos, &juice, "Mesa 4").await;
    confirm_table_payment(&pos, &pos.owner, &bill, &order, OfflineMethod::Cash).await;
    refund_bill(&pos, &pos.owner, &bill, 3_500).await;
    dispatch(&pos).await;

    for html in pages(&pos, &session).await {
        let listed = list(&html, LATE);
        for (number, method) in &lines {
            assert!(listed.contains(&format!("#{number} ")), "{number}");
            assert!(listed.contains(&format!("data-i18n=\"pos.method.{method}\"")));
        }
        assert_eq!(listed.matches("R$ 35,00").count(), 3, "{listed}");
        assert!(!listed.contains(&format!("#{returned} ")));
        assert!(NO_SESSION.iter().all(|heading| !html.contains(heading)));
    }
    for html in pages(&pos, &other).await {
        assert!(!html.contains(LATE));
    }
}

/// Rewrites when something happened, because the tests cannot wait for a preview to end.
async fn happened(pos: &Pos, sql: &'static str, days_ago: i64) {
    let at = Utc::now() - Duration::days(days_ago);
    let changed = sqlx::query(sql)
        .bind(at.to_rfc3339_opts(SecondsFormat::Micros, false))
        .bind(&pos.est)
        .execute(&pos.pool)
        .await
        .unwrap();
    assert_ne!(changed.rows_affected(), 0, "{sql}");
}

#[tokio::test]
async fn what_came_between_two_periods_of_the_module_is_in_no_report() {
    let (pos, juice) = with_tables("pos-gap").await;
    let manager = pos.manager("manager-gap@example.test").await;

    // A preview from 60 to 40 days ago, with one shift 45 days ago.
    let trial = pos.open_own(0).await;
    let counted = pos.count(&pos.owner, &trial).await.unwrap();
    pos.close(&pos.owner, &counted, [0; 3], "").await.unwrap();
    let shift = "UPDATE pos_cash_sessions SET opened_at = ?1, closed_at = ?1
                 WHERE establishment_id = ?2";
    happened(&pos, shift, 45).await;
    let preview = "UPDATE entitlement_grants
                   SET starts_on = date(?1, '-20 day'), revoked_at = ?1,
                       revoked_by_account_id = granted_by_account_id
                   WHERE establishment_id = ?2 AND offer_code = 'pos'";
    happened(&pos, preview, 40).await;

    // Still in the preview, after its last closing.
    let bills = "UPDATE pos_table_bill_attributions SET attributed_at = ?1
                 WHERE establishment_id = ?2 AND attributed_at > datetime('now', '-1 day')";
    let held = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    dispatch(&pos).await;
    happened(&pos, bills, 42).await;

    // Then QR Tables only: bills, one of them paid late, and one refund.
    let mut gap = Vec::new();
    for label in ["Mesa 2", "Mesa 3"] {
        gap.push(settle_table(&pos, &juice, label, OfflineMethod::Cash).await);
    }
    let (late, order, _) = pending_bill(&pos, &juice, "Mesa 4").await;
    confirm_table_payment(&pos, &manager, &late, &order, OfflineMethod::Cash).await;
    refund_bill(&pos, &manager, &gap[0], 500).await;
    dispatch(&pos).await;
    gap.push(late);
    happened(&pos, bills, 20).await;
    for sql in [
        "UPDATE pos_table_bill_payments SET created_at = ? WHERE establishment_id = ?",
        "UPDATE pos_table_bill_refunds SET created_at = ? WHERE establishment_id = ?",
    ] {
        happened(&pos, sql, 20).await;
    }

    // The module again, and one bill before the first shift.
    grant(&pos.pool, &pos.est, "pos", pos.owner.id()).await;
    let today = settle_table(&pos, &juice, "Mesa 5", OfflineMethod::Cash).await;
    dispatch(&pos).await;
    let session = pos.open_own(0).await;
    for html in pages(&pos, &session).await {
        for bill in [&held, &today] {
            assert!(html.contains(bill.as_str()), "{bill}");
        }
        for bill in &gap {
            assert!(!html.contains(bill.as_str()), "{bill}");
        }
        assert!(!html.contains(NO_SESSION[1]));
        assert!(!html.contains(NO_SESSION[2]));
    }
    // A bill of the gap is still known, so its refund today leaves today's drawer.
    settle_table(&pos, &juice, "Mesa 6", OfflineMethod::Cash).await;
    dispatch(&pos).await;
    refund_bill(&pos, &pos.owner, &gap[1], 1_000).await;
    dispatch(&pos).await;
    let expected = expected_cash(&pos, &session.id).await;
    assert_eq!(expected, 2_500);
}

/// UTC RFC 3339 timestamp for `hour:00:00` on `day` in the billing offset (UTC-3).
fn at_billing(day: NaiveDate, hour: u32) -> String {
    let utc = (day.and_hms_opt(hour, 0, 0).unwrap() + Duration::hours(3)).and_utc();
    utc.to_rfc3339_opts(SecondsFormat::Micros, false)
}

#[tokio::test]
async fn a_grant_revoked_late_at_night_ends_on_its_billing_day() {
    let (pos, juice) = with_tables("pos-gap-tz").await;
    let revoked_day = billing_now().date_naive() - Duration::days(40);
    let trial = pos.open_own(0).await;
    let counted = pos.count(&pos.owner, &trial).await.unwrap();
    pos.close(&pos.owner, &counted, [0; 3], "").await.unwrap();

    let trial_at = at_billing(revoked_day - Duration::days(5), 12);
    let changed = sqlx::query(
        "UPDATE pos_cash_sessions SET opened_at = ?1, closed_at = ?1
         WHERE establishment_id = ?2",
    )
    .bind(trial_at)
    .bind(&pos.est)
    .execute(&pos.pool)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);

    // 22:00 in UTC-3 is 01:00Z of the next UTC day.
    let starts_on = revoked_day - Duration::days(20);
    let revoked_at = at_billing(revoked_day, 22);
    let changed = sqlx::query(
        "UPDATE entitlement_grants
         SET starts_on = ?1, revoked_at = ?2,
             revoked_by_account_id = granted_by_account_id
         WHERE establishment_id = ?3 AND offer_code = 'pos'",
    )
    .bind(starts_on)
    .bind(revoked_at)
    .bind(&pos.est)
    .execute(&pos.pool)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1);

    let on_day = settle_table(&pos, &juice, "Mesa 1", OfflineMethod::Cash).await;
    let day_after = settle_table(&pos, &juice, "Mesa 2", OfflineMethod::Cash).await;
    dispatch(&pos).await;
    for (bill, at) in [
        (&on_day, at_billing(revoked_day, 12)),
        (&day_after, at_billing(revoked_day + Duration::days(1), 12)),
    ] {
        let changed = sqlx::query(
            "UPDATE pos_table_bill_attributions SET attributed_at = ?1
             WHERE establishment_id = ?2 AND table_session_id = ?3",
        )
        .bind(at)
        .bind(&pos.est)
        .bind(bill)
        .execute(&pos.pool)
        .await
        .unwrap();
        assert_eq!(changed.rows_affected(), 1);
    }

    grant(&pos.pool, &pos.est, "pos", pos.owner.id()).await;
    let session = pos.open_own(0).await;
    for html in pages(&pos, &session).await {
        assert!(html.contains(on_day.as_str()), "{on_day}");
        assert!(!html.contains(day_after.as_str()), "{day_after}");
    }
}
