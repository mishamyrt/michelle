use gpui::Hsla;

use crate::syntax::TokenClass;
use crate::ui::UiColors;

/// Shared paint colors for code in editable fields, diffs, and Markdown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SyntaxColors {
    pub(crate) is_dark: bool,
    comment: Hsla,
    meta: Hsla,
    added: Hsla,
    removed: Hsla,
}

impl From<UiColors> for SyntaxColors {
    fn from(colors: UiColors) -> Self {
        Self {
            is_dark: colors.is_dark,
            comment: colors.text_ghost,
            meta: colors.text_tertiary,
            added: colors.success,
            removed: colors.danger,
        }
    }
}

impl SyntaxColors {
    pub(crate) fn color(self, class: TokenClass) -> Hsla {
        let dark = self.is_dark;
        match class {
            TokenClass::Keyword => hue(dark, 0xC98BC0, 0x9A4B92),
            TokenClass::Literal => hue(dark, 0xD9A05B, 0x9A6019),
            TokenClass::String => hue(dark, 0x94C08A, 0x3F7A36),
            TokenClass::Comment => self.comment,
            TokenClass::Number => hue(dark, 0xD9A05B, 0x9A6019),
            TokenClass::Type => hue(dark, 0x8FB8D9, 0x2F6690),
            TokenClass::Function => hue(dark, 0x8FB8D9, 0x2F6690),
            TokenClass::Meta => self.meta,
            TokenClass::Added => self.added,
            TokenClass::Removed => self.removed,
        }
    }
}

fn hue(is_dark: bool, dark: u32, light: u32) -> Hsla {
    gpui::rgb(if is_dark { dark } else { light }).into()
}
