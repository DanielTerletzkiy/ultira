//! Reads installed IDEs and recent-project stores from their on-disk formats.

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde::Deserialize;

use crate::{Family, Ide, Usage};

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

/// `~/Library/Application Support`, `~/.config` or `%APPDATA%`.
fn config_root() -> PathBuf {
    dirs::config_dir().unwrap_or_default()
}

fn jetbrains_root() -> PathBuf {
    config_root().join("JetBrains")
}

fn toolbox_state() -> PathBuf {
    if cfg!(target_os = "macos") {
        jetbrains_root().join("Toolbox/state.json")
    } else {
        dirs::data_local_dir().unwrap_or_default().join("JetBrains/Toolbox/state.json")
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolboxState {
    #[serde(default)]
    tools: Vec<ToolboxTool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolboxTool {
    product_code: Option<String>,
    display_name: String,
    display_version: Option<String>,
    install_location: PathBuf,
    launch_command: Option<String>,
}

pub fn installed() -> Vec<Ide> {
    let mut ides = toolbox_ides();
    for ide in standalone_ides() {
        if !ides.iter().any(|i| i.id == ide.id) {
            ides.push(ide);
        }
    }
    ides.sort_by(|a, b| a.name.cmp(&b.name));
    ides
}

fn toolbox_ides() -> Vec<Ide> {
    let Ok(raw) = std::fs::read_to_string(toolbox_state()) else { return Vec::new() };
    let Ok(state) = serde_json::from_str::<ToolboxState>(&raw) else { return Vec::new() };
    state
        .tools
        .into_iter()
        // Fleet & co. have no product code and no project launcher.
        .filter_map(|t| {
            Some(Ide {
                id: t.product_code?,
                name: t.display_name,
                family: Family::JetBrains,
                version: t.display_version,
                launcher: t.launch_command.filter(|c| !c.is_empty()).map(PathBuf::from),
                app_path: t.install_location,
                icon: None,
            })
        })
        .filter(|i| i.app_path.exists())
        .collect()
}

/// Editors installed without Toolbox, found at their conventional locations.
fn standalone_ides() -> Vec<Ide> {
    const KNOWN: &[(&str, &str, Family, &str, &str)] = &[
        // id, name, family, macOS bundle, other-OS executable name
        ("vscode", "VS Code", Family::VsCode, "Visual Studio Code.app", "code"),
        ("cursor", "Cursor", Family::VsCode, "Cursor.app", "cursor"),
        ("zed", "Zed", Family::Zed, "Zed.app", "zed"),
        ("xcode", "Xcode", Family::Xcode, "Xcode.app", ""),
        ("IU", "IntelliJ IDEA", Family::JetBrains, "IntelliJ IDEA.app", "idea"),
        ("GO", "GoLand", Family::JetBrains, "GoLand.app", "goland"),
        ("WS", "WebStorm", Family::JetBrains, "WebStorm.app", "webstorm"),
        ("PY", "PyCharm", Family::JetBrains, "PyCharm.app", "pycharm"),
        ("RR", "RustRover", Family::JetBrains, "RustRover.app", "rustrover"),
        ("CL", "CLion", Family::JetBrains, "CLion.app", "clion"),
        ("PS", "PhpStorm", Family::JetBrains, "PhpStorm.app", "phpstorm"),
        ("RM", "RubyMine", Family::JetBrains, "RubyMine.app", "rubymine"),
    ];
    let mut found = Vec::new();
    for &(id, name, family, bundle, exe) in KNOWN {
        let location = if cfg!(target_os = "macos") {
            [PathBuf::from("/Applications"), home().join("Applications")]
                .into_iter()
                .map(|dir| dir.join(bundle))
                .find(|p| p.exists())
                .map(|p| (p, None))
        } else if exe.is_empty() {
            None
        } else {
            which(exe).map(|p| (p.clone(), Some(p)))
        };
        if let Some((app_path, launcher)) = location {
            found.push(Ide { id: id.into(), name: name.into(), family, version: None, app_path, launcher, icon: None });
        }
    }
    found
}

fn which(exe: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &["exe", "cmd", "bat"] } else { &[""] };
    std::env::split_paths(&std::env::var_os("PATH")?).find_map(|dir| {
        exts.iter().map(|ext| dir.join(exe).with_extension(ext)).find(|p| p.is_file())
    })
}

/// Every `<Product><Version>/options/recentProjects.xml` under the JetBrains config root.
pub fn jetbrains_usage() -> Vec<Usage> {
    let Ok(dirs) = std::fs::read_dir(jetbrains_root()) else { return Vec::new() };
    let home = home();
    let mut usage = Vec::new();
    for dir in dirs.flatten() {
        let file = dir.path().join("options/recentProjects.xml");
        let Ok(xml) = std::fs::read_to_string(&file) else { continue };
        let fallback = product_code_from_dir(&dir.file_name().to_string_lossy());
        usage.extend(parse_recent_projects(&xml, &home, fallback));
    }
    usage
}

fn product_code_from_dir(dir: &str) -> Option<&'static str> {
    const PREFIXES: &[(&str, &str)] = &[
        ("IntelliJIdea", "IU"), ("IdeaIC", "IC"), ("GoLand", "GO"), ("WebStorm", "WS"),
        ("PyCharm", "PY"), ("RustRover", "RR"), ("CLion", "CL"), ("RubyMine", "RM"),
        ("PhpStorm", "PS"), ("Rider", "RD"), ("DataGrip", "DB"),
    ];
    PREFIXES.iter().find(|(p, _)| dir.starts_with(p)).map(|(_, c)| *c)
}

/// Pulls `(path, productionCode, activationTimestamp)` out of each `<entry key="…">` block.
/// The format is stable but deliberately parsed loosely so new attributes don't break it.
fn parse_recent_projects(xml: &str, home: &Path, fallback_code: Option<&str>) -> Vec<Usage> {
    let mut usage = Vec::new();
    for block in xml.split("<entry key=\"").skip(1) {
        let Some(key_end) = block.find('"') else { continue };
        let raw_path = &block[..key_end];
        // Only the RecentProjectMetaInfo entries are projects; other maps reuse <entry>.
        let body = &block[..block.find("</entry>").unwrap_or(block.len())];
        if !body.contains("RecentProjectMetaInfo") {
            continue;
        }
        let path = raw_path.replace("$USER_HOME$", &home.to_string_lossy());
        let ide_id = option_value(body, "productionCode").or(fallback_code.map(str::to_string));
        let Some(ide_id) = ide_id else { continue };
        let last_opened = ["activationTimestamp", "projectOpenTimestamp"]
            .iter()
            .find_map(|k| option_value(body, k)?.parse::<u64>().ok())
            .map(|ms| UNIX_EPOCH + Duration::from_millis(ms));
        usage.push(Usage { project: PathBuf::from(path), ide_id, last_opened });
    }
    usage
}

fn option_value(body: &str, name: &str) -> Option<String> {
    let needle = format!("<option name=\"{name}\" value=\"");
    let start = body.find(&needle)? + needle.len();
    let end = body[start..].find('"')?;
    Some(body[start..start + end].to_string())
}

/// VS Code and its forks keep recents in a SQLite key/value table, newest first, without timestamps.
/// We approximate: the newest entry gets the database's mtime, each older one a minute less.
pub fn vscode_like_usage() -> Vec<Usage> {
    let mut usage = Vec::new();
    for (id, dir) in [("vscode", "Code"), ("cursor", "Cursor")] {
        let db = config_root().join(dir).join("User/globalStorage/state.vscdb");
        if let Some(entries) = read_vscode_recents(&db) {
            let newest = std::fs::metadata(&db).and_then(|m| m.modified()).ok();
            for (i, project) in entries.into_iter().enumerate() {
                let last_opened = newest.map(|t| t - Duration::from_secs(60 * i as u64));
                usage.push(Usage { project, ide_id: id.into(), last_opened });
            }
        }
    }
    usage
}

fn read_vscode_recents(db: &Path) -> Option<Vec<PathBuf>> {
    let conn = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let json: String = conn
        .query_row("SELECT value FROM ItemTable WHERE key = 'history.recentlyOpenedPathsList'", [], |r| r.get(0))
        .ok()?;
    Some(parse_vscode_recents(&json))
}

fn parse_vscode_recents(json: &str) -> Vec<PathBuf> {
    #[derive(Deserialize)]
    struct List {
        entries: Vec<Entry>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Entry {
        folder_uri: Option<String>,
    }
    let Ok(list) = serde_json::from_str::<List>(json) else { return Vec::new() };
    list.entries
        .into_iter()
        .filter_map(|e| e.folder_uri?.strip_prefix("file://").map(percent_decode))
        .map(PathBuf::from)
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_jetbrains_recent_projects() {
        let xml = r#"<application><component name="RecentProjectsManager">
          <option name="additionalInfo"><map>
            <entry key="$USER_HOME$/Projects/infra">
              <value><RecentProjectMetaInfo frameTitle="infra">
                <option name="activationTimestamp" value="1777270915116" />
                <option name="productionCode" value="GO" />
              </RecentProjectMetaInfo></value>
            </entry>
            <entry key="/opt/legacy">
              <value><RecentProjectMetaInfo><option name="build" value="PY-1" /></RecentProjectMetaInfo></value>
            </entry>
          </map></option>
          <option name="groups"><map><entry key="not-a-project" value="x" /></map></option>
        </component></application>"#;
        let usage = parse_recent_projects(xml, Path::new("/Users/me"), Some("PY"));
        assert_eq!(usage.len(), 2);
        assert_eq!(usage[0].project, PathBuf::from("/Users/me/Projects/infra"));
        assert_eq!(usage[0].ide_id, "GO");
        assert_eq!(usage[0].last_opened, Some(UNIX_EPOCH + Duration::from_millis(1777270915116)));
        assert_eq!(usage[1].ide_id, "PY");
        assert_eq!(usage[1].last_opened, None);
    }

    #[test]
    fn parses_vscode_recents() {
        let json = r#"{"entries":[{"folderUri":"file:///Users/me/My%20Project"},{"fileUri":"file:///x.txt"},
            {"folderUri":"vscode-remote://ssh/x"}]}"#;
        assert_eq!(parse_vscode_recents(json), vec![PathBuf::from("/Users/me/My Project")]);
    }

    #[test]
    fn product_codes_from_config_dirs() {
        assert_eq!(product_code_from_dir("IntelliJIdea2026.3"), Some("IU"));
        assert_eq!(product_code_from_dir("RustRover2026.2"), Some("RR"));
        assert_eq!(product_code_from_dir("Toolbox"), None);
    }
}
