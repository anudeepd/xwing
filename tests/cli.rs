#![cfg_attr(windows, allow(dead_code))]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::ExitStatus;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use xwing::audit::{AuditEvent, AuditStore, init_db};
use xwing::config::Settings;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_xwing")
}

struct Server {
    child: Child,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn spawn(command: &mut Command, log: &Path) -> Self {
        let child = command.spawn().unwrap();
        let mut server = Self { child };
        server.wait_until_listening(log);
        server
    }

    fn wait_until_listening(&mut self, log: &Path) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(text) = std::fs::read_to_string(log)
                && text.contains("X-wing listening")
            {
                return;
            }
            if let Some(status) = self.child.try_wait().unwrap() {
                panic!("xwing exited before listening: {status:?}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("xwing did not start");
    }

    #[cfg(unix)]
    fn signal(mut self, signal: &str) -> ExitStatus {
        let status = Command::new("kill")
            .args([signal, &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                panic!("xwing did not exit after {signal}");
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn users_config(dir: &Path) -> PathBuf {
    let path = dir.join("users.yaml");
    std::fs::write(&path, "users:\n  alice: rwd\n").unwrap();
    path
}

#[cfg(feature = "ldap")]
fn ldap_config(dir: &Path) -> PathBuf {
    let path = dir.join("ldap.yaml");
    std::fs::write(
        &path,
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
    path
}

#[test]
fn help_version_and_audit_commands() {
    for args in [
        vec!["--version"],
        vec!["--help"],
        vec!["serve", "--help"],
        vec!["audit", "--help"],
        vec!["audit", "purge", "--help"],
    ] {
        let output = Command::new(bin()).args(args).output().unwrap();
        assert!(output.status.success());
        assert!(!output.stdout.is_empty() || !output.stderr.is_empty());
    }
}

#[tokio::test]
async fn audit_cli_reads_and_purges_the_shared_schema() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("audit.db");
    init_db(&db).unwrap();
    let store = AuditStore::start(db.clone());
    for (username, details) in [("alice", Some("{\"bytes\":1}")), ("bob", None)] {
        store
            .record(AuditEvent {
                username: username.to_string(),
                method: "upload".to_string(),
                path: "/a.txt".to_string(),
                details: details.map(str::to_string),
                status_code: 204,
                duration_ms: 1.0,
            })
            .await;
    }
    for _ in 0..100 {
        let page = xwing::audit::list_events(
            db.clone(),
            xwing::audit::ActivityQuery {
                username: None,
                since: None,
                scope: "all",
                limit: 10,
            },
        )
        .await
        .unwrap();
        if page.as_array().is_some_and(|rows| rows.len() >= 2) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(store);
    let output = Command::new(bin())
        .args(["audit", "--audit-db"])
        .arg(&db)
        .args(["--user", "alice", "--limit", "2"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("alice"));
    assert!(text.contains("/a.txt"));
    assert!(text.contains("bytes"));

    let output = Command::new(bin())
        .args(["audit", "purge", "--audit-db"])
        .arg(&db)
        .args(["--older-than", "1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Purged"));
}

#[test]
fn audit_resolves_database_paths_from_environment_and_home() {
    let dir = tempfile::tempdir().unwrap();

    let env_db = dir.path().join("env.db");
    let output = Command::new(bin())
        .arg("audit")
        .env("XWING_AUDIT_DB", &env_db)
        .env_remove("XDG_DATA_HOME")
        .env_remove("HOME")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(env_db.exists());

    let xdg = dir.path().join("xdg");
    let output = Command::new(bin())
        .arg("audit")
        .env_remove("XWING_AUDIT_DB")
        .env("XDG_DATA_HOME", &xdg)
        .env_remove("HOME")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(xdg.join("xwing/audit.db").exists());

    let home = dir.path().join("home");
    let output = Command::new(bin())
        .arg("audit")
        .env_remove("XWING_AUDIT_DB")
        .env_remove("XDG_DATA_HOME")
        .env_remove("LOCALAPPDATA")
        .env("HOME", &home)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(home.join(".local/share/xwing/audit.db").exists());

    let cwd = dir.path().join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let output = Command::new(bin())
        .arg("audit")
        .current_dir(&cwd)
        .env_remove("XWING_AUDIT_DB")
        .env_remove("XDG_DATA_HOME")
        .env_remove("HOME")
        .env_remove("USERPROFILE")
        .env_remove("LOCALAPPDATA")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(cwd.join(".local/share/xwing/audit.db").exists());
}

#[test]
fn audit_reports_database_and_query_failures() {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"file").unwrap();
    let bad = blocker.join("audit.db");
    for args in [
        vec!["audit".to_string()],
        vec!["audit".to_string(), "purge".to_string()],
    ] {
        let output = Command::new(bin())
            .args(args)
            .args(["--audit-db"])
            .arg(&bad)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{output:?}");
    }

    let purge_db = dir.path().join("purge.db");
    init_db(&purge_db).unwrap();
    rusqlite::Connection::open(&purge_db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER deny_delete BEFORE DELETE ON audit_events
             BEGIN SELECT RAISE(ABORT, 'denied'); END;
             INSERT INTO audit_events
             (occurred_at, username, method, path, details, status_code, duration_ms)
             VALUES ('2000-01-01T00:00:00Z', 'alice', 'upload', '/a', NULL, 204, 1.0);",
        )
        .unwrap();
    let output = Command::new(bin())
        .args(["audit", "purge", "--audit-db"])
        .arg(&purge_db)
        .args(["--older-than", "0"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");

    let list_db = dir.path().join("list.db");
    init_db(&list_db).unwrap();
    rusqlite::Connection::open(&list_db)
        .unwrap()
        .execute(
            "INSERT INTO audit_events
             (occurred_at, username, method, path, details, status_code, duration_ms)
             VALUES (x'00', 'alice', 'upload', '/a', NULL, 204, 1.0)",
            [],
        )
        .unwrap();
    let output = Command::new(bin())
        .args(["audit", "--audit-db"])
        .arg(&list_db)
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
}

#[test]
fn invalid_serve_configuration_fails_loudly() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let bad_users = dir.path().join("bad-users.yaml");
    std::fs::write(&bad_users, "users:\n  alice: x\n").unwrap();
    let bad_ldap = dir.path().join("bad-ldap.yaml");
    std::fs::write(&bad_ldap, "ldap: []\n").unwrap();
    let ca = dir.path().join("garbage.pem");
    std::fs::write(
        &ca,
        "-----BEGIN CERTIFICATE-----\nnot-base64\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    let broken_ldap = dir.path().join("broken-ldap.yaml");
    std::fs::write(
        &broken_ldap,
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
    let mut cases = vec![
        vec![
            "serve",
            "--root",
            "/definitely/not/a/directory",
            "--no-open",
        ],
        vec![
            "serve",
            "--root",
            root.to_str().unwrap(),
            "--no-open",
            "--trusted-auth-proxy",
            "not-an-ip",
        ],
        vec![
            "serve",
            "--root",
            root.to_str().unwrap(),
            "--no-open",
            "--require-auth",
        ],
    ];
    for extra in [
        vec!["--users-config", bad_users.to_str().unwrap()],
        vec!["--ldap-config", bad_ldap.to_str().unwrap()],
        vec!["--ldap-config", broken_ldap.to_str().unwrap()],
    ] {
        let mut args = vec!["serve", "--root", root.to_str().unwrap(), "--no-open"];
        args.extend(extra);
        cases.push(args);
    }
    for args in cases {
        let output = Command::new(bin()).args(args).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
    }
}

#[test]
fn serve_reports_a_conflicting_listener() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let output = Command::new(bin())
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port"])
        .arg(port.to_string())
        .args(["--no-open"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("could not bind"), "{text}");
}

#[cfg(unix)]
#[test]
fn serve_accepts_the_full_flag_set_and_exits_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let log = dir.path().join("xwing.log");
    let mut command = Command::new(bin());
    command
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .args(["--no-open", "--max-upload-gb", "1", "--max-chunk-mb", "1"])
        .args(["--upload-concurrency", "4", "--max-chunks", "10"])
        .args(["--session-ttl-minutes", "1"])
        .args(["--admin-user", "alice", "--admin-user", " "])
        .args(["--user-header", "X-User"])
        .args(["--trusted-auth-proxy", "127.0.0.1/32"])
        .args(["--auth-idle-timeout", "60"])
        .args(["--users-config"])
        .arg(users_config(dir.path()))
        .args(["--audit-db"])
        .arg(dir.path().join("audit.db"))
        .args(["--log-file"])
        .arg(&log)
        .args(["--reload"]);
    let status = Server::spawn(&mut command, &log).signal("-TERM");
    assert!(status.success(), "{status:?}");
    assert!(log.exists());
}

#[cfg(unix)]
#[test]
fn serve_requires_auth_with_a_trusted_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let log = dir.path().join("xwing.log");
    let mut command = Command::new(bin());
    command
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .args(["--no-open", "--require-auth"])
        .args(["--trusted-auth-proxy", "127.0.0.1/32"])
        .args(["--audit-db"])
        .arg(dir.path().join("audit.db"))
        .args(["--log-file"])
        .arg(&log);
    let status = Server::spawn(&mut command, &log).signal("-TERM");
    assert!(status.success(), "{status:?}");
}

#[cfg(feature = "ldap")]
#[cfg(unix)]
#[test]
fn ldap_config_runs_in_process_without_a_trusted_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let log = dir.path().join("xwing.log");
    let mut command = Command::new(bin());
    command
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .args(["--no-open", "--require-auth", "--ldap-config"])
        .arg(ldap_config(dir.path()))
        .args(["--audit-db"])
        .arg(dir.path().join("audit.db"))
        .args(["--log-file"])
        .arg(&log);
    let status = Server::spawn(&mut command, &log).signal("-TERM");
    assert!(status.success(), "{status:?}");
}

#[cfg(feature = "ldap")]
#[cfg(unix)]
#[test]
fn ldap_config_can_come_from_the_environment() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let log = dir.path().join("xwing.log");
    let mut command = Command::new(bin());
    command
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port", "0"])
        .args(["--no-open", "--audit-db"])
        .arg(dir.path().join("audit.db"))
        .args(["--log-file"])
        .arg(&log)
        .env("XWING_LDAP_CONFIG", ldap_config(dir.path()));
    let status = Server::spawn(&mut command, &log).signal("-TERM");
    assert!(status.success(), "{status:?}");
}

#[cfg(unix)]
#[test]
fn serve_opens_browser_and_handles_default_and_ipv6_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let cwd = dir.path().join("cwd");
    std::fs::create_dir(&cwd).unwrap();
    let log = cwd.join("logs/xwing.log");
    let mut command = Command::new(bin());
    command
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "::1", "--port", "0", "--log-file", "logs/.."])
        .args(["--audit-db"])
        .arg(dir.path().join("audit.db"))
        .current_dir(&cwd)
        .env("PATH", "");
    let server = Server::spawn(&mut command, &log);
    std::thread::sleep(Duration::from_millis(1700));
    let status = server.signal("-TERM");
    assert!(status.success(), "{status:?}");
    assert!(log.exists());
}

#[cfg(unix)]
#[test]
fn serve_explicit_open_and_bracketed_ipv6_host_handles_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let log = dir.path().join("xwing.log");
    let mut command = Command::new(bin());
    command
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "[::1]", "--port", "0", "--open"])
        .args(["--audit-db"])
        .arg(dir.path().join("audit.db"))
        .args(["--log-file"])
        .arg(&log)
        .env("PATH", "");
    let server = Server::spawn(&mut command, &log);
    std::thread::sleep(Duration::from_millis(1700));
    let status = server.signal("-INT");
    assert!(status.success(), "{status:?}");
}

#[test]
fn settings_can_be_built_without_the_cli() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::new(dir.path().to_path_buf());
    settings.validate().unwrap();
    assert_eq!(settings.listen_port, 8989);
}

fn test_router() -> axum::Router {
    axum::Router::new().route("/", axum::routing::get(|| async { "ok" }))
}

async fn test_listener() -> tokio::net::TcpListener {
    tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap()
}

async fn test_request(addr: std::net::SocketAddr, payload: &[u8]) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(payload).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    String::from_utf8_lossy(&response).into_owned()
}

fn server_metrics() -> std::sync::Arc<xwing::metrics::Metrics> {
    std::sync::Arc::new(xwing::metrics::Metrics::default())
}

#[tokio::test]
async fn server_serves_and_drains_in_process() {
    let listener = test_listener().await;
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(xwing::server::serve_with(
        listener,
        test_router(),
        rx,
        Duration::from_secs(1),
        0,
        server_metrics(),
    ));
    let response = test_request(
        addr,
        b"GET / HTTP/1.1\r\nHost: example\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"));
    tokio::time::sleep(Duration::from_millis(50)).await;
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn server_skips_accepting_when_shutdown_is_ready() {
    let listener = test_listener().await;
    let (_tx, rx) = tokio::sync::watch::channel(true);
    tokio::time::timeout(
        Duration::from_secs(3),
        xwing::server::serve_with(
            listener,
            test_router(),
            rx,
            Duration::from_millis(1),
            0,
            server_metrics(),
        ),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn server_retries_after_an_accept_failure() {
    let listener = test_listener().await;
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(xwing::server::serve_with(
        listener,
        test_router(),
        rx,
        Duration::from_secs(1),
        1,
        server_metrics(),
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let response = test_request(
        addr,
        b"GET / HTTP/1.1\r\nHost: example\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(response.starts_with("HTTP/1.1 200"));
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn server_drains_an_idle_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = test_listener().await;
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(xwing::server::serve_with(
        listener,
        test_router(),
        rx,
        Duration::from_millis(1),
        0,
        server_metrics(),
    ));
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example\r\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    let mut buffer = Vec::new();
    let _ = client.read_to_end(&mut buffer).await;
}

#[tokio::test]
async fn server_logs_malformed_requests() {
    let listener = test_listener().await;
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(xwing::server::serve_with(
        listener,
        test_router(),
        rx,
        Duration::from_secs(1),
        0,
        server_metrics(),
    ));
    let response = test_request(addr, b"not http at all\r\n\r\n").await;
    assert!(!response.contains("200"));
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn server_wrapper_returns_when_shutdown_is_ready() {
    let listener = test_listener().await;
    let (_tx, rx) = tokio::sync::watch::channel(true);
    tokio::time::timeout(
        Duration::from_secs(3),
        xwing::server::serve(listener, test_router(), rx, server_metrics()),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn state_renders_error_pages_and_login_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let mut settings = Settings::new(root);
    settings.validate().unwrap();
    let state = xwing::state::AppState::new(settings).unwrap();
    let ok = xwing::error::AppError::message(axum::http::StatusCode::OK, "detail");
    assert!(
        state
            .render_error_page(axum::http::StatusCode::OK, &ok, "")
            .unwrap()
            .contains("X-wing")
    );
    for status in [
        axum::http::StatusCode::NOT_FOUND,
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
    ] {
        let error = xwing::error::AppError::message(status, "specific detail");
        assert!(
            state
                .render_error_page(status, &error, "")
                .unwrap()
                .contains("specific detail")
        );
    }
    #[cfg(feature = "ldap")]
    {
        let context = ldapgate::LoginRender {
            app_name: "X-wing",
            action: "/_auth/login",
            csrf: "csrf",
            redirect: "/",
            error: Some("bad"),
            nonce: "nonce",
        };
        let rendered = xwing::state::render_login_page(&xwing::templates::environment(), &context);
        assert!(rendered.contains("Sign in"));
        let empty = minijinja::Environment::new();
        assert!(xwing::state::render_login_page(&empty, &context).contains("Sign in"));
    }
}
