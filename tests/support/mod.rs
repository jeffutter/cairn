//! One place that builds a command for cairn's integration tests.
//!
//! Every run of the binary goes through [`in_dir`] or [`with_db`], both built on
//! belay's isolation helper. Isolation removes what the calling session might
//! have set - the tool's own `CAIRN_*` variables, the agent markers, the terminal
//! and locale, and the git pointers - and starts the run in a directory the test
//! owns, so what a test checks cannot depend on where `cargo test` ran.
//!
//! The helpers keep the names the test modules used before (`base`, `run`,
//! `cmd`); only their bodies changed.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What cairn asks belay to remove beyond the list belay keeps.
///
/// `GIT_INDEX_FILE` is the one variable of the caller's repo that belay's list
/// does not name. Cairn's tests build fixtures with `git` in scratch repos, where
/// an inherited index would point them at the caller's. Proposing it upstream
/// would leave this empty.
const SCRUB: &[&str] = &["GIT_INDEX_FILE"];

/// `program` running in `dir`, seeing none of the caller's settings. Every
/// command this module hands out comes through here, so the scrubbing lives in
/// one place.
///
/// The tool named is cairn's, which decides the `CAIRN_*` prefix and the
/// database variable isolation pre-sets. For `git` those are inert: it reads none
/// of them, and the variables it does read - `GIT_DIR`, `GIT_WORK_TREE`,
/// `GIT_INDEX_FILE` - are on the remove list.
fn isolated(program: &Path, dir: &Path) -> Command {
    belay_test::isolated_command(program, &cairn::cli::TOOL, dir, SCRUB)
}

/// The built binary, running in `dir` and seeing none of the caller's settings.
///
/// `dir` must exist; isolation changes into it but creates nothing. Add
/// arguments, streams and `.env` overrides to the result - the last setting of a
/// variable wins, so one added here outranks what isolation pre-set.
pub fn in_dir(dir: &Path) -> Command {
    isolated(Path::new(env!("CARGO_BIN_EXE_cairn")), dir)
}

/// [`in_dir`] for a run whose database is `db`, named on the command line so it
/// outranks the `CAIRN_DB` isolation sets inside `dir`.
///
/// A database can sit in a directory the run cannot start in - one cairn is
/// expected to create, or one that is not a directory at all. Such a run starts
/// in the closest ancestor that exists, which is where [`run_dir`] looks.
pub fn with_db(db: &Path) -> Command {
    let mut c = in_dir(run_dir(db));
    c.arg("--db").arg(db);
    c
}

/// The directory to start a run against `db` in: the closest existing directory
/// on the path, skipping `db` itself. Tests that expect cairn to fail to open a
/// database still need a place to run, and cairn creates the directories below.
fn run_dir(db: &Path) -> &Path {
    db.ancestors()
        .skip(1)
        .find(|p| p.is_dir())
        .unwrap_or_else(|| panic!("no existing directory above {}", db.display()))
}

/// Run the built binary against `db` with `args` and return its output.
pub fn run(db: &Path, args: &[&str]) -> std::process::Output {
    with_db(db).args(args).output().unwrap()
}

/// `git` acting in `dir`, panicking with its stderr when the command fails.
///
/// The tests build their fixtures in scratch repos, and an inherited `GIT_DIR`,
/// work tree or index would point git at the repository the tests were started
/// from. Isolation removes those and puts `HOME` in a directory that does not
/// exist, which git tolerates. The settings give every fixture the same author,
/// allow a local path as a remote, and fix the branch name.
pub fn git(dir: &Path, args: &[&str]) {
    let out = isolated(Path::new("git"), dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("cannot run git in {}: {e}", dir.display()));
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The absolute path of `name`, found by scanning `PATH`.
///
/// A test that names a program inside a script it writes - the `git` shim of
/// `scoping::detection_runs_once_per_call` - needs the path rather than the name,
/// since the script runs with a `PATH` of its own. Spawning `which` to ask would
/// add a second program to the test's dependencies; the Nix sandbox that builds
/// `checks.*.nextest` does not necessarily provide one. Panics when `name` is
/// nowhere on `PATH`, so a missing tool reads as the cause of the failure.
pub fn program(name: &str) -> PathBuf {
    #[allow(
        clippy::disallowed_methods,
        reason = "a test resolving a tool needs the machine's PATH; the ban keeps src/ from reading ambient env"
    )]
    let path = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if is_executable(&candidate) {
            return candidate.canonicalize().unwrap_or(candidate);
        }
    }
    panic!("cannot find {name} on PATH: {}", path.to_string_lossy());
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}
