//! Back/forward history, like a browser: the mouse's side buttons and ⌘[ / ⌘] (bound with the
//! other shortcuts).
//! Pages are recorded as they are shown, so every way of getting somewhere (rail, sidebar,
//! tables, notifications) is covered without each of them knowing about history.

use std::path::PathBuf;

use gpui_kit::*;

use crate::hub::{Hub, View};

actions!(ultira, [Back, Forward]);

const MAX_PAGES: usize = 100;

/// What is on screen: a view, plus the ticket or project page open in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Page {
    view: View,
    ticket: Option<String>,
    project: Option<PathBuf>,
    /// The pull request whose page is open over the view (its identity).
    pr: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct History {
    pages: Vec<Page>,
    at: usize,
    /// Pages dropped from the start (past [`MAX_PAGES`]), so a page's place stays the same.
    dropped: usize,
    /// The place of the PR page a ticket was opened from (its chip, `T`, ⌘K).
    ticket_from: Option<usize>,
}

impl History {
    /// Records `page` if it differs from the current one; a new page drops the forward history.
    fn visit(&mut self, page: Page) {
        if self.pages.get(self.at) == Some(&page) {
            return;
        }
        if !self.pages.is_empty() {
            self.pages.truncate(self.at + 1);
        }
        self.pages.push(page);
        if self.pages.len() > MAX_PAGES {
            self.pages.remove(0);
            self.dropped += 1;
        }
        self.at = self.pages.len() - 1;
    }

    /// A ticket is opened from the current page, a PR page: the page after it came from there.
    fn open_from_pr_page(&mut self) {
        self.ticket_from = self.pages.get(self.at).is_some_and(|page| page.pr.is_some()).then_some(self.dropped + self.at);
    }

    /// The current page is the one opened from the PR page just before it (not one that page was
    /// opened over: closing a PR page opened over a ticket returns to that ticket, and Esc there
    /// leaves the ticket).
    fn after_pr_page(&self) -> bool {
        let Some(at) = self.at.checked_sub(1) else { return false };
        self.ticket_from == Some(self.dropped + at) && self.pages.get(at).is_some_and(|page| page.pr.is_some())
    }

    /// Moves one step back (`-1`) or forward (`1`) and returns the page there.
    fn step(&mut self, by: isize) -> Option<Page> {
        let at = self.at.checked_add_signed(by).filter(|&at| at < self.pages.len())?;
        self.at = at;
        Some(self.pages[at].clone())
    }
}

impl Hub {
    fn page(&self) -> Page {
        Page {
            view: self.view,
            ticket: self.selected_issue.clone().filter(|_| self.view == View::Tickets && self.ticket_open),
            project: self.selected_project().map(|p| p.path.clone()).filter(|_| self.view == View::Projects && self.project_open),
            pr: self.pr_page.open.as_ref().map(|p| p.id.clone()),
        }
    }

    /// Called on every render.
    pub(crate) fn record_page(&mut self) {
        let page = self.page();
        self.history.visit(page);
    }

    /// A ticket is being opened from the PR page on screen (its chip, `T`, ⌘K).
    pub(crate) fn open_ticket_from_pr_page(&mut self) {
        self.history.open_from_pr_page();
    }

    /// The open ticket page was reached from a PR's page (its chip, `T`): Esc and the back
    /// button return there, as Back does, not to the ticket list.
    pub(crate) fn ticket_from_pr_page(&self) -> bool {
        self.view == View::Tickets && self.ticket_open && self.pr_page.open.is_none() && self.history.after_pr_page()
    }

    /// Esc or the back button on a ticket's page: back to the PR page it came from, else the list.
    pub(crate) fn leave_ticket(&mut self, cx: &mut Context<Self>) {
        if self.ticket_from_pr_page() {
            self.go(-1, cx);
        } else {
            self.ticket_open = false;
        }
        cx.notify();
    }

    pub(crate) fn go(&mut self, by: isize, cx: &mut Context<Self>) {
        // ⌘[ in a dialog would change the page behind it.
        if self.modal_open {
            return;
        }
        let Some(page) = self.history.step(by) else { return };
        self.ticket_open = false;
        self.project_open = false;
        if let Some(key) = page.ticket {
            self.open_ticket(key, cx);
        } else if let Some(index) = page.project.and_then(|path| self.projects.iter().position(|p| p.path == path)) {
            self.set_view(View::Projects, cx);
            self.open_project(index, cx);
        } else {
            self.set_view(page.view, cx);
        }
        match page.pr {
            Some(id) => self.open_pr_page(&id, cx),
            None => self.close_pr_page(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{History, MAX_PAGES, Page};
    use crate::hub::View;

    fn page(view: View) -> Page {
        Page { view, ticket: None, project: None, pr: None }
    }

    #[test]
    fn back_forward_and_branching() {
        let mut h = History::default();
        h.visit(page(View::Home));
        h.visit(page(View::Tickets));
        h.visit(page(View::Tickets));
        h.visit(page(View::Projects));
        assert_eq!(h.step(-1), Some(page(View::Tickets)));
        assert_eq!(h.step(-1), Some(page(View::Home)));
        assert_eq!(h.step(-1), None);
        assert_eq!(h.step(1), Some(page(View::Tickets)));
        // Re-rendering the page we went back to doesn't touch history…
        h.visit(page(View::Tickets));
        assert_eq!(h.step(1), Some(page(View::Projects)));
        h.step(-1);
        // …but going somewhere new drops the forward pages.
        h.visit(page(View::Settings));
        assert_eq!(h.step(1), None);
        assert_eq!(h.step(-1), Some(page(View::Tickets)));
    }

    fn ticket(key: &str, pr: Option<&str>) -> Page {
        Page { ticket: Some(key.into()), pr: pr.map(str::to_string), ..page(View::Tickets) }
    }

    #[test]
    fn a_ticket_opened_from_a_pr_page_knows_it() {
        let mut h = History::default();
        h.visit(page(View::Home));
        h.visit(Page { pr: Some("pr-1".into()), ..page(View::Home) });
        assert!(!h.after_pr_page());
        h.open_from_pr_page();
        h.visit(ticket("PAY-1", None));
        assert!(h.after_pr_page());
        // Esc (one step back) lands on the PR page, not the ticket list; forward again still knows.
        assert_eq!(h.step(-1).and_then(|p| p.pr), Some("pr-1".to_string()));
        assert_eq!(h.step(1), Some(ticket("PAY-1", None)));
        assert!(h.after_pr_page());
        // A ticket opened from the list doesn't.
        h.visit(page(View::Tickets));
        h.visit(ticket("PAY-2", None));
        assert!(!h.after_pr_page());
    }

    /// A PR page opened over a ticket's page (its PR rows, ⌘K) and closed again returns to the
    /// ticket, and Esc there leaves the ticket: it never opens the PR page again.
    #[test]
    fn closing_a_pr_page_over_a_ticket_is_not_coming_from_it() {
        let mut h = History::default();
        h.visit(page(View::Tickets));
        h.visit(ticket("PAY-1", None));
        h.visit(ticket("PAY-1", Some("pr-1")));
        h.visit(ticket("PAY-1", None));
        assert!(!h.after_pr_page());
        // Even when that ticket was itself opened from another PR page.
        let mut h = History::default();
        h.visit(Page { pr: Some("pr-0".into()), ..page(View::Home) });
        h.open_from_pr_page();
        h.visit(ticket("PAY-1", None));
        assert!(h.after_pr_page());
        h.visit(ticket("PAY-1", Some("pr-1")));
        h.visit(ticket("PAY-1", None));
        assert!(!h.after_pr_page());
        // And one opened from that PR page with T does.
        h.visit(ticket("PAY-1", Some("pr-1")));
        h.open_from_pr_page();
        h.visit(ticket("PAY-2", None));
        assert!(h.after_pr_page());
    }

    #[test]
    fn places_hold_past_the_page_limit() {
        let mut h = History::default();
        for i in 0..MAX_PAGES {
            h.visit(ticket(&format!("PAY-{i}"), None));
        }
        h.visit(Page { pr: Some("pr-1".into()), ..page(View::Home) });
        h.open_from_pr_page();
        h.visit(ticket("PAY-X", None));
        assert!(h.after_pr_page());
    }
}
