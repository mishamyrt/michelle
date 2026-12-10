//! Serial command and event handling for one OpenCode session.
mod permissions;

use permissions::{OpenCodePermissionRequest, OpenCodePermissionState, PermissionAction};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use serde_json::{Value, json};

use super::{DriverCommand, context_tokens, generated_title, model_ref, resumed_context_tokens};
use crate::driver::opencode_computer_use::OpenCodeComputerUse;
use crate::driver::{
    DriverEventSender, DriverEventSink, SessionOptions, activity, opencode_computer_use, support,
};
use crate::http_wire::Endpoint;
use crate::model::{
    ActivityKind, BackgroundWorkEvent, BackgroundWorkItem, BackgroundWorkKind,
    BackgroundWorkStatus, DriverEvent, PermissionOption, ProviderResumeCursor, RuntimeMode,
    UserInputAnswer, UserInputOption, UserInputQuestion,
};
use crate::opencode_api::{
    self, ApiError, AssistantContent, Delivery, FormAnswer, FormField, FormInfo, FormValue,
    MessageInfo, ModelRef, Order, PermissionReply, SessionOutcome, TokenUsage, ToolContent,
    ToolState,
};
use crate::opencode_service::{HubFrame, OpenCodeService};

#[cfg(test)]
mod tests;

/// How long after a reconnect a run the service's shutdown suspended may take
/// to resume. The boot that brings the service back resumes it within moments
/// (it was already active when `/api/info` first answered, live), so this
/// only bounds a run that is never coming back.
const RESUME_GRACE: Duration = Duration::from_secs(60);

/// Provider control markers, which must never reach a transcript.
///
/// `session.tool.called` carries the provider's own metadata as a SIBLING of
/// `input` (`state`), and the completion events nest it under `resultState`.
/// Verified live to hold `{itemId, reasoningEncryptedContent: <multi-KB
/// base64>}`: it is private, it is enormous, and it is not content.
///
/// The bare `state` key is deliberately absent from this list. Nothing here
/// ever hands a whole event payload to the activity layer, so a sibling
/// marker cannot leak — whereas stripping `state` recursively would blank a
/// tool argument that legitimately has a field by that name.
const PROVIDER_STATE_KEYS: [&str; 3] = ["providerState", "resultState", "providerResultState"];

/// The one thing the event decoder needs from the shared service.
///
/// A trait rather than the concrete handle so the pure-logic tests can decode
/// a whole event family without an adopted daemon; a miss already means "not
/// known yet", never "unlimited".
trait ContextWindows {
    fn context_window(&self, key: &str) -> Option<u64>;
}

impl ContextWindows for Arc<OpenCodeService> {
    fn context_window(&self, key: &str) -> Option<u64> {
        self.model_context_window(key)
    }
}

#[cfg(test)]
impl ContextWindows for HashMap<String, u64> {
    fn context_window(&self, key: &str) -> Option<u64> {
        self.get(key).copied()
    }
}

/// A streaming assistant part.
///
/// Text and reasoning share ONE ordinal namespace per assistant message, so
/// one map holding this enum is correct; two maps would let a reasoning part
/// and a text part with the same ordinal overwrite each other's repair state.
/// The accumulated text is what the reconnect gap-fill compares against, and
/// `session.*.ended` replaces it with the server's authoritative copy.
#[derive(Debug, Eq, PartialEq)]
enum PartKind {
    Text(String),
    Reasoning(String),
}

impl PartKind {
    fn new(reasoning: bool) -> Self {
        if reasoning {
            Self::Reasoning(String::new())
        } else {
            Self::Text(String::new())
        }
    }

    fn text_mut(&mut self) -> &mut String {
        match self {
            Self::Text(text) | Self::Reasoning(text) => text,
        }
    }

    fn is_reasoning(&self) -> bool {
        matches!(self, Self::Reasoning(_))
    }
}

/// One in-flight tool call. Tools carry no ordinal — they are keyed by
/// `(assistantMessageID, id)` — and they are removed only on success or
/// failure, never on `session.tool.called`, because OpenCode can still emit
/// `session.tool.progress` afterwards.
#[derive(Clone, Debug)]
struct ToolSlot {
    kind: ActivityKind,
    tool_name: Option<String>,
    title: String,
    /// `session.tool.input.delta` streams the argument object as JSON TEXT,
    /// so the title can only be upgraded once it parses.
    input_text: String,
    input: Option<Value>,
    metadata: Option<Value>,
}

/// The assistant message the provider is currently writing.
#[derive(Clone, Debug)]
struct StepState {
    message_id: String,
    #[allow(dead_code)]
    agent: Option<String>,
    /// A step can run a different model than the session (a subagent step
    /// does), so the context window is looked up from here first.
    model: Option<ModelRef>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TurnOutcome {
    success: bool,
    summary: Option<String>,
}

/// `session.execution.*` arms the outcome and then settles the turn. Settling
/// is idempotent, which is what keeps a steered turn to exactly one
/// `TurnFinished`.
#[derive(Debug, Default, Eq, PartialEq)]
enum TurnState {
    #[default]
    Idle,
    Running {
        outcome: Option<TurnOutcome>,
    },
}

/// The prompt or steer whose inbox entry has not been delivered yet.
#[derive(Clone, Debug)]
struct PendingInput {
    inbox_id: String,
    message: String,
    /// Whether a cancelled entry goes back to the app's follow-up queue: only
    /// a steer does, because a prompt is already in the transcript.
    steer: bool,
}

pub(super) struct StreamState {
    session_id: String,
    mode: RuntimeMode,
    parts: HashMap<(String, u64), PartKind>,
    tools: HashMap<(String, String), ToolSlot>,
    /// Stable placement per assistant message, so a reconnect repairs tool
    /// rows in the order they were opened rather than hash order.
    tool_order: HashMap<String, Vec<String>>,
    step: Option<StepState>,
    turn: TurnState,
    /// Three-state: pending (asked the user), responding (answered, waiting
    /// for `permission.replied`), approved (remembered wildcard rules). The
    /// dedupe is what absorbs the overlap between a snapshot and the live
    /// stream.
    permissions: OpenCodePermissionState,
    /// The forms Michelle has surfaced, with their fields: a reply must round-trip
    /// each field's own `key` rather than rely on positional answers.
    forms: HashMap<String, Vec<FormField>>,
    pending_input: Option<PendingInput>,
    /// The connection this state belongs to; a reconciliation answer from a
    /// superseded pass must not overwrite newer state.
    generation: u64,
    /// The session-level model, moved by `session.model.selected`.
    model: Option<ModelRef>,
    /// Unknown event types are dropped and counted, never fatal.
    unknown: HashMap<String, u64>,
    /// The user stopped the turn while the service was unreachable, so the
    /// interrupt never landed. A shutdown keeps the run's claim and the next
    /// boot resumes it, and that resumed run is stopped rather than shown as
    /// a turn of its own.
    stop_pending: bool,
    /// The running turn shows the "waiting for the service" row.
    reconnecting: bool,
    /// When a run the service should have resumed by now is given up on.
    resume_deadline: Option<Instant>,
}

impl StreamState {
    pub(super) fn new(
        session_id: String,
        mode: RuntimeMode,
        model: Option<ModelRef>,
        generation: u64,
    ) -> Self {
        Self {
            session_id,
            mode,
            parts: HashMap::new(),
            tools: HashMap::new(),
            tool_order: HashMap::new(),
            step: None,
            turn: TurnState::Idle,
            permissions: OpenCodePermissionState::default(),
            forms: HashMap::new(),
            pending_input: None,
            generation,
            model,
            unknown: HashMap::new(),
            stop_pending: false,
            reconnecting: false,
            resume_deadline: None,
        }
    }

    fn model_key(&self) -> Option<String> {
        self.step
            .as_ref()
            .and_then(|step| step.model.as_ref())
            .or(self.model.as_ref())
            .map(|model| format!("{}/{}", model.provider_id, model.id))
    }

    fn begin_turn(&mut self, events: &impl DriverEventSink) {
        if matches!(self.turn, TurnState::Running { .. }) {
            return;
        }
        self.turn = TurnState::Running { outcome: None };
        let _ = events.send(DriverEvent::TurnStarted);
    }

    fn arm(&mut self, success: bool, summary: Option<String>) {
        if let TurnState::Running { outcome } = &mut self.turn {
            outcome.get_or_insert(TurnOutcome { success, summary });
        }
    }

    /// The single settle point: exactly one `TurnFinished` per open turn, no
    /// matter how many execution outcomes armed it.
    fn settle(&mut self, events: &impl DriverEventSink, fallback: Option<TurnOutcome>) {
        let TurnState::Running { outcome } = std::mem::take(&mut self.turn) else {
            return;
        };
        let outcome = outcome.or(fallback).unwrap_or(TurnOutcome {
            success: true,
            summary: None,
        });
        let _ = events.send(DriverEvent::TurnFinished {
            success: outcome.success,
            summary: outcome.summary,
        });
    }

    /// Ends the turn and drops the per-turn scratch.
    ///
    /// Idempotent through [`Self::settle`], so a second execution outcome — or
    /// a `session.idle` from a build that still sends one — cannot emit a
    /// second `TurnFinished`.
    fn finish_turn(&mut self, events: &impl DriverEventSink) {
        self.drop_turn_scratch();
        self.settle(events, None);
    }

    /// Drops the open turn without a `TurnFinished`, because the app already
    /// ended it: the next prompt must open a fresh turn.
    fn abandon_turn(&mut self) {
        self.drop_turn_scratch();
        self.turn = TurnState::Idle;
    }

    fn drop_turn_scratch(&mut self) {
        self.permissions.clear_active();
        self.parts.clear();
        self.step = None;
        self.reconnecting = false;
        self.resume_deadline = None;
    }

    /// Says why a running turn went quiet: the service is gone, possibly
    /// restarting, and OpenCode resumes the run once it is back.
    fn begin_reconnecting(&mut self, events: &impl DriverEventSink) {
        if self.reconnecting || !matches!(self.turn, TurnState::Running { .. }) {
            return;
        }
        self.reconnecting = true;
        self.reconnect_row(events, false);
    }

    fn end_reconnecting(&mut self, events: &impl DriverEventSink) {
        if !std::mem::take(&mut self.reconnecting) {
            return;
        }
        self.reconnect_row(events, true);
    }

    fn reconnect_row(&self, events: &impl DriverEventSink, reconnected: bool) {
        let title = if reconnected {
            tr!(
                "activity.provider_service_reconnected",
                provider = "OpenCode"
            )
        } else {
            tr!("activity.provider_service_waiting", provider = "OpenCode")
        };
        let item = activity::tool_activity(
            // One row, upserted: every failed reconnect attempt reports again.
            Some(format!("reconnect:{}", self.session_id)),
            ActivityKind::Tool,
            title,
            None,
            None,
            None,
            false,
            reconnected,
        );
        let _ = events.send(DriverEvent::RichActivity(item));
    }
}

/// Everything the worker needs to talk back to the service and the app.
pub(super) struct Worker {
    pub(super) service: Arc<OpenCodeService>,
    pub(super) command_names: HashSet<String>,
    pub(super) events: DriverEventSender,
    pub(super) commands: Sender<DriverCommand>,
    pub(super) computer_use: Option<Arc<OpenCodeComputerUse>>,
}

impl StreamState {
    pub(super) fn run(
        mut self,
        worker: Worker,
        command_rx: crossbeam_channel::Receiver<DriverCommand>,
        frames: crossbeam_channel::Receiver<HubFrame>,
    ) {
        // The snapshot runs in the same sequential position as the
        // event loop, before a single frame is decoded. Deferring it
        // would let a concurrently decoded `session.idle` take the
        // turn flag before a pending native permission — which proves
        // the resumed turn is live — could restore it.
        self.reconcile(&worker, self.generation);
        loop {
            let resume_deadline = self
                .resume_deadline
                .map_or_else(crossbeam_channel::never, crossbeam_channel::at);
            crossbeam_channel::select! {
                recv(command_rx) -> message => {
                    let Ok(message) = message else { return };
                    if !self.handle_command(&worker, message) {
                        return;
                    }
                }
                recv(frames) -> frame => {
                    let Ok(frame) = frame else { return };
                    match frame {
                        HubFrame::Event(envelope) => self.handle_event(
                            &envelope,
                            &worker.events,
                            &worker.commands,
                            &worker.service,
                        ),
                        // Reconnection is the service's job and is
                        // already under way. A break is NEVER a
                        // process exit for an adopted daemon.
                        HubFrame::Disconnected => {
                            self.connection_lost(&worker.events);
                        }
                        HubFrame::Resync { generation } => {
                            if let Some(computer_use) = worker.computer_use.as_ref()
                                && let Err(error) = computer_use.ensure_connected()
                            {
                                let _ = worker.events.send(DriverEvent::Error(error.to_string()));
                            }
                            self.reconcile(&worker, generation);
                        }
                    }
                }
                recv(resume_deadline) -> _ => {
                    self.resume_overdue(&worker.events);
                }
            }
        }
    }

    fn submit_prompt(
        &self,
        worker: &Worker,
        endpoint: &Endpoint,
        text: &str,
        delivery: Option<Delivery>,
    ) -> Result<Option<opencode_api::InboxUser>, ApiError> {
        if let Some(computer_use) = worker.computer_use.as_ref() {
            computer_use.ensure_connected().map_err(ApiError::from)?;
        }
        if let Some((name, arguments)) = native_command_invocation(text, &worker.command_names) {
            opencode_api::command(endpoint, &self.session_id, name, arguments, delivery)
                .map(|_| None)
        } else {
            opencode_api::prompt(endpoint, &self.session_id, text, delivery).map(Some)
        }
    }

    fn handle_command(&mut self, worker: &Worker, message: DriverCommand) -> bool {
        let endpoint = worker.service.endpoint();
        let events = &worker.events;
        match message {
            DriverCommand::Prompt(text) => {
                // The user moved on; a run they stopped earlier is theirs again.
                self.stop_pending = false;
                self.begin_turn(events);
                match self.submit_prompt(worker, &endpoint, &text, None) {
                    Ok(Some(inbox)) => {
                        // Not a steer, whatever delivery the server reports: it
                        // picks `steer` for a prompt into an idle session, and a
                        // prompt must never fall back into the app's follow-up
                        // queue — the transcript already shows it.
                        self.pending_input = Some(PendingInput {
                            inbox_id: inbox.id,
                            message: text,
                            steer: false,
                        });
                    }
                    Ok(None) => self.pending_input = None,
                    Err(error) => {
                        let _ = events.send(DriverEvent::Error(tr!(
                            "errors.provider_rejected_prompt_detail",
                            provider = "OpenCode",
                            error = error
                        )));
                        // `session.idle` never arrives for a turn that never
                        // started, so settle it here instead of spinning forever.
                        self.settle(
                            events,
                            Some(TurnOutcome {
                                success: false,
                                summary: Some(tr!(
                                    "errors.provider_start_turn",
                                    provider = "OpenCode"
                                )),
                            }),
                        );
                    }
                }
            }
            DriverCommand::Steer(text) => {
                if matches!(self.turn, TurnState::Idle) {
                    let _ = events.send(DriverEvent::SteerRejected {
                        message: text,
                        reason: tr!("errors.provider_no_active_turn", provider = "OpenCode"),
                    });
                    return true;
                }
                match self.submit_prompt(worker, &endpoint, &text, Some(Delivery::Steer)) {
                    Ok(Some(inbox)) => {
                        // A server that queued the message anyway is promoted, so
                        // "steer" means the same thing on both paths.
                        if inbox.delivery != Delivery::Steer {
                            let _ = opencode_api::set_inbox_delivery(
                                &endpoint,
                                &self.session_id,
                                &inbox.id,
                                Delivery::Steer,
                            );
                        }
                        self.pending_input = Some(PendingInput {
                            inbox_id: inbox.id,
                            message: text.clone(),
                            steer: true,
                        });
                        // The inbox event is authoritative; this 2xx is only the
                        // fallback for a response Michelle never sees.
                        let _ = events.send(DriverEvent::SteerAccepted { message: text });
                    }
                    Ok(None) => {
                        let _ = events.send(DriverEvent::SteerAccepted { message: text });
                    }
                    Err(error) => {
                        let _ = events.send(DriverEvent::SteerRejected {
                            message: text,
                            reason: tr!(
                                "errors.provider_rejected_steer",
                                provider = "OpenCode",
                                error = error
                            ),
                        });
                    }
                }
            }
            DriverCommand::Cancel => {
                let interrupted = opencode_api::interrupt(&endpoint, &self.session_id);
                self.stop_turn(interrupted, events);
            }
            DriverCommand::Respond {
                request_id,
                option_id,
            } => {
                for (request_id, option_id) in self.permissions.responses(&request_id, &option_id) {
                    let reply = match option_id.as_str() {
                        "reject" => PermissionReply::Reject,
                        // Never `always`: see the module doc.
                        _ => PermissionReply::Once,
                    };
                    if let Err(error) = opencode_api::reply_permission(
                        &endpoint,
                        &self.session_id,
                        &request_id,
                        reply,
                    ) {
                        let _ = events.send(DriverEvent::Error(tr!(
                            "errors.answer_provider_permission",
                            provider = "OpenCode",
                            error = error
                        )));
                    }
                }
            }
            DriverCommand::RespondUserInput {
                request_id,
                answers,
            } => {
                let Some(fields) = self.forms.remove(&request_id) else {
                    return true;
                };
                let answer = form_answer(&fields, &answers);
                if let Err(error) =
                    opencode_api::reply_form(&endpoint, &self.session_id, &request_id, &answer)
                {
                    let _ = events.send(DriverEvent::Error(tr!(
                        "errors.answer_provider_question",
                        provider = "OpenCode",
                        error = error
                    )));
                }
            }
            DriverCommand::ApplyOptions(options, reply) => {
                let applied = self.apply_options(&endpoint, &options);
                let _ = reply.send(applied);
            }
            DriverCommand::Fork { turns, reply } => {
                let _ = reply.send(self.fork_session(&endpoint, turns));
            }
            DriverCommand::Shutdown => return false,
        }
        true
    }

    fn apply_options(&mut self, endpoint: &Endpoint, options: &SessionOptions) -> bool {
        let model = model_ref(
            options.model.as_deref(),
            options.reasoning_effort.as_deref(),
        );
        if model != self.model
            && let Some(model) = model.as_ref()
            && opencode_api::switch_model(endpoint, &self.session_id, model).is_err()
        {
            return false;
        }
        if model.is_some() {
            self.model = model;
        }
        self.mode = options.mode;
        true
    }

    /// Branches the live session by dropping its last `turns_to_remove` turns.
    ///
    /// Shared with the cold path, because a steer is a user message of its own:
    /// counting user messages as turns would fork inside a steered turn.
    fn fork_session(
        &self,
        endpoint: &Endpoint,
        turns_to_remove: usize,
    ) -> anyhow::Result<ProviderResumeCursor> {
        crate::opencode_session::fork_session_removing_turns(
            endpoint,
            &self.session_id,
            turns_to_remove,
        )
    }

    /// Repairs this session against the server after a stream break, and takes the
    /// initial snapshot when the driver starts.
    ///
    /// Deliberately append-only: the transcript rides the runtime event journal,
    /// and replacing it wholesale from `/message` would clobber every other client
    /// that already saved a projection. Full replay stays confined to the cold
    /// import path.
    fn reconcile(&mut self, worker: &Worker, generation: u64) {
        if generation < self.generation {
            return;
        }
        self.generation = generation;
        let endpoint = worker.service.endpoint();
        let events = &worker.events;

        let session = match opencode_api::get_session(&endpoint, &self.session_id) {
            Ok(session) => Some(session),
            Err(error) if error.is_not_found() => {
                // A foreign client deleting this session is authoritative.
                let _ = events.send(DriverEvent::Error(tr!(
                    "errors.provider_reported_error",
                    provider = "OpenCode"
                )));
                let _ = events.send(DriverEvent::ProcessExited);
                return;
            }
            Err(_) => None,
        };

        if let Some(session) = session.as_ref() {
            if let Some(title) = generated_title(session.title.as_deref()) {
                let _ = events.send(DriverEvent::AutoTitleUpdated(Some(title)));
            }
            if let Some(model) = session.model.clone() {
                self.model = Some(model);
            }
            let context_tokens = resumed_context_tokens(&endpoint, &self.session_id);
            let context_window = self
                .model_key()
                .and_then(|key| worker.service.model_context_window(&key));
            if context_tokens.is_some() || context_window.is_some() {
                let _ = events.send(DriverEvent::UsageUpdated {
                    context_tokens,
                    context_window,
                });
            }
        }

        // Permissions BEFORE the turn edge: a pending native request proves the
        // resumed turn is live, and the three-state dedupe absorbs the overlap
        // with frames already buffered in the hub channel.
        let mut blocked = false;
        if let Ok(pending) = opencode_api::list_permissions(&endpoint, &self.session_id) {
            blocked = !pending.is_empty();
            for request in pending {
                // `PermissionRequest` is a read type; the decoder wants the wire
                // shape, so the snapshot is re-expressed rather than re-decoded.
                let value = json!({
                    "id": request.id,
                    "action": request.action,
                    "resources": request.resources,
                    "save": request.save,
                    "message": request.message,
                });
                self.request_permission(&value, events, &worker.commands);
            }
        }
        if let Ok(forms) = opencode_api::list_forms(&endpoint, &self.session_id) {
            blocked = blocked || !forms.is_empty();
            for form in forms {
                self.surface_form(form, events);
            }
        }
        if let Ok(inbox) = opencode_api::list_inbox(&endpoint, &self.session_id) {
            let undelivered = self.pending_input.as_ref().is_some_and(|pending| {
                inbox
                    .iter()
                    .any(|entry| entry.get("id").and_then(Value::as_str) == Some(&pending.inbox_id))
            });
            if !undelivered {
                self.pending_input = None;
            }
        }

        let draining = opencode_api::active_sessions(&endpoint)
            .map(|active| active.contains(&self.session_id))
            .unwrap_or(false);
        // Before any settle: the app drops output for a turn it has ended.
        self.gap_fill(&endpoint, events);
        self.end_reconnecting(events);
        if self.stop_pending {
            if draining {
                // Resumed by the boot that brought the service back. Success
                // lands as the run's own interrupted outcome, which clears this.
                let _ = opencode_api::interrupt(&endpoint, &self.session_id);
            } else if latest_run_settled(&endpoint, &self.session_id) {
                self.stop_pending = false;
            }
        } else if draining || blocked {
            self.begin_turn(events);
        } else if matches!(self.turn, TurnState::Running { .. })
            && !latest_run_settled(&endpoint, &self.session_id)
        {
            // Suspended by a shutdown. The boot that brought the service back
            // resumes the run, which can trail this reconnect by a moment.
            self.resume_deadline = Some(Instant::now() + RESUME_GRACE);
        } else {
            let failed = session
                .as_ref()
                .and_then(|session| session.outcome)
                .is_some_and(|outcome| outcome == SessionOutcome::Failed);
            self.settle(
                events,
                Some(TurnOutcome {
                    success: !failed,
                    summary: None,
                }),
            );
        }
    }

    /// Brings the driver in line with a stop the app has already applied.
    ///
    /// A service that is down, or has no active run because its shutdown
    /// suspended it, cannot interrupt that run now. It is stopped when it next
    /// starts instead, which honours the stop, so there is nothing to report.
    /// Whenever the run did not stop here, the open turn is dropped, so the next
    /// prompt opens a turn of its own instead of vanishing into this one.
    fn stop_turn(
        &mut self,
        interrupted: opencode_api::Result<bool>,
        events: &impl DriverEventSink,
    ) {
        let report = |error: &ApiError| {
            let _ = events.send(DriverEvent::Error(tr!(
                "errors.stop_provider",
                provider = "OpenCode",
                error = error
            )));
        };
        if !matches!(self.turn, TurnState::Running { .. }) {
            if let Err(error) = &interrupted {
                report(error);
            }
            return;
        }
        let deferred = match &interrupted {
            // Its own `interrupted` outcome settles the turn.
            Ok(true) => return,
            Ok(false) => true,
            Err(error) => error.is_unavailable(),
        };
        if let Err(error) = &interrupted
            && !deferred
        {
            report(error);
        }
        self.stop_pending = deferred;
        self.abandon_turn();
    }

    /// The event stream broke. Nothing is lost yet, but a running turn says why
    /// it went quiet, and no resume is due while the service is gone.
    fn connection_lost(&mut self, events: &impl DriverEventSink) {
        self.resume_deadline = None;
        self.begin_reconnecting(events);
    }

    /// The service came back but never resumed the run its shutdown suspended,
    /// so that run is not coming: the turn ends unfinished.
    fn resume_overdue(&mut self, events: &impl DriverEventSink) {
        self.drop_turn_scratch();
        self.settle(
            events,
            Some(TurnOutcome {
                success: false,
                summary: None,
            }),
        );
    }

    /// Appends whatever the in-flight assistant message gained while the stream
    /// was down, keyed by `(assistantMessageID, ordinal)`.
    fn gap_fill(&mut self, endpoint: &Endpoint, events: &impl DriverEventSink) {
        let Some(step) = self.step.clone() else {
            return;
        };
        // The newest STEP, not the newest message: a turn that settled while the
        // stream was down ends with its `idle` marker.
        let Ok((messages, _)) =
            opencode_api::list_messages(endpoint, &self.session_id, Order::Desc, Some(4), None)
        else {
            return;
        };
        let Some((id, content)) = messages.into_iter().find_map(|message| match message {
            MessageInfo::Assistant { id, content, .. } => Some((id, content)),
            _ => None,
        }) else {
            return;
        };
        if id != step.message_id {
            return;
        }
        // The content array's own order is the ordinal namespace the events use.
        for (ordinal, part) in content.iter().enumerate() {
            let ordinal = ordinal as u64;
            match part {
                AssistantContent::Text { text, .. } => {
                    self.append_suffix(events, &id, ordinal, text, false);
                }
                AssistantContent::Reasoning { text, .. } => {
                    self.append_suffix(events, &id, ordinal, text, true);
                }
                AssistantContent::Tool {
                    id: call_id,
                    name,
                    state: tool_state,
                    ..
                } => {
                    self.repair_tool(events, &id, call_id, name, tool_state);
                }
                AssistantContent::Unknown => {}
            }
        }
    }

    fn append_suffix(
        &mut self,
        events: &impl DriverEventSink,
        message_id: &str,
        ordinal: u64,
        text: &str,
        reasoning: bool,
    ) {
        let part = self
            .parts
            .entry((message_id.to_owned(), ordinal))
            .or_insert_with(|| PartKind::new(reasoning));
        if part.is_reasoning() != reasoning {
            return;
        }
        let seen = part.text_mut();
        // Append-only. A body that does not extend what the transcript already
        // shows is a rewrite, and a rewrite is exactly what must not happen.
        let Some(suffix) = text.strip_prefix(seen.as_str()) else {
            return;
        };
        if suffix.is_empty() {
            return;
        }
        let delta = suffix.to_owned();
        seen.push_str(&delta);
        let _ = events.send(if reasoning {
            DriverEvent::ReasoningDelta(delta)
        } else {
            DriverEvent::TextDelta(delta)
        });
    }

    fn repair_tool(
        &mut self,
        events: &impl DriverEventSink,
        message_id: &str,
        call_id: &str,
        name: &str,
        tool_state: &ToolState,
    ) {
        let key = (message_id.to_owned(), call_id.to_owned());
        if !self.tools.contains_key(&key) {
            return;
        }
        let (failed, output) = match tool_state {
            ToolState::Completed { content, .. } => (false, Some(tool_content(content))),
            ToolState::Error { error, .. } => (true, Some(Value::String(error.message.clone()))),
            // Still open on the server, so there is nothing to repair.
            _ => return,
        };
        let mut slot = self.tools.remove(&key).unwrap_or_else(|| ToolSlot {
            kind: support::classify_tool(name),
            tool_name: Some(name.to_owned()),
            title: name.to_owned(),
            input_text: String::new(),
            input: None,
            metadata: None,
        });
        slot.title = activity::input_title(slot.input.as_ref()).unwrap_or(slot.title);
        emit_tool(events, call_id, &slot, output.as_ref(), failed, true);
    }

    fn handle_event(
        &mut self,
        envelope: &Value,
        events: &impl DriverEventSink,
        commands: &Sender<DriverCommand>,
        service: &impl ContextWindows,
    ) {
        let kind = envelope
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let data = envelope.get("data").unwrap_or(&Value::Null);

        match kind {
            // Turn lifecycle. The execution outcome IS the terminal event: the
            // service never publishes `session.idle` (the stream ends at
            // `session.execution.*` and nothing follows), so waiting for one left
            // every turn pinned to Working forever. `session.idle` is still
            // handled below in case a build sends it; settling is idempotent.
            "session.execution.started" => {
                if self.stop_pending {
                    // The run the user stopped while the service was down, which
                    // its next boot resumed: stop it again instead of showing it.
                    let _ = commands.send(DriverCommand::Cancel);
                    return;
                }
                self.resume_deadline = None;
                self.end_reconnecting(events);
                self.begin_turn(events);
            }
            "session.step.started" => {
                let Some(message_id) = data.get("assistantMessageID").and_then(Value::as_str)
                else {
                    return;
                };
                self.step = Some(StepState {
                    message_id: message_id.to_owned(),
                    agent: data.get("agent").and_then(Value::as_str).map(str::to_owned),
                    model: serde_json::from_value(
                        data.get("model").cloned().unwrap_or(Value::Null),
                    )
                    .ok(),
                });
            }
            "session.step.ended" => {
                self.emit_usage(data.get("tokens"), events, service);
            }
            "session.step.failed" => {
                let _ = events.send(DriverEvent::Error(error_message(data.get("error"))));
            }
            "session.execution.succeeded" => {
                self.stop_pending = false;
                self.arm(true, None);
                self.finish_turn(events);
            }
            "session.execution.failed" => {
                let message = error_message(data.get("error"));
                // A run the user already stopped has nothing left to report.
                if !std::mem::take(&mut self.stop_pending) {
                    let _ = events.send(DriverEvent::Error(message.clone()));
                }
                self.arm(false, Some(message));
                self.finish_turn(events);
            }
            "session.execution.interrupted" => {
                let reason = data
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .to_owned();
                // `shutdown` does not end the turn: the service keeps the run's
                // claim and resumes it as it boots again, writing no `idle`
                // marker in between, so OpenCode counts one turn and so must
                // Michelle. The stream breaks next, and `reconcile` picks the run up
                // after the reconnect. A user, superseded or inactivity interrupt
                // did stop the work, and says so.
                if reason == "shutdown" {
                    self.begin_reconnecting(events);
                    return;
                }
                self.stop_pending = false;
                self.arm(false, Some(reason));
                self.finish_turn(events);
            }
            // Retained for compatibility only; the service never sends this.
            // Harmless after the outcome already settled the turn.
            "session.idle" => self.finish_turn(events),

            // Streaming. Text and reasoning share one ordinal namespace.
            "session.text.started" => self.start_part(data, false),
            "session.reasoning.started" => self.start_part(data, true),
            "session.text.delta" => self.stream_delta(data, events, false),
            "session.reasoning.delta" => self.stream_delta(data, events, true),
            // Emit NOTHING: the deltas already carried this text. Re-emitting it
            // doubles every assistant paragraph. It is stored because it is the
            // authoritative body the reconnect gap-fill compares against.
            "session.text.ended" => self.end_part(data, false),
            "session.reasoning.ended" => self.end_part(data, true),

            // Tools. Keyed by `(assistantMessageID, id)`, no ordinal.
            "session.tool.input.started" => {
                let Some((key, id)) = self.tool_key(data) else {
                    return;
                };
                let name = data
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| tr!("activity.tool"));
                let slot = ToolSlot {
                    kind: support::classify_tool(&name),
                    tool_name: data.get("name").and_then(Value::as_str).map(str::to_owned),
                    title: name,
                    input_text: String::new(),
                    input: None,
                    metadata: None,
                };
                self.tool_order
                    .entry(key.0.clone())
                    .or_default()
                    .push(id.clone());
                // Emit at once so the row appears while the arguments stream.
                emit_tool(events, &id, &slot, None, false, false);
                self.tools.insert(key, slot);
            }
            "session.tool.input.delta" => {
                let Some((key, id)) = self.tool_key(data) else {
                    return;
                };
                let Some(delta) = data.get("delta").and_then(Value::as_str) else {
                    return;
                };
                let Some(slot) = self.tools.get_mut(&key) else {
                    return;
                };
                slot.input_text.push_str(delta);
                let Ok(mut input) = serde_json::from_str::<Value>(&slot.input_text) else {
                    return;
                };
                strip_provider_state(&mut input);
                let title = activity::input_title(Some(&input));
                slot.input = Some(input);
                // Only a title change is worth another row; a row per delta would
                // be a transcript update at token rate.
                if let Some(title) = title.filter(|title| *title != slot.title) {
                    slot.title = title;
                    let slot = slot.clone();
                    emit_tool(events, &id, &slot, None, false, false);
                }
            }
            "session.tool.called" => {
                let Some((key, id)) = self.tool_key(data) else {
                    return;
                };
                let Some(slot) = self.tools.get_mut(&key) else {
                    return;
                };
                if let Some(input) = stripped(data.get("input")) {
                    slot.title = activity::input_title(Some(&input)).unwrap_or(slot.title.clone());
                    slot.input = Some(input);
                }
                // `executed: false` means produced-but-not-run — a denied or
                // interrupted call — and must never render as a completed one.
                let slot = slot.clone();
                emit_tool(events, &id, &slot, None, false, false);
            }
            "session.tool.progress" => {
                let Some((key, id)) = self.tool_key(data) else {
                    return;
                };
                let Some(slot) = self.tools.get_mut(&key) else {
                    return;
                };
                slot.metadata = stripped(data.get("metadata"));
                let slot = slot.clone();
                let metadata = slot.metadata.clone();
                // This is what makes a long bash or grep visibly alive instead of
                // a frozen row.
                emit_tool(events, &id, &slot, metadata.as_ref(), false, false);
            }
            "session.tool.success" => self.complete_tool(data, events, false),
            "session.tool.failed" => self.complete_tool(data, events, true),

            // Inbox and steering.
            // Every inbox event names its entry `inboxID`; only the prompt answer
            // calls it `id`.
            "session.inbox.enqueued" => {
                let Some(id) = data.get("inboxID").and_then(Value::as_str) else {
                    return;
                };
                let Some(pending) = self.pending_input.as_mut() else {
                    return;
                };
                if pending.inbox_id.is_empty() {
                    pending.inbox_id = id.to_owned();
                }
            }
            "session.inbox.delivered" => {
                if self.pending_input.as_ref().is_some_and(|pending| {
                    Some(pending.inbox_id.as_str()) == data.get("inboxID").and_then(Value::as_str)
                }) {
                    self.pending_input = None;
                }
            }
            // Another client cancelled the entry, or a move dropped it.
            "session.inbox.cancelled" => {
                let Some(pending) = self.pending_input.as_ref() else {
                    return;
                };
                if Some(pending.inbox_id.as_str()) != data.get("inboxID").and_then(Value::as_str) {
                    return;
                }
                // The app falls back to its own follow-up queue.
                if pending.steer {
                    let _ = events.send(DriverEvent::SteerRejected {
                        message: pending.message.clone(),
                        reason: tr!("errors.provider_rejected_prompt", provider = "OpenCode"),
                    });
                }
                self.pending_input = None;
            }

            // Permissions.
            "permission.asked" => self.request_permission(data, events, commands),
            // NAME ASYMMETRY: `asked` puts the id at `data.id`, `replied` calls it
            // `data.requestID`, and the reply path takes the `asked` id.
            "permission.replied" | "permission.rejected" => {
                if let Some(request_id) = data
                    .get("requestID")
                    .or_else(|| data.get("id"))
                    .and_then(Value::as_str)
                {
                    self.permissions.acknowledge(request_id);
                }
            }

            // Forms. NEVER auto-cancelled: that would silently destroy a
            // structured question the agent is blocked on.
            "form.created" => {
                let Ok(form) = serde_json::from_value::<FormInfo>(
                    data.get("form").cloned().unwrap_or(Value::Null),
                ) else {
                    return;
                };
                self.surface_form(form, events);
            }
            "form.replied" | "form.cancelled" => {
                if let Some(id) = data.get("id").and_then(Value::as_str) {
                    self.forms.remove(id);
                }
            }

            // Session level.
            // The session's LIFETIME cumulative token counter (`cache.read` never
            // shrinks) can run far past the model's window while the actual context
            // is small, so this is deliberately NOT a context-occupancy source.
            // Occupancy comes from per-step `session.step.ended` tokens above,
            // which reflect the actual request. Keep the arm so the event is
            // acknowledged rather than recorded as unknown.
            "session.usage.updated" => {}
            "session.renamed" => {
                if let Some(title) = generated_title(data.get("title").and_then(Value::as_str)) {
                    let _ = events.send(DriverEvent::AutoTitleUpdated(Some(title)));
                }
            }
            "session.agent.selected" => {
                let _ = events.send(DriverEvent::AgentPresetSelected(
                    data.get("agent").and_then(Value::as_str).map(str::to_owned),
                ));
            }
            "session.model.selected" => {
                if let Ok(model) = serde_json::from_value::<ModelRef>(
                    data.get("model").cloned().unwrap_or(Value::Null),
                ) {
                    self.model = Some(model);
                }
            }
            "session.status" | "session.retry.scheduled" => self.retry_activity(kind, data, events),
            "session.shell.started" => shell_work(data, events, true),
            "session.shell.ended" => shell_work(data, events, false),
            // Compaction deltas carry NO `assistantMessageID` and NO ordinal, so
            // routing them as a `TextDelta` would drop the compaction summary
            // inside the assistant's own reply. One row keyed on the session.
            "session.compaction.started" => self.compaction_activity(events, None, false, false),
            "session.compaction.delta" => self.compaction_activity(
                events,
                data.get("text").and_then(Value::as_str),
                false,
                false,
            ),
            "session.compaction.ended" => self.compaction_activity(events, None, true, false),
            "session.compaction.failed" => self.compaction_activity(events, None, true, true),
            // Activities, never user messages: a synthetic note is the harness
            // talking to the model, not the user.
            "session.synthetic" => {
                let title = data
                    .get("description")
                    .or_else(|| data.get("text"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| tr!("activity.activity"));
                let item = activity::tool_activity(
                    data.get("id").and_then(Value::as_str).map(str::to_owned),
                    ActivityKind::Tool,
                    title,
                    None,
                    data.get("text"),
                    None,
                    false,
                    true,
                );
                let _ = events.send(DriverEvent::RichActivity(item));
            }
            "session.skill.activated" => {
                let title = data
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| tr!("activity.activity"));
                let item = activity::tool_activity(
                    data.get("id").and_then(Value::as_str).map(str::to_owned),
                    ActivityKind::Tool,
                    title,
                    None,
                    data.get("text"),
                    None,
                    false,
                    true,
                );
                let _ = events.send(DriverEvent::RichActivity(item));
            }
            // Driver state only: the revert edge is what the rollback path reads,
            // and it is not transcript content.
            "session.revert.staged" | "session.revert.cleared" | "session.revert.committed" => {}
            "session.deleted" => {
                let _ = events.send(DriverEvent::Error(tr!(
                    "errors.provider_reported_error",
                    provider = "OpenCode"
                )));
                // Terminal, and always last: the runtime is not reinserted after
                // it.
                let _ = events.send(DriverEvent::ProcessExited);
            }

            _ if is_ignored(kind) => {}
            // Tolerant by requirement: three weeks of upstream churn renamed a
            // whole event family, and an unknown type must never be fatal.
            unknown => {
                *self.unknown.entry(unknown.to_owned()).or_default() += 1;
            }
        }
    }

    fn emit_usage(
        &self,
        tokens: Option<&Value>,
        events: &impl DriverEventSink,
        service: &impl ContextWindows,
    ) {
        let context_tokens = tokens
            .cloned()
            .and_then(|tokens| serde_json::from_value::<TokenUsage>(tokens).ok())
            .as_ref()
            .and_then(context_tokens);
        let context_window = self
            .model_key()
            .and_then(|key| service.context_window(&key));
        if context_tokens.is_none() && context_window.is_none() {
            return;
        }
        let _ = events.send(DriverEvent::UsageUpdated {
            context_tokens,
            context_window,
        });
    }

    fn part_key(&self, data: &Value) -> Option<(String, u64)> {
        let message_id = data
            .get("assistantMessageID")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.step.as_ref().map(|step| step.message_id.clone()))?;
        let ordinal = data.get("ordinal").and_then(Value::as_u64).unwrap_or(0);
        Some((message_id, ordinal))
    }

    fn tool_key(&self, data: &Value) -> Option<((String, String), String)> {
        let message_id = data
            .get("assistantMessageID")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| self.step.as_ref().map(|step| step.message_id.clone()))?;
        let id = data.get("id").and_then(Value::as_str)?.to_owned();
        Some(((message_id, id.clone()), id))
    }

    fn start_part(&mut self, data: &Value, reasoning: bool) {
        let Some(key) = self.part_key(data) else {
            return;
        };
        self.parts.insert(key, PartKind::new(reasoning));
    }

    fn stream_delta(&mut self, data: &Value, events: &impl DriverEventSink, reasoning: bool) {
        let Some(delta) = data.get("delta").and_then(Value::as_str) else {
            return;
        };
        if delta.is_empty() {
            return;
        }
        if let Some(key) = self.part_key(data) {
            self.parts
                .entry(key)
                .or_insert_with(|| PartKind::new(reasoning))
                .text_mut()
                .push_str(delta);
        }
        let _ = events.send(if reasoning {
            DriverEvent::ReasoningDelta(delta.to_owned())
        } else {
            DriverEvent::TextDelta(delta.to_owned())
        });
    }

    fn end_part(&mut self, data: &Value, reasoning: bool) {
        let Some(key) = self.part_key(data) else {
            return;
        };
        let Some(text) = data.get("text").and_then(Value::as_str) else {
            return;
        };
        let part = self
            .parts
            .entry(key)
            .or_insert_with(|| PartKind::new(reasoning));
        *part.text_mut() = text.to_owned();
    }

    fn complete_tool(&mut self, data: &Value, events: &impl DriverEventSink, failed: bool) {
        let Some((key, id)) = self.tool_key(data) else {
            return;
        };
        // Removed ONLY here: OpenCode can still emit `session.tool.progress`
        // after `called`, so removing on `called` would strand every later update.
        let Some(mut slot) = self.tools.remove(&key) else {
            return;
        };
        if let Some(metadata) = stripped(data.get("metadata")) {
            slot.metadata = Some(metadata);
        }
        let output = if failed {
            stripped(data.get("error")).or_else(|| stripped(data.get("content")))
        } else {
            stripped(data.get("content"))
        };
        emit_tool(events, &id, &slot, output.as_ref(), failed, true);
    }

    /// `session.status` nests its state under `status` (`{type: "retry",
    /// message, action?}`), while `session.retry.scheduled` carries the failure
    /// that caused the retry as `error`.
    fn retry_activity(&self, kind: &str, data: &Value, events: &impl DriverEventSink) {
        let retry = if kind == "session.status" {
            match data.get("status") {
                Some(status) if status.get("type").and_then(Value::as_str) == Some("retry") => {
                    status
                }
                _ => return,
            }
        } else {
            data
        };
        let title = retry
            .pointer("/action/title")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| tr!("activity.provider_retrying"));
        // The reason travels as TEXT, never as colour alone.
        let detail = retry
            .pointer("/action/message")
            .or_else(|| retry.get("message"))
            .or_else(|| retry.pointer("/error/message"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let detail = detail.map(Value::String);
        let item = activity::tool_activity(
            // One row, upserted: a retry that escalates must not stack rows.
            Some(format!("retry:{}", self.session_id)),
            ActivityKind::Tool,
            title,
            None,
            detail.as_ref(),
            None,
            false,
            false,
        );
        let _ = events.send(DriverEvent::RichActivity(item));
    }

    fn compaction_activity(
        &self,
        events: &impl DriverEventSink,
        delta: Option<&str>,
        complete: bool,
        failed: bool,
    ) {
        let title = if failed {
            tr!("activity.compaction_failed")
        } else if complete {
            tr!("activity.compacted_context")
        } else {
            tr!("activity.compacting_context")
        };
        let delta = delta.map(|delta| Value::String(delta.to_owned()));
        let item = activity::tool_activity(
            Some(format!("compaction:{}", self.session_id)),
            ActivityKind::Tool,
            title,
            None,
            delta.as_ref(),
            None,
            failed,
            complete,
        );
        let _ = events.send(DriverEvent::RichActivity(item));
    }

    fn surface_form(&mut self, form: FormInfo, events: &impl DriverEventSink) {
        if self.forms.contains_key(&form.id) {
            return;
        }
        let questions = form_questions(&form);
        if questions.is_empty() {
            return;
        }
        self.forms.insert(form.id.clone(), form.fields);
        let _ = events.send(DriverEvent::UserInputRequested {
            request_id: form.id,
            questions,
        });
    }

    fn request_permission(
        &mut self,
        data: &Value,
        events: &impl DriverEventSink,
        commands: &Sender<DriverCommand>,
    ) {
        // `permission.asked` puts the id at `data.id`, and that is the id the
        // reply path takes. `data.source` links the card to the exact tool row,
        // which the driver event has no field for yet.
        let Some(request_id) = data.get("id").and_then(Value::as_str) else {
            return;
        };
        let strings = |name: &str| {
            data.get(name)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let request = OpenCodePermissionRequest {
            permission: data
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            patterns: strings("resources"),
            always: strings("save"),
        };

        match self.permissions.record(
            request_id,
            &request,
            auto_replies(self.mode, &request.permission),
        ) {
            PermissionAction::Ignore => return,
            PermissionAction::ReplyOnce => {
                // Post back through the worker channel so a slow reply
                // cannot stall decoding the frames behind it.
                let _ = commands.send(DriverCommand::Respond {
                    request_id: request_id.to_owned(),
                    option_id: "once".into(),
                });
                return;
            }
            PermissionAction::Prompt => {}
        }

        let action = if request.permission.is_empty() {
            tr!("permission.run_a_tool_lower")
        } else {
            request.permission.clone()
        };
        let resources = (!request.patterns.is_empty()).then(|| request.patterns.join(", "));
        let _ = events.send(DriverEvent::Permission {
            request_id: request_id.to_owned(),
            title: resources.clone().unwrap_or_else(|| {
                tr!(
                    "permission.allow_named_permission",
                    permission = action.as_str()
                )
            }),
            detail: data
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| match resources {
                    Some(_) => tr!(
                        "permission.agent_asks_for_named_permission",
                        permission = action.as_str()
                    ),
                    None => tr!("permission.agent_asks_for_permission"),
                }),
            options: vec![
                PermissionOption {
                    id: "once".into(),
                    label: tr!("permission.allow_once"),
                    allow: true,
                },
                PermissionOption {
                    id: "always".into(),
                    label: tr!("permission.always_allow"),
                    allow: true,
                },
                PermissionOption {
                    id: "reject".into(),
                    label: tr!("common.deny"),
                    allow: false,
                },
            ],
        });
    }
}

fn strip_provider_state(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|key, _| !PROVIDER_STATE_KEYS.contains(&key.as_str()));
            for nested in object.values_mut() {
                strip_provider_state(nested);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_provider_state(item);
            }
        }
        _ => {}
    }
}

fn stripped(value: Option<&Value>) -> Option<Value> {
    let mut value = value.filter(|value| !value.is_null()).cloned()?;
    strip_provider_state(&mut value);
    Some(value)
}

/// Michelle's access mode, applied locally.
///
/// What reaches Michelle is whatever the resolved agent's own rules mark `ask`;
/// the mode only decides who answers. Nothing is ever saved to
/// `/api/permission/saved`, a GLOBAL store shared with the user's own
/// terminal.
fn auto_replies(mode: RuntimeMode, action: &str) -> bool {
    match mode {
        RuntimeMode::Ask => false,
        RuntimeMode::AutoAcceptEdits => matches!(action, "edit" | "write" | "patch"),
        RuntimeMode::Auto | RuntimeMode::FullAccess => true,
    }
}

fn native_command_invocation<'a>(
    text: &'a str,
    commands: &HashSet<String>,
) -> Option<(&'a str, &'a str)> {
    let invocation = text.strip_prefix('/')?;
    let (name, arguments) = invocation
        .split_once(char::is_whitespace)
        .unwrap_or((invocation, ""));
    commands.contains(name).then(|| (name, arguments.trim()))
}

/// Whether the session's latest run has ended, read from its transcript.
///
/// The service exposes no "suspended" state: a run its shutdown interrupted
/// is neither active nor ended until the next boot resumes it. What tells the
/// two apart is OpenCode's own turn delimiter, the `idle` marker every ending
/// writes. An unreadable transcript counts as ended, which settles the turn.
fn latest_run_settled(endpoint: &Endpoint, session_id: &str) -> bool {
    opencode_api::list_messages(endpoint, session_id, Order::Desc, Some(20), None)
        .map_or(true, |(messages, _)| run_settled(&messages))
}

/// Whether an `idle` marker follows the newest prompt and step, newest first.
/// Only those two count: a model switch, an instructions update or a restart
/// notice can land after the marker without starting a run.
fn run_settled(newest_first: &[MessageInfo]) -> bool {
    newest_first
        .iter()
        .find_map(|message| match message {
            MessageInfo::Idle { .. } => Some(true),
            MessageInfo::User { .. } | MessageInfo::Assistant { .. } => Some(false),
            _ => None,
        })
        .unwrap_or(true)
}

/// Flattens a completed tool's content blocks into the shape the shared
/// normalizer already knows how to render and harvest images from.
fn tool_content(content: &[ToolContent]) -> Value {
    Value::Array(
        content
            .iter()
            .filter_map(|item| match item {
                ToolContent::Text { text } => Some(json!({"type": "text", "text": text})),
                ToolContent::File { uri, mime, name } => {
                    Some(json!({"type": "file", "url": uri, "mime": mime, "name": name}))
                }
                ToolContent::Unknown => None,
            })
            .collect(),
    )
}

/// Event families that are known and deliberately dropped.
///
/// Deny-by-default: the union has 88 members and the stream is shared with
/// the user's own terminal, so nothing unattributable may reach a transcript.
/// Note that top-level `shell.*` belongs to `/api/shell` and has no session
/// id at all — it is not `session.shell.*`.
fn is_ignored(kind: &str) -> bool {
    const PREFIXES: [&str; 13] = [
        "tui.",
        "pty.",
        "mcp.",
        "installation.",
        "vcs.",
        "plugin.",
        "integration.",
        "credential.",
        "reference.",
        "websearch.",
        "shell.",
        "project.",
        "lsp.",
    ];
    const EXACT: [&str; 14] = [
        "server.connected",
        "filesystem.changed",
        "location.shutdown",
        "model.updated",
        "provider.updated",
        "agent.updated",
        "command.updated",
        "skill.updated",
        "config.updated",
        "models-dev.refreshed",
        "session.created",
        "session.viewed",
        "session.moved",
        "session.forked",
    ];
    const UNINTERESTING: [&str; 7] = [
        "session.instructions.updated",
        "session.metadata.updated",
        "session.permissions",
        "session.step.streamed",
        // The input object is already complete on `session.tool.called`.
        "session.tool.input.ended",
        "session.inbox.delivery.changed",
        // Durable-union only; it can never arrive on the live stream.
        "session.usage.recorded",
    ];
    PREFIXES.iter().any(|prefix| kind.starts_with(prefix))
        || EXACT.contains(&kind)
        || UNINTERESTING.contains(&kind)
}

fn error_message(error: Option<&Value>) -> String {
    error
        .and_then(|error| {
            error
                .get("message")
                .and_then(Value::as_str)
                .or_else(|| error.as_str())
        })
        .map(str::to_owned)
        .unwrap_or_else(|| tr!("errors.provider_reported_error", provider = "OpenCode"))
}

/// Every tool row goes through the shared normalizer, so the 16 000-character
/// truncation, image harvesting and file-change precomputation are identical
/// to every other provider. Never hand-roll an `ActivityItem` here.
fn emit_tool(
    events: &impl DriverEventSink,
    id: &str,
    slot: &ToolSlot,
    output: Option<&Value>,
    failed: bool,
    complete: bool,
) {
    let mut item = activity::tool_activity(
        Some(id.to_owned()),
        slot.kind,
        slot.title.clone(),
        slot.input.as_ref(),
        output,
        slot.metadata.as_ref(),
        failed,
        complete,
    )
    .with_tool_name(slot.tool_name.as_deref());
    if let Some((server, tool)) = slot
        .tool_name
        .as_deref()
        .and_then(opencode_computer_use::tool_identity)
    {
        item = item
            .with_tool_name(Some(tool))
            .with_mcp_server(Some(server));
    }
    let _ = events.send(DriverEvent::RichActivity(item));
}

/// Session-level work that outlives the turn which created it.
///
/// Deliberately `BackgroundWork` rather than a transcript activity: it
/// bypasses `accepts_turn_output` so a detached shell survives a settled turn.
fn shell_work(data: &Value, events: &impl DriverEventSink, running: bool) {
    let shell = data.get("shell").unwrap_or(&Value::Null);
    let Some(id) = shell.get("id").and_then(Value::as_str) else {
        return;
    };
    let command = shell
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let status = match (running, shell.get("status").and_then(Value::as_str)) {
        (true, _) => BackgroundWorkStatus::Running,
        (false, Some("killed")) => BackgroundWorkStatus::Stopped,
        (false, Some("timeout")) => BackgroundWorkStatus::Failed,
        (false, _) => BackgroundWorkStatus::Completed,
    };
    let mut item = BackgroundWorkItem::new(
        BackgroundWorkKind::Process,
        id,
        command
            .clone()
            .unwrap_or_else(|| tr!("activity.background_shell")),
        status,
    );
    item.background = true;
    item.command = command;
    item.control_id = Some(id.to_owned());
    item.output = shell
        .pointer("/output/output")
        .and_then(Value::as_str)
        .map(str::to_owned);
    item.output_truncated = shell
        .pointer("/output/truncated")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    item.exit_code = shell
        .get("exit")
        .and_then(Value::as_i64)
        .and_then(|exit| i32::try_from(exit).ok());
    let _ = events.send(DriverEvent::BackgroundWork(BackgroundWorkEvent::Upsert(
        Box::new(item),
    )));
}

/// One `Form.Field` becomes one question, keyed by the field's own `key` so
/// the answer round-trips instead of relying on positional order.
fn form_questions(form: &FormInfo) -> Vec<UserInputQuestion> {
    form.fields
        .iter()
        .filter_map(|field| {
            let (key, title, options, multi_select, note) = match field {
                FormField::String {
                    key,
                    title,
                    options,
                    ..
                } => (key, title.clone(), options.clone(), false, None),
                FormField::Number { key, title, .. }
                | FormField::Integer { key, title, .. }
                | FormField::Boolean { key, title, .. } => (key, title.clone(), None, false, None),
                FormField::Multiselect {
                    key,
                    title,
                    options,
                    ..
                } => (key, title.clone(), Some(options.clone()), true, None),
                // Read-only in the first cut: the URL is the whole content.
                FormField::External {
                    key, title, url, ..
                } => (key, title.clone(), None, false, Some(url.clone())),
                FormField::Unknown => return None,
            };
            let header = title
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| key.clone());
            let question = note.unwrap_or_else(|| {
                let title = form.title.trim();
                if title.is_empty() {
                    header.clone()
                } else {
                    title.to_owned()
                }
            });
            Some(UserInputQuestion {
                id: key.clone(),
                header,
                question,
                options: options
                    .into_iter()
                    .flatten()
                    .map(|option| UserInputOption {
                        label: option.label,
                        description: option.description,
                    })
                    .collect(),
                multi_select,
            })
        })
        .collect()
}

fn form_answer(fields: &[FormField], answers: &[UserInputAnswer]) -> FormAnswer {
    let mut answer = FormAnswer::new();
    for field in fields {
        let Some(key) = field_key(field) else {
            continue;
        };
        let Some(given) = answers
            .iter()
            .find(|answer| answer.question_id == key)
            .map(|answer| answer.answers.as_slice())
        else {
            continue;
        };
        // The card carries option LABELS; the server wants option values.
        let resolve = |value: &String| -> String {
            field_options(field)
                .iter()
                .find(|option| &option.label == value)
                .map(|option| option.value.clone())
                .unwrap_or_else(|| value.clone())
        };
        let value = match field {
            FormField::Multiselect { .. } => {
                FormValue::List(given.iter().map(resolve).collect::<Vec<_>>())
            }
            FormField::Boolean { .. } => FormValue::Bool(matches!(
                given.first().map(String::as_str),
                Some("true" | "yes" | "1")
            )),
            FormField::Number { .. } | FormField::Integer { .. } => given
                .first()
                .and_then(|value| value.parse::<f64>().ok())
                .map(FormValue::Number)
                .unwrap_or_else(|| FormValue::Text(given.first().cloned().unwrap_or_default())),
            _ => FormValue::Text(given.first().map(resolve).unwrap_or_default()),
        };
        answer.insert(key.to_owned(), value);
    }
    answer
}

fn field_key(field: &FormField) -> Option<&str> {
    match field {
        FormField::String { key, .. }
        | FormField::Number { key, .. }
        | FormField::Integer { key, .. }
        | FormField::Boolean { key, .. }
        | FormField::Multiselect { key, .. }
        | FormField::External { key, .. } => Some(key),
        FormField::Unknown => None,
    }
}

fn field_options(field: &FormField) -> &[opencode_api::FormOption] {
    match field {
        FormField::String { options, .. } => options.as_deref().unwrap_or_default(),
        FormField::Multiselect { options, .. } => options,
        _ => &[],
    }
}
