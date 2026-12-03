//! The command layer of `rustyctl` against the Directory facade, on every backend.

mod common;

use std::time::Duration;

use common::{for_each_backend, Backend};
use rusty_ctl::{Command, PasswordSource};
use rusty_directory::{Authenticator, LocalAuthenticator, Resolved};

fn dom_add(n: &str) -> Command {
    Command::DomainAdd { name: n.into(), mail_host: None, admin_host: None }
}
fn acc_add(a: &str, p: PasswordSource) -> Command {
    Command::AccountAdd { addr: a.into(), password: p }
}
fn set_pw(a: &str) -> Command {
    Command::AccountSetPassword { addr: a.into(), password: PasswordSource::Stdin }
}

async fn auth(b: &Backend) -> LocalAuthenticator {
    LocalAuthenticator::new(b.dir.clone()).await.unwrap()
}

#[tokio::test]
async fn domain_and_account_then_login_works_and_a_wrong_password_fails() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        b.run(acc_add("Alice@Example.COM", PasswordSource::Stdin), &["correct-horse"]).await.unwrap();
        let a = auth(&b).await;
        let id = a.verify("alice@example.com", "correct-horse").await.unwrap();
        assert!(id.is_some());
        assert_eq!(a.verify("alice@example.com", "wrong-horse").await.unwrap(), None);
        // The mailbox and the five system folders exist (the account is usable at once).
        assert_eq!(b.count("mailboxes").await, 1);
    })
    .await;
}

#[tokio::test]
async fn passwords_never_appear_in_any_output_or_error() {
    for_each_backend(|b| async move {
        let secret = "Sup3r-Secret-Value";
        let mut seen = Vec::new();
        b.run(dom_add("example.com"), &[]).await.unwrap();
        for r in [
            b.run(acc_add("a@example.com", PasswordSource::Prompt), &[secret]).await,
            b.run(acc_add("a@example.com", PasswordSource::Prompt), &[secret]).await, // duplicate
            b.run(acc_add("a@nodomain.test", PasswordSource::Prompt), &[secret]).await,
            b.run(set_pw("a@example.com"), &[secret]).await,
            b.run(set_pw("zz@example.com"), &[secret]).await,
        ] {
            match r {
                Ok(o) => seen.push(format!("{} {}", o.text, o.json)),
                Err(e) => seen.push(format!("{e} {e:?}")),
            }
        }
        for s in seen {
            assert!(!s.contains(secret), "password echoed: {s}");
        }
    })
    .await;
}

#[tokio::test]
async fn too_short_a_password_is_refused_without_creating_the_account() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        let e = b.run(acc_add("a@example.com", PasswordSource::Stdin), &["short"]).await.unwrap_err();
        assert_eq!(e.exit, 1);
        assert!(!e.to_string().contains("short\""), "{e}");
        assert_eq!(b.count("accounts").await, 0);
    })
    .await;
}

#[tokio::test]
async fn idn_domains_and_addresses_are_normalised() {
    for_each_backend(|b| async move {
        let o = b.run(dom_add("BÜCHER.example"), &[]).await.unwrap();
        assert!(o.text.contains("xn--bcher-kva.example"), "{}", o.text);
        b.run(acc_add("Ünal@bücher.example", PasswordSource::None), &[]).await.unwrap();
        let l = b.run(Command::AccountList { domain: Some("BÜCHER.example".into()) }, &[]).await.unwrap();
        assert!(l.text.starts_with("ünal@xn--bcher-kva.example\tactive"), "{}", l.text);
        // The same address in another spelling is a duplicate, not a second account.
        assert!(b.run(acc_add("ÜNAL@xn--bcher-kva.example", PasswordSource::None), &[]).await.is_err());
        assert_eq!(b.count("accounts").await, 1);
    })
    .await;
}

#[tokio::test]
async fn duplicates_are_clean_errors_not_panics() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        let e = b.run(dom_add("EXAMPLE.com"), &[]).await.unwrap_err();
        assert_eq!((e.exit, e.message.as_str()), (1, "domain: already exists"));
        b.run(acc_add("a@example.com", PasswordSource::None), &[]).await.unwrap();
        let e = b.run(acc_add("A@example.com", PasswordSource::None), &[]).await.unwrap_err();
        assert_eq!(e.exit, 1);
        assert!(e.message.contains("already used"), "{}", e.message);
        assert_eq!(b.count("accounts").await, 1);
    })
    .await;
}

#[tokio::test]
async fn account_in_a_missing_domain_fails_and_creates_nothing() {
    for_each_backend(|b| async move {
        let e = b.run(acc_add("a@nowhere.test", PasswordSource::None), &[]).await.unwrap_err();
        assert_eq!(e.exit, 1);
        assert!(e.message.contains("domain: not found"), "{}", e.message);
        assert_eq!((b.count("accounts").await, b.count("mailboxes").await, b.count("aliases").await), (0, 0, 0));
        // Malformed addresses are refused before anything else.
        for bad in ["no-at-sign", "a b@example.com", "@example.com", "a@"] {
            assert!(b.run(acc_add(bad, PasswordSource::None), &[]).await.is_err(), "{bad}");
        }
    })
    .await;
}

#[tokio::test]
async fn first_account_gets_postmaster_and_abuse_aliases() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        let o = b.run(acc_add("alice@example.com", PasswordSource::None), &[]).await.unwrap();
        assert!(o.text.contains("postmaster@example.com"), "{}", o.text);
        let alice = b.dir.find_account("alice@example.com").await.unwrap().unwrap().id;
        assert_eq!(b.dir.resolve("postmaster@example.com").await.unwrap(), Resolved::Account(alice));
        assert_eq!(b.dir.resolve("abuse@example.com").await.unwrap(), Resolved::Account(alice));
        // A second account does not touch them.
        let o = b.run(acc_add("bob@example.com", PasswordSource::None), &[]).await.unwrap();
        assert!(!o.text.contains("aliases created"), "{}", o.text);
        assert_eq!(b.dir.resolve("postmaster@example.com").await.unwrap(), Resolved::Account(alice));
    })
    .await;
}

#[tokio::test]
async fn postmaster_as_first_account_needs_no_alias_for_itself() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        b.run(acc_add("postmaster@example.com", PasswordSource::None), &[]).await.unwrap();
        let pm = b.dir.find_account("postmaster@example.com").await.unwrap().unwrap().id;
        assert_eq!(b.dir.resolve("postmaster@example.com").await.unwrap(), Resolved::Account(pm));
        assert_eq!(b.dir.resolve("abuse@example.com").await.unwrap(), Resolved::Account(pm));
        assert_eq!(b.count("aliases").await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_postmaster_account_can_replace_the_automatic_alias() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        b.run(acc_add("alice@example.com", PasswordSource::None), &[]).await.unwrap();
        let e = b.run(acc_add("postmaster@example.com", PasswordSource::None), &[]).await.unwrap_err();
        assert!(e.message.contains("alias remove"), "{}", e.message);
        b.run(Command::AliasRemove { alias: "postmaster@example.com".into() }, &[]).await.unwrap();
        b.run(acc_add("postmaster@example.com", PasswordSource::None), &[]).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn aliases_stay_inside_their_domain() {
    for_each_backend(|b| async move {
        b.run(dom_add("a.test"), &[]).await.unwrap();
        b.run(dom_add("b.test"), &[]).await.unwrap();
        b.run(acc_add("alice@a.test", PasswordSource::None), &[]).await.unwrap();
        b.run(acc_add("eve@b.test", PasswordSource::None), &[]).await.unwrap();
        // Pointing into another tenant is refused; nothing is created.
        let before = b.count("aliases").await;
        let e = b
            .run(Command::AliasAdd { alias: "info@a.test".into(), target: "eve@b.test".into() }, &[])
            .await
            .unwrap_err();
        assert!(e.message.contains("same domain"), "{}", e.message);
        assert_eq!(b.count("aliases").await, before);
        b.run(Command::AliasAdd { alias: "info@a.test".into(), target: "alice@a.test".into() }, &[]).await.unwrap();
        let o = b.run(Command::AliasList { domain: Some("a.test".into()) }, &[]).await.unwrap();
        assert!(o.text.contains("info@a.test\talice@a.test"), "{}", o.text);
        assert!(!o.text.contains("b.test"), "{}", o.text);
        // An alias of an unknown account / domain fails cleanly.
        assert!(b.run(Command::AliasAdd { alias: "x@a.test".into(), target: "nobody@a.test".into() }, &[]).await.is_err());
        assert!(b.run(Command::AliasAdd { alias: "x@nope.test".into(), target: "alice@a.test".into() }, &[]).await.is_err());
        b.run(Command::AliasRemove { alias: "info@a.test".into() }, &[]).await.unwrap();
        assert!(b.run(Command::AliasRemove { alias: "info@a.test".into() }, &[]).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn set_password_replaces_the_old_one_and_disable_blocks_login() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        b.run(acc_add("a@example.com", PasswordSource::Stdin), &["first-password"]).await.unwrap();
        let a = auth(&b).await;
        b.run(set_pw("a@example.com"), &["second-password"]).await.unwrap();
        assert_eq!(a.verify("a@example.com", "first-password").await.unwrap(), None);
        assert!(a.verify("a@example.com", "second-password").await.unwrap().is_some());

        b.run(Command::AccountDisable { addr: "a@example.com".into() }, &[]).await.unwrap();
        assert_eq!(a.verify("a@example.com", "second-password").await.unwrap(), None);
        b.run(Command::AccountEnable { addr: "a@example.com".into() }, &[]).await.unwrap();
        assert!(a.verify("a@example.com", "second-password").await.unwrap().is_some());

        assert!(b.run(set_pw("ghost@example.com"), &["whatever-password"]).await.is_err());
        // An alias is not an account: set-password on it must not reach the target.
        b.run(Command::AliasAdd { alias: "al@example.com".into(), target: "a@example.com".into() }, &[]).await.unwrap();
        assert!(b.run(set_pw("al@example.com"), &["whatever-password"]).await.is_err());
        assert!(b.run(Command::AccountDisable { addr: "al@example.com".into() }, &[]).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn domain_disable_and_enable_are_visible_and_effective() {
    for_each_backend(|b| async move {
        b.run(dom_add("example.com"), &[]).await.unwrap();
        b.run(acc_add("a@example.com", PasswordSource::Stdin), &["a-password-1"]).await.unwrap();
        let a = auth(&b).await;
        b.run(Command::DomainDisable { name: "example.com".into() }, &[]).await.unwrap();
        let o = b.run(Command::DomainList, &[]).await.unwrap();
        assert_eq!(o.text, "example.com\tdisabled");
        assert_eq!(a.verify("a@example.com", "a-password-1").await.unwrap(), None);
        b.run(Command::DomainEnable { name: "example.com".into() }, &[]).await.unwrap();
        assert!(a.verify("a@example.com", "a-password-1").await.unwrap().is_some());
        assert!(b.run(Command::DomainDisable { name: "nope.test".into() }, &[]).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn listings_cover_every_page_and_have_a_json_form() {
    for_each_backend(|b| async move {
        b.run(dom_add("big.test"), &[]).await.unwrap();
        b.run(dom_add("small.test"), &[]).await.unwrap();
        let dom = b.dir.find_domain("big.test").await.unwrap().unwrap().id;
        for i in 0..205 {
            b.dir.create_account(&format!("u{i:03}"), dom, None, None).await.unwrap();
        }
        b.run(acc_add("only@small.test", PasswordSource::Stdin), &["only-password"]).await.unwrap();
        let o = b.run(Command::AccountList { domain: Some("big.test".into()) }, &[]).await.unwrap();
        assert_eq!(o.text.lines().count(), 205);
        assert!(o.text.lines().next().unwrap().starts_with("u000@big.test\tactive\tno-password"));
        let all = b.run(Command::AccountList { domain: None }, &[]).await.unwrap();
        assert_eq!(all.json["accounts"].as_array().unwrap().len(), 206);
        let last = all.json["accounts"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(last["address"], "only@small.test");
        assert_eq!(last["has_password"], true);
        let d = b.run(Command::DomainList, &[]).await.unwrap();
        assert_eq!(d.json["domains"].as_array().unwrap().len(), 2);
        assert_eq!(rusty_ctl::render(&d, true), d.json.to_string());
        assert_eq!(rusty_ctl::render(&d, false), d.text);
        assert!(b.run(Command::AccountList { domain: Some("missing.test".into()) }, &[]).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn check_lists_dns_hints_for_active_domains_only() {
    for_each_backend(|b| async move {
        b.run(dom_add("on.test"), &[]).await.unwrap();
        b.run(dom_add("off.test"), &[]).await.unwrap();
        b.run(Command::DomainDisable { name: "off.test".into() }, &[]).await.unwrap();
        let o = b.run(Command::Check, &[]).await.unwrap();
        assert!(o.text.contains("on.test. 3600 IN MX 10 mail.example.net."), "{}", o.text);
        assert!(o.text.contains("v=spf1 mx -all") && o.text.contains("_dmarc.on.test."), "{}", o.text);
        assert!(!o.text.contains("off.test"), "{}", o.text);
        let o = b.run_with_host(Command::Check, &[], None).await.unwrap();
        assert!(o.text.contains("hostname: not set"), "{}", o.text);
        assert!(!o.text.contains(" MX "), "{}", o.text);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_waits_for_a_busy_writer_instead_of_failing() {
    for_each_backend(|b| async move {
        let lock = b.fx.hold_write_lock("domains").await;
        let release = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            drop(lock);
        });
        let started = std::time::Instant::now();
        let r = b.run(dom_add("waited.test"), &[]).await;
        release.await.unwrap();
        r.unwrap();
        assert!(started.elapsed() >= Duration::from_millis(300), "did not wait: {:?}", started.elapsed());
        assert_eq!(b.count("domains").await, 1);
    })
    .await;
}

// ---- dkim generate / import (U5) ----

#[tokio::test]
async fn dkim_generate_writes_a_private_ed25519_key_and_prints_the_dns_record() {
    use std::os::unix::fs::PermissionsExt;
    for_each_backend(|b| async move {
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let keys = tempfile::tempdir().unwrap();
        let cmd = Command::DkimGenerate { domain: "example.org".into(), selector: "rusty".into() };
        // Without a configured key directory there is nowhere safe to write.
        assert!(b.run(cmd.clone(), &[]).await.is_err(), "{}", b.name);
        let out = b.run_with_dkim(cmd.clone(), keys.path()).await.unwrap();
        let file = keys.path().join("example.org.rusty-ed25519.pem");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "{}", b.name);
        assert!(out.text.contains("rusty-ed25519._domainkey.example.org") && out.text.contains("v=DKIM1; k=ed25519; p="), "{}", out.text);
        // The operator is told how to add the RSA key that large receivers need.
        assert!(out.text.contains("dkim import"), "{}", out.text);
        assert_eq!(out.json["algorithm"], "ed25519");
        assert!(!out.text.contains("PRIVATE KEY") && !out.json.to_string().contains("PRIVATE"), "the private key is never printed");
        // The public half is kept in the database (the admin web never reads a private key).
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        let stored = b.dns.dkim_keys(dom.id).await.unwrap();
        assert_eq!(stored.len(), 1, "{}", b.name);
        assert_eq!((stored[0].selector.as_str(), stored[0].algorithm.as_str()), ("rusty-ed25519", "ed25519"), "{}", b.name);
        assert_eq!(out.json["created"], true);
        // A second run never replaces a key (that would break every published signature): it succeeds, changes nothing, and
        // prints the record of the key that is there, so an operator who lost the record can get it again.
        let before = std::fs::read(&file).unwrap();
        let again = b.run_with_dkim(cmd, keys.path()).await.unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), before, "{}: the key file is untouched", b.name);
        assert_eq!(again.json["created"], false, "{}", b.name);
        assert_eq!(again.json["record_value"], out.json["record_value"], "{}: the same key, the same record", b.name);
        assert!(again.text.contains("already exists"), "{}", again.text);
        assert!(!again.text.contains("PRIVATE KEY"), "{}", b.name);
        assert_eq!(b.dns.dkim_keys(dom.id).await.unwrap(), stored, "{}: nothing changed in the database", b.name);
        // An unknown domain gets no key.
        let unknown = Command::DkimGenerate { domain: "nope.test".into(), selector: "rusty".into() };
        assert!(b.run_with_dkim(unknown, keys.path()).await.is_err());
    })
    .await;
}

#[tokio::test]
async fn dkim_import_keeps_an_operator_rsa_key_and_refuses_weak_or_foreign_files() {
    use std::os::unix::fs::PermissionsExt;
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../rusty-smtp/tests/data");
    let spki = std::fs::read_to_string(data.join("dkim-rsa2048.spki.b64")).unwrap();
    for_each_backend(|b| {
        let data = data.clone();
        let spki = spki.clone();
        async move {
            b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
            let keys = tempfile::tempdir().unwrap();
            let import = |file: &str| Command::DkimImport { domain: "example.org".into(), selector: "rusty".into(), key_file: data.join(file) };
            // Weak, encrypted, foreign or missing files are refused and nothing is written.
            for bad in ["dkim-rsa1024.pem", "dkim-rsa2048-encrypted.pem", "dkim-p256.pem", "no-such-file.pem", "."] {
                assert!(b.run_with_dkim(import(bad), keys.path()).await.is_err(), "{bad}");
            }
            assert_eq!(std::fs::read_dir(keys.path()).unwrap().count(), 0);
            let out = b.run_with_dkim(import("dkim-rsa2048.pem"), keys.path()).await.unwrap();
            let file = keys.path().join("example.org.rusty.pem");
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "{}", b.name);
            assert!(out.text.contains(&format!("rusty._domainkey.example.org. IN TXT \"v=DKIM1; k=rsa; p={}\"", spki.trim())), "{}", out.text);
            assert_eq!(out.json["algorithm"], "rsa");
            assert!(!out.text.contains("PRIVATE KEY") && !out.json.to_string().contains("PRIVATE"), "the private key is never printed");
            // Never overwritten; an unknown domain gets nothing.
            assert!(b.run_with_dkim(import("dkim-rsa2048.pem"), keys.path()).await.is_err());
            let unknown = Command::DkimImport { domain: "nope.test".into(), selector: "rusty".into(), key_file: data.join("dkim-rsa2048.pem") };
            assert!(b.run_with_dkim(unknown, keys.path()).await.is_err());
        }
    })
    .await;
}

#[tokio::test]
async fn the_dns_hints_list_every_stored_key_with_the_k_tag_of_its_algorithm() {
    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../rusty-smtp/tests/data");
    for_each_backend(|b| {
        let data = data.clone();
        async move {
            b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
            let keys = tempfile::tempdir().unwrap();
            // No key yet: one placeholder that says how to make one.
            let out = b.run(Command::Check, &[]).await.unwrap();
            assert!(out.text.contains("<selector>._domainkey.example.org"), "{}", out.text);
            b.run_with_dkim(Command::DkimGenerate { domain: "example.org".into(), selector: "rusty".into() }, keys.path()).await.unwrap();
            b.run_with_dkim(Command::DkimImport { domain: "example.org".into(), selector: "rusty".into(), key_file: data.join("dkim-rsa2048.pem") }, keys.path()).await.unwrap();
            let out = b.run(Command::Check, &[]).await.unwrap();
            assert!(!out.text.contains("<selector>"), "no placeholder once a key exists: {}", out.text);
            assert!(out.text.contains("rusty-ed25519._domainkey.example.org.") && out.text.contains("k=ed25519"), "{}", out.text);
            assert!(out.text.contains("rusty._domainkey.example.org.") && out.text.contains("k=rsa"), "{}", out.text);
            let records = out.json["domains"][0]["records"].as_array().unwrap();
            let dkim: Vec<&str> = records.iter().filter(|r| r["name"].as_str().unwrap().contains("._domainkey.")).map(|r| r["value"].as_str().unwrap()).collect();
            assert_eq!(dkim.len(), 2, "{dkim:?}");
            assert!(dkim.iter().any(|v| v.starts_with("v=DKIM1; k=ed25519; p=")) && dkim.iter().any(|v| v.starts_with("v=DKIM1; k=rsa; p=")), "{dkim:?}");
        }
    })
    .await;
}

// ---- seal keygen / seal show ----

#[tokio::test]
async fn seal_keygen_makes_a_private_key_file_and_prints_only_the_public_half() {
    use std::os::unix::fs::PermissionsExt;
    for_each_backend(|b| async move {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("unseal.key");
        let out = b.run(Command::SealKeygen { file: file.clone() }, &[]).await.unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "{}", b.name);
        let secret = std::fs::read_to_string(&file).unwrap();
        assert!(secret.trim().starts_with("rusty-unseal-v1:"), "{}", b.name);
        let hex_secret = secret.trim().strip_prefix("rusty-unseal-v1:").unwrap().to_owned();
        assert!(!out.text.contains(&hex_secret) && !out.json.to_string().contains(&hex_secret), "the private key is never printed");
        let public = out.json["public_key"].as_str().unwrap().to_owned();
        assert!(public.starts_with("rusty-seal-v1:") && out.text.contains(&public), "{}", out.text);
        assert_eq!(out.json["key_id"].as_str().unwrap().len(), 16);
        assert!(out.text.contains("[sealing]") && out.text.contains("[unsealing]"), "the configuration to add is shown: {}", out.text);
        // Never replaces a key (everything sealed to it would be lost).
        let before = std::fs::read(&file).unwrap();
        assert!(b.run(Command::SealKeygen { file: file.clone() }, &[]).await.is_err());
        assert_eq!(std::fs::read(&file).unwrap(), before, "{}", b.name);
        // Not a relative path, not in a directory that does not exist.
        assert!(b.run(Command::SealKeygen { file: "unseal.key".into() }, &[]).await.is_err());
        assert!(b.run(Command::SealKeygen { file: dir.path().join("no/such/dir/k") }, &[]).await.is_err());
        // `show` prints the same public key from the file.
        let shown = b.run(Command::SealShow { file: file.clone() }, &[]).await.unwrap();
        assert_eq!(shown.json["public_key"].as_str().unwrap(), public, "{}", b.name);
        assert!(!shown.text.contains(&hex_secret));
    })
    .await;
}

#[tokio::test]
async fn seal_show_refuses_a_loose_file_a_symlink_and_something_that_is_not_a_key() {
    use std::os::unix::fs::PermissionsExt;
    for_each_backend(|b| async move {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("k");
        b.run(Command::SealKeygen { file: good.clone() }, &[]).await.unwrap();
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(b.run(Command::SealShow { file: good.clone() }, &[]).await.is_err(), "{}: a key file others can read is refused", b.name);
        std::fs::set_permissions(&good, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&good, &link).unwrap();
        assert!(b.run(Command::SealShow { file: link }, &[]).await.is_err(), "{}: a symlink is not followed", b.name);
        let junk = dir.path().join("junk");
        std::fs::write(&junk, "not a key\n").unwrap();
        std::fs::set_permissions(&junk, std::fs::Permissions::from_mode(0o600)).unwrap();
        let err = b.run(Command::SealShow { file: junk }, &[]).await.unwrap_err();
        assert!(!err.to_string().contains("not a key"), "{err}");
        assert!(b.run(Command::SealShow { file: dir.path().join("missing") }, &[]).await.is_err());
        assert!(b.run(Command::SealShow { file: dir.path().to_owned() }, &[]).await.is_err(), "a directory");
    })
    .await;
}

// ---- dkim generate --sealed ----

#[tokio::test]
async fn dkim_generate_sealed_keeps_no_file_and_seals_the_private_key_in_the_database() {
    use rusty_smtp::dkim::{sealed_purpose, MessageSigner, SealedKeyring};
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        let (unseal, seal) = rusty_seal::generate();
        let cmd = Command::DkimGenerateSealed { domain: "example.org".into(), selector: "rusty".into() };
        let out = b.run_sealed(cmd.clone(), Some(&seal)).await.unwrap();
        // The record to publish is printed; nothing secret is.
        assert!(out.text.contains("rusty-ed25519._domainkey.example.org") && out.text.contains("v=DKIM1; k=ed25519; p="), "{n}: {}", out.text);
        assert_eq!(out.json["created"], true);
        assert_eq!(out.json["sealed"], true);
        assert!(!out.text.contains("PRIVATE") && !out.json.to_string().contains("PRIVATE") && !out.json.to_string().contains("key_file"), "{n}");
        // The public half and the sealed private half are in the database, and nothing else was made.
        let keys = b.dns.dkim_keys(dom.id).await.unwrap();
        assert_eq!((keys.len(), keys[0].selector.as_str(), keys[0].algorithm.as_str()), (1, "rusty-ed25519", "ed25519"), "{n}");
        let meta = b.sealed.meta("domain", dom.id.0).await.unwrap();
        assert_eq!(meta.len(), 1, "{n}");
        assert_eq!(meta[0].purpose, sealed_purpose("rusty-ed25519"), "{n}");
        assert_eq!(meta[0].key_id, seal.id().to_hex(), "{n}");
        // The outbound service can use it: it opens the secret and signs.
        let repos = b.store.repos();
        let ring = SealedKeyring::new(
            b.dir.clone(),
            rusty_store::DnsStore::with_repo(repos.dns.clone()),
            rusty_store::SealedReader::with_repo(repos.sealed.clone()),
            rusty_seal::Unsealer::new(vec![unseal]).unwrap(),
        );
        let msg = b"From: a@example.org\r\nTo: b@remote.test\r\nSubject: s\r\nDate: Mon, 09 Nov 2026 10:00:00 +0000\r\nMessage-ID: <1@example.org>\r\n\r\nx\r\n";
        assert!(String::from_utf8_lossy(&ring.sign("example.org", msg).await.unwrap()).starts_with("DKIM-Signature: "), "{n}");
        // Run again: the key is never replaced; the same record is shown and nothing changes.
        let before = b.sealed.meta("domain", dom.id.0).await.unwrap();
        let again = b.run_sealed(cmd, Some(&seal)).await.unwrap();
        assert_eq!(again.json["created"], false, "{n}");
        assert_eq!(again.json["record_value"], out.json["record_value"], "{n}");
        assert!(again.text.contains("already exists"), "{n}: {}", again.text);
        assert_eq!(b.sealed.meta("domain", dom.id.0).await.unwrap(), before, "{n}: the sealed secret is untouched");
    })
    .await;
}

#[tokio::test]
async fn dkim_generate_sealed_refuses_without_a_sealing_key_for_an_unknown_domain_and_over_a_key_it_cannot_seal() {
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let (_unseal, seal) = rusty_seal::generate();
        let cmd = |d: &str| Command::DkimGenerateSealed { domain: d.into(), selector: "rusty".into() };
        let err = b.run_sealed(cmd("example.org"), None).await.unwrap_err();
        assert!(err.to_string().contains("[sealing]"), "{n}: say which configuration is missing: {err}");
        assert!(b.run_sealed(cmd("nope.test"), Some(&seal)).await.is_err(), "{n}");
        // A key of this selector that was made as a FILE (public row only, the private key is elsewhere) cannot be sealed from here.
        let keys = tempfile::tempdir().unwrap();
        b.run_with_dkim(Command::DkimGenerate { domain: "example.org".into(), selector: "rusty".into() }, keys.path()).await.unwrap();
        let err = b.run_sealed(cmd("example.org"), Some(&seal)).await.unwrap_err();
        assert!(err.to_string().contains("not sealed"), "{n}: {err}");
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        assert!(b.sealed.meta("domain", dom.id.0).await.unwrap().is_empty(), "{n}: nothing was sealed");
    })
    .await;
}

// ------------------------------------------------------------------------------------------------ domain relay

fn set(domain: &str, host: &str, user: Option<&str>, password: PasswordSource) -> Command {
    Command::DomainRelaySet {
        name: domain.into(),
        host: host.into(),
        port: 587,
        tls: rusty_core::config::RelayTls::Starttls,
        user: user.map(str::to_owned),
        spf_include: Some("spf.mail.net".into()),
        password,
    }
}

#[tokio::test]
async fn domain_relay_set_seals_the_password_and_show_never_prints_it() {
    use rusty_smtp::outbound::domain_route::RELAY_PASSWORD_PURPOSE;
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        let (unseal, seal) = rusty_seal::generate();
        let out = b.run_relay(set("example.org", "SMTP.Mail.NET", Some("mailer"), PasswordSource::Stdin), &["relay-secret-1"], Some(&seal)).await.unwrap();
        assert!(!out.text.contains("relay-secret-1") && !out.json.to_string().contains("relay-secret-1"), "{n}: the password never prints");
        assert_eq!((out.json["host"].as_str(), out.json["password_set"].as_bool()), (Some("smtp.mail.net"), Some(true)), "{n}");
        // The row is there; the password is in the sealed store and only this service's unsealing key opens it.
        let row = b.relays.get(dom.id).await.unwrap().unwrap();
        assert_eq!((row.host.as_str(), row.port, row.tls.as_str(), row.username.as_deref()), ("smtp.mail.net", 587, "starttls", Some("mailer")), "{n}");
        let sealed = b.store.repos().sealed.get("domain", dom.id.0, RELAY_PASSWORD_PURPOSE).await.unwrap().unwrap();
        assert!(!String::from_utf8_lossy(&sealed.sealed).contains("relay-secret-1"), "{n}");
        let ctx = rusty_seal::Context::new("domain", dom.id.0, RELAY_PASSWORD_PURPOSE).unwrap();
        assert_eq!(&**rusty_seal::Unsealer::new(vec![unseal]).unwrap().unseal(&ctx, &sealed.sealed).unwrap(), b"relay-secret-1", "{n}");
        // show: everything but the password.
        let shown = b.run_relay(Command::DomainRelayShow { name: "example.org".into() }, &[], None).await.unwrap();
        assert!(shown.text.contains("smtp.mail.net:587") && shown.text.contains("password: set (cannot be shown)") && shown.text.contains("never checked"), "{n}: {}", shown.text);
        assert!(!shown.text.contains("relay-secret-1") && !shown.json.to_string().contains("relay-secret-1"), "{n}");
        assert_eq!(shown.json["relay"]["password_set"], true, "{n}");
    })
    .await;
}

#[tokio::test]
async fn domain_relay_set_refuses_what_a_tenant_may_not_choose_and_changes_nothing() {
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        let (_u, seal) = rusty_seal::generate();
        let relay = |host: &str, port: u16, tls, user: Option<&str>, pw| Command::DomainRelaySet {
            name: "example.org".into(),
            host: host.into(),
            port,
            tls,
            user: user.map(str::to_owned),
            spf_include: None,
            password: pw,
        };
        use rusty_core::config::RelayTls::{None as Clear, Starttls};
        for (what, cmd, pw) in [
            ("inside host", relay("10.0.0.1", 587, Starttls, Some("u"), PasswordSource::Stdin), vec!["pw-1"]),
            ("metadata address", relay("169.254.169.254", 25, Clear, None, PasswordSource::None), vec![]),
            ("localhost", relay("localhost", 587, Starttls, None, PasswordSource::None), vec![]),
            ("bad port", relay("smtp.mail.net", 22, Starttls, None, PasswordSource::None), vec![]),
            ("login over clear", relay("smtp.mail.net", 587, Clear, Some("u"), PasswordSource::Stdin), vec!["pw-1"]),
            ("login without password", relay("smtp.mail.net", 587, Starttls, Some("u"), PasswordSource::None), vec![]),
            ("password without login", relay("smtp.mail.net", 587, Starttls, None, PasswordSource::Stdin), vec!["pw-1"]),
            ("control character in the password", relay("smtp.mail.net", 587, Starttls, Some("u"), PasswordSource::Stdin), vec!["pw\u{7}1"]),
        ] {
            let r = b.run_relay(cmd, &pw, Some(&seal)).await;
            assert!(r.is_err(), "{n}: {what}");
        }
        assert!(b.relays.get(dom.id).await.unwrap().is_none(), "{n}");
        assert!(b.sealed.meta("domain", dom.id.0).await.unwrap().is_empty(), "{n}: no password was sealed either");
        // Without a sealing key a login cannot be stored; the refusal names the configuration key.
        let e = b.run_relay(set("example.org", "smtp.mail.net", Some("u"), PasswordSource::Stdin), &["pw-1"], None).await.unwrap_err();
        assert!(e.to_string().contains("[sealing]"), "{n}: {e}");
        assert!(b.relays.get(dom.id).await.unwrap().is_none(), "{n}");
        // An unknown domain is an error, not a row.
        assert!(b.run_relay(set("nowhere.org", "smtp.mail.net", None, PasswordSource::None), &[], Some(&seal)).await.is_err(), "{n}");
    })
    .await;
}

#[tokio::test]
async fn setting_a_relay_without_a_login_drops_the_old_password_and_remove_drops_everything() {
    use rusty_smtp::outbound::domain_route::RELAY_PASSWORD_PURPOSE;
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        let (_u, seal) = rusty_seal::generate();
        b.run_relay(set("example.org", "one.mail.net", Some("u"), PasswordSource::Stdin), &["pw-one-1"], Some(&seal)).await.unwrap();
        assert_eq!(b.sealed.meta("domain", dom.id.0).await.unwrap().len(), 1, "{n}");
        // The new relay has no login: the password of the old one is gone, not kept for a host it was never meant for.
        b.run_relay(set("example.org", "two.mail.net", None, PasswordSource::None), &[], Some(&seal)).await.unwrap();
        assert!(b.sealed.meta("domain", dom.id.0).await.unwrap().is_empty(), "{n}");
        assert_eq!(b.relays.get(dom.id).await.unwrap().unwrap().host, "two.mail.net", "{n}");
        // Back to a login: a new password is required, the old one cannot be reused.
        assert!(b.run_relay(set("example.org", "three.mail.net", Some("u"), PasswordSource::None), &[], Some(&seal)).await.is_err(), "{n}");
        b.run_relay(set("example.org", "three.mail.net", Some("u"), PasswordSource::Stdin), &["pw-three-3"], Some(&seal)).await.unwrap();
        assert!(b.store.repos().sealed.get("domain", dom.id.0, RELAY_PASSWORD_PURPOSE).await.unwrap().is_some(), "{n}");
        let removed = b.run_relay(Command::DomainRelayRemove { name: "example.org".into() }, &[], None).await.unwrap();
        assert_eq!(removed.json["removed"], true, "{n}");
        assert!(b.relays.get(dom.id).await.unwrap().is_none() && b.sealed.meta("domain", dom.id.0).await.unwrap().is_empty(), "{n}");
        let again = b.run_relay(Command::DomainRelayRemove { name: "example.org".into() }, &[], None).await.unwrap();
        assert_eq!(again.json["removed"], false, "{n}: removing twice is not an error");
        let shown = b.run_relay(Command::DomainRelayShow { name: "example.org".into() }, &[], None).await.unwrap();
        assert!(shown.text.contains("no relay of its own") && shown.json["relay"].is_null(), "{n}: {}", shown.text);
    })
    .await;
}

#[tokio::test]
async fn domain_relay_check_queues_a_job_for_the_outbound_service_and_only_for_a_domain_with_a_relay() {
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let (_u, seal) = rusty_seal::generate();
        // No relay of its own: nothing to check, nothing queued.
        let e = b.run_relay(Command::DomainRelayCheck { name: "example.org".into() }, &[], None).await.unwrap_err();
        assert!(e.to_string().contains("no relay of its own"), "{n}: {e}");
        assert_eq!(b.count("jobs").await, 0, "{n}");
        b.run_relay(set("example.org", "smtp.mail.net", Some("u"), PasswordSource::Stdin), &["pw-one-1"], Some(&seal)).await.unwrap();
        let out = b.run_relay(Command::DomainRelayCheck { name: "example.org".into() }, &[], None).await.unwrap();
        assert_eq!(out.json["queued"], true, "{n}");
        assert!(!out.text.contains("pw-one-1"), "{n}");
        assert_eq!(b.fx.scalar("SELECT count(*) FROM jobs WHERE kind = 'relay.check' AND state = 'queued'", &[]).await, 1, "{n}");
        // An unknown domain is an error.
        assert!(b.run_relay(Command::DomainRelayCheck { name: "nowhere.org".into() }, &[], None).await.is_err(), "{n}");
    })
    .await;
}

// ------------------------------------------------------------------------------------------------ admin grants

#[tokio::test]
async fn admin_grant_revoke_and_list_work_per_domain_and_for_the_platform() {
    for_each_backend(|b| async move {
        let n = b.name;
        for d in ["one.test", "two.test"] {
            b.run(Command::DomainAdd { name: d.into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        }
        b.run(Command::AccountAdd { addr: "root@one.test".into(), password: PasswordSource::Stdin }, &["root-password-1"]).await.unwrap();
        b.run(Command::AccountAdd { addr: "boss@two.test".into(), password: PasswordSource::Stdin }, &["boss-password-1"]).await.unwrap();
        b.run(Command::AccountAdd { addr: "nopass@two.test".into(), password: PasswordSource::None }, &[]).await.unwrap();
        let grant = |a: &str, d: Option<&str>| Command::AdminGrant { addr: a.into(), domain: d.map(str::to_owned) };
        let out = b.run(grant("root@one.test", None), &[]).await.unwrap();
        assert!(out.text.contains("every domain"), "{n}: {}", out.text);
        assert_eq!(out.json["scope"], "platform", "{n}");
        b.run(grant("boss@two.test", Some("two.test")), &[]).await.unwrap();
        let listed = b.run(Command::AdminList, &[]).await.unwrap();
        assert!(listed.text.contains("root@one.test\t*") && listed.text.contains("boss@two.test\ttwo.test"), "{n}: {}", listed.text);
        assert_eq!(listed.json["administrators"].as_array().unwrap().len(), 2, "{n}");
        // A domain administrator must be an account of that domain; an account without a password cannot sign in; unknown names are errors.
        assert!(b.run(grant("boss@two.test", Some("one.test")), &[]).await.is_err(), "{n}");
        assert!(b.run(grant("nopass@two.test", None), &[]).await.unwrap_err().to_string().contains("no password"), "{n}");
        assert!(b.run(grant("nobody@two.test", None), &[]).await.is_err(), "{n}");
        assert!(b.run(grant("root@one.test", Some("nowhere.test")), &[]).await.is_err(), "{n}");
        // Revoke: the account stays, the grant goes; twice is not an error.
        let r = b.run(Command::AdminRevoke { addr: "root@one.test".into() }, &[]).await.unwrap();
        assert_eq!(r.json["revoked"], true, "{n}");
        assert_eq!(b.run(Command::AdminRevoke { addr: "root@one.test".into() }, &[]).await.unwrap().json["revoked"], false, "{n}");
        assert!(b.dir.find_account("root@one.test").await.unwrap().is_some(), "{n}");
        let listed = b.run(Command::AdminList, &[]).await.unwrap();
        assert_eq!(listed.json["administrators"].as_array().unwrap().len(), 1, "{n}");
    })
    .await;
}

// ------------------------------------------------------------------------------------------------ blobs verify

#[tokio::test]
async fn blobs_verify_passes_for_a_complete_store_and_fails_naming_what_is_missing() {
    use bytes::Bytes;
    use rusty_store::{BlobStore, FsBlobStore};
    for_each_backend(|b| async move {
        let n = b.name;
        let root = b.tmp.path().join("blobs");
        FsBlobStore::init(&root).await.unwrap();
        let blobs = FsBlobStore::open(&root).await.unwrap();
        let mut hashes = Vec::new();
        for i in 0..3 {
            let h = blobs.put(Bytes::from(format!("message {i}"))).await.unwrap();
            b.fx.run(&format!("INSERT INTO blobs (hash, size) VALUES (decode('{}', 'hex'), 9)", h.as_str()), &[]).await;
            b.fx.run(&format!("UPDATE blobs SET refcount = 1, zero_since = NULL WHERE hash = decode('{}', 'hex')", h.as_str()), &[]).await;
            hashes.push(h);
        }
        let ok = b.run_blobs_verify(&blobs).await.unwrap();
        assert!(ok.text.contains("every referenced blob exists") && !ok.failed, "{n}: {}", ok.text);
        assert_eq!((ok.json["referenced"].as_u64(), ok.json["missing_total"].as_u64(), ok.json["ok"].as_bool()), (Some(3), Some(0), Some(true)), "{n}");
        // One file is lost: the command fails, names the hash, and changes nothing.
        assert!(blobs.delete_if_older(&hashes[1], std::time::SystemTime::now() + std::time::Duration::from_secs(3600)).await.unwrap(), "{n}");
        let bad = b.run_blobs_verify(&blobs).await.unwrap();
        assert!(bad.failed, "{n}: exit status 1 when data is missing");
        assert!(bad.text.contains("MISSING: 1") && bad.text.contains(hashes[1].as_str()), "{n}: {}", bad.text);
        assert_eq!(bad.json["ok"], false, "{n}");
        assert_eq!(b.count("blobs").await, 3, "{n}: a read only");
    })
    .await;
}

#[tokio::test]
async fn blobs_verify_needs_the_blob_store() {
    for_each_backend(|b| async move {
        let e = b.run(Command::BlobsVerify, &[]).await.unwrap_err();
        assert!(e.to_string().contains("blob store"), "{}: {e}", b.name);
    })
    .await;
}

fn storage_set(domain: &str, endpoint: &str, bucket: &str) -> Command {
    Command::StorageSet { name: domain.into(), endpoint: endpoint.into(), region: "eu-west-3".into(), bucket: bucket.into(), prefix: "mail/a".into(), path_style: true }
}

#[tokio::test]
async fn storage_set_seals_both_keys_and_show_never_prints_them() {
    use rusty_core::storage_policy::{ACCESS_KEY_PURPOSE, SECRET_KEY_PURPOSE, STORE_SECRET_OWNER};
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        let (unseal, seal) = rusty_seal::generate();
        let out = b.run_relay(storage_set("example.org", "https://S3.Example-Cloud.com", "tenant-mail"), &["AKIAEXAMPLEKEY", "super-secret-key-material"], Some(&seal)).await.unwrap();
        let printed = format!("{} {}", out.text, out.json);
        assert!(!printed.contains("AKIAEXAMPLEKEY") && !printed.contains("super-secret-key-material"), "{n}: the keys never print");
        assert_eq!((out.json["created"].as_bool(), out.json["endpoint"].as_str()), (Some(true), Some("https://s3.example-cloud.com")), "{n}");
        // The row holds the non-secret settings; both keys are sealed to this tenant store and only the unsealing key opens them.
        let row = b.store.repos().blob_stores.for_domain(dom.id).await.unwrap().unwrap();
        assert_eq!((row.kind.as_str(), row.domain), ("s3", Some(dom.id)), "{n}");
        assert!(row.config.contains("tenant-mail") && !row.config.contains("AKIA"), "{n}: {}", row.config);
        let unsealer = rusty_seal::Unsealer::new(vec![unseal]).unwrap();
        for (purpose, plain) in [(ACCESS_KEY_PURPOSE, "AKIAEXAMPLEKEY"), (SECRET_KEY_PURPOSE, "super-secret-key-material")] {
            let sealed = b.store.repos().sealed.get(STORE_SECRET_OWNER, row.id.0, purpose).await.unwrap().unwrap();
            assert!(!String::from_utf8_lossy(&sealed.sealed).contains(plain), "{n}");
            let ctx = rusty_seal::Context::new(STORE_SECRET_OWNER, row.id.0, purpose).unwrap();
            assert_eq!(&**unsealer.unseal(&ctx, &sealed.sealed).unwrap(), plain.as_bytes(), "{n}");
            // Bound to this store: another store's context does not open it.
            let other = rusty_seal::Context::new(STORE_SECRET_OWNER, row.id.0 + 1, purpose).unwrap();
            assert!(unsealer.unseal(&other, &sealed.sealed).is_err(), "{n}");
        }
        let shown = b.run_relay(Command::StorageShow { name: "example.org".into() }, &[], None).await.unwrap();
        assert!(shown.text.contains("bucket tenant-mail") && shown.text.contains("access key: sealed") && shown.text.contains("never checked"), "{n}: {}", shown.text);
        assert!(!shown.text.contains("super-secret") && !shown.json.to_string().contains("super-secret"), "{n}");
        // Rotating the keys with the same settings keeps the store and replaces the sealed secrets.
        let again = b.run_relay(storage_set("example.org", "https://s3.example-cloud.com", "tenant-mail"), &["AKIANEWKEY", "another-secret"], Some(&seal)).await.unwrap();
        assert_eq!(again.json["created"].as_bool(), Some(false), "{n}");
        assert_eq!(b.store.repos().blob_stores.list().await.unwrap().len(), 2, "{n}: the platform store and this one");
        // A domain without a store uses the platform one.
        b.run(Command::DomainAdd { name: "plain.example".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let none = b.run_relay(Command::StorageShow { name: "plain.example".into() }, &[], None).await.unwrap();
        assert!(none.text.contains("platform blob store"), "{n}: {}", none.text);
    })
    .await;
}

#[tokio::test]
async fn storage_set_refuses_what_a_tenant_may_not_choose_and_changes_nothing() {
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let (_unseal, seal) = rusty_seal::generate();
        let keys = ["AKIAEXAMPLEKEY", "super-secret-key-material"];
        for endpoint in ["http://s3.example-cloud.com", "https://127.0.0.1", "https://169.254.169.254", "https://s3.internal", "https://s3.example-cloud.com:22", "https://s3.example-cloud.com/x"] {
            let r = b.run_relay(storage_set("example.org", endpoint, "tenant-mail"), &keys, Some(&seal)).await;
            assert!(r.is_err(), "{n}: {endpoint}");
        }
        assert!(b.run_relay(storage_set("example.org", "https://s3.example-cloud.com", "UPPER"), &keys, Some(&seal)).await.is_err(), "{n}: a bad bucket name");
        assert!(b.run_relay(storage_set("example.org", "https://s3.example-cloud.com", "tenant-mail"), &["", "x"], Some(&seal)).await.is_err(), "{n}: an empty access key");
        assert!(b.run_relay(storage_set("example.org", "https://s3.example-cloud.com", "tenant-mail"), &keys, None).await.is_err(), "{n}: without [sealing] nothing can be sealed");
        assert!(b.run_relay(storage_set("nosuch.example", "https://s3.example-cloud.com", "tenant-mail"), &keys, Some(&seal)).await.is_err(), "{n}: no such domain");
        let dom = b.dir.find_domain("example.org").await.unwrap().unwrap();
        assert!(b.store.repos().blob_stores.for_domain(dom.id).await.unwrap().is_none(), "{n}: nothing was stored");
        assert_eq!(b.store.repos().sealed.meta("blobstore", 2).await.unwrap().len(), 0, "{n}: nothing was sealed");
    })
    .await;
}

#[tokio::test]
async fn storage_check_queues_one_job_for_the_store_and_refuses_what_has_nothing_to_check() {
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        b.run(Command::DomainAdd { name: "plain.example".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        // A domain on the platform store has nothing to check.
        let e = b.run_relay(Command::StorageCheck { name: "plain.example".into() }, &[], None).await.unwrap_err();
        assert!(e.to_string().contains("no store of its own"), "{n}: {e}");
        let (_unseal, seal) = rusty_seal::generate();
        b.run_relay(storage_set("example.org", "https://s3.example-cloud.com", "tenant-mail"), &["AKIAEXAMPLEKEY", "super-secret-key-material"], Some(&seal)).await.unwrap();
        let out = b.run_relay(Command::StorageCheck { name: "example.org".into() }, &[], None).await.unwrap();
        assert_eq!(out.json["queued"], true, "{n}");
        let store = out.json["store"].as_i64().unwrap();
        let sql = format!("SELECT count(*) FROM jobs WHERE kind = 'storage.check' AND state = 'queued' AND payload::jsonb = '{{\"store\": {store}}}'::jsonb");
        assert_eq!(b.fx.scalar(&sql, &[]).await, 1, "{n}: the job names the store");
        assert!(b.run_relay(Command::StorageCheck { name: "nosuch.example".into() }, &[], None).await.is_err(), "{n}");
    })
    .await;
}

fn backend_add(domain: &str, name: &str, bucket: &str, weight: u32) -> Command {
    Command::StorageBackendAdd { name: domain.into(), backend: name.into(), endpoint: "https://s3.example-cloud.com".into(), region: "eu-west-3".into(), bucket: bucket.into(), prefix: String::new(), path_style: true, weight }
}

#[tokio::test]
async fn a_pool_is_built_with_sealed_backend_keys_checked_changed_and_emptied_before_a_backend_goes() {
    use rusty_core::storage_policy::{ACCESS_KEY_PURPOSE, BACKEND_SECRET_OWNER, SECRET_KEY_PURPOSE};
    use rusty_store::repo::{BackendState, StoreId};
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let (unseal, seal) = rusty_seal::generate();
        let keys = ["AKIAEXAMPLEKEY", "super-secret-key-material"];
        // No pool yet: backends have nowhere to go.
        assert!(b.run_relay(backend_add("example.org", "a", "bucket-a", 100), &keys, Some(&seal)).await.is_err(), "{n}");
        let policy = rusty_store::PoolPolicy::parse(r#"{"copies":2,"sync_copies":1,"placement":"ordered","read":"ordered"}"#).unwrap();
        let out = b.run_relay(Command::StoragePool { name: "example.org".into(), policy }, &[], None).await.unwrap();
        let store = StoreId(out.json["store"].as_i64().unwrap());
        for (name, bucket) in [("a", "bucket-a"), ("b", "bucket-b")] {
            let r = b.run_relay(backend_add("example.org", name, bucket, 100), &keys, Some(&seal)).await.unwrap();
            let printed = format!("{} {}", r.text, r.json);
            assert!(!printed.contains("AKIAEXAMPLEKEY") && !printed.contains("super-secret"), "{n}: the keys never print");
        }
        // Both keys of each backend are sealed to that backend, and only for it.
        let unsealer = rusty_seal::Unsealer::new(vec![unseal]).unwrap();
        let backends = b.store.repos().blob_pool.backends(store).await.unwrap();
        assert_eq!(backends.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), vec!["a", "b"], "{n}");
        for be in &backends {
            for (purpose, plain) in [(ACCESS_KEY_PURPOSE, "AKIAEXAMPLEKEY"), (SECRET_KEY_PURPOSE, "super-secret-key-material")] {
                let sealed = b.store.repos().sealed.get(BACKEND_SECRET_OWNER, be.id.0, purpose).await.unwrap().unwrap();
                let ctx = rusty_seal::Context::new(BACKEND_SECRET_OWNER, be.id.0, purpose).unwrap();
                assert_eq!(&**unsealer.unseal(&ctx, &sealed.sealed).unwrap(), plain.as_bytes(), "{n}");
                let other = rusty_seal::Context::new(BACKEND_SECRET_OWNER, be.id.0 + 1, purpose).unwrap();
                assert!(unsealer.unseal(&other, &sealed.sealed).is_err(), "{n}: bound to its backend");
            }
        }
        // The same name twice, a bad weight and a bad endpoint change nothing.
        assert!(b.run_relay(backend_add("example.org", "a", "bucket-x", 100), &keys, Some(&seal)).await.is_err(), "{n}");
        assert!(b.run_relay(backend_add("example.org", "c", "bucket-c", 0), &keys, Some(&seal)).await.is_err(), "{n}");
        let bad = Command::StorageBackendAdd { name: "example.org".into(), backend: "c".into(), endpoint: "https://127.0.0.1".into(), region: "r".into(), bucket: "bucket-c".into(), prefix: String::new(), path_style: true, weight: 100 };
        assert!(b.run_relay(bad, &keys, Some(&seal)).await.is_err(), "{n}");
        assert_eq!(b.store.repos().blob_pool.backends(store).await.unwrap().len(), 2, "{n}");

        // Show: the policy and the backends, no keys.
        let shown = b.run_relay(Command::StorageShow { name: "example.org".into() }, &[], None).await.unwrap();
        assert!(shown.text.contains("pool store") && shown.text.contains("bucket-a") && shown.text.contains("bucket-b") && shown.text.contains("keys sealed/sealed"), "{n}: {}", shown.text);
        assert!(!shown.text.contains("super-secret") && !shown.json.to_string().contains("super-secret"), "{n}");
        assert_eq!(shown.json["backends"].as_array().unwrap().len(), 2, "{n}");
        // Check queues a job for the store.
        let q = b.run_relay(Command::StorageCheck { name: "example.org".into() }, &[], None).await.unwrap();
        assert_eq!(q.json["queued"], true, "{n}");

        // State and weight; the keys can be replaced (the backend has to be checked again).
        b.run_relay(Command::StorageBackendSet { name: "example.org".into(), backend: "b".into(), state: Some(BackendState::Draining), weight: Some(300) }, &[], None).await.unwrap();
        let be = b.store.repos().blob_pool.backends(store).await.unwrap().into_iter().find(|x| x.name == "b").unwrap();
        assert_eq!((be.state, be.weight), (BackendState::Draining, 300), "{n}");
        b.store.repos().blob_pool.record_backend_check(be.id, "ok", None).await.unwrap();
        b.run_relay(Command::StorageBackendRekey { name: "example.org".into(), backend: "b".into() }, &["AKIANEW", "newsecret"], Some(&seal)).await.unwrap();
        assert_eq!(b.store.repos().blob_pool.backend(be.id).await.unwrap().unwrap().check_status, "unchecked", "{n}: new keys, new check");
        assert!(b.run_relay(Command::StorageBackendSet { name: "example.org".into(), backend: "nosuch".into(), state: None, weight: Some(5) }, &[], None).await.is_err(), "{n}");

        // Remove: a backend that holds an object stays until it is drained.
        let hash = rusty_core::BlobHash::of(b"x");
        b.store.repos().blob_pool.add_locations(store, &hash, &[be.id]).await.unwrap();
        assert!(b.run_relay(Command::StorageBackendRemove { name: "example.org".into(), backend: "b".into() }, &[], None).await.is_err(), "{n}: it still holds an object");
        b.store.repos().blob_pool.remove_location(store, &hash, be.id).await.unwrap();
        b.run_relay(Command::StorageBackendRemove { name: "example.org".into(), backend: "b".into() }, &[], None).await.unwrap();
        assert_eq!(b.store.repos().blob_pool.backends(store).await.unwrap().len(), 1, "{n}");
    })
    .await;
}

#[tokio::test]
async fn a_domain_with_another_kind_of_store_cannot_become_a_pool() {
    for_each_backend(|b| async move {
        let n = b.name;
        b.run(Command::DomainAdd { name: "example.org".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let (_u, seal) = rusty_seal::generate();
        b.run_relay(storage_set("example.org", "https://s3.example-cloud.com", "tenant-mail"), &["AKIAEXAMPLEKEY", "super-secret-key-material"], Some(&seal)).await.unwrap();
        let policy = rusty_store::PoolPolicy::default();
        assert!(b.run_relay(Command::StoragePool { name: "example.org".into(), policy }, &[], None).await.is_err(), "{n}");
    })
    .await;
}

#[tokio::test]
async fn blobs_verify_checks_the_stores_of_tenants_and_pools_too_and_names_the_store_that_lost_something() {
    use bytes::Bytes;
    use rusty_store::{BlobRouter, BlobStore, BlobStores, FsBlobStore, FsStoreOpener, KindBackendOpener, KindOpener, PoolOpener};
    for_each_backend(|b| async move {
        let n = b.name;
        let root = b.tmp.path().join("blobs");
        FsBlobStore::init(&root).await.unwrap();
        let blobs = std::sync::Arc::new(FsBlobStore::open(&root).await.unwrap());
        let fs = std::sync::Arc::new(FsStoreOpener::new(b.tmp.path().join("stores")));
        let backends: std::sync::Arc<dyn rusty_store::BackendOpener> = std::sync::Arc::new(KindBackendOpener::new().with_fs(fs.clone()));
        let opener = KindOpener::new().with_fs(fs).with_pool(std::sync::Arc::new(PoolOpener::new(b.store.repos().blob_pool.clone(), backends)));
        let platform: std::sync::Arc<dyn BlobStore> = blobs.clone();
        let router = BlobStores::new(platform, b.store.repos().blob_stores.clone(), std::sync::Arc::new(opener));
        // A domain on a pool of two directories, with one referenced blob held by both.
        b.run(Command::DomainAdd { name: "pool.example".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let dom = b.dir.find_domain("pool.example").await.unwrap().unwrap();
        let store = b.store.repos().blob_stores.create_for_domain(dom.id, "pool", r#"{"copies":2,"placement":"ordered"}"#).await.unwrap();
        for name in ["a", "b"] {
            let id = b.store.repos().blob_pool.add_backend(store, name, "fs", &format!(r#"{{"dir":"{name}"}}"#), 100).await.unwrap();
            b.store.repos().blob_pool.record_backend_check(id, "ok", None).await.unwrap();
        }
        let pool = router.store(store).await.unwrap();
        let h = pool.put(Bytes::from_static(b"a message of the pool")).await.unwrap();
        b.fx.run(&format!("INSERT INTO blobs (store_id, hash, size, refcount) VALUES ({}, decode('{}', 'hex'), 9, 1)", store.0, h.as_str()), &[]).await;
        let ok = b.run_blobs_verify_all(&blobs, &router).await.unwrap();
        assert!(!ok.failed && ok.text.contains(&format!("store {}", store.0)) && ok.text.contains("platform store"), "{n}: {}", ok.text);
        assert_eq!(ok.json["stores"].as_array().unwrap().len(), 2, "{n}");
        // Both copies are lost: the pool's store is named.
        assert!(pool.delete_if_older(&h, std::time::SystemTime::now() + std::time::Duration::from_secs(3600)).await.unwrap(), "{n}");
        let bad = b.run_blobs_verify_all(&blobs, &router).await.unwrap();
        assert!(bad.failed && bad.text.contains(&format!("MISSING in the store {}", store.0)) && bad.text.contains(h.as_str()), "{n}: {}", bad.text);
        // A pool that cannot be opened (a backend never checked) is reported as not checked, and fails.
        b.store.repos().blob_pool.add_backend(store, "c", "fs", r#"{"dir":"c"}"#, 100).await.unwrap();
        let router2 = BlobStores::new(blobs.clone(), b.store.repos().blob_stores.clone(), std::sync::Arc::new(KindOpener::new()));
        let unopened = b.run_blobs_verify_all(&blobs, &router2).await.unwrap();
        assert!(unopened.failed && unopened.text.contains("NOT CHECKED"), "{n}: {}", unopened.text);
    })
    .await;
}

#[tokio::test]
async fn domain_add_saves_the_two_host_names_with_the_domain_and_leaves_nothing_when_one_is_taken() {
    for_each_backend(|b| async move {
        let n = b.name;
        let out = b
            .run(Command::DomainAdd { name: "one.example".into(), mail_host: Some("mail.one.example".into()), admin_host: Some("admin.one.example".into()) }, &[])
            .await
            .unwrap();
        assert!(out.text.contains("mail host mail.one.example") && out.text.contains("admin host admin.one.example"), "{n}: {}", out.text);
        let d = b.dir.find_domain("one.example").await.unwrap().unwrap();
        let hosts = b.hosts.clone().unwrap().of_domain(d.id).await.unwrap();
        assert_eq!(hosts.iter().map(|h| (h.kind.as_str(), h.host.as_str())).collect::<Vec<_>>(), [("mail", "mail.one.example"), ("admin", "admin.one.example")], "{n}");
        // A name another domain has: the command fails and the domain is not left half made.
        let taken = b.run(Command::DomainAdd { name: "two.example".into(), mail_host: Some("mail.one.example".into()), admin_host: None }, &[]).await;
        assert!(taken.is_err(), "{n}");
        assert!(b.dir.find_domain("two.example").await.unwrap().is_none(), "{n}");
        // Without names it is the command it was.
        b.run(Command::DomainAdd { name: "three.example".into(), mail_host: None, admin_host: None }, &[]).await.unwrap();
        let d3 = b.dir.find_domain("three.example").await.unwrap().unwrap();
        assert!(b.hosts.clone().unwrap().of_domain(d3.id).await.unwrap().is_empty(), "{n}");
    })
    .await;
}
