//! The files the layer rules judge and where each one sits: the walk of the population, and the layer and service of a module.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use super::{architecture, hy_files, named_walk};
use super::facts::{Language, read_facts};
use super::layers::{LayerId, LayerSettings};
use super::module_index::{ModuleIndex, Roads};
use super::names::module_of;
use super::paths::relative_path;

/// Index of module spelling -> location (to resolve import targets to layers and services).
pub(super) type SiteIndex<'a> = ModuleIndex<'a, ModuleSite>;

/// One file of the population.
#[derive(Debug, Clone)]
pub(super) struct SourceFile {
    pub(super) rel: String,
    pub(super) path: PathBuf,
    pub(super) language: Language,
}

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
    pub(super) layer: LayerId,
    pub(super) dir: String,
    pub(super) service: Option<String>,
    /// Whether the layer was inferred from the tag's role rather than the path (a module outside the locations declared in architecture.hy).
    pub(super) by_tags: bool,
}

/// Whether the path is inside the range to read (file_local_scope — None = everything).
pub(super) fn in_scope(path: &Path, scope: Option<&[PathBuf]>) -> bool {
    scope.is_none_or(|only| only.iter().any(|p| path.starts_with(p)))
}

/// Decides the language from the path's extension (None if neither Hy nor Python).
pub(super) fn language_of(path: &Path) -> Option<Language> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("py") => Some(Language::Python),
        Some("hy" | "hyk" | "hyp") => Some(Language::Hy),
        _ => None,
    }
}

/// Whether rel is under dir (or is dir itself).
pub(super) fn under(rel: &str, dir: &str) -> bool {
    dir.is_empty() || rel == dir || rel.starts_with(&format!("{}/", dir))
}

/// Whether rel matches the way a location is written (a dir, or a prefix match before a trailing `*`).
pub(super) fn matches_place(rel: &str, place: &str) -> bool {
    match place.strip_suffix('*') {
        Some(prefix) => rel.starts_with(prefix),
        None => under(rel, place),
    }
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

/// Collects all files under a dir (skipping unreadable branches; symlinks are not followed).
pub(super) fn walk_files(dir: &Path) -> Vec<PathBuf> {
    WalkDir::new(dir).follow_links(false).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file()).map(|e| e.into_path()).collect()
}

/// The repo's Hy files (path from the root and absolute path — in walk order).
pub(super) fn hy_rel_files(root: &Path) -> Vec<(String, PathBuf)> {
    hy_files::collect(root).into_iter().filter_map(|path| relative_path(root, &path).map(|rel| (rel, path))).collect()
}
