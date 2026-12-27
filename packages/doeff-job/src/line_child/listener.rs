//! What the owner of a child hears of it.

use super::lines::Line;

/// What the owner of a child is told.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// One line of stdout.
    Line(Line),
    /// The end, told once: the exit code (`None` when the child did not go down) and the last lines of its stderr.
    Ended { code: Option<i32>, stderr_tail: String },
    /// The child went down, or the ladder is over. Told up to twice, without waiting for the end of stdout.
    Changed,
}

/// The owner of a child.
pub trait Listener: Send + Sync + 'static {
    /// Take one event, or say why it cannot be taken. Called from the threads of the child, never under a lock of it.
    fn tell(&self, event: Event) -> Result<(), String>;
}
