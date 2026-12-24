//! The job's output, read from the one pipe its stdout and stderr go to: the reading thread stamps each line head for the original log file
//! (file_feed.rs) and gives the same lines to the shipper (line_stamp.py: StampedLines, pumped).

use std::os::fd::RawFd;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::cut::OutputCut;
use crate::file_feed::FileFeed;
use crate::helper::helper_thread;
use crate::loss::ReaderLoss;
use crate::ship::Shipping;
use crate::stamp::{now_ns, stamp_of, stamped};
use crate::sys::{self, PollOutcome, ReadOutcome};

/// Bytes read at once from the pipe.
const CHUNK_BYTES: usize = 1 << 16;
/// How long the end keeps reading what is left in the pipe (descendants that could not be adopted may keep writing).
pub const DRAIN_LIMIT: Duration = Duration::from_secs(1);

/// The fds only the writer holds: the pipe's read end, the original log file, and the end-signal pipe.
pub struct WriterEnds {
    source: RawFd,
    target: RawFd,
    stop_read: RawFd,
    stop_write: RawFd,
}

impl WriterEnds {
    /// Points fd 1 and fd 2 (the same log file) at one new pipe and keeps the original file. Refuses when stdout and stderr are different files
    /// (not the form of a job log).
    pub fn take_over_output() -> Result<WriterEnds, String> {
        if !sys::same_file(1, 2) {
            return Err("刻を付ける log は stdout と stderr が同じ file の時だけ(job の log の形)".into());
        }
        let target = sys::dup_cloexec(1).map_err(|e| format!("fd 1 を写せない: {e}"))?;
        let (source, sink) = sys::pipe_cloexec().map_err(|e| format!("pipe を作れない: {e}"))?;
        let (stop_read, stop_write) = sys::pipe_cloexec().map_err(|e| format!("pipe を作れない: {e}"))?;
        sys::dup2(sink, 1).map_err(|e| format!("fd 1 を差し替えられない: {e}"))?;
        sys::dup2(sink, 2).map_err(|e| format!("fd 2 を差し替えられない: {e}"))?;
        sys::close(sink);
        Ok(WriterEnds { source, target, stop_read, stop_write })
    }

    /// The ends an adopting caller already made (warm_child.py's stamp_ends, inherited across exec): pipe read end, log file, end-signal pipe
    /// read and write ends. fd 1 and fd 2 already point at the pipe.
    pub fn given([source, target, stop_read, stop_write]: [RawFd; 4]) -> WriterEnds {
        WriterEnds { source, target, stop_read, stop_write }
    }
}

/// Where the reading is: the job still runs, or the end signal came and what is left is read until a limit.
enum Reading {
    WhileTheJobRuns,
    AfterTheEnd { until: Instant, bytes: usize },
}

/// How the reading ended.
enum ReadEnd {
    /// After the end signal: everything was read (None), or the reading stopped short.
    AtTheEnd(Option<OutputCut>),
    /// Without the end signal, or by an error.
    Lost(ReaderLoss),
}

/// Whether the end signal comes within the limit (a signal that interrupts the wait does not shorten it).
fn end_signalled_within(stop_read: RawFd, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    loop {
        match sys::poll_readable(&[stop_read], Some(until.saturating_duration_since(Instant::now()))) {
            PollOutcome::Ready(_) => return true,
            PollOutcome::Interrupted => {}
            PollOutcome::TimedOut | PollOutcome::Failed(_) => return false,
        }
    }
}

/// Reads the pipe to its end, giving each chunk to `take`. Only the end signal begins the end; then what is left is read within the drain limit.
fn read_through(source: RawFd, stop_read: RawFd, mut take: impl FnMut(&[u8])) -> ReadEnd {
    let mut reading = Reading::WhileTheJobRuns;
    let mut buffer = vec![0u8; CHUNK_BYTES];
    loop {
        match reading {
            Reading::WhileTheJobRuns => match sys::poll_readable(&[source, stop_read], None) {
                PollOutcome::Ready(fds) if fds.contains(&stop_read) => {
                    sys::set_nonblocking(source);
                    reading = Reading::AfterTheEnd { until: Instant::now() + DRAIN_LIMIT, bytes: 0 };
                }
                PollOutcome::Ready(_) => {}
                // Neither says anything about the job: wait again.
                PollOutcome::TimedOut | PollOutcome::Interrupted => continue,
                PollOutcome::Failed(errno) => return ReadEnd::Lost(ReaderLoss::PollFailed { errno }),
            },
            // A descendant keeps writing: the drain stops here instead of following it.
            Reading::AfterTheEnd { until, bytes } if Instant::now() > until => {
                return ReadEnd::AtTheEnd(Some(OutputCut::DrainLeftOpen { after_end_bytes: bytes }));
            }
            Reading::AfterTheEnd { .. } => {}
        }
        match (sys::read_nonblocking(source, &mut buffer), &mut reading) {
            (ReadOutcome::Data(read), Reading::WhileTheJobRuns) => take(&buffer[..read]),
            (ReadOutcome::Data(read), Reading::AfterTheEnd { bytes, .. }) => {
                *bytes += read;
                take(&buffer[..read]);
            }
            (ReadOutcome::WouldBlock, Reading::WhileTheJobRuns) => {}
            // After the end signal an empty pipe a writer still holds is not waited for (a descendant that never closes it).
            (ReadOutcome::WouldBlock, Reading::AfterTheEnd { bytes, .. }) => {
                return ReadEnd::AtTheEnd(Some(OutputCut::DrainLeftOpen { after_end_bytes: *bytes }));
            }
            (ReadOutcome::EndOfFile, Reading::AfterTheEnd { .. }) => return ReadEnd::AtTheEnd(None),
            // The end closes the last write end just before it signals, so the signal may still be on its way.
            (ReadOutcome::EndOfFile, Reading::WhileTheJobRuns) => {
                let signalled = end_signalled_within(stop_read, DRAIN_LIMIT);
                return if signalled { ReadEnd::AtTheEnd(None) } else { ReadEnd::Lost(ReaderLoss::ClosedWithoutEnd) };
            }
            (ReadOutcome::Failed(errno), Reading::WhileTheJobRuns | Reading::AfterTheEnd { .. }) => {
                return ReadEnd::Lost(ReaderLoss::ReadFailed { errno });
            }
        }
    }
}

/// Tells a loss in one stamped line to the file and in the same line to the shipper.
fn tell(loss: &ReaderLoss, to_file: impl FnOnce(Vec<u8>), shipping: &Shipping) {
    let at_ns = now_ns();
    let line = format!("{}\n", loss.line());
    to_file(stamped(line.as_bytes(), true, &stamp_of(at_ns)).0);
    shipping.take(line.as_bytes(), at_ns);
}

/// The reading thread: reads the pipe, stamps line heads, hands the bytes to the file thread and the lines to the shipper (neither waits).
/// Answers the cut (None when every writer closed the pipe) after it read what was left within the drain limit past the end signal, closed an
/// unterminated last line, then waited for the file to be written. A loss (it ends without the end signal) is told here at once, in one line to
/// the file and the shipper: nobody joins this thread before the job ends.
fn pumped(source: RawFd, target: RawFd, stop_read: RawFd, shipping: Arc<Shipping>) -> Option<OutputCut> {
    let (feed, loss) = FileFeed::started(target);
    if let Some(loss) = loss {
        tell(&loss, |line| feed.put(line), &shipping);
    }
    let mut line_start = true;
    let end = read_through(source, stop_read, |chunk| {
        let at_ns = now_ns();
        let (data, next_start) = stamped(chunk, line_start, &stamp_of(at_ns));
        feed.put(data);
        line_start = next_start;
        shipping.take(chunk, at_ns);
    });
    if !line_start {
        feed.put(b"\n".to_vec());
    }
    shipping.finish();
    let cut = match end {
        ReadEnd::AtTheEnd(cut) => cut,
        ReadEnd::Lost(loss) => {
            tell(&loss, |line| feed.put(line), &shipping);
            None
        }
    };
    feed.close();
    cut
}

/// Whether the reading thread is there.
pub enum Reader {
    NotBegun,
    Running(JoinHandle<Option<OutputCut>>),
    /// It could not start (told in the log): the end tries once more.
    Refused,
}

/// The job's output while it runs: either carried as is (fd 1 and 2 untouched) or stamped line by line.
pub enum OutputLines {
    Raw,
    Stamped { ends: WriterEnds, shipping: Arc<Shipping>, reader: Reader },
}

impl OutputLines {
    pub fn stamped(ends: WriterEnds, shipping: Shipping) -> OutputLines {
        OutputLines::Stamped { ends, shipping: Arc::new(shipping), reader: Reader::NotBegun }
    }

    /// Starts the reading thread and the shipping thread (after the job was started, so the fork happens with one thread). A reading thread that
    /// cannot start is told in the log at once and tried again by the end.
    pub fn begin(&mut self) {
        if let OutputLines::Stamped { ends, shipping, reader } = self {
            match reader {
                Reader::Running(_) => return,
                Reader::NotBegun => shipping.begin(),
                Reader::Refused => {}
            }
            let (source, target, stop_read) = (ends.source, ends.target, ends.stop_read);
            let lines = Arc::clone(shipping);
            *reader = match helper_thread("line-stamp", 128 << 10, move || pumped(source, target, stop_read, lines)) {
                Ok(thread) => Reader::Running(thread),
                Err(error) => {
                    let loss = ReaderLoss::ReaderNotStarted { errno: sys::errno_of(&error) };
                    // Past the pipe, which nobody reads.
                    let past_the_pipe = |line: Vec<u8>| {
                        sys::write_all(target, &line);
                    };
                    tell(&loss, past_the_pipe, shipping);
                    Reader::Refused
                }
            };
        }
    }

    /// Ends the output within the drain and shipping limits, writing one OutputCut line to stderr (the job's log file, which fd 1 and 2 point at
    /// again) for each of the two that a limit stopped short.
    pub fn end(mut self) {
        self.begin();
        if let OutputLines::Stamped { ends, shipping, reader } = self {
            let _ = sys::dup2(ends.target, 1);
            let _ = sys::dup2(ends.target, 2);
            sys::write_all(ends.stop_write, b"\0");
            // A cut at either limit is told in one line on the log (fd 2 points at the file again), never a silent wait.
            if let Reader::Running(thread) = reader {
                if let Ok(Some(cut)) = thread.join() {
                    eprintln!("{}", cut.line());
                }
            }
            if let Some(cut) = shipping.end() {
                eprintln!("{}", cut.line());
            }
            for fd in [ends.source, ends.target, ends.stop_read, ends.stop_write] {
                sys::close(fd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The read end of a pipe, the end-signal pipe already signalled, and a scratch file as the log target; the caller writes to `writer`.
    fn ended_pipes() -> (RawFd, RawFd, RawFd, RawFd) {
        let (source, writer) = sys::pipe_cloexec().unwrap();
        let (stop_read, stop_write) = sys::pipe_cloexec().unwrap();
        let path = std::env::temp_dir().join(format!("doeff-watch-drain-{}-{source}", std::process::id()));
        let file = std::fs::File::create(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let target = std::os::fd::IntoRawFd::into_raw_fd(file);
        sys::write_all(stop_write, b"\0");
        sys::close(stop_write);
        (source, writer, stop_read, target)
    }

    #[test]
    fn a_pipe_a_descendant_keeps_open_is_not_waited_for_and_says_so() {
        let (source, writer, stop_read, target) = ended_pipes();
        sys::write_all(writer, b"last\n");
        let started = Instant::now();
        let end = pumped(source, target, stop_read, Arc::new(Shipping::Off));
        assert!(started.elapsed() < Duration::from_millis(500), "{:?}", started.elapsed());
        assert!(matches!(end, Some(OutputCut::DrainLeftOpen { .. })), "{end:?}");
        let line = end.unwrap().line();
        assert!(line.starts_with("line_stamp: output read stopped with the pipe still open"), "{line}");
        sys::close(writer);
    }

    #[test]
    fn a_pipe_every_writer_closed_ends_without_a_line() {
        let (source, writer, stop_read, target) = ended_pipes();
        sys::write_all(writer, b"last\n");
        sys::close(writer);
        let end = pumped(source, target, stop_read, Arc::new(Shipping::Off));
        assert_eq!(end, None);
    }

    #[test]
    fn signals_that_keep_hitting_the_reader_do_not_end_it_before_the_end_signal() {
        let (source, writer) = sys::pipe_cloexec().unwrap();
        let (stop_read, stop_write) = sys::pipe_cloexec().unwrap();
        let path = std::env::temp_dir().join(format!("doeff-watch-signals-{}", std::process::id()));
        let target = std::os::fd::IntoRawFd::into_raw_fd(std::fs::File::create(&path).unwrap());
        let reader = std::thread::spawn(move || sys::storm::under_signals(|| pumped(source, target, stop_read, Arc::new(Shipping::Off))));
        let lines: Vec<String> = (0..100).map(|n| format!("line {n}")).collect();
        for line in &lines {
            sys::write_all(writer, format!("{line}\n").as_bytes());
            std::thread::sleep(Duration::from_millis(2));
        }
        let ended_early = reader.is_finished();
        sys::close(writer);
        sys::write_all(stop_write, b"\0");
        let end = reader.join().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let bodies: Vec<&str> = text.lines().filter_map(|line| line.split_once(' ')).map(|(_, body)| body).collect();
        assert_eq!(bodies, lines);
        assert!(!ended_early, "the reader ended while the job still wrote");
        assert_eq!(end, None);
    }

    /// Runs the reader on the given ends without an end signal and answers what the log file holds.
    fn log_of(source: RawFd, stop_read: RawFd, name: &str) -> String {
        let path = std::env::temp_dir().join(format!("doeff-watch-{name}-{}", std::process::id()));
        let target = std::os::fd::IntoRawFd::into_raw_fd(std::fs::File::create(&path).unwrap());
        assert_eq!(pumped(source, target, stop_read, Arc::new(Shipping::Off)), None);
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        text
    }

    #[test]
    fn a_reader_that_cannot_read_the_pipe_says_so_in_the_log() {
        let (stop_read, _stop_write) = sys::pipe_cloexec().unwrap();
        // A number no open file has.
        let text = log_of(1 << 20, stop_read, "loss-poll");
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains(" line_stamp: output thread lost while the job runs -- waiting on the pipe failed (errno 9)"), "{text}");
    }

    #[test]
    fn a_pipe_closed_without_the_end_signal_says_so_after_what_was_written() {
        let (source, writer) = sys::pipe_cloexec().unwrap();
        let (stop_read, _stop_write) = sys::pipe_cloexec().unwrap();
        sys::write_all(writer, b"last");
        sys::close(writer);
        let text = log_of(source, stop_read, "loss-closed");
        let bodies: Vec<&str> = text.lines().filter_map(|line| line.split_once(' ')).map(|(_, body)| body).collect();
        assert_eq!(bodies.len(), 2, "{text}");
        assert_eq!(bodies[0], "last");
        assert!(bodies[1].starts_with(crate::loss::READER_LOSS_HEAD), "{text}");
    }

    #[test]
    fn a_loss_while_the_job_runs_reaches_the_collector_before_the_end() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let context = ["DOEFF_WORKER_NAME", "DOEFF_WORKER_JOB", "DOEFF_WORKER_ATTEMPT", "DOEFF_WORKER_INSTANCE"];
        let mut environ: std::collections::HashMap<String, String> = context.map(|name| (name.into(), "x".into())).into();
        environ.insert("DOEFF_JOB_LOG_OTLP".into(), base);
        let shipping = Arc::new(Shipping::of(crate::ship::job_log_plan(&environ), crate::ship::SHIP_LIMITS));
        shipping.begin();
        let (stop_read, _stop_write) = sys::pipe_cloexec().unwrap();
        let target = std::os::fd::IntoRawFd::into_raw_fd(std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap());
        // A number no open file has: the wait on the pipe fails, and nothing signals the end.
        assert_eq!(pumped(1 << 20, target, stop_read, Arc::clone(&shipping)), None);
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut request = BufReader::new(&stream);
        let mut length = 0;
        loop {
            let mut header = String::new();
            request.read_line(&mut header).unwrap();
            if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            if header.trim().is_empty() {
                break;
            }
        }
        let mut body = vec![0u8; length];
        request.read_exact(&mut body).unwrap();
        (&stream).write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
        let body = String::from_utf8(body).unwrap();
        // The collector counts lines that begin with the head, so the shipped line carries no stamp before it.
        assert!(body.contains(&format!("\"stringValue\":\"{}", crate::loss::READER_LOSS_HEAD)), "{body}");
        assert_eq!(shipping.end(), None);
    }

    #[test]
    fn a_writer_that_never_stops_is_followed_only_within_the_drain_limit() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let (source, writer) = sys::pipe_cloexec().unwrap();
        let (stop_read, stop_write) = sys::pipe_cloexec().unwrap();
        sys::set_nonblocking(writer);
        let writing = Arc::new(AtomicBool::new(true));
        let descendant = std::thread::spawn({
            let writing = Arc::clone(&writing);
            move || {
                while writing.load(Ordering::SeqCst) {
                    sys::write_once(writer, &[b'x'; 4096]);
                }
            }
        });
        let target = std::os::fd::IntoRawFd::into_raw_fd(std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap());
        sys::write_all(stop_write, b"\0");
        let started = Instant::now();
        let end = pumped(source, target, stop_read, Arc::new(Shipping::Off));
        writing.store(false, Ordering::SeqCst);
        descendant.join().unwrap();
        assert!(started.elapsed() < DRAIN_LIMIT * 3, "{:?}", started.elapsed());
        assert!(matches!(end, Some(OutputCut::DrainLeftOpen { .. })), "{end:?}");
    }
}
