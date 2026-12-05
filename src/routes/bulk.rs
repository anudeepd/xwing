//! Selected-item ZIP downloads, bulk delete, and undo.

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;
use serde_json::json;

use crate::auth::{self, Operation, RequestMeta};
use crate::error::{AppError, AppResult};
use crate::paths::{ResolvedPath, decode_url_path, is_ignored_path, is_sensitive_path, resolve};
use crate::routes::ops::semantic_audit;
use crate::state::AppState;
use crate::zip_util;

#[derive(Debug, Deserialize)]
pub struct BulkBody {
    pub paths: Option<serde_json::Value>,
    #[serde(default)]
    pub base: Option<serde_json::Value>,
}

pub async fn zip(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Read)?;
    let payload = crate::routes::read_json_limited(body, 1024 * 1024).await?;
    let body: BulkBody = serde_json::from_value(payload)?;
    let paths = resolve_bulk_paths(&state, body.paths, true)?;
    let base = match body.base {
        Some(serde_json::Value::String(value)) => value,
        Some(_) => return Err(AppError::bad_request("base must be a string")),
        None => "/".to_string(),
    };
    let base_decoded = decode_url_path(&base)?;
    let base = resolve(&state.settings, &base_decoded, true)?;
    if !base.path.is_dir() {
        return Err(AppError::not_found("Base directory not found"));
    }

    let permit = state.zip_slots.clone().acquire_owned().await.map_err(|_| {
        AppError::message(StatusCode::SERVICE_UNAVAILABLE, "Server is shutting down")
    })?;
    let settings = state.settings.clone();
    let base_path = base.path.clone();
    let selected: Vec<std::path::PathBuf> = paths.iter().map(|item| item.path.clone()).collect();
    let limits = zip_util::limits_for(&settings);
    let file = tokio::task::spawn_blocking(move || {
        zip_util::build_selection_zip(&settings, &base_path, &selected, true, &limits)
    })
    .await??;
    state
        .metrics
        .zip_builds
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = zip_util::selection_zip_name();
    let _ = headers;
    semantic_audit(
        &state,
        &meta,
        "bulk_zip",
        "/_bulk/zip",
        Some(json!({"count": paths.len(), "paths": paths.iter().map(|item| &item.rel).collect::<Vec<_>>()})),
        200,
    )
    .await;
    crate::routes::browse::zip_response(file, permit, &name, false)
}

pub async fn delete(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    body: Body,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Delete)?;
    let payload = crate::routes::read_json_limited(body, 1024 * 1024).await?;
    let body: BulkBody = serde_json::from_value(payload)?;
    let paths = resolve_bulk_paths(&state, body.paths, false)?;
    let rels: Vec<String> = paths.iter().map(|item| item.rel.clone()).collect();
    let outcome = state
        .trash
        .soft_delete(paths, &meta.identity.user, None)
        .await?;
    semantic_audit(
        &state,
        &meta,
        "bulk_delete",
        "/_bulk/delete",
        Some(json!({
            "count": outcome.count,
            "paths": rels,
            "transaction_id": outcome.transaction_id,
        })),
        200,
    )
    .await;
    Ok(Json(json!({
        "ok": true,
        "transaction_id": outcome.transaction_id,
        "count": outcome.count,
        "deleted": outcome.count,
    }))
    .into_response())
}

pub async fn restore(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Path(transaction_id): Path<String>,
) -> Result<Response, AppError> {
    auth::require(&meta.identity, &state.settings, Operation::Delete)?;
    let paths = state
        .trash
        .restore(&transaction_id, Some(&meta.identity.user))
        .await?;
    let restored = paths.len();
    semantic_audit(
        &state,
        &meta,
        "restore",
        &format!("/api/restore/{transaction_id}"),
        Some(json!({"restored": restored, "paths": paths})),
        200,
    )
    .await;
    Ok(Json(json!({
        "ok": true,
        "restored": restored,
        "paths": paths,
    }))
    .into_response())
}

fn resolve_bulk_paths(
    state: &AppState,
    raw: Option<serde_json::Value>,
    follow_final: bool,
) -> AppResult<Vec<ResolvedPath>> {
    let Some(serde_json::Value::Array(raw)) = raw else {
        return Err(AppError::bad_request("paths must be a list"));
    };
    if raw.is_empty() {
        return Err(AppError::bad_request("paths must not be empty"));
    }
    if raw.len() > 500 {
        return Err(AppError::bad_request("Too many paths"));
    }
    let mut paths = Vec::new();
    for item in raw {
        let serde_json::Value::String(raw) = item else {
            return Err(AppError::bad_request("paths entries must be strings"));
        };
        let decoded = decode_url_path(&raw)?;
        let resolved = resolve(&state.settings, &decoded, follow_final)?;
        if resolved.is_root() {
            return Err(AppError::forbidden("Cannot select root"));
        }
        if state.settings.is_internal_path(&resolved.path) {
            return Err(AppError::not_found("Not found"));
        }
        if is_sensitive_path(&state.settings.root_dir, &resolved.path) {
            return Err(AppError::forbidden("Forbidden: sensitive file"));
        }
        if is_ignored_path(&state.settings.root_dir, &resolved.path) {
            continue;
        }
        if !paths
            .iter()
            .any(|kept: &ResolvedPath| kept.path == resolved.path)
        {
            paths.push(resolved);
        }
    }
    if paths.is_empty() {
        return Err(AppError::bad_request("No selectable paths"));
    }
    Ok(paths)
}
