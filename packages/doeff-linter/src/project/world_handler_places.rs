//! The rule on the places of world handlers.

use std::collections::HashMap;
use std::path::Path;

use doeff_indexer::hy_index::HyFileIndex;

use crate::models::Severity;
use super::architecture;
use super::draft::Draft;
use super::explain::Explain;
use super::layer_files::LayerFile;
use super::layers;
use super::paths::declared_rel;
use super::rule::ProjectRule;
use super::source_files::SourceFile;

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
