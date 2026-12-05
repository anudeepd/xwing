//! Signed, stateless sessions, revocation, and one-time CSRF tokens.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use dashmap::DashMap;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::config::ProxyConfig;

type HmacSha256 = Hmac<Sha256>;

const MAX_USERNAME_CHARS: usize = 128;
const MAX_TRACKED_CSRF: usize = 10_000;
const MAX_TRACKED_SESSION_USERS: usize = 10_000;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("session token is malformed")]
    Malformed,
    #[error("session signature is invalid")]
    BadSignature,
    #[error("session is expired")]
    Expired,
    #[error("session is idle")]
    Idle,
    #[error("session is revoked")]
    Revoked,
    #[error("session client binding does not match")]
    WrongClient,
    #[error("session username is invalid")]
    Username,
    #[error("csrf token is invalid")]
    BadCsrf,
    #[error("session secret is invalid")]
    Secret,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claims {
    pub v: u8,
    pub sub: String,
    pub sid: String,
    pub iat: u64,
    pub exp: u64,
    pub seen: u64,
    pub bind: String,
}

#[derive(Clone, Debug)]
pub struct SessionGrant {
    pub token: String,
    pub claims: Claims,
}

#[derive(Clone, Debug)]
pub struct CsrfClaims {
    pub exp: u64,
    pub nonce: String,
}

#[derive(Clone, Copy, Debug)]
enum SameSite {
    Lax,
    Strict,
}

#[derive(Clone)]
pub struct SessionManager {
    key: Arc<[u8]>,
    pub ttl: u64,
    pub idle: u64,
    pub bind_client: bool,
    cookie_name: String,
    secure_cookies: bool,
    same_site: SameSite,
    max_sessions_per_user: usize,
    revoked: Arc<DashMap<String, u64>>,
    revoked_users: Arc<DashMap<String, u64>>,
    user_sessions: Arc<DashMap<String, VecDeque<SessionRef>>>,
    csrf_used: Arc<DashMap<String, u64>>,
    refresh_after: u64,
}

#[derive(Clone, Debug)]
struct SessionRef {
    sid: String,
    exp: u64,
}

impl SessionManager {
    pub fn new(proxy: &ProxyConfig) -> Result<Self, SessionError> {
        if proxy.secret_key.chars().count() < 32 {
            return Err(SessionError::Secret);
        }
        let same_site = if proxy.cookie_samesite.eq_ignore_ascii_case("strict") {
            SameSite::Strict
        } else {
            SameSite::Lax
        };
        Ok(Self {
            key: Arc::from(proxy.secret_key.as_bytes()),
            ttl: proxy.session_ttl,
            idle: proxy.idle_timeout,
            bind_client: proxy.bind_client,
            cookie_name: proxy.secure_cookie_name(),
            secure_cookies: proxy.secure_cookies,
            same_site,
            max_sessions_per_user: proxy.max_sessions_per_user,
            revoked: Arc::new(DashMap::new()),
            revoked_users: Arc::new(DashMap::new()),
            user_sessions: Arc::new(DashMap::new()),
            csrf_used: Arc::new(DashMap::new()),
            refresh_after: 30_u64.min(proxy.session_ttl / 2).max(1),
        })
    }

    pub fn issue(
        &self,
        username: &str,
        client_binding: &str,
    ) -> Result<SessionGrant, SessionError> {
        if username.is_empty() || username.chars().count() > MAX_USERNAME_CHARS {
            return Err(SessionError::Username);
        }
        let now = now();
        let claims = Claims {
            v: 1,
            sub: username.to_string(),
            sid: uuid::Uuid::new_v4().simple().to_string(),
            iat: now,
            exp: now.saturating_add(self.ttl),
            seen: now,
            bind: self.binding(client_binding),
        };
        let token = self.sign(&claims);
        self.track_user_session(&claims, now);
        Ok(SessionGrant { token, claims })
    }

    pub fn verify(&self, token: &str, client_binding: &str) -> Result<Claims, SessionError> {
        let claims = self.open(token)?;
        let now = now();
        if now >= claims.exp {
            return Err(SessionError::Expired);
        }
        if self.user_is_revoked(&claims.sub, now) {
            return Err(SessionError::Revoked);
        }
        if self.idle > 0 && now.saturating_sub(claims.seen) >= self.idle {
            return Err(SessionError::Idle);
        }
        if claims.bind != self.binding(client_binding) {
            return Err(SessionError::WrongClient);
        }
        if self
            .revoked
            .get(&claims.sid)
            .is_some_and(|expiry| *expiry > now)
        {
            return Err(SessionError::Revoked);
        }
        Ok(claims)
    }

    pub fn refresh(&self, claims: &Claims) -> SessionGrant {
        let mut next = claims.clone();
        next.seen = now();
        SessionGrant {
            token: self.sign(&next),
            claims: next,
        }
    }

    pub fn needs_refresh(&self, claims: &Claims) -> bool {
        now().saturating_sub(claims.seen) >= self.refresh_after
    }

    pub fn revoke(&self, session_id: &str) {
        let now = now();
        if self.revoked.len() > 10_000 {
            self.revoked.retain(|_, expiry| *expiry > now);
        }
        self.revoked
            .insert(session_id.to_string(), now.saturating_add(self.ttl));
    }

    /// Revoke the session in a cookie without requiring a valid client binding.
    /// Used on logout and before issuing a replacement cookie at login.
    pub fn revoke_token(&self, token: &str) {
        if let Ok(claims) = self.open(token) {
            let now = now();
            if self.revoked.len() > 10_000 {
                self.revoked.retain(|_, expiry| *expiry > now);
            }
            self.revoked
                .insert(claims.sid, now.saturating_add(self.ttl));
        }
    }

    /// Revoke every tracked session for a user and reject new cookies for that
    /// user until the session TTL passes. Returns the number of tracked
    /// sessions that were revoked.
    pub fn revoke_user(&self, username: &str) -> usize {
        let now = now();
        let username = username.to_ascii_lowercase();
        if self.revoked_users.len() > 10_000 {
            self.revoked_users.retain(|_, expiry| *expiry > now);
        }
        self.revoked_users
            .insert(username.clone(), now.saturating_add(self.ttl));
        let Some((_, sessions)) = self.user_sessions.remove(&username) else {
            return 0;
        };
        let mut revoked = 0;
        for session in sessions {
            if session.exp > now && !self.revoked.contains_key(&session.sid) {
                self.revoked.insert(session.sid, session.exp);
                revoked += 1;
            }
        }
        revoked
    }

    pub fn clear_user_revocation(&self, username: &str) {
        self.revoked_users.remove(&username.to_ascii_lowercase());
    }

    pub fn cookie_header(&self, token: &str, claims: &Claims) -> String {
        let max_age = claims.exp.saturating_sub(now());
        let secure = if self.secure_cookies { "; Secure" } else { "" };
        format!(
            "{}={token}; Path=/; HttpOnly; SameSite={}; Max-Age={max_age}{secure}",
            self.cookie_name,
            self.same_site.as_str()
        )
    }

    pub fn clear_cookie(&self) -> String {
        let secure = if self.secure_cookies { "; Secure" } else { "" };
        format!(
            "{}=; Path=/; HttpOnly; SameSite={}; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT{secure}",
            self.cookie_name,
            self.same_site.as_str()
        )
    }

    pub fn cookie_name(&self) -> &str {
        &self.cookie_name
    }

    pub fn csrf_token(&self, ttl: Duration, client_binding: &str) -> String {
        let payload = serde_json::json!({
            "p": "csrf",
            "exp": now().saturating_add(ttl.as_secs()),
            "nonce": uuid::Uuid::new_v4().simple().to_string(),
            "bind": self.binding(client_binding),
        });
        let bytes = serde_json::to_vec(&payload).expect("csrf json");
        let encoded = URL_SAFE_NO_PAD.encode(bytes);
        let signature = self.sign_bytes(encoded.as_bytes());
        format!("{encoded}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    pub fn verify_csrf(
        &self,
        token: &str,
        client_binding: &str,
    ) -> Result<CsrfClaims, SessionError> {
        let (payload, signature) = token.rsplit_once('.').ok_or(SessionError::BadCsrf)?;
        let signature = URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| SessionError::BadCsrf)?;
        self.verify_signature(payload, &signature)
            .map_err(|_| SessionError::BadCsrf)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| SessionError::BadCsrf)?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| SessionError::BadCsrf)?;
        if value["p"] != "csrf" {
            return Err(SessionError::BadCsrf);
        }
        let exp = value["exp"].as_u64().ok_or(SessionError::BadCsrf)?;
        if now() >= exp {
            return Err(SessionError::BadCsrf);
        }
        if value["bind"].as_str().unwrap_or("") != self.binding(client_binding) {
            return Err(SessionError::BadCsrf);
        }
        let nonce = value["nonce"]
            .as_str()
            .ok_or(SessionError::BadCsrf)?
            .to_string();
        Ok(CsrfClaims { exp, nonce })
    }

    /// Validate and consume a CSRF token. A token cannot be used twice.
    pub fn consume_csrf(
        &self,
        token: &str,
        client_binding: &str,
    ) -> Result<CsrfClaims, SessionError> {
        let claims = self.verify_csrf(token, client_binding)?;
        let now = now();
        if self
            .csrf_used
            .get(&claims.nonce)
            .is_some_and(|expiry| *expiry > now)
        {
            return Err(SessionError::BadCsrf);
        }
        self.cap_csrf_tracking(now);
        self.csrf_used.insert(claims.nonce.clone(), claims.exp);
        Ok(claims)
    }

    fn open(&self, token: &str) -> Result<Claims, SessionError> {
        let (payload, signature) = token.rsplit_once('.').ok_or(SessionError::Malformed)?;
        let payload_bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| SessionError::Malformed)?;
        let signature = URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| SessionError::Malformed)?;
        self.verify_signature(payload, &signature)?;
        let claims: Claims =
            serde_json::from_slice(&payload_bytes).map_err(|_| SessionError::Malformed)?;
        if claims.v != 1
            || claims.sub.is_empty()
            || claims.sub.chars().count() > MAX_USERNAME_CHARS
            || claims.sid.is_empty()
            || claims.iat > claims.exp
            || claims.seen > now().saturating_add(300)
        {
            return Err(SessionError::Malformed);
        }
        Ok(claims)
    }

    fn sign(&self, claims: &Claims) -> String {
        let payload = serde_json::to_vec(claims).expect("claims json");
        let encoded = URL_SAFE_NO_PAD.encode(payload);
        let signature = self.sign_bytes(encoded.as_bytes());
        format!("{encoded}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    fn sign_bytes(&self, data: &[u8]) -> Vec<u8> {
        let mut mac = HmacSha256::new_from_slice(&self.key).expect("hmac key");
        mac.update(data);
        mac.finalize().into_bytes().to_vec()
    }

    fn verify_signature(&self, payload: &str, signature: &[u8]) -> Result<(), SessionError> {
        let mut mac = HmacSha256::new_from_slice(&self.key).expect("hmac key");
        mac.update(payload.as_bytes());
        mac.verify_slice(signature)
            .map_err(|_| SessionError::BadSignature)
    }

    fn binding(&self, client_binding: &str) -> String {
        if !self.bind_client {
            return String::new();
        }
        let mut hasher = Sha256::new();
        hasher.update(client_binding.as_bytes());
        hex::encode(&hasher.finalize()[..16])
    }

    fn track_user_session(&self, claims: &Claims, now: u64) {
        self.cap_user_sessions(now);
        let mut sessions = self
            .user_sessions
            .entry(claims.sub.to_ascii_lowercase())
            .or_default();
        sessions.retain(|session| session.exp > now);
        sessions.push_back(SessionRef {
            sid: claims.sid.clone(),
            exp: claims.exp,
        });
        group_sessions_capped(
            Some(&self.revoked),
            &mut sessions,
            self.max_sessions_per_user,
        );
    }

    fn cap_csrf_tracking(&self, now: u64) {
        if self.csrf_used.len() <= MAX_TRACKED_CSRF {
            return;
        }
        self.csrf_used.retain(|_, expiry| *expiry > now);
        if self.csrf_used.len() <= MAX_TRACKED_CSRF {
            return;
        }
        let mut entries = self
            .csrf_used
            .iter()
            .map(|entry| (entry.key().clone(), *entry.value()))
            .collect::<Vec<_>>();
        entries.sort_by_key(|(_, expiry)| *expiry);
        let remove = self.csrf_used.len() - MAX_TRACKED_CSRF / 2;
        for (nonce, _) in entries.into_iter().take(remove) {
            self.csrf_used.remove(&nonce);
        }
    }

    fn cap_user_sessions(&self, now: u64) {
        if self.user_sessions.len() <= MAX_TRACKED_SESSION_USERS {
            return;
        }
        self.user_sessions.retain(|_, sessions| {
            sessions.retain(|session| session.exp > now);
            !sessions.is_empty()
        });
        if self.user_sessions.len() <= MAX_TRACKED_SESSION_USERS {
            return;
        }
        let mut entries = self
            .user_sessions
            .iter()
            .map(|entry| {
                let expiry = entry
                    .value()
                    .iter()
                    .map(|session| session.exp)
                    .max()
                    .unwrap_or(0);
                (entry.key().clone(), expiry)
            })
            .collect::<Vec<_>>();
        entries.sort_by_key(|(_, expiry)| *expiry);
        let remove = self.user_sessions.len() - MAX_TRACKED_SESSION_USERS / 2;
        for (username, _) in entries.into_iter().take(remove) {
            self.user_sessions.remove(&username);
        }
    }

    fn user_is_revoked(&self, username: &str, now: u64) -> bool {
        self.revoked_users
            .get(&username.to_ascii_lowercase())
            .is_some_and(|expiry| *expiry > now)
    }
}

fn group_sessions_capped(
    revoked: Option<&DashMap<String, u64>>,
    sessions: &mut VecDeque<SessionRef>,
    max_sessions_per_user: usize,
) {
    if max_sessions_per_user == 0 {
        return;
    }
    while sessions.len() > max_sessions_per_user {
        if let Some(oldest) = sessions.pop_front()
            && let Some(revoked) = revoked
        {
            revoked.insert(oldest.sid, oldest.exp);
        }
    }
}

impl SameSite {
    fn as_str(self) -> &'static str {
        match self {
            Self::Lax => "Lax",
            Self::Strict => "Strict",
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0)
}

pub fn parse_cookie<'a>(headers: &'a http::HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(http::header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| {
            value.split(';').find_map(|part| {
                let (key, value) = part.trim().split_once('=')?;
                (key == name).then_some(value.trim_matches('"'))
            })
        })
}

pub fn client_binding(ip: &str, user_agent: &str) -> String {
    format!("{ip}\n{user_agent}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProxyConfig;

    fn proxy() -> ProxyConfig {
        serde_yaml::from_str(
            r#"
secret_key: p8Kq2vN7xR4mT9wY6cJ3hF5sD1aL0zB8
session_ttl: 3600
idle_timeout: 300
secure_cookies: false
"#,
        )
        .unwrap()
    }

    #[test]
    fn session_round_trip_and_binding() {
        let manager = SessionManager::new(&proxy()).unwrap();
        let grant = manager
            .issue("alice", &client_binding("1.2.3.4", "ua"))
            .unwrap();
        let claims = manager
            .verify(&grant.token, &client_binding("1.2.3.4", "ua"))
            .unwrap();
        assert_eq!(claims.sub, "alice");
        assert!(matches!(
            manager.verify(&grant.token, &client_binding("1.2.3.5", "ua")),
            Err(SessionError::WrongClient)
        ));
    }

    #[test]
    fn tampered_and_expired_sessions_are_rejected() {
        let manager = SessionManager::new(&proxy()).unwrap();
        let grant = manager.issue("alice", "").unwrap();
        let tampered = format!("{}x", grant.token);
        assert!(manager.verify(&tampered, "").is_err());
        let mut claims = grant.claims;
        claims.iat = 1;
        claims.seen = 1;
        claims.exp = 1;
        let expired = manager.sign(&claims);
        assert!(matches!(
            manager.verify(&expired, ""),
            Err(SessionError::Expired)
        ));
    }

    #[test]
    fn idle_sessions_expire() {
        let mut config = proxy();
        config.idle_timeout = 1;
        let manager = SessionManager::new(&config).unwrap();
        let grant = manager.issue("alice", "").unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(matches!(
            manager.verify(&grant.token, ""),
            Err(SessionError::Idle)
        ));
    }

    #[test]
    fn csrf_tokens_are_signed_bound_and_single_use() {
        let manager = SessionManager::new(&proxy()).unwrap();
        let token = manager.csrf_token(Duration::from_secs(60), "client");
        manager.verify_csrf(&token, "client").unwrap();
        assert!(manager.verify_csrf(&token, "other").is_err());
        manager.consume_csrf(&token, "client").unwrap();
        assert!(manager.consume_csrf(&token, "client").is_err());
        assert!(manager.verify_csrf("bad", "client").is_err());
        let expired = manager.csrf_token(Duration::from_secs(0), "client");
        assert!(manager.verify_csrf(&expired, "client").is_err());
    }

    #[test]
    fn cookie_attributes_and_clearing() {
        let mut config = proxy();
        config.secure_cookies = true;
        let manager = SessionManager::new(&config).unwrap();
        let grant = manager.issue("alice", "").unwrap();
        let cookie = manager.cookie_header(&grant.token, &grant.claims);
        assert!(cookie.starts_with("__Host-ldapgate_session="));
        assert!(cookie.contains("HttpOnly"));
        assert!(cookie.contains("Secure"));
        assert!(cookie.contains("SameSite=Lax"));
        assert!(manager.clear_cookie().contains("Max-Age=0"));
    }

    #[test]
    fn revocation_is_checked_by_session_and_user() {
        let manager = SessionManager::new(&proxy()).unwrap();
        let grant = manager.issue("alice", "").unwrap();
        manager.revoke(&grant.claims.sid);
        assert!(matches!(
            manager.verify(&grant.token, ""),
            Err(SessionError::Revoked)
        ));
        let grant = manager.issue("alice", "").unwrap();
        assert_eq!(manager.revoke_user("alice"), 1);
        assert!(matches!(
            manager.verify(&grant.token, ""),
            Err(SessionError::Revoked)
        ));
        let next = manager.issue("alice", "").unwrap();
        assert!(matches!(
            manager.verify(&next.token, ""),
            Err(SessionError::Revoked)
        ));
        manager.clear_user_revocation("alice");
        let next = manager.issue("alice", "").unwrap();
        manager.verify(&next.token, "").unwrap();
    }

    #[test]
    fn oldest_session_is_revoked_at_the_per_user_limit() {
        let mut config = proxy();
        config.max_sessions_per_user = 1;
        let manager = SessionManager::new(&config).unwrap();
        let first = manager.issue("alice", "").unwrap();
        let second = manager.issue("alice", "").unwrap();
        assert!(matches!(
            manager.verify(&first.token, ""),
            Err(SessionError::Revoked)
        ));
        manager.verify(&second.token, "").unwrap();
    }

    #[test]
    fn logout_revokes_a_token_without_client_binding() {
        let manager = SessionManager::new(&proxy()).unwrap();
        let grant = manager
            .issue("alice", &client_binding("1.2.3.4", "ua"))
            .unwrap();
        manager.revoke_token(&grant.token);
        assert!(matches!(
            manager.verify(&grant.token, &client_binding("1.2.3.4", "ua")),
            Err(SessionError::Revoked)
        ));
    }

    #[test]
    fn cookies_parse_case_sensitively_by_name() {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            http::header::COOKIE,
            "a=1; ldapgate_session=\"token\"; b=2".parse().unwrap(),
        );
        assert_eq!(parse_cookie(&headers, "ldapgate_session"), Some("token"));
        assert_eq!(parse_cookie(&headers, "missing"), None);
    }

    #[test]
    fn overlong_usernames_are_rejected() {
        let manager = SessionManager::new(&proxy()).unwrap();
        let username = "a".repeat(129);
        assert!(matches!(
            manager.issue(&username, ""),
            Err(SessionError::Username)
        ));
    }
}
