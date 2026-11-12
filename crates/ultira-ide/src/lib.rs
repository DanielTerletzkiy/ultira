//! Knows which IDEs are installed, which of them opened which project, and which one
//! should open a project nobody has opened yet.

mod detect;
mod icon;
mod suggest;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use anyhow::{Context, Result};

pub use suggest::{Language, Suggestion, detect_languages};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    JetBrains,
    VsCode,
    Zed,
    Xcode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ide {
    /// JetBrains product code (`GO`, `RR`, …) or a fixed id for other editors (`vscode`, `cursor`, …).
    pub id: String,
    pub name: String,
    pub family: Family,
    pub version: Option<String>,
    /// `.app` bundle on macOS, install directory elsewhere.
    pub app_path: PathBuf,
    /// Executable that accepts a project path; used outside macOS.
    pub launcher: Option<PathBuf>,
    /// The app's own icon as a cached PNG (macOS), when it could be extracted.
    pub icon: Option<PathBuf>,
}

/// One "IDE X opened project Y" record from an IDE's own recent-projects store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    pub project: PathBuf,
    pub ide_id: String,
    pub last_opened: Option<SystemTime>,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub installed: Vec<Ide>,
    pub usage: Vec<Usage>,
    /// Primary language of every project in `usage`, so suggestions don't hit the disk repeatedly.
    usage_languages: HashMap<PathBuf, Option<Language>>,
    /// The IDE a project always opens in, whatever opened it last.
    defaults: HashMap<PathBuf, String>,
    /// When a project was last opened somewhere besides an IDE (a terminal, Finder).
    visits: HashMap<PathBuf, SystemTime>,
}

impl Catalog {
    /// Reads every supported IDE store on this machine. Missing stores are simply skipped.
    pub fn load() -> Self {
        let mut usage = detect::jetbrains_usage();
        usage.extend(detect::vscode_like_usage());
        let mut installed = detect::installed();
        for ide in &mut installed {
            ide.icon = icon::png(ide);
        }
        Catalog::new(installed, usage)
    }

    pub fn new(installed: Vec<Ide>, usage: Vec<Usage>) -> Self {
        let usage_languages = usage
            .iter()
            .map(|u| (u.project.clone(), detect_languages(&u.project).first().copied()))
            .collect();
        Catalog { installed, usage, usage_languages, defaults: HashMap::new(), visits: HashMap::new() }
    }

    /// Records an opening the IDEs' own stores don't have (yet), such as one through Ultira.
    pub fn add_usage(&mut self, usage: Usage) {
        let language = detect_languages(&usage.project).first().copied();
        self.usage_languages.entry(usage.project.clone()).or_insert(language);
        self.usage.push(usage);
    }

    /// Records `project` opened somewhere besides an IDE at `at`: it counts as using it, but no
    /// IDE comes of it.
    pub fn add_visit(&mut self, project: PathBuf, at: SystemTime) {
        let last = self.visits.entry(project).or_insert(at);
        *last = (*last).max(at);
    }

    /// When `project`, or a folder inside it, was last opened: in an IDE or elsewhere.
    pub fn last_opened(&self, project: &Path) -> Option<SystemTime> {
        let ides = self.usage.iter().filter(|u| u.project.starts_with(project)).filter_map(|u| u.last_opened);
        let visits = self.visits.iter().filter(|(path, _)| path.starts_with(project)).map(|(_, at)| *at);
        ides.chain(visits).max()
    }

    /// Makes `project` always open in `ide`; `None` goes back to the last used one.
    pub fn set_default(&mut self, project: &Path, ide: Option<String>) {
        match ide {
            Some(id) => self.defaults.insert(project.to_path_buf(), id),
            None => self.defaults.remove(project),
        };
    }

    /// The installed IDE set as `project`'s default.
    pub fn default_for(&self, project: &Path) -> Option<&Ide> {
        self.ide(self.defaults.get(project)?)
    }

    pub(crate) fn usage_language(&self, project: &Path) -> Option<Language> {
        self.usage_languages.get(project).copied().flatten()
    }

    pub fn ide(&self, id: &str) -> Option<&Ide> {
        self.installed.iter().find(|i| i.id == id)
    }

    /// Distinct IDEs that opened `project` or a folder inside it, most recent first.
    pub fn used_by(&self, project: &Path) -> Vec<&Usage> {
        let mut hits: Vec<&Usage> = self.usage.iter().filter(|u| u.project.starts_with(project)).collect();
        hits.sort_by_key(|u| std::cmp::Reverse(u.last_opened));
        let mut seen = std::collections::HashSet::new();
        hits.retain(|u| seen.insert(&u.ide_id));
        hits
    }

    /// The installed IDE this project should open in: its default, else the last one used, else
    /// the best suggestion.
    pub fn preferred(&self, project: &Path) -> Option<(&Ide, Option<Suggestion>)> {
        if let Some(ide) = self.default_for(project).or_else(|| self.used_by(project).iter().find_map(|u| self.ide(&u.ide_id))) {
            return Some((ide, None));
        }
        let suggestion = self.suggest(project).into_iter().next()?;
        Some((self.ide(&suggestion.ide_id)?, Some(suggestion)))
    }

    pub fn suggest(&self, project: &Path) -> Vec<Suggestion> {
        suggest::suggest(self, project)
    }
}

/// Opens `path` as a project in `ide`, detached from this process.
pub fn open(ide: &Ide, path: &Path) -> Result<()> {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg("-a").arg(&ide.app_path).arg(path);
        c
    } else {
        let launcher = ide.launcher.as_ref().context("IDE has no launcher")?;
        let mut c = Command::new(launcher);
        c.arg(path);
        c
    };
    cmd.spawn().with_context(|| format!("launching {}", ide.name))?;
    Ok(())
}

pub fn product_name(id: &str) -> &str {
    match id {
        "IU" | "IC" | "IIU" | "IIC" => "IntelliJ IDEA",
        "GO" => "GoLand",
        "WS" => "WebStorm",
        "PY" | "PC" => "PyCharm",
        "RR" => "RustRover",
        "CL" => "CLion",
        "RM" => "RubyMine",
        "PS" => "PhpStorm",
        "RD" => "Rider",
        "DB" => "DataGrip",
        "vscode" => "VS Code",
        "cursor" => "Cursor",
        "zed" => "Zed",
        "xcode" => "Xcode",
        other => other,
    }
}

/// Two-letter badge shown in the UI, mirroring the JetBrains icon lettering.
pub fn short_label(id: &str) -> &str {
    match id {
        "IU" | "IC" | "IIU" | "IIC" => "IJ",
        "vscode" => "VS",
        "cursor" => "Cu",
        "zed" => "Ze",
        "xcode" => "Xc",
        other => other,
    }
}
