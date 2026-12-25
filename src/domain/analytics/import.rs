//! Validation of historical sales files. Only whitelisted columns are accepted, so a file
//! with customer data is rejected instead of stored.

use chrono::{Duration, NaiveDate};

use crate::domain::csv::{Malformed, Records};
use crate::domain::product::parse_price_centavos;

pub const MAX_IMPORT_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_IMPORT_ROWS: usize = 50_000;
const MAX_QUANTITY: i64 = 1_000_000;
const MAX_LABEL_CHARS: usize = 120;
const MAX_AGE_DAYS: i64 = 3_660;

/// What the rows of one file describe. A file cannot mix both, so a sale is never counted
/// as a total and again as its products.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    /// `quantity` is the number of sales.
    Sales,
    /// `quantity` is the number of units of one product. The number of orders is unknown.
    Products,
}

impl ImportKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sales => "sales",
            Self::Products => "products",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRow {
    pub date: NaiveDate,
    pub hour: Option<i64>,
    pub channel: Option<&'static str>,
    pub product_label: Option<String>,
    pub quantity: i64,
    pub total_centavos: i64,
}

impl ImportRow {
    /// Case and spacing variants of one label share a ranking row.
    pub fn product_key(&self) -> Option<String> {
        let label = self.product_label.as_deref()?;
        let words: Vec<&str> = label.split_whitespace().collect();
        Some(words.join(" ").to_lowercase())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedImport {
    pub kind: ImportKind,
    pub rows: Vec<ImportRow>,
    pub first_date: NaiveDate,
    pub last_date: NaiveDate,
    pub quantity: i64,
    pub gross_centavos: i64,
}

/// Translation key plus the file line that caused it (`None` when the whole file is at fault).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportError {
    pub key: &'static str,
    pub line: Option<usize>,
}

impl ImportError {
    const fn file(key: &'static str) -> Self {
        Self { key, line: None }
    }

    const fn at(line: usize, key: &'static str) -> Self {
        Self {
            key,
            line: Some(line),
        }
    }
}

impl From<Malformed> for ImportError {
    fn from(error: Malformed) -> Self {
        Self::at(error.0, "analytics.error.csv_format")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Date,
    Hour,
    Channel,
    Product,
    Quantity,
    Total,
}

impl Column {
    fn parse(raw: &str) -> Option<Self> {
        Some(match raw.trim().to_lowercase().as_str() {
            "date" | "data" | "fecha" => Self::Date,
            "hour" | "hora" => Self::Hour,
            "channel" | "canal" => Self::Channel,
            "product" | "produto" | "producto" => Self::Product,
            "quantity" | "quantidade" | "cantidad" => Self::Quantity,
            "total" => Self::Total,
            _ => return None,
        })
    }
}

pub fn parse_sales_csv(bytes: &[u8], today: NaiveDate) -> Result<ParsedImport, ImportError> {
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(ImportError::file("analytics.error.file_too_large"));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ImportError::file("analytics.error.csv_encoding"))?;
    if text.contains('\0') {
        return Err(ImportError::file("analytics.error.csv_format"));
    }
    let mut records = Records::new(text);
    let (_, header) = records
        .next()
        .ok_or(ImportError::file("analytics.error.csv_empty"))??;
    let columns = parse_header(&header)?;

    let mut rows = Vec::new();
    for record in records {
        let (line, fields) = record?;
        if rows.len() == MAX_IMPORT_ROWS {
            return Err(ImportError::at(line, "analytics.error.csv_too_many_rows"));
        }
        rows.push(parse_row(&columns, &fields, today).map_err(|key| ImportError::at(line, key))?);
    }
    summarize(rows)
}

fn parse_header(header: &[String]) -> Result<Vec<Column>, ImportError> {
    let mut columns = Vec::with_capacity(header.len());
    for name in header {
        let column =
            Column::parse(name).ok_or(ImportError::at(1, "analytics.error.csv_unknown_column"))?;
        if columns.contains(&column) {
            return Err(ImportError::at(1, "analytics.error.csv_unknown_column"));
        }
        columns.push(column);
    }
    let required = [Column::Date, Column::Quantity, Column::Total];
    if required.iter().any(|column| !columns.contains(column)) {
        return Err(ImportError::at(1, "analytics.error.csv_missing_column"));
    }
    Ok(columns)
}

fn parse_row(
    columns: &[Column],
    fields: &[String],
    today: NaiveDate,
) -> Result<ImportRow, &'static str> {
    if fields.len() != columns.len() {
        return Err("analytics.error.csv_format");
    }
    let field = |wanted: Column| {
        columns
            .iter()
            .position(|column| *column == wanted)
            .map_or("", |index| fields[index].trim())
    };
    let date = parse_date(field(Column::Date))
        .filter(|date| *date <= today && *date >= today - Duration::days(MAX_AGE_DAYS))
        .ok_or("analytics.error.csv_date")?;
    let quantity = field(Column::Quantity)
        .parse()
        .ok()
        .filter(|quantity| (1..=MAX_QUANTITY).contains(quantity))
        .ok_or("analytics.error.csv_quantity")?;
    let total_centavos =
        parse_price_centavos(field(Column::Total)).map_err(|_| "analytics.error.csv_total")?;
    let product_label = match field(Column::Product) {
        "" => None,
        label if label.chars().count() > MAX_LABEL_CHARS || label.contains(char::is_control) => {
            return Err("analytics.error.csv_product");
        }
        label => Some(label.to_owned()),
    };
    Ok(ImportRow {
        date,
        hour: optional(field(Column::Hour), parse_hour, "analytics.error.csv_hour")?,
        channel: optional(
            field(Column::Channel),
            parse_channel,
            "analytics.error.csv_channel",
        )?,
        product_label,
        quantity,
        total_centavos,
    })
}

fn optional<T>(
    raw: &str,
    parse: impl Fn(&str) -> Option<T>,
    error: &'static str,
) -> Result<Option<T>, &'static str> {
    if raw.is_empty() {
        return Ok(None);
    }
    parse(raw).map(Some).ok_or(error)
}

fn parse_date(raw: &str) -> Option<NaiveDate> {
    // chrono accepts short years with %Y, so check the length first.
    if raw.len() != 10 {
        return None;
    }
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .or_else(|_| NaiveDate::parse_from_str(raw, "%d/%m/%Y"))
        .ok()
}

/// `19`, `19:30` or `19:30:00`.
fn parse_hour(raw: &str) -> Option<i64> {
    let mut parts = raw.split(':');
    let hour: i64 = parts.next()?.parse().ok()?;
    let mut clock = parts.clone();
    let valid_clock = clock.all(|part| part.len() == 2 && part.parse().is_ok_and(|n: u8| n < 60));
    ((0..24).contains(&hour) && valid_clock && parts.count() <= 2).then_some(hour)
}

fn parse_channel(raw: &str) -> Option<&'static str> {
    Some(match raw.to_lowercase().as_str() {
        "delivery" | "entrega" => "delivery",
        "pickup" | "retirada" | "retiro" => "pickup",
        "table" | "mesa" => "table",
        "counter" | "balcão" | "balcao" | "mostrador" => "counter",
        "manual" => "manual",
        "external" | "externo" => "external",
        _ => return None,
    })
}

fn summarize(rows: Vec<ImportRow>) -> Result<ParsedImport, ImportError> {
    let empty = ImportError::file("analytics.error.csv_empty");
    let first = rows.first().ok_or(empty)?;
    let kind = if first.product_label.is_some() {
        ImportKind::Products
    } else {
        ImportKind::Sales
    };
    if rows
        .iter()
        .any(|row| row.product_label.is_some() != (kind == ImportKind::Products))
    {
        return Err(ImportError::file("analytics.error.csv_mixed_rows"));
    }
    // 50,000 rows at the per-row caps stay far below i64::MAX.
    Ok(ParsedImport {
        kind,
        first_date: rows.iter().map(|row| row.date).min().ok_or(empty)?,
        last_date: rows.iter().map(|row| row.date).max().ok_or(empty)?,
        quantity: rows.iter().map(|row| row.quantity).sum(),
        gross_centavos: rows.iter().map(|row| row.total_centavos).sum(),
        rows,
    })
}

#[cfg(test)]
mod tests;
