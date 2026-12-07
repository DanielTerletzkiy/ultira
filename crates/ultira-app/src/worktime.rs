//! Weekly work time, tracked by presence on the work network: while the Mac has an address in
//! one of your work networks (and you've touched it in the last [`IDLE_LIMIT`]), the time counts.
//!
//! The rules are Germany's usual ones: 40 hours over Monday to Friday (8 a day), and a 30 minute
//! break that doesn't count once a day runs past 6 hours. A week is planned as it goes: what is
//! missing (or worked on top) is spread over the workdays that are left, so a long Monday makes
//! the rest of the week shorter and a short one longer.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::Command;

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, TimeZone, Timelike, Weekday};
use serde_json::{Value, json};

/// Net hours a week asks for.
pub const WEEK_TARGET: i64 = 40 * 3600;
/// Monday to Friday.
pub const WORKDAYS: u32 = 5;
pub const DAY_TARGET: i64 = WEEK_TARGET / WORKDAYS as i64;
/// The break that doesn't count, and after how long a day it is due.
pub const BREAK: i64 = 30 * 60;
pub const BREAK_AFTER: i64 = 6 * 3600;
/// Longer without a key press or mouse move, and the time since the last one doesn't count:
/// a Mac left on at the office overnight isn't work.
pub const IDLE_LIMIT: i64 = 45 * 60;
/// Samples further apart than this after leaving the work network or a long sleep start a new stretch.
const GAP: i64 = 5 * 60;
/// Tracking begun on a day before this time counts that day as a whole workday.
const FULL_DAY_BEFORE: NaiveTime = match NaiveTime::from_hms_opt(10, 0, 0) {
    Some(t) => t,
    None => NaiveTime::MIN,
};
/// How often presence is sampled.
pub const SAMPLE: std::time::Duration = std::time::Duration::from_secs(60);

/// An IPv4 network, `172.28.100.0/22`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    pub base: Ipv4Addr,
    pub prefix: u8,
}

impl Cidr {
    pub fn parse(text: &str) -> Option<Cidr> {
        let text = text.trim();
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, p.trim().parse::<u8>().ok()?),
            None => (text, 32),
        };
        let addr: Ipv4Addr = addr.trim().parse().ok()?;
        (prefix <= 32).then(|| Cidr::of(addr, prefix))
    }

    /// The network `addr` is in, with `prefix` bits.
    pub fn of(addr: Ipv4Addr, prefix: u8) -> Cidr {
        Cidr { base: Ipv4Addr::from(u32::from(addr) & mask(prefix)), prefix }
    }

    pub fn contains(&self, addr: Ipv4Addr) -> bool {
        u32::from(addr) & mask(self.prefix) == u32::from(self.base)
    }
}

impl std::fmt::Display for Cidr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.base, self.prefix)
    }
}

fn mask(prefix: u8) -> u32 {
    if prefix == 0 { 0 } else { u32::MAX << (32 - prefix as u32) }
}

/// One address the Mac has right now, on an interface macOS routes through (Wi-Fi, Ethernet, a VPN;
/// not the virtual machines' bridges).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    pub interface: String,
    pub addr: Ipv4Addr,
    /// The network it's on (from the interface's netmask).
    pub network: Cidr,
}

impl Address {
    /// "Wi-Fi", "Ethernet", "VPN": what the interface is, as far as its name says.
    pub fn kind(&self) -> &'static str {
        if self.interface.starts_with("utun") || self.interface.starts_with("ipsec") || self.interface.starts_with("ppp") {
            "VPN"
        } else if self.interface == "en0" {
            "Wi-Fi"
        } else {
            "Ethernet"
        }
    }
}

/// What a sample saw.
#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub addresses: Vec<Address>,
    /// Seconds since the last key press or mouse move.
    pub idle: i64,
    /// When the Mac last woke from sleep (Unix seconds).
    pub woke: Option<i64>,
}

/// Reads the routed interfaces' addresses and the idle time (runs `scutil`, `ifconfig`, `ioreg`).
pub fn sample() -> Sample {
    let run = |cmd: &str, args: &[&str]| Command::new(cmd).args(args).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let routed = routed_interfaces(&run("/usr/sbin/scutil", &["--nwi"]));
    let addresses = in_use(parse_ifconfig(&run("/sbin/ifconfig", &[])), &routed);
    let idle = parse_idle(&run("/usr/sbin/ioreg", &["-c", "IOHIDSystem", "-d", "4"])).unwrap_or(0);
    let woke = parse_waketime(&run("/usr/sbin/sysctl", &["-n", "kern.waketime"]));
    Sample { addresses, idle, woke }
}

/// The addresses on routed interfaces, and on VPN tunnels: a split-tunnel VPN (only the company's
/// addresses go through it) isn't listed as routed, yet has an address only while connected.
fn in_use(addresses: Vec<Address>, routed: &[String]) -> Vec<Address> {
    addresses.into_iter().filter(|a| routed.contains(&a.interface) || a.kind() == "VPN").collect()
}

/// `scutil --nwi`'s "Network interfaces: utun4 en5 en0".
fn routed_interfaces(text: &str) -> Vec<String> {
    text.lines().find_map(|l| l.trim().strip_prefix("Network interfaces:")).map(|l| l.split_whitespace().map(str::to_string).collect()).unwrap_or_default()
}

fn parse_ifconfig(text: &str) -> Vec<Address> {
    let mut out = Vec::new();
    let mut interface = String::new();
    for line in text.lines() {
        if !line.starts_with(['\t', ' ']) {
            interface = line.split(':').next().unwrap_or_default().to_string();
            continue;
        }
        let mut words = line.split_whitespace();
        if words.next() != Some("inet") {
            continue;
        }
        let Some(addr) = words.next().and_then(|a| a.parse::<Ipv4Addr>().ok()) else { continue };
        if addr.is_loopback() || addr.is_link_local() {
            continue;
        }
        let rest: Vec<&str> = words.collect();
        let prefix = rest
            .iter()
            .position(|w| *w == "netmask")
            .and_then(|i| rest.get(i + 1))
            .and_then(|m| u32::from_str_radix(m.trim_start_matches("0x"), 16).ok())
            .map_or(32, |m| m.count_ones() as u8);
        out.push(Address { interface: interface.clone(), addr, network: Cidr::of(addr, prefix) });
    }
    out
}

/// `{ sec = 1796036513, usec = 699523 } Mon Nov 30 12:01:53 2026` → its seconds.
fn parse_waketime(text: &str) -> Option<i64> {
    text.split("sec = ").nth(1)?.split(',').next()?.trim().parse().ok()
}

/// `"HIDIdleTime" = 1234567890` (nanoseconds) → seconds.
fn parse_idle(text: &str) -> Option<i64> {
    let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
    let ns: i64 = line.rsplit('=').next()?.trim().parse().ok()?;
    Some(ns / 1_000_000_000)
}

/// The tracked time and your work networks, kept in `worktime.json` in Ultira's data folder.
#[derive(Debug, Default)]
pub struct WorkTime {
    path: Option<PathBuf>,
    pub networks: Vec<Cidr>,
    /// Stretches of presence, `[start, end]` in Unix seconds, oldest first.
    pub sessions: Vec<(i64, i64)>,
    /// The last sample, for "at work now" and the network suggestions.
    pub last: Option<Sample>,
    /// The last sample counted as presence.
    pub present: bool,
    /// When the last sample was taken, and whether one since the last stretch found no work network.
    last_at: Option<i64>,
    away: bool,
    /// Whether today's 8 hours were in, at the last look: the notification fires when that turns.
    pub day_done: Option<(NaiveDate, bool)>,
    /// The day tracking began (the first work network added): workdays before it ask for nothing.
    pub since: Option<NaiveDate>,
    /// Working days, absences and holidays from absence.io (the last answer, kept for offline).
    pub calendar: Calendar,
    /// Hours that count double (a night bonus): `(from, to)`, local, may wrap past midnight.
    pub bonus: Option<(NaiveTime, NaiveTime)>,
}

/// "20:00-08:00" → the bonus window (from and to must differ).
pub fn parse_bonus(text: &str) -> Option<(NaiveTime, NaiveTime)> {
    let (a, b) = text.split_once(['-', '–'])?;
    let t = |s: &str| NaiveTime::parse_from_str(s.trim(), "%H:%M").ok();
    Some((t(a)?, t(b)?)).filter(|(a, b)| a != b)
}

/// "08:15-17:30" → came and left; "08:15" or "08:15-" → came only.
pub fn parse_span(text: &str) -> Option<(NaiveTime, Option<NaiveTime>)> {
    let t = |s: &str| NaiveTime::parse_from_str(s.trim(), "%H:%M").ok();
    match text.split_once(['-', '–']) {
        Some((a, b)) if b.trim().is_empty() => Some((t(a)?, None)),
        Some((a, b)) => Some((t(a)?, Some(t(b)?))),
        None => Some((t(text)?, None)),
    }
}

/// A day (or part of one) off.
#[derive(Debug, Clone, PartialEq)]
pub struct Off {
    /// 1 for a whole day, 0.5 for half.
    pub part: f64,
    /// "Urlaub", "Krankheit", "Neujahr".
    pub label: String,
    pub holiday: bool,
}

/// What absence.io says about your days.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Calendar {
    /// From each date on, the weekdays you work (0 = Sunday); empty: Monday to Friday.
    pub working_days: Vec<(NaiveDate, Vec<u32>)>,
    pub off: std::collections::BTreeMap<NaiveDate, Off>,
}

impl Calendar {
    /// Records `off` on `day`; a day can't be off more than once (a holiday in a vacation).
    pub fn add(&mut self, day: NaiveDate, off: Off) {
        match self.off.get_mut(&day) {
            Some(had) => {
                had.part = (had.part + off.part).min(1.);
                if !had.label.contains(&off.label) {
                    had.label = format!("{} · {}", had.label, off.label);
                }
                had.holiday |= off.holiday;
            }
            None => {
                self.off.insert(day, Off { part: off.part.min(1.), ..off });
            }
        }
    }

    /// Whether `day` is a working day.
    pub fn works(&self, day: NaiveDate) -> bool {
        match self.working_days.iter().filter(|(from, _)| *from <= day).max_by_key(|(from, _)| *from) {
            Some((_, days)) => days.contains(&day.weekday().num_days_from_sunday()),
            None => is_workday(day),
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "workingDays": self.working_days.iter().map(|(d, days)| json!([d.to_string(), days])).collect::<Vec<_>>(),
            "off": self.off.iter().map(|(d, o)| json!({ "date": d.to_string(), "part": o.part, "label": o.label, "holiday": o.holiday })).collect::<Vec<_>>(),
        })
    }

    fn from_json(value: &Value) -> Calendar {
        let working_days = value["workingDays"]
            .as_array()
            .map(|a| a.iter().filter_map(|e| Some((e[0].as_str()?.parse().ok()?, e[1].as_array()?.iter().filter_map(|d| d.as_u64().map(|d| d as u32)).collect()))).collect())
            .unwrap_or_default();
        let off = value["off"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|o| Some((o["date"].as_str()?.parse().ok()?, Off { part: o["part"].as_f64()?, label: o["label"].as_str()?.to_string(), holiday: o["holiday"].as_bool().unwrap_or(false) })))
                    .collect()
            })
            .unwrap_or_default();
        Calendar { working_days, off }
    }
}

impl WorkTime {
    pub fn load() -> Self {
        let (path, value) = crate::watch::load("worktime.json");
        let networks = value["networks"].as_array().map(|a| a.iter().filter_map(|n| n.as_str().and_then(Cidr::parse)).collect()).unwrap_or_default();
        let sessions = value["sessions"].as_array().map(|a| a.iter().filter_map(|s| Some((s[0].as_i64()?, s[1].as_i64()?))).collect()).unwrap_or_default();
        let since = value["since"].as_str().and_then(|d| d.parse().ok());
        let calendar = Calendar::from_json(&value["calendar"]);
        let bonus = value["bonus"].as_str().and_then(parse_bonus);
        WorkTime { path, networks, sessions, since, calendar, bonus, ..Default::default() }
    }

    fn save(&self) {
        let value: Value = json!({
            "networks": self.networks.iter().map(|n| n.to_string()).collect::<Vec<_>>(),
            "since": self.since.map(|d| d.to_string()),
            "calendar": self.calendar.to_json(),
            "bonus": self.bonus.map(|(a, b)| format!("{}-{}", a.format("%H:%M"), b.format("%H:%M"))),
            "sessions": self.sessions.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>(),
        });
        crate::watch::save(self.path.as_ref(), &value);
    }

    /// Whether `sample` has an address in a work network.
    pub fn on_work_network(&self, sample: &Sample) -> bool {
        sample.addresses.iter().any(|a| self.networks.iter().any(|n| n.contains(a.addr)))
    }

    /// Records a sample taken at `now`.
    pub fn record(&mut self, sample: Sample, now: i64) {
        let on = self.on_work_network(&sample);
        let active = sample.idle < IDLE_LIMIT;
        self.present = on && active;
        // No network at all (Wi-Fi dropped, switching to a dock) isn't leaving the office.
        self.away |= !on && !sample.addresses.is_empty();
        // Slept since the last sample (or none yet): the time between wasn't presence.
        let slept = self.last_at.is_none_or(|at| sample.woke.is_some_and(|w| w > at));
        let woke = sample.woke.filter(|_| slept && self.last_at.is_some());
        let changed = on && self.extend(now, sample.idle, woke);
        self.last_at = Some(now);
        self.last = Some(sample);
        if changed {
            self.save();
        }
    }

    /// Adds presence up to `now` (or up to the last input, when idle too long). Whether it changed.
    /// Samples can stop while the Mac stays awake (macOS throttles timers with the display off) or
    /// it sleeps through a meeting: a gap without leaving the work network counts like idle time does.
    /// After a longer sleep, a new stretch starts when the Mac `woke`, not at the first (late) sample.
    fn extend(&mut self, now: i64, idle: i64, woke: Option<i64>) -> bool {
        let active = idle < IDLE_LIMIT;
        let point = if active { now } else { now - idle };
        let away = self.away;
        let changed = match self.sessions.last_mut() {
            Some((_, end)) if point <= *end => false,
            Some((_, end)) if point - *end <= GAP || (!away && point - *end <= IDLE_LIMIT) => {
                *end = point;
                true
            }
            // Idle for long: nothing new to start.
            _ if !active => false,
            Some((_, end)) => {
                let start = woke.filter(|w| *w > *end && *w < now).unwrap_or(now);
                self.sessions.push((start, now));
                true
            }
            None => {
                self.sessions.push((now, now));
                true
            }
        };
        if changed {
            self.away = false;
        }
        changed
    }

    pub fn add_network(&mut self, network: Cidr) -> bool {
        if self.networks.contains(&network) {
            return false;
        }
        self.networks.push(network);
        if self.since.is_none() {
            self.since = Some(Local::now().date_naive());
        }
        self.save();
        true
    }

    /// Takes absence.io's latest answer; whether anything changed.
    pub fn set_calendar(&mut self, calendar: Calendar) -> bool {
        if self.calendar == calendar {
            return false;
        }
        self.calendar = calendar;
        self.save();
        true
    }

    /// Whether `t` (local) is inside the bonus window.
    pub fn bonus_at(&self, t: NaiveTime) -> bool {
        self.bonus_progress(t).is_some()
    }

    /// How far into the bonus window `t` (local) is, and the seconds left of it; none outside it.
    pub fn bonus_progress(&self, t: NaiveTime) -> Option<(f64, i64)> {
        let (from, to) = self.bonus?;
        const DAY: i64 = 24 * 3600;
        let secs = |t: NaiveTime| t.num_seconds_from_midnight() as i64;
        let len = (secs(to) - secs(from)).rem_euclid(DAY);
        let into = (secs(t) - secs(from)).rem_euclid(DAY);
        (into < len).then(|| (into as f64 / len as f64, len - into))
    }

    pub fn set_bonus(&mut self, bonus: Option<(NaiveTime, NaiveTime)>) {
        self.bonus = bonus;
        self.save();
    }

    pub fn remove_network(&mut self, network: Cidr) {
        self.networks.retain(|n| *n != network);
        self.save();
    }

    /// When you came and when you left on `day` (local): the first and last tracked moment.
    pub fn day_span(&self, day: NaiveDate) -> Option<(DateTime<Local>, DateTime<Local>)> {
        let stretches = self.day_stretches(day);
        let (came, left) = (stretches.first()?.0, stretches.last()?.1);
        Some((Local.timestamp_opt(came, 0).single()?, Local.timestamp_opt(left, 0).single()?))
    }

    /// The stretches of presence on `day` (local), cut at midnight, oldest first.
    pub fn day_stretches(&self, day: NaiveDate) -> Vec<(i64, i64)> {
        let (Some(from), Some(to)) = (local_ts(day, NaiveTime::MIN), day.succ_opt().and_then(|d| local_ts(d, NaiveTime::MIN))) else { return Vec::new() };
        // A stretch ending right at midnight belongs to the day before.
        self.sessions.iter().filter(|(a, b)| *a < to && (*b > from || *a >= from)).map(|(a, b)| ((*a).max(from), (*b).min(to))).collect()
    }

    /// Corrects `day` (local) to one stretch from `from` to `to`. Without `to` it ends where the day's
    /// tracking does (today: it keeps running). Gaps that day are filled. Whether it changed.
    pub fn set_day(&mut self, day: NaiveDate, from: NaiveTime, to: Option<NaiveTime>) -> bool {
        let (Some(start), Some(next), Some(from)) = (local_ts(day, NaiveTime::MIN), day.succ_opt().and_then(|d| local_ts(d, NaiveTime::MIN)), local_ts(day, from)) else { return false };
        let now = Local::now();
        let to = match to {
            Some(t) => local_ts(day, t),
            None => self.day_span(day).map(|(_, left)| left.timestamp()).or_else(|| (day == now.date_naive()).then(|| now.timestamp())),
        };
        let Some(to) = to.filter(|to| *to > from) else { return false };
        // Keep what lies outside the day; a stretch across midnight keeps its other side.
        let mut sessions: Vec<(i64, i64)> = Vec::new();
        for &(a, b) in &self.sessions {
            if a < start {
                sessions.push((a, b.min(start)));
            }
            if b > next {
                sessions.push((a.max(next), b));
            }
        }
        sessions.push((from, to));
        sessions.sort();
        self.sessions = sessions;
        self.save();
        true
    }

    /// Counts every untracked gap between `from` and `to` (Unix seconds) as worked, joining the
    /// stretches around it. Whether anything changed.
    pub fn fill_gaps(&mut self, from: i64, to: i64) -> bool {
        let mut sessions: Vec<(i64, i64)> = Vec::with_capacity(self.sessions.len());
        for &(a, b) in &self.sessions {
            match sessions.last_mut() {
                Some(last) if last.1 >= from && a <= to => last.1 = last.1.max(b),
                _ => sessions.push((a, b)),
            }
        }
        if sessions.len() == self.sessions.len() {
            return false;
        }
        self.sessions = sessions;
        self.save();
        true
    }

    /// Seconds present on each local day (sessions split at midnight).
    pub fn presence_by_day(&self) -> std::collections::BTreeMap<NaiveDate, i64> {
        self.by_day(|_, a, b| b - a)
    }

    /// Seconds present inside the bonus window on each local day: they count once more.
    pub fn bonus_by_day(&self) -> std::collections::BTreeMap<NaiveDate, i64> {
        let Some((from, to)) = self.bonus else { return Default::default() };
        self.by_day(|day, a, b| {
            let at = |t| local_ts(day, t).unwrap_or(a);
            let end = day.succ_opt().and_then(|d| local_ts(d, NaiveTime::MIN)).unwrap_or(b);
            let windows = if from < to { [(at(from), at(to)), (0, 0)] } else { [(at(NaiveTime::MIN), at(to)), (at(from), end)] };
            windows.iter().map(|&(x, y)| (b.min(y) - a.max(x)).max(0)).sum()
        })
    }

    /// `seconds(day, from, to)` summed per local day, over the sessions split at midnight.
    fn by_day(&self, seconds: impl Fn(NaiveDate, i64, i64) -> i64) -> std::collections::BTreeMap<NaiveDate, i64> {
        let mut days = std::collections::BTreeMap::new();
        for &(start, end) in &self.sessions {
            let mut at = start;
            while at < end {
                let Some(local) = Local.timestamp_opt(at, 0).single() else { break };
                let day = local.date_naive();
                let next = day.succ_opt().and_then(|d| local_ts(d, NaiveTime::MIN)).unwrap_or(end);
                let until = end.min(next.max(at + 1));
                *days.entry(day).or_insert(0) += seconds(day, at, until);
                at = until;
            }
        }
        days
    }

    /// The week (Monday first) that `day` is in, counted.
    pub fn week(&self, day: NaiveDate) -> Week {
        Week::of(monday_of(day), &self.presence_by_day(), &self.bonus_by_day(), self.counts_from(day), &self.calendar)
    }

    /// The weeks before `before`'s with tracked time, newest first.
    pub fn history(&self, before: NaiveDate, limit: usize) -> Vec<Week> {
        let days = self.presence_by_day();
        let bonus = self.bonus_by_day();
        let this = monday_of(before);
        let mut mondays: Vec<NaiveDate> = days.keys().map(|d| monday_of(*d)).filter(|m| *m < this).collect();
        mondays.dedup();
        let since = self.counts_from(before);
        mondays.into_iter().rev().take(limit).map(|m| Week::of(m, &days, &bonus, since, &self.calendar)).collect()
    }

    /// The first day that asks for hours. Nothing set up yet: nothing has been missed either. The
    /// day tracking began counts only if it began in the morning (before [`FULL_DAY_BEFORE`]):
    /// begun in the afternoon, the hours before it are unknown.
    fn counts_from(&self, today: NaiveDate) -> Option<NaiveDate> {
        let Some(since) = self.since else { return self.networks.is_empty().then_some(today) };
        let first = self.sessions.first().and_then(|(start, _)| Local.timestamp_opt(*start, 0).single());
        let morning = first.is_some_and(|t| t.date_naive() == since && t.time() < FULL_DAY_BEFORE);
        Some(if morning { since } else { since.succ_opt().unwrap_or(since) })
    }
}

fn local_ts(day: NaiveDate, time: NaiveTime) -> Option<i64> {
    Local.from_local_datetime(&day.and_time(time)).earliest().map(|t| t.timestamp())
}

pub fn monday_of(day: NaiveDate) -> NaiveDate {
    day - Duration::days(day.weekday().num_days_from_monday() as i64)
}

pub fn is_workday(day: NaiveDate) -> bool {
    day.weekday().num_days_from_monday() < WORKDAYS
}

/// What counts of a day's presence: less the break, once the day runs past [`BREAK_AFTER`].
pub fn net(presence: i64) -> i64 {
    presence - (presence - BREAK_AFTER).clamp(0, BREAK)
}

/// The presence a day needs for `net` to count.
pub fn presence_for(net: i64) -> i64 {
    if net <= BREAK_AFTER { net } else { net + BREAK }
}

#[derive(Debug, Clone)]
pub struct Week {
    pub monday: NaiveDate,
    /// Monday to Sunday: (presence, net) seconds; net includes the bonus.
    pub days: [(i64, i64); 7],
    /// Workdays that ask for 8 hours: those from the day tracking began on.
    pub counted: [bool; 7],
    /// What of each day is off (absences, holidays), and why.
    pub off: [Option<Off>; 7],
}

impl Week {
    fn of(monday: NaiveDate, presence: &std::collections::BTreeMap<NaiveDate, i64>, bonus: &std::collections::BTreeMap<NaiveDate, i64>, since: Option<NaiveDate>, calendar: &Calendar) -> Week {
        let mut days = [(0, 0); 7];
        let mut counted = [false; 7];
        let mut off: [Option<Off>; 7] = Default::default();
        for i in 0..7 {
            let date = monday + Duration::days(i as i64);
            let p = presence.get(&date).copied().unwrap_or(0);
            days[i] = (p, net(p) + bonus.get(&date).copied().unwrap_or(0));
            counted[i] = calendar.works(date) && since.is_none_or(|s| date >= s);
            off[i] = calendar.off.get(&date).cloned();
        }
        Week { monday, days, counted, off }
    }

    /// How much of day `i` asks for work: 1 for a whole workday, less what is off.
    pub fn capacity(&self, i: usize) -> f64 {
        if self.counted[i] { 1. - self.off[i].as_ref().map_or(0., |o| o.part) } else { 0. }
    }

    /// What day `i` asks for, at 8 hours a whole day.
    pub fn day_target(&self, i: usize) -> i64 {
        (DAY_TARGET as f64 * self.capacity(i)).round() as i64
    }

    /// Net seconds the week asks for: 8 hours a workday, less days off and days before tracking.
    pub fn target(&self) -> i64 {
        (0..7).map(|i| self.day_target(i)).sum()
    }

    pub fn worked(&self) -> i64 {
        self.days.iter().map(|d| d.1).sum()
    }

    pub fn day(&self, i: usize) -> NaiveDate {
        self.monday + Duration::days(i as i64)
    }

    /// ISO week number ("KW").
    pub fn number(&self) -> u32 {
        self.monday.iso_week().week()
    }

    pub fn done(&self) -> bool {
        self.worked() >= self.target()
    }

    /// How the week stands on `today` (a day of this week).
    pub fn plan(&self, today: NaiveDate) -> Plan {
        let t = (today - self.monday).num_days().clamp(0, 6) as usize;
        let before: i64 = self.days[..t].iter().map(|d| d.1).sum();
        let asked_before: i64 = (0..t).map(|i| self.day_target(i)).sum();
        let workdays_left = (t..7).filter(|&i| self.capacity(i) > 0.).count() as i64;
        let capacity_left: f64 = (t..7).map(|i| self.capacity(i)).sum();
        let (today_presence, today_net) = self.days[t];
        let worked = self.worked();
        let target = self.target();
        // What today and the days after it should bring, spread over them (a half day gets half).
        let open = (target - before).max(0);
        let per_day = if capacity_left > 0. { (open as f64 / capacity_left / 60.).ceil() as i64 * 60 } else { 0 };
        let today_target = (per_day as f64 * self.capacity(t)).round() as i64;
        // The days after today: what's open once today brings its share, or more if it already did.
        let capacity_after: f64 = (t + 1..7).map(|i| self.capacity(i)).sum();
        let open_after = (open - today_net.max(today_target)).max(0);
        let after_per_day = if capacity_after > 0. { (open_after as f64 / capacity_after / 60.).ceil() as i64 * 60 } else { 0 };
        Plan {
            worked,
            target,
            remaining: (target - worked).max(0),
            over: (worked - target).max(0),
            balance: before - asked_before + (today_net - self.day_target(t)).max(0),
            per_day,
            workdays_left,
            after_per_day,
            workdays_after: (t + 1..7).filter(|&i| self.capacity(i) > 0.).count() as i64,
            today_target,
            today_net,
            today_left: (today_target - today_net).max(0),
            // shortcut: assumes the rest of today is outside the bonus window, so "leave at" runs late at night.
            today_presence_left: (presence_for((today_target - (today_net - net(today_presence))).max(0)) - today_presence).max(0),
        }
    }
}

/// The week as it stands today, and what is left of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub worked: i64,
    /// What the week asks for (see [`Week::target`]).
    pub target: i64,
    /// Short of [`WEEK_TARGET`] (0 once reached).
    pub remaining: i64,
    /// Worked on top of [`WEEK_TARGET`].
    pub over: i64,
    /// Ahead (+) or behind (−) 8 hours a day, over the workdays before today, plus what today
    /// already brought on top of its 8 (a short today isn't behind yet: it isn't over).
    pub balance: i64,
    /// Net hours each workday from today on needs, for the week to come to 40.
    pub per_day: i64,
    pub workdays_left: i64,
    /// Net hours each workday after today needs, counting what today already brought.
    pub after_per_day: i64,
    pub workdays_after: i64,
    /// Today's share, what it has, what's left (net), and the presence that takes (with the break).
    pub today_target: i64,
    pub today_net: i64,
    pub today_left: i64,
    pub today_presence_left: i64,
}

impl Plan {
    /// When today's share is done, staying from `now` on.
    pub fn leave_at(&self, now: DateTime<Local>) -> Option<DateTime<Local>> {
        (self.today_left > 0).then(|| now + Duration::seconds(self.today_presence_left))
    }
}

/// "7h 45m", "45m", "0m".
pub fn hm(seconds: i64) -> String {
    let m = seconds.abs() / 60;
    let sign = if seconds < 0 { "−" } else { "" };
    match (m / 60, m % 60) {
        (0, m) => format!("{sign}{m}m"),
        (h, 0) => format!("{sign}{h}h"),
        (h, m) => format!("{sign}{h}h {m:02}m"),
    }
}

/// "+1h 30m", "−45m".
pub fn signed_hm(seconds: i64) -> String {
    if seconds > 0 { format!("+{}", hm(seconds)) } else { hm(seconds) }
}

pub fn weekday_short(day: NaiveDate) -> &'static str {
    match day.weekday() {
        Weekday::Mon => "Mon",
        Weekday::Tue => "Tue",
        Weekday::Wed => "Wed",
        Weekday::Thu => "Thu",
        Weekday::Fri => "Fri",
        Weekday::Sat => "Sat",
        Weekday::Sun => "Sun",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn week_with(net_hours: &[f64]) -> Week {
        let mut days = [(0, 0); 7];
        for (i, h) in net_hours.iter().enumerate() {
            let n = (h * 3600.) as i64;
            days[i] = (presence_for(n), n);
        }
        Week { monday: d(2026, 11, 23), days, counted: [true, true, true, true, true, false, false], off: Default::default() }
    }

    #[test]
    fn networks_parse_and_match() {
        let n = Cidr::parse("172.28.101.9/22").unwrap();
        assert_eq!(n.to_string(), "172.28.100.0/22");
        assert!(n.contains("172.28.103.255".parse().unwrap()));
        assert!(!n.contains("172.28.104.1".parse().unwrap()));
        assert_eq!(Cidr::parse("10.1.2.3").unwrap().to_string(), "10.1.2.3/32");
        assert!(Cidr::parse("10.1.2.3/33").is_none());
        assert!(Cidr::parse("nope").is_none());
        assert!(Cidr::parse("0.0.0.0/0").unwrap().contains("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn ifconfig_and_scutil_are_read() {
        let ifconfig = "lo0: flags=8049<UP>\n\tinet 127.0.0.1 netmask 0xff000000\nen0: flags=8863<UP>\n\tinet 172.28.100.37 netmask 0xfffffc00 broadcast 172.28.103.255\nutun4: flags=8051<UP>\n\tinet 10.242.41.10 --> 10.242.41.10 netmask 0xffffffff\n";
        let a = parse_ifconfig(ifconfig);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].network.to_string(), "172.28.100.0/22");
        assert_eq!(a[0].kind(), "Wi-Fi");
        assert_eq!(a[1].network.to_string(), "10.242.41.10/32");
        assert_eq!(a[1].kind(), "VPN");
        assert_eq!(routed_interfaces("x\nNetwork interfaces: utun4 en5 en0\n"), vec!["utun4", "en5", "en0"]);
        // Split-tunnel OpenVPN: only en0 is routed, the tunnel still counts; VM bridges don't.
        let split = parse_ifconfig("en0: flags=8863<UP>\n\tinet 192.168.1.19 netmask 0xffffff00\nbridge100: flags=8a63<UP>\n\tinet 192.168.139.3 netmask 0xfffffe00\nutun4: flags=8051<UP>\n\tinet 10.8.0.65 --> 10.8.0.1 netmask 0xffffe000\n");
        let used = in_use(split, &["en0".to_string()]);
        assert_eq!(used.iter().map(|a| a.interface.as_str()).collect::<Vec<_>>(), vec!["en0", "utun4"]);
        assert_eq!(used[1].network.to_string(), "10.8.0.0/19");
        assert_eq!(parse_idle("    |   \"HIDIdleTime\" = 125000000000\n"), Some(125));
    }

    #[test]
    fn the_break_counts_only_past_six_hours() {
        assert_eq!(net(5 * 3600), 5 * 3600);
        assert_eq!(net(6 * 3600 + 600), 6 * 3600);
        assert_eq!(net(8 * 3600 + 1800), 8 * 3600);
        assert_eq!(net(10 * 3600), 10 * 3600 - 1800);
        assert_eq!(presence_for(8 * 3600), 8 * 3600 + 1800);
        assert_eq!(presence_for(4 * 3600), 4 * 3600);
    }

    #[test]
    fn presence_extends_and_breaks_on_gaps_and_idle() {
        let mut w = WorkTime { networks: vec![Cidr::parse("172.28.100.0/22").unwrap()], ..Default::default() };
        assert!(w.extend(1000, 0, None));
        assert!(w.extend(1060, 0, None));
        assert_eq!(w.sessions, vec![(1000, 1060)]);
        // Slept: a new stretch.
        assert!(w.extend(5000, 0, None));
        assert_eq!(w.sessions.len(), 2);
        // Idle past the limit: counted up to the last input only.
        assert!(w.extend(5060, 0, None));
        assert!(!w.extend(5000 + IDLE_LIMIT + 600, IDLE_LIMIT + 600, None));
        assert_eq!(w.sessions[1], (5000, 5060));
    }

    #[test]
    fn samples_missed_while_awake_still_count() {
        let mut w = WorkTime::default();
        w.extend(1000, 0, None);
        // Display off, no samples for 9 minutes, no sleep: still one stretch.
        assert!(w.extend(1000 + 540, 0, None));
        assert_eq!(w.sessions, vec![(1000, 1540)]);
        // Off the work network in between: the gap doesn't count.
        w.away = true;
        assert!(w.extend(1540 + 600, 0, None));
        assert_eq!(w.sessions[1], (2140, 2140));
        // Slept 30 minutes on the work network (a meeting): still one stretch.
        assert!(w.extend(2140 + 1800, 0, Some(2140 + 1700)));
        assert_eq!(w.sessions[1], (2140, 3940));
        // Woke at 9000 after a long sleep, first sample at 9117: the stretch starts at the wake.
        assert!(w.extend(9117, 0, Some(9000)));
        assert_eq!(w.sessions[2], (9000, 9117));
    }

    #[test]
    fn a_day_spans_from_first_arrival_to_last_leave() {
        let day = d(2026, 11, 30);
        let at = |h, m| local_ts(day, NaiveTime::from_hms_opt(h, m, 0).unwrap()).unwrap();
        let w = WorkTime { sessions: vec![(at(10, 0), at(13, 19)), (at(13, 28), at(18, 20))], ..Default::default() };
        let (came, left) = w.day_span(day).unwrap();
        assert_eq!((came.format("%H:%M").to_string(), left.format("%H:%M").to_string()), ("10:00".into(), "18:20".into()));
        assert!(w.day_span(d(2026, 12, 1)).is_none());
    }

    #[test]
    fn a_day_can_be_corrected() {
        let day = d(2026, 11, 30);
        let at = |day: NaiveDate, h, m| local_ts(day, NaiveTime::from_hms_opt(h, m, 0).unwrap()).unwrap();
        let hm = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        // Sunday night into Monday, two stretches Monday, one Tuesday.
        let mut w = WorkTime { sessions: vec![(at(d(2026, 11, 29), 23, 0), at(day, 1, 0)), (at(day, 10, 0), at(day, 12, 0)), (at(day, 13, 0), at(day, 17, 0)), (at(d(2026, 12, 1), 9, 0), at(d(2026, 12, 1), 10, 0))], ..Default::default() };
        // Came at 08:00 really: the end stays.
        assert!(w.set_day(day, hm(8, 0), None));
        assert_eq!(w.sessions, vec![(at(d(2026, 11, 29), 23, 0), at(day, 0, 0)), (at(day, 8, 0), at(day, 17, 0)), (at(d(2026, 12, 1), 9, 0), at(d(2026, 12, 1), 10, 0))]);
        assert!(w.set_day(day, hm(8, 30), Some(hm(16, 45))));
        assert_eq!(w.presence_by_day()[&day], 8 * 3600 + 15 * 60);
        assert!(!w.set_day(day, hm(17, 0), Some(hm(9, 0))));
        // Gaps: fill one, then the rest of the day; the day before and after stay apart.
        w.sessions = vec![(at(d(2026, 11, 29), 23, 0), at(day, 0, 0)), (at(day, 10, 0), at(day, 12, 0)), (at(day, 12, 10), at(day, 14, 0)), (at(day, 14, 20), at(day, 18, 0)), (at(d(2026, 12, 1), 9, 0), at(d(2026, 12, 1), 10, 0))];
        assert!(w.fill_gaps(at(day, 12, 0), at(day, 12, 10)));
        assert_eq!(w.day_stretches(day), vec![(at(day, 10, 0), at(day, 14, 0)), (at(day, 14, 20), at(day, 18, 0))]);
        assert!(w.fill_gaps(at(day, 10, 0), at(day, 18, 0)));
        assert_eq!(w.sessions.len(), 3);
        assert_eq!(w.day_stretches(day), vec![(at(day, 10, 0), at(day, 18, 0))]);
        assert!(!w.fill_gaps(at(day, 10, 0), at(day, 18, 0)));
        assert_eq!(parse_span("08:15-17:30"), Some((hm(8, 15), Some(hm(17, 30)))));
        assert_eq!(parse_span(" 8:15 – "), Some((hm(8, 15), None)));
        assert_eq!(parse_span("08:15"), Some((hm(8, 15), None)));
        assert_eq!(parse_span("soon"), None);
    }

    #[test]
    fn night_hours_count_double() {
        let day = d(2026, 11, 30);
        let at = |day: NaiveDate, h, m| local_ts(day, NaiveTime::from_hms_opt(h, m, 0).unwrap()).unwrap();
        // 18:00 to 01:00: 4h of it are in 20:00-08:00 on Monday, 1h on Tuesday.
        let mut w = WorkTime { sessions: vec![(at(day, 18, 0), at(d(2026, 12, 1), 1, 0)), (at(d(2026, 12, 1), 7, 0), at(d(2026, 12, 1), 9, 0))], ..Default::default() };
        assert!(w.bonus_by_day().is_empty());
        w.bonus = parse_bonus("20:00-08:00");
        let bonus = w.bonus_by_day();
        assert_eq!(bonus[&day], 4 * 3600);
        assert_eq!(bonus[&d(2026, 12, 1)], 2 * 3600);
        assert_eq!(w.week(day).days[0], (6 * 3600, 6 * 3600 + 4 * 3600));
        // A window that doesn't wrap.
        w.bonus = parse_bonus("22:00 – 23:30");
        assert_eq!(w.bonus_by_day()[&day], 90 * 60);
        assert!(w.bonus_at(NaiveTime::from_hms_opt(23, 0, 0).unwrap()) && !w.bonus_at(NaiveTime::from_hms_opt(23, 30, 0).unwrap()));
        w.bonus = parse_bonus("20:00-08:00");
        assert!(w.bonus_at(NaiveTime::from_hms_opt(2, 0, 0).unwrap()) && !w.bonus_at(NaiveTime::from_hms_opt(12, 0, 0).unwrap()));
        // 02:00 is 6 of the 12 hours from 20:00 to 08:00 in.
        assert_eq!(w.bonus_progress(NaiveTime::from_hms_opt(2, 0, 0).unwrap()), Some((0.5, 6 * 3600)));
        assert_eq!(parse_bonus("8-20"), None);
        assert_eq!(parse_bonus("20:00-20:00"), None);
    }

    #[test]
    fn the_wake_time_is_read() {
        assert_eq!(parse_waketime("{ sec = 1796036513, usec = 699523 } Mon Nov 30 12:01:53 2026\n"), Some(1796036513));
        assert_eq!(parse_waketime(""), None);
    }

    #[test]
    fn a_long_monday_shortens_the_rest_of_the_week() {
        let w = week_with(&[10.]);
        let p = w.plan(d(2026, 11, 24));
        assert_eq!(p.balance, 2 * 3600);
        assert_eq!(p.per_day, 30 * 3600 / 4);
        assert_eq!(p.today_left, 30 * 3600 / 4);
        assert_eq!(p.today_presence_left, 30 * 3600 / 4 + BREAK);
        assert_eq!(p.after_per_day, p.per_day);
    }

    #[test]
    fn a_long_today_shortens_the_days_after_it() {
        // Monday 8h11m, today (Tuesday) 11h35m: 20h14m left for Wednesday to Friday.
        let w = week_with(&[8. + 11. / 60., 11. + 35. / 60.]);
        let p = w.plan(d(2026, 11, 24));
        assert_eq!(p.today_left, 0);
        assert_eq!(p.workdays_after, 3);
        // 20h14m / 3, rounded up to the minute: 6h45m.
        assert_eq!(p.after_per_day, 6 * 3600 + 45 * 60);
        assert_eq!(p.balance, 11 * 60 + 3 * 3600 + 35 * 60);
    }

    #[test]
    fn a_short_start_lengthens_the_rest() {
        let w = week_with(&[6., 6.]);
        let p = w.plan(d(2026, 11, 25));
        assert_eq!(p.balance, -4 * 3600);
        assert_eq!(p.per_day, 28 * 3600 / 3);
        assert!(!w.done());
    }

    #[test]
    fn forty_hours_is_done_and_more_is_over() {
        let w = week_with(&[9., 9., 9., 9., 6.]);
        let p = w.plan(d(2026, 11, 27));
        assert!(w.done());
        assert_eq!(p.over, 2 * 3600);
        assert_eq!(p.remaining, 0);
        // Friday needed only 4h after four 9h days.
        assert_eq!(p.today_target, 4 * 3600);
        assert_eq!(p.today_left, 0);
    }

    #[test]
    fn weekends_ask_for_nothing() {
        let w = week_with(&[8., 8., 8., 8., 7.]);
        let p = w.plan(d(2026, 11, 28));
        assert_eq!(p.workdays_left, 0);
        assert_eq!(p.today_target, 0);
        assert_eq!(p.remaining, 3600);
    }

    #[test]
    fn days_before_tracking_began_ask_for_nothing() {
        let mut w = week_with(&[0., 0., 0., 5.]);
        w.counted = [false, false, false, true, true, false, false];
        assert_eq!(w.target(), 16 * 3600);
        let p = w.plan(d(2026, 11, 26));
        assert_eq!(p.balance, 0);
        assert_eq!(p.today_target, 8 * 3600);
        assert_eq!(p.today_left, 3 * 3600);
        assert_eq!(p.remaining, 11 * 3600);
    }

    #[test]
    fn days_off_lower_the_target_and_the_plan() {
        let mut w = week_with(&[8.]);
        w.off[2] = Some(Off { part: 1., label: "Urlaub".into(), holiday: false });
        w.off[4] = Some(Off { part: 0.5, label: "Urlaub".into(), holiday: false });
        assert_eq!(w.target(), 28 * 3600);
        let p = w.plan(d(2026, 11, 24));
        // 20h left over Tuesday, Thursday and half a Friday.
        assert_eq!(p.per_day, 8 * 3600);
        assert_eq!(p.today_target, 8 * 3600);
        // Nothing worked Tuesday to Thursday: all 20 hours fall on the half Friday.
        let p = w.plan(d(2026, 11, 27));
        assert_eq!(p.today_target, 20 * 3600);
        assert_eq!(p.balance, 8 * 3600 - 24 * 3600);
    }

    #[test]
    fn working_days_and_days_off_come_from_the_calendar() {
        let mut c = Calendar { working_days: vec![(d(2025, 3, 1), vec![1, 2, 3, 4])], ..Default::default() };
        assert!(c.works(d(2026, 11, 26)));
        assert!(!c.works(d(2026, 11, 27)));
        assert!(is_workday(d(2026, 11, 27)));
        c.add(d(2026, 12, 25), Off { part: 1., label: "Weihnachten".into(), holiday: true });
        c.add(d(2026, 12, 25), Off { part: 1., label: "Urlaub".into(), holiday: false });
        assert_eq!(c.off[&d(2026, 12, 25)].part, 1.);
        assert_eq!(c.off[&d(2026, 12, 25)].label, "Weihnachten · Urlaub");
        assert_eq!(Calendar::from_json(&c.to_json()), c);
    }

    #[test]
    fn durations_read_well() {
        assert_eq!(hm(0), "0m");
        assert_eq!(hm(45 * 60), "45m");
        assert_eq!(hm(8 * 3600), "8h");
        assert_eq!(hm(7 * 3600 + 5 * 60), "7h 05m");
        assert_eq!(signed_hm(-90 * 60), "−1h 30m");
        assert_eq!(signed_hm(30 * 60), "+30m");
    }

    #[test]
    fn days_split_at_midnight() {
        let monday = d(2026, 11, 23);
        let late = local_ts(monday, NaiveTime::from_hms_opt(23, 0, 0).unwrap()).unwrap();
        let w = WorkTime { sessions: vec![(late, late + 2 * 3600)], ..Default::default() };
        let days = w.presence_by_day();
        assert_eq!(days[&monday], 3600);
        assert_eq!(days[&d(2026, 11, 24)], 3600);
        assert_eq!(w.history(d(2026, 12, 1), 5).len(), 1);
    }
}
