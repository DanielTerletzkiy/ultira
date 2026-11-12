use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::Value;

/// The provider turned the credentials down (401): asking again won't help, unlike after a rate
/// limit or an outage.
#[derive(Debug)]
pub struct Rejected(String);

impl std::fmt::Display for Rejected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .into()
}

pub fn basic(login: &str, secret: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{login}:{}", secret.trim())))
}

/// Sandboxed test runs (`ULTIRA_SANDBOX*`, see scripts/sandbox) never reach the internet: the
/// providers' APIs map to the sandbox's fake server, anything else to its Bitbucket Server stand-in.
#[cfg(feature = "sandbox")]
pub(crate) fn sandboxed(url: &str) -> std::borrow::Cow<'_, str> {
    let env = |name: &str| std::env::var(name).ok().map(|v| v.trim_end_matches('/').to_string());
    if std::env::var_os("ULTIRA_SANDBOX").is_none() || url.starts_with("http://127.0.0.1") {
        return url.into();
    }
    for (real, var) in [("https://api.bitbucket.org/2.0", "ULTIRA_SANDBOX_BITBUCKET"), ("https://api.github.com", "ULTIRA_SANDBOX_GITHUB")] {
        if let (Some(rest), Some(fake)) = (url.strip_prefix(real), env(var)) {
            return format!("{fake}{rest}").into();
        }
    }
    let path = url.split("://").nth(1).and_then(|rest| rest.find('/').map(|i| &rest[i..])).unwrap_or("/");
    format!("{}{path}", env("ULTIRA_SANDBOX_BITBUCKET_SERVER").unwrap_or_else(|| "http://127.0.0.1:9".into())).into()
}

#[cfg(not(feature = "sandbox"))]
pub(crate) fn sandboxed(url: &str) -> std::borrow::Cow<'_, str> {
    url.into()
}

pub fn get(agent: &ureq::Agent, url: &str, auth: &str) -> Result<Value> {
    let response = agent
        .get(sandboxed(url).as_ref())
        .header("Authorization", auth)
        .header("Accept", "application/json")
        .header("User-Agent", "ultira")
        .call()?;
    read(response)
}

pub fn post(agent: &ureq::Agent, url: &str, auth: &str, body: &Value) -> Result<Value> {
    let response = agent
        .post(sandboxed(url).as_ref())
        .header("Authorization", auth)
        .header("Accept", "application/json")
        .header("User-Agent", "ultira")
        .send_json(body)?;
    read(response)
}

pub fn put(agent: &ureq::Agent, url: &str, auth: &str, body: &Value) -> Result<Value> {
    let response = agent
        .put(sandboxed(url).as_ref())
        .header("Authorization", auth)
        .header("Accept", "application/json")
        .header("User-Agent", "ultira")
        .send_json(body)?;
    read(response)
}

/// Raw bytes (images), with optional auth. Fails on non-2xx.
pub fn get_bytes(agent: &ureq::Agent, url: &str, auth: Option<&str>) -> Result<Vec<u8>> {
    let mut request = agent.get(sandboxed(url).as_ref()).header("User-Agent", "ultira");
    if let Some(auth) = auth {
        request = request.header("Authorization", auth);
    }
    let mut response = request.call()?;
    let code = response.status().as_u16();
    if !(200..300).contains(&code) {
        bail!("HTTP {code}");
    }
    Ok(response.body_mut().with_config().limit(2 * 1024 * 1024).read_to_vec()?)
}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Value> {
    let code = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&code) {
        let detail = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| match (v["message"].as_str(), v["errors"][0]["message"].as_str()) {
                // GitHub: "Validation Failed", and what failed.
                (Some(summary), Some(what)) => Some(format!("{summary}: {what}")),
                _ => v["error"]["message"].as_str().or(v["message"].as_str()).or(v["errors"][0]["message"].as_str()).map(str::to_string),
            })
            .unwrap_or_else(|| text.chars().take(160).collect());
        match code {
            401 => return Err(Rejected("credentials rejected (401)".into()).into()),
            403 => bail!("no permission (403): {detail}"),
            404 => bail!("not found (404): {detail}"),
            429 => bail!("too many requests (429), the server is rate limiting Ultira for a while"),
            _ => bail!("HTTP {code}: {detail}"),
        }
    }
    Ok(if text.trim().is_empty() { Value::Null } else { serde_json::from_str(&text)? })
}

/// Percent-encodes a query parameter value.
pub fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
