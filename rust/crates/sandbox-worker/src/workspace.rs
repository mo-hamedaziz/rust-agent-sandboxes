//! Path confinement for the file tools.
//!
//! This is not the security boundary: `bash` can already touch anything the executor container
//! can. The boundary is gVisor, the container's user and read-only root filesystem, and the
//! network policy. Confinement keeps the file tools predictable: they only ever act inside the
//! workspace, also through `..` and symlinks.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::limits::ProcessLimits;

#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
    limits: ProcessLimits,
    /// HTTP proxy for commands, e.g. `http://127.0.0.1:3128` (the relay's egress forwarder).
    proxy: Option<String>,
}

impl Workspace {
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        Ok(Self {
            root: root.as_ref().canonicalize()?,
            limits: ProcessLimits::default(),
            proxy: None,
        })
    }

    /// Process limits for the commands run in this workspace (see [`crate::limits`]).
    pub fn with_process_limits(mut self, limits: ProcessLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn process_limits(&self) -> ProcessLimits {
        self.limits
    }

    /// Commands get this proxy in `HTTP(S)_PROXY` (ADR-0034): the sandbox's only way out.
    pub fn with_proxy(mut self, proxy: Option<String>) -> Self {
        self.proxy = proxy;
        self
    }

    pub fn proxy(&self) -> Option<&str> {
        self.proxy.as_deref()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolve a path given by the model to a path inside the workspace.
    ///
    /// Relative paths are taken from the workspace root. `..` is resolved lexically and may not
    /// climb above the root. The longest existing prefix is then canonicalized, so a symlink that
    /// points outside the workspace is rejected too.
    pub fn resolve(&self, input: &str) -> Result<PathBuf, String> {
        if input.is_empty() {
            return Err("path is empty".into());
        }
        let given = Path::new(input);
        let joined = if given.is_absolute() {
            given.to_path_buf()
        } else {
            self.root.join(given)
        };

        // Lexical normalization.
        let mut normal = PathBuf::new();
        for component in joined.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => normal.push(component),
                Component::CurDir => {}
                Component::ParentDir => {
                    if !normal.pop() {
                        return Err(format!("{input}: path climbs above /"));
                    }
                }
                Component::Normal(part) => normal.push(part),
            }
        }
        // An absolute path given as /workspace/... is accepted even when the root's canonical form
        // differs (it does not in the container, but does in tests on macOS: /var -> /private/var).
        let normal = self.rebase_alias(&normal);
        if !normal.starts_with(&self.root) {
            return Err(format!(
                "{input}: outside the workspace ({})",
                self.display_root()
            ));
        }

        // Canonicalize the longest existing prefix to follow symlinks.
        let mut existing = normal.clone();
        let mut rest = Vec::new();
        loop {
            match existing.canonicalize() {
                Ok(canonical) => {
                    if !canonical.starts_with(&self.root) {
                        return Err(format!(
                            "{input}: resolves outside the workspace through a symlink"
                        ));
                    }
                    let mut resolved = canonical;
                    for part in rest.iter().rev() {
                        resolved.push(part);
                    }
                    return Ok(resolved);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
                        return Err(format!("{input}: cannot resolve"));
                    };
                    rest.push(name);
                    existing.pop();
                }
                Err(e) => return Err(format!("{input}: {e}")),
            }
        }
    }

    /// Show a resolved path relative to the workspace root, as the model sees it.
    pub fn display(&self, path: &Path) -> String {
        match path.strip_prefix(&self.root) {
            Ok(rel) if rel.as_os_str().is_empty() => self.display_root(),
            Ok(rel) => rel.display().to_string(),
            Err(_) => path.display().to_string(),
        }
    }

    fn display_root(&self) -> String {
        "/workspace".to_string()
    }

    fn rebase_alias(&self, path: &Path) -> PathBuf {
        match path.strip_prefix("/workspace") {
            Ok(rest) if !self.root.starts_with("/workspace") => self.root.join(rest),
            _ => path.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path()).unwrap();
        (dir, ws)
    }

    #[test]
    fn relative_and_absolute_paths_inside() {
        let (_d, ws) = ws();
        assert_eq!(ws.resolve("a/b.txt").unwrap(), ws.root().join("a/b.txt"));
        assert_eq!(
            ws.resolve("/workspace/a/./b.txt").unwrap(),
            ws.root().join("a/b.txt")
        );
        assert_eq!(ws.resolve(".").unwrap(), ws.root());
        assert_eq!(ws.resolve("a/../b").unwrap(), ws.root().join("b"));
    }

    #[test]
    fn escapes_are_rejected() {
        let (_d, ws) = ws();
        assert!(ws.resolve("../etc/passwd").is_err());
        assert!(ws.resolve("/etc/passwd").is_err());
        assert!(ws.resolve("a/../../x").is_err());
        assert!(ws.resolve("").is_err());
    }

    #[test]
    fn symlinks_out_are_rejected() {
        let (_d, ws) = ws();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), ws.root().join("link")).unwrap();
        assert!(ws.resolve("link/secret").is_err());
        assert!(ws.resolve("link").is_err());
        // A symlink that stays inside is fine.
        std::fs::create_dir(ws.root().join("real")).unwrap();
        std::os::unix::fs::symlink(ws.root().join("real"), ws.root().join("inner")).unwrap();
        assert_eq!(ws.resolve("inner/x").unwrap(), ws.root().join("real/x"));
    }
}
