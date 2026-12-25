-- QR Analytics (Phase 9) expand-only foundation (ADR-010, ADR-015).
-- Aggregates are derived data: integer counters and centavos, tenant-scoped, no personal data.
-- `source` keeps imported history apart from live events. Applied events are tracked by the
-- dispatcher receipts of the `analytics` consumer, committed together with these rows.

CREATE TABLE IF NOT EXISTS analytics_daily_aggregates (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    local_date TEXT NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('live', 'import')),
    orders_created INTEGER NOT NULL DEFAULT 0 CHECK (orders_created >= 0),
    orders_completed INTEGER NOT NULL DEFAULT 0 CHECK (orders_completed >= 0),
    orders_cancelled INTEGER NOT NULL DEFAULT 0 CHECK (orders_cancelled >= 0),
    orders_rejected INTEGER NOT NULL DEFAULT 0 CHECK (orders_rejected >= 0),
    gross_centavos INTEGER NOT NULL DEFAULT 0 CHECK (gross_centavos >= 0),
    refunded_centavos INTEGER NOT NULL DEFAULT 0 CHECK (refunded_centavos >= 0),
    points_granted INTEGER NOT NULL DEFAULT 0 CHECK (points_granted >= 0),
    points_reversed INTEGER NOT NULL DEFAULT 0 CHECK (points_reversed >= 0),
    PRIMARY KEY (establishment_id, local_date, source)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS analytics_hourly_aggregates (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    local_date TEXT NOT NULL,
    hour INTEGER NOT NULL CHECK (hour BETWEEN 0 AND 23),
    source TEXT NOT NULL CHECK (source IN ('live', 'import')),
    orders_created INTEGER NOT NULL DEFAULT 0 CHECK (orders_created >= 0),
    gross_centavos INTEGER NOT NULL DEFAULT 0 CHECK (gross_centavos >= 0),
    PRIMARY KEY (establishment_id, local_date, hour, source)
) STRICT, WITHOUT ROWID;

-- Order counters use payment_method 'none'; payments and refunds use the collected method.
CREATE TABLE IF NOT EXISTS analytics_channel_aggregates (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    local_date TEXT NOT NULL,
    channel TEXT NOT NULL,
    payment_method TEXT NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('live', 'import')),
    orders_created INTEGER NOT NULL DEFAULT 0 CHECK (orders_created >= 0),
    orders_completed INTEGER NOT NULL DEFAULT 0 CHECK (orders_completed >= 0),
    orders_cancelled INTEGER NOT NULL DEFAULT 0 CHECK (orders_cancelled >= 0),
    orders_rejected INTEGER NOT NULL DEFAULT 0 CHECK (orders_rejected >= 0),
    gross_centavos INTEGER NOT NULL DEFAULT 0 CHECK (gross_centavos >= 0),
    refunded_centavos INTEGER NOT NULL DEFAULT 0 CHECK (refunded_centavos >= 0),
    PRIMARY KEY (establishment_id, local_date, channel, payment_method, source)
) STRICT, WITHOUT ROWID;

-- product_key is the catalog product id (live) or the normalized label (import).
CREATE TABLE IF NOT EXISTS analytics_product_aggregates (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    local_date TEXT NOT NULL,
    product_key TEXT NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('live', 'import')),
    product_label TEXT NOT NULL,
    quantity INTEGER NOT NULL DEFAULT 0 CHECK (quantity >= 0),
    gross_centavos INTEGER NOT NULL DEFAULT 0 CHECK (gross_centavos >= 0),
    PRIMARY KEY (establishment_id, local_date, product_key, source)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS analytics_publications (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    channel TEXT NOT NULL,
    publication_version INTEGER NOT NULL CHECK (publication_version >= 1),
    local_date TEXT NOT NULL,
    published_at TEXT NOT NULL,
    PRIMARY KEY (establishment_id, channel, publication_version)
) STRICT, WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_analytics_publications_date
    ON analytics_publications (establishment_id, local_date);

-- Written by the menu view flush job, never by a public request.
CREATE TABLE IF NOT EXISTS analytics_menu_views (
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    local_date TEXT NOT NULL,
    hour INTEGER NOT NULL CHECK (hour BETWEEN 0 AND 23),
    views INTEGER NOT NULL CHECK (views >= 0),
    PRIMARY KEY (establishment_id, local_date, hour)
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS analytics_import_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    file_sha256 TEXT NOT NULL CHECK (length(file_sha256) = 64),
    kind TEXT NOT NULL CHECK (kind IN ('sales', 'products')),
    status TEXT NOT NULL CHECK (status IN ('staging', 'preview', 'applied', 'reverted')),
    row_count INTEGER NOT NULL CHECK (row_count >= 1),
    quantity INTEGER NOT NULL CHECK (quantity >= 0),
    gross_centavos INTEGER NOT NULL CHECK (gross_centavos >= 0),
    first_date TEXT NOT NULL,
    last_date TEXT NOT NULL,
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    applied_at TEXT,
    reverted_at TEXT,
    CHECK (first_date <= last_date)
) STRICT;
CREATE INDEX IF NOT EXISTS idx_analytics_import_jobs_est
    ON analytics_import_jobs (establishment_id, created_at DESC, id);
CREATE INDEX IF NOT EXISTS idx_analytics_import_jobs_status
    ON analytics_import_jobs (status, created_at);
-- The same file counts once. A reverted file may be uploaded again.
CREATE UNIQUE INDEX IF NOT EXISTS uq_analytics_import_live_file
    ON analytics_import_jobs (establishment_id, file_sha256)
    WHERE status IN ('preview', 'applied');

CREATE TABLE IF NOT EXISTS analytics_import_rows (
    import_id TEXT NOT NULL REFERENCES analytics_import_jobs(id) ON DELETE CASCADE,
    row_no INTEGER NOT NULL CHECK (row_no >= 1),
    establishment_id TEXT NOT NULL,
    local_date TEXT NOT NULL,
    hour INTEGER CHECK (hour BETWEEN 0 AND 23),
    channel TEXT,
    product_key TEXT,
    product_label TEXT,
    quantity INTEGER NOT NULL CHECK (quantity >= 1),
    total_centavos INTEGER NOT NULL CHECK (total_centavos >= 0),
    PRIMARY KEY (import_id, row_no),
    CHECK ((product_key IS NULL) = (product_label IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS analytics_export_jobs (
    id TEXT PRIMARY KEY NOT NULL,
    establishment_id TEXT NOT NULL REFERENCES establishments(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('daily', 'hourly', 'channels', 'products')),
    source TEXT NOT NULL CHECK (source IN ('live', 'import', 'all')),
    period_from TEXT NOT NULL,
    period_to TEXT NOT NULL,
    row_count INTEGER NOT NULL CHECK (row_count >= 0),
    created_by TEXT REFERENCES accounts(id) ON DELETE SET NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    CHECK (period_from <= period_to)
) STRICT;
CREATE INDEX IF NOT EXISTS idx_analytics_export_jobs_est
    ON analytics_export_jobs (establishment_id, created_at DESC, id);
CREATE INDEX IF NOT EXISTS idx_analytics_export_jobs_expiry
    ON analytics_export_jobs (expires_at);
