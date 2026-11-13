//! The Jira tickets a pull request names, as chips: key, status (coloured by its category, as
//! in the status menu) and summary on hover. A click opens the ticket page (Back returns to the
//! PR, ⌘-click opens Jira); ⋯ or a right-click offers Jira, the key, and the ticket's workflow
//! moves. The PR side panel, PR rows and the PR page all draw them from here.
//!
//! Which tickets: keys in the branch, then the title, then the description, then those the
//! provider links itself (Bitbucket Data Center's Jira integration), each once. A key counts
//! only when its project is one of the Jira site's (see `Hub::jira_project_keys`), so `UTF-8` or
//! `SHA-256` stay text: the same rule that links keys in Jira text (`doc_links`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::{IssueSummary, Transition};
use ultira_forge::PullRequest;

use crate::hub::Hub;
use crate::theme::{self, AMBER, TEXT, TEXT_FAINT, c, tint};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

/// The longest description the side panel shows before "…".
const DESCRIPTION_CHARS: usize = 700;
/// Chips on a PR row before "+2"; one beside the side panel, where the title needs the room.
const ROW_CHIPS: usize = 2;
const NARROW_ROW_CHIPS: usize = 1;
/// Requests for where tickets can go at once: a PR list can name dozens of tickets.
const MOVES_AT_ONCE: usize = 4;

/// Ticket keys `pr` names, in the order that says most: its branch, title, description, then
/// the ones its provider links. `projects`: the Jira site's project keys; while unknown (empty),
/// only the branch and title count, as everywhere before the list comes.
pub(crate) fn linked_keys(pr: &PullRequest, projects: &HashSet<String>) -> Vec<String> {
    let texts = [pr.source_branch.as_deref().unwrap_or_default(), pr.title.as_str(), if projects.is_empty() { "" } else { pr.description.as_str() }];
    let mut keys: Vec<String> = Vec::new();
    let named = texts.iter().flat_map(|text| ultira_git::issue_keys(text).into_iter().map(move |r| &text[r]));
    for key in named.filter(|key| projects.is_empty() || key.rsplit_once('-').is_some_and(|(project, _)| projects.contains(project))).chain(pr.linked_issues.iter().map(String::as_str)) {
        if !keys.iter().any(|k| k == key) {
            keys.push(key.to_string());
        }
    }
    keys
}

/// What a lookup of a ticket no list holds found.
enum Lookup {
    Loading,
    Found(IssueSummary),
    /// Jira doesn't know the key, or won't show the ticket to you (deleted, moved, no access).
    Missing,
    /// Jira didn't answer, or rests (see `jira_status`): why, in a few words.
    Failed(String),
}

/// Where a ticket can be moved, as far as Jira said.
#[derive(Debug, Clone, PartialEq)]
enum Moves {
    /// Wanted: waits for a free request, or for Jira to stop resting.
    Queued,
    /// Asked (the request's number: an answer to an older one is dropped).
    Loading(u64),
    Ready(Vec<Transition>),
    /// Jira didn't answer: why, in a few words. Asked again only on Retry or after a move.
    Failed(String),
}

/// Tickets that PRs name, looked up apart from the ticket lists, and their workflow moves.
#[derive(Default)]
pub(crate) struct LinkedTickets {
    lookups: HashMap<String, Lookup>,
    /// Where each shown ticket can be moved (a chip's menu lists it).
    moves: HashMap<String, Moves>,
    /// The tickets whose moves wait for a request, the most wanted first.
    queue: VecDeque<String>,
    asked: u64,
}

impl LinkedTickets {
    /// The tickets found so far.
    pub(crate) fn known(&self) -> impl Iterator<Item = &IssueSummary> {
        self.lookups.values().filter_map(|l| match l {
            Lookup::Found(issue) => Some(issue),
            _ => None,
        })
    }

    fn moves_loading(&self) -> usize {
        self.moves.values().filter(|m| matches!(m, Moves::Loading(_))).count()
    }

    /// A chip shows `key`: its moves should be asked for (never asked, or waiting while there is
    /// room for another request).
    fn moves_due(&self, key: &str) -> bool {
        match self.moves.get(key) {
            None => true,
            Some(Moves::Queued) => self.moves_loading() < MOVES_AT_ONCE,
            Some(_) => false,
        }
    }

    /// Queues `key` unless its moves are known or on their way; one that failed only `again`.
    /// `urgent` (its menu is open) goes to the front.
    fn want_moves(&mut self, key: &str, again: bool, urgent: bool) {
        match self.moves.get(key) {
            Some(Moves::Loading(_) | Moves::Ready(_)) => return,
            Some(Moves::Failed(_)) if !again => return,
            Some(Moves::Queued) if !urgent => return,
            _ => {}
        }
        self.queue.retain(|k| k != key);
        if urgent {
            self.queue.push_front(key.to_string());
        } else {
            self.queue.push_back(key.to_string());
        }
        self.moves.insert(key.to_string(), Moves::Queued);
    }

    /// The queued tickets to ask about now, as many as [`MOVES_AT_ONCE`] leaves room for, each
    /// marked as asked with its request's number.
    fn next_moves(&mut self) -> Vec<(String, u64)> {
        let room = MOVES_AT_ONCE.saturating_sub(self.moves_loading());
        let mut out = Vec::new();
        while out.len() < room {
            let Some(key) = self.queue.pop_front() else { break };
            if matches!(self.moves.get(&key), Some(Moves::Queued)) {
                self.asked += 1;
                self.moves.insert(key.clone(), Moves::Loading(self.asked));
                out.push((key, self.asked));
            }
        }
        out
    }

    /// Jira answered request `asked` about `key`. A refusal while Jira rests (401, 403, 429)
    /// queues it again for when Jira answers again; any other failure is kept, for Retry.
    fn moves_answered(&mut self, key: &str, asked: u64, answer: Result<Vec<Transition>, String>, resting: bool) {
        if self.moves.get(key) != Some(&Moves::Loading(asked)) {
            return;
        }
        let moves = match answer {
            Ok(moves) => Moves::Ready(moves),
            Err(_) if resting => {
                self.queue.push_back(key.to_string());
                Moves::Queued
            }
            Err(why) => Moves::Failed(why),
        };
        self.moves.insert(key.to_string(), moves);
    }

    /// `key` moved: where it could go before is stale. Asked again first when it was asked.
    fn moved(&mut self, key: &str) -> bool {
        if self.moves.remove(key).is_none() {
            return false;
        }
        self.want_moves(key, true, true);
        true
    }
}

/// What a chip's menu says about where its ticket can go.
#[derive(Debug, Clone, PartialEq)]
enum MenuMoves {
    /// Jira didn't show the ticket: nothing to move.
    None,
    Loading,
    /// It can't move now (Jira rests): why.
    Resting(String),
    Failed(String),
    Ready(Vec<Transition>),
}

/// The menu's moves, from the ticket's status (`None`: Jira didn't show it), what is known of
/// its moves and Jira's rest note.
fn menu_moves(current: Option<&str>, moves: Option<&Moves>, resting: Option<String>) -> MenuMoves {
    let Some(current) = current else { return MenuMoves::None };
    match (moves, resting) {
        (_, Some(note)) => MenuMoves::Resting(note),
        (Some(Moves::Ready(moves)), None) => MenuMoves::Ready(crate::status_select::ordered_moves(current, moves)),
        (Some(Moves::Failed(why)), None) => MenuMoves::Failed(why.clone()),
        (None | Some(Moves::Queued | Moves::Loading(_)), None) => MenuMoves::Loading,
    }
}

/// The disabled line under "MOVE TO" when there is nothing to pick.
fn moves_note(moves: &MenuMoves) -> Option<String> {
    match moves {
        MenuMoves::None => None,
        MenuMoves::Loading => Some("Loading where it can go…".into()),
        MenuMoves::Resting(note) => Some(note.clone()),
        MenuMoves::Failed(why) => Some(format!("Couldn't load where it can go: {why}")),
        MenuMoves::Ready(moves) if moves.is_empty() => Some("Nowhere: the workflow has no way on".into()),
        MenuMoves::Ready(_) => None,
    }
}

/// What a chip's menu is built from, read from the Hub when it opens and whenever the Hub
/// changes (the menu is rebuilt when this differs).
#[derive(Debug, Clone, PartialEq)]
struct MenuState {
    known: bool,
    url: String,
    moves: MenuMoves,
}

/// How a chip shows its ticket.
enum Shown<'a> {
    Ticket(&'a IssueSummary),
    Loading,
    Missing,
    Failed(&'a str),
}

impl Hub {
    /// The tickets `pr` names (see [`linked_keys`]); none without Jira, which has no ticket page.
    pub(crate) fn pr_tickets(&self, pr: &PullRequest) -> Vec<String> {
        if self.jira.is_none() {
            return Vec::new();
        }
        linked_keys(pr, &self.jira_project_keys())
    }

    /// The newest summary of `key` any list or lookup has, else where its lookup stands.
    fn shown_ticket(&self, key: &str) -> Shown<'_> {
        if let Some(issue) = self.loaded_tickets().filter(|i| i.key == key).last() {
            return Shown::Ticket(issue);
        }
        match self.linked.lookups.get(key) {
            Some(Lookup::Missing) => Shown::Missing,
            Some(Lookup::Failed(why)) => Shown::Failed(why),
            Some(Lookup::Found(issue)) => Shown::Ticket(issue),
            Some(Lookup::Loading) | None => Shown::Loading,
        }
    }

    /// Looks up the tickets the loaded PRs name that no ticket list has. Called after the PR lists
    /// load; a failed lookup is asked again then.
    pub(crate) fn load_pr_tickets(&mut self, cx: &mut Context<Self>) {
        let mut keys: Vec<String> = Vec::new();
        for key in self.known_prs().flat_map(|pr| self.pr_tickets(pr)) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        self.look_up_tickets(keys, false, cx);
    }

    /// The previewed PR's tickets: looked up if no list has them, and where they can be moved.
    pub(crate) fn want_pr_tickets(&mut self, pr: &PullRequest, cx: &mut Context<Self>) {
        let keys = self.pr_tickets(pr);
        self.look_up_tickets(keys.clone(), false, cx);
        self.load_ticket_moves(&keys, cx);
    }

    /// One Jira search for `keys` that no list has and no lookup found (`again`: whatever is
    /// known). While Jira rests after a 401, 403 or 429, nothing is asked: the chips say why.
    fn look_up_tickets(&mut self, keys: Vec<String>, again: bool, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let listed: HashSet<&str> = self.issues.iter().chain(&self.assigned).chain(&self.context).chain(self.issue.iter().map(|i| &i.summary)).map(|i| i.key.as_str()).collect();
        let wanted: Vec<String> = keys
            .into_iter()
            .filter(|k| again || (!listed.contains(k.as_str()) && matches!(self.linked.lookups.get(k), None | Some(Lookup::Failed(_)))))
            .collect();
        if wanted.is_empty() {
            return;
        }
        if self.jira_resting() {
            let why = self.jira_note().unwrap_or_else(|| "Jira rests".into());
            for key in wanted {
                if !matches!(self.linked.lookups.get(&key), Some(Lookup::Found(_))) {
                    self.linked.lookups.insert(key, Lookup::Failed(why.clone()));
                }
            }
            return;
        }
        for key in &wanted {
            // A ticket being looked up again keeps showing what it was.
            if !matches!(self.linked.lookups.get(key), Some(Lookup::Found(_))) {
                self.linked.lookups.insert(key.clone(), Lookup::Loading);
            }
        }
        let asked = wanted.clone();
        self.background(cx, move || jira.issues_by_key(&asked), move |this, answer, _| match answer {
            Ok(found) => {
                for key in wanted {
                    let lookup = found.iter().find(|i| i.key == key).cloned().map_or(Lookup::Missing, Lookup::Found);
                    this.linked.lookups.insert(key, lookup);
                }
            }
            Err(err) => {
                this.jira_refused(&err);
                let why = crate::jira_status::Trouble::of(&err).said().to_string();
                for key in wanted {
                    if !matches!(this.linked.lookups.get(&key), Some(Lookup::Found(_))) {
                        this.linked.lookups.insert(key, Lookup::Failed(why.clone()));
                    }
                }
            }
        });
    }

    /// Fetches where these tickets can be moved, for their chips' menus (once each; again after
    /// a move), a few at a time. Not while Jira rests: they wait for it.
    pub(crate) fn load_ticket_moves(&mut self, keys: &[String], cx: &mut Context<Self>) {
        for key in keys {
            self.linked.want_moves(key, false, false);
        }
        self.ask_ticket_moves(cx);
    }

    /// A chip's menu opened (`again`: its Retry): its ticket's moves are asked for first.
    fn want_ticket_moves(&mut self, key: &str, again: bool, cx: &mut Context<Self>) {
        self.linked.want_moves(key, again, true);
        self.ask_ticket_moves(cx);
    }

    /// Sends the queued requests there is room for.
    fn ask_ticket_moves(&mut self, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        if self.jira_resting() {
            return;
        }
        for (key, asked) in self.linked.next_moves() {
            let (jira, k) = (jira.clone(), key.clone());
            self.background(cx, move || jira.transitions(&k), move |this, answer, cx| {
                let answer = answer.map_err(|err| {
                    this.jira_refused(&err);
                    crate::jira_status::Trouble::of(&err).said().to_string()
                });
                let resting = this.jira_resting();
                this.linked.moves_answered(&key, asked, answer, resting);
                this.ask_ticket_moves(cx);
            });
        }
    }

    /// A ticket moved (from anywhere): its chips show the new status, its menu the new moves.
    pub(crate) fn ticket_moved(&mut self, key: &str, cx: &mut Context<Self>) {
        if self.linked.moved(key) {
            self.ask_ticket_moves(cx);
        }
        if self.linked.lookups.contains_key(key) {
            self.look_up_tickets(vec![key.to_string()], true, cx);
        }
    }

    /// What `key`'s chip menu shows now.
    fn ticket_menu_state(&self, key: &str) -> MenuState {
        let current = match self.shown_ticket(key) {
            Shown::Ticket(issue) => Some(issue.status.name.clone()),
            _ => None,
        };
        let resting = self.jira_resting().then(|| self.jira_note().unwrap_or_else(|| "Jira rests".into()));
        MenuState {
            known: current.is_some(),
            url: self.jira.as_ref().map(|j| j.issue_url(key)).unwrap_or_default(),
            moves: menu_moves(current.as_deref(), self.linked.moves.get(key), resting),
        }
    }

    /// Opens `key` in Ultira, or in Jira when Ultira can't show it (Jira doesn't know it).
    pub(crate) fn open_linked_ticket(&mut self, key: &str, cx: &mut Context<Self>) {
        if matches!(self.shown_ticket(key), Shown::Missing) {
            if let Some(url) = self.jira.as_ref().map(|j| j.issue_url(key)) {
                crate::sandbox::open_url(cx, &url);
            }
            return;
        }
        self.open_ticket(key.to_string(), cx);
    }

    /// `T` on the PR page: the first ticket of the previewed (or selected) PR.
    pub(crate) fn open_pr_ticket(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = self.pr_target(cx) else { return };
        match self.pr_tickets(&pr).first() {
            Some(key) => self.open_linked_ticket(&key.clone(), cx),
            None => self.toast(ToastKind::Info, format!("#{} names no Jira ticket in its branch, title or description", pr.number), None),
        }
    }

    /// The "Tickets" row of a PR's side panel (or page): a chip per ticket, `None` when it names
    /// none. `id` keeps its elements apart from another place showing the same PR.
    pub(crate) fn render_pr_tickets(&self, id: &str, pr: &PullRequest, cx: &mut Context<Self>) -> Option<AnyElement> {
        let keys = self.pr_tickets(pr);
        if keys.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .gap_1p5()
                .flex_wrap()
                .items_center()
                .child(div().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(if keys.len() == 1 { "Ticket" } else { "Tickets" }))
                .children(keys.iter().enumerate().map(|(i, key)| self.render_ticket_chip(&format!("{id}-ticket-{i}"), key, true, cx)))
                .into_any_element(),
        )
    }

    /// A PR row's chips: the first few; when `narrow`, the first alone, without its status's name.
    pub(crate) fn render_row_tickets(&self, id: &str, pr: &PullRequest, narrow: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let keys = self.pr_tickets(pr);
        if keys.is_empty() {
            return None;
        }
        let shown = if narrow { NARROW_ROW_CHIPS } else { ROW_CHIPS };
        let more = keys.len().saturating_sub(shown);
        Some(
            h_flex()
                .flex_shrink_0()
                .gap_1()
                .children(keys.iter().take(shown).enumerate().map(|(i, key)| self.render_ticket_chip(&format!("{id}-ticket-{i}"), key, !narrow, cx)))
                .when(more > 0, |el| el.child(div().id(SharedString::from(format!("{id}-tickets-more"))).text_size(px(12.)).text_color(c(TEXT_FAINT)).child(format!("+{more}")).tooltip_text(keys[shown..].join(", "))))
                .into_any_element(),
        )
    }

    /// One ticket as a chip: status dot, key, and with `full` its status's name and a ⋯ for its
    /// menu (a right-click opens it either way). Click opens the ticket. Shown, it asks Jira
    /// where the ticket can be moved, so the menu has it.
    pub(crate) fn render_ticket_chip(&self, id: &str, key: &str, full: bool, cx: &mut Context<Self>) -> AnyElement {
        let shown = self.shown_ticket(key);
        let (hex, said, tip) = match &shown {
            Shown::Ticket(issue) => {
                let hex = theme::status_hex(issue.status.category);
                (hex, issue.status.name.clone(), format!("{key} · {}\n{}\nClick to open it here · ⌘-click opens Jira · right-click for more", issue.status.name, issue.summary))
            }
            Shown::Loading => (TEXT_FAINT, "…".into(), format!("{key}\nLoading it from Jira…")),
            Shown::Missing => (TEXT_FAINT, "unknown".into(), format!("{key}: Jira doesn't know this ticket, or doesn't show it to you\nClick to open it in Jira")),
            Shown::Failed(why) => (AMBER, "couldn't load".into(), format!("{key}: couldn't load it ({why})\nClick to open it here · ⌘-click opens Jira")),
        };
        let unknown = !matches!(shown, Shown::Ticket(_));
        let url = self.jira.as_ref().map(|j| j.issue_url(key)).unwrap_or_default();
        let (open_key, open_url) = (key.to_string(), url.clone());
        // A chip on screen asks where its ticket can go, so its menu has it when opened.
        if matches!(shown, Shown::Ticket(_)) && self.linked.moves_due(key) && !self.jira_resting() {
            let (hub, key) = (cx.entity().downgrade(), key.to_string());
            cx.defer(move |cx| {
                hub.update(cx, |this, cx| this.load_ticket_moves(&[key], cx)).ok();
            });
        }
        let face = h_flex()
            .id(SharedString::from(format!("{id}-open")))
            .h_full()
            .pl(px(7.))
            .pr(px(if full { 2. } else { 7. }))
            .gap(px(6.))
            .cursor_pointer()
            .child(ui::dot(hex, 6.))
            .child(div().text_color(c(TEXT)).font_weight(FontWeight::MEDIUM).child(key.to_string()))
            .when(full || unknown, |el| el.child(div().max_w(px(140.)).truncate().text_color(c(hex)).child(said)))
            .tooltip_text(tip)
            .on_click(cx.listener(move |this, _, window, cx| {
                // A chip on a row: the row's own click must not fire too.
                cx.stop_propagation();
                if window.modifiers().platform && !open_url.is_empty() {
                    crate::sandbox::open_url(cx, &open_url);
                } else {
                    this.open_linked_ticket(&open_key, cx);
                }
            }));
        let more_id = SharedString::from(format!("{id}-more"));
        h_flex()
            .id(SharedString::from(id.to_string()))
            .flex_shrink_0()
            .h(px(24.))
            .rounded(px(6.))
            .border_1()
            .border_color(tint(hex, 0.30))
            .bg(tint(hex, 0.10))
            .hover(move |el| el.bg(tint(hex, 0.18)))
            .text_size(px(12.5))
            .child(face)
            .when(full, |el| {
                el.child(
                    div()
                        .id(more_id.clone())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(Button::new(more_id).ghost().xsmall().icon(IconName::Ellipsis).tooltip("Open in Jira, copy the key, move it").dropdown_menu_with_anchor(Anchor::TopLeft, self.ticket_menu(key, cx))),
                )
            })
            .context_menu(self.ticket_menu(key, cx))
            .into_any_element()
    }

    /// A chip's menu: open it here or in Jira, copy its key, and where its workflow can move it
    /// (the status menu's order and colours), through the status menu's own transition. Built
    /// when it opens, from what the Hub knows then; opening asks for the moves if nobody did, and
    /// the open menu follows when they come (or fail: then it offers Retry).
    fn ticket_menu(&self, key: &str, cx: &mut Context<Self>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let hub = cx.entity().downgrade();
        let key = key.to_string();
        move |menu, window, cx| {
            let Some(entity) = hub.upgrade() else { return menu };
            let state = entity.read(cx).ticket_menu_state(&key);
            if matches!(state.moves, MenuMoves::Loading) {
                let (hub, key) = (hub.clone(), key.clone());
                cx.defer(move |cx| {
                    hub.update(cx, |this, cx| this.want_ticket_moves(&key, false, cx)).ok();
                });
            }
            let shown = Rc::new(RefCell::new(state.clone()));
            let (menu_hub, menu_key) = (hub.clone(), key.clone());
            cx.observe_in(&entity, window, move |menu, entity, window, cx| {
                let now = entity.read(cx).ticket_menu_state(&menu_key);
                if *shown.borrow() != now {
                    shown.replace(now.clone());
                    let (hub, key) = (menu_hub.clone(), menu_key.clone());
                    menu.rebuild(window, cx, move |menu, _, _| ticket_menu_items(menu, &hub, &key, &now));
                }
            })
            .detach();
            ticket_menu_items(menu, &hub, &key, &state)
        }
    }

    /// The PR's description, shortened, its Markdown rendered as on the PR page, with ticket keys
    /// and PR references as links; `None` when it has none.
    pub(crate) fn render_pr_description(&self, id: &str, pr: &PullRequest, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = pr.description.trim();
        if text.is_empty() {
            return None;
        }
        let (shown, cut) = shorten_description(text, DESCRIPTION_CHARS);
        let blocks = ultira_adf::from_markdown(&shown);
        let links = self.doc_links(cx);
        Some(
            v_flex()
                .gap_1()
                .text_color(c(theme::TEXT_MUTED))
                .child(crate::adf_view::render(id, &blocks, &links, cx))
                .when(cut, |el| el.child(ui::faint(format!("The rest is on the PR page and in {}", pr.provider.label()))))
                .into_any_element(),
        )
    }

    /// The PR's title with its ticket keys as links.
    pub(crate) fn render_pr_title(&self, id: &str, pr: &PullRequest, cx: &mut Context<Self>) -> AnyElement {
        let links = self.doc_links(cx);
        crate::adf_view::linked_text(id, &pr.title, &links, cx)
    }
}

/// `text` cut to about `max` characters, at the end of a line where one ends in the second half
/// (so a Markdown list or heading isn't cut in two), else of a word, with "…"; and whether it was.
fn shorten_description(text: &str, max: usize) -> (String, bool) {
    let Some((at, _)) = text.char_indices().nth(max) else { return (text.to_string(), false) };
    let head = &text[..at];
    let half = head.len() / 2;
    let end = head.rfind('\n').filter(|&i| i >= half).or_else(|| head.rfind(char::is_whitespace).filter(|&i| i >= half)).unwrap_or(at);
    (format!("{}…", text[..end].trim_end()), true)
}

/// The items of `key`'s chip menu (see [`Hub::ticket_menu`]).
fn ticket_menu_items(menu: PopupMenu, hub: &WeakEntity<Hub>, key: &str, state: &MenuState) -> PopupMenu {
    let (open_hub, open_key) = (hub.clone(), key.to_string());
    let (copy_hub, copy_key) = (hub.clone(), key.to_string());
    let open_url = state.url.clone();
    let mut menu = menu
        .when(state.known, |menu| {
            menu.item(PopupMenuItem::new(format!("Open {key}")).icon(IconName::Ticket).on_click(move |_, _, cx| {
                open_hub.update(cx, |this, cx| this.open_ticket(open_key.clone(), cx)).ok();
            }))
        })
        .item(PopupMenuItem::new("Open in Jira").icon(IconName::ExternalLink).disabled(open_url.is_empty()).on_click(move |_, _, cx| crate::sandbox::open_url(cx, &open_url)))
        .item(PopupMenuItem::new("Copy key").icon(IconName::Copy).on_click(move |_, _, cx| {
            crate::sandbox::copy(cx, copy_key.clone());
            copy_hub
                .update(cx, |this, cx| {
                    this.toast(ToastKind::Info, format!("Copied {copy_key}"), None);
                    cx.notify();
                })
                .ok();
        }));
    if state.moves == MenuMoves::None {
        return menu;
    }
    menu = menu.separator().item(PopupMenuItem::label("MOVE TO"));
    if let Some(note) = moves_note(&state.moves) {
        menu = menu.item(PopupMenuItem::new(note).disabled(true));
    }
    match &state.moves {
        MenuMoves::Failed(_) => {
            let (retry_hub, retry_key) = (hub.clone(), key.to_string());
            let url = state.url.clone();
            menu = menu
                .item(PopupMenuItem::new("Retry").icon(IconName::RefreshCw).on_click(move |_, _, cx| {
                    retry_hub.update(cx, |this, cx| this.want_ticket_moves(&retry_key, true, cx)).ok();
                }))
                .item(PopupMenuItem::new("Move it in Jira").icon(IconName::ExternalLink).disabled(url.is_empty()).on_click(move |_, _, cx| crate::sandbox::open_url(cx, &url)));
        }
        MenuMoves::Ready(moves) => {
            for (i, t) in moves.iter().enumerate() {
                if i > 0 && moves[i - 1].to.category != t.to.category {
                    menu = menu.separator();
                }
                let hex = theme::status_hex(t.to.category);
                let (name, via) = (t.to.name.clone(), crate::status_select::via(t));
                let (hub, key, id, to) = (hub.clone(), key.to_string(), t.id.clone(), t.to.name.clone());
                menu = menu.item(
                    PopupMenuItem::element(move |_, _| {
                        h_flex()
                            .gap_2()
                            .child(ui::dot(hex, 8.))
                            .child(name.clone())
                            .when_some(via.clone(), |el, via| el.child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(via)))
                    })
                    .on_click(move |_, _, cx| {
                        hub.update(cx, |this, cx| this.run_transition(key.clone(), id.clone(), to.clone(), cx)).ok();
                    }),
                );
            }
        }
        MenuMoves::None | MenuMoves::Loading | MenuMoves::Resting(_) => {}
    }
    menu
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ultira_forge::PullRequest;

    use super::{LinkedTickets, MOVES_AT_ONCE, MenuMoves, Moves, linked_keys, menu_moves, moves_note, shorten_description};

    /// A PR as Jira's development panel lists it (no struct literal: other branches add fields).
    fn pr(branch: &str, title: &str, description: &str) -> PullRequest {
        let panel = serde_json::json!({ "detail": [{ "pullRequests": [{
            "id": "#192", "name": title, "status": "OPEN", "url": "https://bitbucket.org/check24/thv-infrastructure/pull-requests/192",
            "source": { "branch": branch }, "destination": { "branch": "main" },
        }] }] });
        let mut pr = ultira_forge::dev_status::parse(&panel).remove(0);
        pr.description = description.into();
        pr
    }

    fn projects(keys: &[&str]) -> HashSet<String> {
        keys.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn branch_then_title_then_description_each_once() {
        let pr = pr("alignment/FFMTF-2065", "Alignment/FFMTF-2065 and PAY-7", "Follows PAY-3 and FFMTF-2065.\nSee https://acme.atlassian.net/browse/PAY-9");
        assert_eq!(linked_keys(&pr, &projects(&["FFMTF", "PAY"])), ["FFMTF-2065", "PAY-7", "PAY-3", "PAY-9"]);
    }

    #[test]
    fn look_alikes_of_other_projects_stay_text() {
        let pr = pr("fix/encoding", "Read files as UTF-8", "Checksums are SHA-256, see ISO-8859-1 and PAY-12; x86-64 isn't one either");
        assert_eq!(linked_keys(&pr, &projects(&["PAY", "FFMTF"])), ["PAY-12"]);
    }

    #[test]
    fn keys_only_in_the_title_or_description_count() {
        assert_eq!(linked_keys(&pr("hotfix/login", "FFMTF-2070: login loop", ""), &projects(&["FFMTF"])), ["FFMTF-2070"]);
        assert_eq!(linked_keys(&pr("hotfix/login", "Fix the login loop", "Closes FFMTF-2071"), &projects(&["FFMTF"])), ["FFMTF-2071"]);
    }

    #[test]
    fn the_providers_own_links_come_last() {
        let mut linked = pr("feature/PAY-1", "", "");
        linked.linked_issues = vec!["OPS-4".into(), "PAY-1".into()];
        assert_eq!(linked_keys(&linked, &projects(&["PAY"])), ["PAY-1", "OPS-4"]);
    }

    #[test]
    fn without_the_project_list_only_branch_and_title_count() {
        let pr = pr("feature/PAY-1", "PAY-2 tweak", "Also OPS-3");
        assert_eq!(linked_keys(&pr, &HashSet::new()), ["PAY-1", "PAY-2"]);
    }

    fn transition(id: &str, to: &str) -> ultira_atlassian::Transition {
        ultira_atlassian::Transition { id: id.into(), name: to.into(), to: ultira_atlassian::Status { name: to.into(), category: ultira_atlassian::StatusCategory::InProgress } }
    }

    #[test]
    fn moves_are_asked_once_a_few_at_a_time() {
        let mut linked = LinkedTickets::default();
        for i in 0..6 {
            assert!(linked.moves_due(&format!("PAY-{i}")));
            linked.want_moves(&format!("PAY-{i}"), false, false);
        }
        let asked = linked.next_moves();
        assert_eq!(asked.len(), MOVES_AT_ONCE);
        assert!(linked.next_moves().is_empty(), "no room until one answers");
        assert!(!linked.moves_due("PAY-0") && !linked.moves_due("PAY-5"), "asked, or waiting for room");
        // A menu that opens jumps the queue.
        linked.want_moves("PAY-5", false, true);
        linked.moves_answered(&asked[0].0, asked[0].1, Ok(vec![transition("1", "Done")]), false);
        assert_eq!(linked.next_moves().into_iter().map(|(k, _)| k).collect::<Vec<_>>(), ["PAY-5"]);
        assert!(!linked.moves_due(&asked[0].0), "known: not asked again");
        linked.want_moves(&asked[0].0, false, true);
        assert!(linked.next_moves().is_empty());
    }

    /// The menu after a move: what the ticket could do before is dropped and asked again, never
    /// left at "loading" for good.
    #[test]
    fn a_move_asks_again() {
        let mut linked = LinkedTickets::default();
        assert!(!linked.moved("PAY-1"), "never asked: nothing to ask again");
        linked.want_moves("PAY-1", false, false);
        let (key, asked) = linked.next_moves().remove(0);
        linked.moves_answered(&key, asked, Ok(vec![transition("1", "In Review")]), false);
        assert!(linked.moved("PAY-1"));
        let (key, again) = linked.next_moves().remove(0);
        assert_eq!(key, "PAY-1");
        // The first answer to come back late is stale: dropped.
        linked.moves_answered(&key, asked, Ok(vec![transition("1", "In Review")]), false);
        assert_eq!(linked.moves.get("PAY-1"), Some(&Moves::Loading(again)));
        linked.moves_answered(&key, again, Ok(vec![transition("2", "Done")]), false);
        assert_eq!(linked.moves.get("PAY-1"), Some(&Moves::Ready(vec![transition("2", "Done")])));
        // Moved while its moves were on their way: asked again too.
        assert!(linked.moved("PAY-1"));
        let (_, third) = linked.next_moves().remove(0);
        assert!(linked.moved("PAY-1"));
        linked.moves_answered("PAY-1", third, Ok(Vec::new()), false);
        assert_eq!(linked.moves.get("PAY-1"), Some(&Moves::Queued));
    }

    #[test]
    fn a_failure_waits_for_retry_and_a_rest_for_jira() {
        let mut linked = LinkedTickets::default();
        linked.want_moves("PAY-1", false, false);
        linked.want_moves("PAY-2", false, false);
        let asked = linked.next_moves();
        linked.moves_answered("PAY-1", asked[0].1, Err("Jira didn't answer".into()), false);
        // 429: queued again for when Jira answers again.
        linked.moves_answered("PAY-2", asked[1].1, Err("rate limited".into()), true);
        assert_eq!(linked.moves.get("PAY-2"), Some(&Moves::Queued));
        assert!(!linked.moves_due("PAY-1"), "a failure isn't asked again on every frame");
        linked.want_moves("PAY-1", false, true);
        assert_eq!(linked.next_moves().into_iter().map(|(k, _)| k).collect::<Vec<_>>(), ["PAY-2"], "opening the menu doesn't retry");
        linked.want_moves("PAY-1", true, true);
        assert_eq!(linked.next_moves().into_iter().map(|(k, _)| k).collect::<Vec<_>>(), ["PAY-1"], "Retry does");
    }

    #[test]
    fn the_menu_says_where_its_moves_stand() {
        let ready = Moves::Ready(vec![transition("1", "In Progress"), transition("2", "Done")]);
        let note = |current, moves, resting: Option<&str>| moves_note(&menu_moves(current, moves, resting.map(str::to_string)));
        assert_eq!(menu_moves(None, Some(&ready), None), MenuMoves::None, "a ticket Jira didn't show has nothing to move");
        assert_eq!(note(Some("To Do"), None, None).as_deref(), Some("Loading where it can go…"));
        assert_eq!(note(Some("To Do"), Some(&Moves::Loading(3)), None).as_deref(), Some("Loading where it can go…"));
        let failed = Moves::Failed("Jira didn't answer".into());
        assert_eq!(note(Some("To Do"), Some(&failed), None).as_deref(), Some("Couldn't load where it can go: Jira didn't answer"));
        assert_eq!(note(Some("To Do"), Some(&ready), Some("Jira rate limited · retrying at 14:32")).as_deref(), Some("Jira rate limited · retrying at 14:32"));
        let only_done = Moves::Ready(vec![transition("2", "Done")]);
        assert_eq!(note(Some("Done"), Some(&only_done), None).as_deref(), Some("Nowhere: the workflow has no way on"));
        let MenuMoves::Ready(moves) = menu_moves(Some("In Progress"), Some(&ready), None) else { panic!("ready") };
        assert_eq!(moves.iter().map(|t| t.to.name.as_str()).collect::<Vec<_>>(), ["Done"], "not where it is");
    }

    #[test]
    fn a_long_description_is_cut_at_a_line() {
        assert_eq!(shorten_description("## What\n- Behind `checkout_v2`", 700), ("## What\n- Behind `checkout_v2`".to_string(), false));
        let text = format!("## What\n{}\n- Behind `checkout_v2` and more words here", "x".repeat(20));
        assert_eq!(shorten_description(&text, 40), (format!("## What\n{}…", "x".repeat(20)), true));
        assert_eq!(shorten_description("one two three four five six", 20), ("one two three four…".to_string(), true));
    }
}
