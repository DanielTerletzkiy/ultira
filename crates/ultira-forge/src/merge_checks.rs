//! The provider's own merge checks: the rules a merge must pass (approvals, builds, tasks, how
//! far behind, conflicts…), as the provider itself reports them. Ultira's own reading of
//! reviewers and builds can't know them: a repository may want two approvals where Ultira sees
//! one, so "Ready to merge" waits for these.
//!
//! - Bitbucket Cloud: `GET …/pullrequests/{id}/mergeability/checks` (scope read:pullrequest),
//!   what the merge endpoint checks before merging. The branch restrictions behind it
//!   (`…/branch-restrictions`) need admin:repository, which a developer's token doesn't have.
//! - Bitbucket Data Center: `GET …/pull-requests/{id}/merge` (repository read), `canMerge` and the
//!   vetoes; it names only the checks that fail.
//! - GitHub: the PR's `mergeable_state`, and for a blocked one the branch's rules
//!   (`GET /repos/{o}/{r}/rules/branches/{branch}`, read access) to say what it waits for.

use serde_json::Value;

use crate::{Provider, PullRequest};

/// How one merge check stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Passed,
    Failed,
    /// Still being evaluated (a build running, a custom check not done yet).
    Pending,
    /// The provider couldn't evaluate it: that doesn't make the PR mergeable.
    Unknown,
}

/// What a merge check is about, so where the PR stands can say what it waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    Approvals,
    Builds,
    Tasks,
    ChangesRequested,
    Comments,
    CommitsBehind,
    Conflicts,
    Permission,
    State,
    Other,
}

/// One of the provider's merge checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeCheck {
    pub kind: CheckKind,
    /// As the provider's own list names it: "2+ approvals", "All tasks resolved".
    pub name: String,
    pub status: CheckStatus,
    /// It stops a merge now: the provider enforces it. A failed check that doesn't block is
    /// advice (Bitbucket without "Prevent a merge with unresolved merge checks").
    pub blocking: bool,
    /// What is missing while it doesn't pass: "Needs 2 approvals (has 1)".
    pub problem: Option<String>,
    /// A precondition (open, your permission, no conflicts, the merge queue): listed only while
    /// it doesn't pass, as the provider's page does.
    pub precondition: bool,
}

impl MergeCheck {
    fn new(kind: CheckKind, name: impl Into<String>, status: CheckStatus, blocking: bool, problem: Option<String>) -> Self {
        MergeCheck { kind, name: name.into(), status, blocking, problem: problem.filter(|_| status != CheckStatus::Passed), precondition: false }
    }

    fn precondition(mut self) -> Self {
        self.precondition = true;
        self
    }

    /// What it needs, or its name when the provider doesn't say more.
    pub fn need(&self) -> &str {
        self.problem.as_deref().unwrap_or(&self.name)
    }

    /// It keeps the PR from being merged: it doesn't pass and the provider enforces it, or with
    /// `strict` (where it stands, not whether Merge may try) it failed at all.
    pub fn stops(&self, strict: bool) -> bool {
        match self.status {
            CheckStatus::Passed => false,
            CheckStatus::Failed => self.blocking || strict,
            CheckStatus::Pending | CheckStatus::Unknown => self.blocking,
        }
    }
}

/// A PR's merge checks, as far as Ultira knows them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MergeChecks {
    /// Not looked up (no details yet, or a draft or closed PR).
    #[default]
    NotLoaded,
    /// The provider wouldn't say; why, in a few words.
    Unknown(String),
    /// The checks the provider runs before a merge. Empty: none blocks it (a provider that only
    /// names what fails, or a branch without rules).
    Known(Vec<MergeCheck>),
}

impl MergeChecks {
    pub fn known(&self) -> Option<&[MergeCheck]> {
        match self {
            MergeChecks::Known(checks) => Some(checks),
            _ => None,
        }
    }

    /// The checks to show: every rule, and a precondition only while it doesn't pass.
    pub fn listed(&self) -> Vec<&MergeCheck> {
        self.known().unwrap_or_default().iter().filter(|c| !c.precondition || c.status != CheckStatus::Passed).collect()
    }

    /// (passed, listed): "5 of 6".
    pub fn tally(&self) -> (usize, usize) {
        let listed = self.listed();
        (listed.iter().filter(|c| c.status == CheckStatus::Passed).count(), listed.len())
    }

    /// The checks that keep the PR from being merged (see [`MergeCheck::stops`]).
    pub fn stopping(&self, strict: bool) -> Vec<&MergeCheck> {
        self.known().unwrap_or_default().iter().filter(|c| c.stops(strict)).collect()
    }

    /// What blocks it, in one line: "Needs 2 approvals (has 1) · Tasks are still open".
    pub fn summary(&self, strict: bool) -> Option<String> {
        let stopping = self.stopping(strict);
        (!stopping.is_empty()).then(|| stopping.iter().map(|c| c.need()).collect::<Vec<_>>().join(" · "))
    }
}

/// A merge the provider refused, with its merge checks read again right after.
#[derive(Debug)]
pub struct MergeRefused {
    pub provider: Provider,
    /// The checks as they are now (`Unknown` when they couldn't be read again).
    pub checks: MergeChecks,
    /// The provider's own answer, without the HTTP code: "1 failed merge check: 2+ approvals".
    pub said: String,
}

impl std::fmt::Display for MergeRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.checks.summary(false) {
            Some(what) => write!(f, "{}'s merge checks block it: {}", self.provider.label(), lower_first(&what)),
            None => write!(f, "{} refused it: {}", self.provider.label(), self.said),
        }
    }
}

impl std::error::Error for MergeRefused {}

/// The provider's error without "HTTP 400: ", which says nothing to anyone.
pub(crate) fn without_code(error: &str) -> String {
    match error.strip_prefix("HTTP ").and_then(|rest| rest.split_once(": ")) {
        Some((code, rest)) if code.chars().all(|c| c.is_ascii_digit()) => rest.to_string(),
        _ => error.to_string(),
    }
}

/// The failed checks a refused merge names, when the checks themselves can't be read:
/// Bitbucket Cloud's "1 failed merge check: 2+ approvals; All tasks resolved" (its
/// `fields.merge_checks`, see `http::read`).
pub(crate) fn named_in(said: &str) -> Option<MergeChecks> {
    let (_, names) = said.split_once("merge check").and_then(|(_, rest)| rest.split_once(": "))?;
    let checks: Vec<MergeCheck> = names
        .split("; ")
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| MergeCheck::new(kind_from_words(name, ""), name, CheckStatus::Failed, true, None))
        .collect();
    (!checks.is_empty()).then_some(MergeChecks::Known(checks))
}

/// Why a provider's merge checks couldn't be read, in a few words.
pub(crate) fn unknown_because(err: &anyhow::Error) -> String {
    let text = format!("{err:#}");
    if text.contains("(403)") {
        "this token may not read them (403)".into()
    } else if text.contains("(404)") {
        "this server doesn't offer them (404)".into()
    } else if text.contains("(429)") {
        "the provider's limit for reading them was reached".into()
    } else if text.contains("HTTP 5") {
        format!("the provider couldn't evaluate them ({})", text.split(':').next().unwrap_or("HTTP 5xx"))
    } else {
        text
    }
}

fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// "1 approval", "2 approvals".
fn count(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The number a `requirement` / `observed` object holds (`{"minimum_approvals": 2}`), preferring
/// a key that says it counts.
fn number(v: &Value) -> Option<u64> {
    let map = v.as_object()?;
    map.iter().find(|(k, n)| k.contains("count") && n.is_u64()).or_else(|| map.iter().find(|(_, n)| n.is_u64())).and_then(|(_, n)| n.as_u64())
}

fn status_of(v: &Value) -> CheckStatus {
    match v.as_str() {
        Some("PASSED" | "SKIPPED") => CheckStatus::Passed,
        Some("FAILED") => CheckStatus::Failed,
        Some("PENDING") => CheckStatus::Pending,
        _ => CheckStatus::Unknown,
    }
}

/// Bitbucket Cloud's `mergeability/checks` answer.
pub(crate) fn parse_cloud(page: &Value) -> Vec<MergeCheck> {
    page["values"].as_array().into_iter().flatten().map(cloud_check).collect()
}

fn cloud_check(c: &Value) -> MergeCheck {
    let status = status_of(&c["status"]);
    let blocking = c["blocking"].as_bool().unwrap_or(status == CheckStatus::Failed);
    let check = |kind, name: &str, problem: Option<String>| MergeCheck::new(kind, name, status, blocking, problem);
    match c["type"].as_str().unwrap_or_default() {
        "pullrequest_state_check" => {
            let state = c["state"].as_str().unwrap_or("not open").to_lowercase();
            let problem = if state == "open" { "It is queued to merge already".to_string() } else { format!("It is {state}") };
            check(CheckKind::State, "Pull request is open", Some(problem)).precondition()
        }
        "current_user_permission_check" => check(CheckKind::Permission, "You may merge into the target branch", Some("You may not merge into its target branch".into())).precondition(),
        "git_mergeability_check" => {
            let problem = match c["reason"].as_str() {
                Some("conflicts") => "Has merge conflicts",
                Some("merge_impossible") => "Git can't merge it",
                _ => "Couldn't check for merge conflicts",
            };
            check(CheckKind::Conflicts, "No merge conflicts", Some(problem.into())).precondition()
        }
        "standard_merge_check" => standard_check(c, status, blocking),
        "custom_pre_merge_check" | "custom_on_merge_check" => {
            let name = c["check"]["name"].as_str().unwrap_or("Custom merge check");
            check(CheckKind::Other, name, c["message"].as_str().map(str::to_string).or_else(|| Some(format!("{name}: not passed"))))
        }
        "merge_queue_check" => {
            let queue = &c["merge_queue"];
            let problem = format!("The merge queue {} is {}", queue["name"].as_str().unwrap_or_default(), queue["state"].as_str().unwrap_or("not accepting pull requests").to_lowercase());
            check(CheckKind::Other, "Merge queue accepts it", Some(problem)).precondition()
        }
        other => check(CheckKind::Other, &humanized(other), None).precondition(),
    }
}

/// One branch restriction (`check.kind`), named like Bitbucket's own list: "2+ approvals".
fn standard_check(c: &Value, status: CheckStatus, blocking: bool) -> MergeCheck {
    let kind = c["check"]["kind"].as_str().unwrap_or_default();
    let (need, have) = (number(&c["requirement"]), number(&c["observed"]));
    let has = have.map(|h| format!(" (has {h})")).unwrap_or_default();
    let (what, name, problem) = if kind.contains("default_reviewer") {
        let n = need.unwrap_or(1);
        (CheckKind::Approvals, format!("{n}+ {} from default reviewers", if n == 1 { "approval" } else { "approvals" }), format!("Needs {} from default reviewers{has}", count(n, "approval", "approvals")))
    } else if kind.contains("approval") {
        let n = need.unwrap_or(1);
        (CheckKind::Approvals, format!("{n}+ {}", if n == 1 { "approval" } else { "approvals" }), format!("Needs {}{has}", count(n, "approval", "approvals")))
    } else if kind.contains("build") {
        let n = need.unwrap_or(1);
        (CheckKind::Builds, format!("{n}+ successful {}", if n == 1 { "build" } else { "builds" }), format!("Needs {}{has}", count(n, "passing build", "passing builds")))
    } else if kind.contains("behind") {
        let name = need.map_or("Not too far behind the destination branch".into(), |n| format!("Up to {} behind the destination branch", count(n, "commit", "commits")));
        let problem = match (have, need) {
            (Some(h), Some(n)) => format!("{} behind the destination branch (up to {n})", count(h, "commit", "commits")),
            _ => "Too far behind the destination branch: update it".into(),
        };
        (CheckKind::CommitsBehind, name, problem)
    } else if kind.contains("changes_requested") {
        (CheckKind::ChangesRequested, "No changes requested".into(), "Changes are requested".into())
    } else if kind.contains("task") {
        (CheckKind::Tasks, "All tasks resolved".into(), have.filter(|h| *h > 0).map_or("Tasks are still open".into(), |h| format!("{} open", count(h, "task", "tasks"))))
    } else if kind.contains("comment") {
        (CheckKind::Comments, "All comments resolved".into(), "Comments are still unresolved".into())
    } else if kind.contains("dependenc") {
        (CheckKind::Other, "All dependencies merged".into(), "A pull request it depends on isn't merged".into())
    } else {
        let name = humanized(kind);
        (CheckKind::Other, name.clone(), format!("{name}: not met"))
    };
    MergeCheck::new(what, name, status, blocking, Some(problem))
}

/// `maximum_commits_behind` → "Maximum commits behind".
fn humanized(id: &str) -> String {
    let words = id.replace(['_', '-'], " ");
    let words = words.trim();
    if words.is_empty() { "Merge check".into() } else { format!("{}{}", words[..1].to_uppercase(), &words[1..]) }
}

/// Bitbucket Data Center's `GET …/merge`: whether it can merge, and the vetoes (only what fails).
pub(crate) fn parse_server(v: &Value) -> Vec<MergeCheck> {
    let mut checks = Vec::new();
    if v["conflicted"].as_bool() == Some(true) {
        checks.push(MergeCheck::new(CheckKind::Conflicts, "No merge conflicts", CheckStatus::Failed, true, Some("Has merge conflicts".into())).precondition());
    }
    for veto in v["vetoes"].as_array().into_iter().flatten() {
        let summary = veto["summaryMessage"].as_str().unwrap_or("Merge check").trim();
        let detail = veto["detailedMessage"].as_str().map(str::trim).filter(|d| !d.is_empty()).unwrap_or(summary);
        checks.push(MergeCheck::new(kind_from_words(summary, detail), summary, CheckStatus::Failed, true, Some(detail.to_string())));
    }
    if checks.is_empty() && v["canMerge"].as_bool() == Some(false) {
        let outcome = v["outcome"].as_str().unwrap_or("refused").to_lowercase();
        checks.push(MergeCheck::new(CheckKind::Other, "Bitbucket allows the merge", CheckStatus::Failed, true, Some(format!("Bitbucket won't merge it ({outcome})"))));
    }
    checks
}

/// A check's kind from its words alone (a Data Center veto, a name in a refusal).
fn kind_from_words(summary: &str, detail: &str) -> CheckKind {
    let text = format!("{summary} {detail}").to_lowercase();
    if text.contains("behind") {
        CheckKind::CommitsBehind
    } else if text.contains("comment") {
        CheckKind::Comments
    } else if text.contains("approv") {
        CheckKind::Approvals
    } else if text.contains("build") {
        CheckKind::Builds
    } else if text.contains("task") {
        CheckKind::Tasks
    } else if text.contains("needs work") || text.contains("changes requested") {
        CheckKind::ChangesRequested
    } else {
        CheckKind::Other
    }
}

/// GitHub: `mergeable_state` of the PR (its `GET /pulls/{n}`), and for a blocked one the target
/// branch's `rules` (null when not read), so "blocked" can say what it waits for.
pub(crate) fn parse_github(pull: &Value, rules: &Value, pr: &PullRequest) -> MergeChecks {
    let check = |kind, name: &str, problem: &str| MergeCheck::new(kind, name, CheckStatus::Failed, true, Some(problem.into()));
    let base = pr.target_branch.as_deref().unwrap_or("the base branch");
    MergeChecks::Known(match pull["mergeable_state"].as_str() {
        Some("clean" | "has_hooks" | "unstable" | "draft") => Vec::new(),
        Some("dirty") => vec![check(CheckKind::Conflicts, "No merge conflicts", "Has merge conflicts").precondition()],
        Some("behind") => vec![check(CheckKind::CommitsBehind, "Up to date with the base branch", &format!("Behind {base}: update the branch"))],
        Some("blocked") => {
            let mut checks = ruled(rules, pr);
            if !checks.iter().any(|c| c.status != CheckStatus::Passed) && pr.changes_requested_by().is_empty() {
                checks.push(check(CheckKind::Other, "Branch protection", "GitHub's branch protection blocks it: required reviews or checks"));
            }
            checks
        }
        _ => return MergeChecks::Unknown("GitHub is still working out whether it can be merged".into()),
    })
}

/// What the branch's rules ask of a PR, checked against it: approvals and required checks.
fn ruled(rules: &Value, pr: &PullRequest) -> Vec<MergeCheck> {
    let mut checks = Vec::new();
    for rule in rules.as_array().into_iter().flatten() {
        let params = &rule["parameters"];
        match rule["type"].as_str() {
            Some("pull_request") => {
                if let Some(n) = params["required_approving_review_count"].as_u64().filter(|n| *n > 0) {
                    let have = pr.approvers().len() as u64;
                    let status = if have >= n { CheckStatus::Passed } else { CheckStatus::Failed };
                    let name = format!("{n}+ {}", if n == 1 { "approval" } else { "approvals" });
                    checks.push(MergeCheck::new(CheckKind::Approvals, name, status, true, Some(format!("Needs {} (has {have})", count(n, "approval", "approvals")))));
                }
            }
            Some("required_status_checks") => {
                for required in params["required_status_checks"].as_array().into_iter().flatten() {
                    let Some(context) = required["context"].as_str() else { continue };
                    let state = pr.checks.iter().find(|c| c.name == context).map(|c| c.state);
                    let status = match state {
                        Some(crate::BuildState::Passed) => CheckStatus::Passed,
                        Some(crate::BuildState::Running) => CheckStatus::Pending,
                        _ => CheckStatus::Failed,
                    };
                    checks.push(MergeCheck::new(CheckKind::Builds, format!("{context} passes"), status, true, Some(format!("Needs {context} to pass"))));
                }
            }
            _ => {}
        }
    }
    checks
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    /// check24/thv-infrastructure #192 as Bitbucket's page showed it: one build passed, 5 of 6
    /// checks, "2+ approvals" failing with one approval.
    pub(crate) fn pr_192() -> Value {
        let standard = |kind: &str, status: &str, requirement: Value, observed: Value| {
            json!({ "type": "standard_merge_check", "status": status, "required": true, "blocking": status == "FAILED",
                    "check": { "type": "standard_merge_check_definition", "kind": kind }, "requirement": requirement, "observed": observed })
        };
        json!({ "size": 9, "values": [
            { "type": "pullrequest_state_check", "status": "PASSED", "state": "OPEN", "blocking": false, "required": true },
            { "type": "current_user_permission_check", "status": "PASSED", "blocking": false, "required": true },
            { "type": "git_mergeability_check", "status": "PASSED", "reason": "clean", "blocking": false, "required": true },
            standard("minimum_approvals", "FAILED", json!({ "minimum_approvals": 2 }), json!({ "approval_count": 1 })),
            standard("maximum_commits_behind", "PASSED", json!({ "maximum_commits_behind": 49 }), json!({ "commits_behind": 3 })),
            standard("minimum_default_reviewer_approvals", "PASSED", json!({ "minimum_default_reviewer_approvals": 1 }), json!({ "approval_count": 1 })),
            standard("no_changes_requested", "PASSED", json!({}), json!({})),
            standard("resolved_comments", "PASSED", json!({}), json!({ "unresolved_count": 0 })),
            standard("resolved_tasks", "PASSED", json!({}), json!({ "unresolved_count": 0 })),
        ]})
    }

    #[test]
    fn reads_bitbucket_clouds_merge_checks_like_its_page() {
        let checks = MergeChecks::Known(parse_cloud(&pr_192()));
        let names: Vec<&str> = checks.listed().iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            ["2+ approvals", "Up to 49 commits behind the destination branch", "1+ approval from default reviewers", "No changes requested", "All comments resolved", "All tasks resolved"],
            "the preconditions pass, so they aren't listed"
        );
        assert_eq!(checks.tally(), (5, 6));
        let failing = checks.stopping(false);
        assert_eq!(failing.len(), 1);
        assert_eq!((failing[0].kind, failing[0].need()), (CheckKind::Approvals, "Needs 2 approvals (has 1)"));
        assert_eq!(checks.summary(false).as_deref(), Some("Needs 2 approvals (has 1)"));
    }

    #[test]
    fn a_failed_check_that_isnt_enforced_is_advice() {
        let mut page = pr_192();
        page["values"][3]["blocking"] = json!(false);
        page["values"][3]["required"] = json!(false);
        let checks = MergeChecks::Known(parse_cloud(&page));
        assert!(checks.stopping(false).is_empty(), "Bitbucket would merge it");
        assert_eq!(checks.stopping(true).len(), 1, "but it isn't ready: a check fails");
    }

    #[test]
    fn failing_preconditions_are_listed() {
        let page = json!({ "values": [
            { "type": "git_mergeability_check", "status": "FAILED", "reason": "conflicts", "blocking": true, "required": true },
            { "type": "current_user_permission_check", "status": "FAILED", "blocking": true, "required": true },
            { "type": "custom_pre_merge_check", "status": "FAILED", "blocking": true, "required": true, "check": { "name": "Jira issue is in review" }, "message": "FFMTF-2065 is still In Progress" },
            { "type": "standard_merge_check", "status": "PENDING", "blocking": true, "required": true, "check": { "kind": "minimum_successful_builds" }, "requirement": { "minimum_successful_builds": 2 }, "observed": { "successful_build_count": 1 } },
        ]});
        let checks = MergeChecks::Known(parse_cloud(&page));
        let needs: Vec<&str> = checks.listed().iter().map(|c| c.need()).collect();
        assert_eq!(needs, ["Has merge conflicts", "You may not merge into its target branch", "FFMTF-2065 is still In Progress", "Needs 2 passing builds (has 1)"]);
        assert_eq!(checks.tally(), (0, 4));
    }

    #[test]
    fn unknown_kinds_still_read() {
        let check = cloud_check(&json!({ "type": "standard_merge_check", "status": "UNKNOWN", "blocking": false, "check": { "kind": "require_signed_commits" }, "requirement": {}, "observed": {} }));
        assert_eq!((check.name.as_str(), check.status, check.stops(true)), ("Require signed commits", CheckStatus::Unknown, false));
    }

    #[test]
    fn data_center_names_what_fails() {
        let v = json!({ "canMerge": false, "conflicted": false, "outcome": "CLEAN", "vetoes": [
            { "summaryMessage": "Not all required reviewers have approved yet", "detailedMessage": "At least 2 approvals are required (1 given)." },
            { "summaryMessage": "Not all required builds are successful yet", "detailedMessage": "" },
        ]});
        let checks = parse_server(&v);
        assert_eq!(checks.iter().map(|c| (c.kind, c.need())).collect::<Vec<_>>(), [
            (CheckKind::Approvals, "At least 2 approvals are required (1 given)."),
            (CheckKind::Builds, "Not all required builds are successful yet"),
        ]);
        assert!(parse_server(&json!({ "canMerge": true, "conflicted": false, "vetoes": [] })).is_empty());
        assert_eq!(parse_server(&json!({ "canMerge": false, "conflicted": true, "vetoes": [] }))[0].need(), "Has merge conflicts");
    }

    #[test]
    fn github_says_what_blocks_from_the_branch_rules() {
        let mut pr = crate::tests::pr("https://github.com/o/r/pull/3", crate::PrState::Open, "");
        pr.reviewers = vec![crate::Reviewer { name: "kim".into(), review: crate::Review::Approved, avatar: None, commit: None }];
        let rules = json!([{ "type": "pull_request", "parameters": { "required_approving_review_count": 2 } }, { "type": "deletion" }]);
        let checks = parse_github(&json!({ "mergeable_state": "blocked" }), &rules, &pr);
        assert_eq!(checks.summary(false).as_deref(), Some("Needs 2 approvals (has 1)"));
        let classic = parse_github(&json!({ "mergeable_state": "blocked" }), &Value::Null, &pr);
        assert_eq!(classic.summary(false).as_deref(), Some("GitHub's branch protection blocks it: required reviews or checks"), "classic protection isn't readable: say so");
        assert_eq!(parse_github(&json!({ "mergeable_state": "clean" }), &Value::Null, &pr), MergeChecks::Known(vec![]));
        assert!(matches!(parse_github(&json!({ "mergeable_state": "unknown" }), &Value::Null, &pr), MergeChecks::Unknown(_)));
    }

    #[test]
    fn a_refused_merge_names_the_check() {
        let refused = MergeRefused { provider: Provider::BitbucketCloud, checks: MergeChecks::Known(parse_cloud(&pr_192())), said: "1 failed merge check".into() };
        assert_eq!(refused.to_string(), "Bitbucket's merge checks block it: needs 2 approvals (has 1)");
        let unread = MergeRefused { provider: Provider::BitbucketCloud, checks: MergeChecks::Unknown("403".into()), said: without_code("HTTP 400: 1 failed merge check: 2+ approvals") };
        assert_eq!(unread.to_string(), "Bitbucket refused it: 1 failed merge check: 2+ approvals", "never “HTTP 400”");
        // Unreadable checks: the refusal's own names stand in for them.
        let named = named_in("2 failed merge checks: 2+ approvals; All tasks resolved").unwrap();
        assert_eq!(named.stopping(false).iter().map(|c| (c.kind, c.need())).collect::<Vec<_>>(), [(CheckKind::Approvals, "2+ approvals"), (CheckKind::Tasks, "All tasks resolved")]);
        assert_eq!(named_in("1 failed merge check"), None, "no names, nothing to stand in");
    }
}
