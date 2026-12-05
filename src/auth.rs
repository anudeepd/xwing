//! Identity from the trusted authentication proxy and permission checks.

use std::net::{IpAddr, SocketAddr};

use axum::http::{HeaderMap, StatusCode};

use crate::config::{Settings, UserPerms};
use crate::error::{AppError, AppResult};

#[derive(Clone, Debug)]
pub struct Identity {
    pub user: String,
    pub authenticated: bool,
    pub trusted_header: bool,
    pub perms: UserPerms,
}

impl Identity {
    pub fn anonymous() -> Self {
        Self {
            user: "anonymous".to_string(),
            authenticated: false,
            trusted_header: false,
            perms: UserPerms::default(),
        }
    }
}

/// Resolve the user exactly like the Python app: a header is honoured only when
/// the direct peer is a configured trusted proxy. An untrusted header is either
/// ignored (optional auth) or rejected (required auth).
pub fn identity(
    headers: &HeaderMap,
    settings: &Settings,
    peer: Option<SocketAddr>,
) -> AppResult<Identity> {
    let header_name = settings.user_header.as_str();
    let Some(value) = headers.get(header_name) else {
        if settings.require_auth {
            return Err(AppError::message(
                StatusCode::FORBIDDEN,
                "Authentication required",
            ));
        }
        return Ok(Identity::anonymous());
    };
    let ip = peer.map(|addr| addr.ip()).or_else(|| {
        headers
            .get("x-xwing-peer-ip")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<IpAddr>().ok())
    });
    if !settings.is_trusted_auth_proxy(ip) {
        if settings.require_auth {
            return Err(AppError::message(
                StatusCode::FORBIDDEN,
                "Untrusted authentication header",
            ));
        }
        return Ok(Identity::anonymous());
    }
    let Ok(raw) = value.to_str() else {
        if settings.require_auth {
            return Err(AppError::message(
                StatusCode::FORBIDDEN,
                "Authentication required",
            ));
        }
        return Ok(Identity::anonymous());
    };
    if raw.is_empty() {
        if settings.require_auth {
            return Err(AppError::message(
                StatusCode::FORBIDDEN,
                "Authentication required",
            ));
        }
        return Ok(Identity::anonymous());
    }
    let user = raw.to_lowercase();
    Ok(Identity {
        user: user.clone(),
        authenticated: user != "anonymous",
        trusted_header: true,
        perms: UserPerms::default(),
    })
}

pub fn require(identity: &Identity, _settings: &Settings, operation: Operation) -> AppResult<()> {
    let allowed = match operation {
        Operation::Read => identity.perms.read,
        Operation::Write => identity.perms.write,
        Operation::Delete => identity.perms.delete,
    };
    if allowed {
        Ok(())
    } else {
        Err(AppError::message(
            StatusCode::FORBIDDEN,
            match operation {
                Operation::Read => "Read permission denied",
                Operation::Write => "Write permission denied",
                Operation::Delete => "Delete permission denied",
            },
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Read,
    Write,
    Delete,
}

pub fn admin_identity(identity: &Identity, settings: &Settings) -> AppResult<()> {
    if settings.ldap_config.is_none() && settings.trusted_auth_proxies.is_empty() {
        return Err(AppError::message(
            StatusCode::FORBIDDEN,
            "The admin console needs an LDAPGate session. Start LDAPGate as a reverse proxy in front of X-wing, or pass --trusted-auth-proxy, then sign in and reload this page.",
        ));
    }
    if !identity.authenticated || identity.user == "anonymous" {
        return Err(AppError::message(
            StatusCode::FORBIDDEN,
            "Admin console requires an authenticated LDAPGate user",
        ));
    }
    if !settings.is_admin_user(&identity.user) {
        return Err(AppError::message(
            StatusCode::FORBIDDEN,
            "Administrator access denied",
        ));
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct RequestMeta {
    pub identity: Identity,
    pub peer: Option<SocketAddr>,
    pub csp_nonce: Option<String>,
    pub started: std::time::Instant,
    pub request_id: String,
    pub audit_details: Option<String>,
}

impl RequestMeta {
    pub fn new(
        identity: Identity,
        peer: Option<SocketAddr>,
        csp_nonce: Option<String>,
        request_id: String,
    ) -> Self {
        Self {
            identity,
            peer,
            csp_nonce,
            started: std::time::Instant::now(),
            request_id,
            audit_details: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, HeaderValue};
    use std::net::SocketAddr;

    fn settings() -> Settings {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::new(dir.path().to_path_buf());
        settings.trusted_auth_proxies = vec!["127.0.0.1/32".parse().unwrap()];
        settings
    }

    fn headers(user: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-user", HeaderValue::from_str(user).unwrap());
        headers
    }

    #[test]
    fn trusted_proxy_header_is_lowercased() {
        let identity = identity(
            &headers("Alice"),
            &settings(),
            Some(SocketAddr::from(([127, 0, 0, 1], 1234))),
        )
        .unwrap();
        assert_eq!(identity.user, "alice");
        assert!(identity.authenticated);
    }

    #[test]
    fn untrusted_proxy_header_is_ignored_when_auth_is_optional() {
        let identity = identity(
            &headers("alice"),
            &settings(),
            Some(SocketAddr::from(([10, 0, 0, 2], 1234))),
        )
        .unwrap();
        assert_eq!(identity.user, "anonymous");
        assert!(!identity.authenticated);
    }

    #[test]
    fn untrusted_proxy_header_is_rejected_when_auth_is_required() {
        let mut settings = settings();
        settings.require_auth = true;
        assert!(
            identity(
                &headers("alice"),
                &settings,
                Some(SocketAddr::from(([10, 0, 0, 2], 1234)))
            )
            .is_err()
        );
    }
}
