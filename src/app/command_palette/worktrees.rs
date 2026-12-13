//! Worktrees are discovered on the daemon host each time the workspace picker opens.
use super::*;
use michelle_protocol::git::WorktreeEntry;

struct WorktreeRow {
    branch: SharedString,
    path: SharedString,
    checked: bool,
}

pub(super) struct WorktreeList {
    generation: u64,
    pub(super) entries: Vec<WorktreeEntry>,
    status: Option<String>,
    rows: Rc<Vec<WorktreeRow>>,
    pub(super) first: usize,
    list: ListState,
    scrollbar: Rc<ScrollbarState>,
}

impl WorktreeList {
    pub(super) fn new() -> Self {
        Self {
            generation: 0,
            entries: Vec::new(),
            status: None,
            rows: Rc::default(),
            first: 0,
            list: ListState::new(0, ListAlignment::Top, px(100.0)),
            scrollbar: ScrollbarState::new(),
        }
    }

    /// The two fixed choices precede the filtered, virtualized worktrees.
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
            .reset_with_uniform_height(self.rows.len(), px(CONTENT_RESULT_ROW_HEIGHT));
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
        if self.status.is_some() {
            RESULT_ROW_HEIGHT
        } else if self.rows.is_empty() {
            0.0
        } else {
            SECTION_HEADER_HEIGHT
                + (self.rows.len() as f32 * CONTENT_RESULT_ROW_HEIGHT)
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
        if let Some(status) = &self.status {
            return div()
                .px(px(10.0))
                .h(px(RESULT_ROW_HEIGHT))
                .flex()
                .items_center()
                .text_style(TextStyle::CALL_OUT)
                .text_color(theme.text_secondary)
                .child(status.clone())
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
                            let highlighted = selected == index;
                            let detail_color = if highlighted {
                                theme.menu_selection.foreground
                            } else {
                                theme.text_tertiary
                            };
                            let content = div()
                                .min_w_0()
                                .w_full()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .child(
                                    div()
                                        .truncate()
                                        .text_style(TextStyle::BODY)
                                        .child(row.branch.clone()),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_ellipsis_start()
                                        .text_style(TextStyle::CALL_OUT)
                                        .text_color(detail_color)
                                        .child(row.path.clone()),
                                );
                            let hover = owner.clone();
                            let select = owner.clone();
                            let snapshot = rows.clone();
                            SearchPalette::row(
                                ("workspace-worktree-row", index),
                                content,
                                highlighted,
                                &theme,
                            )
                            .map(SearchPalette::clip_row)
                            .h(px(CONTENT_RESULT_ROW_HEIGHT))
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
    pub(super) fn load_palette_worktrees(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.command_palette.worktrees;
        state.generation = state.generation.wrapping_add(1);
        let generation = state.generation;
        state.entries.clear();
        state.status = None;
        if !self.can_configure_workspace() {
            return;
        }
        let Some(project) = self.selected_project() else {
            return;
        };
        let project_path = project.path.clone();
        let session_id = self.state.selected_session;
        self.command_palette.worktrees.status = Some(tr!("command_palette.loading_worktrees"));
        let client = michelle_client::WorkspaceClient::new(self.daemon.client());
        cx.spawn(async move |owner, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    client.request(michelle_client::WorkspaceOperation::ListWorktrees {
                        project_path,
                    })
                })
                .await;
            let _ = owner.update(cx, |this, cx| {
                if this.command_palette.worktrees.generation != generation
                    || !this.command_palette.is_open()
                    || this.command_palette.view
                        != CommandPaletteView::Options(OptionMenu::Workspace)
                    || this.state.selected_session != session_id
                {
                    return;
                }
                let state = &mut this.command_palette.worktrees;
                if let Ok(michelle_client::WorkspaceResult::Worktrees { entries }) = result {
                    state.entries = entries;
                    state.status = None;
                } else {
                    state.status = Some(tr!("command_palette.worktrees_failed"));
                }
                let query = this.command_palette.search.read(cx).content().to_owned();
                let preserve = !query.is_empty() || this.command_palette.selected != 0;
                this.refresh_command_palette_results(&query, preserve, cx);
                cx.notify();
            });
        })
        .detach();
    }
}
