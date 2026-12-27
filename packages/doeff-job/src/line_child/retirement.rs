//! Taking a child down in steps.

use std::time::Duration;

use super::process::{Process, Signal};
use super::watched::Watched;

/// How far the ladder is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ladder {
    NotStarted,
    Climbing,
    Over,
}

/// The ladder that takes one child down, climbed once.
pub struct Retirement {
    grace: Duration,
    ladder: Watched<Ladder>,
}

impl Retirement {
    /// A ladder nobody climbs yet.
    pub fn new(grace: Duration) -> Self {
        Retirement { grace, ladder: Watched::new(Ladder::NotStarted) }
    }

    /// Whether the caller is the one to climb (`false` when someone else is or was). It calls [`finish`](Self::finish) at the end.
    pub fn begin(&self) -> bool {
        self.ladder.change(|ladder| {
            let first = *ladder == Ladder::NotStarted;
            if first {
                *ladder = Ladder::Climbing;
            }
            first
        })
    }

    /// Give back what [`begin`](Self::begin) gave, for a caller that cannot climb.
    pub fn give_back(&self) {
        self.ladder.change(|ladder| *ladder = Ladder::NotStarted);
    }

    /// Send `process` SIGTERM and SIGKILL, each only when it is not down after a grace. Returns once it is down or a last grace is over.
    pub fn take_down(&self, process: &Process) {
        for step in [Signal::Terminate, Signal::Kill] {
            if !process.down_within(self.grace) {
                process.signal(step);
            }
        }
        process.down_within(self.grace);
    }

    /// Say that the climb is over.
    pub fn finish(&self) {
        self.ladder.change(|ladder| *ladder = Ladder::Over);
    }

    /// Whether the ladder is over (`false` when nobody climbed it).
    pub fn is_over(&self) -> bool {
        self.ladder.read(|ladder| *ladder == Ladder::Over)
    }

    /// Block until nobody is climbing.
    pub fn wait_for_climber(&self) {
        self.ladder.wait(Duration::MAX, |ladder| *ladder != Ladder::Climbing);
    }
}
