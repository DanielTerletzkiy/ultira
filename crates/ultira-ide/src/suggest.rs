//! Picks an installed IDE for a project from its languages and from how you open similar projects.

use std::collections::HashMap;
use std::path::Path;

use crate::{Catalog, product_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    Go,
    Web,
    Python,
    Php,
    Ruby,
    Jvm,
    Cpp,
    DotNet,
    Swift,
    Infra,
}

impl Language {
    pub fn label(self) -> &'static str {
        match self {
            Language::Rust => "Rust",
            Language::Go => "Go",
            Language::Web => "JS/TS",
            Language::Python => "Python",
            Language::Php => "PHP",
            Language::Ruby => "Ruby",
            Language::Jvm => "JVM",
            Language::Cpp => "C/C++",
            Language::DotNet => ".NET",
            Language::Swift => "Swift",
            Language::Infra => "Infra",
        }
    }

    /// Installed IDEs that suit the language, best first, with a base score.
    fn preferences(self) -> &'static [(&'static str, u32)] {
        match self {
            Language::Rust => &[("RR", 10), ("CL", 6), ("zed", 5), ("vscode", 4), ("cursor", 4)],
            Language::Go => &[("GO", 10), ("IU", 7), ("zed", 4), ("vscode", 4), ("cursor", 4)],
            Language::Web => &[("WS", 10), ("IU", 8), ("PS", 6), ("vscode", 6), ("cursor", 6), ("zed", 4)],
            Language::Python => &[("PY", 10), ("PC", 10), ("IU", 7), ("vscode", 5), ("cursor", 5)],
            Language::Php => &[("PS", 10), ("IU", 7), ("vscode", 4)],
            Language::Ruby => &[("RM", 10), ("IU", 7), ("vscode", 4)],
            Language::Jvm => &[("IU", 10), ("IC", 9), ("vscode", 3)],
            Language::Cpp => &[("CL", 10), ("vscode", 5), ("xcode", 4)],
            Language::DotNet => &[("RD", 10), ("vscode", 5)],
            Language::Swift => &[("xcode", 10), ("CL", 4)],
            Language::Infra => &[("PY", 7), ("IU", 7), ("GO", 5), ("vscode", 6), ("cursor", 6)],
        }
    }
}

/// Marker files at the project root, checked in order: the first match is the primary language.
pub fn detect_languages(project: &Path) -> Vec<Language> {
    const MARKERS: &[(&str, Language)] = &[
        ("Cargo.toml", Language::Rust),
        ("go.mod", Language::Go),
        ("Package.swift", Language::Swift),
        ("pom.xml", Language::Jvm),
        ("build.gradle", Language::Jvm),
        ("build.gradle.kts", Language::Jvm),
        ("composer.json", Language::Php),
        ("Gemfile", Language::Ruby),
        ("pyproject.toml", Language::Python),
        ("requirements.txt", Language::Python),
        ("setup.py", Language::Python),
        ("CMakeLists.txt", Language::Cpp),
        ("platformio.ini", Language::Cpp),
        ("package.json", Language::Web),
        ("ansible.cfg", Language::Infra),
        ("Puppetfile", Language::Infra),
        ("main.tf", Language::Infra),
    ];
    const EXTENSIONS: &[(&str, Language)] = &[
        ("csproj", Language::DotNet),
        ("sln", Language::DotNet),
        ("xcodeproj", Language::Swift),
        ("tf", Language::Infra),
    ];

    let mut langs: Vec<Language> = Vec::new();
    let mut push = |l| {
        if !langs.contains(&l) {
            langs.push(l)
        }
    };
    for (file, lang) in MARKERS {
        if project.join(file).exists() {
            push(*lang);
        }
    }
    if let Ok(entries) = std::fs::read_dir(project) {
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
            if let Some((_, lang)) = EXTENSIONS.iter().find(|(e, _)| *e == ext) {
                push(*lang);
            }
        }
    }
    langs
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub ide_id: String,
    pub score: u32,
    /// Human-readable "why", e.g. "Rust project · you used RustRover for 3 Rust projects".
    pub reason: String,
}

pub(crate) fn suggest(catalog: &Catalog, project: &Path) -> Vec<Suggestion> {
    let langs = detect_languages(project);
    let habits = habits(catalog, langs.first().copied());
    let mut scores: HashMap<&str, (u32, String)> = HashMap::new();

    for (rank, lang) in langs.iter().enumerate() {
        // Secondary languages (e.g. package.json in a Go repo) count for less.
        let weight = if rank == 0 { 1 } else { 0 };
        for &(id, base) in lang.preferences() {
            if catalog.ide(id).is_none() {
                continue;
            }
            let entry = scores.entry(id).or_insert((0, format!("{} project", lang.label())));
            entry.0 += base * weight + base / 3;
        }
    }

    for (id, count) in &habits {
        if catalog.ide(id).is_none() {
            continue;
        }
        let label = match langs.first() {
            Some(l) => format!("you opened {count} {} project{} in it", l.label(), if *count == 1 { "" } else { "s" }),
            None => format!("your most used IDE ({count} projects)"),
        };
        let entry = scores.entry(id.as_str()).or_insert((0, String::new()));
        entry.0 += (*count as u32 * 2).min(12);
        entry.1 = if entry.1.is_empty() { label } else { format!("{} · {label}", entry.1) };
    }

    let mut list: Vec<Suggestion> = scores
        .into_iter()
        .map(|(id, (score, reason))| Suggestion { ide_id: id.to_string(), score, reason })
        .collect();
    list.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| product_name(&a.ide_id).cmp(product_name(&b.ide_id))));
    list
}

/// How many distinct projects of `lang` (or of any language when `None`) each IDE has opened.
fn habits(catalog: &Catalog, lang: Option<Language>) -> HashMap<String, usize> {
    let mut seen = std::collections::HashSet::new();
    let mut counts = HashMap::new();
    for usage in &catalog.usage {
        if !seen.insert((&usage.ide_id, &usage.project)) {
            continue;
        }
        let matches = match lang {
            Some(l) => catalog.usage_language(&usage.project) == Some(l),
            None => true,
        };
        if matches {
            *counts.entry(usage.ide_id.clone()).or_default() += 1;
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Family, Ide, Usage};
    use std::path::PathBuf;

    fn ide(id: &str) -> Ide {
        Ide {
            id: id.into(),
            name: product_name(id).into(),
            family: Family::JetBrains,
            version: None,
            app_path: PathBuf::new(),
            launcher: None,
            icon: None,
        }
    }

    fn project_with(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            std::fs::write(dir.path().join(f), "").unwrap();
        }
        dir
    }

    #[test]
    fn detects_primary_language_first() {
        let p = project_with(&["package.json", "go.mod"]);
        assert_eq!(detect_languages(p.path()), vec![Language::Go, Language::Web]);
        let p = project_with(&["infra.tf"]);
        assert_eq!(detect_languages(p.path()), vec![Language::Infra]);
    }

    #[test]
    fn suggests_language_ide_among_installed() {
        let catalog = Catalog::new(vec![ide("GO"), ide("WS"), ide("vscode")], vec![]);
        let p = project_with(&["go.mod", "package.json"]);
        let s = catalog.suggest(p.path());
        assert_eq!(s[0].ide_id, "GO");
        assert!(s[0].reason.starts_with("Go project"));
        // RustRover isn't installed, so a Rust project falls back to VS Code.
        let p = project_with(&["Cargo.toml"]);
        assert_eq!(catalog.suggest(p.path())[0].ide_id, "vscode");
    }

    #[test]
    fn habits_break_ties() {
        let other = project_with(&["ansible.cfg"]);
        let catalog = Catalog::new(
            vec![ide("PY"), ide("IU")],
            vec![Usage { project: other.path().to_path_buf(), ide_id: "IU".into(), last_opened: None }],
        );
        let p = project_with(&["ansible.cfg"]);
        let s = catalog.suggest(p.path());
        assert_eq!(s[0].ide_id, "IU");
        assert!(s[0].reason.contains("you opened 1 Infra project in it"), "{}", s[0].reason);
    }

    #[test]
    fn preferred_prefers_last_used() {
        let p = project_with(&["Cargo.toml"]);
        let catalog = Catalog::new(
            vec![ide("RR"), ide("GO")],
            vec![Usage { project: p.path().to_path_buf(), ide_id: "GO".into(), last_opened: None }],
        );
        let (ide, why) = catalog.preferred(p.path()).unwrap();
        assert_eq!((ide.id.as_str(), why), ("GO", None));
    }

    #[test]
    fn a_default_beats_the_latest_opening() {
        let p = project_with(&["Cargo.toml"]);
        let mut catalog = Catalog::new(vec![ide("RR"), ide("zed")], vec![]);
        let at = |secs| Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs));
        catalog.add_usage(Usage { project: p.path().to_path_buf(), ide_id: "zed".into(), last_opened: at(10) });
        assert_eq!(catalog.preferred(p.path()).unwrap().0.id, "zed");
        catalog.set_default(p.path(), Some("RR".into()));
        catalog.add_usage(Usage { project: p.path().to_path_buf(), ide_id: "zed".into(), last_opened: at(20) });
        assert_eq!(catalog.preferred(p.path()).unwrap().0.id, "RR");
        catalog.set_default(p.path(), None);
        assert_eq!(catalog.preferred(p.path()).unwrap().0.id, "zed");
    }

    #[test]
    fn visits_count_as_use_but_pick_no_ide() {
        let p = project_with(&["Cargo.toml"]);
        let mut catalog = Catalog::new(vec![ide("RR"), ide("zed")], vec![]);
        let at = |secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        assert_eq!(catalog.last_opened(p.path()), None);
        catalog.add_usage(Usage { project: p.path().join("sub"), ide_id: "zed".into(), last_opened: Some(at(10)) });
        assert_eq!(catalog.last_opened(p.path()), Some(at(10)));
        catalog.add_visit(p.path().to_path_buf(), at(30));
        catalog.add_visit(p.path().to_path_buf(), at(20));
        assert_eq!(catalog.last_opened(p.path()), Some(at(30)));
        assert_eq!(catalog.preferred(p.path()).unwrap().0.id, "zed");
        assert_eq!(catalog.used_by(p.path()).len(), 1);
    }
}
