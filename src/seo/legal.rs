use crate::i18n::Locale;

#[path = "legal_en.rs"]
mod legal_en;
#[path = "legal_es.rs"]
mod legal_es;
#[path = "legal_pt.rs"]
mod legal_pt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegalPageId {
    Terms,
    Privacy,
}

impl LegalPageId {
    pub const ALL: [LegalPageId; 2] = [Self::Terms, Self::Privacy];

    pub const fn full_path(self, locale: Locale) -> &'static str {
        match (self, locale) {
            (Self::Terms, Locale::PtBr) => "/termos",
            (Self::Terms, Locale::En) => "/en/terms",
            (Self::Terms, Locale::Es) => "/es/terminos",
            (Self::Privacy, Locale::PtBr) => "/privacidade",
            (Self::Privacy, Locale::En) => "/en/privacy",
            (Self::Privacy, Locale::Es) => "/es/privacidad",
        }
    }

    pub fn content(self, locale: Locale) -> &'static LegalContent {
        match locale {
            Locale::PtBr => legal_pt::get(self),
            Locale::En => legal_en::get(self),
            Locale::Es => legal_es::get(self),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LegalSection {
    pub heading: &'static str,
    pub paragraphs: &'static [&'static str],
    pub bullets: &'static [&'static str],
}

#[derive(Debug, Clone, Copy)]
pub struct LegalContent {
    pub id: LegalPageId,
    pub title: &'static str,
    pub meta_title: &'static str,
    pub meta_description: &'static str,
    pub updated_label: &'static str,
    pub intro: &'static str,
    pub sections: &'static [LegalSection],
}
