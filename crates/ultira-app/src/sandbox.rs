//! Sandboxed test runs (dev builds with the `screenshot` feature and `ULTIRA_SANDBOX=<dir>`, see
//! scripts/sandbox): whatever would reach outside the app — IDE windows, browser tabs, Finder,
//! system notifications, terminals and agents, Claude Code's config, the clipboard — is appended
//! to `<dir>/actions.log` instead of happening. Outside a sandbox every helper does the real thing.

use std::io::Write;
use std::path::{Path, PathBuf};

use gpui_kit::*;
use ultira_agents::{Agent, Focused, Keys, NotEnded, Seat, Start, Started, Surface, Target, Terminal};

fn dir() -> Option<PathBuf> {
    std::env::var_os("ULTIRA_SANDBOX").filter(|_| cfg!(feature = "screenshot")).map(PathBuf::from)
}

pub(crate) fn active() -> bool {
    dir().is_some()
}

/// In a sandbox, records `what` instead of doing it and returns true; outside one, false (go ahead).
pub(crate) fn intercept(kind: &str, what: &str) -> bool {
    let Some(dir) = dir() else { return false };
    let line = format!("{}\t{kind}\t{}\n", chrono::Local::now().to_rfc3339(), what.replace('\n', " · "));
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("actions.log")) {
        let _ = file.write_all(line.as_bytes());
    }
    true
}

pub(crate) fn open_url(cx: &mut App, url: &str) {
    if !intercept("browser", url) {
        cx.open_url(url);
    }
}

/// Shows a notification; in a sandbox, records it with its tag and actions, which
/// `sbx ctl NAME notification` picks (see [`crate::drive`]).
pub(crate) fn notify(cx: &mut App, note: SystemNotification) {
    let actions = note.actions.iter().map(|a| format!("{} “{}”", a.id, a.label)).collect::<Vec<_>>().join(", ");
    let actions = if actions.is_empty() { String::new() } else { format!(" · actions {actions}") };
    if !intercept("notification", &format!("{} — {} · tag {}{actions}", note.title, note.body, note.tag)) {
        cx.show_system_notification(note);
    }
}

/// Takes back a notification nothing can be done from any more.
pub(crate) fn dismiss_notification(cx: &mut App, tag: &str) {
    if !intercept("notification-dismiss", tag) {
        cx.dismiss_system_notification(tag);
    }
}

pub(crate) fn copy(cx: &mut App, text: String) {
    if !intercept("clipboard", &text) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
}

pub(crate) fn open_in_ide(ide: &ultira_ide::Ide, path: &Path) -> anyhow::Result<()> {
    if intercept("ide", &format!("{} opens {}", ide.name, path.display())) {
        return Ok(());
    }
    ultira_ide::open(ide, path)
}

/// Starts an agent; in a sandbox, a stand-in session appears instead (a sleeping process registered
/// like Claude Code registers its sessions), so Ultira's agent tracking sees it start working.
pub(crate) fn start_agent(start: &Start, target: Target, terminal: Terminal) -> Result<Started, String> {
    let how = match target {
        Target::Desktop => start.tool.desktop_url(&start.folder, &start.prompt).unwrap_or_default(),
        Target::Cli => format!("{terminal:?} in {}: {}", start.folder.display(), start.tool.cli_command(start)),
    };
    if !intercept("agent", &how) {
        return ultira_agents::start(start, target, terminal);
    }
    fake_session(start, target).map(|()| Started::Opened)
}

/// Brings a terminal agent's tab to the front; in a sandbox, records which session would come up.
pub(crate) fn focus_agent(agent: &Agent) -> Result<Focused, String> {
    let pid = agent.pid.map_or("ended".to_string(), |p| format!("pid {p}"));
    if intercept("terminal-focus", &format!("{} ({pid}) in {}", agent.title(), agent.cwd.display())) {
        return Ok(Focused::Tab);
    }
    ultira_agents::focus(agent)
}

/// Ends an agent's session (its process). In a sandbox only a stand-in the sandbox started can
/// end: its sleeping process stops, and its session file goes as Claude Code's own would.
pub(crate) fn end_agent(sources: &ultira_agents::Agents, agent: &Agent) -> Result<(), NotEnded> {
    let pid = agent.pid.map_or("ended".to_string(), |p| format!("pid {p}"));
    if !intercept("agent-end", &format!("{} ({pid}) in {}", agent.title(), agent.cwd.display())) {
        return sources.end(agent);
    }
    let Some(dir) = dir() else { return Ok(()) };
    let pid = agent.pid.filter(|p| ultira_agents::sandbox_started(*p)).ok_or_else(|| NotEnded::refused("not a session this sandbox started"))?;
    sources.end(agent)?;
    if let Some(sessions) = dirs::home_dir().map(|h| h.join(".claude/sessions")).filter(|s| s.starts_with(&dir)) {
        let _ = std::fs::remove_file(sessions.join(format!("{pid}.json")));
    }
    Ok(())
}

/// The terminal tab a CLI agent runs in. A sandbox's sessions run in none: there they sit in
/// `terminal` (Settings' choice) on a made-up TTY.
pub(crate) fn agent_seat(agent: &Agent, terminal: Terminal) -> Result<Seat, String> {
    if active() && agent.surface == Surface::Cli {
        let pid = agent.pid.ok_or("The session has ended")?;
        return Ok(Seat { terminal, tty: format!("/dev/ttys{:03}", pid % 1000) });
    }
    ultira_agents::seat(agent)
}

/// Types into an agent's tab; in a sandbox, records what would be typed where (the stand-in
/// Claude Code in `mock.py` reads it there and answers).
pub(crate) fn type_into_agent(agent: &Agent, seat: &Seat, keys: &Keys) -> Result<(), String> {
    let what = match keys {
        Keys::Reply(text) => format!("types “{text}”, then Return"),
        Keys::Interrupt => "presses Esc".into(),
    };
    if intercept("terminal-input", &format!("{} · session {} · {what}", seat.label(), agent.session_id)) {
        return Ok(());
    }
    ultira_agents::send(seat, keys)
}

/// Ends a terminal session; in a sandbox, records which (the mock ends it).
pub(crate) fn stop_agent(sources: &ultira_agents::Agents, agent: &Agent) -> Result<(), String> {
    let pid = agent.pid.map_or("ended".to_string(), |p| format!("pid {p}"));
    if intercept("agent-stop", &format!("{} · session {} ({pid})", agent.title(), agent.session_id)) {
        return Ok(());
    }
    ultira_agents::stop(sources, agent)
}

/// Replaces Claude Code's user settings file with `text`; in a sandbox only the sandbox's own
/// copy, with what changed in the log.
pub(crate) fn write_claude_settings(path: &Path, text: &str, what: &str) -> Result<(), String> {
    // A file linked from elsewhere (dotfiles) changes where it lives: renaming onto the link
    // would put a copy in its place.
    let path = if path.is_symlink() { std::fs::canonicalize(path).map_err(|e| e.to_string())? } else { path.to_path_buf() };
    if let Some(dir) = dir() {
        intercept("claude-settings", &format!("{what} in {}", path.display()));
        // Never the real home's.
        if !path.starts_with(&dir) {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.ultira-tmp");
    std::fs::write(&tmp, text).and_then(|()| keep_permissions(&path, &tmp)).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
}

/// Gives the new copy the old file's permissions; a new settings file is private to you, as
/// Claude Code makes it.
#[cfg(unix)]
fn keep_permissions(old: &Path, new: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let permissions = std::fs::metadata(old).map(|m| m.permissions()).unwrap_or_else(|_| std::fs::Permissions::from_mode(0o600));
    std::fs::set_permissions(new, permissions)
}

#[cfg(not(unix))]
fn keep_permissions(_old: &Path, _new: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Shows `path` selected in a Finder window.
pub(crate) fn reveal(cx: &App, path: &Path) {
    if !intercept("finder", &path.display().to_string()) {
        cx.reveal_path(path);
    }
}

/// Opens a new window of the terminal from Settings in `folder`.
pub(crate) fn open_terminal(terminal: Terminal, folder: &Path) -> Result<(), String> {
    if intercept("terminal", &format!("{terminal:?} in {}", folder.display())) {
        return Ok(());
    }
    ultira_agents::open_terminal(terminal, folder)
}

/// Continues an ended session in a new terminal window.
pub(crate) fn resume_agent(agent: &Agent, terminal: Terminal) -> Result<Started, String> {
    if intercept("agent", &format!("{terminal:?} in {}: {}", agent.cwd.display(), agent.resume_command())) {
        return Ok(Started::Opened);
    }
    ultira_agents::resume(agent, terminal)
}

/// Edits Claude Code's user config in the sandbox's home as the intercepted `claude mcp add`
/// (`server`: command and arguments) or `claude mcp remove` would, so Settings sees the result.
pub(crate) fn fake_mcp_registration(server: Option<(String, Vec<String>)>) {
    let (Some(dir), Some(path)) = (dir(), crate::mcp::claude_config()) else { return };
    // Never the real home's config.
    if !path.starts_with(&dir) {
        return;
    }
    let mut config: serde_json::Value = std::fs::read_to_string(&path).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
    match server {
        Some((command, args)) => config["mcpServers"]["ultira"] = serde_json::json!({ "type": "stdio", "command": command, "args": args, "env": {} }),
        None => {
            if let Some(servers) = config["mcpServers"].as_object_mut() {
                servers.remove("ultira");
            }
        }
    }
    let _ = std::fs::write(&path, config.to_string());
}

fn fake_session(start: &Start, target: Target) -> Result<(), String> {
    let home = dirs::home_dir().ok_or("no home")?.join(".claude");
    // Started through a shell that exits right away, so the stand-in isn't Ultira's child: once
    // ended, it's gone instead of lingering as a zombie that still looks alive.
    let started = std::process::Command::new("/bin/sh").args(["-c", "/bin/sleep 86400 >/dev/null 2>&1 & echo $!"]).output().map_err(|e| e.to_string())?;
    let pid: u32 = String::from_utf8_lossy(&started.stdout).trim().parse().map_err(|_| "the stand-in didn't start")?;
    if let Some(dir) = dir() {
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("agent-pids")).and_then(|mut f| writeln!(f, "{pid}"));
    }
    let now = chrono::Utc::now().timestamp_millis();
    let session = format!("sbx-{pid}-{now}");
    let desktop = target == Target::Desktop;
    let entry = serde_json::json!({
        "pid": pid,
        "sessionId": session,
        "cwd": start.folder,
        "name": start.name,
        "status": "busy",
        "kind": "interactive",
        "entrypoint": if desktop { "claude-desktop" } else { "cli" },
        "hostSessionId": if desktop { Some(format!("local_{session}")) } else { None },
        "startedAt": now,
        "updatedAt": now,
        "statusUpdatedAt": now,
    });
    let sessions = home.join("sessions");
    std::fs::create_dir_all(&sessions).map_err(|e| e.to_string())?;
    std::fs::write(sessions.join(format!("{pid}.json")), entry.to_string()).map_err(|e| e.to_string())?;
    let slug: String = start.folder.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let transcripts = home.join("projects").join(slug);
    std::fs::create_dir_all(&transcripts).map_err(|e| e.to_string())?;
    let line = serde_json::json!({
        "parentUuid": null, "isSidechain": false, "userType": "external", "cwd": start.folder, "sessionId": session,
        "gitBranch": ultira_git::head_branch(&start.folder).unwrap_or_default(), "type": "user",
        "message": { "role": "user", "content": start.prompt },
        "uuid": format!("sbx-{now}-0"), "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    });
    std::fs::write(transcripts.join(format!("{session}.jsonl")), format!("{line}\n")).map_err(|e| e.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn a_linked_settings_file_stays_a_link() {
        let dir = std::env::temp_dir().join(format!("ultira-settings-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, link) = (dir.join("dotfiles-settings.json"), dir.join("settings.json"));
        std::fs::write(&file, "{}\n").unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        super::write_claude_settings(&link, "{\"model\": \"opus\"}\n", "test").unwrap();
        let (linked, written) = (link.is_symlink(), std::fs::read_to_string(&file).unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(linked);
        assert_eq!(written, "{\"model\": \"opus\"}\n");
    }
}
