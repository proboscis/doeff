//! The last lines of stderr, which say why the child ended.

use std::collections::VecDeque;
use std::io::{BufReader, Read};
use std::time::Duration;

use super::lines::{read_line, LineLimit};
use super::watched::Watched;

/// How many of the last lines are kept.
pub const STDERR_TAIL_LINES: usize = 20;
/// The limit of one line.
const STDERR_LIMIT: LineLimit = LineLimit { cap: 1024 * 1024, kept_head: 64 * 1024 };

/// What was read so far.
#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
    ended: bool,
}

/// The end of what the child wrote to stderr.
pub struct StderrTail(Watched<Tail>);

impl StderrTail {
    /// The tail of a stream nothing was read from yet.
    pub fn new() -> Self {
        StderrTail(Watched::new(Tail::default()))
    }

    /// Keep the last lines of `stderr` until it ends.
    pub fn read(&self, stderr: impl Read) {
        let mut stream = BufReader::new(stderr);
        while let Ok(Some(line)) = read_line(&mut stream, STDERR_LIMIT) {
            self.0.change(|tail| {
                tail.lines.push_back(line.into_text());
                if tail.lines.len() > STDERR_TAIL_LINES {
                    tail.lines.pop_front();
                }
            });
        }
        self.0.change(|tail| tail.ended = true);
    }

    /// The kept lines as one text, waiting for at most `limit` until stderr ended (a grandchild can hold it open).
    pub fn text(&self, limit: Duration) -> String {
        self.0.wait(limit, |tail| tail.ended);
        self.0.read(|tail| tail.lines.iter().map(String::as_str).collect::<String>().trim().to_owned())
    }
}
