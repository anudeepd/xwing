//! Route table and the browser/WebDAV catch-all.

pub mod admin;
pub mod assets;
pub mod browse;
pub mod bulk;
pub mod ops;
pub mod upload;

use axum::Router;
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{Html, IntoResponse, Json, Response};
use axum::routing::{any, delete, get, post};
use futures_util::StreamExt;
use serde_json::Value;

use crate::auth::{self, Operation, RequestMeta};
use crate::error::{AppError, AppResult};
use crate::paths::resolve;
use crate::state::AppState;

#[derive(Clone, Copy)]
struct Compressible;

impl tower_http::compression::predicate::Predicate for Compressible {
    fn should_compress<B>(&self, response: &axum::http::Response<B>) -> bool
    where
        B: http_body::Body,
    {
        if response
            .extensions()
            .get::<crate::sendfile::SendfileMark>()
            .is_some()
        {
            return false;
        }
        if !response.status().is_success() || response.status() == StatusCode::PARTIAL_CONTENT {
            return false;
        }
        if response.headers().contains_key(header::CONTENT_RANGE) {
            return false;
        }
        if response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .map(|length| length < 1024)
            .unwrap_or(false)
        {
            return false;
        }
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        content_type.starts_with("text/")
            || content_type.contains("json")
            || content_type.contains("javascript")
            || content_type.contains("xml")
            || content_type.contains("svg")
    }
}

pub fn router(state: AppState) -> Router {
    let mut router = Router::new()
        .route("/", any(root))
        .route("/favicon.svg", get(assets::favicon))
        .route("/static/{*path}", get(assets::static_asset))
        .route("/_xwing/healthz", get(health))
        .route("/_xwing/readyz", get(ready))
        .route("/_xwing/metrics", get(metrics))
        .route("/_upload/init", post(upload::init))
        .route(
            "/_upload/diagnostics",
            get(upload::diagnostics_get).post(upload::diagnostics_post),
        )
        .route(
            "/_upload/{session_id}",
            get(upload::status)
                .put(upload::legacy_put)
                .delete(upload::cancel),
        )
        .route(
            "/_upload/{session_id}/chunk",
            post(upload::chunk).put(upload::chunk),
        )
        .route("/_upload/{session_id}/complete", post(upload::complete))
        .route("/_bulk/zip", post(bulk::zip))
        .route("/_bulk/delete", post(bulk::delete))
        .route("/api/restore/{transaction_id}", post(bulk::restore))
        .route("/admin", get(admin::page))
        .route(
            "/api/admin/users",
            get(admin::users).post(admin::upsert_user),
        )
        .route("/api/admin/users/{username}", delete(admin::delete_user))
        .route("/api/admin/metrics", get(admin::metrics))
        .route(
            "/api/admin/activity",
            get(admin::activity).delete(admin::purge_activity),
        )
        .route(
            "/api/admin/trash",
            get(admin::trash)
                .delete(admin::empty_trash)
                .post(admin::restore_many),
        )
        .route("/api/admin/trash/restore", post(admin::restore_many))
        .route(
            "/api/admin/trash/{transaction_id}",
            delete(admin::delete_one),
        )
        .route(
            "/api/admin/trash/{transaction_id}/restore",
            post(admin::restore_one),
        )
        .route("/{*path}", any(catch_all))
        .layer(DefaultBodyLimit::disable())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::context,
        ))
        .layer(tower_http::compression::CompressionLayer::new().compress_when(Compressible));
    if let Some(auth) = state.auth.clone() {
        router = router.layer(axum::middleware::from_fn_with_state(
            auth,
            ldapgate::middleware,
        ));
    }
    router.with_state(state)
}

pub async fn read_json_limited(body: Body, max: usize) -> AppResult<Value> {
    let mut stream = body.into_data_stream();
    let mut data = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| {
            AppError::message(
                StatusCode::BAD_REQUEST,
                &format!("Could not read request body: {err}"),
            )
        })?;
        if data.len() + chunk.len() > max {
            return Err(AppError::message(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body is too large",
            ));
        }
        data.extend_from_slice(&chunk);
    }
    if data.is_empty() {
        return Err(AppError::bad_request("Invalid JSON"));
    }
    let value: Value = serde_json::from_slice(&data)?;
    Ok(value)
}

async fn root(State(state): State<AppState>, request: Request) -> Response {
    dispatch(state, String::new(), request).await
}

async fn catch_all(
    State(state): State<AppState>,
    Path(path): Path<String>,
    request: Request,
) -> Response {
    dispatch(state, path, request).await
}

async fn dispatch(state: AppState, raw_path: String, request: Request) -> Response {
    let method = request.method().clone();
    let headers = request.headers().clone();
    let uri = request.uri().clone();
    let Some(meta) = request.extensions().get::<RequestMeta>().cloned() else {
        return AppError::message(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
            .into_response();
    };
    let follow_final = !matches!(method.as_str(), "DELETE" | "MOVE" | "COPY");
    let resolved = match resolve(&state.settings, &raw_path, follow_final) {
        Ok(resolved) => resolved,
        Err(err) => return browser_error(&state, &headers, &method, err),
    };
    if state.settings.is_internal_path(&resolved.path) {
        return browser_error(&state, &headers, &method, AppError::not_found("Not found"));
    }
    if method == Method::OPTIONS {
        return ops::options_response();
    }
    if let Err(err) = auth::require(&meta.identity, &state.settings, Operation::Read) {
        return browser_error(&state, &headers, &method, err);
    }

    let sendfile_slot = request
        .extensions()
        .get::<std::sync::Arc<crate::sendfile::SendfileSlot>>()
        .cloned();
    let body = request.into_body();
    let result: AppResult<Response> = match method.as_str() {
        "GET" | "HEAD" => {
            if resolved.path.is_dir() {
                browse::serve_directory(
                    &state,
                    &meta,
                    &resolved,
                    &headers,
                    &method,
                    browse::query_has(uri.query(), "zip"),
                )
                .await
            } else if !resolved.path.exists() {
                Err(AppError::not_found("Not found"))
            } else if browse::query_has(uri.query(), "edit") && browse::is_editor_path(&resolved) {
                browse::serve_editor(&state, &meta, &resolved, &method).await
            } else {
                browse::serve_file(
                    &state,
                    &meta,
                    &resolved,
                    &headers,
                    &method,
                    sendfile_slot.as_ref(),
                )
                .await
            }
        }
        "PUT" => ops::handle_put(&state, &meta, &resolved, &headers, body).await,
        "DELETE" => ops::handle_delete(&state, &meta, &resolved).await,
        "MKCOL" => ops::handle_mkcol(&state, &meta, &resolved).await,
        "COPY" | "MOVE" => {
            ops::handle_copy_or_move(&state, &meta, &resolved, &headers, &method).await
        }
        "PROPFIND" => {
            if !resolved.path.exists() {
                Err(AppError::not_found("Not found"))
            } else {
                ops::propfind_response(&state, &resolved, &headers).await
            }
        }
        "LOCK" => Ok(ops::lock_response()),
        "UNLOCK" => Ok(ops::unlock_response()),
        _ => Ok(Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(
                header::ALLOW,
                "GET,HEAD,PUT,DELETE,OPTIONS,PROPFIND,MKCOL,COPY,MOVE,LOCK,UNLOCK",
            )
            .body(Body::empty())
            .expect("valid response")),
    };
    match result {
        Ok(response) => response,
        Err(err) => browser_error(&state, &headers, &method, err),
    }
}

fn browser_error(
    state: &AppState,
    headers: &HeaderMap,
    method: &Method,
    error: AppError,
) -> Response {
    if error.status.is_server_error() {
        tracing::error!(status = error.status.as_u16(), detail = %error.detail, "request failed");
    }
    if matches!(method, &Method::GET | &Method::HEAD) && wants_html(headers) {
        match state.render_error_page(error.status, &error) {
            Ok(html) => (error.status, Html(html)).into_response(),
            Err(render_error) => render_error.into_response(),
        }
    } else {
        error.into_response()
    }
}

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_ascii_lowercase().contains("text/html"))
        .unwrap_or(false)
}

async fn health(State(state): State<AppState>) -> Response {
    let snapshot = state.metrics.snapshot(state.started_unix);
    let mut response = Json(serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_seconds": snapshot["uptime_seconds"],
    }))
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().expect("valid"));
    response
}

async fn ready(State(state): State<AppState>) -> Response {
    let root_ok = std::fs::metadata(&state.settings.root_dir)
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false);
    let status = if root_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let mut response = (
        status,
        Json(serde_json::json!({
            "status": if root_ok { "ready" } else { "unavailable" },
            "root": root_ok,
        })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().expect("valid"));
    response
}

async fn metrics(State(state): State<AppState>) -> Response {
    let mut response = Response::new(Body::from(state.metrics.prometheus(state.started_unix)));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "text/plain; version=0.0.4; charset=utf-8"
            .parse()
            .expect("valid"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().expect("valid"));
    response
}
