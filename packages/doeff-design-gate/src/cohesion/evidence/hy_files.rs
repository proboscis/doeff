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
            // A link holds no forms: the file a symlink points at is read under its own path.
            FileRead::Link(_) => return HyFile::default(),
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
    /// How many files were read and parsed (each is in `read` once, so this is `read.len()` unless a file were parsed twice), how many asks `get` answered from `read`,
    /// and the most workers a `read_ahead` used.
    parsed: usize,
    answered: usize,
    workers: usize,
}

/// What a `HyFiles` read.
#[derive(Clone, Copy, Default)]
pub(super) struct HyReads {
    pub(super) parsed: usize,
    pub(super) unique: usize,
    pub(super) answered: usize,
    pub(super) workers: usize,
}

impl<'a, 'c> HyFiles<'a, 'c> {
    /// The files of `tree`, none read yet.
    pub(super) fn new(tree: &'a CommitTree<'c>) -> Self {
        HyFiles { tree, read: BTreeMap::new(), parsed: 0, answered: 0, workers: 1 }
    }

    /// What was read so far.
    pub(super) fn reads(&self) -> HyReads {
        HyReads { parsed: self.parsed, unique: self.read.len(), answered: self.answered, workers: self.workers }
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
        self.parsed += files.len();
        self.workers = self.workers.max(workers);
        for (path, file) in wanted.into_iter().zip(files) {
            self.read.insert(path.to_string(), file);
        }
    }

    /// The file `path`, read on the first call.
    pub(super) fn get(&mut self, path: &str) -> &HyFile {
        let tree = self.tree;
        let (parsed, answered) = (&mut self.parsed, &mut self.answered);
        self.read.entry(path.to_string()).and_modify(|_| *answered += 1).or_insert_with(|| {
            *parsed += 1;
            HyFile::read(tree, path)
        })
    }
}
