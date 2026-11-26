use super::super::one_shot::{
    CODEX_TITLE_MODEL, codex_title_thread_params, codex_title_turn_params, normalize_codex_title,
};
use std::path::Path;

use uuid::Uuid;

use super::*;

#[cfg(unix)]
#[test]
fn compact_uses_native_rpc_and_reports_progress_and_errors() {
    use std::os::unix::fs::PermissionsExt as _;

    for automatic in [false, true] {
        let directory = std::env::temp_dir().join(format!("michelle-compact-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let binary = directory.join("codex");
        fs::write(&binary, include_str!("../../fixtures/codex_fork.sh")).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        let commands = crate::composer_complete::discover_slash_commands(
            crate::model::ProviderKind::Codex,
            &directory,
            Some(binary.to_str().unwrap()),
        );
        assert!(commands.iter().any(|command| {
            command.name == "compact"
                && command.scope == michelle_protocol::composer::CommandScope::Builtin
                && command.template.is_none()
                && command.argument_hint.is_none()
        }));

        let (events, received) = crate::driver::test_event_channel();
        let driver = CodexDriver::start(
            DriverStartOptions {
                binary,
                cwd: directory.clone(),
                mode: RuntimeMode::Ask,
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
        .unwrap();
        if automatic {
            driver
                .commands
                .send(CommandMessage::TurnFinished {
                    success: true,
                    context_tokens: Some(200_001),
                    completed_at: Instant::now() - Duration::from_secs(29 * 60),
                })
                .unwrap();
        } else {
            driver.prompt("/compact \n".into());
        }
        let mut progress = Vec::new();
        let mut started = false;
        loop {
            match received.recv_timeout(Duration::from_secs(5)).unwrap() {
                DriverEvent::TurnStarted => {
                    assert!(
                        !automatic,
                        "automatic compaction started a user-facing turn"
                    );
                    started = true;
                }
                DriverEvent::RichActivity(activity) => {
                    let complete = activity.complete;
                    progress.push(activity);
                    if automatic && complete {
                        break;
                    }
                }
                DriverEvent::TurnFinished { success, .. } => {
                    assert!(
                        !automatic,
                        "automatic compaction finished a user-facing turn"
                    );
                    assert!(success);
                    break;
                }
                DriverEvent::TextDelta(text) => panic!("command reached model input: {text}"),
                DriverEvent::Error(error) => panic!("compaction failed: {error}"),
                _ => {}
            }
        }
        assert_eq!(started, !automatic);
        assert_eq!(progress.len(), 2);
        assert_eq!(progress[0].source_id.as_deref(), Some("compact-1"));
        assert_eq!(progress[0].source_id, progress[1].source_id);
        assert!(!progress[0].complete);
        assert!(progress[1].complete);
        assert_eq!(progress[0].title, tr!("activity.compacting_context"));
        assert_eq!(progress[1].title, tr!("activity.compacted_context"));

        driver.prompt("/compact".into());
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(5)).unwrap(),
            DriverEvent::Error(error) if error == "Compaction failed"
        ));
        driver.prompt("Continue".into());
        let mut started = false;
        loop {
            match received.recv_timeout(Duration::from_secs(5)).unwrap() {
                DriverEvent::TurnStarted => started = true,
                DriverEvent::TextDelta(text) => assert_eq!(text, "OK"),
                DriverEvent::TurnFinished { success, .. } => {
                    assert!(started, "the next user turn must still report its start");
                    assert!(success);
                    break;
                }
                DriverEvent::Error(error) => panic!("next prompt failed: {error}"),
                _ => {}
            }
        }
        drop(driver);
        while !matches!(
            received.recv_timeout(Duration::from_secs(5)).unwrap(),
            DriverEvent::ProcessExited
        ) {}
        fs::remove_dir_all(directory).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn fork_releases_its_writer_before_a_new_driver_sends_a_message() {
    use std::os::unix::fs::PermissionsExt as _;

    let directory = std::env::temp_dir().join(format!("michelle-codex-fork-{}", Uuid::new_v4()));
    fs::create_dir_all(&directory).unwrap();
    let binary = directory.join("codex");
    fs::write(&binary, include_str!("../../fixtures/codex_fork.sh")).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let start = |cursor| {
        let (events, received) = crate::driver::test_event_channel();
        let driver = CodexDriver::start(
            DriverStartOptions {
                binary: binary.clone(),
                cwd: directory.clone(),
                mode: RuntimeMode::Ask,
                model: None,
                reasoning_effort: None,
                service_tier: None,
                context_window: None,
                agent_preset: None,
                computer_use_enabled: false,
                provider_cursor: Some(cursor),
            },
            events,
        )
        .unwrap();
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(5)).unwrap(),
            DriverEvent::Connected { .. }
        ));
        (driver, received)
    };
    let (source, source_events) = start(ProviderResumeCursor::Codex {
        thread_id: "thread-original".to_owned(),
    });

    // A fork error belongs to its caller, not the source transcript.
    assert!(
        source
            .fork(0)
            .unwrap_err()
            .to_string()
            .contains("Cannot fork this turn")
    );
    let cursor = source.fork(1).unwrap();
    assert!(matches!(
        &cursor,
        ProviderResumeCursor::Codex { thread_id } if thread_id == "thread-fork"
    ));
    let (fork, fork_events) = start(cursor);

    for (driver, events) in [(&fork, &fork_events), (&source, &source_events)] {
        driver.prompt("Continue this conversation".into());
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut text = String::new();
        loop {
            match events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                DriverEvent::TextDelta(delta) => text.push_str(&delta),
                DriverEvent::TurnFinished { success, .. } => {
                    assert!(success);
                    assert_eq!(text, "OK");
                    break;
                }
                DriverEvent::Error(error) => panic!("Codex reported: {error}"),
                DriverEvent::ProcessExited => panic!("Codex exited before completing the turn"),
                _ => {}
            }
        }
    }

    drop(fork);
    drop(source);
    for events in [&fork_events, &source_events] {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(
            events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap(),
            DriverEvent::ProcessExited
        ) {}
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
#[ignore = "requires an installed, authenticated codex"]
fn codex_fork_preserves_history_and_both_sessions_against_real_cli() {
    let binary = crate::command_env::find_executable("codex").expect("codex is not installed");
    let cwd = std::env::temp_dir().join(format!("michelle-codex-live-fork-{}", Uuid::new_v4()));
    fs::create_dir_all(&cwd).unwrap();
    let start = |cursor| {
        let (events, received) = crate::driver::test_event_channel();
        let driver = CodexDriver::start(
            DriverStartOptions {
                binary: binary.clone(),
                cwd: cwd.clone(),
                mode: RuntimeMode::Ask,
                model: Some(CODEX_TITLE_MODEL.to_owned()),
                reasoning_effort: Some("low".to_owned()),
                service_tier: None,
                context_window: None,
                agent_preset: None,
                computer_use_enabled: false,
                provider_cursor: cursor,
            },
            events,
        )
        .unwrap();
        (driver, received)
    };
    let prompt =
        |driver: &CodexDriver, events: &crossbeam_channel::Receiver<DriverEvent>, message: &str| {
            driver.prompt(message.to_owned());
            let deadline = Instant::now() + Duration::from_secs(90);
            let mut text = String::new();
            loop {
                match events
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap()
                {
                    DriverEvent::Connected { provider_cursor } => {
                        eprintln!("live fork test cursor: {provider_cursor:?}");
                    }
                    DriverEvent::TextDelta(delta) => text.push_str(&delta),
                    DriverEvent::TurnFinished { success, summary } => {
                        assert!(success, "Codex failed: {summary:?}");
                        return text;
                    }
                    DriverEvent::Error(error) => panic!("Codex reported: {error}"),
                    DriverEvent::ProcessExited => panic!("Codex exited before completing the turn"),
                    _ => {}
                }
            }
        };
    let (source, source_events) = start(None);
    prompt(
        &source,
        &source_events,
        "The current test word is ORCHID. Reply exactly OK. Do not use any tools.",
    );
    prompt(
        &source,
        &source_events,
        "The current test word is now MAPLE. Reply exactly OK. Do not use any tools.",
    );
    let (fork, fork_events) = start(Some(source.fork(1).unwrap()));
    let question = "What is the current test word? Reply with only that word. Do not use tools.";
    assert_eq!(prompt(&fork, &fork_events, question).trim(), "ORCHID");
    assert_eq!(prompt(&source, &source_events, question).trim(), "MAPLE");
    drop(fork);
    drop(source);
    for events in [&fork_events, &source_events] {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !matches!(
            events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap(),
            DriverEvent::ProcessExited
        ) {}
    }
    fs::remove_dir_all(cwd).unwrap();
}

struct GoalHarness {
    thread_id: Mutex<Option<String>>,
    turn_id: Mutex<Option<String>>,
    turn_ids: Mutex<Vec<String>>,
    rollbacks: Mutex<HashMap<u64, (usize, Sender<Result<(), String>>)>>,
    steers: Mutex<HashMap<u64, String>>,
    background: Mutex<BackgroundRpcState>,
    goals: Mutex<GoalRpcState>,
    commands: Sender<CommandMessage>,
    command_rx: crossbeam_channel::Receiver<CommandMessage>,
    events: crate::driver::DriverEventSender,
    received: crossbeam_channel::Receiver<DriverEvent>,
}

impl GoalHarness {
    fn new() -> Self {
        let (events, received) = crate::driver::test_event_channel();
        let (commands, command_rx) = unbounded();
        Self {
            thread_id: Mutex::new(Some("thread-1".to_owned())),
            turn_id: Mutex::new(None),
            turn_ids: Mutex::new(Vec::new()),
            rollbacks: Mutex::new(HashMap::new()),
            steers: Mutex::new(HashMap::new()),
            background: Mutex::new(BackgroundRpcState::default()),
            goals: Mutex::new(GoalRpcState::default()),
            commands,
            command_rx,
            events,
            received,
        }
    }

    fn handle(&self, value: Value) {
        let mut stream_state = CodexStreamState::default();
        stream_state.handle_message(
            value,
            &self.thread_id,
            &self.turn_id,
            &self.turn_ids,
            &self.rollbacks,
            &self.steers,
            &self.background,
            &self.goals,
            &self.commands,
            &self.events,
        );
    }
}

#[test]
fn idle_compaction_receives_latest_context_instead_of_cumulative_usage() {
    let harness = GoalHarness::new();
    let mut stream_state = CodexStreamState::default();
    for tokens in [Some(200_001), Some(200_000), Some(0), None] {
        let mut messages = vec![json!({
            "method": "turn/started",
            "params": {"turn": {"id": "turn-1"}}
        })];
        if let Some(tokens) = tokens {
            messages.push(json!({
                "method": "thread/tokenUsage/updated",
                "params": {"tokenUsage": {
                    "last": {"totalTokens": tokens},
                    "total": {"totalTokens": 1_000_000}
                }}
            }));
        }
        messages.push(json!({
            "method": "turn/completed",
            "params": {"turn": {"status": "completed"}}
        }));
        for message in messages {
            stream_state.handle_message(
                message,
                &harness.thread_id,
                &harness.turn_id,
                &harness.turn_ids,
                &harness.rollbacks,
                &harness.steers,
                &harness.background,
                &harness.goals,
                &harness.commands,
                &harness.events,
            );
        }
        let mut commands = harness.command_rx.try_iter();
        assert!(matches!(commands.next(), Some(CommandMessage::TurnStarted)));
        assert!(matches!(
            commands.next(),
            Some(CommandMessage::TurnFinished { success: true, context_tokens, .. })
                if context_tokens == tokens
        ));
    }
}

#[test]
fn rejected_automatic_compaction_does_not_silence_the_next_turn() {
    let harness = GoalHarness::new();
    let mut stream_state = CodexStreamState::default();
    *stream_state.automatic_compaction_request.lock() = Some(42);
    for (message, pending) in [
        (
            json!({"id": 41, "error": {"message": "Unrelated error"}}),
            Some(42),
        ),
        (
            json!({"id": 42, "error": {"message": "Compaction failed"}}),
            None,
        ),
        (
            json!({"method": "turn/started", "params": {"turn": {"id": "next"}}}),
            None,
        ),
        (
            json!({"method": "turn/completed", "params": {"turn": {"status": "completed"}}}),
            None,
        ),
    ] {
        stream_state.handle_message(
            message,
            &harness.thread_id,
            &harness.turn_id,
            &harness.turn_ids,
            &harness.rollbacks,
            &harness.steers,
            &harness.background,
            &harness.goals,
            &harness.commands,
            &harness.events,
        );
        assert_eq!(*stream_state.automatic_compaction_request.lock(), pending);
    }
    let events = harness.received.try_iter().collect::<Vec<_>>();
    assert!(matches!(events.as_slice(), [
        DriverEvent::Error(unrelated),
        DriverEvent::Error(compaction),
        DriverEvent::TurnStarted,
        DriverEvent::TurnFinished { success: true, .. },
    ] if unrelated == "Unrelated error" && compaction == "Compaction failed"));
}

fn goal_json() -> Value {
    json!({
        "threadId": "thread-1",
        "objective": "Improve benchmark coverage",
        "status": "active",
        "tokenBudget": 50000,
        "tokensUsed": 12500,
        "timeUsedSeconds": 90,
        "createdAt": 1,
        "updatedAt": 2
    })
}

#[test]
fn goal_set_responses_become_goal_updates() {
    let harness = GoalHarness::new();
    harness.goals.lock().pending.insert(42, PendingGoalRpc::Set);
    harness.handle(json!({"id": 42, "result": {"goal": goal_json()}}));

    let Ok(DriverEvent::GoalUpdated(Some(goal))) = harness.received.try_recv() else {
        panic!("a set response must produce a goal update");
    };
    assert_eq!(goal.objective, "Improve benchmark coverage");
    assert_eq!(goal.status, ThreadGoalStatus::Active);
    assert_eq!(goal.token_budget, Some(50_000));
    assert_eq!(goal.tokens_used, 12_500);
}

#[test]
fn goal_replace_clears_then_chains_the_set() {
    let harness = GoalHarness::new();
    harness.goals.lock().pending.insert(
        7,
        PendingGoalRpc::ClearThenSet {
            objective: Some("New objective".into()),
            status: Some(ThreadGoalStatus::Active),
        },
    );
    harness.handle(json!({"id": 7, "result": {"cleared": true}}));

    assert!(matches!(
        harness.received.try_recv(),
        Ok(DriverEvent::GoalUpdated(None))
    ));
    let Ok(CommandMessage::Goal(GoalOperation::Set {
        objective,
        status,
        replace,
    })) = harness.command_rx.try_recv()
    else {
        panic!("a successful clear must chain the held set");
    };
    assert_eq!(objective.as_deref(), Some("New objective"));
    assert_eq!(status, Some(ThreadGoalStatus::Active));
    assert!(!replace);
}

#[test]
fn goal_notifications_track_only_the_open_thread() {
    let harness = GoalHarness::new();
    harness.handle(json!({
        "method": "thread/goal/updated",
        "params": {"threadId": "thread-1", "turnId": null, "goal": goal_json()}
    }));
    assert!(matches!(
        harness.received.try_recv(),
        Ok(DriverEvent::GoalUpdated(Some(_)))
    ));

    harness.handle(json!({
        "method": "thread/goal/updated",
        "params": {"threadId": "other-thread", "turnId": null, "goal": goal_json()}
    }));
    assert!(harness.received.try_recv().is_err());

    harness.handle(json!({
        "method": "thread/goal/cleared",
        "params": {"threadId": "thread-1"}
    }));
    assert!(matches!(
        harness.received.try_recv(),
        Ok(DriverEvent::GoalUpdated(None))
    ));
}

#[test]
fn quiet_goal_probe_failure_marks_goals_unsupported_silently() {
    let harness = GoalHarness::new();
    harness
        .goals
        .lock()
        .pending
        .insert(9, PendingGoalRpc::Get { quiet: true });
    harness.handle(json!({"id": 9, "error": {"code": -32601, "message": "Method not found"}}));

    assert!(harness.goals.lock().unsupported);
    assert!(harness.received.try_recv().is_err());
}

#[test]
fn user_goal_mutation_failures_surface_the_provider_error() {
    let harness = GoalHarness::new();
    harness
        .goals
        .lock()
        .pending
        .insert(11, PendingGoalRpc::Clear);
    harness.handle(json!({
        "id": 11,
        "error": {"message": "ephemeral thread does not support goals: thread-1"}
    }));

    let Ok(DriverEvent::Error(message)) = harness.received.try_recv() else {
        panic!("a failed clear must surface the provider error");
    };
    assert!(message.contains("ephemeral thread"));
}

#[test]
fn goal_set_params_omit_unchanged_fields() {
    let params = goal_set_params("thread-1", None, Some(ThreadGoalStatus::Paused));
    assert_eq!(params["threadId"], "thread-1");
    assert_eq!(params["status"], "paused");
    assert!(params.get("objective").is_none());

    let params = goal_set_params(
        "thread-1",
        Some("Ship it".into()),
        Some(ThreadGoalStatus::UsageLimited),
    );
    assert_eq!(params["objective"], "Ship it");
    // Codex's own camelCase status vocabulary crosses the wire.
    assert_eq!(params["status"], "usageLimited");
}

#[test]
fn parses_current_app_server_user_input_questions() {
    let questions = codex_user_input_questions(&json!({
        "threadId": "thread-1",
        "turnId": "turn-1",
        "itemId": "item-1",
        "questions": [{
            "id": "deployment",
            "header": "Environment",
            "question": "Where should this deploy?",
            "options": [{
                "label": "Preview",
                "description": "Create a preview deployment"
            }],
            "isOther": true,
            "isSecret": false
        }]
    }));

    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].id, "deployment");
    assert_eq!(questions[0].header, "Environment");
    assert_eq!(questions[0].options[0].label, "Preview");
    assert!(!questions[0].multi_select);
}

#[test]
fn normalizes_structured_and_plain_codex_titles() {
    assert_eq!(
        normalize_codex_title("\"Fix Provider Task Titles\"").as_deref(),
        Some("Fix Provider Task Titles")
    );
    assert_eq!(
        normalize_codex_title("Title: **Repair title updates.**").as_deref(),
        Some("Repair title updates")
    );
    assert_eq!(normalize_codex_title("```\n\n```"), None);
}

#[test]
fn recognizes_only_the_started_main_codex_turn() {
    let started = json!({
        "method":"turn/started",
        "params":{"threadId":"thread-1","turn":{"status":"inProgress"}}
    });
    assert!(is_codex_turn_started(&started, Some("thread-1")));
    assert!(!is_codex_turn_started(&started, Some("thread-2")));
    assert!(!is_codex_turn_started(&started, None));
}

#[test]
fn title_generation_uses_luna_low_and_only_the_user_message() {
    let thread = codex_title_thread_params(Path::new("/tmp/project"));
    let turn = codex_title_turn_params("title-thread", "Fix task titles");

    assert_eq!(thread["model"], "gpt-5.6-luna");
    assert_eq!(turn["effort"], "low");
    assert_eq!(
        turn["input"],
        json!([{"type":"text","text":"Fix task titles"}])
    );
}

#[test]
#[ignore = "requires an installed, authenticated codex"]
fn codex_title_generation_against_the_real_cli() {
    let binary = crate::command_env::find_executable("codex").expect("codex is not installed");
    let title = generate_codex_title(
        &binary,
        &std::env::temp_dir(),
        "Find why provider-generated task titles never replace the first prompt and fix it.",
    )
    .expect("Codex should generate a task title");
    assert!(!title.is_empty());
    assert!(title.chars().count() <= 80);
}

#[test]
fn turns_request_readable_reasoning_summaries() {
    let params = turn_start_params(
        "thread-1",
        "Inspect the failure".into(),
        "never",
        "user",
        "danger-full-access",
    );

    assert_eq!(params["summary"], "auto");
    assert_eq!(params["threadId"], "thread-1");
    assert_eq!(params["input"][0]["text"], "Inspect the failure");
}

#[test]
fn access_modes_match_codex_permission_profiles() {
    assert_eq!(
        codex_permissions(RuntimeMode::Ask),
        ("untrusted", "read-only", "user")
    );
    assert_eq!(
        codex_permissions(RuntimeMode::AutoAcceptEdits),
        ("on-request", "workspace-write", "user")
    );
    assert_eq!(
        codex_permissions(RuntimeMode::Auto),
        ("on-request", "workspace-write", "auto_review")
    );
    assert_eq!(
        codex_permissions(RuntimeMode::FullAccess),
        ("never", "danger-full-access", "user")
    );
}

fn session_options(mode: RuntimeMode, model: &str) -> SessionOptions {
    SessionOptions {
        mode,
        model: Some(model.to_owned()),
        reasoning_effort: None,
        service_tier: None,
        context_window: None,
    }
}

#[test]
fn model_changes_reach_the_running_thread_but_mode_changes_ask_for_a_restart() {
    let (commands, command_rx) = unbounded();
    let driver = CodexDriver {
        commands,
        binary: PathBuf::from("codex"),
        cwd: std::env::temp_dir(),
        mode: RuntimeMode::FullAccess,
        computer_use_process_directory: None,
        computer_use_server_path: None,
        computer_use_preview_monitor: None,
    };

    assert!(driver.apply_options(session_options(RuntimeMode::FullAccess, "gpt-5-codex")));
    assert!(matches!(
        command_rx.try_recv(),
        Ok(CommandMessage::Options(_))
    ));

    // This changes the sandbox the running thread was opened with.
    assert!(!driver.apply_options(session_options(RuntimeMode::Ask, "gpt-5-codex")));
    assert!(command_rx.try_recv().is_err());
}

#[test]
fn missing_launcher_dependencies_are_visible() {
    assert!(is_visible_stderr_notice(
        "env: node: No such file or directory"
    ));
}

#[test]
fn startup_configuration_errors_are_visible() {
    assert!(is_visible_stderr_notice(
        "Error: error loading default config after config error: invalid transport"
    ));
}

#[test]
fn computer_use_command_configuration_follows_the_setting() {
    let mut disabled = Command::new("/usr/bin/true");
    configure_computer_use_command(&mut disabled, None);
    let disabled_arguments = disabled
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert!(disabled_arguments.is_empty());
    assert!(
        disabled
            .get_envs()
            .all(|(name, _)| { !name.to_string_lossy().starts_with("MICHELLE_COMPUTER_USE_") })
    );

    let config = CodexComputerUseConfig {
        server_path: PathBuf::from("/tmp/michelle-computer-use-server"),
        server: toml_string("/tmp/michelle-computer-use-server"),
        repl: toml_string("/tmp/michelle"),
        skill_root: PathBuf::from("/tmp/michelle-computer-use-skill"),
        process_directory: PathBuf::from("/tmp/michelle-computer-use-processes"),
        process_directory_config: toml_string("/tmp/michelle-computer-use-processes"),
    };
    let mut enabled = Command::new("/usr/bin/true");
    configure_computer_use_command(&mut enabled, Some(&config));
    let enabled_arguments = enabled
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    // The raw helper must never be registered as a Codex MCP server: the
    // Michelle REPL owns it and exposes only `cua` inside JavaScript.
    assert!(
        !enabled_arguments
            .iter()
            .any(|argument| argument.contains("mcp_servers.michelle_computer_use"))
    );
    assert!(
        enabled_arguments
            .iter()
            .any(|argument| argument.contains("mcp_servers.michelle_js_repl.command"))
    );
    assert!(
        enabled_arguments
            .iter()
            .any(|argument| { argument == "mcp_servers.michelle_js_repl.args=[]" })
    );
    assert!(
        enabled_arguments
            .iter()
            .any(|argument| argument == DISABLE_EXTERNAL_COMPUTER_USE_PLUGIN)
    );
    assert!(
        enabled_arguments
            .iter()
            .any(|argument| argument == DISABLE_EXTERNAL_COMPUTER_USE_MCP)
    );
    assert!(
        enabled_arguments
            .iter()
            .any(|argument| argument == DISABLE_EXTERNAL_COMPUTER_USE_SKILL)
    );
    assert!(
        enabled_arguments
            .iter()
            .any(|argument| argument == DISABLE_CODEX_NODE_REPL)
    );
    assert!(
        enabled_arguments
            .iter()
            .any(|argument| argument == DISABLE_CODEX_NODE_REPL_COMMAND)
    );
    assert!(
        enabled
            .get_envs()
            .any(|(name, _)| { name.to_string_lossy() == "MICHELLE_COMPUTER_USE_SERVER" })
    );
}

#[test]
fn computer_use_process_registry_accepts_only_pid_files() {
    let directory = std::env::temp_dir().join(format!(
        "michelle-computer-use-process-test-{}",
        Uuid::new_v4().simple()
    ));
    fs::create_dir_all(directory.join("456")).unwrap();
    fs::write(directory.join("123"), []).unwrap();
    fs::write(directory.join("not-a-pid"), []).unwrap();

    let processes = computer_use_runtime::registered_processes(&directory);
    assert_eq!(processes.len(), 1);
    assert_eq!(processes[0].0, 123);
    assert_eq!(processes[0].1, directory.join("123"));

    fs::remove_dir_all(directory).unwrap();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn computer_use_cleanup_verifies_the_registered_executable() {
    let current = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    assert_eq!(
        computer_use_runtime::process_executable(std::process::id() as i32),
        Some(current)
    );
}

#[test]
fn provider_thread_names_are_forwarded_only_for_the_current_thread() {
    let thread_id = Mutex::new(None);
    let turn_id = Mutex::new(None);
    let turn_ids = Mutex::new(Vec::new());
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();
    let mut send = |value| {
        stream_state.handle_message(
            value,
            &thread_id,
            &turn_id,
            &turn_ids,
            &pending_rollbacks,
            &pending_steers,
            &background_rpcs,
            &goal_rpcs,
            &goal_commands,
            &event_tx,
        );
    };

    // `thread/start` and `thread/resume` both return the current name.
    send(json!({
        "id": 1,
        "result": {
            "thread": {
                "id": "thread-1",
                "name": "Initial provider title",
                "turns": []
            }
        }
    }));
    assert!(matches!(
        event_rx.try_recv().unwrap(),
        DriverEvent::AutoTitleUpdated(Some(title)) if title == "Initial provider title"
    ));
    assert!(matches!(
        event_rx.try_recv().unwrap(),
        DriverEvent::Connected {
            provider_cursor: Some(ProviderResumeCursor::Codex { thread_id })
        } if thread_id == "thread-1"
    ));

    // Exact notification shape from Codex's generated app-server protocol.
    send(json!({
        "method": "thread/name/updated",
        "params": {"threadId": "thread-1", "threadName": "Updated provider title"}
    }));
    assert!(matches!(
        event_rx.try_recv().unwrap(),
        DriverEvent::AutoTitleUpdated(Some(title)) if title == "Updated provider title"
    ));

    send(json!({
        "method": "thread/name/updated",
        "params": {"threadId": "another-thread", "threadName": "Not ours"}
    }));
    assert!(event_rx.try_recv().is_err());
}

#[test]
fn rollback_rpc_responses_are_routed_to_the_waiting_request() {
    let thread_id = Mutex::new(Some("thread-1".to_owned()));
    let turn_id = Mutex::new(None);
    let turn_ids = Mutex::new(vec!["turn-1".to_owned(), "turn-2".to_owned()]);
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    let (response_tx, response_rx) = bounded(1);
    pending_rollbacks.lock().insert(42, (1, response_tx));
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();

    stream_state.handle_message(
        json!({"id": 42, "result": {}}),
        &thread_id,
        &turn_id,
        &turn_ids,
        &pending_rollbacks,
        &pending_steers,
        &background_rpcs,
        &goal_rpcs,
        &goal_commands,
        &event_tx,
    );

    assert_eq!(response_rx.recv().unwrap(), Ok(()));
    assert!(pending_rollbacks.lock().is_empty());
    assert_eq!(*turn_ids.lock(), vec!["turn-1".to_owned()]);
    assert!(event_rx.try_recv().is_err());
}

#[test]
fn rollback_rpc_errors_are_returned_without_becoming_stream_errors() {
    let thread_id = Mutex::new(Some("thread-1".to_owned()));
    let turn_id = Mutex::new(None);
    let turn_ids = Mutex::new(vec!["turn-1".to_owned()]);
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    let (response_tx, response_rx) = bounded(1);
    pending_rollbacks.lock().insert(43, (1, response_tx));
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();

    stream_state.handle_message(
        json!({"id": 43, "error": {"message": "cannot roll back"}}),
        &thread_id,
        &turn_id,
        &turn_ids,
        &pending_rollbacks,
        &pending_steers,
        &background_rpcs,
        &goal_rpcs,
        &goal_commands,
        &event_tx,
    );

    assert_eq!(
        response_rx.recv().unwrap(),
        Err("cannot roll back".to_owned())
    );
    assert_eq!(*turn_ids.lock(), vec!["turn-1".to_owned()]);
    assert!(event_rx.try_recv().is_err());
}

#[test]
fn reasoning_parts_are_separated_from_each_other() {
    // Codex numbers reasoning parts but sends no separator with the deltas, so
    // appending them verbatim runs the headers together as `**one****two**`.
    let thread_id = Mutex::new(Some("thread-1".to_owned()));
    let turn_id = Mutex::new(Some("turn-1".to_owned()));
    let turn_ids = Mutex::new(vec!["turn-1".to_owned()]);
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();

    let deltas = [
        (0, "**Evaluating cleanup**"),
        (1, "**Analyzing methods**"),
        (1, " and detection"),
    ];
    for (summary_index, delta) in deltas {
        stream_state.handle_message(
            json!({
                "method": "item/reasoning/summaryTextDelta",
                "params": {
                    "threadId": "thread-1",
                    "turnId": "turn-1",
                    "itemId": "item-1",
                    "summaryIndex": summary_index,
                    "delta": delta,
                }
            }),
            &thread_id,
            &turn_id,
            &turn_ids,
            &pending_rollbacks,
            &pending_steers,
            &background_rpcs,
            &goal_rpcs,
            &goal_commands,
            &event_tx,
        );
    }

    let mut reasoning = String::new();
    while let Ok(event) = event_rx.try_recv() {
        match event {
            DriverEvent::ReasoningDelta(delta) => reasoning.push_str(&delta),
            other => panic!("expected reasoning deltas, got {other:?}"),
        }
    }

    assert_eq!(
        reasoning,
        "**Evaluating cleanup**\n\n**Analyzing methods** and detection"
    );
}

#[test]
fn steer_rpc_success_is_reported_as_an_accepted_steer() {
    let thread_id = Mutex::new(Some("thread-1".to_owned()));
    let turn_id = Mutex::new(Some("turn-9".to_owned()));
    let turn_ids = Mutex::new(vec!["turn-9".to_owned()]);
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    pending_steers
        .lock()
        .insert(50, "Focus on the failing tests first".to_owned());
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();

    stream_state.handle_message(
        json!({"id": 50, "result": {"turnId": "turn-9"}}),
        &thread_id,
        &turn_id,
        &turn_ids,
        &pending_rollbacks,
        &pending_steers,
        &background_rpcs,
        &goal_rpcs,
        &goal_commands,
        &event_tx,
    );

    assert!(pending_steers.lock().is_empty());
    match event_rx.try_recv().unwrap() {
        DriverEvent::SteerAccepted { message } => {
            assert_eq!(message, "Focus on the failing tests first");
        }
        other => panic!("expected an accepted steer, got {other:?}"),
    }
    assert!(event_rx.try_recv().is_err());
}

#[test]
fn steer_rpc_errors_fall_back_to_a_rejected_steer() {
    let thread_id = Mutex::new(Some("thread-1".to_owned()));
    let turn_id = Mutex::new(Some("turn-9".to_owned()));
    let turn_ids = Mutex::new(vec!["turn-9".to_owned()]);
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    pending_steers.lock().insert(51, "Steer me".to_owned());
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();

    stream_state.handle_message(
        json!({"id": 51, "error": {"message": "expected turn mismatch"}}),
        &thread_id,
        &turn_id,
        &turn_ids,
        &pending_rollbacks,
        &pending_steers,
        &background_rpcs,
        &goal_rpcs,
        &goal_commands,
        &event_tx,
    );

    assert!(pending_steers.lock().is_empty());
    match event_rx.try_recv().unwrap() {
        DriverEvent::SteerRejected { message, reason } => {
            assert_eq!(message, "Steer me");
            assert_eq!(reason, "expected turn mismatch");
        }
        other => panic!("expected a rejected steer, got {other:?}"),
    }
    assert!(event_rx.try_recv().is_err());
}

#[test]
fn fork_turn_selection_keeps_the_requested_completed_prefix() {
    let turns = vec!["turn-1".into(), "turn-2".into(), "turn-3".into()];

    assert_eq!(fork_last_turn_id(&turns, 0), Ok("turn-3".into()));
    assert_eq!(fork_last_turn_id(&turns, 2), Ok("turn-1".into()));
    assert!(fork_last_turn_id(&turns, 3).is_err());
}

#[test]
fn background_terminal_snapshot_preserves_native_control_ids() {
    let item = codex_background_terminal(&json!({
        "itemId": "item-7",
        "processId": "process-9",
        "command": "bun run dev",
        "cwd": "/tmp/project",
        "osPid": 123,
        "cpuPercent": 1.5,
        "rssKb": 4096
    }))
    .unwrap();
    assert_eq!(item.key.provider_id, "item-7");
    assert_eq!(item.control_id.as_deref(), Some("process-9"));
    assert_eq!(item.status, BackgroundWorkStatus::Running);
    assert!(item.background && item.can_stop);
}

#[test]
fn background_terminal_list_responses_reconcile_the_registry() {
    let thread_id = Mutex::new(Some("thread-1".to_owned()));
    let turn_id = Mutex::new(None);
    let turn_ids = Mutex::new(Vec::new());
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    background_rpcs.lock().lists.insert(70);
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();

    stream_state.handle_message(
        json!({
            "id": 70,
            "result": {"data": [{
                "itemId": "item-7",
                "processId": "process-9",
                "command": "bun run dev",
                "cwd": "/tmp/project"
            }]}
        }),
        &thread_id,
        &turn_id,
        &turn_ids,
        &pending_rollbacks,
        &pending_steers,
        &background_rpcs,
        &goal_rpcs,
        &goal_commands,
        &event_tx,
    );

    let DriverEvent::BackgroundWork(BackgroundWorkEvent::ReconcileProcesses { items }) =
        event_rx.try_recv().unwrap()
    else {
        panic!("the terminal snapshot should be reconciled");
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].control_id.as_deref(), Some("process-9"));
    assert!(background_rpcs.lock().lists.is_empty());
}

#[test]
fn collab_agent_states_become_subagent_work() {
    let items = codex_subagent_work(&json!({
        "type": "collabAgentToolCall",
        "id": "collab-1",
        "tool": "spawnAgent",
        "prompt": "Inspect the parser\nand report back",
        "senderThreadId": "root-thread",
        "agentsStates": {
            "agent-thread": {"status": "running", "message": "Reading source"}
        }
    }));
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].key.kind, BackgroundWorkKind::Subagent);
    assert_eq!(items[0].key.provider_id, "agent-thread");
    assert_eq!(items[0].origin_activity_id.as_deref(), Some("collab-1"));
    assert_eq!(items[0].status, BackgroundWorkStatus::Running);
}

#[test]
fn web_search_titles_never_end_with_an_empty_query() {
    let batch_open = json!({
        "type": "webSearch",
        "query": "",
        "action": { "type": "other" },
        "results": [{ "url": "https://openai.com" }, { "url": "https://deepseek.com" }]
    });
    let nested_query = json!({
        "type": "webSearch",
        "query": "",
        "action": { "type": "search", "queries": ["GPT-5.6 Luna official"] }
    });

    assert_eq!(codex_item_title(&batch_open), "Browsed 2 pages");
    assert_eq!(
        codex_item_title(&nested_query),
        "Search for GPT-5.6 Luna official"
    );
}

#[test]
fn web_search_titles_describe_open_and_find_actions() {
    let open = json!({
        "type": "webSearch",
        "query": "",
        "action": { "type": "openPage", "url": "https://openai.com" }
    });
    let find = json!({
        "type": "webSearch",
        "query": "",
        "action": {
            "type": "findInPage",
            "pattern": "pricing",
            "url": "https://openai.com"
        }
    });

    assert_eq!(codex_item_title(&open), "Open https://openai.com");
    assert_eq!(
        codex_item_title(&find),
        "Find pricing in https://openai.com"
    );
}

#[test]
fn mcp_activity_keeps_native_server_and_tool_names() {
    let thread_id = Mutex::new(Some("thread-1".to_owned()));
    let turn_id = Mutex::new(Some("turn-9".to_owned()));
    let turn_ids = Mutex::new(vec!["turn-9".to_owned()]);
    let pending_rollbacks = Mutex::new(HashMap::new());
    let pending_steers = Mutex::new(HashMap::new());
    let background_rpcs = Mutex::new(BackgroundRpcState::default());
    let goal_rpcs = Mutex::new(GoalRpcState::default());
    let (goal_commands, _goal_command_rx) = unbounded();
    let (event_tx, event_rx) = unbounded();
    let mut stream_state = CodexStreamState::default();
    for method in ["item/started", "item/completed"] {
        stream_state.handle_message(
            json!({
                "method": method, "params": {
                    "threadId": "thread-1", "turnId": "turn-9", "item": {
                        "id": "cua-call", "type": "mcpToolCall", "server": "michelle_js_repl", "tool": "js",
                        "arguments": {"title": "List running apps via CUA", "code": "cua.list_apps()"}
                    }
                }
            }),
            &thread_id,
            &turn_id,
            &turn_ids,
            &pending_rollbacks,
            &pending_steers,
            &background_rpcs,
            &goal_rpcs,
            &goal_commands,
            &event_tx,

        );
        let DriverEvent::RichActivity(item) = event_rx.try_recv().unwrap() else {
            panic!("expected a tool activity");
        };
        assert_eq!(item.title, "List running apps via CUA");
        assert_eq!(item.tool_name.as_deref(), Some("js"));
        assert_eq!(item.mcp_server.as_deref(), Some("michelle_js_repl"));
        assert_eq!(item.complete, method == "item/completed");
    }
}

#[test]
fn mcp_tool_title_prefers_the_human_facing_argument() {
    let titled = json!({
        "type": "mcpToolCall",
        "server": "michelle_js_repl",
        "tool": "js",
        "arguments": {
            "title": "Inspect Helium browser",
            "code": "cua.list_windows({})"
        }
    });
    let untitled = json!({
        "type": "mcpToolCall",
        "server": "michelle_js_repl",
        "tool": "js",
        "arguments": { "code": "cua.list_apps()" }
    });

    assert_eq!(codex_item_title(&titled), "Inspect Helium browser");
    assert_eq!(codex_item_title(&untitled), "Js");
}

#[test]
fn mcp_file_tools_use_the_shared_file_presentation_metadata() {
    let item = json!({
        "id": "read-1",
        "type": "mcpToolCall",
        "server": "filesystem",
        "tool": "read_file",
        "arguments": {"path": "/tmp/michelle/src/model.rs"},
        "status": "inProgress"
    });

    let kind = codex_activity_kind(&item).expect("MCP call should be an activity");
    let activity = ActivityItem::new(
        Some("read-1".into()),
        kind,
        codex_item_title(&item),
        None,
        false,
    )
    .with_arguments(codex_item_arguments(&item))
    .with_activity_source(Some(&item));

    assert_eq!(activity.kind, ActivityKind::FileRead);
    assert_eq!(
        activity.display_target.as_deref(),
        Some("/tmp/michelle/src/model.rs")
    );
}

#[test]
fn command_actions_use_semantic_file_presentation() {
    for (action, expected_kind, expected_title, expected_target) in [
        (
            json!({
                "type": "read",
                "command": "sed -n '12,20p' crates/michelle-core/src/driver/codex.rs",
                "name": "codex.rs",
                "path": "/tmp/michelle/crates/michelle-core/src/driver/codex.rs"
            }),
            ActivityKind::FileRead,
            tr!("activity.read_file"),
            "/tmp/michelle/crates/michelle-core/src/driver/codex.rs",
        ),
        (
            json!({
                "type": "listFiles",
                "command": "rg --files crates/michelle-core/src",
                "path": "crates/michelle-core/src"
            }),
            ActivityKind::FileList,
            tr!("activity.list_files"),
            "crates/michelle-core/src",
        ),
        (
            json!({
                "type": "search",
                "command": "rg commandActions crates/michelle-core/src",
                "query": "commandActions",
                "path": "crates/michelle-core/src"
            }),
            ActivityKind::FileSearch,
            tr!("activity.search_files"),
            "commandActions",
        ),
    ] {
        let item = json!({
            "id": "command-1",
            "type": "commandExecution",
            "command": action["command"],
            "cwd": "/tmp/michelle",
            "commandActions": [action],
            "status": "completed"
        });

        let kind = codex_activity_kind(&item).expect("command should be an activity");
        let activity = ActivityItem::new(
            Some("command-1".into()),
            kind,
            codex_item_title(&item),
            None,
            true,
        )
        .with_arguments(codex_item_arguments(&item))
        .with_activity_source(Some(&item));

        assert_eq!(activity.kind, expected_kind);
        assert_eq!(activity.title, expected_title);
        assert_eq!(activity.display_target.as_deref(), Some(expected_target));
    }
}

#[test]
fn unknown_or_compound_command_actions_keep_the_raw_command() {
    for command_actions in [
        json!([{"type": "unknown", "command": "sed -i '' file.txt"}]),
        json!([
            {
                "type": "search",
                "command": "rg needle src",
                "query": "needle",
                "path": "src"
            },
            {
                "type": "read",
                "command": "cat src/main.rs",
                "name": "main.rs",
                "path": "/tmp/michelle/src/main.rs"
            }
        ]),
    ] {
        let item = json!({
            "type": "commandExecution",
            "command": "inspect files",
            "cwd": "/tmp/michelle",
            "commandActions": command_actions
        });

        assert_eq!(codex_activity_kind(&item), Some(ActivityKind::Command));
        assert_eq!(codex_item_title(&item), "inspect files");
    }
}

#[test]
fn file_change_arguments_preserve_provider_diff_metadata() {
    let item = json!({
        "id": "patch-1",
        "type": "fileChange",
        "changes": [{
            "path": "src/app.rs",
            "kind": {"type": "update"},
            "diff": "@@ -1 +1,2 @@\n-old\n+new\n+more"
        }],
        "status": "completed"
    });

    let arguments = codex_item_arguments(&item).expect("file changes should be retained");
    let activity = ActivityItem::new(
        Some("patch-1".into()),
        ActivityKind::FileChange,
        codex_item_title(&item),
        None,
        true,
    )
    .with_arguments(Some(arguments));

    assert_eq!(activity.file_changes.len(), 1);
    assert_eq!(activity.file_changes[0].path, "src/app.rs");
    assert_eq!(activity.file_changes[0].additions, Some(2));
    assert_eq!(activity.file_changes[0].deletions, Some(1));
    assert_eq!(codex_item_detail(&item, None), None);
}

#[test]
fn citation_markers_become_stable_markdown_links_across_deltas() {
    let mut state = CodexStreamState::default();
    state.begin_turn();
    state.capture_citations(&json!({
        "type": "webSearch",
        "results": [
            { "ref_id": "turn3view0", "url": "https://openai.com/model" },
            { "ref_id": "turn2view2", "url": "https://deepseek.com/model" }
        ]
    }));

    assert_eq!(state.rewrite_citation_delta("Claim.\u{e200}ci"), "Claim.");
    assert_eq!(
        state.rewrite_citation_delta(
            "te\u{e202}turn3view0\u{e202}turn2view2\u{e201}\nNext. \u{e200}cite\u{e202}turn2view2\u{e201}"
        ),
        "[1](https://openai.com/model) [2](https://deepseek.com/model)\nNext. [2](https://deepseek.com/model)"
    );
    assert!(state.citation_buffer.is_empty());
}

#[test]
fn unknown_citation_markers_are_removed() {
    let mut state = CodexStreamState::default();

    assert_eq!(
        state.rewrite_citation_delta("Claim.\u{e200}cite\u{e202}turn9search0\u{e201} After."),
        "Claim. After."
    );
}

#[test]
fn mcp_image_content_is_removed_from_text_and_kept_as_an_image() {
    let item = json!({
        "type": "mcpToolCall",
        "result": {
            "content": [
                {"type": "text", "text": "Screenshot captured."},
                {"type": "image", "mimeType": "image/png", "data": "aGVsbG8="}
            ]
        }
    });

    assert_eq!(
        codex_item_output(&item).as_deref(),
        Some("Screenshot captured.")
    );
    assert_eq!(
        codex_item_image_urls(&item),
        vec!["data:image/png;base64,aGVsbG8=".to_owned()]
    );
}

#[test]
fn rate_limit_snapshots_become_plan_rows() {
    // Shape from the app-server protocol schema (v2): RateLimitSnapshot.
    let snapshot = json!({
        "planType": "plus",
        "primary": {"usedPercent": 37, "windowDurationMins": 300, "resetsAt": 1_800_000_000},
        "secondary": {"usedPercent": 8, "windowDurationMins": 10080, "resetsAt": 1_800_500_000}
    });

    let plan = codex_plan_usage(Some(&snapshot)).expect("both windows should map");
    assert_eq!(plan.plan_label.as_deref(), Some("Plus"));
    assert_eq!(
        plan.windows
            .iter()
            .map(|window| (window.label.as_str(), window.percent, window.resets_at))
            .collect::<Vec<_>>(),
        [
            ("5-hour limit", 37.0, Some(1_800_000_000)),
            ("Weekly limit", 8.0, Some(1_800_500_000)),
        ]
    );

    assert!(codex_plan_usage(Some(&json!({"planType": "plus"}))).is_none());
    assert!(codex_plan_usage(None).is_none());
}
