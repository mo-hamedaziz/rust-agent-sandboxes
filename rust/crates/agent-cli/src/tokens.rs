//! The caller's token for the agent loop, for the long-running commands (`ui`, `mcp`): read from a
//! projected token file each time, or fetched with `kubectl create token` and renewed before the
//! hour it lasts is up.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;

pub enum TokenSource {
    File(std::path::PathBuf),
    /// `kubectl create token` for this person, renewed every 50 minutes (it lasts an hour).
    Kubectl(String),
}

const RENEW_AFTER: Duration = Duration::from_secs(50 * 60);

pub struct Tokens {
    source: TokenSource,
    cached: Mutex<Option<(String, Instant)>>,
}

impl Tokens {
    pub fn new(source: TokenSource) -> Self {
        Self {
            source,
            cached: Mutex::new(None),
        }
    }

    pub fn get(&self) -> Result<String> {
        match &self.source {
            TokenSource::File(p) => Ok(std::fs::read_to_string(p)?.trim().to_string()),
            TokenSource::Kubectl(user) => {
                let mut cached = self.cached.lock().unwrap();
                if let Some((t, at)) = cached.as_ref()
                    && at.elapsed() < RENEW_AFTER
                {
                    return Ok(t.clone());
                }
                let t = crate::kubectl_token(user)?;
                *cached = Some((t.clone(), Instant::now()));
                Ok(t)
            }
        }
    }
}
