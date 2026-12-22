//! The `Forward` that an attribute of an imported module is, read from the import lines of a Hy file (forward/hy.rs) or a Python file (forward/python.rs).
//!
//! What is marked: a function whose whole body is one call `alias.attr(…)` that passes its own parameters as they are (a name, a keyword given a name, an
//! unpacked name — no literal, no field read, no other call, no branch), and a value bound to `alias.attr` as it is. The reader sees only the import line, so
//! whether the module is one of the repo's is left to the gate (`Forward`). Left unmarked, so that the definition is read as one with a body of its own: a
//! parameter that is also the alias, a decorator, an `async def`, a relative import, and an import bound twice to different modules.

mod hy;
mod python;

pub(crate) use hy::{hy_function, hy_value, HyImports};
pub(crate) use python::{py_attribute, py_function, PyImports};

/// What a definition that only hands on an attribute of an imported module forwards to: a function whose whole body is one call `alias.attr(…)` that passes
/// its own parameters as they are (nothing computed, no branch, no literal), or a value bound to `alias.attr` as it is (`X: TypeAlias = alias.attr`,
/// `(val X alias.attr)`). The reader sees only the import line, so the module is left as `modules` — the dotted names it may be (`from a import b` may be
/// the module `a.b` or a name of the module `a`) — and whether it is a module of the repo is the gate's to decide: it reads the repo's files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Forward {
    pub modules: Vec<String>,
    pub attr: String,
}

/// The attribute `attr` of a name an import line bound to `modules`, as a forward (None for a name no import bound, for a relative import, and for an `attr` that is not one name).
fn forward_of(modules: Option<&Vec<String>>, attr: &str) -> Option<Forward> {
    let modules = modules.filter(|modules| !modules.is_empty())?;
    (!attr.is_empty() && !attr.contains('.')).then(|| Forward { modules: modules.clone(), attr: attr.to_string() })
}
