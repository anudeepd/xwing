//! A real LDAP server for live xwing tests.

use std::net::SocketAddr;

use tempfile::TempDir;
use yamldap::{Config as YamlConfig, Server, ServerHandle};

pub struct MockLdap {
    pub url: String,
    _handle: ServerHandle,
    _dir: TempDir,
}

impl MockLdap {
    pub async fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("directory.yaml");
        std::fs::write(&path, DIRECTORY).unwrap();
        let config =
            YamlConfig::new(&path).with_bind_address(SocketAddr::from(([127, 0, 0, 1], 0)));
        let server = Server::new(config).await.unwrap();
        let handle = server.start().await.unwrap();
        let url = format!("ldap://{}", handle.local_addr());
        Self {
            url,
            _handle: handle,
            _dir: dir,
        }
    }
}

pub const DIRECTORY: &str = r#"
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
  - dn: "uid=carol,ou=users,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    uid: "carol"
    cn: "Carol Example"
    sn: "Example"
    userPassword: "carol-secret"
  - dn: "uid=dave,ou=users,dc=example,dc=com"
    objectClass: ["top", "person", "inetOrgPerson"]
    uid: "dave"
    cn: "Dave Example"
    sn: "Example"
    userPassword: "dave-secret"
  - dn: "cn=xwing-users,dc=example,dc=com"
    objectClass: ["top", "groupOfNames"]
    cn: "xwing-users"
    member:
      - "uid=alice,ou=users,dc=example,dc=com"
      - "uid=carol,ou=users,dc=example,dc=com"
      - "uid=dave,ou=users,dc=example,dc=com"
"#;

pub fn ldap_yaml(url: &str, idle_timeout: u64) -> String {
    format!(
        r#"
ldap:
  url: {url}
  bind_dn: "cn=svc-xwing,dc=example,dc=com"
  bind_password: "service-password"
  base_dn: "dc=example,dc=com"
  user_filter: "(uid={{username}})"
  group_dn: "cn=xwing-users,dc=example,dc=com"
  timeout: 5
  block_plaintext_ldap: false
  pool_size: 4
proxy:
  secret_key: fixture-only-9876543210-zyxwvutsrqponmlk
  session_ttl: 3600
  idle_timeout: {idle_timeout}
  secure_cookies: false
  app_name: X-wing
"#
    )
}
