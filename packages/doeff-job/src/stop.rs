//! The SIGTERM stop a worker asks of a job, with the time the job has to end.
//!
//! The worker's watcher sends TERM to the job's process group, waits [`STOP_GRACE`], then forces the group down. A job that is a Rust binary installs one
//! handler ([`StopSignal::install`]) that records when the signal came and wakes whoever waits; the job then finishes what it must (release a lease, flush)
//! and ends **before** the grace is over ([`StopSignal::remaining_grace`]). Nothing here ends the process: ending is the job's decision.
//!
//! The grace is the doeff-cluster policy's: the worker's `stop-grace-ms` (10 000) less the watcher's sweep margin (`shim-sweep-margin-ms`, 1 500) —
//! the same time a Python job has after its stop signal. The two numbers live in doeff-cluster's `WorkerPolicy`; a test in doeff-agent-tools pins these
//! constants to them.

use std::fmt;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, Ordering};
use std::time::{Duration, Instant};

/// The worker's time from the stop signal to the watcher forcing the job's group down, in milliseconds (`stop-grace-ms` 10 000 − `shim-sweep-margin-ms` 1 500).
pub const STOP_GRACE_MS: u64 = 8_500;
/// [`STOP_GRACE_MS`] as a duration.
pub const STOP_GRACE: Duration = Duration::from_millis(STOP_GRACE_MS);

static INSTALLED: AtomicBool = AtomicBool::new(false);
/// The write end of the wake-up pipe, for the handler.
static WAKE_FD: AtomicI32 = AtomicI32::new(-1);
/// When the first TERM came (CLOCK_MONOTONIC nanoseconds; -1 = not yet).
static SIGNALLED_AT_NS: AtomicI64 = AtomicI64::new(-1);

/// Why the stop signal cannot be handled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopError {
    /// A handler is already installed in this process (there is one stop signal per process).
    AlreadyInstalled,
    /// The operating system refused.
    Os(String),
}

impl fmt::Display for StopError {
    /// The sentence that says why the stop signal cannot be handled.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StopError::AlreadyInstalled => write!(f, "the stop signal is already handled in this process"),
            StopError::Os(what) => write!(f, "the stop signal cannot be handled: {what}"),
        }
    }
}

impl std::error::Error for StopError {}

/// CLOCK_MONOTONIC in nanoseconds (async-signal-safe, so the handler can call it).
fn monotonic_ns() -> i64 {
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: clock_gettime fills the timespec it is given.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec * 1_000_000_000 + now.tv_nsec
}

/// The SIGTERM handler, which notes when the first TERM came. It then writes one byte to the wake-up pipe for whoever waits, and calls only async-signal-safe functions.
extern "C" fn on_term(_signal: libc::c_int) {
    let _ = SIGNALLED_AT_NS.compare_exchange(-1, monotonic_ns(), Ordering::SeqCst, Ordering::SeqCst);
    let fd = WAKE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        let byte = 1u8;
        // SAFETY: write(2) is async-signal-safe; the fd is the wake-up pipe's non-blocking write end.
        unsafe { libc::write(fd, std::ptr::addr_of!(byte).cast(), 1) };
    }
}

/// The error for the failed system call `what`, with what the operating system said.
fn os_error(what: &str) -> StopError {
    StopError::Os(format!("{what}: {}", std::io::Error::last_os_error()))
}

/// The wake-up pipe as `[read end, write end]`, whose ends close on exec and whose write end never blocks the handler.
fn wake_pipe() -> Result<[RawFd; 2], StopError> {
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: `fds` has room for the two fds pipe fills.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(os_error("pipe"));
    }
    for fd in fds {
        // SAFETY: fcntl on the fds just made, with integer arguments.
        let (flags, status) = unsafe { (libc::fcntl(fd, libc::F_GETFD), libc::fcntl(fd, libc::F_GETFL)) };
        // SAFETY: as above.
        let set = flags >= 0 && status >= 0 && unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } == 0;
        // The write end never blocks the handler.
        // SAFETY: as above.
        if !set || (fd == fds[1] && unsafe { libc::fcntl(fd, libc::F_SETFL, status | libc::O_NONBLOCK) } != 0) {
            return Err(os_error("fcntl"));
        }
    }
    Ok(fds)
}

/// Makes SIGTERM run [`on_term`].
fn point_term_at_handler() -> Result<(), StopError> {
    // SAFETY: `action` is plain data; the handler only calls async-signal-safe functions.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = on_term as extern "C" fn(libc::c_int) as libc::sighandler_t;
    action.sa_flags = libc::SA_RESTART;
    // SAFETY: `action.sa_mask` is a valid sigset to empty.
    unsafe { libc::sigemptyset(&mut action.sa_mask) };
    // SAFETY: `action` is valid for the call; the old action is not asked for.
    if unsafe { libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) } != 0 {
        return Err(os_error("sigaction"));
    }
    Ok(())
}

/// The process's stop signal. Waiting for it never consumes it: once TERM came, every wait returns at once.
#[derive(Debug)]
pub struct StopSignal {
    wake_read: RawFd,
}

impl StopSignal {
    /// Installs the SIGTERM handler, once in this process. The default action (ending at once) is replaced: the job decides how it ends.
    pub fn install() -> Result<StopSignal, StopError> {
        if INSTALLED.swap(true, Ordering::SeqCst) {
            return Err(StopError::AlreadyInstalled);
        }
        let installed = wake_pipe().and_then(|[wake_read, wake_write]| {
            WAKE_FD.store(wake_write, Ordering::SeqCst);
            point_term_at_handler()?;
            Ok(StopSignal { wake_read })
        });
        if installed.is_err() {
            INSTALLED.store(false, Ordering::SeqCst);
        }
        installed
    }

    /// Whether TERM has come.
    pub fn is_set(&self) -> bool {
        SIGNALLED_AT_NS.load(Ordering::SeqCst) >= 0
    }

    /// Waits up to `timeout` for TERM and says whether it has come.
    pub fn wait(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        while !self.is_set() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let mut poll = libc::pollfd { fd: self.wake_read, events: libc::POLLIN, revents: 0 };
            let millis = libc::c_int::try_from(left.as_millis().max(1)).unwrap_or(libc::c_int::MAX);
            // SAFETY: one valid pollfd; an interrupted wait (EINTR) just loops with the time that is left.
            unsafe { libc::poll(&mut poll, 1, millis) };
        }
        self.is_set()
    }

    /// The time since TERM came (`None` before).
    pub fn since_signal(&self) -> Option<Duration> {
        let at = SIGNALLED_AT_NS.load(Ordering::SeqCst);
        (at >= 0).then(|| Duration::from_nanos(u64::try_from(monotonic_ns().saturating_sub(at)).unwrap_or(0)))
    }

    /// What is left of the grace (`None` before TERM; zero once the watcher may force the job down).
    pub fn remaining_grace(&self) -> Option<Duration> {
        self.since_signal().map(|since| STOP_GRACE.saturating_sub(since))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_grace_is_the_policys_stop_grace_less_the_sweep_margin() {
        assert_eq!(STOP_GRACE_MS, 10_000 - 1_500);
        assert_eq!(STOP_GRACE, Duration::from_millis(8_500));
    }

    /// The one test in this process that installs the handler (there is one stop signal per process; the binary's tests cover the rest).
    #[test]
    fn a_term_is_recorded_wakes_every_wait_and_leaves_the_rest_of_the_grace() {
        let stop = StopSignal::install().unwrap();
        assert_eq!(StopSignal::install().unwrap_err(), StopError::AlreadyInstalled);
        assert!(!stop.is_set() && stop.since_signal().is_none() && stop.remaining_grace().is_none());
        assert!(!stop.wait(Duration::from_millis(30)));
        // SAFETY: raising a signal this process now handles.
        assert_eq!(unsafe { libc::raise(libc::SIGTERM) }, 0);
        assert!(stop.wait(Duration::from_secs(5)));
        assert!(stop.wait(Duration::ZERO), "a wait never consumes the stop");
        assert!(stop.since_signal().unwrap() < Duration::from_secs(5));
        let left = stop.remaining_grace().unwrap();
        assert!(left <= STOP_GRACE && left > STOP_GRACE - Duration::from_secs(5), "{left:?}");
    }
}
