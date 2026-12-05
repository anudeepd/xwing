//! Small durability helpers used at atomic publish points.

use std::path::Path;

/// Flush a directory entry so a rename survives power loss. Not every
/// filesystem supports fsync on a directory; an unsupported call is not an
/// error for the caller.
pub fn fsync_dir(path: &Path) {
    if let Ok(directory) = std::fs::File::open(path) {
        let _ = directory.sync_all();
    }
}
