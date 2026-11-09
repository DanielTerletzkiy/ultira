//! The project hub: every local repository, the IDEs that know it, and one-click
//! opening onto any branch or worktree.

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt, TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_git::Checkout;
use ultira_ide::{Catalog, product_name, short_label};

use crate::scan::{self, Project};

const MAX_BRANCHES: usize = 25;

pub struct Hub {
    catalog: Arc<Catalog>,
    roots: Vec<PathBuf>,
    projects: Vec<Project>,
    /// Indices into `projects` that match the search box.
    visible: Vec<usize>,
    selected: Option<usize>,
    search: Entity<InputState>,
    scanning: bool,
    message: Option<SharedString>,
    #[cfg(feature = "screenshot")]
    screenshot: crate::screenshot::Screenshot,
    _subscriptions: Vec<Subscription>,
}

impl Hub {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search projects, branches, tickets…"));
        let subscription = cx.subscribe_in(&search, window, |this, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.apply_filter(cx);
            }
        });
        let mut hub = Self {
            catalog: Arc::default(),
            roots: scan::default_roots(),
            projects: Vec::new(),
            visible: Vec::new(),
            selected: None,
            search,
            scanning: false,
            message: None,
            #[cfg(feature = "screenshot")]
            screenshot: Default::default(),
            _subscriptions: vec![subscription],
        };
        hub.rescan(cx);
        hub
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        let roots = self.roots.clone();
        cx.spawn(async move |this, cx| {
            let (catalog, projects) = cx.background_executor().spawn(async move { scan::scan(&roots) }).await;
            this.update(cx, |this, cx| {
                let selected_path = this.selected_project().map(|p| p.path.clone());
                this.catalog = catalog;
                this.projects = projects;
                this.scanning = false;
                this.message = Some(format!("{} projects", this.projects.len()).into());
                this.apply_filter(cx);
                this.selected = selected_path
                    .and_then(|path| this.projects.iter().position(|p| p.path == path))
                    .or_else(|| this.visible.first().copied());
                #[cfg(feature = "screenshot")]
                if let Some(name) = crate::screenshot::Screenshot::select() {
                    this.selected = this.projects.iter().position(|p| p.name == name).or(this.selected);
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn apply_filter(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_lowercase();
        self.visible = self
            .projects
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                query.is_empty()
                    || p.name.to_lowercase().contains(&query)
                    || p.branch().is_some_and(|b| b.to_lowercase().contains(&query))
                    || p.status.as_ref().is_some_and(|s| s.branches.iter().any(|b| b.to_lowercase().contains(&query)))
            })
            .map(|(i, _)| i)
            .collect();
        if self.selected.is_none_or(|s| !self.visible.contains(&s)) {
            self.selected = self.visible.first().copied();
        }
        cx.notify();
    }

    fn selected_project(&self) -> Option<&Project> {
        self.projects.get(self.selected?)
    }

    fn open_in(&mut self, ide_id: &str, path: PathBuf, cx: &mut Context<Self>) {
        let Some(ide) = self.catalog.ide(ide_id) else { return };
        self.message = Some(match ultira_ide::open(ide, &path) {
            Ok(()) => format!("Opening {} in {}", path.display(), ide.name).into(),
            Err(err) => format!("Could not open {}: {err:#}", ide.name).into(),
        });
        cx.notify();
    }

    /// Gets `branch` onto disk (switch, existing worktree or new worktree) and opens it.
    fn open_branch(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        let Some(project) = self.projects.get(index) else { return };
        let Some((ide_id, _)) = project.preferred.clone() else { return };
        let repo = project.path.clone();
        self.message = Some(format!("Preparing {branch}…").into());
        cx.spawn(async move |this, cx| {
            let task_repo = repo.clone();
            let task_branch = branch.clone();
            let result = cx
                .background_executor()
                .spawn(async move { ultira_git::checkout_branch(&task_repo, &task_branch) })
                .await;
            let catalog = this.read_with(cx, |this, _| this.catalog.clone()).ok();
            let refreshed = cx
                .background_executor()
                .spawn(async move { catalog.map(|c| scan::project(&c, &repo)) })
                .await;
            this.update(cx, |this, cx| {
                if let Some(project) = refreshed {
                    this.projects[index] = project;
                }
                match result {
                    Ok(checkout) => {
                        let how = match &checkout {
                            Checkout::AlreadyThere(_) => "already checked out",
                            Checkout::Switched(_) => "switched",
                            Checkout::NewWorktree(_) => "new worktree, main checkout has changes",
                        };
                        this.open_in(&ide_id, checkout.path().to_path_buf(), cx);
                        this.message = Some(format!("{branch}: {how}").into());
                    }
                    Err(err) => this.message = Some(format!("{branch}: {err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        TitleBar::new().child(
            h_flex()
                .w_full()
                .pr_2()
                .gap_3()
                .justify_between()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Icon::new(IconName::Diamond).text_color(cx.theme().primary))
                        .child(div().font_semibold().text_sm().child("ULTIRA")),
                )
                .child(div().w(px(420.)).child(Input::new(&self.search).small().prefix(Icon::new(IconName::Search).small())))
                .child(
                    Button::new("rescan")
                        .ghost()
                        .small()
                        .icon(IconName::RefreshCw)
                        .loading(self.scanning)
                        .tooltip("Rescan projects")
                        .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
                ),
        )
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(440.))
            .h_full()
            .flex_shrink_0()
            .border_r_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().sidebar)
            .child(
                uniform_list(
                    "projects",
                    self.visible.len(),
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range.map(|row| this.render_row(this.visible[row], cx)).collect::<Vec<_>>()
                    }),
                )
                .size_full(),
            )
    }

    fn render_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let theme = cx.theme();
        let selected = self.selected == Some(index);
        let issue = project.branch().and_then(ultira_git::issue_key);

        h_flex()
            .id(("project", index))
            .w_full()
            .h(px(54.))
            .px_3()
            .gap_3()
            .border_l_2()
            .border_color(if selected { theme.primary } else { theme.transparent })
            .when(selected, |el| el.bg(theme.list_active))
            .hover(|el| el.bg(theme.list_hover))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(index);
                cx.notify();
            }))
            .child(ide_badge(project.used_by.first().or(project.preferred.as_ref().map(|p| &p.0)), project.used_by.is_empty(), cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_medium().truncate().child(project.name.clone()))
                    .child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(IconName::GitBranch).xsmall())
                            .child(div().truncate().child(project.branch().unwrap_or("detached").to_string()))
                            .when(project.dirty_files() > 0, |el| {
                                el.child(div().text_color(theme.warning).child(format!("● {}", project.dirty_files())))
                            }),
                    ),
            )
            .when_some(issue, |el, key| el.child(Tag::primary().outline().small().child(key)))
    }

    fn render_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = self.selected else {
            return v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(if self.scanning { "Scanning projects…" } else { "No project selected" })
                .into_any_element();
        };
        let project = &self.projects[index];
        let theme = cx.theme().clone();
        let status = project.status.clone().unwrap_or_default();


        v_flex()
            .id("detail")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .p_5()
            .gap_5()
            // Header
            .child(
                h_flex()
                    .gap_4()
                    .child(ide_badge(project.preferred.as_ref().map(|p| &p.0), false, cx).size(px(44.)).text_base())
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_xl().font_semibold().child(project.name.clone()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(project.path.display().to_string()),
                            ),
                    )
                    .children(project.languages.iter().map(|l| Tag::secondary().small().child(l.label()))),
            )
            // Open actions
            .child(
                v_flex()
                    .gap_2()
                    .when_some(project.preferred.clone(), |el, (ide_id, reason)| {
                        let path = project.path.clone();
                        let id = ide_id.clone();
                        el.child(
                            h_flex()
                                .gap_3()
                                .child(
                                    Button::new("open")
                                        .primary()
                                        .icon(IconName::FolderOpen)
                                        .label(format!("Open in {}", product_name(&ide_id)))
                                        .on_click(cx.listener(move |this, _, _, cx| this.open_in(&id, path.clone(), cx))),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(Icon::new(if reason.is_some() { IconName::Sparkles } else { IconName::Clock }).xsmall())
                                        .child(reason.unwrap_or_else(|| "last used".into())),
                                ),
                        )
                    })
                    .child(h_flex().flex_wrap().gap_1().children(project.alternatives.iter().map(|s| {
                        let path = project.path.clone();
                        let id = s.ide_id.clone();
                        let button = Button::new(SharedString::from(format!("open-{}", s.ide_id)))
                            .outline()
                            .small()
                            .label(product_name(&s.ide_id).to_string())
                            .on_click(cx.listener(move |this, _, _, cx| this.open_in(&id, path.clone(), cx)));
                        if s.reason.is_empty() { button } else { button.tooltip(s.reason.clone()) }
                    }))),
            )
            // Worktrees
            .when(status.worktrees.len() > 1, |el| {
                el.child(section("Worktrees", IconName::GitFork, cx)).child(v_flex().gap_1().children(
                    status.worktrees.iter().enumerate().map(|(i, wt)| {
                        let path = wt.path.clone();
                        let ide = project.preferred.as_ref().map(|p| p.0.clone()).unwrap_or_default();
                        let branch = wt.branch.clone().unwrap_or_else(|| "detached".into());
                        row(("wt", i), cx)
                            .child(Icon::new(IconName::FolderGit2).small().text_color(theme.muted_foreground))
                            .child(div().text_sm().font_medium().child(branch))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(short_path(&wt.path, &project.path)),
                            )
                            .when(wt.is_main, |el| el.child(Tag::secondary().small().child("main")))
                            .child(
                                Button::new(("open-wt", i))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ExternalLink)
                                    .tooltip("Open worktree")
                                    .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide, path.clone(), cx))),
                            )
                    }),
                ))
            })
            // Branches
            .child(section("Branches", IconName::GitBranch, cx))
            .child(v_flex().gap_1().children(status.branches.iter().take(MAX_BRANCHES).enumerate().map(|(i, branch)| {
                let current = status.branch.as_deref() == Some(branch);
                let worktree = status.worktree_for(branch).filter(|w| !w.is_main).is_some();
                let is_default = status.default_branch.as_deref() == Some(branch);
                let b = branch.clone();
                row(("branch", i), cx)
                    .child(
                        Icon::new(if current { IconName::CircleDot } else { IconName::GitBranch })
                            .small()
                            .text_color(if current { theme.primary } else { theme.muted_foreground }),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_sm().when(current, |d| d.font_semibold()).child(branch.clone()))
                    .when_some(ultira_git::issue_key(branch), |el, key| el.child(Tag::primary().outline().small().child(key)))
                    .when(is_default, |el| el.child(Tag::secondary().small().child("default")))
                    .when(worktree, |el| el.child(Tag::info().outline().small().child("worktree")))
                    .when(current && status.is_dirty(), |el| {
                        el.child(Tag::warning().outline().small().child(format!("{} changed", status.dirty_files)))
                    })
                    .child(
                        Button::new(("open-branch", i))
                            .ghost()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip(if current || worktree {
                                "Open"
                            } else if status.is_dirty() {
                                "Open in a new worktree (keeps your changes untouched)"
                            } else {
                                "Switch to branch and open"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, b.clone(), cx))),
                    )
            })))
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .h(px(26.))
            .px_3()
            .gap_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(div().flex_1().truncate().child(self.message.clone().unwrap_or_default()))
            .child(format!("{} IDEs installed", self.catalog.installed.len()))
    }
}

impl Render for Hub {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(feature = "screenshot")]
        self.screenshot.tick(!self.scanning && !self.projects.is_empty(), window, cx);
        let _ = window;
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.render_title_bar(cx))
            .child(h_flex().flex_1().min_h_0().child(self.render_list(cx)).child(self.render_detail(cx)))
            .child(self.render_status_bar(cx))
    }
}

/// `./sub/dir` inside the repo, `~/…` inside home, absolute otherwise.
fn short_path(path: &std::path::Path, repo: &std::path::Path) -> String {
    if path == repo {
        return ".".into();
    }
    if let Ok(rel) = path.strip_prefix(repo) {
        return format!("./{}", rel.display());
    }
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(|r| r.to_path_buf())) {
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    }
}

fn section(title: &'static str, icon: IconName, cx: &App) -> impl IntoElement {
    h_flex()
        .gap_2()
        .pb_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().muted_foreground)
        .child(Icon::new(icon).xsmall())
        .child(title.to_uppercase())
}

fn row(id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
    h_flex().id(id).h(px(32.)).px_2().gap_2().rounded_md().hover(|el| el.bg(cx.theme().list_hover))
}

/// A JetBrains-style product tile: two letters on the product's brand color.
/// `suggested` tiles are drawn hollow because the IDE never opened the project.
fn ide_badge(ide_id: Option<&String>, suggested: bool, cx: &App) -> Div {
    let base = div().size(px(30.)).flex_shrink_0().rounded_md().flex().items_center().justify_center();
    let base = base.text_xs().font_bold();
    let Some(id) = ide_id else {
        return base.border_1().border_color(cx.theme().border).text_color(cx.theme().muted_foreground).child("?");
    };
    let color = ide_color(id);
    let tile = if suggested {
        base.border_1().border_color(color).text_color(color)
    } else {
        base.bg(color).text_color(gpui_kit::white())
    };
    tile.child(short_label(id).to_string())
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
