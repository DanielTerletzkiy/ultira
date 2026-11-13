//! A closer look at an agent, from its own transcript (read-only): how long it has run, the
//! tokens its replies used, and a peek at its last steps.

use std::time::{Duration, SystemTime};

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use ultira_agents::{Agent, State, StepKind};

use crate::agents::{HOME_PLACE, PAGE_PLACE, TICKET_PLACE};
use crate::hub::Hub;
use crate::theme::{self, TEXT, TEXT_FAINT, TEXT_MUTED, c};
use crate::ui::{self, TooltipText};

impl Hub {
    /// Run time over tokens, before an agent's state.
    pub(crate) fn render_agent_stats(&self, place: &'static str, agent: &Agent) -> impl IntoElement {
        let line = |icon: IconName, text: String, hex: u32| h_flex().gap_1().text_color(c(hex)).child(Icon::new(icon).xsmall()).child(text);
        v_flex()
            .id(SharedString::from(format!("{place}-stats-{}", agent.session_id)))
            .flex_shrink_0()
            .w(px(112.))
            .items_end()
            .gap_0p5()
            .text_size(px(13.))
            .tooltip_text(stats_said(agent))
            .when_some(run_time(agent), |el, run| el.child(line(IconName::Clock, duration(run), TEXT_MUTED)))
            .child(line(IconName::Coins, tokens_short(agent), TEXT_FAINT))
    }

    /// The button that unfolds (or folds) a peek at the agent's last steps under its row.
    pub(crate) fn render_peek_button(&self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.peeking(place, agent);
        let target = agent.clone();
        let tip = if open { "Hide recent activity" } else { "Recent activity: its last tool calls and messages" };
        let button = ui::ghost_icon(SharedString::from(format!("{place}-peek-{}", agent.session_id)), IconName::ListClock).when(open, |el| el.bg(c(theme::HOVER)).text_color(c(TEXT)));
        // Space peeks at the row under the Agents page's cursor; other lists have none.
        let button = if place == PAGE_PLACE { button.tooltip_key(tip, "Space") } else { button.tooltip_text(tip) };
        button.on_click(cx.listener(move |this, _, _, cx| {
            // The row's own click must not fire under the button.
            cx.stop_propagation();
            this.toggle_agent_peek(place, &target, cx);
        }))
    }

    fn peeking(&self, place: &str, agent: &Agent) -> bool {
        self.agents_page.peek.as_ref().is_some_and(|(p, id)| *p == place && *id == agent.session_id)
    }

    /// Unfolds the peek under the agent's row on this page only, or folds it.
    pub(crate) fn toggle_agent_peek(&mut self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) {
        self.agents_page.peek = (!self.peeking(place, agent)).then(|| (place, agent.session_id.clone()));
        cx.notify();
    }

    /// The agent's last steps with when they happened, and what its replies used.
    pub(crate) fn render_agent_peek(&self, place: &'static str, agent: &Agent) -> Option<AnyElement> {
        if !self.peeking(place, agent) {
            return None;
        }
        let tool = agent.tool.name();
        let step = |at: Option<SystemTime>, kind: &StepKind, text: &str| {
            let (who, hex) = match kind {
                StepKind::You => ("You".to_string(), TEXT),
                StepKind::Said => (tool.to_string(), TEXT_MUTED),
                StepKind::Tool(name) => (name.clone(), TEXT_MUTED),
            };
            h_flex()
                .gap_3()
                .text_size(px(13.))
                // Wide enough for a date ("02 Nov 2026"), which a step older than a week shows.
                .child(div().w(px(84.)).flex_shrink_0().truncate().text_color(c(TEXT_FAINT)).child(at.map(crate::tickets::ago_time).unwrap_or_default()))
                .child(ui::truncated(who).w(px(92.)).flex_shrink_0().font_medium().text_color(c(TEXT_FAINT)))
                .child(ui::truncated(text.to_string()).flex_1().text_color(c(hex)))
        };
        Some(
            v_flex()
                .flex_shrink_0()
                // Under the text, like the unfolded changes.
                .pl(px(88.))
                .pr_5()
                .pb_3()
                .gap_1()
                .child(ui::faint("Recent activity, newest last"))
                .map(|el| {
                    if agent.steps.is_empty() {
                        el.child(ui::faint("Its transcript shows nothing yet."))
                    } else {
                        el.children(agent.steps.iter().map(|s| step(s.at, &s.kind, &s.text)))
                    }
                })
                .child(div().pt_1().child(ui::faint([started(agent), Some(tokens_said(agent))].into_iter().flatten().collect::<Vec<_>>().join(" · "))))
                .into_any_element(),
        )
    }

    /// Whether the Agents page shows a peek, for Esc to fold: one unfolded on another page, or
    /// under a row the filters hide, isn't there to see.
    pub(crate) fn agents_page_peek(&self) -> bool {
        self.agents_page.peek.as_ref().is_some_and(|(place, id)| *place == PAGE_PLACE && self.listed_agents().iter().any(|a| a.session_id == *id))
    }

    /// Space on the Agents page: the peek of the row under the cursor.
    pub(crate) fn peek_at_cursor(&mut self, cx: &mut Context<Self>) {
        let id = self.agents_page.cursor.clone();
        if let Some(agent) = self.listed_agents().into_iter().find(|a| Some(&a.session_id) == id.as_ref()).cloned() {
            self.toggle_agent_peek(PAGE_PLACE, &agent, cx);
        }
    }
}

/// Whether an agent list has room for the stats and the peek button next to the state: Home's
/// card and a ticket's side column don't, the agent's own title and place would be cut away; nor
/// does a narrow page (a high zoom, a small window).
pub(crate) fn roomy(place: &str) -> bool {
    !matches!(place, HOME_PLACE | TICKET_PLACE) && !crate::theme::narrow()
}

/// How long the session has run: since it started, until now or, once it ended, its last sign
/// of life.
pub(crate) fn run_time(agent: &Agent) -> Option<Duration> {
    let until = if ended(agent) { agent.last_activity? } else { SystemTime::now() };
    until.duration_since(agent.started?).ok()
}

/// Whether the session's process is gone: one whose worktree was removed under it still runs.
fn ended(agent: &Agent) -> bool {
    agent.state == State::Done && !agent.pid.is_some_and(ultira_agents::alive)
}

/// "Started 35 min ago" / "Ran for 1 h 10 min", for tooltips.
fn started(agent: &Agent) -> Option<String> {
    let run = duration(run_time(agent)?);
    Some(if ended(agent) { format!("Ran for {run}") } else { format!("Started {run} ago") })
}

/// The stats in full: when it started, what its replies used, and where that comes from.
fn stats_said(agent: &Agent) -> String {
    let mut lines: Vec<String> = started(agent).into_iter().collect();
    lines.push(tokens_said(agent));
    if agent.usage.is_some() {
        lines.push("Counted from its transcript: the main conversation, not its subagents".into());
    }
    lines.join("\n")
}

/// "1.2M tokens", "counting tokens…" while a long transcript is still being read, or "tokens
/// unknown".
pub(crate) fn tokens_short(agent: &Agent) -> String {
    match (agent.usage, agent.counting) {
        (Some(u), _) => format!("{} tokens", tokens(u.total())),
        (None, true) => "counting tokens…".to_string(),
        (None, false) => "tokens unknown".to_string(),
    }
}

/// What its replies used: the total and its parts, or that the transcript doesn't say (yet).
fn tokens_said(agent: &Agent) -> String {
    match agent.usage.as_ref() {
        _ if agent.counting => "Counting tokens: its transcript is long, so it's read a piece at a time".to_string(),
        Some(u) => format!(
            "{} tokens: {} cache reads, {} cache writes, {} input, {} output · context now {}",
            tokens(u.total()),
            tokens(u.cache_read),
            tokens(u.cache_write),
            tokens(u.input),
            tokens(u.output),
            tokens(u.context),
        ),
        None => "Tokens unknown: its transcript records no usage".to_string(),
    }
}

/// "45 s", "12 min", "2 h 5 min", "3 d 4 h".
pub(crate) fn duration(d: Duration) -> String {
    let (m, h) = (d.as_secs() / 60, d.as_secs() / 3600);
    match d.as_secs() {
        s @ 0..60 => format!("{s} s"),
        60..3600 => format!("{m} min"),
        3600..86_400 if m % 60 == 0 => format!("{h} h"),
        3600..86_400 => format!("{h} h {} min", m % 60),
        _ if h % 24 == 0 => format!("{} d", h / 24),
        _ => format!("{} d {} h", h / 24, h % 24),
    }
}

/// "980", "1.2k", "456k", "1.2M".
pub(crate) fn tokens(n: u64) -> String {
    let short = |v: f64, unit: &str| {
        let tenths = (v * 10.).floor() / 10.;
        if v < 10. && tenths.fract() > 0. { format!("{tenths:.1}{unit}") } else { format!("{}{unit}", v.floor()) }
    };
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => short(n as f64 / 1e3, "k"),
        _ => short(n as f64 / 1e6, "M"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{duration, tokens};

    #[test]
    fn durations_and_token_counts_read_short() {
        let d = |secs| duration(Duration::from_secs(secs));
        assert_eq!([d(45), d(720), d(7200), d(7500), d(2 * 86_400), d(26 * 3600)], ["45 s", "12 min", "2 h", "2 h 5 min", "2 d", "1 d 2 h"]);
        assert_eq!([tokens(980), tokens(1000), tokens(12_345), tokens(456_789), tokens(1_250_000), tokens(25_600_000)], ["980", "1k", "12k", "456k", "1.2M", "25M"]);
    }
}
