//! The count of the facts this process found in the cache against those it had to make.

use std::sync::atomic::{AtomicUsize, Ordering};

/// The facts found in the cache.
static FOUND: AtomicUsize = AtomicUsize::new(0);
/// The facts the cache did not have.
static MADE: AtomicUsize = AtomicUsize::new(0);

/// How often the cache had the fact that was asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Answers {
    pub found: usize,
    pub made: usize,
}

impl Answers {
    /// The answers of this process up to now.
    pub fn so_far() -> Self {
        Self { found: FOUND.load(Ordering::Relaxed), made: MADE.load(Ordering::Relaxed) }
    }

    /// The answers of these that came after `earlier`.
    pub fn since(self, earlier: Self) -> Self {
        Self { found: self.found - earlier.found, made: self.made - earlier.made }
    }
}

/// Adds to the answers of this process the `hits` facts of `kind` found in the cache with the `misses` that were made, told to `timing` under the name of the kind (each one is made when the cache is off).
pub(super) fn count(kind: &str, hits: usize, misses: usize) {
    crate::timing::count(&format!("facts-cache.{kind}"), "hits", hits);
    crate::timing::count(&format!("facts-cache.{kind}"), "misses", misses);
    FOUND.fetch_add(hits, Ordering::Relaxed);
    MADE.fetch_add(misses, Ordering::Relaxed);
}
