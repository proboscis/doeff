//! The dirs of a tree that hold a `Cargo.toml`, taken from the list of its files with no file read.

use std::collections::BTreeSet;

/// The file name of a manifest.
pub(super) const MANIFEST_NAME: &str = "Cargo.toml";

/// The dirs of a tree that hold a `Cargo.toml`.
#[derive(Debug)]
pub(super) struct ManifestDirs(BTreeSet<String>);

impl ManifestDirs {
    /// The dirs of the `Cargo.toml` files among `files` (the root is `""`).
    pub(super) fn of(files: &[String]) -> ManifestDirs {
        let named = files.iter().filter_map(|rel| rel.strip_suffix(MANIFEST_NAME)).filter(|head| head.is_empty() || head.ends_with('/'));
        ManifestDirs(named.map(|head| head.trim_end_matches('/').to_string()).collect())
    }

    /// Whether the tree has no `Cargo.toml` at all.
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether the dir holds a `Cargo.toml`.
    pub(super) fn contains(&self, dir: &str) -> bool {
        self.0.contains(dir)
    }

    /// The path of the `Cargo.toml` in the dir.
    pub(super) fn path_in(dir: &str) -> String {
        if dir.is_empty() {
            MANIFEST_NAME.to_string()
        } else {
            format!("{}/{}", dir, MANIFEST_NAME)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dirs_come_from_the_file_names_alone() {
        let files: Vec<String> = ["Cargo.toml", "a/Cargo.toml", "a/b/not-Cargo.toml", "a/src/lib.rs", "c/Cargo.toml.bak"].map(String::from).to_vec();
        let dirs = ManifestDirs::of(&files);
        assert!(dirs.contains("") && dirs.contains("a"));
        assert!(!dirs.contains("a/b") && !dirs.contains("c") && !dirs.is_empty());
        assert!(ManifestDirs::of(&files[2..]).is_empty());
        assert_eq!((ManifestDirs::path_in(""), ManifestDirs::path_in("a/b")), ("Cargo.toml".to_string(), "a/b/Cargo.toml".to_string()));
    }
}
