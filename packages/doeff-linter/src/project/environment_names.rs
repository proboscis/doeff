//! Judges environment words in business names (DOEFF108).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use doeff_indexer::hy_index::{Definition, DefinitionKind, HyFileIndex};

use crate::models::Severity;
use crate::position::{Range, first_line_range};
use super::named_walk;
use super::draft::Draft;
use super::explain::{Explain, NameSubject};
use super::layer_files::{SourceFile, language_of, matches_place, walk_files};
use super::names::{environment_words_of, hy_mangle, is_upper_name};
use super::paths::relative_path;
use super::rule::ProjectRule;
use super::settings::EnvironmentSettings;

/// Whether a file is a business file (under one of the locations, not matching an excluded location or separator, and with a matching extension).
pub(super) fn is_environment_file(rel: &str, env: &EnvironmentSettings) -> bool {
    let extension_ok = Path::new(rel).extension().and_then(|e| e.to_str()).is_some_and(|e| env.extensions.contains(e));
    extension_ok
        && env.paths.iter().any(|place| matches_place(rel, place))
        && !env.exclude.iter().any(|place| matches_place(rel, place))
        && !rel.split('/').any(|part| env.exclude_parts.contains(part))
}

/// Collects all business files (in path order).
pub(super) fn collect_environment_files(root: &Path, env: &EnvironmentSettings, scope: Option<&[PathBuf]>) -> Vec<SourceFile> {
    let mut found = BTreeMap::new();
    for place in &env.paths {
        let base = match place.strip_suffix('*') {
            Some(prefix) => prefix.rsplit_once('/').map(|(dir, _)| dir.to_string()).unwrap_or_default(),
            None => place.clone(),
        };
        for path in named_walk::starts(&root.join(&base), scope, |_| true).into_iter().flat_map(|start| walk_files(&start)) {
            let Some(rel) = relative_path(root, &path) else { continue };
            if !is_environment_file(&rel, env) {
                continue;
            }
            if let Some(language) = language_of(&path) {
                found.entry(rel.clone()).or_insert(SourceFile { rel, path, language });
            }
        }
    }
    found.into_values().collect()
}

/// Whether a definition is a target whose name is checked — a handler (defhandler, and a do function receiving `[effect k]`) and a top-level definition of an assembly file.
fn names_business_handler(definition: &Definition, assembly_file: bool) -> bool {
    if definition.container.is_some() {
        return false;
    }
    let dispatch = matches!(definition.kind, DefinitionKind::Defn | DefinitionKind::Defk)
        && definition.params.len() == 2
        && definition.params.first().is_some_and(|p| p == "effect");
    assembly_file || definition.kind == DefinitionKind::Defhandler || dispatch
}

/// DOEFF108: check that the names of business files and of handlers and assembly functions have no environment words (judged by name alone — no reachability analysis).
pub(super) fn judge_environment_names(file: &SourceFile, source: &str, env: &EnvironmentSettings, hy_file: Option<&HyFileIndex>) -> Vec<Draft> {
    let mut drafts = Vec::new();
    let file_name = file.rel.rsplit('/').next().unwrap_or(&file.rel);
    let stem = file_name.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(file_name);
    let draft = |range: Range, message: String, detail: Option<String>, explain: Explain| Draft {
        explain,
        rule: ProjectRule::EnvironmentName,
        layer: None,
        rel: file.rel.clone(),
        path: file.path.clone(),
        range,
        message,
        detail,
        base: Severity::Error,
    };
    let words = environment_words_of(stem, &env.words);
    if !words.is_empty() {
        drafts.push(draft(
            first_line_range(source),
            format!("{}: the file name contains an environment word ({}) — business files and handlers do not know the environment. Only the generic handlers of the foundation are swapped per environment", file.rel, words.join("・")),
            None,
            Explain::EnvironmentName { subject: NameSubject::File { stem: stem.to_string() }, words: words.clone() },
        ));
    }
    let assembly_file = env.assembly_files.contains(file_name);
    let mut seen = BTreeSet::new();
    for definition in hy_file.map(|f| f.definitions.as_slice()).unwrap_or(&[]) {
        if !names_business_handler(definition, assembly_file) {
            continue;
        }
        let name = hy_mangle(&definition.name);
        if is_upper_name(&name.replace('_', "")) || !seen.insert(name.clone()) {
            continue;
        }
        let words = environment_words_of(&name, &env.words);
        if words.is_empty() {
            continue;
        }
        drafts.push(draft(
            definition.range,
            format!("{}: {} contains an environment word ({}) — business files and handlers do not know the environment. Only the generic handlers of the foundation are swapped per environment", file.rel, name, words.join("・")),
            Some(name.clone()),
            Explain::EnvironmentName { subject: NameSubject::Definition { name, kind: definition.kind.as_str() }, words },
        ));
    }
    drafts
}
