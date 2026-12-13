//! Worktrees belong to the original project checkout, even when the selected
//! chat runs in a linked checkout. The picker and review share one snapshot.
use super::*;
use crate::query::FetchToken;
use michelle_protocol::git::WorktreeEntry;

type ProjectKey = (Uuid, PathBuf);

#[derive(Default)]
pub(super) struct WorktreeSnapshot {
    pub(super) entries: Vec<WorktreeEntry>,
    pub(super) occupied_names: HashSet<String>,
    pub(super) failed: bool,
    by_branch: HashMap<String, usize>,
}

impl WorktreeSnapshot {
    fn new(entries: Vec<WorktreeEntry>, occupied_names: HashSet<String>) -> Self {
        let by_branch = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.branch.clone(), index))
            .collect();
        Self {
            entries,
            occupied_names,
            by_branch,
            failed: false,
        }
    }

    pub(super) fn path_for_branch(&self, branch: &str) -> Option<&Path> {
        self.by_branch
            .get(branch)
            .map(|&index| self.entries[index].path.as_path())
    }
}

pub(super) struct ProjectWorktrees {
    cache: QueryCache<ProjectKey, WorktreeSnapshot>,
    active: Option<ProjectKey>,
    prefetched: Option<ProjectKey>,
    pub(super) visible: Arc<WorktreeSnapshot>,
}

impl ProjectWorktrees {
    pub(super) fn new() -> Self {
        Self {
            cache: QueryCache::new(MAX_CACHED_WORKSPACES),
            active: None,
            prefetched: None,
            visible: Arc::default(),
        }
    }

    // The sidebar may show another project's threads while the composer
    // and review still belong to the current chat.
    fn prefetch(&mut self, key: &ProjectKey) -> Option<FetchToken<ProjectKey>> {
        let Query::Missing(token) = self.cache.read(key) else {
            return None;
        };
        self.prefetched = Some(key.clone());
        Some(token)
    }

    fn request(
        &mut self,
        key: Option<&ProjectKey>,
        refresh: bool,
    ) -> Option<FetchToken<ProjectKey>> {
        let changed = self.active.as_ref() != key;
        if changed {
            self.active = key.cloned();
            // Serve a previous visit immediately while bringing it up to date.
            let cached = key.and_then(|key| self.cache.peek(key));
            let prefetched = self.prefetched.take();
            if let Some(key) = key
                && prefetched.as_ref() != Some(key)
                && cached.is_some()
            {
                self.cache.invalidate(key);
            }
            self.visible = cached.unwrap_or_default();
        }
        let key = key?;
        if refresh && !changed {
            self.cache.invalidate(key);
        }
        match self.cache.read(key) {
            Query::Missing(token) => Some(token),
            Query::Pending | Query::Ready(_) => None,
        }
    }

    fn finish(
        &mut self,
        key: &ProjectKey,
        token: FetchToken<ProjectKey>,
        snapshot: WorktreeSnapshot,
    ) -> bool {
        let failed = snapshot.failed;
        if !self.cache.fulfill(token, snapshot) {
            return false;
        }
        let active = self.active.as_ref() == Some(key);
        if active && (!failed || self.visible.entries.is_empty()) {
            self.visible = self.cache.peek(key).unwrap_or_default();
        }
        // Keep a usable list through a transient failure and retry on next open.
        if failed {
            self.cache.invalidate(key);
        }
        active
    }
}

impl Michelle {
    pub(super) fn prefetch_sidebar_worktrees(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(project) = self.state.projects.iter().find(|project| project.id == id) else {
            return;
        };
        let key = (id, project.path.clone());
        if let Some(token) = self.project_worktrees.prefetch(&key) {
            self.fetch_project_worktrees(key, token, cx);
        }
    }

    pub(super) fn load_project_worktrees(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let key = self
            .selected_project()
            .filter(|project| !project.is_projectless())
            .map(|project| (project.id, project.path.clone()));
        let Some(token) = self.project_worktrees.request(key.as_ref(), refresh) else {
            return;
        };
        if let Some(key) = key {
            self.fetch_project_worktrees(key, token, cx);
        }
    }

    fn fetch_project_worktrees(
        &self,
        key: ProjectKey,
        token: FetchToken<ProjectKey>,
        cx: &mut Context<Self>,
    ) {
        let (project_id, project_path) = key.clone();
        let client = michelle_client::WorkspaceClient::new(self.daemon.client());
        cx.spawn(async move |owner, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move {
                    match client.request(michelle_client::WorkspaceOperation::ListWorktrees {
                        project_path,
                        project_id: Some(project_id),
                    }) {
                        Ok(michelle_client::WorkspaceResult::Worktrees {
                            entries,
                            occupied_names,
                        }) => WorktreeSnapshot::new(entries, occupied_names),
                        _ => WorktreeSnapshot {
                            failed: true,
                            ..Default::default()
                        },
                    }
                })
                .await;
            let _ = owner.update(cx, |this, cx| {
                if this.project_worktrees.finish(&key, token, snapshot) {
                    this.refresh_open_worktree_picker(cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(name: &str) -> WorktreeSnapshot {
        WorktreeSnapshot::new(
            vec![WorktreeEntry {
                branch: format!("michelle/{name}"),
                path: PathBuf::from("/worktrees").join(name),
            }],
            HashSet::from([name.to_owned()]),
        )
    }

    #[test]
    fn opening_the_picker_reuses_the_prefetch_and_its_branch_index() {
        let mut model = ProjectWorktrees::new();
        let key = (Uuid::new_v4(), PathBuf::from("/repo"));
        let first = model.request(Some(&key), false).unwrap();
        assert!(model.request(Some(&key), false).is_none());
        assert!(model.finish(&key, first, snapshot("login")));
        assert!(model.request(Some(&key), false).is_none());
        assert!(model.visible.occupied_names.contains("login"));
        assert_eq!(
            model.visible.path_for_branch("michelle/login"),
            Some(Path::new("/worktrees/login"))
        );
        assert!(model.visible.path_for_branch("main").is_none());
    }

    #[test]
    fn browsing_another_project_warms_it_without_switching_the_composer() {
        let mut model = ProjectWorktrees::new();
        let a = (Uuid::new_v4(), PathBuf::from("/a"));
        let b = (Uuid::new_v4(), PathBuf::from("/b"));
        let active = model.request(Some(&a), false).unwrap();
        model.finish(&a, active, snapshot("current"));
        let token = model.prefetch(&b).unwrap();
        assert!(model.prefetch(&b).is_none());
        assert!(!model.finish(&b, token, snapshot("next")));
        assert!(model.visible.occupied_names.contains("current"));
        assert!(model.request(Some(&b), false).is_none());
        assert!(model.visible.occupied_names.contains("next"));
    }

    #[test]
    fn slow_results_stay_with_their_project_and_refresh_keeps_the_previous_list() {
        let mut model = ProjectWorktrees::new();
        let a = (Uuid::new_v4(), PathBuf::from("/a"));
        let b = (Uuid::new_v4(), PathBuf::from("/b"));
        let first = model.request(Some(&a), false).unwrap();
        let second = model.request(Some(&b), false).unwrap();
        assert!(model.finish(&b, second, snapshot("second")));
        assert!(!model.finish(&a, first, snapshot("first")));
        assert!(model.visible.occupied_names.contains("second"));
        let old = model.request(Some(&a), false).unwrap();
        assert!(model.visible.occupied_names.contains("first"));
        let new = model.request(Some(&a), true).unwrap();
        assert!(!model.finish(&a, old, snapshot("stale")));
        assert!(model.finish(&a, new, snapshot("latest")));
        assert!(model.visible.occupied_names.contains("latest"));
        assert!(model.request(None, false).is_none());
        assert!(model.visible.entries.is_empty());
    }

    #[test]
    fn failed_refresh_keeps_usable_worktrees_and_allows_retry() {
        let mut model = ProjectWorktrees::new();
        let key = (Uuid::new_v4(), PathBuf::from("/repo"));
        let first = model.request(Some(&key), false).unwrap();
        model.finish(&key, first, snapshot("login"));
        let refresh = model.request(Some(&key), true).unwrap();
        model.finish(
            &key,
            refresh,
            WorktreeSnapshot {
                failed: true,
                ..Default::default()
            },
        );
        assert!(!model.visible.failed);
        assert!(model.visible.occupied_names.contains("login"));
        assert!(model.request(Some(&key), false).is_some());
    }
}
