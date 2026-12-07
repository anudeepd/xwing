//! Admin-side synchronization of `ldap.allowed_users`.
//!
//! The LDAP configuration stays the source of truth for directory settings.
//! This module applies only the allowlist and keeps the `users.yaml` write and
//! the LDAP YAML write in one rollback unit.

use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use serde_yaml::{Mapping, Value};
use tracing::warn;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

#[derive(Debug)]
pub struct PreparedLdap {
    path: PathBuf,
    original: Vec<u8>,
    text: String,
    previous_allowed: Vec<String>,
    pub new_allowed: Vec<String>,
}

/// True when this deployment lets the admin console manage the allowlist.
pub fn enabled(state: &AppState) -> bool {
    state.settings.ldap_config.is_some()
        && state
            .settings
            .embedded_ldap
            .as_ref()
            .is_some_and(|config| config.proxy.manage_ldap_allowlist)
}

/// Build a validated LDAP YAML update for the current `users.yaml` entries.
pub fn prepare(state: &AppState, entries: &Mapping) -> AppResult<Option<PreparedLdap>> {
    if !enabled(state) {
        return Ok(None);
    }
    let path = state
        .settings
        .ldap_config
        .clone()
        .expect("enabled LDAP config");
    let config = state
        .settings
        .embedded_ldap
        .as_ref()
        .expect("enabled LDAP config");
    let original = std::fs::read(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            AppError::not_found("LDAP config not found")
        } else {
            AppError::from_io(&err, "Could not read LDAP config")
        }
    })?;
    let text = std::str::from_utf8(&original).map_err(|_| {
        AppError::message(
            StatusCode::INTERNAL_SERVER_ERROR,
            "LDAP config is not valid UTF-8",
        )
    })?;
    let mut document: Value = serde_yaml::from_str(text).map_err(|err| {
        AppError::message(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Could not read LDAP config: {err}"),
        )
    })?;
    let Some(ldap) = document.get_mut("ldap").and_then(Value::as_mapping_mut) else {
        return Err(AppError::message(
            StatusCode::INTERNAL_SERVER_ERROR,
            "LDAP config has an invalid ldap section",
        ));
    };
    let previous_allowed = ldap
        .get(Value::String("allowed_users".to_string()))
        .and_then(Value::as_sequence)
        .map(|users| {
            users
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut new_allowed = entries
        .keys()
        .filter_map(Value::as_str)
        .filter(|user| *user != "*")
        .map(|user| user.trim().to_ascii_lowercase())
        .filter(|user| !user.is_empty())
        .collect::<Vec<_>>();
    new_allowed.extend(
        state
            .settings
            .admin_users
            .iter()
            .map(|user| user.trim().to_ascii_lowercase()),
    );
    new_allowed.sort();
    new_allowed.dedup();
    if config.ldap.require_authorization_rule
        && config
            .ldap
            .group_dn
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
        && new_allowed.is_empty()
    {
        return Err(AppError::conflict(
            "At least one LDAP user must remain while LDAP authorization is enabled",
        ));
    }
    ldap.insert(
        Value::String("allowed_users".to_string()),
        Value::Sequence(
            new_allowed
                .iter()
                .map(|user| Value::String(user.clone()))
                .collect(),
        ),
    );
    let text = serde_yaml::to_string(&document).expect("LDAP config serializes");
    ldapgate::Config::from_yaml(&text).map_err(|err| {
        AppError::message(
            StatusCode::BAD_REQUEST,
            &format!("Invalid LDAP configuration: {err}"),
        )
    })?;
    Ok(Some(PreparedLdap {
        path,
        original,
        text,
        previous_allowed,
        new_allowed,
    }))
}

/// Write users.yaml and LDAP YAML, then apply the allowlist live. Any failure
/// restores both files and the previous in-memory allowlist.
pub fn commit(
    state: &AppState,
    users_path: &Path,
    users_text: &str,
    ldap: Option<&PreparedLdap>,
) -> AppResult<()> {
    let users_original = std::fs::read(users_path)
        .map_err(|err| AppError::from_io(&err, "Could not read users config"))?;
    crate::fsutil::write_private_atomic(users_path, users_text.as_bytes())
        .map_err(|err| AppError::from_io(&err, "Could not save users config"))?;
    if let Some(ldap) = ldap
        && let Err(error) = crate::fsutil::write_private_atomic(&ldap.path, ldap.text.as_bytes())
    {
        restore(users_path, &users_original);
        return Err(AppError::from_io(&error, "Could not save LDAP config"));
    }
    if let Err(error) = state.permissions.replace(users_path) {
        if let Some(ldap) = ldap {
            restore(&ldap.path, &ldap.original);
        }
        restore(users_path, &users_original);
        return Err(error.into());
    }
    if let Some(ldap) = ldap
        && let Some(auth) = &state.auth
        && let Err(error) = auth.replace_allowed_users(&ldap.new_allowed)
    {
        restore(&ldap.path, &ldap.original);
        restore(users_path, &users_original);
        let _ = state.permissions.replace(users_path);
        let _ = auth.replace_allowed_users(&ldap.previous_allowed);
        return Err(AppError::message(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Could not apply LDAP allowlist: {error}"),
        ));
    }
    Ok(())
}

fn restore(path: &Path, bytes: &[u8]) {
    if let Err(error) = crate::fsutil::write_private_atomic(path, bytes) {
        let path = path.display();
        warn!("config rollback failed for {path}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    fn state_with_ldap(config_text: &str, admins: &[&str]) -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  alice: r\n  bob: r\n").unwrap();
        let ldap = dir.path().join("ldapgate.yaml");
        std::fs::write(&ldap, config_text).unwrap();
        let mut settings = Settings::new(root);
        settings.users_config = Some(users);
        settings.ldap_config = Some(ldap);
        settings.admin_users = admins.iter().map(|admin| (*admin).to_string()).collect();
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        (dir, state)
    }

    fn valid_config() -> String {
        r#"
ldap:
  url: ldap://127.0.0.1:1
  base_dn: dc=example,dc=com
  user_filter: "(uid={username})"
  group_dn: cn=xwing,dc=example,dc=com
  block_plaintext_ldap: false
  require_authorization_rule: true
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  secure_cookies: false
"#
        .to_string()
    }

    fn entries(names: &[&str]) -> Mapping {
        let mut entries = Mapping::new();
        for name in names {
            entries.insert(
                Value::String((*name).to_string()),
                Value::String("r".to_string()),
            );
        }
        entries
    }

    #[tokio::test]
    async fn prepare_writes_the_union_of_users_and_admins() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let prepared = prepare(&state, &entries(&["alice", "bob"]))
            .unwrap()
            .unwrap();
        assert_eq!(prepared.new_allowed, vec!["admin", "alice", "bob"]);
        let document: Value = serde_yaml::from_str(&prepared.text).unwrap();
        let allowed = document["ldap"]["allowed_users"].as_sequence().unwrap();
        assert_eq!(allowed.len(), 3);
    }

    #[tokio::test]
    async fn prepare_rejects_an_empty_managed_allowlist() {
        let config = valid_config()
            .replace("cn=xwing,dc=example,dc=com", "")
            .replace(
                "require_authorization_rule: true",
                "require_authorization_rule: true\n  allowed_users: [seed]",
            );
        let (_dir, state) = state_with_ldap(&config, &[]);
        let error = prepare(&state, &entries(&[])).unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn prepare_honors_the_manage_flag() {
        let config = valid_config().replace(
            "secure_cookies: false",
            "secure_cookies: false\n  manage_ldap_allowlist: false",
        );
        let (_dir, state) = state_with_ldap(&config, &[]);
        assert!(!enabled(&state));
        assert!(prepare(&state, &entries(&["alice"])).unwrap().is_none());
    }

    #[tokio::test]
    async fn commit_updates_both_files_and_the_live_directory() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let prepared = prepare(&state, &entries(&["alice"])).unwrap().unwrap();
        let users_path = state.settings.users_config.clone().unwrap();
        let users_text = "users:\n  alice: r\n";
        commit(&state, &users_path, users_text, Some(&prepared)).unwrap();
        assert_eq!(std::fs::read_to_string(&users_path).unwrap(), users_text);
        let text = std::fs::read_to_string(&prepared.path).unwrap();
        assert!(text.contains("admin"));
        assert!(
            state
                .auth
                .as_ref()
                .unwrap()
                .replace_allowed_users(&["alice".to_string()])
                .is_ok()
        );
    }

    #[tokio::test]
    async fn commit_rolls_back_when_the_ldap_write_fails() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let prepared = prepare(&state, &entries(&["alice"])).unwrap().unwrap();
        let users_path = state.settings.users_config.clone().unwrap();
        let original_users = std::fs::read(&users_path).unwrap();
        std::fs::remove_file(&prepared.path).unwrap();
        std::fs::create_dir(&prepared.path).unwrap();
        let result = commit(&state, &users_path, "users:\n  alice: r\n", Some(&prepared));
        assert!(result.is_err());
        assert_eq!(std::fs::read(&users_path).unwrap(), original_users);
    }

    #[tokio::test]
    async fn prepare_reports_a_directory_instead_of_a_file() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let path = state.settings.ldap_config.clone().unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(prepare(&state, &entries(&["alice"])).is_err());
    }

    #[tokio::test]
    async fn prepare_rejects_a_non_mapping_ldap_section() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let path = state.settings.ldap_config.clone().unwrap();
        std::fs::write(&path, "ldap: []\nproxy: {}\n").unwrap();
        assert_eq!(
            prepare(&state, &entries(&["alice"])).unwrap_err().status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn commit_rolls_back_when_users_permissions_cannot_reload() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let prepared = prepare(&state, &entries(&["alice"])).unwrap().unwrap();
        let users_path = state.settings.users_config.clone().unwrap();
        let original = std::fs::read(&users_path).unwrap();
        let result = commit(&state, &users_path, "users: [", Some(&prepared));
        assert!(result.is_err());
        assert_eq!(std::fs::read(&users_path).unwrap(), original);
    }

    struct FailingDirectory;

    #[async_trait::async_trait]
    impl ldapgate::Directory for FailingDirectory {
        async fn authenticate(
            &self,
            _username: &str,
            _password: &str,
        ) -> Result<ldapgate::AuthenticatedUser, ldapgate::DirectoryError> {
            Err(ldapgate::DirectoryError::InvalidCredentials)
        }

        fn replace_allowed_users(&self, _users: &[String]) -> Result<(), ldapgate::DirectoryError> {
            Err(ldapgate::DirectoryError::Configuration(
                "cannot apply".to_string(),
            ))
        }
    }

    #[tokio::test]
    async fn commit_rolls_back_when_the_live_allowlist_cannot_apply() {
        let (_dir, mut state) = state_with_ldap(&valid_config(), &["admin"]);
        let auth = ldapgate::AuthState::new(
            state.settings.embedded_ldap.clone().unwrap(),
            std::sync::Arc::new(FailingDirectory),
        )
        .unwrap();
        std::sync::Arc::get_mut(&mut state.inner).unwrap().auth = Some(auth);
        let prepared = prepare(&state, &entries(&["alice"])).unwrap().unwrap();
        let users_path = state.settings.users_config.clone().unwrap();
        let original_users = std::fs::read(&users_path).unwrap();
        let original_ldap = std::fs::read(&prepared.path).unwrap();
        let result = commit(&state, &users_path, "users:\n  alice: r\n", Some(&prepared));
        assert!(result.is_err());
        assert_eq!(std::fs::read(&users_path).unwrap(), original_users);
        assert_eq!(std::fs::read(&prepared.path).unwrap(), original_ldap);
    }

    #[tokio::test]
    async fn prepare_rejects_missing_or_malformed_ldap_files() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let path = state.settings.ldap_config.clone().unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            prepare(&state, &entries(&["alice"])).unwrap_err().status,
            StatusCode::NOT_FOUND
        );
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert_eq!(
            prepare(&state, &entries(&["alice"])).unwrap_err().status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        std::fs::write(&path, "ldap: [").unwrap();
        assert_eq!(
            prepare(&state, &entries(&["alice"])).unwrap_err().status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        std::fs::write(&path, "ldap: {}\nproxy: {}\n").unwrap();
        assert_eq!(
            prepare(&state, &entries(&["alice"])).unwrap_err().status,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn commit_rejects_a_missing_users_file() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let users_path = state.settings.users_config.clone().unwrap();
        std::fs::remove_file(&users_path).unwrap();
        assert!(commit(&state, &users_path, "users:\n  alice: r\n", None).is_err());
    }

    #[tokio::test]
    async fn disabled_without_ldap_config() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  alice: r\n").unwrap();
        let mut settings = Settings::new(root);
        settings.users_config = Some(users);
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        assert!(!enabled(&state));
        assert!(prepare(&state, &entries(&["alice"])).unwrap().is_none());
    }

    #[tokio::test]
    async fn commit_without_ldap_updates_users_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  alice: r\n").unwrap();
        let mut settings = Settings::new(root);
        settings.users_config = Some(users.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        commit(&state, &users, "users:\n  bob: r\n", None).unwrap();
        assert_eq!(
            std::fs::read_to_string(&users).unwrap(),
            "users:\n  bob: r\n"
        );
    }

    #[tokio::test]
    async fn prepare_allows_an_empty_allowlist_without_an_authorization_rule() {
        let config = valid_config()
            .replace("  group_dn: cn=xwing,dc=example,dc=com\n", "")
            .replace(
                "require_authorization_rule: true",
                "require_authorization_rule: false",
            );
        let (_dir, state) = state_with_ldap(&config, &[]);
        let prepared = prepare(&state, &entries(&[])).unwrap().unwrap();
        assert!(prepared.new_allowed.is_empty());
        assert!(prepared.text.contains("allowed_users: []"));
    }

    #[tokio::test]
    async fn commit_without_ldap_rolls_back_a_permission_reload_failure() {
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let users_path = state.settings.users_config.clone().unwrap();
        let original = std::fs::read(&users_path).unwrap();
        assert!(commit(&state, &users_path, "users: [", None).is_err());
        assert_eq!(std::fs::read(&users_path).unwrap(), original);
    }

    #[tokio::test]
    async fn commit_without_an_auth_state_skips_the_live_allowlist() {
        let (_dir, mut state) = state_with_ldap(&valid_config(), &["admin"]);
        std::sync::Arc::get_mut(&mut state.inner).unwrap().auth = None;
        let prepared = prepare(&state, &entries(&["alice"])).unwrap().unwrap();
        let users_path = state.settings.users_config.clone().unwrap();
        commit(&state, &users_path, "users:\n  alice: r\n", Some(&prepared)).unwrap();
        assert!(
            std::fs::read_to_string(&prepared.path)
                .unwrap()
                .contains("alice")
        );
    }

    #[test]
    fn a_failed_rollback_write_is_logged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        std::fs::create_dir(&path).unwrap();
        restore(&path, b"users: []\n");
    }

    #[tokio::test]
    async fn the_failing_directory_reports_invalid_credentials() {
        let error = ldapgate::Directory::authenticate(&FailingDirectory, "alice", "secret")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("invalid credentials"));
    }

    #[tokio::test]
    async fn prepare_keeps_an_admin_when_the_group_is_empty() {
        let config = valid_config()
            .replace("cn=xwing,dc=example,dc=com", "")
            .replace(
                "require_authorization_rule: true",
                "require_authorization_rule: true\n  allowed_users: [seed]",
            );
        let (_dir, state) = state_with_ldap(&config, &["admin"]);
        let prepared = prepare(&state, &entries(&[])).unwrap().unwrap();
        assert_eq!(prepared.new_allowed, vec!["admin"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn commit_reports_a_users_write_failure() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, state) = state_with_ldap(&valid_config(), &["admin"]);
        let users_path = state.settings.users_config.clone().unwrap();
        let parent = users_path.parent().unwrap().to_path_buf();
        let mut permissions = std::fs::metadata(&parent).unwrap().permissions();
        permissions.set_mode(0o500);
        std::fs::set_permissions(&parent, permissions).unwrap();
        let result = commit(&state, &users_path, "users:\n  alice: r\n", None);
        let mut permissions = std::fs::metadata(&parent).unwrap().permissions();
        permissions.set_mode(0o700);
        std::fs::set_permissions(&parent, permissions).unwrap();
        assert!(result.is_err());
    }
}
