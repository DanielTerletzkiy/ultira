//! A pull request's own page: its header (title, branches, author, state, reviewers and their
//! verdicts, the build, the description and the side panel's actions), its Changes (the changed
//! files and a read-only unified diff per file, with the comments on its lines) and its Timeline.
//!
//! A click on a PR row still opens the quick side panel; the page opens from that panel's
//! button, from Enter on the Pull requests list, from a double-click on a PR row anywhere and
//! from ⌘K. Esc, Back (⌘[) or the back button return to the list as it was: the page opens over
//! the view you were on, which keeps its selection, and its scroll position is kept in the
//! [`PrPages`] scroll handles while the page covers it.
//!
//! The diff is one virtualized list (GPUI's `list`): a row per file header, hunk header, diff
//! line and comment thread, so a PR with thousands of lines scrolls as smoothly as a short one.
//! Diffs load as their files come into view; large ones are folded ("Show anyway"), binary
//! ones say so.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::{ActiveTheme, Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_forge::changes::{ChangedFile, FileDiff, FileStatus, LineKind};
use ultira_forge::timeline::{Activity, Event, EventKind, Side, Thread};
use ultira_forge::{BuildState, PrState, Provider, PullRequest, Review};

use crate::hub::Hub;
use crate::theme::{self, BLUE, BORDER, BORDER_SUBTLE, GREEN, RED, TEXT, TEXT_FAINT, TEXT_MUTED, VIOLET, c, tint};
use crate::tickets::ago;
use crate::ui::{self, TooltipText};

/// A second click within this long makes a double-click: on Home and the ticket page a single
/// click waits that long before it opens the side panel (it leaves the page).
const DOUBLE_CLICK: Duration = Duration::from_millis(350);
/// Rows above and below the visible ones whose files' diffs load before they scroll in.
const LOAD_AHEAD: usize = 60;
/// Data Center diffs are asked for a file at a time: this many at once.
const DIFFS_AT_ONCE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageTab {
    Changes,
    Timeline,
}

/// Something the page fetches.
#[derive(Debug, Clone)]
enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(value) => Some(value),
            _ => None,
        }
    }
}

/// One open PR page.
pub(crate) struct PrPage {
    /// The PR's identity.
    pub(crate) id: String,
    /// The PR as it was when the page opened; the lists' fresher copy wins (see [`Hub::page_pr`]).
    pr: PullRequest,
    pub(crate) tab: PageTab,
    files: Load<Vec<ChangedFile>>,
    /// Diffs by path, as they come in.
    diffs: HashMap<String, Load<Arc<FileDiff>>>,
    /// Large files shown anyway.
    shown_anyway: HashSet<String>,
    activity: Load<Arc<Activity>>,
    description_open: bool,
    /// The merge checks listed one by one, not just their one-line summary.
    checks_open: bool,
    /// ⌘R reads the merge checks again.
    checks_loading: bool,
    /// The header above the tabs, which scrolls when the page is short (a high zoom).
    head_scroll: ScrollHandle,
    list: ListState,
    rows: Rc<Vec<Row>>,
    /// The zoom the list's rows were measured at.
    zoom: u32,
    /// The file the keys (j/k) and the file list stand on.
    file_cursor: Option<usize>,
    /// Fetches of this generation count; a refresh starts a new one.
    generation: u32,
}

/// The PR page, the double-click timer, and the scroll positions of the lists it opens from.
#[derive(Default)]
pub(crate) struct PrPages {
    pub(crate) open: Option<PrPage>,
    clicks: u32,
    /// The PR a first click was on, and when.
    first_click: Option<(String, std::time::Instant)>,
    generations: u32,
    /// The Pull requests list's scroll position.
    pub(crate) prs_scroll: ScrollHandle,
    /// Home's.
    pub(crate) home_scroll: ScrollHandle,
    /// The open ticket page's, with its key: another ticket starts at the top.
    ticket_scroll: RefCell<(String, ScrollHandle)>,
}

impl PrPages {
    /// The scroll position of ticket `key`'s page.
    pub(crate) fn ticket_scroll(&self, key: &str) -> ScrollHandle {
        let mut held = self.ticket_scroll.borrow_mut();
        if held.0 != key {
            *held = (key.to_string(), ScrollHandle::new());
        }
        held.1.clone()
    }
}

/// One row of the diff list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row {
    File(usize),
    Loading(usize),
    Failed(usize),
    Binary(usize),
    /// Folded: (file, its lines).
    Large(usize, usize),
    Omitted(usize),
    Empty(usize),
    Hunk(usize, usize),
    Line(usize, usize, usize),
    /// A comment thread (index into the activity's threads).
    Thread(usize, usize),
    Gap,
}

impl Row {
    fn file(self) -> Option<usize> {
        match self {
            Row::File(f) | Row::Loading(f) | Row::Failed(f) | Row::Binary(f) | Row::Large(f, _) | Row::Omitted(f) | Row::Empty(f) | Row::Hunk(f, _) | Row::Line(f, ..) | Row::Thread(f, _) => Some(f),
            Row::Gap => None,
        }
    }
}

/// Where a file's diff stands, for [`build_rows`].
enum FileState<'a> {
    Loading,
    Failed,
    Ready(&'a FileDiff),
}

/// The rows of the diff list: each file's header, then its hunks and lines with the comment
/// threads under the lines they are on. Threads on a line the diff doesn't show (outdated, or
/// outside the hunks) and on the file itself come right under its header. A large diff is
/// folded unless `shown` says otherwise.
fn build_rows<'a>(files: &[ChangedFile], state: impl Fn(usize) -> FileState<'a>, threads: &[Thread], shown: impl Fn(&str) -> bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for (f, file) in files.iter().enumerate() {
        rows.push(Row::File(f));
        let mine: Vec<usize> = threads.iter().enumerate().filter(|(_, t)| t.path.as_deref() == Some(file.path.as_str())).map(|(i, _)| i).collect();
        let lines_shown = match state(f) {
            FileState::Ready(diff) if !diff.binary && diff.omitted.is_none() && !diff.hunks.is_empty() && (!diff.is_large() || shown(&file.path)) => Some(diff),
            _ => None,
        };
        // Where each thread goes: (hunk, line) of its line, or under the header.
        let at = |t: usize| -> Option<(usize, usize)> {
            let thread = &threads[t];
            let (diff, line) = (lines_shown?, thread.line?);
            diff.hunks.iter().enumerate().find_map(|(h, hunk)| {
                hunk.lines.iter().position(|l| match thread.side {
                    Side::New => l.new == Some(line) && l.kind != LineKind::Removed,
                    Side::Old => l.old == Some(line) && l.kind != LineKind::Added,
                })
                .map(|l| (h, l))
            })
        };
        let placed: Vec<(usize, Option<(usize, usize)>)> = mine.iter().map(|&t| (t, at(t))).collect();
        rows.extend(placed.iter().filter(|(_, at)| at.is_none()).map(|(t, _)| Row::Thread(f, *t)));
        match state(f) {
            FileState::Loading => rows.push(Row::Loading(f)),
            FileState::Failed => rows.push(Row::Failed(f)),
            FileState::Ready(diff) if diff.binary || (file.binary && diff.hunks.is_empty()) => rows.push(Row::Binary(f)),
            FileState::Ready(diff) if diff.omitted.is_some() && diff.hunks.is_empty() => rows.push(Row::Omitted(f)),
            FileState::Ready(diff) if diff.hunks.is_empty() => rows.push(Row::Empty(f)),
            FileState::Ready(diff) if lines_shown.is_none() => rows.push(Row::Large(f, diff.line_count())),
            FileState::Ready(diff) => {
                for (h, hunk) in diff.hunks.iter().enumerate() {
                    rows.push(Row::Hunk(f, h));
                    for l in 0..hunk.lines.len() {
                        rows.push(Row::Line(f, h, l));
                        rows.extend(placed.iter().filter(|(_, at)| *at == Some((h, l))).map(|(t, _)| Row::Thread(f, *t)));
                    }
                }
                if diff.omitted.is_some() {
                    rows.push(Row::Omitted(f));
                }
            }
        }
        rows.push(Row::Gap);
    }
    rows
}

/// What changed between two row lists, as one splice: (start, old end, new count).
fn splice_of(old: &[Row], new: &[Row]) -> Option<(usize, usize, usize)> {
    if old == new {
        return None;
    }
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    Some((prefix, old.len() - suffix, new.len() - suffix - prefix))
}

/// What the diff list's rows are drawn from (cloned into its render callback).
struct DiffModel {
    pr: PullRequest,
    files: Vec<ChangedFile>,
    diffs: Vec<Option<Arc<FileDiff>>>,
    errors: Vec<Option<String>>,
    threads: Vec<Thread>,
    rows: Rc<Vec<Row>>,
    hub: WeakEntity<Hub>,
    mono: SharedString,
    me: Vec<String>,
}

impl Hub {
    /// The PR the page shows: the lists' fresher copy (a verdict given, a merge), else the one it
    /// opened with.
    pub(crate) fn page_pr(&self) -> Option<PullRequest> {
        let page = self.pr_page.open.as_ref()?;
        Some(self.pr_by_id(&page.id).cloned().unwrap_or_else(|| page.pr.clone()))
    }

    /// The page is open on the PR `id`.
    pub(crate) fn pr_page_shows(&self, id: &str) -> bool {
        self.pr_page.open.as_ref().is_some_and(|p| p.id == id)
    }

    /// Opens the PR's page over the view you are on (whose list stays as it is underneath).
    pub(crate) fn open_pr_page(&mut self, id: &str, cx: &mut Context<Self>) {
        // A pending single click (the side panel) is off: this was a double-click.
        self.pr_page.clicks += 1;
        if self.pr_page_shows(id) {
            return;
        }
        let Some(pr) = self.pr_by_id(id).or_else(|| self.known_prs().find(|p| p.identity() == id)).cloned() else {
            self.toast(crate::toast::ToastKind::Failed, "That pull request isn't in your lists any more", None);
            cx.notify();
            return;
        };
        self.activity.mark_read(|e| e.tag.ends_with(&pr.url));
        // Its ticket chips: looked up if no list has them, and where they can go for their menus.
        self.want_pr_tickets(&pr, cx);
        self.pr_page.generations += 1;
        self.pr_page.open = Some(PrPage {
            id: id.to_string(),
            pr,
            tab: PageTab::Changes,
            files: Load::Loading,
            diffs: HashMap::new(),
            shown_anyway: HashSet::new(),
            activity: Load::Loading,
            description_open: false,
            checks_open: false,
            checks_loading: false,
            head_scroll: ScrollHandle::new(),
            list: ListState::new(0, ListAlignment::Top, gpui_kit::px(600.)),
            rows: Rc::new(Vec::new()),
            zoom: theme::zoom_percent(),
            file_cursor: None,
            generation: self.pr_page.generations,
        });
        self.load_page_files(cx);
        self.load_page_activity(cx);
        cx.notify();
    }

    /// Back to the list it opened over.
    pub(crate) fn close_pr_page(&mut self, cx: &mut Context<Self>) {
        if self.pr_page.open.take().is_some() {
            cx.notify();
        }
    }

    /// ⌘R on the page: its files, diffs, timeline and merge checks again.
    pub(crate) fn refresh_pr_page(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.pr_page.open.as_mut() else { return };
        self.pr_page.generations += 1;
        page.generation = self.pr_page.generations;
        page.files = Load::Loading;
        page.diffs.clear();
        page.activity = Load::Loading;
        let id = page.id.clone();
        self.load_page_files(cx);
        self.load_page_activity(cx);
        self.load_page_merge_checks(cx);
        self.refresh_pr(&id, cx);
    }

    /// The provider's merge checks of the page's PR, read again (open PRs: the page shows them
    /// only for those). They go on the lists' copies too, as after a merge's own read.
    fn load_page_merge_checks(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = self.page_pr().filter(|pr| pr.state == PrState::Open) else { return };
        let Some(page) = self.pr_page.open.as_mut() else { return };
        page.checks_loading = true;
        let (forges, generation) = (self.forges.clone(), page.generation);
        self.background(cx, move || forges.merge_checks(&pr), move |this, result, _| {
            let Some(page) = this.pr_page.open.as_mut().filter(|p| p.generation == generation) else { return };
            page.checks_loading = false;
            // Not connected (any more): what was read before stays.
            let Ok(checks) = result else { return };
            page.pr.merge_checks = checks.clone();
            let id = page.id.clone();
            this.edit_pr(&id, |p| p.merge_checks = checks.clone());
        });
    }

    /// Something was done to the PR from Ultira (a comment, a verdict, a merge): its timeline is
    /// read again, if its page is open.
    pub(crate) fn pr_page_changed(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.pr_page_shows(id) {
            self.load_page_activity(cx);
        }
    }

    /// A PR row's click. A double-click opens the page of the PR its first click was on: that
    /// click opened the side panel, which can move the rows under the second. A single click opens
    /// the side panel: with `wait`, once no second click came (on Home and the ticket page it
    /// leaves the page the second click would land on); without, the caller does it right away
    /// when this says it was one (the Pull requests list).
    pub(crate) fn click_pr_row(&mut self, id: String, clicks: usize, wait: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if clicks >= 2 {
            let first = self.pr_page.first_click.take().filter(|(_, at)| at.elapsed() < 2 * DOUBLE_CLICK).map_or(id, |(first, _)| first);
            self.open_pr_page(&first, cx);
            return false;
        }
        self.pr_page.first_click = Some((id.clone(), std::time::Instant::now()));
        if !wait {
            return true;
        }
        self.pr_page.clicks += 1;
        let ticket = self.pr_page.clicks;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DOUBLE_CLICK).await;
            this.update_in(cx, |this, window, cx| {
                if this.pr_page.clicks == ticket {
                    this.open_pr(&id, Some(window), cx);
                }
            })
            .ok();
        })
        .detach();
        false
    }

    fn load_page_files(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.pr_page.open.as_ref() else { return };
        let (forges, pr, generation) = (self.forges.clone(), self.page_pr().unwrap_or_else(|| page.pr.clone()), page.generation);
        self.background(cx, move || forges.pr_files(&pr).map_err(|e| format!("{e:#}")), move |this, result, _| {
            let Some(page) = this.pr_page.open.as_mut().filter(|p| p.generation == generation) else { return };
            page.files = match result {
                Ok(files) => Load::Ready(files),
                Err(err) => Load::Failed(err),
            };
        });
    }

    fn load_page_activity(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.pr_page.open.as_ref() else { return };
        let (forges, pr, generation) = (self.forges.clone(), self.page_pr().unwrap_or_else(|| page.pr.clone()), page.generation);
        self.background(cx, move || forges.pr_activity(&pr).map_err(|e| format!("{e:#}")), move |this, result, _| {
            let Some(page) = this.pr_page.open.as_mut().filter(|p| p.generation == generation) else { return };
            // A reload that fails keeps what was there, saying so on the page.
            page.activity = match (result, &page.activity) {
                (Ok(activity), _) => Load::Ready(Arc::new(activity)),
                (Err(_), Load::Ready(kept)) => Load::Ready(kept.clone()),
                (Err(err), _) => Load::Failed(err),
            };
        });
    }

    /// Diffs of the files in or near view that aren't loaded yet. Bitbucket Cloud gives them all
    /// in one answer; Data Center a file at a time; GitHub's are in the file list.
    fn load_visible_diffs(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.pr_page.open.as_mut().filter(|p| p.tab == PageTab::Changes) else { return };
        let Some(files) = page.files.ready() else { return };
        if files.is_empty() {
            return;
        }
        let top = page.list.logical_scroll_top().item_ix;
        let mut near: Vec<usize> = Vec::new();
        for row in page.rows.iter().skip(top.saturating_sub(LOAD_AHEAD / 2)).take(LOAD_AHEAD * 2) {
            if let Some(f) = row.file().filter(|f| !near.contains(f)) {
                near.push(f);
            }
        }
        if page.rows.is_empty() {
            near.extend(0..files.len().min(DIFFS_AT_ONCE));
        }
        if let Some(f) = page.file_cursor.filter(|f| !near.contains(f)) {
            near.insert(0, f);
        }
        let in_flight = page.diffs.values().filter(|d| matches!(d, Load::Loading)).count();
        let whole = page.pr.provider == Provider::BitbucketCloud;
        let room = if whole { usize::from(in_flight == 0) } else { DIFFS_AT_ONCE.saturating_sub(in_flight) };
        let wanted: Vec<ChangedFile> = near.into_iter().filter_map(|f| files.get(f)).filter(|f| !page.diffs.contains_key(&f.path)).take(room.max(usize::from(whole))).cloned().collect();
        if wanted.is_empty() || room == 0 {
            return;
        }
        // The whole diff answers for every file: they all wait for it.
        let waiting: Vec<String> = if whole { files.iter().map(|f| f.path.clone()).filter(|p| !page.diffs.contains_key(p)).collect() } else { wanted.iter().map(|f| f.path.clone()).collect() };
        for path in &waiting {
            page.diffs.insert(path.clone(), Load::Loading);
        }
        let (forges, pr, generation) = (self.forges.clone(), page.pr.clone(), page.generation);
        self.background(cx, move || forges.file_diffs(&pr, &wanted).map_err(|e| format!("{e:#}")), move |this, result, _| {
            let Some(page) = this.pr_page.open.as_mut().filter(|p| p.generation == generation) else { return };
            match result {
                Ok(diffs) => {
                    for diff in diffs {
                        page.diffs.insert(diff.path.clone(), Load::Ready(Arc::new(diff)));
                    }
                    // Asked for and not in the answer: nothing to show.
                    for path in waiting {
                        page.diffs.entry(path.clone()).and_modify(|d| {
                            if matches!(d, Load::Loading) {
                                *d = Load::Ready(Arc::new(FileDiff { path, ..FileDiff::default() }));
                            }
                        });
                    }
                }
                Err(err) => {
                    for path in waiting {
                        page.diffs.insert(path, Load::Failed(err.clone()));
                    }
                }
            }
        });
    }

    /// On every render, before the page is drawn: the diff list's rows follow what loaded (one
    /// splice, so the rows around keep their place and measured heights), its heights a zoom
    /// change, and the diffs in view load.
    pub(crate) fn sync_pr_page(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.pr_page.open.as_mut() else { return };
        let threads: &[Thread] = page.activity.ready().map_or(&[], |a| &a.threads);
        let rows = match page.files.ready() {
            Some(files) => {
                let diffs = &page.diffs;
                let shown = &page.shown_anyway;
                build_rows(
                    files,
                    |f| match diffs.get(&files[f].path) {
                        Some(Load::Ready(diff)) => FileState::Ready(diff),
                        Some(Load::Failed(_)) => FileState::Failed,
                        _ => FileState::Loading,
                    },
                    threads,
                    |path| shown.contains(path),
                )
            }
            None => Vec::new(),
        };
        if let Some((start, end, count)) = splice_of(&page.rows, &rows) {
            page.list.splice(start..end, count);
            page.rows = Rc::new(rows);
        }
        let zoom = theme::zoom_percent();
        if page.zoom != zoom {
            page.zoom = zoom;
            page.list.remeasure();
        }
        self.load_visible_diffs(cx);
    }

    pub(crate) fn set_page_tab(&mut self, tab: PageTab, cx: &mut Context<Self>) {
        if let Some(page) = self.pr_page.open.as_mut() {
            page.tab = tab;
            cx.notify();
        }
    }

    /// j/k on the page: the next or previous file, scrolled to.
    pub(crate) fn step_page_file(&mut self, by: isize, cx: &mut Context<Self>) {
        let Some(page) = self.pr_page.open.as_mut() else { return };
        let count = page.files.ready().map_or(0, Vec::len);
        if count == 0 {
            return;
        }
        // From the file in view when the cursor isn't on one yet.
        let shown = page.rows.get(page.list.logical_scroll_top().item_ix).and_then(|r| r.file());
        let next = match page.file_cursor.or(shown) {
            None => 0,
            Some(at) if page.file_cursor.is_none() && by > 0 => at,
            Some(at) => at.saturating_add_signed(by).min(count - 1),
        };
        self.show_page_file(next, cx);
    }

    /// Scrolls the diff to file `f` (the Changes tab shows).
    fn show_page_file(&mut self, f: usize, cx: &mut Context<Self>) {
        let Some(page) = self.pr_page.open.as_mut() else { return };
        page.tab = PageTab::Changes;
        page.file_cursor = Some(f);
        if let Some(ix) = page.rows.iter().position(|r| *r == Row::File(f)) {
            page.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: gpui_kit::px(0.) });
        }
        cx.notify();
    }

    fn show_anyway(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(page) = self.pr_page.open.as_mut() {
            page.shown_anyway.insert(path);
            cx.notify();
        }
    }

    pub(crate) fn render_pr_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let (Some(page), Some(pr)) = (self.pr_page.open.as_ref(), self.page_pr()) else { return div().into_any_element() };
        let me = self.me_names();
        let review = self.review_of(&pr);
        let (label, hex) = crate::pulls::badge(&pr, review);
        let branches = match (&pr.source_branch, &pr.target_branch) {
            (Some(s), Some(t)) => format!("{s} → {t}"),
            (Some(s), None) => s.clone(),
            _ => String::new(),
        };
        let subtitle = [format!("#{}", pr.number), pr.repo.clone(), branches].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
        let target = pr.clone();
        let act = |button: Stateful<Div>, run: fn(&mut Hub, &PullRequest, &mut Context<Hub>), cx: &mut Context<Hub>| {
            let pr = target.clone();
            button.on_click(cx.listener(move |this, _, _, cx| run(this, &pr, cx)))
        };

        let title = h_flex()
            .flex_shrink_0()
            .pl_5()
            .child(ui::icon_button("pr-page-back", IconName::ChevronLeft).tooltip_key("Back to the list", "Esc").on_click(cx.listener(|this, _, _, cx| this.close_pr_page(cx))))
            .child(
                crate::shell::page_header(pr.title.clone(), subtitle)
                    .pl_4()
                    .flex_1()
                    .min_w_0()
                    .child(ui::refresh_button("pr-page-refresh", matches!(page.files, Load::Loading) || matches!(page.activity, Load::Loading) || page.checks_loading).tooltip_key("Refresh", "⌘R").on_click(cx.listener(|this, _, _, cx| this.refresh_pr_page(cx)))),
            );

        // Who, where it stands, who reviews and how the build went.
        let build = match (pr.build, pr.details) {
            (Some(b), _) => {
                let (icon, hex) = build_icon(b.state);
                h_flex().gap_1p5().child(Icon::new(icon).small().text_color(c(hex))).child(format!("{} of {} checks passed", b.passed, b.total))
            }
            (None, true) => h_flex().child("No builds"),
            (None, false) => h_flex().child("Builds not loaded yet"),
        };
        let facts = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .px_8()
            .gap_x_5()
            .gap_y_2()
            .text_size(px(14.))
            .text_color(c(TEXT_MUTED))
            .child(ui::pill(label, hex))
            .child(h_flex().gap_2().child(ui::avatar_img(&pr.author, pr.author_avatar.as_deref(), 22.)).child(format!("{} · updated {}", pr.author, ago(&pr.updated))))
            .child(build.id("pr-page-build").when_some(pr.build_link().map(str::to_string), |el, url| {
                el.cursor_pointer().hover(|el| el.text_color(c(TEXT))).tooltip_text("Open the build").on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url))
            }))
            .when_some(pr.tasks.filter(|t| t.total > 0), |el, tasks| el.child(format!("{} of {} tasks open", tasks.open, tasks.total)))
            .children(pr.reviewers.iter().enumerate().map(|(i, r)| {
                let (verdict, vhex) = verdict_words(r.review);
                let you = me.iter().any(|m| m.eq_ignore_ascii_case(&r.name));
                let ring = match r.review {
                    Review::Approved => c(GREEN),
                    Review::ChangesRequested => c(RED),
                    Review::Pending => c(theme::CARD),
                };
                h_flex()
                    .id(("pr-page-reviewer", i))
                    .gap_1p5()
                    .child(ui::avatar_img(&r.name, r.avatar.as_deref(), 22.).border_2().border_color(ring))
                    .child(div().text_color(c(TEXT)).child(if you { format!("{} (you)", r.name) } else { r.name.clone() }))
                    .child(div().text_color(c(vhex)).child(verdict))
            }))
            .when(pr.reviewers.is_empty(), |el| el.child(if pr.details { "No reviewers" } else { "Reviewers not loaded yet" }))
            .children(self.review_running(&pr));

        // The side panel's actions, the same Hub methods.
        let actions = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .px_8()
            .pt_3()
            .gap_2()
            .children(self.review_buttons(&pr, cx))
            .child(act(ui::outline_button("pr-page-checkout", Some(IconName::GitBranch), "Check out"), Hub::checkout_pr, cx).tooltip_key(
                match self.checkout_target(&pr) {
                    Ok(_) if self.checkout_opens_in_place(&pr) => "Open the branch in the IDE where it's checked out".to_string(),
                    Ok((i, _)) => format!("Check the branch out in a new worktree next to {} and open it in the IDE (asks first)", self.projects[i].name),
                    Err(why) => why,
                },
                "C",
            ))
            .child(act(ui::outline_button("pr-page-comment", Some(IconName::MessageSquarePlus), "Comment"), Hub::comment_pr, cx).tooltip_key("Write a comment", "W"))
            .when(pr.state == PrState::Merged, |el| {
                let merged = pr.clone();
                el.child(ui::outline_button("pr-page-wrap-up", Some(IconName::ListChecks), "Wrap up").tooltip_text("The ticket, the branch, its worktree").on_click(cx.listener(move |this, _, _, cx| this.open_wrap_up(merged.clone(), cx))))
            })
            .child(act(ui::outline_button("pr-page-open", Some(IconName::ExternalLink), format!("Open in {}", pr.provider.label())), |_, pr, cx| crate::sandbox::open_url(cx, &pr.url), cx).tooltip_key("Open it in the browser", "O"))
            .child(
                Button::new("pr-page-more")
                    .outline()
                    .icon(IconName::Ellipsis)
                    .tooltip(format!("{}, merge, its build and the rest", crate::review::decline_label(pr.provider)))
                    .dropdown_menu_with_anchor(Anchor::TopRight, self.pr_menu(&pr, cx)),
            );

        let description = self.render_page_description(page, cx);
        let tickets = self.render_pr_tickets("page", &pr, cx).map(|row| div().flex_shrink_0().px_8().pt_3().child(row));
        let checks = self.render_page_checks(page, &pr, cx);

        let (files_count, events_count) = (page.files.ready().map(Vec::len), page.activity.ready().map(|a| a.events.len()));
        let tab = page.tab;
        let seg = |id: &'static str, label: String, value: PageTab, key: &'static str| {
            ui::segment(id, label, tab == value).tooltip_key(if value == PageTab::Changes { "The changed files and their diffs" } else { "What happened, in date order" }, key).on_click(cx.listener(move |this, _, _, cx| this.set_page_tab(value, cx)))
        };
        let count = |n: Option<usize>, noun: &str| n.map_or_else(|| noun.to_string(), |n| format!("{noun} · {n}"));
        let tabs = h_flex()
            .flex_shrink_0()
            .px_8()
            .pt_4()
            .pb_3()
            .gap_3()
            .child(ui::segmented().child(seg("pr-tab-changes", count(files_count, "Changes"), PageTab::Changes, "1")).child(seg("pr-tab-timeline", count(events_count, "Timeline"), PageTab::Timeline, "2")))
            .child(div().flex_1())
            .children(page.files.ready().map(|files| {
                let (added, removed) = files.iter().fold((0, 0), |(a, r), f| {
                    let (fa, fr) = self.file_counts(page, f);
                    (a + fa.unwrap_or(0), r + fr.unwrap_or(0))
                });
                h_flex().gap_2().text_size(px(13.)).child(ui::faint(ui::count(files.len(), "file"))).child(div().text_color(c(GREEN)).child(format!("+{added}"))).child(div().text_color(c(RED)).child(format!("−{removed}")))
            }));

        let composer = self.render_composer(&pr, cx);
        let narrow = theme::narrow();
        let body = match tab {
            PageTab::Changes => self.render_changes(page, &pr, cx),
            PageTab::Timeline => self.render_timeline(page, &pr, cx),
        };
        // At a high zoom the facts, buttons and description would leave the diff no room: they
        // get at most part of the page, and scroll there, fading out above a "More" that says so.
        let scroll = page.head_scroll.clone();
        let (offset, max) = (scroll.offset().y, scroll.max_offset().y);
        let more_below = max > gpui_kit::px(1.) && -offset < max - gpui_kit::px(1.);
        // Those are the last frame's measures: when this frame's layout (a section unfolded or
        // folded, the window resized) changes the answer, the page is drawn again with it.
        let (measured, hub) = (page.head_scroll.clone(), cx.entity_id());
        let remeasure = canvas(
            move |_, window, _| {
                let (offset, max) = (measured.offset().y, measured.max_offset().y);
                if (max > gpui_kit::px(1.) && -offset < max - gpui_kit::px(1.)) != more_below {
                    window.on_next_frame(move |_, cx| cx.notify(hub));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0();
        let head = div()
            .relative()
            .flex_shrink_0()
            .max_h(relative(if narrow { 0.22 } else { 0.4 }))
            .flex()
            .flex_col()
            .child(v_flex().id("pr-page-head").min_h_0().track_scroll(&page.head_scroll).overflow_y_scroll().pb_1().child(facts).children(tickets).child(actions).children(checks).children(description))
            .child(remeasure)
            .when(more_below, |el| {
                el.child(div().absolute().left_0().right_0().bottom_0().h(px(28.)).bg(linear_gradient(180., linear_color_stop(tint(theme::MAIN, 0.), 0.), linear_color_stop(c(theme::MAIN), 1.)))).child(
                    h_flex()
                        .id("pr-page-head-more")
                        .absolute()
                        .right(px(32.))
                        .bottom_0()
                        .h(px(22.))
                        .px_2()
                        .gap_1()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(c(BORDER))
                        .bg(c(theme::CARD))
                        .text_size(px(12.))
                        .text_color(c(TEXT_MUTED))
                        .cursor_pointer()
                        .hover(|el| el.text_color(c(TEXT)))
                        .tooltip_text("The header scrolls: more of it below")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            scroll.scroll_to_bottom();
                            cx.notify();
                        }))
                        .child(Icon::new(IconName::ChevronDown).xsmall())
                        .child("More"),
                )
            });
        v_flex()
            .size_full()
            .child(title)
            .child(head)
            .child(tabs)
            .child(h_flex().flex_1().min_h_0().items_stretch().px_8().map(|el| if narrow { el.pb_2() } else { el.pb_6() }).gap_5().child(body).children(composer.map(|c| v_flex().flex_shrink_0().child(c))))
            .into_any_element()
    }

    /// The provider's merge checks under the buttons: one line (the tally and the first that
    /// doesn't pass, named), which unfolds to the list the side panel shows. `None` unless open.
    fn render_page_checks(&self, page: &PrPage, pr: &PullRequest, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (icon, hex, line) = crate::pulls::merge_checks_line(pr)?;
        let rows: Vec<AnyElement> = crate::pulls::merge_checks_section(pr).into_iter().skip(1).collect();
        let listed = !pr.merge_checks.listed().is_empty();
        let open = page.checks_open && listed;
        let summary = h_flex()
            .id("pr-page-checks-toggle")
            .gap_2()
            .text_size(px(14.))
            .text_color(c(hex))
            .when(listed, |el| {
                el.cursor_pointer().hover(|el| el.bg(c(theme::HOVER))).tooltip_text(if open { "Fold the merge checks" } else { "Show every merge check" }).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(page) = this.pr_page.open.as_mut() {
                        page.checks_open = !page.checks_open;
                        cx.notify();
                    }
                }))
            })
            .rounded(px(6.))
            .px_2()
            .py_1()
            .when(listed, |el| el.child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall().text_color(c(TEXT_MUTED))))
            .child(Icon::new(icon).small())
            .child(ui::truncated(line).flex_1());
        Some(v_flex().flex_shrink_0().px_6().pt_2().child(summary).when(open, |el| el.child(v_flex().pl_1().children(rows))).into_any_element())
    }

    /// Lines added and removed in file `f`: the list's counts, else its diff's.
    fn file_counts(&self, page: &PrPage, file: &ChangedFile) -> (Option<u32>, Option<u32>) {
        match (file.added, file.removed, page.diffs.get(&file.path).and_then(|d| d.ready())) {
            (Some(a), Some(r), _) => (Some(a), Some(r)),
            (_, _, Some(diff)) => {
                let (a, r) = diff.counts();
                (Some(a), Some(r))
            }
            _ => (None, None),
        }
    }

    /// The description under the header: one line, unfolding to all of it.
    fn render_page_description(&self, page: &PrPage, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = match &page.activity {
            Load::Ready(activity) => activity.description.trim().to_string(),
            Load::Loading => return Some(div().flex_shrink_0().px_8().pt_3().child(ui::faint("Loading the description and timeline…")).into_any_element()),
            Load::Failed(_) => return None,
        };
        let open = page.description_open;
        // Its first sentence, not a heading ("## What") over it.
        let lines = || text.lines().map(str::trim).filter(|l| !l.is_empty());
        let first = lines().find(|l| !l.starts_with('#')).or_else(|| lines().next()).unwrap_or_default().trim_start_matches(['#', ' ', '-', '*']).to_string();
        let toggle = h_flex()
            .id("pr-page-description-toggle")
            .gap_2()
            .cursor_pointer()
            .text_size(px(14.))
            .text_color(c(TEXT_MUTED))
            .hover(|el| el.text_color(c(TEXT)))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(page) = this.pr_page.open.as_mut() {
                    page.description_open = !page.description_open;
                    cx.notify();
                }
            }))
            .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).xsmall())
            .child(div().font_medium().text_color(c(TEXT)).child("Description"))
            .when(!open, |el| el.child(ui::truncated(if text.is_empty() { "No description".to_string() } else { first }).flex_1()));
        let links = self.doc_links(cx);
        Some(
            v_flex()
                .flex_shrink_0()
                .mx_8()
                .mt_3()
                .px_4()
                .py_2()
                .gap_2()
                .rounded(px(10.))
                .border_1()
                .border_color(c(BORDER))
                .child(toggle)
                .when(open, |el| {
                    el.child(
                        div()
                            .id("pr-page-description")
                            .max_h(px(260.))
                            .overflow_y_scroll()
                            .pb_1()
                            .child(if text.is_empty() { ui::faint("No description").into_any_element() } else { crate::adf_view::render("pr-desc", &ultira_adf::from_markdown(&text), &links, cx).into_any_element() }),
                    )
                })
                .into_any_element(),
        )
    }

    fn render_changes(&self, page: &PrPage, pr: &PullRequest, cx: &mut Context<Self>) -> AnyElement {
        let files = match &page.files {
            Load::Loading => return ui::card().flex_1().child(ui::empty(IconName::FileDiff, "Loading the changes…", format!("Asking {} which files the pull request changes.", pr.provider.label()))).into_any_element(),
            Load::Failed(err) => return ui::card().flex_1().child(ui::empty(IconName::FileDiff, "Couldn't load the changes", err.clone())).into_any_element(),
            Load::Ready(files) => files,
        };
        if files.is_empty() {
            return ui::card().flex_1().child(ui::empty(IconName::FileDiff, "No changes", "The pull request doesn't change any file.")).into_any_element();
        }
        let shown = page.rows.get(page.list.logical_scroll_top().item_ix).and_then(|r| r.file());
        let current = page.file_cursor.or(shown);
        let threads = page.activity.ready().map(|a| a.threads.clone()).unwrap_or_default();
        let comments_on = |path: &str| threads.iter().filter(|t| t.path.as_deref() == Some(path)).map(|t| 1 + t.replies.len()).sum::<usize>();
        let file_list = v_flex()
            .id("pr-page-files")
            .w(px(280.))
            .flex_shrink_0()
            .overflow_y_scroll()
            .py_2()
            .children(files.iter().enumerate().map(|(f, file)| {
                let (added, removed) = self.file_counts(page, file);
                let binary = file.binary || page.diffs.get(&file.path).and_then(|d| d.ready()).is_some_and(|d| d.binary);
                let (dir, name) = match file.path.rsplit_once('/') {
                    Some((dir, name)) => (format!("{dir}/"), name.to_string()),
                    None => (String::new(), file.path.clone()),
                };
                let (letter, hex) = status_mark(file.status);
                let comments = comments_on(&file.path);
                h_flex()
                    .id(("pr-page-file", f))
                    .px_3()
                    .py_1()
                    .gap_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .when(current == Some(f), ui::selected_row)
                    .hover(|el| el.bg(c(theme::HOVER)))
                    .tooltip_text(match &file.old_path {
                        Some(old) => format!("{} (from {old})", file.path),
                        None => file.path.clone(),
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.show_page_file(f, cx)))
                    .child(div().w(px(14.)).flex_shrink_0().font_semibold().text_color(c(hex)).child(letter))
                    .child(v_flex().flex_1().min_w_0().child(ui::truncated(name).text_color(c(TEXT))).when(!dir.is_empty(), |el| el.child(ui::truncated(dir).text_size(px(11.)).text_color(c(TEXT_FAINT)))))
                    .when(comments > 0, |el| el.child(h_flex().gap_0p5().text_color(c(TEXT_MUTED)).child(Icon::new(IconName::MessageSquare).xsmall()).child(comments.to_string())))
                    .child(match (added, removed) {
                        _ if binary => h_flex().child(ui::faint("binary")),
                        (Some(a), Some(r)) => h_flex().gap_1().flex_shrink_0().child(div().text_color(c(GREEN)).child(format!("+{a}"))).child(div().text_color(c(RED)).child(format!("−{r}"))),
                        _ => h_flex().child(ui::faint("…")),
                    })
            }));

        let model = Rc::new(DiffModel {
            pr: pr.clone(),
            files: files.clone(),
            diffs: files.iter().map(|f| page.diffs.get(&f.path).and_then(|d| d.ready()).cloned()).collect(),
            errors: files.iter().map(|f| match page.diffs.get(&f.path) {
                Some(Load::Failed(err)) => Some(err.clone()),
                _ => None,
            }).collect(),
            threads,
            rows: page.rows.clone(),
            hub: cx.entity().downgrade(),
            mono: cx.theme().mono_font_family.clone(),
            me: self.me_names(),
        });
        let diff = list(page.list.clone(), move |ix, _, cx| render_row(&model, ix, cx)).size_full();
        h_flex()
            .flex_1()
            .min_w_0()
            .items_stretch()
            .gap_4()
            // A high zoom leaves the diff the room: the keys (j/k) still walk the files.
            .when(!theme::narrow(), |el| el.child(ui::card().child(file_list)))
            .child(ui::card().flex_1().min_w_0().child(div().size_full().child(diff)))
            .into_any_element()
    }

    fn render_timeline(&self, page: &PrPage, pr: &PullRequest, cx: &mut Context<Self>) -> AnyElement {
        let activity = match &page.activity {
            Load::Loading => return ui::card().flex_1().child(ui::empty(IconName::Clock, "Loading the timeline…", format!("Asking {} what happened on the pull request.", pr.provider.label()))).into_any_element(),
            Load::Failed(err) => return ui::card().flex_1().child(ui::empty(IconName::Clock, "Couldn't load the timeline", err.clone())).into_any_element(),
            Load::Ready(activity) => activity.clone(),
        };
        let links = self.doc_links(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        let opened_by = activity.events.iter().find(|e| e.kind == EventKind::Opened).map_or_else(|| pr.author.clone(), |e| e.who.clone());
        // The description, as what opened it said: where it was opened (commits made before come
        // first), else at the top.
        let opened_at = activity.events.iter().position(|e| e.kind == EventKind::Opened).unwrap_or(0);
        let mut events = activity.events.iter().enumerate().peekable();
        let mut n = 0;
        while let Some((i, event)) = events.next_if(|(i, _)| *i < opened_at) {
            rows.push(self.render_event(i, event, pr, &mut n, cx));
        }
        rows.push(
            v_flex()
                .px_5()
                .py_4()
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(ui::avatar_img(&opened_by, (opened_by == pr.author).then_some(pr.author_avatar.as_deref()).flatten(), 24.))
                        .child(div().font_semibold().child(opened_by.clone()))
                        .child(ui::faint(format!("opened it{}", activity.created.as_deref().map(|at| format!(" · {}", ago(at))).unwrap_or_default()))),
                )
                .child(if activity.description.trim().is_empty() {
                    ui::faint("No description").into_any_element()
                } else {
                    div().text_color(c(0xd6d6da)).child(crate::adf_view::render("pr-timeline-desc", &ultira_adf::from_markdown(&activity.description), &links, cx)).into_any_element()
                })
                .into_any_element(),
        );
        for (i, event) in events {
            if event.kind == EventKind::Opened {
                continue;
            }
            rows.push(self.render_event(i, event, pr, &mut n, cx));
        }
        rows.extend(self.render_sending(pr));
        v_flex()
            .id("pr-page-timeline")
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .child(
                ui::card()
                    .flex_shrink_0()
                    .child(ui::card_header("Timeline", ui::count(activity.events.len(), "event")).child(self.render_comment_button(pr, cx)))
                    .children(rows.into_iter().map(|row| div().border_t_1().border_color(c(BORDER_SUBTLE)).child(row))),
            )
            .into_any_element()
    }

    fn render_event(&self, i: usize, event: &Event, pr: &PullRequest, n: &mut usize, cx: &mut Context<Self>) -> AnyElement {
        let who = if event.who.is_empty() { "Someone".to_string() } else { event.who.clone() };
        let line = |icon: IconName, hex: u32, text: String| {
            h_flex()
                .px_5()
                .py_2()
                .gap_3()
                .text_size(px(14.))
                .child(div().size(px(26.)).flex_shrink_0().rounded_full().bg(tint(hex, 0.15)).flex().items_center().justify_center().child(Icon::new(icon).xsmall().text_color(c(hex))))
                .child(div().flex_1().min_w_0().text_color(c(TEXT_MUTED)).child(text))
                .child(ui::faint(if event.at.is_empty() { String::new() } else { ago(&event.at) }).flex_shrink_0())
        };
        match &event.kind {
            EventKind::Comment(thread) => {
                let mut comments = vec![thread.root.clone()];
                comments.extend(thread.replies.iter().cloned());
                let place = match (&thread.path, thread.line) {
                    (Some(path), Some(line)) => Some(format!("on {path}, line {line}")),
                    (Some(path), None) => Some(format!("on {path}")),
                    _ => None,
                };
                let path = thread.path.clone();
                v_flex()
                    .py_1()
                    .when_some(place, |el, place| {
                        let target = path.clone();
                        el.child(
                            h_flex()
                                .id(("pr-event-place", i))
                                .px_5()
                                .pt_2()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(c(TEXT_FAINT))
                                .cursor_pointer()
                                .hover(|el| el.text_color(c(TEXT)))
                                .tooltip_text("Show it in the diff")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let f = this.pr_page.open.as_ref().and_then(|p| p.files.ready()).and_then(|files| files.iter().position(|f| Some(&f.path) == target.as_ref()));
                                    if let Some(f) = f {
                                        this.show_page_file(f, cx);
                                    }
                                }))
                                .child(Icon::new(IconName::FileCode).xsmall())
                                .child(place),
                        )
                    })
                    .children(comments.into_iter().enumerate().map(|(k, mut comment)| {
                        // The line above says where.
                        comment.file = None;
                        *n += 1;
                        let card = self.render_comment(pr, 10_000 + *n, &comment, cx);
                        if k == 0 { div().child(card) } else { div().pl_8().child(card) }
                    }))
                    .into_any_element()
            }
            EventKind::Pushed(commits) => {
                let text = format!("{who} pushed {}", ui::count(commits.len(), "commit"));
                v_flex()
                    .child(line(IconName::GitCommitHorizontal, BLUE, text))
                    .children(commits.iter().take(20).map(|commit| {
                        h_flex()
                            .pl(px(59.))
                            .pr_5()
                            .pb_1()
                            .gap_2()
                            .text_size(px(13.))
                            .child(div().font_family(cx.theme().mono_font_family.clone()).text_color(c(TEXT_FAINT)).child(commit.hash.chars().take(7).collect::<String>()))
                            .child(ui::truncated(commit.message.clone()).flex_1().text_color(c(TEXT_MUTED)))
                    }))
                    .when(commits.len() > 20, |el| el.child(div().pl(px(59.)).pb_1().child(ui::faint(format!("and {} more", commits.len() - 20)))))
                    .into_any_element()
            }
            EventKind::Approved => line(IconName::CircleCheck, GREEN, format!("{who} approved")).into_any_element(),
            EventKind::Unapproved => line(IconName::Undo2, TEXT_MUTED, format!("{who} took back their approval")).into_any_element(),
            EventKind::Dismissed => line(IconName::Undo2, TEXT_MUTED, format!("{who}'s review was dismissed")).into_any_element(),
            EventKind::ChangesRequested(said) => v_flex()
                .child(line(IconName::MessageSquareWarning, RED, format!("{who} requested changes")))
                .when_some(said.clone(), |el, said| el.child(div().pl(px(59.)).pr_5().pb_2().text_size(px(14.)).text_color(c(TEXT_MUTED)).child(said)))
                .into_any_element(),
            EventKind::Build { name, state, url } => {
                let (icon, hex) = build_icon(*state);
                let words = match state {
                    BuildState::Passed => "passed",
                    BuildState::Failed => "failed",
                    BuildState::Running => "is running",
                    BuildState::Stopped => "stopped",
                };
                line(icon, hex, format!("Build {name} {words}"))
                    .id(("pr-event-build", i))
                    .when_some(url.clone(), |el, url| el.cursor_pointer().hover(|el| el.bg(c(theme::HOVER))).tooltip_text("Open the build").on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url)))
                    .into_any_element()
            }
            EventKind::TaskOpened(text) => line(IconName::Square, theme::AMBER, format!("{who} added a task: {text}")).into_any_element(),
            EventKind::TaskResolved(text) => line(IconName::SquareCheck, GREEN, format!("{who} resolved a task: {text}")).into_any_element(),
            EventKind::ReadyForReview => line(IconName::GitPullRequestArrow, BLUE, format!("{who} marked it ready for review")).into_any_element(),
            EventKind::Merged => line(IconName::GitMerge, VIOLET, format!("{who} merged it")).into_any_element(),
            EventKind::Declined => line(IconName::GitPullRequestClosed, RED, format!("{who} {} it", if pr.provider == Provider::GitHub { "closed" } else { "declined" })).into_any_element(),
            EventKind::Reopened => line(IconName::GitPullRequest, GREEN, format!("{who} reopened it")).into_any_element(),
            EventKind::Opened => div().into_any_element(),
        }
    }
}

/// One row of the diff list.
fn render_row(model: &Rc<DiffModel>, ix: usize, cx: &mut App) -> AnyElement {
    let Some(row) = model.rows.get(ix).copied() else { return div().into_any_element() };
    let note = |icon: IconName, text: String| h_flex().px_4().py_3().gap_2().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(Icon::new(icon).xsmall()).child(div().flex_1().min_w_0().child(text));
    match row {
        Row::File(f) => {
            let file = &model.files[f];
            let (letter, hex) = status_mark(file.status);
            let binary = file.binary || model.diffs[f].as_ref().is_some_and(|d| d.binary);
            let counts = match (file.added, file.removed, model.diffs[f].as_ref()) {
                _ if binary => None,
                (Some(a), Some(r), _) => Some((a, r)),
                (_, _, Some(diff)) => Some(diff.counts()),
                _ => None,
            };
            h_flex()
                .w_full()
                .px_4()
                .py_2()
                .gap_2()
                .bg(c(theme::SURFACE))
                .border_b_1()
                .border_color(c(BORDER))
                .text_size(px(13.))
                .child(div().px_1p5().rounded(px(4.)).bg(tint(hex, 0.18)).text_size(px(11.)).font_semibold().text_color(c(hex)).child(letter))
                .child(ui::truncated(match &file.old_path {
                    Some(old) => format!("{old} → {}", file.path),
                    None => file.path.clone(),
                }).flex_1().font_family(model.mono.clone()).text_color(c(TEXT)))
                .children(counts.map(|(a, r)| h_flex().gap_1().flex_shrink_0().child(div().text_color(c(GREEN)).child(format!("+{a}"))).child(div().text_color(c(RED)).child(format!("−{r}")))))
                .when(binary, |el| el.child(ui::faint("binary")))
                .into_any_element()
        }
        Row::Loading(_) => note(IconName::LoaderCircle, "Loading the diff…".into()).into_any_element(),
        Row::Failed(f) => note(IconName::CircleX, format!("Couldn't load the diff: {}", model.errors[f].clone().unwrap_or_default())).text_color(c(RED)).into_any_element(),
        Row::Binary(_) => note(IconName::Binary, "Binary file: no diff to show".into()).into_any_element(),
        Row::Empty(f) => note(IconName::File, match model.files[f].status {
            FileStatus::Renamed => "Renamed without changes".to_string(),
            _ => "No lines changed".to_string(),
        })
        .into_any_element(),
        Row::Omitted(f) => {
            let why = model.diffs[f].as_ref().and_then(|d| d.omitted.clone()).unwrap_or_default();
            let url = model.pr.url.clone();
            note(IconName::EyeOff, why)
                .child(ui::link(("pr-diff-open", ix), format!("Open in {}", model.pr.provider.label()), url))
                .into_any_element()
        }
        Row::Large(f, lines) => {
            let (hub, path) = (model.hub.clone(), model.files[f].path.clone());
            note(IconName::FoldVertical, format!("A large diff: {} lines, folded to keep the page quick.", lines))
                .child(ui::outline_button(("pr-diff-show", ix), Some(IconName::UnfoldVertical), "Show anyway").on_click(move |_, _, cx| {
                    hub.update(cx, |this, cx| this.show_anyway(path.clone(), cx)).ok();
                }))
                .into_any_element()
        }
        Row::Hunk(f, h) => {
            let header = model.diffs[f].as_ref().map(|d| d.hunks[h].header.clone()).unwrap_or_default();
            div()
                .px_4()
                .py_1()
                .bg(tint(BLUE, 0.08))
                .font_family(model.mono.clone())
                .text_size(px(12.))
                .text_color(c(TEXT_FAINT))
                .child(header)
                .into_any_element()
        }
        Row::Line(f, h, l) => {
            let Some(line) = model.diffs[f].as_ref().map(|d| &d.hunks[h].lines[l]) else { return div().into_any_element() };
            let (bg, marker, hex) = match line.kind {
                LineKind::Added => (Some(tint(GREEN, 0.09)), "+", GREEN),
                LineKind::Removed => (Some(tint(RED, 0.1)), "−", RED),
                LineKind::Context => (None, "", TEXT_FAINT),
                LineKind::Note => (None, "", TEXT_FAINT),
            };
            let number = |n: Option<u32>| div().w(px(44.)).flex_shrink_0().pr_2().text_right().text_color(c(TEXT_FAINT)).child(n.map(|n| n.to_string()).unwrap_or_default());
            let text = line.text.replace('\t', "    ");
            h_flex()
                .items_start()
                .w_full()
                .font_family(model.mono.clone())
                .text_size(px(12.5))
                .line_height(px(19.))
                .when_some(bg, |el, bg| el.bg(bg))
                .child(number(line.old))
                .child(number(line.new))
                .child(div().w(px(16.)).flex_shrink_0().text_color(c(hex)).child(marker))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pr_3()
                        .text_color(c(if line.kind == LineKind::Note { TEXT_FAINT } else { TEXT }))
                        .when(line.kind == LineKind::Note, |el| el.italic())
                        .child(if text.is_empty() { " ".to_string() } else { text }),
                )
                .into_any_element()
        }
        Row::Thread(_, t) => render_inline_thread(model, ix, t, cx),
        Row::Gap => div().h(px(14.)).into_any_element(),
    }
}

/// A comment thread under the line it is on, with Reply.
fn render_inline_thread(model: &Rc<DiffModel>, ix: usize, t: usize, _cx: &mut App) -> AnyElement {
    let thread = &model.threads[t];
    let place = match (thread.line, thread.side) {
        (Some(line), Side::Old) => format!("line {line} (before)"),
        (Some(line), Side::New) => format!("line {line}"),
        (None, _) => "the file".to_string(),
    };
    let mut comments = vec![&thread.root];
    comments.extend(thread.replies.iter());
    let (hub, pr, last) = (model.hub.clone(), model.pr.clone(), thread.replies.last().cloned().unwrap_or_else(|| thread.root.clone()));
    let mut answered = last;
    answered.thread = Some(thread.id);
    div()
        .px_4()
        .py_2()
        .child(
            v_flex()
                .ml(px(104.))
                .max_w(px(760.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(BORDER))
                .bg(c(theme::CARD))
                .py_1()
                .child(div().px_3().pt_1().text_size(px(11.)).text_color(c(TEXT_FAINT)).child(format!("On {place}")))
                .children(comments.into_iter().enumerate().map(|(k, comment)| {
                    let you = model.me.iter().any(|m| m.eq_ignore_ascii_case(&comment.author));
                    v_flex()
                        .px_3()
                        .py_1p5()
                        .gap_1()
                        .when(k > 0, |el| el.ml_6().border_t_1().border_color(c(BORDER_SUBTLE)))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(ui::avatar(&comment.author, 20.))
                                .child(div().text_size(px(13.)).font_medium().child(if you { format!("{} (you)", comment.author) } else { comment.author.clone() }))
                                .child(ui::faint(ago(&comment.created))),
                        )
                        .child(div().text_size(px(13.)).text_color(c(TEXT_MUTED)).child(comment.shown()))
                }))
                .child(
                    h_flex()
                        .id(("pr-thread-reply", ix))
                        .px_3()
                        .py_1()
                        .gap_1()
                        .text_size(px(12.))
                        .text_color(c(TEXT_FAINT))
                        .cursor_pointer()
                        .hover(|el| el.text_color(c(TEXT)))
                        .child(Icon::new(IconName::Reply).xsmall())
                        .child("Reply")
                        .tooltip_text("Reply in its thread")
                        .on_click(move |_, _, cx| {
                            hub.update(cx, |this, cx| this.reply_to(&pr, answered.clone(), cx)).ok();
                        }),
                ),
        )
        .into_any_element()
}

/// The file list's letter for a change, and its colour.
fn status_mark(status: FileStatus) -> (&'static str, u32) {
    match status {
        FileStatus::Added => ("A", GREEN),
        FileStatus::Modified => ("M", theme::AMBER),
        FileStatus::Deleted => ("D", RED),
        FileStatus::Renamed => ("R", BLUE),
        FileStatus::Copied => ("C", BLUE),
    }
}

fn verdict_words(review: Review) -> (&'static str, u32) {
    match review {
        Review::Approved => ("approved", GREEN),
        Review::ChangesRequested => ("requested changes", RED),
        Review::Pending => ("not yet", TEXT_FAINT),
    }
}

fn build_icon(state: BuildState) -> (IconName, u32) {
    match state {
        BuildState::Passed => (IconName::CircleCheck, GREEN),
        BuildState::Failed => (IconName::CircleX, RED),
        BuildState::Running => (IconName::LoaderCircle, theme::AMBER),
        BuildState::Stopped => (IconName::CircleSlash, TEXT_MUTED),
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: that would pull in GPUI's own `test` macro and shadow `#[test]`.
    use super::{ChangedFile, FileDiff, FileState, FileStatus, Row, Side, Thread, build_rows, splice_of};
    use ultira_forge::Comment;
    use ultira_forge::changes::{LARGE_DIFF_LINES, parse_hunks};

    fn file(path: &str) -> ChangedFile {
        ChangedFile { path: path.into(), old_path: None, status: FileStatus::Modified, added: Some(1), removed: Some(1), binary: false, patch: None }
    }

    fn thread(id: u64, path: &str, line: Option<u32>, side: Side) -> Thread {
        let root = Comment { author: "kim".into(), text: "?".into(), created: String::new(), thread: None, file: None, verdict: None };
        Thread { id, path: Some(path.into()), line, side, root, replies: Vec::new() }
    }

    #[test]
    fn threads_sit_under_their_lines() {
        let files = [file("a.rs"), file("b.rs")];
        let diff = FileDiff { path: "a.rs".into(), hunks: parse_hunks("@@ -1,2 +1,2 @@\n ctx\n-old\n+new"), ..FileDiff::default() };
        let threads = [thread(1, "a.rs", Some(2), Side::New), thread(2, "a.rs", Some(2), Side::Old), thread(3, "a.rs", Some(40), Side::New), thread(4, "b.rs", None, Side::New)];
        let rows = build_rows(&files, |f| if f == 0 { FileState::Ready(&diff) } else { FileState::Loading }, &threads, |_| false);
        assert_eq!(
            rows,
            [
                Row::File(0),
                // Line 40 isn't in the diff: under the header.
                Row::Thread(0, 2),
                Row::Hunk(0, 0),
                Row::Line(0, 0, 0),
                Row::Line(0, 0, 1),
                Row::Thread(0, 1),
                Row::Line(0, 0, 2),
                Row::Thread(0, 0),
                Row::Gap,
                Row::File(1),
                Row::Thread(1, 3),
                Row::Loading(1),
                Row::Gap,
            ]
        );
    }

    #[test]
    fn large_and_binary_files_fold() {
        let files = [file("big.sql"), file("logo.png")];
        let big = FileDiff { hunks: parse_hunks(&format!("@@ -0,0 +1,{n} @@\n{}", "+x\n".repeat(LARGE_DIFF_LINES + 1), n = LARGE_DIFF_LINES + 1)), ..FileDiff::default() };
        let binary = FileDiff { binary: true, ..FileDiff::default() };
        let state = |f: usize| FileState::Ready(if f == 0 { &big } else { &binary });
        let folded = build_rows(&files, state, &[], |_| false);
        assert_eq!(folded, [Row::File(0), Row::Large(0, LARGE_DIFF_LINES + 1), Row::Gap, Row::File(1), Row::Binary(1), Row::Gap]);
        let shown = build_rows(&files, state, &[], |path| path == "big.sql");
        // File, hunk, its lines, gap; then the binary file's three rows.
        assert_eq!(shown.len(), 1 + 1 + (LARGE_DIFF_LINES + 1) + 1 + 3);
        assert_eq!(shown[1], Row::Hunk(0, 0));
    }

    #[test]
    fn a_loaded_file_is_one_splice() {
        let old = [Row::File(0), Row::Loading(0), Row::Gap, Row::File(1), Row::Loading(1), Row::Gap];
        let new = [Row::File(0), Row::Hunk(0, 0), Row::Line(0, 0, 0), Row::Gap, Row::File(1), Row::Loading(1), Row::Gap];
        assert_eq!(splice_of(&old, &new), Some((1, 2, 2)));
        assert_eq!(splice_of(&old, &old), None);
        assert_eq!(splice_of(&[], &old), Some((0, 0, 6)));
        assert_eq!(splice_of(&old, &[]), Some((0, 6, 0)));
    }
}
