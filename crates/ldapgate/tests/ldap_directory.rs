use std::net::SocketAddr;
use std::time::Duration;

use ldapgate::{Directory, DirectoryError, LdapConfig, LdapDirectory};
use tempfile::TempDir;
use yamldap::{Config as YamlConfig, Server, ServerHandle};

struct MockLdap {
    handle: ServerHandle,
    _dir: TempDir,
    url: String,
}

impl MockLdap {
    async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("directory.yaml");
        std::fs::write(&path, DIRECTORY).unwrap();
        let config =
            YamlConfig::new(&path).with_bind_address(SocketAddr::from(([127, 0, 0, 1], 0)));
        let server = Server::new(config).await.unwrap();
        let handle = server.start().await.unwrap();
        let url = format!("ldap://{}", handle.local_addr());
        Self {
            handle,
            _dir: dir,
            url,
        }
    }
}

const DIRECTORY: &str = r#"
directory:
  base_dn: "dc=example,dc=com"
entries:
  - dn: "dc=example,dc=com"
    objectClass: ["top", "domain"]
    dc: "example"
  - dn: "cn=svc-xwing,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    cn: "svc-xwing"
    sn: "Service"
    userPassword: "service-password"
  - dn: "ou=users,dc=example,dc=com"
    objectClass: ["top", "organizationalUnit"]
    ou: "users"
  - dn: "uid=alice,ou=users,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    uid: "alice"
    cn: "Alice Example"
    displayName: "Alice Example"
    sn: "Example"
    userPassword: "alice-secret"
  - dn: "uid=bob,ou=users,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    uid: "bob"
    cn: "Bob Example"
    sn: "Example"
    userPassword: "bob-secret"
  - dn: "cn=xwing-users,dc=example,dc=com"
    objectClass: ["top", "groupOfNames"]
    cn: "xwing-users"
    member: ["uid=alice,ou=users,dc=example,dc=com"]
"#;

fn config(url: &str) -> LdapConfig {
    serde_yaml::from_str(&format!(
        r#"
url: {url}
bind_dn: "cn=svc-xwing,dc=example,dc=com"
bind_password: "service-password"
base_dn: "dc=example,dc=com"
user_filter: "(uid={{username}})"
group_dn: "cn=xwing-users,dc=example,dc=com"
timeout: 5
block_plaintext_ldap: false
pool_size: 2
"#
    ))
    .unwrap()
}

fn directory(server: &MockLdap) -> LdapDirectory {
    LdapDirectory::new(config(&server.url)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticates_against_a_real_directory_and_checks_groups() {
    let server = MockLdap::start().await;
    let directory = directory(&server);
    let user = directory
        .authenticate("alice", "alice-secret")
        .await
        .unwrap();
    assert_eq!(user.username, "alice");
    assert_eq!(user.display_name.as_deref(), Some("Alice Example"));
    assert!(user.dn.as_deref().unwrap().contains("uid=alice"));

    let user = directory
        .authenticate("ALICE", "alice-secret")
        .await
        .unwrap();
    assert_eq!(user.username, "alice");

    assert!(matches!(
        directory.authenticate("alice", "wrong").await,
        Err(DirectoryError::InvalidCredentials)
    ));
    assert!(matches!(
        directory.authenticate("missing", "alice-secret").await,
        Err(DirectoryError::InvalidCredentials)
    ));
    assert!(matches!(
        directory.authenticate("bob", "bob-secret").await,
        Err(DirectoryError::InvalidCredentials)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allowlist_blocks_before_the_directory() {
    let server = MockLdap::start().await;
    let mut config = config(&server.url);
    config.group_dn = None;
    config.allowed_users = vec!["alice".to_string()];
    let directory = LdapDirectory::new(config).unwrap();
    directory
        .authenticate("alice", "alice-secret")
        .await
        .unwrap();
    assert!(matches!(
        directory.authenticate("bob", "bob-secret").await,
        Err(DirectoryError::InvalidCredentials)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ambiguous_filter_is_rejected() {
    let server = MockLdap::start().await;
    let mut config = config(&server.url);
    config.group_dn = None;
    config.allowed_users = vec!["alice".to_string()];
    config.user_filter = "(objectClass=person)".to_string();
    let directory = LdapDirectory::new(config).unwrap();
    assert!(matches!(
        directory.authenticate("alice", "alice-secret").await,
        Err(DirectoryError::InvalidCredentials)
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stopped_directory_is_reported_as_unavailable() {
    let server = MockLdap::start().await;
    let directory = directory(&server);
    directory
        .authenticate("alice", "alice-secret")
        .await
        .unwrap();
    server.handle.shutdown().await.unwrap();
    let error = directory
        .authenticate("alice", "alice-secret")
        .await
        .unwrap_err();
    assert!(matches!(error, DirectoryError::Unavailable(_)), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_logins_share_the_bounded_pool() {
    let server = MockLdap::start().await;
    let directory = std::sync::Arc::new(directory(&server));
    let tasks = (0..8)
        .map(|_| {
            let directory = directory.clone();
            tokio::spawn(async move { directory.authenticate("alice", "alice-secret").await })
        })
        .collect::<Vec<_>>();
    for task in tasks {
        let user = task.await.unwrap().unwrap();
        assert_eq!(user.username, "alice");
    }
    tokio::time::sleep(Duration::from_millis(10)).await;
}
