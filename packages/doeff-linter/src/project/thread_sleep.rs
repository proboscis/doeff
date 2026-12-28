//! Tells whether a piece of work was a wait: whether its thread slept, neither on the CPU nor waiting for a CPU turn.
//!
//! A wait served by another process (a FUSE file system, a socket) leaves no other mark on the thread that waits, and a busy machine lengthens the wall time of every piece of work alike.

use std::time::Duration;

/// The shortest sleep that counts as a wait.
pub(super) const SLEPT: Duration = Duration::from_millis(5);

/// The time this thread has been on the CPU or waiting for a CPU turn so far (the first two fields of `/proc/thread-self/schedstat`, in ns). None on machines where it cannot be read.
pub(super) fn thread_scheduled() -> Option<Duration> {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    let mut fields = text.split_whitespace().map(|field| field.parse::<u64>().ok());
    Some(Duration::from_nanos(fields.next()??.checked_add(fields.next()??)?))
}

thread_local! {
    /// `thread_scheduled` when this thread was last asked whether it slept (None before the first work).
    static SCHEDULED: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// Whether this thread slept through `SLEPT` or more of the work that took `took` and has just finished.
///
/// All the time scheduled since the last ask is taken off, also that of work between: `/proc` is read only for work long enough to matter, and a sleep is never told where there was none.
pub(super) fn slept(took: Duration) -> bool {
    if took < SLEPT {
        return false;
    }
    let Some(now) = thread_scheduled() else { return false };
    let before = SCHEDULED.replace(Some(now)).unwrap_or_default();
    took.saturating_sub(now.saturating_sub(before)) >= SLEPT
}
