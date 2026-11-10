//! The ticket's status as a combobox: the trigger looks like the status pill, the list holds the
//! workflow transitions (searchable when there are many). Picking one runs the transition.

use gpui_kit::assets::IconName;
use gpui_kit::component::combobox::{Combobox, ComboboxEvent, ComboboxState};
use gpui_kit::component::searchable_list::SearchableVec;
use gpui_kit::component::{Icon, Sizable, h_flex};
use gpui_kit::*;

use crate::hub::Hub;
use crate::theme::c;

type State = ComboboxState<SearchableVec<SharedString>>;

pub(crate) struct StatusSelect {
    /// Ticket and transition labels the items were built for.
    signature: Vec<String>,
    /// Built with a search box (many transitions); changing that needs a new state.
    searchable: bool,
    pub(crate) state: Entity<State>,
    _changes: Subscription,
}

/// "Review" or "Send back → In Progress" when the transition's name isn't the target status.
fn label(t: &ultira_atlassian::Transition) -> String {
    if t.name.eq_ignore_ascii_case(&t.to.name) { t.to.name.clone() } else { format!("{} → {}", t.name, t.to.name) }
}

impl Hub {
    /// Keeps the combobox in step with the open ticket's transitions (needs the window to build).
    pub(crate) fn sync_status_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(issue) = self.current_issue() else {
            self.status_select = None;
            return;
        };
        let key = issue.summary.key.clone();
        let current = issue.summary.status.name.clone();
        let labels: Vec<String> = self.transitions.iter().filter(|t| t.to.name != current).map(label).collect();
        let signature: Vec<String> = std::iter::once(format!("{key}|{current}")).chain(labels.iter().cloned()).collect();
        if self.status_select.as_ref().is_some_and(|s| s.signature == signature) {
            return;
        }
        let items: Vec<SharedString> = labels.iter().cloned().map(SharedString::from).collect();
        let searchable = items.len() > 6;
        // Update in place: replacing the entity would drop the focus it may hold (after a pick
        // the trigger keeps focus), leaving every shortcut dead until the next click.
        if let Some(select) = self.status_select.as_mut().filter(|s| s.searchable == searchable) {
            select.state.update(cx, |state, cx| state.set_items(SearchableVec::new(items), window, cx));
            select.signature = signature;
            return;
        }
        let had_focus = self.status_select.as_ref().is_some_and(|s| s.state.read(cx).focus_handle(cx).contains_focused(window, cx));
        let state = cx.new(|cx| State::new(SearchableVec::new(items), vec![], window, cx).searchable(searchable));
        let changes = cx.subscribe(&state, |this: &mut Hub, state, event: &ComboboxEvent<SearchableVec<SharedString>>, cx| {
            // Single choice: Change fires on pick (Confirm again on close — ignore that one).
            let ComboboxEvent::Change(values) = event else { return };
            let Some(picked) = values.first() else { return };
            // The ticket open *now*, not when the list was built.
            let key = this.current_issue().map(|i| i.summary.key.clone());
            if let (Some(key), Some(t)) = (key, this.transitions.iter().find(|t| label(t) == picked.as_ref()).cloned()) {
                this.run_transition(key, t.id, t.name, cx);
            }
            state.update(cx, |state, cx| state.clear_selection(cx));
        });
        self.status_select = Some(StatusSelect { signature, searchable, state, _changes: changes });
        if had_focus {
            window.focus(&self.focus, cx);
        }
    }

    /// The status pill; a dropdown of transitions when the workflow allows any.
    pub(crate) fn render_status_select(&self, status: &str, hex: u32) -> AnyElement {
        let status: SharedString = status.to_string().into();
        let label = status.clone();
        let pill = move |open: bool| {
            h_flex()
                .h(px(28.))
                .px_3()
                .gap_1p5()
                .rounded(px(7.))
                .cursor_pointer()
                .bg(c(hex).opacity(0.16))
                .text_color(c(hex))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .child(div().size(px(7.)).rounded_full().bg(c(hex)))
                .child(label.clone())
                .child(Icon::new(if open { IconName::ChevronUp } else { IconName::ChevronDown }).xsmall())
        };
        match &self.status_select {
            // The signature's first entry is the ticket; the rest are the transitions.
            // No frame of its own and only as wide as the pill (the header would stretch it).
            Some(select) if select.signature.len() > 1 => h_flex()
                .flex_shrink_0()
                .child(
                    Combobox::new(&select.state)
                        .small()
                        .appearance(false)
                        .w_auto()
                        .menu_width(px(280.))
                        .search_placeholder("Move to…")
                        .render_trigger(move |ctx, _, _| pill(ctx.is_open())),
                )
                .into_any_element(),
            _ => crate::ui::dot_pill(status, hex).into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::label;
    use ultira_atlassian::{Status, StatusCategory, Transition};

    #[test]
    fn labels_name_the_target_when_it_differs() {
        let t = |name: &str, to: &str| Transition { id: "1".into(), name: name.into(), to: Status { name: to.into(), category: StatusCategory::InProgress } };
        assert_eq!(label(&t("Done", "Done")), "Done");
        assert_eq!(label(&t("Send back", "In Progress")), "Send back → In Progress");
    }
}
