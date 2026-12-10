use super::super::{
    DriverControl, DriverStartOptions, OpenCodeDriver, opencode_service, reported_commands,
    resolve_agent, resumed_session,
};
use super::*;

use std::thread;

use anyhow::anyhow;

use crossbeam_channel::{Receiver, unbounded};
use uuid::Uuid;

struct Harness {
    events: Sender<DriverEvent>,
    seen: Receiver<DriverEvent>,
    commands: Sender<DriverCommand>,
    issued: Receiver<DriverCommand>,
    windows: HashMap<String, u64>,
    state: StreamState,
}

impl Harness {
    fn new(mode: RuntimeMode) -> Self {
        let (events, seen) = unbounded();
        let (commands, issued) = unbounded();
        Self {
            events,
            seen,
            commands,
            issued,
            windows: HashMap::new(),
            state: StreamState::new("ses_1".into(), mode, None, 0),
        }
    }

    fn feed(&mut self, event: Value) {
        self.state
            .handle_event(&event, &self.events, &self.commands, &self.windows);
    }

    fn drain(&self) -> Vec<DriverEvent> {
        self.seen.try_iter().collect()
    }
}

/// Answers each request with the next canned response, in order, and
/// reports how many it served. A request that never comes ends the server
/// after a few seconds rather than hanging the test.
fn canned_service(responses: Vec<(u16, Value)>) -> (Endpoint, thread::JoinHandle<usize>) {
    use std::io::{BufRead as _, Read as _, Write as _};

    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = Endpoint::local(listener.local_addr().unwrap().port());
    let server = thread::spawn(move || {
        let mut served = 0;
        for (status, body) in responses {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(_) if std::time::Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return served,
                }
            };
            socket.set_nonblocking(false).unwrap();
            let mut input = std::io::BufReader::new(&mut socket);
            let mut length = 0;
            loop {
                let mut line = String::new();
                input.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            input.read_exact(&mut vec![0; length]).unwrap();
            let body = body.to_string();
            write!(
                socket,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            served += 1;
        }
        served
    });
    (endpoint, server)
}

fn session_info(id: &str) -> Value {
    json!({"data": {
        "id": id,
        "projectID": "prj",
        "cost": 0,
        "tokens": {"input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0}},
        "time": {"created": 1.0, "updated": 1.0},
        "location": {"directory": "/work"},
    }})
}

/// A session the OpenCode 1 import has not reached yet reads as missing.
/// The resume waits for it instead of starting an empty session under
/// the same id.
#[test]
fn a_resume_waits_for_the_opencode_one_import_to_reach_its_session() {
    let missing = json!({"_tag": "SessionNotFoundError", "message": "Session not found"});
    let (endpoint, server) = canned_service(vec![
        (
            200,
            json!({"status": "running", "progress": {"label": "Migrating sessions"}}),
        ),
        (404, missing),
        (
            200,
            json!({"status": "running", "progress": {"label": "Migrating sessions"}}),
        ),
        (200, session_info("ses_v1")),
    ]);
    let session = resumed_session(&endpoint, "ses_v1").unwrap();
    assert_eq!(session.map(|session| session.id).as_deref(), Some("ses_v1"));
    assert_eq!(server.join().unwrap(), 4);
}

/// Once nothing is importing, a missing session is gone for good.
#[test]
fn a_resume_without_an_import_gives_up_on_a_missing_session_at_once() {
    let missing = json!({"_tag": "SessionNotFoundError", "message": "Session not found"});
    let (endpoint, server) =
        canned_service(vec![(200, json!({"status": "completed"})), (404, missing)]);
    assert!(resumed_session(&endpoint, "ses_gone").unwrap().is_none());
    assert_eq!(server.join().unwrap(), 2);
}

/// A turn that settles while the stream is down ends with its `idle`
/// marker, and the final step's missing tail must still be repaired.
#[test]
fn a_reconnect_repairs_the_final_step_behind_its_idle_marker() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    for event in [
        json!({"type": "session.execution.started", "data": {"sessionID": "ses_1"}}),
        step_started("msg_1"),
        json!({"type": "session.text.started", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0}}),
        json!({"type": "session.text.delta", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "Hello"}}),
    ] {
        harness.feed(event);
    }
    harness.drain();
    let (endpoint, server) = canned_service(vec![(
        200,
        json!({"data": [
            {"id": "msg_idle", "type": "idle", "time": {"created": 3.0}, "outcome": "succeeded"},
            {
                "id": "msg_1", "type": "assistant",
                "time": {"created": 1.0, "streamed": 2.0, "completed": 2.0},
                "agent": "build",
                "model": {"id": "claude-sonnet-4-5", "providerID": "anthropic"},
                "content": [{"type": "text", "text": "Hello, world."}],
                "finish": "stop",
            },
        ]}),
    )]);

    harness.state.gap_fill(&endpoint, &harness.events);

    assert_eq!(server.join().unwrap(), 1);
    let seen = harness.drain();
    assert!(
        matches!(seen.as_slice(), [DriverEvent::TextDelta(text)] if text == ", world."),
        "{seen:?}"
    );
}

fn step_started(message_id: &str) -> Value {
    json!({
        "type": "session.step.started",
        "data": {
            "sessionID": "ses_1",
            "assistantMessageID": message_id,
            "agent": "build",
            "model": {"id": "claude-sonnet-4-5", "providerID": "anthropic"}
        }
    })
}

/// The regression that shipped: the service emits NO `session.idle`, so
/// a driver that settles only there leaves every finished turn stuck on
/// "Working" forever. Captured live, the terminal frame is
/// `session.execution.*` and nothing follows it.
#[test]
fn turn_settles_without_any_session_idle() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    for event in [
        json!({"type": "session.execution.started", "data": {"sessionID": "ses_1"}}),
        step_started("msg_1"),
        json!({"type": "session.text.delta", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "ok"}}),
        json!({"type": "session.execution.succeeded", "data": {"sessionID": "ses_1"}}),
    ] {
        harness.feed(event);
    }
    let seen = harness.drain();
    assert!(
        seen.iter()
            .any(|event| matches!(event, DriverEvent::TurnFinished { success: true, .. })),
        "execution.succeeded must settle the turn on its own: {seen:?}"
    );
}

/// The exact frame sequence captured from the live service for a turn that
/// failed on provider auth. It must settle too, or a failed turn hangs.
#[test]
fn live_failure_frame_sequence_settles_the_turn() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    let error = json!({"type": "provider.auth", "message": "Insufficient balance.", "status": 401});
    for event in [
        json!({"type": "session.inbox.enqueued", "data": {"sessionID": "ses_1"}}),
        json!({"type": "session.execution.started", "data": {"sessionID": "ses_1"}}),
        json!({"type": "session.instructions.updated", "data": {"sessionID": "ses_1"}}),
        json!({"type": "session.inbox.delivered", "data": {"sessionID": "ses_1"}}),
        step_started("msg_1"),
        json!({"type": "session.step.failed", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "error": error}}),
        json!({"type": "session.execution.failed", "data": {"sessionID": "ses_1", "error": error}}),
    ] {
        harness.feed(event);
    }
    let seen = harness.drain();
    let finished: Vec<_> = seen
        .iter()
        .filter(|event| matches!(event, DriverEvent::TurnFinished { .. }))
        .collect();
    assert_eq!(finished.len(), 1, "exactly one TurnFinished: {seen:?}");
    assert!(matches!(
        finished[0],
        DriverEvent::TurnFinished { success: false, .. }
    ));
}

/// Walks one whole turn across every streaming family and proves the
/// single settle point: two `session.execution.*` outcomes and a repeated
/// `session.idle` still produce exactly one `TurnFinished`.
#[test]
fn streams_text_reasoning_and_tools_then_settles_exactly_once() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    for event in [
        json!({"type": "session.execution.started", "data": {"sessionID": "ses_1"}}),
        step_started("msg_1"),
        json!({"type": "session.reasoning.started", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0}}),
        json!({"type": "session.reasoning.delta", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "thinking"}}),
        json!({"type": "session.reasoning.ended", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "text": "thinking"}}),
        json!({"type": "session.text.started", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 1}}),
        json!({"type": "session.text.delta", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 1, "delta": "OK"}}),
        // Emits NOTHING: re-emitting the body would double the paragraph.
        json!({"type": "session.text.ended", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 1, "text": "OK"}}),
        json!({"type": "session.tool.input.started", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "call_1", "name": "read"}}),
        json!({"type": "session.tool.called", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "call_1", "input": {"filePath": "a.txt"}, "executed": true, "state": {"reasoningEncryptedContent": "SECRET"}}}),
        json!({"type": "session.tool.success", "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "call_1", "content": [{"type": "text", "text": "contents"}], "metadata": {"resultState": {"reasoningEncryptedContent": "SECRET"}}}}),
        json!({"type": "session.execution.succeeded", "data": {"sessionID": "ses_1"}}),
        json!({"type": "session.idle", "data": {"sessionID": "ses_1"}}),
        json!({"type": "session.idle", "data": {"sessionID": "ses_1"}}),
    ] {
        harness.feed(event);
    }

    let seen = harness.drain();
    assert!(matches!(&seen[0], DriverEvent::TurnStarted));
    assert!(matches!(&seen[1], DriverEvent::ReasoningDelta(text) if text == "thinking"));
    assert!(matches!(&seen[2], DriverEvent::TextDelta(text) if text == "OK"));
    assert!(matches!(&seen[3], DriverEvent::RichActivity(item)
        if item.kind == ActivityKind::FileRead && !item.complete));
    assert!(matches!(&seen[4], DriverEvent::RichActivity(item)
        if !item.complete && item.display_target.as_deref() == Some("a.txt")));
    assert!(matches!(&seen[5], DriverEvent::RichActivity(item) if item.complete && !item.failed));
    assert!(matches!(
        &seen[6],
        DriverEvent::TurnFinished { success: true, .. }
    ));
    assert_eq!(seen.len(), 7, "a second idle must not settle a second turn");
    assert!(harness.state.tools.is_empty());
    assert_eq!(harness.state.turn, TurnState::Idle);

    let rendered = seen
        .iter()
        .filter_map(|event| match event {
            DriverEvent::RichActivity(item) => Some(format!(
                "{}{}",
                item.arguments.clone().unwrap_or_default(),
                item.output.clone().unwrap_or_default()
            )),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !rendered.contains("SECRET"),
        "provider control state must never reach a transcript"
    );
}

/// Text and reasoning share ONE ordinal namespace per assistant message,
/// and `ended` stores the authoritative body for reconnect repair.
#[test]
fn text_and_reasoning_keep_separate_ordinals_in_one_namespace() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(step_started("msg_1"));
    harness.feed(json!({"type": "session.reasoning.started", "data": {"assistantMessageID": "msg_1", "ordinal": 0}}));
    harness.feed(json!({"type": "session.text.started", "data": {"assistantMessageID": "msg_1", "ordinal": 1}}));
    harness.feed(json!({"type": "session.text.delta", "data": {"assistantMessageID": "msg_1", "ordinal": 1, "delta": "part"}}));
    harness.feed(json!({"type": "session.text.ended", "data": {"assistantMessageID": "msg_1", "ordinal": 1, "text": "partial"}}));

    assert_eq!(harness.state.parts.len(), 2);
    assert_eq!(
        harness.state.parts.get(&("msg_1".into(), 0)),
        Some(&PartKind::Reasoning(String::new()))
    );
    assert_eq!(
        harness.state.parts.get(&("msg_1".into(), 1)),
        Some(&PartKind::Text("partial".into()))
    );
    assert!(matches!(
        harness.drain().as_slice(),
        [DriverEvent::TextDelta(text)] if text == "part"
    ));
}

/// OpenCode can still emit `session.tool.progress` after
/// `session.tool.called`, so the slot is removed only on success or
/// failure. Removing it on `called` would strand every later update.
#[test]
fn tool_slots_survive_called_and_progress_and_are_removed_on_completion() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(step_started("msg_1"));
    harness.feed(json!({"type": "session.tool.input.started", "data": {"assistantMessageID": "msg_1", "id": "call_1", "name": "bash"}}));
    harness.feed(json!({"type": "session.tool.called", "data": {"assistantMessageID": "msg_1", "id": "call_1", "input": {"command": "sleep 5"}, "executed": false}}));
    assert_eq!(harness.state.tools.len(), 1);
    harness.feed(json!({"type": "session.tool.progress", "data": {"assistantMessageID": "msg_1", "id": "call_1", "metadata": {"output": "still running"}}}));
    assert_eq!(harness.state.tools.len(), 1);

    let seen = harness.drain();
    assert!(
        seen.iter().all(|event| matches!(
            event,
            DriverEvent::RichActivity(item) if !item.complete
        )),
        "produced-but-not-run must never render as a completed call"
    );
    assert_eq!(seen.len(), 3);

    harness.feed(json!({"type": "session.tool.failed", "data": {"assistantMessageID": "msg_1", "id": "call_1", "error": {"type": "tool.execution", "message": "boom"}}}));
    assert!(harness.state.tools.is_empty());
    assert!(matches!(
        harness.drain().as_slice(),
        [DriverEvent::RichActivity(item)] if item.complete && item.failed
    ));
    assert_eq!(
        harness.state.tool_order.get("msg_1").map(Vec::as_slice),
        Some(["call_1".to_owned()].as_slice())
    );
}

#[test]
fn computer_use_tools_keep_mcp_identity_and_image_results() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    let server = "michelle_js_repl_0123456789abcdef0123456789abcdef";
    harness.feed(step_started("msg_cua"));
    harness.feed(json!({"type":"session.tool.input.started","data":{
        "assistantMessageID":"msg_cua","id":"call_cua","name":format!("{server}_js")
    }}));
    harness.feed(json!({"type":"session.tool.called","data":{
        "assistantMessageID":"msg_cua","id":"call_cua","input":{"code":"await setupComputerUseRuntime({ globals: globalThis });","title":"Inspect desktop"}
    }}));
    harness.feed(json!({"type":"session.tool.success","data":{
        "assistantMessageID":"msg_cua","id":"call_cua","content":[{"type":"text","text":"ready"},{"type":"file","uri":"data:image/png;base64,aGVsbG8=","mime":"image/png"}]
    }}));
    let events = harness.drain();
    let item = events
        .iter()
        .filter_map(|event| match event {
            DriverEvent::RichActivity(item) if item.complete => Some(item),
            _ => None,
        })
        .next_back()
        .expect("completed computer-use tool");
    assert_eq!(item.tool_name.as_deref(), Some("js"));
    assert_eq!(item.mcp_server.as_deref(), Some(server));
    assert_eq!(item.title, "Inspect desktop");
    assert!(!item.failed);
    assert!(!item.image_urls.is_empty());
}

/// `session.execution.*` only arms the outcome; `session.idle` disarms it.
#[test]
fn a_failed_execution_settles_once_at_idle_with_its_own_error() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    harness.feed(json!({"type": "session.execution.failed", "data": {"error": {"message": "provider refused"}}}));
    harness.feed(json!({"type": "session.execution.succeeded", "data": {}}));
    harness.feed(json!({"type": "session.idle", "data": {}}));

    let seen = harness.drain();
    assert!(matches!(&seen[0], DriverEvent::TurnStarted));
    assert!(matches!(&seen[1], DriverEvent::Error(error) if error == "provider refused"));
    assert!(matches!(
        &seen[2],
        DriverEvent::TurnFinished {
            success: false,
            summary: Some(summary)
        } if summary == "provider refused"
    ));
    assert_eq!(seen.len(), 3);
}

fn reconnect_rows(seen: &[DriverEvent]) -> Vec<(String, bool)> {
    seen.iter()
        .filter_map(|event| match event {
            DriverEvent::RichActivity(item)
                if item
                    .source_id
                    .as_deref()
                    .is_some_and(|id| id.starts_with("reconnect:")) =>
            {
                Some((item.title.clone(), item.complete))
            }
            _ => None,
        })
        .collect()
}

/// A service going down suspends the run rather than ending it: OpenCode
/// resumes it as the service boots again, with no `idle` marker in
/// between, so the resumed run belongs to the same turn.
#[test]
fn a_shutdown_suspends_the_turn_until_its_run_resumes() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    harness.feed(json!({"type": "session.execution.interrupted", "data": {"reason": "shutdown"}}));
    let suspended = harness.drain();
    assert!(matches!(suspended[0], DriverEvent::TurnStarted));
    assert!(
        !suspended
            .iter()
            .any(|event| matches!(event, DriverEvent::TurnFinished { .. })),
        "{suspended:?}"
    );
    assert_eq!(
        reconnect_rows(&suspended),
        [("Waiting for the OpenCode service".to_owned(), false)]
    );

    // Seen live when the stream is already back as the run resumes.
    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    harness.feed(json!({"type": "session.execution.succeeded", "data": {}}));
    let resumed = harness.drain();
    assert_eq!(
        reconnect_rows(&resumed),
        [("Reconnected to the OpenCode service".to_owned(), true)]
    );
    assert!(
        !resumed
            .iter()
            .any(|event| matches!(event, DriverEvent::TurnStarted)),
        "the resumed run continues the turn: {resumed:?}"
    );
    assert!(matches!(
        resumed.last(),
        Some(DriverEvent::TurnFinished { success: true, .. })
    ));

    let mut cancelled = Harness::new(RuntimeMode::FullAccess);
    cancelled.feed(json!({"type": "session.execution.started", "data": {}}));
    cancelled.feed(json!({"type": "session.execution.interrupted", "data": {"reason": "user"}}));
    assert!(matches!(
        &cancelled.drain()[1],
        DriverEvent::TurnFinished { success: false, summary: Some(summary) } if summary == "user"
    ));
}

/// Every failed reconnect attempt reports the break again; the running
/// turn shows one row for all of them, and an idle task shows none.
#[test]
fn a_lost_connection_shows_one_waiting_row_for_a_running_turn() {
    let mut idle = Harness::new(RuntimeMode::FullAccess);
    idle.state.connection_lost(&idle.events);
    assert!(idle.drain().is_empty());

    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    harness.state.resume_deadline = Some(Instant::now());
    harness.state.connection_lost(&harness.events);
    harness.state.connection_lost(&harness.events);
    assert_eq!(
        reconnect_rows(&harness.drain()),
        [("Waiting for the OpenCode service".to_owned(), false)]
    );
    assert!(
        harness.state.resume_deadline.is_none(),
        "no resume is due while the service is gone"
    );
}

/// A run that never resumes ends its turn unfinished.
#[test]
fn an_overdue_resume_ends_the_turn_unfinished() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    harness.state.resume_deadline = Some(Instant::now());
    harness.state.resume_overdue(&harness.events);
    assert!(matches!(
        harness.drain().last(),
        Some(DriverEvent::TurnFinished {
            success: false,
            summary: None
        })
    ));
    assert!(harness.state.resume_deadline.is_none());
    assert!(matches!(harness.state.turn, TurnState::Idle));
}

/// The user stopped the turn while the service was down, so the interrupt
/// never landed and the next boot resumes the run anyway. It is stopped
/// again rather than shown as a turn of its own, and quietly.
#[test]
fn a_run_stopped_during_an_outage_is_stopped_again_when_it_resumes() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    harness.drain();
    // What a failed `Cancel` leaves behind.
    harness.state.stop_pending = true;
    harness.state.abandon_turn();

    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    assert!(harness.drain().is_empty(), "no turn for the stopped run");
    assert!(matches!(
        harness.issued.try_recv(),
        Ok(DriverCommand::Cancel)
    ));
    harness.feed(json!({"type": "session.execution.failed", "data": {"error": {"message": "Execution was interrupted repeatedly"}}}));
    assert!(
        harness.drain().is_empty(),
        "the stopped run reports nothing"
    );
    assert!(!harness.state.stop_pending);

    // Anything after that is a run of its own again.
    harness.feed(json!({"type": "session.execution.started", "data": {}}));
    assert!(matches!(
        harness.drain().as_slice(),
        [DriverEvent::TurnStarted]
    ));
}

/// What a stop leaves behind depends on what the interrupt answered.
#[test]
fn a_stop_the_service_cannot_apply_now_waits_for_the_run_to_resume() {
    let running = || {
        let mut harness = Harness::new(RuntimeMode::FullAccess);
        harness.feed(json!({"type": "session.execution.started", "data": {}}));
        harness.drain();
        harness
    };

    // Interrupted: the run's own outcome settles the turn.
    let mut stopped = running();
    stopped.state.stop_turn(Ok(true), &stopped.events);
    assert!(matches!(stopped.state.turn, TurnState::Running { .. }));
    assert!(!stopped.state.stop_pending);

    // Down, still stopping, or holding a run its shutdown suspended.
    for interrupted in [
        Err(ApiError::Transport(anyhow!("connection refused"))),
        Err(ApiError::Http {
            status: 503,
            body: r#"{"code":"service_stopping"}"#.to_owned(),
        }),
        Ok(false),
    ] {
        let mut deferred = running();
        deferred.state.stop_turn(interrupted, &deferred.events);
        assert!(deferred.drain().is_empty(), "the stop is honoured later");
        assert!(deferred.state.stop_pending);
        assert!(matches!(deferred.state.turn, TurnState::Idle));
    }

    // A live refusal is reported, and the next prompt still opens a turn.
    let mut refused = running();
    refused.state.stop_turn(
        Err(ApiError::Http {
            status: 500,
            body: String::new(),
        }),
        &refused.events,
    );
    assert!(matches!(
        refused.drain().as_slice(),
        [DriverEvent::Error(_)]
    ));
    assert!(!refused.state.stop_pending);
    assert!(matches!(refused.state.turn, TurnState::Idle));
}

/// Bookkeeping can land after a marker without starting a run; only a
/// prompt or a step reopens it.
#[test]
fn a_run_is_settled_once_its_marker_follows_the_last_prompt_and_step() {
    let messages = |value: Value| -> Vec<MessageInfo> { serde_json::from_value(value).unwrap() };
    let idle =
        json!({"id": "msg_idle", "type": "idle", "time": {"created": 3.0}, "outcome": "succeeded"});
    let step = json!({
        "id": "msg_step", "type": "assistant", "time": {"created": 1.0},
        "agent": "build", "model": {"id": "big-pickle", "providerID": "opencode"},
        "content": [], "finish": "error",
    });
    let restart = json!({
        "id": "msg_restart", "type": "synthetic", "time": {"created": 2.0},
        "text": "The server restarted while you were working.",
        "metadata": {"notice": "restart"},
    });
    let switched = json!({
        "id": "msg_model", "type": "model-switched", "time": {"created": 4.0},
        "model": {"id": "m", "providerID": "p"},
    });
    let prompt = json!({"id": "msg_user", "type": "user", "time": {"created": 5.0}, "text": "go"});

    assert!(run_settled(&messages(json!([idle, step]))));
    assert!(run_settled(&messages(json!([switched, idle, step]))));
    assert!(!run_settled(&messages(json!([restart, step]))));
    assert!(!run_settled(&messages(json!([prompt, idle]))));
    assert!(run_settled(&[]));
}

/// The id asymmetry is real: `permission.asked` carries `data.id` and the
/// reply path takes that id, while `permission.replied` calls it
/// `data.requestID`.
#[test]
fn permission_requests_dedupe_and_translate_always_into_one_shot() {
    let mut harness = Harness::new(RuntimeMode::Ask);
    let asked = json!({
        "type": "permission.asked",
        "data": {
            "id": "per_abc",
            "sessionID": "ses_1",
            "action": "bash",
            "resources": ["rm -rf *"],
            "save": ["rm -rf *"],
            "source": {"type": "tool", "messageID": "msg_1", "id": "call_1"}
        }
    });
    harness.feed(asked.clone());
    // The live event can arrive while the snapshot is still being read.
    harness.feed(asked);

    let seen = harness.drain();
    assert_eq!(seen.len(), 1, "one request must produce one card");
    let DriverEvent::Permission {
        request_id,
        title,
        options,
        ..
    } = &seen[0]
    else {
        panic!("a supervising mode must surface the request");
    };
    assert_eq!(request_id, "per_abc");
    assert_eq!(title, "rm -rf *");
    assert_eq!(
        options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["once", "always", "reject"]
    );
    assert!(harness.issued.try_recv().is_err());

    assert_eq!(
        harness.state.permissions.responses("per_abc", "always"),
        [("per_abc".to_owned(), "once".to_owned())],
        "a durable choice must never go on the wire"
    );

    harness.feed(json!({
        "type": "permission.asked",
        "data": {
            "id": "per_def",
            "sessionID": "ses_1",
            "action": "bash",
            "resources": ["rm -rf /tmp/michelle-cache"],
            "save": ["rm -rf *"]
        }
    }));
    let Ok(DriverCommand::Respond { option_id, .. }) = harness.issued.try_recv() else {
        panic!("the remembered rule should answer without asking again");
    };
    assert_eq!(option_id, "once");
    assert!(harness.drain().is_empty());

    harness.feed(json!({
        "type": "permission.replied",
        "data": {"sessionID": "ses_1", "requestID": "per_def", "reply": "once"}
    }));
    harness.feed(json!({
        "type": "permission.asked",
        "data": {
            "id": "per_def",
            "sessionID": "ses_1",
            "action": "bash",
            "resources": ["rm -rf /tmp/michelle-cache"]
        }
    }));
    assert!(matches!(
        harness.issued.try_recv(),
        Ok(DriverCommand::Respond { request_id, .. }) if request_id == "per_def"
    ));
}

#[test]
fn access_modes_decide_who_answers_a_permission() {
    for (mode, action, asks) in [
        (RuntimeMode::Ask, "edit", true),
        (RuntimeMode::AutoAcceptEdits, "edit", false),
        (RuntimeMode::AutoAcceptEdits, "bash", true),
        (RuntimeMode::Auto, "bash", false),
        (RuntimeMode::FullAccess, "bash", false),
    ] {
        let mut harness = Harness::new(mode);
        harness.feed(json!({
            "type": "permission.asked",
            "data": {"id": "per_1", "sessionID": "ses_1", "action": action, "resources": ["x"]}
        }));
        assert_eq!(
            harness.drain().is_empty(),
            !asks,
            "{mode:?} should {} ask about {action}",
            if asks { "" } else { "not" }
        );
        assert_eq!(harness.issued.try_recv().is_ok(), !asks);
        assert!(
            !harness
                .state
                .permissions
                .is_approved(&OpenCodePermissionRequest {
                    permission: action.to_owned(),
                    patterns: vec!["x".to_owned()],
                    always: Vec::new(),
                }),
            "an automatic reply must not broaden future access"
        );
    }
}

/// Each field's own `key` round-trips through the answer instead of
/// relying on positional order.
#[test]
fn forms_become_keyed_questions_whose_answers_round_trip() {
    let mut harness = Harness::new(RuntimeMode::Ask);
    harness.feed(json!({
        "type": "form.created",
        "data": {
            "form": {
                "id": "frm_1",
                "sessionID": "ses_1",
                "title": "Which files should change?",
                "fields": [
                    {
                        "type": "multiselect",
                        "key": "files",
                        "title": "Files",
                        "options": [
                            {"value": "src", "label": "Source", "description": "Implementation"},
                            {"value": "test", "label": "Tests"}
                        ]
                    },
                    {"type": "boolean", "key": "confirm", "title": "Proceed"}
                ]
            }
        }
    }));

    let seen = harness.drain();
    let DriverEvent::UserInputRequested {
        request_id,
        questions,
    } = &seen[0]
    else {
        panic!("a form is a structured question, not a permission");
    };
    assert_eq!(request_id, "frm_1");
    assert_eq!(questions[0].id, "files");
    assert_eq!(questions[0].header, "Files");
    assert_eq!(questions[0].question, "Which files should change?");
    assert!(questions[0].multi_select);
    assert_eq!(questions[0].options[0].label, "Source");
    assert_eq!(
        questions[0].options[0].description.as_deref(),
        Some("Implementation")
    );
    assert!(!questions[1].multi_select);

    // A second `form.created` for the same form must not ask twice.
    assert_eq!(seen.len(), 1);

    let fields = harness.state.forms.get("frm_1").cloned().unwrap();
    let answer = form_answer(
        &fields,
        &[
            UserInputAnswer {
                question_id: "files".into(),
                answers: vec!["Source".into()],
            },
            UserInputAnswer {
                question_id: "confirm".into(),
                answers: vec!["true".into()],
            },
        ],
    );
    // Labels are what the card shows; values are what the server wants.
    assert_eq!(
        answer.get("files"),
        Some(&FormValue::List(vec!["src".to_owned()]))
    );
    assert_eq!(answer.get("confirm"), Some(&FormValue::Bool(true)));
}

/// OpenCode reports reasoning tokens separately instead of folding them
/// into output, so leaving them out under-reports every thinking model.
/// The window is keyed on `providerID/id`, never `modelID`.
#[test]
fn usage_sums_reasoning_and_cache_and_keys_the_window_on_provider_and_id() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness
        .windows
        .insert("anthropic/claude-sonnet-4-5".into(), 200_000);
    harness.feed(step_started("msg_1"));
    harness.feed(json!({
        "type": "session.step.ended",
        "data": {
            "sessionID": "ses_1",
            "assistantMessageID": "msg_1",
            "cost": 0.01,
            "tokens": {
                "input": 13_399.0,
                "output": 10.0,
                "reasoning": 5.0,
                "cache": {"read": 1_792.0, "write": 0.0}
            }
        }
    }));

    assert!(matches!(
        harness.drain().as_slice(),
        [DriverEvent::UsageUpdated {
            context_tokens: Some(15_206),
            context_window: Some(200_000)
        }]
    ));
}

/// Compaction deltas carry no `assistantMessageID` and no ordinal, so
/// routing them as text would put the summary inside the assistant reply.
#[test]
fn compaction_streams_into_one_row_of_its_own() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.compaction.started", "data": {"sessionID": "ses_1"}}));
    harness.feed(json!({"type": "session.compaction.delta", "data": {"sessionID": "ses_1", "text": "summarising"}}));
    harness.feed(json!({"type": "session.compaction.ended", "data": {"sessionID": "ses_1"}}));

    let seen = harness.drain();
    assert_eq!(seen.len(), 3);
    let ids = seen
        .iter()
        .filter_map(|event| match event {
            DriverEvent::RichActivity(item) => item.source_id.clone(),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["compaction:ses_1"; 3]);
    assert!(
        !seen
            .iter()
            .any(|event| matches!(event, DriverEvent::TextDelta(_))),
        "a compaction summary is not the assistant's reply"
    );
}

/// A detached shell must survive its turn, so it is background work
/// rather than a transcript activity.
#[test]
fn session_shells_become_background_work_keyed_on_the_shell_id() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({
        "type": "session.shell.started",
        "data": {"sessionID": "ses_1", "shell": {"id": "shl_1", "command": "npm run dev", "status": "running"}}
    }));
    harness.feed(json!({
        "type": "session.shell.ended",
        "data": {"sessionID": "ses_1", "shell": {"id": "shl_1", "command": "npm run dev", "status": "exited", "exit": 0}}
    }));

    let seen = harness.drain();
    let statuses = seen
        .iter()
        .filter_map(|event| match event {
            DriverEvent::BackgroundWork(BackgroundWorkEvent::Upsert(item)) => {
                Some((item.key.provider_id.clone(), item.status))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            ("shl_1".to_owned(), BackgroundWorkStatus::Running),
            ("shl_1".to_owned(), BackgroundWorkStatus::Completed),
        ]
    );
}

/// Deny by default. The union has 88 members and the stream is shared with
/// the user's own terminal, so an unrecognized type is dropped and
/// counted, never rendered and never fatal.
#[test]
fn unknown_types_are_counted_and_known_noise_is_dropped_silently() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    for event in [
        json!({"type": "server.connected", "id": "evt_1", "data": {}}),
        json!({"type": "mcp.status.changed", "data": {}}),
        json!({"type": "shell.created", "data": {}}),
        json!({"type": "session.usage.recorded", "data": {}}),
        // Introduced by the 2.0 release.
        json!({"type": "model.updated", "data": {}}),
        json!({"type": "provider.updated", "data": {}}),
        json!({"type": "location.shutdown", "data": {}}),
        json!({"type": "credential.updated", "data": {}}),
        json!({"type": "session.metadata.updated", "data": {"sessionID": "ses_1", "metadata": {}}}),
        json!({"type": "session.permissions", "data": {"sessionID": "ses_1", "permissions": []}}),
        json!({"type": "session.something.new", "data": {"sessionID": "ses_1"}}),
    ] {
        harness.feed(event);
    }

    assert!(harness.drain().is_empty());
    assert_eq!(
        harness.state.unknown,
        HashMap::from([("session.something.new".to_owned(), 1)])
    );
}

/// A steer the service drops falls back to the app's own follow-up queue.
#[test]
fn a_cancelled_steer_is_rejected_back_to_the_app() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.state.pending_input = Some(PendingInput {
        inbox_id: "msg_1".into(),
        message: "keep going".into(),
        steer: true,
    });
    // The exact payload the service sends: the entry is `inboxID`.
    harness.feed(json!({"type": "session.inbox.cancelled", "data": {"sessionID": "ses_1", "inboxID": "msg_1"}}));
    assert!(matches!(
        harness.drain().as_slice(),
        [DriverEvent::SteerRejected { message, .. }] if message == "keep going"
    ));
    assert!(harness.state.pending_input.is_none());

    // A cancelled prompt is already in the transcript; it is not re-queued.
    harness.state.pending_input = Some(PendingInput {
        inbox_id: "msg_2".into(),
        message: "first prompt".into(),
        steer: false,
    });
    harness.feed(json!({"type": "session.inbox.cancelled", "data": {"sessionID": "ses_1", "inboxID": "msg_2"}}));
    assert!(harness.drain().is_empty());
    assert!(harness.state.pending_input.is_none());
}

#[test]
fn delivery_clears_the_pending_entry() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.state.pending_input = Some(PendingInput {
        inbox_id: "msg_1".into(),
        message: "also check the tests".into(),
        steer: true,
    });
    harness.feed(json!({"type": "session.inbox.delivered", "data": {"sessionID": "ses_1", "inboxID": "msg_other"}}));
    assert!(harness.state.pending_input.is_some());
    harness.feed(json!({"type": "session.inbox.delivered", "data": {"sessionID": "ses_1", "inboxID": "msg_1"}}));
    assert!(harness.state.pending_input.is_none());
    assert!(harness.drain().is_empty());
}

/// The exact retry payloads of the 2.0 schema: `session.status` nests
/// its state under `status`, and `session.retry.scheduled` carries the
/// failure as `error`. Both upsert the same row, and its reason is text.
#[test]
fn retries_surface_their_reason_in_one_row() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.status", "data": {"sessionID": "ses_1", "status": {"type": "busy"}}}));
    assert!(harness.drain().is_empty(), "only a retry status is shown");
    harness.feed(json!({"type": "session.status", "data": {
        "sessionID": "ses_1",
        "status": {
            "type": "retry",
            "attempt": 2,
            "message": "Rate limited",
            "next": 1_790_000_000_000_u64,
            "action": {"reason": "rate_limit", "provider": "anthropic", "title": "Anthropic is rate limiting", "message": "Retrying in 8s", "label": "Retry"}
        }
    }}));
    harness.feed(json!({"type": "session.retry.scheduled", "data": {
        "sessionID": "ses_1",
        "assistantMessageID": "msg_1",
        "attempt": 3,
        "at": 1_790_000_000_000_u64,
        "error": {"type": "api", "message": "Overloaded", "status": 529}
    }}));
    let rows = harness
        .drain()
        .into_iter()
        .filter_map(|event| match event {
            DriverEvent::RichActivity(item) => Some(item),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "Anthropic is rate limiting");
    assert!(
        rows[0]
            .output
            .as_deref()
            .unwrap_or_default()
            .contains("Retrying in 8s"),
        "{:?}",
        rows[0].output
    );
    assert!(
        rows[1]
            .output
            .as_deref()
            .unwrap_or_default()
            .contains("Overloaded"),
        "{:?}",
        rows[1].output
    );
    assert!(
        rows.iter()
            .all(|row| row.source_id.as_deref() == Some("retry:ses_1"))
    );
}

#[test]
fn a_deleted_session_reports_the_error_before_the_terminal_exit() {
    let mut harness = Harness::new(RuntimeMode::FullAccess);
    harness.feed(json!({"type": "session.deleted", "data": {"sessionID": "ses_1"}}));
    let seen = harness.drain();
    assert!(matches!(&seen[0], DriverEvent::Error(_)));
    assert!(matches!(&seen[1], DriverEvent::ProcessExited));
    assert_eq!(seen.len(), 2);
}

#[test]
fn stored_models_split_into_a_reference_with_its_effort_variant() {
    assert_eq!(
        model_ref(Some("anthropic/claude-sonnet-4-5"), Some("high")),
        Some(ModelRef {
            id: "claude-sonnet-4-5".into(),
            provider_id: "anthropic".into(),
            variant: Some("high".into()),
        })
    );
    assert_eq!(model_ref(Some("bare-model"), None), None);
    assert_eq!(model_ref(None, Some("high")), None);
}

#[test]
fn only_selectable_primary_agents_override_the_build_default() {
    let agents = vec![
        opencode_api::AgentInfo {
            id: "plan".into(),
            name: "Plan".into(),
            description: None,
            mode: opencode_api::AgentMode::Primary,
            hidden: false,
            model: None,
        },
        opencode_api::AgentInfo {
            id: "title".into(),
            name: "Title".into(),
            description: None,
            mode: opencode_api::AgentMode::Primary,
            hidden: true,
            model: None,
        },
    ];
    assert_eq!(resolve_agent(Some("plan"), &agents), "plan");
    assert_eq!(resolve_agent(Some("title"), &agents), "build");
    assert_eq!(resolve_agent(None, &agents), "build");
    // A catalogue Michelle could not read must not veto the user's choice.
    assert_eq!(resolve_agent(Some("plan"), &[]), "plan");
}

#[test]
fn registered_commands_reach_the_palette_once_each() {
    let command = |name: &str| opencode_api::CommandInfo {
        name: name.into(),
        description: Some(format!("{name} things")),
    };
    let reported = reported_commands(vec![
        command("init"),
        command("review"),
        command("review"),
        command(""),
    ]);
    assert_eq!(
        reported
            .iter()
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>(),
        ["init", "review"]
    );
    assert_eq!(reported[1].description, "review things");
}

#[test]
fn native_command_dispatch_matches_only_registered_slash_names() {
    let commands = ["init".into(), "review".into(), "team/review".into()]
        .into_iter()
        .collect();
    assert_eq!(
        native_command_invocation("/init", &commands),
        Some(("init", ""))
    );
    assert_eq!(
        native_command_invocation("/review main\ncheck tests", &commands),
        Some(("review", "main\ncheck tests"))
    );
    assert_eq!(
        native_command_invocation("/team/review main", &commands),
        Some(("team/review", "main"))
    );
    assert!(native_command_invocation("/reviewer", &commands).is_none());
    assert!(native_command_invocation("Discuss /review", &commands).is_none());
}

#[test]
fn generated_titles_replace_the_providers_own_placeholder() {
    assert_eq!(
        generated_title(Some("New session - 2026-09-06T18:33:35.122Z")),
        None
    );
    assert_eq!(generated_title(Some("  ")), None);
    assert_eq!(
        generated_title(Some("Wire OpenCode")).as_deref(),
        Some("Wire OpenCode")
    );
}

/// Drives the user's own adopted service through the real driver. Ignored
/// by default: it needs the OpenCode CLI installed and its background
/// service healthy. Run with
/// `cargo test -p michelle-core opencode_session_against_the_adopted_service -- --ignored`.
#[test]
#[ignore = "requires a healthy OpenCode background service"]
fn opencode_session_against_the_adopted_service() {
    let binary =
        crate::command_env::find_executable("opencode").expect("opencode is not installed");
    let (events, event_rx) = crate::driver::test_event_channel();
    let driver = OpenCodeDriver::start(
        DriverStartOptions {
            binary,
            cwd: std::env::temp_dir(),
            mode: RuntimeMode::FullAccess,
            model: None,
            reasoning_effort: None,
            service_tier: None,
            context_window: None,
            agent_preset: None,
            computer_use_enabled: false,
            provider_cursor: None,
        },
        events,
    )
    .expect("the adopted service should open a session");

    let (session_id, directory) = connected_cursor(&event_rx);
    assert!(session_id.starts_with("ses_"));
    assert!(directory.is_some_and(|directory| !directory.ends_with('/')));
    drop(driver);
}

/// The cursor from `Connected`, skipping the usage report that can precede
/// it.
fn connected_cursor(events: &Receiver<DriverEvent>) -> (String, Option<String>) {
    loop {
        match events
            .recv_timeout(Duration::from_secs(30))
            .expect("the driver should report its cursor")
        {
            DriverEvent::Connected {
                provider_cursor:
                    Some(ProviderResumeCursor::OpenCode {
                        session_id,
                        directory,
                    }),
            } => return (session_id, directory),
            DriverEvent::Connected { provider_cursor } => {
                panic!("expected an OpenCode cursor, got {provider_cursor:?}")
            }
            _ => {}
        }
    }
}

/// Everything the driver reports until the turn settles, plus a grace
/// window that would catch a second `TurnFinished`.
fn settle(
    events: &Receiver<DriverEvent>,
    mut on_event: impl FnMut(&DriverEvent),
) -> Vec<DriverEvent> {
    let deadline = std::time::Instant::now() + Duration::from_secs(240);
    let mut seen = Vec::new();
    let mut finished_at: Option<std::time::Instant> = None;
    loop {
        let wait = match finished_at {
            Some(at) => {
                (at + Duration::from_secs(3)).saturating_duration_since(std::time::Instant::now())
            }
            None => deadline.saturating_duration_since(std::time::Instant::now()),
        };
        match events.recv_timeout(wait) {
            Ok(event) => {
                on_event(&event);
                if matches!(event, DriverEvent::TurnFinished { .. }) && finished_at.is_none() {
                    finished_at = Some(std::time::Instant::now());
                }
                seen.push(event);
            }
            Err(_) if finished_at.is_some() => return seen,
            Err(_) => panic!("the turn never settled: {seen:?}"),
        }
    }
}

/// A real conversation through the driver against the adopted service: a
/// plain turn, then a shell call with a steer that joins the running
/// execution, a fork that drops that steered turn whole, and a resume.
/// `MICHELLE_OPENCODE_TEST_MODEL` picks the model; the default is one of
/// OpenCode's free models, whose gateway also rejects any session id
/// OpenCode could not have minted.
#[test]
#[ignore = "requires a healthy OpenCode background service and a runnable model"]
fn opencode_turn_steer_fork_and_resume_against_the_adopted_service() {
    let binary =
        crate::command_env::find_executable("opencode").expect("opencode is not installed");
    let model = std::env::var("MICHELLE_OPENCODE_TEST_MODEL")
        .unwrap_or_else(|_| "opencode/big-pickle".to_owned());
    let workspace = std::env::temp_dir().join(format!("michelle-opencode-turn-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let options = |provider_cursor| DriverStartOptions {
        binary: binary.clone(),
        cwd: workspace.clone(),
        mode: RuntimeMode::FullAccess,
        model: Some(model.clone()),
        reasoning_effort: None,
        service_tier: None,
        context_window: None,
        agent_preset: None,
        computer_use_enabled: false,
        provider_cursor,
    };
    let (events, event_rx) = crate::driver::test_event_channel();
    let driver = OpenCodeDriver::start(options(None), events).unwrap();
    let (session_id, _) = connected_cursor(&event_rx);
    let service = opencode_service::shared(&binary).unwrap();
    let endpoint = service.endpoint();

    driver.prompt("Reply with the single word FIRST.".to_owned());
    let seen = settle(&event_rx, |_| {});
    assert!(
        seen.iter()
            .any(|event| matches!(event, DriverEvent::TurnFinished { success: true, .. })),
        "{seen:?}"
    );

    driver.prompt(
        "Use your shell tool to run `sleep 6 && echo michelle-probe`. When it has finished, reply with the single word DONE."
            .to_owned(),
    );
    let mut steered = false;
    let seen = settle(&event_rx, |event| {
        if !steered
            && let DriverEvent::RichActivity(item) = event
            && item.kind == ActivityKind::Command
            && !item.complete
        {
            steered = true;
            driver.steer("Also end your reply with the word STEERED.".to_owned());
        }
    });
    assert!(steered, "the shell call never surfaced: {seen:?}");
    let finished = seen
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TurnFinished { success, summary } => Some((*success, summary.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(finished, [(true, None)], "one settled turn: {seen:?}");
    assert!(
        seen.iter()
            .any(|event| matches!(event, DriverEvent::SteerAccepted { .. })),
        "{seen:?}"
    );
    assert!(
        seen.iter().any(|event| matches!(
            event,
            DriverEvent::RichActivity(item)
                if item.kind == ActivityKind::Command
                    && item.complete
                    && !item.failed
                    && item.output.as_deref().unwrap_or_default().contains("michelle-probe")
        )),
        "{seen:?}"
    );
    let reply = seen
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert!(reply.contains("DONE"), "{reply:?}");

    let user_messages = |session: &str| {
        let (messages, _) =
            opencode_api::list_messages(&endpoint, session, Order::Asc, None, None).unwrap();
        messages
            .into_iter()
            .filter_map(|message| match message {
                MessageInfo::User { text, .. } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // Two prompts and a steer: three user messages in two turns.
    let original = user_messages(&session_id);
    assert_eq!(original.len(), 3, "{original:?}");
    let history =
        crate::opencode_session::provider_session_history(&binary, &session_id, 10).unwrap();
    assert_eq!(history.turns.len(), 2, "{:#?}", history.messages);
    let steer_turn = history
        .messages
        .iter()
        .find(|message| {
            message.role == crate::model::MessageRole::User && message.content.contains("STEERED")
        })
        .and_then(|message| message.turn_id);
    assert_eq!(
        steer_turn,
        Some(history.turns[1].id),
        "{:#?}",
        history.messages
    );

    let ProviderResumeCursor::OpenCode {
        session_id: fork_id,
        directory,
    } = driver.fork(1).unwrap()
    else {
        panic!("expected an OpenCode cursor");
    };
    assert_ne!(fork_id, session_id);
    assert_eq!(
        user_messages(&fork_id),
        original[..1],
        "the fork drops the steered turn whole"
    );
    // A rewind with no live driver counts the same turns.
    let ProviderResumeCursor::OpenCode {
        session_id: cold_fork_id,
        ..
    } = crate::opencode_session::fork_session_at_turn(&binary, &session_id, 1).unwrap()
    else {
        panic!("expected an OpenCode cursor");
    };
    assert_eq!(user_messages(&cold_fork_id), original[..1]);
    drop(driver);

    let (events, event_rx) = crate::driver::test_event_channel();
    let resumed = OpenCodeDriver::start(
        options(Some(ProviderResumeCursor::OpenCode {
            session_id: fork_id.clone(),
            directory,
        })),
        events,
    )
    .unwrap();
    assert_eq!(connected_cursor(&event_rx).0, fork_id);
    drop(resumed);

    for session in [&session_id, &fork_id, &cold_fork_id] {
        let _ = opencode_api::delete_session(&endpoint, session);
    }
    let _ = std::fs::remove_dir_all(workspace);
}

/// Stops the service mid-turn and starts it again after longer than a
/// quick restart takes. OpenCode resumes the run as it boots, with no
/// `idle` marker in between, and Michelle keeps that run in the same turn: one
/// `TurnStarted`, one `TurnFinished`, one native turn.
///
/// It stops and starts whatever service it finds, so run it only against
/// a sandboxed one (see `opencode_turn_steer_fork_and_resume_…`).
#[test]
#[ignore = "stops and restarts the OpenCode service it finds; sandbox only"]
fn opencode_turn_survives_a_service_restart() {
    let binary =
        crate::command_env::find_executable("opencode").expect("opencode is not installed");
    let model = std::env::var("MICHELLE_OPENCODE_TEST_MODEL")
        .unwrap_or_else(|_| "opencode/big-pickle".to_owned());
    let workspace =
        std::env::temp_dir().join(format!("michelle-opencode-restart-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).unwrap();
    let (events, event_rx) = crate::driver::test_event_channel();
    let driver = OpenCodeDriver::start(
        DriverStartOptions {
            binary: binary.clone(),
            cwd: workspace.clone(),
            mode: RuntimeMode::FullAccess,
            model: Some(model),
            reasoning_effort: None,
            service_tier: None,
            context_window: None,
            agent_preset: None,
            computer_use_enabled: false,
            provider_cursor: None,
        },
        events,
    )
    .unwrap();
    let (session_id, _) = connected_cursor(&event_rx);
    let service = |verb: &str| {
        let status = std::process::Command::new(&binary)
            .args(["service", verb])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "opencode service {verb} failed");
    };

    driver.prompt(
        "Use your shell tool to run `sleep 15 && echo michelle-probe`. When it has finished, reply with the single word DONE."
            .to_owned(),
    );
    let mut seen = Vec::new();
    while !seen.iter().any(|event| {
        matches!(event, DriverEvent::RichActivity(item)
            if item.kind == ActivityKind::Command && !item.complete)
    }) {
        seen.push(
            event_rx
                .recv_timeout(Duration::from_secs(120))
                .unwrap_or_else(|_| panic!("the shell call never surfaced: {seen:?}")),
        );
    }
    service("stop");
    // Well past the second the reader used to wait before giving up.
    thread::sleep(Duration::from_secs(5));
    service("start");
    seen.extend(settle(&event_rx, |_| {}));

    let count =
        |wanted: fn(&DriverEvent) -> bool| seen.iter().filter(|event| wanted(event)).count();
    assert_eq!(
        count(|event| matches!(event, DriverEvent::TurnStarted)),
        1,
        "{seen:?}"
    );
    assert_eq!(
        count(|event| matches!(event, DriverEvent::TurnFinished { success: true, .. })),
        1,
        "{seen:?}"
    );
    assert_eq!(
        count(|event| matches!(event, DriverEvent::TurnFinished { .. })),
        1,
        "{seen:?}"
    );
    assert_eq!(
        reconnect_rows(&seen)
            .into_iter()
            .map(|(_, complete)| complete)
            .collect::<Vec<_>>(),
        [false, true],
        "{seen:?}"
    );
    let reply = seen
        .iter()
        .filter_map(|event| match event {
            DriverEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>();
    assert!(reply.contains("DONE"), "{reply:?}");
    let history =
        crate::opencode_session::provider_session_history(&binary, &session_id, 10).unwrap();
    assert_eq!(history.turns.len(), 1, "{:#?}", history.messages);
    drop(driver);

    let endpoint = opencode_service::shared(&binary).unwrap().endpoint();
    let _ = opencode_api::delete_session(&endpoint, &session_id);
    let _ = std::fs::remove_dir_all(workspace);
}

/// Nonvisual integration check: only reads Cua configuration and emits a
/// synthetic image. Requires the signed app through MICHELLE_APP_EXECUTABLE.
#[test]
#[ignore = "requires a configured OpenCode model and a packaged Michelle app"]
fn opencode_computer_use_against_the_adopted_service() {
    struct Cleanup {
        service: Arc<OpenCodeService>,
        sessions: Vec<String>,
        directory: std::path::PathBuf,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for session in &self.sessions {
                let _ = opencode_api::delete_session(&self.service.endpoint(), session);
            }
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
    let binary = crate::command_env::find_executable("opencode").unwrap();
    let service = opencode_service::shared(&binary).unwrap();
    let directory = std::env::temp_dir().join(format!("michelle-opencode-cua-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&directory).unwrap();
    let mut cleanup = Cleanup {
        service,
        sessions: Vec::new(),
        directory,
    };
    let test_directory = cleanup.directory.clone();
    let start = || {
        let (events, received) = crate::driver::test_event_channel();
        let driver = OpenCodeDriver::start(
            DriverStartOptions {
                binary: binary.clone(),
                cwd: test_directory.clone(),
                mode: RuntimeMode::FullAccess,
                model: None,
                reasoning_effort: None,
                service_tier: None,
                context_window: None,
                agent_preset: None,
                computer_use_enabled: true,
                provider_cursor: None,
            },
            events,
        )
        .unwrap();
        (driver, received)
    };
    let (a, a_events) = start();
    cleanup.sessions.push(a.session_id.clone());
    let (b, b_events) = start();
    cleanup.sessions.push(b.session_id.clone());
    let directory = std::fs::canonicalize(&cleanup.directory)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let servers = opencode_api::list_mcp(&cleanup.service.endpoint(), &directory).unwrap();
    let owned: Vec<_> = servers
        .iter()
        .filter(|server| {
            server["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("michelle_js_repl_"))
        })
        .collect();
    assert_eq!(
        owned.len(),
        1,
        "one connection should serve both Michelle tasks"
    );
    let server = owned[0]["name"].as_str().unwrap();
    let run = |driver: &OpenCodeDriver, events: &Receiver<DriverEvent>, code: &str| {
        events.try_iter().for_each(drop);
        driver.prompt(format!("Integration test. Call the js tool on MCP server {server} exactly once with this JavaScript, then reply Done. Do not perform any other operations.\n\n{code}"));
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        let mut calls = Vec::new();
        loop {
            let event = events
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("OpenCode integration turn timed out");
            match event {
                DriverEvent::RichActivity(item)
                    if item.complete && item.mcp_server.as_deref() == Some(server) =>
                {
                    calls.push(item)
                }
                DriverEvent::TurnFinished { success, .. } => {
                    assert!(success);
                    break;
                }
                DriverEvent::Error(error) => panic!("OpenCode integration failed: {error}"),
                _ => {}
            }
        }
        assert_eq!(calls.len(), 1, "one direct MCP call should complete");
        let item = calls.pop().unwrap();
        assert!(!item.failed, "{:?}", item.detail);
        item
    };
    let item = run(
        &a,
        &a_events,
        "var michelleIsolationMarker = 41; await setupComputerUseRuntime({ globals: globalThis }); var nativeConfig = await cua.get_config(); jsRepl.write('CUA_CONFIG=' + JSON.stringify(nativeConfig)); await jsRepl.emitImage('data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAX+XDSwAAAABJRU5ErkJggg==');",
    );
    assert_eq!(item.image_urls.len(), 1, "{item:?}");
    assert!(
        item.output
            .as_deref()
            .unwrap_or_default()
            .contains("CUA_CONFIG=")
    );
    let item = run(
        &b,
        &b_events,
        "jsRepl.write('OTHER_SESSION=' + typeof michelleIsolationMarker);",
    );
    assert!(
        item.output
            .as_deref()
            .unwrap_or_default()
            .contains("OTHER_SESSION=undefined")
    );
    let item = run(
        &a,
        &a_events,
        "jsRepl.write('PERSISTED=' + ++michelleIsolationMarker);",
    );
    assert!(
        item.output
            .as_deref()
            .unwrap_or_default()
            .contains("PERSISTED=42")
    );
    drop(a);
    std::thread::sleep(Duration::from_millis(300));
    let item = run(
        &b,
        &b_events,
        "jsRepl.write('SURVIVED=other session closed');",
    );
    assert!(
        item.output
            .as_deref()
            .unwrap_or_default()
            .contains("SURVIVED=other session closed")
    );
    drop(b);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let servers = opencode_api::list_mcp(&cleanup.service.endpoint(), &directory).unwrap();
        if servers.iter().all(|entry| entry["name"] != server) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the final lease must unregister the MCP server"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}
