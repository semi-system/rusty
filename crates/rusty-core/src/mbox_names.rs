//! The file names of a domain backup (docs/design-domain-backup.md): shared by the backup and the restore.

/// A local part or the name of a collection as a file name: nothing that makes a path, and two names never give one file (every other byte is written `~` and its hex).
pub fn backup_file_name(name: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(name.len());
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "~{b:02x}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::backup_file_name as n;

    #[test]
    fn names_that_differ_give_files_that_differ_and_none_is_a_path() {
        assert_eq!(n("alice.b+c"), "alice.b+c");
        assert_ne!(n("hà"), n("hồ"));
        assert_ne!(n("a=b"), n("a_b"));
        assert!(!n("a/b\\c").contains(['/', '\\']));
    }
}
