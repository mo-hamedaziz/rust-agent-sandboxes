//! Host names: validation and the allow-list.
//!
//! Entries are exact names (`pypi.org`) or a wildcard for subdomains (`*.pythonhosted.org`, which
//! matches `files.pythonhosted.org` but not `pythonhosted.org` itself). Matching ignores case and
//! a trailing dot. An empty list allows nothing.

use std::collections::BTreeSet;
use std::fmt;

use anyhow::{Result, bail};

/// A host name as the proxy compares it: lowercase, no trailing dot, letters, digits, `-` and `.`
/// only, no empty label. IP addresses are not host names here: the allow-list is by name, and a
/// TLS server name cannot be an IP address.
pub fn normalize_host(host: &str) -> Option<String> {
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let valid = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        // All digits and dots: an IPv4 address, not a name.
        && !host.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    valid.then_some(host)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AllowList {
    exact: BTreeSet<String>,
    /// `.example.com` for an entry `*.example.com`.
    suffixes: BTreeSet<String>,
}

impl AllowList {
    /// Entries separated by commas or whitespace.
    pub fn parse(spec: &str) -> Result<Self> {
        let mut list = Self::default();
        for entry in spec.split(|c: char| c == ',' || c.is_whitespace()) {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let (wildcard, name) = match entry.strip_prefix("*.") {
                Some(rest) => (true, rest),
                None => (false, entry),
            };
            let Some(name) = normalize_host(name) else {
                bail!("allow-list entry {entry:?} is not a host name or *.domain");
            };
            if wildcard {
                list.suffixes.insert(format!(".{name}"));
            } else {
                list.exact.insert(name);
            }
        }
        Ok(list)
    }

    /// Whether `host` (already normalized) may be reached.
    pub fn allows(&self, host: &str) -> bool {
        self.exact.contains(host)
            || self
                .suffixes
                .iter()
                .any(|s| host.ends_with(s.as_str()) && host.len() > s.len())
    }

    pub fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.suffixes.is_empty()
    }
}

impl fmt::Display for AllowList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries: Vec<String> = self
            .exact
            .iter()
            .cloned()
            .chain(self.suffixes.iter().map(|s| format!("*{s}")))
            .collect();
        if entries.is_empty() {
            write!(f, "(empty: nothing allowed)")
        } else {
            write!(f, "{}", entries.join(","))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_are_normalized_and_addresses_refused() {
        assert_eq!(normalize_host("PyPI.org."), Some("pypi.org".into()));
        assert_eq!(
            normalize_host("a-b.example.com"),
            Some("a-b.example.com".into())
        );
        for bad in [
            "", ".", "a..b", "-a.com", "a-.com", "1.2.3.4", "a_b.com", "a b", "[::1]", "x:443",
        ] {
            assert_eq!(normalize_host(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn exact_entries_and_subdomain_wildcards() {
        let list = AllowList::parse("pypi.org, *.pythonhosted.org\nGitHub.com.").unwrap();
        assert!(list.allows("pypi.org"));
        assert!(list.allows("github.com"));
        assert!(list.allows("files.pythonhosted.org"));
        assert!(
            !list.allows("pythonhosted.org"),
            "a wildcard covers subdomains only"
        );
        assert!(!list.allows("evilpythonhosted.org"));
        assert!(!list.allows("pypi.org.evil.com"));
        assert!(
            !list.allows("sub.pypi.org"),
            "an exact entry covers no subdomain"
        );
        assert_eq!(list.to_string(), "github.com,pypi.org,*.pythonhosted.org");
    }

    #[test]
    fn the_empty_list_allows_nothing_and_bad_entries_are_refused() {
        let empty = AllowList::parse(" , ").unwrap();
        assert!(empty.is_empty());
        assert!(!empty.allows("example.com"));
        for bad in ["*", "*.", "a.*.com", "10.0.0.1", "http://x.com"] {
            assert!(AllowList::parse(bad).is_err(), "{bad:?}");
        }
    }
}
