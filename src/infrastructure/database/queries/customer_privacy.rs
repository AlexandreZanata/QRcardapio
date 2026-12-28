use chrono::Utc;
use serde::Serialize;
use serde_json::Value;
use sqlx::SqlitePool;

use super::{
    customer_addresses, customers, delivery_ratings, loyalty_growth, loyalty_ledger,
    loyalty_referral_lists, loyalty_referrals, loyalty_wallets,
};
use crate::domain::loyalty::growth::{format_statement_reason, resolve_tier_status};
use crate::error::{AppError, AppResult};
use crate::i18n::Locale;
use crate::infrastructure::database::begin_immediate;

#[derive(Serialize)]
pub struct CustomerExport {
    customer: customers::Customer,
    addresses: Vec<customer_addresses::CustomerAddress>,
    delivery_phone_block: DeliveryPhoneBlock,
    orders: Vec<Value>,
    ratings: Vec<CustomerRatingExport>,
    loyalty: Option<CustomerLoyaltyExport>,
}

#[derive(Serialize)]
struct CustomerRatingExport {
    order_public_id: String,
    order_number: i64,
    stars: i64,
    comment: String,
    reply: String,
    replied_at: Option<String>,
    created_at: String,
}

#[derive(Serialize)]
struct CustomerLoyaltyExport {
    wallet: CustomerWalletExport,
    tier: Option<CustomerTierExport>,
    birthday: Option<CustomerBirthdayExport>,
    referral_code: Option<String>,
    referrals: Vec<CustomerReferralExport>,
    entries: Vec<CustomerLoyaltyEntryExport>,
}

#[derive(Serialize)]
struct CustomerReferralExport {
    role: String,
    state: String,
    points: i64,
    created_at: String,
    closed_at: Option<String>,
}

#[derive(Serialize)]
struct CustomerWalletExport {
    id: String,
    balance_points: i64,
    consent_recorded_at: String,
    opened_at: String,
    closed_at: Option<String>,
}

#[derive(Serialize)]
struct CustomerTierExport {
    name_pt: String,
    name_en: String,
    name_es: String,
    multiplier_bps: i64,
    period_points: i64,
    period_days: i64,
}

#[derive(Serialize)]
struct CustomerBirthdayExport {
    day: i64,
    month: i64,
    consent_recorded_at: String,
}

#[derive(Serialize)]
struct CustomerLoyaltyEntryExport {
    seq: i64,
    kind: String,
    points: i64,
    label: String,
    reason: String,
    expires_on: Option<String>,
    occurred_at: String,
}

#[derive(Default, Serialize, sqlx::FromRow)]
struct DeliveryPhoneBlock {
    blocked: bool,
    reason: Option<String>,
    blocked_at: Option<String>,
}

/// Use a consistent read transaction to export the profile, order and entered address together.
pub async fn export(
    pool: &SqlitePool,
    establishment: &str,
    customer: &str,
) -> AppResult<CustomerExport> {
    let mut tx = pool.begin().await?;
    let profile = customers::find_in(&mut tx, establishment, customer).await?;
    let addresses = customer_addresses::list_in(&mut tx, establishment, customer).await?;
    let delivery_phone_block = sqlx::query_as(
        "SELECT 1 AS blocked, reason, blocked_at FROM delivery_customer_blocks
         WHERE establishment_id = ? AND phone_e164 = ?",
    )
    .bind(establishment)
    .bind(&profile.phone_e164)
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or_default();
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT json_object(
            'public_id', o.public_id, 'order_number', o.order_number, 'business_date', o.business_date,
            'channel', o.channel, 'fulfillment', o.fulfillment, 'state', o.state, 'placed_at', o.placed_at,
            'items_subtotal_centavos', o.items_subtotal_centavos, 'discount_centavos', o.discount_centavos,
            'delivery_fee_centavos', o.delivery_fee_centavos, 'total_centavos', o.total_centavos,
            'order_note', (SELECT NULLIF(m.order_note, '') FROM delivery_order_metadata m
                 WHERE m.order_id = o.id AND m.establishment_id = o.establishment_id),
            'delivery', json((SELECT json_object('recipient_name', d.recipient_name, 'recipient_phone', d.recipient_phone,
                 'street', d.street, 'street_number', d.street_number, 'complement', d.complement,
                 'neighborhood', COALESCE((SELECT n.neighborhood FROM order_delivery_neighborhoods n
                     WHERE n.order_id = d.order_id AND n.establishment_id = d.establishment_id), d.neighborhood_label),
                 'city', d.city, 'uf', d.uf, 'cep', d.cep, 'reference', d.reference)
                 FROM order_delivery_details d WHERE d.order_id = o.id AND d.establishment_id = o.establishment_id)),
            'items', json((SELECT json_group_array(json_object('name', i.name, 'quantity', i.quantity,
                 'variation', i.variation_name, 'unit_price_centavos', i.unit_price_centavos,
                 'line_total_centavos', i.line_total_centavos,
                 'note', (SELECT n.note FROM delivery_order_item_notes n
                      WHERE n.order_item_id = i.id AND n.establishment_id = i.establishment_id),
                 'extras', json((SELECT json_group_array(json_object('name', a.name, 'group', a.group_name,
                    'quantity', a.quantity, 'unit_price_centavos', a.unit_price_centavos) ORDER BY a.option_id)
                    FROM order_item_options a WHERE a.order_item_id = i.id AND a.establishment_id = i.establishment_id)))
                 ORDER BY i.position) FROM order_items i WHERE i.order_id = o.id AND i.establishment_id = o.establishment_id)))
         FROM order_customers c JOIN orders o ON o.id = c.order_id AND o.establishment_id = c.establishment_id
         WHERE c.customer_id = ? AND c.establishment_id = ? ORDER BY o.placed_at, o.id",
    ).bind(customer).bind(establishment).fetch_all(&mut *tx).await?;
    let ratings = delivery_ratings::export_for_customer(&mut *tx, establishment, customer)
        .await?
        .into_iter()
        .map(|r| CustomerRatingExport {
            order_public_id: r.order_public_id,
            order_number: r.order_number,
            stars: r.stars,
            comment: r.comment,
            reply: r.reply,
            replied_at: r.replied_at,
            created_at: r.created_at,
        })
        .collect();
    let loyalty = if let Some(wallet) =
        loyalty_wallets::find_wallet_by_customer(&mut *tx, establishment, customer).await?
    {
        let tiers = loyalty_growth::list_tiers(&mut *tx, establishment).await?;
        let growth_settings =
            loyalty_growth::get_settings_or_default(&mut *tx, establishment).await?;
        let tier = if tiers.is_empty() {
            None
        } else {
            let pts = loyalty_growth::period_points_in(
                &mut *tx,
                establishment,
                &wallet.id,
                Utc::now(),
                growth_settings.tier_period_days,
            )
            .await?;
            let status = resolve_tier_status(&tiers, pts, growth_settings.tier_period_days);
            status.current.map(|t| CustomerTierExport {
                name_pt: t.name_pt,
                name_en: t.name_en,
                name_es: t.name_es,
                multiplier_bps: t.multiplier_bps,
                period_points: status.period_points,
                period_days: status.period_days,
            })
        };
        let birthday = loyalty_growth::get_birthday(&mut *tx, establishment, &wallet.id)
            .await?
            .map(|b| CustomerBirthdayExport {
                day: b.birth_day,
                month: b.birth_month,
                consent_recorded_at: b.consent_recorded_at,
            });
        let referral_code =
            loyalty_referrals::get_code_for_wallet(&mut *tx, establishment, &wallet.id).await?;
        let referrals =
            loyalty_referral_lists::list_for_customer_export(&mut *tx, establishment, &wallet.id)
                .await?
                .into_iter()
                .map(|r| CustomerReferralExport {
                    role: r.role,
                    state: r.state,
                    points: r.points,
                    created_at: r.created_at,
                    closed_at: r.closed_at,
                })
                .collect();
        let raw_entries =
            loyalty_ledger::list_for_wallet(&mut *tx, establishment, &wallet.id, 10_000, 0).await?;
        let ids: Vec<String> = raw_entries.iter().map(|e| e.id.clone()).collect();
        let labels =
            loyalty_growth::bonus_labels_for_entries(&mut *tx, establishment, &ids).await?;
        let entries = raw_entries
            .into_iter()
            .rev()
            .map(|e| {
                let label = format_statement_reason(Locale::PtBr, &e.reason, labels.get(&e.id));
                CustomerLoyaltyEntryExport {
                    seq: e.seq,
                    kind: e.kind,
                    points: e.points,
                    label,
                    reason: e.reason,
                    expires_on: e.expires_on,
                    occurred_at: e.occurred_at,
                }
            })
            .collect();
        Some(CustomerLoyaltyExport {
            wallet: CustomerWalletExport {
                id: wallet.id,
                balance_points: wallet.balance_points,
                consent_recorded_at: wallet.consent_recorded_at,
                opened_at: wallet.opened_at,
                closed_at: wallet.closed_at,
            },
            tier,
            birthday,
            referral_code,
            referrals,
            entries,
        })
    } else {
        None
    };
    tx.commit().await?;
    let orders = rows
        .iter()
        .map(|row| serde_json::from_str(row))
        .collect::<Result<_, _>>()
        .map_err(|error| AppError::Internal(error.to_string()))?;
    Ok(CustomerExport {
        customer: profile,
        addresses,
        delivery_phone_block,
        orders,
        ratings,
        loyalty,
    })
}

/// Erase entered address text and detach orders while preserving trusted labels and commercial facts.
pub async fn erase(
    pool: &SqlitePool,
    establishment: &str,
    customer: &str,
    now: &str,
) -> AppResult<()> {
    let mut tx = begin_immediate(pool).await?;
    sqlx::query(
        "DELETE FROM delivery_customer_blocks
         WHERE establishment_id = ? AND phone_e164 = (
             SELECT phone_e164 FROM customers WHERE establishment_id = ? AND id = ? AND erased_at IS NULL
         )",
    )
    .bind(establishment)
    .bind(establishment)
    .bind(customer)
    .execute(&mut *tx)
    .await?;
    let erased = sqlx::query(
        "UPDATE customers SET name = NULL, phone_e164 = NULL, email = NULL, updated_at = ?, erased_at = ?
         WHERE id = ? AND establishment_id = ? AND erased_at IS NULL",
    ).bind(now).bind(now).bind(customer).bind(establishment).execute(&mut *tx).await?;
    if erased.rows_affected() != 1 {
        return Err(AppError::NotFound("error.not_found"));
    }
    sqlx::query("DELETE FROM customer_addresses WHERE customer_id = ? AND establishment_id = ?")
        .bind(customer)
        .bind(establishment)
        .execute(&mut *tx)
        .await?;
    // The erased_at update also deletes private neighborhoods through the migration trigger.
    sqlx::query(
        "UPDATE order_delivery_details SET recipient_name = NULL, recipient_phone = NULL,
             street = NULL, street_number = NULL, complement = NULL, city = NULL, uf = NULL,
             cep = NULL, reference = NULL, erased_at = ?
         WHERE establishment_id = ? AND order_id IN (
             SELECT order_id FROM order_customers WHERE customer_id = ? AND establishment_id = ?)",
    )
    .bind(now)
    .bind(establishment)
    .bind(customer)
    .bind(establishment)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM order_customers WHERE customer_id = ? AND establishment_id = ?")
        .bind(customer)
        .bind(establishment)
        .execute(&mut *tx)
        .await?;
    super::loyalty_ledger::forfeit_on_erasure_in(&mut tx, establishment, customer, now).await?;
    tx.commit().await?;
    Ok(())
}
