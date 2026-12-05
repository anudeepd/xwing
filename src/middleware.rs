//! Request identity, security headers, cache policy, and generic audit.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderValue, header};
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
    let embedded = request.extensions().get::<ldapgate::AuthUser>().cloned();
    let mut identity = if public_asset {
        crate::auth::Identity::anonymous()
    } else {
        match auth::identity(request.headers(), &state.settings, peer, embedded.as_ref()) {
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
    let nonce = if request.uri().query().unwrap_or("").contains("edit") {
        Some(uuid::Uuid::new_v4().simple().to_string())
    } else {
        None
    };
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let mut meta = RequestMeta::new(identity.clone(), peer, nonce, request_id.clone());
    if state.audit.enabled() && !skip_generic_audit(&path) {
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

    if state.audit.enabled() && !skip_generic_audit(&path) && identity.authenticated {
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
    tracing::debug!(
        method = %method,
        path = %path,
        status = response.status().as_u16(),
        duration_ms = started.elapsed().as_secs_f64() * 1000.0,
        user = %identity.user,
        "request"
    );
    response
}

fn apply_security_headers(
    _settings: &Settings,
    meta: &RequestMeta,
    path: &str,
    response: &mut Response,
) {
    if !path.starts_with("/_auth/") {
        let mut csp = String::from(
            "default-src 'self'; form-action 'self'; script-src 'self'; style-src 'self'",
        );
        if let Some(nonce) = &meta.csp_nonce {
            csp.push_str(&format!(" 'nonce-{nonce}'"));
        }
        csp.push_str("; img-src 'self' data:; font-src 'self' data:");
        response
            .headers_mut()
            .entry(header::CONTENT_SECURITY_POLICY)
            .or_insert(HeaderValue::from_str(&csp).expect("valid CSP"));
    }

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
    let Some(name) = path.rsplit('/').next() else {
        return false;
    };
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

fn skip_generic_audit(path: &str) -> bool {
    path.starts_with("/_auth/")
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

pub fn error_response(error: AppError) -> Response {
    error.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashed_asset_detection_matches_manifest() {
        assert!(is_hashed_asset("/static/assets/app-926339a1.js"));
        assert!(is_hashed_asset(
            "/static/assets/fonts/inter-latin-var-3100e775.woff2"
        ));
        assert!(!is_hashed_asset("/static/assets/app.js"));
        assert!(!is_hashed_asset("/static/assets/app-123.js"));
    }
}
