//! Filesystem listing and editor eligibility rules shared by the browser API.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use dashmap::DashMap;

use serde::Serialize;

use crate::error::{AppError, AppResult};
use crate::paths::{is_ignored_component, is_staging_name, is_stale_staging_name};

#[cfg(test)]
mod failpoints {
    use std::cell::Cell;
    use std::io::ErrorKind;

    thread_local! {
        static NAME: Cell<bool> = const { Cell::new(false) };
        static METADATA: Cell<Option<ErrorKind>> = const { Cell::new(None) };
    }

    pub fn fail_name() {
        NAME.with(|slot| slot.set(true));
    }

    pub fn take_name_failure() -> bool {
        NAME.with(Cell::take)
    }

    pub fn fail_metadata(kind: ErrorKind) {
        METADATA.with(|slot| slot.set(Some(kind)));
    }

    pub fn take_metadata_failure() -> Option<ErrorKind> {
        METADATA.with(Cell::take)
    }
}

pub const DEFAULT_STALE_STAGING: Duration = Duration::from_secs(6 * 3600);
pub const EDITOR_FULL_EDIT_MAX: u64 = 32 * 1024 * 1024;
pub const EDITOR_PREVIEW_BYTES: u64 = 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8192;

const EDITABLE_EXTS: &[&str] = &[
    ".txt",
    ".md",
    ".rst",
    ".csv",
    ".py",
    ".js",
    ".ts",
    ".jsx",
    ".tsx",
    ".html",
    ".htm",
    ".css",
    ".scss",
    ".less",
    ".json",
    ".yaml",
    ".yml",
    ".toml",
    ".ini",
    ".conf",
    ".cfg",
    ".sh",
    ".bash",
    ".zsh",
    ".fish",
    ".sql",
    ".xml",
    ".dockerfile",
    ".nginx",
    ".gitignore",
    ".gitattributes",
    ".editorconfig",
    ".log",
];

#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: PathBuf,
    pub name: String,
    pub url_name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<SystemTime>,
    pub editable: bool,
}

#[derive(Debug, Serialize)]
pub struct FilePayload {
    pub name: String,
    pub path: String,
    pub kind: &'static str,
    pub size: Option<u64>,
    pub modified: Option<String>,
    pub editable: bool,
}

fn entry_name(child: &std::fs::DirEntry) -> Option<String> {
    #[cfg(test)]
    if failpoints::take_name_failure() {
        return None;
    }
    child.file_name().to_str().map(str::to_string)
}

fn entry_metadata(child: &std::fs::DirEntry) -> std::io::Result<std::fs::Metadata> {
    #[cfg(test)]
    if let Some(kind) = failpoints::take_metadata_failure() {
        return Err(std::io::Error::from(kind));
    }
    child.metadata()
}

/// Scan one folder. Abandoned upload staging files older than `stale_after`
/// are removed here, so a crash never leaves hidden bytes forever.
pub fn list_dir(path: &Path, stale_after: Duration) -> AppResult<Vec<FileEntry>> {
    let scan = std::fs::read_dir(path)
        .map_err(|err| AppError::from_io(&err, "Could not open that folder"))?;
    let now = SystemTime::now();
    let mut entries = Vec::new();
    for child in scan.flatten() {
        let Some(name) = entry_name(&child) else {
            continue;
        };
        if is_staging_name(&name) {
            reap_staging(&child, &name, stale_after, now);
            continue;
        }
        if is_ignored_component(&name) {
            continue;
        }
        let child_path = child.path();
        let metadata = match entry_metadata(&child) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(AppError::forbidden("Permission denied"));
            }
            Err(_) => continue,
        };
        let is_dir = metadata.is_dir();
        let editable = !is_dir && is_editable_with(&child_path, Some(&metadata));
        entries.push(FileEntry {
            path: child_path,
            name: name.clone(),
            url_name: crate::paths::quote_name(&name),
            is_dir,
            size: metadata.len(),
            mtime: metadata.modified().ok(),
            editable,
        });
    }
    entries.sort_by(|left, right| {
        left.is_dir
            .cmp(&right.is_dir)
            .reverse()
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    Ok(entries)
}

fn reap_staging(child: &std::fs::DirEntry, name: &str, stale_after: Duration, now: SystemTime) {
    if !is_stale_staging_name(name) {
        return;
    }
    let Ok(metadata) = entry_metadata(child) else {
        return;
    };
    if !metadata.is_file() {
        return;
    }
    let modified = metadata.modified().unwrap_or(now);
    let age = now.duration_since(modified).unwrap_or_default();
    if age >= stale_after {
        let _ = std::fs::remove_file(child.path());
    }
}

pub fn is_editable(path: &Path) -> bool {
    is_editable_with(path, None)
}

fn is_editable_with(path: &Path, metadata: Option<&std::fs::Metadata>) -> bool {
    let metadata = match metadata {
        Some(metadata) => metadata.clone(),
        None => match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(_) => return false,
        },
    };
    if !metadata.is_file() {
        return false;
    }
    let mtime = metadata.modified().ok();
    let cache = editable_cache();
    if let Some(entry) = cache.get(path)
        && entry.0 == metadata.len()
        && entry.1 == mtime
    {
        return entry.2;
    }
    let result = is_editable_uncached(path);
    if cache.len() > 100_000 {
        cache.clear();
    }
    cache.insert(path.to_path_buf(), (metadata.len(), mtime, result));
    result
}

type EditableCache = DashMap<PathBuf, (u64, Option<SystemTime>, bool)>;

fn editable_cache() -> &'static EditableCache {
    static CACHE: OnceLock<EditableCache> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

fn is_editable_uncached(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    if name == ".env" || name.starts_with(".env.") {
        return false;
    }
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        let extension = format!(".{}", extension.to_ascii_lowercase());
        if !EDITABLE_EXTS.contains(&extension.as_str()) {
            return false;
        }
    }
    looks_like_text(path)
}

fn looks_like_text(path: &Path) -> bool {
    use std::io::Read;
    let mut head = vec![0_u8; BINARY_SNIFF_BYTES];
    let Some(read) = std::fs::File::open(path)
        .ok()
        .and_then(|mut file| file.read(&mut head).ok())
    else {
        return false;
    };
    head.truncate(read);
    if head.contains(&0) {
        return false;
    }
    match std::str::from_utf8(&head) {
        Ok(_) => true,
        Err(err) => err.error_len().is_none(),
    }
}

pub fn human_size(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    for (index, unit) in units.iter().enumerate() {
        if value < 1024.0 {
            return if index == 0 {
                format!("{bytes} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} PB")
}

pub fn iso_mtime(time: Option<SystemTime>) -> Option<String> {
    let time = time?;
    let datetime: chrono::DateTime<chrono::Utc> = time.into();
    Some(datetime.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_sizes_match_python() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(1024 * 1024), "1.0 MB");
        assert_eq!(human_size(1024_u64.pow(5)), "1.0 PB");
    }

    #[test]
    fn text_detection_handles_cut_multibyte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cut.txt");
        // 8191 ASCII bytes then the first two bytes of a three-byte character.
        let mut bytes = vec![b'a'; 8191];
        bytes.extend_from_slice(&[0xE2, 0x82]);
        std::fs::write(&path, bytes).unwrap();
        assert!(is_editable(&path));
    }

    #[test]
    fn nul_byte_is_binary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("binary.txt");
        std::fs::write(&path, b"hello\0world").unwrap();
        assert!(!is_editable(&path));
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    #[test]
    fn editor_eligibility_covers_names_and_binary_content() {
        let dir = tempfile::tempdir().unwrap();
        let env = dir.path().join(".env");
        std::fs::write(&env, b"plain text").unwrap();
        assert!(!is_editable(&env));
        let env_local = dir.path().join(".env.local");
        std::fs::write(&env_local, b"plain text").unwrap();
        assert!(!is_editable(&env_local));
        let binary = dir.path().join("image.png");
        std::fs::write(&binary, b"\x89PNG").unwrap();
        assert!(!is_editable(&binary));
        let extensionless = dir.path().join("Dockerfile");
        std::fs::write(&extensionless, b"FROM scratch\n").unwrap();
        assert!(is_editable(&extensionless));
        let binary_text = dir.path().join("data.txt");
        std::fs::write(&binary_text, b"a\0b").unwrap();
        assert!(!is_editable(&binary_text));
        assert!(!is_editable(&dir.path().join("missing.txt")));
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_file_is_not_editable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret.txt");
        std::fs::write(&path, b"text").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let editable = is_editable(&path);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(editable, nix::unistd::geteuid().is_root());
    }

    #[test]
    fn listing_sorts_directories_first_and_skips_metadata() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("z-dir")).unwrap();
        std::fs::write(dir.path().join("a.txt"), b"a").unwrap();
        std::fs::write(dir.path().join("B.TXT"), b"b").unwrap();
        std::fs::write(dir.path().join(".DS_Store"), b"x").unwrap();
        std::fs::write(
            dir.path()
                .join(".hidden-staging.upload-part-0123456789abcdef0123456789abcdef"),
            b"x",
        )
        .unwrap();
        let entries = list_dir(dir.path(), DEFAULT_STALE_STAGING).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries[0].is_dir);
        assert_eq!(entries[1].name, "a.txt");
        assert_eq!(entries[2].name, "B.TXT");
    }

    #[test]
    fn listing_skips_fresh_staging_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".x.upload-part-nope"), b"x").unwrap();
        let entries = list_dir(dir.path(), Duration::from_secs(60)).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn listing_skips_names_that_are_not_utf8() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        failpoints::fail_name();
        let entries = list_dir(dir.path(), Duration::from_secs(60)).unwrap();
        assert!(entries.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn listing_reports_permission_denied_from_entry_metadata() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("a.txt"), b"x").unwrap();
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o444)).unwrap();
        let result = list_dir(&inner, DEFAULT_STALE_STAGING);
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            result.unwrap_err().status,
            axum::http::StatusCode::FORBIDDEN
        );
    }

    #[cfg(unix)]
    #[test]
    fn staging_reap_ignores_unreadable_entries() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        let staging = inner.join(".x.upload-part-0123456789abcdef0123456789abcdef");
        std::fs::write(&staging, b"x").unwrap();
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o444)).unwrap();
        let entries = list_dir(&inner, DEFAULT_STALE_STAGING);
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(entries.unwrap().is_empty());
        assert!(staging.exists());
    }

    #[test]
    fn listing_skips_transient_metadata_failures() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        failpoints::fail_metadata(std::io::ErrorKind::NotFound);
        let entries = list_dir(dir.path(), DEFAULT_STALE_STAGING).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn listing_reaps_an_old_staging_file() {
        use std::time::{Duration, SystemTime};
        let dir = tempfile::tempdir().unwrap();
        let staging = dir
            .path()
            .join(".x.upload-part-0123456789abcdef0123456789abcdef");
        std::fs::write(&staging, b"x").unwrap();
        let old = SystemTime::now() - Duration::from_secs(100_000);
        std::fs::set_times(&staging, std::fs::FileTimes::new().set_modified(old)).unwrap();
        let _ = list_dir(dir.path(), Duration::from_secs(60)).unwrap();
        assert!(!staging.exists());
    }

    #[cfg(unix)]
    #[test]
    fn broken_symlinks_staging_directories_and_editor_rejections() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        symlink("/missing-target", dir.path().join("broken")).unwrap();
        let entries = list_dir(dir.path(), Duration::from_secs(60)).unwrap();
        let broken = entries.iter().find(|entry| entry.name == "broken").unwrap();
        assert!(!broken.is_dir);

        let staging = dir
            .path()
            .join(".x.upload-part-0123456789abcdef0123456789abcdef");
        std::fs::create_dir(&staging).unwrap();
        let entries = list_dir(dir.path(), Duration::from_secs(1)).unwrap();
        assert!(
            !entries
                .iter()
                .any(|entry| entry.name.starts_with(".x.upload-part-"))
        );
        assert!(staging.exists());

        assert!(!is_editable(dir.path()));
        assert!(!is_editable(&dir.path().join("missing.txt")));
        std::fs::write(dir.path().join("image.png"), b"not text").unwrap();
        assert!(!is_editable(&dir.path().join("image.png")));
        std::fs::write(dir.path().join(".env"), b"x").unwrap();
        assert!(!is_editable(&dir.path().join(".env")));
        std::fs::write(dir.path().join("binary.txt"), [0xff, 0xfe]).unwrap();
        assert!(!is_editable(&dir.path().join("binary.txt")));
        assert!(iso_mtime(None).is_none());
    }

    #[test]
    fn editable_cache_reuses_entries_until_size_or_mtime_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"text").unwrap();
        assert!(is_editable(&path));
        assert!(is_editable(&path));
        let settled = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        std::fs::set_times(&path, std::fs::FileTimes::new().set_modified(settled)).unwrap();
        assert!(is_editable(&path));
        std::fs::write(&path, b"longer").unwrap();
        assert!(is_editable(&path));

        let cache = editable_cache();
        for index in 0..100_001 {
            cache.insert(dir.path().join(format!("fake{index}")), (0, None, false));
        }
        let fresh = dir.path().join("fresh.txt");
        std::fs::write(&fresh, b"fresh").unwrap();
        assert!(is_editable(&fresh));
        assert!(cache.len() < 100_001);
    }

    #[test]
    fn iso_time_formats_utc() {
        let value = iso_mtime(Some(std::time::UNIX_EPOCH)).unwrap();
        assert_eq!(value, "1970-01-01T00:00:00+00:00");
        assert_eq!(iso_mtime(None), None);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_directory_reports_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let root = nix::unistd::geteuid().is_root();
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("a"), b"x").unwrap();
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = list_dir(&inner, DEFAULT_STALE_STAGING);
        std::fs::set_permissions(&inner, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(result.is_err(), !root);
    }
}
