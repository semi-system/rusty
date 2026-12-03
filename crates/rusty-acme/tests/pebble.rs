//! The order of a certificate by HTTP-01 against a real ACME server, Pebble (the Let's Encrypt project's test server): an account is made and opened again from what was kept, the authority fetches the answer
//! the test publishes and issues a certificate that covers the name, is valid and matches its key, and a name the authority cannot validate fails and leaves nothing published.
//!
//! Needs Pebble running on this machine's network (`docker run --network host --add-host acme.test:127.0.0.1 -e PEBBLE_VA_NOSLEEP=1 ghcr.io/letsencrypt/pebble:latest -config /test/config/pebble-config.json`) and
//! `RUSTY_TEST_ACME_DIRECTORY` (`https://localhost:14000/dir`), `RUSTY_TEST_ACME_ROOT` (the file of `pebble.minica.pem`) and `RUSTY_TEST_ACME_HOST` (`acme.test`). Without them the test is skipped, unless
//! `RUSTY_REQUIRE_ACME=1` (CI), where it is a failure. Pebble asks for HTTP-01 on port 5002.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusty_acme::{Account, Challenges};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct Env {
    directory: String,
    root: PathBuf,
    host: String,
}

fn env() -> Option<Env> {
    let get = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    match (get("RUSTY_TEST_ACME_DIRECTORY"), get("RUSTY_TEST_ACME_ROOT"), get("RUSTY_TEST_ACME_HOST")) {
        (Some(directory), Some(root), Some(host)) => Some(Env { directory, root: PathBuf::from(root), host }),
        _ => {
            assert!(std::env::var("RUSTY_REQUIRE_ACME").as_deref() != Ok("1"), "RUSTY_REQUIRE_ACME=1 but the ACME variables are not set");
            None
        }
    }
}

/// The answers a responder gives, and what was asked of it.
#[derive(Default)]
struct Answers {
    tokens: Mutex<HashMap<String, String>>,
    served: AtomicUsize,
}

impl Challenges for Answers {
    fn publish(&self, token: &str, key_authorization: &str) {
        self.tokens.lock().unwrap().insert(token.to_owned(), key_authorization.to_owned());
    }

    fn withdraw(&self, token: &str) {
        self.tokens.lock().unwrap().remove(token);
    }
}

/// `GET /.well-known/acme-challenge/<token>` on port 5002, as the service will answer it.
async fn respond(answers: Arc<Answers>) {
    let listener = TcpListener::bind("0.0.0.0:5002").await.expect("port 5002 for the HTTP-01 challenge is free");
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = listener.accept().await else { return };
            let answers = answers.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = tcp.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let token = head.lines().next().and_then(|l| l.strip_prefix("GET /.well-known/acme-challenge/")).and_then(|r| r.split(' ').next()).map(str::to_owned);
                let body = token.and_then(|t| answers.tokens.lock().unwrap().get(&t).cloned());
                let reply = match body {
                    Some(b) => {
                        answers.served.fetch_add(1, Ordering::SeqCst);
                        format!("HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len())
                    }
                    None => "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_owned(),
                };
                let _ = tcp.write_all(reply.as_bytes()).await;
                let _ = tcp.shutdown().await;
            });
        }
    });
}

#[tokio::test]
async fn an_order_by_http_01_ends_in_a_valid_certificate_for_the_name_and_a_name_that_cannot_be_validated_fails_clean() {
    let Some(env) = env() else { return };
    let answers = Arc::new(Answers::default());
    respond(answers.clone()).await;

    // A new account, and the same one opened again from what was kept.
    let account = Account::open(&env.directory, Some("ops@acme.test"), None, Some(&env.root)).await.expect("an account with the authority");
    let kept = account.credentials_json().to_owned();
    assert!(!kept.is_empty());
    let again = Account::open(&env.directory, None, Some(&kept), Some(&env.root)).await.expect("the kept account is accepted");
    assert_eq!(again.credentials_json(), kept);
    assert!(Account::open(&env.directory, None, Some("not json"), Some(&env.root)).await.is_err());

    // The order: the authority fetches the answer, and the certificate is for the name, in its validity, with a key that matches.
    let issued = again.order(&env.host, &*answers, Duration::from_secs(60)).await.expect("a certificate");
    assert!(answers.served.load(Ordering::SeqCst) >= 1, "the authority fetched the answer");
    assert!(answers.tokens.lock().unwrap().is_empty(), "the answers were withdrawn");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let info = rusty_svc::check_host_cert(&env.host, issued.cert_pem.as_bytes(), issued.key_pem.as_bytes(), now).expect("it passes the same check as an uploaded one");
    assert!(info.not_after > now + 86_400, "valid for days at least: {}", info.not_after);
    assert!(!format!("{issued:?}").contains("PRIVATE"), "the key never shows in Debug");

    // A name the authority cannot validate (it does not resolve): the order fails, and nothing stays published.
    let before = answers.served.load(Ordering::SeqCst);
    let err = again.order("nowhere.invalid", &*answers, Duration::from_secs(20)).await;
    assert!(err.is_err(), "no certificate for a name that does not resolve");
    assert_eq!(answers.served.load(Ordering::SeqCst), before, "the authority never reached the answer");
    assert!(answers.tokens.lock().unwrap().is_empty());
}
