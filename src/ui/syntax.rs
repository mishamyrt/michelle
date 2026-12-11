use gpui::Hsla;

use crate::syntax::TokenClass;
use crate::ui::Theme;

/// Shared paint colors for code in editable fields, diffs, and Markdown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SyntaxColors {
    pub(crate) is_dark: bool,
    keyword: Hsla,
    number: Hsla,
    string: Hsla,
    type_name: Hsla,
    comment: Hsla,
    meta: Hsla,
    added: Hsla,
    removed: Hsla,
}

impl From<&Theme> for SyntaxColors {
    fn from(colors: &Theme) -> Self {
        Self {
            is_dark: colors.is_dark,
            keyword: colors.palette_color(5),
            number: colors.syntax_number,
            string: colors.syntax_string,
            type_name: colors.palette_color(4),
            comment: colors.text_tertiary,
            meta: colors.text_tertiary,
            added: colors.success,
            removed: colors.danger,
        }
    }
}

impl SyntaxColors {
    pub(crate) fn color(self, class: TokenClass) -> Hsla {
        match class {
            TokenClass::Keyword => self.keyword,
            TokenClass::Literal | TokenClass::Number => self.number,
            TokenClass::String => self.string,
            TokenClass::Comment => self.comment,
            TokenClass::Type | TokenClass::Function => self.type_name,
            TokenClass::Meta => self.meta,
            TokenClass::Added => self.added,
            TokenClass::Removed => self.removed,
        }
    }
}
