use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;

use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::fleet::couriers::{self, CourierInput};
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product,
};
use qrcardapio::application::ocr::extract_from_pasted_text;
use qrcardapio::domain::entitlements::MemberRole;
use qrcardapio::i18n::Locale;
use qrcardapio::infrastructure::assets::AssetProcessor;

use crate::support::{assign_role_via_invite, get, manager, owner, post_form};
use crate::{body_text, grant_module, setup, standalone_user};

async fn post_multipart(
    app: &Router,
    login: &AuthSuccess,
    path: &str,
    body: &str,
) -> axum::response::Response {
    app.clone()
        .oneshot(
            Request::post(path)
                .header(
                    header::COOKIE,
                    format!("qr_session={}", login.raw_session_token),
                )
                .header(
                    header::CONTENT_TYPE,
                    "multipart/form-data; boundary=BOUNDARY",
                )
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn minimal_multipart(csrf: &str) -> String {
    format!(
        "--BOUNDARY\r\nContent-Disposition: form-data; name=\"_csrf\"\r\n\r\n{csrf}\r\n--BOUNDARY--\r\n"
    )
}

#[tokio::test]
async fn staff_roles_are_blocked_from_menu_billing_qr_and_management_routes() {
    let (dir, pool, app) = setup(true).await;
    let (owner_sess, est_id) = owner(&pool, "gate-est").await;
    let mgr_sess = manager(&pool, &est_id, "gate-mgr@example.test").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "tables").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "kitchen").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "fleet").await;
    grant_module(&pool, &est_id, &owner_sess.account.id, "pos").await;

    let cat = create_category(
        &pool,
        &est_id,
        CategoryInput {
            name: "Bebidas",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            is_visible: true,
        },
    )
    .await
    .unwrap();
    let assets = AssetProcessor::new(dir.path().join("media"));
    let prod = create_product(
        &pool,
        &assets,
        &est_id,
        ProductInput {
            category_id: &cat.id,
            name: "Cafe",
            name_en: "",
            name_es: "",
            description: "",
            description_en: "",
            description_es: "",
            price_raw: "12,00",
            is_available: true,
            is_visible: true,
        },
        None,
    )
    .await
    .unwrap();
    let ocr = extract_from_pasted_text(&pool, &est_id, "Suco - 8,00", Locale::PtBr)
        .await
        .unwrap();
    let courier_id = couriers::create_courier(
        &pool,
        CourierInput {
            establishment_id: &est_id,
            display_name: "Moto Gate",
            phone: "11999990001",
            vehicle_kind: "motorcycle",
            fee_per_delivery_centavos: 700,
        },
    )
    .await
    .unwrap();

    // Create a dummy table + active session so /dashboard/tables/sessions/{id} exists.
    let table_id = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO restaurant_tables (id, establishment_id, label, area, capacity, position, is_active, created_at, updated_at)
         VALUES (?, ?, 'Mesa 1', '', 4, 0, 1, datetime('now'), datetime('now'))",
    )
    .bind(&table_id)
    .bind(&est_id)
    .execute(&pool)
    .await
    .unwrap();
    let session_id = uuid::Uuid::now_v7().to_string();
    sqlx::query(
        "INSERT INTO table_sessions (id, establishment_id, table_id, state, version, business_date, opened_by_account_id, opened_at, updated_at)
         VALUES (?, ?, ?, 'open', 1, date('now'), ?, datetime('now'), datetime('now'))",
    )
    .bind(&session_id)
    .bind(&est_id)
    .bind(&table_id)
    .bind(&owner_sess.account.id)
    .execute(&pool)
    .await
    .unwrap();

    // Seed all four staff roles through the real invitation flow.
    let mut waiter = standalone_user(&pool, "gate-waiter@example.test").await;
    let mut cashier = standalone_user(&pool, "gate-cashier@example.test").await;
    let mut cook = standalone_user(&pool, "gate-cook@example.test").await;
    let mut courier = standalone_user(&pool, "gate-courier@example.test").await;
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut waiter,
        "waiter",
        None,
    )
    .await;
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut cashier,
        "cashier",
        None,
    )
    .await;
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut cook,
        "kitchen_operator",
        None,
    )
    .await;
    assign_role_via_invite(
        &pool,
        &est_id,
        &owner_sess,
        MemberRole::Owner,
        &mut courier,
        "courier",
        Some(&courier_id),
    )
    .await;

    // Owner sees the Team link on hours, customers, and affiliate pages (finding 8).
    for path in [
        "/dashboard/hours",
        "/dashboard/customers",
        "/dashboard/affiliate",
    ] {
        let res = get(&app, &owner_sess, path).await;
        assert_eq!(res.status(), StatusCode::OK, "owner {path}");
        let html = body_text(res).await;
        assert!(
            html.contains("href=\"/dashboard/team\""),
            "owner missing Team link on {path}"
        );
    }

    // Manager keeps 200 on billing page (finding 3).
    assert_eq!(
        get(&app, &mgr_sess, "/dashboard/billing").await.status(),
        StatusCode::OK
    );

    // Owner redirects on GET /dashboard/team/invitations (finding 15).
    let get_inv = get(&app, &owner_sess, "/dashboard/team/invitations").await;
    assert_eq!(get_inv.status(), StatusCode::SEE_OTHER);
    assert_eq!(get_inv.headers()[header::LOCATION], "/dashboard/team");

    let get_routes = [
        "/dashboard/menu".to_owned(),
        "/dashboard/categories/new".to_owned(),
        format!("/dashboard/categories/{}/edit", cat.id),
        "/dashboard/products/new".to_owned(),
        format!("/dashboard/products/{}/edit", prod.id),
        format!("/dashboard/products/{}/options", prod.id),
        "/dashboard/menu/addons".to_owned(),
        "/dashboard/settings".to_owned(),
        "/dashboard/ocr".to_owned(),
        format!("/dashboard/ocr/{}", ocr.id),
        "/dashboard/preview".to_owned(),
        format!("/dashboard/preview/produto/{}", prod.id),
        "/dashboard/qr".to_owned(),
        "/dashboard/qr/print".to_owned(),
        "/dashboard/qr.svg".to_owned(),
        "/dashboard/qr.png".to_owned(),
        "/dashboard/billing".to_owned(),
        "/dashboard/billing/quote?offers=menu&plan=monthly".to_owned(),
        "/dashboard/billing/pix.svg".to_owned(),
        "/dashboard/billing/boleto.pdf".to_owned(),
        "/dashboard/hours".to_owned(),
        "/dashboard/customers".to_owned(),
        "/dashboard/team".to_owned(),
        "/dashboard/team/invitations".to_owned(),
        "/dashboard/tables/settings".to_owned(),
        "/dashboard/kitchen/settings".to_owned(),
        "/dashboard/fleet".to_owned(),
        "/dashboard/fleet/couriers".to_owned(),
        "/dashboard/fleet/payouts".to_owned(),
        "/dashboard/fleet/locations".to_owned(),
        "/dashboard/pos/export".to_owned(),
        "/dashboard/domains".to_owned(),
    ];

    let form_posts: Vec<(String, &'static str)> = vec![
        ("/dashboard/categories".into(), "name=Hacker"),
        (format!("/dashboard/categories/{}", cat.id), "name=Hacker"),
        (format!("/dashboard/categories/{}/delete", cat.id), ""),
        (
            format!("/dashboard/categories/{}/move", cat.id),
            "direction=up",
        ),
        (format!("/dashboard/products/{}/toggle", prod.id), ""),
        (format!("/dashboard/products/{}/delete", prod.id), ""),
        (
            format!("/dashboard/products/{}/move", prod.id),
            "direction=up",
        ),
        (
            "/dashboard/settings".into(),
            "name=Hacked&slug=hacked-slug&accent_color=%23000000",
        ),
        ("/dashboard/settings/logo/remove".into(), ""),
        ("/dashboard/ocr/text".into(), "raw_text=Item+10,00"),
        (format!("/dashboard/ocr/{}/apply", ocr.id), ""),
        (format!("/dashboard/ocr/{}/discard", ocr.id), ""),
        ("/dashboard/publish".into(), ""),
        ("/dashboard/unpublish".into(), ""),
        (
            "/dashboard/billing/checkout".into(),
            "offer=menu&plan=monthly&method=card",
        ),
        ("/dashboard/billing/reconcile".into(), ""),
        (
            "/dashboard/billing/cancel".into(),
            "subscription=sub_x&confirm=yes",
        ),
        ("/dashboard/team/invitations".into(), "role=waiter"),
        ("/dashboard/tables/settings".into(), "service_fee_bps=100"),
        (
            "/dashboard/fleet/deliveries".into(),
            "dropoff_address=Rua+X",
        ),
    ];

    let multipart_posts = [
        "/dashboard/products".to_owned(),
        format!("/dashboard/products/{}", prod.id),
        "/dashboard/settings/logo".to_owned(),
        "/dashboard/ocr/extract".to_owned(),
    ];

    for (role_name, staff) in [
        ("waiter", &waiter),
        ("cashier", &cashier),
        ("kitchen_operator", &cook),
        ("courier", &courier),
    ] {
        // Overview stays 200 and hides forbidden sidebar/action links.
        let dash = get(&app, staff, "/dashboard").await;
        assert_eq!(dash.status(), StatusCode::OK, "{role_name} /dashboard");
        let dash_html = body_text(dash).await;
        for forbidden_href in [
            "href=\"/dashboard/menu\"",
            "href=\"/dashboard/ocr\"",
            "href=\"/dashboard/qr\"",
            "href=\"/dashboard/hours\"",
            "href=\"/dashboard/customers\"",
            "href=\"/dashboard/settings\"",
            "href=\"/dashboard/team\"",
            "href=\"/dashboard/billing\"",
        ] {
            assert!(
                !dash_html.contains(forbidden_href),
                "{role_name} dashboard leaked {forbidden_href}"
            );
        }

        for path in &get_routes {
            let res = get(&app, staff, path).await;
            assert_eq!(
                res.status(),
                StatusCode::FORBIDDEN,
                "{role_name} GET {path}"
            );
            let body = body_text(res).await;
            assert!(
                body.contains("state-forbidden.svg"),
                "{role_name} GET {path} did not render branded error page"
            );
        }
        for (path, extra) in &form_posts {
            let body = if extra.is_empty() {
                format!("_csrf={}", staff.csrf_token)
            } else {
                format!("_csrf={}&{extra}", staff.csrf_token)
            };
            let res = post_form(&app, staff, path, body).await;
            assert_eq!(
                res.status(),
                StatusCode::FORBIDDEN,
                "{role_name} POST {path}"
            );
        }
        for path in &multipart_posts {
            let res =
                post_multipart(&app, staff, path, &minimal_multipart(&staff.csrf_token)).await;
            assert_eq!(
                res.status(),
                StatusCode::FORBIDDEN,
                "{role_name} multipart POST {path}"
            );
        }
    }

    // Kitchen operator and courier cannot open /dashboard/tables or its session view.
    for (role_name, staff) in [("kitchen_operator", &cook), ("courier", &courier)] {
        assert_eq!(
            get(&app, staff, "/dashboard/tables").await.status(),
            StatusCode::FORBIDDEN,
            "{role_name} GET /dashboard/tables"
        );
        assert_eq!(
            get(
                &app,
                staff,
                &format!("/dashboard/tables/sessions/{session_id}")
            )
            .await
            .status(),
            StatusCode::FORBIDDEN,
            "{role_name} GET /dashboard/tables/sessions"
        );
    }

    // Verify no data was modified by any blocked staff request.
    let (est_name, est_slug): (String, String) =
        sqlx::query_as("SELECT name, slug FROM establishments WHERE id = ?")
            .bind(&est_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(est_name, "Commercial Test");
    assert_eq!(est_slug, "gate-est");
    let prod_price: i64 = sqlx::query_scalar("SELECT price_centavos FROM products WHERE id = ?")
        .bind(&prod.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(prod_price, 1200);
    let cat_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM categories WHERE id = ?")
        .bind(&cat.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cat_exists, 1);
    let ocr_status: String = sqlx::query_scalar("SELECT status FROM ocr_imports WHERE id = ?")
        .bind(&ocr.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(ocr_status, "review");
}
