//! No-op LDAP admin bridge for builds without the `ldap` feature.

use std::path::Path;

use serde_yaml::Mapping;

use crate::error::{AppError, AppResult};
use crate::state::AppState;

pub struct PreparedLdap;

pub fn enabled(_state: &AppState) -> bool {
    false
}

pub fn prepare(_state: &AppState, _entries: &Mapping) -> AppResult<Option<PreparedLdap>> {
    Ok(None)
}

pub fn commit(
    state: &AppState,
    users_path: &Path,
    users_text: &str,
    _ldap: Option<&PreparedLdap>,
) -> AppResult<()> {
    let original = std::fs::read(users_path)
        .map_err(|err| AppError::from_io(&err, "Could not read users config"))?;
    crate::fsutil::write_private_atomic(users_path, users_text.as_bytes())
        .map_err(|err| AppError::from_io(&err, "Could not save users config"))?;
    if let Err(error) = state.permissions.replace(users_path) {
        let _ = crate::fsutil::write_private_atomic(users_path, &original);
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Settings;

    #[test]
    fn commit_rolls_back_when_users_permissions_cannot_reload() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  alice: r\n").unwrap();
        let mut settings = Settings::new(root);
        settings.users_config = Some(users.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();

        assert!(!enabled(&state));
        assert!(prepare(&state, &Mapping::new()).unwrap().is_none());
        commit(&state, &users, "users:\n  bob: r\n", None).unwrap();
        assert!(std::fs::read_to_string(&users).unwrap().contains("bob"));

        let original = std::fs::read(&users).unwrap();
        let error = commit(&state, &users, "users: [", None).unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(std::fs::read(&users).unwrap(), original);
    }
}
