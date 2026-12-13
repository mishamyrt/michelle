//! Searchable model menu; only visible rows are built.

use super::model::next_model_picker_highlight;
use super::*;

fn model_list_height(rows: usize, max_height: f32) -> f32 {
    let available = (max_height - SearchPalette::HEADER_HEIGHT - SearchPalette::INSET).max(0.0);
    SearchPalette::results_height(rows, available)
}

impl Michelle {
    pub(in crate::app) fn render_provider_model_control(
        &self,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        let session = self.selected_session();
        let provider = session.map(|session| session.provider).unwrap_or_default();
        let selected_model = session.and_then(|session| self.catalog_model_id_for_session(session));
        let selected_model_name = self.model_display_name(provider, selected_model);
        if !session.is_some_and(|session| session.can_choose_model(provider)) {
            return div()
                .h(px(24.0))
                .px(px(7.0))
                .text_style(TextStyle::CAPTION_2)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(provider_mark(provider, 10.5, theme.text_secondary))
                .child(
                    div()
                        .max_w(px(210.0))
                        .truncate()
                        .text_color(theme.text_secondary)
                        .child(SharedString::from(selected_model_name)),
                )
                .into_any_element();
        }

        let no_providers = self.model_picker_has_no_providers();
        let trigger = if no_providers {
            MenuChip::new("composer-provider-model")
                .icon("exclamationmark.triangle", theme.warning)
                .label(tr!("models.no_providers"))
        } else {
            MenuChip::new("composer-provider-model")
                .icon(presentation::provider_icon(provider), theme.text_secondary)
                .label(selected_model_name)
        };

        trigger
            .text_style(TextStyle::CAPTION_2)
            .caret(false)
            .track_focus(&self.composer_ui.model_focus)
            .tab_stop(true)
            .selected(self.command_palette.showing_picker(PalettePicker::Models))
            .on_activation(cx, |this, window, cx| {
                this.toggle_model_picker_action(&ToggleModelPicker, window, cx);
            })
            .into_any_element()
    }

    pub(in crate::app) fn prepare_model_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.model_picker_ui.highlight.set(None);
        self.model_picker_ui
            .search
            .update(cx, |input, cx| input.clear(cx));
        // The menu now shows every usable catalog, so refresh them together.
        let locked = self
            .selected_session()
            .filter(|session| !session.messages.is_empty())
            .map(|session| session.provider);
        for kind in ProviderKind::ALL {
            if model::picker_has_provider(
                &self.settings.providers.probes,
                &self.state.disabled_providers,
                locked,
                kind,
            ) && (locked.is_none() || locked == Some(kind))
            {
                self.refresh_provider_model_discovery(kind);
            }
        }
        self.reveal_selected_picker_model();

        let focus = if self.model_picker_has_no_providers() {
            self.model_picker_ui.empty_focus.clone()
        } else {
            self.model_picker_ui.search.read(cx).focus()
        };
        // The deferred palette joins the focus tree after its first paint.
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |window, _| {
            window.on_next_frame(move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if this.command_palette.showing_picker(PalettePicker::Models) {
                        window.focus(&focus, cx);
                        this.reveal_selected_picker_model();
                    }
                });
            });
        });
    }

    pub(in crate::app) fn render_palette_models(
        &self,
        max_height: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let weak = cx.entity().downgrade();
        let theme = Theme::current(cx);
        if self.model_picker_has_no_providers() {
            return model_picker_empty_state(&theme, &self.model_picker_ui.empty_focus, weak);
        }
        let session = self.selected_session();
        let provider = session.map(|session| session.provider).unwrap_or_default();
        let selected_model = session
            .and_then(|session| self.catalog_model_id_for_session(session))
            .map(str::to_owned);
        let search = self.model_picker_ui.search.clone();
        self.sync_model_picker_rows(&self.current_model_picker_rows(cx));
        let rows = self.model_picker_ui.rows.borrow().clone();
        let highlight = self
            .model_picker_ui
            .highlight
            .get()
            .filter(|index| *index < rows.len());
        let list_state = self.model_picker_ui.list_state.clone();
        let scrollbar_state = self.model_picker_ui.scrollbar.clone();
        let searching = !search.read(cx).content().trim().is_empty();
        let discovering = !self.settings.providers.model_discoveries_pending.is_empty();
        let card = SearchPalette::new(search)
            .scope(
                tr!("command_palette.choose_model")
                    .trim_end_matches('…')
                    .to_owned(),
            )
            .build_window(&theme);
        let height = model_list_height(rows.len(), max_height);
        let body = if rows.is_empty() {
            div()
                .h(px(64.0))
                .flex()
                .items_center()
                .justify_center()
                .text_style(TextStyle::CALL_OUT)
                .text_color(theme.text_faint)
                .child(if searching {
                    tr!("models.none_found")
                } else if discovering {
                    tr!("models.loading")
                } else {
                    tr!("models.none_reported")
                })
                .into_any_element()
        } else {
            div()
                .id("model-picker-list")
                .relative()
                .w_full()
                .map(|body| SearchPalette::viewport(body, height))
                .child(
                    list(list_state.clone(), move |index, _window, _cx| {
                        let Some(row) = rows.get(index) else {
                            return div().into_any_element();
                        };
                        match row {
                            ModelPickerRow::Header(kind) => {
                                SearchPalette::heading(kind.short_name(), &theme).into_any_element()
                            }
                            ModelPickerRow::Model {
                                provider: kind,
                                model_id,
                                model_name,
                            } => {
                                let active = *kind == provider
                                    && selected_model.as_deref() == Some(model_id.as_str());
                                let kind = *kind;
                                let model_id = model_id.clone();
                                let hover = weak.clone();
                                let select = weak.clone();
                                SearchPalette::row(
                                    SharedString::from(format!("model-row-{kind:?}-{model_id}")),
                                    model_name.clone(),
                                    highlight == Some(index),
                                    &theme,
                                )
                                .map(SearchPalette::clip_row)
                                .selected(active)
                                .on_highlight(move |_, _, cx| {
                                    let _ = hover.update(cx, |this, cx| {
                                        if this.model_picker_ui.highlight.get() != Some(index) {
                                            this.model_picker_ui.highlight.set(Some(index));
                                            cx.notify();
                                        }
                                    });
                                })
                                .on_click(move |_, window, cx| {
                                    let _ = select.update(cx, |this, cx| {
                                        this.close_command_palette(window, cx);
                                        this.choose_model(kind, model_id.clone(), cx);
                                    });
                                })
                                .into_any_element()
                            }
                        }
                    })
                    .size_full()
                    .pt(px(SearchPalette::RESULTS_GAP))
                    .pb(px(SearchPalette::INSET)),
                )
                .child(scrollbar::vertical(&list_state, &scrollbar_state).h(px(height)))
                .into_any_element()
        };
        card.id("model-picker")
            .on_action(cx.listener(|this, _: &SelectNextEntry, _, cx| {
                this.move_model_picker_highlight("down", cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPreviousEntry, _, cx| {
                this.move_model_picker_highlight("up", cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNextTab, _, cx| {
                this.move_model_picker_highlight("down", cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPreviousTab, _, cx| {
                this.move_model_picker_highlight("up", cx);
            }))
            .on_action(cx.listener(|this, _: &ConfirmEntry, window, cx| {
                this.choose_highlighted_model(cx);
                this.close_command_palette(window, cx);
            }))
            .child(body)
            .into_any_element()
    }

    fn move_model_picker_highlight(&mut self, key: &str, cx: &mut Context<Self>) {
        let rows = self.model_picker_ui.rows.borrow().clone();
        if let Some(index) =
            next_model_picker_highlight(self.model_picker_ui.highlight.get(), &rows, key)
        {
            self.model_picker_ui.highlight.set(Some(index));
            self.model_picker_ui.list_state.scroll_to_reveal_item(index);
            cx.notify();
        }
    }

    fn choose_highlighted_model(&mut self, cx: &mut Context<Self>) {
        let rows = self.model_picker_ui.rows.borrow().clone();
        let index = self
            .model_picker_ui
            .highlight
            .get()
            .or_else(|| rows.iter().position(ModelPickerRow::is_model));
        if let Some(ModelPickerRow::Model {
            provider, model_id, ..
        }) = index.and_then(|index| rows.get(index))
        {
            self.choose_model(*provider, model_id.clone(), cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_list_fits_the_palette_and_shrinks_for_short_results() {
        let header = SearchPalette::HEADER_HEIGHT + SearchPalette::INSET;
        let height = header + 8.0 * ROW_HEIGHT;
        assert_eq!(
            model_list_height(3, height),
            SearchPalette::RESULTS_GAP + 3.0 * ROW_HEIGHT
        );
        assert_eq!(model_list_height(0, height), 0.0);
        assert_eq!(model_list_height(12, height), 8.0 * ROW_HEIGHT);
        assert_eq!(
            model_list_height(12, height + 14.0),
            8.0 * ROW_HEIGHT + 14.0
        );
        assert_eq!(model_list_height(3, header - 1.0), 0.0);
    }
}
