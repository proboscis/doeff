//! The runs that wait for a host's answer.

use super::cpu_budget::CpuBudget;
use super::socket::{Caller, Listener, SocketName};
use super::wire::{Asked, Call, Reply, Said};
use crate::path_dep_flag::PathDependencyDirs;

/// How many callers one host takes in at most, answered or not (the land gate starts two runs side by side).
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

    /// The name the guest is called at when it takes the place of a host told `host` (None when it cannot: it does not read all the host reads and more, or it holds no name).
    fn as_host(&self, host: &PathDependencyDirs) -> Option<SocketName> {
        let reads_more = !self.reads_within(host) && host.reads_no_more_than(&self.call.asked.named);
        self.call.hosts_at.as_deref().filter(|_| reads_more).and_then(SocketName::of)
    }
}

/// The guests of one host.
pub(super) struct Guests {
    /// Where the guests call (None once no more are taken in, by which the name is free for another run).
    listener: Option<Listener>,
    /// How many more callers are taken in.
    places: usize,
    /// What the host is told about the path dependencies.
    host: PathDependencyDirs,
    waiting: Vec<Guest>,
    /// The CPU time the host has used and may use.
    pub(super) budget: fn() -> CpuBudget,
}

impl Guests {
    /// The guests that call `listener`, of which none is taken in yet.
    pub(super) fn of(listener: Listener, host: PathDependencyDirs) -> Self {
        Self { listener: Some(listener), places: MAX_GUESTS, host, waiting: Vec::new(), budget: CpuBudget::of_this_process }
    }

    /// The guests that wait with those that have called by now, taken out of this record. No more are taken in after `MAX_GUESTS` callers.
    fn taken(&mut self) -> Vec<Guest> {
        let mut guests = std::mem::take(&mut self.waiting);
        let callers: Vec<Caller> = self.listener.iter().flat_map(|listener| std::iter::from_fn(|| listener.next_caller())).take(self.places).collect();
        self.places -= callers.len();
        if self.places == 0 {
            self.listener = None;
        }
        // A caller that cannot be understood is dropped: its connection is closed without an answer, by which it knows to judge for itself.
        guests.extend(callers.into_iter().filter_map(Guest::of));
        guests
    }

    /// Brings the guests that wait up to date with those that have called by now and those the host will answer. Whether there is anything to look at again: a guest that waits, or a name to call.
    ///
    /// The host answers a guest that reads nothing more than itself, as long as there is room for it. Any other is dropped at once, so that it judges beside the host and not after it: one that reads more
    /// would cost more than a run of its own saves. The room only shrinks, so without it the name is let go too and no caller is read any more.
    pub(super) fn look(&mut self) -> bool {
        if !(self.budget)().may_take_a_guest() {
            self.listener = None;
            self.waiting.clear();
            return false;
        }
        let mut guests = self.taken();
        guests.retain(|guest| guest.reads_within(&self.host));
        self.waiting = guests;
        self.listener.is_some() || !self.waiting.is_empty()
    }

    /// The name to call a guest at that has called by now and was told to take the host's place (None when none can take it or it could not be told).
    pub(super) fn give_place(&mut self) -> Option<SocketName> {
        let mut guests = self.taken();
        let found = guests.iter().enumerate().find_map(|(place, guest)| Some((place, guest.as_host(&self.host)?)));
        let told = found.and_then(|(place, name)| guests.remove(place).caller.reply(&serde_json::to_vec(&Reply::HostInstead).ok()?).map(|()| name));
        self.waiting = guests;
        told
    }

    /// Sends each guest what `answer` makes of its question, as long as there is room for it.
    pub(super) fn answer_all(self, answer: impl Fn(&Asked) -> Option<Said>) {
        for guest in self.waiting {
            if !(self.budget)().may_take_a_guest() {
                break;
            }
            // A guest that is not answered judges for itself, so there is nothing to report here.
            let Some(said) = answer(&guest.call.asked) else { break };
            let _ = serde_json::to_vec(&Reply::Said(said)).ok().and_then(|reply| guest.caller.reply(&reply));
        }
    }
}
