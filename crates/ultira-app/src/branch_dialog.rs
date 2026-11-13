//! "Create branch" for a ticket: pick the project, name the branch (a new one starts from the
//! freshly fetched default branch of origin), and with the remembered boxes also open it in the
//! IDE and move the ticket along in Jira, so starting work is one step.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::IssueSummary;

use crate::hub::Hub;
use crate::modal::{ModalElement, ModalFocus};
use crate::start_work::{PickRow, ProjectPicker, TicketStart, option_row};
use crate::theme::{self, BORDER, CARD, RED, SIDEBAR, TEXT_MUTED, c};
use crate::ui;

pub struct BranchDialog {
    start: TicketStart,
    pub(crate) picker: ProjectPicker,
    name: Entity<InputState>,
    pub(crate) modal: ModalFocus,
    _name_changes: Subscription,
}

/// What the open Create branch dialog starts.
fn branch_start(hub: &mut Hub) -> Option<&mut TicketStart> {
    hub.branch_dialog.as_mut().map(|d| &mut d.start)
}

impl Hub {
    /// Opens Create branch for `ticket`, in `project` when given, else the likeliest one.
    pub(crate) fn open_branch_dialog(&mut self, ticket: IssueSummary, project: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let project = project.or_else(|| self.ticket_projects(&ticket.key, "").first().copied());
        let suggested = match project {
            Some(i) => self.suggested_branch(i, &ticket),
            None => crate::projects::branch_name(&ticket.key, &ticket.summary),
        };
        let name = cx.new(|cx| InputState::new(window, cx).default_value(suggested));
        // Enter there creates it, like anywhere in the dialog (see `modal`).
        let changes = cx.subscribe_in(&name, window, |_, _, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        let picker = ProjectPicker::new(&ticket.key, project, window, cx);
        let modal = ModalFocus::new(cx).first(picker.filter_focus(cx));
        let start = self.ticket_start(ticket, branch_start, cx);
        self.branch_dialog = Some(BranchDialog { start, picker, name, modal, _name_changes: changes });
        cx.notify();
    }

    /// The ticket's branch in `project` when it has one, else a new name from the ticket.
    fn suggested_branch(&self, project: usize, ticket: &IssueSummary) -> String {
        let status = self.projects[project].status.as_ref();
        let existing = status.and_then(|s| s.branches.iter().find(|b| ultira_git::branch_mentions(b, &ticket.key)));
        existing.cloned().unwrap_or_else(|| crate::projects::branch_name(&ticket.key, &ticket.summary))
    }

    /// The name typed in, unless it is (still) the selected project's suggestion: then every
    /// project gets its own, since another one may have the ticket's branch already.
    fn typed_branch(&self, dialog: &BranchDialog, cx: &App) -> Option<String> {
        let typed = dialog.name.read(cx).value().trim().to_string();
        let suggested = dialog.picker.project.map(|i| self.suggested_branch(i, &dialog.start.ticket));
        (!typed.is_empty() && suggested.as_ref() != Some(&typed)).then_some(typed)
    }

    fn pick_branch_project(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.branch_dialog.as_ref() else { return };
        if self.typed_branch(dialog, cx).is_none() {
            let suggested = self.suggested_branch(project, &dialog.start.ticket);
            dialog.name.update(cx, |input, cx| input.set_value(suggested, window, cx));
        }
        if let Some(d) = self.branch_dialog.as_mut() {
            d.picker.project = Some(project);
        }
    }

    /// Opens in the IDE afterwards: ticked, and the project has one.
    fn opens_ide(&self, project: usize) -> bool {
        self.config.start.open_ide && self.projects[project].preferred.is_some()
    }

    fn create_branch(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.branch_dialog.as_ref() else { return };
        let Some(project) = self.visible_pick(&dialog.picker, cx) else { return };
        let branch = self.typed_branch(dialog, cx).unwrap_or_else(|| self.suggested_branch(project, &dialog.start.ticket));
        if dialog.name.read(cx).value().trim().is_empty() || !ultira_git::valid_branch_name(&branch) {
            return;
        }
        let (ticket, change) = (dialog.start.ticket.clone(), self.start_change(&dialog.start));
        let open = self.opens_ide(project);
        self.branch_dialog = None;
        // Jira changes once the branch is there; a refused or cancelled checkout leaves it be.
        let then = Box::new(move |this: &mut Hub, cx: &mut Context<Hub>| this.change_ticket(ticket, change, true, cx));
        self.get_branch(project, branch, open, Some(then), cx);
    }

    pub(crate) fn close_branch_dialog(&mut self, cx: &mut Context<Self>) {
        self.branch_dialog = None;
        cx.notify();
    }

    pub(crate) fn render_branch_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.branch_dialog.as_ref()?;
        let ticket = &dialog.start.ticket;
        let selected = self.visible_pick(&dialog.picker, cx);
        let typed = self.typed_branch(dialog, cx);
        let branch_in = |i: usize| typed.clone().unwrap_or_else(|| self.suggested_branch(i, ticket));
        let row = |i: usize| {
            let branch = branch_in(i);
            let status = self.projects[i].status.as_ref();
            let (place, tip) = self.branch_place(i, &branch, self.opens_ide(i));
            let note = match status {
                Some(s) if s.branches.contains(&branch) => format!("{branch} exists · {place}"),
                Some(s) => format!("new branch {} · {place}", crate::details::new_branch_from(s)),
                None => place,
            };
            PickRow { note, tip: Some(tip), flag: None }
        };
        let picker = self.render_project_picker("branch-project", &dialog.picker, 4, row, |this, i, window, cx| this.pick_branch_project(i, window, cx), cx);

        let chosen = selected.map(|i| (i, branch_in(i)));
        let empty = dialog.name.read(cx).value().trim().is_empty();
        let valid = !empty && chosen.as_ref().is_some_and(|(_, b)| ultira_git::valid_branch_name(b));
        let exists = chosen.as_ref().is_some_and(|(i, b)| self.projects[*i].status.as_ref().is_some_and(|s| s.branches.contains(b)));
        // The same plan the confirm button carries out, in full.
        let plan = chosen.as_ref().map(|(i, b)| self.branch_place(*i, b, self.opens_ide(*i)).1);
        let name_note = match (&chosen, valid) {
            (Some(_), false) if !empty => {
                div().text_size(px(13.)).text_color(c(RED)).child("Not a valid branch name: no spaces, \"..\" or any of ~ ^ : ? * [ \\").into_any_element()
            }
            _ => ui::faint(plan.unwrap_or_default()).into_any_element(),
        };

        let mut options = Vec::new();
        if let Some((ide, _)) = selected.and_then(|i| self.projects[i].preferred.as_ref()) {
            options.push(option_row("branch-open-ide", self.config.start.open_ide, format!("Open in {}", ultira_ide::product_name(ide)), String::new()).on_click(cx.listener(
                |this, _, _, cx| {
                    this.config.start.open_ide = !this.config.start.open_ide;
                    this.save_config();
                    cx.notify();
                },
            )));
        }
        options.extend(self.render_start_options("branch-option", &dialog.start, branch_start, cx));

        let label = match (exists, selected.is_some_and(|i| self.opens_ide(i))) {
            (false, _) => "Create branch",
            (true, true) => "Open branch",
            (true, false) => "Check out",
        };
        Some(
            div()
                .id("branch-dialog-backdrop")
                .absolute()
                .inset_0()
                // The page underneath gets no hover, tooltips or clicks.
                .occlude()
                .bg(gpui_kit::black().opacity(0.7))
                .flex()
                .items_center()
                .justify_center()
                .on_click(cx.listener(|this, _, _, cx| this.close_branch_dialog(cx)))
                .child(
                    v_flex()
                        .id("branch-dialog")
                        .w(px(560.))
                        // Never wider than the window (a high zoom, a small window).
                        .max_w(relative(0.94))
                        .max_h(relative(0.94))
                        .rounded(px(14.))
                        .overflow_hidden()
                        .bg(c(CARD))
                        .border_1()
                        .border_color(c(BORDER))
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            v_flex()
                                .id("branch-dialog-form")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_4()
                                .gap_4()
                                .child(
                                    h_flex()
                                        .gap_3()
                                        .child(ui::icon_tile(IconName::GitBranchPlus, theme::accent(), 40.))
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .child(div().text_size(px(20.)).font_bold().child("Create branch"))
                                                .child(ui::truncated(format!("{} {}", ticket.key, ticket.summary)).text_size(px(14.)).text_color(c(TEXT_MUTED))),
                                        )
                                        .child(ui::icon_button("close-branch-dialog", IconName::X).on_click(cx.listener(|this, _, _, cx| this.close_branch_dialog(cx)))),
                                )
                                .child(picker)
                                .child(v_flex().gap_2().child(ui::label("Branch")).child(Input::new(&dialog.name)).child(name_note))
                                .children(crate::start_work::also(options)),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .p_4()
                                .gap_3()
                                .bg(c(SIDEBAR))
                                .border_t_1()
                                .border_color(c(BORDER))
                                .child(div().flex_1())
                                .child(ui::outline_button("cancel-branch", None, "Cancel").control().on_click(cx.listener(|this, _, _, cx| this.close_branch_dialog(cx))))
                                .child(
                                    ui::accent_button("create-branch", Some(IconName::GitBranchPlus), label)
                                        .when(!valid, |el| el.opacity(0.5))
                                        .control()
                                        .on_click(cx.listener(|this, _, _, cx| this.create_branch(cx))),
                                ),
                        )
                        .dialog("branch-dialog", &dialog.modal.panel, |this, _, cx| this.create_branch(cx), cx),
                )
                .into_any_element(),
        )
    }
}
