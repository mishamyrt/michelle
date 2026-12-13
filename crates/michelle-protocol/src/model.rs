//! Provider-neutral projects, sessions, transcript items, and driver events.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod activity;
mod provider;
#[cfg(test)]
mod tests;

pub use crate::model_catalog::ProviderProbe;
pub use activity::{
    ActivityFileChange, ActivityFileChangeStatus, ActivityItem, ActivityKind, ReasoningBlock,
    is_generic_activity_title,
};
pub use provider::{
    FavoriteModel, ProviderAgentPreset, ProviderKind, ProviderModel, ProviderModelOption,
    ProviderResumeCursor, RuntimeMode, parse_cli_version,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub path: PathBuf,
    /// When the project was added, unix seconds.
    #[serde(default)]
    pub created_at: u64,
}

/// Filesystem context a task runs in.
///
/// Drafts may carry [`Self::NewWorktree`] until their first prompt. Michelle then
/// creates the Git worktree and replaces it with [`Self::Worktree`] before any
/// checkpoint or provider process can observe the task.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum SessionWorkspace {
    /// Work directly in the project's ordinary checkout.
    #[default]
    Local,
    /// Create an isolated worktree when this draft is first submitted. A
    /// selected base branch is remembered without checking it out in the
    /// ordinary project directory.
    NewWorktree {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_branch: Option<String>,
    },
    /// A materialized worktree. `path` preserves a project that points at a
    /// subdirectory of its repository rather than the repository root itself.
    Worktree { path: PathBuf, branch: String },
}

impl SessionWorkspace {
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn is_worktree(&self) -> bool {
        matches!(self, Self::NewWorktree { .. } | Self::Worktree { .. })
    }

    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Worktree { path, .. } => Some(path),
            Self::Local | Self::NewWorktree { .. } => None,
        }
    }
}

impl Project {
    pub const PROJECTLESS_NAME: &'static str = "No project";

    pub fn display_name(&self) -> String {
        if self.is_projectless() {
            tr!("project.no_project_name")
        } else {
            self.name.clone()
        }
    }

    pub fn from_path(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty())
            .unwrap_or("Project")
            .to_owned();
        Self {
            id: Uuid::new_v4(),
            name,
            path,
            created_at: unix_time(),
        }
    }

    pub fn is_projectless(&self) -> bool {
        crate::projectless::is_projectless_path(&self.path)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionStatus {
    #[default]
    Idle,
    Connecting,
    Working,
    Waiting,
    /// The turn is parked: the provider's reply ended, but detached work it
    /// will wake the session for is still running — Claude Code re-enters the
    /// model with a task notification once a backgrounded command, subagent
    /// or monitor settles. The turn stays open for that wake. Busy, but the
    /// provider is idle, so a new message steers straight in rather than
    /// waiting in the follow-up queue.
    Background,
    Failed,
}

impl SessionStatus {
    pub fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Connecting | Self::Working | Self::Waiting | Self::Background
        )
    }
}

pub fn is_review_request(prompt: &str) -> bool {
    let first_line = prompt.trim_start().lines().next().unwrap_or_default();
    let text = first_line
        .chars()
        .take(512)
        .collect::<String>()
        .to_lowercase();
    let text = text
        .strip_prefix("пожалуйста, ")
        .or_else(|| text.strip_prefix("please "))
        .unwrap_or(&text);
    let starts_with_phrase = |phrase: &str| {
        text.strip_prefix(phrase).is_some_and(|rest| {
            rest.chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || matches!(c, '.' | ':' | ',' | '!' | '?' | '—'))
        })
    };
    // shortcut: recognize direct requests in English and Russian; add phrases as usage warrants.
    [
        "проведи ревью",
        "сделай ревью",
        "сделай код-ревью",
        "проведи код-ревью",
        "проверь код",
        "можешь провести ревью",
        "review",
        "do a code review",
        "can you review",
        "could you review",
        "perform a code review",
        "code review",
    ]
    .iter()
    .any(|phrase| starts_with_phrase(phrase))
        || (text.starts_with("проверь ")
            && [
                " на производительность",
                " на корректность",
                " на регрессии",
            ]
            .iter()
            .any(|part| text.contains(part)))
}

/// One finding within a Markdown review response.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThreadRef {
    pub message_id: Uuid,
    pub finding_index: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReply {
    pub thread: ReviewThreadRef,
    pub finding: String,
}

/// A follow-up message queued while the agent is busy. It becomes its own
/// turn once the current turn settles successfully.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct QueuedMessage {
    pub id: Uuid,
    pub content: String,
    /// The text typed before Michelle appended provider-facing attachment
    /// mentions. `None` is the legacy/plain-message representation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MessageAttachment>,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_reply: Option<ReviewReply>,
}

impl QueuedMessage {
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            content: content.into(),
            display_content: None,
            attachments: Vec::new(),
            created_at: unix_time(),
            review_reply: None,
        }
    }

    pub fn with_presentation(
        content: impl Into<String>,
        display_content: Option<String>,
        attachments: Vec<MessageAttachment>,
    ) -> Self {
        Self {
            display_content,
            attachments,
            ..Self::new(content)
        }
    }

    pub fn visible_content(&self) -> &str {
        self.display_content.as_deref().unwrap_or(&self.content)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnStatus {
    Running,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckpointStatus {
    Ready,
    Unavailable,
    Error,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CheckpointFile {
    #[serde(
        deserialize_with = "deserialize_checkpoint_path",
        serialize_with = "serialize_checkpoint_path"
    )]
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

fn deserialize_checkpoint_path<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // Older checkpoints persisted the path column from Git's --numstat verbatim.
    let path = String::deserialize(deserializer)?;
    Ok(crate::git_path::unquote_path(&path))
}

fn serialize_checkpoint_path<S>(path: &str, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    if path.starts_with('"') && path.ends_with('"') {
        // Preserve literal surrounding quotes across the legacy decoder on reload.
        let quoted = format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""));
        serializer.serialize_str(&quoted)
    } else {
        serializer.serialize_str(path)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Checkpoint {
    pub turn_count: usize,
    pub git_ref: String,
    pub status: CheckpointStatus,
    #[serde(default)]
    pub files: Vec<CheckpointFile>,
    /// Cached once at capture time so a visible transcript row never walks a
    /// potentially huge file list on every frame.
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
    pub created_at: u64,
}

impl Checkpoint {
    pub fn refresh_totals(&mut self) {
        self.additions = self.files.iter().map(|file| file.additions).sum();
        self.deletions = self.files.iter().map(|file| file.deletions).sum();
    }

    pub fn totals_are_current(&self) -> bool {
        self.additions == self.files.iter().map(|file| file.additions).sum::<u64>()
            && self.deletions == self.files.iter().map(|file| file.deletions).sum::<u64>()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AgentTurn {
    pub id: Uuid,
    pub turn_count: usize,
    pub status: TurnStatus,
    #[serde(default)]
    pub provider_turn_started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_resume_at: Option<String>,
    pub started_at: u64,
    pub completed_at: Option<u64>,
    #[serde(default)]
    pub checkpoint: Option<Checkpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_thread: Option<ReviewThreadRef>,
}

/// How full the provider's context window is, from the latest main-thread
/// model call. `tokens` is prompt + cache + output of that call; `window` is
/// the model's context size, which the provider only reports once a turn
/// settles — `None` means "not known yet", and the meter degrades to a bare
/// token count.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct ContextUsage {
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
}

/// Where Codex stands on a thread goal. Mirrors the app-server's
/// `ThreadGoalStatus` vocabulary; the serialized names are Codex's own so a
/// status can round-trip through `thread/goal/set` unchanged.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ThreadGoalStatus {
    Active,
    Paused,
    Blocked,
    UsageLimited,
    BudgetLimited,
    Complete,
}

impl ThreadGoalStatus {
    /// Whether the goal is still being pursued or can be resumed. Complete
    /// and budget-limited goals are terminal: replacing them starts fresh
    /// accounting instead of continuing the old ledger.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Complete | Self::BudgetLimited)
    }
}

/// A resumable conversation discovered in a provider CLI's own history.
///
/// This is deliberately lightweight: the command palette can list hundreds of
/// native sessions without moving their transcripts over the daemon protocol.
/// [`ProviderSessionHistory`] is fetched only after the user chooses one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProviderSessionSummary {
    pub cursor: ProviderResumeCursor,
    pub title: String,
    pub cwd: PathBuf,
    pub created_at: u64,
    pub updated_at: u64,
}

impl ProviderSessionSummary {
    pub fn provider(&self) -> ProviderKind {
        self.cursor.provider()
    }
}

/// The displayable portion of a provider-native conversation imported into a
/// Michelle task. Provider history remains authoritative; unsupported native
/// items such as private reasoning or provider-only control records are
/// intentionally absent.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ProviderSessionHistory {
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub turns: Vec<AgentTurn>,
}

/// A provider-persisted objective the agent keeps pursuing across turns.
/// Field names follow the Codex app-server payload so its `goal` objects
/// deserialize directly.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadGoal {
    pub objective: String,
    pub status: ThreadGoalStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<i64>,
    #[serde(default)]
    pub tokens_used: i64,
    #[serde(default)]
    pub time_used_seconds: i64,
}

/// A goal mutation the client asks the provider runtime to perform. Results
/// come back asynchronously as [`DriverEvent::GoalUpdated`]; failures surface
/// through [`DriverEvent::Error`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GoalOperation {
    /// Re-read the provider's current goal without changing it.
    Refresh,
    /// Create or update the goal. `None` fields keep their provider-side
    /// value; `replace` clears the existing goal first so a new objective
    /// starts with fresh token and time accounting.
    Set {
        objective: Option<String>,
        status: Option<ThreadGoalStatus>,
        replace: bool,
    },
    Clear,
}

/// Last daemon event incorporated into a session's persisted projection.
///
/// The daemon runtime and its replay journal can outlive any particular
/// desktop or browser connection. Persisting this cursor with the transcript
/// lets a newly attached client replay only the events the stored projection
/// has not already applied.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RuntimeEventCursor {
    pub runtime_id: Uuid,
    pub epoch: Uuid,
    pub sequence: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AgentSession {
    pub id: Uuid,
    /// A title explicitly chosen by the user. [`Self::DEFAULT_TITLE`] means
    /// no explicit title has been set, so [`Self::auto_title`] may be shown.
    pub title: String,
    /// Best-effort title supplied by the provider, or derived locally from the
    /// first prompt until the provider reports a better one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_title: Option<String>,
    pub project_id: Uuid,
    /// Local project checkout or an isolated Git worktree for this task.
    #[serde(default, skip_serializing_if = "SessionWorkspace::is_local")]
    pub workspace: SessionWorkspace,
    pub provider: ProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub runtime_mode: RuntimeMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// Selected context window, when the provider exposes more than one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<String>,
    /// Provider-owned agent composition selected before the first turn.
    /// Currently populated by DeepSeek Harness, which locks this value once
    /// conversation history exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_preset: Option<String>,
    pub status: SessionStatus,
    pub created_at: u64,
    /// Any mutation, including title edits and truncation. Use
    /// [`Self::last_reply_at`] for conversation recency.
    pub updated_at: u64,
    /// Activity time of the newest turn. Set as soon as the user submits it,
    /// then refreshed when the turn settles, whatever its outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply_at: Option<u64>,
    /// Timestamp of the last message retained in list-only sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_message_at: Option<u64>,
    #[serde(default)]
    pub provider_cursor: Option<ProviderResumeCursor>,
    /// Slash commands the provider reported for this session's live process,
    /// kept so a resumed session still completes them before its next
    /// handshake.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_commands: Vec<ReportedCommand>,
    /// The provider-persisted goal for this session's thread, kept so a
    /// resumed session shows its goal before the runtime reconnects.
    /// Currently populated by Codex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_goal: Option<ThreadGoal>,
    /// Context-window occupancy from the live stream, kept so a resumed
    /// session's meter starts where the conversation left off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_event_cursor: Option<RuntimeEventCursor>,
    /// Read-only compatibility field for v1 state files. New saves omit it.
    #[serde(default, skip_serializing)]
    pub provider_session_id: Option<String>,
    /// Not stored in the session JSON — these are rows in the `messages`
    /// table, reattached when the session is hydrated.
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub transcript_blocks: Vec<TranscriptBlock>,
    #[serde(default)]
    pub turns: Vec<AgentTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued_messages: Vec<QueuedMessage>,
    #[serde(default, skip_serializing_if = "std::collections::HashSet::is_empty")]
    pub dismissed_review_findings: std::collections::HashSet<ReviewThreadRef>,
    /// Whether the transcript has been read from the database.
    ///
    /// Startup loads only the columns the session list needs, so a session
    /// begins as a skeleton with empty `messages`, `transcript_blocks` and
    /// `turns`. Those are empty because nothing fetched them, not because the
    /// session is empty — never persist a skeleton, and never conclude from one
    /// that a session has no history.
    #[serde(skip, default = "detail_loaded_default")]
    pub detail_loaded: bool,
}

/// Anything deserialized from a `data` blob carries its full detail.
fn detail_loaded_default() -> bool {
    true
}

impl AgentSession {
    pub const DEFAULT_TITLE: &'static str = "New task";

    pub fn new(project_id: Uuid, provider: ProviderKind) -> Self {
        let now = unix_time();
        Self {
            id: Uuid::new_v4(),
            title: Self::DEFAULT_TITLE.to_owned(),
            auto_title: None,
            project_id,
            workspace: SessionWorkspace::Local,
            provider,
            model: None,
            runtime_mode: RuntimeMode::FullAccess,
            reasoning_effort: None,
            service_tier: None,
            context_window: None,
            agent_preset: None,
            status: SessionStatus::Idle,
            created_at: now,
            updated_at: now,
            last_reply_at: None,
            last_message_at: None,
            detail_loaded: true,
            provider_cursor: None,
            available_commands: Vec::new(),
            thread_goal: None,
            context_usage: None,
            runtime_event_cursor: None,
            provider_session_id: None,
            messages: Vec::new(),
            transcript_blocks: Vec::new(),
            turns: Vec::new(),
            queued_messages: Vec::new(),
            dismissed_review_findings: Default::default(),
        }
    }

    /// Returns the lightweight projection used by task lists.
    ///
    /// A daemon can hold hydrated sessions in memory, but catalog refreshes
    /// must never clone or transmit their transcripts. Clients hydrate one
    /// selected session explicitly when they need its detail.
    pub fn list_projection(&self) -> Self {
        Self {
            id: self.id,
            title: self.title.clone(),
            auto_title: self.auto_title.clone(),
            project_id: self.project_id,
            workspace: SessionWorkspace::Local,
            provider: self.provider,
            model: self.model.clone(),
            runtime_mode: RuntimeMode::default(),
            reasoning_effort: None,
            service_tier: None,
            context_window: None,
            agent_preset: None,
            status: self.status,
            created_at: self.created_at,
            updated_at: self.updated_at,
            last_reply_at: self.last_reply_at,
            last_message_at: self.last_message_timestamp(),
            provider_cursor: None,
            available_commands: Vec::new(),
            thread_goal: None,
            context_usage: None,
            runtime_event_cursor: None,
            provider_session_id: None,
            messages: Vec::new(),
            transcript_blocks: Vec::new(),
            turns: Vec::new(),
            queued_messages: Vec::new(),
            dismissed_review_findings: Default::default(),
            detail_loaded: false,
        }
    }

    pub fn is_busy(&self) -> bool {
        self.status.is_busy()
    }

    pub fn last_message_timestamp(&self) -> Option<u64> {
        if self.detail_loaded {
            self.messages.last().map(|message| message.created_at)
        } else {
            self.last_message_at
        }
    }

    pub fn accepts_review_reply(&self, thread: ReviewThreadRef) -> bool {
        !self.dismissed_review_findings.contains(&thread)
            && self
                .messages
                .iter()
                .any(|message| message.id == thread.message_id)
    }

    /// Derives [`Self::last_reply_at`] from the turn history when it is not
    /// already known, so a session stored before the field existed still sorts
    /// and displays correctly.
    pub fn backfill_last_reply_at(&mut self) {
        if self.last_reply_at.is_some() {
            return;
        }
        self.last_reply_at = self
            .turns
            .last()
            .map(|turn| turn.completed_at.unwrap_or(turn.started_at))
            .filter(|_| self.has_started());
    }

    pub fn has_started(&self) -> bool {
        // A skeleton came from a stored row, and only started sessions are
        // stored, so it has started even though its transcript is not loaded.
        !self.detail_loaded
            || !self.turns.is_empty()
            || !self.messages.is_empty()
            || self.provider_cursor.is_some()
    }

    /// Drops the loaded transcript so the session returns to its skeleton
    /// state, releasing the heap its messages, blocks and turns occupied.
    ///
    /// A session must be fully persisted and unmodified before this runs —
    /// callers check the store's dirty set — because the released fields are
    /// gone until the next store `hydrate` reloads them. The session keeps
    /// its list columns and cursors, and a later save of the skeleton only
    /// touches those columns, never the untouched detail row.
    pub fn release_transcript(&mut self) {
        self.last_message_at = self.last_message_timestamp();
        self.messages = Vec::new();
        self.transcript_blocks = Vec::new();
        self.turns = Vec::new();
        self.queued_messages = Vec::new();
        self.detail_loaded = false;
    }

    /// Identifier owned by the underlying agent CLI, once its native session
    /// has been established.
    pub fn provider_native_id(&self) -> Option<&str> {
        self.provider_cursor
            .as_ref()
            .map(ProviderResumeCursor::native_id)
            .filter(|id| !id.trim().is_empty())
    }

    pub fn display_title(&self) -> &str {
        if self.title != Self::DEFAULT_TITLE && !self.title.trim().is_empty() {
            &self.title
        } else {
            self.auto_title
                .as_deref()
                .filter(|title| !title.trim().is_empty())
                .unwrap_or(Self::DEFAULT_TITLE)
        }
    }

    /// Sets the user-owned title shown ahead of any provider fallback.
    /// Empty names are rejected so a cancelled inline rename cannot hide the
    /// existing title. Returns whether the stored title changed.
    pub fn set_title(&mut self, title: impl AsRef<str>) -> bool {
        let title = title.as_ref().trim();
        if title.is_empty() || self.title == title {
            return false;
        }
        self.title = title.to_owned();
        self.updated_at = unix_time();
        true
    }

    pub fn set_title_from_prompt(&mut self, prompt: &str) {
        if self.messages.len() > 1 || self.title != Self::DEFAULT_TITLE || self.auto_title.is_some()
        {
            return;
        }
        let mut title = prompt
            .split_whitespace()
            .take(7)
            .collect::<Vec<_>>()
            .join(" ");
        if !title.is_empty() {
            if title.chars().count() > 54 {
                title = format!("{}…", title.chars().take(53).collect::<String>());
            }
            self.auto_title = Some(title);
        }
    }

    /// Replaces the provider-owned title without disturbing an explicit user
    /// title. Returns whether the stored fallback changed.
    pub fn set_auto_title(&mut self, title: Option<String>) -> bool {
        let title = title.and_then(|title| {
            let title = title.trim();
            (!title.is_empty()).then(|| title.to_owned())
        });
        if self.auto_title == title {
            return false;
        }
        self.auto_title = title;
        self.updated_at = unix_time();
        true
    }

    pub fn can_choose_model(&self, provider: ProviderKind) -> bool {
        !self.status.is_busy() && (self.messages.is_empty() || self.provider == provider)
    }

    pub fn migrate_legacy_state(&mut self) {
        if self.provider_cursor.is_none()
            && let Some(id) = self.provider_session_id.take()
        {
            self.provider_cursor = Some(ProviderResumeCursor::from_session_id(self.provider, id));
        }
        if self.provider == ProviderKind::Codex {
            for message in &mut self.messages {
                if message.role == MessageRole::Assistant && message.content.contains('\u{e200}') {
                    message.content = strip_legacy_codex_citations(&message.content);
                }
            }
        }
        let mut merged_blocks: Vec<TranscriptBlock> =
            Vec::with_capacity(self.transcript_blocks.len());
        for mut block in std::mem::take(&mut self.transcript_blocks) {
            if let Some(previous) = merged_blocks.last_mut()
                && previous.after_message == block.after_message
                && previous.turn_id == block.turn_id
            {
                previous.activities.append(&mut block.activities);
            } else {
                merged_blocks.push(block);
            }
        }
        self.transcript_blocks = merged_blocks;

        for block in &mut self.transcript_blocks {
            for activity in &mut block.activities {
                if activity.kind == ActivityKind::Search && activity.title.trim() == "Search for" {
                    activity.title = tr!("activity.browsed_web");
                }
                let named_kind = ActivityKind::from_tool_name(&activity.title);
                if named_kind != ActivityKind::Tool
                    && matches!(
                        activity.kind,
                        ActivityKind::Search | ActivityKind::Tool | ActivityKind::FileChange
                    )
                {
                    activity.kind = named_kind;
                }
                if activity.arguments.is_none()
                    && activity.output.is_none()
                    && !activity.failed
                    && activity.detail.as_deref().is_some_and(|detail| {
                        serde_json::from_str::<serde_json::Value>(detail).is_ok()
                    })
                {
                    // Older provider transcripts stored input JSON in
                    // `detail`. Promote it once so it stays expandable but no
                    // longer floods the row preview.
                    activity.arguments = activity.detail.take();
                }
                activity.refresh_activity_metadata();
            }
        }

        // Checkpoints written before cached totals were added still have the
        // complete file list. Backfill once on load rather than making every
        // transcript frame rediscover the same totals.
        for turn in &mut self.turns {
            if let Some(checkpoint) = turn.checkpoint.as_mut() {
                checkpoint.refresh_totals();
            }
        }

        if !self.turns.is_empty()
            || !self
                .messages
                .iter()
                .any(|message| message.role == MessageRole::User)
        {
            return;
        }

        let user_indexes = self
            .messages
            .iter()
            .enumerate()
            .filter_map(|(index, message)| (message.role == MessageRole::User).then_some(index))
            .collect::<Vec<_>>();
        for (offset, start) in user_indexes.iter().copied().enumerate() {
            let end = user_indexes
                .get(offset + 1)
                .copied()
                .unwrap_or(self.messages.len());
            let id = Uuid::new_v4();
            let started_at = self.messages[start].created_at;
            let completed_at = self.messages[start..end]
                .iter()
                .map(|message| message.created_at)
                .max()
                .unwrap_or(started_at);
            for message in &mut self.messages[start..end] {
                message.turn_id = Some(id);
            }
            for block in &mut self.transcript_blocks {
                if block.after_message > start && block.after_message <= end {
                    block.turn_id = Some(id);
                }
            }
            self.turns.push(AgentTurn {
                id,
                turn_count: offset + 1,
                status: TurnStatus::Completed,
                provider_turn_started: true,
                provider_resume_at: None,
                started_at,
                completed_at: Some(completed_at),
                checkpoint: None,
                review_thread: None,
            });
        }
    }

    #[doc(hidden)]
    pub fn begin_turn(&mut self, prompt: impl Into<String>) -> Uuid {
        self.begin_turn_with_presentation(prompt, None, Vec::new())
    }

    pub fn begin_turn_with_presentation(
        &mut self,
        prompt: impl Into<String>,
        display_content: Option<String>,
        attachments: Vec<MessageAttachment>,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let now = unix_time();
        self.turns.push(AgentTurn {
            id,
            turn_count: self.turns.len() + 1,
            status: TurnStatus::Running,
            provider_turn_started: false,
            provider_resume_at: None,
            started_at: now,
            completed_at: None,
            checkpoint: None,
            review_thread: None,
        });
        self.messages.push(
            Message::new_for_turn(MessageRole::User, prompt, id)
                .with_presentation(display_content, attachments),
        );
        self.last_reply_at = Some(now);
        id
    }

    /// Begin a turn the provider runs on its own — Codex goal continuation
    /// pursues an active goal whenever its thread is idle. There is no user
    /// message; the turn exists so the streamed output has a transcript home.
    /// Like a submission's turn it starts unconfirmed: the provider's own
    /// start report marks it via [`Self::mark_active_turn_provider_started`],
    /// and an unconfirmed one can be unwound if the pursuit never begins.
    pub fn begin_provider_turn(&mut self) -> Uuid {
        let id = Uuid::new_v4();
        let now = unix_time();
        self.turns.push(AgentTurn {
            id,
            turn_count: self.turns.len() + 1,
            status: TurnStatus::Running,
            provider_turn_started: false,
            provider_resume_at: None,
            started_at: now,
            completed_at: None,
            checkpoint: None,
            review_thread: None,
        });
        self.last_reply_at = Some(now);
        self.updated_at = now;
        id
    }

    /// Mirror a prompt submitted to this session's runtime, possibly by
    /// another client.
    ///
    /// The submitting client already holds the turn and its user message, so
    /// a running turn that has a user message is left alone — that covers the
    /// submitter's own echo and a client that hydrated after the submission
    /// was saved. A running turn without one is a provider-started turn this
    /// client was following; the submission becomes its prompt. With no
    /// running turn the submission opens one here exactly as it did on the
    /// submitting client, reusing that client's ids so the projections every
    /// client saves agree on the rows. Returns whether the session changed.
    pub fn adopt_submitted_prompt(
        &mut self,
        message: &str,
        turn_id: Uuid,
        message_id: Uuid,
    ) -> bool {
        let now = unix_time();
        if let Some(active) = self.active_turn_id() {
            let has_prompt = self.messages.iter().any(|candidate| {
                candidate.turn_id == Some(active) && candidate.role == MessageRole::User
            });
            if has_prompt {
                return false;
            }
            let mut prompt = Message::new_for_turn(MessageRole::User, message, active);
            prompt.id = message_id;
            self.messages.push(prompt);
            self.updated_at = now;
            return true;
        }
        self.set_title_from_prompt(message);
        self.turns.push(AgentTurn {
            id: turn_id,
            turn_count: self.turns.len() + 1,
            status: TurnStatus::Running,
            provider_turn_started: false,
            provider_resume_at: None,
            started_at: now,
            completed_at: None,
            checkpoint: None,
            review_thread: None,
        });
        let mut prompt = Message::new_for_turn(MessageRole::User, message, turn_id);
        prompt.id = message_id;
        self.messages.push(prompt);
        self.status = SessionStatus::Connecting;
        self.last_reply_at = Some(now);
        self.updated_at = now;
        true
    }

    /// Whether the running turn is a provider-initiated one whose pursuit has
    /// not been confirmed — no user message belongs to it and the provider
    /// has not reported its start. These are the optimistic turns a `/goal`
    /// begins, and the only turns safe to unwind on failure.
    pub fn active_turn_is_unconfirmed_pursuit(&self) -> bool {
        let Some(turn) = self
            .turns
            .last()
            .filter(|turn| turn.status == TurnStatus::Running && !turn.provider_turn_started)
        else {
            return false;
        };
        !self
            .messages
            .iter()
            .any(|message| message.turn_id == Some(turn.id))
    }

    pub fn active_turn_id(&self) -> Option<Uuid> {
        self.turns
            .last()
            .filter(|turn| turn.status == TurnStatus::Running)
            .map(|turn| turn.id)
    }

    /// Undo [`Self::begin_turn`] for a turn whose provider never started —
    /// the submission-preparation failure path, where the prompt returns to
    /// the composer. The turn and its messages leave the transcript, and a
    /// first-prompt unwind also gives back the default title that
    /// [`Self::set_title_from_prompt`] replaced. Its submission timestamp stays
    /// as the session's latest activity.
    pub fn unwind_unstarted_turn(&mut self, turn_id: Uuid) {
        let unstarted = self.turns.last().is_some_and(|turn| {
            turn.id == turn_id && turn.status == TurnStatus::Running && !turn.provider_turn_started
        });
        if !unstarted {
            return;
        }
        self.turns.pop();
        self.messages
            .retain(|message| message.turn_id != Some(turn_id));
        if self.messages.is_empty() {
            self.auto_title = None;
        }
    }

    pub fn mark_active_turn_provider_started(&mut self) {
        if let Some(turn) = self
            .turns
            .last_mut()
            .filter(|turn| turn.status == TurnStatus::Running)
        {
            turn.provider_turn_started = true;
        }
    }

    pub fn mark_active_turn_provider_resume_at(&mut self, message_id: String) {
        if let Some(turn) = self
            .turns
            .last_mut()
            .filter(|turn| turn.status == TurnStatus::Running)
        {
            turn.provider_resume_at = Some(message_id);
        }
    }

    pub fn provider_turns_after(&self, turn_count: usize) -> usize {
        self.turns
            .iter()
            .skip(turn_count)
            .filter(|turn| turn.provider_turn_started)
            .count()
    }

    pub fn finish_active_turn(&mut self, status: TurnStatus) -> Option<(Uuid, usize)> {
        let turn = self
            .turns
            .last_mut()
            .filter(|turn| turn.status == TurnStatus::Running)?;
        let completed_at = unix_time();
        turn.status = status;
        turn.completed_at = Some(completed_at);
        let result = (turn.id, turn.turn_count);
        self.last_reply_at = Some(completed_at);
        Some(result)
    }

    pub fn push_message(&mut self, role: MessageRole, content: impl Into<String>) -> Uuid {
        let message = match self.active_turn_id() {
            Some(turn_id) => Message::new_for_turn(role, content, turn_id),
            None => Message::new(role, content),
        };
        let id = message.id;
        self.messages.push(message);
        id
    }

    pub fn push_user_message_with_presentation(
        &mut self,
        content: impl Into<String>,
        display_content: Option<String>,
        attachments: Vec<MessageAttachment>,
    ) -> Uuid {
        let message = match self.active_turn_id() {
            Some(turn_id) => Message::new_for_turn(MessageRole::User, content, turn_id),
            None => Message::new(MessageRole::User, content),
        }
        .with_presentation(display_content, attachments);
        let id = message.id;
        self.messages.push(message);
        id
    }

    pub fn truncate_after_turn(&mut self, turn_count: usize) {
        let retained = self
            .turns
            .iter()
            .take(turn_count)
            .map(|turn| turn.id)
            .collect::<std::collections::HashSet<_>>();
        self.turns.truncate(turn_count);
        self.messages.retain(|message| {
            message
                .turn_id
                .is_none_or(|turn_id| retained.contains(&turn_id))
        });
        if !self.dismissed_review_findings.is_empty() {
            let retained_messages: std::collections::HashSet<_> =
                self.messages.iter().map(|message| message.id).collect();
            self.dismissed_review_findings
                .retain(|finding| retained_messages.contains(&finding.message_id));
        }
        self.transcript_blocks.retain(|block| {
            block
                .turn_id
                .is_none_or(|turn_id| retained.contains(&turn_id))
        });
        let message_count = self.messages.len();
        for block in &mut self.transcript_blocks {
            block.after_message = block.after_message.min(message_count);
        }
        self.updated_at = unix_time();
    }

    pub fn fork_through_turn(
        &self,
        turn_count: usize,
        provider_cursor: ProviderResumeCursor,
        fork_title: &str,
    ) -> Option<Self> {
        if turn_count == 0 || turn_count > self.turns.len() {
            return None;
        }

        let mut fork = self.clone();
        fork.truncate_after_turn(turn_count);
        let fork_id = Uuid::new_v4();
        let turn_ids = fork
            .turns
            .iter()
            .map(|turn| (turn.id, Uuid::new_v4()))
            .collect::<std::collections::HashMap<_, _>>();

        for turn in &mut fork.turns {
            turn.id = turn_ids[&turn.id];
        }
        let mut message_ids = std::collections::HashMap::new();
        for message in &mut fork.messages {
            let new_id = Uuid::new_v4();
            message_ids.insert(message.id, new_id);
            message.id = new_id;
            if let Some(turn_id) = message.turn_id {
                message.turn_id = turn_ids.get(&turn_id).copied();
            }
            message.streaming = false;
        }
        for turn in &mut fork.turns {
            turn.review_thread = turn.review_thread.and_then(|mut thread| {
                thread.message_id = *message_ids.get(&thread.message_id)?;
                Some(thread)
            });
        }
        fork.dismissed_review_findings = fork
            .dismissed_review_findings
            .into_iter()
            .filter_map(|mut thread| {
                thread.message_id = *message_ids.get(&thread.message_id)?;
                Some(thread)
            })
            .collect();
        for block in &mut fork.transcript_blocks {
            if let Some(turn_id) = block.turn_id {
                block.turn_id = turn_ids.get(&turn_id).copied();
            }
        }

        let now = unix_time();
        fork.id = fork_id;
        fork.title = Self::DEFAULT_TITLE.to_owned();
        fork.auto_title = Some(fork_title.to_owned());
        fork.status = SessionStatus::Idle;
        fork.created_at = now;
        fork.updated_at = now;
        fork.provider_cursor = Some(provider_cursor);
        fork.provider_session_id = None;
        // A fork snapshots the conversation, not the pending follow-ups its
        // source session is still holding for the live agent.
        fork.queued_messages.clear();
        Some(fork)
    }
}

fn strip_legacy_codex_citations(text: &str) -> String {
    const START: char = '\u{e200}';
    const END: char = '\u{e201}';
    const SEPARATOR: char = '\u{e202}';

    let mut remaining = text;
    let mut output = String::with_capacity(text.len());
    while let Some(start) = remaining.find(START) {
        output.push_str(&remaining[..start]);
        let marker_start = start + START.len_utf8();
        let Some(end_offset) = remaining[marker_start..].find(END) else {
            output.push_str(&remaining[start..]);
            return output;
        };
        let marker_end = marker_start + end_offset;
        let marker = &remaining[marker_start..marker_end];
        if marker
            .split(SEPARATOR)
            .next()
            .is_some_and(|prefix| prefix != "cite")
        {
            output.push_str(&remaining[start..marker_end + END.len_utf8()]);
        }
        remaining = &remaining[marker_end + END.len_utf8()..];
    }
    output.push_str(remaining);
    output
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

/// A file represented by a composer chip and retained with the sent message.
///
/// Render paths consume only this cached metadata; they never stat the file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MessageAttachment {
    /// Absolute path on the daemon host, handed to the provider. Clients must
    /// use `blob_reference` rather than opening this path themselves.
    pub path: PathBuf,
    /// Provider-facing path text, relative to the workspace when possible.
    pub mention: String,
    pub name: String,
    pub is_dir: bool,
    pub is_image: bool,
    /// Durable daemon-issued blob or attachment reference. The legacy field
    /// name is retained for storage compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_reference: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Message {
    pub id: Uuid,
    #[serde(default)]
    pub turn_id: Option<Uuid>,
    pub role: MessageRole,
    pub content: String,
    /// User-visible text before provider-facing attachment mentions were
    /// appended. Plain and legacy messages omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<MessageAttachment>,
    pub created_at: u64,
    pub streaming: bool,
}

impl Message {
    pub fn new(role: MessageRole, content: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            turn_id: None,
            role,
            content: content.into(),
            display_content: None,
            attachments: Vec::new(),
            created_at: unix_time(),
            streaming: false,
        }
    }

    pub fn new_for_turn(role: MessageRole, content: impl Into<String>, turn_id: Uuid) -> Self {
        Self {
            turn_id: Some(turn_id),
            ..Self::new(role, content)
        }
    }

    pub fn with_presentation(
        mut self,
        display_content: Option<String>,
        attachments: Vec<MessageAttachment>,
    ) -> Self {
        self.display_content = display_content;
        self.attachments = attachments;
        self
    }

    pub fn visible_content(&self) -> &str {
        self.display_content.as_deref().unwrap_or(&self.content)
    }
}

#[derive(Clone, Debug)]
pub enum DriverEvent {
    /// Client-only acknowledgement that every daemon event through this
    /// sequence has been incorporated into the local session projection.
    /// Providers never emit this and the daemon never serializes it.
    RuntimeEventCursorAdvanced(RuntimeEventCursor),
    Connected {
        provider_cursor: Option<ProviderResumeCursor>,
    },
    /// The provider-owned agent composition this session actually runs. A
    /// fresh Harness session may resolve its deployment default when Michelle did
    /// not name one explicitly, so the driver reports the resolved value.
    AgentPresetSelected(Option<String>),
    /// A provider-owned, automatically generated session title. `None`
    /// clears that fallback but never overwrites a user-owned title.
    AutoTitleUpdated(Option<String>),
    /// The slash commands the live process itself reports — Claude's
    /// stream-json init handshake and ACP's `available_commands_update`.
    /// Authoritative over filesystem discovery, which cannot see plugin or
    /// dynamically registered commands.
    AvailableCommands(Vec<ReportedCommand>),
    /// A client submitted a prompt to this runtime. The daemon publishes it
    /// ahead of the provider's `TurnStarted` so every attached client — not
    /// only the one that typed it — carries the user message and the turn it
    /// opens. The projections those clients save then describe the same
    /// transcript; see [`AgentSession::adopt_submitted_prompt`].
    PromptSubmitted {
        message: String,
        turn_id: Uuid,
        message_id: Uuid,
        review_thread: Option<ReviewThreadRef>,
    },
    TurnStarted,
    /// The provider's turn ended while detached work it will wake the
    /// session for is still running. The turn stays open — the wake's
    /// `TurnStarted` continues it — and the session shows it is waiting.
    TurnParked,
    TextDelta(String),
    ReasoningDelta(String),
    Activity {
        id: Option<String>,
        kind: ActivityKind,
        title: String,
        detail: Option<String>,
        complete: bool,
    },
    RichActivity(ActivityItem),
    /// Session-level work that can outlive the turn which created it. This is
    /// deliberately separate from transcript activities: completing a turn
    /// must not make a detached process or subagent look complete.
    BackgroundWork(BackgroundWorkEvent),
    Permission {
        request_id: String,
        title: String,
        detail: String,
        options: Vec<PermissionOption>,
    },
    /// Structured questions the provider needs answered before it can
    /// continue the active turn. Unlike a permission, this is never
    /// auto-approved: the content itself has to come from the user.
    UserInputRequested {
        request_id: String,
        questions: Vec<UserInputQuestion>,
    },
    ComputerUseUpdated(crate::computer_use::ComputerUseState),
    /// The provider accepted a steering message into the running turn.
    SteerAccepted {
        message: String,
    },
    /// The provider could not steer the running turn (for example it ended
    /// before the request arrived). The app decides the fallback.
    SteerRejected {
        message: String,
        reason: String,
    },
    /// Context-window occupancy reported by the live stream. Fields arrive at
    /// different moments — token counts with each assistant message, the
    /// window size with the settled turn — so each is optional and the app
    /// merges them into [`ContextUsage`].
    UsageUpdated {
        context_tokens: Option<u64>,
        context_window: Option<u64>,
    },
    /// Account-level rate-limit meters carried by the provider's own stream
    /// (Codex's `account/rateLimits/updated`). Same shape the OAuth fetcher
    /// produces for Claude, so the panel renders both identically.
    PlanUsageUpdated(crate::usage::PlanUsage),
    /// The provider-persisted thread goal changed — set, edited, progressed,
    /// or (`None`) cleared. Carries the whole goal so late subscribers need
    /// no earlier event.
    GoalUpdated(Option<ThreadGoal>),
    TurnFinished {
        success: bool,
        summary: Option<String>,
    },
    Error(String),
    ProcessExited,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BackgroundWorkKind {
    Process,
    Monitor,
    Subagent,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BackgroundWorkStatus {
    Starting,
    Running,
    Monitoring,
    Stopping,
    Completed,
    Failed,
    Stopped,
    Lost,
}

impl BackgroundWorkStatus {
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running | Self::Monitoring | Self::Stopping
        )
    }

    pub fn is_stoppable(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Monitoring)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundWorkKey {
    pub kind: BackgroundWorkKind,
    pub provider_id: String,
}

impl BackgroundWorkKey {
    pub fn new(kind: BackgroundWorkKind, provider_id: impl Into<String>) -> Self {
        Self {
            kind,
            provider_id: provider_id.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundWorkItem {
    pub key: BackgroundWorkKey,
    pub title: String,
    pub detail: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub output: Option<String>,
    pub output_truncated: bool,
    pub started_at_ms: u64,
    pub updated_at_ms: u64,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i32>,
    /// Whether the provider considers this detached from the foreground turn.
    pub background: bool,
    pub can_stop: bool,
    /// Provider-native identifier used for an authoritative stop request.
    pub control_id: Option<String>,
    /// Transcript activity that created this work, when the provider exposes it.
    pub origin_activity_id: Option<String>,
    pub role: Option<String>,
    pub model: Option<String>,
    pub parent_id: Option<String>,
    pub status: BackgroundWorkStatus,
}

impl BackgroundWorkItem {
    pub fn new(
        kind: BackgroundWorkKind,
        provider_id: impl Into<String>,
        title: impl Into<String>,
        status: BackgroundWorkStatus,
    ) -> Self {
        let now = unix_time_millis();
        Self {
            key: BackgroundWorkKey::new(kind, provider_id),
            title: title.into(),
            detail: None,
            command: None,
            cwd: None,
            output: None,
            output_truncated: false,
            started_at_ms: now,
            updated_at_ms: now,
            duration_ms: None,
            exit_code: None,
            background: false,
            can_stop: false,
            control_id: None,
            origin_activity_id: None,
            role: None,
            model: None,
            parent_id: None,
            status,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum BackgroundWorkEvent {
    Upsert(Box<BackgroundWorkItem>),
    OutputDelta {
        key: BackgroundWorkKey,
        delta: String,
    },
    /// Authoritative snapshot of the provider's detached terminal registry.
    ReconcileProcesses {
        items: Vec<BackgroundWorkItem>,
    },
    /// Authoritative snapshot of all provider work still live. Used by
    /// transports which publish a level signal in addition to edge events.
    ReconcileLive {
        items: Vec<BackgroundWorkItem>,
    },
    StopRequested(BackgroundWorkKey),
    StopFailed {
        key: BackgroundWorkKey,
        message: String,
    },
}

/// A slash command a live provider process advertised for its session.
///
/// Claude's init handshake reports bare names; ACP agents report names with
/// descriptions. Sessions persisted by earlier builds stored plain strings,
/// which the untagged repr still accepts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ReportedCommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ReportedCommandRepr {
    Name(String),
    Full {
        name: String,
        #[serde(default)]
        description: String,
    },
}

impl From<ReportedCommandRepr> for ReportedCommand {
    fn from(repr: ReportedCommandRepr) -> Self {
        match repr {
            ReportedCommandRepr::Name(name) => Self {
                name,
                description: String::new(),
            },
            ReportedCommandRepr::Full { name, description } => Self { name, description },
        }
    }
}

impl<'de> Deserialize<'de> for ReportedCommand {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        ReportedCommandRepr::deserialize(deserializer).map(Into::into)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub id: String,
    pub label: String,
    pub allow: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputQuestion {
    pub id: String,
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub options: Vec<UserInputOption>,
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserInputAnswer {
    pub question_id: String,
    pub answers: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct TranscriptBlock {
    /// Render this block immediately after this many persisted messages.
    pub after_message: usize,
    pub turn_id: Option<Uuid>,
    /// Ordered non-message work emitted at this point in the transcript.
    /// The persisted field keeps its historical tagged shape so existing
    /// sessions remain readable while the runtime model stays activity-only.
    pub activities: Vec<ActivityItem>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "data")]
enum StoredTranscriptBlockContentRef<'a> {
    Activities(&'a [ActivityItem]),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "data")]
pub enum StoredTranscriptBlockContent {
    Reasoning(ReasoningBlock),
    Activities(Vec<ActivityItem>),
}

#[derive(Serialize)]
struct TranscriptBlockRef<'a> {
    after_message: usize,
    turn_id: Option<Uuid>,
    content: StoredTranscriptBlockContentRef<'a>,
}

impl Serialize for TranscriptBlock {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        TranscriptBlockRef {
            after_message: self.after_message,
            turn_id: self.turn_id,
            content: StoredTranscriptBlockContentRef::Activities(&self.activities),
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
struct TranscriptBlockRepr {
    after_message: usize,
    #[serde(default)]
    turn_id: Option<Uuid>,
    content: StoredTranscriptBlockContent,
}

impl<'de> Deserialize<'de> for TranscriptBlock {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let repr = TranscriptBlockRepr::deserialize(deserializer)?;
        let activities = match repr.content {
            StoredTranscriptBlockContent::Reasoning(reasoning) => {
                vec![ActivityItem::from_reasoning(reasoning, true)]
            }
            StoredTranscriptBlockContent::Activities(activities) => activities,
        };
        Ok(Self {
            after_message: repr.after_message,
            turn_id: repr.turn_id,
            activities,
        })
    }
}

#[derive(Clone, Debug)]
pub struct PendingPermission {
    pub request_id: String,
    pub title: String,
    pub detail: String,
    pub options: Vec<PermissionOption>,
}

pub fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default()
}

pub fn unix_time_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

pub fn compact_path(path: &Path) -> String {
    let components = path
        .components()
        .filter_map(|component| component.as_os_str().to_str())
        .collect::<Vec<_>>();
    if components.len() <= 3 {
        return path.display().to_string();
    }
    format!(
        "…/{}/{}",
        components[components.len() - 2],
        components[components.len() - 1]
    )
}
