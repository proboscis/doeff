//! The runs that wait for a host's answer.

use super::cpu_budget::CpuBudget;
use super::socket::{Caller, Listener};
use super::wire::{Asked, Call, Reply, Said};
use crate::path_dep_flag::PathDependencyDirs;

/// How many guests one host has at most (the land gate starts two runs side by side).
const MAX_GUESTS: usize = 8;

/// A run that waits for the host's answer.
struct Guest {
    caller: Caller,
    call: Call,
}

impl Guest {
    /// The guest `caller` is (None when its question cannot be understood).
    fn of(mut caller: Caller) -> Option<Self> {
        let call = serde_json::from_slice(&caller.asked()?).ok()?;
        Some(Self { caller, call })
    }

    /// Whether the guest reads nothing that a host told `host` does not.
    fn reads_within(&self, host: &PathDependencyDirs) -> bool {
        self.call.asked.named.reads_no_more_than(host)
    }

    /// Whether the guest can take the place of a host told `host`: it reads all the host reads and more.
    fn can_replace(&self, host: &PathDependencyDirs) -> bool {
        self.call.can_host && !self.reads_within(host) && host.reads_no_more_than(&self.call.asked.named)
    }
}

/// The guests of one host.
pub(super) struct Guests {
    listener: Listener,
    /// What the host is told about the path dependencies.
    host: PathDependencyDirs,
    waiting: Vec<Guest>,
    /// The CPU time the host has used and may use.
    pub(super) budget: fn() -> CpuBudget,
}

impl Guests {
    /// The guests that call `listener`, of which none is taken in yet.
    pub(super) fn of(listener: Listener, host: PathDependencyDirs) -> Self {
        Self { listener, host, waiting: Vec::new(), budget: CpuBudget::of_this_process }
    }

    /// Adds the guests that have called by now to those that wait.
    fn take_in(&mut self) {
        // A caller that cannot be understood is dropped: its connection is closed without an answer, by which it knows to judge for itself.
        let callers = std::iter::from_fn(|| self.listener.next_caller()).take(MAX_GUESTS.saturating_sub(self.waiting.len()));
        self.waiting.extend(callers.filter_map(Guest::of));
    }

    /// Brings the guests that wait up to date with those that have called by now and those the host will answer.
    ///
    /// The host answers a guest that reads nothing more than itself, as long as there is room for it. Any other is dropped at once, so that it judges beside the host and not after it: one that reads more
    /// would cost more than a run of its own saves.
    pub(super) fn look(&mut self) {
        self.take_in();
        let room = (self.budget)().has_room_for_a_guest();
        self.waiting.retain(|guest| room && guest.reads_within(&self.host));
    }

    /// Tells a guest that has called by now and can take the host's place to do so (None when there is none or it could not be told).
    pub(super) fn give_place(&mut self) -> Option<()> {
        self.take_in();
        let place = self.waiting.iter().position(|guest| guest.can_replace(&self.host))?;
        self.waiting.remove(place).caller.reply(&serde_json::to_vec(&Reply::HostInstead).ok()?)
    }

    /// Sends each guest what `answer` makes of its question, as long as there is room for it.
    pub(super) fn answer_all(self, answer: impl Fn(&Asked) -> Said) {
        for guest in self.waiting {
            if (self.budget)().has_room_for_a_guest() {
                // A guest that is not answered judges for itself, so there is nothing to report here.
                let _ = serde_json::to_vec(&Reply::Said(answer(&guest.call.asked))).ok().and_then(|reply| guest.caller.reply(&reply));
            }
        }
    }
}
