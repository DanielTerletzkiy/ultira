//! Cmd-K's tickets beyond the loaded lists: Jira's full-text search over every ticket's summary,
//! description and comments, asked once typing pauses, and where each ticket matched.

use gpui_kit::*;
use ultira_atlassian::{IssueSummary, TextHit};

use crate::hub::Hub;
use crate::matcher::{self, IN_COMMENTS, IN_DESCRIPTION, Score};

/// Fewer letters than this aren't worth a Jira search (nearly everything matches).
const MIN_QUERY: usize = 3;
const MAX_HITS: u32 = 20;

/// The last text search of an open palette.
#[derive(Default)]
pub(crate) struct TextSearch {
    /// What was asked, and Jira's answer once it came.
    asked: Option<(String, Option<Vec<TextHit>>)>,
}

/// How a ticket matched outside its title: the tier and what the row says.
pub(crate) struct BodyMatch {
    pub(crate) score: Score,
    pub(crate) place: &'static str,
}

impl TextSearch {
    /// Tickets Jira found; kept while the next query runs, so the list doesn't flicker.
    pub(crate) fn found(&self) -> impl Iterator<Item = &IssueSummary> {
        self.hits().map(|h| &h.summary)
    }

    fn hits(&self) -> impl Iterator<Item = &TextHit> {
        self.asked.iter().flat_map(|(_, found)| found.iter().flatten())
    }
}

impl Hub {
    /// Asks Jira for the palette's `query` if it is still what the palette shows and wasn't the
    /// last question.
    pub(crate) fn search_ticket_text(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(jira) = self.jira.clone() else { return };
        let Some(palette) = self.palette.as_mut() else { return };
        let query = query.trim().to_lowercase();
        if query.chars().count() < MIN_QUERY || palette.query(cx) != query || palette.text.asked.as_ref().is_some_and(|(q, _)| *q == query) {
            return;
        }
        // The answer so far stays until this one comes.
        let earlier = palette.text.asked.take().and_then(|(_, found)| found);
        palette.text.asked = Some((query.clone(), earlier));
        let q = query.clone();
        self.background(cx, move || jira.search_text(&q, MAX_HITS), move |this, result, _| {
            let Some((asked, found)) = this.palette.as_mut().and_then(|p| p.text.asked.as_mut()) else { return };
            if *asked == query {
                // A failed search just finds nothing more: the loaded lists still answer.
                *found = Some(result.unwrap_or_default());
            }
        });
    }

    /// Where ticket `key` matches `query` beyond its title: its description or a comment, from
    /// the open ticket or Jira's answer. A ticket Jira found for exactly this query matches
    /// somewhere even when Ultira can't tell where (Jira folds words its own way).
    pub(crate) fn body_match(&self, key: &str, query: &str) -> Option<BodyMatch> {
        let text = self.palette.as_ref().map(|p| &p.text);
        let hit = text.and_then(|t| t.hits().find(|h| h.summary.key == key));
        let open = self.current_issue().filter(|i| i.summary.key == key);
        let description = hit.map(|h| h.description.clone()).or_else(|| open.map(|i| ultira_adf::plain_text(&i.description)));
        if description.is_some_and(|d| matcher::text_has(query, &d)) {
            return Some(BodyMatch { score: (IN_DESCRIPTION, 0), place: "in description" });
        }
        let mut comments = hit.into_iter().flat_map(|h| h.comments.iter().cloned()).chain(open.into_iter().flat_map(|i| i.comments.iter().map(|c| ultira_adf::plain_text(&c.body))));
        if comments.any(|c| matcher::text_has(query, &c)) {
            return Some(BodyMatch { score: (IN_COMMENTS, 0), place: "in a comment" });
        }
        let asked_now = text.and_then(|t| t.asked.as_ref()).is_some_and(|(q, _)| *q == query.trim().to_lowercase());
        (asked_now && hit.is_some()).then_some(BodyMatch { score: (IN_COMMENTS, 0), place: "in its text" })
    }
}
