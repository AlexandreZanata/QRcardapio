//! A sentence of the history is a list of nodes, so names stay as typed while every word of the
//! interface can change its language.

use crate::i18n::{Catalog, Locale};

/// One node of a history row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuditPart {
    Words(Words),
    /// A name that a person typed, or an e-mail. Never translated.
    Name(String),
    OldPrice(Price),
    NewPrice(Price),
}

/// Words of the interface in the three languages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Words {
    pub pt: String,
    pub en: String,
    pub es: String,
    pub shown: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Price {
    pub centavos: i64,
    pub display: String,
}

pub(super) fn words(locale: Locale, text: impl Fn(Locale) -> String) -> AuditPart {
    AuditPart::Words(Words {
        pt: text(Locale::PtBr),
        en: text(Locale::En),
        es: text(Locale::Es),
        shown: text(locale),
    })
}

pub(super) fn translated(locale: Locale, key: &str) -> AuditPart {
    words(locale, |l| Catalog::global().t(l, key).to_owned())
}

/// The sentence of `key` with each `{placeholder}` replaced by its nodes. The three languages keep
/// the placeholders in the same order, which a test checks.
pub(super) fn sentence(
    locale: Locale,
    key: &str,
    args: Vec<(&str, Vec<AuditPart>)>,
) -> Vec<AuditPart> {
    let [pt, en, es] =
        [Locale::PtBr, Locale::En, Locale::Es].map(|l| split_template(Catalog::global().t(l, key)));
    let mut args = args;
    let mut parts = Vec::new();
    for (i, (text, placeholder)) in pt.iter().enumerate() {
        if !text.is_empty() {
            parts.push(words(locale, |l| {
                let fragments = match l {
                    Locale::PtBr => &pt,
                    Locale::En => &en,
                    Locale::Es => &es,
                };
                fragments.get(i).map_or("", |(text, _)| *text).to_owned()
            }));
        }
        if let Some((_, value)) = args.iter_mut().find(|(name, _)| *name == *placeholder) {
            parts.append(value);
        }
    }
    parts
}

/// `"Removeu {member} da equipe"` as `[("Removeu ", "member"), (" da equipe", "")]`.
fn split_template(template: &str) -> Vec<(&str, &str)> {
    let mut fragments = Vec::new();
    let mut rest = template;
    while let Some((text, tail)) = rest.split_once('{') {
        let (name, after) = tail.split_once('}').unwrap_or((tail, ""));
        fragments.push((text, name));
        rest = after;
    }
    fragments.push((rest, ""));
    fragments
}

pub(super) fn counted(locale: Locale, key: &str, count: i64) -> Vec<AuditPart> {
    let count = words(locale, |_| count.to_string());
    sentence(locale, key, vec![("count", vec![count])])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sentence is cut at its placeholders, and piece 1 of one language takes the place of piece 1
    /// of another when the person changes the language.
    #[test]
    fn sentences_have_the_same_pieces_in_the_three_languages() {
        let source: serde_json::Value =
            serde_json::from_str(include_str!("../../../i18n/pt-BR.json")).unwrap();
        let mut checked = 0;
        for key in source.as_object().unwrap().keys() {
            if !key.starts_with("audit.entry.") {
                continue;
            }
            let shape = |locale| {
                split_template(Catalog::global().t(locale, key))
                    .into_iter()
                    .map(|(text, placeholder)| (text.is_empty(), placeholder.to_owned()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(shape(Locale::PtBr), shape(Locale::En), "{key}");
            assert_eq!(shape(Locale::PtBr), shape(Locale::Es), "{key}");
            checked += 1;
        }
        assert!(checked > 30);
    }
}
