//! Shipping the job's log lines as OTLP/HTTP logs (JSON) when the environment names a collector (line_stamp.py: job_log_plan, JobLogShipper,
//! record_json, logs_body; otlp_post.py: OtlpPoster). The reading thread only queues lines (bounded, overflow is dropped and counted); one
//! shipping thread batches and POSTs them. Only plain http is spoken (no TLS stack in this small process): an https collector is refused with a
//! reason line and the file still gets every line.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::cut::OutputCut;
use crate::helper::helper_thread;

const JOB_LOG_OTLP_VAR: &str = "DOEFF_JOB_LOG_OTLP";
const JOB_LOG_ATTRIBUTES_VAR: &str = "DOEFF_JOB_LOG_ATTRIBUTES";
const WORKER_NAME_VAR: &str = "DOEFF_WORKER_NAME";
const WORKER_JOB_VAR: &str = "DOEFF_WORKER_JOB";
const WORKER_ATTEMPT_VAR: &str = "DOEFF_WORKER_ATTEMPT";
const WORKER_INSTANCE_VAR: &str = "DOEFF_WORKER_INSTANCE";
const JOB_LOG_SERVICE: &str = "doeff.job-log";
const LOGS_PATH: &str = "/v1/logs";

/// Shipping limits (line_stamp.py ShipLimits — the shim's values).
#[derive(Clone, Copy, Debug)]
pub struct ShipLimits {
    pub queue_lines: usize,
    pub queue_bytes: usize,
    pub line_bytes: usize,
    pub batch_lines: usize,
    pub batch_bytes: usize,
    pub interval: Duration,
    pub post: Duration,
    pub end: Duration,
    pub pause: Duration,
}

pub const SHIP_LIMITS: ShipLimits = ShipLimits {
    queue_lines: 10_000,
    queue_bytes: 4 << 20,
    line_bytes: 4 << 10,
    batch_lines: 1_000,
    batch_bytes: 1 << 20,
    interval: Duration::from_secs(1),
    post: Duration::from_secs(5),
    end: Duration::from_millis(500),
    pause: Duration::from_secs(2),
};

/// Where (and whether) the lines are shipped.
#[derive(Debug, PartialEq)]
pub enum JobLogPlan {
    Target { endpoint: Endpoint, resource: Vec<(String, String)> },
    Off,
    Refused(String),
}

/// A plain-http collector endpoint.
#[derive(Debug, PartialEq, Clone)]
pub struct Endpoint {
    host: String,
    port: u16,
    path: String,
}

fn endpoint_of(url: &str) -> Result<Endpoint, String> {
    let bad = format!("{JOB_LOG_OTLP_VAR} が http か https の絶対の URL でない");
    let (scheme, rest) = url.split_once("://").ok_or_else(|| bad.clone())?;
    match scheme {
        "http" => {}
        "https" => return Err(format!("{JOB_LOG_OTLP_VAR} が https — native の見張りは http だけを送る")),
        _ => return Err(bad),
    }
    let (authority, path) = match rest.find(['/', '?']) {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    let authority = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.ends_with(']') || authority.starts_with('[') => {
            let port: u16 = port.parse().map_err(|_| bad.clone())?;
            (host, port)
        }
        _ => (authority, 80),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() || port == 0 {
        return Err(bad);
    }
    let path = if path.starts_with('?') { format!("/{path}") } else { path.to_string() };
    Ok(Endpoint { host: host.to_string(), port, path })
}

/// Reads DOEFF_JOB_LOG_ATTRIBUTES (`name=value` joined with `,`); empty items are skipped, an item without `=` or a name is refused by number.
fn extra_attributes(text: &str) -> Result<Vec<(String, String)>, String> {
    let items: Vec<&str> = text.split(',').map(str::trim).filter(|item| !item.is_empty()).collect();
    for (index, item) in items.iter().enumerate() {
        match item.split_once('=') {
            Some((name, _)) if !name.trim().is_empty() => {}
            _ => return Err(format!("{JOB_LOG_ATTRIBUTES_VAR} の {} 番目の項が `名=値` の形でない", index + 1)),
        }
    }
    Ok(items
        .iter()
        .filter_map(|item| item.split_once('='))
        .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        .collect())
}

/// Decides where the job's lines go from the environment (line_stamp.py job_log_plan).
pub fn job_log_plan(environ: &HashMap<String, String>) -> JobLogPlan {
    let base = environ.get(JOB_LOG_OTLP_VAR).map(|v| v.trim()).unwrap_or("");
    if base.is_empty() {
        return JobLogPlan::Off;
    }
    let endpoint = match endpoint_of(&format!("{}{LOGS_PATH}", base.trim_end_matches('/'))) {
        Ok(endpoint) => endpoint,
        Err(reason) => return JobLogPlan::Refused(reason),
    };
    let context = [WORKER_NAME_VAR, WORKER_JOB_VAR, WORKER_ATTEMPT_VAR, WORKER_INSTANCE_VAR];
    let missing: Vec<&str> = context.iter().copied().filter(|name| environ.get(*name).is_none_or(|v| v.is_empty())).collect();
    if !missing.is_empty() {
        return JobLogPlan::Refused(format!("job の文脈の環境変数が無い: {}", missing.join(",")));
    }
    let extra = match extra_attributes(environ.get(JOB_LOG_ATTRIBUTES_VAR).map(String::as_str).unwrap_or("")) {
        Ok(extra) => extra,
        Err(reason) => return JobLogPlan::Refused(reason),
    };
    let own = vec![
        ("service.name".to_string(), JOB_LOG_SERVICE.to_string()),
        ("doeff.worker".to_string(), environ[WORKER_NAME_VAR].clone()),
        ("doeff.job".to_string(), environ[WORKER_JOB_VAR].clone()),
        ("doeff.attempt".to_string(), environ[WORKER_ATTEMPT_VAR].clone()),
        ("doeff.instance".to_string(), environ[WORKER_INSTANCE_VAR].clone()),
    ];
    let mut resource: Vec<(String, String)> = extra.into_iter().filter(|(name, _)| !own.iter().any(|(owned, _)| owned == name)).collect();
    resource.extend(own);
    JobLogPlan::Target { endpoint, resource }
}

/// One line to ship: the wall clock of its first byte, its head up to line_bytes (no newline), and whether it was longer.
#[derive(Clone, Debug, PartialEq)]
struct OpenLine {
    at_ns: i128,
    head: Vec<u8>,
    cut: bool,
}

fn extended(mut line: OpenLine, piece: &[u8], line_bytes: usize) -> OpenLine {
    let room = line_bytes.saturating_sub(line.head.len());
    line.head.extend_from_slice(&piece[..piece.len().min(room)]);
    line.cut = line.cut || piece.len() > room;
    line
}

/// Cuts one read chunk into lines (line_stamp.py cut_lines): closed lines in order and the unterminated tail.
fn cut_lines(chunk: &[u8], open: Option<OpenLine>, at_ns: i128, line_bytes: usize) -> (Vec<OpenLine>, Option<OpenLine>) {
    let pieces: Vec<&[u8]> = chunk.split(|&b| b == b'\n').collect();
    let (tail, inner) = pieces.split_last().map(|(t, i)| (*t, i)).unwrap_or((&[][..], &[][..]));
    let fresh = || OpenLine { at_ns, head: Vec::new(), cut: false };
    if inner.is_empty() {
        let open = if tail.is_empty() { open } else { Some(extended(open.unwrap_or_else(fresh), tail, line_bytes)) };
        return (Vec::new(), open);
    }
    let mut closed = vec![extended(open.unwrap_or_else(fresh), inner[0], line_bytes)];
    closed.extend(inner[1..].iter().map(|piece| extended(fresh(), piece, line_bytes)));
    let open = if tail.is_empty() { None } else { Some(extended(fresh(), tail, line_bytes)) };
    (closed, open)
}

struct QueuedLine {
    number: u64,
    line: OpenLine,
}

fn json_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The longest prefix of `bytes` up to `limit` that ends on a UTF-8 character boundary (characters cut in the middle are dropped).
fn utf8_prefix(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn record_json(out: &mut String, item: &QueuedLine, dropped: u64, line_bytes: usize) {
    let head = &item.line.head;
    let raw = if head.ends_with(b"\r") && !item.line.cut { &head[..head.len() - 1] } else { &head[..] };
    let text = String::from_utf8_lossy(raw);
    let body = utf8_prefix(&text, line_bytes);
    let cut = item.line.cut || body.len() < text.len();
    out.push_str(&format!("{{\"timeUnixNano\":\"{}\",\"body\":{{\"stringValue\":", item.line.at_ns));
    json_string(out, body);
    out.push_str(&format!("}},\"attributes\":[{{\"key\":\"doeff.line\",\"value\":{{\"intValue\":\"{}\"}}}}", item.number));
    if cut {
        out.push_str(",{\"key\":\"doeff.cut\",\"value\":{\"boolValue\":true}}");
    }
    if dropped > 0 {
        out.push_str(&format!(",{{\"key\":\"doeff.dropped\",\"value\":{{\"intValue\":\"{dropped}\"}}}}"));
    }
    out.push_str("]}");
}

fn logs_body(resource: &[(String, String)], batch: &[QueuedLine], dropped: u64, line_bytes: usize) -> Vec<u8> {
    let mut out = String::from("{\"resourceLogs\":[{\"resource\":{\"attributes\":[");
    for (index, (key, value)) in resource.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"key\":");
        json_string(&mut out, key);
        out.push_str(",\"value\":{\"stringValue\":");
        json_string(&mut out, value);
        out.push_str("}}");
    }
    out.push_str(&format!("]}},\"scopeLogs\":[{{\"scope\":{{\"name\":\"{JOB_LOG_SERVICE}\"}},\"logRecords\":["));
    for (index, item) in batch.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        record_json(&mut out, item, dropped, line_bytes);
    }
    out.push_str("]}]}]}");
    out.into_bytes()
}

/// How one exchange with the collector failed.
#[derive(Debug, PartialEq)]
enum ExchangeError {
    /// The connection was closed or reset before the first byte of an answer.
    ClosedUnanswered,
    /// Anything else: no connection, a time limit, or an answer that broke off or cannot be read.
    Failed,
}

impl From<std::io::Error> for ExchangeError {
    fn from(_: std::io::Error) -> ExchangeError {
        ExchangeError::Failed
    }
}

/// Reads an error met before the first byte of an answer: ClosedUnanswered when the peer closed the connection, Failed otherwise (a time limit).
fn before_the_answer(error: std::io::Error) -> ExchangeError {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset, NotConnected};
    match error.kind() {
        BrokenPipe | ConnectionAborted | ConnectionReset | NotConnected => ExchangeError::ClosedUnanswered,
        _ => ExchangeError::Failed,
    }
}

/// Waits for the first bytes of an answer (empty = the peer closed). A signal that interrupts the wait is not an answer: a socket with a read
/// timeout answers EINTR even under SA_RESTART, so the wait goes on until `until`.
fn answer_started(reader: &mut impl BufRead, until: Instant) -> std::io::Result<&[u8]> {
    while let Err(error) = reader.fill_buf() {
        if error.kind() != std::io::ErrorKind::Interrupted || Instant::now() >= until {
            return Err(error);
        }
    }
    reader.fill_buf()
}

/// One kept-alive plain-http connection to the collector.
struct Poster {
    endpoint: Endpoint,
    stream: Option<TcpStream>,
}

impl Poster {
    fn connected(&mut self, timeout: Duration) -> std::io::Result<&mut TcpStream> {
        if self.stream.is_none() {
            let address = (self.endpoint.host.as_str(), self.endpoint.port)
                .to_socket_addrs()?
                .next()
                .ok_or_else(|| std::io::Error::other("送り先の名を引けない"))?;
            self.stream = Some(TcpStream::connect_timeout(&address, timeout)?);
        }
        let stream = self.stream.as_mut().ok_or_else(|| std::io::Error::other("接続が無い"))?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        Ok(stream)
    }

    /// Sends one body on the kept connection (opening it when there is none) and answers the status and whether the connection must be closed, or
    /// how the exchange failed.
    fn exchanged(&mut self, body: &[u8], timeout: Duration) -> Result<(u16, bool), ExchangeError> {
        let host = if self.endpoint.port == 80 { self.endpoint.host.clone() } else { format!("{}:{}", self.endpoint.host, self.endpoint.port) };
        let head = format!(
            "POST {} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            self.endpoint.path,
            body.len()
        );
        let stream = self.connected(timeout)?;
        stream.write_all(head.as_bytes()).map_err(before_the_answer)?;
        stream.write_all(body).map_err(before_the_answer)?;
        let mut reader = BufReader::new(&*stream);
        if answer_started(&mut reader, Instant::now() + timeout).map_err(before_the_answer)?.is_empty() {
            return Err(ExchangeError::ClosedUnanswered);
        }
        let mut status_line = String::new();
        reader.read_line(&mut status_line)?;
        let status: u16 =
            status_line.split_whitespace().nth(1).and_then(|word| word.parse().ok()).ok_or_else(|| std::io::Error::other("答えの行を読めない"))?;
        let mut length: Option<usize> = None;
        let mut chunked = false;
        let mut close = false;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                return Err(ExchangeError::Failed);
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
                match name.as_str() {
                    "content-length" => length = value.parse().ok(),
                    "transfer-encoding" => chunked = value.to_ascii_lowercase().contains("chunked"),
                    "connection" => close = value.eq_ignore_ascii_case("close"),
                    _ => {}
                }
            }
        }
        if chunked {
            loop {
                let mut size_line = String::new();
                reader.read_line(&mut size_line)?;
                let size = usize::from_str_radix(size_line.trim().split(';').next().unwrap_or(""), 16)
                    .map_err(|_| std::io::Error::other("chunk の大きさを読めない"))?;
                let mut chunk = vec![0u8; size + 2];
                reader.read_exact(&mut chunk)?;
                if size == 0 {
                    break;
                }
            }
        } else if let Some(length) = length {
            let mut rest = vec![0u8; length];
            reader.read_exact(&mut rest)?;
        } else {
            let mut rest = Vec::new();
            reader.read_to_end(&mut rest)?;
            close = true;
        }
        Ok((status, close))
    }

    /// POSTs one body within the timeout; answers whether the collector took it with 2xx. A failed connection is closed and opened again by the
    /// next POST.
    ///
    /// The collector closes a kept connection that stays idle (60 s) or when it is replaced, and the sender only learns that from the next POST.
    /// So a reused connection that closes before the first byte of an answer gets the same body once more on a new connection, in the time that
    /// is left. Nothing else is sent again.
    fn posted(&mut self, body: &[u8], timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let reused = self.stream.is_some();
        let mut exchange = self.exchanged(body, timeout);
        if reused && exchange == Err(ExchangeError::ClosedUnanswered) {
            self.stream = None;
            let left = until.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                exchange = self.exchanged(body, left);
            }
        }
        match exchange {
            Ok((status, close)) => {
                if close {
                    self.stream = None;
                }
                (200..300).contains(&status)
            }
            Err(_) => {
                self.stream = None;
                false
            }
        }
    }
}

/// The lines waiting to be shipped and their counts: the unterminated open line, the bounded queue and its bytes, the lines seen so far and the
/// lines dropped (overflow, failed posts, and what the end left behind). Every operation keeps queued_bytes equal to the bytes in the queue.
struct LineQueue {
    open: Option<OpenLine>,
    queue: VecDeque<QueuedLine>,
    seen: u64,
    dropped: u64,
    queued_bytes: usize,
}

impl LineQueue {
    /// An empty queue with nothing seen or dropped.
    fn new() -> LineQueue {
        LineQueue { open: None, queue: VecDeque::new(), seen: 0, dropped: 0, queued_bytes: 0 }
    }

    /// Queues the closed lines that fit within the limits and counts the rest as dropped.
    fn queued(&mut self, lines: Vec<OpenLine>, limits: &ShipLimits) {
        let total = lines.len() as u64;
        let mut kept = 0u64;
        for line in lines {
            let fits = self.queue.len() < limits.queue_lines && self.queued_bytes + line.head.len() <= limits.queue_bytes;
            if !fits {
                break;
            }
            kept += 1;
            self.queued_bytes += line.head.len();
            let number = self.seen + kept;
            self.queue.push_back(QueuedLine { number, line });
        }
        self.seen += total;
        self.dropped += total - kept;
    }

    /// Whether a batch is due before the gathering interval ends (the queue reached the batch size).
    fn batch_is_full(&self, limits: &ShipLimits) -> bool {
        self.queue.len() >= limits.batch_lines || self.queued_bytes >= limits.batch_bytes
    }

    /// Takes the next batch off the queue (at most batch_lines lines and batch_bytes bytes, at least one line).
    fn next_batch(&mut self, limits: &ShipLimits) -> Vec<QueuedLine> {
        let mut size = 0usize;
        let mut bytes = 0usize;
        for item in self.queue.iter().take(limits.batch_lines) {
            if size > 0 && bytes + item.line.head.len() > limits.batch_bytes {
                break;
            }
            bytes += item.line.head.len();
            size += 1;
        }
        self.queued_bytes -= bytes;
        self.queue.drain(..size).collect()
    }

    /// Counts the queue left at the end as dropped and empties it.
    fn dropped_at_end(&mut self) {
        self.dropped += self.queue.len() as u64;
        self.queue.clear();
        self.queued_bytes = 0;
    }
}

/// Where the shipping thread is: running with a batch of in_flight lines being posted (0 when none), ending by the deadline the end gave it,
/// finished with every line sent, or cut with unsent lines left behind (the deadline came or a post failed while ending).
#[derive(Clone, Copy)]
enum ShipPhase {
    Running { in_flight: usize },
    Ending { deadline: Instant, in_flight: usize },
    Finished,
    Cut { unsent: usize },
}

impl ShipPhase {
    /// The deadline the end set, while ending.
    fn deadline(self) -> Option<Instant> {
        match self {
            ShipPhase::Ending { deadline, .. } => Some(deadline),
            ShipPhase::Running { .. } | ShipPhase::Finished | ShipPhase::Cut { .. } => None,
        }
    }

    /// The same phase with in_flight lines being posted.
    fn posting(self, in_flight: usize) -> ShipPhase {
        match self {
            ShipPhase::Running { .. } => ShipPhase::Running { in_flight },
            ShipPhase::Ending { deadline, .. } => ShipPhase::Ending { deadline, in_flight },
            ShipPhase::Finished | ShipPhase::Cut { .. } => self,
        }
    }

    /// The end state of the shipping thread for the lines it leaves unsent.
    fn ended(unsent: usize) -> ShipPhase {
        if unsent == 0 { ShipPhase::Finished } else { ShipPhase::Cut { unsent } }
    }
}

/// The state the reading thread, the shipping thread and the end share under one lock.
struct ShipState {
    lines: LineQueue,
    phase: ShipPhase,
}

/// The shipper of one job's lines.
pub struct Shipper {
    endpoint: Endpoint,
    resource: Vec<(String, String)>,
    limits: ShipLimits,
    shared: Arc<(Mutex<ShipState>, Condvar)>,
}

/// Shipping of the job's lines: none, or one shipper.
pub enum Shipping {
    Off,
    On(Shipper),
}

impl Shipping {
    /// Makes the shipping from the plan; an unusable value is named on one stderr line (the job runs on, the file gets every line).
    pub fn of(plan: JobLogPlan, limits: ShipLimits) -> Shipping {
        match plan {
            JobLogPlan::Target { endpoint, resource } => Shipping::On(Shipper {
                endpoint,
                resource,
                limits,
                shared: Arc::new((
                    Mutex::new(ShipState { lines: LineQueue::new(), phase: ShipPhase::Running { in_flight: 0 } }),
                    Condvar::new(),
                )),
            }),
            JobLogPlan::Off => Shipping::Off,
            JobLogPlan::Refused(reason) => {
                eprintln!("line_stamp: job の log の行を送らない — {reason}(file には全部書く)");
                Shipping::Off
            }
        }
    }

    /// Takes one read chunk from the reading thread (never waits).
    pub fn take(&self, chunk: &[u8], at_ns: i128) {
        if let Shipping::On(shipper) = self {
            let (lock, ready) = &*shipper.shared;
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            let (closed, open) = cut_lines(chunk, state.lines.open.take(), at_ns, shipper.limits.line_bytes);
            state.lines.open = open;
            state.lines.queued(closed, &shipper.limits);
            ready.notify_all();
        }
    }

    /// Queues the unterminated last line as one line (the file side closes it with a newline too).
    pub fn finish(&self) {
        if let Shipping::On(shipper) = self {
            let (lock, ready) = &*shipper.shared;
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(last) = state.lines.open.take() {
                state.lines.queued(vec![last], &shipper.limits);
            }
            ready.notify_all();
        }
    }

    /// Starts the shipping thread.
    pub fn begin(&self) {
        if let Shipping::On(shipper) = self {
            let shared = Arc::clone(&shipper.shared);
            let endpoint = shipper.endpoint.clone();
            let resource = shipper.resource.clone();
            let limits = shipper.limits;
            let started = helper_thread("job-log-ship", 128 << 10, move || shipped(Poster { endpoint, stream: None }, &resource, limits, &shared));
            if let Err(error) = started {
                eprintln!("line_stamp: no shipping thread ({error}) -- the lines are not shipped (the file has every line)");
            }
        }
    }

    /// Answers the cut when the end limit stopped shipping (None when it finished), after the reader drained the pipe and the shipping thread
    /// was given at most that limit to send what is left.
    pub fn end(&self) -> Option<OutputCut> {
        if let Shipping::On(shipper) = self {
            let (lock, ready) = &*shipper.shared;
            let limit = Instant::now() + shipper.limits.end;
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            if let ShipPhase::Running { in_flight } = state.phase {
                state.phase = ShipPhase::Ending { deadline: limit, in_flight };
            }
            ready.notify_all();
            loop {
                let now = Instant::now();
                match state.phase {
                    ShipPhase::Finished => return None,
                    ShipPhase::Cut { unsent } => return Some(OutputCut::ShippingCut { limit: shipper.limits.end, unsent }),
                    // The collector is slow or down: the end does not wait past its limit.
                    ShipPhase::Running { in_flight } | ShipPhase::Ending { in_flight, .. } if now >= limit => {
                        return Some(OutputCut::ShippingCut { limit: shipper.limits.end, unsent: state.lines.queue.len() + in_flight });
                    }
                    ShipPhase::Running { .. } | ShipPhase::Ending { .. } => {
                        state = ready.wait_timeout(state, limit - now).unwrap_or_else(|p| p.into_inner()).0;
                    }
                }
            }
        }
        None
    }
}

fn shipped(mut poster: Poster, resource: &[(String, String)], limits: ShipLimits, shared: &(Mutex<ShipState>, Condvar)) {
    let (lock, ready) = shared;
    let mut failed_at_end = 0usize;
    loop {
        let (batch, timeout, dropped) = {
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            while state.lines.queue.is_empty() && state.phase.deadline().is_none() {
                state = ready.wait(state).unwrap_or_else(|p| p.into_inner());
            }
            let gather_until = Instant::now() + limits.interval;
            while state.phase.deadline().is_none() && !state.lines.batch_is_full(&limits) {
                let now = Instant::now();
                if now >= gather_until {
                    break;
                }
                state = ready.wait_timeout(state, gather_until - now).unwrap_or_else(|p| p.into_inner()).0;
            }
            let deadline = state.phase.deadline();
            let left = match deadline {
                None => Some(limits.post),
                Some(at) => at.checked_duration_since(Instant::now()).map(|d| d.min(limits.post)),
            };
            let left = match left {
                Some(left) if !left.is_zero() && !state.lines.queue.is_empty() => left,
                _ => break,
            };
            let batch = state.lines.next_batch(&limits);
            state.phase = state.phase.posting(batch.len());
            (batch, left, state.lines.dropped)
        };
        let body = logs_body(resource, &batch, dropped, limits.line_bytes);
        let posted = poster.posted(&body, timeout);
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
        state.phase = state.phase.posting(0);
        if posted {
            continue;
        }
        state.lines.dropped += batch.len() as u64;
        if let ShipPhase::Ending { .. } = state.phase {
            failed_at_end = batch.len();
            break;
        }
        let pause_until = Instant::now() + limits.pause;
        while state.phase.deadline().is_none() {
            let now = Instant::now();
            if now >= pause_until {
                break;
            }
            state = ready.wait_timeout(state, pause_until - now).unwrap_or_else(|p| p.into_inner()).0;
        }
    }
    let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
    let unsent = failed_at_end + state.lines.queue.len();
    state.lines.dropped_at_end();
    state.phase = ShipPhase::ended(unsent);
    ready.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    const CONTEXT: [(&str, &str); 4] =
        [("DOEFF_WORKER_NAME", "w"), ("DOEFF_WORKER_JOB", "j"), ("DOEFF_WORKER_ATTEMPT", "1"), ("DOEFF_WORKER_INSTANCE", "i")];

    #[test]
    fn the_plan_reads_the_collector_and_the_context() {
        assert_eq!(job_log_plan(&env(&[])), JobLogPlan::Off);
        let mut pairs = vec![("DOEFF_JOB_LOG_OTLP", "http://otel.example:4318/"), ("DOEFF_JOB_LOG_ATTRIBUTES", "team=a, doeff.job=x")];
        pairs.extend(CONTEXT);
        match job_log_plan(&env(&pairs)) {
            JobLogPlan::Target { endpoint, resource } => {
                assert_eq!(endpoint, Endpoint { host: "otel.example".into(), port: 4318, path: "/v1/logs".into() });
                assert_eq!(resource[0], ("team".to_string(), "a".to_string()));
                assert!(resource.contains(&("doeff.job".to_string(), "j".to_string())));
                assert!(!resource.contains(&("doeff.job".to_string(), "x".to_string())));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(job_log_plan(&env(&[("DOEFF_JOB_LOG_OTLP", "http://h")])), JobLogPlan::Refused(_)));
        let mut broken = vec![("DOEFF_JOB_LOG_OTLP", "http://h"), ("DOEFF_JOB_LOG_ATTRIBUTES", "a=1,b")];
        broken.extend(CONTEXT);
        assert!(matches!(job_log_plan(&env(&broken)), JobLogPlan::Refused(r) if r.contains("2 番目")));
        let mut secure = vec![("DOEFF_JOB_LOG_OTLP", "https://h")];
        secure.extend(CONTEXT);
        assert!(matches!(job_log_plan(&env(&secure)), JobLogPlan::Refused(_)));
    }

    #[test]
    fn chunks_are_cut_into_lines_keeping_the_first_byte_time() {
        let (closed, open) = cut_lines(b"ab", None, 1, 100);
        assert!(closed.is_empty());
        let (closed, open) = cut_lines(b"c\nde\nf", open, 2, 100);
        assert_eq!(closed.iter().map(|l| (l.at_ns, l.head.clone())).collect::<Vec<_>>(), vec![(1, b"abc".to_vec()), (2, b"de".to_vec())]);
        assert_eq!(open.map(|l| l.head), Some(b"f".to_vec()));
        let (closed, open) = cut_lines(b"0123456789\n", None, 3, 4);
        assert_eq!((closed[0].head.clone(), closed[0].cut, open), (b"0123".to_vec(), true, None));
    }

    #[test]
    fn the_body_is_otlp_json_with_marks() {
        let batch = vec![QueuedLine { number: 7, line: OpenLine { at_ns: 5, head: "é\"\r".as_bytes().to_vec(), cut: false } }];
        let body = String::from_utf8(logs_body(&[("k".into(), "v".into())], &batch, 2, 100)).unwrap();
        assert_eq!(
            body,
            "{\"resourceLogs\":[{\"resource\":{\"attributes\":[{\"key\":\"k\",\"value\":{\"stringValue\":\"v\"}}]},\"scopeLogs\":[{\"scope\":{\"name\":\"doeff.job-log\"},\"logRecords\":[{\"timeUnixNano\":\"5\",\"body\":{\"stringValue\":\"é\\\"\"},\"attributes\":[{\"key\":\"doeff.line\",\"value\":{\"intValue\":\"7\"}},{\"key\":\"doeff.dropped\",\"value\":{\"intValue\":\"2\"}}]}]}]}]}"
        );
    }

    /// What the test collector does with one request on a connection.
    #[derive(Clone, Copy)]
    enum Step {
        /// Reads the request and answers these bytes.
        Answer(&'static str),
        /// Reads the request and answers these bytes only after 100 ms.
        AnswerLate(&'static str),
        /// Reads the request and keeps silent until the sender gives up.
        Silent,
        /// Reads the request and closes the connection without an answer.
        CloseUnanswered,
    }

    const OK: Step = Step::Answer("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");

    /// Reads one request; answers its body, or None when the sender closed the connection.
    fn request_body(reader: &mut BufReader<TcpStream>) -> Option<String> {
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).ok()?;
        Some(String::from_utf8(body).unwrap())
    }

    /// A collector that serves one accepted connection per script (a connection is closed at the end of its script); the receiver tells
    /// (connection number, body) of every request it read.
    fn collector(scripts: Vec<Vec<Step>>) -> (Endpoint, std::sync::mpsc::Receiver<(usize, String)>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (told, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for (number, script) in scripts.into_iter().enumerate() {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                for step in script {
                    let Some(body) = request_body(&mut reader) else { break };
                    told.send((number, body)).unwrap();
                    match step {
                        Step::Answer(answer) => (&stream).write_all(answer.as_bytes()).unwrap(),
                        Step::AnswerLate(answer) => {
                            std::thread::sleep(Duration::from_millis(100));
                            (&stream).write_all(answer.as_bytes()).unwrap();
                        }
                        Step::Silent => {
                            let _ = reader.read(&mut [0u8; 1]);
                        }
                        Step::CloseUnanswered => break,
                    }
                }
            }
        });
        (Endpoint { host: "127.0.0.1".into(), port, path: "/v1/logs".into() }, requests)
    }

    const POST: Duration = Duration::from_secs(5);

    fn poster(endpoint: Endpoint) -> Poster {
        Poster { endpoint, stream: None }
    }

    /// Waits until the collector's close of the kept connection reached this side.
    fn closed_by_the_peer(poster: &Poster) {
        let stream = poster.stream.as_ref().unwrap();
        stream.set_read_timeout(Some(POST)).unwrap();
        assert_eq!(stream.peek(&mut [0u8; 1]).unwrap(), 0);
    }

    fn received(requests: &std::sync::mpsc::Receiver<(usize, String)>) -> Vec<(usize, String)> {
        requests.try_iter().collect()
    }

    fn told(rows: &[(usize, &str)]) -> Vec<(usize, String)> {
        rows.iter().map(|(number, body)| (*number, body.to_string())).collect()
    }

    #[test]
    fn posts_in_a_row_use_one_connection() {
        let (endpoint, requests) = collector(vec![vec![OK, OK, OK]]);
        let mut poster = poster(endpoint);
        for body in ["a", "b", "c"] {
            assert!(poster.posted(body.as_bytes(), POST));
        }
        assert_eq!(received(&requests), told(&[(0, "a"), (0, "b"), (0, "c")]));
    }

    #[test]
    fn signals_that_hit_the_wait_for_an_answer_do_not_lose_the_batch() {
        let (endpoint, requests) = collector(vec![vec![Step::AnswerLate("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")]]);
        let mut poster = poster(endpoint);
        assert!(crate::sys::storm::under_signals(|| poster.posted(b"a", POST)));
        assert_eq!(received(&requests), told(&[(0, "a")]));
    }

    #[test]
    fn a_batch_met_by_an_idle_closed_connection_is_sent_again_on_a_new_one() {
        let (endpoint, requests) = collector(vec![vec![OK], vec![OK]]);
        let mut poster = poster(endpoint);
        assert!(poster.posted(b"a", POST));
        closed_by_the_peer(&poster);
        assert!(poster.posted(b"b", POST));
        assert_eq!(received(&requests), told(&[(0, "a"), (1, "b")]));
    }

    #[test]
    fn a_batch_is_sent_again_at_most_once() {
        let (endpoint, requests) = collector(vec![vec![OK, Step::CloseUnanswered], vec![Step::CloseUnanswered], vec![OK]]);
        let mut poster = poster(endpoint);
        assert!(poster.posted(b"a", POST));
        assert!(!poster.posted(b"b", POST));
        assert_eq!(received(&requests), told(&[(0, "a"), (0, "b"), (1, "b")]));
        assert!(poster.posted(b"c", POST));
        assert_eq!(received(&requests), told(&[(2, "c")]));
    }

    #[test]
    fn a_new_connection_that_closes_unanswered_is_not_tried_again() {
        let (endpoint, requests) = collector(vec![vec![Step::CloseUnanswered], vec![OK]]);
        assert!(!poster(endpoint).posted(b"a", POST));
        assert_eq!(received(&requests), told(&[(0, "a")]));
    }

    #[test]
    fn an_answer_that_began_or_refused_is_not_sent_again() {
        for answer in ["H", "HTTP/1.1 200 OK\r\nContent-Le", "HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n"] {
            let (endpoint, requests) = collector(vec![vec![OK, Step::Answer(answer)], vec![OK]]);
            let mut poster = poster(endpoint);
            assert!(poster.posted(b"a", POST));
            assert!(!poster.posted(b"b", POST), "{answer}");
            assert_eq!(received(&requests), told(&[(0, "a"), (0, "b")]), "{answer}");
        }
    }

    #[test]
    fn a_silent_collector_is_not_sent_again_and_the_time_limit_holds() {
        let (endpoint, requests) = collector(vec![vec![OK, Step::Silent], vec![OK]]);
        let mut poster = poster(endpoint);
        assert!(poster.posted(b"a", POST));
        let started = Instant::now();
        assert!(!poster.posted(b"b", Duration::from_millis(300)));
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!(received(&requests), told(&[(0, "a"), (0, "b")]));
    }

    /// A running shipper to the endpoint that gathers for 1 ms (every other limit is the shim's).
    fn shipping_to(endpoint: Endpoint) -> Shipping {
        let limits = ShipLimits { interval: Duration::from_millis(1), ..SHIP_LIMITS };
        let shipping = Shipping::of(JobLogPlan::Target { endpoint, resource: Vec::new() }, limits);
        shipping.begin();
        shipping
    }

    #[test]
    fn a_failed_batch_is_counted_as_dropped_in_the_next_one() {
        let refused = Step::Answer("HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n");
        let (endpoint, requests) = collector(vec![vec![refused, OK]]);
        let shipping = shipping_to(endpoint);
        shipping.take(b"one\n", 1);
        assert!(!requests.recv_timeout(POST).unwrap().1.contains("doeff.dropped"));
        shipping.take(b"two\n", 2);
        let (_, second) = requests.recv_timeout(POST).unwrap();
        assert!(second.contains("two") && !second.contains("one"), "{second}");
        assert!(second.contains("{\"key\":\"doeff.dropped\",\"value\":{\"intValue\":\"1\"}}"), "{second}");
        assert_eq!(shipping.end(), None);
    }

    #[test]
    fn the_end_limit_cuts_a_silent_collector_on_a_reused_connection() {
        let (endpoint, requests) = collector(vec![vec![OK, Step::Silent]]);
        let shipping = shipping_to(endpoint);
        shipping.take(b"one\n", 1);
        requests.recv_timeout(POST).unwrap();
        shipping.take(b"two\n", 2);
        requests.recv_timeout(POST).unwrap();
        let started = Instant::now();
        assert_eq!(shipping.end(), Some(OutputCut::ShippingCut { limit: SHIP_LIMITS.end, unsent: 1 }));
        assert!(started.elapsed() < SHIP_LIMITS.end * 3, "{:?}", started.elapsed());
    }

    #[test]
    fn the_shipping_limits_are_the_shims() {
        let limits = SHIP_LIMITS;
        assert_eq!((limits.queue_lines, limits.queue_bytes, limits.batch_lines, limits.batch_bytes), (10_000, 4 << 20, 1_000, 1 << 20));
        assert_eq!((limits.post, limits.end, limits.pause), (Duration::from_secs(5), Duration::from_millis(500), Duration::from_secs(2)));
    }

    #[test]
    fn the_queue_drops_and_counts_what_does_not_fit() {
        let mut lines = LineQueue::new();
        let limits = ShipLimits { queue_lines: 2, ..SHIP_LIMITS };
        let line = |n: u8| OpenLine { at_ns: 0, head: vec![n], cut: false };
        lines.queued(vec![line(1), line(2), line(3)], &limits);
        assert_eq!((lines.seen, lines.dropped, lines.queue.len()), (3, 1, 2));
        assert_eq!(lines.queue.iter().map(|q| q.number).collect::<Vec<_>>(), vec![1, 2]);
    }
}
