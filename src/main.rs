use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use xwing::config::{Settings, parse_proxies};
use xwing::state::AppState;

const BROWSER_DELAY: Duration = Duration::from_millis(1500);

type BoxShutdown = Pin<Box<dyn Future<Output = ()> + Send>>;
type BrowserCommand = fn(&str) -> std::process::Command;

#[derive(Debug, Parser)]
#[command(
    name = "xwing",
    version,
    about = "X-wing — high-performance file sharing server with WebDAV"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Start the web server.
    Serve(ServeArgs),
    /// Read or purge authenticated activity.
    Audit(AuditArgs),
}

#[derive(Debug, Args)]
struct ServeArgs {
    /// Root directory to serve.
    #[arg(long)]
    root: PathBuf,
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 8989)]
    port: u16,
    #[arg(long, overrides_with = "no_open")]
    open: bool,
    #[arg(long = "no-open", overrides_with = "open")]
    no_open: bool,
    /// Maximum upload size in GB.
    #[arg(long)]
    max_upload_gb: Option<f64>,
    /// Maximum upload window in MB.
    #[arg(long)]
    max_chunk_mb: Option<u64>,
    /// Maximum parallel windows advertised per file.
    #[arg(long)]
    upload_concurrency: Option<usize>,
    /// Maximum chunks and archive entries.
    #[arg(long)]
    max_chunks: Option<usize>,
    /// Upload session TTL in minutes.
    #[arg(long)]
    session_ttl_minutes: Option<u64>,
    /// Require authentication from a trusted header or embedded LDAP.
    #[arg(long)]
    require_auth: bool,
    /// YAML file with per-user read/write/delete permissions.
    #[arg(long)]
    users_config: Option<PathBuf>,
    /// LDAP username allowed to use the admin console. Repeatable.
    #[arg(long = "admin-user")]
    admin_users: Vec<String>,
    /// Header carrying the authenticated username.
    #[arg(long, default_value = "X-Forwarded-User")]
    user_header: String,
    /// Trusted proxy IP/CIDR for the user header and forwarded scheme.
    /// Repeatable.
    #[arg(long = "trusted-auth-proxy")]
    trusted_auth_proxies: Vec<String>,
    /// LDAPGate-compatible YAML config. Authentication runs in-process.
    #[arg(long, env = "XWING_LDAP_CONFIG")]
    ldap_config: Option<PathBuf>,
    /// Frontend session idle timeout in seconds. Overrides the value read from
    /// --ldap-config.
    #[arg(long)]
    auth_idle_timeout: Option<u64>,
    /// SQLite audit database path.
    #[arg(long, env = "XWING_AUDIT_DB")]
    audit_db: Option<PathBuf>,
    /// Append application logs to this file.
    #[arg(long, env = "XWING_LOG_FILE")]
    log_file: Option<PathBuf>,
    /// Accepted for CLI compatibility; the Rust server reloads users.yaml live.
    #[arg(long, hide = true)]
    reload: bool,
}

#[derive(Debug, Args)]
struct AuditArgs {
    #[arg(long)]
    audit_db: Option<PathBuf>,
    #[arg(long)]
    user: Option<String>,
    #[arg(long)]
    since: Option<String>,
    #[arg(long, default_value_t = 100)]
    limit: usize,
    #[command(subcommand)]
    command: Option<AuditCommand>,
}

#[derive(Debug, Subcommand)]
enum AuditCommand {
    Purge {
        #[arg(long, default_value_t = 90)]
        older_than: u32,
        #[arg(long)]
        audit_db: Option<PathBuf>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    run(Cli::parse()).await
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Serve(args) => serve(args).await,
        Command::Audit(args) => audit(args).await,
    }
}

async fn serve(args: ServeArgs) -> Result<()> {
    serve_with(
        args,
        Box::pin(shutdown_signal()),
        BROWSER_DELAY,
        browser_command,
    )
    .await
}

async fn serve_with(
    args: ServeArgs,
    shutdown: BoxShutdown,
    browser_delay: Duration,
    browser: BrowserCommand,
) -> Result<()> {
    let log_file = args
        .log_file
        .as_deref()
        .filter(|path| !path.as_os_str().is_empty())
        .map(xwing::config::expand_home);
    init_logging(log_file.as_deref());
    if args.reload {
        warn!("--reload is a development flag; users.yaml already reloads without a restart");
    }
    let mut settings = Settings::new(args.root);
    settings.listen_host = args.host.clone();
    settings.listen_port = args.port;
    settings.require_auth = args.require_auth;
    settings.user_header = args.user_header.clone();
    settings.trusted_auth_proxies = parse_proxies(&args.trusted_auth_proxies)?;
    settings.users_config = args.users_config.clone();
    settings.admin_users = args
        .admin_users
        .iter()
        .map(|user| user.trim().to_ascii_lowercase())
        .filter(|user| !user.is_empty())
        .collect();
    settings.ldap_config = args.ldap_config.clone();
    settings.audit_db = args
        .audit_db
        .clone()
        .filter(|path| !path.as_os_str().is_empty());
    if let Some(gb) = args.max_upload_gb {
        if !gb.is_finite() || gb <= 0.0 {
            anyhow::bail!("--max-upload-gb must be a positive number");
        }
        settings.max_upload_bytes = (gb * 1024.0 * 1024.0 * 1024.0) as u64;
    }
    if let Some(mb) = args.max_chunk_mb {
        settings.max_chunk_bytes = mb.saturating_mul(1024 * 1024);
    }
    if let Some(concurrency) = args.upload_concurrency {
        settings.upload_concurrency = concurrency;
    }
    if let Some(chunks) = args.max_chunks {
        settings.max_chunks = chunks;
    }
    if let Some(minutes) = args.session_ttl_minutes {
        settings.session_ttl = Duration::from_secs(minutes.saturating_mul(60));
    }
    settings.validate()?;

    if settings.require_auth
        && settings.trusted_auth_proxies.is_empty()
        && settings.ldap_config.is_none()
    {
        anyhow::bail!(
            "--require-auth needs either --ldap-config or at least one --trusted-auth-proxy. Without it every request would be rejected."
        );
    }
    if let Some(idle) = args.auth_idle_timeout {
        settings.auth_idle_timeout = idle;
    }

    if settings.users_config.is_none() {
        warn!("No --users-config provided — all users are read-only");
    }
    if let Some(path) = &settings.ldap_config {
        let message = format!(
            "embedded LDAP authentication enabled path={}",
            path.display()
        );
        info!("{message}");
    }

    let state = AppState::new(settings)?;
    tokio::spawn(xwing::routes::upload::cleanup_loop(state.uploads.clone()));

    let app = xwing::routes::router(state.clone());
    let address = format!(
        "{}:{}",
        bracket_host(&state.settings.listen_host),
        state.settings.listen_port
    );
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .with_context(|| format!("could not bind {address}"))?;
    let local = listener
        .local_addr()
        .expect("bound listener always reports an address");
    let url = format!(
        "http://{}:{}",
        bracket_host(&state.settings.listen_host),
        local.port()
    );
    let message = format!(
        "X-wing listening version={} root={} address={local}",
        env!("CARGO_PKG_VERSION"),
        state.settings.root_dir.display()
    );
    info!("{message}");
    println!("Starting X-wing at {url}");
    if args.open || !args.no_open {
        tokio::spawn(open_browser(url, browser_delay, browser));
    }

    let shutdown_state = state.clone();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(xwing::server::serve(
        listener,
        app,
        shutdown_rx,
        state.metrics.clone(),
    ));
    shutdown.await;
    let _ = shutdown_tx.send(true);
    let _ = server.await;
    info!("shutting down; sweeping expired upload sessions");
    let _ = shutdown_state.uploads.sweep().await;
    drop(shutdown_state);
    drop(state);
    tokio::time::sleep(Duration::from_millis(50)).await;
    Ok(())
}

fn bracket_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

async fn open_browser(url: String, delay: Duration, command_for: BrowserCommand) {
    tokio::time::sleep(delay).await;
    let mut command = command_for(&url);
    let _ = command.spawn();
}

#[cfg(target_os = "macos")]
fn browser_command(url: &str) -> std::process::Command {
    let mut command = std::process::Command::new("open");
    command.arg(url);
    command
}

#[cfg(target_os = "windows")]
fn browser_command(url: &str) -> std::process::Command {
    let mut command = std::process::Command::new("cmd");
    command.args(["/C", "start", "", url]);
    command
}

#[cfg(all(unix, not(target_os = "macos")))]
fn browser_command(url: &str) -> std::process::Command {
    let mut command = std::process::Command::new("xdg-open");
    command.arg(url);
    command
}

async fn shutdown_signal() {
    wait_for_shutdown(ctrl_c_signal(), terminate_signal()).await;
}

async fn wait_for_shutdown(ctrl_c: BoxShutdown, terminate: BoxShutdown) {
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

fn ctrl_c_signal() -> BoxShutdown {
    Box::pin(async {
        let _ = tokio::signal::ctrl_c().await;
    })
}

#[cfg(unix)]
fn terminate_signal() -> BoxShutdown {
    Box::pin(async {
        let mut signal = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler can be registered");
        signal.recv().await;
    })
}

#[cfg(not(unix))]
fn terminate_signal() -> BoxShutdown {
    Box::pin(std::future::pending())
}

fn init_logging(log_file: Option<&Path>) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let console = tracing_subscriber::fmt::layer().with_target(false);
    if let Some(path) = log_file {
        let (dir, name) = log_target(path);
        std::fs::create_dir_all(&dir).ok();
        let appender = tracing_appender::rolling::never(&dir, name);
        let file_layer = tracing_subscriber::fmt::layer()
            .with_writer(appender)
            .with_ansi(false)
            .with_target(false);
        tracing_subscriber::registry()
            .with(filter)
            .with(console)
            .with(file_layer)
            .try_init()
            .ok();
    } else {
        tracing_subscriber::registry()
            .with(filter)
            .with(console)
            .try_init()
            .ok();
    }
}

fn log_target(path: &Path) -> (PathBuf, String) {
    let dir = path.parent().unwrap_or(Path::new(""));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("xwing.log");
    (dir.to_path_buf(), name.to_string())
}

async fn audit(args: AuditArgs) -> Result<()> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    let db = audit_db_path(
        args.audit_db.clone(),
        std::env::var_os("XWING_AUDIT_DB"),
        std::env::var_os("XDG_DATA_HOME").or_else(|| std::env::var_os("LOCALAPPDATA")),
        home.clone(),
    );
    match args.command {
        Some(AuditCommand::Purge {
            older_than,
            audit_db,
        }) => {
            let db = audit_db
                .map(|path| expand_tilde(path, home.as_deref()))
                .unwrap_or(db);
            xwing::audit::init_db(&db)?;
            let deleted = xwing::audit::purge(db, older_than)
                .await
                .map_err(anyhow::Error::msg)?;
            println!("Purged {deleted} audit events");
        }
        None => {
            xwing::audit::init_db(&db)?;
            let events = xwing::audit::list_events(
                db,
                xwing::audit::ActivityQuery {
                    username: args.user.as_deref(),
                    since: args.since.as_deref(),
                    scope: "all",
                    limit: args.limit.clamp(1, 10_000),
                },
            )
            .await
            .map_err(anyhow::Error::msg)?;
            print_events(&events);
        }
    }
    Ok(())
}

fn expand_tilde(path: PathBuf, home: Option<&std::ffi::OsStr>) -> PathBuf {
    let raw = path.to_string_lossy();
    let home_dir = home
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if raw == "~" {
        return home_dir;
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home_dir.join(rest);
    }
    path
}

fn audit_db_path(
    explicit: Option<PathBuf>,
    env_db: Option<std::ffi::OsString>,
    xdg_data_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> PathBuf {
    explicit
        .or_else(|| env_db.map(PathBuf::from))
        .map(|path| expand_tilde(path, home.as_deref()))
        .unwrap_or_else(|| {
            xdg_data_home
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    home.map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."))
                        .join(".local/share")
                })
                .join("xwing/audit.db")
        })
}

fn print_events(events: &serde_json::Value) {
    for event in events.as_array().into_iter().flatten() {
        println!(
            "{} {} {} {} status={} {}ms",
            event["occurred_at"].as_str().unwrap_or(""),
            event["username"].as_str().unwrap_or(""),
            event["method"].as_str().unwrap_or(""),
            event["path"].as_str().unwrap_or(""),
            event["status_code"].as_i64().unwrap_or(0),
            event["duration_ms"].as_f64().unwrap_or(0.0),
        );
        if let Some(details) = event["details"].as_str() {
            println!("  {details}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_brackets_cover_ipv4_and_ipv6() {
        assert_eq!(bracket_host("127.0.0.1"), "127.0.0.1");
        assert_eq!(bracket_host("[::1]"), "[::1]");
        assert_eq!(bracket_host("::1"), "[::1]");
    }

    #[test]
    fn logging_initializes_with_and_without_a_file() {
        init_logging(None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/xwing.log");
        init_logging(Some(&path));
        assert!(path.exists());
        assert_eq!(
            log_target(Path::new("")),
            (PathBuf::from(""), "xwing.log".to_string())
        );
        assert_eq!(
            log_target(Path::new("/tmp/example.log")),
            (PathBuf::from("/tmp"), "example.log".to_string())
        );
        assert_eq!(
            log_target(Path::new("bare.log")),
            (PathBuf::from(""), "bare.log".to_string())
        );
    }

    #[test]
    fn audit_paths_prefer_explicit_then_environment_then_home() {
        let explicit = PathBuf::from("/explicit/audit.db");
        assert_eq!(
            audit_db_path(
                Some(explicit.clone()),
                Some("env.db".into()),
                Some("/xdg".into()),
                Some("/home".into())
            ),
            explicit
        );
        assert_eq!(
            audit_db_path(
                None,
                Some("env.db".into()),
                Some("/xdg".into()),
                Some("/home".into())
            ),
            PathBuf::from("env.db")
        );
        assert_eq!(
            audit_db_path(None, None, Some("/xdg".into()), Some("/home".into())),
            PathBuf::from("/xdg/xwing/audit.db")
        );
        assert_eq!(
            audit_db_path(None, None, None, Some("/home".into())),
            PathBuf::from("/home/.local/share/xwing/audit.db")
        );
        assert_eq!(
            audit_db_path(None, None, None, None),
            PathBuf::from("./.local/share/xwing/audit.db")
        );
        assert_eq!(
            audit_db_path(Some(PathBuf::from("~")), None, None, Some("/home".into())),
            PathBuf::from("/home")
        );
        assert_eq!(
            audit_db_path(None, Some("~/env.db".into()), None, Some("/home".into())),
            PathBuf::from("/home/env.db")
        );
    }

    #[test]
    fn print_events_formats_details_and_plain_rows() {
        let events = serde_json::json!([
            {
                "occurred_at": "2026-01-01T00:00:00Z",
                "username": "alice",
                "method": "upload",
                "path": "/a.txt",
                "details": "{\"bytes\":1}",
                "status_code": 204,
                "duration_ms": 1.5
            },
            {
                "occurred_at": "2026-01-01T00:00:00Z",
                "username": "bob",
                "method": "download",
                "path": "/b.txt",
                "details": null,
                "status_code": 200,
                "duration_ms": 2
            }
        ]);
        print_events(&events);
        print_events(&serde_json::Value::Null);
    }

    #[tokio::test]
    async fn audit_reads_and_purges_an_empty_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("audit.db");
        let args = AuditArgs {
            audit_db: Some(db.clone()),
            user: None,
            since: None,
            limit: 10,
            command: None,
        };
        audit(args).await.unwrap();
        let args = AuditArgs {
            audit_db: Some(db.clone()),
            user: None,
            since: None,
            limit: 10,
            command: Some(AuditCommand::Purge {
                older_than: 1,
                audit_db: None,
            }),
        };
        audit(args).await.unwrap();
    }

    #[tokio::test]
    async fn audit_reports_missing_database_errors() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"file").unwrap();
        let db = blocker.join("audit.db");
        for command in [
            None,
            Some(AuditCommand::Purge {
                older_than: 1,
                audit_db: Some(db.clone()),
            }),
        ] {
            let args = AuditArgs {
                audit_db: Some(db.clone()),
                user: None,
                since: None,
                limit: 10,
                command,
            };
            assert!(audit(args).await.is_err());
        }
    }

    #[tokio::test]
    async fn audit_reports_query_and_purge_failures() {
        let dir = tempfile::tempdir().unwrap();
        let purge_db = dir.path().join("purge.db");
        xwing::audit::init_db(&purge_db).unwrap();
        let connection = rusqlite::Connection::open(&purge_db).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER deny_delete BEFORE DELETE ON audit_events
                 BEGIN SELECT RAISE(ABORT, 'denied'); END;
                 INSERT INTO audit_events
                 (occurred_at, username, method, path, details, status_code, duration_ms)
                 VALUES ('2000-01-01T00:00:00Z', 'alice', 'upload', '/a', NULL, 204, 1.0);",
            )
            .unwrap();
        drop(connection);
        let args = AuditArgs {
            audit_db: Some(purge_db),
            user: None,
            since: None,
            limit: 10,
            command: Some(AuditCommand::Purge {
                older_than: 0,
                audit_db: None,
            }),
        };
        assert!(audit(args).await.is_err());

        let list_db = dir.path().join("list.db");
        xwing::audit::init_db(&list_db).unwrap();
        let connection = rusqlite::Connection::open(&list_db).unwrap();
        connection
            .execute(
                "INSERT INTO audit_events
                 (occurred_at, username, method, path, details, status_code, duration_ms)
                 VALUES (x'00', 'alice', 'upload', '/a', NULL, 204, 1.0)",
                [],
            )
            .unwrap();
        drop(connection);
        let args = AuditArgs {
            audit_db: Some(list_db),
            user: Some("alice".to_string()),
            since: None,
            limit: 10,
            command: None,
        };
        assert!(audit(args).await.is_err());
    }

    fn serve_args(root: &Path) -> ServeArgs {
        ServeArgs {
            root: root.to_path_buf(),
            host: "127.0.0.1".to_string(),
            port: 0,
            open: false,
            no_open: true,
            max_upload_gb: None,
            max_chunk_mb: None,
            upload_concurrency: None,
            max_chunks: None,
            session_ttl_minutes: None,
            require_auth: false,
            users_config: None,
            admin_users: Vec::new(),
            user_header: "X-Forwarded-User".to_string(),
            trusted_auth_proxies: Vec::new(),
            ldap_config: None,
            auth_idle_timeout: None,
            audit_db: None,
            log_file: None,
            reload: false,
        }
    }

    fn fake_browser(_url: &str) -> std::process::Command {
        std::process::Command::new("/usr/bin/true")
    }

    async fn run_serve(args: ServeArgs) -> Result<()> {
        serve_with(args, Box::pin(async {}), Duration::ZERO, fake_browser).await
    }

    fn root_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("root")).unwrap();
        dir
    }

    #[tokio::test]
    async fn serve_with_full_options_and_defaults() {
        let dir = root_dir();
        let log = dir.path().join("logs/server.log");
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  alice: rwd\n").unwrap();
        let mut args = serve_args(&dir.path().join("root"));
        args.reload = true;
        args.max_upload_gb = Some(2.0);
        args.max_chunk_mb = Some(2);
        args.upload_concurrency = Some(4);
        args.max_chunks = Some(32);
        args.session_ttl_minutes = Some(5);
        args.admin_users = vec![" Alice ".to_string(), " ".to_string()];
        args.users_config = Some(users);
        args.audit_db = Some(dir.path().join("audit.db"));
        args.log_file = Some(log.clone());
        run_serve(args).await.unwrap();
        assert!(log.exists());

        for bad_gb in [0.0, -1.5, f64::NAN, f64::INFINITY] {
            let mut bad_args = serve_args(&dir.path().join("root"));
            bad_args.max_upload_gb = Some(bad_gb);
            assert!(run_serve(bad_args).await.is_err());
        }

        let dir = root_dir();
        let mut args = serve_args(&dir.path().join("root"));
        args.audit_db = Some(dir.path().join("audit.db"));
        run_serve(args).await.unwrap();
    }

    #[tokio::test]
    async fn serve_with_default_open_and_explicit_open() {
        let dir = root_dir();
        let mut args = serve_args(&dir.path().join("root"));
        args.audit_db = Some(dir.path().join("audit.db"));
        args.no_open = false;
        args.open = false;
        run_serve(args).await.unwrap();

        let mut args = serve_args(&dir.path().join("root"));
        args.audit_db = Some(dir.path().join("audit.db"));
        args.no_open = false;
        args.open = true;
        run_serve(args).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    #[tokio::test]
    async fn serve_with_auth_configuration_paths() {
        let dir = root_dir();
        let mut args = serve_args(&dir.path().join("root"));
        args.require_auth = true;
        args.audit_db = Some(dir.path().join("audit.db"));
        assert!(run_serve(args).await.is_err());

        let mut args = serve_args(&dir.path().join("root"));
        args.require_auth = true;
        args.trusted_auth_proxies = vec!["127.0.0.1/32".to_string()];
        args.auth_idle_timeout = Some(60);
        args.audit_db = Some(dir.path().join("audit.db"));
        run_serve(args).await.unwrap();

        #[cfg(feature = "ldap")]
        {
            let config = dir.path().join("ldap.yaml");
            std::fs::write(&config, ldap_config()).unwrap();
            let mut args = serve_args(&dir.path().join("root"));
            args.require_auth = true;
            args.ldap_config = Some(config);
            args.auth_idle_timeout = Some(30);
            args.audit_db = Some(dir.path().join("audit.db"));
            run_serve(args).await.unwrap();
        }
    }

    #[cfg(feature = "ldap")]
    fn ldap_config() -> &'static str {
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
"#
    }

    #[tokio::test]
    async fn serve_with_invalid_inputs_returns_errors() {
        let dir = root_dir();
        let mut args = serve_args(&dir.path().join("root"));
        args.trusted_auth_proxies = vec!["not-an-ip".to_string()];
        assert!(run_serve(args).await.is_err());

        let args = serve_args(&dir.path().join("missing"));
        assert!(run_serve(args).await.is_err());

        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  alice: x\n").unwrap();
        let mut args = serve_args(&dir.path().join("root"));
        args.users_config = Some(users);
        args.audit_db = Some(dir.path().join("audit.db"));
        assert!(run_serve(args).await.is_err());

        let bad_ldap = dir.path().join("bad-ldap.yaml");
        std::fs::write(&bad_ldap, "ldap: []\n").unwrap();
        let mut args = serve_args(&dir.path().join("root"));
        args.ldap_config = Some(bad_ldap);
        assert!(run_serve(args).await.is_err());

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
        let mut args = serve_args(&dir.path().join("root"));
        args.ldap_config = Some(broken_ldap);
        args.audit_db = Some(dir.path().join("audit.db"));
        assert!(run_serve(args).await.is_err());
    }

    #[tokio::test]
    async fn serve_with_bind_failure_is_reported() {
        let dir = root_dir();
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = occupied.local_addr().unwrap().port();
        let mut args = serve_args(&dir.path().join("root"));
        args.port = port;
        args.audit_db = Some(dir.path().join("audit.db"));
        let error = run_serve(args).await.unwrap_err();
        assert!(error.to_string().contains("could not bind"));
    }

    #[test]
    fn browser_commands_are_platform_specific() {
        let command = browser_command("http://127.0.0.1:8989");
        #[cfg(target_os = "macos")]
        assert_eq!(command.get_program(), "open");
        #[cfg(target_os = "windows")]
        assert_eq!(command.get_program(), "cmd");
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(command.get_program(), "xdg-open");
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shutdown_signal_completes_on_interrupt_and_terminate() {
        let _ = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        let _ = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt()).unwrap();
        for signal in ["-TERM", "-INT"] {
            let handle = tokio::spawn(shutdown_signal());
            tokio::time::sleep(Duration::from_millis(100)).await;
            let status = std::process::Command::new("kill")
                .args([signal, &std::process::id().to_string()])
                .status()
                .unwrap();
            assert!(status.success());
            tokio::time::timeout(Duration::from_secs(5), handle)
                .await
                .unwrap()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn run_dispatches_serve_and_audit() {
        let dir = tempfile::tempdir().unwrap();
        let cli = Cli {
            command: Command::Audit(AuditArgs {
                audit_db: Some(dir.path().join("audit.db")),
                user: None,
                since: None,
                limit: 10,
                command: None,
            }),
        };
        run(cli).await.unwrap();

        let cli = Cli {
            command: Command::Serve(serve_args(&dir.path().join("missing"))),
        };
        assert!(run(cli).await.is_err());
    }
}
