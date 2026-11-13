//! "Create pull request" modal, Discord style: checks there is something to review, pushes the
//! branch if needed, then opens the PR with whichever provider hosts the repository.

use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::IssueSummary;
use ultira_forge::{Forges, NewPullRequest, Provider, PullRequest, RepoRef};

use crate::hub::Hub;
use crate::modal::{ModalElement, ModalFocus};
use crate::theme::{self, AMBER, BORDER, CARD, RED, SIDEBAR, TEXT, TEXT_MUTED, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

pub struct PrDialog {
    /// The repository's folder, not its index: a rescan may reorder the projects meanwhile.
    path: std::path::PathBuf,
    repo: RepoRef,
    source: String,
    title: Entity<InputState>,
    target: Entity<InputState>,
    description: Entity<TextareaState>,
    draft: bool,
    /// Commits not on the remote yet; `None` when the branch was never pushed.
    unpushed: Option<usize>,
    /// Commits the target lacks, as (target, count): with none there is nothing to review.
    ahead: Option<(String, u32)>,
    /// Uncommitted files where the branch is checked out (`" M src/a.rs"`): the PR won't have them.
    uncommitted: Vec<String>,
    pub(crate) busy: bool,
    error: Option<SharedString>,
    pub(crate) modal: ModalFocus,
}

impl PrDialog {
    /// Commits the target lacks, when it's the one the dialog opened with (another one is
    /// checked on Create).
    fn ahead(&self, cx: &App) -> Option<u32> {
        let target = self.target.read(cx).value();
        self.ahead.as_ref().filter(|(t, _)| t == target.trim()).map(|(_, n)| *n)
    }
}

impl Hub {
    pub(crate) fn open_pr_dialog(&mut self, project: usize, branch: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.projects.get(project) else { return };
        let server_host = self.forges.bitbucket_server.as_ref().map(|s| s.host().to_string());
        let Some(repo) = p.status.as_ref().and_then(|s| s.remote_url.as_deref()).and_then(|u| RepoRef::parse(u, server_host.as_deref())) else {
            self.toast(ToastKind::Failed, format!("Can't open a pull request: {} has no Bitbucket or GitHub remote", p.name), None);
            cx.notify();
            return;
        };
        let default_target = p.status.as_ref().and_then(|s| s.default_branch.clone()).unwrap_or_else(|| "main".into());
        // Only the branch says which ticket this is: the open or pinned one may be any other.
        let key = ultira_git::issue_key(&branch);
        let ticket = key.as_deref().and_then(|k| self.ticket_summary(k));
        let title = match ticket {
            Some(t) => format!("{} {}", t.key, t.summary),
            None => branch.clone(),
        };
        let link = key.filter(|_| self.links_to_jira(&repo)).and_then(|k| Some(self.jira.as_ref()?.issue_url(&k)));
        let description = match (ticket, link) {
            (Some(t), Some(link)) => format!("{}\n\n{link}", t.summary),
            (Some(t), None) => t.summary.clone(),
            (None, link) => link.unwrap_or_default(),
        };
        let unpushed = ultira_git::unpushed(&p.path, &branch);
        let ahead = ultira_git::ahead_of(&p.path, &branch, &default_target).ok().map(|n| (default_target.clone(), n));
        let checkout = p.status.as_ref().and_then(|s| s.worktree_for(&branch)).map(|w| w.path.clone());
        let uncommitted = checkout.and_then(|path| ultira_git::changed_files(&path)).unwrap_or_default();
        let title = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let modal = ModalFocus::new(cx).first(title.read(cx).focus_handle(cx));
        self.pr_dialog = Some(PrDialog {
            path: p.path.clone(),
            repo,
            title,
            target: cx.new(|cx| InputState::new(window, cx).default_value(default_target)),
            description: cx.new(|cx| TextareaState::new(window, cx).rows(5).default_value(description)),
            source: branch,
            draft: false,
            unpushed,
            ahead,
            uncommitted,
            busy: false,
            error: None,
            modal,
        });
        cx.notify();
    }

    /// What Ultira knows about ticket `key`: the open page, the pinned ticket, Home's or the
    /// Tickets list.
    fn ticket_summary(&self, key: &str) -> Option<&IssueSummary> {
        self.current_issue().map(|i| &i.summary).into_iter().chain(&self.context).chain(&self.assigned).chain(&self.issues).find(|i| i.key == key)
    }

    /// Ticket links stay in the company: a GitHub repository gets one only when its owner is the
    /// Jira site's name (`acme` on acme.atlassian.net), never a personal one.
    fn links_to_jira(&self, repo: &RepoRef) -> bool {
        let site = self.config.jira.as_ref().map(|j| j.site.trim_start_matches("https://").split('.').next().unwrap_or_default().to_lowercase());
        repo.provider != Provider::GitHub || site.is_some_and(|site| repo.owner.eq_ignore_ascii_case(&site))
    }

    fn submit_pr(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.pr_dialog.as_mut() else { return };
        // Enter gets here too: only when the button can be pressed.
        if dialog.busy || !self.forges.supports(dialog.repo.provider) || dialog.ahead(cx) == Some(0) {
            return;
        }
        let pr = NewPullRequest {
            title: dialog.title.read(cx).value().trim().to_string(),
            description: dialog.description.read(cx).value().to_string(),
            source_branch: dialog.source.clone(),
            target_branch: dialog.target.read(cx).value().trim().to_string(),
            draft: dialog.draft,
        };
        if pr.title.is_empty() || pr.target_branch.is_empty() {
            dialog.error = Some("Title and target branch are required".into());
            cx.notify();
            return;
        }
        dialog.busy = true;
        dialog.error = None;
        let repo = dialog.repo.clone();
        let path = dialog.path.clone();
        let refresh = path.clone();
        let forges = self.forges.clone();
        self.background(
            cx,
            move || open_pull_request(&path, &repo, &forges, &pr),
            move |this, result, cx| match result {
                Ok(pr) => {
                    let what = if pr.state == ultira_forge::PrState::Draft { "Draft PR" } else { "PR" };
                    this.toast(ToastKind::Done, format!("{what} #{} opened in {}: {}", pr.number, pr.repo, pr.title), Some(ToastAction::open_url("View", pr.url.clone())));
                    this.pr_dialog = None;
                    // Yours and open: every view that reads `mine` knows it right away.
                    this.mine.merge([pr]);
                    this.mine.sort();
                    this.load_pr_overview(cx);
                    this.load_prs(cx);
                }
                Err(err) => {
                    if let Some(dialog) = this.pr_dialog.as_mut() {
                        dialog.busy = false;
                        dialog.error = Some(err.into());
                    }
                    // A push may have happened before the provider said no.
                    this.refresh_projects(vec![refresh], cx);
                }
            },
        );
    }

    pub(crate) fn render_pr_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.pr_dialog.as_ref()?;
        let supported = self.forges.supports(dialog.repo.provider);
        let compare = dialog.repo.compare_url(&dialog.source, dialog.target.read(cx).value().trim());
        let target = dialog.target.read(cx).value().trim().to_string();
        let ahead = dialog.ahead(cx);
        let push_note = match dialog.unpushed {
            None => "The branch will be pushed to origin first.".to_string(),
            Some(0) => "Branch is up to date with origin.".to_string(),
            Some(n) => format!("{n} local commit{} will be pushed first.", if n == 1 { "" } else { "s" }),
        };
        let push_note = match ahead {
            Some(0) => None,
            Some(n) => Some(format!("{} ahead of {target} · {push_note}", ui::count(n as usize, "commit"))),
            None => Some(push_note),
        };
        let field = |label: &'static str, el: AnyElement| v_flex().gap_2().child(ui::label(label)).child(el);

        Some(
            div()
                .id("pr-dialog-backdrop")
                .absolute()
                .inset_0()
                // The page underneath gets no hover, tooltips or clicks.
                .occlude()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.pr_dialog.as_ref().is_some_and(|d| d.busy) {
                        this.pr_dialog = None;
                        cx.notify();
                    }
                }))
                .child(
                    v_flex()
                        .id("pr-dialog")
                        .w(px(520.))
                        // Never wider than the window (a high zoom, a small window).
                        .max_w(relative(0.94))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            v_flex()
                                .p_4()
                                .gap_4()
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .child(ui::icon_tile(IconName::GitPullRequestCreate, theme::accent(), 40.))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .child(div().text_size(px(20.)).font_bold().child("Create pull request"))
                                                .child(ui::muted(format!("{} · {}", dialog.repo.full_name(), dialog.repo.provider.label()))),
                                        )
                                        .child(ui::icon_button("close-pr-dialog", IconName::X).on_click(cx.listener(|this, _, _, cx| {
                                            this.pr_dialog = None;
                                            cx.notify();
                                        }))),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .text_size(px(14.))
                                        .child(ui::pill(dialog.source.clone(), theme::accent()))
                                        .child(Icon::new(IconName::ArrowRight).xsmall().text_color(c(TEXT_MUTED)))
                                        .child(div().w(px(180.)).child(Input::new(&dialog.target).small())),
                                )
                                .child(field("Title", Input::new(&dialog.title).into_any_element()))
                                .child(field("Description", Textarea::new(&dialog.description).into_any_element()))
                                .child(
                                    h_flex()
                                        .id("toggle-draft")
                                        .gap_2()
                                        // Room for the focus ring, without moving the row.
                                        .p(px(4.))
                                        .m(px(-4.))
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .text_size(px(14.))
                                        .control()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(d) = this.pr_dialog.as_mut() {
                                                d.draft = !d.draft;
                                            }
                                            cx.notify();
                                        }))
                                        .child(ui::checkbox(dialog.draft))
                                        .child("Open as draft"),
                                )
                                .when_some(push_note, |el, note| el.child(ui::faint(note)))
                                .when(!dialog.uncommitted.is_empty(), |el| el.child(uncommitted_note(&dialog.uncommitted)))
                                .when(ahead == Some(0), |el| el.child(div().text_size(px(13.)).text_color(c(AMBER)).child(nothing_to_review(&dialog.source, &target))))
                                .when(!supported, |el| {
                                    el.child(div().text_size(px(13.)).text_color(c(RED)).child(format!(
                                        "{} isn't connected. Connect it in Settings or open the form in your browser.",
                                        dialog.repo.provider.label()
                                    )))
                                })
                                .when_some(dialog.error.clone(), |el, err| el.child(div().text_size(px(13.)).text_color(c(RED)).child(err))),
                        )
                        .child(
                            h_flex()
                                .p_4()
                                .gap_3()
                                .bg(c(SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .child(
                                    div()
                                        .id("pr-in-browser")
                                        .text_size(px(14.))
                                        .text_color(c(TEXT_MUTED))
                                        .cursor_pointer()
                                        .hover(|d| d.underline().text_color(c(TEXT)))
                                        .tooltip_text("Open the provider's form instead")
                                        .control()
                                        .on_click(move |_, _, cx| crate::sandbox::open_url(cx, &compare))
                                        .child("Open in browser"),
                                )
                                .child(div().flex_1())
                                .child(ui::outline_button("cancel-pr", None, "Cancel").control().on_click(cx.listener(|this, _, _, cx| {
                                    this.pr_dialog = None;
                                    cx.notify();
                                })))
                                .child(
                                    Button::new("submit-pr")
                                        .primary()
                                        .label(if dialog.unpushed == Some(0) { "Create pull request" } else { "Push & create" })
                                        .loading(dialog.busy)
                                        .disabled(!supported || dialog.busy || ahead == Some(0))
                                        .on_click(cx.listener(|this, _, _, cx| this.submit_pr(cx))),
                                ),
                        )
                        .dialog("pr-dialog", &dialog.modal.panel, |this, _, cx| this.submit_pr(cx), cx),
                )
                .into_any_element(),
        )
    }
}

/// Opens `pr` for the branch in the checkout at `path`: only when it has commits the target lacks
/// (else there is nothing to review, and the branch isn't pushed for nothing), pushing it first
/// when origin doesn't have them all. The provider's refusals in plain words.
pub(crate) fn open_pull_request(path: &Path, repo: &RepoRef, forges: &Forges, pr: &NewPullRequest) -> Result<PullRequest, String> {
    let (source, target) = (&pr.source_branch, &pr.target_branch);
    if ultira_git::ahead_of(path, source, target).is_ok_and(|n| n == 0) {
        return Err(nothing_to_review(source, target));
    }
    if ultira_git::unpushed(path, source) != Some(0) {
        ultira_git::push(path, source).map_err(|e| format!("Couldn't push {source}: {e:#}"))?;
    }
    forges.create(repo, pr).map_err(|err| {
        let text = format!("{err:#}");
        // Bitbucket: "There are no changes to be pulled"; GitHub: "No commits between main and x".
        if text.contains("no changes to be pulled") || text.contains("No commits between") {
            nothing_to_review(source, target)
        } else {
            text.strip_prefix("HTTP 400: ").or(text.strip_prefix("HTTP 422: ")).map_or(text.clone(), |t| format!("{} said: {t}", repo.provider.label()))
        }
    })
}

/// Only commits are pushed: what is still uncommitted where the branch is checked out stays out
/// of the PR, which is easy to miss when an agent did the work.
fn uncommitted_note(files: &[String]) -> impl IntoElement {
    const SHOWN: usize = 4;
    v_flex()
        .gap_1()
        .text_size(px(13.))
        .text_color(c(AMBER))
        .child(format!("{} where the branch is checked out won't be in the PR. Commit them first to include them.", ui::count(files.len(), "uncommitted file")))
        .children(files.iter().take(SHOWN).map(|f| {
            let (what, path) = crate::agents::file_change(f);
            ui::truncated(format!("{what} {path}")).pl_2().text_color(c(TEXT_MUTED))
        }))
        .when(files.len() > SHOWN, |el| el.child(div().pl_2().text_color(c(TEXT_MUTED)).child(format!("and {} more", files.len() - SHOWN))))
}

fn nothing_to_review(source: &str, target: &str) -> String {
    format!("{source} has no commits that {target} doesn't have, so there is nothing to review yet. Commit your work first.")
}
