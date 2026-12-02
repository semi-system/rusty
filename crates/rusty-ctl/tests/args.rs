//! The command-line layer of `rustyctl`: bytes in, a typed command out, no I/O.

use rusty_ctl::{parse_args, Command, PasswordSource, Source};

fn p(args: &[&str]) -> Result<rusty_ctl::Parsed, rusty_ctl::UsageError> {
    let v: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    parse_args(&v)
}

fn cmd(args: &[&str]) -> Command {
    p(args).unwrap().command
}

#[test]
fn domain_commands() {
    assert_eq!(cmd(&["domain", "add", "example.com"]), Command::DomainAdd { name: "example.com".into(), mail_host: None, admin_host: None });
    assert_eq!(cmd(&["domain", "list"]), Command::DomainList);
    assert_eq!(cmd(&["domain", "disable", "example.com"]), Command::DomainDisable { name: "example.com".into() });
    assert_eq!(cmd(&["domain", "enable", "example.com"]), Command::DomainEnable { name: "example.com".into() });
}

#[test]
fn account_commands_and_password_sources() {
    assert_eq!(
        cmd(&["account", "add", "a@example.com"]),
        Command::AccountAdd { addr: "a@example.com".into(), password: PasswordSource::None }
    );
    assert_eq!(
        cmd(&["account", "add", "a@example.com", "--password-stdin"]),
        Command::AccountAdd { addr: "a@example.com".into(), password: PasswordSource::Stdin }
    );
    assert_eq!(
        cmd(&["account", "add", "--prompt", "a@example.com"]),
        Command::AccountAdd { addr: "a@example.com".into(), password: PasswordSource::Prompt }
    );
    assert_eq!(
        cmd(&["account", "set-password", "a@example.com", "--prompt"]),
        Command::AccountSetPassword { addr: "a@example.com".into(), password: PasswordSource::Prompt }
    );
    assert_eq!(cmd(&["account", "list"]), Command::AccountList { domain: None });
    assert_eq!(cmd(&["account", "list", "example.com"]), Command::AccountList { domain: Some("example.com".into()) });
    assert_eq!(cmd(&["account", "disable", "a@example.com"]), Command::AccountDisable { addr: "a@example.com".into() });
    assert_eq!(cmd(&["account", "enable", "a@example.com"]), Command::AccountEnable { addr: "a@example.com".into() });
}

#[test]
fn set_password_needs_a_source_and_two_sources_conflict() {
    assert!(p(&["account", "set-password", "a@example.com"]).is_err());
    assert!(p(&["account", "add", "a@example.com", "--prompt", "--password-stdin"]).is_err());
}

#[test]
fn a_password_on_the_command_line_is_refused_and_never_echoed() {
    for args in [
        vec!["account", "add", "a@example.com", "--password", "hunter2-secret"],
        vec!["account", "add", "a@example.com", "--password=hunter2-secret"],
        vec!["account", "set-password", "a@example.com", "hunter2-secret"],
        vec!["account", "add", "a@example.com", "-p", "hunter2-secret"],
    ] {
        let e = p(&args).expect_err("a password in argv must be refused");
        let shown = format!("{e} {e:?}");
        assert!(!shown.contains("hunter2-secret"), "echoed: {shown}");
    }
}

#[test]
fn alias_commands() {
    assert_eq!(
        cmd(&["alias", "add", "info@example.com", "a@example.com"]),
        Command::AliasAdd { alias: "info@example.com".into(), target: "a@example.com".into() }
    );
    assert_eq!(cmd(&["alias", "list"]), Command::AliasList { domain: None });
    assert_eq!(cmd(&["alias", "list", "example.com"]), Command::AliasList { domain: Some("example.com".into()) });
    assert_eq!(cmd(&["alias", "remove", "info@example.com"]), Command::AliasRemove { alias: "info@example.com".into() });
}

#[test]
fn dkim_and_check() {
    assert_eq!(
        cmd(&["dkim", "generate", "example.com"]),
        Command::DkimGenerate { domain: "example.com".into(), selector: "rusty".into() }
    );
    assert_eq!(
        cmd(&["dkim", "generate", "example.com", "--selector", "s1"]),
        Command::DkimGenerate { domain: "example.com".into(), selector: "s1".into() }
    );
    assert_eq!(
        cmd(&["dkim", "import", "example.com", "/root/dkim.pem"]),
        Command::DkimImport { domain: "example.com".into(), selector: "rusty".into(), key_file: "/root/dkim.pem".into() }
    );
    assert_eq!(
        cmd(&["dkim", "import", "example.com", "k.pem", "--selector", "s2"]),
        Command::DkimImport { domain: "example.com".into(), selector: "s2".into(), key_file: "k.pem".into() }
    );
    // generate makes ed25519 keys only; the old switch is gone rather than silently ignored.
    assert!(p(&["dkim", "generate", "example.com", "--ed25519"]).is_err());
    assert!(p(&["dkim", "import", "example.com"]).is_err(), "import needs a key file");
    assert!(p(&["dkim", "import", "example.com", "k.pem", "--selector", "-x"]).is_err());
    assert!(p(&["dkim", "import", "example.com", "k.pem", "--prompt"]).is_err());
    assert!(p(&["domain", "list", "--selector", "s"]).is_err(), "--selector only applies to dkim");
    assert_eq!(cmd(&["check"]), Command::Check);
}

#[test]
fn relay_check_takes_no_arguments_or_options_that_belong_elsewhere() {
    assert_eq!(cmd(&["relay", "check"]), Command::RelayCheck);
    assert!(p(&["relay"]).is_err(), "a subcommand is required");
    assert!(p(&["relay", "check", "extra"]).is_err());
    assert!(p(&["relay", "send"]).is_err());
    assert!(p(&["relay", "check", "--prompt"]).is_err(), "a relay check reads no password from the terminal");
    assert!(p(&["relay", "check", "--selector", "s"]).is_err());
    assert!(p(&["relay", "check", "--without-roles"]).is_err());
    assert!(p(&["--json", "relay", "check"]).unwrap().json);
}

#[test]
fn global_options_anywhere() {
    let a = p(&["--json", "domain", "list"]).unwrap();
    let b = p(&["domain", "list", "--json"]).unwrap();
    assert!(a.json && b.json);
    assert_eq!(a.source, Source::Config(None));
    let c = p(&["--config", "/etc/x.toml", "domain", "list"]).unwrap();
    assert_eq!(c.source, Source::Config(Some("/etc/x.toml".into())));
    let d = p(&["--dev", "--data-dir", "/tmp/d", "domain", "list"]).unwrap();
    assert_eq!(d.source, Source::Dev { data_dir: Some("/tmp/d".into()) });
    assert_eq!(p(&["--dev", "check"]).unwrap().source, Source::Dev { data_dir: None });
    assert!(!p(&["domain", "list"]).unwrap().json);
}

#[test]
fn bad_invocations_are_usage_errors_that_do_not_echo_input() {
    for args in [
        vec![],
        vec!["domain"],
        vec!["domain", "add"],
        vec!["domain", "add", "a.test", "extra"],
        vec!["domain", "frobnicate-token-xyz"],
        vec!["frobnicate-token-xyz"],
        vec!["--frobnicate-token-xyz", "domain", "list"],
        vec!["--data-dir", "/x", "domain", "list"],
        vec!["--dev", "--config", "/x", "domain", "list"],
        vec!["--config"],
        vec!["account", "add", "a@b.c", "--unknown-token-xyz"],
        vec!["dkim", "generate", "a.test", "--selector"],
        vec!["domain", "list", "--json", "extra"],
    ] {
        match p(&args) {
            Ok(x) => panic!("accepted {args:?}: {:?}", x.command),
            Err(e) => assert!(!format!("{e}").contains("token-xyz"), "echoed input: {e}"),
        }
    }
}

#[test]
fn help_is_a_command() {
    assert_eq!(cmd(&["help"]), Command::Help);
    assert_eq!(cmd(&["--help"]), Command::Help);
    assert_eq!(cmd(&["domain", "--help"]), Command::Help);
}

proptest::proptest! {
    #[test]
    fn parser_never_panics(args in proptest::collection::vec(".{0,20}", 0..8)) {
        let _ = parse_args(&args);
    }
}

#[test]
fn dkim_selectors_are_dns_labels() {
    for ok in ["s1", "rusty", "mail-2026", "a.b", "A1"] {
        assert!(p(&["dkim", "generate", "a.test", "--selector", ok]).is_ok(), "{ok}");
    }
    let long = "a".repeat(64);
    for bad in ["", "-x", "x-", "a b", "a/b", "a;b", "..", "é", long.as_str()] {
        assert!(p(&["dkim", "generate", "a.test", "--selector", bad]).is_err(), "{bad:?}");
    }
}

#[test]
fn db_commands() {
    assert_eq!(cmd(&["db", "migrate"]), Command::DbMigrate { require_roles: true });
    assert_eq!(cmd(&["db", "migrate", "--without-roles"]), Command::DbMigrate { require_roles: false });
    assert_eq!(cmd(&["--config", "/etc/rusty.toml", "db", "status"]), Command::DbStatus);
    // Options of other commands do not apply, and the db commands take no arguments.
    for bad in [
        &["db"][..],
        &["db", "migrate", "extra"],
        &["db", "status", "--without-roles"],
        &["db", "migrate", "--prompt"],
        &["db", "migrate", "--selector", "x"],
        &["db", "drop"],
        &["domain", "list", "--without-roles"],
    ] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn seal_keygen_and_seal_show_take_one_file() {
    assert_eq!(cmd(&["seal", "keygen", "/etc/rusty/unseal.key"]), Command::SealKeygen { file: "/etc/rusty/unseal.key".into() });
    assert_eq!(cmd(&["seal", "show", "/etc/rusty/unseal.key"]), Command::SealShow { file: "/etc/rusty/unseal.key".into() });
    assert!(p(&["seal"]).is_err());
    assert!(p(&["seal", "keygen"]).is_err());
    assert!(p(&["seal", "keygen", "a", "b"]).is_err());
    assert!(p(&["seal", "rotate", "a"]).is_err());
    assert!(p(&["seal", "keygen", "a", "--prompt"]).is_err());
    assert!(p(&["--json", "seal", "show", "/k"]).unwrap().json);
}

#[test]
fn domain_dns_and_domain_check_take_one_domain() {
    assert_eq!(cmd(&["domain", "dns", "example.com"]), Command::DomainDns { name: "example.com".into() });
    assert_eq!(cmd(&["domain", "check", "example.com"]), Command::DomainCheck { name: "example.com".into() });
    assert!(p(&["domain", "check"]).is_err());
    assert!(p(&["domain", "dns"]).is_err());
    assert!(p(&["domain", "check", "a.example", "b.example"]).is_err());
    assert!(p(&["domain", "check", "example.com", "--prompt"]).is_err());
    assert!(p(&["domain", "check", "example.com", "--selector", "s"]).is_err());
    assert!(p(&["--json", "domain", "check", "example.com"]).unwrap().json);
}

#[test]
fn dkim_generate_sealed_is_a_flag_of_dkim_generate_only() {
    assert_eq!(
        cmd(&["dkim", "generate", "example.com", "--sealed"]),
        Command::DkimGenerateSealed { domain: "example.com".into(), selector: "rusty".into() }
    );
    assert_eq!(
        cmd(&["dkim", "generate", "example.com", "--sealed", "--selector", "s1"]),
        Command::DkimGenerateSealed { domain: "example.com".into(), selector: "s1".into() }
    );
    assert!(matches!(cmd(&["dkim", "generate", "example.com"]), Command::DkimGenerate { .. }), "without the flag it is the file command");
    for bad in [&["dkim", "import", "example.com", "k.pem", "--sealed"][..], &["domain", "list", "--sealed"], &["check", "--sealed"], &["seal", "keygen", "/k", "--sealed"]] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn domain_relay_commands_parse_with_defaults_and_refuse_their_options_elsewhere() {
    use rusty_core::config::RelayTls;
    assert_eq!(
        cmd(&["domain", "relay", "set", "example.com", "--host", "smtp.mail.net"]),
        Command::DomainRelaySet {
            name: "example.com".into(),
            host: "smtp.mail.net".into(),
            port: 587,
            tls: RelayTls::Starttls,
            user: None,
            spf_include: None,
            password: PasswordSource::None
        }
    );
    assert_eq!(
        cmd(&["domain", "relay", "set", "example.com", "--host", "h.net", "--tls", "implicit", "--user", "u", "--spf-include", "spf.h.net", "--password-stdin"]),
        Command::DomainRelaySet {
            name: "example.com".into(),
            host: "h.net".into(),
            port: 465,
            tls: RelayTls::Implicit,
            user: Some("u".into()),
            spf_include: Some("spf.h.net".into()),
            password: PasswordSource::Stdin
        }
    );
    assert!(matches!(cmd(&["domain", "relay", "set", "example.com", "--host", "h.net", "--tls", "none", "--port", "25"]), Command::DomainRelaySet { port: 25, .. }));
    assert_eq!(cmd(&["domain", "relay", "show", "example.com"]), Command::DomainRelayShow { name: "example.com".into() });
    assert_eq!(cmd(&["domain", "relay", "remove", "example.com"]), Command::DomainRelayRemove { name: "example.com".into() });
    assert_eq!(cmd(&["domain", "relay", "check", "example.com"]), Command::DomainRelayCheck { name: "example.com".into() });
    assert!(p(&["domain", "relay", "check", "example.com", "--host", "h.net"]).is_err());
    for bad in [
        &["domain", "relay", "set", "example.com"][..],
        &["domain", "relay", "set", "example.com", "--host", "h.net", "--tls", "ssl"],
        &["domain", "relay", "set", "example.com", "--host", "h.net", "--port", "x"],
        &["domain", "relay", "set", "example.com", "--host", "h.net", "--port", "70000"],
        &["domain", "relay", "set", "example.com", "--host", "h.net", "--selector", "s"],
        &["domain", "relay", "show", "example.com", "--host", "h.net"],
        &["domain", "relay", "show", "example.com", "--prompt"],
        &["domain", "relay", "remove", "example.com", "--user", "u"],
        &["domain", "list", "--host", "h.net"],
        &["account", "add", "a@example.com", "--user", "u"],
        &["domain", "relay"],
        &["domain", "relay", "set"],
    ] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn admin_commands_parse() {
    assert_eq!(cmd(&["admin", "grant", "a@example.com"]), Command::AdminGrant { addr: "a@example.com".into(), domain: None });
    assert_eq!(cmd(&["admin", "grant", "a@example.com", "example.com"]), Command::AdminGrant { addr: "a@example.com".into(), domain: Some("example.com".into()) });
    assert_eq!(cmd(&["admin", "revoke", "a@example.com"]), Command::AdminRevoke { addr: "a@example.com".into() });
    assert_eq!(cmd(&["admin", "list"]), Command::AdminList);
    for bad in [&["admin"][..], &["admin", "grant"], &["admin", "grant", "a@x.com", "x.com", "y.com"], &["admin", "list", "x"], &["admin", "grant", "a@x.com", "--prompt"], &["admin", "list", "--selector", "s"]] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn blobs_verify_takes_nothing_else() {
    assert_eq!(cmd(&["blobs", "verify"]), Command::BlobsVerify);
    for bad in [&["blobs"][..], &["blobs", "verify", "x"], &["blobs", "fix"], &["blobs", "verify", "--prompt"], &["blobs", "verify", "--selector", "s"]] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn storage_set_needs_its_settings_and_the_credentials_on_stdin_and_nothing_else_takes_them() {
    let set = ["storage", "set", "example.org", "--endpoint", "https://s3.example-cloud.com", "--region", "eu-west-3", "--bucket", "tenant-mail", "--credentials-stdin"];
    match cmd(&set) {
        Command::StorageSet { name, endpoint, region, bucket, prefix, path_style } => {
            assert_eq!((name.as_str(), endpoint.as_str(), region.as_str(), bucket.as_str(), prefix.as_str(), path_style), ("example.org", "https://s3.example-cloud.com", "eu-west-3", "tenant-mail", "", false));
        }
        other => panic!("{other:?}"),
    }
    let mut with_prefix = set.to_vec();
    with_prefix.extend(["--prefix", "mail/a", "--path-style"]);
    assert!(matches!(cmd(&with_prefix), Command::StorageSet { path_style: true, .. }));
    assert!(matches!(cmd(&["storage", "show", "example.org"]), Command::StorageShow { .. }));
    // A key never travels on the command line, and a missing setting is a usage error.
    assert!(parse_args(&["storage", "set", "example.org", "--endpoint", "https://h.example.com", "--region", "r", "--bucket", "bbb"].map(String::from)).is_err(), "no --credentials-stdin");
    assert!(parse_args(&["storage", "set", "example.org", "--region", "r", "--bucket", "bbb", "--credentials-stdin"].map(String::from)).is_err(), "no --endpoint");
    assert!(parse_args(&["storage", "set", "example.org", "--endpoint", "https://h.example.com", "--region", "r", "--bucket", "bbb", "--credentials-stdin", "--prompt"].map(String::from)).is_err(), "--prompt does not apply");
    assert!(parse_args(&["storage", "show", "example.org", "--bucket", "x"].map(String::from)).is_err(), "options of set on show");
    assert!(parse_args(&["domain", "add", "example.org", "--credentials-stdin"].map(String::from)).is_err(), "options of set elsewhere");
}

#[test]
fn the_pool_commands_parse_their_settings_and_refuse_options_that_belong_to_others() {
    use rusty_store::repo::BackendState;
    let p = |a: &[&str]| parse_args(&a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    match cmd(&["storage", "pool", "example.org", "--copies", "2", "--sync-copies", "1", "--placement", "ordered", "--read", "ordered"]) {
        Command::StoragePool { policy, .. } => assert_eq!((policy.copies, policy.sync_copies), (2, 1)),
        other => panic!("{other:?}"),
    }
    assert!(matches!(cmd(&["storage", "pool", "example.org"]), Command::StoragePool { .. }), "JBOD is the default");
    for bad in [
        vec!["storage", "pool", "example.org", "--copies", "0"],
        vec!["storage", "pool", "example.org", "--copies", "2", "--sync-copies", "3"],
        vec!["storage", "pool", "example.org", "--copies", "x"],
        vec!["storage", "pool", "example.org", "--placement", "random"],
        vec!["storage", "set", "example.org", "--copies", "2"],
    ] {
        assert!(p(&bad).is_err(), "{bad:?}");
    }
    let add = ["storage", "backend", "add", "example.org", "a", "--endpoint", "https://s3.example-cloud.com", "--region", "r", "--bucket", "bbb", "--weight", "300", "--credentials-stdin"];
    match cmd(&add) {
        Command::StorageBackendAdd { backend, weight, .. } => assert_eq!((backend.as_str(), weight), ("a", 300)),
        other => panic!("{other:?}"),
    }
    assert!(p(&["storage", "backend", "add", "example.org", "a", "--endpoint", "https://s3.example-cloud.com", "--region", "r", "--bucket", "bbb"]).is_err(), "no --credentials-stdin");
    assert!(p(&["storage", "backend", "add", "example.org", "a", "--region", "r", "--bucket", "bbb", "--credentials-stdin"]).is_err(), "no --endpoint");
    assert!(matches!(cmd(&["storage", "backend", "rekey", "example.org", "a", "--credentials-stdin"]), Command::StorageBackendRekey { .. }));
    assert!(p(&["storage", "backend", "rekey", "example.org", "a"]).is_err());
    assert!(p(&["storage", "backend", "rekey", "example.org", "a", "--credentials-stdin", "--bucket", "x"]).is_err(), "rekey changes keys only");
    match cmd(&["storage", "backend", "set", "example.org", "a", "--state", "draining", "--weight", "5"]) {
        Command::StorageBackendSet { state, weight, .. } => assert_eq!((state, weight), (Some(BackendState::Draining), Some(5))),
        other => panic!("{other:?}"),
    }
    assert!(p(&["storage", "backend", "set", "example.org", "a"]).is_err(), "nothing to set");
    assert!(p(&["storage", "backend", "set", "example.org", "a", "--state", "gone"]).is_err());
    assert!(p(&["storage", "backend", "remove", "example.org", "a", "--state", "active"]).is_err(), "--state is for set");
    assert!(matches!(cmd(&["storage", "backend", "remove", "example.org", "a"]), Command::StorageBackendRemove { .. }));
}

#[test]
fn domain_add_takes_the_two_host_names_cleaned_and_refuses_them_elsewhere() {
    assert_eq!(
        cmd(&["domain", "add", "example.com", "--mail-host", " Mail.Example.COM ", "--admin-host", "admin.example.com"]),
        Command::DomainAdd { name: "example.com".into(), mail_host: Some("mail.example.com".into()), admin_host: Some("admin.example.com".into()) }
    );
    assert_eq!(
        cmd(&["domain", "add", "example.com", "--admin-host", "admin.example.com"]),
        Command::DomainAdd { name: "example.com".into(), mail_host: None, admin_host: Some("admin.example.com".into()) }
    );
    for bad in [
        &["domain", "add", "example.com", "--mail-host", "nodots"][..],
        &["domain", "add", "example.com", "--mail-host", "192.0.2.1"],
        &["domain", "add", "example.com", "--admin-host", "a b.example.com"],
        &["domain", "add", "example.com", "--mail-host", "x.example.com", "--admin-host", "X.example.com"],
        &["domain", "add", "example.com", "--mail-host"],
        &["domain", "list", "--mail-host", "mail.example.com"],
    ] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}
