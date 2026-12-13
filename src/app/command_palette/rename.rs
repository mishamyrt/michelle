//! Sidebar names use a single confirmation row, independent of fuzzy matching.
use super::*;
use crate::ui::{ActivationExt, IconButton, sf_icon};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::app) enum RenameTarget {
    Session(Uuid),
    Folder(Uuid),
    Project(Uuid),
}

impl RenameTarget {
    pub(super) fn current_name(self, state: &PersistedState) -> String {
        match self {
            Self::Session(id) => state
                .sessions
                .iter()
                .find(|session| session.id == id)
                .map(localized_session_title),
            Self::Folder(id) => state
                .sidebar_project_groups
                .iter()
                .find(|group| group.id == id)
                .map(|group| group.name.clone()),
            Self::Project(id) => state
                .projects
                .iter()
                .find(|project| project.id == id)
                .map(|project| state.project_name(project).to_owned()),
        }
        .unwrap_or_default()
    }

    pub(super) fn choice(self, query: &str) -> CommandPaletteItem {
        let name = query.trim();
        let label = if name.is_empty() {
            tr!("sidebar.restore_default_title")
        } else {
            tr!("sidebar.rename_to", name = name)
        };
        CommandPaletteItem {
            section: PaletteSection::Commands,
            label,
            detail: None,
            icon: PaletteIcon::None,
            shortcut: Some("↩"),
            action: PaletteAction::Rename(self, name.to_owned()),
            content_match: None,
            search_text: String::new(),
            order: 0,
            recency: 0,
        }
    }

    fn apply(self, state: &mut PersistedState, name: &str) -> bool {
        match self {
            Self::Session(id) => {
                let title = if name.is_empty() {
                    AgentSession::DEFAULT_TITLE
                } else {
                    name
                };
                let changed = state
                    .sessions
                    .iter_mut()
                    .find(|session| session.id == id)
                    .is_some_and(|session| session.set_title(title));
                if changed {
                    state.mark_session_dirty(id);
                }
                changed
            }
            Self::Folder(id) if name.is_empty() => {
                state.rename_sidebar_project_group(id, &tr!("sidebar.new_folder"))
            }
            Self::Folder(id) => state.rename_sidebar_project_group(id, name),
            Self::Project(id) if name.is_empty() => state.reset_project_display_name(id),
            Self::Project(id) => state.rename_project_for_display(id, name),
        }
    }
}

impl Michelle {
    pub(in crate::app) fn open_rename_palette(
        &mut self,
        target: RenameTarget,
        row_focus: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_command_palette(
            PaletteEntry::Direct,
            CommandPaletteView::Rename(target),
            window,
            cx,
        );
        // A context menu disappears as it opens the palette. Return to the row it came from.
        self.command_palette.previous_focus = Some(row_focus);
    }

    pub(super) fn clear_name_button(&self, theme: &Theme, cx: &mut Context<Self>) -> IconButton {
        IconButton::new(
            "clear-sidebar-name",
            sf_icon("xmark.circle.fill", 14.0, theme.text_secondary),
        )
        .track_focus(&self.sidebar_ui.clear_name_focus)
        .size(px(24.0))
        .rounded_full()
        .tooltip(tr!("sidebar.clear_name"))
        .on_activation(cx, |this, window, cx| {
            let input = &this.command_palette.search;
            input.update(cx, |input, cx| input.clear(cx));
            window.focus(&input.read(cx).focus(), cx);
        })
    }

    pub(super) fn cycle_rename_focus(
        &mut self,
        _: &CycleRenameFocus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.command_palette.search.read(cx);
        let clear = &self.sidebar_ui.clear_name_focus;
        if input.content().is_empty() || clear.is_focused(window) {
            window.focus(&input.focus(), cx);
        } else {
            window.focus(clear, cx);
        }
    }

    pub(super) fn confirm_rename(&mut self, target: RenameTarget, name: &str) {
        if !target.apply(&mut self.state, name) {
            return;
        }
        if matches!(target, RenameTarget::Session(_)) {
            self.save();
        } else if let Err(error) = self.store.save_app_files(&self.state) {
            self.show_toast(tr!("errors.save_local_state", error = error.to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resetting_a_thread_reveals_the_latest_automatic_title_without_loading_it() {
        let mut state = PersistedState::empty();
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        session.set_title_from_prompt("Original prompt");
        let target = RenameTarget::Session(session.id);
        state.sessions.push(session.list_projection());

        assert_eq!(target.current_name(&state), "Original prompt");
        assert!(target.apply(&mut state, "Custom"));
        state.sessions[0].set_auto_title(Some("Provider title".into()));
        assert_eq!(target.current_name(&state), "Custom");
        assert!(target.apply(&mut state, ""));
        assert_eq!(target.current_name(&state), "Provider title");
        assert!(!target.apply(&mut state, ""));
        assert!(!state.sessions[0].detail_loaded);
    }

    #[test]
    fn rename_offers_reset_even_when_the_current_name_is_the_default() {
        let mut state = PersistedState::empty();
        let project = Project::from_path(std::path::PathBuf::from("/work/checkout"));
        let project_id = project.id;
        state.projects.push(project);
        let session = AgentSession::new(project_id, ProviderKind::Codex);
        let session_id = session.id;
        state.sessions.push(session);
        let folder_id = state
            .create_sidebar_project_group(&tr!("sidebar.new_folder"))
            .unwrap();
        for target in [
            RenameTarget::Session(session_id),
            RenameTarget::Project(project_id),
            RenameTarget::Folder(folder_id),
        ] {
            let default = target.current_name(&state);
            assert_eq!(
                target.choice("").label,
                tr!("sidebar.restore_default_title")
            );
            assert!(!target.apply(&mut state, ""));
            let choice = target.choice("  Новое имя  ");
            assert_eq!(choice.label, tr!("sidebar.rename_to", name = "Новое имя"));
            let PaletteAction::Rename(selected, name) = choice.action else {
                panic!("expected rename")
            };
            assert_eq!(selected, target);
            assert!(selected.apply(&mut state, &name));
            assert_eq!(target.current_name(&state), "Новое имя");
            assert_eq!(
                target.choice("  ").action,
                PaletteAction::Rename(target, String::new())
            );
            assert!(target.apply(&mut state, ""));
            assert_eq!(target.current_name(&state), default);
        }
    }
}
