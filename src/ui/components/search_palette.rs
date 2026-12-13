//! Compact search panel. Owners supply the input, navigation and result viewport.
use gpui::{AnyElement, Div, ElementId, Entity, SharedString, canvas, div, fill, prelude::*, px};

use super::{SelectableRow, TextField, TextInput};
use crate::ui::{
    IconSize, SfSymbol, StyledTypography, SymbolWeight, TextStyle, Theme,
    squircle::{BottomClip, SquircleStyled, squircle},
};

const RADIUS: f32 = 16.0;
const BORDER: f32 = 1.0;
const PADDING: f32 = 4.0;
const FIELD_HEIGHT: f32 = 30.0;

pub struct SearchPalette {
    input: Entity<TextInput>,
    scope: Option<SharedString>,
    trailing: Option<AnyElement>,
}

impl SearchPalette {
    pub const INSET: f32 = BORDER + PADDING;
    pub const RESULTS_GAP: f32 = PADDING;
    pub const WIDTH: f32 = 382.0;
    pub const ROW_HEIGHT: f32 = 28.0;
    pub const HEADER_HEIGHT: f32 = Self::INSET + FIELD_HEIGHT + PADDING;

    pub fn window_top(viewport_height: f32) -> f32 {
        (viewport_height * 0.09).clamp(48.0, 72.0)
    }

    pub fn new(input: Entity<TextInput>) -> Self {
        Self {
            input,
            scope: None,
            trailing: None,
        }
    }

    /// Show the parent command in place of the search icon in a nested picker.
    pub fn scope(mut self, label: impl Into<SharedString>) -> Self {
        self.scope = Some(label.into());
        self
    }

    pub fn trailing(mut self, action: impl IntoElement) -> Self {
        self.trailing = Some(action.into_any_element());
        self
    }

    pub fn surface(theme: &Theme) -> Div {
        div()
            .relative()
            .w(px(Self::WIDTH))
            .p(px(Self::INSET))
            .rounded(px(RADIUS))
            .shadow_lg()
            .flex()
            .flex_col()
            .text_style(TextStyle::BODY)
            .text_color(theme.text)
            .child(
                squircle()
                    .rounded(px(RADIUS))
                    .bg(theme.background_raised)
                    .border(px(BORDER))
                    .border_color(theme.border_strong)
                    .border_inside()
                    .absolute_expand()
                    .debug_selector(|| "search-palette-background".to_owned()),
            )
    }

    pub fn build(self, theme: &Theme) -> Div {
        let field = TextField::new("palette-search", self.input)
            .w_full()
            .flex_none()
            .h(px(FIELD_HEIGHT))
            .mb(px(PADDING))
            .pr(px(10.0))
            .rounded(px(12.0))
            .border_0()
            .bg(theme.fill_strong);
        let field = match self.scope {
            None => field.pl(px(8.0)).gap(px(5.0)).child(
                SfSymbol::new("magnifyingglass")
                    .size(IconSize::Small)
                    .weight(SymbolWeight::Medium)
                    .color(theme.text),
            ),
            Some(label) => field.pl(px(5.0)).gap(px(7.0)).child(
                div()
                    .flex_none()
                    .max_w(gpui::relative(0.45))
                    .truncate()
                    .px(px(7.0))
                    .rounded(px(7.0))
                    .bg(theme.overlay_strong)
                    .text_style(TextStyle::CALL_OUT.bold())
                    .line_height(px(20.0))
                    .child(label),
            ),
        };
        let field = field.when_some(self.trailing, |field, action| {
            field.relative().pr(px(FIELD_HEIGHT)).child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .size(px(FIELD_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(action),
            )
        });
        Self::surface(theme).child(field)
    }

    /// Window-level palettes keep the same width and shadow across levels.
    pub fn build_window(self, theme: &Theme) -> Div {
        self.build(theme)
            .w_full()
            .max_w(px(Self::WIDTH))
            .overflow_hidden()
            .shadow(Self::window_shadow(theme))
    }

    pub(crate) fn window_shadow(theme: &Theme) -> Vec<gpui::BoxShadow> {
        if theme.is_dark {
            // shortcut: A tighter blur hides long 8-bit bands until GPUI dithers shadows.
            vec![
                gpui::BoxShadow::new(px(0.0), px(10.0), theme.shadow.opacity(0.4))
                    .blur_radius(px(12.0)),
            ]
        } else {
            vec![
                gpui::BoxShadow::new(px(0.0), px(8.0), theme.shadow.opacity(0.15))
                    .blur_radius(px(18.0)),
                gpui::BoxShadow::new(px(0.0), px(4.0), theme.shadow.opacity(0.08))
                    .blur_radius(px(8.0)),
            ]
        }
    }

    /// Draw over the top edge of the list after it has clamped its offset.
    /// The divider never changes the layout or takes pointer events.
    pub fn scroll_divider(
        color: gpui::Hsla,
        visible: impl Fn() -> bool + 'static,
    ) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |mut bounds, _, window, _| {
                if visible() {
                    bounds.size.height = px(1.0 / window.scale_factor());
                    window.paint_quad(fill(bounds, color));
                }
            },
        )
        .absolute()
        .left_0()
        .right_0()
        .top(px(Self::HEADER_HEIGHT))
        .h(px(1.0))
    }

    /// Uniform rows directly below the search field include a scrollable top gap.
    pub fn results_height(count: usize, available: f32) -> f32 {
        if count == 0 {
            return 0.0;
        }
        (Self::RESULTS_GAP + count as f32 * Self::ROW_HEIGHT).min(available.max(0.0))
    }

    /// Extend the viewport through the card padding. The scroll content owns
    /// the trailing inset so it only appears at the end of the list.
    pub fn viewport<S: Styled>(list: S, height: f32) -> S {
        list.flex_none()
            .h(px(height + Self::INSET))
            .mb(-px(Self::INSET))
    }

    pub fn clip_row(row: SelectableRow) -> SelectableRow {
        row.clip_bottom(BottomClip {
            radius: px(RADIUS - BORDER),
            inset: px(PADDING),
            border: px(BORDER),
        })
    }

    pub fn heading(label: impl Into<SharedString>, theme: &Theme) -> Div {
        div()
            .h(px(Self::ROW_HEIGHT))
            .flex()
            .items_center()
            .px(px(10.0))
            .text_style(TextStyle::SUBHEADLINE.bold())
            .text_color(theme.text_tertiary)
            .truncate()
            .child(label.into())
    }

    pub fn submenu_chevron() -> SfSymbol {
        SfSymbol::new("chevron.right")
            .size(IconSize::Tiny)
            .weight(SymbolWeight::Medium)
    }

    pub fn row(
        id: impl Into<ElementId>,
        content: impl IntoElement,
        highlighted: bool,
        theme: &Theme,
    ) -> SelectableRow {
        SelectableRow::new(id, content)
            .highlighted(highlighted)
            .h(px(Self::ROW_HEIGHT))
            .px(px(10.0))
            .gap(px(6.0))
            .rounded(px(11.0))
            .bg(if highlighted {
                theme.menu_selection.background
            } else {
                gpui::transparent_black()
            })
            .text_color(if highlighted {
                theme.menu_selection.foreground
            } else {
                theme.text
            })
            .hover(|style| {
                style
                    .bg(theme.menu_selection.background)
                    .text_color(theme.menu_selection.foreground)
            })
            .active(|style| style.opacity(1.0))
    }
}
