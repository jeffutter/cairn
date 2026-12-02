# `cairn skill`

`cairn skill` prints an agent skill that cannot drift from the functionality, because the reference part is read from the code.

## Output

One complete `SKILL.md` on stdout: YAML frontmatter (`name: cairn`, `description`, the cairn version, a hash of the generated text) followed by Markdown. Nothing is written to disk and there is no install subcommand; the user redirects to `~/.claude/skills/cairn/SKILL.md`. Other agent harnesses can use it as plain Markdown.

## Sources

The skill is a `belay_skill::Skill` built in `src/skill.rs` and rendered by the `belay-skill` crate.

- **Reference**, generated at runtime: the clap tree (`CommandFactory::command()`) and the command records (`Command::specs()`, from the `#[belay(...)]` attributes) give global flags, exit codes and each command's usage, help, flags, env vars and defaults. Commands marked `hidden_from_skill` (`serve`, `skill`) are omitted.
- **Prose**, hand-written: a few Markdown files under `skill/`, embedded with `include_str!` as the slots of `skill/template.md`. They cover purpose, the workflow (submit, `comment list --wait`, `edit --base ... --addresses ...`), `cairn:<id>` embeds, the Section path syntax, choosing a Kind, giving the human the `cairn view` URL, and checking for a server with `cairn status`. The template must use every slot plus belay's built-in `{{reference}}` and `{{input}}` (how to pass long text through standard input); belay rejects an unused or unknown slot. Prose holds no flag details.
- **Exit codes** come from belay's `EXIT_TABLE`, the one table shared with CLI error handling ([cli.md](cli.md#exit-codes)); advice per code is belay's own. The output contract (JSON inside agent sessions, how to force it) is prose in `skill/purpose.md`.

## Drift protection

All of this runs in `cargo test`, so nix CI runs it:

- `belay_skill::testing::assert_prose_parses` checks that every `cairn ...` command in the prose parses with the clap tree;
- every non-hidden command and argument must have help text;
- the full generated skill is an `insta` snapshot.

## Staleness

`cairn skill --check <path>` compares an installed file byte for byte with the current output, which carries the cairn version and a hash in its frontmatter. The result is `current` (exit 0), `different` (any difference, including a hand edit; exit 1) or `missing` (no file; exit 1). In JSON mode it prints `{"path": ..., "state": ...}`. A file that exists but cannot be read is a storage error (exit 8). `cairn skill` itself prints the Markdown unchanged in every output mode. There is no auto-update.
