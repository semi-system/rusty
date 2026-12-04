//! `[blob_api]`: the internal way of the webmail to the blob stores of domains. The IMAP service, which holds the unsealing key, serves it (`listen`); the webmail, which holds no key, asks it (`address`).
//! Both prove themselves with the same token, kept in a file.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Deserialize;

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlobApiConfig {
    /// Where it is served (the IMAP service).
    #[serde(default)]
    pub listen: Option<SocketAddr>,
    /// `host:port` of the service that serves it (the webmail).
    #[serde(default)]
    pub address: Option<String>,
    /// The file of the token both sides hold (32 to 200 letters and digits).
    pub token_file: PathBuf,
    /// DNS names whose addresses may connect to `listen`. Empty: any peer (development). At most 8.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

impl BlobApiConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        let invalid = |why: &str| Err(Error::Invalid(why.to_owned()));
        if self.listen.is_some() == self.address.is_some() {
            return invalid("blob_api needs exactly one of listen (the service that serves it) and address (the one that asks)");
        }
        if let Some(a) = &self.address {
            let ok = a.rsplit_once(':').is_some_and(|(h, p)| crate::config_metrics::host_ok(h) && p.parse::<u16>().is_ok_and(|p| p > 0));
            if !ok {
                return invalid("blob_api.address must be host:port");
            }
        }
        if !self.token_file.is_absolute() {
            return invalid("blob_api.token_file must be an absolute path");
        }
        if self.allowed_hosts.len() > 8 || !self.allowed_hosts.iter().all(|h| crate::config_metrics::host_ok(h)) {
            return invalid("blob_api.allowed_hosts must be at most 8 DNS names");
        }
        Ok(())
    }
}
