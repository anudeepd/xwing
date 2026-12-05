//! Local LDAP server for browser and process tests.
//!
//! Run with LDAP_YAML pointing at a yamldap directory file and LDAP_PORT set.

use std::net::SocketAddr;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let yaml = std::env::var("LDAP_YAML")?;
    let port: u16 = std::env::var("LDAP_PORT")?.parse()?;
    let config =
        yamldap::Config::new(yaml).with_bind_address(SocketAddr::from(([127, 0, 0, 1], port)));
    let server = yamldap::Server::new(config).await?;
    let handle = server.start().await?;
    println!("LDAP_READY {}", handle.local_addr());
    tokio::signal::ctrl_c().await?;
    handle.shutdown().await?;
    Ok(())
}
