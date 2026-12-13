//! The workspace picker renders the shared project snapshot, filtered by its query.
use super::*;

struct WorktreeRow {
    branch: SharedString,
    path: SharedString,
    checked: bool,
}

pub(super) struct WorktreeList {
    pub(super) failed: bool,
    rows: Rc<Vec<WorktreeRow>>,
    pub(super) first: usize,
    list: ListState,
    scrollbar: Rc<ScrollbarState>,
}

impl WorktreeList {
    pub(super) fn new() -> Self {
        Self {
            failed: false,
            rows: Rc::default(),
            first: 0,
            list: ListState::new(0, ListAlignment::Top, px(100.0)),
            scrollbar: ScrollbarState::new(),
        }
    }

    /// The fixed choices precede the filtered, virtualized worktrees.
    pub(super) fn update(&mut self, results: &[CommandPaletteItem], selected: usize) {
        self.first = results.partition_point(|item| item.section == PaletteSection::Workspace);
        self.rows = Rc::new(
            results[self.first..]
                .iter()
                .map(|item| WorktreeRow {
                    branch: item.label.clone().into(),
                    path: item.detail.clone().unwrap_or_default().into(),
                    checked: item.icon == PaletteIcon::Choice(true),
                })
                .collect(),
        );
        self.list
            .reset_with_uniform_height(self.rows.len(), px(RESULT_ROW_HEIGHT));
        self.reveal(selected);
    }

    pub(super) fn reveal(&self, selected: usize) {
        if let Some(index) = selected
            .checked_sub(self.first)
            .filter(|i| *i < self.rows.len())
        {
            self.list.scroll_to_reveal_item(index);
        }
    }

    pub(super) fn scroll_list(&self) -> Option<ListState> {
        (!self.rows.is_empty()).then(|| self.list.clone())
    }

    pub(super) fn height(&self, available: f32) -> f32 {
        if self.failed {
            RESULT_ROW_HEIGHT
        } else if self.rows.is_empty() {
            0.0
        } else {
            SECTION_HEADER_HEIGHT
                + (self.rows.len() as f32 * RESULT_ROW_HEIGHT)
                    .min((available - SECTION_HEADER_HEIGHT).max(0.0))
        }
    }

    pub(super) fn render(
        &self,
        height: f32,
        selected: usize,
        cx: &Context<Michelle>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        if self.failed {
            return div()
                .px(px(10.0))
                .h(px(RESULT_ROW_HEIGHT))
                .flex()
                .items_center()
                .text_style(TextStyle::CALL_OUT)
                .text_color(theme.text_secondary)
                .child(tr!("command_palette.worktrees_failed"))
                .into_any_element();
        }
        let list_height = (height - SECTION_HEADER_HEIGHT).max(0.0);
        let rows = self.rows.clone();
        let first = self.first;
        let owner = cx.entity().downgrade();
        div()
            .child(SearchPalette::heading(
                PaletteSection::Worktrees.label(),
                &theme,
            ))
            .child(
                div()
                    .relative()
                    .w_full()
                    .map(|body| SearchPalette::viewport(body, list_height))
                    .child(
                        list(self.list.clone(), move |index, _, _| {
                            let Some(row) = rows.get(index) else {
                                return div().into_any_element();
                            };
                            let index = first + index;
                            let hover = owner.clone();
                            let select = owner.clone();
                            let snapshot = rows.clone();
                            SearchPalette::row(
                                ("workspace-worktree-row", index),
                                row.branch.clone(),
                                selected == index,
                                &theme,
                            )
                            .map(SearchPalette::clip_row)
                            .checkmark_at_start()
                            .selected(row.checked)
                            .tooltip(Tooltip::text(row.path.clone()))
                            .on_highlight(move |_, _, cx| {
                                let _ = hover.update(cx, |this, cx| {
                                    this.set_command_palette_selection(index, cx)
                                });
                            })
                            .on_click(move |_, window, cx| {
                                let _ = select.update(cx, |this, cx| {
                                    if Rc::ptr_eq(&snapshot, &this.command_palette.worktrees.rows) {
                                        this.execute_command_palette_selection(
                                            Some(index),
                                            window,
                                            cx,
                                        );
                                    }
                                });
                                cx.stop_propagation();
                            })
                            .into_any_element()
                        })
                        .size_full()
                        .pb(px(SearchPalette::INSET)),
                    )
                    .child(scrollbar::vertical(&self.list, &self.scrollbar).h(px(list_height))),
            )
            .into_any_element()
    }
}

impl Michelle {
    pub(in crate::app) fn refresh_open_worktree_picker(&mut self, cx: &mut Context<Self>) {
        if !self.command_palette.showing_options(OptionMenu::Workspace) {
            return;
        }
        let query = self.command_palette.search.read(cx).content().to_owned();
        let preserve = !query.is_empty() || self.command_palette.selected != 0;
        self.refresh_command_palette_results(&query, preserve, cx);
        cx.notify();
    }
}
