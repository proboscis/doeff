//! The Hy files of the tree after the change, each read and parsed at most once (their text, top-level forms, import bindings and what could not be read).

use std::collections::{BTreeMap, BTreeSet};

use doeff_indexer::hy_index::reader::{Form, Reader};

use super::bindings::{file_bindings, Binding};
use super::facts::head;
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
    /// Whether the whole line `line` (1-based) sits inside one top-level `import` or `require` form while the file was read whole (the bindings say what such a line says).
    pub(super) fn holds_line_in_binding_form(&self, line: usize) -> bool {
        let source = self.source.as_str();
        let line_start: usize = source.split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum();
        let text = source[line_start..].split('\n').next().unwrap_or("");
        let (first, last) = (line_start + text.len() - text.trim_start().len(), line_start + text.trim_end().len());
        let Some(form) = self.forms.iter().find(|f| f.span.start <= first && first < f.span.end) else { return false };
        self.unresolved.is_empty() && last <= form.span.end && head(source, form).is_some_and(|(name, _)| name == "import" || name == "require")
    }

    /// The file `path` of the tree `tree` read and parsed (what cannot be read is left in `unresolved`).
    fn read(tree: &CommitTree, path: &str) -> HyFile {
        HyFile::of(tree.read(path))
    }

    /// The file `read` gives, parsed (what cannot be read is left in `unresolved`).
    fn of(read: FileRead) -> HyFile {
        let source = match read {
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
}

impl<'a, 'c> HyFiles<'a, 'c> {
    /// The files of `tree`, none read yet.
    pub(super) fn new(tree: &'a CommitTree<'c>) -> Self {
        HyFiles { tree, read: BTreeMap::new() }
    }

    /// Reads the files `paths` that are not read yet, at once by several git processes and threads when there are many (the same files as the first call of `get`
    /// reads, each parsed once; what is read here is what `get` gives).
    pub(super) fn read_ahead(&mut self, paths: &BTreeSet<&str>) {
        let wanted: Vec<&str> = paths.iter().copied().filter(|path| !self.read.contains_key(*path)).collect();
        let workers = CommitTree::workers_for(wanted.len());
        if workers < 2 {
            return;
        }
        let files = self.tree.read_apart(&wanted, workers, HyFile::of);
        for (path, file) in wanted.into_iter().zip(files) {
            self.read.insert(path.to_string(), file);
        }
    }

    /// The file `path`, read on the first call.
    pub(super) fn get(&mut self, path: &str) -> &HyFile {
        let tree = self.tree;
        self.read.entry(path.to_string()).or_insert_with(|| HyFile::read(tree, path))
    }
}
