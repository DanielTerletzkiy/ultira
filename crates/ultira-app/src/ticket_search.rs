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
    /// The query last asked of Jira.
    asked: Option<String>,
    /// Jira's latest answer and the query it answers.
    answer: Option<(String, Vec<TextHit>)>,
}

/// How a ticket matched outside its title: the tier and what the row says.
pub(crate) struct BodyMatch {
    pub(crate) score: Score,
    pub(crate) place: &'static str,
}

impl TextSearch {
    /// Tickets Jira found; kept while the next query runs, so the list doesn't flicker (they
    /// show only where they match the new query themselves, see [`Hub::body_match`]).
    pub(crate) fn found(&self) -> impl Iterator<Item = &IssueSummary> {
        self.hits().map(|h| &h.summary)
    }

    fn hits(&self) -> impl Iterator<Item = &TextHit> {
        self.answer.iter().flat_map(|(_, hits)| hits)
    }

    /// Takes Jira's answer to `query`, unless a newer question was asked meanwhile.
    fn answered(&mut self, query: String, hits: Vec<TextHit>) {
        if self.asked.as_ref() == Some(&query) {
            self.answer = Some((query, hits));
        }
    }

    /// Whether Jira found ticket `key` for exactly `query`, not for an earlier one.
    fn found_for(&self, key: &str, query: &str) -> bool {
        self.answer.as_ref().is_some_and(|(q, hits)| q == query && hits.iter().any(|h| h.summary.key == key))
    }
}

impl Hub {
    /// Asks Jira for the palette's `query` if it is still what the palette shows and wasn't the
    /// last question.
    pub(crate) fn search_ticket_text(&mut self, query: String, cx: &mut Context<Self>) {
        // Each pause in typing would be one more failed login while Jira rests (see `jira_resting`).
        let Some(jira) = self.jira.clone().filter(|_| !self.jira_resting()) else { return };
        let Some(palette) = self.palette.as_mut() else { return };
        let query = query.trim().to_lowercase();
        if query.chars().count() < MIN_QUERY || palette.query(cx) != query || palette.text.asked.as_ref() == Some(&query) {
            return;
        }
        palette.text.asked = Some(query.clone());
        let q = query.clone();
        self.background(cx, move || jira.search_text(&q, MAX_HITS), move |this, result, cx| {
            if let Err(err) = &result {
                this.jira_refused(err);
            }
            let highlighted = this.palette_highlight(cx);
            if let Some(palette) = this.palette.as_mut() {
                // A failed search just finds nothing more: the loaded lists still answer.
                palette.text.answered(query, result.unwrap_or_default());
            }
            this.keep_palette_highlight(highlighted, cx);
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
        text.is_some_and(|t| t.found_for(key, &query.trim().to_lowercase())).then_some(BodyMatch { score: (IN_COMMENTS, 0), place: "in its text" })
    }
}

#[cfg(test)]
mod tests {
    use ultira_atlassian::{IssueSummary, Status, StatusCategory, TextHit};

    use super::TextSearch;

    fn hit(key: &str) -> TextHit {
        let status = Status { name: "To Do".into(), category: StatusCategory::ToDo };
        let summary = IssueSummary { key: key.into(), summary: String::new(), status, issue_type: "Task".into(), priority: None, assignee: None, updated: String::new() };
        TextHit { summary, description: String::new(), comments: Vec::new() }
    }

    #[test]
    fn an_answer_vouches_only_for_its_own_query() {
        let mut search = TextSearch { asked: Some("webhook".into()), answer: None };
        search.answered("webhook".into(), vec![hit("PAY-311")]);
        assert!(search.found_for("PAY-311", "webhook"));
        // Typing on: the earlier answer stays listed, but says nothing about the new query.
        search.asked = Some("webhook outage".into());
        assert!(!search.found_for("PAY-311", "webhook outage"));
        assert_eq!(search.found().count(), 1);
        // A late answer to an earlier question is dropped; the current one replaces the list.
        search.answered("webhook".into(), Vec::new());
        assert_eq!(search.found().count(), 1);
        search.answered("webhook outage".into(), Vec::new());
        assert_eq!(search.found().count(), 0);
    }
}
