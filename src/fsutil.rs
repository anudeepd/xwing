//! Small durability helpers used at atomic publish points.

use std::io::Write;
use std::path::Path;

#[cfg(test)]
mod failpoints {
    use std::cell::Cell;
    use std::io::ErrorKind;

    thread_local! {
        static WRITE: Cell<Option<ErrorKind>> = const { Cell::new(None) };
        static SYNC: Cell<Option<ErrorKind>> = const { Cell::new(None) };
    }

    pub fn fail_write(kind: ErrorKind) {
        WRITE.with(|slot| slot.set(Some(kind)));
    }

    pub fn take_write_failure() -> Option<ErrorKind> {
        WRITE.with(Cell::take)
    }

    pub fn fail_sync(kind: ErrorKind) {
        SYNC.with(|slot| slot.set(Some(kind)));
    }

    pub fn take_sync_failure() -> Option<ErrorKind> {
        SYNC.with(Cell::take)
    }
}

fn write_all_durable(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(kind) = failpoints::take_write_failure() {
        return Err(std::io::Error::from(kind));
    }
    file.write_all(bytes)
}

fn sync_durable(file: &std::fs::File) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(kind) = failpoints::take_sync_failure() {
        return Err(std::io::Error::from(kind));
    }
    file.sync_all()
}

/// Flush a directory entry so a rename survives power loss. Not every
/// filesystem supports fsync on a directory; an unsupported call is not an
/// error for the caller.
pub fn fsync_dir(path: &Path) {
    let Ok(directory) = std::fs::File::open(path) else {
        return;
    };
    let _ = directory.sync_all();
}

/// Write `bytes` to a private temporary file and rename it over `path`.
/// The caller gets either the old file or the complete new file.
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config");
    let temp = parent.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&temp)?;
        write_all_durable(&mut file, bytes)?;
        sync_durable(&file)?;
        drop(file);
        std::fs::rename(&temp, path)?;
        fsync_dir(parent);
        Ok(())
    })();
    let _ = std::fs::remove_file(&temp);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_content_and_keeps_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, b"old").unwrap();
        write_private_atomic(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn atomic_write_leaves_the_old_file_when_the_temp_cannot_be_created() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing").join("config.yaml");
        assert!(write_private_atomic(&missing, b"new").is_err());
        assert!(!missing.exists());
    }

    #[test]
    fn atomic_write_reports_write_and_sync_failures_without_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, b"old").unwrap();

        failpoints::fail_write(std::io::ErrorKind::Other);
        assert!(write_private_atomic(&path, b"new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");

        failpoints::fail_sync(std::io::ErrorKind::Other);
        assert!(write_private_atomic(&path, b"new").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn atomic_write_without_a_parent_uses_the_current_directory_and_fails() {
        assert!(write_private_atomic(Path::new("/"), b"new").is_err());
    }

    #[test]
    fn fsync_dir_ignores_a_missing_path() {
        let dir = tempfile::tempdir().unwrap();
        fsync_dir(&dir.path().join("missing"));
    }
}
