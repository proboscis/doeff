//! The read of the Hy index through its per-file cache.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use doeff_indexer::hy_index::{self, HyFileIndex};

use super::facts_cache;
use super::paths::relative_path;

/// To read the Hy file index (before annotating raw side effects) through a per-file cache (facts_cache kind "hy-index", binary form)
/// (a single-file run also builds the index of the whole repo, so only changed files are re-read). The answer is the same as
/// hy_index::index_file without a cache — the cache shape also holds fields that the contract's JSON shape cannot carry (hy_index::CachedHyFile). A broken cache whose number of fields does not match
/// causes that file to be re-read. The key is the same as facts_cache (the file's size and modification time, the content hash, and the linter binary's mark and version),
/// with the file's path from the root as the key's name (an absolute path for a file not under the root). The index holds the file's absolute path, so the stored value has an empty path,
/// and after reading, the current root's file path is attached — so that worktrees share the index of a file with the same contents.
/// Each file's cache shape is turned into the index as soon as it is read (`per_file_compact_finished`): the separately carried fields of every reference and call of
/// the repo (about 5 million references in agora-controllers) used to stay alive next to the whole index until the last file was read.
pub(super) fn cached_hy_files(root: &Path, paths: &[PathBuf], catalog: &hy_index::RawCatalog) -> Vec<HyFileIndex> {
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
