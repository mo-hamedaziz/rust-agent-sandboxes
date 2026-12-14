//! Durable sessions (ADR-0027): every session, its events and its model transcript in SQLite, on the
//! agent loop's own volume. Writes go to one writer thread in order, so the async side never blocks
//! on disk; on startup everything is read back and the sessions come back closed (no sandbox), to be
//! continued on a new one.

use std::path::Path;
use std::sync::mpsc;

use agent_protocol::Event;
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde_json::Value;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    workspace TEXT,
    model TEXT NOT NULL,
    created_unix INTEGER NOT NULL,
    egress TEXT NOT NULL DEFAULT 'none'
);
CREATE TABLE IF NOT EXISTS events (
    session TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (session, seq)
);
CREATE TABLE IF NOT EXISTS transcript (
    session TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (session, idx)
);
";

/// A session as read back at startup.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSession {
    pub id: String,
    pub owner: String,
    pub workspace: Option<String>,
    /// Egress profile (ADR-0035); `none` for sessions stored before it existed.
    pub egress: String,
    pub model: String,
    pub created_unix: u64,
    pub events: Vec<Event>,
    pub transcript: Vec<Value>,
}

enum Op {
    Session {
        id: String,
        owner: String,
        workspace: Option<String>,
        egress: String,
        model: String,
        created_unix: u64,
    },
    Event {
        session: String,
        seq: u64,
        body: String,
    },
    Transcript {
        session: String,
        idx: usize,
        body: String,
    },
    Delete(String),
    /// Tests: reply once every earlier write is done.
    Flush(mpsc::Sender<()>),
}

/// Handle to the writer thread. Cheap to clone.
#[derive(Clone)]
pub struct Store {
    tx: mpsc::Sender<Op>,
}

impl Store {
    /// Open (or create) the database, read every session back, and start the writer.
    pub fn open(path: &Path) -> Result<(Self, Vec<StoredSession>)> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::start(conn)
    }

    /// A store that lives in memory only (tests, or no volume).
    pub fn in_memory() -> Result<Self> {
        Ok(Self::start(Connection::open_in_memory()?)?.0)
    }

    fn start(conn: Connection) -> Result<(Self, Vec<StoredSession>)> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.execute_batch(SCHEMA).context("create schema")?;
        migrate(&conn).context("migrate schema")?;
        let loaded = load(&conn)?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("session-store".into())
            .spawn(move || writer(conn, rx))
            .context("start the store writer")?;
        Ok((Self { tx }, loaded))
    }

    pub fn session(
        &self,
        id: &str,
        owner: &str,
        workspace: Option<&str>,
        egress: &str,
        model: &str,
        created_unix: u64,
    ) {
        self.send(Op::Session {
            id: id.into(),
            owner: owner.into(),
            workspace: workspace.map(Into::into),
            egress: egress.into(),
            model: model.into(),
            created_unix,
        });
    }

    pub fn event(&self, session: &str, event: &Event) {
        self.send(Op::Event {
            session: session.into(),
            seq: event.seq,
            body: serde_json::to_string(event).unwrap_or_default(),
        });
    }

    pub fn transcript(&self, session: &str, idx: usize, entry: &Value) {
        self.send(Op::Transcript {
            session: session.into(),
            idx,
            body: entry.to_string(),
        });
    }

    pub fn delete(&self, session: &str) {
        self.send(Op::Delete(session.into()));
    }

    /// Wait until every write sent so far is on disk (tests).
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Op::Flush(tx));
        let _ = rx.recv();
    }

    fn send(&self, op: Op) {
        if self.tx.send(op).is_err() {
            tracing::error!("session store writer is gone; the write is lost");
        }
    }
}

fn writer(conn: Connection, rx: mpsc::Receiver<Op>) {
    for op in rx {
        let result = match op {
            Op::Session { id, owner, workspace, egress, model, created_unix } => conn.execute(
                "INSERT OR IGNORE INTO sessions (id, owner, workspace, egress, model, created_unix) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, owner, workspace, egress, model, created_unix as i64],
            ),
            Op::Event { session, seq, body } => conn.execute(
                "INSERT OR REPLACE INTO events (session, seq, body) VALUES (?1, ?2, ?3)",
                params![session, seq as i64, body],
            ),
            Op::Transcript { session, idx, body } => conn.execute(
                "INSERT OR REPLACE INTO transcript (session, idx, body) VALUES (?1, ?2, ?3)",
                params![session, idx as i64, body],
            ),
            Op::Delete(id) => conn.execute("DELETE FROM sessions WHERE id = ?1", params![id]),
            Op::Flush(done) => {
                let _ = done.send(());
                Ok(0)
            }
        };
        if let Err(e) = result {
            tracing::error!("session store write failed: {e}");
        }
    }
}

/// Columns added after a database was created (step 12: `egress`).
fn migrate(conn: &Connection) -> Result<()> {
    let has_egress = conn
        .prepare("SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'egress'")?
        .exists([])?;
    if !has_egress {
        conn.execute_batch("ALTER TABLE sessions ADD COLUMN egress TEXT NOT NULL DEFAULT 'none'")?;
        tracing::info!("session store: added column egress (existing sessions: none)");
    }
    Ok(())
}

fn load(conn: &Connection) -> Result<Vec<StoredSession>> {
    let mut sessions: Vec<StoredSession> = conn
        .prepare(
            "SELECT id, owner, workspace, egress, model, created_unix FROM sessions ORDER BY created_unix",
        )?
        .query_map([], |r| {
            Ok(StoredSession {
                id: r.get(0)?,
                owner: r.get(1)?,
                workspace: r.get(2)?,
                egress: r.get(3)?,
                model: r.get(4)?,
                created_unix: r.get::<_, i64>(5)? as u64,
                events: Vec::new(),
                transcript: Vec::new(),
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut events = conn.prepare("SELECT body FROM events WHERE session = ?1 ORDER BY seq")?;
    let mut transcript =
        conn.prepare("SELECT body FROM transcript WHERE session = ?1 ORDER BY idx")?;
    for s in &mut sessions {
        for body in events.query_map(params![s.id], |r| r.get::<_, String>(0))? {
            match serde_json::from_str(&body?) {
                Ok(e) => s.events.push(e),
                Err(e) => tracing::warn!(session = s.id, "skipping an unreadable event: {e}"),
            }
        }
        for body in transcript.query_map(params![s.id], |r| r.get::<_, String>(0))? {
            s.transcript.push(serde_json::from_str(&body?)?);
        }
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use agent_protocol::EventKind;
    use serde_json::json;

    use super::*;

    #[test]
    fn sessions_come_back_after_a_restart_and_deletes_cascade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db/sessions.db");
        {
            let (store, loaded) = Store::open(&path).unwrap();
            assert!(loaded.is_empty());
            store.session("s1", "ada", Some("notes"), "git", "m", 10);
            store.session("s2", "bob", None, "none", "m", 20);
            for (seq, text) in [(1, "hello"), (2, "again")] {
                let e = Event {
                    seq,
                    at_ms: 0,
                    kind: EventKind::User { text: text.into() },
                };
                store.event("s1", &e);
            }
            store.transcript("s1", 0, &json!({"role": "system", "content": "x"}));
            store.transcript("s1", 1, &json!({"role": "user", "content": "hello"}));
            store.event(
                "s2",
                &Event {
                    seq: 1,
                    at_ms: 0,
                    kind: EventKind::User { text: "b".into() },
                },
            );
            store.delete("s2");
            store.flush();
        }
        let (_store, loaded) = Store::open(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        let s = &loaded[0];
        assert_eq!(
            (s.id.as_str(), s.owner.as_str(), s.workspace.as_deref()),
            ("s1", "ada", Some("notes"))
        );
        assert_eq!(s.egress, "git");
        assert_eq!(s.events.len(), 2);
        assert_eq!(s.events[1].seq, 2);
        assert_eq!(s.transcript[1]["content"], "hello");
    }

    #[test]
    fn a_store_from_before_egress_profiles_is_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, owner TEXT NOT NULL, workspace TEXT,
                 model TEXT NOT NULL, created_unix INTEGER NOT NULL);
                 INSERT INTO sessions VALUES ('old', 'ada', NULL, 'm', 5);",
            )
            .unwrap();
        }
        let (store, loaded) = Store::open(&path).unwrap();
        assert_eq!(loaded[0].egress, "none");
        store.session("new", "ada", None, "packages", "m", 6);
        store.flush();
        drop(store);
        let (_store, loaded) = Store::open(&path).unwrap();
        let egress: Vec<_> = loaded
            .iter()
            .map(|s| (s.id.as_str(), s.egress.as_str()))
            .collect();
        assert_eq!(egress, [("old", "none"), ("new", "packages")]);
    }
}
