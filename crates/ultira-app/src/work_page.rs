//! Work time: this week against 40 hours (with the plan for the days left), past weeks, the
//! networks that count as work, and Home's small card. The tracking itself is in `worktime`.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, Sizable, StyledExt, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::hub::{Hub, View};
use crate::shell::{page_body, page_header};
use crate::theme::{self, AMBER, BORDER_SUBTLE, GREEN, TEXT, TEXT_FAINT, TEXT_MUTED, c, px};
use crate::toast::ToastKind;
use crate::ui::{self, TooltipText};
use crate::worktime::{self, Cidr, DAY_TARGET, Plan, Week, hm, is_workday, signed_hm, weekday_short};

/// Which half of the Work time view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkTab {
    Week,
    History,
}

/// How absence.io stands.
#[derive(Debug, Default)]
pub struct AbsenceState {
    /// Your name there, once a sync answered.
    pub connected: Option<String>,
    /// Why the last connect or sync failed.
    pub error: Option<String>,
    pub checking: bool,
    pub synced: Option<std::time::Instant>,
}

/// How often absence.io is asked again.
const ABSENCE_EVERY: u32 = 30;

/// Past weeks the history lists.
const HISTORY_WEEKS: usize = 26;

/// Where the week stands: green once 40 hours are in, amber while behind, else the accent.
fn week_hex(week: &Week, plan: &Plan) -> u32 {
    if week.done() {
        GREEN
    } else if plan.balance < -15 * 60 {
        AMBER
    } else {
        theme::accent()
    }
}

/// A bar filled to `part / whole`.
fn bar(part: i64, whole: i64, hex: u32, height: f32) -> Div {
    let frac = if whole > 0 { (part as f32 / whole as f32).clamp(0., 1.) } else { 0. };
    div().w_full().h(px(height)).rounded_full().bg(c(0x36363c)).child(div().h_full().rounded_full().bg(c(hex)).w(relative(frac)))
}

/// A day as a timeline from arrival: each tracked stretch filled, the gaps between them in amber,
/// each a button that counts it as worked. Full once the presence (plus the gaps) reaches what
/// `target` (net) needs.
fn day_bar(stretches: &[(i64, i64)], target: i64, hex: u32, height: f32, cx: &mut Context<Hub>) -> Div {
    use chrono::TimeZone;
    let Some(&(came, _)) = stretches.first() else { return bar(0, 1, hex, height) };
    let presence: i64 = stretches.iter().map(|(a, b)| b - a).sum();
    let span = stretches.last().map_or(0, |s| s.1) - came;
    let whole = (span - presence + presence.max(worktime::presence_for(target))).max(1) as f32;
    let at = |t: i64| (((t - came) as f32) / whole).min(1.);
    let time = |t: i64| chrono::Local.timestamp_opt(t, 0).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default();
    let gaps = stretches.windows(2).map(|w| (w[0].1, w[1].0)).filter(|(a, b)| b > a).map(|(a, b)| {
        div()
            .id(("work-gap", a as usize))
            .absolute()
            .top_0()
            .h_full()
            .left(relative(at(a)))
            .w(relative(at(b) - at(a)))
            .min_w(px(6.))
            .rounded_full()
            .bg(c(AMBER))
            .cursor_pointer()
            .hover(|el| el.bg(c(TEXT)))
            .tooltip_text(format!("{} – {} · {} not tracked. Click to count it as worked", time(a), time(b), hm(b - a)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.work.fill_gaps(a, b);
                cx.notify();
            }))
    });
    div()
        .relative()
        .w_full()
        .h(px(height))
        .rounded_full()
        .bg(c(0x36363c))
        .children(stretches.iter().map(|&(a, b)| div().absolute().top_0().h_full().rounded_full().bg(c(hex)).left(relative(at(a))).w(relative(at(b) - at(a)))))
        .children(gaps)
}

impl Hub {
    /// Samples presence every minute, from now on (not in demo screenshots).
    pub(crate) fn start_work_tracking(&mut self, cx: &mut Context<Self>) {
        if crate::pulls::demo_mode() {
            return;
        }
        cx.spawn(async move |this, cx| {
            let mut tick: u32 = 0;
            loop {
                if tick % ABSENCE_EVERY == 0 && this.update(cx, |this, cx| this.sync_absence(cx)).is_err() {
                    break;
                }
                tick = tick.wrapping_add(1);
                let sample = cx.background_executor().spawn(async { worktime::sample() }).await;
                let now = chrono::Utc::now().timestamp();
                if this
                    .update(cx, |this, cx| {
                        this.work.record(sample, now);
                        this.check_day_done(cx);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(worktime::SAMPLE).await;
            }
        })
        .detach();
    }

    /// Tells you once, as it happens, that today's 8 hours (less what's off) are in. Already in
    /// when Ultira starts: no news.
    fn check_day_done(&mut self, cx: &mut Context<Self>) {
        let now = chrono::Local::now();
        let today = now.date_naive();
        let week = self.work.week(today);
        let t = (today - week.monday).num_days() as usize;
        let (goal, net) = (week.day_target(t), week.days[t].1);
        let done = goal > 0 && net >= goal;
        if self.work.day_done == Some((today, false)) && done {
            let plan = week.plan(today);
            let rest = match plan.workdays_after {
                0 if plan.remaining == 0 => "The week is done too.".to_string(),
                0 => format!("{} still open this week.", hm(plan.remaining)),
                n => format!("{} a day for the {n} workdays after today.", hm(plan.after_per_day)),
            };
            crate::sandbox::notify(cx, SystemNotification { tag: "work-day-done".into(), title: format!("{} done for today", hm(goal)).into(), body: format!("Worked {} so far. {rest}", hm(net)).into(), actions: Vec::new() });
            self.toast(ToastKind::Done, format!("Today's {} are in: you can call it a day", hm(goal)), None);
        }
        self.work.day_done = Some((today, done));
    }

    /// The email absence.io may know you by (Jira's), if the key's id isn't your user id.
    fn absence_email(&self) -> Option<String> {
        self.config.jira.as_ref().map(|j| j.email.clone())
    }

    /// Reads your working days, absences and holidays (26 weeks back, 8 ahead) with the saved key.
    pub(crate) fn sync_absence(&mut self, cx: &mut Context<Self>) {
        if self.absence.checking {
            return;
        }
        let Some(client) = crate::absence::Absence::saved() else {
            self.absence.connected = None;
            return;
        };
        self.absence.checking = true;
        let email = self.absence_email();
        let today = chrono::Local::now().date_naive();
        let from = worktime::monday_of(today) - chrono::Duration::weeks(HISTORY_WEEKS as i64);
        let to = worktime::monday_of(today) + chrono::Duration::weeks(8);
        self.background(
            cx,
            move || {
                let me = client.me(email.as_deref())?;
                let calendar = client.calendar(&me, from, to)?;
                anyhow::Ok((me.name, calendar))
            },
            |this, result, _| {
                this.absence.checking = false;
                match result {
                    Ok((name, calendar)) => {
                        this.absence.connected = Some(name);
                        this.absence.error = None;
                        this.absence.synced = Some(std::time::Instant::now());
                        this.work.set_calendar(calendar);
                    }
                    Err(err) => this.absence.error = Some(format!("{err:#}")),
                }
            },
        );
    }

    /// Checks the typed key, then keeps it in the keychain and syncs.
    pub(crate) fn connect_absence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.absence_id.read(cx).value().trim().to_string();
        let key = self.absence_key.read(cx).value().trim().to_string();
        if id.is_empty() || key.is_empty() {
            self.absence.error = Some("Paste both parts of the API key: its id and the key".into());
            cx.notify();
            return;
        }
        self.absence.checking = true;
        self.absence.error = None;
        let email = self.absence_email();
        self.background_in(
            window,
            cx,
            move || crate::absence::Absence::new(&id, &key).me(email.as_deref()).map(|me| (id, key, me.name)),
            |this, result, window, cx| {
                this.absence.checking = false;
                match result {
                    Ok((id, key, name)) => {
                        let stored = ultira_atlassian::store_secret(crate::absence::SECRET_ID, &id).and_then(|_| ultira_atlassian::store_secret(crate::absence::SECRET_KEY, &key));
                        if let Err(err) = stored {
                            this.absence.error = Some(format!("Couldn't keep the key in the keychain: {err:#}"));
                            return;
                        }
                        this.absence_id.update(cx, |s, cx| s.clean(window, cx));
                        this.absence_key.update(cx, |s, cx| s.clean(window, cx));
                        this.toast(ToastKind::Done, format!("absence.io connected as {name}"), None);
                        this.absence.connected = Some(name);
                        this.sync_absence(cx);
                    }
                    Err(err) => this.absence.error = Some(format!("{err:#}")),
                }
            },
        );
    }

    fn disconnect_absence(&mut self, cx: &mut Context<Self>) {
        ultira_atlassian::delete_secret(crate::absence::SECRET_ID).ok();
        ultira_atlassian::delete_secret(crate::absence::SECRET_KEY).ok();
        self.absence = AbsenceState::default();
        self.work.set_calendar(Default::default());
        cx.notify();
    }

    /// The absence.io card: connect with an API key, or who you are there and the days off ahead.
    fn render_absence(&self, today: chrono::NaiveDate, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.absence;
        let card = v_flex().flex_shrink_0().child(
            section_head("absence.io", "Vacation, sick days and public holidays take their hours off the week. Read only: nothing is written there.").child(match (&state.connected, state.checking, &state.error) {
                (_, true, _) => ui::dot_pill("Checking…", AMBER),
                (Some(_), _, Some(_)) => ui::dot_pill("Not updating", AMBER),
                (Some(_), _, None) => ui::dot_pill("Connected", GREEN),
                (None, ..) => ui::dot_pill("Not connected", TEXT_FAINT),
            }),
        );
        let error = state.error.clone().map(|e| div().pb_3().text_size(px(13.)).text_color(c(theme::RED)).child(e));
        if let Some(name) = &state.connected {
            let synced = state.synced.map(|at| format!(" · synced {}", ui::since(at.elapsed()))).unwrap_or_default();
            let ahead: Vec<(chrono::NaiveDate, worktime::Off)> = self.work.calendar.off.range(today..).filter(|(_, o)| o.part > 0.).take(6).map(|(d, o)| (*d, o.clone())).collect();
            return card
                .children(error)
                .child(
                    h_flex()
                        .pb_3()
                        .gap_3()
                        .child(div().flex_1().text_size(px(14.)).text_color(c(TEXT_MUTED)).child(format!("As {name}{synced}")))
                        .child(ui::outline_button("absence-sync", Some(IconName::RefreshCw), "Sync").on_click(cx.listener(|this, _, _, cx| this.sync_absence(cx))))
                        .child(ui::outline_button("absence-disconnect", None, "Disconnect").on_click(cx.listener(|this, _, _, cx| this.disconnect_absence(cx)))),
                )
                .when(ahead.is_empty(), |el| el.child(div().pb_4().child(ui::faint("No days off coming up."))))
                .children(ahead.into_iter().map(|(day, off)| {
                    h_flex()
                        .py_2()
                        .gap_3()
                        .border_t_1()
                        .border_color(c(BORDER_SUBTLE))
                        .child(Icon::new(if off.holiday { IconName::CalendarDays } else { IconName::Coffee }).small().text_color(c(if off.holiday { theme::BLUE } else { theme::VIOLET })))
                        .child(div().w(px(110.)).flex_shrink_0().text_size(px(14.)).child(format!("{} {}", weekday_short(day), day.format("%d.%m.%Y"))))
                        .child(ui::truncated(off.label).flex_1().text_size(px(14.)).text_color(c(TEXT_MUTED)))
                        .when(off.part < 1., |el| el.child(ui::pill("half day", TEXT_FAINT)))
                }));
        }
        card.children(error).child(
            v_flex()
                .pb_4()
                .gap_3()
                .child(ui::faint("In absence.io: your profile → Integrations → Generate API Key. Paste its id and key; they're kept in the keychain."))
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.absence_id)))
                        .child(div().flex_1().child(Input::new(&self.absence_key)))
                        .child(ui::outline_button("absence-connect", None, if state.checking { "Checking…" } else { "Connect" }).on_click(cx.listener(|this, _, window, cx| this.connect_absence(window, cx)))),
                ),
        )
    }

    fn add_network(&mut self, network: Cidr, cx: &mut Context<Self>) {
        if self.work.add_network(network) {
            // Counts from the next sample on; the current one already says whether you're there.
            if let Some(sample) = self.work.last.clone() {
                self.work.present = self.work.on_work_network(&sample) && sample.idle < worktime::IDLE_LIMIT;
            }
            self.toast(ToastKind::Done, format!("Tracking work time on {network}"), None);
        }
        cx.notify();
    }

    pub(crate) fn add_typed_network(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.work_network.read(cx).value().to_string();
        match Cidr::parse(&text) {
            Some(network) => {
                self.work_network.update(cx, |s, cx| s.clean(window, cx));
                self.add_network(network, cx);
            }
            None => self.toast(ToastKind::Failed, format!("“{}” isn't a network: write it like 172.28.100.0/22", text.trim()), None),
        }
    }

    /// The network you're on, if it is a work network.
    fn work_network_now(&self) -> Option<(Cidr, &'static str)> {
        let sample = self.work.last.as_ref()?;
        sample.addresses.iter().find_map(|a| self.work.networks.iter().find(|n| n.contains(a.addr)).map(|n| (*n, a.kind())))
    }

    /// "At work", "Idle", "Away" or "Set up", for the pills.
    fn work_status(&self) -> (&'static str, u32) {
        if self.work.networks.is_empty() {
            ("Set up", AMBER)
        } else if self.work.present {
            ("At work", GREEN)
        } else if self.work_network_now().is_some() {
            ("Idle", AMBER)
        } else {
            ("Away", TEXT_FAINT)
        }
    }

    /// The sidebar's Week / History items.
    pub(crate) fn render_work_nav(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![ui::section_label("Work time").into_any_element()];
        for (tab, icon, label) in [(WorkTab::Week, IconName::CalendarClock, "This week"), (WorkTab::History, IconName::ClockArrowLeft, "History")] {
            out.push(
                ui::nav_item(SharedString::from(format!("work-{label}")), icon, label, None, self.work_tab == tab)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.work_tab = tab;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        out
    }

    /// Until a work network is picked, nothing is tracked: says so, with the way to Settings.
    fn render_setup_banner(&self, cx: &mut Context<Self>) -> impl IntoElement {
        ui::card()
            .flex_shrink_0()
            .border_color(theme::tint(theme::accent(), 0.4))
            .child(
                h_flex()
                    .px_5()
                    .py_4()
                    .gap_4()
                    .child(ui::icon_tile(IconName::Building2, theme::accent(), 36.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_semibold().child("Nothing is tracked yet"))
                            .child(ui::faint("Pick the network that counts as work, and connect absence.io for your days off.")),
                    )
                    .child(ui::accent_button("work-setup", Some(IconName::Settings), "Set up").on_click(cx.listener(|this, _, _, cx| this.open_work_settings(cx)))),
            )
    }

    pub(crate) fn render_work_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let today = chrono::Local::now().date_naive();
        let week = self.work.week(today);
        let (status, status_hex) = self.work_status();
        let subtitle = match (self.work_tab, self.work_network_now()) {
            (WorkTab::History, _) => "Past weeks against 40 hours".to_string(),
            (_, Some((network, kind))) => format!("KW {} · {} · {kind} {network}", week.number(), range(&week)),
            (_, None) => format!("KW {} · {}", week.number(), range(&week)),
        };
        let pill = div()
            .id("work-status")
            .when(self.work.networks.is_empty(), |el| {
                el.cursor_pointer().tooltip_text("Pick the network that counts as work, in Settings").on_click(cx.listener(|this, _, _, cx| this.open_work_settings(cx)))
            })
            .child(ui::dot_pill(status, status_hex));
        let header = page_header(if self.work_tab == WorkTab::History { "Work history" } else { "Work time" }, subtitle).child(pill);
        let body = page_body("work-page");
        let body = match self.work_tab {
            // Until a network is picked nothing is tracked: the picker comes first.
            WorkTab::Week if self.work.networks.is_empty() => body.child(self.render_setup_banner(cx)).child(self.render_week(&week, today, cx)),
            WorkTab::Week => body.child(self.render_week(&week, today, cx)),
            WorkTab::History => body.child(self.render_history(today)),
        };
        v_flex().size_full().child(header).child(body).into_any_element()
    }

    /// Opens the came/left field on `day`'s row, filled with what was tracked.
    fn edit_span(&mut self, day: chrono::NaiveDate, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.work.day_span(day).map(|(came, left)| format!("{}-{}", came.format("%H:%M"), left.format("%H:%M"))).unwrap_or_default();
        self.work_edit = Some(day);
        self.work_span.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn set_typed_span(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(day) = self.work_edit else { return };
        let text = self.work_span.read(cx).value().to_string();
        match worktime::parse_span(&text) {
            Some((from, to)) if self.work.set_day(day, from, to) => {
                self.work_edit = None;
                self.work_span.update(cx, |s, cx| s.set_value("", window, cx));
                cx.notify();
            }
            _ => self.toast(ToastKind::Failed, format!("“{}” isn't a time range for that day: write it like 08:00-17:30, or 08:00 to keep the end", text.trim()), None),
        }
    }

    fn render_week(&self, week: &Week, today: chrono::NaiveDate, cx: &mut Context<Self>) -> impl IntoElement {
        let now = chrono::Local::now();
        let plan = week.plan(today);
        let hex = week_hex(week, &plan);
        let caption = |text: String, hex: u32| div().text_size(px(13.)).text_color(c(hex)).child(text);

        let week_caption = if plan.over > 0 {
            caption(format!("{} reached · {} over", hm(plan.target), hm(plan.over)), GREEN)
        } else if week.done() {
            caption(format!("{} reached", hm(plan.target)), GREEN)
        } else {
            caption(format!("of {}{} · {} to go", hm(plan.target), started(week), hm(plan.remaining)), TEXT_MUTED)
        };
        let today_caption = match (is_workday(today), plan.leave_at(now)) {
            (false, _) => caption("weekend: nothing planned".into(), TEXT_MUTED),
            (true, _) if plan.today_target == 0 => caption("the week is done: take today off".into(), GREEN),
            (true, Some(at)) if self.work.present => caption(format!("{} left · done at {}", hm(plan.today_left), at.format("%H:%M")), TEXT_MUTED),
            (true, Some(_)) => caption(format!("{} left of {}", hm(plan.today_left), hm(plan.today_target)), TEXT_MUTED),
            (true, None) => caption(format!("today's {} done", hm(plan.today_target)), GREEN),
        };
        let balance_caption = if plan.balance < 0 {
            caption("behind 8h a day: the rest of the week is longer".into(), AMBER)
        } else if plan.balance > 0 {
            caption("ahead of 8h a day: the rest of the week is shorter".into(), GREEN)
        } else {
            caption("against 8h a day".into(), TEXT_MUTED)
        };
        // Today's share done: the plan is what the days after it need.
        let today_done = plan.today_target > 0 && plan.today_left == 0;
        let (plan_value, plan_caption) = match (today_done, plan.workdays_after, plan.workdays_left) {
            (true, 0, _) => (plan.after_per_day, caption("today was the last workday".into(), TEXT_MUTED)),
            (true, 1, _) => (plan.after_per_day, caption("for the workday after today".into(), TEXT_MUTED)),
            (true, n, _) => (plan.after_per_day, caption(format!("a day for the {n} workdays after today"), TEXT_MUTED)),
            (false, _, 0) => (plan.per_day, caption("no workdays left this week".into(), TEXT_MUTED)),
            (false, _, 1) => (plan.per_day, caption("for the last workday".into(), TEXT_MUTED)),
            (false, _, n) => (plan.per_day, caption(format!("a day for the {n} workdays left"), TEXT_MUTED)),
        };

        let stats = h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_stretch()
            .gap_4()
            .child(ui::stat_card(IconName::CalendarClock, "This week", hm(plan.worked), week_caption).when(week.done(), |el| el.border_color(theme::tint(GREEN, 0.6))))
            .child(ui::stat_card(IconName::Clock, "Today", hm(plan.today_net), today_caption))
            .child(ui::stat_card(IconName::Hourglass, "Balance", signed_hm(plan.balance), balance_caption))
            .child(ui::stat_card(IconName::Timer, "Plan", hm(plan_value), plan_caption));

        let days = ui::card()
            .flex_shrink_0()
            .child(
                ui::card_header("Days", format!("8h a day · 30 min break after 6h isn't counted · {} of {}", hm(plan.worked), hm(plan.target)))
                    .child(div().w(px(160.)).child(bar(plan.worked, plan.target, hex, 8.))),
            )
            .children((0..7).map(|i| {
                let day = week.day(i);
                let (presence, net) = week.days[i];
                // What the night bonus added, and the break taken off.
                let bonus = net - worktime::net(presence);
                let pause = presence - worktime::net(presence);
                let is_today = day == today;
                let future = day > today;
                let target = if is_today { plan.today_target } else if future { (plan.after_per_day as f64 * week.capacity(i)).round() as i64 } else { week.day_target(i) };
                let day_hex = if net > 0 && net >= target { GREEN } else if is_today { theme::accent() } else { TEXT_MUTED };
                let off = week.off[i].as_ref().filter(|_| week.counted[i] || is_workday(day));
                // A day off (not mobile work, which still asks for its hours).
                let away = off.is_some_and(|o| o.part > 0.);
                let note = if let Some(off) = off {
                    let half = if off.part < 1. { " (half day)" } else { "" };
                    match (target, net) {
                        (_, n) if n > 0 => format!("{}{half} · {} worked", off.label, hm(n)),
                        (t, _) if t > 0 && future => format!("{}{half} · plan {}", off.label, hm(t)),
                        _ => format!("{}{half}", off.label),
                    }
                } else if future && target > 0 {
                    format!("plan {}", hm(target))
                } else if pause > 0 {
                    format!("{} there · {} break", hm(presence), hm(pause))
                } else if presence > 0 {
                    format!("{} there", hm(presence))
                } else if is_workday(day) && !week.counted[i] {
                    "not counted: before tracking".to_string()
                } else if is_workday(day) && !future && !is_today {
                    "nothing tracked".to_string()
                } else {
                    String::new()
                };
                let stretches = self.work.day_stretches(day);
                let gaps: i64 = stretches.windows(2).map(|w| (w[1].0 - w[0].1).max(0)).sum();
                let note = if gaps > 0 { format!("{note} · {} gaps", hm(gaps)) } else { note };
                let note = match (bonus > 0, note.is_empty()) {
                    (false, _) => note,
                    (true, true) => format!("+{} night bonus", hm(bonus)),
                    (true, false) => format!("{note} · +{} night", hm(bonus)),
                };
                h_flex()
                    .id(("work-day", i))
                    .px_5()
                    .py_2p5()
                    .gap_4()
                    .border_t_1()
                    .border_color(c(BORDER_SUBTLE))
                    .when(is_today, |el| el.bg(c(theme::SELECTED)))
                    .child(
                        v_flex()
                            .w(px(84.))
                            .flex_shrink_0()
                            .child(div().text_size(px(14.)).font_medium().text_color(c(if is_workday(day) { TEXT } else { TEXT_FAINT })).child(if is_today { "Today".to_string() } else { weekday_short(day).to_string() }))
                            .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(day.format("%d.%m.").to_string())),
                    )
                    .child(if self.work_edit == Some(day) {
                        div().w(px(120.)).flex_shrink_0().child(Input::new(&self.work_span).small())
                    } else {
                        let span = match self.work.day_span(day) {
                            Some((came, _)) if is_today && self.work.present => format!("{} – now", came.format("%H:%M")),
                            Some((came, left)) => format!("{} – {}", came.format("%H:%M"), left.format("%H:%M")),
                            None if !future => "set time".to_string(),
                            None => String::new(),
                        };
                        div()
                            .w(px(120.))
                            .flex_shrink_0()
                            .text_size(px(14.))
                            .text_color(c(TEXT_MUTED))
                            .child(
                                div()
                                    .id(("work-span", i))
                                    .when(!future, |el| {
                                        el.cursor_pointer()
                                            .hover(|el| el.text_color(c(TEXT)))
                                            .tooltip_text("Correct when you came and left")
                                            .on_click(cx.listener(move |this, _, window, cx| this.edit_span(day, window, cx)))
                                    })
                                    .child(span),
                            )
                    })
                    .child(div().flex_1().min_w_0().child(match &stretches {
                        // shortcut: the timeline ignores the night bonus, so a bonus day fills later than its net says.
                        s if bonus == 0 && !s.is_empty() => day_bar(s, target.max(DAY_TARGET), day_hex, 8., cx),
                        _ => bar(net, target.max(DAY_TARGET), if away && net == 0 { theme::VIOLET } else { day_hex }, 6.),
                    }))
                    .child(
                        h_flex()
                            .w(px(76.))
                            .flex_shrink_0()
                            .justify_end()
                            .gap_1()
                            .when(bonus > 0, |el| el.child(Icon::new(IconName::Moon).xsmall().text_color(c(theme::VIOLET))))
                            .child(div().font_semibold().text_color(c(if future { TEXT_FAINT } else { TEXT })).child(if future && net == 0 { "—".to_string() } else { hm(net) })),
                    )
                    .child(ui::truncated(note).w(px(220.)).flex_shrink_0().text_size(px(13.)).text_color(c(if away { theme::VIOLET } else { TEXT_FAINT })))
                    .child(div().w(px(28.)).flex_shrink_0().when(gaps > 0, |el| {
                        let (from, to) = (stretches[0].0, stretches[stretches.len() - 1].1);
                        el.child(
                            ui::ghost_icon(("work-fill", i), IconName::ClockArrowLeft)
                                .text_color(c(AMBER))
                                .tooltip_text(format!("Count all {} of gaps as worked", hm(gaps)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.work.fill_gaps(from, to);
                                    cx.notify();
                                })),
                        )
                    }))
            }));
        v_flex().flex_shrink_0().gap_5().child(stats).child(days)
    }

    /// Settings → Work time: the networks that count, and absence.io.
    pub(crate) fn render_work_settings(&self, cx: &mut Context<Self>) -> Div {
        let today = chrono::Local::now().date_naive();
        v_flex().gap_8().child(self.render_networks(cx)).child(self.render_bonus(cx)).child(self.render_absence(today, cx))
    }

    pub(crate) fn set_typed_bonus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.work_bonus.read(cx).value().to_string();
        match worktime::parse_bonus(&text) {
            Some(bonus) => {
                self.work_bonus.update(cx, |s, cx| s.clean(window, cx));
                self.work.set_bonus(Some(bonus));
                cx.notify();
            }
            None => self.toast(ToastKind::Failed, format!("“{}” isn't a time range: write it like 20:00-08:00", text.trim()), None),
        }
    }

    /// The night bonus: hours worked in its window count double.
    fn render_bonus(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let row = || h_flex().py_2().gap_3().border_t_1().border_color(c(BORDER_SUBTLE));
        v_flex()
            .flex_shrink_0()
            .child(section_head("Night bonus", "Time worked inside this window counts double."))
            .children(self.work.bonus.map(|(from, to)| {
                row()
                    .child(Icon::new(IconName::Moon).small().text_color(c(GREEN)))
                    .child(div().flex_1().font_medium().child(format!("{} – {} counts double", from.format("%H:%M"), to.format("%H:%M"))))
                    .child(ui::danger_icon("work-bonus-remove", IconName::Trash).tooltip_text("Stop counting these hours double").on_click(cx.listener(|this, _, _, cx| {
                        this.work.set_bonus(None);
                        cx.notify();
                    })))
            }))
            .child(
                row()
                    .py_3()
                    .child(div().flex_1().child(Input::new(&self.work_bonus)))
                    .child(ui::outline_button("work-bonus-set", None, "Set").on_click(cx.listener(|this, _, window, cx| this.set_typed_bonus(window, cx)))),
            )
    }

    /// Opens Settings → Work time.
    pub(crate) fn open_work_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_section = crate::settings::SettingsSection::WorkTime;
        self.go_to(View::Settings, cx);
    }

    /// The networks that count as work, the ones you're on now (to add), and a field for others.
    fn render_networks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current: Vec<worktime::Address> = self.work.last.as_ref().map(|s| s.addresses.clone()).unwrap_or_default();
        let first_run = self.work.networks.is_empty();
        v_flex()
            .flex_shrink_0()
            .child(section_head("Work networks", "Time counts while this Mac has an address in one of them and you've used it in the last 45 minutes."))
            .when(first_run, |el| {
                el.child(div().pb_3().child(ui::faint("No work network yet: nothing is tracked. At the office? Track the network you're on below.")))
            })
            .children(self.work.networks.iter().enumerate().map(|(i, network)| {
                let network = *network;
                let here = current.iter().any(|a| network.contains(a.addr));
                h_flex()
                    .py_2()
                    .gap_3()
                    .border_t_1()
                    .border_color(c(BORDER_SUBTLE))
                    .child(Icon::new(IconName::Building2).small().text_color(c(if here { GREEN } else { TEXT_MUTED })))
                    .child(div().flex_1().font_medium().child(network.to_string()))
                    .when(here, |el| el.child(ui::dot_pill("You're on it", GREEN)))
                    .child(
                        ui::danger_icon(("work-net-remove", i), IconName::Trash)
                            .tooltip_text("Stop counting this network (tracked time stays)")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.work.remove_network(network);
                                this.work.present = false;
                                cx.notify();
                            })),
                    )
            }))
            .children(current.iter().filter(|a| !self.work.networks.iter().any(|n| n.contains(a.addr))).enumerate().map(|(i, a)| {
                let network = a.network;
                h_flex()
                    .py_2()
                    .gap_3()
                    .border_t_1()
                    .border_color(c(BORDER_SUBTLE))
                    .child(Icon::new(if a.kind() == "VPN" { IconName::Network } else { IconName::Wifi }).small().text_color(c(TEXT_FAINT)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_color(c(TEXT_MUTED)).child(format!("{network}")))
                            .child(ui::faint(format!("On it now: {} {} ({})", a.kind(), a.addr, a.interface))),
                    )
                    .child(
                        ui::outline_button(("work-net-add", i), Some(IconName::Plus), "Track this network")
                            .tooltip_text(if a.kind() == "VPN" { "Counts time on the VPN too: working from home would count" } else { "Counts time while you're on this network" })
                            .on_click(cx.listener(move |this, _, _, cx| this.add_network(network, cx))),
                    )
            }))
            .child(
                h_flex()
                    .py_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(c(BORDER_SUBTLE))
                    .child(div().flex_1().child(Input::new(&self.work_network)))
                    .child(ui::outline_button("work-net-add-typed", Some(IconName::Plus), "Add").on_click(cx.listener(|this, _, window, cx| this.add_typed_network(window, cx)))),
            )
    }

    fn render_history(&self, today: chrono::NaiveDate) -> impl IntoElement {
        let weeks = self.work.history(today, HISTORY_WEEKS);
        let total: i64 = weeks.iter().map(|w| w.worked() - w.target()).sum();
        let card = ui::card().flex_shrink_0().child(ui::card_header("Past weeks", if weeks.is_empty() { String::new() } else { format!("{} over {} · {}", signed_hm(total), ui::count(weeks.len(), "week"), "against 40h a week") }));
        if weeks.is_empty() {
            return card.child(ui::empty(IconName::ClockArrowLeft, "No past weeks yet", "Weeks show up here once one with tracked time is over."));
        }
        card.children(weeks.into_iter().enumerate().map(|(i, week)| {
            let worked = week.worked();
            let delta = worked - week.target();
            let hex = if week.done() { GREEN } else { AMBER };
            h_flex()
                .id(("work-week", i))
                .px_5()
                .py_3()
                .gap_4()
                .border_t_1()
                .border_color(c(BORDER_SUBTLE))
                .child(
                    v_flex()
                        .w(px(150.))
                        .flex_shrink_0()
                        .child(div().font_medium().child(format!("KW {}", week.number())))
                        .child(div().text_size(px(12.)).text_color(c(TEXT_FAINT)).child(range(&week))),
                )
                // Monday to Friday, each against 8 hours (weekend time adds to the total).
                .child(h_flex().flex_1().min_w_0().gap_1p5().items_end().h(px(32.)).children((0..7).filter(|&d| is_workday(week.day(d)) || week.days[d].1 > 0).map(|d| {
                    let net = week.days[d].1;
                    let frac = (net as f32 / (10 * 3600) as f32).clamp(0.04, 1.);
                    v_flex()
                        .id(SharedString::from(format!("work-week-{i}-{d}")))
                        .flex_1()
                        .h_full()
                        .justify_end()
                        .tooltip_text(format!("{} {} · {}", weekday_short(week.day(d)), week.day(d).format("%d.%m."), hm(net)))
                        .child(div().w_full().h(relative(frac)).rounded(px(3.)).bg(if net >= DAY_TARGET { c(GREEN) } else if net > 0 { theme::tint(hex, 0.7) } else { c(0x36363c) }))
                })))
                .child(div().w(px(84.)).flex_shrink_0().text_right().font_semibold().child(hm(worked)))
                .child(div().w(px(96.)).flex_shrink_0().flex().justify_end().child(ui::pill(signed_hm(delta), if delta >= 0 { GREEN } else { AMBER })))
        }))
    }

    /// Home's small card: this week, the bar, and when today's share is done.
    pub(crate) fn render_home_work(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = chrono::Local::now();
        let today = now.date_naive();
        let week = self.work.week(today);
        let plan = week.plan(today);
        let (status, status_hex) = self.work_status();
        let t = (today - week.monday).num_days() as usize;
        let off = week.off[t].as_ref().filter(|o| o.part >= 1.);
        // Today first: its share, its bar, when it's done. The week is the small line under it.
        let today_done = plan.today_target > 0 && plan.today_left == 0;
        let today_hex = if today_done { GREEN } else { theme::accent() };
        let line = if self.work.networks.is_empty() {
            "Pick your work network to start tracking".to_string()
        } else if let Some(off) = off {
            format!("Today off: {}", off.label)
        } else if !is_workday(today) || plan.today_target == 0 {
            "Nothing asked of today".to_string()
        } else if today_done {
            match plan.today_net - plan.today_target {
                extra if extra >= 60 => format!("Today's share done · {} on top", hm(extra)),
                _ => "Today's share done".to_string(),
            }
        } else {
            match plan.leave_at(now) {
                Some(at) if self.work.present => format!("{} left · done at {}", hm(plan.today_left), at.format("%H:%M")),
                _ => format!("{} left today", hm(plan.today_left)),
            }
        };
        let week_line = if plan.over > 0 {
            format!("Week {} of {} · {} over", hm(plan.worked), hm(plan.target), hm(plan.over))
        } else if week.done() {
            format!("Week {} of {} · done", hm(plan.worked), hm(plan.target))
        } else {
            format!("Week {} of {} · {} to go", hm(plan.worked), hm(plan.target), hm(plan.remaining))
        };
        ui::card()
            .id("home-work")
            .cursor_pointer()
            .hover(|el| el.bg(c(theme::HOVER)))
            .tooltip_text("Open Work time")
            .on_click(cx.listener(|this, _, _, cx| if this.work.networks.is_empty() { this.open_work_settings(cx) } else { this.go_to(View::Work, cx) }))
            .when(today_done, |el| el.border_color(theme::tint(GREEN, 0.6)))
            .child(ui::card_header("Today", format!("{} {}", weekday_short(today), today.format("%d.%m."))).child(ui::dot_pill(status, status_hex)))
            .child(
                v_flex()
                    .px_5()
                    .pb_4()
                    .gap_2()
                    .child(
                        h_flex()
                            .items_end()
                            .gap_2()
                            .child(div().text_size(px(26.)).font_bold().text_color(c(if today_done { GREEN } else { TEXT })).child(hm(plan.today_net)))
                            .when(plan.today_target > 0, |el| el.child(div().pb_1().text_size(px(14.)).text_color(c(TEXT_FAINT)).child(format!("/ {}", hm(plan.today_target)))))
                            .child(div().flex_1())
                            .child(div().pb_1().text_size(px(13.)).text_color(c(if today_done { GREEN } else { TEXT_MUTED })).child(line)),
                    )
                    .child(bar(plan.today_net, plan.today_target.max(1), today_hex, 8.))
                    .children(self.render_combo(&week, today, now.time()))
                    .child(
                        h_flex()
                            .pt_1()
                            .gap_3()
                            .child(div().w(px(120.)).flex_shrink_0().child(bar(plan.worked, plan.target, week_hex(&week, &plan), 4.)))
                            .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(c(TEXT_FAINT)).child(week_line))
                            .when(plan.balance != 0 && !week.done(), |el| el.child(ui::pill(signed_hm(plan.balance), if plan.balance < 0 { AMBER } else { GREEN }))),
                    ),
            )
    }

    /// The night bonus as a game's combo meter: ×2, what it added today, and the bars run through
    /// the night window (20:00 to 08:00) as the clock does.
    fn render_combo(&self, week: &Week, today: chrono::NaiveDate, now: chrono::NaiveTime) -> Option<Div> {
        const SEGMENTS: usize = 8;
        let (from, to) = self.work.bonus?;
        let (presence, net) = week.days[(today - week.monday).num_days() as usize];
        let earned = net - worktime::net(presence);
        let progress = self.work.bonus_progress(now);
        let live = self.work.present && progress.is_some();
        if earned <= 0 && !live {
            return None;
        }
        // Past the window: it ran through, all lit.
        let (frac, left) = progress.unwrap_or((1., 0));
        let lit = frac * SEGMENTS as f64;
        let hex = theme::VIOLET;
        let (title, right) = match (live, progress.is_some()) {
            (true, _) => ("NIGHT COMBO", format!("+{} · {} left", hm(earned), hm(left))),
            (false, true) => ("COMBO PAUSED", format!("+{} · {} left", hm(earned), hm(left))),
            (false, false) => ("COMBO ENDED", format!("+{}", hm(earned))),
        };
        let time = |t: chrono::NaiveTime| div().text_size(px(11.)).text_color(c(TEXT_FAINT)).child(t.format("%H:%M").to_string());
        Some(
            h_flex()
                .mt_1()
                .p_2()
                .gap_3()
                .rounded(px(8.))
                .border_1()
                .border_color(theme::tint(hex, if live { 0.7 } else { 0.35 }))
                .bg(theme::tint(hex, 0.08))
                .child(div().text_size(px(24.)).font_bold().italic().text_color(c(hex)).child("×2"))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().text_size(px(12.)).font_bold().italic().text_color(c(hex)).child(title))
                                .child(div().flex_1())
                                .child(div().text_size(px(12.)).font_semibold().text_color(c(TEXT)).child(right)),
                        )
                        .child(h_flex().gap_1().children((0..SEGMENTS).map(|s| {
                            // Done segments full, the one the clock is in by how far it got.
                            let fill = (lit - s as f64).clamp(0., 1.) as f32;
                            div().flex_1().h(px(6.)).rounded(px(2.)).bg(theme::tint(hex, 0.15)).child(div().h_full().w(relative(fill)).rounded(px(2.)).bg(c(hex)))
                        })))
                        .child(h_flex().child(time(from)).child(div().flex_1()).child(time(to))),
                ),
        )
    }
}

/// " (tracking began Thursday)", for a week that asks for less than 40 hours because of it.
fn started(week: &Week) -> String {
    match week.counted.iter().position(|c| *c) {
        Some(i) if week.target() < worktime::WEEK_TARGET && i > 0 => format!(" (counted from {})", weekday_short(week.day(i))),
        _ => String::new(),
    }
}

/// "23.11. – 29.11."
fn range(week: &Week) -> String {
    format!("{} – {}", week.monday.format("%d.%m."), week.day(6).format("%d.%m."))
}

/// A settings block's heading: title, what it does, then whatever the caller appends (a status).
fn section_head(title: &'static str, text: &'static str) -> Div {
    h_flex()
        .pb_3()
        .gap_3()
        .items_start()
        .child(v_flex().flex_1().min_w_0().gap_1().child(div().text_size(px(15.)).font_semibold().child(title)).child(ui::faint(text)))
}
