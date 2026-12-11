use super::*;
use crate::platform::ToolbarControl;
use crate::ui::primitives::activation::{activation_listener, with_activation};
use crate::ui::sf_icon;
use crate::ui::toolbar::{toolbar_button_segment, toolbar_split_button};

pub(in crate::app) struct SettingsHistory {
    pub(super) page: SettingsPage,
    back: Vec<SettingsPage>,
    forward: Vec<SettingsPage>,
}

impl SettingsHistory {
    pub(in crate::app) fn new(page: SettingsPage) -> Self {
        Self {
            page,
            back: Vec::new(),
            forward: Vec::new(),
        }
    }

    pub(super) fn visit(&mut self, page: SettingsPage) {
        if self.page != page {
            self.back.push(self.page);
            self.page = page;
            self.forward.clear();
        }
    }

    pub(super) fn available(&self) -> [bool; 2] {
        [!self.back.is_empty(), !self.forward.is_empty()]
    }

    fn step(&mut self, direction: NavigationDirection) -> Option<SettingsPage> {
        let (from, to) = match direction {
            NavigationDirection::Back => (&mut self.back, &mut self.forward),
            NavigationDirection::Forward => (&mut self.forward, &mut self.back),
        };
        let page = from.pop()?;
        to.push(self.page);
        self.page = page;
        Some(page)
    }
}

impl SettingsWindow {
    pub(super) fn navigate_history(
        &mut self,
        direction: NavigationDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(Some(page)) = self.michelle.update(cx, |model, cx| {
            let page = model.settings_ui.history.step(direction)?;
            model.prepare_settings_page(cx);
            Some(page)
        }) else {
            return;
        };
        self.sidebar.clear_search(cx);
        self.sidebar.focus_page(page, window, cx);
    }

    pub(super) fn history_buttons(
        &self,
        [back_enabled, forward_enabled]: [bool; 2],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        let glass = self.toolbar.as_ref().and_then(|toolbar| {
            toolbar.control(ToolbarControl::SettingsHistory, "chevron.right", window, cx)
        });
        let back_label: SharedString = tr!("file_picker.back").into();
        let forward_label: SharedString = tr!("file_picker.forward").into();
        let mut activate = |direction| {
            activation_listener(cx, move |this, window, cx| {
                this.navigate_history(direction, window, cx);
            })
        };
        let back = activate(NavigationDirection::Back);
        let forward = activate(NavigationDirection::Forward);
        let segment = |id: &'static str,
                       symbol: &'static str,
                       label: &SharedString,
                       focus: &FocusHandle,
                       enabled: bool,
                       action| {
            toolbar_button_segment(id, theme)
                .w(px(37.0))
                .track_focus(focus)
                .tab_stop(enabled)
                .when(enabled, |button| with_activation(button, action))
                .when(glass.is_none(), |button| {
                    button.tooltip(Tooltip::text(label.clone())).child(sf_icon(
                        symbol,
                        18.0,
                        if enabled {
                            theme.text
                        } else {
                            theme.text_faint
                        },
                    ))
                })
        };
        let left = segment(
            "settings-back",
            "chevron.left",
            &back_label,
            &self.history_focus[0],
            back_enabled,
            back.clone(),
        );
        let right = segment(
            "settings-forward",
            "chevron.right",
            &forward_label,
            &self.history_focus[1],
            forward_enabled,
            forward.clone(),
        );
        let Some(glass) = glass else {
            return toolbar_split_button(left, right, theme).into_any_element();
        };
        div()
            .flex_none()
            .relative()
            .flex()
            .h(px(36.0))
            .child(left)
            .child(right)
            .child(
                canvas(
                    move |bounds, _, _| {
                        glass.place_history(
                            bounds,
                            [
                                (&back_label, back_enabled, back.clone()),
                                (&forward_label, forward_enabled, forward.clone()),
                            ],
                        );
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use NavigationDirection::{Back, Forward};
    use SettingsPage::{Appearance, General, Skills, Usage};

    #[test]
    fn history_skips_reselections_and_discards_forward_only_on_a_new_visit() {
        let mut history = SettingsHistory::new(Appearance);
        assert_eq!(history.available(), [false, false]);
        assert_eq!(history.step(Back), None);
        history.visit(General);
        history.visit(Skills);
        assert_eq!(history.step(Back), Some(General));
        history.visit(General);
        assert_eq!(history.available(), [true, true]);
        assert_eq!(history.step(Forward), Some(Skills));
        assert_eq!(history.step(Forward), None);
        assert_eq!(history.step(Back), Some(General));
        history.visit(Usage);
        assert_eq!(history.available(), [true, false]);
        assert_eq!(history.step(Forward), None);
        assert_eq!(history.step(Back), Some(General));
        assert_eq!(history.step(Back), Some(Appearance));
        assert_eq!(history.step(Back), None);
    }
}
