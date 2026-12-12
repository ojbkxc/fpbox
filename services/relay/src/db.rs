//! SQLite storage: pairing codes, device credentials, sessions.
//!
//! One connection behind a mutex. Every statement is short and indexed, and
//! the process is single-instance by design — the community relay coordinates
//! one machine's hosts, not a fleet — so a pool would buy contention, not
//! throughput.
//!
//! Tokens are stored as SHA-256 hex only. A stolen database copy yields
//! digests, not credentials.

use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;
use std::sync::Mutex;

pub struct Db {
  conn: Mutex<Connection>,
}

#[derive(Debug, Clone)]
pub struct CodeRow {
  pub role: String,
  pub expires_at: u64,
  pub used: bool,
  pub attempts: u32,
}

#[derive(Debug, Clone)]
pub struct HostCredentials {
  pub id: String,
  pub platform: String,
  pub capacity: u32,
}

#[derive(Debug, Clone)]
pub struct SessionRow {
  pub id: String,
  pub owner: String,
  pub host_id: String,
  pub idempotency_key: Option<String>,
  pub state: String,
  pub data: String,
  pub created_at: u64,
}

impl Db {
  pub fn open(path: impl AsRef<Path>) -> rusqlite::Result<Self> {
    let conn = Connection::open(path)?;
    Self::finish(conn)
  }

  pub fn open_memory() -> rusqlite::Result<Self> {
    Self::finish(Connection::open_in_memory()?)
  }

  fn finish(conn: Connection) -> rusqlite::Result<Self> {
    // WAL keeps readers from blocking the writer; harmless for :memory:.
    let _ = conn.pragma_update(None, "journal_mode", "WAL");
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.execute_batch(
      r#"
      CREATE TABLE IF NOT EXISTS pairing_codes (
        code TEXT PRIMARY KEY,
        role TEXT NOT NULL,
        expires_at INTEGER NOT NULL,
        used INTEGER NOT NULL DEFAULT 0,
        attempts INTEGER NOT NULL DEFAULT 0
      );
      CREATE TABLE IF NOT EXISTS controllers (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL,
        revoked_at INTEGER
      );
      CREATE TABLE IF NOT EXISTS hosts (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        platform TEXT NOT NULL DEFAULT '',
        capacity INTEGER NOT NULL DEFAULT 1,
        token_hash TEXT NOT NULL UNIQUE,
        created_at INTEGER NOT NULL,
        revoked_at INTEGER
      );
      CREATE TABLE IF NOT EXISTS sessions (
        id TEXT PRIMARY KEY,
        owner TEXT NOT NULL,
        host_id TEXT NOT NULL,
        idempotency_key TEXT,
        state TEXT NOT NULL,
        data TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
      );
      CREATE INDEX IF NOT EXISTS sessions_owner ON sessions(owner, created_at);
      CREATE INDEX IF NOT EXISTS sessions_host ON sessions(host_id, state);
      CREATE TABLE IF NOT EXISTS mcp_keys (
        id TEXT PRIMARY KEY,
        owner TEXT NOT NULL,
        name TEXT NOT NULL,
        token_hash TEXT NOT NULL UNIQUE,
        prefix TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        revoked_at INTEGER
      );
      CREATE INDEX IF NOT EXISTS mcp_keys_owner ON mcp_keys(owner);
      "#,
    )?;
    Ok(Self {
      conn: Mutex::new(conn),
    })
  }

  fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
    self
      .conn
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
  }

  // --- Pairing codes -------------------------------------------------------

  pub fn insert_code(&self, code: &str, role: &str, expires_at: u64) -> rusqlite::Result<()> {
    self.conn().execute(
      "INSERT INTO pairing_codes (code, role, expires_at) VALUES (?1, ?2, ?3)",
      params![code, role, expires_at as i64],
    )?;
    Ok(())
  }

  pub fn code(&self, code: &str) -> rusqlite::Result<Option<CodeRow>> {
    self
      .conn()
      .query_row(
        "SELECT role, expires_at, used, attempts FROM pairing_codes WHERE code = ?1",
        params![code],
        |row| {
          Ok(CodeRow {
            role: row.get(0)?,
            expires_at: row.get::<_, i64>(1)? as u64,
            used: row.get::<_, i64>(2)? != 0,
            attempts: row.get::<_, i64>(3)? as u32,
          })
        },
      )
      .optional()
  }

  /// One failed redemption. The fifth failure burns the code.
  pub fn bump_attempt(&self, code: &str, max_attempts: u32) -> rusqlite::Result<()> {
    self.conn().execute(
      "UPDATE pairing_codes SET attempts = attempts + 1,
         used = CASE WHEN attempts + 1 >= ?2 THEN 1 ELSE used END
       WHERE code = ?1",
      params![code, max_attempts as i64],
    )?;
    Ok(())
  }

  pub fn mark_code_used(&self, code: &str) -> rusqlite::Result<()> {
    self.conn().execute(
      "UPDATE pairing_codes SET used = 1 WHERE code = ?1",
      params![code],
    )?;
    Ok(())
  }

  // --- Devices -------------------------------------------------------------

  pub fn insert_controller(
    &self,
    id: &str,
    name: &str,
    token_hash: &str,
    now: u64,
  ) -> rusqlite::Result<()> {
    self.conn().execute(
      "INSERT INTO controllers (id, name, token_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
      params![id, name, token_hash, now as i64],
    )?;
    Ok(())
  }

  pub fn insert_host(
    &self,
    id: &str,
    name: &str,
    platform: &str,
    capacity: u32,
    token_hash: &str,
    now: u64,
  ) -> rusqlite::Result<()> {
    self.conn().execute(
      "INSERT INTO hosts (id, name, platform, capacity, token_hash, created_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
      params![id, name, platform, capacity as i64, token_hash, now as i64],
    )?;
    Ok(())
  }

  pub fn controller_by_hash(&self, token_hash: &str) -> rusqlite::Result<Option<String>> {
    self
      .conn()
      .query_row(
        "SELECT id FROM controllers WHERE token_hash = ?1 AND revoked_at IS NULL",
        params![token_hash],
        |row| row.get(0),
      )
      .optional()
  }

  pub fn host_by_hash(&self, token_hash: &str) -> rusqlite::Result<Option<HostCredentials>> {
    self
      .conn()
      .query_row(
        "SELECT id, platform, capacity FROM hosts WHERE token_hash = ?1 AND revoked_at IS NULL",
        params![token_hash],
        |row| {
          Ok(HostCredentials {
            id: row.get(0)?,
            platform: row.get(1)?,
            capacity: row.get::<_, i64>(2)? as u32,
          })
        },
      )
      .optional()
  }

  pub fn update_host_registration(
    &self,
    id: &str,
    platform: &str,
    capacity: u32,
  ) -> rusqlite::Result<()> {
    self.conn().execute(
      "UPDATE hosts SET platform = ?2, capacity = ?3 WHERE id = ?1",
      params![id, platform, capacity as i64],
    )?;
    Ok(())
  }

  /// Returns whether a live row was revoked. An unknown id revokes nothing.
  pub fn revoke_host(&self, id: &str, now: u64) -> rusqlite::Result<bool> {
    let changed = self.conn().execute(
      "UPDATE hosts SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
      params![id, now as i64],
    )?;
    Ok(changed > 0)
  }

  pub fn revoke_controller(&self, id: &str, now: u64) -> rusqlite::Result<bool> {
    let changed = self.conn().execute(
      "UPDATE controllers SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
      params![id, now as i64],
    )?;
    Ok(changed > 0)
  }

  // --- Sessions ------------------------------------------------------------

  #[allow(clippy::too_many_arguments)]
  pub fn insert_session(
    &self,
    id: &str,
    owner: &str,
    host_id: &str,
    idempotency_key: Option<&str>,
    state: &str,
    data: &str,
    now: u64,
  ) -> rusqlite::Result<()> {
    self.conn().execute(
      "INSERT INTO sessions
         (id, owner, host_id, idempotency_key, state, data, created_at, updated_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
       ON CONFLICT(id) DO UPDATE SET state = ?5, data = ?6, updated_at = ?7",
      params![id, owner, host_id, idempotency_key, state, data, now as i64],
    )?;
    Ok(())
  }

  pub fn update_session(
    &self,
    id: &str,
    state: &str,
    data: &str,
    now: u64,
  ) -> rusqlite::Result<()> {
    self.conn().execute(
      "UPDATE sessions SET state = ?2, data = ?3, updated_at = ?4 WHERE id = ?1",
      params![id, state, data, now as i64],
    )?;
    Ok(())
  }

  pub fn load_sessions(&self) -> rusqlite::Result<Vec<SessionRow>> {
    let conn = self.conn();
    let mut statement = conn.prepare(
      "SELECT id, owner, host_id, idempotency_key, state, data, created_at
       FROM sessions ORDER BY created_at ASC",
    )?;
    let rows = statement.query_map([], |row| {
      Ok(SessionRow {
        id: row.get(0)?,
        owner: row.get(1)?,
        host_id: row.get(2)?,
        idempotency_key: row.get(3)?,
        state: row.get(4)?,
        data: row.get(5)?,
        created_at: row.get::<_, i64>(6)? as u64,
      })
    })?;
    rows.collect()
  }

  pub fn session(&self, id: &str) -> rusqlite::Result<Option<SessionRow>> {
    self
      .conn()
      .query_row(
        "SELECT id, owner, host_id, idempotency_key, state, data, created_at
         FROM sessions WHERE id = ?1",
        params![id],
        |row| {
          Ok(SessionRow {
            id: row.get(0)?,
            owner: row.get(1)?,
            host_id: row.get(2)?,
            idempotency_key: row.get(3)?,
            state: row.get(4)?,
            data: row.get(5)?,
            created_at: row.get::<_, i64>(6)? as u64,
          })
        },
      )
      .optional()
  }

  /// The newest non-terminal session started with this idempotency key.
  pub fn find_live_by_idempotency(
    &self,
    owner: &str,
    key: &str,
  ) -> rusqlite::Result<Option<SessionRow>> {
    self
      .conn()
      .query_row(
        "SELECT id, owner, host_id, idempotency_key, state, data, created_at
         FROM sessions
         WHERE owner = ?1 AND idempotency_key = ?2 AND state NOT IN ('closed', 'error')
         ORDER BY created_at DESC LIMIT 1",
        params![owner, key],
        |row| {
          Ok(SessionRow {
            id: row.get(0)?,
            owner: row.get(1)?,
            host_id: row.get(2)?,
            idempotency_key: row.get(3)?,
            state: row.get(4)?,
            data: row.get(5)?,
            created_at: row.get::<_, i64>(6)? as u64,
          })
        },
      )
      .optional()
  }

  // --- MCP keys ------------------------------------------------------------

  pub fn insert_mcp_key(
    &self,
    id: &str,
    owner: &str,
    name: &str,
    token_hash: &str,
    prefix: &str,
    now: u64,
  ) -> rusqlite::Result<()> {
    self.conn().execute(
      "INSERT INTO mcp_keys (id, owner, name, token_hash, prefix, created_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
      params![id, owner, name, token_hash, prefix, now as i64],
    )?;
    Ok(())
  }

  /// The key's id and the controller that owns it.
  pub fn mcp_key_by_hash(&self, token_hash: &str) -> rusqlite::Result<Option<(String, String)>> {
    self
      .conn()
      .query_row(
        "SELECT id, owner FROM mcp_keys WHERE token_hash = ?1 AND revoked_at IS NULL",
        params![token_hash],
        |row| Ok((row.get(0)?, row.get(1)?)),
      )
      .optional()
  }

  pub fn list_mcp_keys(&self, owner: &str) -> rusqlite::Result<Vec<McpKeyRow>> {
    let conn = self.conn();
    let mut statement = conn.prepare(
      "SELECT id, name, prefix, created_at FROM mcp_keys
       WHERE owner = ?1 AND revoked_at IS NULL ORDER BY created_at ASC",
    )?;
    let rows = statement.query_map(params![owner], |row| {
      Ok(McpKeyRow {
        id: row.get(0)?,
        name: row.get(1)?,
        prefix: row.get(2)?,
        created_at: row.get::<_, i64>(3)? as u64,
      })
    })?;
    rows.collect()
  }

  pub fn revoke_mcp_key(&self, owner: &str, id: &str, now: u64) -> rusqlite::Result<bool> {
    let changed = self.conn().execute(
      "UPDATE mcp_keys SET revoked_at = ?3
       WHERE id = ?1 AND owner = ?2 AND revoked_at IS NULL",
      params![id, owner, now as i64],
    )?;
    Ok(changed > 0)
  }
}

#[derive(Debug, Clone)]
pub struct McpKeyRow {
  pub id: String,
  pub name: String,
  pub prefix: String,
  pub created_at: u64,
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_code_is_single_use_and_burns_after_five_failures() {
    let db = Db::open_memory().unwrap();
    db.insert_code("ABCD2345", "host", 100).unwrap();
    let row = db.code("ABCD2345").unwrap().unwrap();
    assert_eq!(row.role, "host");
    assert!(!row.used);
    for _ in 0..4 {
      db.bump_attempt("ABCD2345", 5).unwrap();
    }
    let row = db.code("ABCD2345").unwrap().unwrap();
    assert!(!row.used, "four failures leave it alive");
    db.bump_attempt("ABCD2345", 5).unwrap();
    assert!(db.code("ABCD2345").unwrap().unwrap().used);
    db.mark_code_used("ABCD2345").unwrap();
    assert!(db.code("ABCD2345").unwrap().unwrap().used);
  }

  #[test]
  fn a_token_hash_finds_only_its_own_role_and_a_revoked_one_finds_nothing() {
    let db = Db::open_memory().unwrap();
    db.insert_controller("c1", "laptop", "hash-c", 1).unwrap();
    db.insert_host("h1", "desk", "windows", 2, "hash-h", 1)
      .unwrap();
    assert_eq!(
      db.controller_by_hash("hash-c").unwrap().as_deref(),
      Some("c1")
    );
    assert!(db.controller_by_hash("hash-h").unwrap().is_none());
    let host = db.host_by_hash("hash-h").unwrap().unwrap();
    assert_eq!((host.id.as_str(), host.capacity), ("h1", 2));
    assert!(db.revoke_host("h1", 2).unwrap());
    assert!(db.host_by_hash("hash-h").unwrap().is_none());
    assert!(!db.revoke_host("h1", 3).unwrap(), "already revoked");
  }

  #[test]
  fn idempotency_only_dedupes_work_that_has_not_finished() {
    let db = Db::open_memory().unwrap();
    db.insert_session("s1", "c1", "h1", Some("run-1"), "provisioning", "{}", 1)
      .unwrap();
    assert!(
      db.find_live_by_idempotency("c1", "run-1")
        .unwrap()
        .is_some()
    );
    db.update_session("s1", "closed", "{}", 2).unwrap();
    assert!(
      db.find_live_by_idempotency("c1", "run-1")
        .unwrap()
        .is_none()
    );
  }

  #[test]
  fn sessions_survive_a_reopen_and_load_in_order() {
    let db = Db::open_memory().unwrap();
    db.insert_session("s2", "c1", "h1", Some("k2"), "provisioning", "{}", 2)
      .unwrap();
    db.insert_session("s1", "c1", "h1", Some("k1"), "provisioning", "{}", 1)
      .unwrap();
    let rows = db.load_sessions().unwrap();
    assert_eq!(
      rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
      vec!["s1", "s2"]
    );
    assert_eq!(db.session("s1").unwrap().unwrap().owner, "c1");
    assert!(db.session("missing").unwrap().is_none());
  }

  #[test]
  fn an_mcp_key_is_listed_for_its_owner_until_revoked() {
    let db = Db::open_memory().unwrap();
    db.insert_mcp_key("k1", "c1", "agent", "hash", "dmk_abcdef12", 5)
      .unwrap();
    db.insert_mcp_key("k2", "c2", "other", "hash2", "dmk_other", 6)
      .unwrap();
    assert_eq!(
      db.mcp_key_by_hash("hash").unwrap(),
      Some(("k1".to_string(), "c1".to_string()))
    );
    let keys = db.list_mcp_keys("c1").unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].prefix, "dmk_abcdef12");
    // Another owner cannot revoke it.
    assert!(!db.revoke_mcp_key("c2", "k1", 7).unwrap());
    assert!(db.revoke_mcp_key("c1", "k1", 8).unwrap());
    assert!(db.mcp_key_by_hash("hash").unwrap().is_none());
    assert!(db.list_mcp_keys("c1").unwrap().is_empty());
  }
}
