//! Admin console page and JSON API.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    // The Rust admin API edits users.yaml only. It does not rewrite
    // ldap.allowed_users, so the bundle must not claim live LDAP sync.
    let html = crate::templates::render_admin(
        &state.templates,
        &meta.identity.user,
        false,
        state.settings.auth_idle_timeout,
    )?;
    Ok(Html(html).into_response())
}

pub async fn users(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    let document = read_users_document(&state)?;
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
    let mut document = read_users_document(&state)?;
    let keys: Vec<serde_yaml::Value> = document
        .entries
        .keys()
        .filter(|key| {
            key.as_str()
                .map(|value| value.to_lowercase() == username || value.to_lowercase() == original)
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    for key in keys {
        document.entries.remove(&key);
    }
    document.entries.insert(
        serde_yaml::Value::String(username.clone()),
        perms_value(payload.permissions.into()),
    );
    document.write()?;
    state.permissions.replace(&document.path)?;
    let revoked_sessions = if original != username {
        state
            .auth
            .as_ref()
            .map_or(0, |auth| auth.sessions().revoke_user(&original))
    } else {
        0
    };
    semantic_audit(
        &state,
        &meta,
        "admin_user_upsert",
        "/api/admin/users",
        Some(json!({
            "username": username,
            "ldap_synced": false,
            "revoked_sessions": revoked_sessions,
        })),
        200,
    )
    .await;
    let mut response = users_payload(&document.entries);
    let map = response.as_object_mut().expect("object");
    map.insert("ok".to_string(), json!(true));
    map.insert("restart_required".to_string(), json!(false));
    map.insert("revoked_sessions".to_string(), json!(revoked_sessions));
    let _ = actor;
    Ok(Json(response).into_response())
}

pub async fn delete_user(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
    AxumPath(username): AxumPath<String>,
) -> Result<Response, AppError> {
    let _actor = admin_identity(&state, &meta)?;
    let username = normalize_username(&username)?;
    let mut document = read_users_document(&state)?;
    let Some(key) = document
        .entries
        .keys()
        .find(|key| {
            key.as_str()
                .map(|value| value.to_lowercase() == username)
                .unwrap_or(false)
        })
        .cloned()
    else {
        return Err(AppError::not_found("User not found"));
    };
    document.entries.remove(&key);
    document.write()?;
    state.permissions.replace(&document.path)?;
    let revoked_sessions = state
        .auth
        .as_ref()
        .map_or(0, |auth| auth.sessions().revoke_user(&username));
    semantic_audit(
        &state,
        &meta,
        "admin_user_delete",
        &format!("/api/admin/users/{username}"),
        Some(json!({
            "username": username,
            "ldap_synced": false,
            "revoked_sessions": revoked_sessions,
        })),
        200,
    )
    .await;
    let mut response = users_payload(&document.entries);
    let map = response.as_object_mut().expect("object");
    map.insert("ok".to_string(), json!(true));
    map.insert("restart_required".to_string(), json!(false));
    map.insert("revoked_sessions".to_string(), json!(revoked_sessions));
    Ok(Json(response).into_response())
}

pub async fn trash(
    State(state): State<AppState>,
    axum::Extension(meta): axum::Extension<RequestMeta>,
) -> Result<Response, AppError> {
    auth::admin_identity(&meta.identity, &state.settings)?;
    Ok(Json(state.trash.payload()).into_response())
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
    let document = read_users_document(&state)?;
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
    let trash = state.trash.payload();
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
    let summary = crate::audit::summarize_events(path.to_path_buf(), since, scope)
        .await
        .map_err(|err| AppError::message(axum::http::StatusCode::INTERNAL_SERVER_ERROR, &err))?;
    Ok(Json(json!({"events": events, "summary": summary})).into_response())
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
    fn write(&self) -> AppResult<()> {
        let mut root = self.document.clone();
        let Some(map) = root.as_mapping_mut() else {
            return Err(AppError::message(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Users config has invalid structure",
            ));
        };
        map.insert(
            serde_yaml::Value::String("users".to_string()),
            serde_yaml::Value::Mapping(self.entries.clone()),
        );
        let text = serde_yaml::to_string(&root).map_err(|err| {
            AppError::message(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                &format!("Could not save users config: {err}"),
            )
        })?;
        let temp = self.path.with_file_name(format!(
            ".{}.{}.tmp",
            self.path.file_name().unwrap_or_default().to_string_lossy(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&temp, text)
            .map_err(|err| AppError::from_io(&err, "Could not save users config"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
        }
        let result = std::fs::rename(&temp, &self.path)
            .map_err(|err| AppError::from_io(&err, "Could not save users config"));
        if result.is_ok() {
            crate::fsutil::fsync_dir(self.path.parent().unwrap_or_else(|| Path::new(".")));
        }
        let _ = std::fs::remove_file(&temp);
        result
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

async fn storage_metrics(state: &AppState) -> AppResult<Value> {
    if let Some((at, value)) = state.storage_cache.lock().as_ref()
        && at.elapsed() < Duration::from_secs(30)
    {
        return Ok(value.clone());
    }
    let settings = state.settings.clone();
    let value = tokio::task::spawn_blocking(move || scan_storage(&settings))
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

fn scan_storage(settings: &crate::config::Settings) -> Value {
    let mut files = 0_u64;
    let mut bytes = 0_u64;
    for entry in walkdir::WalkDir::new(&settings.root_dir)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
    {
        let path = entry.path();
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        if settings.is_internal_path(path)
            || is_ignored_path(&settings.root_dir, path)
            || is_sensitive_path(&settings.root_dir, path)
        {
            continue;
        }
        files += 1;
        bytes += metadata.len();
    }
    json!({"files": files, "bytes": bytes})
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[allow(dead_code)]
fn unused_path(_: &Path) {}
