//! The single core error enum. Belay's `Category` is the one source of the
//! stable code strings, the CLI exit statuses and the API's HTTP statuses
//! (docs/cli.md "Exit codes", docs/api.md "Errors").

use belay_core::{Categorize, Category};

/// Exit status of `comment list --wait` timing out with nothing new. It is not
/// an error, so it has no `Error` variant. It is row 7 of
/// `belay_core::EXIT_TABLE`, "Timed out, and a result is printed".
pub const EXIT_WAIT_TIMEOUT: u8 = 7;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    NotFound(String),
    /// Content that is well formed but unacceptable: limits, bad Kind,
    /// missing embed target, invalid Mermaid, ambiguous or missing Section.
    #[error("{0}")]
    Rejected(String),
    /// A rule forbids the action.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Conflict(String),
    /// Unexpected error, including a taken port and a second `serve`.
    #[error("{0}")]
    Failure(String),
    /// Database, schema or file system error.
    #[error("{0}")]
    Storage(String),
    /// A blob seek or read failed. The io error is the source, so belay
    /// renders its message once, at the end of the chain.
    #[error("cannot {operation} blob {sha256}")]
    BlobIo {
        operation: &'static str,
        sha256: String,
        #[source]
        source: std::io::Error,
    },
    /// The database stayed locked past the busy timeout.
    #[error("{0}")]
    Busy(String),
    /// A text argument or a `-` path could not be read (belay's text types).
    #[error(transparent)]
    Input(#[from] belay_cli::TextError),
    /// Locating, opening, migrating or writing the database (belay-sqlite).
    #[error(transparent)]
    Database(#[from] belay_sqlite::Error),
    /// Git could not say which Project the working directory belongs to.
    #[error(transparent)]
    Git(#[from] belay_git::Error),
    /// Claiming the socket of a database, or asking its server (belay-discovery).
    #[error(transparent)]
    Discovery(#[from] belay_discovery::Error),
    /// Building or checking the agent skill (belay-skill).
    #[error(transparent)]
    Skill(#[from] belay_skill::Error),
    /// The process adapter: the async runtime or signals (belay-cli).
    #[error(transparent)]
    Cli(#[from] belay_cli::CliError),
    /// A refusal or failure of `get --out` (belay's `write_tree`).
    #[error(transparent)]
    Tree(#[from] belay_cli::TreeError),
    /// A tool variable held a value its flag would not take (`stated`).
    #[error(transparent)]
    Flag(#[from] belay_cli::FlagError),
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        belay_sqlite::Error::from(e).into()
    }
}

impl Categorize for Error {
    fn category(&self) -> Category {
        match self {
            Error::Usage(_) => Category::Usage,
            Error::NotFound(_) => Category::NotFound,
            Error::Rejected(_) => Category::Invalid,
            Error::Refused(_) => Category::Refused,
            Error::Conflict(_) => Category::Conflict,
            Error::Failure(_) => Category::Failure,
            Error::Storage(_) => Category::Storage,
            Error::BlobIo { .. } => Category::Storage,
            Error::Busy(_) => Category::Busy,
            Error::Input(e) => e.category(),
            Error::Database(e) => e.category(),
            Error::Git(e) => e.category(),
            Error::Discovery(e) => e.category(),
            Error::Skill(e) => e.category(),
            Error::Tree(e) => e.category(),
            Error::Flag(e) => e.category(),
            Error::Cli(e) => e.category(),
        }
    }
}

impl Error {
    /// Stable snake_case identifier, shared with the API.
    pub fn code(&self) -> &'static str {
        self.category().code()
    }

    pub fn exit_code(&self) -> u8 {
        self.category().exit()
    }

    /// HTTP status of the API's problem+json response (docs/api.md "Errors").
    pub fn http_status(&self) -> u16 {
        self.category().http_status()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use belay_core::EXIT_TABLE;

    #[test]
    fn every_variant_maps_to_code_exit_and_http_status() {
        let cases = [
            (Error::Failure("x".into()), "failure", 1, 500),
            (Error::Usage("x".into()), "usage", 2, 400),
            (Error::NotFound("x".into()), "not_found", 3, 404),
            (Error::Rejected("x".into()), "invalid", 4, 422),
            (Error::Refused("x".into()), "refused", 4, 422),
            (Error::Conflict("x".into()), "conflict", 5, 409),
            (Error::Storage("x".into()), "storage", 8, 500),
            (
                Error::BlobIo {
                    operation: "seek",
                    sha256: "x".into(),
                    source: std::io::Error::other("x"),
                },
                "storage",
                8,
                500,
            ),
            (Error::Busy("x".into()), "busy", 8, 503),
            (
                belay_git::Error::Run {
                    dir: "x".into(),
                    source: std::io::Error::other("x"),
                }
                .into(),
                "unavailable",
                6,
                503,
            ),
            (
                belay_discovery::Error::AlreadyServing {
                    db: "x".into(),
                    holder: None,
                }
                .into(),
                "failure",
                1,
                500,
            ),
            (
                belay_discovery::Error::Reply {
                    path: "x".into(),
                    reason: "y".into(),
                }
                .into(),
                "storage",
                8,
                500,
            ),
            (
                belay_sqlite::Error::LockTimeout { path: "x".into() }.into(),
                "busy",
                8,
                503,
            ),
            (
                belay_sqlite::Error::SchemaTooNew {
                    found: 5,
                    supported: 4,
                }
                .into(),
                "storage",
                8,
                500,
            ),
            (
                {
                    let mut env = belay_core::Env::default();
                    env.vars.insert("CAIRN_PORT".into(), "not-a-port".into());
                    belay_cli::stated::<crate::cli::Port, u16>(None, &crate::cli::TOOL, &env)
                        .unwrap_err()
                        .into()
                },
                "usage",
                2,
                400,
            ),
        ];
        for (err, code, exit, status) in cases {
            assert_eq!(err.code(), code);
            assert_eq!(err.exit_code(), exit);
            assert_eq!(err.http_status(), status);
            let row = EXIT_TABLE.iter().find(|r| r.code == exit).unwrap();
            assert!(row.names.contains(&code), "{code} is named by exit {exit}");
        }
    }

    #[test]
    fn error_body_chain_survives_transparent_variants() {
        use belay_core::ErrorBody;

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let conn = crate::db::open(&db).unwrap();
        // Drop blobs so artifact::list fails at prepare with a real cause chain.
        conn.execute_batch("DROP TABLE blobs").unwrap();
        drop(conn);

        let conn = crate::db::open(&db).unwrap();
        let e = crate::artifact::list(
            &conn,
            &crate::artifact::ListFilter {
                id: None,
                kind: None,
                session: None,
                author: None,
                open: false,
                older_than_secs: None,
                limit: 50,
                scope: crate::scope::ScopeFilter::unscoped(),
            },
        )
        .expect_err("blobs is gone");
        let body = ErrorBody::new(&e);
        assert_eq!(body.code, "storage");
        assert!(body.message.starts_with("database error: "), "{body:?}");
        assert!(body.message.contains("no such table"), "{body:?}");
    }

    #[test]
    fn wait_timeout_is_the_tables_timed_out_row() {
        assert_eq!(EXIT_WAIT_TIMEOUT, 7);
        let row = EXIT_TABLE.iter().find(|r| r.code == 7).unwrap();
        assert!(row.names.is_empty() && row.meaning.starts_with("Timed out"));
    }
}
