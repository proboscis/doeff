//! The identity of a file for a memo key: its path, size and modification time, so a file written after it was read is read again.

use std::path::{Path, PathBuf};

/// The identity of the file at `path` (None when it cannot be read).
pub fn stamp(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(format!("{}\0{}\0{}", path.display(), meta.len(), modified.as_nanos()))
}

/// The identities of all of `files` together, as the key of something built from the files as a whole (None when one of them cannot be read).
pub fn stamps(files: &[(String, PathBuf)]) -> Option<String> {
    files.iter().map(|(rel, path)| stamp(path).map(|stamp| format!("{rel}\0{stamp}"))).collect::<Option<Vec<String>>>().map(|all| all.join("\u{1}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_changed_has_another_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.hy");
        std::fs::write(&path, "(defk a [] 1)").unwrap();
        let before = stamp(&path).unwrap();
        std::fs::write(&path, "(defk a [] 12)").unwrap();
        assert_ne!(stamp(&path).unwrap(), before);
        assert!(stamp(&dir.path().join("missing.hy")).is_none());
        assert!(stamps(&[("a.hy".to_string(), path)]).is_some());
    }
}
