//! Active chat search shares the sidebar filter and runs transcript queries off the UI thread.
use super::*;
use crate::app::sidebar::model::{active_sidebar_sessions, sort_sidebar_sessions};

impl Michelle {
    fn active_chats(&self) -> impl Iterator<Item = &AgentSession> {
        active_sidebar_sessions(
            &self.state,
            &self.notifications.unseen_completions,
            unix_time(),
        )
    }

    pub(in crate::app) fn command_palette_query_edited(
        &mut self,
        query: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.command_palette.is_open() {
            return;
        }
        if self.command_palette.view != CommandPaletteView::Chats {
            self.refresh_command_palette_results(query, false, cx);
            cx.notify();
            return;
        }
        let query = query.trim().to_owned();
        self.command_palette.active_message_query = (!query.is_empty()).then(|| query.clone());
        let fetch = if query.is_empty() {
            self.command_palette.message_matches_query = None;
            self.command_palette.message_matches.clear();
            self.command_palette.message_search_pending = false;
            None
        } else {
            match self.command_palette.message_searches.read(&query) {
                Query::Ready(matches) => {
                    self.command_palette.message_matches_query = Some(query.clone());
                    self.command_palette.message_matches = matches
                        .iter()
                        .cloned()
                        .map(|matched| (matched.session_id, matched))
                        .collect();
                    self.command_palette.message_search_pending = false;
                    None
                }
                Query::Pending => {
                    self.command_palette.message_search_pending = true;
                    None
                }
                Query::Missing(token) => {
                    self.command_palette.message_search_pending = true;
                    Some(token)
                }
            }
        };
        self.refresh_command_palette_results(&query, false, cx);
        cx.notify();

        let Some(token) = fetch else {
            return;
        };
        let session_ids = self.active_chats().map(|session| session.id).collect();
        let search = self
            .store
            .session_message_search(query.clone(), session_ids);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(MESSAGE_SEARCH_DEBOUNCE)
                .await;
            let current = this
                .update(cx, |this, _| {
                    this.command_palette.is_open()
                        && this.command_palette.active_message_query.as_deref()
                            == Some(query.as_str())
                })
                .unwrap_or(false);
            if !current {
                let _ = this.update(cx, |this, _| {
                    this.command_palette.message_searches.abandon(token)
                });
                return;
            }

            let matches = cx
                .background_executor()
                .spawn(async move { search().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this
                    .command_palette
                    .message_searches
                    .fulfill(token, matches)
                {
                    return;
                }
                if !this.command_palette.is_open()
                    || this.command_palette.active_message_query.as_deref() != Some(query.as_str())
                {
                    return;
                }
                let Query::Ready(matches) = this.command_palette.message_searches.read(&query)
                else {
                    return;
                };
                this.command_palette.message_matches_query = Some(query.clone());
                this.command_palette.message_matches = matches
                    .iter()
                    .cloned()
                    .map(|matched| (matched.session_id, matched))
                    .collect();
                this.command_palette.message_search_pending = false;
                this.refresh_command_palette_results(&query, true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn command_palette_task_items<'a>(
        &self,
        sessions: impl IntoIterator<Item = &'a AgentSession>,
    ) -> Vec<CommandPaletteItem> {
        let projects = self
            .state
            .projects
            .iter()
            .map(|project| {
                (
                    project.id,
                    (
                        self.state.project_display_name(project),
                        project.path.to_string_lossy().into_owned(),
                    ),
                )
            })
            .collect::<HashMap<_, _>>();
        sessions
            .into_iter()
            .enumerate()
            .map(move |(order, session)| {
                let (project, project_path) = projects
                    .get(&session.project_id)
                    .cloned()
                    .unwrap_or_else(|| (tr!("project.no_project_name"), String::new()));
                let (workspace_path, branch) = match &session.workspace {
                    SessionWorkspace::Local => (String::new(), None),
                    SessionWorkspace::NewWorktree { base_branch, .. } => {
                        (String::new(), base_branch.as_deref())
                    }
                    SessionWorkspace::Worktree { path, branch } => {
                        (path.to_string_lossy().into_owned(), Some(branch.as_str()))
                    }
                };
                let mut details = vec![project.clone()];
                if let Some(branch) = branch {
                    details.push(format!("#{branch}"));
                }
                if Some(session.id) == self.state.selected_session {
                    details.push(tr!("command_palette.current"));
                }
                let detail = details.join(" · ");
                let label = session.display_title().to_owned();
                let content_match = self
                    .command_palette
                    .message_matches
                    .get(&session.id)
                    .cloned();
                CommandPaletteItem {
                    section: PaletteSection::Chats,
                    search_text: format!(
                        "{label} {project} {project_path} {workspace_path} {} {} {} {} task session chat conversation",
                        branch.unwrap_or_default(),
                        session.provider.short_name(),
                        session.provider.display_name(),
                        session.model.as_deref().unwrap_or_default(),
                    ),
                    label,
                    detail: Some(detail),
                    icon: PaletteIcon::Provider(session.provider),
                    shortcut: None,
                    action: PaletteAction::SelectTask(session.id),
                    content_match,
                    order,
                    recency: session.updated_at,
                }
            })
            .collect()
    }

    pub(super) fn refresh_chat_results(&mut self, query: &str, preserve_selection: bool) {
        // Prime the session index even when the sidebar is hidden. Visible rows
        // read live statuses by ID without rescanning sessions or rerunning search.
        self.sidebar_rows_cached();
        let mut sessions = self.active_chats().collect::<Vec<_>>();
        let results = if query.is_empty() {
            sort_sidebar_sessions(&mut sessions);
            let recent = self.recent_tasks();
            sessions.sort_by_key(|session| {
                recent
                    .iter()
                    .position(|s| s.id == session.id)
                    .unwrap_or(MAX_RECENT_TASKS)
            });
            let mut rows = self.command_palette_task_items(sessions);
            for (row, (_, shortcut)) in rows.iter_mut().zip(RECENT_TASK_SHORTCUTS) {
                row.shortcut = Some(shortcut);
            }
            rows
        } else {
            let pattern = Pattern::parse(query, CaseMatching::Ignore, Normalization::Smart);
            let message_matches_are_current =
                self.command_palette.message_matches_query.as_deref() == Some(query);
            let mut utf32 = Vec::new();
            let mut tasks = self
                .command_palette_task_items(sessions)
                .into_iter()
                .filter_map(|mut item| {
                    let metadata_score = pattern.score(
                        Utf32Str::new(&item.search_text, &mut utf32),
                        &mut self.command_palette.matcher,
                    );
                    let content_score = item.content_match.as_ref().and_then(|matched| {
                        pattern.score(
                            Utf32Str::new(&matched.snippet, &mut utf32),
                            &mut self.command_palette.matcher,
                        )
                    });
                    let current_content_match =
                        message_matches_are_current && item.content_match.is_some();
                    if content_score.is_none() && !current_content_match {
                        // Pending queries retain the last resolved transcript
                        // snapshot, but an unrelated old excerpt should neither
                        // keep a row alive nor be displayed under the new query.
                        item.content_match = None;
                    }
                    metadata_score
                        .into_iter()
                        .chain(content_score)
                        .max()
                        .or_else(|| current_content_match.then_some(0))
                        .map(|score| ScoredPaletteItem { score, item })
                })
                .collect::<Vec<_>>();
            tasks.sort_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then(b.item.recency.cmp(&a.item.recency))
                    .then(a.item.order.cmp(&b.item.order))
            });
            tasks.into_iter().map(|scored| scored.item).collect()
        };
        let selected_action = preserve_selection.then(|| {
            self.command_palette
                .results
                .get(self.command_palette.selected)
                .map(|item| item.action.clone())
        });
        if should_keep_previous_command_palette_results(
            results.len(),
            self.command_palette.message_search_pending,
            self.command_palette.results.len(),
        ) {
            self.command_palette.selected = 0;
            self.command_palette.chat_list.scroll_to_reveal_item(0);
            return;
        }
        self.command_palette.results = results;
        self.command_palette.selected = selected_action
            .flatten()
            .and_then(|action| {
                self.command_palette
                    .results
                    .iter()
                    .position(|item| item.action == action)
            })
            .unwrap_or(0);
        let palette = &self.command_palette;
        palette
            .chat_list
            .reset_with_uniform_height(palette.results.len(), px(RESULT_ROW_HEIGHT));
        if palette.selected > 0 {
            palette.chat_list.scroll_to_reveal_item(palette.selected);
        }
    }
}
