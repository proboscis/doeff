use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmLiveObjectCounts {
    pub live_segments: usize,
    pub live_continuations: usize,
    pub live_ir_streams: usize,
    pub in_place_reentries: usize,
    pub abandoned_transfer_branch_frees: usize,
}

static LIVE_SEGMENTS: AtomicUsize = AtomicUsize::new(0);
static LIVE_CONTINUATIONS: AtomicUsize = AtomicUsize::new(0);
static LIVE_IR_STREAMS: AtomicUsize = AtomicUsize::new(0);
static IN_PLACE_REENTRIES: AtomicUsize = AtomicUsize::new(0);
static ABANDONED_TRANSFER_BRANCH_FREES: AtomicUsize = AtomicUsize::new(0);

pub fn live_object_counts() -> VmLiveObjectCounts {
    VmLiveObjectCounts {
        live_segments: LIVE_SEGMENTS.load(Ordering::Relaxed),
        live_continuations: LIVE_CONTINUATIONS.load(Ordering::Relaxed),
        live_ir_streams: LIVE_IR_STREAMS.load(Ordering::Relaxed),
        in_place_reentries: IN_PLACE_REENTRIES.load(Ordering::Relaxed),
        abandoned_transfer_branch_frees: ABANDONED_TRANSFER_BRANCH_FREES.load(Ordering::Relaxed),
    }
}

pub(crate) fn register_segment() {
    LIVE_SEGMENTS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn unregister_segment() {
    LIVE_SEGMENTS.fetch_sub(1, Ordering::Relaxed);
}

pub(crate) fn register_continuation() {
    LIVE_CONTINUATIONS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn unregister_continuation() {
    LIVE_CONTINUATIONS.fetch_sub(1, Ordering::Relaxed);
}

pub(crate) fn register_ir_stream() {
    LIVE_IR_STREAMS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn unregister_ir_stream() {
    LIVE_IR_STREAMS.fetch_sub(1, Ordering::Relaxed);
}

pub(crate) fn record_in_place_reentry() {
    IN_PLACE_REENTRIES.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn record_abandoned_transfer_branch_free() {
    ABANDONED_TRANSFER_BRANCH_FREES.fetch_add(1, Ordering::Relaxed);
}

// -- Accumulated amount of work (#2670) --------------------------------
// Unlike the "currently live counts" above, these accumulate, without decreasing, the steps advanced and handler invocations made by every VM in the process.
// This lets a test's time budget be judged by a fixed count that does not fluctuate with machine load (budget.py in doeff-hy-pytest takes the difference before and after an interval).
// Each addition is a single Relaxed operation, so the always-on cost is nearly 0.

static VM_STEPS: AtomicU64 = AtomicU64::new(0);
static HANDLER_CALLS: AtomicU64 = AtomicU64::new(0);

/// Accumulated amount of work across every VM in the process - read before and after an interval, and the difference is that interval's work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmWorkCounts {
    pub steps: u64,
    pub handler_calls: u64,
}

/// Read the current accumulated counts.
pub fn work_counts() -> VmWorkCounts {
    VmWorkCounts {
        steps: VM_STEPS.load(Ordering::Relaxed),
        handler_calls: HANDLER_CALLS.load(Ordering::Relaxed),
    }
}

/// The VM advanced one step (entry of `VM::step`).
pub(crate) fn record_step() {
    VM_STEPS.fetch_add(1, Ordering::Relaxed);
}

/// The VM invoked a handler once (per call of `call_handler`).
pub(crate) fn record_handler_call() {
    HANDLER_CALLS.fetch_add(1, Ordering::Relaxed);
}

// -- Number of entries scanned in the continuation's fiber chain --------------
// Accumulates the number of entries visited each time a fiber is looked up by id within a detached fiber chain (DetachedFiberChain). This is to judge by count rather than
// by clock whether the work of traversing a chain once is proportional to the chain length (number of handler levels) or to its square (a test takes the difference before and after).
// One Relaxed addition per traversal.

static CHAIN_FIBER_PROBES: AtomicU64 = AtomicU64::new(0);

/// Accumulated number of entries visited to look up fibers within a chain.
pub fn chain_fiber_probes() -> u64 {
    CHAIN_FIBER_PROBES.load(Ordering::Relaxed)
}

/// Add `probes`, the number of entries visited during one traversal of a chain.
pub(crate) fn record_chain_fiber_probes(probes: u64) {
    if probes != 0 {
        CHAIN_FIBER_PROBES.fetch_add(probes, Ordering::Relaxed);
    }
}

// -- Steps by the handler that runs them ----------------------------------
// The step total above says how much the VM worked, not where. When a test's steps grow, the
// question is which handler grew them. While turned on (`set_handler_step_counts(true)` — the
// step-budget plugin turns it on for a run that asks for the breakdown), every step also adds 1 to
// the count of the handler whose body the step runs in (the innermost handler-body frame above the
// current point, see `VM::handler_step_label`), or to `PROGRAM_LABEL` when the step runs in a
// program that is in no handler's body. Turned off (the default), a step reads one Relaxed flag
// and nothing else, and the step total is the same either way: counting adds no step.

/// The label of the steps that run in no handler's body (a program, a task's body, a resumed
/// continuation).
pub const PROGRAM_LABEL: &str = "(program)";

static HANDLER_STEPS_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static HANDLER_STEPS: std::sync::Mutex<Option<std::collections::HashMap<std::sync::Arc<str>, u64>>> =
    std::sync::Mutex::new(None);

/// Turn the per-handler step counts on or off for the process (the counts so far are kept —
/// a reader takes the difference of two reads, like `work_counts`).
pub fn set_handler_step_counts(on: bool) {
    HANDLER_STEPS_ON.store(on, Ordering::Relaxed);
}

/// True while every step is also counted by its handler.
pub fn handler_step_counts_on() -> bool {
    HANDLER_STEPS_ON.load(Ordering::Relaxed)
}

/// The steps counted by handler so far (cumulative, never decreasing; only the steps taken while
/// the counts were on), in no particular order.
pub fn handler_step_counts() -> Vec<(String, u64)> {
    let table = HANDLER_STEPS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    table
        .as_ref()
        .map(|counts| {
            counts
                .iter()
                .map(|(label, steps)| (label.to_string(), *steps))
                .collect()
        })
        .unwrap_or_default()
}

/// One step ran in the body of the handler `label` (`None` = in no handler's body).
pub(crate) fn record_handler_step(label: Option<&std::sync::Arc<str>>) {
    let mut table = HANDLER_STEPS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let counts = table.get_or_insert_with(std::collections::HashMap::new);
    let key: &str = label.map_or(PROGRAM_LABEL, |label| label.as_ref());
    match counts.get_mut(key) {
        Some(steps) => *steps += 1,
        None => {
            let owned: std::sync::Arc<str> = label.cloned().unwrap_or_else(|| PROGRAM_LABEL.into());
            counts.insert(owned, 1);
        }
    }
}
