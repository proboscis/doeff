//! The layer files of a repo with the site each module has.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::facts::{Language, language_of, read_facts};
use super::layers::{LayerId, LayerSettings};
use super::module_index::{ModuleIndex, Roads};
use super::named_walk;
use super::names::module_of;
use super::paths::{relative_path, under};
use super::source_files::{SourceFile, walk_files};

/// Index of module spelling -> location (to resolve import targets to layers and services).
pub(super) type SiteIndex<'a> = ModuleIndex<'a, ModuleSite>;

/// One file of a layer's population.
#[derive(Debug, Clone)]
pub(super) struct LayerFile {
    pub(super) file: SourceFile,
    pub(super) module: String,
    pub(super) site: ModuleSite,
}

/// A module's location — the layer, the actual dir of the matched location, and the name of the service matched by the `*` segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ModuleSite {
    layer: LayerId,
    dir: String,
    service: Option<String>,
    /// Whether the layer was inferred from the tag's role rather than the path (a module outside the locations declared in architecture.hy).
    by_tags: bool,
}

/// Whether it is a file of a layer's population — under some layer's location, with a matching extension, and not containing an excluded segment. If two or more locations match,
/// the one with more segments (the more specific location) is taken, and if equal, the earlier layer in the layer order.
pub(super) fn classify_layer_file(rel: &str, layers: &LayerSettings) -> Option<(ModuleSite, Language)> {
    let language = language_of(Path::new(rel))?;
    let extension = Path::new(rel).extension()?.to_str()?;
    if !layers.extensions.contains(extension) || rel.split('/').any(|part| layers.exclude.contains(part)) {
        return None;
    }
    let mut best: Option<(usize, ModuleSite)> = None;
    for (index, layer) in layers.layers.iter().enumerate() {
        for place in &layer.places {
            if let Some(found) = place.matches(rel) {
                if best.as_ref().is_none_or(|(depth, _)| place.depth() > *depth) {
                    best = Some((place.depth(), ModuleSite { layer: LayerId(index), dir: found.dir, service: found.service, by_tags: false }));
                }
            }
        }
    }
    best.map(|(_, site)| (site, language))
}

/// Infers the layer of a module outside the declared locations (under architecture.hy's root) from the :role tag. If one layer allows the role, that layer;
/// if two or more, the layer with the same name in a path segment (a layer-first dir), if any. None if it cannot be inferred (it is not in the population of the layer rules).
pub(super) fn infer_layer_site(rel: &str, source: &str, layers: &LayerSettings) -> Option<(ModuleSite, Language)> {
    let infer_root = layers.infer_root.as_ref()?;
    let language = language_of(Path::new(rel))?;
    let extension = Path::new(rel).extension()?.to_str()?;
    if !rel.starts_with(&format!("{}/", infer_root)) || !layers.extensions.contains(extension) || rel.split('/').any(|part| layers.exclude.contains(part)) {
        return None;
    }
    // Only modules of layer-first dirs (a layer name appears in a segment under root — controllers/core/… etc.) are inferred. Dirs of old features are not put into the population of the layer rules
    // (what was not in it before is not added).
    let parts: Vec<&str> = rel.split('/').collect();
    let dirs = &parts[..parts.len().saturating_sub(1)];
    let by_path = (0..layers.layers.len()).map(LayerId).find(|id| dirs.contains(&layers.layers[id.0].name.as_str()))?;
    let facts = read_facts(language, source, &module_of(rel), &layers.tags);
    let roles: Vec<String> = facts.tag_sets().iter().filter_map(|t| t.role.clone()).filter(|r| !r.is_empty()).collect();
    let candidates: Vec<LayerId> = (0..layers.layers.len())
        .map(LayerId)
        .filter(|id| !roles.is_empty() && roles.iter().all(|role| layers.layers[id.0].roles.as_ref().is_some_and(|allowed| allowed.contains(role))))
        .collect();
    let dir = rel.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default();
    // If one layer allows the role, that layer; if two or more, choose the layer of the path segment. What cannot be inferred by tag (no role, or a role of no layer) is placed in the layer of the path segment, and
    // the tag rules (DOEFF104, 105) give the reason.
    let (layer, by_tags) = match candidates.as_slice() {
        [only] => (*only, true),
        [] => (by_path, false),
        many => (many.iter().copied().find(|id| *id == by_path).unwrap_or(many[0]), true),
    };
    Some((ModuleSite { layer, dir, service: None, by_tags }, language))
}

/// Collects all modules under the layer locations (in layer order, and in path order within a layer). With a read range (`scope`, file_local_scope), only the ones under it,
/// opening nothing else.
pub(super) fn collect_layer_files(root: &Path, layers: &LayerSettings, scope: Option<&[PathBuf]>) -> Vec<LayerFile> {
    let under = |dir: PathBuf| named_walk::starts(&dir, scope, |_| true).into_iter().flat_map(|start| walk_files(&start));
    let mut found: BTreeMap<String, LayerFile> = BTreeMap::new();
    let bases: BTreeSet<String> = layers.layers.iter().flat_map(|layer| layer.places.iter().map(|place| place.base())).collect();
    for base in bases {
        for path in under(root.join(&base)) {
            let Some(rel) = relative_path(root, &path) else { continue };
            if found.contains_key(&rel) {
                continue;
            }
            if let Some((site, language)) = classify_layer_file(&rel, layers) {
                found.insert(rel.clone(), LayerFile { module: module_of(&rel), site, file: SourceFile { rel, path, language } });
            }
        }
    }
    // Modules outside the declared locations are put into the population with their layer inferred from the tag's role (location violations are emitted separately by DOEFF114, 115).
    if let Some(infer_root) = &layers.infer_root {
        for path in under(root.join(infer_root)) {
            let Some(rel) = relative_path(root, &path) else { continue };
            if found.contains_key(&rel) || language_of(&path).is_none() {
                continue;
            }
            let Ok(source) = std::fs::read_to_string(&path) else { continue };
            if let Some((site, language)) = infer_layer_site(&rel, &source, layers) {
                found.insert(rel.clone(), LayerFile { module: module_of(&rel), site, file: SourceFile { rel, path, language } });
            }
        }
    }
    let mut out: Vec<LayerFile> = found.into_values().collect();
    out.sort_by(|a, b| (a.site.layer, &a.file.rel).cmp(&(b.site.layer, &b.file.rel)));
    out
}

/// The module location index of a single-file run — applies the same procedure as `collect_layer_files` (under the declared locations it is decided by path; outside the declaration and under infer_root it is inferred from contents)
/// only to the files of the modules looked up. The written file (`own`, if there is one) has the location judged from its pre-save contents, and overrides other files for its own module.
pub(super) fn named_site_index<'a>(root: &'a Path, layers: &'a LayerSettings, own: Option<&LayerFile>) -> SiteIndex<'a> {
    let bases: BTreeSet<String> = layers.layers.iter().flat_map(|layer| layer.places.iter().map(|place| place.base())).collect();
    SiteIndex::named(
        root,
        bases.into_iter().collect(),
        layers.infer_root.clone(),
        own.map(|own| (own.module.clone(), own.site.clone())),
        Box::new(move |rel: &str, path: &Path, roads: Roads| {
            let by_path = roads.in_bases.then(|| classify_layer_file(rel, layers)).flatten().map(|(site, _)| site);
            let site = match by_path {
                Some(site) => Some(site),
                None if roads.in_infer_root => {
                    std::fs::read_to_string(path).ok().and_then(|source| infer_layer_site(rel, &source, layers)).map(|(site, _)| site)
                }
                None => None,
            };
            site.map(|site| (site.layer, site))
        }),
    )
}

/// Resolves an import target to a module of the population (the module itself, or `module.name`). None if outside the population.
pub(super) fn resolve_target<'i>(target: &'i str, index: &SiteIndex<'_>) -> Option<(&'i str, ModuleSite)> {
    if let Some(site) = index.get(target) {
        return Some((target, site));
    }
    let (owner, _) = target.rsplit_once('.')?;
    index.get(owner).map(|site| (owner, site))
}
