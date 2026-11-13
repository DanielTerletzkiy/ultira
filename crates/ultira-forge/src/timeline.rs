//! What happened on a pull request, in date order: opened, commits pushed, comments with their
//! replies, verdicts, builds, tasks, merges and declines. Also its description, and the comments
//! on diff lines, which the PR page shows at their lines.
//!
//! Bitbucket Cloud: `/activity` (updates, verdicts, comments), `/commits`, `/statuses`, `/tasks`.
//! Bitbucket Data Center: `/activities` (all of it but builds) and the commit's build statuses.
//! GitHub: the issue timeline (commits, comments, closing), the reviews, the review comments
//! (on diff lines) and the head's check runs.

use std::collections::HashMap;

use anyhow::Result;
use serde_json::Value;

use crate::changes::{cloud_api, not_connected, server_path};
use crate::http;
use crate::{BuildState, Comment, Forges, Provider, PullRequest};

/// Pages of activity read at most.
const ACTIVITY_PAGES: usize = 10;

/// Which side of the diff a comment's line number counts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// The line as it was (a removed line).
    Old,
    /// The line as it is now (an added or unchanged line).
    New,
}

/// A comment and its replies (oldest first). With `path` it is about a file, with `line` about
/// one of its lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: u64,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub side: Side,
    pub root: Comment,
    pub replies: Vec<Comment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    pub hash: String,
    /// The first line of its message.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    Opened,
    Pushed(Vec<CommitInfo>),
    Comment(Thread),
    Approved,
    Unapproved,
    /// With what the reviewer said, where the provider keeps it with the verdict (GitHub).
    ChangesRequested(Option<String>),
    /// A review whose verdict was taken back (GitHub dismissals).
    Dismissed,
    Build { name: String, state: BuildState, url: Option<String> },
    TaskOpened(String),
    TaskResolved(String),
    ReadyForReview,
    Merged,
    Declined,
    Reopened,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// ISO 8601; may be empty when the provider didn't say.
    pub at: String,
    pub who: String,
    pub kind: EventKind,
}

/// Everything the PR page shows besides the diff.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Activity {
    /// The PR's description, as written (Markdown).
    pub description: String,
    /// When it was opened (ISO 8601).
    pub created: Option<String>,
    /// Oldest first.
    pub events: Vec<Event>,
    /// Comments on diff lines and files, for the Changes tab.
    pub threads: Vec<Thread>,
}

/// One comment as a provider lists it, before threads are put together.
#[derive(Debug, Clone)]
pub struct RawComment {
    pub id: u64,
    pub parent: Option<u64>,
    pub path: Option<String>,
    pub line: Option<u32>,
    pub side: Side,
    pub comment: Comment,
}

fn seconds(at: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(at).ok().map(|t| t.timestamp_millis())
}

/// Puts replies under the comment they answer (any depth), oldest first in each thread; threads
/// come in the order of their first comment.
pub fn threads(mut raw: Vec<RawComment>) -> Vec<Thread> {
    raw.sort_by_key(|c| seconds(&c.comment.created).unwrap_or(i64::MAX));
    let parent_of: HashMap<u64, Option<u64>> = raw.iter().map(|c| (c.id, c.parent)).collect();
    // A reply's root: follow parents up (a parent that isn't listed ends the walk there).
    let root_of = |mut id: u64| {
        for _ in 0..64 {
            match parent_of.get(&id).copied().flatten() {
                Some(parent) if parent_of.contains_key(&parent) => id = parent,
                _ => break,
            }
        }
        id
    };
    let mut out: Vec<Thread> = Vec::new();
    let mut index: HashMap<u64, usize> = HashMap::new();
    for c in raw {
        let root = root_of(c.id);
        let mut comment = c.comment;
        comment.thread = Some(root);
        comment.file = c.path.clone().or(comment.file);
        match index.get(&root) {
            Some(&i) if root != c.id => out[i].replies.push(comment),
            _ => {
                index.insert(c.id, out.len());
                out.push(Thread { id: c.id, path: c.path, line: c.line, side: c.side, root: comment, replies: Vec::new() });
            }
        }
    }
    out
}

/// The events in date order (those without a time last, in the order given), commits pushed one
/// after another by the same person folded into one push.
pub fn build_timeline(mut events: Vec<Event>) -> Vec<Event> {
    events.sort_by_key(|e| seconds(&e.at).unwrap_or(i64::MAX));
    let mut out: Vec<Event> = Vec::new();
    for event in events {
        if let (EventKind::Pushed(more), Some(Event { kind: EventKind::Pushed(commits), who, .. })) = (&event.kind, out.last_mut())
            && *who == event.who
        {
            commits.extend(more.iter().cloned());
            continue;
        }
        out.push(event);
    }
    out
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_string()
}

fn millis(v: &Value) -> String {
    v.as_i64().and_then(chrono::DateTime::from_timestamp_millis).map(|d| d.to_rfc3339()).unwrap_or_default()
}

fn build_state(state: &str) -> BuildState {
    match state {
        "SUCCESSFUL" | "success" | "neutral" | "skipped" => BuildState::Passed,
        "FAILED" | "failure" | "timed_out" | "action_required" => BuildState::Failed,
        "INPROGRESS" | "in_progress" | "queued" | "pending" => BuildState::Running,
        _ => BuildState::Stopped,
    }
}

fn comment(author: &str, text: &str, created: String) -> Comment {
    Comment { author: author.to_string(), text: text.to_string(), created, thread: None, file: None, verdict: None }
}

/// Bitbucket Cloud: the PR (description, opened), `/activity` pages, `/commits`, `/statuses` and
/// `/tasks`, each a JSON answer.
pub struct CloudAnswers {
    pub pr: Value,
    pub activity: Vec<Value>,
    pub commits: Vec<Value>,
    pub statuses: Value,
    pub tasks: Value,
}

pub fn cloud_activity(a: &CloudAnswers) -> Activity {
    let mut events = Vec::new();
    let author = a.pr["author"]["display_name"].as_str().unwrap_or_default().to_string();
    let created = a.pr["created_on"].as_str().map(str::to_string);
    if let Some(at) = &created {
        events.push(Event { at: at.clone(), who: author.clone(), kind: EventKind::Opened });
    }
    let mut raw = Vec::new();
    for item in a.activity.iter().flat_map(|page| page["values"].as_array().into_iter().flatten()) {
        let who = |v: &Value| v["display_name"].as_str().unwrap_or_default().to_string();
        if let Some(update) = item.get("update") {
            let kind = match update["state"].as_str() {
                Some("MERGED") => Some(EventKind::Merged),
                Some("DECLINED") | Some("SUPERSEDED") => Some(EventKind::Declined),
                _ => None,
            };
            if let Some(kind) = kind {
                events.push(Event { at: update["date"].as_str().unwrap_or_default().into(), who: who(&update["author"]), kind });
            }
        } else if let Some(approval) = item.get("approval") {
            events.push(Event { at: approval["date"].as_str().unwrap_or_default().into(), who: who(&approval["user"]), kind: EventKind::Approved });
        } else if let Some(changes) = item.get("changes_requested") {
            events.push(Event { at: changes["date"].as_str().unwrap_or_default().into(), who: who(&changes["user"]), kind: EventKind::ChangesRequested(None) });
        } else if let Some(c) = item.get("comment") {
            if c["deleted"].as_bool() == Some(true) {
                continue;
            }
            let Some(id) = c["id"].as_u64() else { continue };
            let (to, from) = (c["inline"]["to"].as_u64(), c["inline"]["from"].as_u64());
            raw.push(RawComment {
                id,
                parent: c["parent"]["id"].as_u64(),
                path: c["inline"]["path"].as_str().map(str::to_string),
                line: to.or(from).map(|n| n as u32),
                side: if to.is_none() && from.is_some() { Side::Old } else { Side::New },
                comment: comment(&who(&c["user"]), c["content"]["raw"].as_str().unwrap_or_default(), c["created_on"].as_str().unwrap_or_default().into()),
            });
        }
    }
    // The same comment can come twice (pages that moved while read).
    raw.sort_by_key(|c| c.id);
    raw.dedup_by_key(|c| c.id);
    for c in a.commits.iter().flat_map(|page| page["values"].as_array().into_iter().flatten()) {
        let who = c["author"]["user"]["display_name"].as_str().map(str::to_string).unwrap_or_else(|| c["author"]["raw"].as_str().unwrap_or_default().split(" <").next().unwrap_or_default().to_string());
        let hash = c["hash"].as_str().unwrap_or_default().to_string();
        events.push(Event { at: c["date"].as_str().unwrap_or_default().into(), who, kind: EventKind::Pushed(vec![CommitInfo { hash, message: first_line(c["message"].as_str().unwrap_or_default()) }]) });
    }
    for s in a.statuses["values"].as_array().into_iter().flatten() {
        let at = s["updated_on"].as_str().or(s["created_on"].as_str()).unwrap_or_default().to_string();
        let name = s["name"].as_str().or(s["key"].as_str()).unwrap_or("build").to_string();
        let kind = EventKind::Build { name, state: build_state(s["state"].as_str().unwrap_or_default()), url: s["url"].as_str().map(str::to_string) };
        events.push(Event { at, who: String::new(), kind });
    }
    for t in a.tasks["values"].as_array().into_iter().flatten() {
        let text = t["content"]["raw"].as_str().unwrap_or_default().to_string();
        let creator = t["creator"]["display_name"].as_str().unwrap_or_default().to_string();
        events.push(Event { at: t["created_on"].as_str().unwrap_or_default().into(), who: creator, kind: EventKind::TaskOpened(text.clone()) });
        if t["state"].as_str() == Some("RESOLVED") {
            let at = t["resolved_on"].as_str().or(t["updated_on"].as_str()).unwrap_or_default().to_string();
            let by = t["resolved_by"]["display_name"].as_str().unwrap_or_default().to_string();
            events.push(Event { at, who: by, kind: EventKind::TaskResolved(text) });
        }
    }
    finish(a.pr["description"].as_str().or(a.pr["summary"]["raw"].as_str()).unwrap_or_default(), created, events, raw)
}

/// Bitbucket Data Center: the PR, its `/activities` pages and the head's build statuses.
pub fn server_activity(pr: &Value, activities: &[Value], builds: &Value) -> Activity {
    let mut events = Vec::new();
    let mut raw = Vec::new();
    let created = (!pr["createdDate"].is_null()).then(|| millis(&pr["createdDate"]));
    for a in activities.iter().flat_map(|page| page["values"].as_array().into_iter().flatten()) {
        let at = millis(&a["createdDate"]);
        let who = a["user"]["displayName"].as_str().unwrap_or_default().to_string();
        let kind = match a["action"].as_str().unwrap_or_default() {
            "OPENED" => Some(EventKind::Opened),
            "APPROVED" => Some(EventKind::Approved),
            "UNAPPROVED" => Some(EventKind::Unapproved),
            "REVIEWED" => Some(EventKind::ChangesRequested(None)),
            "MERGED" => Some(EventKind::Merged),
            "DECLINED" => Some(EventKind::Declined),
            "REOPENED" => Some(EventKind::Reopened),
            "RESCOPED" => {
                let commits: Vec<CommitInfo> = a["added"]["commits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| CommitInfo { hash: c["id"].as_str().unwrap_or_default().into(), message: first_line(c["message"].as_str().unwrap_or_default()) })
                    .collect();
                (!commits.is_empty()).then_some(EventKind::Pushed(commits))
            }
            // A reply is its own activity too, and inside its root's: only roots are read.
            "COMMENTED" if a["commentAction"].as_str() == Some("ADDED") => {
                let anchor = &a["commentAnchor"];
                server_comment(&a["comment"], None, anchor, &mut raw, &mut events);
                None
            }
            _ => None,
        };
        if let Some(kind) = kind {
            events.push(Event { at, who, kind });
        }
    }
    for b in builds["values"].as_array().into_iter().flatten() {
        let name = b["name"].as_str().or(b["key"].as_str()).unwrap_or("build").to_string();
        let kind = EventKind::Build { name, state: build_state(b["state"].as_str().unwrap_or_default()), url: b["url"].as_str().map(str::to_string) };
        events.push(Event { at: millis(&b["dateAdded"]), who: String::new(), kind });
    }
    finish(pr["description"].as_str().unwrap_or_default(), created, events, raw)
}

/// A Data Center comment and its nested replies; a blocker comment is a task.
fn server_comment(c: &Value, parent: Option<u64>, anchor: &Value, raw: &mut Vec<RawComment>, events: &mut Vec<Event>) {
    let Some(id) = c["id"].as_u64() else { return };
    let author = c["author"]["displayName"].as_str().unwrap_or_default();
    let text = c["text"].as_str().unwrap_or_default();
    if c["severity"].as_str() == Some("BLOCKER") {
        events.push(Event { at: millis(&c["createdDate"]), who: author.into(), kind: EventKind::TaskOpened(text.into()) });
        if c["state"].as_str() == Some("RESOLVED") {
            let at = if c["resolvedDate"].is_null() { millis(&c["updatedDate"]) } else { millis(&c["resolvedDate"]) };
            let by = c["resolver"]["displayName"].as_str().unwrap_or_default();
            events.push(Event { at, who: by.into(), kind: EventKind::TaskResolved(text.into()) });
        }
    } else {
        let old = anchor["fileType"].as_str() == Some("FROM") || anchor["lineType"].as_str() == Some("REMOVED");
        raw.push(RawComment {
            id,
            parent,
            path: anchor["path"].as_str().map(str::to_string),
            line: anchor["line"].as_u64().map(|n| n as u32),
            side: if old { Side::Old } else { Side::New },
            comment: comment(author, text, millis(&c["createdDate"])),
        });
    }
    for reply in c["comments"].as_array().into_iter().flatten() {
        server_comment(reply, Some(id), anchor, raw, events);
    }
}

/// GitHub: the pull, its issue timeline pages, its reviews pages, its review comments (on diff
/// lines) and the head's check runs.
pub struct GitHubAnswers {
    pub pull: Value,
    pub timeline: Vec<Value>,
    pub reviews: Vec<Value>,
    pub review_comments: Vec<Value>,
    pub checks: Value,
}

pub fn github_activity(a: &GitHubAnswers) -> Activity {
    let mut events = Vec::new();
    let login = |v: &Value| v["login"].as_str().unwrap_or_default().to_string();
    let created = a.pull["created_at"].as_str().map(str::to_string);
    if let Some(at) = &created {
        events.push(Event { at: at.clone(), who: login(&a.pull["user"]), kind: EventKind::Opened });
    }
    let mut raw = Vec::new();
    for item in a.timeline.iter().flat_map(|page| page.as_array().into_iter().flatten()) {
        let at = item["created_at"].as_str().unwrap_or_default().to_string();
        let kind = match item["event"].as_str().unwrap_or_default() {
            "committed" => {
                let hash = item["sha"].as_str().unwrap_or_default().to_string();
                let at = item["committer"]["date"].as_str().or(item["author"]["date"].as_str()).unwrap_or_default().to_string();
                let who = item["author"]["name"].as_str().unwrap_or_default().to_string();
                events.push(Event { at, who, kind: EventKind::Pushed(vec![CommitInfo { hash, message: first_line(item["message"].as_str().unwrap_or_default()) }]) });
                continue;
            }
            "commented" => {
                let Some(id) = item["id"].as_u64() else { continue };
                // Conversation comments have no threads on GitHub: replies quote.
                raw.push(RawComment { id, parent: None, path: None, line: None, side: Side::New, comment: comment(&login(&item["user"]), item["body"].as_str().unwrap_or_default(), at) });
                continue;
            }
            "merged" => EventKind::Merged,
            "closed" => EventKind::Declined,
            "reopened" => EventKind::Reopened,
            "ready_for_review" => EventKind::ReadyForReview,
            _ => continue,
        };
        events.push(Event { at, who: login(&item["actor"]), kind });
    }
    // Closing by merging comes as both: the merge says it.
    if events.iter().any(|e| e.kind == EventKind::Merged) {
        events.retain(|e| e.kind != EventKind::Declined);
    }
    for r in a.reviews.iter().flat_map(|page| page.as_array().into_iter().flatten()) {
        let at = r["submitted_at"].as_str().unwrap_or_default().to_string();
        let who = login(&r["user"]);
        let body = r["body"].as_str().filter(|b| !b.trim().is_empty()).map(str::to_string);
        let kind = match r["state"].as_str().unwrap_or_default() {
            "APPROVED" => EventKind::Approved,
            "CHANGES_REQUESTED" => EventKind::ChangesRequested(body.clone()),
            "DISMISSED" => EventKind::Dismissed,
            // A review that only comments: its text is a comment.
            "COMMENTED" => match (&body, r["id"].as_u64()) {
                (Some(text), Some(id)) => {
                    raw.push(RawComment { id, parent: None, path: None, line: None, side: Side::New, comment: comment(&who, text, at) });
                    continue;
                }
                _ => continue,
            },
            _ => continue,
        };
        // An approval's words are said with it: they show as its comment.
        if let (EventKind::Approved, Some(text), Some(id)) = (&kind, &body, r["id"].as_u64()) {
            let mut said = comment(&who, text, at.clone());
            said.verdict = Some("Approved");
            raw.push(RawComment { id, parent: None, path: None, line: None, side: Side::New, comment: said });
        }
        events.push(Event { at, who, kind });
    }
    for c in a.review_comments.iter().flat_map(|page| page.as_array().into_iter().flatten()) {
        let Some(id) = c["id"].as_u64() else { continue };
        let line = c["line"].as_u64().or(c["original_line"].as_u64()).map(|n| n as u32);
        raw.push(RawComment {
            id,
            parent: c["in_reply_to_id"].as_u64(),
            path: c["path"].as_str().map(str::to_string),
            line,
            side: if c["side"].as_str() == Some("LEFT") { Side::Old } else { Side::New },
            comment: comment(&login(&c["user"]), c["body"].as_str().unwrap_or_default(), c["created_at"].as_str().unwrap_or_default().into()),
        });
    }
    for c in a.checks["check_runs"].as_array().into_iter().flatten() {
        let at = c["completed_at"].as_str().or(c["started_at"].as_str()).unwrap_or_default().to_string();
        let state = match (c["status"].as_str(), c["conclusion"].as_str()) {
            (Some("completed"), Some(conclusion)) => build_state(conclusion),
            (Some("completed"), None) => BuildState::Stopped,
            _ => BuildState::Running,
        };
        let name = c["name"].as_str().unwrap_or("check").to_string();
        events.push(Event { at, who: String::new(), kind: EventKind::Build { name, state, url: c["html_url"].as_str().map(str::to_string) } });
    }
    finish(a.pull["body"].as_str().unwrap_or_default(), created, events, raw)
}

/// Threads into events (each at its first comment) and the inline ones kept for the diff.
fn finish(description: &str, created: Option<String>, mut events: Vec<Event>, raw: Vec<RawComment>) -> Activity {
    let threads = threads(raw);
    let inline: Vec<Thread> = threads.iter().filter(|t| t.path.is_some()).cloned().collect();
    for thread in threads {
        events.push(Event { at: thread.root.created.clone(), who: thread.root.author.clone(), kind: EventKind::Comment(thread) });
    }
    Activity { description: description.to_string(), created, events: build_timeline(events), threads: inline }
}

impl Forges {
    /// The PR's description, timeline and comments on its diff.
    pub fn pr_activity(&self, pr: &PullRequest) -> Result<Activity> {
        match pr.provider {
            Provider::BitbucketCloud => {
                let client = self.bitbucket_cloud.as_ref().ok_or_else(|| not_connected(pr))?;
                let (agent, auth) = (http::agent(), client.auth_header());
                let base = cloud_api(pr);
                let get = |url: String| http::get(&agent, &url, auth);
                let pages = |first: String| -> Result<Vec<Value>> {
                    let mut url = Some(first);
                    let mut out = Vec::new();
                    for _ in 0..ACTIVITY_PAGES {
                        let Some(next) = url.take() else { break };
                        let page = get(next)?;
                        url = page["next"].as_str().map(str::to_string);
                        out.push(page);
                    }
                    Ok(out)
                };
                let answers = CloudAnswers {
                    pr: get(format!("{base}?fields=description,summary.raw,created_on,author.display_name"))?,
                    activity: pages(format!("{base}/activity?pagelen=50"))?,
                    commits: pages(format!("{base}/commits?pagelen=100"))?,
                    statuses: get(format!("{base}/statuses?pagelen=100"))?,
                    tasks: get(format!("{base}/tasks?pagelen=100"))?,
                };
                Ok(cloud_activity(&answers))
            }
            Provider::BitbucketServer => {
                let client = self.bitbucket_server.as_ref().ok_or_else(|| not_connected(pr))?;
                let (agent, auth) = (http::agent(), client.auth_header());
                let path = format!("{}{}", client.base(), server_path(pr));
                let head = http::get(&agent, &path, auth)?;
                let mut activities = Vec::new();
                let mut start = 0;
                for _ in 0..ACTIVITY_PAGES {
                    let page = http::get(&agent, &format!("{path}/activities?limit=100&start={start}"), auth)?;
                    let next = page["nextPageStart"].as_u64().filter(|_| page["isLastPage"].as_bool() == Some(false));
                    activities.push(page);
                    match next {
                        Some(next) => start = next,
                        None => break,
                    }
                }
                let builds = match head["fromRef"]["latestCommit"].as_str() {
                    Some(commit) => http::get(&agent, &format!("{}/rest/build-status/1.0/commits/{commit}?limit=100", client.base()), auth).unwrap_or(Value::Null),
                    None => Value::Null,
                };
                Ok(server_activity(&head, &activities, &builds))
            }
            Provider::GitHub => {
                let client = self.github.as_ref().ok_or_else(|| not_connected(pr))?;
                let (agent, auth) = (http::agent(), client.auth_header());
                let base = format!("{}/repos/{}", crate::github::API, pr.repo);
                let get = |url: String| http::get(&agent, &url, auth);
                let pages = |url: &str| -> Result<Vec<Value>> {
                    let mut out = Vec::new();
                    for n in 1..=ACTIVITY_PAGES {
                        let page = get(format!("{url}{}per_page=100&page={n}", if url.contains('?') { "&" } else { "?" }))?;
                        let full = page.as_array().is_some_and(|a| a.len() == 100);
                        out.push(page);
                        if !full {
                            break;
                        }
                    }
                    Ok(out)
                };
                let pull = get(format!("{base}/pulls/{}", pr.number))?;
                let checks = match pull["head"]["sha"].as_str() {
                    Some(sha) => get(format!("{base}/commits/{sha}/check-runs?per_page=100")).unwrap_or(Value::Null),
                    None => Value::Null,
                };
                let answers = GitHubAnswers {
                    timeline: pages(&format!("{base}/issues/{}/timeline", pr.number))?,
                    reviews: pages(&format!("{base}/pulls/{}/reviews", pr.number))?,
                    review_comments: pages(&format!("{base}/pulls/{}/comments", pr.number))?,
                    checks,
                    pull,
                };
                Ok(github_activity(&answers))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw(id: u64, parent: Option<u64>, at: &str) -> RawComment {
        RawComment { id, parent, path: None, line: None, side: Side::New, comment: comment("kim", &format!("c{id}"), at.into()) }
    }

    #[test]
    fn replies_go_under_their_root_in_order() {
        let list = threads(vec![
            raw(3, Some(2), "2026-11-10T10:03:00Z"),
            raw(1, None, "2026-11-10T10:00:00Z"),
            raw(2, Some(1), "2026-11-10T10:02:00Z"),
            raw(4, None, "2026-11-10T10:01:00Z"),
            // Its parent was deleted: it starts a thread of its own.
            raw(5, Some(99), "2026-11-10T10:04:00Z"),
        ]);
        assert_eq!(list.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 4, 5]);
        assert_eq!(list[0].replies.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["c2", "c3"]);
        assert!(list[0].replies.iter().all(|c| c.thread == Some(1)), "a reply answers in the root's thread");
    }

    #[test]
    fn the_timeline_is_in_date_order_with_pushes_folded() {
        let push = |at: &str, who: &str, hash: &str| Event { at: at.into(), who: who.into(), kind: EventKind::Pushed(vec![CommitInfo { hash: hash.into(), message: String::new() }]) };
        let events = build_timeline(vec![
            Event { at: "2026-11-10T12:00:00Z".into(), who: "alex".into(), kind: EventKind::Approved },
            push("2026-11-10T10:00:00+00:00", "sam", "a"),
            Event { at: "2026-11-10T09:00:00Z".into(), who: "sam".into(), kind: EventKind::Opened },
            push("2026-11-10T10:05:00Z", "sam", "b"),
            push("2026-11-10T11:00:00Z", "kim", "c"),
            Event { at: String::new(), who: String::new(), kind: EventKind::Merged },
        ]);
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| match &e.kind {
                EventKind::Opened => "opened",
                EventKind::Pushed(c) if c.len() == 2 => "pushed 2",
                EventKind::Pushed(_) => "pushed 1",
                EventKind::Approved => "approved",
                EventKind::Merged => "merged",
                _ => "?",
            })
            .collect();
        assert_eq!(kinds, ["opened", "pushed 2", "pushed 1", "approved", "merged"]);
    }

    #[test]
    fn cloud_activity_reads_verdicts_comments_builds_and_tasks() {
        let a = CloudAnswers {
            pr: json!({ "description": "Adds coupons.", "created_on": "2026-11-01T09:00:00+00:00", "author": { "display_name": "Sam Rivera" } }),
            activity: vec![json!({ "values": [
                { "update": { "state": "MERGED", "date": "2026-11-05T09:00:00+00:00", "author": { "display_name": "Alex Kim" } } },
                { "approval": { "date": "2026-11-04T09:00:00+00:00", "user": { "display_name": "Alex Kim" } } },
                { "comment": { "id": 11, "parent": { "id": 10 }, "content": { "raw": "Done." }, "user": { "display_name": "Sam Rivera" }, "created_on": "2026-11-03T10:00:00+00:00", "inline": { "path": "src/a.ts", "to": 12 } } },
                { "comment": { "id": 10, "content": { "raw": "Off by one?" }, "user": { "display_name": "Maria Lopez" }, "created_on": "2026-11-03T09:00:00+00:00", "inline": { "path": "src/a.ts", "to": 12 } } },
                { "update": { "state": "OPEN", "date": "2026-11-01T09:00:00+00:00", "author": { "display_name": "Sam Rivera" } } },
            ]})],
            commits: vec![json!({ "values": [{ "hash": "abc", "message": "Add coupons\n\nlong", "date": "2026-11-01T08:00:00+00:00", "author": { "raw": "Sam Rivera <sam@acme.dev>" } }] })],
            statuses: json!({ "values": [{ "name": "unit", "state": "FAILED", "updated_on": "2026-11-02T09:00:00+00:00" }] }),
            tasks: json!({ "values": [{ "content": { "raw": "Add a test" }, "state": "RESOLVED", "created_on": "2026-11-03T09:30:00+00:00", "resolved_on": "2026-11-04T08:00:00+00:00", "creator": { "display_name": "Maria Lopez" }, "resolved_by": { "display_name": "Sam Rivera" } }] }),
        };
        let activity = cloud_activity(&a);
        assert_eq!(activity.description, "Adds coupons.");
        let kinds: Vec<String> = activity.events.iter().map(|e| format!("{:?}", std::mem::discriminant(&e.kind))).collect();
        assert_eq!(kinds.len(), 8, "{:#?}", activity.events);
        assert!(matches!(&activity.events[0].kind, EventKind::Pushed(c) if c[0].message == "Add coupons"));
        assert_eq!(activity.events[1].kind, EventKind::Opened);
        assert!(matches!(activity.events[2].kind, EventKind::Build { state: BuildState::Failed, .. }));
        assert!(matches!(&activity.events[3].kind, EventKind::Comment(t) if t.replies.len() == 1 && t.line == Some(12)));
        assert!(matches!(&activity.events[4].kind, EventKind::TaskOpened(t) if t == "Add a test"));
        assert!(matches!(activity.events[7].kind, EventKind::Merged));
        assert_eq!(activity.threads.len(), 1);
        assert_eq!(activity.threads[0].path.as_deref(), Some("src/a.ts"));
    }

    #[test]
    fn data_center_activity_reads_rescopes_tasks_and_anchors() {
        let pr = json!({ "description": "Retries.", "createdDate": 1_762_000_000_000_i64 });
        let activities = vec![json!({ "values": [
            { "action": "COMMENTED", "commentAction": "ADDED", "createdDate": 1_762_000_300_000_i64, "user": { "displayName": "Priya" },
              "commentAnchor": { "path": "retry.go", "line": 7, "lineType": "REMOVED", "fileType": "FROM" },
              "comment": { "id": 5, "text": "Why remove?", "author": { "displayName": "Priya" }, "createdDate": 1_762_000_300_000_i64,
                "comments": [{ "id": 6, "text": "Dead code.", "author": { "displayName": "Sam" }, "createdDate": 1_762_000_400_000_i64 }] } },
            { "action": "COMMENTED", "commentAction": "ADDED", "createdDate": 1_762_000_250_000_i64, "user": { "displayName": "Priya" },
              "comment": { "id": 7, "text": "Add jitter", "severity": "BLOCKER", "state": "OPEN", "author": { "displayName": "Priya" }, "createdDate": 1_762_000_250_000_i64 } },
            { "action": "RESCOPED", "createdDate": 1_762_000_200_000_i64, "user": { "displayName": "Sam" }, "added": { "commits": [{ "id": "f00", "message": "Backoff" }] } },
            { "action": "OPENED", "createdDate": 1_762_000_000_000_i64, "user": { "displayName": "Sam" } },
        ]})];
        let builds = json!({ "values": [{ "name": "ci", "state": "SUCCESSFUL", "dateAdded": 1_762_000_500_000_i64 }] });
        let activity = server_activity(&pr, &activities, &builds);
        let order: Vec<&str> = activity
            .events
            .iter()
            .map(|e| match &e.kind {
                EventKind::Opened => "opened",
                EventKind::Pushed(_) => "pushed",
                EventKind::TaskOpened(_) => "task",
                EventKind::Comment(_) => "comment",
                EventKind::Build { .. } => "build",
                _ => "?",
            })
            .collect();
        assert_eq!(order, ["opened", "pushed", "task", "comment", "build"]);
        let thread = &activity.threads[0];
        assert_eq!((thread.line, thread.side, thread.replies.len()), (Some(7), Side::Old, 1));
    }

    #[test]
    fn github_activity_merges_timeline_and_reviews() {
        let a = GitHubAnswers {
            pull: json!({ "body": "Bump", "created_at": "2026-11-01T09:00:00Z", "user": { "login": "dependabot" }, "head": { "sha": "abc" } }),
            timeline: vec![json!([
                { "event": "committed", "sha": "abc", "message": "Bump x", "author": { "name": "dependabot", "date": "2026-11-01T08:59:00Z" }, "committer": { "date": "2026-11-01T08:59:00Z" } },
                { "event": "commented", "id": 1, "body": "LGTM?", "user": { "login": "sam" }, "created_at": "2026-11-02T09:00:00Z" },
                { "event": "merged", "actor": { "login": "sam" }, "created_at": "2026-11-03T09:00:00Z" },
                { "event": "closed", "actor": { "login": "sam" }, "created_at": "2026-11-03T09:00:00Z" },
            ])],
            reviews: vec![json!([{ "id": 9, "state": "CHANGES_REQUESTED", "body": "Pin it", "user": { "login": "kim" }, "submitted_at": "2026-11-02T10:00:00Z" }])],
            review_comments: vec![json!([
                { "id": 20, "path": "go.mod", "line": 3, "side": "RIGHT", "body": "here", "user": { "login": "kim" }, "created_at": "2026-11-02T10:00:01Z" },
                { "id": 21, "in_reply_to_id": 20, "path": "go.mod", "line": 3, "body": "ok", "user": { "login": "dependabot" }, "created_at": "2026-11-02T11:00:00Z" },
            ])],
            checks: json!({ "check_runs": [{ "name": "test", "status": "completed", "conclusion": "success", "completed_at": "2026-11-01T09:10:00Z" }] }),
        };
        let activity = github_activity(&a);
        assert!(!activity.events.iter().any(|e| e.kind == EventKind::Declined), "a merge closes it too, said once");
        assert!(activity.events.iter().any(|e| e.kind == EventKind::ChangesRequested(Some("Pin it".into()))));
        assert_eq!(activity.threads.len(), 1);
        assert_eq!(activity.threads[0].replies[0].text, "ok");
        assert_eq!(activity.events.last().map(|e| &e.kind), Some(&EventKind::Merged));
    }
}
