use super::{TableExport, TableFilter};

const E: TableFilter = TableFilter::ByEstablishmentId;

pub const TABLES: &[TableExport] = &[
    TableExport {
        section: "customers",
        table: "customer_addresses",
        columns: &[
            "id",
            "establishment_id",
            "customer_id",
            "street",
            "street_number",
            "complement",
            "neighborhood",
            "city",
            "uf",
            "cep",
            "reference",
        ],
        omitted: &[],
        filter: E,
    },
    TableExport {
        section: "customers",
        table: "customers",
        columns: &[
            "id",
            "establishment_id",
            "name",
            "phone_e164",
            "email",
            "created_at",
            "updated_at",
            "erased_at",
        ],
        omitted: &[],
        filter: E,
    },
    TableExport {
        section: "customers",
        table: "delivery_customer_blocks",
        columns: &[
            "establishment_id",
            "phone_e164",
            "reason",
            "blocked_by_account_id",
            "blocked_at",
        ],
        omitted: &[],
        filter: E,
    },
    TableExport {
        section: "customers",
        table: "order_customers",
        columns: &["establishment_id", "order_id", "customer_id"],
        omitted: &[],
        filter: E,
    },
];
