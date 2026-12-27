//! What is written to stdin of the child.

use std::collections::VecDeque;
use std::fmt;
use std::io::Write;
use std::time::Duration;

use super::watched::Watched;

/// How many bytes wait for a child that is not reading. A longer line is taken when nothing else waits.
pub const WAITING_CAP_BYTES: usize = 64 * 1024 * 1024;
/// How many lines wait for a child that is not reading, however short they are.
pub const WAITING_CAP_LINES: usize = 16 * 1024;

/// The refusal of a line because the child left too much unread.
#[derive(Debug, PartialEq, Eq)]
pub struct Full {
    /// How many lines wait already.
    pub lines: usize,
    /// How many bytes they are.
    pub bytes: usize,
}

impl fmt::Display for Full {
    /// Say how much the child left unread.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the child is not reading its stdin: {} lines of {} bytes wait already", self.lines, self.bytes)
    }
}

/// The lines not written yet.
#[derive(Default)]
struct Waiting {
    lines: VecDeque<String>,
    bytes: usize,
    closed: bool,
}

/// The lines on their way to stdin, until the end of file is asked for.
#[derive(Default)]
pub struct Input(Watched<Waiting>);

impl Input {
    /// Queue one line without waiting for the child, dropping it after the end of file was asked for. The error is that too much waits already.
    pub fn send(&self, line: String) -> Result<(), Full> {
        self.0.change(|waiting| {
            if waiting.closed {
                return Ok(());
            }
            let (lines, bytes) = (waiting.lines.len(), waiting.bytes);
            if lines >= WAITING_CAP_LINES || (lines > 0 && bytes + line.len() > WAITING_CAP_BYTES) {
                return Err(Full { lines, bytes });
            }
            waiting.bytes += line.len();
            waiting.lines.push_back(line);
            Ok(())
        })
    }

    /// Ask for the end of file after the queued lines.
    pub fn close(&self) {
        self.0.change(|waiting| waiting.closed = true);
    }

    /// Write each line to `stdin` until the end of file is asked for or the child stopped reading. One thread calls it, once.
    pub fn write_to(&self, mut stdin: impl Write) {
        while let Some(mut line) = self.next() {
            if !line.ends_with('\n') {
                line.push('\n');
            }
            if stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush()).is_err() {
                self.0.change(|waiting| *waiting = Waiting { closed: true, ..Waiting::default() });
            }
        }
    }

    /// The next line to write, waiting for one, or `None` when no more can come.
    fn next(&self) -> Option<String> {
        self.0.wait(Duration::MAX, |waiting| waiting.closed || !waiting.lines.is_empty());
        self.0.change(|waiting| {
            let line = waiting.lines.pop_front()?;
            waiting.bytes -= line.len();
            Some(line)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_child_that_does_not_read_is_given_no_more_than_the_cap() {
        let input = Input::default();
        let large = "x".repeat(WAITING_CAP_BYTES + 1);
        input.send(large.clone()).expect("the only line can be over the cap");
        assert_eq!(input.send("y".into()), Err(Full { lines: 1, bytes: large.len() }));
        input.close();
        let mut written = Vec::new();
        input.write_to(&mut written);
        assert_eq!(written.len(), large.len() + 1, "what was taken is written with its newline");
        assert_eq!(input.send("y".into()), Ok(()), "after the end of file a line is dropped");
    }

    #[test]
    fn empty_lines_do_not_wait_without_end() {
        let input = Input::default();
        for _ in 0..WAITING_CAP_LINES {
            input.send(String::new()).unwrap();
        }
        assert_eq!(input.send(String::new()), Err(Full { lines: WAITING_CAP_LINES, bytes: 0 }));
        input.close();
        let mut written = Vec::new();
        input.write_to(&mut written);
        assert_eq!(written, vec![b'\n'; WAITING_CAP_LINES]);
    }
}
