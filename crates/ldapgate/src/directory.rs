//! LDAP directory abstraction and the production LDAP backend.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use ldap3::{Ldap, LdapConnAsync, LdapConnSettings, Scope, SearchEntry};
use rustls::RootCertStore;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use thiserror::Error;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tracing::{debug, warn};

use crate::config::LdapConfig;

const POOL_KEEPALIVE: Duration = Duration::from_secs(300);
const MIN_AUTH_TIME: Duration = Duration::from_millis(500);

#[derive(Clone, Debug)]
pub struct AuthenticatedUser {
    pub username: String,
    pub display_name: Option<String>,
    pub groups: Vec<String>,
    pub dn: Option<String>,
}

#[derive(Debug, Error)]
pub enum DirectoryError {
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("directory unavailable: {0}")]
    Unavailable(String),
    #[error("directory configuration invalid: {0}")]
    Configuration(String),
}

#[async_trait]
pub trait Directory: Send + Sync {
    async fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<AuthenticatedUser, DirectoryError>;
}

pub struct LdapDirectory {
    config: LdapConfig,
    allowed: Option<std::collections::HashSet<String>>,
    pool: ServicePool,
}

impl LdapDirectory {
    pub fn new(config: LdapConfig) -> Result<Self, DirectoryError> {
        let settings = build_settings(&config)?;
        let pool = ServicePool {
            config: config.clone(),
            settings,
            idle: Mutex::new(Vec::new()),
            permits: Arc::new(Semaphore::new(config.pool_size)),
        };
        let allowed = if config.allowed_users.is_empty() {
            None
        } else {
            Some(config.allowed_set())
        };
        Ok(Self {
            config,
            allowed,
            pool,
        })
    }

    async fn authenticate_inner(
        &self,
        username: &str,
        password: &str,
    ) -> Result<AuthenticatedUser, DirectoryError> {
        let started = Instant::now();
        let username = username.trim();
        if username.is_empty()
            || password.is_empty()
            || username.len() > 256
            || password.len() > 1024
        {
            return Err(reject(started).await);
        }
        let normalized = username.to_ascii_lowercase();
        if self
            .allowed
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&normalized))
        {
            debug!("user is not in the LDAPGate allowlist");
            return Err(reject(started).await);
        }

        let mut service = self.pool.acquire().await?;
        let filter = self
            .config
            .user_filter
            .replace("{username}", &escape_filter(username));
        let search = match service.ldap_mut() {
            Some(ldap) => {
                ldap.search(
                    &self.config.base_dn,
                    Scope::Subtree,
                    &filter,
                    vec!["cn", "displayName", "memberOf"],
                )
                .await
            }
            None => return Err(DirectoryError::Unavailable("LDAP connection closed".into())),
        };
        let entries = match search {
            Ok(result) => match result.success() {
                Ok((entries, _)) => entries,
                Err(error) => {
                    service.mark_broken();
                    return Err(DirectoryError::Unavailable(error.to_string()));
                }
            },
            Err(error) => {
                service.mark_broken();
                return Err(DirectoryError::Unavailable(error.to_string()));
            }
        };
        if entries.len() != 1 {
            service.release(true).await;
            if entries.len() > 1 {
                warn!(
                    count = entries.len(),
                    "LDAP user_filter returned multiple entries; refusing a login"
                );
            }
            return Err(reject(started).await);
        }
        let entry = SearchEntry::construct(entries.into_iter().next().expect("one entry"));
        let user_dn = entry.dn.clone();
        let display_name =
            attribute(&entry.attrs, "displayName").or_else(|| attribute(&entry.attrs, "cn"));
        let groups = entry
            .attrs
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("memberOf"))
            .map(|(_, values)| values.clone())
            .unwrap_or_default();

        if let Err(error) = bind_as(&self.pool.settings, &self.config.url, &user_dn, password).await
        {
            service.release(true).await;
            return match error {
                DirectoryError::InvalidCredentials => Err(reject(started).await),
                other => Err(other),
            };
        }

        if let Some(group_dn) = self
            .config
            .group_dn
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            let member = match service.ldap_mut() {
                Some(ldap) => group_contains(ldap, group_dn, &user_dn).await,
                None => Ok(false),
            };
            match member {
                Ok(true) => {}
                Ok(false) => {
                    service.release(true).await;
                    debug!("user is not a member of the required group");
                    return Err(reject(started).await);
                }
                Err(error) => {
                    service.mark_broken();
                    warn!(error = %error, "LDAP group membership search failed");
                    return Err(reject(started).await);
                }
            }
        }
        service.release(true).await;
        pad(started).await;
        Ok(AuthenticatedUser {
            username: normalized,
            display_name,
            groups,
            dn: Some(user_dn),
        })
    }
}

#[async_trait]
impl Directory for LdapDirectory {
    async fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<AuthenticatedUser, DirectoryError> {
        match tokio::time::timeout(
            self.config.connect_timeout(),
            self.authenticate_inner(username, password),
        )
        .await
        {
            Ok(result) => result,
            Err(_) => Err(DirectoryError::Unavailable(
                "LDAP authentication timed out".to_string(),
            )),
        }
    }
}

struct ServicePool {
    config: LdapConfig,
    settings: LdapConnSettings,
    idle: Mutex<Vec<IdleConnection>>,
    permits: Arc<Semaphore>,
}

struct IdleConnection {
    ldap: Ldap,
    since: Instant,
}

struct ServiceConnection<'a> {
    pool: &'a ServicePool,
    ldap: Option<Ldap>,
    permit: Option<OwnedSemaphorePermit>,
    reusable: bool,
}

impl ServicePool {
    async fn acquire(&self) -> Result<ServiceConnection<'_>, DirectoryError> {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| DirectoryError::Unavailable("LDAP pool is closed".to_string()))?;
        loop {
            let idle = {
                let mut idle = self.idle.lock().await;
                idle.pop()
            };
            if let Some(mut connection) = idle {
                if connection.since.elapsed() <= POOL_KEEPALIVE && !connection.ldap.is_closed() {
                    return Ok(ServiceConnection {
                        pool: self,
                        ldap: Some(connection.ldap),
                        permit: Some(permit),
                        reusable: true,
                    });
                }
                let _ = connection.ldap.unbind().await;
                continue;
            }
            let ldap = connect(
                &self.settings,
                &self.config.url,
                &self.config.bind_dn,
                &self.config.bind_password,
            )
            .await?;
            return Ok(ServiceConnection {
                pool: self,
                ldap: Some(ldap),
                permit: Some(permit),
                reusable: true,
            });
        }
    }
}

impl ServiceConnection<'_> {
    fn ldap_mut(&mut self) -> Option<&mut Ldap> {
        self.ldap.as_mut()
    }

    fn mark_broken(&mut self) {
        self.reusable = false;
    }

    async fn release(mut self, reusable: bool) {
        let Some(mut ldap) = self.ldap.take() else {
            return;
        };
        if reusable && self.reusable && !ldap.is_closed() {
            self.pool.idle.lock().await.push(IdleConnection {
                ldap,
                since: Instant::now(),
            });
        } else {
            let _ = ldap.unbind().await;
        }
        drop(self.permit.take());
    }
}

async fn connect(
    settings: &LdapConnSettings,
    url: &str,
    bind_dn: &str,
    bind_password: &str,
) -> Result<Ldap, DirectoryError> {
    let (conn, mut ldap) = LdapConnAsync::with_settings(settings.clone(), url)
        .await
        .map_err(|error| DirectoryError::Unavailable(error.to_string()))?;
    ldap3::drive!(conn);
    if !bind_dn.trim().is_empty() {
        ldap.simple_bind(bind_dn, bind_password)
            .await
            .map_err(|error| DirectoryError::Unavailable(error.to_string()))?
            .success()
            .map_err(|error| DirectoryError::Unavailable(error.to_string()))?;
    }
    Ok(ldap)
}

async fn bind_as(
    settings: &LdapConnSettings,
    url: &str,
    dn: &str,
    password: &str,
) -> Result<(), DirectoryError> {
    let (conn, mut ldap) = LdapConnAsync::with_settings(settings.clone(), url)
        .await
        .map_err(|error| DirectoryError::Unavailable(error.to_string()))?;
    ldap3::drive!(conn);
    let result = ldap
        .simple_bind(dn, password)
        .await
        .map_err(|error| DirectoryError::Unavailable(error.to_string()))?
        .success();
    let outcome = match result {
        Ok(_) => Ok(()),
        Err(ldap3::LdapError::LdapResult { result }) if matches!(result.rc, 32 | 34 | 49) => {
            Err(DirectoryError::InvalidCredentials)
        }
        Err(error) => Err(DirectoryError::Unavailable(error.to_string())),
    };
    let _ = ldap.unbind().await;
    outcome
}

async fn group_contains(
    ldap: &mut Ldap,
    group_dn: &str,
    user_dn: &str,
) -> Result<bool, DirectoryError> {
    let mut entries = search_group(ldap, group_dn, "(objectClass=groupOfNames)").await?;
    if entries.is_empty() {
        entries = search_group(ldap, group_dn, "(objectClass=*)").await?;
    }
    let Some(entry) = entries.into_iter().next() else {
        return Ok(false);
    };
    let entry = SearchEntry::construct(entry);
    let user_dn = normalize_dn(user_dn);
    for attribute_name in ["member", "uniqueMember"] {
        if entry
            .attrs
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(attribute_name))
            .is_some_and(|(_, values)| values.iter().any(|value| normalize_dn(value) == user_dn))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn search_group(
    ldap: &mut Ldap,
    group_dn: &str,
    filter: &str,
) -> Result<Vec<ldap3::ResultEntry>, DirectoryError> {
    match ldap
        .search(
            group_dn,
            Scope::Base,
            filter,
            vec!["member", "uniqueMember"],
        )
        .await
    {
        Ok(result) => match result.success() {
            Ok((entries, _)) => Ok(entries),
            Err(error) if missing_entry(&error) => Ok(Vec::new()),
            Err(error) => Err(DirectoryError::Unavailable(error.to_string())),
        },
        Err(error) => Err(DirectoryError::Unavailable(error.to_string())),
    }
}

fn missing_entry(error: &ldap3::LdapError) -> bool {
    matches!(
        error,
        ldap3::LdapError::LdapResult { result } if matches!(result.rc, 32 | 34)
    )
}

fn attribute(attrs: &HashMap<String, Vec<String>>, name: &str) -> Option<String> {
    attrs
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .and_then(|(_, values)| values.first())
        .cloned()
}

fn normalize_dn(value: &str) -> String {
    value
        .split(',')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(",")
        .to_ascii_lowercase()
}

async fn reject(started: Instant) -> DirectoryError {
    pad(started).await;
    DirectoryError::InvalidCredentials
}

async fn pad(started: Instant) {
    if let Some(remaining) = MIN_AUTH_TIME.checked_sub(started.elapsed()) {
        tokio::time::sleep(remaining).await;
    }
}

fn build_settings(config: &LdapConfig) -> Result<LdapConnSettings, DirectoryError> {
    install_crypto_provider();
    let mut settings = LdapConnSettings::new()
        .set_conn_timeout(config.connect_timeout())
        .set_starttls(config.use_starttls);
    if !config.tls_verify() {
        settings = settings.set_no_tls_verify(true);
    } else if config.url.starts_with("ldaps://") || config.use_starttls {
        settings = settings.set_config(Arc::new(build_tls_config(config)?));
    }
    Ok(settings)
}

#[allow(deprecated)]
fn install_crypto_provider() {
    static PROVIDER: OnceLock<()> = OnceLock::new();
    PROVIDER.get_or_init(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

#[allow(deprecated)]
fn build_tls_config(config: &LdapConfig) -> Result<rustls::ClientConfig, DirectoryError> {
    install_crypto_provider();
    let mut roots = RootCertStore::empty();
    let native = rustls_native_certs::load_native_certs();
    for error in native.errors {
        warn!(error = %error, "could not load a native root certificate");
    }
    let (added, ignored) = roots.add_parsable_certificates(native.certs);
    if added == 0 {
        warn!("no native root certificates were usable for LDAP TLS");
    }
    if ignored > 0 {
        debug!(ignored, "ignored unusable native root certificates");
    }
    if let Some(path) = &config.tls_ca_cert_file {
        let pem = std::fs::read(path).map_err(|error| {
            DirectoryError::Configuration(format!(
                "could not read CA file {}: {error}",
                path.display()
            ))
        })?;
        let mut reader = std::io::BufReader::new(pem.as_slice());
        for certificate in rustls_pemfile::certs(&mut reader) {
            let certificate: CertificateDer<'static> = certificate.map_err(|error| {
                DirectoryError::Configuration(format!("invalid CA certificate: {error}"))
            })?;
            roots.add(certificate).map_err(|error| {
                DirectoryError::Configuration(format!("could not add CA certificate: {error}"))
            })?;
        }
    }
    let builder = rustls::ClientConfig::builder().with_root_certificates(roots);
    if let (Some(cert_path), Some(key_path)) =
        (&config.tls_client_cert_file, &config.tls_client_key_file)
    {
        let cert_pem = std::fs::read(cert_path).map_err(|error| {
            DirectoryError::Configuration(format!(
                "could not read client certificate {}: {error}",
                cert_path.display()
            ))
        })?;
        let mut cert_reader = std::io::BufReader::new(cert_pem.as_slice());
        let certificates = rustls_pemfile::certs(&mut cert_reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| {
                DirectoryError::Configuration(format!("invalid client certificate: {error}"))
            })?;
        let key_pem = std::fs::read(key_path).map_err(|error| {
            DirectoryError::Configuration(format!(
                "could not read client key {}: {error}",
                key_path.display()
            ))
        })?;
        let mut key_reader = std::io::BufReader::new(key_pem.as_slice());
        let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut key_reader)
            .map_err(|error| DirectoryError::Configuration(format!("invalid client key: {error}")))?
            .ok_or_else(|| {
                DirectoryError::Configuration("client key file has no private key".to_string())
            })?;
        return builder
            .with_client_auth_cert(certificates, key)
            .map_err(|error| {
                DirectoryError::Configuration(format!("invalid client certificate/key: {error}"))
            });
    }
    Ok(builder.with_no_client_auth())
}

/// In-memory directory for tests and local development. Never use this as a
/// production password store.
#[derive(Default)]
pub struct StaticDirectory {
    users: HashMap<String, (String, Vec<String>)>,
    unavailable: bool,
}

impl StaticDirectory {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_user(mut self, username: &str, password: &str) -> Self {
        self.users.insert(
            username.to_ascii_lowercase(),
            (password.to_string(), Vec::new()),
        );
        self
    }

    #[must_use]
    pub fn with_group(mut self, username: &str, group: &str) -> Self {
        if let Some((_, groups)) = self.users.get_mut(&username.to_ascii_lowercase()) {
            groups.push(group.to_string());
        }
        self
    }

    #[must_use]
    pub fn unavailable(mut self) -> Self {
        self.unavailable = true;
        self
    }
}

#[async_trait]
impl Directory for StaticDirectory {
    async fn authenticate(
        &self,
        username: &str,
        password: &str,
    ) -> Result<AuthenticatedUser, DirectoryError> {
        if self.unavailable {
            return Err(DirectoryError::Unavailable(
                "static test outage".to_string(),
            ));
        }
        let username = username.trim();
        let Some((expected, groups)) = self.users.get(&username.to_ascii_lowercase()) else {
            return Err(DirectoryError::InvalidCredentials);
        };
        if expected.as_bytes() != password.as_bytes() {
            return Err(DirectoryError::InvalidCredentials);
        }
        Ok(AuthenticatedUser {
            username: username.to_ascii_lowercase(),
            display_name: None,
            groups: groups.clone(),
            dn: None,
        })
    }
}

/// RFC 4515 filter escaping. Escape bytes outside printable ASCII as well, so
/// the resulting filter is safe regardless of how the directory interprets
/// multi-byte UTF-8.
pub fn escape_filter(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'\\' => escaped.push_str("\\5c"),
            b'*' => escaped.push_str("\\2a"),
            b'(' => escaped.push_str("\\28"),
            b')' => escaped.push_str("\\29"),
            0 => escaped.push_str("\\00"),
            0x20..=0x7e => escaped.push(*byte as char),
            other => escaped.push_str(&format!("\\{other:02x}")),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_escaping_covers_rfc4515_and_utf8() {
        assert_eq!(escape_filter("a\\*()\0b"), "a\\5c\\2a\\28\\29\\00b");
        assert_eq!(escape_filter("alice"), "alice");
        assert_eq!(escape_filter("Jörg"), "J\\c3\\b6rg");
    }

    #[tokio::test]
    async fn static_directory_authenticates_and_groups() {
        let directory = StaticDirectory::new()
            .with_user("Alice", "secret")
            .with_group("alice", "CN=xwing,DC=example,DC=com");
        let user = directory.authenticate("ALICE", "secret").await.unwrap();
        assert_eq!(user.username, "alice");
        assert_eq!(user.groups.len(), 1);
        assert!(directory.authenticate("alice", "wrong").await.is_err());
        assert!(directory.authenticate("missing", "secret").await.is_err());
    }

    #[tokio::test]
    async fn static_directory_can_simulate_an_outage() {
        let directory = StaticDirectory::new()
            .with_user("alice", "secret")
            .unavailable();
        assert!(matches!(
            directory.authenticate("alice", "secret").await,
            Err(DirectoryError::Unavailable(_))
        ));
    }

    #[test]
    fn dn_comparison_ignores_case_and_spacing() {
        assert_eq!(
            normalize_dn("cn=Alice, ou=People,dc=Example,dc=COM"),
            "cn=alice,ou=people,dc=example,dc=com"
        );
    }
}
