use super::*;

#[test]
fn legacy_plan_access_mode_loads_as_supervised() {
    let mode: RuntimeMode = serde_json::from_str(r#""plan""#).unwrap();

    assert_eq!(mode, RuntimeMode::Ask);
    assert_eq!(serde_json::to_string(&mode).unwrap(), r#""ask""#);
}

#[test]
fn background_work_snapshots_have_serializable_named_items() {
    let item = BackgroundWorkItem::new(
        BackgroundWorkKind::Process,
        "process-1",
        "server",
        BackgroundWorkStatus::Running,
    );
    let json = serde_json::to_value(BackgroundWorkEvent::ReconcileProcesses { items: vec![item] })
        .unwrap();

    assert_eq!(json["type"], "reconcileProcesses");
    assert_eq!(json["items"][0]["key"]["providerId"], "process-1");
    let BackgroundWorkEvent::ReconcileProcesses { items } = serde_json::from_value(json).unwrap()
    else {
        panic!("unexpected background-work event");
    };
    assert_eq!(items.len(), 1);
}

#[test]
fn attachment_messages_keep_transport_and_visible_content_separate() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    let attachment = MessageAttachment {
        path: PathBuf::from("/tmp/reference.png"),
        mention: "/tmp/reference.png".to_owned(),
        name: "reference.png".to_owned(),
        is_dir: false,
        is_image: true,
        blob_reference: Some("michelle-blob:ab/reference.png".to_owned()),
    };

    session.begin_turn_with_presentation(
        "compare this @/tmp/reference.png",
        Some("compare this".to_owned()),
        vec![attachment.clone()],
    );

    let message = &session.messages[0];
    assert_eq!(message.content, "compare this @/tmp/reference.png");
    assert_eq!(message.visible_content(), "compare this");
    assert_eq!(message.attachments, vec![attachment]);
}

#[test]
fn activity_tool_identity_preserves_names_and_separates_mcp_servers() {
    let mcp = ActivityItem::new(None, ActivityKind::Tool, "Read notes", None, true)
        .with_tool_name(Some("mcp__filesystem__read_file"));
    assert_eq!(mcp.title, "Read notes");
    assert_eq!(mcp.tool_name.as_deref(), Some("read_file"));
    assert_eq!(mcp.mcp_server.as_deref(), Some("filesystem"));
    let regular = ActivityItem::new(None, ActivityKind::Tool, "Read notes", None, true)
        .with_tool_name(Some("read_file"));
    assert_eq!(regular.tool_name.as_deref(), Some("read_file"));
    assert_eq!(regular.mcp_server, None);
    let legacy: ActivityItem = serde_json::from_value(serde_json::json!({
        "id": Uuid::nil(), "kind": "tool", "title": "Read notes", "detail": null,
        "complete": true,
    }))
    .unwrap();
    assert!(legacy.tool_name.is_none());
    assert!(legacy.mcp_server.is_none());
}

#[test]
fn tool_names_are_classified_without_substring_false_positives() {
    for name in [
        "read",
        "ReadFile",
        "read_text_file",
        "mcp__filesystem__read_file",
    ] {
        assert_eq!(
            ActivityKind::from_tool_name(name),
            ActivityKind::FileRead,
            "{name}"
        );
    }
    for name in ["grep", "Glob", "fileSearch", "search_files"] {
        assert_eq!(
            ActivityKind::from_tool_name(name),
            ActivityKind::FileSearch,
            "{name}"
        );
    }
    for name in ["ls", "ListDirectory", "read_dir"] {
        assert_eq!(
            ActivityKind::from_tool_name(name),
            ActivityKind::FileList,
            "{name}"
        );
    }
    for name in ["WriteFile", "applyPatch", "move_file", "str_replace"] {
        assert_eq!(
            ActivityKind::from_tool_name(name),
            ActivityKind::FileChange,
            "{name}"
        );
    }
    for name in ["create_thread", "read_mcp_resource", "list_threads"] {
        assert_eq!(
            ActivityKind::from_tool_name(name),
            ActivityKind::Tool,
            "{name}"
        );
    }
}

#[test]
fn fallback_tool_names_are_not_treated_as_generic_titles() {
    assert!(!is_generic_activity_title(
        ActivityKind::Tool,
        "AskUserQuestion"
    ));
    assert!(!is_generic_activity_title(
        ActivityKind::Tool,
        "mcp__threads__create_thread"
    ));
    assert!(is_generic_activity_title(ActivityKind::Tool, "Tool"));
}

#[test]
fn activity_targets_are_normalized_when_events_arrive() {
    let cases = [
        (
            ActivityKind::FileRead,
            serde_json::json!({"input": {"file_path": "/tmp/michelle/src/app.rs"}}),
            "/tmp/michelle/src/app.rs",
        ),
        (
            ActivityKind::FileSearch,
            serde_json::json!({"tool_input": {"regex": "ActivityItem"}}),
            "ActivityItem",
        ),
        (
            ActivityKind::FileList,
            serde_json::json!({"arguments": {"directory": "/tmp/michelle/src"}}),
            "/tmp/michelle/src",
        ),
        (
            ActivityKind::Command,
            serde_json::json!({"args": {"command": "cargo test activity"}}),
            "cargo test activity",
        ),
        (
            ActivityKind::Search,
            serde_json::json!({"action": {"queries": ["Michelle GPUI"]}}),
            "Michelle GPUI",
        ),
        (
            ActivityKind::FileRead,
            serde_json::json!("/tmp/michelle/README.md"),
            "/tmp/michelle/README.md",
        ),
    ];

    for (kind, arguments, expected) in cases {
        let activity = ActivityItem::new(None, kind, "tool", None, false)
            .with_arguments(Some(arguments.to_string()));
        assert_eq!(
            activity.display_target.as_deref(),
            Some(expected),
            "{kind:?}"
        );
    }

    let described = ActivityItem::new(None, ActivityKind::Command, "bash", None, false)
        .with_arguments(Some(
            serde_json::json!({
                "command": "python3 analyze.py",
                "description": "Analyze color statistics"
            })
            .to_string(),
        ));
    assert_eq!(
        described.display_description.as_deref(),
        Some("Analyze color statistics")
    );
    assert_eq!(described.arguments.as_deref(), Some("python3 analyze.py"));
}

#[test]
fn command_output_unwraps_provider_results_without_rewriting_real_output() {
    let wrapped = serde_json::json!({
        "type": "tool-result",
        "toolCallId": "call-1",
        "content": [{
            "type": "text",
            "text": "first line\n{\"actual\":\"command json\"}"
        }],
        "isError": false
    })
    .to_string();
    let activity = ActivityItem::new(None, ActivityKind::Command, "bash", None, true)
        .with_arguments(Some(
            serde_json::json!({
                "command": "printf output",
                "description": "Print output"
            })
            .to_string(),
        ))
        .with_output(Some(wrapped));

    assert_eq!(activity.arguments.as_deref(), Some("printf output"));
    assert_eq!(
        activity.output.as_deref(),
        Some("first line\n{\"actual\":\"command json\"}")
    );

    let json_output = r#"{"content":"this came from the command"}"#;
    let activity = ActivityItem::new(None, ActivityKind::Command, "bash", None, true)
        .with_output(Some(json_output.to_owned()));
    assert_eq!(activity.output.as_deref(), Some(json_output));
}

#[test]
fn legacy_command_metadata_is_normalized_on_refresh() {
    let mut activity = ActivityItem::new(None, ActivityKind::Command, "bash", None, true);
    activity.arguments = Some(r#"{"command":"git status","description":"Check status"}"#.into());
    activity.output = Some(
        r#"{"type":"tool-result","content":[{"type":"text","text":"clean"}],"isError":false}"#
            .into(),
    );

    activity.refresh_activity_metadata();

    assert_eq!(activity.arguments.as_deref(), Some("git status"));
    assert_eq!(activity.display_target.as_deref(), Some("git status"));
    assert_eq!(
        activity.display_description.as_deref(),
        Some("Check status")
    );
    assert_eq!(activity.output.as_deref(), Some("clean"));
}

#[test]
fn file_edit_metadata_is_normalized_for_every_provider_shape() {
    let cases = [
        (
            ProviderKind::Codex,
            serde_json::json!([{
                "path": "src/codex.rs",
                "diff": "@@ -1 +1,2 @@\n-old\n+new\n+next",
                "kind": {"type": "update"}
            }]),
            "src/codex.rs",
            2,
            1,
        ),
        (
            // A line kept across the replacement is context, not one
            // deletion plus one addition.
            ProviderKind::Claude,
            serde_json::json!({
                "file_path": "src/claude.rs",
                "old_string": "old\nline",
                "new_string": "new\nline\nadded"
            }),
            "src/claude.rs",
            2,
            1,
        ),
        (
            ProviderKind::Amp,
            serde_json::json!({
                "path": "src/amp.rs",
                "old_str": "old",
                "new_str": "new"
            }),
            "src/amp.rs",
            1,
            1,
        ),
        (
            ProviderKind::Cursor,
            serde_json::json!({
                "input": {
                    "path": "src/cursor.rs",
                    "oldText": "old",
                    "newText": "new\nmore"
                }
            }),
            "src/cursor.rs",
            2,
            1,
        ),
        (
            ProviderKind::DeepSeek,
            serde_json::json!({
                "path": "src/deepseek.rs",
                "oldText": "old",
                "newText": "new\nmore"
            }),
            "src/deepseek.rs",
            2,
            1,
        ),
        (
            ProviderKind::OpenCode,
            serde_json::json!({
                "filePath": "src/opencode.rs",
                "oldString": "same\nold\nend",
                "newString": "same\nnew\nend"
            }),
            "src/opencode.rs",
            1,
            1,
        ),
        (
            ProviderKind::Grok,
            serde_json::json!({
                "tool_input": {
                    "patchText": "*** Begin Patch\n*** Update File: src/grok.rs\n@@\n-old\n+new\n+more\n*** End Patch"
                }
            }),
            "src/grok.rs",
            2,
            1,
        ),
        (
            ProviderKind::Pi,
            serde_json::json!({
                "path": "src/pi.rs",
                "edits": [{"oldText": "old", "newText": "new\nmore"}]
            }),
            "src/pi.rs",
            2,
            1,
        ),
    ];

    for (provider, arguments, path, additions, deletions) in cases {
        let activity = ActivityItem::new(
            Some(format!("{}-edit", provider.id())),
            ActivityKind::FileChange,
            "edit",
            None,
            false,
        )
        .with_arguments(Some(arguments.to_string()));
        assert_eq!(activity.file_changes.len(), 1, "{provider:?}");
        let change = &activity.file_changes[0];
        assert_eq!(change.path, path, "{provider:?}");
        assert_eq!(change.additions, Some(additions), "{provider:?}");
        assert_eq!(change.deletions, Some(deletions), "{provider:?}");
        // Every shape must reach rendering as a diff, and the counts the
        // row badge shows must be the ones its body accounts for.
        let diff = change.diff.as_deref().unwrap_or_else(|| {
            panic!("{provider:?} edit should carry a diff body");
        });
        let (rendered_additions, rendered_deletions) = diff
            .lines()
            .skip_while(|line| !line.starts_with("@@"))
            .fold((0, 0), |(added, deleted), line| match line.as_bytes() {
                [b'+', ..] => (added + 1, deleted),
                [b'-', ..] => (added, deleted + 1),
                _ => (added, deleted),
            });
        assert_eq!(rendered_additions, additions, "{provider:?}");
        assert_eq!(rendered_deletions, deletions, "{provider:?}");
    }
}

#[test]
fn positioned_hunks_beat_the_before_and_after_text_beside_them() {
    // Claude's edit tools answer with the patch they applied. Its hunks
    // know where they landed; `old_string`/`new_string` never do.
    let activity = ActivityItem::new(
        Some("toolu_1".into()),
        ActivityKind::FileChange,
        "Edit",
        None,
        true,
    )
    .with_activity_source(Some(&serde_json::json!({
        "filePath": "/tmp/f.txt",
        "oldString": "bravo",
        "newString": "BRAVO",
        "structuredPatch": [{
            "oldStart": 1,
            "oldLines": 4,
            "newStart": 1,
            "newLines": 4,
            "lines": [" alpha", "-bravo", "+BRAVO", " charlie"]
        }]
    })));

    let change = &activity.file_changes[0];
    assert_eq!(change.path, "/tmp/f.txt");
    assert_eq!(change.additions, Some(1));
    assert_eq!(change.deletions, Some(1));
    assert_eq!(
        change.diff.as_deref(),
        Some("@@ -1,4 +1,4 @@\n alpha\n-bravo\n+BRAVO\n charlie\n")
    );
}

#[test]
fn whole_file_writes_diff_against_an_empty_file() {
    let activity = ActivityItem::new(
        Some("write-1".into()),
        ActivityKind::FileChange,
        "Write",
        None,
        true,
    )
    .with_arguments(Some(
        serde_json::json!({
            "file_path": "src/new.rs",
            "content": "fn main() {}\n"
        })
        .to_string(),
    ));

    let change = &activity.file_changes[0];
    assert_eq!(change.additions, Some(1));
    assert_eq!(change.deletions, Some(0));
    // Positions are real here: a created file starts at line 1.
    assert_eq!(
        change.diff.as_deref(),
        Some("@@ -0,0 +1,1 @@\n+fn main() {}\n")
    );
}

#[test]
fn codex_add_and_delete_changes_carry_their_whole_file_as_the_diff() {
    for (kind, additions, deletions, marker) in [
        ("add", Some(2), Some(0), '+'),
        ("delete", Some(0), Some(2), '-'),
    ] {
        let activity = ActivityItem::new(
            Some(format!("codex-{kind}")),
            ActivityKind::FileChange,
            "File Change",
            None,
            true,
        )
        .with_arguments(Some(
            serde_json::json!([{
                "path": "src/codex.rs",
                "kind": {"type": kind},
                "diff": "first\nsecond"
            }])
            .to_string(),
        ));

        let change = &activity.file_changes[0];
        assert_eq!(change.additions, additions, "{kind}");
        assert_eq!(change.deletions, deletions, "{kind}");
        let diff = change.diff.as_deref().expect("whole-file diff");
        assert!(
            diff.lines()
                .skip(1)
                .all(|line| line.starts_with(marker) && line.len() > 1),
            "{kind}: {diff}"
        );
    }
}

#[test]
fn apply_patch_run_through_a_shell_becomes_a_file_change() {
    let mut activity = ActivityItem::new(
        Some("exec-1".into()),
        ActivityKind::Command,
        "Shell",
        None,
        true,
    );
    activity.arguments = Some(
        serde_json::json!({
            "command": "apply_patch <<'PATCH'\n*** Begin Patch\n*** Update File: src/one.rs\n@@\n-old\n+new\n*** End Patch\nPATCH",
        })
        .to_string(),
    );
    activity.refresh_activity_metadata();

    assert_eq!(activity.kind, ActivityKind::FileChange);
    assert_eq!(activity.file_changes.len(), 1);
    assert_eq!(activity.file_changes[0].path, "src/one.rs");
    assert_eq!(activity.file_changes[0].additions, Some(1));
    assert_eq!(activity.file_changes[0].deletions, Some(1));
    assert_eq!(
        activity.file_changes[0].diff.as_deref(),
        Some("@@\n-old\n+new\n")
    );
}

#[test]
fn a_command_that_only_mentions_a_patch_stays_a_command() {
    let mut activity = ActivityItem::new(
        Some("exec-2".into()),
        ActivityKind::Command,
        "Shell",
        None,
        true,
    );
    activity.arguments = Some(serde_json::json!({"command": "git apply_patch --help"}).to_string());
    activity.refresh_activity_metadata();

    assert_eq!(activity.kind, ActivityKind::Command);
    assert!(activity.file_changes.is_empty());
}

#[test]
fn apply_patch_metadata_keeps_each_file_and_its_counts() {
    let activity = ActivityItem::new(
        Some("patch-1".into()),
        ActivityKind::FileChange,
        "apply_patch",
        None,
        true,
    )
    .with_arguments(Some(
        serde_json::json!({
            "patch": "*** Begin Patch\n*** Update File: src/one.rs\n@@\n-old\n+new\n*** Add File: src/two.rs\n+first\n+second\n*** End Patch"
        })
        .to_string(),
    ));

    assert_eq!(activity.file_changes.len(), 2);
    assert_eq!(activity.file_changes[0].path, "src/one.rs");
    assert_eq!(activity.file_changes[0].additions, Some(1));
    assert_eq!(activity.file_changes[0].deletions, Some(1));
    assert_eq!(activity.file_changes[1].path, "src/two.rs");
    assert_eq!(activity.file_changes[1].additions, Some(2));
    assert_eq!(activity.file_changes[1].deletions, Some(0));
}

#[test]
fn projectless_projects_use_projects_root_and_recognize_legacy_paths() {
    let home = dirs::home_dir().expect("test user has a home directory");
    let root = home.join(".michelle");
    let legacy = Project::from_path(root.clone());
    let legacy_dated = Project::from_path(root.join("2026-08-08/new-chat"));
    let project = Project::from_path(root.join("projects/2026-08-08/new-chat"));
    let ordinary = Project::from_path(home.join("dev/michelle"));

    assert!(legacy.is_projectless());
    assert!(legacy_dated.is_projectless());
    assert!(project.is_projectless());
    assert!(!ordinary.is_projectless());
}

#[test]
fn prompt_generates_a_short_session_title() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session.set_title_from_prompt("build a really polished local agent interface for rust");
    assert_eq!(
        session.auto_title.as_deref(),
        Some("build a really polished local agent interface")
    );
    assert_eq!(
        session.display_title(),
        "build a really polished local agent interface"
    );
    assert_eq!(session.title, AgentSession::DEFAULT_TITLE);
}

#[test]
fn provider_title_replaces_prompt_fallback_but_not_an_explicit_title() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::OpenCode);
    session.set_title_from_prompt("investigate the broken provider event");

    assert!(session.set_auto_title(Some("Fix provider title events".into())));
    assert_eq!(session.display_title(), "Fix provider title events");

    assert!(session.set_title("  My title  "));
    assert!(session.set_auto_title(Some("A newer provider title".into())));
    assert_eq!(session.display_title(), "My title");
    assert!(!session.set_title("   "));
    assert_eq!(session.display_title(), "My title");
}

#[test]
fn model_selection_keeps_started_sessions_on_their_provider() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);

    assert!(session.can_choose_model(ProviderKind::Claude));

    session.push_message(MessageRole::User, "first turn");
    assert!(session.can_choose_model(ProviderKind::Codex));
    assert!(!session.can_choose_model(ProviderKind::Claude));
}

#[test]
fn model_selection_waits_for_the_active_turn_to_finish() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session.push_message(MessageRole::User, "first turn");

    for status in [
        SessionStatus::Connecting,
        SessionStatus::Working,
        SessionStatus::Waiting,
    ] {
        session.status = status;
        assert!(!session.can_choose_model(ProviderKind::Codex));
    }

    session.status = SessionStatus::Idle;
    assert!(session.can_choose_model(ProviderKind::Codex));
}

#[test]
fn provider_ids_are_stable() {
    assert_eq!(ProviderKind::Amp.id(), "amp");
    assert_eq!(ProviderKind::Claude.id(), "claude");
    assert_eq!(ProviderKind::Codex.command(), "codex");
    assert_eq!(ProviderKind::Cursor.command(), "cursor-agent");
    assert_eq!(ProviderKind::DeepSeek.command(), "dsh");
    assert_eq!(ProviderKind::Fx.command(), "fx");
    assert_eq!(ProviderKind::OpenCode.id(), "opencode");
    assert_eq!(ProviderKind::OpenCode.command(), "opencode");
    assert_eq!(ProviderKind::Grok.command(), "grok");
    assert_eq!(ProviderKind::Pi.command(), "pi");
}

#[test]
fn native_conversation_actions_include_every_provider() {
    for provider in [
        ProviderKind::Amp,
        ProviderKind::Claude,
        ProviderKind::Codex,
        ProviderKind::Cursor,
        ProviderKind::DeepSeek,
        ProviderKind::OpenCode,
        ProviderKind::Grok,
        ProviderKind::Pi,
    ] {
        assert!(provider.supports_conversation_fork());
        assert!(provider.supports_conversation_rollback());
    }
    for provider in [ProviderKind::Fx, ProviderKind::Kimi] {
        assert!(!provider.supports_conversation_fork());
        assert!(!provider.supports_conversation_rollback());
    }
}

#[test]
fn only_dynamic_provider_catalogs_are_discovered() {
    assert!(!ProviderKind::Amp.supports_model_discovery());
    assert!(ProviderKind::Claude.supports_model_discovery());
    assert!(ProviderKind::Codex.supports_model_discovery());
    assert!(ProviderKind::Cursor.supports_model_discovery());
    assert!(ProviderKind::DeepSeek.supports_model_discovery());
    assert!(ProviderKind::Fx.supports_model_discovery());
    assert!(ProviderKind::OpenCode.supports_model_discovery());
    assert!(ProviderKind::Grok.supports_model_discovery());
    assert!(ProviderKind::Pi.supports_model_discovery());
}

#[test]
fn opencode_cursor_round_trips_with_its_wire_tag() {
    let cursor = ProviderResumeCursor::OpenCode {
        session_id: "ses_abc".into(),
        directory: Some("/work/michelle".into()),
    };
    let json = serde_json::to_string(&cursor).unwrap();
    assert!(json.contains("\"provider\":\"openCode\""), "{json}");
    assert!(json.contains("\"sessionId\":\"ses_abc\""), "{json}");
    assert!(json.contains("\"directory\":\"/work/michelle\""), "{json}");
    assert_eq!(cursor.provider(), ProviderKind::OpenCode);
    assert_eq!(cursor.native_id(), "ses_abc");
    assert_eq!(
        serde_json::from_str::<ProviderResumeCursor>(&json).unwrap(),
        cursor
    );
}

/// Sessions saved while OpenCode 2 was a separate beta provider, and
/// OpenCode 1 cursors without a directory, both resume as OpenCode: the
/// released `opencode` command is OpenCode 2, and it migrates OpenCode 1
/// history under the original session ids.
#[test]
fn earlier_opencode_providers_and_cursors_load_as_opencode() {
    assert_eq!(
        serde_json::from_value::<ProviderKind>(serde_json::json!("openCode2")).unwrap(),
        ProviderKind::OpenCode
    );
    assert_eq!(
        serde_json::to_value(ProviderKind::OpenCode).unwrap(),
        serde_json::json!("openCode")
    );
    let beta: ProviderResumeCursor = serde_json::from_value(serde_json::json!({
        "provider": "openCode2",
        "sessionId": "ses_beta",
        "directory": "/work/michelle",
    }))
    .unwrap();
    assert_eq!(
        beta,
        ProviderResumeCursor::OpenCode {
            session_id: "ses_beta".into(),
            directory: Some("/work/michelle".into()),
        }
    );
    let v1: ProviderResumeCursor = serde_json::from_value(serde_json::json!({
        "provider": "openCode",
        "sessionId": "ses_v1",
    }))
    .unwrap();
    assert_eq!(
        v1,
        ProviderResumeCursor::OpenCode {
            session_id: "ses_v1".into(),
            directory: None,
        }
    );
    assert!(
        !serde_json::to_string(&v1).unwrap().contains("directory"),
        "an unknown directory is omitted rather than written as null"
    );
}

#[test]
fn all_contains_every_provider_kind() {
    assert_eq!(ProviderKind::ALL.len(), 11);
    let ids: std::collections::HashSet<_> =
        ProviderKind::ALL.iter().map(|kind| kind.id()).collect();
    assert_eq!(
        ids.len(),
        ProviderKind::ALL.len(),
        "duplicate ProviderKind::id()"
    );
    let commands: std::collections::HashSet<_> = ProviderKind::ALL
        .iter()
        .map(|kind| kind.command())
        .collect();
    assert_eq!(
        commands.len(),
        ProviderKind::ALL.len(),
        "duplicate ProviderKind::command()"
    );
}

#[test]
fn prompt_title_truncation_is_unicode_safe() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Claude);
    let prompt = "界".repeat(70);
    session.set_title_from_prompt(&prompt);
    let title = session.auto_title.as_deref().unwrap();
    assert_eq!(title.chars().count(), 54);
    assert!(title.ends_with('…'));
}

#[test]
fn a_failed_preparation_unwinds_the_turn_it_eagerly_began() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);

    // A first prompt: the unwind restores the default title because the
    // prompt returns to the composer, but keeps the submission activity.
    session.set_title_from_prompt("Build the thing");
    let turn_id = session.begin_turn("Build the thing");
    let submitted_at = session.last_reply_at;
    session.unwind_unstarted_turn(turn_id);
    assert!(session.turns.is_empty());
    assert!(session.messages.is_empty());
    assert_eq!(session.last_reply_at, submitted_at);
    assert_eq!(session.title, AgentSession::DEFAULT_TITLE);
    assert!(session.auto_title.is_none());

    // A follow-up prompt unwinds only itself.
    let first = session.begin_turn("first");
    session.push_message(MessageRole::Assistant, "done");
    session.finish_active_turn(TurnStatus::Completed);
    session.set_title_from_prompt("first");
    let follow_up = session.begin_turn("second");
    let follow_up_submitted_at = session.last_reply_at;
    session.unwind_unstarted_turn(follow_up);
    assert_eq!(session.turns.len(), 1);
    assert_eq!(session.turns[0].id, first);
    assert_eq!(session.messages.len(), 2);
    assert_eq!(session.last_reply_at, follow_up_submitted_at);

    // A turn the provider has already started never unwinds — losing a
    // live conversation turn would desync the provider transcript.
    let started = session.begin_turn("third");
    session.mark_active_turn_provider_started();
    session.unwind_unstarted_turn(started);
    assert_eq!(session.turns.len(), 2);
    assert_eq!(session.messages.len(), 3);
}

#[test]
fn turn_truncation_removes_owned_messages_and_blocks() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);

    let first_turn = session.begin_turn("first");
    session.push_message(MessageRole::Assistant, "first answer");
    session.transcript_blocks.push(TranscriptBlock {
        after_message: 2,
        turn_id: Some(first_turn),
        activities: Vec::new(),
    });
    session.finish_active_turn(TurnStatus::Completed);

    let second_turn = session.begin_turn("second");
    session.push_message(MessageRole::Assistant, "second answer");
    session.transcript_blocks.push(TranscriptBlock {
        after_message: 4,
        turn_id: Some(second_turn),
        activities: Vec::new(),
    });
    session.finish_active_turn(TurnStatus::Completed);

    session.truncate_after_turn(1);

    assert_eq!(session.turns.len(), 1);
    assert_eq!(session.turns[0].id, first_turn);
    assert_eq!(session.messages.len(), 2);
    assert!(
        session
            .messages
            .iter()
            .all(|message| message.turn_id == Some(first_turn))
    );
    assert_eq!(session.transcript_blocks.len(), 1);
    assert_eq!(session.transcript_blocks[0].turn_id, Some(first_turn));
    assert_eq!(session.transcript_blocks[0].after_message, 2);
}

#[test]
fn response_fork_is_a_distinct_idle_session_through_the_selected_turn() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);

    let first_turn = session.begin_turn("first");
    let first_message = session.push_message(MessageRole::Assistant, "first answer");
    session.finish_active_turn(TurnStatus::Completed);
    session.begin_turn("second");
    session.push_message(MessageRole::Assistant, "second answer");
    session.finish_active_turn(TurnStatus::Completed);

    let fork = session
        .fork_through_turn(
            1,
            ProviderResumeCursor::Codex {
                thread_id: "forked-thread".into(),
            },
            "New task (2)",
        )
        .unwrap();

    assert_ne!(fork.id, session.id);
    assert_eq!(fork.title, AgentSession::DEFAULT_TITLE);
    assert_eq!(fork.auto_title.as_deref(), Some("New task (2)"));
    assert_eq!(fork.status, SessionStatus::Idle);
    assert_eq!(fork.turns.len(), 1);
    assert_eq!(fork.messages.len(), 2);
    assert_ne!(fork.turns[0].id, first_turn);
    assert_ne!(fork.messages[1].id, first_message);
    assert!(
        fork.messages
            .iter()
            .all(|message| message.turn_id == Some(fork.turns[0].id))
    );
    assert!(matches!(
        fork.provider_cursor,
        Some(ProviderResumeCursor::Codex { ref thread_id }) if thread_id == "forked-thread"
    ));
}

#[test]
fn queued_follow_ups_stay_with_the_source_session_not_the_fork() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);

    session.begin_turn("first");
    session.push_message(MessageRole::Assistant, "first answer");
    session.finish_active_turn(TurnStatus::Completed);
    session
        .queued_messages
        .push(QueuedMessage::new("after you finish, also…"));

    let fork = session
        .fork_through_turn(
            1,
            ProviderResumeCursor::Codex {
                thread_id: "forked-thread".into(),
            },
            "New task (2)",
        )
        .unwrap();

    assert_eq!(session.queued_messages.len(), 1);
    assert!(fork.queued_messages.is_empty());
}

#[test]
fn follow_up_queue_round_trips_through_serde() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session
        .queued_messages
        .push(QueuedMessage::new("first follow-up"));
    session
        .queued_messages
        .push(QueuedMessage::new("second follow-up"));

    let value = serde_json::to_value(&session).unwrap();
    assert!(value["queued_messages"].is_array());
    let restored: AgentSession = serde_json::from_value(value).unwrap();
    assert_eq!(restored.queued_messages.len(), 2);
    assert_eq!(restored.queued_messages[0].content, "first follow-up");
    assert_eq!(restored.queued_messages[1].content, "second follow-up");
    assert_ne!(
        restored.queued_messages[0].id,
        restored.queued_messages[1].id
    );

    // Sessions without the field (older state files) deserialize as empty.
    let mut legacy = serde_json::to_value(&session).unwrap();
    legacy.as_object_mut().unwrap().remove("queued_messages");
    let legacy_session: AgentSession = serde_json::from_value(legacy).unwrap();
    assert!(legacy_session.queued_messages.is_empty());
}

#[test]
fn planned_worktree_base_branch_is_optional_and_round_trips() {
    let legacy: SessionWorkspace =
        serde_json::from_value(serde_json::json!({ "kind": "newWorktree" })).unwrap();
    assert_eq!(
        legacy,
        SessionWorkspace::NewWorktree {
            base_branch: None,
            name: None
        }
    );

    let selected = SessionWorkspace::NewWorktree {
        name: Some("fix-scrolling".into()),
        base_branch: Some("release/next".into()),
    };
    let restored = serde_json::from_value(serde_json::to_value(&selected).unwrap()).unwrap();
    assert_eq!(selected, restored);
}

#[test]
fn busy_statuses_cover_connecting_working_and_waiting() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    for status in [
        SessionStatus::Connecting,
        SessionStatus::Working,
        SessionStatus::Waiting,
    ] {
        session.status = status;
        assert!(session.is_busy());
    }
    for status in [SessionStatus::Idle, SessionStatus::Failed] {
        session.status = status;
        assert!(!session.is_busy());
    }
}

#[test]
fn provider_resume_cursor_is_explicitly_tagged() {
    let cursor = ProviderResumeCursor::Claude {
        session_id: "session-1".into(),
        resume_at: Some("message-9".into()),
    };
    let value = serde_json::to_value(&cursor).unwrap();
    assert_eq!(value["provider"], "claude");
    assert_eq!(value["sessionId"], "session-1");
    assert_eq!(value["resumeAt"], "message-9");

    let cursor = ProviderResumeCursor::Cursor {
        session_id: String::new(),
        fork_context: Some("[]".into()),
    };
    let value = serde_json::to_value(&cursor).unwrap();
    assert_eq!(value["provider"], "cursor");
    assert_eq!(value["sessionId"], "");
    assert_eq!(value["forkContext"], "[]");
}

#[test]
fn native_rollback_count_ignores_turns_that_never_reached_the_provider() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);

    session.begin_turn("first");
    session.mark_active_turn_provider_started();
    session.finish_active_turn(TurnStatus::Completed);
    session.begin_turn("failed locally");
    session.finish_active_turn(TurnStatus::Failed);
    session.begin_turn("third");
    session.mark_active_turn_provider_started();
    session.finish_active_turn(TurnStatus::Completed);

    assert_eq!(session.provider_turns_after(1), 1);
    assert_eq!(session.provider_turns_after(2), 1);
    assert_eq!(session.provider_turns_after(3), 0);
}

#[test]
fn legacy_empty_search_titles_are_repaired() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session.transcript_blocks.push(TranscriptBlock {
        after_message: 0,
        turn_id: None,
        activities: vec![ActivityItem::new(
            Some("search-1".into()),
            ActivityKind::Search,
            "Search for ",
            None,
            true,
        )],
    });

    session.migrate_legacy_state();

    let activities = &session.transcript_blocks[0].activities;
    assert_eq!(activities[0].title, "Browsed the web");
}

#[test]
fn legacy_reasoning_blocks_deserialize_as_reasoning_activities() {
    let legacy = serde_json::json!({
        "after_message": 2,
        "turn_id": null,
        "content": {
            "kind": "reasoning",
            "data": {
                "content": "Checking the source",
                "started_at_ms": 1_000,
                "finished_at_ms": 2_500
            }
        }
    });

    let block: TranscriptBlock = serde_json::from_value(legacy).unwrap();
    assert_eq!(block.activities.len(), 1);
    let activity = &block.activities[0];
    assert_eq!(activity.kind, ActivityKind::Reasoning);
    assert!(activity.complete);
    assert_eq!(
        activity
            .reasoning
            .as_ref()
            .map(|reasoning| reasoning.content.as_str()),
        Some("Checking the source")
    );

    let stored = serde_json::to_value(block).unwrap();
    assert_eq!(stored["content"]["kind"], "activities");
    assert_eq!(
        stored["content"]["data"][0]["reasoning"]["content"],
        "Checking the source"
    );
}

#[test]
fn adjacent_legacy_work_blocks_merge_during_session_migration() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session.transcript_blocks.extend([
        TranscriptBlock {
            after_message: 1,
            turn_id: None,
            activities: vec![ActivityItem::from_reasoning(
                ReasoningBlock {
                    content: "Looking around".into(),
                    started_at_ms: 1_000,
                    finished_at_ms: 2_000,
                },
                true,
            )],
        },
        TranscriptBlock {
            after_message: 1,
            turn_id: None,
            activities: vec![ActivityItem::new(
                None,
                ActivityKind::Command,
                "Ran tests",
                None,
                true,
            )],
        },
    ]);

    session.migrate_legacy_state();

    assert_eq!(session.transcript_blocks.len(), 1);
    assert_eq!(session.transcript_blocks[0].activities.len(), 2);
    assert_eq!(
        session.transcript_blocks[0]
            .activities
            .iter()
            .map(|activity| activity.kind)
            .collect::<Vec<_>>(),
        [ActivityKind::Reasoning, ActivityKind::Command]
    );
}

#[test]
fn legacy_file_edit_details_are_promoted_to_arguments_and_metadata() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::OpenCode);
    session.transcript_blocks.push(TranscriptBlock {
        after_message: 0,
        turn_id: None,
        activities: vec![ActivityItem::new(
            None,
            ActivityKind::FileChange,
            "edit",
            Some(
                serde_json::json!({
                    "filePath": "/tmp/michelle/README.md",
                    "oldString": "old",
                    "newString": "new\nmore"
                })
                .to_string(),
            ),
            true,
        )],
    });

    session.migrate_legacy_state();

    let activities = &session.transcript_blocks[0].activities;
    assert!(activities[0].detail.is_none());
    assert!(activities[0].arguments.is_some());
    assert_eq!(
        activities[0].file_changes[0].path,
        "/tmp/michelle/README.md"
    );
    assert_eq!(activities[0].file_changes[0].additions, Some(2));
    assert_eq!(activities[0].file_changes[0].deletions, Some(1));
}

#[test]
fn legacy_file_tools_are_reclassified_and_gain_cached_targets() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::OpenCode);
    let mut cached = ActivityItem::new(None, ActivityKind::FileRead, "read", None, true);
    cached.display_target = Some("/tmp/michelle/src/persisted.rs".into());
    session.transcript_blocks.push(TranscriptBlock {
        after_message: 0,
        turn_id: None,
        activities: vec![
            ActivityItem::new(
                None,
                ActivityKind::Search,
                "read",
                Some(r#"{"filePath":"/tmp/michelle/src/model.rs"}"#.into()),
                true,
            ),
            ActivityItem::new(
                None,
                ActivityKind::Tool,
                "glob",
                Some(r#"{"pattern":"src/**/*.rs"}"#.into()),
                true,
            ),
            cached,
        ],
    });

    session.migrate_legacy_state();

    let activities = &session.transcript_blocks[0].activities;
    assert_eq!(activities[0].kind, ActivityKind::FileRead);
    assert_eq!(
        activities[0].display_target.as_deref(),
        Some("/tmp/michelle/src/model.rs")
    );
    assert_eq!(activities[1].kind, ActivityKind::FileSearch);
    assert_eq!(activities[1].display_target.as_deref(), Some("src/**/*.rs"));
    assert_eq!(
        activities[2].display_target.as_deref(),
        Some("/tmp/michelle/src/persisted.rs")
    );
    assert!(
        activities[..2]
            .iter()
            .all(|activity| activity.detail.is_none())
    );
    assert!(
        activities[..2]
            .iter()
            .all(|activity| activity.arguments.is_some())
    );
}

#[test]
fn legacy_codex_citation_markers_are_removed() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session.messages.push(Message::new(
        MessageRole::Assistant,
        "Claim.\u{e200}cite\u{e202}turn3view0\u{e202}turn2view2\u{e201}\nNext.",
    ));

    session.migrate_legacy_state();

    assert_eq!(session.messages[0].content, "Claim.\nNext.");
}

#[test]
fn legacy_checkpoint_totals_are_backfilled_from_the_file_summary() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session.begin_turn("Build it");
    session.finish_active_turn(TurnStatus::Completed);
    let mut serialized = serde_json::to_value(Checkpoint {
        turn_count: 1,
        git_ref: "refs/michelle/test".into(),
        status: CheckpointStatus::Ready,
        files: vec![
            CheckpointFile {
                path: "src/app.rs".into(),
                additions: 7,
                deletions: 2,
            },
            CheckpointFile {
                path: "src/model.rs".into(),
                additions: 3,
                deletions: 5,
            },
        ],
        additions: 10,
        deletions: 7,
        created_at: 1,
    })
    .unwrap();
    let object = serialized.as_object_mut().unwrap();
    object.remove("additions");
    object.remove("deletions");
    let checkpoint: Checkpoint = serde_json::from_value(serialized).unwrap();
    assert_eq!((checkpoint.additions, checkpoint.deletions), (0, 0));
    session.turns[0].checkpoint = Some(checkpoint);

    session.migrate_legacy_state();

    let checkpoint = session.turns[0].checkpoint.as_ref().unwrap();
    assert_eq!((checkpoint.additions, checkpoint.deletions), (10, 7));
    assert!(checkpoint.totals_are_current());
}

#[test]
fn legacy_checkpoint_paths_are_decoded_when_loaded() {
    let file: CheckpointFile = serde_json::from_value(serde_json::json!({
        "path": r#""\320\232\320\276\320\274\320\260\320\275\320\264\320\260.md""#,
        "additions": 7,
        "deletions": 1,
    }))
    .unwrap();
    assert_eq!(file.path, "Команда.md");
    assert_eq!((file.additions, file.deletions), (7, 1));
}

#[test]
fn checkpoint_paths_survive_repeated_save_and_load() {
    for path in [
        "Проекты/Geoportal/Карта.md",
        r"folder\name.md",
        r#""quoted""#,
        r#""\320\232""#,
        "\"name\twith\ncontrols\"",
    ] {
        let mut file = CheckpointFile {
            path: path.to_owned(),
            additions: 1,
            deletions: 0,
        };
        for _ in 0..3 {
            file = serde_json::from_str(&serde_json::to_string(&file).unwrap()).unwrap();
            assert_eq!(file.path, path);
        }
    }
}

#[test]
fn a_follower_adopts_another_clients_submission_under_its_ids() {
    let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
    session.begin_turn("first");
    session.push_message(MessageRole::Assistant, "done");
    session.finish_active_turn(TurnStatus::Completed);
    session.status = SessionStatus::Idle;
    let turn_id = Uuid::new_v4();
    let message_id = Uuid::new_v4();

    assert!(session.adopt_submitted_prompt("second", turn_id, message_id));

    assert_eq!(session.status, SessionStatus::Connecting);
    assert_eq!(session.active_turn_id(), Some(turn_id));
    let turn = session.turns.last().unwrap();
    assert_eq!(turn.turn_count, 2);
    assert!(!turn.provider_turn_started);
    let prompt = session.messages.last().unwrap();
    assert_eq!(prompt.id, message_id);
    assert_eq!(prompt.turn_id, Some(turn_id));
    assert_eq!(prompt.role, MessageRole::User);
    assert_eq!(prompt.content, "second");
}

#[test]
fn the_submitters_own_echo_changes_nothing() {
    let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Codex);
    let turn_id = session.begin_turn("first");
    session.status = SessionStatus::Connecting;
    let message_id = session.messages[0].id;

    assert!(!session.adopt_submitted_prompt("first", turn_id, message_id));

    assert_eq!(session.turns.len(), 1);
    assert_eq!(session.messages.len(), 1);
    assert_eq!(session.status, SessionStatus::Connecting);
}

#[test]
fn a_provider_started_turn_takes_the_submitted_prompt_as_its_own() {
    let mut session = AgentSession::new(Uuid::new_v4(), ProviderKind::Claude);
    let provider_turn = session.begin_provider_turn();
    session.mark_active_turn_provider_started();
    session.status = SessionStatus::Working;
    let message_id = Uuid::new_v4();

    assert!(session.adopt_submitted_prompt("continue", Uuid::new_v4(), message_id));

    assert_eq!(session.turns.len(), 1);
    let prompt = session.messages.last().unwrap();
    assert_eq!(prompt.id, message_id);
    assert_eq!(prompt.turn_id, Some(provider_turn));
    assert_eq!(prompt.role, MessageRole::User);
    assert_eq!(session.status, SessionStatus::Working);
}

#[test]
fn list_projection_never_copies_session_detail() {
    let project = Project::from_path(PathBuf::from("/tmp/michelle"));
    let mut session = AgentSession::new(project.id, ProviderKind::Codex);
    session.title = "Visible title".into();
    session.model = Some("gpt-5".into());
    session.status = SessionStatus::Working;
    session.begin_turn("A large prompt");
    session.messages.push(Message::new(
        MessageRole::Assistant,
        "A large streamed response",
    ));
    session.transcript_blocks.push(TranscriptBlock {
        after_message: 1,
        turn_id: None,
        activities: vec![ActivityItem::new(
            None,
            ActivityKind::Tool,
            "Inspect files",
            None,
            false,
        )],
    });
    session
        .queued_messages
        .push(QueuedMessage::new("Follow up"));

    let projection = session.list_projection();

    assert_eq!(projection.id, session.id);
    assert_eq!(projection.title, "Visible title");
    assert_eq!(projection.model.as_deref(), Some("gpt-5"));
    assert_eq!(projection.status, SessionStatus::Working);
    assert_eq!(
        projection.last_message_timestamp(),
        session.last_message_timestamp()
    );
    assert!(projection.last_message_timestamp().is_some());
    assert!(!projection.detail_loaded);
    assert!(projection.messages.is_empty());
    assert!(projection.transcript_blocks.is_empty());
    assert!(projection.turns.is_empty());
    assert!(projection.queued_messages.is_empty());

    session.release_transcript();
    assert_eq!(
        session.last_message_timestamp(),
        projection.last_message_timestamp()
    );
}
