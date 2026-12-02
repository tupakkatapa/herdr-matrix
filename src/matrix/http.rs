//! The transport: HTTP requests to the homeserver, and to services off it.

use std::fmt::Write as _;
use std::io::{self, Read, Seek, SeekFrom};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use ureq::http::{Request, Response};
use ureq::{AsSendBody, Body, SendBody};

use super::{DEFAULT_TIMEOUT, TRANSFER_TIMEOUT};
use crate::json::key_str;
use crate::{Error, Result};

/// The wait after a rate limit that names none, and the longest one
/// waited out
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(1);
const RATE_LIMIT_WAIT_MAX: Duration = Duration::from_secs(30);

/// What an upload reads, from the start again when it is sent again.
pub trait Source: Read + Seek {}

impl<T: Read + Seek> Source for T {}

pub trait Matrix {
    /// A request to `path` under `/_matrix/client/v3`, or under the root
    /// of the homeserver when it starts with `/_matrix/`.
    ///
    /// # Errors
    /// When the request fails.
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        query: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<Value>;
    /// Uploads the `len` bytes of `data`; their mxc URI.
    ///
    /// # Errors
    /// When the upload fails.
    fn upload(&mut self, data: &mut dyn Source, len: u64, content_type: &str) -> Result<String>;
    /// Writes a file of the homeserver to `out` as it comes.
    ///
    /// # Errors
    /// When the download or a write fails.
    fn download(&mut self, mxc: &str, out: &mut dyn io::Write) -> Result<()>;
    /// The size of the largest upload the homeserver takes, when it says.
    ///
    /// # Errors
    /// When the request fails.
    fn upload_limit(&mut self) -> Result<Option<u64>>;
    fn next_txn(&mut self) -> String;
}

pub struct Http {
    root: String,
    token: String,
    txn: u128,
    agent: ureq::Agent,
}

impl Http {
    #[must_use]
    pub fn new(homeserver: &str, token: &str) -> Self {
        Self {
            root: format!("{}/_matrix", homeserver.trim_end_matches('/')),
            token: token.to_owned(),
            txn: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis()),
            agent: agent(REDIRECTS),
        }
    }

    /// A request with a body of `len` bytes, else of the size `body` has.
    fn open<B: AsSendBody>(
        &self,
        method: &str,
        url: &str,
        content_type: Option<&str>,
        body: B,
        len: Option<u64>,
        timeout: Duration,
    ) -> Result<Response<Body>> {
        let mut request = Request::builder()
            .method(method)
            .uri(url)
            .header("Authorization", format!("Bearer {}", self.token));
        if let Some(kind) = content_type {
            request = request.header("Content-Type", kind);
        }
        if let Some(len) = len {
            request = request.header("Content-Length", len);
        }
        let request = request
            .body(body)
            .map_err(|err| Error::Setting(err.to_string()))?;
        let request = self
            .agent
            .configure_request(request)
            .timeout_global(Some(timeout))
            .build();
        checked(self.agent.run(request))
    }
}

/// A request; one the homeserver rate-limits is sent again once, after the
/// wait it asks for.
fn retried(mut send: impl FnMut() -> Result<Response<Body>>) -> Result<Response<Body>> {
    match send() {
        Err(err) => match retry_after(&err) {
            Some(wait) => {
                std::thread::sleep(wait);
                send()
            }
            None => Err(err),
        },
        ok => ok,
    }
}

/// The wait a rate-limited request asks for, when it is short enough to
/// wait out.
fn retry_after(err: &Error) -> Option<Duration> {
    let Error::Http {
        status: 429, body, ..
    } = err
    else {
        return None;
    };
    let asked = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("retry_after_ms")?.as_u64())
        .map_or(RATE_LIMIT_WAIT, Duration::from_millis);
    (asked <= RATE_LIMIT_WAIT_MAX).then_some(asked)
}

/// An HTTP client that leaves error statuses to `checked`, and follows
/// `redirects` redirects at most.
fn agent(redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(redirects)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into()
}

/// The redirects the client of the homeserver follows, as ureq does
const REDIRECTS: u32 = 10;

/// A response; an error status is an `Error::Http` with its body.
fn checked(response: Result<Response<Body>, ureq::Error>) -> Result<Response<Body>> {
    let mut response = response.map_err(|err| Error::Transport(err.to_string()))?;
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        let mut body = Vec::new();
        let _ = response.body_mut().as_reader().read_to_end(&mut body);
        let code = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|v| v.get("errcode")?.as_str().map(str::to_owned))
            .unwrap_or_else(|| status.canonical_reason().unwrap_or_default().to_owned());
        return Err(Error::Http {
            status: status.as_u16(),
            code,
            body,
        });
    }
    Ok(response)
}

fn json(mut response: Response<Body>) -> Result<Value> {
    Ok(serde_json::from_reader(response.body_mut().as_reader())?)
}

/// POSTs `body` to a service off the homeserver, without the token; its
/// answer. A redirect is not followed: the body holds a token.
///
/// # Errors
/// When the service cannot be reached, or answers with a redirect, an
/// error status or no JSON.
pub fn post_json(url: &str, body: &Value) -> Result<Value> {
    let request = Request::builder()
        .method("POST")
        .uri(url)
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .map_err(|err| Error::Setting(err.to_string()))?;
    let agent = agent(0);
    let request = agent
        .configure_request(request)
        .timeout_global(Some(DEFAULT_TIMEOUT))
        .build();
    match checked(agent.run(request)) {
        Ok(response) if response.status().is_redirection() => Err(Error::Tool(format!(
            "{url} answered {}, a redirect, which the bot does not follow",
            response.status().as_u16()
        ))),
        Ok(response) => json(response),
        Err(Error::Http { status, code, .. }) => {
            Err(Error::Tool(format!("{url} answered {status} {code}")))
        }
        Err(Error::Transport(why)) => Err(Error::Tool(format!("cannot reach {url}: {why}"))),
        Err(err) => Err(err),
    }
}

impl Matrix for Http {
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        query: &[(&str, &str)],
        timeout: Duration,
    ) -> Result<Value> {
        let mut url = match path.strip_prefix("/_matrix") {
            Some(rest) => format!("{}{rest}", self.root),
            None => format!("{}/client/v3{path}", self.root),
        };
        if !query.is_empty() {
            url.push('?');
            url.push_str(&urlencode(query));
        }
        let data = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
        json(retried(|| {
            self.open(
                method,
                &url,
                Some("application/json"),
                data.as_slice(),
                None,
                timeout,
            )
        })?)
    }

    fn upload(&mut self, data: &mut dyn Source, len: u64, content_type: &str) -> Result<String> {
        let url = format!("{}/media/v3/upload", self.root);
        let start = data.stream_position()?;
        let resp = json(retried(|| {
            data.seek(SeekFrom::Start(start))?;
            self.open(
                "POST",
                &url,
                Some(content_type),
                SendBody::from_reader(&mut *data),
                Some(len),
                TRANSFER_TIMEOUT,
            )
        })?)?;
        Ok(key_str(&resp, "content_uri")?.to_owned())
    }

    fn download(&mut self, mxc: &str, out: &mut dyn io::Write) -> Result<()> {
        let rest = mxc.strip_prefix("mxc://").unwrap_or(mxc);
        let (server, media) = rest.split_once('/').unwrap_or((rest, ""));
        let url = format!(
            "{}/client/v1/media/download/{}/{}",
            self.root,
            quote(server),
            quote(media)
        );
        let mut response =
            retried(|| self.open("GET", &url, None, &b""[..], None, TRANSFER_TIMEOUT))?;
        io::copy(&mut response.body_mut().as_reader(), out)?;
        Ok(())
    }

    fn upload_limit(&mut self) -> Result<Option<u64>> {
        let url = format!("{}/client/v1/media/config", self.root);
        let resp = json(retried(|| {
            self.open("GET", &url, None, &b""[..], None, DEFAULT_TIMEOUT)
        })?)?;
        Ok(resp.get("m.upload.size").and_then(Value::as_u64))
    }

    fn next_txn(&mut self) -> String {
        self.txn += 1;
        self.txn.to_string()
    }
}

/// A path segment, every reserved character escaped.
#[must_use]
pub fn quote(value: &str) -> String {
    escape(value, false)
}

fn escape(value: &str, plus: bool) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                out.push(char::from(b));
            }
            b' ' if plus => out.push('+'),
            b => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// A query string, as a form encodes it.
#[must_use]
pub fn urlencode(query: &[(&str, &str)]) -> String {
    query
        .iter()
        .map(|(k, v)| format!("{}={}", escape(k, true), escape(v, true)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'%' => {
                    out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).expect("hex"));
                    i += 3;
                }
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8(out).expect("UTF-8")
    }

    #[test]
    fn quoting_round_trips() {
        let atoms = [
            "a",
            "Z9",
            " ",
            "&",
            "=",
            "+",
            "%",
            "/",
            "?",
            "#",
            ":",
            "!",
            "\"",
            "{",
            "\u{e4}",
            "\u{1F600}",
            "_.~-",
        ];
        let mut seed: u64 = 11;
        for _ in 0..200 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let text: String = (0..8)
                .map(|k| {
                    atoms[usize::try_from((seed >> (k * 5)) % atoms.len() as u64).expect("small")]
                })
                .collect();
            for quoted in [quote(&text), urlencode(&[("k", &text)])[2..].to_owned()] {
                assert!(
                    quoted
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_.~%+-".contains(c)),
                    "{quoted}"
                );
                assert_eq!(decode(&quoted), text);
            }
        }
    }
}
