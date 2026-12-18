//! Which crates the inventory lists.
//!
//! A crate a changed path is in (the deepest dir with a `Cargo.toml` that has a `[package]`) is `changed`. A crate its `[dependencies]` reach by `path = …` is a `dependency`,
//! and so is one that `workspace = true` reaches through the nearest ancestor's `[workspace.dependencies]`. Direct ones only: dev dependencies, build dependencies,
//! crates outside the tree, or dependencies of dependencies are not listed.
//!
//! Only the `Cargo.toml` files the choice needs are read: those above a changed path and those a changed crate's dependencies point at.

use std::collections::{BTreeMap, BTreeSet};

use super::wire::Role;

/// The file name of a manifest.
const MANIFEST_NAME: &str = "Cargo.toml";

/// One dependency a crate can reach inside the tree: a `workspace = true` one (its key) or a `path = …` one (the path it writes).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Dependency {
    Workspace(String),
    Path(String),
}

/// One `Cargo.toml` that reads as TOML: its `[package]` name (a workspace-only manifest has none), its `[dependencies]`, its `[workspace.dependencies]`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Manifest {
    name: Option<String>,
    dependencies: Vec<Dependency>,
    shared: BTreeMap<String, Option<String>>,
}

/// The `path` an entry of a dependencies table writes (None if the entry is a version or has no path).
fn path_of(spec: &toml::Value) -> Option<String> {
    spec.as_table().and_then(|table| table.get("path")).and_then(toml::Value::as_str).map(str::to_string)
}

/// The dependencies a `[dependencies]` table lists that can reach a crate in the tree. A `workspace = true` entry wins over a `path`, and an external one is left out.
fn dependencies_of(table: Option<&toml::Value>) -> Vec<Dependency> {
    let Some(entries) = table.and_then(toml::Value::as_table) else { return Vec::new() };
    let inherits = |spec: &toml::Value| spec.as_table().and_then(|table| table.get("workspace")).and_then(toml::Value::as_bool) == Some(true);
    entries
        .iter()
        .filter_map(|(key, spec)| if inherits(spec) { Some(Dependency::Workspace(key.clone())) } else { path_of(spec).map(Dependency::Path) })
        .collect()
}

/// The entries of a `[workspace.dependencies]` table by key, each with the `path` it writes (none if there is no such table).
fn shared_of(table: Option<&toml::Value>) -> BTreeMap<String, Option<String>> {
    let Some(entries) = table.and_then(toml::Value::as_table) else { return BTreeMap::new() };
    entries.iter().map(|(key, spec)| (key.clone(), path_of(spec))).collect()
}

impl Manifest {
    /// The manifest the text reads as (None if it is not TOML).
    fn parse(text: &str) -> Option<Manifest> {
        let document = text.parse::<toml::Table>().ok()?;
        Some(Manifest {
            name: document.get("package").and_then(|package| package.get("name")).and_then(toml::Value::as_str).map(str::to_string),
            dependencies: dependencies_of(document.get("dependencies")),
            shared: shared_of(document.get("workspace").and_then(|workspace| workspace.get("dependencies"))),
        })
    }
}

/// The dirs of a tree that hold a `Cargo.toml`, taken from the list of its files (no file is read).
#[derive(Debug)]
pub(super) struct ManifestDirs(BTreeSet<String>);

impl ManifestDirs {
    /// The dirs of the `Cargo.toml` files among `files` (the root is `""`).
    pub(super) fn of(files: &[String]) -> ManifestDirs {
        let named = files.iter().filter_map(|rel| rel.strip_suffix(MANIFEST_NAME)).filter(|head| head.is_empty() || head.ends_with('/'));
        ManifestDirs(named.map(|head| head.trim_end_matches('/').to_string()).collect())
    }

    /// Whether the tree has no `Cargo.toml` at all.
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The manifests read so far, by the dir they are in (the root is `""`).
#[derive(Debug, Default)]
struct Manifests(BTreeMap<String, Manifest>);

/// One crate the inventory lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Choice {
    pub(super) dir: String,
    pub(super) name: String,
    pub(super) role: Role,
}

/// The dir above `dir` (`""` for a dir of the root and for the root).
fn parent(dir: &str) -> &str {
    dir.rsplit_once('/').map_or("", |(above, _)| above)
}

/// The dirs above `path`, nearest first, ending with the root `""`.
fn ancestors(path: &str) -> Vec<&str> {
    let mut found = vec![parent(path)];
    while let Some(last) = found.last().filter(|dir| !dir.is_empty()) {
        found.push(parent(last));
    }
    found
}

/// The dir `path` reaches from `base`, counted from the root of the repo (the root is `""`). None if `path` is absolute or leaves the repo.
fn joined_dir(base: &str, path: &str) -> Option<String> {
    let parts = base.split('/').chain(path.split('/')).try_fold(Vec::new(), stepped)?;
    (!path.starts_with('/')).then(|| parts.join("/"))
}

/// The dir parts after one more part of a path: `..` takes the last one off. None if there is none to take.
fn stepped<'a>(mut parts: Vec<&'a str>, part: &'a str) -> Option<Vec<&'a str>> {
    match part {
        "" | "." => {}
        ".." => {
            parts.pop()?;
        }
        named => parts.push(named),
    }
    Some(parts)
}

impl Manifests {
    /// Reads the manifests of `dirs` that the tree has and that are not read yet (a text that is not TOML adds nothing).
    fn load<'a>(&mut self, dirs: impl IntoIterator<Item = &'a str>, listed: &ManifestDirs, read: &impl Fn(&str) -> Result<String, String>) -> Result<(), String> {
        let wanted: BTreeSet<&str> = dirs.into_iter().filter(|dir| listed.0.contains(*dir) && !self.0.contains_key(*dir)).collect();
        for dir in wanted {
            let rel = if dir.is_empty() { MANIFEST_NAME.to_string() } else { format!("{}/{}", dir, MANIFEST_NAME) };
            if let Some(manifest) = Manifest::parse(&read(&rel)?) {
                self.0.insert(dir.to_string(), manifest);
            }
        }
        Ok(())
    }

    /// The name of the crate in `dir` (None if the dir has no manifest read with a `[package]`).
    fn crate_name(&self, dir: &str) -> Option<&str> {
        self.0.get(dir).and_then(|manifest| manifest.name.as_deref())
    }

    /// The deepest crate dir that holds `path`.
    fn owner_of<'a>(&self, path: &'a str) -> Option<&'a str> {
        ancestors(path).into_iter().find(|dir| self.crate_name(dir).is_some())
    }

    /// The dir of the `workspace = true` dependency `key` of the crate in `dir`: the `path` of the nearest ancestor's `[workspace.dependencies]` entry.
    fn shared_dir(&self, dir: &str, key: &str) -> Option<String> {
        let at = std::iter::once(dir).chain(ancestors(dir)).find(|at| self.0.get(*at).is_some_and(|manifest| manifest.shared.contains_key(key)))?;
        let written = self.0.get(at).and_then(|manifest| manifest.shared.get(key))?;
        written.as_deref().and_then(|path| joined_dir(at, path))
    }

    /// The dirs the `[dependencies]` of the crate in `dir` point at by path (a dir may hold no crate).
    fn dependency_targets(&self, dir: &str) -> BTreeSet<String> {
        let Some(manifest) = self.0.get(dir) else { return BTreeSet::new() };
        manifest
            .dependencies
            .iter()
            .filter_map(|dep| match dep {
                Dependency::Workspace(key) => self.shared_dir(dir, key),
                Dependency::Path(path) => joined_dir(dir, path),
            })
            .collect()
    }
}

/// The crates to list for the changed `paths`: the changed ones first, followed by the direct path dependencies of them that are not changed. Each group is in the order of dir.
/// `listed` says which dirs have a `Cargo.toml`. `read` gives the text of a file of the tree.
pub(super) fn choices(paths: &[String], listed: &ManifestDirs, read: &impl Fn(&str) -> Result<String, String>) -> Result<Vec<Choice>, String> {
    let mut manifests = Manifests::default();
    manifests.load(paths.iter().flat_map(|path| ancestors(path)), listed, read)?;
    let changed: BTreeSet<&str> = paths.iter().filter_map(|path| manifests.owner_of(path)).collect();
    let targets: BTreeSet<String> = changed.iter().flat_map(|dir| manifests.dependency_targets(dir)).collect();
    manifests.load(targets.iter().map(String::as_str), listed, read)?;
    let dependent = targets.iter().filter(|dir| manifests.crate_name(dir).is_some() && !changed.contains(dir.as_str()));
    let named = |dir: &str, role: Role| manifests.crate_name(dir).map(|name| Choice { dir: dir.to_string(), name: name.to_string(), role });
    let changed_choices = changed.iter().filter_map(|dir| named(dir, Role::Changed));
    let dependent_choices = dependent.filter_map(|dir| named(dir, Role::Dependency));
    Ok(changed_choices.chain(dependent_choices).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFESTS: [(&str, &str); 8] = [
        ("Cargo.toml", "[workspace]\nmembers = [\"x\"]\n[workspace.dependencies]\nshared-base = { path = \"shared/base\" }\next = \"1\"\n"),
        (
            "x/Cargo.toml",
            "[package]\nname = \"x-core\"\n[dependencies]\nshared-base.workspace = true\nlocal = { path = \"../local\" }\nserde = \"1\"\nfar = { path = \"../../outside\" }\n[dev-dependencies]\ntest-only = { path = \"../testonly\" }\n[build-dependencies]\nbuilder = { path = \"../builder\" }\n",
        ),
        ("local/Cargo.toml", "[package]\nname = \"local-crate\"\n[dependencies.deeper]\npath = \"../deeper\"\n"),
        ("deeper/Cargo.toml", "[package]\nname = \"deeper-crate\"\n"),
        ("shared/base/Cargo.toml", "[package]\nname = \"shared-base-crate\"\n"),
        ("testonly/Cargo.toml", "[package]\nname = \"test-only-crate\"\n"),
        ("builder/Cargo.toml", "[package]\nname = \"builder-crate\"\n"),
        ("broken/Cargo.toml", "[package\nname = "),
    ];

    /// The choice for `paths` over the fixture tree, with the manifests the choice read.
    fn picked(paths: &[&str]) -> (Vec<(String, Role)>, Vec<String>) {
        let files: Vec<String> = MANIFESTS.iter().map(|(rel, _)| rel.to_string()).collect();
        let seen = std::cell::RefCell::new(Vec::new());
        let read = |rel: &str| {
            seen.borrow_mut().push(rel.to_string());
            MANIFESTS.iter().find(|(name, _)| *name == rel).map(|(_, text)| text.to_string()).ok_or_else(|| format!("{} is not in the tree", rel))
        };
        let paths: Vec<String> = paths.iter().map(|path| path.to_string()).collect();
        let chosen = choices(&paths, &ManifestDirs::of(&files), &read).unwrap();
        (chosen.into_iter().map(|choice| (choice.dir, choice.role)).collect(), seen.into_inner())
    }

    fn of(dir: &str, role: Role) -> (String, Role) {
        (dir.to_string(), role)
    }

    #[test]
    fn the_choice_follows_the_changed_path_and_direct_path_dependencies_only() {
        let (chosen, _) = picked(&["x/src/lib.rs", "README.md"]);
        assert_eq!(chosen, vec![of("x", Role::Changed), of("local", Role::Dependency), of("shared/base", Role::Dependency)]);
    }

    #[test]
    fn a_dependency_that_is_changed_too_is_changed_and_a_workspace_only_manifest_is_no_crate() {
        let (both, _) = picked(&["local/src/a.rs", "x/src/lib.rs"]);
        assert_eq!(both, vec![of("local", Role::Changed), of("x", Role::Changed), of("deeper", Role::Dependency), of("shared/base", Role::Dependency)]);
        assert!(picked(&["controllers/y.hy", "Cargo.toml"]).0.is_empty());
    }

    #[test]
    fn a_manifest_that_is_not_toml_is_no_crate_and_a_path_under_it_has_no_owner() {
        assert!(picked(&["broken/src/lib.rs"]).0.is_empty());
    }

    #[test]
    fn only_the_manifests_the_choice_needs_are_read() {
        let (_, seen) = picked(&["x/src/lib.rs"]);
        let mut sorted = seen.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted, vec!["Cargo.toml", "local/Cargo.toml", "shared/base/Cargo.toml", "x/Cargo.toml"], "read once each: {:?}", seen);
    }

    #[test]
    fn dirs_are_joined_inside_the_repo_only() {
        assert_eq!(joined_dir("a/b", "../c").as_deref(), Some("a/c"));
        assert_eq!(joined_dir("a", "..").as_deref(), Some(""));
        assert_eq!(joined_dir("", "./x//y").as_deref(), Some("x/y"));
        assert_eq!(joined_dir("a", "../../out"), None);
        assert_eq!(joined_dir("a", "/abs"), None);
    }

    #[test]
    fn the_dirs_above_a_path_end_with_the_root() {
        assert_eq!(ancestors("a/b/c.rs"), vec!["a/b", "a", ""]);
        assert_eq!(ancestors("c.rs"), vec![""]);
    }
}
