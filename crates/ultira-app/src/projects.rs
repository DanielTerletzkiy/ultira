//! Projects view: every local repository, the IDEs that know it, and one-click
//! opening onto any branch or worktree. With a ticket context, the ticket's branches come first.

use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ultira_git::Checkout;
use ultira_ide::{product_name, short_label};

use crate::hub::{Hub, empty, row, section};
use crate::scan;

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
        h_flex().size_full().child(self.render_project_list(cx)).child(self.render_project_detail(cx))
    }

    fn render_project_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(420.))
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
                        range.map(|row| this.render_project_row(this.visible[row], cx)).collect::<Vec<_>>()
                    }),
                )
                .size_full(),
            )
    }

    fn render_project_row(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let project = &self.projects[index];
        let theme = cx.theme();
        let selected = self.selected == Some(index);
        let current_issue = project.branch().and_then(ultira_git::issue_key);
        let context_match = self.context.as_ref().filter(|c| project.has_branch_for(&c.key)).map(|c| c.key.clone());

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
            .map(|el| match (context_match, current_issue) {
                (Some(key), _) => el.child(Tag::primary().small().child(key)),
                (None, Some(key)) => el.child(Tag::primary().outline().small().child(key)),
                (None, None) => el,
            })
    }

    fn render_project_detail(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = self.selected else {
            return empty(if self.scanning { "Scanning projects…" } else { "No project selected" }, cx).into_any_element();
        };
        let project = &self.projects[index];
        let theme = cx.theme().clone();
        let status = project.status.clone().unwrap_or_default();

        v_flex()
            .id("project-detail")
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
            .when_some(self.render_context_card(index, cx), |el, card| el.child(card))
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
                            .tooltip(open_tooltip(current || worktree, status.is_dirty()))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_branch(index, b.clone(), cx))),
                    )
            })))
            .into_any_element()
    }

    /// With a ticket in context: open its branch here, or create one from the default branch.
    fn render_context_card(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ctx = self.context.as_ref()?;
        let project = &self.projects[index];
        let status = project.status.as_ref()?;
        let theme = cx.theme();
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
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.primary.opacity(0.5))
                .bg(theme.primary.opacity(0.08))
                .child(Icon::new(IconName::Crosshair).text_color(theme.primary))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .text_sm()
                                .child(div().font_semibold().child(ctx.key.clone()))
                                .child(div().truncate().child(ctx.summary.clone())),
                        )
                        .child(div().text_xs().text_color(theme.muted_foreground).child(hint))
                        .when(existing.len() > 1, |el| {
                            el.child(div().text_xs().text_color(theme.muted_foreground).child(format!("also: {}", existing[1..].join(", "))))
                        }),
                )
                .child(
                    Button::new("context-branch")
                        .primary()
                        .small()
                        .icon(if existing.is_empty() { IconName::GitBranchPlus } else { IconName::GitBranch })
                        .label(label)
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
pub(crate) fn ide_badge(ide_id: Option<&String>, suggested: bool, cx: &App) -> Div {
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
