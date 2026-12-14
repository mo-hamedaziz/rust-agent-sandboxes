//! Egress profiles (ADR-0035): named sets of hosts that a session may reach through the egress
//! proxy, chosen when the session is created.
//!
//! The profiles are a JSON object in a file (ConfigMap `egress-profiles`), re-read on every use,
//! so a change to the ConfigMap applies without a restart once the kubelet has updated the file:
//!
//! ```json
//! { "packages": { "description": "…", "hosts": ["pypi.org", "*.example.org"], "byte_cap": 1073741824 } }
//! ```
//!
//! `none` always exists and reaches nothing; it is the default. A session keeps its profile's
//! name; the hosts and the cap are looked up again for every connection.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The profile a session gets when it names none: no hosts.
pub const NONE: &str = "none";
/// Bytes a session may move through the egress proxy when its profile sets no cap.
pub const DEFAULT_BYTE_CAP: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub description: String,
    /// Host names (exact, or `*.domain` for its subdomains).
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Bytes both ways together, per session.
    #[serde(default = "default_cap")]
    pub byte_cap: u64,
}

fn default_cap() -> u64 {
    DEFAULT_BYTE_CAP
}

impl Profile {
    fn none() -> Self {
        Self {
            description: "No network".into(),
            hosts: Vec::new(),
            byte_cap: DEFAULT_BYTE_CAP,
        }
    }
}

/// A profile with its name, as listed to clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedProfile {
    pub name: String,
    #[serde(flatten)]
    pub profile: Profile,
}

/// Where the profiles are read from.
#[derive(Debug, Clone, Default)]
pub struct Profiles {
    path: Option<PathBuf>,
}

impl Profiles {
    /// Profiles from a JSON file. A missing file means `none` only.
    pub fn from_file(path: impl Into<PathBuf>) -> Self {
        Self {
            path: Some(path.into()),
        }
    }

    /// Only `none`.
    pub fn none_only() -> Self {
        Self::default()
    }

    /// Read the profiles now. `none` is always there, with no hosts.
    pub fn load(&self) -> Result<BTreeMap<String, Profile>> {
        let mut all = match &self.path {
            None => BTreeMap::new(),
            Some(path) => match std::fs::read(path) {
                Ok(bytes) => parse(&bytes).with_context(|| format!("{}", path.display()))?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
                Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
            },
        };
        all.entry(NONE.to_string()).or_insert_with(Profile::none);
        Ok(all)
    }

    /// The named profile, `None` if there is no such profile.
    pub fn get(&self, name: &str) -> Result<Option<Profile>> {
        if name == NONE {
            // Never depends on the file being readable.
            return Ok(Some(
                self.load()
                    .ok()
                    .and_then(|mut all| all.remove(NONE))
                    .unwrap_or_else(Profile::none),
            ));
        }
        Ok(self.load()?.remove(name))
    }

    pub fn list(&self) -> Result<Vec<NamedProfile>> {
        Ok(self
            .load()?
            .into_iter()
            .map(|(name, profile)| NamedProfile { name, profile })
            .collect())
    }
}

/// Parse and check a profiles file.
pub fn parse(bytes: &[u8]) -> Result<BTreeMap<String, Profile>> {
    let all: BTreeMap<String, Profile> = serde_json::from_slice(bytes).context("parse profiles")?;
    for (name, p) in &all {
        validate_name(name).map_err(anyhow::Error::msg)?;
        if name == NONE && !p.hosts.is_empty() {
            bail!("profile {NONE} must not list hosts");
        }
        for h in &p.hosts {
            validate_host(h).with_context(|| format!("profile {name}"))?;
        }
    }
    Ok(all)
}

/// Profile names: 1 to 32 of `a-z`, `0-9` and `-`.
pub fn validate_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 32
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid egress profile name {name:?}: use 1 to 32 of a-z, 0-9 and -"
        ))
    }
}

/// A host entry: a lowercase DNS name with at least one dot, optionally `*.` before it. The
/// egress proxy applies the same rules when it matches (no addresses, no ports).
fn validate_host(h: &str) -> Result<()> {
    let name = h.strip_prefix("*.").unwrap_or(h);
    let labels_ok = name.split('.').all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    if !labels_ok || !name.contains('.') || name.len() > 253 {
        bail!("invalid host {h:?}: a lowercase name like pypi.org or *.example.org");
    }
    if name.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        bail!("invalid host {h:?}: addresses are not allowed, only names");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_always_exists_and_reaches_nothing() {
        let all = Profiles::none_only().load().unwrap();
        assert_eq!(all.keys().collect::<Vec<_>>(), [NONE]);
        assert!(all[NONE].hosts.is_empty());
        let missing = Profiles::from_file("/nonexistent/profiles.json");
        assert_eq!(missing.get(NONE).unwrap().unwrap().hosts.len(), 0);
        assert_eq!(missing.get("packages").unwrap(), None);
    }

    #[test]
    fn a_profiles_file_is_read_on_every_use() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        let profiles = Profiles::from_file(&path);
        std::fs::write(&path, br#"{"git": {"hosts": ["github.com"]}}"#).unwrap();
        let git = profiles.get("git").unwrap().unwrap();
        assert_eq!(git.hosts, ["github.com"]);
        assert_eq!(git.byte_cap, DEFAULT_BYTE_CAP);
        std::fs::write(
            &path,
            br#"{"git": {"hosts": ["gitlab.com"], "byte_cap": 10}}"#,
        )
        .unwrap();
        let git = profiles.get("git").unwrap().unwrap();
        assert_eq!((git.hosts[0].as_str(), git.byte_cap), ("gitlab.com", 10));
        let names: Vec<_> = profiles
            .list()
            .unwrap()
            .into_iter()
            .map(|p| p.name)
            .collect();
        assert_eq!(names, ["git", "none"]);
    }

    #[test]
    fn bad_profiles_are_refused() {
        for bad in [
            &br#"{"none": {"hosts": ["pypi.org"]}}"#[..],
            br#"{"Git": {"hosts": []}}"#,
            br#"{"git": {"hosts": ["https://github.com"]}}"#,
            br#"{"git": {"hosts": ["github.com:443"]}}"#,
            br#"{"git": {"hosts": ["1.1.1.1"]}}"#,
            br#"{"git": {"hosts": ["localhost"]}}"#,
            br#"{"git": {"hosts": ["GitHub.com"]}}"#,
            br#"{"git": {"host": ["github.com"]}}"#,
            br#"["github.com"]"#,
        ] {
            assert!(parse(bad).is_err(), "{}", String::from_utf8_lossy(bad));
        }
        assert!(parse(br#"{"git": {"hosts": ["github.com", "*.githubusercontent.com"]}}"#).is_ok());
        assert!(validate_name("packages").is_ok());
        assert!(validate_name("../x").is_err());
    }

    #[test]
    fn an_unreadable_file_still_leaves_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.json");
        std::fs::write(&path, b"not json").unwrap();
        let profiles = Profiles::from_file(&path);
        assert!(profiles.get("git").is_err());
        assert!(profiles.get(NONE).unwrap().unwrap().hosts.is_empty());
    }
}
