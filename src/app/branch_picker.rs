//! Branch browsing and creation inside the command palette.
use super::command_palette::{self, PalettePicker};
use super::*;
use crate::git_branch::BranchEntry;
use crate::ui::{ActivationExt, IconSize, SearchPalette, SfSymbol, StyledTypography, TextStyle};
pub(super) mod model;

fn branch_picker_enabled(session: Option<&AgentSession>, operation_pending: bool) -> bool {
    !operation_pending && session.is_some_and(|session| !session.is_busy())
}

fn selected_branch(workspace: &SessionWorkspace, snapshot: &BranchSnapshot) -> String {
    match workspace {
        SessionWorkspace::Local => snapshot.display_branch(),
        SessionWorkspace::NewWorktree { base_branch, .. } => base_branch
            .as_deref()
            .or(snapshot.default_branch.as_deref())
            .or_else(|| snapshot.display_branch()),
        SessionWorkspace::Worktree { branch, .. } => snapshot.current.as_deref().or(Some(branch)),
    }
    .map(str::to_owned)
    .unwrap_or_else(|| tr!("branches.detached_head"))
}

/// Keyboard navigation skips unavailable branches. The final index represents
/// the fixed creation row, which is outside the scrolling list.
#[derive(Default)]
struct BranchRows {
    entries: Vec<BranchEntry>,
    selectable: Vec<usize>,
    selected: String,
}

impl BranchRows {
    fn new(snapshot: &BranchSnapshot, workspace: &SessionWorkspace, query: &str) -> Self {
        let selected = selected_branch(workspace, snapshot);
        let entries = model::visible_branch_entries(&snapshot.branches, &selected, query);
        let choosing_base = matches!(workspace, SessionWorkspace::NewWorktree { .. });
        let selectable = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| choosing_base || !entry.checked_out_elsewhere)
            .map(|(index, _)| index)
            .chain((!choosing_base).then_some(entries.len()))
            .collect();
        Self {
            entries,
            selectable,
            selected,
        }
    }

    fn can_create(&self) -> bool {
        self.selectable.last() == Some(&self.entries.len())
    }

    fn next(&self, current: usize, delta: isize) -> Option<usize> {
        let position = self.selectable.binary_search(&current).ok()?;
        let next = command_palette::next_selection_index(position, self.selectable.len(), delta)?;
        Some(self.selectable[next])
    }
}

pub(super) struct BranchPickerUi {
    pub(super) search: Entity<TextInput>,
    pub(super) create_input: Entity<TextInput>,
    session: Option<Uuid>,
    creating: bool,
    highlight: Option<usize>,
    list_state: ListState,
    scrollbar: Rc<ScrollbarState>,
    rows: Rc<BranchRows>,
}

impl BranchPickerUi {
    pub(super) fn new(
        search: Entity<TextInput>,
        create_input: Entity<TextInput>,
        list_state: ListState,
    ) -> Self {
        Self {
            search,
            create_input,
            session: None,
            creating: false,
            highlight: None,
            list_state,
            scrollbar: ScrollbarState::new(),
            rows: Rc::default(),
        }
    }

    pub(super) fn scroll_list(&self) -> Option<ListState> {
        (!self.creating && !self.rows.entries.is_empty()).then(|| self.list_state.clone())
    }

    fn input(&self) -> &Entity<TextInput> {
        if self.creating {
            &self.create_input
        } else {
            &self.search
        }
    }

    fn replace_rows(&mut self, rows: BranchRows, preserve_selection: bool) {
        let previous = &self.rows;
        let restored = self
            .highlight
            .filter(|_| preserve_selection)
            .and_then(|index| {
                if index == previous.entries.len() {
                    return rows.can_create().then_some(rows.entries.len());
                }
                let name = &previous.entries.get(index)?.name;
                rows.selectable.iter().copied().find(|&index| {
                    rows.entries
                        .get(index)
                        .is_some_and(|entry| &entry.name == name)
                })
            });
        self.highlight = restored.or_else(|| rows.selectable.first().copied());
        if !preserve_selection || previous.entries != rows.entries {
            self.list_state
                .reset_with_uniform_height(rows.entries.len(), px(SearchPalette::ROW_HEIGHT));
            if let Some(index) = self.highlight.filter(|&index| index < rows.entries.len()) {
                self.list_state.scroll_to_reveal_item(index);
            }
        }
        self.rows = Rc::new(rows);
    }
}

impl Michelle {
    pub(super) fn current_branch_snapshot(&self) -> Option<&BranchSnapshot> {
        let path = self.selected_workspace_path()?;
        self.branches
            .visible_snapshot
            .as_ref()
            .filter(|(workspace, _)| workspace == path)
            .map(|(_, snapshot)| snapshot.as_ref())
    }

    pub(super) fn can_choose_branch(&self) -> bool {
        branch_picker_enabled(self.selected_session(), self.branches.operation_pending)
            && self
                .selected_project()
                .is_some_and(|project| !project.is_projectless())
            && self.current_branch_snapshot().is_some()
    }

    pub(super) fn toggle_branch_picker_action(
        &mut self,
        _: &crate::ToggleBranchPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_palette_picker(PalettePicker::Branches, window, cx);
    }

    pub(super) fn render_branch_selector(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.selected_project()
            .filter(|project| !project.is_projectless())?;
        let path = self.selected_workspace_path()?.to_path_buf();
        let snapshot = self.branch_snapshot_for_workspace(&path, cx)?;
        let session = self.selected_session()?;
        let enabled = branch_picker_enabled(Some(session), self.branches.operation_pending);
        Some(
            MenuChip::new("workspace-branch")
                .text_style(TextStyle::CAPTION_2)
                .icon("arrow.triangle.branch", Theme::current(cx).text_secondary)
                .label(if self.branches.operation_pending {
                    tr!("branches.switching")
                } else {
                    selected_branch(&session.workspace, &snapshot)
                })
                .caret(false)
                .disabled(!enabled)
                .track_focus(&self.composer_ui.branch_focus)
                .tab_stop(enabled)
                .selected(self.command_palette.showing_picker(PalettePicker::Branches))
                .on_activation(cx, |this, window, cx| {
                    this.toggle_palette_picker(PalettePicker::Branches, window, cx);
                })
                .max_w(px(210.0))
                .into_any_element(),
        )
    }

    pub(super) fn prepare_branch_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_picker_ui.session = self.state.selected_session;
        self.branch_picker_ui.creating = false;
        self.branch_picker_ui
            .search
            .update(cx, |input, cx| input.clear(cx));
        self.refresh_branch_picker_rows(false, cx);
        self.refresh_selected_branch_snapshot(cx);
        self.focus_branch_input(window, cx);
    }

    fn focus_branch_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let creating = self.branch_picker_ui.creating;
        let focus = self.branch_picker_ui.input().read(cx).focus();
        crate::ui::focus_dialog_input(window, cx, focus, move |this, _| {
            this.command_palette.showing_picker(PalettePicker::Branches)
                && this.branch_picker_ui.creating == creating
        });
    }

    fn refresh_branch_picker_rows(&mut self, preserve_selection: bool, cx: &mut Context<Self>) {
        if !self.command_palette.showing_picker(PalettePicker::Branches) {
            return;
        }
        let rows = match (self.current_branch_snapshot(), self.selected_session()) {
            (Some(snapshot), Some(session))
                if Some(session.id) == self.branch_picker_ui.session =>
            {
                BranchRows::new(
                    snapshot,
                    &session.workspace,
                    self.branch_picker_ui.search.read(cx).content(),
                )
            }
            _ => BranchRows::default(),
        };
        self.branch_picker_ui.replace_rows(rows, preserve_selection);
        cx.notify();
    }

    fn move_branch_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let picker = &mut self.branch_picker_ui;
        if !picker.creating
            && let Some(index) = picker
                .highlight
                .and_then(|index| picker.rows.next(index, delta))
        {
            picker.highlight = Some(index);
            if index < picker.rows.entries.len() {
                picker.list_state.scroll_to_reveal_item(index);
            }
            cx.notify();
        }
    }

    fn back_from_branches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.branch_picker_ui.creating {
            self.branch_picker_ui.creating = false;
            self.focus_branch_input(window, cx);
            cx.notify();
        } else {
            self.dismiss_command_palette(window, cx);
        }
    }

    fn confirm_branch_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.branch_picker_ui.session != self.state.selected_session || !self.can_choose_branch()
        {
            return;
        }
        let picker = &self.branch_picker_ui;
        let close = if picker.creating {
            let name = picker.create_input.read(cx).content().trim().to_owned();
            self.create_workspace_branch(name, cx)
        } else if let Some(index) = picker.highlight {
            if picker.rows.selectable.binary_search(&index).is_err() {
                return;
            }
            if let Some(entry) = picker.rows.entries.get(index) {
                self.choose_workspace_branch(entry.name.clone(), cx)
            } else if picker.rows.can_create() && self.can_begin_branch_creation() {
                self.branch_picker_ui.creating = true;
                self.branch_picker_ui
                    .create_input
                    .update(cx, |input, cx| input.clear(cx));
                self.focus_branch_input(window, cx);
                cx.notify();
                false
            } else {
                false
            }
        } else {
            false
        };
        if close {
            self.close_command_palette(window, cx);
        }
    }

    pub(super) fn render_palette_branches(
        &self,
        max_height: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let picker = &self.branch_picker_ui;
        let theme = Theme::current(cx);
        let scope = if picker.creating {
            tr!("command_palette.new_branch")
        } else {
            tr!("branches.title")
        };
        let card = SearchPalette::new(picker.input().clone())
            .scope(scope)
            .build_window(&theme)
            .id("branch-palette")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_action(
                cx.listener(|this, _: &command_palette::Dismiss, window, cx| {
                    this.back_from_branches(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &command_palette::Back, window, cx| {
                if this.branch_picker_ui.input().read(cx).content().is_empty() {
                    this.back_from_branches(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|this, _: &command_palette::Confirm, window, cx| {
                    this.confirm_branch_choice(window, cx);
                }),
            );
        if picker.creating {
            return card
                .key_context("CommandPalette")
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .text_style(TextStyle::CALL_OUT)
                        .text_color(theme.text_secondary)
                        .child(tr!("branches.create_hint")),
                )
                .into_any_element();
        }
        let rows = picker.rows.clone();
        let highlight = picker.highlight;
        let count = rows.entries.len();
        let create = rows.can_create().then(|| {
            let current = rows.clone();
            SearchPalette::row(
                "create-workspace-branch",
                tr!("branches.create_and_checkout_ellipsis"),
                highlight == Some(count),
                &theme,
            )
            .leading(SfSymbol::new("plus").size(IconSize::Small))
            .trailing(SearchPalette::submenu_chevron())
            .on_highlight(cx.listener(move |this, _, _, cx| {
                if this.branch_picker_ui.highlight != Some(count) {
                    this.branch_picker_ui.highlight = Some(count);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if Rc::ptr_eq(&current, &this.branch_picker_ui.rows) {
                    this.branch_picker_ui.highlight = Some(count);
                    this.confirm_branch_choice(window, cx);
                }
            }))
        });
        let available = max_height
            - SearchPalette::HEADER_HEIGHT
            - SearchPalette::INSET
            - if create.is_some() {
                SearchPalette::ROW_HEIGHT
            } else {
                0.0
            };
        let body = if count == 0 {
            div()
                .h(px(64.0))
                .flex()
                .items_center()
                .justify_center()
                .text_style(TextStyle::CALL_OUT)
                .text_color(theme.text_faint)
                .child(tr!("branches.none_found"))
                .into_any_element()
        } else {
            let owner = cx.entity().downgrade();
            let height = SearchPalette::results_height(count, available);
            let at_bottom = create.is_none();
            div()
                .id("branch-picker-list")
                .relative()
                .w_full()
                .map(|body| {
                    if at_bottom {
                        SearchPalette::viewport(body, height)
                    } else {
                        body.h(px(height))
                    }
                })
                .child(
                    list(picker.list_state.clone(), move |index, _, _| {
                        let Some(branch) = rows.entries.get(index) else {
                            return div().into_any_element();
                        };
                        let row = SearchPalette::row(
                            ("branch-row", index),
                            SharedString::from(branch.name.clone()),
                            highlight == Some(index),
                            &theme,
                        )
                        .when(at_bottom, SearchPalette::clip_row)
                        .selected(branch.name == rows.selected)
                        .checkmark_at_start();
                        if branch.checked_out_elsewhere && rows.can_create() {
                            return row
                                .disabled(true)
                                .trailing(SfSymbol::new("lock").size(IconSize::Small))
                                .tooltip(Tooltip::text(tr!("branches.checked_out_elsewhere")))
                                .into_any_element();
                        }
                        let hover = owner.clone();
                        let select = owner.clone();
                        let current = rows.clone();
                        row.on_highlight(move |_, _, cx| {
                            let _ = hover.update(cx, |this, cx| {
                                if this.branch_picker_ui.highlight != Some(index) {
                                    this.branch_picker_ui.highlight = Some(index);
                                    cx.notify();
                                }
                            });
                        })
                        .on_click(move |_, window, cx| {
                            let _ = select.update(cx, |this, cx| {
                                if Rc::ptr_eq(&current, &this.branch_picker_ui.rows) {
                                    this.branch_picker_ui.highlight = Some(index);
                                    this.confirm_branch_choice(window, cx);
                                }
                            });
                        })
                        .into_any_element()
                    })
                    .size_full()
                    .pt(px(SearchPalette::RESULTS_GAP))
                    .when(at_bottom, |list| list.pb(px(SearchPalette::INSET))),
                )
                .child(scrollbar::vertical(&picker.list_state, &picker.scrollbar).h(px(height)))
                .into_any_element()
        };
        Self::bind_palette_navigation(card, Self::move_branch_selection, cx)
            .on_action(
                cx.listener(|this, _: &command_palette::OpenSubmenu, window, cx| {
                    let picker = &this.branch_picker_ui;
                    let input = picker.search.read(cx);
                    if picker.rows.can_create()
                        && picker.highlight == Some(picker.rows.entries.len())
                        && input.selected_range().is_empty()
                        && input.cursor() == input.content().len()
                    {
                        this.confirm_branch_choice(window, cx);
                    } else {
                        cx.propagate();
                    }
                }),
            )
            .child(body)
            .children(create)
            .into_any_element()
    }
}

pub(super) fn subscribe_search(search: &Entity<TextInput>, cx: &mut Context<Michelle>) {
    cx.subscribe(search, |this, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Edited) {
            this.refresh_branch_picker_rows(false, cx);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> BranchSnapshot {
        BranchSnapshot {
            repository: PathBuf::from("project"),
            current: Some("main".into()),
            detached_head: None,
            default_branch: Some("release".into()),
            branches: ["feature", "main", "release"]
                .into_iter()
                .map(|name| BranchEntry {
                    name: name.into(),
                    checked_out_elsewhere: name == "feature",
                })
                .collect(),
            additions: 0,
            deletions: 0,
        }
    }

    #[test]
    fn branch_navigation_skips_unavailable_rows_and_includes_creation() {
        let rows = BranchRows::new(&snapshot(), &SessionWorkspace::Local, "");
        assert_eq!(rows.selected, "main");
        assert_eq!(rows.entries[0].name, "main");
        assert_eq!(rows.selectable, [0, 2, 3]);
        assert_eq!(rows.next(0, 1), Some(2));
        assert_eq!(rows.next(0, -1), Some(3));
        assert_eq!(rows.next(3, 1), Some(0));
        assert!(rows.can_create());
        let filtered = BranchRows::new(&snapshot(), &SessionWorkspace::Local, "unlisted");
        assert!(filtered.entries.is_empty());
        assert_eq!(filtered.selectable, [0]);
        assert!(filtered.can_create());
    }

    #[test]
    fn planned_worktree_accepts_busy_branches_as_bases_and_never_offers_creation() {
        let workspace = SessionWorkspace::NewWorktree {
            base_branch: None,
            name: None,
        };
        let rows = BranchRows::new(&snapshot(), &workspace, "");
        assert_eq!(rows.selected, "release");
        assert_eq!(rows.selectable, [0, 1, 2]);
        assert!(!rows.can_create());
        let workspace = SessionWorkspace::NewWorktree {
            name: None,
            base_branch: Some("feature".into()),
        };
        let rows = BranchRows::new(&snapshot(), &workspace, "fea");
        assert_eq!(rows.entries[0].name, rows.selected);
        assert!(rows.entries[0].checked_out_elsewhere);
        assert_eq!(rows.next(0, 1), Some(0));
        assert!(!BranchRows::new(&snapshot(), &workspace, "unlisted").can_create());
    }

    #[gpui::test]
    fn refreshing_branches_preserves_the_highlight_by_name(cx: &mut gpui::TestAppContext) {
        let (input, _) = cx.add_window_view(TextInput::new);
        let mut picker = BranchPickerUi::new(
            input.clone(),
            input,
            ListState::new(0, ListAlignment::Top, px(100.0)),
        );
        let mut repo = snapshot();
        picker.replace_rows(BranchRows::new(&repo, &SessionWorkspace::Local, ""), false);
        picker.highlight = Some(2);
        repo.branches.remove(0);
        picker.replace_rows(BranchRows::new(&repo, &SessionWorkspace::Local, ""), true);
        assert_eq!(picker.highlight, Some(1));
        assert_eq!(picker.rows.entries[1].name, "release");
        picker.replace_rows(
            BranchRows::new(&repo, &SessionWorkspace::Local, "main"),
            false,
        );
        assert_eq!(picker.highlight, Some(0));
    }

    #[test]
    fn branch_picker_cannot_bypass_busy_or_pending_state() {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        assert!(!branch_picker_enabled(None, false));
        assert!(branch_picker_enabled(Some(&session), false));
        assert!(!branch_picker_enabled(Some(&session), true));

        session.status = SessionStatus::Working;
        assert!(!branch_picker_enabled(Some(&session), false));
        session.status = SessionStatus::Connecting;
        assert!(!branch_picker_enabled(Some(&session), false));

        session.status = SessionStatus::Idle;
        session.workspace = SessionWorkspace::NewWorktree {
            base_branch: None,
            name: None,
        };
        assert!(branch_picker_enabled(Some(&session), false));
    }
}
