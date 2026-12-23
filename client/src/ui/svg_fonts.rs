use std::sync::Arc;

use gpui::{Font, FontId, FontStyle, FontWeight, GenericFontFamily, PlatformTextSystem};
use resvg::usvg::{self, FontData, FontFamily, FontKey, FontResolver};

/// Share GPUI's platform font cache with the SVG parser, including fallback faces.
#[derive(Clone)]
pub(crate) struct SvgFonts {
    pub platform: Arc<dyn PlatformTextSystem>,
    pub text: Arc<gpui::TextSystem>,
}

impl gpui::Global for SvgFonts {}

impl FontResolver for SvgFonts {
    fn select_font(&self, font: &usvg::Font) -> Option<FontKey> {
        let mut descriptor = Font {
            weight: FontWeight(font.weight().into()),
            style: match font.style() {
                usvg::FontStyle::Normal => FontStyle::Normal,
                usvg::FontStyle::Italic => FontStyle::Italic,
                usvg::FontStyle::Oblique => FontStyle::Oblique,
            },
            ..Default::default()
        };
        let generic = |family| self.platform.generic_font_family(family);
        font.families()
            .iter()
            .chain([&FontFamily::SansSerif])
            .find_map(|family| {
                descriptor.family = match family {
                    FontFamily::Named(name) => name.clone().into(),
                    FontFamily::Serif => generic(GenericFontFamily::Serif)?,
                    FontFamily::SansSerif => generic(GenericFontFamily::SansSerif)?,
                    FontFamily::Monospace => generic(GenericFontFamily::Monospace)?,
                    FontFamily::Cursive => generic(GenericFontFamily::Cursive)?,
                    FontFamily::Fantasy => generic(GenericFontFamily::Fantasy)?,
                };
                self.platform
                    .font_id(&descriptor)
                    .ok()
                    .map(|id| FontKey(id.0 as u64))
            })
    }

    fn select_fallback(&self, ch: char, _: &usvg::Font, used: &[FontKey]) -> Option<FontKey> {
        let ids: Vec<_> = used.iter().map(|key| FontId(key.0 as usize)).collect();
        let id = self.platform.fallback_font(*ids.first()?, ch, &ids)?;
        Some(FontKey(id.0 as u64))
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        let face = self.platform.font_data(FontId(key.0 as usize))?;
        Some(FontData {
            data: face.data,
            index: face.index,
        })
    }
}
