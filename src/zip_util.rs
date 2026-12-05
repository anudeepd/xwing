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
    let mut zip = zip::ZipWriter::new(&mut temp);
    let mut written = HashSet::new();
    let mut total_bytes = 0_u64;
    let mut entries = 0_usize;

    for root in paths {
        let metadata = std::fs::symlink_metadata(root)
            .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
        let is_link = metadata.file_type().is_symlink();
        let followed = std::fs::metadata(root);
        if metadata.is_dir() && !is_link {
            if include_roots {
                let name = archive_name(base, root);
                if !name.is_empty() {
                    add_directory(&mut zip, &name, &metadata, &mut written)?;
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
                    let metadata = entry.metadata().map_err(|err| {
                        AppError::message(
                            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                            &format!("Could not create that archive: {err}"),
                        )
                    })?;
                    add_directory(&mut zip, &name, &metadata, &mut written)?;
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
                    if !crate::paths::is_within(&settings.root_dir, &target) {
                        continue;
                    }
                    let Ok(target_meta) = std::fs::metadata(&target) else {
                        continue;
                    };
                    if !target_meta.is_file() {
                        continue;
                    }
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
            if !crate::paths::is_within(&settings.root_dir, &target) {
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
    temp.seek(SeekFrom::Start(0))
        .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
    Ok(temp)
}

fn add_directory(
    zip: &mut zip::ZipWriter<&mut std::fs::File>,
    name: &str,
    metadata: &std::fs::Metadata,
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
    zip: &mut zip::ZipWriter<&mut std::fs::File>,
    name: &str,
    path: &Path,
    metadata: &Option<std::fs::Metadata>,
    written: &mut HashSet<String>,
) -> AppResult<()> {
    if !written.insert(name.to_string()) {
        return Ok(());
    }
    let options = metadata.as_ref().map(options_for).unwrap_or_else(|| {
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated)
    });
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

fn options_for(metadata: &std::fs::Metadata) -> SimpleFileOptions {
    let mut options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(metadata.len() >= u32::MAX as u64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        options = options.unix_permissions(metadata.permissions().mode() & 0o7777);
    }
    if let Ok(modified) = metadata.modified()
        && let Some(datetime) = zip_datetime(modified)
    {
        options = options.last_modified_time(datetime);
    }
    options
}

fn zip_datetime(time: SystemTime) -> Option<zip::DateTime> {
    let datetime: chrono::DateTime<chrono::Utc> = time.into();
    use chrono::Datelike;
    use chrono::Timelike;
    zip::DateTime::from_date_and_time(
        u16::try_from(datetime.year()).ok()?,
        u8::try_from(datetime.month()).ok()?,
        u8::try_from(datetime.day()).ok()?,
        u8::try_from(datetime.hour()).ok()?,
        u8::try_from(datetime.minute()).ok()?,
        u8::try_from(datetime.second()).ok()?,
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

    fn names(file: std::fs::File) -> Vec<String> {
        let mut archive = zip::ZipArchive::new(file).unwrap();
        (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().to_string())
            .collect()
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
    fn names_and_dispositions_are_stable() {
        assert!(selection_zip_name().starts_with("xwing-selection-"));
        assert!(selection_zip_name().ends_with(".zip"));
        assert_eq!(
            content_disposition("a b.zip"),
            "attachment; filename*=UTF-8''a%20b.zip"
        );
        assert_eq!(archive_name(Path::new("/a"), Path::new("/a/b/c")), "b/c");
    }

    #[test]
    fn old_and_future_timestamps_do_not_panic() {
        use std::time::{Duration, UNIX_EPOCH};
        assert!(zip_datetime(UNIX_EPOCH).is_none() || zip_datetime(UNIX_EPOCH).is_some());
        let future = UNIX_EPOCH + Duration::from_secs(10_000_000_000);
        let _ = zip_datetime(future);
    }
}
