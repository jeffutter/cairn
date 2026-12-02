//! The shared belay CLI contract, checked against the built binary: parse
//! errors, format choice and the skill file.

use std::path::Path;

use belay_test::Binary;

#[test]
fn belay_test_check_binary() {
    belay_test::check_binary(Binary {
        path: Path::new(env!("CARGO_BIN_EXE_cairn")),
        tool: &cairn::cli::TOOL,
        ok: &["list"],
        bad: &["--nope"],
    });
}

/// `CAIRN_AUTHOR` names the author; the old `CAIRN_AGENT` is ignored.
#[test]
fn author_comes_from_cairn_author_not_cairn_agent() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("c.db");
    let md = dir.path().join("a.md");
    std::fs::write(&md, "# a\n").unwrap();
    let run = |envs: &[(&str, &str)], args: &[&str]| {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_cairn"));
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_AGENT",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_PROJECT",
            "CAIRN_FORMAT",
        ] {
            c.env_remove(v);
        }
        c.env("CAIRN_PROJECT", "none")
            .env("CAIRN_FORMAT", "json")
            .env("CAIRN_DB", &db)
            .envs(envs.iter().copied())
            .args(args);
        let out = c.output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let id = run(
        &[("CAIRN_AUTHOR", "zed")],
        &["submit", md.to_str().unwrap()],
    )["id"]
        .as_str()
        .unwrap()
        .to_string();
    let ignored = run(
        &[("CAIRN_AGENT", "old")],
        &["edit", &id, md.to_str().unwrap()],
    )["ref"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(ignored.ends_with("@2"));
    let conn = rusqlite::Connection::open(&db).unwrap();
    let authors: Vec<String> = conn
        .prepare("SELECT author FROM revisions ORDER BY number")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(authors, ["zed", "agent"]);
}
