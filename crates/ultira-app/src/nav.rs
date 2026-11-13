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
        }
        self.at = self.pages.len() - 1;
    }

    /// The page before the current one opened a pull request's page over its view.
    fn after_pr_page(&self) -> bool {
        self.at.checked_sub(1).and_then(|at| self.pages.get(at)).is_some_and(|page| page.pr.is_some())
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
    use super::{History, Page};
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

    #[test]
    fn a_ticket_opened_from_a_pr_page_knows_it() {
        let mut h = History::default();
        h.visit(page(View::Home));
        h.visit(Page { pr: Some("pr-1".into()), ..page(View::Home) });
        assert!(!h.after_pr_page());
        h.visit(Page { ticket: Some("PAY-1".into()), ..page(View::Tickets) });
        assert!(h.after_pr_page());
        // Esc (one step back) lands on the PR page, not the ticket list.
        assert_eq!(h.step(-1).and_then(|p| p.pr), Some("pr-1".to_string()));
        // A ticket opened from the list doesn't.
        h.visit(page(View::Tickets));
        h.visit(Page { ticket: Some("PAY-2".into()), ..page(View::Tickets) });
        assert!(!h.after_pr_page());
    }
}
