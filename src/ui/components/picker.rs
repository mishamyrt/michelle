use std::rc::Rc;

use gpui::{
    App, Div, ElementId, RenderOnce, SharedString, Stateful, StyleRefinement, Window, div,
    prelude::*, px, transparent_black,
};

use super::control::{ControlState, with_defaults};
use super::menu::{ContextMenuHandle, MenuAlign, MenuItem, native_dropdown_menu_with_enabled};
use crate::ui::squircle::SquircleExt;
use crate::ui::{ControlSize, SfSymbolWeight, StyledTypography, TextStyle, UiColors, sf_icon};

/// A choice control backed by a native dropdown menu.
#[derive(IntoElement)]
pub struct Picker {
    trigger: Stateful<Div>,
    label: SharedString,
    size: ControlSize,
    menu_id: ElementId,
    handle: ContextMenuHandle,
    align: MenuAlign,
    disabled: bool,
    items: Rc<dyn Fn(&mut App) -> Vec<MenuItem>>,
}

impl Picker {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        menu_id: impl Into<ElementId>,
        handle: &ContextMenuHandle,
        items: impl Fn(&mut App) -> Vec<MenuItem> + 'static,
    ) -> Self {
        Self {
            trigger: div().id(id),
            label: label.into(),
            size: ControlSize::Small,
            menu_id: menu_id.into(),
            handle: handle.clone(),
            align: MenuAlign::BelowRight,
            disabled: false,
            items: Rc::new(items),
        }
    }

    pub fn align(mut self, align: MenuAlign) -> Self {
        self.align = align;
        self
    }

    pub fn control_size(mut self, size: ControlSize) -> Self {
        self.size = size;
        self
    }

    /// When disabling an open picker, the owner closes its handle in the
    /// state-change handler, outside render.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Styled for Picker {
    fn style(&mut self) -> &mut StyleRefinement {
        self.trigger.style()
    }
}

impl RenderOnce for Picker {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = UiColors::current(cx);
        let fill = colors.overlay_strong;
        let open = self.handle.is_open();
        let trigger = with_defaults(self.trigger, |trigger| {
            trigger
                .group("picker")
                .flex()
                .flex_none()
                .items_center()
                .h(self.size.height())
                .pl(px(12.0))
                .pr(px(4.0))
                .gap(px(12.0))
                .rounded(px(7.0))
                .text_style(TextStyle::BODY)
                .text_color(colors.text)
                .cursor_default()
                .when(open, |trigger| trigger.bg(fill))
        })
        .child(div().min_w_0().truncate().child(self.label))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.0))
                .rounded_full()
                .when(!open, |circle| circle.bg(fill))
                .when(!self.disabled, |circle| {
                    circle.group_hover("picker", |style| style.bg(transparent_black()))
                })
                .child(
                    sf_icon("chevron.up.chevron.down", 10.0, colors.text)
                        .weight(SfSymbolWeight::Semibold),
                ),
        );
        let trigger = ControlState {
            disabled: self.disabled,
            ..Default::default()
        }
        .apply(
            trigger,
            colors,
            StyleRefinement::default().bg(fill),
            StyleRefinement::default(),
        )
        .squircle();
        native_dropdown_menu_with_enabled(
            trigger,
            self.menu_id,
            &self.handle,
            self.align,
            !self.disabled,
            self.items,
        )
    }
}
