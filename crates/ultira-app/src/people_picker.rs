//! @mentions in a ticket comment. Typing `@` lists the people who can see the ticket (Jira's
//! user search; those on the ticket first), ↑/↓ and Enter or Tab pick one, Esc closes the list.
//! The pick becomes one token in the comment and is posted as a real mention, so Jira notifies
//! them.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{IndentInline, InlineToken, MoveDown, MoveUp};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_adf::MentionSpan;
use ultira_atlassian::User;

use crate::hub::Hub;
use crate::theme::{BORDER, CARD, HOVER, SELECTED, TEXT, TEXT_FAINT, c};
use crate::ui;

/// Typing pauses this long before Jira is asked.
const LOOKUP_DELAY: Duration = Duration::from_millis(150);
const MAX_PEOPLE: u32 = 8;

/// The list under an `@` being typed in the comment box.
#[derive(Default)]
pub(crate) struct PeoplePicker {
    /// What follows the `@`, while the list is open.
    query: Option<String>,
    people: Vec<User>,
    cursor: usize,
    /// The newest lookup; older answers are dropped.
    request: u32,
    loading: bool,
    error: Option<String>,
    /// Where the `@` is whose list Esc (or Enter with no one to pick) closed: typing on after it
    /// doesn't bring the list back.
    dismissed: Option<usize>,
    /// Where the comment box was last drawn: the list sits above it, or below without room.
    comment_box: Rc<Cell<Bounds<Pixels>>>,
}

impl PeoplePicker {
    pub(crate) fn is_open(&self) -> bool {
        self.query.is_some()
    }

    pub(crate) fn avatars(&self) -> impl Iterator<Item = String> + '_ {
        self.people.iter().filter_map(|u| u.avatar.clone())
    }
}

/// The `@name` being typed before `caret`: the range from its `@` to the caret, and what
/// follows the `@`. An `@` counts at the start or after a space or bracket (not inside an email
/// address) and outside the mentions made already, for up to three words, as names go.
fn typed_mention(text: &str, caret: usize, made: &[Range<usize>]) -> Option<(Range<usize>, String)> {
    let before = text.get(..caret)?;
    let at = before.rfind('@')?;
    if made.iter().any(|m| m.contains(&at)) || before[..at].chars().next_back().is_some_and(|c| !c.is_whitespace() && !"([{\"'".contains(c)) {
        return None;
    }
    let query = &before[at + 1..];
    let fits = !query.starts_with(char::is_whitespace) && !query.contains('\n') && query.split_whitespace().count() <= 3 && query.chars().count() <= 40;
    fits.then(|| (at..caret, query.to_string()))
}

impl Hub {
    /// The comment changed: opens, narrows or closes the list.
    pub(crate) fn comment_typed(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.current_issue().map(|i| i.summary.key.clone()) else { return };
        let Some((range, query)) = self.typed_mention(cx) else {
            self.people_picker.dismissed = None;
            if self.people_picker.is_open() {
                self.close_people(cx);
            }
            return;
        };
        if self.people_picker.query.as_ref() == Some(&query) || self.people_picker.dismissed == Some(range.start) {
            return;
        }
        let on_ticket = self.ticket_people();
        let picker = &mut self.people_picker;
        picker.query = Some(query.clone());
        picker.cursor = 0;
        picker.error = None;
        picker.request += 1;
        if query.is_empty() {
            picker.people = on_ticket;
            picker.loading = false;
            cx.notify();
            return;
        }
        // What's listed narrows right away; Jira's answer replaces it.
        picker.people.retain(|u| crate::matcher::score(&query, &[&u.name]).is_some());
        picker.loading = true;
        let request = picker.request;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOOKUP_DELAY).await;
            this.update(cx, |this, cx| this.look_up_people(request, key, query, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn look_up_people(&mut self, request: u32, key: String, query: String, cx: &mut Context<Self>) {
        if self.people_picker.request != request {
            return;
        }
        // A resting Jira would only fail (see `jira_resting`): the ticket's own people stay listed.
        let Some(jira) = self.jira.clone().filter(|_| !self.jira_resting()) else {
            self.people_picker.loading = false;
            self.people_picker.error = self.jira_note();
            cx.notify();
            return;
        };
        self.background(cx, move || jira.mentionable_users(&key, &query, MAX_PEOPLE), move |this, result, cx| {
            if this.people_picker.request != request {
                return;
            }
            if let Err(err) = &result {
                this.jira_refused(err);
            }
            let picker = &mut this.people_picker;
            picker.loading = false;
            match result {
                Ok(found) => {
                    let me = this.me.as_ref().map(|m| m.account_id.clone());
                    let on_ticket: Vec<String> = this.ticket_people().into_iter().map(|u| u.account_id).collect();
                    let mut people: Vec<User> = found.into_iter().filter(|u| Some(&u.account_id) != me.as_ref()).collect();
                    // Stable: Jira's order within each group.
                    people.sort_by_key(|u| !on_ticket.contains(&u.account_id));
                    let picker = &mut this.people_picker;
                    picker.people = people;
                    picker.cursor = 0;
                    this.fetch_avatars(cx);
                }
                Err(err) => picker.error = Some(format!("Couldn't search people: {err:#}")),
            }
        });
    }

    /// The open ticket's assignee, reporter and commenters, minus you: likely names to mention.
    fn ticket_people(&self) -> Vec<User> {
        let Some(issue) = self.current_issue() else { return Vec::new() };
        let me = self.me.as_ref().map(|m| m.account_id.as_str());
        let mut people: Vec<User> = Vec::new();
        let commenters = issue.comments.iter().rev().filter_map(|c| c.author.as_ref());
        for user in issue.summary.assignee.iter().chain(issue.reporter.iter()).chain(commenters) {
            if Some(user.account_id.as_str()) != me && !people.iter().any(|p| p.account_id == user.account_id) {
                people.push(user.clone());
            }
        }
        people.truncate(MAX_PEOPLE as usize);
        people
    }

    fn typed_mention(&self, cx: &App) -> Option<(Range<usize>, String)> {
        let state = self.comment.read(cx);
        let made: Vec<Range<usize>> = state.tokens().iter().map(|t| t.range()).collect();
        typed_mention(&state.value(), state.cursor(), &made)
    }

    /// Enter or Tab with the list open: puts the highlighted person (or `index`) in the comment.
    /// The key is the list's while it shows, so Enter never posts a half-typed `@name`: with no
    /// one to pick the list closes (still looking, it waits for Jira). Whether the list was open.
    pub(crate) fn pick_person(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let picker = &self.people_picker;
        if !picker.is_open() {
            return false;
        }
        let person = picker.people.get(index.unwrap_or(picker.cursor)).cloned();
        match (person, self.typed_mention(cx)) {
            (Some(person), Some((range, _))) => {
                let token = InlineToken::new(person.account_id, format!("@{}", person.name));
                self.comment.update(cx, |state, cx| {
                    if state.replace_range_with_token(range, token, window, cx).is_ok() {
                        state.insert(" ", window, cx);
                    }
                    state.focus(window, cx);
                });
                self.close_people(cx);
            }
            (None, Some(_)) if self.people_picker.loading => {}
            // No one matches, or the caret left the `@name`.
            _ => self.dismiss_people(cx),
        }
        true
    }

    /// Closes the list and forgets an Esc: the next `@` (say, in the next comment) opens it.
    pub(crate) fn close_people(&mut self, cx: &mut Context<Self>) {
        let picker = &mut self.people_picker;
        picker.query = None;
        picker.people.clear();
        picker.loading = false;
        picker.dismissed = None;
        picker.request += 1;
        cx.notify();
    }

    /// Closes the list for the `@name` being typed: typing on after its `@` doesn't bring it back.
    fn dismiss_people(&mut self, cx: &mut Context<Self>) {
        let at = self.typed_mention(cx).map(|(range, _)| range.start);
        self.close_people(cx);
        self.people_picker.dismissed = at;
    }

    fn people_move(&mut self, by: isize, cx: &mut Context<Self>) {
        let picker = &mut self.people_picker;
        if !picker.people.is_empty() {
            picker.cursor = (picker.cursor as isize + by).rem_euclid(picker.people.len() as isize) as usize;
            cx.notify();
        }
    }

    /// The comment's text and the people it mentions.
    pub(crate) fn comment_content(&self, cx: &App) -> (String, Vec<MentionSpan>) {
        let content = self.comment.read(cx).content();
        let mentions = content.tokens().iter().map(|t| MentionSpan { range: t.range(), account_id: t.token().id().to_string() }).collect();
        (content.text().to_string(), mentions)
    }

    /// The comment box with the list next to it and its keys: ↑/↓ move, Tab picks (Enter is the
    /// box's own event), Esc closes the list before anything else.
    pub(crate) fn with_people_picker(&self, comment_box: Div, cx: &mut Context<Self>) -> Div {
        let open = self.people_picker.is_open();
        let drawn = self.people_picker.comment_box.clone();
        comment_box
            .relative()
            .child(canvas(move |bounds, _, _| drawn.set(bounds), |_, _, _, _| {}).absolute().inset_0())
            .when(open, |el| {
                el.capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                    cx.stop_propagation();
                    this.people_move(-1, cx);
                }))
                .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                    cx.stop_propagation();
                    this.people_move(1, cx);
                }))
                .capture_action(cx.listener(|this, _: &crate::shortcuts::Dismiss, _, cx| {
                    cx.stop_propagation();
                    this.dismiss_people(cx);
                }))
                .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                    if this.pick_person(None, window, cx) {
                        cx.stop_propagation();
                    }
                }))
                // Above the box; below it when the window has no room above, never over it.
                .child(
                    deferred(anchored().attach(self.people_picker.comment_box.get(), Anchor::TopLeft).anchor(Anchor::BottomLeft).offset(point(px(0.), px(-6.))).child(self.render_people(cx)))
                        .with_priority(1),
                )
            })
    }

    fn render_people(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let picker = &self.people_picker;
        let query = picker.query.clone().unwrap_or_default();
        let on_ticket: Vec<String> = self.ticket_people().into_iter().map(|u| u.account_id).collect();
        let note = match (&picker.error, picker.people.is_empty(), picker.loading) {
            (Some(err), _, _) => Some(err.clone()),
            (None, true, true) => Some("Looking for people…".into()),
            (None, true, false) if query.is_empty() => Some("Type a name to mention someone".into()),
            (None, true, false) => Some(format!("No one who can see this ticket matches “{query}”")),
            _ => None,
        };
        v_flex()
            .id("people-picker")
            .w(px(320.))
            .p_1()
            .rounded(px(10.))
            .bg(c(CARD))
            .border_1()
            .border_color(c(BORDER))
            .shadow_lg()
            // What's under the list gets no hover or tooltips.
            .occlude()
            // Clicks here keep the caret in the comment.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(div().px_2().pt_1p5().pb_1().text_size(px(11.)).font_weight(FontWeight::SEMIBOLD).text_color(c(TEXT_FAINT)).child("MENTION"))
            .when_some(note, |el, note| el.child(div().px_2().pb_2().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(note)))
            .children(picker.people.iter().enumerate().map(|(i, person)| {
                h_flex()
                    .id(("person", i))
                    .h(px(36.))
                    .px_2()
                    .gap_2p5()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(i == picker.cursor, |r| r.bg(c(SELECTED)))
                    .hover(|r| r.bg(c(HOVER)))
                    .child(ui::avatar_img(&person.name, person.avatar.as_deref(), 24.))
                    .child(div().flex_1().truncate().text_size(px(14.)).text_color(c(TEXT)).child(person.name.clone()))
                    .when(on_ticket.contains(&person.account_id), |r| r.child(div().flex_shrink_0().text_size(px(12.)).text_color(c(TEXT_FAINT)).child("on this ticket")))
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.people_picker.cursor != i {
                            this.people_picker.cursor = i;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_person(Some(i), window, cx);
                    }))
            }))
            .child(
                h_flex()
                    .px_2()
                    .pt_1()
                    .pb_0p5()
                    .gap_3()
                    .text_size(px(12.))
                    .text_color(c(TEXT_FAINT))
                    .child(h_flex().gap_1().child(ui::kbd("↑↓")).child("move"))
                    .child(h_flex().gap_1().child(ui::kbd("⏎")).child("mention"))
                    .child(h_flex().gap_1().child(ui::kbd("Esc")).child("close")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::typed_mention;

    fn typed(text: &str) -> Option<String> {
        typed_mention(text, text.len(), &[]).map(|(range, query)| {
            assert_eq!(&text[range.clone()], format!("@{query}"));
            query
        })
    }

    #[test]
    fn an_at_starts_a_mention() {
        assert_eq!(typed("@").as_deref(), Some(""));
        assert_eq!(typed("thanks @Mar").as_deref(), Some("Mar"));
        assert_eq!(typed("(@maria lo").as_deref(), Some("maria lo"));
    }

    #[test]
    fn not_in_emails_or_after_a_space_or_long_text() {
        assert_eq!(typed("mail sam@acme.com"), None);
        assert_eq!(typed("@ maria"), None);
        assert_eq!(typed("@one two three four"), None);
        assert_eq!(typed("no at here"), None);
    }

    #[test]
    fn a_made_mention_is_not_typed_again() {
        let text = "@Maria Lopez hi @Sam";
        let made = vec![0..12, 16..20];
        assert_eq!(typed_mention(text, text.len(), &made), None);
        assert_eq!(typed_mention(text, 4, &[]).map(|(_, q)| q).as_deref(), Some("Mar"));
    }
}
