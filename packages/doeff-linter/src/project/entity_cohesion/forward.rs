//! The definitions of a Hy or Python file that only hand on an attribute of an imported module, read from the source alone (`forwards`).
//!
//! What is marked: a function whose whole body is one call `alias.attr(…)` that passes its own parameters as they are (a name, a keyword given a name, an
//! unpacked name — no literal, no field read, no other call, no branch), and a `val` or an assignment of a name to `alias.attr` as it is. The reader sees only the
//! import lines, so whether the module is one of the repo's is left to the gate (`Forward`). Left unmarked, so that the definition is read as one with a body of
//! its own: a parameter that is also the alias, a decorator, an `async def`, a relative import, and a name that two imports bind to different modules.

mod hy;
mod python;

use std::collections::BTreeMap;

use super::ir::Language;

/// What a definition that only hands on an attribute of an imported module forwards to: a function whose whole body is one call `alias.attr(…)` that passes
/// its own parameters as they are (nothing computed, no branch, no literal), or a value bound to `alias.attr` as it is (`X: TypeAlias = alias.attr`,
/// `(val X alias.attr)`). The reader sees only the import lines, so the module is left as `modules` — the dotted names it may be (`from a import b` may be
/// the module `a.b` or a name of the module `a`) — and whether it is a module of the repo is the gate's to decide: it reads the repo's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    pub modules: Vec<String>,
    pub attr: String,
}

/// The forwards of the top-level definitions of the file `rel` with the text `source`, by the name each definition has in the measures (a Rust file, which has
/// no such definition, gives none; Err = the file does not parse).
pub fn forwards(rel: &str, source: &str) -> Result<BTreeMap<String, Forward>, String> {
    match Language::of(rel) {
        Some(Language::Hy) => hy::forwards(source),
        Some(Language::Python) => python::forwards(rel, source),
        Some(Language::Rust) => Ok(BTreeMap::new()),
        None => Err(format!("{} is not a .py, .hy, or .rs file", rel)),
    }
}

/// What an import line bound a name to: the dotted modules the name may be (`from a import b` is the module `a.b` or a name of the module `a`), or nothing a
/// forward can name.
#[derive(PartialEq)]
enum ImportBinding {
    Modules(Vec<String>),
    /// A relative import (the module is one of the repo's), or a name that two imports bind to different modules.
    Unforwardable,
}

/// The names the import lines of a file bind.
struct ImportBindings(BTreeMap<String, ImportBinding>);

impl ImportBindings {
    /// The bindings of a file with no import line.
    fn new() -> ImportBindings {
        ImportBindings(BTreeMap::new())
    }

    /// Binds `name` to what an import line made of it. A name bound again to something else is unforwardable from then on.
    fn bind(&mut self, name: String, binding: ImportBinding) {
        let kept = match self.0.remove(&name) {
            None => binding,
            Some(was) if was == binding => was,
            Some(_) => ImportBinding::Unforwardable,
        };
        self.0.insert(name, kept);
    }

    /// The attribute `attr` of the name `alias`, as a forward (None for a name no import bound, an unforwardable one, and an `attr` that is not one name).
    fn forward(&self, alias: &str, attr: &str) -> Option<Forward> {
        match self.0.get(alias)? {
            ImportBinding::Modules(modules) if !modules.is_empty() && !attr.is_empty() && !attr.contains('.') => {
                Some(Forward { modules: modules.clone(), attr: attr.to_string() })
            }
            _ => None,
        }
    }
}
