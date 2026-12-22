use super::super::components::{DARK_PALETTE, LIGHT_PALETTE, ThemePalette};
use std::{cell::RefCell, rc::Rc};

thread_local! {
    // All GPUI windows share a UI thread. Only rebuild on an accent change.
    static PALETTES: RefCell<[Rc<ThemePalette>; 2]> =
        RefCell::new([Rc::new(DARK_PALETTE), Rc::new(LIGHT_PALETTE)]);
}

pub(in crate::ui) fn theme() -> Rc<ThemePalette> {
    PALETTES.with_borrow(|pair| Rc::clone(&pair[githalo::theme::is_light() as usize]))
}

pub(super) fn install(seed: Option<u32>) {
    let pair = [DARK_PALETTE, LIGHT_PALETTE]
        .map(|base| Rc::new(seed.map_or(base, |color| tinted(base, color))));
    PALETTES.set(pair);
}

fn linear(rgb: u32) -> [f64; 3] {
    [16, 8, 0].map(|shift| {
        let c = ((rgb >> shift) & 255u32) as f64 / 255.;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn luminance(rgb: u32) -> f64 {
    let [r, g, b] = linear(rgb);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

pub(in crate::ui) fn contrast(a: u32, b: u32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

// OKLCH with hue stored as a unit vector. The reference tokens supply L and C.
#[derive(Clone, Copy)]
struct Oklch {
    lightness: f64,
    chroma: f64,
    hue: [f64; 2],
}

impl Oklch {
    fn from_rgb(color: u32) -> Self {
        let [r, g, b] = linear(color);
        let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
        let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
        let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
        let lightness = 0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s;
        let a = 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s;
        let b = 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s;
        let chroma = a.hypot(b);
        if chroma < 0.000001 {
            Self {
                lightness,
                chroma: 0.,
                hue: [1., 0.],
            }
        } else {
            Self {
                lightness,
                chroma,
                hue: [a / chroma, b / chroma],
            }
        }
    }

    fn channels(self, c: f64) -> [f64; 3] {
        let [a, b] = self.hue.map(|v| v * c);
        let l = (self.lightness + 0.3963377774 * a + 0.2158037573 * b).powi(3);
        let m = (self.lightness - 0.1055613458 * a - 0.0638541728 * b).powi(3);
        let s = (self.lightness - 0.0894841775 * a - 1.291485548 * b).powi(3);
        [
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
        ]
    }

    fn rgb(self) -> u32 {
        // Reduce chroma at fixed hue and lightness to fit the sRGB gamut.
        let in_gamut = |rgb: [f64; 3]| rgb.iter().all(|v| (-0.000001..=1.000001).contains(v));
        let mut rgb = self.channels(self.chroma);
        if !in_gamut(rgb) {
            let (mut lo, mut hi) = (0., self.chroma);
            for _ in 0..12 {
                let mid = (lo + hi) / 2.;
                if in_gamut(self.channels(mid)) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            rgb = self.channels(lo);
        }
        rgb.into_iter().fold(0, |packed, v| {
            let v = if v <= 0.0031308 {
                12.92 * v
            } else {
                1.055 * v.powf(1. / 2.4) - 0.055
            };
            (packed << 8) | (v.clamp(0., 1.) * 255.).round() as u32
        })
    }

    fn readable(mut self, surfaces: &[u32], ratio: f64) -> u32 {
        let mut rgb = self.rgb();
        let step = if luminance(surfaces[0]) < 0.18 {
            0.005
        } else {
            -0.005
        };
        while surfaces.iter().any(|&bg| contrast(rgb, bg) < ratio) {
            let next = (self.lightness + step).clamp(0., 1.);
            if next == self.lightness {
                break;
            }
            self.lightness = next;
            rgb = self.rgb();
        }
        rgb
    }
}

fn tinted(mut p: ThemePalette, seed: u32) -> ThemePalette {
    let seed = Oklch::from_rgb(seed);
    // Keep neutral choices neutral and cap vivid colors at GitHalo's chroma.
    let strength = (seed.chroma / 0.10).min(1.);
    let tone = |original| {
        let base = Oklch::from_rgb(original);
        Oklch {
            hue: seed.hue,
            chroma: base.chroma * strength,
            ..base
        }
    };
    p.active = tone(p.active).rgb();
    p.active_border = tone(p.active_border).rgb();
    p.brand_bg = tone(p.brand_bg).rgb();
    p.brand_border = tone(p.brand_border).rgb();
    p.badge_repos_active_bg = tone(p.badge_repos_active_bg).rgb();
    p.selected_button_hover = tone(p.selected_button_hover).rgb();
    p.selected_button_pressed = tone(p.selected_button_pressed).rgb();
    let surfaces = [
        p.panel,
        p.sidebar_bg,
        p.card,
        p.popup,
        p.active,
        p.brand_bg,
        p.hover,
    ];
    p.brand = tone(p.brand).readable(&surfaces, 3.);
    p.brand_text = tone(p.brand_text).readable(&surfaces, 4.5);
    p.selected_button_text = tone(p.selected_button_text).readable(
        &[p.active, p.selected_button_hover, p.selected_button_pressed],
        4.5,
    );
    p.primary_text = tone(p.primary_text).rgb();
    p.primary_bg = tone(p.primary_bg).readable(&[p.primary_text], 4.5);
    p.primary_hover = tone(p.primary_hover).readable(&[p.primary_text], 4.5);
    p.primary_pressed = tone(p.primary_pressed).readable(&[p.primary_text], 4.5);
    p.primary_border = tone(p.primary_border).rgb();
    p.check_checked_bg = tone(p.check_checked_bg).readable(&[p.check_checked_fg], 4.5);
    p.check_checked_border = tone(p.check_checked_border).readable(&[p.panel], 3.);
    p.graph_colors[0] = tone(p.graph_colors[0]).readable(&[p.panel, p.active], 3.);
    p.md_code_inline_fg = tone(p.md_code_inline_fg).readable(&[p.md_code_inline_bg], 4.5);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_preserves_srgb_and_neutral_hues() {
        for color in [
            0x000000, 0xffffff, 0x808080, 0x0078d4, 0x5ed6be, 0xff0000, 0x00ff00, 0x0000ff,
        ] {
            assert_eq!(Oklch::from_rgb(color).rgb(), color);
        }
        for seed in [0, 0x777777, 0xffffff] {
            let p = tinted(DARK_PALETTE, seed);
            for rgb in [p.brand, p.active, p.primary_bg, p.brand_text] {
                assert_eq!(rgb & 0xffff, rgb >> 8);
            }
        }
        let blue = tinted(DARK_PALETTE, 0x0078d4);
        assert!(blue.brand & 255 > (blue.brand >> 8) & 255);
        assert_ne!(blue.brand, DARK_PALETTE.brand);
    }

    #[test]
    fn accent_tokens_keep_contrast_and_semantic_colors() {
        for base in [DARK_PALETTE, LIGHT_PALETTE] {
            for color in (0..=0xffffff).step_by(65537).chain([
                0x0078d4, 0xff0000, 0xffff00, 0xff00ff, 0x00ff00, 0x0000ff, 0xffffff,
            ]) {
                let p = tinted(base, color);
                for bg in [
                    p.active,
                    p.panel,
                    p.card,
                    p.popup,
                    p.hover,
                    p.brand_bg,
                    p.sidebar_bg,
                ] {
                    assert!(contrast(p.brand_text, bg) >= 4.5);
                    assert!(contrast(p.brand, bg) >= 3.);
                }
                for bg in [p.primary_bg, p.primary_hover, p.primary_pressed] {
                    assert!(contrast(p.primary_text, bg) >= 4.5);
                }
                for bg in [p.active, p.selected_button_hover, p.selected_button_pressed] {
                    assert!(contrast(p.selected_button_text, bg) >= 4.5);
                }
                assert!(contrast(p.check_checked_bg, p.check_checked_fg) >= 4.5);
                assert!(contrast(p.md_code_inline_bg, p.md_code_inline_fg) >= 4.5);
                assert_eq!(
                    (p.panel, p.card, p.text, p.link),
                    (base.panel, base.card, base.text, base.link)
                );
                assert_eq!(
                    (p.error, p.warning, p.success),
                    (base.error, base.warning, base.success)
                );
                assert_eq!(p.diff_added_bg, base.diff_added_bg);
                assert_eq!(p.diff_removed_bg, base.diff_removed_bg);
                assert_eq!(p.diff_modified_bg, base.diff_modified_bg);
                assert_eq!(p.avatar_palette, base.avatar_palette);
            }
        }
    }
}
