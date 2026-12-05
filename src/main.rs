use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use xwing::config::{Settings, parse_proxies};
use xwing::state::AppState;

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
    #[arg(long)]
    audit_db: Option<PathBuf>,
    /// Append application logs to this file.
    #[arg(long)]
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
    let cli = Cli::parse();
    match cli.command {
        Command::Serve(args) => serve(args).await,
        Command::Audit(args) => audit(args).await,
    }
}

async fn serve(args: ServeArgs) -> Result<()> {
    init_logging(args.log_file.as_deref())?;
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
    settings.audit_db = args.audit_db.clone();
    if let Some(gb) = args.max_upload_gb {
        settings.max_upload_bytes = (gb * 1024.0 * 1024.0 * 1024.0).max(0.0) as u64;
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
        info!(
            path = %path.display(),
            "embedded LDAP authentication enabled"
        );
    }

    let state = AppState::new(settings)?;
    let cleanup_state = state.clone();
    tokio::spawn(async move {
        xwing::routes::upload::cleanup_loop(cleanup_state.uploads.clone()).await;
    });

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
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 0)));
    let url = format!(
        "http://{}:{}",
        bracket_host(&state.settings.listen_host),
        local.port()
    );
    info!(
        version = env!("CARGO_PKG_VERSION"),
        root = %state.settings.root_dir.display(),
        address = %local,
        "X-wing listening"
    );
    println!("Starting X-wing at {url}");
    if args.open || !args.no_open {
        open_browser(url);
    }

    let shutdown_state = state.clone();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let server = xwing::server::serve(listener, app, shutdown_rx);
    tokio::pin!(server);
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    tokio::select! {
        result = &mut server => {
            if let Err(err) = result {
                anyhow::bail!("server error: {err}");
            }
        }
        () = &mut shutdown => {
            let _ = shutdown_tx.send(true);
            if let Err(err) = server.await {
                anyhow::bail!("server error during shutdown: {err}");
            }
        }
    }
    info!("shutting down; closing upload sessions");
    shutdown_state.uploads.close().await;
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

fn open_browser(url: String) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut command = tokio::process::Command::new("open");
            command.arg(&url);
            command
        };
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut command = tokio::process::Command::new("cmd");
            command.args(["/C", "start", "", &url]);
            command
        };
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = {
            let mut command = tokio::process::Command::new("xdg-open");
            command.arg(&url);
            command
        };
        let _ = command.spawn();
    });
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        else {
            std::future::pending::<()>().await;
            return;
        };
        signal.recv().await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

fn init_logging(log_file: Option<&std::path::Path>) -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let console = tracing_subscriber::fmt::layer().with_target(false);
    if let Some(path) = log_file {
        let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(dir).ok();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("xwing.log");
        let appender = tracing_appender::rolling::never(dir, name);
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
    Ok(())
}

async fn audit(args: AuditArgs) -> Result<()> {
    let db = args
        .audit_db
        .clone()
        .or_else(|| std::env::var_os("XWING_AUDIT_DB").map(PathBuf::from))
        .unwrap_or_else(|| {
            std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::var_os("HOME")
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("."))
                        .join(".local/share")
                })
                .join("xwing/audit.db")
        });
    match args.command {
        Some(AuditCommand::Purge {
            older_than,
            audit_db,
        }) => {
            let db = audit_db.unwrap_or(db);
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
    }
    Ok(())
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
        init_logging(None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/xwing.log");
        init_logging(Some(&path)).unwrap();
        assert!(path.exists());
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
}
