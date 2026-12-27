//! A value whose change wakes whoever waits for it.

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// A value under a lock, whose waiters look at it again after each change.
///
/// The only way to change it is [`Watched::change`], which wakes the waiters, so a change that wakes nobody cannot be written.
#[derive(Default)]
pub struct Watched<T> {
    value: Mutex<T>,
    changed: Condvar,
}

/// Wakes the waiters when it goes.
struct Waking<'a>(&'a Condvar);

impl Drop for Waking<'_> {
    /// Wake everyone who waits for the value.
    fn drop(&mut self) {
        self.0.notify_all();
    }
}

impl<T> Watched<T> {
    /// `value`, watched.
    pub fn new(value: T) -> Self {
        Watched { value: Mutex::new(value), changed: Condvar::new() }
    }

    /// What `look` reads from the value.
    pub fn read<R>(&self, look: impl FnOnce(&T) -> R) -> R {
        look(&self.lock())
    }

    /// What `change` answers after changing the value. The waiters are woken also when it panics.
    pub fn change<R>(&self, change: impl FnOnce(&mut T) -> R) -> R {
        let _waking = Waking(&self.changed);
        change(&mut self.lock())
    }

    /// Whether `ready` holds for the value, waiting for at most `limit` until it does.
    pub fn wait(&self, limit: Duration, ready: impl Fn(&T) -> bool) -> bool {
        let waited = self.changed.wait_timeout_while(self.lock(), limit, |value| !ready(value));
        ready(&waited.unwrap_or_else(|poisoned| poisoned.into_inner()).0)
    }

    /// The lock on the value, kept usable after a thread panicked while it held it.
    fn lock(&self) -> MutexGuard<'_, T> {
        self.value.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
