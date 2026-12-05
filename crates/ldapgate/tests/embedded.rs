use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use axum::Extension;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::middleware;
use axum::response::IntoResponse;
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use ldapgate::{
    AuthState, AuthUser, Config, Directory, DirectoryError, StaticDirectory, middleware as auth,
};
use tower::ServiceExt;

const ORIGIN: &str = "http://testserver";
const REFERER: &str = "http://testserver/_auth/login";

fn config(extra_proxy: &str) -> Config {
    let secure = if extra_proxy.contains("secure_cookies") {
        ""
    } else {
        "secure_cookies: false"
    };
    serde_yaml::from_str(&format!(
        r#"
ldap:
  url: ldap://127.0.0.1:389
  base_dn: dc=example,dc=com
  user_filter: "(uid={{username}})"
  allowed_users: [alice, bob]
  block_plaintext_ldap: false
proxy:
  secret_key: p8Kq2vN7xR4mT9wY6cJ3hF5sD1aL0zB8
  session_ttl: 3600
  idle_timeout: 300
  app_name: Test Gate
  user_header: X-Forwarded-User
  {secure}
  {extra_proxy}
"#,
        secure = secure
    ))
    .unwrap()
}

async fn app(extra_proxy: &str) -> Router {
    let directory = StaticDirectory::new()
        .with_user("alice", "secret")
        .with_user("bob", "bob-secret");
    app_with_directory(extra_proxy, Arc::new(directory)).await
}

async fn app_with_directory(extra_proxy: &str, directory: Arc<dyn Directory>) -> Router {
    let state = AuthState::new(config(extra_proxy), directory).unwrap();
    Router::new()
        .route("/", get(whoami))
        .route("/public", get(public_headers))
        .layer(middleware::from_fn_with_state(state, auth))
}

async fn whoami(
    Extension(user): Extension<AuthUser>,
    headers: http::HeaderMap,
) -> impl IntoResponse {
    format!(
        "{}:{}:{}:{}:{}:{}:{}",
        user.method as u8,
        user.username,
        headers
            .get("x-forwarded-user")
            .and_then(|value| value.to_str().ok())
            .unwrap_or(""),
        headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
            .unwrap_or(""),
        headers
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .unwrap_or(""),
        headers
            .get("x-forwarded-host")
            .and_then(|value| value.to_str().ok())
            .unwrap_or(""),
        headers.get(header::AUTHORIZATION).is_some(),
    )
}

async fn public_headers(headers: http::HeaderMap) -> impl IntoResponse {
    format!(
        "{}:{}",
        headers
            .get("x-forwarded-user")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("none"),
        headers.get(header::AUTHORIZATION).is_some()
    )
}

async fn read_response(response: http::Response<Body>) -> (StatusCode, http::HeaderMap, String) {
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&bytes).to_string())
}

fn request(method: &str, uri: &str) -> http::request::Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "testserver")
        .header(header::USER_AGENT, "ldapgate-test")
}

fn form_request(uri: &str, form: &str) -> http::Request<Body> {
    let mut request = request("POST", uri)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::ORIGIN, ORIGIN)
        .header(header::REFERER, REFERER)
        .body(Body::from(form.to_string()))
        .unwrap();
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4000))));
    request
}

fn with_peer(mut request: http::Request<Body>) -> http::Request<Body> {
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4000))));
    request
}

fn csrf_from(html: &str) -> String {
    let marker = "name=\"csrf_token\" value=\"";
    let start = html.find(marker).expect("csrf field") + marker.len();
    html[start..].split('"').next().unwrap().to_string()
}

fn cookie_from(headers: &http::HeaderMap) -> String {
    headers
        .get(header::SET_COOKIE)
        .expect("set-cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

async fn start_login(app: &Router) -> String {
    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/_auth/login").body(Body::empty()).unwrap(),
        ))
        .await
        .unwrap();
    let (status, _, html) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    csrf_from(&html)
}

async fn login(app: &Router, username: &str, password: &str) -> http::Response<Body> {
    let csrf = start_login(app).await;
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("username", username)
        .append_pair("password", password)
        .append_pair("csrf_token", &csrf)
        .append_pair("redirect", "/")
        .finish();
    app.clone()
        .oneshot(form_request("/_auth/login", &form))
        .await
        .unwrap()
}

#[tokio::test]
async fn browser_login_cookie_headers_and_logout() {
    let app = app("").await;

    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/")
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let (status, headers, _) = read_response(response).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        headers
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("/_auth/login?redirect=")
    );

    let response = login(&app, "alice", "secret").await;
    let (status, headers, _) = read_response(response).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let cookie = cookie_from(&headers);
    assert!(cookie.starts_with("ldapgate_session="));

    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/")
                .header(header::COOKIE, &cookie)
                .header("x-forwarded-user", "mallory")
                .header("x-forwarded-for", "203.0.113.9")
                .header("x-forwarded-proto", "https")
                .header("x-forwarded-host", "evil.example")
                .header(header::AUTHORIZATION, "Bearer spoofed")
                .header(header::HOST, "testserver")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let (status, headers, body_text) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_text, "0:alice:alice:127.0.0.1:http:testserver:false");
    assert_eq!(headers.get("x-frame-options").unwrap(), "DENY");
    assert_eq!(headers.get("x-content-type-options").unwrap(), "nosniff");

    let form = url::form_urlencoded::Serializer::new(String::new()).finish();
    let mut logout = form_request("/_auth/logout", &form);
    logout
        .headers_mut()
        .insert(header::COOKIE, cookie.parse().unwrap());
    let response = app.clone().oneshot(logout).await.unwrap();
    let (status, headers, _) = read_response(response).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/_auth/login");
    assert!(
        headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );

    let response = app
        .oneshot(with_peer(
            request("GET", "/")
                .header(header::COOKIE, &cookie)
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

struct CountingDirectory {
    inner: StaticDirectory,
    calls: AtomicUsize,
}

#[async_trait]
impl Directory for CountingDirectory {
    async fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<ldapgate::AuthenticatedUser, DirectoryError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.authenticate(username, password).await
    }
}

#[tokio::test]
async fn basic_auth_challenges_accepts_caches_and_strips_headers() {
    let directory = Arc::new(CountingDirectory {
        inner: StaticDirectory::new().with_user("alice", "secret"),
        calls: AtomicUsize::new(0),
    });
    let app = app_with_directory("", directory.clone()).await;

    let response = app
        .clone()
        .oneshot(with_peer(request("GET", "/").body(Body::empty()).unwrap()))
        .await
        .unwrap();
    let (status, headers, _) = read_response(response).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(
        headers
            .get(header::WWW_AUTHENTICATE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Basic realm=\"Test Gate\"")
    );

    let credentials = STANDARD.encode("alice:secret");
    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/")
                .header(header::AUTHORIZATION, format!("Basic {credentials}"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let (status, headers, body_text) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_text, "1:alice:alice:127.0.0.1:http:testserver:false");
    assert!(headers.get(header::AUTHORIZATION).is_none());
    assert_eq!(directory.calls.load(Ordering::SeqCst), 1);

    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/")
                .header(header::AUTHORIZATION, format!("Basic {credentials}"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(directory.calls.load(Ordering::SeqCst), 1);

    let wrong = STANDARD.encode("alice:wrong");
    let response = app
        .oneshot(with_peer(
            request("GET", "/")
                .header(header::AUTHORIZATION, format!("Basic {wrong}"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(directory.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn login_failures_lock_out_the_ip_and_user() {
    let app = app("rate_limit_max_failures: 3\n  rate_limit_window_seconds: 60\n  rate_limit_lockout_seconds: 60").await;
    for _ in 0..3 {
        let response = login(&app, "alice", "wrong").await;
        let (status, _, html) = read_response(response).await;
        assert_eq!(status, StatusCode::OK);
        assert!(html.contains("Invalid username or password"));
    }
    let response = login(&app, "alice", "secret").await;
    let (status, _, html) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Too many attempts"));
}

#[tokio::test]
async fn csrf_origin_and_logout_method_are_enforced() {
    let app = app("").await;

    let form = "username=alice&password=secret&csrf_token=x";
    let response = app
        .clone()
        .oneshot(with_peer(
            request("POST", "/_auth/login")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let response = app
        .clone()
        .oneshot(form_request("/_auth/login", form))
        .await
        .unwrap();
    let (status, _, html) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Invalid form submission"));

    let csrf = start_login(&app).await;
    let form = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("username", "alice")
        .append_pair("password", "secret")
        .append_pair("csrf_token", &csrf)
        .finish();
    let response = app
        .clone()
        .oneshot(form_request("/_auth/login", &form))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let response = app
        .clone()
        .oneshot(form_request("/_auth/login", &form))
        .await
        .unwrap();
    let (status, _, html) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("Invalid form submission"));

    let response = app
        .oneshot(with_peer(
            request("GET", "/_auth/logout").body(Body::empty()).unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn public_paths_skip_auth_and_spoofing_is_stripped() {
    let app = app("static_paths: [\"/public\"]").await;
    let response = app
        .oneshot(with_peer(
            request("GET", "/public")
                .header("x-forwarded-user", "mallory")
                .header(header::AUTHORIZATION, "Basic c3Bvb2Y6c3Bvb2Y=")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let (status, headers, body_text) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body_text, "none:false");
    assert!(headers.get("x-forwarded-user").is_none());
}

#[tokio::test]
async fn secure_cookies_require_https_from_a_trusted_proxy() {
    let app = app(
        "secure_cookies: true\n  trusted_proxies: [\"127.0.0.1\"]\n  static_paths: [\"/public\"]",
    )
    .await;

    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/public").body(Body::empty()).unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);

    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/public")
                .header("x-forwarded-proto", "https")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let mut untrusted = request("GET", "/_auth/login").body(Body::empty()).unwrap();
    untrusted
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([10, 0, 0, 2], 4000))));
    untrusted
        .headers_mut()
        .insert("x-forwarded-proto", "https".parse().unwrap());
    let response = app.clone().oneshot(untrusted).await.unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);

    let response = app
        .clone()
        .oneshot(with_peer(
            request("GET", "/_auth/login").body(Body::empty()).unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);

    let response = app
        .oneshot(with_peer(
            request("GET", "/_auth/login")
                .header("x-forwarded-proto", "https")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let (status, headers, _) = read_response(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::SET_COOKIE).is_none());
}

#[tokio::test]
async fn malformed_session_cookies_are_cleared() {
    let app = app("").await;
    let response = app
        .oneshot(with_peer(
            request("GET", "/")
                .header(header::COOKIE, "ldapgate_session=garbage")
                .header(header::ACCEPT, "text/html")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let (status, headers, _) = read_response(response).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(
        headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
}
