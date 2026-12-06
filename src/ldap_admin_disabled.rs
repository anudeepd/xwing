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
