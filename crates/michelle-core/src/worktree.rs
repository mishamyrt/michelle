//! Daemon-owned isolated Git worktrees for tasks.
//!
//! Existing and newly created worktrees both expose the directory corresponding
//! to the project, even when the project is a subdirectory of its repository.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use anyhow::{Context as _, anyhow, bail};
use michelle_protocol::git::worktree_name;
use uuid::Uuid;

const DEFAULT_SLUG: &str = "new-worktree";

pub use michelle_protocol::git::{CreatedWorktree, WorktreeEntry};

/// List usable alternatives to the project's own checkout. Git emits NUL
/// fields and a second NUL between records, so spaces and newlines are literal.
pub fn list(
    project_path: &Path,
    project_id: Option<Uuid>,
) -> anyhow::Result<(Vec<WorktreeEntry>, HashSet<String>)> {
    let project = fs::canonicalize(project_path)?;
    let root = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(&project)
        .output()
        .context("failed to locate the project repository")?;
    if !root.status.success() {
        return Ok(Default::default());
    }
    let root = String::from_utf8(root.stdout)?;
    let repository = fs::canonicalize(root.strip_suffix('\n').unwrap_or(&root))?;
    let relative = project.strip_prefix(&repository)?;
    let output = std::process::Command::new("git")
        .args(["worktree", "list", "--porcelain", "-z"])
        .current_dir(&repository)
        .output()
        .context("failed to list Git worktrees")?;
    if !output.status.success() {
        bail!("{}", command_error(&output));
    }

    let mut entries = Vec::new();
    for record in String::from_utf8(output.stdout)?.split("\0\0") {
        let mut fields = record.split('\0');
        let Some(path) = fields
            .next()
            .and_then(|field| field.strip_prefix("worktree "))
        else {
            continue;
        };
        let mut branch = None;
        let mut head = None;
        let mut detached = false;
        let mut unavailable = false;
        for field in fields {
            if let Some(name) = field.strip_prefix("branch refs/heads/") {
                branch = Some(name.to_owned());
            } else if let Some(id) = field.strip_prefix("HEAD ") {
                head = id.get(..8);
            } else if field == "detached" {
                detached = true;
            } else if field == "bare" || field.starts_with("prunable") {
                unavailable = true;
            }
        }
        if unavailable {
            continue;
        }
        let Some(branch) =
            branch.or_else(|| detached.then(|| format!("HEAD · {}", head.unwrap_or_default())))
        else {
            continue;
        };
        let Ok(root) = fs::canonicalize(path) else {
            continue;
        };
        if root == repository {
            continue;
        }
        let Ok(path) = fs::canonicalize(root.join(relative)) else {
            continue;
        };
        if path.starts_with(&root) && path.is_dir() {
            entries.push(WorktreeEntry { path, branch });
        }
    }
    let names = match project_id {
        Some(id) => occupied_names(&repository, &worktree_root()?.join(id.to_string()))?,
        None => HashSet::new(),
    };
    Ok((entries, names))
}

fn worktree_root() -> anyhow::Result<PathBuf> {
    Ok(dirs::home_dir()
        .ok_or_else(|| anyhow!("could not locate the home directory for ~/.michelle/worktrees"))?
        .join(".michelle/worktrees"))
}

/// Include branches without a checkout and leftover folders untracked by Git.
fn occupied_names(repository: &Path, directory: &Path) -> anyhow::Result<HashSet<String>> {
    let refs = git_stdout(
        repository,
        &[
            "for-each-ref",
            "--format=%(refname:strip=3)",
            "refs/heads/michelle/",
        ],
    )?;
    let mut names: HashSet<_> = refs
        .lines()
        .filter_map(|name| name.split('/').next())
        .map(str::to_ascii_lowercase)
        .collect();
    match fs::read_dir(directory) {
        Ok(entries) => {
            for entry in entries {
                names.insert(entry?.file_name().to_string_lossy().to_ascii_lowercase());
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(names)
}

pub fn create(
    project_path: &Path,
    project_id: Uuid,
    session_id: Uuid,
    prompt: &str,
    name: Option<&str>,
    base_branch: Option<&str>,
) -> anyhow::Result<CreatedWorktree> {
    create_in(
        project_path,
        &worktree_root()?,
        project_id,
        session_id,
        prompt,
        name,
        base_branch,
    )
}

fn create_in(
    project_path: &Path,
    worktree_root: &Path,
    project_id: Uuid,
    session_id: Uuid,
    prompt: &str,
    name: Option<&str>,
    requested_base: Option<&str>,
) -> anyhow::Result<CreatedWorktree> {
    let project_path = fs::canonicalize(project_path)
        .with_context(|| format!("could not open project {}", project_path.display()))?;
    let repository = git_stdout(&project_path, &["rev-parse", "--show-toplevel"])
        .context("new worktrees require a Git repository")?;
    let repository = fs::canonicalize(PathBuf::from(repository.trim()))
        .context("could not resolve the Git repository root")?;
    let project_relative = project_path
        .strip_prefix(&repository)
        .context("the project is outside its Git repository root")?
        .to_owned();
    let base_ref = requested_base
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
        .map(str::to_owned)
        .map(Ok)
        .unwrap_or_else(|| default_base_ref(&repository))?;
    git_stdout(
        &repository,
        &["rev-parse", "--verify", &format!("{base_ref}^{{commit}}")],
    )
    .with_context(|| format!("base branch `{base_ref}` is unavailable"))?;
    let project_worktrees = worktree_root.join(project_id.to_string());
    fs::create_dir_all(&project_worktrees).with_context(|| {
        format!(
            "could not create the worktree directory {}",
            project_worktrees.display()
        )
    })?;

    let slug = match name {
        Some(name) => worktree_name::normalize(name).context("invalid worktree name")?,
        None => worktree_slug(prompt),
    };
    // A draft can outlive the snapshot used for its suggestion.
    let occupied = occupied_names(&repository, &project_worktrees)?;
    let name = worktree_name::available(&slug, session_id, &occupied)
        .context("could not allocate a unique Git worktree name")?;
    let branch = worktree_name::branch(&name);
    let path = project_worktrees.join(&name);
    let output = std::process::Command::new("git")
        .args(["worktree", "add", "-b"])
        .arg(&branch)
        .arg(&path)
        .arg(&base_ref)
        .current_dir(&repository)
        .output()
        .context("failed to execute git worktree add")?;
    if !output.status.success() {
        bail!("{}", command_error(&output));
    }
    let path = path.join(project_relative);
    if !path.is_dir() {
        bail!(
            "Git created the worktree, but its project directory is missing: {}",
            path.display()
        );
    }
    Ok(CreatedWorktree { path, branch })
}

/// Prefer the local branch named by `origin/HEAD`, so a worktree starts from
/// the default branch without fetching or mutating the user's ordinary
/// checkout. Repositories without that metadata fall back to their current
/// branch, then detached `HEAD`.
fn default_base_ref(repository: &Path) -> anyhow::Result<String> {
    if let Some(remote_default) = git_optional_stdout(
        repository,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    )? {
        if let Some(local_default) = remote_default.trim().strip_prefix("origin/")
            && local_branch_exists(repository, local_default)?
        {
            return Ok(local_default.to_owned());
        }
        return Ok(remote_default.trim().to_owned());
    }
    if let Some(branch) = git_optional_stdout(repository, &["branch", "--show-current"])?
        && !branch.trim().is_empty()
    {
        return Ok(branch.trim().to_owned());
    }
    git_stdout(repository, &["rev-parse", "--verify", "HEAD"])?;
    Ok("HEAD".to_owned())
}

fn local_branch_exists(repository: &Path, branch: &str) -> anyhow::Result<bool> {
    let output = std::process::Command::new("git")
        .args(["show-ref", "--verify", "--quiet"])
        .arg(format!("refs/heads/{branch}"))
        .current_dir(repository)
        .output()
        .context("failed to inspect Git branches")?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => bail!("{}", command_error(&output)),
    }
}

fn git_stdout(cwd: &Path, args: &[&str]) -> anyhow::Result<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .context("failed to execute git")?;
    if !output.status.success() {
        bail!("{}", command_error(&output));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn git_optional_stdout(cwd: &Path, args: &[&str]) -> anyhow::Result<Option<String>> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .context("failed to execute git")?;
    if output.status.success() {
        return Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        ));
    }
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    bail!("{}", command_error(&output))
}

fn command_error(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if stderr.is_empty() {
        format!("git exited with {}", output.status)
    } else {
        stderr
    }
}

fn worktree_slug(prompt: &str) -> String {
    let mut slug = prompt
        .to_ascii_lowercase()
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(6)
        .collect::<Vec<_>>()
        .join("-");
    slug.truncate(worktree_name::MAX_BYTES);
    if slug.is_empty() {
        DEFAULT_SLUG.to_owned()
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_git(cwd: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", command_error(&output));
    }

    #[test]
    fn creates_isolated_worktrees_from_the_default_branch() {
        let root = std::env::temp_dir().join(format!("michelle-worktree-test-{}", Uuid::new_v4()));
        let repository = root.join("repository");
        let project = repository.join("packages/app");
        fs::create_dir_all(&project).unwrap();
        run_git(&repository, &["init", "-b", "main"]);
        run_git(&repository, &["config", "core.autocrlf", "false"]);
        fs::write(project.join("README.md"), "main\n").unwrap();
        run_git(&repository, &["add", "."]);
        run_git(
            &repository,
            &[
                "-c",
                "user.name=Michelle Tests",
                "-c",
                "user.email=michelle@example.com",
                "commit",
                "-m",
                "initial",
            ],
        );
        run_git(
            &repository,
            &["update-ref", "refs/remotes/origin/main", "refs/heads/main"],
        );
        run_git(
            &repository,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        run_git(&repository, &["checkout", "-b", "feature"]);
        fs::write(project.join("README.md"), "feature\n").unwrap();
        run_git(&repository, &["add", "."]);
        run_git(
            &repository,
            &[
                "-c",
                "user.name=Michelle Tests",
                "-c",
                "user.email=michelle@example.com",
                "commit",
                "-m",
                "feature",
            ],
        );

        let worktree_root = root.join("worktrees");
        let project_id = Uuid::new_v4();
        let first = create_in(
            &project,
            &worktree_root,
            project_id,
            Uuid::new_v4(),
            "Build a project selector",
            None,
            None,
        )
        .unwrap();
        assert_eq!(first.branch, "michelle/build-a-project-selector");
        assert_eq!(
            fs::read_to_string(first.path.join("README.md")).unwrap(),
            "main\n"
        );
        fs::write(first.path.join("README.md"), "worktree\n").unwrap();
        assert_eq!(
            fs::read_to_string(project.join("README.md")).unwrap(),
            "feature\n"
        );

        let second = create_in(
            &project,
            &worktree_root,
            project_id,
            Uuid::new_v4(),
            "Build a project selector",
            None,
            None,
        )
        .unwrap();
        assert_eq!(second.branch, "michelle/build-a-project-selector-2");

        let from_feature = create_in(
            &project,
            &worktree_root,
            project_id,
            Uuid::new_v4(),
            "Use selected base",
            Some("Новая авторизация"),
            Some("feature"),
        )
        .unwrap();
        assert_eq!(from_feature.branch, "michelle/novaya-avtorizatsiya");
        assert!(
            from_feature
                .path
                .ends_with("novaya-avtorizatsiya/packages/app")
        );
        assert_eq!(
            fs::read_to_string(from_feature.path.join("README.md")).unwrap(),
            "feature\n"
        );

        let directory = worktree_root.join(project_id.to_string());
        fs::create_dir(directory.join("login")).unwrap();
        run_git(&repository, &["branch", "michelle/login-2"]);
        let named = create_in(
            &project,
            &worktree_root,
            project_id,
            Uuid::new_v4(),
            "ignored",
            Some("login"),
            None,
        )
        .unwrap();
        assert_eq!(named.branch, "michelle/login-3");
        assert_eq!(named.path, directory.join("login-3/packages/app"));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn lists_existing_worktrees_for_the_project_subdirectory_without_switching() {
        let root = std::env::temp_dir().join(format!("michelle-list-worktrees-{}", Uuid::new_v4()));
        let local = root.join("project");
        let project = local.join("packages/app");
        fs::create_dir_all(&project).unwrap();
        run_git(&local, &["init", "-b", "main"]);
        fs::write(project.join("app.txt"), "local").unwrap();
        run_git(&local, &["add", "."]);
        run_git(
            &local,
            &[
                "-c",
                "user.name=Michelle Tests",
                "-c",
                "user.email=michelle@example.com",
                "commit",
                "-m",
                "initial",
            ],
        );
        assert_eq!(list(&project, None).unwrap(), Default::default());
        run_git(&local, &["branch", "michelle/not-checked-out"]);

        let linked = root.join("feature with spaces");
        let detached = root.join("detached");
        let missing = root.join("missing");
        let stale = root.join("stale");
        run_git(
            &local,
            &[
                "worktree",
                "add",
                "-b",
                "feature/ui",
                linked.to_str().unwrap(),
            ],
        );
        for path in [&detached, &missing, &stale] {
            run_git(
                &local,
                &["worktree", "add", "--detach", path.to_str().unwrap()],
            );
        }
        fs::remove_dir_all(missing.join("packages")).unwrap();
        fs::remove_dir_all(&stale).unwrap();
        let linked_project = fs::canonicalize(linked.join("packages/app")).unwrap();
        fs::write(linked_project.join("app.txt"), "linked").unwrap();

        let response =
            crate::workspace::execute(crate::workspace::WorkspaceOperation::ListWorktrees {
                project_path: project.clone(),
                project_id: Some(Uuid::new_v4()),
            })
            .unwrap();
        let crate::workspace::WorkspaceResult::Worktrees {
            entries,
            occupied_names,
        } = response
        else {
            panic!("expected worktrees")
        };
        assert_eq!(
            occupied_names,
            HashSet::from(["not-checked-out".to_owned()])
        );
        assert_eq!(entries.len(), 2);
        let feature = entries
            .iter()
            .find(|entry| entry.branch == "feature/ui")
            .unwrap();
        assert_eq!(feature.path, linked_project);
        assert_eq!(
            fs::read_to_string(feature.path.join("app.txt")).unwrap(),
            "linked"
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.branch.starts_with("HEAD · ")
                    && entry.path == fs::canonicalize(detached.join("packages/app")).unwrap())
        );
        assert_eq!(
            git_stdout(&local, &["branch", "--show-current"]).unwrap(),
            "main"
        );
        assert_eq!(
            fs::read_to_string(project.join("app.txt")).unwrap(),
            "local"
        );

        let (from_linked, _) = list(&linked_project, None).unwrap();
        assert!(from_linked.iter().any(
            |entry| entry.branch == "main" && entry.path == fs::canonicalize(&project).unwrap()
        ));
        assert!(!from_linked.iter().any(|entry| entry.path == linked_project));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn slug_is_short_and_branch_safe() {
        assert_eq!(worktree_slug("你好 👋"), DEFAULT_SLUG);
        assert_eq!(
            worktree_slug("Fix Project/Worktree Picker!"),
            "fix-project-worktree-picker"
        );
        assert!(worktree_slug(&"a".repeat(100)).len() <= worktree_name::MAX_BYTES);
    }
}
