//! Ticket keys and pull request references in Jira text ("Related: PAY-318", "web-shop#90", a
//! pasted Jira or Bitbucket link) as links that open inside Ultira; ⌘-click opens the browser.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use gpui_kit::*;
use ultira_forge::{PullRequest, RepoRef};

use crate::hub::Hub;

/// Where a click on a reference goes.
enum Open {
    Ticket(String),
    /// A PR's identity.
    Pr(String),
    Browser,
}

/// A clickable reference: what it opens in Ultira, its web page (for ⌘-click), its tooltip.
pub(crate) struct Target {
    open: Open,
    url: String,
    pub(crate) tip: String,
}

/// A reference as written, before it is known what it names.
enum Ref {
    Key(String),
    Pr { repo: String, number: u64 },
}

/// A PR Ultira has loaded.
struct KnownPr {
    id: String,
    repo: String,
    number: u64,
    url: String,
    tip: String,
}

/// What references in text are resolved against, gathered once per render.
pub(crate) struct Links {
    /// Jira's `…/browse/` prefix.
    browse: String,
    /// Project keys of the Jira site; other `ABC-1` (`UTF-8`, `SHA-256`) stay text.
    projects: HashSet<String>,
    /// Loaded tickets' summary and status, for tooltips.
    tickets: HashMap<String, (String, String)>,
    prs: Vec<KnownPr>,
    /// The local projects' repositories, for references to PRs not loaded.
    repos: Vec<RepoRef>,
    hub: WeakEntity<Hub>,
}

impl Hub {
    /// Asks Jira which projects it has, once connected.
    pub(crate) fn load_jira_projects(&mut self, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        self.background(cx, move || jira.project_keys(), |this, keys, cx| {
            this.jira_projects = keys;
            // Keys in PR descriptions count from now on.
            this.load_pr_tickets(cx);
        });
    }

    /// Tickets Ultira has loaded, newest answer last (so it wins when collected into a map).
    pub(crate) fn loaded_tickets(&self) -> impl Iterator<Item = &ultira_atlassian::IssueSummary> {
        self.linked.known().chain(&self.issues).chain(&self.assigned).chain(&self.context).chain(self.issue.iter().map(|i| &i.summary))
    }

    /// Project keys that make an `ABC-1` in text a ticket: the Jira site's, and those of tickets
    /// already loaded (before the site's list comes). Empty while nothing is known.
    pub(crate) fn jira_project_keys(&self) -> HashSet<String> {
        let loaded = self.loaded_tickets().filter_map(|i| Some(i.key.rsplit_once('-')?.0.to_string()));
        self.jira_projects.iter().cloned().chain(loaded).collect()
    }

    pub(crate) fn doc_links(&self, cx: &Context<Self>) -> Links {
        let browse = self.jira.as_ref().map(|j| j.issue_url("")).unwrap_or_default();
        let tickets: HashMap<String, (String, String)> = self.loaded_tickets().map(|i| (i.key.clone(), (i.summary.clone(), i.status.name.clone()))).collect();
        let projects = self.jira_project_keys();
        let prs = self
            .known_prs()
            .map(|pr| {
                let id = pr.identity();
                let here = self.pr_tab_of(&id).is_some();
                KnownPr { tip: pr_tip(pr, here), id, repo: pr.repo.rsplit('/').next().unwrap_or_default().to_lowercase(), number: pr.number, url: pr.url.clone() }
            })
            .collect();
        let repos = (0..self.projects.len()).filter_map(|i| self.project_repo(i)).collect();
        Links { browse, projects, tickets, prs, repos, hub: cx.entity().downgrade() }
    }
}

impl Links {
    /// Ticket keys and `repo#123` references in plain text that name something real.
    pub(crate) fn scan(&self, text: &str) -> Vec<(Range<usize>, Target)> {
        refs(text).into_iter().filter_map(|(range, r)| Some((range, self.resolve(r)?))).collect()
    }

    /// What a link to `url` opens: a ticket of this Jira site or a loaded PR inside Ultira, else
    /// the browser.
    pub(crate) fn url(&self, url: &str) -> Target {
        if let Some(key) = self.browsed_key(url) {
            return self.ticket(key);
        }
        let id = ultira_forge::pr_identity(url);
        match self.prs.iter().find(|p| p.id == id) {
            Some(pr) => self.pr(pr),
            None => Target { open: Open::Browser, url: url.to_string(), tip: url.to_string() },
        }
    }

    /// How a smart link to `url` reads: a ticket's key and title instead of its address.
    pub(crate) fn card_text(&self, url: &str) -> Option<String> {
        let key = self.browsed_key(url)?;
        Some(match self.tickets.get(key) {
            Some((summary, _)) => format!("{key} {summary}"),
            None => key.to_string(),
        })
    }

    pub(crate) fn hub(&self) -> WeakEntity<Hub> {
        self.hub.clone()
    }

    /// `PAY-318` from `https://acme.atlassian.net/browse/PAY-318?focusedCommentId=1`.
    fn browsed_key<'a>(&self, url: &'a str) -> Option<&'a str> {
        let rest = url.strip_prefix(self.browse.as_str()).filter(|_| !self.browse.is_empty())?;
        let key = rest.split(['?', '#', '/']).next()?;
        ultira_git::issue_key(key).is_some_and(|k| k == key).then_some(key)
    }

    fn resolve(&self, r: Ref) -> Option<Target> {
        match r {
            Ref::Key(key) => self.projects.contains(key.rsplit_once('-')?.0).then(|| self.ticket(&key)),
            Ref::Pr { repo, number } => {
                let repo = repo.to_lowercase();
                if let Some(pr) = self.prs.iter().find(|p| p.repo == repo && p.number == number) {
                    return Some(self.pr(pr));
                }
                let local = self.repos.iter().find(|r| r.name.to_lowercase() == repo)?;
                let url = local.pr_url(number);
                Some(Target { open: Open::Browser, tip: format!("{}#{number}\nOpens in {}", local.name, local.provider.label()), url })
            }
        }
    }

    fn ticket(&self, key: &str) -> Target {
        let about = self.tickets.get(key).map(|(summary, status)| format!(" · {summary} · {status}")).unwrap_or_default();
        Target { open: Open::Ticket(key.to_string()), url: format!("{}{key}", self.browse), tip: format!("{key}{about}\nClick to open it here · ⌘-click opens Jira") }
    }

    fn pr(&self, pr: &KnownPr) -> Target {
        Target { open: Open::Pr(pr.id.clone()), url: pr.url.clone(), tip: pr.tip.clone() }
    }
}

/// Opens `target`: inside Ultira, or in the browser for ⌘-click and anything Ultira can't show.
pub(crate) fn open(hub: &WeakEntity<Hub>, target: &Target, window: &mut Window, cx: &mut App) {
    let open = if window.modifiers().platform { &Open::Browser } else { &target.open };
    match open {
        Open::Browser => crate::sandbox::open_url(cx, &target.url),
        Open::Ticket(key) => {
            hub.update(cx, |hub, cx| hub.open_ticket(key.clone(), cx)).ok();
        }
        Open::Pr(id) => {
            hub.update(cx, |hub, cx| hub.open_pr(id, Some(window), cx)).ok();
        }
    }
}

fn pr_tip(pr: &PullRequest, here: bool) -> String {
    let repo = pr.repo.rsplit('/').next().unwrap_or_default();
    let state = crate::details::pr_state_label(pr.state);
    let action = if here { format!("Click to preview it here · ⌘-click opens {}", pr.provider.label()) } else { format!("Opens in {}", pr.provider.label()) };
    format!("{repo}#{} · {} · {state}\n{action}", pr.number, pr.title)
}

/// `ABC-123` keys and `repo#123` (or `owner/repo#123`) references, by byte range.
fn refs(text: &str) -> Vec<(Range<usize>, Ref)> {
    let b = text.as_bytes();
    let word = |i: usize| b.get(i).is_some_and(u8::is_ascii_alphanumeric);
    let digits_from = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut out: Vec<(Range<usize>, Ref)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if let Some(end) = ultira_git::key_at(text, i) {
            out.push((i..end, Ref::Key(text[i..end].to_string())));
            i = end;
            continue;
        }
        if b[i] == b'#' {
            let end = digits_from(i + 1);
            let mut start = i;
            while start > 0 && (b[start - 1].is_ascii_alphanumeric() || b"._-/".contains(&b[start - 1])) {
                start -= 1;
            }
            let repo = text[start..i].rsplit('/').next().unwrap_or_default();
            if end > i + 1 && !word(end) && repo.bytes().any(|c| c.is_ascii_alphabetic()) && !text[start..i].starts_with('/') {
                let number = text[i + 1..end].parse().unwrap_or_default();
                out.retain(|(r, _)| r.end <= start);
                out.push((start..end, Ref::Pr { repo: repo.to_string(), number }));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Ref, refs};

    /// Each reference as written, with what it names (`PAY-1` or `repo#1`).
    fn found(text: &str) -> Vec<(String, String)> {
        let name = |r: Ref| match r {
            Ref::Key(key) => key,
            Ref::Pr { repo, number } => format!("{repo}#{number}"),
        };
        refs(text).into_iter().map(|(range, r)| (text[range].to_string(), name(r))).collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn finds_ticket_keys() {
        assert_eq!(found("Related: PAY-318."), pairs(&[("PAY-318", "PAY-318")]));
        assert_eq!(found("PAY-305 and MY_PROJ-2"), pairs(&[("PAY-305", "PAY-305"), ("MY_PROJ-2", "MY_PROJ-2")]));
        assert!(found("xPAY-1 PAY-1a pay-1 P-1 PAY- PAY-x").is_empty());
    }

    #[test]
    fn finds_pr_references() {
        assert_eq!(found("Fix is in web-shop#90, see"), pairs(&[("web-shop#90", "web-shop#90")]));
        assert_eq!(found("(acme/payments-api#217)"), pairs(&[("acme/payments-api#217", "payments-api#217")]));
        assert!(found("issue #12, C# 4, a#b, web#12a").is_empty(), "a bare number or no number isn't one");
    }

    #[test]
    fn keys_inside_a_reference_give_way() {
        assert_eq!(found("OPS-91#2"), pairs(&[("OPS-91#2", "OPS-91#2")]));
    }
}
