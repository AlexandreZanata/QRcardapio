# ADR-028 — Order ratings, coupon rules, loyalty tiers, and birthday bonus

- **Status:** Accepted
- **Date:** 2026-12-27
- **Modules:** QR Delivery (`internal_preview`), QR Loyalty (`internal_preview`), QR Core (customer privacy export/erasure)

## Context

Establishments piloting QR Delivery and QR Loyalty need three retention features without altering existing tables (`orders`, `coupons`, `loyalty_programs`, `loyalty_wallets`, `loyalty_ledger_entries`, `loyalty_campaigns`), adding external messaging dependencies, or introducing breaking rollback changes:

1. **Order ratings (QR Delivery):** collecting a 1–5 star rating and optional comment on the tracking page after completion, moderating and replying from the dashboard, and optionally displaying the average rating on the public storefront without exposing comments or triggering new catalog snapshot versions.
2. **Coupon rules (QR Delivery):** restricting coupons to first orders, specific weekdays and hour windows (including overnight windows), and supporting free-delivery coupons safely so an older binary rolling back cannot honor rule-restricted coupons without enforcing the rules.
3. **Loyalty growth (QR Loyalty):** exposing existing campaign weekday filters, adding rolling-period tiers with bonus multipliers, adding opt-in day/month birthday bonuses, replacing raw ledger codes with localized labels, and completing customer privacy exports.

Referral bonuses are explicitly deferred out of scope in this stage; no referral tables, codes, routes, or logic are introduced.

## Decision

1. **Expand-only schema (`migrations/20261227000044_ratings_coupons_loyalty_growth.sql`):**
   - Delivery ratings: `order_ratings` (composite FK to `orders(establishment_id, id)`), `delivery_rating_settings` (`show_average` opt-in, default `0`), and append-only `delivery_rating_audit` (records action and actor without storing comment or reply text).
   - Delivery coupon rules: `delivery_coupon_rules` (composite FK to `coupons(establishment_id, id)`, `first_order_only`, `weekdays_mask`, `start_minute`, `end_minute`, `free_delivery`, `is_active`, `updated_at`).
   - Loyalty growth: `loyalty_growth_settings` (`tier_period_days` in `90 | 180 | 365`, `birthday_bonus_points` in `0..=10000`), `loyalty_tiers` (up to 4 per establishment, localized names, `min_points` unique per establishment, `multiplier_bps` in `10000..=50000`), append-only `loyalty_bonus_entries` (`bonus_kind`, snapshots `tier_id`, `tier_name_pt/en/es`, `base_points`, `multiplier_bps`, `order_id`, `bonus_year`), and `loyalty_birthdays` (`birth_day`, `birth_month` only — never birth year — plus `consent_recorded_at`, `updated_by_source`, `updated_by_account_id`, and `updated_at`).
   - LGPD erasure trigger: `growth_erase_customer_data` fires when `customers.erased_at` transitions from `NULL` to non-`NULL`, blanking rating comments and replies for that customer's orders and deleting the customer's `loyalty_birthdays` row in the same transaction.

2. **Order ratings permissions, average display, and refresh:**
   - Two operations added with `capability: None` and `after_expiry: Allow`: `delivery.order.rate` (`consumer`) and `delivery.rating.moderate` (`owner`, `manager`). Because `application::entitlements::authorize` skips lifecycle/entitlement checks when `capability` is `None`, both handlers explicitly verify that `delivery` lifecycle grants are not `GrantPolicy::Never`.
   - Consumers rate once within 30 days of `completed_at` using the existing cancel token hash (constant-time compare) on `POST /api/storefront/v1/{slug}/orders/{order_id}/rating` (rate limit `delivery_rating_ip`: 10/min/IP).
   - Hidden ratings still count toward the 30/90-day averages, star breakdown, low-unanswered badge (1–2★), and public average (preventing manipulation by hiding negative reviews). Public average requires opt-in (`show_average = 1`) and at least 5 ratings, rounded half-up to tenths in integer math; comments are never published.
   - `refresh_storefront_rating_locked` updates `storefront_presentations.payload_json`, `index.html`, and `sw.js` under `PublishLocks` when the formatted public average changes, **without** bumping `published_version`, creating a `catalog_snapshots` row, or emitting `CatalogPublished` (so open carts are never repriced). It runs when toggling `show_average`, on publish, and in a bounded daily batch (`refresh_storefront_ratings_batch`, limit 100, every 24 hourly maintenance ticks).
   - Tracking ETags hash the rating state (`stars`, `comment`, `reply`, `replied_at`, or `open:{can_rate}`) so submissions, replies, edits, erasures, and expiry invalidate `304` caching immediately.

3. **Fail-closed coupon rules and free delivery:**
   - Whenever a coupon has rules, `coupons.is_active` is stored as `0` and the real activation flag lives in `delivery_coupon_rules.is_active`. A rolled-back older binary reading only `coupons.is_active` therefore fails closed rather than granting unrestricted discounts.
   - Free-delivery coupons are exclusive of item discount and pickup (`allow_pickup = 0`, `amount_centavos = 1` placeholder to satisfy existing `CHECK` constraints, `free_delivery = 1`). The edit form clears the placeholder value so staff never see `0,01`.
   - Schedule windows (`start_minute` / `end_minute`) evaluate in the establishment's time zone at the **ordering moment** (`now`, not `scheduled_for`). Overnight windows (`start_minute > end_minute`) belong to the opening day (`start_minute` weekday).
   - Storefront rejections reveal day/hour conditions when blocked by schedule, while keeping `first_order_only` and `max_per_customer` errors generic to avoid disclosing customer history.

4. **Loyalty rolling tiers, bonus entries, and birthday sweep:**
   - Tiers are never persisted on wallets; qualifying points are computed dynamically from `loyalty_ledger_entries` over the rolling 90/180/365-day window by parsing RFC 3339 timestamps in Rust, excluding rows referenced by `loyalty_bonus_entries` and reversals of bonus entries (preventing compounding loops).
   - Tier bonuses do not stack on campaign bonuses. They are appended as separate `order_credit` ledger entries with `source_event_id = NULL`, `source_order_id = NULL`, and unique `idempotency_key = "tier_bonus:{order_id}"`, paired with an immutable `loyalty_bonus_entries` snapshot. Using pre-credit tier and base points avoids self-qualification on the triggering order. Refunds reverse tier bonus entries proportionally.
   - Birthday records collect **day and month only** with explicit consent. Customers set their date once on `/f/{token}` (returns `birthday_already_set` if already stored) and may remove it at any time; staff may set, edit, or remove it on the wallet page. A 30-day cooldown after `updated_at` blocks date-change bonus farming.
   - The hourly worker runs `grant_due_birthdays` (7-day catch-up window, mapping Feb 29 to Feb 28 in non-leap years), writing `order_credit` entries keyed `birthday:{wallet_id}:{year}` only when `birthday_bonus_points > 0` and the establishment has active credit entitlement.
   - Statements and CSV exports resolve localized labels from `loyalty_bonus_entries` snapshots (so renaming a tier never rewrites historical statement lines).
   - `customer_privacy::export` now includes `ratings` and `loyalty` (wallet, entries, active tier, and birthday day/month).

## Consequences

- Zero `ALTER TABLE` statements, zero new dependencies, and zero new event types required in `contracts/events/registry.json`.
- Rollback safety: older binaries ignore the new tables, fail closed on rule-restricted coupons (`coupons.is_active = 0`), and keep reading existing `order_credit` rows normally.
- Public storefronts keep zero-DB static delivery and unchanged catalog versions/open carts while displaying opted-in rating averages.
- Because rating replies and edits are audited without copying user text, operational logs stay free of customer PII.
