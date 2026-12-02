//! A real TLS handshake through `TlsProvider` with the SNI resolver (docs/design-tenant-hosts.md, section 5): the client asking for a name is shown the certificate of that name, and one that
//! trusts only the other certificate cannot connect to it; a certificate added by a refresh is used by the next connection with no restart.

use std::sync::Arc;

use rusty_svc::{HostCert, SniCertResolver, TlsProvider};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;

fn host_cert(host: &str) -> (HostCert, CertificateDer<'static>) {
    let ck = rcgen::generate_simple_self_signed(vec![host.to_owned()]).unwrap();
    let der = ck.cert.der().clone();
    (HostCert { host: host.to_owned(), cert_pem: ck.cert.pem().into_bytes(), key_pem: ck.signing_key.serialize_pem().into_bytes() }, der)
}

fn connector(trusting: &CertificateDer<'static>) -> TlsConnector {
    let mut roots = RootCertStore::empty();
    roots.add(trusting.clone()).unwrap();
    let cfg = ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    TlsConnector::from(Arc::new(cfg))
}

async fn serve(provider: TlsProvider) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else { return };
            let acceptor = provider.acceptor();
            tokio::spawn(async move {
                if let Ok(mut tls) = acceptor.accept(tcp).await {
                    let _ = tls.write_all(b"hi").await;
                    let _ = tls.shutdown().await;
                }
            });
        }
    });
    addr
}

async fn handshake(addr: std::net::SocketAddr, trust: &CertificateDer<'static>, name: &'static str) -> bool {
    let tcp = TcpStream::connect(addr).await.unwrap();
    match connector(trust).connect(ServerName::try_from(name).unwrap(), tcp).await {
        Ok(mut tls) => {
            let mut buf = [0u8; 2];
            tls.read_exact(&mut buf).await.is_ok()
        }
        Err(_) => false,
    }
}

#[tokio::test]
async fn each_name_is_answered_with_its_own_certificate_and_a_new_one_is_used_without_a_restart() {
    let (one, one_der) = host_cert("mail.one.test");
    let (two, two_der) = host_cert("mail.two.test");
    let resolver = Arc::new(SniCertResolver::new());
    resolver.replace(vec![one.clone()], Some("mail.one.test"));
    let addr = serve(TlsProvider::from_resolver(resolver.clone()).unwrap()).await;

    assert!(handshake(addr, &one_der, "mail.one.test").await, "the first name gets its certificate");
    assert!(!handshake(addr, &two_der, "mail.one.test").await, "a client that trusts another certificate cannot");
    // The second name is not held yet: the platform's certificate answers and does not match, so a client that trusts the second one refuses it.
    assert!(!handshake(addr, &two_der, "mail.two.test").await);

    // A refresh adds it: the next connection is the right one.
    resolver.replace(vec![one, two], Some("mail.one.test"));
    assert!(handshake(addr, &two_der, "mail.two.test").await, "the second name now gets its own certificate");
    assert!(handshake(addr, &one_der, "mail.one.test").await, "and the first still does");
}

#[tokio::test]
async fn a_provider_with_host_certificates_keeps_its_own_for_every_other_name() {
    let (base, base_der) = host_cert("mail.one.test");
    let (two, two_der) = host_cert("mail.two.test");
    let own = Arc::new(SniCertResolver::new());
    own.replace(vec![base], Some("mail.one.test"));
    let before = TlsProvider::from_resolver(own).unwrap();
    let hosts = Arc::new(SniCertResolver::new());
    let after = before.with_host_certs(hosts.clone()).unwrap();
    let addr = serve(after).await;

    // Nothing in the set of hosts yet: exactly as before.
    assert!(handshake(addr, &base_der, "mail.one.test").await);
    assert!(!handshake(addr, &two_der, "mail.two.test").await);
    // A host gets its own certificate once it is in the set, and the others still get the provider's own.
    hosts.replace(vec![two], None);
    assert!(handshake(addr, &two_der, "mail.two.test").await);
    assert!(handshake(addr, &base_der, "mail.one.test").await);
    // Removed again: back to what it was.
    hosts.replace(vec![], None);
    assert!(!handshake(addr, &two_der, "mail.two.test").await);
}
