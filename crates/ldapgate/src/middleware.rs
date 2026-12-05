//! Axum middleware for embedded LDAP authentication.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use dashmap::DashMap;
use ipnet::IpNet;
use sha2::{Digest, Sha256};
use tracing::{debug, info, warn};

use crate::config::{Config, ConfigError, ProxyConfig, is_safe_host};
use crate::directory::{Directory, DirectoryError, LdapDirectory};
use crate::login::{login_page, safe_redirect};
use crate::session::{Claims, SessionError, SessionManager, client_binding, parse_cookie};

const LOGIN_BODY_LIMIT: usize = 64 * 1024;
const MAX_RATE_ENTRIES: usize = 10_000;
const MAX_BASIC_CACHE_ENTRIES: usize = 10_000;

#[derive(Clone, Debug)]
pub struct AuthUser {
    pub username: String,
    pub display_name: Option<String>,
    pub groups: Vec<String>,
    pub method: AuthMethod,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthMethod {
    Session,
    Basic,
}

#[derive(Clone)]
pub struct AuthState {
    inner: Arc<Inner>,
}

struct Inner {
    config: Config,
    sessions: SessionManager,
    directory: Arc<dyn Directory>,
    basic_cache: DashMap<String, BasicCacheEntry>,
    rate: DashMap<String, Attempts>,
    header_name: HeaderName,
    trusted_proxies: Vec<IpNet>,
}

#[derive(Clone)]
struct BasicCacheEntry {
    user: AuthUser,
    expires: Instant,
}

#[derive(Clone, Debug)]
struct Attempts {
    failures: VecDeque<Instant>,
    locked_until: Option<Instant>,
}

impl AuthState {
    pub fn new(config: Config, directory: Arc<dyn Directory>) -> Result<Self, ConfigError> {
        config.validate()?;
        let sessions = SessionManager::new(&config.proxy).map_err(|_| ConfigError::WeakSecret)?;
        let header_name = HeaderName::from_bytes(config.proxy.user_header.as_bytes())
            .map_err(|_| ConfigError::Invalid("proxy.user_header is invalid".to_string()))?;
        let trusted_proxies = config.proxy.trusted_proxy_networks();
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                sessions,
                directory,
                basic_cache: DashMap::new(),
                rate: DashMap::new(),
                header_name,
                trusted_proxies,
            }),
        })
    }

    pub fn from_config(config: Config) -> Result<Self, ConfigError> {
        let directory = LdapDirectory::new(config.ldap.clone())
            .map_err(|error| ConfigError::Invalid(error.to_string()))?;
        Self::new(config, Arc::new(directory))
    }

    pub fn from_path(path: impl AsRef<std::path::Path>) -> Result<Self, ConfigError> {
        Self::from_config(Config::from_path(path)?)
    }

    pub fn config(&self) -> &Config {
        &self.inner.config
    }

    pub fn sessions(&self) -> &SessionManager {
        &self.inner.sessions
    }

    pub fn user_header(&self) -> &HeaderName {
        &self.inner.header_name
    }
}

/// Axum middleware. Mount it outside the application middleware so it can
/// short-circuit login, logout, and challenge requests before the app sees
/// them.
pub async fn middleware(
    State(state): State<AuthState>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    let method = request.method().clone();
    let client = client_info(&state, &request);
    let scheme = effective_scheme(&state, &request);
    let public_over_http = state.inner.config.proxy.is_public(&path)
        && path != state.inner.config.proxy.login_path
        && path != state.inner.config.proxy.logout_path;
    let requires_https =
        state.inner.config.proxy.secure_cookies && scheme != "https" && !public_over_http;
    let mut response = if requires_https {
        https_required()
    } else {
        strip_forwarded_headers(&mut request);
        strip_user_header(&mut request, &state.inner.header_name);
        if path == state.inner.config.proxy.login_path {
            strip_authorization(&mut request);
            login_route(&state, request, &client).await
        } else if path == state.inner.config.proxy.logout_path {
            strip_authorization(&mut request);
            logout_route(&state, request).await
        } else if state.inner.config.proxy.is_public(&path) {
            strip_authorization(&mut request);
            inject_forwarded_headers(&state, &mut request, &client, &scheme);
            next.run(request).await
        } else {
            authenticated_request(&state, request, next, &client, &scheme).await
        }
    };
    apply_security_headers(&state, &mut response, &path, &scheme);
    if method == Method::HEAD {
        // Axum handles HEAD body removal, but keep the header policy explicit
        // for short-circuited responses.
        response.headers_mut().remove(header::TRANSFER_ENCODING);
    }
    response
}

async fn authenticated_request(
    state: &AuthState,
    mut request: Request,
    next: Next,
    client: &ClientInfo,
    scheme: &str,
) -> Response {
    let binding = client_binding(&client.ip, &client.user_agent);
    let mut refresh: Option<(String, Claims)> = None;
    let mut clear_session = false;
    let mut authenticated: Option<AuthUser> = None;

    if let Some(header) = request.headers().get(header::AUTHORIZATION)
        && let Ok(value) = header.to_str()
        && let Some(credentials) = basic_credentials(value)
    {
        match basic_auth(state, client, credentials).await {
            Ok(user) => authenticated = Some(user),
            Err(error) => {
                warn!(error = %error, "basic authentication failed");
                return match error {
                    DirectoryError::Unavailable(_) => {
                        StatusCode::SERVICE_UNAVAILABLE.into_response()
                    }
                    DirectoryError::Configuration(_) => {
                        StatusCode::INTERNAL_SERVER_ERROR.into_response()
                    }
                    DirectoryError::InvalidCredentials => unauthorized(state),
                };
            }
        }
    }

    if authenticated.is_none()
        && let Some(token) = parse_cookie(request.headers(), state.inner.sessions.cookie_name())
    {
        match state.inner.sessions.verify(token, &binding) {
            Ok(claims) => {
                if state.inner.sessions.needs_refresh(&claims) {
                    let grant = state.inner.sessions.refresh(&claims);
                    refresh = Some((grant.token, grant.claims));
                }
                authenticated = Some(AuthUser {
                    username: claims.sub.clone(),
                    display_name: None,
                    groups: Vec::new(),
                    method: AuthMethod::Session,
                });
            }
            Err(error) => {
                debug!(error = %error, "session rejected");
                if !matches!(error, SessionError::WrongClient) {
                    clear_session = true;
                }
            }
        }
    }

    let Some(user) = authenticated else {
        let mut response = if wants_html(request.headers())
            && (request.method() == Method::GET || request.method() == Method::HEAD)
        {
            login_redirect(state, request.uri().path(), request.uri().query())
        } else {
            unauthorized(state)
        };
        if clear_session
            && let Ok(value) = HeaderValue::from_str(&state.inner.sessions.clear_cookie())
        {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
        return response;
    };

    strip_authorization(&mut request);
    let safe_username = user.username.replace(['\r', '\n'], "");
    if let Ok(value) = HeaderValue::from_str(&safe_username) {
        request
            .headers_mut()
            .insert(state.inner.header_name.clone(), value);
    }
    request.extensions_mut().insert(user);
    inject_forwarded_headers(state, &mut request, client, scheme);

    let mut response = next.run(request).await;
    if let Some((token, claims)) = refresh {
        if let Ok(value) =
            HeaderValue::from_str(&state.inner.sessions.cookie_header(&token, &claims))
        {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    } else if clear_session
        && let Ok(value) = HeaderValue::from_str(&state.inner.sessions.clear_cookie())
    {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

async fn login_route(state: &AuthState, request: Request, client: &ClientInfo) -> Response {
    let binding = client_binding(&client.ip, &client.user_agent);
    match *request.method() {
        Method::GET | Method::HEAD => {
            if let Some(token) = parse_cookie(request.headers(), state.inner.sessions.cookie_name())
                && state.inner.sessions.verify(token, &binding).is_ok()
            {
                let target = redirect_target(request.uri().query(), "/");
                return redirect(&target);
            }
            let target = redirect_target(request.uri().query(), "/");
            login_response(state, StatusCode::OK, &target, None, &binding)
        }
        Method::POST => {
            if !same_origin(&state.inner.config.proxy, request.headers()) {
                return StatusCode::FORBIDDEN.into_response();
            }
            let content_type = request
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            if !content_type.starts_with("application/x-www-form-urlencoded") {
                return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
            }
            let old_session = parse_cookie(request.headers(), state.inner.sessions.cookie_name())
                .map(str::to_string);
            if request
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<usize>().ok())
                .is_some_and(|length| length > LOGIN_BODY_LIMIT)
            {
                return StatusCode::PAYLOAD_TOO_LARGE.into_response();
            }
            let body = match axum::body::to_bytes(request.into_body(), LOGIN_BODY_LIMIT).await {
                Ok(body) => body,
                Err(_) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            };
            let form = url::form_urlencoded::parse(&body)
                .into_owned()
                .collect::<HashMap<_, _>>();
            let username = form
                .get("username")
                .map(String::as_str)
                .unwrap_or("")
                .trim();
            let password = form.get("password").map(String::as_str).unwrap_or("");
            let csrf = form
                .get("csrf_token")
                .or_else(|| form.get("csrf"))
                .map(String::as_str)
                .unwrap_or("");
            let redirect_to =
                safe_redirect(form.get("redirect").map(String::as_str).unwrap_or("/"));
            if state.inner.sessions.consume_csrf(csrf, &binding).is_err() {
                return login_response(
                    state,
                    StatusCode::OK,
                    &redirect_to,
                    Some("Invalid form submission"),
                    &binding,
                );
            }
            if rate_locked(&state.inner.rate, &client.ip, username).is_err() {
                warn!(ip = %client.ip, "login locked out");
                return login_response(
                    state,
                    StatusCode::OK,
                    &redirect_to,
                    Some("Too many attempts. Try again later."),
                    &binding,
                );
            }
            if username.is_empty()
                || password.is_empty()
                || username.len() > 256
                || password.len() > 1024
            {
                record_failure(
                    &state.inner.rate,
                    &state.inner.config.proxy,
                    &client.ip,
                    username,
                );
                return login_response(
                    state,
                    StatusCode::OK,
                    &redirect_to,
                    Some("Enter a username and password."),
                    &binding,
                );
            }
            match state.inner.directory.authenticate(username, password).await {
                Ok(user) => {
                    record_success(&state.inner.rate, &client.ip, username);
                    if let Some(old) = old_session.as_deref() {
                        state.inner.sessions.revoke_token(old);
                    }
                    let grant = match state.inner.sessions.issue(&user.username, &binding) {
                        Ok(grant) => grant,
                        Err(error) => {
                            warn!(error = %error, "could not issue a session");
                            return login_response(
                                state,
                                StatusCode::INTERNAL_SERVER_ERROR,
                                &redirect_to,
                                Some("Authentication service is misconfigured."),
                                &binding,
                            );
                        }
                    };
                    let cookie = state
                        .inner
                        .sessions
                        .cookie_header(&grant.token, &grant.claims);
                    let mut response = redirect(&redirect_to);
                    if let Ok(value) = HeaderValue::from_str(&cookie) {
                        response.headers_mut().append(header::SET_COOKIE, value);
                    }
                    info!(
                        user = %username_log(&state.inner.config.proxy, &user.username),
                        ip = %client.ip,
                        "login succeeded"
                    );
                    response
                }
                Err(DirectoryError::InvalidCredentials) => {
                    debug!(
                        user = %username_log(&state.inner.config.proxy, username),
                        ip = %client.ip,
                        "login failed"
                    );
                    record_failure(
                        &state.inner.rate,
                        &state.inner.config.proxy,
                        &client.ip,
                        username,
                    );
                    login_response(
                        state,
                        StatusCode::OK,
                        &redirect_to,
                        Some("Invalid username or password."),
                        &binding,
                    )
                }
                Err(DirectoryError::Unavailable(message)) => {
                    warn!(error = %message, "directory unavailable during login");
                    login_response(
                        state,
                        StatusCode::SERVICE_UNAVAILABLE,
                        &redirect_to,
                        Some("Authentication service is unavailable."),
                        &binding,
                    )
                }
                Err(error) => {
                    warn!(error = %error, "directory configuration error");
                    login_response(
                        state,
                        StatusCode::INTERNAL_SERVER_ERROR,
                        &redirect_to,
                        Some("Authentication service is misconfigured."),
                        &binding,
                    )
                }
            }
        }
        _ => StatusCode::METHOD_NOT_ALLOWED.into_response(),
    }
}

async fn logout_route(state: &AuthState, request: Request) -> Response {
    if !matches!(*request.method(), Method::POST) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    if !same_origin(&state.inner.config.proxy, request.headers()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(token) = parse_cookie(request.headers(), state.inner.sessions.cookie_name()) {
        state.inner.sessions.revoke_token(token);
    }
    let mut response = redirect(&state.inner.config.proxy.login_path);
    if let Ok(value) = HeaderValue::from_str(&state.inner.sessions.clear_cookie()) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

async fn basic_auth(
    state: &AuthState,
    client: &ClientInfo,
    credentials: &str,
) -> Result<AuthUser, DirectoryError> {
    let key = hash_header(credentials);
    if let Some(cached) = state.inner.basic_cache.get(&key)
        && cached.expires > Instant::now()
    {
        return Ok(cached.user.clone());
    }
    let decoded = STANDARD
        .decode(credentials)
        .map_err(|_| DirectoryError::InvalidCredentials)?;
    let decoded = String::from_utf8(decoded).map_err(|_| DirectoryError::InvalidCredentials)?;
    let (username, password) = decoded
        .split_once(':')
        .ok_or(DirectoryError::InvalidCredentials)?;
    let username = username.trim();
    if username.is_empty() || password.is_empty() || username.len() > 256 || password.len() > 1024 {
        return Err(DirectoryError::InvalidCredentials);
    }
    if rate_locked(&state.inner.rate, &client.ip, username).is_err() {
        return Err(DirectoryError::InvalidCredentials);
    }
    let user = match state.inner.directory.authenticate(username, password).await {
        Ok(user) => user,
        Err(error) => {
            if matches!(error, DirectoryError::InvalidCredentials) {
                record_failure(
                    &state.inner.rate,
                    &state.inner.config.proxy,
                    &client.ip,
                    username,
                );
            }
            return Err(error);
        }
    };
    record_success(&state.inner.rate, &client.ip, username);
    let auth_user = AuthUser {
        username: user.username,
        display_name: user.display_name,
        groups: user.groups,
        method: AuthMethod::Basic,
    };
    if state.inner.config.proxy.basic_auth_cache_ttl > 0 {
        cap_basic_cache(&state.inner.basic_cache);
        state.inner.basic_cache.insert(
            key,
            BasicCacheEntry {
                user: auth_user.clone(),
                expires: Instant::now()
                    + Duration::from_secs(state.inner.config.proxy.basic_auth_cache_ttl),
            },
        );
    }
    Ok(auth_user)
}

fn login_response(
    state: &AuthState,
    status: StatusCode,
    redirect_to: &str,
    error: Option<&str>,
    binding: &str,
) -> Response {
    let csrf = state.inner.sessions.csrf_token(
        Duration::from_secs(state.inner.config.proxy.csrf_ttl.max(30)),
        binding,
    );
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let page = login_page(
        &state.inner.config.proxy.app_name,
        &state.inner.config.proxy.login_path,
        &csrf,
        redirect_to,
        error,
        &nonce,
    );
    let csp = format!(
        "default-src 'self'; form-action 'self'; script-src 'self'; style-src 'self' 'nonce-{nonce}'; img-src 'self' data:; font-src 'self' data:"
    );
    let mut response = (status, Html(page)).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&csp).expect("ascii CSP"),
    );
    response
}

fn login_redirect(state: &AuthState, path: &str, query: Option<&str>) -> Response {
    let target = match query {
        Some(query) if !query.is_empty() => format!("{path}?{query}"),
        _ => path.to_string(),
    };
    let encoded =
        percent_encoding::utf8_percent_encode(&target, percent_encoding::NON_ALPHANUMERIC);
    redirect(&format!(
        "{}?redirect={encoded}",
        state.inner.config.proxy.login_path
    ))
}

fn redirect(location: &str) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    if let Ok(value) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn unauthorized(state: &AuthState) -> Response {
    let realm = state.inner.config.proxy.app_name.replace(['"', '\\'], "");
    let mut response = StatusCode::UNAUTHORIZED.into_response();
    if let Ok(value) = HeaderValue::from_str(&format!("Basic realm=\"{realm}\"")) {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}

fn https_required() -> Response {
    let mut response = (StatusCode::MISDIRECTED_REQUEST, "HTTPS required").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    response
}

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_ascii_lowercase().contains("text/html"))
        .unwrap_or(false)
}

fn redirect_target(query: Option<&str>, fallback: &str) -> String {
    let Some(query) = query else {
        return fallback.to_string();
    };
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == "redirect" {
            return safe_redirect(&value);
        }
    }
    fallback.to_string()
}

fn basic_credentials(value: &str) -> Option<&str> {
    let (scheme, credentials) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("basic")
        .then_some(credentials.trim())
}

fn strip_user_header(request: &mut Request, header_name: &HeaderName) {
    request.headers_mut().remove(header_name);
}

fn strip_authorization(request: &mut Request) {
    request.headers_mut().remove(header::AUTHORIZATION);
}

fn strip_forwarded_headers(request: &mut Request) {
    let names = request
        .headers()
        .keys()
        .filter(|name| name.as_str().starts_with("x-forwarded-"))
        .cloned()
        .collect::<Vec<_>>();
    for name in names {
        request.headers_mut().remove(name);
    }
}

fn inject_forwarded_headers(
    state: &AuthState,
    request: &mut Request,
    client: &ClientInfo,
    scheme: &str,
) {
    if !client.direct_ip.is_empty()
        && let Ok(value) = HeaderValue::from_str(&client.direct_ip)
    {
        request.headers_mut().insert("x-forwarded-for", value);
    }
    if let Ok(value) = HeaderValue::from_str(scheme) {
        request.headers_mut().insert("x-forwarded-proto", value);
    }
    if let Some(host) = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .filter(|value| is_safe_host(value))
        .filter(|value| {
            state.inner.config.proxy.trusted_hosts.is_empty()
                || state
                    .inner
                    .config
                    .proxy
                    .trusted_hosts
                    .iter()
                    .any(|trusted| trusted.eq_ignore_ascii_case(value))
        })
        && let Ok(value) = HeaderValue::from_str(host)
    {
        request.headers_mut().insert("x-forwarded-host", value);
    }
}

#[derive(Debug)]
struct ClientInfo {
    ip: String,
    direct_ip: String,
    user_agent: String,
}

fn client_info(state: &AuthState, request: &Request) -> ClientInfo {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let direct_ip = peer
        .map(|address| address.ip().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let mut ip = direct_ip.clone();
    if let Some(peer) = peer
        && state
            .inner
            .trusted_proxies
            .iter()
            .any(|network| network.contains(&peer.ip()))
        && let Some(forwarded) = request
            .headers()
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
    {
        let entries = forwarded
            .split(',')
            .filter_map(|entry| entry.trim().parse::<IpAddr>().ok())
            .collect::<Vec<_>>();
        for entry in entries.into_iter().rev() {
            if !state
                .inner
                .trusted_proxies
                .iter()
                .any(|network| network.contains(&entry))
            {
                ip = entry.to_string();
                break;
            }
        }
    }
    let user_agent = request
        .headers()
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(256)
        .collect();
    ClientInfo {
        ip,
        direct_ip,
        user_agent,
    }
}

fn effective_scheme(state: &AuthState, request: &Request) -> String {
    let Some(peer) = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0)
    else {
        return "http".to_string();
    };
    if state
        .inner
        .trusted_proxies
        .iter()
        .any(|network| network.contains(&peer.ip()))
        && let Some(value) = request
            .headers()
            .get("x-forwarded-proto")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(',').next())
            .map(str::trim)
            .filter(|value| {
                value.eq_ignore_ascii_case("http") || value.eq_ignore_ascii_case("https")
            })
    {
        return value.to_ascii_lowercase();
    }
    "http".to_string()
}

fn same_origin(config: &ProxyConfig, headers: &HeaderMap) -> bool {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    if !is_safe_host(host) {
        return false;
    }
    if !config.trusted_hosts.is_empty()
        && !config
            .trusted_hosts
            .iter()
            .any(|trusted| trusted.eq_ignore_ascii_case(host))
    {
        return false;
    }
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let referer = headers
        .get(header::REFERER)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if origin.is_empty() || referer.is_empty() {
        return false;
    }
    url_matches_host(origin, host) && url_matches_host(referer, host)
}

fn url_matches_host(value: &str, host: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let Some(url_host) = url.host_str() else {
        return false;
    };
    let Some((host_name, host_port)) = host_parts(host) else {
        return false;
    };
    if !url_host.eq_ignore_ascii_case(&host_name) {
        return false;
    }
    let url_port = url.port().or_else(|| match url.scheme() {
        "https" => Some(443),
        "http" => Some(80),
        _ => None,
    });
    match (host_port, url_port) {
        (Some(host_port), Some(url_port)) => host_port == url_port,
        (Some(host_port), None) => host_port == 80 || host_port == 443,
        (None, Some(url_port)) => url_port == 80 || url_port == 443,
        (None, None) => true,
    }
}

fn host_parts(host: &str) -> Option<(String, Option<u16>)> {
    let url = url::Url::parse(&format!("http://{host}")).ok()?;
    Some((url.host_str()?.to_string(), url.port()))
}

fn rate_key(prefix: &str, value: &str) -> String {
    format!("{prefix}:{}", value.to_ascii_lowercase())
}

fn rate_locked(rate: &DashMap<String, Attempts>, ip: &str, username: &str) -> Result<(), u64> {
    let now = Instant::now();
    for key in [rate_key("ip", ip), rate_key("user", username)] {
        if let Some(entry) = rate.get(&key)
            && let Some(locked) = entry.locked_until
            && locked > now
        {
            return Err(locked.duration_since(now).as_secs().max(1));
        }
    }
    Ok(())
}

fn record_failure(
    rate: &DashMap<String, Attempts>,
    config: &ProxyConfig,
    ip: &str,
    username: &str,
) {
    let now = Instant::now();
    cap_rate_map(rate, now);
    let keys = if username.trim().is_empty() {
        vec![rate_key("ip", ip)]
    } else {
        vec![rate_key("ip", ip), rate_key("user", username)]
    };
    for key in keys {
        let mut entry = rate.entry(key).or_insert_with(|| Attempts {
            failures: VecDeque::new(),
            locked_until: None,
        });
        while entry.failures.front().is_some_and(|first| {
            now.duration_since(*first).as_secs() >= config.rate_limit_window_seconds
        }) {
            entry.failures.pop_front();
        }
        entry.failures.push_back(now);
        if entry.failures.len() >= config.rate_limit_max_failures.max(1) as usize {
            entry.locked_until =
                Some(now + Duration::from_secs(config.rate_limit_lockout_seconds.max(1)));
            entry.failures.clear();
        }
    }
}

fn cap_rate_map(rate: &DashMap<String, Attempts>, now: Instant) {
    if rate.len() <= MAX_RATE_ENTRIES {
        return;
    }
    let mut entries = rate
        .iter()
        .map(|entry| {
            let last = entry
                .value()
                .failures
                .back()
                .copied()
                .or(entry.value().locked_until)
                .unwrap_or(now);
            (entry.key().clone(), last)
        })
        .collect::<Vec<_>>();
    entries.sort_by_key(|(_, last)| *last);
    let remove = rate.len() - MAX_RATE_ENTRIES / 2;
    for (key, _) in entries.into_iter().take(remove) {
        rate.remove(&key);
    }
}

fn cap_basic_cache(cache: &DashMap<String, BasicCacheEntry>) {
    if cache.len() <= MAX_BASIC_CACHE_ENTRIES {
        return;
    }
    let now = Instant::now();
    cache.retain(|_, entry| entry.expires > now);
    if cache.len() <= MAX_BASIC_CACHE_ENTRIES {
        return;
    }
    let mut entries = cache
        .iter()
        .map(|entry| (entry.key().clone(), entry.value().expires))
        .collect::<Vec<_>>();
    entries.sort_by_key(|(_, expires)| *expires);
    let remove = cache.len() - MAX_BASIC_CACHE_ENTRIES / 2;
    for (key, _) in entries.into_iter().take(remove) {
        cache.remove(&key);
    }
}

fn record_success(rate: &DashMap<String, Attempts>, ip: &str, username: &str) {
    rate.remove(&rate_key("ip", ip));
    if !username.trim().is_empty() {
        rate.remove(&rate_key("user", username));
    }
}

fn username_log(config: &ProxyConfig, username: &str) -> String {
    if !config.mask_usernames_in_logs {
        return username.replace(['\r', '\n'], "");
    }
    let digest = Sha256::digest(username.as_bytes());
    let first = username.chars().next().unwrap_or('?');
    format!("{first}***{}", hex::encode(&digest[..4]))
}

fn hash_header(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    hex::encode(hasher.finalize())
}

fn apply_security_headers(state: &AuthState, response: &mut Response, path: &str, scheme: &str) {
    let status = response.status();
    let headers = response.headers_mut();
    for (name, value) in [
        ("x-frame-options", "DENY"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "strict-origin-when-cross-origin"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=(), interest-cohort=()",
        ),
        ("pragma", "no-cache"),
    ] {
        headers
            .entry(HeaderName::from_static(name))
            .or_insert(HeaderValue::from_static(value));
    }
    if !path.starts_with("/_auth/") {
        headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(
            HeaderValue::from_static(
                "default-src 'self'; form-action 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self' data:",
            ),
        );
    }
    if scheme == "https" {
        headers
            .entry("cross-origin-opener-policy")
            .or_insert(HeaderValue::from_static("same-origin"));
        if state.inner.config.proxy.secure_cookies
            && state.inner.config.proxy.hsts_max_age > 0
            && let Ok(value) = HeaderValue::from_str(&format!(
                "max-age={}; includeSubDomains",
                state.inner.config.proxy.hsts_max_age
            ))
        {
            headers
                .entry(header::STRICT_TRANSPORT_SECURITY)
                .or_insert(value);
        }
    }
    if path.starts_with("/_auth/") || (status.is_client_error() || status.is_server_error()) {
        headers
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static("no-store"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_target_accepts_one_level_of_encoding_and_rejects_offsite() {
        assert_eq!(
            redirect_target(Some("redirect=%2Ffiles%2Fx"), "/"),
            "/files/x"
        );
        assert_eq!(
            redirect_target(Some("redirect=https%3A%2F%2Fevil"), "/"),
            "/"
        );
        assert_eq!(redirect_target(None, "/"), "/");
    }

    #[test]
    fn html_detection_is_explicit() {
        assert!(wants_html(&HeaderMap::from_iter([(
            header::ACCEPT,
            HeaderValue::from_static("text/html,application/xhtml+xml")
        )])));
        assert!(!wants_html(&HeaderMap::new()));
    }

    #[test]
    fn basic_scheme_is_case_insensitive() {
        assert_eq!(basic_credentials("Basic abc"), Some("abc"));
        assert_eq!(basic_credentials("basic abc"), Some("abc"));
        assert_eq!(basic_credentials("Bearer abc"), None);
    }

    #[test]
    fn same_origin_requires_origin_and_referer() {
        let config: ProxyConfig = serde_yaml::from_str(
            "secret_key: p8Kq2vN7xR4mT9wY6cJ3hF5sD1aL0zB8\nsecure_cookies: false\n",
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("files.example:8443"));
        assert!(!same_origin(&config, &headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://files.example:8443"),
        );
        headers.insert(
            header::REFERER,
            HeaderValue::from_static("https://files.example:8443/login"),
        );
        assert!(same_origin(&config, &headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example:8443"),
        );
        assert!(!same_origin(&config, &headers));
    }

    #[test]
    fn login_is_revoked_after_a_token_is_used() {
        let manager = SessionManager::new(
            &serde_yaml::from_str(
                "secret_key: p8Kq2vN7xR4mT9wY6cJ3hF5sD1aL0zB8\nsecure_cookies: false\n",
            )
            .unwrap(),
        )
        .unwrap();
        let grant = manager.issue("alice", "").unwrap();
        manager.revoke_token(&grant.token);
        assert!(manager.verify(&grant.token, "").is_err());
    }
}
