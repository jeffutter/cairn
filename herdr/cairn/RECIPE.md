# Cairn

A side panel for Herdr that shows the Artifacts cairn holds for the focused space's project. It opens on its own when an Artifact is new or gets a new Revision, and renders markdown (with embedded images and diagrams), images, diagrams, audio and comment Threads natively.

![Cairn](preview.png)

## What you see

A panel in the layout's right column, sharing it with Files and Changes (a Cairn button sits beside theirs in the tab bar). Rounded 10px card, `theme().background`, 1px `border`, 13px text.

- **Index:** a 42px header "Cairn" with a count chip ("N artifacts") and, when any Thread is open, the total in `theme().blocked` ("N open"). Below it a scrolling list, one 36px row per Artifact: kind (52px, dim, 10px), name (truncated), open Thread count as "N●" in `blocked` when above zero, and "rN · age" (dim, 11px; age is `now`, `Nm`, `Nh`, `Nd`). Empty state: "No artifacts for this project" (or the error text, or "Loading…").
- **Detail:** a 42px header with a back arrow, the name, "kind · rN", a "Comment on this revision" button and an "Open ↗" button. Below, a scrolling body then a "Comments" block, one bordered card per Thread (border `blocked` while open): author, locator (section path, "line N" or "whole revision"), status and "stale", the body, and replies indented.
  - markdown: `TextView.markdown` segments, with own-line `![alt](cairn:ID[@N])` image and diagram embeds drawn as pictures between them.
  - An audio embed is a row: caption (the alt text, else the target id), duration and Play. An own-line one sits between the segments; an inline, list-item or reference-style one follows the Block holding its line. The row that holds the player draws the audio transport described below. A row that cannot play shows the one-line reason; the header Open button reaches the web player.
  - image, svg and mermaid diagram: the picture on a white 1px-bordered rounded tile, scaled to the panel width and never upscaled past its natural size.
  - A diagram that will not render shows its source. An embed that is deleted or cannot be fetched shows "[embedded ID (deleted) or cannot be shown here: alt]" in dim 11px.
  - html: a dim note that bundles are not rendered here.
  - audio: duration and position text, Play/Pause toggle, Stop, ±10 s skip buttons and a seek Slider. The bar tracks ffplay's real master clock polled every 500 ms; seeking restarts playback at the target offset. When nothing can be played (remote space, missing ffplay, failed fetch) one dim line says why and the header Open button reaches the web UI player. A player that fails, such as on a dead audio device, keeps the controls with the reason under them, so Play retries.

## How it behaves

- Polls `cairn --json list --limit 200` every 3 s in the active space's folder (the focused pane's `cwd`, else the space's folder). Changing space or folder parks that context's list, "seen" map and open Artifact in memory and restores them on return, so the panel comes back on the same Artifact. A context not visited before starts with a fresh baseline.
- **Auto-open:** the first successful list per space is a baseline. Afterwards an Artifact whose id is new or whose `latest_revision` rose is "changed"; the newest one is shown: `run("layout.select", {stack: "panel-body", child: "cairn"})`, `run("layout.show", {id: "panel"})`, and the detail view loads. While a detail is open it reloads on each poll.
- **Open ↗:** `cairn view ID@REV` gives the web UI URL (honors `CAIRN_URL`); the mod fetches it, and if nothing answers posts a warning toast "Nothing is listening at URL. Run `cairn serve`", else runs `open URL` (falling back to `xdg-open`). On a space from another machine it posts a toast instead.
- **Thread buttons:** each Thread card has a Resolve (open) or Reopen (resolved) button, also on stale Threads. It calls `write()`, which reloads the Artifact on success; on failure the error shows under that card (`writeErrorThread`).
- **Thread placement:** `placeThreads(threads, parts, rev)` places a root Thread right after a markdown part only when `th.revision === detail.rev`: by `locator.section_path` (the part with that `section`), else by `locator.line_start` (the part whose `start..end` source-line span holds it; past the end goes to the last part; an embed part spans its own line, and a row appended for an inline audio embed comes after its Block, so a line Thread stays on the Block). Everything else (whole revision, no locator, unmatched section, older Revision, non-markdown Kinds) stays in the bottom "Comments" block, which shows only when non-empty. Both places draw the same `threadCard(th, t)`.
- **Reply:** each Thread card also has a Reply button (open, resolved and stale Threads). It opens the composer with target `["reply", threadId]`, rendered under that card, and Send calls `write(["add", ID, "--reply", threadId, "--", text])`. If the Thread vanishes after a reload while its composer is open, nothing renders and the draft is kept.
- **Whole-revision Comment:** the header button (every Kind, html included) opens the composer with target `"revision"`; the Revision the page was loaded at (`detail.rev`) is used and Send calls `write(["add", "ID@REV", "--", text])`, so a Revision submitted meanwhile does not retarget it. No locator args, so the card reads "whole revision".
- No keys. Clicks: a row opens that Artifact; the back arrow returns to the list.
- Agent statuses do not apply: this panel does not show agents.

## Built from

- One mod, `mods/cairn/` (`main.js`, `mod.json` = `{ "place": "none" }`, `cairn.svg` for the tab-bar button). Imports `View, div, image` from `gpui-kit`; `v_flex, h_flex, Scrollbar, TextView, Slider, SliderTrack, SliderIndicator, SliderThumb, SliderState` from `gpui-base`; `spaces, panes, focused, exec, appHome, writeTextFile, run, theme, settings, notify, hc, checking` from `herdr`.
- cairn commands, all run with `exec(bin, args, {cwd, on, timeout: 15000})`: `--json list --limit 200`, `get ID@REV` (markdown source), `--json outline ID@REV` (`path`, `level`, `line`; the 1-based heading line places each Section button, and a failed outline or one without `line` gives no buttons plus a notice), `--json embeds ID@REV` (`line`, `target_id`, `target_revision`, `kind`, `dangling`, `alt`), `get ID@REV --out DIR` (image, diagram and audio files; a diagram is rendered to `diagram.svg`), `--json comment list ID --all`, `comment add ID[@REV] [--reply THREAD_ID | --section PATH | --lines A-B] -- BODY`, `comment resolve|reopen THREAD_ID` (through `write()`, as the reviewer), `view ID@REV`. The binary is `BINS = ["@cairn@", "cairn"]`: the flake replaces `@cairn@` with a store path; unreplaced, it fails and falls back to `cairn` on PATH.
- Pictures: Herdr draws no http or data: images (`TextView` ignores them), only `image(path)` for a file under the app folder. Files are fetched to `data/cairn-cache/<id>@<rev>/` once (revisions are immutable), and handled with `exec` (`mkdir`, `ls`, `cat`, `head`) and `writeTextFile`. On a remote space the files are copied back as base64 over `exec`. Natural size comes from the PNG header or the svg `width`/`height`/`viewBox`. The loader does not resolve CSS custom properties and cairn's Mermaid SVG colors everything through them, so each `var(--x, fallback)` in a cached svg is replaced by its literal value before drawing.
- Markdown is split at the embed lines `cairn embeds` reports and at heading lines (`markHeadings`); each heading's text part gets a "+" button whose composer target is `["section", path]` and whose Send is `write(["add", "ID@REV", "--section", path, "--", text])` with REV captured at click time; an image embed that shares a line with other text stays in the text (no inline images in Herdr), while such an audio embed also gets a part after its Block. There is one player, keyed `id@rev` on an audio Artifact and `id@rev#k` (`withClipKeys`, k = occurrence on the page) for an embed: a reload with the same key keeps playing, Play on another row halts the old clip and resets the slider, and a reload without the active key kills it. `this.audio` changes only after `loadDetail` has checked it is still current.
- Layout: a block `{ "id": "cairn", "content": { "mod": "cairn" } }` as a child of the stack `panel-body` in the column `panel`; a tab-bar button that selects it (copy the `tabs` mod's Files and Changes buttons). Shipped layouts and `tabs` are read-only: clone them.
- Audio: plays the cached file via `hc(["run", "--bg", "--json", "--label", "cairn=audio", "--no-parent", "--", ...playerArgv("ffplay", file, offset)])`. Position comes from `hc(["read", term, "--lines", "5"])` parsed by `parseFfplayClock` (the `X.XX M-A` pattern ffplay prints); falls back to wall-clock elapsed when parsing fails. Stop and pause use `hc(["kill", term])`. Seek and resume are restarts: kill, then re-launch with `-ss` plus `-af atrim=start=<offset>`, because `-ss` alone starts at the preceding Ogg page. Duration is probed once per `id@rev` via `ffprobe -v error -show_entries format=duration -of default=nw=1:nk=1 <abs>` and memoized. Cache eviction runs after each audio fetch: `ls -1t` lists cache dirs newest-first, entries past the newest 64 are deleted with `rm -rf`. Every pause, stop, seek or leave detaches the player before killing it (`halt`), so a tick or launch still in flight is ignored. Stray cleanup on init kills any live terminal labelled `cairn=audio` not owned by this view.

## Watch out

- `TextView.html` and `TextView.markdown` render no images at all; do not use data URIs or http URLs.
- A flex column shrinks images: picture tiles need `flex_none()`.
- Do not write the cache under `mods/`: saving there reloads every copy of the mod.
- Only the active space is polled, so an Artifact created while another space is focused does not open the panel.
- Remote (non-local) spaces: pictures are rendered on the remote (`cairn get --out` into a `mktemp -d`) and copied back as base64 over `exec` into the local cache (`<machine>-<id>@<rev>`); an image over about 6 MB (the 8 MiB `exec` output cap) gets the placeholder. Open is refused.
- `herdr-app check` does not exercise the layout or a click; open it in the app.
- ffplay with `-nodisp` ignores keystrokes: `hc keys t space` does not pause it, so Pause means kill-and-hold-position, resumed with `-ss`. Terminals started by the mod die with their parent (`--no-parent` prevents this but they still end when herdr-core exits).
- The 8 MiB `exec` output cap is why remote bytes are not copied back for audio; remote spaces get Open only.
- `SliderState` min/max are fixed at creation, so the seek bar carries percent-of-duration (0–100) and the mod converts to seconds on release.
- One player and one `SliderState` serve the whole panel: only the active embed row draws the transport, so its element ids and the slider stay unique.

## Done when

- `herdr-app check mods/cairn` passes and `herdr-app status` shows no errors.
- In a repo with cairn Artifacts, the Cairn button opens the index with the right rows.
- `cairn submit` of a new file, or `cairn edit` of one, opens the panel on it within about 6 s with the panel hidden.
- A markdown Artifact with an own-line `![x](cairn:ID)` embed of an svg, a png and a mermaid diagram shows three pictures with readable labels.
- A markdown Artifact with an own-line and an inline `![take](cairn:ID)` audio embed shows two rows; Play starts one, Play on the other takes over from 0, a reload keeps it playing, and going back stops the sound.
- "Open ↗" opens the browser when `cairn serve` runs, and shows the warning toast when it does not.
- Clicking Resolve on an open Thread flips it to resolved and the panel reloads; Reopen flips it back; a failure shows an inline error on that card.
- Clicking Comment on this revision in an open markdown, image, diagram and html Artifact's header shows an inline composer. Typed text and caret survive over 6 s (two polls). Escape or Cancel discards the draft; opening another Artifact, going back, or switching space keeps it, and reopening the composer on the same Artifact restores it. A failed Send keeps the draft and shows the error under the box; a good Send posts a whole-revision Thread.
- Reply on an open, a resolved and a stale Thread opens the composer under that card; Send posts in that Thread and the reply shows right away. A failed Send keeps the draft with an inline error.
- In a markdown Artifact with nested and repeated headings, each heading shows a "+"; clicking one opens the composer, and Send posts a Thread whose `section_path` is that heading's path (`Notes#2` for the second Notes). A document with embeds still shows its pictures and text unchanged. Escape or Cancel discards the draft; each Section keeps its own draft.
- A Comment or reply whose body starts with `-` (for example `-1 from me`) is stored verbatim; a body of just `-` is refused with a message.
