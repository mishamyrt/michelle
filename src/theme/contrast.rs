use gpui::{Hsla, Rgba};

pub(crate) fn contrast_text(fill: Hsla, a: Hsla, b: Hsla) -> Hsla {
    if contrast_ratio(fill, a) >= contrast_ratio(fill, b) {
        a
    } else {
        b
    }
}

pub(crate) fn contrast_ratio(background: Hsla, foreground: Hsla) -> f32 {
    fn luminance(color: Hsla) -> f32 {
        let Rgba { r, g, b, .. } = color.into();
        let linear = |channel: f32| {
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }
    let bg = luminance(background);
    let fg = luminance(background.blend(foreground));
    (bg.max(fg) + 0.05) / (bg.min(fg) + 0.05)
}
