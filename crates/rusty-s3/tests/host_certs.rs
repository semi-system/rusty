//! The certificates of the host names in the object store, against a real S3 server (RustFS): written sealed, read back by the source that holds the unsealing key, and a handshake through the resolver
//! they fill uses the right one. An object that does not open, one copied under another name and one with a certificate that does not match its key are skipped and the others are still read.
//!
//! Needs `RUSTY_TEST_S3_ENDPOINT/KEY/SECRET` (skipped without them, a failure when `RUSTY_REQUIRE_S3=1`).

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use rusty_s3::{put_host_cert, Credentials, DirectConnector, S3CertSource, S3Client, S3Config};
use rusty_svc::{CertSource, SniCertResolver};

fn server() -> Option<(String, Credentials)> {
    let get = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    match (get("RUSTY_TEST_S3_ENDPOINT"), get("RUSTY_TEST_S3_KEY"), get("RUSTY_TEST_S3_SECRET")) {
        (Some(e), Some(access_key), Some(secret_key)) => Some((e, Credentials { access_key, secret_key })),
        _ => {
            assert!(std::env::var("RUSTY_REQUIRE_S3").as_deref() != Ok("1"), "RUSTY_REQUIRE_S3=1 but the S3 variables are not set");
            None
        }
    }
}

fn pem(host: &str) -> (String, String) {
    let ck = rcgen::generate_simple_self_signed(vec![host.to_owned()]).unwrap();
    (ck.cert.pem(), ck.signing_key.serialize_pem())
}

#[tokio::test]
async fn sealed_certificates_are_written_read_and_bound_to_their_host_name() {
    let Some((endpoint, creds)) = server() else { return };
    let bucket = format!("rt-certs-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    let cfg = S3Config { endpoint, region: "us-east-1".into(), bucket, prefix: "p".into(), path_style: true, deadline: Duration::from_secs(20) };
    let client = Arc::new(S3Client::new(cfg, creds, Arc::new(DirectConnector { timeout: Duration::from_secs(3) }), None).unwrap());
    client.create_bucket().await.unwrap();
    let (unsealing, sealing) = rusty_seal::generate();
    let unsealer = Arc::new(rusty_seal::Unsealer::new(vec![unsealing]).unwrap());

    let (one_cert, one_key) = pem("mail.one.test");
    let (two_cert, two_key) = pem("mail.two.test");
    put_host_cert(&client, &sealing, "Mail.One.test.", &one_cert, &one_key).await.unwrap();
    put_host_cert(&client, &sealing, "mail.two.test", &two_cert, &two_key).await.unwrap();
    // A certificate that does not belong to its key is refused before it is stored.
    assert!(put_host_cert(&client, &sealing, "bad.test", &one_cert, &two_key).await.is_err());
    assert!(put_host_cert(&client, &sealing, "not a host", &one_cert, &one_key).await.is_err());
    assert!(client.head("certs/bad.test.sealed").await.unwrap().is_none());

    // The stored object is not the key in the clear.
    let raw = client.get("certs/mail.one.test.sealed", None, 1 << 20).await.unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("PRIVATE KEY"));

    // Objects that must be skipped: one copied under another name, garbage, a wrong suffix, and one sealed to a key this service does not hold.
    client.put("certs/mail.three.test.sealed", raw.clone()).await.unwrap();
    client.put("certs/garbage.test.sealed", Bytes::from_static(b"not sealed at all, just text of some length")).await.unwrap();
    client.put("certs/readme.txt", Bytes::from_static(b"hello")).await.unwrap();
    let (_other_unsealing, other_sealing) = rusty_seal::generate();
    let (fc, fk) = pem("foreign.test");
    put_host_cert(&client, &other_sealing, "foreign.test", &fc, &fk).await.unwrap();

    let source = S3CertSource::new(client.clone(), unsealer);
    let mut hosts: Vec<String> = source.certs().await.unwrap().into_iter().map(|c| c.host).collect();
    hosts.sort();
    assert_eq!(hosts, ["mail.one.test", "mail.two.test"], "only what opens, under its own name");

    // They fill the resolver, which answers by name.
    let resolver = SniCertResolver::new();
    let done = resolver.refresh(&source, Some("mail.one.test")).await.unwrap();
    assert_eq!((done.hosts, done.refused.len()), (2, 0));
    use rusty_svc::CertResolver;
    let leaf = |n: &str| resolver.resolve(Some(n)).unwrap().cert[0].as_ref().to_vec();
    assert_ne!(leaf("mail.one.test"), leaf("mail.two.test"));
    assert_eq!(leaf("nobody.test"), leaf("mail.one.test"), "the platform host is the fallback");
}

