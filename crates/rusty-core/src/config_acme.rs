//! `[acme]`: the certificate service (docs/design-tenant-hosts.md, section 5). It orders and renews the certificates of the host names by HTTP-01 and answers the challenges on its own listener,
//! which the edge sends `/.well-known/acme-challenge/` to. The accepted-peer rules are those of every service behind the edge.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use serde::Deserialize;

use crate::{Error, Result};

fn d_listen() -> SocketAddr {
    SocketAddr::from((Ipv4Addr::UNSPECIFIED, 8089))
}

fn d_directory() -> String {
    "https://acme-v02.api.letsencrypt.org/directory".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcmeConfig {
    /// The certificate authority's directory (Let's Encrypt by default).
    #[serde(default = "d_directory")]
    pub directory_url: String,
    /// The e-mail the authority writes to about the account.
    #[serde(default)]
    pub contact: Option<String>,
    /// The platform's public addresses: a name is ordered only when every address it resolves to is one of these.
    pub public_ips: Vec<IpAddr>,
    /// Where the answers to the challenges are served (the edge sends them here).
    #[serde(default = "d_listen")]
    pub listen: SocketAddr,
    /// The networks that may connect (the edge). Empty: any peer (development). At most 16 blocks, none that holds every address.
    #[serde(default)]
    pub allowed_peers: Vec<crate::cidr::Cidr>,
    /// DNS names whose addresses may connect as well, resolved again every few seconds. At most 8.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// Where the account with the authority is kept between starts (0600, made on the first start): the account key. Losing it only makes a new account.
    pub account_file: PathBuf,
    /// A CA file for a certificate authority that is not publicly trusted (a test server).
    #[serde(default)]
    pub root_ca: Option<PathBuf>,
}

impl AcmeConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        let invalid = |why: &str| Err(Error::Invalid(why.to_owned()));
        let url = &self.directory_url;
        if !url.starts_with("https://") || url.len() > 200 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return invalid("acme.directory_url must be an https URL of at most 200 characters");
        }
        if let Some(c) = &self.contact {
            if c.len() > 254 || c.split_once('@').is_none_or(|(l, d)| l.is_empty() || d.is_empty()) || c.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
                return invalid("acme.contact must be an e-mail address");
            }
        }
        if !self.account_file.is_absolute() {
            return invalid("acme.account_file must be an absolute path");
        }
        if self.public_ips.is_empty() || self.public_ips.len() > 16 {
            return invalid("acme.public_ips must hold the 1 to 16 public addresses of the platform");
        }
        if self.allowed_peers.len() > 16 || self.allowed_peers.iter().any(|c| c.is_everything()) {
            return invalid("acme.allowed_peers must be at most 16 address blocks and none may hold every address (leave it empty to allow any peer)");
        }
        if self.allowed_hosts.len() > 8 || !self.allowed_hosts.iter().all(|h| crate::config_metrics::host_ok(h)) {
            return invalid("acme.allowed_hosts must be at most 8 DNS names");
        }
        Ok(())
    }
}
