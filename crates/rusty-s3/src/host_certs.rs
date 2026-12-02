//! The certificates of the host names, sealed, in the object store (docs/design-tenant-hosts.md, section 5): one object `certs/<host>.sealed` per host, holding `{host, cert_pem, key_pem}` sealed with the
//! platform's sealing key. The seal binds the object to its host name, so an object copied under another name does not open. [`S3CertSource`] is what the services read (through a `CertSource`);
//! [`put_host_cert`] is what the `acme` service writes. An object that does not open, does not parse or names another host is skipped (and counted), never a reason to lose the others.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use rusty_core::{Error, Result};
use rusty_svc::{CertSource, HostCert};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::client::S3Client;

const PREFIX: &str = "certs/";
const SUFFIX: &str = ".sealed";
const KIND: &str = "hostcert";
const PURPOSE: &str = "tls-cert-and-key";
/// The most one certificate object may be (a chain and a key are a few KiB).
const MAX_OBJECT: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
struct Plain {
    host: String,
    cert_pem: String,
    key_pem: String,
}

/// The id a host name is sealed under: the first eight bytes of its SHA-256, as a non-negative number.
fn host_id(host: &str) -> i64 {
    let d = Sha256::digest(host.as_bytes());
    let mut b = [0u8; 8];
    b.copy_from_slice(&d[..8]);
    i64::from_be_bytes(b) & i64::MAX
}

fn clean(host: &str) -> Result<String> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() || h.len() > 253 || !h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') || h.starts_with('.') || h.contains("..") {
        return Err(Error::Invalid("not a host name".into()));
    }
    Ok(h)
}

/// Write (or replace) the certificate of a host. The certificate and the key are checked to belong together before anything is stored.
pub async fn put_host_cert(client: &S3Client, sealing: &rusty_seal::SealingKey, host: &str, cert_pem: &str, key_pem: &str) -> Result<()> {
    let host = clean(host)?;
    rusty_svc::certified_key(cert_pem.as_bytes(), key_pem.as_bytes())?;
    let plain = serde_json::to_vec(&Plain { host: host.clone(), cert_pem: cert_pem.to_owned(), key_pem: key_pem.to_owned() }).map_err(|_| Error::Invalid("certificate".into()))?;
    let sealed = sealing.seal(&rusty_seal::Context::new(KIND, host_id(&host), PURPOSE)?, &plain)?;
    client.put(&format!("{PREFIX}{host}{SUFFIX}"), Bytes::from(sealed)).await?;
    Ok(())
}

/// The certificates in the object store, opened with this service's unsealing key.
pub struct S3CertSource {
    client: Arc<S3Client>,
    unsealer: Arc<rusty_seal::Unsealer>,
}

impl S3CertSource {
    pub fn new(client: Arc<S3Client>, unsealer: Arc<rusty_seal::Unsealer>) -> S3CertSource {
        S3CertSource { client, unsealer }
    }

    fn open(&self, key: &str, sealed: &[u8]) -> Option<HostCert> {
        let host = key.strip_prefix(PREFIX)?.strip_suffix(SUFFIX)?;
        let host = clean(host).ok()?;
        let plain = self.unsealer.unseal(&rusty_seal::Context::new(KIND, host_id(&host), PURPOSE).ok()?, sealed).ok()?;
        let p: Plain = serde_json::from_slice(&plain).ok()?;
        (clean(&p.host).ok()? == host).then(|| HostCert { host, cert_pem: p.cert_pem.into_bytes(), key_pem: p.key_pem.into_bytes() })
    }
}

#[async_trait]
impl CertSource for S3CertSource {
    async fn certs(&self) -> Result<Vec<HostCert>> {
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let page = self.client.list(PREFIX, token.as_deref()).await?;
            for e in page.entries {
                if !e.key.ends_with(SUFFIX) || e.size as usize > MAX_OBJECT {
                    continue;
                }
                let sealed = match self.client.get(&e.key, None, MAX_OBJECT).await {
                    Ok(b) => b,
                    // An object that went away between the listing and the read is not a failure.
                    Err(crate::error::S3Fail::NotFound) => continue,
                    Err(f) => return Err(f.into()),
                };
                match self.open(&e.key, &sealed) {
                    Some(c) => out.push(c),
                    None => tracing::warn!(object = %e.key, "a certificate object did not open and is skipped"),
                }
            }
            match page.next {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
    }
}
