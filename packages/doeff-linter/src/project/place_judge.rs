//! Judges where files sit against the places architecture.hy declares (DOEFF114, 115), unused dependencies (DOEFF117) and the places of world handlers.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index::HyFileIndex;

use crate::models::Severity;
use crate::position::Range;
use super::{architecture, explain, layers};
use super::draft::{Draft, zero_range};
use super::explain::Explain;
use super::facts::read_facts;
use super::layer_files::{LayerFile, SourceFile, language_of, walk_files};
use super::layers::LayerSettings;
use super::names::module_of;
use super::paths::{declared_rel, relative_path};
use super::rule::ProjectRule;

/// Whole run or single file (DOEFF115's dir notice is emitted once per dir in a whole run, and on that file in a single-file run).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PlaceScope {
    Whole,
    Single,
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

/// Comparison of a file against the location declarations (as declared, a file in an undeclared location, a dir not in the declaration).
enum PlaceVerdict {
    Declared,
    UndeclaredPlace(explain::PlaceProblem),
    UndeclaredDirectory { dir: String, problem: explain::DirectoryProblem },
}

/// Checks one file against the declaration.
fn place_verdict(rel: &str, architecture: &architecture::Architecture) -> PlaceVerdict {
    let root = layers::normalize_dir(&architecture.root);
    let rest = rel.strip_prefix(&format!("{}/", root)).unwrap_or(rel);
    // Package markers (`__init__.py`, `__init__.hy`) are not modules of a location.
    if Path::new(rel).file_stem().is_some_and(|stem| stem == "__init__") {
        return PlaceVerdict::Declared;
    }
    let parts: Vec<&str> = rest.split('/').collect();
    // Under the simulated environment's location (:verification-environment) counts as declared — a location that is not a service.
    if let (Some(place), [first, _, ..]) = (architecture.verification_environment.as_deref(), parts.as_slice()) {
        if *first == place {
            return PlaceVerdict::Declared;
        }
    }
    let service_layers: BTreeSet<&str> =
        architecture.layers.iter().map(|l| l.name.as_str()).filter(|l| architecture.foundation.as_deref() != Some(*l)).collect();
    match parts.as_slice() {
        [file] if Path::new(file).file_stem().and_then(|stem| stem.to_str()).is_some_and(|stem| architecture.root_modules.iter().any(|m| m == stem)) => {
            PlaceVerdict::Declared
        }
        [_file] => PlaceVerdict::UndeclaredPlace(explain::PlaceProblem::DirectlyUnderRoot),
        [first, ..] if architecture.foundation.as_deref() == Some(*first) => PlaceVerdict::Declared,
        [first, _file] if architecture.shared.as_deref() == Some(*first) || architecture.service_by_dir(first).is_some() => {
            PlaceVerdict::UndeclaredPlace(explain::PlaceProblem::DirectlyUnderService { service: first.to_string() })
        }
        [first, second, ..] if architecture.shared.as_deref() == Some(*first) => {
            if service_layers.contains(second) {
                PlaceVerdict::Declared
            } else {
                PlaceVerdict::UndeclaredDirectory {
                    dir: format!("{}/{}/{}", root, first, second),
                    problem: explain::DirectoryProblem::LayerNotDeclared { service: first.to_string(), layer: second.to_string(), declared: service_layers.iter().map(|l| l.to_string()).collect() },
                }
            }
        }
        [first, second, ..] => match architecture.service_by_dir(first) {
            Some(service) if service.layers.iter().any(|l| l == second) => PlaceVerdict::Declared,
            Some(service) => PlaceVerdict::UndeclaredDirectory {
                dir: format!("{}/{}/{}", root, first, second),
                problem: explain::DirectoryProblem::LayerNotDeclared { service: service.name.clone(), layer: second.to_string(), declared: service.layers.clone() },
            },
            None => PlaceVerdict::UndeclaredDirectory {
                dir: format!("{}/{}", root, first),
                problem: explain::DirectoryProblem::ServiceNotDeclared { dir: first.to_string(), services: architecture.services.iter().map(|s| s.name.clone()).collect() },
            },
        },
        [] => PlaceVerdict::Declared,
    }
}

/// DOEFF114, 115: checks modules under root against architecture.hy's declarations. In a whole run, 115 is emitted only once per dir, at the first file.
pub(super) fn judge_places(
    root: &Path,
    architecture: &architecture::Architecture,
    layers: &LayerSettings,
    files: &[SourceFile],
    enabled: &BTreeSet<ProjectRule>,
    scope: PlaceScope,
    single_source: Option<&str>,
) -> Vec<Draft> {
    let _ = root;
    let mut drafts = Vec::new();
    // Proposed destination: the service from the :context tag (`-` becomes `_`), the layer from the layer inferred from the :role tag, or, if it cannot be inferred, the layer name of the current path segment.
    let destination = |file: &SourceFile| -> String {
        let source = match single_source {
            Some(text) => Some(text.to_string()),
            None => std::fs::read_to_string(&file.path).ok(),
        }
        .unwrap_or_default();
        let facts = read_facts(file.language, &source, &module_of(&file.rel), &layers.tags);
        let service = facts
            .tag_sets()
            .iter()
            .find_map(|t| t.context.clone().filter(|c| !c.is_empty()))
            .map(|c| c.replace('-', "_"))
            .unwrap_or_else(|| "<service>".to_string());
        let parts: Vec<&str> = file.rel.split('/').collect();
        let by_path = layers.layers.iter().find(|l| parts[..parts.len().saturating_sub(1)].contains(&l.name.as_str())).map(|l| l.name.clone());
        // The layer, if exactly one layer allows all the :role tags.
        let roles: Vec<String> = facts.tag_sets().iter().filter_map(|t| t.role.clone()).filter(|r| !r.is_empty()).collect();
        let by_roles = || {
            let fitting: Vec<&layers::LayerSpec> = layers
                .layers
                .iter()
                .filter(|l| !roles.is_empty() && roles.iter().all(|role| l.roles.as_ref().is_some_and(|allowed| allowed.contains(role))))
                .collect();
            match fitting.as_slice() {
                [only] => Some(only.name.clone()),
                _ => None,
            }
        };
        // The layer is inferred from the definition's :role (DOEFF114 is emitted because the location is wrong — the current path segment cannot be the proposal), and only when it cannot be inferred, the layer name of the path segment.
        let layer = by_roles().or(by_path).unwrap_or_else(|| "<layer>".to_string());
        let name = parts.last().copied().unwrap_or("");
        let root_dir = layers::normalize_dir(&architecture.root);
        match architecture.foundation.as_deref() == Some(layer.as_str()) {
            true => format!("{}/{}/{}", root_dir, layer, name),
            false => format!("{}/{}/{}/{}", root_dir, service, layer, name),
        }
    };
    let mut reported_dirs = BTreeSet::new();
    for file in files {
        let draft = |rule: ProjectRule, range: Range, message: String, detail: Option<String>, explain: Explain, rel: String| Draft {
            rule,
            layer: None,
            rel,
            path: file.path.clone(),
            range,
            message,
            detail,
            base: Severity::Error,
            explain,
        };
        match place_verdict(&file.rel, architecture) {
            PlaceVerdict::Declared => {}
            PlaceVerdict::UndeclaredPlace(problem) => {
                if enabled.contains(&ProjectRule::UndeclaredPlace) {
                    drafts.push(draft(
                        ProjectRule::UndeclaredPlace,
                        zero_range(),
                        format!("{} is in an undeclared location", file.rel),
                        None,
                        Explain::UndeclaredPlace { rel: file.rel.clone(), problem, root: architecture.root.clone(), destination: destination(file) },
                        file.rel.clone(),
                    ));
                }
            }
            PlaceVerdict::UndeclaredDirectory { dir, problem } => {
                // A module in a dir outside the declaration is also emitted per file (visible per file in the editor, with a destination proposal attached per file).
                if enabled.contains(&ProjectRule::UndeclaredPlace) {
                    drafts.push(draft(
                        ProjectRule::UndeclaredPlace,
                        zero_range(),
                        format!("{} is in an undeclared location", file.rel),
                        None,
                        Explain::UndeclaredPlace {
                            rel: file.rel.clone(),
                            problem: explain::PlaceProblem::InUndeclaredDirectory { dir: dir.clone() },
                            root: architecture.root.clone(),
                            destination: destination(file),
                        },
                        file.rel.clone(),
                    ));
                }
                let first_in_dir = scope == PlaceScope::Single || reported_dirs.insert(dir.clone());
                if enabled.contains(&ProjectRule::UndeclaredDirectory) && first_in_dir {
                    drafts.push(draft(
                        ProjectRule::UndeclaredDirectory,
                        zero_range(),
                        format!("dir {} is not declared in architecture.hy", dir),
                        None,
                        Explain::UndeclaredDirectory { dir: dir.clone(), problem },
                        dir,
                    ));
                }
            }
        }
    }
    drafts
}

/// DOEFF117 (info): a declared dependency that no module of that service reads. Positioned at the defservice name in architecture.hy.
pub(super) fn judge_unused_dependencies(root: &Path, architecture: &architecture::Architecture, crossings: &BTreeSet<(String, String)>) -> Vec<Draft> {
    let mut drafts = Vec::new();
    for service in &architecture.services {
        for dependency in &service.depends_on {
            if crossings.contains(&(service.name.clone(), dependency.clone())) {
                continue;
            }
            drafts.push(Draft {
                rule: ProjectRule::UnusedDependency,
                layer: None,
                rel: declared_rel(root, &service.file),
                path: service.file.clone(),
                range: service.range,
                message: format!("{}'s :depends-on entry {} is not read by any module of {}", service.name, dependency, service.name),
                detail: Some(format!("{}>{}", service.name, dependency)),
                base: Severity::Info,
                explain: Explain::UnusedDependency { service: service.name.clone(), dependency: dependency.clone() },
            });
        }
    }
    drafts
}

/// DOEFF132: each definition of the allow-list one by one — whether the module is in a layer location (layer foundation) or in `:world-handler-places`, and, for a Hy module, whether the definition exists.
/// Positioned at the element of the list in architecture.hy (whole run only).
pub(super) fn judge_world_handler_places(
    root: &Path,
    architecture: &architecture::Architecture,
    layers: &layers::LayerSettings,
    layer_files: &[LayerFile],
    world_place_files: &[(String, SourceFile)],
    hy: &HashMap<String, HyFileIndex>,
) -> Vec<Draft> {
    let rel = declared_rel(root, &architecture.path);
    let foundation = architecture.foundation.as_deref();
    let mut drafts = Vec::new();
    for handler in &architecture.world_handlers {
        let module = handler.definition.mangled_module();
        let target = handler.definition.target();
        let check_definition = |file_rel: &str| match hy.get(file_rel) {
            Some(index) if !index.definitions.iter().any(|d| d.qualified_name == target) => {
                Some(format!("{} has no definition {}", file_rel, handler.definition.name))
            }
            _ => None,
        };
        let file = layer_files.iter().find(|f| architecture::mangle_dotted(&f.module) == module);
        let problem = match file {
            Some(file) => {
                let layer = &layers.layers[file.site.layer.0].name;
                if Some(layer.as_str()) != foundation {
                    Some(format!("{} is in layer {} — place it only in the foundation layer", file.file.rel, layer))
                } else {
                    check_definition(&file.file.rel)
                }
            }
            None => match world_place_files.iter().find(|(m, _)| architecture::mangle_dotted(m) == module) {
                Some((_, file)) => check_definition(&file.rel),
                None => Some(format!("module {} is not in a layer location (no such module, or a location outside the layers)", handler.definition.module)),
            },
        };
        if let Some(problem) = problem {
            let spelling = handler.definition.spelling();
            drafts.push(Draft {
                rule: ProjectRule::WorldHandlerMisplaced,
                layer: None,
                rel: rel.clone(),
                path: architecture.path.clone(),
                range: handler.range,
                message: format!("allow-list definition {} — {}", spelling, problem),
                detail: Some(spelling.clone()),
                base: Severity::Error,
                explain: Explain::WorldHandlerMisplaced { definition: spelling, problem },
            });
        }
    }
    drafts
}
