//! Counter sale form. Cart lines arrive as repeated fields, which the `Form` extractor of Axum
//! cannot collect into lists. Amounts are typed in reais and discounts in reais or percent.

use crate::application::pos::sales::SaleLineInput;
use crate::domain::commerce::order::{OrderAddonSelection, OrderHalfSelection, OrderItemSelection};
use crate::domain::commerce::pricing::MAX_LINE_QUANTITY;
use crate::domain::pos::DiscountInput;
use crate::domain::pos::amounts::{parse_optional_amount, parse_percent};
use crate::domain::pos::tenders::{TenderInput, TenderMethod};
use crate::error::{AppError, AppResult};

/// Same limit as the public checkout.
const MAX_LINES: usize = 50;

pub(super) struct SaleForm(Vec<(String, String)>);

/// One line of the form. A browser sends the fields in document order and leaves unchecked
/// add-ons out, so everything after a product belongs to it until the next product.
#[derive(Default)]
struct Row<'a> {
    product: &'a str,
    half: &'a str,
    quantity: &'a str,
    addons: Vec<&'a str>,
    discount_kind: &'a str,
    discount_value: &'a str,
}

impl Row<'_> {
    fn to_line(&self) -> AppResult<SaleLineInput> {
        let quantity = self
            .quantity
            .parse()
            .ok()
            .filter(|quantity| (1..=MAX_LINE_QUANTITY).contains(quantity))
            .ok_or(AppError::Validation("pos.error.invalid_quantity"))?;
        let (product_id, variation_id) = match self.product.split_once(':') {
            Some((product_id, variation_id)) => (product_id, Some(variation_id.to_owned())),
            None => (self.product, None),
        };
        let half = if self.half.is_empty() {
            None
        } else {
            let (half_product_id, half_variation_id) = match self.half.split_once(':') {
                Some((pid, vid)) if !vid.is_empty() => (pid, Some(vid.to_owned())),
                Some((pid, _)) => (pid, None),
                None => (self.half, None),
            };
            Some(OrderHalfSelection {
                product_id: half_product_id.to_owned(),
                variation_id: half_variation_id,
            })
        };
        Ok(SaleLineInput {
            selection: OrderItemSelection {
                product_id: product_id.to_owned(),
                variation_id,
                quantity,
                addons: self
                    .addons
                    .iter()
                    .map(|option_id| OrderAddonSelection {
                        option_id: (*option_id).to_owned(),
                        quantity: 1,
                    })
                    .collect(),
                half,
            },
            discount: discount(self.discount_kind, self.discount_value)?,
        })
    }
}

impl SaleForm {
    pub(super) const fn new(fields: Vec<(String, String)>) -> Self {
        Self(fields)
    }

    /// First value of a field, or an empty string when the browser did not send it.
    pub(super) fn value(&self, name: &'static str) -> &str {
        self.values(name).next().unwrap_or_default()
    }

    /// `None` for a field left blank.
    pub(super) fn filled(&self, name: &'static str) -> Option<&str> {
        Some(self.value(name)).filter(|value| !value.trim().is_empty())
    }

    fn values(&self, name: &'static str) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(move |(field, _)| field == name)
            .map(|(_, value)| value.as_str())
    }

    /// Rows with a product. A row without one is an unused line of the form.
    pub(super) fn lines(&self) -> AppResult<Vec<SaleLineInput>> {
        let mut rows: Vec<Row<'_>> = Vec::new();
        for (name, value) in &self.0 {
            if matches!(name.as_str(), "half" | "half_variation_id") {
                return Err(AppError::Validation("commerce.invalid_checkout"));
            }
            let value = value.trim();
            if name == "product_id" {
                rows.push(Row {
                    product: value,
                    ..Row::default()
                });
                continue;
            }
            let Some(row) = rows.last_mut() else {
                continue;
            };
            match name.as_str() {
                "half_product_id" => row.half = value,
                "quantity" => row.quantity = value,
                "addon" => row.addons.push(value),
                "line_discount_kind" => row.discount_kind = value,
                "line_discount_value" => row.discount_value = value,
                _ => {}
            }
        }
        if rows.len() > MAX_LINES {
            return Err(AppError::Validation("pos.error.too_many_lines"));
        }
        rows.iter()
            .filter(|row| !row.product.is_empty())
            .map(Row::to_line)
            .collect()
    }

    pub(super) fn order_discount(&self) -> AppResult<DiscountInput> {
        discount(
            self.value("order_discount_kind"),
            self.value("order_discount_value"),
        )
    }

    pub(super) fn tenders(&self) -> AppResult<Vec<TenderInput>> {
        let mut tenders = Vec::new();
        for (method, field) in [
            (TenderMethod::Cash, "cash_amount"),
            (TenderMethod::Pix, "pix_amount"),
            (TenderMethod::Card, "card_amount"),
        ] {
            let amount_centavos =
                parse_optional_amount(self.value(field)).map_err(AppError::Validation)?;
            if amount_centavos == 0 {
                continue;
            }
            let tendered_centavos = match method {
                TenderMethod::Cash => self
                    .filled("cash_tendered")
                    .map(parse_optional_amount)
                    .transpose()
                    .map_err(AppError::Validation)?,
                TenderMethod::Pix | TenderMethod::Card => None,
            };
            tenders.push(TenderInput {
                method,
                amount_centavos,
                tendered_centavos,
            });
        }
        Ok(tenders)
    }

    pub(super) fn complete_now(&self) -> bool {
        self.value("complete_now") != "0"
    }
}

/// A blank value counts as no discount.
fn discount(kind: &str, raw: &str) -> AppResult<DiscountInput> {
    let invalid = AppError::Validation("pos.error.invalid_discount");
    let discount = match kind.trim() {
        "fixed" => {
            parse_optional_amount(raw).and_then(|value| DiscountInput::parse("fixed", value))
        }
        "percent" if raw.trim().is_empty() => Ok(DiscountInput::None),
        "percent" => match parse_percent(raw) {
            Some(bps) => DiscountInput::parse("bps", bps),
            None => return Err(invalid),
        },
        "" | "none" => Ok(DiscountInput::None),
        _ => return Err(invalid),
    };
    discount.map_err(|_| invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(fields: &[(&str, &str)]) -> SaleForm {
        SaleForm::new(
            fields
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        )
    }

    fn key<T>(result: AppResult<T>) -> &'static str {
        result.err().map(|error| error.i18n_key()).unwrap_or("ok")
    }

    #[test]
    fn repeated_fields_pair_by_row_and_blank_rows_are_skipped() {
        let lines = form(&[
            ("product_id", "coffee"),
            ("quantity", "2"),
            ("line_discount_kind", "none"),
            ("line_discount_value", "0"),
            ("product_id", ""),
            ("quantity", "1"),
            ("line_discount_kind", "none"),
            ("line_discount_value", "0"),
            ("product_id", "acai:large"),
            ("quantity", "1"),
            ("line_discount_kind", "fixed"),
            ("line_discount_value", "1,50"),
        ])
        .lines()
        .unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].selection.product_id, "coffee");
        assert_eq!(lines[0].selection.quantity, 2);
        assert_eq!(lines[1].selection.product_id, "acai");
        assert_eq!(lines[1].selection.variation_id.as_deref(), Some("large"));
        assert_eq!(lines[1].discount, DiscountInput::FixedCentavos(150));
    }

    #[test]
    fn add_ons_belong_to_the_product_before_them() {
        let lines = form(&[
            ("product_id", "coffee"),
            ("quantity", "1"),
            ("product_id", "acai:large"),
            ("quantity", "2"),
            ("addon", "granola"),
            ("addon", "honey"),
            ("line_discount_kind", "percent"),
            ("line_discount_value", "12,5"),
        ])
        .lines()
        .unwrap();
        assert!(lines[0].selection.addons.is_empty());
        let chosen: Vec<_> = lines[1]
            .selection
            .addons
            .iter()
            .map(|addon| (addon.option_id.as_str(), addon.quantity))
            .collect();
        assert_eq!(chosen, [("granola", 1), ("honey", 1)]);
        assert_eq!(lines[1].discount, DiscountInput::BasisPoints(1_250));
    }

    #[test]
    fn invalid_numbers_are_refused_instead_of_becoming_zero() {
        for quantity in ["", "0", "-1", "100", "1.5", "x"] {
            let result = form(&[("product_id", "coffee"), ("quantity", quantity)]).lines();
            assert_eq!(key(result), "pos.error.invalid_quantity", "{quantity}");
        }
        for amount in ["-1", "10,505", "1.050", "x"] {
            for field in ["cash_amount", "pix_amount", "card_amount"] {
                let result = form(&[(field, amount)]).tenders();
                assert_eq!(key(result), "pos.error.invalid_amount", "{field} {amount}");
            }
            let result = form(&[("cash_amount", "10"), ("cash_tendered", amount)]).tenders();
            assert_eq!(key(result), "pos.error.invalid_amount", "{amount}");
        }
        for (kind, value) in [
            ("percent", "x"),
            ("percent", "100,01"),
            ("fixed", "-1"),
            ("bps", "1"),
        ] {
            let discount = form(&[
                ("order_discount_kind", kind),
                ("order_discount_value", value),
            ]);
            assert_eq!(
                key(discount.order_discount()),
                "pos.error.invalid_discount",
                "{kind} {value}"
            );
        }
        let rows = vec![("product_id".to_owned(), String::new()); MAX_LINES + 1];
        assert_eq!(key(SaleForm::new(rows).lines()), "pos.error.too_many_lines");
    }

    #[test]
    fn only_cash_carries_a_tendered_amount() {
        let tenders = form(&[
            ("cash_amount", "10"),
            ("cash_tendered", "R$ 20,00"),
            ("pix_amount", "9,90"),
            ("card_amount", ""),
        ])
        .tenders()
        .unwrap();
        assert_eq!(tenders.len(), 2);
        assert_eq!(tenders[0].amount_centavos, 1000);
        assert_eq!(tenders[1].amount_centavos, 990);
        assert_eq!(tenders[0].tendered_centavos, Some(2000));
        assert_eq!(tenders[1].tendered_centavos, None);
    }

    #[test]
    fn half_product_id_uses_colon_encoding_and_bare_fields_are_refused() {
        let lines = form(&[
            ("product_id", "p1:v1"),
            ("half_product_id", "p2:v2"),
            ("quantity", "2"),
            ("product_id", "p3"),
            ("half_product_id", ""),
            ("quantity", "1"),
        ])
        .lines()
        .unwrap();
        assert_eq!(lines.len(), 2);
        let h = lines[0].selection.half.as_ref().unwrap();
        assert_eq!(h.product_id, "p2");
        assert_eq!(h.variation_id.as_deref(), Some("v2"));
        assert!(lines[1].selection.half.is_none());

        assert_eq!(
            key(form(&[("product_id", "p1"), ("quantity", "1"), ("half", "p2")]).lines()),
            "commerce.invalid_checkout"
        );
        assert_eq!(
            key(form(&[
                ("product_id", "p1"),
                ("quantity", "1"),
                ("half_variation_id", "v2")
            ])
            .lines()),
            "commerce.invalid_checkout"
        );
    }
}
