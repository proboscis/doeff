//! The files a run could not read while it looked up what another file holds.
//!
//! A rule that follows a name into another file reads less when that file cannot be read, and then finds nothing there. The file is told by name with the reason, beside `ProjectReport::errors`, so
//! that a run that could not look is told from a run that found nothing. It is not a finding, and it does not change the exit code: the place to fix is the unread file, which may belong to someone else.
//!
//! The files are kept by path until the run is told, so a file that several rules met is told once. A rule that has to say more than "not read" (which judgment is missing for its own file) says it itself.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::project::relative_path;
use crate::python_syntax::Unreadable;

/// A file that could not be read -> why (one reason per file, however many rules asked for it).
pub type Unread = BTreeMap<PathBuf, Unreadable>;

/// The line that tells each file of `unread` (spelled from `root` when it is inside, else as it is), in the order of the paths.
pub fn lines<'a>(root: &'a Path, unread: &'a Unread) -> impl Iterator<Item = String> + 'a {
    unread.iter().map(|(path, reason)| format!("{}: {}", relative_path(root, path).unwrap_or_else(|| path.display().to_string()), reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_told_with_its_name_from_the_root_and_the_reason() {
        let unread = Unread::from([
            (PathBuf::from("/repo/app/b.py"), Unreadable::NotPython("b".to_string())),
            (PathBuf::from("/elsewhere/c.py"), Unreadable::NotOpened("c".to_string())),
        ]);
        let told: Vec<String> = lines(Path::new("/repo"), &unread).collect();
        assert_eq!(told, ["/elsewhere/c.py: cannot read: c", "app/b.py: cannot read the Python syntax tree: b"]);
    }
}
