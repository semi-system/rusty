//! The configuration of a role from environment variables (docs/design-single-service.md): the variables are turned into the table a TOML file would give, and the role reads that.
//!
//! Shared by every role: `RUSTY__<SECTION>__<KEY>` (and `RUSTY__<KEY>` for a top-level key). One role: `RUSTY_<ROLE>__<SECTION>__<KEY>`, with `<ROLE>` the service name in upper case and `_` for `-`
//! (`SMTP_IN`, `IMAP`). The role's variable wins over the shared one. Segments are lower-cased into the keys. A value is read as TOML (`true`, `25`, `["a","b"]`, `"x"`); text that is not valid TOML
//! is a string (quote it to keep a string that looks like a number). `{}` makes a section that has only its defaults (`RUSTY_DAV__DAV={}`). Passwords and keys are not here: the variables hold the paths of secret files.
//!
//! No error names a value: a value may be a secret that was put in the wrong place.

use toml::{Table, Value};

use crate::config::StartupConfig;
use crate::config_role::Role;
use crate::{Error, Result};

const SHARED: &str = "RUSTY__";

fn role_prefix(role: Role) -> String {
    format!("RUSTY_{}__", role.name().to_ascii_uppercase().replace('-', "_"))
}

/// The value of a variable: TOML when it parses as exactly one value, else the text itself.
fn value_of(raw: &str) -> Value {
    match format!("v = {raw}").parse::<Table>() {
        Ok(mut t) if t.len() == 1 => t.remove("v").unwrap_or_else(|| Value::String(raw.to_owned())),
        _ => Value::String(raw.to_owned()),
    }
}

fn insert(table: &mut Table, path: &[String], value: Value) -> Result<()> {
    let clash = || Error::Invalid("two environment variables of the configuration name the same key at different depths".into());
    match path {
        [] => Err(clash()),
        [last] => {
            // A table value (`{}` for a section that has only its defaults) joins a table that is there; it never replaces one.
            match (table.get_mut(last), value) {
                (Some(Value::Table(have)), Value::Table(more)) => have.extend(more),
                (_, value) => {
                    table.insert(last.clone(), value);
                }
            }
            Ok(())
        }
        [first, rest @ ..] => {
            let slot = table.entry(first.clone()).or_insert_with(|| Value::Table(Table::new()));
            match slot {
                Value::Table(inner) => insert(inner, rest, value),
                _ => Err(clash()),
            }
        }
    }
}

/// The path of a variable under `prefix`, or `None` when it is not under it; an empty segment is refused.
fn path_under(name: &str, prefix: &str) -> Result<Option<Vec<String>>> {
    let Some(rest) = name.strip_prefix(prefix) else { return Ok(None) };
    let path: Vec<String> = rest.split("__").map(str::to_ascii_lowercase).collect();
    if path.iter().any(String::is_empty) {
        return Err(Error::Invalid("an environment variable of the configuration has an empty part in its name".into()));
    }
    Ok(Some(path))
}

/// The table of `role` from `vars` (name, value): the shared variables first, then the role's own over them. Variables of other roles and variables outside the scheme are ignored.
pub(crate) fn env_table_for(role: Role, vars: &[(String, String)]) -> Result<Table> {
    let own = role_prefix(role);
    let mut table = Table::new();
    for prefix in [SHARED, own.as_str()] {
        for (name, raw) in vars {
            if let Some(path) = path_under(name, prefix)? {
                // A shared variable is for the roles that use that key: the others pass it by (the file of a role has only its own keys). A role's own variable is never passed by: it is refused.
                if prefix == SHARED && path.first().is_some_and(|k| !role.allows(k)) {
                    continue;
                }
                insert(&mut table, &path, value_of(raw))?;
            }
        }
    }
    Ok(table)
}

impl StartupConfig {
    /// The configuration of `role` from environment variables (`vars` is `std::env::vars()` in the service): the sections the role does not use are refused, then the usual schema and bounds apply.
    pub fn from_env_for(role: Role, vars: &[(String, String)]) -> Result<StartupConfig> {
        Self::from_table_for(role, env_table_for(role, vars)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    #[test]
    fn a_shared_and_a_role_variable_make_the_table() {
        let t = env_table_for(
            Role::Imap,
            &v(&[("RUSTY__HOSTNAME", "mail.one.test"), ("RUSTY_IMAP__IMAP__LISTEN_143", "0.0.0.0:1143"), ("RUSTY_IMAP__STORE__USER", "rusty_imap"), ("RUSTY_SMTP_IN__SMTP__LISTEN_25", "0.0.0.0:25")]),
        )
        .unwrap();
        assert_eq!(t["hostname"].as_str(), Some("mail.one.test"));
        assert_eq!(t["imap"]["listen_143"].as_str(), Some("0.0.0.0:1143"));
        assert_eq!(t["store"]["user"].as_str(), Some("rusty_imap"));
        assert!(!t.contains_key("smtp"), "a variable of another role is not read");
    }

    #[test]
    fn a_shared_variable_a_role_does_not_use_is_passed_by_and_its_own_is_refused() {
        let shared = env_table_for(Role::Dav, &v(&[("RUSTY__BLOB_DIR", "/b"), ("RUSTY__HOSTNAME", "m.test")])).unwrap();
        assert!(!shared.contains_key("blob_dir") && shared.contains_key("hostname"));
        let own = StartupConfig::from_env_for(Role::Dav, &v(&[("RUSTY_DAV__BLOB_DIR", "/b")])).unwrap_err().to_string();
        assert!(own.contains("[blob_dir] is not accepted"), "{own}");
    }

    #[test]
    fn a_role_with_a_dash_in_its_name_uses_an_underscore() {
        let t = env_table_for(Role::SmtpIn, &v(&[("RUSTY_SMTP_IN__SMTP__LISTEN_25", "0.0.0.0:25")])).unwrap();
        assert_eq!(t["smtp"]["listen_25"].as_str(), Some("0.0.0.0:25"));
    }

    #[test]
    fn the_role_value_wins_over_the_shared_one() {
        let t = env_table_for(Role::Gc, &v(&[("RUSTY_GC__LOG_LEVEL", "debug"), ("RUSTY__LOG_LEVEL", "warn")])).unwrap();
        assert_eq!(t["log_level"].as_str(), Some("debug"));
    }

    #[test]
    fn values_are_toml_and_plain_text_is_a_string() {
        let t = env_table_for(
            Role::Gc,
            &v(&[("RUSTY_GC__A__B", "true"), ("RUSTY_GC__A__C", "25"), ("RUSTY_GC__A__D", "[\"x\",\"y\"]"), ("RUSTY_GC__A__E", "mail.one.test"), ("RUSTY_GC__A__F", "\"123\""), ("RUSTY_GC__A__G", "1\nh = 2")]),
        )
        .unwrap();
        let a = &t["a"];
        assert_eq!(a["b"].as_bool(), Some(true));
        assert_eq!(a["c"].as_integer(), Some(25));
        assert_eq!(a["d"].as_array().map(Vec::len), Some(2));
        assert_eq!(a["e"].as_str(), Some("mail.one.test"));
        assert_eq!(a["f"].as_str(), Some("123"));
        assert_eq!(a["g"].as_str(), Some("1\nh = 2"), "a value cannot add a key of its own");
    }

    #[test]
    fn an_empty_table_makes_a_section_and_never_wipes_the_keys_of_one() {
        for order in [[("RUSTY__DAV", "{}"), ("RUSTY__DAV__LISTEN", "127.0.0.1:8091")], [("RUSTY__DAV__LISTEN", "127.0.0.1:8091"), ("RUSTY__DAV", "{}")]] {
            let t = env_table_for(Role::Dav, &v(&order)).unwrap();
            assert_eq!(t["dav"]["listen"].as_str(), Some("127.0.0.1:8091"), "{order:?}");
        }
        assert!(env_table_for(Role::Dav, &v(&[("RUSTY__DAV", "{}")])).unwrap()["dav"].as_table().unwrap().is_empty());
    }

    #[test]
    fn an_empty_part_or_a_clash_of_depths_is_refused_without_the_value() {
        for bad in [v(&[("RUSTY_GC__A____B", "secret-value-1")]), v(&[("RUSTY_GC__A", "secret-value-2"), ("RUSTY_GC__A__B", "secret-value-3")])] {
            let e = env_table_for(Role::Gc, &bad).unwrap_err().to_string();
            assert!(!e.contains("secret-value"), "{e}");
        }
    }

    #[test]
    fn a_section_the_role_does_not_accept_is_refused_by_name_and_without_the_value() {
        let e = StartupConfig::from_env_for(Role::Imap, &v(&[("RUSTY_IMAP__DNS__LISTEN", "secret-value-4")])).unwrap_err().to_string();
        assert!(e.contains("[dns] is not accepted in the configuration of the imap service"), "{e}");
        assert!(!e.contains("secret-value"), "{e}");
    }
}
