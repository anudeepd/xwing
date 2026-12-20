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

#[cfg(test)]
mod test_hooks {
    use std::cell::Cell;

    pub(super) const WRITE: u8 = 1;
    pub(super) const SYNC: u8 = 2;
    pub(super) const RENAME: u8 = 3;

    thread_local! {
        static FAIL_POINT: Cell<u8> = const { Cell::new(0) };
    }

    pub(super) fn fail(point: u8) {
        FAIL_POINT.with(|cell| cell.set(point));
    }

    pub(super) fn take(point: u8) -> Option<std::io::Error> {
        FAIL_POINT.with(|cell| {
            if cell.get() == point {
                cell.set(0);
                Some(std::io::Error::other("injected write failure"))
            } else {
                None
            }
        })
    }
}

async fn write_chunk(file: &mut tokio::fs::File, chunk: &[u8]) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(err) = test_hooks::take(test_hooks::WRITE) {
        return Err(err);
    }
    file.write_all(chunk).await
}

async fn sync_file(file: &mut tokio::fs::File) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(err) = test_hooks::take(test_hooks::SYNC) {
        return Err(err);
    }
    file.sync_all().await
}

async fn rename_staged_async(staged: &Path, dest: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(err) = test_hooks::take(test_hooks::RENAME) {
        return Err(err);
    }
    tokio::fs::rename(staged, dest).await
}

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
    if tokio::fs::metadata(&resolved.path)
        .await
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
        .unwrap_or(Path::new(""))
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
        let mut options = tokio::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options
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
            write_chunk(&mut file, &chunk)
                .await
                .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
        }
        if let Some(expected) = expected_length
            && written != expected
        {
            return Err(AppError::bad_request("Body shorter than declared size"));
        }
        sync_file(&mut file)
            .await
            .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = tokio::fs::metadata(&resolved.path)
                .await
                .map(|metadata| metadata.permissions().mode() & 0o7777)
                .unwrap_or(state.settings.default_file_mode);
            let _ =
                tokio::fs::set_permissions(&staged, std::fs::Permissions::from_mode(mode)).await;
        }
        rename_staged_async(&staged, &resolved.path)
            .await
            .map_err(|err| AppError::from_io(&err, "Write failed").with_fs_hint(write_hint))?;
        let parent_for_sync = parent.clone();
        let _ =
            tokio::task::spawn_blocking(move || crate::fsutil::fsync_dir(&parent_for_sync)).await;
        Ok(written)
    }
    .await;
    match result {
        Ok(written) => {
            let action = if headers
                .get("x-xwing-action")
                .and_then(|value| value.to_str().ok())
                == Some("edit")
            {
                "edit"
            } else {
                "upload"
            };
            semantic_audit(
                state,
                meta,
                action,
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
        if tokio::fs::symlink_metadata(&resolved.path).await.is_ok() {
            let target = resolved.path.clone();
            tokio::task::spawn_blocking(move || remove_path(&target))
                .await?
                .map_err(|err| AppError::from_io(&err, "Delete failed"))?;
        }
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
        return Err(AppError::forbidden("Forbidden: sensitive file"));
    }
    if tokio::fs::symlink_metadata(&resolved.path).await.is_err() {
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
    if tokio::fs::symlink_metadata(&resolved.path).await.is_ok() {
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
    tokio::fs::create_dir(&resolved.path).await.map_err(|err| {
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
    if state.settings.is_internal_path(&resolved.path)
        || state.settings.is_internal_path(&dest.path)
    {
        return Err(AppError::forbidden("Forbidden: internal file"));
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
    let source_exists = tokio::fs::symlink_metadata(&resolved.path).await.is_ok();
    if !source_exists {
        return Err(AppError::not_found("Not found"));
    }
    let dest_exists = tokio::fs::symlink_metadata(&dest.path).await.is_ok();
    if dest_exists && !overwrite {
        return Ok((StatusCode::PRECONDITION_FAILED, "Destination exists").into_response());
    }
    if dest_exists {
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
    let parent = dest.path.parent().unwrap_or(Path::new("")).to_path_buf();
    let temp = parent.join(staging_name(
        &name,
        &uuid::Uuid::new_v4().simple().to_string(),
    ));
    let source_path = source.path.clone();
    let temp_clone = temp.clone();
    let copied = tokio::task::spawn_blocking(move || copy_tree(&source_path, &temp_clone)).await?;
    if let Err(err) = copied {
        let _ = tokio::fs::remove_file(&temp).await;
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
        let temp_for_install = temp.clone();
        let dest_for_install = dest.path.clone();
        let install_res = tokio::task::spawn_blocking(move || {
            install_with_backup(&temp_for_install, &dest_for_install)
        })
        .await?;
        match install_res {
            Ok(backup) => Some(backup),
            Err(err) => {
                let temp_for_rm = temp.clone();
                let _ = tokio::task::spawn_blocking(move || remove_path(&temp_for_rm)).await;
                let hint = crate::permissions::transfer_context(
                    &state.settings.root_dir,
                    "Copy",
                    &source.path,
                    Some(&dest.path),
                );
                return Err(AppError::from_io(&err, "Copy failed").with_fs_hint_value(hint));
            }
        }
    } else {
        if let Err(err) = tokio::fs::rename(&temp, &dest.path).await {
            let temp_for_rm = temp.clone();
            let _ = tokio::task::spawn_blocking(move || remove_path(&temp_for_rm)).await;
            let hint = crate::permissions::transfer_context(
                &state.settings.root_dir,
                "Copy",
                &source.path,
                Some(&dest.path),
            );
            return Err(AppError::from_io(&err, "Copy failed").with_fs_hint_value(hint));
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
        let src_for_install = source.path.clone();
        let dest_for_install = dest.path.clone();
        let install_res = tokio::task::spawn_blocking(move || {
            install_with_backup(&src_for_install, &dest_for_install)
        })
        .await?;
        match install_res {
            Ok(backup) => dispose_backup(state, meta, &backup, &dest.path).await,
            Err(err) => {
                let hint = crate::permissions::transfer_context(
                    &state.settings.root_dir,
                    "Move",
                    &source.path,
                    Some(&dest.path),
                );
                return Err(AppError::from_io(&err, "Move failed").with_fs_hint_value(hint));
            }
        }
    } else if let Err(err) = tokio::fs::rename(&source.path, &dest.path).await {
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
    if tokio::fs::symlink_metadata(backup).await.is_err() {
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
            let times = std::fs::FileTimes::new()
                .set_modified(metadata.modified().unwrap_or(std::time::UNIX_EPOCH));
            let _ = std::fs::set_times_nofollow(dest, times);
            return Ok(());
        }
        #[cfg(not(unix))]
        {
            return Err(std::io::Error::other("symlink copy unsupported"));
        }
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
    if metadata.is_dir() {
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
    if tokio::fs::symlink_metadata(&resolved.path).await.is_err() {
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
    append_prop_response(&mut xml, state, resolved).await?;
    if depth != "0" && resolved.path.is_dir() {
        let list_error = |err: std::io::Error| {
            AppError::from_io(&err, "Could not list that folder").with_fs_hint(|| {
                crate::permissions::read_context(&state.settings.root_dir, &resolved.path)
            })
        };
        let mut entries = tokio::fs::read_dir(&resolved.path)
            .await
            .map_err(list_error)?;
        let mut children: Vec<PathBuf> = Vec::new();
        while let Some(entry) = entries.next_entry().await.map_err(list_error)? {
            children.push(entry.path());
        }
        children.sort();
        for child in children {
            if state.settings.is_internal_entry(&child)
                || is_ignored_path(&state.settings.root_dir, &child)
                || is_sensitive_path(&state.settings.root_dir, &child)
                || tokio::fs::symlink_metadata(&child).await.is_err()
            {
                continue;
            }
            if tokio::fs::symlink_metadata(&child)
                .await
                .map(|metadata| metadata.file_type().is_symlink())
                .unwrap_or(false)
                && tokio::fs::canonicalize(&child)
                    .await
                    .map(|target| {
                        !crate::paths::is_within(&state.settings.root_dir, &target)
                            || state.settings.is_internal_path(&target)
                            || is_ignored_path(&state.settings.root_dir, &target)
                            || is_sensitive_path(&state.settings.root_dir, &target)
                    })
                    .unwrap_or(true)
            {
                continue;
            }
            let Some(rel) = child.strip_prefix(&state.settings.root_dir).ok() else {
                continue;
            };
            let rel = format!("/{}", rel.to_string_lossy().replace('\\', "/"));
            let child = ResolvedPath { path: child, rel };
            append_prop_response(&mut xml, state, &child).await?;
        }
    }
    xml.push_str("</D:multistatus>");
    Ok(Response::builder()
        .status(StatusCode::MULTI_STATUS)
        .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
        .header("dav", "1, 2")
        .body(Body::from(xml))
        .expect("valid response"))
}

async fn append_prop_response(
    xml: &mut String,
    state: &AppState,
    resolved: &ResolvedPath,
) -> AppResult<()> {
    let metadata = match tokio::fs::metadata(&resolved.path).await {
        Ok(meta) => meta,
        Err(_) => tokio::fs::symlink_metadata(&resolved.path)
            .await
            .map_err(|err| AppError::from_io(&err, "Could not describe that path"))?,
    };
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
    xml.push_str("<D:getlastmodified>");
    xml.push_str(&quick_xml::escape::escape(httpdate::fmt_http_date(
        metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
    )));
    xml.push_str("</D:getlastmodified>");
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
    let user = &meta.identity.user;
    info!(%user, operation, path, status, "file operation");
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderName, HeaderValue};
    use serde_json::Value;
    use tempfile::TempDir;

    use super::test_hooks;
    use crate::auth::Identity;
    use crate::config::{DEFAULT_MAX_UPLOAD_BYTES, Settings, UserPerms};

    struct Fixture {
        _dir: TempDir,
        root: PathBuf,
        state: AppState,
    }

    fn build_fixture(max_upload_bytes: u64, audit: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root.clone());
        settings.max_upload_bytes = max_upload_bytes;
        if audit {
            settings.audit_db = Some(dir.path().join("audit.db"));
        }
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        Fixture {
            _dir: dir,
            root,
            state,
        }
    }

    fn fixture() -> Fixture {
        build_fixture(DEFAULT_MAX_UPLOAD_BYTES, false)
    }

    #[cfg_attr(windows, allow(dead_code))]
    fn fixture_with_max(max_upload_bytes: u64) -> Fixture {
        build_fixture(max_upload_bytes, false)
    }

    fn audited_fixture() -> Fixture {
        build_fixture(DEFAULT_MAX_UPLOAD_BYTES, true)
    }

    fn meta(user: &str, read: bool, write: bool, delete: bool) -> RequestMeta {
        RequestMeta::new(
            Identity {
                user: user.to_string(),
                authenticated: user != "anonymous",
                trusted_header: false,
                perms: UserPerms {
                    read,
                    write,
                    delete,
                },
            },
            None,
            None,
            "test-request".to_string(),
        )
    }

    fn admin() -> RequestMeta {
        meta("alice", true, true, true)
    }

    fn resolve_path(state: &AppState, raw: &str) -> ResolvedPath {
        resolve(&state.settings, raw, false).unwrap()
    }

    #[cfg_attr(windows, allow(dead_code))]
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

    #[cfg_attr(windows, allow(dead_code))]
    fn raw_header(name: &'static str, value: &[u8]) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(
            HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_bytes(value).unwrap(),
        );
        map
    }

    async fn text_body(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[cfg_attr(windows, allow(dead_code))]
    async fn json_body(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[tokio::test]
    async fn options_lock_and_unlock_advertise_webdav() {
        let options = options_response();
        assert_eq!(options.status(), StatusCode::OK);
        assert_eq!(options.headers().get("dav").unwrap(), "1, 2");
        assert_eq!(options.headers().get("ms-author-via").unwrap(), "DAV");
        assert!(
            options
                .headers()
                .get("allow")
                .unwrap()
                .to_str()
                .unwrap()
                .contains("PROPFIND")
        );
        assert_eq!(text_body(options).await, "");

        let lock = lock_response();
        assert_eq!(lock.status(), StatusCode::OK);
        assert_eq!(
            lock.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/xml; charset=utf-8"
        );
        let token = lock
            .headers()
            .get("lock-token")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(token.starts_with("<opaquelocktoken:"));
        assert!(token.ends_with('>'));
        let xml = text_body(lock).await;
        assert!(xml.contains(&token[1..token.len() - 1]));
        assert!(xml.contains("<D:lockdiscovery>"));

        let unlock = unlock_response();
        assert_eq!(unlock.status(), StatusCode::NO_CONTENT);
        assert_eq!(text_body(unlock).await, "");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn put_creates_files_nested_parents_and_preserves_modes() {
        let fx = fixture();
        let destination = resolve_path(&fx.state, "/hello.txt");
        let response = handle_put(
            &fx.state,
            &admin(),
            &destination,
            &headers(&[("content-length", "5")]),
            Body::from("hello"),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("hello.txt")).unwrap(),
            "hello"
        );

        let empty = resolve_path(&fx.state, "/empty.txt");
        let response = handle_put(
            &fx.state,
            &admin(),
            &empty,
            &headers(&[("content-length", "0")]),
            Body::empty(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::metadata(fx.root.join("empty.txt")).unwrap().len(),
            0
        );

        let nested = resolve_path(&fx.state, "/nested/deep/file.txt");
        let response = handle_put(
            &fx.state,
            &admin(),
            &nested,
            &HeaderMap::new(),
            Body::from("nested"),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("nested/deep/file.txt")).unwrap(),
            "nested"
        );

        #[cfg(unix)]
        {
            std::fs::write(fx.root.join("mode.txt"), b"old").unwrap();
            set_mode(&fx.root.join("mode.txt"), 0o600);
            let mode_path = resolve_path(&fx.state, "/mode.txt");
            handle_put(
                &fx.state,
                &admin(),
                &mode_path,
                &HeaderMap::new(),
                Body::from("new"),
            )
            .await
            .unwrap();
            assert_eq!(mode(&fx.root.join("mode.txt")), 0o600);
        }
    }

    #[tokio::test]
    async fn put_records_edit_action_separately_from_upload() {
        let fx = audited_fixture();
        let edit_path = resolve_path(&fx.state, "/edited.txt");
        let response = handle_put(
            &fx.state,
            &admin(),
            &edit_path,
            &headers(&[
                ("content-length", "6"),
                ("x-xwing-action", "edit"),
            ]),
            Body::from("edited"),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let upload_path = resolve_path(&fx.state, "/uploaded.txt");
        let response = handle_put(
            &fx.state,
            &admin(),
            &upload_path,
            &headers(&[("content-length", "8")]),
            Body::from("uploaded"),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let db = fx.state.settings.audit_db.clone().expect("audit database");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let events = loop {
            let events = crate::audit::list_events(
                db.clone(),
                crate::audit::ActivityQuery {
                    username: None,
                    since: None,
                    scope: "file",
                    limit: 20,
                },
            )
            .await
            .unwrap();
            let found = events.as_array().is_some_and(|items| {
                items.iter().any(|event| {
                    event["method"] == "edit" && event["path"] == "/edited.txt"
                }) && items.iter().any(|event| {
                    event["method"] == "upload" && event["path"] == "/uploaded.txt"
                })
            });
            if found || std::time::Instant::now() >= deadline {
                break events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        };
        let items = events.as_array().unwrap();
        assert!(items.iter().any(|event| {
            event["method"] == "edit" && event["path"] == "/edited.txt"
        }));
        assert!(items.iter().any(|event| {
            event["method"] == "upload" && event["path"] == "/uploaded.txt"
        }));
        assert!(!items.iter().any(|event| {
            event["method"] == "upload" && event["path"] == "/edited.txt"
        }));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn put_rejects_guarded_invalid_and_unaligned_bodies() {
        let fx = fixture_with_max(4);
        std::fs::create_dir(fx.root.join("folder")).unwrap();
        std::fs::write(fx.root.join("sensitive"), b"x").unwrap();

        let response = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/.DS_Store"),
            &HeaderMap::new(),
            Body::from("ignored"),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!fx.root.join(".DS_Store").exists());

        let error = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/.env"),
            &HeaderMap::new(),
            Body::from("secret"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/folder"),
            &HeaderMap::new(),
            Body::from("x"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        let error = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/large.txt"),
            &headers(&[("content-length", "5")]),
            Body::from("12345"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);

        let error = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/streamed.txt"),
            &HeaderMap::new(),
            Body::from("12345"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);

        let error = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/long.txt"),
            &headers(&[("content-length", "2")]),
            Body::from("123"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(error.detail_text(), "Body exceeds declared size");

        let error = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/short.txt"),
            &headers(&[("content-length", "4")]),
            Body::from("abc"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(error.detail_text(), "Body shorter than declared size");

        let error = handle_put(
            &fx.state,
            &meta("alice", true, false, true),
            &resolve_path(&fx.state, "/denied.txt"),
            &HeaderMap::new(),
            Body::from("x"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let streaming = Body::from_stream(futures_util::stream::once(async {
            Err::<bytes::Bytes, std::io::Error>(std::io::Error::other("broken stream"))
        }));
        let error = handle_put(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/broken.txt"),
            &HeaderMap::new(),
            streaming,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("Could not read request body"));

        let nameless = ResolvedPath {
            path: PathBuf::new(),
            rel: "/".to_string(),
        };
        let error = handle_put(
            &fx.state,
            &admin(),
            &nameless,
            &HeaderMap::new(),
            Body::from("x"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        assert!(!fx.root.join("large.txt").exists());
        assert!(!fx.root.join("streamed.txt").exists());
        assert!(!fx.root.join("long.txt").exists());
        assert!(!fx.root.join("short.txt").exists());
        assert!(!fx.root.join("broken.txt").exists());

        #[cfg(unix)]
        {
            let locked = fx.root.join("locked");
            std::fs::create_dir(&locked).unwrap();
            set_mode(&locked, 0o555);
            let error = handle_put(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/locked/new.txt"),
                &HeaderMap::new(),
                Body::from("x"),
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::FORBIDDEN);
            assert_eq!(error.technical.unwrap()["operation"], "Upload");
            let error = handle_put(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/locked/child/new.txt"),
                &HeaderMap::new(),
                Body::from("x"),
            )
            .await
            .unwrap_err();
            set_mode(&locked, 0o755);
            assert_eq!(error.status, StatusCode::FORBIDDEN);
            assert_eq!(error.technical.unwrap()["operation"], "Upload");
        }
    }

    #[tokio::test]
    async fn put_reports_injected_write_sync_and_rename_failures() {
        let fx = fixture();
        for (point, name) in [
            (test_hooks::WRITE, "injected-write.txt"),
            (test_hooks::SYNC, "injected-sync.txt"),
            (test_hooks::RENAME, "injected-rename.txt"),
        ] {
            test_hooks::fail(point);
            let error = handle_put(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, &format!("/{name}")),
                &HeaderMap::new(),
                Body::from("x"),
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(error.detail_text(), "Write failed");
            assert!(!fx.root.join(name).exists());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delete_soft_deletes_files_directories_symlinks_and_ignored_paths() {
        let fx = fixture();
        let root = resolve_path(&fx.state, "/");
        let error = handle_delete(&fx.state, &admin(), &root).await.unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        std::fs::write(fx.root.join("sensitive.env"), b"x").unwrap();
        let error = handle_delete(&fx.state, &admin(), &resolve_path(&fx.state, "/.env"))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_delete(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/missing.txt"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        std::fs::write(fx.root.join("file.txt"), b"x").unwrap();
        let error = handle_delete(
            &fx.state,
            &meta("alice", true, true, false),
            &resolve_path(&fx.state, "/file.txt"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let response = handle_delete(&fx.state, &admin(), &resolve_path(&fx.state, "/file.txt"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = json_body(response).await;
        assert_eq!(body["ok"], true);
        assert_eq!(body["count"], 1);
        assert!(!fx.root.join("file.txt").exists());
        assert!(fx.root.join(".xwing-trash").is_dir());
        assert!(fx.state.trash.transaction_count() >= 1);
        let payload = fx.state.trash.payload();
        assert!(payload["count"].as_u64().unwrap() >= 1);

        std::fs::create_dir(fx.root.join("folder")).unwrap();
        std::fs::write(fx.root.join("folder/child.txt"), b"x").unwrap();
        let response = handle_delete(&fx.state, &admin(), &resolve_path(&fx.state, "/folder"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!fx.root.join("folder").exists());

        std::fs::write(fx.root.join(".DS_Store"), b"x").unwrap();
        let response = handle_delete(&fx.state, &admin(), &resolve_path(&fx.state, "/.DS_Store"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!fx.root.join(".DS_Store").exists());

        std::fs::create_dir(fx.root.join("._cache")).unwrap();
        std::fs::write(fx.root.join("._cache/child"), b"x").unwrap();
        let response = handle_delete(&fx.state, &admin(), &resolve_path(&fx.state, "/._cache"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!fx.root.join("._cache").exists());

        let response = handle_delete(&fx.state, &admin(), &resolve_path(&fx.state, "/._missing"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        #[cfg(unix)]
        {
            std::fs::create_dir(fx.root.join("target")).unwrap();
            std::os::unix::fs::symlink("target", fx.root.join("link")).unwrap();
            let response = handle_delete(&fx.state, &admin(), &resolve_path(&fx.state, "/link"))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(!fx.root.join("link").exists());
            assert!(fx.root.join("target").is_dir());

            let locked = fx.root.join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::write(locked.join("inside.txt"), b"x").unwrap();
            set_mode(&locked, 0o555);
            let error = handle_delete(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/locked/inside.txt"),
            )
            .await
            .unwrap_err();
            set_mode(&locked, 0o755);
            assert_eq!(error.status, StatusCode::FORBIDDEN);
            assert_eq!(error.technical.unwrap()["operation"], "Delete");

            let locked_ignored = fx.root.join("locked-ignored");
            std::fs::create_dir(&locked_ignored).unwrap();
            std::fs::write(locked_ignored.join(".DS_Store"), b"x").unwrap();
            set_mode(&locked_ignored, 0o555);
            let error = handle_delete(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/locked-ignored/.DS_Store"),
            )
            .await
            .unwrap_err();
            set_mode(&locked_ignored, 0o755);
            assert_eq!(error.status, StatusCode::FORBIDDEN);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn mkcol_creates_and_rejects_existing_missing_and_locked_parents() {
        let fx = fixture();
        let response = handle_mkcol(&fx.state, &admin(), &resolve_path(&fx.state, "/made"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert!(fx.root.join("made").is_dir());

        std::fs::write(fx.root.join("file.txt"), b"x").unwrap();
        let response = handle_mkcol(&fx.state, &admin(), &resolve_path(&fx.state, "/file.txt"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        let response = handle_mkcol(&fx.state, &admin(), &resolve_path(&fx.state, "/made"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);

        let error = handle_mkcol(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/missing/child"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        let error = handle_mkcol(
            &fx.state,
            &admin(),
            &ResolvedPath {
                path: PathBuf::new(),
                rel: "/".to_string(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        std::fs::write(fx.root.join("file-parent"), b"x").unwrap();
        let error = handle_mkcol(
            &fx.state,
            &admin(),
            &ResolvedPath {
                path: fx.root.join("file-parent/child"),
                rel: "/file-parent/child".to_string(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        let response = handle_mkcol(&fx.state, &admin(), &resolve_path(&fx.state, "/.DS_Store"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert!(!fx.root.join(".DS_Store").exists());

        let error = handle_mkcol(&fx.state, &admin(), &resolve_path(&fx.state, "/.env"))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_mkcol(
            &fx.state,
            &meta("alice", true, false, true),
            &resolve_path(&fx.state, "/denied"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        #[cfg(unix)]
        {
            let locked = fx.root.join("locked");
            std::fs::create_dir(&locked).unwrap();
            set_mode(&locked, 0o555);
            let error = handle_mkcol(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/locked/child"),
            )
            .await
            .unwrap_err();
            set_mode(&locked, 0o755);
            assert_eq!(error.status, StatusCode::FORBIDDEN);
            assert_eq!(error.technical.unwrap()["operation"], "Create folder");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_and_move_reject_bad_permissions_and_destinations() {
        let fx = fixture();
        std::fs::write(fx.root.join("source.txt"), b"source").unwrap();
        std::fs::write(fx.root.join("existing.txt"), b"existing").unwrap();
        std::fs::create_dir(fx.root.join("sub")).unwrap();

        let method_copy = Method::from_bytes(b"COPY").unwrap();
        let method_move = Method::from_bytes(b"MOVE").unwrap();

        let error = handle_copy_or_move(
            &fx.state,
            &meta("alice", true, false, false),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/copy.txt")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_copy_or_move(
            &fx.state,
            &meta("alice", true, true, false),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/copy.txt")]),
            &method_move,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_copy_or_move(
            &fx.state,
            &meta("alice", true, false, true),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/copy.txt")]),
            &method_move,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        for method in [&method_copy, &method_move] {
            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &HeaderMap::new(),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &raw_header("destination", b"/bad/\xFF"),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &headers(&[("destination", "")]),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &headers(&[("destination", "//host/path")]),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &headers(&[("destination", "not a url")]),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &headers(&[("destination", "/../outside.txt")]),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::FORBIDDEN);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/missing.txt"),
                &headers(&[("destination", "/never.txt")]),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::NOT_FOUND);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &headers(&[("destination", "/missing/child.txt")]),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::CONFLICT);

            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/source.txt"),
                &headers(&[("destination", "/source.txt")]),
                method,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::FORBIDDEN);
        }

        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/"),
            &headers(&[("destination", "/root-copy")]),
            &method_move,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/sub"),
            &headers(&[("destination", "/sub/child")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        std::fs::write(fx.root.join("sub/child.txt"), b"x").unwrap();
        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/sub/child.txt"),
            &headers(&[("destination", "/sub")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/file.txt/child")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        std::fs::write(fx.root.join("file.txt"), b"x").unwrap();
        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/file.txt/child")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        std::fs::write(fx.root.join(".env"), b"x").unwrap();
        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/.env"),
            &headers(&[("destination", "/env-copy")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let error = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/.env")]),
            &method_copy,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/.DS_Store"),
            &headers(&[("destination", "/ignored-copy")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/.DS_Store"),
            &headers(&[("destination", "/ignored-move")]),
            &method_move,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/.DS_Store")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/.DS_Store")]),
            &method_move,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/existing.txt")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("existing.txt")).unwrap(),
            "source"
        );

        std::fs::write(fx.root.join("source.txt"), b"source").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/existing.txt"), ("overwrite", "F")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PRECONDITION_FAILED);

        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/existing.txt"), ("overwrite", "f")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::PRECONDITION_FAILED);

        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/existing.txt"), ("overwrite", "T")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/existing.txt"), ("overwrite", "maybe")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/existing.txt")]),
            &method_move,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(!fx.root.join("source.txt").exists());

        std::fs::write(fx.root.join("source.txt"), b"source").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "/moved.txt")]),
            &method_move,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert!(fx.root.join("moved.txt").is_file());
        assert!(!fx.root.join("source.txt").exists());

        std::fs::write(fx.root.join("source.txt"), b"source").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/source.txt"),
            &headers(&[("destination", "http://example.test/copied%20file.txt")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert!(fx.root.join("copied file.txt").is_file());

        #[cfg(unix)]
        {
            let locked = fx.root.join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::write(locked.join("inside.txt"), b"x").unwrap();
            set_mode(&locked, 0o555);
            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/locked/inside.txt"),
                &headers(&[("destination", "/moved-away.txt")]),
                &method_move,
            )
            .await
            .unwrap_err();
            set_mode(&locked, 0o755);
            assert_eq!(error.status, StatusCode::FORBIDDEN);
            assert_eq!(error.technical.unwrap()["operation"], "Move");

            std::fs::write(fx.root.join("copy-source.txt"), b"x").unwrap();
            let locked_copy = fx.root.join("locked-copy");
            std::fs::create_dir(&locked_copy).unwrap();
            set_mode(&locked_copy, 0o555);
            let error = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/copy-source.txt"),
                &headers(&[("destination", "/locked-copy/target.txt")]),
                &method_copy,
            )
            .await
            .unwrap_err();
            set_mode(&locked_copy, 0o755);
            assert_eq!(error.status, StatusCode::FORBIDDEN);
            assert_eq!(error.technical.unwrap()["operation"], "Copy");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_and_move_handle_files_directories_symlinks_and_backups() {
        let fx = fixture();
        std::fs::write(fx.root.join("file.txt"), b"content").unwrap();
        #[cfg(unix)]
        set_mode(&fx.root.join("file.txt"), 0o640);
        let method_copy = Method::from_bytes(b"COPY").unwrap();
        let method_move = Method::from_bytes(b"MOVE").unwrap();

        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/file.txt"),
            &headers(&[("destination", "/copy.txt")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("copy.txt")).unwrap(),
            "content"
        );
        #[cfg(unix)]
        assert_eq!(mode(&fx.root.join("copy.txt")), 0o640);

        std::fs::create_dir(fx.root.join("tree")).unwrap();
        std::fs::create_dir(fx.root.join("tree/child")).unwrap();
        std::fs::write(fx.root.join("tree/child/nested.txt"), b"nested").unwrap();
        std::fs::write(fx.root.join("tree/top.txt"), b"top").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/tree"),
            &headers(&[("destination", "/tree-copy")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("tree-copy/child/nested.txt")).unwrap(),
            "nested"
        );
        assert_eq!(
            std::fs::read_to_string(fx.root.join("tree-copy/top.txt")).unwrap(),
            "top"
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("file.txt", fx.root.join("link")).unwrap();
            let response = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolve_path(&fx.state, "/link"),
                &headers(&[("destination", "/link-copy")]),
                &method_copy,
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
            assert_eq!(
                std::fs::read_link(fx.root.join("link-copy")).unwrap(),
                PathBuf::from("file.txt")
            );
        }

        std::fs::write(fx.root.join("other.txt"), b"old").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/file.txt"),
            &headers(&[("destination", "/other.txt")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("other.txt")).unwrap(),
            "content"
        );
        let payload = fx.state.trash.payload();
        assert!(
            payload["transactions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tx| {
                    tx["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item["path"] == "/other.txt")
                })
        );

        std::fs::create_dir(fx.root.join("dest-dir")).unwrap();
        std::fs::write(fx.root.join("dest-dir/old.txt"), b"old").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/file.txt"),
            &headers(&[("destination", "/dest-dir")]),
            &method_copy,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(fx.root.join("dest-dir").is_file());
        assert!(!fx.root.join("dest-dir/old.txt").exists());

        std::fs::write(fx.root.join("move-me.txt"), b"move").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/move-me.txt"),
            &headers(&[("destination", "/moved-dir/target.txt")]),
            &method_move,
        )
        .await
        .unwrap_err();
        assert_eq!(response.status, StatusCode::CONFLICT);

        std::fs::create_dir(fx.root.join("move-dir")).unwrap();
        std::fs::write(fx.root.join("move-dir/a.txt"), b"a").unwrap();
        let response = handle_copy_or_move(
            &fx.state,
            &admin(),
            &resolve_path(&fx.state, "/move-dir"),
            &headers(&[("destination", "/move-done")]),
            &method_move,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        assert!(fx.root.join("move-done/a.txt").is_file());
        assert!(!fx.root.join("move-dir").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn atomic_copy_and_move_helpers_report_errors() {
        let fx = fixture();
        std::fs::write(fx.root.join("source.txt"), b"source").unwrap();

        let source = resolve_path(&fx.state, "/source.txt");
        let nameless_dest = ResolvedPath {
            path: PathBuf::new(),
            rel: "/".to_string(),
        };
        let error = copy_path_atomic(&fx.state, &admin(), &source, &nameless_dest, false)
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let missing_source = resolve_path(&fx.state, "/never.txt");
        let destination = resolve_path(&fx.state, "/copy.txt");
        let error = copy_path_atomic(&fx.state, &admin(), &missing_source, &destination, false)
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
        assert!(
            error.technical.is_some(),
            "missing source should carry a filesystem hint"
        );

        std::fs::create_dir(fx.root.join("occupied")).unwrap();
        let occupied = resolve_path(&fx.state, "/occupied");
        let error = copy_path_atomic(&fx.state, &admin(), &source, &occupied, false)
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(fx.root.join("occupied").is_dir());

        std::fs::create_dir(fx.root.join("dotted")).unwrap();
        let dotted = ResolvedPath {
            path: PathBuf::from(format!("{}/.", fx.root.join("dotted").display())),
            rel: "/dotted".to_string(),
        };
        let error = copy_path_atomic(&fx.state, &admin(), &source, &dotted, true)
            .await
            .unwrap_err();
        // Linux reports EBUSY for the dot path; macOS reports EINVAL.
        #[cfg(target_os = "linux")]
        let expected_status = StatusCode::CONFLICT;
        #[cfg(not(target_os = "linux"))]
        let expected_status = StatusCode::INTERNAL_SERVER_ERROR;
        assert_eq!(error.status, expected_status);
        assert!(fx.root.join("dotted").is_dir());

        let error = move_path_atomic(&fx.state, &admin(), &source, &dotted, true)
            .await
            .unwrap_err();
        assert_eq!(error.status, expected_status);
        assert!(fx.root.join("source.txt").is_file());

        std::fs::create_dir(fx.root.join("trailing-copy")).unwrap();
        let trailing_copy = ResolvedPath {
            path: PathBuf::from(format!("{}/", fx.root.join("trailing-copy").display())),
            rel: "/trailing-copy".to_string(),
        };
        let error = copy_path_atomic(&fx.state, &admin(), &source, &trailing_copy, true)
            .await
            .unwrap_err();
        // Linux reports ENOTDIR for a trailing separator, macOS ENOENT.
        #[cfg(target_os = "linux")]
        let expected_status = StatusCode::CONFLICT;
        #[cfg(not(target_os = "linux"))]
        let expected_status = StatusCode::NOT_FOUND;
        assert_eq!(error.status, expected_status);
        assert!(fx.root.join("trailing-copy").is_dir());

        let trailing_new = ResolvedPath {
            path: PathBuf::from(format!("{}/", fx.root.join("trailing-new").display())),
            rel: "/trailing-new".to_string(),
        };
        let error = copy_path_atomic(&fx.state, &admin(), &source, &trailing_new, false)
            .await
            .unwrap_err();
        assert_eq!(error.status, expected_status);

        std::fs::create_dir(fx.root.join("trailing-move")).unwrap();
        let trailing_move = ResolvedPath {
            path: PathBuf::from(format!("{}/", fx.root.join("trailing-move").display())),
            rel: "/trailing-move".to_string(),
        };
        let error = move_path_atomic(&fx.state, &admin(), &source, &trailing_move, true)
            .await
            .unwrap_err();
        assert_eq!(error.status, expected_status);
        assert!(fx.root.join("trailing-move").is_dir());

        let error = move_path_atomic(&fx.state, &admin(), &missing_source, &destination, false)
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn install_with_backup_rolls_back_and_dispose_backs_up() {
        let fx = fixture();
        std::fs::write(fx.root.join("staged"), b"new").unwrap();
        std::fs::write(fx.root.join("dest"), b"old").unwrap();

        let backup = install_with_backup(&fx.root.join("staged"), &fx.root.join("dest")).unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.root.join("dest")).unwrap(),
            "new"
        );
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "old");
        dispose_backup(&fx.state, &admin(), &backup, &fx.root.join("dest")).await;
        assert!(!backup.exists());
        assert!(fx.state.trash.transaction_count() >= 1);

        std::fs::write(fx.root.join("staged2"), b"new").unwrap();
        std::fs::create_dir(fx.root.join("victim")).unwrap();
        std::fs::write(fx.root.join("victim/keep.txt"), b"keep").unwrap();
        let trailing = PathBuf::from(format!("{}/", fx.root.join("victim").display()));
        let error = install_with_backup(&fx.root.join("staged2"), &trailing).unwrap_err();
        // Linux reports ENOTDIR for the trailing separator; macOS reports ENOENT.
        #[cfg(target_os = "linux")]
        let expected_kind = std::io::ErrorKind::NotADirectory;
        #[cfg(not(target_os = "linux"))]
        let expected_kind = std::io::ErrorKind::NotFound;
        assert_eq!(error.kind(), expected_kind);
        assert_eq!(
            std::fs::read_to_string(fx.root.join("victim/keep.txt")).unwrap(),
            "keep"
        );
        assert!(fx.root.join("staged2").exists());

        let error = install_with_backup(
            &fx.root.join("missing-staged"),
            &fx.root.join("missing-dest"),
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);

        let empty_dest = PathBuf::new();
        let error = install_with_backup(&fx.root.join("missing-staged"), &empty_dest).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);

        std::fs::write(fx.root.join("late"), b"late").unwrap();
        let backup =
            install_with_backup(&fx.root.join("late"), &fx.root.join("brand-new")).unwrap();
        dispose_backup(&fx.state, &admin(), &backup, &fx.root.join("brand-new")).await;
        assert!(fx.root.join("brand-new").is_file());

        let trash_file = fx.root.join(crate::config::TRASH_DIR_NAME);
        std::fs::remove_dir_all(&trash_file).unwrap();
        std::fs::write(&trash_file, b"not a directory").unwrap();
        std::fs::write(fx.root.join("backup"), b"old").unwrap();
        dispose_backup(
            &fx.state,
            &admin(),
            &fx.root.join("backup"),
            &fx.root.join("original"),
        )
        .await;
        assert!(fx.root.join("backup").exists());
        std::fs::remove_file(&trash_file).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_tree_and_remove_path_cover_each_node_kind() {
        let fx = fixture();
        std::fs::write(fx.root.join("source.txt"), b"file").unwrap();
        let source_metadata = std::fs::metadata(fx.root.join("source.txt")).unwrap();

        copy_tree(&fx.root.join("source.txt"), &fx.root.join("copy.txt")).unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.root.join("copy.txt")).unwrap(),
            "file"
        );

        std::fs::create_dir(fx.root.join("tree")).unwrap();
        std::fs::create_dir(fx.root.join("tree/child")).unwrap();
        std::fs::write(fx.root.join("tree/child/a.txt"), b"a").unwrap();
        copy_tree(&fx.root.join("tree"), &fx.root.join("tree-copy")).unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.root.join("tree-copy/child/a.txt")).unwrap(),
            "a"
        );

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("source.txt", fx.root.join("link")).unwrap();
            copy_tree(&fx.root.join("link"), &fx.root.join("link-copy")).unwrap();
            assert_eq!(
                std::fs::read_link(fx.root.join("link-copy")).unwrap(),
                PathBuf::from("source.txt")
            );
        }

        let error = copy_tree(&fx.root.join("missing"), &fx.root.join("never")).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);

        let error = copy_metadata(
            &fx.root.join("source.txt"),
            &fx.root.join("missing"),
            &source_metadata,
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);

        std::fs::write(fx.root.join("metadata-target"), b"placeholder").unwrap();
        copy_metadata(
            &fx.root.join("source.txt"),
            &fx.root.join("metadata-target"),
            &source_metadata,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(fx.root.join("metadata-target")).unwrap(),
            "placeholder"
        );

        std::fs::create_dir(fx.root.join("remove-dir")).unwrap();
        std::fs::write(fx.root.join("remove-dir/child"), b"x").unwrap();
        remove_path(&fx.root.join("remove-dir")).unwrap();
        assert!(!fx.root.join("remove-dir").exists());
        std::fs::write(fx.root.join("remove-file"), b"x").unwrap();
        remove_path(&fx.root.join("remove-file")).unwrap();
        assert!(!fx.root.join("remove-file").exists());

        #[cfg(unix)]
        {
            std::fs::create_dir(fx.root.join("remove-target")).unwrap();
            std::os::unix::fs::symlink("remove-target", fx.root.join("remove-link")).unwrap();
            remove_path(&fx.root.join("remove-link")).unwrap();
            assert!(!fx.root.join("remove-link").exists());
            assert!(fx.root.join("remove-target").is_dir());
        }

        #[cfg(unix)]
        {
            let unreadable = fx.root.join("unreadable");
            std::fs::create_dir(&unreadable).unwrap();
            std::fs::write(unreadable.join("child"), b"x").unwrap();
            set_mode(&unreadable, 0o000);
            let result = copy_tree(&unreadable, &fx.root.join("unreadable-copy"));
            set_mode(&unreadable, 0o755);
            assert!(result.is_err());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn propfind_reports_depth_children_and_filters_guard_paths() {
        let fx = fixture();
        std::fs::write(fx.root.join("hello.txt"), b"hello").unwrap();
        std::fs::create_dir(fx.root.join("sub")).unwrap();
        std::fs::write(fx.root.join("sub/child.txt"), b"child").unwrap();
        std::fs::write(fx.root.join(".DS_Store"), b"x").unwrap();
        std::fs::write(fx.root.join(".env"), b"x").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("hello.txt", fx.root.join("inside-link")).unwrap();
            std::os::unix::fs::symlink("/etc/passwd", fx.root.join("outside-link")).unwrap();
            std::os::unix::fs::symlink("missing-target", fx.root.join("broken-link")).unwrap();
            std::os::unix::fs::symlink("loop-link", fx.root.join("loop-link")).unwrap();
        }

        let root = resolve_path(&fx.state, "/");
        let response = propfind_response(&fx.state, &root, &headers(&[("depth", "1")]))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::MULTI_STATUS);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/xml; charset=utf-8"
        );
        assert_eq!(response.headers().get("dav").unwrap(), "1, 2");
        let xml = text_body(response).await;
        assert!(xml.contains("<D:href>/hello.txt</D:href>"));
        assert!(xml.contains("<D:href>/sub/</D:href>"));
        assert!(!xml.contains("/sub/child.txt"));
        assert!(!xml.contains(".DS_Store"));
        assert!(!xml.contains(".env"));
        assert!(!xml.contains(".xwing-uploads"));
        assert!(!xml.contains("outside-link"));
        assert!(!xml.contains("broken-link"));
        assert!(!xml.contains("loop-link"));
        #[cfg(unix)]
        assert!(xml.contains("<D:href>/inside-link</D:href>"));

        let zero = propfind_response(&fx.state, &root, &headers(&[("depth", "0")]))
            .await
            .unwrap();
        let xml = text_body(zero).await;
        assert!(xml.contains("<D:href>/</D:href>"));
        assert!(!xml.contains("/hello.txt"));

        let missing_depth = propfind_response(&fx.state, &root, &HeaderMap::new())
            .await
            .unwrap();
        assert!(text_body(missing_depth).await.contains("/hello.txt"));

        let invalid_depth = propfind_response(&fx.state, &root, &headers(&[("depth", "bogus")]))
            .await
            .unwrap();
        assert!(text_body(invalid_depth).await.contains("/hello.txt"));

        let non_utf8 = propfind_response(&fx.state, &root, &raw_header("depth", b"\xFF"))
            .await
            .unwrap();
        assert!(text_body(non_utf8).await.contains("/hello.txt"));

        for depth in ["infinity", "INFINITY"] {
            let response = propfind_response(&fx.state, &root, &headers(&[("depth", depth)]))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }

        let file = resolve_path(&fx.state, "/hello.txt");
        let response = propfind_response(&fx.state, &file, &headers(&[("depth", "1")]))
            .await
            .unwrap();
        let xml = text_body(response).await;
        assert!(xml.contains("<D:href>/hello.txt</D:href>"));
        assert!(!xml.contains("<D:collection/>"));
        assert!(xml.contains("<D:getcontentlength>5</D:getcontentlength>"));

        let error = propfind_response(
            &fx.state,
            &resolve_path(&fx.state, "/.DS_Store"),
            &HeaderMap::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
        let error = propfind_response(
            &fx.state,
            &resolve_path(&fx.state, "/.env"),
            &HeaderMap::new(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let missing = ResolvedPath {
            path: fx.root.join("missing"),
            rel: "/missing".to_string(),
        };
        let error = propfind_response(&fx.state, &missing, &HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        #[cfg(unix)]
        {
            let broken = resolve_path(&fx.state, "/broken-link");
            let response = propfind_response(&fx.state, &broken, &headers(&[("depth", "0")]))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::MULTI_STATUS);
            assert!(text_body(response).await.contains("broken-link"));
        }

        let outside = fx._dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("outside-child"), b"x").unwrap();
        let outside_resolved = ResolvedPath {
            path: outside,
            rel: "/".to_string(),
        };
        let response = propfind_response(&fx.state, &outside_resolved, &headers(&[("depth", "1")]))
            .await
            .unwrap();
        let xml = text_body(response).await;
        assert!(!xml.contains("outside-child"));

        let error = append_prop_response(
            &mut String::new(),
            &fx.state,
            &ResolvedPath {
                path: fx.root.join("missing-prop"),
                rel: "/missing-prop".to_string(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn propfind_reports_locked_directories_and_skips_their_children() {
        let fx = fixture();
        let locked = fx.root.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("inside.txt"), b"x").unwrap();

        set_mode(&locked, 0o444);
        let listed = resolve_path(&fx.state, "/locked");
        let response = propfind_response(&fx.state, &listed, &headers(&[("depth", "1")]))
            .await
            .unwrap();
        let xml = text_body(response).await;
        assert!(xml.contains("<D:href>/locked/</D:href>"));
        assert!(!xml.contains("inside.txt"));
        set_mode(&locked, 0o755);

        set_mode(&locked, 0o000);
        let error = propfind_response(&fx.state, &listed, &headers(&[("depth", "1")]))
            .await
            .unwrap_err();
        set_mode(&locked, 0o755);
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        assert_eq!(error.technical.unwrap()["operation"], "Read file or folder");
    }

    #[tokio::test]
    async fn semantic_audit_covers_disabled_enabled_and_anonymous_events() {
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_writer(std::io::sink)
                .finish(),
        );
        tracing::callsite::rebuild_interest_cache();
        let disabled = fixture();
        semantic_audit(
            &disabled.state,
            &admin(),
            "copy",
            "/source.txt",
            Some(json!({"destination": "/copy.txt"})),
            201,
        )
        .await;
        semantic_audit(
            &disabled.state,
            &meta("anonymous", true, true, true),
            "move",
            "/source.txt",
            None,
            204,
        )
        .await;

        let audited = audited_fixture();
        semantic_audit(&audited.state, &admin(), "delete", "/old.txt", None, 200).await;
        semantic_audit(
            &audited.state,
            &meta("anonymous", true, true, true),
            "upload",
            "/ignored.txt",
            Some(json!({"bytes": 1})),
            204,
        )
        .await;
        assert!(audited.state.audit.enabled());
    }

    #[tokio::test]
    async fn copy_and_move_reject_internal_paths() {
        let fx = fixture();
        std::fs::write(fx.root.join("note.txt"), b"hello").unwrap();
        std::fs::create_dir_all(fx.root.join(".xwing-trash")).unwrap();
        std::fs::write(fx.root.join(".xwing-trash/item"), b"x").unwrap();
        let resolved = resolve_path(&fx.state, "/note.txt");
        let internal_src = ResolvedPath {
            path: fx.root.join(".xwing-trash/item"),
            rel: "/.xwing-trash/item".to_string(),
        };
        for method in [
            Method::from_bytes(b"COPY").unwrap(),
            Method::from_bytes(b"MOVE").unwrap(),
        ] {
            let err = handle_copy_or_move(
                &fx.state,
                &admin(),
                &resolved,
                &headers(&[("destination", "/.xwing-trash/.index.json")]),
                &method,
            )
            .await
            .unwrap_err();
            assert_eq!(err.status, StatusCode::FORBIDDEN);

            let err = handle_copy_or_move(
                &fx.state,
                &admin(),
                &internal_src,
                &headers(&[("destination", "/copy.txt")]),
                &method,
            )
            .await
            .unwrap_err();
            assert_eq!(err.status, StatusCode::FORBIDDEN);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn propfind_hides_symlinks_to_sensitive_files() {
        use std::os::unix::fs::symlink;
        let fx = fixture();
        std::fs::write(fx.root.join(".env"), b"SECRET=1").unwrap();
        std::fs::create_dir_all(fx.root.join(".xwing-trash")).unwrap();
        std::fs::write(fx.root.join(".xwing-trash/item"), b"x").unwrap();
        std::fs::write(fx.root.join(".DS_Store"), b"x").unwrap();
        symlink(fx.root.join(".env"), fx.root.join("env-alias.txt")).unwrap();
        symlink(
            fx.root.join(".xwing-trash/item"),
            fx.root.join("trash-alias.txt"),
        )
        .unwrap();
        symlink(fx.root.join(".DS_Store"), fx.root.join("ds-alias.txt")).unwrap();
        let listed = resolve_path(&fx.state, "/");
        let response = propfind_response(&fx.state, &listed, &headers(&[("depth", "1")]))
            .await
            .unwrap();
        let xml = text_body(response).await;
        assert!(!xml.contains("env-alias.txt"));
        assert!(!xml.contains("trash-alias.txt"));
        assert!(!xml.contains("ds-alias.txt"));
        assert!(!xml.contains(".env"));
    }
}
