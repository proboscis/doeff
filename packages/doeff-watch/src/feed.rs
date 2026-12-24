//! The job's output: stdout and stderr go to one pipe, the reading thread puts a stamp at each line head, the file thread writes the stamped
//! bytes to the original log file from a bounded queue, and the shipper gets the same lines (line_stamp.py: StampedLines, FileFeed, pumped).

use std::collections::VecDeque;
use std::os::fd::RawFd;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::cut::OutputCut;
use crate::ship::Shipping;
use crate::stamp::{now_ns, stamp_of, stamped};
use crate::sys;

/// Bytes read at once from the pipe.
const CHUNK_BYTES: usize = 1 << 16;
/// How long the end keeps reading what is left in the pipe (descendants that could not be adopted may keep writing).
pub const DRAIN_LIMIT: Duration = Duration::from_secs(1);
/// Bytes waiting to be written to the file; a chunk beyond it is dropped and counted (a stuck disk does not stop the job's writes).
const FEED_QUEUE_BYTES: usize = 8 << 20;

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

enum Item {
    Data(Vec<u8>),
    Dropped(usize),
}

struct FeedState {
    queue: VecDeque<Item>,
    queued_bytes: usize,
    closing: bool,
}

struct FileFeed {
    shared: Arc<(Mutex<FeedState>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl FileFeed {
    fn started(target: RawFd) -> FileFeed {
        let shared = Arc::new((Mutex::new(FeedState { queue: VecDeque::new(), queued_bytes: 0, closing: false }), Condvar::new()));
        let inner = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("line-stamp-file".into())
            .stack_size(64 << 10)
            .spawn(move || drained(target, &inner))
            .ok();
        FileFeed { shared, thread }
    }

    /// Queues one chunk without waiting; beyond the limit the chunk is dropped and counted at this position.
    fn put(&self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        let (lock, ready) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
        if state.queued_bytes + data.len() > FEED_QUEUE_BYTES {
            match state.queue.back_mut() {
                Some(Item::Dropped(count)) => *count += data.len(),
                _ => state.queue.push_back(Item::Dropped(data.len())),
            }
        } else {
            state.queued_bytes += data.len();
            state.queue.push_back(Item::Data(data));
        }
        ready.notify_all();
    }

    /// Lets the file thread write everything queued, then stops it (the file is never cut short).
    fn close(mut self) {
        {
            let (lock, ready) = &*self.shared;
            lock.lock().unwrap_or_else(|p| p.into_inner()).closing = true;
            ready.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn drained(target: RawFd, shared: &(Mutex<FeedState>, Condvar)) {
    let (lock, ready) = shared;
    let mut writable = true;
    let mut line_start = true;
    loop {
        let items: Vec<Item> = {
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            while state.queue.is_empty() && !state.closing {
                state = ready.wait(state).unwrap_or_else(|p| p.into_inner());
            }
            if state.queue.is_empty() {
                return;
            }
            state.queue.drain(..).collect()
        };
        for item in items {
            let (data, size) = match item {
                Item::Dropped(count) => {
                    let mut notice = if line_start { Vec::new() } else { b"\n".to_vec() };
                    notice.extend(stamp_of(now_ns()));
                    notice.extend(format!("line_stamp: log の file への書きが詰まり、溜めの上限を越えた {count} byte を捨てた\n").into_bytes());
                    (notice, 0)
                }
                Item::Data(data) => {
                    let size = data.len();
                    (data, size)
                }
            };
            writable = writable && sys::write_all(target, &data);
            line_start = data.ends_with(b"\n");
            if size > 0 {
                lock.lock().unwrap_or_else(|p| p.into_inner()).queued_bytes -= size;
            }
        }
    }
}

/// The reading thread: reads the pipe, stamps line heads, hands the bytes to the file thread and the lines to the shipper (neither waits).
/// Answers the cut (None when every writer closed the pipe) after it read what was left within the drain limit past the end signal, closed an unterminated
/// last line, then waited for the file to be written.
fn pumped(source: RawFd, target: RawFd, stop_read: RawFd, shipping: Arc<Shipping>) -> Option<OutputCut> {
    let feed = FileFeed::started(target);
    let mut line_start = true;
    let mut deadline: Option<Instant> = None;
    let mut after_end_bytes = 0usize;
    let mut end = None;
    let mut buffer = vec![0u8; CHUNK_BYTES];
    loop {
        match deadline {
            None => {
                let readable = sys::poll_readable(&[source, stop_read], None);
                if !readable.contains(&source) {
                    sys::set_nonblocking(source);
                    deadline = Some(Instant::now() + DRAIN_LIMIT);
                    continue;
                }
            }
            Some(at) if Instant::now() > at => {
                // A descendant keeps writing: the drain stops here instead of following it.
                end = Some(OutputCut::DrainLeftOpen { after_end_bytes });
                break;
            }
            Some(_) => {}
        }
        let read = match (deadline, sys::read_nonblocking(source, &mut buffer)) {
            (_, sys::ReadOutcome::Data(read)) => read,
            // After the end signal an empty pipe a writer still holds is not waited for (a descendant that never closes it).
            (Some(_), sys::ReadOutcome::WouldBlock) => {
                end = Some(OutputCut::DrainLeftOpen { after_end_bytes });
                break;
            }
            _ => break,
        };
        if deadline.is_some() {
            after_end_bytes += read;
        }
        let chunk = &buffer[..read];
        let at_ns = now_ns();
        let (data, next_start) = stamped(chunk, line_start, &stamp_of(at_ns));
        feed.put(data);
        line_start = next_start;
        shipping.take(chunk, at_ns);
    }
    if !line_start {
        feed.put(b"\n".to_vec());
    }
    feed.close();
    shipping.finish();
    end
}

/// The job's output while it runs: either carried as is (fd 1 and 2 untouched) or stamped line by line.
pub enum OutputLines {
    Raw,
    Stamped { ends: WriterEnds, shipping: Arc<Shipping>, thread: Option<JoinHandle<Option<OutputCut>>> },
}

impl OutputLines {
    pub fn stamped(ends: WriterEnds, shipping: Shipping) -> OutputLines {
        OutputLines::Stamped { ends, shipping: Arc::new(shipping), thread: None }
    }

    /// Starts the reading thread and the shipping thread (after the job was started, so the fork happens with one thread).
    pub fn begin(&mut self) {
        if let OutputLines::Stamped { ends, shipping, thread } = self {
            if thread.is_none() {
                shipping.begin();
                let (source, target, stop_read) = (ends.source, ends.target, ends.stop_read);
                let shipping = Arc::clone(shipping);
                *thread = std::thread::Builder::new()
                    .name("line-stamp".into())
                    .stack_size(128 << 10)
                    .spawn(move || pumped(source, target, stop_read, shipping))
                    .ok();
            }
        }
    }

    /// Ends the output within the drain and shipping limits, writing one OutputCut line to stderr (the job's log file, which fd 1 and 2 point at
    /// again) for each of the two that a limit stopped short.
    pub fn end(mut self) {
        self.begin();
        if let OutputLines::Stamped { ends, shipping, thread } = self {
            let _ = sys::dup2(ends.target, 1);
            let _ = sys::dup2(ends.target, 2);
            sys::write_all(ends.stop_write, b"\0");
            // A cut at either limit is told in one line on the log (fd 2 points at the file again), never a silent wait.
            if let Some(Ok(Some(cut))) = thread.map(JoinHandle::join) {
                eprintln!("{}", cut.line());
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

    extern "C" fn ignored(_signal: libc::c_int) {}

    /// Handles SIGUSR1 as the watcher handles SIGCHLD (SA_RESTART — poll is interrupted all the same).
    fn handle_the_test_signal() {
        // SAFETY: installs a handler that does nothing; the action struct is ours.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ignored as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            assert_eq!(libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut()), 0);
        }
    }

    #[test]
    fn signals_that_keep_hitting_the_reader_do_not_end_it_before_the_end_signal() {
        use std::sync::atomic::{AtomicBool, Ordering};
        handle_the_test_signal();
        let (source, writer) = sys::pipe_cloexec().unwrap();
        let (stop_read, stop_write) = sys::pipe_cloexec().unwrap();
        let path = std::env::temp_dir().join(format!("doeff-watch-signals-{}", std::process::id()));
        let target = std::os::fd::IntoRawFd::into_raw_fd(std::fs::File::create(&path).unwrap());
        let (told, thread) = std::sync::mpsc::channel();
        let reader = std::thread::spawn(move || {
            // SAFETY: the calling thread's own id.
            told.send(unsafe { libc::pthread_self() }).unwrap();
            pumped(source, target, stop_read, Arc::new(Shipping::Off))
        });
        let thread = thread.recv().unwrap();
        let storming = Arc::new(AtomicBool::new(true));
        let storm = std::thread::spawn({
            let storming = Arc::clone(&storming);
            move || {
                while storming.load(Ordering::SeqCst) {
                    // SAFETY: the reader is joined only after this thread, so its id stays valid.
                    unsafe { libc::pthread_kill(thread, libc::SIGUSR1) };
                    std::thread::sleep(Duration::from_micros(200));
                }
            }
        });
        let lines: Vec<String> = (0..100).map(|n| format!("line {n}")).collect();
        for line in &lines {
            sys::write_all(writer, format!("{line}\n").as_bytes());
            std::thread::sleep(Duration::from_millis(2));
        }
        let ended_early = reader.is_finished();
        sys::close(writer);
        sys::write_all(stop_write, b"\0");
        storming.store(false, Ordering::SeqCst);
        storm.join().unwrap();
        let end = reader.join().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        let bodies: Vec<&str> = text.lines().filter_map(|line| line.split_once(' ')).map(|(_, body)| body).collect();
        assert_eq!(bodies, lines);
        assert!(!ended_early, "the reader ended while the job still wrote");
        assert_eq!(end, None);
    }
}
