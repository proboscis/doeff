//! The evidence of raw side effects that the definitions of a Hy file hold.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index::{self, Definition, DefinitionKind, HyFileIndex, RawStrength};

use crate::models::Severity;
use crate::position::{Position, Range};
use super::architecture;
use super::draft::Draft;
use super::explain::Explain;
use super::layers;
use super::names::hy_mangle;
use super::raw_settings;
use super::rule::ProjectRule;
use super::world_catalog;

/// Position of evidence (file, range, name) — to distinguish evidence that overlaps between a nested definition and an outer one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct EvidenceSpot {
    pub(super) path: String,
    pub(super) start: Position,
    pub(super) end: Position,
    pub(super) name: String,
}

/// Where evidence is in the file's index (the definition's index, and the index in that definition's evidence list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct EvidenceRef {
    pub(super) definition: usize,
    pub(super) evidence: usize,
}

/// The definition spelling used in keys (a nested one is `outer.inner`, mangled).
pub(super) fn definition_label(definition: &Definition) -> String {
    match &definition.container {
        Some(container) => format!("{}.{}", hy_mangle(container), hy_mangle(&definition.name)),
        None => hy_mangle(&definition.name),
    }
}

/// Among direct evidence of raw side effects, nested overlapping ones are attributed once to the innermost definition (the population of DOEFF106).
/// Within the modules of boundary parts (:boundary-parts of architecture.hy), whether the evidence is of a raw side effect whose target falls within the declaration
/// (DOEFF106 does not count it as a hit). Evidence outside the kinds, and evidence in modules with no declaration, still match as before.
pub(super) fn boundary_allows(raw: &raw_settings::RawSettingsSpec, module: &str, category: hy_index::RawCategory) -> bool {
    raw.boundary
        .get(&architecture::mangle_dotted(module))
        .is_some_and(|touches| touches.contains(&world_catalog::touch_of_raw(category)))
}

pub(super) fn innermost_raw_evidence(definitions: &[Definition]) -> Vec<EvidenceRef> {
    let mut chosen: BTreeMap<EvidenceSpot, EvidenceRef> = BTreeMap::new();
    for (definition_index, definition) in definitions.iter().enumerate() {
        for (evidence_index, evidence) in definition.raw.direct.iter().enumerate() {
            let spot = EvidenceSpot { path: evidence.path.clone(), start: evidence.range.start, end: evidence.range.end, name: evidence.name.clone() };
            let candidate = EvidenceRef { definition: definition_index, evidence: evidence_index };
            let keep_current = chosen.get(&spot).is_some_and(|current| definitions[current.definition].full_range.start >= definition.full_range.start);
            if !keep_current {
                chosen.insert(spot, candidate);
            }
        }
    }
    chosen.into_values().collect()
}

/// One hit of DOEFF131 (the owner definition's index — None for a top-level expression; the handler's spelling; the roster definition's sentence that may name it; the position).
pub(super) struct WorldSpot {
    pub(super) owner: Option<usize>,
    pub(super) spelling: String,
    pub(super) allowed: String,
    pub(super) range: Range,
}

/// Places that name a catalog real-I/O handler outside the roster definitions (and the nested definitions inside them) (references and calls — import lines are not counted).
/// The same handler in the same definition is one finding.
pub(super) fn world_handler_spots(hy_file: &HyFileIndex, architecture: &architecture::Architecture) -> Vec<WorldSpot> {
    let wrapped = architecture.world_catalog().world_targets(architecture);
    let listed = architecture.world_definition_targets();
    let definitions = &hy_file.definitions;
    let in_import = |range: &Range| hy_file.imports.iter().any(|imp| imp.range.start <= range.start && range.end <= imp.range.end);
    let spots = hy_file
        .references
        .iter()
        .filter(|r| !in_import(&r.range))
        .filter_map(|r| r.target.as_ref().map(|t| (t, r.range)))
        .chain(hy_file.calls.iter().filter_map(|c| c.target.as_ref().map(|t| (t, c.range))));
    let catalog = architecture.world_catalog();
    let mut chosen: BTreeMap<(Option<usize>, String), Range> = BTreeMap::new();
    for (target, range) in spots {
        // Catalog rows that are not counted (migration-period rows that can only be written in :wraps) are not counted.
        if !wrapped.contains_key(target) || !catalog.handlers.get(target).is_some_and(|h| h.counts()) {
            continue;
        }
        let inside = |d: &Definition| d.full_range.start <= range.start && range.end <= d.full_range.end;
        if definitions.iter().any(|d| inside(d) && listed.contains_key(&d.qualified_name)) {
            continue;
        }
        let owner = definitions.iter().enumerate().filter(|(_, d)| inside(d)).max_by_key(|(_, d)| d.full_range.start).map(|(index, _)| index);
        chosen.entry((owner, target.clone())).or_insert(range);
    }
    chosen
        .into_iter()
        .map(|((owner, target), range)| {
            let (spelling, by, _) = &wrapped[&target];
            let allowed = if by.is_empty() { "no definition in the roster lists this handler in :wraps".to_string() } else { by.join(", ") };
            WorldSpot { owner, spelling: spelling.clone(), allowed, range }
        })
        .collect()
}

/// Also applies the roster-permission rules DOEFF106 and 131 to Hy files outside the layer locations (dirs outside the layers, :raw-io-roots outside architecture's :root)
/// — only the roster definitions may touch the outside world, and files breaching the locations (DOEFF114) are no exception. Test files
/// (tests in a path segment, a name that is test_ or conftest) and :exclude segments are removed (edge tests belong to DOEFF133).
pub(super) fn judge_unplaced_world(
    root: &Path,
    architecture: &architecture::Architecture,
    raw: &raw_settings::RawSettingsSpec,
    placed: &BTreeSet<&str>,
    hy: &HashMap<String, HyFileIndex>,
    enabled: &BTreeSet<ProjectRule>,
) -> Vec<Draft> {
    let roots: Vec<String> = match &architecture.raw_io_roots {
        Some(roots) => roots.iter().map(|r| layers::normalize_dir(r)).collect(),
        None => vec![layers::normalize_dir(&architecture.root)],
    };
    let modules = raw.world_modules.clone().unwrap_or_default();
    let mut rels: Vec<&String> = hy.keys().filter(|rel| !placed.contains(rel.as_str())).collect();
    rels.sort();
    let mut drafts = Vec::new();
    for rel in rels {
        let parts: Vec<&str> = rel.split('/').collect();
        let name = parts.last().copied().unwrap_or("");
        let under_root = roots.iter().any(|r| rel.starts_with(&format!("{}/", r)));
        let excluded = parts.iter().any(|p| architecture.exclude.iter().any(|e| e == p)) || name.starts_with("test_") || name.starts_with("conftest");
        if !under_root || excluded {
            continue;
        }
        let file = &hy[rel];
        let definitions = &file.definitions;
        // A volume of executable ADRs (a file with defadr) is a volume of tests that pytest collects — excluded like test files.
        if definitions.iter().any(|d| d.kind == DefinitionKind::Defadr) {
            continue;
        }
        // Real I/O inside a deftest (including the law tests of ADR volumes) is the tests' share (edge tests — DOEFF133) and is not counted here.
        let in_test = |index: usize| {
            let target = &definitions[index];
            target.kind == DefinitionKind::Deftest
                || definitions.iter().any(|d| d.kind == DefinitionKind::Deftest && d.full_range.start <= target.full_range.start && target.full_range.end <= d.full_range.end)
        };
        let path = root.join(rel);
        let draft = |rule: ProjectRule, range: Range, message: String, detail: String, base: Severity| Draft {
            rule,
            layer: None,
            rel: rel.clone(),
            path: path.clone(),
            range,
            message: message.clone(),
            detail: Some(detail),
            base,
            explain: Explain::WorldOutsideLayers { subject: message },
        };
        if enabled.contains(&ProjectRule::RawSideEffectDirect) && !modules.contains(&architecture::mangle_dotted(&file.module)) {
            for found in innermost_raw_evidence(definitions)
                .into_iter()
                .filter(|f| !in_test(f.definition))
                .filter(|f| !boundary_allows(raw, &file.module, definitions[f.definition].raw.direct[f.evidence].category))
            {
                let definition = &definitions[found.definition];
                let evidence = &definition.raw.direct[found.evidence];
                drafts.push(draft(
                    ProjectRule::RawSideEffectDirect,
                    evidence.range,
                    format!(
                        "definition {} (outside the layer locations) directly touches raw side effect {} ({}) — only the modules of definitions in architecture.hy's :world-handlers may touch raw side effects",
                        definition.name,
                        evidence.name,
                        evidence.category.as_str()
                    ),
                    format!("{}::{}", definition_label(definition), evidence.name),
                    if evidence.strength == RawStrength::Strong { Severity::Error } else { Severity::Warning },
                ));
            }
        }
        if enabled.contains(&ProjectRule::WorldHandlerNamedOutsideList) {
            for spot in world_handler_spots(file, architecture).into_iter().filter(|s| !s.owner.is_some_and(in_test)) {
                let label = spot.owner.map(|i| definition_label(&definitions[i])).unwrap_or_else(|| "module top level".to_string());
                let shown = spot.owner.map(|i| definitions[i].name.clone()).unwrap_or_else(|| "module top level".to_string());
                drafts.push(draft(
                    ProjectRule::WorldHandlerNamedOutsideList,
                    spot.range,
                    format!(
                        "{} (outside the layer locations) names doeff's real I/O handler {} — only the definitions in architecture.hy's :world-handlers ({}) may name it",
                        shown, spot.spelling, spot.allowed
                    ),
                    format!("{}::world::{}", label, spot.spelling),
                    Severity::Error,
                ));
            }
        }
    }
    drafts
}
