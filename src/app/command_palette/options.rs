//! Inline session settings share the command palette's input, cursor and scroll.
use super::*;
use crate::app::model_picker::traits::{ModelTrait, TraitChoice};
use michelle_protocol::git::WorktreeEntry;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::app) enum OptionMenu {
    Reasoning,
    Mode,
    Workspace,
}

impl OptionMenu {
    pub(super) fn label(self) -> String {
        match self {
            Self::Reasoning => tr!("models.reasoning"),
            Self::Mode => tr!("command_palette.mode"),
            Self::Workspace => tr!("command_palette.workspace"),
        }
    }
}

fn choice(
    section: PaletteSection,
    order: usize,
    label: String,
    selected: bool,
    action: PaletteAction,
    keywords: &str,
) -> CommandPaletteItem {
    CommandPaletteItem {
        section,
        search_text: format!("{label} {keywords}"),
        label,
        detail: None,
        icon: PaletteIcon::Choice(selected),
        shortcut: None,
        action,
        content_match: None,
        order,
        recency: 0,
    }
}

fn mode_choices(session_id: Uuid, current: RuntimeMode) -> Vec<CommandPaletteItem> {
    RuntimeMode::ACCESS_OPTIONS
        .into_iter()
        .enumerate()
        .map(|(index, mode)| {
            choice(
                PaletteSection::Mode,
                index,
                mode.label(),
                mode == current,
                PaletteAction::SetMode(session_id, mode),
                &mode.description(),
            )
        })
        .collect()
}

fn workspace_choices(
    session_id: Uuid,
    current: &SessionWorkspace,
    entries: &[WorktreeEntry],
) -> Vec<CommandPaletteItem> {
    // Re-selecting a planned worktree must preserve its selected base branch.
    let planned = matches!(current, SessionWorkspace::NewWorktree { .. });
    let worktree = if planned {
        current.clone()
    } else {
        SessionWorkspace::NewWorktree { base_branch: None }
    };
    let mut choices = vec![
        choice(
            PaletteSection::Workspace,
            0,
            tr!("workspace.local"),
            current.is_local(),
            PaletteAction::SetWorkspace(session_id, SessionWorkspace::Local),
            "local project folder",
        ),
        choice(
            PaletteSection::Workspace,
            1,
            tr!("workspace.new_worktree"),
            planned,
            PaletteAction::SetWorkspace(session_id, worktree),
            "new git worktree",
        ),
    ];
    choices.extend(entries.iter().enumerate().map(|(index, entry)| {
        let path = entry.path.to_string_lossy().into_owned();
        let mut item = choice(
            PaletteSection::Worktrees,
            index,
            entry.branch.clone(),
            current.path() == Some(entry.path.as_path()),
            PaletteAction::SetWorkspace(
                session_id,
                SessionWorkspace::Worktree {
                    path: entry.path.clone(),
                    branch: entry.branch.clone(),
                },
            ),
            &path,
        );
        item.detail = Some(path);
        item
    }));
    choices
}

fn trait_choices(session_id: Uuid, choices: Vec<TraitChoice>) -> Vec<CommandPaletteItem> {
    choices
        .into_iter()
        .enumerate()
        .map(|(index, choice_item)| {
            let TraitChoice {
                kind,
                id,
                label,
                selected,
            } = choice_item;
            let section = match kind {
                ModelTrait::Reasoning => PaletteSection::Reasoning,
                ModelTrait::ServiceTier => PaletteSection::ServiceTier,
                ModelTrait::ContextWindow => PaletteSection::ContextWindow,
            };
            let keywords = format!("{} {id}", section.label());
            choice(
                section,
                index,
                label,
                selected,
                PaletteAction::SetTrait(session_id, kind, id),
                &keywords,
            )
        })
        .collect()
}

impl Michelle {
    pub(super) fn palette_options(&self, menu: OptionMenu) -> Vec<CommandPaletteItem> {
        let Some(session) = self.selected_session() else {
            return Vec::new();
        };
        match menu {
            OptionMenu::Workspace if self.can_configure_workspace() => workspace_choices(
                session.id,
                &session.workspace,
                &self.command_palette.worktrees.entries,
            ),
            OptionMenu::Workspace => Vec::new(),
            OptionMenu::Mode => mode_choices(session.id, session.runtime_mode),
            OptionMenu::Reasoning => trait_choices(session.id, self.model_trait_choices()),
        }
    }

    pub(super) fn open_palette_options(&mut self, menu: OptionMenu, cx: &mut Context<Self>) {
        self.save_command_palette_query(cx);
        self.command_palette.view = CommandPaletteView::Options(menu);
        if menu == OptionMenu::Workspace {
            self.load_palette_worktrees(cx);
        }
        self.command_palette.search.update(cx, |input, cx| {
            input.set_placeholder(tr!("command_palette.options_placeholder"), cx);
            input.clear(cx);
        });
        self.refresh_command_palette_results("", false, cx);
        cx.notify();
    }

    pub(in crate::app) fn toggle_palette_options(
        &mut self,
        menu: OptionMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.command_palette.is_open() {
            self.open_composer_palette(window, cx);
        }
        if self.command_palette.picker.is_some() {
            self.leave_palette_picker(window, cx);
        }
        if self.command_palette.view == CommandPaletteView::Options(menu) {
            self.dismiss_command_palette(window, cx);
        } else {
            self.open_palette_options(menu, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_options_preserve_the_planned_base_and_target_the_current_session() {
        let session = Uuid::new_v4();
        let planned = SessionWorkspace::NewWorktree {
            base_branch: Some("release".into()),
        };
        let items = workspace_choices(session, &planned, &[]);
        assert_eq!(items[0].icon, PaletteIcon::Choice(false));
        assert_eq!(
            items[0].action,
            PaletteAction::SetWorkspace(session, SessionWorkspace::Local)
        );
        assert_eq!(items[1].icon, PaletteIcon::Choice(true));
        assert_eq!(
            items[1].action,
            PaletteAction::SetWorkspace(session, planned)
        );
        let local = workspace_choices(session, &SessionWorkspace::Local, &[]);
        assert_eq!(local[0].icon, PaletteIcon::Choice(true));
        assert_eq!(
            local[1].action,
            PaletteAction::SetWorkspace(
                session,
                SessionWorkspace::NewWorktree { base_branch: None }
            )
        );
    }

    #[test]
    fn existing_worktrees_are_searchable_by_path_and_selected_by_directory() {
        let session = Uuid::new_v4();
        let entries = [
            WorktreeEntry {
                path: "/projects/first/app".into(),
                branch: "feature/ui".into(),
            },
            WorktreeEntry {
                path: "/projects/second/app".into(),
                branch: "fix/sidebar".into(),
            },
        ];
        let current = SessionWorkspace::Worktree {
            path: entries[1].path.clone(),
            branch: "old-name".into(),
        };
        let items = workspace_choices(session, &current, &entries);
        assert_eq!(items.len(), 4);
        assert_eq!(
            items
                .iter()
                .filter(|item| item.icon == PaletteIcon::Choice(true))
                .count(),
            1
        );
        assert_eq!(items[3].icon, PaletteIcon::Choice(true));
        assert_eq!(items[3].section, PaletteSection::Worktrees);
        assert_eq!(items[3].label, "fix/sidebar");
        assert_eq!(items[3].detail.as_deref(), Some("/projects/second/app"));
        assert!(items[3].search_text.contains("/projects/second/app"));
        assert_eq!(
            items[3].action,
            PaletteAction::SetWorkspace(
                session,
                SessionWorkspace::Worktree {
                    path: entries[1].path.clone(),
                    branch: entries[1].branch.clone()
                }
            )
        );
        assert_eq!(
            items[1].action,
            PaletteAction::SetWorkspace(
                session,
                SessionWorkspace::NewWorktree { base_branch: None }
            )
        );
        let mut list = worktrees::WorktreeList::new();
        list.update(&items, 3);
        assert_eq!(list.first, 2);
        assert_eq!(
            list.height(MAX_CARD_HEIGHT),
            SECTION_HEADER_HEIGHT + 2.0 * CONTENT_RESULT_ROW_HEIGHT
        );
        list.update(&items[3..], 0);
        assert_eq!(list.first, 0);
        assert_eq!(
            list.height(MAX_CARD_HEIGHT),
            SECTION_HEADER_HEIGHT + CONTENT_RESULT_ROW_HEIGHT
        );
        list.update(&items[..2], 0);
        assert_eq!(list.height(MAX_CARD_HEIGHT), 0.0);
    }

    #[test]
    fn mode_menu_keeps_composer_order_and_marks_only_the_active_mode() {
        let session = Uuid::new_v4();
        for current in RuntimeMode::ACCESS_OPTIONS {
            let items = mode_choices(session, current);
            assert_eq!(items.len(), RuntimeMode::ACCESS_OPTIONS.len());
            for (item, mode) in items.iter().zip(RuntimeMode::ACCESS_OPTIONS) {
                assert_eq!(item.label, mode.label());
                assert_eq!(item.icon, PaletteIcon::Choice(mode == current));
                assert_eq!(item.action, PaletteAction::SetMode(session, mode));
                assert!(!item.action.has_submenu());
            }
        }
    }

    #[test]
    fn identical_ids_in_different_option_groups_apply_to_the_correct_setting() {
        let session = Uuid::new_v4();
        let groups = [
            (ModelTrait::Reasoning, PaletteSection::Reasoning),
            (ModelTrait::ServiceTier, PaletteSection::ServiceTier),
            (ModelTrait::ContextWindow, PaletteSection::ContextWindow),
        ];
        let options = groups
            .iter()
            .map(|(kind, _)| TraitChoice {
                kind: *kind,
                id: "default".into(),
                label: "Standard".into(),
                selected: true,
            })
            .collect();
        let rows = trait_choices(session, options);
        assert_eq!(rows.len(), groups.len());
        for (row, (kind, section)) in rows.iter().zip(groups) {
            assert_eq!(row.section, section);
            assert_eq!(
                row.action,
                PaletteAction::SetTrait(session, kind, "default".into())
            );
            assert_eq!(row.icon, PaletteIcon::Choice(true));
            assert!(row.search_text.contains(&section.label()));
            assert!(!row.action.has_submenu());
        }
    }
}
