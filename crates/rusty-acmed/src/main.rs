//! `rusty-acme`: the certificate service as its own binary.
//!
//! ```text
//! rusty-acme [--config FILE]        (default /etc/rusty/acme.toml)
//! rusty-acme healthcheck [--config FILE]   exit 0 when the running service answers, 1 when not (the container HEALTHCHECK)
//! ```
//!
//! Exit status: 0 after a clean stop, 1 for a runtime failure, 2 for a bad command line or configuration. Logs go to standard error.
#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use rusty_core::config::{Profile, Role, StartupConfig};
use rusty_runtime::process::Signals;
use rusty_runtime::store::store_config;
use rusty_store::Store;
use tokio_util::sync::CancellationToken;

const DEFAULT_CONFIG: &str = "/etc/rusty/acme.toml";

fn usage() -> ExitCode {
    eprintln!("usage: rusty-acme [healthcheck] [--config FILE]");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    let health = args.peek().is_some_and(|a| a == "healthcheck");
    if health {
        args.next();
    }
    let mut config: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.to_str() {
            Some("--help" | "-h") => {
                println!("usage: rusty-acme [healthcheck] [--config FILE]");
                return ExitCode::SUCCESS;
            }
            Some("--config") => match args.next() {
                Some(v) => config = Some(PathBuf::from(v)),
                None => return usage(),
            },
            _ => return usage(),
        }
    }
    let path = config.unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG));
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("rusty-acme: cannot start the runtime: {e}");
            return ExitCode::from(1);
        }
    };
    if health {
        return runtime.block_on(async move { ExitCode::from(healthcheck(path).await) });
    }
    runtime.block_on(async move { ExitCode::from(run(path).await) })
}

fn load(path: &std::path::Path) -> Option<StartupConfig> {
    match StartupConfig::load_for(Role::Acme, path).and_then(|c| c.check_startup_for(Profile::Production, Some(Role::Acme)).map(|()| c)) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("rusty-acme: {e}");
            None
        }
    }
}

async fn healthcheck(path: PathBuf) -> u8 {
    let Some(cfg) = load(&path) else { return 2 };
    let Some(acme) = cfg.acme.as_ref() else { return 2 };
    u8::from(!rusty_acmed::healthy(acme.listen, std::time::Duration::from_secs(5)).await)
}

async fn run(path: PathBuf) -> u8 {
    // Signals first: a SIGTERM that arrives early must not kill the process before the store is closed.
    let signals = match Signals::claim() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("rusty-acme: cannot claim the termination signals: {e}");
            return 1;
        }
    };
    let Some(cfg) = load(&path) else { return 2 };
    if let Err(e) = rusty_svc::init_logging(cfg.log_level, cfg.log_format) {
        eprintln!("rusty-acme: {e}");
        return 1;
    }
    let store_cfg = match store_config(&cfg, Profile::Production) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("rusty-acme: {e}");
            return 2;
        }
    };
    let store = match Store::open(store_cfg).await {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "cannot open the database");
            return 1;
        }
    };
    let stop = CancellationToken::new();
    let running = match rusty_acmed::start(&cfg, &store, stop.clone()).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(error = %e, "cannot start the certificate service");
            let _ = store.close().await;
            return 1;
        }
    };
    let signal_task = signals.spawn(stop.clone(), None);
    tracing::info!(addr = %running.addr, "certificate service listening");
    let ended = match running.task.await {
        Ok(r) => r,
        Err(_) => Err(rusty_core::Error::storage("the certificate service panicked")),
    };
    stop.cancel();
    let _ = signal_task.await;
    let _ = store.close().await;
    match ended {
        Ok(()) => 0,
        Err(e) => {
            tracing::error!(error = %e, "the certificate service stopped with an error");
            1
        }
    }
}
