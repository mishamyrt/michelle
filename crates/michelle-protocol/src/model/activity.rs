//! Normalize tool activity once for persistence and transcript presentation.

use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ActivityKind {
    Reasoning,
    Command,
    FileChange,
    FileRead,
    FileSearch,
    FileList,
    Search,
    Plan,
    Tool,
}

impl ActivityKind {
    /// Classifies provider tool names without mistaking unrelated MCP tools
    /// such as `create_thread` or `read_mcp_resource` for file operations.
    pub fn from_tool_name(name: &str) -> Self {
        let normalized = name.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        let leaf = normalized
            .rsplit("__")
            .next()
            .unwrap_or(&normalized)
            .rsplit([':', '.', '/'])
            .next()
            .unwrap_or(&normalized);
        let compact = leaf.replace('_', "");

        if matches!(
            compact.as_str(),
            "todo" | "todowrite" | "updateplan" | "plan"
        ) {
            Self::Plan
        } else if matches!(
            compact.as_str(),
            "bash"
                | "command"
                | "execute"
                | "executecommand"
                | "commandexecution"
                | "runcommand"
                | "runterminalcommand"
                | "shell"
                | "shellcommand"
                | "terminal"
        ) {
            Self::Command
        } else if matches!(
            compact.as_str(),
            "applypatch"
                | "create"
                | "createfile"
                | "delete"
                | "deletefile"
                | "edit"
                | "filechange"
                | "fileedit"
                | "editfile"
                | "move"
                | "movefile"
                | "multiedit"
                | "notebookedit"
                | "patch"
                | "rename"
                | "renamefile"
                | "replace"
                | "savefile"
                | "strreplace"
                | "write"
                | "writefile"
        ) {
            Self::FileChange
        } else if matches!(
            compact.as_str(),
            "read" | "fileread" | "readfile" | "readtextfile" | "viewfile"
        ) {
            Self::FileRead
        } else if matches!(
            compact.as_str(),
            "filesearch"
                | "find"
                | "findfiles"
                | "glob"
                | "grep"
                | "ripgrep"
                | "searchfiles"
                | "searchinfiles"
        ) {
            Self::FileSearch
        } else if matches!(
            compact.as_str(),
            "directorylist"
                | "filelist"
                | "list"
                | "listdirectory"
                | "listfiles"
                | "ls"
                | "readdir"
        ) {
            Self::FileList
        } else if matches!(
            compact.as_str(),
            "search" | "searchtool" | "webfetch" | "websearch"
        ) {
            Self::Search
        } else {
            Self::Tool
        }
    }
}

/// What a provider says happened to a file, when it says anything at all.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ActivityFileChangeStatus {
    Added,
    Modified,
    Deleted,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ActivityFileChange {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ActivityFileChangeStatus>,
    /// Unified-diff body for this file, normalized once from whatever the
    /// provider sent: a real patch when it supplied one, otherwise synthesized
    /// from its before/after text. Rendering parses this instead of reaching
    /// back into raw tool arguments on every frame.
    ///
    /// Hunk headers are optional here: a bare `@@` line opens a hunk whose
    /// position in the file the provider never told us, which is the common
    /// case for string-replacement edit tools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
}

impl ActivityFileChange {
    pub fn display_name(&self) -> &str {
        Path::new(&self.path)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.path)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ActivityItem {
    pub id: Uuid,
    #[serde(default)]
    pub source_id: Option<String>,
    pub kind: ActivityKind,
    pub title: String,
    /// Native tool identity, separate from the human-readable activity title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// MCP server identity, kept separate so clients need not parse tool names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_server: Option<String>,
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    /// Images returned by a tool, kept separate from text so large data URLs
    /// are never truncated or treated as literal activity output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_urls: Vec<String>,
    #[serde(default)]
    pub failed: bool,
    pub complete: bool,
    /// Provider-neutral edit metadata prepared when the tool event arrives.
    /// Rendering reads this directly instead of reparsing potentially large
    /// patches on every frame.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_changes: Vec<ActivityFileChange>,
    /// Compact subject prepared from native tool input (a file, query,
    /// directory, or command). The row builder only formats this cached value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_target: Option<String>,
    /// Human-authored command description prepared from native tool input.
    /// This stays separate from `display_target` so the UI can prefer a short
    /// label without discarding the raw command used by detail views.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_description: Option<String>,
    /// Native model reasoning carried by the same ordered activity stream as
    /// tool work. Generic provider `think` tools can still use the ordinary
    /// activity fields and leave this empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningBlock>,
}

impl ActivityItem {
    pub fn new(
        source_id: Option<String>,
        kind: ActivityKind,
        title: impl Into<String>,
        detail: Option<String>,
        complete: bool,
    ) -> Self {
        let title = title.into();
        let display_target = fallback_activity_display_target(kind, &title);
        Self {
            id: Uuid::new_v4(),
            source_id,
            kind,
            title,
            tool_name: None,
            mcp_server: None,
            detail,
            arguments: None,
            output: None,
            image_urls: Vec::new(),
            failed: false,
            complete,
            file_changes: Vec::new(),
            display_target,
            display_description: None,
            reasoning: None,
        }
    }

    pub fn from_reasoning(reasoning: ReasoningBlock, complete: bool) -> Self {
        Self {
            reasoning: Some(reasoning),
            ..Self::new(None, ActivityKind::Reasoning, "Reasoning", None, complete)
        }
    }

    pub fn with_tool_name(mut self, name: Option<&str>) -> Self {
        if let Some(name) = name.map(str::trim).filter(|name| !name.is_empty()) {
            if let Some((server, tool)) = name
                .strip_prefix("mcp__")
                .and_then(|name| name.split_once("__"))
                && !server.is_empty()
                && !tool.is_empty()
            {
                self.mcp_server = Some(server.to_owned());
                self.tool_name = Some(tool.to_owned());
            } else {
                self.tool_name = Some(name.to_owned());
            }
        }
        self
    }

    pub fn with_mcp_server(mut self, server: Option<&str>) -> Self {
        if let Some(server) = server.map(str::trim).filter(|server| !server.is_empty()) {
            self.mcp_server = Some(server.to_owned());
        }
        self
    }

    pub fn with_arguments(mut self, arguments: Option<String>) -> Self {
        self.arguments = arguments;
        self.refresh_activity_metadata();
        self
    }

    pub fn with_activity_source(mut self, source: Option<&serde_json::Value>) -> Self {
        if let Some(source) = source {
            self.refresh_activity_metadata_from_value(source);
        }
        self
    }

    pub fn with_output(mut self, output: Option<String>) -> Self {
        self.output = output;
        self.refresh_command_output();
        self
    }

    pub fn with_image_urls(mut self, image_urls: Vec<String>) -> Self {
        self.image_urls = image_urls;
        self
    }

    pub fn with_failed(mut self, failed: bool) -> Self {
        self.failed = failed;
        self
    }

    /// Extracts the common tool-input shapes emitted by every provider. This
    /// runs while handling an event (and once for legacy persisted rows), never
    /// from a transcript row builder.
    pub fn refresh_activity_metadata(&mut self) {
        if self.kind != ActivityKind::FileChange {
            self.file_changes.clear();
        }

        let source = self
            .arguments
            .as_deref()
            .map(str::trim)
            .filter(|source| !source.is_empty());
        if let Some(source) = source {
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(source) {
                self.refresh_activity_metadata_from_value(&value);
            } else if self.kind == ActivityKind::FileChange {
                let extracted = parse_patch_file_changes(source);
                if !extracted.is_empty() {
                    self.file_changes = extracted;
                }
            }
        }
        if self.kind == ActivityKind::Command {
            self.arguments = self
                .arguments
                .take()
                .and_then(normalize_command_activity_command);
            if let Some(command) = self.arguments.as_deref() {
                self.display_target = Some(compact_activity_target(command));
            }
            self.reclassify_patch_command();
        }
        if self.display_target.is_none() {
            self.display_target = fallback_activity_display_target(self.kind, &self.title);
        }
        self.refresh_command_output();
    }

    /// Refile a shell command that only exists to apply a patch as the file
    /// change it really is. Runs once the command text has been unwrapped from
    /// whatever the provider wrapped it in, so the patch can be read out of it.
    fn reclassify_patch_command(&mut self) {
        let Some(changes) = self
            .arguments
            .as_deref()
            .and_then(apply_patch_command_body)
            .map(parse_patch_file_changes)
            .filter(|changes| !changes.is_empty())
        else {
            return;
        };
        self.kind = ActivityKind::FileChange;
        self.file_changes = changes;
        self.display_target = None;
        self.display_description = None;
    }

    fn refresh_activity_metadata_from_value(&mut self, source: &serde_json::Value) {
        if self.kind == ActivityKind::FileChange {
            let mut extracted = Vec::new();
            extract_file_changes_from_value(source, &mut extracted, 0);
            if !extracted.is_empty() {
                self.file_changes = extracted;
            }
        }
        if let Some(target) = extract_activity_display_target(self.kind, source) {
            self.display_target = Some(target);
        }
        if self.kind == ActivityKind::Command
            && let Some(description) = find_activity_string(source, &["description"], 0)
        {
            self.display_description = Some(compact_activity_target(&description));
        }
    }

    /// Unwrap a tool-result envelope so the run or edit shows what the tool
    /// said rather than the provider's transport JSON around it. Text that is
    /// not a recognized envelope is returned untouched.
    fn refresh_command_output(&mut self) {
        if matches!(self.kind, ActivityKind::Command | ActivityKind::FileChange) {
            self.output = self
                .output
                .take()
                .and_then(normalize_command_activity_output);
        }
    }
}

fn normalize_command_activity_command(source: String) -> Option<String> {
    let source = source.trim();
    if source.is_empty() {
        return None;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(source) else {
        return Some(source.to_owned());
    };
    match &value {
        serde_json::Value::String(command) => non_empty_activity_text(command),
        serde_json::Value::Array(parts) if parts.iter().all(|part| part.as_str().is_some()) => {
            non_empty_activity_text(
                &parts
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
        serde_json::Value::Object(_) => {
            find_activity_string(&value, &["command", "cmd", "script"], 0)
                .and_then(|command| non_empty_activity_text(&command))
        }
        _ => Some(source.to_owned()),
    }
}

fn normalize_command_activity_output(output: String) -> Option<String> {
    let output = output.trim();
    if output.is_empty() {
        return None;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(output) else {
        return Some(output.to_owned());
    };
    if !is_command_output_envelope(&value) {
        return Some(output.to_owned());
    }
    command_output_envelope_text(&value, 0)
}

fn non_empty_activity_text(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn is_command_output_envelope(value: &serde_json::Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if object.contains_key("aggregatedOutput")
        || object.contains_key("structuredContent")
        || object.contains_key("stdout")
        || object.contains_key("stderr")
        || object.contains_key("toolCallId")
        || object.contains_key("tool_call_id")
    {
        return true;
    }
    let output_field = object.contains_key("content")
        || object.contains_key("result")
        || object.contains_key("output");
    if output_field && (object.contains_key("isError") || object.contains_key("is_error")) {
        return true;
    }
    let item_type = object
        .get("type")
        .and_then(serde_json::Value::as_str)
        .map(|value| {
            value
                .chars()
                .filter(|character| character.is_ascii_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        });
    if item_type.as_deref().is_some_and(|item_type| {
        matches!(
            item_type,
            "toolresult" | "tooloutput" | "commandresult" | "commandoutput" | "result" | "text"
        )
    }) {
        return true;
    }
    object
        .get("content")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|items| {
            !items.is_empty()
                && items.iter().all(|item| {
                    item.as_object().is_some_and(|item| {
                        item.get("type")
                            .and_then(serde_json::Value::as_str)
                            .is_some()
                    })
                })
        })
}

fn command_output_envelope_text(value: &serde_json::Value, depth: usize) -> Option<String> {
    if depth > 6 {
        return None;
    }
    match value {
        serde_json::Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                return None;
            }
            if let Ok(nested) = serde_json::from_str::<serde_json::Value>(text)
                && is_command_output_envelope(&nested)
            {
                return command_output_envelope_text(&nested, depth + 1);
            }
            Some(text.to_owned())
        }
        serde_json::Value::Array(items) => {
            let text = items
                .iter()
                .filter(|item| !is_command_output_image(item))
                .filter_map(|item| command_output_content_text(item, depth + 1))
                .collect::<Vec<_>>()
                .join("\n\n");
            non_empty_activity_text(&text)
        }
        serde_json::Value::Object(object) => {
            if object.get("type").and_then(serde_json::Value::as_str) == Some("text") {
                return object
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .and_then(non_empty_activity_text);
            }
            if let Some(structured) = object
                .get("structuredContent")
                .filter(|value| !value.is_null())
            {
                return serde_json::to_string_pretty(structured)
                    .ok()
                    .and_then(|text| non_empty_activity_text(&text));
            }
            if let Some(output) = object
                .get("aggregatedOutput")
                .and_then(serde_json::Value::as_str)
                .and_then(non_empty_activity_text)
            {
                return Some(output);
            }
            let streams = ["stdout", "stderr"]
                .into_iter()
                .filter_map(|key| {
                    object
                        .get(key)
                        .and_then(serde_json::Value::as_str)
                        .and_then(non_empty_activity_text)
                })
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(streams) = non_empty_activity_text(&streams) {
                return Some(streams);
            }
            ["content", "result", "output", "message", "text"]
                .into_iter()
                .find_map(|key| {
                    object
                        .get(key)
                        .filter(|value| !value.is_null())
                        .and_then(|value| command_output_content_text(value, depth + 1))
                })
        }
        serde_json::Value::Null => None,
        value => non_empty_activity_text(&value.to_string()),
    }
}

fn command_output_content_text(value: &serde_json::Value, depth: usize) -> Option<String> {
    if is_command_output_envelope(value) || value.is_array() || value.is_string() {
        return command_output_envelope_text(value, depth);
    }
    if is_command_output_image(value) {
        return None;
    }
    serde_json::to_string_pretty(value)
        .ok()
        .and_then(|text| non_empty_activity_text(&text))
}

fn is_command_output_image(value: &serde_json::Value) -> bool {
    let item_type = value.get("type").and_then(serde_json::Value::as_str);
    let mime = value
        .get("mime")
        .or_else(|| value.get("mimeType"))
        .or_else(|| value.get("mime_type"))
        .and_then(serde_json::Value::as_str);
    matches!(item_type, Some("image" | "inputImage"))
        || (item_type == Some("file") && mime.is_some_and(|mime| mime.starts_with("image/")))
}

fn fallback_activity_display_target(kind: ActivityKind, title: &str) -> Option<String> {
    let title = title.trim();
    if title.is_empty() || is_generic_activity_title(kind, title) {
        return None;
    }
    (matches!(kind, ActivityKind::FileRead | ActivityKind::FileList)
        && (title.contains('/') || title.contains('\\') || Path::new(title).extension().is_some()))
    .then(|| compact_activity_target(title))
}

pub fn is_generic_activity_title(kind: ActivityKind, title: &str) -> bool {
    // Classification falling back to `Tool` only means the name is not one of
    // the semantic kinds above. It does not make the provider-supplied tool
    // name generic: otherwise every unknown tool (for example
    // `AskUserQuestion`) loses its identity in the transcript.
    if kind != ActivityKind::Tool && ActivityKind::from_tool_name(title) == kind {
        return true;
    }
    match kind {
        ActivityKind::Command => title == tr!("activity.run_command"),
        ActivityKind::FileChange => {
            title == tr!("activity.edit_file") || title == tr!("activity.write_file")
        }
        ActivityKind::FileRead => title == tr!("activity.read_file"),
        ActivityKind::FileSearch => {
            title == tr!("activity.search_files") || title == tr!("activity.find_files")
        }
        ActivityKind::FileList => title == tr!("activity.list_files"),
        ActivityKind::Plan => title == tr!("activity.plan_updated"),
        ActivityKind::Tool => title.eq_ignore_ascii_case("tool") || title == tr!("activity.tool"),
        _ => false,
    }
}

fn extract_activity_display_target(
    kind: ActivityKind,
    source: &serde_json::Value,
) -> Option<String> {
    let keys: &[&str] = match kind {
        ActivityKind::Command => &["command", "cmd"],
        ActivityKind::FileRead => &[
            "filePath",
            "file_path",
            "path",
            "targetFile",
            "target_file",
            "notebookPath",
            "notebook_path",
        ],
        ActivityKind::FileSearch => &["pattern", "query", "regex", "glob"],
        ActivityKind::FileList => &["path", "directory", "dir", "root"],
        ActivityKind::Search => &["query", "queries"],
        ActivityKind::Tool => &["title"],
        _ => return None,
    };
    find_activity_string(source, keys, 0).map(|value| compact_activity_target(&value))
}

fn find_activity_string(value: &serde_json::Value, keys: &[&str], depth: usize) -> Option<String> {
    if depth > 4 {
        return None;
    }
    match value {
        serde_json::Value::String(value) => serde_json::from_str::<serde_json::Value>(value)
            .ok()
            .and_then(|nested| find_activity_string(&nested, keys, depth + 1))
            .or_else(|| {
                let value = value.trim();
                (!value.is_empty()).then(|| value.to_owned())
            }),
        serde_json::Value::Array(values) => values
            .iter()
            .find_map(|value| find_activity_string(value, keys, depth + 1)),
        serde_json::Value::Object(object) => {
            for key in keys {
                let Some(value) = object.get(*key) else {
                    continue;
                };
                if let Some(value) = value.as_str().filter(|value| !value.trim().is_empty()) {
                    return Some(value.to_owned());
                }
                if let Some(value) = value.as_array().and_then(|values| {
                    values
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .find(|value| !value.trim().is_empty())
                }) {
                    return Some(value.to_owned());
                }
            }
            for key in [
                "action",
                "arguments",
                "args",
                "input",
                "params",
                "rawInput",
                "raw_input",
                "toolInput",
                "tool_input",
            ] {
                if let Some(value) = object.get(key)
                    && let Some(found) = find_activity_string(value, keys, depth + 1)
                {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn compact_activity_target(value: &str) -> String {
    const MAX_CHARS: usize = 240;
    let compact = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= MAX_CHARS {
        return compact;
    }
    compact
        .chars()
        .take(MAX_CHARS - 1)
        .chain(std::iter::once('…'))
        .collect()
}

fn extract_file_changes_from_value(
    value: &serde_json::Value,
    changes: &mut Vec<ActivityFileChange>,
    depth: usize,
) {
    if depth > 4 {
        return;
    }
    match value {
        serde_json::Value::String(text) => {
            if let Ok(nested) = serde_json::from_str::<serde_json::Value>(text) {
                extract_file_changes_from_value(&nested, changes, depth + 1);
            } else {
                extend_file_changes(changes, parse_patch_file_changes(text));
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                if let Some(change) = structured_file_change(item, None) {
                    merge_file_change(changes, change);
                } else {
                    extract_file_changes_from_value(item, changes, depth + 1);
                }
            }
        }
        serde_json::Value::Object(object) => {
            for key in ["changes", "fileChanges", "file_changes"] {
                let Some(collection) = object.get(key) else {
                    continue;
                };
                match collection {
                    serde_json::Value::Array(items) => {
                        for item in items {
                            if let Some(change) = structured_file_change(item, None) {
                                merge_file_change(changes, change);
                            } else {
                                extract_file_changes_from_value(item, changes, depth + 1);
                            }
                        }
                    }
                    serde_json::Value::Object(items) => {
                        for (path, item) in items {
                            if let Some(change) = structured_file_change(item, Some(path)) {
                                merge_file_change(changes, change);
                            }
                        }
                    }
                    _ => {}
                }
            }

            for key in ["patch", "patchText", "patch_text"] {
                if let Some(patch) = object.get(key).and_then(serde_json::Value::as_str) {
                    extend_file_changes(changes, parse_patch_file_changes(patch));
                }
            }

            let structured = structured_file_change(value, None);
            if structured.is_none() {
                for key in ["diff", "unifiedDiff", "unified_diff"] {
                    if let Some(patch) = object.get(key).and_then(serde_json::Value::as_str) {
                        extend_file_changes(changes, parse_patch_file_changes(patch));
                    }
                }
            }
            if let Some(change) = structured {
                merge_file_change(changes, change);
            }

            for key in [
                "arguments",
                "args",
                "input",
                "rawInput",
                "raw_input",
                "toolInput",
                "tool_input",
            ] {
                if let Some(nested) = object.get(key) {
                    extract_file_changes_from_value(nested, changes, depth + 1);
                }
            }
        }
        _ => {}
    }
}

fn structured_file_change(
    value: &serde_json::Value,
    fallback_path: Option<&str>,
) -> Option<ActivityFileChange> {
    let object = value.as_object()?;
    let path = [
        "path",
        "filePath",
        "file_path",
        "filename",
        "fileName",
        "targetFile",
        "target_file",
        "notebookPath",
        "notebook_path",
    ]
    .into_iter()
    .find_map(|key| object.get(key).and_then(serde_json::Value::as_str))
    .or(fallback_path)?
    .trim();
    if path.is_empty() {
        return None;
    }

    let change_type = object
        .get("kind")
        .and_then(|kind| {
            kind.as_str()
                .or_else(|| kind.get("type").and_then(serde_json::Value::as_str))
        })
        .or_else(|| object.get("type").and_then(serde_json::Value::as_str));
    let status = match change_type {
        Some("add" | "create" | "added" | "write") => Some(ActivityFileChangeStatus::Added),
        Some("delete" | "deleted" | "remove") => Some(ActivityFileChangeStatus::Deleted),
        Some("update" | "edit" | "modify" | "modified") => Some(ActivityFileChangeStatus::Modified),
        _ => None,
    };

    let patch = ["diff", "unifiedDiff", "unified_diff"]
        .into_iter()
        .find_map(|key| object.get(key).and_then(serde_json::Value::as_str));
    let old = [
        "oldString",
        "old_string",
        "oldStr",
        "old_str",
        "oldText",
        "old_text",
        "oldContent",
        "old_content",
        "oldSource",
        "old_source",
    ]
    .into_iter()
    .find_map(|key| object.get(key).and_then(serde_json::Value::as_str));
    let new = [
        "newString",
        "new_string",
        "newStr",
        "new_str",
        "newText",
        "new_text",
        "newContent",
        "new_content",
        "newSource",
        "new_source",
    ]
    .into_iter()
    .find_map(|key| object.get(key).and_then(serde_json::Value::as_str));
    // A provider that reports an add or a delete puts the whole file where an
    // update would carry a patch, so read that key as content rather than as
    // hunks. Codex's `fileChange` item is the case in the field.
    let whole_file = matches!(
        status,
        Some(ActivityFileChangeStatus::Added | ActivityFileChangeStatus::Deleted)
    )
    .then(|| {
        object
            .get("content")
            .and_then(serde_json::Value::as_str)
            .or(patch)
    })
    .flatten();

    let body = if let Some(hunks) = object
        .get("structuredPatch")
        .or_else(|| object.get("structured_patch"))
        .and_then(serde_json::Value::as_array)
        .filter(|hunks| !hunks.is_empty())
    {
        // The one shape that reports where in the file the change landed.
        // Prefer it over the before/after text beside it, which does not.
        structured_patch_diff(hunks)
    } else if let Some(content) = whole_file {
        whole_file_diff(content, status == Some(ActivityFileChangeStatus::Added))
    } else if let Some(patch) = patch {
        normalize_unified_diff(patch)
    } else if let (Some(old), Some(new)) = (old, new) {
        replacement_diff(old, new)
    } else if let Some(edits) = object.get("edits").and_then(serde_json::Value::as_array) {
        edits_diff(edits)
    } else if let Some(content) = object.get("content").and_then(serde_json::Value::as_str) {
        // A write tool that only names a file and its new contents. Nothing
        // says whether the file already existed, so present it as added.
        whole_file_diff(content, true)
    } else {
        DiffBody::EMPTY
    };

    let (additions, deletions) = match &body.text {
        Some(_) => (Some(body.additions), Some(body.deletions)),
        None => (None, None),
    };
    Some(ActivityFileChange {
        path: path.to_owned(),
        additions,
        deletions,
        status,
        diff: body.text,
    })
}

/// Hunks a provider already positioned in the file, as Claude's edit tools
/// report them alongside their result. Each carries its own start lines, so
/// the rendered diff numbers both sides the way Git would.
fn structured_patch_diff(hunks: &[serde_json::Value]) -> DiffBody {
    let mut text = String::new();
    let mut additions = 0;
    let mut deletions = 0;
    let mut rendered = 0;
    for hunk in hunks {
        let Some(lines) = hunk.get("lines").and_then(serde_json::Value::as_array) else {
            continue;
        };
        let start = |keys: [&str; 2]| {
            keys.into_iter()
                .find_map(|key| hunk.get(key).and_then(serde_json::Value::as_u64))
                .unwrap_or(1)
        };
        let count = |keys: [&str; 2], fallback: usize| {
            keys.into_iter()
                .find_map(|key| hunk.get(key).and_then(serde_json::Value::as_u64))
                .unwrap_or(fallback as u64)
        };
        if rendered < MAX_ACTIVITY_DIFF_LINES {
            text.push_str(&format!(
                "@@ -{},{} +{},{} @@\n",
                start(["oldStart", "old_start"]),
                count(["oldLines", "old_lines"], lines.len()),
                start(["newStart", "new_start"]),
                count(["newLines", "new_lines"], lines.len()),
            ));
        }
        for line in lines.iter().filter_map(serde_json::Value::as_str) {
            match line.as_bytes().first() {
                Some(b'+') => additions += 1,
                Some(b'-') => deletions += 1,
                _ => {}
            }
            if rendered >= MAX_ACTIVITY_DIFF_LINES {
                continue;
            }
            rendered += 1;
            text.push_str(line);
            text.push('\n');
        }
    }
    DiffBody {
        text: (!text.is_empty()).then_some(text),
        additions,
        deletions,
    }
}

/// One diff over a tool's list of independent replacements, in the order the
/// provider listed them. Each becomes its own hunk.
fn edits_diff(edits: &[serde_json::Value]) -> DiffBody {
    let mut text = String::new();
    let mut additions = 0;
    let mut deletions = 0;
    let mut rendered = 0;
    for edit in edits {
        let Some(edit) = edit.as_object() else {
            continue;
        };
        let old = [
            "oldString",
            "old_string",
            "oldStr",
            "old_str",
            "oldText",
            "old_text",
        ]
        .into_iter()
        .find_map(|key| edit.get(key).and_then(serde_json::Value::as_str));
        let new = [
            "newString",
            "new_string",
            "newStr",
            "new_str",
            "newText",
            "new_text",
        ]
        .into_iter()
        .find_map(|key| edit.get(key).and_then(serde_json::Value::as_str));
        let Some((old, new)) = old.zip(new) else {
            continue;
        };
        let body = replacement_diff(old, new);
        additions += body.additions;
        deletions += body.deletions;
        if let Some(body) = body.text
            && rendered < MAX_ACTIVITY_DIFF_LINES
        {
            rendered += body.lines().count();
            text.push_str(&body);
        }
    }
    DiffBody {
        text: (!text.is_empty()).then_some(text),
        additions,
        deletions,
    }
}

#[derive(Default)]
struct PendingChange {
    path: String,
    additions: u64,
    deletions: u64,
    count_lines: bool,
    status: Option<ActivityFileChangeStatus>,
    body: String,
    rendered: usize,
}

impl PendingChange {
    fn from_destination(line: &str) -> Option<Self> {
        unified_destination(line).map(|path| Self {
            path,
            ..Self::default()
        })
    }

    fn from_header(line: &str) -> Option<Self> {
        for (prefix, status) in [
            ("*** Update File: ", ActivityFileChangeStatus::Modified),
            ("*** Add File: ", ActivityFileChangeStatus::Added),
            ("*** Delete File: ", ActivityFileChangeStatus::Deleted),
        ] {
            if let Some(path) = line.strip_prefix(prefix) {
                return Some(Self {
                    path: path.trim().to_owned(),
                    count_lines: true,
                    status: Some(status),
                    ..Self::default()
                });
            }
        }
        let paths = line.strip_prefix("diff --git ")?;
        let path = paths
            .split_whitespace()
            .next_back()
            .map(clean_diff_path)
            .unwrap_or_default();
        Some(Self {
            path,
            ..Self::default()
        })
    }

    fn read_line(&mut self, line: &str) {
        if let Some(path) = line.strip_prefix("*** Move to: ") {
            self.path = path.trim().to_owned();
            return;
        }
        if line.starts_with("@@") {
            self.count_lines = true;
            self.keep(line);
            return;
        }
        if !self.count_lines {
            if line.starts_with("new file mode ") {
                self.status = Some(ActivityFileChangeStatus::Added);
            } else if line.starts_with("deleted file mode ") {
                self.status = Some(ActivityFileChangeStatus::Deleted);
            } else if let Some(path) = unified_destination(line) {
                self.path = path;
            }
            return;
        }
        if line.starts_with('+') {
            self.additions += 1;
        } else if line.starts_with('-') {
            self.deletions += 1;
        } else if !line.starts_with(' ') && !line.is_empty() && !line.starts_with('\\') {
            // Codex's dialect ends a file section with the next `*** ` marker
            // and nothing else; anything unmarked here is not diff content.
            return;
        }
        self.keep(line);
    }

    /// Keep the hunk in the body being assembled for this file. Counting
    /// continues past the render cap so the badge stays truthful.
    fn keep(&mut self, line: &str) {
        if self.rendered >= MAX_ACTIVITY_DIFF_LINES {
            return;
        }
        self.rendered += 1;
        self.body.push_str(line);
        self.body.push('\n');
    }

    fn finish(self) -> Option<ActivityFileChange> {
        if self.path.is_empty() || self.path == "/dev/null" {
            return None;
        }
        Some(ActivityFileChange {
            path: self.path,
            additions: Some(self.additions),
            deletions: Some(self.deletions),
            status: self.status,
            diff: (!self.body.is_empty()).then_some(self.body),
        })
    }
}

fn unified_destination(line: &str) -> Option<String> {
    let path = clean_diff_path(line.strip_prefix("+++ ")?);
    (path != "/dev/null").then_some(path)
}

fn parse_patch_file_changes(patch: &str) -> Vec<ActivityFileChange> {
    let mut changes = Vec::new();
    let mut pending: Option<PendingChange> = None;
    for line in patch.lines() {
        if let Some(next) = PendingChange::from_header(line) {
            if let Some(change) = pending.replace(next).and_then(PendingChange::finish) {
                merge_file_change(&mut changes, change);
            }
        } else if let Some(current) = pending.as_mut() {
            current.read_line(line);
        } else {
            pending = PendingChange::from_destination(line);
        }
    }
    if let Some(change) = pending.and_then(PendingChange::finish) {
        merge_file_change(&mut changes, change);
    }
    changes
}

/// The `*** Begin Patch` body of an `apply_patch` run through a shell tool.
///
/// Codex's models edit files by invoking `apply_patch` from the shell rather
/// than through a dedicated tool, and Codex's own TUI recognizes that and
/// presents it as a file change. Doing the same here keeps a real edit from
/// being filed under "ran a command" — and covers any other provider whose
/// model reaches for the same trick.
fn apply_patch_command_body(command: &str) -> Option<&str> {
    const BEGIN: &str = "*** Begin Patch";
    const END: &str = "*** End Patch";

    if !command.contains("apply_patch") {
        return None;
    }
    let start = command.find(BEGIN)?;
    let end = command[start..]
        .find(END)
        .map_or(command.len(), |offset| start + offset + END.len());
    Some(&command[start..end])
}

fn clean_diff_path(path: &str) -> String {
    path.trim()
        .trim_matches('"')
        .strip_prefix("a/")
        .or_else(|| path.trim().trim_matches('"').strip_prefix("b/"))
        .unwrap_or_else(|| path.trim().trim_matches('"'))
        .to_owned()
}

/// Unchanged lines kept around each changed region when a diff is synthesized
/// from a provider's before/after text.
const ACTIVITY_DIFF_CONTEXT_LINES: usize = 3;
/// Ceiling on one stored diff body. Tool arguments are already capped upstream,
/// so this only bounds what synthesis adds — a whole-file write is the case
/// that would otherwise copy an entire source file into the transcript twice.
const MAX_ACTIVITY_DIFF_LINES: usize = 1_000;

/// A synthesized or normalized diff plus the counts taken from the same pass,
/// so the `+N -N` badge can never disagree with the body under it.
struct DiffBody {
    text: Option<String>,
    additions: u64,
    deletions: u64,
}

impl DiffBody {
    const EMPTY: Self = Self {
        text: None,
        additions: 0,
        deletions: 0,
    };
}

/// Diff between the before and after text of a string-replacement edit.
///
/// The fragments carry no position, so hunks open with a bare `@@` rather than
/// invented line numbers. Counts come from the same walk as the body.
fn replacement_diff(old: &str, new: &str) -> DiffBody {
    // Compare over already-split lines: `from_lines` keeps each line's
    // terminator, so a final line without one would never match the same text
    // elsewhere in the file.
    let old = old.lines().collect::<Vec<_>>();
    let new = new.lines().collect::<Vec<_>>();
    let diff = similar::TextDiff::from_slices(&old, &new);
    let mut text = String::new();
    let mut additions = 0;
    let mut deletions = 0;
    let mut rendered = 0;
    for group in diff.grouped_ops(ACTIVITY_DIFF_CONTEXT_LINES) {
        if rendered < MAX_ACTIVITY_DIFF_LINES {
            text.push_str("@@\n");
        }
        for op in &group {
            for change in diff.iter_changes(op) {
                let marker = match change.tag() {
                    similar::ChangeTag::Equal => ' ',
                    similar::ChangeTag::Delete => {
                        deletions += 1;
                        '-'
                    }
                    similar::ChangeTag::Insert => {
                        additions += 1;
                        '+'
                    }
                };
                // Keep counting past the cap: the badge stays truthful even
                // when the body stops.
                if rendered >= MAX_ACTIVITY_DIFF_LINES {
                    continue;
                }
                rendered += 1;
                text.push(marker);
                text.push_str(change.value());
                text.push('\n');
            }
        }
    }
    DiffBody {
        text: (!text.is_empty()).then_some(text),
        additions,
        deletions,
    }
}

/// Diff for a file the provider reported as whole new or whole removed content.
/// One side of the file is empty, so the hunk header carries real positions.
fn whole_file_diff(content: &str, added: bool) -> DiffBody {
    let total = logical_line_count(content);
    if total == 0 {
        return DiffBody::EMPTY;
    }
    let marker = if added { '+' } else { '-' };
    let mut text = if added {
        format!("@@ -0,0 +1,{total} @@\n")
    } else {
        format!("@@ -1,{total} +0,0 @@\n")
    };
    for line in content.lines().take(MAX_ACTIVITY_DIFF_LINES) {
        text.push(marker);
        text.push_str(line);
        text.push('\n');
    }
    DiffBody {
        text: Some(text),
        additions: if added { total } else { 0 },
        deletions: if added { 0 } else { total },
    }
}

/// Strip a provider patch down to hunks. Git file headers only appear before
/// the first hunk, so dropping them by prefix stops there — past it, a line
/// such as `--- x` is a deletion of `-- x`, not a header.
fn normalize_unified_diff(diff: &str) -> DiffBody {
    let mut text = String::with_capacity(diff.len());
    let mut additions = 0;
    let mut deletions = 0;
    let mut rendered = 0;
    // A patch with no hunk header at all is a bare body; open a positionless
    // hunk for it rather than discarding every line looking for a header.
    let mut in_hunk = !diff.lines().any(|line| line.starts_with("@@"));
    if in_hunk {
        text.push_str("@@\n");
    }
    for line in diff.lines() {
        if !in_hunk {
            if !line.starts_with("@@") {
                continue;
            }
            in_hunk = true;
        } else if line.starts_with('+') {
            additions += 1;
        } else if line.starts_with('-') {
            deletions += 1;
        }
        if rendered >= MAX_ACTIVITY_DIFF_LINES {
            continue;
        }
        rendered += 1;
        text.push_str(line);
        text.push('\n');
    }
    DiffBody {
        text: (!text.is_empty()).then_some(text),
        additions,
        deletions,
    }
}

fn logical_line_count(text: &str) -> u64 {
    if text.is_empty() {
        0
    } else {
        text.lines().count() as u64
    }
}

fn extend_file_changes(
    changes: &mut Vec<ActivityFileChange>,
    extracted: impl IntoIterator<Item = ActivityFileChange>,
) {
    for change in extracted {
        merge_file_change(changes, change);
    }
}

fn merge_file_change(changes: &mut Vec<ActivityFileChange>, change: ActivityFileChange) {
    let Some(existing) = changes.iter_mut().find(|item| item.path == change.path) else {
        changes.push(change);
        return;
    };
    match (existing.additions, change.additions) {
        (Some(existing_count), Some(change_count)) => {
            existing.additions = Some(existing_count + change_count);
        }
        (None, Some(change_count)) => existing.additions = Some(change_count),
        _ => {}
    }
    match (existing.deletions, change.deletions) {
        (Some(existing_count), Some(change_count)) => {
            existing.deletions = Some(existing_count + change_count);
        }
        (None, Some(change_count)) => existing.deletions = Some(change_count),
        _ => {}
    }
    existing.status = existing.status.or(change.status);
    match (existing.diff.as_mut(), change.diff) {
        (Some(existing_diff), Some(diff)) => existing_diff.push_str(&diff),
        (None, diff @ Some(_)) => existing.diff = diff,
        _ => {}
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReasoningBlock {
    pub content: String,
    pub started_at_ms: u64,
    pub finished_at_ms: u64,
}
