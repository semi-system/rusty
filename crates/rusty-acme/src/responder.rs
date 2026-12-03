//! The answers to HTTP-01 challenges (docs/design-tenant-hosts.md, section 5, step 3b-3): while the authority checks a name, `GET /.well-known/acme-challenge/<token>` on port 80 must answer
//! with the key authorization of that token, and nothing else. This is the table of those answers and the one function that reads a request target against it: the listener on port 80 calls [`Responder::answer`]
//! and writes the result. The edge sends this path of any host name here (the edge side is a step of its own).
//!
//! A token is published only while its order is in flight ([`crate::Challenges`] is implemented by [`Responder`], the adapter calls `publish` and `withdraw`), so an old answer does not stay on port 80.

use std::collections::HashMap;
use std::sync::RwLock;

use crate::Challenges;

const PREFIX: &str = "/.well-known/acme-challenge/";

/// The published answers, by token.
#[derive(Default)]
pub struct Responder {
    answers: RwLock<HashMap<String, String>>,
}

impl Responder {
    pub fn new() -> Responder {
        Responder::default()
    }

    /// The body to answer a request target with, if it is a challenge we are answering now. A query string or any other path is not one: `None`.
    pub fn answer(&self, target: &str) -> Option<String> {
        let token = target.strip_prefix(PREFIX)?;
        // Tokens are the authority's: URL-safe base64 characters only. Anything else is not a token we published.
        if token.is_empty() || token.len() > 256 || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return None;
        }
        self.answers.read().unwrap_or_else(|e| e.into_inner()).get(token).cloned()
    }

    /// How many answers are published now.
    pub fn len(&self) -> usize {
        self.answers.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Challenges for Responder {
    fn publish(&self, token: &str, key_authorization: &str) {
        self.answers.write().unwrap_or_else(|e| e.into_inner()).insert(token.to_owned(), key_authorization.to_owned());
    }

    fn withdraw(&self, token: &str) {
        self.answers.write().unwrap_or_else(|e| e.into_inner()).remove(token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_published_token_is_answered_with_its_key_authorization_and_nothing_else() {
        let r = Responder::new();
        assert!(r.is_empty());
        r.publish("tok-ABC_123", "tok-ABC_123.thumbprint");
        assert_eq!(r.answer("/.well-known/acme-challenge/tok-ABC_123").as_deref(), Some("tok-ABC_123.thumbprint"));
        assert_eq!(r.answer("/.well-known/acme-challenge/unknown"), None, "a token we did not publish");
        assert_eq!(r.answer("/.well-known/acme-challenge/"), None, "no token");
        assert_eq!(r.answer("/.well-known/acme-challenge/tok-ABC_123?x=1"), None, "a query is not the token");
        assert_eq!(r.answer("/.well-known/acme-challenge/../../etc/passwd"), None, "a path is not a token");
        assert_eq!(r.answer("/other/tok-ABC_123"), None, "another path is not a challenge");
        assert_eq!(r.answer("/.well-known/acme-challenge/tok%2FABC"), None);
    }

    #[test]
    fn an_answer_is_there_only_while_its_order_is_in_flight() {
        let r = Responder::new();
        r.publish("t1", "t1.k");
        r.publish("t2", "t2.k");
        assert_eq!(r.len(), 2);
        r.withdraw("t1");
        assert_eq!(r.answer("/.well-known/acme-challenge/t1"), None, "withdrawn: no longer answered");
        assert_eq!(r.answer("/.well-known/acme-challenge/t2").as_deref(), Some("t2.k"));
        r.withdraw("t2");
        assert!(r.is_empty());
        r.withdraw("never-published");
        assert!(r.is_empty());
    }

    #[test]
    fn the_authority_and_the_listener_see_the_same_answers() {
        let r = std::sync::Arc::new(Responder::new());
        let for_authority: std::sync::Arc<dyn Challenges> = r.clone();
        for_authority.publish("shared", "shared.key");
        assert_eq!(r.answer("/.well-known/acme-challenge/shared").as_deref(), Some("shared.key"));
    }
}
