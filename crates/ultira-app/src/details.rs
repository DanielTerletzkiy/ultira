//! The ticket's right-hand panel (Discord's member list): properties, branches (local checkouts or
//! what the server knows via Jira), commits and pull requests.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_forge::{PrState, PullRequest};

use crate::hub::{BranchTab, Hub, View};
use crate::theme::{self, BLURPLE, GREEN, RED, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::tickets::ago;
use crate::ui::{self, TooltipText};

impl Hub {
    pub(crate) fn render_ticket_details(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(issue) = self.current_issue() else { return div().into_any_element() };
        let s = &issue.summary;
        let prop = |label: &'static str, value: AnyElement| {
            h_flex()
                .flex_shrink_0()
                .min_h(px(30.))
                .px_2()
                .gap_2()
                .child(div().w(px(84.)).flex_shrink_0().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(label))
                .child(div().flex_1().min_w_0().text_size(px(14.)).child(value))
        };
        let person = |name: Option<&str>| match name {
            Some(n) => h_flex().gap_2().child(ui::avatar(n, 22.)).child(div().truncate().child(n.to_string())).into_any_element(),
            None => div().text_color(c(TEXT_MUTED)).child("Unassigned").into_any_element(),
        };

        let properties = v_flex()
            .child(ui::category("Details"))
            .child(prop("Status", h_flex().child(ui::pill(s.status.name.clone(), theme::status_hex(s.status.category))).into_any_element()))
            .child(prop("Assignee", person(s.assignee.as_ref().map(|u| u.name.as_str()))))
            .child(prop("Reporter", person(issue.reporter.as_ref().map(|u| u.name.as_str()))))
            .child(prop("Priority", div().child(s.priority.clone().unwrap_or_else(|| "None".into())).into_any_element()))
            .child(prop("Type", div().child(s.issue_type.clone()).into_any_element()))
            .child(prop("Created", div().child(ago(&issue.created)).into_any_element()))
            .child(prop("Updated", div().child(ago(&s.updated)).into_any_element()))
            .when(!issue.labels.is_empty(), |el| {
                el.child(prop(
                    "Labels",
                    h_flex().flex_wrap().gap_1().children(issue.labels.iter().map(|l| ui::pill(l.clone(), BLURPLE))).into_any_element(),
                ))
            });

        let tab = |id: &'static str, label: &'static str, value: BranchTab| {
            ui::pill_tab(id, label, self.branch_tab == value).on_click(cx.listener(move |this, _, _, cx| {
                this.branch_tab = value;
                cx.notify();
            }))
        };
        let branches = v_flex()
            .child(
                h_flex()
                    .child(ui::category("Branches"))
                    .child(div().flex_1())
                    .child(h_flex().pt_3().gap_1().child(tab("branches-local", "Local", BranchTab::Local)).child(tab("branches-server", "Server", BranchTab::Server))),
            )
            .child(match self.branch_tab {
                BranchTab::Local => self.render_local_branches(&s.key, cx),
                BranchTab::Server => self.render_server_branches(cx),
            });

        let prs: Vec<&PullRequest> = self.prs.pull_requests.iter().filter(|p| p.mentions(&s.key) || self.pr_tab == crate::pulls::PrTab::Ticket).collect();
        let pulls = v_flex()
            .child(ui::category(format!("Pull requests — {}", prs.len())))
            .when(prs.is_empty(), |el| {
                el.child(div().px_2().child(ui::faint(if self.prs_loading { "Looking for pull requests…" } else { "None yet" })))
            })
            .children(prs.into_iter().enumerate().map(|(i, pr)| compact_pr(i, pr)));

        v_flex()
            .size_full()
            .child(ui::header().child(div().font_semibold().child("Ticket")).child(div().flex_1()).child(ui::faint(s.key.clone())))
            .child(
                v_flex()
                    .id("ticket-details")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_4()
                    .child(properties.flex_shrink_0())
                    .child(branches.flex_shrink_0())
                    .child(pulls.flex_shrink_0()),
            )
            .into_any_element()
    }

    /// Local checkouts of the ticket's branches, with open / create-PR actions.
    fn render_local_branches(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<(usize, String)> = self
            .projects
            .iter()
            .enumerate()
            .flat_map(|(i, p)| {
                p.status.iter().flat_map(|s| s.branches.iter()).filter(|b| ultira_git::branch_mentions(b, key)).map(move |b| (i, b.clone()))
            })
            .collect();
        if rows.is_empty() {
            return v_flex()
                .px_2()
                .gap_2()
                .child(ui::faint("No local branch yet. Pick a project and create one for this ticket."))
                .child(
                    ui::channel("go-projects", false)
                        .child(Icon::new(IconName::GitBranchPlus).small())
                        .child("Create a branch in Projects")
                        .on_click(cx.listener(|this, _, _, cx| this.set_view(View::Projects, cx))),
                )
                .into_any_element();
        }
        v_flex()
            .children(rows.into_iter().enumerate().map(|(n, (project, branch))| {
                let name = self.projects[project].name.clone();
                let pr = self.prs.pull_requests.iter().find(|p| p.source_branch.as_deref() == Some(branch.as_str()));
                let open_branch = branch.clone();
                let pr_branch = branch.clone();
                ui::channel(("local-branch", n), false)
                    .min_h(px(44.))
                    .child(Icon::new(IconName::GitBranch).small().text_color(c(TEXT_FAINT)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(14.)).font_medium().truncate().child(name))
                            .child(ui::faint(branch.clone()).truncate()),
                    )
                    .map(|el| match pr {
                        Some(pr) => el.child(state_pill(pr)),
                        None => el.child(
                            ui::icon_button(("create-pr", n), IconName::GitPullRequestCreate)
                                .tooltip_text("Create pull request")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_pr_dialog(project, pr_branch.clone(), window, cx);
                                })),
                        ),
                    })
                    .child(
                        ui::icon_button(("open-local", n), IconName::FolderOpen)
                            .tooltip_text("Open in IDE")
                            .on_click(cx.listener(move |this, _, _, cx| this.open_branch(project, open_branch.clone(), cx))),
                    )
            }))
            .into_any_element()
    }

    /// Branches and commits Jira's development panel knows about (pushed to Bitbucket / GitHub).
    fn render_server_branches(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.dev_loading && self.remote_branches.is_empty() {
            return div().px_2().child(ui::faint("Asking Jira…")).into_any_element();
        }
        let branches = v_flex()
            .when(self.remote_branches.is_empty(), |el| el.child(div().px_2().child(ui::faint("No branches linked in Jira yet."))))
            .children(self.remote_branches.iter().enumerate().map(|(n, b)| {
                let url = b.url.clone();
                let pr = self.prs.pull_requests.iter().find(|p| p.source_branch.as_deref() == Some(b.name.as_str()));
                let local = self.projects.iter().position(|p| {
                    p.status.as_ref().and_then(|s| s.remote_url.as_deref()).is_some_and(|u| u.contains(b.repo.rsplit('/').next().unwrap_or("\u{0}")))
                });
                let create_url = b.create_pr_url.clone();
                let branch = b.name.clone();
                ui::channel(("server-branch", n), false)
                    .min_h(px(52.))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(Icon::new(IconName::GitBranch).small().text_color(c(TEXT_FAINT)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(14.)).font_medium().truncate().child(b.name.clone()))
                            .child(ui::faint(b.repo.clone()).truncate())
                            .when_some(b.last_commit.as_ref(), |el, commit| el.child(ui::faint(commit.message.clone()).truncate())),
                    )
                    .map(|el| match pr {
                        Some(pr) => el.child(state_pill(pr)),
                        None => el.child(
                            ui::icon_button(("server-create-pr", n), IconName::GitPullRequestCreate)
                                .tooltip_text("Create pull request")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    match (local, &create_url) {
                                        (Some(project), _) => this.open_pr_dialog(project, branch.clone(), window, cx),
                                        (None, Some(url)) => cx.open_url(url),
                                        (None, None) => this.set_message("Clone the repository to create a PR from Ultira"),
                                    }
                                })),
                        ),
                    })
            }));
        let commits = v_flex()
            .child(ui::category(format!("Commits — {}", self.commits.len())))
            .when(self.commits.is_empty(), |el| el.child(div().px_2().child(ui::faint("No commits linked in Jira yet."))))
            .children(self.commits.iter().take(30).enumerate().map(|(n, commit)| {
                let url = commit.url.clone();
                ui::channel(("commit", n), false)
                    .min_h(px(44.))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(
                        Icon::new(if commit.merge { IconName::GitMerge } else { IconName::GitCommitHorizontal })
                            .small()
                            .text_color(if commit.merge { c(BLURPLE) } else { c(TEXT_FAINT) }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(13.)).truncate().child(commit.message.clone()))
                            .child(ui::faint(format!("{} · {} · {}", commit.id, commit.author, ago(&commit.timestamp))).truncate()),
                    )
            }));
        v_flex().child(branches).child(commits).into_any_element()
    }
}

pub(crate) fn pr_hex(state: PrState) -> u32 {
    match state {
        PrState::Open => GREEN,
        PrState::Draft => TEXT_MUTED,
        PrState::Merged => BLURPLE,
        PrState::Declined => RED,
    }
}

fn state_pill(pr: &PullRequest) -> impl IntoElement {
    ui::pill(format!("#{}", pr.number), pr_hex(pr.state))
}

/// One-line PR entry for the panel.
fn compact_pr(index: usize, pr: &PullRequest) -> impl IntoElement {
    let url = pr.url.clone();
    let icon = match pr.state {
        PrState::Merged => IconName::GitMerge,
        PrState::Declined => IconName::GitPullRequestClosed,
        PrState::Draft => IconName::GitPullRequestDraft,
        PrState::Open => IconName::GitPullRequest,
    };
    ui::channel(("panel-pr", index), false)
        .min_h(px(48.))
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(Icon::new(icon).small().text_color(c(pr_hex(pr.state))))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(div().text_size(px(14.)).text_color(c(TEXT)).truncate().child(pr.title.clone()))
                .child(ui::faint(format!("#{} · {} · {}", pr.number, pr.repo, pr.state.label().to_lowercase())).truncate()),
        )
}

