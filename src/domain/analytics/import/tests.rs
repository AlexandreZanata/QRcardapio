use super::*;

fn today() -> NaiveDate {
    "2026-12-25".parse().unwrap()
}

fn error(text: &str) -> (&'static str, Option<usize>) {
    let error = parse_sales_csv(text.as_bytes(), today()).unwrap_err();
    (error.key, error.line)
}

#[test]
fn accepts_brazilian_and_iso_files() {
    let parsed = parse_sales_csv(
        "\u{feff}Data;Hora;Canal;Quantidade;Total\r\n01/12/2026;19:30;Balcão;12;1.234,56\r\n2026-12-02;;;3;90,00\r\n"
            .as_bytes(),
        today(),
    )
    .unwrap();
    assert_eq!(parsed.kind, ImportKind::Sales);
    assert_eq!(parsed.rows.len(), 2);
    assert_eq!((parsed.quantity, parsed.gross_centavos), (15, 132_456));
    assert_eq!(parsed.rows[0].hour, Some(19));
    assert_eq!(parsed.rows[0].channel, Some("counter"));
    assert_eq!(parsed.rows[1].channel, None);
    assert_eq!(parsed.first_date.to_string(), "2026-12-01");
    assert_eq!(parsed.last_date.to_string(), "2026-12-02");

    let products = parse_sales_csv(
        b"date,product,quantity,total\n2026-12-01,  Pastel  de  Feira ,2,\"R$ 20,00\"\n",
        today(),
    )
    .unwrap();
    assert_eq!(products.kind, ImportKind::Products);
    assert_eq!(
        products.rows[0].product_key().as_deref(),
        Some("pastel de feira")
    );
}

#[test]
fn rejects_unlisted_columns_and_bad_values_with_the_line() {
    assert_eq!(
        error("date,quantity,total,cpf\n2026-12-01,1,10.00,123\n"),
        ("analytics.error.csv_unknown_column", Some(1))
    );
    assert_eq!(
        error("date,date,quantity,total\n"),
        ("analytics.error.csv_unknown_column", Some(1))
    );
    assert_eq!(
        error("date,total\n2026-12-01,10.00\n"),
        ("analytics.error.csv_missing_column", Some(1))
    );
    let head = "date,hour,channel,quantity,total\n";
    for (row, key) in [
        ("2026-12-26,,,1,10.00", "analytics.error.csv_date"),
        ("2010-01-01,,,1,10.00", "analytics.error.csv_date"),
        ("26-12-1,,,1,10.00", "analytics.error.csv_date"),
        ("2026-12-01,24,,1,10.00", "analytics.error.csv_hour"),
        ("2026-12-01,9:7,,1,10.00", "analytics.error.csv_hour"),
        ("2026-12-01,,drone,1,10.00", "analytics.error.csv_channel"),
        ("2026-12-01,,,0,10.00", "analytics.error.csv_quantity"),
        ("2026-12-01,,,1.5,10.00", "analytics.error.csv_quantity"),
        ("2026-12-01,,,1,-10.00", "analytics.error.csv_total"),
        ("2026-12-01,,,1", "analytics.error.csv_format"),
    ] {
        let text = format!("{head}2026-12-01,,,1,1.00\n{row}\n");
        assert_eq!(error(&text), (key, Some(3)), "{row}");
    }
    assert_eq!(
        error("date,product,quantity,total\n2026-12-01,X,1,1.00\n2026-12-01,,1,1.00\n"),
        ("analytics.error.csv_mixed_rows", None)
    );
    assert_eq!(error(""), ("analytics.error.csv_empty", None));
    assert_eq!(error(head), ("analytics.error.csv_empty", None));
    assert_eq!(
        parse_sales_csv(b"date\xff", today()).unwrap_err().key,
        "analytics.error.csv_encoding"
    );
}

#[test]
fn caps_rows_and_bytes() {
    let mut text = String::from("date,quantity,total\n");
    for _ in 0..MAX_IMPORT_ROWS {
        text.push_str("2026-12-01,1,1.00\n");
    }
    assert_eq!(
        parse_sales_csv(text.as_bytes(), today())
            .unwrap()
            .rows
            .len(),
        MAX_IMPORT_ROWS
    );
    text.push_str("2026-12-01,1,1.00\n");
    assert_eq!(error(&text).0, "analytics.error.csv_too_many_rows");
    let big = vec![b'a'; MAX_IMPORT_BYTES + 1];
    assert_eq!(
        parse_sales_csv(&big, today()).unwrap_err().key,
        "analytics.error.file_too_large"
    );
}
