//! `cohesion --include-evidence` — what a reader needs to tell a pure move of types between Hy files from a change of them, as facts.
//!
//! Each changed path carries `evidence`: every top-level form of the file at the base and after the change, classified in a closed way (a definition with its
//! kind, name, head, the names it reads, and where its spec is written; an `import`; a `require`; the module's declaration; anything else), each with the
//! sha256 of the form's own bytes (so a space inside a string changes it); the names the file's `import` and `require` forms bind; the components of the base
//! (`islands_before`); and what the reading could not read (`unresolved`). A path that is not Hy is `unresolved`: nothing is resolved for it.
//!
//! The outcome carries `scope`, read from the tree after the change for the names the change removed from a Hy file: the Hy files that still import them
//! (or the module itself as a whole) and the lines of the tree that name the module with such a name, each classified by what carries it (a comment, a
//! docstring and the closed sink it reaches, another string, a value or key of a config, or unknown). Nothing here decides: the review reads these facts.

use serde::Serialize;

use crate::git::{BaseTree, ChangedTree, CommitTree};

mod bindings;
mod facts;
mod file_texts;
mod forms;
mod hy_files;
mod scope;
mod variable;

pub(super) use scope::{Scope, ScopeStats};

use facts::{file_facts, not_hy, FileFacts};
use scope::scope_of;
use variable::{module_variable, ModuleVariable};

/// The evidence of one changed path.
#[derive(Serialize)]
pub(super) struct Evidence {
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<FileFacts>,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<FileFacts>,
    /// The components of the base's k_mod* (sorted names), when the path has a base.
    #[serde(skip_serializing_if = "Option::is_none")]
    islands_before: Option<Vec<Vec<String>>>,
}

/// Whether `--include-evidence` was given.
#[derive(Clone, Copy)]
pub(super) enum Ask {
    Left,
    Included,
}

/// How the evidence is read: not at all, or with the declaration variable named at the base and the commit after the change.
pub(super) enum Reading<'a> {
    Left,
    Included { variable: ModuleVariable, head: CommitTree<'a> },
}

impl<'a> Reading<'a> {
    /// The reading `ask` asks for over `tree` and the tree after the change `now` (the evidence needs `now` at a commit: Err when it is not).
    pub(super) fn of(ask: Ask, tree: &BaseTree, now: &'a ChangedTree) -> Result<Reading<'a>, String> {
        match (ask, now.as_commit()) {
            (Ask::Left, _) => Ok(Reading::Left),
            (Ask::Included, Some(head)) => Ok(Reading::Included { variable: module_variable(tree, now)?, head }),
            (Ask::Included, None) => Err("--include-evidence reads the tree after the change at a commit (--head)".to_string()),
        }
    }

    /// The evidence of the changed path `rel` from its text at the base (`was`) and after the change (`now`), with the base's components `islands_before`.
    pub(super) fn evidence_of(&self, rel: &str, was: Option<&str>, now: &str, islands_before: Option<Vec<Vec<String>>>) -> Option<Evidence> {
        match self {
            Reading::Left => None,
            Reading::Included { variable, .. } => {
                let read = |text: &str| if rel.ends_with(".hy") { file_facts(rel, text, &variable.base) } else { not_hy(rel) };
                Some(Evidence { before: was.map(read), after: Some(read(now)), islands_before })
            }
        }
    }

    /// What the tree after the change still says about the modules whose evidence is `evidences` (each with its path), with what the computation read.
    pub(super) fn scope_of(&self, evidences: &[(&str, &Evidence)]) -> Result<Option<(Scope, ScopeStats)>, String> {
        match self {
            Reading::Left => Ok(None),
            Reading::Included { variable, head } => {
                let (mut scope, stats) = scope_of(head, evidences)?;
                if variable.base != variable.head {
                    scope.leave_unresolved("the setting of the module's declaration variable differs between the base and the change");
                }
                Ok(Some((scope, stats)))
            }
        }
    }
}
