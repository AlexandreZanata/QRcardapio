use askama::Template;

use super::PageMeta;
use crate::i18n::{Catalog, Locale};
use crate::seo::guides::{GuideContent, GuideId, all_guides};
use crate::seo::legal::LegalContent;
use crate::seo::routes::RouteCluster;
use crate::seo::segments::{SegmentContent, SegmentId, all_segments};
use crate::seo::tools::{ToolContent, ToolId, all_tools};

mod segment_page;
pub use segment_page::SegmentPageTemplate;
use segment_page::SegmentVisual;

#[derive(Debug, Clone)]
pub struct SegmentCardView {
    pub name: &'static str,
    pub short_desc: &'static str,
    pub href: &'static str,
    pub sticker: &'static str,
    pub art: &'static str,
}

impl SegmentCardView {
    pub fn new(segment: &SegmentContent, locale: Locale) -> Self {
        let visual = SegmentVisual::for_id(segment.id);
        Self {
            name: segment.name,
            short_desc: segment.short_desc,
            href: segment.id.full_path(locale),
            sticker: visual.sticker,
            art: visual.art,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolCardView {
    pub name: &'static str,
    pub short_desc: &'static str,
    pub href: &'static str,
    pub art: &'static str,
}

impl ToolCardView {
    pub fn new(tool: &ToolContent, locale: Locale) -> Self {
        Self {
            name: tool.name,
            short_desc: tool.short_desc,
            href: tool.id.full_path(locale),
            art: tool.id.art(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GuideCardView {
    pub title: &'static str,
    pub short_desc: &'static str,
    pub read_minutes: u8,
    pub href: &'static str,
    pub art: &'static str,
}

impl GuideCardView {
    pub fn new(guide: &GuideContent, locale: Locale) -> Self {
        Self {
            title: guide.title,
            short_desc: guide.short_desc,
            read_minutes: guide.read_minutes,
            href: guide.id.full_path(locale),
            art: guide.id.art(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SeoNavContext {
    pub is_logged_in: bool,
    pub home_url: &'static str,
    pub solutions_url: &'static str,
    pub tools_url: &'static str,
    pub guides_url: &'static str,
    pub terms_url: &'static str,
    pub privacy_url: &'static str,
    pub alt_pt_url: &'static str,
    pub alt_en_url: &'static str,
    pub alt_es_url: &'static str,
    pub home_pt_url: &'static str,
    pub home_en_url: &'static str,
    pub home_es_url: &'static str,
    pub segments: Vec<SegmentCardView>,
    pub tools: Vec<ToolCardView>,
    pub guides: Vec<GuideCardView>,
}

impl SeoNavContext {
    pub fn build(locale: Locale, cluster: RouteCluster, is_logged_in: bool) -> Self {
        let (alt_pt_url, alt_en_url, alt_es_url) = cluster.paths();
        Self {
            is_logged_in,
            home_url: RouteCluster::Home.path_for(locale),
            solutions_url: RouteCluster::SolutionsHub.path_for(locale),
            tools_url: RouteCluster::ToolsHub.path_for(locale),
            guides_url: RouteCluster::GuidesHub.path_for(locale),
            terms_url: RouteCluster::Legal(crate::seo::legal::LegalPageId::Terms).path_for(locale),
            privacy_url: RouteCluster::Legal(crate::seo::legal::LegalPageId::Privacy)
                .path_for(locale),
            alt_pt_url,
            alt_en_url,
            alt_es_url,
            home_pt_url: RouteCluster::Home.path_for(Locale::PtBr),
            home_en_url: RouteCluster::Home.path_for(Locale::En),
            home_es_url: RouteCluster::Home.path_for(Locale::Es),
            segments: segment_cards(locale),
            tools: tool_cards(locale),
            guides: guide_cards(locale),
        }
    }
}

pub fn segment_cards(locale: Locale) -> Vec<SegmentCardView> {
    all_segments(locale)
        .into_iter()
        .map(|segment| SegmentCardView::new(segment, locale))
        .collect()
}

pub fn tool_cards(locale: Locale) -> Vec<ToolCardView> {
    all_tools(locale)
        .into_iter()
        .map(|tool| ToolCardView::new(tool, locale))
        .collect()
}

pub fn guide_cards(locale: Locale) -> Vec<GuideCardView> {
    all_guides(locale)
        .into_iter()
        .map(|guide| GuideCardView::new(guide, locale))
        .collect()
}

#[derive(Template)]
#[template(path = "seo/segments_hub.html")]
pub struct SegmentsHubTemplate {
    pub page: PageMeta,
    pub nav: SeoNavContext,
}

#[derive(Template)]
#[template(path = "seo/tools_hub.html")]
pub struct ToolsHubTemplate {
    pub page: PageMeta,
    pub nav: SeoNavContext,
}

#[derive(Template)]
#[template(path = "seo/tool.html")]
pub struct ToolPageTemplate {
    pub page: PageMeta,
    pub nav: SeoNavContext,
    pub tool: &'static ToolContent,
    pub form_action: &'static str,
    pub qr_target_url: String,
    pub qr_preview_src: String,
    pub qr_svg_download: String,
    pub qr_png_download: String,
    pub placard_name: String,
    pub placard_cta: String,
    pub other_tools: Vec<ToolCardView>,
}

#[derive(Template)]
#[template(path = "seo/guides_hub.html")]
pub struct GuidesHubTemplate {
    pub page: PageMeta,
    pub nav: SeoNavContext,
}

#[derive(Template)]
#[template(path = "seo/guide.html")]
pub struct GuidePageTemplate {
    pub page: PageMeta,
    pub nav: SeoNavContext,
    pub guide: &'static GuideContent,
    pub related_segment: SegmentCardView,
    pub related_tool: ToolCardView,
    pub other_guides: Vec<GuideCardView>,
}

#[derive(Template)]
#[template(path = "seo/legal.html")]
pub struct LegalPageTemplate {
    pub page: PageMeta,
    pub nav: SeoNavContext,
    pub doc: &'static LegalContent,
}

pub fn related_segment_cards(locale: Locale, ids: &[SegmentId]) -> Vec<SegmentCardView> {
    ids.iter()
        .map(|id| SegmentCardView::new(id.content(locale), locale))
        .collect()
}

pub fn other_tool_cards(locale: Locale, current: ToolId) -> Vec<ToolCardView> {
    ToolId::ALL
        .into_iter()
        .filter(|id| *id != current)
        .map(|id| ToolCardView::new(id.content(locale), locale))
        .collect()
}

pub fn other_guide_cards(locale: Locale, current: GuideId) -> Vec<GuideCardView> {
    GuideId::ALL
        .into_iter()
        .filter(|id| *id != current)
        .map(|id| GuideCardView::new(id.content(locale), locale))
        .collect()
}

pub fn tool_default_cta(catalog: &Catalog, locale: Locale) -> &str {
    catalog.t(locale, "print.scan_cta")
}
