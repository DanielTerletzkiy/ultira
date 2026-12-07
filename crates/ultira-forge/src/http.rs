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

/// Redirects keep the credentials while they stay on the same host: Bitbucket Cloud answers a
/// PR's `/diffstat` and `/diff` with a redirect to the repository's, and without the token there
/// a private repository answers 404 ("You may not have access to this repository").
/// Redirects keep the credentials while they stay on the same host: Bitbucket Cloud answers a
/// PR's `/diffstat` and `/diff` with a redirect to the repository's, and without the token there
/// a private repository answers 404 ("You may not have access to this repository").
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .redirect_auth_headers(ureq::config::RedirectAuthHeaders::SameHost)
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

fn headers<B>(request: ureq::RequestBuilder<B>, auth: &str) -> ureq::RequestBuilder<B> {
    request.header("Authorization", auth).header("Accept", "application/json").header("User-Agent", "ultira")
}

pub fn get(agent: &ureq::Agent, url: &str, auth: &str) -> Result<Value> {
    read(headers(agent.get(sandboxed(url).as_ref()), auth).call()?)
}

/// [`get`], plus the answer's `header`.
pub fn get_with_header(agent: &ureq::Agent, url: &str, auth: &str, header: &str) -> Result<(Value, Option<String>)> {
    let response = headers(agent.get(sandboxed(url).as_ref()), auth).call()?;
    let value = response.headers().get(header).and_then(|v| v.to_str().ok()).map(str::to_string);
    Ok((read(response)?, value))
}

pub fn post(agent: &ureq::Agent, url: &str, auth: &str, body: &Value) -> Result<Value> {
    read(headers(agent.post(sandboxed(url).as_ref()), auth).send_json(body)?)
}

pub fn put(agent: &ureq::Agent, url: &str, auth: &str, body: &Value) -> Result<Value> {
    read(headers(agent.put(sandboxed(url).as_ref()), auth).send_json(body)?)
}

/// One write to a provider, built apart from sending it so what each action asks for can be
/// tested.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub method: &'static str,
    pub url: String,
    /// `Null` sends no body.
    pub body: Value,
}

impl Call {
    pub fn post(url: String, body: Value) -> Self {
        Call { method: "POST", url, body }
    }

    pub fn put(url: String, body: Value) -> Self {
        Call { method: "PUT", url, body }
    }

    pub fn patch(url: String, body: Value) -> Self {
        Call { method: "PATCH", url, body }
    }

    pub fn delete(url: String) -> Self {
        Call { method: "DELETE", url, body: Value::Null }
    }

    pub fn send(&self, agent: &ureq::Agent, auth: &str) -> Result<Value> {
        let url = sandboxed(&self.url);
        let request = match self.method {
            "DELETE" => return read(headers(agent.delete(url.as_ref()), auth).call()?),
            "PUT" => agent.put(url.as_ref()),
            "PATCH" => agent.patch(url.as_ref()),
            _ => agent.post(url.as_ref()),
        };
        let request = headers(request, auth);
        read(if self.body.is_null() { request.send_empty()? } else { request.send_json(&self.body)? })
    }
}

/// A text answer (a diff), read up to `limit` bytes; `true` when it was longer and was cut there.
/// Redirects keep the credentials while they stay on the same host (Bitbucket Cloud's `/diff`
/// redirects to the repository's diff).
pub fn get_text(url: &str, auth: &str, limit: u64) -> Result<(String, bool)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .redirect_auth_headers(ureq::config::RedirectAuthHeaders::SameHost)
        .build()
        .into();
    let mut response = agent.get(sandboxed(url).as_ref()).header("Authorization", auth).header("Accept", "text/plain").header("User-Agent", "ultira").call()?;
    let code = response.status().as_u16();
    if !(200..300).contains(&code) {
        return read(response).map(|_| (String::new(), false));
    }
    let bytes = response.body_mut().with_config().limit(limit + 1).read_to_vec().or_else(|_| Ok::<_, anyhow::Error>(Vec::new()))?;
    let cut = bytes.len() as u64 > limit;
    let bytes = &bytes[..bytes.len().min(limit as usize)];
    // Cut on a line, never in the middle of one.
    let text = String::from_utf8_lossy(bytes);
    let text = if cut { text.rsplit_once('\n').map_or(String::new(), |(kept, _)| kept.to_string()) } else { text.into_owned() };
    Ok((text, cut))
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
            .and_then(|v| match (v["message"].as_str(), v["errors"][0]["message"].as_str().or(v["errors"][0].as_str())) {
                // GitHub: "Validation Failed", and what failed (an object or, for reviews, a sentence).
                (Some(summary), Some(what)) => Some(format!("{summary}: {what}")),
                _ => v["error"]["message"].as_str().or(v["message"].as_str()).or(v["errors"][0]["message"].as_str()).map(|message| {
                    // Bitbucket Cloud names what failed in `fields`: "1 failed merge check" says
                    // which with `{"merge_checks": ["2+ approvals"]}`.
                    let fields: Vec<&str> = v["error"]["fields"].as_object().into_iter().flatten().flat_map(|(_, f)| f.as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
                    if fields.is_empty() { message.to_string() } else { format!("{message}: {}", fields.join("; ")) }
                }),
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

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// Serves two requests: the first is redirected to `/target` on the same host, the second
    /// answers 200 only if it still carries the token (Bitbucket's private-repository 404 otherwise).
    fn redirecting_server() -> (String, std::thread::JoinHandle<Option<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let location = format!("{base}/target");
        let handle = std::thread::spawn(move || {
            let mut seen = None;
            for i in 0..2 {
                let (mut stream, _) = listener.accept().ok()?;
                let mut reader = BufReader::new(stream.try_clone().ok()?);
                let mut auth = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).ok()? == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("authorization:") {
                        auth = Some(value.trim().to_string());
                    }
                }
                let reply = if i == 0 {
                    format!("HTTP/1.1 302 Found\r\nConnection: close\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n")
                } else {
                    seen = auth.clone();
                    let (code, body) = if auth.is_some() { ("200 OK", r#"{"ok":true}"#) } else { ("404 Not Found", r#"{"type":"error","error":{"message":"You may not have access to this repository"}}"#) };
                    format!("HTTP/1.1 {code}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
                };
                stream.write_all(reply.as_bytes()).ok()?;
            }
            seen
        });
        (base, handle)
    }

    #[test]
    fn a_same_host_redirect_keeps_the_token() {
        let (base, server) = redirecting_server();
        let got = super::get(&super::agent(), &format!("{base}/start"), "Basic dG9rZW4=").expect("the redirected request is authorized");
        assert_eq!(got["ok"], true);
        assert_eq!(server.join().unwrap().as_deref(), Some("basic dg9rzw4="));
    }
}
