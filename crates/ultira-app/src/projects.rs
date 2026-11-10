//! Projects view: every local repository in the sidebar (Discord channel list), the selected
//! project in the content area with IDE launchers, the ticket-context action, worktrees and branches.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_git::Checkout;
use ultira_ide::{product_name, short_label};

use crate::hub::Hub;
use crate::scan;
use crate::theme::{self, BLURPLE, BORDER, GREEN, TEXT, TEXT_FAINT, TEXT_MUTED, YELLOW, c};
use crate::ui::{self, TooltipText};

const MAX_BRANCHES: usize = 30;

impl Hub {
    pub(crate) fn open_in(&mut self, ide_id: &str, path: PathBuf, cx: &mut Context<Self>) {
        let Some(ide) = self.catalog.ide(ide_id) else { return };
        self.message = Some(match ultira_ide::open(ide, &path) {
            Ok(()) => format!("Opening {} in {}", path.display(), ide.name).into(),
            Err(err) => format!("Could not open {}: {err:#}", ide.name).into(),
        });
        cx.notify();
    }

    /// Gets `branch` onto disk (switch, existing worktree or new worktree) and opens it.
    pub(crate) fn open_branch(&mut self, index: usize, branch: String, cx: &mut Context<Self>) {
        let Some(project) = self.projects.get(index) else { return };
        let Some((ide_id, _)) = project.preferred.clone() else { return };
        let repo = project.path.clone();
        let catalog = self.catalog.clone();
        self.set_message(format!("Preparing {branch}…"));
        let work_branch = branch.clone();
        self.background(
            cx,
            move || {
                let result = ultira_git::checkout_branch(&repo, &work_branch);
                (result, scan::project(&catalog, &repo))
            },
            move |this, (result, refreshed), cx| {
                this.projects[index] = refreshed;
                match result {
                    Ok(checkout) => {
                        let how = match &checkout {
                            Checkout::AlreadyThere(_) => "already checked out",
                            Checkout::Switched(_) => "switched",
                            Checkout::NewWorktree(_) => "new worktree, main checkout has changes",
                        };
                        this.open_in(&ide_id, checkout.path().to_path_buf(), cx);
                        this.set_message(format!("{branch}: {how}"));
                    }
                    Err(err) => this.set_message(format!("{branch}: {err:#}")),
                }
            },
        );
    }


    pub(crate) fn render_projects_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .child(
                ui::header()
                    .child(div().flex_1().font_semibold().child("Projects"))
                    .child(ui::faint(if self.scanning { "scanning…".to_string() } else { self.visible.len().to_string() })),
            )
            .child(
                div().flex_1().min_h_0().px_2().pt_2().child(
                    uniform_list(
                        "projects",
                        self.visible.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range.map(|row| this.render_project_row(this.visible[row], cx)).collect::<Vec<_>>()
                        }),
                    )
                    .size_full(),
                ),
            )
            .into_any_element()
    }

    fn render_project_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let selected = self.selected == Some(index);
        let ticket = self.context.as_ref().filter(|c| project.has_branch_for(&c.key)).map(|c| c.key.clone());
        let branch = project.branch().unwrap_or("detached").to_string();
        div().pb(px(2.)).child(
            ui::channel(("project", index), selected)
                .h(px(48.))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(index);
                    cx.notify();
                }))
                .child(ide_badge(project.used_by.first().or(project.preferred.as_ref().map(|p| &p.0)), project.used_by.is_empty()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_size(px(14.)).font_medium().truncate().child(project.name.clone()))
                        .child(
                            h_flex()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(c(TEXT_FAINT))
                                .child(Icon::new(IconName::GitBranch).xsmall())
                                .child(div().truncate().child(branch)),
                        ),
                )
                .when(project.dirty_files() > 0, |el| el.child(ui::dot(YELLOW, 8.)))
                .when_some(ticket, |el, _| el.child(ui::dot(GREEN, 8.))),
        )
    }

    pub(crate) fn render_project_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = self.selected else {
            let (title, text) = if self.scanning {
                ("Scanning…", "Looking for git repositories in your project folders.")
            } else {
                ("No project selected", "Pick a project on the left.")
            };
            return ui::empty(IconName::FolderGit2, title, text).into_any_element();
        };
        let project = &self.projects[index];
        let status = project.status.clone().unwrap_or_default();

        let header = ui::header()
            .child(Icon::new(IconName::FolderGit2).small().text_color(c(TEXT_FAINT)))
            .child(div().font_semibold().child(project.name.clone()))
            .child(div().h(px(20.)).w(px(1.)).bg(c(BORDER)))
            .child(ui::faint(short_home(&project.path)).truncate().flex_1())
            .children(project.languages.iter().map(|l| ui::pill(l.label(), BLURPLE)));

        let open = v_flex()
            .gap_3()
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
                                .text_size(px(13.))
                                .text_color(c(TEXT_MUTED))
                                .child(Icon::new(if reason.is_some() { IconName::Sparkles } else { IconName::Clock }).xsmall())
                                .child(reason.unwrap_or_else(|| "last used".into())),
                        ),
                )
            })
            .child(h_flex().flex_wrap().gap_2().children(project.alternatives.iter().map(|s| {
                let path = project.path.clone();
                let id = s.ide_id.clone();
                let button = Button::new(SharedString::from(format!("open-{}", s.ide_id)))
                    .small()
                    .label(product_name(&s.ide_id).to_string())
                    .on_click(cx.listener(move |this, _, _, cx| this.open_in(&id, path.clone(), cx)));
                if s.reason.is_empty() { button } else { button.tooltip(s.reason.clone()) }
            })));

        let worktrees = (status.worktrees.len() > 1).then(|| {
            v_flex()
                .child(ui::category(format!("Worktrees — {}", status.worktrees.len())))
                .children(status.worktrees.iter().enumerate().map(|(i, wt)| {
                    let path = wt.path.clone();
                    let ide = project.preferred.as_ref().map(|p| p.0.clone()).unwrap_or_default();
                    ui::channel(("wt", i), false)
                        .child(Icon::new(IconName::FolderGit2).small().text_color(c(TEXT_FAINT)))
                        .child(div().text_size(px(14.)).text_color(c(TEXT)).flex_shrink_0().child(wt.branch.clone().unwrap_or_else(|| "detached".into())))
                        .child(ui::faint(short_path(&wt.path, &project.path)).flex_1().min_w_0().truncate())
                        .when(wt.is_main, |el| el.child(ui::pill("main", TEXT_MUTED)))
                        .child(
                            ui::icon_button(("open-wt", i), IconName::FolderOpen)
                                .tooltip_text("Open worktree")
                                .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide, path.clone(), cx))),
                        )
                }))
        });

        let branches = v_flex().child(ui::category(format!("Branches — {}", status.branches.len()))).children(
            status.branches.iter().take(MAX_BRANCHES).enumerate().map(|(i, branch)| {
                let current = status.branch.as_deref() == Some(branch);
                let worktree = status.worktree_for(branch).filter(|w| !w.is_main).is_some();
                let is_default = status.default_branch.as_deref() == Some(branch);
                let has_pr = self.prs.pull_requests.iter().any(|p| p.source_branch.as_deref() == Some(branch.as_str()));
                let (b, pr_branch) = (branch.clone(), branch.clone());
                ui::channel(("branch", i), current)
                    .child(Icon::new(if current { IconName::CircleDot } else { IconName::GitBranch }).small().text_color(if current { c(GREEN) } else { c(TEXT_FAINT) }))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(14.)).child(branch.clone()))
                    .when_some(ultira_git::issue_key(branch), |el, key| el.child(ui::pill(key, BLURPLE)))
                    .when(is_default, |el| el.child(ui::pill("default", TEXT_MUTED)))
                    .when(worktree, |el| el.child(ui::pill("worktree", theme::LINK)))
                    .when(current && status.is_dirty(), |el| el.child(ui::pill(format!("{} changed", status.dirty_files), YELLOW)))
                    .when(!is_default && !has_pr, |el| {
                        el.child(
                            ui::icon_button(("branch-pr", i), IconName::GitPullRequestCreate)
                                .tooltip_text("Create pull request")
                                .on_click(cx.listener(move |this, _, window, cx| this.open_pr_dialog(index, pr_branch.clone(), window, cx))),
                        )
                    })
                    .child(
                        ui::icon_button(("open-branch", i), IconName::FolderOpen)
                            .tooltip_text(open_tooltip(current || worktree, status.is_dirty()))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, b.clone(), cx))),
                    )
            }),
        );

        v_flex()
            .size_full()
            .child(header)
            .child(
                ui::main_column("project-page")
                    .child(
                        v_flex()
                            .flex_shrink_0()
                            .px_4()
                            .pt_6()
                            .pb_4()
                            .gap_4()
                            .child(
                                h_flex()
                                    .gap_4()
                                    .child(ide_badge(project.preferred.as_ref().map(|p| &p.0), false).size(px(64.)).rounded(px(20.)).text_size(px(20.)))
                                    .child(
                                        v_flex()
                                            .min_w_0()
                                            .child(div().text_size(px(28.)).font_bold().child(project.name.clone()))
                                            .child(ui::muted(match (&status.branch, &status.remote_url) {
                                                (Some(b), Some(r)) => format!("on {b} · {r}"),
                                                (Some(b), None) => format!("on {b}"),
                                                _ => "detached".into(),
                                            }).truncate()),
                                    ),
                            )
                            .when_some(self.render_context_embed(index, cx), |el, embed| el.child(embed))
                            .child(open),
                    )
                    .children(worktrees.map(|w| div().flex_shrink_0().px_2().child(w)))
                    .child(div().flex_shrink_0().px_2().pb_4().child(branches)),
            )
            .into_any_element()
    }

    /// With a ticket in context: an embed offering to open or create its branch here.
    fn render_context_embed(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let project = &self.projects[index];
        let status = project.status.as_ref()?;
        let existing: Vec<String> = status.branches.iter().filter(|b| ultira_git::branch_mentions(b, &ctx.key)).cloned().collect();
        let (label, branch, hint) = match existing.first() {
            Some(b) => ("Open branch", b.clone(), format!("{b} exists here")),
            None => {
                let name = branch_name(&ctx.key, &ctx.summary);
                let base = status.default_branch.clone().unwrap_or_else(|| "HEAD".into());
                ("Create branch", name.clone(), format!("{name} from {base}"))
            }
        };
        let hint = if status.is_dirty() && status.worktree_for(&branch).is_none() && status.branch.as_deref() != Some(&branch) {
            let files = if status.dirty_files == 1 { "file stays" } else { "files stay" };
            format!("{hint} · opens in a new worktree, your {} changed {files} untouched", status.dirty_files)
        } else {
            hint
        };
        Some(
            ui::embed(GREEN)
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(ui::faint("WORKING ON").font_bold())
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(div().font_bold().text_color(c(GREEN)).child(ctx.key.clone()))
                                        .child(div().font_semibold().truncate().child(ctx.summary.clone())),
                                )
                                .child(ui::faint(hint).truncate()),
                        )
                        .child(
                            Button::new("context-branch")
                                .primary()
                                .small()
                                .icon(if existing.is_empty() { IconName::GitBranchPlus } else { IconName::GitBranch })
                                .label(label)
                                .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, branch.clone(), cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}


fn open_tooltip(on_disk: bool, dirty: bool) -> &'static str {
    if on_disk {
        "Open"
    } else if dirty {
        "Open in a new worktree (keeps your changes untouched)"
    } else {
        "Switch to branch and open"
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

/// `./sub/dir` inside the repo, `~/…` inside home, absolute otherwise.
fn short_path(path: &Path, repo: &Path) -> String {
    if path == repo {
        return ".".into();
    }
    if let Ok(rel) = path.strip_prefix(repo) {
        return format!("./{}", rel.display());
    }
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rel) => format!("~/{}", rel.display()),
        None => path.display().to_string(),
    }
}

/// A JetBrains-style product tile: two letters on the product's brand color.
/// `suggested` tiles are drawn hollow because the IDE never opened the project.
pub(crate) fn ide_badge(ide_id: Option<&String>, suggested: bool) -> Div {
    let base = div().size(px(32.)).flex_shrink_0().rounded(px(10.)).flex().items_center().justify_center();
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
    use super::branch_name;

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
