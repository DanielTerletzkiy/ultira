//! "Start agent" modal: pick the project, get (or create) the ticket's worktree, write the
//! ticket brief into it, and start the agent there — in its desktop app or a terminal. Like
//! Create branch, it can also move the ticket to In Progress and assign it to you.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_agents::{Agent, Start, Started, Target, Terminal, Tool};
use ultira_atlassian::{Issue, IssueSummary};
use ultira_git::{Plan, Switching};

use crate::brief;
use crate::hub::Hub;
use crate::modal::{ModalElement, ModalFocus};
use crate::start_work::{PickRow, ProjectPicker, TicketStart};
use crate::theme::{self, AMBER, BORDER, CARD, RED, SIDEBAR, c};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

pub struct AgentDialog {
    start: TicketStart,
    /// The ticket as the dialog opened on it, for the brief: the open ticket may change meanwhile
    /// (a notification clicked).
    issue: Issue,
    pub(crate) picker: ProjectPicker,
    target: Target,
    prompt: Entity<TextareaState>,
    /// The branch the first message names; picking another project names that one's instead.
    named: String,
    pub(crate) busy: bool,
    error: Option<SharedString>,
    pub(crate) modal: ModalFocus,
}

/// What the open Start agent dialog starts.
fn agent_start(hub: &mut Hub) -> Option<&mut TicketStart> {
    hub.agent_dialog.as_mut().map(|d| &mut d.start)
}

impl Hub {
    pub(crate) fn open_agent_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(issue) = self.current_issue() else { return };
        let ticket = issue.summary.clone();
        // Preselect the project that already has a branch for the ticket, else the likeliest one.
        let project = self.ticket_projects(&ticket.key, "").first().copied();
        let branch = project.map(|i| self.agent_branch(i, &ticket).0).unwrap_or_default();
        let prompt = brief::prompt(issue, &branch);
        let picker = ProjectPicker::new(&ticket.key, project, window, cx);
        let modal = ModalFocus::new(cx).first(picker.filter_focus(cx));
        let issue = issue.clone();
        let start = self.ticket_start(ticket, agent_start, cx);
        self.agent_dialog = Some(AgentDialog {
            start,
            issue,
            picker,
            target: Target::from_id(&self.config.agents.launch),
            prompt: cx.new(|cx| TextareaState::new(window, cx).rows(4).default_value(prompt)),
            named: branch,
            busy: false,
            error: None,
            modal,
        });
        cx.notify();
    }

    /// The branch an agent gets in `project`, and where it starts when it's a new one next to a
    /// busy branch: the ticket's newest branch no agent works in; when agents occupy them all,
    /// `<newest>-2` starting there (two agents in one checkout would edit the same files);
    /// without any, a new branch named after the ticket.
    fn agent_branch(&self, project: usize, issue: &IssueSummary) -> (String, Option<String>) {
        let key = issue.key.as_str();
        let status = self.projects[project].status.as_ref();
        let ticket: Vec<&String> = status.iter().flat_map(|s| &s.branches).filter(|b| ultira_git::branch_mentions(b, key)).collect();
        if let Some(free) = ticket.iter().find(|b| self.agent_on_branch(project, b).is_none()) {
            return ((*free).clone(), None);
        }
        if let (Some(busy), Some(status)) = (ticket.first(), status) {
            // A busy `x-2` is followed by `x-3`, not `x-2-2`.
            let stem = busy.rsplit_once('-').filter(|(stem, n)| n.parse::<u32>().is_ok() && ticket.iter().any(|b| b == stem)).map_or(busy.as_str(), |(stem, _)| stem);
            let mut n = 2;
            while status.branches.contains(&format!("{stem}-{n}")) {
                n += 1;
            }
            return (format!("{stem}-{n}"), Some((*busy).clone()));
        }
        (crate::projects::branch_name(key, &issue.summary), None)
    }

    /// A live agent in the checkout of `branch`: its worktree, or the main checkout.
    fn agent_on_branch(&self, project: usize, branch: &str) -> Option<&Agent> {
        let wt = self.projects[project].status.as_ref()?.worktree_for(branch)?;
        if wt.is_main { self.main_checkout_agents(project).into_iter().next() } else { self.agent_in_worktree(&wt.path) }
    }

    /// The first agent already on one of the ticket's branches in `project`, and that branch.
    fn agent_on_ticket(&self, project: usize, key: &str) -> Option<(&Agent, String)> {
        let status = self.projects[project].status.as_ref()?;
        status.branches.iter().filter(|b| ultira_git::branch_mentions(b, key)).find_map(|b| Some((self.agent_on_branch(project, b)?, b.clone())))
    }

    /// The first message with `branch` where it names the branch it was written for (`` `x` ``),
    /// so what you wrote around it stays.
    fn message_for(dialog: &AgentDialog, branch: &str, cx: &App) -> String {
        let text = dialog.prompt.read(cx).value().to_string();
        if dialog.named == branch { text } else { text.replace(&format!("`{}`", dialog.named), &format!("`{branch}`")) }
    }

    /// Picks the project, and the first message names the branch the agent gets there.
    fn pick_agent_project(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.agent_dialog.as_ref() else { return };
        let branch = self.agent_branch(project, &dialog.start.ticket).0;
        let text = Self::message_for(dialog, &branch, cx);
        if text != dialog.prompt.read(cx).value().as_ref() {
            dialog.prompt.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        if let Some(d) = self.agent_dialog.as_mut() {
            d.picker.project = Some(project);
            d.named = branch;
        }
    }

    /// Enter or the button: starts the agent, unless a start is running already or the filter
    /// hides the picked project.
    fn start_agent(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.agent_dialog.as_ref().filter(|d| !d.busy) else { return };
        let Some(project) = self.visible_pick(&dialog.picker, cx) else { return };
        let issue = &dialog.issue;
        let key = dialog.start.ticket.key.clone();
        let (ticket, change) = (dialog.start.ticket.clone(), self.start_change(&dialog.start));
        let p = &self.projects[project];
        let repo_path = p.path.clone();
        let (branch, from) = self.agent_branch(project, &ticket);
        let base = p.status.as_ref().and_then(|s| s.default_branch.clone());
        let prs = self.prs_for_ticket(&key).pull_requests;
        let md = brief::ticket_brief(issue, &prs.iter().collect::<Vec<_>>(), Some(&brief::Where { branch: &branch, base: base.as_deref(), repo: &p.name }));
        // Its branch may have changed since it was picked (an agent took the one it named).
        let prompt = Self::message_for(dialog, &branch, cx).trim().to_string();
        let name = format!("{key} {}", ticket.summary);
        let target = dialog.target;
        let terminal = Terminal::from_id(&self.config.agents.terminal);
        if let Some(d) = self.agent_dialog.as_mut() {
            d.busy = true;
            d.error = None;
        }
        cx.notify();
        let repo = repo_path.clone();
        self.background(
            cx,
            move || -> Result<(PathBuf, Option<ultira_git::Base>, Started), String> {
                let opened = ultira_git::agent_worktree(&repo, &branch, from.as_deref()).map_err(|e| format!("{e:#}"))?;
                let folder = opened.checkout.path().to_path_buf();
                ultira_git::exclude(&folder, &format!("{}/", brief::DIR)).map_err(|e| format!("{e:#}"))?;
                std::fs::create_dir_all(folder.join(brief::DIR)).map_err(|e| e.to_string())?;
                let brief_file = folder.join(brief::FILE);
                std::fs::write(&brief_file, md).map_err(|e| e.to_string())?;
                let start = Start { tool: Tool::Claude, folder: folder.clone(), name, prompt, brief: Some(brief_file) };
                let started = crate::sandbox::start_agent(&start, target, terminal)?;
                Ok((folder, opened.created, started))
            },
            move |this, result, cx| match result {
                Ok((folder, created, started)) => {
                    this.agent_dialog = None;
                    let created = created.map(|base| format!(" · new branch {}", crate::projects::base_note(&base))).unwrap_or_default();
                    this.toast(ToastKind::Done, match started {
                        Started::Opened => format!("Started Claude in {}{created}", crate::projects::short_home(&folder)),
                        Started::CommandCopied => "Warp opened: the start command is on your clipboard, paste it there".to_string(),
                    }, None);
                    this.refresh_projects(vec![repo_path.clone()], cx);
                    this.refresh_agents(cx);
                    this.change_ticket(ticket, change, true, cx);
                    cx.notify();
                }
                Err(err) => {
                    if let Some(d) = this.agent_dialog.as_mut() {
                        d.busy = false;
                        d.error = Some(err.into());
                    }
                    cx.notify();
                }
            },
        );
    }

    fn close_agent_dialog(&mut self, cx: &mut Context<Self>) {
        if !self.agent_dialog.as_ref().is_some_and(|d| d.busy) {
            self.agent_dialog = None;
            cx.notify();
        }
    }

    /// Another agent is on the ticket's branch already: say so, and offer to go there instead.
    fn render_occupied(&self, agent: &Agent, busy: &str, branch: &str, cx: &mut Context<Self>) -> Div {
        let target = agent.clone();
        h_flex()
            .mt_1()
            .px_3()
            .py_2()
            .gap_3()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::tint(AMBER, 0.4))
            .bg(theme::tint(AMBER, 0.08))
            .child(Icon::new(IconName::TriangleAlert).small().text_color(c(AMBER)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(14.)).font_medium().child(format!("{} {} in {busy}", agent.tool.name(), crate::cleanup::agent_doing(agent))))
                    .child(ui::faint(format!("Two agents in one checkout would edit the same files, so this one gets {branch}."))),
            )
            .child(ui::outline_button("go-to-agent", Some(IconName::Bot), "Go to agent").control().on_click(cx.listener(move |this, _, _, cx| {
                this.close_agent_dialog(cx);
                this.open_agent(&target, cx);
            })))
    }

    pub(crate) fn render_agent_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.agent_dialog.as_ref()?;
        let key = dialog.start.ticket.key.clone();
        let ticket = &dialog.start.ticket;
        let selected = self.visible_pick(&dialog.picker, cx);
        let row = |i: usize| {
            let (branch, from) = self.agent_branch(i, ticket);
            let status = self.projects[i].status.as_ref();
            // As `agent_worktree` will do it: never switching the main checkout.
            let plan = status.map(|s| s.checkout_plan(&branch, Switching::Never));
            let note = match (from, plan) {
                (Some(busy), _) => format!("new branch {branch} from {busy} · new worktree"),
                (None, Some(Plan::Current | Plan::InWorktree(_))) => format!("{branch} · checked out, reused"),
                (None, _) if status.is_some_and(|s| s.branches.contains(&branch)) => format!("{branch} · new worktree"),
                (None, _) => format!("new branch {branch} {} · new worktree", status.map(crate::details::new_branch_from).unwrap_or_default()),
            };
            let flag = self
                .agent_on_ticket(i, &key)
                .map(|(a, _)| ui::dot_pill(format!("{} {}", a.tool.name(), a.state.label().to_lowercase()), crate::agents::state_hex(a.state)).into_any_element());
            PickRow { note, tip: None, flag }
        };
        let picker = self.render_project_picker("agent-project", &dialog.picker, 6, row, |this, i, window, cx| this.pick_agent_project(i, window, cx), cx);
        let occupied = selected.and_then(|i| {
            let (agent, busy) = self.agent_on_ticket(i, &key)?;
            Some(self.render_occupied(agent, &busy, &self.agent_branch(i, ticket).0, cx))
        });
        let options = self.render_start_options("agent-option", &dialog.start, agent_start, cx);
        let target = dialog.target;
        let terminal_name = crate::agents::TERMINALS.iter().find(|(id, _)| *id == self.config.agents.terminal).map(|(_, l)| *l).unwrap_or("iTerm2");
        let seg = |id: &'static str, label: String, value: Target| {
            ui::segment(id, label, target == value).control().on_click(cx.listener(move |this, _, _, cx| {
                if let Some(d) = this.agent_dialog.as_mut() {
                    d.target = value;
                }
                cx.notify();
            }))
        };
        let how = match target {
            Target::Desktop => "Opens a new session in the Claude app with the message below; you send it.".to_string(),
            Target::Cli => format!("Opens {terminal_name} and runs claude with the ticket brief as extra system prompt; the message below is sent right away."),
        };

        Some(
            div()
                .id("agent-dialog-backdrop")
                .absolute()
                .inset_0()
                // The page underneath gets no hover, tooltips or clicks.
                .occlude()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| this.close_agent_dialog(cx)))
                .child(
                    v_flex()
                        .id("agent-dialog")
                        .w(px(560.))
                        // Never wider than the window (a high zoom, a small window).
                        .max_w(relative(0.94))
                        // A short window scrolls the form, never the buttons out of reach.
                        .max_h(relative(0.94))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            v_flex()
                                .id("agent-dialog-form")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_4()
                                .gap_4()
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .child(ui::icon_tile(IconName::Bot, theme::accent(), 40.))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(div().text_size(px(20.)).font_bold().child("Start agent"))
                                                .child(ui::muted(format!("Claude on {key}")).truncate()),
                                        )
                                        .child(ui::icon_button("close-agent-dialog", IconName::X).on_click(cx.listener(|this, _, _, cx| this.close_agent_dialog(cx)))),
                                )
                                .child(picker.children(occupied))
                                .child(
                                    v_flex()
                                        .gap_2()
                                        .child(ui::label("Start in"))
                                        .child(h_flex().child(
                                            ui::segmented().child(seg("agent-desktop", "Claude app".into(), Target::Desktop)).child(seg("agent-cli", format!("{terminal_name} (CLI)"), Target::Cli)),
                                        ))
                                        .child(ui::faint(how)),
                                )
                                // Above the message, so what changes in Jira is in view before starting.
                                .children(crate::start_work::also(options))
                                .child(v_flex().gap_2().child(ui::label("First message")).child(Textarea::new(&dialog.prompt)))
                                .child(ui::faint(format!("The ticket, its checklist, pull requests and latest comments are written to {} in the worktree (ignored by git).", brief::FILE)))
                                .when_some(dialog.error.clone(), |el, err| el.child(div().text_size(px(13.)).text_color(c(RED)).child(err))),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .p_4()
                                .gap_3()
                                .bg(c(SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .child(div().flex_1())
                                .child(ui::outline_button("cancel-agent", None, "Cancel").control().on_click(cx.listener(|this, _, _, cx| this.close_agent_dialog(cx))))
                                .child(
                                    ui::accent_button("start-agent", Some(IconName::Play), if dialog.busy { "Starting…" } else { "Start agent" })
                                        .when(dialog.busy || selected.is_none(), |el| el.opacity(0.5).cursor_default())
                                        .when(selected.is_none(), |el| el.tooltip_text("Pick a project the filter shows"))
                                        .control()
                                        .on_click(cx.listener(|this, _, _, cx| this.start_agent(cx))),
                                ),
                        )
                        .dialog("agent-dialog", &dialog.modal.panel, |this, _, cx| this.start_agent(cx), cx),
                )
                .into_any_element(),
        )
    }
}
