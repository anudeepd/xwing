//! Bounded, asynchronous audit writes to SQLite plus read models for admin.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, params, types::Value as SqlValue};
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
        Self::start_with_handle(path).0
    }

    fn start_with_handle(path: PathBuf) -> (Self, Option<std::thread::JoinHandle<()>>) {
        if let Err(err) = init_db(&path) {
            let display_path = path.display().to_string();
            error!(path = %display_path, error = %err, "could not initialize audit database");
            return (Self::disabled(), None);
        }
        let (tx, mut rx) = mpsc::channel::<AuditEvent>(4096);
        let writer_path = path.clone();
        let handle = std::thread::Builder::new()
            .name("xwing-audit".to_string())
            .spawn(move || {
                let mut connection: Option<Connection> = None;
                while let Some(first) = rx.blocking_recv() {
                    let batch = collect_batch(&mut rx, first);
                    let conn = match connection.as_mut() {
                        Some(conn) => conn,
                        None => match Connection::open(&writer_path) {
                            Ok(opened) => connection.insert(opened),
                            Err(err) => {
                                error!(error = %err, "audit batch write failed");
                                continue;
                            }
                        },
                    };
                    if let Err(err) = write_batch_with(conn, &batch) {
                        error!(error = %err, "audit batch write failed");
                        connection = None;
                    }
                }
                if connection.is_none() && writer_path.is_file() {
                    connection = Connection::open(&writer_path).ok();
                }
                if let Some(conn) = connection {
                    let _ = conn.execute_batch(
                        "PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;",
                    );
                }
            })
            .expect("spawn audit writer thread");
        (
            Self {
                path: Some(path),
                tx: Some(tx),
            },
            Some(handle),
        )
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
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        #[cfg(unix)]
        let existed = parent.exists();
        let _ = std::fs::create_dir_all(parent);
        #[cfg(unix)]
        if !existed {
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

fn collect_batch(rx: &mut mpsc::Receiver<AuditEvent>, first: AuditEvent) -> Vec<AuditEvent> {
    let mut batch = vec![first];
    while batch.len() < 128 {
        match rx.try_recv() {
            Ok(event) => batch.push(event),
            Err(_) => break,
        }
    }
    batch
}

#[cfg(test)]
fn write_batch(path: &Path, events: &[AuditEvent]) -> rusqlite::Result<()> {
    let connection = Connection::open(path)?;
    write_batch_with(&connection, events)
}

fn write_batch_with(connection: &Connection, events: &[AuditEvent]) -> rusqlite::Result<()> {
    let placeholders = vec!["(?, ?, ?, ?, ?, ?, ?)"; events.len()].join(", ");
    let sql = format!(
        "INSERT INTO audit_events (occurred_at, username, method, path, details, status_code, duration_ms)
         VALUES {placeholders}"
    );
    let mut values = Vec::with_capacity(events.len() * 7);
    for event in events {
        values.push(SqlValue::Text(
            chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false),
        ));
        values.push(SqlValue::Text(event.username.clone()));
        values.push(SqlValue::Text(event.method.clone()));
        values.push(SqlValue::Text(event.path.clone()));
        values.push(
            event
                .details
                .clone()
                .map(SqlValue::Text)
                .unwrap_or(SqlValue::Null),
        );
        values.push(SqlValue::Integer(i64::from(event.status_code)));
        values.push(SqlValue::Real(event.duration_ms));
    }
    connection.execute(&sql, rusqlite::params_from_iter(values.iter()))?;
    Ok(())
}

async fn blocking<T, F>(work: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|err| err.to_string())
        .flatten()
}

fn bind_values(values: Vec<String>) -> Vec<Box<dyn rusqlite::ToSql>> {
    values
        .into_iter()
        .map(|value| Box::new(value) as Box<dyn rusqlite::ToSql>)
        .collect()
}

fn event_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "occurred_at": row.get::<_, String>(0)?,
        "username": row.get::<_, String>(1)?,
        "method": row.get::<_, String>(2)?,
        "path": row.get::<_, String>(3)?,
        "details": row.get::<_, Option<String>>(4)?,
        "status_code": row.get::<_, i64>(5)?,
        "duration_ms": row.get::<_, f64>(6)?,
    }))
}

fn user_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "username": row.get::<_, String>(0)?,
        "event_count": row.get::<_, i64>(1)?,
    }))
}

fn query_values(
    connection: &Connection,
    sql: &str,
    params: Vec<Box<dyn rusqlite::ToSql>>,
    map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<Value>,
) -> Result<Vec<Value>, String> {
    let mut statement = connection.prepare(sql).map_err(|err| err.to_string())?;
    let rows = statement
        .query_map(rusqlite::params_from_iter(params.iter()), map)
        .map_err(|err| err.to_string())?;
    let mut output = Vec::new();
    for row in rows {
        output.push(row.map_err(|err| err.to_string())?);
    }
    Ok(output)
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
    blocking(move || {
        let connection = Connection::open(path).map_err(|err| err.to_string())?;
        let (where_clause, values) =
            activity_filters(username.as_deref(), since.as_deref(), &scope);
        let sql = format!(
            "SELECT occurred_at, username, method, path, details, status_code, duration_ms
             FROM audit_events{where_clause} ORDER BY id DESC LIMIT ?{}",
            values.len() + 1
        );
        let mut params = bind_values(values);
        params.push(Box::new(limit as i64));
        let events = query_values(&connection, &sql, params, event_row)?;
        Ok(Value::Array(events))
    })
    .await
}

pub async fn summarize_events(
    path: PathBuf,
    since: Option<String>,
    scope: String,
) -> Result<Value, String> {
    blocking(move || {
        let connection = Connection::open(path).map_err(|err| err.to_string())?;
        let (where_clause, values) = activity_filters(None, since.as_deref(), &scope);
        let sql = format!(
            "SELECT username, COUNT(*) AS event_count FROM audit_events{where_clause}
             GROUP BY username ORDER BY event_count DESC, username"
        );
        let params = bind_values(values);
        let by_user = query_values(&connection, &sql, params, user_row)?;
        let event_count: i64 = by_user
            .iter()
            .map(|event| event["event_count"].as_i64().unwrap_or(0))
            .sum();
        Ok(json!({
            "event_count": event_count,
            "active_users": by_user.len() as i64,
            "by_user": by_user,
        }))
    })
    .await
}

pub async fn purge(path: PathBuf, older_than_days: u32) -> Result<usize, String> {
    blocking(move || {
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
    use std::sync::Once;

    fn init_tracing() {
        INIT.call_once(|| {
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_test_writer()
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
        });
        static INIT: Once = Once::new();
    }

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
        init_tracing();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.db");
        let (store, handle) = AuditStore::start_with_handle(path.clone());
        assert!(store.enabled());
        store.record(event("upload", "alice")).await;
        store.record(event("delete", "bob")).await;
        drop(store);
        tokio::task::spawn_blocking(move || handle.unwrap().join().unwrap())
            .await
            .unwrap();
        let events = list_events(
            path.clone(),
            ActivityQuery {
                username: Some("ALICE"),
                since: Some("1970-01-01T00:00:00Z"),
                scope: "all",
                limit: 100,
            },
        )
        .await
        .unwrap();
        assert_eq!(events.as_array().unwrap().len(), 1);
        let summary = summarize_events(
            path.clone(),
            Some("1970-01-01T00:00:00Z".to_string()),
            "all".to_string(),
        )
        .await
        .unwrap();
        assert_eq!(summary["event_count"], 2);
        assert_eq!(summary["active_users"], 2);
        let summary = summarize_events(path.clone(), None, "admin".to_string())
            .await
            .unwrap();
        assert_eq!(summary["event_count"], 0);
        let purged = purge(path, 1).await.unwrap();
        assert_eq!(purged, 0);
    }

    #[tokio::test]
    async fn batches_stop_at_the_limit_and_when_the_queue_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.db");
        init_db(&path).unwrap();
        let (tx, mut rx) = mpsc::channel(4096);
        for index in 0..200 {
            let mut item = event("upload", "alice");
            item.path = format!("/{index}");
            tx.send(item).await.unwrap();
        }
        let first = rx.recv().await.unwrap();
        let batch = collect_batch(&mut rx, first);
        assert_eq!(batch.len(), 128);
        write_batch(&path, &batch).unwrap();
        let second = rx.recv().await.unwrap();
        let batch = collect_batch(&mut rx, second);
        assert_eq!(batch.len(), 72);
        write_batch(&path, &batch).unwrap();
        let count: i64 = Connection::open(&path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 200);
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
    fn corrupt_and_unusable_database_paths_are_errors_not_panics() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.db");
        std::fs::write(&path, b"not sqlite").unwrap();
        assert!(init_db(&path).is_err());
        assert!(init_db(Path::new("")).is_ok());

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
        init_tracing();
        let dir = tempfile::tempdir().unwrap();
        let store = AuditStore::start(dir.path().to_path_buf());
        assert!(!store.enabled());
        store.record(event("upload", "alice")).await;

        let path = dir.path().join("audit.db");
        let (store, handle) = AuditStore::start_with_handle(path.clone());
        store.record(event("upload", "alice")).await;
        drop(store);
        tokio::task::spawn_blocking(move || handle.unwrap().join().unwrap())
            .await
            .unwrap();
        assert!(!path.with_file_name("audit.db-wal").exists());
        assert!(!path.with_file_name("audit.db-shm").exists());

        let idle_path = dir.path().join("idle.db");
        let (idle_store, idle_handle) = AuditStore::start_with_handle(idle_path.clone());
        drop(idle_store);
        tokio::task::spawn_blocking(move || idle_handle.unwrap().join().unwrap())
            .await
            .unwrap();
        assert!(!idle_path.with_file_name("idle.db-wal").exists());
        assert!(!idle_path.with_file_name("idle.db-shm").exists());

        let path = dir.path().join("broken.db");
        let (store, handle) = AuditStore::start_with_handle(path.clone());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        store.record(event("upload", "alice")).await;
        drop(store);
        tokio::task::spawn_blocking(move || handle.unwrap().join().unwrap())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_closed_receiver_drops_events() {
        init_tracing();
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
    async fn query_helpers_cover_empty_results_and_query_failures() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.db");
        init_db(&path).unwrap();
        let events = list_events(
            path.clone(),
            ActivityQuery {
                username: None,
                since: None,
                scope: "all",
                limit: 10,
            },
        )
        .await
        .unwrap();
        assert!(events.as_array().unwrap().is_empty());
        let summary = summarize_events(path.clone(), None, "all".to_string())
            .await
            .unwrap();
        assert_eq!(summary["event_count"], 0);
        assert_eq!(summary["active_users"], 0);
        assert_eq!(purge(path.clone(), 1).await.unwrap(), 0);

        let connection = Connection::open(&path).unwrap();
        let bind_error = query_values(
            &connection,
            "SELECT occurred_at FROM audit_events WHERE occurred_at = ?1",
            Vec::new(),
            user_row,
        );
        assert!(bind_error.is_err());

        let missing = dir.path().join("missing.db");
        Connection::open(&missing).unwrap();
        assert!(
            list_events(
                missing.clone(),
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
            summarize_events(missing.clone(), None, "all".to_string())
                .await
                .is_err()
        );
        assert!(purge(missing.clone(), 1).await.is_err());
        assert!(write_batch(&missing, &[event("upload", "alice")]).is_err());
        assert!(write_batch(dir.path(), &[event("upload", "alice")]).is_err());
    }

    #[tokio::test]
    async fn malformed_rows_and_empty_filters_are_covered() {
        let (all, _) = activity_filters(Some(""), Some(""), "all");
        assert!(!all.contains("username"));
        assert!(!all.contains("occurred_at"));

        for row in [
            "(NULL, 'alice', 'upload', '/x', NULL, 200, 1.0)",
            "('now', NULL, 'upload', '/x', NULL, 200, 1.0)",
            "('now', 'alice', 5, '/x', NULL, 200, 1.0)",
            "('now', 'alice', 'upload', NULL, NULL, 200, 1.0)",
            "('now', 'alice', 'upload', '/x', 5, 200, 1.0)",
            "('now', 'alice', 'upload', '/x', NULL, 'x', 1.0)",
            "('now', 'alice', 'upload', '/x', NULL, 200, 'x')",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("audit.db");
            let connection = Connection::open(&path).unwrap();
            connection
                .execute_batch(&format!(
                    "CREATE TABLE audit_events (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        occurred_at, username, method, path, details, status_code, duration_ms
                    );
                    INSERT INTO audit_events
                        (occurred_at, username, method, path, details, status_code, duration_ms)
                    VALUES {row};"
                ))
                .unwrap();
            drop(connection);
            assert!(
                list_events(
                    path,
                    ActivityQuery {
                        username: None,
                        since: None,
                        scope: "all",
                        limit: 1,
                    },
                )
                .await
                .is_err(),
                "row {row} should fail"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE audit_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    occurred_at TEXT, username TEXT, method TEXT, path TEXT,
                    details TEXT, status_code INTEGER, duration_ms REAL
                );
                INSERT INTO audit_events
                    (occurred_at, username, method, path, details, status_code, duration_ms)
                VALUES ('now', NULL, 'upload', '/x', NULL, 200, 1.0);",
            )
            .unwrap();
        drop(connection);
        assert!(
            summarize_events(path, None, "all".to_string())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn blocking_join_errors_are_reported() {
        assert!(init_db(Path::new(".")).is_err());
        let result: Result<Value, String> = blocking(|| panic!("audit task panicked")).await;
        assert!(result.is_err());
    }
}
