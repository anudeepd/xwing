//! Mutating file operations and WebDAV method handlers.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tracing::{error, info};

use crate::auth::{self, Operation, RequestMeta};
use crate::error::{AppError, AppResult};
use crate::paths::{
    ResolvedPath, destination_path, is_ignored_path, is_sensitive_path, rel_path, resolve, url_path,
};
use crate::state::AppState;
use crate::upload::staging_name;

pub const USER_FILE_SANDBOX_CSP: &str =
    "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:";

pub async fn handle_put(
    state: &AppState,
    meta: &RequestMeta,
    resolved: &ResolvedPath,
    headers: &HeaderMap,
    body: Body,
) -> AppResult<Response> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    if is_ignored_path(&state.settings.root_dir, &resolved.path) {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    if std::fs::metadata(&resolved.path)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
    {
        return Err(AppError::conflict("Is a directory"));
    }
    let expected_length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if let Some(expected) = expected_length
        && expected > state.settings.max_upload_bytes
    {
        return Err(AppError::message(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Upload exceeds size limit",
        ));
    }
    let Some(name) = resolved.path.file_name().map(|name| name.to_os_string()) else {
        return Err(AppError::conflict("Is a directory"));
    };
    let parent = resolved
        .path
        .parent()
        .ok_or_else(|| AppError::conflict("Is a directory"))?
        .to_path_buf();
    let write_hint = || crate::permissions::write_context(&state.settings.root_dir, &resolved.path);
    tokio::fs::create_dir_all(&parent)
        .await
        .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
    let staged = parent.join(staging_name(
        &name.to_string_lossy(),
        &uuid::Uuid::new_v4().simple().to_string(),
    ));
    let result: AppResult<u64> = async {
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&staged)
            .await
            .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
        let mut written = 0_u64;
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| {
                AppError::message(
                    StatusCode::BAD_REQUEST,
                    &format!("Could not read request body: {err}"),
                )
            })?;
            written += chunk.len() as u64;
            if written > state.settings.max_upload_bytes {
                return Err(AppError::message(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Upload exceeds size limit",
                ));
            }
            if let Some(expected) = expected_length
                && written > expected
            {
                return Err(AppError::bad_request("Body exceeds declared size"));
            }
            file.write_all(&chunk)
                .await
                .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
        }
        if let Some(expected) = expected_length
            && written != expected
        {
            return Err(AppError::bad_request("Body shorter than declared size"));
        }
        file.sync_all()
            .await
            .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&resolved.path)
                .map(|metadata| metadata.permissions().mode() & 0o7777)
                .unwrap_or(state.settings.default_file_mode);
            let _ = std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(mode));
        }
        std::fs::rename(&staged, &resolved.path)
            .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
        crate::fsutil::fsync_dir(&parent);
        Ok(written)
    }
    .await;
    match result {
        Ok(written) => {
            semantic_audit(
                state,
                meta,
                "upload",
                &resolved.rel,
                Some(json!({"bytes": written})),
                204,
            )
            .await;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        Err(err) => {
            let _ = tokio::fs::remove_file(&staged).await;
            Err(err)
        }
    }
}

pub async fn handle_delete(
    state: &AppState,
    meta: &RequestMeta,
    resolved: &ResolvedPath,
) -> AppResult<Response> {
    auth::require(&meta.identity, &state.settings, Operation::Delete)?;
    if resolved.is_root() {
        return Err(AppError::forbidden("Cannot delete root"));
    }
    if is_ignored_path(&state.settings.root_dir, &resolved.path) {
        if std::fs::symlink_metadata(&resolved.path).is_ok() {
            remove_path(&resolved.path).map_err(|err| AppError::from_io(&err, "Delete failed"))?;
        }
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    if std::fs::symlink_metadata(&resolved.path).is_err() {
        return Err(AppError::not_found("Not found"));
    }
    let outcome = state
        .trash
        .soft_delete(vec![resolved.clone()], &meta.identity.user, None)
        .await
        .map_err(|err| {
            err.with_fs_hint(|| {
                crate::permissions::delete_context(
                    &state.settings.root_dir,
                    &resolved.path,
                    &state.settings.trash_dir(),
                )
            })
        })?;
    semantic_audit(
        state,
        meta,
        "delete",
        &resolved.rel,
        Some(json!({
            "count": outcome.count,
            "transaction_id": outcome.transaction_id,
        })),
        200,
    )
    .await;
    Ok(Json(json!({
        "ok": true,
        "transaction_id": outcome.transaction_id,
        "count": outcome.count,
    }))
    .into_response())
}

pub async fn handle_mkcol(
    state: &AppState,
    meta: &RequestMeta,
    resolved: &ResolvedPath,
) -> AppResult<Response> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    if is_ignored_path(&state.settings.root_dir, &resolved.path) {
        return Ok(StatusCode::CREATED.into_response());
    }
    if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    if std::fs::symlink_metadata(&resolved.path).is_ok() {
        return Ok((
            StatusCode::METHOD_NOT_ALLOWED,
            "A folder or file with that name already exists.",
        )
            .into_response());
    }
    let Some(parent) = resolved.path.parent() else {
        return Err(AppError::conflict("Parent does not exist"));
    };
    if !parent.is_dir() {
        return Err(AppError::conflict("Parent does not exist"));
    }
    std::fs::create_dir(&resolved.path).map_err(|err| {
        AppError::from_io(&err, "Could not create that folder").with_fs_hint(|| {
            crate::permissions::mkdir_context(&state.settings.root_dir, &resolved.path)
        })
    })?;
    semantic_audit(state, meta, "mkdir", &resolved.rel, None, 201).await;
    Ok(StatusCode::CREATED.into_response())
}

pub async fn handle_copy_or_move(
    state: &AppState,
    meta: &RequestMeta,
    resolved: &ResolvedPath,
    headers: &HeaderMap,
    method: &Method,
) -> AppResult<Response> {
    let moving = method.as_str() == "MOVE";
    if moving {
        auth::require(&meta.identity, &state.settings, Operation::Delete)?;
        auth::require(&meta.identity, &state.settings, Operation::Write)?;
    } else {
        auth::require(&meta.identity, &state.settings, Operation::Write)?;
    }
    if moving && resolved.is_root() {
        return Err(AppError::forbidden("Cannot move root"));
    }
    let destination = headers
        .get("destination")
        .and_then(|value| value.to_str().ok())
        .map(destination_path)
        .transpose()?
        .ok_or_else(|| AppError::bad_request("Missing or invalid Destination header"))?;
    let dest = resolve(&state.settings, &destination, false)?;
    if is_ignored_path(&state.settings.root_dir, &resolved.path)
        || is_ignored_path(&state.settings.root_dir, &dest.path)
    {
        return Ok(if moving {
            StatusCode::NO_CONTENT.into_response()
        } else {
            StatusCode::CREATED.into_response()
        });
    }
    if is_sensitive_path(&state.settings.root_dir, &resolved.path)
        || is_sensitive_path(&state.settings.root_dir, &dest.path)
    {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    check_transfer(state, resolved, &dest, headers)?;
    let overwrite = headers
        .get("overwrite")
        .and_then(|value| value.to_str().ok())
        .map(|value| !value.eq_ignore_ascii_case("F"))
        .unwrap_or(true);
    let source_exists = std::fs::symlink_metadata(&resolved.path).is_ok();
    if !source_exists {
        return Err(AppError::not_found("Not found"));
    }
    let dest_exists = std::fs::symlink_metadata(&dest.path).is_ok();
    if dest_exists && !overwrite {
        return Ok((StatusCode::PRECONDITION_FAILED, "Destination exists").into_response());
    }
    if dest_exists && overwrite {
        auth::require(&meta.identity, &state.settings, Operation::Delete)?;
    }

    let status = if dest_exists { 204 } else { 201 };
    if moving {
        move_path_atomic(state, meta, resolved, &dest, dest_exists).await?;
        semantic_audit(
            state,
            meta,
            "move",
            &resolved.rel,
            Some(json!({"destination": dest.rel, "overwrite": overwrite})),
            status,
        )
        .await;
    } else {
        copy_path_atomic(state, meta, resolved, &dest, dest_exists).await?;
        semantic_audit(
            state,
            meta,
            "copy",
            &resolved.rel,
            Some(json!({"destination": dest.rel, "overwrite": overwrite})),
            status,
        )
        .await;
    }
    Ok(if dest_exists {
        StatusCode::NO_CONTENT.into_response()
    } else {
        StatusCode::CREATED.into_response()
    })
}

async fn copy_path_atomic(
    state: &AppState,
    meta: &RequestMeta,
    source: &ResolvedPath,
    dest: &ResolvedPath,
    dest_exists: bool,
) -> AppResult<()> {
    let Some(name) = dest
        .path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
    else {
        return Err(AppError::forbidden("Invalid destination"));
    };
    let parent = dest
        .path
        .parent()
        .ok_or_else(|| AppError::forbidden("Invalid destination"))?
        .to_path_buf();
    let temp = parent.join(staging_name(
        &name,
        &uuid::Uuid::new_v4().simple().to_string(),
    ));
    let source_path = source.path.clone();
    let temp_clone = temp.clone();
    let copied = tokio::task::spawn_blocking(move || copy_tree(&source_path, &temp_clone))
        .await
        .map_err(|err| AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;
    if let Err(err) = copied {
        let _ = std::fs::remove_file(&temp);
        return Err(AppError::from_io(&err, "Copy failed").with_fs_hint(|| {
            crate::permissions::transfer_context(
                &state.settings.root_dir,
                "Copy",
                &source.path,
                Some(&dest.path),
            )
        }));
    }
    let backup = if dest_exists {
        match install_with_backup(&temp, &dest.path) {
            Ok(backup) => Some(backup),
            Err(err) => {
                let _ = remove_path(&temp);
                return Err(AppError::from_io(&err, "Copy failed").with_fs_hint(|| {
                    crate::permissions::transfer_context(
                        &state.settings.root_dir,
                        "Copy",
                        &source.path,
                        Some(&dest.path),
                    )
                }));
            }
        }
    } else {
        if let Err(err) = std::fs::rename(&temp, &dest.path) {
            let _ = remove_path(&temp);
            return Err(AppError::from_io(&err, "Copy failed").with_fs_hint(|| {
                crate::permissions::transfer_context(
                    &state.settings.root_dir,
                    "Copy",
                    &source.path,
                    Some(&dest.path),
                )
            }));
        }
        None
    };
    if let Some(backup) = backup {
        dispose_backup(state, meta, &backup, &dest.path).await;
    }
    Ok(())
}

async fn move_path_atomic(
    state: &AppState,
    meta: &RequestMeta,
    source: &ResolvedPath,
    dest: &ResolvedPath,
    dest_exists: bool,
) -> AppResult<()> {
    if dest_exists {
        match install_with_backup(&source.path, &dest.path) {
            Ok(backup) => dispose_backup(state, meta, &backup, &dest.path).await,
            Err(err) => {
                return Err(AppError::from_io(&err, "Move failed").with_fs_hint(|| {
                    crate::permissions::transfer_context(
                        &state.settings.root_dir,
                        "Move",
                        &source.path,
                        Some(&dest.path),
                    )
                }));
            }
        }
    } else if let Err(err) = std::fs::rename(&source.path, &dest.path) {
        return Err(AppError::from_io(&err, "Move failed").with_fs_hint(|| {
            crate::permissions::transfer_context(
                &state.settings.root_dir,
                "Move",
                &source.path,
                Some(&dest.path),
            )
        }));
    }
    Ok(())
}

fn check_transfer(
    _state: &AppState,
    source: &ResolvedPath,
    dest: &ResolvedPath,
    _headers: &HeaderMap,
) -> AppResult<()> {
    if dest.is_root()
        || dest.path == source.path
        || dest.path.starts_with(&source.path)
        || source.path.starts_with(&dest.path)
    {
        return Err(AppError::forbidden("Invalid destination"));
    }
    if !dest.path.parent().map(Path::is_dir).unwrap_or(false) {
        return Err(AppError::conflict("Destination parent does not exist"));
    }
    Ok(())
}

fn install_with_backup(staged: &Path, dest: &Path) -> std::io::Result<PathBuf> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("/"));
    let name = dest
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".to_string());
    let backup = parent.join(staging_name(
        &name,
        &uuid::Uuid::new_v4().simple().to_string(),
    ));
    if std::fs::symlink_metadata(dest).is_ok() {
        std::fs::rename(dest, &backup)?;
    }
    match std::fs::rename(staged, dest) {
        Ok(()) => {
            crate::fsutil::fsync_dir(parent);
            Ok(backup)
        }
        Err(err) => {
            if std::fs::symlink_metadata(&backup).is_ok() {
                let _ = std::fs::rename(&backup, dest);
            }
            Err(err)
        }
    }
}

async fn dispose_backup(state: &AppState, meta: &RequestMeta, backup: &Path, original: &Path) {
    if std::fs::symlink_metadata(backup).is_err() {
        return;
    }
    let resolved = ResolvedPath {
        path: backup.to_path_buf(),
        rel: rel_path(&state.settings.root_dir, backup),
    };
    let mut originals = HashMap::new();
    originals.insert(backup.to_path_buf(), original.to_path_buf());
    if let Err(err) = state
        .trash
        .soft_delete(vec![resolved], &meta.identity.user, Some(originals))
        .await
    {
        error!(error = %err.detail, path = %backup.display(), "could not move displaced item to trash");
    }
}

fn copy_tree(source: &Path, dest: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        #[cfg(unix)]
        {
            let target = std::fs::read_link(source)?;
            std::os::unix::fs::symlink(target, dest)?;
            if let Ok(modified) = metadata.modified() {
                let times = std::fs::FileTimes::new().set_modified(modified);
                let _ = std::fs::set_times_nofollow(dest, times);
            }
        }
        #[cfg(not(unix))]
        {
            return Err(std::io::Error::other("symlink copy unsupported"));
        }
        return Ok(());
    }
    if metadata.is_dir() {
        std::fs::create_dir(dest)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dest.join(entry.file_name()))?;
        }
        copy_metadata(source, dest, &metadata)?;
        return Ok(());
    }
    std::fs::copy(source, dest)?;
    copy_metadata(source, dest, &metadata)?;
    Ok(())
}

fn copy_metadata(source: &Path, dest: &Path, metadata: &std::fs::Metadata) -> std::io::Result<()> {
    let _ = source;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            dest,
            std::fs::Permissions::from_mode(metadata.permissions().mode() & 0o7777),
        )?;
    }
    let times = std::fs::FileTimes::new().set_modified(metadata.modified()?);
    let _ = std::fs::set_times(dest, times);
    Ok(())
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    let metadata = std::fs::symlink_metadata(path)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

pub async fn propfind_response(
    state: &AppState,
    resolved: &ResolvedPath,
    headers: &HeaderMap,
) -> AppResult<Response> {
    if is_ignored_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::not_found("Not found"));
    }
    if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    if std::fs::symlink_metadata(&resolved.path).is_err() {
        return Err(AppError::not_found("Not found"));
    }
    let mut depth = headers
        .get("depth")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("1")
        .to_ascii_lowercase();
    if depth != "0" && depth != "1" && depth != "infinity" {
        depth = "1".to_string();
    }
    if depth == "infinity" {
        return Ok((StatusCode::FORBIDDEN, "Depth: infinity not supported").into_response());
    }

    let mut xml =
        String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><D:multistatus xmlns:D=\"DAV:\">");
    append_prop_response(&mut xml, state, resolved)?;
    if depth != "0" && resolved.path.is_dir() {
        let mut children: Vec<PathBuf> = std::fs::read_dir(&resolved.path)
            .map_err(|err| {
                AppError::from_io(&err, "Could not list that folder").with_fs_hint(|| {
                    crate::permissions::read_context(&state.settings.root_dir, &resolved.path)
                })
            })?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        children.sort();
        for child in children {
            if state.settings.is_internal_path(&child)
                || is_ignored_path(&state.settings.root_dir, &child)
                || is_sensitive_path(&state.settings.root_dir, &child)
                || std::fs::symlink_metadata(&child).is_err()
            {
                continue;
            }
            if std::fs::symlink_metadata(&child)
                .map(|metadata| metadata.file_type().is_symlink())
                .unwrap_or(false)
                && std::fs::canonicalize(&child)
                    .map(|target| !crate::paths::is_within(&state.settings.root_dir, &target))
                    .unwrap_or(true)
            {
                continue;
            }
            let Some(rel) = child.strip_prefix(&state.settings.root_dir).ok() else {
                continue;
            };
            let rel = format!("/{}", rel.to_string_lossy().replace('\\', "/"));
            let child = ResolvedPath { path: child, rel };
            append_prop_response(&mut xml, state, &child)?;
        }
    }
    xml.push_str("</D:multistatus>");
    Response::builder()
        .status(StatusCode::MULTI_STATUS)
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .header("dav", "1, 2")
        .body(Body::from(xml))
        .map_err(|err| AppError::message(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))
}

fn append_prop_response(
    xml: &mut String,
    state: &AppState,
    resolved: &ResolvedPath,
) -> AppResult<()> {
    let metadata = std::fs::metadata(&resolved.path)
        .or_else(|_| std::fs::symlink_metadata(&resolved.path))
        .map_err(|err| AppError::from_io(&err, "Could not describe that path"))?;
    let is_dir = metadata.is_dir();
    let href = url_path(&state.settings.root_dir, &resolved.path, is_dir);
    let href = quick_xml::escape::escape(&href);
    xml.push_str("<D:response><D:href>");
    xml.push_str(&href);
    xml.push_str("</D:href><D:propstat><D:prop>");
    if is_dir {
        xml.push_str("<D:resourcetype><D:collection/></D:resourcetype><D:getcontenttype>httpd/unix-directory</D:getcontenttype><D:getcontentlength>0</D:getcontentlength>");
    } else {
        xml.push_str(
            "<D:resourcetype/><D:getcontenttype>application/octet-stream</D:getcontenttype>",
        );
        xml.push_str(&format!(
            "<D:getcontentlength>{}</D:getcontentlength>",
            metadata.len()
        ));
    }
    if let Ok(modified) = metadata.modified() {
        xml.push_str("<D:getlastmodified>");
        xml.push_str(&quick_xml::escape::escape(httpdate::fmt_http_date(
            modified,
        )));
        xml.push_str("</D:getlastmodified>");
    }
    xml.push_str("</D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>");
    Ok(())
}

pub fn options_response() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(
            "allow",
            "GET,HEAD,PUT,DELETE,OPTIONS,PROPFIND,MKCOL,COPY,MOVE,LOCK,UNLOCK",
        )
        .header("dav", "1, 2")
        .header("ms-author-via", "DAV")
        .body(Body::empty())
        .expect("valid response")
}

pub fn lock_response() -> Response {
    let token = format!("opaquelocktoken:{}", uuid::Uuid::new_v4());
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><D:prop xmlns:D=\"DAV:\"><D:lockdiscovery><D:activelock><D:locktype><D:write/></D:locktype><D:lockscope><D:exclusive/></D:lockscope><D:depth>infinity</D:depth><D:timeout>Second-3600</D:timeout><D:locktoken><D:href>{token}</D:href></D:locktoken></D:activelock></D:lockdiscovery></D:prop>"
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .header("dav", "1, 2")
        .header("lock-token", format!("<{token}>"))
        .body(Body::from(xml))
        .expect("valid response")
}

pub fn unlock_response() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

pub async fn semantic_audit(
    state: &AppState,
    meta: &RequestMeta,
    operation: &str,
    path: &str,
    details: Option<Value>,
    status: u16,
) {
    let details_text = details.map(|value| value.to_string());
    info!(
        user = %meta.identity.user,
        operation,
        path,
        status,
        "file operation"
    );
    if state.audit.enabled() && meta.identity.user != "anonymous" {
        state
            .audit
            .record(crate::audit::AuditEvent {
                username: meta.identity.user.clone(),
                method: operation.to_string(),
                path: path.to_string(),
                details: details_text,
                status_code: status,
                duration_ms: meta.started.elapsed().as_secs_f64() * 1000.0,
            })
            .await;
    }
}
