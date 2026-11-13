//! Live project state: file-system events in the repositories mark them dirty, and a short
//! debounce loop re-reads their git status, so branch switches, commits and edits show up
//! within a couple of seconds instead of on the next manual rescan.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::*;
use notify::{RecursiveMode, Watcher};

use crate::hub::Hub;
use crate::scan;

const DEBOUNCE: Duration = Duration::from_secs(2);
/// Churn that never changes what Ultira shows, inside a watched folder (a project kept under,
/// say, `~/build/` is still watched).
const IGNORED: &[&str] = &["/node_modules/", "/target/", "/.git/objects/", "/.idea/", "/dist/", "/build/", "/.venv/"];

pub struct GitWatch {
    _watcher: notify::RecommendedWatcher,
    /// The folders watched, so a worktree made or removed since is watched (or dropped) too.
    folders: Vec<PathBuf>,
}

/// A watched folder and the repository whose status changes with it: a project, and each of
/// its linked worktrees that lives outside it (edits there show nowhere in the project's own
/// folder). `canonical` is the same folder with links resolved, as macOS reports events.
struct Watched {
    folder: PathBuf,
    canonical: Option<PathBuf>,
    repo: PathBuf,
}

impl Watched {
    fn new(folder: PathBuf, repo: PathBuf) -> Self {
        let canonical = std::fs::canonicalize(&folder).ok().filter(|c| *c != folder);
        Watched { folder, canonical, repo }
    }
}

/// The repository a changed `path` belongs to, by the innermost watched folder holding it;
/// `None` for churn that changes nothing shown. What's ignored is judged inside that folder, so
/// the folders above it don't count.
fn repo_for<'a>(path: &Path, watched: &'a [Watched]) -> Option<&'a Path> {
    let (inside, w) = watched
        .iter()
        .filter_map(|w| [Some(&w.folder), w.canonical.as_ref()].into_iter().flatten().find_map(|f| path.strip_prefix(f).ok()).map(|rel| (rel, w)))
        .min_by_key(|(rel, _)| rel.as_os_str().len())?;
    let inside = format!("/{}/", inside.to_string_lossy());
    (!IGNORED.iter().any(|ignored| inside.contains(ignored))).then_some(w.repo.as_path())
}

impl Hub {
    /// Every folder whose changes change a project's git status: the project, and its linked
    /// worktrees kept elsewhere.
    fn watch_list(&self) -> Vec<Watched> {
        let mut list = Vec::new();
        for project in &self.projects {
            list.push(Watched::new(project.path.clone(), project.path.clone()));
            for wt in project.status.iter().flat_map(|s| &s.worktrees) {
                if !wt.is_main && !wt.missing && !wt.path.starts_with(&project.path) {
                    list.push(Watched::new(wt.path.clone(), project.path.clone()));
                }
            }
        }
        list
    }

    /// (Re)starts watching every scanned project and its worktrees.
    pub(crate) fn watch_projects(&mut self, cx: &mut Context<Self>) {
        if crate::pulls::demo_mode() {
            return;
        }
        let watched = self.watch_list();
        let folders: Vec<PathBuf> = watched.iter().map(|w| w.folder.clone()).collect();
        let dirty = self.dirty_repos.clone();
        let handler = move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            for path in event.paths {
                if let Some(repo) = repo_for(&path, &watched)
                    && let Ok(mut dirty) = dirty.lock()
                {
                    dirty.insert(repo.to_path_buf());
                }
            }
        };
        let Ok(mut watcher) = notify::recommended_watcher(handler) else { return };
        for folder in &folders {
            let _ = watcher.watch(folder, RecursiveMode::Recursive);
        }
        let first = self.git_watch.is_none();
        self.git_watch = Some(GitWatch { _watcher: watcher, folders });
        if first {
            self.drain_dirty_repos(cx);
        }
    }

    /// Watches a worktree made since the last (re)start, and lets go of one removed.
    fn rewatch_if_moved(&mut self, cx: &mut Context<Self>) {
        let now: Vec<PathBuf> = self.watch_list().into_iter().map(|w| w.folder).collect();
        if self.git_watch.as_ref().is_some_and(|w| w.folders != now) {
            self.watch_projects(cx);
        }
    }

    /// Every couple of seconds: re-read git status of repositories that changed.
    fn drain_dirty_repos(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DEBOUNCE).await;
                let alive = this.update(cx, |this, cx| {
                    let changed: Vec<PathBuf> = match this.dirty_repos.lock() {
                        Ok(mut dirty) => std::mem::take(&mut *dirty).into_iter().collect(),
                        Err(_) => Vec::new(),
                    };
                    if !changed.is_empty() {
                        this.refresh_projects(changed, cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn refresh_projects(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let catalog = self.catalog.clone();
        self.background(
            cx,
            move || paths.iter().map(|p| scan::project(&catalog, p)).collect::<Vec<_>>(),
            |this, fresh, cx| {
                for project in fresh {
                    this.put_project(project);
                }
                this.rewatch_if_moved(cx);
                this.apply_filter(cx);
            },
        );
    }

    /// Puts a freshly scanned project in place of its old self.
    pub(crate) fn put_project(&mut self, project: scan::Project) {
        if let Some(slot) = self.projects.iter_mut().find(|p| p.path == project.path) {
            *slot = project;
        }
    }
}

/// Shared set of repositories with pending changes.
pub type DirtyRepos = Arc<Mutex<BTreeSet<PathBuf>>>;

#[cfg(test)]
mod tests {
    use super::{Watched, repo_for};
    use std::path::{Path, PathBuf};

    #[test]
    fn changes_count_for_the_innermost_folder_and_ignore_only_churn_inside_it() {
        let w = |folder: &str, repo: &str| Watched { folder: PathBuf::from(folder), canonical: None, repo: PathBuf::from(repo) };
        let watched = [w("/work/target/shop", "/work/target/shop"), w("/work/target/shop.worktrees/SHOP-1", "/work/target/shop")];
        let repo = |p: &str| repo_for(Path::new(p), &watched).map(Path::to_path_buf);
        // A project kept under a folder named like build output is still watched.
        assert_eq!(repo("/work/target/shop/.git/refs/heads/main"), Some(PathBuf::from("/work/target/shop")));
        // An edit in a worktree outside the project marks the project.
        assert_eq!(repo("/work/target/shop.worktrees/SHOP-1/src/lib.rs"), Some(PathBuf::from("/work/target/shop")));
        assert_eq!(repo("/work/target/shop/target/debug/app"), None);
        assert_eq!(repo("/work/target/shop/.git/objects/ab/cdef"), None);
        assert_eq!(repo("/work/target/shop.worktrees/SHOP-1/node_modules/x/index.js"), None);
        assert_eq!(repo("/elsewhere/file"), None);
        // Events come with links resolved.
        let linked = [Watched { folder: PathBuf::from("/tmp/shop"), canonical: Some(PathBuf::from("/private/tmp/shop")), repo: PathBuf::from("/tmp/shop") }];
        assert_eq!(repo_for(Path::new("/private/tmp/shop/.git/HEAD"), &linked), Some(Path::new("/tmp/shop")));
    }
}
