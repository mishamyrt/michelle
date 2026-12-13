use super::TerminalPalette;
use gpui::Hsla;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionColors {
    pub background: Hsla,
    pub foreground: Hsla,
}

/// Application colors resolved from the theme palette.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub is_dark: bool,
    pub background: Hsla,
    pub background_raised: Hsla,
    pub background_raised_strong: Hsla,
    pub background_inset: Hsla,
    pub material_tint: Hsla,

    pub fill_subtle: Hsla,
    pub fill_soft: Hsla,
    pub fill_medium: Hsla,
    pub fill_strong: Hsla,
    pub overlay: Hsla,
    pub overlay_strong: Hsla,

    pub border: Hsla,
    pub border_strong: Hsla,
    pub separator: Hsla,

    pub control_fill: Hsla,
    pub control_border: Hsla,

    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_faint: Hsla,

    /// Application accent from the theme's `cursor-color`.
    pub accent: Hsla,

    /// White labels on an accent-derived background for highlighted rows.
    pub menu_selection: SelectionColors,
    pub selection: SelectionColors,
    pub selection_neutral: Hsla,
    /// Syntax colors adjusted for contrast without changing the terminal palette.
    pub(crate) syntax_string: Hsla,
    pub(crate) syntax_number: Hsla,

    /// High-contrast fill with a matching foreground.
    pub inverse: Hsla,
    pub on_inverse: Hsla,

    pub info: Hsla,
    pub warning: Hsla,
    pub success: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub(crate) shadow: Hsla,
    pub(crate) highlight: Hsla,
    pub(crate) on_accent: Hsla,
    pub(crate) on_danger: Hsla,
    pub(super) ui_palette: [Hsla; 8],
    pub(super) sidebar_palette: [Hsla; 8],
    pub(crate) terminal_palette: TerminalPalette,
}

impl Theme {
    /// ANSI slots 0–7 in the standard row for light themes and the bright row for dark themes.
    pub(crate) fn palette_color(&self, slot: usize) -> Hsla {
        self.ui_palette[slot]
    }

    /// Palette order and ANSI sources (light, dark). Keep saved names stable.
    pub(crate) const SIDEBAR_SWATCHES: [(&'static str, usize, usize); 8] = [
        ("gray", 7, 8),
        ("blue", 4, 12),
        ("violet", 5, 13),
        ("pink", 9, 9),
        ("red", 1, 1),
        ("orange", 3, 11),
        ("green", 2, 10),
        ("teal", 6, 14),
    ];

    pub(crate) fn sidebar_icon_color(&self, name: &str) -> Hsla {
        let index = Self::SIDEBAR_SWATCHES
            .iter()
            .position(|&(key, _, _)| key == name)
            .unwrap_or(0);
        self.sidebar_palette[index]
    }

    pub fn light() -> Self {
        super::builtin().light
    }

    pub fn dark() -> Self {
        super::builtin().dark
    }
}
