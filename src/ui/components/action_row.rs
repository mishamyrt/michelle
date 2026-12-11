use crate::ui::squircle::SquircleExt;
use gpui::{
    AnyElement, App, BoxShadow, Context, Div, ElementId, FocusHandle, RenderOnce, SharedString,
    Stateful, StyleRefinement, Window, div, prelude::*, px,
};

use super::{
    ButtonRole,
    control::{overlay_color, with_defaults},
};
use crate::ui::primitives::activation::{ActivationHandler, activation_listener, with_activation};
use crate::ui::{ActivationExt, ControlSize, StyledTypography, TextStyle, Theme, icon, motion};

#[derive(IntoElement)]
pub struct ActionRow {
    base: Stateful<Div>,
    label: SharedString,
    icon: Option<&'static str>,
    trailing: Option<AnyElement>,
    role: ButtonRole,
    primary: bool,
    disabled: bool,
    loading: bool,
    activate: Option<ActivationHandler>,
}

impl ActionRow {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            base: div().id(id),
            label: label.into(),
            icon: None,
            trailing: None,
            role: ButtonRole::Normal,
            primary: false,
            disabled: false,
            loading: false,
            activate: None,
        }
    }
    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }
    pub fn role(mut self, role: ButtonRole) -> Self {
        self.role = role;
        self
    }
    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }
    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.base = self.base.track_focus(focus);
        self
    }
}

impl ActivationExt for ActionRow {
    fn on_activation<E: 'static>(
        mut self,
        cx: &mut Context<E>,
        handler: impl Fn(&mut E, &mut Window, &mut Context<E>) + 'static,
    ) -> Self {
        self.activate = Some(activation_listener(cx, handler));
        self
    }
}

impl Styled for ActionRow {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl RenderOnce for ActionRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = Theme::current(cx);
        let primary = self.primary && !self.disabled;
        let tone = if self.role == ButtonRole::Destructive {
            colors.danger
        } else {
            colors.accent
        };
        let background = if primary {
            tone
        } else if self.disabled {
            colors.overlay
        } else {
            colors.overlay_strong
        };
        let foreground = if self.disabled {
            colors.text_secondary
        } else if primary {
            if self.role == ButtonRole::Destructive {
                colors.on_danger
            } else {
                colors.on_accent
            }
        } else if self.role == ButtonRole::Destructive {
            colors.danger.blend(colors.text.opacity(0.28))
        } else {
            colors.text
        };
        let ring = if primary { foreground } else { colors.accent };
        let base = with_defaults(self.base, |base| {
            base.h(ControlSize::Regular.height())
                .w_full()
                .px(px(12.0))
                .rounded_full()
                .bg(background)
                .flex()
                .items_center()
                .gap(px(8.0))
                .cursor_default()
                .text_style(TextStyle::BODY)
                .text_color(foreground)
        })
        .focus_visible(|style| {
            style.shadow(vec![
                BoxShadow::new(px(0.0), px(0.0), ring)
                    .spread_radius(px(1.0))
                    .inset(),
            ])
        })
        .when(!self.disabled, |base| {
            base.tab_index(0)
                .hover(|style| style.bg(overlay_color(background, colors.overlay)))
                .active(|style| style.bg(overlay_color(background, colors.overlay_strong)))
        })
        .when(self.loading, |base| {
            base.child(motion::spinner(13.0, foreground))
        })
        .when_some(self.icon.filter(|_| !self.loading), |base, name| {
            base.child(icon(name, 13.0, foreground))
        })
        .child(div().min_w_0().truncate().child(self.label))
        .when_some(self.trailing, |base, trailing| {
            base.child(div().ml_auto().flex_none().child(trailing))
        });
        (match self.activate.filter(|_| !self.disabled) {
            Some(handler) => with_activation(base, handler),
            None => base,
        })
        .squircle()
    }
}
