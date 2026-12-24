//! Thin wrappers over the system calls the watcher uses (each answers a value or an io::Error; EINTR is retried, or
//! named by PollOutcome for the caller to judge).

use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;
use std::time::Duration;

fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn set_cloexec(fd: RawFd, on: bool) -> io::Result<()> {
    // SAFETY: fcntl on an fd we own.
    let flags = checked(unsafe { libc::fcntl(fd, libc::F_GETFD) })?;
    let next = if on { flags | libc::FD_CLOEXEC } else { flags & !libc::FD_CLOEXEC };
    checked(unsafe { libc::fcntl(fd, libc::F_SETFD, next) }).map(|_| ())
}

/// A pipe whose both ends are closed on exec.
pub fn pipe_cloexec() -> io::Result<(RawFd, RawFd)> {
    let mut fds = [0 as RawFd; 2];
    // SAFETY: pipe writes two fds into the array we own.
    checked(unsafe { libc::pipe(fds.as_mut_ptr()) })?;
    set_cloexec(fds[0], true)?;
    set_cloexec(fds[1], true)?;
    Ok((fds[0], fds[1]))
}

/// A copy of fd that is closed on exec.
pub fn dup_cloexec(fd: RawFd) -> io::Result<RawFd> {
    // SAFETY: fcntl F_DUPFD_CLOEXEC returns a new fd we own.
    checked(unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) })
}

pub fn dup2(from: RawFd, to: RawFd) -> io::Result<()> {
    loop {
        // SAFETY: dup2 on fds we own.
        match checked(unsafe { libc::dup2(from, to) }) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other.map(|_| ()),
        }
    }
}

pub fn close(fd: RawFd) {
    // SAFETY: closing an fd we own (errors are of no use here).
    unsafe { libc::close(fd) };
}

pub fn set_nonblocking(fd: RawFd) {
    // SAFETY: fcntl on an fd we own.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

/// Whether two fds point at the same file (by device and inode — the worker opens the same path twice).
pub fn same_file(first: RawFd, second: RawFd) -> bool {
    match (fstat(first), fstat(second)) {
        (Ok(one), Ok(other)) => one.st_dev == other.st_dev && one.st_ino == other.st_ino,
        _ => false,
    }
}

pub fn fstat(fd: RawFd) -> io::Result<libc::stat> {
    // SAFETY: fstat fills the stat we own.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    checked(unsafe { libc::fstat(fd, &mut stat) })?;
    Ok(stat)
}

/// Reads what is there (0 = end of file, would block, or an error — every case ends the reader).
pub fn read(fd: RawFd, buffer: &mut [u8]) -> usize {
    loop {
        // SAFETY: read into the buffer we own, at most its length.
        let n = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if n >= 0 {
            return n as usize;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return 0;
        }
    }
}

/// What one read of a non-blocking fd found (Failed carries the errno).
#[derive(Debug, PartialEq)]
pub enum ReadOutcome {
    Data(usize),
    EndOfFile,
    WouldBlock,
    Failed(i32),
}

/// What a failed read of a non-blocking fd means (None when a signal interrupted it, so the read is made again).
fn read_refusal(error: &io::Error) -> Option<ReadOutcome> {
    match error.kind() {
        io::ErrorKind::Interrupted => None,
        io::ErrorKind::WouldBlock => Some(ReadOutcome::WouldBlock),
        _ => Some(ReadOutcome::Failed(errno_of(error))),
    }
}

/// Reads what is there from a non-blocking fd, telling end of file (every writer closed) apart from would-block (a writer still holds it).
pub fn read_nonblocking(fd: RawFd, buffer: &mut [u8]) -> ReadOutcome {
    loop {
        // SAFETY: read into the buffer we own, at most its length.
        let n = unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        match usize::try_from(n) {
            Ok(0) => return ReadOutcome::EndOfFile,
            Ok(read) => return ReadOutcome::Data(read),
            Err(_) => {
                if let Some(refusal) = read_refusal(&io::Error::last_os_error()) {
                    return refusal;
                }
            }
        }
    }
}

/// Writes all of data (answers whether it could).
pub fn write_all(fd: RawFd, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        // SAFETY: write from the slice we own.
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        data = &data[n as usize..];
    }
    true
}

/// One write that never waits (for the non-blocking notice pipe): errors (full pipe, closed reader) are dropped.
pub fn write_once(fd: RawFd, data: &[u8]) {
    // SAFETY: write from the slice we own.
    unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
}

/// The errno of a failed system call (0 when the error does not come from one).
pub fn errno_of(error: &io::Error) -> i32 {
    error.raw_os_error().unwrap_or(0)
}

/// How one wait for readable fds ended. An interrupted wait says nothing about the fds or the time: it is its own case, so no caller can read it
/// as the timeout.
#[derive(Debug, PartialEq)]
pub enum PollOutcome {
    /// At least one fd, each readable or hung up.
    Ready(Vec<RawFd>),
    TimedOut,
    /// A signal handler ran on this thread (poll is never restarted, SA_RESTART or not).
    Interrupted,
    /// poll refused, or one of the fds is not open (the errno).
    Failed(i32),
}

/// Waits once until one of fds is readable (or hung up), the timeout passes, or a signal interrupts the wait.
pub fn poll_readable(fds: &[RawFd], timeout: Option<Duration>) -> PollOutcome {
    let mut entries: Vec<libc::pollfd> = fds.iter().map(|&fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
    let millis = timeout.map_or(-1, |t| t.as_millis().min(i32::MAX as u128) as libc::c_int);
    // SAFETY: poll over the array we own.
    let n = unsafe { libc::poll(entries.as_mut_ptr(), entries.len() as libc::nfds_t, millis) };
    if n < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted { PollOutcome::Interrupted } else { PollOutcome::Failed(errno_of(&error)) };
    }
    if n == 0 {
        return PollOutcome::TimedOut;
    }
    if entries.iter().any(|e| e.revents & libc::POLLNVAL != 0) {
        return PollOutcome::Failed(libc::EBADF);
    }
    PollOutcome::Ready(entries.iter().filter(|e| e.revents != 0).map(|e| e.fd).collect())
}

pub fn getpid() -> libc::pid_t {
    // SAFETY: no arguments.
    unsafe { libc::getpid() }
}

/// Runs a body on a thread that a signal keeps hitting (tests only).
#[cfg(test)]
pub mod storm {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    extern "C" fn ignored(_signal: libc::c_int) {}

    /// Runs `body` on its own thread while SIGUSR1 hits that thread every 200 microseconds, and answers what it answered. The signal is handled
    /// as the watcher handles SIGCHLD (SA_RESTART): poll, and a read of a socket with a time limit, are interrupted all the same.
    pub fn under_signals<T: Send>(body: impl FnOnce() -> T + Send) -> T {
        // SAFETY: installs a handler that does nothing; the action struct is ours.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ignored as extern "C" fn(libc::c_int) as usize;
            action.sa_flags = libc::SA_RESTART;
            libc::sigemptyset(&mut action.sa_mask);
            assert_eq!(libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut()), 0);
        }
        let done = AtomicBool::new(false);
        let (told, thread) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let running = scope.spawn(move || {
                // SAFETY: the calling thread's own id.
                told.send(unsafe { libc::pthread_self() }).unwrap();
                body()
            });
            let thread = thread.recv().unwrap();
            let done = &done;
            let storm = scope.spawn(move || {
                while !done.load(Ordering::SeqCst) {
                    // SAFETY: the signalled thread is joined only after this loop ended, so its id stays valid.
                    unsafe { libc::pthread_kill(thread, libc::SIGUSR1) };
                    std::thread::sleep(Duration::from_micros(200));
                }
            });
            while !running.is_finished() {
                std::thread::sleep(Duration::from_millis(1));
            }
            done.store(true, Ordering::SeqCst);
            storm.join().unwrap();
            running.join().unwrap()
        })
    }
}

/// Whether this process leads its process group (only then may the group be signalled — otherwise the group is the starter's).
pub fn leads_group() -> bool {
    // SAFETY: no pointers.
    unsafe { libc::getpgid(0) == libc::getpid() }
}

/// Sends a signal; answers Err for a process that refuses (another uid) or is gone.
pub fn kill(pid: libc::pid_t, signal: libc::c_int) -> io::Result<()> {
    // SAFETY: no pointers.
    checked(unsafe { libc::kill(pid, signal) }).map(|_| ())
}

pub fn killpg(group: libc::pid_t, signal: libc::c_int) -> io::Result<()> {
    // SAFETY: no pointers.
    checked(unsafe { libc::killpg(group, signal) }).map(|_| ())
}

pub fn cstring(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// Writes the text to the path through a temporary name and a rename (a reader never sees half a file).
pub fn replaced_file(path: &str, text: &str) -> io::Result<()> {
    let temporary = format!("{path}.tmp-{}", getpid());
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn ignored(_signal: libc::c_int) {}

    #[test]
    fn the_four_ends_of_a_wait_are_told_apart() {
        let (read, write) = pipe_cloexec().unwrap();
        assert_eq!(poll_readable(&[read], Some(Duration::ZERO)), PollOutcome::TimedOut);
        // SAFETY: a handler that does nothing, for a signal only this test uses, and this thread's own id.
        let thread = unsafe {
            libc::signal(libc::SIGUSR2, ignored as extern "C" fn(libc::c_int) as libc::sighandler_t);
            libc::pthread_self()
        };
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            // SAFETY: the signalled thread joins this one before it ends.
            unsafe { libc::pthread_kill(thread, libc::SIGUSR2) };
        });
        assert_eq!(poll_readable(&[read], Some(Duration::from_secs(10))), PollOutcome::Interrupted);
        sender.join().unwrap();
        write_all(write, b"x");
        assert_eq!(poll_readable(&[read], None), PollOutcome::Ready(vec![read]));
        assert_eq!(poll_readable(&[1 << 20], None), PollOutcome::Failed(libc::EBADF));
    }
}
