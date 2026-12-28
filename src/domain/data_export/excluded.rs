/// Tables with an `*establishment_id` column intentionally excluded from full establishment export.
/// Kept alphabetically, one table per line, so parallel stages can append cleanly.
pub const EXCLUDED_TABLES: &[(&str, &str)] = &[
    (
        "affiliate_commissions",
        "platform billing and affiliate payout record",
    ),
    (
        "affiliate_referrals",
        "platform affiliate attribution record",
    ),
    (
        "analytics_cash_sessions",
        "derived copy of exported pos cash sessions",
    ),
    (
        "analytics_channel_aggregates",
        "derived aggregate rebuilt from exported orders",
    ),
    (
        "analytics_daily_aggregates",
        "derived aggregate rebuilt from exported orders",
    ),
    (
        "analytics_duration_aggregates",
        "derived aggregate rebuilt from exported timestamps",
    ),
    (
        "analytics_export_jobs",
        "technical temporary CSV export job metadata",
    ),
    (
        "analytics_hourly_aggregates",
        "derived aggregate rebuilt from exported orders",
    ),
    (
        "analytics_product_aggregates",
        "derived aggregate rebuilt from exported orders",
    ),
    (
        "analytics_publications",
        "derived copy of exported publication records",
    ),
    (
        "billing_checkouts",
        "platform payment provider checkout record",
    ),
    (
        "billing_inter_charges",
        "platform payment provider charge record",
    ),
    (
        "billing_payment_contracts",
        "platform payment provider reconciliation record",
    ),
    (
        "catalog_snapshots",
        "derived serialized copy of exported catalog tables",
    ),
    (
        "checkout_attempts",
        "secret idempotency key and request hashes",
    ),
    (
        "commerce_push_deliveries",
        "push delivery queue state and lease tokens",
    ),
    (
        "commerce_push_subscriptions",
        "device push endpoints and encryption secrets",
    ),
    (
        "commercial_contract_changes",
        "platform subscription change record",
    ),
    (
        "connect_automation_runs",
        "technical automation queue and execution history",
    ),
    (
        "connect_credential_analytics_scopes",
        "credential permission configuration",
    ),
    (
        "connect_credential_scopes",
        "credential permission configuration",
    ),
    (
        "connect_credential_write_scopes",
        "credential permission configuration",
    ),
    (
        "connect_credentials",
        "external API credentials and secret hashes",
    ),
    (
        "connect_idempotency_records",
        "secret idempotency keys and cached API responses",
    ),
    ("connect_request_logs", "technical API request log"),
    (
        "connect_webhook_deliveries",
        "outbound webhook queue state and lease tokens",
    ),
    (
        "connect_webhook_endpoints",
        "external webhook endpoint configuration and secret versions",
    ),
    ("data_export_jobs", "technical export job metadata"),
    ("domain_events", "technical internal event outbox"),
    (
        "establishment_operational_states",
        "platform operator suspension record",
    ),
    (
        "fleet_delivery_proof_codes",
        "secret per-delivery handoff codes",
    ),
    (
        "kitchen_devices",
        "device pairing codes and authentication token hashes",
    ),
    ("loyalty_card_links", "secret customer card token hashes"),
    ("loyalty_referral_codes", "personal customer referral codes"),
    (
        "mcp_code_module_scopes",
        "permissions of secret OAuth authorization codes",
    ),
    ("mcp_codes", "secret OAuth authorization codes"),
    (
        "mcp_grant_module_scopes",
        "permissions of secret OAuth access grants",
    ),
    ("mcp_grants", "secret OAuth access and refresh token hashes"),
    (
        "mcp_menu_operations",
        "technical idempotency cache of MCP menu calls",
    ),
    ("member_invitations", "secret team invitation token hashes"),
    ("menu_draft_revisions", "technical draft revision counter"),
    (
        "menu_publication_snapshots",
        "derived serialized copy of exported catalog tables",
    ),
    (
        "notification_device_kinds",
        "notice choices of devices that are not exported",
    ),
    (
        "notification_devices",
        "device push endpoints and encryption secrets",
    ),
    (
        "notification_order_subscriptions",
        "customer push endpoints and encryption secrets",
    ),
    (
        "notification_queue",
        "push delivery queue state and lease tokens",
    ),
    (
        "ocr_imports",
        "technical temporary OCR extraction artifacts",
    ),
    (
        "order_expiry_retries",
        "technical background retry schedule",
    ),
    ("order_number_counters", "technical daily sequence counter"),
    ("pos_active_operators", "active counter session state"),
    ("pos_operator_pins", "secret operator PIN hashes"),
    (
        "pos_pin_daily_failures",
        "security counter of wrong PINs of the current day",
    ),
    (
        "pos_receipt_sequences",
        "technical receipt sequence counter",
    ),
    ("pos_sale_requests", "secret request deduplication hashes"),
    (
        "published_canonical_origins",
        "technical canonical host cache",
    ),
    ("session_active_units", "active user session state"),
    (
        "storefront_presentations",
        "derived serialized copy of exported catalog tables",
    ),
    ("table_qr_tokens", "secret table QR code tokens"),
    (
        "table_session_idempotency",
        "technical idempotency deduplication table",
    ),
    (
        "table_session_join_codes",
        "secret table session join codes",
    ),
    (
        "unit_menu_copies",
        "cross-establishment copy record referencing another tenant",
    ),
];
