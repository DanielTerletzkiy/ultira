//! Live project state: file-system events in the repositories mark them dirty, and a short
//! debounce loop re-reads their git status, so branch switches, commits and edits show up
//! within a couple of seconds instead of on the next manual rescan.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::*;
use notify::{RecursiveMode, Watcher};

use crate::hub::Hub;
use crate::scan;

const DEBOUNCE: Duration = Duration::from_secs(2);
/// Churn that never changes what Ultira shows.
const IGNORED: &[&str] = &["/node_modules/", "/target/", "/.git/objects/", "/.idea/", "/dist/", "/build/", "/.venv/"];

pub struct GitWatch {
    _watcher: notify::RecommendedWatcher,
}

impl Hub {
    /// (Re)starts watching every scanned project.
    pub(crate) fn watch_projects(&mut self, cx: &mut Context<Self>) {
        if crate::pulls::demo_mode() {
            return;
        }
        let roots: Vec<PathBuf> = self.projects.iter().map(|p| p.path.clone()).collect();
        let dirty = self.dirty_repos.clone();
        let watched = roots.clone();
        let handler = move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            for path in event.paths {
                let text = path.to_string_lossy();
                if IGNORED.iter().any(|ignored| text.contains(ignored)) {
                    continue;
                }
                if let Some(repo) = watched.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len())
                    && let Ok(mut dirty) = dirty.lock()
                {
                    dirty.insert(repo.clone());
                }
            }
        };
        let Ok(mut watcher) = notify::recommended_watcher(handler) else { return };
        for root in &roots {
            let _ = watcher.watch(root, RecursiveMode::Recursive);
        }
        let first = self.git_watch.is_none();
        self.git_watch = Some(GitWatch { _watcher: watcher });
        if first {
            self.drain_dirty_repos(cx);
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
