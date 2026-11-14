//! What Ultira shows while Jira doesn't answer: why, since when, and the tickets it got last,
//! never an empty list or a 0 that reads as "nothing is assigned to you".

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_atlassian::JiraError;

use crate::hub::{Hub, View};
use crate::settings::SettingsSection;
use crate::theme::{AMBER, TEXT_MUTED, c, tint};
use crate::ui;

/// The longest Retry-After honoured: it's whatever the server sent, and an absurd wait would
/// never ask again (or overflow the clock).
const MAX_WAIT: Duration = Duration::from_secs(60 * 60);

/// Why Jira didn't answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// 401: the saved token is wrong, expired or revoked.
    Rejected,
    /// 403: the login may not use Jira's API (or Jira wants a captcha first).
    Forbidden,
    /// 429.
    RateLimited,
    /// An outage, the network, or any other error.
    Down,
}

impl Trouble {
    pub(crate) fn of(err: &anyhow::Error) -> Self {
        match err.downcast_ref::<JiraError>().map(|e| e.code) {
            Some(401) => Trouble::Rejected,
            Some(403) => Trouble::Forbidden,
            Some(429) => Trouble::RateLimited,
            _ => Trouble::Down,
        }
    }

    /// Asking again won't help: the login has to be fixed in Settings.
    pub(crate) fn needs_you(self) -> bool {
        matches!(self, Trouble::Rejected | Trouble::Forbidden)
    }

    /// "Jira rejected the saved token": what it is, in a few words.
    pub(crate) fn said(self) -> &'static str {
        match self {
            Trouble::Rejected => "Jira rejected the saved token",
            Trouble::Forbidden => "Jira refused access (403)",
            Trouble::RateLimited => "Jira rate limited",
            Trouble::Down => "Jira unavailable",
        }
    }
}

pub(crate) struct JiraTrouble {
    pub(crate) trouble: Trouble,
    /// Jira's own words.
    pub(crate) detail: SharedString,
    /// When background checks ask again: the next check, or later if Jira said how long to wait.
    pub(crate) retry_at: Instant,
}

impl Hub {
    /// Notes why Jira failed; the ticket lists keep what they had.
    pub(crate) fn jira_failed(&mut self, err: &anyhow::Error) {
        let now = Instant::now();
        let next = self.next_check.filter(|at| *at > now).unwrap_or(now);
        let wait = err.downcast_ref::<JiraError>().and_then(|e| e.retry_after).map(|wait| wait.min(MAX_WAIT));
        let retry_at = wait.map_or(next, |wait| next.max(now + wait));
        self.jira_trouble = Some(JiraTrouble { trouble: Trouble::of(err), detail: format!("{err:#}").into(), retry_at });
    }

    /// Notes a lookup's refusal that makes Jira rest (a rejected login, a rate limit), so the next
    /// pause in typing doesn't ask again; any other failure is the lookup's own.
    pub(crate) fn jira_refused(&mut self, err: &anyhow::Error) {
        let trouble = Trouble::of(err);
        if trouble.needs_you() || trouble == Trouble::RateLimited {
            self.jira_failed(err);
        }
    }

    /// Jira answered with your tickets: what's on screen is current again.
    pub(crate) fn jira_answered(&mut self) {
        self.jira_trouble = None;
        // Where tickets can go, as far as Jira failed to say: asked again as their chips show.
        self.linked.retry_failed();
        self.tickets_synced = Some(Instant::now());
    }

    /// Background checks leave Jira alone, and so does opening Tickets: a rejected login would only
    /// fail again (and repeated failed logins make Atlassian ask for a captcha), a rate limit until
    /// its wait is over. Refresh still asks.
    pub(crate) fn jira_resting(&self) -> bool {
        self.jira_trouble.as_ref().is_some_and(|t| t.trouble.needs_you() || (t.trouble == Trouble::RateLimited && t.retry_at > Instant::now()))
    }

    /// Jira answered once, so ticket counts mean something (perhaps from an earlier answer).
    pub(crate) fn tickets_known(&self) -> bool {
        self.tickets_synced.is_some()
    }

    /// "Jira unavailable · retrying at 14:32", like the PR providers' note; `None` while Jira answers.
    pub(crate) fn jira_note(&self) -> Option<String> {
        let t = self.jira_trouble.as_ref()?;
        Some(match t.trouble {
            Trouble::RateLimited | Trouble::Down => format!("{} · {}", t.trouble.said(), ui::retry_note(t.retry_at)),
            trouble => trouble.said().to_string(),
        })
    }

    /// "12 min ago": how old the tickets on screen are, while Jira doesn't answer.
    pub(crate) fn tickets_age(&self) -> Option<String> {
        self.jira_trouble.as_ref()?;
        Some(ui::since(self.tickets_synced?.elapsed()))
    }

    /// Opens Settings on Jira, where the login is fixed.
    pub(crate) fn fix_jira_in_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_section = SettingsSection::Jira;
        self.set_view(View::Settings, cx);
    }

    /// Amber notice above a ticket list while Jira fails: why, how old the list is (`stale`: it
    /// shows tickets from an earlier answer), and where to fix it.
    pub(crate) fn render_jira_trouble(&self, id: &'static str, stale: bool, cx: &mut Context<Self>) -> Option<Div> {
        let t = self.jira_trouble.as_ref()?;
        // An error status already names Jira ("Jira returned 503: …"); the network doesn't.
        let outage = t.trouble == Trouble::Down && t.detail.starts_with("Jira");
        let headline = match t.trouble {
            Trouble::Rejected => "Jira doesn't accept the saved token any more (401)".to_string(),
            Trouble::Down if outage => t.detail.to_string(),
            Trouble::Down => format!("Jira didn't answer: {}", t.detail),
            Trouble::Forbidden | Trouble::RateLimited => t.detail.to_string(),
        };
        let shown = self.tickets_age().filter(|_| stale).map(|age| format!("Showing your tickets as of {age}"));
        let then = match (t.trouble, shown) {
            (Trouble::Rejected, Some(shown)) => format!("{shown}. Paste a new API token in Settings."),
            (Trouble::Rejected, None) => "Paste a new API token in Settings to see your tickets.".to_string(),
            (Trouble::Forbidden, shown) => {
                // Background checks don't ask again after a 403 (see `jira_resting`): only this
                // page's refresh does, and the notice shows on Home and Tickets only.
                let fix = "Check the email and API token in Settings, or log in to Jira in a browser once, then refresh this page (⌘R).";
                shown.map_or(fix.to_string(), |shown| format!("{shown}. {fix}"))
            }
            (_, shown) => format!("{}; Ultira is {}.", shown.unwrap_or_else(|| "Your tickets show up once it answers".into()), ui::retry_note(t.retry_at)),
        };
        Some(
            v_flex()
                .mx_5()
                .mb_3()
                .px_3()
                .py_2p5()
                .gap_1()
                .rounded(px(8.))
                .border_1()
                .border_color(tint(AMBER, 0.35))
                .bg(tint(AMBER, 0.10))
                .text_size(px(13.))
                .child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .text_color(c(AMBER))
                        .child(Icon::new(IconName::TriangleAlert).small().mt(px(2.)))
                        .child(div().flex_1().min_w_0().child(headline))
                        // Nothing to fix in Settings about a rate limit or Jira's own outage;
                        // no answer at all may be a wrong site address.
                        .when(t.trouble != Trouble::RateLimited && !outage, |el| {
                            el.child(ui::outline_button(id, None, "Fix in Settings").h(px(26.)).text_size(px(13.)).on_click(cx.listener(|this, _, _, cx| this.fix_jira_in_settings(cx))))
                        }),
                )
                .child(div().pl(px(22.)).text_color(c(TEXT_MUTED)).child(then)),
        )
    }
}

#[cfg(test)]
mod tests {
    use ultira_atlassian::JiraError;

    use super::Trouble;

    #[test]
    fn tells_a_rejected_login_from_an_outage() {
        let status = |code| anyhow::Error::from(JiraError { code, retry_after: None, message: format!("HTTP {code}") });
        assert_eq!(Trouble::of(&status(401)), Trouble::Rejected);
        assert_eq!(Trouble::of(&status(403)), Trouble::Forbidden);
        assert_eq!(Trouble::of(&status(429).context("searching")), Trouble::RateLimited);
        assert_eq!(Trouble::of(&status(502)), Trouble::Down);
        assert_eq!(Trouble::of(&anyhow::anyhow!("io: connection refused")), Trouble::Down);
        assert!(Trouble::Rejected.needs_you() && !Trouble::RateLimited.needs_you());
    }
}
