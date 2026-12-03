//! The certificates of the host names, sealed (docs/design-tenant-hosts.md, section 5), and where the services read them from. The format is `rusty_svc::seal_host_cert`: the same bytes whether they are an
//! object `certs/<host>.sealed` in the object store (what the `acme` service writes, [`S3CertSource`], [`put_host_cert`]) or a row of `sealed_secrets` (what the admin web writes for a certificate a person uploaded,
//! [`DbCertSource`]). [`CombinedCertSource`] reads both, and an uploaded certificate takes the place of one that was ordered for the same host.
//! An object or a row that does not open, does not parse or names another host is skipped (and counted), never a reason to lose the others.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use rusty_core::Result;
use rusty_store::SealedReader;
use rusty_svc::{clean_host, open_host_cert, open_host_cert_by_id_for, seal_host_cert, CertSource, HostCert, HOST_CERT_ACME_PURPOSE, HOST_CERT_KIND, HOST_CERT_PURPOSE};

use crate::client::S3Client;

const PREFIX: &str = "certs/";
const SUFFIX: &str = ".sealed";
/// The most one certificate object may be (a chain and a key are a few KiB).
const MAX_OBJECT: usize = 256 * 1024;

/// Write (or replace) the certificate of a host in the object store. The certificate and the key are checked to belong together before anything is stored.
pub async fn put_host_cert(client: &S3Client, sealing: &rusty_seal::SealingKey, host: &str, cert_pem: &str, key_pem: &str) -> Result<()> {
    let host = clean_host(host)?;
    rusty_svc::certified_key(cert_pem.as_bytes(), key_pem.as_bytes())?;
    let sealed = seal_host_cert(sealing, &host, cert_pem, key_pem)?;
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
        open_host_cert(&self.unsealer, host, sealed)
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

/// The certificates people uploaded, in `sealed_secrets` (owner kind `hostcert`, the owner id being the id of the host name).
pub struct DbCertSource {
    reader: SealedReader,
    unsealer: Arc<rusty_seal::Unsealer>,
}

impl DbCertSource {
    pub fn new(reader: SealedReader, unsealer: Arc<rusty_seal::Unsealer>) -> DbCertSource {
        DbCertSource { reader, unsealer }
    }
}

#[async_trait]
impl CertSource for DbCertSource {
    async fn certs(&self) -> Result<Vec<HostCert>> {
        let mut out: Vec<HostCert> = Vec::new();
        // Uploaded first: for a host with both, the certificate a person put there wins over the ordered one.
        for purpose in [HOST_CERT_PURPOSE, HOST_CERT_ACME_PURPOSE] {
            for row in self.reader.list_kind(HOST_CERT_KIND, purpose).await? {
                match open_host_cert_by_id_for(&self.unsealer, purpose, row.owner_id, &row.sealed) {
                    Some(c) if out.iter().any(|o| o.host == c.host) => {}
                    Some(c) => out.push(c),
                    None => tracing::warn!("a stored certificate did not open and is skipped"),
                }
            }
        }
        Ok(out)
    }
}

/// Several sources as one: for a host that is in more than one, the earlier source wins (the uploaded certificate before the ordered one). A source that cannot be read is an error of the whole:
/// a host must not lose its uploaded certificate to the ordered one because the database blinked.
pub struct CombinedCertSource(pub Vec<Arc<dyn CertSource>>);

#[async_trait]
impl CertSource for CombinedCertSource {
    async fn certs(&self) -> Result<Vec<HostCert>> {
        let mut out: Vec<HostCert> = Vec::new();
        for s in &self.0 {
            for c in s.certs().await? {
                if !out.iter().any(|o| o.host == c.host) {
                    out.push(c);
                }
            }
        }
        Ok(out)
    }
}
