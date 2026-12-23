//! The identity of a file, as the facts cache on disk and the gate's memo both see it: its size and modification time, so a file written after it was read is read again.

use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

/// The quick-check identity of one file (size, mtime ns).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp {
    len: u64,
    mtime_ns: u128,
}

/// The identity of the file at `path` (None when it cannot be read).
pub fn stamp_of(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ns = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some(Stamp { len: meta.len(), mtime_ns })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_changed_has_another_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.hy");
        std::fs::write(&path, "(defk a [] 1)").unwrap();
        let before = stamp_of(&path).unwrap();
        std::fs::write(&path, "(defk a [] 12)").unwrap();
        assert_ne!(stamp_of(&path).unwrap(), before);
        assert!(stamp_of(&dir.path().join("missing.hy")).is_none());
    }
}
