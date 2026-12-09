//! Private directories used for provider isolation and Computer Use.

use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

pub(crate) use std::os::unix::fs::symlink;

/// Create `path` and any missing parents with owner-only permissions.
pub(crate) fn create_private_dir_all(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Drop group and other access on an existing directory.
pub(crate) fn restrict_to_owner(path: &Path) -> io::Result<()> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
}
