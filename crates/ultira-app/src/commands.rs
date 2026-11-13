//! The palette's commands (`>` lists only them): what can be done with the page's subject (the
//! open or selected ticket, pull request, project and branch, or agent), then what works
//! anywhere. Each runs the Hub method its button runs, confirm included, and shows the keys that
//! do the same on this page.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::*;
use ultira_agents::{Agent, State, Surface};
use ultira_atlassian::IssueSummary;
use ultira_forge::{PrState, Provider, PullRequest, Review};
use ultira_ide::product_name;

use crate::answer::{Answer, Purpose};
use crate::hook_setup::HookSetup;
use crate::hub::{Hub, View};
use crate::settings::SettingsSection;
use crate::shortcuts::{
    ApprovePr, CheckOutPr, CommentOnPr, CopyBranch, DeclinePr, FocusComment, MergePr, OpenBuild, OpenInBrowser, OpenInIde, OpenPrPage, OpenPrTicket, OpenSelected, PinTicket, ReadyForReview, RequestChanges, StartAgent, SwitchBranch,
    UnapprovePr,
};

pub(crate) type Run = Rc<dyn Fn(&mut Hub, &mut Window, &mut Context<Hub>)>;

pub(crate) struct Command {
    pub(crate) icon: IconName,
    pub(crate) title: String,
    pub(crate) detail: String,
    /// The keys that do the same on this page.
    pub(crate) keys: Option<String>,
    pub(crate) run: Run,
}

impl Command {
    fn new(icon: IconName, title: impl Into<String>, run: impl Fn(&mut Hub, &mut Window, &mut Context<Hub>) + 'static) -> Self {
        Command { icon, title: title.into(), detail: String::new(), keys: None, run: Rc::new(run) }
    }

    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }

    fn keys(mut self, keys: Option<String>) -> Self {
        self.keys = keys;
        self
    }
}

/// What the page is about, by name ("PAY-311", "#216"), with what can be done with it, likeliest
/// first.
pub(crate) struct Subject {
    pub(crate) name: String,
    pub(crate) commands: Vec<Command>,
}

/// The first line of `text`, cut to `chars`.
fn clip(text: &str, chars: usize) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim();
    if line.chars().count() > chars { format!("{}…", line.chars().take(chars).collect::<String>()) } else { line.to_string() }
}

impl Hub {
    /// The page's subject: the open ticket or PR, the row under the cursor, the open project and
    /// its branch under the cursor; elsewhere the ticket you're working on.
    pub(crate) fn subject(&self, cx: &App) -> Option<Subject> {
        let on_page = match self.page_id() {
            "ticket" => self.current_issue().map(|i| self.ticket_commands(&i.summary, true)),
            "home" => self.home_cursor().map(|i| self.ticket_commands(i, true)),
            "tickets" => self.ticket_cursor(cx).map(|i| self.ticket_commands(i, true)),
            "pulls" | "pr" => self.pr_target(cx).map(|pr| self.pr_commands(&pr)),
            "project" => self.selected.map(|i| self.project_commands(i, self.branch_cursor.as_deref())),
            "projects" => self.selected.filter(|i| self.visible.contains(i)).map(|i| self.project_commands(i, None)),
            "agents" => self.agent_cursor().map(|a| self.agent_commands(a)),
            _ => None,
        };
        on_page.or_else(|| self.context.as_ref().map(|t| self.ticket_commands(t, false)))
    }

    /// The keys that run `action` on this page.
    fn keys(&self, action: &dyn Action) -> Option<String> {
        crate::shortcuts::keys_for(action, self.page_id())
    }

    /// `on_page`: the page shows it, so its keys act on it (the pinned ticket elsewhere has none).
    fn ticket_commands(&self, issue: &IssueSummary, on_page: bool) -> Subject {
        let key = issue.key.clone();
        let keys = |action: &dyn Action| if on_page { self.keys(action) } else { None };
        let open = on_page && self.page_id() == "ticket";
        let mut commands = Vec::new();
        if let Some(pr) = self.merged_pr_of(&key) {
            let k = key.clone();
            commands.push(Command::new(IconName::ListChecks, format!("Wrap up {key}"), move |this, _, cx| this.wrap_up_for(k.clone(), cx)).detail(format!("#{} is merged", pr.number)));
        }
        let pinned = self.context.as_ref().is_some_and(|c| c.key == key);
        let ticket = issue.clone();
        let (icon, title, detail) = if pinned { (IconName::PinOff, format!("Stop working on {key}"), "unpin it") } else { (IconName::Pin, format!("Work on {key}"), "pin it") };
        commands.push(Command::new(icon, title, move |this, _, cx| this.set_context((!pinned).then(|| ticket.clone()), cx)).detail(detail).keys(keys(&PinTicket)));
        if open {
            commands.push(Command::new(IconName::Bot, format!("Start an agent on {key}…"), |this, window, cx| this.open_agent_dialog(window, cx)).keys(keys(&StartAgent)));
        }
        let ticket = issue.clone();
        commands.push(Command::new(IconName::GitBranchPlus, format!("Create a branch for {key}…"), move |this, window, cx| this.open_branch_dialog(ticket.clone(), None, window, cx)));
        if open {
            commands.push(Command::new(IconName::MessageSquarePlus, format!("Comment on {key}"), |this, window, cx| this.comment.update(cx, |s, cx| s.focus(window, cx))).keys(keys(&FocusComment)));
        }
        let url = self.current_issue().filter(|i| i.summary.key == key).map(|i| i.url.clone()).or_else(|| self.jira.as_ref().map(|j| j.issue_url(&key)));
        if let Some(url) = url {
            commands.push(Command::new(IconName::ExternalLink, format!("Open {key} in Jira"), move |_, _, cx| crate::sandbox::open_url(cx, &url)).keys(if open { keys(&OpenInBrowser) } else { None }));
        }
        // Then what a workflow may have many of: typing a status's name finds it.
        let moves = if open { self.status_moves() } else { Vec::new() };
        for to in moves {
            let (k, id, name) = (key.clone(), to.id.clone(), to.to.name.clone());
            commands.push(Command::new(IconName::CircleDot, format!("Move {key} to {}", to.to.name), move |this, _, cx| this.run_transition(k.clone(), id.clone(), name.clone(), cx)).detail(format!("now {}", issue.status.name)));
        }
        Subject { name: format!("{key} {}", issue.summary), commands }
    }

    fn pr_commands(&self, pr: &PullRequest) -> Subject {
        let n = pr.number;
        let act = |icon: IconName, title: String, run: fn(&mut Hub, &PullRequest, &mut Context<Hub>), action: &dyn Action| {
            let pr = pr.clone();
            Command::new(icon, title, move |this, _, cx| run(this, &pr, cx)).keys(self.keys(action))
        };
        let mut commands = Vec::new();
        if !self.pr_page_shows(&pr.identity()) {
            let id = pr.identity();
            commands.push(Command::new(IconName::Maximize2, format!("Open the page of #{n}"), move |this, _, cx| this.open_pr_page(&id, cx)).detail("its changes and timeline").keys(self.keys(&OpenPrPage)));
        }
        if pr.state == PrState::Merged {
            let merged = pr.clone();
            commands.push(Command::new(IconName::ListChecks, format!("Wrap up after #{n}"), move |this, _, cx| this.open_wrap_up(merged.clone(), cx)).detail("the ticket, the branch, its worktree"));
        }
        match self.can_unapprove(pr) {
            Ok(Review::Approved) => commands.push(act(IconName::Undo2, format!("Unapprove #{n}"), Hub::unapprove_pr, &UnapprovePr)),
            Ok(_) => commands.push(act(IconName::Undo2, format!("Withdraw your change request on #{n}"), Hub::unapprove_pr, &UnapprovePr)),
            Err(_) => {}
        }
        if self.can_approve(pr).is_ok() {
            commands.push(act(IconName::CircleCheck, format!("Approve #{n}"), Hub::approve_pr, &ApprovePr));
        }
        if self.can_request_changes(pr).is_ok() {
            commands.push(act(IconName::MessageSquareWarning, format!("Request changes on #{n}…"), Hub::request_changes_pr, &RequestChanges));
        }
        commands.push(act(IconName::MessageSquarePlus, format!("Comment on #{n}…"), Hub::comment_pr, &CommentOnPr));
        if pr.state == PrState::Draft && self.can_mark_ready(pr).is_ok() {
            commands.push(act(IconName::GitPullRequestArrow, format!("Mark #{n} ready for review"), Hub::ready_pr, &ReadyForReview));
        }
        if pr.mergeable() {
            commands.push(act(IconName::GitMerge, format!("Merge #{n}…"), Hub::merge_pr, &MergePr).detail("asks first"));
        }
        if pr.state.is_open() {
            commands.push(act(IconName::GitPullRequestClosed, format!("{} #{n}…", crate::review::decline_label(pr.provider)), Hub::decline_pr, &DeclinePr).detail("asks first"));
        }
        if self.checkout_target(pr).is_ok() {
            let detail = if self.checkout_opens_in_place(pr) { "opens where it's checked out" } else { "asks before making a new folder" };
            commands.push(act(IconName::GitBranch, format!("Check out #{n}"), Hub::checkout_pr, &CheckOutPr).detail(detail));
        }
        let url = pr.url.clone();
        commands.push(Command::new(IconName::ExternalLink, format!("Open #{n} in {}", pr.provider.label()), move |_, _, cx| crate::sandbox::open_url(cx, &url)).keys(self.keys(&OpenInBrowser)));
        if pr.build_link().is_some() {
            commands.push(act(IconName::ExternalLink, format!("Open the build of #{n}"), Hub::open_build, &OpenBuild));
        }
        if pr.source_branch.is_some() {
            commands.push(act(IconName::Copy, format!("Copy the branch name of #{n}"), Hub::copy_branch, &CopyBranch));
        }
        // The tickets it names, the first under T.
        for (i, key) in self.pr_tickets(pr).into_iter().enumerate() {
            let detail = self.loaded_tickets().filter(|t| t.key == key).last().map(|t| format!("{} · {}", t.status.name, clip(&t.summary, 50))).unwrap_or_default();
            let k = key.clone();
            commands.push(Command::new(IconName::Ticket, format!("Open ticket {key}"), move |this, _, cx| this.open_linked_ticket(&k, cx)).detail(detail).keys(if i == 0 { self.keys(&OpenPrTicket) } else { None }));
        }
        // Then the latest comments to reply to: typing a name finds them.
        let me = self.me_names();
        let comments = self.pr_comments.get(&pr.identity()).map_or(&[][..], |c| c.shown());
        for comment in comments.iter().filter(|c| !me.iter().any(|m| m.eq_ignore_ascii_case(&c.author))).take(3) {
            let (target, answered) = (pr.clone(), comment.clone());
            commands.push(Command::new(IconName::Reply, format!("Reply to {} on #{n}…", comment.author), move |this, _, cx| this.reply_to(&target, answered.clone(), cx)).detail(clip(&comment.shown(), 60)));
        }
        Subject { name: format!("#{n} {}", pr.title), commands }
    }

    /// The project's commands; with `branch` (under the project page's cursor) that branch's
    /// first.
    fn project_commands(&self, index: usize, branch: Option<&str>) -> Subject {
        let p = &self.projects[index];
        let (name, path) = (p.name.clone(), p.path.clone());
        let preferred = p.preferred.as_ref().map(|(id, _)| id.clone());
        let status = p.status.as_ref();
        let current = p.branch().map(str::to_string);
        let mut commands = Vec::new();
        if let (Some(branch), Some(status)) = (branch, status) {
            let b = branch.to_string();
            if current.as_deref() != Some(branch) {
                let to = b.clone();
                let place = self.branch_place(index, branch, false).0;
                commands.push(Command::new(IconName::ArrowRightLeft, format!("Switch {name} to {branch}"), move |this, _, cx| this.switch_branch(index, to.clone(), cx)).detail(place).keys(self.keys(&SwitchBranch)));
            }
            if let Some(ide) = &preferred {
                let to = b.clone();
                commands.push(Command::new(IconName::FolderOpen, format!("Open {branch} in {}", product_name(ide)), move |this, _, cx| this.open_branch(index, to.clone(), cx)).detail(self.branch_place(index, branch, true).0));
            }
            if status.has_unpushed(branch) {
                let to = b.clone();
                let ahead = self.to_push(index, branch);
                let what = if ahead > 0 { crate::ui::count(ahead as usize, "commit") } else { "never pushed".into() };
                commands.push(Command::new(IconName::CloudUpload, format!("Push {branch}"), move |this, _, cx| this.push_branch(index, to.clone(), cx)).detail(what));
            }
            if preferred.is_some() && status.worktree_for(branch).is_none() {
                let to = b.clone();
                commands.push(Command::new(IconName::GitFork, format!("Open {branch} in a new worktree"), move |this, _, cx| this.open_in_new_worktree(index, to.clone(), cx)).detail(format!("{name} stays as it is")));
            }
            if self.deletable_branch(index, branch) {
                let to = b.clone();
                commands.push(Command::new(IconName::Trash, format!("Delete the branch {branch}"), move |this, _, cx| this.delete_branches(index, vec![to.clone()], cx)).detail("its work is done · Undo brings it back"));
            }
        }
        if let Some(ide) = &preferred {
            let (id, at) = (ide.clone(), path.clone());
            commands.push(Command::new(IconName::FolderOpen, format!("Open {name} in {}", product_name(ide)), move |this, _, cx| this.open_in(&id, at.clone(), cx)).keys(self.keys(&OpenInIde)));
        }
        let at = path.clone();
        commands.push(Command::new(IconName::CloudDownload, format!("Fetch {name}"), move |this, _, cx| this.sync_project(at.clone(), false, cx)));
        let tracked = status.and_then(|s| s.branch.as_ref().filter(|b| s.branch_info.get(*b).is_some_and(|i| i.has_upstream && !i.upstream_gone)));
        if let Some(on) = tracked.filter(|_| !self.main_checkout_busy(index)) {
            let at = path.clone();
            commands.push(Command::new(IconName::ArrowDownToLine, format!("Pull {on} in {name}"), move |this, _, cx| this.sync_project(at.clone(), true, cx)).detail("fast-forward only"));
        }
        // Then what's there many of: typing an IDE's or a branch's name finds it.
        let others = p.ides.iter().map(|s| s.ide_id.clone()).chain(p.other_ides.iter().cloned()).filter(|id| Some(id) != preferred.as_ref());
        for ide in others {
            let at = path.clone();
            let title = format!("Open {name} in {}", product_name(&ide));
            commands.push(Command::new(IconName::AppWindow, title, move |this, _, cx| this.open_once(&ide, at.clone(), cx)).detail("just this once"));
        }
        for other in status.iter().flat_map(|s| &s.branches).filter(|b| Some(b.as_str()) != branch && Some(*b) != current.as_ref()) {
            let to = other.clone();
            commands.push(Command::new(IconName::ArrowRightLeft, format!("Switch {name} to {other}"), move |this, _, cx| this.switch_branch(index, to.clone(), cx)).detail(self.branch_place(index, other, false).0));
        }
        let subject = match branch {
            Some(branch) => format!("{name} · {branch}"),
            None => name,
        };
        Subject { name: subject, commands }
    }

    fn agent_commands(&self, agent: &Agent) -> Subject {
        let id = agent.session_id.clone();
        let title = agent.title();
        let cli = agent.surface == Surface::Cli && agent.state != State::Done;
        let mut commands = Vec::new();
        if let Some(ask) = self.current_ask(&id).filter(|_| agent.state == State::NeedsInput) {
            let (step, ask_id) = (ask.step(), ask.id);
            let session = id.clone();
            commands.push(Command::new(IconName::Check, format!("Allow once: {step}"), move |this, _, cx| this.answer_agent(&session, Answer::Allow(ask_id), cx)));
            let session = id.clone();
            commands.push(Command::new(IconName::X, format!("Deny: {step}"), move |this, _, cx| this.answer_agent(&session, Answer::Deny(ask_id, None), cx)));
            let target = agent.clone();
            commands.push(Command::new(IconName::MessageSquareReply, "Deny and say why…", move |this, window, cx| this.open_answer_box(&target, Purpose::DenyNote(ask_id), window, cx)));
        }
        if cli && agent.state == State::YourTurn {
            let target = agent.clone();
            commands.push(Command::new(IconName::Reply, "Reply…", move |this, window, cx| this.open_answer_box(&target, Purpose::Reply, window, cx)).detail("Ultira types it into its terminal tab"));
        }
        let target = agent.clone();
        match self.jump(agent) {
            Some(jump) => {
                let (icon, _, what) = self.jump_words(agent, &jump);
                commands.push(Command::new(icon, what, move |this, _, cx| this.open_agent(&target, cx)).keys(self.keys(&OpenSelected)));
            }
            None => commands.push(Command::new(IconName::FileDiff, "Show what it left", move |this, _, cx| this.open_agent(&target, cx)).keys(self.keys(&OpenSelected))),
        }
        if cli && agent.status == "busy" {
            let session = id.clone();
            commands.push(Command::new(IconName::CirclePause, "Interrupt", move |this, _, cx| this.answer_agent(&session, Answer::Interrupt, cx)).detail("presses Esc in its tab"));
        }
        if cli && agent.state == State::Stalled {
            let target = agent.clone();
            commands.push(Command::new(IconName::MessageSquareReply, "Nudge…", move |this, window, cx| this.open_answer_box(&target, Purpose::Nudge, window, cx)));
        }
        if cli {
            let target = agent.clone();
            commands.push(Command::new(IconName::CircleStop, "Stop the session…", move |this, _, cx| this.confirm_stop(&target, cx)).detail("asks first"));
        }
        Subject { name: title, commands }
    }

    /// What works anywhere: the shortcut table's own, then each Settings page, the projects'
    /// bulk git, and setting up what isn't yet.
    pub(crate) fn global_commands(&self) -> Vec<Command> {
        let mut commands: Vec<Command> = crate::shortcuts::palette_actions(self.page_id())
            .into_iter()
            // Without a ticket there is no Ticket tab to go to: the key does nothing then.
            .filter(|(_, _, action)| self.pr_ticket().is_some() || !action.as_any().is::<crate::shortcuts::TabTicket>())
            .map(|(label, keys, action)| Command::new(IconName::Zap, label, move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx)).keys(Some(keys)))
            .collect();
        commands.push(Command::new(IconName::FolderGit2, "Go to Agents › Worktrees", |this, _, cx| this.show_worktrees(cx)));
        let all: Vec<usize> = (0..self.projects.len()).collect();
        if !all.is_empty() && !self.bulk_running() {
            let projects = all.clone();
            commands.push(Command::new(IconName::CloudDownload, "Fetch all projects", move |this, _, cx| this.fetch_all(&projects, cx)).detail("no checkout changes"));
            let projects = all.clone();
            commands.push(Command::new(IconName::ArrowDownToLine, "Pull all projects", move |this, _, cx| this.pull_all(&projects, cx)).detail("fast-forward only, where nothing is in the way"));
            if all.iter().any(|&i| self.needs_cleanup(i)) {
                let projects = all.clone();
                commands.push(Command::new(IconName::BrushCleaning, "Clean up everywhere…", move |this, _, cx| this.ask_branch_cleanup(&projects, cx)).detail("merged branches · asks first"));
            }
        }
        if !self.scanning {
            commands.push(Command::new(IconName::RefreshCw, "Rescan projects", |this, _, cx| this.rescan(cx)).detail("finds new, moved and hidden ones"));
        }
        if !matches!(self.answering.hook, Some(HookSetup::On)) {
            commands.push(settings_command(IconName::ShieldCheck, "Answer agents from Ultira…", SettingsSection::Agents).detail("Settings › AI agents shows what it adds first"));
        }
        for section in SettingsSection::ALL {
            let provider = match section {
                SettingsSection::Jira => Some(self.jira.is_some()),
                SettingsSection::BitbucketCloud => Some(self.forges.supports(Provider::BitbucketCloud)),
                SettingsSection::BitbucketServer => Some(self.forges.supports(Provider::BitbucketServer)),
                SettingsSection::GitHub => Some(self.forges.supports(Provider::GitHub)),
                _ => None,
            };
            commands.push(match provider {
                Some(false) => settings_command(IconName::Plug, format!("Connect {}…", section.label()), section).detail(format!("Settings › {}", section.label())),
                _ => settings_command(IconName::Settings, format!("Open Settings › {}", section.label()), section),
            });
        }
        commands
    }
}

fn settings_command(icon: IconName, title: impl Into<String>, section: SettingsSection) -> Command {
    Command::new(icon, title, move |this, _, cx| {
        this.settings_section = section;
        this.go_to(View::Settings, cx);
    })
}
