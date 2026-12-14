//! The Hy files of the tree after the change, each read and parsed at most once (their text, top-level forms, import bindings and what could not be read).

use std::collections::BTreeMap;

use doeff_indexer::hy_index::reader::{Form, Reader};

use super::bindings::{file_bindings, Binding};
use crate::git::{CommitTree, FileRead};

/// A Hy file of the tree after the change, read once: its text, its top-level forms, the bindings of its imports and what could not be read.
#[derive(Default)]
pub(super) struct HyFile {
    pub(super) source: String,
    pub(super) forms: Vec<Form>,
    pub(super) bindings: Vec<Binding>,
    pub(super) unresolved: Vec<String>,
}

impl HyFile {
    /// The file `path` of the tree `tree` read and parsed (what cannot be read is left in `unresolved`).
    fn read(tree: &CommitTree, path: &str) -> HyFile {
        let source = match tree.read(path) {
            FileRead::Present(text) => text,
            FileRead::Absent => return HyFile { unresolved: vec!["the file is absent".to_string()], ..HyFile::default() },
            FileRead::Unreadable(reason) => return HyFile { unresolved: vec![format!("the file cannot be read: {}", reason)], ..HyFile::default() },
        };
        let mut reader = Reader::new(&source, 0, source.len());
        let forms = reader.read_all();
        let readable = reader.issues.is_empty();
        if !readable {
            return HyFile { source, forms, unresolved: vec!["the Hy reader cannot read the file".to_string()], ..HyFile::default() };
        }
        let (bindings, unresolved) = file_bindings(&source, &forms);
        HyFile { source, forms, bindings, unresolved }
    }
}

/// The Hy files of the tree after the change, each read and parsed at most once.
pub(super) struct HyFiles<'a, 'c> {
    tree: &'a CommitTree<'c>,
    read: BTreeMap<String, HyFile>,
    texts: BTreeMap<String, Option<String>>,
}

impl<'a, 'c> HyFiles<'a, 'c> {
    /// The files of `tree`, none read yet.
    pub(super) fn new(tree: &'a CommitTree<'c>) -> Self {
        HyFiles { tree, read: BTreeMap::new(), texts: BTreeMap::new() }
    }

    /// The file `path`, read on the first call.
    pub(super) fn get(&mut self, path: &str) -> &mut HyFile {
        let tree = self.tree;
        self.read.entry(path.to_string()).or_insert_with(|| HyFile::read(tree, path))
    }

    /// The text of the file `path` (None when it cannot be read as text), read on the first call.
    pub(super) fn text(&mut self, path: &str) -> Option<&str> {
        let tree = self.tree;
        let read = self.texts.entry(path.to_string()).or_insert_with(|| match tree.read(path) {
            FileRead::Present(text) => Some(text),
            FileRead::Absent | FileRead::Unreadable(_) => None,
        });
        read.as_deref()
    }
}
