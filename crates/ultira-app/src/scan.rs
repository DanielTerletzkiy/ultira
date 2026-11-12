//! Builds the project list off the UI thread: discovery, git status and IDE lookups.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::sync::Arc;

use ultira_atlassian::{Config, ProjectPrefs};
use ultira_git::RepoStatus;
use ultira_ide::{Catalog, Language, Suggestion, Usage};

#[derive(Debug, Clone)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
    pub status: Option<RepoStatus>,
    /// Branches whose commits are all in the default branch, with why a cleanup leaves one alone
    /// (`None`: it may go), from `ultira_git::merged_branches`.
    pub merged: Vec<(String, Option<ultira_git::Kept>)>,
    pub languages: Vec<Language>,
    /// IDE ids that opened this project (in Ultira or on their own), most recent first.
    pub used_by: Vec<String>,
    /// IDE to open with, and why when it isn't simply the one used last.
    pub preferred: Option<(String, Option<String>)>,
    /// IDEs that suit the project or opened it: the preferred one, then best fit first.
    pub ides: Vec<Suggestion>,
    /// Every other installed IDE.
    pub other_ides: Vec<String>,
    /// When an IDE last opened it, through Ultira or on its own. The git index changing only
    /// counts for projects no IDE ever opened: any git command (yours or a tool's) touches it.
    pub last_used: Option<SystemTime>,
    /// How many IDE history entries point at it (subfolders, worktrees and Ultira's own included).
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

/// `~/x` → `$HOME/x`; other paths as they are.
pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), dirs::home_dir()) {
        (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => PathBuf::from(path),
    }
}

/// The folders to scan: the default ones not removed, plus the ones added in Settings.
pub fn roots(prefs: &ProjectPrefs) -> Vec<PathBuf> {
    let skipped: Vec<PathBuf> = prefs.skipped_roots.iter().map(|r| expand(r)).collect();
    let mut roots: Vec<PathBuf> = default_roots().into_iter().filter(|r| !skipped.contains(r)).chain(prefs.roots.iter().map(|r| expand(r))).collect();
    roots.sort();
    roots.dedup();
    roots
}

/// Repositories and folders left out of the list.
pub fn hidden(prefs: &ProjectPrefs) -> Vec<PathBuf> {
    prefs.hidden.iter().map(|h| expand(h)).collect()
}

/// The IDEs' own history plus what Ultira remembers: projects opened through it, and defaults.
fn catalog(prefs: &ProjectPrefs) -> Catalog {
    let mut catalog = Catalog::load();
    for (path, opened) in &prefs.opened {
        catalog.add_usage(Usage { project: PathBuf::from(path), ide_id: opened.ide.clone(), last_opened: Some(UNIX_EPOCH + Duration::from_secs(opened.at)) });
    }
    for (path, ide) in &prefs.default_ide {
        catalog.set_default(Path::new(path), Some(ide.clone()));
    }
    catalog
}

pub fn scan(config: &Config) -> (Arc<Catalog>, Vec<Project>) {
    let catalog = Arc::new(catalog(&config.projects));
    let hidden = hidden(&config.projects);
    let mut paths = ultira_git::discover(&roots(&config.projects), 3);
    paths.retain(|p| !hidden.iter().any(|h| p.starts_with(h)));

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
    let icon = ["icon_dark.svg", "icon.svg", "icon_dark.png", "icon.png"].iter().map(|f| path.join(".idea").join(f)).find(|p| p.is_file());
    let status = ultira_git::status(path).ok();
    let mut project = Project {
        icon,
        last_used: None,
        ide_uses: 0,
        name: display_name(path),
        path: path.to_path_buf(),
        merged: status.as_ref().map(|s| ultira_git::merged_branches(path, s)).unwrap_or_default(),
        status,
        languages: ultira_ide::detect_languages(path),
        used_by: Vec::new(),
        preferred: None,
        ides: Vec::new(),
        other_ides: Vec::new(),
    };
    project.rank_ides(catalog);
    project
}

impl Project {
    /// Re-reads which IDEs opened the project, which one it opens in, and the rest in order.
    pub fn rank_ides(&mut self, catalog: &Catalog) {
        let path = self.path.as_path();
        let default = catalog.default_for(path).map(|ide| ide.id.clone());
        self.preferred = catalog.preferred(path).map(|(ide, s)| {
            let why = if default.as_ref() == Some(&ide.id) { Some("your default for this project".to_string()) } else { s.map(|s| s.reason) };
            (ide.id.clone(), why)
        });
        self.used_by = catalog.used_by(path).iter().map(|u| u.ide_id.clone()).collect();

        let mut ides: Vec<Suggestion> = catalog.suggest(path);
        for id in self.used_by.iter().filter(|id| catalog.ide(id).is_some()) {
            if !ides.iter().any(|s| &s.ide_id == id) {
                ides.push(Suggestion { ide_id: id.clone(), score: 0, reason: "opened this project before".into() });
            }
        }
        if let Some((id, why)) = &self.preferred {
            match ides.iter().position(|s| &s.ide_id == id) {
                Some(at) => ides[..=at].rotate_right(1),
                None => ides.insert(0, Suggestion { ide_id: id.clone(), score: 0, reason: why.clone().unwrap_or_default() }),
            }
        }
        // Nothing to go on (no known language, never opened): every IDE is as good as another.
        let others: Vec<String> = catalog.installed.iter().map(|ide| ide.id.clone()).filter(|id| !ides.iter().any(|s| &s.ide_id == id)).collect();
        if ides.is_empty() {
            self.ides = others.into_iter().map(|ide_id| Suggestion { ide_id, score: 0, reason: String::new() }).collect();
            self.other_ides = Vec::new();
        } else {
            self.ides = ides;
            self.other_ides = others;
        }

        let usage: Vec<_> = catalog.usage.iter().filter(|u| u.project.starts_with(path)).collect();
        self.ide_uses = usage.len();
        self.last_used = usage.iter().filter_map(|u| u.last_opened).max().or_else(|| std::fs::metadata(path.join(".git/index")).and_then(|m| m.modified()).ok());
    }
}
