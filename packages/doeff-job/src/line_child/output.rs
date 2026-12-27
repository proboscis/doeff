//! What a child writes, on its way to whoever owns the child.

use std::io::{BufReader, Read};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use super::lines::{read_line, Line, LineLimit};
use super::listener::{Event, Listener};
use super::stderr_tail::StderrTail;

/// How long the end of the child waits for the rest of its stderr.
const STDERR_DRAIN: Duration = Duration::from_secs(2);
/// How much of stdout is read at a time.
const STDOUT_BUFFER: usize = 64 * 1024;

/// The output of one child: its lines told to the listener, its stderr kept to explain the end.
pub struct Output {
    listener: Box<dyn Listener>,
    /// Why the listener could not take a line.
    refusal: OnceLock<String>,
    cut_lines: AtomicU64,
    stderr: StderrTail,
    end_told: AtomicBool,
}

impl Output {
    /// The output `listener` is told, with nothing read yet.
    pub fn new(listener: Box<dyn Listener>) -> Self {
        Output { listener, refusal: OnceLock::new(), cut_lines: AtomicU64::new(0), stderr: StderrTail::new(), end_told: AtomicBool::new(false) }
    }

    /// Tell every line of `stdout` until it ends or the listener refuses one. Returns whether none was refused.
    pub fn read_stdout(&self, stdout: impl Read, limit: LineLimit) -> bool {
        let mut stream = BufReader::with_capacity(STDOUT_BUFFER, stdout);
        while let Ok(Some(line)) = read_line(&mut stream, limit) {
            self.cut_lines.fetch_add(u64::from(matches!(line, Line::Cut { .. })), Ordering::Relaxed);
            if let Err(why) = self.listener.tell(Event::Line(line)) {
                let _ = self.refusal.set(why);
                return false;
            }
        }
        true
    }

    /// Keep the last lines of `stderr` until it ends.
    pub fn read_stderr(&self, stderr: impl Read) {
        self.stderr.read(stderr);
    }

    /// Tell that the child or its ladder is further than before.
    pub fn tell_change(&self) {
        let _ = self.listener.tell(Event::Changed);
    }

    /// Tell the end with the exit code `code`, giving stderr a moment to end.
    pub fn tell_end(&self, code: Option<i32>) {
        let stderr_tail = self.stderr_tail(STDERR_DRAIN);
        self.end_told.store(true, Ordering::Release);
        let _ = self.listener.tell(Event::Ended { code, stderr_tail });
    }

    /// Whether the end was told or is being told.
    pub fn end_told(&self) -> bool {
        self.end_told.load(Ordering::Acquire)
    }

    /// How many lines were over the cap.
    pub fn cut_lines(&self) -> u64 {
        self.cut_lines.load(Ordering::Relaxed)
    }

    /// The last lines of stderr followed by why the listener refused a line if it did, waiting for at most `limit` until stderr ended.
    fn stderr_tail(&self, limit: Duration) -> String {
        let tail = self.stderr.text(limit);
        match self.refusal.get() {
            Some(why) => format!("{tail}\nstdout reader failed: {why}").trim().to_owned(),
            None => tail,
        }
    }

    /// The last lines of stderr so far, followed by why the listener refused a line if it did.
    pub fn stderr_so_far(&self) -> String {
        self.stderr_tail(Duration::ZERO)
    }
}
