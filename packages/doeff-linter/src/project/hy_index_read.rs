//! Reads the hy-index of the repo's Hy files, through the per-file cache.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use doeff_indexer::hy_index;
use doeff_indexer::hy_index::{Definition, HyFileIndex, RawSettings};

use super::{facts_cache, hy_files};
use super::facts::Language;
use super::layer_files::{LayerFile, SourceFile, in_scope};
use super::paths::relative_path;
use super::rule::ProjectRule;
use super::settings::ProjectSettings;

/// The Hy index of a whole run (path from the repo root -> file index). When evidence through calls (DOEFF107) is needed, the whole root is indexed;
/// otherwise only the files to be judged are indexed. If a read range (scope) exists, only the files in it are read, without going through the cache — following calls
/// crosses files so it is not done (only a run of rules decided by one file has a range). The cache is not used because rewriting the cache would treat files not in the passed
/// set of files as vanished and delete the index placed by a whole run.
#[allow(clippy::too_many_arguments)]
pub(super) fn whole_hy_index(
    root: &Path,
    settings: &ProjectSettings,
    enabled: &BTreeSet<ProjectRule>,
    raw: &RawSettings,
    layer_files: &[LayerFile],
    world_place_files: &[(String, SourceFile)],
    env_files: &[SourceFile],
    wants_raw: bool,
    scope: Option<&[PathBuf]>,
) -> HashMap<String, HyFileIndex> {
    let wants_env = enabled.contains(&ProjectRule::EnvironmentName) && settings.environment.is_some();
    // DOEFF119 looks at the raw side effects (also through calls) of classes in business files, so it builds the whole index.
    let wants_classes = (enabled.contains(&ProjectRule::ClassWithBehaviour) || enabled.contains(&ProjectRule::SemanticClassRole)) && settings.definitions.is_some();
    // DOEFF133 uses the whole index including test files, and follows definitions from tests.
    // A repo that has an allowlist applies DOEFF106, 131 also to files outside the layer locations (#1147), so it builds the whole index.
    // DOEFF136 checks whether a deftest of a simulated environment reaches a definition in a service's entry layer.
    let wants_tests = ((enabled.contains(&ProjectRule::BusinessEffectFake)
        || enabled.contains(&ProjectRule::StaleCounterexampleRow)
        || enabled.contains(&ProjectRule::TestOnlyFake)
        || enabled.contains(&ProjectRule::IntentAnswererNotTranslation)
        || enabled.contains(&ProjectRule::ServiceWithoutCounterexample)
        || enabled.contains(&ProjectRule::ClauseWithoutCounterexample)
        || enabled.contains(&ProjectRule::IntentEffectUncovered)
        || enabled.contains(&ProjectRule::IntentFakedInVerification)
        || enabled.contains(&ProjectRule::AssemblyShapeBroken)
        || enabled.contains(&ProjectRule::AssemblyAnswerMisplaced))
        && settings.architecture.as_ref().is_some_and(|a| a.business_fakes.is_some()))
        || ((enabled.contains(&ProjectRule::TestKindMismatch) || enabled.contains(&ProjectRule::WorldHandlerWithoutContractTest))
            && settings.architecture.as_ref().is_some_and(|a| a.edge_mark.is_some()))
        || (enabled.contains(&ProjectRule::ServiceUntestedOnSim) && settings.architecture.as_ref().is_some_and(|a| a.verification_environment.is_some()))
        || (enabled.contains(&ProjectRule::ServiceInvariantsMissing) && settings.architecture.is_some())
        || (enabled.contains(&ProjectRule::ServiceSystemMissing) && settings.architecture.is_some())
        || (enabled.contains(&ProjectRule::SystemAccessUnwritten) && settings.architecture.as_ref().is_some_and(|a| a.outside_writers.is_some()))
        || (settings.raw.as_ref().is_some_and(|r| r.world_modules.is_some())
            && (enabled.contains(&ProjectRule::RawSideEffectDirect) || enabled.contains(&ProjectRule::WorldHandlerNamedOutsideList)));
    if !(wants_raw && settings.raw.is_some()) && !wants_env && !wants_classes && !wants_tests {
        return HashMap::new();
    }
    // The same construction as hy_index::index_root / index_paths (read each file in the collected order and annotate raw side effects) — except that the per-file read is
    // drawn from the cache (cached_hy_files). The walk through calls is built every time because its answer changes with the contents of other files and the catalog.
    let (paths, via) = if (enabled.contains(&ProjectRule::RawSideEffectVia) && settings.raw.is_some()) || wants_classes || wants_tests {
        (crate::timing::timed("hy-index.collect", || hy_files::walked(root, &[], scope).into_iter().map(|(_, path)| path).collect()), true)
    } else {
        let paths: BTreeSet<PathBuf> = layer_files
            .iter()
            .map(|f| &f.file)
            .chain(world_place_files.iter().map(|(_, f)| f))
            .chain(env_files.iter())
            .filter(|f| f.language == Language::Hy)
            .map(|f| f.path.clone())
            .collect();
        (paths.into_iter().collect::<Vec<_>>(), false)
    };
    let mut files = match scope {
        Some(_) => crate::timing::timed("hy-index.read-scoped", || {
            paths.iter().filter(|path| in_scope(path, scope)).map(|path| hy_index::index_file(root, path)).collect()
        }),
        None => crate::timing::timed("hy-index.read", || cached_hy_files(root, &paths, &raw.catalog)),
    };
    // The walk through calls does not enter definitions declared to bear real I/O (:world-handlers) — the raw side effects beyond them are that definition's responsibility, and
    // there is no point counting that callers reach them (all 39 cases of DOEFF107 were this shape).
    let stops: BTreeSet<String> = settings.architecture.as_ref().map(|a| a.world_definition_targets().into_keys().collect()).unwrap_or_default();
    if scope.is_some() {
        crate::timing::timed("hy-index.annotate", || hy_index::annotate_raw(&mut files, &raw.catalog, hy_index::ViaTrace::Skip));
    } else if via {
        crate::timing::timed("hy-index.annotate", || hy_index::annotate_via(&mut files, &stops));
    }
    if crate::timing::enabled() {
        hy_index_census(&files);
    }
    files.into_iter().filter_map(|file| relative_path(root, Path::new(&file.path)).map(|rel| (rel, file))).collect()
}

/// The timing instrument's count of what the whole-repo Hy index holds (rows and heap bytes per part), to see which part of the index fills the memory.
fn hy_index_census(files: &[HyFileIndex]) {
    use doeff_indexer::hy_index::{Call, Import, RawEvidence, RawStep, Reference};
    let text = |s: &String| s.capacity();
    let maybe = |s: &Option<String>| s.as_ref().map_or(0, String::capacity);
    let evidence = |e: &RawEvidence| std::mem::size_of::<RawEvidence>() + e.name.capacity() + e.path.capacity();
    let step = |s: &RawStep| std::mem::size_of::<RawStep>() + s.path.capacity() + s.name.capacity();
    let (mut definitions, mut references, mut calls, mut imports, mut via) = (0, 0, 0, 0, 0);
    let (mut definition_bytes, mut reference_bytes, mut target_bytes, mut call_bytes, mut raw_bytes) = (0, 0, 0, 0, 0);
    for file in files {
        definitions += file.definitions.len();
        references += file.references.len();
        calls += file.calls.len();
        imports += file.imports.len();
        for d in &file.definitions {
            definition_bytes += std::mem::size_of::<Definition>()
                + text(&d.name)
                + text(&d.mangled)
                + text(&d.qualified_name)
                + maybe(&d.container)
                + maybe(&d.docstring)
                + d.params.iter().chain(&d.bases).chain(&d.decorators).map(text).sum::<usize>()
                + d.contracts.iter().map(|c| c.text.capacity()).sum::<usize>();
            via += d.raw.via.len();
            raw_bytes += d.raw.direct.iter().map(evidence).sum::<usize>()
                + d.raw.via.iter().map(|v| evidence(&v.evidence) + v.through.iter().map(step).sum::<usize>()).sum::<usize>();
        }
        for r in &file.references {
            reference_bytes += std::mem::size_of::<Reference>() + text(&r.name) + text(&r.mangled) + maybe(&r.qualifier);
            target_bytes += maybe(&r.target);
        }
        for c in &file.calls {
            call_bytes += std::mem::size_of::<Call>()
                + text(&c.callee)
                + text(&c.mangled)
                + maybe(&c.qualifier)
                + c.keywords.iter().map(text).sum::<usize>()
                + c.arguments.capacity() * 32;
            target_bytes += maybe(&c.target);
        }
        call_bytes += file.imports.len() * std::mem::size_of::<Import>();
    }
    let mib = |bytes: usize| bytes >> 20;
    crate::timing::count("hy-index.census", "files", files.len());
    crate::timing::count("hy-index.census", "definitions", definitions);
    crate::timing::count("hy-index.census", "references", references);
    crate::timing::count("hy-index.census", "calls", calls);
    crate::timing::count("hy-index.census", "imports", imports);
    crate::timing::count("hy-index.census", "raw_via", via);
    crate::timing::count("hy-index.census", "definition_mib", mib(definition_bytes));
    crate::timing::count("hy-index.census", "reference_mib", mib(reference_bytes));
    crate::timing::count("hy-index.census", "target_mib", mib(target_bytes));
    crate::timing::count("hy-index.census", "call_mib", mib(call_bytes));
    crate::timing::count("hy-index.census", "raw_mib", mib(raw_bytes));
}

/// To read the Hy file index (before annotating raw side effects) through a per-file cache (facts_cache kind "hy-index", binary form)
/// (a single-file run also builds the index of the whole repo, so only changed files are re-read). The answer is the same as
/// hy_index::index_file without a cache — the cache shape also holds fields that the contract's JSON shape cannot carry (hy_index::CachedHyFile). A broken cache whose number of fields does not match
/// causes that file to be re-read. The key is the same as facts_cache (the file's size and modification time, the content hash, and the linter binary's mark and version),
/// with the file's path from the root as the key's name (an absolute path for a file not under the root). The index holds the file's absolute path, so the stored value has an empty path,
/// and after reading, the current root's file path is attached — so that worktrees share the index of a file with the same contents.
/// Each file's cache shape is turned into the index as soon as it is read (`per_file_compact_finished`): the separately carried fields of every reference and call of
/// the repo (about 5 million references in agora-controllers) used to stay alive next to the whole index until the last file was read.
fn cached_hy_files(root: &Path, paths: &[PathBuf], catalog: &hy_index::RawCatalog) -> Vec<HyFileIndex> {
    let compiled = hy_index::CompiledRawCatalog::new(catalog);
    let catalog_key = facts_cache::hash_key(catalog);
    let keyed: Vec<(String, PathBuf)> =
        paths.iter().map(|path| (relative_path(root, path).unwrap_or_else(|| path.to_string_lossy().into_owned()), path.clone())).collect();
    facts_cache::per_file_compact_keyed_finished(
        root,
        "hy-index",
        &catalog_key,
        &keyed,
        |_key, path| {
            let mut file = hy_index::index_file(root, path);
            compiled.annotate_direct(&mut file);
            // After per-file direct raw evidence is populated, every remaining doeff-linter consumer
            // reads only non-import references/calls with `target.is_some()` and never reads docstrings,
            // contracts, answer_type, checks, qualifiers, or call arguments/keywords.
            // Pruning them cuts cached `hy-index.bin` size and warm CPU by ~5x.
            file.calls.retain(|c| c.target.is_some());
            let call_heads: HashSet<(u32, u32, u32, u32, &str)> = file
                .calls
                .iter()
                .filter_map(|c| c.target.as_deref().map(|t| (c.range.start.line, c.range.start.character, c.range.end.line, c.range.end.character, t)))
                .collect();
            let imports = &file.imports;
            file.references.retain(|r| {
                let Some(target) = r.target.as_deref() else { return false };
                let in_import = imports.iter().any(|imp| imp.range.start <= r.range.start && r.range.end <= imp.range.end);
                if in_import {
                    return false;
                }
                !call_heads.contains(&(r.range.start.line, r.range.start.character, r.range.end.line, r.range.end.character, target))
            });
            for call in &mut file.calls {
                call.qualifier = None;
                call.keywords.clear();
                call.arguments.clear();
            }
            for reference in &mut file.references {
                reference.qualifier = None;
            }
            for def in &mut file.definitions {
                def.docstring = None;
                def.contracts.clear();
                def.answer_type = None;
                def.checks = None;
                for ev in &mut def.raw.direct {
                    ev.path.clear();
                }
            }
            let mut cached = hy_index::CachedHyFile::of(file);
            cached.set_path("");
            Some(cached)
        },
        |mut cached, _key, path| {
            let path_str = path.to_string_lossy();
            cached.set_path(&path_str);
            let mut file = cached.into_file().unwrap_or_else(|broken| {
                let mut f = hy_index::index_file(root, Path::new(&broken.path));
                compiled.annotate_direct(&mut f);
                f
            });
            for def in &mut file.definitions {
                for ev in &mut def.raw.direct {
                    ev.path = path_str.to_string();
                }
            }
            file
        },
    )
}
