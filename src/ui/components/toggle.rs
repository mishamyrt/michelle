use super::control::{ControlState, control_style_methods, with_defaults};
use crate::ui::primitives::activation::activation_listener;
use crate::ui::primitives::timing::TOOLTIP_SHOW_DELAY_MS;
use crate::ui::squircle::SquircleExt;
use crate::ui::{ActivationExt, Tooltip, UiColors};
use gpui::{
    App, Context, Div, ElementId, FocusHandle, InteractiveElement, Interactivity, RenderOnce,
    SharedString, Stateful, StyleRefinement, Styled, Window, div, prelude::*, px,
};

#[cfg(target_os = "macos")]
use crate::platform::native_switch::NativeSwitch;

/// A controlled switch: the owner accepts a proposed value and updates state.
#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    base: Stateful<Div>,
    on: bool,
    state: ControlState,
    focus: Option<FocusHandle>,
    accessibility_label: Option<SharedString>,
    tooltip: Option<SharedString>,
    occluded: bool,
}

impl Toggle {
    pub fn new(id: impl Into<ElementId>, on: bool) -> Self {
        let id = id.into();
        Self {
            base: div().id(id.clone()).tab_index(0),
            id,
            on,
            state: ControlState::default(),
            focus: None,
            accessibility_label: None,
            tooltip: None,
            occluded: false,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.state.disabled = disabled;
        self
    }

    pub fn track_focus(mut self, focus: &FocusHandle) -> Self {
        self.base = self.base.track_focus(focus);
        self.focus = Some(focus.clone());
        self
    }

    pub fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.accessibility_label = Some(label.into());
        self
    }

    pub(crate) fn occluded(mut self, occluded: bool) -> Self {
        self.occluded = occluded;
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    pub fn on_change<E: 'static>(
        self,
        cx: &mut Context<E>,
        change: impl Fn(&mut E, bool, &mut Window, &mut Context<E>) + 'static,
    ) -> Self {
        let proposed = !self.on;
        self.on_activation(cx, move |owner, window, cx| {
            change(owner, proposed, window, cx)
        })
    }

    control_style_methods!();
}

impl Styled for Toggle {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Toggle {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl ActivationExt for Toggle {
    fn on_activation<E: 'static>(
        mut self,
        cx: &mut Context<E>,
        activate: impl Fn(&mut E, &mut Window, &mut Context<E>) + 'static,
    ) -> Self {
        self.state.activate = Some(activation_listener(cx, activate));
        self
    }
}

impl RenderOnce for Toggle {
    fn render(mut self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = UiColors::current(cx);
        self.state.disabled |= self.occluded;
        #[cfg(target_os = "macos")]
        let base = {
            let native =
                _window.use_keyed_state(self.id, cx, |window, cx| NativeSwitch::new(window, cx));
            if let Some(view) = native.read(cx) {
                let size = view.size;
                let focus = self.focus.unwrap_or_else(|| view.focus.clone());
                let label = self.accessibility_label;
                let tooltip = self.tooltip.clone();
                let activate = self.state.activate.clone();
                let enabled = !self.state.disabled;
                let on = self.on;
                let occluded = self.occluded;
                with_defaults(self.base.track_focus(&focus), |base| {
                    base.w(size.width)
                        .h(size.height)
                        .flex_none()
                        .relative()
                        .rounded_full()
                })
                .child(
                    gpui::canvas(
                        |_, _, _| (),
                        move |bounds, (), window, cx| {
                            if let Some(view) = native.read(cx) {
                                view.update(on, enabled, &label, &tooltip, activate, focus);
                                view.place(bounds, window.content_mask().bounds, occluded);
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
            } else {
                toggle_control(self.base, self.on, theme)
            }
        };
        #[cfg(not(target_os = "macos"))]
        let base = toggle_control(self.base, self.on, theme);
        self.state
            .apply(
                base,
                theme,
                StyleRefinement::default(),
                StyleRefinement::default(),
            )
            .when_some(self.tooltip, |base, text| {
                base.tooltip(Tooltip::text(text))
                    .tooltip_show_delay(TOOLTIP_SHOW_DELAY_MS)
            })
            .squircle()
    }
}

fn toggle_control(base: Stateful<Div>, on: bool, theme: UiColors) -> Stateful<Div> {
    with_defaults(base, |base| {
        base.w(px(36.0))
            .h(px(20.0))
            .p(px(2.0))
            .flex_none()
            .rounded_full()
            .cursor_default()
            .bg(if on { theme.inverse } else { theme.inset })
            .border_1()
            .border_color(if on {
                theme.inverse
            } else {
                theme.border_strong
            })
            .flex()
            .items_center()
            .when(on, |element| element.justify_end())
            .child(div().w(px(14.0)).h(px(14.0)).rounded_full().bg(if on {
                theme.on_inverse
            } else {
                theme.text_tertiary
            }))
    })
}
