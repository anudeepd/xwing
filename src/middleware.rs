//! Request identity, security headers, cache policy, and generic audit.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderName, HeaderValue, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::auth::{self, RequestMeta};
use crate::config::Settings;
use crate::error::AppError;
use crate::metrics::ActiveGuard;
use crate::state::AppState;

/// Tests and in-process calls can supply a peer without ConnectInfo.
#[derive(Clone, Copy, Debug)]
pub struct PeerAddr(pub Option<SocketAddr>);

pub const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=()";

#[cfg(feature = "ldap")]
fn is_browser_ui_request(method: &axum::http::Method, headers: &axum::http::HeaderMap) -> bool {
    if matches!(
        method.as_str(),
        "PROPFIND" | "PROPPATCH" | "MKCOL" | "COPY" | "MOVE" | "LOCK" | "UNLOCK" | "OPTIONS"
    ) {
        return false;
    }
    let basic_auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("basic ")
        });
    if basic_auth {
        return false;
    }
    const INDICATOR_HEADERS: [&str; 5] = [
        "sec-fetch-mode",
        "sec-fetch-site",
        "sec-fetch-dest",
        "origin",
        "referer",
    ];
    INDICATOR_HEADERS
        .iter()
        .any(|name| headers.contains_key(*name))
}

#[cfg(feature = "ldap")]
pub async fn normalize_permissions_policy(request: Request, next: Next) -> Response {
    let browser_ui = is_browser_ui_request(request.method(), request.headers());
    let mut response = next.run(request).await;
    if browser_ui && response.status() == axum::http::StatusCode::UNAUTHORIZED {
        response.headers_mut().remove(header::WWW_AUTHENTICATE);
    }
    response.headers_mut().insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    response
}

pub async fn context(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let path = request.uri().path().to_string();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
        .or_else(|| {
            request
                .extensions()
                .get::<PeerAddr>()
                .and_then(|peer| peer.0)
        });
    let public_asset = path == "/static"
        || path.starts_with("/static/")
        || path == "/favicon.svg"
        || path == "/favicon.ico"
        || path == "/_xwing/healthz"
        || path == "/_xwing/readyz";
    #[cfg(feature = "ldap")]
    let embedded = request
        .extensions()
        .get::<ldapgate::AuthUser>()
        .map(|user| user.username.as_str());
    #[cfg(not(feature = "ldap"))]
    let embedded: Option<&str> = None;
    let mut identity = if public_asset {
        crate::auth::Identity::anonymous()
    } else {
        match auth::identity(request.headers(), &state.settings, peer, embedded) {
            Ok(identity) => identity,
            Err(error) => {
                state
                    .metrics
                    .auth_denied
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return error.into_response();
            }
        }
    };
    identity.perms = state.permissions.perms_for(&identity.user);
    let nonce = if public_asset && path != "/static" {
        None
    } else {
        Some(uuid::Uuid::new_v4().simple().to_string())
    };
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 128
                && value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        })
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let mut meta = RequestMeta::new(identity.clone(), peer, nonce, request_id.clone());
    if state.audit.enabled() && !skip_generic_audit(request.method(), &path) {
        let (parts, body) = request.into_parts();
        let (details, body) = match capture_audit_details(&parts.headers, body).await {
            Ok(result) => result,
            Err(error) => return error.into_response(),
        };
        meta.audit_details = details;
        request = Request::from_parts(parts, body);
    }
    request.extensions_mut().insert(meta.clone());

    state
        .metrics
        .requests
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    state
        .metrics
        .active
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _guard = ActiveGuard(&state.metrics);

    let method = request.method().clone();
    let started = std::time::Instant::now();
    let mut response = next.run(request).await;
    state.metrics.observe_status(response.status().as_u16());

    if let Some(length) = response
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
    {
        state
            .metrics
            .response_bytes
            .fetch_add(length, std::sync::atomic::Ordering::Relaxed);
    }

    apply_security_headers(&state.settings, &meta, &path, &mut response);
    response.headers_mut().insert(
        "x-request-id",
        HeaderValue::from_str(&request_id).expect("ascii id"),
    );

    if state.audit.enabled() && !skip_generic_audit(&method, &path) && identity.authenticated {
        let duration_ms = started.elapsed().as_secs_f64() * 1000.0;
        state
            .audit
            .record(crate::audit::AuditEvent {
                username: identity.user.clone(),
                method: method.to_string(),
                path: path.clone(),
                details: meta.audit_details.clone(),
                status_code: response.status().as_u16(),
                duration_ms,
            })
            .await;
    }
    let status = response.status().as_u16();
    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    let user = &identity.user;
    tracing::debug!(%method, %path, status, duration_ms = total_ms, %user, "request");
    response
}

fn apply_security_headers(
    _settings: &Settings,
    meta: &RequestMeta,
    path: &str,
    response: &mut Response,
) {
    if !path.starts_with("/_auth/") {
        let mut csp = String::from("default-src 'self'; form-action 'self'");
        for directive in ["script-src 'self'", "style-src 'self'"] {
            csp.push_str("; ");
            csp.push_str(directive);
            if let Some(nonce) = &meta.csp_nonce {
                csp.push_str(&format!(" 'nonce-{nonce}'"));
            }
        }
        csp.push_str(
            "; img-src 'self' data:; font-src 'self' data:; style-src-attr 'unsafe-inline'",
        );
        response
            .headers_mut()
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert(HeaderValue::from_str(&csp).expect("valid CSP"));
    }
    response
        .headers_mut()
        .entry(HeaderName::from_static("permissions-policy"))
        .or_insert(HeaderValue::from_static(PERMISSIONS_POLICY));

    let hashed_asset = path.starts_with("/static/assets/") && is_hashed_asset(path);
    let cache = if hashed_asset {
        Some("public, max-age=31536000, immutable")
    } else if path.starts_with("/static/")
        || path == "/favicon.svg"
        || response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.starts_with("text/html"))
            .unwrap_or(false)
    {
        Some("no-cache, must-revalidate")
    } else {
        None
    };
    if let Some(cache) = cache {
        response
            .headers_mut()
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static(cache));
    }
}

fn is_hashed_asset(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    let Some(dot) = name.rfind('.') else {
        return false;
    };
    let extension = &name[dot + 1..];
    if !matches!(extension, "js" | "css" | "woff" | "woff2") {
        return false;
    }
    let stem = &name[..dot];
    let Some(dash) = stem.rfind('-') else {
        return false;
    };
    let suffix = &stem[dash + 1..];
    suffix.len() == 8 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

async fn capture_audit_details(
    headers: &axum::http::HeaderMap,
    body: axum::body::Body,
) -> Result<(Option<String>, axum::body::Body), AppError> {
    let Some(content_length) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
    else {
        return Ok((None, body));
    };
    if content_length == 0 || content_length > 32_000 {
        return Ok((None, body));
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let json = content_type.contains("application/json");
    if !json && !content_type.starts_with("text/") {
        return Ok((None, body));
    }
    let bytes = axum::body::to_bytes(body, 32_768)
        .await
        .map_err(|_| AppError::bad_request("Invalid request body"))?;
    let details = if json {
        match serde_json::from_slice::<serde_json::Value>(&bytes) {
            Ok(mut value) => {
                redact_audit_secrets(&mut value);
                serde_json::to_string(&value)
                    .ok()
                    .map(|text| truncate(&text, 16_000))
            }
            Err(_) => None,
        }
    } else {
        Some(truncate(&String::from_utf8_lossy(&bytes), 16_000))
    };
    Ok((details, axum::body::Body::from(bytes)))
}

fn redact_audit_secrets(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                let lowered = key.to_ascii_lowercase();
                if lowered.contains("password") || lowered.contains("token") {
                    *value = serde_json::Value::String("[redacted]".to_string());
                } else {
                    redact_audit_secrets(value);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                redact_audit_secrets(item);
            }
        }
        _ => {}
    }
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn skip_generic_audit(method: &axum::http::Method, path: &str) -> bool {
    matches!(
        method.as_str(),
        "GET" | "HEAD" | "OPTIONS" | "PROPFIND" | "PUT" | "DELETE" | "MKCOL" | "COPY" | "MOVE"
    ) || path.starts_with("/_auth/")
        || path.starts_with("/_upload/")
        || path.starts_with("/static/")
        || path == "/favicon.svg"
        || path.starts_with("/api/admin/")
        || path == "/admin"
        || path == "/_bulk/delete"
        || path == "/_bulk/zip"
        || path.starts_with("/api/restore/")
        || path.starts_with("/_xwing/")
}

#[cfg(test)]
pub fn error_response(error: AppError) -> Response {
    error.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use axum::Router;
    use axum::body::Body;
    use axum::http::{Method, StatusCode};
    use tower::ServiceExt;

    fn settings(root: &Path) -> Settings {
        let mut settings = Settings::new(root.to_path_buf());
        settings.validate().unwrap();
        settings
    }

    fn state(settings: Settings) -> AppState {
        AppState::new(settings).unwrap()
    }

    fn request(method: Method, uri: &str, body: Body) -> Request {
        Request::builder()
            .method(method)
            .uri(uri)
            .body(body)
            .unwrap()
    }

    fn with_connect_peer(mut request: Request, ip: [u8; 4]) -> Request {
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((ip, 4242))));
        request
    }

    fn with_peer_addr(mut request: Request, peer: Option<[u8; 4]>) -> Request {
        request
            .extensions_mut()
            .insert(PeerAddr(peer.map(|ip| SocketAddr::from((ip, 4242)))));
        request
    }

    fn app(state: AppState) -> Router {
        Router::new()
            .fallback(echo)
            .layer(axum::middleware::from_fn_with_state(state.clone(), context))
            .with_state(state)
    }

    async fn echo(request: Request) -> Response {
        let length = request.headers().get("x-test-response-length").cloned();
        let content_type = request.headers().get("x-test-response-type").cloned();
        let cache = request.headers().get("x-test-response-cache").cloned();
        let csp = request.headers().get("x-test-response-csp").cloned();
        let status = request
            .headers()
            .get("x-test-status")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u16>().ok())
            .unwrap_or(200);
        let meta = request.extensions().get::<RequestMeta>().cloned();
        let body = axum::body::to_bytes(request.into_body(), usize::MAX)
            .await
            .unwrap_or_default();
        let user = meta
            .as_ref()
            .map(|meta| meta.identity.user.clone())
            .unwrap_or_default();
        let nonce = meta
            .as_ref()
            .and_then(|meta| meta.csp_nonce.clone())
            .unwrap_or_else(|| "-".to_string());
        let details = meta
            .as_ref()
            .and_then(|meta| meta.audit_details.clone())
            .unwrap_or_else(|| "-".to_string());
        let id = meta
            .as_ref()
            .map(|meta| meta.request_id.clone())
            .unwrap_or_default();
        let mut response = Response::new(Body::from(format!(
            "user={user}\nnonce={nonce}\nid={id}\ndetails={details}\nbody={}",
            String::from_utf8_lossy(&body)
        )));
        *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
        if let Some(value) = length {
            response.headers_mut().insert(header::CONTENT_LENGTH, value);
        }
        if let Some(value) = content_type {
            response.headers_mut().insert(header::CONTENT_TYPE, value);
        }
        if let Some(value) = cache {
            response.headers_mut().insert(header::CACHE_CONTROL, value);
        }
        if let Some(value) = csp {
            response
                .headers_mut()
                .insert(header::CONTENT_SECURITY_POLICY, value);
        }
        response
    }

    async fn body_text(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn details_of(body: &str) -> &str {
        body.split("details=")
            .nth(1)
            .and_then(|rest| rest.split("\nbody=").next())
            .unwrap()
    }

    fn audit_settings(root: &Path, db: &Path) -> Settings {
        let mut settings = settings(root);
        settings.audit_db = Some(db.to_path_buf());
        settings
    }

    fn json_request(uri: &str, body: &str) -> Request {
        Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::CONTENT_LENGTH, body.len().to_string())
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    #[test]
    fn hashed_asset_detection_matches_manifest() {
        assert!(is_hashed_asset("/static/assets/app-926339a1.js"));
        assert!(is_hashed_asset(
            "/static/assets/fonts/inter-latin-var-3100e775.woff2"
        ));
        assert!(is_hashed_asset("/app-926339a1.css"));
        assert!(is_hashed_asset("/app-926339a1.woff"));
        assert!(!is_hashed_asset("/static/assets/app.js"));
        assert!(!is_hashed_asset("/static/assets/app-123.js"));
        assert!(!is_hashed_asset("/static/assets/app-926339a1x.js"));
        assert!(!is_hashed_asset("/static/assets/app-926339a.js"));
        assert!(!is_hashed_asset("/static/assets/app-926339a!.js"));
        assert!(!is_hashed_asset("/static/assets/app-926339a1.png"));
        assert!(!is_hashed_asset("/static/assets/app926339a1.js"));
        assert!(!is_hashed_asset("/static/assets/app"));
        assert!(!is_hashed_asset(""));
    }

    #[tokio::test]
    async fn public_assets_skip_identity_and_receive_a_csp() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = settings(&root);
        settings.require_auth = true;
        let state = state(settings);
        let app = app(state.clone());

        for path in [
            "/static",
            "/static/app.js",
            "/favicon.svg",
            "/favicon.ico",
            "/_xwing/healthz",
            "/_xwing/readyz",
        ] {
            let response = app
                .clone()
                .oneshot(request(Method::GET, path, Body::empty()))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(
                response
                    .headers()
                    .contains_key(header::CONTENT_SECURITY_POLICY),
                "{path}"
            );
            assert!(body_text(response).await.contains("user=anonymous"));
        }
        assert_eq!(
            state
                .metrics
                .auth_denied
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    #[tokio::test]
    async fn cache_policy_covers_hashed_plain_and_html_responses() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let state = state(settings(&root));
        let app = app(state);

        for (path, expected) in [
            (
                "/static/assets/app-926339a1.js",
                Some("public, max-age=31536000, immutable"),
            ),
            ("/static/assets/app.js", Some("no-cache, must-revalidate")),
            (
                "/static/assets/app-123.js",
                Some("no-cache, must-revalidate"),
            ),
            ("/static/app.js", Some("no-cache, must-revalidate")),
            ("/favicon.svg", Some("no-cache, must-revalidate")),
            ("/favicon.ico", None),
            ("/plain", None),
        ] {
            let response = app
                .clone()
                .oneshot(request(Method::GET, path, Body::empty()))
                .await
                .unwrap();
            assert_eq!(
                response
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .and_then(|value| value.to_str().ok()),
                expected,
                "{path}"
            );
        }

        for (content_type, expected) in [
            (
                "text/html; charset=utf-8",
                Some("no-cache, must-revalidate"),
            ),
            ("text/plain", None),
            ("application/json", None),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/page")
                        .header("x-test-response-type", content_type)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response
                    .headers()
                    .get(header::CACHE_CONTROL)
                    .and_then(|value| value.to_str().ok()),
                expected,
                "{content_type}"
            );
            assert!(
                response
                    .headers()
                    .contains_key(header::CONTENT_SECURITY_POLICY)
            );
        }

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/page")
                    .header(
                        "x-test-response-type",
                        HeaderValue::from_bytes(b"text/\xff").unwrap(),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.headers().get(header::CACHE_CONTROL).is_none());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/static/app.js")
                    .header("x-test-response-cache", "max-age=0")
                    .header("x-test-response-csp", "custom-policy")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "max-age=0"
        );
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .unwrap(),
            "custom-policy"
        );

        let response = app
            .oneshot(request(Method::GET, "/_auth/login", Body::empty()))
            .await
            .unwrap();
        assert!(
            response
                .headers()
                .get(header::CONTENT_SECURITY_POLICY)
                .is_none()
        );
    }

    #[tokio::test]
    async fn nonce_and_request_id_are_derived_per_request() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(settings(&root)));

        let response = app
            .clone()
            .oneshot(request(Method::GET, "/?view=1", Body::empty()))
            .await
            .unwrap();
        let csp = response
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let first_body = body_text(response).await;
        let first = first_body
            .split("nonce=")
            .nth(1)
            .and_then(|rest| rest.split('\n').next())
            .unwrap()
            .to_string();
        assert_eq!(first.len(), 32, "{first_body}");
        assert!(
            csp.contains(&format!("script-src 'self' 'nonce-{first}'")),
            "{csp}"
        );
        assert!(
            csp.contains(&format!("style-src 'self' 'nonce-{first}'")),
            "{csp}"
        );
        assert!(csp.contains("style-src-attr 'unsafe-inline'"), "{csp}");

        let response = app
            .clone()
            .oneshot(request(Method::GET, "/?edit=1", Body::empty()))
            .await
            .unwrap();
        let second_body = body_text(response).await;
        let second = second_body
            .split("nonce=")
            .nth(1)
            .and_then(|rest| rest.split('\n').next())
            .unwrap()
            .to_string();
        assert_eq!(second.len(), 32, "{second_body}");
        assert_ne!(first, second, "nonce is derived per request");

        let response = app
            .clone()
            .oneshot(request(Method::GET, "/static/assets/app.js", Body::empty()))
            .await
            .unwrap();
        assert!(body_text(response).await.contains("nonce=-"));

        let response = app
            .clone()
            .oneshot(request(Method::GET, "/static", Body::empty()))
            .await
            .unwrap();
        let static_csp = response
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let static_body = body_text(response).await;
        let static_nonce = static_body
            .split("nonce=")
            .nth(1)
            .and_then(|rest| rest.split('\n').next())
            .unwrap()
            .to_string();
        assert_eq!(static_nonce.len(), 32, "{static_body}");
        assert!(
            static_csp.contains(&format!("script-src 'self' 'nonce-{static_nonce}'")),
            "{static_csp}"
        );

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("x-request-id", "abc-123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers().get("x-request-id").unwrap(), "abc-123");
        assert!(body_text(response).await.contains("id=abc-123"));

        let response = app
            .clone()
            .oneshot(request(Method::GET, "/", Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.headers().get("x-request-id").unwrap().len(), 32);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("x-request-id", "")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers().get("x-request-id").unwrap().len(), 32);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("x-request-id", HeaderValue::from_bytes(b"bad\xff").unwrap())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers().get("x-request-id").unwrap().len(), 32);
    }

    #[tokio::test]
    async fn required_auth_rejects_missing_and_untrusted_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = settings(&root);
        settings.require_auth = true;
        let state = state(settings);
        let app = app(state.clone());

        let response = app
            .clone()
            .oneshot(request(Method::GET, "/files", Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/files")
                    .header("x-forwarded-user", "mallory")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            state
                .metrics
                .auth_denied
                .load(std::sync::atomic::Ordering::Relaxed),
            2
        );
    }

    #[tokio::test]
    async fn trusted_proxy_identity_uses_connect_info_and_peer_addr() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = settings(&root);
        settings.require_auth = true;
        settings.trusted_auth_proxies = vec!["127.0.0.1/32".parse().unwrap()];
        let app = app(state(settings));

        let request = with_connect_peer(
            Request::builder()
                .uri("/files")
                .header("x-forwarded-user", "Alice")
                .body(Body::empty())
                .unwrap(),
            [127, 0, 0, 1],
        );
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("user=alice"));

        let request = with_peer_addr(
            Request::builder()
                .uri("/files")
                .header("x-forwarded-user", "Bob")
                .body(Body::empty())
                .unwrap(),
            Some([127, 0, 0, 1]),
        );
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("user=bob"));

        let request = with_peer_addr(
            Request::builder()
                .uri("/files")
                .header("x-forwarded-user", "Carol")
                .header("x-xwing-peer-ip", "127.0.0.1")
                .body(Body::empty())
                .unwrap(),
            None,
        );
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let oversized_id = "x".repeat(200);
        let request = with_peer_addr(
            Request::builder()
                .uri("/files")
                .header("x-forwarded-user", "Bob")
                .header("x-request-id", &oversized_id)
                .body(Body::empty())
                .unwrap(),
            Some([127, 0, 0, 1]),
        );
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let echoed = response.headers()["x-request-id"].to_str().unwrap();
        assert_ne!(echoed, oversized_id);
        assert!(echoed.len() <= 128);

        let request = with_connect_peer(
            Request::builder()
                .uri("/files")
                .header("x-forwarded-user", "Dave")
                .body(Body::empty())
                .unwrap(),
            [10, 0, 0, 2],
        );
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn embedded_auth_user_extension_wins_over_headers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = settings(&root);
        settings.ldap_config = Some(dir.path().join("ldap.yaml"));
        let app = app(state(settings));

        let mut embedded = Request::builder()
            .uri("/files")
            .header("x-forwarded-user", "mallory")
            .body(Body::empty())
            .unwrap();
        embedded.extensions_mut().insert(ldapgate::AuthUser {
            username: "Alice".to_string(),
            display_name: None,
            groups: Vec::new(),
            method: ldapgate::AuthMethod::Session,
        });
        let response = app.clone().oneshot(embedded).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(body_text(response).await.contains("user=alice"));

        let response = app
            .oneshot(request(Method::GET, "/files", Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn audit_records_json_details_with_secrets_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = audit_settings(&root, &dir.path().join("audit.db"));
        settings.trusted_auth_proxies = vec!["127.0.0.1/32".parse().unwrap()];
        let state = state(settings);
        let app = app(state.clone());
        let payload = r#"{"password":"secret","nested":{"token":"x","ok":1},"list":[{"token":"y"},{"value":true}],"n":3}"#;
        let request = with_connect_peer(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, payload.len().to_string())
                .header("x-forwarded-user", "Alice")
                .body(Body::from(payload.to_string()))
                .unwrap(),
            [127, 0, 0, 1],
        );
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_text(response).await;
        assert!(body.contains("user=alice"));
        let details = details_of(&body);
        assert!(details.contains("[redacted]"), "{details}");
        assert!(!details.contains("secret"), "{details}");
        assert!(details.contains("\"ok\":1"), "{details}");
        assert!(details.contains("\"value\":true"), "{details}");
        assert!(details.contains("\"n\":3"), "{details}");
        assert_eq!(
            state
                .metrics
                .requests
                .load(std::sync::atomic::Ordering::Relaxed),
            1
        );
    }

    #[tokio::test]
    async fn audit_truncates_large_text_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(audit_settings(&root, &dir.path().join("audit.db"))));
        let payload = "a".repeat(20_000);
        let request = Request::builder()
            .method(Method::POST)
            .uri("/files")
            .header(header::CONTENT_TYPE, "text/plain")
            .header(header::CONTENT_LENGTH, payload.len().to_string())
            .body(Body::from(payload))
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = body_text(response).await;
        assert_eq!(details_of(&body).len(), 16_000);
    }

    #[tokio::test]
    async fn audit_ignores_bodies_without_usable_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(audit_settings(&root, &dir.path().join("audit.db"))));

        let mut requests = Vec::new();
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        );
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, "0")
                .body(Body::from("{}"))
                .unwrap(),
        );
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, "40000")
                .body(Body::from("{}"))
                .unwrap(),
        );
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .header(header::CONTENT_LENGTH, "2")
                .body(Body::from("{}"))
                .unwrap(),
        );
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(
                    header::CONTENT_TYPE,
                    HeaderValue::from_bytes(b"text/\xff").unwrap(),
                )
                .header(header::CONTENT_LENGTH, "2")
                .body(Body::from("{}"))
                .unwrap(),
        );
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, "many")
                .body(Body::from("{}"))
                .unwrap(),
        );
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/json")
                .header(
                    header::CONTENT_LENGTH,
                    HeaderValue::from_bytes(b"2\xff").unwrap(),
                )
                .body(Body::from("{}"))
                .unwrap(),
        );
        requests.push(
            Request::builder()
                .method(Method::POST)
                .uri("/files")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, "1")
                .body(Body::from("{"))
                .unwrap(),
        );

        for request in requests {
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = body_text(response).await;
            assert_eq!(details_of(&body), "-", "{body}");
        }
    }

    #[tokio::test]
    async fn audit_skips_its_generic_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(audit_settings(&root, &dir.path().join("audit.db"))));

        for path in [
            "/_auth/login",
            "/_upload/session",
            "/static/app.js",
            "/favicon.svg",
            "/api/admin/users",
            "/admin",
            "/_bulk/delete",
            "/_bulk/zip",
            "/api/restore/abc",
            "/_xwing/healthz",
            "/_xwing/metrics",
            "/files",
        ] {
            let response = app.clone().oneshot(json_request(path, "{}")).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            let body = body_text(response).await;
            if path == "/files" {
                assert_eq!(details_of(&body), "{}");
            } else {
                assert_eq!(details_of(&body), "-", "{path}");
            }
        }
    }

    #[tokio::test]
    async fn audit_body_failures_return_bad_request() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(audit_settings(&root, &dir.path().join("audit.db"))));
        let body = axum::body::Body::from_stream(futures_util::stream::once(async {
            Err::<bytes::Bytes, std::io::Error>(std::io::Error::other("boom"))
        }));
        let request = Request::builder()
            .method(Method::POST)
            .uri("/files")
            .header(header::CONTENT_TYPE, "text/plain")
            .header(header::CONTENT_LENGTH, "3")
            .body(body)
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn response_content_length_updates_metrics_only_when_numeric() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let state = state(settings(&root));
        let app = app(state.clone());

        for value in [
            HeaderValue::from_static("12"),
            HeaderValue::from_static("many"),
            HeaderValue::from_bytes(b"1\xff").unwrap(),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/files")
                        .header("x-test-response-length", value)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
        let response = app
            .oneshot(request(Method::GET, "/files", Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            state
                .metrics
                .response_bytes
                .load(std::sync::atomic::Ordering::Relaxed),
            12
        );
    }

    #[tokio::test]
    async fn test_response_status_header_is_applied() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(settings(&root)));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/files")
                    .header("x-test-status", "204")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn request_logging_runs_with_debug_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(settings(&root)));
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_writer(std::io::sink)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        tracing::callsite::rebuild_interest_cache();
        let response = app
            .oneshot(request(Method::GET, "/files", Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn error_response_keeps_the_error_status() {
        let response = error_response(AppError::forbidden("no"));
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn skip_generic_audit_skips_read_and_semantic_methods() {
        for method in [
            Method::GET,
            Method::HEAD,
            Method::OPTIONS,
            Method::PUT,
            Method::DELETE,
            Method::from_bytes(b"PROPFIND").unwrap(),
            Method::from_bytes(b"MKCOL").unwrap(),
            Method::from_bytes(b"COPY").unwrap(),
            Method::from_bytes(b"MOVE").unwrap(),
        ] {
            assert!(skip_generic_audit(&method, "/files"), "{method}");
        }
        assert!(!skip_generic_audit(&Method::POST, "/files"));
    }

    #[tokio::test]
    async fn permissions_policy_is_applied_without_interest_cohort() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let app = app(state(settings(&root)));
        let response = app
            .oneshot(request(Method::GET, "/files", Body::empty()))
            .await
            .unwrap();
        assert_eq!(response.headers()["permissions-policy"], PERMISSIONS_POLICY);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn ldap_normalize_permissions_policy_strips_interest_cohort() {
        let app = axum::Router::new()
            .route(
                "/_auth/login",
                axum::routing::get(|| async {
                    (
                        [(
                            "permissions-policy",
                            "camera=(), microphone=(), geolocation=(), interest-cohort=()",
                        )],
                        "login",
                    )
                }),
            )
            .layer(axum::middleware::from_fn(normalize_permissions_policy));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/_auth/login")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers()["permissions-policy"], PERMISSIONS_POLICY);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn ldap_normalize_permissions_policy_hides_basic_challenge_from_browsers() {
        let app = axum::Router::new()
            .fallback(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    [("www-authenticate", "Basic realm=\"xwing\"")],
                    "unauthorized",
                )
            })
            .layer(axum::middleware::from_fn(normalize_permissions_policy));

        let browser = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/files")
                    .header("sec-fetch-mode", "cors")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(browser.status(), StatusCode::UNAUTHORIZED);
        assert!(!browser.headers().contains_key(header::WWW_AUTHENTICATE));

        let json_client = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/data.json")
                    .header("accept", "application/json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(json_client.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            json_client.headers()[header::WWW_AUTHENTICATE],
            "Basic realm=\"xwing\""
        );

        let cookie_client = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/data.json")
                    .header("cookie", "theme=dark")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cookie_client.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            cookie_client.headers()[header::WWW_AUTHENTICATE],
            "Basic realm=\"xwing\""
        );

        let webdav = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PROPFIND")
                    .uri("/files")
                    .header("sec-fetch-mode", "cors")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(webdav.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            webdav.headers()[header::WWW_AUTHENTICATE],
            "Basic realm=\"xwing\""
        );

        let bare = app
            .oneshot(
                Request::builder()
                    .uri("/files")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bare.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            bare.headers()[header::WWW_AUTHENTICATE],
            "Basic realm=\"xwing\""
        );
    }
}
