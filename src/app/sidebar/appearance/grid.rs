use super::*;

/// Only icon rows scroll. Search and both color pickers are outside this viewport.
pub(super) struct IconViewport {
    list: ListState,
    scrollbar: Rc<ScrollbarState>,
    rows: Vec<FocusHandle>,
}

impl IconViewport {
    pub(super) fn new(count: usize, cx: &mut App) -> Self {
        let rows = (0..count.div_ceil(COLUMNS))
            .map(|_| cx.focus_handle())
            .collect();
        let mut viewport = Self {
            list: ListState::new(0, ListAlignment::Top, px(0.0)),
            scrollbar: ScrollbarState::new(),
            rows,
        };
        viewport.filter(count);
        viewport
    }

    pub(super) fn filter(&mut self, count: usize) {
        // Keep the focused row mounted when a wheel gesture scrolls it off screen.
        self.list.reset(0);
        self.list.splice_focusable(
            0..0,
            self.rows[..count.div_ceil(COLUMNS)]
                .iter()
                .cloned()
                .map(Some),
        );
        self.list = self.list.clone().with_uniform_item_height(px(CELL));
    }

    fn container(&self, grid: Div) -> Div {
        let grid = grid.h(px(CELL * VISIBLE_ROWS as f32)).flex_none();
        if self.list.viewport_bounds().size.width > px(0.0) {
            return grid;
        }

        // GPUI discards height hints when it first learns the list width.
        // Restore them after prepaint so the first wheel event can reach unseen rows.
        let list = self.list.clone();
        grid.on_children_prepainted(move |_, _, _| {
            list.clone().with_uniform_item_height(px(CELL));
        })
    }

    pub(super) fn show_initial(&self, index: usize) {
        // The list has no viewport bounds yet, so reveal the saved choice by row.
        let first = (index / COLUMNS + 1).saturating_sub(VISIBLE_ROWS);
        self.list.scroll_to(ListOffset {
            item_ix: first,
            offset_in_item: px(0.0),
        });
    }
}

impl AppearancePicker {
    pub(super) fn focus(&self, handle: &FocusHandle, window: &mut Window, cx: &mut App) {
        if let Some(viewport) = &self.primary.viewport
            && let Some(index) = self.primary.cells.iter().position(|cell| cell == handle)
        {
            viewport.list.scroll_to_reveal_item(index / COLUMNS);
        }
        window.focus(handle, cx);
    }
}

impl Michelle {
    pub(super) fn appearance_grid(
        &self,
        section: &AppearanceGrid,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let grid = div()
            .key_context("SidebarAppearance")
            .relative()
            .w_full()
            .on_key_down(cx.listener(Self::appearance_grid_key_down));
        let selected = section.target.selected(&self.state);
        let Some(viewport) = &section.viewport else {
            return grid.child(self.appearance_row(section, id, 0, selected, cx));
        };
        let grid = viewport.container(grid);
        if section.choices.is_empty() {
            return grid
                .flex()
                .items_center()
                .justify_center()
                .text_color(Theme::current(cx).text_secondary)
                .child(tr!("sidebar.no_icons"));
        }
        grid.child(
            list(
                viewport.list.clone(),
                cx.processor(move |this, index, _, cx| {
                    let Some(picker) = &this.sidebar_ui.appearance else {
                        return div().into_any_element();
                    };
                    this.appearance_row(&picker.primary, id, index, selected, cx)
                        .into_any_element()
                }),
            )
            .size_full(),
        )
        .child(scrollbar::vertical(&viewport.list, &viewport.scrollbar).right(px(-8.0)))
    }

    fn appearance_row(
        &self,
        section: &AppearanceGrid,
        id: &'static str,
        row_index: usize,
        selected: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = Theme::current(cx);
        let target = section.target;
        let mut row = div()
            .flex()
            .w_full()
            .h(px(CELL))
            .when_some(section.viewport.as_ref(), |row, viewport| {
                row.track_focus(&viewport.rows[row_index]).tab_stop(false)
            });
        let columns = section.columns();
        let start = row_index * columns;
        let end = (start + columns).min(section.choices.len());
        for index in start..end {
            let key = section.choices[index];
            let chosen = selected == key;
            let label = if key == DEFAULT_ICON {
                SharedString::from(tr!("common.default"))
            } else if matches!(target, AppearanceTarget::Project(_)) {
                SharedString::from(key)
            } else {
                SharedString::from(color_label(key))
            };
            let cell = div()
                .id((id, index))
                .track_focus(&section.cells[index])
                .tab_index(0)
                .tab_stop(index == 0)
                .h(px(CELL))
                .w(px(CELL * COLUMNS as f32 / columns as f32))
                .flex()
                .items_center()
                .justify_center()
                .tooltip(Tooltip::text(label))
                .rounded(px(7.0))
                .hover(|style| style.bg(theme.fill_soft))
                .focus_visible(|style| style.shadow(vec![sidebar_focus_ring(theme.accent)]))
                .when(chosen, |cell| {
                    cell.bg(theme.selection_neutral)
                        .border_1()
                        .border_color(theme.text_secondary)
                })
                .on_activation(cx, move |this, window, cx| {
                    this.choose_sidebar_appearance(target, key, window, cx)
                });
            row = row.child(match target {
                AppearanceTarget::Folder(_) => {
                    cell.child(sf_icon("folder.fill", 17.0, theme.sidebar_icon_color(key)))
                }
                AppearanceTarget::Project(id) => {
                    let color = if chosen {
                        SidebarGroup::Project(id).icon(&self.state, &theme).1
                    } else {
                        theme.text_secondary
                    };
                    cell.child(icon(key, 18.0, color))
                }
                AppearanceTarget::ProjectColor(_) => {
                    let color = theme.sidebar_icon_color(key);
                    cell.child(
                        div()
                            .size(px(18.0))
                            .rounded_full()
                            .bg(color)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(chosen, |dot| {
                                dot.child(icon(
                                    "checkmark",
                                    12.0,
                                    crate::theme::contrast_text(
                                        color,
                                        gpui::white(),
                                        gpui::black(),
                                    ),
                                ))
                            }),
                    )
                }
            });
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn first_wheel_event_scrolls_before_editing_search(cx: &mut gpui::TestAppContext) {
        struct Grid(IconViewport);

        impl Render for Grid {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.container(div().w(px(CELL * COLUMNS as f32))).child(
                    list(self.0.list.clone(), |_, _, _| {
                        div().w_full().h(px(CELL)).into_any_element()
                    })
                    .size_full(),
                )
            }
        }

        let (grid, cx) = cx.add_window_view(|_, cx| {
            let viewport = IconViewport::new(ICONS.len(), cx);
            viewport.show_initial(0);
            Grid(viewport)
        });
        let state = cx.read_entity(&grid, |view, _| view.0.list.clone());
        cx.simulate_event(gpui::ScrollEvent {
            position: point(px(12.0), px(12.0)),
            delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-CELL))),
            ..Default::default()
        });
        assert_eq!(state.logical_scroll_top().item_ix, 1);
        assert_eq!(
            state.max_offset_for_scrollbar().y,
            px((ICONS.len().div_ceil(COLUMNS) - VISIBLE_ROWS) as f32 * CELL)
        );
    }

    #[gpui::test]
    fn icon_viewport_reveals_saved_choices_and_resets_after_filtering(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let count = ICONS.len();
            let mut viewport = IconViewport::new(count, cx);
            assert_eq!(viewport.list.item_count(), count.div_ceil(COLUMNS));
            viewport.show_initial(COLUMNS * VISIBLE_ROWS - 1);
            assert_eq!(viewport.list.logical_scroll_top().item_ix, 0);
            viewport.show_initial(count - 1);
            assert_eq!(
                viewport.list.logical_scroll_top().item_ix,
                count.div_ceil(COLUMNS) - VISIBLE_ROWS
            );
            viewport.filter(COLUMNS + 1);
            assert_eq!(viewport.list.item_count(), 2);
            assert_eq!(viewport.list.logical_scroll_top().item_ix, 0);
            viewport.filter(0);
            assert_eq!(viewport.list.item_count(), 0);
            viewport.filter(count);
            assert_eq!(viewport.list.item_count(), count.div_ceil(COLUMNS));
        });
    }
}
