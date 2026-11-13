//! Reviewing from Ultira: approve or take it back, request changes, comment and reply, decline,
//! mark a draft ready, open its build. Each is a Hub method that keys, the preview, the row menu
//! and the palette share. Its effect shows at once; when the provider refuses, it is undone and
//! the refusal said plainly, and that PR (only it) is fetched again either way.

use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Enter, InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_forge::{BuildState, Comment, Forges, Found, PrState, Provider, PullRequest, ReasonNotPosted, Review, Reviewer, Standing};

use crate::confirm::Confirm;
use crate::hub::{Hub, View};
use crate::shortcuts::Dismiss;
use crate::theme::{self, BORDER, RED, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::tickets::ago;
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

/// One thing done to a PR from Ultira.
#[derive(Clone)]
pub(crate) enum Act {
    Approve,
    /// Takes back your verdict: what it was.
    Withdraw(Review),
    RequestChanges(String),
    Comment(String),
    Reply(Comment, String),
    Decline,
    Ready,
}

impl Act {
    fn run(&self, forges: &Forges, pr: &PullRequest) -> anyhow::Result<()> {
        match self {
            Act::Approve => forges.approve(pr),
            Act::Withdraw(was) => forges.withdraw(pr, *was),
            Act::RequestChanges(why) => forges.request_changes(pr, why),
            Act::Comment(text) => forges.comment(pr, text),
            Act::Reply(to, text) => forges.reply(pr, to, text),
            Act::Decline => forges.decline(pr),
            Act::Ready => forges.mark_ready(pr),
        }
    }

    /// What runs, under the preview's buttons.
    fn busy(&self, provider: Provider) -> &'static str {
        match self {
            Act::Approve => "Approving…",
            Act::Withdraw(Review::Approved) => "Taking back your approval…",
            Act::Withdraw(_) => "Withdrawing your change request…",
            Act::RequestChanges(_) => "Requesting changes…",
            Act::Comment(_) => "Posting your comment…",
            Act::Reply(..) => "Posting your reply…",
            Act::Decline if provider == Provider::GitHub => "Closing…",
            Act::Decline => "Declining…",
            Act::Ready => "Marking it ready for review…",
        }
    }

    fn done(&self, pr: &PullRequest) -> String {
        let label = format!("#{} {}", pr.number, pr.title);
        match self {
            Act::Approve => format!("Approved {label}"),
            Act::Withdraw(Review::Approved) => format!("Took back your approval of {label}"),
            Act::Withdraw(_) => format!("Withdrew your change request on {label}"),
            Act::RequestChanges(_) => format!("Requested changes on {label}"),
            Act::Comment(_) => format!("Commented on {label}"),
            Act::Reply(to, _) => format!("Replied to {} on {label}", to.author),
            Act::Decline => format!("{} {label}", if pr.provider == Provider::GitHub { "Closed" } else { "Declined" }),
            Act::Ready => format!("{label} is ready for review: its reviewers are asked now"),
        }
    }

    fn failed(&self, pr: &PullRequest) -> String {
        let n = pr.number;
        match self {
            Act::Approve => format!("Couldn't approve #{n}"),
            Act::Withdraw(Review::Approved) => format!("Couldn't take back your approval of #{n}"),
            Act::Withdraw(_) => format!("Couldn't withdraw your change request on #{n}"),
            Act::RequestChanges(_) => format!("Couldn't request changes on #{n}"),
            Act::Comment(_) => format!("Couldn't comment on #{n}"),
            Act::Reply(..) => format!("Couldn't post your reply on #{n}"),
            Act::Decline => format!("Couldn't {} #{n}", decline_label(pr.provider).to_lowercase()),
            Act::Ready => format!("Couldn't mark #{n} ready for review"),
        }
    }

    /// It changes your verdict or the PR's state, not only what is said on it.
    fn exclusive(&self) -> bool {
        !matches!(self, Act::Comment(_) | Act::Reply(..))
    }

    /// The text it posts, and how the composer would post it again.
    fn text(&self) -> Option<(&str, Compose)> {
        match self {
            Act::RequestChanges(text) => Some((text, Compose::RequestChanges)),
            Act::Comment(text) => Some((text, Compose::Comment)),
            Act::Reply(to, text) => Some((text, Compose::Reply(to.clone()))),
            _ => None,
        }
    }
}

/// "Decline", or GitHub's "Close".
pub(crate) fn decline_label(provider: Provider) -> &'static str {
    if provider == Provider::GitHub { "Close" } else { "Decline" }
}

/// What the composer posts.
#[derive(Clone)]
pub(crate) enum Compose {
    Comment,
    /// The text is the reason, so there must be one.
    RequestChanges,
    Reply(Comment),
}

impl Compose {
    fn noun(&self) -> &'static str {
        match self {
            Compose::Comment => "comment",
            Compose::RequestChanges => "change request",
            Compose::Reply(_) => "reply",
        }
    }
}

/// The text box docked under the preview of its PR.
pub(crate) struct Composer {
    pr: PullRequest,
    kind: Compose,
    /// What it starts with: the text of a send that failed, or of a cancel taken back.
    draft: String,
    /// Made on the first render after it opens: a text field needs the window.
    text: Option<Entity<TextareaState>>,
    /// Clears `error` as you type.
    _changes: Option<Subscription>,
    /// Its text field took focus once; after that, focus is yours to move.
    focused: bool,
    error: Option<SharedString>,
}

impl Composer {
    fn typed(&self, cx: &App) -> String {
        self.text.as_ref().map_or_else(|| self.draft.clone(), |text| text.read(cx).value().to_string())
    }
}

/// An action on its way to the provider.
struct Running {
    ticket: u64,
    /// The PR's identity.
    pr: String,
    /// "Approving…", under the preview's buttons.
    what: &'static str,
    /// See [`Act::exclusive`]: another such action on the PR waits until this one is done.
    exclusive: bool,
}

/// Reviewing under way: the composer, what runs and your comments on their way.
#[derive(Default)]
pub(crate) struct ReviewState {
    pub(crate) composer: Option<Composer>,
    busy: Vec<Running>,
    /// Your comments on their way, as (ticket, PR identity, comment): listed first until posted.
    outbox: Vec<(u64, String, Comment)>,
    tickets: u64,
    /// The composer's text field had focus at the last render.
    had_focus: bool,
    /// What you wrote in a composer that closed unsent, by PR identity: the next composer on
    /// the PR starts with it, however long after.
    drafts: HashMap<String, String>,
}

impl Hub {
    /// Does `act` to the PR: shows its effect at once, asks the provider, says how it went
    /// (undoing the effect when the provider refused) and fetches the PR again.
    pub(crate) fn act_on_pr(&mut self, pr: &PullRequest, act: Act, cx: &mut Context<Self>) {
        let id = pr.identity();
        // Two at once could reach the provider in either order.
        if act.exclusive() && let Some(running) = self.review.busy.iter().find(|r| r.pr == id && r.exclusive).map(|r| r.what) {
            let busy = format!("#{} is busy: {running}", pr.number);
            match act.text() {
                // What you wrote waits in the composer.
                Some((text, kind)) => self.write_again(pr, kind, text.to_string(), busy, cx),
                None => self.toast_about(pr.repo.clone(), ToastKind::Info, busy, None),
            }
            cx.notify();
            return;
        }
        let me = self.me_names();
        let (was_review, was_state) = (pr.my_review(&me).cloned(), pr.state);
        match &act {
            Act::Approve => self.show_my_review(&id, self.my_entry(pr, Review::Approved)),
            Act::Withdraw(_) => self.show_my_review(&id, self.my_entry(pr, Review::Pending)),
            Act::RequestChanges(_) => self.show_my_review(&id, self.my_entry(pr, Review::ChangesRequested)),
            Act::Decline => self.show_state(&id, PrState::Declined),
            Act::Ready => self.show_state(&id, PrState::Open),
            Act::Comment(_) | Act::Reply(..) => {}
        }
        self.review.tickets += 1;
        let ticket = self.review.tickets;
        self.review.busy.push(Running { ticket, pr: id.clone(), what: act.busy(pr.provider), exclusive: act.exclusive() });
        if let Some((text, _)) = act.text() {
            let author = me.first().cloned().unwrap_or_else(|| "You".into());
            let comment = Comment { author, text: text.to_string(), created: chrono::Utc::now().to_rfc3339(), thread: None, file: None, verdict: None };
            self.review.outbox.push((ticket, id.clone(), comment));
        }
        let (forges, target, pr) = (self.forges.clone(), pr.clone(), pr.clone());
        let run = act.clone();
        let work = move || run.run(&forges, &target).map_err(|err| refusal(err, target.provider));
        self.background(cx, work, move |this, result, cx| {
            this.review.busy.retain(|r| r.ticket != ticket);
            let sent = this.review.outbox.iter().position(|(t, ..)| *t == ticket).map(|i| this.review.outbox.remove(i).2);
            match result {
                Ok(()) => {
                    this.toast_about(pr.repo.clone(), ToastKind::Done, act.done(&pr), None);
                    match &act {
                        Act::Approve => this.reviewed.gave(&pr, Review::Approved, chrono::Utc::now()),
                        Act::RequestChanges(_) => this.reviewed.gave(&pr, Review::ChangesRequested, chrono::Utc::now()),
                        Act::Withdraw(_) => this.reviewed.gave(&pr, Review::Pending, chrono::Utc::now()),
                        _ => {}
                    }
                    if matches!(act, Act::Decline) {
                        this.closed_here.insert(pr.identity());
                    }
                    if let Some(comment) = sent {
                        this.posted(&pr, comment);
                    }
                }
                // The request stands; only its reason has to go again, as a comment.
                Err((why, true)) => {
                    this.reviewed.gave(&pr, Review::ChangesRequested, chrono::Utc::now());
                    let text = act.text().map(|(text, _)| text.to_string()).unwrap_or_default();
                    this.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Requested changes on #{}, but the reason didn't post: {why}", pr.number), None);
                    this.write_again(&pr, Compose::Comment, text, format!("The reason didn't post: {why}. Send it as a comment."), cx);
                }
                Err((why, false)) => {
                    match &act {
                        Act::Approve | Act::Withdraw(_) | Act::RequestChanges(_) => this.show_my_review(&pr.identity(), was_review),
                        Act::Decline | Act::Ready => this.show_state(&pr.identity(), was_state),
                        Act::Comment(_) | Act::Reply(..) => {}
                    }
                    let failed = format!("{}: {why}", act.failed(&pr));
                    match act.text() {
                        Some((text, kind)) => {
                            this.toast_about(pr.repo.clone(), ToastKind::Failed, failed, None);
                            this.write_again(&pr, kind, text.to_string(), why, cx);
                        }
                        // A rate limit or an outage passes: one click asks again, with the PR as it is then.
                        None => {
                            let (id, again, shown) = (pr.identity(), act.clone(), pr.clone());
                            let retry = ToastAction::new("Retry", move |this, cx| {
                                let target = this.pr_by_id(&id).cloned().unwrap_or_else(|| shown.clone());
                                this.act_on_pr(&target, again.clone(), cx);
                            });
                            this.toast_about(pr.repo.clone(), ToastKind::Failed, failed, Some(retry));
                        }
                    }
                }
            }
            this.refetch_pr(&pr, cx);
            this.pr_page_changed(&pr.identity(), cx);
        });
    }

    /// The PR as the provider has it now, in place of what Ultira showed meanwhile, and its
    /// comments: one PR, not every list, which would cost a call per PR against the provider's
    /// rate limit.
    fn refetch_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        let (forges, id) = (self.forges.clone(), pr.identity());
        let mut found = Found { pull_requests: vec![PullRequest { details: false, ..pr.clone() }], ..Found::default() };
        self.background(
            cx,
            move || {
                forges.enrich(&mut found);
                found.pull_requests.pop().filter(|pr| pr.details)
            },
            move |this, fresh, cx| {
                // Another action on it shows its own effect until its own fetch.
                if let Some(fresh) = fresh.filter(|_| !this.acting_on(&id)) {
                    this.edit_pr(&id, |pr| *pr = fresh.clone());
                }
                this.refresh_pr(&id, cx);
                cx.notify();
            },
        );
    }

    /// An action on the PR is on its way: what Ultira shows of its verdicts and state is the
    /// action's effect, not the provider's word.
    pub(crate) fn acting_on(&self, id: &str) -> bool {
        self.review.busy.iter().any(|r| r.pr == id)
    }

    /// A comment of yours the provider took: listed until the next fetch has it, counted, and
    /// not announced as new. Every provider counts it, GitHub a review's text too.
    fn posted(&mut self, pr: &PullRequest, comment: Comment) {
        let id = pr.identity();
        if let Some(comments) = self.pr_comments.get_mut(&id) {
            comments.add_posted(comment);
        }
        self.edit_pr(&id, |pr| pr.comments = pr.comments.map(|n| n + 1));
        if let Some(seen) = self.watch.as_mut().and_then(|w| w.prs.get_mut(&id)) {
            seen.comments = seen.comments.map(|n| n + 1);
        }
    }

    /// Opens the composer again with a text that didn't post, unless you are writing something
    /// else meanwhile (or are about to, on another PR): then the toast brings it back.
    fn write_again(&mut self, pr: &PullRequest, kind: Compose, text: String, why: String, cx: &mut Context<Self>) {
        if self.review.composer.as_ref().is_some_and(|open| open.pr.identity() != pr.identity() || !open.typed(cx).trim().is_empty()) {
            let kept = format!("Your {} on #{} is kept", kind.noun(), pr.number);
            // Its draft too, unless you are writing on that PR: the toast's alone then.
            if self.review.composer.as_ref().is_some_and(|open| open.pr.identity() != pr.identity()) {
                self.review.drafts.insert(pr.identity(), text.clone());
            }
            let (repo, pr) = (pr.repo.clone(), pr.clone());
            let again = ToastAction::new("Write again", move |this, cx| this.compose(&pr, kind.clone(), text.clone(), cx));
            self.toast_about(repo, ToastKind::Info, kept, Some(again));
            return;
        }
        self.open_composer(pr, kind, text, cx);
        if let Some(open) = self.review.composer.as_mut() {
            open.error = Some(why.into());
        }
    }

    /// Your entry among the PR's reviewers with `review`, on the commit it shows now.
    fn my_entry(&self, pr: &PullRequest, review: Review) -> Option<Reviewer> {
        let me = self.me_names();
        let now = pr.my_review(&me);
        let name = now.map(|r| r.name.clone()).or_else(|| me.first().cloned())?;
        Some(Reviewer { name, review, avatar: now.and_then(|r| r.avatar.clone()), commit: pr.head.clone() })
    }

    /// Puts `mine` as your entry among the PR's reviewers (`None`: you aren't one) until the
    /// provider's own answer replaces it.
    fn show_my_review(&mut self, id: &str, mine: Option<Reviewer>) {
        let me = self.me_names();
        self.edit_pr(id, |pr| {
            let at = pr.reviewers.iter().position(|r| me.iter().any(|m| m.eq_ignore_ascii_case(&r.name)));
            match (at, mine.clone()) {
                (Some(i), Some(entry)) => pr.reviewers[i] = entry,
                (Some(i), None) => {
                    pr.reviewers.remove(i);
                }
                (None, Some(entry)) => pr.reviewers.push(entry),
                (None, None) => {}
            }
        });
    }

    fn show_state(&mut self, id: &str, state: PrState) {
        self.edit_pr(id, |pr| pr.state = state);
    }

    /// Changes every copy of the PR Ultira holds: the overview lists and the tickets' lookups.
    fn edit_pr(&mut self, id: &str, change: impl Fn(&mut PullRequest)) {
        for found in [&mut self.mine, &mut self.reviewing].into_iter().chain(self.ticket_prs.values_mut()) {
            found.pull_requests.iter_mut().filter(|pr| pr.identity() == id).for_each(&change);
        }
    }

    fn my_verdict(&self, pr: &PullRequest) -> Option<Review> {
        pr.my_review(&self.me_names()).map(|r| r.review)
    }

    /// You opened it: its author is you, or it is among your PRs (Bitbucket Data Center may name
    /// you differently from Jira).
    pub(crate) fn is_mine(&self, pr: &PullRequest) -> bool {
        self.me_names().iter().any(|m| m.eq_ignore_ascii_case(&pr.author)) || self.mine.pull_requests.iter().any(|p| p.identity() == pr.identity())
    }

    /// Your verdict on the PR that can be taken back, or why there is none.
    pub(crate) fn can_unapprove(&self, pr: &PullRequest) -> Result<Review, &'static str> {
        match self.my_verdict(pr) {
            _ if !pr.state.is_open() => Err("it isn't open"),
            Some(verdict @ (Review::Approved | Review::ChangesRequested)) => Ok(verdict),
            _ => Err("you haven't approved it or requested changes"),
        }
    }

    pub(crate) fn can_request_changes(&self, pr: &PullRequest) -> Result<(), &'static str> {
        if !pr.state.is_open() {
            Err("it isn't open")
        } else if self.is_mine(pr) {
            Err("it's your own")
        } else if self.my_verdict(pr) == Some(Review::ChangesRequested) {
            Err("you requested changes already: comment instead")
        } else {
            Ok(())
        }
    }

    /// Takes back your approval or your change request, whichever stands.
    pub(crate) fn unapprove_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        match self.can_unapprove(pr) {
            Ok(was) => self.act_on_pr(pr, Act::Withdraw(was), cx),
            Err(why) => self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Nothing to take back on #{}: {why}", pr.number), None),
        }
        cx.notify();
    }

    /// Opens the composer to request changes: they go with a reason.
    pub(crate) fn request_changes_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        match self.can_request_changes(pr) {
            Ok(()) => self.compose(pr, Compose::RequestChanges, String::new(), cx),
            Err(why) => self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Can't request changes on #{}: {why}", pr.number), None),
        }
        cx.notify();
    }

    pub(crate) fn comment_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        self.compose(pr, Compose::Comment, String::new(), cx);
    }

    pub(crate) fn reply_to(&mut self, pr: &PullRequest, comment: Comment, cx: &mut Context<Self>) {
        self.compose(pr, Compose::Reply(comment), String::new(), cx);
    }

    /// Declining can't always be undone: it asks first, saying what happens to the branch and
    /// whether the provider can reopen it.
    pub(crate) fn decline_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        let verb = decline_label(pr.provider);
        if !pr.state.is_open() {
            self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Can't {} #{}: it isn't open", verb.to_lowercase(), pr.number), None);
            cx.notify();
            return;
        }
        let branches = match (&pr.source_branch, &pr.target_branch) {
            (Some(s), Some(t)) => format!("{s} → {t} (the branch stays)"),
            _ => "the branch stays".into(),
        };
        let author = if self.is_mine(pr) { "you".to_string() } else { format!("{}: they're told it was {}", pr.author, if verb == "Close" { "closed" } else { "declined" }) };
        let target = pr.clone();
        let ask = Confirm::new(format!("decline {}", pr.url), IconName::GitPullRequestClosed, RED, format!("{verb} #{}?", pr.number), format!("{} · {}", pr.title, pr.repo), format!("{verb} #{}", pr.number))
            .fact("Branches", branches)
            .fact("Author", author);
        let ask = match pr.provider {
            Provider::BitbucketCloud => ask.warning("Bitbucket can't reopen a declined pull request: the branch would need a new one."),
            Provider::BitbucketServer => ask.note("It can be reopened on Bitbucket."),
            Provider::GitHub => ask.note("It can be reopened on GitHub."),
        };
        let ask = ask.run(move |this, cx| this.act_on_pr(&target, Act::Decline, cx));
        self.ask(ask, cx);
    }

    /// Only its author takes a draft out of draft: one key mustn't publish someone else's.
    pub(crate) fn can_mark_ready(&self, pr: &PullRequest) -> Result<(), &'static str> {
        if pr.state != PrState::Draft {
            Err("it isn't a draft")
        } else if !self.is_mine(pr) {
            Err("it isn't yours: its author marks it ready")
        } else {
            Ok(())
        }
    }

    /// Takes your draft out of draft, so its reviewers are asked.
    pub(crate) fn ready_pr(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        match self.can_mark_ready(pr) {
            Ok(()) => self.act_on_pr(pr, Act::Ready, cx),
            Err(why) => self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("Can't mark #{} ready for review: {why}", pr.number), None),
        }
        cx.notify();
    }

    /// Opens the build to look at, or to re-run it there: none of the providers re-runs one for
    /// a token Ultira holds.
    pub(crate) fn open_build(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        match pr.build_link() {
            Some(url) => crate::sandbox::open_url(cx, url),
            None => {
                let why = match (pr.checks.is_empty(), pr.details) {
                    (true, true) => "no builds reported",
                    (true, false) => "its builds aren't loaded yet",
                    (false, _) => "its builds have no links",
                };
                self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("No build to open for #{}: {why}", pr.number), None);
            }
        }
        cx.notify();
    }

    /// The composer for `kind`, starting with `draft`, under the PR's preview, which opens on the
    /// PR page if needed (a composer brought back from a toast shows too).
    fn compose(&mut self, pr: &PullRequest, kind: Compose, draft: String, cx: &mut Context<Self>) {
        let id = pr.identity();
        // Its page shows the composer too.
        if !self.pr_page_shows(&id) && (self.view != View::PullRequests || self.pr_preview.as_ref() != Some(&id)) {
            if self.pr_tab_of(&id).is_none() {
                self.toast_about(pr.repo.clone(), ToastKind::Failed, format!("#{} isn't in your lists: write on {}", pr.number, pr.provider.label()), None);
                cx.notify();
                return;
            }
            self.open_pr(&id, None, cx);
        }
        self.open_composer(pr, kind, draft, cx);
    }

    /// Opens the composer on the PR for `kind`, starting with `draft`, else with what you left
    /// in the PR's last one. One already open on the PR keeps what you typed there; any other is
    /// put away.
    pub(crate) fn open_composer(&mut self, pr: &PullRequest, kind: Compose, draft: String, cx: &mut Context<Self>) {
        match self.review.composer.as_mut() {
            Some(open) if open.pr.identity() == pr.identity() && draft.is_empty() && !open.typed(cx).trim().is_empty() => {
                open.kind = kind;
                open.focused = false;
                open.error = None;
            }
            _ => {
                self.put_away_composer(cx);
                let kept = self.review.drafts.remove(&pr.identity()).unwrap_or_default();
                let draft = if draft.is_empty() { kept } else { draft };
                self.review.composer = Some(Composer { pr: pr.clone(), kind, draft, text: None, _changes: None, focused: false, error: None });
            }
        }
        cx.notify();
    }

    /// Closes the composer. A text it held is kept as the PR's draft, not only for as long as a
    /// toast shows: the next composer there starts with it.
    fn put_away_composer(&mut self, cx: &App) {
        let Some(open) = self.review.composer.take() else { return };
        let text = open.typed(cx);
        if text.trim().is_empty() {
            return;
        }
        let (pr, kind) = (open.pr, open.kind);
        self.review.drafts.insert(pr.identity(), text);
        let (what, repo) = (format!("Kept your {} on #{} for when you write there again", kind.noun(), pr.number), pr.repo.clone());
        self.toast_about(repo, ToastKind::Info, what, Some(ToastAction::new("Reopen", move |this, cx| this.compose(&pr, kind.clone(), String::new(), cx))));
    }

    pub(crate) fn cancel_composer(&mut self, cx: &mut Context<Self>) {
        self.put_away_composer(cx);
        cx.notify();
    }

    /// Posts what the composer holds, as what it was opened for or as `instead` (its other
    /// button).
    fn send_composer(&mut self, instead: Option<Compose>, cx: &mut Context<Self>) {
        let Some(open) = self.review.composer.as_mut() else { return };
        let text = open.typed(cx).trim().to_string();
        let kind = instead.unwrap_or_else(|| open.kind.clone());
        if text.is_empty() {
            let why = match kind {
                Compose::RequestChanges => "Say what needs to change: the author gets it with your request.",
                _ => "Write something first.",
            };
            open.error = Some(why.into());
            cx.notify();
            return;
        }
        let Some(open) = self.review.composer.take() else { return };
        let pr = self.pr_by_id(&open.pr.identity()).cloned().unwrap_or(open.pr);
        let act = match kind {
            Compose::Comment => Act::Comment(text),
            Compose::RequestChanges => Act::RequestChanges(text),
            Compose::Reply(to) => Act::Reply(to, text),
        };
        self.act_on_pr(&pr, act, cx);
    }

    /// The composer is open under the PR the page previews (one on another PR waits).
    pub(crate) fn composer_shown(&self) -> bool {
        self.review.composer.as_ref().is_some_and(|open| match &self.pr_page.open {
            Some(page) => page.id == open.pr.identity(),
            None => self.view == View::PullRequests && self.pr_preview.as_ref() == Some(&open.pr.identity()),
        })
    }

    /// On every render: makes a composer's text field once it shows (a text field needs the
    /// window) and gives it focus once; focus left in one that went away returns to the page, so
    /// its keys work again.
    pub(crate) fn settle_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (shown, overlay) = (self.composer_shown(), self.overlay_open());
        let Some(open) = self.review.composer.as_mut().filter(|_| shown) else {
            if std::mem::take(&mut self.review.had_focus) {
                window.focus(&self.focus, cx);
            }
            return;
        };
        let placeholder = match &open.kind {
            Compose::Comment => "Write a comment".to_string(),
            Compose::RequestChanges => "What needs to change?".to_string(),
            Compose::Reply(to) => format!("Reply to {}", to.author),
        };
        let text = match &open.text {
            Some(text) => text.clone(),
            None => {
                let draft = open.draft.clone();
                let text = cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder(placeholder).default_value(draft));
                open._changes = Some(cx.subscribe(&text, |this, _, event: &InputEvent, cx| {
                    if let (InputEvent::Change, Some(open)) = (event, this.review.composer.as_mut())
                        && open.error.take().is_some()
                    {
                        cx.notify();
                    }
                }));
                open.text.insert(text).clone()
            }
        };
        // Not behind an overlay, which has the keyboard: once it closes.
        if !overlay && !std::mem::replace(&mut open.focused, true) {
            text.update(cx, |text, cx| text.focus(window, cx));
        }
        self.review.had_focus = text.read(cx).focus_handle(cx).is_focused(window);
    }

    /// The preview's review buttons for your role: a reviewer approves or requests changes, an
    /// author merges, takes the draft out of draft or opens the failing build. What runs shows
    /// below them.
    pub(crate) fn render_review_actions(&self, pr: &PullRequest, cx: &mut Context<Self>) -> Div {
        let buttons = self.review_buttons(pr, cx);
        let running = self.review_running(pr);
        v_flex().when(!buttons.is_empty(), |el| el.child(h_flex().px_5().pt_3().gap_2().flex_wrap().children(buttons))).children(running.map(|el| el.px_5().pt_2()))
    }

    /// What runs on the PR ("Approving…"), with a spinner.
    pub(crate) fn review_running(&self, pr: &PullRequest) -> Option<Div> {
        let running: Vec<&str> = self.review.busy.iter().filter(|r| r.pr == pr.identity()).map(|r| r.what).collect();
        (!running.is_empty()).then(|| {
            h_flex()
                .gap_2()
                .text_size(px(13.))
                .text_color(c(TEXT_MUTED))
                .child(gpui_kit::component::spinner::Spinner::new().icon(Icon::new(IconName::LoaderCircle)).xsmall())
                .child(running.join(" · "))
        })
    }

    /// The review buttons for your role (see [`Hub::render_review_actions`]).
    pub(crate) fn review_buttons(&self, pr: &PullRequest, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let target = pr.clone();
        let act = |button: Stateful<Div>, run: fn(&mut Hub, &PullRequest, &mut Context<Hub>), cx: &mut Context<Hub>| {
            let pr = target.clone();
            button.on_click(cx.listener(move |this, _, _, cx| run(this, &pr, cx)))
        };
        let mut buttons = Vec::new();
        if self.is_mine(pr) {
            if pr.standing() == Standing::Ready {
                buttons.push(act(ui::accent_button("preview-merge", Some(IconName::GitMerge), "Merge"), Hub::merge_pr, cx).tooltip_key("Merge it (asks first)", "M"));
            }
            if pr.state == PrState::Draft {
                let button = ui::accent_button("preview-ready", Some(IconName::GitPullRequestArrow), "Ready for review");
                buttons.push(act(button, Hub::ready_pr, cx).tooltip_key("Take it out of draft, so its reviewers are asked", "E"));
            }
            if pr.build.is_some_and(|b| b.state == BuildState::Failed) && pr.build_link().is_some() {
                let button = ui::outline_button("preview-build", Some(IconName::ExternalLink), "Failing build");
                buttons.push(act(button, Hub::open_build, cx).tooltip_key("Open the failing build to re-run it there", "B"));
            }
        } else if pr.state.is_open() {
            let verdict = self.my_verdict(pr);
            buttons.push(if verdict == Some(Review::Approved) {
                act(ui::outline_button("preview-unapprove", Some(IconName::Undo2), "Unapprove"), Hub::unapprove_pr, cx).tooltip_key(take_back_tip(pr.provider, "approval"), "U")
            } else {
                act(ui::outline_button("preview-approve", Some(IconName::CircleCheck), "Approve"), Hub::approve_pr, cx).tooltip_key("Approve as you", "A")
            });
            buttons.push(if verdict == Some(Review::ChangesRequested) {
                act(ui::outline_button("preview-withdraw", Some(IconName::Undo2), "Withdraw request"), Hub::unapprove_pr, cx).tooltip_key(take_back_tip(pr.provider, "change request"), "U")
            } else {
                act(ui::outline_button("preview-changes", Some(IconName::MessageSquareWarning), "Request changes"), Hub::request_changes_pr, cx).tooltip_key("Request changes, saying what", "R")
            });
        }
        buttons
    }

    /// Comment, at the head of the comments it adds to.
    pub(crate) fn render_comment_button(&self, pr: &PullRequest, cx: &mut Context<Self>) -> Stateful<Div> {
        let pr = pr.clone();
        h_flex()
            .id("preview-comment")
            .h(px(26.))
            .px_2()
            .gap_1()
            .rounded(px(6.))
            .text_size(px(13.))
            .text_color(c(TEXT_MUTED))
            .cursor_pointer()
            .hover(|el| el.bg(c(theme::HOVER)).text_color(c(TEXT)))
            .child(Icon::new(IconName::MessageSquarePlus).xsmall())
            .child("Comment")
            .tooltip_key("Write a comment", "W")
            .on_click(cx.listener(move |this, _, _, cx| this.comment_pr(&pr, cx)))
    }

    /// One comment in the preview, with Reply.
    pub(crate) fn render_comment(&self, pr: &PullRequest, i: usize, comment: &Comment, cx: &mut Context<Self>) -> AnyElement {
        let quotes = comment.thread.is_none() && pr.provider == Provider::GitHub;
        let (target, answered) = (pr.clone(), comment.clone());
        let reply = h_flex()
            .id(("reply", i))
            .gap_1()
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(c(TEXT_FAINT))
            .cursor_pointer()
            .hover(|el| el.text_color(c(TEXT)))
            .child(Icon::new(IconName::Reply).xsmall())
            .child("Reply")
            .tooltip_text(if quotes { "Reply, quoting it: GitHub doesn't thread these comments" } else { "Reply in its thread" })
            .on_click(cx.listener(move |this, _, _, cx| this.reply_to(&target, answered.clone(), cx)));
        comment_card(&comment.author, ago(&comment.created).into(), comment.file.as_deref(), &comment.shown(), Some(reply.into_any_element())).into_any_element()
    }

    /// Your comments on their way to the PR, listed before the others.
    pub(crate) fn render_sending(&self, pr: &PullRequest) -> Vec<AnyElement> {
        let id = pr.identity();
        self.review
            .outbox
            .iter()
            .filter(|(_, on, _)| *on == id)
            .map(|(.., comment)| comment_card(&comment.author, "Sending…".into(), None, &comment.shown(), None).opacity(0.6).into_any_element())
            .collect()
    }

    /// The composer, docked under the preview of its PR so it stays in view however far the
    /// preview is scrolled.
    pub(crate) fn render_composer(&self, pr: &PullRequest, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.review.composer.as_ref().filter(|open| open.pr.identity() == pr.identity())?;
        let text = open.text.as_ref()?;
        let (icon, title, button) = match &open.kind {
            Compose::Comment => (IconName::MessageSquarePlus, format!("Comment on #{}", pr.number), "Comment"),
            Compose::RequestChanges => (IconName::MessageSquareWarning, format!("Request changes on #{}", pr.number), "Request changes"),
            Compose::Reply(to) => (IconName::Reply, format!("Reply to {}", to.author), "Reply"),
        };
        let other = match &open.kind {
            Compose::Comment if self.can_request_changes(pr).is_ok() => Some((Compose::RequestChanges, "Request changes")),
            Compose::RequestChanges => Some((Compose::Comment, "Just comment")),
            _ => None,
        };
        let note = match &open.kind {
            Compose::RequestChanges => Some("The author gets this with your request for changes."),
            Compose::Reply(to) if to.thread.is_none() && pr.provider == Provider::GitHub => Some("GitHub doesn't thread these comments: your reply quotes theirs."),
            _ => None,
        };
        let quote = match &open.kind {
            Compose::Reply(to) => Some(to.text.clone()),
            _ => None,
        };
        let on_accent = theme::on_accent();
        Some(
            ui::card()
                .id("pr-composer")
                .w(px(380.))
                .flex_shrink_0()
                .p_4()
                .gap_3()
                .capture_action(cx.listener(|this, enter: &Enter, _, cx| {
                    if enter.secondary {
                        this.send_composer(None, cx);
                        cx.stop_propagation();
                    }
                }))
                .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.cancel_composer(cx)))
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(icon).small().text_color(c(TEXT_MUTED)))
                        .child(ui::truncated(title).flex_1().text_size(px(15.)).font_semibold())
                        .child(ui::ghost_icon("composer-cancel", IconName::X).tooltip_key("Cancel", "Esc").on_click(cx.listener(|this, _, _, cx| this.cancel_composer(cx)))),
                )
                // All of it, scrolling when long: it's what you answer.
                .when_some(quote, |el, quote| {
                    el.child(div().id("composer-quote").max_h(px(120.)).overflow_y_scroll().pl_3().border_l_2().border_color(c(BORDER)).text_size(px(13.)).text_color(c(TEXT_MUTED)).child(quote))
                })
                .child(Textarea::new(text))
                .map(|el| match (&open.error, note) {
                    (Some(error), _) => el.child(div().text_size(px(13.)).text_color(c(RED)).child(error.clone())),
                    (None, Some(note)) => el.child(ui::faint(note)),
                    (None, None) => el,
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1())
                        .when_some(other, |el, (kind, label)| {
                            el.child(ui::outline_button("composer-other", None, label).on_click(cx.listener(move |this, _, _, cx| this.send_composer(Some(kind.clone()), cx))))
                        })
                        .child(
                            ui::accent_button("composer-send", None, button)
                                .child(ui::kbd("⌘⏎").text_color(c(on_accent)).border_color(theme::tint(on_accent, 0.4)))
                                .on_click(cx.listener(|this, _, _, cx| this.send_composer(None, cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// How taking back a verdict works on the provider, for a button's tooltip.
fn take_back_tip(provider: Provider, what: &str) -> String {
    match provider {
        Provider::GitHub => format!("Take back your {what}: GitHub dismisses that review, which needs write access"),
        _ => format!("Take back your {what}"),
    }
}

/// A comment as the preview lists it: who, when (or that it is on its way), the file it is
/// about and all it says (the preview scrolls); `extra` ends its first line (Reply).
fn comment_card(author: &str, when: SharedString, file: Option<&str>, text: &str, extra: Option<AnyElement>) -> Div {
    v_flex()
        .px_5()
        .py_2()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .child(ui::avatar(author, 20.))
                .child(div().text_size(px(13.)).font_medium().child(author.to_string()))
                .child(ui::faint(when))
                .child(div().flex_1())
                .children(extra),
        )
        .when_some(file, |el, file| el.child(ui::truncated(format!("on {file}")).text_size(px(12.)).text_color(c(TEXT_FAINT))))
        .child(div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text.to_string()))
}

/// [`failure`], and whether only the reason of a change request didn't post: the request
/// stands, so its reason goes again as a comment.
fn refusal(err: anyhow::Error, provider: Provider) -> (String, bool) {
    match err.downcast::<ReasonNotPosted>() {
        Ok(ReasonNotPosted(why)) => (failure(&anyhow::Error::msg(why), provider), true),
        Err(err) => (failure(&err, provider), false),
    }
}

/// The provider's refusal in plain words: what the token lacks, or what the provider said.
fn failure(err: &anyhow::Error, provider: Provider) -> String {
    let text = crate::pulls::write_hint(err, provider);
    if text.contains("(403)") && provider != Provider::BitbucketCloud {
        return format!("{text}. The token may only read: it needs write access to pull requests");
    }
    match ["HTTP 400: ", "HTTP 405: ", "HTTP 409: ", "HTTP 422: "].iter().find_map(|prefix| text.strip_prefix(prefix)) {
        Some(said) => format!("{} said: {said}", provider.label()),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::{Act, Compose, failure, refusal};
    use ultira_forge::{Comment, Provider, ReasonNotPosted, Review};

    #[test]
    fn refusals_read_plainly() {
        let said = anyhow::anyhow!("HTTP 422: Validation Failed: Can not approve your own pull request");
        assert_eq!(failure(&said, Provider::GitHub), "GitHub said: Validation Failed: Can not approve your own pull request");
        let read_only = anyhow::anyhow!("no permission (403): Resource not accessible by personal access token");
        assert!(failure(&read_only, Provider::GitHub).ends_with("it needs write access to pull requests"));
        assert!(failure(&anyhow::anyhow!("no permission (403): x"), Provider::BitbucketCloud).contains("write:pullrequest"));
        assert_eq!(failure(&anyhow::anyhow!("not found (404): gone"), Provider::BitbucketServer), "not found (404): gone");
    }

    #[test]
    fn a_reason_that_didnt_post_is_said_once() {
        let lost = ReasonNotPosted("HTTP 400: content.raw: This field is required.".into()).into();
        assert_eq!(refusal(lost, Provider::BitbucketCloud), ("Bitbucket said: content.raw: This field is required.".to_string(), true));
        let refused = anyhow::anyhow!("HTTP 409: You are attempting to modify a pull request based on out-of-date information.");
        assert!(!refusal(refused, Provider::BitbucketServer).1, "a refusal of the request itself");
    }

    #[test]
    fn a_reply_that_didnt_post_is_written_again_as_a_reply() {
        let to = Comment { author: "kim".into(), text: String::new(), created: String::new(), thread: None, file: None, verdict: None };
        assert!(matches!(Act::Reply(to, "x".into()).text(), Some(("x", Compose::Reply(_)))));
        assert!(Act::Withdraw(Review::Approved).text().is_none());
    }
}
