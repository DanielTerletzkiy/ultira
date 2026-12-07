//! Dev aid behind the `screenshot` feature: once the hub has loaded, render the window
//! offscreen to `$ULTIRA_SCREENSHOT` and quit. `$ULTIRA_SELECT` picks the project to show.

use gpui_kit::*;

#[derive(Default)]
pub struct Screenshot {
    frames_after_load: u32,
    pub dialog_opened: bool,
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
        // `ULTIRA_KEYS="cmd-3 j j"` replays keystrokes through the real key dispatch first, one
        // per frame so what a key opens (a menu, a page) is there for the next one.
        let keys: Vec<String> = std::env::var("ULTIRA_KEYS").map(|k| k.split_whitespace().map(str::to_string).collect()).unwrap_or_default();
        if let Some(key) = (self.frames_after_load >= 4).then(|| keys.get((self.frames_after_load - 4) as usize)).flatten().cloned() {
            window.on_next_frame(move |window, cx| {
                // Dev-only, once per run: the parser wants 'static text.
                let key: &'static str = Box::leak(key.into_boxed_str());
                match Keystroke::parse(key) {
                    Ok(stroke) => {
                        let handled = window.dispatch_keystroke(stroke, cx);
                        eprintln!("key {key}: {}", if handled { "handled" } else { "not handled" });
                    }
                    Err(err) => eprintln!("key {key}: {err}"),
                }
            });
        }
        if self.frames_after_load != 12 + keys.len() as u32 {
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
pub fn apply_demo(hub: &mut crate::hub::Hub, _: &mut Window, cx: &mut Context<crate::hub::Hub>) {
    use crate::hub::View;
    hub.view = match std::env::var("ULTIRA_VIEW").as_deref() {
        Ok("tickets") => View::Tickets,
        Ok("home") => View::Home,
        Ok("settings") => View::Settings,
        Ok("prs") => View::PullRequests,
        Ok("agents") => View::Agents,
        Ok("work") => View::Work,
        Ok("ticket") => {
            hub.ticket_open = true;
            View::Tickets
        }
        Ok("project") => {
            hub.project_open = true;
            View::Projects
        }
        Ok("projects") => View::Projects,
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
    hub.assigned = hub.issues.clone();
    hub.tickets_synced = Some(std::time::Instant::now());
    hub.selected_issue = Some(issue.summary.key.clone());
    use ultira_atlassian::StatusCategory::{Done, InProgress, ToDo};
    hub.transitions = [
        ("11", "Draft", "Draft", ToDo),
        ("21", "Reject", "Rejected", Done),
        ("31", "Backlog", "Backlog", ToDo),
        ("41", "Selected for Development", "Selected for Development", ToDo),
        ("51", "Send back", "In Progress", InProgress),
        ("61", "Review", "In Review", InProgress),
        ("71", "Done", "Done", Done),
    ]
    .into_iter()
    .map(|(id, name, to, category)| ultira_atlassian::Transition { id: id.into(), name: name.into(), to: ultira_atlassian::Status { name: to.into(), category } })
    .collect();
    hub.hidden_spaces = vec![
        ultira_atlassian::HiddenSpace { key: "ACAD".into(), name: "Academy".into(), last_activity: Some("2026-06-11".into()) },
        ultira_atlassian::HiddenSpace { key: "OLD".into(), name: "Office IT".into(), last_activity: None },
    ];
    hub.ticket_prs.insert(issue.summary.key.clone(), demo_prs(&issue.summary.key));
    hub.mine = demo_prs(&issue.summary.key);
    hub.mine.pull_requests.retain(|p| p.state.is_open());
    hub.reviewing = demo_reviews();
    hub.overview_loaded = true;
    // `ULTIRA_DEMO_ERROR=1`: a provider that didn't answer (the list keeps its last PRs).
    if std::env::var("ULTIRA_DEMO_ERROR").is_ok() {
        hub.reviewing.errors.push("Bitbucket Cloud: too many requests (429), the server is rate limiting Ultira for a while".into());
        hub.reviewing.failed.push(ultira_forge::Provider::BitbucketCloud);
        hub.reviewing.carried = true;
    }
    if std::env::var("ULTIRA_CONTEXT").is_ok() {
        hub.context = Some(issue.summary.clone());
    }
    match std::env::var("ULTIRA_SETTINGS").as_deref() {
        Ok("appearance") => hub.settings_section = crate::settings::SettingsSection::Appearance,
        Ok("updates") => hub.settings_section = crate::settings::SettingsSection::Updates,
        Ok("agents") => hub.settings_section = crate::settings::SettingsSection::Agents,
        Ok("work") => hub.settings_section = crate::settings::SettingsSection::WorkTime,
        Ok("version") => {
            hub.settings_section = crate::settings::SettingsSection::Version;
            hub.update = crate::update::UpdateState::Available(crate::update::Release {
                version: "0.2.0".into(),
                page: crate::update::releases_page(crate::update::REPO),
                file: Some(("Ultira-0.2.0-macos-arm64.dmg".into(), String::new())),
                sums: None,
            });
        }
        _ => {}
    }
    if std::env::var("ULTIRA_SERVER").is_ok() {
        hub.branch_tab = crate::hub::BranchTab::Server;
    }
    hub.remote_branches = demo_branches(&issue.summary.key);
    hub.commits = hub.remote_branches.iter().filter_map(|b| b.last_commit.clone()).collect();
    // A public avatar exercises the real download → cache → render path.
    let avatar = Some("https://avatars.githubusercontent.com/DanielTerletzkiy".to_string());
    if let Some(me) = hub.me.as_mut() {
        me.avatar = avatar.clone();
    }
    let mut issue = issue;
    if let Some(a) = issue.summary.assignee.as_mut() {
        a.avatar = avatar.clone();
    }
    for pr in hub.ticket_prs.values_mut().chain([&mut hub.mine]).flat_map(|f| f.pull_requests.iter_mut()) {
        pr.author_avatar = avatar.clone();
    }
    hub.issue = Some(issue);
    hub.fetch_avatars(cx);
}

fn demo_branches(key: &str) -> Vec<ultira_forge::dev_status::RemoteBranch> {
    use ultira_forge::dev_status::{Commit, RemoteBranch};
    let commit = |id: &str, message: &str, merge: bool, ts: &str| Commit {
        id: id.into(),
        message: message.into(),
        author: "Daniel Terletzkiy".into(),
        timestamp: ts.into(),
        url: "https://bitbucket.org/check24/check24-registry/commits".into(),
        merge,
        repo: "check24/check24-registry".into(),
    };
    vec![
        RemoteBranch {
            name: format!("{key}-registry-mapping"),
            repo: "check24/check24-registry".into(),
            url: "https://bitbucket.org/check24/check24-registry/branch".into(),
            create_pr_url: None,
            last_commit: Some(commit("a1b2c3d4e5", &format!("{key} add owner mapping for VUFRAOIT"), false, "2025-11-12T09:30:00+01:00")),
        },
        RemoteBranch {
            name: format!("{key}-schema"),
            repo: "check24/check24-registry".into(),
            url: "https://bitbucket.org/check24/check24-registry/branch".into(),
            create_pr_url: Some("https://bitbucket.org/check24/check24-registry/pull-requests/new".into()),
            last_commit: Some(commit("9f8e7d6c5b", "Merge pull request #98 from schema", true, "2025-11-10T14:00:00+01:00")),
        },
    ]
}

fn demo_prs(key: &str) -> ultira_forge::Found {
    use ultira_forge::{PrState, Provider, PullRequest, Review, Reviewer};
    let pr = |n: u64, title: &str, state, repo: &str, provider, reviewers: Vec<(&str, Review)>, updated: &str| PullRequest {
        provider,
        details: false,
        repo: repo.into(),
        number: n,
        title: title.into(),
        description: String::new(),
        linked_issues: Vec::new(),
        state,
        author: "Daniel Terletzkiy".into(),
        author_avatar: None,
        source_branch: Some(format!("{key}-registry-mapping")),
        target_branch: Some("main".into()),
        url: format!("https://bitbucket.org/{repo}/pull-requests/{n}"),
        updated: updated.into(),
        reviewers: reviewers.into_iter().map(|(name, review)| Reviewer { name: name.into(), review, avatar: None, commit: None }).collect(),
        comments: Some(n as u32 % 5),
        tasks: None,
        build: None,
        head: None,
        checks: Vec::new(),
        open_tasks: Vec::new(),
        from_fork: false,
        closed_by: None,
        merge_checks: Default::default(),
    };
    let mut found = ultira_forge::Found::default();
    found.merge([
        pr(104, &format!("{key} add owner mapping for VUFRAOIT"), PrState::Open, "check24/check24-registry", Provider::BitbucketCloud,
            vec![("Alex Example", Review::Approved), ("Sam Reviewer", Review::Pending)], "2025-11-12T09:30:00+01:00"),
        pr(57, &format!("{key} inventory resync job"), PrState::Draft, "VVTHV/registry-sync", Provider::BitbucketServer,
            vec![("Kim Lee", Review::ChangesRequested)], "2025-11-11T16:00:00+01:00"),
        pr(98, &format!("{key} prepare registry schema"), PrState::Merged, "check24/check24-registry", Provider::BitbucketCloud,
            vec![("Alex Example", Review::Approved)], "2025-11-10T14:00:00+01:00"),
        pr(12, &format!("{key} first attempt"), PrState::Declined, "check24/check24-registry", Provider::BitbucketCloud,
            vec![], "2025-11-10T12:00:00+01:00"),
    ]);
    found.sort();
    use ultira_forge::{Build, BuildState, Tasks};
    if let [a, b, c, ..] = found.pull_requests.as_mut_slice() {
        a.tasks = Some(Tasks { open: 2, total: 5 });
        a.build = Some(Build { state: BuildState::Passed, passed: 3, total: 3 });
        b.build = Some(Build { state: BuildState::Failed, passed: 1, total: 3 });
        c.tasks = Some(Tasks { open: 0, total: 4 });
        c.build = Some(Build { state: BuildState::Passed, passed: 2, total: 2 });
    }
    found
}

fn demo_reviews() -> ultira_forge::Found {
    use ultira_forge::{PrState, Provider, PullRequest, Review, Reviewer};
    let pr = |n: u64, title: &str, repo: &str, author: &str, updated: &str| PullRequest {
        provider: Provider::BitbucketCloud,
        details: false,
        repo: repo.into(),
        number: n,
        title: title.into(),
        description: String::new(),
        linked_issues: Vec::new(),
        state: PrState::Open,
        author: author.into(),
        author_avatar: None,
        source_branch: Some(format!("feature/{n}")),
        target_branch: Some("main".into()),
        url: format!("https://bitbucket.org/{repo}/pull-requests/{n}"),
        updated: updated.into(),
        reviewers: vec![Reviewer { name: "Daniel Terletzkiy".into(), review: Review::Pending, avatar: None, commit: None }],
        comments: Some(2),
        tasks: None,
        build: None,
        head: None,
        checks: Vec::new(),
        open_tasks: Vec::new(),
        from_fork: false,
        closed_by: None,
        merge_checks: Default::default(),
    };
    let mut found = ultira_forge::Found::default();
    found.merge([
        pr(212, "FFMTF-2041 Alloy pipeline: keep HAProxy logs after deploy", "check24/logi-stack", "Alex Example", "2025-11-12T11:00:00+01:00"),
        pr(88, "FFMTF-1990 Puppet: role state management", "check24/server-puppet", "Kim Lee", "2025-11-11T09:00:00+01:00"),
        pr(31, "Nexus rewrite: infra docs client", "check24/vv-infra-docs", "Sam Reviewer", "2025-11-10T16:00:00+01:00"),
    ]);
    found
}
