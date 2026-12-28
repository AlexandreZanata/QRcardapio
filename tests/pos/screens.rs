//! What the counter and session pages must offer for work to be finished from the screen.

use axum::http::StatusCode;
use qrcardapio::application::pos::setup;
use qrcardapio::application::team;
use qrcardapio::domain::pos::tenders::TenderMethod;
use qrcardapio::infrastructure::database::queries::pos_sales;
use qrcardapio::infrastructure::database::queries::pos_sessions::{self, PosCashSession};

use crate::harness::*;
use crate::support::{get, location, post_form};
use crate::table_bills::expected_cash;

const COUNTER: &str = "/dashboard/pos";

async fn page(pos: &Pos, member: &Member, path: &str) -> String {
    let response = get(&pos.app, &member.login, path).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    body(response).await
}

fn session_path(session: &PosCashSession) -> String {
    format!("{COUNTER}/sessions/{}", session.id)
}

/// Submits a form of the panel and returns where it leads, with its flash message.
async fn submit(pos: &Pos, member: &Member, path: &str, fields: &str) -> (String, String) {
    let form = format!("_csrf={}{fields}", member.login.csrf_token);
    let response = post_form(&pos.app, &member.login, path, form).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
    let flash = response.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .to_owned();
    (location(&response), flash)
}

/// The current state of a session that changed on the server.
async fn reload(pos: &Pos, session: &PosCashSession) -> PosCashSession {
    pos_sessions::get(&pos.pool, &pos.est, &session.id)
        .await
        .unwrap()
        .unwrap()
}

/// Closes a session with what it expects.
async fn finish(pos: &Pos, member: &Member, session: &PosCashSession) {
    let cash = expected_cash(pos, &session.id).await;
    let counted = pos.count(member, session).await.unwrap();
    pos.close(member, &counted, [cash, 0, 0], "").await.unwrap();
}

#[tokio::test]
async fn a_revoked_preview_still_counts_and_closes_the_open_drawer_from_its_page() {
    let pos = Pos::new("pos-revoked").await;
    let session = pos.open_own(1_000).await;
    let path = session_path(&session);
    let (count, close) = (format!("{path}/count"), format!("{path}/close"));
    sqlx::query(
        "UPDATE entitlement_grants SET revoked_at = datetime('now'), revoked_by_account_id = ?
         WHERE establishment_id = ?",
    )
    .bind(pos.owner.id())
    .bind(&pos.est)
    .execute(&pos.pool)
    .await
    .unwrap();

    let open = page(&pos, &pos.owner, &path).await;
    assert!(!open.contains(&format!("{path}/movements")));
    assert!(open.contains(&format!("action=\"{count}\"")));
    let version = format!("&expected_version={}", session.version);
    assert_eq!(submit(&pos, &pos.owner, &count, &version).await.0, path);

    let counting = page(&pos, &pos.owner, &path).await;
    assert!(!counting.contains(&format!("action=\"{count}\"")));
    assert!(counting.contains(&format!("action=\"{close}\"")));
    let fields = format!(
        "&expected_version={}&counted_cash=10&counted_pix=0&counted_card=0&close_notes=",
        reload(&pos, &session).await.version
    );
    submit(&pos, &pos.owner, &close, &fields).await;
    let closed = reload(&pos, &session).await;
    assert_eq!(closed.state, "closed");
    assert_eq!(closed.difference_cash_centavos, Some(0));
}

#[tokio::test]
async fn cash_of_a_closed_shift_leaves_the_open_drawer_chosen_on_the_page() {
    let pos = Pos::new("pos-choose").await;
    let other = pos.neighbour("pos-choose-other").await;
    let theirs = other.open_own(50_000).await;
    let burger = pos.product("Burger", 2_500).await;
    let cashier = pos.cashier("cashier-choose@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();

    // Yesterday: one sale handed over and one left in progress, and the drawer closed.
    let first = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    let done = Sale::of(&first, "done", &burger, vec![cash(2_500, 2_500)]);
    let done = pos.sell(&cashier, done).await.unwrap();
    let left = Sale::of(&first, "left", &burger, vec![cash(2_500, 2_500)]).kept_open();
    let left = pos.sell(&cashier, left).await.unwrap();
    finish(&pos, &cashier, &first).await;

    // Today the only register is in use by the cashier, and only the owner may refund.
    let today = pos.open(&cashier, &pos.register_id, 10_000).await.unwrap();
    let path = session_path(&first);
    let html = page(&pos, &pos.owner, &path).await;
    let option = format!("<option value=\"{}\">", today.id);
    assert_eq!(html.matches("name=\"cash_session_id\"").count(), 2);
    assert_eq!(html.matches(&option).count(), 2);
    assert!(!html.contains(&theirs.id));

    let refund = format!("{COUNTER}/sales/{}/refund", done.order_id);
    let version = pos.payment(&done.order_id).await.version;
    let refund_fields = |session: &str, amount: &str| {
        format!(
            "&return_to={path}&expected_payment_version={version}&method=cash&amount={amount}\
             &cash_session_id={session}"
        )
    };
    // Nothing is guessed, and the server checks what was chosen.
    let (back, flash) = submit(&pos, &pos.owner, &refund, &refund_fields("", "25")).await;
    assert_eq!(back, path);
    assert!(flash.contains("pos.error.cash_session_required_for_cash_refund"));
    let (_, flash) = submit(&pos, &pos.owner, &refund, &refund_fields(&first.id, "25")).await;
    assert!(flash.contains("pos.error.session_not_open"));
    let foreign = format!(
        "_csrf={}{}",
        pos.owner.login.csrf_token,
        refund_fields(&theirs.id, "25")
    );
    let foreign = post_form(&pos.app, &pos.owner.login, &refund, foreign).await;
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);
    assert_eq!(expected_cash(&pos, &today.id).await, 10_000);

    let (back, flash) = submit(&pos, &pos.owner, &refund, &refund_fields(&today.id, "25")).await;
    assert_eq!(back, path);
    assert!(flash.contains("pos.flash.sale_refunded"));
    assert_eq!(expected_cash(&pos, &today.id).await, 7_500);

    // The sale in progress is cancelled with the same choice.
    let cancel = format!("{COUNTER}/sales/{}/cancel", left.order_id);
    let cancel_fields = |session: &str| format!("&return_to={path}&cash_session_id={session}");
    let (_, flash) = submit(&pos, &pos.owner, &cancel, &cancel_fields("")).await;
    assert!(flash.contains("pos.error.cash_session_required_for_cash_refund"));
    let (_, flash) = submit(&pos, &pos.owner, &cancel, &cancel_fields(&first.id)).await;
    assert!(flash.contains("pos.error.session_not_open"));
    let (_, flash) = submit(&pos, &pos.owner, &cancel, &cancel_fields(&today.id)).await;
    assert!(flash.contains("pos.flash.sale_cancelled"), "{flash}");
    assert_eq!(expected_cash(&pos, &today.id).await, 5_000);
}

#[tokio::test]
async fn the_chosen_drawer_must_hold_the_cash_it_gives_back() {
    let pos = Pos::new("pos-choose-empty").await;
    let burger = pos.product("Burger", 2_500).await;
    let cashier = pos.cashier("cashier-empty@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();
    let first = pos.open(&cashier, &pos.register_id, 0).await.unwrap();
    let left = Sale::of(&first, "left", &burger, vec![cash(2_500, 2_500)]).kept_open();
    let left = pos.sell(&cashier, left).await.unwrap();
    finish(&pos, &cashier, &first).await;

    let today = pos.open(&cashier, &pos.register_id, 2_499).await.unwrap();
    let cancel = format!("{COUNTER}/sales/{}/cancel", left.order_id);
    let fields = format!("&cash_session_id={}", today.id);
    let (_, flash) = submit(&pos, &pos.owner, &cancel, &fields).await;
    assert!(flash.contains("pos.error.insufficient_cash"), "{flash}");
    assert_eq!(expected_cash(&pos, &today.id).await, 2_499);
    let refused = pos
        .refund(&pos.owner, &left.order_id, TenderMethod::Cash, 1, None)
        .await;
    assert_eq!(key(refused), "pos.error.refund_requires_completed");
}

#[tokio::test]
async fn only_owners_and_managers_create_registers() {
    let pos = Pos::new("pos-registers").await;
    let cashier = pos.cashier("cashier-registers@example.test").await;
    let manager = pos.manager("manager-registers@example.test").await;
    let create = async |member: &Member, name: &str| {
        key(setup::create_register(
            &pos.pool,
            &pos.catalog,
            ENFORCED,
            &pos.est,
            member.role,
            name,
        )
        .await)
    };
    assert_eq!(
        create(&cashier, "Caixa Paralelo").await,
        "error.permission_denied"
    );
    assert_eq!(create(&manager, "Caixa 2").await, "ok");
    assert_eq!(create(&pos.owner, "Caixa 3").await, "ok");

    let form = "action=\"/dashboard/pos/registers\"";
    assert!(!page(&pos, &cashier, COUNTER).await.contains(form));
    assert!(page(&pos, &manager, COUNTER).await.contains(form));
    assert!(page(&pos, &pos.owner, COUNTER).await.contains(form));
}

#[tokio::test]
async fn a_sale_left_in_progress_is_finished_from_its_session_page() {
    let pos = Pos::new("pos-finish").await;
    let coffee = pos.product("Espresso", 500).await;
    let session = pos.open_own(0).await;
    let left = Sale::of(&session, "left", &coffee, vec![pix(500)]).kept_open();
    let left = pos.sell(&pos.owner, left).await.unwrap();
    for number in 0..20 {
        let key = format!("next-{number}");
        let next = Sale::of(&session, &key, &coffee, vec![pix(500)]);
        pos.sell(&pos.owner, next).await.unwrap();
    }
    let advance = format!("{COUNTER}/sales/{}/advance", left.order_id);
    let form = format!("action=\"{advance}\"");
    assert!(!page(&pos, &pos.owner, COUNTER).await.contains(&form));

    let path = session_path(&session);
    for state in ["ready", "completed"] {
        let html = page(&pos, &pos.owner, &path).await;
        assert_eq!(html.matches(&form).count(), 1, "{state}");
        let row = pos_sales::get_by_order(&pos.pool, &pos.est, &left.order_id)
            .await
            .unwrap()
            .unwrap();
        let fields = format!("&return_to={path}&expected_version={}", row.order_version);
        let (back, flash) = submit(&pos, &pos.owner, &advance, &fields).await;
        assert_eq!(back, path);
        assert!(flash.contains("pos.flash.sale_advanced"), "{flash}");
        let row = pos_sales::get_by_order(&pos.pool, &pos.est, &left.order_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.order_state, state);
    }
    let html = page(&pos, &pos.owner, &path).await;
    assert!(!html.contains(&form));
}

#[tokio::test]
async fn every_session_still_open_is_listed_on_the_counter() {
    let pos = Pos::new("pos-many").await;
    let mut unfinished = vec![pos.open_own(0).await];
    for number in 2..=14 {
        let register = pos.register(&format!("Caixa {number}")).await;
        unfinished.push(pos.open(&pos.owner, &register, 0).await.unwrap());
    }
    pos.count(&pos.owner, &unfinished[0]).await.unwrap();
    let closed = unfinished.pop().unwrap();
    finish(&pos, &pos.owner, &closed).await;

    let html = page(&pos, &pos.owner, COUNTER).await;
    for session in unfinished.iter().chain([&closed]) {
        let link = format!("href=\"{}\"", session_path(session));
        assert_eq!(html.matches(&link).count(), 1, "{}", session.register_name);
    }
}

/// Sales can only be finished from the page of their session, so it must be found.
#[tokio::test]
async fn an_old_closed_session_is_reached_from_the_counter() {
    let pos = Pos::new("pos-old").await;
    let coffee = pos.product("Espresso", 500).await;
    let sell = async |session: &PosCashSession, key: &str, keep: bool| {
        let sale = Sale::of(session, key, &coffee, vec![pix(500)]);
        let sale = if keep { sale.kept_open() } else { sale };
        pos.sell(&pos.owner, sale).await.unwrap().order_id
    };
    let close = async |session: &PosCashSession, pix: i64| {
        let counted = pos.count(&pos.owner, session).await.unwrap();
        pos.close(&pos.owner, &counted, [0, pix, 0], "")
            .await
            .unwrap();
    };
    let old = pos.open_own(0).await;
    let done = sell(&old, "done", false).await;
    let left = sell(&old, "left", true).await;
    close(&old, 1_000).await;
    for shift in 0..12 {
        let session = pos.open_own(0).await;
        for sale in 0..2 {
            sell(&session, &format!("{shift}-{sale}"), false).await;
        }
        close(&session, 1_000).await;
    }

    let path = session_path(&old);
    let link = format!("href=\"{path}\"");
    let listed = async |query: &str| {
        let html = page(&pos, &pos.owner, &format!("{COUNTER}{query}")).await;
        (
            html.matches(&link).count(),
            html.matches("/pos/sessions/").count(),
        )
    };
    let next = "?sessions_page=2";
    assert_eq!(listed("").await, (1, 13), "it has a sale in progress");
    assert_eq!(listed(next).await, (1, 1));
    let counter = page(&pos, &pos.owner, COUNTER).await;
    assert!(counter.contains(&format!("rel=\"next\" href=\"{COUNTER}{next}")));
    assert!(!counter.contains("rel=\"prev\""));
    let advance = format!("{COUNTER}/sales/{left}/advance");
    for _ in ["ready", "completed"] {
        let row = pos_sales::get_by_order(&pos.pool, &pos.est, &left).await;
        let version = row.unwrap().unwrap().order_version;
        let fields = format!("&return_to={path}&expected_version={version}");
        submit(&pos, &pos.owner, &advance, &fields).await;
    }

    // With nothing in progress it is only in its page, where its sales can still be refunded.
    assert_eq!(listed("").await, (0, 12));
    for query in [next, "?sessions_page=99"] {
        assert_eq!(listed(query).await, (1, 1), "{query}");
    }
    assert_eq!(listed("?sessions_page=x").await, (0, 12));
    let html = page(&pos, &pos.owner, &path).await;
    assert!(html.contains(&format!("{COUNTER}/sales/{done}/refund")));

    let other = pos.neighbour("pos-old-other").await;
    let theirs = page(&other, &other.owner, &format!("{COUNTER}{next}")).await;
    assert!(!theirs.contains("/pos/sessions/"));
}

#[tokio::test]
async fn the_operator_list_says_who_left_the_team_and_the_member_choice_has_every_language() {
    let pos = Pos::new("pos-left-team").await;
    let cashier = pos.cashier("left@example.test").await;
    pos.operator(cashier.id(), "CSH").await.unwrap();

    let html = page(&pos, &pos.owner, COUNTER).await;
    assert!(html.contains(&format!(
        "<option value=\"{}\" data-i18n-text-pt=\"left@example.test (Caixa)\" \
         data-i18n-text-en=\"left@example.test (Cashier)\" \
         data-i18n-text-es=\"left@example.test (Caja)\">left@example.test (Caixa)</option>",
        cashier.id()
    )));
    assert!(html.contains("— left@example.test (<span data-i18n=\"units.role.cashier\">Caixa<"));
    assert!(!html.contains("pos.operators.left_team"));

    team::remove_member(
        &pos.pool,
        &pos.est,
        pos.owner.id(),
        pos.owner.role,
        cashier.id(),
    )
    .await
    .unwrap();
    let html = page(&pos, &pos.owner, COUNTER).await;
    assert!(html.contains(
        "— left@example.test (<span data-i18n=\"pos.operators.left_team\">não está mais na equipe<"
    ));
    assert!(!html.contains("units.role.\""));
    assert!(!html.contains(&format!("<option value=\"{}\"", cashier.id())));
}
