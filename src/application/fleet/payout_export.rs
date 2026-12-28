//! Spreadsheet-safe CSV rendering for QR Fleet payout ledger exports.

use crate::domain::csv::text_cell;
use crate::infrastructure::database::queries::fleet_payout_export::PayoutExportRow;

pub fn render_payouts_csv(rows: &[PayoutExportRow]) -> String {
    let mut out = String::from(
        "entry_id,created_at,courier_id,courier_name,kind,amount_centavos,delivery_id,order_number,external_reference,reverses_entry_id,note\r\n",
    );
    for row in rows {
        let order_number = row.order_number.map_or_else(String::new, |n| n.to_string());
        out.push_str(&row.entry_id);
        out.push(',');
        out.push_str(&row.created_at);
        out.push(',');
        out.push_str(&row.courier_id);
        out.push(',');
        out.push_str(&text_cell(&row.courier_name));
        out.push(',');
        out.push_str(&row.kind);
        out.push(',');
        // Signed integer centavos must NOT pass through text_cell.
        out.push_str(&row.amount_centavos.to_string());
        out.push(',');
        out.push_str(row.delivery_id.as_deref().unwrap_or(""));
        out.push(',');
        out.push_str(&order_number);
        out.push(',');
        out.push_str(&text_cell(&row.external_reference));
        out.push(',');
        out.push_str(row.reverses_entry_id.as_deref().unwrap_or(""));
        out.push(',');
        out.push_str(&text_cell(&row.note));
        out.push_str("\r\n");
    }
    out
}
