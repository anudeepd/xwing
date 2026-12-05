use std::net::TcpListener;
use std::process::Command;
use std::time::{Duration, Instant};

use xwing::audit::{AuditEvent, AuditStore, init_db};
use xwing::config::Settings;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_xwing")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn help_version_and_audit_commands() {
    for args in [
        vec!["--version"],
        vec!["--help"],
        vec!["serve", "--help"],
        vec!["audit", "--help"],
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
    store
        .record(AuditEvent {
            username: "alice".to_string(),
            method: "upload".to_string(),
            path: "/a.txt".to_string(),
            details: Some("{\"bytes\":1}".to_string()),
            status_code: 204,
            duration_ms: 1.0,
        })
        .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(store);
    let output = Command::new(bin())
        .args(["audit", "--audit-db"])
        .arg(&db)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("alice"));
    assert!(text.contains("/a.txt"));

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
fn invalid_serve_configuration_fails_loudly() {
    let cases = [
        vec![
            "serve",
            "--root",
            "/definitely/not/a/directory",
            "--no-open",
        ],
        vec![
            "serve",
            "--root",
            ".",
            "--no-open",
            "--trusted-auth-proxy",
            "not-an-ip",
        ],
    ];
    for args in cases {
        let output = Command::new(bin()).args(args).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
    }
}

#[test]
fn serve_accepts_the_full_flag_set_and_exits_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let port = free_port();
    let log = dir.path().join("xwing.log");
    let mut child = Command::new(bin())
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port"])
        .arg(port.to_string())
        .args(["--no-open", "--max-upload-gb", "1", "--max-chunk-mb", "1"])
        .args(["--upload-concurrency", "4", "--max-chunks", "10"])
        .args(["--session-ttl-minutes", "1"])
        .args(["--admin-user", "alice", "--user-header", "X-User"])
        .args(["--trusted-auth-proxy", "127.0.0.1/32", "--log-file"])
        .arg(&log)
        .args(["--reload"])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(response) = std::process::Command::new("curl")
            .args(["-fsS", &format!("http://127.0.0.1:{port}/_xwing/healthz")])
            .output()
            && response.status.success()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(ready);
    assert!(log.exists());
}

#[test]
fn settings_can_be_built_without_the_cli() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::new(dir.path().to_path_buf());
    settings.validate().unwrap();
    assert_eq!(settings.listen_port, 8989);
}

#[test]
fn ldap_config_runs_in_process_without_a_trusted_proxy() {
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
  secret_key: p8Kq2vN7xR4mT9wY6cJ3hF5sD1aL0zB8
  secure_cookies: false
"#,
    )
    .unwrap();
    let port = free_port();
    let mut child = Command::new(bin())
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port"])
        .arg(port.to_string())
        .args(["--no-open", "--require-auth", "--ldap-config"])
        .arg(&config)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(response) = std::process::Command::new("curl")
            .args(["-fsS", &format!("http://127.0.0.1:{port}/_xwing/healthz")])
            .output()
            && response.status.success()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        ready,
        "xwing did not start with --ldap-config and no trusted proxy"
    );
}

#[test]
fn ldap_config_can_come_from_the_environment() {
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
  secret_key: p8Kq2vN7xR4mT9wY6cJ3hF5sD1aL0zB8
  secure_cookies: false
"#,
    )
    .unwrap();
    let port = free_port();
    let mut child = Command::new(bin())
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--host", "127.0.0.1", "--port"])
        .arg(port.to_string())
        .args(["--no-open"])
        .env("XWING_LDAP_CONFIG", &config)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut ready = false;
    while Instant::now() < deadline {
        if let Ok(response) = std::process::Command::new("curl")
            .args(["-fsS", &format!("http://127.0.0.1:{port}/_xwing/healthz")])
            .output()
            && response.status.success()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(ready, "xwing did not read XWING_LDAP_CONFIG");
}

#[test]
fn invalid_ldap_config_fails_startup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let config = dir.path().join("ldap.yaml");
    std::fs::write(&config, "ldap: []\n").unwrap();
    let output = Command::new(bin())
        .args(["serve", "--root"])
        .arg(&root)
        .args(["--no-open", "--ldap-config"])
        .arg(&config)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("LDAP") || text.contains("YAML"), "{text}");
}
