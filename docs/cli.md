# CLI

One binary, flat verbs for Artifacts plus a `comment` group. Every command except `serve` and `skill` opens sqlite directly through the core ([architecture.md](architecture.md)). Data rules (ids, Sections, limits, scoping) are in [data-model.md](data-model.md).

**Read and write commands.** A write command (`submit`, `edit`, `delete`, `comment add`, `comment resolve`, `comment reopen`) or `cairn serve` creates the database directory and schema on first use. The read-only commands that open the database (`list`, `get`, `outline`, `embeds`, `comment list`; the API GET handlers and the reviewer pages read through the same call) never create or migrate it: a missing file reads as an empty store (exit 0 for collections, exit 3 for a named id), and a stale one is refused with exit 8 and a storage error naming both versions. Three read-only commands do not open the database, so neither rule describes them. `doctor` reports the database part and exits 0 whichever state it finds, showing the resolved path, both versions and `problem` "missing" or "behind"; that report is where the refusal message sends you. `status` and `view` answer from server discovery alone: `status` exits 3 when no server is running for the path, `view` prints a URL, and neither looks at the schema.

```
cairn submit <path|dir|->      cairn comment add <id>[@rev] <body|->
cairn get <id>[@rev]           cairn comment list [<id>]
cairn edit <id> <path|->       cairn comment resolve <thread-id>
cairn outline <id>[@rev]       cairn comment reopen <thread-id>
cairn embeds <id>[@rev]        cairn serve
cairn list                     cairn skill
cairn delete <id>... --yes     cairn view <id>[@rev]
cairn status
cairn doctor
```

## Global flags

| Flag | Env | Default / fallback |
| --- | --- | --- |
| `--role agent\|reviewer` | `CAIRN_ROLE` | `agent` |
| `--author <name>` | `CAIRN_AUTHOR` | `agent` (or `reviewer` for that role) |
| `--session <label>` | `CAIRN_SESSION`, then `CLAUDE_CODE_SESSION_ID` | none |
| `--db <path>` | `CAIRN_DB` | `$XDG_DATA_HOME/cairn/cairn.db` |
| `--project <path-or-name>` | `CAIRN_PROJECT` | detected from the cwd |
| `--json` / `--text` | `CAIRN_FORMAT=json\|text` | decided per [Output contract](#output-contract) |

Role is attribution only: both roles may run every command, including `delete`.

### Scoping

`--project` takes a root path (value starts with `/`, replaces the detected root; the name comes from its last segment) or a name. A name is accepted on reads as a filter and rejected on writes (`submit` exits 2). `none` disables detection for the call (and `CAIRN_PROJECT=none` does too, without running git). An empty `--project ''` is a usage error (exit 2); an empty `CAIRN_PROJECT` counts as unset. There is no worktree override; the worktree comes from the cwd. Detection and defaults are in [data-model.md](data-model.md#project-and-worktree-scope). `list` and `comment list` also take `--all-projects`, `--all-worktrees` and `--project-root <path>` (narrows when a name maps to several roots; conflicts with `--all-projects`). `--all-projects` does not widen the worktree rule: other Projects' linked-worktree Artifacts stay hidden unless `--all-worktrees` is also given.

## Output contract

Every command's result is one typed value that is rendered as JSON or as text by belay (`belay_cli::Cli::emit` / `finish`); the result types derive `Report` where they are defined and implement `Render` in `src/output.rs`. The format is decided once per stream by `belay_core::decide`; first match wins:

1. `--json` or `--text` (global; giving both exits 2).
2. `CAIRN_FORMAT=json|text` (any other non-empty value exits 2).
3. An agent session: any of `AI_AGENT`, `CLAUDECODE`, `CLAUDE_CODE_ENTRYPOINT`, `PI_CODING_AGENT` set to a non-empty value gives JSON. Claude Code sets the first three; pi sets `AI_AGENT=pi` and `PI_CODING_AGENT=true` (pi.dev/docs/latest/environment-variables). For another harness, export `CAIRN_FORMAT=json` there (the marker list is belay's `AGENT_MARKERS`).
4. Otherwise text if the stream is a terminal, JSON if not (a pipe, a file, captured output).

Errors on stderr use the same decision with stderr's terminal-ness: JSON `{"error": {"code", "message"}}` with a stable `code` shared with the API, or on a terminal (and with `--text` / `CAIRN_FORMAT=text`) one line `error: <message>`. Exit codes do not depend on the format. A parse error that happens before the flags are known uses the environment and stderr only.

A call that names no command (`cairn`, or a bare group like `cairn comment`) prints the full help to standard output and exits 2, whatever the format; the help is never part of an error body.

JSON shapes are the same serialized core types the API returns. `get` prints raw content (markdown or diagram source) in every mode; only the file list of an image, html, diagram or audio `get --out` follows the format. `view` prints the URL and `skill` prints SKILL.md in every mode.

Text forms:

| Command | Text |
| --- | --- |
| `submit`, `edit` | the ref: `4hk8zc4q@1` |
| `list` | the table described under [list](#list) |
| `delete` | `deleted <id> <id>...` |
| `outline` | one line per heading, indented by level: full path, then `(N bytes)` |
| `embeds` | one line per embed: `L<line> cairn:<id>[@N] <kind>[/<format>]`, then `-> @<rev>` (unpinned) or `dangling` |
| `get --out` | `path  media_type  N bytes` per file |
| `comment add` | `#12 abc123@2` (`#13 reply in #12 abc123@2` for a reply, `(stale, latest is @3)` appended when stale), then `highest_comment_id N` |
| `comment resolve`, `reopen` | `#12 abc123@2 resolved` (or `open`) |
| `comment list` | `highest_comment_id N`, then one line per Thread (`#id ref status author location [role]: first line`) with its replies indented below |
| `serve` startup | `ui`, `content` and `reviewer` lines |
| `status` | `ui` and `content` lines |
| `doctor` | one line each for role, format, database, scope and server, then the version and db tool fields |

## Exit codes

Belay's `EXIT_TABLE` (crate `belay-core`) is the one table. It drives the CLI error handling and the generated skill, so they cannot disagree. Each error code belongs to one exit status, through belay's `Category`.

| Code | Meaning |
| --- | --- |
| 0 | Success |
| 1 | Unexpected error, or a check that found problems (`failure`) |
| 2 | Malformed command line or request (`usage`), including `delete` without `--yes` |
| 3 | Missing target or no running server (`not_found`), including a write to a deleted Artifact and `status` with no running server |
| 4 | Content rejected, or a rule forbids the action (`invalid`, `refused`): limits, bad Kind, missing embed target, invalid Mermaid, ambiguous or missing Section; `get --out` through a symlink or a file/directory clash |
| 5 | Another writer got there first (`conflict`): `edit --base` named a stale Revision |
| 6 | A program cairn needs is missing or cannot run (`unavailable`): git, for project detection (including git refusing the repository) |
| 7 | Timed out, and a result is printed: `comment list --wait` with nothing new |
| 8 | Database, schema or file system error (`storage`, `busy`), including a database busy past the 5 s timeout (`busy`) |

`cairn skill --check <path>` is a check, so it exits 1 (a finding, not an error) when the installed skill is `different` or `missing`, and 0 when `current`; in JSON mode it prints `{"path", "state"}`.

## Commands

### submit

`submit <path|dir|->` creates an Artifact and its Revision 1. A directory is an html Bundle and needs `index.html` at its root; a single `.html` file is stored as `index.html`. Symlinks are rejected. `edit` accepts a directory for an html Artifact and resubmits the whole Bundle; unchanged files share blobs. Stdin (`-`) needs `--kind` and `--name` (refused before stdin is read), and an empty path is refused at parse (exit 2); a non-UTF-8 file name is accepted but then needs `--name`. Otherwise `--kind` is inferred from the extension ([data-model.md](data-model.md#kinds-and-files)); A diagram needs `--format mermaid|svg`: `.mmd` implies mermaid, `.svg` and stdin need it explicitly (`--format` alone implies `--kind diagram`), and it is rejected for other Kinds. Audio (`.wav`, `.mp3`, `.flac`, `.opus`, `.ogg`, `.oga`) is decoded and re-encoded to Ogg Opus before it is stored, under the name's stem plus `.ogg`, so what lands is much smaller than what you submitted; one input file may be up to 100 MiB, over which the command exits 4 naming the cap. Feeding a clip back in works: an `.ogg` that is already Ogg Opus is decoded and re-encoded like any other input, so `get --out` followed by `submit` on the same file keeps its length and costs one generation of lossy coding. An `.opus` holding several sequential segments (RFC 7845 §9, e.g. clips joined with `cat`) is stored as one joined clip when every segment has the same channel count; a second bitstream sharing the pages exits 4. Invalid Mermaid exits 4 with Pele's code and message (`mermaid: syntax: ...`); malformed SVG exits 4. `edit` re-validates against the format stored at creation. Local images are not uploaded or rewritten: submit an image or clip as its own Artifact and embed it as `cairn:<id>` or `cairn:<id>@<n>`; a markdown `submit` or `edit` whose embed names a missing Artifact or Revision, or a markdown or html Artifact, exits 4. There is no inline-string flag. Prints the new `abc123@1`.

### edit

- `edit <id> <path|->` replaces the whole document.
- `edit <id> --section "A > B" <path|->` replaces a Section (markdown only).
- Both create a new Revision of the latest and print the new `abc123@4`.
- `--base <rev>` refuses a stale base with exit 5.
- `--addresses 12,14` posts "addressed in abc123@4" in each named Thread as the new Revision's author and role, on the Thread's own Revision. It never resolves a Thread. Ids are checked before anything is written and the replies share the Revision's transaction: an unknown id exits 3, a reply or another Artifact's comment exits 2, and neither leaves a Revision.

### get and outline

`get <id>[@rev]` prints markdown or diagram source. `image`, `html` and `audio` need `--out <dir>` (exit 2 without it), write each file at its relative path and print `{"files": [{"path", "media_type", "size"}]}`; an audio Artifact writes its one converted `.ogg`; A `diagram` with `--out <dir>` writes the rendered SVG as `diagram.svg` (mermaid rendered as for `--render`, an svg diagram as stored; the stored source is never written) and prints the same file list; `--out` is rejected for markdown (exit 2). Existing regular files in `--out` are overwritten; symlinks below `--out` and file/directory clashes are refused (exit 4) before anything is written; a failed write is a file system error (exit 8). `--section` is markdown only. `get --render` prints a diagram as SVG without a server: a mermaid diagram is rendered with the same renderer the content origin uses (a render failure exits 4, as at submit), an svg diagram is printed as stored. It exits 2 for other Kinds and conflicts with `--out` and `--section`. `outline <id>[@rev]` prints `{"sections": [{"path": "A > B", "level": 2, "line": 5, "bytes": 120}]}`, one entry per heading in document order; `line` is the 1-based line where the heading starts; `bytes` is the Section's size including children. A path that is not unique as a suffix carries `#n` (`Notes#2`) so it can be passed straight to `--section`. In a path, `\`, `>` and a `#` before trailing digits are backslash-escaped (`Issue \#12`, `A \> B`) so every printed path resolves to its own Section. `edit <id> --section "A > B" <path|->` replaces that Section; the new text must start with a heading line of the same level, contain no shallower heading, and not change the structure of the rest of the document (e.g. an unclosed code fence). `--base` works with it.

### embeds

`embeds <id>[@rev]` prints `{"embeds": [...]}`, one entry per `![alt](cairn:ID[@N])` reference (image syntax, whatever the target's Kind) of a markdown Revision, in document order, so a client does not have to parse markdown. Each entry has `ordinal`, `line` (1-based line of the reference in the stored text), `alt`, `target_id`, `pinned`, `target_revision`, `kind`, `format` (null unless the target is a diagram) and `dangling`. `target_revision` is the pinned N, or for an unpinned reference the target's current latest Revision resolved when the command runs (the rule the web UI uses, see [web-ui.md](web-ui.md)); it can differ from what the `embeds` table recorded at submit. `dangling` is true when the target Artifact or pinned Revision no longer exists, and then `target_revision`, `kind` and `format` are null. Only image syntax counts: references in code spans or fences are not reported. Non-markdown Artifacts exit 4, as with `outline`.

### list

Newest activity first. Each row: id, Kind, name, latest Revision, open Thread count, author, stored bytes, last-updated time, and project and worktree.

Output is `{"artifacts": [...]}` (the API envelope is `{"items": [...]}`; the row type is the same). Stored bytes is the sum of the distinct blobs any Revision of the Artifact references. `--session` (the global flag, not the `CLAUDE_CODE_SESSION_ID` fallback) and `--mine` match the Session or author of the latest Revision (the one the author column shows); `--mine` uses the caller's Session if it has one, else its author. `--older-than` takes `30d`, `12h`, `90m`, `45s` or `2w` and compares last-updated. `--text` (a global flag) prints a table with columns: id, kind, name, rev, open, author, bytes, updated, project, worktree (`-` for null).

Filters: `--kind`, `--session`, `--mine`, `--open` (only Artifacts with an open Thread), `--older-than <duration>`, `--limit` (default 50), plus the scoping flags above. No cursor in v1. Defaults to the detected scope; unscoped outside a project.

### delete

`delete <id>... --yes`. Several ids; no prompt and no TTY detection. Removes everything for each Artifact in one transaction ([data-model.md](data-model.md#revisions)). Without `--yes` it exits 2; an unknown id exits 3 and deletes nothing. Prints `{"deleted": [ids]}`.

### comment

- `comment add <id>[@rev] <body|->` or `--body-file <path|->` (exactly one of the two) with `--lines a-b` and, for markdown, `--section "A > B"`. `--reply <comment-id>` replies in a Thread and takes no locator. Text read from stdin or `--body-file` loses one trailing newline, and empty text is refused (exit 2); a body over 64 KiB or not UTF-8 exits 4. These stdin errors are reported by belay's text types and do not give byte counts. A body that is really `-` can only be posted with `--body-file`. A positional body shaped like a long flag (`--word` or `--word=...`) is a usage error unless it follows `--`: `cairn comment add <id> -- --verbose`.
- `comment resolve <thread-id>` and `comment reopen <thread-id>`.
- `comment list [<id>]` shows open Threads, on any Revision, for the caller's Artifacts: with an explicit `--session` it is the Artifacts that Session made any Revision of (project ignored); with none (the env fallback Session does not filter) it falls back to the same scope as `list` and takes the same two widening flags. `--all` includes resolved Threads. `--since <id>` returns only Threads holding a Comment newer than the id (the whole Thread, replies included), the incremental view; the open/`--all` rule still applies on top, so a new reply in a resolved Thread surfaces only with `--all`. With an explicit `<id>` the Session scope is ignored. `--lines` takes `a-b` or a single line; a reply (`--reply <root-comment-id>`) conflicts with both locators. `--wait` blocks until there is something new, `--timeout <secs>` (default 60).
- Output includes `highest_comment_id`, the highest id ever issued (it does not drop when an Artifact is deleted); every read returns it so the Agent passes it as the next `--since`. Each Thread shows `revision`, `latest_revision`, `stale`, the quoted text and the locator.
- `--wait` is the CLI polling sqlite every 500 ms; it needs no server. It returns as soon as a Thread holds a Comment newer than `--since` that the caller did not write (same author and Session), so the replies `edit --addresses` posts do not wake the editor's own wait (the returned Threads still show every reply); without `--since` the baseline is the highest Comment id when the command started, so a bare `--wait` means the next new Comment. A timeout is exit 7 and still prints the normal result (no Threads, the same `highest_comment_id`) on stdout, with nothing on stderr.

### serve

`serve` runs axum on `127.0.0.1` unless `--bind <ip>` (env `CAIRN_BIND`) names another address; `--bind 0.0.0.0` listens on every interface, with no authentication and without the loopback `Host` guard ([ADR 0005](adr/0005-serve-untrusted-content-from-a-separate-origin.md)); 5xx problem+json `detail` carries the error's cause chain (SQL and OS error text), never Artifact content. `--port` (default 7878, env `CAIRN_PORT`) for the UI and API, `--content-port` (default port + 1, env `CAIRN_CONTENT_PORT`) for untrusted content. Port 0 takes a free port from the OS; with `--port 0` the content port is also free unless given. `--advertise-host <host>` (env `CAIRN_ADVERTISE_HOST`) replaces the bind address in the URLs the server reports; it needs a non-loopback `--bind` and takes no scheme or port (otherwise exit 2). Without it, a wildcard bind reports `127.0.0.1`. `serve` also listens on the control socket `<database path>.sock` ([ADR 0009](adr/0009-find-the-server-through-a-unix-socket.md)), so a second `serve` on the same database exits 1. SIGINT or SIGTERM stops it and removes the socket. `--reviewer-name` (env `CAIRN_REVIEWER`, default `reviewer`) is the author the UI posts under, always with role reviewer, separate from the global `--author`. Equal non-zero ports and a UI port of 65535 without `--content-port` are rejected (exit 2). A taken port exits 1 with a message naming it; both ports are bound before anything is served. As with `CAIRN_DB` and `CAIRN_PROJECT`, an empty `CAIRN_PORT`, `CAIRN_CONTENT_PORT`, `CAIRN_BIND`, `CAIRN_ADVERTISE_HOST` or `CAIRN_REVIEWER` counts as unset; a non-empty value the flag would not take (a port that is not a number, a bind that is not an address) is a usage error (exit 2).

### view

`view <id>[@rev]` prints `<base>/a/<id>[@rev]` and does not open a browser or check a server is running. The base comes from `--url`, then `CAIRN_URL`, then the server running on this database (asked over the control socket), then `http://127.0.0.1:<port>` with the port from `CAIRN_PORT` or 7878. An empty `CAIRN_URL` or `CAIRN_PORT` counts as unset; a non-empty `CAIRN_PORT` that is not a port is a usage error (exit 2). After `serve --bind 0.0.0.0`, pass `--advertise-host` (or set `CAIRN_URL` on the CLI side) so `view` prints a URL the Reviewer's browser can open. The skill tells Agents to give the human the `view` URL, check it with `status`, and ask the human to run `cairn serve` when none runs.

### status

`status` asks the server running on this database where it is, over the control socket, and prints `{"ui": "http://127.0.0.1:51234", "content": "http://127.0.0.1:51235", "ui_port": 51234, "content_port": 51235, "version": "0.3.1", "pid": 4242}` (`version` and `pid` identify the server process; a server from before they existed omits them). The text form is the two `ui` and `content` lines. It does not open the database. With no server it exits 3; a server that cannot be asked or answers badly exits 8.

### doctor

`doctor` reports how this call resolved its own setup, as belay's `Diagnostics`: the caller's role with why it was chosen, the output format with why, the database (path, schema version against the supported version, or a problem such as `missing`), the git scope of the cwd, and the server state. Two flattened tool fields carry the cairn version and the resolved database path. A missing file shows `problem: missing` and stays absent (this is the general read behavior described above). Unlike `status` it exits 0 when no server runs (it reports `not running` instead). Git that cannot run, or that fails, does not fail the report: it is listed under `problems` (`problem:` lines in text), the `scope` part is left out, and the exit is 1. The `scope` line is the git scope of the cwd, so `--project` changes what a command sees without changing that line.

### skill

`skill` prints a SKILL.md; `skill --check <path>` compares an installed copy. See [skill.md](skill.md).
