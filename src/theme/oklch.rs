//! Perceptual shades computed once when resolving an opaque theme palette.
use super::contrast_ratio;
use gpui::{Hsla, Rgba};
use palette::{FromColor, IsWithinBounds, Oklch, Srgb, convert::FromColorUnclamped};

pub(super) fn from_srgb(color: impl Into<Rgba>) -> Oklch {
    let Rgba { r, g, b, .. } = color.into();
    Oklch::from_color(Srgb::new(r, g, b))
}

/// Keep the hue. Only reduce chroma when the shade falls outside sRGB.
fn shade(base: Oklch, lightness: f32) -> Hsla {
    let rgb = |chroma| Srgb::from_color_unclamped(Oklch::new(lightness, chroma, base.hue));
    let mut color = rgb(base.chroma);
    if !color.is_within_bounds() {
        let (mut low, mut high) = (0.0, base.chroma);
        for _ in 0..10 {
            let mid = (low + high) / 2.0;
            if rgb(mid).is_within_bounds() {
                low = mid;
            } else {
                high = mid;
            }
        }
        color = rgb(low);
    }
    // Test contrast on the actual 8-bit shade, including channel rounding.
    let (r, g, b) = color.into_format::<u8>().into_components();
    gpui::rgb(u32::from_be_bytes([0, r, g, b])).into()
}

/// Find the lightest shade no brighter than the accent that supports white text.
pub(super) fn for_white_text(accent: Hsla) -> Hsla {
    with_contrast(accent, &[gpui::white()], 4.5)
}

pub(super) fn for_sidebar_icon(color: Hsla, surfaces: &[Hsla]) -> Hsla {
    with_contrast(color, surfaces, 3.0)
}

/// Move L toward the endpoint with the best worst-case contrast, stopping
/// at the closest readable shade. Already legible palette entries stay exact.
fn with_contrast(color: Hsla, surfaces: &[Hsla], minimum: f32) -> Hsla {
    let contrast = |candidate| {
        surfaces
            .iter()
            .map(|&surface| contrast_ratio(surface, candidate))
            .fold(f32::INFINITY, f32::min)
    };
    if contrast(color) >= minimum {
        return color;
    }
    let base = from_srgb(color);
    let mut best = if contrast(gpui::black()) >= contrast(gpui::white()) {
        gpui::black()
    } else {
        gpui::white()
    };
    let (mut failing, mut passing) = (base.l, best.l);
    for _ in 0..12 {
        let mid = (failing + passing) / 2.0;
        let candidate = shade(base, mid);
        if contrast(candidate) >= minimum {
            best = candidate;
            passing = mid;
        } else {
            failing = mid;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_icons_adjust_lightness_only_when_needed() {
        for (background, low_contrast, legible) in [
            (gpui::white(), 0xC6DFF6, 0x26456A),
            (gpui::black(), 0x26456A, 0xC6DFF6),
        ] {
            let original = gpui::rgb(low_contrast).into();
            let adjusted = for_sidebar_icon(original, &[background]);
            let ratio = contrast_ratio(background, adjusted);
            assert!((3.0..3.1).contains(&ratio), "{ratio}");
            let before = from_srgb(original);
            let after = from_srgb(adjusted);
            assert!((before.hue - after.hue).into_degrees().abs() < 2.0);
            assert!((before.chroma - after.chroma).abs() < 0.003);
            let readable = gpui::rgb(legible).into();
            assert_eq!(for_sidebar_icon(readable, &[background]), readable);
        }
    }

    #[test]
    fn keeps_readable_accents_and_darkens_bright_ones_without_shifting_hue() {
        let dark = gpui::rgb(0x2563EB).into();
        assert_eq!(for_white_text(dark), dark);
        for hex in [0x2F81F7, 0x0088FF, 0xFF0000, 0xFFFF00, 0x00FF00, 0xFFFFFF] {
            let accent = gpui::rgb(hex).into();
            let fill = for_white_text(accent);
            let contrast = contrast_ratio(fill, gpui::white());
            assert!((4.5..4.6).contains(&contrast), "{hex:06x}: {contrast}");
            let before = from_srgb(accent);
            let after = from_srgb(fill);
            assert!(after.l < before.l);
            if before.chroma > 0.001 {
                assert!((before.hue - after.hue).into_degrees().abs() < 1.0);
            } else {
                assert!(after.chroma < 0.001);
            }
        }
    }
}
