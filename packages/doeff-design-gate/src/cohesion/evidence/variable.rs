//! The name of the variable that declares a Hy module (`tag_reading`'s `module_variable_hy`), read from the settings at the base and after the change.

use super::facts::normal;
use crate::git::{BaseTree, ChangedTree, FileRead};

/// The name of the variable that declares a module (`tag_reading`'s `module_variable_hy`), from the settings at the base and after the change.
pub(in crate::cohesion) struct ModuleVariable {
    pub(super) base: String,
    pub(super) head: String,
}

/// The default spelling of the module's declaration (doeff-hy's).
const DEFAULT_VARIABLE: &str = "MODULE-TAGS";

/// The declaration variable the settings text `read` names (the default spelling when there is no setting; Err when the settings cannot be read).
fn variable_in(read: FileRead) -> Result<String, String> {
    let text = match read {
        FileRead::Absent => return Ok(normal(DEFAULT_VARIABLE)),
        FileRead::Present(text) => text,
        FileRead::Unreadable(reason) => return Err(format!("pyproject.toml cannot be read: {}", reason)),
        FileRead::Link(kind) => return Err(format!("pyproject.toml is a {:?}, not a file", kind)),
    };
    let table: toml::Table = text.parse().map_err(|e| format!("pyproject.toml is not TOML: {}", e))?;
    let set = table.get("tool").and_then(|t| t.get("doeff-linter")).and_then(|t| t.get("tags")).and_then(|t| t.get("module_variable_hy")).and_then(|v| v.as_str());
    Ok(normal(set.unwrap_or(DEFAULT_VARIABLE)))
}

/// The declaration variable at the base and after the change.
pub(super) fn module_variable(tree: &BaseTree, now: &ChangedTree) -> Result<ModuleVariable, String> {
    Ok(ModuleVariable { base: variable_in(tree.read("pyproject.toml"))?, head: variable_in(now.read("pyproject.toml"))? })
}
