# Belay port findings

## Empty-path callers

Scope: after the port, an empty `--db`, `submit PATH` or `edit ID PATH` is rejected at parse. Today an
empty `--db` (flag or `CAIRN_DB=""`) falls through to the default database
(`src/config.rs:10-22`, `non_empty` at `src/config.rs:5-7`).
Searched: `grep -rIn -e '--db' -e 'CAIRN_DB'` over `/home/jeffutter/src/cairn` (excluding `target/`,
`.git/`) and `/home/jeffutter/.config/home-manager`, plus `cairn submit|edit` callers in skills, the Herdr
mod, demo, tests, CI and nix. `~/.config/home-manager` has no `--db`/`CAIRN_DB` hit; its only cairn
touchpoints are package/skill/mod wiring (`modules/home/languages/ai.nix:181-183,934,987,1867`) and the
maintainer-review reference below.

Verdict "can be empty" means the call site as written could pass an empty value. "cannot" is followed by the reason.
No call site was found that passes an empty value on purpose except the tests marked below.

### Parser and resolver (the code the port changes)

| file:line | what | verdict |
| --- | --- | --- |
| src/cli.rs:49 | clap `--db` with `env = "CAIRN_DB"`; `CAIRN_DB=""` in the environment is an empty `--db` | can be empty (any process env); the port must reject it, and the launchd/systemd units set a nonempty value so they are unaffected |
| src/config.rs:9-22 | `resolve_db_path` treats empty flag/env as unset | can be empty; behavior to remove |
| src/config.rs:31-38 | `resolve_db_path_from_env` also reads `CAIRN_DB` directly | can be empty; same |
| src/cli.rs:347,356,372,384,388,396 | unit tests passing `--db /d.db` or `/d` | cannot (nonempty literals) |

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
`logic.rs` still never reads stdin. belay lines below are in checkout de39ed5, `crates/belay-cli/src/text.rs`.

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
   `tests/cli.rs` (`empty_submit_and_edit_paths_exit_two`). No cairn code needed. The message is clap's
   generic one, not belay's field wording.
2. `ByteSource` cannot say whether the path is `-` before `resolve`, and `resolve` reads stdin eagerly
   (text.rs, `ByteSource::resolve`). cairn used to check "submitting from stdin requires --kind and --name"
   before it read stdin; now stdin is read first and the check follows in `logic::submit`. Same exit 2, but a
   producer on the pipe is drained first (up to 100 MiB). belay could expose `is_stdin()`.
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
6. `PositionalText` help renders the body as `[BODY]` (optional brackets) in the generated skill reference
   although it is required: the file flag can stand in for it (`Shape::SOLE_ARG` is false for it). Usage line
   is `cairn comment add [OPTIONS] <TARGET> [BODY]`; clap still refuses a missing body with exit 2.
7. `submit -` on a terminal is refused by `Input` (`TextCause::Terminal`, exit 2); not tested here because the
   test harness has no pty. belay's own tests cover it.
