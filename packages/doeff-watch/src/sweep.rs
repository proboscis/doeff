//! The sweep of the `--fetch` store: before the watcher starts a fetched binary, the entries of older versions are removed, keeping the one it
//! starts and the one before it (the version a rollback or a still-running job may use). Only entries named by a digest (64 lower-case hex digits,
//! the store's own naming) are looked at, so a partial file of a running fetch (`<digest>.part.<pid>`) and anything else in the directory stay.
//!
//! A sweep never stops a start: an entry that cannot be removed (in use, no permission, not a file) is reported and the rest is still swept.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// How many entries other than the one being started stay (the newest by modification time).
pub const KEPT_BESIDES_CURRENT: usize = 1;

/// What one sweep did.
#[derive(Debug, Default, PartialEq)]
pub struct Swept {
    pub removed: Vec<PathBuf>,
    /// The entries that could not be removed, each with the reason.
    pub refused: Vec<(PathBuf, String)>,
}

/// Whether a name is a digest the store gave (64 lower-case hex digits).
fn is_digest_name(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The store's entries named by a digest other than `current`, the newest first (a tie is broken by the name, so the order is fixed).
fn others(dir: &Path, current: &Path) -> io::Result<Vec<(SystemTime, PathBuf)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let named = entry.file_name().to_str().is_some_and(is_digest_name);
        if named && path != current {
            let modified = fs::symlink_metadata(&path).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            found.push((modified, path));
        }
    }
    found.sort_by(|a, b| b.cmp(a));
    Ok(found)
}

/// Removes, with `remove`, every digest-named entry of `dir` except `current` and the newest other one.
pub fn swept(dir: &Path, current: &Path, remove: &mut dyn FnMut(&Path) -> io::Result<()>) -> Swept {
    let mut result = Swept::default();
    let found = match others(dir, current) {
        Ok(found) => found,
        Err(error) => {
            result.refused.push((dir.to_path_buf(), format!("cannot read the store: {error}")));
            return result;
        }
    };
    for (_, path) in found.into_iter().skip(KEPT_BESIDES_CURRENT) {
        match remove(&path) {
            Ok(()) => result.removed.push(path),
            Err(error) => result.refused.push((path, error.to_string())),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn digest(n: u8) -> String {
        format!("{n:02x}").repeat(32)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("doeff-watch-sweep-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Puts a file named by `digest(n)` whose modification time is `age` seconds before a fixed moment (a larger age is older).
    fn put(dir: &Path, n: u8, age: u64) -> PathBuf {
        let path = dir.join(digest(n));
        fs::write(&path, b"\x7fELF").unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000_000 - age)).unwrap();
        path
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        names.sort();
        names
    }

    fn really(path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    #[test]
    fn with_three_or_more_older_files_only_the_current_and_the_one_before_stay() {
        let dir = scratch("keep-two");
        let current = put(&dir, 5, 0);
        put(&dir, 1, 400);
        put(&dir, 2, 300);
        put(&dir, 3, 200);
        let before = put(&dir, 4, 100);
        let result = swept(&dir, &current, &mut really);
        assert_eq!(result.removed.len(), 3);
        assert!(result.refused.is_empty());
        let mut stay = vec![digest(4), digest(5)];
        stay.sort();
        assert_eq!(names(&dir), stay);
        assert!(before.exists() && current.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_current_stays_even_when_it_is_the_oldest_and_the_newest_other_is_the_one_before() {
        let dir = scratch("current-oldest");
        let current = put(&dir, 1, 900);
        put(&dir, 2, 300);
        put(&dir, 3, 200);
        put(&dir, 4, 100);
        swept(&dir, &current, &mut really);
        let mut stay = vec![digest(1), digest(4)];
        stay.sort();
        assert_eq!(names(&dir), stay);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_or_fewer_files_are_all_kept() {
        let dir = scratch("few");
        let current = put(&dir, 2, 0);
        put(&dir, 1, 100);
        assert_eq!(swept(&dir, &current, &mut really), Swept::default());
        assert_eq!(names(&dir).len(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn entries_that_are_not_named_by_a_digest_are_never_touched() {
        let dir = scratch("strangers");
        let current = put(&dir, 5, 0);
        put(&dir, 1, 300);
        put(&dir, 2, 200);
        for stranger in [format!("{}.part.123", digest(9)), "notes.txt".to_string(), "A".repeat(64), "a".repeat(63)] {
            fs::write(dir.join(stranger), b"x").unwrap();
        }
        swept(&dir, &current, &mut really);
        assert_eq!(names(&dir).len(), 2 + 4, "the current, the one before and the four strangers");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_cannot_be_removed_is_reported_and_the_others_are_still_swept() {
        let dir = scratch("refused");
        let current = put(&dir, 5, 0);
        put(&dir, 1, 400);
        let stuck = put(&dir, 2, 300);
        put(&dir, 3, 200);
        put(&dir, 4, 100);
        let mut refuse_stuck = |path: &Path| if path == stuck { Err(io::Error::from(io::ErrorKind::PermissionDenied)) } else { fs::remove_file(path) };
        let result = swept(&dir, &current, &mut refuse_stuck);
        assert_eq!(result.refused.len(), 1);
        assert_eq!(result.refused[0].0, stuck);
        assert_eq!(result.removed.len(), 2, "the two other old files went");
        assert!(stuck.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_store_that_cannot_be_read_is_reported_not_fatal() {
        let dir = scratch("unreadable").join("missing");
        let result = swept(&dir, &dir.join(digest(1)), &mut really);
        assert!(result.removed.is_empty());
        assert_eq!(result.refused.len(), 1);
        assert!(result.refused[0].1.contains("cannot read the store"));
    }
}
