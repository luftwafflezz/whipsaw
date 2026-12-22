//! The web client everything shares.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);
/// Cover art scans can be large, but not this large.
const MAX_BODY: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// A web client. Any HTTP status is a response; an `Err` means there was none.
pub trait Http {
    fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Response, String>;
    fn post(&self, url: &str, form: &[(&str, &str)]) -> Result<Response, String>;
}

/// Percent-encode everything but letters, digits, `_.-~` and `safe`.
pub fn quote(text: &str, safe: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => char::from(b).to_string(),
            _ if safe.as_bytes().contains(&b) => char::from(b).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn with_query(url: &str, query: &[(&str, &str)]) -> String {
    let mut url = url.to_string();
    for (key, value) in query {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&format!("{key}={}", quote(value, "")));
    }
    url
}

pub struct Client {
    agent: ureq::Agent,
    last_request: Mutex<HashMap<String, Instant>>,
}

impl Default for Client {
    fn default() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(format!("whipsaw/{} ( https://github.com/luftwafflezz/whipsaw )", crate::VERSION))
            .tls_config(
                ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build(),
            )
            .build();
        Client { agent: config.new_agent(), last_request: Mutex::default() }
    }
}

/// Least time between two requests to a host.
fn interval(host: &str) -> Duration {
    match host {
        "itunes.apple.com" => Duration::from_secs(3),
        "musicbrainz.org" | "api.discogs.com" | "webservice.fanart.tv" | "ws.audioscrobbler.com" => {
            Duration::from_secs(1)
        }
        _ => Duration::ZERO,
    }
}

impl Client {
    /// Hold back requests to services that limit how often they may be asked.
    fn wait_for_turn(&self, url: &str) {
        let host = url.split("://").nth(1).unwrap_or(url).split(['/', '?', ':']).next().unwrap_or_default();
        let mut last_request = self.last_request.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = last_request.get(host) {
            std::thread::sleep(interval(host).saturating_sub(last.elapsed()));
        }
        last_request.insert(host.to_string(), Instant::now());
    }

    fn finish(response: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Response, String> {
        let mut response = response.map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let body =
            response.body_mut().with_config().limit(MAX_BODY).read_to_vec().map_err(|e| e.to_string())?;
        Ok(Response { status, body })
    }
}

impl Http for Client {
    fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Response, String> {
        self.wait_for_turn(url);
        Client::finish(self.agent.get(with_query(url, query)).call())
    }

    fn post(&self, url: &str, form: &[(&str, &str)]) -> Result<Response, String> {
        self.wait_for_turn(url);
        Client::finish(self.agent.post(url).send_form(form.iter().copied()))
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// Serves canned responses; anything else is a 404.
    pub struct FakeHttp {
        pages: Vec<(String, u16, Vec<u8>)>,
        pub requests: Mutex<Vec<String>>,
    }

    impl FakeHttp {
        pub fn new<U: Into<String>, B: Into<Vec<u8>>>(pages: impl IntoIterator<Item = (U, u16, B)>) -> Self {
            let pages =
                pages.into_iter().map(|(url, status, body)| (url.into(), status, body.into())).collect();
            FakeHttp { pages, requests: Mutex::default() }
        }

        fn answer(&self, request: String) -> Result<Response, String> {
            self.requests.lock().unwrap().push(request.clone());
            let page = self.pages.iter().find(|(url, ..)| *url == request);
            match page {
                Some((_, 0, _)) => Err("connection refused".to_string()),
                Some((_, status, body)) => Ok(Response { status: *status, body: body.clone() }),
                None => Ok(Response { status: 404, body: Vec::new() }),
            }
        }
    }

    impl Http for FakeHttp {
        fn get(&self, url: &str, query: &[(&str, &str)]) -> Result<Response, String> {
            self.answer(with_query(url, query))
        }

        fn post(&self, url: &str, form: &[(&str, &str)]) -> Result<Response, String> {
            self.answer(with_query(url, form))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn builds_urls() {
        assert_eq!(with_query("http://x/", &[("a", "b c&d"), ("e", "é")]), "http://x/?a=b%20c%26d&e=%C3%A9");
        assert_eq!(quote("HL-DT-ST:BD-RE  WH14/S", "/"), "HL-DT-ST%3ABD-RE%20%20WH14/S");
    }

    #[test]
    fn talks_to_a_real_server() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/page", server.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let (stream, _) = server.accept().unwrap();
            let mut lines = BufReader::new(&stream).lines().map(|l| l.unwrap());
            let request: Vec<String> = lines.by_ref().take_while(|l| !l.is_empty()).collect();
            (&stream)
                .write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 4\r\nConnection: close\r\n\r\nwait")
                .unwrap();
            request
        });
        std::env::set_var("NO_PROXY", "127.0.0.1");
        let response = Client::default().get(&url, &[("q", "x y")]).unwrap();
        assert_eq!(response, Response { status: 503, body: b"wait".to_vec() });
        let request = thread.join().unwrap();
        assert_eq!(request[0], "GET /page?q=x%20y HTTP/1.1");
        assert!(request.iter().any(|l| l.to_lowercase().starts_with("user-agent: whipsaw/")));
    }
}
