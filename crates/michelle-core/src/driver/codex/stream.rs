//! Decode replies and fold notifications in app-server wire order.
use super::*;
use crate::model::{
    ActivityItem, ActivityKind, BackgroundWorkItem, BackgroundWorkKind, BackgroundWorkStatus,
    PermissionOption, UserInputOption, UserInputQuestion, unix_time_millis,
};

#[cfg(test)]
mod tests;

const CODEX_CITATION_START: char = '\u{e200}';
const CODEX_CITATION_END: char = '\u{e201}';
const CODEX_CITATION_SEPARATOR: char = '\u{e202}';

#[derive(Default)]
pub(super) struct CodexStreamState {
    automatic_compaction_request: Arc<Mutex<Option<u64>>>,
    context_tokens: Option<u64>,
    citations: HashMap<String, String>,
    citation_numbers: HashMap<String, usize>,
    citation_buffer: String,
    next_citation_number: usize,
    /// Item id and part index of the reasoning chunk currently streaming.
    reasoning_part: Option<(String, u64)>,
}

impl CodexStreamState {
    pub(super) fn new(automatic_compaction_request: Arc<Mutex<Option<u64>>>) -> Self {
        Self {
            automatic_compaction_request,
            ..Self::default()
        }
    }

    fn begin_turn(&mut self) {
        self.context_tokens = None;
        self.citations.clear();
        self.citation_numbers.clear();
        self.citation_buffer.clear();
        self.next_citation_number = 1;
        self.reasoning_part = None;
    }

    fn capture_citations(&mut self, item: &Value) {
        if item.get("type").and_then(Value::as_str) != Some("webSearch") {
            return;
        }
        let Some(results) = item.get("results").and_then(Value::as_array) else {
            return;
        };
        for result in results {
            let reference = result
                .get("ref_id")
                .or_else(|| result.get("refId"))
                .and_then(Value::as_str)
                .filter(|reference| !reference.is_empty());
            let url = result
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| !url.is_empty());
            if let (Some(reference), Some(url)) = (reference, url) {
                self.citations.insert(reference.into(), url.into());
            }
        }
    }

    fn rewrite_citation_delta(&mut self, delta: &str) -> String {
        self.citation_buffer.push_str(delta);
        let mut input = std::mem::take(&mut self.citation_buffer);
        let mut output = String::with_capacity(input.len());

        loop {
            let Some(start) = input.find(CODEX_CITATION_START) else {
                output.push_str(&input);
                break;
            };
            output.push_str(&input[..start]);
            let marker_start = start + CODEX_CITATION_START.len_utf8();
            let Some(end_offset) = input[marker_start..].find(CODEX_CITATION_END) else {
                self.citation_buffer.push_str(&input[start..]);
                break;
            };
            let marker_end = marker_start + end_offset;
            let marker = &input[marker_start..marker_end];
            let citation = self.render_citation(marker);
            if !citation.is_empty() {
                if output
                    .chars()
                    .last()
                    .is_some_and(|character| !character.is_whitespace())
                {
                    output.push(' ');
                }
                output.push_str(&citation);
            }
            input.drain(..marker_end + CODEX_CITATION_END.len_utf8());
        }

        output
    }

    fn render_citation(&mut self, marker: &str) -> String {
        let mut parts = marker.split(CODEX_CITATION_SEPARATOR);
        if parts.next() != Some("cite") {
            return String::new();
        }

        let mut links = Vec::new();
        for reference in parts.filter(|part| !part.is_empty()) {
            let Some(url) = self.citations.get(reference).cloned() else {
                continue;
            };
            let number = *self
                .citation_numbers
                .entry(reference.into())
                .or_insert_with(|| {
                    let number = self.next_citation_number;
                    self.next_citation_number += 1;
                    number
                });
            links.push(format!("[{number}]({})", markdown_link_destination(&url)));
        }
        links.join(" ")
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_message(
        &mut self,
        value: Value,
        thread_id: &Mutex<Option<String>>,
        turn_id: &Mutex<Option<String>>,
        turn_ids: &Mutex<Vec<String>>,
        pending_rollbacks: &Mutex<HashMap<u64, (usize, Sender<Result<(), String>>)>>,
        pending_steers: &Mutex<HashMap<u64, String>>,
        background_rpcs: &Mutex<BackgroundRpcState>,
        goal_rpcs: &Mutex<GoalRpcState>,
        commands: &Sender<CommandMessage>,
        events: &impl DriverEventSink,
    ) {
        // JSON-RPC IDs are scoped to each peer, so an app-server request may use
        // the same numeric ID as one of Michelle's earlier requests. Only messages
        // without a method are responses to Michelle-originated requests.
        let is_response = value.get("method").is_none();
        if is_response && value.get("error").is_some() {
            let mut request = self.automatic_compaction_request.lock();
            if request.is_some() && *request == value.get("id").and_then(Value::as_u64) {
                *request = None;
            }
        }
        let pending_goal = is_response
            .then(|| value.get("id").and_then(Value::as_u64))
            .flatten()
            .and_then(|id| goal_rpcs.lock().pending.remove(&id));
        if let Some(pending) = pending_goal {
            handle_goal_response(pending, &value, goal_rpcs, commands, events);
            return;
        }
        let pending_background = is_response
            .then(|| value.get("id").and_then(Value::as_u64))
            .flatten()
            .and_then(|id| background_rpcs.lock().take(id));
        if let Some(pending) = pending_background {
            match pending {
                PendingBackgroundRpc::List => {
                    if let Some(error) = value.pointer("/error/message").and_then(Value::as_str) {
                        if error.to_ascii_lowercase().contains("method not found")
                            || error.to_ascii_lowercase().contains("unsupported")
                        {
                            background_rpcs.lock().unsupported = true;
                        }
                    } else {
                        let items = value
                            .pointer("/result/data")
                            .or_else(|| value.pointer("/result/items"))
                            .or_else(|| value.get("result"))
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(codex_background_terminal)
                            .collect();
                        let _ = events.send(DriverEvent::BackgroundWork(
                            BackgroundWorkEvent::ReconcileProcesses { items },
                        ));
                    }
                }
                PendingBackgroundRpc::Stop(key) => {
                    if let Some(error) = value.pointer("/error/message").and_then(Value::as_str) {
                        let _ = events.send(DriverEvent::BackgroundWork(
                            BackgroundWorkEvent::StopFailed {
                                key,
                                message: error.to_owned(),
                            },
                        ));
                    } else if value.pointer("/result/terminated").and_then(Value::as_bool)
                        == Some(false)
                    {
                        let _ = events.send(DriverEvent::BackgroundWork(
                            BackgroundWorkEvent::StopFailed {
                                key,
                                message: tr!("background.stop_not_running"),
                            },
                        ));
                    } else {
                        let mut item = BackgroundWorkItem::new(
                            key.kind,
                            key.provider_id.clone(),
                            "",
                            BackgroundWorkStatus::Stopped,
                        );
                        item.key = key;
                        item.background = true;
                        item.updated_at_ms = unix_time_millis();
                        let _ = events.send(DriverEvent::BackgroundWork(
                            BackgroundWorkEvent::Upsert(Box::new(item)),
                        ));
                    }
                }
            }
            return;
        }
        if is_response
            && let Some(id) = value.get("id").and_then(Value::as_u64)
            && id != 1
            && let Some(message) = pending_steers.lock().remove(&id)
        {
            if let Some(error) = value.pointer("/error/message").and_then(Value::as_str) {
                let _ = events.send(DriverEvent::SteerRejected {
                    message,
                    reason: error.to_owned(),
                });
            } else {
                let _ = events.send(DriverEvent::SteerAccepted { message });
            }
            return;
        }

        if is_response
            && let Some(id) = value.get("id").and_then(Value::as_u64)
            && id != 1
            && let Some((turns, response)) = pending_rollbacks.lock().remove(&id)
        {
            let result = value
                .pointer("/error/message")
                .and_then(Value::as_str)
                .map_or_else(|| Ok(()), |error| Err(error.to_owned()));
            if result.is_ok() {
                let retained = turn_ids.lock().len().saturating_sub(turns);
                turn_ids.lock().truncate(retained);
            }
            let _ = response.send(result);
            return;
        }

        if is_response && value.get("id").and_then(Value::as_u64) == Some(1) {
            if let Some(id) = value.pointer("/result/thread/id").and_then(Value::as_str) {
                *turn_ids.lock() = value
                    .pointer("/result/thread/turns")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|turn| turn.get("id").and_then(Value::as_str).map(str::to_owned))
                    .collect();
                *thread_id.lock() = Some(id.to_owned());
                if let Some(title) = value
                    .pointer("/result/thread/name")
                    .and_then(Value::as_str)
                    .filter(|title| !title.trim().is_empty())
                {
                    let _ = events.send(DriverEvent::AutoTitleUpdated(Some(title.to_owned())));
                }
                let _ = events.send(DriverEvent::Connected {
                    provider_cursor: Some(ProviderResumeCursor::Codex {
                        thread_id: id.to_owned(),
                    }),
                });
                // A resumed thread may carry a goal set in an earlier run; probe
                // once so the client shows it without waiting for a notification.
                let _ = commands.send(CommandMessage::Goal(GoalOperation::Refresh));
            } else if let Some(error) = value.pointer("/error/message").and_then(Value::as_str) {
                let _ = events.send(DriverEvent::Error(error.to_owned()));
            }
            return;
        }

        let Some(method) = value.get("method").and_then(Value::as_str) else {
            if let Some(error) = value.pointer("/error/message").and_then(Value::as_str) {
                let _ = events.send(DriverEvent::Error(error.to_owned()));
            }
            return;
        };
        let params = value.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "turn/started" => {
                self.begin_turn();
                if let Some(id) = params.pointer("/turn/id").and_then(Value::as_str) {
                    *turn_id.lock() = Some(id.to_owned());
                    let mut turn_ids = turn_ids.lock();
                    if turn_ids.last().is_none_or(|last| last != id) {
                        turn_ids.push(id.to_owned());
                    }
                }
                let _ = commands.send(CommandMessage::TurnStarted);
                // Idle compaction is maintenance, not a new user-facing reply.
                if self.automatic_compaction_request.lock().is_none() {
                    let _ = events.send(DriverEvent::TurnStarted);
                }
            }
            "item/agentMessage/delta" => {
                if let Some(delta) = params.get("delta").and_then(Value::as_str) {
                    let delta = self.rewrite_citation_delta(delta);
                    if !delta.is_empty() {
                        let _ = events.send(DriverEvent::TextDelta(delta));
                    }
                }
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                if let Some(delta) = params
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|delta| !delta.is_empty())
                {
                    // Codex splits reasoning into parts and numbers them, but the deltas
                    // carry no separator of their own. Concatenating them runs the parts
                    // together, which also glues the bold headers into `****`.
                    let part = params
                        .get("summaryIndex")
                        .or_else(|| params.get("contentIndex"))
                        .and_then(Value::as_u64)
                        .map(|index| {
                            (
                                params
                                    .get("itemId")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                index,
                            )
                        });
                    if let Some(part) = part {
                        let previous = self.reasoning_part.replace(part.clone());
                        if previous.is_some_and(|previous| previous != part) {
                            let _ = events.send(DriverEvent::ReasoningDelta("\n\n".to_owned()));
                        }
                    }
                    let _ = events.send(DriverEvent::ReasoningDelta(delta.to_owned()));
                }
            }
            "item/commandExecution/outputDelta" => {
                if let (Some(item_id), Some(delta)) = (
                    params.get("itemId").and_then(Value::as_str),
                    params.get("delta").and_then(Value::as_str),
                ) && !delta.is_empty()
                {
                    let _ = events.send(DriverEvent::BackgroundWork(
                        BackgroundWorkEvent::OutputDelta {
                            key: BackgroundWorkKey::new(BackgroundWorkKind::Process, item_id),
                            delta: delta.to_owned(),
                        },
                    ));
                }
            }
            "item/started" | "item/completed" => {
                if let Some(item) = params.get("item") {
                    self.capture_citations(item);
                    let complete = method == "item/completed";
                    if let Some(work) = codex_command_work(item, complete) {
                        let _ = events.send(DriverEvent::BackgroundWork(
                            BackgroundWorkEvent::Upsert(Box::new(work)),
                        ));
                    }
                    for work in codex_subagent_work(item) {
                        let _ = events.send(DriverEvent::BackgroundWork(
                            BackgroundWorkEvent::Upsert(Box::new(work)),
                        ));
                    }
                    let kind = codex_activity_kind(item);
                    if let Some(kind) = kind {
                        let title = if item.get("type").and_then(Value::as_str)
                            == Some("contextCompaction")
                        {
                            tr!(if complete {
                                "activity.compacted_context"
                            } else {
                                "activity.compacting_context"
                            })
                        } else {
                            codex_item_title(item)
                        };
                        let output = codex_item_output(item);
                        let image_urls = codex_item_image_urls(item);
                        let detail = codex_item_detail(item, output.as_deref());
                        let activity = ActivityItem::new(
                            item.get("id").and_then(Value::as_str).map(str::to_owned),
                            kind,
                            title,
                            detail,
                            complete,
                        )
                        .with_tool_name(item.get("tool").and_then(Value::as_str))
                        .with_mcp_server(item.get("server").and_then(Value::as_str))
                        .with_arguments(codex_item_arguments(item))
                        .with_activity_source(Some(item))
                        .with_output(output)
                        .with_image_urls(image_urls)
                        .with_failed(codex_item_failed(item));
                        let _ = events.send(DriverEvent::RichActivity(activity));
                    }
                }
            }
            "turn/completed" => {
                self.citation_buffer.clear();
                *turn_id.lock() = None;
                let status = params
                    .pointer("/turn/status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                let error = params
                    .pointer("/turn/error/message")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let _ = commands.send(CommandMessage::TurnFinished {
                    success: status == "completed",
                    context_tokens: self.context_tokens,
                    completed_at: Instant::now(),
                });
                if self.automatic_compaction_request.lock().take().is_none() {
                    let _ = events.send(DriverEvent::TurnFinished {
                        success: status == "completed",
                        summary: error,
                    });
                } else if let Some(error) = error {
                    let _ = events.send(DriverEvent::Error(error));
                }
            }
            "thread/name/updated" => {
                let current_thread_id = thread_id.lock().clone();
                if params.get("threadId").and_then(Value::as_str) == current_thread_id.as_deref() {
                    let title = params
                        .get("threadName")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let _ = events.send(DriverEvent::AutoTitleUpdated(title));
                }
            }
            "thread/tokenUsage/updated" => {
                // `last` is the newest model call, so its total is what occupies
                // the context window right now; `total` sums the whole thread.
                let usage = params.get("tokenUsage");
                let tokens = usage
                    .and_then(|usage| usage.pointer("/last/totalTokens"))
                    .and_then(Value::as_u64);
                self.context_tokens = tokens;
                let tokens = tokens.filter(|tokens| *tokens > 0);
                let window = usage
                    .and_then(|usage| usage.get("modelContextWindow"))
                    .and_then(Value::as_u64)
                    .filter(|window| *window > 0);
                if tokens.is_some() || window.is_some() {
                    let _ = events.send(DriverEvent::UsageUpdated {
                        context_tokens: tokens,
                        context_window: window,
                    });
                }
            }
            "account/rateLimits/updated" => {
                if let Some(plan) = codex_plan_usage(params.get("rateLimits")) {
                    let _ = events.send(DriverEvent::PlanUsageUpdated(plan));
                }
            }
            "thread/goal/updated" => {
                if params.get("threadId").and_then(Value::as_str) == thread_id.lock().as_deref()
                    && let Some(goal) = params.get("goal").and_then(parse_thread_goal)
                {
                    let _ = events.send(DriverEvent::GoalUpdated(Some(goal)));
                }
            }
            "thread/goal/cleared" => {
                if params.get("threadId").and_then(Value::as_str) == thread_id.lock().as_deref() {
                    let _ = events.send(DriverEvent::GoalUpdated(None));
                }
            }
            "error" => {
                if let Some(message) = params.get("message").and_then(Value::as_str) {
                    let _ = events.send(DriverEvent::Error(message.to_owned()));
                }
            }
            "mcpServer/startupStatus/updated"
                if params.get("status").and_then(Value::as_str) == Some("failed") =>
            {
                if let Some(message) = params.get("error").and_then(Value::as_str) {
                    let name = params.get("name").and_then(Value::as_str).unwrap_or("MCP");
                    let _ = events.send(DriverEvent::Error(format!("{name}: {message}")));
                }
            }
            "item/tool/requestUserInput" if value.get("id").is_some() => {
                let questions = codex_user_input_questions(&params);
                if !questions.is_empty() {
                    let _ = events.send(DriverEvent::UserInputRequested {
                        request_id: rpc_id_string(value.get("id").unwrap()),
                        questions,
                    });
                }
            }
            method if value.get("id").is_some() && method.contains("requestApproval") => {
                let request_id = rpc_id_string(value.get("id").unwrap());
                let (title, detail) = approval_copy(method, &params);
                let _ = events.send(DriverEvent::Permission {
                    request_id,
                    title,
                    detail,
                    options: vec![
                        PermissionOption {
                            id: "accept".into(),
                            label: tr!("permission.allow_once"),
                            allow: true,
                        },
                        PermissionOption {
                            id: "acceptForSession".into(),
                            label: tr!("permission.allow_for_session"),
                            allow: true,
                        },
                        PermissionOption {
                            id: "decline".into(),
                            label: tr!("common.deny"),
                            allow: false,
                        },
                    ],
                });
            }
            _ => {}
        }
    }
}

fn markdown_link_destination(url: &str) -> String {
    url.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

fn json_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

fn codex_background_terminal(item: &Value) -> Option<BackgroundWorkItem> {
    let item_id = json_id(item.get("itemId").or_else(|| item.get("id")))?;
    let process_id = json_id(item.get("processId"))?;
    let command = item
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| tr!("background.process"));
    let mut work = BackgroundWorkItem::new(
        BackgroundWorkKind::Process,
        item_id,
        command.clone(),
        BackgroundWorkStatus::Running,
    );
    work.command = Some(command);
    work.cwd = item.get("cwd").and_then(Value::as_str).map(str::to_owned);
    let mut telemetry = Vec::new();
    if let Some(pid) = item.get("osPid").and_then(Value::as_u64) {
        telemetry.push(format!("PID {pid}"));
    }
    if let Some(cpu) = item.get("cpuPercent").and_then(Value::as_f64) {
        telemetry.push(format!("CPU {cpu:.1}%"));
    }
    if let Some(rss_kb) = item.get("rssKb").and_then(Value::as_u64) {
        telemetry.push(format!("{:.1} MB", (rss_kb as f64 / 1024.0).max(0.1)));
    }
    if !telemetry.is_empty() {
        work.detail = Some(telemetry.join("  ·  "));
    }
    work.background = true;
    work.can_stop = true;
    work.control_id = Some(process_id);
    work.updated_at_ms = unix_time_millis();
    Some(work)
}

fn codex_command_work(item: &Value, complete: bool) -> Option<BackgroundWorkItem> {
    if item.get("type").and_then(Value::as_str) != Some("commandExecution") {
        return None;
    }
    let item_id = item.get("id").and_then(Value::as_str)?.to_owned();
    let command = item
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| tr!("background.command"));
    let exit_code = item
        .get("exitCode")
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok());
    let status = if !complete {
        BackgroundWorkStatus::Running
    } else if codex_item_failed(item) || exit_code.is_some_and(|code| code != 0) {
        BackgroundWorkStatus::Failed
    } else {
        BackgroundWorkStatus::Completed
    };
    let mut work = BackgroundWorkItem::new(
        BackgroundWorkKind::Process,
        item_id.clone(),
        command.clone(),
        status,
    );
    work.command = Some(command);
    work.cwd = item.get("cwd").and_then(Value::as_str).map(str::to_owned);
    work.output = item
        .get("aggregatedOutput")
        .and_then(Value::as_str)
        .filter(|output| !output.is_empty())
        .map(str::to_owned);
    work.duration_ms = item
        .get("durationMs")
        .or_else(|| item.get("duration_ms"))
        .and_then(Value::as_u64);
    work.exit_code = exit_code;
    work.control_id = json_id(item.get("processId"));
    work.origin_activity_id = Some(item_id);
    work.updated_at_ms = unix_time_millis();
    Some(work)
}

fn codex_agent_status(status: &str) -> BackgroundWorkStatus {
    match status {
        "pendingInit" => BackgroundWorkStatus::Starting,
        "running" => BackgroundWorkStatus::Running,
        "completed" | "shutdown" => BackgroundWorkStatus::Completed,
        "interrupted" => BackgroundWorkStatus::Stopped,
        "errored" | "notFound" => BackgroundWorkStatus::Failed,
        _ => BackgroundWorkStatus::Running,
    }
}

fn codex_subagent_work(item: &Value) -> Vec<BackgroundWorkItem> {
    if item.get("type").and_then(Value::as_str) != Some("collabAgentToolCall") {
        return Vec::new();
    }
    let origin = item.get("id").and_then(Value::as_str).map(str::to_owned);
    let prompt = item
        .get("prompt")
        .and_then(Value::as_str)
        .and_then(|prompt| prompt.lines().find(|line| !line.trim().is_empty()))
        .map(str::trim)
        .filter(|prompt| !prompt.is_empty())
        .map(|prompt| {
            let mut title = prompt.chars().take(96).collect::<String>();
            if prompt.chars().count() > 96 {
                title.push('…');
            }
            title
        })
        .unwrap_or_else(|| tr!("background.subagent"));
    let model = item.get("model").and_then(Value::as_str).map(str::to_owned);
    let parent_id = item
        .get("senderThreadId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let role = item
        .get("agentType")
        .or_else(|| item.get("role"))
        .or_else(|| item.get("tool"))
        .and_then(Value::as_str)
        .map(split_camel_case);
    item.get("agentsStates")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(thread_id, state)| {
            let status = codex_agent_status(
                state
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("running"),
            );
            let mut work = BackgroundWorkItem::new(
                BackgroundWorkKind::Subagent,
                thread_id,
                prompt.clone(),
                status,
            );
            work.detail = state
                .get("message")
                .and_then(Value::as_str)
                .filter(|message| !message.is_empty())
                .map(str::to_owned);
            work.background = true;
            work.origin_activity_id = origin.clone();
            work.role = role.clone();
            work.model = model.clone();
            work.parent_id = parent_id.clone();
            work.updated_at_ms = unix_time_millis();
            work
        })
        .collect()
}

fn codex_user_input_questions(params: &Value) -> Vec<UserInputQuestion> {
    params
        .get("questions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(index, question)| {
            let text = question.get("question").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let id = question
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("question-{index}"));
            let header = question
                .get("header")
                .and_then(Value::as_str)
                .filter(|header| !header.trim().is_empty())
                .unwrap_or("Question")
                .to_owned();
            let options = question
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|option| {
                    let label = option.get("label").and_then(Value::as_str)?.trim();
                    (!label.is_empty()).then(|| UserInputOption {
                        label: label.to_owned(),
                        description: option
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|description| !description.is_empty())
                            .map(str::to_owned),
                    })
                })
                .collect();
            Some(UserInputQuestion {
                id,
                header,
                question: text.to_owned(),
                options,
                // Codex's current request schema is single-select. Keeping
                // this explicit lets the shared UI support providers that do
                // ask for multiple choices without changing the wire shape.
                multi_select: false,
            })
        })
        .collect()
}

/// Map an `account/rateLimits/updated` snapshot into the panel's plan rows.
/// The primary window is the short lane (300 min on ChatGPT plans), the
/// secondary the weekly one; both carry a percent and a unix reset time.
fn codex_plan_usage(snapshot: Option<&Value>) -> Option<crate::usage::PlanUsage> {
    let snapshot = snapshot?;
    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(window) = snapshot.get(key).filter(|window| !window.is_null()) else {
            continue;
        };
        let Some(percent) = window.get("usedPercent").and_then(Value::as_f64) else {
            continue;
        };
        windows.push(crate::usage::PlanWindow {
            label: crate::usage::window_label_from_minutes(
                window.get("windowDurationMins").and_then(Value::as_i64),
            ),
            percent: percent.clamp(0.0, 100.0),
            resets_at: window.get("resetsAt").and_then(Value::as_i64),
        });
    }
    if windows.is_empty() {
        return None;
    }
    Some(crate::usage::PlanUsage {
        plan_label: crate::usage::openai_plan_label(
            snapshot.get("planType").and_then(Value::as_str),
        ),
        windows,
    })
}

fn codex_activity_kind(item: &Value) -> Option<ActivityKind> {
    let item_type = item
        .get("type")
        .and_then(Value::as_str)?
        .to_ascii_lowercase();
    if item_type == "contextcompaction" {
        Some(ActivityKind::Tool)
    } else if item_type.contains("command") {
        Some(
            codex_command_action_presentation(item)
                .map(|(kind, _)| kind)
                .unwrap_or(ActivityKind::Command),
        )
    } else if item_type.contains("filechange") || item_type.contains("patch") {
        Some(ActivityKind::FileChange)
    } else if item_type.contains("websearch") {
        Some(ActivityKind::Search)
    } else if item_type.contains("plan") || item_type.contains("todo") {
        Some(ActivityKind::Plan)
    } else if item_type.contains("tool") || item_type.contains("collab") {
        Some(
            item.get("tool")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(ActivityKind::from_tool_name)
                .unwrap_or(ActivityKind::Tool),
        )
    } else {
        None
    }
}

fn codex_item_title(item: &Value) -> String {
    if let Some((_, title)) = codex_command_action_presentation(item) {
        return title;
    }
    if let Some(command) = item.get("command").and_then(Value::as_str) {
        return command.to_owned();
    }
    if let Some(query) = non_empty_string(item.get("query")) {
        return tr!("activity.search_for", query = query);
    }
    if item.get("type").and_then(Value::as_str) == Some("webSearch") {
        return codex_web_search_title(item);
    }
    if item.get("type").and_then(Value::as_str) == Some("mcpToolCall")
        && let Some(title) = item
            .pointer("/arguments/title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|title| !title.is_empty())
    {
        return title.to_owned();
    }
    if let Some(name) = item.get("tool").and_then(Value::as_str) {
        return split_camel_case(name);
    }
    item.get("type")
        .and_then(Value::as_str)
        .map(split_camel_case)
        .unwrap_or_else(|| tr!("activity.activity"))
}

fn codex_web_search_title(item: &Value) -> String {
    let Some(action) = item.get("action") else {
        return tr!("activity.searched_web");
    };

    match action.get("type").and_then(Value::as_str) {
        Some("search") => {
            if let Some(query) = non_empty_string(action.get("query")) {
                return tr!("activity.search_for", query = query);
            }
            if let Some(query) =
                action
                    .get("queries")
                    .and_then(Value::as_array)
                    .and_then(|queries| {
                        queries
                            .iter()
                            .find_map(|query| non_empty_string(Some(query)))
                    })
            {
                return tr!("activity.search_for", query = query);
            }
            tr!("activity.searched_web")
        }
        Some("openPage") => non_empty_string(action.get("url"))
            .map(|url| tr!("activity.open_url", url = url))
            .unwrap_or_else(|| tr!("activity.opened_web_page")),
        Some("findInPage") => match (
            non_empty_string(action.get("pattern")),
            non_empty_string(action.get("url")),
        ) {
            (Some(pattern), Some(url)) => {
                tr!("activity.find_in_url", pattern = pattern, url = url)
            }
            (Some(pattern), None) => tr!("activity.find_on_page", pattern = pattern),
            (None, Some(url)) => tr!("activity.search_within_url", url = url),
            (None, None) => tr!("activity.searched_within_page"),
        },
        _ => item
            .get("results")
            .and_then(Value::as_array)
            .filter(|results| !results.is_empty())
            .map(|results| {
                if results.len() == 1 {
                    tr!("activity.browsed_page", count = results.len())
                } else {
                    tr!("activity.browsed_pages", count = results.len())
                }
            })
            .unwrap_or_else(|| tr!("activity.browsed_web")),
    }
}

fn non_empty_string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn codex_item_detail(item: &Value, output: Option<&str>) -> Option<String> {
    if codex_item_failed(item)
        && let Some(first_line) =
            output.and_then(|output| output.lines().map(str::trim).find(|line| !line.is_empty()))
    {
        return Some(first_line.to_owned());
    }
    if item.get("type").and_then(Value::as_str) == Some("fileChange") {
        return None;
    }
    item.get("cwd")
        .and_then(Value::as_str)
        .or_else(|| item.get("path").and_then(Value::as_str))
        .or_else(|| item.get("status").and_then(Value::as_str))
        .map(str::to_owned)
}

fn codex_item_arguments(item: &Value) -> Option<String> {
    match item.get("type").and_then(Value::as_str) {
        Some("mcpToolCall") => item
            .get("arguments")
            .filter(|value| !value.is_null())
            .and_then(format_activity_json),
        Some("fileChange") => item
            .get("changes")
            .filter(|value| !value.is_null())
            .and_then(format_activity_json),
        Some("commandExecution") => {
            let mut arguments = serde_json::Map::new();
            if let Some(command) = item.get("command") {
                arguments.insert("command".into(), command.clone());
            }
            if let Some(cwd) = item.get("cwd") {
                arguments.insert("cwd".into(), cwd.clone());
            }
            if let Some(action) = codex_single_presentable_command_action(item) {
                arguments.insert("action".into(), action.clone());
            }
            (!arguments.is_empty())
                .then(|| Value::Object(arguments))
                .as_ref()
                .and_then(format_activity_json)
        }
        _ => None,
    }
}

fn codex_single_presentable_command_action(item: &Value) -> Option<&Value> {
    if item.get("type").and_then(Value::as_str) != Some("commandExecution") {
        return None;
    }
    let [action] = item.get("commandActions")?.as_array()?.as_slice() else {
        return None;
    };
    matches!(
        action.get("type").and_then(Value::as_str),
        Some("read" | "listFiles" | "search")
    )
    .then_some(action)
}

fn codex_command_action_presentation(item: &Value) -> Option<(ActivityKind, String)> {
    match codex_single_presentable_command_action(item)?
        .get("type")
        .and_then(Value::as_str)?
    {
        "read" => Some((ActivityKind::FileRead, tr!("activity.read_file"))),
        "listFiles" => Some((ActivityKind::FileList, tr!("activity.list_files"))),
        "search" => Some((ActivityKind::FileSearch, tr!("activity.search_files"))),
        _ => None,
    }
}

fn codex_item_output(item: &Value) -> Option<String> {
    match item.get("type").and_then(Value::as_str) {
        Some("mcpToolCall") => {
            if let Some(message) = item.pointer("/error/message").and_then(Value::as_str) {
                return non_empty_activity_text(message.to_owned());
            }
            let result = item.get("result").filter(|value| !value.is_null())?;
            if let Some(structured) = result
                .get("structuredContent")
                .filter(|value| !value.is_null())
            {
                return format_activity_json(structured);
            }
            result
                .get("content")
                .filter(|value| !value.is_null())
                .and_then(|content| {
                    let text_items = content
                        .as_array()?
                        .iter()
                        .filter(|item| !is_image_content_item(item));
                    let output = text_items
                        .filter_map(|item| {
                            if item.get("type").and_then(Value::as_str) == Some("text") {
                                item.get("text").and_then(Value::as_str).map(str::to_owned)
                            } else {
                                format_activity_json(item)
                            }
                        })
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    non_empty_activity_text(output)
                })
        }
        Some("commandExecution") => {
            let output = item
                .get("aggregatedOutput")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let exit = item.get("exitCode").and_then(Value::as_i64);
            let text = match (output.trim().is_empty(), exit) {
                (false, Some(exit)) => tr!(
                    "activity.output_with_exit_code",
                    output = output.trim_end(),
                    code = exit
                ),
                (false, None) => output.trim_end().to_owned(),
                (true, Some(exit)) => tr!("activity.exit_code", code = exit),
                (true, None) => return None,
            };
            non_empty_activity_text(text)
        }
        _ => None,
    }
}

fn codex_item_image_urls(item: &Value) -> Vec<String> {
    let content = match item.get("type").and_then(Value::as_str) {
        Some("mcpToolCall") => item.pointer("/result/content"),
        _ => None,
    };
    content
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(image_content_url)
        .collect()
}

fn image_content_url(item: &Value) -> Option<String> {
    let item_type = item.get("type").and_then(Value::as_str);
    if !matches!(item_type, Some("inputImage" | "image")) {
        return None;
    }
    item.get("imageUrl")
        .or_else(|| item.get("image_url"))
        .or_else(|| item.get("url"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            let data = item.get("data").and_then(Value::as_str)?;
            let mime_type = item
                .get("mimeType")
                .or_else(|| item.get("mime_type"))
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            Some(format!("data:{mime_type};base64,{data}"))
        })
}

fn is_image_content_item(item: &Value) -> bool {
    matches!(
        item.get("type").and_then(Value::as_str),
        Some("inputImage" | "image")
    )
}

fn codex_item_failed(item: &Value) -> bool {
    item.get("status").and_then(Value::as_str) == Some("failed")
        || item.get("success").and_then(Value::as_bool) == Some(false)
        || item.get("error").is_some_and(|error| !error.is_null())
        || item
            .get("exitCode")
            .and_then(Value::as_i64)
            .is_some_and(|code| code != 0)
}

fn format_activity_json(value: &Value) -> Option<String> {
    serde_json::to_string_pretty(value)
        .ok()
        .and_then(non_empty_activity_text)
}

fn non_empty_activity_text(value: String) -> Option<String> {
    const MAX_CHARS: usize = 16_000;
    let value = value.trim().to_owned();
    if value.is_empty() {
        return None;
    }
    if value.chars().count() <= MAX_CHARS {
        return Some(value);
    }
    let mut truncated = value.chars().take(MAX_CHARS).collect::<String>();
    truncated.push_str("\n\n… output truncated");
    Some(truncated)
}

fn approval_copy(method: &str, params: &Value) -> (String, String) {
    if method.contains("commandExecution") {
        let command = params
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or("Run a command");
        ("Command approval".into(), command.into())
    } else {
        let reason = params
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("Apply the proposed file changes");
        ("File change approval".into(), reason.into())
    }
}

fn rpc_id_string(value: &Value) -> String {
    value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
}

fn split_camel_case(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 4);
    for (index, character) in value.chars().enumerate() {
        if character == '_' || character == '-' {
            if !output.ends_with(' ') {
                output.push(' ');
            }
            continue;
        }
        if index > 0 && character.is_ascii_uppercase() {
            output.push(' ');
        }
        output.push(character);
    }
    let mut characters = output.chars();
    characters
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + characters.as_str())
        .unwrap_or_else(|| "Activity".into())
}
