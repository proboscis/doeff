//! DOEFF126 on one file: the defks it calls bare.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use doeff_indexer::hy_index::HyFileIndex;

use crate::models::Severity;
use crate::path_dep_flag::PathDependencyDirs;
use crate::position::LineIndex;
use super::affected_tests;
use super::bare_calls;
use super::batch_memo;
use super::definition_judge::is_bare_call_file;
use super::defk_finder;
use super::draft::Draft;
use super::explain::Explain;
use super::facts::{Language, read_facts};
use super::param_calls;
use super::repo_defks;
use super::rule::ProjectRule;
use super::settings::{self, ProjectSettings};
use super::smells;
use super::source_files::SourceFile;

/// DOEFF126: judge where a business Hy file (test locations too) calls a defk definition bare (error — because it is a silent mistake).
pub(super) fn judge_bare_calls(
    root: &Path,
    file: &SourceFile,
    source: &str,
    definitions: &settings::DefinitionSettings,
    enabled: &BTreeSet<ProjectRule>,
    finder: &defk_finder::DefkFinder<'_>,
    program_params: &dyn param_calls::ProgramParamsLookup,
    program_fields: &bare_calls::ProgramFields,
) -> Vec<Draft> {
    let in_population = is_bare_call_file(&file.rel, definitions);
    if !enabled.contains(&ProjectRule::DefkCalledBare) || !in_population {
        return Vec::new();
    }
    let lines = LineIndex::new(source);
    let module = affected_tests::module_name(root, &file.rel);
    let facts = crate::timing::timed("bare.read-facts", || read_facts(Language::Hy, source, &module, &definitions.tags));
    let scope = smells::Scope { module: &module, bindings: &facts.bindings };
    let called = crate::timing::timed("bare.called-defks", || finder.called_by(source, scope, &file.rel));
    // Bare calls placed in a record field whose declared type names Program or EffectBase are not counted.
    let mut drafts: Vec<Draft> = crate::timing::timed("bare.calls-with", || bare_calls::bare_calls_of(source, scope, &called, program_fields))
        .into_iter()
        .map(|call| Draft {
            rule: ProjectRule::DefkCalledBare,
            layer: None,
            rel: file.rel.clone(),
            path: file.path.clone(),
            range: lines.range(call.span.start, call.span.end),
            message: format!("{}: {} calls defk {} bare — a Program is returned, not the answer", file.rel, call.definition, call.callee),
            detail: Some(call.detail()),
            base: Severity::Error,
            explain: Explain::BareDefkCall { call },
        })
        .collect();
    // Forms that call bare a function received as an argument — only when the caller passes a defk or fnk as that argument.
    drafts.extend(crate::timing::timed("bare.param-calls", || param_calls::param_calls_in(source, scope, &called.names(scope), program_params)).into_iter().map(|call| Draft {
        rule: ProjectRule::DefkCalledBare,
        layer: None,
        rel: file.rel.clone(),
        path: file.path.clone(),
        range: lines.range(call.span.start, call.span.end),
        message: format!(
            "{}: {} calls argument {} bare — the caller ({}) passes {}, so a Program is returned, not the answer",
            file.rel, call.definition, call.param, call.caller, call.passed
        ),
        detail: Some(call.detail()),
        base: Severity::Error,
        explain: Explain::ParamCalledBare { call },
    }));
    drafts
}

/// The finder of the defks that call heads reach for DOEFF126 — the same `origins::Origins` (and `architecture.import_roots`, the commit hook's `--import-root`) the effect rules use, with the path dependencies in `named` taken from their named dirs.
pub(super) fn defk_finder<'a>(root: &'a Path, repo: repo_defks::RepoDefks<'a>, settings: &ProjectSettings, hy: &'a HashMap<String, HyFileIndex>, named: &PathDependencyDirs, reads: batch_memo::Reads<'a>) -> defk_finder::DefkFinder<'a> {
    let roots = settings.architecture.as_ref().map(|architecture| architecture.import_roots.clone()).unwrap_or_default();
    let starting = reads.once(
        || batch_memo::MemoKey::StartingDirs { root: root.to_path_buf(), named: named.clone(), added: roots.clone() },
        || crate::origins::StartingDirs::of(root, named, &roots),
    );
    defk_finder::DefkFinder::new(repo, crate::origins::Origins::starting_from(starting, hy, reads), reads)
}
