use std::collections::{HashMap, HashSet};

pub(super) enum PermissionAction {
    Ignore,
    ReplyOnce,
    Prompt,
}

/// OpenCode's permission policy.
///
/// `Self::responses` translates every durable "always" choice into a
/// one-shot provider reply and keeps the rule in driver-local state. An
/// `always` reply would write into `/api/permission/saved`, a GLOBAL store
/// shared with the user's own terminal, so a Full Access Michelle task would
/// silently disarm prompts in every other workspace and in the user's TUI.
/// `always` is never put on the wire.
#[derive(Clone, Debug)]
pub(super) struct OpenCodePermissionRequest {
    pub(super) permission: String,
    pub(super) patterns: Vec<String>,
    pub(super) always: Vec<String>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct OpenCodePermissionRule {
    permission: String,
    pattern: String,
}

#[derive(Default)]
pub(super) struct OpenCodePermissionState {
    pending: HashMap<String, OpenCodePermissionRequest>,
    responding: HashSet<String>,
    approved: HashSet<OpenCodePermissionRule>,
}

impl OpenCodePermissionState {
    pub(super) fn is_approved(&self, request: &OpenCodePermissionRequest) -> bool {
        !request.patterns.is_empty()
            && request.patterns.iter().all(|pattern| {
                self.approved.iter().any(|rule| {
                    opencode_wildcard_matches(&request.permission, &rule.permission)
                        && opencode_wildcard_matches(pattern, &rule.pattern)
                })
            })
    }

    fn remember(&mut self, request: &OpenCodePermissionRequest) {
        // Mirror OpenCode's own `always` handling exactly: only provider-
        // supplied reusable patterns become rules. An empty list deliberately
        // resolves the current request without broadening future access.
        self.approved
            .extend(request.always.iter().map(|pattern| OpenCodePermissionRule {
                permission: request.permission.clone(),
                pattern: pattern.clone(),
            }));
    }
    pub(super) fn clear_active(&mut self) {
        self.pending.clear();
        self.responding.clear();
    }

    pub(super) fn acknowledge(&mut self, request_id: &str) {
        self.pending.remove(request_id);
        self.responding.remove(request_id);
    }

    pub(super) fn record(
        &mut self,
        request_id: &str,
        request: &OpenCodePermissionRequest,
        auto_reply: bool,
    ) -> PermissionAction {
        if self.pending.contains_key(request_id) || self.responding.contains(request_id) {
            PermissionAction::Ignore
        } else if auto_reply || self.is_approved(request) {
            self.responding.insert(request_id.to_owned());
            PermissionAction::ReplyOnce
        } else {
            self.pending.insert(request_id.to_owned(), request.clone());
            PermissionAction::Prompt
        }
    }

    /// The provider replies one answer to a permission card produces. The driver
    /// runs commands and events on one worker, so its permission state is
    /// thread-local and there is nothing to serialize against.
    pub(super) fn responses(&mut self, request_id: &str, option_id: &str) -> Vec<(String, String)> {
        let request = self.pending.remove(request_id);
        if option_id != "always" {
            self.responding.insert(request_id.to_owned());
            return vec![(request_id.to_owned(), option_id.to_owned())];
        }

        if let Some(request) = request.as_ref() {
            self.remember(request);
        }
        // OpenCode normally applies an `always` reply to other matching requests
        // already pending in the same session. Preserve that behavior locally,
        // but send every provider reply as one-shot so the shared server's cache
        // remains untouched.
        let additional = self
            .pending
            .iter()
            .filter(|(_, request)| self.is_approved(request))
            .map(|(request_id, _)| request_id.clone())
            .collect::<Vec<_>>();
        for request_id in &additional {
            self.pending.remove(request_id);
        }

        let responses = std::iter::once((request_id.to_owned(), "once".into()))
            .chain(
                additional
                    .into_iter()
                    .map(|request_id| (request_id, "once".into())),
            )
            .collect::<Vec<_>>();
        self.responding
            .extend(responses.iter().map(|(request_id, _)| request_id.clone()));
        responses
    }
}

fn opencode_wildcard_matches(input: &str, pattern: &str) -> bool {
    let input = input.replace('\\', "/");
    let pattern = pattern.replace('\\', "/");
    if pattern
        .strip_suffix(" *")
        .is_some_and(|prefix| input == prefix)
    {
        return true;
    }

    let input = input.chars().collect::<Vec<_>>();
    let mut previous = vec![false; input.len() + 1];
    previous[0] = true;
    for token in pattern.chars() {
        let mut current = vec![false; input.len() + 1];
        if token == '*' {
            current[0] = previous[0];
        }
        for index in 1..=input.len() {
            current[index] = match token {
                '*' => previous[index] || current[index - 1],
                '?' => previous[index - 1],
                literal => previous[index - 1] && literal == input[index - 1],
            };
        }
        previous = current;
    }
    previous[input.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_without_provider_rules_does_not_broaden_future_access() {
        let mut permissions = OpenCodePermissionState::default();
        permissions.pending.insert(
            "per_once".into(),
            OpenCodePermissionRequest {
                permission: "bash".into(),
                patterns: vec!["cargo test".into()],
                always: Vec::new(),
            },
        );

        assert_eq!(
            permissions.responses("per_once", "always"),
            [("per_once".into(), "once".into())]
        );
        assert!(permissions.approved.is_empty());
    }

    #[test]
    fn always_resolves_matching_requests_that_are_already_pending() {
        let mut permissions = OpenCodePermissionState::default();
        let request = |patterns: &[&str]| OpenCodePermissionRequest {
            permission: "bash".into(),
            patterns: patterns.iter().map(|pattern| (*pattern).into()).collect(),
            always: vec!["cargo *".into()],
        };
        permissions
            .pending
            .insert("per_first".into(), request(&["cargo test"]));
        permissions
            .pending
            .insert("per_matching".into(), request(&["cargo check"]));
        permissions
            .pending
            .insert("per_other".into(), request(&["git status"]));

        assert_eq!(
            permissions.responses("per_first", "always"),
            [
                ("per_first".into(), "once".into()),
                ("per_matching".into(), "once".into()),
            ]
        );
        assert!(!permissions.pending.contains_key("per_matching"));
        assert!(permissions.pending.contains_key("per_other"));
    }
}
