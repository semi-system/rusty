//! `rusty ctl` / `rustyctl`: the composition root of the administration commands. It parses the
//! command line (`rusty-ctl`), reads the configuration, opens the store, builds the `Directory`
//! facade and the password reader (standard input or the terminal), runs the command and prints
//! the result. All command logic lives in `rusty-ctl`; this file only wires.
//!
//! Exit codes: 0 success, 1 the command failed, 2 usage error.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use rusty_core::config::{Profile, StartupConfig};
use rusty_ctl::{
    execute, parse_args, render, CtlEnv, CtlError, PasswordReader, PasswordSource, Secret, Source, USAGE,
};
use rusty_directory::Directory;
use rusty_store::Store;

use crate::cli::{dev_config, DEFAULT_CONFIG_PATH};
use crate::daemon::prepare_dev_dirs;

/// Longest password line read from standard input or the terminal.
const MAX_PASSWORD_LINE: u64 = 4096;

/// Passwords from standard input (one line) or the controlling terminal (twice, no echo).
struct TerminalPasswords;

fn trim_line(mut line: Vec<u8>) -> Result<Secret, CtlError> {
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    let s = String::from_utf8(line).map_err(|_| CtlError::runtime("password: not valid UTF-8"))?;
    if s.is_empty() {
        return Err(CtlError::runtime("password: empty"));
    }
    Ok(Secret::new(s))
}

/// One line of at most `MAX_PASSWORD_LINE` bytes; a longer one is refused (never truncated).
fn read_line_bounded(r: &mut impl BufRead) -> Result<Vec<u8>, CtlError> {
    let mut buf = Vec::new();
    r.take(MAX_PASSWORD_LINE + 1)
        .read_until(b'\n', &mut buf)
        .map_err(|_| CtlError::runtime("password: cannot read it"))?;
    if buf.len() as u64 > MAX_PASSWORD_LINE {
        return Err(CtlError::runtime("password: too long"));
    }
    Ok(buf)
}

fn prompt_tty() -> Result<Secret, CtlError> {
    let no_tty = || CtlError::runtime("no terminal available; use --password-stdin");
    let mut tty = OpenOptions::new().read(true).write(true).open("/dev/tty").map_err(|_| no_tty())?;
    let saved = rustix::termios::tcgetattr(&tty).map_err(|_| no_tty())?;
    let mut quiet = saved.clone();
    quiet.local_modes.remove(rustix::termios::LocalModes::ECHO);
    rustix::termios::tcsetattr(&tty, rustix::termios::OptionalActions::Flush, &quiet).map_err(|_| no_tty())?;
    // Echo comes back on every path out of here.
    let result = (|| {
        let mut ask = |text: &str| -> Result<Vec<u8>, CtlError> {
            let _ = write!(tty, "{text}");
            let _ = tty.flush();
            let mut reader = std::io::BufReader::new(&tty);
            let line = read_line_bounded(&mut reader);
            let _ = writeln!(&tty);
            line
        };
        let first = ask("Password: ")?;
        let second = ask("Repeat password: ")?;
        if first != second {
            return Err(CtlError::runtime("password: the two entries differ"));
        }
        trim_line(first)
    })();
    let _ = rustix::termios::tcsetattr(&tty, rustix::termios::OptionalActions::Flush, &saved);
    result
}

impl PasswordReader for TerminalPasswords {
    fn read(&mut self, source: PasswordSource) -> Result<Secret, CtlError> {
        match source {
            PasswordSource::Stdin => {
                let stdin = std::io::stdin();
                let line = read_line_bounded(&mut stdin.lock())?;
                trim_line(line)
            }
            PasswordSource::Prompt => prompt_tty(),
            PasswordSource::None => Err(CtlError::usage("no password source")),
        }
    }
}

fn config_for(source: &Source) -> Result<(StartupConfig, bool, String), String> {
    match source {
        Source::Dev { data_dir } => {
            let cfg = dev_config(data_dir.as_deref(), true)?;
            Ok((cfg, true, "development profile".to_owned()))
        }
        Source::Config(path) => {
            let path = path.clone().unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH));
            let cfg = StartupConfig::load(&path).map_err(|e| format!("configuration: {e}"))?;
            // The start-up rules of a process that serves nothing (hostname, the database settings): rustyctl opens no listener, so the TLS rule for authenticated listeners is the business of
            // the services and their own files. The role of the gc service has no listener.
            cfg.check_startup_for(Profile::Production, Some(rusty_core::config::Role::Gc)).map_err(|e| format!("configuration: {e}"))?;
            Ok((cfg, false, "read".to_owned()))
        }
    }
}

async fn open_directory(cfg: &StartupConfig, dev: bool) -> Result<(Store, Directory), String> {
    if dev {
        prepare_dev_dirs(cfg).await.map_err(|e| e.to_string())?;
    }
    let profile = if dev { Profile::Dev } else { Profile::Production };
    let sc = rusty_runtime::store::store_config(cfg, profile).map_err(|e| e.to_string())?;
    let store = Store::open(sc).await.map_err(|e| format!("cannot open the database: {e}"))?;
    let dir = Directory::with_repo(store.repos().directory.clone());
    Ok((store, dir))
}

/// Entry point of `rusty ctl ...` (the arguments after `ctl`).
pub fn run(args: Vec<OsString>) -> ExitCode {
    let prog = "rustyctl";
    let Some(args) = args.into_iter().map(|a| a.into_string().ok()).collect::<Option<Vec<String>>>() else {
        eprintln!("{prog}: arguments must be valid UTF-8\n{USAGE}");
        return ExitCode::from(2);
    };
    let parsed = match parse_args(&args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{prog}: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if parsed.command == rusty_ctl::Command::Help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    // The key file commands need no configuration and no database.
    if let Some(result) = rusty_ctl::run_seal_file_command(&parsed.command) {
        return match result {
            Ok(outcome) => {
                let text = render(&outcome, parsed.json);
                if !text.is_empty() {
                    println!("{text}");
                }
                ExitCode::from(u8::from(outcome.failed))
            }
            Err(e) => {
                if parsed.json {
                    eprintln!("{}", serde_error(&e));
                } else {
                    eprintln!("{prog}: {e}");
                }
                ExitCode::from(e.exit)
            }
        };
    }
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("{prog}: cannot start the runtime: {e}");
            return ExitCode::from(1);
        }
    };
    ExitCode::from(rt.block_on(async move {
        let (cfg, dev, note) = match config_for(&parsed.source) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("{prog}: {e}");
                return 1;
            }
        };
        if parsed.command == rusty_ctl::Command::BlobsInit {
            // With `[blob_s3]` the blob store is the bucket: make it (a bucket that is already ours is not an error). For a stack that runs its own S3 server; an operator's bucket exists already.
            if let Some(s3) = &cfg.blob_s3 {
                let made = match rusty_s3::platform_client(s3, &rusty_svc::FileSecretSource::new()) {
                    Ok(c) => c.create_bucket().await.map_err(|e| format!("{e:?}")),
                    Err(e) => Err(e.to_string()),
                };
                return match made {
                    Ok(()) => {
                        println!("{}", if parsed.json { serde_json::json!({ "bucket": s3.bucket }).to_string() } else { format!("blob bucket ready: {}", s3.bucket) });
                        0
                    }
                    Err(e) => {
                        eprintln!("{prog}: cannot make the blob bucket: {e}");
                        1
                    }
                };
            }
            return match rusty_store::FsBlobStore::init(&cfg.blob_dir).await {
                Ok(()) => {
                    println!("{}", if parsed.json { serde_json::json!({ "blob_dir": cfg.blob_dir }).to_string() } else { format!("blob directory ready: {}", cfg.blob_dir.display()) });
                    0
                }
                Err(e) => {
                    eprintln!("{prog}: cannot initialise the blob directory: {e}");
                    1
                }
            };
        }
        if matches!(parsed.command, rusty_ctl::Command::DbMigrate { .. } | rusty_ctl::Command::DbStatus) {
            return run_db(prog, &cfg, &parsed).await;
        }
        if parsed.command == rusty_ctl::Command::RelayCheck {
            return run_relay_check(prog, &cfg, parsed.json).await;
        }
        let (store, directory) = match open_directory(&cfg, dev).await {
            Ok(x) => x,
            Err(e) => {
                eprintln!("{prog}: {e}");
                return 1;
            }
        };
        if let rusty_ctl::Command::CertsExport { dir } = &parsed.command {
            let done = export_certs(&cfg, &store, dir).await;
            let _ = store.close().await;
            return match done {
                Ok(n) => {
                    println!("{}", if parsed.json { serde_json::json!({ "certificates": n }).to_string() } else { format!("certificates written: {n}") });
                    0
                }
                Err(e) => {
                    eprintln!("{prog}: cannot export the certificates: {e}");
                    1
                }
            };
        }
        let dns = rusty_store::DnsStore::with_repo(store.repos().dns.clone());
        let mut passwords = TerminalPasswords;
        // The live resolver is built only for the command that asks DNS; it reads the system resolver configuration.
        let live = if matches!(parsed.command, rusty_ctl::Command::DomainCheck { .. }) {
            match rusty_smtp::stack::LiveDns::from_config(&cfg.outbound) {
                Ok(l) => Some(l),
                Err(e) => {
                    eprintln!("{prog}: cannot set up the DNS resolver: {e}");
                    let _ = store.close().await;
                    return 1;
                }
            }
        } else {
            None
        };
        // The blob store is opened only for the command that reads it (the other commands need no blob directory).
        let needs_blobs = parsed.command == rusty_ctl::Command::BlobsVerify
            || matches!(
                parsed.command,
                rusty_ctl::Command::MailboxDeleted { .. } | rusty_ctl::Command::MailboxRecover { .. } | rusty_ctl::Command::MailboxExport { .. } | rusty_ctl::Command::MailboxImport { .. }
            );
        let blob_store = if needs_blobs {
            match crate::daemon::platform_blobs(&cfg).await {
                Ok(b) => Some(b),
                Err(e) => {
                    eprintln!("{prog}: cannot open the blob store: {e}");
                    let _ = store.close().await;
                    return 1;
                }
            }
        } else {
            None
        };
        // `blobs verify` checks every store, so it needs the router of the tenants' stores and pools. Without the unsealing key a store of buckets cannot be opened here: it is
        // reported as not checked, never skipped silently.
        let router = blob_store.as_ref().map(|platform| {
            let platform = platform.clone();
            let opener: std::sync::Arc<dyn rusty_store::StoreOpener> = match crate::daemon::tenant_store_opener(&cfg, &store) {
                Ok((o, _, _)) => o,
                Err(e) => {
                    eprintln!("{prog}: the tenants' buckets cannot be opened here: {e}");
                    std::sync::Arc::new(rusty_store::KindOpener::new())
                }
            };
            std::sync::Arc::new(rusty_store::BlobStores::new(platform, store.repos().blob_stores.clone(), opener))
        });
        // The `mailbox` commands read and write mail through the same stores the services use.
        let mail_env = match (&router, &parsed.command) {
            (Some(r), rusty_ctl::Command::MailboxDeleted { .. } | rusty_ctl::Command::MailboxRecover { .. } | rusty_ctl::Command::MailboxExport { .. } | rusty_ctl::Command::MailboxImport { .. }) => Some(rusty_ctl::MailEnv {
                repo: store.repos().mailbox.clone(),
                stores: r.clone(),
                max_message_bytes: usize::try_from(cfg.max_message_bytes).unwrap_or(usize::MAX),
            }),
            _ => None,
        };
        let gc = rusty_store::Gc::new(store.repos().gc.clone());
        let relay = cfg.outbound.relay.as_ref();
        // The configuration was validated, so a present `[sealing]` holds a well-formed key.
        let sealing = cfg.sealing.as_ref().and_then(|s| rusty_seal::SealingKey::from_text(&s.public_key).ok());
        let sealed = rusty_store::SealedWriter::with_repo(store.repos().sealed.clone());
        let relays = rusty_store::RelayStore::with_repo(store.repos().relay.clone());
        let blob_stores = rusty_store::BlobStoreAdmin::with_repo(store.repos().blob_stores.clone());
        let pools = rusty_store::BlobPoolAdmin::with_repos(store.repos().blob_stores.clone(), store.repos().blob_pool.clone());
        let jobs = rusty_store::JobQueue::with_repo(store.repos().jobs.clone());
        let admins = rusty_store::AdminStore::with_repo(store.repos().admin.clone());
        let mut env = CtlEnv {
            directory: &directory,
            hosts: Some(store.repos().hosts.as_ref()),
            passwords: &mut passwords,
            hostname: cfg.hostname.as_deref(),
            config_note: &note,
            dkim_dir: cfg.outbound.dkim_dir.as_deref(),
            dns: &dns,
            outbound: rusty_ctl::OutboundFacts {
                public_ips: &cfg.outbound.public_ips,
                via_relay: relay.is_some(),
                spf_include: relay.and_then(|r| r.spf_include.as_deref()),
            },
            live_dns: live.as_ref(),
            sealing: sealing.as_ref(),
            sealed: Some(&sealed),
            relays: Some(&relays),
            blob_stores: Some(&blob_stores),
            pools: Some(&pools),
            blobs: blob_store.as_ref().map(|b| &**b as &dyn rusty_store::BlobStore),
            gc: Some(&gc),
            stores: router.as_ref().map(|r| &**r as &dyn rusty_store::BlobRouter),
            jobs: Some(&jobs),
            admins: Some(&admins),
            mail: mail_env,
        };
        let code = match execute(&parsed.command, &mut env).await {
            Ok(outcome) => {
                let text = render(&outcome, parsed.json);
                if !text.is_empty() {
                    println!("{text}");
                }
                // A check that found a wrong required record printed its report and exits 1, like any failed gate.
                u8::from(outcome.failed)
            }
            Err(e) => {
                if parsed.json {
                    eprintln!("{}", serde_error(&e));
                } else {
                    eprintln!("{prog}: {e}");
                }
                e.exit
            }
        };
        // A failure while closing the pool is reported but does not hide the result.
        if let Err(e) = store.close().await {
            eprintln!("{prog}: closing the database failed: {e}");
            return if code == 0 { 1 } else { code };
        }
        code
    }))
}

async fn export_certs(cfg: &StartupConfig, store: &Store, dir: &std::path::Path) -> rusty_core::Result<usize> {
    use rusty_svc::CertSource;
    let secrets = rusty_svc::FileSecretSource::new();
    let Some(unsealer) = crate::daemon::unsealer_of(cfg, &secrets)? else { return Err(rusty_core::Error::Invalid("set [unsealing] key_files: the certificates are sealed".into())) };
    let source = rusty_s3::DbCertSource::new(rusty_store::SealedReader::with_repo(store.repos().sealed.clone()), std::sync::Arc::new(unsealer));
    crate::certs_export::write_dir(dir, &source.certs().await?)
}

/// `db migrate` and `db status`: the migrator role against Postgres directly; never the daemon's role,
/// never through a pooler.
async fn run_db(prog: &str, cfg: &StartupConfig, parsed: &rusty_ctl::Parsed) -> u8 {
    use rusty_store::{migrate_postgres, schema_status, SchemaState};
    let say = |text: String, json: serde_json::Value| {
        println!("{}", if parsed.json { json.to_string() } else { text });
    };
    let (url, security) = match rusty_runtime::store::migrator_target(cfg) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("{prog}: {e}");
            return 1;
        }
    };
    let name = |s: &SchemaState| format!("{s:?}").to_lowercase();
    match &parsed.command {
        rusty_ctl::Command::DbStatus => match schema_status(&url, &security).await {
            Ok(s) => {
                say(
                    format!("schema: {} (applied {}, expected {}, pending {:?})", name(&s.state), s.applied.len(), s.expected.len(), s.pending()),
                    serde_json::json!({ "state": name(&s.state), "applied": s.applied, "expected": s.expected, "pending": s.pending() }),
                );
                if s.state == SchemaState::Current { 0 } else { 1 }
            }
            Err(e) => {
                eprintln!("{prog}: {e}");
                1
            }
        },
        rusty_ctl::Command::DbMigrate { require_roles } => match migrate_postgres(&url, &security, *require_roles).await {
            Ok(r) => {
                let applied_now: Vec<i64> = r.after.applied.iter().copied().filter(|v| !r.before.applied.contains(v)).collect();
                say(
                    format!("schema: {} (newly applied {:?}); privilege matrix {}", name(&r.after.state), applied_now, if r.grants_applied { "applied" } else { "NOT applied (roles missing)" }),
                    serde_json::json!({ "state": name(&r.after.state), "applied_now": applied_now, "grants_applied": r.grants_applied }),
                );
                0
            }
            Err(e) => {
                eprintln!("{prog}: {e}");
                1
            }
        },
        _ => 2,
    }
}

/// `relay check`: the worker's steps up to the login against the configured relay, with the same resolver, TLS
/// roots and password reader as the daemon, and no mail. No database is opened. Exit 0 when the relay works,
/// 1 when it does not (the reason is one fixed line: nothing secret and nothing the relay said is printed).
async fn run_relay_check(prog: &str, cfg: &StartupConfig, json: bool) -> u8 {
    use rusty_smtp::outbound::dial::TcpDialer;
    use rusty_smtp::outbound::relay_check::{check_relay, RelayCheckDeps, RelayFailure};
    use rusty_smtp::outbound::tls::RustlsUpgrader;
    use rusty_smtp::stack::DnsStack;
    use rusty_svc::FileSecretSource;

    let fail = |e: &dyn std::fmt::Display, extra: Option<Vec<String>>| {
        if json {
            eprintln!("{}", serde_json::json!({ "ok": false, "error": e.to_string(), "offered": extra }));
        } else {
            eprintln!("{prog}: relay check failed: {e}");
            if let Some(o) = extra {
                eprintln!("{prog}: the relay offers: {}", if o.is_empty() { "no login mechanism".to_owned() } else { o.join(" ") });
            }
        }
        1
    };
    let hostname = cfg.hostname.clone().unwrap_or_else(|| "localhost".to_owned());
    let helo = cfg.outbound.helo_name.clone().unwrap_or_else(|| hostname.clone());
    let dns = match DnsStack::from_config(&cfg.outbound, &hostname) {
        Ok(d) => d,
        Err(e) => return fail(&format!("cannot start the DNS resolver: {e}"), None),
    };
    let tls = match RustlsUpgrader::new(cfg.outbound.ca_bundle.as_deref()) {
        Ok(t) => t,
        Err(e) => return fail(&format!("{e}"), None),
    };
    let secrets = FileSecretSource::new();
    let deps = RelayCheckDeps { resolver: dns.resolver.as_ref(), dialer: &TcpDialer, tls: &tls, secrets: &secrets, helo: &helo };
    match check_relay(&cfg.outbound, &deps).await {
        Ok(r) => {
            let tls_text = match &r.tls {
                Some(t) => format!("{}, certificate {}", t.protocol, if t.verified { "verified" } else { "NOT verified" }),
                None => "none (plain text)".to_owned(),
            };
            if json {
                println!(
                    "{}",
                    serde_json::json!({
                        "ok": true, "host": r.host, "address": r.address.to_string(), "port": r.port,
                        "tls": r.tls.as_ref().map(|t| serde_json::json!({ "protocol": t.protocol, "verified": t.verified })),
                        "offered": r.offered, "mechanism": r.mechanism, "size_limit": r.size_limit,
                    })
                );
            } else {
                println!("relay: {}:{} ({})", r.host, r.port, r.address);
                println!("tls: {tls_text}");
                match &r.mechanism {
                    Some(m) => println!("login: {m} accepted (offered: {})", r.offered.join(" ")),
                    None => println!("login: none configured"),
                }
                if let Some(s) = r.size_limit {
                    println!("size limit: {s} bytes");
                }
                println!("no mail was sent");
            }
            0
        }
        Err(RelayFailure::NoMechanism { offered }) => fail(&RelayFailure::NoMechanism { offered: Vec::new() }, Some(offered)),
        Err(e) => fail(&e, None),
    }
}

/// A failure in `--json` mode, so a script reads one format on both streams.
fn serde_error(e: &CtlError) -> String {
    serde_json::json!({ "error": e.to_string() }).to_string()
}

#[cfg(test)]
mod export_tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use rusty_store::fixtures::pg_db::{pg_admin_url, PgTestDb};
    use rusty_store::StoreConfig;

    #[tokio::test]
    async fn a_sealed_certificate_comes_out_as_a_pem_file_and_the_key_is_required() {
        let db = PgTestDb::create(&pg_admin_url().expect("RUSTY_TEST_PG_URL is not set")).await;
        let store = Store::open(StoreConfig::postgres(db.url())).await.unwrap();
        let (unsealing, sealing) = rusty_seal::generate();
        let sealed = rusty_svc::seal_host_cert_for(&sealing, rusty_svc::HOST_CERT_ACME_PURPOSE, "mail.a.test", "CHAIN\n", "KEY\n").unwrap();
        rusty_store::SealedWriter::with_repo(store.repos().sealed.clone())
            .put(rusty_svc::HOST_CERT_KIND, rusty_svc::host_id("mail.a.test"), rusty_svc::HOST_CERT_ACME_PURPOSE, &sealing.id().to_hex(), &sealed)
            .await
            .unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let key = tmp.path().join("unseal.key");
        std::fs::write(&key, unsealing.to_text().as_bytes()).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let out = tmp.path().join("hosts");

        let base = "blob_dir = \"/a/blobs\"\nstore = { url = \"postgres://rusty_gc@db.internal:5432/rusty\", password_file = \"/run/secrets/pg\" }\n";
        let none = StartupConfig::from_toml_str(base).unwrap();
        assert!(export_certs(&none, &store, &out).await.is_err(), "without the key nothing is written");
        let cfg = StartupConfig::from_toml_str(&format!("{base}[unsealing]\nkey_files = [\"{}\"]\n", key.display())).unwrap();
        assert_eq!(export_certs(&cfg, &store, &out).await.unwrap(), 1);
        assert_eq!(std::fs::read_to_string(out.join("mail.a.test.pem")).unwrap(), "CHAIN\nKEY\n");
    }
}
