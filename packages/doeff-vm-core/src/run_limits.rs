//! The limits that end a program which grows without an end.
//!
//! One counts the frames on one fiber, the other the fibers one VM holds at a time.
//!
//! A program that yields a program pushes a frame on the fiber, on the heap: neither Python's
//! recursion limit nor the scheduler's step budget (read when a task wakes) ever sees a program
//! that keeps calling itself, so it grows until the process is out of memory. When each call
//! installs a handler of its own, every level is on a new fiber and no fiber gets deep, so the
//! fibers are counted too. While the limits are set, the push or the fiber that goes past one ends
//! the run with `VMError::RunLimitExceeded`.
//!
//! One pair of limits for the process, like `invariant_switch`: a test may build VMs of its own,
//! and each of them has to stop. With no limits (the default) a check reads one Relaxed atomic.

use std::sync::atomic::{AtomicUsize, Ordering};

use crate::error::VMError;

/// The value that means "no limit".
const NO_LIMIT: usize = 0;

static FRAMES_ON_ONE_FIBER: AtomicUsize = AtomicUsize::new(NO_LIMIT);
static LIVE_FIBERS: AtomicUsize = AtomicUsize::new(NO_LIMIT);

/// What a limit counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunLimit {
    /// The program frames nested on one fiber.
    FramesOnOneFiber,
    /// The fibers a VM holds, the ones captured in a live continuation included.
    LiveFibers,
}

/// The most a run may hold of each thing that is counted. A zero is no limit a run could keep, so
/// it means "no limit".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunLimits {
    pub frames_on_one_fiber: usize,
    pub live_fibers: usize,
}

/// Set both limits, or remove both with `None`.
pub fn set_run_limits(limits: Option<RunLimits>) {
    let limits = limits.unwrap_or(RunLimits {
        frames_on_one_fiber: NO_LIMIT,
        live_fibers: NO_LIMIT,
    });
    FRAMES_ON_ONE_FIBER.store(limits.frames_on_one_fiber, Ordering::Relaxed);
    LIVE_FIBERS.store(limits.live_fibers, Ordering::Relaxed);
}

/// The error for a run that holds `count` of what `counted` counts, or `None` when that is within
/// the limit or no limit is set.
#[inline]
pub(crate) fn exceeded(counted: RunLimit, count: usize) -> Option<VMError> {
    let limit = match counted {
        RunLimit::FramesOnOneFiber => &FRAMES_ON_ONE_FIBER,
        RunLimit::LiveFibers => &LIVE_FIBERS,
    }
    .load(Ordering::Relaxed);
    (limit != NO_LIMIT && count > limit).then(|| VMError::RunLimitExceeded {
        counted,
        count,
        limit,
    })
}
