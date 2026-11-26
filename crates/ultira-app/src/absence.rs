//! absence.io, read only: your working days, absences (vacation, sickness, …) and public holidays,
//! so the week's target leaves them out. Requests are signed with Hawk, from the API key (an id and
//! a key) made under Profile → Integrations. Ultira never writes to absence.io.

use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use base64::Engine;
use chrono::{NaiveDate, Utc};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::worktime::{Calendar, Off};

const HOST: &str = "app.absence.io";
/// Keychain accounts of the API key's two parts.
pub const SECRET_ID: &str = "absence-io-id";
pub const SECRET_KEY: &str = "absence-io-key";

pub struct Absence {
    agent: ureq::Agent,
    id: String,
    key: String,
}

/// You, as absence.io knows you.
#[derive(Debug, Clone)]
pub struct Me {
    pub id: String,
    pub name: String,
    /// From each date on, the weekdays you work (0 = Sunday).
    pub working_days: Vec<(NaiveDate, Vec<u32>)>,
}

impl Absence {
    pub fn new(id: &str, key: &str) -> Self {
        let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).build().into();
        Absence { agent, id: id.trim().to_string(), key: key.trim().to_string() }
    }

    /// The saved key, if there is one.
    pub fn saved() -> Option<Self> {
        let id = ultira_atlassian::load_secret(SECRET_ID)?;
        let key = ultira_atlassian::load_secret(SECRET_KEY)?;
        Some(Absence::new(&id, &key))
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        let url = format!("https://{HOST}{path}");
        let payload = body.map(|b| b.to_string());
        let auth = hawk_header(&self.id, &self.key, method, path, payload.as_deref(), Utc::now().timestamp(), &nonce());
        let request = |r: ureq::RequestBuilder<ureq::typestate::WithoutBody>| r.header("Authorization", &auth).header("Accept", "application/json").header("User-Agent", "ultira");
        let mut response = match payload {
            Some(payload) => self
                .agent
                .post(&url)
                .header("Authorization", &auth)
                .header("Accept", "application/json")
                .header("Content-Type", "application/json")
                .header("User-Agent", "ultira")
                .send(payload.as_bytes())?,
            None => request(self.agent.get(&url)).call()?,
        };
        let code = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        match code {
            200..=299 => serde_json::from_str(&text).context("absence.io sent something that isn't JSON"),
            401 => bail!("absence.io rejected the API key (401): check the key id and key"),
            403 => bail!("absence.io refused access (403)"),
            _ => bail!("absence.io returned {code}: {}", text.chars().take(200).collect::<String>()),
        }
    }

    /// Every row of a list query, page by page.
    fn list(&self, path: &str, filter: Value, relations: &[&str]) -> Result<Vec<Value>> {
        let mut rows = Vec::new();
        loop {
            let page = self.call("POST", path, Some(&json!({ "skip": rows.len(), "limit": 100, "filter": filter, "relations": relations })))?;
            let data = page["data"].as_array().cloned().unwrap_or_default();
            let total = page["totalCount"].as_u64().unwrap_or(0) as usize;
            let got = data.len();
            rows.extend(data);
            if got == 0 || rows.len() >= total {
                return Ok(rows);
            }
        }
    }

    /// The key's user: the key id is the user's id; failing that, the user with `email`.
    pub fn me(&self, email: Option<&str>) -> Result<Me> {
        let user = match self.call("GET", &format!("/api/v2/users/{}", self.id), None) {
            Ok(user) if user["_id"].is_string() => user,
            first => {
                let Some(email) = email else { return first.and_then(|_| bail!("absence.io has no user for this key")) };
                let found = self.list("/api/v2/users", json!({ "email": email }), &[])?;
                found.into_iter().next().with_context(|| format!("absence.io has no user with the email {email}"))?
            }
        };
        Ok(parse_me(&user))
    }

    /// Your absences and public holidays from `from` to `to` (inclusive).
    pub fn calendar(&self, me: &Me, from: NaiveDate, to: NaiveDate) -> Result<Calendar> {
        let absences = self.list(
            "/api/v2/absences",
            json!({ "assignedToId": me.id, "start": { "$lte": format!("{}T23:59:59.999Z", to) }, "end": { "$gte": format!("{}T00:00:00.000Z", from) } }),
            &["reasonId"],
        )?;
        let holidays = self.call("POST", "/api/v2/holidays/dates", Some(&json!({ "limit": 100, "filter": { "userId": me.id, "start": format!("{from}T00:00:00Z"), "end": format!("{to}T00:00:00Z") } })))?;
        let mut calendar = Calendar { working_days: me.working_days.clone(), ..Default::default() };
        for row in &holidays["data"].as_array().cloned().unwrap_or_default() {
            if let Some(day) = date(&row["date"]) {
                let part = if row["dayType"].as_i64().unwrap_or(0) == 0 { 1.0 } else { 0.5 };
                let name = row["name"].as_str().unwrap_or("Holiday").to_string();
                calendar.add(day, Off { part, label: name, holiday: true });
            }
        }
        for row in &absences {
            let reason = row["reason"]["name"].as_str().or_else(|| row["reasonId"]["name"].as_str()).unwrap_or("Absence").to_string();
            // Mobile work, home office, a business trip: away from the office, but working.
            let working = is_work_reason(&reason);
            for (day, part) in absence_days(row) {
                if day >= from && day <= to {
                    calendar.add(day, Off { part: if working { 0. } else { part }, label: reason.clone(), holiday: false });
                }
            }
        }
        Ok(calendar)
    }
}

/// Whether an absence reason is still work ("mobile Arbeit", "Homeoffice", "Dienstreise").
fn is_work_reason(name: &str) -> bool {
    let name = name.to_lowercase();
    ["mobil", "home office", "homeoffice", "home-office", "remote", "dienstreise", "business trip", "workation", "telearbeit"].iter().any(|w| name.contains(w))
}

fn parse_me(user: &Value) -> Me {
    let working_days = user["workingDays"]
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|e| Some((date(&e[0])?, e[1].as_array()?.iter().filter_map(|d| d.as_u64().map(|d| d as u32 % 7)).collect())))
                .collect()
        })
        .unwrap_or_default();
    Me {
        id: user["_id"].as_str().unwrap_or_default().to_string(),
        name: user["name"].as_str().unwrap_or_default().to_string(),
        working_days,
    }
}

/// `"2025-01-01T00:00:00.000Z"` or `"2025-01-01"` → the day it names.
fn date(value: &Value) -> Option<NaiveDate> {
    value.as_str()?.get(..10)?.parse().ok()
}

/// The days an absence covers, and how much of each. Its `days` list says it per day when it is
/// there (with half days); else every day from `start` up to `end` (an end at midnight is the
/// next day's start, so that day isn't covered).
fn absence_days(row: &Value) -> Vec<(NaiveDate, f64)> {
    let listed: Vec<(NaiveDate, f64)> = row["days"]
        .as_array()
        .map(|days| days.iter().filter_map(|d| Some((date(&d["date"])?, d["count"].as_f64().unwrap_or(1.0)))).filter(|(_, n)| *n > 0.).collect())
        .unwrap_or_default();
    if !listed.is_empty() {
        return listed.into_iter().map(|(d, n)| (d, n.min(1.))).collect();
    }
    let (Some(start), Some(end)) = (row["start"].as_str(), row["end"].as_str()) else { return Vec::new() };
    let (Some(first), Some(mut last)) = (date(&json!(start)), date(&json!(end))) else { return Vec::new() };
    if end.get(10..).is_some_and(|t| t.trim_start_matches('T').starts_with("00:00")) && last > first {
        last = last.pred_opt().unwrap_or(last);
    }
    first.iter_days().take_while(|d| *d <= last).map(|d| (d, 1.0)).collect()
}

fn nonce() -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mut hash = Sha256::new();
    hash.update(nanos.to_le_bytes());
    hash.update(std::process::id().to_le_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&hash.finalize()[..9])
}

/// Hawk's `Authorization` header for a request to `https://app.absence.io{path}`.
fn hawk_header(id: &str, key: &str, method: &str, path: &str, payload: Option<&str>, ts: i64, nonce: &str) -> String {
    let b64 = base64::engine::general_purpose::STANDARD;
    let hash = payload.map(|p| b64.encode(Sha256::digest(format!("hawk.1.payload\napplication/json\n{p}\n").as_bytes())));
    let normalized = format!("hawk.1.header\n{ts}\n{nonce}\n{method}\n{path}\n{HOST}\n443\n{}\n\n", hash.as_deref().unwrap_or(""));
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("HMAC takes any key length");
    mac.update(normalized.as_bytes());
    let mac = b64.encode(mac.finalize().into_bytes());
    match hash {
        Some(hash) => format!("Hawk id=\"{id}\", ts=\"{ts}\", nonce=\"{nonce}\", hash=\"{hash}\", mac=\"{mac}\""),
        None => format!("Hawk id=\"{id}\", ts=\"{ts}\", nonce=\"{nonce}\", mac=\"{mac}\""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hawk_matches_the_reference_implementation() {
        // Hawk's own test vector (hapijs/hawk, "generates a header"), with its host and port.
        let b64 = base64::engine::general_purpose::STANDARD;
        let normalized = "hawk.1.header\n1353832234\nj4h3g2\nGET\n/resource/1?b=1&a=2\nexample.com\n8000\n\nsome-app-ext-data\n";
        let mut mac = Hmac::<Sha256>::new_from_slice(b"werxhqb98rpaxn39848xrunpaw3489ruxnpa98w4rxn").unwrap();
        mac.update(normalized.as_bytes());
        assert_eq!(b64.encode(mac.finalize().into_bytes()), "6R4rV5iE+NPoym+WwjeHzjAGXUtLNIxmo1vpMofpLAE=");
        let payload = b64.encode(Sha256::digest(b"hawk.1.payload\ntext/plain\nThank you for flying Hawk\n"));
        assert_eq!(payload, "Yi9LfIIFRtBEPt74PVmbTF/xVAwPn7ub15ePICfgnuY=");
        let header = hawk_header("id1", "k", "POST", "/api/v2/absences", Some("{}"), 1, "n");
        assert!(header.starts_with("Hawk id=\"id1\", ts=\"1\", nonce=\"n\", hash=\""));
    }

    #[test]
    fn absences_cover_their_days() {
        let d = |s: &str| s.parse::<NaiveDate>().unwrap();
        let ranged = json!({ "start": "2026-11-23T00:00:00.000Z", "end": "2026-11-26T00:00:00.000Z" });
        assert_eq!(absence_days(&ranged), vec![(d("2026-11-23"), 1.), (d("2026-11-24"), 1.), (d("2026-11-25"), 1.)]);
        let inclusive = json!({ "start": "2016-10-01T00:00", "end": "2016-10-02T23:00" });
        assert_eq!(absence_days(&inclusive).len(), 2);
        let one = json!({ "start": "2026-11-23T00:00:00.000Z", "end": "2026-11-23T00:00:00.000Z" });
        assert_eq!(absence_days(&one), vec![(d("2026-11-23"), 1.)]);
        let listed = json!({ "start": "x", "end": "y", "days": [{ "date": "2026-11-23T00:00:00.000Z", "count": 0.5 }, { "date": "2026-11-24T00:00:00.000Z", "count": 0 }] });
        assert_eq!(absence_days(&listed), vec![(d("2026-11-23"), 0.5)]);
    }

    #[test]
    fn mobile_work_is_work() {
        assert!(is_work_reason("mobile Arbeit (ohne Freigabe)"));
        assert!(is_work_reason("Homeoffice"));
        assert!(is_work_reason("Dienstreise"));
        assert!(!is_work_reason("Urlaub"));
        assert!(!is_work_reason("Krankheit"));
        assert!(!is_work_reason("Zusatzurlaub flex"));
    }

    #[test]
    fn working_days_are_read() {
        let me = parse_me(&json!({ "_id": "u1", "name": "A B", "workingDays": [["1970-01-01T00:00:00Z", [1, 2, 3, 4, 5]], ["2025-03-01", [0, 1, 2, 3]]] }));
        assert_eq!(me.working_days.len(), 2);
        assert_eq!(me.working_days[1].1, vec![0, 1, 2, 3]);
    }
}
