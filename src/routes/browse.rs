//! Directory bootstrap, ZIP downloads, file downloads, and the text editor.

use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use bytes::Bytes;
use futures_util::{StreamExt, stream};
use serde::Serialize;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use tracing::info;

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
            parallel_default: 2,
        },
    };

    let mut response = if wants_json {
        let body = serde_json::to_vec(&bootstrap).map_err(|err| {
            AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
        })?;
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/vnd.xwing.directory+json")
            .body(Body::from(body))
            .map_err(|err| AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?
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
    let file =
        tokio::task::spawn_blocking(move || zip_util::build_dir_zip(&settings, &dir, &limits))
            .await??;
    state
        .metrics
        .zip_builds
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!(
        "{}.zip",
        resolved
            .path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "archive".to_string())
    );
    zip_response(file, permit, &name, method == Method::HEAD)
}

pub fn zip_response(
    file: std::fs::File,
    permit: tokio::sync::OwnedSemaphorePermit,
    filename: &str,
    head: bool,
) -> AppResult<Response> {
    let length = file
        .metadata()
        .map_err(|err| AppError::from_io(&err, "Could not create that archive"))?
        .len();
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/zip")
        .header(header::CONTENT_LENGTH, length)
        .header(
            header::CONTENT_DISPOSITION,
            zip_util::content_disposition(filename),
        )
        .body(Body::empty())
        .map_err(|err| AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;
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
    let metadata = file.metadata().await.map_err(|err| {
        AppError::from_io(&err, "Could not open that file").with_fs_hint(|| {
            crate::permissions::read_context(&state.settings.root_dir, &resolved.path)
        })
    })?;
    if !metadata.is_file() {
        return Err(AppError::not_found("Not found"));
    }
    let length = metadata.len();
    let modified = metadata.modified().ok();
    let mime = mime_guess::from_path(&resolved.path).first_or_octet_stream();
    let content_type = mime.to_string();
    let etag = etag_for(length, modified);
    let last_modified = modified.map(httpdate::fmt_http_date);

    let mut status = StatusCode::OK;
    let mut content_length = length;
    let mut content_range = None;

    if conditional_not_modified(headers, &etag, modified) {
        let mut response = Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::ETAG, &etag)
            .header(header::ACCEPT_RANGES, "bytes")
            .body(Body::empty())
            .map_err(|err| {
                AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            })?;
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
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{length}"))
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::empty())
                .map_err(|err| {
                    AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
                });
        }
        RangeResult::Range(start, end) => {
            status = StatusCode::PARTIAL_CONTENT;
            content_length = end - start + 1;
            content_range = Some(format!("bytes {start}-{end}/{length}"));
            Some((start, end))
        }
        RangeResult::Full => None,
    };

    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type.clone())
        .header(header::CONTENT_LENGTH, content_length)
        .header(header::ETAG, &etag)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(Body::empty())
        .map_err(|err| AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;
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
        info!(
            user = %meta.identity.user,
            operation = "download",
            path = %rooted,
            status = status.as_u16(),
            "file operation"
        );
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
        let fallback = std_file.try_clone().ok().map(tokio::fs::File::from_std);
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
        file.seek(std::io::SeekFrom::Start(start))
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
            use std::io::Read;
            let mut file = std::fs::File::open(&path)
                .map_err(|err| AppError::from_io(&err, "Could not open that file"))?;
            let mut head = vec![0_u8; usize::try_from(EDITOR_PREVIEW_BYTES).unwrap_or(1024 * 1024)];
            let read = file
                .read(&mut head)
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

pub fn sandbox_content() -> &'static str {
    crate::routes::ops::USER_FILE_SANDBOX_CSP
}

pub fn is_editor_path(resolved: &ResolvedPath) -> bool {
    files::is_editable(&resolved.path)
}

pub fn parent_url(state: &AppState, resolved: &ResolvedPath) -> String {
    url_path(
        &state.settings.root_dir,
        resolved.path.parent().unwrap_or(&state.settings.root_dir),
        true,
    )
}
