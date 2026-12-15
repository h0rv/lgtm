use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::domain::{ChangeRequest, Login};
use crate::forge::RateBudget;

// Footgun: bump on any stored shape change; a mismatch drops the cached tables.
const SCHEMA_VERSION: i64 = 3;

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cache database: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("cache directory: {0}")]
    Io(#[from] std::io::Error),
    #[error("cache encode: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub viewer: Login,
    pub crs: Vec<ChangeRequest>,
    pub synced_at: jiff::Timestamp,
    pub budget: Option<RateBudget>,
}

#[derive(Debug)]
pub struct Cache {
    db: Connection,
}

impl Cache {
    pub fn open(path: &Path) -> Result<Self, CacheError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self, CacheError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> Result<Self, CacheError> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            db.execute_batch(
                "DROP TABLE IF EXISTS meta;
                 DROP TABLE IF EXISTS change_requests;
                 DROP TABLE IF EXISTS kv;",
            )?;
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS change_requests (
                 forge      TEXT NOT NULL,
                 repo       TEXT NOT NULL,
                 number     INTEGER NOT NULL,
                 head_sha   TEXT NOT NULL,
                 updated_at TEXT NOT NULL,
                 json       TEXT NOT NULL,
                 PRIMARY KEY (forge, repo, number)
             );
             CREATE TABLE IF NOT EXISTS kv (
                 key      TEXT PRIMARY KEY,
                 value    TEXT NOT NULL,
                 saved_at INTEGER NOT NULL
             );",
        )?;
        db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        // File contents are immutable per commit but add up; two weeks covers open PRs.
        db.execute(
            "DELETE FROM kv WHERE key LIKE 'file:%' AND saved_at < unixepoch() - 1209600",
            [],
        )?;
        Ok(Self { db })
    }

    pub fn load(&self) -> Result<Option<Snapshot>, CacheError> {
        let Some(meta) = self.meta("snapshot")? else {
            return Ok(None);
        };
        let Ok(meta) = serde_json::from_str::<Meta>(&meta) else {
            return Ok(None);
        };
        let mut stmt = self.db.prepare("SELECT json FROM change_requests")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut crs = Vec::new();
        for json in rows {
            // Rows that no longer decode are dropped; the next sync replaces them.
            if let Ok(cr) = serde_json::from_str(&json?) {
                crs.push(cr);
            }
        }
        Ok(Some(Snapshot {
            viewer: meta.viewer,
            crs,
            synced_at: meta.synced_at,
            budget: meta.budget,
        }))
    }

    pub fn save(&mut self, snap: &Snapshot) -> Result<(), CacheError> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM change_requests", [])?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO change_requests (forge, repo, number, head_sha, updated_at, json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for cr in &snap.crs {
                insert.execute(params![
                    serde_json::to_string(&cr.key.forge)?,
                    cr.key.repo.to_string(),
                    i64::try_from(cr.key.number.get()).unwrap_or(i64::MAX),
                    cr.head_sha.as_str(),
                    cr.updated_at.to_string(),
                    serde_json::to_string(cr)?,
                ])?;
            }
        }
        let meta = Meta {
            viewer: snap.viewer.clone(),
            synced_at: snap.synced_at,
            budget: snap.budget,
        };
        tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES ('snapshot', ?1)",
            [serde_json::to_string(&meta)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remember(&self, key: &str, value: &str) -> Result<(), CacheError> {
        self.db.execute(
            "INSERT OR REPLACE INTO kv (key, value, saved_at) VALUES (?1, ?2, unixepoch())",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn forget(&self, key: &str) -> Result<(), CacheError> {
        self.db.execute("DELETE FROM kv WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn recall_prefix(&self, prefix: &str) -> Result<Vec<String>, CacheError> {
        let mut stmt = self
            .db
            .prepare("SELECT value FROM kv WHERE substr(key, 1, length(?1)) = ?1")?;
        let rows = stmt.query_map([prefix], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn recall(&self, key: &str) -> Result<Option<String>, CacheError> {
        Ok(self
            .db
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    fn meta(&self, key: &str) -> Result<Option<String>, CacheError> {
        Ok(self
            .db
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct Meta {
    viewer: Login,
    synced_at: jiff::Timestamp,
    budget: Option<RateBudget>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::tests::{cr, login};

    #[test]
    fn remember_should_replace_and_recall() {
        let cache = Cache::in_memory().unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(cache.recall("k").ok().flatten(), None);
        assert!(cache.remember("k", "one").is_ok());
        assert!(cache.remember("k", "two").is_ok());
        assert_eq!(cache.recall("k").ok().flatten().as_deref(), Some("two"));
        assert!(cache.remember("kz", "three").is_ok());
        assert!(cache.remember("x", "four").is_ok());
        assert_eq!(
            cache.recall_prefix("k").ok(),
            Some(vec!["two".to_owned(), "three".to_owned()])
        );
        assert!(cache.forget("k").is_ok());
        assert_eq!(cache.recall("k").ok().flatten(), None);
    }

    #[test]
    fn save_then_load_should_round_trip() {
        let mut cache = Cache::in_memory().unwrap_or_else(|e| unreachable!("{e}"));
        assert!(cache.load().ok().flatten().is_none());
        let snap = Snapshot {
            viewer: login("me"),
            crs: vec![cr("o/r", 1, "main", "a"), cr("o/r", 2, "a", "b")],
            synced_at: jiff::Timestamp::UNIX_EPOCH,
            budget: None,
        };
        cache.save(&snap).unwrap_or_else(|e| unreachable!("{e}"));
        let back = cache
            .load()
            .ok()
            .flatten()
            .unwrap_or_else(|| unreachable!("saved"));
        let mut got = back.crs;
        got.sort_by(|a, b| a.key.cmp(&b.key));
        assert_eq!(got, snap.crs);

        let fewer = Snapshot {
            crs: vec![cr("o/r", 2, "a", "b")],
            ..snap
        };
        cache.save(&fewer).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(cache.load().ok().flatten().map(|s| s.crs.len()), Some(1));
    }
}
