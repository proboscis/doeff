//! Reading one line with a cap on what is held in memory.

use std::io::{self, BufRead};

/// How much of a line is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineLimit {
    /// The longest line handed on whole, in bytes with its newline.
    pub cap: usize,
    /// How many of the first bytes of a longer line are kept.
    pub kept_head: usize,
}

/// One line of output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// A line within the cap, with its newline (the last line can lack one).
    Whole(String),
    /// A line over the cap: its first bytes (the last character can be cut) and its size in bytes with its newline.
    Cut { head: String, size: usize },
}

impl Line {
    /// The text that was kept.
    pub fn into_text(self) -> String {
        match self {
            Line::Whole(text) | Line::Cut { head: text, .. } => text,
        }
    }
}

/// `line` under `limit`, for a line that is already in memory.
pub fn limited(line: String, limit: LineLimit) -> Line {
    if line.len() <= limit.cap {
        return Line::Whole(line);
    }
    let head = &line.as_bytes()[..limit.kept_head.min(line.len())];
    Line::Cut { head: text_of(head.to_vec()), size: line.len() }
}

/// The next line of `stream` under `limit`, `None` at the end, or the error of reading. What it holds is set by `limit`, not by the stream.
pub fn read_line(stream: &mut impl BufRead, limit: LineLimit) -> io::Result<Option<Line>> {
    let mut kept: Vec<u8> = Vec::new();
    let mut size = 0;
    loop {
        let buffer = match stream.fill_buf() {
            Ok(buffer) => buffer,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let newline = buffer.iter().position(|byte| *byte == b'\n');
        let part = &buffer[..newline.map_or(buffer.len(), |at| at + 1)];
        let (taken, ended) = (part.len(), newline.is_some() || part.is_empty());
        let was_within = size <= limit.cap;
        size += taken;
        let room = if size <= limit.cap { taken } else { limit.kept_head.saturating_sub(kept.len()) };
        kept.extend_from_slice(&part[..room.min(taken)]);
        if was_within && size > limit.cap {
            kept.truncate(limit.kept_head);
            kept.shrink_to_fit();
        }
        stream.consume(taken);
        if ended {
            break;
        }
    }
    Ok(match size {
        0 => None,
        _ if size > limit.cap => Some(Line::Cut { head: text_of(kept), size }),
        _ => Some(Line::Whole(text_of(kept))),
    })
}

/// `bytes` as text, with U+FFFD for what is not UTF-8. Bytes that are UTF-8 are not copied.
fn text_of(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    const LIMIT: LineLimit = LineLimit { cap: 8, kept_head: 3 };

    /// Every line of `bytes`, read through a buffer of `buffer` bytes.
    fn lines_of(bytes: &[u8], buffer: usize) -> Vec<Line> {
        let mut stream = BufReader::with_capacity(buffer, Cursor::new(bytes.to_vec()));
        std::iter::from_fn(|| read_line(&mut stream, LIMIT).unwrap()).collect()
    }

    #[test]
    fn a_line_at_the_cap_is_whole_and_one_byte_more_is_cut() {
        for buffer in [1, 2, 3, 7, 8, 9, 64] {
            let got = lines_of(b"1234567\n12345678\nok\n", buffer);
            let want = vec![Line::Whole("1234567\n".into()), Line::Cut { head: "123".into(), size: 9 }, Line::Whole("ok\n".into())];
            assert_eq!(got, want, "buffer {buffer}");
        }
    }

    #[test]
    fn the_last_line_can_lack_a_newline_and_an_empty_line_is_a_line() {
        assert_eq!(lines_of(b"\nend", 2), vec![Line::Whole("\n".into()), Line::Whole("end".into())]);
        assert_eq!(lines_of(b"", 2), vec![]);
    }

    #[test]
    fn a_long_line_does_not_hold_more_than_the_head() {
        let limit = LineLimit { cap: 1000, kept_head: 10 };
        let bytes = vec![b'a'; 1_000_000];
        let mut stream = BufReader::with_capacity(100, Cursor::new(bytes));
        assert_eq!(read_line(&mut stream, limit).unwrap(), Some(Line::Cut { head: "a".repeat(10), size: 1_000_000 }));
    }

    #[test]
    fn the_head_is_kept_when_it_is_longer_than_the_first_reads_over_the_cap() {
        let limit = LineLimit { cap: 4, kept_head: 7 };
        for buffer in [1, 3, 5, 64] {
            let mut stream = BufReader::with_capacity(buffer, Cursor::new(b"123456789\n".to_vec()));
            assert_eq!(read_line(&mut stream, limit).unwrap(), Some(Line::Cut { head: "1234567".into(), size: 10 }), "buffer {buffer}");
        }
    }

    #[test]
    fn a_line_in_memory_is_limited_the_same_way() {
        for text in ["1234567\n", "12345678\n", "éééé\n", ""] {
            let read = lines_of(text.as_bytes(), 64).pop().unwrap_or(Line::Whole(String::new()));
            assert_eq!(limited(text.into(), LIMIT), read, "{text:?}");
        }
    }
}
