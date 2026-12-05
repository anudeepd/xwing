//! Embedded LDAP authentication for Axum applications.
//!
//! The crate is deliberately in-process: it never proxies file bytes and never
//! adds a network hop. An application mounts [`middleware`] around its router,
//! reads the authenticated [`AuthUser`] extension, and keeps its own
//! authorization rules.

mod config;
mod directory;
mod login;
mod middleware;
mod session;

pub use config::{
    Config, ConfigError, DEFAULT_COOKIE_NAME, DEFAULT_LOGIN_PATH, DEFAULT_LOGOUT_PATH,
    DEFAULT_USER_FILTER, LdapConfig, ProxyConfig, is_safe_host,
};
pub use directory::{
    AuthenticatedUser, Directory, DirectoryError, LdapDirectory, StaticDirectory, escape_filter,
};
pub use login::{escape, login_page, safe_redirect};
pub use middleware::{AuthMethod, AuthState, AuthUser, middleware};
pub use session::{
    Claims, CsrfClaims, SessionError, SessionGrant, SessionManager, client_binding, now,
    parse_cookie,
};
