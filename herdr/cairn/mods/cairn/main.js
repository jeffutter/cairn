import { View, div, image } from "gpui-kit";
import { v_flex, h_flex, Scrollbar, TextView, InputState, Input, Slider, SliderTrack, SliderIndicator, SliderThumb, SliderState } from "gpui-base";
import { spaces, panes, focused, exec, appHome, writeTextFile, run, theme, settings, notify, nextCommand, hc, checking } from "herdr";
import { Buffer } from "buffer";

// herdr draws no http or data: images (TextView ignores them), only image(path) for a file
// under the app folder. So image artifacts, svg diagrams and markdown cairn: embeds are
// fetched into this cache once per revision (revisions are immutable) and drawn with image().
const CACHE = "data/cairn-cache";

// Natural size from the file header: PNG IHDR, or an svg's width/height/viewBox.
async function naturalSize(abs) {
  try {
    if (abs.endsWith(".svg")) {
      const s = (await exec("head", ["-c", "65536", "--", abs])).stdout, tag = /<svg\b[^>]*>/i.exec(s)?.[0] ?? "";
      const num = (n) => { const m = new RegExp(`\\b${n}="([\\d.]+)(?:px)?"`).exec(tag); return m ? +m[1] : null; };
      let w = num("width"), h = num("height");
      const vb = /viewBox="[\d.\-]+[ ,]+[\d.\-]+[ ,]+([\d.]+)[ ,]+([\d.]+)"/.exec(tag);
      if ((!w || !h) && vb) { w = +vb[1]; h = +vb[2]; }
      return w && h ? { w, h } : null;
    }
    // Herdr reads files as UTF-8 text only, so the header's bytes come through base64.
    const r = await exec("sh", ["-c", 'head -c 24 -- "$1" | base64', "sh", abs]);
    const b = Buffer.from(r.stdout.trim(), "base64");
    if (b[0] === 0x89 && b[1] === 0x50) {
      const u32 = (o) => ((b[o] << 24) | (b[o + 1] << 16) | (b[o + 2] << 8) | b[o + 3]) >>> 0;
      return { w: u32(16), h: u32(20) };
    }
  } catch {}
  return null;
}

// herdr's image loader does not resolve CSS custom properties, and Pele colors everything
// through them (--_fg:var(--pele-fg,#1f1f1f); fill="var(--_fg)"), which draws black boxes.
// Replace each var() with its literal fallback. Cairn's own SVG stays themeable for the web UI.
function flattenCssVars(svg) {
  const defs = {};
  for (const m of svg.matchAll(/(--[\w-]+):\s*([^;"]+)/g)) defs[m[1]] = m[2].trim();
  const resolve = (text, depth = 0) => depth > 8 ? text : text.replace(/var\(\s*(--[\w-]+)\s*(?:,\s*((?:[^()]|\([^()]*\))*))?\)/g,
    (_m, name, fallback) => resolve(defs[name] && !defs[name].includes(`var(${name}`) ? defs[name] : fallback ?? "inherit", depth + 1));
  return resolve(svg);
}

// The body of a Block that is exactly one fenced code block, else null.
function codeFence(text) {
  const lines = text.split("\n"), f = /^ {0,3}(`{3,}|~{3,})/.exec(lines[0]);
  if (!f) return null;
  const last = lines.length > 1 ? lines[lines.length - 1].trim() : "";
  const closed = last.length >= f[1].length && last === f[1][0].repeat(last.length);
  return lines.slice(1, closed ? -1 : undefined).join("\n");
}

// Splits lines[from, to) into Blocks {text, start, end} (1-based, inclusive, blank lines excluded):
// a fenced code block (blank lines inside stay), a heading line, a list (items, indented or lazy
// continuation lines, blank lines followed by another item or indented line), or a paragraph
// (tables included). A small line scanner: the mod imports no markdown parser. Where unsure, a
// block grows rather than splits.
function blocksOf(lines, from, to) {
  const out = [], blank = (l) => /^\s*$/.test(l), fence = (l) => /^ {0,3}(`{3,}|~{3,})/.exec(l),
    head = (l) => /^ {0,3}#{1,6}(\s|$)/.test(l), item = (l) => /^\s*([-*+]|\d+[.)])\s/.test(l), indented = (l) => /^\s+\S/.test(l);
  const push = (a, b) => out.push({ text: lines.slice(a, b + 1).join("\n"), start: a + 1, end: b + 1 });
  let i = from;
  while (i < to) {
    const l = lines[i];
    if (blank(l)) { i++; continue; }
    let j = i;
    const f = fence(l);
    if (f) {
      while (j + 1 < to && !(lines[j + 1].trim().startsWith(f[1][0].repeat(f[1].length)) && /^ {0,3}(`+|~+)\s*$/.test(lines[j + 1]))) j++;
      if (j + 1 < to) j++;
    } else if (head(l)) {
    } else if (item(l)) {
      while (j + 1 < to) {
        const n = lines[j + 1];
        if (!blank(n)) { if (head(n) || fence(n)) break; j++; continue; }
        let k = j + 1; while (k < to && blank(lines[k])) k++;
        if (k < to && (item(lines[k]) || indented(lines[k]))) j = k; else break;
      }
    } else {
      while (j + 1 < to && !blank(lines[j + 1]) && !head(lines[j + 1]) && !fence(lines[j + 1])) j++;
    }
    push(i, j); i = j + 1;
  }
  return out;
}

// Splits markdown into Block text parts, own-line embeds (the lines `cairn embeds` reports) and, when
// `headings` is given, the heading's own Block carries {section: path}. Every text part has its exact start/end lines.
// An image sharing its line with other text stays in the text (herdr draws no inline images). An
// audio embed that is not on its own line (inline, in a list item, reference style) also stays in
// the text, and gets an embed part right after the Block holding its line, so it can be played.
function splitAtEmbeds(md, embeds, headings = []) {
  const lines = md.split("\n"), parts = []; let from = 0, section = null;
  const ownLine = (e) => /^\s*!\[[^\]]*\]\(cairn:[^)]*\)\s*$/.test(lines[e.line - 1] ?? "");
  const embedPart = (e) => ({ embed: e, start: e.line, end: e.line });
  const inlineClips = embeds.filter((e) => e.kind === "audio" && !ownLine(e));
  const events = [
    ...embeds.filter(ownLine).map((e) => ({ line: e.line, embed: e })),
    ...headings.map((h) => ({ line: h.line, path: h.path })),
  ].sort((a, b) => a.line - b.line);
  const flush = (to) => {
    if (to > from) blocksOf(lines, from, to).forEach((b, k) => {
      parts.push({ ...b, ...(k === 0 && section !== null ? { section } : {}) });
      parts.push(...inlineClips.filter((e) => e.line >= b.start && e.line <= b.end).map(embedPart));
    });
    section = null;
  };
  for (const ev of events) {
    flush(ev.line - 1);
    if (ev.embed) { parts.push(embedPart(ev.embed)); from = ev.line; }
    else { from = ev.line - 1; section = ev.path; }
  }
  flush(lines.length);
  return parts;
}

// Gives each playable audio embed part a clipKey, `id@rev#k`, where k counts the earlier parts
// showing the same Revision, so two rows of one clip are told apart. (An audio Artifact's own
// page uses `id@rev`.)
function withClipKeys(parts) {
  const seen = new Map();
  return parts.map((p) => {
    const e = p.embed;
    if (!e || e.kind !== "audio" || e.dangling) return p;
    const ref = `${e.target_id}@${e.target_revision}`, k = seen.get(ref) ?? 0;
    seen.set(ref, k + 1);
    return { ...p, clipKey: `${ref}#${k}` };
  });
}

// Splits Threads into those drawn right after a markdown part and the rest (drawn at the bottom).
// Only Threads on the displayed Revision `rev` are placed, since a Thread's section path and
// lines are resolved against its own Revision. A section path goes under the part carrying that
// section; otherwise a line goes under the part whose span holds it (the last part ending before it if in a gap or past the end). No locator, no matching section, or a non-markdown Artifact: `rest`. Order is preserved.
function placeThreads(threads, parts, rev) {
  const byPart = new Map(), rest = [];
  for (const th of threads) {
    const loc = th.locator ?? {};
    let at = -1;
    if (parts && parts.length && th.revision === rev) {
      if (loc.section_path) at = parts.findIndex((p) => p.section === loc.section_path);
      else if (loc.line_start) {
        at = parts.findIndex((p) => p.start !== undefined && loc.line_start >= p.start && loc.line_start <= p.end);
        // A line between Blocks (blank) or past the end goes under the last part ending before it.
        if (at < 0) { const k = parts.findLastIndex((p) => p.end !== undefined && p.end < loc.line_start); at = k < 0 ? 0 : k; }
      }
    }
    if (at < 0) rest.push(th); else byPart.set(at, [...(byPart.get(at) ?? []), th]);
  }
  return { byPart, rest };
}

// Turns the `comment list` promise into one that never rejects, so a failure while the rest
// of loadDetail is still running cannot be an unhandled rejection.
function settleComments(p) {
  return Promise.resolve(p)
    .then((o) => ({ threads: JSON.parse(o).threads ?? [] }))
    .catch((e) => ({ threads: [], error: e }));
}

// A failed comment list leaves the page readable: empty Threads plus a header notice.
function withComments(detail, settled) {
  if (!settled.error) return { detail, threads: settled.threads };
  const msg = `Comments unavailable: ${String(settled.error?.message ?? settled.error).split("\n")[0]}`;
  return { detail: { ...detail, notice: detail.notice ? `${detail.notice} ${msg}` : msg }, threads: [] };
}

// Audio player helpers (pure; extracted by placement.test.mjs).

function cacheTag(on) { return on ? `${on.replace(/[^\w.-]/g, "_")}-` : ""; }
function cacheRel(tag, id, rev) { return `${CACHE}/${tag}${id}@${rev}`; }

function parseFfplayClock(text) {
  const ms = [...text.replace(/\r/g, "\n").matchAll(/(\d+\.?\d*)\s+M-A/g)];
  return ms.length ? parseFloat(ms[ms.length - 1][1]) : null;
}

// Why a player that exited on its own failed, or null if it played to the end. ffplay exits 0
// even when it cannot open a device, so the screen is checked first.
function exitReason(screen, played, dur) {
  const err = screen.replace(/\r/g, "\n").split("\n")
    .find((l) => /SDL_OpenAudio.*Couldn't|audio open failed|Failed to open|No more combinations/i.test(l));
  if (err) return err.trim().slice(0, 120);
  return dur != null && played < dur - 1 ? "Playback stopped unexpectedly." : null;
}

// ffplay's -ss only reaches the container page before the target (5 s apart in cairn's Ogg
// files); atrim drops the rest, so playback starts exactly at the offset.
function playerArgv(bin, file, offset) {
  const parts = [bin, "-nodisp", "-autoexit"];
  if (offset > 0) parts.push("-ss", String(offset), "-af", `atrim=start=${offset}`);
  parts.push(file);
  return ["sh", "-c", 'exec "$@"', "sh", ...parts];
}

function pickPlayer({ remote, hasFfplay }) {
  if (remote) return { rung: "open", reason: "This space is on another machine." };
  if (!hasFfplay) return { rung: "open", reason: "No ffplay found; use Open for playback." };
  return { rung: "ffplay", reason: null };
}

function evictionPlan(namesSortedNewestFirst, keep) {
  return namesSortedNewestFirst.slice(keep);
}

function fmtTime(secs) {
  if (secs == null || !Number.isFinite(secs)) return "--:--";
  const s = Math.max(0, Math.floor(secs));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

// Cairn review panel: lists the Artifacts registered for the active space's project
// (cairn scopes by the cwd's git project), shows one, and opens itself when an Artifact
// is new or has a new Revision.
//
// cairn binary. The flake's herdr-mod package replaces @cairn@ with the store path of the
// cairn it was built with; an unreplaced copy (a plain checkout) fails to exec and falls
// through to `cairn` on PATH.
const BINS = ["@cairn@", "cairn"];
const POLL_MS = 3000;
// weight: the right column is resized to this share when an Artifact opens it. The main pane has the default weight 1, so 1 = half of the work area (clamped by the panel's min/max px).
const PANEL = { stack: "panel-body", child: "cairn", id: "panel", weight: 1 };

function location() {
  const space = spaces().find((s) => s.active), f = focused();
  const pane = f?.pane ? panes().find((p) => p.pane === f.pane) : null;
  const on = f?.pane === null ? (f.terminal?.includes("/") ? f.terminal.split("/")[0] : null) : space?.machine ?? null;
  return { cwd: pane?.cwd || f?.cwd || space?.folder, on };
}
const key = () => JSON.stringify(location());

function ago(iso) {
  const s = Math.max(0, (Date.now() - Date.parse(iso)) / 1000);
  if (!Number.isFinite(s)) return "";
  if (s < 60) return "now";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86400)}d`;
}


export default class Cairn extends View {
  init(_props, cx) {
    this.items = []; this.seen = null; this.context = null; this.bin = null; this.parked = new Map();
    this.view = null; this.detail = null; this.threads = []; this.error = null; this.writeError = null; this.writeErrorThread = null; this.loading = false;
    // Composer: one retained InputState (created here, never in render). Polls and loadDetail
    // never touch it, so an open draft keeps its text and focus. `drafts` maps draftKey() to
    // text; the key includes the space context, so drafts are per space and outlive parking.
    this.handle = cx.focus_handle(); this.input = InputState.new({ placeholder: "Write a comment..." });
    this.composer = null; this.drafts = new Map(); this.inputFocused = false;
    this.input.on("change", (_e, cx) => {
      if (!this.composer) return;
      const text = this.input.value();
      if (text) this.drafts.set(this.composer.key, text); else this.drafts.delete(this.composer.key);
      cx.notify();
    });
    this.input.on("submit", (_e, cx) => this.sendComposer(cx));
    this.input.on("focus", (_e, cx) => { this.inputFocused = true; cx.notify(); });
    this.input.on("blur", (_e, cx) => { this.inputFocused = false; cx.notify(); });
    cx.spawn(async (cx) => {
      for (;;) {
        const c = await nextCommand();
        if (c === "focus") { if (this.composer) this.input.focus(); else this.handle.focus(); }
        cx.notify();
      }
    });
    this.refresh(cx);
    cx.timer.every(POLL_MS, (cx) => this.refresh(cx));
    // Audio player state.
    this.audio = null;   // the one player: {key, id, rev, term, dur, pos, offset, playing, reason, startedAt, run, file}
    this.player = null;  // {kind: "ffplay"|"approx"|"open", probedContext: string|null}
    this.durations = new Map(); // id@rev -> seconds
    this.seek = SliderState.new({ min: 0, max: 100, step: 1 });
    this.seek.on("release", (val, cx) => {
      if (!this.audio?.dur) return;
      const secs = (Number(val) / 100) * this.audio.dur;
      cx.spawn(async () => { await this.playFrom(Math.max(0, secs)); });
    });
    cx.timer.every(500, (cx) => this.tickAudio(cx));
    // Stray cleanup: kill any leftover cairn=audio terminals from a previous session.
    if (!checking()) {
      cx.spawn(async () => {
        try {
          const r = await hc(["ls", "--json"]);
          for (const t of (JSON.parse(r.stdout).terminals ?? []).filter(x => x.state === "live" && x.labels?.cairn === "audio")) {
            await hc(["kill", t.address]);
          }
        } catch {}
      });
    }
  }

  // Runs cairn in the active space's folder so project scoping follows the space.
  async cairn(args, { cwd, on }) {
    const bins = this.bin ? [this.bin] : BINS;
    let last;
    for (const bin of bins) {
      let r;
      try { r = await exec(bin, args, { cwd, on, timeout: 15000 }); }
      catch (e) { last = e; continue; }
      this.bin = bin;
      if (r.code !== 0) throw new Error((r.stderr || r.stdout).trim() || `cairn exited ${r.code}`);
      return r.stdout;
    }
    this.bin = null;
    throw new Error(`cairn not found (${last})`);
  }

  // Runs `cairn comment <args>` as the reviewer through the same path as reads (exec {cwd, on},
  // so remote spaces work), then reloads the open Artifact at once instead of waiting for the poll.
  // --author reviewer is explicit: it equals the role default, but a CAIRN_AUTHOR in herdr's
  // environment (local or remote) would otherwise override it. Callers clear their own draft only
  // when ok is true; on failure the cairn error text is in writeError for rendering under the composer.
  async write(args, id, cx) {
    const loc = location(), context = this.context;
    this.writeError = null;
    let out;
    try {
      out = JSON.parse(await this.cairn(["--json", "--role", "reviewer", "--author", "reviewer", "comment", ...args], loc));
    } catch (e) {
      const error = String(e.message ?? e);
      this.writeError = error; cx.notify();
      return { ok: false, error };
    }
    // The write landed; a failed reload only shows in the panel's error line.
    try { await this.loadDetail(id, loc, context); } catch (e) { this.error = String(e.message ?? e); }
    cx.notify();
    return { ok: true, out };
  }

  draftKey(target) { return JSON.stringify([this.context, this.view, target]); }

  // Opens the composer for `target` (any JSON-able value naming where the Comment goes, e.g.
  // "revision"). onSend(text, cx) must resolve to write()'s {ok, error}; it is the only place
  // that knows the cairn arguments. A draft saved for the same (space, Artifact, target) returns.
  openComposer(target, onSend, cx) {
    // composer is set before set_value so the change event files the text under the new key.
    this.composer = { key: this.draftKey(target), target, onSend, sending: false };
    this.input.set_value(this.drafts.get(this.composer.key) ?? "");
    this.writeError = null; this.writeErrorThread = null;
    this.input.focus(); cx.notify();
  }

  // Hides the composer. The draft stays in `drafts` unless discard (Escape, or a successful send).
  closeComposer({ discard } = {}) {
    if (!this.composer) return;
    const { key } = this.composer;
    this.composer = null;
    if (discard) this.drafts.delete(key);
    this.input.set_value("");
    this.writeError = null;
  }

  // Called from a click callback, whose cx is invalid after the first await: the async work runs
  // in cx.spawn and uses the cx it is handed.
  sendComposer(cx) {
    const c = this.composer, text = this.input.value();
    if (!c || c.sending || !text.trim()) return;
    // cairn reads a body of exactly "-" from stdin even after "--", so it cannot be stored.
    if (text.trim() === "-") { this.writeError = 'A comment of just "-" cannot be sent; add more text.'; this.writeErrorThread = null; cx.notify(); return; }
    c.sending = true; this.writeErrorThread = null; cx.notify();
    cx.spawn(async (cx) => {
      let r;
      try { r = await c.onSend(text, cx); } catch (e) { r = { ok: false, error: String(e.message ?? e) }; this.writeError = r.error; }
      c.sending = false;
      if (r.ok) {
        this.drafts.delete(c.key);
        if (this.composer === c) this.closeComposer();
      }
      cx.notify();
    });
  }

  // Reply composers target ["reply", threadRootId]; the Artifact-level one targets "revision".
  isReplyComposer() { return Boolean(this.composer) && Array.isArray(this.composer.target) && this.composer.target[0] === "reply"; }
  isReplyTo(th) { return this.isReplyComposer() && this.composer.target[1] === th.id; }

  composerView(t) {
    const text = this.input.value(), c = this.composer, canSend = !c.sending && text.trim().length > 0;
    const button = (id, label, primary, on) => h_flex().id(id).h(28).px(12).items_center().rounded(7)
      .border_1().border_color(primary ? t.solid : t.input).bg(primary ? t.solid : t.raised)
      .text_color(primary ? t.solid_foreground : t.foreground).text_size(12).font_medium()
      .when(on, (e) => e.cursor_pointer().hover((s) => s.opacity(0.88)).on_click((_e, cx) => on(cx)))
      .when(!on, (e) => e.opacity(0.5)).child(label);
    return v_flex().id("cairn-composer").flex_none().gap(6).p(8).rounded(7).border_1().border_color(t.border)
      .on_key_down((e, cx) => { if (e.key === "escape") { this.closeComposer({ discard: true }); cx.stop_propagation(); cx.notify(); } })
      .child(Input.new(this.input).h(32).px(10).rounded(7).border_1().border_color(this.inputFocused ? t.accent : t.input).bg(t.background).text_size(12.5).text_color(t.foreground))
      .when(this.writeErrorThread === null && Boolean(this.writeError), (e) => e.child(this.writeErrorLine(t)))
      .child(h_flex().gap(8).justify_end()
        .child(button("cairn-composer-cancel", "Cancel", false, (cx) => { this.closeComposer({ discard: true }); cx.notify(); }))
        .child(button("cairn-composer-send", c.sending ? "Sending..." : "Send", true, canSend ? (cx) => this.sendComposer(cx) : null)));
  }

  writeErrorLine(t) {
    return div().text_xs().text_color("#e5484d").child(this.writeError ?? "");
  }

  refresh(cx) {
    if (this.loading) return;
    const loc = location(), context = key();
    if (context !== this.context) {
      // A different space or folder: park this one's state and restore the target's, so coming
      // back finds the same Artifact open. A context never visited starts with no "seen" map,
      // so its existing Artifacts do not read as new.
      if (this.context !== null) this.parked.set(this.context, { seen: this.seen, items: this.items, view: this.view, detail: this.detail, threads: this.threads });
      const s = this.parked.get(context) ?? { seen: null, items: [], view: null, detail: null, threads: [] };
      this.closeComposer();
      this.killAudio();
      this.context = context; this.seen = s.seen; this.items = s.items; this.view = s.view; this.detail = s.detail; this.threads = s.threads;
    }
    if (!loc.cwd) return;
    this.loading = true;
    cx.spawn(async (cx) => {
      try {
        const out = JSON.parse(await this.cairn(["--json", "list", "--limit", "200"], loc));
        if (key() !== context) return;
        const items = out.artifacts ?? [];
        const changed = this.seen === null ? [] : items.filter((a) => this.seen[a.id] === undefined || a.latest_revision > this.seen[a.id]);
        this.seen = Object.fromEntries(items.map((a) => [a.id, a.latest_revision]));
        this.items = items; this.error = null;
        // Newest activity is first, so changed[0] is the one to show.
        if (changed.length) this.reveal(changed[0], loc, context, cx);
        else if (this.view) await this.loadDetail(this.view, loc, context);
      } catch (e) { if (key() === context) this.error = String(e.message ?? e); }
      finally { this.loading = false; cx.notify(); }
    });
  }

  reveal(item, loc, context, cx) {
    if (this.view !== item.id) { this.closeComposer(); this.killAudio(); }
    this.view = item.id;
    run("layout.select", { stack: PANEL.stack, child: PANEL.child });
    run("layout.resize", { id: PANEL.id, weight: PANEL.weight });
    run("layout.show", { id: PANEL.id });
    cx.spawn(async (cx) => { await this.loadDetail(item.id, loc, context).catch(() => {}); cx.notify(); });
  }

  async loadDetail(id, loc, context) {
    const item = this.items.find((a) => a.id === id);
    if (!item) return;
    const rev = item.latest_revision;
    const comments = settleComments(this.cairn(["--json", "comment", "list", id, "--all"], loc));
    const detail = { id, rev, kind: item.kind, body: null, parts: null, pic: null, clip: null };
    if (item.kind === "image" || item.kind === "diagram") {
      detail.pic = await this.fetchPic(id, rev, loc).catch(() => null);
      // A diagram that will not render still shows its source.
      if (item.kind === "diagram" && !detail.pic) detail.body = await this.cairn(["get", `${id}@${rev}`], loc).catch(() => null);
    } else if (item.kind === "markdown") {
      detail.body = await this.cairn(["get", `${id}@${rev}`], loc);
      // The outline only decorates: a failure (or an older cairn without `line`) leaves the page
      // without Section buttons and says so in the header line.
      let notice = null;
      const [embedsOut, sections] = await Promise.all([
        this.cairn(["--json", "embeds", `${id}@${rev}`], loc),
        this.cairn(["--json", "outline", `${id}@${rev}`], loc).then((o) => {
          const list = JSON.parse(o).sections ?? [];
          if (list.some((s) => !Number.isInteger(s.line))) { notice = "Section buttons need a newer cairn (outline has no line numbers)."; return []; }
          return list;
        }).catch((e) => { notice = `Section buttons unavailable: ${String(e?.message ?? e).split("\n")[0]}`; return []; }),
      ]);
      const { embeds } = JSON.parse(embedsOut);
      if (notice) detail.notice = notice;
      detail.parts = [];
      for (const p of splitAtEmbeds(detail.body, embeds, sections.map((s) => ({ line: s.line, path: s.path })))) {
        const e = p.embed;
        if (!e) { detail.parts.push(p); continue; }
        // A dangling or unfetchable target gets a placeholder; it never fails the page.
        if (e.dangling) detail.parts.push({ ...p, pic: null });
        else if (e.kind === "audio") detail.parts.push({ ...p, clip: await this.loadClip(e.target_id, e.target_revision, loc) });
        else detail.parts.push({ ...p, pic: await this.fetchPic(e.target_id, e.target_revision, loc).catch(() => null) });
      }
      detail.parts = withClipKeys(detail.parts);
    } else if (item.kind === "audio") {
      detail.clip = await this.loadClip(id, rev, loc);
    }
    // Await the Threads before the context check so detail and threads are assigned in one
    // synchronous step; a render between them would pair new parts with stale Threads.
    const settled = await comments;
    if (key() !== context || this.view !== id) return;
    // Only after that check, so a stale load cannot touch another page's player. A reload keeps
    // a player whose key is still on the page; one with nothing to play is rebuilt.
    if (detail.kind === "audio") {
      const clipKey = `${id}@${rev}`;
      if (this.audio?.key !== clipKey || !this.audio.file) this.selectClip(detail.clip, clipKey);
    } else if (this.audio && !detail.parts?.some((p) => p.clipKey === this.audio.key)) this.killAudio();
    const merged = withComments(detail, settled);
    this.detail = merged.detail;
    this.threads = merged.threads;
  }

  // Fetches the cached file for id@rev, returning {rel, abs, name}. Shared by fetchPic and audio.
  async fetchFile(id, rev, loc) {
    const tag = cacheTag(loc.on);
    const rel = cacheRel(tag, id, rev), dir = `${appHome()}/${rel}`;
    // The cache is handled through exec: Herdr denies a mod's `fs` module any path outside its
    // own granted roots, and the cache must stay out of mods/ (writing there reloads the mod).
    const list = async () => (await exec("ls", [dir])).stdout.split("\n")[0];
    let name = await list();
    if (!name) {
      const made = await exec("mkdir", ["-p", dir]);
      if (made.code !== 0) throw new Error(made.stderr.trim() || `cannot create ${dir}`);
      try {
        if (loc.on) await this.copyRemotePic(`${id}@${rev}`, dir, loc);
        else await this.cairn(["--json", "get", `${id}@${rev}`, "--out", dir], loc);
      } catch (e) { await exec("rm", ["-rf", "--", dir]).catch(() => {}); throw e; }
      name = await list();
    }
    return name ? { rel, abs: `${dir}/${name}`, name } : null;
  }

  // Returns { path, w, h } for an image or diagram (cairn renders Mermaid itself), cached per
  // machine and id@rev because revisions are immutable. On another machine the files are
  // produced there and copied back as base64 over exec (stdout is text, capped at 8 MiB).
  async fetchPic(id, rev, loc) {
    const f = await this.fetchFile(id, rev, loc);
    if (!f) return null;
    if (f.name.endsWith(".svg")) {
      // cat, not readTextFile: that stops at 1 MiB and an svg may be 10.
      const r = await exec("cat", ["--", f.abs]);
      if (r.code === 0 && r.stdout.includes("var(--")) await writeTextFile(f.abs, flattenCssVars(r.stdout), r.stdout);
    }
    return { path: `${f.rel}/${f.name}`, ...(await naturalSize(f.abs)) };
  }

  // Renders the first file of `ref` into a temp dir on the remote machine and writes it to
  // `dir` here. Line 1 of the output is the file name, the rest is its base64.
  async copyRemotePic(ref, dir, { cwd, on }) {
    const script = 'd=$(mktemp -d) || exit 1; trap \'rm -rf "$d"\' EXIT; cairn get "$1" --out "$d" >/dev/null || exit 1; f=$(ls "$d" | head -n1); printf "%s\\n" "$f"; base64 < "$d/$f"';
    const r = await exec("sh", ["-c", script, "sh", ref], { cwd, on, timeout: 30000 });
    if (r.code !== 0) throw new Error((r.stderr || r.stdout).trim() || `remote cairn exited ${r.code}`);
    const nl = r.stdout.indexOf("\n"), name = r.stdout.slice(0, nl).replace(/[^\w.@-]/g, "_");
    if (nl < 1 || !name) throw new Error("remote cairn produced no file");
    if (r.stdout.length >= 8 * 1024 * 1024 - 1024) throw new Error("image too large to copy from the remote machine");
    // Herdr writes text only and the payload is too big for argv: park the base64, then decode it.
    const b64 = `${dir}.b64`;
    await exec("rm", ["-f", "--", b64]); // one left by an interrupted copy would block the write
    await writeTextFile(b64, r.stdout.slice(nl + 1).replace(/\s+/g, ""), null);
    const d = await exec("sh", ["-c", 'base64 -d < "$1" > "$2"; s=$?; rm -f -- "$1"; exit $s', "sh", b64, `${dir}/${name}`]);
    if (d.code !== 0) throw new Error(d.stderr.trim() || "cannot decode the copied file");
  }

  // --- Audio player methods ---

  // Probe whether ffplay is available on this machine, once per context.
  async probePlayer(loc) {
    if (this.player?.probedContext === this.context) return;
    let hasFfplay = false;
    try { const r = await exec("sh", ["-c", "command -v ffplay"], { cwd: loc.cwd, on: loc.on }); hasFfplay = r.code === 0; } catch {}
    this.player = { kind: pickPlayer({ remote: Boolean(loc.on), hasFfplay }).rung, probedContext: this.context };
  }

  // Fetches what playing id@rev needs: {id, rev, file, dur, reason}. `file` is null when it cannot
  // be played here, and `reason` then says why.
  async loadClip(id, rev, loc) {
    // Probe the player once per context.
    await this.probePlayer(loc).catch(() => {});
    const rung = pickPlayer({ remote: Boolean(loc.on), hasFfplay: this.player?.kind === "ffplay" });
    const f = rung.rung === "open" ? null : await this.fetchFile(id, rev, loc).catch(() => null);
    const dur = f ? await this.getDuration(f.abs) : null;
    if (f) this.evictCache().catch(() => {});
    return { id, rev, file: f?.abs ?? null, dur, reason: rung.reason ?? (f ? null : "Could not fetch the audio file.") };
  }

  // Makes `clip` the one player, stopped at 0. The returned promise settles when the previous
  // player has been killed.
  selectClip(clip, key) {
    const killed = this.halt();
    this.audio = {
      ...clip, key,
      term: null,
      pos: 0, offset: 0,
      playing: false,
      startedAt: 0,
      run: 0, // bumped by halt(); async work from an earlier run is stale
    };
    this.seek.set_value(0);
    return killed;
  }

  // Play on an embed row: it takes the player over from whichever row had it.
  playClip(clip, key, cx) {
    if (checking()) return;
    const killed = this.selectClip(clip, key), a = this.audio;
    cx.spawn(async (cx) => {
      await killed;
      if (this.audio === a) await this.playFrom(0);
      cx.notify();
    });
    cx.notify();
  }

  // Duration via ffprobe, memoized by id@rev (revisions are immutable).
  async getDuration(abs) {
    const key = abs;
    if (this.durations.has(key)) return this.durations.get(key);
    let dur = null;
    try {
      const r = await exec("ffprobe", ["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1", abs]);
      if (r.code === 0) { const v = parseFloat(r.stdout.trim()); if (Number.isFinite(v)) dur = v; }
    } catch {}
    this.durations.set(key, dur);
    return dur;
  }

  // Detaches the player synchronously, so a tick or launch still awaiting hc sees that it is
  // stale and leaves the state alone. The returned promise settles when the kill has run.
  halt() {
    const a = this.audio;
    if (!a) return Promise.resolve();
    const term = a.term;
    a.run += 1; a.term = null; a.playing = false;
    return term && !checking() ? hc(["kill", term]).catch(() => {}) : Promise.resolve();
  }

  // Start playback from `offset` seconds, replacing any live player.
  async playFrom(offset) {
    const a = this.audio;
    if (checking() || !a?.file) return;
    const killed = this.halt(), run = a.run;
    const current = () => this.audio === a && a.run === run;
    a.offset = a.pos = offset; a.reason = null;
    await killed;
    if (!current()) return;
    try {
      const r = await hc(["run", "--bg", "--json", "--label", "cairn=audio", "--no-parent", "--", ...playerArgv("ffplay", a.file, offset)]);
      const term = JSON.parse(r.stdout).address;
      // Paused, stopped, re-seeked or left while launching: this player is unwanted.
      if (!current()) { await hc(["kill", term]); return; }
      a.term = term; a.playing = true; a.startedAt = Date.now();
    } catch (e) {
      if (current()) a.reason = `Could not start player: ${String(e.message ?? e).split("\n")[0]}`;
    }
  }

  stopAudio(cx) {
    if (checking() || !this.audio) return;
    this.halt();
    this.audio.offset = this.audio.pos = 0;
    this.seek.set_value(0);
    cx.notify();
  }

  pauseAudio(cx) {
    if (checking() || !this.audio) return;
    this.halt();
    this.audio.offset = this.audio.pos;
    cx.notify();
  }

  seekTo(secs, cx) {
    if (checking() || !this.audio) return;
    cx.spawn(async () => { await this.playFrom(Math.max(0, secs)); });
  }

  // Kill audio and forget the player when leaving the detail view, so sound doesn't follow you
  // out and coming back starts clean.
  killAudio() {
    this.halt();
    this.audio = null;
  }

  tickAudio(cx) {
    const a = this.audio;
    if (!a?.playing || checking()) return;
    const run = a.run, term = a.term;
    const current = () => this.audio === a && a.run === run;
    cx.spawn(async (cx) => {
      try {
        const info = JSON.parse((await hc(["get", term, "--json"])).stdout);
        const live = info.state === "live";
        const screen = (await hc(["read", term, "--lines", live ? "5" : "20"])).stdout;
        if (!current()) return;
        const elapsed = a.offset + (Date.now() - a.startedAt) / 1000;
        const clock = parseFfplayClock(screen);
        if (live) {
          a.pos = clock ?? elapsed;
        } else {
          // The last tick can trail the end by a whole interval, so elapsed time counts too.
          a.reason = exitReason(screen, Math.max(clock ?? 0, elapsed), a.dur);
          a.term = null; a.playing = false;
          if (a.reason) a.offset = a.pos;
          else { a.pos = a.dur ?? a.pos; a.offset = 0; }
        }
        if (a.dur > 0) this.seek.set_value(Math.min(100, (a.pos / a.dur) * 100));
        cx.notify();
      } catch { /* transient hc failure, skip tick */ }
    });
  }

  // Evict old cache directories beyond the newest `keep`.
  async evictCache(keep = 64) {
    if (checking()) return;
    try {
      const dir = `${appHome()}/${CACHE}`;
      const r = await exec("ls", ["-1t", dir]);
      if (r.code !== 0) return;
      const names = r.stdout.split("\n").filter(Boolean);
      const current = this.audio ? cacheRel(cacheTag(location().on), this.audio.id, this.audio.rev).split("/").pop() : null;
      for (const name of evictionPlan(names, keep)) {
        if (name === current) continue;
        try { await exec("rm", ["-rf", "--", `${dir}/${name}`]); } catch {}
      }
    } catch {}
  }

  // Opens the artifact in the cairn web UI. `cairn view` prints the URL (honoring CAIRN_URL);
  // it does not check that `cairn serve` is running, so probe first rather than open a dead tab.
  openInBrowser(id, rev, cx) {
    const loc = location();
    if (loc.on) { notify({ title: "Cairn", body: "Open in browser is only supported for local spaces.", level: "warning" }); return; }
    cx.spawn(async (cx) => {
      try {
        const url = (await this.cairn(["view", `${id}@${rev}`], loc)).trim();
        let up = true;
        try { await fetch(url); } catch { up = false; }
        if (!up) { notify({ title: "Cairn", body: `Nothing is listening at ${url}. Run \`cairn serve\`.`, level: "warning" }); return; }
        const r = await exec("open", [url]).catch(() => exec("xdg-open", [url]));
        if (r.code !== 0) throw new Error(r.stderr);
      } catch (e) { notify({ title: "Cairn", body: `Cannot open browser: ${e.message ?? e}`, level: "error" }); }
    });
  }

  // TextView.markdown has no styling hooks, so a fenced block is drawn here: raised background,
  // border and the mono font, which sets it apart from prose far more than TextView's default.
  codeBlock(code, t) {
    return div().w_full().p(10).rounded(6).border_1().border_color(t.border).bg(t.raised)
      .font_family(settings().font_family ?? "JetBrains Mono").text_size(12).text_color(t.foreground).child(code);
  }

  picElement(pic, t) {
    if (!pic) return null;
    // on_size_change measures window pixels; style lengths are scaled by the app's zoom.
    const max = Math.max(120, (this.width ?? 340) / (settings().zoom || 1) - 30);
    const w = pic.w ? Math.min(pic.w, max) : max, h = pic.w && pic.h ? w * pic.h / pic.w : w * 0.6;
    return div().flex_none().rounded(6).overflow_hidden().border_1().border_color(t.border).bg("#ffffff").w(w).h(h).child(image(pic.path).flex_none().w(w).h(h));
  }

  audioButton(id, label, t, on) {
    return div().id(id).px(7).py(3).rounded(5).cursor_pointer()
      .text_size(11).text_color(t.muted).hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => on(cx)).child(label);
  }

  // One embedded clip in a markdown page: caption, then either the transport (the row that holds
  // the player), a Play button, or why it cannot be played here.
  clipRow(p, i, t) {
    const { clip, embed } = p, active = this.audio?.key === p.clipKey;
    return v_flex().flex_none().gap(4)
      .child(h_flex().gap(8).items_center()
        .child(div().flex_1().min_w(0).truncate().text_size(12).text_color(t.foreground).child(embed.alt || embed.target_id))
        .when(!active, (e) => e.child(div().flex_none().text_size(11).text_color(t.dim).child(fmtTime(clip.dur))))
        .when(!active && Boolean(clip.file), (e) => e.child(this.audioButton(`cairn-clip-${i}-play`, "\u25B6 Play", t, (cx) => this.playClip(clip, p.clipKey, cx)))))
      .when(!active && !clip.file, (e) => e.child(div().text_size(11).text_color(t.dim).child(clip.reason)))
      .when(active, (e) => e.children(this.audioBlock(t)));
  }

  audioBlock(t) {
    const a = this.audio;
    if (!a) return [div().text_size(11).text_color(t.dim).child("Loading\u2026")];
    // Nothing to play (no player, remote space, failed fetch): the reason alone. A failure of a
    // playable clip keeps the controls, with the reason under them.
    if (!a.file) {
      return [div().text_size(11).text_color(t.dim).child(a.reason)];
    }
    const btn = (id, label, on) => this.audioButton(id, label, t, on);
    const durStr = fmtTime(a.dur);
    const posStr = fmtTime(a.pos);
    return [
      v_flex().gap(8).p(10).rounded(7).border_1().border_color(t.border)
        .child(h_flex().gap(8).items_center()
          .child(div().text_size(12).text_color(t.foreground).child(`${posStr} / ${durStr}`))
          .child(div().flex_1())
          .when(!a.playing, (e) => e.child(btn("cairn-audio-play", "\u25B6 Play", (cx) => {
            cx.spawn(async () => { await this.playFrom(a.offset || 0); });
          })))
          .when(a.playing, (e) => e.child(btn("cairn-audio-pause", "\u23F8 Pause", (cx) => { this.pauseAudio(cx); })))
          .when(a.playing, (e) => e.child(btn("cairn-audio-stop", "\u25A0 Stop", (cx) => { this.stopAudio(cx); })))
          .child(btn("cairn-audio-back10", "\u221210s", (cx) => { this.seekTo(Math.max(0, a.pos - 10), cx); }))
          .child(btn("cairn-audio-fwd10", "+10s", (cx) => { this.seekTo(a.pos + 10, cx); })))
        .child(Slider.new(this.seek).child(
          SliderTrack.new(this.seek).flex().items_center().h(24).w_full().child(
            SliderIndicator.new(this.seek)
              .relative().w_full().h(6).rounded(3).bg(t.input ?? "#e5e7eb")
              .range_style((fill) => fill.rounded(3).bg(t.solid ?? "#2563eb"))
              .child(SliderThumb.new(this.seek).size(14).rounded(7).bg(t.solid ?? "#2563eb").ml(-7)))),
        )
        .when(a.reason, (e) => e.child(div().text_size(10).text_color(t.dim).child(a.reason))),
    ];
  }

  open(id, cx) {
    this.closeComposer();
    this.killAudio();
    this.view = id; this.detail = null; this.threads = []; this.writeError = null;
    const loc = location(), context = this.context;
    cx.spawn(async (cx) => {
      try { await this.loadDetail(id, loc, context); } catch (e) { this.error = String(e.message ?? e); }
      cx.notify();
    });
    cx.notify();
  }

  header(t, title, back) {
    return h_flex().h(42).flex_none().px(14).gap(8).items_center().border_b(1).border_color(t.border)
      .when(back, (e) => e.child(div().id("cairn-back").px(6).py(2).rounded(5).cursor_pointer().text_color(t.muted).hover((s) => s.bg(t.hover)).on_click((_e, cx) => { this.closeComposer(); this.killAudio(); this.view = null; this.detail = null; cx.notify(); }).child("←")))
      .child(div().font_semibold().flex_1().min_w(0).truncate().child(title));
  }

  indexView(t) {
    const open = this.items.reduce((n, a) => n + a.open_threads, 0);
    return [
      this.header(t, "Cairn").child(div().px(5).py(1).rounded(4).border_1().border_color(t.border).text_size(10).text_color(t.muted).child(`${this.items.length} artifacts`))
        .when(open > 0, (e) => e.child(div().text_size(11).text_color(t.blocked).child(`${open} open`))),
      div().flex_1().min_h(0).relative()
        .child(v_flex().id("cairn-list").absolute().inset_0().overflow_y_scroll().p(6).children(this.items.map((a) =>
          h_flex().id(`cairn-${a.id}`).h(36).flex_none().px(8).gap(8).items_center().rounded(7).cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.open(a.id, cx))
            .child(div().w(52).flex_none().text_size(10).text_color(t.dim).child(a.kind))
            .child(div().flex_1().min_w(0).truncate().child(a.name))
            .when(a.open_threads > 0, (e) => e.child(div().text_size(11).text_color(t.blocked).child(`${a.open_threads}●`)))
            .child(div().text_size(11).text_color(t.dim).child(`r${a.latest_revision} · ${ago(a.updated_at)}`)))))
        .when(!this.items.length, (e) => e.child(div().absolute().top(6).p(8).text_color(t.dim).child(this.error || (this.loading ? "Loading…" : "No artifacts for this project"))))
        .child(Scrollbar.vertical("cairn-list").absolute().inset_0()),
    ];
  }

  threadCard(th, t) {
    return v_flex().gap(4).p(8).rounded(7).border_1().border_color(th.status === "open" ? t.blocked : t.border)
      .child(h_flex().gap(6).text_size(11).text_color(t.dim)
        .child(div().child(th.author)).child(div().child(th.locator?.section_path ?? (th.locator?.line_start ? `line ${th.locator.line_start}` : "whole revision")))
        .child(div().flex_1()).child(div().child(`${th.status}${th.stale ? " · stale" : ""}`))
        .child(div().id(`cairn-thread-${th.id}-toggle`).flex_none().px(7).py(3).rounded(5).cursor_pointer().text_size(11).text_color(t.muted).hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => cx.spawn(async (cx) => {
            this.writeErrorThread = th.id;
            await this.write([th.status === "open" ? "resolve" : "reopen", String(th.id)], this.view, cx);
          }))
          .child(th.status === "open" ? "Resolve" : "Reopen"))
        .child(div().id(`cairn-thread-${th.id}-reply`).flex_none().px(7).py(3).rounded(5).cursor_pointer().text_size(11).text_color(t.muted).hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => this.openComposer(["reply", th.id], (text, cx) => this.write(["add", this.view, "--reply", String(th.id), "--", text], this.view, cx), cx))
          .child("Reply")))
      .child(div().text_size(12).child(th.body))
      .children((th.replies ?? []).map((r) => div().pl(10).text_size(12).text_color(t.muted).child(`${r.author}: ${r.body}`)))
      .when(this.writeErrorThread === th.id && Boolean(this.writeError), (e) => e.child(this.writeErrorLine(t)))
      .when(this.isReplyTo(th), (e) => e.child(this.composerView(t)));
  }

  detailView(t) {
    const item = this.items.find((a) => a.id === this.view);
    const d = this.detail;
    const { byPart, rest } = placeThreads(this.threads, d?.kind === "markdown" ? d.parts : null, d?.rev);
    const withThreads = (i, el) => byPart.has(i) ? v_flex().gap(8).child(el).children(byPart.get(i).map((th) => this.threadCard(th, t))) : el;
    return [
      this.header(t, item ? item.name : this.view, true).child(div().flex_none().text_size(11).text_color(t.dim).child(item ? `${item.kind} · r${item.latest_revision}` : ""))
        .when(Boolean(item), (e) => e.child(div().id("cairn-comment").flex_none().px(7).py(3).rounded(5).cursor_pointer().text_size(11).text_color(t.muted).hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => { if (!d) return; this.openComposer("revision", (text, cx) => this.write(["add", `${item.id}@${d.rev}`, "--", text], item.id, cx), cx); }).child("Comment on this revision")))
        .when(Boolean(item), (e) => e.child(div().id("cairn-browser").flex_none().px(7).py(3).rounded(5).cursor_pointer().text_size(11).text_color(t.muted).hover((s) => s.bg(t.hover)).on_click((_e, cx) => { if (d) this.openInBrowser(item.id, d.rev, cx); }).child("Open ↗"))),
      div().flex_1().min_h(0).relative()
        .child(v_flex().id("cairn-doc").absolute().inset_0().overflow_y_scroll().p(14).gap(12)
          .when(!d, (e) => e.child(div().text_color(t.dim).child(this.error || "Loading…")))
          .when(Boolean(d?.notice), (e) => e.child(div().text_size(11).text_color(t.dim).child(d.notice)))
          .when(d && d.kind === "markdown", (e) => e.children((d.parts ?? []).map((p, i) => withThreads(i, p.embed
            ? (p.clip ? this.clipRow(p, i, t) : p.pic ? this.picElement(p.pic, t) : div().text_size(11).text_color(t.dim).child(`[embedded ${p.embed.target_id}${p.embed.dangling ? " (deleted)" : " cannot be shown here"}${p.embed.alt ? `: ${p.embed.alt}` : ""}]`))
            : h_flex().gap(6).items_start()
                .child(div().flex_1().min_w(0).child(codeFence(p.text) ? this.codeBlock(codeFence(p.text), t) : TextView.markdown(`cairn-md-${i}`, p.text).selectable()))
                .when(Boolean(item), (e) => e.child(div().id(`cairn-blk-${i}`).flex_none().px(7).py(3).rounded(5).cursor_pointer().text_size(11).text_color(t.muted).hover((s) => s.bg(t.hover))
                  .on_click((_e, cx) => {
                    if (p.section !== undefined) { this.openComposer(["section", p.section], (text, cx) => this.write(["add", `${item.id}@${d.rev}`, "--section", p.section, "--", text], item.id, cx), cx); return; }
                    const range = p.start === p.end ? String(p.start) : `${p.start}-${p.end}`;
                    this.openComposer(["lines", d.rev, p.start, p.end], (text, cx) => this.write(["add", `${item.id}@${d.rev}`, "--lines", range, "--", text], item.id, cx), cx);
                  }).child("+")))))))
          .when(d && d.pic, (e) => e.child(this.picElement(d.pic, t)))
          .when(d && d.kind === "diagram" && !d.pic, (e) => e.child(div().text_size(11).text_color(t.dim).child("Could not render this diagram; showing source.")).child(div().font_family(settings().font_family ?? "JetBrains Mono").text_size(11).child(d.body ?? "")))
          .when(d && d.kind === "image" && !d.pic, (e) => e.child(div().text_color(t.dim).child("Cannot show this image here.")))
          .when(d && d.kind === "html", (e) => e.child(div().text_color(t.dim).child("html bundles are not rendered in this panel (herdr has no web view). Open it in the cairn web UI.")))
          .when(d && d.kind === "audio", (e) => e.children(this.audioBlock(t)))
          .when(rest.length > 0, (e) => e.child(div().font_semibold().pt(6).border_t(1).border_color(t.border).child("Comments")))
          .children(rest.map((th) => this.threadCard(th, t))))
        .child(Scrollbar.vertical("cairn-doc").absolute().inset_0()),
      ...(this.composer && !this.isReplyComposer() ? [div().flex_none().p(8).border_t(1).border_color(t.border).child(this.composerView(t))] : []),
    ];
  }

  render(cx) {
    if (key() !== this.context) this.refresh(cx);
    const t = theme();
    return v_flex().id("cairn").track_focus(this.handle).on_key_down((e, cx) => { if (e.key === "escape") { run("layout.hide", { id: PANEL.id }); cx.stop_propagation(); } }).on_size_change((size, cx) => { if (this.width !== size.width) { this.width = size.width; cx.notify(); } }).size_full().min_h(0).rounded(10).overflow_hidden().bg(t.background).border_1().border_color(t.border).text_color(t.foreground).text_size(13)
      .children(this.view ? this.detailView(t) : this.indexView(t));
  }
}
