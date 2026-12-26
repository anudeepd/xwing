//! Shared server state. One Arc, no global mutable singletons.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use tokio::sync::Semaphore;

use crate::audit::AuditStore;
use crate::config::{ConfigError, PermissionManager, Settings};
use crate::error::AppResult;
use crate::metrics::Metrics;
use crate::trash::TrashStore;
use crate::upload::UploadStore;

pub struct Inner {
    pub settings: Arc<Settings>,
    pub permissions: Arc<PermissionManager>,
    pub uploads: Arc<UploadStore>,
    pub trash: Arc<TrashStore>,
    pub audit: AuditStore,
    #[cfg(feature = "ldap")]
    pub auth: Option<ldapgate::AuthState>,
    pub metrics: Arc<Metrics>,
    pub templates: minijinja::Environment<'static>,
    pub zip_slots: Arc<Semaphore>,
    pub diagnostics: Mutex<VecDeque<serde_json::Value>>,
    pub storage_cache: Mutex<Option<(Instant, serde_json::Value)>>,
    pub storage_refresh: tokio::sync::Mutex<()>,
    pub storage_refreshing: AtomicBool,
    pub started_unix: u64,
}

#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<Inner>,
}

impl std::ops::Deref for AppState {
    type Target = Inner;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl AppState {
    pub fn new(settings: Settings) -> Result<Self, ConfigError> {
        #[cfg(feature = "ldap")]
        let auth = match settings.embedded_ldap.clone() {
            Some(mut config) => {
                config.proxy.idle_timeout = settings.auth_idle_timeout;
                let environment = crate::templates::environment();
                let renderer: ldapgate::LoginRenderer =
                    Arc::new(move |context| render_login_page(&environment, context));
                Some(ldapgate::AuthState::from_config(config)?.with_login_renderer(renderer))
            }
            None => None,
        };
        let settings = Arc::new(settings);
        let permissions = Arc::new(PermissionManager::new(settings.users_config.as_deref())?);
        let uploads = Arc::new(UploadStore::new(&settings));
        let trash = Arc::new(TrashStore::new(
            settings.root_dir.clone(),
            settings.trash_dir(),
        ));
        let audit = match settings.audit_db.clone() {
            Some(path) => AuditStore::start(path),
            None => AuditStore::disabled(),
        };
        let started_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        Ok(Self {
            inner: Arc::new(Inner {
                settings,
                permissions,
                uploads,
                trash,
                audit,
                #[cfg(feature = "ldap")]
                auth,
                metrics: Arc::new(Metrics::default()),
                templates: crate::templates::environment(),
                zip_slots: Arc::new(Semaphore::new(1)),
                diagnostics: Mutex::new(VecDeque::with_capacity(50)),
                storage_cache: Mutex::new(None),
                storage_refresh: tokio::sync::Mutex::new(()),
                storage_refreshing: AtomicBool::new(false),
                started_unix,
            }),
        })
    }

    pub fn render_error_page(
        &self,
        status: axum::http::StatusCode,
        error: &crate::error::AppError,
        csp_nonce: &str,
    ) -> AppResult<String> {
        let (title, message) = crate::error::error_copy(status);
        let message = if error.status.is_client_error() || error.status.is_server_error() {
            error.detail_text()
        } else {
            message.to_string()
        };
        crate::templates::render_error_with_status(
            &self.templates,
            Some(status.as_u16()),
            title,
            &message,
            error.technical.as_ref(),
            csp_nonce,
        )
    }
}

#[cfg(feature = "ldap")]
fn fallback_login(context: &ldapgate::LoginRender<'_>) -> String {
    ldapgate::login_page(
        context.app_name,
        context.action,
        context.csrf,
        context.redirect,
        context.error,
        context.nonce,
    )
}

/// Render the embedded login template, falling back to the LDAPGate page when
/// the template environment cannot render it.
#[cfg(feature = "ldap")]
pub fn render_login_page(
    environment: &minijinja::Environment<'static>,
    context: &ldapgate::LoginRender<'_>,
) -> String {
    crate::templates::render_login(
        environment,
        context.app_name,
        context.action,
        context.redirect,
        context.error,
        context.csrf,
        context.nonce,
    )
    .unwrap_or_else(|_| fallback_login(context))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[cfg(feature = "ldap")]
    #[test]
    fn fallback_login_page_is_rendered() {
        let page = fallback_login(&ldapgate::LoginRender {
            app_name: "X-wing",
            action: "/_auth/login",
            csrf: "csrf",
            redirect: "/",
            error: Some("bad"),
            nonce: "nonce",
        });
        assert!(page.contains("Sign in"));
        assert!(page.contains("csrf"));
    }

    #[tokio::test]
    async fn render_error_uses_generic_copy_for_non_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        let error = crate::error::AppError::message(StatusCode::OK, "detail");
        let page = state.render_error_page(StatusCode::OK, &error, "").unwrap();
        assert!(page.contains("X-wing"));
    }

    #[tokio::test]
    async fn render_error_uses_detail_for_client_and_server_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        for status in [StatusCode::NOT_FOUND, StatusCode::INTERNAL_SERVER_ERROR] {
            let error = crate::error::AppError::message(status, "specific detail");
            let page = state.render_error_page(status, &error, "").unwrap();
            assert!(page.contains("specific detail"));
        }
    }

    #[cfg(feature = "ldap")]
    #[test]
    fn login_page_renders_and_falls_back() {
        let context = ldapgate::LoginRender {
            app_name: "X-wing",
            action: "/_auth/login",
            csrf: "csrf",
            redirect: "/",
            error: Some("bad"),
            nonce: "nonce",
        };
        let rendered = render_login_page(&crate::templates::environment(), &context);
        assert!(rendered.contains("Sign in"));
        let empty = minijinja::Environment::new();
        let fallback = render_login_page(&empty, &context);
        assert!(fallback.contains("Sign in"));
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn state_builds_embedded_ldap_auth_and_rejects_invalid_configs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let config = dir.path().join("ldap.yaml");
        std::fs::write(
            &config,
            r#"
ldap:
  url: ldap://127.0.0.1:1
  base_dn: dc=example,dc=com
  user_filter: "(uid={username})"
  allowed_users: [alice]
  block_plaintext_ldap: false
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  secure_cookies: false
"#,
        )
        .unwrap();
        let mut settings = Settings::new(root.clone());
        settings.ldap_config = Some(config);
        settings.audit_db = Some(dir.path().join("audit.db"));
        settings.auth_idle_timeout = 45;
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        assert!(state.auth.is_some());

        let ca = dir.path().join("garbage.pem");
        std::fs::write(
            &ca,
            "-----BEGIN CERTIFICATE-----\nnot-base64\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        let broken = dir.path().join("broken.yaml");
        std::fs::write(
            &broken,
            format!(
                r#"
ldap:
  url: ldaps://127.0.0.1:1
  base_dn: dc=example,dc=com
  user_filter: "(uid={{username}})"
  allowed_users: [alice]
  tls_ca_cert_file: {}
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  secure_cookies: false
"#,
                ca.display()
            ),
        )
        .unwrap();
        let mut settings = Settings::new(root);
        settings.ldap_config = Some(broken);
        settings.audit_db = Some(dir.path().join("audit2.db"));
        settings.validate().unwrap();
        assert!(AppState::new(settings).is_err());
    }
}
