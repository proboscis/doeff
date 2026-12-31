//! The registry client of `--fetch`: one `GET /v2/<repository>/blobs/sha256:<digest>` over plain HTTP/1.1 (std only; no TLS stack, no async
//! runtime). The whole call — name lookup aside — is bound by the fetch's deadline: connecting, writing, and every read use the time left.
//! A redirect (301/302/303/307/308) is followed to a plain-http location, at most [`REDIRECTS`] times.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::fetch::{BlobRef, Blobs, FetchError};

/// How many redirects one fetch follows.
pub const REDIRECTS: usize = 3;
/// The longest answer head (status line and headers) that is read.
const HEAD_LIMIT: usize = 16 * 1024;

/// The registry over plain http.
pub struct HttpRegistry;

/// The part of the answer head the client acts on.
#[derive(Debug, PartialEq)]
struct Head {
    status: u16,
    content_length: Option<u64>,
    location: Option<String>,
    chunked: bool,
}

fn parse_head(text: &str) -> Result<Head, FetchError> {
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut words = status_line.split_whitespace();
    let status = match (words.next(), words.next().and_then(|code| code.parse::<u16>().ok())) {
        (Some(version), Some(code)) if version.starts_with("HTTP/1.") => code,
        _ => return Err(FetchError::Transport(format!("cannot read the registry's status line: {status_line:?}"))),
    };
    let mut head = Head { status, content_length: None, location: None, chunked: false };
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => {
                head.content_length = Some(value.parse().map_err(|_| FetchError::Transport(format!("cannot read content-length {value:?}")))?)
            }
            "location" => head.location = Some(value.to_string()),
            "transfer-encoding" => head.chunked = !value.eq_ignore_ascii_case("identity"),
            _ => {}
        }
    }
    Ok(head)
}

/// Where a redirect leads: an absolute `http://host[:port]/path` or a path on the same host.
fn redirected(location: &str, host: &str) -> Result<(String, String), FetchError> {
    if let Some(rest) = location.strip_prefix("http://") {
        let (target, path) = rest.split_once('/').map_or((rest, "/".to_string()), |(target, path)| (target, format!("/{path}")));
        return Ok((target.to_string(), path));
    }
    if location.starts_with('/') {
        return Ok((host.to_string(), location.to_string()));
    }
    Err(FetchError::Transport(format!("cannot follow the redirect to {location:?} (plain http or a path on the same host only)")))
}

fn left(deadline: Instant) -> Result<Duration, FetchError> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or(FetchError::TooSlow)
}

fn connected(target: &str, deadline: Instant) -> Result<TcpStream, FetchError> {
    let address = if target.contains(':') { target.to_string() } else { format!("{target}:80") };
    let addresses = address.to_socket_addrs().map_err(|e| FetchError::Transport(format!("cannot resolve {address}: {e}")))?;
    let mut last = format!("{address} has no address");
    for candidate in addresses {
        match TcpStream::connect_timeout(&candidate, left(deadline)?) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = format!("cannot connect to {address}: {e}"),
        }
    }
    Err(FetchError::Transport(last))
}

/// Reads up to the blank line that ends the head; the bytes read past it stay in the reader's buffer.
fn read_head(reader: &mut BufReader<TcpStream>) -> Result<Head, FetchError> {
    let mut text = Vec::new();
    loop {
        let mut line = Vec::new();
        let n = reader.read_until(b'\n', &mut line).map_err(|e| head_error(&e))?;
        if n == 0 {
            return Err(FetchError::Transport("the registry closed before it sent an answer head".into()));
        }
        text.extend_from_slice(&line);
        if text.len() > HEAD_LIMIT {
            return Err(FetchError::Transport("the registry's answer head is too long".into()));
        }
        if text.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    parse_head(&String::from_utf8_lossy(&text[..text.len() - 4]))
}

fn head_error(error: &io::Error) -> FetchError {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => FetchError::TooSlow,
        _ => FetchError::Transport(format!("cannot read the registry's answer: {error}")),
    }
}

/// A body reader that gives every read the time left until the deadline.
struct Timed {
    reader: BufReader<TcpStream>,
    deadline: Instant,
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
        let Some(remaining) = remaining else { return Err(io::ErrorKind::TimedOut.into()) };
        self.reader.get_ref().set_read_timeout(Some(remaining))?;
        self.reader.read(buffer)
    }
}

impl Blobs for HttpRegistry {
    fn open(&mut self, blob: &BlobRef, deadline: Instant) -> Result<(Option<u64>, Box<dyn Read>), FetchError> {
        let (mut target, mut path) = (blob.registry.clone(), blob.path());
        for _ in 0..=REDIRECTS {
            let mut stream = connected(&target, deadline)?;
            let io_error = |what: &str, e: io::Error| match e.kind() {
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => FetchError::TooSlow,
                _ => FetchError::Transport(format!("{what}: {e}")),
            };
            stream.set_write_timeout(Some(left(deadline)?)).map_err(|e| io_error("setting the write timeout", e))?;
            stream.set_read_timeout(Some(left(deadline)?)).map_err(|e| io_error("setting the read timeout", e))?;
            let request = format!("GET {path} HTTP/1.1\r\nHost: {target}\r\nAccept: */*\r\nConnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).map_err(|e| io_error("cannot send the request", e))?;
            let mut reader = BufReader::new(stream);
            let head = read_head(&mut reader)?;
            match head.status {
                200 if head.chunked => return Err(FetchError::Transport("the registry answered chunked (only answers with a length are accepted)".into())),
                200 => return Ok((head.content_length, Box::new(Timed { reader, deadline }))),
                301 | 302 | 303 | 307 | 308 => {
                    let location = head.location.ok_or_else(|| FetchError::Transport(format!("redirect {} has no Location", head.status)))?;
                    (target, path) = redirected(&location, &target)?;
                }
                status => return Err(FetchError::Transport(format!("the registry answered {status} for {path}"))),
            }
        }
        Err(FetchError::Transport(format!("more than {REDIRECTS} redirects")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fetch::{placed, FetchError, Limits, LIMITS};
    use crate::sha256::Sha256;
    use std::net::TcpListener;
    use std::thread;

    /// Serves each of the scripted answers to one connection in turn (reading the request head first) and returns the request lines it saw.
    fn serve(answers: Vec<Vec<u8>>) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let handle = thread::spawn(move || {
            let mut seen = Vec::new();
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                seen.push(first.trim_end().to_string());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" || line.is_empty() {
                        break;
                    }
                }
                let _ = stream.write_all(&answer);
            }
            seen
        });
        (address, handle)
    }

    fn ok(body: &[u8]) -> Vec<u8> {
        let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\n\r\n", body.len()).into_bytes();
        answer.extend_from_slice(body);
        answer
    }

    fn blob_at(address: &str, body: &[u8]) -> BlobRef {
        let mut digest = Sha256::new();
        digest.update(body);
        BlobRef::parse(&format!("{address}/jobs@sha256:{}", digest.hex())).unwrap()
    }

    fn store(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("doeff-watch-registry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A script: every kind of machine runs it, so these tests hold on Linux and on macOS alike.
    const PROGRAM: &[u8] = b"#!/bin/sh\n# a program from the wire\n";

    #[test]
    fn a_blob_is_fetched_over_http_and_placed() {
        let (address, server) = serve(vec![ok(PROGRAM)]);
        let blob = blob_at(&address, PROGRAM);
        let dir = store("get");
        let path = placed(&dir, &blob, &mut HttpRegistry, LIMITS).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), PROGRAM);
        assert_eq!(server.join().unwrap(), vec![format!("GET /v2/jobs/blobs/sha256:{} HTTP/1.1", blob.sha256)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_redirect_to_a_path_is_followed_and_a_loop_is_cut_off() {
        let redirect = b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /blobs/elsewhere\r\n\r\n".to_vec();
        let (address, server) = serve(vec![redirect.clone(), ok(PROGRAM)]);
        let dir = store("redirect");
        placed(&dir, &blob_at(&address, PROGRAM), &mut HttpRegistry, LIMITS).unwrap();
        assert_eq!(server.join().unwrap()[1], "GET /blobs/elsewhere HTTP/1.1");
        let _ = std::fs::remove_dir_all(&dir);

        let (address, server) = serve(vec![redirect; REDIRECTS + 1]);
        let dir = store("loop");
        let error = placed(&dir, &blob_at(&address, PROGRAM), &mut HttpRegistry, LIMITS).unwrap_err();
        assert!(matches!(error, FetchError::Transport(_)), "{error}");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_non_200_answer_and_a_redirect_to_https_are_failures() {
        let (address, server) = serve(vec![b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec()]);
        let dir = store("missing");
        let error = placed(&dir, &blob_at(&address, PROGRAM), &mut HttpRegistry, LIMITS).unwrap_err();
        assert!(matches!(error, FetchError::Transport(ref why) if why.contains("404")), "{error}");
        server.join().unwrap();
        let (address, server) = serve(vec![b"HTTP/1.1 302 Found\r\nLocation: https://elsewhere.example/blob\r\n\r\n".to_vec()]);
        let error = placed(&dir, &blob_at(&address, PROGRAM), &mut HttpRegistry, LIMITS).unwrap_err();
        assert!(matches!(error, FetchError::Transport(_)), "{error}");
        server.join().unwrap();
        assert!(!dir.exists() || std::fs::read_dir(&dir).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_announced_length_over_the_limit_is_refused_before_any_byte_is_stored() {
        let (address, server) = serve(vec![ok(PROGRAM)]);
        let dir = store("announced");
        let small = Limits { seconds: 30, bytes: 4 };
        let error = placed(&dir, &blob_at(&address, PROGRAM), &mut HttpRegistry, small).unwrap_err();
        assert!(matches!(error, FetchError::TooLarge), "{error}");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_registry_that_stops_answering_hits_the_time_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let silent = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            thread::sleep(Duration::from_secs(3));
            drop(stream);
        });
        let dir = store("silent");
        let started = Instant::now();
        let error = placed(&dir, &blob_at(&address, PROGRAM), &mut HttpRegistry, Limits { seconds: 1, bytes: 1024 }).unwrap_err();
        assert!(matches!(error, FetchError::TooSlow), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
        silent.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_registry_that_is_not_there_is_a_failure() {
        let address = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().to_string()
        };
        let dir = store("down");
        let error = placed(&dir, &blob_at(&address, PROGRAM), &mut HttpRegistry, LIMITS).unwrap_err();
        assert!(matches!(error, FetchError::Transport(_)), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_answer_head_is_read_for_its_status_length_and_location() {
        let head = parse_head("HTTP/1.1 307 Temporary Redirect\r\nLocation: /x\r\nContent-Length: 0").unwrap();
        assert_eq!(head, Head { status: 307, content_length: Some(0), location: Some("/x".into()), chunked: false });
        assert!(parse_head("garbage").is_err());
        assert!(parse_head("HTTP/1.1 200 OK\r\nContent-Length: many").is_err());
        assert!(parse_head("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked").unwrap().chunked);
    }
}
