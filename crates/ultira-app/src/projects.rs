//! Projects: a table of every local repository and a project page with IDE launchers, the
//! ticket-context action, worktrees and branches.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_git::{Base, Checkout, NewWorktreeReason, Plan, RepoStatus, Switching};
use ultira_ide::{product_name, short_label};

use crate::confirm::Confirm;
use crate::hub::{Hub, ProjectFilter, ProjectSort};
use crate::scan;
use crate::shell::{page_body, page_header};
use crate::theme::{self, AMBER, BLUE, BORDER, GREEN, TEXT_FAINT, TEXT_MUTED, VIOLET, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

/// What runs once a branch is on disk (Create branch's Jira changes).
pub(crate) type AfterCheckout = Box<dyn FnOnce(&mut Hub, &mut Context<Hub>)>;

/// How [`Hub::checkout`] gets a branch onto disk.
#[derive(Clone, Copy)]
enum Way {
    /// As [`RepoStatus::checkout_plan`] says.
    Plan(Switching),
    /// A switch, or the branch where it already is, as the plan the user saw said. Should git
    /// now want a new worktree (changes the watcher hadn't caught yet), nothing happens and the
    /// user is asked after all.
    Switch(Switching),
    /// Stash the main checkout's changes and switch it.
    Stash,
    /// A new worktree, asked for by name: the main checkout stays as it is.
    Worktree,
}

impl Hub {
    pub(crate) fn open_in(&mut self, ide_id: &str, path: PathBuf, cx: &mut Context<Self>) {
        match self.launch_ide(ide_id, &path) {
            Some(Ok(ide)) => self.toast(ToastKind::Info, format!("Opening {} in {ide}", short_home(&path)), None),
            Some(Err(err)) => self.toast(ToastKind::Failed, err, None),
            None => {}
        }
        // "Last used" just changed.
        self.apply_filter(cx);
    }

    /// Opens `path` in the IDE: its name, or why it didn't open. `None` for an unknown IDE.
    pub(crate) fn launch_ide(&mut self, ide_id: &str, path: &Path) -> Option<Result<String, String>> {
        let ide = self.catalog.ide(ide_id).cloned()?;
        Some(match crate::sandbox::open_in_ide(&ide, path) {
            Ok(()) => {
                self.count_open(path, &ide.id);
                Ok(ide.name)
            }
            Err(err) => Err(format!("Couldn't open {} in {}: {err:#}", short_home(path), ide.name)),
        })
    }

    /// Gets `branch` onto disk (switch, existing worktree or new worktree) and opens it in the IDE.
    pub(crate) fn open_branch(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        self.get_branch(index, branch, true, None, cx);
    }

    /// Gets `branch` onto disk like [`Hub::open_branch`], without opening an IDE.
    pub(crate) fn switch_branch(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        self.get_branch(index, branch, false, None, cx);
    }

    /// Where the main checkout can't simply switch, it asks first and never makes a folder
    /// nobody asked for: stash the changes and switch, take untracked files along, or open the
    /// branch in a new worktree. `then` runs once the branch is on disk.
    pub(crate) fn get_branch(&mut self, index: usize, branch: String, open: bool, then: Option<AfterCheckout>, cx: &mut Context<Self>) {
        let Some(p) = self.projects.get(index) else { return };
        let Some(status) = p.status.as_ref() else { return };
        let reason = match status.checkout_plan(&branch, self.switching(index)) {
            // An agent works there, whatever else: its files never change under it.
            Plan::NewWorktree(_) if self.switching(index) == Switching::Never => NewWorktreeReason::MainCheckoutBusy,
            Plan::NewWorktree(reason) => reason,
            _ => return self.checkout(index, branch, Way::Switch(self.switching(index)), open, then, cx),
        };
        let (path, name) = (p.path.clone(), p.name.clone());
        let current = p.branch().unwrap_or("a detached HEAD").to_string();
        let in_ide = p.preferred.as_ref().map(|(id, _)| format!(" in {}", product_name(id))).unwrap_or_default();
        let worktree_note = format!("New worktree leaves {name} on {current} as it is and opens {branch} next to it{in_ide}.");
        let about = format!("switch {} {branch}", p.path.display());
        let (then, target) = (Rc::new(Cell::new(then)), branch.clone());
        let way = move |way: Way| {
            let (path, branch, then) = (path.clone(), target.clone(), then.clone());
            move |this: &mut Hub, cx: &mut Context<Hub>| {
                // By path: a rescan meanwhile may have moved the project.
                let Some(index) = this.projects.iter().position(|p| p.path == path) else { return };
                // An agent may have started in the main checkout while the question was open.
                let way = match way {
                    Way::Plan(_) | Way::Stash if this.switching(index) == Switching::Never => Way::Plan(Switching::Never),
                    Way::Switch(_) if this.switching(index) == Switching::Never => Way::Switch(Switching::Never),
                    way => way,
                };
                this.checkout(index, branch, way, open, then.take(), cx);
            }
        };
        let ask = match reason {
            // A stash waits on the branch it was made on; a detached HEAD has none to come back to.
            NewWorktreeReason::LocalChanges if p.branch().is_some() => {
                let files = ui::count(status.dirty_files, "changed file");
                Confirm::new(about, IconName::TriangleAlert, AMBER, format!("Switch {name} to {branch}?"), format!("{files} on {current}, not committed"), "New worktree")
                    .note(format!("Stash and switch puts them aside on {current}: switch back to {current} and Ultira offers to bring them back. {worktree_note}"))
                    .alternative("Stash and switch", way(Way::Stash))
            }
            NewWorktreeReason::UntrackedFiles(n) => {
                let files = ui::count(n, "untracked file");
                Confirm::new(about, IconName::TriangleAlert, AMBER, format!("Take {files} to {branch}?"), format!("{name} · on {current}"), "New worktree")
                    .note(format!("Git keeps untracked files when it switches branches, so they would show up on {branch} as if they belonged there. {worktree_note}"))
                    .alternative("Switch anyway", way(Way::Switch(Switching::CarryUntracked)))
            }
            reason => Confirm::new(about, IconName::FolderGit2, AMBER, format!("Open {branch} in a new worktree?"), format!("{}.", self.worktree_reason(index, reason)), "New worktree")
                .note(worktree_note),
        };
        self.ask(ask.run(way(Way::Plan(Switching::IfClean))), cx);
    }

    /// Opens `branch` in a new worktree and the project's IDE, though the main checkout could
    /// switch to it.
    pub(crate) fn open_in_new_worktree(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        self.checkout(index, branch, Way::Worktree, true, None, cx);
    }

    /// How far opening a branch may change the project's main checkout.
    pub(crate) fn switching(&self, index: usize) -> Switching {
        if self.main_checkout_busy(index) { Switching::Never } else { Switching::IfClean }
    }

    /// Gets `branch` onto disk. A new worktree always opens in the project's IDE (you can't
    /// switch to it otherwise); with `open`, so does the branch wherever it is.
    fn checkout(&mut self, index: usize, branch: String, way: Way, open: bool, then: Option<AfterCheckout>, cx: &mut Context<Self>) {
        let Some(project) = self.projects.get(index) else { return };
        let ide_id = project.preferred.as_ref().map(|(id, _)| id.clone());
        if open && ide_id.is_none() {
            return;
        }
        let from = project.branch().map(str::to_string);
        let (repo, name) = (project.path.clone(), project.name.clone());
        let catalog = self.catalog.clone();
        let busy = format!("Preparing {branch}…");
        self.set_message(busy.clone());
        let (work_branch, work_repo) = (branch.clone(), repo.clone());
        self.background(
            cx,
            move || {
                let result = match way {
                    Way::Plan(switching) => Some(ultira_git::checkout_branch(&work_repo, &work_branch, switching, None)),
                    Way::Switch(switching) => match ultira_git::status(&work_repo) {
                        Ok(now) if matches!(now.checkout_plan(&work_branch, switching), Plan::NewWorktree(_)) => None,
                        _ => Some(ultira_git::checkout_branch(&work_repo, &work_branch, switching, None)),
                    },
                    Way::Stash => Some(ultira_git::stash_and_switch(&work_repo, &work_branch)),
                    Way::Worktree => Some(ultira_git::checkout_branch(&work_repo, &work_branch, Switching::Never, None)),
                };
                // Changes stashed when you left this branch wait for you here.
                let waiting = result.as_ref().and_then(|r| r.as_ref().ok()).is_some_and(|o| matches!(o.checkout, Checkout::Switched(_))).then(|| ultira_git::left_stash(&work_repo, &work_branch)).flatten();
                (result, waiting, scan::project(&catalog, &work_repo))
            },
            move |this, (result, waiting, refreshed), cx| {
                this.settle_message(&busy);
                // By path: a rescan meanwhile (a folder hidden or added) moves the projects around.
                let at = this.projects.iter().position(|p| p.path == repo);
                let Some(result) = result else {
                    // The checkout changed since the user looked: ask about it as it is now.
                    this.put_project(refreshed);
                    this.apply_filter(cx);
                    if let Some(at) = this.projects.iter().position(|p| p.path == repo) {
                        this.get_branch(at, branch, open, then, cx);
                    }
                    return;
                };
                // Described before the refresh: the reason is about the checkout as it was.
                let result = result.map(|opened| {
                    let how = match &opened.checkout {
                        Checkout::AlreadyThere(path) if *path != repo => format!("already checked out in {}", short_home(path)),
                        Checkout::AlreadyThere(_) => "already checked out".to_string(),
                        Checkout::Switched(_) if matches!(way, Way::Stash) => {
                            format!("switched · your changes on {} are stashed until you switch back", from.as_deref().unwrap_or("the branch you left"))
                        }
                        Checkout::Switched(_) => "switched".to_string(),
                        Checkout::NewWorktree(path, _) if matches!(way, Way::Worktree) => format!("new worktree {}", short_home(path)),
                        Checkout::NewWorktree(path, reason) => match at {
                            Some(at) => format!("new worktree {}, as {}", short_home(path), this.worktree_reason(at, *reason)),
                            None => format!("new worktree {}", short_home(path)),
                        },
                    };
                    (opened, how)
                });
                this.put_project(refreshed);
                this.apply_filter(cx);
                match result {
                    Ok((opened, how)) => {
                        let created = opened.created.map(|base| format!(" · new branch {}", base_note(&base))).unwrap_or_default();
                        let launch = open || matches!(opened.checkout, Checkout::NewWorktree(..));
                        match ide_id.filter(|_| launch).and_then(|ide| this.launch_ide(&ide, opened.checkout.path())) {
                            Some(Err(err)) => this.toast_about(&name, ToastKind::Failed, format!("{branch}: {how}{created}. {err}"), None),
                            ide => {
                                let opening = ide.and_then(Result::ok).map(|ide| format!(" · opening in {ide}")).unwrap_or_default();
                                this.toast_about(&name, ToastKind::Done, format!("{branch}: {how}{created}{opening}"), None);
                            }
                        }
                        if let Some(stash) = waiting {
                            let (to, on) = (repo.clone(), branch.clone());
                            let restore = ToastAction::new("Restore", move |this, cx| this.restore_stash(to.clone(), on.clone(), stash.clone(), cx));
                            this.toast_about(&name, ToastKind::Info, format!("The changes you stashed when you left {branch} are waiting"), Some(restore));
                        }
                        if let Some(then) = then {
                            then(this, cx);
                        }
                    }
                    Err(err) => this.toast_about(&name, ToastKind::Failed, format!("Couldn't {} {branch}: {err:#}", if open { "open" } else { "check out" }), None),
                }
            },
        );
    }

    /// Puts changes [`ultira_git::stash_and_switch`] stashed on `branch` back into the main
    /// checkout, if it's still on `branch` (the toast may be clicked after another switch).
    fn restore_stash(&mut self, repo: PathBuf, branch: String, stash: String, cx: &mut Context<Self>) {
        let (catalog, on, name) = (self.catalog.clone(), branch.clone(), self.project_name(&repo));
        self.background(
            cx,
            move || (ultira_git::restore_stash(&repo, &stash, &on), scan::project(&catalog, &repo)),
            move |this, (result, refreshed), cx| {
                this.put_project(refreshed);
                this.apply_filter(cx);
                match result {
                    Ok(()) => this.toast_about(&name, ToastKind::Done, format!("Your changes on {branch} are back"), None),
                    Err(err) => this.toast_about(&name, ToastKind::Failed, format!("Couldn't bring back your changes on {branch}, they stay stashed: {err:#}"), None),
                }
            },
        );
    }

    /// Pushes `branch` to origin, then re-reads the project and its PRs.
    pub(crate) fn push_branch(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        let Some(project) = self.projects.get(index) else { return };
        let (repo, name) = (project.path.clone(), project.name.clone());
        let catalog = self.catalog.clone();
        let busy = format!("Pushing {branch}…");
        self.set_message(busy.clone());
        let work_branch = branch.clone();
        self.background(
            cx,
            move || (ultira_git::push(&repo, &work_branch), scan::project(&catalog, &repo)),
            move |this, (result, refreshed), cx| {
                this.settle_message(&busy);
                this.put_project(refreshed);
                this.apply_filter(cx);
                match result {
                    Ok(()) => this.toast_about(&name, ToastKind::Done, format!("Pushed {branch}"), None),
                    Err(err) => this.toast_about(&name, ToastKind::Failed, format!("Couldn't push {branch}: {err:#}"), None),
                }
                this.load_pr_overview(cx);
                this.load_prs(cx);
            },
        );
    }

    /// A project's ⋯ menu, and a project row's right-click menu: what else there is to do with
    /// the repository besides opening it in an IDE.
    fn project_menu(&self, index: usize, cx: &mut Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let hub = cx.entity().downgrade();
        let path = self.projects[index].path.clone();
        let status = self.projects[index].status.as_ref();
        let tracked = status.and_then(|s| s.branch.as_ref().filter(|b| s.branch_info.get(*b).is_some_and(|i| i.has_upstream && !i.upstream_gone)));
        // An agent working in the main checkout must not have files change under it.
        let pull = match tracked {
            _ if self.main_checkout_busy(index) => Err("Pull (an agent works in this checkout)"),
            Some(branch) => Ok(format!("Pull {branch} (fast-forward only)")),
            None => Err("Pull (the branch tracks nothing on origin)"),
        };
        let project = &self.projects[index];
        let preferred = project.preferred.as_ref().map(|(id, _)| id.clone());
        // Suited ones first, then every other installed IDE.
        let others: Vec<String> = project.ides.iter().map(|s| s.ide_id.clone()).chain(project.other_ides.iter().cloned()).filter(|id| Some(id) != preferred.as_ref()).collect();
        move |menu, window, cx| {
            let item = |label: SharedString, icon: IconName, run: fn(&mut Hub, PathBuf, &mut Context<Hub>)| {
                let (hub, path) = (hub.clone(), path.clone());
                PopupMenuItem::new(label).icon(icon).on_click(move |_, _, cx| {
                    hub.update(cx, |this, cx| run(this, path.clone(), cx)).ok();
                })
            };
            let menu = match &preferred {
                Some(id) => {
                    let (hub, path, id) = (hub.clone(), path.clone(), id.clone());
                    menu.item(PopupMenuItem::new(format!("Open in {}", product_name(&id))).icon(IconName::FolderOpen).on_click(move |_, _, cx| {
                        hub.update(cx, |this, cx| this.open_in(&id, path.clone(), cx)).ok();
                    }))
                }
                None => menu,
            };
            let menu = if others.is_empty() {
                menu
            } else {
                let (hub, path, others, preferred) = (hub.clone(), path.clone(), others.clone(), preferred.clone());
                menu.submenu_with_icon(Some(Icon::new(IconName::AppWindow)), "Open in…", window, cx, move |menu, _, _| {
                    let menu = match &preferred {
                        Some(id) => menu.label(format!("Just this once: it keeps opening in {}", product_name(id))).separator(),
                        None => menu,
                    };
                    others.iter().fold(menu, |menu, id| {
                        let (hub, path, id) = (hub.clone(), path.clone(), id.clone());
                        menu.item(PopupMenuItem::new(product_name(&id).to_string()).on_click(move |_, _, cx| {
                            hub.update(cx, |this, cx| this.open_once(&id, path.clone(), cx)).ok();
                        }))
                    })
                })
            };
            menu.separator()
                .item(item("Reveal in Finder".into(), IconName::FolderSearch, |this, path, cx| {
                    crate::sandbox::reveal(cx, &path);
                    this.count_visit(&path);
                    this.apply_filter(cx);
                }))
                .item(item("Open in Terminal".into(), IconName::SquareTerminal, Hub::terminal_in))
                .item(item("Copy path".into(), IconName::Copy, |this, path, cx| {
                    crate::sandbox::copy(cx, path.display().to_string());
                    this.toast(ToastKind::Info, format!("Copied {}", short_home(&path)), None);
                }))
                .separator()
                .item(item("Fetch origin".into(), IconName::CloudDownload, |this, path, cx| this.sync_project(path, false, cx)))
                .item(match &pull {
                    Ok(label) => item(label.clone().into(), IconName::ArrowDownToLine, |this, path, cx| this.sync_project(path, true, cx)),
                    Err(why) => PopupMenuItem::new(*why).icon(IconName::ArrowDownToLine).disabled(true),
                })
                .separator()
                .item(item("Hide from Ultira".into(), IconName::EyeOff, |this, path, cx| this.set_hidden(path, true, cx)))
        }
    }

    /// Opens the project in another IDE this once: Ultira doesn't count it as the IDE used
    /// last, so the project keeps opening where it did.
    pub(crate) fn open_once(&mut self, ide_id: &str, path: PathBuf, cx: &mut Context<Self>) {
        let Some(ide) = self.catalog.ide(ide_id).cloned() else { return };
        match crate::sandbox::open_in_ide(&ide, &path) {
            Ok(()) => {
                self.toast(ToastKind::Info, format!("Opening {} in {} this once", short_home(&path), ide.name), None);
                // Used all the same, though its IDE stays the one it keeps opening in.
                self.count_visit(&path);
            }
            Err(err) => self.toast(ToastKind::Failed, format!("Couldn't open {} in {}: {err:#}", short_home(&path), ide.name), None),
        }
        self.apply_filter(cx);
    }

    /// Opens a window of the terminal from Settings › Agents in the project's folder.
    fn terminal_in(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let id = self.config.agents.terminal.clone();
        let terminal = ultira_agents::Terminal::from_id(&id);
        let app = crate::agents::TERMINALS.iter().find(|(t, _)| *t == id).map_or("iTerm2", |(_, label)| label);
        let shown = short_home(&path);
        let opened = path.clone();
        self.background(cx, move || crate::sandbox::open_terminal(terminal, &path), move |this, result, cx| match result {
            Ok(()) => {
                this.toast(ToastKind::Info, format!("Opening {shown} in {app}"), None);
                this.count_visit(&opened);
                this.apply_filter(cx);
            }
            Err(err) => this.toast(ToastKind::Failed, format!("Couldn't open {app}: {err}"), None),
        });
    }

    /// Fetches origin, or pulls (fetch, then fast-forward only), then says where the checked-out
    /// branch stands.
    pub(crate) fn sync_project(&mut self, path: PathBuf, pull: bool, cx: &mut Context<Self>) {
        let Some(name) = self.projects.iter().find(|p| p.path == path).map(|p| p.name.clone()) else { return };
        let busy = format!("{} {name}…", if pull { "Pulling" } else { "Fetching" });
        self.set_message(busy.clone());
        let catalog = self.catalog.clone();
        self.background(
            cx,
            move || {
                let result = if pull { ultira_git::pull(&path).map(Some) } else { ultira_git::fetch(&path).map(|()| None) };
                (result.map_err(|e| format!("{e:#}")), scan::project(&catalog, &path))
            },
            move |this, (result, fresh), cx| {
                this.settle_message(&busy);
                let status = fresh.status.clone().unwrap_or_default();
                let branch = status.branch.as_deref().unwrap_or("HEAD");
                match result {
                    Ok(Some(0)) => this.toast_about(&name, ToastKind::Done, format!("{branch} was up to date"), None),
                    Ok(Some(n)) => this.toast_about(&name, ToastKind::Done, format!("Pulled {} into {branch}", ui::count(n as usize, "commit")), None),
                    Ok(None) => this.toast_about(&name, ToastKind::Done, format!("Fetched origin · {}", standing(&status)), None),
                    Err(err) => this.toast_about(&name, ToastKind::Failed, format!("Couldn't {}: {err}", if pull { "pull" } else { "fetch" }), None),
                }
                this.put_project(fresh);
                this.apply_filter(cx);
            },
        );
    }

    /// The name of the project at `repo`, for saying which one a result is about.
    pub(crate) fn project_name(&self, repo: &Path) -> String {
        self.projects.iter().find(|p| p.path == repo).map_or_else(|| short_home(repo), |p| p.name.clone())
    }

    pub(crate) fn open_project(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = Some(index);
        self.project_open = true;
        self.pr_page.open = None;
        self.branch_cursor = None;
        self.deleted_branches.clear();
        cx.notify();
    }

    pub(crate) fn render_projects_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let changed = self.projects.iter().filter(|p| p.dirty_files() > 0).count();
        let worktrees: usize = self.projects.iter().filter_map(|p| p.status.as_ref()).map(|s| s.worktrees.len().saturating_sub(1)).sum();
        let unpushed = self.projects.iter().filter(|p| !p.unpushed_branches().is_empty()).count();
        let behind = (0..self.projects.len()).filter(|&i| ProjectFilter::Behind.keeps(self, i)).count();
        let tidy = (0..self.projects.len()).filter(|&i| self.needs_cleanup(i)).count();
        let filter = self.project_filter;
        let caption = |text: String| div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(text);
        // A card that shows only its projects, and everything again on a second click (or Esc).
        let filter_card = |icon: IconName, label: &'static str, value: usize, what: &'static str, show: ProjectFilter, tip: &'static str| {
            let on = filter == show;
            ui::stat_card(icon, label, value.to_string(), caption(if on { "only these shown".into() } else { what.into() }))
                .id(label)
                .cursor_pointer()
                .when(on, |el| el.border_color(theme::tint(theme::accent(), 0.6)))
                .hover(|el| el.bg(c(theme::HOVER)))
                .tooltip_text(if on { "Show all projects" } else { tip })
                .on_click(cx.listener(move |this, _, _, cx| this.set_project_filter(if on { ProjectFilter::All } else { show }, cx)))
        };
        // The pinned ticket's projects float to the top under any sort (`apply_filter`): say so.
        let shown = match self.context.as_ref().filter(|ctx| self.visible.iter().any(|&i| self.projects[i].has_branch_for(&ctx.key))) {
            Some(ctx) => format!("{} shown · {}'s first", self.visible.len(), ctx.key),
            None => format!("{} shown", self.visible.len()),
        };

        let sort = |id: &'static str, label: &'static str, value: ProjectSort| {
            ui::segment(id, label, self.project_sort == value).on_click(cx.listener(move |this, _, _, cx| this.set_project_sort(value, cx)))
        };
        let header = page_header("Projects", format!(
            "{} in {} · {} installed",
            if self.projects.len() == 1 { "1 repository".to_string() } else { format!("{} repositories", self.projects.len()) },
            ui::count(self.roots.len(), "folder"),
            ui::count(self.catalog.installed.len(), "IDE")
        ))
            .child(
                div().w(px(300.)).child(
                    gpui_kit::component::input::Input::new(&self.project_search)
                        .h(px(34.))
                        .prefix(Icon::new(IconName::Search).small().text_color(c(TEXT_FAINT)))
                        .when(self.project_search.read(cx).value().is_empty(), |i| i.suffix(ui::kbd("/")))
                        .cleanable(true),
                ),
            )
            .child(
                ui::segmented()
                    .child(sort("sort-recent", "Last used", ProjectSort::LastUsed))
                    .child(sort("sort-most", "Most used", ProjectSort::MostUsed))
                    .child(sort("sort-name", "Name", ProjectSort::Name)),
            )
            .child(ui::refresh_button("rescan", self.scanning).tooltip_key("Rescan folders", "⌘R").on_click(cx.listener(|this, _, _, cx| this.rescan(cx))));

        // Every card filters: the count of repositories is in the header already.
        let stats = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_stretch()
            .gap_4()
            .child(filter_card(IconName::FilePen, "With changes", changed, "uncommitted work", ProjectFilter::Changed, "Show only projects with uncommitted changes"))
            .child(filter_card(
                IconName::CloudUpload,
                "Unpushed",
                unpushed,
                "repos not fully pushed",
                ProjectFilter::Unpushed,
                "Show only projects with commits no remote has: ahead of their upstream, or never pushed",
            ))
            .child(filter_card(
                IconName::CloudDownload,
                "Behind",
                behind,
                "repos to pull",
                ProjectFilter::Behind,
                "Show only projects whose checked-out branch lacks commits its upstream has, as of the last fetch",
            ))
            .child(filter_card(IconName::GitFork, "Worktrees", worktrees, "extra checkouts", ProjectFilter::Worktrees, "Show only projects with worktrees besides the main checkout"))
            .child(filter_card(
                IconName::BrushCleaning,
                "Needs cleanup",
                tidy,
                "repos to clean up",
                ProjectFilter::Cleanup,
                "Show only projects with merged branches to delete or finished worktrees to remove",
            ));

        let table = ui::card()
            .flex_1()
            .min_h(px(320.))
            .child(ui::card_header(filter_title(filter), shown).child(self.render_bulk_actions(cx)))
            .children(self.render_job(cx))
            .child(
                h_flex()
                    .px_5()
                    .pb_2()
                    .gap_4()
                    .child(ui::th("Project").flex_1())
                    .child(ui::th("Branch").w(px(200.)))
                    .child(ui::th("Changes").w(px(130.)))
                    .child(ui::th("Branches").w(px(180.)))
                    .child(ui::th("IDE").w(px(28.)))
                    .child(ui::th("Last used").w(px(76.)).text_right()),
            )
            .when(self.visible.is_empty() && !self.projects.is_empty(), |el| {
                let query = self.project_search.read(cx).value().trim().to_string();
                let all = ui::outline_button("projects-show-all", Some(IconName::X), "Show all").on_click(cx.listener(|this, _, _, cx| this.set_project_filter(ProjectFilter::All, cx)));
                match (query.is_empty(), filter) {
                    (true, ProjectFilter::Changed) => el.child(ui::no_matches("Every project is clean: nothing uncommitted.", all)),
                    (true, ProjectFilter::Worktrees) => el.child(ui::no_matches("No project has a worktree besides its main checkout.", all)),
                    (true, ProjectFilter::Behind) => el.child(ui::no_matches("Nothing to pull: every checked-out branch has its upstream's commits, as of the last fetch.", all)),
                    (true, ProjectFilter::Cleanup) => el.child(ui::no_matches("Nothing to clean up: no merged branches or finished worktrees.", all)),
                    (true, _) => el.child(ui::no_matches("Every commit is on origin: no project has unpushed work.", all)),
                    (false, ProjectFilter::All) => el.child(ui::no_matches(format!("No project matches “{query}” by name, path or branch."), self.clear_search_button("projects-clear-search", cx))),
                    (false, _) => {
                        let clear = ui::outline_button("projects-clear-all", Some(IconName::X), "Clear search and filter").on_click(cx.listener(|this, _, window, cx| {
                            this.project_filter = ProjectFilter::All;
                            let input = this.project_search.clone();
                            this.clear_search(&input, window, cx);
                        }));
                        el.child(ui::no_matches(format!("No project {} matches “{query}”.", filter_title(filter).to_lowercase()), clear))
                    }
                }
            })
            .child(
                div().flex_1().min_h_0().child(
                    uniform_list(
                        "projects",
                        self.visible.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|row| this.render_project_row(this.visible[row], cx)).collect::<Vec<_>>()
                        }),
                    )
                    .size_full(),
                ),
            );

        v_flex()
            .size_full()
            .child(header)
            .child(v_flex().flex_1().min_h_0().px_8().pb_8().gap_5().child(stats).child(table))
            .into_any_element()
    }

    fn render_project_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let branch = project.branch().unwrap_or("detached").to_string();
        let ticket = ultira_git::issue_key(&branch);
        let working_on = self.context.as_ref().filter(|c| project.has_branch_for(&c.key)).map(|c| c.key.clone());
        let ide = project.preferred.as_ref().map(|p| p.0.clone());
        let dirty = project.dirty_files();
        // Found by one of its branches rather than its name or path: say which.
        let by_branch = search_match(project, &self.project_search.read(cx).value()).flatten().map(str::to_string);
        let unpushed = project.unpushed_branches();
        let (ahead, behind) = project.status.as_ref().map_or((0, 0), |s| (s.ahead, s.behind));
        ui::table_row(("project", index), self.selected == Some(index))
            .h(px(60.))
            .on_click(cx.listener(move |this, _, _, cx| this.open_project(index, cx)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(project_tile(project, 34.))
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(ui::truncated(project.name.clone()).text_size(px(15.)).font_medium())
                                    .when_some(working_on, |el, key| {
                                        el.child(
                                            div()
                                                .id(("working-on", index))
                                                .flex_shrink_0()
                                                .child(ui::dot(theme::accent(), 7.))
                                                .tooltip_text(format!("Has a branch for {key}, the ticket you work on")),
                                        )
                                    }),
                            )
                            .child(match by_branch {
                                Some(b) => ui::truncated(format!("has branch {b}")).text_size(px(13.)).text_color(c(theme::accent())),
                                None => ui::truncated(short_home(&project.path)).text_size(px(13.)).text_color(c(TEXT_FAINT)),
                            }),
                    ),
            )
            .child(
                h_flex()
                    .w(px(200.))
                    .gap_2()
                    .min_w_0()
                    .text_size(px(14.))
                    .text_color(c(TEXT_MUTED))
                    .child(Icon::new(IconName::GitBranch).xsmall())
                    .child(ui::truncated(branch))
                    .when(ahead > 0 || behind > 0, |el| {
                        el.child(
                            h_flex()
                                .id(("sync", index))
                                .flex_shrink_0()
                                .gap_1()
                                .text_size(px(13.))
                                .when(ahead > 0, |el| el.child(div().text_color(c(AMBER)).child(format!("↑{ahead}"))))
                                .when(behind > 0, |el| el.child(div().text_color(c(BLUE)).child(format!("↓{behind}"))))
                                .tooltip_text(sync_note(ahead, behind)),
                        )
                    })
                    .when_some(ticket, |el, key| el.child(ui::pill(key, theme::accent()).text_size(px(12.)))),
            )
            .child(
                h_flex()
                    .w(px(130.))
                    .gap_1()
                    .child(if dirty > 0 { ui::pill(ui::count(dirty, "file"), AMBER).into_any_element() } else { ui::faint("clean").into_any_element() })
                    .when(!unpushed.is_empty(), |el| {
                        let tip = format!("Commits no remote has, on {}", unpushed.join(", "));
                        el.child(div().id(("unpushed", index)).flex_shrink_0().child(ui::pill("unpushed", VIOLET)).tooltip_text(tip))
                    }),
            )
            .child(self.render_tidy_cell(index))
            .child(h_flex().id(("opens-in", index)).w(px(28.)).flex_shrink_0().text_color(c(TEXT_MUTED)).map(|el| match &ide {
                Some(id) => el
                    .child(ide_badge(Some(id), project.used_by.is_empty()).size(px(22.)).text_size(px(10.)).rounded(px(6.)))
                    .tooltip_text(format!("Opens in {} · {}", product_name(id), opens_in_why(project))),
                None => el.child("—"),
            }))
            .child(
                div()
                    .w(px(76.))
                    .text_right()
                    .text_size(px(13.))
                    .text_color(c(TEXT_FAINT))
                    .child(project.last_used.map(crate::tickets::ago_time).unwrap_or_else(|| "—".into())),
            )
            .context_menu(self.project_menu(index, cx))
    }

    pub(crate) fn render_project_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = self.selected else { return div().into_any_element() };
        let project = &self.projects[index];
        let status = project.status.clone().unwrap_or_default();
        let subtitle = match (&status.branch, &status.remote_url) {
            (Some(b), Some(r)) => format!("on {b} · {r}"),
            (Some(b), None) => format!("on {b}"),
            _ => short_home(&project.path),
        };

        let mut header = page_header(project.name.clone(), subtitle).pl_4().flex_1().min_w_0();
        for l in &project.languages {
            header = header.child(ui::pill(l.label(), BLUE));
        }
        if let Some((ide_id, _)) = project.preferred.clone() {
            let path = project.path.clone();
            header = header.child(
                ui::primary_button("open", Some(IconName::FolderOpen), format!("Open in {}", product_name(&ide_id)))
                    .tooltip_key("Open in the preferred IDE", "O")
                    .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide_id, path.clone(), cx))),
            );
        }
        let header = header.child(Button::new("project-menu").ghost().icon(IconName::Ellipsis).tooltip("Open in another IDE, Finder, Terminal, fetch, pull, hide").dropdown_menu_with_anchor(Anchor::TopRight, self.project_menu(index, cx)));
        let header = h_flex()
            .flex_shrink_0()
            .pl_5()
            .child(ui::icon_button("back", IconName::ChevronLeft).tooltip_key("All projects", "Esc").on_click(cx.listener(|this, _, _, cx| {
                this.project_open = false;
                cx.notify();
            })))
            .child(div().pl_4().child(project_tile(project, 44.)))
            .child(header);

        let preferred = project.preferred.as_ref().map(|(id, _)| id.clone());
        let opens_in = project.preferred.as_ref().map(|(id, _)| format!("Opens in {}: {}", product_name(id), opens_in_why(project)));
        let ides = ui::card()
            .flex_shrink_0()
            .child(ui::card_header("Open with", opens_in.unwrap_or_default()).child(self.default_ide_menu(index, cx)))
            .child(
                h_flex()
                    .px_5()
                    .pb_5()
                    .flex_wrap()
                    .gap_2()
                    .children(project.ides.iter().map(|s| {
                        let path = project.path.clone();
                        let id = s.ide_id.clone();
                        let default = preferred.as_ref() == Some(&s.ide_id);
                        let tip = match (default, s.reason.is_empty()) {
                            (true, _) => format!("Opens here by default (O) · {}", opens_in_why(project)),
                            (false, false) => s.reason.clone(),
                            (false, true) => format!("Open in {}", product_name(&s.ide_id)),
                        };
                        ui::outline_button(SharedString::from(format!("open-{}", s.ide_id)), None, product_name(&s.ide_id).to_string())
                            .child(ide_badge(Some(&s.ide_id), !default && !project.used_by.contains(&s.ide_id)).size(px(18.)).text_size(px(9.)).rounded(px(4.)))
                            .flex_row_reverse()
                            .when(default, |el| el.border_color(theme::tint(theme::accent(), 0.6)))
                            .tooltip_text(tip)
                            .on_click(cx.listener(move |this, _, _, cx| this.open_in(&id, path.clone(), cx)))
                    }))
                    .when(!project.other_ides.is_empty(), |el| {
                        let (hub, path, others) = (cx.entity().downgrade(), project.path.clone(), project.other_ides.clone());
                        el.child(Button::new("open-more").outline().label("More…").dropdown_caret(true).dropdown_menu(move |menu, _, _| {
                            others.iter().fold(menu, |menu, id| {
                                let (hub, path, id) = (hub.clone(), path.clone(), id.clone());
                                menu.item(PopupMenuItem::new(product_name(&id).to_string()).on_click(move |_, _, cx| {
                                    hub.update(cx, |this, cx| this.open_in(&id, path.clone(), cx)).ok();
                                }))
                            })
                        }))
                    }),
            );

        let branches = self.render_branches(index, &status, cx);

        let worktrees = (status.worktrees.len() > 1).then(|| {
            ui::card()
                .flex_shrink_0()
                .child(ui::card_header("Worktrees", format!("{}", status.worktrees.len())))
                .children(status.worktrees.iter().enumerate().map(|(i, wt)| {
                    let path = wt.path.clone();
                    let ide = project.preferred.as_ref().map(|p| p.0.clone()).unwrap_or_default();
                    let verdict = self.worktree_verdict(index, wt);
                    let remove_path = wt.path.clone();
                    // As Agents › Worktrees ticks it: not a stale one with unpushed commits.
                    let suggest = verdict.as_ref().is_some_and(|v| v.suggested);
                    let unpushed = !wt.is_main && self.worktree_unpushed(index, wt);
                    // Why a stale worktree isn't suggested, as Agents › Worktrees says it.
                    let kept = verdict.as_ref().is_some_and(|v| v.cleanable && !v.suggested).then_some("Kept: unpushed commits · removing it keeps the branch and its commits");
                    let pills = crate::cleanup::worktree_pills(verdict.as_ref(), unpushed);
                    let agent = self.agent_in_worktree(&wt.path);
                    let place = if wt.is_main { format!("primary · {}", short_home(&wt.path)) } else { short_path(&wt.path, &project.path) };
                    ui::table_row(("wt", i), false)
                        .min_h(px(48.))
                        .child(Icon::new(IconName::FolderGit2).small().text_color(c(TEXT_FAINT)))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(ui::truncated(crate::cleanup::worktree_name(wt)).text_size(px(14.)))
                                .child(ui::truncated(place).text_size(px(13.)).text_color(c(TEXT_FAINT)))
                                .when_some(kept, |el, kept| el.child(ui::truncated(kept).text_size(px(13.)).text_color(c(TEXT_FAINT))))
                                .children(self.removal_notes(wt)),
                        )
                        .map(|el| match self.removal_controls("wt", i, index, wt, cx) {
                            Some(controls) => el.child(controls),
                            None => {
                                // The IDE's own icon, which can't pass for Finder; without an IDE there is nothing to open in.
                                let open = (!ide.is_empty()).then(|| {
                                    let button = ide_button(("open-wt", i), &ide);
                                    if wt.missing {
                                        button.opacity(0.35).cursor_default().tooltip_text("Its folder was deleted; nothing to open")
                                    } else {
                                        let tip = format!("Open this worktree in {}", product_name(&ide));
                                        button.tooltip_text(tip).on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide, path.clone(), cx)))
                                    }
                                });
                                let remove = (!wt.is_main).then(|| {
                                    let tip = match agent {
                                        Some(a) => format!("{} {} in this worktree", a.tool.name(), crate::cleanup::agent_doing(a)),
                                        None if suggest => "Done here — remove this worktree".into(),
                                        None if unpushed => "Remove this worktree; its branch and the commits that aren't pushed stay".into(),
                                        None => "Remove this worktree (git refuses if it has changes)".into(),
                                    };
                                    ui::danger_icon(("remove-wt", i), IconName::Trash)
                                        .when(suggest, |el| el.text_color(c(GREEN)))
                                        .tooltip_text(tip)
                                        .on_click(cx.listener(move |this, _, _, cx| this.remove_worktree(index, remove_path.clone(), cx)))
                                });
                                // Fixed places: the main checkout's row lines up with the others.
                                el.children(pills.into_iter().map(|(label, hex)| ui::pill(label, hex)))
                                    .child(h_flex().flex_shrink_0().gap(px(2.)).child(ui::action_slot(open)).child(ui::action_slot(remove)))
                            }
                        })
                }))
        });

        v_flex()
            .size_full()
            .child(header)
            .child(
                page_body("project-page")
                    .when_some(self.render_context_embed(index, cx), |el, embed| el.child(embed))
                    .child(ides)
                    .when(!self.agents_for_project(index).is_empty(), |el| {
                        el.child(self.render_agents_panel(crate::agents::PROJECT_PLACE, self.agents_for_project(index), false, cx))
                    })
                    .when_some(self.render_left_behind(index, cx), |el, left| el.child(left))
                    .child(branches)
                    .children(worktrees),
            )
            .into_any_element()
    }

    /// "Default: Last used ▾": pins the IDE the project opens in, or lets the last one used win.
    fn default_ide_menu(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let current = self.config.projects.default_ide.get(&*project.path.to_string_lossy()).cloned();
        let label = format!("Default: {}", current.as_deref().map_or("last used", product_name));
        let choices: Vec<String> = project.ides.iter().map(|s| s.ide_id.clone()).chain(project.other_ides.iter().cloned()).collect();
        let (hub, path) = (cx.entity().downgrade(), project.path.clone());
        Button::new("default-ide").ghost().small().label(label).dropdown_caret(true).dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let pick = |ide: Option<String>| {
                let (hub, path) = (hub.clone(), path.clone());
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    hub.update(cx, |this, cx| this.set_default_ide(&path, ide.clone(), cx)).ok();
                }
            };
            let menu = menu.item(PopupMenuItem::new("The IDE used last").checked(current.is_none()).on_click(pick(None))).separator();
            choices.iter().fold(menu, |menu, id| {
                menu.item(PopupMenuItem::new(product_name(id).to_string()).checked(current.as_ref() == Some(id)).on_click(pick(Some(id.clone()))))
            })
        })
    }

    /// Makes the project always open in `ide`, or (`None`) in the IDE it was opened in last.
    fn set_default_ide(&mut self, path: &Path, ide: Option<String>, cx: &mut Context<Self>) {
        let Some(project) = self.projects.iter_mut().find(|p| p.path == path) else { return };
        let key = path.to_string_lossy().to_string();
        match &ide {
            Some(id) => self.config.projects.default_ide.insert(key, id.clone()),
            None => self.config.projects.default_ide.remove(&key),
        };
        let catalog = std::sync::Arc::make_mut(&mut self.catalog);
        catalog.set_default(path, ide.clone());
        project.rank_ides(catalog);
        let text = match ide {
            Some(id) => format!("{} opens in {} from now on", project.name, product_name(&id)),
            None => format!("{} opens in the IDE you used last", project.name),
        };
        self.save_config();
        self.toast(ToastKind::Done, text, None);
        cx.notify();
    }

    /// With a ticket in context: a card offering to open or create its branch here.
    fn render_context_embed(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let project = &self.projects[index];
        let status = project.status.as_ref()?;
        let existing: Vec<String> = status.branches.iter().filter(|b| ultira_git::branch_mentions(b, &ctx.key)).cloned().collect();
        let (label, branch, hint) = match existing.first() {
            Some(b) => ("Open branch", b.clone(), format!("{b} exists here")),
            None => {
                let name = branch_name(&ctx.key, &ctx.summary);
                ("Create branch", name.clone(), format!("{name} {}", crate::details::new_branch_from(status)))
            }
        };
        // Same plan as the button's action, so the card never promises something else.
        let (place, tip) = self.branch_place(index, &branch, true);
        let create = existing.is_empty();
        Some(
            ui::card()
                .flex_shrink_0()
                .border_color(theme::tint(theme::accent(), 0.4))
                .child(
                    h_flex()
                        .px_5()
                        .py_4()
                        .gap_4()
                        .child(ui::icon_tile(IconName::Crosshair, theme::accent(), 40.))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(h_flex().gap_2().child(ui::dot_pill("Working on", GREEN)).child(ui::truncated(format!("{} {}", ctx.key, ctx.summary)).font_semibold()))
                                .child(ui::truncated(format!("{hint} · {place}")).text_size(px(13.)).text_color(c(TEXT_FAINT))),
                        )
                        .child(
                            ui::accent_button("context-branch", Some(if create { IconName::GitBranchPlus } else { IconName::GitBranch }), label)
                                .tooltip_text(if create { format!("Asks for the name first, and can start {} in Jira too\n{tip}", ctx.key) } else { tip })
                                .on_click(cx.listener(move |this, _, window, cx| match this.context.clone().filter(|_| create) {
                                    Some(ticket) => this.open_branch_dialog(ticket, Some(index), window, cx),
                                    None => this.open_branch(index, branch.clone(), cx),
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// `ABC-123-short-summary-slug`, at most ~50 characters.
pub(crate) fn branch_name(key: &str, summary: &str) -> String {
    let mut slug = String::new();
    for word in summary.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()) {
        if slug.len() + word.len() + 1 > 40 {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(&word.to_lowercase());
    }
    if slug.is_empty() { key.to_string() } else { format!("{key}-{slug}") }
}

/// `from origin/main (local main was 2 behind)`: where a new branch started, and why not
/// somewhere else.
pub(crate) fn base_note(base: &Base) -> String {
    match &base.fetch_error {
        Some(err) => format!("from {} (couldn't fetch origin: {})", base.name, err.lines().next().unwrap_or_default()),
        None if base.behind > 0 => {
            let local = base.name.strip_prefix("origin/").unwrap_or(&base.name);
            format!("from {} (local {local} was {} behind)", base.name, base.behind)
        }
        None => format!("from {}", base.name),
    }
}

/// "1 commit to push · 2 commits on origin not pulled yet".
fn sync_parts(ahead: u32, behind: u32) -> String {
    let mut parts = Vec::new();
    if ahead > 0 {
        parts.push(format!("{} to push", ui::count(ahead as usize, "commit")));
    }
    if behind > 0 {
        parts.push(format!("{} on origin not pulled yet", ui::count(behind as usize, "commit")));
    }
    parts.join(" · ")
}

/// A project row's ↑↓ arrows, said in full.
fn sync_note(ahead: u32, behind: u32) -> String {
    format!("{}, as of the last fetch", sync_parts(ahead, behind))
}

/// "main is 2 commits behind": where the checked-out branch stands after a fetch.
fn standing(status: &RepoStatus) -> String {
    let Some(branch) = status.branch.as_deref() else { return "HEAD is detached".into() };
    match status.branch_info.get(branch) {
        Some(info) if info.upstream_gone => format!("{branch}'s remote branch is gone"),
        Some(info) if !info.has_upstream => format!("{branch} isn't pushed"),
        _ if status.ahead == 0 && status.behind == 0 => format!("{branch} is up to date"),
        _ => format!("{branch}: {}", sync_parts(status.ahead, status.behind)),
    }
}

/// How the project search finds `project`: by its name or path (`Some(None)`), else by the
/// branch that fits best (`Some(Some(branch))`), words in any order (see [`crate::matcher`]).
pub(crate) fn search_match<'a>(project: &'a scan::Project, query: &str) -> Option<Option<&'a str>> {
    if crate::matcher::score(query, &[&project.name, &project.path.to_string_lossy()]).is_some() {
        return Some(None);
    }
    let branches = project.status.iter().flat_map(|s| s.branches.iter().map(String::as_str));
    branches.filter_map(|b| Some((crate::matcher::score(query, &[b])?, b))).min_by_key(|(score, _)| *score).map(|(_, b)| Some(b))
}

/// The project table's title under a stat card's filter.
fn filter_title(filter: ProjectFilter) -> &'static str {
    match filter {
        ProjectFilter::All => "All projects",
        ProjectFilter::Changed => "With uncommitted changes",
        ProjectFilter::Worktrees => "With worktrees",
        ProjectFilter::Unpushed => "With unpushed commits",
        ProjectFilter::Behind => "Behind their upstream",
        ProjectFilter::Cleanup => "Needing cleanup",
    }
}

/// Why the project opens in its preferred IDE.
fn opens_in_why(project: &scan::Project) -> String {
    project.preferred.as_ref().and_then(|(_, why)| why.clone()).unwrap_or_else(|| "the IDE you used last here".into())
}

/// `./sub/dir` inside the repo, `~/…` otherwise.
fn short_path(path: &Path, repo: &Path) -> String {
    match path.strip_prefix(repo) {
        Ok(rel) => format!("./{}", rel.display()),
        Err(_) => short_home(path),
    }
}

/// A JetBrains-style product tile: two letters on the product's brand color.
/// `suggested` tiles are drawn hollow because the IDE never opened the project.
/// IDE id → extracted app icon, filled after each scan (see `set_ide_icons`).
static IDE_ICONS: std::sync::RwLock<std::collections::BTreeMap<String, PathBuf>> = std::sync::RwLock::new(std::collections::BTreeMap::new());

pub(crate) fn set_ide_icons(catalog: &ultira_ide::Catalog) {
    if let Ok(mut icons) = IDE_ICONS.write() {
        icons.clear();
        icons.extend(catalog.installed.iter().filter_map(|ide| Some((ide.id.clone(), ide.icon.clone()?))));
    }
}

/// The IDE's real app icon when available, otherwise a JetBrains-style letter tile.
/// `suggested` (never opened there yet) shows the icon dimmed / the tile hollow.
pub(crate) fn ide_badge(ide_id: Option<&String>, suggested: bool) -> Div {
    let base = div().size(px(32.)).flex_shrink_0().rounded(px(10.)).flex().items_center().justify_center();
    if let Some(icon) = ide_id.and_then(|id| IDE_ICONS.read().ok()?.get(id).cloned()) {
        return base.child(img(icon).size_full().when(suggested, |img| img.opacity(0.45)));
    }
    let base = base.text_size(px(12.)).font_bold();
    let Some(id) = ide_id else {
        return base.border_1().border_color(c(BORDER)).text_color(c(TEXT_MUTED)).child("?");
    };
    let color = ide_color(id);
    let tile = if suggested {
        base.border_1().border_color(color).text_color(color)
    } else {
        base.bg(color).text_color(gpui_kit::white())
    };
    tile.child(short_label(id).to_string())
}

/// A row's "open in the IDE" button: the IDE's own icon, which can't pass for Finder.
pub(crate) fn ide_button(id: impl Into<ElementId>, ide_id: &str) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(30.))
        .flex_shrink_0()
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|el| el.bg(c(theme::HOVER)))
        .child(ide_badge(Some(&ide_id.to_string()), false).size(px(18.)).text_size(px(9.)).rounded(px(4.)))
}

/// The project's own icon (from `.idea/`), otherwise its initials on a tinted tile.
pub(crate) fn project_tile(project: &scan::Project, size: f32) -> Div {
    match &project.icon {
        Some(icon) => div()
            .size(px(size))
            .flex_shrink_0()
            .rounded(px(8.))
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(BORDER))
            .p(px(size * 0.14))
            .child(img(icon.clone()).size_full()),
        None => ui::letter_tile(&ui::initials(&project.name.replace(['-', '_'], " ")), ui::name_hex(&project.name), size),
    }
}

/// `~/Projects/x` instead of the full home path.
pub(crate) fn short_home(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    }
}

fn ide_color(id: &str) -> Hsla {
    let hex = match id {
        "GO" => 0x0aa6c2,
        "WS" => 0x2b7fff,
        "PY" | "PC" => 0x21d789,
        "RR" => 0xf26a1b,
        "IU" | "IC" => 0xe02f6c,
        "CL" => 0x22b373,
        "RM" => 0xe11e45,
        "PS" => 0x8c50ff,
        "RD" => 0xc90f5e,
        "vscode" => 0x0078d4,
        "cursor" => 0x3a3a3a,
        "zed" => 0x084ccf,
        "xcode" => 0x1575f9,
        _ => 0x6b7280,
    };
    rgb(hex).into()
}

#[cfg(test)]
mod tests {
    use super::{branch_name, search_match};

    #[test]
    fn the_project_search_says_which_branch_it_found() {
        let status = ultira_git::RepoStatus { branches: vec!["main".into(), "PAY-311-retry-webhooks".into(), "PAY-300-refunds".into()], ..Default::default() };
        let project = crate::scan::Project {
            name: "payments-api".into(),
            path: "/Users/sam/Projects/payments-api".into(),
            status: Some(status),
            languages: Vec::new(),
            used_by: Vec::new(),
            preferred: None,
            ides: Vec::new(),
            other_ides: Vec::new(),
            last_used: None,
            ide_uses: 0,
            icon: None,
        };
        assert_eq!(search_match(&project, "api payments"), Some(None), "by name, words in any order");
        assert_eq!(search_match(&project, "webhook retries"), Some(Some("PAY-311-retry-webhooks")));
        assert_eq!(search_match(&project, "refunds webhooks"), None, "one branch has to have every word");
    }

    #[test]
    fn branch_names_are_slugged_and_bounded() {
        assert_eq!(
            branch_name("FFMTF-1523", "Register VUFRAOIT into the deofficeit registry"),
            "FFMTF-1523-register-vufraoit-into-the-deofficeit"
        );
        assert_eq!(branch_name("A-1", "  ?? "), "A-1");
        assert!(branch_name("A-1", &"word ".repeat(50)).len() <= 45);
    }
}
