//! Admin console page and JSON API.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::response::{Html, IntoResponse, Json, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use serde_yaml::Mapping;

use crate::auth::{self, RequestMeta};
use crate::config::{UserPerms, parse_perms};
use crate::error::{AppError, AppResult};
use crate::paths::{is_ignored_path, is_sensitive_path};
use crate::routes::ops::semantic_audit;
use crate::state::AppState;

pub async fn page(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    let html = crate::templates::render_admin(
        &state.templates,
        &meta.identity.user,
        crate::ldap_admin::enabled(&state),
        meta.csp_nonce.as_deref().unwrap_or(""),
        state.settings.auth_idle_timeout,
    )?;
    Ok(Html(html).into_response())
}

pub async fn users(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    let state_for_read = state.clone();
    let document =
        tokio::task::spawn_blocking(move || read_users_document(&state_for_read)).await??;
    Ok(Json(users_payload(&document.entries)).into_response())
}

#[derive(Debug, Deserialize)]
pub struct AdminPermissions {
    #[serde(default = "default_true")]
    pub read: bool,
    #[serde(default)]
    pub write: bool,
    #[serde(default)]
    pub delete: bool,
}

fn default_true() -> bool {
    true
}

impl From<AdminPermissions> for UserPerms {
    fn from(value: AdminPermissions) -> Self {
        Self {
            read: value.read,
            write: value.write,
            delete: value.delete,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct AdminUserPayload {
    pub username: String,
    pub original_username: Option<String>,
    pub permissions: AdminPermissions,
}

pub async fn upsert_user(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    body: Body,
) -> Result<Response, AppError> {
    let actor = admin_identity(&state, &meta)?;
    let payload = crate::routes::read_json_limited(body, 64 * 1024).await?;
    let payload: AdminUserPayload = serde_json::from_value(payload)?;
    let username = normalize_username(&payload.username)?;
    let original = payload
        .original_username
        .as_deref()
        .map(normalize_username)
        .transpose()?
        .unwrap_or_else(|| username.clone());
    let perms: UserPerms = payload.permissions.into();
    let state_for_write = state.clone();
    let username_for_write = username.clone();
    let original_for_write = original.clone();
    let (entries, ldap_synced) =
        tokio::task::spawn_blocking(move || -> AppResult<(Mapping, bool)> {
            let mut document = read_users_document(&state_for_write)?;
            let keys: Vec<serde_yaml::Value> = document
                .entries
                .keys()
                .filter(|key| {
                    key.as_str()
                        .map(|value| {
                            value.to_lowercase() == username_for_write
                                || value.to_lowercase() == original_for_write
                        })
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            for key in keys {
                document.entries.remove(&key);
            }
            document.entries.insert(
                serde_yaml::Value::String(username_for_write),
                perms_value(perms),
            );
            let ldap = crate::ldap_admin::prepare(&state_for_write, &document.entries)?;
            crate::ldap_admin::commit(
                &state_for_write,
                &document.path,
                &document.render(),
                ldap.as_ref(),
            )?;
            Ok((document.entries, ldap.is_some()))
        })
        .await??;
    #[cfg(feature = "ldap")]
    let revoked_sessions = {
        if let Some(auth) = &state.auth {
            auth.sessions().clear_user_revocation(&username);
        }
        if original != username {
            state
                .auth
                .as_ref()
                .map_or(0, |auth| auth.sessions().revoke_user(&original))
        } else {
            0
        }
    };
    #[cfg(not(feature = "ldap"))]
    let revoked_sessions = 0;
    let _ = actor;
    Ok(user_mutation_response(
        &state,
        &meta,
        &entries,
        ("admin_user_upsert", "/api/admin/users"),
        &username,
        Some(perms),
        ldap_synced,
        revoked_sessions,
    )
    .await)
}

pub async fn delete_user(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    AxumPath(username): AxumPath<String>,
) -> Result<Response, AppError> {
    let _actor = admin_identity(&state, &meta)?;
    let username = normalize_username(&username)?;
    let state_for_write = state.clone();
    let username_for_write = username.clone();
    let (entries, ldap_synced) =
        tokio::task::spawn_blocking(move || -> AppResult<(Mapping, bool)> {
            let mut document = read_users_document(&state_for_write)?;
            let Some(key) = document
                .entries
                .keys()
                .find(|key| {
                    key.as_str()
                        .map(|value| value.to_lowercase() == username_for_write)
                        .unwrap_or(false)
                })
                .cloned()
            else {
                return Err(AppError::not_found("User not found"));
            };
            document.entries.remove(&key);
            let ldap = crate::ldap_admin::prepare(&state_for_write, &document.entries)?;
            crate::ldap_admin::commit(
                &state_for_write,
                &document.path,
                &document.render(),
                ldap.as_ref(),
            )?;
            Ok((document.entries, ldap.is_some()))
        })
        .await??;
    #[cfg(feature = "ldap")]
    let revoked_sessions = state
        .auth
        .as_ref()
        .map_or(0, |auth| auth.sessions().revoke_user(&username));
    #[cfg(not(feature = "ldap"))]
    let revoked_sessions = 0;
    let audit_path = format!("/api/admin/users/{username}");
    Ok(user_mutation_response(
        &state,
        &meta,
        &entries,
        ("admin_user_delete", audit_path.as_str()),
        &username,
        None,
        ldap_synced,
        revoked_sessions,
    )
    .await)
}

#[allow(clippy::too_many_arguments)]
async fn user_mutation_response(
    state: &AppState,
    meta: &RequestMeta,
    entries: &Mapping,
    audit: (&str, &str),
    username: &str,
    permissions: Option<UserPerms>,
    ldap_synced: bool,
    revoked_sessions: usize,
) -> Response {
    let (action, audit_path) = audit;
    let mut details = json!({
        "username": username,
        "ldap_synced": ldap_synced,
        "revoked_sessions": revoked_sessions,
    });
    if let Some(perms) = permissions {
        details["permissions"] = json!({
            "read": perms.read,
            "write": perms.write,
            "delete": perms.delete,
        });
    }
    semantic_audit(state, meta, action, audit_path, Some(details), 200).await;
    let mut response = users_payload(entries);
    let map = response.as_object_mut().expect("object");
    map.insert("ok".to_string(), json!(true));
    map.insert("restart_required".to_string(), json!(false));
    map.insert("ldap_synced".to_string(), json!(ldap_synced));
    map.insert("revoked_sessions".to_string(), json!(revoked_sessions));
    Json(response).into_response()
}

pub async fn trash(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    Ok(Json(state.trash.payload_async().await).into_response())
}

#[derive(Debug, Deserialize)]
pub struct RestoreMany {
    pub transaction_ids: Vec<String>,
}

pub async fn restore_many(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    body: Body,
) -> Result<Response, AppError> {
    let _actor = admin_identity(&state, &meta)?;
    let payload = crate::routes::read_json_limited(body, 64 * 1024).await?;
    let payload: RestoreMany = serde_json::from_value(payload)?;
    let mut ids = payload.transaction_ids;
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err(AppError::bad_request(
            "Select at least one trash transaction",
        ));
    }
    let mut restored = Vec::new();
    for id in &ids {
        restored.extend(state.trash.restore(id, None).await?);
    }
    let count = restored.len();
    semantic_audit(
        &state,
        &meta,
        "admin_trash_restore",
        "/api/admin/trash/restore",
        Some(json!({"restored": count, "transactions": ids.len(), "paths": restored})),
        200,
    )
    .await;
    Ok(Json(json!({
        "ok": true,
        "restored": count,
        "transactions": ids.len(),
        "paths": restored,
    }))
    .into_response())
}

pub async fn restore_one(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    AxumPath(transaction_id): AxumPath<String>,
) -> Result<Response, AppError> {
    let _actor = admin_identity(&state, &meta)?;
    let paths = state.trash.restore(&transaction_id, None).await?;
    let restored = paths.len();
    semantic_audit(
        &state,
        &meta,
        "admin_trash_restore",
        &format!("/api/admin/trash/{transaction_id}/restore"),
        Some(json!({"restored": restored, "paths": paths})),
        200,
    )
    .await;
    Ok(Json(json!({"ok": true, "restored": restored, "paths": paths})).into_response())
}

pub async fn delete_one(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    AxumPath(transaction_id): AxumPath<String>,
) -> Result<Response, AppError> {
    let _actor = admin_identity(&state, &meta)?;
    let deleted = state.trash.purge_transaction(&transaction_id).await?;
    semantic_audit(
        &state,
        &meta,
        "admin_trash_delete",
        &format!("/api/admin/trash/{transaction_id}"),
        Some(json!({"deleted": deleted})),
        200,
    )
    .await;
    Ok(Json(json!({"ok": true, "deleted": deleted})).into_response())
}

pub async fn empty_trash(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    let _actor = admin_identity(&state, &meta)?;
    let (deleted, transactions) = state.trash.empty().await?;
    semantic_audit(
        &state,
        &meta,
        "admin_trash_delete",
        "/api/admin/trash",
        Some(json!({"deleted": deleted, "transactions": transactions})),
        200,
    )
    .await;
    Ok(Json(json!({"ok": true, "deleted": deleted, "transactions": transactions})).into_response())
}

pub async fn metrics(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    let state_for_read = state.clone();
    let document =
        tokio::task::spawn_blocking(move || read_users_document(&state_for_read)).await??;
    let configured_users = document
        .entries
        .keys()
        .filter(|key| key.as_str() != Some("*"))
        .count();
    let since = (chrono::Utc::now() - chrono::Duration::minutes(5))
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false);
    let summary = match state.audit.path() {
        Some(path) if path.exists() => {
            crate::audit::summarize_events(path.to_path_buf(), Some(since), "all".to_string())
                .await
                .unwrap_or_else(|_| json!({"event_count": 0, "active_users": 0, "by_user": []}))
        }
        _ => json!({"event_count": 0, "active_users": 0, "by_user": []}),
    };
    let storage = storage_metrics(&state).await?;
    let trash = state.trash.payload_async().await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(state.started_unix);
    let uptime_seconds = now.saturating_sub(state.started_unix);
    let (total_bytes, available_bytes) = volume_stats(&state.settings.root_dir);
    let healthy = crate::routes::root_ready(&state.settings.root_dir).await;
    Ok(Json(json!({
        "configured_users": configured_users,
        "active_users": summary["active_users"],
        "activity_events": summary["event_count"],
        "active_window_minutes": 5,
        "storage": storage,
        "trash": {
            "items": trash["count"],
            "bytes": trash["size"],
        },
        "system": {
            "healthy": healthy,
            "version": env!("CARGO_PKG_VERSION"),
            "uptime_seconds": uptime_seconds,
            "memory_rss_bytes": crate::metrics::memory_rss_bytes(),
            "memory_budget_bytes": 512_u64 * 1024 * 1024,
            "active_connections": state.metrics.connections.load(std::sync::atomic::Ordering::Relaxed),
            "max_connections": crate::server::MAX_CONNECTIONS,
        },
        "volume": {
            "total_bytes": total_bytes,
            "available_bytes": available_bytes,
            "root": state.settings.root_dir.display().to_string(),
        },
    }))
    .into_response())
}

pub async fn activity(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    let username = query
        .get("username")
        .filter(|value| !value.is_empty())
        .cloned();
    let since = query
        .get("since")
        .filter(|value| !value.is_empty())
        .cloned();
    let scope = query
        .get("scope")
        .cloned()
        .unwrap_or_else(|| "file".to_string());
    if !matches!(scope.as_str(), "all" | "file" | "admin") {
        return Err(AppError::bad_request("scope must be all, file, or admin"));
    }
    let limit = query
        .get("limit")
        .map(|value| value.parse::<usize>())
        .transpose()
        .map_err(|_| AppError::bad_request("limit must be an integer"))?
        .unwrap_or(200)
        .clamp(1, 1000);
    let Some(path) = state.audit.path() else {
        return Ok(Json(json!({
            "events": [],
            "summary": {"event_count": 0, "active_users": 0, "by_user": []},
        }))
        .into_response());
    };
    if !path.exists() {
        return Ok(Json(json!({
            "events": [],
            "summary": {"event_count": 0, "active_users": 0, "by_user": []},
        }))
        .into_response());
    }
    let events = crate::audit::list_events(
        path.to_path_buf(),
        crate::audit::ActivityQuery {
            username: username.as_deref(),
            since: since.as_deref(),
            scope: &scope,
            limit,
        },
    )
    .await
    .map_err(|err| AppError::message(axum::http::StatusCode::INTERNAL_SERVER_ERROR, &err))?;
    let summary = summarize_activity(path.to_path_buf(), since, scope)
        .await
        .map_err(|err| AppError::message(axum::http::StatusCode::INTERNAL_SERVER_ERROR, &err))?;
    Ok(Json(json!({"events": events, "summary": summary})).into_response())
}

async fn summarize_activity(
    path: PathBuf,
    since: Option<String>,
    scope: String,
) -> Result<Value, String> {
    #[cfg(test)]
    if test_hooks::take_activity_summary_failure() {
        return Err("injected activity summary failure".to_string());
    }
    crate::audit::summarize_events(path, since, scope).await
}

pub async fn purge_activity(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AppError> {
    let _actor = admin_identity(&state, &meta)?;
    let older_than_days = query
        .get("older_than_days")
        .map(|value| value.parse::<u32>())
        .transpose()
        .map_err(|_| AppError::bad_request("older_than_days must be an integer"))?
        .unwrap_or(90);
    if !(1..=36_500).contains(&older_than_days) {
        return Err(AppError::bad_request(
            "older_than_days must be between 1 and 36500",
        ));
    }
    let deleted = match state.audit.path() {
        Some(path) if path.exists() => crate::audit::purge(path.to_path_buf(), older_than_days)
            .await
            .map_err(|err| {
                AppError::message(axum::http::StatusCode::INTERNAL_SERVER_ERROR, &err)
            })?,
        _ => 0,
    };
    semantic_audit(
        &state,
        &meta,
        "admin_audit_purge",
        "/api/admin/activity",
        Some(json!({"older_than_days": older_than_days, "deleted": deleted})),
        200,
    )
    .await;
    Ok(
        Json(json!({"ok": true, "deleted": deleted, "older_than_days": older_than_days}))
            .into_response(),
    )
}

fn admin_identity(state: &AppState, meta: &RequestMeta) -> AppResult<String> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    Ok(meta.identity.user.clone())
}

struct UsersDocument {
    path: PathBuf,
    document: serde_yaml::Value,
    entries: Mapping,
}

impl UsersDocument {
    fn render(&self) -> String {
        let mut root = self.document.clone();
        let map = root
            .as_mapping_mut()
            .expect("read_users_document validated the mapping");
        map.insert(
            serde_yaml::Value::String("users".to_string()),
            serde_yaml::Value::Mapping(self.entries.clone()),
        );
        serde_yaml::to_string(&root).expect("users config serializes")
    }
}

fn read_users_document(state: &AppState) -> AppResult<UsersDocument> {
    let Some(path) = state.settings.users_config.clone() else {
        return Err(AppError::conflict(
            "User management requires --users-config",
        ));
    };
    let text = std::fs::read_to_string(&path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            AppError::not_found("Users config not found")
        } else {
            AppError::from_io(&err, "Could not read users config")
        }
    })?;
    let document: serde_yaml::Value = serde_yaml::from_str(&text).map_err(|err| {
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Could not read users config: {err}"),
        )
    })?;
    let Some(entries) = document
        .get("users")
        .and_then(serde_yaml::Value::as_mapping)
        .cloned()
    else {
        return Err(AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "Users config has invalid structure",
        ));
    };
    Ok(UsersDocument {
        path,
        document,
        entries,
    })
}

fn users_payload(entries: &Mapping) -> Value {
    let mut users = Vec::new();
    let mut default = None;
    let mut keys: Vec<&serde_yaml::Value> = entries.keys().collect();
    keys.sort_by_key(|key| key.as_str().unwrap_or("").to_lowercase());
    for key in keys {
        let Some(name) = key.as_str() else {
            continue;
        };
        let perms = entries
            .get(key)
            .and_then(|value| parse_perms(name, value).ok())
            .unwrap_or_default();
        let payload = json!({
            "read": perms.read,
            "write": perms.write,
            "delete": perms.delete,
        });
        if name == "*" {
            default = Some(payload);
        } else {
            users.push(json!({"username": name.to_lowercase(), "permissions": payload}));
        }
    }
    json!({"users": users, "default": default})
}

fn perms_value(perms: UserPerms) -> serde_yaml::Value {
    let mut mapping = Mapping::new();
    mapping.insert(
        serde_yaml::Value::String("read".to_string()),
        serde_yaml::Value::Bool(perms.read),
    );
    mapping.insert(
        serde_yaml::Value::String("write".to_string()),
        serde_yaml::Value::Bool(perms.write),
    );
    mapping.insert(
        serde_yaml::Value::String("delete".to_string()),
        serde_yaml::Value::Bool(perms.delete),
    );
    serde_yaml::Value::Mapping(mapping)
}

fn normalize_username(value: &str) -> AppResult<String> {
    let username = value.trim().to_lowercase();
    if username.is_empty()
        || username == "*"
        || username.chars().count() > 128
        || username.chars().any(|ch| ch.is_control())
        || username.contains('/')
    {
        return Err(AppError::bad_request("Invalid username"));
    }
    Ok(username)
}

const STORAGE_CACHE_TTL: Duration = Duration::from_secs(30);

pub(crate) fn storage_snapshot(state: &AppState) -> Option<Value> {
    let cached = state.storage_cache.lock().clone();
    if !cached
        .as_ref()
        .is_some_and(|(at, _)| at.elapsed() < STORAGE_CACHE_TTL)
    {
        let _ = request_storage_refresh(state);
    }
    cached.map(|(_, value)| value)
}

fn request_storage_refresh(state: &AppState) -> Option<tokio::task::JoinHandle<()>> {
    if state
        .storage_refreshing
        .swap(true, std::sync::atomic::Ordering::AcqRel)
    {
        return None;
    }
    let state = state.clone();
    Some(tokio::spawn(async move {
        let _ = refresh_storage_metrics(&state).await;
        state
            .storage_refreshing
            .store(false, std::sync::atomic::Ordering::Release);
    }))
}

async fn refresh_storage_metrics(state: &AppState) -> AppResult<Value> {
    let _guard = state.storage_refresh.lock().await;
    if let Some((at, value)) = state.storage_cache.lock().as_ref()
        && at.elapsed() < STORAGE_CACHE_TTL
    {
        return Ok(value.clone());
    }
    let settings = state.settings.clone();
    #[cfg(test)]
    let injected_panic = test_hooks::take_storage_scan_failure();
    let value = tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if injected_panic {
            panic!("injected storage scan failure");
        }
        scan_storage(&settings)
    })
    .await
    .map_err(|err| {
        AppError::message(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            &err.to_string(),
        )
    })?;
    *state.storage_cache.lock() = Some((Instant::now(), value.clone()));
    Ok(value)
}

pub(crate) async fn storage_metrics(state: &AppState) -> AppResult<Value> {
    refresh_storage_metrics(state).await
}

/// Filesystem capacity and available bytes for the volume holding `root`.
/// Returns zeros on platforms without POSIX statvfs.
#[cfg_attr(unix, allow(clippy::unnecessary_cast))]
pub(crate) fn volume_stats(root: &std::path::Path) -> (u64, u64) {
    #[cfg(unix)]
    {
        if let Ok(stat) = nix::sys::statvfs::statvfs(root) {
            let fragment = stat.fragment_size() as u64;
            let total = (stat.blocks() as u64).saturating_mul(fragment);
            let available = (stat.blocks_available() as u64).saturating_mul(fragment);
            return (total, available);
        }
    }
    let _ = root;
    (0, 0)
}

fn scan_storage(settings: &crate::config::Settings) -> Value {
    let mut files = 0_u64;
    let mut bytes = 0_u64;
    for entry in walkdir::WalkDir::new(&settings.root_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|entry| {
            entry.depth() == 0
                || !(settings.is_internal_path(entry.path())
                    || is_ignored_path(&settings.root_dir, entry.path())
                    || is_sensitive_path(&settings.root_dir, entry.path()))
        })
        .filter_map(Result::ok)
    {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        files += 1;
        bytes += metadata.len();
    }
    json!({"files": files, "bytes": bytes})
}

#[cfg(test)]
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod test_hooks {
    use std::cell::Cell;

    thread_local! {
        static ACTIVITY_SUMMARY_FAILURE: Cell<bool> = const { Cell::new(false) };
        static STORAGE_SCAN_FAILURE: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn fail_activity_summary() {
        ACTIVITY_SUMMARY_FAILURE.with(|flag| flag.set(true));
    }

    pub(super) fn take_activity_summary_failure() -> bool {
        ACTIVITY_SUMMARY_FAILURE.with(|flag| flag.replace(false))
    }

    pub(super) fn fail_storage_scan() {
        STORAGE_SCAN_FAILURE.with(|flag| flag.set(true));
    }

    pub(super) fn take_storage_scan_failure() -> bool {
        STORAGE_SCAN_FAILURE.with(|flag| flag.replace(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::test_hooks;
    use crate::auth::Identity;
    use crate::config::Settings;
    #[cfg(feature = "ldap")]
    use ldapgate::Directory;

    const USERS: &str = "users:\n  Alice: rw\n  bob: r\n  \"*\": r\n";

    #[cfg(feature = "ldap")]
    const LDAP_CONFIG: &str = r#"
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
"#;

    struct Fixture {
        _dir: TempDir,
        root: PathBuf,
        users: PathBuf,
        state: AppState,
    }

    struct AuditedFixture {
        _dir: TempDir,
        users: PathBuf,
        audit: PathBuf,
        state: AppState,
    }

    struct PlainFixture {
        _dir: TempDir,
        root: PathBuf,
        state: AppState,
    }

    #[cfg(feature = "ldap")]
    struct LdapFixture {
        _dir: TempDir,
        users: PathBuf,
        ldap: PathBuf,
        state: AppState,
    }

    struct AuditFixture {
        _dir: TempDir,
        db: PathBuf,
        state: AppState,
    }

    fn base_settings(root: PathBuf) -> Settings {
        let mut settings = Settings::new(root);
        settings.trusted_auth_proxies = vec!["127.0.0.1/32".parse().unwrap()];
        settings.admin_users.insert("alice".to_string());
        settings
    }

    fn plain_fixture() -> PlainFixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = base_settings(root.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        PlainFixture {
            _dir: dir,
            root,
            state,
        }
    }

    fn users_fixture(body: &str) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, body).unwrap();
        let mut settings = base_settings(root.clone());
        settings.users_config = Some(users.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        Fixture {
            _dir: dir,
            root,
            users,
            state,
        }
    }

    fn audited_users_fixture(body: &str) -> AuditedFixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, body).unwrap();
        let audit = dir.path().join("audit.db");
        let mut settings = base_settings(root);
        settings.users_config = Some(users.clone());
        settings.audit_db = Some(audit.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        AuditedFixture {
            _dir: dir,
            users,
            audit,
            state,
        }
    }

    fn audit_fixture() -> AuditFixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let db = dir.path().join("audit.db");
        let mut settings = base_settings(root);
        settings.audit_db = Some(db.clone());
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        AuditFixture {
            _dir: dir,
            db,
            state,
        }
    }

    #[cfg(feature = "ldap")]
    fn ldap_fixture() -> LdapFixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  bob: r\n").unwrap();
        let ldap_dir = dir.path().join("ldap");
        std::fs::create_dir(&ldap_dir).unwrap();
        let ldap = ldap_dir.join("ldapgate.yaml");
        std::fs::write(&ldap, LDAP_CONFIG).unwrap();
        let mut settings = base_settings(root);
        settings.users_config = Some(users.clone());
        settings.ldap_config = Some(ldap.clone());
        settings.audit_db = Some(dir.path().join("audit.db"));
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();
        LdapFixture {
            _dir: dir,
            users,
            ldap,
            state,
        }
    }

    fn meta_for(user: &str) -> RequestMeta {
        RequestMeta::new(
            Identity {
                user: user.to_string(),
                authenticated: true,
                trusted_header: true,
                perms: crate::config::UserPerms::default(),
            },
            None,
            None,
            "test-request".to_string(),
        )
    }

    fn admin() -> RequestMeta {
        meta_for("alice")
    }

    fn anonymous() -> RequestMeta {
        RequestMeta::new(
            Identity::anonymous(),
            None,
            None,
            "test-request".to_string(),
        )
    }

    fn users_body(username: &str, read: bool, write: bool, delete: bool) -> Body {
        Body::from(
            json!({
                "username": username,
                "permissions": {"read": read, "write": write, "delete": delete},
            })
            .to_string(),
        )
    }

    fn users_body_with_original(
        username: &str,
        original: &str,
        read: bool,
        write: bool,
        delete: bool,
    ) -> Body {
        Body::from(
            json!({
                "username": username,
                "original_username": original,
                "permissions": {"read": read, "write": write, "delete": delete},
            })
            .to_string(),
        )
    }

    async fn json_body(response: Response) -> Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn text_body(response: Response) -> String {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    fn read_yaml(path: &PathBuf) -> serde_yaml::Value {
        serde_yaml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn user_names(path: &PathBuf) -> Vec<String> {
        read_yaml(path)["users"]
            .as_mapping()
            .unwrap()
            .keys()
            .map(|key| key.as_str().unwrap().to_string())
            .collect()
    }

    #[cfg(feature = "ldap")]
    fn allowed_users(path: &PathBuf) -> Vec<String> {
        read_yaml(path)["ldap"]["allowed_users"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap().to_string())
            .collect()
    }

    fn insert_event(path: &PathBuf, username: &str, method: &str, occurred_at: &str) {
        let connection = rusqlite::Connection::open(path).unwrap();
        connection
            .execute(
                "INSERT INTO audit_events
                 (occurred_at, username, method, path, details, status_code, duration_ms)
                 VALUES (?1, ?2, ?3, '/x.txt', NULL, 200, 1.0)",
                rusqlite::params![occurred_at, username, method],
            )
            .unwrap();
    }

    async fn trash_transaction(state: &AppState, name: &str) -> String {
        std::fs::write(state.settings.root_dir.join(name), name.as_bytes()).unwrap();
        let resolved = crate::paths::resolve(&state.settings, &format!("/{name}"), false).unwrap();
        state
            .trash
            .soft_delete(vec![resolved], "alice", None)
            .await
            .unwrap()
            .transaction_id
    }

    #[cfg(feature = "ldap")]
    fn use_failing_directory(state: &mut AppState) {
        let config = state.settings.embedded_ldap.clone().unwrap();
        let auth = ldapgate::AuthState::new(config, std::sync::Arc::new(FailingDirectory)).unwrap();
        std::sync::Arc::get_mut(&mut state.inner).unwrap().auth = Some(auth);
    }

    #[cfg(feature = "ldap")]
    struct FailingDirectory;

    #[cfg(feature = "ldap")]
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

    #[cfg(unix)]
    fn set_mode(path: &std::path::Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[tokio::test]
    async fn page_requires_an_admin_and_renders_the_console() {
        let fx = users_fixture(USERS);
        let error = page(State(fx.state.clone()), axum::Extension(anonymous()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let response = page(State(fx.state), axum::Extension(admin()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let html = text_body(response).await;
        assert!(html.contains("admin-root"));
        assert!(html.contains("X-wing — Admin"));
    }

    #[tokio::test]
    async fn page_reports_template_failures() {
        let fx = users_fixture(USERS);
        let mut state = fx.state;
        std::sync::Arc::get_mut(&mut state.inner).unwrap().templates =
            minijinja::Environment::empty();
        let error = page(State(state), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn upsert_clears_prior_user_revocation_for_readded_ldap_user() {
        let fx = ldap_fixture();
        let auth = fx.state.auth.clone().unwrap();
        let grant = auth.sessions().issue("bob", "").unwrap();
        let delete_resp = delete_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath("bob".to_string()),
        )
        .await
        .unwrap();
        assert_eq!(delete_resp.status(), StatusCode::OK);
        assert!(auth.sessions().verify(&grant.token, "").is_err());

        let upsert_resp = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from(
                json!({
                    "username": "bob",
                    "permissions": { "read": true, "write": false, "delete": false }
                })
                .to_string(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(upsert_resp.status(), StatusCode::OK);
        let new_grant = auth.sessions().issue("bob", "").unwrap();
        auth.sessions().verify(&new_grant.token, "").unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn users_requires_admin_and_reports_every_config_failure() {
        let fx = users_fixture(USERS);
        let error = users(State(fx.state.clone()), axum::Extension(anonymous()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let response = users(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = json_body(response).await;
        assert_eq!(payload["users"].as_array().unwrap().len(), 2);
        assert_eq!(payload["users"][0]["username"], "alice");
        assert_eq!(payload["users"][0]["permissions"]["read"], true);
        assert_eq!(payload["users"][0]["permissions"]["write"], true);
        assert_eq!(payload["users"][0]["permissions"]["delete"], false);
        assert_eq!(payload["users"][1]["username"], "bob");
        assert_eq!(payload["default"]["read"], true);
        assert_eq!(payload["default"]["write"], false);

        let plain = plain_fixture();
        let error = users(State(plain.state), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        std::fs::remove_file(&fx.users).unwrap();
        let error = users(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        std::fs::create_dir(&fx.users).unwrap();
        let error = users(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        std::fs::remove_dir(&fx.users).unwrap();
        std::fs::write(&fx.users, "users: [").unwrap();
        let error = users(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);

        std::fs::write(&fx.users, "not-users: {}").unwrap();
        let error = users(State(fx.state), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn upsert_rejects_bad_auth_bodies_and_names() {
        let fx = users_fixture(USERS);
        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(anonymous()),
            users_body("alice", true, false, false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from("{"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from("{}"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from(vec![b'x'; 64 * 1024 + 1]),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);

        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            users_body("bad/name", true, false, false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let error = upsert_user(
            State(fx.state),
            axum::Extension(admin()),
            users_body_with_original("alice", " ", true, false, false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn normalize_username_trims_and_rejects_invalid_shapes() {
        assert_eq!(normalize_username(" Alice ").unwrap(), "alice");
        assert!(normalize_username("").is_err());
        assert!(normalize_username("*").is_err());
        assert!(normalize_username(&"a".repeat(129)).is_err());
        assert!(normalize_username("bad\tname").is_err());
        assert!(normalize_username("bad/name").is_err());
    }

    #[tokio::test]
    async fn upsert_rewrites_users_and_reloads_permissions() {
        let fx = users_fixture(USERS);
        let response = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            users_body_with_original(" Alice ", "bob", true, true, true),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = json_body(response).await;
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["restart_required"], false);
        assert_eq!(payload["ldap_synced"], false);
        assert_eq!(payload["revoked_sessions"], 0);
        assert_eq!(payload["users"].as_array().unwrap().len(), 1);
        assert_eq!(payload["users"][0]["username"], "alice");
        assert_eq!(payload["users"][0]["permissions"]["read"], true);
        assert_eq!(payload["users"][0]["permissions"]["write"], true);
        assert_eq!(payload["users"][0]["permissions"]["delete"], true);
        assert_eq!(payload["default"]["read"], true);

        let names = user_names(&fx.users);
        assert!(names.contains(&"alice".to_string()));
        assert!(names.contains(&"*".to_string()));
        assert!(!names.contains(&"bob".to_string()));
        assert!(!names.contains(&"Alice".to_string()));
        assert_eq!(read_yaml(&fx.users)["users"]["alice"]["write"], true);
        assert!(fx.state.permissions.perms_for("alice").delete);
        assert!(!fx.state.permissions.perms_for("bob").write);

        let response = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            users_body_with_original("alice", "ALICE", true, false, false),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["revoked_sessions"], 0);
        assert!(!fx.state.permissions.perms_for("alice").write);

        let response = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from(json!({"username": "dave", "permissions": {"write": true}}).to_string()),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["users"][1]["username"], "dave");
        assert_eq!(payload["users"][1]["permissions"]["read"], true);
        assert_eq!(payload["users"][1]["permissions"]["write"], true);
        assert_eq!(payload["users"][1]["permissions"]["delete"], false);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn upsert_with_ldap_updates_the_allowlist_and_admin_page() {
        let fx = ldap_fixture();
        let response = page(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        let html = text_body(response).await;
        assert!(html.contains("admin-root"));

        let response = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            users_body_with_original("alice", "bob", true, true, false),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = json_body(response).await;
        assert_eq!(payload["ldap_synced"], true);
        assert_eq!(payload["revoked_sessions"], 0);
        assert_eq!(allowed_users(&fx.ldap), vec!["alice"]);
        assert_eq!(read_yaml(&fx.users)["users"]["alice"]["write"], true);
        assert!(fx.state.permissions.perms_for("alice").write);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn upsert_delete_and_prepare_report_missing_configs() {
        let fx = users_fixture(USERS);
        std::fs::remove_file(&fx.users).unwrap();
        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            users_body("alice", true, false, false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        std::fs::write(&fx.users, USERS).unwrap();
        std::fs::remove_file(&fx.users).unwrap();
        let error = delete_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath("alice".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let ldap = ldap_fixture();
        std::fs::write(&ldap.ldap, "ldap: []\n").unwrap();
        let error = delete_user(
            State(ldap.state),
            axum::Extension(admin()),
            AxumPath("bob".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn failing_directory_rejects_authentication_and_allowlist_updates() {
        let directory = FailingDirectory;
        assert!(directory.authenticate("alice", "secret").await.is_err());
        assert!(
            directory
                .replace_allowed_users(&["alice".to_string()])
                .is_err()
        );
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn upsert_rolls_back_when_permissions_cannot_reload() {
        let fx = users_fixture("users:\n  alice: r\n");
        let broken = "users:\n  alice: r\n  1: r\n";
        std::fs::write(&fx.users, broken).unwrap();
        let error = upsert_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            users_body("bob", true, true, false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(std::fs::read_to_string(&fx.users).unwrap(), broken);
        assert!(fx.state.permissions.perms_for("alice").read);
        assert!(!fx.state.permissions.perms_for("bob").read);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn upsert_reports_ldap_prepare_failures() {
        let fx = ldap_fixture();
        std::fs::write(&fx.ldap, "ldap: []\n").unwrap();
        let error = upsert_user(
            State(fx.state),
            axum::Extension(admin()),
            users_body("alice", true, false, false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(std::fs::read_to_string(&fx.users).unwrap().contains("bob"));
    }

    #[cfg(unix)]
    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn upsert_rolls_back_when_the_ldap_write_fails() {
        let fx = ldap_fixture();
        let original = std::fs::read(&fx.users).unwrap();
        let ldap_dir = fx.ldap.parent().unwrap().to_path_buf();
        set_mode(&ldap_dir, 0o500);
        let error = upsert_user(
            State(fx.state),
            axum::Extension(admin()),
            users_body("alice", true, false, false),
        )
        .await
        .unwrap_err();
        set_mode(&ldap_dir, 0o700);
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        assert_eq!(std::fs::read(&fx.users).unwrap(), original);
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn upsert_rolls_back_when_the_live_allowlist_fails() {
        let fx = ldap_fixture();
        let original_users = std::fs::read(&fx.users).unwrap();
        let original_ldap = std::fs::read(&fx.ldap).unwrap();
        let mut state = fx.state;
        use_failing_directory(&mut state);
        let error = upsert_user(
            State(state.clone()),
            axum::Extension(admin()),
            users_body("alice", true, false, false),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(std::fs::read(&fx.users).unwrap(), original_users);
        assert_eq!(std::fs::read(&fx.ldap).unwrap(), original_ldap);
        assert!(!state.permissions.perms_for("alice").read);
    }

    #[tokio::test]
    async fn delete_requires_admin_and_handles_validation_and_missing_users() {
        let fx = users_fixture(USERS);
        let error = delete_user(
            State(fx.state.clone()),
            axum::Extension(anonymous()),
            AxumPath("alice".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let error = delete_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath(" ".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let error = delete_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath("carol".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let response = delete_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath("BOB".to_string()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = json_body(response).await;
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["ldap_synced"], false);
        assert_eq!(payload["revoked_sessions"], 0);
        assert_eq!(payload["users"].as_array().unwrap().len(), 1);
        assert_eq!(payload["users"][0]["username"], "alice");
        let names = user_names(&fx.users);
        assert!(!names.contains(&"bob".to_string()));
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn delete_with_ldap_syncs_the_allowlist() {
        let fx = ldap_fixture();
        let response = delete_user(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath("bob".to_string()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = json_body(response).await;
        assert_eq!(payload["ldap_synced"], true);
        assert_eq!(payload["revoked_sessions"], 0);
        assert_eq!(allowed_users(&fx.ldap), vec!["alice"]);
        assert!(user_names(&fx.users).is_empty());
    }

    #[cfg(feature = "ldap")]
    #[tokio::test]
    async fn delete_rolls_back_when_the_live_allowlist_fails() {
        let fx = ldap_fixture();
        let original_users = std::fs::read(&fx.users).unwrap();
        let original_ldap = std::fs::read(&fx.ldap).unwrap();
        let mut state = fx.state;
        use_failing_directory(&mut state);
        let error = delete_user(
            State(state),
            axum::Extension(admin()),
            AxumPath("bob".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(std::fs::read(&fx.users).unwrap(), original_users);
        assert_eq!(std::fs::read(&fx.ldap).unwrap(), original_ldap);
    }

    #[tokio::test]
    async fn trash_endpoints_require_an_admin() {
        let fx = plain_fixture();
        let id = trash_transaction(&fx.state, "admin.txt").await;
        let error = trash(State(fx.state.clone()), axum::Extension(anonymous()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let error = restore_many(
            State(fx.state.clone()),
            axum::Extension(anonymous()),
            Body::from(json!({"transaction_ids": [id]}).to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let error = empty_trash(State(fx.state.clone()), axum::Extension(anonymous()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let error = restore_one(
            State(fx.state.clone()),
            axum::Extension(anonymous()),
            AxumPath("missing".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);
        let error = delete_one(
            State(fx.state),
            axum::Extension(anonymous()),
            AxumPath("missing".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn trash_endpoints_restore_purge_and_empty_real_transactions() {
        let fx = plain_fixture();
        let first = trash_transaction(&fx.state, "first.txt").await;
        let second = trash_transaction(&fx.state, "second.txt").await;

        let response = trash(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = json_body(response).await;
        assert_eq!(payload["count"], 2);
        assert_eq!(payload["transactions"].as_array().unwrap().len(), 2);

        let error = restore_many(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::empty(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        let error = restore_many(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from("{"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        let error = restore_many(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from(json!({"transaction_ids": 1}).to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        let error = restore_many(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from(json!({"transaction_ids": []}).to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert_eq!(error.detail_text(), "Select at least one trash transaction");
        let error = restore_many(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from(json!({"transaction_ids": ["missing"]}).to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let response = restore_many(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Body::from(json!({"transaction_ids": [second, first, first]}).to_string()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let payload = json_body(response).await;
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["restored"], 2);
        assert_eq!(payload["transactions"], 2);
        assert!(fx.root.join("first.txt").exists());
        assert!(fx.root.join("second.txt").exists());

        let error = restore_one(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath("missing".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let third = trash_transaction(&fx.state, "third.txt").await;
        let response = restore_one(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath(third),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["restored"], 1);
        assert!(fx.root.join("third.txt").exists());

        let error = delete_one(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath("missing".to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::NOT_FOUND);

        let fourth = trash_transaction(&fx.state, "fourth.txt").await;
        let response = delete_one(
            State(fx.state.clone()),
            axum::Extension(admin()),
            AxumPath(fourth),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["deleted"], 1);
        assert!(!fx.root.join("fourth.txt").exists());

        let fifth = trash_transaction(&fx.state, "fifth.txt").await;
        let sixth = trash_transaction(&fx.state, "sixth.txt").await;
        let _ = (fifth, sixth);
        let response = empty_trash(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["deleted"], 2);
        assert_eq!(payload["transactions"], 2);

        let empty = plain_fixture();
        let response = empty_trash(State(empty.state), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["deleted"], 0);
        assert_eq!(payload["transactions"], 0);

        let broken = plain_fixture();
        std::fs::write(broken.state.settings.trash_dir(), b"not a directory").unwrap();
        let error = empty_trash(State(broken.state), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn metrics_requires_admin_and_reports_users_storage_and_audit_fallbacks() {
        let plain = plain_fixture();
        let error = metrics(State(plain.state), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);

        let fx = users_fixture(USERS);
        let error = metrics(State(fx.state.clone()), axum::Extension(anonymous()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        std::fs::write(fx.root.join("data.bin"), b"abcd").unwrap();
        let response = metrics(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["configured_users"], 2);
        assert_eq!(payload["active_users"], 0);
        assert_eq!(payload["activity_events"], 0);
        assert_eq!(payload["active_window_minutes"], 5);
        assert_eq!(payload["storage"]["files"], 1);
        assert_eq!(payload["storage"]["bytes"], 4);
        assert_eq!(payload["trash"]["items"], 0);
        assert_eq!(payload["trash"]["bytes"], 0);

        let response = metrics(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        let cached = json_body(response).await;
        assert_eq!(cached["storage"]["files"], 1);

        *fx.state.storage_cache.lock() = Some((
            Instant::now() - Duration::from_secs(31),
            json!({"files": 99, "bytes": 99}),
        ));
        std::fs::write(fx.root.join("more.bin"), b"ab").unwrap();
        let response = metrics(State(fx.state), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["storage"]["files"], 2);
        assert_eq!(payload["storage"]["bytes"], 6);

        let audited = audited_users_fixture(USERS);
        insert_event(
            &audited.audit,
            "alice",
            "admin_user_upsert",
            &chrono::Utc::now().to_rfc3339(),
        );
        let response = metrics(State(audited.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["configured_users"], 2);
        assert_eq!(payload["active_users"], 1);
        assert_eq!(payload["activity_events"], 1);

        std::fs::remove_file(&audited.audit).unwrap();
        let response = metrics(State(audited.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["active_users"], 0);
        assert_eq!(payload["activity_events"], 0);

        std::fs::write(&audited.audit, b"not sqlite").unwrap();
        let response = metrics(State(audited.state), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["active_users"], 0);
        assert_eq!(payload["activity_events"], 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn metrics_storage_scan_skips_internal_ignored_sensitive_and_unreadable_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = root.join("users.yaml");
        std::fs::write(&users, "users:\n  alice: r\n").unwrap();
        let mut settings = base_settings(root.clone());
        settings.users_config = Some(users);
        settings.validate().unwrap();
        let state = AppState::new(settings).unwrap();

        std::fs::write(root.join("plain.txt"), b"abc").unwrap();
        std::fs::write(root.join(".DS_Store"), b"x").unwrap();
        std::fs::write(root.join(".env"), b"secret").unwrap();
        std::fs::create_dir(root.join("folder")).unwrap();
        std::os::unix::fs::symlink(root.join("plain.txt"), root.join("link.txt")).unwrap();

        let locked = root.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("child.txt"), b"locked").unwrap();
        set_mode(&locked, 0o400);

        let unreadable = root.join("unreadable");
        std::fs::create_dir(&unreadable).unwrap();
        set_mode(&unreadable, 0o000);

        let response = metrics(State(state), axum::Extension(admin()))
            .await
            .unwrap();
        set_mode(&locked, 0o700);
        set_mode(&unreadable, 0o700);
        let payload = json_body(response).await;
        assert_eq!(payload["configured_users"], 1);
        assert_eq!(payload["storage"]["files"], 1);
        assert_eq!(payload["storage"]["bytes"], 3);
    }

    #[tokio::test]
    async fn metrics_reports_storage_scan_failures() {
        let fx = users_fixture(USERS);
        test_hooks::fail_storage_scan();
        let error = metrics(State(fx.state), axum::Extension(admin()))
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!test_hooks::take_storage_scan_failure());
    }

    #[tokio::test]
    async fn storage_snapshot_uses_cache_and_starts_background_refresh() {
        let empty = users_fixture(USERS);
        assert!(storage_snapshot(&empty.state).is_none());

        let fx = users_fixture(USERS);
        *fx.state.storage_cache.lock() = Some((Instant::now(), json!({"files": 2, "bytes": 8})));
        let fresh = storage_snapshot(&fx.state).unwrap();
        assert_eq!(fresh["files"], 2);

        *fx.state.storage_cache.lock() = Some((
            Instant::now() - Duration::from_secs(31),
            json!({"files": 3, "bytes": 9}),
        ));
        let stale = storage_snapshot(&fx.state).unwrap();
        assert_eq!(stale["files"], 3);
    }

    #[tokio::test]
    async fn storage_refresh_is_single_flight_and_updates_the_cache() {
        let fx = users_fixture(USERS);
        std::fs::write(fx.root.join("scan.txt"), b"abc").unwrap();
        fx.state
            .storage_refreshing
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(request_storage_refresh(&fx.state).is_none());
        fx.state
            .storage_refreshing
            .store(false, std::sync::atomic::Ordering::Relaxed);

        let handle = request_storage_refresh(&fx.state).expect("refresh starts");
        handle.await.unwrap();
        let cached = storage_snapshot(&fx.state).unwrap();
        assert_eq!(cached["files"], 1);
        assert_eq!(cached["bytes"], 3);
        assert!(
            !fx.state
                .storage_refreshing
                .load(std::sync::atomic::Ordering::Relaxed)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn metrics_reports_root_readiness_and_volume_fallback() {
        let fx = users_fixture(USERS);
        let response = metrics(State(fx.state.clone()), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["system"]["healthy"], true);
        assert_eq!(payload["system"]["active_connections"], 0);
        assert!(payload["volume"]["total_bytes"].is_u64());

        std::fs::remove_dir_all(&fx.root).unwrap();
        let response = metrics(State(fx.state), axum::Extension(admin()))
            .await
            .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["system"]["healthy"], false);
        assert_eq!(payload["volume"]["total_bytes"], 0);
        assert_eq!(payload["volume"]["available_bytes"], 0);
    }

    #[tokio::test]
    async fn activity_validates_queries_and_reports_missing_and_corrupt_stores() {
        let plain = plain_fixture();
        let error = activity(
            State(plain.state.clone()),
            axum::Extension(anonymous()),
            Query(HashMap::new()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let mut query = HashMap::new();
        query.insert("scope".to_string(), "bogus".to_string());
        let error = activity(
            State(plain.state.clone()),
            axum::Extension(admin()),
            Query(query),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let mut query = HashMap::new();
        query.insert("limit".to_string(), "many".to_string());
        let error = activity(
            State(plain.state.clone()),
            axum::Extension(admin()),
            Query(query),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        let response = activity(
            State(plain.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["events"].as_array().unwrap().len(), 0);
        assert_eq!(payload["summary"]["event_count"], 0);

        let missing = audit_fixture();
        std::fs::remove_file(&missing.db).unwrap();
        let response = activity(
            State(missing.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["events"].as_array().unwrap().len(), 0);

        let fx = audit_fixture();
        let now = chrono::Utc::now().to_rfc3339();
        insert_event(&fx.db, "alice", "admin_user_upsert", &now);
        insert_event(&fx.db, "bob", "admin_user_delete", &now);
        insert_event(&fx.db, "alice", "upload", &now);

        let mut query = HashMap::new();
        query.insert("username".to_string(), "alice".to_string());
        query.insert("since".to_string(), String::new());
        query.insert("scope".to_string(), "admin".to_string());
        query.insert("limit".to_string(), "2".to_string());
        let response = activity(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Query(query),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["events"].as_array().unwrap().len(), 1);
        assert_eq!(payload["events"][0]["username"], "alice");
        assert_eq!(payload["events"][0]["method"], "admin_user_upsert");
        assert_eq!(payload["summary"]["event_count"], 2);
        assert_eq!(payload["summary"]["active_users"], 2);

        let mut query = HashMap::new();
        query.insert("username".to_string(), String::new());
        query.insert("since".to_string(), "1970-01-01T00:00:00Z".to_string());
        query.insert("scope".to_string(), "all".to_string());
        query.insert("limit".to_string(), "0".to_string());
        let response = activity(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Query(query),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["events"].as_array().unwrap().len(), 1);
        assert_eq!(payload["summary"]["event_count"], 3);
        assert_eq!(payload["summary"]["active_users"], 2);

        let response = activity(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["events"].as_array().unwrap().len(), 1);
        assert_eq!(payload["events"][0]["method"], "upload");
        assert_eq!(payload["summary"]["event_count"], 1);

        let corrupt = audit_fixture();
        std::fs::write(&corrupt.db, b"not sqlite").unwrap();
        let error = activity(
            State(corrupt.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);

        let failing_summary = audit_fixture();
        insert_event(
            &failing_summary.db,
            "alice",
            "upload",
            &chrono::Utc::now().to_rfc3339(),
        );
        test_hooks::fail_activity_summary();
        let error = activity(
            State(failing_summary.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[tokio::test]
    async fn purge_activity_validates_range_and_reports_audit_failures() {
        let plain = plain_fixture();
        let error = purge_activity(
            State(plain.state.clone()),
            axum::Extension(anonymous()),
            Query(HashMap::new()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::FORBIDDEN);

        let mut query = HashMap::new();
        query.insert("older_than_days".to_string(), "many".to_string());
        let error = purge_activity(
            State(plain.state.clone()),
            axum::Extension(admin()),
            Query(query),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);

        for value in ["0", "36501"] {
            let mut query = HashMap::new();
            query.insert("older_than_days".to_string(), value.to_string());
            let error = purge_activity(
                State(plain.state.clone()),
                axum::Extension(admin()),
                Query(query),
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);
        }

        let response = purge_activity(
            State(plain.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["deleted"], 0);
        assert_eq!(payload["older_than_days"], 90);

        let empty = audit_fixture();
        for value in ["1", "36500"] {
            let mut query = HashMap::new();
            query.insert("older_than_days".to_string(), value.to_string());
            let response = purge_activity(
                State(empty.state.clone()),
                axum::Extension(admin()),
                Query(query),
            )
            .await
            .unwrap();
            let payload = json_body(response).await;
            assert_eq!(payload["deleted"], 0);
            assert_eq!(payload["older_than_days"], value.parse::<u32>().unwrap());
        }

        let missing = audit_fixture();
        std::fs::remove_file(&missing.db).unwrap();
        let response = purge_activity(
            State(missing.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["deleted"], 0);

        let corrupt = audit_fixture();
        std::fs::write(&corrupt.db, b"not sqlite").unwrap();
        let error = purge_activity(
            State(corrupt.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);

        let fx = audit_fixture();
        insert_event(&fx.db, "alice", "upload", "2000-01-01T00:00:00Z");
        insert_event(&fx.db, "alice", "upload", &chrono::Utc::now().to_rfc3339());
        let mut query = HashMap::new();
        query.insert("older_than_days".to_string(), "1".to_string());
        let response = purge_activity(
            State(fx.state.clone()),
            axum::Extension(admin()),
            Query(query),
        )
        .await
        .unwrap();
        let payload = json_body(response).await;
        assert_eq!(payload["deleted"], 1);
        assert_eq!(payload["older_than_days"], 1);

        std::fs::write(&fx.db, b"not sqlite").unwrap();
        let error = purge_activity(
            State(fx.state),
            axum::Extension(admin()),
            Query(HashMap::new()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn users_payload_handles_non_string_keys_invalid_permissions_and_wildcards() {
        let mut entries = Mapping::new();
        entries.insert(serde_yaml::Value::Number(7.into()), {
            serde_yaml::Value::String("r".to_string())
        });
        entries.insert(
            serde_yaml::Value::String("Alice".to_string()),
            serde_yaml::Value::String("rw".to_string()),
        );
        entries.insert(
            serde_yaml::Value::String("carol".to_string()),
            serde_yaml::Value::String("bad".to_string()),
        );
        entries.insert(
            serde_yaml::Value::String("*".to_string()),
            serde_yaml::Value::String("r".to_string()),
        );
        let payload = users_payload(&entries);
        assert_eq!(payload["users"].as_array().unwrap().len(), 2);
        assert_eq!(payload["users"][0]["username"], "alice");
        assert_eq!(payload["users"][0]["permissions"]["write"], true);
        assert_eq!(payload["users"][1]["username"], "carol");
        assert_eq!(payload["users"][1]["permissions"]["read"], true);
        assert_eq!(payload["users"][1]["permissions"]["write"], false);
        assert_eq!(payload["users"][1]["permissions"]["delete"], false);
        assert_eq!(payload["default"]["read"], true);
        assert_eq!(payload["default"]["write"], false);

        let mut no_default = Mapping::new();
        no_default.insert(
            serde_yaml::Value::String("bob".to_string()),
            serde_yaml::Value::String("r".to_string()),
        );
        let payload = users_payload(&no_default);
        assert_eq!(payload["users"].as_array().unwrap().len(), 1);
        assert!(payload["default"].is_null());
    }

    #[test]
    fn now_unix_returns_the_current_epoch() {
        assert!(now_unix() >= 1_600_000_000);
    }

    #[tokio::test]
    async fn admin_writes_survive_audit_storage_failure() {
        let fx = audited_users_fixture(USERS);
        std::fs::write(&fx.audit, b"not sqlite").unwrap();
        let response = upsert_user(
            State(fx.state),
            axum::Extension(admin()),
            users_body("alice", true, false, false),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(read_yaml(&fx.users)["users"].get("alice").is_some());
    }
}
