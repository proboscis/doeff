//! The plain text of the files of the tree after the change that are not read as Hy (a config, a document), each read at most once.

use std::collections::BTreeMap;

use crate::git::{CommitTree, FileRead};

/// The text of files of the tree after the change, each read at most once.
pub(super) struct FileTexts<'a, 'c> {
    tree: &'a CommitTree<'c>,
    read: BTreeMap<String, Option<String>>,
}

impl<'a, 'c> FileTexts<'a, 'c> {
    /// The files of `tree`, none read yet.
    pub(super) fn new(tree: &'a CommitTree<'c>) -> Self {
        FileTexts { tree, read: BTreeMap::new() }
    }

    /// How many files were read.
    pub(super) fn len(&self) -> usize {
        self.read.len()
    }

    /// The text of the file `path` (None when it cannot be read as text), read on the first call.
    pub(super) fn get(&mut self, path: &str) -> Option<&str> {
        let tree = self.tree;
        let text = self.read.entry(path.to_string()).or_insert_with(|| match tree.read(path) {
            FileRead::Present(text) => Some(text),
            FileRead::Absent | FileRead::Unreadable(_) | FileRead::Link(_) => None,
        });
        text.as_deref()
    }
}
