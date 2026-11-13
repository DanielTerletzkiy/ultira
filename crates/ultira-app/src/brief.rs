//! The ticket brief handed to an AI agent: everything Ultira knows about the ticket, as Markdown
//! in `.ultira/ticket.md` inside the agent's worktree (kept out of git via `info/exclude`).

use ultira_atlassian::Issue;
use ultira_forge::{BuildState, PullRequest};

pub(crate) const DIR: &str = ".ultira";
pub(crate) const FILE: &str = ".ultira/ticket.md";
const COMMENTS: usize = 5;

pub(crate) struct Where<'a> {
    pub branch: &'a str,
    pub base: Option<&'a str>,
    pub repo: &'a str,
}

pub(crate) fn ticket_brief(issue: &Issue, prs: &[&PullRequest], place: Option<&Where>) -> String {
    let s = &issue.summary;
    let mut md = format!("# {} {}\n\n", s.key, s.summary);
    let mut facts = vec![
        format!("- Jira: {}", issue.url),
        format!("- Type: {} · Status: {} · Priority: {}", s.issue_type, s.status.name, s.priority.as_deref().unwrap_or("none")),
    ];
    if let Some((key, summary)) = &issue.parent {
        facts.push(format!("- Parent: {key} {summary}"));
    }
    if !issue.labels.is_empty() {
        facts.push(format!("- Labels: {}", issue.labels.join(", ")));
    }
    if let Some(place) = place {
        facts.push(format!(
            "- Repository: {} · branch `{}`{}",
            place.repo,
            place.branch,
            place.base.map(|b| format!(" (base `{b}`)")).unwrap_or_default()
        ));
    }
    md.push_str(&facts.join("\n"));

    let description = ultira_adf::to_markdown(&issue.description);
    md.push_str("\n\n## Description\n\n");
    md.push_str(if description.is_empty() { "_No description._" } else { &description });

    if !prs.is_empty() {
        md.push_str("\n\n## Pull requests\n\n");
        for pr in prs {
            md.push_str(&pr_line(pr));
            md.push('\n');
        }
    }

    let recent: Vec<_> = issue.comments.iter().rev().take(COMMENTS).collect();
    if !recent.is_empty() {
        md.push_str(&format!("\n\n## Latest comments (newest first, {} of {})\n", recent.len(), issue.comments.len()));
        for comment in recent {
            let who = comment.author.as_ref().map(|a| a.name.as_str()).unwrap_or("Someone");
            let date = comment.created.get(..10).unwrap_or(&comment.created);
            md.push_str(&format!("\n### {who} · {date}\n\n{}\n", ultira_adf::to_markdown(&comment.body)));
        }
    }
    md.trim_end().to_string() + "\n"
}

/// One Markdown list item per PR: link, title, branches, then state, approvals, requested
/// changes, open tasks and build.
pub(crate) fn pr_line(pr: &PullRequest) -> String {
    let mut notes = vec![pr.state.label().to_lowercase()];
    let approvers = pr.approvers();
    if !approvers.is_empty() {
        notes.push(format!("approved by {}", approvers.join(", ")));
    }
    let blockers = pr.changes_requested_by();
    if !blockers.is_empty() {
        notes.push(format!("changes requested by {}", blockers.join(", ")));
    }
    if let Some(tasks) = pr.tasks.filter(|t| t.open > 0) {
        notes.push(format!("{} open task{}", tasks.open, if tasks.open == 1 { "" } else { "s" }));
    }
    if let Some(build) = pr.build {
        notes.push(
            match build.state {
                BuildState::Passed => "build passed",
                BuildState::Failed => "build failed",
                BuildState::Running => "build running",
                BuildState::Stopped => "build stopped",
            }
            .into(),
        );
    }
    match &pr.merge_checks {
        ultira_forge::MergeChecks::Known(_) => {
            let (passed, total) = pr.merge_checks.tally();
            match pr.merge_checks.summary(true) {
                Some(failing) => notes.push(format!("merge checks {passed}/{total} pass (failing: {failing})")),
                None if total > 0 => notes.push(format!("merge checks {passed}/{total} pass")),
                None => {}
            }
        }
        ultira_forge::MergeChecks::Unknown(why) => notes.push(format!("merge checks unknown ({why})")),
        ultira_forge::MergeChecks::NotLoaded => {}
    }
    let branches = match (&pr.source_branch, &pr.target_branch) {
        (Some(from), Some(to)) => format!(" `{from}` → `{to}`"),
        _ => String::new(),
    };
    format!("- [{} #{}]({}) {}{branches} — {}", pr.repo, pr.number, pr.url, pr.title, notes.join(", "))
}

/// The first message: short, because the brief carries the details.
pub(crate) fn prompt(issue: &Issue, branch: &str) -> String {
    format!(
        "You're working on Jira ticket {key}: {summary}. The full ticket — description, checklist, linked pull requests and recent comments — is in {FILE}. \
Branch `{branch}` is checked out here. Read the brief, summarise what is still open, and propose a plan before changing anything.",
        key = issue.summary.key,
        summary = issue.summary.summary,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_has_ticket_facts_description_and_place() {
        let json: serde_json::Value = serde_json::from_str(include_str!("../../ultira-atlassian/tests/fixtures/issue.json")).unwrap();
        let issue = ultira_atlassian::issue_from_json(&json, "https://acme.atlassian.net/browse/X").unwrap();
        let md = ticket_brief(&issue, &[], Some(&Where { branch: "FFMTF-1-x", base: Some("main"), repo: "acme/app" }));
        assert!(md.starts_with(&format!("# {} {}", issue.summary.key, issue.summary.summary)));
        assert!(md.contains("## Description"));
        assert!(md.contains("branch `FFMTF-1-x` (base `main`)"));
        assert!(prompt(&issue, "FFMTF-1-x").contains(FILE));
    }
}
