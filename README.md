# Cairn

[![CI](https://github.com/jeffutter/cairn/actions/workflows/ci.yml/badge.svg)](https://github.com/jeffutter/cairn/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/jeffutter/cairn)](https://github.com/jeffutter/cairn/releases)

[Demo](#demo) · [Install](#install) · [Set up your agent](#set-up-your-agent) · [Review a document](#review-a-document) · [Herdr](#herdr) · [Docs](docs/README.md)

Cairn is a review tool for you and your coding agents. An agent submits a plan, a design doc, a diagram, an image, an audio clip or an HTML page. You read it in a browser or in [Herdr](https://herdr.dev) and comment on a section, a line or the whole revision. The agent reads your comments, edits the document and replies in each thread.

Everything runs on your machine. Cairn is one binary with one SQLite file. It has no accounts and no cloud service, and the command line doesn't need a server.

## Demo

A silent tour in a little over two minutes: Claude Code, the review page in a browser, the command line and Herdr.

https://github.com/user-attachments/assets/0fccb468-cd9c-4d5f-8e7d-6f809d50b0ef

Recorded from the real binary and composed by the scripts in [`demo/`](demo/README.md).

## Install

Cairn has release binaries for Linux x86_64 and macOS aarch64 (Apple Silicon). Intel Macs and Linux on ARM can use Nix or build from source. Check the install with `cairn --version`.

### With Nix

Try it without installing:

```sh
nix run github:jeffutter/cairn -- serve
```

Install it into your profile:

```sh
nix profile install github:jeffutter/cairn
```

Or add it to a flake. Add `cairn.url = "github:jeffutter/cairn";` to your inputs, then use `inputs.cairn.packages.${system}.default` in `environment.systemPackages` or `home.packages`. To pin a release, use `github:jeffutter/cairn/v0.4.0`.

### From a GitHub release

Each [release](https://github.com/jeffutter/cairn/releases) has a tarball and a `.sha256` file per platform. Download both, verify, and put `cairn` on your `PATH`:

```sh
VERSION=v0.4.0
PLATFORM=macos-aarch64    # or linux-x86_64
gh release download "$VERSION" -R jeffutter/cairn -p "cairn-$VERSION-$PLATFORM.*"
shasum -a 256 -c "cairn-$VERSION-$PLATFORM.sha256"
tar xzf "cairn-$VERSION-$PLATFORM.tar.gz"
install -m 755 cairn ~/.local/bin/cairn    # any directory on your PATH
```

Without the `gh` CLI, download the same two files from the release page in a browser. The binary is not code-signed. On macOS a browser download is quarantined and Gatekeeper may block it. Clear it with `xattr -d com.apple.quarantine cairn`.

### From source

Build inside `nix develop`, which provides the Rust toolchain, the Mermaid renderer and the htmx script that `build.rs` embeds. A plain `cargo build` outside Nix compiles, but Mermaid diagrams fail at runtime. The binary is `target/debug/cairn`, or `target/release/cairn` with `--release`.

## Set up your agent

Agents learn cairn from a skill file. Cairn generates it from its own command definitions, so it matches the version you installed:

```sh
mkdir -p ~/.claude/skills/cairn
cairn skill > ~/.claude/skills/cairn/SKILL.md
```

Any agent that reads Markdown instructions can use the same file. To check whether an installed copy is out of date after an upgrade, run `cairn skill --check ~/.claude/skills/cairn/SKILL.md`. Exit code 1 means regenerate it.

Nix users can link the `skill` package from this flake into the skills directory instead.

Inside Claude Code and pi, cairn prints JSON on its own. For another harness, export `CAIRN_FORMAT=json`.

## Review a document

![A review thread in the web UI: the reviewer's comment on the Payments section, the agent's reply, and the revised text](docs/images/review.png)

1. Start the review UI and leave it running, or [run it as a service](#web-ui):

   ```sh
   cairn serve
   ```

2. Ask your agent for a review. Say something like "Write the migration plan and submit it to cairn for my review."

3. The agent runs `cairn submit` and gives you the link from `cairn view <id>`. The artifact is also on the UI's home page.

4. The agent runs `cairn comment list <id> --wait`, which returns when you comment.

5. Read the document and comment on it. In markdown, click a line number to comment on a line, or "+ section" beside a heading to comment on that section. For other kinds, comments attach to the whole revision.

6. The agent edits the document with `cairn edit`, which creates a new revision, and `--addresses` replies in each thread it handled. A reply never resolves a thread. You do that when you are satisfied. The page refreshes itself.

Use the revision dropdown at the top of the page to read earlier versions. An open thread from an older revision is still shown, with an "earlier revision" label.

## What you can submit

| Kind | Source | Notes |
| --- | --- | --- |
| markdown | `.md` | Comments on sections and lines. |
| html | one `.html` file, or a directory with `index.html` | Runs in a sandboxed frame and must be self-contained. |
| image | png, jpeg, gif, webp | |
| diagram | `.mmd` (Mermaid) or `.svg` | Cairn renders Mermaid to SVG itself. |
| audio | wav, mp3, flac, opus, ogg | Stored as Ogg Opus. |

A markdown document shows images, diagrams and audio clips by pointing at other artifacts: `![alt](cairn:<id>)`, or `cairn:<id>@2` to pin a revision. Submit the target first.

A stored file may be up to 10 MiB, though an audio input may be 100 MiB before conversion. A revision is limited to 25 MiB and an HTML bundle to 200 files.

## One command line for you and your agents

The commands your agent runs work for you too. On a terminal they print text. In a pipe or an agent session, they print JSON. Force one with `--text` or `--json`.

```sh
cairn submit plan.md                 # a new artifact; prints its id and revision
cairn list                           # artifacts in the current project
cairn list --open                    # only those with open threads
cairn get <id>                       # the latest revision
cairn outline <id>                   # a markdown document's sections
cairn view <id>                      # the link to its page
cairn comment add <id> "Looks good" --role reviewer
cairn comment list <id> --all        # include resolved threads
cairn comment resolve <thread-id>
cairn edit <id> plan.md --base 1 --addresses 12,14
cairn delete <id> --yes
cairn doctor                       # how cairn resolved role, format, database, scope, server
```

Comments are posted with the `agent` role unless you pass `--role reviewer` or set `CAIRN_ROLE=reviewer`. Either role may run every command.

Run `cairn --help` for the full list, or read the [CLI reference](docs/cli.md).

## Projects and worktrees

Cairn reads the scope from git. An artifact belongs to the repository and worktree it was submitted from. In the main checkout, `list` shows that checkout's artifacts. In a linked worktree, it shows those and the worktree's own. Widen the view when you want to:

```sh
cairn list --all-worktrees           # the whole project
cairn list --all-projects            # every project on this machine
```

The web UI shows everything, with filters for project and kind. Ids work from any directory.

## Web UI

`cairn serve` serves the review UI at <http://127.0.0.1:7878>, and agent-supplied content on port 7879. `cairn status` prints the address of the running server, and exits 3 when none runs. See [`docs/web-ui.md`](docs/web-ui.md).

The flake's Home Manager module keeps the server running as a user service (launchd on macOS, systemd on Linux):

```nix
imports = [ inputs.cairn.homeManagerModules.default ];
services.cairn.enable = true;
```

Set `services.cairn.port` to use another port, or `0` to pick free ones. The service and the CLI find each other through the database path, `cairn/cairn.db` under Home Manager's `xdg.dataHome`. On macOS, logs are `~/Library/Logs/cairn.log` and `cairn.err.log`. On Linux, use `journalctl --user -u cairn.service`, and run `loginctl enable-linger $USER` to keep it running without a login session.

## Herdr

[`herdr/`](herdr/README.md) holds a [Herdr](https://herdr.dev) mod: a side panel of the current project's artifacts that opens by itself when your agent submits or revises one. You can read markdown, images, diagrams and audio there, and comment, reply, resolve and reopen threads without leaving the terminal. HTML pages are not drawn (Herdr has no web view), so the panel's **Open** button sends you to the web UI for those.

![Cairn panel in Herdr](herdr/cairn/preview.png)

The mod runs the `cairn` binary, so [install cairn](#install) first. Then add the mod in one of two ways.

**By hand.** The release tarballs contain only the binary, so copy the mod from a checkout of this repository:

```sh
git clone https://github.com/jeffutter/cairn
mkdir -p ~/.config/herdr-app/mods
cp -r cairn/herdr/cairn/mods/cairn ~/.config/herdr-app/mods/cairn
herdr-app check ~/.config/herdr-app/mods/cairn
```

**With Nix.** The flake exports the mod as `packages.<system>.herdr-mod`, with its `cairn` pinned to the same flake's binary. In Home Manager:

```nix
home.file.".config/herdr-app/mods/cairn" = {
  source = "${inputs.cairn.packages.${pkgs.system}.herdr-mod}/mods/cairn";
  recursive = true; # Herdr writes its own files into mod folders
};
```

Either way, adding the panel to your Herdr layout is a manual step. Herdr's built-in layouts are read-only, so clone one, add a `cairn` block to the `panel-body` stack, and add a tab-bar button that selects it. The layout node and button code are in [`herdr/README.md`](herdr/README.md#what-it-needs). Run `cairn serve` for the **Open** button. Everything else reads the database directly.

## Concepts

| Term | Meaning |
| --- | --- |
| Artifact | Something an agent submits for you to read and discuss. Its content is its latest revision. |
| Kind | `markdown`, `html`, `image`, `diagram` or `audio`. Fixed when the artifact is created. |
| Revision | An immutable, complete version of the content, numbered from 1. |
| Section | A heading and everything under it, named by its path of headings, like `Plan > Rollout`. |
| Comment | A remark on one revision, optionally on a section or a line range. Never edited. |
| Thread | A comment and its replies. Open or resolved. |
| Agent and Reviewer | The roles: an agent submits, and a human reviews. |
| Project and Worktree | The repository and linked checkout an artifact was submitted from. |

The [glossary](GLOSSARY.md) defines every term.

## Where data lives

The database is `$XDG_DATA_HOME/cairn/cairn.db`, usually `~/.local/share/cairn/cairn.db`. Change it with `--db` or `CAIRN_DB`. Deleting an artifact shrinks the file. Cairn never expires or prunes anything on its own.

## Security

The UI and artifact content are served from different ports, so a hostile HTML page cannot act as the review UI. HTML runs in a sandboxed frame with no network access.

`cairn serve` binds to loopback. `--bind 0.0.0.0` makes it reachable from other machines, but cairn has no authentication: anyone who can reach the port can read, comment and delete. Add `--advertise-host <name>`, the name your browser uses for this machine, so `cairn view` prints a working link.

## More documentation

The design is written down in [`docs/`](docs/README.md): the [CLI reference](docs/cli.md), the [web UI](docs/web-ui.md), the [JSON API](docs/api.md) (OpenAPI schema in [`docs/openapi.json`](docs/openapi.json)), the [data model](docs/data-model.md), the [architecture](docs/architecture.md), the [generated skill](docs/skill.md) and the [architecture decisions](docs/adr/). Contributors should read [`CLAUDE.md`](CLAUDE.md) for the build and test commands.
