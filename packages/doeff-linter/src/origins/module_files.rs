//! The file shapes a module is looked up as under one starting dir.

use std::path::{Path, PathBuf};

/// The shapes of files that a Python module is looked up as (`a/b.py` or `a/b/__init__.py`).
pub(crate) const PYTHON_FILES: &[ModuleFile] = &[ModuleFile::Module("py"), ModuleFile::Package("py")];

/// The shapes of files that a Python and Hy module is looked up as (Hy first — the `.pyi` next to a Hy module is a copy of the types, not the definition).
pub(super) const SOURCE_FILES: &[ModuleFile] =
    &[ModuleFile::Module("hy"), ModuleFile::Module("py"), ModuleFile::Package("py"), ModuleFile::Package("hy")];

/// One file shape of a module (with an extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleFile {
    /// `a/b.<ext>`
    Module(&'static str),
    /// `a/b/__init__.<ext>` (a module with no name is the starting point's `__init__.<ext>`)
    Package(&'static str),
}

/// Looks up a module's path from the starting dir (tries in the order of `files`).
pub(crate) fn lookup(root: &Path, parts: &[String], files: &[ModuleFile]) -> Option<PathBuf> {
    let base = parts.iter().fold(root.to_path_buf(), |path, part| path.join(part));
    files.iter().find_map(|file| {
        let path = match file {
            ModuleFile::Module(_) if parts.is_empty() => return None,
            ModuleFile::Module(ext) => base.with_extension(ext),
            ModuleFile::Package(ext) => base.join(format!("__init__.{}", ext)),
        };
        path.is_file().then_some(path)
    })
}
