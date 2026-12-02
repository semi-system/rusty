//! The check of a certificate that a person uploads for a host name (docs/design-tenant-hosts.md, section 5): it must be a chain of certificates in PEM whose first one covers the name, is in its
//! validity period, and whose private key matches. Nothing that fails is stored. The answers are fixed words, never text taken from the file.

use rusty_core::{Error, Result};
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::tls::{certified_key, parse_cert_chain};

/// What a good certificate says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    /// When it ends (unix seconds).
    pub not_after: i64,
    /// The DNS names it covers.
    pub names: Vec<String>,
}

fn bad(why: &'static str) -> Error {
    Error::Invalid(why.into())
}

/// Whether a name of the certificate (`mail.example.org` or `*.example.org`) covers `host`: a wildcard covers one label and only the leftmost one.
fn covers(pattern: &str, host: &str) -> bool {
    let (p, h) = (pattern.trim_end_matches('.').to_ascii_lowercase(), host.trim_end_matches('.').to_ascii_lowercase());
    match p.strip_prefix("*.") {
        Some(rest) => h.split_once('.').is_some_and(|(label, tail)| !label.is_empty() && tail == rest),
        None => p == h,
    }
}

/// Check a certificate and key for `host` at `now` (unix seconds). `Error::Invalid` with one of: `the certificate is not a PEM chain`, `the private key does not match the certificate`,
/// `the certificate does not cover the host name`, `the certificate is not valid yet`, `the certificate has expired`.
pub fn check_host_cert(host: &str, cert_pem: &[u8], key_pem: &[u8], now: i64) -> Result<CertInfo> {
    let chain = parse_cert_chain(cert_pem).map_err(|_| bad("the certificate is not a PEM chain"))?;
    let leaf = chain.first().ok_or_else(|| bad("the certificate is not a PEM chain"))?;
    let (_, cert) = X509Certificate::from_der(leaf.as_ref()).map_err(|_| bad("the certificate is not a PEM chain"))?;
    certified_key(cert_pem, key_pem).map_err(|_| bad("the private key does not match the certificate"))?;

    let mut names: Vec<String> = Vec::new();
    if let Ok(Some(san)) = cert.subject_alternative_name() {
        for n in &san.value.general_names {
            if let GeneralName::DNSName(d) = n {
                names.push((*d).to_ascii_lowercase());
            }
        }
    }
    if !names.iter().any(|n| covers(n, host)) {
        return Err(bad("the certificate does not cover the host name"));
    }
    let validity = cert.validity();
    if now < validity.not_before.timestamp() {
        return Err(bad("the certificate is not valid yet"));
    }
    let not_after = validity.not_after.timestamp();
    if now > not_after {
        return Err(bad("the certificate has expired"));
    }
    Ok(CertInfo { not_after, names })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make(names: &[&str], not_before: (i32, u8, u8), not_after: (i32, u8, u8)) -> (String, String) {
        let mut params = rcgen::CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).unwrap();
        params.not_before = rcgen::date_time_ymd(not_before.0, not_before.1, not_before.2);
        params.not_after = rcgen::date_time_ymd(not_after.0, not_after.1, not_after.2);
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = params.self_signed(&key).unwrap();
        (cert.pem(), key.serialize_pem())
    }

    // 2030-01-01 and 2040-01-01 around a clock of 2035.
    const NOW: i64 = 2_051_222_400;

    fn words(r: Result<CertInfo>) -> String {
        match r {
            Err(Error::Invalid(w)) => w,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_good_certificate_is_accepted_and_says_when_it_ends_and_what_it_covers() {
        let (c, k) = make(&["mail.one.test", "*.wild.test"], (2030, 1, 1), (2040, 1, 1));
        let info = check_host_cert("Mail.One.test", c.as_bytes(), k.as_bytes(), NOW).unwrap();
        assert_eq!(info.names, ["mail.one.test", "*.wild.test"]);
        assert_eq!(info.not_after, 2_208_988_800, "2040-01-01");
        // A wildcard covers one label of its zone and no more.
        assert!(check_host_cert("mail.wild.test", c.as_bytes(), k.as_bytes(), NOW).is_ok());
        assert_eq!(words(check_host_cert("a.b.wild.test", c.as_bytes(), k.as_bytes(), NOW)), "the certificate does not cover the host name");
        assert_eq!(words(check_host_cert("wild.test", c.as_bytes(), k.as_bytes(), NOW)), "the certificate does not cover the host name");
    }

    #[test]
    fn what_is_wrong_is_one_fixed_word_and_nothing_of_the_file_is_echoed() {
        let (c, k) = make(&["mail.one.test"], (2030, 1, 1), (2040, 1, 1));
        let (_, other_key) = make(&["x.test"], (2030, 1, 1), (2040, 1, 1));
        assert_eq!(words(check_host_cert("mail.two.test", c.as_bytes(), k.as_bytes(), NOW)), "the certificate does not cover the host name");
        assert_eq!(words(check_host_cert("mail.one.test", c.as_bytes(), other_key.as_bytes(), NOW)), "the private key does not match the certificate");
        assert_eq!(words(check_host_cert("mail.one.test", b"not pem", k.as_bytes(), NOW)), "the certificate is not a PEM chain");
        assert_eq!(words(check_host_cert("mail.one.test", c.as_bytes(), b"garbage", NOW)), "the private key does not match the certificate");
        assert_eq!(words(check_host_cert("mail.one.test", c.as_bytes(), k.as_bytes(), 1_800_000_000)), "the certificate is not valid yet");
        assert_eq!(words(check_host_cert("mail.one.test", c.as_bytes(), k.as_bytes(), 2_300_000_000)), "the certificate has expired");
    }
}
