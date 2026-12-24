//! The runs that wait for a host's answer.

use super::cpu_budget::{CpuBudget, GuestCost};
use super::socket::{Caller, Listener};
use super::wire::{Asked, Call, Reply, Said};
use crate::path_dep_flag::PathDependencyDirs;

/// How many guests one host has at most (the land gate starts two runs side by side).
const MAX_GUESTS: usize = 8;

/// A run that waits for the host's answer.
struct Guest {
    caller: Caller,
    call: Call,
    cost: GuestCost,
}

impl Guest {
    /// The guest `caller` is to a host told `host` about the path dependencies (None when its question cannot be understood).
    fn of(mut caller: Caller, host: &PathDependencyDirs) -> Option<Self> {
        let call: Call = serde_json::from_slice(&caller.asked()?).ok()?;
        let cost = if call.asked.named.reads_no_more_than(host) { GuestCost::WithinHost } else { GuestCost::BeyondHost };
        Some(Self { caller, call, cost })
    }

    /// Whether the guest can take the place of a host told `host`: it reads all the host reads and more.
    fn can_replace(&self, host: &PathDependencyDirs) -> bool {
        self.call.can_host && matches!(self.cost, GuestCost::BeyondHost) && host.reads_no_more_than(&self.call.asked.named)
    }
}

/// The guests of one host.
pub(super) struct Guests {
    listener: Listener,
    /// What the host is told about the path dependencies, by which a guest's cost is told.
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

    /// Takes in the guests that have called by now, then drops each there is no room for (its connection is closed without an answer, by which it knows to judge for itself).
    pub(super) fn look(&mut self) {
        // A caller that cannot be understood is dropped like one there is no room for.
        let callers = std::iter::from_fn(|| self.listener.next_caller()).take(MAX_GUESTS.saturating_sub(self.waiting.len()));
        self.waiting.extend(callers.filter_map(|caller| Guest::of(caller, &self.host)));
        let budget = (self.budget)();
        self.waiting.retain(|guest| budget.has_room(guest.cost));
    }

    /// The connection of a guest that can take the host's place, taken out of those that wait (None when there is none).
    pub(super) fn take_replacement(&mut self) -> Option<Caller> {
        let place = self.waiting.iter().position(|guest| guest.can_replace(&self.host))?;
        Some(self.waiting.remove(place).caller)
    }

    /// Sends each guest what `answer` makes of its question, as long as there is room for its cost.
    pub(super) fn answer_all(self, answer: impl Fn(&Asked) -> Said) {
        for guest in self.waiting {
            if (self.budget)().has_room(guest.cost) {
                // A guest that is not answered judges for itself, so there is nothing to report here.
                let _ = serde_json::to_vec(&Reply::Said(answer(&guest.call.asked))).ok().and_then(|reply| guest.caller.reply(&reply));
            }
        }
    }
}
