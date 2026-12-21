//! Resumable upload HTTP protocol and browser diagnostics.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Json, Response};
use bytes::Bytes;
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::auth::{self, Operation, RequestMeta};
use crate::error::{AppError, AppResult};
use crate::paths::{decode_url_path, resolve};
use crate::state::AppState;
use crate::upload::{
    SessionKind, UploadSession, UploadStore, UploadTarget, chunk_temp_file, copy_range_to_staging,
    publish, session_id_for, staging_file, valid_session_id, valid_upload_key, verify_overlap,
    verify_staged_length, write_all_at,
};

pub async fn init(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    body: Body,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    let payload = crate::routes::read_json_limited(body, 64 * 1024).await?;
    let Some(mut body) = payload.as_object().cloned() else {
        return Err(AppError::bad_request("JSON body must be an object"));
    };

    let upload_key = body
        .get("upload_key")
        .and_then(Value::as_str)
        .filter(|value| valid_upload_key(value))
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    body.insert("upload_key".to_string(), json!(upload_key));

    let raw_name = body
        .get("filename")
        .and_then(Value::as_str)
        .unwrap_or("upload");
    // `Path::file_name` never yields "." or "..", so only an empty,
    // NUL-bearing, or missing basename can reach this check.
    let filename = std::path::Path::new(raw_name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();
    if filename.is_empty() || filename.contains('\0') {
        return Err(AppError::bad_request("Invalid filename"));
    }
    if is_ignored_component(&filename) {
        return Ok(Json(json!({"ignored": true})).into_response());
    }
    if filename == ".env" || filename.starts_with(".env.") {
        return Err(AppError::bad_request("Uploading .env files is not allowed"));
    }
    let size = match body.get("size") {
        None => 0,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| AppError::bad_request("size must be an integer"))?,
    };
    let raw_dir = body
        .get("dir")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let fingerprint = match body.get("fingerprint") {
        Some(Value::Object(map)) => Value::Object(map.clone()),
        _ => json!({}),
    };
    let session_id = session_id_for(
        &meta.identity.user,
        &upload_key,
        &filename,
        size,
        &raw_dir,
        &fingerprint,
    );
    if let Some(existing) = state.uploads.get(&session_id) {
        if existing.user.as_deref() != Some(&meta.identity.user) {
            return Err(AppError::coded(
                StatusCode::FORBIDDEN,
                "NOT_OWNER",
                "Not session owner",
            ));
        }
        return Ok(Json(state.uploads.payload(&existing, None)).into_response());
    }
    if size > state.settings.max_upload_bytes {
        return Err(AppError::message(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Upload exceeds size limit",
        ));
    }
    let decoded = decode_url_path(&raw_dir)?;
    let directory = resolve(&state.settings, &decoded, true)?;
    if state.settings.is_internal_path(&directory.path) {
        return Err(AppError::not_found("Destination directory not found"));
    }
    if !directory.path.is_dir() {
        return Err(AppError::not_found("Destination directory not found"));
    }
    if state
        .settings
        .is_internal_path(&directory.path.join(&filename))
    {
        return Err(AppError::not_found("Destination directory not found"));
    }
    if directory.path.join(&filename).is_dir() {
        return Err(AppError::conflict("A folder with that name exists"));
    }
    if state.uploads.user_open_count(&meta.identity.user) >= 16 {
        return Err(AppError::message(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many concurrent uploads",
        ));
    }
    let target = UploadTarget {
        session_id,
        directory: directory.path,
        filename,
        size,
        upload_key,
        fingerprint,
    };
    let session = state.uploads.register(target, &meta.identity.user).await?;
    Ok(Json(state.uploads.payload(&session, None)).into_response())
}

pub async fn status(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Path(session_id): Path<String>,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    let session = load_session(&state.uploads, &session_id)?;
    check_owner(&session, &meta)?;
    Ok(Json(state.uploads.payload(&session, None)).into_response())
}

pub async fn legacy_put(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Path(_session_id): Path<String>,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    Err(AppError::coded(
        StatusCode::GONE,
        "LEGACY_UPLOAD_REMOVED",
        "The old upload protocol is no longer supported. Reload the page and start the upload again.",
    ))
}

pub async fn chunk(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    uri: Uri,
    body: Body,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    let session = load_session(&state.uploads, &session_id)?;
    check_owner(&session, &meta)?;
    if session.state.lock().kind == SessionKind::Complete {
        return Ok(Json(state.uploads.payload(&session, None)).into_response());
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let multipart = content_type.starts_with("multipart/form-data");
    let limit = state.uploads.max_payload(multipart);
    if let Some(raw) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
    {
        let length = raw
            .parse::<u64>()
            .map_err(|_| AppError::bad_request("Invalid Content-Length"))?;
        if length > limit {
            return Err(AppError::coded(
                StatusCode::PAYLOAD_TOO_LARGE,
                "CHUNK_TOO_LARGE",
                &format!(
                    "Request body exceeds {} bytes",
                    state.uploads.max_request_bytes
                ),
            ));
        }
    }

    let params = query_params(uri.query());
    let mut request_id = params.get("request_id").cloned().unwrap_or_default();
    let mut offset = params.get("offset").cloned();
    let mut sha = params.get("sha256").cloned();
    let mut declared = params.get("length").cloned();

    if multipart {
        let boundary = multer::parse_boundary(
            headers
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or(""),
        )
        .map_err(|_| AppError::bad_request("Invalid multipart boundary"))?;
        let mut multipart = multer::Multipart::new(body.into_data_stream(), boundary);
        let mut field_count = 0_usize;
        while let Some(mut field) = multipart
            .next_field()
            .await
            .map_err(|err| AppError::bad_request(&format!("Invalid multipart body: {err}")))?
        {
            field_count += 1;
            if field_count > 16 {
                return Err(AppError::bad_request("Too many multipart fields"));
            }
            let name = field.name().unwrap_or("").to_string();
            if name == "file" {
                // Metadata must be available by the time the file field starts.
                let offset = require_offset(offset.clone())?;
                let sha = require_sha(sha.clone())?;
                let declared = declared.clone();
                return ingest_multipart(
                    &state, &meta, &session, offset, sha, declared, request_id, field,
                )
                .await;
            }
            let text = read_field_text(&mut field).await?;
            match name.as_str() {
                "offset" => offset = Some(text),
                "sha256" => sha = Some(text),
                "length" => declared = Some(text),
                "request_id" => request_id = text,
                _ => {}
            }
        }
        return Err(AppError::bad_request("multipart field 'file' is required"));
    }

    let offset = require_offset(offset)?;
    let sha = require_sha(sha)?;
    let declared = declared;
    let response = ingest_stream(
        &state,
        &meta,
        &session,
        offset,
        sha,
        declared,
        body_stream(body),
        "binary_post",
        &request_id,
    )
    .await?;
    Ok(response)
}

#[allow(clippy::too_many_arguments)]
async fn ingest_multipart(
    state: &AppState,
    meta: &RequestMeta,
    session: &Arc<UploadSession>,
    offset: u64,
    sha: String,
    declared: Option<String>,
    request_id: String,
    field: multer::Field<'_>,
) -> Result<Response, AppError> {
    let stream = futures_util::stream::unfold(field, |mut field| async move {
        match field.chunk().await {
            Ok(Some(bytes)) => Some((Ok::<Bytes, std::io::Error>(bytes), field)),
            Ok(None) => None,
            Err(err) => Some((Err(std::io::Error::other(err.to_string())), field)),
        }
    });
    ingest_stream(
        state,
        meta,
        session,
        offset,
        sha,
        declared,
        stream,
        "multipart_post",
        &request_id,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn ingest_stream<S>(
    state: &AppState,
    meta: &RequestMeta,
    session: &Arc<UploadSession>,
    offset: u64,
    sha: String,
    declared: Option<String>,
    stream: S,
    transport: &str,
    request_id: &str,
) -> Result<Response, AppError>
where
    S: futures_util::Stream<Item = Result<Bytes, std::io::Error>>,
{
    if offset > session.size {
        return Err(AppError::bad_request("offset out of range"));
    }
    let declared_length = match declared {
        Some(value) => {
            let length = value
                .parse::<u64>()
                .map_err(|_| AppError::bad_request("length must be an integer"))?;
            if length == 0 {
                return Err(AppError::bad_request("Empty chunk"));
            }
            Some(length)
        }
        None => None,
    };
    let remaining = session.size - offset;
    if let Some(length) = declared_length
        && length > remaining
    {
        return Err(AppError::message(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Chunk exceeds remaining upload size",
        ));
    }

    futures_util::pin_mut!(stream);
    let _write_guard = session.chunk_lock.lock().await;
    let overlaps = match declared_length {
        Some(length) => {
            let session_state = session.state.lock();
            session_state.ranges.overlaps(offset, offset + length)
        }
        // Without a declared length the eventual extent is unknown, so the
        // direct path cannot prove it will not overwrite a credited range.
        None => true,
    };

    let mut hasher = Sha256::new();
    let mut written = 0_u64;

    if !overlaps {
        // `overlaps` is only false when a declared length exists.
        let declared = declared_length.unwrap();
        let file = staging_file(session)?;
        let mut direct = DirectSink {
            file: file.clone(),
            offset,
            written: 0,
        };
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(body_read_error)?;
            if written + chunk.len() as u64 > declared {
                return Err(AppError::bad_request(
                    "Body length does not match declaration",
                ));
            }
            written += chunk.len() as u64;
            check_chunk_bounds(written, remaining, state.uploads.max_request_bytes)?;
            direct.write(&chunk)?;
            hasher.update(&chunk);
        }
        finish_digest(&hasher, &sha)?;
        finish_length(written, declared_length)?;
        // The direct path requires a declared length, and `finish_length`
        // rejects zero against that positive declaration.
        // Credit is a durable claim: flush the staged bytes before writing the
        // manifest that says this range is committed.
        let file_for_sync = file.clone();
        tokio::task::spawn_blocking(move || file_for_sync.sync_data())
            .await?
            .map_err(upload_io_error)?;
        {
            let mut session_state = session.state.lock();
            if session_state.closing {
                return Err(AppError::conflict("Upload session is closing"));
            }
            session_state.ranges.add(offset, offset + written);
            session_state.updated_at = crate::upload::unix_now();
        }
        let uploads = state.uploads.clone();
        let session_for_persist = session.clone();
        tokio::task::spawn_blocking(move || uploads.persist(&session_for_persist)).await??;
        return Ok(chunk_response(
            state, session, written, offset, request_id, transport,
        ));
    }

    let mut temp = chunk_temp_file(&state.settings)?;
    {
        use std::io::Write;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(body_read_error)?;
            written += chunk.len() as u64;
            check_chunk_bounds(written, remaining, state.uploads.max_request_bytes)?;
            temp.write_all(&chunk).map_err(upload_io_error)?;
            hasher.update(&chunk);
        }
    }
    finish_digest(&hasher, &sha)?;
    finish_length(written, declared_length)?;
    if written == 0 {
        return Err(AppError::bad_request("Empty chunk"));
    }
    let session_for_stage = session.clone();
    let end = offset + written;
    tokio::task::spawn_blocking(move || -> AppResult<()> {
        let temp_path: PathBuf = temp.path().to_path_buf();
        temp.as_file_mut().sync_all().map_err(upload_io_error)?;
        verify_overlap(&session_for_stage, offset, end, &temp_path)?;
        copy_range_to_staging(&session_for_stage, &temp_path, offset, end)?;
        staging_file(&session_for_stage)?
            .sync_data()
            .map_err(upload_io_error)?;
        Ok(())
    })
    .await??;
    {
        let mut session_state = session.state.lock();
        if session_state.closing {
            return Err(AppError::conflict("Upload session is closing"));
        }
        session_state.ranges.add(offset, offset + written);
        session_state.updated_at = crate::upload::unix_now();
    }
    let uploads = state.uploads.clone();
    let session_for_persist = session.clone();
    tokio::task::spawn_blocking(move || uploads.persist(&session_for_persist)).await??;
    let _ = meta;
    Ok(chunk_response(
        state, session, written, offset, request_id, transport,
    ))
}

fn chunk_response(
    state: &AppState,
    session: &Arc<UploadSession>,
    written: u64,
    offset: u64,
    request_id: &str,
    transport: &str,
) -> Response {
    let mut extras = Map::new();
    extras.insert("received".to_string(), json!(written));
    extras.insert("next_offset".to_string(), json!(offset + written));
    extras.insert("request_id".to_string(), json!(request_id));
    extras.insert("transport".to_string(), json!(transport));
    Json(state.uploads.payload(session, Some(extras))).into_response()
}

fn upload_io_error(error: std::io::Error) -> AppError {
    AppError::from_io(&error, "Upload failed")
}

fn body_read_error(error: std::io::Error) -> AppError {
    AppError::bad_request(&format!("Could not read request body: {error}"))
}

fn multipart_field_error(error: multer::Error) -> AppError {
    AppError::bad_request(&format!("Invalid multipart field: {error}"))
}

struct DirectSink {
    file: Arc<std::fs::File>,
    offset: u64,
    written: u64,
}

impl DirectSink {
    fn write(&mut self, bytes: &[u8]) -> AppResult<()> {
        write_all_at(&self.file, bytes, self.offset + self.written).map_err(upload_io_error)?;
        self.written += bytes.len() as u64;
        Ok(())
    }
}

fn check_chunk_bounds(written: u64, remaining: u64, max_request: u64) -> AppResult<()> {
    if written > remaining {
        return Err(AppError::message(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Chunk exceeds remaining upload size",
        ));
    }
    if written > max_request {
        return Err(AppError::coded(
            StatusCode::PAYLOAD_TOO_LARGE,
            "CHUNK_TOO_LARGE",
            "Chunk exceeds the server request limit",
        ));
    }
    Ok(())
}

fn finish_digest(hasher: &Sha256, expected: &str) -> AppResult<()> {
    let digest = hex::encode(hasher.clone().finalize());
    if digest != expected.to_ascii_lowercase() {
        return Err(AppError::coded(
            StatusCode::BAD_REQUEST,
            "DIGEST_MISMATCH",
            "The chunk did not survive the transfer intact",
        ));
    }
    Ok(())
}

fn finish_length(written: u64, declared: Option<u64>) -> AppResult<()> {
    if let Some(declared) = declared
        && written != declared
    {
        return Err(AppError::bad_request(
            "Body length does not match declaration",
        ));
    }
    Ok(())
}

pub async fn complete(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Path(session_id): Path<String>,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    let session = load_session(&state.uploads, &session_id)?;
    check_owner(&session, &meta)?;
    if session.state.lock().kind == SessionKind::Complete {
        return Ok(Json(state.uploads.payload(&session, None)).into_response());
    }
    let _guard = session.chunk_lock.lock().await;
    if session.state.lock().kind == SessionKind::Complete {
        return Ok(Json(state.uploads.payload(&session, None)).into_response());
    }
    {
        let mut session_state = session.state.lock();
        if session_state.closing {
            return Err(AppError::conflict("Upload session is closing"));
        }
        if !session_state.ranges.covers(session.size) {
            let missing = session_state.ranges.missing(session.size);
            return Err(AppError::coded(
                StatusCode::BAD_REQUEST,
                "UPLOAD_INCOMPLETE",
                &format!("Upload incomplete, missing ranges: {missing:?}"),
            ));
        }
        session_state.closing = true;
    }
    if let Err(err) = verify_staged_length(&session) {
        session.state.lock().closing = false;
        return Err(err);
    }
    let existed = tokio::fs::metadata(session.directory.join(&session.filename))
        .await
        .is_ok();
    let result = tokio::task::spawn_blocking({
        let session = session.clone();
        let mode = state.settings.default_file_mode;
        move || publish(&session, mode)
    })
    .await;
    let result = finish_publish(result, &session);
    if let Err(err) = result {
        session.state.lock().closing = false;
        return Err(AppError::coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            "FINALIZE_FAILED",
            &format!("Upload finalize failed: {}", err.detail_text()),
        ));
    }
    {
        let mut session_state = session.state.lock();
        session_state.kind = SessionKind::Complete;
        session_state.closing = false;
        session_state.updated_at = crate::upload::unix_now();
    }
    if let Err(err) = state.uploads.persist(&session) {
        warn!(session = session.id, error = %err.detail, "could not persist completed upload session");
    }
    state
        .metrics
        .uploads_completed
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let audit_path = crate::paths::rel_path(
        &state.settings.root_dir,
        &session.directory.join(&session.filename),
    );
    let action = if existed { "edit" } else { "upload" };
    crate::routes::ops::semantic_audit(
        &state,
        &meta,
        action,
        &audit_path,
        Some(json!({ "bytes": session.size, "resumable": true })),
        200,
    )
    .await;
    info!(user = %meta.identity.user, session = session.id, path = %session.filename, "upload complete");
    Ok(Json(json!({
        "path": session.filename,
        "size": session.size,
        "verified": true,
    }))
    .into_response())
}

fn finish_publish(
    result: Result<AppResult<()>, tokio::task::JoinError>,
    session: &UploadSession,
) -> AppResult<()> {
    match result {
        Ok(result) => result,
        Err(error) => {
            session.state.lock().closing = false;
            Err(AppError::message(
                StatusCode::INTERNAL_SERVER_ERROR,
                &error.to_string(),
            ))
        }
    }
}

pub async fn cancel(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Path(session_id): Path<String>,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    let session = load_session(&state.uploads, &session_id)?;
    check_owner(&session, &meta)?;
    let _guard = session.chunk_lock.lock().await;
    state.uploads.drop_session(&session, true).await;
    Ok(Json(json!({"ok": true})).into_response())
}

fn load_session(store: &UploadStore, id: &str) -> AppResult<Arc<UploadSession>> {
    if !valid_session_id(id) {
        return Err(AppError::coded(
            StatusCode::NOT_FOUND,
            "SESSION_LOST",
            "Upload session not found",
        ));
    }
    store.get(id).ok_or_else(|| {
        AppError::coded(
            StatusCode::NOT_FOUND,
            "SESSION_LOST",
            "Upload session not found",
        )
    })
}

fn check_owner(session: &UploadSession, meta: &RequestMeta) -> AppResult<()> {
    if let Some(owner) = session.user.as_deref()
        && owner != meta.identity.user
    {
        return Err(AppError::coded(
            StatusCode::FORBIDDEN,
            "NOT_OWNER",
            "Not session owner",
        ));
    }
    Ok(())
}

fn require_offset(value: Option<String>) -> AppResult<u64> {
    let Some(value) = value else {
        return Err(AppError::bad_request("offset is required"));
    };
    value
        .parse::<u64>()
        .map_err(|_| AppError::bad_request("offset must be an integer"))
}

fn require_sha(value: Option<String>) -> AppResult<String> {
    let Some(value) = value else {
        return Err(AppError::coded(
            StatusCode::BAD_REQUEST,
            "MISSING_DIGEST",
            "A SHA-256 digest is required for every chunk",
        ));
    };
    let value = value.trim().to_ascii_lowercase();
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(AppError::coded(
            StatusCode::BAD_REQUEST,
            "MISSING_DIGEST",
            "A SHA-256 digest is required for every chunk",
        ));
    }
    Ok(value)
}

fn query_params(query: Option<&str>) -> HashMap<String, String> {
    let mut params = HashMap::new();
    if let Some(query) = query {
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            params.insert(key.into_owned(), value.into_owned());
        }
    }
    params
}

async fn read_field_text(field: &mut multer::Field<'_>) -> AppResult<String> {
    let mut data = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(multipart_field_error)? {
        if data.len() + chunk.len() > 4096 {
            return Err(AppError::bad_request("Multipart field is too large"));
        }
        data.extend_from_slice(&chunk);
    }
    String::from_utf8(data).map_err(|_| AppError::bad_request("Multipart field is not UTF-8"))
}

fn body_stream(
    body: Body,
) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Unpin {
    body.into_data_stream()
        .map(|result| result.map_err(std::io::Error::other))
}

fn is_ignored_component(name: &str) -> bool {
    crate::paths::is_ignored_component(name)
}

pub async fn diagnostics_post(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Write)?;
    if let Some(raw) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
    {
        let length = raw
            .parse::<u64>()
            .map_err(|_| AppError::bad_request("Invalid Content-Length"))?;
        if length > 16 * 1024 {
            return Err(AppError::message(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Diagnostic report is too large",
            ));
        }
    }
    let payload = crate::routes::read_json_limited(body, 16 * 1024).await?;
    let Some(payload) = payload.as_object() else {
        return Err(AppError::bad_request("JSON body must be an object"));
    };
    let allowed = [
        "event",
        "upload_id",
        "filename",
        "size",
        "chunk_bytes",
        "concurrency",
        "transport",
        "protocol",
        "status",
        "code",
        "message",
        "attempts",
        "retries",
        "elapsed_ms",
    ];
    let mut report = Map::new();
    for key in allowed {
        if let Some(value) = payload.get(key)
            && (value.is_string() || value.is_number() || value.is_boolean() || value.is_null())
        {
            let value = if let Some(text) = value.as_str() {
                json!(text.chars().take(512).collect::<String>())
            } else {
                value.clone()
            };
            report.insert(key.to_string(), value);
        }
    }
    report.insert("user".to_string(), json!(meta.identity.user));
    report.insert(
        "user_agent".to_string(),
        json!(
            headers
                .get(header::USER_AGENT)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .chars()
                .take(512)
                .collect::<String>()
        ),
    );
    report.insert("received_at".to_string(), json!(crate::upload::unix_now()));
    {
        let mut diagnostics = state.diagnostics.lock();
        if diagnostics.len() >= 50 {
            diagnostics.pop_front();
        }
        diagnostics.push_back(Value::Object(report.clone()));
    }
    let report = Value::Object(report);
    info!(report = %report, "upload diagnostics");
    Ok(Json(json!({"ok": true})).into_response())
}

pub async fn diagnostics_get(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    crate::auth::admin_identity(&meta.identity, &state.settings)?;
    let reports: Vec<Value> = state.diagnostics.lock().iter().cloned().collect();
    Ok(Json(json!({"reports": reports})).into_response())
}

pub async fn cleanup_loop(store: Arc<UploadStore>) {
    loop {
        reclaim_stale(&store).await;
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
    }
}

async fn reclaim_stale(store: &UploadStore) {
    match store.sweep().await {
        0 => {}
        count => info!(count, "reclaimed stale upload sessions"),
    }
}

#[cfg(test)]
mod http_tests {
    use super::*;
    use std::path::Path as StdPath;
    #[cfg(unix)]
    use std::sync::Arc;

    use axum::extract::{Extension, State};
    use axum::http::HeaderValue;
    use serde_json::Value;
    use tempfile::TempDir;

    use crate::auth::Identity;
    use crate::config::{Settings, UserPerms};

    struct Fixture {
        _dir: TempDir,
        state: AppState,
    }

    impl Fixture {
        fn new() -> Self {
            Self::build(|_| {})
        }

        fn build(configure: impl FnOnce(&mut Settings)) -> Self {
            Self::seeded(configure, |_| {})
        }

        fn seeded(configure: impl FnOnce(&mut Settings), seed: impl FnOnce(&Settings)) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().join("root");
            std::fs::create_dir(&root).unwrap();
            std::fs::create_dir(root.join("sub")).unwrap();
            let mut settings = Settings::new(root);
            configure(&mut settings);
            settings.validate().unwrap();
            seed(&settings);
            let state = AppState::new(settings).unwrap();
            Self { _dir: dir, state }
        }

        fn root(&self) -> &StdPath {
            &self.state.settings.root_dir
        }
    }

    fn identity(user: &str, write: bool) -> Identity {
        Identity {
            user: user.to_string(),
            authenticated: true,
            trusted_header: true,
            perms: UserPerms {
                read: true,
                write,
                delete: write,
            },
        }
    }

    fn meta(user: &str) -> RequestMeta {
        RequestMeta::new(identity(user, true), None, None, "test-request".to_string())
    }

    fn read_only_meta(user: &str) -> RequestMeta {
        RequestMeta::new(
            identity(user, false),
            None,
            None,
            "test-request".to_string(),
        )
    }

    fn admin_meta(user: &str) -> RequestMeta {
        RequestMeta::new(identity(user, true), None, None, "test-request".to_string())
    }

    fn sha(data: &[u8]) -> String {
        hex::encode(Sha256::digest(data))
    }

    fn init_payload(filename: &str, size: u64, key: &str, dir: &str) -> Value {
        json!({
            "upload_key": key,
            "filename": filename,
            "size": size,
            "dir": dir,
            "fingerprint": {"name": filename, "size": size},
        })
    }

    async fn init_body(
        state: &AppState,
        meta: &RequestMeta,
        body: Value,
    ) -> Result<Response, AppError> {
        init(
            State(state.clone()),
            Extension(meta.clone()),
            Body::from(body.to_string()),
        )
        .await
    }

    async fn init_raw(
        state: &AppState,
        meta: &RequestMeta,
        body: impl Into<Body>,
    ) -> Result<Response, AppError> {
        init(State(state.clone()), Extension(meta.clone()), body.into()).await
    }

    async fn chunk_body(
        state: &AppState,
        meta: &RequestMeta,
        id: &str,
        query: &str,
        headers: HeaderMap,
        body: impl Into<Body>,
    ) -> Result<Response, AppError> {
        let uri: Uri = format!("http://localhost/_upload/{id}/chunk?{query}")
            .parse()
            .unwrap();
        chunk(
            State(state.clone()),
            Extension(meta.clone()),
            Path(id.to_string()),
            headers,
            uri,
            body.into(),
        )
        .await
    }

    fn chunk_headers(content_type: Option<&str>, content_length: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(value) = content_type {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_str(value).unwrap());
        }
        if let Some(value) = content_length {
            headers.insert(
                header::CONTENT_LENGTH,
                HeaderValue::from_str(value).unwrap(),
            );
        }
        headers
    }

    async fn binary_chunk_body(
        state: &AppState,
        meta: &RequestMeta,
        id: &str,
        query: &str,
        body: impl Into<Body>,
    ) -> Result<Response, AppError> {
        chunk_body(state, meta, id, query, chunk_headers(None, None), body).await
    }

    async fn json_body(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn expect_error(result: Result<Response, AppError>) -> AppError {
        match result {
            Ok(response) => panic!("expected an error, got status {}", response.status()),
            Err(error) => error,
        }
    }

    fn assert_code(error: &AppError, status: StatusCode, code: &str) {
        assert_eq!(error.status, status, "detail: {:?}", error.detail);
        assert_eq!(
            error.detail.get("code").and_then(Value::as_str),
            Some(code),
            "detail: {:?}",
            error.detail
        );
    }

    async fn create_session(fixture: &Fixture, user: &str, filename: &str, size: u64) -> String {
        let response = init_body(
            &fixture.state,
            &meta(user),
            init_payload(filename, size, "test-key-12345678", "/sub"),
        )
        .await
        .expect("init should succeed");
        json_body(response).await["upload_id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn multipart(boundary: &str, parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (name, filename, data) in parts {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            match filename {
                Some(filename) => body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
                    )
                    .as_bytes(),
                ),
                None => body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                ),
            }
            body.extend_from_slice(data);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        body
    }

    #[tokio::test]
    async fn binary_upload_round_trip_status_complete_and_cancel() {
        let fixture = Fixture::new();
        let alice = meta("alice");
        let body = b"resumable payload";
        let payload = init_payload(
            "nested/hello.txt",
            body.len() as u64,
            "key-12345678",
            "/sub",
        );

        let response = init_body(&fixture.state, &alice, payload.clone())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let init = json_body(response).await;
        let id = init["upload_id"].as_str().unwrap().to_string();
        assert_eq!(id.len(), 32);
        assert_eq!(init["state"], "open");
        assert_eq!(init["size"], body.len());
        assert_eq!(init["chunk_policy"]["max_concurrency"], 2);
        assert_eq!(init["transport_order"][0], "binary_post");
        assert!(init["expires_at"].as_f64().unwrap() > 0.0);

        // Re-initialising the same logical upload returns the same session.
        let response = init_body(&fixture.state, &alice, payload).await.unwrap();
        assert_eq!(json_body(response).await["upload_id"], id);

        let response = status(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["received"], 0);

        let error = expect_error(
            legacy_put(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
            )
            .await,
        );
        assert_code(&error, StatusCode::GONE, "LEGACY_UPLOAD_REMOVED");

        let digest = sha(body);
        let response = binary_chunk_body(
            &fixture.state,
            &alice,
            &id,
            &format!(
                "offset=0&sha256={digest}&length={}&request_id=req-1",
                body.len()
            ),
            body.to_vec(),
        )
        .await
        .unwrap();
        let chunk = json_body(response).await;
        assert_eq!(chunk["received"], body.len());
        assert_eq!(chunk["next_offset"], body.len());
        assert_eq!(chunk["request_id"], "req-1");
        assert_eq!(chunk["transport"], "binary_post");
        assert_eq!(chunk["ranges"], json!([[0, body.len()]]));

        let response = status(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["received"], body.len());

        let response = complete(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let completed = json_body(response).await;
        assert_eq!(completed["path"], "hello.txt");
        assert_eq!(completed["size"], body.len());
        assert_eq!(completed["verified"], true);
        assert_eq!(
            std::fs::read(fixture.root().join("sub/hello.txt")).unwrap(),
            body.to_vec()
        );

        // Complete and chunk are idempotent once a session is complete.
        let response = complete(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["state"], "complete");
        let response = binary_chunk_body(&fixture.state, &alice, &id, "offset=0", Body::empty())
            .await
            .unwrap();
        assert_eq!(json_body(response).await["state"], "complete");

        let response = cancel(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["ok"], true);
        let error = expect_error(
            status(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
            )
            .await,
        );
        assert_code(&error, StatusCode::NOT_FOUND, "SESSION_LOST");
    }

    #[tokio::test]
    async fn init_validation_and_filesystem_boundaries() {
        let fixture = Fixture::new();
        let alice = meta("alice");

        for body in [
            json!([1, 2, 3]),
            json!({"filename": "/", "size": 1, "dir": "/"}),
            json!({"filename": "a\u{0}b", "size": 1, "dir": "/"}),
            json!({"filename": "x.txt", "size": "big", "dir": "/"}),
            json!({"filename": ".env", "size": 1, "dir": "/"}),
            json!({"filename": ".env.local", "size": 1, "dir": "/"}),
            json!({"filename": "x.txt", "size": 1, "dir": "/%FF"}),
            json!({"filename": "x.txt", "size": 1, "dir": "/../escape"}),
            json!({"filename": "x.txt", "size": 1, "dir": "/missing"}),
            json!({"filename": "x.txt", "size": 1, "dir": "/.xwing-uploads"}),
            json!({"filename": ".xwing-trash", "size": 1, "dir": "/"}),
            json!({"filename": "sub", "size": 1, "dir": "/"}),
            json!({"filename": "big.txt", "size": u64::MAX, "dir": "/"}),
        ] {
            let error = expect_error(init_body(&fixture.state, &alice, body.clone()).await);
            assert!(
                error.status.is_client_error(),
                "{body}: {} {:?}",
                error.status,
                error.detail
            );
        }

        let error = expect_error(init_raw(&fixture.state, &alice, "{").await);
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        let error = expect_error(init_raw(&fixture.state, &alice, "").await);
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        let error = expect_error(init_raw(&fixture.state, &alice, vec![b'x'; 64 * 1024 + 1]).await);
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);

        for ignored in [".DS_Store", "._resource", "Thumbs.db", "__MACOSX"] {
            let response = init_body(
                &fixture.state,
                &alice,
                json!({"filename": ignored, "size": 1, "dir": "/"}),
            )
            .await
            .unwrap();
            assert_eq!(json_body(response).await["ignored"], true, "{ignored}");
        }

        // Omitted size and directory fields default to zero and the root.
        let response = init_body(&fixture.state, &alice, json!({"filename": "only-name.txt"}))
            .await
            .unwrap();
        let defaulted = json_body(response).await;
        assert_eq!(defaulted["size"], 0);
        assert_eq!(defaulted["state"], "open");

        // A missing filename falls back to "upload", a non-string is ignored,
        // and an invalid key is replaced with a fresh uuid.
        let response = init_body(
            &fixture.state,
            &alice,
            json!({"size": 0, "dir": "/sub", "upload_key": "short"}),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["size"], 0);
        assert_eq!(payload["state"], "open");
        assert_eq!(payload["upload_id"].as_str().unwrap().len(), 32);

        let response = init_body(
            &fixture.state,
            &alice,
            json!({"filename": 7, "size": 0, "dir": "/sub"}),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["state"], "open");
    }

    #[tokio::test]
    async fn init_ownership_concurrency_and_persist_failures() {
        let fixture = Fixture::new();
        let alice = meta("alice");
        let bob = meta("bob");
        let key = "ownership-key-123";

        // Seed a session whose derived id belongs to bob but is owned by alice.
        let derived = session_id_for("bob", key, "owned.txt", 3, "/sub", &Value::Null);
        fixture
            .state
            .uploads
            .register(
                UploadTarget {
                    session_id: derived,
                    directory: fixture.root().join("sub"),
                    filename: "owned.txt".to_string(),
                    size: 3,
                    upload_key: key.to_string(),
                    fingerprint: Value::Null,
                },
                "alice",
            )
            .await
            .unwrap();
        let error = expect_error(
            init_body(
                &fixture.state,
                &bob,
                json!({"upload_key": key, "filename": "owned.txt", "size": 3, "dir": "/sub"}),
            )
            .await,
        );
        assert_code(&error, StatusCode::FORBIDDEN, "NOT_OWNER");

        // Sixteen open sessions fill the per-user concurrency allowance.
        for index in 0..16 {
            fixture
                .state
                .uploads
                .register(
                    UploadTarget {
                        session_id: format!("{index:032x}"),
                        directory: fixture.root().join("sub"),
                        filename: format!("owned-{index}.txt"),
                        size: 0,
                        upload_key: format!("concurrent-key-{index:08}"),
                        fingerprint: Value::Null,
                    },
                    "alice",
                )
                .await
                .unwrap();
        }
        let error = expect_error(
            init_body(
                &fixture.state,
                &alice,
                init_payload("one-more.txt", 0, "one-more-key-123", "/sub"),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);

        // A failed manifest write surfaces as an init error.
        let fixture = Fixture::new();
        std::fs::remove_dir_all(fixture.state.settings.upload_state_dir()).unwrap();
        let error = expect_error(
            init_body(
                &fixture.state,
                &alice,
                init_payload("lost.txt", 0, "lost-key-12345678", "/sub"),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn status_chunk_complete_cancel_authorization_and_missing_sessions() {
        let fixture = Fixture::new();
        let alice = meta("alice");
        let bob = meta("bob");
        let read_only = read_only_meta("carol");

        let id = fixture
            .state
            .uploads
            .register(
                UploadTarget {
                    session_id: "1".repeat(32),
                    directory: fixture.root().join("sub"),
                    filename: "owned.txt".to_string(),
                    size: 4,
                    upload_key: "owner-check-key-1".to_string(),
                    fingerprint: Value::Null,
                },
                "alice",
            )
            .await
            .unwrap()
            .id
            .clone();

        for error in [
            expect_error(
                status(
                    State(fixture.state.clone()),
                    Extension(read_only.clone()),
                    Path(id.clone()),
                )
                .await,
            ),
            expect_error(
                legacy_put(
                    State(fixture.state.clone()),
                    Extension(read_only.clone()),
                    Path(id.clone()),
                )
                .await,
            ),
            expect_error(
                binary_chunk_body(&fixture.state, &read_only, &id, "offset=0", Body::empty()).await,
            ),
            expect_error(
                complete(
                    State(fixture.state.clone()),
                    Extension(read_only.clone()),
                    Path(id.clone()),
                )
                .await,
            ),
            expect_error(
                cancel(
                    State(fixture.state.clone()),
                    Extension(read_only.clone()),
                    Path(id.clone()),
                )
                .await,
            ),
            expect_error(
                diagnostics_post(
                    State(fixture.state.clone()),
                    Extension(read_only.clone()),
                    HeaderMap::new(),
                    Body::from("{}"),
                )
                .await,
            ),
        ] {
            assert_eq!(error.status, StatusCode::FORBIDDEN);
        }

        for handler in ["status", "chunk", "complete", "cancel"] {
            let result = match handler {
                "status" => {
                    status(
                        State(fixture.state.clone()),
                        Extension(bob.clone()),
                        Path(id.clone()),
                    )
                    .await
                }
                "chunk" => {
                    binary_chunk_body(&fixture.state, &bob, &id, "offset=0", Body::empty()).await
                }
                "complete" => {
                    complete(
                        State(fixture.state.clone()),
                        Extension(bob.clone()),
                        Path(id.clone()),
                    )
                    .await
                }
                _ => {
                    cancel(
                        State(fixture.state.clone()),
                        Extension(bob.clone()),
                        Path(id.clone()),
                    )
                    .await
                }
            };
            let error = expect_error(result);
            assert_code(&error, StatusCode::FORBIDDEN, "NOT_OWNER");
        }

        for missing in ["short".to_string(), "a".repeat(32)] {
            for handler in ["status", "chunk", "complete", "cancel"] {
                let result = match handler {
                    "status" => {
                        status(
                            State(fixture.state.clone()),
                            Extension(alice.clone()),
                            Path(missing.to_string()),
                        )
                        .await
                    }
                    "chunk" => {
                        binary_chunk_body(
                            &fixture.state,
                            &alice,
                            &missing,
                            "offset=0",
                            Body::empty(),
                        )
                        .await
                    }
                    "complete" => {
                        complete(
                            State(fixture.state.clone()),
                            Extension(alice.clone()),
                            Path(missing.to_string()),
                        )
                        .await
                    }
                    _ => {
                        cancel(
                            State(fixture.state.clone()),
                            Extension(alice.clone()),
                            Path(missing.to_string()),
                        )
                        .await
                    }
                };
                assert_code(&expect_error(result), StatusCode::NOT_FOUND, "SESSION_LOST");
            }
        }

        let response = cancel(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["ok"], true);
        assert!(fixture.state.uploads.get(&id).is_none());
    }

    fn streamed_body(chunks: Vec<Vec<u8>>) -> Body {
        Body::from_stream(futures_util::stream::iter(
            chunks
                .into_iter()
                .map(|chunk| Ok::<Bytes, std::io::Error>(Bytes::from(chunk))),
        ))
    }

    fn failing_body() -> Body {
        Body::from_stream(futures_util::stream::iter(vec![
            Err::<Bytes, std::io::Error>(std::io::Error::other("body broke")),
        ]))
    }

    #[tokio::test]
    async fn chunk_binary_validation_digest_and_length_errors() {
        let fixture = Fixture::new();
        let alice = meta("alice");
        let id = create_session(&fixture, "alice", "errors.bin", 10).await;
        let digest = sha(b"0123456789");

        let uri: Uri = format!("http://localhost/_upload/{id}/chunk")
            .parse()
            .unwrap();
        let error = expect_error(
            chunk(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
                HeaderMap::new(),
                uri,
                Body::empty(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        for (query, expected_status, expected_text) in [
            (String::new(), StatusCode::BAD_REQUEST, "offset"),
            ("offset=x".to_string(), StatusCode::BAD_REQUEST, "integer"),
            (
                format!("offset=99&sha256={digest}"),
                StatusCode::BAD_REQUEST,
                "out of range",
            ),
            ("offset=0".to_string(), StatusCode::BAD_REQUEST, "digest"),
            (
                "offset=0&sha256=short".to_string(),
                StatusCode::BAD_REQUEST,
                "digest",
            ),
            (
                format!("offset=0&sha256={}", "g".repeat(64)),
                StatusCode::BAD_REQUEST,
                "digest",
            ),
            (
                format!("offset=0&sha256={digest}&length=x"),
                StatusCode::BAD_REQUEST,
                "integer",
            ),
            (
                format!("offset=0&sha256={digest}&length=0"),
                StatusCode::BAD_REQUEST,
                "empty chunk",
            ),
            (
                format!("offset=0&sha256={digest}&length=11"),
                StatusCode::PAYLOAD_TOO_LARGE,
                "remaining",
            ),
        ] {
            let error = expect_error(
                binary_chunk_body(&fixture.state, &alice, &id, &query, b"0123456789".to_vec())
                    .await,
            );
            assert_eq!(error.status, expected_status, "{query}: {:?}", error.detail);
            assert!(
                error
                    .detail_text()
                    .to_ascii_lowercase()
                    .contains(expected_text),
                "{query}: {:?}",
                error.detail
            );
        }

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={digest}&length=10"),
                chunk_headers(None, Some("abc")),
                b"0123456789".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("Content-Length"));

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={digest}&length=10"),
                chunk_headers(None, Some("999999999")),
                b"0123456789".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_code(&error, StatusCode::PAYLOAD_TOO_LARGE, "CHUNK_TOO_LARGE");

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=10", sha(b"nope")),
                b"0123456789".to_vec(),
            )
            .await,
        );
        assert_code(&error, StatusCode::BAD_REQUEST, "DIGEST_MISMATCH");

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=5", sha(b"0123456789")),
                b"0123456789".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("does not match declaration"));

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=10", sha(b"01234567")),
                streamed_body(vec![b"0123".to_vec(), b"4567".to_vec()]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("does not match declaration"));

        let empty_digest = sha(b"");
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={empty_digest}"),
                Body::empty(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("Empty chunk"));

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=8&sha256={}", sha(b"abc")),
                b"abc".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(error.detail_text().contains("remaining"));

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"")),
                failing_body(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("Could not read request body"));

        let header_id = create_session(&fixture, "alice", "headers-ok.bin", 4).await;
        let response = chunk_body(
            &fixture.state,
            &alice,
            &header_id,
            &format!("offset=0&sha256={}&length=4", sha(b"data")),
            chunk_headers(None, Some("4")),
            b"data".to_vec(),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["received"], 4);

        // An invalid UTF-8 Content-Length is ignored, and uppercase digests
        // are normalised before comparison.
        let mut headers = chunk_headers(None, None);
        headers.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        let response = chunk_body(
            &fixture.state,
            &alice,
            &id,
            &format!("offset=0&sha256={}", digest.to_ascii_uppercase()),
            headers,
            b"0123456789".to_vec(),
        )
        .await
        .unwrap();
        let chunk = json_body(response).await;
        assert_eq!(chunk["received"], 10);
        assert_eq!(chunk["request_id"], "");
        assert_eq!(chunk["transport"], "binary_post");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn chunk_request_limit_and_direct_io_failures() {
        let fixture = Fixture::build(|settings| {
            settings.max_chunk_bytes = 64 * 1024;
        });
        let alice = meta("alice");
        let id = create_session(&fixture, "alice", "limit.bin", 100_000).await;
        let body = vec![b'a'; 64 * 1024 + 1];
        let digest = sha(&body);
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={digest}&length=65537"),
                body,
            )
            .await,
        );
        assert_code(&error, StatusCode::PAYLOAD_TOO_LARGE, "CHUNK_TOO_LARGE");

        // Opening a directory as the staging file fails before a write.
        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "dir-staging.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::create_dir(&session.staged_path).unwrap();
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::CONFLICT);

        // A read-only cached descriptor makes the pwrite fail.
        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "readonly-staging.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"seed").unwrap();
        *session.file.lock() = Some(Arc::new(std::fs::File::open(&session.staged_path).unwrap()));
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);

        // A closing session refuses the credit after the bytes arrive.
        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "closing.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        session.state.lock().closing = true;
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(error.detail_text().contains("closing"));

        // A missing manifest directory fails the durable credit.
        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "persist.bin", 4).await;
        std::fs::remove_dir_all(fixture.state.settings.upload_state_dir()).unwrap();
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::NOT_FOUND);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn overlap_retries_and_corrupted_staging_paths() {
        let fixture = Fixture::new();
        let alice = meta("alice");
        let id = create_session(&fixture, "alice", "overlap.bin", 10).await;

        let response = binary_chunk_body(
            &fixture.state,
            &alice,
            &id,
            &format!("offset=0&sha256={}&length=5", sha(b"01234")),
            b"01234".to_vec(),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["received"], 5);

        // Replaying the credited range takes the overlap path and verifies
        // the staged bytes before copying them again.
        let response = binary_chunk_body(
            &fixture.state,
            &alice,
            &id,
            &format!(
                "offset=0&sha256={}&length=5&request_id=overlap",
                sha(b"01234")
            ),
            b"01234".to_vec(),
        )
        .await
        .unwrap();
        let replay = json_body(response).await;
        assert_eq!(replay["received"], 5);
        assert_eq!(replay["request_id"], "overlap");

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=5", sha(b"XXXXX")),
                b"XXXXX".to_vec(),
            )
            .await,
        );
        assert_code(&error, StatusCode::CONFLICT, "RANGE_CONFLICT");

        // The temp-file path checks the digest and declared length too.
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=5", sha(b"wrong")),
                b"01234".to_vec(),
            )
            .await,
        );
        assert_code(&error, StatusCode::BAD_REQUEST, "DIGEST_MISMATCH");

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=5", sha(b"0123")),
                b"0123".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("does not match declaration"));

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}", sha(b"")),
                Body::empty(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("Empty chunk"));

        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=5&sha256={}", sha(b"")),
                failing_body(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("Could not read request body"));

        // Bytes may already be staged before their range is credited, so the
        // verification reads the staged tail from disk.
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"0123456789").unwrap();

        // A split stream covers the temp write loop across several chunks.
        let tail = b"56789";
        let response = binary_chunk_body(
            &fixture.state,
            &alice,
            &id,
            &format!("offset=5&sha256={}", sha(tail)),
            streamed_body(vec![b"56".to_vec(), b"789".to_vec()]),
        )
        .await
        .unwrap();
        let tail_payload = json_body(response).await;
        assert_eq!(tail_payload["received"], 5);
        assert_eq!(tail_payload["next_offset"], 10);
        assert_eq!(tail_payload["ranges"], json!([[0, 10]]));

        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "no-temp.bin", 4).await;
        std::fs::remove_dir_all(&fixture.state.settings.tmp_dir).unwrap();
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "temp-closing.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"data").unwrap();
        session.state.lock().closing = true;
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(error.detail_text().contains("closing"));

        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "temp-persist.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"data").unwrap();
        std::fs::remove_dir_all(fixture.state.settings.upload_state_dir()).unwrap();
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        // A staged file shorter than the claimed range fails verification.
        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "short-staging.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"").unwrap();
        *session.file.lock() = Some(Arc::new(std::fs::File::open(&session.staged_path).unwrap()));
        session.state.lock().ranges.add(0, 4);
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);

        // A read-only staged descriptor passes the byte comparison and then
        // fails when the overlap copies the range into staging.
        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "readonly-overlap.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"data").unwrap();
        *session.file.lock() = Some(Arc::new(std::fs::File::open(&session.staged_path).unwrap()));
        session.state.lock().ranges.add(0, 4);
        let error = expect_error(
            binary_chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                b"data".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn multipart_transport_and_field_validation() {
        let fixture = Fixture::new();
        let alice = meta("alice");
        let id = create_session(&fixture, "alice", "multi.bin", 9).await;
        let boundary = "XBOUNDARY";
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let digest = sha(b"multipart");

        let parts = [
            ("offset", None, b"0".as_slice()),
            ("length", None, b"9".as_slice()),
            ("sha256", None, digest.as_bytes()),
            ("request_id", None, b"mp-1".as_slice()),
            ("file", Some("multi.bin"), b"multipart".as_slice()),
        ];
        let response = chunk_body(
            &fixture.state,
            &alice,
            &id,
            "offset=0",
            chunk_headers(Some(&content_type), None),
            multipart(boundary, &parts),
        )
        .await
        .unwrap();
        let chunk = json_body(response).await;
        assert_eq!(chunk["received"], 9);
        assert_eq!(chunk["transport"], "multipart_post");
        assert_eq!(chunk["request_id"], "mp-1");

        // The file field may arrive first when metadata is in the query, and
        // later metadata fields are never read.
        let id = create_session(&fixture, "alice", "multi-first.bin", 8).await;
        let digest = sha(b"earlyfil");
        let body = multipart(
            boundary,
            &[
                ("file", Some("multi-first.bin"), b"earlyfil".as_slice()),
                ("offset", None, b"99".as_slice()),
            ],
        );
        let response = chunk_body(
            &fixture.state,
            &alice,
            &id,
            &format!("offset=0&length=8&sha256={digest}&request_id=first"),
            chunk_headers(Some(&content_type), None),
            body,
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["request_id"], "first");

        let id = create_session(&fixture, "alice", "multi-errors.bin", 4).await;
        let digest = sha(b"data");

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "offset=0",
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &[("offset", None, b"0".as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("required"));

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "",
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &[("file", Some("x"), b"data".as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("offset"));

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "offset=0",
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &[("file", Some("x"), b"data".as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("digest"));

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "",
                chunk_headers(Some("multipart/form-data"), None),
                multipart(boundary, &[("file", Some("x"), b"data".as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("boundary"));

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "",
                chunk_headers(Some(&content_type), None),
                b"this is not multipart".to_vec(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("multipart"));

        let mut fields: Vec<(&str, Option<&str>, &[u8])> = Vec::new();
        for _ in 0..17 {
            fields.push(("unknown", None, b"x".as_slice()));
        }
        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "",
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &fields),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("Too many"));

        let large = vec![b'x'; 4097];
        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "",
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &[("offset", None, large.as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("too large"));

        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "",
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &[("offset", None, b"\xff".as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("UTF-8"));

        // Unknown field names are skipped, unknown parts without a name are
        // ignored, and a valid file still lands.
        let body = multipart(
            boundary,
            &[
                ("ignore-me", None, b"value".as_slice()),
                ("offset", None, b"0".as_slice()),
                ("sha256", None, digest.as_bytes()),
                ("length", None, b"4".as_slice()),
                ("file", Some("x"), b"data".as_slice()),
            ],
        );
        let response = chunk_body(
            &fixture.state,
            &alice,
            &id,
            "",
            chunk_headers(Some(&content_type), None),
            body,
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["received"], 4);

        // A part without a Content-Disposition name is ignored.
        let mut nameless = Vec::new();
        nameless.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        nameless.extend_from_slice(b"Content-Disposition: form-data\r\n\r\n");
        nameless.extend_from_slice(b"ignored");
        nameless.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                "",
                chunk_headers(Some(&content_type), None),
                nameless,
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.detail_text().contains("required"));

        // A file body that ends before its closing boundary fails while the
        // field itself is being read.
        let truncated = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"x\"\r\n\r\ndata"
        );
        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}", sha(b"data")),
                chunk_headers(Some(&content_type), None),
                truncated.clone(),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST, "{:?}", error.detail);

        // The same failure on the direct path must map through the chunk
        // error branch before the length check.
        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                chunk_headers(Some(&content_type), None),
                truncated,
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST, "{:?}", error.detail);

        // The multipart transport shares the same stream validation paths.
        let empty_digest = sha(b"");
        let branch_id = create_session(&fixture, "alice", "mp-branches.bin", 4).await;
        for (query, parts, status, text) in [
            (
                format!("offset=99&sha256={empty_digest}"),
                vec![("file", Some("x"), b"".as_slice())],
                StatusCode::BAD_REQUEST,
                "out of range",
            ),
            (
                "offset=0".to_string(),
                vec![
                    ("offset", None, b"0".as_slice()),
                    ("length", None, b"0".as_slice()),
                    ("sha256", None, empty_digest.as_bytes()),
                    ("file", Some("x"), b"".as_slice()),
                ],
                StatusCode::BAD_REQUEST,
                "empty chunk",
            ),
            (
                "offset=0".to_string(),
                vec![
                    ("offset", None, b"0".as_slice()),
                    ("length", None, b"5".as_slice()),
                    ("sha256", None, empty_digest.as_bytes()),
                    ("file", Some("x"), b"".as_slice()),
                ],
                StatusCode::PAYLOAD_TOO_LARGE,
                "remaining",
            ),
            (
                format!("offset=0&sha256={empty_digest}"),
                vec![("file", Some("x"), b"".as_slice())],
                StatusCode::BAD_REQUEST,
                "empty chunk",
            ),
            (
                format!("offset=0&sha256={}&length=2", sha(b"data")),
                vec![("file", Some("x"), b"data".as_slice())],
                StatusCode::BAD_REQUEST,
                "does not match declaration",
            ),
        ] {
            let error = expect_error(
                chunk_body(
                    &fixture.state,
                    &alice,
                    &branch_id,
                    &query,
                    chunk_headers(Some(&content_type), None),
                    multipart(boundary, &parts),
                )
                .await,
            );
            assert_eq!(error.status, status, "{query}: {:?}", error.detail);
            assert!(
                error.detail_text().to_ascii_lowercase().contains(text),
                "{query}: {:?}",
                error.detail
            );
        }

        let direct_id = create_session(&fixture, "alice", "mp-direct-closing.bin", 4).await;
        let session = fixture.state.uploads.get(&direct_id).unwrap();
        session.state.lock().closing = true;
        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &direct_id,
                &format!("offset=0&sha256={}&length=4", sha(b"data")),
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &[("file", Some("x"), b"data".as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::CONFLICT);

        let temp_id = create_session(&fixture, "alice", "mp-temp-closing.bin", 4).await;
        let session = fixture.state.uploads.get(&temp_id).unwrap();
        std::fs::write(&session.staged_path, b"data").unwrap();
        session.state.lock().closing = true;
        let error = expect_error(
            chunk_body(
                &fixture.state,
                &alice,
                &temp_id,
                &format!("offset=0&sha256={}", sha(b"data")),
                chunk_headers(Some(&content_type), None),
                multipart(boundary, &[("file", Some("x"), b"data".as_slice())]),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::CONFLICT);

        let large_id = create_session(&fixture, "alice", "mp-large.bin", 100_000).await;
        let session = fixture.state.uploads.get(&large_id).unwrap();
        let large = vec![b'k'; 100_000];
        std::fs::write(&session.staged_path, &large).unwrap();
        let response = chunk_body(
            &fixture.state,
            &alice,
            &large_id,
            &format!("offset=0&sha256={}", sha(&large)),
            chunk_headers(Some(&content_type), None),
            multipart(boundary, &[("file", Some("x"), large.as_slice())]),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["received"], 100_000);
    }

    #[tokio::test]
    async fn complete_incomplete_closing_and_finalize_errors() {
        let fixture = Fixture::new();
        let alice = meta("alice");

        let id = create_session(&fixture, "alice", "incomplete.bin", 4).await;
        let error = expect_error(
            complete(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
            )
            .await,
        );
        assert_code(&error, StatusCode::BAD_REQUEST, "UPLOAD_INCOMPLETE");
        let session = fixture.state.uploads.get(&id).unwrap();
        assert!(!session.state.lock().closing);

        session.state.lock().closing = true;
        let error = expect_error(
            complete(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert!(error.detail_text().contains("closing"));

        // Claimed ranges without any staged file are a conflict, not a panic.
        let id = create_session(&fixture, "alice", "missing-staging.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        session.state.lock().ranges.add(0, 4);
        let error = expect_error(
            complete(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
            )
            .await,
        );
        assert_code(&error, StatusCode::CONFLICT, "STAGED_FILE_TRUNCATED");
        assert!(!session.state.lock().closing);

        let id = create_session(&fixture, "alice", "short-staging.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"ab").unwrap();
        session.state.lock().ranges.add(0, 4);
        let error = expect_error(
            complete(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
            )
            .await,
        );
        assert_code(&error, StatusCode::CONFLICT, "STAGED_FILE_TRUNCATED");
        assert!(!session.state.lock().closing);

        // Renaming onto a directory fails the finalize step.
        let id = create_session(&fixture, "alice", "taken.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"data").unwrap();
        session.state.lock().ranges.add(0, 4);
        std::fs::create_dir(fixture.root().join("sub/taken.bin")).unwrap();
        let error = expect_error(
            complete(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                Path(id.clone()),
            )
            .await,
        );
        assert_code(&error, StatusCode::INTERNAL_SERVER_ERROR, "FINALIZE_FAILED");
        assert!(!session.state.lock().closing);

        // Persisting the completed manifest is best-effort: the bytes are
        // already published, so the request still succeeds.
        let id = create_session(&fixture, "alice", "persist-complete.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"data").unwrap();
        session.state.lock().ranges.add(0, 4);
        std::fs::remove_dir_all(fixture.state.settings.upload_state_dir()).unwrap();
        let response = complete(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["verified"], true);
        assert_eq!(
            std::fs::read(fixture.root().join("sub/persist-complete.bin")).unwrap(),
            b"data"
        );
    }

    #[tokio::test]
    async fn join_and_io_errors_reset_closing_and_report_500() {
        let fixture = Fixture::new();
        let id = create_session(&fixture, "alice", "join.bin", 0).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        session.state.lock().closing = true;
        let handle = tokio::spawn(std::future::pending::<()>());
        handle.abort();
        let join = handle.await.unwrap_err();
        let error = finish_publish(Err(join), &session).unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!session.state.lock().closing);

        assert!(finish_publish(Ok(Ok(())), &session).is_ok());
        let propagated = finish_publish(Ok(Err(AppError::conflict("stop"))), &session).unwrap_err();
        assert_eq!(propagated.status, StatusCode::CONFLICT);

        let io = upload_io_error(std::io::Error::other("disk"));
        assert_eq!(io.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(io.detail_text(), "Upload failed");
        let read = body_read_error(std::io::Error::other("stream"));
        assert_eq!(read.status, StatusCode::BAD_REQUEST);
        assert!(
            read.detail_text()
                .contains("Could not read request body: stream")
        );
        let field = multipart_field_error(multer::Error::IncompleteStream);
        assert_eq!(field.status, StatusCode::BAD_REQUEST);
        assert!(field.detail_text().contains("Invalid multipart field"));
    }

    #[tokio::test]
    async fn complete_publishes_bytes_and_the_second_check_is_idempotent() {
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .finish(),
        );
        let fixture = Fixture::new();
        let alice = meta("alice");
        let id = create_session(&fixture, "alice", "published.bin", 4).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        std::fs::write(&session.staged_path, b"data").unwrap();
        session.state.lock().ranges.add(0, 4);
        let response = complete(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            std::fs::read(fixture.root().join("sub/published.bin")).unwrap(),
            b"data"
        );

        // A complete that starts while the session is still open re-checks
        // after taking the chunk lock, so a racing finalize is idempotent.
        let id = create_session(&fixture, "alice", "racing.bin", 0).await;
        let session = fixture.state.uploads.get(&id).unwrap();
        let guard = session.chunk_lock.lock().await;
        let state = fixture.state.clone();
        let meta = alice.clone();
        let task_id = id.clone();
        let handle =
            tokio::spawn(
                async move { complete(State(state), Extension(meta), Path(task_id)).await },
            );
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        session.state.lock().kind = SessionKind::Complete;
        drop(guard);
        let response = handle.await.unwrap().unwrap();
        assert_eq!(json_body(response).await["state"], "complete");

        // Empty uploads publish an empty file.
        let id = create_session(&fixture, "alice", "empty.bin", 0).await;
        let response = complete(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["size"], 0);
        assert_eq!(
            std::fs::metadata(fixture.root().join("sub/empty.bin"))
                .unwrap()
                .len(),
            0
        );
    }

    #[tokio::test]
    async fn sessions_without_an_owner_are_shared() {
        let seeded_id = "b".repeat(32);
        let fixture = Fixture::seeded(
            |_| {},
            |settings| {
                let directory = settings.root_dir.join("sub");
                let staged =
                    directory.join(crate::upload::staging_name("anonymous.txt", &seeded_id));
                std::fs::write(&staged, b"data").unwrap();
                let now = crate::upload::unix_now();
                let manifest = settings
                    .upload_state_dir()
                    .join(format!("{seeded_id}.json"));
                std::fs::write(
                    manifest,
                    serde_json::to_vec(&json!({
                        "version": 2,
                        "upload_id": seeded_id,
                        "directory": directory,
                        "filename": "anonymous.txt",
                        "size": 4,
                        "state": "open",
                        "ranges": [[0, 4]],
                        "created_at": now,
                        "updated_at": now,
                    }))
                    .unwrap(),
                )
                .unwrap();
            },
        );

        let response = status(
            State(fixture.state.clone()),
            Extension(meta("bob")),
            Path(seeded_id.clone()),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["received"], 4);
        assert_eq!(payload["state"], "open");

        let response = binary_chunk_body(
            &fixture.state,
            &meta("mallory"),
            &seeded_id,
            &format!("offset=0&sha256={}&length=4", sha(b"data")),
            b"data".to_vec(),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["received"], 4);
    }

    #[tokio::test]
    async fn diagnostics_capture_truncate_and_require_admin() {
        let fixture = Fixture::new();
        let alice = meta("alice");

        let error = expect_error(
            diagnostics_get(State(fixture.state.clone()), Extension(alice.clone())).await,
        );
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = expect_error(
            diagnostics_get(State(fixture.state.clone()), Extension(admin_meta("alice"))).await,
        );
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = expect_error(
            diagnostics_post(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                chunk_headers(None, Some("abc")),
                Body::from("{}"),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let error = expect_error(
            diagnostics_post(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                chunk_headers(None, Some("16385")),
                Body::from("{}"),
            )
            .await,
        );
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);

        for body in [
            String::new(),
            "{".to_string(),
            "[1,2,3]".to_string(),
            serde_json::to_string(&"z".repeat(17_000)).unwrap(),
        ] {
            let error = expect_error(
                diagnostics_post(
                    State(fixture.state.clone()),
                    Extension(alice.clone()),
                    HeaderMap::new(),
                    Body::from(body),
                )
                .await,
            );
            assert!(error.status.is_client_error());
        }

        let long_text = "x".repeat(600);
        let mut headers = HeaderMap::new();
        headers.insert(
            header::USER_AGENT,
            HeaderValue::from_str(&"y".repeat(600)).unwrap(),
        );
        let report_body = json!({
            "event": long_text,
            "upload_id": "u-1",
            "filename": "f.txt",
            "size": 4,
            "chunk_bytes": 4,
            "concurrency": 2,
            "transport": "binary_post",
            "protocol": "v2",
            "status": true,
            "code": [1, 2, 3],
            "message": null,
            "attempts": {"nested": 1},
            "retries": 0,
            "elapsed_ms": 12,
            "ignored_array": [1, 2, 3],
            "ignored_object": {"a": 1},
            "ignored_bool_key": true,
        })
        .to_string();
        headers.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&report_body.len().to_string()).unwrap(),
        );
        let response = diagnostics_post(
            State(fixture.state.clone()),
            Extension(alice.clone()),
            headers,
            Body::from(report_body),
        )
        .await
        .unwrap();
        assert_eq!(json_body(response).await["ok"], true);

        let report = fixture
            .state
            .diagnostics
            .lock()
            .back()
            .cloned()
            .expect("report");
        assert_eq!(report["event"].as_str().unwrap().len(), 512);
        assert_eq!(report["user_agent"].as_str().unwrap().len(), 512);
        assert!(report.get("ignored_array").is_none());
        assert!(report.get("ignored_object").is_none());
        assert!(report.get("ignored_bool_key").is_none());
        assert!(report.get("code").is_none());
        assert!(report.get("attempts").is_none());
        assert_eq!(report["status"], true);
        assert!(report["message"].is_null());
        assert_eq!(report["user"], "alice");
        assert!(report["received_at"].is_number());

        for index in 0..51 {
            diagnostics_post(
                State(fixture.state.clone()),
                Extension(alice.clone()),
                HeaderMap::new(),
                Body::from(json!({"event": format!("event-{index}")}).to_string()),
            )
            .await
            .unwrap();
        }
        assert_eq!(fixture.state.diagnostics.lock().len(), 50);

        let admin = Fixture::build(|settings| {
            settings.trusted_auth_proxies = vec!["127.0.0.1/32".parse().unwrap()];
            settings.admin_users.insert("alice".to_string());
        });
        for _ in 0..3 {
            diagnostics_post(
                State(admin.state.clone()),
                Extension(meta("alice")),
                HeaderMap::new(),
                Body::from(json!({"event": "admin"}).to_string()),
            )
            .await
            .unwrap();
        }
        let error =
            expect_error(diagnostics_get(State(admin.state.clone()), Extension(meta("bob"))).await);
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let response = diagnostics_get(State(admin.state.clone()), Extension(admin_meta("alice")))
            .await
            .unwrap();
        let payload = json_body(response).await;
        let reports = payload["reports"].as_array().unwrap();
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[0]["event"], "admin");
    }

    #[test]
    #[should_panic(expected = "expected an error")]
    fn expect_error_panics_on_success() {
        let response = Response::new(Body::empty());
        expect_error(Ok(response));
    }

    #[tokio::test]
    async fn cleanup_reclaims_stale_sessions_and_the_loop_sleeps() {
        let fixture = Fixture::new();
        let store = fixture.state.uploads.clone();
        reclaim_stale(&store).await;

        let session = store
            .register(
                UploadTarget {
                    session_id: "c".repeat(32),
                    directory: fixture.root().join("sub"),
                    filename: "stale.txt".to_string(),
                    size: 0,
                    upload_key: "stale-key-123456".to_string(),
                    fingerprint: Value::Null,
                },
                "alice",
            )
            .await
            .unwrap();
        session.state.lock().updated_at = 0.0;
        reclaim_stale(&store).await;
        assert!(store.get(&session.id).is_none());

        // Start the real loop and abort it while it waits for the first tick.
        let handle = tokio::spawn(cleanup_loop(store.clone()));
        tokio::task::yield_now().await;
        handle.abort();
    }

    #[tokio::test]
    async fn init_normalizes_fingerprint_and_complete_audits_full_subpath() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/hello.txt"), b"before").unwrap();
        let audit_db = dir.path().join("audit.db");
        let mut settings = Settings::new(root.clone());
        settings.audit_db = Some(audit_db.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        let mut actor = meta("alice");
        actor.identity.user = "alice".to_string();

        let body = json!({
            "filename": "hello.txt",
            "dir": "/nested",
            "size": 5,
            "upload_key": "subpath-key-1234",
            "fingerprint": "not-an-object",
        })
        .to_string();
        let init_response = init(
            State(state.clone()),
            Extension(actor.clone()),
            Body::from(body),
        )
        .await
        .unwrap();
        let init_json = json_body(init_response).await;
        let id = init_json["upload_id"].as_str().unwrap().to_string();
        assert_eq!(state.uploads.get(&id).unwrap().fingerprint, json!({}));

        let sum = sha2::Sha256::digest(b"hello");
        let sha = format!("{sum:x}");
        let mut chunk_headers = HeaderMap::new();
        chunk_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        let chunk_uri: Uri = format!("/_upload/{id}/chunk?offset=0&sha256={sha}&length=5")
            .parse()
            .unwrap();
        chunk(
            State(state.clone()),
            Extension(actor.clone()),
            Path(id.clone()),
            chunk_headers,
            chunk_uri,
            Body::from("hello"),
        )
        .await
        .unwrap();

        let complete_res = complete(State(state.clone()), Extension(actor), Path(id))
            .await
            .unwrap();
        assert_eq!(complete_res.status(), StatusCode::OK);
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
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0]["method"], "edit");
        assert_eq!(items[0]["path"], "/nested/hello.txt");
    }
}
