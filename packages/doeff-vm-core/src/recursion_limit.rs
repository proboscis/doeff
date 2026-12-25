//! The limit on how deep programs may nest on one fiber.
//!
//! A program that yields a program pushes a frame on the fiber, on the heap: neither Python's
//! recursion limit nor the scheduler's step budget (read when a task wakes) ever sees a program
//! that keeps calling itself, so it grows until the process is out of memory. While a limit is
//! set, the push that takes a fiber past it ends the run with
//! `VMError::RecursionDepthExceeded`.
//!
//! One limit for the process, like `invariant_switch`: a test may build VMs of its own, and each
//! of them has to stop. With no limit (the default) a push reads one Relaxed atomic.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The value that means "no limit".
const NO_LIMIT: usize = 0;

static LIMIT: AtomicUsize = AtomicUsize::new(NO_LIMIT);

/// Set the most frames a fiber may hold, or remove the limit with `None`.
///
/// `Some(0)` is no limit a run could keep, so it also removes the limit.
pub fn set_recursion_depth_limit(limit: Option<usize>) {
    LIMIT.store(limit.unwrap_or(NO_LIMIT), Ordering::Relaxed);
}

/// The limit that a fiber of `depth` frames is past, or `None` when it is within the limit or no
/// limit is set.
#[inline]
pub(crate) fn limit_passed_by(depth: usize) -> Option<usize> {
    match LIMIT.load(Ordering::Relaxed) {
        NO_LIMIT => None,
        limit => (depth > limit).then_some(limit),
    }
}
