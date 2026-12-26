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
    let router = Router::new()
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
    #[cfg(feature = "ldap")]
    let router = if let Some(auth) = state.auth.clone() {
        router
            .layer(axum::middleware::from_fn_with_state(
                auth,
                ldapgate::middleware,
            ))
            .layer(axum::middleware::from_fn(
                crate::middleware::normalize_permissions_policy,
            ))
    } else {
        router
    };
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
        Err(err) => {
            return browser_error(
                &state,
                &headers,
                &method,
                err,
                meta.csp_nonce.as_deref().unwrap_or(""),
            );
        }
    };
    if state.settings.is_internal_path(&resolved.path) {
        return browser_error(
            &state,
            &headers,
            &method,
            AppError::not_found("Not found"),
            meta.csp_nonce.as_deref().unwrap_or(""),
        );
    }
    if method == Method::OPTIONS {
        return ops::options_response();
    }
    if let Err(err) = auth::require(&meta.identity, &state.settings, Operation::Read) {
        return browser_error(
            &state,
            &headers,
            &method,
            err,
            meta.csp_nonce.as_deref().unwrap_or(""),
        );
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
        Err(err) => browser_error(
            &state,
            &headers,
            &method,
            err,
            meta.csp_nonce.as_deref().unwrap_or(""),
        ),
    }
}

fn browser_error(
    state: &AppState,
    headers: &HeaderMap,
    method: &Method,
    error: AppError,
    csp_nonce: &str,
) -> Response {
    if error.status.is_server_error() {
        tracing::error!(status = error.status.as_u16(), detail = %error.detail, "request failed");
    }
    if matches!(method, &Method::GET | &Method::HEAD) && wants_html(headers) {
        match state.render_error_page(error.status, &error, csp_nonce) {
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

pub(crate) async fn root_ready(root: &std::path::Path) -> bool {
    tokio::fs::metadata(root)
        .await
        .map(|metadata| metadata.is_dir())
        .unwrap_or(false)
}

async fn ready(State(state): State<AppState>) -> Response {
    let root_ok = root_ready(&state.settings.root_dir).await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;

    use axum::http::{HeaderValue, Request as HttpRequest};
    use tempfile::TempDir;
    use tower::ServiceExt;
    use tower_http::compression::predicate::Predicate;

    use crate::auth::{Identity, RequestMeta};
    use crate::config::{PermissionManager, Settings, UserPerms};
    use crate::metrics::Metrics;
    use crate::state::Inner;

    struct Fixture {
        _dir: TempDir,
        root: PathBuf,
        state: AppState,
    }

    fn build_fixture(with_ldap: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("hello.txt"), b"hello").unwrap();
        std::fs::write(root.join("edit.txt"), b"editable").unwrap();
        std::fs::write(root.join("raw.bin"), [0_u8, 1, 2, 3]).unwrap();
        let mut settings = Settings::new(root.clone());
        #[cfg(feature = "ldap")]
        if with_ldap {
            let path = dir.path().join("ldap.yaml");
            std::fs::write(
                &path,
                r#"
ldap:
  url: ldap://127.0.0.1:1389
  base_dn: dc=example,dc=com
  user_filter: "(uid={username})"
  allowed_users: [alice]
  block_plaintext_ldap: false
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  idle_timeout: 900
  secure_cookies: false
"#,
            )
            .unwrap();
            settings.ldap_config = Some(path);
            settings.audit_db = Some(dir.path().join("audit.db"));
        }
        #[cfg(not(feature = "ldap"))]
        let _ = with_ldap;
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        Fixture {
            _dir: dir,
            root,
            state,
        }
    }

    fn fixture() -> Fixture {
        build_fixture(false)
    }

    fn meta_with(user: &str, read: bool, write: bool, delete: bool) -> RequestMeta {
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

    fn full_meta() -> RequestMeta {
        meta_with("alice", true, true, true)
    }

    fn webdav(name: &str) -> Method {
        Method::from_bytes(name.as_bytes()).unwrap()
    }

    fn request(
        method: Method,
        uri: &str,
        meta: RequestMeta,
        body: Body,
        headers: &[(&str, &str)],
    ) -> Request {
        let mut builder = HttpRequest::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let mut request = builder.body(body).unwrap();
        request.extensions_mut().insert(meta);
        request
    }

    async fn dispatch_request(
        state: &AppState,
        method: Method,
        raw: &str,
        uri: &str,
        meta: RequestMeta,
        body: Body,
        headers: &[(&str, &str)],
    ) -> Response {
        dispatch(
            state.clone(),
            raw.to_string(),
            request(method, uri, meta, body, headers),
        )
        .await
    }

    async fn router_request(
        router: &Router,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
    ) -> Response {
        let mut builder = HttpRequest::builder().method(method).uri(uri);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        router
            .clone()
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn response_with(
        status: StatusCode,
        headers: &[(&str, &str)],
        sendfile: bool,
    ) -> Response<Body> {
        let mut builder = Response::builder().status(status);
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let mut response = builder.body(Body::empty()).unwrap();
        if sendfile {
            response
                .extensions_mut()
                .insert(crate::sendfile::SendfileMark);
        }
        response
    }

    fn compressible(response: &Response<Body>) -> bool {
        Compressible.should_compress(response)
    }

    #[test]
    fn compression_predicate_covers_every_rejection_and_type() {
        assert!(!compressible(&response_with(
            StatusCode::OK,
            &[("content-type", "text/html"), ("content-length", "4096"),],
            true,
        )));
        assert!(!compressible(&response_with(
            StatusCode::NOT_FOUND,
            &[("content-type", "text/html"), ("content-length", "4096"),],
            false,
        )));
        assert!(!compressible(&response_with(
            StatusCode::PARTIAL_CONTENT,
            &[("content-type", "text/html"), ("content-length", "4096"),],
            false,
        )));
        assert!(!compressible(&response_with(
            StatusCode::OK,
            &[
                ("content-type", "text/html"),
                ("content-length", "4096"),
                ("content-range", "bytes 0-1/2"),
            ],
            false,
        )));
        assert!(!compressible(&response_with(
            StatusCode::OK,
            &[("content-type", "text/html"), ("content-length", "100")],
            false,
        )));
        assert!(compressible(&response_with(
            StatusCode::OK,
            &[("content-type", "text/html"), ("content-length", "1024"),],
            false,
        )));
        assert!(compressible(&response_with(
            StatusCode::OK,
            &[("content-type", "text/html")],
            false,
        )));
        assert!(compressible(&response_with(
            StatusCode::OK,
            &[
                ("content-type", "application/json"),
                ("content-length", "4096"),
            ],
            false,
        )));
        assert!(compressible(&response_with(
            StatusCode::OK,
            &[
                ("content-type", "application/javascript"),
                ("content-length", "4096"),
            ],
            false,
        )));
        assert!(compressible(&response_with(
            StatusCode::OK,
            &[
                ("content-type", "application/xml"),
                ("content-length", "4096"),
            ],
            false,
        )));
        assert!(compressible(&response_with(
            StatusCode::OK,
            &[
                ("content-type", "image/svg+xml"),
                ("content-length", "4096"),
            ],
            false,
        )));
        assert!(!compressible(&response_with(
            StatusCode::OK,
            &[("content-type", "image/png"), ("content-length", "4096"),],
            false,
        )));
        assert!(compressible(&response_with(
            StatusCode::OK,
            &[("content-type", "text/plain"), ("content-length", "4096"),],
            false,
        )));
        assert!(!compressible(&response_with(
            StatusCode::OK,
            &[("content-length", "4096")],
            false,
        )));

        let mut invalid_length =
            response_with(StatusCode::OK, &[("content-type", "text/html")], false);
        invalid_length.headers_mut().insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        assert!(compressible(&invalid_length));

        let mut unparsable_length =
            response_with(StatusCode::OK, &[("content-type", "text/html")], false);
        unparsable_length
            .headers_mut()
            .insert(header::CONTENT_LENGTH, HeaderValue::from_static("many"));
        assert!(compressible(&unparsable_length));

        let mut invalid_type = response_with(StatusCode::OK, &[("content-length", "4096")], false);
        invalid_type.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_bytes(b"\xff").unwrap(),
        );
        assert!(!compressible(&invalid_type));
    }

    #[tokio::test]
    async fn router_serves_status_asset_and_fallback_endpoints() {
        let fx = fixture();
        let router = router(fx.state.clone());

        let response = router_request(&router, Method::GET, "/_xwing/healthz", &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );

        let response = router_request(&router, Method::GET, "/_xwing/readyz", &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );

        let response = router_request(&router, Method::GET, "/_xwing/metrics", &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "text/plain; version=0.0.4; charset=utf-8"
        );

        for uri in ["/favicon.svg", "/static/favicon.svg"] {
            let response = router_request(&router, Method::GET, uri, &[]).await;
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            assert!(
                response
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .contains("svg")
            );
        }

        let response = router_request(&router, Method::GET, "/", &[("accept", "text/html")]).await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = router_request(&router, Method::GET, "/hello.txt", &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(&body[..], b"hello");

        let response = router_request(&router, Method::GET, "/missing.txt", &[]).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = router_request(&router, Method::OPTIONS, "/", &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get("dav").unwrap(), "1, 2");

        let response = router_request(&router, Method::PATCH, "/", &[]).await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert!(response.headers().get(header::ALLOW).is_some());
    }

    #[tokio::test]
    async fn ready_reports_a_missing_root() {
        let fx = fixture();
        let router = router(fx.state.clone());
        std::fs::remove_dir_all(&fx.root).unwrap();
        let response = router_request(&router, Method::GET, "/_xwing/readyz", &[]).await;
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["status"], "unavailable");
        assert_eq!(value["root"], false);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn router_mounts_the_embedded_auth_layer() {
        let fx = build_fixture(true);
        assert!(fx.state.auth.is_some());
        let router = router(fx.state.clone());
        let response = router_request(&router, Method::GET, "/_xwing/healthz", &[]).await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = router_request(&router, Method::GET, "/", &[]).await;
        assert!(!response.status().is_success());
    }

    #[tokio::test]
    async fn dispatch_covers_every_method_and_handler_branch() {
        let fx = fixture();
        let state = &fx.state;

        let response = dispatch_request(
            state,
            Method::GET,
            "",
            "/",
            full_meta(),
            Body::empty(),
            &[("accept", "text/html")],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = dispatch_request(
            state,
            Method::HEAD,
            "",
            "/",
            full_meta(),
            Body::empty(),
            &[("accept", "text/html")],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        for (path, uri) in [
            ("hello.txt", "/hello.txt"),
            ("hello.txt", "/hello.txt?download=1"),
            ("raw.bin", "/raw.bin?edit=1"),
            ("edit.txt", "/edit.txt?edit=1"),
        ] {
            let response = dispatch_request(
                state,
                Method::GET,
                path,
                uri,
                full_meta(),
                Body::empty(),
                &[],
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK, "{uri}");
        }

        let response = dispatch_request(
            state,
            Method::HEAD,
            "hello.txt",
            "/hello.txt",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = dispatch_request(
            state,
            Method::GET,
            "missing.txt",
            "/missing.txt",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = dispatch_request(
            state,
            Method::PUT,
            "written.txt",
            "/written.txt",
            full_meta(),
            Body::from("data"),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(std::fs::read(fx.root.join("written.txt")).unwrap(), b"data");

        let response = dispatch_request(
            state,
            Method::DELETE,
            "written.txt",
            "/written.txt",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = dispatch_request(
            state,
            webdav("MKCOL"),
            "made",
            "/made",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = dispatch_request(
            state,
            webdav("COPY"),
            "hello.txt",
            "/hello.txt",
            full_meta(),
            Body::empty(),
            &[("destination", "/hello-copy.txt")],
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = dispatch_request(
            state,
            webdav("MOVE"),
            "hello-copy.txt",
            "/hello-copy.txt",
            full_meta(),
            Body::empty(),
            &[("destination", "/hello-moved.txt")],
        )
        .await;
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = dispatch_request(
            state,
            webdav("PROPFIND"),
            "missing.txt",
            "/missing.txt",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = dispatch_request(
            state,
            webdav("PROPFIND"),
            "hello.txt",
            "/hello.txt",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::MULTI_STATUS);

        for (method, status) in [
            (webdav("LOCK"), StatusCode::OK),
            (webdav("UNLOCK"), StatusCode::NO_CONTENT),
        ] {
            let response = dispatch_request(
                state,
                method,
                "hello.txt",
                "/hello.txt",
                full_meta(),
                Body::empty(),
                &[],
            )
            .await;
            assert_eq!(response.status(), status);
        }

        let response = dispatch_request(
            state,
            Method::PATCH,
            "hello.txt",
            "/hello.txt",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);

        let response = dispatch_request(
            state,
            Method::OPTIONS,
            "hello.txt",
            "/hello.txt",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);

        let response = dispatch_request(
            state,
            Method::GET,
            ".xwing-uploads",
            "/.xwing-uploads",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = dispatch_request(
            state,
            Method::GET,
            "../outside",
            "/../outside",
            full_meta(),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = dispatch_request(
            state,
            Method::GET,
            "hello.txt",
            "/hello.txt",
            meta_with("anonymous", false, false, false),
            Body::empty(),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn dispatch_requires_request_metadata() {
        let fx = fixture();
        let request = HttpRequest::builder().uri("/").body(Body::empty()).unwrap();
        let response = dispatch(fx.state.clone(), String::new(), request).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn browser_errors_cover_html_json_and_render_failures() {
        let fx = fixture();
        let state = &fx.state;
        let html = [("accept", "text/html")];
        let mut headers = HeaderMap::new();
        for (name, value) in html {
            headers.insert(name, HeaderValue::from_static(value));
        }

        let response = browser_error(
            state,
            &headers,
            &Method::GET,
            AppError::not_found("missing"),
            "",
        );
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("text/html")
        );

        let response = browser_error(
            state,
            &headers,
            &Method::POST,
            AppError::bad_request("bad"),
            "",
        );
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let mut upper = HeaderMap::new();
        upper.insert(header::ACCEPT, HeaderValue::from_static("TEXT/HTML"));
        let response = browser_error(state, &upper, &Method::HEAD, AppError::not_found("x"), "");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let mut invalid = HeaderMap::new();
        invalid.insert(header::ACCEPT, HeaderValue::from_bytes(b"\xff").unwrap());
        let response = browser_error(state, &invalid, &Method::GET, AppError::not_found("x"), "");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = browser_error(
            state,
            &HeaderMap::new(),
            &Method::GET,
            AppError::message(StatusCode::INTERNAL_SERVER_ERROR, "boom"),
            "",
        );
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let broken = broken_template_state(fx.root.clone());
        let response = browser_error(
            &broken,
            &headers,
            &Method::GET,
            AppError::not_found("missing"),
            "",
        );
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    fn broken_template_state(root: PathBuf) -> AppState {
        let settings = Settings::new(root);
        let uploads = Arc::new(crate::upload::UploadStore::new(&settings));
        let trash = Arc::new(crate::trash::TrashStore::new(
            settings.root_dir.clone(),
            settings.trash_dir(),
        ));
        AppState {
            inner: Arc::new(Inner {
                settings: Arc::new(settings),
                permissions: Arc::new(PermissionManager::new(None).unwrap()),
                uploads,
                trash,
                audit: crate::audit::AuditStore::disabled(),
                #[cfg(feature = "ldap")]
                auth: None,
                metrics: Arc::new(Metrics::default()),
                templates: minijinja::Environment::new(),
                zip_slots: Arc::new(tokio::sync::Semaphore::new(1)),
                diagnostics: parking_lot::Mutex::new(std::collections::VecDeque::new()),
                storage_cache: parking_lot::Mutex::new(None),
                storage_refresh: tokio::sync::Mutex::new(()),
                storage_refreshing: std::sync::atomic::AtomicBool::new(false),
                started_unix: 0,
            }),
        }
    }

    #[tokio::test]
    async fn read_json_limited_covers_every_outcome() {
        let value = read_json_limited(Body::from(r#"{"ok":true}"#), 1024)
            .await
            .unwrap();
        assert_eq!(value["ok"], true);

        let stream = futures_util::stream::iter(vec![
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"{\"ok\":")),
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"true}")),
        ]);
        let value = read_json_limited(Body::from_stream(stream), 1024)
            .await
            .unwrap();
        assert_eq!(value["ok"], true);

        let error = read_json_limited(Body::from("{}"), 1).await.unwrap_err();
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);

        let error = read_json_limited(Body::empty(), 1024).await.unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let error = read_json_limited(Body::from("{"), 1024).await.unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let stream = futures_util::stream::iter(vec![Err::<bytes::Bytes, std::io::Error>(
            std::io::Error::other("broken"),
        )]);
        let error = read_json_limited(Body::from_stream(stream), 1024)
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }
}
