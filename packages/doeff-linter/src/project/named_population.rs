//! A rule named in `enable` that would judge no file is a config error, not "0 findings".
//!
//! DOEFF126 judges the files of `[tool.doeff-linter.definitions]` (and the places `[tool.doeff-linter.bare_calls]` adds). A repo that named the rule and declared no such place got exit code 0
//! whatever its code did, and read it as "protected" (two repos, for weeks). Only a rule named by its ID is asked for: a config without `enable` runs every rule, and a repo is not made to
//! declare places for rules it never named.

use std::path::Path;

use super::settings::DefinitionSettings;
use super::ProjectRule;

/// The config error of a run whose named rules include DOEFF126 while no file would be judged by it, or None. `named` are the rule IDs as written in `enable` (or `--enable`).
pub fn bare_calls_without_files(named: &[String], definitions: Option<&DefinitionSettings>, root: &Path) -> Option<String> {
    let id = ProjectRule::DefkCalledBare.id();
    if !named.iter().any(|written| written.eq_ignore_ascii_case(id)) {
        return None;
    }
    let ask = format!("declare the places in `[tool.doeff-linter.definitions] paths` (places for {id} alone go in `[tool.doeff-linter.bare_calls] paths`), or take {id} out of `enable`");
    let Some(definitions) = definitions else {
        return Some(format!("{id} is named in `enable`, but `[tool.doeff-linter.definitions]` is not declared, so {id} would judge no file and find nothing whatever the code does: {ask}"));
    };
    let mut places = definitions.paths.iter().chain(definitions.bare_call_places.iter().flat_map(|added| added.paths.iter())).peekable();
    let judges_everything = definitions.paths.is_empty() || definitions.bare_call_places.as_ref().is_some_and(|added| added.paths.is_empty());
    if judges_everything || !definitions.test_paths.is_empty() || places.peek().is_none() {
        return None;
    }
    let written: Vec<&str> = places.map(String::as_str).collect();
    let present = |place: &&str| place.ends_with('*') || root.join(place).exists();
    if written.iter().any(present) {
        return None;
    }
    Some(format!("{id} is named in `enable`, but none of its declared places exists under {} ({}), so {id} would judge no file: {ask}", root.display(), written.join(", ")))
}
