//! Codex app-server transport.

mod idle_compaction;
mod one_shot;
mod stream;

use one_shot::generate_codex_title;
pub(crate) use one_shot::review_snapshot;
use stream::CodexStreamState;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};
use crossbeam_channel::{Sender, bounded, unbounded};
use parking_lot::Mutex;
use serde_json::{Value, json};

use super::computer_use as computer_use_runtime;
use crate::computer_use;
use crate::driver::{
    DriverControl, DriverEventSender, DriverEventSink, DriverStartOptions, SessionOptions,
};
use crate::model::{
    BackgroundWorkEvent, BackgroundWorkKey, DriverEvent, GoalOperation, ProviderResumeCursor,
    RuntimeMode, ThreadGoal, ThreadGoalStatus, UserInputAnswer,
};

const DISABLE_EXTERNAL_COMPUTER_USE_PLUGIN: &str =
    "plugins.computer-use@openai-bundled.enabled=false";
// Codex 0.146 only resolves plugin enablement from user/profile config layers, so a
// process-local `-c` plugin override does not yet suppress its bundled capabilities.
const DISABLE_EXTERNAL_COMPUTER_USE_MCP_COMMAND: &str =
    "mcp_servers.computer-use.command=\"/usr/bin/true\"";
const DISABLE_EXTERNAL_COMPUTER_USE_MCP: &str = "mcp_servers.computer-use.enabled=false";
const DISABLE_EXTERNAL_COMPUTER_USE_SKILL: &str =
    r#"skills.config=[{name="computer-use:computer-use",enabled=false}]"#;
// Codex validates MCP transport fields even for disabled servers, so the
// override needs a valid stdio command before disabling the bundled server.
const DISABLE_CODEX_NODE_REPL_COMMAND: &str = "mcp_servers.node_repl.command=\"/usr/bin/true\"";
const DISABLE_CODEX_NODE_REPL: &str = "mcp_servers.node_repl.enabled=false";

type PendingRollbacks = Mutex<HashMap<u64, (usize, Sender<Result<(), String>>)>>;

enum CommandMessage {
    Prompt {
        text: String,
        automatic_compaction: bool,
    },
    Steer(String),
    TurnStarted,
    TurnFinished {
        success: bool,
        context_tokens: Option<u64>,
        completed_at: Instant,
    },
    Cancel,
    Respond {
        request_id: String,
        option_id: String,
    },
    RespondUserInput {
        request_id: String,
        answers: Vec<UserInputAnswer>,
    },
    Rollback {
        turns: usize,
        response: Sender<Result<(), String>>,
    },
    PrepareFork {
        turns_to_remove: usize,
        response: Sender<Result<(String, String), String>>,
    },
    Options(SessionOptions),
    Goal(GoalOperation),
    RefreshBackgroundWork,
    StopBackgroundWork {
        key: BackgroundWorkKey,
        control_id: String,
    },
    GeneratedTitle(String),
    Shutdown,
}

struct CodexTitleRequest {
    prompt: String,
}

struct CodexTitleGeneration {
    enabled: bool,
    launched: bool,
    pending: Option<CodexTitleRequest>,
}

#[derive(Default)]
struct BackgroundRpcState {
    lists: HashSet<u64>,
    stops: HashMap<u64, BackgroundWorkKey>,
    unsupported: bool,
}

enum PendingBackgroundRpc {
    List,
    Stop(BackgroundWorkKey),
}

/// Michelle-originated `thread/goal/*` requests awaiting their responses, plus
/// whether this Codex build answered the initial probe with "method not
/// found" — older app-servers have no goal API and should stay quiet.
#[derive(Default)]
struct GoalRpcState {
    pending: HashMap<u64, PendingGoalRpc>,
    unsupported: bool,
}

enum PendingGoalRpc {
    /// `thread/goal/get`. The automatic post-connect probe is `quiet`: its
    /// failure classifies support without surfacing an error.
    Get {
        quiet: bool,
    },
    Set,
    Clear,
    /// The clear half of a replace. Success chains the held set through the
    /// writer so the new objective starts with fresh accounting.
    ClearThenSet {
        objective: Option<String>,
        status: Option<ThreadGoalStatus>,
    },
}

impl BackgroundRpcState {
    fn take(&mut self, id: u64) -> Option<PendingBackgroundRpc> {
        if self.lists.remove(&id) {
            Some(PendingBackgroundRpc::List)
        } else {
            self.stops.remove(&id).map(PendingBackgroundRpc::Stop)
        }
    }
}

pub struct CodexDriver {
    commands: Sender<CommandMessage>,
    binary: PathBuf,
    cwd: PathBuf,
    mode: RuntimeMode,
    computer_use_process_directory: Option<PathBuf>,
    computer_use_server_path: Option<PathBuf>,
    computer_use_preview_monitor: Option<computer_use_runtime::ComputerUsePreviewMonitor>,
}

struct CodexComputerUseConfig {
    server_path: PathBuf,
    server: String,
    repl: String,
    skill_root: PathBuf,
    process_directory: PathBuf,
    process_directory_config: String,
}

impl CodexComputerUseConfig {
    fn load() -> anyhow::Result<Self> {
        let server_path = computer_use::mcp_server_command()?;
        let server = toml_string(&server_path.display().to_string());
        let repl_path = computer_use::js_repl_server_path()?;
        let repl = toml_string(&repl_path.display().to_string());
        let skill_root = computer_use::skill_root_path()?;
        let process_directory = computer_use_runtime::create_process_directory()?;
        let process_directory_config = toml_string(&process_directory.display().to_string());
        Ok(Self {
            server_path,
            server,
            repl,
            skill_root,
            process_directory,
            process_directory_config,
        })
    }
}

/// Register Michelle's long-lived QuickJS MCP server and keep the raw native helper
/// private behind its built-in `cua` object. Codex sees only the compact
/// `js` / `js_reset` execution surface.
fn configure_computer_use_command(command: &mut Command, config: Option<&CodexComputerUseConfig>) {
    if let Some(config) = config {
        command
            .arg("-c")
            .arg(DISABLE_EXTERNAL_COMPUTER_USE_PLUGIN)
            .arg("-c")
            .arg(DISABLE_EXTERNAL_COMPUTER_USE_MCP_COMMAND)
            .arg("-c")
            .arg(DISABLE_EXTERNAL_COMPUTER_USE_MCP)
            .arg("-c")
            .arg(DISABLE_EXTERNAL_COMPUTER_USE_SKILL)
            .arg("-c")
            .arg(DISABLE_CODEX_NODE_REPL_COMMAND)
            .arg("-c")
            .arg(DISABLE_CODEX_NODE_REPL)
            .env("MICHELLE_COMPUTER_USE_SERVER", &config.server_path)
            .env(
                "MICHELLE_COMPUTER_USE_PROCESS_DIRECTORY",
                &config.process_directory,
            )
            .arg("-c")
            .arg(format!(
                "mcp_servers.michelle_js_repl.command={}",
                config.repl
            ))
            .arg("-c")
            .arg("mcp_servers.michelle_js_repl.args=[]")
            .arg("-c")
            .arg(format!(
                "mcp_servers.michelle_js_repl.env.MICHELLE_COMPUTER_USE_SERVER={}",
                config.server
            ))
            .arg("-c")
            .arg(format!(
                "mcp_servers.michelle_js_repl.env.MICHELLE_COMPUTER_USE_PROCESS_DIRECTORY={}",
                config.process_directory_config
            ));
    }
}

impl CodexDriver {
    pub fn start(options: DriverStartOptions, events: DriverEventSender) -> anyhow::Result<Self> {
        let DriverStartOptions {
            binary,
            cwd,
            mode,
            model,
            reasoning_effort,
            service_tier,
            context_window: _,
            agent_preset: _,
            computer_use_enabled,
            provider_cursor,
        } = options;
        let provider_session_id = match provider_cursor {
            Some(ProviderResumeCursor::Codex { thread_id }) => Some(thread_id),
            Some(cursor) => {
                return Err(anyhow!(
                    "cannot resume Codex from a {} cursor",
                    cursor.provider().display_name()
                ));
            }
            None => None,
        };
        let computer_use = computer_use_enabled
            .then(CodexComputerUseConfig::load)
            .transpose()?;
        let computer_use_skill_root = computer_use
            .as_ref()
            .map(|config| config.skill_root.clone());
        let computer_use_process_directory = computer_use
            .as_ref()
            .map(|config| config.process_directory.clone());
        let computer_use_server_path = computer_use
            .as_ref()
            .map(|config| config.server_path.clone());
        let title_binary = binary.clone();
        let title_cwd = cwd.clone();
        let mut command = crate::command_env::command(&binary);
        command.args(["app-server", "--stdio"]);
        configure_computer_use_command(&mut command, computer_use.as_ref());
        let command = command
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child =
            crate::command_env::spawn(command).context("failed to start `codex app-server`")?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("Codex stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("Codex stdout unavailable"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| anyhow!("Codex stderr unavailable"))?;
        let computer_use_preview_monitor = computer_use_process_directory
            .as_ref()
            .map(|directory| {
                computer_use_runtime::ComputerUsePreviewMonitor::start(
                    directory.clone(),
                    events.clone(),
                )
            })
            .transpose()?;
        let (commands, command_rx) = unbounded();
        let thread_id = Arc::new(Mutex::new(None::<String>));
        let turn_id = Arc::new(Mutex::new(None::<String>));
        let turn_ids = Arc::new(Mutex::new(Vec::<String>::new()));
        let pending_rollbacks = Arc::new(PendingRollbacks::default());
        let pending_steers = Arc::new(Mutex::new(HashMap::<u64, String>::new()));
        let background_rpcs = Arc::new(Mutex::new(BackgroundRpcState::default()));
        let goal_rpcs = Arc::new(Mutex::new(GoalRpcState::default()));
        let automatic_compaction_request = Arc::new(Mutex::new(None));
        let title_generation = Arc::new(Mutex::new(CodexTitleGeneration {
            enabled: provider_session_id.is_none(),
            launched: false,
            pending: None,
        }));

        let writer_thread_id = thread_id.clone();
        let writer_turn_id = turn_id.clone();
        let writer_turn_ids = turn_ids.clone();
        let writer_pending_rollbacks = pending_rollbacks.clone();
        let writer_pending_steers = pending_steers.clone();
        let writer_background_rpcs = background_rpcs.clone();
        let writer_goal_rpcs = goal_rpcs.clone();
        let writer_automatic_compaction_request = automatic_compaction_request.clone();
        let writer_title_generation = title_generation.clone();
        let writer_events = events.clone();
        let cwd_string = cwd.display().to_string();
        thread::Builder::new()
            .name("michelle-codex-writer".into())
            .spawn(move || {
                let mut stdin = stdin;
                let initialize = json!({
                    "method": "initialize",
                    "id": 0,
                    "params": {
                        "clientInfo": {
                            "name": "michelle",
                            "title": "Michelle",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "capabilities": {
                            "experimentalApi": true
                        }
                    }
                });
                if write_json_line(&mut stdin, &initialize).is_err()
                    || write_json_line(
                        &mut stdin,
                        &json!({
                            "method": "initialized",
                            "params": {}
                        }),
                    )
                    .is_err()
                {
                    let _ = writer_events.send(DriverEvent::Error(tr!(
                        "errors.initialize_codex_app_server"
                    )));
                    return;
                }

                if let Some(computer_use_skill_root) = computer_use_skill_root {
                    // Register Michelle's bundled skill through Codex's discoverable-skill
                    // mechanism. Keep the skill out of developerInstructions so it is
                    // loaded and displayed like Codex's own bundled skills.
                    if write_json_line(
                        &mut stdin,
                        &json!({
                            "method": "skills/extraRoots/set",
                            "id": "michelle-computer-use-skill",
                            "params": {
                                "extraRoots": [computer_use_skill_root.display().to_string()]
                            }
                        }),
                    )
                    .is_err()
                    {
                        let _ = writer_events.send(DriverEvent::Error(tr!(
                            "errors.register_computer_use_skill"
                        )));
                        return;
                    }
                }

                // Every turn carries its own model, effort and tier, so changing
                // one of those is a new value here rather than a new process.
                // The permission policy is deliberately not in that set — see
                // `apply_options`.
                let (approval_policy, sandbox, approvals_reviewer) = codex_permissions(mode);
                let mut model = model;
                let mut reasoning_effort = reasoning_effort;
                let mut service_tier = service_tier;
                let open_thread = if let Some(thread_id) = provider_session_id {
                    let mut params = json!({
                        "threadId": thread_id,
                        "cwd": cwd_string,
                        "approvalPolicy": approval_policy,
                        "sandbox": sandbox,
                        "approvalsReviewer": approvals_reviewer
                    });
                    if let Some(model) = model.as_deref() {
                        params["model"] = json!(model);
                    }
                    if let Some(service_tier) = service_tier.as_deref() {
                        params["serviceTier"] = json!(service_tier);
                    }
                    json!({
                        "method": "thread/resume",
                        "id": 1,
                        "params": params
                    })
                } else {
                    let mut params = json!({
                        "cwd": cwd_string,
                        "approvalPolicy": approval_policy,
                        "sandbox": sandbox,
                        "approvalsReviewer": approvals_reviewer,
                        "serviceName": "michelle"
                    });
                    if let Some(model) = model.as_deref() {
                        params["model"] = json!(model);
                    }
                    if let Some(service_tier) = service_tier.as_deref() {
                        params["serviceTier"] = json!(service_tier);
                    }
                    json!({
                        "method": "thread/start",
                        "id": 1,
                        "params": params
                    })
                };
                let _ = write_json_line(&mut stdin, &open_thread);

                let mut next_request_id = 10_u64;
                let mut idle_compaction = idle_compaction::IdleCompaction::default();
                while let Ok(command) = idle_compaction.recv(&command_rx) {
                    let message = match command {
                        CommandMessage::Prompt {
                            text,
                            automatic_compaction,
                        } => {
                            idle_compaction.prompt(text.trim() == "/compact");
                            let Some(thread_id) = wait_for_thread_id(&writer_thread_id) else {
                                let _ = writer_events.send(DriverEvent::Error(tr!(
                                    "errors.codex_thread_open_incomplete"
                                )));
                                continue;
                            };
                            next_request_id += 1;
                            if text.trim() == "/compact" {
                                if automatic_compaction {
                                    *writer_automatic_compaction_request.lock() =
                                        Some(next_request_id);
                                }
                                json!({
                                    "method": "thread/compact/start",
                                    "id": next_request_id,
                                    "params": {"threadId": thread_id}
                                })
                            } else {
                                {
                                    let mut title = writer_title_generation.lock();
                                    if title.enabled && !title.launched && title.pending.is_none() {
                                        title.pending = Some(CodexTitleRequest {
                                            prompt: text.clone(),
                                        });
                                    }
                                }
                                let mut params = turn_start_params(
                                    &thread_id,
                                    text,
                                    approval_policy,
                                    approvals_reviewer,
                                    sandbox,
                                );
                                if let Some(model) = model.as_deref() {
                                    params["model"] = json!(model);
                                }
                                if let Some(reasoning_effort) = reasoning_effort.as_deref() {
                                    params["effort"] = json!(reasoning_effort);
                                }
                                if let Some(service_tier) = service_tier.as_deref() {
                                    params["serviceTier"] = json!(service_tier);
                                }
                                json!({
                                    "method": "turn/start",
                                    "id": next_request_id,
                                    "params": params
                                })
                            }
                        }
                        CommandMessage::Steer(text) => {
                            idle_compaction.prompt(false);
                            let (thread_id, active_turn_id) = (
                                writer_thread_id.lock().clone(),
                                writer_turn_id.lock().clone(),
                            );
                            let (Some(thread_id), Some(expected_turn_id)) =
                                (thread_id, active_turn_id)
                            else {
                                let _ = writer_events.send(DriverEvent::SteerRejected {
                                    message: text,
                                    reason: tr!(
                                        "errors.provider_no_active_turn",
                                        provider = "Codex"
                                    ),
                                });
                                continue;
                            };
                            next_request_id += 1;
                            let request_id = next_request_id;
                            writer_pending_steers
                                .lock()
                                .insert(request_id, text.clone());
                            let message = json!({
                                "method": "turn/steer",
                                "id": request_id,
                                "params": {
                                    "threadId": thread_id,
                                    "expectedTurnId": expected_turn_id,
                                    "input": [{"type": "text", "text": text}]
                                }
                            });
                            if let Err(error) = write_json_line(&mut stdin, &message)
                                && let Some(text) = writer_pending_steers.lock().remove(&request_id)
                            {
                                let _ = writer_events.send(DriverEvent::SteerRejected {
                                    message: text,
                                    reason: tr!(
                                        "errors.provider_transport_write",
                                        provider = "Codex",
                                        error = error
                                    ),
                                });
                            }
                            continue;
                        }
                        CommandMessage::Cancel => {
                            idle_compaction.prompt(false);
                            let (Some(thread_id), Some(turn_id)) = (
                                writer_thread_id.lock().clone(),
                                writer_turn_id.lock().clone(),
                            ) else {
                                continue;
                            };
                            next_request_id += 1;
                            json!({
                                "method": "turn/interrupt",
                                "id": next_request_id,
                                "params": {"threadId": thread_id, "turnId": turn_id}
                            })
                        }
                        CommandMessage::TurnStarted => {
                            idle_compaction.turn_started();
                            continue;
                        }
                        CommandMessage::TurnFinished {
                            success,
                            context_tokens,
                            completed_at,
                        } => {
                            idle_compaction.turn_finished(success, context_tokens, completed_at);
                            continue;
                        }
                        CommandMessage::Respond {
                            request_id,
                            option_id,
                        } => {
                            let id = parse_rpc_id(&request_id);
                            json!({
                                "id": id,
                                "result": {"decision": option_id}
                            })
                        }
                        CommandMessage::RespondUserInput {
                            request_id,
                            answers,
                        } => {
                            let answers = answers
                                .into_iter()
                                .map(|answer| {
                                    (answer.question_id, json!({"answers": answer.answers}))
                                })
                                .collect::<serde_json::Map<_, _>>();
                            json!({
                                "id": parse_rpc_id(&request_id),
                                "result": {"answers": answers}
                            })
                        }
                        CommandMessage::Rollback { turns, response } => {
                            idle_compaction.prompt(false);
                            let Some(thread_id) = wait_for_thread_id(&writer_thread_id) else {
                                let _ = response
                                    .send(Err("Codex did not finish opening its thread.".into()));
                                continue;
                            };
                            next_request_id += 1;
                            let request_id = next_request_id;
                            writer_pending_rollbacks
                                .lock()
                                .insert(request_id, (turns, response));
                            let message = json!({
                                "method": "thread/rollback",
                                "id": request_id,
                                "params": {
                                    "threadId": thread_id,
                                    "numTurns": turns
                                }
                            });
                            if let Err(error) = write_json_line(&mut stdin, &message)
                                && let Some((_, response)) =
                                    writer_pending_rollbacks.lock().remove(&request_id)
                            {
                                let _ = response
                                    .send(Err(format!("Codex transport write failed: {error}")));
                            }
                            continue;
                        }
                        CommandMessage::PrepareFork {
                            turns_to_remove,
                            response,
                        } => {
                            let Some(thread_id) = wait_for_thread_id(&writer_thread_id) else {
                                let _ = response
                                    .send(Err("Codex did not finish opening its thread.".into()));
                                continue;
                            };
                            let last_turn_id = {
                                let turn_ids = writer_turn_ids.lock();
                                match fork_last_turn_id(&turn_ids, turns_to_remove) {
                                    Ok(turn_id) => turn_id,
                                    Err(error) => {
                                        let _ = response.send(Err(error));
                                        continue;
                                    }
                                }
                            };
                            let _ = response.send(Ok((thread_id, last_turn_id)));
                            continue;
                        }
                        CommandMessage::Options(options) => {
                            model = options.model;
                            reasoning_effort = options.reasoning_effort;
                            service_tier = options.service_tier;
                            continue;
                        }
                        CommandMessage::Goal(operation) => {
                            let quiet = matches!(operation, GoalOperation::Refresh);
                            if writer_goal_rpcs.lock().unsupported {
                                if !quiet {
                                    let _ = writer_events.send(DriverEvent::Error(tr!(
                                        "errors.codex_goals_unsupported"
                                    )));
                                }
                                continue;
                            }
                            let Some(thread_id) = wait_for_thread_id(&writer_thread_id) else {
                                if !quiet {
                                    let _ = writer_events.send(DriverEvent::Error(tr!(
                                        "errors.codex_thread_open_incomplete"
                                    )));
                                }
                                continue;
                            };
                            next_request_id += 1;
                            let request_id = next_request_id;
                            let (pending, message) = match operation {
                                GoalOperation::Refresh => (
                                    PendingGoalRpc::Get { quiet: true },
                                    json!({
                                        "method": "thread/goal/get",
                                        "id": request_id,
                                        "params": {"threadId": thread_id}
                                    }),
                                ),
                                GoalOperation::Clear => (
                                    PendingGoalRpc::Clear,
                                    json!({
                                        "method": "thread/goal/clear",
                                        "id": request_id,
                                        "params": {"threadId": thread_id}
                                    }),
                                ),
                                GoalOperation::Set {
                                    objective,
                                    status,
                                    replace: true,
                                } => (
                                    PendingGoalRpc::ClearThenSet { objective, status },
                                    json!({
                                        "method": "thread/goal/clear",
                                        "id": request_id,
                                        "params": {"threadId": thread_id}
                                    }),
                                ),
                                GoalOperation::Set {
                                    objective,
                                    status,
                                    replace: false,
                                } => (
                                    PendingGoalRpc::Set,
                                    json!({
                                        "method": "thread/goal/set",
                                        "id": request_id,
                                        "params": goal_set_params(&thread_id, objective, status)
                                    }),
                                ),
                            };
                            writer_goal_rpcs.lock().pending.insert(request_id, pending);
                            message
                        }
                        CommandMessage::RefreshBackgroundWork => {
                            if writer_background_rpcs.lock().unsupported {
                                continue;
                            }
                            let Some(thread_id) = wait_for_thread_id(&writer_thread_id) else {
                                continue;
                            };
                            next_request_id += 1;
                            writer_background_rpcs.lock().lists.insert(next_request_id);
                            json!({
                                "method": "thread/backgroundTerminals/list",
                                "id": next_request_id,
                                "params": {
                                    "threadId": thread_id,
                                    "cursor": null,
                                    "limit": 100
                                }
                            })
                        }
                        CommandMessage::StopBackgroundWork { key, control_id } => {
                            let Some(thread_id) = wait_for_thread_id(&writer_thread_id) else {
                                let _ = writer_events.send(DriverEvent::BackgroundWork(
                                    BackgroundWorkEvent::StopFailed {
                                        key,
                                        message: tr!("errors.codex_thread_open_incomplete"),
                                    },
                                ));
                                continue;
                            };
                            next_request_id += 1;
                            writer_background_rpcs
                                .lock()
                                .stops
                                .insert(next_request_id, key);
                            json!({
                                "method": "thread/backgroundTerminals/terminate",
                                "id": next_request_id,
                                "params": {
                                    "threadId": thread_id,
                                    "processId": control_id
                                }
                            })
                        }
                        CommandMessage::GeneratedTitle(title) => {
                            let Some(thread_id) = wait_for_thread_id(&writer_thread_id) else {
                                continue;
                            };
                            // Update Michelle even if persisting the name back to
                            // Codex fails; the app-server notification will
                            // echo the same value when the write succeeds.
                            let _ = writer_events
                                .send(DriverEvent::AutoTitleUpdated(Some(title.clone())));
                            next_request_id += 1;
                            json!({
                                "method": "thread/name/set",
                                "id": next_request_id,
                                "params": {"threadId": thread_id, "name": title}
                            })
                        }
                        CommandMessage::Shutdown => break,
                    };
                    if let Err(error) = write_json_line(&mut stdin, &message) {
                        let _ = writer_events.send(DriverEvent::Error(tr!(
                            "errors.provider_transport_write",
                            provider = "Codex",
                            error = error
                        )));
                        break;
                    }
                }
            })?;

        let reader_thread_id = thread_id.clone();
        let reader_turn_id = turn_id.clone();
        let reader_turn_ids = turn_ids.clone();
        let reader_pending_rollbacks = pending_rollbacks.clone();
        let reader_pending_steers = pending_steers.clone();
        let reader_background_rpcs = background_rpcs.clone();
        let reader_goal_rpcs = goal_rpcs.clone();
        let reader_title_generation = title_generation;
        let reader_commands = commands.clone();
        let reader_events = events.clone();
        let reader_thread = thread::Builder::new()
            .name("michelle-codex-reader".into())
            .spawn(move || {
                let mut stream_state = CodexStreamState::new(automatic_compaction_request);
                for line in BufReader::new(stdout).lines() {
                    match line {
                        Ok(line) if !line.trim().is_empty() => {
                            match serde_json::from_str::<Value>(&line) {
                                Ok(value) => {
                                    let main_turn_started = is_codex_turn_started(
                                        &value,
                                        reader_thread_id.lock().as_deref(),
                                    );
                                    stream_state.handle_message(
                                        value,
                                        &reader_thread_id,
                                        &reader_turn_id,
                                        &reader_turn_ids,
                                        &reader_pending_rollbacks,
                                        &reader_pending_steers,
                                        &reader_background_rpcs,
                                        &reader_goal_rpcs,
                                        &reader_commands,
                                        &reader_events,
                                    );
                                    if main_turn_started {
                                        let request = {
                                            let mut title = reader_title_generation.lock();
                                            if title.enabled && !title.launched {
                                                let request = title.pending.take();
                                                title.launched = request.is_some();
                                                request
                                            } else {
                                                None
                                            }
                                        };
                                        if let Some(request) = request {
                                            let binary = title_binary.clone();
                                            let cwd = title_cwd.clone();
                                            let commands = reader_commands.clone();
                                            let _ = thread::Builder::new()
                                                .name("michelle-codex-title".into())
                                                .spawn(move || {
                                                    if let Ok(title) = generate_codex_title(
                                                        &binary,
                                                        &cwd,
                                                        &request.prompt,
                                                    ) {
                                                        let _ = commands.send(
                                                            CommandMessage::GeneratedTitle(title),
                                                        );
                                                    }
                                                });
                                        }
                                    }
                                }
                                Err(error) => {
                                    let _ = reader_events.send(DriverEvent::Error(tr!(
                                        "errors.provider_invalid_json",
                                        provider = "Codex",
                                        error = error
                                    )));
                                }
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            let _ = reader_events.send(DriverEvent::Error(tr!(
                                "errors.provider_transport_read",
                                provider = "Codex",
                                error = error
                            )));
                            break;
                        }
                    }
                }
            })?;

        let last_visible_stderr = Arc::new(Mutex::new(None::<String>));
        let stderr_last_error = last_visible_stderr.clone();
        let stderr_events = events.clone();
        let stderr_thread = thread::Builder::new()
            .name("michelle-codex-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if is_visible_stderr_notice(&line) {
                        let error = clean_stderr(&line);
                        *stderr_last_error.lock() = Some(error.clone());
                        let _ = stderr_events.send(DriverEvent::Error(error));
                    }
                }
            })?;

        thread::Builder::new()
            .name("michelle-codex-process".into())
            .spawn(move || {
                let status = child.wait();
                let _ = reader_thread.join();
                let _ = stderr_thread.join();
                match status {
                    Ok(status) if !status.success() && last_visible_stderr.lock().is_none() => {
                        let _ = events.send(DriverEvent::Error(tr!(
                            "errors.provider_exited",
                            provider = "Codex app-server",
                            status = status
                        )));
                    }
                    Err(error) => {
                        let _ = events.send(DriverEvent::Error(tr!(
                            "errors.read_provider_exit_status",
                            provider = "Codex app-server",
                            error = error
                        )));
                    }
                    _ => {}
                }
                let _ = events.send(DriverEvent::ProcessExited);
            })?;

        Ok(Self {
            commands,
            binary,
            cwd,
            mode,
            computer_use_process_directory,
            computer_use_server_path,
            computer_use_preview_monitor,
        })
    }
}

fn codex_permissions(mode: RuntimeMode) -> (&'static str, &'static str, &'static str) {
    match mode {
        RuntimeMode::Ask => ("untrusted", "read-only", "user"),
        RuntimeMode::AutoAcceptEdits => ("on-request", "workspace-write", "user"),
        RuntimeMode::Auto => ("on-request", "workspace-write", "auto_review"),
        RuntimeMode::FullAccess => ("never", "danger-full-access", "user"),
    }
}

fn codex_sandbox_policy(sandbox: &str) -> Value {
    match sandbox {
        "read-only" => json!({"type": "readOnly"}),
        "danger-full-access" => json!({"type": "dangerFullAccess"}),
        _ => json!({"type": "workspaceWrite"}),
    }
}

fn turn_start_params(
    thread_id: &str,
    text: String,
    approval_policy: &str,
    approvals_reviewer: &str,
    sandbox: &str,
) -> Value {
    json!({
        "threadId": thread_id,
        "input": [{"type": "text", "text": text}],
        "approvalPolicy": approval_policy,
        "approvalsReviewer": approvals_reviewer,
        "sandboxPolicy": codex_sandbox_policy(sandbox),
        // Some current models default reasoning summaries to `none`. Michelle has
        // a native reasoning disclosure, so explicitly request readable text.
        "summary": "auto"
    })
}

fn toml_string(value: &str) -> String {
    serde_json::to_string(value).expect("a filesystem path is always valid JSON")
}

/// `thread/goal/set` params. Omitted fields keep their provider-side value,
/// so a status-only change must not resend the objective.
fn goal_set_params(
    thread_id: &str,
    objective: Option<String>,
    status: Option<ThreadGoalStatus>,
) -> Value {
    let mut params = json!({"threadId": thread_id});
    if let Some(objective) = objective {
        params["objective"] = json!(objective);
    }
    if let Some(status) = status
        && let Ok(status) = serde_json::to_value(status)
    {
        params["status"] = status;
    }
    params
}

/// Parse the app-server's `goal` object. [`ThreadGoal`] mirrors its camelCase
/// field names, and serde ignores the extras (`threadId`, timestamps).
fn parse_thread_goal(goal: &Value) -> Option<ThreadGoal> {
    serde_json::from_value(goal.clone()).ok()
}

fn handle_goal_response(
    pending: PendingGoalRpc,
    value: &Value,
    goal_rpcs: &Mutex<GoalRpcState>,
    commands: &Sender<CommandMessage>,
    events: &impl DriverEventSink,
) {
    if let Some(error) = value.pointer("/error/message").and_then(Value::as_str) {
        match pending {
            PendingGoalRpc::Get { quiet } => {
                // The automatic probe classifies support; an older app-server
                // without the goal API should not toast on every connect.
                let lowered = error.to_ascii_lowercase();
                if lowered.contains("method not found") || lowered.contains("unsupported") {
                    goal_rpcs.lock().unsupported = true;
                }
                if !quiet {
                    let _ = events.send(DriverEvent::Error(error.to_owned()));
                }
            }
            PendingGoalRpc::Set | PendingGoalRpc::Clear | PendingGoalRpc::ClearThenSet { .. } => {
                let _ = events.send(DriverEvent::Error(error.to_owned()));
            }
        }
        return;
    }
    match pending {
        PendingGoalRpc::Get { .. } => {
            let goal = value.pointer("/result/goal").and_then(parse_thread_goal);
            let _ = events.send(DriverEvent::GoalUpdated(goal));
        }
        PendingGoalRpc::Set => {
            if let Some(goal) = value.pointer("/result/goal").and_then(parse_thread_goal) {
                let _ = events.send(DriverEvent::GoalUpdated(Some(goal)));
            }
        }
        PendingGoalRpc::Clear => {
            let _ = events.send(DriverEvent::GoalUpdated(None));
        }
        PendingGoalRpc::ClearThenSet { objective, status } => {
            let _ = events.send(DriverEvent::GoalUpdated(None));
            let _ = commands.send(CommandMessage::Goal(GoalOperation::Set {
                objective,
                status,
                replace: false,
            }));
        }
    }
}

impl DriverControl for CodexDriver {
    fn prompt(&self, prompt: String) {
        let _ = self.commands.send(CommandMessage::Prompt {
            text: prompt,
            automatic_compaction: false,
        });
    }

    fn supports_steer(&self) -> bool {
        true
    }

    fn steer(&self, prompt: String) {
        let _ = self.commands.send(CommandMessage::Steer(prompt));
    }

    fn cancel(&self) {
        let _ = self.commands.send(CommandMessage::Cancel);
    }

    fn cancel_computer_use(&self) {
        if let (Some(directory), Some(server_path)) = (
            self.computer_use_process_directory.as_deref(),
            self.computer_use_server_path.as_deref(),
        ) {
            computer_use_runtime::stop_registered_processes(directory, server_path);
        }
    }

    fn refresh_background_work(&self) {
        let _ = self.commands.send(CommandMessage::RefreshBackgroundWork);
    }

    fn stop_background_work(&self, key: BackgroundWorkKey, control_id: String) {
        let _ = self
            .commands
            .send(CommandMessage::StopBackgroundWork { key, control_id });
    }

    fn respond(&self, request_id: String, option_id: String) {
        let _ = self.commands.send(CommandMessage::Respond {
            request_id,
            option_id,
        });
    }

    fn respond_user_input(&self, request_id: String, answers: Vec<UserInputAnswer>) {
        let _ = self.commands.send(CommandMessage::RespondUserInput {
            request_id,
            answers,
        });
    }

    fn goal(&self, operation: GoalOperation) {
        let _ = self.commands.send(CommandMessage::Goal(operation));
    }

    fn apply_options(&self, options: SessionOptions) -> bool {
        // Model, effort and tier ride on every `turn/start`, so the next turn
        // picks them up. The approval policy and sandbox are not treated the
        // same way even though they are also per-turn fields: loosening or
        // tightening what an already-running agent may touch deserves a fresh
        // thread, so a mode change asks to be restarted instead.
        if options.mode != self.mode {
            return false;
        }
        self.commands.send(CommandMessage::Options(options)).is_ok()
    }

    fn rollback(&self, turns: usize) -> anyhow::Result<Option<ProviderResumeCursor>> {
        if turns == 0 {
            return Ok(None);
        }
        let (response_tx, response_rx) = bounded(1);
        self.commands
            .send(CommandMessage::Rollback {
                turns,
                response: response_tx,
            })
            .context("Codex driver stopped before rollback")?;
        response_rx
            .recv_timeout(Duration::from_secs(15))
            .context("timed out waiting for Codex conversation rollback")?
            .map_err(anyhow::Error::msg)?;
        Ok(None)
    }

    fn fork(&self, turns_to_remove: usize) -> anyhow::Result<ProviderResumeCursor> {
        let (response_tx, response_rx) = bounded(1);
        self.commands
            .send(CommandMessage::PrepareFork {
                turns_to_remove,
                response: response_tx,
            })
            .context("Codex driver stopped before forking")?;
        let (thread_id, last_turn_id) = response_rx
            .recv_timeout(Duration::from_secs(15))
            .context("timed out waiting for Codex conversation fork")?
            .map_err(anyhow::Error::msg)?;
        // Keep the source transport free while the caller's background task
        // creates and closes the fork in its own short-lived app-server.
        crate::codex_session::fork_session_at_turn(
            &self.binary,
            &self.cwd,
            &thread_id,
            &last_turn_id,
        )
    }
}

impl Drop for CodexDriver {
    fn drop(&mut self) {
        self.cancel_computer_use();
        drop(self.computer_use_preview_monitor.take());
        if let Some(directory) = self.computer_use_process_directory.as_deref() {
            let _ = fs::remove_dir_all(directory);
        }
        let _ = self.commands.send(CommandMessage::Shutdown);
    }
}

fn write_json_line(writer: &mut impl Write, value: &Value) -> std::io::Result<()> {
    serde_json::to_writer(&mut *writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn is_codex_turn_started(value: &Value, thread_id: Option<&str>) -> bool {
    let Some(thread_id) = thread_id else {
        return false;
    };
    value.get("method").and_then(Value::as_str) == Some("turn/started")
        && value.pointer("/params/threadId").and_then(Value::as_str) == Some(thread_id)
}

fn wait_for_thread_id(thread_id: &Mutex<Option<String>>) -> Option<String> {
    for _ in 0..500 {
        if let Some(thread_id) = thread_id.lock().clone() {
            return Some(thread_id);
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}

fn fork_last_turn_id(turn_ids: &[String], turns_to_remove: usize) -> Result<String, String> {
    turn_ids
        .len()
        .checked_sub(turns_to_remove + 1)
        .and_then(|index| turn_ids.get(index))
        .cloned()
        .ok_or_else(|| "Codex has no completed turn at that response.".to_owned())
}

fn parse_rpc_id(value: &str) -> Value {
    value
        .parse::<u64>()
        .map(Value::from)
        .unwrap_or_else(|_| Value::String(value.to_owned()))
}

fn clean_stderr(line: &str) -> String {
    line.split_once(": ")
        .map(|(_, message)| message.to_owned())
        .unwrap_or_else(|| line.to_owned())
}

fn is_visible_stderr_notice(line: &str) -> bool {
    let lowercase = line.to_ascii_lowercase();
    if lowercase.contains("transport channel closed")
        || lowercase.contains("missing authorization header")
    {
        return false;
    }
    line.contains(" ERROR ")
        || lowercase.starts_with("error:")
        || line.contains('⚠')
        || lowercase.contains("fatal")
        || lowercase.contains("warning")
        || lowercase.contains("no such file or directory")
        || lowercase.contains("mcp startup incomplete")
}
