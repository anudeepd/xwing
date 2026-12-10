//! Server settings, user permissions, and hot-reloaded users.yaml.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ipnet::IpNet;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tracing::{info, warn};

pub const DEFAULT_MAX_UPLOAD_BYTES: u64 = 10 * 1024 * 1024 * 1024;
pub const DEFAULT_MAX_CHUNK_BYTES: u64 = 16 * 1024 * 1024;
pub const MIN_CHUNK_BYTES: u64 = 64 * 1024;
pub const DEFAULT_UPLOAD_CONCURRENCY: usize = 2;
pub const DEFAULT_MAX_CHUNKS: usize = 10_000;
pub const DEFAULT_SESSION_TTL: Duration = Duration::from_secs(3600);
pub const DEFAULT_INITIAL_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
pub const DEFAULT_ACK_TIMEOUT_MS: u64 = 20_000;
pub const STATE_DIR_NAME: &str = ".xwing-uploads";
pub const TRASH_DIR_NAME: &str = ".xwing-trash";

#[cfg(test)]
thread_local! {
    static METADATA_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static MODIFIED_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CANONICALIZE_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ADMIN_ENV_VALUE: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    static ENV_OVERRIDES: std::cell::RefCell<
        Vec<(&'static str, Option<std::ffi::OsString>)>,
    > = const { std::cell::RefCell::new(Vec::new()) };
    static CURRENT_DIR_FAILURE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn fail_next_metadata() {
    METADATA_FAILURE.with(|flag| flag.set(true));
}

#[cfg(test)]
fn fail_next_modified() {
    MODIFIED_FAILURE.with(|flag| flag.set(true));
}

#[cfg(test)]
fn fail_next_canonicalize() {
    CANONICALIZE_FAILURE.with(|flag| flag.set(true));
}

#[cfg(test)]
fn set_admin_env(value: Option<String>) {
    ADMIN_ENV_VALUE.with(|slot| *slot.borrow_mut() = value);
}

#[cfg(test)]
fn set_env_override(key: &'static str, value: Option<std::ffi::OsString>) {
    ENV_OVERRIDES.with(|values| values.borrow_mut().push((key, value)));
}

#[cfg(test)]
fn fail_next_current_dir() {
    CURRENT_DIR_FAILURE.with(|flag| flag.set(true));
}

fn home_dir() -> PathBuf {
    config_env("HOME")
        .or_else(|| config_env("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_home(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~" {
        return home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        return home_dir().join(rest);
    }
    path.to_path_buf()
}

fn data_dir() -> PathBuf {
    if let Some(path) = config_env("XDG_DATA_HOME") {
        return PathBuf::from(path);
    }
    #[cfg(target_os = "windows")]
    if let Some(path) = config_env("LOCALAPPDATA") {
        return PathBuf::from(path);
    }
    home_dir().join(".local/share")
}

fn config_env(key: &str) -> Option<std::ffi::OsString> {
    #[cfg(test)]
    if let Some(index) =
        ENV_OVERRIDES.with(|values| values.borrow().iter().position(|(name, _)| *name == key))
    {
        let (_, value) = ENV_OVERRIDES.with(|values| values.borrow_mut().remove(index));
        return value;
    }
    std::env::var_os(key)
}

fn config_current_dir() -> std::io::Result<PathBuf> {
    #[cfg(test)]
    if CURRENT_DIR_FAILURE.with(std::cell::Cell::take) {
        return Err(std::io::Error::other("injected current_dir failure"));
    }
    std::env::current_dir()
}

fn config_metadata(path: &Path) -> std::io::Result<std::fs::Metadata> {
    #[cfg(test)]
    if METADATA_FAILURE.with(std::cell::Cell::take) {
        return Err(std::io::Error::other("injected metadata failure"));
    }
    std::fs::metadata(path)
}

fn config_modified(metadata: &std::fs::Metadata) -> std::io::Result<SystemTime> {
    #[cfg(test)]
    if MODIFIED_FAILURE.with(std::cell::Cell::take) {
        return Err(std::io::Error::other("injected modified failure"));
    }
    metadata.modified()
}

fn config_canonicalize(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(test)]
    if CANONICALIZE_FAILURE.with(std::cell::Cell::take) {
        return Err(std::io::Error::other("injected canonicalize failure"));
    }
    std::fs::canonicalize(path)
}

fn admin_env_value() -> Option<String> {
    #[cfg(test)]
    let value = ADMIN_ENV_VALUE.with(|slot| slot.borrow_mut().take());
    #[cfg(not(test))]
    let value = std::env::var("XWING_ADMIN_USERS").ok();
    value
}

const READ_ONLY: UserPerms = UserPerms {
    read: true,
    write: false,
    delete: false,
};
const DENY: UserPerms = UserPerms {
    read: false,
    write: false,
    delete: false,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UserPerms {
    pub read: bool,
    pub write: bool,
    pub delete: bool,
}

impl Default for UserPerms {
    fn default() -> Self {
        READ_ONLY
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("root directory does not exist or is not a directory: {0}")]
    InvalidRoot(PathBuf),
    #[error("could not resolve root directory {path}: {source}")]
    RootIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("users config file not found: {0}")]
    UsersNotFound(PathBuf),
    #[error("LDAP config file not found: {0}")]
    LdapNotFound(PathBuf),
    #[error("invalid YAML in users config {path}: {message}")]
    UsersYaml { path: PathBuf, message: String },
    #[error("users config {0} has no 'users' key")]
    UsersShape(PathBuf),
    #[error(
        "invalid permission string {value:?} for user {user:?}: only 'r', 'w', 'd' are valid characters"
    )]
    CompactPerms { user: String, value: String },
    #[error("permissions for user {user:?} must be a string or mapping, got {kind}")]
    PermsType { user: String, kind: &'static str },
    #[error("administrator access is configured separately with --admin-user")]
    AdminInUsers,
    #[error("field {field:?} for user {user:?} must be true or false")]
    PermsBool { user: String, field: &'static str },
    #[error("invalid trusted proxy {0:?}")]
    TrustedProxy(String),
    #[error("invalid user header {0:?}")]
    UserHeader(String),
    #[error("invalid path {0}")]
    Path(PathBuf),
    #[cfg(feature = "ldap")]
    #[error("invalid LDAP authentication config: {0}")]
    Ldap(#[from] ldapgate::ConfigError),
    #[cfg(not(feature = "ldap"))]
    #[error("LDAP support is not enabled in this build; rebuild with --features ldap")]
    LdapUnsupported,
}

#[derive(Debug)]
struct PermissionTable {
    users: HashMap<String, UserPerms>,
    default: Option<UserPerms>,
}

impl PermissionTable {
    fn local_read_only() -> Self {
        Self {
            users: HashMap::new(),
            default: Some(READ_ONLY),
        }
    }

    fn parse(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ConfigError::UsersNotFound(path.to_path_buf())
            } else {
                ConfigError::UsersYaml {
                    path: path.to_path_buf(),
                    message: err.to_string(),
                }
            }
        })?;
        let document: serde_yaml::Value =
            serde_yaml::from_str(&text).map_err(|err| ConfigError::UsersYaml {
                path: path.to_path_buf(),
                message: err.to_string(),
            })?;
        let entries = document
            .get("users")
            .and_then(serde_yaml::Value::as_mapping)
            .ok_or_else(|| ConfigError::UsersShape(path.to_path_buf()))?;

        let mut users = HashMap::new();
        let mut default = None;
        for (key, value) in entries {
            let Some(name) = key.as_str() else {
                return Err(ConfigError::UsersShape(path.to_path_buf()));
            };
            let perms = parse_perms(name, value)?;
            if name == "*" {
                default = Some(perms);
            } else {
                users.insert(name.to_lowercase(), perms);
            }
        }
        Ok(Self { users, default })
    }

    fn get(&self, user: &str) -> UserPerms {
        let user = user.to_lowercase();
        self.users
            .get(&user)
            .copied()
            .or(self.default)
            .unwrap_or(DENY)
    }
}

pub(crate) fn parse_perms(user: &str, value: &serde_yaml::Value) -> Result<UserPerms, ConfigError> {
    if let Some(compact) = value.as_str() {
        if compact.chars().any(|ch| !matches!(ch, 'r' | 'w' | 'd')) {
            return Err(ConfigError::CompactPerms {
                user: user.to_string(),
                value: compact.to_string(),
            });
        }
        return Ok(UserPerms {
            read: compact.contains('r'),
            write: compact.contains('w'),
            delete: compact.contains('d'),
        });
    }

    let Some(mapping) = value.as_mapping() else {
        return Err(ConfigError::PermsType {
            user: user.to_string(),
            kind: yaml_kind(value),
        });
    };
    if mapping.contains_key(serde_yaml::Value::String("admin".to_string())) {
        return Err(ConfigError::AdminInUsers);
    }

    let mut perms = UserPerms {
        read: true,
        write: false,
        delete: false,
    };
    for (field, target) in [
        ("read", &mut perms.read),
        ("write", &mut perms.write),
        ("delete", &mut perms.delete),
    ] {
        if let Some(raw) = mapping.get(serde_yaml::Value::String(field.to_string())) {
            let Some(flag) = raw.as_bool() else {
                return Err(ConfigError::PermsBool {
                    user: user.to_string(),
                    field,
                });
            };
            *target = flag;
        }
    }
    Ok(perms)
}

fn yaml_kind(value: &serde_yaml::Value) -> &'static str {
    match value {
        serde_yaml::Value::Null => "null",
        serde_yaml::Value::Bool(_) => "bool",
        serde_yaml::Value::Number(_) => "number",
        serde_yaml::Value::String(_) => "string",
        serde_yaml::Value::Sequence(_) => "list",
        serde_yaml::Value::Mapping(_) => "mapping",
        serde_yaml::Value::Tagged(_) => "tagged value",
    }
}

/// Permission table with a one-second mtime check, so `users.yaml` edits apply
/// without a restart without paying a `stat` on every request.
#[derive(Debug)]
pub struct PermissionManager {
    path: Option<PathBuf>,
    state: RwLock<PermissionState>,
    last_check: AtomicU64,
}

#[derive(Debug)]
struct PermissionState {
    table: PermissionTable,
    last_mtime: Option<SystemTime>,
}

impl PermissionManager {
    pub fn new(path: Option<&Path>) -> Result<Self, ConfigError> {
        let table = match path {
            Some(path) => PermissionTable::parse(path)?,
            None => PermissionTable::local_read_only(),
        };
        let mtime = path.and_then(|path| config_modified(&config_metadata(path).ok()?).ok());
        Ok(Self {
            path: path.map(Path::to_path_buf),
            state: RwLock::new(PermissionState {
                table,
                last_mtime: mtime,
            }),
            last_check: AtomicU64::new(0),
        })
    }

    pub fn perms_for(&self, user: &str) -> UserPerms {
        self.reload_if_changed();
        self.state.read().table.get(user)
    }

    fn reload_if_changed(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if !self.check_due() {
            return;
        }
        // The baseline and table move under one lock, so a reload and a
        // replace cannot interleave halfway through each other.
        let mut state = self.state.write();
        let Ok(metadata) = config_metadata(path) else {
            let display_path = path.display();
            warn!(path = %display_path, "could not stat users config; keeping cached permissions");
            return;
        };
        let Ok(mtime) = config_modified(&metadata) else {
            return;
        };
        if state.last_mtime.as_ref() == Some(&mtime) {
            return;
        }
        match PermissionTable::parse(path) {
            Ok(table) => {
                state.table = table;
                state.last_mtime = Some(mtime);
                let display_path = path.display();
                info!(path = %display_path, "users config reloaded");
            }
            Err(err) => {
                // Remember the mtime so a half-written file logs once, not on
                // every request.
                state.last_mtime = Some(mtime);
                let display_path = path.display();
                warn!(path = %display_path, error = %err, "users config invalid; keeping previous permissions");
            }
        }
    }

    fn check_due(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let last = self.last_check.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 1 {
            return false;
        }
        self.last_check.store(now, Ordering::Relaxed);
        true
    }

    pub fn replace(&self, path: &Path) -> Result<(), ConfigError> {
        let watched = self.path.as_deref().unwrap_or(path);
        let mut state = self.state.write();
        // Read the baseline before parsing, so an edit during the parse still
        // triggers the next reload.
        let mtime = config_metadata(watched)
            .ok()
            .and_then(|metadata| config_modified(&metadata).ok());
        let table = PermissionTable::parse(path)?;
        state.table = table;
        if let Some(mtime) = mtime {
            state.last_mtime = Some(mtime);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Settings {
    pub root_dir: PathBuf,
    pub listen_host: String,
    pub listen_port: u16,
    pub tmp_dir: PathBuf,
    pub max_upload_bytes: u64,
    pub max_chunk_bytes: u64,
    pub upload_concurrency: usize,
    pub max_chunks: usize,
    pub session_ttl: Duration,
    pub require_auth: bool,
    pub user_header: String,
    pub trusted_auth_proxies: Vec<IpNet>,
    pub users_config: Option<PathBuf>,
    pub admin_users: HashSet<String>,
    pub audit_db: Option<PathBuf>,
    pub ldap_config: Option<PathBuf>,
    pub auth_idle_timeout: u64,
    #[cfg(feature = "ldap")]
    pub(crate) embedded_ldap: Option<ldapgate::Config>,
    pub default_file_mode: u32,
    internal_dirs: Vec<PathBuf>,
    internal_files: Vec<PathBuf>,
}

impl Settings {
    pub fn new(root: PathBuf) -> Self {
        let root_dir = config_canonicalize(&root).unwrap_or(root);
        let name = root_dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("root");
        let mut hasher = Sha256::new();
        hasher.update(name.as_bytes());
        hasher.update(root_dir.as_os_str().as_encoded_bytes());
        let suffix = hex::encode(&hasher.finalize()[..6]);
        let tmp_dir = std::env::temp_dir().join(format!("xwing-{name}-{suffix}"));
        Self {
            root_dir,
            listen_host: "127.0.0.1".to_string(),
            listen_port: 8989,
            tmp_dir,
            max_upload_bytes: DEFAULT_MAX_UPLOAD_BYTES,
            max_chunk_bytes: DEFAULT_MAX_CHUNK_BYTES,
            upload_concurrency: DEFAULT_UPLOAD_CONCURRENCY,
            max_chunks: DEFAULT_MAX_CHUNKS,
            session_ttl: DEFAULT_SESSION_TTL,
            require_auth: false,
            user_header: "x-forwarded-user".to_string(),
            trusted_auth_proxies: Vec::new(),
            users_config: None,
            admin_users: HashSet::new(),
            audit_db: None,
            ldap_config: None,
            auth_idle_timeout: 0,
            #[cfg(feature = "ldap")]
            embedded_ldap: None,
            default_file_mode: 0o644,
            internal_dirs: Vec::new(),
            internal_files: Vec::new(),
        }
    }

    pub fn validate(&mut self) -> Result<(), ConfigError> {
        let metadata = config_metadata(&self.root_dir)
            .map_err(|_| ConfigError::InvalidRoot(self.root_dir.clone()))?;
        if !metadata.is_dir() {
            return Err(ConfigError::InvalidRoot(self.root_dir.clone()));
        }
        self.root_dir =
            config_canonicalize(&self.root_dir).map_err(|source| ConfigError::RootIo {
                path: self.root_dir.clone(),
                source,
            })?;
        self.max_chunk_bytes = self.max_chunk_bytes.max(MIN_CHUNK_BYTES);
        self.upload_concurrency = self.upload_concurrency.clamp(1, 8);
        self.session_ttl = self.session_ttl.max(Duration::from_secs(1));
        self.user_header = self.user_header.to_ascii_lowercase();
        if axum::http::HeaderName::from_bytes(self.user_header.as_bytes()).is_err() {
            return Err(ConfigError::UserHeader(self.user_header.clone()));
        }
        create_private_dir(&self.tmp_dir)?;
        create_private_dir(&self.upload_state_dir())?;

        self.users_config = self.users_config.as_deref().map(expand_home);
        self.ldap_config = self.ldap_config.as_deref().map(expand_home);
        self.audit_db = self.audit_db.as_deref().map(expand_home);

        if self.users_config.is_some() {
            self.users_config = Some(canonical_file(
                self.users_config.as_ref().expect("checked"),
            )?);
        }
        #[cfg(feature = "ldap")]
        {
            if let Some(path) = &self.ldap_config {
                let path = config_canonicalize(path)
                    .map_err(|_| ConfigError::LdapNotFound(path.clone()))?;
                let mut config = ldapgate::Config::from_path(&path)?;
                self.auth_idle_timeout = config.proxy.idle_timeout;
                augment_embedded_auth(&mut config, self);
                self.embedded_ldap = Some(config);
                self.ldap_config = Some(path);
            } else {
                self.embedded_ldap = None;
            }
        }
        #[cfg(not(feature = "ldap"))]
        if self.ldap_config.is_some() {
            return Err(ConfigError::LdapUnsupported);
        }
        if let Some(path) = &self.audit_db {
            self.audit_db = Some(absolute_parent(path)?);
        } else if self.require_auth || self.ldap_config.is_some() {
            self.audit_db = Some(data_dir().join("xwing/audit.db"));
        }
        if self.admin_users.is_empty()
            && let Some(value) = admin_env_value()
        {
            for user in value.split(',') {
                let user = user.trim().to_ascii_lowercase();
                if !user.is_empty() {
                    self.admin_users.insert(user);
                }
            }
        }
        self.admin_users = self
            .admin_users
            .iter()
            .map(|user| user.trim().to_ascii_lowercase())
            .filter(|user| !user.is_empty())
            .collect();
        self.default_file_mode = detect_file_mode(&self.tmp_dir);
        self.internal_dirs = vec![
            resolve_for_compare(&self.tmp_dir),
            resolve_for_compare(&self.trash_dir()),
            resolve_for_compare(&self.upload_state_dir()),
        ];
        self.internal_files = [
            self.users_config.as_deref(),
            self.ldap_config.as_deref(),
            self.audit_db.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(resolve_for_compare)
        .collect();
        if let Some(audit_db) = &self.audit_db {
            let base = audit_db.to_string_lossy();
            for suffix in ["-wal", "-shm", "-journal"] {
                self.internal_files
                    .push(resolve_for_compare(std::path::Path::new(&format!(
                        "{base}{suffix}"
                    ))));
            }
        }
        Ok(())
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.root_dir.join(TRASH_DIR_NAME)
    }

    pub fn upload_state_dir(&self) -> PathBuf {
        self.root_dir.join(STATE_DIR_NAME)
    }

    pub fn initial_chunk_bytes(&self) -> u64 {
        DEFAULT_INITIAL_CHUNK_BYTES.min(self.max_chunk_bytes)
    }

    pub fn is_admin_user(&self, user: &str) -> bool {
        self.admin_users.contains(&user.to_ascii_lowercase())
    }

    /// xwing's own files are never addressable by clients.
    pub fn is_internal_path(&self, path: &Path) -> bool {
        let resolved = resolve_for_compare(path);
        self.internal_dirs
            .iter()
            .any(|root| resolved == *root || resolved.starts_with(root))
            || self.internal_files.contains(&resolved)
    }

    /// Cheap listing check. Request paths still go through the canonical
    /// check, so a symlink with a harmless name cannot be opened.
    pub fn is_internal_entry(&self, path: &Path) -> bool {
        self.internal_dirs.iter().any(|root| path.starts_with(root))
            || self.internal_files.iter().any(|file| path == file)
    }

    pub fn is_trusted_auth_proxy(&self, ip: Option<IpAddr>) -> bool {
        let Some(ip) = ip else {
            return false;
        };
        self.trusted_auth_proxies
            .iter()
            .any(|network| network.contains(&ip))
    }
}

fn canonical_file(path: &Path) -> Result<PathBuf, ConfigError> {
    config_canonicalize(path).map_err(|_| ConfigError::UsersNotFound(path.to_path_buf()))
}

fn absolute_parent(path: &Path) -> Result<PathBuf, ConfigError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        config_current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|_| ConfigError::Path(path.to_path_buf()))
    }
}

fn create_private_dir(path: &Path) -> Result<(), ConfigError> {
    if path.exists() && !path.is_dir() {
        return Err(ConfigError::Path(path.to_path_buf()));
    }
    if !path.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)
                .map_err(|_| ConfigError::Path(path.to_path_buf()))?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(path).map_err(|_| ConfigError::Path(path.to_path_buf()))?;
        }
    }
    Ok(())
}

/// Read the mode a plain `open(..., 0o666)` would produce under the current
/// umask, without calling unsafe umask() twice. The probe lives in the private
/// temp directory and is removed immediately.
fn detect_file_mode(dir: &Path) -> u32 {
    #[cfg(not(unix))]
    let _ = dir;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let path = dir.join(format!(".mode-probe-{}", uuid::Uuid::new_v4()));
        if let Ok(file) = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o666) // NOSONAR: umask probe; the file is private and removed immediately.
            .open(&path)
        {
            let mode = file
                .metadata()
                .map(|metadata| metadata.permissions().mode() & 0o7777)
                .unwrap_or(0o644);
            let _ = std::fs::remove_file(&path);
            return mode;
        }
    }
    0o644
}

#[cfg(feature = "ldap")]
fn augment_embedded_auth(config: &mut ldapgate::Config, settings: &Settings) {
    for path in [
        "/static",
        "/favicon.svg",
        "/favicon.ico",
        "/_xwing/healthz",
        "/_xwing/readyz",
    ] {
        if !config
            .proxy
            .static_paths
            .iter()
            .any(|existing| existing == path)
        {
            config.proxy.static_paths.push(path.to_string());
        }
    }
    if config.proxy.session_cookie_name == ldapgate::DEFAULT_COOKIE_NAME {
        config.proxy.session_cookie_name = "xwing_session".to_string();
    }
    if config.proxy.app_name == "ldapgate" {
        config.proxy.app_name = "X-wing".to_string();
    }
    if config.proxy.trusted_proxies.is_empty() {
        config.proxy.trusted_proxies = settings
            .trusted_auth_proxies
            .iter()
            .map(ToString::to_string)
            .collect();
    }
}

pub fn parse_proxies(values: &[String]) -> Result<Vec<IpNet>, ConfigError> {
    let mut networks = Vec::new();
    for value in values {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        if let Ok(net) = IpNet::from_str(value) {
            networks.push(net);
        } else if let Ok(ip) = IpAddr::from_str(value) {
            networks.push(IpNet::from(ip));
        } else {
            return Err(ConfigError::TrustedProxy(value.to_string()));
        }
    }
    Ok(networks)
}

fn resolve_for_compare(path: &Path) -> PathBuf {
    if let Ok(path) = config_canonicalize(path) {
        return path;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("/"));
    if let (Ok(parent), Some(name)) = (config_canonicalize(parent), path.file_name()) {
        return parent.join(name);
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_users(body: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("users.yaml"), body).unwrap();
        dir
    }

    #[test]
    fn compact_permissions_parse() {
        let dir = write_users("users:\n  alice: rwd\n  bob: r\n  \"*\": rw\n");
        let manager = PermissionManager::new(Some(&dir.path().join("users.yaml"))).unwrap();
        assert_eq!(
            manager.perms_for("alice"),
            UserPerms {
                read: true,
                write: true,
                delete: true
            }
        );
        assert!(!manager.perms_for("bob").write);
        assert!(manager.perms_for("carol").write);
        assert!(!manager.perms_for("carol").delete);
    }

    #[test]
    fn verbose_defaults_match_python() {
        let dir = write_users("users:\n  alice:\n    write: true\n");
        let manager = PermissionManager::new(Some(&dir.path().join("users.yaml"))).unwrap();
        assert_eq!(
            manager.perms_for("alice"),
            UserPerms {
                read: true,
                write: true,
                delete: false
            }
        );
    }

    #[test]
    fn invalid_compact_character_is_rejected() {
        let dir = write_users("users:\n  alice: rwx\n");
        assert!(PermissionManager::new(Some(&dir.path().join("users.yaml"))).is_err());
    }

    #[test]
    fn missing_wildcard_denies_unlisted_users() {
        let dir = write_users("users:\n  alice: r\n");
        let manager = PermissionManager::new(Some(&dir.path().join("users.yaml"))).unwrap();
        assert_eq!(manager.perms_for("bob"), DENY);
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    fn users_file(body: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("users.yaml");
        std::fs::write(&path, body).unwrap();
        (dir, path)
    }

    fn debug_logs() -> tracing::subscriber::DefaultGuard {
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_writer(std::io::sink)
                .finish(),
        )
    }

    #[test]
    fn users_yaml_rejects_every_bad_shape() {
        for body in [
            "users: [",
            "not-users: {}",
            "users:\n  alice: rwx\n",
            "users:\n  alice: 3\n",
            "users:\n  alice:\n    admin: true\n",
            "users:\n  alice:\n    read: yes\n",
        ] {
            let (_dir, path) = users_file(body);
            assert!(PermissionManager::new(Some(&path)).is_err(), "{body}");
        }
    }

    #[test]
    fn proxy_parser_accepts_ips_cidrs_and_rejects_garbage() {
        let parsed = parse_proxies(&[
            "127.0.0.1".to_string(),
            "10.0.0.0/8".to_string(),
            "::1".to_string(),
        ])
        .unwrap();
        assert_eq!(parsed.len(), 3);
        assert!(parse_proxies(&["not-an-ip".to_string()]).is_err());
        assert!(parse_proxies(&["  ".to_string()]).unwrap().is_empty());
    }

    #[test]
    fn settings_validate_and_hide_internal_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root.clone());
        settings.validate().unwrap();
        assert!(settings.upload_state_dir().is_dir());
        assert!(settings.is_internal_path(&settings.upload_state_dir()));
        assert!(settings.is_internal_path(&settings.trash_dir()));
        assert!(settings.is_internal_path(&settings.tmp_dir));
        assert!(!settings.is_internal_path(&root.join("ordinary.txt")));
        std::fs::write(root.join("ordinary.txt"), b"x").unwrap();
        assert!(!settings.is_internal_path(&root.join("ordinary.txt")));
    }

    #[test]
    fn settings_reject_a_file_as_root() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let mut settings = Settings::new(file.clone());
        assert!(settings.validate().is_err());
    }

    #[cfg(feature = "ldap")]
    #[test]
    fn ldap_config_is_loaded_and_xwing_defaults_are_applied() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let ldap = dir.path().join("ldap.yaml");
        std::fs::write(
            &ldap,
            r#"
ldap:
  url: ldap://127.0.0.1:1389
  base_dn: dc=example,dc=com
  user_filter: "(uid={username})"
  allowed_users: [alice]
  block_plaintext_ldap: false
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  idle_timeout: 900
  secure_cookies: false
"#,
        )
        .unwrap();
        let mut settings = Settings::new(root);
        settings.ldap_config = Some(ldap.clone());
        settings.trusted_auth_proxies = vec!["127.0.0.1/32".parse().unwrap()];
        settings.validate().unwrap();
        assert_eq!(settings.auth_idle_timeout, 900);
        let embedded = settings.embedded_ldap.as_ref().unwrap();
        assert_eq!(embedded.proxy.session_cookie_name, "xwing_session");
        assert_eq!(embedded.proxy.app_name, "X-wing");
        assert_eq!(embedded.proxy.trusted_proxies, vec!["127.0.0.1/32"]);
        assert!(
            embedded
                .proxy
                .static_paths
                .iter()
                .any(|path| path == "/static")
        );
        assert!(
            embedded
                .proxy
                .static_paths
                .iter()
                .any(|path| path == "/_xwing/healthz")
        );
    }

    #[cfg(feature = "ldap")]
    #[test]
    fn invalid_ldap_config_fails_startup() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let ldap = dir.path().join("ldap.yaml");
        std::fs::write(&ldap, "ldap: []\n").unwrap();
        let mut settings = Settings::new(root);
        settings.ldap_config = Some(ldap);
        assert!(settings.validate().is_err());
    }

    #[test]
    fn settings_reject_each_invalid_shape() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();

        let mut settings = Settings::new(root.clone());
        settings.users_config = Some(dir.path().join("missing.yaml"));
        assert!(settings.validate().is_err());

        let bad_yaml = dir.path().join("bad.yaml");
        std::fs::write(&bad_yaml, "users: [").unwrap();
        assert!(PermissionManager::new(Some(&bad_yaml)).is_err());

        let no_users = dir.path().join("nousers.yaml");
        std::fs::write(&no_users, "not-users: {}").unwrap();
        assert!(PermissionManager::new(Some(&no_users)).is_err());

        let mut settings = Settings::new(root.clone());
        settings.trusted_auth_proxies = vec![];
        settings.user_header = "bad header".to_string();
        assert!(settings.validate().is_err());

        let mut settings = Settings::new(root.clone());
        settings.ldap_config = Some(dir.path().join("missing-ldap.yaml"));
        assert!(settings.validate().is_err());

        let mut settings = Settings::new(root.clone());
        settings.tmp_dir = dir.path().join("tmp-file");
        std::fs::write(&settings.tmp_dir, b"x").unwrap();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn permission_manager_without_a_file_is_read_only() {
        let manager = PermissionManager::new(None).unwrap();
        assert!(manager.perms_for("anyone").read);
        assert!(!manager.perms_for("anyone").write);
        manager.replace(Path::new("/missing")).unwrap_err();
    }

    #[test]
    fn permission_manager_handles_a_removed_file_and_replacement() {
        let _logs = debug_logs();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("users.yaml");
        std::fs::write(&path, "users:\n  alice: rw\n").unwrap();
        let manager = PermissionManager::new(Some(&path)).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(manager.perms_for("alice").read);
        let replacement = dir.path().join("replacement.yaml");
        std::fs::write(&replacement, "users:\n  bob: rwd\n").unwrap();
        manager.replace(&replacement).unwrap();
        assert!(manager.perms_for("bob").delete);
    }

    #[test]
    fn yaml_kind_names_are_stable() {
        for (value, name) in [
            (serde_yaml::Value::Null, "null"),
            (serde_yaml::Value::Bool(true), "bool"),
            (serde_yaml::Value::Number(1.into()), "number"),
            (serde_yaml::Value::String("x".into()), "string"),
            (serde_yaml::Value::Sequence(vec![]), "list"),
            (serde_yaml::Value::Mapping(Default::default()), "mapping"),
        ] {
            assert_eq!(yaml_kind(&value), name);
        }
    }

    #[test]
    fn internal_entries_and_relative_paths_are_recognized() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root.clone());
        settings.validate().unwrap();
        assert!(settings.is_internal_entry(&settings.trash_dir()));
        assert!(!settings.is_internal_entry(&root.join("ordinary")));
        assert!(!settings.is_trusted_auth_proxy(None));
        let relative = absolute_parent(Path::new("relative.db")).unwrap();
        assert!(relative.is_absolute());
    }

    #[test]
    fn permission_manager_keeps_the_last_good_table_after_a_bad_edit() {
        let _logs = debug_logs();
        let (_dir, path) = users_file("users:\n  alice: rw\n");
        let manager = PermissionManager::new(Some(&path)).unwrap();
        assert!(manager.perms_for("alice").write);
        std::fs::write(&path, "users:\n  alice: rwx\n").unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(manager.perms_for("alice").write);
        std::fs::write(&path, "users:\n  alice: r\n").unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        assert!(!manager.perms_for("alice").write);
        let replacement = path.with_file_name("replacement.yaml");
        std::fs::write(&replacement, "users:\n  bob: rwd\n").unwrap();
        manager.replace(&replacement).unwrap();
        manager.last_check.store(0, Ordering::Relaxed);
        assert!(manager.perms_for("bob").delete);
    }

    #[test]
    fn permission_manager_reloads_the_watched_file_after_a_replacement() {
        let _logs = debug_logs();
        let (_dir, path) = users_file("users:\n  alice: rw\n");
        let manager = PermissionManager::new(Some(&path)).unwrap();
        let replacement = path.with_file_name("replacement.yaml");
        std::fs::write(&replacement, "users:\n  bob: rwd\n").unwrap();
        manager.replace(&replacement).unwrap();
        manager.last_check.store(0, Ordering::Relaxed);
        assert!(manager.perms_for("bob").delete);
        std::thread::sleep(Duration::from_millis(1100));
        std::fs::write(&path, "users:\n  carol: rw\n").unwrap();
        manager.last_check.store(0, Ordering::Relaxed);
        assert!(manager.perms_for("carol").write);
        assert!(!manager.perms_for("bob").read);
    }

    #[test]
    fn users_config_read_errors_that_are_not_missing_are_reported_as_yaml() {
        let dir = tempfile::tempdir().unwrap();
        let error = PermissionManager::new(Some(dir.path())).unwrap_err();
        assert!(format!("{error:?}").starts_with("UsersYaml"));

        let (_dir, path) = users_file("users:\n  7: r\n");
        let error = PermissionManager::new(Some(&path)).unwrap_err();
        assert!(format!("{error:?}").starts_with("UsersShape"));
    }

    #[test]
    fn yaml_kind_names_a_tagged_value() {
        let tagged: serde_yaml::Value = serde_yaml::from_str("!x 1").unwrap();
        assert_eq!(yaml_kind(&tagged), "tagged value");
    }

    #[test]
    fn permission_manager_survives_stat_and_mtime_failures() {
        let (_dir, path) = users_file("users:\n  alice: rw\n");
        let manager = PermissionManager::new(Some(&path)).unwrap();

        fail_next_modified();
        manager.last_check.store(0, Ordering::Relaxed);
        assert!(manager.perms_for("alice").write);
        manager.last_check.store(0, Ordering::Relaxed);
        assert!(manager.perms_for("alice").write);

        let replacement = path.with_file_name("replacement.yaml");
        std::fs::write(&replacement, "users:\n  bob: rwd\n").unwrap();
        fail_next_metadata();
        manager.replace(&replacement).unwrap();
        assert!(manager.perms_for("bob").delete);
    }

    #[test]
    fn settings_reports_a_root_canonicalize_failure() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        fail_next_canonicalize();
        let error = settings.validate().unwrap_err();
        assert!(format!("{error:?}").starts_with("RootIo"));
    }

    #[test]
    fn settings_rejects_a_missing_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = Settings::new(dir.path().join("missing"));
        let error = settings.validate().unwrap_err();
        assert!(format!("{error:?}").starts_with("InvalidRoot"));
    }

    #[test]
    fn admin_env_fills_an_empty_admin_set() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root.clone());
        set_admin_env(Some(" Alice, ,OPS ".to_string()));
        settings.validate().unwrap();
        assert!(settings.is_admin_user("alice"));
        assert!(settings.is_admin_user("ops"));
        assert_eq!(settings.admin_users.len(), 2);

        let mut explicit = Settings::new(root);
        explicit.admin_users.insert("bob".to_string());
        set_admin_env(Some("carol".to_string()));
        explicit.validate().unwrap();
        assert!(explicit.is_admin_user("bob"));
        assert!(!explicit.is_admin_user("carol"));
        set_admin_env(None);
    }

    #[test]
    fn detect_file_mode_falls_back_when_the_probe_cannot_be_created() {
        let dir = tempfile::tempdir().unwrap();
        assert_ne!(detect_file_mode(dir.path()) & 0o777, 0);
        assert_eq!(detect_file_mode(&dir.path().join("missing")), 0o644);
    }

    #[test]
    fn resolve_for_compare_handles_an_empty_path() {
        assert_eq!(resolve_for_compare(Path::new("")), PathBuf::new());
    }

    #[cfg(feature = "ldap")]
    #[test]
    fn settings_honour_ldap_values_that_need_no_xwing_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let ldap = dir.path().join("ldap.yaml");
        std::fs::write(
            &ldap,
            r#"
ldap:
  url: ldap://127.0.0.1:1389
  base_dn: dc=example,dc=com
  allowed_users: [alice]
  block_plaintext_ldap: false
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  app_name: Custom
  secure_cookies: false
  session_cookie_name: custom_session
  static_paths: ["/static", "/favicon.svg", "/favicon.ico", "/_xwing/healthz", "/_xwing/readyz"]
  trusted_proxies: ["10.0.0.0/8"]
"#,
        )
        .unwrap();
        let mut settings = Settings::new(root);
        settings.ldap_config = Some(ldap);
        settings.validate().unwrap();
        let embedded = settings.embedded_ldap.as_ref().unwrap();
        assert_eq!(embedded.proxy.session_cookie_name, "custom_session");
        assert_eq!(embedded.proxy.app_name, "Custom");
        assert_eq!(embedded.proxy.trusted_proxies, vec!["10.0.0.0/8"]);
        assert_eq!(embedded.proxy.static_paths.len(), 5);
    }

    #[test]
    fn required_auth_defaults_the_audit_database() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.require_auth = true;
        settings.audit_db = None;
        settings.validate().unwrap();
        assert!(
            settings
                .audit_db
                .as_ref()
                .is_some_and(|path| path.ends_with("xwing/audit.db"))
        );
    }

    #[test]
    fn permission_manager_new_tolerates_a_missing_mtime() {
        let (_dir, path) = users_file("users:\n  alice: rw\n");
        fail_next_metadata();
        let manager = PermissionManager::new(Some(&path)).unwrap();
        assert!(manager.state.read().last_mtime.is_none());
        assert!(manager.perms_for("alice").write);
    }

    #[cfg(unix)]
    #[test]
    fn audit_db_paths_are_made_absolute_and_validated() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let audit = dir.path().join("audit.db");
        let mut settings = Settings::new(root.clone());
        settings.audit_db = Some(audit.clone());
        settings.validate().unwrap();
        assert_eq!(settings.audit_db, Some(audit));
        assert_eq!(
            absolute_parent(Path::new("/audit.db")).unwrap(),
            PathBuf::from("/audit.db")
        );

        set_env_override("HOME", Some(dir.path().as_os_str().to_os_string()));
        assert_eq!(expand_home(Path::new("~")), dir.path());
        set_env_override("HOME", Some(dir.path().as_os_str().to_os_string()));
        assert_eq!(
            expand_home(Path::new("~/audit.db")),
            dir.path().join("audit.db")
        );
        assert_eq!(
            expand_home(Path::new("/abs/audit.db")),
            PathBuf::from("/abs/audit.db")
        );

        set_env_override("HOME", Some(dir.path().as_os_str().to_os_string()));
        let mut tilde_settings = Settings::new(root);
        tilde_settings.audit_db = Some(PathBuf::from("~/tilde-audit.db"));
        tilde_settings.validate().unwrap();
        assert_eq!(
            tilde_settings.audit_db,
            Some(dir.path().join("tilde-audit.db"))
        );

        fail_next_current_dir();
        let error = absolute_parent(Path::new("relative.db")).unwrap_err();
        assert!(format!("{error:?}").starts_with("Path"));
    }

    #[test]
    fn relative_audit_db_without_a_current_directory_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.audit_db = Some(PathBuf::from("relative.db"));
        fail_next_current_dir();
        let error = settings.validate().unwrap_err();
        assert!(format!("{error:?}").starts_with("Path"));
    }

    #[test]
    fn tmp_directory_creation_failure_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, b"x").unwrap();
        let mut settings = Settings::new(root);
        settings.tmp_dir = file.join("child");
        let error = settings.validate().unwrap_err();
        assert!(format!("{error:?}").starts_with("Path"));
    }

    #[test]
    fn upload_state_directory_creation_failure_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join(STATE_DIR_NAME), b"x").unwrap();
        let mut settings = Settings::new(root);
        let error = settings.validate().unwrap_err();
        assert!(format!("{error:?}").starts_with("Path"));
    }

    #[test]
    fn missing_home_falls_back_to_the_current_directory() {
        set_env_override("XDG_DATA_HOME", None);
        set_env_override("HOME", None);
        set_env_override("USERPROFILE", None);
        set_env_override("LOCALAPPDATA", None);
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.require_auth = true;
        settings.validate().unwrap();
        assert_eq!(
            settings.audit_db,
            Some(
                PathBuf::from(".")
                    .join(".local/share")
                    .join("xwing/audit.db")
            )
        );
    }

    #[test]
    fn xdg_data_home_wins_for_the_audit_database() {
        set_env_override(
            "XDG_DATA_HOME",
            Some(std::ffi::OsString::from("/custom/xdg")),
        );
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut settings = Settings::new(root);
        settings.require_auth = true;
        settings.validate().unwrap();
        assert_eq!(
            settings.audit_db,
            Some(PathBuf::from("/custom/xdg/xwing/audit.db"))
        );
    }

    #[test]
    fn internal_files_are_recognized_through_both_helpers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let users = dir.path().join("users.yaml");
        std::fs::write(&users, "users:\n  alice: r\n").unwrap();
        let mut settings = Settings::new(root);
        settings.users_config = Some(users.clone());
        settings.validate().unwrap();
        let canonical = settings.users_config.clone().unwrap();
        assert!(settings.is_internal_entry(&canonical));
        assert!(settings.is_internal_path(&users));
        assert!(!settings.is_internal_entry(&canonical.with_file_name("other.yaml")));
    }
}
