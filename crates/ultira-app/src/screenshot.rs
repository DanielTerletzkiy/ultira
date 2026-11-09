//! Dev aid behind the `screenshot` feature: once the hub has loaded, render the window
//! offscreen to `$ULTIRA_SCREENSHOT` and quit. `$ULTIRA_SELECT` picks the project to show.

use gpui_kit::*;

#[derive(Default)]
pub struct Screenshot {
    frames_after_load: u32,
}

impl Screenshot {
    pub fn target() -> Option<String> {
        std::env::var("ULTIRA_SCREENSHOT").ok()
    }

    pub fn select() -> Option<String> {
        std::env::var("ULTIRA_SELECT").ok()
    }

    /// Call from `render`. Keeps frames coming until the UI settled, then captures.
    pub fn tick(&mut self, loaded: bool, window: &mut Window, cx: &mut App) {
        let Some(path) = Self::target() else { return };
        window.request_animation_frame();
        if !loaded {
            return;
        }
        self.frames_after_load += 1;
        if self.frames_after_load != 5 {
            return;
        }
        match window.render_to_image() {
            Ok(img) => match img.save(&path) {
                Ok(()) => eprintln!("screenshot saved to {path}"),
                Err(err) => eprintln!("screenshot save failed: {err}"),
            },
            Err(err) => eprintln!("screenshot failed: {err:#}"),
        }
        cx.quit();
    }
}

/// `ULTIRA_VIEW=projects|tickets|settings` picks the view; `ULTIRA_DEMO_ISSUE=<issue.json>` fills the
/// Tickets view from a raw Jira response instead of the network; `ULTIRA_CONTEXT=1` pins it.
pub fn apply_demo(hub: &mut crate::hub::Hub, _: &mut Context<crate::hub::Hub>) {
    use crate::hub::View;
    hub.view = match std::env::var("ULTIRA_VIEW").as_deref() {
        Ok("tickets") => View::Tickets,
        Ok("settings") => View::Settings,
        _ => hub.view,
    };
    let Ok(path) = std::env::var("ULTIRA_DEMO_ISSUE") else { return };
    let raw = std::fs::read_to_string(&path).expect("demo issue file");
    let value = serde_json::from_str(&raw).expect("demo issue json");
    let issue = ultira_atlassian::issue_from_json(&value, "https://example.atlassian.net/browse/DEMO").expect("demo issue");
    let demo = ultira_atlassian::JiraConfig::new("example.atlassian.net", "demo@example.com");
    hub.jira = Some(std::sync::Arc::new(ultira_atlassian::Jira::new(&demo, "demo")));
    hub.me = issue.summary.assignee.clone();
    let mut others = Vec::new();
    for (n, (summary, status, category)) in [
        ("Rotate the registry service credentials", "To Do", ultira_atlassian::StatusCategory::ToDo),
        ("Alloy pipeline drops HAProxy logs after deploy", "In Review", ultira_atlassian::StatusCategory::InProgress),
        ("Document the worktree workflow", "Done", ultira_atlassian::StatusCategory::Done),
    ]
    .into_iter()
    .enumerate()
    {
        let mut s = issue.summary.clone();
        s.key = format!("FFMTF-{}", 1530 + n);
        s.summary = summary.into();
        s.status = ultira_atlassian::Status { name: status.into(), category };
        s.issue_type = if n == 1 { "Bug".into() } else { "Task".into() };
        others.push(s);
    }
    hub.issues = std::iter::once(issue.summary.clone()).chain(others).collect();
    hub.selected_issue = Some(issue.summary.key.clone());
    hub.transitions = vec![
        ultira_atlassian::Transition {
            id: "31".into(),
            name: "Review".into(),
            to: ultira_atlassian::Status { name: "In Review".into(), category: ultira_atlassian::StatusCategory::InProgress },
        },
        ultira_atlassian::Transition {
            id: "41".into(),
            name: "Done".into(),
            to: ultira_atlassian::Status { name: "Done".into(), category: ultira_atlassian::StatusCategory::Done },
        },
    ];
    if std::env::var("ULTIRA_CONTEXT").is_ok() {
        hub.context = Some(issue.summary.clone());
    }
    hub.issue = Some(issue);
}
