//! Streaming-friendly ZIP construction into an unnamed temp file.

use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use walkdir::WalkDir;
use zip::write::SimpleFileOptions;

use crate::config::{Settings, TRASH_DIR_NAME};
use crate::error::{AppError, AppResult};
use crate::paths::{is_ignored_path, is_sensitive_path, is_staging_name};

trait WriteSeek: Write + Seek {}

impl<T: Write + Seek> WriteSeek for T {}

struct ArchiveWriter<'a>(&'a mut dyn WriteSeek);

impl Write for ArchiveWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl Seek for ArchiveWriter<'_> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(pos)
    }
}

pub struct ZipLimits {
    pub max_entries: usize,
    pub max_bytes: u64,
}

/// Build a selection archive. `base` is the browser's current directory, so
/// selected entries keep their paths relative to it. `include_roots` controls
/// whether a selected folder itself appears in the archive.
pub fn build_selection_zip(
    settings: &Settings,
    base: &Path,
    paths: &[PathBuf],
    include_roots: bool,
    limits: &ZipLimits,
) -> AppResult<std::fs::File> {
    build(settings, base, paths, include_roots, limits)
}

pub fn build_dir_zip(
    settings: &Settings,
    dir: &Path,
    limits: &ZipLimits,
) -> AppResult<std::fs::File> {
    build(settings, dir, &[dir.to_path_buf()], false, limits)
}

fn build(
    settings: &Settings,
    base: &Path,
    paths: &[PathBuf],
    include_roots: bool,
    limits: &ZipLimits,
) -> AppResult<std::fs::File> {
    let mut temp = tempfile::tempfile_in(&settings.tmp_dir)
        .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
    write_archive(&mut temp, settings, base, paths, include_roots, limits)?;
    Ok(temp)
}

fn write_archive(
    writer: &mut dyn WriteSeek,
    settings: &Settings,
    base: &Path,
    paths: &[PathBuf],
    include_roots: bool,
    limits: &ZipLimits,
) -> AppResult<()> {
    let mut sink = ArchiveWriter(writer);
    let mut zip = zip::ZipWriter::new(&mut sink);
    let mut written = HashSet::new();
    let mut total_bytes = 0_u64;
    let mut entries = 0_usize;

    for root in paths {
        let metadata = std::fs::symlink_metadata(root)
            .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
        let is_link = metadata.file_type().is_symlink();
        let followed = std::fs::metadata(root);
        // `symlink_metadata` reports a symlink as a link, never as a directory,
        // so a directory here is a real directory and safe to walk.
        if metadata.is_dir() {
            if include_roots {
                let name = archive_name(base, root);
                if !name.is_empty() {
                    add_directory(&mut zip, &name, Some(&metadata), &mut written)?;
                    entries += 1;
                }
            }
            for entry in WalkDir::new(root)
                .min_depth(1)
                .follow_links(false)
                .sort_by_file_name()
            {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => continue,
                };
                entries += 1;
                if entries > limits.max_entries {
                    return Err(AppError::message(
                        axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                        "Archive exceeds entry count limit",
                    ));
                }
                let path = entry.path();
                if excluded(settings, path) {
                    continue;
                }
                let name = archive_name(base, path);
                if name.is_empty() {
                    continue;
                }
                let file_type = entry.file_type();
                if file_type.is_dir() {
                    add_directory(
                        &mut zip,
                        &name,
                        entry.metadata().ok().as_ref(),
                        &mut written,
                    )?;
                } else if file_type.is_file() {
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    total_bytes = total_bytes.saturating_add(size);
                    if total_bytes > limits.max_bytes {
                        return Err(AppError::message(
                            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                            "Archive exceeds total size limit",
                        ));
                    }
                    add_file(&mut zip, &name, path, &entry.metadata().ok(), &mut written)?;
                } else if file_type.is_symlink() {
                    // Include a symlink only when it resolves to a regular file
                    // inside the root. A directory link is never followed.
                    let Ok(target) = std::fs::canonicalize(path) else {
                        continue;
                    };
                    if !crate::paths::is_within(&settings.root_dir, &target)
                        || excluded(settings, &target)
                    {
                        continue;
                    }
                    let target_meta = std::fs::metadata(&target).ok();
                    let Some(target_meta) = target_meta.filter(|meta| meta.is_file()) else {
                        continue;
                    };
                    total_bytes = total_bytes.saturating_add(target_meta.len());
                    if total_bytes > limits.max_bytes {
                        return Err(AppError::message(
                            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                            "Archive exceeds total size limit",
                        ));
                    }
                    add_file(&mut zip, &name, &target, &Some(target_meta), &mut written)?;
                }
            }
        } else {
            if excluded(settings, root) {
                continue;
            }
            let name = archive_name(base, root);
            if name.is_empty() {
                continue;
            }
            let size = followed.as_ref().map(|m| m.len()).unwrap_or(0);
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > limits.max_bytes {
                return Err(AppError::message(
                    axum::http::StatusCode::PAYLOAD_TOO_LARGE,
                    "Archive exceeds total size limit",
                ));
            }
            let target = if is_link {
                std::fs::canonicalize(root).unwrap_or_else(|_| root.clone())
            } else {
                root.clone()
            };
            if !crate::paths::is_within(&settings.root_dir, &target) || excluded(settings, &target)
            {
                continue;
            }
            add_file(&mut zip, &name, &target, &followed.ok(), &mut written)?;
        }
    }

    zip.finish().map_err(|err| {
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            &err.to_string(),
        )
    })?;
    sink.0
        .seek(SeekFrom::Start(0))
        .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
    Ok(())
}

fn add_directory(
    zip: &mut zip::ZipWriter<&mut ArchiveWriter<'_>>,
    name: &str,
    metadata: Option<&std::fs::Metadata>,
    written: &mut HashSet<String>,
) -> AppResult<()> {
    let name = format!("{}/", name.trim_end_matches('/'));
    if !written.insert(name.clone()) {
        return Ok(());
    }
    let options = options_for(metadata);
    zip.add_directory(name, options).map_err(|err| {
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            &err.to_string(),
        )
    })?;
    Ok(())
}

fn add_file(
    zip: &mut zip::ZipWriter<&mut ArchiveWriter<'_>>,
    name: &str,
    path: &Path,
    metadata: &Option<std::fs::Metadata>,
    written: &mut HashSet<String>,
) -> AppResult<()> {
    if !written.insert(name.to_string()) {
        return Ok(());
    }
    let options = options_for(metadata.as_ref());
    zip.start_file(name, options).map_err(|err| {
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            &err.to_string(),
        )
    })?;
    let mut file = std::fs::File::open(path)
        .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
        if read == 0 {
            break;
        }
        zip.write_all(&buffer[..read])
            .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
    }
    Ok(())
}

fn options_for(metadata: Option<&std::fs::Metadata>) -> SimpleFileOptions {
    let mut options =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    if let Some(metadata) = metadata {
        options = options.large_file(metadata.len() >= u32::MAX as u64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            options = options.unix_permissions(metadata.permissions().mode() & 0o7777);
        }
    }
    if let Some(datetime) = metadata
        .and_then(|metadata| metadata.modified().ok())
        .and_then(zip_datetime)
    {
        options = options.last_modified_time(datetime);
    }
    options
}

fn zip_datetime(time: SystemTime) -> Option<zip::DateTime> {
    let datetime: chrono::DateTime<chrono::Utc> = time.into();
    use chrono::Datelike;
    use chrono::Timelike;
    let year = datetime.year();
    if !(i32::from(u16::MIN)..=i32::from(u16::MAX)).contains(&year) {
        return None;
    }
    zip::DateTime::from_date_and_time(
        year as u16,
        datetime.month() as u8,
        datetime.day() as u8,
        datetime.hour() as u8,
        datetime.minute() as u8,
        datetime.second() as u8,
    )
    .ok()
}

fn archive_name(base: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(base).unwrap_or(path);
    let mut name = String::new();
    for component in rel.components() {
        if let std::path::Component::Normal(part) = component {
            if !name.is_empty() {
                name.push('/');
            }
            name.push_str(&part.to_string_lossy());
        }
    }
    name
}

fn excluded(settings: &Settings, path: &Path) -> bool {
    if settings.is_internal_path(path) || is_sensitive_path(&settings.root_dir, path) {
        return true;
    }
    if path
        .file_name()
        .map(|name| name == TRASH_DIR_NAME)
        .unwrap_or(false)
    {
        return true;
    }
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .map(is_staging_name)
        .unwrap_or(false)
    {
        return true;
    }
    is_ignored_path(&settings.root_dir, path)
}

pub fn selection_zip_name() -> String {
    format!(
        "xwing-selection-{}.zip",
        chrono::Utc::now().format("%Y%m%d-%H%M%S")
    )
}

pub fn content_disposition(filename: &str) -> String {
    format!(
        "attachment; filename*=UTF-8''{}",
        crate::paths::quote_name(filename)
    )
}

pub fn limits_for(settings: &Settings) -> ZipLimits {
    ZipLimits {
        max_entries: settings.max_chunks,
        max_bytes: settings.max_upload_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> (tempfile::TempDir, Settings) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.validate().unwrap();
        (dir, settings)
    }

    fn names<R: Read + Seek>(reader: R) -> Vec<String> {
        let mut archive = zip::ZipArchive::new(reader).unwrap();
        (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect()
    }

    struct FailWrites;

    impl std::io::Write for FailWrites {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("write failed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl std::io::Seek for FailWrites {
        fn seek(&mut self, _pos: SeekFrom) -> std::io::Result<u64> {
            Ok(0)
        }
    }

    #[derive(Default)]
    struct HeaderOnlyWriter(std::io::Cursor<Vec<u8>>);

    impl std::io::Write for HeaderOnlyWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if buf.len() > 64 {
                return Err(std::io::Error::other("write failed"));
            }
            std::io::Write::write(&mut self.0, buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            std::io::Write::flush(&mut self.0)
        }
    }

    impl std::io::Seek for HeaderOnlyWriter {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            std::io::Seek::seek(&mut self.0, pos)
        }
    }

    #[derive(Default)]
    struct FailStartSeek(std::io::Cursor<Vec<u8>>);

    impl std::io::Write for FailStartSeek {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            std::io::Write::write(&mut self.0, buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            std::io::Write::flush(&mut self.0)
        }
    }

    impl std::io::Seek for FailStartSeek {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            match pos {
                SeekFrom::Start(0) => Err(std::io::Error::other("seek failed")),
                _ => std::io::Seek::seek(&mut self.0, pos),
            }
        }
    }

    #[test]
    fn directory_zip_keeps_files_and_directories() {
        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        std::fs::create_dir_all(root.join("sub/empty")).unwrap();
        std::fs::write(root.join("sub/a.txt"), b"a").unwrap();
        std::fs::write(root.join("sub/.DS_Store"), b"x").unwrap();
        std::fs::write(root.join("sub/.env"), b"x").unwrap();
        let file = build_dir_zip(&settings, &root.join("sub"), &limits_for(&settings)).unwrap();
        let names = names(file);
        assert!(names.contains(&"a.txt".to_string()));
        assert!(names.contains(&"empty/".to_string()));
        assert!(!names.contains(&".DS_Store".to_string()));
        assert!(!names.contains(&".env".to_string()));
    }

    #[test]
    fn selection_zip_uses_base_and_limits() {
        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join("sub/a.txt"), b"abc").unwrap();
        std::fs::write(root.join("b.txt"), b"b").unwrap();
        let limits = ZipLimits {
            max_entries: 100,
            max_bytes: 100,
        };
        let file = build_selection_zip(
            &settings,
            root,
            &[root.join("sub"), root.join("b.txt")],
            true,
            &limits,
        )
        .unwrap();
        let names = names(file);
        assert!(names.contains(&"sub/".to_string()));
        assert!(names.contains(&"sub/a.txt".to_string()));
        assert!(names.contains(&"b.txt".to_string()));
        let tiny = ZipLimits {
            max_entries: 1,
            max_bytes: 100,
        };
        assert!(build_selection_zip(&settings, root, &[root.join("sub")], true, &tiny).is_err());
        let small = ZipLimits {
            max_entries: 100,
            max_bytes: 1,
        };
        assert!(build_selection_zip(&settings, root, &[root.join("sub")], true, &small).is_err());
    }

    #[test]
    fn selection_zip_with_root_as_base_skips_empty_root_name() {
        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        std::fs::write(root.join("keep.txt"), b"k").unwrap();
        let file = build_selection_zip(
            &settings,
            root,
            std::slice::from_ref(root),
            true,
            &limits_for(&settings),
        )
        .unwrap();
        let names = names(file);
        assert!(names.contains(&"keep.txt".to_string()));
        assert!(!names.contains(&String::new()));
    }

    #[test]
    fn selection_zip_deduplicates_roots_and_skips_children_equal_to_base() {
        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        let sub = root.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), b"a").unwrap();
        let file = build_selection_zip(
            &settings,
            root,
            &[sub.clone(), sub.clone()],
            true,
            &limits_for(&settings),
        )
        .unwrap();
        let archive_names = names(file);
        assert_eq!(archive_names.len(), 2);
        assert!(archive_names.contains(&"sub/".to_string()));
        assert!(archive_names.contains(&"sub/a.txt".to_string()));
        let file = build_selection_zip(
            &settings,
            &sub.join("a.txt"),
            &[sub],
            false,
            &limits_for(&settings),
        )
        .unwrap();
        assert!(names(file).is_empty());
    }

    #[test]
    fn selection_zip_skips_empty_root_names() {
        let (_dir, settings) = settings();
        let path = settings.root_dir.join("single.bin");
        std::fs::write(&path, b"s").unwrap();
        let file = build_selection_zip(
            &settings,
            &path,
            std::slice::from_ref(&path),
            false,
            &limits_for(&settings),
        )
        .unwrap();
        assert!(names(file).is_empty());
    }

    #[test]
    fn selection_zip_skips_excluded_and_outside_roots_and_enforces_root_size_limit() {
        let (dir, settings) = settings();
        let root = &settings.root_dir;
        std::fs::write(root.join(".env"), b"x").unwrap();
        let outside = dir.path().join("outside.bin");
        std::fs::write(&outside, b"outside").unwrap();
        let file = build_selection_zip(
            &settings,
            root,
            &[root.join(".env"), outside],
            false,
            &limits_for(&settings),
        )
        .unwrap();
        assert!(names(file).is_empty());
        let small = ZipLimits {
            max_entries: 100,
            max_bytes: 1,
        };
        std::fs::write(root.join("large.bin"), b"xx").unwrap();
        let err = build_selection_zip(&settings, root, &[root.join("large.bin")], false, &small)
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn build_reports_missing_roots_and_unwritable_temp_dirs() {
        let (_dir, mut settings) = settings();
        let missing = settings.root_dir.join("missing");
        let err = build_selection_zip(
            &settings,
            &settings.root_dir,
            &[missing],
            false,
            &limits_for(&settings),
        )
        .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::NOT_FOUND);
        settings.tmp_dir = settings.root_dir.join("no-such-tmp");
        let err = build_dir_zip(&settings, &settings.root_dir, &limits_for(&settings)).unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[test]
    fn build_reports_unopenable_symlink_root() {
        use std::os::unix::fs::symlink;

        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        let link = root.join("broken");
        symlink(root.join("missing"), &link).unwrap();
        let err = build_selection_zip(&settings, root, &[link], false, &limits_for(&settings))
            .unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[test]
    fn selection_zip_handles_symlink_roots() {
        use std::os::unix::fs::symlink;

        let (dir, settings) = settings();
        let root = &settings.root_dir;
        std::fs::write(root.join("target.txt"), b"data").unwrap();
        std::fs::create_dir(root.join("target-dir")).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, b"x").unwrap();
        let file_link = root.join("file-link");
        symlink(root.join("target.txt"), &file_link).unwrap();
        let dir_link = root.join("dir-link");
        symlink(root.join("target-dir"), &dir_link).unwrap();
        let outside_link = root.join("outside-link");
        symlink(&outside, &outside_link).unwrap();

        let file =
            build_selection_zip(&settings, root, &[file_link], false, &limits_for(&settings))
                .unwrap();
        assert_eq!(names(file), vec!["file-link"]);
        let file = build_selection_zip(
            &settings,
            root,
            &[outside_link],
            false,
            &limits_for(&settings),
        )
        .unwrap();
        assert!(names(file).is_empty());
        assert!(
            build_selection_zip(&settings, root, &[dir_link], false, &limits_for(&settings))
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn walk_zip_covers_symlink_and_special_entries() {
        use std::os::unix::fs::symlink;
        use std::os::unix::net::UnixListener;

        let dir = tempfile::Builder::new()
            .prefix("xw-")
            .tempdir_in("/tmp")
            .unwrap();
        let root_buf = dir.path().join("r");
        std::fs::create_dir(&root_buf).unwrap();
        let mut settings = Settings::new(root_buf);
        settings.validate().unwrap();
        let root = &settings.root_dir;
        let walk = root.join("walk");
        std::fs::create_dir_all(walk.join("dir")).unwrap();
        std::fs::write(walk.join("dir/file.txt"), b"file").unwrap();
        std::fs::create_dir(root.join("target-dir")).unwrap();
        let outside = dir.path().join("outside.txt");
        std::fs::write(&outside, b"outside").unwrap();
        symlink(walk.join("dir/file.txt"), walk.join("file-link")).unwrap();
        symlink(root.join("target-dir"), walk.join("dir-link")).unwrap();
        symlink(&outside, walk.join("outside-link")).unwrap();
        symlink(root.join("missing"), walk.join("dangling")).unwrap();
        let socket = walk.join("socket");
        let _listener = UnixListener::bind(&socket).unwrap();

        let file = build_dir_zip(&settings, &walk, &limits_for(&settings)).unwrap();
        let names = names(file);
        assert!(names.contains(&"dir/".to_string()));
        assert!(names.contains(&"dir/file.txt".to_string()));
        assert!(names.contains(&"file-link".to_string()));
        assert!(!names.contains(&"dir-link".to_string()));
        assert!(!names.contains(&"outside-link".to_string()));
        assert!(!names.contains(&"dangling".to_string()));
        assert!(!names.contains(&"socket".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn walk_zip_enforces_symlink_size_limit() {
        use std::os::unix::fs::symlink;

        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        let walk = root.join("walk");
        std::fs::create_dir(&walk).unwrap();
        std::fs::write(root.join("target.bin"), b"12345").unwrap();
        symlink(root.join("target.bin"), walk.join("link")).unwrap();
        let limits = ZipLimits {
            max_entries: 100,
            max_bytes: 1,
        };
        let err = build_dir_zip(&settings, &walk, &limits).unwrap_err();
        assert_eq!(err.status, axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[cfg(unix)]
    #[test]
    fn walk_zip_skips_unreadable_directories() {
        use std::os::unix::fs::PermissionsExt;

        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        let blocked = root.join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = build_dir_zip(&settings, root, &limits_for(&settings));
        std::fs::set_permissions(&blocked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(names(result.unwrap()), vec!["blocked/"]);
    }

    #[cfg(unix)]
    #[test]
    fn zip_excludes_symlinks_targeting_sensitive_or_internal_files() {
        use std::os::unix::fs::symlink;

        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        let walk = root.join("walk");
        std::fs::create_dir(&walk).unwrap();
        std::fs::write(root.join(".env"), b"SECRET=1").unwrap();
        std::fs::write(walk.join("ok.txt"), b"ok").unwrap();
        symlink(root.join(".env"), walk.join("leak.txt")).unwrap();

        let dir_zip = build_dir_zip(&settings, &walk, &limits_for(&settings)).unwrap();
        let dir_names = names(dir_zip);
        assert!(dir_names.contains(&"ok.txt".to_string()));
        assert!(!dir_names.contains(&"leak.txt".to_string()));

        let sel_zip = build_selection_zip(
            &settings,
            &walk,
            &[walk.join("ok.txt"), walk.join("leak.txt")],
            false,
            &limits_for(&settings),
        )
        .unwrap();
        let sel_names = names(sel_zip);
        assert!(sel_names.contains(&"ok.txt".to_string()));
        assert!(!sel_names.contains(&"leak.txt".to_string()));
    }

    #[test]
    fn directory_zip_skips_internal_names() {
        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        std::fs::write(root.join(".xwing-trash"), b"x").unwrap();
        let file = build_dir_zip(&settings, root, &limits_for(&settings)).unwrap();
        assert!(names(file).is_empty());
    }

    #[test]
    fn excluded_covers_name_and_ignore_branches() {
        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        assert!(excluded(&settings, &root.join(".xwing-uploads")));
        assert!(excluded(&settings, &root.join(".env")));
        assert!(excluded(&settings, Path::new("/elsewhere/.xwing-trash")));
        assert!(!excluded(&settings, Path::new("/")));
        assert!(excluded(
            &settings,
            Path::new("/elsewhere/.item.upload-part-abc")
        ));
        assert!(!excluded(&settings, Path::new("/elsewhere/plain")));
        assert!(excluded(&settings, &root.join(".DS_Store")));
    }

    #[test]
    fn directory_entries_without_metadata_use_default_options() {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut sink = ArchiveWriter(&mut cursor);
            let mut zip = zip::ZipWriter::new(&mut sink);
            let mut written = HashSet::new();
            add_directory(&mut zip, "plain/", None, &mut written).unwrap();
            add_directory(&mut zip, "plain", None, &mut written).unwrap();
            zip.finish().unwrap();
        }
        assert_eq!(
            names(std::io::Cursor::new(cursor.into_inner())),
            vec!["plain/"]
        );
    }

    #[test]
    fn writer_failures_are_reported() {
        let (_dir, settings) = settings();
        let limits = limits_for(&settings);
        let base = &settings.root_dir;
        std::io::Write::flush(&mut ArchiveWriter(&mut FailWrites)).unwrap();
        std::io::Write::flush(&mut HeaderOnlyWriter::default()).unwrap();
        std::io::Write::flush(&mut FailStartSeek::default()).unwrap();

        let mut writer = FailWrites;
        let mut sink = ArchiveWriter(&mut writer);
        let mut zip = zip::ZipWriter::new(&mut sink);
        let mut written = HashSet::new();
        assert!(add_directory(&mut zip, "dir", None, &mut written).is_err());
        drop(zip);

        let small = base.join("small.bin");
        std::fs::write(&small, b"small").unwrap();
        let small_meta = std::fs::metadata(&small).unwrap();
        let mut writer = FailWrites;
        let mut sink = ArchiveWriter(&mut writer);
        let mut zip = zip::ZipWriter::new(&mut sink);
        let mut written = HashSet::new();
        assert!(
            add_file(
                &mut zip,
                "small.bin",
                &small,
                &Some(small_meta),
                &mut written
            )
            .is_err()
        );
        drop(zip);

        assert!(write_archive(&mut FailWrites, &settings, base, &[], false, &limits).is_err());

        let big = base.join("big.bin");
        let data: Vec<u8> = (0..16_777_216_u32)
            .map(|value| {
                let mixed = value.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (mixed >> 24) as u8
            })
            .collect();
        std::fs::write(&big, data).unwrap();
        let big_meta = std::fs::metadata(&big).unwrap();
        let mut writer = HeaderOnlyWriter::default();
        let mut sink = ArchiveWriter(&mut writer);
        let mut zip = zip::ZipWriter::new(&mut sink);
        let mut written = HashSet::new();
        assert!(add_file(&mut zip, "big.bin", &big, &Some(big_meta), &mut written).is_err());
        drop(zip);

        assert!(
            write_archive(
                &mut FailStartSeek::default(),
                &settings,
                base,
                &[],
                false,
                &limits
            )
            .is_err()
        );
    }

    #[test]
    fn build_reports_writer_failures_mid_archive() {
        let (_dir, settings) = settings();
        let root = &settings.root_dir;
        let limits = limits_for(&settings);
        let dirs = root.join("dirs");
        std::fs::create_dir_all(dirs.join("child")).unwrap();
        let files = root.join("files");
        std::fs::create_dir(&files).unwrap();
        std::fs::write(files.join("plain.txt"), b"x").unwrap();

        assert!(
            write_archive(
                &mut FailWrites,
                &settings,
                root,
                std::slice::from_ref(&dirs),
                true,
                &limits
            )
            .is_err()
        );
        assert!(
            write_archive(
                &mut FailWrites,
                &settings,
                root,
                std::slice::from_ref(&dirs),
                false,
                &limits
            )
            .is_err()
        );
        assert!(
            write_archive(
                &mut FailWrites,
                &settings,
                root,
                std::slice::from_ref(&files),
                false,
                &limits
            )
            .is_err()
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let links = root.join("links");
            std::fs::create_dir(&links).unwrap();
            std::fs::write(root.join("target.bin"), b"target").unwrap();
            symlink(root.join("target.bin"), links.join("link")).unwrap();
            assert!(
                write_archive(
                    &mut FailWrites,
                    &settings,
                    root,
                    std::slice::from_ref(&links),
                    false,
                    &limits
                )
                .is_err()
            );
        }
    }

    #[test]
    fn names_and_dispositions_are_stable() {
        assert!(selection_zip_name().starts_with("xwing-selection-"));
        assert!(selection_zip_name().ends_with(".zip"));
        assert_eq!(
            content_disposition("a b.zip"),
            "attachment; filename*=UTF-8''a%20b.zip"
        );
        assert_eq!(archive_name(Path::new("/a"), Path::new("/a/b/c")), "b/c");
        assert_eq!(
            archive_name(Path::new("/a"), Path::new("/other/b")),
            "other/b"
        );
        assert_eq!(archive_name(Path::new("/a"), Path::new("/a")), "");
        let (_dir, settings) = settings();
        let limits = limits_for(&settings);
        assert_eq!(limits.max_entries, settings.max_chunks);
        assert_eq!(limits.max_bytes, settings.max_upload_bytes);
    }

    #[cfg(unix)]
    #[test]
    fn zip_datetime_handles_supported_and_out_of_range_times() {
        use std::time::{Duration, UNIX_EPOCH};

        assert!(zip_datetime(UNIX_EPOCH).is_none());
        let before = UNIX_EPOCH - Duration::from_secs(100_000_000_000);
        assert!(zip_datetime(before).is_none());
        let later = UNIX_EPOCH + Duration::from_secs(100_000_000_000);
        assert!(zip_datetime(later).is_none());
        let too_far = UNIX_EPOCH + Duration::from_secs(2_100_000_000_000);
        assert!(zip_datetime(too_far).is_none());
        let modern = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        assert!(zip_datetime(modern).is_some());
    }
}
