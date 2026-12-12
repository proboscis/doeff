//! The HTTP/1.1 of a lease request: one `POST` over a plain TCP connection to the coordinator, with the answer read back.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use super::LeaseError;

/// How long one request may take (connect, write and read each).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// The largest answer that is read.
const ANSWER_LIMIT: u64 = 1 << 20;

/// One `POST` of a lease request to the coordinator `host:port`: the status and the body of the answer. The lease `name` is put in the path as one
/// quoted segment.
pub(super) fn post_lease(host: &str, port: u16, name: &str, body: &str) -> Result<(u16, String), LeaseError> {
    let path = format!("/leases/{}", url_quote(name));
    let transport = |what: String| LeaseError::Transport(what);
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let addresses = (host, port).to_socket_addrs().map_err(|e| transport(format!("{host}:{port}: {e}")))?;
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
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).map_err(|e| transport(format!("write: {e}")))?;
    let mut raw = Vec::new();
    stream.take(ANSWER_LIMIT).read_to_end(&mut raw).map_err(|e| transport(format!("read: {e}")))?;
    read_http(&raw)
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

/// The body of a chunked answer put together (`None` when a chunk is cut short or its size is not hexadecimal).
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
