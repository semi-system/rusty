//! The one place that talks to a certificate authority (ACME, RFC 8555) through `instant-acme`. Everything else in the platform sees only [`Account`], [`Challenges`] and [`Issued`].
//!
//! An order for one host name by HTTP-01: the authority is told the name, it names a token, the token and its key authorization are published through [`Challenges`] (the service answers
//! `GET /.well-known/acme-challenge/<token>` from them), the authority fetches it, and the certificate chain and the private key come back. The tokens are withdrawn whatever the outcome.

use std::path::Path;
use std::time::Duration;

use instant_acme::{AuthorizationStatus, ChallengeType, Identifier, NewAccount, NewOrder, OrderStatus, RetryPolicy};
use rusty_core::{Error, Result};

/// Where the authority's answer to a challenge is published for it to fetch.
pub trait Challenges: Send + Sync {
    /// Answer `GET /.well-known/acme-challenge/<token>` with `key_authorization` from now on.
    fn publish(&self, token: &str, key_authorization: &str);
    /// Stop answering for `token`.
    fn withdraw(&self, token: &str);
}

/// A certificate chain and its private key, both PEM.
pub struct Issued {
    pub cert_pem: String,
    pub key_pem: String,
}

impl std::fmt::Debug for Issued {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the key.
        f.debug_struct("Issued").finish_non_exhaustive()
    }
}

/// An account with the authority.
pub struct Account {
    inner: instant_acme::Account,
    credentials: String,
}

fn fail(what: &'static str, e: impl std::fmt::Display) -> Error {
    // The authority's text may name hosts and URLs: it goes to the log of this process and no further.
    tracing::warn!(error = %e, what, "the certificate authority could not be used");
    Error::storage(what)
}

impl Account {
    /// The account of this platform with the authority at `directory_url`: the one in `saved` (the credentials kept from the first time) or, with none, a new one with `contact` (an e-mail address) that
    /// accepts the authority's terms. `root_pem` names a CA file for an authority that is not publicly trusted (a test server).
    pub async fn open(directory_url: &str, contact: Option<&str>, saved: Option<&str>, root_pem: Option<&Path>) -> Result<Account> {
        let builder = match root_pem {
            Some(p) => instant_acme::Account::builder_with_root(p),
            None => instant_acme::Account::builder(),
        }
        .map_err(|e| fail("the connection to the certificate authority could not be set up", e))?;
        let (inner, credentials) = match saved {
            Some(json) => {
                let creds: instant_acme::AccountCredentials = serde_json::from_str(json).map_err(|e| fail("the saved account is not valid", e))?;
                let account = builder.from_credentials(creds).await.map_err(|e| fail("the saved account was not accepted", e))?;
                (account, json.to_owned())
            }
            None => {
                let mailto = contact.map(|c| format!("mailto:{c}"));
                let contacts: Vec<&str> = mailto.iter().map(String::as_str).collect();
                let (account, creds) = builder
                    .create(&NewAccount { contact: &contacts, terms_of_service_agreed: true, only_return_existing: false }, directory_url.to_owned(), None)
                    .await
                    .map_err(|e| fail("an account could not be made with the certificate authority", e))?;
                (account, serde_json::to_string(&creds).map_err(|e| fail("the account could not be kept", e))?)
            }
        };
        Ok(Account { inner, credentials })
    }

    /// What to keep to open this account again (the account key: seal it before it is stored).
    pub fn credentials_json(&self) -> &str {
        &self.credentials
    }

    /// Order a certificate for `host` by HTTP-01. Fails when the authority refuses the name, cannot fetch the answer, or does not finish in time.
    pub async fn order(&self, host: &str, challenges: &dyn Challenges, patience: Duration) -> Result<Issued> {
        let mut published: Vec<String> = Vec::new();
        let result = self.order_inner(host, challenges, patience, &mut published).await;
        for token in &published {
            challenges.withdraw(token);
        }
        result
    }

    async fn order_inner(&self, host: &str, challenges: &dyn Challenges, patience: Duration, published: &mut Vec<String>) -> Result<Issued> {
        let identifiers = [Identifier::Dns(host.to_owned())];
        let mut order = self.inner.new_order(&NewOrder::new(&identifiers)).await.map_err(|e| fail("the order was refused", e))?;
        let mut authorizations = order.authorizations();
        while let Some(next) = authorizations.next().await {
            let mut authz = next.map_err(|e| fail("an authorization could not be read", e))?;
            match authz.status {
                AuthorizationStatus::Pending => {}
                AuthorizationStatus::Valid => continue,
                _ => return Err(fail("the authority will not authorize this name", "authorization state")),
            }
            let mut challenge = authz.challenge(ChallengeType::Http01).ok_or_else(|| fail("the authority offers no HTTP-01 challenge", "no http-01"))?;
            let token = challenge.token.clone();
            challenges.publish(&token, challenge.key_authorization().as_str());
            published.push(token);
            challenge.set_ready().await.map_err(|e| fail("the challenge could not be started", e))?;
        }
        let policy = RetryPolicy::new().timeout(patience);
        let status = order.poll_ready(&policy).await.map_err(|e| fail("the authority did not validate the name in time", e))?;
        if status != OrderStatus::Ready {
            return Err(fail("the authority did not accept the name", format!("{status:?}")));
        }
        let key_pem = order.finalize().await.map_err(|e| fail("the order could not be finished", e))?;
        let cert_pem = order.poll_certificate(&policy).await.map_err(|e| fail("the certificate was not issued in time", e))?;
        Ok(Issued { cert_pem, key_pem })
    }
}
