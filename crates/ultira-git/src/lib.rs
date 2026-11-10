//! Local repository discovery and git operations, driven through the `git` CLI so that
//! worktrees, credential helpers, hooks and user config behave exactly like in a terminal.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// Directories that never contain projects worth listing and are expensive to walk.
const SKIP_DIRS: &[&str] = &[
    "node_modules", "target", "vendor", "build", "dist", ".venv", "venv", "__pycache__",
    ".gradle", ".idea", ".cache", "Pods", "DerivedData",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// Short branch name, `None` when detached.
    pub branch: Option<String>,
    pub is_main: bool,
    /// Changed or untracked files (linked worktrees only; the main one is in [`RepoStatus`]).
    pub dirty_files: usize,
    /// Its folder was deleted by hand; git still lists it (as "prunable") until it's removed.
    pub missing: bool,
}

/// What git knows about a local branch, for spotting finished work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchInfo {
    /// Fully merged into the default branch.
    pub merged: bool,
    /// It tracked a remote branch that no longer exists (typically deleted on PR merge).
    pub upstream_gone: bool,
    /// It tracks (or tracked) a remote branch, i.e. it was pushed at some point. A merged branch
    /// that was never pushed is usually just new (no commits of its own yet), not finished.
    pub has_upstream: bool,
    /// Last commit, Unix seconds.
    pub last_commit: i64,
}

#[derive(Debug, Clone, Default)]
pub struct RepoStatus {
    pub branch: Option<String>,
    pub default_branch: Option<String>,
    pub dirty_files: usize,
    pub ahead: u32,
    pub behind: u32,
    pub remote_url: Option<String>,
    /// Local branches, most recently committed first.
    pub branches: Vec<String>,
    pub branch_info: std::collections::BTreeMap<String, BranchInfo>,
    pub worktrees: Vec<Worktree>,
}

impl RepoStatus {
    pub fn is_dirty(&self) -> bool {
        self.dirty_files > 0
    }

    pub fn worktree_for(&self, branch: &str) -> Option<&Worktree> {
        self.worktrees.iter().find(|w| w.branch.as_deref() == Some(branch))
    }
}

/// Uncommitted files and unpushed commits of the checkout at `path` — one cheap
/// `git status`, for polling (agents). `ahead` is `None` without an upstream.
pub fn quick_status(path: &Path) -> Option<(usize, Option<u32>)> {
    let out = git(path, &["status", "--porcelain=v2", "--branch", "--untracked-files=normal"]).ok()?;
    let mut dirty = 0;
    let mut ahead = None;
    for line in out.lines() {
        if let Some(ab) = line.strip_prefix("# branch.ab ") {
            ahead = ab.split_whitespace().next().and_then(|a| a.trim_start_matches('+').parse().ok());
        } else if !line.starts_with('#') && !line.is_empty() {
            dirty += 1;
        }
    }
    Some((dirty, ahead))
}

/// Whether `path` is inside a linked worktree (not a repository's main checkout).
pub fn is_linked_worktree(path: &Path) -> bool {
    let Some(dot_git) = path.ancestors().map(|d| d.join(".git")).find(|g| g.exists()) else { return false };
    dot_git.is_file() && std::fs::read_to_string(&dot_git).is_ok_and(|t| t.contains("/worktrees/"))
}

/// Ignored files that are fine to lose with a worktree: build output, dependencies, caches.
const REGENERABLE: &[&str] = &["target/", "node_modules/", "dist/", "build/", ".ultira/", ".venv/", "venv/", "__pycache__/", ".gradle/", "out/", ".next/", ".cache/", ".DS_Store"];

/// Whether an ignored path (as `git status --ignored` prints it) is build output or a cache.
fn regenerable(path: &str) -> bool {
    let trimmed = path.trim_end_matches('/');
    let mut parts = trimmed.split('/');
    let is_dir = path.ends_with('/');
    let parts_vec: Vec<&str> = parts.by_ref().collect();
    parts_vec.iter().enumerate().any(|(i, part)| {
        let last = i + 1 == parts_vec.len();
        REGENERABLE.iter().any(|r| match r.strip_suffix('/') {
            Some(dir) => *part == dir && (!last || is_dir),
            None => last && *part == *r,
        })
    })
}

/// Finds git repositories below each root, up to `max_depth` levels deep.
///
/// Linked worktrees (a `.git` *file*) are skipped: they are reported through
/// [`RepoStatus::worktrees`] of their main repository instead.
/// Submodules of `repo` (recursively, from its `.gitmodules`) that are checked out on a branch.
fn submodules(repo: &Path, found: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let Ok(text) = std::fs::read_to_string(repo.join(".gitmodules")) else { return };
    for line in text.lines() {
        let Some(rel) = line.trim().strip_prefix("path").map(str::trim_start).and_then(|r| r.strip_prefix('=')) else { continue };
        let dir = repo.join(rel.trim());
        // Uninitialised submodules are empty folders without `.git`; vendored ones sit on a
        // detached HEAD. Only submodules checked out on a branch are worked in.
        if dir.join(".git").exists()
            && head_branch(&dir).is_some()
            && let Ok(canonical) = dir.canonicalize()
            && seen.insert(canonical)
        {
            found.push(dir.clone());
            submodules(&dir, found, seen);
        }
    }
}

/// The repository `path` is a submodule of, if it is one (its `.git` file points into the
/// parent's `.git/modules`).
pub fn superproject(path: &Path) -> Option<PathBuf> {
    let link = std::fs::read_to_string(path.join(".git")).ok()?;
    if !link.trim().strip_prefix("gitdir:")?.contains("/modules/") {
        return None;
    }
    path.ancestors().skip(1).find(|dir| dir.join(".git").exists()).map(Path::to_path_buf)
}

pub fn discover(roots: &[PathBuf], max_depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        walk(root, 0, max_depth, &mut found, &mut seen);
    }
    found.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    found
}

fn walk(dir: &Path, depth: usize, max_depth: usize, found: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let git = dir.join(".git");
    if git.is_dir() {
        if let Ok(canonical) = dir.canonicalize()
            && seen.insert(canonical) {
                found.push(dir.to_path_buf());
                submodules(dir, found, seen);
            }
        return;
    }
    if git.is_file() || depth >= max_depth {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || SKIP_DIRS.contains(&name.as_ref()) {
            continue;
        }
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            walk(&entry.path(), depth + 1, max_depth, found, seen);
        }
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Reads must never take index.lock: agents may be committing in the same checkout.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Reads branch, dirtiness, branches and worktrees. Never touches the network.
pub fn status(repo: &Path) -> Result<RepoStatus> {
    let mut status = RepoStatus::default();

    for line in git(repo, &["status", "--porcelain=v2", "--branch", "--untracked-files=normal"])?.lines() {
        if let Some(head) = line.strip_prefix("# branch.head ") {
            status.branch = (head != "(detached)").then(|| head.to_string());
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut parts = ab.split_whitespace();
            status.ahead = parts.next().and_then(|a| a.trim_start_matches('+').parse().ok()).unwrap_or(0);
            status.behind = parts.next().and_then(|b| b.trim_start_matches('-').parse().ok()).unwrap_or(0);
        } else if !line.starts_with('#') && !line.is_empty() {
            status.dirty_files += 1;
        }
    }

    status.remote_url = git(repo, &["remote", "get-url", "origin"]).ok().map(|s| s.trim().to_string());
    status.default_branch = default_branch(repo);
    let merged: HashSet<String> = match &status.default_branch {
        Some(base) => git(repo, &["branch", "--merged", base, "--format=%(refname:short)"]).unwrap_or_default().lines().map(str::to_string).collect(),
        None => HashSet::new(),
    };
    for line in git(repo, &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)%09%(upstream:track)%09%(committerdate:unix)%09%(upstream)", "refs/heads"])?.lines() {
        let mut parts = line.split('\t');
        let Some(name) = parts.next().filter(|n| !n.is_empty()) else { continue };
        let info = BranchInfo {
            merged: merged.contains(name) && status.default_branch.as_deref() != Some(name),
            upstream_gone: parts.next().is_some_and(|t| t.contains("gone")),
            last_commit: parts.next().and_then(|t| t.trim().parse().ok()).unwrap_or(0),
            has_upstream: parts.next().is_some_and(|u| !u.trim().is_empty()),
        };
        status.branches.push(name.to_string());
        status.branch_info.insert(name.to_string(), info);
    }
    status.worktrees = worktrees(repo)?;
    for wt in status.worktrees.iter_mut().filter(|w| !w.is_main && !w.missing) {
        wt.dirty_files = git(&wt.path, &["status", "--porcelain", "--untracked-files=normal"]).map(|s| s.lines().count()).unwrap_or(0);
    }
    Ok(status)
}

fn default_branch(repo: &Path) -> Option<String> {
    if let Ok(head) = git(repo, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"]) {
        return head.trim().strip_prefix("origin/").map(str::to_string);
    }
    ["main", "master", "develop"]
        .into_iter()
        .find(|b| git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]).is_ok())
        .map(str::to_string)
}

pub fn worktrees(repo: &Path) -> Result<Vec<Worktree>> {
    let mut list = Vec::new();
    let mut current: Option<Worktree> = None;
    for line in git(repo, &["worktree", "list", "--porcelain"])?.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            list.extend(current.take());
            current = Some(Worktree { path: PathBuf::from(path), branch: None, is_main: list.is_empty(), dirty_files: 0, missing: false });
        } else if let Some(wt) = current.as_mut() {
            if let Some(branch) = line.strip_prefix("branch ") {
                wt.branch = Some(branch.trim_start_matches("refs/heads/").to_string());
            } else if line == "prunable" || line.starts_with("prunable ") {
                // Also check the disk: git calls it prunable only once its gitdir pointer is gone.
                wt.missing = !wt.path.exists();
            }
        }
    }
    list.extend(current);
    Ok(list)
}

/// Where a branch should be opened, and what had to happen to get there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checkout {
    /// The branch is already checked out at this path (main checkout or a worktree).
    AlreadyThere(PathBuf),
    /// The main checkout was clean and was switched to the branch.
    Switched(PathBuf),
    /// The main checkout had local changes, so a new worktree was created for the branch.
    NewWorktree(PathBuf),
}

impl Checkout {
    pub fn path(&self) -> &Path {
        match self {
            Checkout::AlreadyThere(p) | Checkout::Switched(p) | Checkout::NewWorktree(p) => p,
        }
    }
}

/// Makes `branch` available on disk without ever discarding or stashing work:
/// reuse an existing worktree, switch a clean checkout, or add a sibling worktree
/// at `<repo>.worktrees/<branch>`. A branch that doesn't exist yet is created from
/// the default branch.
pub fn checkout_branch(repo: &Path, branch: &str) -> Result<Checkout> {
    let status = status(repo)?;
    if let Some(wt) = status.worktree_for(branch) {
        return Ok(Checkout::AlreadyThere(wt.path.clone()));
    }
    let exists = status.branches.iter().any(|b| b == branch);
    let base = status.default_branch.clone().unwrap_or_else(|| "HEAD".into());

    if !status.is_dirty() {
        if exists {
            git(repo, &["switch", branch])?;
        } else {
            git(repo, &["switch", "-c", branch, &base])?;
        }
        return Ok(Checkout::Switched(repo.to_path_buf()));
    }

    let path = worktree_path(repo, branch);
    let path_str = path.to_string_lossy();
    if exists {
        git(repo, &["worktree", "add", &path_str, branch])?;
    } else {
        git(repo, &["worktree", "add", "-b", branch, &path_str, &base])?;
    }
    Ok(Checkout::NewWorktree(path))
}

/// A checkout of `branch` for an AI agent: wherever it is already checked out, else a new
/// sibling worktree. Unlike [`checkout_branch`] it never switches an existing checkout, so an
/// agent can't pull the branch out from under you or another agent.
pub fn agent_worktree(repo: &Path, branch: &str) -> Result<Checkout> {
    let status = status(repo)?;
    if let Some(wt) = status.worktree_for(branch) {
        return Ok(Checkout::AlreadyThere(wt.path.clone()));
    }
    let path = worktree_path(repo, branch);
    let path_str = path.to_string_lossy();
    if status.branches.iter().any(|b| b == branch) {
        git(repo, &["worktree", "add", &path_str, branch])?;
    } else {
        let base = status.default_branch.clone().unwrap_or_else(|| "HEAD".into());
        git(repo, &["worktree", "add", "-b", branch, &path_str, &base])?;
    }
    Ok(Checkout::NewWorktree(path))
}

/// Adds `pattern` to the repository's local ignore list (`info/exclude`, shared by all
/// worktrees, never committed) unless it's already there.
pub fn exclude(repo: &Path, pattern: &str) -> Result<()> {
    let common = PathBuf::from(git(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?.trim());
    let file = common.join("info/exclude");
    let current = std::fs::read_to_string(&file).unwrap_or_default();
    if current.lines().any(|l| l.trim() == pattern) {
        return Ok(());
    }
    std::fs::create_dir_all(common.join("info"))?;
    let sep = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
    std::fs::write(&file, format!("{current}{sep}{pattern}\n"))?;
    Ok(())
}

/// Removes a linked worktree. Git refuses when it has changes, so nothing unsaved is lost.
/// With `delete_branch`, also deletes its branch if fully merged (`git branch -d`); returns
/// whether the branch was deleted.
pub fn remove_worktree(repo: &Path, path: &Path, delete_branch: bool) -> Result<bool> {
    let wt = worktrees(repo)?.into_iter().find(|w| w.path == path && !w.is_main).context("not a linked worktree of this repository")?;
    let branch = wt.branch;
    // Folder already deleted: nothing left to lose, only git's bookkeeping to drop.
    if wt.missing && !path.exists() {
        git(repo, &["worktree", "remove", &path.to_string_lossy()])?;
        return Ok(match branch {
            Some(branch) if delete_branch => git(repo, &["branch", "-d", &branch]).is_ok(),
            _ => false,
        });
    }
    // Our own checks, independent of the user's status config: git's own check honours
    // `status.showUntrackedFiles=no` and would delete untracked files, and it always deletes
    // ignored ones (`.env`, local config). Only regenerable ignored files may go.
    let report = git(path, &["status", "--porcelain", "--untracked-files=all", "--ignored=matching"])?;
    let changed: Vec<&str> = report.lines().filter(|l| !l.starts_with("!!")).collect();
    if !changed.is_empty() {
        bail!("it has {} uncommitted or untracked file(s)", changed.len());
    }
    let precious: Vec<&str> = report
        .lines()
        .filter_map(|l| l.strip_prefix("!! "))
        .filter(|f| !regenerable(f))
        .collect();
    if !precious.is_empty() {
        let more = if precious.len() > 5 { format!(" and {} more", precious.len() - 5) } else { String::new() };
        bail!("it has ignored files that would be lost: {}{more}", precious.iter().take(5).copied().collect::<Vec<_>>().join(", "));
    }
    // No --force: git's own check stays a second guard against changes made in the meantime.
    git(repo, &["worktree", "remove", &path.to_string_lossy()])?;
    match branch {
        Some(branch) if delete_branch => Ok(git(repo, &["branch", "-d", &branch]).is_ok()),
        _ => Ok(false),
    }
}

/// The upstream (`origin/x`) of a local branch, if it tracks one.
pub fn upstream(repo: &Path, branch: &str) -> Option<String> {
    git(repo, &["rev-parse", "--abbrev-ref", &format!("{branch}@{{upstream}}")]).ok().map(|s| s.trim().to_string())
}

/// Commits on `branch` that its upstream doesn't have yet (`None` without upstream).
pub fn unpushed(repo: &Path, branch: &str) -> Option<usize> {
    upstream(repo, branch)?;
    let out = git(repo, &["rev-list", "--count", &format!("{branch}@{{upstream}}..{branch}")]).ok()?;
    out.trim().parse().ok()
}

/// Pushes `branch` to `origin` and sets it as upstream. Uses the user's SSH agent / credential helper.
pub fn push(repo: &Path, branch: &str) -> Result<()> {
    git(repo, &["push", "--set-upstream", "origin", branch]).map(|_| ())
}

pub fn worktree_path(repo: &Path, branch: &str) -> PathBuf {
    let name = repo.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    repo.with_file_name(format!("{name}.worktrees")).join(branch.replace('/', "-"))
}

/// The checked-out branch of the repository or worktree containing `path`, read straight from
/// `HEAD` (no `git` process), so it is cheap enough to call often. `None` when detached.
pub fn head_branch(path: &Path) -> Option<String> {
    let dot_git = path.ancestors().map(|dir| dir.join(".git")).find(|g| g.exists())?;
    // In a linked worktree `.git` is a file pointing at the real git dir.
    let git_dir = if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
        if target.is_absolute() { target } else { dot_git.parent()?.join(target) }
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim().strip_prefix("ref: refs/heads/").map(str::to_string)
}

/// Extracts a Jira-style issue key (`ABC-123`) from a branch name.
pub fn issue_key(branch: &str) -> Option<String> {
    let bytes = branch.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_uppercase() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_uppercase() || bytes[i].is_ascii_digit()) {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'-' && i - start >= 2 {
                let digits = i + 1;
                let mut end = digits;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end > digits {
                    return Some(branch[start..end].to_string());
                }
            }
        }
        i += 1;
    }
    None
}

/// Whether `branch` refers to `issue_key` as a whole key (`ABC-12` doesn't match `ABC-123`).
pub fn branch_mentions(branch: &str, issue_key: &str) -> bool {
    branch.match_indices(issue_key).any(|(i, _)| {
        let before = branch[..i].chars().next_back();
        let after = branch[i + issue_key.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric()) && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn agent_worktree_never_switches_and_exclude_is_idempotent() {
        let (_tmp, repo) = fixture();
        let before = head_branch(&repo);
        let first = agent_worktree(&repo, "ABC-9-agent").unwrap();
        assert!(matches!(first, Checkout::NewWorktree(_)));
        assert_eq!(head_branch(&repo), before, "main checkout untouched");
        assert!(matches!(agent_worktree(&repo, "ABC-9-agent").unwrap(), Checkout::AlreadyThere(p) if p == first.path()));
        exclude(first.path(), ".ultira/").unwrap();
        exclude(&repo, ".ultira/").unwrap();
        let text = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert_eq!(text.lines().filter(|l| *l == ".ultira/").count(), 1);
    }

    #[test]
    fn head_branch_in_repo_subdir_and_worktree() {
        let (_tmp, repo) = fixture();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        let main = head_branch(&repo.join("src/deep")).unwrap();
        sh(&repo, &["worktree", "add", "-q", "-b", "ABC-7-agent", repo.with_file_name("wt").to_str().unwrap()]);
        assert_eq!(head_branch(&repo.with_file_name("wt")).as_deref(), Some("ABC-7-agent"));
        assert_eq!(head_branch(&repo).as_deref(), Some(main.as_str()));
    }

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("app");
        std::fs::create_dir(&repo).unwrap();
        // git reports canonical paths (/private/var on macOS), so compare against those.
        let repo = repo.canonicalize().unwrap();
        sh(&repo, &["init", "-q", "-b", "main"]);
        sh(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]);
        (tmp, repo)
    }

    #[test]
    fn parses_issue_keys() {
        assert_eq!(issue_key("feature/ABC-123-add-login").as_deref(), Some("ABC-123"));
        assert_eq!(issue_key("DGC-16").as_deref(), Some("DGC-16"));
        assert_eq!(issue_key("fix-A-1"), None);
        assert_eq!(issue_key("main"), None);
        assert!(branch_mentions("feature/ABC-12-x", "ABC-12"));
        assert!(!branch_mentions("ABC-123", "ABC-12"));
        assert!(!branch_mentions("XABC-12", "ABC-12"));
    }

    #[test]
    fn pushes_to_origin_and_tracks_upstream() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["switch", "-q", "-c", "ABC-1"]);
        assert_eq!(upstream(&repo, "ABC-1"), None);
        assert_eq!(unpushed(&repo, "ABC-1"), None);
        push(&repo, "ABC-1").unwrap();
        assert_eq!(upstream(&repo, "ABC-1").as_deref(), Some("origin/ABC-1"));
        assert_eq!(unpushed(&repo, "ABC-1"), Some(0));
    }

    #[test]
    fn discovers_repos_and_skips_linked_worktrees() {
        let (_tmp, repo) = fixture();
        let root = repo.parent().unwrap().to_path_buf();
        sh(&repo, &["worktree", "add", "-q", "-b", "wt", root.join("app-wt").to_str().unwrap()]);
        let found = discover(&[root], 2);
        assert_eq!(found, vec![repo]);
    }

    #[test]
    fn branch_info_and_safe_worktree_removal() {
        let (_tmp, repo) = fixture();
        let wt = agent_worktree(&repo, "ABC-3-done").unwrap().path().to_path_buf();
        let st = status(&repo).unwrap();
        // Created from main with no own commits: counts as merged.
        assert!(st.branch_info["ABC-3-done"].merged);
        assert!(!st.branch_info["main"].merged, "the default branch itself is never 'merged'");
        std::fs::write(wt.join("wip.txt"), "x").unwrap();
        assert_eq!(status(&repo).unwrap().worktrees.iter().find(|w| w.path == wt).unwrap().dirty_files, 1);
        assert!(remove_worktree(&repo, &wt, true).is_err(), "dirty worktree is kept");
        std::fs::remove_file(wt.join("wip.txt")).unwrap();
        assert!(remove_worktree(&repo, &wt, true).unwrap());
        assert!(!status(&repo).unwrap().branches.contains(&"ABC-3-done".to_string()));
        assert!(remove_worktree(&repo, &repo, false).is_err(), "the main checkout is never removed");
        assert!(!st.branch_info["ABC-3-done"].has_upstream, "never pushed: 'merged' only means 'no own commits'");
    }

    #[test]
    fn removal_respects_untracked_and_precious_ignored_files_whatever_the_config() {
        let (_tmp, repo) = fixture();
        sh(&repo, &["config", "status.showUntrackedFiles", "no"]);
        let wt = agent_worktree(&repo, "ABC-4").unwrap().path().to_path_buf();
        std::fs::write(wt.join("new.rs"), "fn main() {}").unwrap();
        assert_eq!(quick_status(&wt).unwrap().0, 1, "untracked file counted despite config");
        assert!(remove_worktree(&repo, &wt, false).is_err());
        std::fs::remove_file(wt.join("new.rs")).unwrap();
        std::fs::write(wt.join(".gitignore"), ".env\ntarget/\n").unwrap();
        sh(&wt, &["add", ".gitignore"]);
        sh(&wt, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "ignore"]);
        std::fs::create_dir_all(wt.join("target")).unwrap();
        std::fs::write(wt.join("target/out.o"), "x").unwrap();
        std::fs::write(wt.join(".env"), "SECRET=1").unwrap();
        let err = remove_worktree(&repo, &wt, false).unwrap_err().to_string();
        assert!(err.contains(".env"), "{err}");
        std::fs::remove_file(wt.join(".env")).unwrap();
        assert!(remove_worktree(&repo, &wt, false).is_ok(), "build output alone doesn't block");
        assert!(!is_linked_worktree(&repo));
        assert!(regenerable("target/") && regenerable("app/node_modules/") && regenerable("sub/.DS_Store"));
        assert!(!regenerable("rebuild.txt") && !regenerable("target") && !regenerable(".env"));
    }

    #[test]
    fn worktree_deleted_by_hand_is_flagged_and_removable() {
        let (_tmp, repo) = fixture();
        let wt = agent_worktree(&repo, "ABC-5").unwrap().path().to_path_buf();
        std::fs::remove_dir_all(&wt).unwrap();
        let listed = status(&repo).unwrap().worktrees.into_iter().find(|w| w.path == wt).unwrap();
        assert!(listed.missing && listed.dirty_files == 0);
        assert!(remove_worktree(&repo, &wt, true).unwrap(), "bookkeeping dropped and the merged branch deleted");
        assert!(status(&repo).unwrap().worktrees.iter().all(|w| w.path != wt));
        assert!(!status(&repo).unwrap().branches.contains(&"ABC-5".to_string()));
    }

    #[test]
    fn discovers_submodules() {
        let (_tmp, repo) = fixture();
        let root = repo.parent().unwrap().to_path_buf();
        let lib = root.join("lib-src");
        std::fs::create_dir(&lib).unwrap();
        sh(&lib, &["init", "-q", "-b", "main"]);
        sh(&lib, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]);
        sh(&repo, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", lib.to_str().unwrap(), "repos/lib"]);
        let found = discover(std::slice::from_ref(&repo), 0);
        assert_eq!(found, vec![repo.clone(), repo.join("repos/lib")]);
        assert_eq!(superproject(&repo.join("repos/lib")), Some(repo.clone()));
        assert_eq!(superproject(&repo), None);
    }

    #[test]
    fn clean_repo_switches_dirty_repo_gets_worktree() {
        let (_tmp, repo) = fixture();
        assert_eq!(checkout_branch(&repo, "ABC-1").unwrap(), Checkout::Switched(repo.clone()));
        assert_eq!(status(&repo).unwrap().branch.as_deref(), Some("ABC-1"));
        assert_eq!(checkout_branch(&repo, "ABC-1").unwrap(), Checkout::AlreadyThere(repo.clone()));

        std::fs::write(repo.join("dirty.txt"), "x").unwrap();
        let co = checkout_branch(&repo, "feature/ABC-2").unwrap();
        assert_eq!(co, Checkout::NewWorktree(worktree_path(&repo, "feature/ABC-2")));
        assert!(co.path().join(".git").is_file());
        let st = status(&repo).unwrap();
        assert_eq!(st.dirty_files, 1);
        assert_eq!(st.worktrees.len(), 2);
    }
}
