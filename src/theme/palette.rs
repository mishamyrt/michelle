use gpui::Hsla;
use serde::Deserialize;

use super::{SelectionColors, TerminalPalette, Theme, contrast_ratio, contrast_text};

/// Ghostty's six base colors and ANSI indices 0 through 15.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub(super) struct Palette {
    background: Hsla,
    foreground: Hsla,
    cursor_color: Hsla,
    cursor_text: Hsla,
    selection_background: Hsla,
    selection_foreground: Hsla,
    ansi: [Hsla; 16],
}

impl Palette {
    pub(super) fn resolve(&self, is_dark: bool) -> anyhow::Result<Theme> {
        let Self {
            background,
            foreground,
            cursor_color,
            cursor_text,
            selection_background,
            selection_foreground,
            ansi,
        } = *self;
        anyhow::ensure!(
            [
                background,
                foreground,
                cursor_color,
                cursor_text,
                selection_background,
                selection_foreground
            ]
            .iter()
            .chain(&ansi)
            .all(|color| color.a == 1.0),
            "palette colors must be opaque"
        );

        let (dark, light) = if is_dark {
            (background, foreground)
        } else {
            (foreground, background)
        };
        let shade = |amount| background.blend(foreground.opacity(amount));
        let background_inset = if is_dark {
            background.blend(with_lightness(dark, dark.l * 0.6).opacity(0.7))
        } else {
            shade(0.07)
        };
        let palette_offset = if is_dark { 8 } else { 0 };
        let ui_palette: [Hsla; 8] = std::array::from_fn(|slot| ansi[palette_offset + slot]);
        let [_, danger, success, warning, info, ..] = ui_palette;

        let fill_subtle = foreground.opacity(if is_dark { 0.02 } else { 0.01 });
        let code_background = background.blend(fill_subtle);
        let readable = |base: Hsla| {
            (0..8)
                .map(|step| base.blend(foreground.opacity(step as f32 / 8.0)))
                .find(|color| {
                    contrast_ratio(background, *color) >= 4.5
                        && contrast_ratio(code_background, *color) >= 4.5
                })
                .unwrap_or(foreground)
        };

        let shadow = with_lightness(dark, dark.l * 0.35);
        let highlight = with_lightness(light, 1.0 - (1.0 - light.l) * 0.35);

        let background_raised = shade(if is_dark { 0.035 } else { 0.03 });
        let selection_neutral = foreground.opacity(if is_dark { 0.14 } else { 0.09 });
        let icon_surfaces = [
            background,
            background.blend(selection_neutral),
            background_raised,
            background_raised.blend(selection_neutral),
        ];
        let sidebar_palette = Theme::SIDEBAR_SWATCHES.map(|(_, light, dark)| {
            super::oklch::for_sidebar_icon(ansi[if is_dark { dark } else { light }], &icon_surfaces)
        });

        Ok(Theme {
            is_dark,
            background,
            background_raised,
            background_raised_strong: if is_dark { shade(0.05) } else { shade(0.03) },
            background_inset,
            material_tint: background.opacity(if is_dark { 0.96 } else { 0.9 }),
            fill_subtle,
            fill_soft: foreground.opacity(if is_dark { 0.04 } else { 0.03 }),
            fill_medium: foreground.opacity(0.07),
            fill_strong: foreground.opacity(if is_dark { 0.10 } else { 0.07 }),
            overlay: foreground.opacity(0.05),
            overlay_strong: foreground.opacity(0.10),
            border: foreground.opacity(if is_dark { 0.12 } else { 0.10 }),
            border_strong: foreground.opacity(0.20),
            separator: foreground.opacity(0.14),
            control_fill: if is_dark {
                foreground.opacity(0.06)
            } else {
                background.opacity(0.70)
            },
            control_border: foreground.opacity(0.15),
            text: foreground,
            text_secondary: shade(0.76),
            text_tertiary: shade(0.61),
            text_faint: shade(0.43),
            accent: cursor_color,
            menu_selection: SelectionColors {
                background: super::oklch::for_white_text(cursor_color),
                foreground: gpui::white(),
            },
            selection: SelectionColors {
                background: selection_background,
                foreground: selection_foreground,
            },
            selection_neutral,
            syntax_string: readable(success),
            syntax_number: readable(warning),
            inverse: foreground,
            on_inverse: background,
            info,
            warning,
            success,
            danger,
            danger_soft: danger.opacity(0.12),
            shadow,
            highlight,
            on_accent: contrast_text(cursor_color, shadow, highlight),
            on_danger: contrast_text(danger, shadow, highlight),
            ui_palette,
            sidebar_palette,
            terminal_palette: TerminalPalette {
                foreground,
                cursor: cursor_color,
                cursor_text,
                ansi: ansi.map(super::terminal::hsla_to_rgb),
            },
        })
    }
}

fn with_lightness(color: Hsla, lightness: f32) -> Hsla {
    Hsla {
        l: lightness,
        ..color
    }
}
