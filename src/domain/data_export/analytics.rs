//! Analytics data that the owner typed or uploaded. Derived aggregates are excluded.

use super::{TableExport, TableFilter};

const E: TableFilter = TableFilter::ByEstablishmentId;

pub const TABLES: &[TableExport] = &[
    TableExport {
        section: "analytics",
        table: "analytics_goals",
        columns: &[
            "establishment_id",
            "month",
            "metric",
            "target",
            "updated_by",
            "updated_at",
        ],
        omitted: &[],
        filter: E,
    },
    TableExport {
        section: "analytics",
        table: "analytics_import_jobs",
        columns: &[
            "id",
            "establishment_id",
            "file_sha256",
            "kind",
            "status",
            "row_count",
            "quantity",
            "gross_centavos",
            "first_date",
            "last_date",
            "created_by",
            "created_at",
            "applied_at",
            "reverted_at",
        ],
        omitted: &[],
        filter: E,
    },
    TableExport {
        section: "analytics",
        table: "analytics_import_rows",
        columns: &[
            "import_id",
            "row_no",
            "establishment_id",
            "local_date",
            "hour",
            "channel",
            "product_key",
            "product_label",
            "quantity",
            "total_centavos",
        ],
        omitted: &[],
        filter: E,
    },
    TableExport {
        section: "analytics",
        table: "analytics_menu_views",
        columns: &["establishment_id", "local_date", "hour", "views"],
        omitted: &[],
        filter: E,
    },
];
