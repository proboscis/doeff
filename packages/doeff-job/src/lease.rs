//! The retirement hold: a named lease (`retirement-hold`) a retired process takes while it finishes the work it is running.
//!
//! A service that is replaced by a new generation is stopped once the new one is counted Ready, or once it has been retired for `retiredSeconds`.
//! A retired process that is still running work takes this lease (a holder is `<job>/<instance>`, a token is `<holder>/<number>`); while it holds it the
//! worker does not stop it at the lifetime limit. The lease expires by itself, so a process that stops or hangs loses it and the limit applies again.
//!
//! The lease is the coordinator's `POST /leases/<name>` with `{"op": claim|renew|release|drop, "token", "permits", "ttlMs"}`; its answer is
//! `{"ok", "reason", "ttlMs", "dropped"}` (all four fields). The coordinator judges with its own clock. This module speaks plain HTTP/1.1 over `std`
//! (the coordinator is inside the cluster: no TLS, no async runtime — the same choice as the watcher's registry client).
//!
//! [`RetirementHold`] is a guard: it renews the lease every third of its time-to-live on its own thread and releases it when it is dropped. It never
//! pretends: when the coordinator says the lease is lost, or when no renewal got through before the time-to-live ended, [`RetirementHold::is_held`]
//! is false.

use std::fmt;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// The lease's name.
pub const RETIREMENT_HOLD: &str = "retirement-hold";
/// The number of holders the lease allows at once (one row for the whole job, far more than the retired processes of one job).
pub const RETIREMENT_HOLD_PERMITS: u32 = 1024;
/// The time-to-live a session asks for by default (what the workers' own lease sessions use).
pub const DEFAULT_TTL: Duration = Duration::from_secs(15);
/// The longest time-to-live the coordinator accepts for one claim or renewal.
pub const MAX_TTL: Duration = Duration::from_secs(600);
/// How long one request may take (connect, write and read each).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest answer that is read.
const ANSWER_LIMIT: u64 = 1 << 20;

/// The holder's name: `<job>/<instance>` (the worker drops a process's leases by this prefix when the process ends).
pub fn holder(job: &str, instance: &str) -> String {
    format!("{job}/{instance}")
}

/// The first token of a holder (`<holder>/1`).
pub fn first_token(holder: &str) -> String {
    format!("{holder}/1")
}

/// What a lease request can ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseOp {
    Claim,
    Renew,
    Release,
    Drop,
}

impl LeaseOp {
    fn word(self) -> &'static str {
        match self {
            LeaseOp::Claim => "claim",
            LeaseOp::Renew => "renew",
            LeaseOp::Release => "release",
            LeaseOp::Drop => "drop",
        }
    }
}

/// The coordinator's answer to one lease request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseAnswer {
    pub ok: bool,
    pub reason: Option<String>,
    pub ttl_ms: i64,
    pub dropped: i64,
}

/// Why a lease request did not give what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseError {
    /// The coordinator's URL is not `http://<host>[:<port>]`.
    Url(String),
    /// The time-to-live is not in `(0, MAX_TTL]`.
    Ttl(Duration),
    /// The request did not get through (connect, write, read, a malformed HTTP answer).
    Transport(String),
    /// The coordinator answered with a status that is not 2xx.
    Status { code: u16, body: String },
    /// The answer's body is not the four-field lease answer.
    Malformed(String),
    /// The coordinator said no: `ok` was false (`reason` as it gave it).
    Refused { op: &'static str, reason: String },
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LeaseError::Url(url) => write!(f, "the coordinator's URL {url:?} is not http://<host>[:<port>]"),
            LeaseError::Ttl(ttl) => write!(f, "the lease's time-to-live {ttl:?} is not in (0, {MAX_TTL:?}]"),
            LeaseError::Transport(what) => write!(f, "the coordinator could not be reached: {what}"),
            LeaseError::Status { code, body } => write!(f, "the coordinator answered {code}: {body}"),
            LeaseError::Malformed(what) => write!(f, "the coordinator's lease answer is malformed: {what}"),
            LeaseError::Refused { op, reason } => write!(f, "the coordinator refused {op}: {reason}"),
        }
    }
}

impl std::error::Error for LeaseError {}

/// The coordinator the lease requests go to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseClient {
    host: String,
    port: u16,
}

impl LeaseClient {
    /// Reads the coordinator's URL (`http://<host>[:<port>][/]`; a path, a query, `https` and an empty host are refused).
    pub fn new(coordinator: &str) -> Result<LeaseClient, LeaseError> {
        let bad = || LeaseError::Url(coordinator.to_string());
        let rest = coordinator.strip_prefix("http://").ok_or_else(bad)?;
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.is_empty() || authority.contains(['/', '?', '#', '@', ' ']) {
            return Err(bad());
        }
        let (host, port) = match authority.strip_prefix('[') {
            Some(inner) => {
                let (host, after) = inner.split_once(']').ok_or_else(bad)?;
                (host, after.strip_prefix(':'))
            }
            None => match authority.rsplit_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            },
        };
        let port = match port {
            Some(text) if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => text.parse().map_err(|_| bad())?,
            Some(_) => return Err(bad()),
            None => 80,
        };
        if host.is_empty() {
            return Err(bad());
        }
        Ok(LeaseClient { host: host.to_string(), port })
    }

    /// One lease request on the lease `name`. A non-2xx status and a body that is not the four-field answer are errors; `ok = false` is an answer.
    pub fn request(&self, name: &str, op: LeaseOp, token: &str, permits: u32, ttl: Duration) -> Result<LeaseAnswer, LeaseError> {
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        let body = json!({"op": op.word(), "token": token, "permits": permits, "ttlMs": ttl_ms}).to_string();
        let (code, answer) = self.post(&format!("/leases/{}", url_quote(name)), &body)?;
        if !(200..300).contains(&code) {
            return Err(LeaseError::Status { code, body: answer.chars().take(300).collect() });
        }
        read_answer(&answer)
    }

    /// Takes the retirement hold for `holder`'s first token.
    pub fn claim(&self, holder: &str, ttl: Duration) -> Result<(), LeaseError> {
        self.checked(LeaseOp::Claim, &first_token(holder), ttl)
    }

    fn checked(&self, op: LeaseOp, token: &str, ttl: Duration) -> Result<(), LeaseError> {
        if ttl.is_zero() || ttl > MAX_TTL {
            return Err(LeaseError::Ttl(ttl));
        }
        let answer = self.request(RETIREMENT_HOLD, op, token, RETIREMENT_HOLD_PERMITS, ttl)?;
        if answer.ok {
            Ok(())
        } else {
            Err(LeaseError::Refused { op: op.word(), reason: answer.reason.unwrap_or_default() })
        }
    }

    fn post(&self, path: &str, body: &str) -> Result<(u16, String), LeaseError> {
        let transport = |what: String| LeaseError::Transport(what);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let addresses = (self.host.as_str(), self.port).to_socket_addrs().map_err(|e| transport(format!("{}:{}: {e}", self.host, self.port)))?;
        let mut stream = None;
        let mut last = String::from("no address");
        for address in addresses {
            let left = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
            match TcpStream::connect_timeout(&address, left) {
                Ok(connected) => {
                    stream = Some(connected);
                    break;
                }
                Err(error) => last = format!("{address}: {error}"),
            }
        }
        let mut stream = stream.ok_or_else(|| transport(last))?;
        stream.set_read_timeout(Some(REQUEST_TIMEOUT)).map_err(|e| transport(e.to_string()))?;
        stream.set_write_timeout(Some(REQUEST_TIMEOUT)).map_err(|e| transport(e.to_string()))?;
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.host,
            self.port,
            body.len()
        );
        stream.write_all(request.as_bytes()).map_err(|e| transport(format!("write: {e}")))?;
        let mut raw = Vec::new();
        stream.take(ANSWER_LIMIT).read_to_end(&mut raw).map_err(|e| transport(format!("read: {e}")))?;
        read_http(&raw)
    }
}

/// Percent-encodes a path segment (everything but unreserved characters).
fn url_quote(text: &str) -> String {
    text.bytes()
        .map(|byte| if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") })
        .collect()
}

/// Splits an HTTP/1.x answer into its status and body (`Content-Length` and chunked bodies; otherwise everything after the head).
fn read_http(raw: &[u8]) -> Result<(u16, String), LeaseError> {
    let malformed = |what: &str| LeaseError::Transport(format!("the answer is not HTTP/1.x: {what}"));
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n").ok_or_else(|| malformed("no end of head"))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut lines = head.split("\r\n");
    let status = lines.next().unwrap_or_default();
    let mut words = status.split(' ');
    let code = match (words.next(), words.next().map(str::parse::<u16>)) {
        (Some(version), Some(Ok(code))) if version.starts_with("HTTP/1.") => code,
        _ => return Err(malformed(status)),
    };
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            match name.trim().to_ascii_lowercase().as_str() {
                "content-length" => length = value.trim().parse::<usize>().ok(),
                "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
                _ => {}
            }
        }
    }
    let body = &raw[split + 4..];
    let body = if chunked {
        unchunked(body).ok_or_else(|| malformed("chunked body"))?
    } else {
        length.map_or(body, |length| &body[..length.min(body.len())]).to_vec()
    };
    Ok((code, String::from_utf8_lossy(&body).into_owned()))
}

fn unchunked(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = rest.windows(2).position(|window| window == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&rest[..end]).ok()?.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[end + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

fn read_answer(text: &str) -> Result<LeaseAnswer, LeaseError> {
    let malformed = |what: String| LeaseError::Malformed(format!("{what} in {text:?}"));
    let value: Value = serde_json::from_str(text).map_err(|e| malformed(e.to_string()))?;
    let ok = value.get("ok").and_then(Value::as_bool).ok_or_else(|| malformed("ok is not a boolean".to_string()))?;
    let reason = match value.get("reason") {
        Some(Value::Null) => None,
        Some(Value::String(reason)) => Some(reason.clone()),
        _ => return Err(malformed("reason is not a string or null".to_string())),
    };
    let number = |name: &str| value.get(name).and_then(Value::as_i64).ok_or_else(|| malformed(format!("{name} is not an integer")));
    Ok(LeaseAnswer { ok, reason, ttl_ms: number("ttlMs")?, dropped: number("dropped")? })
}

struct HoldState {
    client: LeaseClient,
    token: String,
    ttl: Duration,
    lost: AtomicBool,
    stopped: Mutex<bool>,
    wake: Condvar,
}

/// A held retirement lease. It is renewed in the background and released when the guard is dropped (or by [`RetirementHold::release`]).
pub struct RetirementHold {
    state: Arc<HoldState>,
    renewing: Option<JoinHandle<()>>,
}

impl RetirementHold {
    /// Takes the lease for `holder` (`<job>/<instance>`) and starts renewing it every third of `ttl`. A refusal is an error: it is never retried here.
    pub fn acquire(client: LeaseClient, holder: &str, ttl: Duration) -> Result<RetirementHold, LeaseError> {
        let token = first_token(holder);
        client.checked(LeaseOp::Claim, &token, ttl)?;
        let state = Arc::new(HoldState { client, token, ttl, lost: AtomicBool::new(false), stopped: Mutex::new(false), wake: Condvar::new() });
        let background = Arc::clone(&state);
        let renewing = std::thread::Builder::new()
            .name("retirement-hold".to_string())
            .spawn(move || renew_until_stopped(&background))
            .map_err(|error| LeaseError::Transport(format!("starting the renewing thread: {error}")))?;
        Ok(RetirementHold { state, renewing: Some(renewing) })
    }

    /// Whether the lease is still held as far as this process knows: false once the coordinator said it was lost, or once the time-to-live ended
    /// without a renewal getting through.
    pub fn is_held(&self) -> bool {
        !self.state.lost.load(Ordering::SeqCst)
    }

    /// Releases the lease now and says whether the coordinator took it back (a hold that is dropped releases too, but cannot say).
    pub fn release(mut self) -> Result<(), LeaseError> {
        self.finish()
    }

    fn finish(&mut self) -> Result<(), LeaseError> {
        let Some(renewing) = self.renewing.take() else { return Ok(()) };
        *self.state.stopped.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        self.state.wake.notify_all();
        let _ = renewing.join();
        let state = &self.state;
        let answer = state.client.request(RETIREMENT_HOLD, LeaseOp::Release, &state.token, RETIREMENT_HOLD_PERMITS, Duration::ZERO)?;
        if answer.ok {
            Ok(())
        } else {
            Err(LeaseError::Refused { op: LeaseOp::Release.word(), reason: answer.reason.unwrap_or_default() })
        }
    }
}

impl Drop for RetirementHold {
    fn drop(&mut self) {
        // A failed release is not lost work: the lease ends at its time-to-live by itself.
        let _ = self.finish();
    }
}

fn renew_until_stopped(state: &HoldState) {
    let every = state.ttl / 3;
    let mut last_ok = Instant::now();
    loop {
        let stopped = state.stopped.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (stopped, _) = state.wake.wait_timeout_while(stopped, every, |stopped| !*stopped).unwrap_or_else(std::sync::PoisonError::into_inner);
        if *stopped {
            return;
        }
        drop(stopped);
        match state.client.request(RETIREMENT_HOLD, LeaseOp::Renew, &state.token, RETIREMENT_HOLD_PERMITS, state.ttl) {
            Ok(answer) if answer.ok => last_ok = Instant::now(),
            Ok(_) => {
                state.lost.store(true, Ordering::SeqCst);
                return;
            }
            Err(_) if last_ok.elapsed() >= state.ttl => {
                state.lost.store(true, Ordering::SeqCst);
                return;
            }
            Err(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::mpsc::{channel, Receiver};

    /// A coordinator that answers every request with `reply(request_index, body)` and reports `(request line, body)` of each.
    fn coordinator(reply: impl Fn(usize, &Value) -> String + Send + 'static) -> (String, Receiver<(String, Value)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            for (index, stream) in listener.incoming().enumerate() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                let answer = reply(index, &body);
                let _ = sender.send((request_line.trim().to_string(), body));
                stream.write_all(answer.as_bytes()).unwrap();
            }
        });
        (url, receiver)
    }

    fn http(status: &str, body: &str) -> String {
        format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }

    const OK: &str = r#"{"ok":true,"reason":null,"ttlMs":15000,"dropped":0}"#;

    #[test]
    fn the_holder_and_the_token_are_spelled_once() {
        assert_eq!(holder("toolset-sync", "3-0123456789ab"), "toolset-sync/3-0123456789ab");
        assert_eq!(first_token("toolset-sync/3-0123456789ab"), "toolset-sync/3-0123456789ab/1");
    }

    #[test]
    fn the_coordinators_url_is_http_host_and_an_optional_port() {
        assert_eq!(LeaseClient::new("http://coordinator:8080"), Ok(LeaseClient { host: "coordinator".to_string(), port: 8080 }));
        assert_eq!(LeaseClient::new("http://127.0.0.1/"), Ok(LeaseClient { host: "127.0.0.1".to_string(), port: 80 }));
        assert_eq!(LeaseClient::new("http://[::1]:9"), Ok(LeaseClient { host: "::1".to_string(), port: 9 }));
        for url in ["", "coordinator:8080", "https://c:1", "http://", "http://:80", "http://c:", "http://c:x", "http://c:99999", "http://c/path", "http://c?q", "http://u@c", "http://[::1"] {
            assert_eq!(LeaseClient::new(url), Err(LeaseError::Url(url.to_string())), "{url:?}");
        }
    }

    #[test]
    fn a_claim_is_a_post_to_the_lease_with_the_four_fields() {
        let (url, seen) = coordinator(|_, _| http("200 OK", OK));
        let client = LeaseClient::new(&url).unwrap();
        client.claim("job/1-a", Duration::from_secs(15)).unwrap();
        let (line, body) = seen.recv().unwrap();
        assert_eq!(line, "POST /leases/retirement-hold HTTP/1.1");
        assert_eq!(body, json!({"op": "claim", "token": "job/1-a/1", "permits": 1024, "ttlMs": 15000}));
    }

    #[test]
    fn the_answer_is_read_with_a_content_length_or_a_chunked_body_or_to_the_end() {
        let chunked = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{OK}\r\n0\r\n\r\n", OK.len());
        let bare = format!("HTTP/1.0 200 OK\r\n\r\n{OK}");
        for answer in [http("200 OK", OK), chunked, bare] {
            let (url, _seen) = coordinator(move |_, _| answer.clone());
            let got = LeaseClient::new(&url).unwrap().request("retirement-hold", LeaseOp::Claim, "t", 1, Duration::from_secs(1)).unwrap();
            assert_eq!(got, LeaseAnswer { ok: true, reason: None, ttl_ms: 15000, dropped: 0 });
        }
    }

    #[test]
    fn a_no_from_the_coordinator_is_an_answer_and_a_refusal_for_a_claim() {
        let (url, _seen) = coordinator(|_, _| http("200 OK", r#"{"ok":false,"reason":"no room","ttlMs":15000,"dropped":0}"#));
        let client = LeaseClient::new(&url).unwrap();
        assert_eq!(client.claim("job/1-a", DEFAULT_TTL), Err(LeaseError::Refused { op: "claim", reason: "no room".to_string() }));
    }

    #[test]
    fn a_bad_status_and_a_malformed_answer_name_what_came() {
        let (url, _seen) = coordinator(|index, _| match index {
            0 => http("400 Bad Request", "ttlMs must be above 0"),
            1 => http("200 OK", r#"{"ok":true}"#),
            2 => http("200 OK", "not json"),
            _ => "garbage".to_string(),
        });
        let client = LeaseClient::new(&url).unwrap();
        let ask = || client.request("retirement-hold", LeaseOp::Claim, "t", 1, Duration::from_secs(1));
        assert!(matches!(ask(), Err(LeaseError::Status { code: 400, .. })));
        assert!(matches!(ask(), Err(LeaseError::Malformed(what)) if what.contains("reason")));
        assert!(matches!(ask(), Err(LeaseError::Malformed(_))));
        assert!(matches!(ask(), Err(LeaseError::Transport(_))));
    }

    #[test]
    fn a_coordinator_that_is_not_there_is_a_transport_error() {
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let client = LeaseClient::new(&format!("http://{free}")).unwrap();
        assert!(matches!(client.claim("job/1-a", DEFAULT_TTL), Err(LeaseError::Transport(_))));
    }

    #[test]
    fn a_time_to_live_the_coordinator_would_refuse_is_refused_before_a_request_is_sent() {
        let client = LeaseClient::new("http://127.0.0.1:1").unwrap();
        for ttl in [Duration::ZERO, MAX_TTL + Duration::from_millis(1)] {
            assert_eq!(client.claim("job/1-a", ttl), Err(LeaseError::Ttl(ttl)));
        }
    }

    #[test]
    fn a_hold_renews_every_third_of_its_time_to_live_and_releases_when_dropped() {
        let (url, seen) = coordinator(|_, _| http("200 OK", OK));
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job/1-a", Duration::from_millis(300)).unwrap();
        std::thread::sleep(Duration::from_millis(450));
        assert!(hold.is_held());
        drop(hold);
        let ops: Vec<(String, String)> = seen.try_iter().map(|(_, body)| (body["op"].as_str().unwrap().to_string(), body["token"].as_str().unwrap().to_string())).collect();
        assert_eq!(ops.first(), Some(&("claim".to_string(), "job/1-a/1".to_string())));
        assert!(ops.iter().filter(|(op, _)| op == "renew").count() >= 2, "{ops:?}");
        assert_eq!(ops.last(), Some(&("release".to_string(), "job/1-a/1".to_string())));
        assert!(ops.iter().all(|(_, token)| token == "job/1-a/1"));
    }

    #[test]
    fn an_explicit_release_says_whether_the_coordinator_took_it_back() {
        let (url, _seen) = coordinator(|index, _| if index < 1 { http("200 OK", OK) } else { http("200 OK", r#"{"ok":false,"reason":"lost","ttlMs":0,"dropped":0}"#) });
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job/1-a", Duration::from_secs(30)).unwrap();
        assert_eq!(hold.release(), Err(LeaseError::Refused { op: "release", reason: "lost".to_string() }));
    }

    #[test]
    fn a_hold_the_coordinator_says_is_lost_is_not_held_any_more() {
        let (url, _seen) = coordinator(|index, _| if index == 0 { http("200 OK", OK) } else { http("200 OK", r#"{"ok":false,"reason":"lost","ttlMs":300,"dropped":0}"#) });
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job/1-a", Duration::from_millis(150)).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while hold.is_held() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!hold.is_held());
    }

    #[test]
    fn a_hold_whose_renewals_never_get_through_is_lost_when_the_time_to_live_ends() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let serving = std::thread::spawn(move || {
            // answers the claim, then goes away
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            stream.write_all(http("200 OK", OK).as_bytes()).unwrap();
        });
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job/1-a", Duration::from_millis(300)).unwrap();
        serving.join().unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while hold.is_held() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!hold.is_held());
    }
}
