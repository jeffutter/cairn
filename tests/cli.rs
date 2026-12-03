use std::process::Command;

use belay_core::{Category, Status};
use belay_test::{assert_error, assert_status};

/// Asserts an exact exit status without naming a number.
///
/// `belay_test::assert_error` cannot be used where the point of the test is the
/// shape of the output rather than the category of the failure - help written to
/// stdout, or a plain-text error - since it requires an empty stdout and a JSON
/// body. Callers pass `Category::X.exit()`.
fn assert_exit(out: &std::process::Output, want: u8) {
    assert_eq!(
        out.status.code(),
        Some(i32::from(want)),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

/// The binary with the output-format environment cleared, so results do not
/// depend on where `cargo test` runs (a Claude Code session sets all of these).
fn cairn() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cairn"));
    for v in [
        "CAIRN_FORMAT",
        "AI_AGENT",
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "PI_CODING_AGENT",
        "CAIRN_PORT",
        "CAIRN_CONTENT_PORT",
        "CAIRN_BIND",
        "CAIRN_ADVERTISE_HOST",
        "CAIRN_REVIEWER",
        "CAIRN_URL",
    ] {
        c.env_remove(v);
    }
    c
}

mod roundtrip {
    use super::{Category, assert_error, cairn};
    use belay_test::{Terminals, run_in_terminals};
    use std::io::Write;
    use std::process::Stdio;
    use std::time::Duration;

    fn base(db: &std::path::Path) -> std::process::Command {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        // Not inside any repo, so detection finds no scope.
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db);
        c
    }

    fn json(b: &[u8]) -> serde_json::Value {
        serde_json::from_slice(b).unwrap()
    }

    #[test]
    fn submit_then_get_roundtrip_with_nested_db() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("no/such/dir/cairn.db");
        let md = dir.path().join("doc.md");
        let text = "# Title\n\nline two - h\u{e9}llo \u{4e16}\u{754c}\n\n- item\n";
        std::fs::write(&md, text).unwrap();

        let out = base(&db).arg("submit").arg(&md).output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(db.exists());
        let v = json(&out.stdout);
        let id = v["id"].as_str().unwrap().to_string();
        assert_eq!(v["revision"], 1);
        assert_eq!(v["ref"], format!("{id}@1"));

        for target in [id.clone(), format!("{id}@1")] {
            let out = base(&db).args(["get", &target]).output().unwrap();
            assert_eq!(out.status.code(), Some(0));
            assert_eq!(out.stdout, text.as_bytes());
        }
    }

    #[test]
    fn unknown_id_and_revision_exit_three() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db).args(["get", "nope"]).output().unwrap();
        assert_error(&out, Category::NotFound);

        let md = dir.path().join("a.md");
        std::fs::write(&md, "x").unwrap();
        let v = json(&base(&db).arg("submit").arg(&md).output().unwrap().stdout);
        let target = format!("{}@9", v["id"].as_str().unwrap());
        let out = base(&db).args(["get", &target]).output().unwrap();
        assert_error(&out, Category::NotFound);
    }

    fn stdin_submit(db: &std::path::Path, args: &[&str]) -> std::process::Output {
        let mut child = base(db)
            .arg("submit")
            .arg("-")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // CAI-52: invalid args now cause the child to exit before it reads
        // stdin, so the write can race with the exit and fail with a broken
        // pipe. The exit code is what callers assert on, so the write result is
        // intentionally ignored.
        let _ = child.stdin.take().unwrap().write_all(b"# hi\n");
        child.wait_with_output().unwrap()
    }

    #[test]
    fn stdin_requires_kind_and_name() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = stdin_submit(&db, &[]);
        assert_error(&out, Category::Usage);
        let out = stdin_submit(&db, &["--kind", "markdown"]);
        assert_error(&out, Category::Usage);
        let out = stdin_submit(&db, &["--name", "n.md"]);
        assert_error(&out, Category::Usage);
        let out = stdin_submit(&db, &["--kind", "markdown", "--name", "n.md"]);
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// CAI-52: a misused stdin submit refuses before reading, so a producer on
    /// the pipe is left alone. The child's stdin shares its file offset with this
    /// process, which makes "did it read anything" observable rather than timed.
    #[test]
    fn stdin_submit_without_flags_leaves_stdin_unread() {
        use std::io::Seek;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let payload = dir.path().join("payload");
        // Far more than a 64 KiB pipe buffer, so any real read moves the offset.
        std::fs::write(&payload, vec![b'a'; 8 * 1024 * 1024]).unwrap();

        let mut f = std::fs::File::open(&payload).unwrap();
        let out = base(&db)
            .arg("submit")
            .arg("-")
            .stdin(Stdio::from(f.try_clone().unwrap()))
            .output()
            .unwrap();
        assert_error(&out, Category::Usage);
        assert_eq!(f.stream_position().unwrap(), 0, "refused submit read stdin");
        assert!(!db.exists(), "a refused submit must not touch the database");

        // Control: the same setup does show a read, so the assertion above has
        // teeth. Valid flags, so the whole stream is consumed.
        let mut g = std::fs::File::open(&payload).unwrap();
        let out = base(&db)
            .args(["submit", "-"])
            .args(["--kind", "markdown", "--name", "n.md"])
            .stdin(Stdio::from(g.try_clone().unwrap()))
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            g.stream_position().unwrap() > 0,
            "control run did not read stdin"
        );
    }

    /// Run a command with the given streams replaced by pseudo-terminals and
    /// rebuild a [`std::process::Output`] from the result.
    ///
    /// # Panics
    ///
    /// When no pseudo-terminal can be opened. A pipe in its place would make
    /// every terminal check meaningless. This adds no new demand on the
    /// environment: `tests/contract.rs` already opens pty streams through
    /// `belay_test::check_binary`, so the suite needs ptys today.
    fn in_terminals(c: std::process::Command, t: Terminals) -> std::process::Output {
        let captured = run_in_terminals(c, t, Duration::from_secs(10)).unwrap();
        std::process::Output {
            status: captured.status,
            stdout: captured.stdout,
            stderr: captured.stderr,
        }
    }

    /// CAI-53: `cairn submit -` refuses standard input attached to a terminal,
    /// before reading any of it. The refusal is `TextCause::Terminal`, which
    /// categorizes as Usage (exit 2); see crates/belay-cli/src/text.rs.
    ///
    /// If the refusal ever regressed, cairn would block reading the input
    /// terminal until the timeout, `run_in_terminals` would return
    /// `ErrorKind::TimedOut`, and the unwrap in `in_terminals` fails loudly
    /// with the reason.
    #[test]
    fn submit_stdin_on_a_terminal_is_refused_before_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let mut c = base(&db);
        c.args(["submit", "-", "--kind", "markdown", "--name", "x.md"]);
        // Only stdin is a terminal; stdout and stderr stay pipes so the JSON
        // error body is captured verbatim. --kind and --name are required so the
        // child reaches the terminal branch instead of CAI-52's missing-flag
        // refusal, which is also Usage and also exits 2.
        let out = in_terminals(
            c,
            Terminals {
                stdin: true,
                ..Terminals::default()
            },
        );
        assert_error(&out, Category::Usage);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("terminal"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!db.exists(), "a refused submit must not touch the database");
    }

    /// CAI-54 criterion 1: when stdout is a terminal, cairn renders results in
    /// text form (the same bytes as `--text`). `check_binary`'s `text-control`
    /// already proves a tty gives non-JSON for `list`; this test asserts cairn's
    /// own bytes match the explicit flag's output. See docs/cli.md:43 rule 4.
    #[test]
    fn stdout_on_a_terminal_gives_the_text_form_of_a_result() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");

        // Submit a document through a pipe so we get JSON back and can parse the id.
        let md = dir.path().join("a.md");
        std::fs::write(&md, "# A\n\ntext\n").unwrap();
        let out = base(&db).arg("submit").arg(&md).output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        let id = json(&out.stdout)["id"].as_str().unwrap().to_string();

        // `list` on a stdout pty must produce the same bytes as `list --text`.
        let mut cmd = base(&db);
        cmd.arg("list");
        let pty_out = in_terminals(
            cmd,
            Terminals {
                stdout: true,
                ..Terminals::default()
            },
        );
        assert_eq!(pty_out.status.code(), Some(0));
        // Must not be JSON.
        assert!(
            serde_json::from_slice::<serde_json::Value>(&pty_out.stdout).is_err(),
            "pty stdout parsed as JSON: {}",
            String::from_utf8_lossy(&pty_out.stdout)
        );
        // First line starts with the header "ID".
        let first_line = String::from_utf8_lossy(&pty_out.stdout)
            .lines()
            .next()
            .unwrap()
            .to_string();
        assert!(first_line.starts_with("ID"), "first line: {first_line}");
        // Byte-equal to `list --text` on the same database.
        let text_out = base(&db).args(["list", "--text"]).output().unwrap();
        assert_eq!(text_out.status.code(), Some(0));
        assert_eq!(
            pty_out.stdout, text_out.stdout,
            "pty bytes differ from --text bytes"
        );

        // Now submit a second file on a pty stdout and assert the bare-ref form.
        let md2 = dir.path().join("b.md");
        std::fs::write(&md2, "# B\n\ntext\n").unwrap();
        let mut cmd = base(&db);
        cmd.arg("submit").arg(&md2);
        let submit_pty = in_terminals(
            cmd,
            Terminals {
                stdout: true,
                ..Terminals::default()
            },
        );
        assert_eq!(submit_pty.status.code(), Some(0));
        let stdout_str = String::from_utf8(submit_pty.stdout).unwrap();
        // Must be exactly `{id}@1\n` (bare-ref form, src/output.rs:94-96).
        // Parse the id from the output itself to confirm it matches.
        let ref_line = stdout_str.trim_end();
        let (parsed_id, rev) = ref_line.rsplit_once('@').unwrap();
        assert_eq!(rev, "1");
        // The parsed id should be a new artifact (different from the first).
        assert_ne!(parsed_id, id.as_str(), "second submit reused first id");
        // Assert exact form: `{id}@1\n` where id is what cairn generated.
        assert_eq!(
            stdout_str,
            format!("{parsed_id}@1\n"),
            "submit on pty stdout is not bare-ref form"
        );
    }

    /// CAI-54 criterion 2: when both stdin and stdout are terminals, belay
    /// resolves the caller to the human role (`reviewer` for cairn), and cairn
    /// stores that role and author in every Revision and Comment row.
    ///
    /// Boundary: belay owns who counts as a caller
    /// (`belay-core/tests/contract.rs:153` covers one tty only) and
    /// `check_binary`'s `role_format` covers role against format precedence
    /// (`belay-test/src/lib.rs:117-152`). This test only checks where the
    /// resolved role lands in cairn's stored rows. No flag/env/marker-beats-
    /// terminal case is added here (CAI-47 boundary).
    #[test]
    fn both_streams_on_terminals_are_stored_as_the_reviewer_side() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");

        // Submit a file (path, not `-`) with both stdin and stdout as terminals.
        let md = dir.path().join("a.md");
        std::fs::write(&md, "# A\n\ntext\n").unwrap();
        let mut cmd = base(&db);
        cmd.arg("submit").arg(&md);
        let out = in_terminals(
            cmd,
            Terminals {
                stdin: true,
                stdout: true,
                ..Default::default()
            },
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // Parse the id from the text ref form `{id}@1`.
        let stdout_str = String::from_utf8(out.stdout).unwrap();
        let (id, _) = stdout_str.trim_end().rsplit_once('@').unwrap();

        // Add a comment with the same terminals.
        let mut cmd = base(&db);
        cmd.args(["comment", "add", id, "on a terminal"]);
        let out = in_terminals(
            cmd,
            Terminals {
                stdin: true,
                stdout: true,
                ..Default::default()
            },
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );

        // Control: submit another file through a pipe.
        let md2 = dir.path().join("c.md");
        std::fs::write(&md2, "# C\n\ntext\n").unwrap();
        let out = base(&db).arg("submit").arg(&md2).output().unwrap();
        assert_eq!(out.status.code(), Some(0));

        // Assert stored attribution.
        let conn = rusqlite::Connection::open(&db).unwrap();
        let mut stmt = conn
            .prepare("SELECT author, role FROM revisions ORDER BY rowid")
            .unwrap();
        let rows: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            vec![
                ("reviewer".into(), "reviewer".into()),
                ("agent".into(), "agent".into()),
            ],
            "revisions table attribution"
        );

        let mut stmt = conn
            .prepare("SELECT author, role FROM comments ORDER BY rowid")
            .unwrap();
        let rows: Vec<(String, String)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            vec![("reviewer".into(), "reviewer".into())],
            "comments table attribution"
        );
    }

    #[test]
    fn attribution_flags_env_and_defaults_are_stored() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let md = dir.path().join("a.md");
        std::fs::write(&md, "x").unwrap();

        let ok = |mut c: std::process::Command| {
            let o = c.arg("submit").arg(&md).output().unwrap();
            assert_eq!(o.status.code(), Some(0));
        };
        let mut c = base(&db);
        c.args(["--author", "bot", "--role", "reviewer", "--session", "s1"]);
        ok(c);
        let mut c = base(&db);
        c.env("CLAUDE_CODE_SESSION_ID", "from-env");
        ok(c);
        ok(base(&db));

        let conn = rusqlite::Connection::open(&db).unwrap();
        let mut stmt = conn
            .prepare("SELECT author, role, session FROM revisions ORDER BY rowid")
            .unwrap();
        let rows: Vec<(String, String, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            vec![
                ("bot".into(), "reviewer".into(), Some("s1".into())),
                ("agent".into(), "agent".into(), Some("from-env".into())),
                ("agent".into(), "agent".into(), None),
            ]
        );
    }

    #[test]
    fn over_limit_file_is_rejected_naming_limit() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let md = dir.path().join("big.md");
        std::fs::write(&md, vec![b'a'; 10 * 1024 * 1024 + 1]).unwrap();
        let out = base(&db).arg("submit").arg(&md).output().unwrap();
        assert_error(&out, Category::Invalid);
        assert!(String::from_utf8_lossy(&out.stderr).contains("10 MiB"));

        let mut child = base(&db)
            .args(["submit", "-", "--kind", "markdown", "--name", "b.md"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let w = std::thread::spawn(move || {
            let _ = stdin.write_all(&vec![b'a'; 10 * 1024 * 1024 + 1]);
        });
        let out = child.wait_with_output().unwrap();
        w.join().unwrap();
        assert_error(&out, Category::Invalid);
    }

    #[test]
    fn identical_content_shares_one_blob() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let md = dir.path().join("a.md");
        std::fs::write(&md, "same").unwrap();
        for _ in 0..2 {
            assert_eq!(
                base(&db)
                    .arg("submit")
                    .arg(&md)
                    .output()
                    .unwrap()
                    .status
                    .code(),
                Some(0)
            );
        }
        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))
            .unwrap();
        let a: i64 = conn
            .query_row("SELECT COUNT(*) FROM artifacts", [], |r| r.get(0))
            .unwrap();
        assert_eq!((n, a), (1, 2));
    }

    #[test]
    fn unsupported_kind_and_unknown_extension_exit_four() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let t = dir.path().join("a.txt");
        std::fs::write(&t, "x").unwrap();
        let out = base(&db).arg("submit").arg(&t).output().unwrap();
        assert_error(&out, Category::Invalid);
    }

    fn submit_md(db: &std::path::Path, dir: &std::path::Path, text: &str) -> String {
        let md = dir.join("a.md");
        std::fs::write(&md, text).unwrap();
        let o = base(db).arg("submit").arg(&md).output().unwrap();
        json(&o.stdout)["id"].as_str().unwrap().to_string()
    }

    fn edit_with(
        db: &std::path::Path,
        dir: &std::path::Path,
        id: &str,
        text: &str,
        extra: &[&str],
    ) -> std::process::Output {
        let f = dir.join("edit-input.md");
        std::fs::write(&f, text).unwrap();
        base(db)
            .args(extra)
            .args(["edit", id])
            .arg(&f)
            .output()
            .unwrap()
    }

    #[test]
    fn edit_appends_revision_and_keeps_earlier() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit_md(&db, dir.path(), "one");
        let o = edit_with(&db, dir.path(), &id, "two", &[]);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert_eq!(json(&o.stdout)["ref"], format!("{id}@2"));
        let get = |t: &str| base(&db).args(["get", t]).output().unwrap();
        assert_eq!(get(&format!("{id}@1")).stdout, b"one");
        assert_eq!(get(&format!("{id}@2")).stdout, b"two");
        assert_eq!(get(&id).stdout, b"two");
        let out = get(&format!("{id}@3"));
        assert_error(&out, Category::NotFound);
    }

    #[test]
    fn stale_base_exits_six_naming_latest_and_author() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit_md(&db, dir.path(), "one");
        let o = edit_with(&db, dir.path(), &id, "two", &["--author", "alice"]);
        assert_eq!(o.status.code(), Some(0));
        let o = {
            let f = dir.path().join("edit-input.md");
            std::fs::write(&f, "three").unwrap();
            base(&db)
                .args(["edit", &id, "--base", "1"])
                .arg(&f)
                .output()
                .unwrap()
        };
        assert_error(&o, Category::Conflict);
        let v = json(&o.stderr);
        let m = v["error"]["message"].as_str().unwrap();
        assert!(
            m.contains("latest_revision is 2") && m.contains("alice"),
            "{m}"
        );
        let f = dir.path().join("edit-input.md");
        let o = base(&db)
            .args(["edit", &id, "--base", "2"])
            .arg(&f)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0));
    }

    #[test]
    fn unchanged_edit_shares_blob() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit_md(&db, dir.path(), "same");
        assert_eq!(
            edit_with(&db, dir.path(), &id, "same", &[]).status.code(),
            Some(0)
        );
        let conn = rusqlite::Connection::open(&db).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))
            .unwrap();
        let r: i64 = conn
            .query_row("SELECT COUNT(*) FROM revisions", [], |r| r.get(0))
            .unwrap();
        assert_eq!((n, r), (1, 2));
    }

    #[test]
    fn concurrent_edits_get_consecutive_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit_md(&db, dir.path(), "zero");
        let n = 8;
        let children: Vec<_> = (0..n)
            .map(|i| {
                let f = dir.path().join(format!("c{i}.md"));
                std::fs::write(&f, format!("content {i}")).unwrap();
                base(&db)
                    .args(["edit", &id])
                    .arg(&f)
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let mut revs: Vec<i64> = children
            .into_iter()
            .map(|c| {
                let o = c.wait_with_output().unwrap();
                assert_eq!(
                    o.status.code(),
                    Some(0),
                    "{}",
                    String::from_utf8_lossy(&o.stderr)
                );
                json(&o.stdout)["revision"].as_i64().unwrap()
            })
            .collect();
        revs.sort();
        assert_eq!(revs, (2..=n as i64 + 1).collect::<Vec<_>>());
    }

    #[test]
    fn edit_unknown_or_deleted_artifact_exits_three() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit_md(&db, dir.path(), "one");
        let out = edit_with(&db, dir.path(), "nope", "x", &[]);
        assert_error(&out, Category::NotFound);
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        conn.execute("DELETE FROM artifacts WHERE id = ?1", [&id])
            .unwrap();
        drop(conn);
        let out = edit_with(&db, dir.path(), &id, "x", &[]);
        assert_error(&out, Category::NotFound);
    }

    #[test]
    fn edit_rejects_revision_suffix_and_oversize() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit_md(&db, dir.path(), "one");
        let out = edit_with(&db, dir.path(), &format!("{id}@1"), "x", &[]);
        assert_error(&out, Category::Usage);
        let big = "a".repeat(10 * 1024 * 1024 + 1);
        let o = edit_with(&db, dir.path(), &id, &big, &[]);
        assert_error(&o, Category::Invalid);
        assert!(String::from_utf8_lossy(&o.stderr).contains("10 MiB"));
    }

    #[test]
    fn submit_stdin_without_name_is_usage_error() {
        let dir = tempfile::tempdir().unwrap();
        let o = base(&dir.path().join("c.db"))
            .args(["submit", "-", "--kind", "markdown"])
            .output()
            .unwrap();
        assert_error(&o, Category::Usage);
        assert!(String::from_utf8_lossy(&o.stderr).contains("--name"));
    }

    #[test]
    fn submit_missing_file_reports_read_error_not_no_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let o = base(&dir.path().join("c.db"))
            .current_dir(dir.path())
            .args(["submit", "missing.md"])
            .output()
            .unwrap();
        assert_ne!(o.status.code(), Some(0));
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!err.contains("no file name"), "{err}");
        assert!(err.contains("missing.md"), "{err}");
    }

    #[test]
    fn format_flag_rejected_for_non_diagram_kinds() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "# hi\n").unwrap();
        std::fs::write(dir.path().join("logo.png"), b"x").unwrap();
        let db = dir.path().join("c.db");
        for args in [
            vec!["submit", "notes.md", "--format", "mermaid"],
            vec!["submit", "logo.png", "--format", "svg"],
            vec![
                "submit", "notes.md", "--kind", "markdown", "--format", "svg",
            ],
        ] {
            let o = base(&db)
                .current_dir(dir.path())
                .args(&args)
                .output()
                .unwrap();
            assert_error(&o, Category::Invalid);
            assert!(String::from_utf8_lossy(&o.stderr).contains("--format applies only"));
        }
        let o = base(&db)
            .current_dir(dir.path())
            .args(["list"])
            .output()
            .unwrap();
        assert_eq!(
            json(&o.stdout)["artifacts"].as_array().map(|a| a.len()),
            Some(0)
        );
    }

    #[test]
    #[cfg(not(cairn_pele_stub))]
    fn format_flag_still_submits_diagrams() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("x.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        )
        .unwrap();
        std::fs::write(dir.path().join("x.mmd"), "graph TD; A-->B").unwrap();
        let db = dir.path().join("c.db");
        for args in [
            ["submit", "x.svg", "--format", "svg"],
            ["submit", "x.mmd", "--format", "mermaid"],
        ] {
            let o = base(&db)
                .current_dir(dir.path())
                .args(args)
                .output()
                .unwrap();
            assert_eq!(
                o.status.code(),
                Some(0),
                "{args:?} {}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
    }

    #[test]
    fn submit_dot_names_artifact_after_directory() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("mysite");
        std::fs::create_dir(&site).unwrap();
        std::fs::write(site.join("index.html"), "<p>hi</p>").unwrap();
        let db = dir.path().join("c.db");
        let o = base(&db)
            .current_dir(&site)
            .args(["submit", "."])
            .output()
            .unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        let l = base(&db).arg("list").output().unwrap();
        assert!(String::from_utf8_lossy(&l.stdout).contains("\"name\":\"mysite\""));
    }
}

mod list_delete {
    use super::{Category, assert_error, cairn};

    fn base(db: &std::path::Path) -> std::process::Command {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        // Not inside any repo, so detection finds no scope.
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db);
        c
    }

    fn json(b: &[u8]) -> serde_json::Value {
        serde_json::from_slice(b).unwrap()
    }

    fn submit(
        db: &std::path::Path,
        dir: &std::path::Path,
        name: &str,
        text: &[u8],
        extra: &[&str],
    ) -> String {
        let f = dir.join(name);
        std::fs::write(&f, text).unwrap();
        let o = base(db).args(extra).arg("submit").arg(&f).output().unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        json(&o.stdout)["id"].as_str().unwrap().to_string()
    }

    fn edit(
        db: &std::path::Path,
        dir: &std::path::Path,
        id: &str,
        text: &str,
    ) -> std::process::Output {
        let f = dir.join("edit-input.md");
        std::fs::write(&f, text).unwrap();
        base(db).args(["edit", id]).arg(&f).output().unwrap()
    }

    #[test]
    fn unusable_database_path_is_a_storage_error_with_exit_8() {
        let dir = tempfile::tempdir().unwrap();
        // A regular file where a directory is needed fails for root too.
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "x").unwrap();
        let o = base(&blocker.join("y.db"))
            .args(["list", "--json"])
            .output()
            .unwrap();
        assert_error(&o, Category::Storage);
    }

    fn list(db: &std::path::Path, args: &[&str]) -> Vec<serde_json::Value> {
        let o = base(db).args(["list"]).args(args).output().unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        json(&o.stdout)["artifacts"].as_array().unwrap().clone()
    }

    fn ids(rows: &[serde_json::Value]) -> Vec<String> {
        rows.iter()
            .map(|r| r["id"].as_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn newest_activity_first_with_full_row_shape() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "a.md", b"aaa", &["--author", "bot"]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = submit(&db, dir.path(), "b.md", b"bb", &[]);
        assert_eq!(ids(&list(&db, &[])), vec![b.clone(), a.clone()]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(edit(&db, dir.path(), &a, "aaaa").status.code(), Some(0));
        let rows = list(&db, &[]);
        assert_eq!(ids(&rows), vec![a.clone(), b]);
        let r = &rows[0];
        assert_eq!(r["kind"], "markdown");
        assert_eq!(r["name"], "a.md");
        assert_eq!(r["latest_revision"], 2);
        assert_eq!(r["open_threads"], 0);
        assert_eq!(r["author"], "agent");
        assert_eq!(r["bytes"], 3 + 4);
        assert!(r["updated_at"].as_str().unwrap().ends_with('Z'));
        assert!(r["project"].is_null());
        assert!(r["worktree"].is_null());
        assert_eq!(list(&db, &["--limit", "1"]).len(), 1);
        let o = base(&db).args(["list", "--limit", "0"]).output().unwrap();
        assert_error(&o, Category::Usage);
    }

    #[test]
    fn filters_kind_session_mine_open() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(
            &db,
            dir.path(),
            "a.md",
            b"a",
            &["--session", "s1", "--author", "bot"],
        );
        let b = submit(
            &db,
            dir.path(),
            "b.md",
            b"b",
            &["--session", "s2", "--author", "other"],
        );
        assert_eq!(list(&db, &["--kind", "html"]).len(), 0);
        assert_eq!(list(&db, &["--kind", "markdown"]).len(), 2);
        let o = base(&db)
            .args(["--session", "s1", "list"])
            .output()
            .unwrap();
        assert_eq!(
            ids(json(&o.stdout)["artifacts"].as_array().unwrap()),
            vec![a.clone()]
        );
        // --mine with a session
        let o = base(&db)
            .args(["--session", "s2", "list", "--mine"])
            .output()
            .unwrap();
        assert_eq!(
            ids(json(&o.stdout)["artifacts"].as_array().unwrap()),
            vec![b]
        );
        // --mine without a session falls back to the author
        let o = base(&db)
            .args(["--author", "bot", "list", "--mine"])
            .output()
            .unwrap();
        assert_eq!(
            ids(json(&o.stdout)["artifacts"].as_array().unwrap()),
            vec![a]
        );
        // the fallback env session does not filter by itself
        let o = base(&db)
            .env("CLAUDE_CODE_SESSION_ID", "zzz")
            .arg("list")
            .output()
            .unwrap();
        assert_eq!(json(&o.stdout)["artifacts"].as_array().unwrap().len(), 2);
        // --open needs a Thread; none exist here
        assert_eq!(list(&db, &["--open"]).len(), 0);
    }

    #[test]
    fn session_and_mine_match_latest_revision_author() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit(
            &db,
            dir.path(),
            "a.md",
            b"one",
            &["--session", "s1", "--author", "A"],
        );
        let f = dir.path().join("e.md");
        std::fs::write(&f, "two").unwrap();
        let o = base(&db)
            .args(["--session", "s2", "--author", "B", "edit", &id])
            .arg(&f)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0));
        let ids_for = |args: &[&str]| {
            let o = base(&db).args(args).output().unwrap();
            ids(json(&o.stdout)["artifacts"].as_array().unwrap())
        };
        assert_eq!(
            ids_for(&["--session", "s2", "list", "--mine"]),
            vec![id.clone()]
        );
        assert_eq!(ids_for(&["--session", "s2", "list"]), vec![id.clone()]);
        assert_eq!(
            ids_for(&["--author", "B", "list", "--mine"]),
            vec![id.clone()]
        );
        assert!(ids_for(&["--session", "s1", "list", "--mine"]).is_empty());
        assert!(ids_for(&["--author", "A", "list", "--mine"]).is_empty());
        let rows = list(&db, &[]);
        assert_eq!(rows[0]["author"], "B");
    }

    #[test]
    fn older_than_filters_on_updated_at() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let old = submit(&db, dir.path(), "a.md", b"a", &[]);
        let new = submit(&db, dir.path(), "b.md", b"b", &[]);
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "UPDATE artifacts SET updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now','-40 days') WHERE id = ?1",
            [&old],
        )
        .unwrap();
        drop(conn);
        assert_eq!(ids(&list(&db, &["--older-than", "30d"])), vec![old.clone()]);
        assert_eq!(list(&db, &["--older-than", "50d"]).len(), 0);
        assert_eq!(list(&db, &["--older-than", "1h"]).len(), 1);
        assert!(!ids(&list(&db, &["--older-than", "30d"])).contains(&new));
        for bad in ["30", "d", "5y", "-1d"] {
            let o = base(&db)
                .args(["list", "--older-than", bad])
                .output()
                .unwrap();
            assert_error(&o, Category::Usage);
        }
    }

    #[test]
    fn text_table_has_headers_and_dashes() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        submit(&db, dir.path(), "a.md", b"a", &[]);
        let o = base(&db).args(["list", "--text"]).output().unwrap();
        assert_eq!(o.status.code(), Some(0));
        let s = String::from_utf8(o.stdout).unwrap();
        let mut lines = s.lines();
        let h = lines.next().unwrap();
        assert!(h.starts_with("ID") && h.contains("KIND") && h.contains("WORKTREE"));
        assert!(lines.next().unwrap().contains("a.md"));
    }

    #[test]
    fn delete_without_yes_exits_two_and_keeps_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "a.md", b"a", &[]);
        let out = base(&db).args(["delete", &a]).output().unwrap();
        assert_error(&out, Category::Usage);
        assert_eq!(
            base(&db).args(["get", &a]).output().unwrap().status.code(),
            Some(0)
        );
        let out = base(&db).args(["delete", "--yes"]).output().unwrap();
        assert_error(&out, Category::Usage);
    }

    #[test]
    fn delete_is_atomic_and_unknown_id_exits_three() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "a.md", b"a", &[]);
        let b = submit(&db, dir.path(), "b.md", b"b", &[]);
        let o = base(&db)
            .args(["delete", &a, &b, "missing", "--yes"])
            .output()
            .unwrap();
        assert_error(&o, Category::NotFound);
        assert_eq!(list(&db, &[]).len(), 2);
        let o = base(&db)
            .args(["delete", &a, &b, &a, "--yes"])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0));
        assert_eq!(json(&o.stdout)["deleted"], serde_json::json!([a, b]));
        assert_eq!(list(&db, &[]).len(), 0);
        let out = base(&db).args(["get", &a]).output().unwrap();
        assert_error(&out, Category::NotFound);
    }

    #[test]
    fn write_to_deleted_artifact_exits_three() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "a.md", b"a", &[]);
        assert_eq!(
            base(&db)
                .args(["delete", &a, "--yes"])
                .output()
                .unwrap()
                .status
                .code(),
            Some(0)
        );
        let out = edit(&db, dir.path(), &a, "x");
        assert_error(&out, Category::NotFound);
    }

    fn blob_count(db: &std::path::Path) -> i64 {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn shared_blobs_survive_and_orphans_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "a.md", b"same", &[]);
        let b = submit(&db, dir.path(), "b.md", b"same", &[]);
        assert_eq!(blob_count(&db), 1);
        base(&db).args(["delete", &a, "--yes"]).output().unwrap();
        assert_eq!(blob_count(&db), 1);
        assert_eq!(
            base(&db).args(["get", &b]).output().unwrap().stdout,
            b"same"
        );
        base(&db).args(["delete", &b, "--yes"]).output().unwrap();
        assert_eq!(blob_count(&db), 0);
    }

    #[test]
    fn delete_shrinks_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "big.md", &vec![b'x'; 1024 * 1024], &[]);
        let size = |db: &std::path::Path| {
            let conn = rusqlite::Connection::open(db).unwrap();
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
                .unwrap();
            std::fs::metadata(db).unwrap().len()
        };
        let before = size(&db);
        assert!(before > 1024 * 1024);
        base(&db).args(["delete", &a, "--yes"]).output().unwrap();
        let after = size(&db);
        assert!(after < before / 2, "{before} -> {after}");
    }
}

mod sections {
    use super::{Category, assert_error, cairn};
    use std::io::Write;
    use std::process::Stdio;

    fn base(db: &std::path::Path) -> std::process::Command {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        // Not inside any repo, so detection finds no scope.
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db);
        c
    }

    fn json(b: &[u8]) -> serde_json::Value {
        serde_json::from_slice(b).unwrap()
    }

    fn submit(
        db: &std::path::Path,
        dir: &std::path::Path,
        name: &str,
        text: &[u8],
        _extra: &[&str],
    ) -> String {
        let f = dir.join(name);
        std::fs::write(&f, text).unwrap();
        let o = base(db).arg("submit").arg(&f).output().unwrap();
        json(&o.stdout)["id"].as_str().unwrap().to_string()
    }

    const SECTIONED: &str = "---\ntitle: t\n---\n\npre\n\n# Top\n\nintro\n\n## Notes\n\none\n\n> ## Quoted\n\n## Other\n\no\n\n# Notes\n\ntwo\n";

    fn run(db: &std::path::Path, args: &[&str]) -> std::process::Output {
        base(db).args(args).output().unwrap()
    }

    fn rejected(out: &std::process::Output) -> String {
        assert_error(out, Category::Invalid);
        json(&out.stderr)["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    #[test]
    fn outline_lists_paths_and_sizes_without_ids() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "d.md", SECTIONED.as_bytes(), &[]);
        let out = run(&db, &["outline", &a]);
        assert_eq!(out.status.code(), Some(0));
        let v = json(&out.stdout);
        let paths: Vec<&str> = v["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["Top", "Top > Notes", "Top > Other", "Notes#2"]);
        let e = &v["sections"][1];
        assert_eq!(e["level"], 2);
        assert_eq!(e["bytes"], "## Notes\n\none\n\n> ## Quoted\n\n".len());
        assert!(!String::from_utf8_lossy(&out.stdout).contains("\"id\""));
    }

    #[test]
    fn get_section_suffix_occurrence_and_revision() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "d.md", SECTIONED.as_bytes(), &[]);
        let out = run(&db, &["get", &a, "--section", "Top > Other"]);
        assert_eq!(out.stdout, b"## Other\n\no\n\n");
        // Suffix "Notes" matches both; the error lists numbered candidates.
        let msg = rejected(&run(&db, &["get", &a, "--section", "Notes"]));
        assert!(
            msg.contains("Notes#1 = Top > Notes") && msg.contains("Notes#2 = Notes"),
            "{msg}"
        );
        // The printed form of the top-level one.
        let out = run(&db, &["get", &a, "--section", "Notes#2"]);
        assert_eq!(out.stdout, b"# Notes\n\ntwo\n");
        // Missing path.
        rejected(&run(&db, &["get", &a, "--section", "Nope"]));
        // From a given Revision.
        let new = "# Top\n\nchanged\n";
        let f = dir.path().join("n.md");
        std::fs::write(&f, new).unwrap();
        run(&db, &["edit", &a, f.to_str().unwrap()]);
        let out = run(&db, &["get", &format!("{a}@1"), "--section", "Top > Other"]);
        assert_eq!(out.stdout, b"## Other\n\no\n\n");
        rejected(&run(&db, &["get", &format!("{a}@2"), "--section", "Other"]));
    }

    fn edit_section(db: &std::path::Path, args: &[&str], body: &str) -> std::process::Output {
        let mut child = base(db)
            .args(["edit"])
            .args(args)
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    #[test]
    fn edit_section_splices_into_a_new_revision() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "d.md", SECTIONED.as_bytes(), &[]);
        let out = edit_section(&db, &[&a, "--section", "Top"], "# Top v2\n\nnew\n\n");
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(json(&out.stdout)["revision"], 2);
        let r2 = run(&db, &["get", &format!("{a}@2")]).stdout;
        let want = SECTIONED.replace(
            "# Top\n\nintro\n\n## Notes\n\none\n\n> ## Quoted\n\n## Other\n\no\n\n",
            "# Top v2\n\nnew\n\n",
        );
        assert_eq!(String::from_utf8(r2).unwrap(), want);
        assert_eq!(
            run(&db, &["get", &format!("{a}@1")]).stdout,
            SECTIONED.as_bytes()
        );
        // The path no longer matches in the latest Revision.
        rejected(&edit_section(&db, &[&a, "--section", "Top"], "# Top\n"));
        // Replacement must start with a heading.
        rejected(&edit_section(
            &db,
            &[&a, "--section", "Top v2"],
            "no heading\n",
        ));
        // Stale base still conflicts.
        let out = edit_section(&db, &[&a, "--section", "Top v2", "--base", "1"], "# X\n");
        assert_error(&out, Category::Conflict);
        let out = edit_section(&db, &[&a, "--section", "Top v2", "--base", "2"], "# X\n");
        assert_eq!(out.status.code(), Some(0));
    }

    #[test]
    fn sections_on_non_markdown_exit_four() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let a = submit(&db, dir.path(), "d.md", SECTIONED.as_bytes(), &[]);
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute("UPDATE artifacts SET kind = 'diagram' WHERE id = ?1", [&a])
            .unwrap();
        rejected(&run(&db, &["outline", &a]));
        rejected(&run(&db, &["get", &a, "--section", "Top"]));
        rejected(&edit_section(&db, &[&a, "--section", "Top"], "# Top\n"));
        assert_eq!(run(&db, &["get", &a]).status.code(), Some(0));
    }

    #[test]
    fn edit_section_on_crlf_document_keeps_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let doc = "# A\r\n\r\nx\r\n\r\n# B\r\n\r\ny\r\n";
        let a = submit(&db, dir.path(), "d.md", doc.as_bytes(), &[]);
        edit_section(&db, &[&a, "--section", "A"], "# A\nnew\n");
        let out = run(&db, &["get", &a]).stdout;
        assert_eq!(out, b"# A\r\nnew\r\n# B\r\n\r\ny\r\n");
    }
}

mod comments {
    use super::{Category, Status, assert_error, assert_status, cairn};

    const DOC: &str = "# A\n\nalpha\n\n## B\n\nbeta\ngamma\n\n# C\n\ndelta\n";

    fn base(db: &std::path::Path) -> std::process::Command {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        // Not inside any repo, so detection finds no scope.
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db);
        c
    }

    fn run(db: &std::path::Path, args: &[&str]) -> std::process::Output {
        base(db).args(args).output().unwrap()
    }

    fn ok(db: &std::path::Path, args: &[&str]) -> serde_json::Value {
        let o = run(db, args);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout).unwrap()
    }

    fn submit(db: &std::path::Path, dir: &std::path::Path, text: &str) -> String {
        let f = dir.join(format!("d{}.md", text.len()));
        std::fs::write(&f, text).unwrap();
        let o = base(db).arg("submit").arg(&f).output().unwrap();
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v["id"].as_str().unwrap().to_string()
    }

    fn edit(db: &std::path::Path, dir: &std::path::Path, id: &str, text: &str) {
        let f = dir.join("e.md");
        std::fs::write(&f, text).unwrap();
        let o = base(db).args(["edit", id]).arg(&f).output().unwrap();
        assert_eq!(o.status.code(), Some(0));
    }

    fn setup() -> (tempfile::TempDir, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = submit(&db, dir.path(), DOC);
        (dir, db, id)
    }

    #[test]
    fn lines_store_quote_and_section_stores_path() {
        let (_d, db, id) = setup();
        let v = ok(&db, &["comment", "add", &id, "hm", "--lines", "7-8"]);
        assert_eq!(v["locator"]["quoted_text"], "beta\ngamma");
        assert_eq!(v["locator"]["line_start"], 7);
        let v = ok(&db, &["comment", "add", &id, "sec", "--section", "A > B"]);
        assert_eq!(v["locator"]["section_path"], "A > B");
        assert_eq!(v["locator"]["quoted_text"], "## B");
        assert_eq!(v["stale"], false);
        // bad ranges
        for r in ["0-2", "3-99", "5-2", "x"] {
            let out = run(&db, &["comment", "add", &id, "x", "--lines", r]);
            assert_error(&out, Category::Usage);
        }
        let out = run(&db, &["comment", "add", &id, "x", "--section", "Nope"]);
        assert_error(&out, Category::Invalid);
        // mixed locators are rejected
        let out = run(
            &db,
            &[
                "comment",
                "add",
                &id,
                "x",
                "--section",
                "A > B",
                "--lines",
                "7-8",
            ],
        );
        assert_error(&out, Category::Usage);
        let out = run(&db, &["comment", "add", "nope", "x"]);
        assert_error(&out, Category::NotFound);
        let out = run(&db, &["comment", "add", &id, ""]);
        assert_error(&out, Category::Usage);
    }

    #[test]
    fn section_resolves_against_the_comments_own_revision() {
        let (d, db, id) = setup();
        edit(&db, d.path(), &id, &DOC.replace("## B", "## Renamed"));
        let target = format!("{id}@1");
        let v = ok(
            &db,
            &["comment", "add", &target, "old", "--section", "A > B"],
        );
        assert_eq!(v["locator"]["section_path"], "A > B");
        assert_eq!(v["stale"], true);
        let out = run(&db, &["comment", "add", &id, "new", "--section", "A > B"]);
        assert_error(&out, Category::Invalid);
    }

    #[test]
    fn non_text_kind_rejects_lines() {
        let (_d, db, id) = setup();
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute("UPDATE artifacts SET kind = 'html' WHERE id = ?1", [&id])
            .unwrap();
        let out = run(&db, &["comment", "add", &id, "x", "--lines", "1"]);
        assert_error(&out, Category::Invalid);
        // a whole-Revision comment is fine
        ok(&db, &["comment", "add", &id, "whole"]);
    }

    #[test]
    fn reply_stays_on_thread_revision_and_rejects_locators() {
        let (d, db, id) = setup();
        let root = ok(&db, &["comment", "add", &id, "root", "--lines", "1"]);
        let rid = root["id"].as_i64().unwrap().to_string();
        edit(&db, d.path(), &id, "# new\n");
        edit(&db, d.path(), &id, "# newer\n");
        let r = ok(
            &db,
            &[
                "--role", "reviewer", "comment", "add", &id, "re", "--reply", &rid,
            ],
        );
        assert_eq!(r["revision"], 1);
        assert_eq!(r["latest_revision"], 3);
        assert_eq!(r["thread_id"], root["id"]);
        let rep = r["id"].as_i64().unwrap().to_string();
        let out = run(
            &db,
            &["comment", "add", &id, "x", "--reply", &rid, "--lines", "1"],
        );
        assert_error(&out, Category::Usage);
        let out = run(
            &db,
            &[
                "comment",
                "add",
                &id,
                "x",
                "--reply",
                &rid,
                "--section",
                "A",
            ],
        );
        assert_error(&out, Category::Usage);
        let out = run(&db, &["comment", "add", &id, "x", "--reply", &rep]);
        assert_error(&out, Category::Usage);
        let out = run(&db, &["comment", "add", &id, "x", "--reply", "9999"]);
        assert_error(&out, Category::NotFound);
        let t = ok(&db, &["comment", "list", &id]);
        assert_eq!(t["threads"][0]["replies"].as_array().unwrap().len(), 1);
        assert_eq!(t["threads"][0]["replies"][0]["role"], "reviewer");
    }

    #[test]
    fn resolve_reopen_either_role_and_not_replies() {
        let (_d, db, id) = setup();
        let root = ok(&db, &["comment", "add", &id, "root"]);
        let rid = root["id"].as_i64().unwrap().to_string();
        let rep = ok(&db, &["comment", "add", &id, "r", "--reply", &rid]);
        let v = ok(&db, &["--role", "reviewer", "comment", "resolve", &rid]);
        assert_eq!(v["thread"]["status"], "resolved");
        assert!(v["highest_comment_id"].as_i64().unwrap() >= 2);
        assert_eq!(
            ok(&db, &["comment", "list"])["threads"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let v = ok(&db, &["--role", "agent", "comment", "reopen", &rid]);
        assert_eq!(v["thread"]["status"], "open");
        ok(&db, &["--role", "agent", "comment", "resolve", &rid]);
        ok(&db, &["comment", "resolve", &rid]);
        let rep_id = rep["id"].as_i64().unwrap().to_string();
        let out = run(&db, &["comment", "resolve", &rep_id]);
        assert_error(&out, Category::Usage);
        let out = run(&db, &["comment", "reopen", "999"]);
        assert_error(&out, Category::NotFound);
    }

    #[test]
    fn list_json_envelope_key_is_artifacts_not_items() {
        let (_d, db, id) = setup();
        let v = ok(&db, &["list"]);
        assert!(
            v.get("items").is_none(),
            "CLI list must not use the API key"
        );
        assert_eq!(v["artifacts"][0]["id"], id);
    }

    #[test]
    fn list_defaults_all_since_and_scoping() {
        let (d, db, id) = setup();
        let c1 = ok(&db, &["comment", "add", &id, "one"]);
        edit(&db, d.path(), &id, "# new\n");
        let c2 = ok(&db, &["comment", "add", &id, "two"]);
        let id1 = c1["id"].as_i64().unwrap();
        let id2 = c2["id"].as_i64().unwrap();
        // stale open thread is included by default
        let v = ok(&db, &["comment", "list"]);
        let ts = v["threads"].as_array().unwrap();
        assert_eq!(ts.len(), 2);
        assert_eq!(ts[0]["stale"], true);
        assert_eq!(ts[1]["stale"], false);
        assert_eq!(v["highest_comment_id"], id2);
        ok(&db, &["comment", "resolve", &id1.to_string()]);
        assert_eq!(
            ok(&db, &["comment", "list"])["threads"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            ok(&db, &["comment", "list", "--all"])["threads"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // --since
        let v = ok(
            &db,
            &["comment", "list", "--all", "--since", &id1.to_string()],
        );
        assert_eq!(v["threads"].as_array().unwrap().len(), 1);
        assert_eq!(v["threads"][0]["id"], id2);
        let v = ok(&db, &["comment", "list", "--since", &id2.to_string()]);
        assert_eq!(v["threads"].as_array().unwrap().len(), 0);
        assert_eq!(v["highest_comment_id"], id2);
        // a new reply surfaces its (open) Thread, whole
        ok(
            &db,
            &["comment", "add", &id, "re", "--reply", &id2.to_string()],
        );
        let v = ok(&db, &["comment", "list", "--since", &id2.to_string()]);
        assert_eq!(v["threads"][0]["replies"].as_array().unwrap().len(), 1);
        // explicit id scoping and unknown id
        let other = submit(&db, d.path(), "# other\n");
        assert_eq!(
            ok(&db, &["comment", "list", &other])["threads"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            ok(&db, &["comment", "list", &id])["threads"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let out = run(&db, &["comment", "list", "nope"]);
        assert_error(&out, Category::NotFound);
        let out = run(&db, &["comment", "list", &format!("{id}@1")]);
        assert_error(&out, Category::Usage);
        // session scoping: latest Revision's session
        assert_eq!(
            ok(&db, &["--session", "s9", "comment", "list"])["threads"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        let f = d.path().join("s.md");
        std::fs::write(&f, "# s\n").unwrap();
        base(&db)
            .args(["--session", "s9", "edit", &id])
            .arg(&f)
            .output()
            .unwrap();
        assert_eq!(
            ok(&db, &["--session", "s9", "comment", "list"])["threads"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // another Session editing does not hide the Thread from s9
        base(&db)
            .args(["--session", "s8", "edit", &id])
            .arg(&f)
            .output()
            .unwrap();
        assert_eq!(
            ok(&db, &["--session", "s9", "comment", "list"])["threads"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // the env fallback session does not filter
        let o = base(&db)
            .env("CLAUDE_CODE_SESSION_ID", "zzz")
            .args(["comment", "list"])
            .output()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()["threads"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        // --text renders
        let o = run(&db, &["comment", "list", "--text"]);
        assert!(String::from_utf8_lossy(&o.stdout).contains("highest_comment_id"));
    }

    #[test]
    fn highest_comment_id_is_monotonic_across_artifacts_and_deletes() {
        let (d, db, a) = setup();
        let b = submit(&db, d.path(), "# b\n");
        assert_eq!(ok(&db, &["comment", "list"])["highest_comment_id"], 0);
        assert_eq!(
            ok(&db, &["comment", "add", &a, "x"])["highest_comment_id"],
            1
        );
        assert_eq!(
            ok(&db, &["comment", "add", &b, "y"])["highest_comment_id"],
            2
        );
        ok(&db, &["delete", &b, "--yes"]);
        assert_eq!(ok(&db, &["comment", "list"])["highest_comment_id"], 2);
        let v = ok(&db, &["comment", "add", &a, "z"]);
        assert_eq!(v["id"], 3);
        assert_eq!(v["highest_comment_id"], 3);
    }

    #[test]
    fn list_open_thread_counts_and_delete_cascade() {
        let (_d, db, id) = setup();
        let t1 = ok(&db, &["comment", "add", &id, "one"]);
        ok(&db, &["comment", "add", &id, "two"]);
        ok(
            &db,
            &[
                "comment",
                "add",
                &id,
                "re",
                "--reply",
                &t1["id"].to_string(),
            ],
        );
        let rows = ok(&db, &["list"]);
        assert_eq!(rows["artifacts"][0]["open_threads"], 2);
        ok(&db, &["comment", "resolve", &t1["id"].to_string()]);
        assert_eq!(ok(&db, &["list"])["artifacts"][0]["open_threads"], 1);
        assert_eq!(
            ok(&db, &["list", "--open"])["artifacts"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        ok(&db, &["comment", "resolve", "2"]);
        assert_eq!(
            ok(&db, &["list", "--open"])["artifacts"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        ok(&db, &["delete", &id, "--yes"]);
        let n: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM comments", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn body_from_stdin() {
        use std::io::Write;
        use std::process::Stdio;
        let (_d, db, id) = setup();
        let mut c = base(&db)
            .args(["comment", "add", &id, "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin.take().unwrap().write_all(b"from stdin").unwrap();
        assert_eq!(c.wait_with_output().unwrap().status.code(), Some(0));
        assert_eq!(
            ok(&db, &["comment", "list"])["threads"][0]["body"],
            "from stdin"
        );
    }

    /// Pipe `input` to `comment add <id> <args>` and return (exit, stderr).
    fn add_piped(
        db: &std::path::Path,
        id: &str,
        args: &[&str],
        input: &[u8],
    ) -> (Option<i32>, String) {
        use std::io::Write;
        use std::process::Stdio;
        let mut c = base(db)
            .args(["comment", "add", id])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A refused read may close the pipe early.
        let _ = c.stdin.take().unwrap().write_all(input);
        let o = c.wait_with_output().unwrap();
        (
            o.status.code(),
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    }

    #[test]
    fn body_file_stores_the_file_text() {
        let (d, db, id) = setup();
        let f = d.path().join("body.txt");
        std::fs::write(&f, "from a file\n").unwrap();
        let (code, err) = add_piped(&db, &id, &["--body-file", f.to_str().unwrap()], b"");
        assert_eq!(code, Some(0), "{err}");
        assert_eq!(
            ok(&db, &["comment", "list"])["threads"][0]["body"],
            "from a file"
        );
    }

    fn highest(db: &std::path::Path) -> i64 {
        ok(db, &["comment", "list"])["highest_comment_id"]
            .as_i64()
            .unwrap()
    }

    #[test]
    fn wait_returns_when_a_comment_arrives_from_another_process() {
        use std::process::Stdio;
        let (_d, db, id) = setup();
        let start = std::time::Instant::now();
        let child = base(&db)
            .args(["comment", "list", &id, "--wait", "--timeout", "20"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        ok(
            &db,
            &["--role", "reviewer", "comment", "add", &id, "new one"],
        );
        let o = child.wait_with_output().unwrap();
        assert_eq!(o.status.code(), Some(0));
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["threads"][0]["body"], "new one");
    }

    #[test]
    fn wait_with_max_u64_timeout_does_not_panic() {
        use std::process::Stdio;
        let (_d, db, id) = setup();
        let child = base(&db)
            .args([
                "comment",
                "list",
                &id,
                "--wait",
                "--timeout",
                "18446744073709551615",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        ok(
            &db,
            &["--role", "reviewer", "comment", "add", &id, "new one"],
        );
        let o = child.wait_with_output().unwrap();
        assert_eq!(o.status.code(), Some(0));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["threads"][0]["body"], "new one");
    }

    #[test]
    fn wait_timeout_exits_five_with_empty_result() {
        let (_d, db, id) = setup();
        ok(&db, &["comment", "add", &id, "old"]);
        let before = highest(&db);
        let o = run(&db, &["comment", "list", "--wait", "--timeout", "1"]);
        assert_status(&o, Status::TimedOut);
        assert!(o.stderr.is_empty());
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["threads"].as_array().unwrap().len(), 0);
        assert_eq!(v["highest_comment_id"], before);
    }

    #[test]
    fn wait_with_satisfied_since_returns_at_once_and_unknown_artifact_is_3() {
        let (_d, db, id) = setup();
        ok(
            &db,
            &["--author", "someone-else", "comment", "add", &id, "a"],
        );
        let t = std::time::Instant::now();
        let o = run(&db, &["comment", "list", "--wait", "--since", "0"]);
        assert_eq!(o.status.code(), Some(0));
        assert!(t.elapsed() < std::time::Duration::from_secs(5));
        let out = run(
            &db,
            &["comment", "list", "nope", "--wait", "--timeout", "1"],
        );
        assert_error(&out, Category::NotFound);
        let out = run(&db, &["comment", "list", "--timeout", "1"]);
        assert_error(&out, Category::Usage);
    }

    #[test]
    fn wait_ignores_own_addresses_replies_but_wakes_on_others() {
        let (d, db, id) = setup();
        let a = ok(
            &db,
            &[
                "--author", "rev", "--role", "reviewer", "comment", "add", &id, "fix",
            ],
        )["id"]
            .as_i64()
            .unwrap();
        let since = highest(&db).to_string();
        let f = d.path().join("n.md");
        std::fs::write(&f, "# new\n").unwrap();
        let o = base(&db)
            .args(["--author", "bot", "edit", &id])
            .arg(&f)
            .args(["--addresses", &a.to_string()])
            .output()
            .unwrap();
        assert!(o.status.success());
        let wait = |author: &str| {
            run(
                &db,
                &[
                    "--author",
                    author,
                    "comment",
                    "list",
                    &id,
                    "--wait",
                    "--since",
                    &since,
                    "--timeout",
                    "1",
                ],
            )
        };
        let out = wait("bot");
        assert_status(&out, Status::TimedOut);
        // Someone else sees the reply as new.
        assert_eq!(wait("other").status.code(), Some(0));
        // A different author's later comment wakes the editor.
        ok(
            &db,
            &[
                "--author", "rev", "--role", "reviewer", "comment", "add", &id, "more",
            ],
        );
        assert_eq!(wait("bot").status.code(), Some(0));
    }

    fn thread_replies(db: &std::path::Path, id: &str) -> Vec<serde_json::Value> {
        ok(db, &["comment", "list", id, "--all"])["threads"]
            .as_array()
            .unwrap()
            .clone()
    }

    #[test]
    fn addresses_replies_in_each_thread_and_leaves_them_open() {
        let (d, db, id) = setup();
        let a = ok(&db, &["comment", "add", &id, "one"])["id"]
            .as_i64()
            .unwrap();
        let b = ok(&db, &["comment", "add", &id, "two", "--section", "A > B"])["id"]
            .as_i64()
            .unwrap();
        let f = d.path().join("n.md");
        std::fs::write(&f, "# new\n").unwrap();
        let list = format!("{a},{b},{a}");
        let o = base(&db)
            .args(["--author", "bot", "edit", &id])
            .arg(&f)
            .args(["--addresses", &list])
            .output()
            .unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        for t in thread_replies(&db, &id) {
            let r = t["replies"].as_array().unwrap();
            assert_eq!(r.len(), 1);
            assert_eq!(r[0]["body"], format!("addressed in {id}@2"));
            assert_eq!(r[0]["author"], "bot");
            assert_eq!(r[0]["role"], "agent");
            assert_eq!(t["status"], "open");
        }
        // with --section: the section was replaced, so use a fresh doc
        let (d2, db2, id2) = setup();
        let c = ok(&db2, &["comment", "add", &id2, "x"])["id"]
            .as_i64()
            .unwrap();
        let f2 = d2.path().join("s.md");
        std::fs::write(&f2, "## B\nnew body\n").unwrap();
        let o = base(&db2)
            .args(["edit", &id2, "--section", "A > B"])
            .arg(&f2)
            .args(["--addresses", &c.to_string()])
            .output()
            .unwrap();
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert_eq!(
            thread_replies(&db2, &id2)[0]["replies"][0]["body"],
            format!("addressed in {id2}@2")
        );
    }

    #[test]
    fn bad_addresses_create_no_revision() {
        let (d, db, id) = setup();
        let root = ok(&db, &["comment", "add", &id, "r"])["id"]
            .as_i64()
            .unwrap();
        let reply = ok(
            &db,
            &["comment", "add", &id, "re", "--reply", &root.to_string()],
        )["id"]
            .as_i64()
            .unwrap();
        let f = d.path().join("n.md");
        std::fs::write(&f, "# new\n").unwrap();
        // a comment of another Artifact in the same database
        let other = submit(&db, d.path(), "# another one\n");
        let foreign_here = ok(&db, &["comment", "add", &other, "f"])["id"]
            .as_i64()
            .unwrap();
        for (ids, category) in [
            (format!("{root},9999"), Category::NotFound),
            (reply.to_string(), Category::Usage),
            (foreign_here.to_string(), Category::Usage),
        ] {
            let o = base(&db)
                .args(["edit", &id])
                .arg(&f)
                .args(["--addresses", &ids])
                .output()
                .unwrap();
            assert_error(&o, category);
            let out = base(&db)
                .args(["get", &format!("{id}@2")])
                .output()
                .unwrap();
            assert_error(&out, Category::NotFound);
            assert!(
                thread_replies(&db, &id)[0]["replies"]
                    .as_array()
                    .unwrap()
                    .len()
                    == 1
            );
        }
    }
}

mod scoping {
    use super::{Category, assert_error, cairn};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "protocol.file.allow=always",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// A temp dir with a canonical path (rev-parse reports canonical paths).
    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().canonicalize().unwrap();
        (d, p)
    }

    /// A repo with one commit at `<parent>/<name>`.
    fn repo(parent: &Path, name: &str) -> PathBuf {
        let p = parent.join(name);
        std::fs::create_dir_all(&p).unwrap();
        git(&p, &["init", "-q"]);
        git(&p, &["commit", "-q", "--allow-empty", "-m", "init"]);
        p
    }

    fn worktree(root: &Path, path: &Path) {
        git(root, &["worktree", "add", "-q", path.to_str().unwrap()]);
    }

    fn cmd(db: &Path, cwd: &Path) -> Command {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        c.arg("--db").arg(db).current_dir(cwd);
        c
    }

    fn run(db: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
        cmd(db, cwd).args(args).output().unwrap()
    }

    fn ok(db: &Path, cwd: &Path, args: &[&str]) -> serde_json::Value {
        let o = run(db, cwd, args);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout).unwrap()
    }

    /// Submit a one-line doc named `name` from `cwd`; returns its id.
    fn submit(db: &Path, cwd: &Path, name: &str, extra: &[&str]) -> String {
        let file = db.parent().unwrap().join(format!("{name}.md"));
        std::fs::write(&file, "# T\n\nbody\n").unwrap();
        let mut args = vec!["submit", file.to_str().unwrap()];
        args.extend_from_slice(extra);
        ok(db, cwd, &args)["id"].as_str().unwrap().to_string()
    }

    fn names(v: &serde_json::Value) -> Vec<String> {
        let mut n: Vec<String> = v["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap().to_string())
            .collect();
        n.sort();
        n
    }

    fn list(db: &Path, cwd: &Path, extra: &[&str]) -> Vec<String> {
        let mut args = vec!["list"];
        args.extend_from_slice(extra);
        names(&ok(db, cwd, &args))
    }

    #[test]
    fn submit_stores_name_root_and_worktree() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let root = repo(&t, "proj");
        let wt = t.join("wt1");
        worktree(&root, &wt);

        submit(&db, &root, "in-root", &[]);
        submit(&db, &wt, "in-wt", &[]);

        let v = ok(&db, &root, &["list", "--all-worktrees"]);
        let rows = v["artifacts"].as_array().unwrap();
        let find = |n: &str| {
            rows.iter()
                .find(|r| r["name"] == format!("{n}.md"))
                .unwrap()
        };
        let r = find("in-root");
        assert_eq!(r["project"], "proj");
        assert_eq!(r["project_root"], root.to_str().unwrap());
        assert!(r["worktree"].is_null());
        let w = find("in-wt");
        assert_eq!(w["project"], "proj");
        assert_eq!(w["project_root"], root.to_str().unwrap());
        assert_eq!(w["worktree"], wt.to_str().unwrap());
    }

    #[test]
    fn default_scope_excludes_sibling_worktrees_and_flags_widen() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let root = repo(&t, "proj");
        let (wa, wb) = (t.join("wa"), t.join("wb"));
        worktree(&root, &wa);
        worktree(&root, &wb);
        let other = repo(&t, "other");

        submit(&db, &root, "r", &[]);
        submit(&db, &wa, "a", &[]);
        submit(&db, &wb, "b", &[]);
        submit(&db, &other, "o", &[]);

        // Root checkout: root Artifacts only.
        assert_eq!(list(&db, &root, &[]), ["r.md"]);
        // A linked worktree: root plus its own.
        assert_eq!(list(&db, &wa, &[]), ["a.md", "r.md"]);
        assert_eq!(list(&db, &wb, &[]), ["b.md", "r.md"]);
        // --all-worktrees: every worktree of this Project, not other Projects.
        assert_eq!(
            list(&db, &root, &["--all-worktrees"]),
            ["a.md", "b.md", "r.md"]
        );
        // --all-projects: other Projects, still strict on worktrees.
        assert_eq!(list(&db, &root, &["--all-projects"]), ["o.md", "r.md"]);
        assert_eq!(
            list(&db, &root, &["--all-projects", "--all-worktrees"]),
            ["a.md", "b.md", "o.md", "r.md"]
        );
        // Outside any repo nothing is filtered.
        assert_eq!(list(&db, &t, &[]).len(), 4);
        // The two widening/narrowing project flags conflict.
        let o = run(
            &db,
            &root,
            &["list", "--all-projects", "--project-root", "/x"],
        );
        assert_error(&o, Category::Usage);
    }

    #[test]
    fn relative_project_is_a_path_and_comment_list_rejects_ignored_scope_flags() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let root = repo(&t, "proj");
        // `--project .` is the cwd's root, not a name.
        let id = submit(&db, &root, "d", &["--project", "."]);
        let v = ok(&db, &root, &["list", "--project", "."]);
        assert_eq!(names(&v), ["d.md"]);
        let v = ok(&db, &t, &["list", "--project", "./proj"]);
        assert_eq!(names(&v), ["d.md"]);

        // Scope flags that an explicit Artifact or Session would ignore are errors.
        for args in [
            vec!["comment", "list", &id, "--all-projects"],
            vec!["comment", "list", &id, "--all-worktrees"],
            vec!["--session", "s", "comment", "list", "--project-root", "x"],
        ] {
            let o = run(&db, &root, &args);
            assert_error(&o, Category::Usage);
        }
    }

    #[test]
    fn name_matching_several_roots_is_narrowed_by_project_root() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let one = repo(&t.join("x"), "same");
        let two = repo(&t.join("y"), "same");
        submit(&db, &one, "one", &[]);
        submit(&db, &two, "two", &[]);

        // From outside any repo, a name reads every Project of that name.
        assert_eq!(list(&db, &t, &["--project", "same"]), ["one.md", "two.md"]);
        assert_eq!(
            list(
                &db,
                &t,
                &["--project", "same", "--project-root", one.to_str().unwrap()]
            ),
            ["one.md"]
        );
        // A detected scope narrows too.
        assert_eq!(
            list(&db, &two, &["--project-root", one.to_str().unwrap()]),
            ["one.md"]
        );
        assert_eq!(list(&db, &t, &["--project", "nothing"]).len(), 0);
    }

    #[test]
    fn name_on_write_is_rejected_and_path_replaces_the_root() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let root = repo(&t, "proj");
        let f = t.join("d.md");
        std::fs::write(&f, "# T\n").unwrap();

        let o = run(
            &db,
            &root,
            &["--project", "proj", "submit", f.to_str().unwrap()],
        );
        assert_error(&o, Category::Usage);

        let target = t.join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        let o = run(
            &db,
            &root,
            &[
                "--project",
                target.to_str().unwrap(),
                "submit",
                f.to_str().unwrap(),
            ],
        );
        assert_eq!(o.status.code(), Some(0));
        let v = ok(&db, &t, &["list", "--project", "none", "--all-worktrees"]);
        let row = &v["artifacts"][0];
        assert_eq!(row["project"], "elsewhere");
        assert_eq!(row["project_root"], target.to_str().unwrap());
        // Reading that root back finds it, from anywhere.
        assert_eq!(
            list(&db, &t, &["--project", target.to_str().unwrap()]),
            ["d.md"]
        );
        // "none" disables detection on a write, and so does CAIRN_PROJECT=none.
        let o = run(
            &db,
            &root,
            &["--project", "none", "submit", f.to_str().unwrap()],
        );
        assert_eq!(o.status.code(), Some(0));
        let o = cmd(&db, &root)
            .env("CAIRN_PROJECT", "none")
            .args(["submit", f.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0));
        // An empty CAIRN_PROJECT is unset: detection runs and finds the repo.
        let o = cmd(&db, &root)
            .env("CAIRN_PROJECT", "")
            .args(["submit", f.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0));
        // An empty --project is a usage error.
        let o = run(
            &db,
            &root,
            &["--project", "", "submit", f.to_str().unwrap()],
        );
        assert_error(&o, Category::Usage);
        let v = ok(&db, &t, &["list", "--all-worktrees"]);
        let nulls = v["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["project"].is_null())
            .count();
        assert_eq!(nulls, 2);
    }

    #[test]
    fn no_repo_and_missing_git() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let plain = t.join("plain");
        std::fs::create_dir(&plain).unwrap();

        // No repo: succeeds, no scope.
        submit(&db, &plain, "plain", &[]);
        let v = ok(&db, &plain, &["list"]);
        assert!(v["artifacts"][0]["project"].is_null());

        // git missing from PATH.
        let empty = t.join("emptybin");
        std::fs::create_dir(&empty).unwrap();
        let root = repo(&t, "proj");
        let f = t.join("g.md");
        std::fs::write(&f, "# T\n").unwrap();
        let o = cmd(&db, &root)
            .env("PATH", &empty)
            .args(["submit", f.to_str().unwrap()])
            .output()
            .unwrap();
        // The scope is unknown, which is a storage error, not a silent no-scope.
        assert_error(&o, Category::Storage);
        let o = cmd(&db, &root)
            .env("PATH", &empty)
            .arg("list")
            .output()
            .unwrap();
        assert_error(&o, Category::Storage);
        // `--project none` never runs git.
        let o = cmd(&db, &root)
            .env("PATH", &empty)
            .args(["--project", "none", "submit", f.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0));
    }

    #[test]
    fn comment_list_scope() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let root = repo(&t, "proj");
        let wt = t.join("wt");
        worktree(&root, &wt);
        let other = repo(&t, "other");

        let a = submit(&db, &root, "r", &["--session", "s1"]);
        let b = submit(&db, &wt, "w", &["--session", "s2"]);
        let c = submit(&db, &other, "o", &["--session", "s3"]);
        for id in [&a, &b, &c] {
            ok(&db, &t, &["comment", "add", id, "hello"]);
        }
        let ids = |v: &serde_json::Value| -> Vec<String> {
            let mut n: Vec<String> = v["threads"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x["artifact_id"].as_str().unwrap().to_string())
                .collect();
            n.sort();
            n
        };
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        // No session: the same scope as `list`.
        assert_eq!(
            ids(&ok(&db, &root, &["comment", "list"])),
            std::slice::from_ref(&a)
        );
        assert_eq!(
            ids(&ok(&db, &wt, &["comment", "list"])),
            sorted(vec![a.clone(), b.clone()])
        );
        assert_eq!(
            ids(&ok(&db, &root, &["comment", "list", "--all-worktrees"])),
            sorted(vec![a.clone(), b.clone()])
        );
        assert_eq!(
            ids(&ok(&db, &root, &["comment", "list", "--all-projects"])),
            sorted(vec![a.clone(), c.clone()])
        );
        // An explicit Session ignores the Project.
        assert_eq!(
            ids(&ok(&db, &root, &["--session", "s3", "comment", "list"])),
            std::slice::from_ref(&c)
        );
        // So does an explicit Artifact.
        assert_eq!(ids(&ok(&db, &root, &["comment", "list", &c])), [c]);
    }

    #[test]
    fn list_text_has_project_and_worktree_columns() {
        let (_g, t) = tmp();
        let db = t.join("c.db");
        let root = repo(&t, "proj");
        let wt = t.join("wt");
        worktree(&root, &wt);
        submit(&db, &wt, "w", &[]);
        let o = run(&db, &wt, &["list", "--text"]);
        let text = String::from_utf8(o.stdout).unwrap();
        let mut lines = text.lines();
        let header = lines.next().unwrap();
        assert!(
            header.contains("PROJECT") && header.contains("WORKTREE"),
            "{header}"
        );
        let row = lines.next().unwrap();
        assert!(
            row.contains("proj") && row.contains(wt.to_str().unwrap()),
            "{row}"
        );
    }

    #[test]
    fn detection_runs_once_per_call() {
        use std::io::Write;

        let (_g, t) = tmp();
        let db = t.join("c.db");
        let root = repo(&t, "proj");
        let wt = t.join("wt1");
        worktree(&root, &wt);

        // Create a shim git that logs its arguments then execs the real git.
        let logbin = t.join("logbin");
        std::fs::create_dir(&logbin).unwrap();
        let log_path = t.join("git.log");
        let real_git = Command::new("which").arg("git").output().unwrap().stdout;
        let real_git = String::from_utf8(real_git).unwrap();
        let real_git = real_git.trim();
        let shim = logbin.join("git");
        let mut f = std::fs::File::create(&shim).unwrap();
        writeln!(
            f,
            "#!/bin/sh\necho \"$@\" >> {}\nexec {} \"$@\"",
            log_path.display(),
            real_git
        )
        .unwrap();
        drop(f);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // Helper: run cairn with PATH pointing at the shim, clear the log
        // beforehand, and return the count of `--is-bare-repository` lines.
        let count_detections = |cwd: &Path, args: &[&str]| -> usize {
            // Clear the log.
            std::fs::write(&log_path, "").unwrap();
            let o = cmd(&db, cwd)
                .env("PATH", &logbin)
                .args(args)
                .output()
                .unwrap();
            assert_eq!(
                o.status.code(),
                Some(0),
                "{:?}: {}",
                args,
                String::from_utf8_lossy(&o.stderr)
            );
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            log.lines()
                .filter(|line| line.contains("--is-bare-repository"))
                .count()
        };

        // These forms should trigger exactly 1 detection.
        assert_eq!(count_detections(&root, &["list"]), 1, "list");
        assert_eq!(
            count_detections(&root, &["list", "--project", root.to_str().unwrap()]),
            1,
            "list --project <abs>"
        );
        assert_eq!(
            count_detections(&root, &["list", "--project", "./x"]),
            1,
            "list --project ./x"
        );
        let file = t.join("det.md");
        std::fs::write(&file, "# T\n\nbody\n").unwrap();
        assert_eq!(
            count_detections(
                &root,
                &[
                    "submit",
                    file.to_str().unwrap(),
                    "--project",
                    root.to_str().unwrap()
                ]
            ),
            1,
            "submit --project <abs>"
        );
        // From inside a linked worktree: still exactly 1 detection (which may
        // spawn more than one git command, but only one starts with
        // --is-bare-repository).
        assert_eq!(count_detections(&wt, &["list"]), 1, "list from worktree");

        // These forms must not start git at all.
        assert_eq!(
            count_detections(&root, &["list", "--project", "none"]),
            0,
            "list --project none"
        );
        assert_eq!(
            count_detections(&root, &["list", "--project", "plainname"]),
            0,
            "list --project plainname"
        );
    }
}

mod bundles {
    use super::{Category, assert_error, cairn};
    use std::path::{Path, PathBuf};

    fn run(db: &Path, args: &[&str]) -> std::process::Output {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db).args(args);
        c.output().unwrap()
    }

    fn ok(db: &Path, args: &[&str]) -> serde_json::Value {
        let o = run(db, args);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout).unwrap()
    }

    fn site(root: &Path) -> PathBuf {
        let s = root.join("site");
        std::fs::create_dir_all(s.join("css")).unwrap();
        std::fs::write(s.join("index.html"), "<h1>hi</h1>").unwrap();
        std::fs::write(s.join("css/a.css"), "body{}").unwrap();
        std::fs::write(s.join("logo.png"), [0x89, b'P', b'N', b'G', 1, 2, 3]).unwrap();
        s
    }

    fn blobs(db: &Path) -> i64 {
        rusqlite::Connection::open(db)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM blobs", [], |r| r.get(0))
            .unwrap()
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    #[test]
    fn directory_without_entry_page_exits_four() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let dir = d.path().join("nosite");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("page.html"), "x").unwrap();
        let out = run(&db, &["submit", s(&dir)]);
        assert_error(&out, Category::Invalid);
    }

    #[test]
    fn too_many_files_and_oversize_name_the_limit() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let dir = d.path().join("many");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("index.html"), "x").unwrap();
        for i in 0..200 {
            std::fs::write(dir.join(format!("f{i}.txt")), "x").unwrap();
        }
        let o = run(&db, &["submit", s(&dir)]);
        assert_error(&o, Category::Invalid);
        assert!(String::from_utf8_lossy(&o.stderr).contains("200 files"));

        let big = d.path().join("big");
        std::fs::create_dir(&big).unwrap();
        std::fs::write(big.join("index.html"), "x").unwrap();
        for i in 0..3 {
            std::fs::write(big.join(format!("b{i}.txt")), vec![b'a'; 9 * 1024 * 1024]).unwrap();
        }
        let o = run(&db, &["submit", s(&big)]);
        assert_error(&o, Category::Invalid);
        assert!(String::from_utf8_lossy(&o.stderr).contains("25 MiB"));
    }

    #[test]
    fn svg_and_disallowed_types_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let svg = d.path().join("x.svg");
        std::fs::write(&svg, "<svg/>").unwrap();
        let out = run(&db, &["submit", s(&svg)]);
        assert_error(&out, Category::Invalid);
        let out = run(&db, &["submit", "--kind", "image", s(&svg)]);
        assert_error(&out, Category::Invalid);
        let dir = site(d.path());
        std::fs::write(dir.join("x.exe"), "MZ").unwrap();
        let out = run(&db, &["submit", s(&dir)]);
        assert_error(&out, Category::Invalid);
        std::fs::remove_file(dir.join("x.exe")).unwrap();
        assert_eq!(run(&db, &["submit", s(&dir)]).status.code(), Some(0));
    }

    #[test]
    #[cfg(unix)]
    fn symlinks_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let dir = site(d.path());
        std::os::unix::fs::symlink("/etc/hostname", dir.join("link.txt")).unwrap();
        let out = run(&db, &["submit", s(&dir)]);
        assert_error(&out, Category::Invalid);
    }

    #[test]
    fn get_needs_out_and_writes_files() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let dir = site(d.path());
        let r = ok(&db, &["submit", s(&dir)]);
        let id = r["id"].as_str().unwrap();
        let out = run(&db, &["get", id]);
        assert_error(&out, Category::Usage);
        let out = d.path().join("out");
        let l = ok(&db, &["get", id, "--out", s(&out)]);
        let paths: Vec<&str> = l["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["css/a.css", "index.html", "logo.png"]);
        assert_eq!(l["files"][0]["media_type"], "text/css");
        assert_eq!(
            std::fs::read(out.join("logo.png")).unwrap(),
            std::fs::read(dir.join("logo.png")).unwrap()
        );
        assert_eq!(
            std::fs::read_to_string(out.join("css/a.css")).unwrap(),
            "body{}"
        );
    }

    fn submit_site(d: &Path, db: &Path) -> String {
        let dir = site(d);
        ok(db, &["submit", s(&dir)])["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[cfg(unix)]
    #[test]
    fn get_out_refuses_symlinked_file() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let id = submit_site(d.path(), &db);
        let target = d.path().join("victim.txt");
        std::fs::write(&target, "precious").unwrap();
        let out = d.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        std::os::unix::fs::symlink(&target, out.join("index.html")).unwrap();
        let got = run(&db, &["get", &id, "--out", s(&out)]);
        assert_error(&got, Category::Refused);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "precious");
        assert!(!out.join("logo.png").exists());
    }

    #[test]
    fn single_html_is_stored_as_index_and_image_roundtrips() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let h = d.path().join("page.html");
        std::fs::write(&h, "<p>x").unwrap();
        let id = ok(&db, &["submit", s(&h)])["id"]
            .as_str()
            .unwrap()
            .to_string();
        let out = d.path().join("o1");
        let l = ok(&db, &["get", &id, "--out", s(&out)]);
        assert_eq!(l["files"][0]["path"], "index.html");
        assert!(out.join("index.html").exists());

        let png = d.path().join("p.png");
        std::fs::write(&png, [1u8, 2, 3]).unwrap();
        let id = ok(&db, &["submit", s(&png)])["id"]
            .as_str()
            .unwrap()
            .to_string();
        let out = run(&db, &["get", &id]);
        assert_error(&out, Category::Usage);
        let out = d.path().join("o2");
        let l = ok(&db, &["get", &id, "--out", s(&out)]);
        assert_eq!(l["files"][0]["media_type"], "image/png");
        assert_eq!(std::fs::read(out.join("p.png")).unwrap(), [1, 2, 3]);
        // --out is not for markdown
        let md = d.path().join("a.md");
        std::fs::write(&md, "# x\n").unwrap();
        let mid = ok(&db, &["submit", s(&md)])["id"]
            .as_str()
            .unwrap()
            .to_string();
        let out = run(&db, &["get", &mid, "--out", s(&out)]);
        assert_error(&out, Category::Usage);
    }

    #[test]
    fn editing_a_bundle_with_one_changed_file_stores_one_blob() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let dir = site(d.path());
        let id = ok(&db, &["submit", s(&dir)])["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(blobs(&db), 3);
        std::fs::write(dir.join("css/a.css"), "body{color:red}").unwrap();
        let r = ok(&db, &["edit", &id, s(&dir)]);
        assert_eq!(r["revision"], 2);
        assert_eq!(blobs(&db), 4);
        let n: i64 = rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM revision_files WHERE revision = 2",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 3);
        // a markdown Artifact cannot be edited with a directory
        let md = d.path().join("a.md");
        std::fs::write(&md, "# x\n").unwrap();
        let mid = ok(&db, &["submit", s(&md)])["id"]
            .as_str()
            .unwrap()
            .to_string();
        let out = run(&db, &["edit", &mid, s(&dir)]);
        assert_error(&out, Category::Invalid);
    }
}

mod diagrams {
    use super::{Category, assert_error, cairn};
    use std::path::Path;

    #[cfg(not(cairn_pele_stub))]
    const FLOW: &str = "flowchart LR\n A[Start] --> B{Ok?}\n B -->|yes| C[Done]\n";
    const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>x</script></svg>";

    fn run(db: &Path, args: &[&str]) -> std::process::Output {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db).args(args);
        c.output().unwrap()
    }

    fn id_of(o: &std::process::Output) -> String {
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        v["id"].as_str().unwrap().to_string()
    }

    fn file(dir: &Path, name: &str, text: &str) -> String {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p.to_str().unwrap().to_string()
    }

    #[test]
    #[cfg(not(cairn_pele_stub))]
    fn mermaid_submit_get_prints_source_and_list_shows_diagram() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let f = file(dir.path(), "flow.mmd", FLOW);
        let id = id_of(&run(&db, &["submit", &f]));
        let g = run(&db, &["get", &id]);
        assert_eq!(g.status.code(), Some(0));
        assert_eq!(g.stdout, FLOW.as_bytes());
        let l = run(&db, &["list"]);
        let v: serde_json::Value = serde_json::from_slice(&l.stdout).unwrap();
        assert_eq!(v["artifacts"][0]["kind"], "diagram");
    }

    #[test]
    #[cfg(not(cairn_pele_stub))]
    fn invalid_mermaid_exits_four_with_pele_code_and_message() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let f = file(dir.path(), "bad.mmd", "flowchart LR\n A -->\n");
        let o = run(&db, &["submit", &f]);
        assert_error(&o, Category::Invalid);
        let v: serde_json::Value = serde_json::from_slice(&o.stderr).unwrap();
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("mermaid: ")
        );
        let l = run(&db, &["list"]);
        let v: serde_json::Value = serde_json::from_slice(&l.stdout).unwrap();
        assert!(v["artifacts"].as_array().unwrap().is_empty());
    }

    #[test]
    #[cfg(not(cairn_pele_stub))]
    fn invalid_mermaid_edit_exits_four_and_adds_no_revision() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = id_of(&run(&db, &["submit", &file(dir.path(), "a.mmd", FLOW)]));
        let bad = file(dir.path(), "bad.mmd", "flowchart LR\n A -->\n");
        let o = run(&db, &["edit", &id, &bad]);
        assert_error(&o, Category::Invalid);
        let o = run(&db, &["get", &format!("{id}@2")]);
        assert_error(&o, Category::NotFound);
        let good = file(dir.path(), "b.mmd", "flowchart TD\n X --> Y\n");
        assert_eq!(run(&db, &["edit", &id, &good]).status.code(), Some(0));
    }

    #[test]
    fn svg_roundtrips_unsanitised_and_malformed_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let f = file(dir.path(), "d.svg", SVG);
        let id = id_of(&run(&db, &["submit", &f, "--format", "svg"]));
        assert_eq!(run(&db, &["get", &id]).stdout, SVG.as_bytes());
        let bad = file(dir.path(), "bad.svg", "<svg><g></svg>");
        let o = run(&db, &["submit", &bad, "--format", "svg"]);
        assert_error(&o, Category::Invalid);
        let o = run(&db, &["edit", &id, &bad]);
        assert_error(&o, Category::Invalid);
    }

    #[test]
    fn svg_without_format_and_format_on_other_kinds_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let f = file(dir.path(), "d.svg", SVG);
        let o = run(&db, &["submit", &f]);
        assert_error(&o, Category::Invalid);
        let o = run(&db, &["submit", &f, "--kind", "diagram"]);
        assert_error(&o, Category::Invalid);
        let md = file(dir.path(), "a.md", "# x\n");
        let o = run(&db, &["submit", &md, "--format", "svg"]);
        assert_error(&o, Category::Invalid);
        let o = run(
            &db,
            &["submit", &md, "--kind", "markdown", "--format", "svg"],
        );
        assert_error(&o, Category::Invalid);
    }

    #[test]
    #[cfg(not(cairn_pele_stub))]
    fn diagrams_have_no_sections() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = id_of(&run(&db, &["submit", &file(dir.path(), "a.mmd", FLOW)]));
        let o = run(&db, &["outline", &id]);
        assert_error(&o, Category::Invalid);
        let out = dir.path().join("o");
        let got = run(
            &db,
            &["get", &id, "--out", out.to_str().unwrap(), "--section", "A"],
        );
        assert_error(&got, Category::Usage);
        assert!(!out.exists());
    }

    #[test]
    #[cfg(not(cairn_pele_stub))]
    fn get_out_writes_rendered_svg_for_mermaid_only() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = id_of(&run(&db, &["submit", &file(dir.path(), "a.mmd", FLOW)]));
        let out = dir.path().join("o");
        let o = run(&db, &["get", &id, "--out", out.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(0));
        let svg = std::fs::read_to_string(out.join("diagram.svg")).unwrap();
        assert!(svg.contains("<svg"), "{svg}");
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["files"][0]["path"], "diagram.svg");
        assert_eq!(v["files"][0]["media_type"], "image/svg+xml");
        assert_eq!(v["files"][0]["size"], svg.len());
        let names: Vec<_> = std::fs::read_dir(&out).unwrap().collect();
        assert_eq!(names.len(), 1, "stored source must not be written");
    }

    #[test]
    fn get_out_writes_stored_svg_and_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let f = file(dir.path(), "d.svg", SVG);
        let id = id_of(&run(&db, &["submit", &f, "--format", "svg"]));
        let out = dir.path().join("o");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("diagram.svg"), "old").unwrap();
        let o = run(&db, &["get", &id, "--out", out.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(0));
        assert_eq!(
            std::fs::read(out.join("diagram.svg")).unwrap(),
            SVG.as_bytes()
        );
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["files"][0]["size"], SVG.len());
    }

    #[test]
    fn get_out_still_rejected_for_markdown() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = id_of(&run(&db, &["submit", &file(dir.path(), "a.md", "# x\n")]));
        let out = dir.path().join("o");
        let o = run(&db, &["get", &id, "--out", out.to_str().unwrap()]);
        assert_error(&o, Category::Usage);
        assert!(String::from_utf8_lossy(&o.stderr).contains("--out is for"));
        assert!(!out.exists());
    }

    #[test]
    #[cfg(not(cairn_pele_stub))]
    fn render_prints_svg_for_mermaid() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let id = id_of(&run(&db, &["submit", &file(dir.path(), "a.mmd", FLOW)]));
        let o = run(&db, &["get", &id, "--render"]);
        assert_eq!(o.status.code(), Some(0));
        let out = String::from_utf8(o.stdout).unwrap();
        assert!(out.contains("<svg"), "{out}");
    }

    #[test]
    fn render_prints_stored_svg_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let f = file(dir.path(), "d.svg", SVG);
        let id = id_of(&run(&db, &["submit", &f, "--format", "svg"]));
        let o = run(&db, &["get", &id, "--render"]);
        assert_eq!(o.status.code(), Some(0));
        assert_eq!(o.stdout, SVG.as_bytes());
    }

    #[test]
    fn render_rejects_non_diagrams_and_conflicting_flags() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let md = file(dir.path(), "a.md", "# x\n");
        let id = id_of(&run(&db, &["submit", &md]));
        let o = run(&db, &["get", &id, "--render"]);
        assert_error(&o, Category::Usage);
        assert!(String::from_utf8_lossy(&o.stderr).contains("--render"));
        let svg = file(dir.path(), "d.svg", SVG);
        let did = id_of(&run(&db, &["submit", &svg, "--format", "svg"]));
        let out = dir.path().join("o");
        let got = run(
            &db,
            &["get", &did, "--render", "--out", out.to_str().unwrap()],
        );
        assert_error(&got, Category::Usage);
        let got = run(&db, &["get", &did, "--render", "--section", "A"]);
        assert_error(&got, Category::Usage);
    }
}

mod serve {
    use super::{Category, assert_error, cairn};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::process::Stdio;

    fn free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    pub(super) fn serve_cmd(db: &std::path::Path) -> std::process::Command {
        let mut c = cairn();
        c.arg("--db").arg(db).arg("serve");
        c
    }

    #[test]
    fn taken_ui_port_exits_nonzero_naming_the_port() {
        let dir = tempfile::tempdir().unwrap();
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let content = free_port();
        let out = serve_cmd(&dir.path().join("c.db"))
            .args([
                "--port",
                &port.to_string(),
                "--content-port",
                &content.to_string(),
            ])
            .output()
            .unwrap();
        assert_error(&out, Category::Failure);
        assert!(String::from_utf8_lossy(&out.stderr).contains(&port.to_string()));
    }

    #[test]
    fn taken_content_port_exits_nonzero_naming_the_port() {
        let dir = tempfile::tempdir().unwrap();
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let ui = free_port();
        let out = serve_cmd(&dir.path().join("c.db"))
            .args([
                "--port",
                &ui.to_string(),
                "--content-port",
                &port.to_string(),
            ])
            .output()
            .unwrap();
        assert_error(&out, Category::Failure);
        assert!(String::from_utf8_lossy(&out.stderr).contains(&port.to_string()));
    }

    /// A running `serve` and its startup line; killed if the test panics.
    pub(super) struct Server {
        child: std::process::Child,
        pub(super) startup: serde_json::Value,
    }

    impl Server {
        pub(super) fn start(db: &std::path::Path, args: &[&str]) -> Server {
            let mut child = serve_cmd(db)
                .args(args)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut line = String::new();
            BufReader::new(child.stdout.as_mut().unwrap())
                .read_line(&mut line)
                .unwrap();
            let startup = serde_json::from_str(&line).unwrap();
            Server { child, startup }
        }

        pub(super) fn stop(&mut self, signal: &str) -> std::process::ExitStatus {
            let ok = std::process::Command::new("kill")
                .args([signal, &self.child.id().to_string()])
                .status()
                .unwrap();
            assert!(ok.success());
            self.child.wait().unwrap()
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.child.kill().ok();
            self.child.wait().ok();
        }
    }

    pub(super) fn client(db: &std::path::Path, args: &[&str]) -> std::process::Output {
        let mut c = cairn();
        c.arg("--db").arg(db).args(args).output().unwrap()
    }

    #[test]
    fn random_ports_are_discoverable_over_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let socket = dir.path().join("c.db.sock");
        let none = client(&db, &["status"]);
        assert_error(&none, Category::NotFound);

        let mut server = Server::start(&db, &["--port", "0"]);
        let out = client(&db, &["status"]);
        assert!(out.status.success(), "{out:?}");
        let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let ui_port = status["ui_port"].as_u64().unwrap();
        let content_port = status["content_port"].as_u64().unwrap();
        assert!(ui_port > 0 && content_port > 0 && ui_port != content_port);
        let ui = format!("http://127.0.0.1:{ui_port}");
        assert_eq!(status["ui"], ui);
        assert_eq!(server.startup["ui"], ui);
        assert_eq!(server.startup["content"], status["content"]);
        assert_eq!(
            status["content"],
            format!("http://127.0.0.1:{content_port}")
        );
        assert!(status["pid"].as_u64().unwrap() > 0, "{status}");
        assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));
        let text = client(&db, &["status", "--text"]);
        assert_eq!(
            String::from_utf8_lossy(&text.stdout),
            format!("ui       {ui}\ncontent  http://127.0.0.1:{content_port}\n")
        );

        // The reported port answers, so the Host check knows the real port.
        let mut s = TcpStream::connect(("127.0.0.1", ui_port as u16)).unwrap();
        write!(
            s,
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{ui_port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut r = String::new();
        s.read_to_string(&mut r).unwrap();
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");

        let view = client(&db, &["view", "abc23@2"]);
        assert_eq!(
            String::from_utf8_lossy(&view.stdout),
            format!("{ui}/a/abc23@2\n")
        );
        let overridden = client(&db, &["view", "abc23", "--url", "http://h:1"]);
        assert_eq!(
            String::from_utf8_lossy(&overridden.stdout),
            "http://h:1/a/abc23\n"
        );

        let second = serve_cmd(&db).args(["--port", "0"]).output().unwrap();
        assert_error(&second, Category::Failure);
        let refusal = String::from_utf8_lossy(&second.stderr);
        assert!(refusal.contains(&ui), "{refusal}");
        assert!(
            refusal.contains(&server.child.id().to_string()),
            "{refusal}"
        );
        assert!(refusal.contains(env!("CARGO_PKG_VERSION")), "{refusal}");

        assert!(server.stop("-TERM").success());
        assert!(!socket.exists());
        let after = client(&db, &["status"]);
        assert_error(&after, Category::NotFound);
    }

    #[test]
    fn sigint_stops_the_server_and_removes_the_socket() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let socket = dir.path().join("c.db.sock");
        let mut server = Server::start(&db, &["--port", "0"]);
        assert!(server.stop("-INT").success());
        assert!(!socket.exists());
    }

    #[test]
    fn headers_cross_the_real_socket() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let page = dir.path().join("page");
        std::fs::create_dir(&page).unwrap();
        std::fs::write(page.join("index.html"), "<h1>hi</h1>").unwrap();
        let sub = {
            let mut c = cairn();
            c.env_remove("CAIRN_PROJECT").arg("--db").arg(&db);
            c.args(["submit"]).arg(&page).output().unwrap()
        };
        assert!(sub.status.success(), "{sub:?}");
        let id = serde_json::from_slice::<serde_json::Value>(&sub.stdout).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();

        let (ui, content) = (free_port(), free_port());
        let mut child = serve_cmd(&db)
            .args([
                "--port",
                &ui.to_string(),
                "--content-port",
                &content.to_string(),
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // The startup line means both listeners are bound.
        let mut line = Vec::new();
        let mut b = [0u8; 1];
        let out = child.stdout.as_mut().unwrap();
        while out.read(&mut b).unwrap() == 1 && b[0] != b'\n' {
            line.push(b[0]);
        }
        let startup: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(startup["content"], format!("http://127.0.0.1:{content}"));

        let fetch = |port: u16, path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                s,
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut r = String::new();
            s.read_to_string(&mut r).unwrap();
            r.to_ascii_lowercase()
        };
        let r = fetch(content, &format!("/a/{id}/1/index.html"));
        let ui_r = fetch(ui, &format!("/a/{id}/1/index.html"));
        child.kill().ok();
        assert!(r.starts_with("http/1.1 200"), "{r}");
        assert!(r.contains("x-content-type-options: nosniff"), "{r}");
        assert!(r.contains("content-type: text/html"), "{r}");
        assert!(
            r.contains(&format!("frame-ancestors http://127.0.0.1:{ui}")),
            "{r}"
        );
        assert!(ui_r.starts_with("http/1.1 404"), "{ui_r}");
        assert!(!ui_r.contains("<h1>hi</h1>"), "{ui_r}");
        child.wait().ok();
    }

    #[test]
    fn api_detail_matches_cli_json_stderr_message() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");

        // Initialize the database by submitting then deleting (schema exists, no rows).
        let md = dir.path().join("init.md");
        std::fs::write(&md, "# init\n").unwrap();
        let out = client(&db, &["submit", md.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "submit failed: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        let id: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let del = client(&db, &["delete", id["id"].as_str().unwrap(), "--yes"]);
        assert!(del.status.success());

        // Drop blobs so artifact::list fails with a real cause chain.
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute_batch("DROP TABLE blobs").unwrap();
        raw.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").ok();
        drop(raw);

        // CLI path: cairn --db <db> list --json prints error on stderr.
        let out = client(&db, &["list", "--json"]);
        assert!(!out.status.success());
        let stderr: serde_json::Value =
            serde_json::from_slice(&out.stderr).expect("stderr is json");
        let cli_msg = stderr["error"]["message"].as_str().unwrap().to_string();

        // API path: start server, GET /api/v1/artifacts over TCP.
        let mut server = Server::start(&db, &["--port", "0"]);
        let ui_url = server.startup["ui"].as_str().unwrap();
        let ui_port: u16 = ui_url.rsplit(':').next().unwrap().parse().unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", ui_port)).unwrap();
        write!(
            s,
            "GET /api/v1/artifacts HTTP/1.1\r\nHost: 127.0.0.1:{ui_port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        let _ = server.stop("-TERM");

        // Extract the JSON body after the blank line separating headers from body.
        let body = resp.split("\r\n\r\n").nth(1).expect("has body");
        let v: serde_json::Value = serde_json::from_str(body).expect("body is json");
        let detail = v["detail"].as_str().unwrap().to_string();

        assert_eq!(detail, cli_msg, "API detail must equal CLI stderr message");
        assert!(
            detail.contains("no such table"),
            "chain must survive: {detail}"
        );
    }

    #[test]
    fn serves_an_exposed_server_the_same_message() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");

        // Initialize the database by submitting then deleting (schema exists, no rows).
        let md = dir.path().join("init.md");
        std::fs::write(&md, "# init\n").unwrap();
        let out = client(&db, &["submit", md.to_str().unwrap()]);
        assert!(
            out.status.success(),
            "submit failed: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        let id: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let del = client(&db, &["delete", id["id"].as_str().unwrap(), "--yes"]);
        assert!(del.status.success());

        // Drop blobs so artifact::list fails with a real cause chain.
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute_batch("DROP TABLE blobs").unwrap();
        raw.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").ok();
        drop(raw);

        // CLI path: cairn --db <db> list --json prints error on stderr.
        let out = client(&db, &["list", "--json"]);
        assert!(!out.status.success());
        let stderr: serde_json::Value =
            serde_json::from_slice(&out.stderr).expect("stderr is json");
        let cli_msg = stderr["error"]["message"].as_str().unwrap().to_string();

        // API path: start server on a non-loopback bind, GET /api/v1/artifacts over TCP.
        let mut server = Server::start(&db, &["--bind", "0.0.0.0", "--port", "0"]);
        let ui_url = server.startup["ui"].as_str().unwrap();
        let ui_port: u16 = ui_url.rsplit(':').next().unwrap().parse().unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", ui_port)).unwrap();
        write!(
            s,
            "GET /api/v1/artifacts HTTP/1.1\r\nHost: 127.0.0.1:{ui_port}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).unwrap();
        let _ = server.stop("-TERM");

        // Extract the JSON body after the blank line separating headers from body.
        let body = resp.split("\r\n\r\n").nth(1).expect("has body");
        let v: serde_json::Value = serde_json::from_str(body).expect("body is json");
        let detail = v["detail"].as_str().unwrap().to_string();

        assert_eq!(
            detail, cli_msg,
            "exposed API detail must equal CLI stderr message"
        );
        assert!(
            detail.contains("no such table"),
            "chain must survive in exposed mode: {detail}"
        );
    }
}

mod doctor {
    use super::cairn;
    use super::serve::Server;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// cairn in a scratch dir outside any repo, with the identity, project and
    /// git env cleared, so the parts do not depend on where `cargo test` runs.
    fn base(db: &Path) -> Command {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db);
        c
    }

    fn doctor_json(db: &Path) -> serde_json::Value {
        let out = base(db).arg("doctor").output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    // Criteria 1-3: the JSON form, outside any repo, against a database that was
    // never created.
    #[test]
    fn json_form_outside_a_repo_with_no_database() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let v = doctor_json(&db);
        assert!(v["role"]["reason"].is_object() || v["role"]["reason"].is_string());
        assert!(!v["role"]["role"].is_null());
        assert!(v["format"]["reason"].is_string());
        assert_eq!(v["database"]["path"], *db.to_string_lossy());
        assert!(v["database"]["schema_version"].is_null());
        assert_eq!(v["database"]["problem"], "missing");
        assert_eq!(v["scope"]["kind"], "none");
        assert_eq!(v["server"]["state"], "not_running");
        // Criterion 2: the flattened tool fields carry the version and the path.
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(v["db"], v["database"]["path"]);
        // Doctor reads only: it must not create or migrate the database.
        assert!(!db.exists(), "doctor created the database file");
    }

    #[test]
    fn text_form_reports_every_part() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db).args(["doctor", "--text"]).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let t = String::from_utf8(out.stdout).unwrap();
        for want in [
            "role: ",
            "format: ",
            "database: ",
            "scope: none",
            "server: not running",
            "version: \"",
            "db: \"",
        ] {
            assert!(t.contains(want), "missing {want:?} in:\n{t}");
        }
        assert!(!db.exists(), "doctor created the database file");
    }

    #[test]
    fn an_existing_database_shows_its_schema_version() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let md = dir.path().join("a.md");
        std::fs::write(&md, "# A\n").unwrap();
        let o = base(&db)
            .args(["submit", md.to_str().unwrap()])
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(0), "{o:?}");
        let v = doctor_json(&db);
        assert_eq!(v["database"]["schema_version"], 4);
        assert!(v["database"]["problem"].is_null());
    }

    #[test]
    fn a_running_server_is_reported_with_its_address() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let mut server = Server::start(&db, &["--port", "0"]);
        let v = doctor_json(&db);
        assert_eq!(v["server"]["state"], "running");
        assert_eq!(v["server"]["address"], server.startup["ui"]);
        server.stop("-TERM");
    }

    // The empty-cwd branch cannot be reached through the CLI (belay falls back to
    // the process cwd, which always resolves here), so exercise logic::doctor
    // directly with an empty cwd and assert the scope part is omitted.
    #[test]
    fn an_unreadable_cwd_omits_the_scope_part() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let ctx = cairn::cli::Context {
            role: cairn::cli::Role::Agent,
            author: "agent".into(),
            session: None,
            session_explicit: None,
            db_path: db.clone(),
            project: None,
        };
        let c = cairn::logic::Ctx {
            ctx: &ctx,
            cwd: PathBuf::new(),
        };
        let caller = belay_core::Caller {
            role: belay_core::Role::Agent,
            role_label: "agent",
            role_reason: belay_core::RoleReason::Default,
            author: "agent".into(),
            session: None,
            session_explicit: false,
        };
        let d = cairn::logic::doctor(
            &c,
            &caller,
            belay_core::Format::Json,
            belay_core::FormatReason::Flag,
        )
        .unwrap();
        assert!(d.scope.is_none(), "empty cwd must omit the scope part");
        assert!(d.database.is_some());
    }
}

mod read_only {
    use super::{Category, Status, assert_error, assert_status, cairn};
    use std::path::{Path, PathBuf};

    fn base(db: &Path) -> std::process::Command {
        let mut c = cairn();
        c.arg("--db").arg(db);
        c
    }

    fn json(b: &[u8]) -> serde_json::Value {
        serde_json::from_slice(b).unwrap()
    }

    /// A database holding the v3 schema, one version behind what this binary
    /// supports. Returns its path; nothing in it is readable as current.
    fn v3_database(dir: &Path) -> PathBuf {
        let db = dir.join("v3.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE artifacts (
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
            CREATE TABLE blobs (sha256 TEXT PRIMARY KEY, bytes BLOB NOT NULL);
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
            PRAGMA user_version = 3;",
        )
        .unwrap();
        drop(conn);
        db
    }

    #[test]
    fn list_json_on_fresh_db_exits_zero_empty_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db).args(["list", "--json"]).output().unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["artifacts"].as_array().unwrap().len(), 0);
        assert!(!db.exists(), "list created the database file");
    }

    #[test]
    fn get_on_missing_db_exits_three_not_found_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db).args(["get", "abc123"]).output().unwrap();
        assert_error(&out, Category::NotFound);
        let v = json(&out.stderr);
        assert!(v["error"]["message"].as_str().unwrap().contains("abc123"));
        assert!(!db.exists(), "get created the database file");
    }

    #[test]
    fn outline_on_missing_db_exits_three_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db).args(["outline", "nosuch"]).output().unwrap();
        assert_error(&out, Category::NotFound);
        assert!(!db.exists(), "outline created the database file");
    }

    #[test]
    fn comment_list_on_missing_db_is_empty_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db)
            .args(["comment", "list", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let v = json(&out.stdout);
        assert_eq!(v["threads"].as_array().unwrap().len(), 0);
        assert_eq!(v["highest_comment_id"], 0);
        assert!(!db.exists(), "comment list created the database file");
    }

    #[test]
    fn comment_list_wait_timeout_on_missing_db_exits_seven_file_absent() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db)
            .args(["comment", "list", "--wait", "--timeout", "1", "--json"])
            .output()
            .unwrap();
        assert_status(&out, Status::TimedOut);
        assert!(!db.exists(), "comment wait created the database file");
    }

    #[test]
    fn read_against_stale_v3_exits_eight_names_versions_user_version_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let db = v3_database(dir.path());
        let out = base(&db).args(["list", "--json"]).output().unwrap();
        assert_error(&out, Category::Storage);
        let v = json(&out.stderr);
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.contains("version 3"), "missing found version: {msg}");
        assert!(
            msg.contains("supports 4"),
            "missing supported version: {msg}"
        );
        // user_version still 3.
        let raw = rusqlite::Connection::open(&db).unwrap();
        let uv: i64 = raw
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv, 3);
    }

    /// The paragraph in docs/cli.md under "Read and write commands", against one
    /// stale database: the reads that open it refuse it, `doctor` reports it and
    /// exits 0, and `status` and `view` never look at the schema at all.
    #[test]
    fn read_commands_answer_a_stale_database_per_the_documented_rule() {
        let dir = tempfile::tempdir().unwrap();
        let db = v3_database(dir.path());

        // Every command that reaches db::open_read refuses the stale file.
        for args in [
            ["list", "--json"].as_slice(),
            ["get", "abc"].as_slice(),
            ["outline", "abc"].as_slice(),
            ["embeds", "abc"].as_slice(),
            ["comment", "list", "--json"].as_slice(),
        ] {
            let out = base(&db).args(args).output().unwrap();
            assert_error(&out, Category::Storage);
            let msg = json(&out.stderr)["error"]["message"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(
                msg.contains("version 3") && msg.contains("supports 4"),
                "{} did not name both versions: {msg}",
                args.join(" ")
            );
        }

        // `doctor` reports the same state instead of refusing: it is the command
        // that shows the resolved path and both versions.
        let out = base(&db).args(["doctor", "--json"]).output().unwrap();
        assert_status(&out, Status::Done);
        let v = json(&out.stdout);
        assert_eq!(v["database"]["problem"], "behind");
        assert_eq!(v["database"]["schema_version"], 3);
        assert_eq!(v["database"]["supported"], 4);

        // `view` and `status` answer from discovery alone, so a stale database
        // changes neither result.
        let out = base(&db).args(["view", "abc"]).output().unwrap();
        assert_status(&out, Status::Done);
        let shown = String::from_utf8(out.stdout).unwrap();
        assert!(
            shown.starts_with("http://127.0.0.1:") && shown.contains("/a/abc"),
            "unexpected url: {shown}"
        );
        let out = base(&db).args(["status"]).output().unwrap();
        assert_error(&out, Category::NotFound);

        // None of them migrated the file.
        let raw = rusqlite::Connection::open(&db).unwrap();
        let uv: i64 = raw
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(uv, 3);
    }

    /// The other half of the same paragraph: an absent database. `doctor` reports
    /// it as `problem: missing` and exits 0, and creates nothing; it does not
    /// read it as an empty store, since it never opens it.
    #[test]
    fn doctor_reports_a_missing_database_without_creating_it() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let out = base(&db).args(["doctor", "--json"]).output().unwrap();
        assert_status(&out, Status::Done);
        let v = json(&out.stdout);
        assert_eq!(v["database"]["problem"], "missing");
        assert!(v["database"]["schema_version"].is_null());
        assert!(!db.exists(), "doctor created the database file");
    }
}

mod view {
    use super::{Category, assert_error, cairn};

    fn run(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let mut c = cairn();
        for (k, v) in env {
            c.env(k, v);
        }
        // Not touching the database: point it somewhere that does not exist.
        c.args(["--db", "/nonexistent/dir/x.db", "view"]).args(args);
        c.output().unwrap()
    }

    /// The URL a successful `view` printed.
    fn shown(args: &[&str], env: &[(&str, &str)]) -> String {
        let out = run(args, env);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn default_base_and_port_env() {
        assert_eq!(shown(&["abc23"], &[]), "http://127.0.0.1:7878/a/abc23\n");
        assert_eq!(
            shown(&["abc23@2"], &[("CAIRN_PORT", "9000")]),
            "http://127.0.0.1:9000/a/abc23@2\n"
        );
    }

    #[test]
    fn url_flag_beats_env_and_trailing_slash_is_trimmed() {
        assert_eq!(
            shown(&["abc23"], &[("CAIRN_URL", "https://cairn.example/")]),
            "https://cairn.example/a/abc23\n"
        );
        assert_eq!(
            shown(
                &["--url", "http://h:1//", "abc23@3"],
                &[("CAIRN_URL", "https://cairn.example")]
            ),
            "http://h:1/a/abc23@3\n"
        );
    }

    #[test]
    fn bad_target_is_a_usage_error() {
        for t in ["abc@0", "abc@x", "", "a/b"] {
            let out = run(&[t], &[]);
            assert_error(&out, Category::Usage);
        }
    }
}

mod output_format {
    use super::{Category, assert_error, assert_exit, cairn};
    use std::path::Path;
    use std::process::Output;

    fn run(db: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_PROJECT",
        ] {
            c.env_remove(v);
        }
        for (k, v) in env {
            c.env(k, v);
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db).args(args).output().unwrap()
    }

    fn stdout(o: &Output) -> String {
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout.clone()).unwrap()
    }

    fn is_json(s: &str) -> bool {
        serde_json::from_str::<serde_json::Value>(s).is_ok()
    }

    /// Run `args` plus each way of asking for text; all must be non-JSON, and
    /// `--json` must force JSON. Returns the `--text` output.
    fn both_ways(db: &Path, args: &[&str]) -> String {
        fn with<'a>(extra: &'a str, args: &[&'a str]) -> Vec<&'a str> {
            std::iter::once(extra).chain(args.iter().copied()).collect()
        }
        let text = stdout(&run(db, &with("--text", args), &[]));
        assert!(!is_json(&text), "{args:?} --text printed JSON: {text}");
        let env_text = stdout(&run(db, args, &[("CAIRN_FORMAT", "text")]));
        // Mutating commands differ run to run (new revision, comment id).
        assert!(
            !is_json(&env_text),
            "{args:?} CAIRN_FORMAT=text printed JSON"
        );
        let json = stdout(&run(db, &with("--json", args), &[("CAIRN_FORMAT", "text")]));
        assert!(is_json(&json), "{args:?} --json printed {json}");
        // Captured stdout with agent variables set is JSON too.
        let agent = stdout(&run(db, args, &[("CLAUDECODE", "1")]));
        assert!(is_json(&agent), "{args:?} agent printed {agent}");
        text
    }

    #[test]
    fn every_command_has_a_text_form_and_json_is_forced_by_flag() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let md = dir.path().join("a.md");
        std::fs::write(&md, "# A\n\n## B\n\ntext\n").unwrap();
        let md = md.to_str().unwrap();

        // submit prints the bare ref. Each mutating command runs once per
        // check, so ids are read from the first (JSON) run.
        let o = run(&db, &["submit", md], &[]);
        let id = serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let t = stdout(&run(&db, &["--text", "submit", md], &[]));
        let r = t.trim();
        assert!(r.contains('@') && !r.contains(' ') && !is_json(&t), "{t}");

        let t = both_ways(&db, &["edit", &id, md]);
        assert!(!t.trim().contains(' '), "{t}");
        assert!(t.trim().starts_with(&format!("{id}@")), "{t}");

        let t = both_ways(&db, &["outline", &id]);
        assert!(t.contains("A > B") && t.contains("bytes"), "{t}");
        let t = both_ways(&db, &["embeds", &id]);
        assert!(
            !is_json(&t) || t.trim().is_empty() || t.contains("embeds"),
            "{t}"
        );
        let t = both_ways(&db, &["list"]);
        assert!(t.starts_with("ID"), "{t}");

        let t = both_ways(&db, &["doctor"]);
        assert!(t.contains("role: ") && t.contains("database: "), "{t}");

        let t = both_ways(&db, &["comment", "add", &id, "hello"]);
        assert!(
            t.starts_with('#') && t.contains("highest_comment_id"),
            "{t}"
        );
        let t = both_ways(&db, &["comment", "list"]);
        assert!(t.starts_with("highest_comment_id"), "{t}");
        let thread = serde_json::from_slice::<serde_json::Value>(
            &run(&db, &["comment", "add", &id, "t"], &[]).stdout,
        )
        .unwrap()["thread_id"]
            .as_i64()
            .unwrap()
            .to_string();
        let t = both_ways(&db, &["comment", "resolve", &thread]);
        assert!(t.contains("resolved"), "{t}");
        let t = both_ways(&db, &["comment", "reopen", &thread]);
        assert!(t.contains("open"), "{t}");

        // html Bundle: the `get --out` file list.
        let site = dir.path().join("site");
        std::fs::create_dir(&site).unwrap();
        std::fs::write(site.join("index.html"), "<h1>x</h1>").unwrap();
        let o = run(&db, &["submit", site.to_str().unwrap()], &[]);
        let hid = serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let out = dir.path().join("out");
        let t = both_ways(&db, &["get", &hid, "--out", out.to_str().unwrap()]);
        assert!(t.starts_with("index.html  text/html"), "{t}");

        // delete is not repeatable, so each mode gets its own Artifact.
        let submit = || {
            let o = run(&db, &["submit", site.to_str().unwrap()], &[]);
            serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let (a, b, c) = (submit(), submit(), submit());
        assert_eq!(
            stdout(&run(&db, &["--text", "delete", &a, "--yes"], &[])),
            format!("deleted {a}\n")
        );
        assert_eq!(
            stdout(&run(
                &db,
                &["delete", &b, "--yes"],
                &[("CAIRN_FORMAT", "text")]
            )),
            format!("deleted {b}\n")
        );
        let j = stdout(&run(
            &db,
            &["--json", "delete", &c, "--yes"],
            &[("CAIRN_FORMAT", "text")],
        ));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&j).unwrap()["deleted"][0],
            c.as_str()
        );
    }

    #[test]
    fn get_stays_raw_in_every_mode() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let md = dir.path().join("a.md");
        std::fs::write(&md, "# A\n").unwrap();
        let o = run(&db, &["submit", md.to_str().unwrap()], &[]);
        let id = serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        for (flag, env) in [("--json", None), ("--text", None), ("--json", Some("text"))] {
            let envs: Vec<(&str, &str)> = env.map(|e| ("CAIRN_FORMAT", e)).into_iter().collect();
            assert_eq!(stdout(&run(&db, &[flag, "get", &id], &envs)), "# A\n");
        }
    }

    // See also: `stdout_on_a_terminal_gives_the_text_form_of_a_result` and
    // `both_streams_on_terminals_are_stored_as_the_reviewer_side` in `mod roundtrip`,
    // which cover the terminal branch (CAI-54).
    #[test]
    fn json_is_the_default_when_stdout_is_captured() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        assert!(is_json(&stdout(&run(&db, &["list"], &[]))));
    }

    // Only the case where a flag decides before the env var is read. The two
    // exit-2 cases are belay's format resolution, not cairn's: both flags at
    // once is `ResolveError::BothFormats` (belay-core/src/format.rs:62), tested
    // by `both_format_flags_are_rejected` (belay-core/tests/contract.rs:367),
    // and a bad variable is `ResolveError::BadValue` (format.rs:74), tested by
    // `a_bad_format_variable_is_rejected` (contract.rs:378). The `CAIRN_FORMAT`
    // prefix itself is proved by `check_binary`'s format-variable runs
    // (belay-test/src/lib.rs:137-143), which build the name from `cairn::cli::TOOL`.
    #[test]
    fn format_flag_decides_before_the_variable_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let o = run(&db, &["--json", "list"], &[("CAIRN_FORMAT", "yaml")]);
        assert_eq!(o.status.code(), Some(0));
    }

    #[test]
    fn errors_are_json_when_stderr_is_captured_and_text_on_request() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("c.db");
        let o = run(&db, &["outline", "nosuch"], &[]);
        assert_error(&o, Category::NotFound);
        for o in [
            run(&db, &["--text", "outline", "nosuch"], &[]),
            run(&db, &["outline", "nosuch"], &[("CAIRN_FORMAT", "text")]),
        ] {
            // The text form has no JSON body, so `assert_error` cannot be used.
            assert_exit(&o, Category::NotFound.exit());
            let e = String::from_utf8(o.stderr).unwrap();
            assert!(e.starts_with("error: ") && !is_json(&e), "{e}");
        }
        let o = run(
            &db,
            &["--json", "outline", "nosuch"],
            &[("CAIRN_FORMAT", "text")],
        );
        assert_error(&o, Category::NotFound);
    }
}

mod audio {
    use super::{Category, assert_error, cairn};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::Stdio;

    fn run(db: &Path, args: &[&str]) -> std::process::Output {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
        ] {
            c.env_remove(v);
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "the binary under test runs in a scratch dir outside any repo"
        )]
        c.current_dir(std::env::temp_dir());
        c.arg("--db").arg(db).args(args);
        c.output().unwrap()
    }

    fn ok(db: &Path, args: &[&str]) -> serde_json::Value {
        let o = run(db, args);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice(&o.stdout).unwrap()
    }

    fn s(p: &Path) -> &str {
        p.to_str().unwrap()
    }

    /// A RIFF/WAVE PCM s16le clip, so the CLI tests can hand cairn a `.wav`
    /// without committing 384 KB of it. The samples are a quiet square wave:
    /// `audio::convert` refuses a file that is all silence.
    fn wav(secs: f64, rate: u32) -> Vec<u8> {
        let n = (rate as f64 * secs) as usize;
        let data = n * 2;
        let mut w = Vec::with_capacity(44 + data);
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data as u32).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes()); // mono
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 2).to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data as u32).to_le_bytes());
        for i in 0..n {
            let v: i16 = if i % 32 < 16 { 3000 } else { -3000 };
            w.extend_from_slice(&v.to_le_bytes());
        }
        w
    }

    fn stdin_bytes(db: &Path, args: &[&str], bytes: &[u8]) -> std::process::Output {
        let mut child = cairn()
            .arg("--db")
            .arg(db)
            .arg("submit")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // An over-cap input makes the child exit mid-read; a broken pipe here is
        // the point, and callers assert on the exit code.
        let _ = child.stdin.take().unwrap().write_all(bytes);
        child.wait_with_output().unwrap()
    }

    fn stored(db: &Path, id: &str) -> (String, Vec<(String, String, i64)>) {
        let conn = rusqlite::Connection::open(db).unwrap();
        let kind: String = conn
            .query_row("SELECT kind FROM artifacts WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap();
        let mut st = conn
            .prepare(
                "SELECT f.path, f.media_type, f.size FROM revision_files f
                 JOIN blobs b ON b.sha256 = f.sha256
                 WHERE f.artifact_id = ?1 AND f.revision = 1 ORDER BY f.path",
            )
            .unwrap();
        let files = st
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        (kind, files)
    }

    /// CAI-4#1 and CAI-14: each accepted extension infers Kind audio with no
    /// `--kind`. The four non-wav fixtures were encoded by foreign tools from one
    /// 2 s 48 kHz stereo sine (`tone48.wav`, see
    /// `.wayfinder/assets/audio-spike/fixtures.sh`), so the decoders are exercised
    /// on something other than cairn's own output:
    ///
    /// ```text
    /// ffmpeg -i tone48.wav -c:a libmp3lame -q:a 2 tone.mp3
    /// ffmpeg -i tone48.wav -c:a flac             tone.flac
    /// ffmpeg -i tone48.wav -c:a libvorbis -q:a 5 tone.ogg
    /// ffmpeg -i tone48.wav -c:a libopus -b:a 64k tone.opus
    /// ```
    ///
    /// `chained.opus` is two sequential segments (RFC 7845 section 9), built
    /// like a live-stream capture that re-headers on reconnect:
    ///
    /// ```text
    /// ffmpeg -f lavfi -i sine=f=440:r=48000:d=1 -c:a libopus -ar 48000 -ac 1 s1.opus
    /// ffmpeg -f lavfi -i sine=f=550:r=48000:d=1 -c:a libopus -ar 48000 -ac 1 s2.opus
    /// cat s1.opus s2.opus > chained.opus
    /// ```
    ///
    /// ffmpeg is a dev-only tool and is not in cairn's nix build inputs, so its
    /// output is committed as a fixture: no test may shell out to it.
    #[test]
    fn submit_infers_audio_from_each_extension() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let cases: [(&str, &[u8]); 5] = [
            ("tone.wav", &wav(1.0, 48_000)),
            ("tone.mp3", include_bytes!("fixtures/tone.mp3")),
            ("tone.flac", include_bytes!("fixtures/tone.flac")),
            ("tone.ogg", include_bytes!("fixtures/tone.ogg")),
            ("tone.opus", include_bytes!("fixtures/tone.opus")),
        ];
        for (name, bytes) in cases {
            let p = d.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            let r = ok(&db, &["submit", s(&p)]);
            let id = r["id"].as_str().unwrap().to_string();
            let (kind, files) = stored(&db, &id);
            assert_eq!(kind, "audio", "{name} did not infer audio");
            assert_eq!(files.len(), 1, "{name} stored {} files", files.len());
            assert_eq!(files[0].0, "tone.ogg", "{name} path");
            assert_eq!(files[0].1, "audio/ogg; codecs=opus", "{name} media type");
            assert_ne!(
                files[0].2 as usize,
                bytes.len(),
                "{name} stored as submitted"
            );
        }
    }

    /// CAI-15: a `.opus` holding two sequential segments stores as one joined
    /// audio clip, not an exit 4.
    #[test]
    fn submit_joins_chained_opus_segments() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let p = d.path().join("chained.opus");
        std::fs::write(&p, include_bytes!("fixtures/chained.opus")).unwrap();
        let r = ok(&db, &["submit", s(&p)]);
        let id = r["id"].as_str().unwrap().to_string();
        let (kind, files) = stored(&db, &id);
        assert_eq!(kind, "audio", "chained opus did not infer audio");
        assert_eq!(files.len(), 1, "chained opus stored {} files", files.len());
        assert_eq!(files[0].0, "chained.ogg", "stored path");
        assert_eq!(files[0].1, "audio/ogg; codecs=opus", "media type");
    }

    /// CAI-4#1 second half and #4: stdin needs `--kind` and `--name`, and the
    /// name's stem is what the stored Ogg keeps.
    #[test]
    fn submit_from_stdin_and_get_writes_the_ogg() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let o = stdin_bytes(
            &db,
            &["-", "--kind", "audio", "--name", "x"],
            &wav(1.0, 48_000),
        );
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
        let id: String = serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (kind, files) = stored(&db, &id);
        assert_eq!(kind, "audio");
        assert_eq!(files[0].0, "x.ogg");

        // `get --out` writes the converted file; `get` alone does not print it.
        let got = run(&db, &["get", &id]);
        assert_error(&got, Category::Usage);
        let out = d.path().join("out");
        let l = ok(&db, &["get", &id, "--out", s(&out)]);
        assert_eq!(l["files"][0]["path"], "x.ogg");
        assert_eq!(l["files"][0]["media_type"], "audio/ogg; codecs=opus");
        let written = std::fs::read(out.join("x.ogg")).unwrap();
        assert_eq!(written.len() as i64, files[0].2);
        assert_eq!(&written[..4], b"OggS");
    }

    #[test]
    fn get_help_names_audio() {
        let out = cairn().args(["get", "--help"]).output().unwrap();
        assert_eq!(out.status.code(), Some(0));
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("audio"), "{text}");
    }

    /// The transport cap is checked before anything is decoded, and the CLI
    /// says so with the same message the API returns as a 422 (CAI-4#3).
    #[test]
    fn over_cap_stdin_submit_exits_four_naming_the_cap() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let big = vec![0u8; 100 * 1024 * 1024 + 1];
        let o = stdin_bytes(&db, &["-", "--kind", "audio", "--name", "big"], &big);
        assert_error(&o, Category::Invalid);
        let err = String::from_utf8_lossy(&o.stderr);
        // belay's `ByteSource` reports the ceiling without the byte counts
        // (BELAY_FINDINGS.md, "Text arguments", gap 5).
        assert!(err.contains("over the size limit"), "{err}");
        // Refused while reading stdin, before the database is opened.
        assert!(!db.exists());
    }

    /// A file over the cap is refused from metadata, without reading it.
    #[test]
    fn over_cap_file_submit_exits_four() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let p: PathBuf = d.path().join("huge.wav");
        let f = std::fs::File::create(&p).unwrap();
        f.set_len(100 * 1024 * 1024 + 1).unwrap();
        drop(f);
        let o = run(&db, &["submit", s(&p)]);
        assert_error(&o, Category::Invalid);
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("100 MiB"),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    /// CAI-14#1: the file `get --out` writes can be fed straight back in. Each
    /// round trip costs one generation of lossy coding, but the stored Artifact is
    /// still one Ogg Opus file of the same length.
    #[test]
    fn resubmitting_a_retrieved_clip_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let p = d.path().join("tone.wav");
        std::fs::write(&p, wav(1.0, 48_000)).unwrap();
        let id = ok(&db, &["submit", s(&p)])["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (_, first) = stored(&db, &id);
        assert_eq!(first[0].1, "audio/ogg; codecs=opus");

        let out = d.path().join("out");
        ok(&db, &["get", &id, "--out", s(&out)]);
        let back = out.join("tone.ogg");
        let id2 = ok(&db, &["submit", s(&back)])["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (kind, files) = stored(&db, &id2);
        assert_eq!(kind, "audio");
        assert_eq!(files.len(), 1, "re-submit stored {} files", files.len());
        assert_eq!(files[0].0, "tone.ogg");
        assert_eq!(files[0].1, "audio/ogg; codecs=opus");

        let first_blob = stored_bytes(&db, &id);
        let second_blob = stored_bytes(&db, &id2);
        assert!(second_blob.starts_with(b"OggS"), "stored file is not Ogg");
        assert_ne!(
            second_blob, first_blob,
            "the retrieved file was stored without re-encoding"
        );
        // The last page's granule position is the sample count the stream
        // declares, so equal positions mean the round trip kept the length
        // exactly (CAI-14#2).
        assert_eq!(
            last_page_granule(&first_blob),
            last_page_granule(&second_blob),
            "a round trip changed the clip's declared length"
        );
    }

    /// The bytes of an Artifact's first revision's only file, from the store.
    fn stored_bytes(db: &Path, id: &str) -> Vec<u8> {
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.query_row(
            "SELECT b.bytes FROM revision_files f
             JOIN blobs b ON b.sha256 = f.sha256
             WHERE f.artifact_id = ?1 AND f.revision = 1 ORDER BY f.path LIMIT 1",
            [id],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .unwrap()
    }

    /// The absolute granule position of the last Ogg page, found by walking the
    /// pages rather than searching for the capture pattern inside payloads.
    fn last_page_granule(bytes: &[u8]) -> i64 {
        let mut pos = 0usize;
        let mut gp = -1i64;
        while pos + 27 <= bytes.len() && &bytes[pos..pos + 4] == b"OggS" {
            gp = i64::from_le_bytes(bytes[pos + 6..pos + 14].try_into().unwrap());
            let segs = bytes[pos + 26] as usize;
            if pos + 27 + segs > bytes.len() {
                break;
            }
            let body: usize = bytes[pos + 27..pos + 27 + segs]
                .iter()
                .map(|&s| s as usize)
                .sum();
            pos += 27 + segs + body;
        }
        gp
    }

    /// A non-audio Kind still cannot cross the per-file limit, and now says so
    /// after the read rather than during it (CAI-4 decision 4).
    #[test]
    fn oversized_markdown_still_names_the_per_file_limit() {
        let d = tempfile::tempdir().unwrap();
        let db = d.path().join("c.db");
        let p = d.path().join("big.md");
        std::fs::write(&p, vec![b'a'; 10 * 1024 * 1024 + 1]).unwrap();
        let o = run(&db, &["submit", s(&p)]);
        assert_error(&o, Category::Invalid);
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("per-file limit of 10 MiB"),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

mod env_vars {
    use super::{Category, assert_error, cairn};
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    /// Start `serve` on a free UI port with `env` set, read its startup line,
    /// then kill it. Panics if `serve` does not reach the point of printing.
    fn serve_startup(env: &[(&str, &str)]) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cairn();
        for (k, v) in env {
            c.env(k, v);
        }
        let mut child = c
            .arg("--db")
            .arg(dir.path().join("s.db"))
            .args(["serve", "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .expect("startup line");
        child.kill().ok();
        child.wait().ok();
        assert!(!line.is_empty(), "serve printed no startup line");
        serde_json::from_str(&line).expect("startup JSON")
    }

    /// Run `view` against a database that cannot exist, so only the URL/port
    /// logic runs.
    fn view(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
        let mut c = cairn();
        for (k, v) in env {
            c.env(k, v);
        }
        c.args(["--db", "/nonexistent/dir/x.db", "view"]).args(args);
        c.output().unwrap()
    }

    /// Run `serve` to completion (it must fail fast before binding).
    fn serve_exit(env: &[(&str, &str)]) -> std::process::Output {
        let dir = tempfile::tempdir().unwrap();
        let mut c = cairn();
        for (k, v) in env {
            c.env(k, v);
        }
        c.arg("--db")
            .arg(dir.path().join("c.db"))
            .args(["serve", "--port", "0"])
            .output()
            .unwrap()
    }

    /// The text a successful run printed on stdout.
    fn stdout(out: &std::process::Output) -> String {
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    #[test]
    fn empty_port_is_unset_for_view() {
        let out = stdout(&view(&["abc1"], &[("CAIRN_PORT", "")]));
        assert_eq!(out.trim_end(), "http://127.0.0.1:7878/a/abc1");
    }

    #[test]
    fn empty_url_is_unset_for_view() {
        let with_var = stdout(&view(&["abc1"], &[("CAIRN_URL", "")]));
        let without_var = stdout(&view(&["abc1"], &[]));
        assert_eq!(with_var, without_var);
        assert_eq!(without_var.trim_end(), "http://127.0.0.1:7878/a/abc1");
    }

    #[test]
    fn unparsable_port_exits_two_naming_the_variable() {
        let out = view(&["abc1"], &[("CAIRN_PORT", "not-a-port")]);
        assert_error(&out, Category::Usage);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("CAIRN_PORT"),
            "{out:?}"
        );
    }

    #[test]
    fn empty_content_port_is_unset_for_serve() {
        // An empty CAIRN_CONTENT_PORT used to exit 2 ("invalid value ''"). Now it
        // is unset, so the default rule gives a second free port beside --port 0.
        let s = serve_startup(&[("CAIRN_CONTENT_PORT", "")]);
        let ui = s["ui"].as_str().unwrap();
        let content = s["content"].as_str().unwrap();
        assert!(ui.starts_with("http://127.0.0.1:") && content.starts_with("http://127.0.0.1:"));
        assert_ne!(ui, content);
    }

    #[test]
    fn empty_bind_is_unset_and_defaults_to_loopback() {
        let s = serve_startup(&[("CAIRN_BIND", "")]);
        assert!(s["ui"].as_str().unwrap().starts_with("http://127.0.0.1:"));
    }

    #[test]
    fn empty_advertise_host_is_unset() {
        // An empty CAIRN_ADVERTISE_HOST used to count as set and fail the
        // non-loopback-bind check. Unset now, so a loopback server starts.
        let s = serve_startup(&[("CAIRN_ADVERTISE_HOST", "")]);
        assert!(s["ui"].as_str().unwrap().starts_with("http://127.0.0.1:"));
    }

    #[test]
    fn empty_reviewer_is_unset_and_uses_the_default_name() {
        let s = serve_startup(&[("CAIRN_REVIEWER", "")]);
        assert_eq!(s["reviewer"], "reviewer");
    }

    #[test]
    fn unparsable_content_port_exits_two_naming_the_variable() {
        let out = serve_exit(&[("CAIRN_CONTENT_PORT", "not-a-port")]);
        assert_error(&out, Category::Usage);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("CAIRN_CONTENT_PORT"),
            "{out:?}"
        );
    }

    #[test]
    fn unparsable_bind_exits_two_naming_the_variable() {
        let out = serve_exit(&[("CAIRN_BIND", "not-an-ip")]);
        assert_error(&out, Category::Usage);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("CAIRN_BIND"),
            "{out:?}"
        );
    }

    // Precedence pins: an explicit empty value stated on the command line still
    // reaches the tool unchanged (belay's rule), so it outranks the variable.
    #[test]
    fn explicit_empty_reviewer_reaches_the_tool() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = cairn()
            .arg("--db")
            .arg(dir.path().join("s.db"))
            .args(["serve", "--port", "0", "--reviewer-name", ""])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut line)
            .unwrap();
        child.kill().ok();
        child.wait().ok();
        let s: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(s["reviewer"], "");
    }
}

mod usage {
    use super::{Category, assert_error, assert_exit, cairn};

    /// A nameless call must not touch the database or detect a project, so point
    /// it at an impossible db and clear the rest of the role/env state.
    fn cairn_no_env() -> std::process::Command {
        let mut c = cairn();
        for v in [
            "CAIRN_ROLE",
            "CAIRN_AUTHOR",
            "CAIRN_SESSION",
            "CLAUDE_CODE_SESSION_ID",
            "CAIRN_DB",
            "CAIRN_PROJECT",
            "HOME",
            "XDG_DATA_HOME",
        ] {
            c.env_remove(v);
        }
        c.env("CAIRN_DB", "/nonexistent-dir-for-test/cairn.db");
        c
    }

    fn run(args: &[&str]) -> std::process::Output {
        let mut c = cairn_no_env();
        c.args(args);
        c.output().unwrap()
    }

    fn assert_help_on_stdout(args: &[&str], first_line: &str, usage: &str, listed: &str) {
        let out = run(args);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        assert_exit(&out, Category::Usage.exit());
        assert!(
            stdout.starts_with(first_line),
            "args {args:?} stdout should start with the about line: {stdout}"
        );
        assert!(
            stdout.contains(usage),
            "args {args:?} stdout missing usage line `{usage}`: {stdout}"
        );
        // A populated Commands: block proves this is full help, not a one-line
        // usage summary.
        assert!(
            stdout.contains("Commands:") && stdout.contains(listed),
            "args {args:?} stdout missing the command list entry `{listed}`: {stdout}"
        );
        assert_eq!(stderr, "", "args {args:?} wrote to stderr");
    }

    #[test]
    fn no_command_prints_help_on_stdout() {
        for args in [vec![], vec!["--json"], vec!["--text"]] {
            assert_help_on_stdout(
                &args,
                "Review Artifacts with agents",
                "Usage: cairn [OPTIONS] [COMMAND]",
                "submit",
            );
        }
    }

    #[test]
    fn bare_group_prints_group_help_on_stdout() {
        for args in [vec!["comment"], vec!["comment", "--json"]] {
            assert_help_on_stdout(
                &args,
                "Comments and Threads",
                "Usage: cairn comment [OPTIONS] [COMMAND]",
                "resolve",
            );
        }
    }

    #[test]
    fn bare_group_stdout_matches_help_flag() {
        // Regression guard for CAI-58: bare `cairn comment` must print the same
        // bytes as `cairn comment --help`, including all seven global flags.
        let bare = run(&["comment"]);
        let help = run(&["comment", "--help"]);
        assert_exit(&bare, Category::Usage.exit());
        assert_eq!(
            String::from_utf8_lossy(&bare.stdout).as_ref(),
            String::from_utf8_lossy(&help.stdout).as_ref(),
            "bare `cairn comment` stdout differs from `cairn comment --help`"
        );
        assert_eq!(
            String::from_utf8_lossy(&bare.stderr),
            "",
            "stderr not empty"
        );
    }

    #[test]
    fn help_never_lands_in_an_error_body() {
        // The nameless calls above put nothing on stderr at all.
        for args in [
            vec![],
            vec!["--json"],
            vec!["--text"],
            vec!["comment"],
            vec!["comment", "--json"],
        ] {
            let out = run(&args);
            assert_eq!(
                String::from_utf8_lossy(&out.stderr),
                "",
                "args {args:?} wrote to stderr"
            );
        }
        // A real usage error stays compact: the one-line usage plus a tip is
        // allowed, but the multi-line help (the Commands: block and the about
        // line) must not appear in the JSON error body.
        for args in [vec!["submitt"], vec!["comment", "ad"]] {
            let out = run(&args);
            assert_error(&out, Category::Usage);
            let message = json(&out.stderr)["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            assert!(
                !message.contains("Commands:"),
                "args {args:?} leaked the command list into an error: {message}"
            );
            assert!(
                !message.contains("Review Artifacts with agents")
                    && !message.contains("Comments and Threads"),
                "args {args:?} leaked the about line into an error: {message}"
            );
        }
    }

    fn json(b: &[u8]) -> serde_json::Value {
        serde_json::from_slice(b).unwrap()
    }
}
