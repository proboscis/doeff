//! The names that the import forms of Hy files spell, which tell whether a module can hand on a name it does not define itself (`defk_finder`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use doeff_indexer::hy_index::reader::{Form, Node};

use super::batch_memo::{MemoKey, Reads};
use super::file_stamp;
use super::smells::children;

/// The names (mangled) spelled in the import forms of one Hy file.
#[derive(Debug, Default)]
pub(super) struct SpelledNames(BTreeSet<String>);

impl SpelledNames {
    /// Whether a file with these import forms may hand on the mangled name `name`: a form spells it, or imports everything of a module.
    pub(super) fn may_hand_on(&self, name: &str) -> bool {
        self.0.contains(name) || self.0.contains(STAR)
    }
}

/// The names the import forms of Hy files spell, read once per file.
pub(super) struct HyImportedNames<'a> {
    reads: Reads<'a>,
    files: Mutex<BTreeMap<PathBuf, Arc<SpelledNames>>>,
}

impl<'a> HyImportedNames<'a> {
    /// The names, read once per run or, with shared `reads`, once for all the files a gate judges.
    pub(super) fn new(reads: Reads<'a>) -> Self {
        HyImportedNames { reads, files: Mutex::default() }
    }

    /// The names that the import forms of the Hy file `file` spell, empty when it cannot be read.
    pub(super) fn of(&self, file: &Path) -> Arc<SpelledNames> {
        let known = self.files.lock().unwrap_or_else(PoisonError::into_inner).get(file).cloned();
        known.unwrap_or_else(|| {
            // Read without the lock: the files of a whole run are judged side by side, and each asks for other files.
            let read = || Arc::new(std::fs::read_to_string(file).map(|source| spelled_in_imports(&source)).unwrap_or_default());
            let names = match file_stamp::stamp_of(file) {
                Some(stamp) => self.reads.once(|| MemoKey::ImportedNames { file: file.to_path_buf(), stamp }, read),
                None => read(),
            };
            Arc::clone(self.files.lock().unwrap_or_else(PoisonError::into_inner).entry(file.to_path_buf()).or_insert(names))
        })
    }
}

/// The spelling of `(import m *)` in the names of `spelled_in_imports`.
const STAR: &str = "*";

/// Every symbol written inside an `(import …)` of `source`, at any depth (mangled, `*` as it is): a superset of the names the file binds by importing.
fn spelled_in_imports(source: &str) -> SpelledNames {
    let (forms, _) = super::shared_forms::read(source);
    let mut names = BTreeSet::new();
    let mut pending: Vec<(&Form, bool)> = forms.iter().map(|form| (form, false)).collect();
    while let Some((form, in_import)) = pending.pop() {
        let text = &source[form.span.start..form.span.end];
        if in_import && matches!(form.node, Node::Symbol) {
            names.insert(if text == STAR { text.to_string() } else { doeff_indexer::hy_index::mangle(text) });
        }
        let Node::Seq { items, .. } = &form.node else {
            pending.extend(children(form).into_iter().map(|child| (child, in_import)));
            continue;
        };
        let import = items.first().is_some_and(|head| matches!(head.node, Node::Symbol) && &source[head.span.start..head.span.end] == "import");
        pending.extend(items.iter().map(|item| (item, in_import || import)));
    }
    SpelledNames(names)
}
