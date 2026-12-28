//! Usage meters of the settings and menu import pages.

use chrono::NaiveDate;

use crate::domain::usage::{UsageMeter, format_mb};
use crate::i18n::{Catalog, Locale};
use crate::rendering::analytics::format_date;

pub struct StorageMeterView {
    /// `0,4 MB de 500 MB (0%)` in each language, because the decimal mark changes too.
    pub value_pt: String,
    pub value_en: String,
    pub value_es: String,
    pub value: String,
    pub progress: i64,
    pub max: i64,
    pub warning: bool,
    pub at_limit: bool,
}

impl StorageMeterView {
    pub fn new(meter: UsageMeter, locale: Locale) -> Self {
        let value = |locale| {
            let comma = locale != Locale::En;
            Catalog::global()
                .t(locale, "settings.storage_value")
                .replace("{used}", &format_mb(meter.used, comma))
                .replace("{limit}", &format_mb(meter.limit, comma))
                .replace("{percent}", &meter.percent().to_string())
        };
        Self {
            value_pt: value(Locale::PtBr),
            value_en: value(Locale::En),
            value_es: value(Locale::Es),
            value: value(locale),
            progress: meter.progress_value(),
            max: meter.limit,
            warning: meter.is_warning(),
            at_limit: meter.is_at_limit(),
        }
    }
}

pub struct OcrMeterView {
    pub value: String,
    pub value_args: String,
    pub progress: i64,
    pub max: i64,
    pub warning: bool,
    pub at_limit: bool,
    pub reset_iso: String,
    pub reset_label: String,
}

impl OcrMeterView {
    pub fn new(meter: UsageMeter, resets_on: NaiveDate, locale: Locale) -> Self {
        let (used, limit, percent) = (meter.used, meter.limit, meter.percent());
        Self {
            value: Catalog::global()
                .t(locale, "settings.ocr_value")
                .replace("{used}", &used.to_string())
                .replace("{limit}", &limit.to_string())
                .replace("{percent}", &percent.to_string()),
            value_args: serde_json::json!({ "used": used, "limit": limit, "percent": percent })
                .to_string(),
            progress: meter.progress_value(),
            max: limit,
            warning: meter.is_warning(),
            at_limit: meter.is_at_limit(),
            reset_iso: resets_on.to_string(),
            reset_label: format_date(resets_on, locale),
        }
    }
}
