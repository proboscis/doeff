//! The retirement hold: a named lease (`retirement-hold`) a retired process takes while it finishes the work it is running.
//!
//! A service that is replaced by a new generation is stopped once the new one is counted Ready, or once it has been retired for `retiredSeconds`.
//! A retired process that is still running work takes this lease (a holder is `<job>/<instance>`, a token is `<holder>/<number>`); while it holds it the
//! worker does not stop it at the lifetime limit. The lease expires by itself, so a process that stops or hangs loses it and the limit applies again.
//!
//! The lease is the coordinator's `POST /leases/<name>` with `{"op": claim|renew|release|drop, "token", "permits", "ttlMs"}`; its answer is
//! `{"ok", "reason", "ttlMs", "dropped"}` (all four fields). The coordinator judges with its own clock. The requests are plain HTTP/1.1 over `std`
//! ([`wire`]: the coordinator is inside the cluster, so no TLS and no async runtime — the same choice as the watcher's registry client).
//!
//! [`RetirementHold`] is a guard: it renews the lease every third of its time-to-live on its own thread and releases it when it is dropped. It never
//! pretends: when the coordinator says the lease is lost, or when no renewal got through before the time-to-live ended, [`RetirementHold::is_held`]
//! is false.

use std::fmt;
use std::time::Duration;

use serde_json::{json, Value};

mod hold;
mod wire;

pub use hold::RetirementHold;

/// The lease's name.
pub const RETIREMENT_HOLD: &str = "retirement-hold";
/// The number of holders the lease allows at once (one row for the whole job, far more than the retired processes of one job).
pub const RETIREMENT_HOLD_PERMITS: u32 = 1024;
/// The time-to-live a session asks for by default (what the workers' own lease sessions use).
pub const DEFAULT_TTL: Duration = Duration::from_secs(15);
/// The longest time-to-live the coordinator accepts for one claim or renewal.
pub const MAX_TTL: Duration = Duration::from_secs(600);

/// What a lease request can ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaseOp {
    Claim,
    Renew,
    Release,
    Drop,
}

impl LeaseOp {
    /// The word the coordinator knows the operation by.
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

impl LeaseError {
    /// The refusal of `op` that the coordinator's `answer` (with `ok` false) stands for.
    fn refusal_of(op: LeaseOp, answer: LeaseAnswer) -> LeaseError {
        LeaseError::Refused { op: op.word(), reason: answer.reason.unwrap_or_default() }
    }
}

impl fmt::Display for LeaseError {
    /// The sentence that names what went wrong with the lease request.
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
        let (code, answer) = wire::post_lease(&self.host, self.port, name, &body)?;
        if !(200..300).contains(&code) {
            return Err(LeaseError::Status { code, body: answer.chars().take(300).collect() });
        }
        read_answer(&answer)
    }

    /// Takes the retirement hold for `token`.
    pub fn claim(&self, token: &str, ttl: Duration) -> Result<(), LeaseError> {
        self.checked(LeaseOp::Claim, token, ttl)
    }

    /// One request on the retirement hold that is refused at once when the time-to-live is out of range and is an error when the coordinator says no.
    fn checked(&self, op: LeaseOp, token: &str, ttl: Duration) -> Result<(), LeaseError> {
        if ttl.is_zero() || ttl > MAX_TTL {
            return Err(LeaseError::Ttl(ttl));
        }
        let answer = self.request(RETIREMENT_HOLD, op, token, RETIREMENT_HOLD_PERMITS, ttl)?;
        if answer.ok {
            Ok(())
        } else {
            Err(LeaseError::refusal_of(op, answer))
        }
    }
}

/// The four-field answer read from the body of a response.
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

#[cfg(test)]
mod tests {
    use super::hold::{first_token, holder};
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::time::Instant;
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
        client.claim("job/1-a/1", Duration::from_secs(15)).unwrap();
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
        assert_eq!(client.claim("job/1-a/1", DEFAULT_TTL), Err(LeaseError::Refused { op: "claim", reason: "no room".to_string() }));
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
        assert!(matches!(client.claim("job/1-a/1", DEFAULT_TTL), Err(LeaseError::Transport(_))));
    }

    #[test]
    fn a_time_to_live_the_coordinator_would_refuse_is_refused_before_a_request_is_sent() {
        let client = LeaseClient::new("http://127.0.0.1:1").unwrap();
        for ttl in [Duration::ZERO, MAX_TTL + Duration::from_millis(1)] {
            assert_eq!(client.claim("job/1-a/1", ttl), Err(LeaseError::Ttl(ttl)));
        }
    }

    #[test]
    fn a_hold_renews_every_third_of_its_time_to_live_and_releases_when_dropped() {
        let (url, seen) = coordinator(|_, _| http("200 OK", OK));
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job", "1-a", Duration::from_millis(300)).unwrap();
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
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job", "1-a", Duration::from_secs(30)).unwrap();
        assert_eq!(hold.release(), Err(LeaseError::Refused { op: "release", reason: "lost".to_string() }));
    }

    #[test]
    fn a_hold_the_coordinator_says_is_lost_is_not_held_any_more() {
        let (url, _seen) = coordinator(|index, _| if index == 0 { http("200 OK", OK) } else { http("200 OK", r#"{"ok":false,"reason":"lost","ttlMs":300,"dropped":0}"#) });
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job", "1-a", Duration::from_millis(150)).unwrap();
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
        let hold = RetirementHold::acquire(LeaseClient::new(&url).unwrap(), "job", "1-a", Duration::from_millis(300)).unwrap();
        serving.join().unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while hold.is_held() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!hold.is_held());
    }
}
