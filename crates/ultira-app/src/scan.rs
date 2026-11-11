//! Builds the project list off the UI thread: discovery, git status and IDE lookups.

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::sync::Arc;

use ultira_git::RepoStatus;
use ultira_ide::{Catalog, Language, Suggestion};

#[derive(Debug, Clone)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
    pub status: Option<RepoStatus>,
    pub languages: Vec<Language>,
    /// IDE ids that opened this project, most recent first.
    pub used_by: Vec<String>,
    /// IDE to open with, and the suggestion reason when it was never opened before.
    pub preferred: Option<(String, Option<String>)>,
    /// Every other installed IDE, best fit first; `reason` is empty for unranked ones.
    pub alternatives: Vec<Suggestion>,
    /// Newest of: any IDE opening it, the git index changing (checkout, commit, add).
    pub last_used: Option<SystemTime>,
    /// How many IDE history entries point at it (subfolders and worktrees included).
    pub ide_uses: usize,
    /// The project's own icon (JetBrains `.idea/icon*.svg|png`), dark variant preferred.
    pub icon: Option<PathBuf>,
}

impl Project {
    pub fn branch(&self) -> Option<&str> {
        self.status.as_ref()?.branch.as_deref()
    }

    pub fn dirty_files(&self) -> usize {
        self.status.as_ref().map_or(0, |s| s.dirty_files)
    }

    /// Branches with commits no remote has (see [`RepoStatus::has_unpushed`]).
    pub fn unpushed_branches(&self) -> Vec<&str> {
        let Some(status) = self.status.as_ref() else { return Vec::new() };
        status.branches.iter().map(String::as_str).filter(|b| status.has_unpushed(b)).collect()
    }

    pub fn has_branch_for(&self, issue_key: &str) -> bool {
        self.status.as_ref().is_some_and(|s| s.branches.iter().any(|b| ultira_git::branch_mentions(b, issue_key)))
    }

    /// Branches for other tickets of the same Jira space (`PAY-311` for `PAY-330`): where the
    /// space's code usually lives.
    pub fn space_branches(&self, issue_key: &str) -> usize {
        let Some((space, _)) = issue_key.split_once('-') else { return 0 };
        let of_space = |b: &&String| ultira_git::issue_key(b).is_some_and(|k| k.split_once('-').is_some_and(|(s, _)| s == space));
        self.status.as_ref().map_or(0, |s| s.branches.iter().filter(of_space).count())
    }
}

/// Folders scanned by default: `~/Projects`, JetBrains' `~/*Projects` and the usual `~/code`-style roots.
pub fn default_roots() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return Vec::new() };
    let mut roots: Vec<PathBuf> = ["code", "src", "dev", "repos", "git", "workspace"]
        .iter()
        .map(|d| home.join(d))
        .filter(|p| p.is_dir())
        .collect();
    if let Ok(entries) = std::fs::read_dir(&home) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with("Projects") && entry.path().is_dir() {
                roots.push(entry.path());
            }
        }
    }
    roots.sort();
    roots
}

pub fn scan(roots: &[PathBuf]) -> (Arc<Catalog>, Vec<Project>) {
    let catalog = Arc::new(Catalog::load());
    let paths = ultira_git::discover(roots, 3);

    // `git status` per repo is I/O bound; fan out across a handful of threads.
    let chunks: Vec<&[PathBuf]> = paths.chunks(paths.len().div_ceil(8).max(1)).collect();
    let mut projects: Vec<Project> = std::thread::scope(|s| {
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| s.spawn(|| chunk.iter().map(|p| project(&catalog, p)).collect::<Vec<_>>()))
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    projects.sort_by_key(|p| p.name.to_lowercase());
    (catalog, projects)
}

/// Folder name; submodules are prefixed with their superproject (`infra › repos/fvk`).
fn display_name(path: &Path) -> String {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match ultira_git::superproject(path) {
        Some(parent) => format!("{} › {}", display_name(&parent), path.strip_prefix(&parent).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| name(path))),
        None => name(path),
    }
}

pub fn project(catalog: &Catalog, path: &Path) -> Project {
    let preferred = catalog.preferred(path).map(|(ide, s)| (ide.id.clone(), s.map(|s| s.reason)));
    let mut alternatives = catalog.suggest(path);
    for ide in &catalog.installed {
        if !alternatives.iter().any(|s| s.ide_id == ide.id) {
            alternatives.push(Suggestion { ide_id: ide.id.clone(), score: 0, reason: String::new() });
        }
    }
    alternatives.retain(|s| Some(&s.ide_id) != preferred.as_ref().map(|p| &p.0));

    let usage: Vec<_> = catalog.usage.iter().filter(|u| u.project.starts_with(path)).collect();
    let ide_last = usage.iter().filter_map(|u| u.last_opened).max();
    let git_last = std::fs::metadata(path.join(".git/index")).and_then(|m| m.modified()).ok();

    let icon = ["icon_dark.svg", "icon.svg", "icon_dark.png", "icon.png"].iter().map(|f| path.join(".idea").join(f)).find(|p| p.is_file());

    Project {
        icon,
        last_used: ide_last.max(git_last),
        ide_uses: usage.len(),
        name: display_name(path),
        path: path.to_path_buf(),
        status: ultira_git::status(path).ok(),
        languages: ultira_ide::detect_languages(path),
        used_by: catalog.used_by(path).iter().map(|u| u.ide_id.clone()).collect(),
        preferred,
        alternatives,
    }
}
