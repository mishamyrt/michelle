//! Sidebar projections, ordering, rename and daemon move operations.
use super::*;
use crate::platform::ClockFormat;

const ACTIVE_THREAD_WINDOW_SECONDS: u64 = 7 * 24 * 60 * 60;

pub(in crate::app) struct SidebarModel {
    pub(in crate::app) rows_fingerprint: Cell<Option<u64>>,
    pub(in crate::app) rows_snapshot: RefCell<Rc<Vec<SidebarRow>>>,
    pub(in crate::app) threads: RefCell<SidebarThreads>,
    pub(in crate::app) thread_dates: RefCell<SidebarThreadDates>,
    pub(in crate::app) projectless_projects: RefCell<HashSet<Uuid>>,
    pub(in crate::app) session_moves: HashSet<Uuid>,
    pub(in crate::app) header_task_counts: RefCell<HashMap<SidebarRow, SidebarTaskCounts>>,
}

#[derive(Default)]
pub(in crate::app) struct SidebarThreads {
    pub(super) rows: Rc<Vec<SidebarRow>>,
    pub(super) timestamps: Arc<Vec<(Uuid, u64)>>,
    pub(in crate::app) active_refresh_at: Option<u64>,
    pub(super) session_indices: HashMap<Uuid, usize>,
    pub(super) project_indices: HashMap<Uuid, usize>,
    pub(super) waiting: usize,
}

impl SidebarThreads {
    fn timestamps_for(&self, sessions: &[&AgentSession]) -> Arc<Vec<(Uuid, u64)>> {
        let timestamps = sessions
            .iter()
            .map(|session| (session.id, sidebar_thread_timestamp(session)));
        if timestamps.clone().eq(self.timestamps.iter().copied()) {
            self.timestamps.clone()
        } else {
            Arc::new(timestamps.collect())
        }
    }
}

#[derive(Default)]
pub(in crate::app) struct SidebarThreadDates {
    pub(super) timestamps: Option<Arc<Vec<(Uuid, u64)>>>,
    pub(super) locale: String,
    pub(super) clock_format: ClockFormat,
    pub(super) labels: HashMap<Uuid, SharedString>,
    pub(super) generation: u64,
    pub(in crate::app) refresh_at: Option<u64>,
}

impl SidebarThreadDates {
    pub(super) fn label_for(&self, id: Uuid) -> Option<SharedString> {
        self.labels.get(&id).cloned()
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::app) struct SidebarTaskCounts {
    pub(in crate::app) active: usize,
    pub(in crate::app) succeeded: usize,
    pub(in crate::app) failed: usize,
}

impl Michelle {
    /// Both sidebar columns share a snapshot, rebuilt only when its inputs move.
    ///
    /// The sidebar re-renders at pulse cadence whenever one of its session
    /// rows shows a working spinner, and rebuilding the snapshot sorts every
    /// started session — far too much per
    /// tick for values that move at most once per stream commit. The
    /// fingerprint is an allocation-free scan of their membership, status,
    /// recency and presentation preferences.
    pub(in crate::app) fn sidebar_rows_cached(&self) -> Rc<Vec<SidebarRow>> {
        let mut fingerprint = 0x51de_ba5e_5eed_c0de;
        for session in &self.state.sessions {
            fingerprint = mix_uuid(fingerprint, session.id);
            if !session.has_started() {
                continue;
            }
            fingerprint = mix_uuid(fingerprint, session.project_id);
            fingerprint = mix(fingerprint, session.status as u64);
            fingerprint = mix(fingerprint, sidebar_thread_timestamp(session));
            fingerprint = mix(
                fingerprint,
                u64::from(self.notifications.unseen_completions.contains(&session.id)),
            );
        }
        for project in &self.state.projects {
            fingerprint = mix_uuid(fingerprint, project.id);
            fingerprint = mix(fingerprint, project.created_at);
            fingerprint = mix(
                fingerprint,
                u64::from(self.state.sidebar_hidden_projects.contains(&project.id)),
            );
        }
        if let Some(selected) = self.state.selected_session {
            fingerprint = mix_uuid(fingerprint, selected);
        }
        for group in &self.state.sidebar_project_groups {
            fingerprint = mix_uuid(fingerprint, group.id);
            fingerprint = mix(fingerprint, u64::from(group.collapsed));
            for project in &group.projects {
                fingerprint = mix_uuid(fingerprint, *project);
            }
        }
        let now = unix_time();
        let active_expired = self
            .sidebar_model
            .threads
            .borrow()
            .active_refresh_at
            .is_some_and(|at| at <= now);
        if active_expired || self.sidebar_model.rows_fingerprint.get() != Some(fingerprint) {
            *self.sidebar_model.rows_snapshot.borrow_mut() = Rc::new(self.sidebar_rows(now));
            *self.sidebar_model.header_task_counts.borrow_mut() = sidebar_header_task_counts(
                &self.state,
                &self.notifications.unseen_completions,
                self.shell_model.projectless_root.as_deref(),
            );
            self.sidebar_model.rows_fingerprint.set(Some(fingerprint));
        }
        self.sidebar_model.rows_snapshot.borrow().clone()
    }

    /// Build the folder tree and the selected scope’s thread list together.
    fn sidebar_rows(&self, now: u64) -> Vec<SidebarRow> {
        let mut sorted_sessions = self
            .state
            .sessions
            .iter()
            .filter(|session| session.has_started())
            .collect::<Vec<_>>();
        sort_sidebar_sessions(&mut sorted_sessions);

        let mut rows = vec![SidebarRow::TopSpacer];
        let projectless_root = self.shell_model.projectless_root.as_deref();
        let projectless_project_ids = self
            .state
            .projects
            .iter()
            .filter(|project| sidebar_project_is_projectless(project, projectless_root))
            .map(|project| project.id)
            .collect::<HashSet<_>>();
        *self.sidebar_model.projectless_projects.borrow_mut() = projectless_project_ids.clone();
        let mut sections = ordered_sidebar_projects(&self.state)
            .into_iter()
            .filter(|id| !projectless_project_ids.contains(id))
            .map(|id| vec![SidebarRow::Header(SidebarGroup::Project(id))])
            .collect::<Vec<_>>();
        if sorted_sessions
            .iter()
            .any(|session| projectless_project_ids.contains(&session.project_id))
            || self.sidebar_ui.scope == SidebarScope::Project(SidebarGroup::Projectless)
        {
            sections.push(vec![SidebarRow::Header(SidebarGroup::Projectless)]);
        }
        let scope = self.sidebar_ui.scope;
        let mut threads = self.sidebar_model.threads.borrow_mut();
        let (thread_rows, waiting, active_refresh_at) = sidebar_thread_rows(
            &sorted_sessions,
            scope,
            &projectless_project_ids,
            &self.state,
            &self.notifications.unseen_completions,
            now,
        );
        *threads = SidebarThreads {
            rows: Rc::new(thread_rows),
            timestamps: threads.timestamps_for(&sorted_sessions),
            active_refresh_at,
            waiting,
            session_indices: self
                .state
                .sessions
                .iter()
                .enumerate()
                .map(|(i, s)| (s.id, i))
                .collect(),
            project_indices: self
                .state
                .projects
                .iter()
                .enumerate()
                .map(|(i, p)| (p.id, i))
                .collect(),
        };
        rows.extend([
            SidebarRow::Filter(SidebarScope::Waiting),
            SidebarRow::Filter(SidebarScope::Active),
        ]);
        append_sidebar_project_collections(
            &mut rows,
            sections,
            &self.state.sidebar_project_groups,
            &self.state.sidebar_hidden_projects,
        );
        rows
    }
    pub(super) fn save_sidebar_presentation(&mut self, cx: &mut Context<Self>) {
        self.sidebar_model.rows_fingerprint.set(None);
        self.save();
        cx.notify();
    }

    pub(in crate::app) fn remove_sidebar_project(
        &mut self,
        id: Uuid,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.remove_project(id, cx) {
            return false;
        }
        if self.sidebar_ui.rename_row == Some(SidebarRow::Header(SidebarGroup::Project(id))) {
            self.sidebar_ui.rename_row = None;
        }
        if self.sidebar_ui.scope == SidebarScope::Project(SidebarGroup::Project(id)) {
            self.set_sidebar_scope(SidebarScope::Active, cx);
        }
        self.sidebar_model.rows_fingerprint.set(None);
        true
    }

    fn ensure_sidebar_project_order(&mut self) {
        self.state.sidebar_project_order = ordered_sidebar_projects(&self.state);
    }

    fn place_sidebar_project(&mut self, project: Uuid, before: Option<Uuid>) -> bool {
        let order = &mut self.state.sidebar_project_order;
        let old_index = order.iter().position(|id| *id == project);
        if let Some(index) = old_index {
            order.remove(index);
        }
        let index = before
            .and_then(|id| order.iter().position(|item| *item == id))
            .unwrap_or(order.len());
        order.insert(index, project);
        old_index != Some(index)
    }

    pub(in crate::app) fn set_sidebar_collection_collapsed(
        &mut self,
        id: SidebarCollection,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) {
        let value = match id {
            SidebarCollection::Group(id) => {
                let Some(group) = self
                    .state
                    .sidebar_project_groups
                    .iter_mut()
                    .find(|group| group.id == id)
                else {
                    return;
                };
                &mut group.collapsed
            }
            SidebarCollection::Projects => return,
        };
        if *value != collapsed {
            *value = collapsed;
            self.save_sidebar_presentation(cx);
        }
    }

    pub(in crate::app) fn reorder_sidebar_row(
        &mut self,
        source: SidebarRow,
        target: SidebarRow,
        cx: &mut Context<Self>,
    ) {
        if let (
            SidebarRow::Collection(SidebarCollection::Group(source)),
            SidebarRow::Collection(SidebarCollection::Group(target)),
        ) = (source, target)
        {
            if self
                .state
                .reorder_sidebar_project_group(source, Some(target))
            {
                self.save_sidebar_presentation(cx);
            }
            return;
        }
        let rows = self.sidebar_rows_for(source);
        let Some(source_index) = rows.iter().position(|row| *row == source) else {
            return;
        };
        let Some(target_index) = rows.iter().position(|row| *row == target) else {
            return;
        };
        if !sidebar_reorder_siblings(&rows, source).contains(&target) {
            return;
        }
        let changed = match (source, target) {
            (
                SidebarRow::Header(SidebarGroup::Project(source)),
                SidebarRow::Header(SidebarGroup::Project(target)),
            ) => {
                let destination = self.state.sidebar_group_for_project(target);
                let transferred = self
                    .state
                    .move_project_to_sidebar_group(source, destination);
                self.ensure_sidebar_project_order();
                let reordered = move_sidebar_item(
                    &mut self.state.sidebar_project_order,
                    source,
                    target,
                    source_index < target_index,
                );
                transferred || reordered
            }
            _ => false,
        };
        if changed {
            self.sidebar_model.rows_fingerprint.set(None);
            self.save();
            cx.notify();
        }
    }

    pub(in crate::app) fn sidebar_session_can_move_to_project(
        &self,
        session: &AgentSession,
    ) -> bool {
        !self.sidebar_model.session_moves.contains(&session.id)
            && !self
                .sessions
                .runtime
                .submission_preparations
                .contains(&session.id)
            && !self.goal_model.runtime_starts.contains(&session.id)
            && !self
                .sessions
                .runtime
                .response_fork_preparations
                .contains_key(&session.id)
            && !session.is_busy()
    }

    pub(in crate::app) fn move_sidebar_session(
        &mut self,
        session_id: Uuid,
        project_id: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        if !self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .is_some_and(|session| {
                Some(session.project_id) != project_id
                    && (project_id.is_some()
                        || !self
                            .sidebar_model
                            .projectless_projects
                            .borrow()
                            .contains(&session.project_id))
                    && self.sidebar_session_can_move_to_project(session)
            })
            || project_id.is_some_and(|project_id| {
                !self.state.projects.iter().any(|project| {
                    project.id == project_id
                        && !self
                            .sidebar_model
                            .projectless_projects
                            .borrow()
                            .contains(&project.id)
                })
            })
        {
            return;
        }
        let old_project = self
            .state
            .sessions
            .iter()
            .find(|session| session.id == session_id)
            .unwrap()
            .project_id;
        self.sidebar_model.session_moves.insert(session_id);
        cx.notify();
        let daemon = self.daemon.clone();
        cx.spawn(async move |michelle, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match daemon.client().request(
                        session_id,
                        Uuid::nil(),
                        michelle_protocol::Command::MoveSessionToProject { project_id },
                    )? {
                        michelle_protocol::ResponsePayload::Session {
                            session: Some(session),
                            project: Some(project),
                        } => Ok((*session, project)),
                        _ => anyhow::bail!("the daemon did not return the moved chat"),
                    }
                })
                .await;
            let _ = michelle.update(cx, |this, cx| {
                this.sidebar_model.session_moves.remove(&session_id);
                match result {
                    Ok((session, project)) => {
                        let Some(index) = this
                            .state
                            .sessions
                            .iter()
                            .position(|item| item.id == session_id)
                        else {
                            return;
                        };
                        this.sessions.runtime.runtimes.remove(&session_id);
                        this.sessions
                            .runtime
                            .runtime_attach_pending
                            .remove(&session_id);
                        this.sessions.activation.hydrations.remove(&session_id);
                        this.state.sessions[index] = session;
                        let project_id = project.id;
                        if !this
                            .state
                            .projects
                            .iter()
                            .any(|existing| existing.id == project_id)
                        {
                            this.state.projects.push(project.clone());
                        }
                        if this
                            .sidebar_model
                            .projectless_projects
                            .borrow()
                            .contains(&old_project)
                            && !this
                                .state
                                .sessions
                                .iter()
                                .any(|session| session.project_id == old_project)
                        {
                            this.state
                                .projects
                                .retain(|project| project.id != old_project);
                        }
                        this.sidebar_model.rows_fingerprint.set(None);
                        if this.state.selected_session == Some(session_id)
                            || this
                                .sessions
                                .activation
                                .pending
                                .is_some_and(|pending| pending.session_id == session_id)
                        {
                            this.select_session(session_id, cx);
                            this.invalidate_workspace_queries(cx);
                        }
                        this.reveal_sidebar_session(session_id);
                        this.save();
                    }
                    Err(error) => this.show_toast(tr!("errors.move_chat", error = error)),
                }
                if this.goal_model.pending_operations.contains_key(&session_id) {
                    this.start_goal_runtime(session_id, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::app) fn apply_sidebar_drop(
        &mut self,
        preview: &SidebarDragPreview,
        cursor_y: Pixels,
        cx: &mut Context<Self>,
    ) {
        let row = preview.row;
        if matches!(row, SidebarRow::Header(SidebarGroup::Project(_))) {
            self.apply_sidebar_project_drop(row, preview.project_drop_destination(cursor_y), cx);
            return;
        }
        let changed = match row {
            SidebarRow::Collection(SidebarCollection::Group(_)) => {
                let ranks = preview
                    .rows
                    .iter()
                    .filter_map(|row| match row {
                        SidebarRow::Collection(SidebarCollection::Group(id)) => Some(*id),
                        _ => None,
                    })
                    .enumerate()
                    .map(|(index, id)| (id, index))
                    .collect::<HashMap<_, _>>();
                let old = self
                    .state
                    .sidebar_project_groups
                    .iter()
                    .map(|group| group.id)
                    .collect::<Vec<_>>();
                self.state
                    .sidebar_project_groups
                    .sort_by_key(|group| ranks.get(&group.id).copied().unwrap_or(usize::MAX));
                old.into_iter().ne(self
                    .state
                    .sidebar_project_groups
                    .iter()
                    .map(|group| group.id))
            }
            _ => false,
        };
        if changed {
            self.save_sidebar_presentation(cx);
        }
    }

    fn apply_sidebar_project_drop(
        &mut self,
        row: SidebarRow,
        destination: Option<(SidebarCollection, Option<Uuid>)>,
        cx: &mut Context<Self>,
    ) {
        let SidebarRow::Header(SidebarGroup::Project(project)) = row else {
            return;
        };
        let Some((collection, before)) = destination else {
            return;
        };
        let transferred = match collection {
            SidebarCollection::Group(id) => {
                self.state.move_project_to_sidebar_group(project, Some(id))
            }
            SidebarCollection::Projects => self.state.move_project_to_sidebar_group(project, None),
        };
        self.ensure_sidebar_project_order();
        let reordered = self.place_sidebar_project(project, before);
        if transferred || reordered {
            self.save_sidebar_presentation(cx);
        }
    }

    pub(in crate::app) fn rename_sidebar_collection(
        &mut self,
        id: Uuid,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        if self.state.rename_sidebar_project_group(id, name) {
            self.save_sidebar_presentation(cx);
        }
        cx.notify();
    }

    pub(in crate::app) fn rename_sidebar_session(
        &mut self,
        session_id: Uuid,
        title: &str,
        cx: &mut Context<Self>,
    ) {
        let title = title.trim().to_owned();
        let should_update = !title.is_empty()
            && self
                .state
                .sessions
                .iter()
                .find(|session| session.id == session_id)
                .is_some_and(|session| session.title != title);
        if should_update
            && self
                .state
                .session_mut(session_id)
                .is_some_and(|session| session.set_title(&title))
        {
            self.save();
        }
        cx.notify();
    }
}
/// Recency for sidebar ordering. A submitted turn promotes the
/// task immediately, while metadata edits such as a rename do not; a task with
/// no turns stays anchored to when it was created.
pub(in crate::app) fn sidebar_session_timestamp(session: &AgentSession) -> u64 {
    session.last_reply_at.unwrap_or(session.created_at)
}

pub(super) fn sidebar_thread_timestamp(session: &AgentSession) -> u64 {
    session
        .last_message_timestamp()
        .unwrap_or_else(|| sidebar_session_timestamp(session))
}

pub(in crate::app) fn sort_sidebar_sessions(sessions: &mut [&AgentSession]) {
    sessions.sort_by_key(|session| std::cmp::Reverse(sidebar_thread_timestamp(session)));
}

fn ordered_sidebar_projects(state: &PersistedState) -> Vec<Uuid> {
    let ranks = state
        .sidebar_project_order
        .iter()
        .enumerate()
        .map(|(index, id)| (*id, index))
        .collect::<HashMap<_, _>>();
    let mut projects = state.projects.iter().collect::<Vec<_>>();
    projects.sort_by_key(|project| {
        (
            ranks.get(&project.id).copied().unwrap_or(usize::MAX),
            project.created_at,
            project.id,
        )
    });
    projects.into_iter().map(|project| project.id).collect()
}

pub(in crate::app) fn initialize_sidebar_project_order(state: &mut PersistedState) -> bool {
    if !state.sidebar_project_order.is_empty() || state.projects.is_empty() {
        return false;
    }
    let mut order = ordered_sidebar_projects(state);
    if state.sidebar_ordering != SidebarOrdering::Manual {
        let timestamps = sidebar_project_timestamps(state);
        order.sort_by_key(|&id| {
            sidebar_project_sort_key(state.sidebar_ordering, timestamps[&id], id)
        });
    }
    state.sidebar_project_order = order;
    true
}

pub(in crate::app) fn move_sidebar_item(
    order: &mut Vec<Uuid>,
    source: Uuid,
    target: Uuid,
    after_target: bool,
) -> bool {
    if source == target {
        return false;
    }
    let Some(from) = order.iter().position(|id| *id == source) else {
        return false;
    };
    let Some(target_index) = order.iter().position(|id| *id == target) else {
        return false;
    };
    let to = target_index - usize::from(from < target_index) + usize::from(after_target);
    if from == to {
        return false;
    }
    order.remove(from);
    order.insert(to, source);
    true
}

fn sidebar_project_timestamps(state: &PersistedState) -> HashMap<Uuid, u64> {
    let mut timestamps: HashMap<Uuid, u64> = HashMap::new();
    for session in state
        .sessions
        .iter()
        .filter(|session| session.has_started())
    {
        let timestamp = sidebar_session_timestamp(session);
        timestamps
            .entry(session.project_id)
            .and_modify(|current| {
                *current = if state.sidebar_ordering == SidebarOrdering::Oldest {
                    (*current).min(timestamp)
                } else {
                    (*current).max(timestamp)
                };
            })
            .or_insert(timestamp);
    }
    for project in &state.projects {
        timestamps.entry(project.id).or_insert(project.created_at);
    }
    timestamps
}

fn sidebar_project_sort_key(
    ordering: SidebarOrdering,
    timestamp: u64,
    project: Uuid,
) -> (u64, Uuid) {
    (
        if ordering == SidebarOrdering::Newest {
            u64::MAX - timestamp
        } else {
            timestamp
        },
        project,
    )
}

pub(in crate::app) fn sidebar_project_is_projectless(
    project: &Project,
    projectless_root: Option<&Path>,
) -> bool {
    projectless_root.is_some_and(|root| project.path.starts_with(root))
}

pub(in crate::app) fn sidebar_header_task_counts(
    state: &PersistedState,
    unseen_completions: &HashSet<Uuid>,
    projectless_root: Option<&Path>,
) -> HashMap<SidebarRow, SidebarTaskCounts> {
    let projectless_projects = state
        .projects
        .iter()
        .filter(|project| sidebar_project_is_projectless(project, projectless_root))
        .map(|project| project.id)
        .collect::<HashSet<_>>();
    let mut collections = HashMap::new();
    for collection in &state.sidebar_project_groups {
        for project in &collection.projects {
            collections
                .entry(*project)
                .or_insert(SidebarCollection::Group(collection.id));
        }
    }
    let mut headers = HashMap::<_, SidebarTaskCounts>::new();
    for session in state.sessions.iter().filter(|session| {
        session.has_started() && !state.sidebar_hidden_projects.contains(&session.project_id)
    }) {
        let counts = match session.status {
            SessionStatus::Connecting | SessionStatus::Working => SidebarTaskCounts {
                active: 1,
                ..Default::default()
            },
            SessionStatus::Idle if unseen_completions.contains(&session.id) => SidebarTaskCounts {
                succeeded: 1,
                ..Default::default()
            },
            SessionStatus::Failed if unseen_completions.contains(&session.id) => {
                SidebarTaskCounts {
                    failed: 1,
                    ..Default::default()
                }
            }
            _ => continue,
        };
        let projectless = projectless_projects.contains(&session.project_id);
        let group = if projectless {
            SidebarGroup::Projectless
        } else {
            SidebarGroup::Project(session.project_id)
        };
        for row in [
            Some(SidebarScope::Active.row()),
            Some(SidebarRow::Header(group)),
            (!projectless).then(|| {
                SidebarRow::Collection(
                    collections
                        .get(&session.project_id)
                        .copied()
                        .unwrap_or(SidebarCollection::Projects),
                )
            }),
        ]
        .into_iter()
        .flatten()
        {
            let total = headers.entry(row).or_default();
            total.active += counts.active;
            total.succeeded += counts.succeeded;
            total.failed += counts.failed;
        }
    }
    headers
}

fn active_thread(
    session: &AgentSession,
    unseen: &HashSet<Uuid>,
    now: u64,
    refresh_at: &mut Option<u64>,
) -> bool {
    if session.status.is_busy() || unseen.contains(&session.id) {
        return true;
    }
    let expires_at = sidebar_thread_timestamp(session).saturating_add(ACTIVE_THREAD_WINDOW_SECONDS);
    if expires_at <= now {
        return false;
    }
    *refresh_at = Some(refresh_at.map_or(expires_at, |at| at.min(expires_at)));
    true
}

pub(in crate::app) fn active_sidebar_sessions<'a>(
    state: &'a PersistedState,
    unseen: &HashSet<Uuid>,
    now: u64,
) -> impl Iterator<Item = &'a AgentSession> {
    state.sessions.iter().filter(move |session| {
        session.has_started()
            && !state.sidebar_hidden_projects.contains(&session.project_id)
            && active_thread(session, unseen, now, &mut None)
    })
}

fn sidebar_thread_rows(
    sessions: &[&AgentSession],
    scope: SidebarScope,
    projectless: &HashSet<Uuid>,
    state: &PersistedState,
    unseen: &HashSet<Uuid>,
    now: u64,
) -> (Vec<SidebarRow>, usize, Option<u64>) {
    let mut rows = Vec::new();
    let mut waiting = 0;
    let mut active_refresh_at: Option<u64> = None;
    let folder_projects = match scope {
        SidebarScope::Folder(id) => state
            .sidebar_project_groups
            .iter()
            .find(|group| group.id == id)
            .into_iter()
            .flat_map(|group| group.projects.iter().copied())
            .collect::<HashSet<_>>(),
        _ => HashSet::new(),
    };
    for session in sessions
        .iter()
        .filter(|s| !state.sidebar_hidden_projects.contains(&s.project_id))
    {
        let is_waiting = session.status == SessionStatus::Waiting;
        waiting += usize::from(is_waiting);
        let included = match scope {
            SidebarScope::Waiting => is_waiting,
            SidebarScope::Active => active_thread(session, unseen, now, &mut active_refresh_at),
            SidebarScope::Folder(_) => folder_projects.contains(&session.project_id),
            SidebarScope::Project(SidebarGroup::Project(id)) => session.project_id == id,
            SidebarScope::Project(SidebarGroup::Projectless) => {
                projectless.contains(&session.project_id)
            }
        };
        if included {
            rows.push(SidebarRow::Session(session.id));
        }
    }
    (rows, waiting, active_refresh_at)
}

pub(in crate::app) fn append_sidebar_project_collections(
    rows: &mut Vec<SidebarRow>,
    sections: Vec<Vec<SidebarRow>>,
    groups: &[SidebarProjectGroup],
    hidden_projects: &HashSet<Uuid>,
) {
    let mut membership = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        for project in &group.projects {
            membership.entry(*project).or_insert(index);
        }
    }
    let mut buckets = vec![Vec::new(); groups.len() + 1];
    let mut chats = Vec::new();
    for section in sections {
        if matches!(section.first(), Some(SidebarRow::Header(SidebarGroup::Project(id))) if hidden_projects.contains(id))
        {
            continue;
        }
        if section.first() == Some(&SidebarRow::Header(SidebarGroup::Projectless)) {
            chats = section;
            continue;
        }
        let index = match section.first() {
            Some(SidebarRow::Header(SidebarGroup::Project(id))) => {
                membership.get(id).copied().unwrap_or(groups.len())
            }
            _ => groups.len(),
        };
        buckets[index].extend(
            section
                .into_iter()
                .filter(|row| *row != SidebarRow::GroupSpacer),
        );
    }
    rows.push(SidebarRow::Collection(SidebarCollection::Projects));
    rows.append(buckets.last_mut().unwrap());
    for (group, mut bucket) in groups.iter().zip(buckets) {
        rows.push(SidebarRow::Collection(SidebarCollection::Group(group.id)));
        if !group.collapsed {
            rows.append(&mut bucket);
        }
    }
    rows.append(&mut chats);
}

/// Folders and projects have separate manual orders.
pub(in crate::app) fn sidebar_reorder_siblings(
    rows: &[SidebarRow],
    row: SidebarRow,
) -> Vec<SidebarRow> {
    match row {
        SidebarRow::Collection(SidebarCollection::Group(_)) => rows
            .iter()
            .copied()
            .filter(|row| matches!(row, SidebarRow::Collection(SidebarCollection::Group(_))))
            .collect(),
        SidebarRow::Header(SidebarGroup::Project(_)) => rows
            .iter()
            .copied()
            .filter(|row| matches!(row, SidebarRow::Header(SidebarGroup::Project(_))))
            .collect(),
        _ => Vec::new(),
    }
}

impl Michelle {
    pub(in crate::app) fn collapse_all_sidebar_groups(&mut self, cx: &mut Context<Self>) {
        let changed = self
            .state
            .sidebar_project_groups
            .iter()
            .any(|group| !group.collapsed);
        for group in &mut self.state.sidebar_project_groups {
            group.collapsed = true;
        }
        if changed {
            self.save_sidebar_presentation(cx);
        }
    }

    pub(in crate::app) fn remove_sidebar_collection(
        &mut self,
        id: Uuid,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.state.remove_sidebar_project_group(id) {
            return false;
        }
        if self.sidebar_ui.rename_row == Some(SidebarRow::Collection(SidebarCollection::Group(id)))
        {
            self.sidebar_ui.rename_row = None;
        }
        if self.sidebar_ui.scope == SidebarScope::Folder(id) {
            self.set_sidebar_scope(SidebarScope::Active, cx);
        }
        self.save_sidebar_presentation(cx);
        true
    }
}

pub(in crate::app) fn sidebar_session_selected(
    selected_session: Option<Uuid>,
    pending_session: Option<Uuid>,
    session_id: Uuid,
) -> bool {
    pending_session.map_or(selected_session == Some(session_id), |pending| {
        pending == session_id
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_date_inputs_cover_projects_outside_the_open_list() {
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        let mut recent = AgentSession::new(project, ProviderKind::Codex);
        recent.created_at = 2 * ACTIVE_THREAD_WINDOW_SECONDS;
        let mut archived = AgentSession::new(other_project, ProviderKind::Codex);
        archived.created_at = 1;
        let sessions = [&recent, &archived];
        let mut threads = SidebarThreads {
            rows: Rc::new(vec![SidebarRow::Session(recent.id)]),
            ..Default::default()
        };
        let timestamps = threads.timestamps_for(&sessions);
        assert_eq!(
            timestamps.as_slice(),
            &[
                (recent.id, recent.created_at),
                (archived.id, archived.created_at)
            ]
        );
        threads.timestamps = timestamps.clone();

        threads.rows = Rc::new(vec![SidebarRow::Session(archived.id)]);
        assert!(Arc::ptr_eq(&timestamps, &threads.timestamps_for(&sessions)));
    }

    #[test]
    fn active_sidebar_keeps_the_next_deadline_when_a_chat_expires() {
        let project = Uuid::new_v4();
        let state = PersistedState::empty();
        let mut first = AgentSession::new(project, ProviderKind::Codex);
        let mut second = AgentSession::new(project, ProviderKind::Codex);
        first.created_at = 10;
        second.created_at = 11;
        let first_deadline = first.created_at + ACTIVE_THREAD_WINDOW_SECONDS;
        let list = |now| {
            sidebar_thread_rows(
                &[&second, &first],
                SidebarScope::Active,
                &HashSet::new(),
                &state,
                &HashSet::new(),
                now,
            )
        };
        assert_eq!(list(first_deadline - 1).2, Some(first_deadline));
        assert_eq!(
            list(first_deadline),
            (
                vec![SidebarRow::Session(second.id)],
                0,
                Some(first_deadline + 1)
            )
        );
        assert_eq!(list(first_deadline + 1), (Vec::new(), 0, None));
    }

    #[test]
    fn chat_search_covers_the_entire_active_scope_across_projects() {
        let now = ACTIVE_THREAD_WINDOW_SECONDS * 3;
        let mut state = PersistedState::fresh(PathBuf::from("/tmp/chat-search"));
        let project = state.projects[0].id;
        let hidden = Uuid::new_v4();
        state.sidebar_hidden_projects.insert(hidden);
        let mut unseen = HashSet::new();
        // Keep the initial draft, plus more started sessions than fit on one page.
        for index in 0..65 {
            let mut session = state.new_session(
                if index == 0 { hidden } else { project },
                ProviderKind::Codex,
            );
            session.detail_loaded = false;
            session.created_at = if index < 4 {
                now - ACTIVE_THREAD_WINDOW_SECONDS
            } else {
                now
            };
            if index < 2 {
                session.status = SessionStatus::Working;
            } else if index == 2 {
                unseen.insert(session.id);
            }
            state.sessions.push(session);
        }
        let started = state
            .sessions
            .iter()
            .filter(|s| s.has_started())
            .collect::<Vec<_>>();
        let (sidebar, _, _) = sidebar_thread_rows(
            &started,
            SidebarScope::Active,
            &HashSet::new(),
            &state,
            &unseen,
            now,
        );
        let chats = active_sidebar_sessions(&state, &unseen, now)
            .map(|session| SidebarRow::Session(session.id))
            .collect::<Vec<_>>();
        assert_eq!(chats.len(), 63);
        assert_eq!(chats, sidebar);
    }

    #[test]
    fn sidebar_scopes_show_their_project_or_actionable_threads() {
        let project = Uuid::from_u128(1);
        let other_project = Uuid::from_u128(2);
        let mut state = PersistedState::fresh(PathBuf::from("/tmp/sidebar-scopes"));
        let now = 3 * ACTIVE_THREAD_WINDOW_SECONDS;
        let make_session = |project, status| {
            let mut session = state.new_session(project, ProviderKind::Codex);
            session.status = status;
            session.created_at = now - ACTIVE_THREAD_WINDOW_SECONDS;
            session
        };
        let working = make_session(project, SessionStatus::Working);
        let waiting = make_session(other_project, SessionStatus::Waiting);
        let unread = make_session(project, SessionStatus::Failed);
        let read = make_session(project, SessionStatus::Idle);
        let hidden = make_session(Uuid::from_u128(3), SessionStatus::Waiting);
        let mut opened = make_session(other_project, SessionStatus::Idle);
        opened.last_reply_at = Some(now - 60);
        let outside = make_session(Uuid::from_u128(5), SessionStatus::Idle);
        let sorted = [
            &waiting, &hidden, &working, &unread, &read, &opened, &outside,
        ];
        let folder = Uuid::from_u128(4);
        state.sidebar_hidden_projects.insert(hidden.project_id);
        state.sidebar_project_groups.push(SidebarProjectGroup {
            id: folder,
            name: "Folder".into(),
            collapsed: true,
            projects: vec![project, other_project, hidden.project_id],
        });
        let unseen = HashSet::from([unread.id]);
        let list = |scope, now| {
            sidebar_thread_rows(
                &sorted,
                scope,
                &HashSet::from([other_project]),
                &state,
                &unseen,
                now,
            )
        };
        let row = |session: &AgentSession| SidebarRow::Session(session.id);

        assert_eq!(
            list(SidebarScope::Folder(folder), now),
            (
                vec![
                    row(&waiting),
                    row(&working),
                    row(&unread),
                    row(&read),
                    row(&opened)
                ],
                1,
                None,
            ),
        );
        assert_eq!(
            list(SidebarScope::Waiting, now),
            (vec![row(&waiting)], 1, None)
        );
        assert_eq!(
            list(SidebarScope::Active, now),
            (
                vec![row(&waiting), row(&working), row(&unread), row(&opened)],
                1,
                Some(now - 60 + ACTIVE_THREAD_WINDOW_SECONDS),
            ),
        );
        assert_eq!(
            list(SidebarScope::Project(SidebarGroup::Project(project)), now),
            (vec![row(&working), row(&unread), row(&read)], 1, None),
        );
        assert_eq!(
            list(SidebarScope::Project(SidebarGroup::Projectless), now),
            (vec![row(&waiting), row(&opened)], 1, None),
        );
        assert_eq!(
            list(
                SidebarScope::Active,
                now - 60 + ACTIVE_THREAD_WINDOW_SECONDS
            ),
            (vec![row(&waiting), row(&working), row(&unread)], 1, None),
        );
    }
}
