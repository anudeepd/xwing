//! Bounded, asynchronous audit writes to SQLite plus read models for admin.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tracing::{error, warn};

const NOISE_METHODS: &[&str] = &["GET", "HEAD", "OPTIONS", "PROPFIND"];

#[derive(Clone, Debug)]
pub struct AuditStore {
    path: Option<PathBuf>,
    tx: Option<mpsc::Sender<AuditEvent>>,
}

#[derive(Clone, Debug)]
pub struct AuditEvent {
    pub username: String,
    pub method: String,
    pub path: String,
    pub details: Option<String>,
    pub status_code: u16,
    pub duration_ms: f64,
}

impl AuditStore {
    pub fn disabled() -> Self {
        Self {
            path: None,
            tx: None,
        }
    }

    pub fn start(path: PathBuf) -> Self {
        if let Err(err) = init_db(&path) {
            error!(path = %path.display(), error = %err, "could not initialize audit database");
            return Self::disabled();
        }
        let (tx, mut rx) = mpsc::channel::<AuditEvent>(4096);
        let writer_path = path.clone();
        tokio::spawn(async move {
            while let Some(first) = rx.recv().await {
                let mut batch = vec![first];
                while batch.len() < 128 {
                    match rx.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(_) => break,
                    }
                }
                if let Err(err) = write_batch(&writer_path, &batch) {
                    error!(error = %err, "audit batch write failed");
                }
            }
        });
        Self {
            path: Some(path),
            tx: Some(tx),
        }
    }

    pub fn enabled(&self) -> bool {
        self.path.is_some()
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub async fn record(&self, event: AuditEvent) {
        let Some(tx) = &self.tx else {
            return;
        };
        if let Err(err) = tx.send(event).await {
            warn!(error = %err, "audit event dropped");
        }
    }
}

pub fn init_db(path: &Path) -> rusqlite::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let connection = Connection::open(path)?;
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS audit_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            occurred_at TEXT NOT NULL,
            username TEXT NOT NULL,
            method TEXT NOT NULL,
            path TEXT NOT NULL,
            details TEXT,
            status_code INTEGER NOT NULL,
            duration_ms REAL NOT NULL
        );
        CREATE INDEX IF NOT EXISTS audit_events_occurred ON audit_events(occurred_at);
        CREATE INDEX IF NOT EXISTS audit_events_method ON audit_events(method);
        PRAGMA journal_mode=WAL;
        PRAGMA synchronous=NORMAL;",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn write_batch(path: &Path, events: &[AuditEvent]) -> rusqlite::Result<()> {
    let mut connection = Connection::open(path)?;
    let transaction = connection.transaction()?;
    {
        let mut statement = transaction.prepare(
            "INSERT INTO audit_events (occurred_at, username, method, path, details, status_code, duration_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for event in events {
            statement.execute(params![
                chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false),
                event.username,
                event.method,
                event.path,
                event.details,
                event.status_code,
                event.duration_ms,
            ])?;
        }
    }
    transaction.commit()
}

pub struct ActivityQuery<'a> {
    pub username: Option<&'a str>,
    pub since: Option<&'a str>,
    pub scope: &'a str,
    pub limit: usize,
}

pub async fn list_events(path: PathBuf, query: ActivityQuery<'_>) -> Result<Value, String> {
    let username = query.username.map(str::to_string);
    let since = query.since.map(str::to_string);
    let scope = query.scope.to_string();
    let limit = query.limit;
    tokio::task::spawn_blocking(move || {
        let connection = Connection::open(path).map_err(|err| err.to_string())?;
        let (where_clause, values) =
            activity_filters(username.as_deref(), since.as_deref(), &scope);
        let sql = format!(
            "SELECT occurred_at, username, method, path, details, status_code, duration_ms
             FROM audit_events{where_clause} ORDER BY id DESC LIMIT ?{}",
            values.len() + 1
        );
        let mut statement = connection.prepare(&sql).map_err(|err| err.to_string())?;
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = values
            .into_iter()
            .map(|value| Box::new(value) as Box<dyn rusqlite::ToSql>)
            .collect();
        params.push(Box::new(limit as i64));
        let rows = statement
            .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok(json!({
                    "occurred_at": row.get::<_, String>(0)?,
                    "username": row.get::<_, String>(1)?,
                    "method": row.get::<_, String>(2)?,
                    "path": row.get::<_, String>(3)?,
                    "details": row.get::<_, Option<String>>(4)?,
                    "status_code": row.get::<_, i64>(5)?,
                    "duration_ms": row.get::<_, f64>(6)?,
                }))
            })
            .map_err(|err| err.to_string())?;
        let mut events = Vec::new();
        for row in rows {
            events.push(row.map_err(|err| err.to_string())?);
        }
        Ok(Value::Array(events))
    })
    .await
    .map_err(|err| err.to_string())?
}

pub async fn summarize_events(
    path: PathBuf,
    since: Option<String>,
    scope: String,
) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let connection = Connection::open(path).map_err(|err| err.to_string())?;
        let (where_clause, values) = activity_filters(None, since.as_deref(), &scope);
        let sql =
            format!("SELECT COUNT(*), COUNT(DISTINCT username) FROM audit_events{where_clause}");
        let params: Vec<Box<dyn rusqlite::ToSql>> = values
            .into_iter()
            .map(|value| Box::new(value) as Box<dyn rusqlite::ToSql>)
            .collect();
        let (count, users): (i64, i64) = connection
            .query_row(&sql, rusqlite::params_from_iter(params.iter()), |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .map_err(|err| err.to_string())?;
        let sql = format!(
            "SELECT username, COUNT(*) AS event_count FROM audit_events{where_clause}
             GROUP BY username ORDER BY event_count DESC, username"
        );
        let mut statement = connection.prepare(&sql).map_err(|err| err.to_string())?;
        let rows = statement
            .query_map(rusqlite::params_from_iter(params.iter()), |row| {
                Ok(json!({
                    "username": row.get::<_, String>(0)?,
                    "event_count": row.get::<_, i64>(1)?,
                }))
            })
            .map_err(|err| err.to_string())?;
        let mut by_user = Vec::new();
        for row in rows {
            by_user.push(row.map_err(|err| err.to_string())?);
        }
        Ok(json!({
            "event_count": count,
            "active_users": users,
            "by_user": by_user,
        }))
    })
    .await
    .map_err(|err| err.to_string())?
}

pub async fn purge(path: PathBuf, older_than_days: u32) -> Result<usize, String> {
    tokio::task::spawn_blocking(move || {
        let connection = Connection::open(path).map_err(|err| err.to_string())?;
        let cutoff = chrono::Utc::now() - chrono::Duration::days(i64::from(older_than_days));
        connection
            .execute(
                "DELETE FROM audit_events WHERE occurred_at < ?1",
                params![cutoff.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)],
            )
            .map_err(|err| err.to_string())
    })
    .await
    .map_err(|err| err.to_string())?
}

fn activity_filters(
    username: Option<&str>,
    since: Option<&str>,
    scope: &str,
) -> (String, Vec<String>) {
    let mut clauses = vec![format!(
        "method NOT IN ({})",
        NOISE_METHODS
            .iter()
            .map(|method| format!("'{method}'"))
            .collect::<Vec<_>>()
            .join(", ")
    )];
    let mut values = Vec::new();
    match scope {
        "file" => clauses.push("method NOT LIKE 'admin_%'".to_string()),
        "admin" => clauses.push("method LIKE 'admin_%'".to_string()),
        _ => {}
    }
    if let Some(username) = username.filter(|value| !value.is_empty()) {
        clauses.push(format!("username = ?{} COLLATE NOCASE", values.len() + 1));
        values.push(username.to_string());
    }
    if let Some(since) = since.filter(|value| !value.is_empty()) {
        clauses.push(format!("occurred_at >= ?{}", values.len() + 1));
        values.push(since.to_string());
    }
    (format!(" WHERE {}", clauses.join(" AND ")), values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writes_and_reads_events() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.db");
        init_db(&path).unwrap();
        write_batch(
            &path,
            &[AuditEvent {
                username: "alice".to_string(),
                method: "upload".to_string(),
                path: "/a.txt".to_string(),
                details: None,
                status_code: 204,
                duration_ms: 1.5,
            }],
        )
        .unwrap();
        let events = list_events(
            path.clone(),
            ActivityQuery {
                username: None,
                since: None,
                scope: "file",
                limit: 10,
            },
        )
        .await
        .unwrap();
        assert_eq!(events.as_array().unwrap().len(), 1);
        let summary = summarize_events(path, None, "file".to_string())
            .await
            .unwrap();
        assert_eq!(summary["event_count"], 1);
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    fn event(method: &str, user: &str) -> AuditEvent {
        AuditEvent {
            username: user.to_string(),
            method: method.to_string(),
            path: "/x".to_string(),
            details: None,
            status_code: 200,
            duration_ms: 1.0,
        }
    }

    #[tokio::test]
    async fn disabled_store_accepts_events_without_writing() {
        let store = AuditStore::disabled();
        assert!(!store.enabled());
        assert!(store.path().is_none());
        store.record(event("upload", "alice")).await;
    }

    #[tokio::test]
    async fn start_writes_and_reads_batches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.db");
        let store = AuditStore::start(path.clone());
        assert!(store.enabled());
        store.record(event("upload", "alice")).await;
        store.record(event("delete", "bob")).await;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let events = list_events(
            path.clone(),
            ActivityQuery {
                username: Some("ALICE"),
                since: None,
                scope: "all",
                limit: 100,
            },
        )
        .await
        .unwrap();
        assert_eq!(events.as_array().unwrap().len(), 1);
        let summary = summarize_events(path.clone(), None, "admin".to_string())
            .await
            .unwrap();
        assert_eq!(summary["event_count"], 0);
        let purged = purge(path, 1).await.unwrap();
        assert_eq!(purged, 0);
    }

    #[test]
    fn filters_cover_scopes_and_parameters() {
        let (all, values) = activity_filters(None, None, "all");
        assert!(all.contains("GET"));
        assert!(values.is_empty());
        let (file, _) = activity_filters(Some("alice"), Some("2026-01-01"), "file");
        assert!(file.contains("admin_%"));
        assert!(file.contains("username"));
        assert!(file.contains("occurred_at"));
        let (admin, _) = activity_filters(None, None, "admin");
        assert!(admin.contains("LIKE 'admin_%"));
    }

    #[test]
    fn corrupt_database_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.db");
        std::fs::write(&path, b"not sqlite").unwrap();
        assert!(
            Connection::open(&path)
                .and_then(
                    |conn| conn.query_row("SELECT COUNT(*) FROM audit_events", [], |row| row
                        .get::<_, i64>(0))
                )
                .is_err()
        );
        let valid = dir.path().join("valid.db");
        init_db(&valid).unwrap();
        let count: i64 = Connection::open(&valid)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[tokio::test]
    async fn start_failure_and_write_failure_are_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let store = AuditStore::start(dir.path().to_path_buf());
        assert!(!store.enabled());
        store.record(event("upload", "alice")).await;

        let path = dir.path().join("audit.db");
        let store = AuditStore::start(path.clone());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        store.record(event("upload", "alice")).await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    #[tokio::test]
    async fn a_closed_receiver_drops_events() {
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let store = AuditStore {
            path: Some(std::path::PathBuf::from("/tmp/audit.db")),
            tx: Some(tx),
        };
        store.record(event("upload", "alice")).await;
    }

    #[tokio::test]
    async fn read_errors_are_returned_for_each_query() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        assert!(
            list_events(
                path.clone(),
                ActivityQuery {
                    username: None,
                    since: None,
                    scope: "all",
                    limit: 1,
                },
            )
            .await
            .is_err()
        );
        assert!(
            summarize_events(path.clone(), None, "all".to_string())
                .await
                .is_err()
        );
        assert!(purge(path, 1).await.is_err());
    }

    #[tokio::test]
    async fn malformed_rows_and_empty_filters_are_covered() {
        let (all, _) = activity_filters(Some(""), Some(""), "all");
        assert!(!all.contains("username"));
        assert!(!all.contains("occurred_at"));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE audit_events (
                    occurred_at TEXT, username TEXT, method TEXT, path TEXT,
                    details TEXT, status_code INTEGER, duration_ms REAL
                );
                INSERT INTO audit_events VALUES ('now', NULL, 'upload', '/x', NULL, 200, 1.0);",
            )
            .unwrap();
        drop(connection);
        assert!(
            list_events(
                path.clone(),
                ActivityQuery {
                    username: None,
                    since: None,
                    scope: "all",
                    limit: 1,
                },
            )
            .await
            .is_err()
        );
        assert!(
            summarize_events(path, None, "all".to_string())
                .await
                .is_err()
        );
    }
}
