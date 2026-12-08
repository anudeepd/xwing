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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Extension;
    use axum::http::HeaderMap;
    use serde_json::Value;
    use tempfile::TempDir;

    use crate::auth::Identity;
    use crate::config::{Settings, UserPerms};

    struct Fixture {
        _dir: TempDir,
        root: std::path::PathBuf,
        state: AppState,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("file.txt"), b"hello").unwrap();
        let mut settings = Settings::new(root.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        Fixture {
            _dir: dir,
            root,
            state,
        }
    }

    fn meta(user: &str, read: bool, delete: bool) -> RequestMeta {
        RequestMeta::new(
            Identity {
                user: user.to_string(),
                authenticated: user != "anonymous",
                trusted_header: false,
                perms: UserPerms {
                    read,
                    write: true,
                    delete,
                },
            },
            None,
            None,
            "test-request".to_string(),
        )
    }

    fn reader() -> RequestMeta {
        meta("alice", true, true)
    }

    fn json_body(value: Value) -> Body {
        Body::from(value.to_string())
    }

    async fn call_zip(
        state: &AppState,
        meta: RequestMeta,
        body: Body,
    ) -> Result<Response, AppError> {
        zip(
            State(state.clone()),
            Extension(meta),
            HeaderMap::new(),
            body,
        )
        .await
    }

    async fn call_delete(
        state: &AppState,
        meta: RequestMeta,
        body: Body,
    ) -> Result<Response, AppError> {
        delete(State(state.clone()), Extension(meta), body).await
    }

    fn assert_status<T: std::fmt::Debug>(result: Result<T, AppError>, status: StatusCode) {
        let error = result.unwrap_err();
        assert_eq!(error.status, status, "{error:?}");
    }

    fn reject(state: &AppState, value: Value, status: StatusCode) {
        let text = value.to_string();
        let error = resolve_bulk_paths(state, Some(value), false).unwrap_err();
        assert_eq!(error.status, status, "{text}: {error:?}");
    }

    #[tokio::test]
    async fn zip_rejects_bad_requests_before_and_after_parsing() {
        let fx = fixture();
        let state = &fx.state;

        assert_status(
            call_zip(
                state,
                meta("alice", false, false),
                json_body(json!({"paths": ["/file.txt"]})),
            )
            .await,
            StatusCode::FORBIDDEN,
        );
        assert_status(
            call_zip(state, reader(), Body::from("{")).await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_zip(state, reader(), Body::empty()).await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_zip(state, reader(), Body::from(vec![b' '; 1024 * 1024 + 1])).await,
            StatusCode::PAYLOAD_TOO_LARGE,
        );
        let broken = Body::from_stream(futures_util::stream::iter(vec![Err::<
            bytes::Bytes,
            std::io::Error,
        >(
            std::io::Error::other("broken"),
        )]));
        assert_status(
            call_zip(state, reader(), broken).await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_zip(state, reader(), json_body(json!({}))).await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_zip(
                state,
                reader(),
                json_body(json!({"paths": ["/file.txt"], "base": 7})),
            )
            .await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_zip(
                state,
                reader(),
                json_body(json!({"paths": ["/file.txt"], "base": "%FF"})),
            )
            .await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_zip(
                state,
                reader(),
                json_body(json!({"paths": ["/file.txt"], "base": "/../outside"})),
            )
            .await,
            StatusCode::FORBIDDEN,
        );
        assert_status(
            call_zip(
                state,
                reader(),
                json_body(json!({"paths": ["/file.txt"], "base": "/file.txt"})),
            )
            .await,
            StatusCode::NOT_FOUND,
        );
    }

    #[tokio::test]
    async fn zip_accepts_valid_selection_and_reports_shutdown() {
        let fx = fixture();
        let state = &fx.state;
        let response = call_zip(
            state,
            reader(),
            json_body(json!({"paths": ["/file.txt", "/file.txt", "/.DS_Store"]})),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "application/zip"
        );
        drop(response);

        let response = call_zip(
            state,
            reader(),
            json_body(json!({"paths": ["/file.txt"], "base": "/"})),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        drop(response);

        state.zip_slots.close();
        assert_status(
            call_zip(state, reader(), json_body(json!({"paths": ["/file.txt"]}))).await,
            StatusCode::SERVICE_UNAVAILABLE,
        );
    }

    #[test]
    fn resolve_bulk_paths_enforces_every_guard() {
        let fx = fixture();
        let state = &fx.state;

        reject(state, json!("not-a-list"), StatusCode::BAD_REQUEST);
        reject(state, json!([]), StatusCode::BAD_REQUEST);
        reject(
            state,
            Value::Array(vec![Value::String("/file.txt".to_string()); 501]),
            StatusCode::BAD_REQUEST,
        );
        reject(state, json!([1]), StatusCode::BAD_REQUEST);
        reject(state, json!(["/"]), StatusCode::FORBIDDEN);
        reject(state, json!(["/.xwing-uploads"]), StatusCode::NOT_FOUND);
        reject(
            state,
            json!(["/.xwing-uploads/file"]),
            StatusCode::NOT_FOUND,
        );
        reject(
            state,
            json!(["/nested/.xwing-uploads/file"]),
            StatusCode::BAD_REQUEST,
        );
        reject(state, json!(["/.env"]), StatusCode::FORBIDDEN);
        reject(state, json!(["/config/.env.local"]), StatusCode::FORBIDDEN);
        reject(state, json!(["/.DS_Store"]), StatusCode::BAD_REQUEST);
        reject(state, json!(["/._resource"]), StatusCode::BAD_REQUEST);
        reject(state, json!(["/%FF"]), StatusCode::BAD_REQUEST);
        reject(state, json!(["/../outside"]), StatusCode::FORBIDDEN);

        let paths = resolve_bulk_paths(
            state,
            Some(json!(["/file.txt", "/file.txt", "/.DS_Store"])),
            false,
        )
        .unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].rel, "/file.txt");
    }

    #[tokio::test]
    async fn delete_and_restore_cover_success_and_failure() {
        let fx = fixture();
        let state = &fx.state;

        assert_status(
            call_delete(
                state,
                meta("alice", true, false),
                json_body(json!({"paths": ["/file.txt"]})),
            )
            .await,
            StatusCode::FORBIDDEN,
        );
        assert_status(
            call_delete(state, reader(), Body::from("{")).await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_delete(state, reader(), Body::from("[]")).await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_delete(state, reader(), json_body(json!({"paths": []}))).await,
            StatusCode::BAD_REQUEST,
        );
        assert_status(
            call_delete(
                state,
                reader(),
                json_body(json!({"paths": ["/missing.txt"]})),
            )
            .await,
            StatusCode::NOT_FOUND,
        );

        let response = call_delete(
            state,
            meta("alice", true, true),
            json_body(json!({"paths": ["/file.txt"]})),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value = json_body_value(response).await;
        assert_eq!(value["count"], 1);
        let transaction_id = value["transaction_id"].as_str().unwrap().to_string();
        assert!(!fx.root.join("file.txt").exists());

        let response = restore(
            State(state.clone()),
            Extension(meta("bob", true, true)),
            Path(transaction_id.clone()),
        )
        .await
        .unwrap_err();
        assert_eq!(response.status, StatusCode::FORBIDDEN);

        assert_status(
            restore(
                State(state.clone()),
                Extension(meta("alice", false, false)),
                Path(transaction_id.clone()),
            )
            .await,
            StatusCode::FORBIDDEN,
        );

        let response = restore(
            State(state.clone()),
            Extension(meta("alice", true, true)),
            Path(transaction_id),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value = json_body_value(response).await;
        assert_eq!(value["restored"], 1);
        assert!(fx.root.join("file.txt").exists());

        assert_status(
            restore(
                State(state.clone()),
                Extension(meta("alice", true, true)),
                Path("missing".to_string()),
            )
            .await,
            StatusCode::NOT_FOUND,
        );
    }

    async fn json_body_value(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}
