//! Judges one module of a layer (DOEFF101-108 and the rules that hold per layer), with the raw side effects its definitions touch.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index;
use doeff_indexer::hy_index::{Definition, DefinitionKind, HyFileIndex, RawCategory, RawStrength};

use crate::models::Severity;
use crate::position::{LineIndex, Position, Range, first_line_range};
use crate::python_syntax::Unreadable;
use super::{architecture, env_branch, layers, match_field_names, python_env, raw_settings, settings, typed_values, world_catalog};
use super::draft::Draft;
use super::explain::{Explain, Narrator, Placement};
use super::facts::{ByteSpan, Language, Misread, ModuleFacts, read_facts};
use super::layer_files::{LayerFile, ModuleSite, SiteIndex};
use super::layers::{LayerId, LayerSettings};
use super::names::hy_mangle;
use super::report::ModuleSummary;
use super::rule::ProjectRule;
use super::settings::ProjectSettings;

/// The result of judging one layer module (draft violations, one row of the map, the reason it could not be read, and the pairs that read another service).
#[derive(Default)]
pub(super) struct LayerJudgement {
    pub(super) drafts: Vec<Draft>,
    pub(super) summary: Option<ModuleSummary>,
    pub(super) errors: Vec<String>,
    /// Why the file could not be read, if it could not.
    pub(super) unread: Option<Unreadable>,
    /// (this file's service, the service of the import target) — to find declared but unused dependencies (DOEFF117).
    pub(super) crossings: Vec<(String, String)>,
}

/// Judges one layer module (draft violations, one row of the map, the reason it could not be read).
pub(super) fn judge_layer_file(
    file: &LayerFile,
    source: &str,
    layers: &LayerSettings,
    settings: &ProjectSettings,
    enabled: &BTreeSet<ProjectRule>,
    index: &SiteIndex<'_>,
    hy_file: Option<&HyFileIndex>,
) -> LayerJudgement {
    let facts = read_facts(file.file.language, source, &file.module, &layers.tags);
    let mut errors = Vec::new();
    let mut unread = None;
    for misread in facts.errors.iter() {
        match misread {
            Misread::Unclosed(places) => errors.push(format!("{}: there are {} places where a parenthesis or string is not closed", file.file.rel, places)),
            Misread::NoTree(reason) => unread = Some(reason.clone()),
        }
    }
    let lines = LineIndex::new(source);
    let spec = &layers.layers[file.site.layer.0];
    let mut roles: Vec<String> = Vec::new();
    for tags in facts.tag_sets() {
        if let Some(role) = tags.role.clone().filter(|r| !r.is_empty() && !roles.contains(r)) {
            roles.push(role);
        }
    }
    let placement = Placement { layer: file.site.layer, dir: file.site.dir.clone(), service: file.site.service.clone(), roles, by_tags: file.site.by_tags };
    let contexts: Vec<String> = facts.tag_sets().into_iter().filter_map(|t| t.context.clone()).filter(|c| !c.is_empty()).collect();
    let narrator = Narrator { layers: Some(layers), raw: settings.raw.as_ref() };
    let layer_reason = narrator.layer_reason(&placement);
    let judge = LayerJudge { file, source, lines: &lines, layers, layer: file.site.layer, placement };
    let mut drafts = Vec::new();
    if enabled.contains(&ProjectRule::ModuleDeclaresTags) {
        drafts.extend(judge.declares_tags(&facts));
    }
    if enabled.contains(&ProjectRule::RoleMatchesLayer) {
        drafts.extend(judge.role_matches_layer(&facts));
    }
    if enabled.contains(&ProjectRule::LayerTypesOnly) && spec.types_only {
        drafts.extend(judge.types_only(&facts));
    }
    if enabled.contains(&ProjectRule::LayerForbiddenModule) {
        drafts.extend(judge.forbidden_modules(&facts));
    }
    if enabled.contains(&ProjectRule::LayerImportDirection) {
        drafts.extend(judge.import_direction(&facts, index));
    }
    // DOEFF169: all Hy files in the layer locations (no settings needed — a match clause that never matches).
    if enabled.contains(&ProjectRule::MatchFieldHyphen) && file.file.language == Language::Hy {
        drafts.extend(judge.match_field_hyphens());
    }
    // DOEFF170, 171: Hy and Python files of layers that pass values by type only (architecture.hy's layer :wire-free True — agora's core)
    // (the Python fields are #2203 — a mapping in a .py dataclass field was silently missed).
    let wire_free_rules = [ProjectRule::WireInWireFreeLayer, ProjectRule::BareMapInWireFreeLayer];
    if spec.wire_free && wire_free_rules.iter().any(|r| enabled.contains(r)) {
        drafts.extend(judge.wire_free(enabled));
    }
    // DOEFF172: smell of where mappings are placed — all Hy and Python files in the layer locations (fields only outside the layers that pass values by type only — those are DOEFF171, (2) of #2143).
    if enabled.contains(&ProjectRule::DictOutsideItsPlace) {
        drafts.extend(judge.dict_smells(!spec.wire_free));
    }
    // DOEFF168: only Hy files of layers in the declaration's :layers (business layers — locations whose layer is unknown are outside the layer rules).
    if let Some(decl) = settings.architecture.as_ref().and_then(|a| a.environment_branches.as_ref()) {
        if enabled.contains(&ProjectRule::EnvironmentBranch) && file.file.language == Language::Hy && decl.layers.contains(&spec.name) {
            drafts.extend(judge.environment_branches(decl));
        }
    }
    let mut crossings = Vec::new();
    if let Some(architecture) = &settings.architecture {
        // Finding the service of each import looks its file up on disk: it is not done in a run where no rule asks for it (the land gate's DOEFF126 run).
        if [ProjectRule::ServiceDependency, ProjectRule::UnusedDependency].iter().any(|rule| enabled.contains(rule)) {
            let (found, crossed) = judge.service_dependencies(
                &facts,
                index,
                architecture,
                enabled.contains(&ProjectRule::ServiceDependency),
                enabled.contains(&ProjectRule::LayerImportDirection),
            );
            drafts.extend(found);
            crossings = crossed;
        }
        if enabled.contains(&ProjectRule::PlacedDependency) {
            drafts.extend(judge.placed_dependencies(&facts, index, architecture));
        }
        if enabled.contains(&ProjectRule::ContextMatchesService) {
            // For a service whose name differs from its dir via :dir (compartments hidden in a dir starting with _ — doeff's ADR-DOE-API-001 R15), :context is checked against
            // the service's name, not the dir.
            let declared = judge.placement.service.as_deref().and_then(|s| architecture.service_by_dir(s));
            let shared = settings::ServiceSettings {
                shared: architecture.shared.iter().cloned().collect(),
                guarded: BTreeSet::new(),
                open: BTreeSet::new(),
                exceptions: BTreeSet::new(),
                check_context: true,
            };
            if let Some(mut draft) = judge.context_matches_service(&facts, &contexts, &shared, declared.map(|s| s.name.as_str())) {
                if declared.is_some() {
                    draft.base = Severity::Warning;
                }
                drafts.push(draft);
            }
        }
    }
    if let Some(services) = &settings.services {
        if enabled.contains(&ProjectRule::ServiceBoundary) {
            drafts.extend(judge.service_boundary(&facts, index, services));
        }
        if enabled.contains(&ProjectRule::ContextMatchesService) && services.check_context {
            drafts.extend(judge.context_matches_service(&facts, &contexts, services, None));
        }
    }
    if let (Some(raw), Some(hy_file)) = (&settings.raw, hy_file) {
        // In a repo that has an allowlist, only the modules of the allowlist's definitions are allowed (not allowed by layer).
        let allowed_here = match &raw.world_modules {
            Some(modules) => modules.contains(&architecture::mangle_dotted(&file.module)),
            None => raw.allowed.contains(&file.site.layer),
        };
        if !allowed_here {
            if enabled.contains(&ProjectRule::RawSideEffectDirect) {
                drafts.extend(judge.raw_direct(hy_file, raw, &file.module));
            }
            if enabled.contains(&ProjectRule::RawSideEffectVia) {
                drafts.extend(judge.raw_via(hy_file));
            }
        }
    }
    // Reading environment variables in Python files — for `.py` outside the Hy index too, the same single allowance judgment as the Hy branch is used.
    if let (Some(raw), Language::Python, true) = (&settings.raw, file.file.language, enabled.contains(&ProjectRule::RawSideEffectDirect)) {
        let allowed_here = match &raw.world_modules {
            Some(modules) => modules.contains(&architecture::mangle_dotted(&file.module)),
            None => raw.allowed.contains(&file.site.layer),
        };
        if !allowed_here && !boundary_allows(raw, &file.module, RawCategory::Env) {
            drafts.extend(judge.python_env_direct(raw));
        }
    }
    if let (Some(architecture), Some(hy_file)) = (&settings.architecture, hy_file) {
        if enabled.contains(&ProjectRule::WorldHandlerNamedOutsideList) && !architecture.world_handlers.is_empty() {
            drafts.extend(judge.world_handler_named(hy_file, architecture));
        }
    }
    let tags = facts.summary_tags();
    let summary = ModuleSummary {
        path: file.file.path.clone(),
        rel: file.file.rel.clone(),
        layer: Some(spec.name.clone()),
        context: tags.and_then(|t| t.context.clone()),
        role: tags.and_then(|t| t.role.clone()),
        service: file.site.service.clone(),
        layer_reason: Some(layer_reason),
    };
    LayerJudgement { drafts, summary: Some(summary), errors, unread, crossings }
}

/// A tool bundling what is needed for judging one layer module.
struct LayerJudge<'a> {
    file: &'a LayerFile,
    source: &'a str,
    lines: &'a LineIndex<'a>,
    layers: &'a LayerSettings,
    layer: LayerId,
    /// This file's layer, and the role declared by tag (the subject of the explanation).
    placement: Placement,
}

impl<'a> LayerJudge<'a> {
    /// The layer's name.
    fn layer_name(&self, id: LayerId) -> &'a str {
        &self.layers.layers[id.0].name
    }

    /// Converts a byte range to an editor range.
    fn range(&self, span: ByteSpan) -> Range {
        self.lines.range(span.start, span.end)
    }

    /// Makes one draft.
    fn draft(&self, rule: ProjectRule, range: Range, message: String, detail: Option<String>, explain: Explain) -> Draft {
        Draft {
            explain,
            rule,
            layer: Some(self.layer),
            rel: self.file.file.rel.clone(),
            path: self.file.file.path.clone(),
            range,
            message,
            detail,
            base: Severity::Error,
        }
    }

    /// DOEFF104: definitions with no tags (and no module-head tags either), and modules that claim nothing.
    fn declares_tags(&self, facts: &ModuleFacts) -> Option<Draft> {
        let rel = &self.file.file.rel;
        match (facts.untagged.first(), facts.module_tags.is_some(), facts.tagged.is_empty()) {
            (Some(first), false, _) => {
                let names: Vec<&str> = facts.untagged.iter().map(|n| n.name.as_str()).collect();
                Some(self.draft(
                    ProjectRule::ModuleDeclaresTags,
                    self.range(first.span),
                    format!("{} definition {} has no tags — declare context and role with the contract dict's :tags {{:context … :role …}} or with the module-head tags", rel, names.join(", ")),
                    None,
                    Explain::UntaggedDefinitions { placement: self.placement.clone(), names: names.iter().map(|n| n.to_string()).collect() },
                ))
            }
            (None, false, true) => Some(self.draft(
                ProjectRule::ModuleDeclaresTags,
                first_line_range(self.source),
                format!("{} has no tags (:context and :role) — a module under a layer dir declares its context and role with tags", rel),
                None,
                Explain::NoTags { placement: self.placement.clone() },
            )),
            _ => None,
        }
    }

    /// DOEFF105: for each effective tag, whether it has a role and a context, and the role is allowed in this layer.
    fn role_matches_layer(&self, facts: &ModuleFacts) -> Vec<Draft> {
        let spec = &self.layers.layers[self.layer.0];
        let Some(allowed) = &spec.roles else { return Vec::new() };
        let allowed_text = allowed.iter().cloned().collect::<Vec<_>>().join(" / ");
        facts
            .tag_sets()
            .into_iter()
            .filter(|t| {
                let role = t.role.as_deref().unwrap_or("");
                role.is_empty() || t.context.as_deref().unwrap_or("").is_empty() || !allowed.contains(role)
            })
            .map(|t| {
                let role = t.role.clone().unwrap_or_else(|| "None".to_string());
                self.draft(
                    ProjectRule::RoleMatchesLayer,
                    self.range(t.span),
                    format!(
                        "{} role {} cannot be placed in layer {} (:context and :role are required; allowed roles = {})",
                        self.file.file.rel, role, spec.name, allowed_text
                    ),
                    Some(role),
                    Explain::RoleMismatch { placement: self.placement.clone(), role: t.role.clone(), context: t.context.clone() },
                )
            })
            .collect()
    }

    /// DOEFF103: do not place functions or handlers in a types-only layer.
    fn types_only(&self, facts: &ModuleFacts) -> Option<Draft> {
        let first = facts.functions.first()?;
        let names: Vec<&str> = facts.functions.iter().map(|n| n.name.as_str()).collect();
        Some(self.draft(
            ProjectRule::LayerTypesOnly,
            self.range(first.span),
            format!(
                "{} ({}) defines function / handler {} — {} is a types-only layer",
                self.file.file.rel,
                self.layer_name(self.layer),
                names.join(", "),
                self.layer_name(self.layer)
            ),
            Some("definitions".to_string()),
            Explain::TypesOnly { placement: self.placement.clone(), functions: names.iter().map(|n| n.to_string()).collect() },
        ))
    }

    /// DOEFF170, 171: defwire in a layer that passes values by type only, and mappings / untyped tuples in :pre / :post / field types (the key detail is `<kind>:<name>`). An unreadable
    /// file is reported by DOEFF128, so nothing is emitted here.
    fn wire_free(&self, enabled: &BTreeSet<ProjectRule>) -> Vec<Draft> {
        let read = match self.file.file.language {
            Language::Hy => typed_values::wire_free_hits(self.source),
            Language::Python => typed_values::py_wire_free_hits(self.source),
        };
        let Ok(hits) = read else { return Vec::new() };
        let layer = self.layer_name(self.layer);
        hits.into_iter()
            .filter_map(|hit| {
                let wire = hit.what == typed_values::WireFreeWhat::Wire;
                let rule = if wire { ProjectRule::WireInWireFreeLayer } else { ProjectRule::BareMapInWireFreeLayer };
                if !enabled.contains(&rule) {
                    return None;
                }
                let message = if wire {
                    format!("{} defwire {} — layer {} passes values by type only (put wire types in the translation layer)", self.file.file.rel, hit.name, layer)
                } else {
                    format!("{} {} ({}) has type {} — layer {} passes neither mappings nor tuples / sequences without element types", self.file.file.rel, hit.name, hit.what.kind(), hit.problem, layer)
                };
                let detail = hit.detail();
                Some(self.draft(
                    rule,
                    self.range(ByteSpan { start: hit.start, end: hit.end }),
                    message,
                    Some(detail),
                    Explain::WireFree { placement: self.placement.clone(), wire, problem: hit.problem },
                ))
            })
            .collect()
    }

    /// DOEFF172: definitions that build a mapping outside a handler, and mapping fields (count only — severity warning). An unreadable file is reported by DOEFF128.
    fn dict_smells(&self, fields: bool) -> Vec<Draft> {
        // Python has no way to count places that build a mapping outside a handler (Hy forms only) — for Python only fields are counted.
        let read = match self.file.file.language {
            Language::Hy => typed_values::dict_smell_hits(self.source, fields),
            Language::Python if fields => typed_values::py_dict_smell_hits(self.source),
            Language::Python => Ok(Vec::new()),
        };
        let Ok(hits) = read else { return Vec::new() };
        hits.into_iter()
            .map(|hit| {
                let field = hit.what == typed_values::DictSmellWhat::Field;
                let message = if field {
                    format!("{} field {} has type {} — do not hold a mapping in a field (use a type with named, typed fields)", self.file.file.rel, hit.name, hit.problem)
                } else {
                    format!("{} {} {} — a handler holds a mapping only for a cache", self.file.file.rel, hit.name, hit.problem)
                };
                let detail = hit.detail();
                let mut draft = self.draft(
                    ProjectRule::DictOutsideItsPlace,
                    self.range(ByteSpan { start: hit.start, end: hit.end }),
                    message,
                    Some(detail),
                    Explain::DictSmell { placement: self.placement.clone(), field, problem: hit.problem },
                );
                draft.base = Severity::Warning;
                draft
            })
            .collect()
    }

    /// DOEFF169: a keyword field name in a match class pattern contains `-` (one finding per matching keyword — the key detail is `<class>:<field name>`).
    fn match_field_hyphens(&self) -> Vec<Draft> {
        match_field_names::judge(self.source)
            .into_iter()
            .map(|found| {
                self.draft(
                    ProjectRule::MatchFieldHyphen,
                    self.range(ByteSpan { start: found.start, end: found.end }),
                    format!(
                        "{} match class pattern ({} :{} …) never matches — Hy does not convert keywords to attribute names, so write :{}",
                        self.file.file.rel,
                        found.class,
                        found.field,
                        found.field.replace('-', "_")
                    ),
                    Some(format!("{}:{}", found.class, found.field)),
                    Explain::MatchFieldHyphen { placement: self.placement.clone(), class: found.class, field: found.field },
                )
            })
            .collect()
    }

    /// DOEFF102: do not directly import modules forbidden to this layer. Compared by prefix of the import spelling (the same spelling, or a module / name below it —
    /// `urllib.request` matches `urllib.request.urlopen` and does not match `urllib.parse`). One finding per matched module, positioned at the first import.
    /// DOEFF168: comparison with an environment-name value and branching on a dry-run flag (one finding per matched literal or symbol — the key detail is `value:<spelling>` or `flag:<spelling>`).
    fn environment_branches(&self, decl: &architecture::EnvironmentBranches) -> Vec<Draft> {
        let spec = &self.layers.layers[self.layer.0];
        env_branch::judge(self.source, decl)
            .into_iter()
            .map(|found| {
                let what = match &found.hit {
                    env_branch::BranchHit::Value(value) => format!("branches by comparing with the environment-name value \"{}\"", value),
                    env_branch::BranchHit::Flag(flag) => format!("branches on the dry-run flag {}", flag),
                };
                self.draft(
                    ProjectRule::EnvironmentBranch,
                    self.range(ByteSpan { start: found.start, end: found.end }),
                    format!("{} ({}) {} — business layers do not know the environment (express environment differences by swapping handler sets)", self.file.file.rel, spec.name, what),
                    Some(found.hit.detail()),
                    Explain::EnvironmentBranch { placement: self.placement.clone(), hit: found.hit },
                )
            })
            .collect()
    }

    fn forbidden_modules(&self, facts: &ModuleFacts) -> Vec<Draft> {
        let spec = &self.layers.layers[self.layer.0];
        let mut first: BTreeMap<&str, ByteSpan> = BTreeMap::new();
        for import in &facts.imports {
            let target = import.target.as_str();
            let hit = spec.forbid_modules.iter().find(|module| target == module.as_str() || target.starts_with(&format!("{}.", module)));
            if let Some(module) = hit {
                first.entry(module.as_str()).or_insert(import.span);
            }
        }
        first
            .into_iter()
            .map(|(top, span)| {
                self.draft(
                    ProjectRule::LayerForbiddenModule,
                    self.range(span),
                    format!("{} ({}) imports module {} — this layer does not import it directly (I/O belongs to the handlers of allowed layers)", self.file.file.rel, spec.name, top),
                    Some(top.to_string()),
                    Explain::ForbiddenModule { placement: self.placement.clone(), module: top.to_string() },
                )
            })
            .collect()
    }

    /// Whether this is an import target that DOEFF101 judges a breach — a module of the population, not this file itself, and outside the layers the layer allows.
    /// DOEFF116 does not count the same import twice, so it does not judge imports for which this is true (fixing layer direction comes first — #1799).
    fn breaks_direction(&self, target: &str, index: &SiteIndex<'_>) -> bool {
        let Some(allowed) = &self.layers.layers[self.layer.0].allowed else { return false };
        resolve_target(target, index).is_some_and(|(owner, site)| owner != self.file.module && !allowed.contains(&site.layer))
    }

    /// DOEFF101: a breach if the import target is a module of the population (or a name inside it) outside the allowed layers.
    fn import_direction(&self, facts: &ModuleFacts, index: &SiteIndex<'_>) -> Vec<Draft> {
        let spec = &self.layers.layers[self.layer.0];
        let Some(allowed) = &spec.allowed else { return Vec::new() };
        let mut first: BTreeMap<&str, ByteSpan> = BTreeMap::new();
        for import in &facts.imports {
            first.entry(import.target.as_str()).or_insert(import.span);
        }
        let allowed_text = allowed.iter().map(|id| self.layer_name(*id)).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join(", ");
        first
            .into_iter()
            .filter_map(|(target, span)| {
                let (owner, owner_site) = resolve_target(target, index)?;
                let owner_layer = owner_site.layer;
                if owner == self.file.module || allowed.contains(&owner_layer) {
                    return None;
                }
                Some(self.draft(
                    ProjectRule::LayerImportDirection,
                    self.range(span),
                    format!(
                        "{} ({}) imports {} of {} — the layers that layer {} may import are {}",
                        self.file.file.rel,
                        spec.name,
                        self.layer_name(owner_layer),
                        target,
                        spec.name,
                        allowed_text
                    ),
                    Some(target.to_string()),
                    Explain::ImportDirection {
                        placement: self.placement.clone(),
                        target: target.to_string(),
                        target_layer: owner_layer,
                        target_dir: owner_site.dir.clone(),
                    },
                ))
            })
            .collect()
    }

    /// DOEFF109: service boundary — a breach if this file (a guarded layer of service A) reads a module in a guarded layer of another service B.
    /// B's open layers (such as intent), the shared location and exceptions may be read. Locations without a service (layer-first form) are not judged.
    fn service_boundary(&self, facts: &ModuleFacts, index: &SiteIndex<'_>, services: &settings::ServiceSettings) -> Vec<Draft> {
        let Some(own) = self.placement.service.as_deref() else { return Vec::new() };
        if !services.guarded.contains(&self.layer) || services.shared.contains(own) {
            return Vec::new();
        }
        let mut first: BTreeMap<&str, ByteSpan> = BTreeMap::new();
        for import in &facts.imports {
            first.entry(import.target.as_str()).or_insert(import.span);
        }
        first
            .into_iter()
            .filter_map(|(target, span)| {
                let (_, site) = resolve_target(target, index)?;
                let other = site.service.as_deref()?;
                let crosses = other != own
                    && !services.shared.contains(other)
                    && !services.open.contains(&site.layer)
                    && services.guarded.contains(&site.layer)
                    && !services.exceptions.contains(&(own.to_string(), other.to_string()));
                crosses.then(|| {
                    self.draft(
                        ProjectRule::ServiceBoundary,
                        self.range(span),
                        format!(
                            "{} (service {}, layer {}) imports from service {} layer {}: {} — ask another service through intent",
                            self.file.file.rel,
                            own,
                            self.layer_name(self.layer),
                            other,
                            self.layer_name(site.layer),
                            target
                        ),
                        Some(target.to_string()),
                        Explain::ServiceBoundary {
                            placement: self.placement.clone(),
                            target: target.to_string(),
                            target_service: other.to_string(),
                            target_layer: site.layer,
                            target_dir: site.dir.clone(),
                            open_layers: services.open.iter().copied().collect(),
                            shared: services.shared.iter().cloned().collect(),
                        },
                    )
                })
            })
            .collect()
    }

    /// DOEFF116: service dependencies — when service A of this file reads a module of another service B, B must be in A's :depends-on,
    /// and what is read must be in a layer this file's layer may read in the dependency (the layer's :dependency-layers — the assembly entry gets intent and protocol —,
    /// or, if absent, the intent of :open-layers). Foundation is not a service, so it is not looked at. The shared location is also skipped unless
    /// `:forbid-shared-service-imports True` is declared on `defarchitecture`, in which case any import from shared to a service is a breach.
    /// The pairs of other services read are returned for dependencies that were declared but not used (DOEFF117).
    fn service_dependencies(
        &self,
        facts: &ModuleFacts,
        index: &SiteIndex<'_>,
        architecture: &architecture::Architecture,
        judge: bool,
        direction_judged: bool,
    ) -> (Vec<Draft>, Vec<(String, String)>) {
        let Some(own_dir) = self.placement.service.as_deref() else { return (Vec::new(), Vec::new()) };
        let is_shared = architecture.shared.as_deref() == Some(own_dir);
        if is_shared && !architecture.forbid_shared_service_imports {
            return (Vec::new(), Vec::new());
        }
        let own = if is_shared { None } else { architecture.service_by_dir(own_dir) };
        let own_name = own.map(|s| s.name.clone()).unwrap_or_else(|| own_dir.to_string());
        let mut first: BTreeMap<&str, ByteSpan> = BTreeMap::new();
        for import in &facts.imports {
            first.entry(import.target.as_str()).or_insert(import.span);
        }
        let mut drafts = Vec::new();
        let mut crossings = Vec::new();
        for (target, span) in first {
            let Some((_, site)) = resolve_target(target, index) else { continue };
            let Some(other_dir) = site.service.as_deref() else { continue };
            if other_dir == own_dir || architecture.shared.as_deref() == Some(other_dir) {
                continue;
            }
            let other_name = architecture.service_by_dir(other_dir).map(|s| s.name.clone()).unwrap_or_else(|| other_dir.to_string());
            if !is_shared {
                crossings.push((own_name.clone(), other_name.clone()));
            }
            if !judge || (direction_judged && self.breaks_direction(target, index)) {
                continue;
            }
            if is_shared {
                drafts.push(self.draft(
                    ProjectRule::ServiceDependency,
                    self.range(span),
                    format!(
                        "{} (shared location {}, layer {}) reads {} of service {} — :forbid-shared-service-imports forbids shared from importing services",
                        self.file.file.rel,
                        own_name,
                        self.layer_name(self.placement.layer),
                        target,
                        other_name
                    ),
                    Some(target.to_string()),
                    Explain::ServiceDependency {
                        placement: self.placement.clone(),
                        own: own_name.clone(),
                        target: target.to_string(),
                        target_service: other_name,
                        target_layer: site.layer,
                        target_dir: site.dir.clone(),
                        declared: false,
                        reverse: false,
                        depends_on: Vec::new(),
                        open_layers: Vec::new(),
                        widened: false,
                        from_shared: true,
                    },
                ));
                continue;
            }
            let declared = own.is_some_and(|s| s.depends_on.contains(&other_name));
            // If the dependency already depends on this service, adding it to :depends-on makes a cycle of dependencies between services.
            let reverse = architecture.services.iter().any(|s| s.name == other_name && s.depends_on.contains(&own_name));
            let readable = architecture.dependency_layers_for(self.layer_name(self.placement.layer));
            let open = readable.iter().any(|l| *l == self.layer_name(site.layer));
            if declared && open {
                continue;
            }
            let depends_on = own.map(|s| s.depends_on.clone()).unwrap_or_default();
            drafts.push(self.draft(
                ProjectRule::ServiceDependency,
                self.range(span),
                if declared {
                    format!(
                        "{} (service {}, layer {}) reads from dependency {} layer {}: {} — the only layer-{} reads allowed in a dependency are {}",
                        self.file.file.rel,
                        own_name,
                        self.layer_name(self.placement.layer),
                        other_name,
                        self.layer_name(site.layer),
                        target,
                        self.layer_name(self.placement.layer),
                        readable.join(", ")
                    )
                } else {
                    format!("{} (service {}) reads {} of service {}, which is not in :depends-on", self.file.file.rel, own_name, target, other_name)
                },
                Some(target.to_string()),
                Explain::ServiceDependency {
                    placement: self.placement.clone(),
                    own: own_name.clone(),
                    target: target.to_string(),
                    target_service: other_name,
                    target_layer: site.layer,
                    target_dir: site.dir.clone(),
                    declared,
                    reverse,
                    depends_on,
                    open_layers: readable.to_vec(),
                    widened: readable != architecture.open_layers.as_slice(),
                    from_shared: false,
                },
            ));
        }
        (drafts, crossings)
    }

    /// DOEFF140: a module in a layer of architecture.hy's :placed-dependencies (service and shared — old layer-first dirs and foundation are excluded)
    /// imports a module outside the layer locations under root. The target is decided by looking up a file from the import spelling (that file or its parent module is
    /// under root, is not in the layer index, and is not a package marker) — judged only from the given file's imports and locations; the whole-repo index is not read.
    /// Reading the same module any number of times is one finding (at the first import).
    fn placed_dependencies(&self, facts: &ModuleFacts, index: &SiteIndex<'_>, architecture: &architecture::Architecture) -> Vec<Draft> {
        if self.placement.service.is_none() || !architecture.placed_dependencies.iter().any(|l| l == self.layer_name(self.placement.layer)) {
            return Vec::new();
        }
        let mut repo = self.file.file.path.clone();
        for _ in self.file.file.rel.split('/') {
            repo.pop();
        }
        let root_module = layers::normalize_dir(&architecture.root).replace('/', ".");
        let mut first: BTreeMap<String, (ByteSpan, String)> = BTreeMap::new();
        for import in &facts.imports {
            if resolve_target(&import.target, index).is_some() {
                continue;
            }
            let Some((owner, owner_rel)) = unplaced_owner(&import.target, &root_module, &repo) else { continue };
            if owner != self.file.module {
                first.entry(owner).or_insert((import.span, owner_rel));
            }
        }
        first
            .into_iter()
            .map(|(owner, (span, owner_rel))| {
                self.draft(
                    ProjectRule::PlacedDependency,
                    self.range(span),
                    format!(
                        "{} (layer {}) imports module {} ({}) outside the layer locations — depend only on modules moved into the layer locations",
                        self.file.file.rel,
                        self.layer_name(self.placement.layer),
                        owner,
                        owner_rel
                    ),
                    Some(owner.clone()),
                    Explain::PlacedDependency { placement: self.placement.clone(), owner, owner_rel },
                )
            })
            .collect()
    }

    /// DOEFF113: a tag's :context and the dir's service disagree (info). `-` and `_` in names are treated as the same. The shared location is not looked at.
    /// `named` = the names of services that declared a dir (when architecture.hy's :dir differs from the name, compare with the name, not the dir).
    fn context_matches_service(
        &self,
        facts: &ModuleFacts,
        contexts: &[String],
        services: &settings::ServiceSettings,
        named: Option<&str>,
    ) -> Option<Draft> {
        let dir = self.placement.service.as_deref()?;
        if services.shared.contains(dir) {
            return None;
        }
        let own = named.unwrap_or(dir);
        let norm = |text: &str| text.replace('-', "_");
        let mut foreign: Vec<String> = contexts.iter().filter(|c| norm(c) != norm(own)).cloned().collect();
        foreign.dedup();
        let first = foreign.first()?;
        let span = facts.tag_sets().into_iter().find(|t| t.context.as_deref() == Some(first.as_str())).map(|t| t.span);
        let range = span.map(|s| self.range(s)).unwrap_or_else(|| first_line_range(self.source));
        let mut draft = self.draft(
            ProjectRule::ContextMatchesService,
            range,
            format!("{} tag :context {} disagrees with the location's service {}", self.file.file.rel, foreign.join(", "), own),
            Some(foreign.join("+")),
            Explain::ContextMismatch { placement: self.placement.clone(), service: own.to_string(), contexts: foreign.clone() },
        );
        draft.base = Severity::Info;
        Some(draft)
    }

    /// DOEFF106: direct evidence of raw side effects inside a definition (strong evidence is an error, weak evidence a warning). When the same evidence overlaps between a nested definition and
    /// an outer one, it is counted only once, for the innermost definition.
    /// To turn environment-variable reads in `.py` files into DOEFF106 findings (env_reads in python_env.rs — the same statement shapes as Hy's raw_direct).
    fn python_env_direct(&self, raw: &raw_settings::RawSettingsSpec) -> Vec<Draft> {
        let allowed = match &raw.world_modules {
            Some(_) => "only modules of definitions in architecture.hy's :world-handlers (the allow-list of definitions that may touch the outside world) may touch raw side effects".to_string(),
            None => format!("the layers that may touch raw side effects are {}", raw.allowed.iter().map(|id| self.layer_name(*id)).collect::<Vec<_>>().join(", ")),
        };
        python_env::env_reads(self.source)
            .into_iter()
            .map(|read| {
                let mut draft = self.draft(
                    ProjectRule::RawSideEffectDirect,
                    self.lines.range(read.start, read.end),
                    format!(
                        "definition {} ({}) directly touches raw side effect {} ({}) — {}",
                        read.definition,
                        self.layer_name(self.layer),
                        read.name,
                        RawCategory::Env.as_str(),
                        allowed
                    ),
                    Some(format!("{}::{}", read.definition, read.name)),
                    Explain::RawDirect {
                        placement: self.placement.clone(),
                        definition: read.definition.clone(),
                        kind: "def",
                        evidence: read.name.clone(),
                        category: RawCategory::Env.as_str(),
                        weak: false,
                    },
                );
                draft.base = Severity::Error;
                draft
            })
            .collect()
    }

    fn raw_direct(&self, hy_file: &HyFileIndex, raw: &raw_settings::RawSettingsSpec, module: &str) -> Vec<Draft> {
        let definitions = &hy_file.definitions;
        let allowed = match &raw.world_modules {
            Some(_) => "only modules of definitions in architecture.hy's :world-handlers (the allow-list of definitions that may touch the outside world) may touch raw side effects".to_string(),
            None => format!("the layers that may touch raw side effects are {}", raw.allowed.iter().map(|id| self.layer_name(*id)).collect::<Vec<_>>().join(", ")),
        };
        innermost_raw_evidence(definitions)
            .into_iter()
            .filter(|found| !boundary_allows(raw, module, definitions[found.definition].raw.direct[found.evidence].category))
            .map(|found| {
                let definition = &definitions[found.definition];
                let evidence = &definition.raw.direct[found.evidence];
                let mut draft = self.draft(
                    ProjectRule::RawSideEffectDirect,
                    evidence.range,
                    format!(
                        "definition {} ({}) directly touches raw side effect {} ({}) — {}",
                        definition.name,
                        self.layer_name(self.layer),
                        evidence.name,
                        evidence.category.as_str(),
                        allowed
                    ),
                    Some(format!("{}::{}", definition_label(definition), evidence.name)),
                    Explain::RawDirect {
                        placement: self.placement.clone(),
                        definition: definition_label(definition),
                        kind: definition.kind.as_str(),
                        evidence: evidence.name.clone(),
                        category: evidence.category.as_str(),
                        weak: evidence.strength == RawStrength::Weak,
                    },
                );
                draft.base = match evidence.strength {
                    RawStrength::Strong => Severity::Error,
                    RawStrength::Weak => Severity::Warning,
                };
                draft
            })
            .collect()
    }

    /// DOEFF131: places that name a doeff real-I/O handler listed in :wraps outside the allow-list definitions (and definitions nested inside them).
    /// Counts both references passed as values (the list of with-handlers) and calls, and merges the same handler in the same definition into one finding.
    fn world_handler_named(&self, hy_file: &HyFileIndex, architecture: &architecture::Architecture) -> Vec<Draft> {
        let definitions = &hy_file.definitions;
        world_handler_spots(hy_file, architecture)
            .into_iter()
            .map(|spot| {
                let WorldSpot { owner, spelling, allowed, range } = spot;
                let definition = owner.map(|i| definition_label(&definitions[i])).unwrap_or_else(|| "module top level".to_string());
                let shown = owner.map(|i| definitions[i].name.clone()).unwrap_or_else(|| "module top level".to_string());
                self.draft(
                    ProjectRule::WorldHandlerNamedOutsideList,
                    range,
                    format!(
                        "{} names doeff real-I/O handler {} — only the definitions in architecture.hy's :world-handlers ({}) may name it",
                        shown,
                        spelling,
                        allowed
                    ),
                    Some(format!("{}::world::{}", definition, spelling)),
                    Explain::WorldHandlerNamed { placement: self.placement.clone(), definition: shown.clone(), wrapped: spelling.clone(), listed_by: allowed.clone() },
                )
            })
            .collect()
    }

    /// DOEFF107: raw side effects through the definitions called (info, with the path). Only a whole run has the evidence through calls.
    /// When both an outer definition and a nested definition have the same path and the same evidence, it is counted only for the inner one, and within one definition the same path and evidence name
    /// (such as two `.stat` in the same function) are merged into one finding.
    fn raw_via(&self, hy_file: &HyFileIndex) -> Vec<Draft> {
        let definitions = &hy_file.definitions;
        let mut groups: BTreeMap<ViaSpot, Vec<EvidenceRef>> = BTreeMap::new();
        for (definition_index, definition) in definitions.iter().enumerate() {
            for (via_index, via) in definition.raw.via.iter().enumerate() {
                let spot = ViaSpot {
                    through: via.through.iter().map(|s| s.name.clone()).collect(),
                    evidence: EvidenceSpot {
                        path: via.evidence.path.clone(),
                        start: via.evidence.range.start,
                        end: via.evidence.range.end,
                        name: via.evidence.name.clone(),
                    },
                };
                groups.entry(spot).or_default().push(EvidenceRef { definition: definition_index, evidence: via_index });
            }
        }
        let contains = |outer: &Definition, inner: &Definition| {
            outer.full_range.start <= inner.full_range.start
                && inner.full_range.end <= outer.full_range.end
                && outer.full_range != inner.full_range
        };
        let mut chosen: BTreeMap<ViaReport, EvidenceRef> = BTreeMap::new();
        for (spot, members) in groups {
            for member in &members {
                let has_inner = members
                    .iter()
                    .any(|other| other.definition != member.definition && contains(&definitions[member.definition], &definitions[other.definition]));
                if !has_inner {
                    let report = ViaReport { definition: member.definition, through: spot.through.clone(), name: spot.evidence.name.clone() };
                    chosen.entry(report).or_insert(*member);
                }
            }
        }
        chosen
            .into_values()
            .map(|found| {
                let definition = &definitions[found.definition];
                let via = &definition.raw.via[found.evidence];
                let path: Vec<&str> = via.through.iter().map(|s| s.name.as_str()).collect();
                let mut draft = self.draft(
                    ProjectRule::RawSideEffectVia,
                    definition.range,
                    format!(
                        "definition {} reaches, through {}, raw side effect {} ({}) ({})",
                        definition.name,
                        path.join(" → "),
                        via.evidence.name,
                        via.evidence.category.as_str(),
                        via.evidence.path
                    ),
                    Some(format!("{}::via::{}::{}", definition_label(definition), path.join(">"), via.evidence.name)),
                    Explain::RawVia {
                        placement: self.placement.clone(),
                        definition: definition_label(definition),
                        through: path.iter().map(|p| p.to_string()).collect(),
                        evidence: via.evidence.name.clone(),
                        category: via.evidence.category.as_str(),
                    },
                );
                draft.base = Severity::Info;
                draft
            })
            .collect()
    }
}

/// Position of evidence (file, range, name) — to distinguish evidence that overlaps between a nested definition and an outer one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct EvidenceSpot {
    path: String,
    start: Position,
    end: Position,
    name: String,
}

/// Position of evidence through calls (the list of definition names on the path, and the evidence reached).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ViaSpot {
    through: Vec<String>,
    evidence: EvidenceSpot,
}

/// The unit of one through-call notice (definition, path, evidence name — evidence of the same name in the same function is one finding).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ViaReport {
    definition: usize,
    through: Vec<String>,
    name: String,
}

/// Where evidence is in the file's index (the definition's index, and the index in that definition's evidence list).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EvidenceRef {
    definition: usize,
    evidence: usize,
}

/// The definition spelling used in keys (a nested one is `outer.inner`, mangled).
pub(super) fn definition_label(definition: &Definition) -> String {
    match &definition.container {
        Some(container) => format!("{}.{}", hy_mangle(container), hy_mangle(&definition.name)),
        None => hy_mangle(&definition.name),
    }
}

/// Resolves an import target to a module of the population (the module itself, or `module.name`). None if outside the population.
fn resolve_target<'i>(target: &'i str, index: &SiteIndex<'_>) -> Option<(&'i str, ModuleSite)> {
    if let Some(site) = index.get(target) {
        return Some((target, site));
    }
    let (owner, _) = target.rsplit_once('.')?;
    index.get(owner).map(|site| (owner, site))
}

/// The spelling and file path of the module under root that an import spelling points to (that module or its parent) — None if absent, outside root, or a package marker.
/// `-` in a Hy spelling is read as `_` in a file name.
fn unplaced_owner(target: &str, root_module: &str, repo: &Path) -> Option<(String, String)> {
    let target = target.replace('-', "_");
    let parent = target.rsplit_once('.').map(|(owner, _)| owner.to_string());
    for candidate in std::iter::once(target.clone()).chain(parent) {
        if !candidate.starts_with(&format!("{}.", root_module)) {
            continue;
        }
        let base = candidate.replace('.', "/");
        if ["__init__.py", "__init__.hy"].iter().any(|init| repo.join(&base).join(init).is_file()) {
            return None;
        }
        if let Some(rel) = ["hy", "py"].iter().map(|ext| format!("{}.{}", base, ext)).find(|rel| repo.join(rel).is_file()) {
            return Some((candidate, rel));
        }
    }
    None
}

/// Among direct evidence of raw side effects, nested overlapping ones are attributed once to the innermost definition (the population of DOEFF106).
/// Within the modules of boundary parts (:boundary-parts of architecture.hy), whether the evidence is of a raw side effect whose target falls within the declaration
/// (DOEFF106 does not count it as a hit). Evidence outside the kinds, and evidence in modules with no declaration, still match as before.
fn boundary_allows(raw: &raw_settings::RawSettingsSpec, module: &str, category: hy_index::RawCategory) -> bool {
    raw.boundary
        .get(&architecture::mangle_dotted(module))
        .is_some_and(|touches| touches.contains(&world_catalog::touch_of_raw(category)))
}

fn innermost_raw_evidence(definitions: &[Definition]) -> Vec<EvidenceRef> {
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
struct WorldSpot {
    owner: Option<usize>,
    spelling: String,
    allowed: String,
    range: Range,
}

/// Places that name a catalog real-I/O handler outside the roster definitions (and the nested definitions inside them) (references and calls — import lines are not counted).
/// The same handler in the same definition is one finding.
fn world_handler_spots(hy_file: &HyFileIndex, architecture: &architecture::Architecture) -> Vec<WorldSpot> {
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
