//! OpenCode sessions over the one adopted background service.
//!
//! Everything structural about this driver follows from a single fact: Michelle
//! does not own an OpenCode process. `opencode_service` finds the daemon the
//! user's own terminal already started, and every Michelle task rides the one
//! `GET /api/event` stream it exposes. Dropping a driver unsubscribes and
//! sends `Shutdown`; the worker releases its optional Computer Use attachment
//! without terminating or reconfiguring the user's OpenCode service.
//!
//! Commands and events land in ONE worker thread driven by
//! `crossbeam::select!`, so all mutable stream state is thread-local, and
//! context windows come from the service-level catalogue cache rather than a
//! per-session poller.
//!
//! Three traps are encoded here rather than left to a reader to remember:
//!
//! * **The execution outcome is the settle point.** `session.execution.`
//!   `{succeeded,failed,interrupted}` ends the turn and emits exactly one
//!   `TurnFinished`; settling is idempotent, so a steered second message —
//!   which joins the running execution rather than starting its own — still
//!   settles once. Do NOT wait for `session.idle`: the service never publishes
//!   it (the schema keeps it only as a deprecated entry, and a live turn's
//!   stream ends at `session.execution.*`), and waiting for it pins every
//!   finished turn to Working forever. A prompt whose HTTP call fails settles
//!   the turn itself, because no execution ever starts.
//! * **A stream break is never `ProcessExited`.** For an adopted service that
//!   would kill a perfectly healthy session every time the socket blinked.
//!   Reconnection is the service's job and arrives here as `HubFrame::Resync`.
//!   Nor is a shutdown the end of a turn: the service keeps the run's claim
//!   and resumes it as it boots again, with no `idle` marker in between, so
//!   the turn stays open across the restart (see `reconcile`).
//! * **`always` never goes on the wire.** An `always` reply writes into
//!   `/api/permission/saved`, a GLOBAL store shared with the user's terminal
//!   and every other workspace, so durable choices stay in this driver's own
//!   state and every provider reply is one-shot. See `stream::permissions`.
//!
//! Everything in this file blocks on sockets and runs on the worker thread or
//! a daemon request thread. Nothing here is reachable from a frame.

mod stream;

use std::collections::HashSet;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};
use crossbeam_channel::{Sender, bounded, unbounded};

use self::stream::{StreamState, Worker};
use super::opencode_computer_use::{INSTRUCTION_KEY, OpenCodeComputerUse};
use crate::driver::{DriverControl, DriverEventSender, DriverStartOptions, SessionOptions};
use crate::http_wire::Endpoint;
use crate::model::{
    DriverEvent, ProviderResumeCursor, ReportedCommand, RuntimeMode, UserInputAnswer,
};
use crate::opencode_api::{
    self, ApiError, MessageInfo, MigrationStatus, ModelRef, Order, TokenUsage,
};
use crate::opencode_service::{self, OpenCodeService, Subscription};

/// A one-shot user action posted onto the worker waits this long before Michelle
/// gives up on it. Comfortably past the API layer's own fork budget, so a slow
/// fork answers rather than being reported as a timeout twice.
const ACTION_TIMEOUT: Duration = Duration::from_secs(150);
/// An option change is a live UI interaction: a `false` answer restarts the
/// driver, which is always correct, so waiting long for a `true` is pointless.
const OPTIONS_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a resume waits for OpenCode's one-time import of OpenCode 1
/// history to reach the session it names. The import runs in the background
/// after the first service start, and a session it has not reached yet reads
/// as missing — which would otherwise start an empty session under the same
/// id and cut the task off from its history.
const MIGRATION_WAIT: Duration = Duration::from_secs(60);
const MIGRATION_POLL: Duration = Duration::from_millis(500);

enum DriverCommand {
    Prompt(String),
    Steer(String),
    Cancel,
    Respond {
        request_id: String,
        option_id: String,
    },
    RespondUserInput {
        request_id: String,
        answers: Vec<UserInputAnswer>,
    },
    ApplyOptions(SessionOptions, Sender<bool>),
    Fork {
        turns: usize,
        reply: Sender<anyhow::Result<ProviderResumeCursor>>,
    },
    Shutdown,
}

pub(super) struct OpenCodeDriver {
    /// The service object is permanent and this is never a lease over the
    /// user's process: nothing about dropping a driver can reach it.
    #[allow(dead_code)]
    service: Arc<OpenCodeService>,
    /// Dropped before `Shutdown` is sent, so the hub stops fanning frames out
    /// to a worker that is on its way out.
    subscription: Option<Subscription>,
    /// What this driver was started with. The worker owns the live copies —
    /// a mode change is absorbed there — so these are identity, not state.
    #[allow(dead_code)]
    session_id: String,
    #[allow(dead_code)]
    mode: RuntimeMode,
    commands: Sender<DriverCommand>,
    supports_steer: bool,
    computer_use: Option<Arc<OpenCodeComputerUse>>,
}

impl OpenCodeDriver {
    /// Runs on the daemon request thread. Blocking is allowed here, but every
    /// wait is bounded: discovery and the readiness probe live in
    /// `opencode_service`, a resume waits at most [`MIGRATION_WAIT`] for the
    /// OpenCode 1 import, and everything else is one local HTTP call.
    pub(super) fn start(
        options: DriverStartOptions,
        events: DriverEventSender,
    ) -> anyhow::Result<Self> {
        let DriverStartOptions {
            binary,
            cwd,
            mode,
            model,
            reasoning_effort,
            service_tier: _,
            context_window: _,
            agent_preset,
            computer_use_enabled,
            provider_cursor,
        } = options;

        let resumed = match provider_cursor {
            Some(ProviderResumeCursor::OpenCode { session_id, .. }) => {
                (!session_id.is_empty()).then_some(session_id)
            }
            Some(cursor) => {
                return Err(anyhow!(
                    "cannot resume OpenCode from a {} cursor",
                    cursor.provider().display_name()
                ));
            }
            None => None,
        };

        // One canonical string with no trailing slash, reused for BOTH
        // `location.directory` on create and `?directory=` on list. The server
        // canonicalizes neither and filters by exact string equality, so a
        // trailing slash or a subdirectory silently yields zero sessions — and
        // a directory the service cannot resolve answers HTTP 500 with an
        // empty body rather than a readable error.
        let directory = std::fs::canonicalize(&cwd)
            .with_context(|| {
                format!(
                    "OpenCode needs a resolvable workspace directory, but {} could not be canonicalized",
                    cwd.display()
                )
            })?
            .to_string_lossy()
            .into_owned();

        let service = opencode_service::shared(&binary)?;
        let endpoint = service.endpoint();
        let resuming = resumed.is_some();
        let session_id = resumed.unwrap_or_else(opencode_api::new_session_id);

        // SUBSCRIBE BEFORE CREATE. The service can emit this session's first
        // event before `POST /api/session` has answered; the create body takes
        // a client-minted id precisely so that race cannot exist.
        let subscription = service.subscribe(&session_id);
        let frames = subscription.rx.clone();

        let agents = opencode_api::list_agents(&endpoint, Some(&directory)).unwrap_or_default();
        let requested_agent = agent_preset.filter(|preset| !preset.is_empty());
        let agent = resolve_agent(requested_agent.as_deref(), &agents);
        let model = model_ref(model.as_deref(), reasoning_effort.as_deref());

        let create = || {
            opencode_api::create_session(
                &endpoint,
                &session_id,
                Some(&agent),
                model.as_ref(),
                &directory,
            )
            .map_err(|error| anyhow!("could not open an OpenCode session: {error}"))
        };
        let session = match resuming {
            // A cursor can outlive the session it names — the user's own
            // client can delete it — so a resume that finds nothing starts
            // fresh under the same id rather than failing the task.
            true => match resumed_session(&endpoint, &session_id) {
                Ok(Some(session)) => session,
                Ok(None) => create()?,
                Err(error) => {
                    return Err(anyhow!("could not read the OpenCode session: {error}"));
                }
            },
            false => create()?,
        };

        // A resumed session keeps whatever the user's own client last chose,
        // so an explicit Michelle selection is re-applied and everything else is
        // left alone. Neither is fatal: a session that will not switch is
        // still a session Michelle can drive.
        let agent = if resuming {
            match requested_agent {
                Some(_) if session.agent.as_deref() != Some(agent.as_str()) => {
                    let _ = opencode_api::switch_agent(&endpoint, &session_id, &agent);
                    agent
                }
                _ => session.agent.clone().unwrap_or(agent),
            }
        } else {
            agent
        };
        if resuming
            && let Some(model) = model.as_ref()
            && session.model.as_ref() != Some(model)
        {
            let _ = opencode_api::switch_model(&endpoint, &session_id, model);
        }

        let computer_use = if computer_use_enabled {
            let attached =
                OpenCodeComputerUse::start(&service, &directory, &session_id, events.clone());
            match attached {
                Ok(runtime) => Some(Arc::new(runtime)),
                Err(error) => {
                    if !resuming {
                        let _ = opencode_api::delete_session(&endpoint, &session_id);
                    }
                    return Err(error);
                }
            }
        } else {
            // A resumed task may retain our instructions after an interrupted
            // host shutdown. Remove only Michelle's own entry when disabled.
            let _ = opencode_api::remove_instruction_entry(&endpoint, &session_id, INSTRUCTION_KEY);
            None
        };

        // The session's own token totals are a LIFETIME cumulative counter and
        // cannot gauge how full the window is, so read the latest assistant
        // message's per-request usage instead.
        let session_model = model.clone().or_else(|| session.model.clone());
        let context_tokens = resumed_context_tokens(&endpoint, &session_id);
        let context_window = session_model
            .as_ref()
            .and_then(|model| service.model_context_window(&model_key(model)));
        if context_tokens.is_some() || context_window.is_some() {
            let _ = events.send(DriverEvent::UsageUpdated {
                context_tokens,
                context_window,
            });
        }

        let _ = events.send(DriverEvent::Connected {
            provider_cursor: Some(ProviderResumeCursor::OpenCode {
                session_id: session_id.clone(),
                directory: Some(directory.clone()),
            }),
        });
        let _ = events.send(DriverEvent::AgentPresetSelected(Some(agent)));
        if let Some(title) = generated_title(session.title.as_deref()) {
            let _ = events.send(DriverEvent::AutoTitleUpdated(Some(title)));
        }
        let native_commands =
            opencode_api::list_commands(&endpoint, Some(&directory)).unwrap_or_default();
        let command_names = native_commands
            .iter()
            .map(|command| command.name.clone())
            .collect();
        let reported = reported_commands(native_commands);
        if !reported.is_empty() {
            let _ = events.send(DriverEvent::AvailableCommands(reported));
        }

        let (commands, command_rx) = unbounded();
        let worker = Worker {
            service: Arc::clone(&service),
            command_names,
            events,
            commands: commands.clone(),
            computer_use: computer_use.clone(),
        };
        let generation = service.generation();
        let state = StreamState::new(session_id.clone(), mode, session_model, generation);
        thread::Builder::new()
            .name(format!("michelle-opencode-{session_id}"))
            .spawn(move || state.run(worker, command_rx, frames))?;

        Ok(Self {
            service,
            subscription: Some(subscription),
            session_id,
            mode,
            commands,
            // Decided by the transport, snapshotted at `Command::Start` and
            // shipped in `ResponsePayload::Started`, so it cannot change
            // mid-session.
            supports_steer: true,
            computer_use,
        })
    }
}

impl DriverControl for OpenCodeDriver {
    fn prompt(&self, prompt: String) {
        let _ = self.commands.send(DriverCommand::Prompt(prompt));
    }

    fn supports_steer(&self) -> bool {
        self.supports_steer
    }

    fn steer(&self, prompt: String) {
        let _ = self.commands.send(DriverCommand::Steer(prompt));
    }

    fn cancel(&self) {
        self.cancel_computer_use();
        let _ = self.commands.send(DriverCommand::Cancel);
    }

    fn cancel_computer_use(&self) {
        if let Some(computer_use) = self.computer_use.as_ref() {
            computer_use.stop();
        }
    }

    fn respond(&self, request_id: String, option_id: String) {
        let _ = self.commands.send(DriverCommand::Respond {
            request_id,
            option_id,
        });
    }

    fn respond_user_input(&self, request_id: String, answers: Vec<UserInputAnswer>) {
        let _ = self.commands.send(DriverCommand::RespondUserInput {
            request_id,
            answers,
        });
    }

    fn apply_options(&self, options: SessionOptions) -> bool {
        // The access mode is not installed on the session — it decides who
        // answers a permission request, which is the worker's own state — so
        // a mode change is absorbed in place rather than restarting the
        // driver.
        let (reply, answer) = bounded(1);
        if self
            .commands
            .send(DriverCommand::ApplyOptions(options, reply))
            .is_err()
        {
            return false;
        }
        answer.recv_timeout(OPTIONS_TIMEOUT).unwrap_or(false)
    }

    fn rollback(&self, turns: usize) -> anyhow::Result<Option<ProviderResumeCursor>> {
        if turns == 0 {
            return Ok(None);
        }
        self.fork(turns).map(Some)
    }

    fn fork(&self, turns_to_remove: usize) -> anyhow::Result<ProviderResumeCursor> {
        let (reply, answer) = bounded(1);
        self.commands
            .send(DriverCommand::Fork {
                turns: turns_to_remove,
                reply,
            })
            .map_err(|_| anyhow!("the OpenCode driver is shutting down"))?;
        answer
            .recv_timeout(ACTION_TIMEOUT)
            .map_err(|_| anyhow!("OpenCode did not answer the fork request"))?
    }
}

impl Drop for OpenCodeDriver {
    fn drop(&mut self) {
        // No socket surgery, no process signal, no exit budget: the clean
        // consequence of owning no server. Unsubscribe first so the hub stops
        // fanning out, then wake the worker so it winds down.
        drop(self.subscription.take());
        // The worker retains the final lease and cleans up the MCP runtime
        // when it handles Shutdown; the user's service is never terminated.
        drop(self.computer_use.take());
        let _ = self.commands.send(DriverCommand::Shutdown);
    }
}

fn model_key(model: &ModelRef) -> String {
    // Keyed on `providerID/id`. `Model.Ref` has no `modelID` — that field
    // exists only on the catalogue entry.
    format!("{}/{}", model.provider_id, model.id)
}

/// Reads the session a resume cursor names, or `None` when it is gone.
///
/// OpenCode imports OpenCode 1 history in the background after its first
/// start, and a session the import has not reached yet reads as missing. A
/// missing session is therefore retried while the import runs, up to
/// [`MIGRATION_WAIT`], rather than replaced by an empty one under its id.
fn resumed_session(
    endpoint: &Endpoint,
    session_id: &str,
) -> Result<Option<opencode_api::SessionInfo>, ApiError> {
    let deadline = Instant::now() + MIGRATION_WAIT;
    loop {
        // Read the import's state first, so an import that finishes in
        // between has already landed by the time the session read below
        // reports the session missing.
        let importing = matches!(
            opencode_api::v1_migration_status(endpoint),
            Ok(MigrationStatus::Running)
        );
        match opencode_api::get_session(endpoint, session_id) {
            Ok(session) => return Ok(Some(session)),
            Err(error) if !error.is_not_found() => return Err(error),
            Err(_) if !importing || Instant::now() >= deadline => return Ok(None),
            Err(_) => thread::sleep(MIGRATION_POLL),
        }
    }
}

/// Michelle stores a model as `"provider/model"`; OpenCode wants the two apart,
/// plus the variant that carries reasoning effort (`low`/`high`).
fn model_ref(model: Option<&str>, reasoning_effort: Option<&str>) -> Option<ModelRef> {
    let (provider_id, id) = model?.split_once('/')?;
    (!provider_id.is_empty() && !id.is_empty()).then(|| ModelRef {
        id: id.to_owned(),
        provider_id: provider_id.to_owned(),
        variant: reasoning_effort
            .map(str::to_owned)
            .filter(|variant| !variant.is_empty()),
    })
}

/// The agent this session runs.
///
/// Michelle's access modes do not name an agent — OpenCode has no read-only product
/// mode in this tree — so the choice is the user's own preset when the service
/// still lists it as a selectable primary, and `build` otherwise.
fn resolve_agent(preset: Option<&str>, agents: &[opencode_api::AgentInfo]) -> String {
    let selectable = |name: &str| {
        agents.iter().any(|agent| {
            agent.id == name && !agent.hidden && agent.mode != opencode_api::AgentMode::Subagent
        })
    };
    match preset {
        Some(preset) if !preset.is_empty() && (agents.is_empty() || selectable(preset)) => {
            preset.to_owned()
        }
        _ => "build".to_owned(),
    }
}

/// Context-window occupancy. OpenCode reports reasoning tokens separately
/// instead of folding them into output, so leaving them out under-reports
/// every thinking model.
fn context_tokens(tokens: &TokenUsage) -> Option<u64> {
    let total = [
        tokens.input,
        tokens.output,
        tokens.reasoning,
        tokens.cache.read,
        tokens.cache.write,
    ]
    .into_iter()
    .filter(|count| count.is_finite() && *count > 0.0)
    .fold(0_u64, |total, count| total.saturating_add(count as u64));
    (total > 0).then_some(total)
}

/// Context-window occupancy for a resumed or reconnected session.
///
/// `SessionInfo.tokens` is a *lifetime* cumulative counter — `cache.read` in
/// particular only ever grows over a session, so it can run millions of tokens
/// past the model's window while the actual context is tiny. Gauge occupancy
/// from the latest assistant message's per-request token total instead, which
/// is what opencode's own context meter reads. A stale or unknown value is
/// `None`, which the meter already degrades gracefully to.
fn resumed_context_tokens(endpoint: &Endpoint, session_id: &str) -> Option<u64> {
    let Ok((messages, _)) =
        opencode_api::list_messages(endpoint, session_id, Order::Desc, Some(20), None)
    else {
        return None;
    };
    for message in messages {
        let MessageInfo::Assistant { tokens, .. } = message else {
            continue;
        };
        if let Some(tokens) = tokens
            && let Some(context_tokens) = context_tokens(&tokens)
        {
            return Some(context_tokens);
        }
    }
    None
}

/// OpenCode emits `New session - <timestamp>` before its title-generation model
/// call, and that placeholder is not a title.
fn generated_title(title: Option<&str>) -> Option<String> {
    title
        .map(str::trim)
        .filter(|title| !title.is_empty() && !title.starts_with("New session - "))
        .map(str::to_owned)
}

/// The commands a user can type. Skills are not among them: OpenCode attaches
/// a skill to a prompt as an `@` mention rather than running it as a command.
fn reported_commands(commands: Vec<opencode_api::CommandInfo>) -> Vec<ReportedCommand> {
    let mut seen = HashSet::new();
    commands
        .into_iter()
        .map(|command| ReportedCommand {
            name: command.name,
            description: command.description.unwrap_or_default(),
        })
        .filter(|command| !command.name.is_empty() && seen.insert(command.name.clone()))
        .collect()
}
