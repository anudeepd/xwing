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

/// Resolve the user. Embedded LDAP authentication always wins when its
/// middleware inserted an `AuthUser` extension. Otherwise a header is honoured
/// only when the direct peer is a configured trusted proxy.
pub fn identity(
    headers: &HeaderMap,
    settings: &Settings,
    peer: Option<SocketAddr>,
    embedded: Option<&ldapgate::AuthUser>,
) -> AppResult<Identity> {
    if let Some(user) = embedded {
        let user = user.username.trim().to_ascii_lowercase();
        if user.is_empty() || user == "anonymous" {
            if settings.require_auth || settings.ldap_config.is_some() {
                return Err(AppError::message(
                    StatusCode::FORBIDDEN,
                    "Authentication required",
                ));
            }
            return Ok(Identity::anonymous());
        }
        return Ok(Identity {
            user,
            authenticated: true,
            trusted_header: false,
            perms: UserPerms::default(),
        });
    }
    if settings.ldap_config.is_some() {
        return Err(AppError::message(
            StatusCode::FORBIDDEN,
            "Authentication required",
        ));
    }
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
            "The admin console needs an LDAP session. Start X-wing with --ldap-config, or pass --trusted-auth-proxy, then sign in and reload this page.",
        ));
    }
    if !identity.authenticated || identity.user == "anonymous" {
        return Err(AppError::message(
            StatusCode::FORBIDDEN,
            "Admin console requires an authenticated LDAP user",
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
            None,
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
            None,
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
                Some(SocketAddr::from(([10, 0, 0, 2], 1234))),
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn embedded_identity_wins_over_a_spoofed_header() {
        let mut settings = settings();
        settings.ldap_config = Some(std::path::PathBuf::from("/tmp/ldap.yaml"));
        let user = ldapgate::AuthUser {
            username: "Alice".to_string(),
            display_name: None,
            groups: Vec::new(),
            method: ldapgate::AuthMethod::Session,
        };
        let identity = identity(
            &headers("mallory"),
            &settings,
            Some(SocketAddr::from(([127, 0, 0, 1], 1234))),
            Some(&user),
        )
        .unwrap();
        assert_eq!(identity.user, "alice");
        assert!(identity.authenticated);
    }

    #[test]
    fn optional_auth_without_a_header_is_anonymous() {
        let settings = settings();
        let identity = identity(&HeaderMap::new(), &settings, None, None).unwrap();
        assert_eq!(identity.user, "anonymous");
        assert!(!identity.authenticated);
    }

    #[test]
    fn required_auth_without_a_header_is_rejected() {
        let mut settings = settings();
        settings.require_auth = true;
        assert!(identity(&HeaderMap::new(), &settings, None, None).is_err());
    }

    #[test]
    fn empty_and_invalid_headers_are_rejected_when_required() {
        let mut settings = settings();
        settings.require_auth = true;
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-user", HeaderValue::from_static(""));
        assert!(
            identity(
                &headers,
                &settings,
                Some(SocketAddr::from(([127, 0, 0, 1], 1))),
                None
            )
            .is_err()
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-user",
            HeaderValue::from_bytes(b"bad\xff").unwrap(),
        );
        assert!(
            identity(
                &headers,
                &settings,
                Some(SocketAddr::from(([127, 0, 0, 1], 1))),
                None
            )
            .is_err()
        );
    }

    #[test]
    fn the_peer_can_come_from_a_test_header() {
        let settings = settings();
        let mut headers = headers("alice");
        headers.insert("x-xwing-peer-ip", HeaderValue::from_static("127.0.0.1"));
        let identity = identity(&headers, &settings, None, None).unwrap();
        assert_eq!(identity.user, "alice");
    }

    #[test]
    fn embedded_anonymous_is_rejected_with_ldap_configured() {
        let mut settings = settings();
        settings.ldap_config = Some(std::path::PathBuf::from("/tmp/ldap.yaml"));
        let user = ldapgate::AuthUser {
            username: "anonymous".to_string(),
            display_name: None,
            groups: Vec::new(),
            method: ldapgate::AuthMethod::Session,
        };
        assert!(identity(&HeaderMap::new(), &settings, None, Some(&user)).is_err());
    }

    #[test]
    fn embedded_anonymous_is_rejected_when_auth_is_required() {
        let mut settings = settings();
        settings.require_auth = true;
        for username in ["", "anonymous"] {
            let user = ldapgate::AuthUser {
                username: username.to_string(),
                display_name: None,
                groups: Vec::new(),
                method: ldapgate::AuthMethod::Session,
            };
            assert!(identity(&HeaderMap::new(), &settings, None, Some(&user)).is_err());
        }
    }

    #[test]
    fn admin_gate_rejects_an_authenticated_anonymous_identity() {
        let settings = settings();
        let identity = Identity {
            user: "anonymous".to_string(),
            authenticated: true,
            trusted_header: true,
            perms: UserPerms::default(),
        };
        assert!(admin_identity(&identity, &settings).is_err());
    }

    #[test]
    fn permission_checks_cover_every_operation() {
        let mut identity = Identity::anonymous();
        identity.perms = UserPerms {
            read: false,
            write: false,
            delete: false,
        };
        assert!(require(&identity, &settings(), Operation::Read).is_err());
        identity.perms = UserPerms {
            read: true,
            write: false,
            delete: false,
        };
        assert!(require(&identity, &settings(), Operation::Write).is_err());
        assert!(require(&identity, &settings(), Operation::Delete).is_err());
        identity.perms = UserPerms {
            read: true,
            write: true,
            delete: true,
        };
        require(&identity, &settings(), Operation::Read).unwrap();
        require(&identity, &settings(), Operation::Write).unwrap();
        require(&identity, &settings(), Operation::Delete).unwrap();
    }

    #[test]
    fn admin_identity_rejects_each_missing_condition() {
        let mut settings = settings();
        settings.trusted_auth_proxies.clear();
        assert!(admin_identity(&Identity::anonymous(), &settings).is_err());
        settings.ldap_config = Some(std::path::PathBuf::from("/tmp/ldap.yaml"));
        assert!(admin_identity(&Identity::anonymous(), &settings).is_err());
        let mut identity = Identity {
            user: "alice".to_string(),
            authenticated: true,
            trusted_header: true,
            perms: UserPerms::default(),
        };
        assert!(admin_identity(&identity, &settings).is_err());
        settings.admin_users.insert("alice".to_string());
        admin_identity(&identity, &settings).unwrap();
        identity.user = "bob".to_string();
        assert!(admin_identity(&identity, &settings).is_err());
    }

    #[test]
    fn request_meta_records_the_start_time() {
        let meta = RequestMeta::new(Identity::anonymous(), None, None, "id".to_string());
        assert_eq!(meta.request_id, "id");
        assert!(meta.started.elapsed().as_secs() < 1);
    }

    #[test]
    fn embedded_empty_and_anonymous_users_are_anonymous_without_auth_requirement() {
        let settings = settings();
        for username in ["", "anonymous"] {
            let user = ldapgate::AuthUser {
                username: username.to_string(),
                display_name: None,
                groups: Vec::new(),
                method: ldapgate::AuthMethod::Session,
            };
            let identity = identity(&HeaderMap::new(), &settings, None, Some(&user)).unwrap();
            assert_eq!(identity.user, "anonymous");
        }
    }

    #[test]
    fn invalid_and_empty_headers_are_anonymous_when_auth_is_optional() {
        let settings = settings();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-user",
            HeaderValue::from_bytes(b"bad\xff").unwrap(),
        );
        let resolved = identity(
            &headers,
            &settings,
            Some(SocketAddr::from(([127, 0, 0, 1], 1))),
            None,
        )
        .unwrap();
        assert_eq!(resolved.user, "anonymous");
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-user", HeaderValue::from_static(""));
        let resolved = identity(
            &headers,
            &settings,
            Some(SocketAddr::from(([127, 0, 0, 1], 1))),
            None,
        )
        .unwrap();
        assert_eq!(resolved.user, "anonymous");
    }

    #[test]
    fn ldap_config_without_the_middleware_fails_closed() {
        let mut settings = settings();
        settings.ldap_config = Some(std::path::PathBuf::from("/tmp/ldap.yaml"));
        assert!(
            identity(
                &HeaderMap::new(),
                &settings,
                Some(SocketAddr::from(([127, 0, 0, 1], 1234))),
                None,
            )
            .is_err()
        );
    }
}
