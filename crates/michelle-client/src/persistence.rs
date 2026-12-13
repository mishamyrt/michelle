//! Desktop-owned preferences and RPC proxies for daemon-owned task state.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Command, DaemonExposureSettings, DaemonSettings, DaemonSupervisor, ResponsePayload};
use michelle_protocol::computer_use::ComputerAppGrant;
use michelle_protocol::i18n::AppLanguage;
use michelle_protocol::identity::DATA_DIRECTORY_NAME;
use michelle_protocol::model::{
    AgentSession, FavoriteModel, Project, ProviderKind, ProviderResumeCursor,
    ProviderSessionHistory, ProviderSessionSummary, RuntimeMode,
};
use michelle_protocol::theme::ThemePreference;

pub use michelle_protocol::persistence::{
    ComposerDraft, ComposerDraftAttachment, ComposerDraftChange, ComposerDraftKey,
    ComposerDraftTarget, ComposerDrafts, SessionMessageMatch,
};

mod app_files;
use app_files::AppFileSaveQueue;
pub use app_files::AppFileWriter;

const STATE_VERSION: u32 = 5;
const APP_STATE_VERSION: u32 = 1;

pub const DEFAULT_SIDEBAR_WIDTH: f32 = 252.0;
pub const DEFAULT_RIGHT_PANEL_WIDTH: f32 = 460.0;

/// Legacy preference retained when loading and saving desktop layouts.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarOrdering {
    #[default]
    Newest,
    Oldest,
    Manual,
}

/// Desktop-owned collections; unassigned projects belong to trailing Projects.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SidebarProjectGroup {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub projects: Vec<Uuid>,
    #[serde(default)]
    pub collapsed: bool,
}

fn default_sidebar_visibility() -> bool {
    true
}

fn default_right_panel_visibility() -> bool {
    false
}

fn default_computer_use_enabled() -> bool {
    false
}

fn default_provider() -> ProviderKind {
    ProviderKind::Codex
}

fn default_sidebar_width() -> f32 {
    DEFAULT_SIDEBAR_WIDTH
}

fn default_right_panel_width() -> f32 {
    DEFAULT_RIGHT_PANEL_WIDTH
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RememberedModelTraits {
    provider: ProviderKind,
    model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    context_window: Option<String>,
}

/// Remote composer-draft proxy. Draft bytes and attachments remain owned by
/// the daemon even though the desktop keeps an in-memory editing snapshot.
#[derive(Clone)]
pub struct ComposerDraftStore {
    daemon: DaemonSupervisor,
    save_state: Arc<Mutex<ComposerDraftSaveState>>,
}

#[derive(Default)]
struct ComposerDraftSaveState {
    snapshot: ComposerDrafts,
    latest_generation: u64,
}

impl ComposerDraftStore {
    pub fn remote(daemon: DaemonSupervisor) -> Self {
        Self {
            daemon,
            save_state: Arc::new(Mutex::new(ComposerDraftSaveState::default())),
        }
    }

    pub fn load(&self) -> io::Result<ComposerDrafts> {
        match self
            .daemon
            .client()
            .request(Uuid::nil(), Uuid::nil(), Command::LoadComposerDrafts)
            .map_err(to_io_error)?
        {
            ResponsePayload::ComposerDrafts { drafts } => {
                self.save_state.lock().snapshot = drafts.clone();
                Ok(drafts)
            }
            _ => Err(io::Error::other(
                "Michelle daemon returned an invalid composer-drafts response",
            )),
        }
    }

    pub fn save(&self, drafts: ComposerDrafts, generation: u64) -> io::Result<()> {
        // Serialize this client's detached background saves and compare only
        // against its last local snapshot. A second client may add or remove
        // other keys without those changes being interpreted as ours.
        let mut state = self.save_state.lock();
        if generation < state.latest_generation {
            return Ok(());
        }
        let changes = composer_draft_changes(&state.snapshot, &drafts);
        if changes.is_empty() {
            state.latest_generation = generation;
            return Ok(());
        }
        match self
            .daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::ApplyComposerDraftChanges { changes },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::Ack => {
                state.snapshot = drafts;
                state.latest_generation = generation;
                Ok(())
            }
            _ => Err(io::Error::other(
                "Michelle daemon returned an invalid composer-drafts save response",
            )),
        }
    }
}

fn composer_draft_changes(
    previous: &ComposerDrafts,
    next: &ComposerDrafts,
) -> Vec<ComposerDraftChange> {
    let mut changes = Vec::new();
    collect_composer_draft_changes(
        &previous.new_sessions,
        &next.new_sessions,
        |project_id| ComposerDraftTarget::NewSession { project_id },
        &mut changes,
    );
    collect_composer_draft_changes(
        &previous.sessions,
        &next.sessions,
        |session_id| ComposerDraftTarget::Session { session_id },
        &mut changes,
    );
    changes
}

fn collect_composer_draft_changes(
    previous: &HashMap<Uuid, ComposerDraft>,
    next: &HashMap<Uuid, ComposerDraft>,
    target: impl Fn(Uuid) -> ComposerDraftTarget,
    changes: &mut Vec<ComposerDraftChange>,
) {
    for (id, draft) in next {
        if previous.get(id) != Some(draft) {
            changes.push(ComposerDraftChange {
                target: target(*id),
                draft: Some(draft.clone()),
            });
        }
    }
    for id in previous.keys() {
        if !next.contains_key(id) {
            changes.push(ComposerDraftChange {
                target: target(*id),
                draft: None,
            });
        }
    }
}

/// Last observed main-window frame in logical pixels. GPUI window bounds are
/// relative to the display the window sits on, so the frame only means
/// something together with `display` — the stable display UUID (Zed persists
/// the same pair; display *ids* renumber across reboots and replugs). While
/// the window is maximized or fullscreen these bounds keep the floating frame
/// the window returns to, not the screen-filling one.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct PersistedWindowState {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<Uuid>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarGesture {
    #[default]
    Swipe,
    OptionSwipe,
    Off,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct AppSettings {
    pub favorite_models: Vec<FavoriteModel>,
    pub theme: ThemePreference,
    /// Legacy single choice, migrated when loading desktop settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme_name: Option<String>,
    /// Built-in key or user filename. An absent choice uses System.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light_theme: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark_theme: Option<String>,
    pub language: AppLanguage,
    /// Base text size for messages, documents and prompt input, in logical
    /// pixels. The legacy disk key preserves preferences and rollback support.
    #[serde(rename = "ui_font_size")]
    pub content_font_size: f32,
    /// Text size for code surfaces — the file editor, diffs, code blocks,
    /// and tool output — in pixels. Hand-edited values are clamped when
    /// applied.
    pub code_font_size: f32,
    pub render_math: bool,
    pub sidebar_gesture: SidebarGesture,
    pub daemon_exposure: DaemonExposureSettings,
    /// Preferred target of the header's "open project in app" control, by
    /// catalog id. `None` — and an id no longer installed — fall back to the
    /// platform file manager.
    pub open_in_app: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            favorite_models: Vec::new(),
            theme: ThemePreference::System,
            theme_name: None,
            light_theme: None,
            dark_theme: None,
            language: AppLanguage::default(),
            content_font_size: DEFAULT_CONTENT_FONT_SIZE,
            code_font_size: DEFAULT_CODE_FONT_SIZE,
            render_math: true,
            sidebar_gesture: SidebarGesture::default(),
            daemon_exposure: DaemonExposureSettings::default(),
            open_in_app: None,
        }
    }
}

pub const DEFAULT_CONTENT_FONT_SIZE: f32 = 14.0;
pub const DEFAULT_CODE_FONT_SIZE: f32 = 13.0;

/// Bounds a possibly hand-edited font size to something the layout survives.
fn sanitized_font_size(size: f32, fallback: f32) -> f32 {
    if size.is_finite() {
        size.clamp(9.0, 24.0)
    } else {
        fallback
    }
}

pub fn sanitized_content_font_size(size: f32) -> f32 {
    sanitized_font_size(size, DEFAULT_CONTENT_FONT_SIZE)
}

pub fn sanitized_code_font_size(size: f32) -> f32 {
    sanitized_font_size(size, DEFAULT_CODE_FONT_SIZE)
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct AppState {
    app_state_version: u32,
    #[serde(default)]
    selected_project: Option<Uuid>,
    #[serde(default)]
    selected_session: Option<Uuid>,
    #[serde(default = "default_provider")]
    last_provider: ProviderKind,
    #[serde(default)]
    last_runtime_mode: RuntimeMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_context_window: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    remembered_model_traits: Vec<RememberedModelTraits>,
    #[serde(default = "default_sidebar_visibility")]
    sidebar_visible: bool,
    #[serde(default = "default_right_panel_visibility")]
    right_panel_visible: bool,
    #[serde(default = "default_sidebar_width")]
    sidebar_width: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sidebar_navigation_width: Option<f32>,
    #[serde(default)]
    sidebar_ordering: SidebarOrdering,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sidebar_session_order: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sidebar_project_order: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sidebar_project_groups: Vec<SidebarProjectGroup>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    project_display_names: HashMap<Uuid, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    sidebar_folder_colors: HashMap<Uuid, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    project_icons: HashMap<Uuid, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    project_icon_colors: HashMap<Uuid, String>,
    #[serde(default)]
    sidebar_projects_collapsed: bool,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    sidebar_pinned_projects: HashSet<Uuid>,
    #[serde(default)]
    sidebar_pinned_collapsed: bool,
    #[serde(default)]
    sidebar_activity_collapsed: bool,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    sidebar_collapsed_projects: HashSet<Uuid>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    sidebar_hidden_projects: HashSet<Uuid>,
    #[serde(default = "default_right_panel_width")]
    right_panel_width: f32,
    /// Whether markdown files in the right panel open as a rendered preview
    /// instead of source. One global mode, not per file.
    #[serde(default)]
    markdown_preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_state: Option<PersistedWindowState>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PersistedState {
    pub version: u32,
    pub projects: Vec<Project>,
    pub sessions: Vec<AgentSession>,
    pub selected_project: Option<Uuid>,
    pub selected_session: Option<Uuid>,
    pub last_provider: ProviderKind,
    #[serde(default)]
    pub last_runtime_mode: RuntimeMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_context_window: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remembered_model_traits: Vec<RememberedModelTraits>,
    #[serde(flatten)]
    pub app_settings: AppSettings,
    #[serde(default = "default_sidebar_visibility")]
    pub sidebar_visible: bool,
    #[serde(default = "default_right_panel_visibility")]
    pub right_panel_visible: bool,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_navigation_width: Option<f32>,
    #[serde(default)]
    pub sidebar_ordering: SidebarOrdering,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sidebar_session_order: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sidebar_project_order: Vec<Uuid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sidebar_project_groups: Vec<SidebarProjectGroup>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    project_display_names: HashMap<Uuid, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub sidebar_folder_colors: HashMap<Uuid, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub project_icons: HashMap<Uuid, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub project_icon_colors: HashMap<Uuid, String>,
    #[serde(default)]
    pub sidebar_projects_collapsed: bool,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub sidebar_pinned_projects: HashSet<Uuid>,
    #[serde(default)]
    pub sidebar_pinned_collapsed: bool,
    #[serde(default)]
    pub sidebar_activity_collapsed: bool,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub sidebar_collapsed_projects: HashSet<Uuid>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub sidebar_hidden_projects: HashSet<Uuid>,
    #[serde(default = "default_right_panel_width")]
    pub right_panel_width: f32,
    /// Whether markdown files in the right panel open as a rendered preview
    /// instead of source. One global mode, not per file.
    #[serde(default)]
    pub markdown_preview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_state: Option<PersistedWindowState>,
    #[serde(default = "default_computer_use_enabled")]
    pub computer_use_enabled: bool,
    #[serde(default)]
    pub computer_use_allowed_apps: Vec<ComputerAppGrant>,
    #[serde(default)]
    pub disabled_providers: Vec<ProviderKind>,
    #[serde(default)]
    pub provider_binary_overrides: HashMap<ProviderKind, String>,
    #[serde(skip)]
    daemon_settings_extra: BTreeMap<String, serde_json::Value>,
    #[serde(skip)]
    dirty_sessions: HashSet<Uuid>,
}

impl PersistedState {
    pub fn project_name<'a>(&'a self, project: &'a Project) -> &'a str {
        self.project_display_names
            .get(&project.id)
            .map_or(project.name.as_str(), String::as_str)
    }

    pub fn project_display_name(&self, project: &Project) -> String {
        self.project_display_names
            .get(&project.id)
            .cloned()
            .unwrap_or_else(|| project.display_name())
    }

    pub fn rename_project_for_display(&mut self, id: Uuid, name: &str) -> bool {
        let name = name.trim();
        let Some(project) = self
            .projects
            .iter()
            .find(|project| project.id == id && !project.is_projectless())
        else {
            return false;
        };
        if name.is_empty() || self.project_name(project) == name {
            return false;
        }
        if name == project.name {
            self.project_display_names.remove(&id);
        } else {
            self.project_display_names.insert(id, name.to_owned());
        }
        true
    }

    pub fn reset_project_display_name(&mut self, id: Uuid) -> bool {
        self.project_display_names.remove(&id).is_some()
    }

    /// Remove the project, its chats, and their sidebar presentation.
    pub fn remove_sidebar_project(&mut self, id: Uuid) -> bool {
        if !self
            .projects
            .iter()
            .any(|project| project.id == id && !project.is_projectless())
        {
            return false;
        }
        let removed = self
            .sessions
            .iter()
            .filter(|session| session.project_id == id)
            .map(|session| session.id)
            .collect::<HashSet<_>>();
        self.projects.retain(|project| project.id != id);
        self.project_icons.remove(&id);
        self.project_icon_colors.remove(&id);
        self.project_display_names.remove(&id);
        self.sessions.retain(|session| session.project_id != id);
        self.dirty_sessions
            .retain(|session| !removed.contains(session));
        self.sidebar_session_order
            .retain(|session| !removed.contains(session));
        self.sidebar_project_order.retain(|project| *project != id);
        self.sidebar_hidden_projects.remove(&id);
        self.sidebar_pinned_projects.remove(&id);
        self.sidebar_collapsed_projects.remove(&id);
        for group in &mut self.sidebar_project_groups {
            group.projects.retain(|project| *project != id);
        }
        if self.selected_project == Some(id) {
            self.selected_project = None;
        }
        if self
            .selected_session
            .is_some_and(|session| removed.contains(&session))
        {
            self.selected_session = None;
        }
        true
    }

    pub fn set_sidebar_project_pinned(&mut self, project: Uuid, pinned: bool) -> bool {
        if !self
            .projects
            .iter()
            .any(|item| item.id == project && !item.is_projectless())
        {
            return false;
        }
        if pinned {
            self.sidebar_pinned_projects.insert(project)
        } else {
            self.sidebar_pinned_projects.remove(&project)
        }
    }

    pub fn sidebar_group_for_project(&self, project: Uuid) -> Option<Uuid> {
        self.sidebar_project_groups
            .iter()
            .find(|group| group.projects.contains(&project))
            .map(|group| group.id)
    }

    pub fn create_sidebar_project_group(&mut self, name: &str) -> Option<Uuid> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let id = Uuid::new_v4();
        self.sidebar_project_groups.push(SidebarProjectGroup {
            id,
            name: name.to_owned(),
            projects: Vec::new(),
            collapsed: false,
        });
        Some(id)
    }

    pub fn rename_sidebar_project_group(&mut self, id: Uuid, name: &str) -> bool {
        let name = name.trim();
        let Some(group) = self
            .sidebar_project_groups
            .iter_mut()
            .find(|group| group.id == id)
        else {
            return false;
        };
        if name.is_empty() || group.name == name {
            return false;
        }
        group.name = name.to_owned();
        true
    }

    pub fn remove_sidebar_project_group(&mut self, id: Uuid) -> bool {
        let count = self.sidebar_project_groups.len();
        self.sidebar_project_groups.retain(|group| group.id != id);
        self.sidebar_folder_colors.remove(&id);
        self.sidebar_project_groups.len() != count
    }

    pub fn move_project_to_sidebar_group(&mut self, project: Uuid, target: Option<Uuid>) -> bool {
        if !self
            .projects
            .iter()
            .any(|item| item.id == project && !item.is_projectless())
            || target.is_some_and(|id| {
                !self
                    .sidebar_project_groups
                    .iter()
                    .any(|group| group.id == id)
            })
            || self.sidebar_group_for_project(project) == target
        {
            return false;
        }
        for group in &mut self.sidebar_project_groups {
            group.projects.retain(|id| *id != project);
            if Some(group.id) == target {
                group.projects.push(project);
            }
        }
        true
    }

    pub fn reorder_sidebar_project_group(&mut self, source: Uuid, target: Option<Uuid>) -> bool {
        let Some(from) = self
            .sidebar_project_groups
            .iter()
            .position(|group| group.id == source)
        else {
            return false;
        };
        let to = match target {
            Some(target) => match self
                .sidebar_project_groups
                .iter()
                .position(|group| group.id == target)
            {
                Some(to) => to,
                None => return false,
            },
            None => self.sidebar_project_groups.len() - 1,
        };
        if from == to {
            return false;
        }
        let group = self.sidebar_project_groups.remove(from);
        self.sidebar_project_groups.insert(to, group);
        true
    }

    pub fn session_mut(&mut self, id: Uuid) -> Option<&mut AgentSession> {
        let session = self.sessions.iter_mut().find(|session| session.id == id)?;
        self.dirty_sessions.insert(id);
        Some(session)
    }

    pub fn mark_session_dirty(&mut self, id: Uuid) {
        self.dirty_sessions.insert(id);
    }

    pub fn push_session(&mut self, session: AgentSession) {
        self.dirty_sessions.insert(session.id);
        self.sessions.push(session);
    }

    pub fn empty() -> Self {
        Self {
            version: STATE_VERSION,
            projects: Vec::new(),
            sessions: Vec::new(),
            selected_project: None,
            selected_session: None,
            last_provider: ProviderKind::Codex,
            last_runtime_mode: RuntimeMode::default(),
            last_model: None,
            last_reasoning_effort: None,
            last_service_tier: None,
            last_context_window: None,
            remembered_model_traits: Vec::new(),
            app_settings: AppSettings::default(),
            sidebar_visible: true,
            right_panel_visible: false,
            sidebar_width: DEFAULT_SIDEBAR_WIDTH,
            sidebar_navigation_width: None,
            sidebar_ordering: SidebarOrdering::Newest,
            sidebar_session_order: Vec::new(),
            sidebar_project_order: Vec::new(),
            sidebar_project_groups: Vec::new(),
            project_display_names: HashMap::new(),
            sidebar_folder_colors: HashMap::new(),
            project_icons: HashMap::new(),
            project_icon_colors: HashMap::new(),
            sidebar_projects_collapsed: false,
            sidebar_pinned_projects: HashSet::new(),
            sidebar_pinned_collapsed: false,
            sidebar_activity_collapsed: false,
            sidebar_collapsed_projects: HashSet::new(),
            sidebar_hidden_projects: HashSet::new(),
            right_panel_width: DEFAULT_RIGHT_PANEL_WIDTH,
            markdown_preview: false,
            window_state: None,
            computer_use_enabled: false,
            computer_use_allowed_apps: Vec::new(),
            disabled_providers: Vec::new(),
            provider_binary_overrides: HashMap::new(),
            daemon_settings_extra: BTreeMap::new(),
            dirty_sessions: HashSet::new(),
        }
    }

    pub fn fresh(cwd: PathBuf) -> Self {
        let project = Project::from_path(cwd);
        let session = AgentSession::new(project.id, ProviderKind::Codex);
        Self {
            selected_project: Some(project.id),
            selected_session: Some(session.id),
            projects: vec![project],
            sessions: vec![session],
            ..Self::empty()
        }
    }

    pub fn new_session(&self, project_id: Uuid, provider: ProviderKind) -> AgentSession {
        let mut session = AgentSession::new(project_id, provider);
        session.runtime_mode = self.last_runtime_mode;
        if provider == self.last_provider {
            session.model.clone_from(&self.last_model);
            session
                .reasoning_effort
                .clone_from(&self.last_reasoning_effort);
            session.service_tier.clone_from(&self.last_service_tier);
            session.context_window.clone_from(&self.last_context_window);
        }
        session
    }

    pub fn remember_model_traits(
        &mut self,
        provider: ProviderKind,
        model: &str,
        reasoning_effort: Option<String>,
        service_tier: Option<String>,
        context_window: Option<String>,
    ) {
        let existing = self
            .remembered_model_traits
            .iter()
            .position(|traits| traits.provider == provider && traits.model == model);
        if reasoning_effort.is_none() && service_tier.is_none() && context_window.is_none() {
            if let Some(index) = existing {
                self.remembered_model_traits.remove(index);
            }
            return;
        }
        if let Some(index) = existing {
            let traits = &mut self.remembered_model_traits[index];
            traits.reasoning_effort = reasoning_effort;
            traits.service_tier = service_tier;
            traits.context_window = context_window;
        } else {
            self.remembered_model_traits.push(RememberedModelTraits {
                provider,
                model: model.to_owned(),
                reasoning_effort,
                service_tier,
                context_window,
            });
        }
    }

    pub fn model_traits_for(
        &self,
        provider: ProviderKind,
        model: &str,
    ) -> (Option<String>, Option<String>, Option<String>) {
        self.remembered_model_traits
            .iter()
            .find(|traits| traits.provider == provider && traits.model == model)
            .map(|traits| {
                (
                    traits.reasoning_effort.clone(),
                    traits.service_tier.clone(),
                    traits.context_window.clone(),
                )
            })
            .unwrap_or_default()
    }

    pub fn daemon_settings(&self) -> DaemonSettings {
        DaemonSettings {
            computer_use_enabled: self.computer_use_enabled,
            computer_use_allowed_apps: self.computer_use_allowed_apps.clone(),
            disabled_providers: self.disabled_providers.clone(),
            provider_binary_overrides: self.provider_binary_overrides.clone(),
            extra: self.daemon_settings_extra.clone(),
        }
    }

    pub fn apply_daemon_settings(&mut self, settings: DaemonSettings) {
        self.computer_use_enabled =
            crate::computer_use::resolve_enabled(settings.computer_use_enabled);
        self.computer_use_allowed_apps = settings.computer_use_allowed_apps;
        self.disabled_providers = settings.disabled_providers;
        self.provider_binary_overrides = settings.provider_binary_overrides;
        self.daemon_settings_extra = settings.extra;
    }

    fn app_state(&self) -> AppState {
        AppState {
            app_state_version: APP_STATE_VERSION,
            selected_project: self.selected_project,
            selected_session: self.persistable_selected_session(),
            last_provider: self.last_provider,
            last_runtime_mode: self.last_runtime_mode,
            last_model: self.last_model.clone(),
            last_reasoning_effort: self.last_reasoning_effort.clone(),
            last_service_tier: self.last_service_tier.clone(),
            last_context_window: self.last_context_window.clone(),
            remembered_model_traits: self.remembered_model_traits.clone(),
            sidebar_visible: self.sidebar_visible,
            right_panel_visible: self.right_panel_visible,
            sidebar_width: self.sidebar_width,
            sidebar_navigation_width: self.sidebar_navigation_width,
            sidebar_ordering: self.sidebar_ordering,
            sidebar_session_order: self.sidebar_session_order.clone(),
            sidebar_project_order: self.sidebar_project_order.clone(),
            sidebar_project_groups: self.sidebar_project_groups.clone(),
            project_display_names: self.project_display_names.clone(),
            sidebar_folder_colors: self.sidebar_folder_colors.clone(),
            project_icons: self.project_icons.clone(),
            project_icon_colors: self.project_icon_colors.clone(),
            sidebar_projects_collapsed: self.sidebar_projects_collapsed,
            sidebar_pinned_projects: self.sidebar_pinned_projects.clone(),
            sidebar_pinned_collapsed: self.sidebar_pinned_collapsed,
            sidebar_activity_collapsed: self.sidebar_activity_collapsed,
            sidebar_collapsed_projects: self.sidebar_collapsed_projects.clone(),
            sidebar_hidden_projects: self.sidebar_hidden_projects.clone(),
            right_panel_width: self.right_panel_width,
            markdown_preview: self.markdown_preview,
            window_state: self.window_state,
        }
    }

    fn apply_app_settings(&mut self, mut settings: AppSettings) {
        if let Some(file) = settings.theme_name.take() {
            settings.light_theme.get_or_insert_with(|| file.clone());
            settings.dark_theme.get_or_insert(file);
        }
        self.app_settings = AppSettings {
            content_font_size: sanitized_content_font_size(settings.content_font_size),
            code_font_size: sanitized_code_font_size(settings.code_font_size),
            ..settings
        };
    }

    fn apply_app_state(&mut self, app_state: AppState) {
        self.selected_project = app_state.selected_project;
        self.selected_session = app_state.selected_session;
        self.last_provider = app_state.last_provider;
        self.last_runtime_mode = app_state.last_runtime_mode;
        self.last_model = app_state.last_model;
        self.last_reasoning_effort = app_state.last_reasoning_effort;
        self.last_service_tier = app_state.last_service_tier;
        self.last_context_window = app_state.last_context_window;
        self.remembered_model_traits = app_state.remembered_model_traits;
        self.sidebar_visible = app_state.sidebar_visible;
        self.right_panel_visible = app_state.right_panel_visible;
        self.sidebar_width = app_state.sidebar_width;
        self.sidebar_navigation_width = app_state.sidebar_navigation_width;
        self.sidebar_ordering = app_state.sidebar_ordering;
        self.sidebar_session_order = app_state.sidebar_session_order;
        self.sidebar_project_order = app_state.sidebar_project_order;
        self.sidebar_project_groups = app_state.sidebar_project_groups;
        self.project_display_names = app_state.project_display_names;
        self.sidebar_folder_colors = app_state.sidebar_folder_colors;
        self.project_icons = app_state.project_icons;
        self.project_icon_colors = app_state.project_icon_colors;
        self.sidebar_projects_collapsed = app_state.sidebar_projects_collapsed;
        self.sidebar_pinned_projects = app_state.sidebar_pinned_projects;
        self.sidebar_pinned_collapsed = app_state.sidebar_pinned_collapsed;
        self.sidebar_activity_collapsed = app_state.sidebar_activity_collapsed;
        self.sidebar_collapsed_projects = app_state.sidebar_collapsed_projects;
        self.sidebar_hidden_projects = app_state.sidebar_hidden_projects;
        self.right_panel_width = app_state.right_panel_width;
        self.markdown_preview = app_state.markdown_preview;
        self.window_state = app_state.window_state;
    }

    fn persistable_selected_session(&self) -> Option<Uuid> {
        self.selected_session.filter(|selected| {
            self.sessions
                .iter()
                .any(|session| session.id == *selected && session.has_started())
        })
    }

    fn ensure_runtime_session(&mut self) {
        if self
            .selected_session
            .is_some_and(|selected| self.sessions.iter().any(|session| session.id == selected))
        {
            return;
        }
        self.selected_session = None;
        let Some(project_id) = self
            .selected_project
            .filter(|selected| self.projects.iter().any(|project| project.id == *selected))
        else {
            return;
        };
        let session = self.new_session(project_id, self.last_provider);
        self.selected_session = Some(session.id);
        self.sessions.push(session);
    }

    fn migrate_loaded(&mut self) {
        for session in &mut self.sessions {
            let checkpoint_totals_current = session.turns.iter().all(|turn| {
                turn.checkpoint
                    .as_ref()
                    .is_none_or(michelle_protocol::model::Checkpoint::totals_are_current)
            });
            let before = (
                session.turns.len(),
                session.last_reply_at,
                session.provider_cursor.is_some(),
            );
            session.migrate_legacy_state();
            session.backfill_last_reply_at();
            if !checkpoint_totals_current
                || before
                    != (
                        session.turns.len(),
                        session.last_reply_at,
                        session.provider_cursor.is_some(),
                    )
            {
                self.dirty_sessions.insert(session.id);
            }
        }
        self.version = STATE_VERSION;
        normalize_computer_app_grants(&mut self.computer_use_allowed_apps);
        self.backfill_remembered_selection();
    }

    fn backfill_remembered_selection(&mut self) {
        let Some(session) = self
            .selected_session
            .and_then(|selected| self.sessions.iter().find(|session| session.id == selected))
            .cloned()
        else {
            return;
        };
        if self.last_model.is_none() {
            self.last_model = session.model;
        }
        if self.last_reasoning_effort.is_none() {
            self.last_reasoning_effort = session.reasoning_effort;
        }
        if self.last_service_tier.is_none() {
            self.last_service_tier = session.service_tier;
        }
        if self.last_context_window.is_none() {
            self.last_context_window = session.context_window;
        }
    }
}

fn configuration_directory() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(".michelle")
}

fn default_app_settings_path() -> PathBuf {
    if cfg!(debug_assertions) {
        StateStore::default_path().with_file_name("app.json")
    } else {
        configuration_directory().join("app.json")
    }
}

fn default_app_state_path() -> PathBuf {
    StateStore::default_path().with_file_name("state.json")
}

fn read_app_state_file(path: &Path) -> Option<AppState> {
    let bytes = fs::read(path).ok()?;
    let app_state = serde_json::from_slice::<AppState>(&bytes).ok()?;
    (app_state.app_state_version == APP_STATE_VERSION).then_some(app_state)
}

/// Read the last persisted window frame ahead of the full state load. The
/// main window opens before the daemon connection and `StateStore` exist, and
/// `WindowOptions` needs its frame at `open_window` time.
pub fn load_window_state() -> Option<PersistedWindowState> {
    read_app_state_file(&default_app_state_path())?.window_state
}

fn default_legacy_settings_paths() -> Vec<PathBuf> {
    if cfg!(debug_assertions) {
        vec![StateStore::default_path().with_file_name("settings.json")]
    } else {
        vec![configuration_directory().join("settings.json")]
    }
}

fn read_app_settings_source(
    app_settings_path: &Path,
    legacy_settings_paths: &[PathBuf],
) -> io::Result<Option<(Vec<u8>, bool)>> {
    match fs::read(app_settings_path) {
        Ok(bytes) => return Ok(Some((bytes, true))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    for path in legacy_settings_paths {
        match fs::read(path) {
            Ok(bytes) => return Ok(Some((bytes, false))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// Load the app-owned launch settings before the managed daemon starts.
/// Missing settings are initialized immediately so its bearer token remains
/// stable between this process launch and the later UI state load.
pub fn load_or_create_app_settings() -> io::Result<AppSettings> {
    let path = default_app_settings_path();
    let source = read_app_settings_source(&path, &default_legacy_settings_paths())?;
    let loaded_from_primary = source.as_ref().is_some_and(|(_, primary)| *primary);
    let token_was_persisted = source
        .as_ref()
        .and_then(|(bytes, _)| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .and_then(|value| {
            value
                .get("daemon_exposure")
                .and_then(|daemon| daemon.get("token"))
                .and_then(serde_json::Value::as_str)
                .map(|token| !token.trim().is_empty())
        })
        .unwrap_or(false);
    let mut settings: AppSettings = source
        .map(|(bytes, _)| serde_json::from_slice::<AppSettings>(&bytes).map_err(to_io_error))
        .transpose()?
        .unwrap_or_default();
    let generated_token = settings.daemon_exposure.ensure_token();
    if !loaded_from_primary || !token_was_persisted || generated_token {
        write_json_atomically(&path, &settings)?;
    }
    Ok(settings)
}

/// Desktop state store: app files stay local, task data crosses RPC.
pub struct StateStore {
    path: PathBuf,
    app_state_path: PathBuf,
    app_settings_path: PathBuf,
    legacy_settings_paths: Vec<PathBuf>,
    app_file_saves: AppFileSaveQueue,
    app_file_writer: Option<AppFileWriter>,
    daemon: DaemonSupervisor,
    remote_default_cwd: Mutex<Option<PathBuf>>,
    /// A task snapshot may only be written after this client has successfully
    /// loaded the daemon's authoritative state. Falling back to an empty UI
    /// after a transient RPC failure must never turn the next ordinary save
    /// into a destructive replacement of the daemon database.
    task_state_loaded: AtomicBool,
}

impl StateStore {
    pub fn default_path() -> PathBuf {
        if cfg!(debug_assertions) {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .and_then(Path::parent)
                .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")))
                .join("temp")
                .join("app.db")
        } else {
            dirs::data_local_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join(DATA_DIRECTORY_NAME)
                .join("app.db")
        }
    }

    pub fn remote(daemon: DaemonSupervisor) -> Self {
        let app_state_path = default_app_state_path();
        let app_settings_path = default_app_settings_path();
        let (app_file_saves, app_file_writer) =
            AppFileWriter::channel(app_settings_path.clone(), app_state_path.clone());
        Self {
            app_state_path,
            app_settings_path,
            legacy_settings_paths: default_legacy_settings_paths(),
            app_file_saves,
            app_file_writer: Some(app_file_writer),
            path: Self::default_path(),
            daemon,
            remote_default_cwd: Mutex::new(None),
            task_state_loaded: AtomicBool::new(false),
        }
    }

    pub fn session_message_search(
        &self,
        query: String,
        session_ids: Vec<Uuid>,
    ) -> impl FnOnce() -> io::Result<Vec<SessionMessageMatch>> + Send + 'static {
        let daemon = self.daemon.clone();
        move || match daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::SearchSessionMessages {
                    query,
                    limit: session_ids.len(),
                    session_ids: Some(session_ids),
                },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::SessionMessageMatches { matches } => Ok(matches),
            _ => Err(io::Error::other(
                "Michelle daemon returned an invalid message-search response",
            )),
        }
    }

    pub fn provider_sessions(
        &self,
        provider: ProviderKind,
        limit: usize,
    ) -> impl FnOnce() -> io::Result<Vec<ProviderSessionSummary>> + Send + 'static {
        let daemon = self.daemon.clone();
        move || match daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::ListProviderSessions { provider, limit },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::ProviderSessions { sessions } => Ok(sessions),
            _ => Err(io::Error::other(
                "Michelle daemon returned an invalid provider-session response",
            )),
        }
    }

    pub fn provider_session_history(
        &self,
        cursor: ProviderResumeCursor,
        cwd: PathBuf,
    ) -> impl FnOnce() -> io::Result<ProviderSessionHistory> + Send + 'static {
        let daemon = self.daemon.clone();
        move || match daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::LoadProviderSession { cursor, cwd },
            )
            .map_err(to_io_error)?
        {
            ResponsePayload::ProviderSessionHistory { history } => Ok(history),
            _ => Err(io::Error::other(
                "Michelle daemon returned an invalid provider-session history response",
            )),
        }
    }

    pub fn load_or_fresh(&self, cwd: PathBuf) -> PersistedState {
        let mut state = match self.load() {
            Ok(state) => {
                self.task_state_loaded.store(true, Ordering::Release);
                state
            }
            Err(_) if cwd.parent().is_none() => PersistedState::empty(),
            Err(_) => PersistedState::fresh(cwd),
        };
        if state.projects.is_empty()
            && let Some(cwd) = self.remote_default_cwd.lock().clone()
            && cwd.parent().is_some()
        {
            let project = Project::from_path(cwd);
            let session = state.new_session(project.id, state.last_provider);
            state.selected_project = Some(project.id);
            state.selected_session = Some(session.id);
            state.projects.push(project);
            state.push_session(session);
        }
        state.ensure_runtime_session();
        if let Some(selected) = state.selected_session
            && let Some(session) = state
                .sessions
                .iter_mut()
                .find(|session| session.id == selected)
        {
            let _ = self.hydrate(session);
        }
        state
    }

    pub fn load(&self) -> io::Result<PersistedState> {
        let (projects, mut sessions, default_cwd) = match self
            .daemon
            .client()
            .request(Uuid::nil(), Uuid::nil(), Command::LoadTaskState)
            .map_err(to_io_error)?
        {
            ResponsePayload::TaskState {
                projects,
                sessions,
                default_cwd,
                projectless_root,
            } => {
                michelle_protocol::projectless::set_workspace_root(projectless_root);
                (projects, sessions, default_cwd)
            }
            _ => {
                return Err(io::Error::other(
                    "Michelle daemon returned an invalid task-state response",
                ));
            }
        };
        restore_task_state_skeletons(&mut sessions);
        *self.remote_default_cwd.lock() = Some(default_cwd);
        let mut state = PersistedState::empty();
        state.projects = projects;
        state.sessions = sessions;
        let app_settings_missing = !self.app_settings_path.is_file();
        if let Some(settings) = self.read_app_settings()? {
            state.apply_app_settings(settings);
        }
        let app_state = read_app_state_file(&self.app_state_path);
        let app_state_missing = app_state.is_none();
        if let Some(app_state) = app_state {
            state.apply_app_state(app_state);
        }
        state.migrate_loaded();
        if app_settings_missing {
            let _ = self.write_app_settings(&state.app_settings);
        }
        if app_state_missing {
            let _ = self.write_app_state(&state.app_state());
        }
        Ok(state)
    }

    pub fn hydrate(&self, session: &mut AgentSession) -> io::Result<()> {
        if session.detail_loaded {
            return Ok(());
        }
        match hydrate_session(&self.daemon, session.id)? {
            Some(stored) => {
                *session = stored;
                Ok(())
            }
            None => {
                session.detail_loaded = true;
                Ok(())
            }
        }
    }

    pub fn save_app_files(&self, state: &PersistedState) -> io::Result<()> {
        self.app_file_saves
            .save(state.app_settings.clone(), state.app_state())
    }

    pub fn save(&self, state: &mut PersistedState) -> io::Result<()> {
        self.save_app_files(state)?;
        if !self.task_state_loaded.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "task state was not loaded; refusing to overwrite daemon data",
            ));
        }
        let dirty_ids = state.dirty_sessions.clone();
        let sessions = state
            .sessions
            .iter()
            .filter(|session| dirty_ids.contains(&session.id))
            .cloned()
            .collect();
        let live_session_ids = state.sessions.iter().map(|session| session.id).collect();
        self.daemon
            .client()
            .notify(
                Uuid::nil(),
                Uuid::nil(),
                Command::SaveTaskState {
                    projects: state.projects.clone(),
                    live_session_ids,
                    sessions,
                },
            )
            .map_err(to_io_error)?;
        state.dirty_sessions.clear();
        Ok(())
    }

    /// Run this writer once on the background executor. Ordinary saves only
    /// queue snapshots; filesystem errors arrive through `app_save_errors`.
    pub fn take_app_file_writer(&mut self) -> Option<AppFileWriter> {
        self.app_file_writer.take()
    }

    pub fn app_save_errors(&self) -> smol::channel::Receiver<io::Error> {
        self.app_file_saves.errors()
    }

    /// Await the latest queued generation during graceful app shutdown.
    pub fn wait_for_app_writes(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        self.app_file_saves.wait()
    }

    pub fn remove_session(&self, session_id: Uuid) -> io::Result<()> {
        self.daemon
            .client()
            .notify(session_id, Uuid::nil(), Command::RemoveSession)
            .map_err(to_io_error)
    }

    pub fn remove_project(&self, project_id: Uuid) -> io::Result<()> {
        self.daemon
            .client()
            .request(
                Uuid::nil(),
                Uuid::nil(),
                Command::RemoveProject { project_id },
            )
            .map(|_| ())
            .map_err(to_io_error)
    }

    pub fn blob_sweep(&self) -> impl FnOnce() + Send + 'static {
        let daemon = self.daemon.clone();
        move || {
            let _ = daemon
                .client()
                .request(Uuid::nil(), Uuid::nil(), Command::SweepBlobs);
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_app_settings(&self) -> io::Result<Option<AppSettings>> {
        let source =
            read_app_settings_source(&self.app_settings_path, &self.legacy_settings_paths)?;
        source
            .map(|(bytes, _)| serde_json::from_slice(&bytes).map_err(to_io_error))
            .transpose()
    }

    fn write_app_settings(&self, settings: &AppSettings) -> io::Result<()> {
        write_json_atomically(&self.app_settings_path, settings)
    }

    fn write_app_state(&self, state: &AppState) -> io::Result<()> {
        write_json_atomically(&self.app_state_path, state)
    }
}

/// Fetches one daemon-owned session. Remote image materialization is kept
/// separate so presentation code can show the transcript before large blobs
/// finish crossing the daemon boundary.
pub fn hydrate_session(
    daemon: &DaemonSupervisor,
    session_id: Uuid,
) -> io::Result<Option<AgentSession>> {
    match daemon
        .client()
        .request(
            Uuid::nil(),
            Uuid::nil(),
            Command::HydrateSession { session_id },
        )
        .map_err(to_io_error)?
    {
        ResponsePayload::Session { session, .. } => Ok(session.map(|session| *session)),
        _ => Err(io::Error::other(
            "Michelle daemon returned an invalid session-hydration response",
        )),
    }
}

pub fn write_json_atomically(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(value).map_err(to_io_error)?;
    let temporary = path.with_extension("json.tmp");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    options.mode(0o600);
    let mut file = options.open(&temporary)?;
    file.write_all(&data)?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn restore_task_state_skeletons(sessions: &mut [AgentSession]) {
    for session in sessions {
        session.detail_loaded = false;
    }
}

/// Reads one daemon-owned binary payload. Clients decide how to present the
/// bytes; this transport layer deliberately creates no client-side files.
pub fn read_remote_reference(
    reference: &str,
    daemon_path: Option<&Path>,
    daemon: &DaemonSupervisor,
) -> Option<Vec<u8>> {
    let command = if michelle_protocol::blob::is_reference(reference) {
        Command::ReadBlob {
            reference: reference.to_owned(),
        }
    } else if reference.starts_with(michelle_protocol::attachments::ATTACHMENT_SCHEME) {
        let path = daemon_path?;
        Command::ReadAttachment {
            reference: reference.to_owned(),
            path: path.to_owned(),
        }
    } else {
        return None;
    };
    let Ok(ResponsePayload::BlobData { bytes }) =
        daemon.client().request(Uuid::nil(), Uuid::nil(), command)
    else {
        return None;
    };
    Some(bytes)
}

fn normalize_computer_app_grants(grants: &mut Vec<ComputerAppGrant>) {
    let mut seen_bundle_ids = HashSet::new();
    grants.retain(|grant| {
        !grant.bundle_id.trim().is_empty() && seen_bundle_ids.insert(grant.bundle_id.clone())
    });
}

fn to_io_error(error: impl std::fmt::Display) -> io::Error {
    io::Error::other(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_font_preferences_round_trip_without_changing_disk_keys() {
        let settings: AppSettings = serde_json::from_str(
            r#"{"ui_font_size":18,"code_font_size":11,"theme":"dark","render_math":false}"#,
        )
        .unwrap();
        let mut state = PersistedState::empty();
        state.apply_app_settings(settings);
        assert_eq!(state.app_settings.content_font_size, 18.0);
        assert_eq!(state.app_settings.code_font_size, 11.0);

        let saved = serde_json::to_value(&state.app_settings).unwrap();
        assert_eq!(saved["ui_font_size"], 18.0);
        assert!(saved.get("content_font_size").is_none());
        let mut restored = PersistedState::empty();
        restored.apply_app_settings(serde_json::from_value(saved).unwrap());
        assert_eq!(restored.app_settings.content_font_size, 18.0);
        assert_eq!(restored.app_settings.code_font_size, 11.0);
        assert_eq!(restored.app_settings.theme, ThemePreference::Dark);
        assert!(!restored.app_settings.render_math);

        let legacy_state = serde_json::to_value(&state).unwrap();
        assert_eq!(legacy_state["ui_font_size"], 18.0);
        assert!(legacy_state.get("content_font_size").is_none());
        let restored: PersistedState = serde_json::from_value(legacy_state).unwrap();
        assert_eq!(restored.app_settings.content_font_size, 18.0);
        assert_eq!(restored.app_settings.code_font_size, 11.0);
    }

    #[test]
    fn content_font_preferences_default_and_sanitize_independently_of_code() {
        let defaults: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults.content_font_size, 14.0);
        assert_eq!(defaults.code_font_size, 13.0);
        for (input, expected) in [(-1.0, 9.0), (18.0, 18.0), (100.0, 24.0)] {
            let mut state = PersistedState::empty();
            state.apply_app_settings(AppSettings {
                content_font_size: input,
                ..AppSettings::default()
            });
            assert_eq!(state.app_settings.content_font_size, expected);
            assert_eq!(state.app_settings.code_font_size, 13.0);
        }
        for input in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(sanitized_content_font_size(input), 14.0);
            assert_eq!(sanitized_code_font_size(input), 13.0);
        }
    }

    #[test]
    fn user_theme_selection_preserves_legacy_color_scheme_preferences() {
        let old: AppSettings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(old.theme, ThemePreference::Dark);
        assert_eq!(old.theme_name, None);
        let settings: AppSettings =
            serde_json::from_str(r#"{"theme":"light","theme_name":"custom.toml"}"#).unwrap();
        let mut state = PersistedState::empty();
        state.apply_app_settings(settings);
        assert_eq!(state.app_settings.theme, ThemePreference::Light);
        assert_eq!(
            state.app_settings.light_theme.as_deref(),
            Some("custom.toml")
        );
        assert_eq!(
            state.app_settings.dark_theme.as_deref(),
            Some("custom.toml")
        );
        state.app_settings.light_theme = None;
        let serialized = serde_json::to_string(&state.app_settings).unwrap();
        let restored: AppSettings = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored.theme, ThemePreference::Light);
        assert_eq!(restored.theme_name, None);
        assert_eq!(restored.light_theme, None);
        assert_eq!(restored.dark_theme.as_deref(), Some("custom.toml"));
    }

    #[test]
    fn sidebar_widths_round_trip_and_load_legacy_layouts() {
        let legacy: AppState =
            serde_json::from_str(r#"{"app_state_version":1,"sidebar_width":460.0}"#).unwrap();
        let mut state = PersistedState::empty();
        state.apply_app_state(legacy);
        assert_eq!(state.sidebar_width, 460.0);
        assert_eq!(state.sidebar_navigation_width, None);

        state.sidebar_width = 530.0;
        state.sidebar_navigation_width = Some(210.0);
        let encoded = serde_json::to_string(&state.app_state()).unwrap();
        let mut restored = PersistedState::empty();
        restored.apply_app_state(serde_json::from_str(&encoded).unwrap());
        assert_eq!(restored.sidebar_width, 530.0);
        assert_eq!(restored.sidebar_navigation_width, Some(210.0));
    }

    #[test]
    fn sidebar_appearance_tracks_ids_across_moves_and_reloads() {
        let project = Project::from_path(PathBuf::from("/work/checkout"));
        let id = project.id;
        let mut state = PersistedState::empty();
        state.projects.push(project.clone());
        let folder = state.create_sidebar_project_group("Tools").unwrap();
        let old = serde_json::to_value(state.app_state()).unwrap();
        assert!(old.get("project_icons").is_none());
        assert!(old.get("project_icon_colors").is_none());
        assert!(old.get("sidebar_folder_colors").is_none());
        state.apply_app_state(serde_json::from_value(old).unwrap());
        state.project_icons.insert(id, "terminal".into());
        state.project_icon_colors.insert(id, "violet".into());
        state.sidebar_folder_colors.insert(folder, "green".into());
        assert!(state.move_project_to_sidebar_group(id, Some(folder)));
        assert!(state.rename_project_for_display(id, "CLI"));
        assert!(state.rename_sidebar_project_group(folder, "Work"));

        let encoded = serde_json::to_string(&state.app_state()).unwrap();
        let mut restored = PersistedState::empty();
        restored.projects.push(project);
        restored.apply_app_state(serde_json::from_str(&encoded).unwrap());
        assert_eq!(restored.sidebar_folder_colors[&folder], "green");
        assert!(restored.remove_sidebar_project_group(folder));
        assert!(restored.sidebar_folder_colors.is_empty());
        assert_eq!(restored.project_icons[&id], "terminal");
        assert_eq!(restored.project_icon_colors[&id], "violet");
        assert!(restored.remove_sidebar_project(id));
        assert!(restored.project_icons.is_empty());
        assert!(restored.project_icon_colors.is_empty());
    }

    #[test]
    fn project_rename_only_changes_the_desktop_display_name() {
        let path = PathBuf::from("/work/checkout");
        let project = Project::from_path(path.clone());
        let id = project.id;
        let mut state = PersistedState::empty();
        state.projects.push(project.clone());
        assert_eq!(state.project_name(&project), "checkout");
        assert!(!state.rename_project_for_display(id, " "));
        assert!(!state.rename_project_for_display(Uuid::nil(), "Missing"));
        assert!(state.rename_project_for_display(id, "  Work  "));
        assert!(!state.rename_project_for_display(id, "Work"));
        assert_eq!(state.projects[0].name, "checkout");
        assert_eq!(state.projects[0].path, path);

        let encoded = serde_json::to_string(&state.app_state()).unwrap();
        let mut restored = PersistedState::empty();
        restored.projects.push(project.clone());
        restored.apply_app_state(serde_json::from_str(&encoded).unwrap());
        assert_eq!(restored.project_name(&project), "Work");
        assert!(restored.rename_project_for_display(id, "checkout"));
        assert!(restored.project_display_names.is_empty());
        assert!(restored.rename_project_for_display(id, "Work"));
        assert!(restored.remove_sidebar_project(id));
        assert!(restored.project_display_names.is_empty());
    }

    #[test]
    fn obsolete_usage_fields_are_ignored_without_losing_desktop_state() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"theme":"dark","analytics_enabled":false}"#).unwrap();
        let app_state: AppState = serde_json::from_str(
            r#"{"app_state_version":1,"analytics_id":"legacy-id","sidebar_width":333.0}"#,
        )
        .unwrap();
        let mut state = PersistedState::empty();
        state.apply_app_settings(settings);
        state.apply_app_state(app_state);

        assert_eq!(state.app_settings.theme, ThemePreference::Dark);
        assert_eq!(state.sidebar_width, 333.0);
        assert!(
            serde_json::to_value(&state.app_settings)
                .unwrap()
                .get("analytics_enabled")
                .is_none()
        );
        assert!(
            serde_json::to_value(state.app_state())
                .unwrap()
                .get("analytics_id")
                .is_none()
        );
    }

    #[test]
    fn removed_languages_fall_back_without_losing_other_preferences() {
        for language in ["simplified-chinese", "japanese"] {
            let settings: AppSettings = serde_json::from_value(serde_json::json!({
                "language": language,
                "theme": "dark",
                "ui_font_size": 18.0,
                "render_math": false
            }))
            .unwrap();
            assert_eq!(settings.language, AppLanguage::System);
            assert_eq!(settings.theme, ThemePreference::Dark);
            assert_eq!(settings.content_font_size, 18.0);
            assert!(!settings.render_math);
        }
    }

    #[test]
    fn sidebar_gesture_defaults_to_swipe_and_round_trips() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.sidebar_gesture, SidebarGesture::Swipe);
        for gesture in [SidebarGesture::OptionSwipe, SidebarGesture::Off] {
            settings.sidebar_gesture = gesture;
            let saved = serde_json::to_value(&settings).unwrap();
            let restored: AppSettings = serde_json::from_value(saved).unwrap();
            assert_eq!(restored.sidebar_gesture, gesture);
        }
    }

    #[test]
    fn math_rendering_defaults_on_and_persists_as_an_app_preference() {
        let defaults: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(defaults.render_math);
        let mut state = PersistedState::empty();
        assert!(state.app_settings.render_math);
        state.app_settings.render_math = false;
        let settings = serde_json::to_value(&state.app_settings).unwrap();
        assert_eq!(settings["render_math"], false);
        assert!(
            serde_json::to_value(state.app_state())
                .unwrap()
                .get("render_math")
                .is_none()
        );
        let mut restored = PersistedState::empty();
        restored.apply_app_settings(serde_json::from_value(settings).unwrap());
        assert!(!restored.app_settings.render_math);
    }

    #[test]
    fn desktop_settings_paths_are_build_specific() {
        let app_settings_path = default_app_settings_path();
        let legacy_settings_paths = default_legacy_settings_paths();

        #[cfg(debug_assertions)]
        {
            let state_path = StateStore::default_path();
            assert_eq!(app_settings_path, state_path.with_file_name("app.json"));
            assert_eq!(
                legacy_settings_paths,
                [state_path.with_file_name("settings.json")]
            );
        }

        #[cfg(not(debug_assertions))]
        {
            assert_eq!(
                app_settings_path,
                configuration_directory().join("app.json")
            );
            assert_eq!(
                legacy_settings_paths,
                [configuration_directory().join("settings.json")]
            );
        }
    }

    #[test]
    fn legacy_app_state_defaults_sidebar_presentation() {
        let state: AppState = serde_json::from_str(r#"{"app_state_version":1}"#).unwrap();

        assert_eq!(state.sidebar_ordering, SidebarOrdering::Newest);
        assert!(state.sidebar_session_order.is_empty());
        assert!(state.sidebar_project_order.is_empty());
        assert!(state.sidebar_project_groups.is_empty());
        assert!(!state.sidebar_projects_collapsed);
        assert!(state.sidebar_pinned_projects.is_empty());
        assert!(!state.sidebar_pinned_collapsed);
        assert!(!state.sidebar_activity_collapsed);
        assert!(state.sidebar_collapsed_projects.is_empty());
        assert!(state.sidebar_hidden_projects.is_empty());
        assert_eq!(state.last_runtime_mode, RuntimeMode::FullAccess);
    }

    #[test]
    fn legacy_sidebar_grouping_is_ignored_without_losing_presentation() {
        for grouping in ["updated", "project"] {
            let saved = serde_json::json!({
                "app_state_version": 1,
                "sidebar_grouping": grouping,
                "sidebar_ordering": "manual",
                "sidebar_projects_collapsed": true,
            });
            let state: AppState = serde_json::from_value(saved).unwrap();
            assert_eq!(state.sidebar_ordering, SidebarOrdering::Manual);
            assert!(state.sidebar_projects_collapsed);
            assert!(
                serde_json::to_value(state)
                    .unwrap()
                    .get("sidebar_grouping")
                    .is_none()
            );
        }
    }

    #[test]
    fn removing_a_project_deletes_chats_and_sidebar_membership() {
        let mut state = PersistedState::fresh(PathBuf::from("/tmp/project"));
        let project = state.projects[0].id;
        let other = Project::from_path(PathBuf::from("/tmp/other"));
        let chat = state.sessions[0].id;
        let other_chat = AgentSession::new(other.id, ProviderKind::Codex);
        state.projects.push(other.clone());
        state.sessions.push(other_chat.clone());
        state.selected_project = Some(project);
        state.selected_session = Some(chat);
        state.sidebar_hidden_projects.insert(project);
        state.sidebar_pinned_projects.insert(project);
        state.sidebar_collapsed_projects.insert(project);
        state.sidebar_project_order = vec![project, other.id];
        state.sidebar_session_order = vec![chat, other_chat.id];
        let group = state.create_sidebar_project_group("Work").unwrap();
        state.move_project_to_sidebar_group(project, Some(group));
        state.move_project_to_sidebar_group(other.id, Some(group));
        assert!(!state.remove_sidebar_project(Uuid::nil()));
        assert!(state.remove_sidebar_project(project));
        assert!(!state.remove_sidebar_project(project));
        assert_eq!(state.projects.len(), 1);
        assert_eq!(state.projects[0].id, other.id);
        assert_eq!(state.sessions.len(), 1);
        assert_eq!(state.sessions[0].id, other_chat.id);
        assert_eq!(state.selected_project, None);
        assert_eq!(state.selected_session, None);
        assert_eq!(state.sidebar_project_order, vec![other.id]);
        assert_eq!(state.sidebar_session_order, vec![other_chat.id]);
        assert_eq!(state.sidebar_project_groups[0].projects, vec![other.id]);
        assert!(state.sidebar_hidden_projects.is_empty());
        assert!(state.sidebar_pinned_projects.is_empty());
        assert!(state.sidebar_collapsed_projects.is_empty());

        let saved = serde_json::to_vec(&state.app_state()).unwrap();
        let mut restored = PersistedState::empty();
        restored.apply_app_state(serde_json::from_slice(&saved).unwrap());
        assert_eq!(restored.sidebar_project_groups[0].projects, vec![other.id]);
        assert!(restored.sidebar_hidden_projects.is_empty());
    }

    #[test]
    fn collapsed_projects_survive_restart_and_can_be_expanded_again() {
        let project_id = Uuid::new_v4();
        let other_project_id = Uuid::new_v4();
        let mut state = PersistedState::empty();
        state.sidebar_collapsed_projects = HashSet::from([project_id, other_project_id]);

        let saved = serde_json::to_vec(&state.app_state()).unwrap();
        let mut restored = PersistedState::empty();
        restored.apply_app_state(serde_json::from_slice(&saved).unwrap());
        assert_eq!(
            restored.sidebar_collapsed_projects,
            state.sidebar_collapsed_projects
        );

        restored.sidebar_collapsed_projects.remove(&project_id);
        let saved = serde_json::to_vec(&restored.app_state()).unwrap();
        let mut restarted = PersistedState::empty();
        restarted.apply_app_state(serde_json::from_slice(&saved).unwrap());
        assert_eq!(
            restarted.sidebar_collapsed_projects,
            HashSet::from([other_project_id])
        );

        restarted.sidebar_collapsed_projects.clear();
        let saved = serde_json::to_vec(&restarted.app_state()).unwrap();
        restored.apply_app_state(serde_json::from_slice(&saved).unwrap());
        assert!(restored.sidebar_collapsed_projects.is_empty());
    }

    #[test]
    fn manual_sidebar_order_survives_restart_and_sort_mode_changes() {
        let mut state = PersistedState::empty();
        state.sidebar_ordering = SidebarOrdering::Manual;
        state.sidebar_session_order = vec![Uuid::from_u128(3), Uuid::from_u128(1)];
        state.sidebar_project_order = vec![Uuid::from_u128(2), Uuid::from_u128(4)];
        for ordering in [
            SidebarOrdering::Manual,
            SidebarOrdering::Newest,
            SidebarOrdering::Oldest,
        ] {
            state.sidebar_ordering = ordering;
            let saved = serde_json::to_vec(&state.app_state()).unwrap();
            let mut restored = PersistedState::empty();
            restored.apply_app_state(serde_json::from_slice(&saved).unwrap());
            assert_eq!(restored.sidebar_ordering, ordering);
            assert_eq!(restored.sidebar_session_order, state.sidebar_session_order);
            assert_eq!(restored.sidebar_project_order, state.sidebar_project_order);
        }
    }

    #[test]
    fn pinned_projects_survive_restart_without_changing_their_groups() {
        let mut state = PersistedState::fresh(PathBuf::from("/tmp/project"));
        let project = state.projects[0].id;
        let group = state.create_sidebar_project_group("Work").unwrap();
        state.move_project_to_sidebar_group(project, Some(group));
        assert!(!state.set_sidebar_project_pinned(Uuid::nil(), true));
        assert!(state.set_sidebar_project_pinned(project, true));
        assert!(!state.set_sidebar_project_pinned(project, true));
        assert_eq!(state.sidebar_group_for_project(project), Some(group));
        state.sidebar_pinned_collapsed = true;

        let saved = serde_json::to_vec(&state.app_state()).unwrap();
        let mut restored = PersistedState::fresh(PathBuf::from("/tmp/project"));
        restored.projects.clone_from(&state.projects);
        restored.apply_app_state(serde_json::from_slice(&saved).unwrap());
        assert!(restored.sidebar_pinned_collapsed);
        assert!(restored.sidebar_pinned_projects.contains(&project));
        assert!(restored.set_sidebar_project_pinned(project, false));
        assert_eq!(restored.sidebar_group_for_project(project), Some(group));
        assert!(!restored.set_sidebar_project_pinned(project, false));

        assert!(restored.move_project_to_sidebar_group(project, None));
        assert!(restored.set_sidebar_project_pinned(project, true));
        assert!(restored.set_sidebar_project_pinned(project, false));
        assert_eq!(restored.sidebar_group_for_project(project), None);
    }

    #[test]
    fn sidebar_project_groups_preserve_membership_order_and_disclosure() {
        let mut state = PersistedState::empty();
        let first = Project::from_path(PathBuf::from("/tmp/first"));
        let second = Project::from_path(PathBuf::from("/tmp/second"));
        state.projects = vec![first.clone(), second.clone()];
        assert!(state.create_sidebar_project_group("  ").is_none());
        let a = state.create_sidebar_project_group(" Work ").unwrap();
        let b = state.create_sidebar_project_group("Personal").unwrap();
        assert!(state.move_project_to_sidebar_group(first.id, Some(a)));
        assert!(!state.move_project_to_sidebar_group(first.id, Some(a)));
        assert!(!state.move_project_to_sidebar_group(first.id, Some(Uuid::nil())));
        assert!(!state.move_project_to_sidebar_group(Uuid::nil(), Some(b)));
        assert!(state.move_project_to_sidebar_group(first.id, Some(b)));
        assert!(state.sidebar_project_groups[0].projects.is_empty());
        assert_eq!(state.sidebar_project_groups[1].projects, vec![first.id]);
        assert!(state.move_project_to_sidebar_group(first.id, Some(a)));
        assert!(state.move_project_to_sidebar_group(second.id, Some(b)));
        assert!(state.reorder_sidebar_project_group(b, Some(a)));
        assert_eq!(
            state
                .sidebar_project_groups
                .iter()
                .map(|group| group.id)
                .collect::<Vec<_>>(),
            vec![b, a]
        );
        assert!(state.reorder_sidebar_project_group(b, None));
        assert!(!state.reorder_sidebar_project_group(Uuid::nil(), Some(a)));
        assert!(!state.rename_sidebar_project_group(a, " "));
        assert!(state.rename_sidebar_project_group(a, " Projects at work "));
        state.sidebar_project_groups[0].collapsed = true;
        state.sidebar_projects_collapsed = true;
        for mode in [
            SidebarOrdering::Newest,
            SidebarOrdering::Oldest,
            SidebarOrdering::Manual,
        ] {
            state.sidebar_ordering = mode;
            let saved = serde_json::to_vec(&state.app_state()).unwrap();
            let mut restored = PersistedState::empty();
            restored.apply_app_state(serde_json::from_slice(&saved).unwrap());
            assert_eq!(
                restored.sidebar_project_groups,
                state.sidebar_project_groups
            );
            assert!(restored.sidebar_projects_collapsed);
        }
        assert!(state.remove_sidebar_project_group(a));
        assert_eq!(state.sidebar_group_for_project(first.id), None);
        assert_eq!(state.sidebar_group_for_project(second.id), Some(b));
        assert_eq!(state.projects.len(), 2);
        assert!(state.move_project_to_sidebar_group(second.id, None));
        assert_eq!(state.sidebar_group_for_project(second.id), None);
    }

    #[test]
    fn new_tasks_inherit_the_remembered_access_mode() {
        let mut state = PersistedState::fresh(PathBuf::from("/tmp/project"));
        state.last_runtime_mode = RuntimeMode::Ask;

        let session = state.new_session(state.projects[0].id, ProviderKind::OpenCode);

        assert_eq!(session.runtime_mode, RuntimeMode::Ask);
        assert_eq!(state.app_state().last_runtime_mode, RuntimeMode::Ask);
    }

    #[test]
    fn daemon_task_state_becomes_list_only_after_crossing_the_client_boundary() {
        let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
        session.detail_loaded = false;
        session.last_message_at = Some(120);
        assert!(
            session.has_started(),
            "a stored skeleton is visible history"
        );

        let encoded = serde_json::to_vec(&ResponsePayload::TaskState {
            projects: Vec::new(),
            sessions: vec![session],
            default_cwd: PathBuf::from("/daemon/project"),
            projectless_root: None,
        })
        .unwrap();
        let ResponsePayload::TaskState { mut sessions, .. } =
            serde_json::from_slice(&encoded).unwrap()
        else {
            panic!("task state response changed shape");
        };

        assert!(
            !sessions[0].has_started(),
            "serde cannot carry the process-local skeleton marker"
        );
        restore_task_state_skeletons(&mut sessions);
        assert_eq!(sessions[0].last_message_timestamp(), Some(120));
        assert!(!sessions[0].detail_loaded);
        assert!(sessions[0].has_started());
    }
}
