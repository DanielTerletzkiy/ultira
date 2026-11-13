//! Answering permission prompts from Ultira, on or off: Ultira's `PermissionRequest` hook
//! (`ultira hook`, see `ultira_mcp::hook`) in Claude Code's user settings, `~/.claude/settings.json`
//! (or `settings.json` in `$CLAUDE_CONFIG_DIR`). Only the button in Settings writes it, after
//! showing the exact entry; everything else in the file stays as it was.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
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

/// Where each value of a JSON text is, so one can change without rewriting the rest.
struct Span {
    start: usize,
    end: usize,
    /// An object's members (with their key) or an array's items.
    items: Vec<Item>,
}

struct Item {
    key: Option<String>,
    /// Where the member's key, or the item, starts.
    start: usize,
    value: Span,
}

impl Span {
    /// The spans of `text`, a JSON value serde_json reads.
    fn of(text: &str) -> Option<Span> {
        parse(text.as_bytes(), &mut 0)
    }

    /// The member `key` (the last one, as serde_json reads a key given twice) and its position.
    fn member(&self, key: &str) -> Option<(usize, &Span)> {
        self.items.iter().rposition(|item| item.key.as_deref() == Some(key)).map(|i| (i, &self.items[i].value))
    }

    fn is(&self, text: &str, open: u8) -> bool {
        text.as_bytes()[self.start] == open
    }
}

fn parse(b: &[u8], at: &mut usize) -> Option<Span> {
    let skip = |at: &mut usize| *at += b[*at..].iter().take_while(|c| c.is_ascii_whitespace()).count();
    skip(at);
    let start = *at;
    let mut items = Vec::new();
    match *b.get(start)? {
        open @ (b'{' | b'[') => {
            *at += 1;
            loop {
                skip(at);
                match *b.get(*at)? {
                    b'}' | b']' => break,
                    b',' => {
                        *at += 1;
                        skip(at);
                    }
                    _ => {}
                }
                let item = *at;
                let key = if open == b'{' {
                    let end = string_end(b, *at)?;
                    let key = serde_json::from_slice::<String>(&b[*at..end]).ok()?;
                    *at = end;
                    skip(at);
                    *at += 1; // the colon
                    Some(key)
                } else {
                    None
                };
                items.push(Item { key, start: item, value: parse(b, at)? });
            }
            *at += 1;
        }
        b'"' => *at = string_end(b, start)?,
        _ => *at += b[start..].iter().take_while(|c| !matches!(c, b',' | b'}' | b']') && !c.is_ascii_whitespace()).count(),
    }
    Some(Span { start, end: *at, items })
}

/// Just past the string that starts at `start`.
fn string_end(b: &[u8], start: usize) -> Option<usize> {
    let mut at = start + 1;
    loop {
        match *b.get(at)? {
            b'\\' => at += 2,
            b'"' => return Some(at + 1),
            _ => at += 1,
        }
    }
}

/// `text` without item `i` of `container`, and without the comma and space that came with it.
fn remove(text: &str, container: &Span, i: usize) -> String {
    let items = &container.items;
    let gone = match items.len() {
        1 => container.start + 1..container.end - 1,
        n if i + 1 == n => items[i - 1].value.end..items[i].value.end,
        _ => items[i].start..items[i + 1].start,
    };
    let mut text = text.to_string();
    text.replace_range(gone, "");
    text
}

/// `text` with `value` (as member `key` of an object) after the last item of `container`, laid
/// out like the items around it: on a line of its own, indented as they are, in a file that
/// puts them so.
fn append(text: &str, container: &Span, key: Option<&str>, value: &Value) -> String {
    // The blanks that start the line `at` is on, and whether only they come before it there.
    let lead = |at: usize| {
        let line = &text[text[..at].rfind('\n').map_or(0, |n| n + 1)..at];
        (&line[..line.len() - line.trim_start().len()], line.trim().is_empty())
    };
    // A pretty file's first indented line is one level in.
    let unit = text.lines().map(|l| &l[..l.len() - l.trim_start().len()]).find(|w| !w.is_empty()).unwrap_or("  ");
    let own_line = container.items.is_empty() || text[container.start..container.end].contains('\n');
    let indent = match container.items.first().map(|first| lead(first.start)) {
        Some((blanks, true)) => blanks.to_string(),
        _ => format!("{}{unit}", lead(container.start).0),
    };
    let value = if own_line {
        // serde_json indents by two spaces; the file may use another unit.
        let pretty = serde_json::to_string_pretty(value).unwrap_or_default();
        let lines: Vec<String> = pretty.lines().map(|l| format!("{}{}", unit.repeat((l.len() - l.trim_start().len()) / 2), l.trim_start())).collect();
        lines.join(&format!("\n{indent}"))
    } else {
        value.to_string()
    };
    let item = match key {
        Some(key) => format!("{}: {value}", Value::from(key)),
        None => value,
    };
    let mut text = text.to_string();
    match container.items.last() {
        Some(last) if own_line => text.insert_str(last.value.end, &format!(",\n{indent}{item}")),
        Some(last) => text.insert_str(last.value.end, &format!(", {item}")),
        None => text.replace_range(container.start + 1..container.end - 1, &format!("\n{indent}{item}\n{}", lead(container.start).0)),
    }
    text
}

/// `text` without one of Ultira's hooks (any copy's), with the group and keys that held only it;
/// `None` when it has none.
fn remove_one_hook(text: &str) -> Option<String> {
    let root = Span::of(text)?;
    let (h, hooks) = root.member("hooks")?;
    let (g, groups) = hooks.member("PermissionRequest")?;
    for (i, group) in groups.items.iter().enumerate() {
        let Some((_, list)) = group.value.member("hooks") else { continue };
        for (j, hook) in list.items.iter().enumerate() {
            let command = hook.value.member("command").and_then(|(_, c)| serde_json::from_str::<String>(&text[c.start..c.end]).ok());
            if command.as_deref().and_then(ultira_program).is_none() {
                continue;
            }
            return Some(match (list.items.len(), groups.items.len(), hooks.items.len()) {
                (2.., ..) => remove(text, list, j),
                (_, 2.., _) => remove(text, groups, i),
                (.., 2..) => remove(text, hooks, g),
                _ => remove(text, &root, h),
            });
        }
    }
    None
}

/// `text` without Ultira's hooks (any copy's), and without the groups and keys that held only
/// them. Each goes with exactly the text that held it, so after [`with_hook`] the file reads
/// as it did, byte for byte.
fn without_hook(text: &str) -> String {
    let mut text = text.to_string();
    while let Some(less) = remove_one_hook(&text) {
        text = less;
    }
    text
}

/// `text` with this Ultira's hook, in place of any other copy's; nothing else in it changes.
fn with_hook(text: &str, command: &str) -> String {
    let text = without_hook(text);
    let Some(root) = Span::of(&text) else { return text };
    let alone = || json!([entry(command)]);
    let replace = |span: &Span, value: Value| {
        let mut text = text.clone();
        text.replace_range(span.start..span.end, &value.to_string());
        text
    };
    match root.member("hooks") {
        None => append(&text, &root, Some("hooks"), &json!({ "PermissionRequest": alone() })),
        Some((_, hooks)) if !hooks.is(&text, b'{') => replace(hooks, json!({ "PermissionRequest": alone() })),
        Some((_, hooks)) => match hooks.member("PermissionRequest") {
            None => append(&text, hooks, Some("PermissionRequest"), &alone()),
            Some((_, list)) if list.is(&text, b'[') => append(&text, list, None, &entry(command)),
            Some((_, list)) => replace(list, alone()),
        },
    }
}

/// Adds or removes the hook, keeping the rest of the file as it is.
fn change(on: bool) -> Result<(), String> {
    let path = settings_path().ok_or("there's no home folder")?;
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => "{}\n".into(),
        Err(err) => return Err(err.to_string()),
    };
    if !serde_json::from_str::<Value>(&text).is_ok_and(|v| v.is_object()) {
        return Err(format!("{} isn't settings Ultira can read, so it stays as it is", crate::projects::short_home(&path)));
    }
    let command = command();
    let (changed, what) = if on {
        (with_hook(&text, &command), format!("adds the PermissionRequest hook {command}"))
    } else {
        (without_hook(&text), "removes Ultira's PermissionRequest hook".to_string())
    };
    if changed == text {
        return Ok(());
    }
    crate::sandbox::write_claude_settings(&path, &changed, &what)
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
        assert_eq!(setup(&with_hook(other, MINE), MINE), HookSetup::On);
        assert_eq!(setup("{}", MINE), HookSetup::Off);
        assert!(matches!(setup("[1]", MINE), HookSetup::Unreadable(_)));
        assert!(matches!(setup("{ // no comments", MINE), HookSetup::Unreadable(_)));
    }

    #[test]
    fn adding_and_removing_keeps_everything_else() {
        let value = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        let before = "{\n    \"model\": \"opus\",\n    \"env\": {\"NAME\": \"b\\u00e4r \\\"q\\\" }\"},\n    \"hooks\": {\n        \"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"say done\"}]}],\n        \"PermissionRequest\": [\n            {\"matcher\": \"Bash\", \"hooks\": [{\"type\": \"command\", \"command\": \"audit\"}]}\n        ]\n    },\n    \"theme\": \"dark\"\n}";
        let on = with_hook(before, MINE);
        let groups = value(&on)["hooks"]["PermissionRequest"].as_array().unwrap().clone();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[1], entry(MINE));
        // Laid out like the file: on lines of its own, four spaces a level.
        assert!(on.contains("\n            {\n                \"hooks\": [\n                    {\n"), "{on}");
        assert!(on.starts_with("{\n    \"model\": \"opus\",\n    \"env\": {\"NAME\": \"b\\u00e4r"));
        // Turned on twice, it's still there once.
        assert_eq!(with_hook(&on, MINE), on);
        // Off again, the file is as it was, byte for byte.
        assert_eq!(without_hook(&on), before);
    }

    #[test]
    fn removing_leaves_nothing_of_it() {
        for before in ["{}", "{}\n", "{\"model\": \"opus\"}", "{\n  \"model\": \"opus\"\n}\n", "{\"hooks\": {\"Stop\": []}}"] {
            let on = with_hook(before, MINE);
            assert_eq!(serde_json::from_str::<Value>(&on).unwrap()["hooks"]["PermissionRequest"], json!([entry(MINE)]), "{on}");
            assert_eq!(without_hook(&on), before);
        }
        assert_eq!(with_hook("{}\n", MINE), format!("{{\n  \"hooks\": {{\n    \"PermissionRequest\": [\n      {{\n        \"hooks\": [\n          {{\n            \"type\": \"command\",\n            \"command\": {},\n            \"timeout\": 3600\n          }}\n        ]\n      }}\n    ]\n  }}\n}}\n", Value::from(MINE)));
        // Another copy's hook next to someone else's goes alone; this copy's takes its place.
        let shared = r#"{"hooks": {"PermissionRequest": [{"hooks": [{"type": "command", "command": "audit"}, {"type": "command", "command": "/old/ultira hook"}, {"type": "command", "command": "notify"}]}]}}"#;
        let off = without_hook(shared);
        assert_eq!(off, r#"{"hooks": {"PermissionRequest": [{"hooks": [{"type": "command", "command": "audit"}, {"type": "command", "command": "notify"}]}]}}"#);
        assert_eq!(serde_json::from_str::<Value>(&with_hook(shared, MINE)).unwrap()["hooks"]["PermissionRequest"][1], entry(MINE));
    }
}
