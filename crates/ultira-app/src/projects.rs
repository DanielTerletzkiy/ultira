//! Projects view: every local repository, the IDEs that know it, and one-click
//! opening onto any branch or worktree. With a ticket context, the ticket's branches come first.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_git::Checkout;
use ultira_ide::{product_name, short_label};

use crate::hub::{Hub, row, section};
use crate::scan;
use crate::theme::{self, DIVIDER, ITEM, PRIMARY, TEXT_FAINT, TEXT_MUTED, c, tint};
use crate::ui::{self, TooltipText};

const MAX_BRANCHES: usize = 25;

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

    pub(crate) fn render_projects(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .gap_2()
            .items_stretch()
            .child(self.render_project_list(cx))
            .child(self.render_project_detail(cx))
    }

    fn render_project_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        ui::card()
            .w(px(460.))
            .flex_shrink_0()
            .h_full()
            .child(ui::card_header(
                IconName::FolderGit2,
                "Projects",
                div().text_color(c(TEXT_MUTED)).child(self.visible.len().to_string()),
            ))
            .child(
                div().flex_1().min_h_0().p_2().child(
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
    }

    fn render_project_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let selected = self.selected == Some(index);
        let context_match = self.context.as_ref().filter(|c| project.has_branch_for(&c.key)).map(|c| c.key.clone());
        let branch = project.branch().unwrap_or("detached").to_string();
        let issue = ultira_git::issue_key(&branch);

        div().pb_1().child(
            ui::item(("project", index))
                .h(px(56.))
                .pl_2()
                .pr_3()
                .gap_3()
                .when(selected, |el| el.bg(tint(PRIMARY, 0.16)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(index);
                    cx.notify();
                }))
                .child(ide_badge(project.used_by.first().or(project.preferred.as_ref().map(|p| &p.0)), project.used_by.is_empty()))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_semibold()
                                .truncate()
                                .when(selected, |el| el.text_color(c(PRIMARY)))
                                .child(project.name.clone()),
                        )
                        .child(ui::faint(short_home(&project.path)).truncate()),
                )
                .when(project.dirty_files() > 0, |el| el.child(ui::chip(project.dirty_files().to_string(), theme::WARNING)))
                .child(
                    div().flex_shrink_0().max_w(px(150.)).truncate().text_size(px(11.)).font_bold().child(match (context_match, issue) {
                        (Some(key), _) => div().text_color(c(PRIMARY)).child(ui::spaced(&key)),
                        (None, Some(key)) => div().text_color(c(PRIMARY)).child(ui::spaced(&key)),
                        (None, None) => div().text_color(c(TEXT_FAINT)).child(ui::spaced(&branch.to_uppercase())),
                    }),
                ),
        )
    }

    fn render_project_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = self.selected else {
            return ui::card()
                .flex_1()
                .h_full()
                .child(ui::empty(if self.scanning { "Scanning projects…" } else { "No project selected" }))
                .into_any_element();
        };
        let project = &self.projects[index];
        let status = project.status.clone().unwrap_or_default();

        let open_actions = v_flex()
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
                                .text_size(px(13.))
                                .text_color(c(TEXT_MUTED))
                                .child(Icon::new(if reason.is_some() { IconName::Sparkles } else { IconName::Clock }).xsmall())
                                .child(reason.unwrap_or_else(|| "last used".into())),
                        ),
                )
            })
            .child(h_flex().flex_wrap().gap_1().children(project.alternatives.iter().map(|s| {
                let path = project.path.clone();
                let id = s.ide_id.clone();
                let button = ui::tab(SharedString::from(format!("open-{}", s.ide_id)), product_name(&s.ide_id).to_string(), None, false)
                    .h(px(30.))
                    .text_size(px(14.))
                    .bg(c(ITEM))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_in(&id, path.clone(), cx)));
                if s.reason.is_empty() { button } else { button.tooltip_text(s.reason.clone()) }
            })));

        let worktrees = (status.worktrees.len() > 1).then(|| {
            v_flex().gap_1().child(section("Worktrees", IconName::GitFork, cx)).children(status.worktrees.iter().enumerate().map(|(i, wt)| {
                let path = wt.path.clone();
                let ide = project.preferred.as_ref().map(|p| p.0.clone()).unwrap_or_default();
                let branch = wt.branch.clone().unwrap_or_else(|| "detached".into());
                row(("wt", i), cx)
                    .child(Icon::new(IconName::FolderGit2).small().text_color(c(TEXT_MUTED)))
                    .child(div().font_medium().child(branch))
                    .child(ui::faint(short_path(&wt.path, &project.path)).flex_1().min_w_0().truncate())
                    .when(wt.is_main, |el| el.child(ui::chip("MAIN", theme::SECONDARY)))
                    .child(
                        ui::icon_button(("open-wt", i), IconName::FolderOpen, PRIMARY)
                            .size(px(30.))
                            .tooltip_text("Open worktree")
                            .on_click(cx.listener(move |this, _, _, cx| this.open_in(&ide, path.clone(), cx))),
                    )
            }))
        });

        let branches = v_flex().gap_1().child(section("Branches", IconName::GitBranch, cx)).children(
            status.branches.iter().take(MAX_BRANCHES).enumerate().map(|(i, branch)| {
                let current = status.branch.as_deref() == Some(branch);
                let worktree = status.worktree_for(branch).filter(|w| !w.is_main).is_some();
                let is_default = status.default_branch.as_deref() == Some(branch);
                let b = branch.clone();
                row(("branch", i), cx)
                    .when(current, |el| el.bg(tint(PRIMARY, 0.1)))
                    .child(
                        Icon::new(if current { IconName::CircleDot } else { IconName::GitBranch })
                            .small()
                            .text_color(if current { c(PRIMARY) } else { c(TEXT_MUTED) }),
                    )
                    .child(div().flex_1().min_w_0().truncate().when(current, |d| d.font_semibold().text_color(c(PRIMARY))).child(branch.clone()))
                    .when_some(ultira_git::issue_key(branch), |el, key| {
                        el.child(div().text_size(px(11.)).font_bold().text_color(c(PRIMARY)).child(ui::spaced(&key)))
                    })
                    .when(is_default, |el| el.child(ui::chip("DEFAULT", theme::SECONDARY)))
                    .when(worktree, |el| el.child(ui::chip("WORKTREE", theme::INFO)))
                    .when(current && status.is_dirty(), |el| el.child(ui::chip(format!("{} CHANGED", status.dirty_files), theme::WARNING)))
                    .child(
                        ui::icon_button(("open-branch", i), IconName::FolderOpen, PRIMARY)
                            .size(px(30.))
                            .tooltip_text(open_tooltip(current || worktree, status.is_dirty()))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, b.clone(), cx))),
                    )
            }),
        );

        ui::card()
            .flex_1()
            .h_full()
            .child(
                h_flex()
                    .flex_shrink_0()
                    .px_3()
                    .py_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(c(DIVIDER))
                    .child(ide_badge(project.preferred.as_ref().map(|p| &p.0), false).size(px(56.)).text_size(px(18.)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().text_size(px(22.)).truncate().child(project.name.clone()))
                            .child(ui::faint(project.path.display().to_string()).truncate()),
                    )
                    .children(project.languages.iter().map(|l| ui::chip(l.label().to_uppercase(), PRIMARY))),
            )
            .child(
                v_flex()
                    .id("project-detail")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .gap_5()
                    // Children of a scrolling flex column must not shrink, or long lists squash them.
                    .when_some(self.render_context_card(index, cx), |el, card| el.child(div().flex_shrink_0().child(card)))
                    .child(open_actions.flex_shrink_0())
                    .children(worktrees.map(|w| w.flex_shrink_0()))
                    .child(branches.flex_shrink_0()),
            )
            .into_any_element()
    }

    /// With a ticket in context: open its branch here, or create one from the default branch.
    fn render_context_card(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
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
            h_flex()
                .gap_3()
                .pr_3()
                .rounded(px(6.))
                .overflow_hidden()
                .bg(tint(PRIMARY, 0.12))
                .child(ui::status_tile(ctx.status.category, 56.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().text_size(px(12.)).font_bold().text_color(c(PRIMARY)).child(ui::spaced(&ctx.key)))
                                .child(div().font_semibold().truncate().child(ctx.summary.clone())),
                        )
                        .child(ui::faint(hint).truncate())
                        .when(existing.len() > 1, |el| el.child(ui::faint(format!("also: {}", existing[1..].join(", "))))),
                )
                .child(
                    ui::text_button("context-branch", label, PRIMARY)
                        .bg(tint(PRIMARY, 0.14))
                        .h(px(34.))
                        .px_3()
                        .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, branch.clone(), cx))),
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
    let base = div().size(px(40.)).flex_shrink_0().rounded(px(6.)).flex().items_center().justify_center();
    let base = base.text_size(px(13.)).font_bold();
    let Some(id) = ide_id else {
        return base.border_1().border_color(c(DIVIDER)).text_color(c(TEXT_MUTED)).child("?");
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
