//! Searchable project picker shared by the empty chat greeting and the command palette.
use super::command_palette::{self, PalettePicker};
use super::*;
use crate::ui::{IconSize, SearchPalette, SfSymbol};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Matcher, Utf32Str};

pub(super) mod model;
use model::{ProjectPickerRow, group_project_entries, project_row_index, visible_project_entries};

pub(in crate::app) struct ProjectPickerUi {
    pub(in crate::app) search: Entity<TextInput>,
    pub(in crate::app) list_state: ListState,
    scrollbar: Rc<ScrollbarState>,
    rows: Vec<ProjectPickerRow>,
    actions: Vec<ProjectPickerAction>,
    highlight: usize,
}

impl ProjectPickerUi {
    pub(in crate::app) fn new(search: Entity<TextInput>, list_state: ListState) -> Self {
        Self {
            search,
            list_state,
            scrollbar: ScrollbarState::new(),
            rows: Vec::new(),
            actions: Vec::new(),
            highlight: 0,
        }
    }
}

const PROJECT_PICKER_VISIBLE_ROWS: usize = 11;

/// Selectable rows in display order, followed by the two pinned actions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProjectPickerAction {
    Select(Uuid),
    NewProject,
    NoProject,
}

impl Michelle {
    pub(super) fn can_choose_project(&self) -> bool {
        super::render::can_choose_project(self.selected_session(), self.state.selected_project)
    }

    pub(super) fn open_project_picker_action(
        &mut self,
        _: &crate::OpenProjectPicker,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_palette_picker(PalettePicker::Projects, window, cx);
    }

    pub(super) fn prepare_project_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.project_picker_ui
            .search
            .update(cx, |input, cx| input.clear(cx));
        self.refresh_project_picker_rows(cx);
        let focus = self.project_picker_ui.search.read(cx).focus();
        crate::ui::focus_dialog_input(window, cx, focus, |this, _| {
            this.command_palette.showing_picker(PalettePicker::Projects)
        });
    }

    fn refresh_project_picker_rows(&mut self, cx: &mut Context<Self>) {
        if !self.command_palette.showing_picker(PalettePicker::Projects) {
            return;
        }
        let picker = &mut self.project_picker_ui;
        let entries = visible_project_entries(
            &self.state,
            picker.search.read(cx).content(),
            &mut self.project_picker.matcher,
        );
        picker.rows = group_project_entries(entries, &self.state.sidebar_project_groups);
        picker.actions = picker
            .rows
            .iter()
            .filter_map(ProjectPickerRow::project_id)
            .map(ProjectPickerAction::Select)
            .chain([
                ProjectPickerAction::NewProject,
                ProjectPickerAction::NoProject,
            ])
            .collect();
        picker.highlight = 0;
        picker
            .list_state
            .reset_with_uniform_height(picker.rows.len(), px(SearchPalette::ROW_HEIGHT));
        cx.notify();
    }

    fn move_project_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let picker = &mut self.project_picker_ui;
        if let Some(next) =
            command_palette::next_selection_index(picker.highlight, picker.actions.len(), delta)
        {
            picker.highlight = next;
            if let Some(row) = project_row_index(&picker.rows, next) {
                picker.list_state.scroll_to_reveal_item(row);
            }
            cx.notify();
        }
    }

    fn confirm_project_choice(
        &mut self,
        action: ProjectPickerAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_command_palette(window, cx);
        if self.can_choose_project() {
            self.apply_project_picker_action(action, cx);
        }
    }

    fn project_choice_row(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        action: ProjectPickerAction,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> crate::ui::SelectableRow {
        let picker = &self.project_picker_ui;
        let selected = match action {
            ProjectPickerAction::Select(id) => self.state.selected_project == Some(id),
            ProjectPickerAction::NoProject => {
                self.selected_project().is_some_and(Project::is_projectless)
            }
            ProjectPickerAction::NewProject => false,
        };
        SearchPalette::row(
            id,
            label.into(),
            picker.actions.get(picker.highlight) == Some(&action),
            theme,
        )
        .checkmark_at_start()
        .selected(selected)
        .on_highlight(cx.listener(move |this, _, _, cx| {
            let picker = &mut this.project_picker_ui;
            if let Some(index) = picker
                .actions
                .iter()
                .position(|candidate| *candidate == action)
            {
                picker.highlight = index;
                cx.notify();
            }
        }))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.confirm_project_choice(action, window, cx);
        }))
    }

    pub(super) fn render_palette_projects(
        &self,
        max_height: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = Theme::current(cx);
        let picker = &self.project_picker_ui;
        let rows = if picker.rows.is_empty() {
            div()
                .h(px(64.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_style(TextStyle::CALL_OUT)
                .text_color(theme.text_faint)
                .child(tr!("project.none_found"))
                .into_any_element()
        } else {
            let footer = 2.0 * SearchPalette::ROW_HEIGHT + 9.0;
            let available =
                max_height - SearchPalette::HEADER_HEIGHT - SearchPalette::INSET - footer;
            let height = SearchPalette::results_height(
                picker.rows.len().min(PROJECT_PICKER_VISIBLE_ROWS),
                available,
            );
            div()
                .id("project-picker-list")
                .relative()
                .w_full()
                .h(px(height))
                .flex_none()
                .child(
                    list(
                        picker.list_state.clone(),
                        cx.processor(move |this, index: usize, _, cx| {
                            match &this.project_picker_ui.rows[index] {
                                ProjectPickerRow::Header(name) => {
                                    SearchPalette::heading(name.clone(), &theme).into_any_element()
                                }
                                ProjectPickerRow::Project(id, name) => this
                                    .project_choice_row(
                                        SharedString::from(format!("project-row-{id}")),
                                        name.clone(),
                                        ProjectPickerAction::Select(*id),
                                        &theme,
                                        cx,
                                    )
                                    .into_any_element(),
                            }
                        }),
                    )
                    .size_full()
                    .pt(px(SearchPalette::RESULTS_GAP)),
                )
                .child(scrollbar::vertical(&picker.list_state, &picker.scrollbar))
                .into_any_element()
        };
        let card = SearchPalette::new(picker.search.clone())
            .scope(
                tr!("command_palette.choose_project")
                    .trim_end_matches('…')
                    .to_owned(),
            )
            .build_window(&theme)
            .id("project-picker")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_action(
                cx.listener(|this, _: &command_palette::Dismiss, window, cx| {
                    this.dismiss_command_palette(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &command_palette::Back, window, cx| {
                if this.project_picker_ui.search.read(cx).content().is_empty() {
                    this.dismiss_command_palette(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(
                cx.listener(|this, _: &command_palette::Confirm, window, cx| {
                    let picker = &this.project_picker_ui;
                    if let Some(&action) = picker.actions.get(picker.highlight) {
                        this.confirm_project_choice(action, window, cx);
                    }
                }),
            );
        Self::bind_palette_navigation(card, Self::move_project_selection, cx)
            .child(rows)
            .child(div().mx(px(6.0)).my(px(4.0)).h(px(1.0)).bg(theme.border))
            .child(
                self.project_choice_row(
                    "project-picker-new",
                    tr!("project.new_project"),
                    ProjectPickerAction::NewProject,
                    &theme,
                    cx,
                )
                .leading(SfSymbol::new("folder.badge.plus").size(IconSize::Small)),
            )
            .child(
                self.project_choice_row(
                    "project-picker-none",
                    tr!("project.no_project"),
                    ProjectPickerAction::NoProject,
                    &theme,
                    cx,
                )
                .leading(SfSymbol::new("xmark").size(IconSize::Small)),
            )
            .into_any_element()
    }
}

pub(super) fn subscribe_search(search: &Entity<TextInput>, cx: &mut Context<Michelle>) {
    cx.subscribe(search, |this, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Edited) {
            this.refresh_project_picker_rows(cx);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use michelle_client::persistence::SidebarProjectGroup;

    use super::*;

    fn project(name: &str) -> Project {
        Project::from_path(PathBuf::from("/work").join(name))
    }

    fn names(entries: &[(Uuid, SharedString)]) -> Vec<&str> {
        entries.iter().map(|(_, name)| name.as_ref()).collect()
    }

    #[test]
    fn project_picker_lists_the_current_project_first() {
        let mut state = PersistedState::empty();
        state.projects = vec![project("before.town"), project("wikis"), project("crow")];
        state.selected_project = Some(state.projects[1].id);
        let mut matcher = Matcher::new(nucleo_matcher::Config::DEFAULT);
        let entries = visible_project_entries(&state, "", &mut matcher);
        assert_eq!(names(&entries), vec!["wikis", "before.town", "crow"]);
    }

    #[test]
    fn project_picker_query_keeps_fuzzy_matches_best_first() {
        let mut state = PersistedState::empty();
        state.projects = vec![
            project("crow-companion"),
            project("speech-to-subtitle"),
            project("crow"),
            project("michelle-crow-sync"),
        ];
        let mut matcher = Matcher::new(nucleo_matcher::Config::DEFAULT);
        let entries = visible_project_entries(&state, "  CROW ", &mut matcher);
        // Every match survives, the exact name ranks above its longer
        // namesakes, and the non-matching project is gone.
        assert_eq!(
            names(&entries),
            vec!["crow", "crow-companion", "michelle-crow-sync"]
        );

        let entries = visible_project_entries(&state, "sts", &mut matcher);
        assert_eq!(names(&entries), vec!["speech-to-subtitle"]);

        assert!(visible_project_entries(&state, "zzz", &mut matcher).is_empty());
    }

    #[test]
    fn project_picker_ties_keep_the_unfiltered_order() {
        let mut state = PersistedState::empty();
        state.projects = vec![project("alpha-one"), project("alpha-two")];
        state.selected_project = Some(state.projects[1].id);
        let mut matcher = Matcher::new(nucleo_matcher::Config::DEFAULT);
        // The current project leads ties the same way it leads the full list.
        let entries = visible_project_entries(&state, "alpha", &mut matcher);
        assert_eq!(names(&entries), vec!["alpha-two", "alpha-one"]);
    }

    #[test]
    fn project_picker_matches_group_and_project_words() {
        let mut state = PersistedState::empty();
        state.projects = vec![project("frontend"), project("backend"), project("frontend")];
        let projects = &state.projects;
        state.sidebar_project_groups = vec![SidebarProjectGroup {
            id: Uuid::new_v4(),
            name: "geoportal".into(),
            projects: vec![projects[0].id, projects[1].id],
            collapsed: true,
        }];
        let mut matcher = Matcher::new(nucleo_matcher::Config::DEFAULT);

        for query in ["geo front", "FRONT GEO"] {
            let entries = visible_project_entries(&state, query, &mut matcher);
            assert_eq!(entries[0].0, projects[0].id);
            assert_eq!(names(&entries), vec!["frontend"]);
            assert_eq!(
                group_project_entries(entries, &state.sidebar_project_groups),
                vec![
                    ProjectPickerRow::Header("geoportal".into()),
                    ProjectPickerRow::Project(projects[0].id, "frontend".into()),
                ]
            );
        }

        let entries = visible_project_entries(&state, "geo", &mut matcher);
        assert_eq!(names(&entries), vec!["backend", "frontend"]);

        let entries = visible_project_entries(&state, "frontend", &mut matcher);
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|(id, _)| *id == projects[2].id));

        state.sidebar_project_groups[0].name = "Maps".into();
        let project_id = state.projects[0].id;
        assert!(state.rename_project_for_display(project_id, "Browser"));
        assert!(visible_project_entries(&state, "geo front", &mut matcher).is_empty());
        let entries = visible_project_entries(&state, "maps browser", &mut matcher);
        assert_eq!(entries, vec![(project_id, "Browser".into())]);
    }

    #[test]
    fn project_picker_groups_projects_and_skips_headers_for_actions() {
        let mut state = PersistedState::empty();
        state.projects = vec![
            project("loose"),
            project("web"),
            project("cli"),
            project("web"),
        ];
        let projects = &state.projects;
        state.sidebar_project_groups = vec![
            SidebarProjectGroup {
                id: Uuid::new_v4(),
                name: "Work".into(),
                projects: vec![projects[1].id, projects[2].id],
                collapsed: true,
            },
            SidebarProjectGroup {
                id: Uuid::new_v4(),
                name: "Personal".into(),
                projects: vec![projects[3].id],
                collapsed: false,
            },
            SidebarProjectGroup {
                id: Uuid::new_v4(),
                name: "Empty".into(),
                projects: vec![],
                collapsed: false,
            },
        ];
        let mut matcher = Matcher::new(nucleo_matcher::Config::DEFAULT);
        state.selected_project = Some(projects[2].id);
        let groups = &state.sidebar_project_groups;
        let entries = visible_project_entries(&state, "", &mut matcher);
        let rows = group_project_entries(entries, groups);
        assert_eq!(
            rows,
            vec![
                ProjectPickerRow::Header("Work".into()),
                ProjectPickerRow::Project(projects[2].id, "cli".into()),
                ProjectPickerRow::Project(projects[1].id, "web".into()),
                ProjectPickerRow::Header(tr!("sidebar.projects").into()),
                ProjectPickerRow::Project(projects[0].id, "loose".into()),
                ProjectPickerRow::Header("Personal".into()),
                ProjectPickerRow::Project(projects[3].id, "web".into()),
            ]
        );
        assert_eq!(
            rows.iter()
                .filter_map(ProjectPickerRow::project_id)
                .collect::<Vec<_>>(),
            vec![
                projects[2].id,
                projects[1].id,
                projects[0].id,
                projects[3].id
            ]
        );
        for (action, row) in [1, 2, 4, 6].into_iter().enumerate() {
            assert_eq!(project_row_index(&rows, action), Some(row));
        }
        // The pinned actions are selectable but never scroll the project list.
        assert_eq!(project_row_index(&rows, 4), None);
        assert_eq!(project_row_index(&rows, 5), None);

        let entries = visible_project_entries(&state, "loose", &mut matcher);
        assert_eq!(
            group_project_entries(entries, groups),
            vec![ProjectPickerRow::Project(projects[0].id, "loose".into())]
        );
        let entries = visible_project_entries(&state, "missing", &mut matcher);
        assert!(group_project_entries(entries, groups).is_empty());
    }
}
