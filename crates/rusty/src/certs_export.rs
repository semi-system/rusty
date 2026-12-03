//! `rustyctl certs export DIR`: the certificates of the host names (uploaded or ordered, `rusty_s3::DbCertSource`) as one PEM file each, chain then key, which is what the edge loads from a directory.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use rusty_core::{Error, Result};
use rusty_svc::HostCert;

/// Make DIR hold exactly the files of `certs`: each written aside and renamed over the old one (the edge never reads half a file), and the `.pem` of a host that has none any more removed.
/// Returns how many are there.
pub(crate) fn write_dir(dir: &Path, certs: &[HostCert]) -> Result<usize> {
    let io = |e: std::io::Error| Error::storage_with("the certificate directory cannot be written", e);
    std::fs::create_dir_all(dir).map_err(io)?;
    let mut names = std::collections::HashSet::new();
    for c in certs {
        // The name becomes a file name: nothing that is not a plain host name does.
        if !rusty_svc::clean_host(&c.host).is_ok_and(|h| h == c.host) {
            return Err(Error::Invalid("a stored certificate names something that is not a host".into()));
        }
        let name = format!("{}.pem", c.host);
        // A name that starts with a dot is not loaded by the edge, should it be left behind.
        let aside = dir.join(format!(".{name}.new"));
        let _ = std::fs::remove_file(&aside);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&aside).map_err(io)?;
        f.write_all(&c.cert_pem).and_then(|()| if c.cert_pem.ends_with(b"\n") { Ok(()) } else { f.write_all(b"\n") }).and_then(|()| f.write_all(&c.key_pem)).and_then(|()| f.sync_all()).map_err(io)?;
        std::fs::rename(&aside, dir.join(&name)).map_err(io)?;
        names.insert(name);
    }
    for entry in std::fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".pem") && !names.contains(&name) {
            std::fs::remove_file(entry.path()).map_err(io)?;
        }
    }
    Ok(names.len())
}

/// Write DIR/NAME with one host name a line, aside and renamed over the old one.
pub(crate) fn write_list(dir: &Path, name: &str, hosts: &[String]) -> Result<()> {
    let io = |e: std::io::Error| Error::storage_with("the host list cannot be written", e);
    std::fs::create_dir_all(dir).map_err(io)?;
    let mut text = String::new();
    for h in hosts {
        if !rusty_svc::clean_host(h).is_ok_and(|c| c == *h) {
            return Err(Error::Invalid("a stored host name is not a host".into()));
        }
        text.push_str(h);
        text.push('\n');
    }
    let aside = dir.join(format!(".{name}.new"));
    std::fs::write(&aside, text).and_then(|()| std::fs::rename(&aside, dir.join(name))).map_err(io)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn cert(host: &str) -> HostCert {
        HostCert { host: host.to_owned(), cert_pem: b"CHAIN".to_vec(), key_pem: b"KEY\n".to_vec() }
    }

    #[test]
    fn the_directory_holds_exactly_the_certificates_given_each_private() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("hosts");
        assert_eq!(write_dir(&dir, &[cert("mail.a.test"), cert("mail.b.test")]).unwrap(), 2);
        std::fs::write(dir.join("notes.txt"), "mine").unwrap();
        assert_eq!(write_dir(&dir, &[cert("mail.b.test")]).unwrap(), 1);
        assert!(!dir.join("mail.a.test.pem").exists(), "a host with no certificate any more loses its file");
        assert!(dir.join("notes.txt").exists(), "only certificate files are removed");
        let file = dir.join("mail.b.test.pem");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "CHAIN\nKEY\n");
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(write_dir(&dir, &[cert("../x")]).is_err());
        let lists = tmp.path().join("lists");
        write_list(&lists, "mail-hosts.lst", &["mail.a.test".to_owned()]).unwrap();
        assert_eq!(std::fs::read_to_string(lists.join("mail-hosts.lst")).unwrap(), "mail.a.test\n");
        assert!(write_list(&lists, "mail-hosts.lst", &["a b".to_owned()]).is_err());
    }
}
