//! The way of the stamped bytes to the job's log file (line_stamp.py: FileFeed): a bounded queue and the file thread that empties it.

use std::collections::VecDeque;
use std::os::fd::RawFd;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use crate::helper::helper_thread;
use crate::loss::ReaderLoss;
use crate::stamp::{now_ns, stamp_of};
use crate::sys;

/// Bytes waiting to be written to the file; a chunk beyond it is dropped and counted (a stuck disk does not stop the job's writes).
const FEED_QUEUE_BYTES: usize = 8 << 20;

/// One entry of the queue: bytes for the file, or the count of bytes dropped at this position.
pub enum Item {
    Data(Vec<u8>),
    Dropped(usize),
}

/// What the putting thread and the file thread share under one lock.
pub struct FeedState {
    queue: VecDeque<Item>,
    queued_bytes: usize,
    closing: bool,
}

/// The queue the reading thread fills and the file thread empties.
type FeedQueue = Arc<(Mutex<FeedState>, Condvar)>;

/// The way of the stamped bytes to the log file.
pub enum FileFeed {
    /// Through a bounded queue the file thread writes from (putting never waits for the disk).
    Queued { shared: FeedQueue, thread: JoinHandle<()> },
    /// Written by the thread that puts them, because the file thread could not start.
    Direct { target: RawFd },
}

/// Queues one chunk without waiting (beyond the limit it is dropped and counted at this position).
fn queued(shared: &FeedQueue, data: Vec<u8>) {
    let (lock, ready) = &**shared;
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

/// Waits until the file thread wrote everything queued (the file is never cut short).
fn written_out(shared: &FeedQueue, thread: JoinHandle<()>) {
    {
        let (lock, ready) = &**shared;
        lock.lock().unwrap_or_else(|p| p.into_inner()).closing = true;
        ready.notify_all();
    }
    let _ = thread.join();
}

impl FileFeed {
    /// Starts the feed, answering it with the loss to tell when it had to be Direct.
    pub fn started(target: RawFd) -> (FileFeed, Option<ReaderLoss>) {
        let shared = Arc::new((Mutex::new(FeedState { queue: VecDeque::new(), queued_bytes: 0, closing: false }), Condvar::new()));
        let inner = Arc::clone(&shared);
        match helper_thread("line-stamp-file", 64 << 10, move || drained(target, &inner)) {
            Ok(thread) => (FileFeed::Queued { shared, thread }, None),
            Err(error) => (FileFeed::Direct { target }, Some(ReaderLoss::FileWriterNotStarted { errno: sys::errno_of(&error) })),
        }
    }

    /// Gives one chunk to the log file.
    pub fn put(&self, data: Vec<u8>) {
        if data.is_empty() {
            return;
        }
        match self {
            FileFeed::Queued { shared, .. } => queued(shared, data),
            FileFeed::Direct { target } => {
                sys::write_all(*target, &data);
            }
        }
    }

    /// Ends the feed after everything put was written.
    pub fn close(self) {
        match self {
            FileFeed::Queued { shared, thread } => written_out(&shared, thread),
            FileFeed::Direct { .. } => {}
        }
    }
}

/// Writes the queue to the file until it is empty and closing.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feed_without_its_thread_still_writes_what_is_put() {
        let (read, target) = sys::pipe_cloexec().unwrap();
        let feed = FileFeed::Direct { target };
        feed.put(b"kept\n".to_vec());
        feed.close();
        let mut buffer = [0u8; 16];
        assert_eq!(sys::read(read, &mut buffer), 5);
        assert_eq!(&buffer[..5], b"kept\n");
    }
}
