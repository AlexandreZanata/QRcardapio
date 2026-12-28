use super::{TableExport, TableFilter};

const E: TableFilter = TableFilter::ByEstablishmentId;

pub const TABLES: &[TableExport] = &[
    TableExport {
        section: "payments",
        table: "order_payment_transitions",
        columns: &[
            "establishment_id",
            "payment_id",
            "version",
            "from_state",
            "to_state",
            "actor_kind",
            "actor_account_id",
            "occurred_at",
        ],
        omitted: &[("causation_id", "internal event correlation identifier")],
        filter: E,
    },
    TableExport {
        section: "payments",
        table: "order_payments",
        columns: &[
            "id",
            "public_id",
            "establishment_id",
            "order_id",
            "requested_method",
            "method",
            "state",
            "version",
            "amount_centavos",
            "refunded_centavos",
            "change_for_centavos",
            "refund_due_centavos",
            "refund_due_at",
            "created_at",
            "updated_at",
        ],
        omitted: &[("refund_due_event_id", "internal event identifier")],
        filter: E,
    },
    TableExport {
        section: "payments",
        table: "payment_refunds",
        columns: &[
            "id",
            "establishment_id",
            "payment_id",
            "amount_centavos",
            "reason_code",
            "recorded_at",
        ],
        omitted: &[],
        filter: E,
    },
];
