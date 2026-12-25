//! Places a program a test is about to start.

use std::path::Path;

/// Writes `text` to `path` as an executable file.
pub fn place_program(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
