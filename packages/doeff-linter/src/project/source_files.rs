//! The source files a whole run reads for the rules that walk places of their own.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use super::architecture;
use super::facts::{Language, language_of};
use super::layers::{self, LayerSettings};
use super::named_walk;
use super::names::module_of;
use super::paths::{matches_place, relative_path};
use super::settings::EnvironmentSettings;

/// One file of the population.
#[derive(Debug, Clone)]
pub(super) struct SourceFile {
    pub(super) rel: String,
    pub(super) path: PathBuf,
    pub(super) language: Language,
}

/// Collects modules under additional foundation locations declared in `:world-handler-places` (DOEFF132).
/// Uses the same extension and exclude rules as `classify_layer_file` without adding these files to the layer rules' population.
pub(super) fn collect_world_handler_place_files(
    root: &Path,
    architecture: &architecture::Architecture,
    layers: &LayerSettings,
) -> Vec<(String, SourceFile)> {
    let patterns = architecture.world_handler_place_patterns();
    if patterns.is_empty() {
        return Vec::new();
    }
    let bases: BTreeSet<String> = patterns.iter().map(|p| p.base()).collect();
    let mut found: BTreeMap<String, (String, SourceFile)> = BTreeMap::new();
    for base in bases {
        for path in walk_files(&root.join(&base)) {
            let Some(rel) = relative_path(root, &path) else { continue };
            if found.contains_key(&rel) {
                continue;
            }
            let Some(language) = language_of(Path::new(&rel)) else { continue };
            let Some(extension) = Path::new(&rel).extension().and_then(|e| e.to_str()) else { continue };
            if !layers.extensions.contains(extension) || rel.split('/').any(|part| layers.exclude.contains(part)) {
                continue;
            }
            if patterns.iter().any(|p| p.matches(&rel).is_some()) {
                found.insert(rel.clone(), (module_of(&rel), SourceFile { rel, path, language }));
            }
        }
    }
    found.into_values().collect()
}

/// Collects all files under a dir (skipping unreadable branches; symlinks are not followed).
pub(super) fn walk_files(dir: &Path) -> Vec<PathBuf> {
    WalkDir::new(dir).follow_links(false).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()).map(|e| e.into_path()).collect()
}

/// Whether this is a module under root (its extension is in the layer settings and it contains no excluded segment).
pub(super) fn is_architecture_file(rel: &str, architecture: &architecture::Architecture, layers: &LayerSettings) -> bool {
    let root = layers::normalize_dir(&architecture.root);
    let extension_ok = Path::new(rel).extension().and_then(|e| e.to_str()).is_some_and(|e| layers.extensions.contains(e));
    extension_ok && rel.starts_with(&format!("{}/", root)) && !rel.split('/').any(|part| layers.exclude.contains(part))
}

/// Collects all modules under root (in path order).
pub(super) fn collect_architecture_files(root: &Path, architecture: &architecture::Architecture, layers: &LayerSettings) -> Vec<SourceFile> {
    let mut files: Vec<SourceFile> = walk_files(&root.join(layers::normalize_dir(&architecture.root)))
        .into_iter()
        .filter_map(|path| {
            let rel = relative_path(root, &path)?;
            let language = language_of(&path)?;
            is_architecture_file(&rel, architecture, layers).then_some(SourceFile { rel, path, language })
        })
        .collect();
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    files
}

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
