# Belay port findings

## Belay findings

Each entry is one problem on the belay side (or a port-side gap belay could close). Evidence is in the
sections below: "Text arguments (CAI-28)", "Parity log (CAI-26)", "Parity (CAI-36)" and the CAI-22 ticket
comments. The findings were recorded against belay de39ed5 and 471d7ce (`crates/belay-cli/src/text.rs`);
belay itself was not changed by the port. Cairn's pin is belay 579eeeb9 (Cargo.toml in ffcff7d, the flake input
in 9a7ecec), which brings bcfb889 (`env_flag!` and `stated`) and 579eeeb (`belay_test::run_in_terminals`).
Since the original write-up belay has closed Findings 7 and 11 and answered the tool-flag half of Finding 2.
Findings 8 and 9 are review notes from CAI-29 and CAI-30 whose evidence is the commit messages and
`src/scope.rs` (`src/config.rs` was removed by the port).

### Finding 1: global_args! has no extension point

- **Tried**: add a cairn-specific global `--project` flag next to belay's generated global flags.
- **Expected**: `belay_cli::global_args!` lets a tool append its own global args.
- **Happened**: the macro generates a fixed `GlobalArgs` and cannot be extended, so `project` is declared on `Cli`
  beside `GlobalArgs` (`src/cli.rs:36-38` for the comment, `src/cli.rs:64-81` for `Cli`). Still open at the pin:
  the only arm of `global_args!` matches a prefix plus an optional `human =` (`crates/belay-cli/src/global.rs:85-86`
  at 579eeeb9), so there is no way to add fields.
- **Suggested fix**: let `global_args!` accept extra fields, or provide a derive that flattens tool-specific globals.
- **Workaround**: `project` sits beside `GlobalArgs` in `Cli`. Works, but it is not documented as a "global" flag.

### Finding 2: clear_empty_vars does not exist

- **Tried**: preserve cairn's "empty environment variable means unset" behavior by calling the belay helper named in the design notes.
- **Expected**: a `clear_empty_vars` function in belay.
- **Happened**: no such function exists in belay code (absent at 579eeeb9 and at belay HEAD). `Env` already treats
  an empty value as unset for the variables it reads.
- **Answered for a tool's own flags**: after the write-up, bcfb889 added `env_flag!` and `stated`
  (`crates/belay-cli/src/flag.rs:37`, `:100` at 579eeeb9): a flag whose value may also come from the tool's own
  environment variable, empty counting as unset. That is what CAI-38 used (f2af287): `src/cli.rs:42-48` declares
  seven such flags and `stated` resolves them (`src/lib.rs:54-59`, `:106-107`, `src/cli.rs:408`).
- **Suggested fix**: correct the design notes; the helper is still missing if a tool needs to clear *other*
  variables' empty values.
- **Workaround**: none needed for belay-read variables. Cairn rejects an empty `--project` itself
  (`src/cli.rs:402-409`).

### Finding 3: finish() cannot be wired until Render and Categorize exist

- **Tried**: make belay's `Cli::parse` and `finish` the front door of `main` in CAI-22, before the result types were ported.
- **Expected**: `finish` could be adopted first and the output and error types ported later.
- **Happened**: `finish` requires `Render` and `Categorize` for the tool, so the front door could only be partly wired until CAI-25 and CAI-26.
- **Suggested fix**: document the ordering in the port guide, or offer a minimal passthrough that accepts a plain error type.
- **Workaround**: port in the order parse (CAI-22), Categorize (CAI-25), Render and Report (CAI-26).

### Finding 4: usage and error JSON is nested and the clap prefix is dropped

- **Tried**: keep the old stderr shape `{"code","message"}` and the clap `error: ` prefix.
- **Expected**: the tool controls the error body.
- **Happened**: belay emits `{"error":{"code","message"}}` (`ErrorBody`) and drops the `error: ` prefix. Usage errors had this shape from CAI-22, runtime errors from CAI-26.
- **Suggested fix**: none for belay if the shape is intended. Document it as a contract in the port guide so each tool updates its docs and skill text at once.
- **Workaround**: `docs/cli.md`, `skill/purpose.md` and `tests/cli.rs` were updated to the new shape (see "Parity log (CAI-26)").

### Finding 5: belay dependencies track branch = main

- **Tried**: depend on belay crates from Git.
- **Expected**: a tag or release to pin.
- **Happened**: `Cargo.toml` uses `git = , branch = "main"` for all belay crates, so a belay push changes cairn's build when `Cargo.lock` is refreshed. The unused-dependency warnings also appeared between CAI-22 and the tickets that used each crate.
- **Suggested fix**: publish tagged releases of the belay crates. Done: the annotated tag `v0.1.0` exists in the
  local clone and is on GitHub (`git ls-remote --tags origin` -> `refs/tags/v0.1.0` = 3c9b058, peeling to ce81bd9;
  `gh api repos/jeffutter/belay/tags` lists `v0.1.0`), tagged 2026-12-02.
- **Workaround** (the interim until CAI-59 switches the pins): `Cargo.toml` names an exact rev
  (`rev = "579eeeb9..."`, `Cargo.toml:10-15` and `:47`) for all seven belay deps, and `belayPinCheck` in `flake.nix`
  fails `nix flake check` unless `Cargo.lock`, the flake input (`flake.nix:19`) and the reusable-workflow refs name
  that same revision. CAI-59 moves those four pin sites to `tag = "v0.1.0"`; ce81bd9 (the tag) is four commits
  past the pin, so that switch is a real code bump, not a rename.

### Finding 6: error format follows the stdout format

- **Tried**: print errors as text while stdout was JSON (and the reverse) through `Cli::parse`.
- **Expected**: errors format independently of stdout.
- **Happened**: the error format is chosen from the same decision as stdout (`src/main.rs`), so there is one switch, not two.
- **Suggested fix**: document it. Add a separate error format only if a tool needs it.
- **Workaround**: none. Cairn accepts one switch (same precedence as the removed `output::decide`).

### Finding 7: ByteSource::resolve reads stdin eagerly and cannot say whether the path is "-"

- **Tried**: check "submitting from stdin requires --kind and --name" before reading stdin.
- **Expected**: a query for whether the source is stdin before `resolve`.
- **Happened**: `ByteSource` had no such query and `resolve` read stdin eagerly (up to 100 MiB), so a producer on
  the pipe was drained before the check ran in `logic::submit`. Same exit 2.
- **Closed**: bcfb889 added `ByteSource::is_stdin()` and `path()` (`crates/belay-cli/src/text.rs:625`, `:631` at
  579eeeb9). Cairn asks before resolving: `src/lib.rs:125` calls `logic::check_stdin_args(path.is_stdin(), ...)`
  (`src/logic.rs:151-162`) before `resolve`, from CAI-52 (0614e2a).
- **Suggested fix**: done - `ByteSource::is_stdin()`.

### Finding 8: empty PATH is rejected only with clap's generic wording

- **Tried**: `cairn submit ""` and `cairn edit <id> ""`.
- **Expected**: belay's field-specific wording for an empty input.
- **Happened**: exit 2 from clap's PathBuf parser: "a value is required for '<PATH>'". Reproduced at 0deef9e.
- **Suggested fix**: give `ByteSource::arg` a custom parser that names the field. Still open: `arg` builds the
  plain `.value_parser(value_parser!(PathBuf))` (`crates/belay-cli/src/text.rs:648-653` at 579eeeb9).
- **Workaround**: none needed. The test was removed in the cleanup because belay owns the behavior.

### Finding 9: TooLong has no byte counts

- **Tried**: over-limit comment body, and stdin over the 100 MiB transport ceiling.
- **Expected**: a message with the limit and the size, as `limits::check_comment` and the old CLI gave.
- **Happened**: `TextCause::TooLong` prints "body: the input is over the size limit" (or "path: ..."), exit 4, with no counts.
- **Suggested fix**: carry the limit and observed size in `TooLong`. Still open: `TooLong` is a dataless variant
  (`crates/belay-cli/src/text.rs:140`, raised at `:164-167` at 579eeeb9).
- **Workaround**: `comments::add` still runs `check_comment` for API and UI callers. The test `over_cap_stdin_submit_exits_four_naming_the_cap` asserts the new text.

### Finding 10: PositionalText help shows the required body as [BODY]

- **Tried**: `cairn comment add --help` and the generated skill reference.
- **Expected**: `<BODY>` for a required argument.
- **Happened**: the usage line is `cairn comment add [OPTIONS] <TARGET> <BODY|--body-file <PATH>>`; the help's
  Arguments list still renders `[BODY]` (optional brackets), because the file flag can stand in for the body, so
  clap leaves the positional itself not-required (`Shape::SOLE_ARG` is false, `crates/belay-cli/src/text.rs:292`
  at 579eeeb9) while the ArgGroup carries the requirement. Clap still refuses a missing body with exit 2.
- **Suggested fix**: render a required-by-either-source argument distinctly in the Arguments list too, such as
  `<BODY | --body-file FILE>`.
- **Workaround**: cairn's generated skill reference prints the choice form instead (`<BODY|--body-file <PATH>>`,
  since CAI-32 d57bf79: `src/snapshots/cairn__skill__tests__full_output_snapshot.snap:187`). The surface that
  still shows the optional-looking form is the Arguments list of `cairn comment add --help`.

### Finding 11: terminal refusal for "submit -" is untestable in cairn

- **Tried**: `submit -` with a terminal on stdin (`TextCause::Terminal`, exit 2).
- **Expected**: a way to simulate a terminal.
- **Happened**: the cairn test harness had no pty and belay had no injectable terminal check for downstream tests.
- **Closed**: 579eeeb added `belay_test::run_in_terminals` (`crates/belay-test/src/pty.rs:110`), which attaches
  real ptys to chosen streams. Cairn tests the refusal with it (`tests/cli.rs:46`, `:214`, the test at `:231`),
  from CAI-53 (2aced9f).
- **Suggested fix**: done - `run_in_terminals` in `belay-test`.

### Finding 12: eager database path resolution fails database-free commands

- **Tried**: `cairn skill` with `HOME`, `XDG_DATA_HOME` and `CAIRN_DB` unset (CAI-29 review).
- **Expected**: exit 0, as the old binary did for commands that never open the database.
- **Happened**: belay-sqlite path resolution runs before dispatch, so exit 8 `storage` "cannot locate the database: set --db, CAIRN_DB, XDG_DATA_HOME or HOME" (the old binary exited 0 using a relative database). Reproduced at 0deef9e: `env -i target/debug/cairn skill` gives exactly that, exit 8.
- **Suggested fix**: resolve the database path lazily, when a command opens it. Still open: CAI-44 changed which commands *open* the database, not when the path is resolved (`belay_sqlite::resolve_path` still runs while building the context, `src/cli.rs:399`).
- **Workaround**: none. Only an environment without HOME and XDG is affected.

### Finding 13: explicit --project still needs git

- **Tried**: `--project <path>` with git missing from PATH (CAI-30 review).
- **Expected**: an explicit path never runs git.
- **Happened**: `select()` in `src/scope.rs` runs `belay_git::detect(cwd)` first, so it exits 8 when git is missing. (`CAIRN_PROJECT=""` now means unset, a deliberate change.)
- **Suggested fix**: skip detection when the caller supplied the project explicitly. Still open after CAI-50:
  `none` and a bare name return early without git (`src/scope.rs:99-103`), but the unset form and an explicit
  path share one `detect(cwd)` (`src/scope.rs:104-105`).
- **Workaround**: none. The case needs a machine without git.

### Finding 14: a failed server ask is now exit 8 and stale-socket handling changed

- **Tried**: `view --url` when the `serve` socket is stale or missing (CAI-31).
- **Expected**: the old exit 1 `unexpected`.
- **Happened**: `belay-discovery` classifies the failure as `storage`, exit 8, and handles a stale socket itself.
- **Suggested fix**: document the category for discovery failures in the port guide.
- **Workaround**: none. Docs and tests were updated.

### Finding 15: skill --check output and the stale EXIT_CODES reference

- **Tried**: `cairn skill --check` after CAI-32.
- **Expected**: the exit-code table still comes from `error::EXIT_CODES`.
- **Happened**: the table now comes from belay-skill, and `CLAUDE.md:32` named `error::EXIT_CODES` (stale). `skill --check` output is now printed.
- **Suggested fix**: done on the cairn side; belay needs no change. `CLAUDE.md:32` now attributes the CLI exit codes to belay's `Categorize` and the skill's exit table to belay-skill; `grep EXIT_CODES` over CLAUDE.md and src is empty.
- **Outstanding outside the repo**: `~/.config/home-manager/modules/home/languages/ai/skills/maintainer-review/references/cairn.md:13` still says exit 6 for an edit conflict (it is 5); it lives outside this repo and was not edited.

### Finding 16: reading the baseline database with sqlite3 removes its -wal and -shm files

- **Tried**: two read-only `sqlite3` calls on `backup.db` for the CAI-36 parity run.
- **Expected**: no filesystem change in the baseline directory.
- **Happened**: as the last connection to close, sqlite3 removed the empty `backup.db-wal` and `backup.db-shm`. The data file sha256 is unchanged.
- **Suggested fix**: none in belay. Open baseline copies only, or use `immutable=1`.
- **Workaround**: all runs used copies. The data file is byte identical.

### Finding 17: ScopeReport cannot show a Project cairn resolved from --project

- **Tried**: building `cairn doctor` on belay's `Diagnostics` (CAI-43).
- **Expected**: the `scope` part to report the Project the call actually uses.
- **Happened**: `belay_git::Scope::report` only carries what git detected in the cwd (`none`, `checkout` or `worktree`). It cannot hold a bare `--project <name>` selection, nor the root a `--project <path>` names, so cairn's doctor can only show the cwd's git scope; `--project` changes what a command sees without changing that line. Still open at the pin: `ScopeReport { kind, root, worktree }` is unchanged (`crates/belay-core/src/diagnostics.rs:55-60` at 579eeeb9) and `report` maps only the git detection (`crates/belay-git/src/lib.rs:38-50`).
- **Suggested fix**: let `ScopeReport` carry the selection the tool actually resolved, not only the git detection.
- **Workaround**: `docs/cli.md` says which part is which, so a reader knows `scope` is the cwd's git scope.

#### Behaviour changes, not findings

- `CAIRN_AGENT` became `CAIRN_AUTHOR` (the leftover uses were fixed in CAI-36).
- The skill's maintainer-review reference (`references/cairn.md:13`) says exit 6. The edit conflict is exit 5 now. It lives outside the repo and was not edited.

## Audit results

- Caller audit ("Empty-path callers"): no caller passes an empty `--db` or path on purpose. Only `CAIRN_DB=""` or an unset interpolated variable can, and an empty path is rejected at parse.
- Stored paths ("Stored paths (CAI-21)", "Resolved in CAI-30"): foreign key check is clean. 1 stored root, `/home/jeffutter/windmill` with NULL worktree, equals the new scope rule.
- The Mac database was not checked.

## Not verified

- The Mac database (not reachable from this machine).
- `nix flake check` and crane vendoring of the git dependencies (CAI-22), and the CI workflows (CAI-35), were not run.
- The Herdr mod was not run (only read for exit-code handling).
- The home-manager maintainer-review file was not edited.
- Findings 12 and 13 were re-checked at 0deef9e (12 reproduced live with `env -i target/debug/cairn skill`,
  13 read from `src/scope.rs`). Finding 14 still rests on the CAI-31 review notes and the one-off runs recorded
  there.

## Empty-path callers

Scope: after the port, an empty `--db`, `submit PATH` or `edit ID PATH` is rejected at parse. Before the port
(fedfe13) an empty `--db` (flag or `CAIRN_DB=""`) fell through to the default database (`src/config.rs:10-22`,
`non_empty` at `src/config.rs:5-7`; the file was removed by the port).
Searched: `grep -rIn -e '--db' -e 'CAIRN_DB'` over `/home/jeffutter/src/cairn` (excluding `target/`,
`.git/`) and `/home/jeffutter/.config/home-manager`, plus `cairn submit|edit` callers in skills, the Herdr
mod, demo, tests, CI and nix. `~/.config/home-manager` has no `--db`/`CAIRN_DB` hit; its only cairn
touchpoints are package/skill/mod wiring (`modules/home/languages/ai.nix:181-183,934,987,1867`) and the
maintainer-review reference below.

Verdict "can be empty" means the call site as written could pass an empty value. "cannot" is followed by the reason.
No call site was found that passes an empty value on purpose except the tests marked below.

### Parser and resolver (the code the port changes)

Line numbers are the pre-port locations (fedfe13); the files moved or changed since.

| file:line | what | verdict |
| --- | --- | --- |
| src/cli.rs:49 (pre-port; `--db` is declared by belay's `global_args!` since CAI-45) | clap `--db` with `env = "CAIRN_DB"`; `CAIRN_DB=""` in the environment is an empty `--db` | can be empty (any process env); the port must reject it, and the launchd/systemd units set a nonempty value so they are unaffected |
| src/config.rs:9-22 (removed by the port) | `resolve_db_path` treats empty flag/env as unset | can be empty; behavior removed |
| src/config.rs:31-38 (removed by the port) | `resolve_db_path_from_env` also reads `CAIRN_DB` directly | can be empty; same |
| src/cli.rs:347,356,372,384,388,396 (pre-port) | unit tests passing `--db /d.db` or `/d` | cannot (nonempty literals) |

### Nix, services, CI

| file:line | what | verdict |
| --- | --- | --- |
| nix/home-module.nix:24 | `cairnDb = "${config.xdg.dataHome}/cairn/cairn.db"` | cannot (always has the `/cairn/cairn.db` suffix) |
| nix/home-module.nix:78 | launchd `EnvironmentVariables.CAIRN_DB = cairnDb` | cannot |
| nix/home-module.nix:91 | systemd `Environment = [ "CAIRN_DB=${cairnDb}" ]` | cannot |
| nix/home-module.nix:22 | comment only | not a caller |
| flake.nix:133 | check reads `CAIRN_DB` back from the launchd config | cannot (derived from `cairnDb`) |
| flake.nix:166 | check greps for `CAIRN_DB=` in the systemd unit | cannot (it only greps the unit text) |
| .github/workflows/{ci,cd,audit}.yml | no `--db`, `CAIRN_DB`, `submit` or `edit` invocation (cd.yml:62-72 only strips and tars the binary) | cannot (no callers) |

### Demo scripts

| file:line | what | verdict |
| --- | --- | --- |
| demo/env.sh:5 | `export CAIRN_DB="$DEMO_DIR/.work/cairn.db"`; `DEMO_DIR` is computed from `BASH_SOURCE` at line 3 | cannot (nonempty suffix even if `DEMO_DIR` were empty) |
| demo/seed.sh:25 | `submit() { ... cairn --json submit "$@" ...}` passes caller args as PATH | cannot as called: every call (lines 37-43) passes a literal path. An empty `"$@"` would need a new call site |
| demo/seed.sh:48 | `echo "seeded ($stage): $CAIRN_DB"` | not a caller (echo) |
| demo/video/serve.py:12,18 | `cairn --db str(db) serve` / `status` | cannot (`str(Path)` of a path argument, never empty; callers pass `DB`) |
| demo/video/scripts/claude.py:22,28,87 | `DB = VIDEO.parent / ".work/cairn.db"` then `--db str(DB)` | cannot |
| demo/video/scripts/kinds.py:16,20,23 | `DB = Path("/private/tmp/cairn-demo/.work/cairn.db")` then `--db str(DB)` | cannot (literal) |
| demo/video/herdr/capture.py:26 | `CAIRN_DB=str(D / "cairn.db")` in the child env | cannot |
| demo/video/herdr/capture.py:48 | wrapper script `CAIRN_DB={D}/cairn.db exec ...` | cannot (`D` is a literal `Path`) |
| demo/video/herdr/capture.py:56 | `cairn --json submit docs/checkout-flow.mmd` | cannot (literal path) |
| demo/video/herdr/capture.py:180 | types `cairn submit plan.md` | cannot (literal) |
| demo/video/herdr/capture.py:196 | `cairn edit <plan> plan.md --base 1 ...` | cannot (`plan` is an id from an earlier submit; `plan.md` literal) |
| demo/video/scripts/cli-work.py:22 | types `cairn edit $id docs/plan.md ...` into a shell | can be empty only for the ID (`$id` unset), not the PATH, which is a literal. Not a path hit |

### Skills and docs that tell agents to run cairn

| file:line | what | verdict |
| --- | --- | --- |
| skill/workflow.md:4,16 | `cairn submit plan.md`, `cairn edit abc123 plan.md ...` | cannot (literal examples; also parsed against the clap tree by a test) |
| skill/kinds.md:10-13 | `cairn submit diagram.mmd` etc. | cannot (literals) |
| skill/sections.md:11 | `cairn edit abc123 storage.md --section ...` | cannot (literal) |
| src/snapshots/cairn__skill__tests__full_output_snapshot.snap:23-79 | generated copy of the above | cannot |
| src/snapshots/cairn__skill__tests__full_output_snapshot.snap:110 | `--db <DB>` help line `[env: CAIRN_DB]` | not a caller; changes if the port changes the help text, so the snapshot needs review |
| ~/.config/home-manager/modules/home/languages/ai/skills/maintainer-review/references/cairn.md:12 | `cairn submit <path> --name "<name>"`, `<path>` is `WORK/<file>` chosen by the agent | can be empty only if an agent interpolates an unset variable; the instructions give a concrete file, so risk is low |
| ~/.config/home-manager/modules/home/languages/ai/skills/maintainer-review/references/cairn.md:13 | `cairn edit <id> <path> --base <revision>` | same as above |
| herdr/cairn/RECIPE.md:58 | prose mention of submit/edit | not a caller |
| README.md:115,124,201, docs/cli.md:6,8,23, docs/architecture.md:8,44,54, CLAUDE.md:34 | docs | not callers. docs/cli.md:6,8 show `<path|dir|->` and should say a path may not be empty |
| .wayfinder/map.md:40,49 and .wayfinder/tickets/{cli-surface,config-and-data-locations,project-and-worktree-scoping}.md and backlog/tasks/task-1 (lines 24,26) and backlog/tasks/task-31 (line 21) | planning text | not callers; task-1 criterion 5 (line 26) and config-and-data-locations ("empty values count as unset" lineage) describe the behavior being removed |

### Herdr mod

| file:line | what | verdict |
| --- | --- | --- |
| herdr/cairn/mods/cairn/main.js:219 | `BINS = ["@cairn@", "cairn"]` | cannot (literal) |
| herdr/cairn/mods/cairn/main.js:319,415,442,447,449,454,455,504,713 | calls `cairn` with subcommands `comment`, `list`, `get`, `embeds`, `outline`, `view`; never `--db`, `submit` or `edit`; no `--db`, so it relies on the inherited `CAIRN_DB` | cannot pass an empty PATH or `--db`; inherits `CAIRN_DB` from the Herdr process environment, which is the launchd/systemd value or unset (not empty) in normal setups |
| herdr/cairn/mods/cairn/main.js:504 | `get ... --out dir` | `--out` is not a submit/edit PATH or `--db`. `dir` is a temp dir the mod builds. Out of scope |

### Tests (these are the ones the port must keep working)

| file:line | what | verdict |
| --- | --- | --- |
| tests/cli.rs:46,56 and the repeats at 552/562, 912/922, 1107/1117, 1837/1845, 2223/2232, 2606/2615, 3398/3407 | helper `cairn()` removes `CAIRN_DB` then `.arg("--db").arg(db)` with a `tempdir().join("c.db")` path | cannot (always a tempdir path) |
| tests/cli.rs:2887, 2972, 3051, 3183, 3458 | same pattern, `--db` with a tempdir path | cannot |
| tests/cli.rs:3120 | `--db /nonexistent/dir/x.db view` | cannot (nonempty literal; deliberately nonexistent, not empty) |
| tests/embeds.rs:23 | `c.env("CAIRN_DB", db)` with `db` from a tempdir | cannot |
| tests/embeds.rs:60-68, tests/cli.rs (all `submit`/`edit` calls, e.g. 72, 282, 449, 2278, 3232) | PATH is a tempdir file or a literal | cannot |
| tests/cli.rs:449 | `["submit", "missing.md"]` | cannot (nonempty, intentionally missing) |
| tests/cli.rs:1202 | `comment add <id> ""` (empty comment body, exit 2) | not a path argument; unaffected |
| tests/cli.rs:2048 | `--project` loops over `["none", ""]` | not `--db` or a submit/edit PATH; unaffected, but shows the repo already tests an empty-string flag |
| tests/cli.rs:3157 | `get`/ref parse loop over `["abc@0", "abc@x", "", "a/b"]` | an empty artifact reference, not `--db` or a PATH. Unaffected |

Result: no existing caller passes an empty `--db`, `CAIRN_DB` or submit/edit PATH today. The paths that reach the new rejection are a process
environment with `CAIRN_DB=""`, or an agent interpolating an unset variable into a path (maintainer-review
reference). No test passes an empty `--db`, `submit` or `edit` path, so the port must add the rejection tests
itself.

## Stored paths (CAI-21)

Read-only audit of a copy of the workstation backup (`/home/jeffutter/belay-baseline/workstation/cairn/backup.db`), copied to
`$TMPDIR/belay-baseline/cairn.db` (outside the repo). sha256 of the original before and after, and of the copy, is identical:
`0cd789d447e40b04ca474b9fdbc8d31cf90adeb3e4ee9706e9dad2e6b00b3567`. The `-wal` file is 0 bytes, so it was not copied. All queries
used `sqlite3 -readonly`.

### Foreign keys

```
$ sqlite3 $TMPDIR/belay-baseline/cairn.db "PRAGMA foreign_key_check"
(no output, exit 0)
```

Empty output means no foreign key violations.

### Stored paths

```
$ sqlite3 $TMPDIR/belay-baseline/cairn.db "SELECT DISTINCT project_root, worktree FROM artifacts"
/home/jeffutter/windmill|
```

`SELECT project_root, typeof(worktree), worktree, count(*) FROM artifacts GROUP BY 1,2,3` gives
`/home/jeffutter/windmill|null||4`: 4 artifacts, `worktree` is SQL NULL (not an empty string).

Rule used (src/scope.rs `parse_rev_parse` lines 36-62, `normalize_root` lines 85-104): root is the parent of a git common dir named
`.git`, else the toplevel; canonicalized; worktree is set only when toplevel != root. Checked with `test -e`, `realpath` and
`git -C <path> rev-parse --path-format=absolute --git-common-dir --show-toplevel`.

| project_root | worktree | artifacts | exists | realpath | git common dir / toplevel | derived root, worktree | verdict |
| --- | --- | --- | --- | --- | --- | --- | --- |
| /home/jeffutter/windmill | NULL | 4 | yes | /home/jeffutter/windmill (equal) | /home/jeffutter/windmill/.git, /home/jeffutter/windmill | /home/jeffutter/windmill, none | same |

Result: 0 rows differ, 0 missing, 1 same. No linked worktree appears in the backup, so the separate-git-dir / `core.worktree` case is not
exercised by this data. NULL worktree matches what the rule yields (none); belay should compare NULL, not empty string.

### Resolved in CAI-30

`src/scope.rs` now detects through `belay_git::detect`. Recomputed for the one audited row on this machine:

```
$ git -C /home/jeffutter/windmill rev-parse --is-bare-repository --show-toplevel --git-dir --git-common-dir
false
/home/jeffutter/windmill
.git
.git
```

Not bare, git-dir == common-dir, so `Scope::Checkout { root: /home/jeffutter/windmill }`, worktree null. That equals the stored
`/home/jeffutter/windmill|NULL`: same, 0 rows differ. No row has a linked worktree, so the separate-git-dir case (no scope) is covered
only by the unit test `linked_worktree_of_a_separate_git_dir_has_no_scope`. The backup db was not touched.

### Mac database

Unchecked. It is not reachable from this machine, so none of the findings above apply to it.

### Untouched

The original `backup.db` was not modified: sha256 `0cd789d4...b3567` before and after. The Mac database was not accessed.

## Parity log (CAI-26: Report and Render)

Old binary: `target/debug/cairn` built at 5927e34 (before the port), copied aside. New binary: the same build
after the port. Each binary ran on its own copy of one database (one markdown Artifact with a Comment, one
svg diagram Artifact), `CAIRN_PROJECT=none`, with `--json` and with `--text`. stdout, stderr, exit code and
the files written by `--out` were diffed with `diff -r`.

Identical in both formats: `list`, `get <markdown>`, `get <diagram>`, `get <diagram> --out o`,
`get <diagram> --render`, `outline`, `embeds`, `comment list <id>`, `comment list`,
`comment list <id> --wait --timeout 1` (exit 7 kept), `comment add`, `edit`, `view`, `view --url`,
`get <markdown> --out` (error), text-format errors.

Deliberate differences:

- JSON errors on stderr are `{"error":{"code","message"}}` (belay's `ErrorBody`), not `{"code","message"}`.
  Usage errors already had this shape since CAI-22. `docs/cli.md`, `skill/purpose.md` (so the skill
  snapshot and its hash) and `tests/cli.rs` were updated.
- Usage error text names the binary `cairn` from `TOOL`, not argv[0] (only visible here because the old
  copy was renamed `old-cairn`).
- The `cairn skill` hash changes only because of the `purpose.md` sentence above.

Format rule: belay's `decide` has the same precedence as the removed `output::decide` (flags, `CAIRN_FORMAT`,
agent marker, terminal) and the same four markers, so detection is unchanged.

## Text arguments (CAI-28)

`comment add` takes `PositionalText<Body>` (`src/cli.rs`, limit `limits::MAX_COMMENT_BYTES`); `submit` and
`edit` take `ByteSource` (limit `limits::MAX_AUDIO_INPUT_BYTES` at `resolve`). The adapter (`src/lib.rs`)
resolves them with one `belay_cli::Input::stdin()` and hands `logic.rs` a `Source` or a `String`, so
`logic.rs` still never reads stdin. The belay lines below were read at checkout de39ed5,
`crates/belay-cli/src/text.rs`; cairn's pin is now 579eeeb9.

Behaviour changes:

- Comment text from stdin or `--body-file` loses one trailing newline (`\r\n` too); `printf 'hi\n\n'` stores
  `hi\n`. Inline text is kept as given.
- Empty or newline-only stdin for a comment is a usage error, exit 2 (`TextCause::Empty`, text.rs:183).
  Before, it posted whatever `comments::add` accepted.
- Non-UTF-8 comment text is `invalid`, exit 4 (was usage, exit 2).
- A non-UTF-8 submit/edit file path is accepted; its file name is used lossily, so `submit` of such a file
  needs `--name`.

Gaps:

1. The expected gap did not occur: an empty `PATH` is rejected at parse. `ByteSource::arg` uses
   `value_parser!(PathBuf)` (`ByteSource::arg`) and clap's PathBuf parser refuses an empty value ("a value is
   required for '<PATH>'", exit 2). Verified with `cairn submit ""` and `cairn edit <id> ""`; tests in
   clap (the cairn test was later removed). No cairn code needed. The message is clap's
   generic one, not belay's field wording.
2. `ByteSource` could not say whether the path is `-` before `resolve`, and `resolve` read stdin eagerly
   (text.rs, `ByteSource::resolve`). cairn used to check "submitting from stdin requires --kind and --name"
   before it read stdin; stdin was read first and the check followed in `logic::submit`. Same exit 2, but a
   producer on the pipe was drained first (up to 100 MiB). belay has since exposed `is_stdin()` - see the closed
   Finding 7.
3. "directory or file or `-`" is expressible: `-` is read as `Source::Stdin`, any other path comes back
   unchecked as `Source::Path`, and cairn still does `is_dir`/`metadata` itself. The fixed help ("File,
   directory (html Bundle) or `-` for stdin") matches cairn's wording; the skill reference lost "an" in
   "(an html Bundle)" for `submit`. `edit --section` stays a plain `--section` string; nothing needed from belay.
4. A comment body over the limit is `TextCause::TooLong` ("body: the input is over the size limit", exit 4)
   without byte counts, not `limits::check_comment`'s message. `comments::add` still runs `check_comment`
   for API and UI callers (inline text up to the limit passes both).
5. Same for stdin over the audio transport ceiling: the CLI says "path: the input is over the size limit"
   instead of "100 MiB ... 104857601 bytes". It now happens before the database is opened. The API's 422
   message is unchanged. The test `over_cap_stdin_submit_exits_four_naming_the_cap` asserts the new text.
6. `PositionalText` rendered the body as `[BODY]` (optional brackets) in the generated skill reference
   although it is required: the file flag can stand in for it (`Shape::SOLE_ARG` is false for it). The skill
   reference now prints `<TARGET> <BODY|--body-file <PATH>>`; the help's Arguments list still shows `[BODY]`
   (see Finding 10); clap still refuses a missing body with exit 2.
7. `submit -` on a terminal is refused by `Input` (`TextCause::Terminal`, exit 2); not tested here because the
   test harness had no pty. belay's own tests covered it, and cairn now tests it too via `run_in_terminals`
   (see the closed Finding 11).

## Parity (CAI-36)

Provenance. Old binary: cairn 0.3.1 built at `fedfe13` (the last commit before the port) in a throwaway worktree outside
the repo, under `nix develop`, then the worktree was removed. New binary: HEAD `265a02b`, same build. Every case ran
once per binary, on its own fresh copy of `/home/jeffutter/belay-baseline/workstation/cairn/backup.db` (schema 3), with
`CAIRN_PROJECT=none`, `env -i`, and `CLAUDECODE=1` unless the case is about the marker. Each case starts by submitting
`baseline.md` and posting one reviewer Comment, and the saved `*.cmd` captures are replayed with their artifact id
replaced by that one. Ids, timestamps and the binary name are normalised before comparing. Terminal cases run under
`script` (stdin, stdout and stderr are a pty). The harness lived in the scratchpad and is not committed.

Database. sha256 of `backup.db` before and after: `0cd789d447e40b04ca474b9fdbc8d31cf90adeb3e4ee9706e9dad2e6b00b3567`
(unchanged). Side effect to report: the baseline directory's empty `backup.db-wal` and its `backup.db-shm` are gone.
Two read-only `sqlite3` calls on the original (to print the schema and `user_version`) opened it as the last connection,
and SQLite removes both files on close. The data file is byte identical; the wal was 0 bytes and the shm is rebuilt on
open. Nothing else read the original: all runs used copies.

Migration. After the replayed cases both copies are at `user_version` 4 with an identical `.schema` and identical row
counts (artifacts 5, revisions 5, comments 1, blobs 5, revision_files 5, embeds 0), and `foreign_key_check` is empty.
The one-transaction versus per-step migration difference is therefore invisible in the result, as the table row says.

Result: 79 cases, 23 identical, 56 differ, every difference mapped to one table row of belay-design.md "Behavior that
changes", plus one bug fixed (below).

### Bug found and fixed

`CAIRN_AGENT` became `CAIRN_AUTHOR` in the port, but the repo still used the old name in places that matter: the demo
scripts (`demo/seed.sh`, `demo/env.sh`, `demo/video/herdr/capture.py`) set it, so the new binary ignored it and the
author would be `agent` instead of `claude`; `docs/cli.md` and `docs/data-model.md` documented the old name; the test
helpers cleared only `CAIRN_AGENT`, so an inherited `CAIRN_AUTHOR` would leak into tests. All now say `CAIRN_AUTHOR`
(also the comment in `herdr/cairn/mods/cairn/main.js`, no code change). The regression test
`author_comes_from_cairn_author_not_cairn_agent` was removed in the cleanup commit.

### Table

| case | old exit | new exit | old output (start) | new output (start) | explaining row |
|---|---|---|---|---|---|
| `p-role-tty-agentflag` | 0 | 0 | `#1 IDX@1 highest_comment_id 1 {"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest` | `#1 IDX@1 highest_comment_id 1 {"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest` | same |
| `p-role-tty-author-env` | 0 | 0 | `#1 IDX@1 highest_comment_id 1 {"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest` | `#1 IDX@1 highest_comment_id 1 {"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest` | `CAIRN_AGENT` becomes `CAIRN_AUTHOR`; A person at a terminal becomes `reviewer` instead of `agent` |
| `p-role-tty-comment` | 0 | 0 | `#1 IDX@1 highest_comment_id 1 {"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest` | `#1 IDX@1 highest_comment_id 1 {"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest` | `CAIRN_AGENT` becomes `CAIRN_AUTHOR`; A person at a terminal becomes `reviewer` instead of `agent` |
| `p-tty-edit-stdin` | 0 | 2 | `IDX@2` | `error: path: cannot read standard input from a terminal` | `submit -` and `edit -` refuse to read from a terminal |
| `p-tty-list-agentflag` | 0 | 0 | `ID        KIND      NAME              REV  OPEN  AUTHOR  BYTES    UPDATED                 ` | `ID        KIND      NAME              REV  OPEN  AUTHOR  BYTES    UPDATED                 ` | same |
| `p-tty-list-marker-human` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `p-tty-list-marker` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `p-tty-list` | 0 | 0 | `ID        KIND      NAME              REV  OPEN  AUTHOR  BYTES    UPDATED                 ` | `ID        KIND      NAME              REV  OPEN  AUTHOR  BYTES    UPDATED                 ` | same |
| `p-tty-nonutf8-pipe` | 0 | 0 | `ID        KIND      NAME         REV  OPEN  AUTHOR  BYTES  UPDATED                   PROJE` | `ID        KIND      NAME         REV  OPEN  AUTHOR  BYTES  UPDATED                   PROJE` | same |
| `p-tty-submit-stdin` | 0 | 2 | `ID@1` | `error: path: cannot read standard input from a terminal` | `submit -` and `edit -` refuse to read from a terminal |
| `r-edit-conflict` | 6 | 5 | `{"code":"conflict","message":"stale base: you edited from @1 but latest_revision is 2, wri` | `{"error":{"code":"conflict","message":"stale base: you edited from @1 but latest_revision ` | Conflict moves from 6 to 5, timeout from 5 to 7, errors nest |
| `r-list-all-json` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `r-list-all-text` | 0 | 0 | `ID        KIND      NAME              REV  OPEN  AUTHOR  BYTES    UPDATED                 ` | `ID        KIND      NAME              REV  OPEN  AUTHOR  BYTES    UPDATED                 ` | same |
| `r-list-ok` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `r-submit-bad-diagram` | 4 | 4 | `{"code":"rejected_input","message":"mermaid: unsupported-diagram: No diagram type detected` | `{"error":{"code":"invalid","message":"mermaid: unsupported-diagram: No diagram type detect` | `rejected_input` becomes `invalid`, errors nest (exit 4 kept); oversize message is the CAI-28 text-limit wording: Long text fields gain a size limit |
| `r-submit-bad-flag-nomarker` | 2 | 2 | `{"code":"usage","message":"error: unexpected argument '--nope' found\n\n  tip: to pass '--` | `{"error":{"code":"usage","message":"unexpected argument '--nope' found\n\n  tip: to pass '` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `r-submit-bad-flag` | 2 | 2 | `{"code":"usage","message":"error: unexpected argument '--nope' found\n\n  tip: to pass '--` | `{"error":{"code":"usage","message":"unexpected argument '--nope' found\n\n  tip: to pass '` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `r-submit-missing-file` | 2 | 2 | `{"code":"usage","message":"cannot read absent.md: No such file or directory (os error 2)"}` | `{"error":{"code":"usage","message":"cannot read absent.md: No such file or directory (os e` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `r-submit-ok` | 0 | 0 | `{"id":"ID","revision":1,"ref":"ID@1"}` | `{"id":"ID","revision":1,"ref":"ID@1"}` | same |
| `r-submit-stdin-no-kind` | 2 | 2 | `{"code":"usage","message":"submitting from stdin requires --kind and --name"}` | `{"error":{"code":"usage","message":"submitting from stdin requires --kind and --name"}}` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `r-submit-stdin-ok` | 0 | 0 | `{"id":"ID","revision":1,"ref":"ID@1"}` | `{"id":"ID","revision":1,"ref":"ID@1"}` | same |
| `r-wait-not-found` | 3 | 3 | `{"code":"not_found","message":"no artifact zzzzzz"}` | `{"error":{"code":"not_found","message":"no artifact zzzzzz"}}` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `r-wait-ok` | 0 | 0 | `{"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"st` | `{"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"st` | same |
| `r-wait-timeout-text` | 5 | 7 | `highest_comment_id 1` | `highest_comment_id 1` | Conflict moves from 6 to 5, timeout from 5 to 7, errors nest |
| `r-wait-timeout` | 5 | 7 | `{"threads":[],"highest_comment_id":1}` | `{"threads":[],"highest_comment_id":1}` | Conflict moves from 6 to 5, timeout from 5 to 7, errors nest |
| `t-author-env-new` | 0 | 0 | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `CAIRN_AGENT` becomes `CAIRN_AUTHOR`; A person at a terminal becomes `reviewer` instead of `agent` |
| `t-author-env-old` | 0 | 0 | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `CAIRN_AGENT` becomes `CAIRN_AUTHOR`; A person at a terminal becomes `reviewer` instead of `agent` |
| `t-author-flag` | 0 | 0 | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | same |
| `t-edit-empty-path` | 2 | 2 | `{"code":"usage","message":"cannot read : No such file or directory (os error 2)"}` | `{"error":{"code":"usage","message":"a value is required for '<PATH>' but none was supplied` | An empty `--db`, `submit` path or `edit` path is rejected when parsed; An empty `--project` is replaced by `--project none` |
| `t-empty-db-env` | 0 | 0 | `{"artifacts":[]}` | `{"artifacts":[]}` | same |
| `t-empty-db-flag` | 0 | 2 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"error":{"code":"usage","message":"a value is required for '--db <DB>' but none was suppl` | An empty `--db`, `submit` path or `edit` path is rejected when parsed; An empty `--project` is replaced by `--project none` |
| `t-empty-project-env` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `t-empty-project-flag` | 0 | 2 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"error":{"code":"usage","message":"--project must not be empty; use '--project none' for ` | An empty `--db`, `submit` path or `edit` path is rejected when parsed; An empty `--project` is replaced by `--project none` |
| `t-exit3-status` | 3 | 3 | `{"code":"not_found","message":"no cairn server is running for W/t-exit3-status/c.db"}` | `{"error":{"code":"not_found","message":"no cairn server is running for W/t-exit3-status/c.` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `t-exit4-badsection` | 4 | 4 | `{"code":"rejected_input","message":"no section matches \"nope\"; available: Baseline; Base` | `{"error":{"code":"invalid","message":"no section matches \"nope\"; available: Baseline; Ba` | `rejected_input` becomes `invalid`, errors nest (exit 4 kept); oversize message is the CAI-28 text-limit wording: Long text fields gain a size limit |
| `t-exit4-invalid` | 4 | 4 | `{"code":"rejected_input","message":"mermaid: unsupported-diagram: No diagram type detected` | `{"error":{"code":"invalid","message":"mermaid: unsupported-diagram: No diagram type detect` | `rejected_input` becomes `invalid`, errors nest (exit 4 kept); oversize message is the CAI-28 text-limit wording: Long text fields gain a size limit |
| `t-exit5-conflict` | 6 | 5 | `{"code":"conflict","message":"stale base: you edited from @1 but latest_revision is 2, wri` | `{"error":{"code":"conflict","message":"stale base: you edited from @1 but latest_revision ` | Conflict moves from 6 to 5, timeout from 5 to 7, errors nest |
| `t-exit7-timeout` | 5 | 7 | `{"threads":[],"highest_comment_id":1}` | `{"threads":[],"highest_comment_id":1}` | Conflict moves from 6 to 5, timeout from 5 to 7, errors nest |
| `t-exit8-nodir` | 1 | 8 | `{"code":"unexpected","message":"cannot create /nonexistent/dir: Permission denied (os erro` | `{"error":{"code":"storage","message":"cannot create /nonexistent/dir: Permission denied (o` | Database busy moves from exit 1 to 8 / `unexpected` splits into `failure`, `storage` and `busy`, and storage errors move from exit 1 to 8 |
| `t-getout-existing-dir` | 1 | 4 | `{"code":"unexpected","message":"refusing to write: ./cover-seed-4.png is an existing direc` | `{"error":{"code":"refused","message":"refusing to write: ./cover-seed-4.png is an existing` | Refusals by `get --out` move from exit 1 to 4 |
| `t-getout-file` | 1 | 8 | `{"code":"unexpected","message":"cannot write baseline.md/cover-seed-4.png: Not a directory` | `{"error":{"code":"storage","message":"cannot write baseline.md/cover-seed-4.png: Not a dir` | Refusals by `get --out` move from exit 1 to 4 |
| `t-getout-nonempty` | 0 | 0 | `{"files":[{"path":"cover-seed-4.png","media_type":"image/png","size":2019235}]}` | `{"files":[{"path":"cover-seed-4.png","media_type":"image/png","size":2019235}]}` | same |
| `t-getout-symlink` | 1 | 4 | `{"code":"unexpected","message":"refusing to write: o/cover-seed-4.png is a symlink"}` | `{"error":{"code":"refused","message":"refusing to write: o/cover-seed-4.png is a symlink"}` | Refusals by `get --out` move from exit 1 to 4 |
| `t-help-comment-add` | 0 | 0 | `Add a Comment (a new Thread, or a reply with --reply)  Usage: BIN comment add [OPTIONS] <T` | `Add a Comment (a new Thread, or a reply with --reply)  Usage: cairn comment add [OPTIONS] ` | Help changes (`--body-file` and `[BODY]` are additive, CAI-28) |
| `t-help-comment-list` | 0 | 0 | `List Threads (open ones by default, on any Revision, stale included)  Usage: BIN comment l` | `List Threads (open ones by default, on any Revision, stale included)  Usage: BIN comment l` | Conflict moves from 6 to 5, timeout from 5 to 7 (exit number in the help text) |
| `t-help-comment-reopen` | 0 | 0 | `Reopen a resolved Thread  Usage: BIN comment reopen [OPTIONS] <THREAD_ID>  Arguments:   <T` | `Reopen a resolved Thread  Usage: BIN comment reopen [OPTIONS] <THREAD_ID>  Arguments:   <T` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-comment-reply` | 2 | 2 | `{"code":"usage","message":"error: unrecognized subcommand 'reply'\n\n  tip: a similar subc` | `{"error":{"code":"usage","message":"unrecognized subcommand 'reply'\n\n  tip: a similar su` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-comment-resolve` | 0 | 0 | `Resolve a Thread  Usage: BIN comment resolve [OPTIONS] <THREAD_ID>  Arguments:   <THREAD_I` | `Resolve a Thread  Usage: BIN comment resolve [OPTIONS] <THREAD_ID>  Arguments:   <THREAD_I` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-comment` | 0 | 0 | `Comments and Threads  Usage: BIN comment [OPTIONS] <COMMAND>  Commands:   add      Add a C` | `Comments and Threads  Usage: BIN comment [OPTIONS] <COMMAND>  Commands:   add      Add a C` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-delete` | 0 | 0 | `Delete Artifacts with all their Revisions  Usage: BIN delete [OPTIONS] <IDS>...  Arguments` | `Delete Artifacts with all their Revisions  Usage: BIN delete [OPTIONS] <IDS>...  Arguments` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-edit` | 0 | 0 | `Replace an Artifact's content with a new Revision and print its ref  Usage: BIN edit [OPTI` | `Replace an Artifact's content with a new Revision and print its ref  Usage: BIN edit [OPTI` | Conflict moves from 6 to 5, timeout from 5 to 7 (exit number in the help text) |
| `t-help-embeds` | 0 | 0 | `List a markdown Artifact's 'cairn:' embeds, resolved now, with line and alt text  Usage: B` | `List a markdown Artifact's 'cairn:' embeds, resolved now, with line and alt text  Usage: B` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-get` | 0 | 0 | `Print an Artifact's content: 'abc123' or 'abc123@2'  Usage: BIN get [OPTIONS] <TARGET>  Ar` | `Print an Artifact's content: 'abc123' or 'abc123@2'  Usage: BIN get [OPTIONS] <TARGET>  Ar` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-list` | 0 | 0 | `List Artifacts, newest activity first  Usage: BIN list [OPTIONS]  Options:       --kind <K` | `List Artifacts, newest activity first  Usage: BIN list [OPTIONS]  Options:       --db <DB>` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-outline` | 0 | 0 | `List a markdown Artifact's headings with their paths and sizes  Usage: BIN outline [OPTION` | `List a markdown Artifact's headings with their paths and sizes  Usage: BIN outline [OPTION` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-serve` | 0 | 0 | `Serve the web UI and the untrusted-content port (loopback unless --bind)  Usage: BIN serve` | `Serve the web UI and the untrusted-content port (loopback unless --bind)  Usage: BIN serve` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-skill` | 0 | 0 | `Print SKILL.md for agents to stdout (--check <PATH>: exit 1 if an installed copy is stale)` | `Print SKILL.md for agents to stdout (--check <PATH>: exit 1 if an installed copy is stale)` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-status` | 0 | 0 | `Ask the running 'cairn serve' for its URL and ports (exit 3 if none is running)  Usage: BI` | `Ask the running 'cairn serve' for its URL and ports (exit 3 if none is running)  Usage: BI` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help-submit` | 0 | 0 | `Store a new Artifact and print its ref  Usage: BIN submit [OPTIONS] <PATH>  Arguments:   <` | `Store a new Artifact and print its ref  Usage: BIN submit [OPTIONS] <PATH>  Arguments:   <` | Help changes: the `submit PATH` help says "html Bundle" instead of "an html Bundle" |
| `t-help-view` | 0 | 0 | `Print the web UI URL of an Artifact ('abc123' or 'abc123@2'), on the running server if the` | `Print the web UI URL of an Artifact ('abc123' or 'abc123@2'), on the running server if the` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-help` | 0 | 0 | `Review Artifacts with agents  Usage: BIN [OPTIONS] <COMMAND>  Commands:   serve    Serve t` | `Review Artifacts with agents  Usage: BIN [OPTIONS] <COMMAND>  Commands:   serve    Serve t` | Help changes: the shared flags have new help text and flags are listed in a new order (the old text echoed env values) |
| `t-json-text-flag` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `t-nomarker-unknown` | 2 | 2 | `{"code":"usage","message":"error: unrecognized subcommand 'nope'\n\nUsage: BIN [OPTIONS] <` | `{"error":{"code":"usage","message":"unrecognized subcommand 'nope'\n\nUsage: BIN [OPTIONS]` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `t-nonutf8-db-env` | 2 | 0 | `{"code":"usage","message":"error: invalid UTF-8 was detected in one or more arguments\n\nU` | `{"artifacts":[{"id":"ID","kind":"markdown","name":"baseline.md","latest_revision":1,"open_` | A `--db`, `submit` path or `edit` path that is not UTF-8 is accepted; A `CAIRN_DB` that is not UTF-8 is used instead of rejected |
| `t-nonutf8-db-flag` | 2 | 0 | `{"code":"usage","message":"error: invalid UTF-8 was detected in one or more arguments\n\nU` | `{"artifacts":[]}` | A `--db`, `submit` path or `edit` path that is not UTF-8 is accepted; A `CAIRN_DB` that is not UTF-8 is used instead of rejected |
| `t-oversize-comment` | 4 | 4 | `{"code":"rejected_input","message":"comment is 70000 bytes, over the per-Comment limit of ` | `{"error":{"code":"invalid","message":"body: the input is over the size limit"}}` | `rejected_input` becomes `invalid`, errors nest (exit 4 kept); oversize message is the CAI-28 text-limit wording: Long text fields gain a size limit |
| `t-project-none` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `t-role-agent-flag` | 0 | 0 | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | same |
| `t-role-marker-human` | 0 | 0 | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | `{"artifacts":[{"id":"IDX","kind":"markdown","name":"baseline.md","latest_revision":1,"open` | same |
| `t-role-piped-list` | 0 | 0 | `{"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"st` | `{"threads":[{"id":1,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"st` | same |
| `t-role-piped` | 0 | 0 | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | same |
| `t-skill` | 0 | 0 | `--- name: cairn description: Submit documents, diagrams, images and html pages to cairn fo` | `--- name: cairn description: Submit documents, diagrams, images and html pages to cairn fo` | The generated skill's command reference has a new layout (and the exit 5/6/7 and error-shape sentences in the prose) |
| `t-skillcheck-missing` | 1 | 1 | ` ` | `{"path":"nonexist.md","state":"missing"}` | `skill --check` prints its result: cairn's check is silent today |
| `t-skillcheck-stale` | 1 | 1 | ` ` | `{"path":"s.md","state":"different"}` | `skill --check` prints its result: cairn's check is silent today |
| `t-stdin-empty` | 2 | 2 | `{"code":"usage","message":"comment body is empty"}` | `{"error":{"code":"usage","message":"body: the input is empty"}}` | Comment text from standard input loses one trailing newline (empty stdin: CAI-28 text types, same exit 2) |
| `t-stdin-trailing-nl` | 0 | 0 | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | `{"id":2,"thread_id":2,"artifact_id":"IDX","revision":1,"latest_revision":1,"stale":false,"` | Comment text from standard input loses one trailing newline (empty stdin: CAI-28 text types, same exit 2) |
| `t-submit-empty-path` | 4 | 2 | `{"code":"rejected_input","message":"cannot infer a Kind from \"\": pass --kind"}` | `{"error":{"code":"usage","message":"a value is required for '<PATH>' but none was supplied` | An empty `--db`, `submit` path or `edit` path is rejected when parsed; An empty `--project` is replaced by `--project none` |
| `t-unknown-cmd` | 2 | 2 | `{"code":"usage","message":"error: unrecognized subcommand 'nope'\n\nUsage: BIN [OPTIONS] <` | `{"error":{"code":"usage","message":"unrecognized subcommand 'nope'\n\nUsage: BIN [OPTIONS]` | Errors nest: JSON error is `{"error":{"code","message"}}`, the clap `error: ` prefix is dropped (Conflict ... errors nest) |
| `t-version` | 0 | 0 | `cairn 0.3.1` | `cairn 0.3.1` | same |

unexplained rows: 0

Notes on the mapping.

- "Errors nest" is also the row used for the dropped `error: ` prefix of clap messages in JSON usage errors. The table
  row does not name the prefix; it is a consequence of belay's `ErrorBody` carrying clap's message without the prefix.
- `--project ""` is refused with "use `--project none`" rather than silently replaced. The table row says "replaced by
  `--project none`" and reads as the callers' change; the refusal is the intended, tested behaviour (CAI-30).
- The empty-stdin comment (exit 2, new wording), the oversize comment wording ("body: the input is over the size
  limit") and `comment add --body-file` come from CAI-28 (`ByteSource`/`PositionalText`); they are listed under that
  section's Behaviour changes and Gaps, not as table rows. Exit codes are unchanged for all three, and `--body-file`
  only adds a flag.
- Cases that are identical on purpose and cover table rows: `CLAUDECODE` marker JSON versus text on a terminal
  (`p-tty-list*`: both text on a pty, both JSON with the marker), `--role agent` comment on a terminal, the empty
  `CAIRN_DB`/`CAIRN_PROJECT` environment variables (`t-empty-db-env`, `t-empty-project-env`; empty `CAIRN_DB` is still
  unset, and `CAIRN_PROJECT=` now means unset in both), `--version`, `--project none`.
- Rows without a case, and why: "Database busy ... HTTP 500 to 503" and the discovery errors need a running `serve`
  (covered by `error.rs:126` and `api.rs:1783` unit tests, not replayed here); "waits up to 30 seconds for another
  migrating process" and the Linux service unit rows are not CLI output; "Two more agent markers", the submodule and
  worktree scope rows and "unreadable working directory" belong to scree or to git layouts the baseline does not have;
  "Without `--db`, `CAIRN_DB`, `XDG_DATA_HOME` and `HOME`" is covered by a one-off run (old exit 0 with a relative
  database, new exit 8 `storage`, "cannot locate the database: set --db, CAIRN_DB, XDG_DATA_HOME or HOME"); a busy
  database by a one-off run holding a write lock (old exit 1 `unexpected` "database busy", new exit 8 `busy`); an
  existing foreign key violation by a one-off run on a schema 3 copy with one orphan comment (old exit 1, "foreign_key_check
  failed after artifacts rebuild: comments"; new exit 8 `storage`, "1 rows in ... break a foreign key, so it was not
  upgraded"; the file's sha256 is unchanged after both).

### Outside the repo (reported, not edited)

- `~/.config/home-manager/modules/home/languages/ai/skills/maintainer-review/references/cairn.md:13` says "On exit code
  6, another writer published a newer revision". The edit conflict is exit 5 now, so that skill never takes its conflict
  branch. It must say 5 (and still, never run `edit` without `--base`).
- Herdr mod `herdr/cairn/mods/cairn/main.js` (lines 302, 501, 530) only tests `code !== 0` and never branches on 5, 6 or
  7, and passes `--role reviewer --author reviewer`, so it is unaffected by the exit changes and the role change.
- `CAIRN_AGENT` in home-manager: no hits under `~/.config/home-manager`. In the repo the remaining hits are in
  `.wayfinder/tickets/*` (throwaway reference material) and in `BELAY_FINDINGS.md` itself.
