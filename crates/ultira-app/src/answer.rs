//! Answering agents from Ultira, where they wait: allowing or denying a permission prompt that
//! Claude Code also put to Ultira through its hook (see `hook_setup`), replying to the question a
//! turn ended with or nudging a stalled agent by typing into its terminal tab, pressing Esc there
//! to interrupt it, or ending the session. [`Hub::answer_agent`] is the one way in, for the
//! buttons on an agent's row and for notification actions alike. Where Ultira can't answer (the
//! Claude app, a terminal that takes no typing, a prompt that never reached it) the row says so
//! and offers the way there instead, and so does its notification.

use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use crate::theme::px;
use serde_json::Value;
use ultira_agents::{Agent, Keys, Seat, State, Surface, Terminal};
use ultira_mcp::hook::Verdict;

use crate::confirm::Confirm;
use crate::hook_setup::HookSetup;
use crate::hub::{Hub, View};
use crate::mcp::Reply;
use crate::notify::{Link, action};
use crate::settings::SettingsSection;
use crate::theme::{AMBER, BORDER, RED, SURFACE, TEXT, TEXT_MUTED, c};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};

/// A request this young may not show in the session's files yet.
const SETTLING: Duration = Duration::from_secs(10);
/// What the agent reads when you deny without a note.
const DENIED: &str = "The user denied this request in Ultira.";
/// The nudge's first words, yours to change before it goes.
const NUDGE_WORKING: &str = "Are you stuck? Say what you're waiting for.";
const NUDGE_IDLE: &str = "You left uncommitted changes here: commit them, or tell me what's left to do.";
/// The actions on an agent's notification (see [`Hub::agent_note`]).
const ALLOW: &str = "allow";
const DENY: &str = "deny";
const REPLY: &str = "reply";
const OPEN: &str = "open";

/// An answer to an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Allows permission request `id` (see [`Hub::current_ask`]).
    Allow(u64),
    /// Denies it; the note tells the agent why or what to do instead.
    Deny(u64, Option<String>),
    /// Types one line into its tab, then Return.
    Reply(String),
    /// Presses Esc in its tab: it stops the step it's on.
    Interrupt,
    /// Ends the session.
    Stop,
}

/// A permission prompt Claude Code also put to Ultira; its hook waits on `reply`.
pub(crate) struct Ask {
    pub(crate) id: u64,
    pub(crate) session_id: String,
    pub(crate) tool: String,
    pub(crate) input: Value,
    /// `ultira_agents::call_key` of the call, to find it in the transcript.
    key: u64,
    at: Instant,
    reply: Reply,
}

impl Ask {
    fn link(&self) -> Link {
        Link::Ask { session: self.session_id.clone(), ask: self.id }
    }

    /// What it asks to do ("run npm test"), in plain text: toasts and notifications show `code`
    /// marks as they are.
    pub(crate) fn step(&self) -> String {
        let step = ultira_agents::describe_call(&self.tool, &self.input);
        ui::inline_code(step.strip_prefix("to ").unwrap_or(&step)).0
    }
}

/// What the text box under a row is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Reply,
    Nudge,
    /// The note that goes with denying request `id`.
    DenyNote(u64),
}

struct Composer {
    session_id: String,
    purpose: Purpose,
    input: Entity<InputState>,
    /// The tab the text goes to, once found (not for a note, which goes with the denial).
    seat: Option<Result<Seat, String>>,
    /// Being typed into the tab: a second Enter mustn't type it twice.
    sending: bool,
    _changes: Subscription,
}

#[derive(Default)]
pub(crate) struct Answering {
    asks: Vec<Ask>,
    /// Counts up from the clock (ms): a notification an earlier run left in Notification Center
    /// names its own request, never one of this run's.
    last_id: u64,
    composer: Option<Composer>,
    /// Whether Claude Code's settings have Ultira's hook; `None` until read.
    pub(crate) hook: Option<HookSetup>,
    /// Gives the page focus back once the text box is gone (sent, cancelled, its request
    /// answered elsewhere): its field had it, and with nothing focused no shortcut works.
    refocus: Option<Subscription>,
    /// The session whose reply box a notification's Reply… asked for, opened at the next render:
    /// focusing its field needs the window.
    reply_asked: Option<String>,
    /// Requests answered from Ultira: a second answer from a stale notification says where the
    /// first one came from.
    answered_here: HashSet<u64>,
}

impl Answering {
    pub(crate) fn composing(&self) -> bool {
        self.composer.is_some()
    }
}

impl Hub {
    /// Answers the agent in session `session_id`.
    pub(crate) fn answer_agent(&mut self, session_id: &str, answer: Answer, cx: &mut Context<Self>) {
        let Some(agent) = self.agents.iter().find(|a| a.session_id == session_id && a.state != State::Done).cloned() else {
            self.toast(ToastKind::Failed, "That session has ended", None);
            return;
        };
        match answer {
            Answer::Allow(id) => self.decide(&agent, id, Verdict::Allow, cx),
            Answer::Deny(id, note) => self.decide(&agent, id, Verdict::Deny(note.unwrap_or_else(|| DENIED.into())), cx),
            Answer::Reply(text) => self.type_into(agent, Keys::Reply(text), cx),
            Answer::Interrupt => self.type_into(agent, Keys::Interrupt, cx),
            Answer::Stop => self.stop_session(agent, cx),
        }
        cx.notify();
    }

    /// The permission request a session's row shows: the newest whose call the transcript still
    /// shows open, else the newest. A session shows one prompt at a time, the latest; one
    /// answered in the session a moment ago may not be let go yet.
    pub(crate) fn current_ask(&self, session_id: &str) -> Option<&Ask> {
        let open = self.agents.iter().find(|a| a.session_id == session_id).map_or(&[][..], |a| a.open_calls.as_slice());
        let mut asks = self.answering.asks.iter().filter(|a| a.session_id == session_id);
        asks.clone().rfind(|a| open.contains(&a.key)).or_else(|| asks.next_back())
    }

    /// A permission prompt put to Ultira by Claude Code's hook: on the agent's row until answered
    /// here, answered in the session, or gone with it.
    pub(crate) fn permission_request(&mut self, args: &Value, reply: Reply, cx: &mut Context<Self>) {
        let (Some(session_id), Some(tool)) = (args["session_id"].as_str(), args["tool_name"].as_str()) else {
            let _ = reply.send(Err("Not a permission request".into()));
            return;
        };
        let input = args["tool_input"].clone();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        self.answering.last_id = (self.answering.last_id + 1).max(now);
        let key = ultira_agents::call_key(tool, &input);
        // The same call asked again was answered in the session: the transcript can't tell the
        // two apart, so the earlier one would pass for open.
        let (asked_again, asks): (Vec<Ask>, Vec<Ask>) = std::mem::take(&mut self.answering.asks).into_iter().partition(|a| a.session_id == session_id && a.key == key);
        self.answering.asks = asks;
        self.let_go(asked_again, cx);
        // Allow once and Deny come up in the palette above what the highlight is on.
        let highlighted = self.palette_highlight(cx);
        self.answering.asks.push(Ask { id: self.answering.last_id, session_id: session_id.into(), tool: tool.into(), input, key, at: Instant::now(), reply });
        self.keep_palette_highlight(highlighted, cx);
        // Its session shows the prompt already and notified without it: now it can be answered
        // from the notification.
        let shown = self.agents.iter().find(|a| a.session_id == session_id && a.state == State::NeedsInput).filter(|a| self.notifies_about(a));
        if let (Some(agent), Some(ask)) = (shown, self.answering.asks.last()) {
            notify_agent(cx, ask_note(agent, ask, self.agent_place(agent)));
        }
        // A session Ultira doesn't list may be new, or no interactive one at all (`claude -p`
        // waits for its hooks): that one gets its answer, none, right away.
        if !self.agents.iter().any(|a| a.session_id == session_id) {
            let (sources, id) = (self.agent_sources.clone(), session_id.to_string());
            self.background(cx, move || sources.fresh(&id).is_none().then_some(id), |this, unknown, _| {
                if let Some(id) = unknown {
                    this.answering.asks.retain(|a| a.session_id != id);
                }
            });
        }
        // Its session file says "waiting" by now, or will in a moment; once it surely does, a
        // prompt answered in the session meanwhile lets its hook go.
        self.refresh_agents(cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLING).await;
            this.update(cx, |this, cx| this.refresh_agents(cx)).ok();
        })
        .detach();
    }

    /// Lets go of requests answered in the session or gone with it: their hook ends without an
    /// answer, the prompt has had one.
    pub(crate) fn release_answered_asks(&mut self, cx: &mut App) {
        let agents = &self.agents;
        let (open, released): (Vec<Ask>, Vec<Ask>) = std::mem::take(&mut self.answering.asks).into_iter().partition(|ask| still_open(ask, agents.iter().find(|a| a.session_id == ask.session_id)));
        self.answering.asks = open;
        self.let_go(released, cx);
    }

    /// Drops requests no longer held: their hooks end without an answer.
    fn let_go(&mut self, released: Vec<Ask>, cx: &mut App) {
        for ask in released {
            crate::sandbox::dismiss_notification(cx, &ask.link().tag());
        }
        let closed = |id: &u64| !self.answering.asks.iter().any(|a| a.id == *id);
        if self.answering.composer.as_ref().is_some_and(|c| matches!(c.purpose, Purpose::DenyNote(id) if closed(&id))) {
            self.answering.composer = None;
        }
    }

    fn decide(&mut self, agent: &Agent, id: u64, verdict: Verdict, cx: &mut App) {
        let Some(at) = self.answering.asks.iter().position(|a| a.id == id && a.session_id == agent.session_id) else {
            let place = if self.answering.answered_here.contains(&id) { "here in Ultira: nothing more was sent" } else { "in its session" };
            self.toast(ToastKind::Info, format!("That prompt was answered already, {place}"), None);
            return;
        };
        let ask = self.answering.asks.remove(at);
        self.answering.answered_here.insert(id);
        crate::sandbox::dismiss_notification(cx, &ask.link().tag());
        if self.answering.composer.as_ref().is_some_and(|c| c.purpose == Purpose::DenyNote(id)) {
            self.answering.composer = None;
        }
        let step = ask.step();
        let text = match &verdict {
            Verdict::Allow => format!("Allowed: “{}” may {step}", agent.title()),
            Verdict::Deny(_) => format!("Denied: “{}” won't {step}", agent.title()),
        };
        match ask.reply.send(Ok(verdict.encode())) {
            Ok(()) => self.toast(ToastKind::Done, text, None),
            Err(_) => self.toast(ToastKind::Failed, "That prompt stopped waiting for Ultira: answer it in the session", None),
        }
    }

    /// Types into the agent's tab, once a fresh look says it shows what its row showed: Return
    /// in a prompt that came up meanwhile would pick the prompt's first option, Esc would deny it.
    fn type_into(&mut self, agent: Agent, keys: Keys, cx: &mut Context<Self>) {
        let sources = self.agent_sources.clone();
        let terminal = Terminal::from_id(&self.config.agents.terminal);
        let (id, title, sent) = (agent.session_id.clone(), agent.title(), keys.clone());
        self.background(
            cx,
            move || {
                let now = sources.fresh(&agent.session_id).ok_or("the session has ended")?;
                match (&keys, now.state) {
                    (_, State::NeedsInput) => return Err("it shows a prompt now, answer that first".to_string()),
                    (Keys::Interrupt, state) if state != State::Working => return Err("it isn't working on anything to interrupt".into()),
                    _ => {}
                }
                let seat = crate::sandbox::agent_seat(&now, terminal)?;
                crate::sandbox::type_into_agent(&now, &seat, &keys)?;
                Ok(seat)
            },
            move |this, result: Result<Seat, String>, cx| {
                match result {
                    Ok(seat) => {
                        let text = match sent {
                            Keys::Reply(text) => format!("Sent “{text}” to “{title}” in {}", seat.label()),
                            Keys::Interrupt => format!("Pressed Esc for “{title}” in {}: it stops and waits for you", seat.label()),
                        };
                        this.toast(ToastKind::Done, text, None);
                        if this.answering.composer.as_ref().is_some_and(|c| c.session_id == id) {
                            this.answering.composer = None;
                        }
                    }
                    Err(err) => {
                        this.toast(ToastKind::Failed, format!("Nothing sent: {err}"), None);
                        if let Some(composer) = this.answering.composer.as_mut().filter(|c| c.session_id == id) {
                            composer.sending = false;
                        }
                    }
                }
                this.refresh_agents(cx);
            },
        );
    }

    fn stop_session(&mut self, agent: Agent, cx: &mut Context<Self>) {
        let (sources, title, id) = (self.agent_sources.clone(), agent.title(), agent.session_id.clone());
        self.background(cx, move || crate::sandbox::stop_agent(&sources, &agent), move |this, result, cx| {
            match result {
                Ok(()) => {
                    this.note_ending(&id, &Ok(()));
                    this.toast(ToastKind::Done, format!("Stopped “{title}”: Resume picks the conversation up again"), None);
                }
                Err(err) => this.toast(ToastKind::Failed, format!("Couldn't stop “{title}”: {err}"), None),
            }
            this.refresh_agents(cx);
        });
    }

    /// An agent's notification, with what can be done from it: Allow once and Deny on a permission
    /// request Ultira holds, Reply… when it's your turn, or Open where Ultira can't type into the
    /// session.
    pub(crate) fn agent_note(&self, agent: &Agent, title: String) -> SystemNotification {
        let place = self.agent_place(agent);
        if let Some(ask) = self.current_ask(&agent.session_id).filter(|_| agent.state == State::NeedsInput) {
            return ask_note(agent, ask, place);
        }
        // Plain text: a notification shows `code` marks as they are.
        let said = agent.ask().map(|ask| ui::inline_code(&ask).0).or_else(|| agent.stalled_why(SystemTime::now()));
        let actions = match agent.state {
            State::YourTurn if agent.surface == Surface::Cli => vec![action(REPLY, "Reply…")],
            State::YourTurn => vec![action(OPEN, "Open")],
            _ => Vec::new(),
        };
        let body = [Some(agent.title()), said, Some(place)].into_iter().flatten().collect::<Vec<_>>().join("\n");
        SystemNotification { tag: Link::Agent(agent.session_id.clone()).tag().into(), title: title.into(), body: body.into(), actions }
    }

    /// An action on an agent's notification. Allow once and Deny answer the request it showed,
    /// that one only, as its row's buttons do; Reply… opens the reply box on its row in Ultira.
    /// What can't be done from the notification any more shows in Ultira, with why.
    pub(crate) fn answer_from_notification(&mut self, link: Link, action: &str, cx: &mut Context<Self>) {
        match (link, action) {
            (Link::Ask { session, ask }, ALLOW | DENY) => {
                let held = self.answering.asks.iter().any(|a| a.id == ask && a.session_id == session) && self.agents.iter().any(|a| a.session_id == session && a.state != State::Done);
                let answer = if action == ALLOW { Answer::Allow(ask) } else { Answer::Deny(ask, None) };
                self.answer_agent(&session, answer, cx);
                if !held {
                    cx.activate(true);
                    self.follow(Link::Ask { session, ask }, cx);
                }
            }
            (Link::Agent(id), REPLY) => {
                cx.activate(true);
                match self.agents.iter().find(|a| a.session_id == id && a.state != State::Done).cloned() {
                    Some(agent) => {
                        self.show_agent(&agent, cx);
                        // A prompt came up since: its row shows it, a reply box would hide it.
                        if agent.state != State::NeedsInput {
                            self.answering.reply_asked = Some(id);
                        }
                    }
                    None => self.toast(ToastKind::Failed, "That session has ended", None),
                }
            }
            (link, _) => {
                cx.activate(true);
                self.follow(link, cx);
            }
        }
        cx.notify();
    }

    /// Opens the reply box a notification asked for (see [`Answering::reply_asked`]); after the
    /// page took focus, so the box keeps it, and once no overlay has the keyboard.
    pub(crate) fn open_asked_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay_open() {
            return;
        }
        let Some(id) = self.answering.reply_asked.take() else { return };
        if let Some(agent) = self.agents.iter().find(|a| a.session_id == id).cloned() {
            self.open_answer_box(&agent, Purpose::Reply, window, cx);
        }
    }

    /// Asks before ending a session: which one, where, and how to come back.
    pub(crate) fn confirm_stop(&mut self, agent: &Agent, cx: &mut Context<Self>) {
        let id = agent.session_id.clone();
        let left = crate::agents::outcome(agent).filter(|(_, hex)| *hex == AMBER).map(|(text, _)| text);
        let mut confirm = Confirm::new(format!("stop {id}"), IconName::CircleStop, RED, format!("Stop “{}”?", agent.title()), "Ends the Claude Code session, as closing its terminal tab would.", "Stop session")
            .fact("Where", self.agent_place(agent))
            .fact("Process", agent.pid.map_or("unknown".to_string(), |pid| format!("pid {pid}")))
            .note("Its conversation is kept: Resume in a new terminal (on its row once it ended) picks it up where it was.");
        if let Some(left) = left {
            confirm = confirm.warning(format!("It leaves {left} in its checkout: they stay there."));
        }
        self.ask(confirm.run(move |this, cx| this.answer_agent(&id, Answer::Stop, cx)), cx);
    }

    pub(crate) fn open_answer_box(&mut self, agent: &Agent, purpose: Purpose, window: &mut Window, cx: &mut Context<Self>) {
        let (placeholder, text) = match purpose {
            Purpose::Reply => ("Your reply", ""),
            Purpose::Nudge if agent.status == "idle" => ("What it should do", NUDGE_IDLE),
            Purpose::Nudge => ("What it should do", NUDGE_WORKING),
            Purpose::DenyNote(_) => ("What it should do instead (optional)", ""),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(text));
        let changes = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => this.send_answer_box(cx),
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        if self.answering.refocus.is_none() {
            self.answering.refocus = Some(cx.on_focus_lost(window, |this, window, cx| window.focus(&this.focus, cx)));
        }
        let session_id = agent.session_id.clone();
        if !matches!(purpose, Purpose::DenyNote(_)) {
            let (target, terminal, id) = (agent.clone(), Terminal::from_id(&self.config.agents.terminal), session_id.clone());
            self.background(cx, move || crate::sandbox::agent_seat(&target, terminal), move |this, seat, _| {
                if let Some(composer) = this.answering.composer.as_mut().filter(|c| c.session_id == id) {
                    composer.seat = Some(seat);
                }
            });
        }
        self.answering.composer = Some(Composer { session_id, purpose, input, seat: None, sending: false, _changes: changes });
        cx.notify();
    }

    pub(crate) fn close_answer_box(&mut self, cx: &mut Context<Self>) {
        self.answering.composer = None;
        cx.notify();
    }

    /// Enter or Send in the text box: the note with a denial, else the line into the tab, or
    /// onto the clipboard where the tab takes no typing.
    fn send_answer_box(&mut self, cx: &mut Context<Self>) {
        let Some(composer) = self.answering.composer.as_mut().filter(|c| !c.sending) else { return };
        let text = one_line(&composer.input.read(cx).value());
        let id = composer.session_id.clone();
        match (composer.purpose, &composer.seat) {
            (Purpose::DenyNote(ask), _) => self.answer_agent(&id, Answer::Deny(ask, (!text.is_empty()).then_some(text)), cx),
            _ if text.is_empty() => {}
            (_, Some(Ok(seat))) if !ultira_agents::can_type(seat.terminal) => self.hand_over(&id, text, cx),
            (_, Some(Err(_))) => self.hand_over(&id, text, cx),
            _ => {
                composer.sending = true;
                self.answer_agent(&id, Answer::Reply(text), cx);
            }
        }
    }

    /// Where Ultira can't type: the text on the clipboard and the session's tab in front.
    fn hand_over(&mut self, session_id: &str, text: String, cx: &mut Context<Self>) {
        let Some(agent) = self.agents.iter().find(|a| a.session_id == session_id).cloned() else { return };
        crate::sandbox::copy(cx, text);
        self.answering.composer = None;
        self.toast(ToastKind::Info, "Copied: paste it in the session's tab (⌘V) and press Return", None);
        self.open_agent(&agent, cx);
    }

    /// Under an agent's row while it waits for you or stalled: how to answer it from here, or why
    /// that's not possible and where to go instead.
    pub(crate) fn render_answer(&self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) -> Option<AnyElement> {
        let body = match self.answering.composer.as_ref().filter(|c| c.session_id == agent.session_id) {
            Some(composer) => self.render_answer_box(place, agent, composer, cx),
            None => match agent.state {
                State::NeedsInput => match self.current_ask(&agent.session_id) {
                    Some(ask) => self.render_ask(place, agent, ask, cx),
                    None => self.render_no_ask(place, agent, cx),
                },
                State::YourTurn => self.render_your_turn(place, agent, cx),
                State::Stalled => self.render_stalled(place, agent, cx),
                _ => return None,
            },
        };
        Some(v_flex().flex_shrink_0().pl(px(72.)).pr_5().pb_3().gap_2().child(body).into_any_element())
    }

    /// A permission request from the hook, exactly as Claude Code asked it.
    fn render_ask(&self, place: &'static str, agent: &Agent, ask: &Ask, cx: &mut Context<Self>) -> AnyElement {
        let (label, detail) = request_lines(&ask.tool, &ask.input);
        let waiting = self.answering.asks.iter().filter(|a| a.session_id == agent.session_id).count();
        let (session, id) = (agent.session_id.clone(), ask.id);
        let deny_target = agent.clone();
        v_flex()
            .gap_2()
            .child(
                v_flex()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .rounded(px(8.))
                    .bg(c(SURFACE))
                    .border_1()
                    .border_color(c(BORDER))
                    .child(
                        h_flex()
                            .gap_2()
                            .text_size(px(13.))
                            .child(div().flex_1().min_w_0().text_color(c(TEXT_MUTED)).truncate().child(label))
                            .when(waiting > 1, |el| el.child(ui::faint(format!("1 of {waiting} waiting")))),
                    )
                    .child(div().font_family("JetBrains Mono").text_size(px(12.)).text_color(c(TEXT)).child(detail)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        small(ui::accent_button(button_id(place, "allow", agent), Some(IconName::Check), "Allow once"))
                            .tooltip_text("Lets it go ahead this once, as Yes in its prompt would")
                            .on_click(cx.listener({
                                let session = session.clone();
                                move |this, _, _, cx| this.answer_agent(&session, Answer::Allow(id), cx)
                            })),
                    )
                    .child(
                        small(ui::outline_button(button_id(place, "deny", agent), Some(IconName::X), "Deny"))
                            .tooltip_text("Says no; Claude hears it was denied and carries on")
                            .on_click(cx.listener({
                                let session = session.clone();
                                move |this, _, _, cx| this.answer_agent(&session, Answer::Deny(id, None), cx)
                            })),
                    )
                    .child(
                        small(ui::outline_button(button_id(place, "deny-note", agent), Some(IconName::MessageSquareReply), "Deny and say why…"))
                            .tooltip_text("Says no with a note: what to do instead")
                            .on_click(cx.listener(move |this, _, window, cx| this.open_answer_box(&deny_target, Purpose::DenyNote(id), window, cx))),
                    )
                    .child(hint("It's up in the session too: the first answer counts")),
            )
            .into_any_element()
    }

    /// Waiting on something that didn't reach Ultira: why, and where to answer it.
    fn render_no_ask(&self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) -> AnyElement {
        if agent.surface != Surface::Cli {
            return self.render_in_app(place, agent, "Answer it in the Claude app: its prompts don't reach Ultira.", cx);
        }
        let permission = agent.waiting_for.as_deref().is_none_or(|w| w == "permission prompt");
        let hook_on = matches!(self.answering.hook, Some(HookSetup::On | HookSetup::Elsewhere(_)));
        let why = match (permission, hook_on) {
            (false, _) => "It shows a question or a dialog in its terminal: answer it there.",
            (true, false) => "To allow or deny prompts like this one here, turn on Answer agents from Ultira.",
            (true, true) => "This prompt didn't reach Ultira (the session started before answering was on, or a subagent asks): answer it in its terminal.",
        };
        let target = agent.clone();
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(small(ui::outline_button(button_id(place, "front", agent), Some(IconName::AppWindow), "Bring to front")).on_click(cx.listener(move |this, _, _, cx| this.open_agent(&target, cx))))
            .when(permission && !hook_on, |el| {
                el.child(small(ui::outline_button(button_id(place, "turn-on", agent), Some(IconName::Settings), "Turn on…")).on_click(cx.listener(|this, _, _, cx| {
                    this.settings_section = SettingsSection::Agents;
                    this.set_view(View::Settings, cx);
                })))
            })
            .child(hint(why))
            .into_any_element()
    }

    fn render_your_turn(&self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) -> AnyElement {
        if agent.surface != Surface::Cli {
            return self.render_in_app(place, agent, "Reply in the Claude app: Ultira can't type into it.", cx);
        }
        let target = agent.clone();
        h_flex()
            .gap_2()
            .child(
                small(ui::accent_button(button_id(place, "reply", agent), Some(IconName::Reply), "Reply…"))
                    .tooltip_text("Type your answer here: Ultira types it into its terminal tab")
                    .on_click(cx.listener(move |this, _, window, cx| this.open_answer_box(&target, Purpose::Reply, window, cx))),
            )
            .child(hint("or answer in its terminal"))
            .into_any_element()
    }

    /// Why it stalled is on the row; here what to do about it.
    fn render_stalled(&self, place: &'static str, agent: &Agent, cx: &mut Context<Self>) -> AnyElement {
        if agent.surface != Surface::Cli {
            return self.render_in_app(place, agent, "Look at it in the Claude app: Ultira can't interrupt sessions there.", cx);
        }
        let idle = agent.status == "idle";
        let threshold = if idle {
            "Stalled: idle for over a day on uncommitted changes in its own worktree".to_string()
        } else {
            format!("Stalled: no output for over {} min (Settings › AI agents)", self.config.agents.stalled_minutes)
        };
        let (front, nudge, interrupt, stop) = (agent.clone(), agent.clone(), agent.session_id.clone(), agent.clone());
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                small(ui::outline_button(button_id(place, "front", agent), Some(IconName::AppWindow), "Bring to front"))
                    .tooltip_text("Look at it in its terminal tab")
                    .on_click(cx.listener(move |this, _, _, cx| this.open_agent(&front, cx))),
            )
            .when(!idle, |el| {
                el.child(
                    small(ui::outline_button(button_id(place, "interrupt", agent), Some(IconName::CirclePause), "Interrupt"))
                        .tooltip_text("Presses Esc in its tab: Claude stops the step it's stuck on and waits for you")
                        .on_click(cx.listener(move |this, _, _, cx| this.answer_agent(&interrupt, Answer::Interrupt, cx))),
                )
            })
            .child(
                small(ui::outline_button(button_id(place, "nudge", agent), Some(IconName::MessageSquareReply), "Nudge…"))
                    .tooltip_text(if idle { "Write to it: Ultira types it into its terminal tab" } else { "Write to it: Claude reads it once the current step ends" })
                    .on_click(cx.listener(move |this, _, window, cx| this.open_answer_box(&nudge, Purpose::Nudge, window, cx))),
            )
            .child(
                small(ui::outline_button(button_id(place, "stop", agent), Some(IconName::CircleStop), "Stop…"))
                    .tooltip_text("Ends the session (asks first); Resume picks it up again")
                    .on_click(cx.listener(move |this, _, _, cx| this.confirm_stop(&stop, cx))),
            )
            .child(div().id(button_id(place, "threshold", agent)).child(ui::faint("Why stalled?")).tooltip_text(threshold))
            .into_any_element()
    }

    /// A Claude app session: Ultira can't answer for it, the app can.
    fn render_in_app(&self, place: &'static str, agent: &Agent, why: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let target = agent.clone();
        h_flex()
            .gap_2()
            .when(agent.open_url().is_some(), |el| {
                el.child(small(ui::outline_button(button_id(place, "app", agent), Some(IconName::ExternalLink), "Open in Claude")).on_click(cx.listener(move |this, _, _, cx| this.open_agent(&target, cx))))
            })
            .child(hint(why))
            .into_any_element()
    }

    /// The text box, with exactly what Send does with it.
    fn render_answer_box(&self, place: &'static str, agent: &Agent, composer: &Composer, cx: &mut Context<Self>) -> AnyElement {
        let text = one_line(&composer.input.read(cx).value());
        let quoted = if text.is_empty() { "what you write".to_string() } else { format!("“{text}”") };
        let typed = matches!(&composer.seat, Some(Ok(seat)) if ultira_agents::can_type(seat.terminal));
        let (button, preview) = match (composer.purpose, &composer.seat) {
            (Purpose::DenyNote(_), _) if text.is_empty() => ("Deny", format!("Denies the request; Claude reads “{DENIED}” and carries on.")),
            (Purpose::DenyNote(_), _) => ("Deny", format!("Denies the request; Claude reads {quoted} and carries on.")),
            (_, None) => ("Send", "Finding its terminal tab…".to_string()),
            (_, Some(Ok(seat))) if typed => {
                let busy = agent.state == State::Working || (agent.state == State::Stalled && agent.status != "idle");
                let queued = if busy { " It's working: Claude reads it once the current step ends." } else { "" };
                ("Send", format!("Types {quoted} into {} after anything typed there already, then Return.{queued}", seat.label()))
            }
            (_, Some(Ok(seat))) => ("Copy & show", format!("{} takes no typing from other apps: Ultira copies {quoted} and brings its tab to the front, to paste there.", seat.label())),
            (_, Some(Err(err))) => ("Copy & show", format!("{err}: Ultira copies {quoted} and tries to bring it to the front.")),
        };
        let ready = !composer.sending && (!text.is_empty() || matches!(composer.purpose, Purpose::DenyNote(_)));
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&composer.input).small()))
                    .child(
                        small(ui::accent_button(button_id(place, "send", agent), Some(IconName::SendHorizontal), button))
                            .when(!ready, |el| el.opacity(0.5).cursor_default())
                            .tooltip_key(preview.clone(), "⏎")
                            .on_click(cx.listener(|this, _, _, cx| this.send_answer_box(cx))),
                    )
                    .child(small(ui::outline_button(button_id(place, "cancel", agent), None, "Cancel")).on_click(cx.listener(|this, _, _, cx| this.close_answer_box(cx)))),
            )
            .child(ui::faint(preview))
            .into_any_element()
    }
}

/// A notification's title for a permission request.
pub(crate) fn permission_title(agent: &Agent) -> String {
    format!("{} asks for your permission", agent.tool.name())
}

/// Shows an agent's notification. A permission request's takes back what its session showed
/// before ("waiting for your reply" with Reply…): the session waits on the request now.
pub(crate) fn notify_agent(cx: &mut App, note: SystemNotification) {
    if let Some(Link::Ask { session, .. }) = Link::parse(&note.tag) {
        crate::sandbox::dismiss_notification(cx, &Link::Agent(session).tag());
    }
    crate::sandbox::notify(cx, note);
}

/// A permission request's notification: exactly what it would run, change or open, as its row
/// shows it, since Allow once lets that go ahead.
fn ask_note(agent: &Agent, ask: &Ask, place: String) -> SystemNotification {
    let (about, detail) = request_lines(&ask.tool, &ask.input);
    SystemNotification {
        tag: ask.link().tag().into(),
        title: permission_title(agent).into(),
        body: [agent.title(), about, detail, place].join("\n").into(),
        actions: vec![action(ALLOW, "Allow once"), action(DENY, "Deny")],
    }
}

/// Whether the prompt behind `ask` is still up: its session waits on a permission and the call is
/// still without a result (when the transcript shows calls at all). A fresh request may not show
/// in the session's files yet; one older than the hook's wait has no hook left to answer.
fn still_open(ask: &Ask, agent: Option<&Agent>) -> bool {
    let age = ask.at.elapsed();
    if age < SETTLING {
        return true;
    }
    age < ultira_mcp::hook::WAIT && agent.is_some_and(|a| a.state == State::NeedsInput && (a.open_calls.is_empty() || a.open_calls.contains(&ask.key)))
}

/// What a request asks, in two lines: the tool with its own description, and exactly what it
/// would run, change or open.
fn request_lines(tool: &str, input: &Value) -> (String, String) {
    let about = input["description"].as_str().map(|d| format!("{tool} · {d}")).unwrap_or_else(|| tool.to_string());
    let path = |p: &str| crate::projects::short_home(std::path::Path::new(p));
    let detail = match tool {
        "Bash" => input["command"].as_str().map(str::to_string),
        "Edit" | "MultiEdit" | "Write" | "Read" | "NotebookEdit" => input["file_path"].as_str().or(input["notebook_path"].as_str()).map(path),
        "WebFetch" => input["url"].as_str().map(str::to_string),
        "WebSearch" => input["query"].as_str().map(str::to_string),
        _ => None,
    }
    .unwrap_or_else(|| input.to_string());
    (about, clip_lines(&detail, 4, 400))
}

/// At most `lines` lines and `chars` characters, marked when cut.
fn clip_lines(text: &str, lines: usize, chars: usize) -> String {
    let mut out: String = text.lines().take(lines).collect::<Vec<_>>().join("\n");
    if let Some((at, _)) = out.char_indices().nth(chars) {
        out.truncate(at);
    }
    if out.len() < text.trim_end().len() {
        out.push('…');
    }
    out
}

/// What the text box holds as one line to type.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A line beside the buttons, or under them where a narrow card leaves it too little room (in
/// a wrapping row a basis of 0 would keep it beside them, a letter wide).
fn hint(text: &'static str) -> Div {
    div().flex_grow_1().flex_basis(px(200.)).min_w_0().child(ui::faint(text))
}

fn small(button: Stateful<Div>) -> Stateful<Div> {
    button.h(px(28.)).text_size(px(13.))
}

fn button_id(place: &str, what: &str, agent: &Agent) -> SharedString {
    format!("{place}-{what}-{}", agent.session_id).into()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use ultira_agents::{Agent, State, Surface};

    use super::{ALLOW, Ask, DENY, ask_note, clip_lines, one_line, request_lines, still_open};
    use crate::notify::Link;

    fn agent(state: State, status: &str, open: Vec<u64>) -> Agent {
        Agent {
            tool: ultira_agents::Tool::Claude,
            session_id: "s1".into(),
            pid: Some(1),
            cwd: "/p".into(),
            name: None,
            state,
            status: status.into(),
            waiting_for: None,
            surface: Surface::Cli,
            started: None,
            last_activity: None,
            branch: None,
            dirty_files: None,
            ahead: None,
            pending: None,
            last_message: None,
            steps: Vec::new(),
            usage: None,
            counting: false,
            open_calls: open,
        }
    }

    fn ask(key: u64, age: Duration) -> Ask {
        let (reply, _) = std::sync::mpsc::channel();
        Ask { id: 1, session_id: "s1".into(), tool: "Bash".into(), input: Value::Null, key, at: Instant::now() - age, reply }
    }

    #[test]
    fn a_request_stays_while_its_prompt_is_up() {
        let old = Duration::from_secs(30);
        // Just in: the session file may not say "waiting" yet.
        assert!(still_open(&ask(7, Duration::ZERO), None));
        assert!(still_open(&ask(7, old), Some(&agent(State::NeedsInput, "waiting", vec![7, 8]))));
        // No transcript to tell: the waiting session is enough.
        assert!(still_open(&ask(7, old), Some(&agent(State::NeedsInput, "waiting", vec![]))));
        // Answered in the terminal: its call got a result, the next prompt is another call's.
        assert!(!still_open(&ask(7, old), Some(&agent(State::NeedsInput, "waiting", vec![8]))));
        assert!(!still_open(&ask(7, old), Some(&agent(State::Working, "busy", vec![]))));
        assert!(!still_open(&ask(7, old), None));
    }

    #[test]
    fn requests_read_as_what_they_would_do() {
        let bash = serde_json::json!({ "command": "npm test -- CouponField", "description": "Run the coupon tests" });
        assert_eq!(request_lines("Bash", &bash), ("Bash · Run the coupon tests".into(), "npm test -- CouponField".into()));
        let mcp = serde_json::json!({ "key": "SHOP-142" });
        assert_eq!(request_lines("mcp__ultira__get_ticket", &mcp).1, r#"{"key":"SHOP-142"}"#);
        assert_eq!(clip_lines("a\nb\nc", 2, 100), "a\nb…");
        assert_eq!(clip_lines("abcdef", 4, 3), "abc…");
        assert_eq!(one_line("  yes,\n go   ahead "), "yes, go ahead");
    }

    #[test]
    fn a_request_is_answered_from_its_own_notification() {
        let mut request = ask(7, Duration::ZERO);
        request.input = serde_json::json!({ "command": "rm -rf build", "description": "Clean the build" });
        let note = ask_note(&agent(State::NeedsInput, "waiting", vec![7]), &request, "web-shop".into());
        // That request only, by its id: a newer one in the same session is another notification.
        assert_eq!(Link::parse(&note.tag), Some(Link::Ask { session: "s1".into(), ask: 1 }));
        let actions: Vec<&str> = note.actions.iter().map(|a| a.id.as_ref()).collect();
        assert_eq!(actions, [ALLOW, DENY]);
        // Exactly what Allow once lets it run.
        assert!(note.body.contains("rm -rf build"), "{}", note.body);
    }
}
