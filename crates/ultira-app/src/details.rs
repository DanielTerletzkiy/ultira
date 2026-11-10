//! The ticket page's right column: details, branches (local checkouts or what the server knows
//! via Jira), commits and pull requests — each its own card.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_forge::{PrState, PullRequest};

use crate::hub::{BranchTab, Hub, View};
use crate::theme::{self, BLUE, BORDER, GREEN, RED, TEXT, TEXT_FAINT, TEXT_MUTED, VIOLET, c};
use crate::tickets::ago;
use crate::ui::{self, TooltipText};

impl Hub {
    pub(crate) fn render_ticket_side(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(issue) = self.current_issue() else { return div().into_any_element() };
        let s = &issue.summary;
        let key = s.key.clone();
        let prop = |label: &'static str, value: AnyElement| {
            h_flex()
                .flex_shrink_0()
                .min_h(px(34.))
                .px_5()
                .gap_3()
                .child(div().w(px(84.)).flex_shrink_0().text_size(px(14.)).text_color(c(TEXT_FAINT)).child(label))
                .child(div().flex_1().min_w_0().text_size(px(14.)).child(value))
        };
        let person = |user: Option<&ultira_atlassian::User>| match user {
            Some(u) => h_flex()
                .gap_2()
                .child(ui::avatar_img(&u.name, u.avatar.as_deref(), 22.))
                .child(div().truncate().child(u.name.clone()))
                .into_any_element(),
            None => div().text_color(c(TEXT_MUTED)).child("Unassigned").into_any_element(),
        };

        let details = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Details", "").child(ui::dot_pill(s.status.name.clone(), theme::status_hex(s.status.category))))
            .when(!self.transitions.is_empty(), |el| {
                el.child(
                    h_flex().px_5().pb_3().gap_2().flex_wrap().children(self.transitions.iter().filter(|t| t.to.name != s.status.name).map(|t| {
                        let (k, id, name) = (key.clone(), t.id.clone(), t.name.clone());
                        ui::outline_button(SharedString::from(format!("tr-{}", t.id)), Some(IconName::ArrowRight), t.name.clone())
                            .h(px(28.))
                            .text_size(px(13.))
                            .tooltip_text(format!("Move to {}", t.to.name))
                            .on_click(cx.listener(move |this, _, _, cx| this.run_transition(k.clone(), id.clone(), name.clone(), cx)))
                    })),
                )
            })
            .child(
                v_flex()
                    .pb_3()
                    .child(prop("Assignee", person(s.assignee.as_ref())))
                    .child(prop("Reporter", person(issue.reporter.as_ref())))
                    .child(prop("Priority", crate::tickets::priority_badge(s.priority.as_deref()).text_size(px(15.)).text_color(c(TEXT)).into_any_element()))
                    .child(prop("Created", div().child(ago(&issue.created)).into_any_element()))
                    .child(prop("Updated", div().child(ago(&s.updated)).into_any_element()))
                    .when(!issue.labels.is_empty(), |el| {
                        el.child(prop(
                            "Labels",
                            h_flex().flex_wrap().gap_1().children(issue.labels.iter().map(|l| ui::pill(l.clone(), VIOLET))).into_any_element(),
                        ))
                    }),
            );

        let seg = |id: &'static str, label: &'static str, value: BranchTab| {
            ui::segment(id, label, self.branch_tab == value).on_click(cx.listener(move |this, _, _, cx| {
                this.branch_tab = value;
                cx.notify();
            }))
        };
        let branches = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Branches", "").child(ui::segmented().child(seg("branches-local", "Local", BranchTab::Local)).child(seg("branches-server", "Server", BranchTab::Server))))
            .child(match self.branch_tab {
                BranchTab::Local => self.render_local_branches(&s.key, cx),
                BranchTab::Server => self.render_server_branches(cx),
            });

        let prs: Vec<&PullRequest> = self.prs.pull_requests.iter().filter(|p| p.mentions(&s.key) || self.pr_tab == crate::pulls::PrTab::Ticket).collect();
        let pulls = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Pull requests", format!("{}", prs.len())))
            .when(prs.is_empty(), |el| {
                el.child(div().px_5().pb_4().child(ui::faint(if self.prs_loading { "Looking for pull requests…" } else { "None linked yet" })))
            })
            .children(prs.into_iter().enumerate().map(|(i, pr)| compact_pr(i, pr)));

        let agents = self.render_agents_panel("ticket-agent", self.agents_for_ticket(&s.key), true, cx);
        v_flex().w(px(380.)).flex_shrink_0().gap_5().child(details).child(branches).child(pulls).child(agents).into_any_element()
    }

    /// Local checkouts of the ticket's branches, with open / create-PR actions.
    fn render_local_branches(&self, key: &str, cx: &mut Context<Self>) -> AnyElement {
        let rows: Vec<(usize, String)> = self
            .projects
            .iter()
            .enumerate()
            .flat_map(|(i, p)| p.status.iter().flat_map(|s| s.branches.iter()).filter(|b| ultira_git::branch_mentions(b, key)).map(move |b| (i, b.clone())))
            .collect();
        if rows.is_empty() {
            return v_flex()
                .px_5()
                .pb_4()
                .gap_3()
                .child(ui::faint("No local branch yet. Pick a project and create one for this ticket."))
                .child(
                    ui::outline_button("go-projects", Some(IconName::GitBranchPlus), "Create a branch")
                        .on_click(cx.listener(|this, _, _, cx| this.set_view(View::Projects, cx))),
                )
                .into_any_element();
        }
        v_flex()
            .pb_2()
            .children(rows.into_iter().enumerate().map(|(n, (project, branch))| {
                let name = self.projects[project].name.clone();
                let pr = self.prs.pull_requests.iter().find(|p| p.source_branch.as_deref() == Some(branch.as_str()));
                let (open_branch, pr_branch) = (branch.clone(), branch.clone());
                side_row(("local-branch", n))
                    .child(ui::icon_tile(IconName::GitBranch, theme::accent(), 30.))
                    .child(v_flex().flex_1().min_w_0().child(div().text_size(px(14.)).font_medium().truncate().child(name)).child(ui::faint(branch.clone()).truncate()))
                    .map(|el| match pr {
                        Some(pr) => el.child(ui::pill(format!("#{}", pr.number), pr_hex(pr.state))),
                        None => el.child(
                            ui::ghost_icon(("create-pr", n), IconName::GitPullRequestCreate).tooltip_text("Create pull request").on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_pr_dialog(project, pr_branch.clone(), window, cx);
                            })),
                        ),
                    })
                    .child(
                        ui::ghost_icon(("open-local", n), IconName::FolderOpen)
                            .tooltip_text("Open in IDE")
                            .on_click(cx.listener(move |this, _, _, cx| this.open_branch(project, open_branch.clone(), cx))),
                    )
            }))
            .into_any_element()
    }

    /// Branches and commits Jira's development panel knows about (pushed to Bitbucket / GitHub).
    fn render_server_branches(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.dev_loading && self.remote_branches.is_empty() {
            return div().px_5().pb_4().child(ui::faint("Asking Jira…")).into_any_element();
        }
        let branches = v_flex()
            .when(self.remote_branches.is_empty(), |el| el.child(div().px_5().pb_3().child(ui::faint("No branches linked in Jira yet."))))
            .children(self.remote_branches.iter().enumerate().map(|(n, b)| {
                let url = b.url.clone();
                let pr = self.prs.pull_requests.iter().find(|p| p.source_branch.as_deref() == Some(b.name.as_str()));
                let repo_name = b.repo.rsplit('/').next().unwrap_or_default().to_string();
                let local = self.projects.iter().position(|p| {
                    !repo_name.is_empty() && p.status.as_ref().and_then(|s| s.remote_url.as_deref()).is_some_and(|u| u.trim_end_matches(".git").ends_with(&repo_name))
                });
                let create_url = b.create_pr_url.clone();
                let branch = b.name.clone();
                side_row(("server-branch", n))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(ui::icon_tile(IconName::Cloud, BLUE, 30.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(14.)).font_medium().truncate().child(b.name.clone()))
                            .child(ui::faint(b.last_commit.as_ref().map(|c| c.message.clone()).unwrap_or_else(|| b.repo.clone())).truncate()),
                    )
                    .map(|el| match pr {
                        Some(pr) => el.child(ui::pill(format!("#{}", pr.number), pr_hex(pr.state))),
                        None => el.child(ui::ghost_icon(("server-create-pr", n), IconName::GitPullRequestCreate).tooltip_text("Create pull request").on_click(cx.listener(
                            move |this, _, window, cx| {
                                cx.stop_propagation();
                                match (local, &create_url) {
                                    (Some(project), _) => this.open_pr_dialog(project, branch.clone(), window, cx),
                                    (None, Some(url)) => cx.open_url(url),
                                    (None, None) => this.set_message("Clone the repository to create a PR from Ultira"),
                                }
                            },
                        ))),
                    })
            }));
        let commits = v_flex()
            .mt_2()
            .pt_2()
            .border_t_1()
            .border_color(c(BORDER))
            .child(h_flex().px_5().py_2().child(ui::th(&format!("Commits · {}", self.commits.len()))))
            .when(self.commits.is_empty(), |el| el.child(div().px_5().pb_3().child(ui::faint("No commits linked in Jira yet."))))
            .children(self.commits.iter().take(20).enumerate().map(|(n, commit)| {
                let url = commit.url.clone();
                side_row(("commit", n))
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(
                        Icon::new(if commit.merge { IconName::GitMerge } else { IconName::GitCommitHorizontal })
                            .small()
                            .text_color(if commit.merge { c(VIOLET) } else { c(TEXT_FAINT) }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(14.)).truncate().child(commit.message.clone()))
                            .child(ui::faint(format!("{} · {} · {}", commit.id, commit.author, ago(&commit.timestamp))).truncate()),
                    )
            }));
        v_flex().pb_2().child(branches).child(commits).into_any_element()
    }
}

fn side_row(id: impl Into<ElementId>) -> Stateful<Div> {
    h_flex().id(id).flex_shrink_0().min_h(px(50.)).px_5().gap_3().cursor_pointer().hover(|el| el.bg(c(theme::HOVER)))
}

pub(crate) fn pr_hex(state: PrState) -> u32 {
    match state {
        PrState::Open => GREEN,
        PrState::Draft => TEXT_MUTED,
        PrState::Merged => VIOLET,
        PrState::Declined => RED,
    }
}

pub(crate) fn pr_icon(state: PrState) -> IconName {
    match state {
        PrState::Merged => IconName::GitMerge,
        PrState::Declined => IconName::GitPullRequestClosed,
        PrState::Draft => IconName::GitPullRequestDraft,
        PrState::Open => IconName::GitPullRequest,
    }
}

fn compact_pr(index: usize, pr: &PullRequest) -> impl IntoElement {
    let url = pr.url.clone();
    side_row(("side-pr", index))
        .items_start()
        .py_3()
        .on_click(move |_, _, cx| cx.open_url(&url))
        .child(ui::icon_tile(pr_icon(pr.state), pr_hex(pr.state), 30.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(div().text_size(px(14.)).text_color(c(TEXT)).truncate().child(pr.title.clone()))
                .child(ui::faint(match (&pr.source_branch, &pr.target_branch) {
                    (Some(s), Some(t)) => format!("#{} · {s} → {t}", pr.number),
                    _ => format!("#{} · {}", pr.number, pr.repo),
                }).truncate())
                .child(crate::pulls::pr_facts(pr).flex_wrap()),
        )
        .child(ui::pill(pr.state.label().to_lowercase(), pr_hex(pr.state)))
}
