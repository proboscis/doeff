//! Steps counted by the handler whose body runs them.
//!
//! The step total (`memory_stats::work_counts`) says how much the VM worked, not where. When a
//! test's steps grow, the question is which handler grew them. While turned on
//! (`set_handler_step_counts(true)` — the step-budget plugin turns it on for a run that asks for
//! the breakdown), every step also adds 1 to the count of the handler whose body the step runs in
//! (the innermost handler-body frame above the current point, see `VM::handler_step_label`), or
//! to `PROGRAM_LABEL` when the step runs in a program that is in no handler's body. Turned off
//! (the default), a step reads one Relaxed flag and nothing else, and the step total is the same
//! either way: counting adds no step.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::ids::Marker;
use crate::value::CallableRef;

/// The label of the steps that run in no handler's body (a program, a task's body, a resumed
/// continuation).
pub const PROGRAM_LABEL: &str = "(program)";

static HANDLER_STEPS_ON: AtomicBool = AtomicBool::new(false);
static HANDLER_STEPS: Mutex<Option<HashMap<Arc<str>, u64>>> = Mutex::new(None);

/// Switch the per-handler step counts of the process on or off.
///
/// The counts so far are kept: a reader takes the difference of two reads, like `work_counts`.
pub fn set_handler_step_counts(on: bool) {
    HANDLER_STEPS_ON.store(on, Ordering::Relaxed);
}

/// Whether the per-handler step counts are on.
pub fn handler_step_counts_enabled() -> bool {
    HANDLER_STEPS_ON.load(Ordering::Relaxed)
}

/// The cumulative steps by handler, in no particular order.
///
/// Only the steps taken while the counts were on are in it; it never decreases.
pub fn handler_step_counts() -> Vec<(String, u64)> {
    let table = HANDLER_STEPS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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

/// Count one step for the handler `label_of` names, while the counts are on.
///
/// `label_of` gives the handler whose body the step runs in (`None` = in no handler's body); it is
/// called only while the counts are on, so a step with the counts off reads the flag and nothing
/// else.
pub(crate) fn count_step(label_of: impl FnOnce() -> Option<Arc<str>>) {
    if !HANDLER_STEPS_ON.load(Ordering::Relaxed) {
        return;
    }
    let label = label_of();
    let mut table = HANDLER_STEPS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let counts = table.get_or_insert_with(HashMap::new);
    let key: &str = label.as_deref().unwrap_or(PROGRAM_LABEL);
    match counts.get_mut(key) {
        Some(steps) => *steps += 1,
        None => {
            counts.insert(label.unwrap_or_else(|| PROGRAM_LABEL.into()), 1);
        }
    }
}

/// The handler a generator handler's body runs for.
///
/// The marker of its prompt boundary tells its body from the continuation it resumed; the name
/// is the count's label.
#[derive(Debug, Clone)]
pub struct HandlerDispatchLabel {
    pub(crate) marker: Marker,
    pub(crate) name: Arc<str>,
}

/// The label a generator handler's body frame carries while the per-handler step counts are on.
///
/// `None` while the counts are off: the dispatch then reads no name, so a run without the counts
/// does the same work as before.
pub(crate) fn dispatch_label(
    handled_marker: Option<Marker>,
    handler: &CallableRef,
) -> Option<HandlerDispatchLabel> {
    if !HANDLER_STEPS_ON.load(Ordering::Relaxed) {
        return None;
    }
    let marker = handled_marker?;
    let name = handler.name().unwrap_or_else(|| format!("{handler:?}"));
    Some(HandlerDispatchLabel {
        marker,
        name: name.into(),
    })
}
