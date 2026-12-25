//! Menu copy between owned units: ownership on both sides, no shared media, bounded and once.

use axum::http::StatusCode;
use sqlx::SqlitePool;
use uuid::Uuid;

use qrcardapio::application::auth::AuthSuccess;
use qrcardapio::application::menus::{
    CategoryInput, ProductInput, create_category, create_product,
};
use qrcardapio::domain::commerce::catalog_options::{AddonGroup, AddonOption, ProductVariation};
use qrcardapio::infrastructure::assets::AssetProcessor;
use qrcardapio::infrastructure::database::queries::{
    addon_groups, addon_options, list_categories_for_est, list_products_for_est, product_variations,
};

use super::support::*;
use super::{add_unit, body_text, count};

const NOW: &str = "2026-12-25T12:00:00Z";
const MENU_TABLES: [&str; 6] = [
    "categories",
    "products",
    "product_variations",
    "addon_groups",
    "addon_options",
    "product_addon_groups",
];

async fn copy(
    h: &Harness,
    login: &AuthSuccess,
    key: &str,
    source: &str,
    target: &str,
) -> axum::response::Response {
    let form = format!(
        "_csrf={}&idempotency_key={key}&source_establishment_id={source}&target_establishment_id={target}",
        login.csrf_token
    );
    post_form(&h.app, login, "/dashboard/units/copy-menu", form).await
}

fn new_key() -> String {
    Uuid::new_v4().to_string()
}

async fn menu_size(pool: &SqlitePool, est: &str) -> Vec<i64> {
    let mut sizes = Vec::new();
    for table in MENU_TABLES {
        sizes.push(count(pool, table, est).await);
    }
    sizes
}

/// One category, one product with a photo, one variation and one add-on group with one option.
async fn seed_menu(h: &Harness, est: &str) -> String {
    let category = create_category(
        &h.pool,
        est,
        CategoryInput {
            name: "Lanches",
            name_en: "Burgers",
            name_es: "Hamburguesas",
            description: "",
            description_en: "",
            description_es: "",
            is_visible: true,
        },
    )
    .await
    .unwrap();
    let product = create_product(
        &h.pool,
        &AssetProcessor::new(h.dir.path().join("media")),
        est,
        ProductInput {
            category_id: &category.id,
            name: "Smash Duplo",
            name_en: "Double Smash",
            name_es: "Doble Smash",
            description: "Dois discos",
            description_en: "",
            description_es: "",
            price_raw: "32,50",
            is_available: true,
            is_visible: true,
        },
        None,
    )
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO media_assets (
            id, establishment_id, kind, content_hash, mime_type,
            width, height, byte_size, filename_large, filename_thumb, created_at
         ) VALUES ('photo', ?, 'product_image', ?, 'image/jpeg', 800, 600, 1234, 'a.jpg', 'b.jpg', ?)",
    )
    .bind(est)
    .bind("a".repeat(64))
    .bind(NOW)
    .execute(&h.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE products SET image_asset_id = 'photo' WHERE id = ?")
        .bind(&product.id)
        .execute(&h.pool)
        .await
        .unwrap();
    let variation = ProductVariation {
        id: Uuid::now_v7().to_string(),
        name: "Grande".into(),
        name_en: "Large".into(),
        name_es: "Grande".into(),
        price_centavos: 3800,
        position: 1,
        is_available: true,
    };
    product_variations::save(&h.pool, est, &product.id, &variation, NOW)
        .await
        .unwrap();
    let group = AddonGroup {
        id: Uuid::now_v7().to_string(),
        name: "Extras".into(),
        name_en: "Extras".into(),
        name_es: "Extras".into(),
        min_select: 0,
        max_select: 2,
        position: 1,
    };
    addon_groups::save(&h.pool, est, &group, NOW).await.unwrap();
    let option = AddonOption {
        id: Uuid::now_v7().to_string(),
        name: "Bacon".into(),
        name_en: "Bacon".into(),
        name_es: "Tocino".into(),
        price_centavos: 600,
        position: 1,
        max_quantity: 2,
        is_available: true,
    };
    addon_options::save(&h.pool, est, &group.id, &option, NOW)
        .await
        .unwrap();
    addon_groups::link_to_product(&h.pool, est, &product.id, &group.id, 1, NOW)
        .await
        .unwrap();
    product.id
}

#[tokio::test]
async fn copy_needs_ownership_of_both_units_and_shares_no_media() {
    let h = harness(true).await;
    let (mut login, first) = owner(&h.pool, "copy-one").await;
    let (_other, foreign) = owner(&h.pool, "copy-foreign").await;
    let mgr = manager(&h.pool, &first, "mgr-copy@example.test").await;
    let second = add_unit(&h, &mut login, "copy-two").await;
    sqlx::query(
        "INSERT INTO establishment_members (establishment_id, account_id, member_role, created_at)
         VALUES (?, ?, 'manager', datetime('now'))",
    )
    .bind(&second)
    .bind(&mgr.account.id)
    .execute(&h.pool)
    .await
    .unwrap();
    let product_id = seed_menu(&h, &first).await;

    for (who, source, target) in [
        (&login, &first, &foreign),
        (&login, &foreign, &second),
        (&mgr, &first, &second),
    ] {
        let refused = copy(&h, who, &new_key(), source, target).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(menu_size(&h.pool, &second).await, [0; 6]);

    let copied = copy(&h, &login, &new_key(), &first, &second).await;
    assert_eq!(copied.status(), StatusCode::SEE_OTHER);
    assert_eq!(menu_size(&h.pool, &second).await, [1; 6]);
    let categories = list_categories_for_est(&h.pool, &second).await.unwrap();
    assert_eq!(categories[0].name, "Lanches");
    let products = list_products_for_est(&h.pool, &second).await.unwrap();
    assert_ne!(products[0].id, product_id);
    assert_eq!(products[0].name, "Smash Duplo");
    assert_eq!(products[0].price_centavos, 3250);
    assert!(products[0].image_asset_id.is_none());
}

#[tokio::test]
async fn submitting_the_same_form_twice_copies_once() {
    let h = harness(true).await;
    let (mut login, first) = owner(&h.pool, "twice-one").await;
    let second = add_unit(&h, &mut login, "twice-two").await;
    seed_menu(&h, &first).await;

    let page = body_text(get(&h.app, &login, "/dashboard/units").await).await;
    let key = page
        .split_once("name=\"idempotency_key\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let (one, two) = tokio::join!(
        copy(&h, &login, key, &first, &second),
        copy(&h, &login, key, &first, &second)
    );
    for response in [one, two] {
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let flash = response.headers()["set-cookie"].to_str().unwrap();
        assert!(flash.contains("units.flash.menu_copied"), "{flash}");
    }
    assert_eq!(menu_size(&h.pool, &second).await, [1; 6]);

    // A form without its key copies nothing; a new form is a new decision and appends.
    copy(&h, &login, "", &first, &second).await;
    assert_eq!(menu_size(&h.pool, &second).await, [1; 6]);
    copy(&h, &login, &new_key(), &first, &second).await;
    assert_eq!(menu_size(&h.pool, &second).await, [2; 6]);
}

#[tokio::test]
async fn repeated_copies_cannot_grow_a_menu_without_limit() {
    let h = harness(true).await;
    let (mut login, first) = owner(&h.pool, "grow-one").await;
    let second = add_unit(&h, &mut login, "grow-two").await;
    seed_menu(&h, &first).await;
    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2600)
         INSERT INTO products (id, establishment_id, category_id, name, price_centavos,
                               position, created_at, updated_at)
         SELECT 'grow-' || i, ?1, (SELECT id FROM categories WHERE establishment_id = ?1),
                'Item ' || i, 1000, i, ?2, ?2
         FROM n",
    )
    .bind(&first)
    .bind(NOW)
    .execute(&h.pool)
    .await
    .unwrap();

    let fits = copy(&h, &login, &new_key(), &first, &second).await;
    assert_eq!(fits.status(), StatusCode::SEE_OTHER);
    let size = menu_size(&h.pool, &second).await;
    assert_eq!(size[1], 2601);
    let refused = copy(&h, &login, &new_key(), &second, &first).await;
    let flash = refused.headers()["set-cookie"].to_str().unwrap();
    assert!(flash.contains("units.error.copy_too_large"), "{flash}");
    assert_eq!(count(&h.pool, "products", &first).await, 2601);
}
