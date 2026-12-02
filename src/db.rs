//! The only place a SQLite connection is opened. Connection pragmas, the
//! schema migration and the immediate write transaction all live here.

use std::path::Path;

use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior};

use crate::error::Error;

pub const BUSY_TIMEOUT_MS: u32 = 5000;

pub fn db_err(e: rusqlite::Error) -> Error {
    if let rusqlite::Error::SqliteFailure(f, _) = &e
        && matches!(f.code, ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    {
        return Error::Busy("database busy".into());
    }
    Error::Storage(format!("database error: {e}"))
}

const SCHEMA_V1: &str = "
CREATE TABLE artifacts (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('markdown','html','image','diagram')),
    format TEXT CHECK (format IS NULL OR format IN ('mermaid','svg')),
    name TEXT NOT NULL,
    project_name TEXT,
    project_root TEXT,
    worktree TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE revisions (
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    number INTEGER NOT NULL,
    author TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('agent','reviewer')),
    session TEXT,
    created_at TEXT NOT NULL,
    PRIMARY KEY (artifact_id, number)
);
CREATE TABLE blobs (
    sha256 TEXT PRIMARY KEY,
    bytes BLOB NOT NULL
);
CREATE TABLE revision_files (
    artifact_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    path TEXT NOT NULL,
    media_type TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT NOT NULL REFERENCES blobs(sha256),
    PRIMARY KEY (artifact_id, revision, path),
    FOREIGN KEY (artifact_id, revision) REFERENCES revisions(artifact_id, number) ON DELETE CASCADE
);
";

const SCHEMA_V2: &str = "
CREATE TABLE comments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    artifact_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    parent_id INTEGER REFERENCES comments(id) ON DELETE CASCADE,
    author TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('agent','reviewer')),
    session TEXT,
    body TEXT NOT NULL,
    created_at TEXT NOT NULL,
    line_start INTEGER,
    line_end INTEGER,
    quoted_text TEXT,
    section_path TEXT,
    status TEXT CHECK (status IS NULL OR status IN ('open','resolved')),
    FOREIGN KEY (artifact_id, revision) REFERENCES revisions(artifact_id, number) ON DELETE CASCADE
);
CREATE INDEX comments_artifact ON comments(artifact_id, id);
CREATE INDEX comments_parent ON comments(parent_id);
";

const SCHEMA_V3: &str = "
CREATE TABLE embeds (
    artifact_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    ordinal INTEGER NOT NULL,
    target_id TEXT NOT NULL,
    target_revision INTEGER NOT NULL,
    pinned INTEGER NOT NULL,
    PRIMARY KEY (artifact_id, revision, ordinal),
    FOREIGN KEY (artifact_id, revision) REFERENCES revisions(artifact_id, number) ON DELETE CASCADE
);
";

const SCHEMA_V4: &str = "
CREATE TABLE artifacts_new (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('markdown','html','image','diagram','audio')),
    format TEXT CHECK (format IS NULL OR format IN ('mermaid','svg')),
    name TEXT NOT NULL,
    project_name TEXT,
    project_root TEXT,
    worktree TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
INSERT INTO artifacts_new (id, kind, format, name, project_name, project_root, worktree, created_at, updated_at)
    SELECT id, kind, format, name, project_name, project_root, worktree, created_at, updated_at FROM artifacts;
DROP TABLE artifacts;
ALTER TABLE artifacts_new RENAME TO artifacts;
";

/// Open (creating the directory and file on first use) and migrate.
pub fn open(path: &Path) -> Result<Connection, Error> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::Storage(format!("cannot create {}: {e}", dir.display())))?;
    }
    let conn = Connection::open(path).map_err(db_err)?;
    configure(&conn).map_err(db_err)?;
    migrate(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS as u64))?;
    // auto_vacuum only takes effect on a database with no tables yet, so it
    // is set before the schema exists and before WAL is enabled.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 {
        conn.pragma_update(None, "auto_vacuum", "FULL")?;
    }
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(())
}

fn migrate(conn: &Connection) -> Result<(), Error> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(db_err)?;
    if version < 1 {
        // Immediate, and re-check the version inside, so two first-use
        // processes cannot both create the schema.
        let tx =
            Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(db_err)?;
        let v: i64 = tx
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(db_err)?;
        if v < 1 {
            tx.execute_batch(SCHEMA_V1).map_err(db_err)?;
            tx.pragma_update(None, "user_version", 1).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
    }
    if version < 2 {
        let tx =
            Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(db_err)?;
        let v: i64 = tx
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(db_err)?;
        if v < 2 {
            tx.execute_batch(SCHEMA_V2).map_err(db_err)?;
            tx.pragma_update(None, "user_version", 2).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
    }
    if version < 3 {
        let tx =
            Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(db_err)?;
        let v: i64 = tx
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(db_err)?;
        if v < 3 {
            tx.execute_batch(SCHEMA_V3).map_err(db_err)?;
            tx.pragma_update(None, "user_version", 3).map_err(db_err)?;
        }
        tx.commit().map_err(db_err)?;
    }
    if version < 4 {
        // PRAGMA foreign_keys is a no-op inside a transaction, so the toggle
        // must sit outside BEGIN/COMMIT.
        conn.pragma_update(None, "foreign_keys", "OFF")
            .map_err(db_err)?;
        let done = rebuild_artifacts(conn);
        // Restore on every path: a connection left with FKs off writes
        // everything after it unenforced.
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(db_err)?;
        done?;
    }
    Ok(())
}

/// Rebuild `artifacts` with a widened CHECK. Must be called with
/// `foreign_keys=OFF` (outside the transaction) so `DROP TABLE artifacts`
/// does not cascade-delete child rows.
fn rebuild_artifacts(conn: &Connection) -> Result<(), Error> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate).map_err(db_err)?;
    let v: i64 = tx
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(db_err)?;
    if v < 4 {
        tx.execute_batch(SCHEMA_V4).map_err(db_err)?;
        // Verify no FK violations were introduced before committing.
        let mut stmt = tx
            .prepare("SELECT DISTINCT \"table\" FROM pragma_foreign_key_check")
            .map_err(db_err)?;
        let offenders: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_err)?
            .filter_map(|x| x.ok())
            .collect();
        if !offenders.is_empty() {
            return Err(Error::Storage(format!(
                "foreign_key_check failed after artifacts rebuild: {}",
                offenders.join(", ")
            )));
        }
        tx.pragma_update(None, "user_version", 4).map_err(db_err)?;
    }
    tx.commit().map_err(db_err)?;
    Ok(())
}

/// Run `f` in a `BEGIN IMMEDIATE` transaction. Every write goes through here.
pub fn write_tx<T>(
    conn: &mut Connection,
    f: impl FnOnce(&Transaction) -> Result<T, Error>,
) -> Result<T, Error> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_err)?;
    let out = f(&tx)?;
    tx.commit().map_err(db_err)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn db_err_maps_lock_contention_to_busy_and_the_rest_to_storage() {
        for code in [rusqlite::ffi::SQLITE_BUSY, rusqlite::ffi::SQLITE_LOCKED] {
            let e = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
            assert!(matches!(db_err(e), Error::Busy(_)), "{code}");
        }
        let e = rusqlite::Error::QueryReturnedNoRows;
        assert!(matches!(db_err(e), Error::Storage(_)));
    }

    fn pragma(conn: &Connection, name: &str) -> String {
        conn.query_row(&format!("PRAGMA {name}"), [], |r| {
            r.get::<_, rusqlite::types::Value>(0)
        })
        .map(|v| match v {
            rusqlite::types::Value::Integer(i) => i.to_string(),
            rusqlite::types::Value::Text(t) => t,
            other => format!("{other:?}"),
        })
        .unwrap()
    }

    #[test]
    fn pragmas_applied_and_dir_created() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("a/b/c.db")).unwrap();
        assert_eq!(pragma(&conn, "journal_mode"), "wal");
        assert_eq!(pragma(&conn, "foreign_keys"), "1");
        assert_eq!(pragma(&conn, "busy_timeout"), "5000");
        assert_eq!(pragma(&conn, "auto_vacuum"), "1");
        assert_eq!(pragma(&conn, "user_version"), "4");
    }

    #[test]
    fn v1_database_upgrades_to_v4_keeping_rows() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.db");
        {
            let conn = Connection::open(&p).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(
                "INSERT INTO artifacts VALUES ('a1','markdown',NULL,'n',NULL,NULL,NULL,'t','t');
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let conn = open(&p).unwrap();
        assert_eq!(pragma(&conn, "user_version"), "4");
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM artifacts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        conn.execute("SELECT COUNT(*) FROM comments", []).ok();
    }

    #[test]
    fn reopen_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.db");
        drop(open(&p).unwrap());
        let conn = open(&p).unwrap();
        assert_eq!(pragma(&conn, "auto_vacuum"), "1");
    }

    #[test]
    fn v3_database_upgrades_to_v4_keeping_rows() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("v3.db");
        {
            let conn = Connection::open(&p).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            conn.execute_batch(SCHEMA_V3).unwrap();
            conn.execute_batch(
                "INSERT INTO artifacts VALUES ('a1','markdown',NULL,'n',NULL,NULL,NULL,'t','t');
                 INSERT INTO revisions VALUES ('a1',1,'agent','agent',NULL,'t');
                 INSERT INTO blobs VALUES ('deadbeef',x'00');
                 INSERT INTO revision_files VALUES ('a1',1,'n.md','text/markdown',1,'deadbeef');
                 INSERT INTO comments
                     (artifact_id,revision,parent_id,author,role,session,body,created_at,
                      line_start,line_end,quoted_text,section_path,status)
                     VALUES ('a1',1,NULL,'reviewer','reviewer',NULL,'hi','t',
                             NULL,NULL,NULL,NULL,'open');
                 INSERT INTO embeds VALUES ('a1',1,0,'a1',1,0);
                 PRAGMA user_version = 3;",
            )
            .unwrap();
        }
        let mut conn = open(&p).unwrap();
        assert_eq!(pragma(&conn, "user_version"), "4");
        for table in [
            "artifacts",
            "revisions",
            "blobs",
            "revision_files",
            "comments",
            "embeds",
        ] {
            let n: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(n, 1, "{table} lost its row during migration");
        }
        // foreign_key_check yields one row per violation; none means clean.
        let violations: Vec<String> = conn
            .prepare("SELECT \"table\" FROM pragma_foreign_key_check")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .filter_map(|x| x.ok())
            .collect();
        assert!(violations.is_empty(), "fk violations: {violations:?}");
        // The widened CHECK is present in the stored schema.
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='artifacts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(sql.contains("'audio'"), "CHECK not widened: {sql}");
        // Cascade delete still works after the rebuild.
        crate::artifact::delete(&mut conn, &["a1".into()]).unwrap();
        let rf: i64 = conn
            .query_row("SELECT COUNT(*) FROM revision_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rf, 0, "revision_files row survived delete");
        let bl: i64 = conn
            .query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(bl, 0, "unreferenced blob survived delete");
    }

    #[test]
    fn write_tx_takes_write_lock_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.db");
        let mut first = open(&p).unwrap();
        let second = open(&p).unwrap();
        second
            .busy_timeout(std::time::Duration::from_millis(0))
            .unwrap();
        write_tx(&mut first, |_tx| {
            // No statement has run in the first tx; an IMMEDIATE begin
            // still holds the write lock.
            let err = second.execute_batch("BEGIN IMMEDIATE").unwrap_err();
            assert_eq!(
                db_err(err).to_string(),
                "database busy",
                "second writer must be refused while the first tx is open"
            );
            Ok(())
        })
        .unwrap();
        second.execute_batch("BEGIN IMMEDIATE; COMMIT").unwrap();
    }

    #[test]
    fn only_this_module_opens_connections() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let needle = ["Connection", "::open"].concat();
        for entry in std::fs::read_dir(src).unwrap() {
            let path = entry.unwrap().path();
            // src/ui/ holds only assets.
            if path.is_dir() || path.file_name().unwrap() == "db.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains(&needle), "{} opens sqlite", path.display());
        }
    }
}
