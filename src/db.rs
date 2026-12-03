//! The only place a SQLite connection is opened. Connection pragmas, the
//! schema migration and the immediate write transaction all live here.

use std::path::Path;

use belay_sqlite::Database;
use rusqlite::{Connection, Transaction};

use crate::error::Error;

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

/// Cairn's schema. Item N takes the database from version N to N + 1, so
/// `user_version` is 4 on a current database.
pub const DATABASE: Database = Database {
    migrations: &[SCHEMA_V1, SCHEMA_V2, SCHEMA_V3, SCHEMA_V4],
    setup,
};

/// Runs before WAL and before any migration (belay's order).
fn setup(conn: &Connection) -> rusqlite::Result<()> {
    // auto_vacuum only takes effect on a database with no tables yet.
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version == 0 {
        conn.pragma_update(None, "auto_vacuum", "FULL")?;
    }
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(())
}

/// Open (creating the directory and file on first use) and migrate.
pub fn open(path: &Path) -> Result<Connection, Error> {
    Ok(DATABASE.open(path)?)
}

/// Open for reading. Never creates, never migrates. `Ok(None)` means the file
/// is not there yet, which callers answer as an empty store.
pub fn open_read(path: &Path) -> Result<Option<Connection>, Error> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(Error::Storage(format!(
                "cannot access {}: {e}",
                path.display()
            )));
        }
        Ok(_) => {}
    }
    let conn = DATABASE.open_read_only(path)?;
    let found = Database::schema_version(&conn)?;
    let supported = DATABASE.migrations.len() as u32;
    if found < supported {
        return Err(Error::Storage(format!(
            "database at {} is schema version {found}; cairn supports {supported}: \
             run a write command or cairn serve to upgrade it",
            path.display()
        )));
    }
    Ok(Some(conn))
}

/// Run `f` in a `BEGIN IMMEDIATE` transaction. Every write goes through here.
pub fn write_tx<T>(
    conn: &mut Connection,
    f: impl FnOnce(&Transaction) -> Result<T, Error>,
) -> Result<T, Error> {
    belay_sqlite::write(conn, f)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let tables = [
            "artifacts",
            "revisions",
            "blobs",
            "revision_files",
            "comments",
            "embeds",
        ];
        let count = |conn: &Connection, table: &str| -> i64 {
            conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        let before: Vec<i64> = {
            let raw = Connection::open(&p).unwrap();
            tables.iter().map(|t| count(&raw, t)).collect()
        };
        assert_eq!(before, vec![1; tables.len()]);
        let mut conn = open(&p).unwrap();
        assert_eq!(pragma(&conn, "user_version"), "4");
        let after: Vec<i64> = tables.iter().map(|t| count(&conn, t)).collect();
        assert_eq!(before, after, "child rows changed during migration");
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
    fn open_read_existing_v4_returns_rows_and_refuses_write() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.db");
        // Create a v4 database with one row.
        {
            let conn = open(&p).unwrap();
            conn.execute(
                "INSERT INTO artifacts VALUES ('a1','markdown',NULL,'n',NULL,NULL,NULL,'t','t')",
                [],
            )
            .unwrap();
        }
        let before_bytes = std::fs::read(&p).unwrap();
        let before_mtime = std::fs::metadata(&p).unwrap().modified().unwrap();

        let conn = open_read(&p).unwrap().expect("file exists");
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM artifacts", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        // A write must fail on a read-only connection.
        let err = conn
            .execute(
                "INSERT INTO artifacts VALUES ('x','markdown',NULL,'x',NULL,NULL,NULL,'t','t')",
                [],
            )
            .unwrap_err();
        assert!(
            format!("{err}").contains("readonly") || format!("{err}").contains("attempt to write"),
            "expected readonly error, got: {err}"
        );
        drop(conn);
        // File bytes and mtime unchanged.
        assert_eq!(std::fs::read(&p).unwrap(), before_bytes);
        assert_eq!(
            std::fs::metadata(&p).unwrap().modified().unwrap(),
            before_mtime
        );
    }

    #[test]
    fn open_read_missing_path_is_none_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("nope.db");
        let result = open_read(&p).unwrap();
        assert!(result.is_none());
        assert!(!p.exists());
    }

    #[test]
    fn open_read_under_regular_file_is_storage_error() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, b"not a dir").unwrap();
        let p = blocker.join("inner.db");
        let err = open_read(&p).unwrap_err();
        assert!(
            matches!(&err, Error::Storage(msg) if msg.contains("cannot access")),
            "expected Storage error, got: {err:?}"
        );
    }

    #[test]
    fn open_read_behind_schema_errors_naming_versions() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("v3.db");
        {
            let conn = Connection::open(&p).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            conn.execute_batch(SCHEMA_V2).unwrap();
            conn.execute_batch(SCHEMA_V3).unwrap();
            conn.execute_batch("PRAGMA user_version = 3;").unwrap();
        }
        let err = open_read(&p).unwrap_err();
        match &err {
            Error::Storage(msg) => {
                assert!(msg.contains("version 3"), "missing found version: {msg}");
                assert!(
                    msg.contains("supports 4"),
                    "missing supported version: {msg}"
                );
            }
            other => panic!("expected Storage, got: {other:?}"),
        }
        // user_version still 3.
        let raw = Connection::open(&p).unwrap();
        assert_eq!(pragma(&raw, "user_version"), "3");
    }

    /// Collect all `.rs` files under `dir` recursively, sorted by path.
    fn collect_rs_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.extend(collect_rs_files(&path));
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
        out.sort();
        out
    }

    #[test]
    fn only_this_module_opens_connections() {
        let manifest_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let db_rs = manifest_src.join("db.rs");

        // Needles that indicate a direct sqlite connection-opening call.
        const NEEDLES: &[&str] = &[
            "Connection::open",
            "Database::open",
            "DATABASE.open",
            "open_in_memory",
            "open_with_flags",
            "open_read_only",
        ];

        let files = collect_rs_files(&manifest_src);
        assert!(
            files.len() >= 20,
            "guard walk found only {} .rs files under src/",
            files.len()
        );

        let mut violations: Vec<String> = Vec::new();
        for path in &files {
            if *path == db_rs {
                continue;
            }
            let text = std::fs::read_to_string(path).unwrap();
            for (lineno, line) in text.lines().enumerate() {
                if NEEDLES.iter().any(|n| line.contains(n)) {
                    violations.push(format!(
                        "{}:{}: {}",
                        path.display(),
                        lineno + 1,
                        line.trim()
                    ));
                }
            }
        }

        assert!(
            violations.is_empty(),
            "modules outside db.rs open sqlite:\n{}",
            violations.join("\n")
        );
    }
}
