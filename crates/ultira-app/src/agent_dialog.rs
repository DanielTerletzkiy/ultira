//! "Start agent" modal: pick the project, get (or create) the ticket's worktree, write the
//! ticket brief into it, and start the agent there — in its desktop app or a terminal.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_agents::{Start, Started, Target, Terminal, Tool};

use crate::brief;
use crate::hub::Hub;
use crate::theme::{self, BORDER, CARD, GREEN, RED, SIDEBAR, TEXT_FAINT, TEXT_MUTED, c};
use crate::ui;

const LIST_ROWS: usize = 6;

pub struct AgentDialog {
    key: String,
    project: Option<usize>,
    target: Target,
    filter: Entity<InputState>,
    prompt: Entity<TextareaState>,
    pub(crate) busy: bool,
    error: Option<SharedString>,
    _filter_changes: Subscription,
}

impl Hub {
    pub(crate) fn open_agent_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(issue) = self.current_issue() else { return };
        let key = issue.summary.key.clone();
        // Preselect the project that already has a branch for the ticket, else the last used one.
        let project = self.agent_candidates(&key, "").first().copied();
        let branch = project.map(|i| self.agent_branch(i, &key)).unwrap_or_default();
        let prompt = brief::prompt(issue, &branch);
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter projects"));
        let changes = cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.agent_dialog = Some(AgentDialog {
            key,
            project,
            target: Target::from_id(&self.config.agents.launch),
            filter,
            prompt: cx.new(|cx| TextareaState::new(window, cx).rows(4).default_value(prompt)),
            busy: false,
            error: None,
            _filter_changes: changes,
        });
        cx.notify();
    }

    /// Projects to offer: those with a branch for the ticket first, then by last use.
    fn agent_candidates(&self, key: &str, filter: &str) -> Vec<usize> {
        let filter = filter.trim().to_lowercase();
        let mut list: Vec<usize> = (0..self.projects.len())
            .filter(|&i| self.projects[i].status.is_some())
            .filter(|&i| filter.is_empty() || self.projects[i].name.to_lowercase().contains(&filter))
            .collect();
        list.sort_by_key(|&i| (!self.projects[i].has_branch_for(key), std::cmp::Reverse(self.projects[i].last_used)));
        list
    }

    /// The branch an agent gets in `project`: the ticket's existing branch, else a new one.
    fn agent_branch(&self, project: usize, key: &str) -> String {
        let p = &self.projects[project];
        p.status
            .as_ref()
            .and_then(|s| s.branches.iter().find(|b| ultira_git::branch_mentions(b, key)).cloned())
            .unwrap_or_else(|| {
                let summary = self.current_issue().map(|i| i.summary.summary.clone()).unwrap_or_default();
                crate::projects::branch_name(key, &summary)
            })
    }

    fn start_agent(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.agent_dialog.as_ref() else { return };
        let (Some(project), Some(issue)) = (dialog.project, self.current_issue()) else { return };
        let key = dialog.key.clone();
        let p = &self.projects[project];
        let repo_path = p.path.clone();
        let branch = self.agent_branch(project, &key);
        let base = p.status.as_ref().and_then(|s| s.default_branch.clone());
        let prs = self.prs_for_ticket(&key).pull_requests;
        let md = brief::ticket_brief(issue, &prs.iter().collect::<Vec<_>>(), Some(&brief::Where { branch: &branch, base: base.as_deref(), repo: &p.name }));
        let prompt = dialog.prompt.read(cx).value().trim().to_string();
        let name = format!("{key} {}", issue.summary.summary);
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
            move || -> Result<(PathBuf, Started), String> {
                let checkout = ultira_git::agent_worktree(&repo, &branch).map_err(|e| format!("{e:#}"))?;
                let folder = checkout.path().to_path_buf();
                ultira_git::exclude(&folder, &format!("{}/", brief::DIR)).map_err(|e| format!("{e:#}"))?;
                std::fs::create_dir_all(folder.join(brief::DIR)).map_err(|e| e.to_string())?;
                let brief_file = folder.join(brief::FILE);
                std::fs::write(&brief_file, md).map_err(|e| e.to_string())?;
                let start = Start { tool: Tool::Claude, folder: folder.clone(), name, prompt, brief: Some(brief_file) };
                let started = crate::sandbox::start_agent(&start, target, terminal)?;
                Ok((folder, started))
            },
            move |this, result, cx| match result {
                Ok((folder, started)) => {
                    this.agent_dialog = None;
                    this.set_message(match started {
                        Started::Opened => format!("Started Claude in {}", crate::projects::short_home(&folder)),
                        Started::CommandCopied => "Warp opened — the start command is on your clipboard, paste it".to_string(),
                    });
                    this.refresh_projects(vec![repo_path.clone()], cx);
                    this.refresh_agents(cx);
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

    pub(crate) fn render_agent_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.agent_dialog.as_ref()?;
        let key = dialog.key.clone();
        let candidates = self.agent_candidates(&key, &dialog.filter.read(cx).value());
        let selected = dialog.project;
        let rows: Vec<AnyElement> = candidates
            .iter()
            .take(LIST_ROWS)
            .map(|&i| {
                let p = &self.projects[i];
                let has_branch = p.has_branch_for(&key);
                let branch = self.agent_branch(i, &key);
                // As `agent_worktree` will do it: never switching the main checkout.
                let reused = p.status.as_ref().is_some_and(|s| matches!(s.checkout_plan(&branch, true), ultira_git::Plan::Current | ultira_git::Plan::InWorktree(_)));
                let note = match (has_branch, reused) {
                    (true, true) => format!("{branch} · checked out, reused"),
                    (true, false) => format!("{branch} · new worktree"),
                    (false, _) => format!("new branch {branch} · new worktree"),
                };
                ui::table_row(("agent-project", i), selected == Some(i))
                    .min_h(px(48.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(d) = this.agent_dialog.as_mut() {
                            d.project = Some(i);
                        }
                        cx.notify();
                    }))
                    .child(crate::projects::project_tile(p, 28.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(15.)).font_medium().truncate().child(p.name.clone()))
                            .child(div().text_size(px(13.)).text_color(c(TEXT_FAINT)).truncate().child(note)),
                    )
                    .when(selected == Some(i), |el| el.child(Icon::new(IconName::Check).small().text_color(c(GREEN))))
                    .into_any_element()
            })
            .collect();
        let more = candidates.len().saturating_sub(LIST_ROWS);
        let target = dialog.target;
        let terminal_name = crate::agents::TERMINALS.iter().find(|(id, _)| *id == self.config.agents.terminal).map(|(_, l)| *l).unwrap_or("iTerm2");
        let seg = |id: &'static str, label: String, value: Target| {
            ui::segment(id, label, target == value).on_click(cx.listener(move |this, _, _, cx| {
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
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| this.close_agent_dialog(cx)))
                .child(
                    v_flex()
                        .id("agent-dialog")
                        .w(px(560.))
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
                                .child(
                                    v_flex()
                                        .gap_2()
                                        .child(ui::label("Project"))
                                        .child(Input::new(&dialog.filter).small().prefix(Icon::new(IconName::Search).small().text_color(c(TEXT_MUTED))))
                                        .child(v_flex().children(rows))
                                        .when(candidates.is_empty(), |el| el.child(ui::faint("No project matches.")))
                                        .when(more > 0, |el| el.child(ui::faint(format!("+{more} more — filter to find them")))),
                                )
                                .child(
                                    v_flex()
                                        .gap_2()
                                        .child(ui::label("Start in"))
                                        .child(h_flex().child(
                                            ui::segmented().child(seg("agent-desktop", "Claude app".into(), Target::Desktop)).child(seg("agent-cli", format!("{terminal_name} (CLI)"), Target::Cli)),
                                        ))
                                        .child(ui::faint(how)),
                                )
                                .child(v_flex().gap_2().child(ui::label("First message")).child(Textarea::new(&dialog.prompt)))
                                .child(ui::faint(format!("The ticket, its checklist, pull requests and latest comments are written to {} in the worktree (ignored by git).", brief::FILE)))
                                .when_some(dialog.error.clone(), |el, err| el.child(div().text_size(px(13.)).text_color(c(RED)).child(err))),
                        )
                        .child(
                            h_flex()
                                .p_4()
                                .gap_3()
                                .bg(c(SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .child(div().flex_1())
                                .child(ui::outline_button("cancel-agent", None, "Cancel").on_click(cx.listener(|this, _, _, cx| this.close_agent_dialog(cx))))
                                .child(
                                    ui::accent_button("start-agent", Some(IconName::Play), if dialog.busy { "Starting…" } else { "Start agent" })
                                        .when(dialog.busy || selected.is_none(), |el| el.opacity(0.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if this.agent_dialog.as_ref().is_some_and(|d| !d.busy && d.project.is_some()) {
                                                this.start_agent(cx);
                                            }
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
