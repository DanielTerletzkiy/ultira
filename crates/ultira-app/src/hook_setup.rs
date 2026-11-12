//! Answering permission prompts from Ultira, on or off: Ultira's `PermissionRequest` hook
//! (`ultira hook`, see `ultira_mcp::hook`) in Claude Code's user settings, `~/.claude/settings.json`
//! (or `settings.json` in `$CLAUDE_CONFIG_DIR`). Only the button in Settings writes it, after
//! showing the exact entry; everything else in the file stays as it was.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::hub::Hub;
use crate::theme::{AMBER, GREEN, RED, SURFACE, c};
use crate::toast::ToastKind;
use crate::ui;

/// Whether Claude Code's user settings have Ultira's hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HookSetup {
    Off,
    /// With this executable.
    On,
    /// With another one (an older build, another copy of the app): its path.
    Elsewhere(String),
    /// The file isn't settings Ultira can read: it stays untouched.
    Unreadable(String),
}

/// Claude Code's user settings file.
fn settings_path() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) => Some(PathBuf::from(dir).join("settings.json")),
        None => Some(dirs::home_dir()?.join(".claude/settings.json")),
    }
}

/// `'/Applications/Ultira.app/Contents/MacOS/ultira' hook`, quoted for the shell that runs it.
fn command() -> String {
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "ultira".into());
    format!("'{}' hook", exe.replace('\'', "'\\''"))
}

/// The matcher group Ultira adds to `hooks.PermissionRequest` (no matcher: every tool).
fn entry(command: &str) -> Value {
    json!({ "hooks": [{ "type": "command", "command": command, "timeout": ultira_mcp::hook::TIMEOUT.as_secs() }] })
}

/// The program of an Ultira hook command (`'<dir>/ultira' hook`), whichever copy of Ultira.
fn ultira_program(command: &str) -> Option<&str> {
    let command = command.trim();
    let (program, rest) = match command.strip_prefix('\'') {
        Some(quoted) => quoted.split_once('\'')?,
        None => command.split_once(' ')?,
    };
    (rest.trim() == "hook" && Path::new(program).file_name().is_some_and(|n| n == "ultira")).then_some(program)
}

fn commands(settings: &Value) -> impl Iterator<Item = &str> {
    let groups = settings["hooks"]["PermissionRequest"].as_array().into_iter().flatten();
    groups.flat_map(|group| group["hooks"].as_array().into_iter().flatten()).filter_map(|hook| hook["command"].as_str())
}

fn setup(text: &str, mine: &str) -> HookSetup {
    let settings: Value = match serde_json::from_str(text) {
        Ok(settings @ Value::Object(_)) => settings,
        Ok(_) => return HookSetup::Unreadable("it isn't a JSON object".into()),
        Err(err) => return HookSetup::Unreadable(err.to_string()),
    };
    if commands(&settings).any(|c| c == mine) {
        return HookSetup::On;
    }
    commands(&settings).find_map(ultira_program).map_or(HookSetup::Off, |program| HookSetup::Elsewhere(program.to_string()))
}

fn read_setup() -> Option<HookSetup> {
    match std::fs::read_to_string(settings_path()?) {
        Ok(text) => Some(setup(&text, &command())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(HookSetup::Off),
        Err(err) => Some(HookSetup::Unreadable(err.to_string())),
    }
}

/// `settings` without Ultira's hooks (any copy's); groups and keys that held nothing else go too.
fn without_hook(mut settings: Value) -> Value {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else { return settings };
    if let Some(groups) = hooks.get_mut("PermissionRequest").and_then(Value::as_array_mut) {
        groups.retain_mut(|group| {
            let Some(list) = group.get_mut("hooks").and_then(Value::as_array_mut) else { return true };
            let before = list.len();
            list.retain(|hook| hook["command"].as_str().and_then(ultira_program).is_none());
            list.len() == before || !list.is_empty()
        });
        if groups.is_empty() {
            hooks.shift_remove("PermissionRequest");
        }
    }
    if hooks.is_empty()
        && let Some(settings) = settings.as_object_mut()
    {
        settings.shift_remove("hooks");
    }
    settings
}

/// `settings` with this Ultira's hook, in place of any other copy's.
fn with_hook(settings: Value, command: &str) -> Value {
    let mut settings = without_hook(settings);
    if let Some(object) = settings.as_object_mut() {
        let hooks = object.entry("hooks").or_insert_with(|| json!({}));
        if !hooks.is_object() {
            *hooks = json!({});
        }
        let groups = hooks.as_object_mut().map(|h| h.entry("PermissionRequest").or_insert_with(|| json!([])));
        if let Some(groups) = groups {
            if !groups.is_array() {
                *groups = json!([]);
            }
            if let Some(list) = groups.as_array_mut() {
                list.push(entry(command));
            }
        }
    }
    settings
}

/// Adds or removes the hook, keeping the rest of the file.
fn change(on: bool) -> Result<(), String> {
    let path = settings_path().ok_or("there's no home folder")?;
    let settings = match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(settings) if settings.is_object() => settings,
            _ => return Err(format!("{} isn't settings Ultira can read, so it stays as it is", crate::projects::short_home(&path))),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(err) => return Err(err.to_string()),
    };
    let command = command();
    let (changed, what) = if on {
        (with_hook(settings, &command), format!("adds the PermissionRequest hook {command}"))
    } else {
        (without_hook(settings), "removes Ultira's PermissionRequest hook".to_string())
    };
    let text = serde_json::to_string_pretty(&changed).map_err(|e| e.to_string())? + "\n";
    crate::sandbox::write_claude_settings(&path, &text, &what)
}

/// The entry as Settings shows it: what goes under `hooks.PermissionRequest`.
fn entry_text() -> String {
    format!(
        "{{ \"hooks\": [{{ \"type\": \"command\", \"command\": {}, \"timeout\": {} }}] }}",
        Value::from(command()),
        ultira_mcp::hook::TIMEOUT.as_secs()
    )
}

impl Hub {
    /// Re-reads whether Claude Code's settings have the hook (Settings and agents' rows show it).
    pub(crate) fn check_hook_setup(&mut self, cx: &mut Context<Self>) {
        self.background(cx, read_setup, |this, setup, _| this.answering.hook = setup);
    }

    fn set_hook(&mut self, on: bool, cx: &mut Context<Self>) {
        self.background(cx, move || change(on), move |this, result, cx| {
            match result {
                Ok(()) if on => this.toast(ToastKind::Done, "Answering from Ultira is on: Claude Code sessions started from now on ask Ultira too", None),
                Ok(()) => this.toast(ToastKind::Done, "Answering from Ultira is off: prompts are answered in the sessions only", None),
                Err(err) => this.toast(ToastKind::Failed, format!("Couldn't change Claude Code's settings: {err}"), None),
            }
            this.check_hook_setup(cx);
        });
    }

    /// Settings › AI agents: whether answering from Ultira is on, the exact entry it adds, and
    /// the button that adds or removes it.
    pub(crate) fn render_hook_setup(&self, cx: &mut Context<Self>) -> Div {
        let path = settings_path().map(|p| crate::projects::short_home(&p)).unwrap_or_else(|| "~/.claude/settings.json".into());
        let state = |hex: u32, text: String| h_flex().items_start().gap_2().text_size(px(14.)).text_color(c(hex)).child(ui::dot(hex, 8.).mt(px(6.))).child(div().flex_1().min_w_0().child(text));
        let turn_on = |label: &'static str| ui::accent_button("hook-on", Some(IconName::ShieldCheck), label).on_click(cx.listener(|this, _, _, cx| this.set_hook(true, cx)));
        let turn_off = || ui::outline_button("hook-off", Some(IconName::X), "Turn off").on_click(cx.listener(|this, _, _, cx| this.set_hook(false, cx)));
        let copy = ui::outline_button("hook-copy", Some(IconName::Copy), "Copy entry").on_click(cx.listener(|this, _, _, cx| {
            crate::sandbox::copy(cx, entry_text());
            this.toast(ToastKind::Info, "Entry copied: add it under \"hooks\" › \"PermissionRequest\"", None);
            cx.notify();
        }));
        let on = self.answering.hook == Some(HookSetup::On);
        let entry = v_flex()
            .gap_1()
            .px_3()
            .py_2()
            .rounded(px(8.))
            .bg(c(SURFACE))
            .text_size(px(12.))
            .child(ui::faint(format!("{path} › \"hooks\" › \"PermissionRequest\" {}:", if on { "has" } else { "gets" })))
            .child(div().font_family("JetBrains Mono").child(entry_text()));
        let (status, buttons) = match &self.answering.hook {
            Some(HookSetup::On) => (Some(state(GREEN, "On: Claude Code sessions ask Ultira too (ones running before may need a restart)".into())), h_flex().gap_2().child(turn_off())),
            Some(HookSetup::Elsewhere(program)) => (
                Some(state(AMBER, format!("On, but with another Ultira: {}", crate::projects::short_home(Path::new(program))))),
                h_flex().gap_2().child(turn_on("Use this Ultira")).child(turn_off()),
            ),
            Some(HookSetup::Unreadable(err)) => (Some(state(RED, format!("Can't read {path} ({err}): Ultira won't change it. Add the entry by hand."))), h_flex().gap_2().child(copy)),
            Some(HookSetup::Off) | None => (None, h_flex().gap_2().child(turn_on("Enable answering from Ultira")).child(copy)),
        };
        v_flex().gap_3().when_some(status, |el, status| el.child(status)).child(entry).child(buttons)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{HookSetup, entry, setup, ultira_program, with_hook, without_hook};

    const MINE: &str = "'/Applications/Ultira.app/Contents/MacOS/ultira' hook";

    #[test]
    fn tells_ultiras_hook_from_others() {
        assert_eq!(ultira_program(MINE), Some("/Applications/Ultira.app/Contents/MacOS/ultira"));
        assert_eq!(ultira_program("/opt/ultira hook"), Some("/opt/ultira"));
        assert_eq!(ultira_program("'/opt/ultira' mcp"), None);
        assert_eq!(ultira_program("/usr/local/bin/notify-me hook"), None);
        let other = r#"{"hooks": {"PermissionRequest": [{"hooks": [{"type": "command", "command": "'/tmp/build/ultira' hook"}]}]}}"#;
        assert_eq!(setup(other, MINE), HookSetup::Elsewhere("/tmp/build/ultira".into()));
        assert_eq!(setup(&with_hook(serde_json::from_str(other).unwrap(), MINE).to_string(), MINE), HookSetup::On);
        assert_eq!(setup("{}", MINE), HookSetup::Off);
        assert!(matches!(setup("[1]", MINE), HookSetup::Unreadable(_)));
        assert!(matches!(setup("{ // no comments", MINE), HookSetup::Unreadable(_)));
    }

    #[test]
    fn adding_and_removing_keeps_everything_else() {
        let before: Value = serde_json::from_str(
            r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}],
                "PermissionRequest": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "audit"}]}]}, "theme": "dark"}"#,
        )
        .unwrap();
        let on = with_hook(before.clone(), MINE);
        let groups = on["hooks"]["PermissionRequest"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1], entry(MINE));
        // Turned on twice, it's still there once.
        assert_eq!(with_hook(on.clone(), MINE)["hooks"]["PermissionRequest"].as_array().unwrap().len(), 2);
        let off = without_hook(on);
        assert_eq!(off, before);
        // The keys stay in their order: the file reads as before.
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&off), ["model", "hooks", "theme"]);
        assert_eq!(keys(&off["hooks"]), ["Stop", "PermissionRequest"]);
        // Where it was alone, nothing of it is left.
        let empty = json!({ "model": "opus" });
        assert_eq!(without_hook(with_hook(empty.clone(), MINE)), empty);
    }
}
