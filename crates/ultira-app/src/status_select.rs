//! The ticket's status as a menu: the trigger is the status pill, the popover lists where the
//! workflow can move the ticket — grouped by category, coloured like the pill — and picking one
//! runs the transition. Arrow keys (or j/k) and Enter work while it's open.

use gpui_kit::assets::IconName;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::*;
use crate::theme::px;
use gpui_kit::prelude::FluentBuilder as _;
use ultira_atlassian::{StatusCategory, Transition};

use crate::hub::Hub;
use crate::theme::{self, HOVER, SELECTED, TEXT, TEXT_FAINT, c};

/// Open state of the status menu and its keyboard cursor.
pub(crate) struct StatusMenu {
    /// The ticket the menu is open for.
    open: Option<String>,
    cursor: usize,
    /// Focused while open, so the list gets the arrow keys.
    focus: FocusHandle,
    /// The list has had focus since opening (focus arrives a frame after the open).
    had_focus: bool,
}

impl StatusMenu {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self { open: None, cursor: 0, focus: cx.focus_handle(), had_focus: false }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }
}

/// One place the ticket can go.
#[derive(Clone)]
struct Option_ {
    transition: Transition,
    hex: u32,
}

/// Where a ticket in `current` can go, to-do first and done last (Jira's order within each): the
/// order of the status menu, and of a ticket chip's menu (see `pr_tickets`).
pub(crate) fn ordered_moves(current: &str, transitions: &[Transition]) -> Vec<Transition> {
    let mut moves: Vec<Transition> = transitions.iter().filter(|t| t.to.name != current).cloned().collect();
    moves.sort_by_key(|t| rank(t.to.category));
    moves
}

/// "Send back" when the transition's name says more than the target status ("Review" for
/// "In Review" doesn't).
pub(crate) fn via(t: &Transition) -> Option<String> {
    (!t.to.name.to_lowercase().contains(&t.name.to_lowercase())).then(|| t.name.clone())
}

fn rank(category: StatusCategory) -> u8 {
    match category {
        StatusCategory::ToDo => 0,
        StatusCategory::InProgress => 1,
        StatusCategory::Done => 2,
    }
}

/// The pill that opens the menu.
#[derive(IntoElement)]
struct StatusPill {
    label: SharedString,
    hex: u32,
    open: bool,
}

impl Selectable for StatusPill {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for StatusPill {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let hex = self.hex;
        h_flex()
            .id("status-pill")
            .h(px(28.))
            .px_3()
            .gap_1p5()
            .rounded(px(7.))
            .cursor_pointer()
            .bg(c(hex).opacity(if self.open { 0.26 } else { 0.16 }))
            .hover(move |s| s.bg(c(hex).opacity(0.24)))
            .text_color(c(hex))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(div().size(px(7.)).rounded_full().bg(c(hex)))
            .child(self.label)
            .child(Icon::new(IconName::ChevronDown).xsmall().when(self.open, |i| i.rotate(percentage(0.5))))
    }
}

impl Hub {
    /// Where the open ticket can be moved, to-do first and done last (Jira's order within each).
    fn status_options(&self) -> Vec<Option_> {
        let Some(issue) = self.current_issue() else { return vec![] };
        ordered_moves(&issue.summary.status.name, &self.transitions).into_iter().map(|t| Option_ { hex: theme::status_hex(t.to.category), transition: t }).collect()
    }

    /// Where the open ticket can be moved, in the menu's order.
    pub(crate) fn status_moves(&self) -> Vec<Transition> {
        self.status_options().into_iter().map(|o| o.transition).collect()
    }

    /// The `S` shortcut on a ticket page.
    pub(crate) fn open_status_menu(&mut self, cx: &mut Context<Self>) {
        if !self.status_options().is_empty() {
            self.set_status_menu(true, cx);
        }
    }

    /// Opening or closing through the popover itself, which hands focus back where it was.
    fn set_status_menu(&mut self, open: bool, cx: &mut Context<Self>) {
        self.status_menu.open = if open { self.current_issue().map(|i| i.summary.key.clone()) } else { None };
        self.status_menu.cursor = 0;
        self.status_menu.had_focus = false;
        cx.notify();
    }

    /// Closes the menu when it can't be shown any more (another page or ticket, no transitions
    /// left — the popover is just gone then, without telling anyone) or focus moved out of it.
    /// Called every render, before the `Modal` context is worked out.
    pub(crate) fn settle_status_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.status_menu.open.clone() else { return };
        let shown = self.page_id() == "ticket" && self.current_issue().is_some_and(|i| i.summary.key == key) && !self.status_options().is_empty();
        let focused = self.status_menu.focus.contains_focused(window, cx);
        self.status_menu.had_focus |= focused;
        if shown && (focused || !self.status_menu.had_focus) {
            return;
        }
        self.set_status_menu(false, cx);
        // Gone with its page: the page takes focus. Focus moved elsewhere (Tab): leave it there.
        if !shown {
            window.focus(&self.focus, cx);
        }
    }

    fn pick_status(&mut self, transition: Transition, cx: &mut Context<Self>) {
        if !self.status_menu.is_open() {
            return;
        }
        self.set_status_menu(false, cx);
        // The ticket open *now*, not when the menu was drawn.
        if let Some(key) = self.current_issue().map(|i| i.summary.key.clone()) {
            self.run_transition(key, transition.id, transition.to.name, cx);
        }
    }

    fn status_menu_key(&mut self, key: &str, options: &[Option_], cx: &mut Context<Self>) {
        let last = options.len().saturating_sub(1);
        let cursor = self.status_menu.cursor.min(last);
        match key {
            "down" | "j" => self.status_menu.cursor = if cursor == last { 0 } else { cursor + 1 },
            "up" | "k" => self.status_menu.cursor = if cursor == 0 { last } else { cursor - 1 },
            "enter" => {
                if let Some(o) = options.get(cursor) {
                    self.pick_status(o.transition.clone(), cx);
                }
                return;
            }
            _ => return,
        }
        cx.notify();
    }

    /// The status pill; a menu of transitions when the workflow allows any.
    pub(crate) fn render_status_select(&self, status: &str, hex: u32, cx: &mut Context<Self>) -> AnyElement {
        let label: SharedString = status.to_string().into();
        let options = self.status_options();
        if options.is_empty() {
            return crate::ui::dot_pill(label, hex).into_any_element();
        }
        let open = self.status_menu.is_open();
        let cursor = self.status_menu.cursor.min(options.len() - 1);
        let hub = cx.entity().downgrade();
        let toggle = hub.clone();
        let focus = self.status_menu.focus.clone();

        Popover::new("status-menu")
            .anchor(Anchor::TopRight)
            .open(open)
            .track_focus(&focus)
            .on_open_change(move |open, _, cx| {
                toggle.update(cx, |this, cx| this.set_status_menu(*open, cx)).ok();
            })
            .trigger(StatusPill { label, hex, open })
            .w(px(260.))
            .p_1()
            .content(move |_, _, _| {
                let keys = hub.clone();
                let keyed = options.clone();
                let mut list = v_flex()
                    .id("status-options")
                    .track_focus(&focus)
                    .on_key_down(move |event: &KeyDownEvent, _, cx| {
                        let key = event.keystroke.key.clone();
                        keys.update(cx, |this, cx| this.status_menu_key(&key, &keyed, cx)).ok();
                    })
                    .child(
                        div()
                            .px_2()
                            .pt_1p5()
                            .pb_1()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c(TEXT_FAINT))
                            .child("MOVE TO"),
                    );
                for (i, o) in options.iter().enumerate() {
                    // A hairline between categories.
                    if i > 0 && rank(options[i - 1].transition.to.category) != rank(o.transition.to.category) {
                        list = list.child(div().mx_2().my_1().h(px(1.)).bg(c(HOVER)));
                    }
                    let picker = hub.clone();
                    let hub = hub.clone();
                    let transition = o.transition.clone();
                    let hex = o.hex;
                    list = list.child(
                        h_flex()
                            .id(i)
                            .h(px(32.))
                            .px_2()
                            .gap_2p5()
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(i == cursor, |r| r.bg(c(SELECTED)))
                            .hover(|r| r.bg(c(HOVER)))
                            .child(div().flex_shrink_0().size(px(8.)).rounded_full().bg(c(hex)))
                            .child(div().flex_1().truncate().text_size(px(13.5)).text_color(c(TEXT)).child(o.transition.to.name.clone()))
                            .when_some(via(&o.transition), |r, via| {
                                r.child(div().flex_shrink_0().max_w(px(110.)).truncate().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(via))
                            })
                            .on_mouse_move(move |_, _, cx| {
                                hub.update(cx, |this, cx| {
                                    if this.status_menu.cursor != i {
                                        this.status_menu.cursor = i;
                                        cx.notify();
                                    }
                                })
                                .ok();
                            })
                            .on_click({
                                let hub = picker.clone();
                                move |_, _, cx| {
                                    hub.update(cx, |this, cx| this.pick_status(transition.clone(), cx)).ok();
                                }
                            }),
                    );
                }
                list
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{rank, via};
    use ultira_atlassian::{Status, StatusCategory, Transition};

    fn t(name: &str, to: &str, category: StatusCategory) -> Transition {
        Transition { id: "1".into(), name: name.into(), to: Status { name: to.into(), category } }
    }

    #[test]
    fn names_the_transition_only_when_it_differs() {
        assert_eq!(via(&t("Done", "Done", StatusCategory::Done)), None);
        assert_eq!(via(&t("Review", "In Review", StatusCategory::InProgress)), None);
        assert_eq!(via(&t("Send back", "In Progress", StatusCategory::InProgress)).as_deref(), Some("Send back"));
    }

    #[test]
    fn categories_run_from_to_do_to_done() {
        assert!(rank(StatusCategory::ToDo) < rank(StatusCategory::InProgress));
        assert!(rank(StatusCategory::InProgress) < rank(StatusCategory::Done));
    }
}
