//! Directory bootstrap, ZIP downloads, file downloads, and the text editor.

#[cfg(all(test, unix))]
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::SystemTime;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use serde::Serialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::auth::RequestMeta;
use crate::error::{AppError, AppResult};
use crate::files::{self, EDITOR_FULL_EDIT_MAX, EDITOR_PREVIEW_BYTES};
use crate::paths::{
    ResolvedPath, is_ignored_path, is_sensitive_path, quote_name, rel_path, url_path,
};
use crate::state::AppState;
use crate::zip_util;

#[derive(Debug, Serialize)]
struct Bootstrap {
    version: u8,
    path: String,
    breadcrumbs: Vec<Breadcrumb>,
    user: UserPayload,
    admin: bool,
    permissions: PermissionsPayload,
    files: Vec<files::FilePayload>,
    upload: UploadPayload,
    #[serde(skip_serializing_if = "Option::is_none")]
    storage: Option<StoragePayload>,
}

#[derive(Debug, Serialize)]
struct Breadcrumb {
    name: String,
    path: String,
}

#[derive(Debug, Serialize)]
struct UserPayload {
    name: String,
    authenticated: bool,
}

#[derive(Debug, Serialize)]
struct PermissionsPayload {
    read: bool,
    write: bool,
    delete: bool,
}

#[derive(Debug, Serialize)]
struct UploadPayload {
    #[serde(rename = "chunkSize")]
    chunk_size: u64,
    #[serde(rename = "parallelDefault")]
    parallel_default: u8,
}

#[derive(Debug, Serialize)]
pub struct StoragePayload {
    files: u64,
    bytes: u64,
    #[serde(rename = "capacityBytes")]
    capacity_bytes: u64,
    #[serde(rename = "availableBytes")]
    available_bytes: u64,
}

pub fn query_has(query: Option<&str>, key: &str) -> bool {
    query
        .unwrap_or("")
        .split('&')
        .any(|pair| pair.split('=').next() == Some(key))
}

pub async fn serve_directory(
    state: &AppState,
    meta: &RequestMeta,
    resolved: &ResolvedPath,
    headers: &HeaderMap,
    method: &Method,
    zip: bool,
) -> AppResult<Response> {
    if zip {
        return serve_directory_zip(state, resolved, method).await;
    }
    let accept = headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let accepted: Vec<String> = accept
        .split(',')
        .map(|part| {
            part.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|part| !part.is_empty())
        .collect();
    let wants_json = accepted
        .iter()
        .any(|value| value == "application/vnd.xwing.directory+json");
    if method == Method::GET
        && !wants_json
        && !accepted
            .iter()
            .any(|value| value == "text/html" || value == "*/*")
    {
        return crate::routes::ops::propfind_response(state, resolved, headers).await;
    }

    let settings = state.settings.clone();
    let path = resolved.path.clone();
    let stale_after = settings
        .session_ttl
        .saturating_mul(2)
        .max(files::DEFAULT_STALE_STAGING);
    let entries = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if test_faults::take_path(&path, test_faults::Fault::Panic) {
            panic!("injected list panic");
        }
        let entries = files::list_dir(&path, stale_after)?;
        Ok::<_, AppError>(
            entries
                .into_iter()
                .filter(|entry| !settings.is_internal_entry(&entry.path))
                .collect::<Vec<_>>(),
        )
    })
    .await??;

    let perms = state.permissions.perms_for(&meta.identity.user);
    let base_url = url_path(&state.settings.root_dir, &resolved.path, true);
    let parts: Vec<&str> = resolved
        .rel
        .trim_matches('/')
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let mut breadcrumbs = vec![Breadcrumb {
        name: "Home".to_string(),
        path: "/".to_string(),
    }];
    let mut cumulative = String::new();
    for part in &parts {
        cumulative.push('/');
        cumulative.push_str(&quote_name(part));
        cumulative.push('/');
        breadcrumbs.push(Breadcrumb {
            name: (*part).to_string(),
            path: cumulative.clone(),
        });
    }
    let files_payload: Vec<files::FilePayload> = entries
        .into_iter()
        .map(|entry| {
            let mut path = format!("{base_url}{}", entry.url_name);
            if entry.is_dir {
                path.push('/');
            }
            files::FilePayload {
                name: entry.name,
                path,
                kind: if entry.is_dir { "directory" } else { "file" },
                size: if entry.is_dir { None } else { Some(entry.size) },
                modified: files::iso_mtime(entry.mtime),
                editable: entry.editable,
            }
        })
        .collect();
    let normalized_path = if resolved.rel == "/" {
        "/".to_string()
    } else {
        format!("/{}", resolved.rel.trim_matches('/'))
    };
    let storage = crate::routes::admin::storage_snapshot(state).map(|snapshot| {
        let storage_bytes = snapshot["bytes"].as_u64().unwrap_or(0);
        let storage_files = snapshot["files"].as_u64().unwrap_or(0);
        let (capacity_bytes, available_bytes) =
            crate::routes::admin::volume_stats(&state.settings.root_dir);
        StoragePayload {
            files: storage_files,
            bytes: storage_bytes,
            capacity_bytes,
            available_bytes,
        }
    });
    let bootstrap = Bootstrap {
        version: 1,
        path: normalized_path,
        breadcrumbs,
        user: UserPayload {
            name: meta.identity.user.clone(),
            authenticated: meta.identity.authenticated,
        },
        admin: state.settings.is_admin_user(&meta.identity.user),
        permissions: PermissionsPayload {
            read: perms.read,
            write: perms.write,
            delete: perms.delete,
        },
        files: files_payload,
        upload: UploadPayload {
            chunk_size: state.settings.max_chunk_bytes,
            parallel_default: state.settings.upload_concurrency as u8,
        },
        storage,
    };

    let mut response = if wants_json {
        let body = serde_json::to_vec(&bootstrap).expect("directory bootstrap serializes");
        let mut response = Response::new(Body::from(body));
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.xwing.directory+json"),
        );
        response
    } else {
        let html = crate::templates::render_index(
            &state.templates,
            &bootstrap,
            &if resolved.rel == "/" {
                "/".to_string()
            } else {
                format!("{}/", resolved.rel)
            },
            &meta.identity.user,
            meta.csp_nonce.as_deref().unwrap_or(""),
            state.settings.auth_idle_timeout,
        )?;
        Html(html).into_response()
    };
    response
        .headers_mut()
        .insert(header::VARY, "Accept".parse().expect("valid"));
    if method == Method::HEAD {
        *response.body_mut() = Body::empty();
    }
    Ok(response)
}

async fn serve_directory_zip(
    state: &AppState,
    resolved: &ResolvedPath,
    method: &Method,
) -> AppResult<Response> {
    let permit = state.zip_slots.clone().acquire_owned().await.map_err(|_| {
        AppError::message(StatusCode::SERVICE_UNAVAILABLE, "Server is shutting down")
    })?;
    let settings = state.settings.clone();
    let dir = resolved.path.clone();
    let limits = zip_util::limits_for(&settings);
    let file = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if test_faults::take_path(&dir, test_faults::Fault::Panic) {
            panic!("injected zip panic");
        }
        zip_util::build_dir_zip(&settings, &dir, &limits)
    })
    .await??;
    state
        .metrics
        .zip_builds
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    zip_response(
        file,
        permit,
        &zip_download_name(&resolved.path),
        method == Method::HEAD,
    )
}

fn zip_download_name(path: &Path) -> String {
    format!(
        "{}.zip",
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "archive".to_string())
    )
}

pub fn zip_response(
    file: std::fs::File,
    permit: tokio::sync::OwnedSemaphorePermit,
    filename: &str,
    head: bool,
) -> AppResult<Response> {
    let length = archive_length(&file)
        .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?;
    let mut response = Response::new(Body::empty());
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        zip_util::content_disposition(filename)
            .parse()
            .expect("valid content disposition"),
    );
    if head {
        drop(permit);
        return Ok(response);
    }
    let reader = ReaderStream::new(tokio::fs::File::from_std(file));
    let body_stream = stream::unfold((Some(reader), permit), |(reader, permit)| async move {
        let mut reader = reader?;
        match reader.next().await {
            Some(Ok(bytes)) => Some((Ok::<Bytes, std::io::Error>(bytes), (Some(reader), permit))),
            Some(Err(err)) => Some((Err(err), (None, permit))),
            None => None,
        }
    });
    *response.body_mut() = Body::from_stream(body_stream);
    Ok(response)
}

pub async fn serve_file(
    state: &AppState,
    meta: &RequestMeta,
    resolved: &ResolvedPath,
    headers: &HeaderMap,
    method: &Method,
    sendfile_slot: Option<&std::sync::Arc<crate::sendfile::SendfileSlot>>,
) -> AppResult<Response> {
    if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    if is_ignored_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::not_found("Not found"));
    }
    let file = tokio::fs::File::open(&resolved.path).await.map_err(|err| {
        AppError::from_io(&err, "Could not open that file").with_fs_hint(|| {
            crate::permissions::read_context(&state.settings.root_dir, &resolved.path)
        })
    })?;
    let metadata = metadata_for(&resolved.path, &file).await.map_err(|err| {
        AppError::from_io(&err, "Could not open that file").with_fs_hint(|| {
            crate::permissions::read_context(&state.settings.root_dir, &resolved.path)
        })
    })?;
    if !metadata.is_file() {
        return Err(AppError::not_found("Not found"));
    }
    let length = metadata.len();
    let modified = modified_for(&resolved.path, &metadata);
    let mime = mime_guess::from_path(&resolved.path).first_or_octet_stream();
    let content_type = mime.to_string();
    let etag = etag_for(length, modified);
    let last_modified = modified.map(httpdate::fmt_http_date);

    let mut status = StatusCode::OK;
    let mut content_length = length;
    let mut content_range = None;

    if conditional_not_modified(headers, &etag, modified) {
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        response
            .headers_mut()
            .insert(header::ETAG, etag.parse().expect("valid etag"));
        response
            .headers_mut()
            .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        if let Some(last_modified) = last_modified {
            response.headers_mut().insert(
                header::LAST_MODIFIED,
                last_modified.parse().expect("valid date"),
            );
        }
        return Ok(response);
    }

    let range = if length > 0 {
        parse_range(headers, &etag, modified, length)
    } else {
        RangeResult::Full
    };
    let range = match range {
        RangeResult::Unsatisfiable => {
            let mut response = Response::new(Body::empty());
            *response.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
            response.headers_mut().insert(
                header::CONTENT_RANGE,
                format!("bytes */{length}").parse().expect("valid range"),
            );
            response
                .headers_mut()
                .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            return Ok(response);
        }
        RangeResult::Range(start, end) => {
            status = StatusCode::PARTIAL_CONTENT;
            content_length = end - start + 1;
            content_range = Some(format!("bytes {start}-{end}/{length}"));
            Some((start, end))
        }
        RangeResult::Full => None,
    };

    let mut response = Response::new(Body::empty());
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        content_type.parse().expect("valid content type"),
    );
    response
        .headers_mut()
        .insert(header::CONTENT_LENGTH, HeaderValue::from(content_length));
    response
        .headers_mut()
        .insert(header::ETAG, etag.parse().expect("valid etag"));
    response
        .headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Some(range) = content_range {
        response
            .headers_mut()
            .insert(header::CONTENT_RANGE, range.parse().expect("valid range"));
    }
    if let Some(last_modified) = last_modified {
        response.headers_mut().insert(
            header::LAST_MODIFIED,
            last_modified.parse().expect("valid date"),
        );
    }
    if is_active_content(&content_type) {
        response.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            crate::routes::ops::USER_FILE_SANDBOX_CSP
                .parse()
                .expect("valid CSP"),
        );
    }

    if method == Method::GET {
        let rooted = rel_path(&state.settings.root_dir, &resolved.path);
        crate::routes::ops::semantic_audit(state, meta, "download", &rooted, None, status.as_u16())
            .await;
    }

    if method == Method::HEAD {
        if content_length >= 64 * 1024 {
            // GET takes the identity sendfile path for this size; keep HEAD's
            // headers in agreement instead of advertising gzip.
            response
                .extensions_mut()
                .insert(crate::sendfile::SendfileMark);
        }
        *response.body_mut() = Body::empty();
        return Ok(response);
    }
    let mut file = file;
    if content_length >= 64 * 1024
        && let Some(slot) = sendfile_slot
    {
        let (offset, length) = match range {
            Some((start, end)) => (start, end - start + 1),
            None => (0, length),
        };
        let std_file = file.into_std().await;
        let fallback = clone_file(&resolved.path, &std_file)
            .ok()
            .map(tokio::fs::File::from_std);
        if let Some(body) = slot.arm(std::sync::Arc::new(std_file), offset, length) {
            *response.body_mut() = Body::new(body);
            response
                .extensions_mut()
                .insert(crate::sendfile::SendfileMark);
            return Ok(response);
        }
        let Some(fallback) = fallback else {
            return Err(AppError::message(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not open that file",
            ));
        };
        file = fallback;
    }
    let reader: Box<dyn tokio::io::AsyncRead + Send + Unpin> = if let Some((start, end)) = range {
        seek_to(&resolved.path, &mut file, start)
            .await
            .map_err(|err| AppError::from_io(&err, "Could not open that file"))?;
        Box::new(file.take(end - start + 1))
    } else {
        Box::new(file)
    };
    *response.body_mut() = Body::from_stream(ReaderStream::with_capacity(reader, 64 * 1024));
    Ok(response)
}

pub async fn serve_editor(
    state: &AppState,
    meta: &RequestMeta,
    resolved: &ResolvedPath,
    method: &Method,
) -> AppResult<Response> {
    if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    let path = resolved.path.clone();
    let root = state.settings.root_dir.clone();
    let (content, truncated, total_size, preview_bytes) = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if test_faults::take_path(&path, test_faults::Fault::Panic) {
            panic!("injected editor panic");
        }
        let metadata = std::fs::metadata(&path).map_err(|err| {
            AppError::from_io(&err, "Could not open that file")
                .with_fs_hint(|| crate::permissions::read_context(&root, &path))
        })?;
        let total = metadata.len();
        if total <= EDITOR_FULL_EDIT_MAX {
            let bytes = std::fs::read(&path)
                .map_err(|err| AppError::from_io(&err, "Could not open that file"))?;
            Ok::<_, AppError>((
                String::from_utf8_lossy(&bytes).into_owned(),
                false,
                total,
                total,
            ))
        } else {
            let mut file = std::fs::File::open(&path)
                .map_err(|err| AppError::from_io(&err, "Could not open that file"))?;
            let mut head = vec![0_u8; usize::try_from(EDITOR_PREVIEW_BYTES).unwrap_or(1024 * 1024)];
            let read = read_preview(&path, &mut file, &mut head)
                .map_err(|err| AppError::from_io(&err, "Could not open that file"))?;
            head.truncate(read);
            Ok::<_, AppError>((
                String::from_utf8_lossy(&head).into_owned(),
                true,
                total,
                read as u64,
            ))
        }
    })
    .await??;

    let perms = state.permissions.perms_for(&meta.identity.user);
    let file_url_path = url_path(&state.settings.root_dir, &resolved.path, false);
    let directory_url = url_path(
        &state.settings.root_dir,
        resolved.path.parent().unwrap_or(&state.settings.root_dir),
        true,
    );
    let extension = resolved
        .path
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let bootstrap = json!({
        "path": file_url_path,
        "directory": directory_url,
        "filename": resolved.path.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default(),
        "displayPath": resolved.rel,
        "extension": extension,
        "content": content,
        "truncated": truncated,
        "totalSize": total_size,
        "previewBytes": preview_bytes,
        "user": {
            "name": meta.identity.user,
            "authenticated": meta.identity.authenticated,
        },
        "canWrite": perms.write,
        "maxChunkBytes": state.settings.max_chunk_bytes,
        "cspNonce": meta.csp_nonce.clone().unwrap_or_default(),
        "authIdleTimeout": state.settings.auth_idle_timeout,
    });
    let html = crate::templates::render_editor(
        &state.templates,
        &bootstrap,
        &resolved.rel,
        &file_url_path,
        resolved
            .path
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default()
            .as_ref(),
        &extension,
        perms.write,
        meta.csp_nonce.as_deref().unwrap_or(""),
        state.settings.auth_idle_timeout,
    )?;
    let mut response = Html(html).into_response();
    if method == Method::HEAD {
        *response.body_mut() = Body::empty();
    }
    Ok(response)
}

fn archive_length(file: &std::fs::File) -> std::io::Result<u64> {
    #[cfg(all(test, unix))]
    if test_faults::take_fd(file.as_raw_fd(), test_faults::Fault::ZipMetadata) {
        return Err(std::io::Error::other("injected archive metadata failure"));
    }
    file.metadata().map(|metadata| metadata.len())
}

async fn metadata_for(_path: &Path, file: &tokio::fs::File) -> std::io::Result<std::fs::Metadata> {
    #[cfg(test)]
    if test_faults::take_path(_path, test_faults::Fault::Metadata) {
        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
    }
    file.metadata().await
}

fn modified_for(_path: &Path, metadata: &std::fs::Metadata) -> Option<SystemTime> {
    #[cfg(test)]
    if test_faults::take_path(_path, test_faults::Fault::Modified) {
        return None;
    }
    metadata.modified().ok()
}

async fn seek_to(_path: &Path, file: &mut tokio::fs::File, start: u64) -> std::io::Result<u64> {
    #[cfg(test)]
    if test_faults::take_path(_path, test_faults::Fault::Seek) {
        return Err(std::io::Error::other("injected seek failure"));
    }
    file.seek(std::io::SeekFrom::Start(start)).await
}

fn clone_file(_path: &Path, file: &std::fs::File) -> std::io::Result<std::fs::File> {
    #[cfg(test)]
    if test_faults::take_path(_path, test_faults::Fault::Clone) {
        return Err(std::io::Error::other("injected clone failure"));
    }
    file.try_clone()
}

fn read_preview(_path: &Path, file: &mut std::fs::File, head: &mut [u8]) -> std::io::Result<usize> {
    #[cfg(test)]
    if test_faults::take_path(_path, test_faults::Fault::EditorRead) {
        return Err(std::io::Error::other("injected preview read failure"));
    }
    use std::io::Read;
    file.read(head)
}

#[cfg(test)]
mod test_faults {
    #![allow(dead_code)]
    use std::path::{Path, PathBuf};

    use parking_lot::Mutex;

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub enum Fault {
        Metadata,
        Modified,
        Seek,
        Clone,
        ZipMetadata,
        EditorRead,
        Panic,
    }

    struct State {
        paths: Vec<(PathBuf, Fault)>,
        fds: Vec<(i32, Fault)>,
    }

    static STATE: Mutex<State> = Mutex::new(State {
        paths: Vec::new(),
        fds: Vec::new(),
    });

    pub fn arm_path(path: &Path, fault: Fault) {
        STATE.lock().paths.push((path.to_path_buf(), fault));
    }

    pub fn arm_fd(fd: i32, fault: Fault) {
        STATE.lock().fds.push((fd, fault));
    }

    pub fn take_path(path: &Path, fault: Fault) -> bool {
        let mut state = STATE.lock();
        if let Some(index) = state
            .paths
            .iter()
            .position(|(candidate, armed)| (candidate.as_path(), *armed) == (path, fault))
        {
            state.paths.remove(index);
            return true;
        }
        false
    }

    pub fn take_fd(fd: i32, fault: Fault) -> bool {
        let mut state = STATE.lock();
        if let Some(index) = state
            .fds
            .iter()
            .position(|(candidate, armed)| (*candidate, *armed) == (fd, fault))
        {
            state.fds.remove(index);
            return true;
        }
        false
    }
}

fn etag_for(length: u64, modified: Option<std::time::SystemTime>) -> String {
    let nanos = modified
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("\"{length:x}-{nanos:x}\"")
}

fn conditional_not_modified(
    headers: &HeaderMap,
    etag: &str,
    modified: Option<std::time::SystemTime>,
) -> bool {
    if let Some(condition) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    {
        for candidate in condition.split(',') {
            let candidate = candidate.trim();
            if candidate == "*" || candidate.trim_start_matches("W/") == etag {
                return true;
            }
        }
        return false;
    }
    if let Some(since) = headers
        .get(header::IF_MODIFIED_SINCE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| httpdate::parse_http_date(value).ok())
        && let Some(modified) = modified
    {
        return modified.duration_since(since).unwrap_or_default().as_secs() < 1;
    }
    false
}

#[derive(Debug, PartialEq, Eq)]
enum RangeResult {
    Full,
    Range(u64, u64),
    Unsatisfiable,
}

fn parse_range(
    headers: &HeaderMap,
    etag: &str,
    modified: Option<std::time::SystemTime>,
    length: u64,
) -> RangeResult {
    if let Some(if_range) = headers.get(header::IF_RANGE).and_then(|v| v.to_str().ok()) {
        let matches_etag = if_range.trim().trim_start_matches("W/") == etag;
        let matches_date = if !matches_etag {
            httpdate::parse_http_date(if_range.trim())
                .ok()
                .zip(modified)
                .map(|(date, modified)| modified <= date)
                .unwrap_or(false)
        } else {
            true
        };
        if !matches_etag && !matches_date {
            return RangeResult::Full;
        }
    }
    let Some(raw) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) else {
        return RangeResult::Full;
    };
    let raw = raw.trim();
    let Some(value) = raw.strip_prefix("bytes=") else {
        return RangeResult::Full;
    };
    if value.contains(',') {
        // Multiple ranges are legal to ignore; a single stream is what every
        // WebDAV and browser download path expects.
        return RangeResult::Full;
    }
    let Some((start_raw, end_raw)) = value.split_once('-') else {
        return RangeResult::Full;
    };
    let (start, end) = if start_raw.trim().is_empty() {
        let Ok(suffix) = end_raw.trim().parse::<u64>() else {
            return RangeResult::Full;
        };
        if suffix == 0 {
            return RangeResult::Unsatisfiable;
        }
        let start = length.saturating_sub(suffix);
        (start, length - 1)
    } else {
        let Ok(start) = start_raw.trim().parse::<u64>() else {
            return RangeResult::Full;
        };
        if start >= length {
            return RangeResult::Unsatisfiable;
        }
        let end = if end_raw.trim().is_empty() {
            length - 1
        } else {
            let Ok(end) = end_raw.trim().parse::<u64>() else {
                return RangeResult::Full;
            };
            end.min(length - 1)
        };
        if end < start {
            return RangeResult::Unsatisfiable;
        }
        (start, end)
    };
    RangeResult::Range(start, end)
}

fn is_active_content(content_type: &str) -> bool {
    matches!(
        content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "text/html"
            | "application/xhtml+xml"
            | "image/svg+xml"
            | "text/xml"
            | "application/xml"
            | "text/javascript"
            | "application/javascript"
            | "text/xsl"
            | "application/xslt+xml"
    )
}

#[cfg(test)]
pub fn sandbox_content() -> &'static str {
    crate::routes::ops::USER_FILE_SANDBOX_CSP
}

pub fn is_editor_path(resolved: &ResolvedPath) -> bool {
    files::is_editable(&resolved.path)
}

#[cfg(test)]
pub fn parent_url(state: &AppState, resolved: &ResolvedPath) -> String {
    url_path(
        &state.settings.root_dir,
        resolved.path.parent().unwrap_or(&state.settings.root_dir),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, UNIX_EPOCH};

    use axum::body::to_bytes;
    use axum::http::HeaderName;
    #[cfg(unix)]
    use http_body_util::BodyExt;
    use serde_json::Value;
    use tempfile::TempDir;

    use crate::auth::Identity;
    use crate::config::{Settings, UserPerms};
    use crate::paths::resolve;
    use crate::sendfile::SendfileMark;
    #[cfg(unix)]
    use crate::sendfile::SendfileSlot;

    struct Fixture {
        _dir: TempDir,
        root: PathBuf,
        state: AppState,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.validate().unwrap();
        let root = settings.root_dir.clone();
        let state = AppState::new(settings).unwrap();
        Fixture {
            _dir: dir,
            root,
            state,
        }
    }

    fn meta() -> RequestMeta {
        meta_with_nonce(None)
    }

    fn meta_with_nonce(nonce: Option<&str>) -> RequestMeta {
        RequestMeta::new(
            Identity {
                user: "alice".to_string(),
                authenticated: true,
                trusted_header: false,
                perms: UserPerms::default(),
            },
            None,
            nonce.map(str::to_string),
            "test-request".to_string(),
        )
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        map
    }

    fn raw_header(name: &'static str, value: &[u8]) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_bytes(value).unwrap(),
        );
        map
    }

    fn resolve_path(state: &AppState, raw: &str) -> ResolvedPath {
        resolve(&state.settings, raw, true).unwrap()
    }

    fn direct(root: &std::path::Path, name: &str) -> ResolvedPath {
        ResolvedPath {
            path: root.join(name),
            rel: format!("/{name}"),
        }
    }

    async fn body_bytes(response: Response) -> Bytes {
        to_bytes(response.into_body(), usize::MAX).await.unwrap()
    }

    async fn body_text(response: Response) -> String {
        String::from_utf8_lossy(&body_bytes(response).await).into_owned()
    }

    async fn json_body(response: Response) -> Value {
        serde_json::from_slice(&body_bytes(response).await).unwrap()
    }

    fn content_length(response: &Response) -> u64 {
        response
            .headers()
            .get(header::CONTENT_LENGTH)
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap()
    }

    #[cfg(unix)]
    fn set_mode(path: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn sparse_file(path: &std::path::Path, length: u64) {
        let file = std::fs::File::create(path).unwrap();
        file.set_len(length).unwrap();
    }

    #[test]
    fn query_has_matches_only_bare_keys() {
        assert!(!query_has(None, "zip"));
        assert!(!query_has(Some(""), "zip"));
        assert!(query_has(Some("zip"), "zip"));
        assert!(query_has(Some("a=1&zip&b=2"), "zip"));
        assert!(query_has(Some("zip=1"), "zip"));
        assert!(!query_has(Some("zipper"), "zip"));
        assert!(!query_has(Some("zipx=1"), "zip"));
    }

    #[test]
    fn helpers_cover_urls_names_and_etags() {
        let fx = fixture();
        std::fs::create_dir(fx.root.join("sub")).unwrap();
        std::fs::write(fx.root.join("sub/a.txt"), b"text").unwrap();
        std::fs::write(fx.root.join("image.png"), b"png").unwrap();
        let root = ResolvedPath {
            path: PathBuf::from("/"),
            rel: "/".to_string(),
        };
        assert_eq!(parent_url(&fx.state, &root), "/");
        let file = resolve_path(&fx.state, "/sub/a.txt");
        assert_eq!(parent_url(&fx.state, &file), "/sub/");
        assert!(is_editor_path(&file));
        assert!(!is_editor_path(&resolve_path(&fx.state, "/image.png")));
        assert_eq!(sandbox_content(), crate::routes::ops::USER_FILE_SANDBOX_CSP);
        assert_eq!(zip_download_name(Path::new("/")), "archive.zip");
        assert_eq!(zip_download_name(Path::new("/srv/sub")), "sub.zip");
        assert_eq!(etag_for(0, None), "\"0-0\"");
        assert_eq!(etag_for(255, Some(UNIX_EPOCH)), "\"ff-0\"");
        assert_eq!(
            etag_for(1, Some(UNIX_EPOCH + Duration::from_secs(5))),
            "\"1-12a05f200\""
        );
    }

    #[tokio::test]
    async fn directory_json_payload_lists_entries_and_breadcrumbs() {
        let fx = fixture();
        fx.state
            .storage_refreshing
            .store(true, std::sync::atomic::Ordering::Relaxed);
        std::fs::create_dir(fx.root.join("sub")).unwrap();
        std::fs::create_dir(fx.root.join("sub/deep")).unwrap();
        std::fs::write(fx.root.join("sub/a.txt"), b"hello").unwrap();
        std::fs::write(fx.root.join("root.txt"), b"abc").unwrap();
        std::fs::create_dir(fx.root.join(".xwing-trash")).unwrap();
        let accept = "application/vnd.xwing.directory+json";
        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("accept", accept)]),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            accept
        );
        assert_eq!(response.headers().get(header::VARY).unwrap(), "Accept");
        let value = json_body(response).await;
        assert_eq!(value["version"], 1);
        assert_eq!(value["path"], "/");
        assert_eq!(value["breadcrumbs"].as_array().unwrap().len(), 1);
        assert_eq!(value["breadcrumbs"][0]["name"], "Home");
        assert_eq!(value["user"]["name"], "alice");
        assert_eq!(value["user"]["authenticated"], true);
        assert_eq!(value["admin"], false);
        assert_eq!(value["permissions"]["read"], true);
        assert_eq!(value["permissions"]["write"], false);
        assert_eq!(value["permissions"]["delete"], false);
        assert_eq!(
            value["upload"]["chunkSize"],
            fx.state.settings.max_chunk_bytes
        );
        assert!(value.get("storage").is_none());
        let files = value["files"].as_array().unwrap();
        let sub = files.iter().find(|file| file["name"] == "sub").unwrap();
        assert_eq!(sub["kind"], "directory");
        assert_eq!(sub["path"], "/sub/");
        assert!(sub["size"].is_null());
        let root_txt = files
            .iter()
            .find(|file| file["name"] == "root.txt")
            .unwrap();
        assert_eq!(root_txt["kind"], "file");
        assert_eq!(root_txt["path"], "/root.txt");
        assert_eq!(root_txt["size"], 3);
        assert!(root_txt["modified"].is_string());
        assert!(root_txt["editable"].is_boolean());
        assert!(files.iter().all(|file| file["name"] != ".xwing-trash"));

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/sub"),
            &headers(&[("accept", accept)]),
            &Method::HEAD,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_bytes(response).await.is_empty());

        *fx.state.storage_cache.lock() =
            Some((std::time::Instant::now(), json!({"files": 4, "bytes": 12})));
        let value = json_body(
            serve_directory(
                &fx.state,
                &meta(),
                &resolve_path(&fx.state, "/sub"),
                &headers(&[("accept", accept)]),
                &Method::GET,
                false,
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(value["path"], "/sub");
        assert_eq!(value["storage"]["files"], 4);
        assert_eq!(value["storage"]["bytes"], 12);
        assert!(value["storage"]["capacityBytes"].is_u64());
        assert!(value["storage"]["availableBytes"].is_u64());
        assert_eq!(value["breadcrumbs"].as_array().unwrap().len(), 2);
        assert_eq!(value["breadcrumbs"][1]["name"], "sub");
        assert_eq!(value["breadcrumbs"][1]["path"], "/sub/");
        let files = value["files"].as_array().unwrap();
        let deep = files.iter().find(|file| file["name"] == "deep").unwrap();
        assert_eq!(deep["path"], "/sub/deep/");
        let text = files.iter().find(|file| file["name"] == "a.txt").unwrap();
        assert_eq!(text["path"], "/sub/a.txt");
        assert_eq!(text["editable"], true);
    }

    #[tokio::test]
    async fn directory_html_negotiates_accept_and_method() {
        let fx = fixture();
        std::fs::create_dir(fx.root.join("sub")).unwrap();
        std::fs::write(fx.root.join("sub/a.txt"), b"hello").unwrap();
        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("accept", "text/html;q=0.9, application/json")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        let html = body_text(response).await;
        assert!(html.contains("alice"));
        assert!(html.contains("xwing-bootstrap"));

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/sub"),
            &headers(&[("accept", "TEXT/HTML")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert!(body_text(response).await.contains("/sub/"));

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("accept", "*/*")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("accept", "text/html")]),
            &Method::POST,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!body_text(response).await.is_empty());

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("accept", "text/html")]),
            &Method::HEAD,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_bytes(response).await.is_empty());
    }

    #[tokio::test]
    async fn directory_falls_back_to_propfind_without_html_or_json_accept() {
        let fx = fixture();
        std::fs::write(fx.root.join("note.txt"), b"note").unwrap();
        let resolved = resolve_path(&fx.state, "/");
        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::MULTI_STATUS);
        assert!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("application/xml")
        );
        assert!(body_text(response).await.contains("multistatus"));

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("accept", "application/json")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::MULTI_STATUS);

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolved,
            &raw_header("accept", b"\xff"),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::MULTI_STATUS);

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("accept", "")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::MULTI_STATUS);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn directory_reports_listing_failures() {
        let fx = fixture();
        let locked = fx.root.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("a.txt"), b"x").unwrap();
        set_mode(&locked, 0o000);
        let resolved = direct(&fx.root, "locked");
        let err = serve_directory(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("accept", "application/vnd.xwing.directory+json")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap_err();
        set_mode(&locked, 0o755);
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.detail_text(), "Permission denied");

        let missing = direct(&fx.root, "missing");
        let err = serve_directory(
            &fx.state,
            &meta(),
            &missing,
            &headers(&[("accept", "application/vnd.xwing.directory+json")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.detail_text(), "File or folder no longer exists");
    }

    #[tokio::test]
    async fn directory_zip_streams_get_and_head() {
        let fx = fixture();
        std::fs::create_dir(fx.root.join("sub")).unwrap();
        std::fs::create_dir(fx.root.join("sub/deep")).unwrap();
        std::fs::write(fx.root.join("sub/a.txt"), b"hello").unwrap();
        std::fs::write(fx.root.join("sub/deep/b.txt"), b"bye").unwrap();
        let resolved = resolve_path(&fx.state, "/sub");
        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            true,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/zip"
        );
        assert!(
            response
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("sub.zip")
        );
        let archived = body_bytes(response).await;
        assert!(archived.starts_with(b"PK"));

        let response = serve_directory(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::HEAD,
            true,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(content_length(&response) > 0);
        assert!(body_bytes(response).await.is_empty());
        assert_eq!(fx.state.metrics.snapshot(0)["zip_builds"], 2);
    }

    #[tokio::test]
    async fn directory_zip_reports_build_and_shutdown_failures() {
        let fx = fixture();
        let missing = direct(&fx.root, "missing");
        let err = serve_directory(
            &fx.state,
            &meta(),
            &missing,
            &HeaderMap::new(),
            &Method::GET,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);

        fx.state.zip_slots.close();
        let root = ResolvedPath {
            path: fx.root.clone(),
            rel: "/".to_string(),
        };
        let err = serve_directory(
            &fx.state,
            &meta(),
            &root,
            &HeaderMap::new(),
            &Method::GET,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(err.detail_text(), "Server is shutting down");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn zip_response_reports_metadata_and_stream_failures() {
        let fx = fixture();
        std::fs::write(fx.root.join("note.txt"), b"note").unwrap();
        let path = fx.root.join("note.txt");
        let file = std::fs::File::open(&path).unwrap();
        test_faults::arm_fd(file.as_raw_fd(), test_faults::Fault::ZipMetadata);
        let permit = fx.state.zip_slots.clone().acquire_owned().await.unwrap();
        let err = zip_response(file, permit, "note.zip", false).unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "The file operation failed");

        let payload = fx.root.join("payload");
        std::fs::create_dir(&payload).unwrap();
        let directory = std::fs::File::open(&payload).unwrap();
        let permit = fx.state.zip_slots.clone().acquire_owned().await.unwrap();
        let response = zip_response(directory, permit, "payload.zip", false).unwrap();
        let mut body = response.into_body();
        assert!(body.frame().await.unwrap().is_err());
        assert!(body.frame().await.is_none());
    }

    #[tokio::test]
    async fn file_rejects_sensitive_and_ignored_paths() {
        let fx = fixture();
        std::fs::write(fx.root.join(".env"), b"secret").unwrap();
        std::fs::write(fx.root.join(".DS_Store"), b"junk").unwrap();
        let sensitive = direct(&fx.root, ".env");
        let err = serve_file(
            &fx.state,
            &meta(),
            &sensitive,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.detail_text(), "Forbidden: sensitive file");
        let err = serve_editor(&fx.state, &meta(), &sensitive, &Method::GET)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.detail_text(), "Forbidden: sensitive file");

        let ignored = direct(&fx.root, ".DS_Store");
        let err = serve_file(
            &fx.state,
            &meta(),
            &ignored,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.detail_text(), "Not found");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_reports_open_metadata_and_nonfile_failures() {
        let fx = fixture();
        let missing = direct(&fx.root, "missing.txt");
        let err = serve_file(
            &fx.state,
            &meta(),
            &missing,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.detail_text(), "File or folder no longer exists");
        assert!(err.technical.is_some());

        let locked = fx.root.join("locked.txt");
        std::fs::write(&locked, b"locked").unwrap();
        set_mode(&locked, 0o000);
        let err = serve_file(
            &fx.state,
            &meta(),
            &direct(&fx.root, "locked.txt"),
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        set_mode(&locked, 0o644);
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.detail_text(), "Permission denied");
        assert!(err.technical.is_some());

        std::fs::create_dir(fx.root.join("folder")).unwrap();
        let err = serve_file(
            &fx.state,
            &meta(),
            &direct(&fx.root, "folder"),
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.detail_text(), "Not found");

        #[cfg(unix)]
        std::os::unix::fs::symlink("/missing-target", fx.root.join("broken")).unwrap();
        let err = serve_file(
            &fx.state,
            &meta(),
            &direct(&fx.root, "broken"),
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);

        let path = fx.root.join("note.txt");
        std::fs::write(&path, b"note").unwrap();
        test_faults::arm_path(&path, test_faults::Fault::Metadata);
        let err = serve_file(
            &fx.state,
            &meta(),
            &direct(&fx.root, "note.txt"),
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.detail_text(), "Permission denied");
        assert!(err.technical.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_serves_full_and_range_content() {
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_writer(std::io::sink)
                .finish(),
        );
        tracing::callsite::rebuild_interest_cache();
        let fx = fixture();
        std::fs::write(fx.root.join("data.txt"), b"abcdefghij").unwrap();
        std::fs::write(fx.root.join("empty.txt"), b"").unwrap();
        let empty = serve_file(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/empty.txt"),
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(empty.status(), StatusCode::OK);
        assert_eq!(content_length(&empty), 0);
        assert!(body_bytes(empty).await.is_empty());
        #[cfg(unix)]
        std::os::unix::fs::symlink("data.txt", fx.root.join("link.txt")).unwrap();
        let resolved = resolve_path(&fx.state, "/data.txt");
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(content_length(&response), 10);
        assert_eq!(
            response.headers().get(header::ACCEPT_RANGES).unwrap(),
            "bytes"
        );
        assert_eq!(
            response
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );
        assert!(response.headers().get(header::ETAG).is_some());
        assert!(response.headers().get(header::LAST_MODIFIED).is_some());
        assert!(response.headers().get(header::CONTENT_RANGE).is_none());
        assert!(
            response
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .is_none()
        );
        assert_eq!(body_text(response).await, "abcdefghij");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::HEAD,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.extensions().get::<SendfileMark>().is_none());
        assert!(body_bytes(response).await.is_empty());

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/link.txt"),
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(body_text(response).await, "abcdefghij");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("range", "bytes=2-5")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 2-5/10"
        );
        assert_eq!(content_length(&response), 4);
        assert_eq!(body_text(response).await, "cdef");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("range", "bytes=-3")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            response.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 7-9/10"
        );
        assert_eq!(body_text(response).await, "hij");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("range", "bytes=5-")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(body_text(response).await, "fghij");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("range", "bytes=5-100")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            response.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 5-9/10"
        );

        for unsatisfiable in ["bytes=10-", "bytes=6-5", "bytes=-0", "bytes=999-1000"] {
            let response = serve_file(
                &fx.state,
                &meta(),
                &resolved,
                &headers(&[("range", unsatisfiable)]),
                &Method::GET,
                None,
            )
            .await
            .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::RANGE_NOT_SATISFIABLE,
                "{unsatisfiable}"
            );
            assert_eq!(
                response.headers().get(header::CONTENT_RANGE).unwrap(),
                "bytes */10"
            );
            assert!(body_bytes(response).await.is_empty());
        }

        for malformed in [
            "bytes=abc",
            "bytes=abc-def",
            "bytes=0-abc",
            "bytes=0-1,3-4",
            "bytes=0",
            "octets=0-1",
            "bytes=-abc",
        ] {
            let response = serve_file(
                &fx.state,
                &meta(),
                &resolved,
                &headers(&[("range", malformed)]),
                &Method::GET,
                None,
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{malformed}");
            assert_eq!(body_text(response).await, "abcdefghij");
        }
    }

    #[tokio::test]
    async fn file_honours_if_range_and_conditionals() {
        let fx = fixture();
        let path = fx.root.join("data.txt");
        std::fs::write(&path, b"abcdefghij").unwrap();
        let resolved = resolve_path(&fx.state, "/data.txt");
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        let etag = response
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        let future = httpdate::fmt_http_date(modified + Duration::from_secs(60));
        let past = httpdate::fmt_http_date(modified - Duration::from_secs(60));
        let weak = format!("W/{etag}");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-range", &etag), ("range", "bytes=2-3")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(body_text(response).await, "cd");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-range", &weak), ("range", "bytes=2-3")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-range", &future), ("range", "bytes=2-3")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-range", &past), ("range", "bytes=2-3")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(body_text(response).await, "abcdefghij");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-range", "junk"), ("range", "bytes=2-3")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-none-match", "*")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert!(response.headers().get(header::LAST_MODIFIED).is_some());
        assert_eq!(
            response.headers().get(header::ACCEPT_RANGES).unwrap(),
            "bytes"
        );
        assert!(body_bytes(response).await.is_empty());

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-none-match", &etag)]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-none-match", &weak)]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

        let listed = format!("\"other\", {etag}");
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-none-match", &listed)]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-none-match", "\"other\"")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-none-match", "not valid")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let ims = httpdate::fmt_http_date(modified);
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-modified-since", &ims)]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-modified-since", &past)]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-modified-since", "not a date")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn file_omits_last_modified_when_metadata_has_no_mtime() {
        let fx = fixture();
        let path = fx.root.join("note.txt");
        std::fs::write(&path, b"note").unwrap();
        let resolved = resolve_path(&fx.state, "/note.txt");
        test_faults::arm_path(&path, test_faults::Fault::Modified);
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("if-none-match", "*")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert!(response.headers().get(header::LAST_MODIFIED).is_none());

        test_faults::arm_path(&path, test_faults::Fault::Modified);
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(header::LAST_MODIFIED).is_none());
        assert_eq!(body_text(response).await, "note");
    }

    #[tokio::test]
    async fn file_head_and_active_content() {
        let fx = fixture();
        std::fs::write(fx.root.join("page.html"), b"<html>ok</html>").unwrap();
        std::fs::write(fx.root.join("note.txt"), b"note").unwrap();
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/page.html"),
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .unwrap(),
            sandbox_content()
        );
        assert_eq!(body_text(response).await, "<html>ok</html>");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/note.txt"),
            &HeaderMap::new(),
            &Method::HEAD,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.extensions().get::<SendfileMark>().is_none());

        let big = fx.root.join("big.bin");
        std::fs::write(&big, vec![b'x'; 70_000]).unwrap();
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/big.bin"),
            &HeaderMap::new(),
            &Method::HEAD,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.extensions().get::<SendfileMark>().is_some());
        assert!(body_bytes(response).await.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_uses_and_falls_back_from_sendfile() {
        let fx = fixture();
        let big = fx.root.join("big.bin");
        std::fs::write(&big, vec![b'x'; 70_000]).unwrap();
        let resolved = resolve_path(&fx.state, "/big.bin");

        let slot = Arc::new(SendfileSlot::new());
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            Some(&slot),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.extensions().get::<SendfileMark>().is_some());

        let slot = Arc::new(SendfileSlot::new());
        let pre = std::fs::File::open(&big).unwrap();
        let _placeholder = slot.arm(Arc::new(pre), 0, 1).unwrap();
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            Some(&slot),
        )
        .await
        .unwrap();
        assert!(response.extensions().get::<SendfileMark>().is_none());
        assert_eq!(body_bytes(response).await.len(), 70_000);

        let small = fx.root.join("small.txt");
        std::fs::write(&small, b"small").unwrap();
        let slot = Arc::new(SendfileSlot::new());
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/small.txt"),
            &HeaderMap::new(),
            &Method::GET,
            Some(&slot),
        )
        .await
        .unwrap();
        assert!(response.extensions().get::<SendfileMark>().is_none());
        assert_eq!(body_text(response).await, "small");

        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(body_bytes(response).await.len(), 70_000);

        let slot = Arc::new(SendfileSlot::new());
        let response = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("range", "bytes=10-69999")]),
            &Method::GET,
            Some(&slot),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 10-69999/70000"
        );
        assert!(response.extensions().get::<SendfileMark>().is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn file_reports_sendfile_clone_and_seek_failures() {
        let fx = fixture();
        let big = fx.root.join("big.bin");
        std::fs::write(&big, vec![b'x'; 70_000]).unwrap();
        let resolved = resolve_path(&fx.state, "/big.bin");

        let slot = Arc::new(SendfileSlot::new());
        let pre = std::fs::File::open(&big).unwrap();
        let _placeholder = slot.arm(Arc::new(pre), 0, 1).unwrap();
        test_faults::arm_path(&big, test_faults::Fault::Clone);
        let err = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            Some(&slot),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "Could not open that file");

        test_faults::arm_path(&big, test_faults::Fault::Seek);
        let err = serve_file(
            &fx.state,
            &meta(),
            &resolved,
            &headers(&[("range", "bytes=1-2")]),
            &Method::GET,
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "The file operation failed");
    }

    #[tokio::test]
    async fn editor_renders_small_and_truncated_files() {
        let fx = fixture();
        std::fs::write(fx.root.join("note.txt"), b"hello editor").unwrap();
        let resolved = resolve_path(&fx.state, "/note.txt");
        let response = serve_editor(
            &fx.state,
            &meta_with_nonce(Some("nonce123")),
            &resolved,
            &Method::GET,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("text/html")
        );
        let html = body_text(response).await;
        assert!(html.contains("hello editor"));
        assert!(html.contains("nonce123"));
        assert!(html.contains("note.txt"));

        let response = serve_editor(&fx.state, &meta(), &resolved, &Method::HEAD)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_bytes(response).await.is_empty());

        std::fs::write(fx.root.join("Dockerfile"), b"FROM scratch\n").unwrap();
        let response = serve_editor(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/Dockerfile"),
            &Method::GET,
        )
        .await
        .unwrap();
        assert!(body_text(response).await.contains("Dockerfile"));

        let large = fx.root.join("large.txt");
        sparse_file(&large, 33 * 1024 * 1024);
        let response = serve_editor(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/large.txt"),
            &Method::GET,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let html = body_text(response).await;
        assert!(html.contains("\"truncated\":true"));
        assert!(html.contains("\"totalSize\":34603008"));
        assert!(html.contains("\"previewBytes\":1048576"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn editor_reports_sensitive_missing_directory_and_permission_failures() {
        let fx = fixture();
        std::fs::write(fx.root.join(".env"), b"secret").unwrap();
        let err = serve_editor(&fx.state, &meta(), &direct(&fx.root, ".env"), &Method::GET)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.detail_text(), "Forbidden: sensitive file");

        let err = serve_editor(
            &fx.state,
            &meta(),
            &direct(&fx.root, "missing.txt"),
            &Method::GET,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::NOT_FOUND);
        assert_eq!(err.detail_text(), "File or folder no longer exists");
        assert!(err.technical.is_some());

        std::fs::create_dir(fx.root.join("folder")).unwrap();
        let err = serve_editor(
            &fx.state,
            &meta(),
            &direct(&fx.root, "folder"),
            &Method::GET,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(err.detail_text(), "A folder already exists at that path");

        let large = fx.root.join("locked.txt");
        sparse_file(&large, 33 * 1024 * 1024);
        set_mode(&large, 0o000);
        let err = serve_editor(
            &fx.state,
            &meta(),
            &direct(&fx.root, "locked.txt"),
            &Method::GET,
        )
        .await
        .unwrap_err();
        set_mode(&large, 0o644);
        assert_eq!(err.status, StatusCode::FORBIDDEN);
        assert_eq!(err.detail_text(), "Permission denied");

        test_faults::arm_path(&large, test_faults::Fault::EditorRead);
        let err = serve_editor(
            &fx.state,
            &meta(),
            &direct(&fx.root, "locked.txt"),
            &Method::GET,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "The file operation failed");
    }

    #[tokio::test]
    async fn template_failures_surface_as_server_errors() {
        let mut fx = fixture();
        let mut environment = crate::templates::environment();
        environment
            .add_template("index.html", "{{ unknown_filter(1) }}")
            .unwrap();
        environment
            .add_template("editor.html", "{{ unknown_filter(1) }}")
            .unwrap();
        Arc::get_mut(&mut fx.state.inner).unwrap().templates = environment;
        std::fs::write(fx.root.join("note.txt"), b"note").unwrap();
        let err = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("accept", "text/html")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "Internal Server Error");
        let err = serve_editor(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/note.txt"),
            &Method::GET,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "Internal Server Error");
    }

    #[tokio::test]
    async fn blocking_panics_surface_as_server_errors() {
        let fx = fixture();
        std::fs::create_dir(fx.root.join("sub")).unwrap();
        std::fs::write(fx.root.join("note.txt"), b"note").unwrap();
        test_faults::arm_path(&fx.root, test_faults::Fault::Panic);
        let err = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("accept", "application/vnd.xwing.directory+json")]),
            &Method::GET,
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "Internal Server Error");

        test_faults::arm_path(&fx.root.join("sub"), test_faults::Fault::Panic);
        let err = serve_directory(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/sub"),
            &HeaderMap::new(),
            &Method::GET,
            true,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "Internal Server Error");

        test_faults::arm_path(&fx.root.join("note.txt"), test_faults::Fault::Panic);
        let err = serve_editor(
            &fx.state,
            &meta(),
            &resolve_path(&fx.state, "/note.txt"),
            &Method::GET,
        )
        .await
        .unwrap_err();
        assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(err.detail_text(), "Internal Server Error");
    }

    #[test]
    fn conditional_not_modified_covers_headers() {
        let etag = "\"abc\"";
        let modified = UNIX_EPOCH + Duration::from_secs(100);
        assert!(!conditional_not_modified(
            &HeaderMap::new(),
            etag,
            Some(modified)
        ));
        assert!(conditional_not_modified(
            &headers(&[("if-none-match", "*")]),
            etag,
            Some(modified)
        ));
        assert!(conditional_not_modified(
            &headers(&[("if-none-match", etag)]),
            etag,
            Some(modified)
        ));
        let weak = format!("W/{etag}");
        assert!(conditional_not_modified(
            &headers(&[("if-none-match", &weak)]),
            etag,
            Some(modified)
        ));
        let listed = format!("\"other\", W/{etag}");
        assert!(conditional_not_modified(
            &headers(&[("if-none-match", &listed)]),
            etag,
            Some(modified)
        ));
        assert!(!conditional_not_modified(
            &headers(&[("if-none-match", "\"other\"")]),
            etag,
            Some(modified)
        ));
        let same = httpdate::fmt_http_date(modified);
        assert!(conditional_not_modified(
            &headers(&[("if-modified-since", &same)]),
            etag,
            Some(modified)
        ));
        let older = httpdate::fmt_http_date(modified - Duration::from_secs(10));
        assert!(!conditional_not_modified(
            &headers(&[("if-modified-since", &older)]),
            etag,
            Some(modified)
        ));
        let newer = httpdate::fmt_http_date(modified + Duration::from_secs(10));
        assert!(conditional_not_modified(
            &headers(&[("if-modified-since", &newer)]),
            etag,
            Some(modified)
        ));
        assert!(!conditional_not_modified(
            &headers(&[("if-modified-since", "not a date")]),
            etag,
            Some(modified)
        ));
        assert!(!conditional_not_modified(
            &headers(&[("if-modified-since", &same)]),
            etag,
            None
        ));
    }

    #[test]
    fn parse_range_covers_every_shape() {
        let etag = "\"abc\"";
        let modified = UNIX_EPOCH + Duration::from_secs(100);
        assert_eq!(
            parse_range(&HeaderMap::new(), etag, Some(modified), 10),
            RangeResult::Full
        );
        assert_eq!(
            parse_range(
                &headers(&[("range", "bytes=2-5")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Range(2, 5)
        );
        assert_eq!(
            parse_range(&headers(&[("range", "bytes=-3")]), etag, Some(modified), 10),
            RangeResult::Range(7, 9)
        );
        assert_eq!(
            parse_range(&headers(&[("range", "bytes=5-")]), etag, Some(modified), 10),
            RangeResult::Range(5, 9)
        );
        assert_eq!(
            parse_range(
                &headers(&[("range", "bytes=5-100")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Range(5, 9)
        );
        assert_eq!(
            parse_range(
                &headers(&[("range", "bytes=10-")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Unsatisfiable
        );
        assert_eq!(
            parse_range(&headers(&[("range", "bytes=-0")]), etag, Some(modified), 10),
            RangeResult::Unsatisfiable
        );
        for malformed in [
            "bytes=abc",
            "bytes=abc-def",
            "bytes=0-abc",
            "bytes=0-1,3-4",
            "bytes=0",
            "octets=0-1",
            "bytes=-abc",
            "bytes=6-5",
        ] {
            let result = parse_range(&headers(&[("range", malformed)]), etag, Some(modified), 10);
            let expected = if malformed == "bytes=6-5" {
                RangeResult::Unsatisfiable
            } else {
                RangeResult::Full
            };
            assert_eq!(result, expected, "{malformed}");
        }

        let same = httpdate::fmt_http_date(modified);
        let future = httpdate::fmt_http_date(modified + Duration::from_secs(10));
        let past = httpdate::fmt_http_date(modified - Duration::from_secs(10));
        assert_eq!(
            parse_range(
                &headers(&[("if-range", etag), ("range", "bytes=0-1")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Range(0, 1)
        );
        let weak = format!("W/{etag}");
        assert_eq!(
            parse_range(
                &headers(&[("if-range", &weak), ("range", "bytes=0-1")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Range(0, 1)
        );
        assert_eq!(
            parse_range(
                &headers(&[("if-range", &future), ("range", "bytes=0-1")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Range(0, 1)
        );
        assert_eq!(
            parse_range(
                &headers(&[("if-range", &same), ("range", "bytes=0-1")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Range(0, 1)
        );
        assert_eq!(
            parse_range(
                &headers(&[("if-range", &past), ("range", "bytes=0-1")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Full
        );
        assert_eq!(
            parse_range(
                &headers(&[("if-range", "junk"), ("range", "bytes=0-1")]),
                etag,
                Some(modified),
                10
            ),
            RangeResult::Full
        );
        assert_eq!(
            parse_range(
                &headers(&[("if-range", &future), ("range", "bytes=0-1")]),
                etag,
                None,
                10
            ),
            RangeResult::Full
        );
    }

    #[tokio::test]
    async fn download_writes_audit_event() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("report.txt"), b"hello").unwrap();
        let audit_db = dir.path().join("audit.db");
        let mut settings = Settings::new(root.clone());
        settings.audit_db = Some(audit_db.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        let mut meta = meta();
        meta.identity.user = "alice".to_string();
        let resolved = crate::paths::resolve(&state.settings, "/report.txt", true).unwrap();
        let response = serve_file(
            &state,
            &meta,
            &resolved,
            &HeaderMap::new(),
            &Method::GET,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        drop(state);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let events = crate::audit::list_events(
            audit_db,
            crate::audit::ActivityQuery {
                username: Some("alice"),
                since: None,
                scope: "all",
                limit: 10,
            },
        )
        .await
        .unwrap();
        let items = events.as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["method"], "download");
        assert_eq!(items[0]["path"], "/report.txt");
    }
}
