//! Starting work on a ticket, shared by Create branch and Start agent: the project picker, and
//! the Jira side (move the ticket to In Progress, assign it to you) behind remembered check boxes.

use std::rc::Rc;

use anyhow::Context as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState};
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::{IssueSummary, StartPrefs, Status, StatusCategory, Transition, User};

use crate::hub::Hub;
use crate::modal::ModalElement;
use crate::theme::{GREEN, TEXT_FAINT, TEXT_MUTED, c};
use crate::toast::{ToastAction, ToastKind};
use crate::ui::{self, TooltipText};

/// The project a ticket's work goes into, with a filter for long lists.
pub(crate) struct ProjectPicker {
    key: String,
    pub(crate) project: Option<usize>,
    filter: Entity<InputState>,
    _filter_changes: Subscription,
}

impl ProjectPicker {
    pub(crate) fn new(key: &str, project: Option<usize>, window: &mut Window, cx: &mut Context<Hub>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter projects"));
        let changes = cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        ProjectPicker { key: key.to_string(), project, filter, _filter_changes: changes }
    }

    /// The filter field, where a start dialog opens.
    pub(crate) fn filter_focus(&self, cx: &App) -> FocusHandle {
        self.filter.read(cx).focus_handle(cx)
    }
}

/// One project in the picker: what picking it will do, and whose work is already there.
pub(crate) struct PickRow {
    pub(crate) note: String,
    pub(crate) tip: Option<String>,
    pub(crate) flag: Option<AnyElement>,
}

/// The ticket being started, and its workflow's transitions (`None` while they load).
pub(crate) struct TicketStart {
    pub(crate) ticket: IssueSummary,
    pub(crate) transitions: Option<Vec<Transition>>,
    /// "Assign to me" on a teammate's ticket: ticked in this dialog, never remembered.
    take_over: bool,
}

impl TicketStart {
    fn new(ticket: IssueSummary, transitions: Option<Vec<Transition>>) -> Self {
        TicketStart { ticket, transitions, take_over: false }
    }

    /// Whether "Assign to me" is ticked: as last time for a ticket nobody has, while taking
    /// one away from a teammate is asked every time.
    fn assigns(&self, prefs: StartPrefs) -> bool {
        if self.ticket.assignee.is_some() { self.take_over } else { prefs.assign }
    }
}

/// Where a dialog keeps its [`TicketStart`].
pub(crate) type StartOf = fn(&mut Hub) -> Option<&mut TicketStart>;

/// What starting work changes on a ticket in Jira, or what Undo puts back.
#[derive(Clone, Default)]
pub(crate) struct TicketChange {
    pub(crate) transition: Option<Transition>,
    /// The new assignee; `Some(None)` unassigns.
    pub(crate) assignee: Option<Option<User>>,
}

impl TicketChange {
    fn is_empty(&self) -> bool {
        self.transition.is_none() && self.assignee.is_none()
    }

    /// "moved to In Progress · assigned to you".
    fn describe(&self, me: Option<&User>) -> String {
        let assigned = self.assignee.as_ref().map(|user| match user {
            None => "unassigned".to_string(),
            Some(u) if me.is_some_and(|me| me.account_id == u.account_id) => "assigned to you".to_string(),
            Some(u) => format!("assigned to {}", u.name),
        });
        self.transition.iter().map(|t| format!("moved to {}", t.to.name)).chain(assigned).collect::<Vec<_>>().join(" · ")
    }
}

/// The workflow's step to In Progress, for a ticket that is still to do: the transition into
/// a status named In Progress, else the first into any in-progress status.
pub(crate) fn to_in_progress<'a>(status: &Status, transitions: &'a [Transition]) -> Option<&'a Transition> {
    if status.category != StatusCategory::ToDo {
        return None;
    }
    transitions.iter().filter(|t| t.to.category == StatusCategory::InProgress).min_by_key(|t| !t.to.name.eq_ignore_ascii_case("In Progress"))
}

impl Hub {
    /// Projects to offer for ticket `key`: those with a branch for it first, then those with
    /// branches of its Jira space, then by last use.
    pub(crate) fn ticket_projects(&self, key: &str, filter: &str) -> Vec<usize> {
        let mut list: Vec<usize> = (0..self.projects.len())
            .filter(|&i| self.projects[i].status.is_some())
            .filter(|&i| crate::matcher::score(filter, &[&self.projects[i].name]).is_some())
            .collect();
        list.sort_by_key(|&i| {
            let p = &self.projects[i];
            (!p.has_branch_for(key), p.space_branches(key) == 0, std::cmp::Reverse(p.last_used))
        });
        list
    }

    /// The picked project while the filter shows it: a pick it hides isn't what you're looking at,
    /// so the dialog's button waits.
    pub(crate) fn visible_pick(&self, picker: &ProjectPicker, cx: &App) -> Option<usize> {
        let query = picker.filter.read(cx).value();
        picker.project.filter(|p| query.trim().is_empty() || self.ticket_projects(&picker.key, &query).contains(p))
    }

    /// The picker's list, `shown` rows long: `row` says what each project would get, `pick`
    /// selects one. Enter in the filter picks the top match; once a match is picked, Enter goes
    /// on to the dialog's button.
    pub(crate) fn render_project_picker(
        &self,
        id: &'static str,
        picker: &ProjectPicker,
        shown: usize,
        row: impl Fn(usize) -> PickRow,
        pick: impl Fn(&mut Hub, usize, &mut Window, &mut Context<Hub>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut candidates = self.ticket_projects(&picker.key, &picker.filter.read(cx).value());
        // A project chosen before the dialog opened (the project page's card) is shown picked.
        if let Some(at) = picker.project.and_then(|p| candidates.iter().position(|&i| i == p)).filter(|&at| at >= shown) {
            let project = candidates.remove(at);
            candidates.insert(shown - 1, project);
        }
        let pick = Rc::new(pick);
        let rows: Vec<AnyElement> = candidates
            .iter()
            .take(shown)
            .map(|&i| {
                let p = &self.projects[i];
                let PickRow { note, tip, flag } = row(i);
                let selected = picker.project == Some(i);
                let pick = pick.clone();
                ui::table_row((id, i), selected)
                    .min_h(px(48.))
                    .control()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        pick(this, i, window, cx);
                        cx.notify();
                    }))
                    .when_some(tip, |el, tip| el.tooltip_text(tip))
                    .child(crate::projects::project_tile(p, 28.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(ui::truncated(p.name.clone()).text_size(px(15.)).font_medium())
                            .child(ui::truncated(note).text_size(px(13.)).text_color(c(TEXT_FAINT))),
                    )
                    .children(flag)
                    .when(selected, |el| el.child(Icon::new(IconName::Check).small().text_color(c(GREEN))))
                    .into_any_element()
            })
            .collect();
        let more = candidates.len().saturating_sub(shown);
        let (key, filter, picked) = (picker.key.clone(), picker.filter.clone(), picker.project);
        v_flex()
            .gap_2()
            .capture_action(cx.listener(move |this, enter: &Enter, window, cx| {
                let query = filter.read(cx).value();
                if enter.secondary || query.trim().is_empty() {
                    return;
                }
                let matches = this.ticket_projects(&key, &query);
                if picked.is_some_and(|p| matches.contains(&p)) {
                    return;
                }
                // Never on to the button with a pick the filter hides.
                cx.stop_propagation();
                if let Some(&top) = matches.first() {
                    pick(this, top, window, cx);
                    cx.notify();
                }
            }))
            .child(ui::label("Project"))
            .child(Input::new(&picker.filter).small().prefix(Icon::new(IconName::Search).small().text_color(c(TEXT_MUTED))))
            .child(v_flex().children(rows))
            .when(candidates.is_empty(), |el| el.child(ui::faint("No project matches.")))
            .when(more > 0, |el| el.child(ui::faint(format!("+{more} more — filter to find them"))))
    }

    /// The ticket as Jira has it now, with its transitions: the open ticket's are loaded already.
    pub(crate) fn ticket_start(&mut self, ticket: IssueSummary, loaded: StartOf, cx: &mut Context<Self>) -> TicketStart {
        if let Some(issue) = self.current_issue().filter(|i| i.summary.key == ticket.key) {
            return TicketStart::new(issue.summary.clone(), Some(self.transitions.clone()));
        }
        if let Some(jira) = self.jira.clone() {
            let key = ticket.key.clone();
            let k = key.clone();
            self.background(cx, move || (jira.issue(&k), jira.transitions(&k)), move |this, (issue, transitions), _| {
                // Closed meanwhile, or opened again for another ticket.
                let Some(start) = loaded(this).filter(|s| s.ticket.key == key) else { return };
                if let Ok(issue) = issue {
                    start.ticket = issue.summary;
                }
                start.transitions = Some(transitions.unwrap_or_default());
            });
        }
        TicketStart::new(ticket, None)
    }

    /// What the ticked boxes change on the ticket.
    pub(crate) fn start_change(&self, start: &TicketStart) -> TicketChange {
        let prefs = self.config.start;
        let transition = start.transitions.as_deref().and_then(|t| to_in_progress(&start.ticket.status, t)).filter(|_| prefs.in_progress).cloned();
        let assignee = self.new_assignee(&start.ticket).filter(|_| start.assigns(prefs)).map(Some);
        TicketChange { transition, assignee }
    }

    /// You, when the ticket is someone else's or nobody's.
    fn new_assignee(&self, ticket: &IssueSummary) -> Option<User> {
        let me = self.me.as_ref()?;
        (ticket.assignee.as_ref().map(|a| &a.account_id) != Some(&me.account_id)).then(|| me.clone())
    }

    /// The Jira check boxes for starting `start`'s ticket, where they would change something.
    pub(crate) fn render_start_options(&self, id: &'static str, start: &TicketStart, start_of: StartOf, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let prefs = self.config.start;
        let ticket = &start.ticket;
        let mut rows = Vec::new();
        if let Some(t) = start.transitions.as_deref().and_then(|t| to_in_progress(&ticket.status, t)) {
            rows.push(
                option_row((id, 0usize), prefs.in_progress, format!("Move to {}", t.to.name), format!("now {}", ticket.status.name))
                    .tooltip_text(format!("Jira's \"{}\" step, once the work has started", t.name))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.config.start.in_progress = !this.config.start.in_progress;
                        this.save_config();
                        cx.notify();
                    })),
            );
        }
        if self.new_assignee(ticket).is_some() {
            let now = ticket.assignee.as_ref().map_or("now unassigned".to_string(), |a| format!("now {} · this time only", a.name));
            let row = option_row((id, 1usize), start.assigns(prefs), "Assign to me".into(), now);
            rows.push(match ticket.assignee {
                Some(_) => row.on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(start) = start_of(this) {
                        start.take_over = !start.take_over;
                    }
                    cx.notify();
                })),
                None => row.on_click(cx.listener(|this, _, _, cx| {
                    this.config.start.assign = !this.config.start.assign;
                    this.save_config();
                    cx.notify();
                })),
            });
        }
        rows
    }

    /// Makes `change` in Jira and says so; `undoable` offers Undo when Jira can go back.
    pub(crate) fn change_ticket(&mut self, ticket: IssueSummary, change: TicketChange, undoable: bool, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        if change.is_empty() {
            return;
        }
        let key = ticket.key.clone();
        let busy = format!("Updating {key} in Jira…");
        self.set_message(busy.clone());
        let what = change.describe(self.me.as_ref());
        let (k, done) = (key.clone(), change.clone());
        let work = move || -> anyhow::Result<(Option<TicketChange>, Option<IssueSummary>)> {
            if let Some(assignee) = &done.assignee {
                jira.assign(&k, assignee.as_ref().map(|u| u.account_id.as_str())).context("couldn't change the assignee")?;
            }
            if let Some(t) = &done.transition {
                jira.transition(&k, &t.id).with_context(|| format!("couldn't move it to {}", t.to.name))?;
            }
            // Undo only when it can put everything back: the workflow may have no way back.
            let back = match &done.transition {
                Some(_) => jira.transitions(&k).ok().and_then(|ts| ts.into_iter().find(|t| t.to.name == ticket.status.name)).map(Some),
                None => Some(None),
            };
            let undo = back.filter(|_| undoable).map(|transition| TicketChange { transition, assignee: done.assignee.as_ref().map(|_| ticket.assignee.clone()) });
            Ok((undo, jira.issue(&k).ok().map(|i| i.summary)))
        };
        self.background(cx, work, move |this, result, cx| {
            this.settle_message(&busy);
            match result {
                Ok((undo, fresh)) => {
                    let undo = undo.zip(fresh.clone()).map(|(undo, fresh)| ToastAction::new("Undo", move |this, cx| this.change_ticket(fresh.clone(), undo.clone(), false, cx)));
                    this.toast(ToastKind::Done, format!("{key} {what}"), undo);
                    if let Some(fresh) = fresh.filter(|_| this.context.as_ref().is_some_and(|c| c.key == key)) {
                        this.context = Some(fresh);
                    }
                }
                Err(err) => this.toast(ToastKind::Failed, format!("{key}: {err:#}"), None),
            }
            if this.selected_issue.as_deref() == Some(key.as_str()) {
                this.select_issue(key, cx);
            }
            this.load_issues(cx);
        });
    }
}

/// The "Also" section of a start dialog, when any box applies.
pub(crate) fn also(options: Vec<Stateful<Div>>) -> Option<Div> {
    (!options.is_empty()).then(|| v_flex().gap_2().child(ui::label("Also")).children(options).child(ui::faint("Ultira remembers these for next time.")))
}

/// A remembered check box with what it changes from (`now Selected for Development`).
pub(crate) fn option_row(id: impl Into<ElementId>, checked: bool, label: String, note: String) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_2()
        // Room for the focus ring, without moving the row.
        .p(px(4.))
        .m(px(-4.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(14.))
        .control()
        .child(ui::checkbox(checked))
        .child(label)
        .child(ui::truncated(note).text_size(px(13.)).text_color(c(TEXT_FAINT)))
}

#[cfg(test)]
mod tests {
    use ultira_atlassian::{Status, StatusCategory, Transition};

    use super::to_in_progress;

    fn status(name: &str, category: StatusCategory) -> Status {
        Status { name: name.into(), category }
    }

    fn transition(id: &str, to: Status) -> Transition {
        Transition { id: id.into(), name: format!("to {}", to.name), to }
    }

    #[test]
    fn starts_progress_only_on_a_ticket_still_to_do() {
        let workflow = [
            transition("31", status("Backlog", StatusCategory::ToDo)),
            transition("25", status("Investigating", StatusCategory::InProgress)),
            transition("21", status("In Progress", StatusCategory::InProgress)),
        ];
        let todo = status("Selected for Development", StatusCategory::ToDo);
        assert_eq!(to_in_progress(&todo, &workflow).map(|t| t.id.as_str()), Some("21"));
        assert_eq!(to_in_progress(&todo, &workflow[..2]).map(|t| t.id.as_str()), Some("25"));
        assert_eq!(to_in_progress(&todo, &workflow[..1]), None);
        assert_eq!(to_in_progress(&status("In Code Review", StatusCategory::InProgress), &workflow), None);
    }
}
