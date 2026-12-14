//! Byte-offset to 1-based line-number index for the entity_cohesion readers.

/// The 1-based line of a byte offset.
pub(crate) struct Lines {
    starts: Vec<usize>,
}

impl Lines {
    /// Builds a line-start index from `source`.
    pub(crate) fn new(source: &str) -> Lines {
        let mut starts = vec![0];
        starts.extend(source.match_indices('\n').map(|(at, _)| at + 1));
        Lines { starts }
    }

    /// Returns the 1-based line number containing byte `offset`.
    pub(crate) fn line(&self, offset: usize) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    }
}
