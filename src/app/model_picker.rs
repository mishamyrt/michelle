//! Model picker state and option controls.
use super::command_palette::{OptionMenu, PalettePicker};
use super::*;
use crate::ui::{ActivationExt, SearchPalette, StyledTypography, TextStyle};
pub(super) mod model;
mod render;
pub(super) mod traits;
use model::ModelPickerRow;

const ROW_HEIGHT: f32 = SearchPalette::ROW_HEIGHT;
pub(in crate::app) struct ModelPickerUi {
    pub(in crate::app) search: Entity<TextInput>,
    pub(in crate::app) highlight: Cell<Option<usize>>,
    pub(in crate::app) rows: RefCell<Rc<Vec<ModelPickerRow>>>,
    pub(in crate::app) list_state: ListState,
    pub(in crate::app) scrollbar: Rc<ScrollbarState>,
    pub(in crate::app) empty_focus: FocusHandle,
}

impl ModelPickerUi {
    pub(in crate::app) fn new(
        model_search: Entity<TextInput>,
        model_picker_empty_focus: FocusHandle,
    ) -> Self {
        Self {
            search: model_search,
            highlight: Cell::new(None),
            rows: RefCell::new(Rc::new(Vec::new())),
            list_state: ListState::new(0, ListAlignment::Top, px(100.0)),
            scrollbar: ScrollbarState::new(),
            empty_focus: model_picker_empty_focus,
        }
    }
}

impl Michelle {
    pub(super) fn render_agent_preset_control(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self
            .selected_session()
            .filter(|session| session.provider == ProviderKind::DeepSeek)?;
        if session.has_started() || session.is_busy() {
            return None;
        }
        let presets = self
            .provider_probe(ProviderKind::DeepSeek)
            .map(|probe| probe.agent_presets.clone())
            .unwrap_or_default();
        if presets.is_empty() {
            return None;
        }
        let selected_id = self.agent_preset_for_session(session)?;
        let selected_label = self.agent_preset_label_for_session(session)?;
        let theme = Theme::current(cx);
        let weak = cx.entity().downgrade();
        let refresh_weak = weak.clone();
        let handle = self.menu_handle_with("agent-preset", cx, move |open, _, cx| {
            if open {
                let _ = refresh_weak.update(cx, |this, _| {
                    this.refresh_provider_model_discovery(ProviderKind::DeepSeek);
                });
            }
        });
        let trigger = MenuChip::new("agent-preset")
            .icon("cpu", theme.text_tertiary)
            .label(selected_label)
            .caret(false)
            .selected(handle.is_open());

        Some(dropdown_menu(
            trigger,
            "agent-preset-menu",
            &handle,
            MenuAlign::AboveLeft,
            move |_| {
                presets
                    .clone()
                    .into_iter()
                    .map(|preset| {
                        let weak = weak.clone();
                        let preset_id = preset.id.clone();
                        let selected = preset_id == selected_id;
                        let name = if preset.is_custom {
                            format!("{} · {}", preset.display_name(), tr!("agent_preset.custom"))
                        } else {
                            preset.display_name()
                        };
                        let description = preset
                            .display_description()
                            .unwrap_or_else(|| tr!("agent_preset.no_description"))
                            // GPUI wraps at Unicode line-break opportunities,
                            // but an underscored tool name is otherwise one
                            // indivisible word. The zero-width spaces preserve
                            // its visible spelling while allowing the menu to
                            // keep it inside the card.
                            .replace('_', "_\u{200b}");
                        MenuItem::custom(move |_, _| {
                            div()
                                .w(px(340.0))
                                .min_w_0()
                                .py(px(5.0))
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .w_full()
                                                .truncate()
                                                .text_size(sp(12.5))
                                                .font_weight(if selected {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .child(name.clone()),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .mt(px(2.0))
                                                .text_size(sp(12.5))
                                                .line_height(sp(14.0))
                                                .whitespace_normal()
                                                .overflow_hidden()
                                                .child(description.clone()),
                                        ),
                                )
                                .into_any_element()
                        })
                        .selected(selected)
                        .on_click(move |_, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.set_agent_preset(preset_id.clone(), cx);
                            });
                        })
                    })
                    .collect()
            },
        ))
    }

    /// Primary modifier + /: toggle the composer's model picker as if its chip were clicked.
    pub(super) fn toggle_model_picker_action(
        &mut self,
        _: &ToggleModelPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self
            .selected_session()
            .is_some_and(|session| session.can_choose_model(session.provider))
        {
            return;
        }
        self.toggle_palette_picker(PalettePicker::Models, window, cx);
    }

    pub(super) fn toggle_model_traits_action(
        &mut self,
        _: &ToggleModelTraits,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_configure_model_traits() {
            return;
        }
        self.toggle_palette_options(OptionMenu::Reasoning, window, cx);
    }
}
/// The picker's whole body when nothing can back a session: no agent CLI
/// found on this machine, and none left switched on.
///
/// The panel offers the settings page that fixes it. Its button carries focus
/// so keyboard dismissal and activation still work without the search field.
fn model_picker_empty_state(
    theme: &Theme,
    focus: &FocusHandle,
    michelle: WeakEntity<Michelle>,
) -> AnyElement {
    let click_michelle = michelle.clone();
    SearchPalette::surface(theme)
        .items_center()
        .gap(px(9.0))
        .p(px(15.0))
        .child(
            div()
                .w(px(40.0))
                .h(px(40.0))
                .rounded(px(10.0))
                .bg(theme.overlay)
                .flex()
                .items_center()
                .justify_center()
                .child(icon("cpu", 19.0, theme.text_tertiary)),
        )
        .child(
            div()
                .text_size(sp(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(tr!("models.no_providers_title")),
        )
        .child(
            div()
                .text_size(sp(12.5))
                .line_height(sp(17.0))
                .text_center()
                .text_color(theme.text_secondary)
                .child(tr!("models.no_providers_description")),
        )
        .child(
            div()
                .id("model-picker-open-providers")
                .track_focus(focus)
                .tab_index(0)
                .tab_stop(true)
                .focus_visible(|style| style.border_color(theme.accent))
                .mt(px(3.0))
                .h(px(28.0))
                .px(px(11.0))
                .rounded(px(7.0))
                .border_1()
                .border_color(theme.border_strong)
                .flex()
                .items_center()
                .gap(px(6.0))
                .cursor_default()
                .text_size(sp(12.5))
                .text_color(theme.text_secondary)
                .hover(|element| element.bg(theme.overlay))
                .child(icon("gearshape", 11.0, theme.text_tertiary))
                .child(tr!("models.open_provider_settings"))
                .on_click(move |_, window, cx| {
                    open_provider_settings_from_picker(&click_michelle, window, cx);
                })
                .on_key_down(move |event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        open_provider_settings_from_picker(&michelle, window, cx);
                        cx.stop_propagation();
                    }
                }),
        )
        .into_any_element()
}

/// Dismiss the picker and land on the Providers page, for both the empty
/// state's click and its keyboard activation. Closing first matters: the
/// picker returns focus to the composer as it closes, which would otherwise
/// pull focus straight back out of the settings view.
fn open_provider_settings_from_picker(
    michelle: &WeakEntity<Michelle>,
    window: &mut Window,
    cx: &mut App,
) {
    let _ = michelle.update(cx, |this, cx| {
        this.close_command_palette(window, cx);
        this.show_settings(Some(SettingsPage::Providers), window, cx);
    });
}

pub(super) fn subscribe_search(search_input: &Entity<TextInput>, cx: &mut Context<Michelle>) {
    cx.subscribe(
        search_input,
        |this: &mut Michelle, search, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Edited) {
                if search.read(cx).content().trim().is_empty() {
                    this.model_picker_ui.highlight.set(None);
                    this.reveal_selected_picker_model();
                } else {
                    let rows = this.current_model_picker_rows(cx);
                    this.model_picker_ui.highlight.set(None);
                    this.sync_model_picker_rows(&rows);
                    let first = rows.iter().position(ModelPickerRow::is_model);
                    this.model_picker_ui.highlight.set(first);
                    if let Some(index) = first {
                        this.model_picker_ui.list_state.scroll_to_reveal_item(index);
                    }
                }
                cx.notify();
            }
        },
    )
    .detach();
}
