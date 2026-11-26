//! Provider identity, resume cursors, capability metadata, and runtime modes.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProviderKind {
    Amp,
    Claude,
    #[default]
    Codex,
    Cursor,
    DeepSeek,
    Fx,
    /// OpenCode 2 shipped as its own `opencode2` provider while it was in beta.
    /// Its release took over the `opencode` command, so those sessions now
    /// load as OpenCode.
    #[serde(alias = "openCode2")]
    OpenCode,
    Grok,
    Kimi,
    OhMyPi,
    Pi,
}

impl ProviderKind {
    pub const ALL: [Self; 11] = [
        Self::Amp,
        Self::Claude,
        Self::Codex,
        Self::Cursor,
        Self::DeepSeek,
        Self::Fx,
        Self::OpenCode,
        Self::Grok,
        Self::Kimi,
        Self::OhMyPi,
        Self::Pi,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Amp => "amp",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::DeepSeek => "deepseek",
            Self::Fx => "fx",
            Self::OpenCode => "opencode",
            Self::Grok => "grok",
            Self::Kimi => "kimi",
            Self::OhMyPi => "ohmypi",
            Self::Pi => "pi",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Amp => "Amp",
            Self::Claude => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::Cursor => "Cursor CLI",
            Self::DeepSeek => "DeepSeek Harness",
            Self::Fx => "Fx",
            Self::OpenCode => "OpenCode",
            Self::Grok => "Grok Build",
            Self::Kimi => "Kimi Code",
            Self::OhMyPi => "Oh My Pi",
            Self::Pi => "Pi",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Self::Amp => "Amp",
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Cursor => "Cursor",
            Self::DeepSeek => "DeepSeek",
            Self::Fx => "Fx",
            Self::OpenCode => "OpenCode",
            Self::Grok => "Grok",
            Self::Kimi => "Kimi",
            Self::OhMyPi => "Oh My Pi",
            Self::Pi => "Pi",
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Amp => "amp",
            Self::Claude => "claude",
            Self::Codex => "codex",
            // Cursor documents `agent` as its primary command, but that name is
            // shared by other CLIs. The backward-compatible alias is unambiguous.
            Self::Cursor => "cursor-agent",
            Self::DeepSeek => "dsh",
            Self::Fx => "fx",
            Self::OpenCode => "opencode",
            Self::Grok => "grok",
            Self::Kimi => "kimi",
            Self::OhMyPi => "omp",
            Self::Pi => "pi",
        }
    }

    /// Kimi Code and Fx are deliberately absent from this list and from
    /// [`Self::supports_conversation_fork`]. Kimi's ACP `session/fork` copies a
    /// whole session and takes no turn count, while Fx exposes no turn-aware
    /// fork or truncation method. Neither can reproduce Michelle's "drop the last N
    /// turns" semantics without corrupting history.
    pub fn supports_conversation_rollback(self) -> bool {
        matches!(
            self,
            Self::Amp
                | Self::Claude
                | Self::Codex
                | Self::Cursor
                | Self::DeepSeek
                | Self::OpenCode
                | Self::Grok
                | Self::OhMyPi
                | Self::Pi
        )
    }

    pub fn supports_conversation_fork(self) -> bool {
        matches!(
            self,
            Self::Amp
                | Self::Claude
                | Self::Codex
                | Self::Cursor
                | Self::DeepSeek
                | Self::OpenCode
                | Self::Grok
                | Self::OhMyPi
                | Self::Pi
        )
    }

    pub fn supports_model_discovery(self) -> bool {
        matches!(
            self,
            Self::Claude
                | Self::Codex
                | Self::Cursor
                | Self::DeepSeek
                | Self::Fx
                | Self::OpenCode
                | Self::Grok
                | Self::Kimi
                | Self::OhMyPi
                | Self::Pi
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "provider"
)]
pub enum ProviderResumeCursor {
    Amp {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fork_context: Option<String>,
    },
    Claude {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resume_at: Option<String>,
    },
    Codex {
        thread_id: String,
    },
    Cursor {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fork_context: Option<String>,
    },
    /// `directory` is the canonical workspace path the service stored for
    /// the session. It is absent from cursors written before OpenCode 2, whose
    /// sessions the service migrates under their original ids.
    #[serde(alias = "openCode2")]
    OpenCode {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        directory: Option<String>,
    },
    DeepSeek {
        session_id: String,
    },
    Fx {
        session_id: String,
    },
    Grok {
        session_id: String,
    },
    Kimi {
        session_id: String,
    },
    OhMyPi {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_file: Option<PathBuf>,
    },
    Pi {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_file: Option<PathBuf>,
    },
}

impl ProviderResumeCursor {
    pub fn from_session_id(provider: ProviderKind, id: String) -> Self {
        match provider {
            ProviderKind::Amp => Self::Amp {
                thread_id: id,
                fork_context: None,
            },
            ProviderKind::Claude => Self::Claude {
                session_id: id,
                resume_at: None,
            },
            ProviderKind::Codex => Self::Codex { thread_id: id },
            ProviderKind::Cursor => Self::Cursor {
                session_id: id,
                fork_context: None,
            },
            ProviderKind::DeepSeek => Self::DeepSeek { session_id: id },
            ProviderKind::Fx => Self::Fx { session_id: id },
            ProviderKind::OpenCode => Self::OpenCode {
                session_id: id,
                directory: None,
            },
            ProviderKind::Grok => Self::Grok { session_id: id },
            ProviderKind::Kimi => Self::Kimi { session_id: id },
            ProviderKind::OhMyPi => Self::OhMyPi {
                session_id: id,
                session_file: None,
            },
            ProviderKind::Pi => Self::Pi {
                session_id: id,
                session_file: None,
            },
        }
    }

    pub fn provider(&self) -> ProviderKind {
        match self {
            Self::Amp { .. } => ProviderKind::Amp,
            Self::Claude { .. } => ProviderKind::Claude,
            Self::Codex { .. } => ProviderKind::Codex,
            Self::Cursor { .. } => ProviderKind::Cursor,
            Self::DeepSeek { .. } => ProviderKind::DeepSeek,
            Self::Fx { .. } => ProviderKind::Fx,
            Self::OpenCode { .. } => ProviderKind::OpenCode,
            Self::Grok { .. } => ProviderKind::Grok,
            Self::Kimi { .. } => ProviderKind::Kimi,
            Self::OhMyPi { .. } => ProviderKind::OhMyPi,
            Self::Pi { .. } => ProviderKind::Pi,
        }
    }

    pub fn native_id(&self) -> &str {
        match self {
            Self::Amp { thread_id, .. } => thread_id,
            Self::Claude { session_id, .. }
            | Self::Cursor { session_id, .. }
            | Self::DeepSeek { session_id }
            | Self::Fx { session_id }
            | Self::OpenCode { session_id, .. }
            | Self::Grok { session_id }
            | Self::Kimi { session_id }
            | Self::OhMyPi { session_id, .. }
            | Self::Pi { session_id, .. } => session_id,
            Self::Codex { thread_id } => thread_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RuntimeMode {
    /// Older state files used `plan` as a combined read-only mode. Keep those
    /// sessions readable without retaining it as a product mode.
    Ask,
    AutoAcceptEdits,
    Auto,
    #[default]
    FullAccess,
}

impl<'de> Deserialize<'de> for RuntimeMode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        match String::deserialize(deserializer)?.as_str() {
            "plan" | "ask" => Ok(Self::Ask),
            "autoAcceptEdits" => Ok(Self::AutoAcceptEdits),
            "auto" => Ok(Self::Auto),
            "fullAccess" => Ok(Self::FullAccess),
            other => Err(<D::Error as serde::de::Error>::unknown_variant(
                other,
                &["ask", "autoAcceptEdits", "auto", "fullAccess"],
            )),
        }
    }
}

impl RuntimeMode {
    pub const ACCESS_OPTIONS: [Self; 4] = [
        Self::Ask,
        Self::AutoAcceptEdits,
        Self::Auto,
        Self::FullAccess,
    ];

    pub fn label(self) -> String {
        match self {
            Self::Ask => tr!("mode.supervised"),
            Self::AutoAcceptEdits => tr!("mode.auto_accept_edits"),
            Self::Auto => tr!("mode.auto"),
            Self::FullAccess => tr!("mode.full_access"),
        }
    }

    pub fn description(self) -> String {
        match self {
            Self::Ask => tr!("mode.supervised_description"),
            Self::AutoAcceptEdits => tr!("mode.auto_accept_edits_description"),
            Self::Auto => tr!("mode.auto_description"),
            Self::FullAccess => tr!("mode.full_access_description"),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Ask => "lock",
            Self::AutoAcceptEdits => "pencil",
            Self::Auto => "sparkles",
            Self::FullAccess => "lock.open",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProviderModelOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl ProviderModelOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        let description = description.into();
        if !description.trim().is_empty() {
            self.description = Some(description);
        }
        self
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProviderModel {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_provider: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub reasoning_efforts: Vec<ProviderModelOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub service_tiers: Vec<ProviderModelOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_service_tier: Option<String>,
    /// Context window sizes the provider exposes as a per-session choice.
    /// Claude Code keeps its 1M window opt-in behind a model-id suffix, so the
    /// window is a trait of the session rather than of the model.
    #[serde(default)]
    pub context_windows: Vec<ProviderModelOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_context_window: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FavoriteModel {
    pub provider: ProviderKind,
    pub model: String,
}

/// One provider-owned agent composition available when a task starts.
///
/// DeepSeek Harness calls these agent presets. A preset chooses the tools and
/// prompt composition for a session.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProviderAgentPreset {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub is_custom: bool,
}

impl ProviderAgentPreset {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: None,
            is_default: false,
            is_custom: false,
        }
    }

    pub fn description(mut self, description: impl Into<String>) -> Self {
        let description = description.into();
        if !description.trim().is_empty() {
            self.description = Some(description);
        }
        self
    }

    pub fn default(mut self) -> Self {
        self.is_default = true;
        self
    }

    /// Harness localizes its four shipped presets in the Web client rather
    /// than in the Host roster, whose metadata may use the install language.
    /// Mirror that boundary while leaving user-authored metadata untouched.
    pub fn display_name(&self) -> String {
        if !self.is_custom {
            match self.id.as_str() {
                "standard" => return tr!("agent_preset.standard"),
                "code" => return tr!("agent_preset.code"),
                "minimal" => return tr!("agent_preset.minimal"),
                "cordis" => return tr!("agent_preset.creator"),
                _ => {}
            }
        }
        self.name.clone()
    }

    pub fn display_description(&self) -> Option<String> {
        if !self.is_custom {
            match self.id.as_str() {
                "standard" => return Some(tr!("agent_preset.standard_description")),
                "code" => return Some(tr!("agent_preset.code_description")),
                "minimal" => return Some(tr!("agent_preset.minimal_description")),
                "cordis" => return Some(tr!("agent_preset.creator_description")),
                _ => {}
            }
        }
        self.description.clone()
    }
}

impl ProviderModel {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            sub_provider: None,
            is_default: false,
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
            service_tiers: Vec::new(),
            default_service_tier: None,
            context_windows: Vec::new(),
            default_context_window: None,
        }
    }

    pub fn default(mut self) -> Self {
        self.is_default = true;
        self
    }

    pub fn sub_provider(mut self, sub_provider: impl Into<String>) -> Self {
        self.sub_provider = Some(sub_provider.into());
        self
    }

    pub fn reasoning(
        mut self,
        efforts: impl IntoIterator<Item = ProviderModelOption>,
        default: impl Into<String>,
    ) -> Self {
        self.reasoning_efforts = efforts.into_iter().collect();
        self.default_reasoning_effort = Some(default.into());
        self
    }

    pub fn service_tiers(
        mut self,
        tiers: impl IntoIterator<Item = ProviderModelOption>,
        default: impl Into<String>,
    ) -> Self {
        self.service_tiers = tiers.into_iter().collect();
        self.default_service_tier = Some(default.into());
        self
    }

    pub fn context_windows(
        mut self,
        windows: impl IntoIterator<Item = ProviderModelOption>,
        default: impl Into<String>,
    ) -> Self {
        self.context_windows = windows.into_iter().collect();
        self.default_context_window = Some(default.into());
        self
    }
}

pub fn parse_cli_version(output: &str) -> Option<String> {
    let line = output.lines().find(|line| !line.trim().is_empty())?;
    line.split_whitespace()
        .map(|token| {
            token
                .trim_start_matches('v')
                .trim_matches(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        })
        .find(|token| {
            let mut parts = token.split('.');
            let leading_number = parts
                .next()
                .is_some_and(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()));
            leading_number
                && parts
                    .next()
                    .is_some_and(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()))
        })
        .map(str::to_owned)
}
