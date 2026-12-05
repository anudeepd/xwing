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
    let filename = std::path::Path::new(raw_name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();
    if filename.is_empty() || filename == "." || filename == ".." || filename.contains('\0') {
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
    let fingerprint = body.get("fingerprint").cloned().unwrap_or(Value::Null);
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
        let file = staging_file(session)?;
        let mut direct = DirectSink {
            file: file.clone(),
            offset,
            written: 0,
        };
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| {
                AppError::bad_request(&format!("Could not read request body: {err}"))
            })?;
            if let Some(declared) = declared_length
                && written + chunk.len() as u64 > declared
            {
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
        if written == 0 {
            return Err(AppError::bad_request("Empty chunk"));
        }
        // Credit is a durable claim: flush the staged bytes before writing the
        // manifest that says this range is committed.
        file.sync_data()
            .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
        let mut session_state = session.state.lock();
        if session_state.closing {
            return Err(AppError::conflict("Upload session is closing"));
        }
        session_state.ranges.add(offset, offset + written);
        session_state.updated_at = crate::upload::unix_now();
        drop(session_state);
        state.uploads.persist(session)?;
        return Ok(chunk_response(
            state, session, written, offset, request_id, transport,
        ));
    }

    let mut temp = chunk_temp_file(&state.settings)?;
    {
        use std::io::Write;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| {
                AppError::bad_request(&format!("Could not read request body: {err}"))
            })?;
            written += chunk.len() as u64;
            check_chunk_bounds(written, remaining, state.uploads.max_request_bytes)?;
            temp.write_all(&chunk)
                .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
            hasher.update(&chunk);
        }
    }
    finish_digest(&hasher, &sha)?;
    finish_length(written, declared_length)?;
    if written == 0 {
        return Err(AppError::bad_request("Empty chunk"));
    }
    let temp_path: PathBuf = temp.path().to_path_buf();
    temp.as_file_mut()
        .sync_all()
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    verify_overlap(session, offset, offset + written, &temp_path)?;
    copy_range_to_staging(session, &temp_path, offset, offset + written)?;
    staging_file(session)?
        .sync_data()
        .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
    {
        let mut session_state = session.state.lock();
        if session_state.closing {
            return Err(AppError::conflict("Upload session is closing"));
        }
        session_state.ranges.add(offset, offset + written);
        session_state.updated_at = crate::upload::unix_now();
    }
    state.uploads.persist(session)?;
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

struct DirectSink {
    file: Arc<std::fs::File>,
    offset: u64,
    written: u64,
}

impl DirectSink {
    fn write(&mut self, bytes: &[u8]) -> AppResult<()> {
        write_all_at(&self.file, bytes, self.offset + self.written)
            .map_err(|err| AppError::from_io(&err, "Upload failed"))?;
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
    let result = tokio::task::spawn_blocking({
        let session = session.clone();
        let mode = state.settings.default_file_mode;
        move || publish(&session, mode)
    })
    .await;
    let result = match result {
        Ok(result) => result,
        Err(err) => {
            session.state.lock().closing = false;
            return Err(AppError::message(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err.to_string(),
            ));
        }
    };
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
    info!(
        user = %meta.identity.user,
        session = session.id,
        path = %session.filename,
        "upload complete"
    );
    Ok(Json(json!({
        "path": session.filename,
        "size": session.size,
        "verified": true,
    }))
    .into_response())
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
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|err| AppError::bad_request(&format!("Invalid multipart field: {err}")))?
    {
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
        tokio::time::sleep(std::time::Duration::from_secs(300)).await;
        match store.sweep().await {
            0 => {}
            count => info!(count, "reclaimed stale upload sessions"),
        }
    }
}
