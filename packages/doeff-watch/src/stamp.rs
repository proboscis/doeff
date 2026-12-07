//! The wall-clock stamp put at the head of each line of the job's log (line_stamp.py: stamp_of and stamped).

use std::time::{SystemTime, UNIX_EPOCH};

/// Nanoseconds since the epoch on the wall clock.
pub fn now_ns() -> i128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as i128).unwrap_or(0)
}

/// The head put before a line: ISO 8601 with milliseconds and this process's UTC offset, then one space
/// (`2026-10-06T05:36:21.123+09:00 `) — the same as Python's `datetime.fromtimestamp(s, UTC).astimezone().isoformat(timespec="milliseconds")`.
pub fn stamp_of(at_ns: i128) -> Vec<u8> {
    let seconds = at_ns.div_euclid(1_000_000_000) as libc::time_t;
    let millis = (at_ns.rem_euclid(1_000_000_000) / 1_000_000) as u32;
    // SAFETY: localtime_r writes only into the tm we own; tm is plain data.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let filled = unsafe { !libc::localtime_r(&seconds, &mut tm).is_null() };
    if !filled {
        // SAFETY: as above, with gmtime_r (no zone data needed).
        unsafe { libc::gmtime_r(&seconds, &mut tm) };
        tm.tm_gmtoff = 0;
    }
    let offset = tm.tm_gmtoff;
    let sign = if offset < 0 { '-' } else { '+' };
    let absolute = offset.unsigned_abs();
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{}{:02}:{:02} ",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        millis,
        sign,
        absolute / 3600,
        (absolute % 3600) / 60
    )
    .into_bytes()
}

/// One read chunk with a stamp put at the head of every line (line_stamp.py: stamped). `line_start` = the previous chunk ended with a newline
/// (true for the first chunk). No stamp is put right after the last newline — it goes in when the next byte arrives. Answers the bytes and
/// whether the next chunk starts a line.
pub fn stamped(chunk: &[u8], line_start: bool, stamp: &[u8]) -> (Vec<u8>, bool) {
    if chunk.is_empty() {
        return (Vec::new(), line_start);
    }
    let closed = chunk.ends_with(b"\n");
    let body = if closed { &chunk[..chunk.len() - 1] } else { chunk };
    let mut out = Vec::with_capacity(chunk.len() + stamp.len() * 2);
    if line_start {
        out.extend_from_slice(stamp);
    }
    for &byte in body {
        out.push(byte);
        if byte == b'\n' {
            out.extend_from_slice(stamp);
        }
    }
    if closed {
        out.push(b'\n');
    }
    (out, closed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_head_gets_the_stamp_and_a_trailing_newline_waits() {
        let (out, start) = stamped(b"a\nb\n", true, b"S ");
        assert_eq!(out, b"S a\nS b\n");
        assert!(start);
        let (out, start) = stamped(b"c", true, b"S ");
        assert_eq!((out, start), (b"S c".to_vec(), false));
        let (out, start) = stamped(b"d\ne", false, b"S ");
        assert_eq!((out, start), (b"d\nS e".to_vec(), false));
    }

    #[test]
    fn the_stamp_has_milliseconds_and_an_offset() {
        let stamp = String::from_utf8(stamp_of(1_796_600_000_123_000_000)).unwrap();
        assert_eq!(stamp.len(), "2026-12-07T00:13:20.123+00:00 ".len(), "{stamp}");
        assert!(stamp.contains(".123"), "{stamp}");
        assert!(stamp.ends_with(' '));
    }
}
