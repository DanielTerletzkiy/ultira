//! Local repository discovery and git operations, driven through the `git` CLI so that
//! worktrees, credential helpers, hooks and user config behave exactly like in a terminal.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// First-parent answers kept at most (see [`on_first_parent_line`]): tips move on, old pairs are
/// dead weight.
const KNOWN_LINES: usize = 4096;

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
    /// Where a detached HEAD is: its tag (`v3.14.0`) or short commit, as a name to show.
    pub detached_at: Option<String>,
}

/// What git knows about a local branch, for spotting finished work.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchInfo {
    /// Git counts it as merged: every commit it has is in the default branch (local or
    /// `origin`'s). That alone isn't `merged`: it may be `empty`, or origin's copy may have
    /// commits it lacks.
    pub in_default: bool,
    /// Its own commits are all in the default branch (local or `origin`'s): its work landed.
    pub merged: bool,
    /// No commits of its own: it points at a commit of the default branch's own line, nothing was
    /// ever committed on it here and origin's copy has nothing more, like a branch just created
    /// for a ticket or an agent. Git counts it as merged too, but there was no work to land.
    pub empty: bool,
    /// It tracked a remote branch that no longer exists (typically deleted on PR merge).
    pub upstream_gone: bool,
    /// It tracks (or tracked) a remote branch, i.e. it was pushed at some point.
    pub has_upstream: bool,
    /// Never pushed, and it has commits no remote branch has: they are only on this machine.
    /// Only worked out while there is a remote.
    pub local_only: bool,
    /// Commits the upstream lacks / has that the branch lacks (0 without upstream).
    pub ahead: u32,
    pub behind: u32,
    /// Last commit, Unix seconds. For an [`empty`](Self::empty) branch that is the default
    /// branch's commit it starts at, not work of its own: say [`created`](Self::created) then.
    pub last_commit: i64,
    /// When the branch was made here, Unix seconds, from the first entry of its reflog. Only
    /// worked out for [`empty`](Self::empty) branches still at the commit they were made at, and
    /// `None` when the reflog doesn't go back that far or the branch moved since: then nobody can
    /// say it never had commits.
    pub created: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct RepoStatus {
    pub branch: Option<String>,
    pub default_branch: Option<String>,
    pub dirty_files: usize,
    /// Modified, staged or conflicted tracked files (`dirty_files` minus untracked ones).
    pub tracked_changes: usize,
    /// A rebase, am, merge, cherry-pick, revert or bisect under way in the main checkout.
    pub operation: Option<Operation>,
    /// Commits only a detached HEAD has (no branch, remote or tag): a switch would orphan them.
    /// 1 when they couldn't be counted, to stay on the safe side.
    pub detached_commits: usize,
    pub ahead: u32,
    pub behind: u32,
    pub remote_url: Option<String>,
    /// Whether it has any remote, `origin` or not: somewhere commits can be pushed to.
    pub has_remote: bool,
    /// Local branches, most recently committed first.
    pub branches: Vec<String>,
    pub branch_info: std::collections::BTreeMap<String, BranchInfo>,
    pub worktrees: Vec<Worktree>,
}

impl RepoStatus {
    pub fn is_dirty(&self) -> bool {
        self.dirty_files > 0
    }

    /// Untracked files in the main checkout: a switch would carry them along to the other branch.
    pub fn untracked_files(&self) -> usize {
        self.dirty_files - self.tracked_changes
    }

    /// Where [`checkout_branch`] starts a new branch: the remote's default branch, fetched first,
    /// unless there is no `origin`.
    pub fn new_branch_base(&self) -> String {
        let default = self.default_branch.as_deref().unwrap_or("HEAD");
        if self.remote_url.is_some() && self.default_branch.is_some() { format!("origin/{default}") } else { default.to_string() }
    }

    /// What [`checkout_branch`] will do for `branch`, without doing it.
    pub fn checkout_plan(&self, branch: &str, switching: Switching) -> Plan {
        if let Some(wt) = self.worktree_for(branch) {
            return if wt.is_main { Plan::Current } else { Plan::InWorktree(wt.path.clone()) };
        }
        let reason = match &self.operation {
            // Being rebased or bisected there: git counts it as checked out.
            Some(op) if op.branch.as_deref() == Some(branch) => return Plan::Current,
            Some(op) => NewWorktreeReason::OperationInProgress(op.what),
            None if self.tracked_changes > 0 => NewWorktreeReason::LocalChanges,
            None if self.detached_commits > 0 => NewWorktreeReason::UnsavedDetachedCommits,
            None if switching == Switching::Never => NewWorktreeReason::MainCheckoutBusy,
            None if switching == Switching::IfClean && self.untracked_files() > 0 => NewWorktreeReason::UntrackedFiles(self.untracked_files()),
            None => return Plan::Switch,
        };
        Plan::NewWorktree(reason)
    }

    /// Whether `branch` has commits no remote has, as of the last fetch: it's ahead of its
    /// upstream, or it was never pushed and has commits no remote branch has. Without a remote
    /// (of any name) there is nowhere to push to.
    pub fn has_unpushed(&self, branch: &str) -> bool {
        let Some(info) = self.branch_info.get(branch).filter(|_| self.has_remote) else { return false };
        if info.has_upstream { info.ahead > 0 } else { info.local_only }
    }

    /// The worktree `branch` is checked out in. One whose folder was deleted by hand holds
    /// nothing: [`checkout_branch`] drops git's record of it.
    pub fn worktree_for(&self, branch: &str) -> Option<&Worktree> {
        worktree_with(&self.worktrees, branch)
    }

    /// The one rule for deleting merged branches, one project's or every project's: the branches
    /// git counts as merged ([`BranchInfo::in_default`]), most recently committed first, each
    /// with why it stays (`None`: it may go). One goes when its work landed
    /// ([`BranchInfo::merged`]) and no checkout has it.
    pub fn merged_branches(&self) -> Vec<(String, Option<Kept>)> {
        let checked_out = |b: &str| self.branch.as_deref() == Some(b) || self.operation.as_ref().is_some_and(|op| op.branch.as_deref() == Some(b));
        self.branches
            .iter()
            .filter_map(|b| {
                let info = self.branch_info.get(b).filter(|i| i.in_default)?;
                let kept = match self.worktrees.iter().find(|w| !w.is_main && w.branch.as_deref() == Some(b)) {
                    _ if checked_out(b) => Some(Kept::CheckedOut),
                    Some(wt) => Some(Kept::InWorktree { missing: wt.missing }),
                    None if info.empty => Some(Kept::Empty),
                    None if !info.merged => Some(Kept::Behind),
                    None => None,
                };
                Some((b.clone(), kept))
            })
            .collect()
    }
}

/// Uncommitted files and unpushed commits of the checkout at `path`, for polling (agents): one
/// cheap `git status`, and for a branch that tracks no remote branch of its own name a ref
/// listing and a count. `ahead` is `None` when git can't tell of any: no branch checked out, no
/// remote, or a branch never pushed without commits of its own.
pub fn quick_status(path: &Path) -> Option<(usize, Option<u32>)> {
    let out = git(path, &["status", "--porcelain=v2", "--branch", "--untracked-files=normal"]).ok()?;
    let dirty = out.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).count();
    let ahead = match standing(path, &out) {
        (Upstream::Tracking { ahead, .. }, _) => Some(ahead),
        (Upstream::NoRemote | Upstream::Detached, _) => None,
        (_, revs) => {
            let args: Vec<&str> = ["rev-list", "--count", "--ignore-missing"].into_iter().chain(revs.iter().map(String::as_str)).collect();
            git(path, &args).ok().and_then(|n| n.trim().parse().ok()).filter(|n| *n > 0)
        }
    };
    Some((dirty, ahead))
}

/// The uncommitted files of the checkout at `path`, as `git status --short` shows them
/// (`" M src/a.rs"`, `"?? notes.md"`).
pub fn changed_files(path: &Path) -> Option<Vec<String>> {
    let out = git(path, &["status", "--porcelain=v1", "--untracked-files=normal"]).ok()?;
    Some(out.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect())
}

/// Commits on HEAD not pushed to its upstream, newest first (`"a1b2c3d Fix the cap"`). For a
/// branch that tracks no remote branch of its own name (never pushed, pushed without `-u`, or
/// its remote branch deleted) and a detached HEAD: those no remote branch has, and for a branch
/// other than the default one the local default lacks too, so only its own commits count.
pub fn unpushed_commits(path: &Path) -> Vec<String> {
    let Ok(status) = git(path, &["status", "--porcelain=v2", "--branch", "--untracked-files=no"]) else { return Vec::new() };
    let (_, revs) = standing(path, &status);
    let args: Vec<&str> = ["log", "--format=%h %s", "--ignore-missing"].into_iter().chain(revs.iter().map(String::as_str)).collect();
    git(path, &args).map(|out| out.lines().map(str::to_string).collect()).unwrap_or_default()
}

/// Where the branch checked out at `path` stands against the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upstream {
    /// It tracks the remote branch of its own name: commits it has that one lacks, and the other
    /// way round.
    Tracking { ahead: u32, behind: u32 },
    /// It tracked the remote branch of its name, deleted since (typically on PR merge).
    Gone,
    /// A remote has a branch of its name (`"origin/PAY-1"`), but it doesn't track it: pushed
    /// without `-u`.
    Untracked(String),
    /// No remote has a branch of its name: never pushed. A branch started from `origin/main`
    /// may track that one; it still never was.
    NeverPushed,
    /// The repository has no remote to push to.
    NoRemote,
    /// No branch checked out.
    Detached,
}

/// Where the checkout at `path` stands against the server; `None` when git can't read it.
pub fn upstream_state(path: &Path) -> Option<Upstream> {
    let status = git(path, &["status", "--porcelain=v2", "--branch", "--untracked-files=no"]).ok()?;
    Some(standing(path, &status).0)
}

/// Where the checkout at `path` stands ([`Upstream`]), from its `git status --porcelain=v2
/// --branch`, with the revisions that name the commits it has that the server lacks. Asks git
/// more only for a branch that tracks no remote branch of its own name.
fn standing(path: &Path, status: &str) -> (Upstream, Vec<String>) {
    let no_remote_has = || ["HEAD", "--not", "--remotes"].map(str::to_string).to_vec();
    let header = branch_header(status);
    let Some(head) = header.head else { return (Upstream::Detached, no_remote_has()) };
    if let Some((ahead, behind)) = header.own.flatten() {
        return (Upstream::Tracking { ahead, behind }, vec!["@{upstream}..HEAD".to_string()]);
    }
    let has_remote = git(path, &["remote"]).is_ok_and(|out| !out.trim().is_empty());
    let refs = git(path, &["for-each-ref", "--format=%(refname) %(symref)", "refs/remotes", "refs/heads/main", "refs/heads/master", "refs/heads/develop"]).unwrap_or_default();
    let known = remote_refs(&refs, head);
    let upstream = match known.pushed_as {
        _ if header.own.is_some() => Upstream::Gone,
        _ if !has_remote => Upstream::NoRemote,
        Some(remote) => Upstream::Untracked(remote),
        None => Upstream::NeverPushed,
    };
    let mut revs = no_remote_has();
    revs.extend(known.default.filter(|d| d != head).map(|d| format!("refs/heads/{d}")));
    (upstream, revs)
}

/// The branch lines of `git status --porcelain=v2 --branch`.
struct BranchHeader<'a> {
    /// The branch checked out; `None` for a detached HEAD.
    head: Option<&'a str>,
    /// It tracks the remote branch of its own name: `Some(Some((ahead, behind)))` while that
    /// exists, `Some(None)` once it is gone. `None`: no upstream, or one of another name.
    own: Option<Option<(u32, u32)>>,
}

fn branch_header(status: &str) -> BranchHeader<'_> {
    let header = |key: &str| status.lines().find_map(|l| l.strip_prefix("# ")?.strip_prefix(key)?.strip_prefix(' '));
    let head = header("branch.head").filter(|h| *h != "(detached)");
    let own = match (head, header("branch.upstream")) {
        (Some(head), Some(upstream)) if tracks_own_name(head, upstream) => Some(header("branch.ab").map(|ab| {
            let mut counts = ab.split_whitespace().map(|n| n.trim_start_matches(['+', '-']).parse().unwrap_or(0));
            (counts.next().unwrap_or(0), counts.next().unwrap_or(0))
        })),
        _ => None,
    };
    BranchHeader { head, own }
}

/// Whether `upstream` (`"origin/PAY-1"`, without `refs/remotes/`) is the remote branch of
/// `branch`'s own name. A branch made with `git switch -c PAY-1 origin/main` tracks `origin/main`
/// by git's default: that is where it started, not where it was pushed.
fn tracks_own_name(branch: &str, upstream: &str) -> bool {
    upstream.strip_suffix(branch).and_then(|remote| remote.strip_suffix('/')).is_some_and(|remote| !remote.is_empty() && !remote.contains('/'))
}

/// What a ref listing (`<refname> <symref>` lines) says about `branch`.
#[derive(Debug, Default, PartialEq, Eq)]
struct RemoteRefs {
    /// A remote branch of its name, `origin`'s first (`"origin/PAY-1"`).
    pushed_as: Option<String>,
    /// The default branch: `origin`'s `HEAD`, else the first of main, master and develop here.
    default: Option<String>,
}

fn remote_refs(refs: &str, branch: &str) -> RemoteRefs {
    let mut known = RemoteRefs::default();
    let mut local = Vec::new();
    for line in refs.lines() {
        let (name, symref) = line.split_once(' ').unwrap_or((line, ""));
        if let Some(remote) = name.strip_prefix("refs/remotes/") {
            if remote == "origin/HEAD" {
                known.default = symref.strip_prefix("refs/remotes/origin/").map(str::to_string);
            } else if tracks_own_name(branch, remote) && known.pushed_as.as_deref().is_none_or(|p| !p.starts_with("origin/")) {
                known.pushed_as = Some(remote.to_string());
            }
        } else if let Some(name) = name.strip_prefix("refs/heads/") {
            local.push(name);
        }
    }
    if known.default.is_none() {
        known.default = ["main", "master", "develop"].into_iter().find(|b| local.contains(b)).map(str::to_string);
    }
    known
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
    git_env(repo, args, &[])
}

/// Like [`git`] for commands that go over the network: gives up after `limit`, since a fetch
/// over a dead VPN or an SSH key waiting for its passphrase can hang for minutes.
fn git_within(repo: &Path, args: &[&str], limit: Duration) -> Result<()> {
    git_until(repo, args, limit, &AtomicBool::new(false))
}

/// [`git_within`] that also gives up as soon as `stop` is set: the user cancelled.
fn git_until(repo: &Path, args: &[&str], limit: Duration, stop: &AtomicBool) -> Result<()> {
    let mut command = Command::new("git");
    command.arg("-C").arg(repo).args(args).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    // A group of its own, so stopping it reaches the ssh or remote helper it started too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().with_context(|| format!("running git {}", args.join(" ")))?;
    let deadline = Instant::now() + limit;
    loop {
        if let Some(exit) = child.try_wait()? {
            if exit.success() {
                return Ok(());
            }
            let mut err = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut err);
            }
            bail!("git {} failed: {}", args.join(" "), err.trim());
        }
        let cancelled = stop.load(Ordering::Relaxed);
        if cancelled || Instant::now() >= deadline {
            interrupt(&mut child);
            if cancelled {
                bail!("cancelled");
            }
            bail!("git {} took longer than {} s", args.join(" "), limit.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stops git and the helpers it started the way Ctrl-C would, so git removes its lock files (a
/// fetch killed outright can leave `refs/…/main.lock` behind, and the next one fails on it), then
/// kills them if they linger.
fn interrupt(child: &mut Child) {
    // The group git leads (see `git_until`).
    #[cfg(unix)]
    let group = {
        let pid = child.id() as libc::pid_t;
        // SAFETY: a plain syscall; git isn't reaped before the last signal, so its pid, the
        // group's id, is still ours.
        move |signal| unsafe { libc::kill(-pid, signal) }
    };
    #[cfg(unix)]
    group(libc::SIGTERM);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    #[cfg(unix)]
    group(libc::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
}

fn git_env(repo: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Reads must never take index.lock: agents may be committing in the same checkout.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .envs(env.iter().copied())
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
            if !line.starts_with("? ") {
                status.tracked_changes += 1;
            }
        }
    }
    status.operation = git_dir(repo).and_then(|dir| operation(&dir));
    if status.branch.is_none() {
        let orphans = git(repo, &["rev-list", "--count", "HEAD", "--not", "--branches", "--remotes", "--tags"]);
        status.detached_commits = orphans.ok().and_then(|n| n.trim().parse().ok()).unwrap_or(1);
    }

    status.remote_url = git(repo, &["remote", "get-url", "origin"]).ok().map(|s| s.trim().to_string());
    status.has_remote = status.remote_url.is_some() || git(repo, &["remote"]).is_ok_and(|out| !out.trim().is_empty());
    status.default_branch = default_branch(repo);
    let in_base = in_default_branch(repo, status.default_branch.as_deref());
    let common = if in_base.is_empty() { None } else { git(repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok().map(|c| PathBuf::from(c.trim())) };
    for line in git(repo, &["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)%09%(upstream:track)%09%(committerdate:unix)%09%(upstream)%09%(objectname)", "refs/heads"])?.lines() {
        let mut parts = line.split('\t');
        let Some(name) = parts.next().filter(|n| !n.is_empty()) else { continue };
        let track = parts.next().unwrap_or_default();
        let (last_commit, upstream) = (parts.next().and_then(|t| t.trim().parse().ok()).unwrap_or(0), parts.next().unwrap_or_default().trim());
        let tip = parts.next().unwrap_or_default().trim();
        // Only the remote branch of its own name says it was pushed: one started from
        // `origin/main` tracks that by git's default.
        let own = upstream.strip_prefix("refs/remotes/").is_some_and(|u| tracks_own_name(name, u));
        let count = |word: &str| if own { track.split_once(word).and_then(|(_, rest)| rest.trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()).unwrap_or(0) } else { 0 };
        // Origin's copy has commits this one lacks (made elsewhere): its work isn't all here, so
        // it's neither empty nor known to be merged.
        let behind_origin = count("behind") > 0 && upstream == format!("refs/remotes/origin/{name}");
        let in_default = in_base.get(name).filter(|_| status.default_branch.as_deref() != Some(name));
        let base = in_default.filter(|_| !behind_origin);
        let empty = base.is_some_and(|base| !committed_on(common.as_deref(), name) && on_first_parent_line(repo, base, tip));
        // Only while it is still where it was made: one moved since (a fetched PR branch
        // fast-forwarded, say) did have commits, made elsewhere.
        let created = if empty { common.as_deref().and_then(|c| std::fs::read_to_string(c.join("logs/refs/heads").join(name)).ok()).and_then(|log| created_at(&log).filter(|(_, at)| *at == tip).map(|(when, _)| when)) } else { None };
        let mut info = BranchInfo {
            created,
            in_default: in_default.is_some(),
            merged: base.is_some() && !empty,
            empty,
            upstream_gone: own && track.contains("gone"),
            ahead: count("ahead"),
            behind: count("behind"),
            last_commit,
            has_upstream: own,
            local_only: false,
        };
        // Not merged into the local default isn't enough: a new branch starts at `origin/main`
        // while the local `main` is behind, with nothing of its own. When git can't tell, it
        // counts as unpushed, to stay on the safe side.
        info.local_only = status.has_remote
            && !info.has_upstream
            && base.is_none()
            && status.default_branch.as_deref() != Some(name)
            && !git(repo, &["rev-list", "--max-count=1", &format!("refs/heads/{name}"), "--not", "--remotes"]).is_ok_and(|out| out.trim().is_empty());
        status.branches.push(name.to_string());
        status.branch_info.insert(name.to_string(), info);
    }
    status.worktrees = worktrees(repo)?;
    for wt in status.worktrees.iter_mut().filter(|w| !w.is_main && !w.missing) {
        wt.dirty_files = git(&wt.path, &["status", "--porcelain", "--untracked-files=normal"]).map(|s| s.lines().count()).unwrap_or(0);
    }
    for at in status.worktrees.iter_mut().filter_map(|w| w.detached_at.as_mut()) {
        if let Ok(tag) = git(repo, &["describe", "--tags", "--exact-match", at.as_str()]) {
            *at = tag.trim().to_string();
        }
    }
    Ok(status)
}

/// Local branches whose commits are all in the default branch, with the tip of the ref that has
/// them: `origin`'s first, as a new branch starts there while the local default may be behind.
fn in_default_branch(repo: &Path, default: Option<&str>) -> HashMap<String, String> {
    let mut found = HashMap::new();
    let Some(default) = default else { return found };
    let bases = [format!("refs/remotes/origin/{default}"), format!("refs/heads/{default}")];
    let tips = git(repo, &["for-each-ref", "--format=%(refname) %(objectname)", &bases[0], &bases[1]]).unwrap_or_default();
    for base in &bases {
        let Some(tip) = tips.lines().find_map(|l| l.strip_prefix(base.as_str())?.strip_prefix(' ')) else { continue };
        let Ok(names) = git(repo, &["for-each-ref", "--merged", tip, "--format=%(refname:short)", "refs/heads"]) else { continue };
        for name in names.lines() {
            found.entry(name.to_string()).or_insert_with(|| tip.to_string());
        }
    }
    found
}

/// Whether anything was ever committed on `branch` in the repository with this common git dir,
/// from its reflog: work that may since have been fast-forwarded into the default branch.
fn committed_on(common: Option<&Path>, branch: &str) -> bool {
    let Some(common) = common else { return false };
    let log = std::fs::read_to_string(common.join("logs/refs/heads").join(branch)).unwrap_or_default();
    log.lines().filter_map(|l| l.split_once('\t')).any(|(_, what)| ["commit", "cherry-pick", "revert"].iter().any(|w| what.starts_with(w)))
}

/// When a branch was created and at which commit, from its reflog (`logs/refs/heads/<branch>`):
/// the first entry, if it is the one that made the branch (from the all-zero commit). Old
/// entries expire, and then nobody knows.
fn created_at(reflog: &str) -> Option<(i64, &str)> {
    let (entry, _) = reflog.lines().next()?.split_once('\t')?;
    let mut parts = entry.split_whitespace();
    if !parts.next()?.bytes().all(|b| b == b'0') {
        return None;
    }
    let at = parts.next()?;
    // `<old> <new> Name <email> <unix> <zone>`: the name may have spaces, the time is second last.
    Some((entry.split_whitespace().rev().nth(1)?.parse().ok()?, at))
}

/// Whether the commit `tip` is one the commit `base` made on its own line (its first parents),
/// rather than one it took in with a merge: then a branch at `tip` never had commits of its own.
/// Commits don't change, so an answer holds until either tip moves: every scan and refresh asks
/// git only about the branches whose tips (or whose default branch) moved since.
fn on_first_parent_line(repo: &Path, base: &str, tip: &str) -> bool {
    static KNOWN: LazyLock<Mutex<HashMap<(String, String), bool>>> = LazyLock::new(Mutex::default);
    let key = (base.to_string(), tip.to_string());
    if let Some(&on) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return on;
    }
    // Walking `base`'s first parents down to the first commit the branch has: on its line, that
    // is the branch's tip itself.
    let Ok(walk) = git(repo, &["rev-list", "--first-parent", "--parents", base, &format!("^{tip}")]) else { return false };
    let on = walk.lines().last().is_none_or(|last| last.split_whitespace().nth(1) == Some(tip));
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if known.len() >= KNOWN_LINES {
        known.clear();
    }
    known.insert(key, on);
    on
}

/// What git is in the middle of in the checkout with this git dir, from the files it keeps
/// meanwhile.
fn operation(git_dir: &Path) -> Option<Operation> {
    const MARKERS: [(&str, &str, Option<&str>); 7] = [
        ("rebase-merge", "a rebase", Some("rebase-merge/head-name")),
        // `git am` keeps its state where `git rebase --apply` does.
        ("rebase-apply/applying", "an am session", None),
        ("rebase-apply", "a rebase", Some("rebase-apply/head-name")),
        ("MERGE_HEAD", "a merge", None),
        ("CHERRY_PICK_HEAD", "a cherry-pick", None),
        ("REVERT_HEAD", "a revert", None),
        ("BISECT_LOG", "a bisect", Some("BISECT_START")),
    ];
    let Some((_, what, branch_file)) = MARKERS.into_iter().find(|(marker, ..)| git_dir.join(marker).exists()) else {
        // Between the picks of a cherry-pick or revert of several commits only the todo list is
        // left, and git still refuses to switch.
        let todo = std::fs::read_to_string(git_dir.join("sequencer/todo")).ok()?;
        let what = if todo.split_whitespace().next()? == "revert" { "a revert" } else { "a cherry-pick" };
        return Some(Operation { what, branch: None });
    };
    let branch = branch_file
        .and_then(|file| std::fs::read_to_string(git_dir.join(file)).ok())
        .map(|name| name.trim().trim_start_matches("refs/heads/").to_string())
        .filter(|name| !name.is_empty());
    Some(Operation { what, branch })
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

/// The worktree among `worktrees` (from [`worktrees`]) that `branch` is checked out in, the main
/// checkout included. One whose folder was deleted by hand holds nothing.
fn worktree_with<'a>(worktrees: &'a [Worktree], branch: &str) -> Option<&'a Worktree> {
    worktrees.iter().find(|w| !w.missing && w.branch.as_deref() == Some(branch))
}

pub fn worktrees(repo: &Path) -> Result<Vec<Worktree>> {
    let mut list = Vec::new();
    let mut current: Option<Worktree> = None;
    let mut head = String::new();
    for line in git(repo, &["worktree", "list", "--porcelain"])?.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            list.extend(current.take());
            current = Some(Worktree { path: PathBuf::from(path), branch: None, is_main: list.is_empty(), dirty_files: 0, missing: false, detached_at: None });
        } else if let Some(wt) = current.as_mut() {
            if let Some(sha) = line.strip_prefix("HEAD ") {
                head = sha.chars().take(7).collect();
            } else if line == "detached" {
                // [`status`] looks for a tag there.
                wt.detached_at = Some(head.clone());
            } else if let Some(branch) = line.strip_prefix("branch ") {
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

/// Something git is in the middle of in a checkout. Switching branches would break into it
/// (git refuses to, except while bisecting).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operation {
    /// "a rebase", "an am session", "a merge", "a cherry-pick", "a revert" or "a bisect".
    pub what: &'static str,
    /// The branch being rebased or bisected.
    pub branch: Option<String>,
}

/// What opening a branch will do (see [`RepoStatus::checkout_plan`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// It's in the main checkout already.
    Current,
    /// Checked out in this linked worktree; git allows a branch in one place only.
    InWorktree(PathBuf),
    /// The main checkout switches to it, carrying untracked files along only with
    /// [`Switching::CarryUntracked`] — unless they'd be overwritten (or ignored ones the branch
    /// tracks): then git refuses and it gets a new worktree after all
    /// ([`NewWorktreeReason::UntrackedInTheWay`]).
    Switch,
    /// The main checkout stays as it is, and the branch gets a worktree of its own.
    NewWorktree(NewWorktreeReason),
}

/// Why a branch opens in a new worktree instead of the main checkout switching to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewWorktreeReason {
    /// Uncommitted changes to tracked files.
    LocalChanges,
    /// A rebase, merge, … is under way ([`Operation::what`]).
    OperationInProgress(&'static str),
    /// It's on a detached HEAD with commits no branch has, which a switch would orphan.
    UnsavedDetachedCommits,
    /// The caller keeps the main checkout as it is: an agent works there.
    MainCheckoutBusy,
    /// This many untracked files would have come along, and nobody said they may.
    UntrackedFiles(usize),
    /// Git refused to switch: untracked or ignored files would have been overwritten.
    UntrackedInTheWay,
}

/// How far [`checkout_branch`] may change the main checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switching {
    /// Switch it when nothing comes along. Untracked files would, so the branch gets a worktree
    /// instead ([`NewWorktreeReason::UntrackedFiles`]): ask the user first.
    IfClean,
    /// Switch it and let untracked files come along: the user agreed.
    CarryUntracked,
    /// Leave it as it is: an agent works there.
    Never,
}

/// Where a new branch started, and how stale the local default branch was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Base {
    /// `origin/main`, the local `main`, or the start point the caller asked for.
    pub name: String,
    /// Commits the local default branch lacks from `origin` (the reason not to start there).
    pub behind: u32,
    /// Why `origin` couldn't be fetched, when the branch started from the local default instead.
    pub fetch_error: Option<String>,
}

/// A branch on disk ([`checkout_branch`]), and where it started if it was just created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub checkout: Checkout,
    pub created: Option<Base>,
}

/// Where a branch should be opened, and what had to happen to get there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Checkout {
    /// The branch is already checked out at this path (main checkout or a worktree).
    AlreadyThere(PathBuf),
    /// The main checkout was switched to the branch.
    Switched(PathBuf),
    /// A new worktree was created for the branch, and why the main checkout didn't switch.
    NewWorktree(PathBuf, NewWorktreeReason),
}

impl Checkout {
    pub fn path(&self) -> &Path {
        match self {
            Checkout::AlreadyThere(p) | Checkout::Switched(p) | Checkout::NewWorktree(p, _) => p,
        }
    }
}

/// Makes `branch` available on disk without ever discarding or stashing work, as
/// [`RepoStatus::checkout_plan`] predicts: reuse where it's checked out, switch the main
/// checkout, or add a sibling worktree at `<repo>.worktrees/<branch>`. A branch that doesn't
/// exist yet starts at `base`, else at the freshly fetched default branch of `origin` (a local
/// `main` is often days behind), and tracks nothing until it's pushed.
pub fn checkout_branch(repo: &Path, branch: &str, switching: Switching, base: Option<&str>) -> Result<Opened> {
    let status = status(repo)?;
    let opened = |checkout| Opened { checkout, created: None };
    let planned = match status.checkout_plan(branch, switching) {
        Plan::Current => return Ok(opened(Checkout::AlreadyThere(repo.to_path_buf()))),
        Plan::InWorktree(path) => return Ok(opened(Checkout::AlreadyThere(path))),
        Plan::Switch => None,
        Plan::NewWorktree(reason) => Some(reason),
    };
    let path = worktree_path(repo, branch);
    // A worktree whose folder was deleted by hand still holds its branch and path in git's
    // records; dropping them loses nothing.
    for stale in status.worktrees.iter().filter(|w| w.missing && (w.branch.as_deref() == Some(branch) || w.path == path)) {
        git(repo, &["worktree", "remove", &stale.path.to_string_lossy()])?;
    }
    let created = (!status.branches.iter().any(|b| b == branch)).then(|| match base {
        Some(base) => Base { name: base.to_string(), behind: 0, fetch_error: None },
        None => fresh_base(repo, &status),
    });
    let new_from = created.as_ref().map(|b| b.name.as_str());
    let reason = match planned {
        Some(reason) => reason,
        None => {
            if switch(repo, branch, new_from)? {
                return Ok(Opened { checkout: Checkout::Switched(repo.to_path_buf()), created });
            }
            NewWorktreeReason::UntrackedInTheWay
        }
    };
    let path_str = path.to_string_lossy();
    match new_from {
        None => git(repo, &["worktree", "add", &path_str, branch])?,
        Some(base) => git(repo, &["worktree", "add", "--no-track", "-b", branch, &path_str, base])?,
    };
    Ok(Opened { checkout: Checkout::NewWorktree(path, reason), created })
}

/// Fetches the default branch from `origin` and picks it, or the local one when that already
/// has everything (or `origin` can't be reached).
fn fresh_base(repo: &Path, status: &RepoStatus) -> Base {
    let Some(default) = status.default_branch.clone() else { return Base { name: "HEAD".into(), behind: 0, fetch_error: None } };
    let remote = format!("origin/{default}");
    // Some never keep a local default branch: then origin's, as last fetched, is all there is.
    let has_local = status.branches.contains(&default);
    let local = Base { name: if has_local { default.clone() } else { remote.clone() }, behind: 0, fetch_error: None };
    if status.remote_url.is_none() {
        return local;
    }
    if let Err(err) = git_within(repo, &["fetch", "--quiet", "origin", &default], Duration::from_secs(15)) {
        return Base { fetch_error: Some(format!("{err:#}")), ..local };
    }
    if !has_local {
        return local;
    }
    let Ok(counts) = git(repo, &["rev-list", "--left-right", "--count", &format!("{default}...{remote}")]) else { return local };
    let mut counts = counts.split_whitespace().map(|n| n.parse::<u32>().unwrap_or(0));
    let (ahead, behind) = (counts.next().unwrap_or(0), counts.next().unwrap_or(0));
    // Commits only the local default has would otherwise be left out of the branch.
    if behind == 0 && ahead > 0 { local } else { Base { name: remote, behind, fetch_error: None } }
}

/// Switches the main checkout to `branch`, created from `new_from` if given. Ignored files the
/// branch tracks (`.env`, local config) are never overwritten: `Ok(false)` when git refuses
/// because untracked or ignored files are in the way, which leaves everything as it was. Any
/// other failure (a lock, a hook) is an error.
fn switch(repo: &Path, branch: &str, new_from: Option<&str>) -> Result<bool> {
    let head = || git_dir(repo).and_then(|dir| std::fs::read_to_string(dir.join("HEAD")).ok());
    let before = head();
    let mut args = vec!["switch", "--no-overwrite-ignore"];
    match new_from {
        Some(base) => args.extend(["--no-track", "-c", branch, base]),
        None => args.push(branch),
    }
    // English messages, to tell that refusal apart.
    let Err(err) = git_env(repo, &args, &[("LC_ALL", "C")]) else { return Ok(true) };
    let message = err.to_string();
    let in_the_way = message.contains("untracked working tree files would be") || message.contains("would lose untracked files");
    if in_the_way && head() == before { Ok(false) } else { Err(err) }
}

/// What [`stash_and_switch`] says on its stash; git adds the branch: `On SHOP-142: …`.
const LEFT_HERE: &str = "Ultira: changes left here when switching branch";

/// Stashes the main checkout's changes, untracked files included, and switches it to `branch`
/// (a new one starts like in [`checkout_branch`]). The stash stays with the branch it was made
/// on: [`left_stash`] finds it once you're back. When git can't switch after all, the changes go
/// back where they were.
pub fn stash_and_switch(repo: &Path, branch: &str) -> Result<Opened> {
    let status = status(repo)?;
    if let Some(op) = &status.operation {
        bail!("it's in the middle of {}", op.what);
    }
    let Some(from) = status.branch.as_deref() else { bail!("it's on a detached HEAD, where a stash has no branch to come back to") };
    if from == branch {
        return Ok(Opened { checkout: Checkout::AlreadyThere(repo.to_path_buf()), created: None });
    }
    if let Some(wt) = status.worktree_for(branch) {
        return Ok(Opened { checkout: Checkout::AlreadyThere(wt.path.clone()), created: None });
    }
    let created = (!status.branches.iter().any(|b| b == branch)).then(|| fresh_base(repo, &status));
    let newest = || git(repo, &["rev-parse", "--verify", "--quiet", "refs/stash"]).ok().map(|sha| sha.trim().to_string());
    let before = newest();
    git(repo, &["stash", "push", "--quiet", "--include-untracked", "--message", LEFT_HERE])?;
    // Nothing was left to put aside (committed since you were asked): any stash there is yours.
    let stash = newest().filter(|now| before.as_ref() != Some(now));
    match switch(repo, branch, created.as_ref().map(|b| b.name.as_str())) {
        Ok(true) => Ok(Opened { checkout: Checkout::Switched(repo.to_path_buf()), created }),
        refused => {
            let why = refused.err().unwrap_or_else(|| anyhow::anyhow!("ignored files the branch tracks are in the way"));
            let Some(stash) = stash else { return Err(why) };
            restore_stash(repo, &stash, from).context("the switch failed, and your changes are still stashed")?;
            Err(why.context("your changes are back where they were"))
        }
    }
}

/// The stash [`stash_and_switch`] left on `branch`, newest first, as its commit.
pub fn left_stash(repo: &Path, branch: &str) -> Option<String> {
    let subject = format!("On {branch}: {LEFT_HERE}");
    let list = git(repo, &["stash", "list", "--format=%H%x09%gs"]).ok()?;
    list.lines().filter_map(|l| l.split_once('\t')).find(|(_, s)| *s == subject).map(|(sha, _)| sha.to_string())
}

/// Puts the changes of `stash` (a stash commit) back into the main checkout, staged ones staged,
/// and drops it: only while it's on `branch`, where they were left, never on a branch switched to
/// since. Git refuses rather than overwrite changes made meanwhile; the stash stays then.
pub fn restore_stash(repo: &Path, stash: &str, branch: &str) -> Result<()> {
    let on = head_branch(repo);
    if on.as_deref() != Some(branch) {
        bail!("the checkout is on {} now, not {branch}", on.as_deref().unwrap_or("a detached HEAD"));
    }
    if let Err(err) = git_env(repo, &["stash", "apply", "--quiet", "--index", stash], &[("LC_ALL", "C")]) {
        // Only when nothing was applied: what's staged no longer applies, the changes still do.
        if !err.to_string().contains("Try without --index") {
            return Err(err);
        }
        git(repo, &["stash", "apply", "--quiet", stash])?;
    }
    let list = git(repo, &["stash", "list", "--format=%H"])?;
    if let Some(n) = list.lines().position(|sha| sha == stash) {
        git(repo, &["stash", "drop", "--quiet", &format!("stash@{{{n}}}")])?;
    }
    Ok(())
}

/// A checkout of `branch` for an AI agent: wherever it is already checked out, else a new
/// sibling worktree (a new branch starting at `base`, see [`checkout_branch`]). It never
/// switches the main checkout, so an agent can't pull the branch out from under you or another
/// agent.
pub fn agent_worktree(repo: &Path, branch: &str, base: Option<&str>) -> Result<Opened> {
    checkout_branch(repo, branch, Switching::Never, base)
}

/// A checkout of someone else's pushed `branch` to review it: fetched from `origin` first, a new
/// local branch tracks it, and it opens wherever it is checked out already, else in a new
/// worktree. Like [`agent_worktree`] it never switches the main checkout: your own work stays put.
/// An earlier review checkout is fast-forwarded to what was pushed since, so you never review
/// stale code; one with commits of its own, changes or ignored files in the way, or an agent
/// working in it (`held`: the folders agents work in) is left as it is.
pub fn review_worktree(repo: &Path, branch: &str, held: &[PathBuf]) -> Result<Opened> {
    let tracking = format!("refs/remotes/origin/{branch}");
    git_within(repo, &["fetch", "--quiet", "origin", &format!("+refs/heads/{branch}:{tracking}")], Duration::from_secs(30))?;
    if git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_err() {
        git(repo, &["branch", "--quiet", "--track", branch, &format!("origin/{branch}")])?;
    }
    let opened = checkout_branch(repo, branch, Switching::Never, None)?;
    let path = opened.checkout.path();
    if path != repo && !held.iter().any(|cwd| cwd.starts_with(path)) {
        let _ = git(path, &["merge", "--ff-only", "--no-overwrite-ignore", "--quiet", &tracking]);
    }
    Ok(opened)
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
/// With `and_branch`, also deletes its branch if fully merged ([`delete_branch`]); returns
/// whether the branch was deleted.
pub fn remove_worktree(repo: &Path, path: &Path, and_branch: bool) -> Result<bool> {
    let wt = worktrees(repo)?.into_iter().find(|w| w.path == path && !w.is_main).context("not a linked worktree of this repository")?;
    let branch = wt.branch;
    // Folder already deleted: nothing left to lose, only git's bookkeeping to drop.
    if wt.missing && !path.exists() {
        git(repo, &["worktree", "remove", &path.to_string_lossy()])?;
        return Ok(and_branch && branch.is_some_and(|b| delete_branch(repo, &b).is_ok()));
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
    Ok(and_branch && branch.is_some_and(|b| delete_branch(repo, &b).is_ok()))
}

/// A branch [`delete_branch`] deleted, with what it takes to bring it back as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedBranch {
    pub name: String,
    /// The commit it pointed at.
    pub tip: String,
    /// Its `remote` and `merge` settings, so a restored branch tracks what it tracked.
    upstream: Option<(String, String)>,
}

/// Deletes `branch` only when the default branch (local or `origin`'s) or HEAD has all its
/// commits, so no commit gets lost. `git branch -d` alone compares with HEAD once the upstream is
/// gone, so the same merged branch would go or stay depending on what the main checkout is on.
/// Git itself refuses a branch that is checked out somewhere.
pub fn delete_branch(repo: &Path, branch: &str) -> Result<DeletedBranch> {
    delete_landed_branch(repo, branch, None)
}

/// [`delete_branch`], also when the branch's commits landed through the pull request whose last
/// commit was `merged_head`: a squash or rebase merge leaves them out of the default branch as
/// they are. Every commit of the branch must be in that pull request.
pub fn delete_merged_branch(repo: &Path, branch: &str, merged_head: &str) -> Result<DeletedBranch> {
    delete_landed_branch(repo, branch, Some(merged_head))
}

fn delete_landed_branch(repo: &Path, branch: &str, merged_head: Option<&str>) -> Result<DeletedBranch> {
    let default = default_branch(repo);
    if default.as_deref() == Some(branch) {
        bail!("{branch} is the default branch");
    }
    // Full ref names: a tag called like the branch (or like the default branch) must not
    // stand in for it.
    let tip = git(repo, &["rev-parse", &format!("refs/heads/{branch}")])?.trim().to_string();
    let merged = merged_head.filter(|head| is_commit_id(head)).map(str::to_string);
    let mut bases = ["HEAD".to_string()].into_iter().chain(default.iter().flat_map(|d| [format!("refs/heads/{d}"), format!("refs/remotes/origin/{d}")])).chain(merged);
    if !bases.any(|base| git(repo, &["merge-base", "--is-ancestor", &tip, &base]).is_ok()) {
        let or_pull_request = if merged_head.is_some() { " or the merged pull request" } else { "" };
        bail!("it has commits that aren't in {}{or_pull_request}", default.as_deref().unwrap_or("HEAD"));
    }
    let config = |key: &str| git(repo, &["config", "--get", &format!("branch.{branch}.{key}")]).ok().map(|v| v.trim().to_string());
    let upstream = config("remote").zip(config("merge"));
    git(repo, &["branch", "-D", branch])?;
    Ok(DeletedBranch { name: branch.to_string(), tip, upstream })
}

/// Brings back a branch [`delete_branch`] deleted, at its commit and tracking what it tracked.
pub fn restore_branch(repo: &Path, deleted: &DeletedBranch) -> Result<()> {
    git(repo, &["branch", &deleted.name, &deleted.tip])?;
    if let Some((remote, merge)) = &deleted.upstream {
        git(repo, &["config", &format!("branch.{}.remote", deleted.name), remote])?;
        git(repo, &["config", &format!("branch.{}.merge", deleted.name), merge])?;
    }
    Ok(())
}

/// Why [`RepoStatus::merged_branches`] leaves alone a branch whose commits are all in the
/// default branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// The main checkout has it, or is rebasing or bisecting it.
    CheckedOut,
    /// A linked worktree has it; `missing`: one whose folder was deleted by hand, which git still
    /// counts until the worktree is removed.
    InWorktree { missing: bool },
    /// Its copy on origin has commits it lacks, made elsewhere since: not all its work is in.
    Behind,
    /// No commits of its own, like one just created for a ticket or an agent: there was no work
    /// to land.
    Empty,
}

/// Whether every commit of `rev` is in the default branch, local or `origin`'s, or in
/// `merged_head` (see [`delete_merged_branch`]): deleting it loses nothing.
pub fn landed(repo: &Path, rev: &str, merged_head: Option<&str>) -> bool {
    let Ok(tip) = git(repo, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")]) else { return false };
    let default = default_branch(repo);
    let merged = merged_head.filter(|head| is_commit_id(head)).map(str::to_string);
    let mut bases = default.iter().flat_map(|d| [format!("refs/heads/{d}"), format!("refs/remotes/origin/{d}")]).chain(merged);
    bases.any(|base| git(repo, &["merge-base", "--is-ancestor", tip.trim(), &base]).is_ok())
}

/// A commit id as providers send it (full or abbreviated), never an option or an expression.
fn is_commit_id(text: &str) -> bool {
    (7..=64).contains(&text.len()) && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Where `origin`'s `branch` was at the last fetch, if origin had it then.
pub fn remote_tip(repo: &Path, branch: &str) -> Option<String> {
    git(repo, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/origin/{branch}")]).ok().map(|sha| sha.trim().to_string())
}

/// Deletes `branch` on `origin`, only while it is still at `expected` (where the last fetch saw
/// it): commits pushed to it since keep it there. `false`: origin had deleted it meanwhile (a
/// provider that deletes merged branches a moment after the merge), which the lease refuses too.
pub fn delete_remote_branch(repo: &Path, branch: &str, expected: &str) -> Result<bool> {
    let lease = format!("--force-with-lease=refs/heads/{branch}:{expected}");
    match git_within(repo, &["push", "--quiet", &lease, "--delete", "origin", &format!("refs/heads/{branch}")], Duration::from_secs(30)) {
        Ok(()) => Ok(true),
        Err(err) if err.to_string().contains("stale info") => {
            fetch(repo)?;
            if remote_tip(repo, branch).is_some() { bail!("commits were pushed to it since Ultira looked") } else { Ok(false) }
        }
        Err(err) => Err(err),
    }
}

/// Switches the main checkout from `branch` to the default branch, so `branch` can be deleted:
/// only while nothing is uncommitted or under way there, so no work comes along or is in the
/// way. Returns the branch it switched to, `None` when it wasn't on `branch` (any more).
pub fn leave_branch(repo: &Path, branch: &str) -> Result<Option<String>> {
    let status = status(repo)?;
    if status.branch.as_deref() != Some(branch) {
        return Ok(None);
    }
    if let Some(op) = &status.operation {
        bail!("it's in the middle of {}", op.what);
    }
    if status.dirty_files > 0 {
        bail!("it has {} uncommitted or untracked file(s)", status.dirty_files);
    }
    let Some(default) = status.default_branch.filter(|d| d != branch) else { bail!("there is no default branch to switch to") };
    if !switch(repo, &default, None)? {
        bail!("ignored files {default} tracks are in the way");
    }
    Ok(Some(default))
}

/// Fetches `origin` and forgets its deleted branches, so behind counts and "gone" branches are
/// current.
pub fn fetch(repo: &Path) -> Result<()> {
    fetch_until(repo, &AtomicBool::new(false))
}

/// [`fetch`] that stops as soon as `stop` is set: one of many fetches the user cancelled.
pub fn fetch_until(repo: &Path, stop: &AtomicBool) -> Result<()> {
    git_until(repo, &["fetch", "--quiet", "--prune", "origin"], Duration::from_secs(30), stop)
}

/// What a pull would do to the main checkout's branch, as of the last fetch ([`pull_plan`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullPlan {
    /// Nothing new upstream; `ahead`: commits of its own waiting to be pushed.
    UpToDate { ahead: u32 },
    /// [`fast_forward`] brings in this many commits.
    FastForward(u32),
    /// It stays as it is, and why.
    Blocked(PullBlocker),
}

/// Why [`pull_plan`] leaves the main checkout alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullBlocker {
    /// A rebase, merge, … is under way ([`Operation::what`]).
    Operation(&'static str),
    Detached,
    /// The branch tracks no remote branch.
    NoUpstream,
    /// Its remote branch was deleted.
    UpstreamGone,
    /// This many changed or untracked files: the new commits would land among them.
    Changes(usize),
    /// Commits of its own and new ones upstream: only a merge or a rebase joins them.
    Diverged { ahead: u32, behind: u32 },
}

/// Whether the main checkout's branch can take its upstream's new commits (as last fetched) by
/// a fast-forward that disturbs nothing: not while git is in the middle of something, with
/// changes or untracked files around, or with commits of its own. Never touches the network.
pub fn pull_plan(repo: &Path) -> Result<PullPlan> {
    let (mut detached, mut upstream, mut counts, mut changes) = (false, false, None, 0);
    for line in git(repo, &["status", "--porcelain=v2", "--branch", "--untracked-files=normal"])?.lines() {
        if let Some(head) = line.strip_prefix("# branch.head ") {
            detached = head == "(detached)";
        } else if line.starts_with("# branch.upstream ") {
            upstream = true;
        } else if let Some(ab) = line.strip_prefix("# branch.ab ") {
            let mut n = ab.split_whitespace().map(|n| n.trim_start_matches(['+', '-']).parse::<u32>().unwrap_or(0));
            counts = Some((n.next().unwrap_or(0), n.next().unwrap_or(0)));
        } else if !line.starts_with('#') && !line.is_empty() {
            changes += 1;
        }
    }
    let blocker = match (git_dir(repo).and_then(|dir| operation(&dir)), counts) {
        (Some(op), _) => PullBlocker::Operation(op.what),
        _ if detached => PullBlocker::Detached,
        _ if !upstream => PullBlocker::NoUpstream,
        // Git leaves the counts out when the upstream is gone.
        (None, None) => PullBlocker::UpstreamGone,
        (None, Some((ahead, 0))) => return Ok(PullPlan::UpToDate { ahead }),
        _ if changes > 0 => PullBlocker::Changes(changes),
        (None, Some((ahead, behind))) if ahead > 0 => PullBlocker::Diverged { ahead, behind },
        (None, Some((_, behind))) => return Ok(PullPlan::FastForward(behind)),
    };
    Ok(PullPlan::Blocked(blocker))
}

/// Fetches, then fast-forwards the main checkout's branch to its upstream ([`fast_forward`]).
/// Returns how many commits came in.
pub fn pull(repo: &Path) -> Result<u32> {
    fetch(repo)?;
    fast_forward(repo)
}

/// Fast-forwards the main checkout's branch to its upstream as last fetched: never a merge
/// commit or a rebase, and git refuses rather than touch local changes or overwrite ignored files
/// the upstream now tracks (`.env`, local config). Returns how many commits came in.
pub fn fast_forward(repo: &Path) -> Result<u32> {
    let before = git(repo, &["rev-parse", "HEAD"])?;
    // English messages, to tell that refusal apart.
    if let Err(err) = git_env(repo, &["merge", "--ff-only", "--no-overwrite-ignore", "--quiet", "@{upstream}"], &[("LC_ALL", "C")]) {
        let message = err.to_string();
        let files: Vec<&str> = message.lines().filter(|l| l.starts_with('\t')).map(str::trim).collect();
        if message.contains("would be overwritten by merge") && !files.is_empty() {
            bail!("the upstream now tracks files you have untracked or ignored here: {}", files.join(", "));
        }
        return Err(err);
    }
    let count = git(repo, &["rev-list", "--count", &format!("{}..HEAD", before.trim())])?;
    Ok(count.trim().parse().unwrap_or(0))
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

/// Commits on `branch` that `target` lacks: what a pull request into `target` would show, from
/// this copy of the branch or origin's (committed on elsewhere). Compared with `origin`'s
/// `target` when there is one, as the pull request will be.
pub fn ahead_of(repo: &Path, branch: &str, target: &str) -> Result<u32> {
    let exists = |name: &str| git(repo, &["rev-parse", "--verify", "--quiet", name]).is_ok();
    let remote = format!("refs/remotes/origin/{target}");
    let base = if exists(&remote) { remote } else { format!("refs/heads/{target}") };
    let (local, pushed) = (format!("refs/heads/{branch}"), format!("refs/remotes/origin/{branch}"));
    let tips = if exists(&pushed) { vec![local.as_str(), pushed.as_str()] } else { vec![local.as_str()] };
    let count = git(repo, &[&["rev-list", "--count"], tips.as_slice(), &["--not", &base]].concat())?;
    Ok(count.trim().parse()?)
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
    let head = std::fs::read_to_string(git_dir(path)?.join("HEAD")).ok()?;
    head.trim().strip_prefix("ref: refs/heads/").map(str::to_string)
}

/// The git dir of the repository or worktree containing `path`, found without running git.
fn git_dir(path: &Path) -> Option<PathBuf> {
    let dot_git = path.ancestors().map(|dir| dir.join(".git")).find(|g| g.exists())?;
    if !dot_git.is_file() {
        return Some(dot_git);
    }
    // In a linked worktree or a submodule `.git` is a file pointing at the real git dir.
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = PathBuf::from(text.strip_prefix("gitdir:")?.trim());
    Some(if target.is_absolute() { target } else { dot_git.parent()?.join(target) })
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

/// Where a Jira-style key (`ABC-123`, `MY_PROJ-2`) that starts at byte `start` of `text` ends:
/// a capital not right after a letter or digit, at least one more capital, digit or `_`, a dash,
/// and digits not followed by a letter or digit. Whether such a project exists (`UTF-8` and
/// `SHA-256` look the same) is the caller's question.
pub fn key_at(text: &str, start: usize) -> Option<usize> {
    let b = text.as_bytes();
    let word = |i: usize| b.get(i).is_some_and(u8::is_ascii_alphanumeric);
    if !b.get(start)?.is_ascii_uppercase() || (start > 0 && word(start - 1)) {
        return None;
    }
    let mut dash = start + 1;
    while b.get(dash).is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_') {
        dash += 1;
    }
    let mut end = dash + 1;
    while b.get(end).is_some_and(u8::is_ascii_digit) {
        end += 1;
    }
    (dash - start >= 2 && b.get(dash) == Some(&b'-') && end > dash + 1 && !word(end)).then_some(end)
}

/// Every Jira-style key in `text` (see [`key_at`]), by byte range, in order.
pub fn issue_keys(text: &str) -> Vec<std::ops::Range<usize>> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < text.len() {
        match key_at(text, i) {
            Some(end) => {
                found.push(i..end);
                i = end;
            }
            None => i += 1,
        }
    }
    found
}

/// Whether git accepts `name` for a new branch (`git check-ref-format --branch`, without
/// running git): no spaces, control characters, `..`, `@{`, `~^:?*[\`, empty or dot-led
/// components, a leading `-`, or `HEAD`.
pub fn valid_branch_name(name: &str) -> bool {
    let bad_char = |c: char| c.is_ascii_control() || c == ' ' || "~^:?*[\\".contains(c);
    !name.is_empty()
        && name != "@"
        && name != "HEAD"
        && !name.starts_with('-')
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name.chars().any(bad_char)
        && name.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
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

    fn commit(dir: &Path, message: &str) {
        sh(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", message]);
    }

    #[test]
    fn agent_worktree_never_switches_and_exclude_is_idempotent() {
        let (_tmp, repo) = fixture();
        let before = head_branch(&repo);
        let first = agent_worktree(&repo, "ABC-9-agent", None).unwrap().checkout;
        assert!(matches!(first, Checkout::NewWorktree(..)));
        assert_eq!(head_branch(&repo), before, "main checkout untouched");
        assert!(matches!(agent_worktree(&repo, "ABC-9-agent", None).unwrap().checkout, Checkout::AlreadyThere(p) if p == first.path()));
        exclude(first.path(), ".ultira/").unwrap();
        exclude(&repo, ".ultira/").unwrap();
        let text = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
        assert_eq!(text.lines().filter(|l| *l == ".ultira/").count(), 1);
    }

    #[test]
    fn review_worktree_tracks_the_pushed_branch() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["clone", "-q", "--bare", repo.to_str().unwrap(), origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        let other = tmp.path().join("other");
        sh(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
        sh(&other, &["switch", "-q", "-c", "PAY-305-tz"]);
        commit(&other, "PAY-305 local dates");
        sh(&other, &["push", "-q", "origin", "PAY-305-tz"]);

        let opened = review_worktree(&repo, "PAY-305-tz", &[]).unwrap();
        assert!(matches!(opened.checkout, Checkout::NewWorktree(..)), "{opened:?}");
        assert_eq!(opened.created, None, "the pushed branch, not a new one from main");
        assert_eq!(head_branch(&repo).as_deref(), Some("main"), "main checkout untouched");
        assert_eq!(upstream(&repo, "PAY-305-tz").as_deref(), Some("origin/PAY-305-tz"));
        let log = git(opened.checkout.path(), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log.trim(), "PAY-305 local dates");
        assert!(matches!(review_worktree(&repo, "PAY-305-tz", &[]).unwrap().checkout, Checkout::AlreadyThere(p) if p == opened.checkout.path()));

        commit(&other, "PAY-305 DST test");
        sh(&other, &["push", "-q", "origin", "PAY-305-tz"]);
        review_worktree(&repo, "PAY-305-tz", &[]).unwrap();
        let log = git(opened.checkout.path(), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log.trim(), "PAY-305 DST test", "a second look sees what was pushed since");
        commit(&other, "PAY-305 while an agent works");
        sh(&other, &["push", "-q", "origin", "PAY-305-tz"]);
        review_worktree(&repo, "PAY-305-tz", &[opened.checkout.path().join("src")]).unwrap();
        let log = git(opened.checkout.path(), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log.trim(), "PAY-305 DST test", "an agent works there: its files don't change under it");
        commit(opened.checkout.path(), "my local fixup");
        commit(&other, "PAY-305 more");
        sh(&other, &["push", "-q", "origin", "PAY-305-tz"]);
        review_worktree(&repo, "PAY-305-tz", &[]).unwrap();
        let log = git(opened.checkout.path(), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log.trim(), "my local fixup", "diverged: your commit stays, nothing is merged");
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
        let repo = dunce::canonicalize(repo).unwrap(); // no \\?\ prefix on Windows, which git rejects
        sh(&repo, &["init", "-q", "-b", "main"]);
        // Git for Windows defaults to autocrlf: files would come back from a stash with \r\n.
        sh(&repo, &["config", "core.autocrlf", "false"]);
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
    fn finds_keys_in_text() {
        let keys = |text: &str| issue_keys(text).into_iter().map(|r| text[r].to_string()).collect::<Vec<_>>();
        assert_eq!(keys("alignment/FFMTF-2065"), ["FFMTF-2065"]);
        assert_eq!(keys("Alignment/FFMTF-2065: see PAY-1, MY_PROJ-22 and https://x.atlassian.net/browse/OPS-9?x=1"), ["FFMTF-2065", "PAY-1", "MY_PROJ-22", "OPS-9"]);
        // Look-alikes are keys by shape; the project list rules them out.
        assert_eq!(keys("UTF-8 and SHA-256"), ["UTF-8", "SHA-256"]);
        assert!(keys("xPAY-1 PAY-1a pay-1 P-1 PAY- PAY-x").is_empty());
        assert_eq!(keys("PAY-1.5"), ["PAY-1"]);
        assert_eq!(key_at("ABC-12x", 0), None);
        assert_eq!(key_at("é ABC-12", 3), Some(9));
    }

    #[test]
    fn branch_names_agree_with_git() {
        let names = [
            "PAY-330-refund-api", "feature/PAY-330", "a.b", "fix/x_y-1", "", "-x", "a b", "a..b", "a/.b", "a/b.lock", "a//b", "a/", "a.", "a@{b", "a~1", "a:b", "a?", "a*",
            "a[b", "a\\b", "a\tb", "HEAD",
        ];
        for name in names {
            let git = Command::new("git").args(["check-ref-format", "--branch", name]).output().unwrap().status.success();
            assert_eq!(valid_branch_name(name), git, "{name:?}");
        }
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
        commit(&repo, "one");
        commit(&repo, "two");
        let info = &status(&repo).unwrap().branch_info["ABC-1"];
        assert_eq!((info.ahead, info.behind, info.has_upstream), (2, 0, true));
        assert_eq!(unpushed_commits(&repo).iter().map(|c| c.split_once(' ').unwrap().1).collect::<Vec<_>>(), ["two", "one"]);
        assert_eq!(changed_files(&repo).unwrap(), Vec::<String>::new());
        std::fs::write(repo.join("notes.md"), "x").unwrap();
        assert_eq!(changed_files(&repo).unwrap(), ["?? notes.md"]);
        // Never pushed: everything no remote branch has.
        sh(&repo, &["switch", "-q", "-c", "ABC-2"]);
        commit(&repo, "three");
        assert_eq!(unpushed_commits(&repo).iter().map(|c| c.split_once(' ').unwrap().1).collect::<Vec<_>>(), ["three", "two", "one"]);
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
        let wt = agent_worktree(&repo, "ABC-3-done", None).unwrap().checkout.path().to_path_buf();
        let st = status(&repo).unwrap();
        // Created from main with no own commits: empty, not merged.
        assert!(st.branch_info["ABC-3-done"].empty && !st.branch_info["ABC-3-done"].merged);
        assert!(!st.branch_info["main"].merged && !st.branch_info["main"].empty, "the default branch itself is neither");
        std::fs::write(wt.join("wip.txt"), "x").unwrap();
        assert_eq!(status(&repo).unwrap().worktrees.iter().find(|w| w.path == wt).unwrap().dirty_files, 1);
        assert!(remove_worktree(&repo, &wt, true).is_err(), "dirty worktree is kept");
        std::fs::remove_file(wt.join("wip.txt")).unwrap();
        assert!(remove_worktree(&repo, &wt, true).unwrap());
        assert!(!status(&repo).unwrap().branches.contains(&"ABC-3-done".to_string()));
        assert!(remove_worktree(&repo, &repo, false).is_err(), "the main checkout is never removed");
        assert!(!st.branch_info["ABC-3-done"].has_upstream);
    }

    #[test]
    fn an_empty_branch_knows_when_it_was_made() {
        let (_tmp, repo) = fixture();
        let before = now_secs();
        sh(&repo, &["worktree", "add", "-q", "-b", "ABC-1-agent", repo.with_file_name("wt").to_str().unwrap(), "main"]);
        sh(&repo, &["switch", "-q", "-c", "ABC-2-work"]);
        commit(&repo, "ABC-2 work");
        sh(&repo, &["switch", "-q", "main"]);
        let st = status(&repo).unwrap();
        let created = st.branch_info["ABC-1-agent"].created.expect("from its reflog");
        assert!(st.branch_info["ABC-1-agent"].empty && (before - 5..=now_secs() + 5).contains(&created), "{created}");
        assert_eq!(st.branch_info["ABC-2-work"].created, None, "has commits of its own: its last commit says how old it is");
    }

    fn now_secs() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
    }

    #[test]
    fn reads_creation_from_the_first_reflog_entry_only() {
        let zero = "0".repeat(40);
        let log = format!("{zero} 21398dd Dana Q. Doe <d@x> 1794533606 +0100\tbranch: Created from main\n21398dd 10c711f t <t@t> 1794533700 +0100\tcommit: x\n");
        assert_eq!(created_at(&log), Some((1794533606, "21398dd")));
        assert_eq!(created_at("21398dd 10c711f t <t@t> 1794533700 +0100\tcommit: x\n"), None, "expired: the first entry isn't the creation");
        assert_eq!(created_at(""), None);
    }

    #[test]
    fn a_branch_moved_since_it_was_made_is_never_said_to_be_new() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        // A teammate's PR branch, made here before their commit came in, then merged by
        // fast-forward: git counts it as empty, but it did have a commit.
        sh(&repo, &["branch", "-q", "PAY-7", "main"]);
        sh(&repo, &["switch", "-q", "-c", "theirs"]);
        commit(&repo, "PAY-7 theirs");
        sh(&repo, &["push", "-q", "origin", "theirs:PAY-7"]);
        sh(&repo, &["switch", "-q", "main"]);
        sh(&repo, &["branch", "-q", "-D", "theirs"]);
        sh(&repo, &["branch", "-q", "-f", "--track", "PAY-7", "origin/PAY-7"]);
        sh(&repo, &["merge", "-q", "--ff-only", "origin/PAY-7"]);
        sh(&repo, &["push", "-q", "origin", "main"]);
        let info = &status(&repo).unwrap().branch_info["PAY-7"];
        assert_eq!((info.empty, info.created), (true, None), "moved since it was made: not \"no commits yet\"");
    }

    #[test]
    fn tells_never_pushed_from_in_sync_and_gone() {
        let own = |lines: &[&str]| {
            let status = lines.join("\n");
            let header = branch_header(&status);
            (header.head.map(str::to_string), header.own)
        };
        assert_eq!(own(&["# branch.oid abc", "# branch.head PAY-1"]), (Some("PAY-1".into()), None));
        assert_eq!(own(&["# branch.head PAY-1", "# branch.upstream origin/PAY-1", "# branch.ab +0 -0"]).1, Some(Some((0, 0))));
        assert_eq!(own(&["# branch.head PAY-1", "# branch.upstream origin/PAY-1", "# branch.ab +2 -1", "1 .M N... a b c d e f x"]).1, Some(Some((2, 1))));
        assert_eq!(own(&["# branch.head PAY-1", "# branch.upstream origin/PAY-1"]).1, Some(None), "gone");
        assert_eq!(own(&["# branch.oid abc", "# branch.head (detached)"]), (None, None));
        // Started from origin/main, which git tracks by default: never pushed itself.
        assert_eq!(own(&["# branch.head PAY-1", "# branch.upstream origin/main", "# branch.ab +0 -0"]).1, None);
        assert_eq!(own(&["# branch.head feature/x", "# branch.upstream origin/feature/x", "# branch.ab +0 -0"]).1, Some(Some((0, 0))));
        assert!(!tracks_own_name("x", "main") && !tracks_own_name("x", "/x") && !tracks_own_name("PAY-1", "origin/APAY-1"));
    }

    #[test]
    fn reads_what_the_remotes_have_of_a_branch() {
        let refs = "refs/heads/main \nrefs/remotes/fork/PAY-1 \nrefs/remotes/origin/HEAD refs/remotes/origin/trunk\nrefs/remotes/origin/PAY-1 \nrefs/remotes/origin/main \n";
        assert_eq!(remote_refs(refs, "PAY-1"), RemoteRefs { pushed_as: Some("origin/PAY-1".into()), default: Some("trunk".into()) });
        assert_eq!(remote_refs("refs/heads/develop \nrefs/heads/master \n", "PAY-2"), RemoteRefs { pushed_as: None, default: Some("master".into()) });
    }

    #[test]
    fn upstream_state_of_real_checkouts() {
        let (tmp, repo) = fixture();
        assert_eq!(upstream_state(&repo), Some(Upstream::NoRemote));
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        assert_eq!(upstream_state(&repo), Some(Upstream::Tracking { ahead: 0, behind: 0 }));
        sh(&repo, &["switch", "-q", "-c", "PAY-1-new"]);
        assert_eq!(upstream_state(&repo), Some(Upstream::NeverPushed), "a fresh branch, never pushed");
        assert_eq!(quick_status(&repo), Some((0, None)), "nothing to push");
        commit(&repo, "PAY-1 work");
        assert_eq!(quick_status(&repo), Some((0, Some(1))), "never pushed, one commit of its own");
        // Pushed by hand without -u: on the server, though it tracks nothing.
        sh(&repo, &["push", "-q", "origin", "PAY-1-new"]);
        assert_eq!(upstream_state(&repo), Some(Upstream::Untracked("origin/PAY-1-new".into())));
        assert_eq!((unpushed_commits(&repo), quick_status(&repo)), (Vec::<String>::new(), Some((0, None))));
        sh(&repo, &["branch", "-q", "--set-upstream-to", "origin/PAY-1-new"]);
        sh(&repo, &["push", "-q", "origin", "--delete", "PAY-1-new"]);
        sh(&repo, &["fetch", "-q", "--prune", "origin"]);
        assert_eq!(upstream_state(&repo), Some(Upstream::Gone));
        // Started from origin/main, so git tracks that: not pushed under its own name.
        sh(&repo, &["switch", "-q", "-c", "PAY-2", "origin/main"]);
        assert_eq!(upstream_state(&repo), Some(Upstream::NeverPushed));
        assert_eq!(quick_status(&repo), Some((0, None)));
        assert!(!status(&repo).unwrap().branch_info["PAY-2"].has_upstream);
        // Local main ahead of origin: a new branch from it has none of its own.
        sh(&repo, &["switch", "-q", "main"]);
        commit(&repo, "only on this machine");
        sh(&repo, &["switch", "-q", "-c", "PAY-3"]);
        assert_eq!((upstream_state(&repo), unpushed_commits(&repo)), (Some(Upstream::NeverPushed), Vec::<String>::new()));
    }

    #[test]
    fn a_stale_branch_on_a_remote_not_named_origin_still_has_unpushed_commits() {
        let (tmp, repo) = fixture();
        let github = tmp.path().join("github.git");
        sh(tmp.path(), &["init", "-q", "--bare", github.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "github", github.to_str().unwrap()]);
        sh(&repo, &["push", "-q", "-u", "github", "main"]);
        sh(&repo, &["switch", "-q", "-c", "spike"]);
        commit(&repo, "never pushed");
        sh(&repo, &["switch", "-q", "main"]);
        let st = status(&repo).unwrap();
        assert!(st.remote_url.is_none() && st.has_unpushed("spike"));
    }

    #[test]
    fn a_branch_without_commits_of_its_own_is_empty_not_merged() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        sh(&repo, &["branch", "PAY-1-new"]);
        push(&repo, "PAY-1-new").unwrap();
        sh(&repo, &["switch", "-q", "-c", "PAY-2-merged"]);
        commit(&repo, "PAY-2 work");
        sh(&repo, &["switch", "-q", "-c", "PAY-4-open", "main"]);
        commit(&repo, "PAY-4 work");
        sh(&repo, &["switch", "-q", "main"]);
        commit(&repo, "on main meanwhile");
        sh(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-ff", "-m", "Merge PAY-2", "PAY-2-merged"]);
        sh(&repo, &["switch", "-q", "-c", "PAY-3-fast-forwarded"]);
        commit(&repo, "PAY-3 work");
        sh(&repo, &["switch", "-q", "main"]);
        sh(&repo, &["merge", "-q", "--ff-only", "PAY-3-fast-forwarded"]);
        // Someone else's branch, merged on the server: no commits here, but it took work in.
        sh(&repo, &["push", "-q", "origin", "main"]);
        sh(&repo, &["branch", "--track", "PAY-5-review", "origin/main"]);
        // Pushed empty, then committed on elsewhere (another machine, the web editor): this copy
        // is behind, origin has the work.
        sh(&repo, &["branch", "--no-track", "PAY-6-elsewhere", "main"]);
        push(&repo, "PAY-6-elsewhere").unwrap();
        let elsewhere = git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit-tree", "main^{tree}", "-p", "main", "-m", "PAY-6 work"]).unwrap();
        sh(&repo, &["push", "-q", "origin", &format!("{}:refs/heads/PAY-6-elsewhere", elsewhere.trim())]);
        sh(&repo, &["fetch", "-q", "origin"]);
        let st = status(&repo).unwrap();
        let info = |b: &str| (st.branch_info[b].merged, st.branch_info[b].empty);
        assert_eq!(info("PAY-1-new"), (false, true), "pushed, but nothing of its own");
        assert_eq!(info("PAY-2-merged"), (true, false), "merged with a merge commit");
        assert_eq!(info("PAY-3-fast-forwarded"), (true, false), "its commit was made here");
        assert_eq!(info("PAY-4-open"), (false, false));
        assert_eq!(info("PAY-5-review"), (false, true), "at main's tip");
        assert_eq!(info("PAY-6-elsewhere"), (false, false), "its work is on origin, not in main");
        assert_eq!(ahead_of(&repo, "PAY-1-new", "main").unwrap(), 0);
        assert_eq!(ahead_of(&repo, "PAY-4-open", "main").unwrap(), 1);
        assert_eq!(ahead_of(&repo, "PAY-6-elsewhere", "main").unwrap(), 1, "a pull request has origin's commits");
    }

    #[test]
    fn stash_and_switch_comes_back_to_the_changes() {
        let (_tmp, repo) = fixture();
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        sh(&repo, &["add", "a.txt"]);
        commit(&repo, "a");
        sh(&repo, &["switch", "-q", "-c", "SHOP-1"]);
        std::fs::write(repo.join("a.txt"), "two").unwrap();
        std::fs::write(repo.join("notes.md"), "x").unwrap();
        sh(&repo, &["add", "a.txt"]);
        assert_eq!(status(&repo).unwrap().checkout_plan("main", Switching::IfClean), Plan::NewWorktree(NewWorktreeReason::LocalChanges));

        let opened = stash_and_switch(&repo, "main").unwrap();
        assert_eq!(opened.checkout, Checkout::Switched(repo.clone()));
        assert_eq!(head_branch(&repo).as_deref(), Some("main"));
        assert!(!status(&repo).unwrap().is_dirty(), "untracked files went into the stash too");
        assert_eq!(left_stash(&repo, "main"), None);
        let stash = left_stash(&repo, "SHOP-1").unwrap();
        assert!(restore_stash(&repo, &stash, "SHOP-1").is_err(), "not onto main, where they don't belong");
        assert_eq!(left_stash(&repo, "SHOP-1").as_deref(), Some(stash.as_str()));

        sh(&repo, &["switch", "-q", "SHOP-1"]);
        restore_stash(&repo, &stash, "SHOP-1").unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "two");
        assert!(repo.join("notes.md").exists());
        assert_eq!(status(&repo).unwrap().tracked_changes, 1, "staged as before");
        assert_eq!(left_stash(&repo, "SHOP-1"), None, "dropped once restored");
    }

    #[test]
    fn a_refused_stash_and_switch_puts_the_changes_back() {
        let (_tmp, repo) = fixture();
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        sh(&repo, &["add", ".gitignore"]);
        commit(&repo, "ignore");
        sh(&repo, &["switch", "-q", "-c", "with-env"]);
        std::fs::write(repo.join(".env"), "tracked").unwrap();
        sh(&repo, &["add", "-f", ".env"]);
        commit(&repo, "tracks .env");
        sh(&repo, &["switch", "-q", "main"]);
        std::fs::write(repo.join(".env"), "SECRET=1").unwrap();
        std::fs::write(repo.join(".gitignore"), ".env\nmore\n").unwrap();
        let err = stash_and_switch(&repo, "with-env").unwrap_err();
        assert!(format!("{err:#}").contains("back where they were"), "{err:#}");
        assert_eq!(head_branch(&repo).as_deref(), Some("main"));
        assert_eq!(std::fs::read_to_string(repo.join(".gitignore")).unwrap(), ".env\nmore\n");
        assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=1", "the ignored file stays");
        assert_eq!(left_stash(&repo, "main"), None);
    }

    #[test]
    fn a_refused_switch_with_nothing_to_stash_leaves_your_stashes_alone() {
        let (_tmp, repo) = fixture();
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        sh(&repo, &["add", ".gitignore", "a.txt"]);
        commit(&repo, "ignore");
        sh(&repo, &["switch", "-q", "-c", "with-env"]);
        std::fs::write(repo.join(".env"), "tracked").unwrap();
        sh(&repo, &["add", "-f", ".env"]);
        commit(&repo, "tracks .env");
        sh(&repo, &["switch", "-q", "main"]);
        // A stash of your own, and nothing left to stash now (committed since Ultira asked).
        std::fs::write(repo.join("a.txt"), "mine").unwrap();
        sh(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "stash", "push", "-q", "-m", "mine"]);
        std::fs::write(repo.join(".env"), "SECRET=1").unwrap();
        assert!(stash_and_switch(&repo, "with-env").is_err());
        assert_eq!(std::fs::read_to_string(repo.join("a.txt")).unwrap(), "one", "your stash isn't applied");
        assert_eq!(git(&repo, &["stash", "list", "--format=%gs"]).unwrap().trim(), "On main: mine");
    }

    #[test]
    fn removal_respects_untracked_and_precious_ignored_files_whatever_the_config() {
        let (_tmp, repo) = fixture();
        sh(&repo, &["config", "status.showUntrackedFiles", "no"]);
        let wt = agent_worktree(&repo, "ABC-4", None).unwrap().checkout.path().to_path_buf();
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
    fn untracked_files_come_along_only_when_agreed() {
        let (_tmp, repo) = fixture();
        std::fs::write(repo.join("scratch.txt"), "x").unwrap();
        let st = status(&repo).unwrap();
        assert_eq!((st.dirty_files, st.tracked_changes, st.untracked_files()), (1, 0, 1));
        let reason = NewWorktreeReason::UntrackedFiles(1);
        assert_eq!(st.checkout_plan("ABC-5", Switching::IfClean), Plan::NewWorktree(reason));
        assert_eq!(checkout_branch(&repo, "ABC-5", Switching::IfClean, None).unwrap().checkout, Checkout::NewWorktree(worktree_path(&repo, "ABC-5"), reason));
        assert_eq!(head_branch(&repo).as_deref(), Some("main"), "nothing switched");
        assert_eq!(st.checkout_plan("ABC-6", Switching::CarryUntracked), Plan::Switch);
        assert_eq!(checkout_branch(&repo, "ABC-6", Switching::CarryUntracked, None).unwrap().checkout, Checkout::Switched(repo.clone()));
        assert!(repo.join("scratch.txt").exists(), "untracked file carried over");
        assert_eq!(status(&repo).unwrap().checkout_plan("ABC-6", Switching::IfClean), Plan::Current);
        let wt = agent_worktree(&repo, "ABC-7", None).unwrap().checkout.path().to_path_buf();
        assert_eq!(status(&repo).unwrap().checkout_plan("ABC-7", Switching::IfClean), Plan::InWorktree(wt));
    }

    #[test]
    fn new_branches_start_at_the_fetched_remote_default() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["clone", "-q", "--bare", repo.to_str().unwrap(), origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["fetch", "-q", "origin"]);
        sh(&repo, &["branch", "-q", "--set-upstream-to", "origin/main"]);
        // Someone else pushes two commits; the local main hasn't seen them.
        let other = tmp.path().join("other");
        sh(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
        commit(&other, "theirs 1");
        commit(&other, "theirs 2");
        sh(&other, &["push", "-q", "origin", "main"]);
        let st = status(&repo).unwrap();
        assert_eq!(st.new_branch_base(), "origin/main");

        let opened = checkout_branch(&repo, "ABC-1", Switching::IfClean, None).unwrap();
        assert_eq!(opened.created, Some(Base { name: "origin/main".into(), behind: 2, fetch_error: None }));
        let tip = |rev: &str| git(&repo, &["rev-parse", rev]).unwrap();
        assert_eq!(tip("ABC-1"), tip("origin/main"));
        assert!(upstream(&repo, "ABC-1").is_none(), "tracks nothing until pushed");

        // An explicit start point is taken as it is; an existing branch is just opened.
        let opened = agent_worktree(&repo, "ABC-2", Some("main")).unwrap();
        assert_eq!(opened.created.map(|b| b.name).as_deref(), Some("main"));
        assert_eq!(git(opened.checkout.path(), &["rev-parse", "HEAD"]).unwrap(), tip("main"));
        assert_eq!(checkout_branch(&repo, "main", Switching::IfClean, None).unwrap().created, None);

        // Unreachable origin: the local default, and why.
        sh(&repo, &["remote", "set-url", "origin", tmp.path().join("gone.git").to_str().unwrap()]);
        let created = checkout_branch(&repo, "ABC-3", Switching::IfClean, None).unwrap().created.unwrap();
        assert_eq!(created.name, "main");
        assert!(created.fetch_error.is_some());
        assert_eq!(tip("ABC-3"), tip("main"));

        // No local main at all: origin's.
        sh(&repo, &["remote", "set-url", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "set-head", "origin", "main"]);
        sh(&repo, &["branch", "-q", "-D", "main"]);
        let created = checkout_branch(&repo, "ABC-4", Switching::IfClean, None).unwrap().created.unwrap();
        assert_eq!((created.name.as_str(), created.fetch_error), ("origin/main", None));
        assert_eq!(tip("ABC-4"), tip("origin/main"));
    }

    #[test]
    fn ignored_files_a_branch_tracks_are_never_overwritten() {
        let (_tmp, repo) = fixture();
        // main tracks .env; on `local` it's ignored and holds your own secret.
        std::fs::write(repo.join(".env"), "SECRET=main").unwrap();
        sh(&repo, &["add", ".env"]);
        commit(&repo, "env");
        sh(&repo, &["switch", "-q", "-c", "local"]);
        sh(&repo, &["rm", "-q", "--cached", ".env"]);
        commit(&repo, "untrack env");
        exclude(&repo, ".env").unwrap();
        std::fs::write(repo.join(".env"), "SECRET=mine").unwrap();
        let st = status(&repo).unwrap();
        assert_eq!((st.dirty_files, st.checkout_plan("main", Switching::IfClean)), (0, Plan::Switch));
        // An existing branch (`git switch`) and a new one from main (`git switch -c`).
        for branch in ["main", "ABC-8"] {
            let co = checkout_branch(&repo, branch, Switching::IfClean, None).unwrap().checkout;
            assert_eq!(co, Checkout::NewWorktree(worktree_path(&repo, branch), NewWorktreeReason::UntrackedInTheWay));
            assert_eq!(std::fs::read_to_string(co.path().join(".env")).unwrap(), "SECRET=main");
            assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=mine");
            assert_eq!(head_branch(&repo).as_deref(), Some("local"));
        }
    }

    #[test]
    fn a_failed_switch_is_an_error_not_a_worktree() {
        let (_tmp, repo) = fixture();
        // Someone (an agent) is committing in the main checkout.
        std::fs::write(repo.join(".git/index.lock"), "").unwrap();
        assert_eq!(status(&repo).unwrap().checkout_plan("ABC-1", Switching::IfClean), Plan::Switch);
        let err = format!("{:#}", checkout_branch(&repo, "ABC-1", Switching::IfClean, None).unwrap_err());
        assert!(err.contains("index.lock"), "{err}");
        let st = status(&repo).unwrap();
        assert_eq!((st.branch.as_deref(), st.worktrees.len()), (Some("main"), 1), "no switch, no worktree");
        assert!(!st.branches.contains(&"ABC-1".to_string()));
    }

    #[test]
    fn rebase_in_progress_keeps_the_main_checkout() {
        let (_tmp, repo) = fixture();
        commit(&repo, "two");
        // The exec after the first pick fails, so the rebase stops there.
        let rebase = Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@t", "rebase", "-q", "-x", "false", "HEAD~1"]).output().unwrap();
        assert!(!rebase.status.success() && repo.join(".git/rebase-merge").exists());
        let st = status(&repo).unwrap();
        assert_eq!(st.operation, Some(Operation { what: "a rebase", branch: Some("main".into()) }));
        assert_eq!(st.checkout_plan("main", Switching::IfClean), Plan::Current, "the branch being rebased is there");
        let reason = NewWorktreeReason::OperationInProgress("a rebase");
        assert_eq!(st.checkout_plan("ABC-2", Switching::IfClean), Plan::NewWorktree(reason));
        assert_eq!(checkout_branch(&repo, "ABC-2", Switching::IfClean, None).unwrap().checkout, Checkout::NewWorktree(worktree_path(&repo, "ABC-2"), reason));
        assert!(repo.join(".git/rebase-merge").exists(), "rebase left alone");
    }

    #[test]
    fn a_cherry_pick_stopped_between_picks_keeps_the_main_checkout() {
        let (_tmp, repo) = fixture();
        let edit = |file: &str, text: &str, message: &str| {
            std::fs::write(repo.join(file), text).unwrap();
            sh(&repo, &["add", file]);
            commit(&repo, message);
        };
        edit("f", "1", "f1");
        sh(&repo, &["switch", "-q", "-c", "side"]);
        edit("f", "2", "f2");
        edit("g", "3", "g");
        sh(&repo, &["switch", "-q", "main"]);
        edit("f", "X", "fX");
        // The first of two picks conflicts and is committed by hand instead of `--continue`: only
        // the todo list is left, and git won't switch.
        let pick = Command::new("git").arg("-C").arg(&repo).args(["-c", "user.name=t", "-c", "user.email=t@t", "cherry-pick", "side~1", "side"]).output().unwrap();
        assert!(!pick.status.success());
        edit("f", "resolved", "f2, resolved");
        assert!(!repo.join(".git/CHERRY_PICK_HEAD").exists() && repo.join(".git/sequencer").exists());
        let reason = NewWorktreeReason::OperationInProgress("a cherry-pick");
        assert_eq!(status(&repo).unwrap().checkout_plan("ABC-1", Switching::IfClean), Plan::NewWorktree(reason));
        assert_eq!(checkout_branch(&repo, "ABC-1", Switching::IfClean, None).unwrap().checkout, Checkout::NewWorktree(worktree_path(&repo, "ABC-1"), reason));

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sequencer")).unwrap();
        std::fs::write(dir.path().join("sequencer/todo"), "revert 58d9920 f2\n").unwrap();
        assert_eq!(operation(dir.path()).unwrap().what, "a revert");
        std::fs::create_dir(dir.path().join("rebase-apply")).unwrap();
        std::fs::write(dir.path().join("rebase-apply/applying"), "").unwrap();
        assert_eq!(operation(dir.path()).unwrap().what, "an am session", "not a rebase");
    }

    #[test]
    fn commits_only_a_detached_head_has_are_never_left_behind() {
        let (_tmp, repo) = fixture();
        sh(&repo, &["switch", "-q", "--detach"]);
        commit(&repo, "on no branch");
        std::fs::write(repo.join("scratch.txt"), "x").unwrap();
        let st = status(&repo).unwrap();
        assert_eq!((st.branch.as_deref(), st.tracked_changes, st.detached_commits), (None, 0, 1));
        let reason = NewWorktreeReason::UnsavedDetachedCommits;
        assert_eq!(st.checkout_plan("main", Switching::CarryUntracked), Plan::NewWorktree(reason));
        let head = git(&repo, &["rev-parse", "HEAD"]).unwrap();
        assert_eq!(checkout_branch(&repo, "main", Switching::IfClean, None).unwrap().checkout, Checkout::NewWorktree(worktree_path(&repo, "main"), reason));
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]).unwrap(), head);
        // Once a branch has them, switching away is safe.
        sh(&repo, &["branch", "kept"]);
        let st = status(&repo).unwrap();
        assert_eq!((st.detached_commits, st.checkout_plan("ABC-3", Switching::CarryUntracked)), (0, Plan::Switch));
    }

    #[test]
    fn a_busy_main_checkout_stays_put() {
        let (_tmp, repo) = fixture();
        let reason = NewWorktreeReason::MainCheckoutBusy;
        assert_eq!(status(&repo).unwrap().checkout_plan("ABC-1", Switching::Never), Plan::NewWorktree(reason));
        assert_eq!(checkout_branch(&repo, "ABC-1", Switching::Never, None).unwrap().checkout, Checkout::NewWorktree(worktree_path(&repo, "ABC-1"), reason));
        assert_eq!(head_branch(&repo).as_deref(), Some("main"));
        assert_eq!(checkout_branch(&repo, "main", Switching::Never, None).unwrap().checkout, Checkout::AlreadyThere(repo.clone()), "nothing to switch");
    }

    #[test]
    fn a_worktree_deleted_by_hand_no_longer_holds_its_branch() {
        let (_tmp, repo) = fixture();
        for branch in ["ABC-5", "ABC-6"] {
            std::fs::remove_dir_all(agent_worktree(&repo, branch, None).unwrap().checkout.path()).unwrap();
        }
        assert_eq!(status(&repo).unwrap().checkout_plan("ABC-5", Switching::IfClean), Plan::Switch);
        assert_eq!(checkout_branch(&repo, "ABC-5", Switching::IfClean, None).unwrap().checkout, Checkout::Switched(repo.clone()));
        // With local changes it gets a worktree again, where the deleted one was.
        std::fs::write(repo.join("dirty.txt"), "x").unwrap();
        sh(&repo, &["add", "dirty.txt"]);
        let path = worktree_path(&repo, "ABC-6");
        assert_eq!(checkout_branch(&repo, "ABC-6", Switching::IfClean, None).unwrap().checkout, Checkout::NewWorktree(path.clone(), NewWorktreeReason::LocalChanges));
        assert!(path.join(".git").is_file());
        assert!(status(&repo).unwrap().worktrees.iter().all(|w| !w.missing), "stale records dropped");
    }

    #[test]
    fn a_merged_branch_goes_whatever_the_main_checkout_is_on() {
        let (_tmp, repo) = fixture();
        let wt = agent_worktree(&repo, "ABC-8", None).unwrap().checkout.path().to_path_buf();
        commit(&wt, "work");
        sh(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-ff", "-m", "merge", "ABC-8"]);
        sh(&repo, &["switch", "-q", "-c", "elsewhere", "HEAD~1"]);
        let unmerged = agent_worktree(&repo, "ABC-9", None).unwrap().checkout.path().to_path_buf();
        commit(&unmerged, "unmerged work");
        assert!(remove_worktree(&repo, &wt, true).unwrap(), "merged into main, though HEAD lacks it");
        assert!(!remove_worktree(&repo, &unmerged, true).unwrap(), "unmerged commits keep their branch");
        assert!(status(&repo).unwrap().branches.contains(&"ABC-9".to_string()));
    }

    #[test]
    fn deleting_a_branch_never_loses_commits_and_can_be_undone() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["switch", "-q", "-c", "ABC-1"]);
        commit(&repo, "landed");
        push(&repo, "ABC-1").unwrap();
        sh(&repo, &["switch", "-q", "-c", "ABC-2"]);
        commit(&repo, "unmerged");
        sh(&repo, &["switch", "-q", "main"]);
        sh(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-ff", "-m", "merge", "ABC-1"]);
        // The remote branch is deleted on merge.
        sh(&repo, &["push", "-q", "origin", "--delete", "ABC-1"]);
        sh(&repo, &["fetch", "-q", "--prune", "origin"]);
        assert!(status(&repo).unwrap().branch_info["ABC-1"].upstream_gone);

        let err = delete_branch(&repo, "ABC-2").unwrap_err().to_string();
        assert!(err.contains("aren't in main"), "{err}");
        sh(&repo, &["tag", "ABC-2", "main"]);
        assert!(delete_branch(&repo, "ABC-2").is_err(), "a merged tag of the same name doesn't count");
        assert!(delete_branch(&repo, "main").is_err(), "never the default branch");
        let tip = git(&repo, &["rev-parse", "ABC-1"]).unwrap();
        let deleted = delete_branch(&repo, "ABC-1").unwrap();
        assert!(!status(&repo).unwrap().branches.contains(&"ABC-1".to_string()));
        restore_branch(&repo, &deleted).unwrap();
        assert_eq!(git(&repo, &["rev-parse", "ABC-1"]).unwrap(), tip);
        assert!(status(&repo).unwrap().branch_info["ABC-1"].upstream_gone, "tracks what it tracked");
        let wt = agent_worktree(&repo, "ABC-3", None).unwrap().checkout.path().to_path_buf();
        assert!(delete_branch(&repo, "ABC-3").is_err(), "checked out in {}", wt.display());
    }

    #[test]
    fn a_squash_merged_branch_goes_only_with_what_was_merged() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        sh(&repo, &["switch", "-q", "-c", "PAY-1-squashed"]);
        commit(&repo, "PAY-1 one");
        commit(&repo, "PAY-1 two");
        push(&repo, "PAY-1-squashed").unwrap();
        let head = git(&repo, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        // The provider squashes the branch into one new commit on main.
        let squash = git(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "commit-tree", "HEAD^{tree}", "-p", "main", "-m", "PAY-1 (#7)"]).unwrap();
        sh(&repo, &["push", "-q", "origin", &format!("{}:refs/heads/main", squash.trim())]);
        sh(&repo, &["switch", "-q", "main"]);
        sh(&repo, &["fetch", "-q", "origin"]);

        assert!(!landed(&repo, "refs/heads/PAY-1-squashed", None), "git alone doesn't see a squash");
        assert!(landed(&repo, "refs/heads/PAY-1-squashed", Some(&head[..12])), "every commit is in the merged pull request");
        assert!(landed(&repo, "refs/heads/main", None));
        assert!(!landed(&repo, "refs/heads/nope", Some(&head)));
        assert!(delete_branch(&repo, "PAY-1-squashed").is_err());
        assert!(delete_merged_branch(&repo, "PAY-1-squashed", "--all").is_err(), "only a commit id counts");

        sh(&repo, &["switch", "-q", "PAY-1-squashed"]);
        commit(&repo, "PAY-1 after the merge");
        sh(&repo, &["switch", "-q", "main"]);
        assert!(!landed(&repo, "refs/heads/PAY-1-squashed", Some(&head)));
        let err = delete_merged_branch(&repo, "PAY-1-squashed", &head).unwrap_err().to_string();
        assert!(err.contains("or the merged pull request"), "{err}");
        sh(&repo, &["branch", "-f", "PAY-1-squashed", &head]);
        let deleted = delete_merged_branch(&repo, "PAY-1-squashed", &head).unwrap();
        assert_eq!(deleted.tip, head);
        assert!(!status(&repo).unwrap().branches.contains(&"PAY-1-squashed".to_string()));
    }

    #[test]
    fn origins_branch_goes_only_while_it_is_where_it_was_seen() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        sh(&repo, &["switch", "-q", "-c", "SHOP-2"]);
        commit(&repo, "SHOP-2 work");
        push(&repo, "SHOP-2").unwrap();
        let seen = remote_tip(&repo, "SHOP-2").unwrap();
        assert_eq!(remote_tip(&repo, "nope"), None);
        // A teammate pushes to it after Ultira looked.
        let other = tmp.path().join("other");
        sh(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
        sh(&other, &["switch", "-q", "SHOP-2"]);
        commit(&other, "SHOP-2 more");
        sh(&other, &["push", "-q", "origin", "SHOP-2"]);

        let err = delete_remote_branch(&repo, "SHOP-2", &seen).unwrap_err().to_string();
        assert!(err.contains("pushed to it since"), "{err}");
        fetch(&repo).unwrap();
        let now = remote_tip(&repo, "SHOP-2").unwrap();
        assert_ne!(now, seen);
        assert!(delete_remote_branch(&repo, "SHOP-2", &now).unwrap());
        assert!(git(&origin, &["rev-parse", "--verify", "--quiet", "refs/heads/SHOP-2"]).is_err(), "gone on origin");
        fetch(&repo).unwrap();
        assert_eq!(remote_tip(&repo, "SHOP-2"), None);
        assert!(status(&repo).unwrap().branches.contains(&"SHOP-2".to_string()), "the local branch stays");

        // The provider deletes a merged branch a moment after the merge, after Ultira looked.
        push(&repo, "SHOP-2").unwrap();
        let seen = remote_tip(&repo, "SHOP-2").unwrap();
        sh(&origin, &["update-ref", "-d", "refs/heads/SHOP-2"]);
        assert!(!delete_remote_branch(&repo, "SHOP-2", &seen).unwrap(), "gone already, not pushed to");
        assert_eq!(remote_tip(&repo, "SHOP-2"), None);
    }

    #[test]
    fn leaving_a_branch_switches_only_a_clean_checkout() {
        let (_tmp, repo) = fixture();
        sh(&repo, &["switch", "-q", "-c", "ABC-5"]);
        commit(&repo, "ABC-5 work");
        std::fs::write(repo.join("notes.md"), "x").unwrap();
        let err = leave_branch(&repo, "ABC-5").unwrap_err().to_string();
        assert!(err.contains("1 uncommitted"), "{err}");
        assert_eq!(head_branch(&repo).as_deref(), Some("ABC-5"), "nothing switched");
        std::fs::remove_file(repo.join("notes.md")).unwrap();
        assert_eq!(leave_branch(&repo, "ABC-5").unwrap().as_deref(), Some("main"));
        assert_eq!(head_branch(&repo).as_deref(), Some("main"));
        assert_eq!(leave_branch(&repo, "ABC-5").unwrap(), None, "not on it any more");
    }

    #[test]
    fn unpushed_work_detached_names_fetch_and_fast_forward_pull() {
        let (tmp, repo) = fixture();
        assert!(!status(&repo).unwrap().has_unpushed("main"), "no remote, nowhere to push");
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["clone", "-q", "--bare", repo.to_str().unwrap(), origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["fetch", "-q", "origin"]);
        sh(&repo, &["branch", "-q", "--set-upstream-to", "origin/main"]);
        sh(&repo, &["branch", "-q", "fresh"]);
        sh(&repo, &["switch", "-q", "-c", "local-work"]);
        commit(&repo, "mine");
        sh(&repo, &["switch", "-q", "main"]);
        let st = status(&repo).unwrap();
        assert!(st.has_unpushed("local-work") && !st.has_unpushed("fresh") && !st.has_unpushed("main"));

        sh(&repo, &["tag", "v1.0"]);
        sh(&repo, &["worktree", "add", "-q", "--detach", repo.with_file_name("release").to_str().unwrap(), "v1.0"]);
        sh(&repo, &["worktree", "add", "-q", "--detach", repo.with_file_name("spike").to_str().unwrap(), "local-work"]);
        let at = |name: &str| status(&repo).unwrap().worktrees.into_iter().find(|w| w.path.ends_with(name)).unwrap().detached_at;
        assert_eq!(at("release").as_deref(), Some("v1.0"));
        assert_eq!(at("spike").map(|s| s.len()), Some(7), "short commit without a tag");
        assert_eq!(at("app"), None);

        let other = tmp.path().join("other");
        sh(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
        commit(&other, "theirs 1");
        commit(&other, "theirs 2");
        sh(&other, &["push", "-q", "origin", "main"]);
        fetch(&repo).unwrap();
        assert_eq!(status(&repo).unwrap().behind, 2);
        sh(&repo, &["branch", "-q", "--no-track", "PAY-330", "origin/main"]);
        assert!(!status(&repo).unwrap().has_unpushed("PAY-330"), "starts at origin/main: nothing of its own, though main is behind");
        assert_eq!(pull(&repo).unwrap(), 2);
        assert_eq!(pull(&repo).unwrap(), 0, "up to date");
        commit(&repo, "ours");
        commit(&other, "theirs 3");
        sh(&other, &["push", "-q", "origin", "main"]);
        assert!(pull(&repo).is_err(), "diverged: no merge commit");
    }

    #[test]
    fn only_branches_whose_own_work_landed_are_cleaned_up() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["init", "-q", "--bare", origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        let merge = |branch: &str, how: &str| {
            sh(&repo, &["switch", "-q", "-c", branch, "main"]);
            commit(&repo, &format!("{branch} work"));
            sh(&repo, &["switch", "-q", "main"]);
            sh(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", how, "-m", "merge", branch]);
        };
        // Just created and pushed for a ticket: nothing of its own.
        sh(&repo, &["branch", "PAY-1-new"]);
        push(&repo, "PAY-1-new").unwrap();
        merge("PAY-2-merged", "--no-ff");
        merge("PAY-3-fast-forwarded", "--ff-only");
        sh(&repo, &["switch", "-q", "-c", "PAY-4-open"]);
        commit(&repo, "PAY-4 work");
        sh(&repo, &["switch", "-q", "main"]);
        // Merged, but checked out: here, in a worktree, in a worktree whose folder was deleted.
        for branch in ["PAY-5-here", "PAY-6-worktree", "PAY-7-folder-gone"] {
            merge(branch, "--no-ff");
        }
        sh(&repo, &["worktree", "add", "-q", repo.with_file_name("wt6").to_str().unwrap(), "PAY-6-worktree"]);
        sh(&repo, &["worktree", "add", "-q", repo.with_file_name("wt7").to_str().unwrap(), "PAY-7-folder-gone"]);
        std::fs::remove_dir_all(repo.with_file_name("wt7")).unwrap();
        // Started from origin's main, which it then tracks: behind it once main moves on, merged
        // all the same.
        sh(&repo, &["branch", "-q", "--track", "PAY-10-from-origin-main", "origin/main"]);
        sh(&repo, &["switch", "-q", "PAY-10-from-origin-main"]);
        commit(&repo, "PAY-10 work");
        sh(&repo, &["switch", "-q", "main"]);
        sh(&repo, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-ff", "-m", "merge", "PAY-10-from-origin-main"]);
        sh(&repo, &["push", "-q", "origin", "main"]);
        // Merged on the server while the local main is behind.
        let other = tmp.path().join("other");
        sh(tmp.path(), &["clone", "-q", "-b", "main", origin.to_str().unwrap(), other.to_str().unwrap()]);
        sh(&repo, &["switch", "-q", "-c", "PAY-8-landed-on-origin"]);
        commit(&repo, "PAY-8 work");
        push(&repo, "PAY-8-landed-on-origin").unwrap();
        sh(&other, &["fetch", "-q", "origin"]);
        sh(&other, &["-c", "user.name=t", "-c", "user.email=t@t", "merge", "-q", "--no-ff", "-m", "merge", "origin/PAY-8-landed-on-origin"]);
        // Pushed empty, then committed on elsewhere: this copy lacks that work.
        sh(&other, &["switch", "-q", "-c", "PAY-9-elsewhere", "origin/main"]);
        commit(&other, "PAY-9 work");
        sh(&repo, &["branch", "--no-track", "PAY-9-elsewhere", "main"]);
        push(&repo, "PAY-9-elsewhere").unwrap();
        sh(&other, &["push", "-q", "-f", "origin", "PAY-9-elsewhere", "main"]);
        sh(&repo, &["switch", "-q", "PAY-5-here"]);
        fetch(&repo).unwrap();

        let st = status(&repo).unwrap();
        let merged = st.merged_branches();
        let kept = |branch: &str| merged.iter().find(|(b, _)| b == branch).map(|(_, kept)| *kept);
        let mut deletable: Vec<&str> = merged.iter().filter(|(_, kept)| kept.is_none()).map(|(b, _)| b.as_str()).collect();
        deletable.sort();
        assert_eq!(deletable, ["PAY-10-from-origin-main", "PAY-2-merged", "PAY-3-fast-forwarded", "PAY-8-landed-on-origin"]);
        // One rule: what may go is what `BranchInfo` calls merged, minus the checkouts.
        for (branch, kept) in &merged {
            let info = &st.branch_info[branch];
            match kept {
                None => assert!(info.merged, "{branch}"),
                Some(Kept::Empty) => assert!(info.empty && !info.merged, "{branch}"),
                Some(Kept::Behind) => assert!(!info.merged && !info.empty, "{branch}"),
                Some(Kept::CheckedOut | Kept::InWorktree { .. }) => {}
            }
        }
        assert!(st.branch_info.iter().filter(|(_, i)| i.merged).all(|(b, _)| merged.iter().any(|(m, _)| m == b)), "every merged branch is listed");
        assert_eq!(kept("PAY-1-new"), Some(Some(Kept::Empty)));
        assert_eq!(kept("PAY-4-open"), None, "not merged at all");
        assert_eq!(kept("PAY-5-here"), Some(Some(Kept::CheckedOut)));
        assert_eq!(kept("PAY-6-worktree"), Some(Some(Kept::InWorktree { missing: false })));
        assert_eq!(kept("PAY-7-folder-gone"), Some(Some(Kept::InWorktree { missing: true })));
        assert_eq!(kept("PAY-9-elsewhere"), Some(Some(Kept::Behind)));
        assert_eq!(kept("main"), None, "the default branch is no candidate");
        for branch in deletable {
            delete_branch(&repo, branch).unwrap();
        }
        assert!(status(&repo).unwrap().branches.contains(&"PAY-1-new".to_string()), "the fresh branch stays");
    }

    #[test]
    fn first_parent_answers_hold_until_a_tip_moves() {
        let (_tmp, repo) = fixture();
        sh(&repo, &["branch", "ABC-1-new"]);
        let tip = |r: &str| git(&repo, &["rev-parse", r]).unwrap().trim().to_string();
        let (base, branch) = (tip("main"), tip("ABC-1-new"));
        assert!(on_first_parent_line(&repo, &base, &branch));
        // Known now: git isn't asked again (it couldn't answer here).
        assert!(on_first_parent_line(Path::new("/nonexistent"), &base, &branch));
        commit(&repo, "main moves on");
        assert!(on_first_parent_line(&repo, &tip("main"), &branch), "still on its line, asked anew");
        assert!(!on_first_parent_line(Path::new("/nonexistent"), &tip("HEAD~1"), &tip("main")), "a new pair is asked, and git fails here");
    }

    #[test]
    fn a_pull_plan_fast_forwards_only_where_nothing_is_in_the_way() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["clone", "-q", "--bare", repo.to_str().unwrap(), origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["fetch", "-q", "origin"]);
        sh(&repo, &["branch", "-q", "--set-upstream-to", "origin/main"]);
        let other = tmp.path().join("other");
        sh(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
        let theirs = |message: &str| {
            commit(&other, message);
            sh(&other, &["push", "-q", "origin", "main"]);
            fetch(&repo).unwrap();
        };
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::UpToDate { ahead: 0 });
        theirs("theirs 1");
        theirs("theirs 2");
        std::fs::write(repo.join("notes.md"), "x").unwrap();
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::Blocked(PullBlocker::Changes(1)), "untracked files count too");
        std::fs::remove_file(repo.join("notes.md")).unwrap();
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::FastForward(2));
        assert_eq!(fast_forward(&repo).unwrap(), 2);
        commit(&repo, "ours");
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::UpToDate { ahead: 1 });
        theirs("theirs 3");
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::Blocked(PullBlocker::Diverged { ahead: 1, behind: 1 }));

        sh(&repo, &["switch", "-q", "-c", "ABC-1"]);
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::Blocked(PullBlocker::NoUpstream));
        push(&repo, "ABC-1").unwrap();
        sh(&other, &["push", "-q", "origin", "--delete", "ABC-1"]);
        fetch(&repo).unwrap();
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::Blocked(PullBlocker::UpstreamGone));
        sh(&repo, &["switch", "-q", "--detach"]);
        assert_eq!(pull_plan(&repo).unwrap(), PullPlan::Blocked(PullBlocker::Detached));
    }

    #[test]
    fn a_cancelled_fetch_stops_at_once() {
        let (_tmp, repo) = fixture();
        // A remote that never answers, through a helper git starts. Its own, as test runs in
        // other checkouts may look for theirs meanwhile.
        let helper = format!("sleep 37.{}", std::process::id());
        sh(&repo, &["config", "protocol.ext.allow", "always"]);
        sh(&repo, &["remote", "add", "origin", &format!("ext::{helper}")]);
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(300));
                stop.store(true, Ordering::Relaxed);
            });
            assert_eq!(fetch_until(&repo, &stop).unwrap_err().to_string(), "cancelled");
        });
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        let helper_left = || Command::new("pgrep").args(["-f", &format!("{helper}$")]).output().is_ok_and(|out| out.status.success());
        let gone = Instant::now() + Duration::from_secs(2);
        while helper_left() && Instant::now() < gone {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!helper_left(), "the remote's helper went with git");
    }

    #[test]
    fn pull_never_overwrites_ignored_files() {
        let (tmp, repo) = fixture();
        let origin = tmp.path().join("origin.git");
        sh(tmp.path(), &["clone", "-q", "--bare", repo.to_str().unwrap(), origin.to_str().unwrap()]);
        sh(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        sh(&repo, &["fetch", "-q", "origin"]);
        sh(&repo, &["branch", "-q", "--set-upstream-to", "origin/main"]);
        exclude(&repo, ".env").unwrap();
        std::fs::write(repo.join(".env"), "SECRET=mine\n").unwrap();
        let other = tmp.path().join("other");
        sh(tmp.path(), &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
        std::fs::write(other.join(".env"), "SECRET=template\n").unwrap();
        sh(&other, &["add", ".env"]);
        commit(&other, "track .env by mistake");
        sh(&other, &["push", "-q", "origin", "main"]);

        let err = pull(&repo).unwrap_err().to_string();
        assert!(err.contains(".env"), "{err}");
        assert_eq!(std::fs::read_to_string(repo.join(".env")).unwrap(), "SECRET=mine\n");
    }

    #[test]
    fn worktree_deleted_by_hand_is_flagged_and_removable() {
        let (_tmp, repo) = fixture();
        let wt = agent_worktree(&repo, "ABC-5", None).unwrap().checkout.path().to_path_buf();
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
        assert_eq!(checkout_branch(&repo, "ABC-1", Switching::IfClean, None).unwrap().checkout, Checkout::Switched(repo.clone()));
        assert_eq!(status(&repo).unwrap().branch.as_deref(), Some("ABC-1"));
        assert_eq!(checkout_branch(&repo, "ABC-1", Switching::IfClean, None).unwrap().checkout, Checkout::AlreadyThere(repo.clone()));

        // A tracked change (staged new file) keeps the checkout where it is.
        std::fs::write(repo.join("dirty.txt"), "x").unwrap();
        sh(&repo, &["add", "dirty.txt"]);
        let reason = NewWorktreeReason::LocalChanges;
        assert_eq!(status(&repo).unwrap().checkout_plan("feature/ABC-2", Switching::IfClean), Plan::NewWorktree(reason));
        let co = checkout_branch(&repo, "feature/ABC-2", Switching::IfClean, None).unwrap().checkout;
        assert_eq!(co, Checkout::NewWorktree(worktree_path(&repo, "feature/ABC-2"), reason));
        assert!(co.path().join(".git").is_file());
        let st = status(&repo).unwrap();
        assert_eq!(st.dirty_files, 1);
        assert_eq!(st.worktrees.len(), 2);
    }
}
