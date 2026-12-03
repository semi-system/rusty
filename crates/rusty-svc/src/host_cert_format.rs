//! How the certificate of a host name is sealed (docs/design-tenant-hosts.md, section 5), the same whether it is kept in the object store (`certs/<host>.sealed`, written by the `acme` service) or in the
//! database (`sealed_secrets`, owner kind `hostcert`, written by the admin web for a certificate a person uploaded). The seal is bound to the host name, so an object or a row copied under another name does not
//! open; the plain text inside names the host once more, and a blob that names another one is refused.

use rusty_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::sni::HostCert;

/// The owner kind and the purpose of the seal (and of the database row).
pub const HOST_CERT_KIND: &str = "hostcert";
pub const HOST_CERT_PURPOSE: &str = "tls-cert-and-key";
/// The purpose of a certificate the `acme` service ordered: a row of its own, so that ordering never writes over a certificate a person uploaded.
pub const HOST_CERT_ACME_PURPOSE: &str = "tls-acme";

#[derive(Serialize, Deserialize)]
struct Plain {
    host: String,
    cert_pem: String,
    key_pem: String,
}

/// A host name as it is kept: lower case, no trailing dot, letters, digits, `-` and `.` only.
pub fn clean_host(host: &str) -> Result<String> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() || h.len() > 253 || !h.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.') || h.starts_with('.') || h.contains("..") {
        return Err(Error::Invalid("not a host name".into()));
    }
    Ok(h)
}

/// The id a host name is sealed under: the first eight bytes of its SHA-256, as a non-negative number (the database computes the same one in `rs_host_id`).
pub fn host_id(host: &str) -> i64 {
    let d = Sha256::digest(host.as_bytes());
    let b: [u8; 8] = d.first_chunk::<8>().copied().unwrap_or_default();
    i64::from_be_bytes(b) & i64::MAX
}

/// Seal the certificate and key of `host`.
pub fn seal_host_cert(sealing: &rusty_seal::SealingKey, host: &str, cert_pem: &str, key_pem: &str) -> Result<Vec<u8>> {
    seal_host_cert_for(sealing, HOST_CERT_PURPOSE, host, cert_pem, key_pem)
}

/// [`seal_host_cert`] under a purpose ([`HOST_CERT_PURPOSE`] or [`HOST_CERT_ACME_PURPOSE`]).
pub fn seal_host_cert_for(sealing: &rusty_seal::SealingKey, purpose: &str, host: &str, cert_pem: &str, key_pem: &str) -> Result<Vec<u8>> {
    let host = clean_host(host)?;
    let plain = serde_json::to_vec(&Plain { host: host.clone(), cert_pem: cert_pem.to_owned(), key_pem: key_pem.to_owned() }).map_err(|_| Error::Invalid("certificate".into()))?;
    sealing.seal(&rusty_seal::Context::new(HOST_CERT_KIND, host_id(&host), purpose)?, &plain)
}

/// Open what [`seal_host_cert`] made for `host`; `None` when it does not open (another key, another name, changed) or names another host inside.
pub fn open_host_cert(unsealer: &rusty_seal::Unsealer, host: &str, sealed: &[u8]) -> Option<HostCert> {
    let host = clean_host(host).ok()?;
    let plain = unsealer.unseal(&rusty_seal::Context::new(HOST_CERT_KIND, host_id(&host), HOST_CERT_PURPOSE).ok()?, sealed).ok()?;
    let p: Plain = serde_json::from_slice(&plain).ok()?;
    (clean_host(&p.host).ok()? == host).then(|| HostCert { host, cert_pem: p.cert_pem.into_bytes(), key_pem: p.key_pem.into_bytes() })
}

/// Open a blob whose host is not known (a database row has only the id): the plain text names the host and its id must be the one the blob was sealed under.
pub fn open_host_cert_by_id(unsealer: &rusty_seal::Unsealer, id: i64, sealed: &[u8]) -> Option<HostCert> {
    open_host_cert_by_id_for(unsealer, HOST_CERT_PURPOSE, id, sealed)
}

/// [`open_host_cert_by_id`] under a purpose.
pub fn open_host_cert_by_id_for(unsealer: &rusty_seal::Unsealer, purpose: &str, id: i64, sealed: &[u8]) -> Option<HostCert> {
    // The seal is bound to the id, so the host cannot be guessed from the blob: try it with the id and read the name from inside.
    let plain = unsealer.unseal(&rusty_seal::Context::new(HOST_CERT_KIND, id, purpose).ok()?, sealed).ok()?;
    let p: Plain = serde_json::from_slice(&plain).ok()?;
    let host = clean_host(&p.host).ok()?;
    (host_id(&host) == id).then(|| HostCert { host, cert_pem: p.cert_pem.into_bytes(), key_pem: p.key_pem.into_bytes() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_certificate_opens_for_its_own_host_only_and_the_id_names_it() {
        let (unsealing, sealing) = rusty_seal::generate();
        let unsealer = rusty_seal::Unsealer::new(vec![unsealing]).unwrap();
        let sealed = seal_host_cert(&sealing, "Mail.One.test.", "CERT", "KEY").unwrap();
        let c = open_host_cert(&unsealer, "mail.one.test", &sealed).unwrap();
        assert_eq!((c.host.as_str(), &c.cert_pem[..], &c.key_pem[..]), ("mail.one.test", &b"CERT"[..], &b"KEY"[..]));
        assert!(open_host_cert(&unsealer, "mail.two.test", &sealed).is_none(), "copied under another name: it does not open");
        assert_eq!(open_host_cert_by_id(&unsealer, host_id("mail.one.test"), &sealed).unwrap().host, "mail.one.test");
        assert!(open_host_cert_by_id(&unsealer, host_id("mail.two.test"), &sealed).is_none());
        let (_, other) = rusty_seal::generate();
        assert!(open_host_cert(&unsealer, "mail.one.test", &seal_host_cert(&other, "mail.one.test", "C", "K").unwrap()).is_none(), "sealed to a key this service does not hold");
        assert!(host_id("mail.one.test") >= 0);
        assert!(clean_host("not a host").is_err() && clean_host("").is_err() && clean_host("a..b").is_err());
    }
}
