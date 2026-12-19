-- Stripe Payment Links mode (no API key): map a payment intent to its invoice locally.
-- Refunds and disputes arrive as charge events carrying only the payment intent; without
-- the Stripe API the invoice is resolved from this table once `invoice_payment.paid`
-- has been seen. Ids are provider-qualified like the rest of the billing tables.
CREATE TABLE IF NOT EXISTS billing_stripe_invoice_payments (
    environment TEXT NOT NULL CHECK (environment IN ('sandbox', 'production')),
    payment_intent_id TEXT NOT NULL CHECK (payment_intent_id LIKE 'stripe:pi_%'),
    invoice_id TEXT NOT NULL CHECK (invoice_id LIKE 'stripe:in_%'),
    recorded_at TEXT NOT NULL,
    PRIMARY KEY (environment, payment_intent_id)
) WITHOUT ROWID;
