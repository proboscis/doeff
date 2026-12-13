//! The `:design-evidence` declaration read at the base: pyproject.toml's `[tool.doeff-linter] architecture` names the declaration files (paths from the repo root or
//! globs, default architecture.hy — the files doeff-linter reads), and the first of them, in the written order, that spells `:design-evidence` is read at the base
//! for that key alone. The tree after the change is read only for the declaration's spelling, to see whether it changed.
//!
//! Only that one key is parsed and the files after it are not read: the gate runs on every commit and push, and reading the whole declaration (55 files, with a
//! listing of the whole base for the globs) was a third of a run on a large repo whatever the change. A glob is listed only when the files before it do not spell
//! the key, and then only under the dir before its first `*`.

use std::collections::BTreeSet;
use std::path::Path;

use doeff_linter::project::architecture::{Architecture, DesignEvidenceDecl};
use doeff_linter::project::ledger_guard::declaration_spelling;
use doeff_linter::project::paths::segments_match;

use crate::git::{BaseTree, ChangedTree, FileRead};
use crate::timings::Clock;

/// A tree a declaration is read from: the base, or the commit after the change (`moves` reads the declaration at both to see how each names a moved file).
pub(crate) trait DeclaredTree {
    fn read_file(&self, rel: &str) -> FileRead;
    fn files_under(&self, dir: &str) -> Result<Vec<String>, String>;
}

impl DeclaredTree for BaseTree {
    /// A file at the base.
    fn read_file(&self, rel: &str) -> FileRead {
        self.read(rel)
    }

    /// The files under a dir of the base.
    fn files_under(&self, dir: &str) -> Result<Vec<String>, String> {
        BaseTree::files_under(self, dir)
    }
}

impl DeclaredTree for ChangedTree<'_> {
    /// A file of the commit after the change.
    fn read_file(&self, rel: &str) -> FileRead {
        self.read(rel)
    }

    /// The files under a dir of the commit after the change.
    fn files_under(&self, dir: &str) -> Result<Vec<String>, String> {
        ChangedTree::files_under(self, dir)
    }
}

/// What the base declares: the `:design-evidence` declaration, or why it has none (no pyproject.toml, no declaration file, or no `:design-evidence` in them) — the
/// gate refuses to judge such a base unless `--undeclared` asks for the facts that need no declaration.
pub(crate) enum Declaration {
    Declared(BaseDeclaration),
    Absent(String),
}

/// The declaration at the base and the file that holds it.
pub(crate) struct BaseDeclaration {
    pub(crate) decl: DesignEvidenceDecl,
    pub(crate) file: String,
    pub(crate) spelling: String,
}

const PYPROJECT: &str = "pyproject.toml";
const DEFAULT_ARCHITECTURE: &str = "architecture.hy";

fn architecture_patterns(pyproject: &str) -> Result<Vec<String>, String> {
    let value: toml::Value = toml::from_str(pyproject).map_err(|e| format!("{} at the base: {}", PYPROJECT, e.to_string().trim()))?;
    let declared = value.get("tool").and_then(|t| t.get("doeff-linter")).and_then(|t| t.get("architecture"));
    match declared {
        None => Ok(vec![DEFAULT_ARCHITECTURE.to_string()]),
        Some(toml::Value::String(one)) => Ok(vec![one.clone()]),
        Some(toml::Value::Array(many)) => many
            .iter()
            .map(|v| v.as_str().map(str::to_string).ok_or_else(|| format!("{} at the base: [tool.doeff-linter] architecture holds a non-string", PYPROJECT)))
            .collect(),
        Some(_) => Err(format!("{} at the base: [tool.doeff-linter] architecture is neither a path nor a list", PYPROJECT)),
    }
}

fn present(base: &BaseTree, rel: &str) -> Result<String, String> {
    match base.read(rel) {
        FileRead::Present(text) => Ok(text),
        FileRead::Absent => Err(format!("{} is not at the base", rel)),
        FileRead::Unreadable(reason) => Err(reason),
    }
}

/// The files at the base one spelling names, as doeff-linter expands it: a path without `*` as it is (if the base has it), a glob matched against the files under
/// the dir before its first `*`.
fn files_of(base: &impl DeclaredTree, pattern: &str) -> Result<Vec<String>, String> {
    if !pattern.contains('*') {
        return Ok(match base.read_file(pattern) {
            FileRead::Absent => Vec::new(),
            _ => vec![pattern.to_string()],
        });
    }
    let parts: Vec<&str> = pattern.split('/').collect();
    let literal = parts.iter().take_while(|part| !part.contains('*')).count();
    let dir = parts[..literal].join("/");
    let rest: Vec<&str> = parts[literal..].iter().copied().filter(|p| !p.is_empty()).collect();
    let prefix = if dir.is_empty() { String::new() } else { format!("{}/", dir) };
    Ok(base
        .files_under(&dir)?
        .into_iter()
        .filter(|rel| rel.strip_prefix(&prefix).is_some_and(|under| segments_match(&rest, &under.split('/').collect::<Vec<_>>())))
        .collect())
}

/// Reads the declaration at the base (Err with the reason if a file of it cannot be read or parsed; Absent with the reason if the base declares no `:design-evidence`).
pub(crate) fn at_base(base: &BaseTree, clock: &Clock) -> Result<Declaration, String> {
    let pyproject = match base.read(PYPROJECT) {
        FileRead::Present(text) => text,
        FileRead::Absent => return Ok(Declaration::Absent(format!("{} is not at the base", PYPROJECT))),
        FileRead::Unreadable(reason) => return Err(reason),
    };
    let patterns = architecture_patterns(&pyproject)?;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for pattern in &patterns {
        let files = files_of(base, pattern)?;
        clock.mark("declaration_list");
        for rel in files.into_iter().filter(|rel| seen.insert(rel.clone())) {
            let text = present(base, &rel)?;
            clock.mark("declaration_read");
            let Some(spelling) = declaration_spelling(&text) else { continue };
            let decl = Architecture::design_evidence_of(&text, Path::new(&rel), base.repo())
                .map_err(|problems| format!("the declaration at the base cannot be read: {}", problems.join("; ")))?
                .ok_or_else(|| format!("{} at the base spells :design-evidence outside a defarchitecture", rel))?;
            clock.mark("declaration_parse");
            return Ok(Declaration::Declared(BaseDeclaration { decl, file: rel, spelling }));
        }
    }
    Ok(Declaration::Absent(if seen.is_empty() {
        format!("no declaration file at the base matches {:?}", patterns)
    } else {
        "the declaration at the base has no :design-evidence".to_string()
    }))
}

/// Every declaration file `tree`'s pyproject.toml names, with its text, in the written order (None = the tree has no pyproject.toml or no declaration file: the
/// convention is unknown there; Err = a file of it cannot be read). Only `moves` reads the whole set, and only when a commit comparison has a move to judge.
pub(crate) fn declaration_files(tree: &impl DeclaredTree) -> Result<Option<Vec<(String, String)>>, String> {
    let pyproject = match tree.read_file(PYPROJECT) {
        FileRead::Present(text) => text,
        FileRead::Absent => return Ok(None),
        FileRead::Unreadable(reason) => return Err(reason),
    };
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut files = Vec::new();
    for pattern in architecture_patterns(&pyproject)? {
        for rel in files_of(tree, &pattern)?.into_iter().filter(|rel| seen.insert(rel.clone())) {
            match tree.read_file(&rel) {
                FileRead::Present(text) => files.push((rel, text)),
                FileRead::Absent => return Err(format!("{} is listed but cannot be read", rel)),
                FileRead::Unreadable(reason) => return Err(reason),
            }
        }
    }
    Ok((!files.is_empty()).then_some(files))
}

/// The declaration's spelling in the tree after the change (None if the file or the key is gone — a removed declaration is a change).
pub(crate) fn spelling_now(now: &ChangedTree, file: &str) -> Result<Option<String>, String> {
    match now.read(file) {
        FileRead::Present(text) => Ok(declaration_spelling(&text)),
        FileRead::Absent => Ok(None),
        FileRead::Unreadable(reason) => Err(reason),
    }
}
