//! Shared server state. One Arc, no global mutable singletons.

use std::collections::VecDeque;
use std::sync::Arc;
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
    pub auth: Option<ldapgate::AuthState>,
    pub metrics: Metrics,
    pub templates: minijinja::Environment<'static>,
    pub zip_slots: Arc<Semaphore>,
    pub diagnostics: Mutex<VecDeque<serde_json::Value>>,
    pub storage_cache: Mutex<Option<(Instant, serde_json::Value)>>,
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
        let auth = match settings.embedded_ldap.clone() {
            Some(mut config) => {
                config.proxy.idle_timeout = settings.auth_idle_timeout;
                let environment = crate::templates::environment();
                let renderer: ldapgate::LoginRenderer = Arc::new(move |context| {
                    crate::templates::render_login(
                        &environment,
                        context.app_name,
                        context.action,
                        context.redirect,
                        context.error,
                        context.csrf,
                        context.nonce,
                    )
                    .unwrap_or_else(|_| fallback_login(context))
                });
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
                auth,
                metrics: Metrics::default(),
                templates: crate::templates::environment(),
                zip_slots: Arc::new(Semaphore::new(1)),
                diagnostics: Mutex::new(VecDeque::with_capacity(50)),
                storage_cache: Mutex::new(None),
                started_unix,
            }),
        })
    }

    pub fn render_error_page(
        &self,
        status: axum::http::StatusCode,
        error: &crate::error::AppError,
    ) -> AppResult<String> {
        let (title, message) = crate::error::error_copy(status);
        let message = if error.status.is_client_error() || error.status.is_server_error() {
            error.detail_text()
        } else {
            message.to_string()
        };
        crate::templates::render_error(&self.templates, title, &message, error.technical.as_ref())
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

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
        let page = state.render_error_page(StatusCode::OK, &error).unwrap();
        assert!(page.contains("X-wing"));
    }
}
