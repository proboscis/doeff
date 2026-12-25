//! Which defks the call heads of one Hy file reach (DOEFF126).
//!
//! A call head is followed through the file's imports to the file that defines the name, and that file alone decides whether the name is a defk: through re-exports (a Hy module that imported the name, a package
//! `__init__.py`, `_LAZY_EXPORTS`), aliases, `(import pkg [m])` and `m.f`, star imports and imports written inside a definition, into path dependencies and `.venv` as well as the repo.
//! Before, the text of the import alone was made into a name and looked up among all the defks of the repo by module name. A merge-queue window imported `spot-queue-wait` from a module that had itself imported it,
//! compared the Program with a number, and thirty tests failed after the merge (2026-12-09); two packages that each have `tests/interpreters.hy` lent each other's defks to plain functions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use doeff_indexer::hy_index::reader::{Form, Node, Reader, StrKind};

use super::affected_tests::module_name;
use super::bare_calls::{defk_names_in, DefkNames, ValueParams};
use super::batch_memo::{MemoKey, Reads};
use super::names::hy_mangle;
use super::smells::{children, live, Hy, Scope};
use super::{facts_cache, file_stamp};
use crate::origins::{FirstStep, Origins};

/// The defks one file's call heads reach: the head as written -> the parameter list and types of the defk (None when it names none).
#[derive(Debug, Default)]
pub struct CalledDefks {
    by_head: BTreeMap<String, Option<ValueParams>>,
}

impl CalledDefks {
    /// The heads of `source` whose module-qualified spelling is in `defks`, for a caller that already holds the names it asks about.
    pub fn by_name(source: &str, scope: Scope<'_>, defks: &DefkNames) -> Self {
        let named = |head: String| {
            let qualified = scope.qualify(&head);
            defks.contains(&qualified).then(|| (head, defks.params_of(&qualified).cloned()))
        };
        CalledDefks { by_head: call_heads(source).into_iter().filter_map(named).collect() }
    }

    /// Whether the call head `head` (as written) is a defk.
    pub fn contains(&self, head: &str) -> bool {
        self.by_head.contains_key(head)
    }

    /// The parameter list and types of the defk that `head` reaches.
    pub(super) fn params_of(&self, head: &str) -> Option<&ValueParams> {
        self.by_head.get(head)?.as_ref()
    }

    /// The same defks under the module-qualified spelling of their heads, for the judgment of calls to a function's own arguments.
    pub fn names(&self, scope: Scope<'_>) -> DefkNames {
        let mut names = DefkNames::default();
        for (head, params) in &self.by_head {
            names.insert(scope.qualify(head), params.clone());
        }
        names
    }
}

/// Finds the defks that the call heads of the project's Hy files reach. Each defining file is read once per run.
pub struct DefkFinder<'a> {
    root: &'a Path,
    origins: Mutex<Origins<'a>>,
    reads: Reads<'a>,
    /// (Defining file, module it is imported as) -> its top-level defks by bare name.
    files: Mutex<BTreeMap<(PathBuf, String), Arc<FileDefks>>>,
    imported: HyImportedNames<'a>,
}

/// The top-level defks of one file, and the module name their full names start with.
struct FileDefks {
    module: String,
    names: DefkNames,
}

impl FileDefks {
    /// The defk named `name`: its parameter list and types, or None when the file defines no such defk. `name` may be as written or as the Hy index spells it: the index turns only
    /// `-` into `_`, while the kept names are spelled as `hy.mangle` does (`kept?` is `hyx_keptXquestion_markX`), so the rest of the mangling is done here.
    fn get(&self, name: &str) -> Option<Option<ValueParams>> {
        let qualified = format!("{}.{}", self.module, hy_mangle(name));
        self.names.contains(&qualified).then(|| self.names.params_of(&qualified).cloned())
    }
}

/// The file being judged: its path from the root, and the defks of the text being judged (which may differ from the file on disk).
struct Judged<'s> {
    rel: &'s str,
    path: PathBuf,
    defks: FileDefks,
}

impl<'a> DefkFinder<'a> {
    /// A finder for the project at `root` that follows names with `origins`. With shared `reads` each file is looked up and read once for all the files a gate judges.
    pub fn new(root: &'a Path, origins: Origins<'a>, reads: Reads<'a>) -> Self {
        DefkFinder { root, origins: Mutex::new(origins), reads, files: Mutex::default(), imported: HyImportedNames { reads, files: Mutex::default() } }
    }

    /// The defks that the call heads of `source` (the text of the file `rel`) reach.
    pub fn called_by(&self, source: &str, scope: Scope<'_>, rel: &str) -> CalledDefks {
        let judged = Judged {
            rel,
            path: locked(&self.origins).project_root().join(rel),
            defks: FileDefks { module: scope.module.to_string(), names: if source.contains("(defk") { defk_names_in(source, scope.module) } else { DefkNames::default() } },
        };
        let by_head = call_heads(source).into_iter().filter_map(|head| self.reached(&judged, &head).map(|params| (head, params))).collect();
        CalledDefks { by_head }
    }

    /// The defk that `head` reaches from the judged file (its parameter list and types), or None.
    fn reached(&self, judged: &Judged<'_>, head: &str) -> Option<Option<ValueParams>> {
        let step = locked(&self.origins).first_step(&judged.defks.module, judged.rel, head);
        match step {
            FirstStep::Here => judged.defks.get(head),
            FirstStep::Through(modules, name) => modules.iter().find_map(|module| self.defk_in(judged, module, &name)),
        }
    }

    /// The defk `name` of `module` as named from the judged file. The definition is searched for beyond the module's own defks only when the module can hand the name on
    /// (it is not a Hy file, or its import forms spell the name): most calls are of names that end in the module, and their answer needs no index of its definitions.
    fn defk_in(&self, judged: &Judged<'_>, module: &str, name: &str) -> Option<Option<ValueParams>> {
        let file = locked(&self.origins).file_of(module, judged.rel)?;
        if is_hy(&file) {
            if let Some(found) = self.defks_of(judged, &file, module).get(name) {
                return Some(found);
            }
            if !self.imported.may_hand_on(&file, name) {
                return None;
            }
        }
        let defined = locked(&self.origins).definition_from(&format!("{module}.{name}"), Some(judged.rel))?;
        if is_hy(&defined.file) { self.defks_of(judged, &defined.file, &defined.module).get(&defined.name) } else { None }
    }

    /// The top-level defks of the Hy file `file` imported as `module`.
    fn defks_of(&self, judged: &Judged<'_>, file: &Path, module: &str) -> Arc<FileDefks> {
        if file == judged.path {
            return Arc::new(FileDefks { module: judged.defks.module.clone(), names: judged.defks.names.clone() });
        }
        let key = (file.to_path_buf(), module.to_string());
        if let Some(hit) = locked(&self.files).get(&key) {
            return Arc::clone(hit);
        }
        let inside = file.strip_prefix(locked(&self.origins).project_root()).ok().map(|rel| rel.to_string_lossy().replace('\\', "/"));
        let found = Arc::new(match inside {
            Some(rel) => self.project_defks(rel, file),
            None => FileDefks { module: module.to_string(), names: self.outside_defks(file, module) },
        });
        Arc::clone(locked(&self.files).entry(key).or_insert(found))
    }

    /// The defks of a project file, from the facts a whole run keeps by the file's contents (`bare_calls::defk_names_over`).
    fn project_defks(&self, rel: String, file: &Path) -> FileDefks {
        let module = module_name(self.root, &rel);
        let files = [(rel, file.to_path_buf())];
        let found = facts_cache::per_file_in_with(self.reads, facts_cache::Reach::Named, self.root, "defk-names", "", &files, |rel, path| {
            let source = std::fs::read_to_string(path).ok()?;
            source.contains("(defk").then(|| defk_names_in(&source, &module_name(self.root, rel)))
        });
        FileDefks { module, names: found.first().map(|names| DefkNames::clone(names)).unwrap_or_default() }
    }

    /// The defks of a file outside the project (a path dependency, `.venv`), named by the module it is imported as.
    fn outside_defks(&self, file: &Path, module: &str) -> DefkNames {
        let read = || {
            let source = std::fs::read_to_string(file).unwrap_or_default();
            Arc::new(if source.contains("(defk") { defk_names_in(&source, module) } else { DefkNames::default() })
        };
        let found: Arc<DefkNames> = match file_stamp::stamp_of(file) {
            Some(stamp) => self.reads.once(|| MemoKey::OutsideDefks { file: file.to_path_buf(), stamp, module: module.to_string() }, read),
            None => read(),
        };
        DefkNames::clone(&found)
    }
}

/// The names the import forms of Hy files spell, read once per file.
struct HyImportedNames<'a> {
    reads: Reads<'a>,
    files: Mutex<BTreeMap<PathBuf, Arc<BTreeSet<String>>>>,
}

impl HyImportedNames<'_> {
    /// Whether the Hy file `file` may hand on the mangled name `name`: one of its import forms spells it, or imports everything of a module.
    fn may_hand_on(&self, file: &Path, name: &str) -> bool {
        let spelled = self.of(file);
        spelled.contains(name) || spelled.contains(STAR)
    }

    /// The names (mangled) that the import forms of the Hy file `file` spell, empty when it cannot be read.
    fn of(&self, file: &Path) -> Arc<BTreeSet<String>> {
        let mut files = locked(&self.files);
        Arc::clone(files.entry(file.to_path_buf()).or_insert_with(|| {
            let read = || Arc::new(std::fs::read_to_string(file).map(|source| spelled_in_imports(&source)).unwrap_or_default());
            match file_stamp::stamp_of(file) {
                Some(stamp) => self.reads.once(|| MemoKey::ImportedNames { file: file.to_path_buf(), stamp }, read),
                None => read(),
            }
        }))
    }
}

/// The spelling of `(import m *)` in the names of `spelled_in_imports`.
const STAR: &str = "*";

/// Every symbol written inside an `(import …)` of `source`, at any depth (mangled, `*` as it is): a superset of the names the file binds by importing.
fn spelled_in_imports(source: &str) -> BTreeSet<String> {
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
    names
}

/// The spellings of every call head in one source (symbols only — keywords, methods and literals are not heads), the replacement fields of f-strings included.
fn call_heads(source: &str) -> BTreeSet<String> {
    let (shared, _) = super::shared_forms::read(source);
    let forms: &Vec<Form> = &shared;
    let mut heads = BTreeSet::new();
    heads_under(source, forms.iter().collect(), &mut heads);
    heads
}

/// Adds the call heads under `pending` to `heads`.
fn heads_under(source: &str, mut pending: Vec<&Form>, heads: &mut BTreeSet<String>) {
    let hy = Hy { src: source };
    while let Some(form) = pending.pop() {
        if let Some(head) = live(form).and_then(|items| items.first().and_then(|h| hy.head_text(h))) {
            if !head.starts_with(':') && !head.starts_with('.') {
                heads.insert(head.to_string());
            }
        }
        if let Node::Str { kind: StrKind::Format | StrKind::FormatBracket, body } = &form.node {
            for (start, end) in Reader::format_fields(source, body.start, body.end) {
                let field = Reader::new(source, start, end).read_all();
                heads_under(source, field.iter().take(1).collect(), heads);
            }
        }
        pending.extend(children(form));
    }
}

/// Whether the file is a Hy source.
fn is_hy(file: &Path) -> bool {
    file.extension().is_some_and(|extension| extension == "hy")
}

/// The value behind `mutex`, also after a thread that held it panicked (every value here is a table of finished answers).
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
