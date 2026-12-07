//! The job's output: stdout and stderr go to one pipe, the reading thread puts a stamp at each line head, the file thread writes the stamped
//! bytes to the original log file from a bounded queue, and the shipper gets the same lines (line_stamp.py: StampedLines, FileFeed, pumped).

use std::collections::VecDeque;
use std::os::fd::RawFd;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::ship::Shipping;
use crate::stamp::{now_ns, stamp_of, stamped};
use crate::sys;

/// Bytes read at once from the pipe.
const CHUNK_BYTES: usize = 1 << 16;
/// How long the end keeps reading what is left in the pipe (descendants that could not be adopted may keep writing).
const DRAIN_LIMIT: Duration = Duration::from_secs(1);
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
/// After the end signal it reads what is left within the drain limit, closes an unterminated last line, and waits for the file to be written.
fn pumped(source: RawFd, target: RawFd, stop_read: RawFd, shipping: Arc<Shipping>) {
    let feed = FileFeed::started(target);
    let mut line_start = true;
    let mut deadline: Option<Instant> = None;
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
            Some(at) if Instant::now() > at => break,
            Some(_) => {}
        }
        let read = sys::read(source, &mut buffer);
        if read == 0 {
            break;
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
}

/// The job's output while it runs: either carried as is (fd 1 and 2 untouched) or stamped line by line.
pub enum OutputLines {
    Raw,
    Stamped { ends: WriterEnds, shipping: Arc<Shipping>, thread: Option<JoinHandle<()>> },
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

    /// Points fd 1 and 2 back at the file (later output of the watcher goes there directly), lets the reader drain the pipe, sends the last lines
    /// within the shipping limit, and closes the writer's fds (the file first — slow shipping never cuts the file short).
    pub fn end(mut self) {
        self.begin();
        if let OutputLines::Stamped { ends, shipping, thread } = self {
            let _ = sys::dup2(ends.target, 1);
            let _ = sys::dup2(ends.target, 2);
            sys::write_all(ends.stop_write, b"\0");
            if let Some(thread) = thread {
                let _ = thread.join();
            }
            shipping.end();
            for fd in [ends.source, ends.target, ends.stop_read, ends.stop_write] {
                sys::close(fd);
            }
        }
    }
}
