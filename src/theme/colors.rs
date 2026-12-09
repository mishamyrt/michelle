use crate::ui::{Palette, UiColors};
use gpui::{Hsla, black, hsla, rgb, white};
use serde::Deserialize;

/// Michelle's application color roles. Built-in themes compose UI palettes;
/// user theme files retain this complete, flat schema.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    #[serde(skip)]
    pub is_dark: bool,
    pub canvas: Hsla,
    pub sidebar: Hsla,
    pub sidebar_drag_background: Hsla,
    pub sidebar_item_background: Hsla,
    pub surface: Hsla,
    pub raised: Hsla,
    pub composer: Hsla,
    pub inset: Hsla,
    /// Terminal screen surface; built-in colors follow Myrt Code Theme.
    pub terminal: Hsla,
    pub overlay: Hsla,
    pub overlay_strong: Hsla,
    pub message_bubble_background: Hsla,
    pub transcript_background: Hsla,
    pub transcript_header_background: Hsla,

    pub border: Hsla,
    pub border_strong: Hsla,
    pub sidebar_border: Hsla,

    pub toolbar_button_bg: Hsla,
    pub toolbar_button_border: Hsla,

    pub text: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_ghost: Hsla,

    /// Accent for the logo, caret and live activity.
    pub accent: Hsla,
    pub resize_handle: Hsla,
    /// Meter fills in the usage panel. Quota-meter blue by convention;
    /// warning/danger take over as a lane fills.
    pub gauge: Hsla,

    /// Text-selection wash. Painted *under* the glyphs, so it stays
    /// translucent and deliberately reads as the familiar browser blue rather
    /// than as brand color.
    pub selection: Hsla,
    /// Inline `code` foreground and its rounded wash.
    pub code_text: Hsla,
    pub code_wash: Hsla,

    /// Light fill for primary buttons (send, allow), dark glyph on top.
    pub inverse: Hsla,
    pub on_inverse: Hsla,

    pub warning: Hsla,
    pub success: Hsla,
    pub favorite: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
}

impl Theme {
    pub fn sidebar_thread_selection(&self, focused: bool) -> Hsla {
        if focused {
            Palette::light().colors.blue_deep
        } else if self.is_dark {
            white().opacity(0.16)
        } else {
            black().opacity(0.15)
        }
    }

    pub fn light() -> Self {
        let palette = Palette::light();
        Self {
            is_dark: false,
            canvas: rgb(0xF6F5F6).into(),
            sidebar: Hsla::from(rgb(0xF4F4F4)).opacity(0.85),
            sidebar_drag_background: rgb(0xFAFAFA).into(),
            sidebar_item_background: palette.fills.tertiary,
            surface: rgb(0xFFFFFF).into(),
            raised: rgb(0xFFFFFF).into(),
            composer: rgb(0xF8F8F8).into(),
            inset: rgb(0xE6E6E6).into(),
            terminal: rgb(0xFFFFFF).into(),
            overlay: palette.fills.quaternary,
            overlay_strong: palette.fills.primary,
            message_bubble_background: black().alpha(0.07),
            transcript_background: black().alpha(0.01),
            transcript_header_background: black().alpha(0.03),

            border: palette.separators.standard,
            border_strong: palette.separators.strong,
            sidebar_border: hsla(0.0, 0.0, 0.86, 1.0),

            toolbar_button_bg: hsla(0.0, 0.0, 0.97, 0.7),
            toolbar_button_border: hsla(0.0, 0.0, 0.1, 0.12),

            text: palette.labels.primary,
            text_secondary: palette.labels.secondary,
            text_tertiary: palette.labels.tertiary,
            text_ghost: palette.labels.quaternary,

            accent: palette.colors.blue,
            resize_handle: palette.colors.blue_deep,
            gauge: palette.colors.blue_deep,

            selection: hsla(211.0 / 360.0, 1.0, 0.50, 0.35),
            code_text: palette.colors.green_bright,
            code_wash: palette.fills.secondary,

            inverse: rgb(0x202227).into(),
            on_inverse: rgb(0xF8F8F9).into(),

            warning: palette.colors.orange,
            success: palette.colors.green,
            favorite: palette.colors.yellow,
            danger: hsla(359.0 / 360.0, 1.0, 0.61, 1.0),
            danger_soft: hsla(4.0 / 360.0, 0.55, 0.52, 0.10),
        }
    }

    pub fn dark() -> Self {
        let palette = Palette::dark();
        Self {
            is_dark: true,
            canvas: rgb(0x1E1E1E).into(),
            sidebar: Hsla::from(rgb(0x1E1E1E)).opacity(0.96),
            sidebar_drag_background: rgb(0x1E1E1E).into(),
            sidebar_item_background: palette.fills.primary,
            surface: rgb(0x1E1E1E).into(),
            raised: rgb(0x232323).into(),
            composer: rgb(0x272727).into(),
            inset: rgb(0x151515).into(),
            terminal: rgb(0x181818).into(),
            overlay: palette.fills.quaternary,
            overlay_strong: palette.fills.primary,
            message_bubble_background: white().alpha(0.1),
            transcript_background: white().alpha(0.02),
            transcript_header_background: white().alpha(0.04),

            border: palette.separators.standard,
            border_strong: palette.separators.strong,
            sidebar_border: palette.separators.strong,

            toolbar_button_bg: hsla(0.0, 0.0, 1.0, 0.06),
            toolbar_button_border: hsla(0.0, 0.0, 0.72, 0.21),

            text: palette.labels.primary,
            text_secondary: palette.labels.secondary,
            text_tertiary: palette.labels.tertiary,
            text_ghost: palette.labels.quaternary,

            accent: palette.colors.blue_deep,
            resize_handle: palette.colors.blue_deep,
            gauge: palette.colors.blue_deep,

            selection: hsla(211.0 / 360.0, 1.0, 0.50, 0.55),
            code_text: palette.colors.green_bright,
            code_wash: palette.fills.secondary,

            inverse: rgb(0xE7E9EC).into(),
            on_inverse: rgb(0x17181C).into(),

            warning: palette.colors.orange,
            success: palette.colors.green,
            favorite: palette.colors.yellow,
            danger: palette.colors.red,
            danger_soft: hsla(4.0 / 360.0, 0.55, 0.63, 0.10),
        }
    }
}

impl From<Theme> for UiColors {
    /// Project application styling into the colors shared by reusable controls.
    fn from(theme: Theme) -> Self {
        Self {
            is_dark: theme.is_dark,
            raised: theme.raised,
            inset: theme.inset,
            overlay: theme.overlay,
            overlay_strong: theme.overlay_strong,
            border: theme.border,
            border_strong: theme.border_strong,
            text: theme.text,
            text_secondary: theme.text_secondary,
            text_tertiary: theme.text_tertiary,
            text_ghost: theme.text_ghost,
            accent: theme.accent,
            inverse: theme.inverse,
            on_inverse: theme.on_inverse,
            danger: theme.danger,
            danger_soft: theme.danger_soft,
            success: theme.success,
            warning: theme.warning,
            row_selection: theme.sidebar_item_background,
            control_fill: theme.toolbar_button_bg,
            control_border: theme.toolbar_button_border,
        }
    }
}
