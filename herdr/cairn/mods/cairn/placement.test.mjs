// Run: node placement.test.mjs. Loads the pure splitAtEmbeds/placeThreads out of main.js
// (which imports host-only modules, so it cannot be imported directly).
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";

const src = readFileSync(new URL("./main.js", import.meta.url), "utf8");
const from = src.indexOf("function blocksOf"), to = src.indexOf("// Cairn review panel");
assert(from > 0 && to > from, "markers not found in main.js");
const { blocksOf, splitAtEmbeds, withClipKeys, placeThreads, settleComments, withComments,
  cacheTag, cacheRel, parseFfplayClock, exitReason, playerArgv, pickPlayer, evictionPlan, fmtTime } =
  new Function(`const CACHE = "data/cairn-cache"; ${src.slice(from, to)}; return { blocksOf, splitAtEmbeds, withClipKeys, placeThreads, settleComments, withComments, cacheTag, cacheRel, parseFfplayClock, exitReason, playerArgv, pickPlayer, evictionPlan, fmtTime };`)();

// Mirrors loadDetail: embed parts keep their span and gain pic.
const build = (md, embeds, heads) => splitAtEmbeds(md, embeds, heads).map((p) => (p.embed ? { ...p, pic: null } : p));
const th = (id, locator, revision = 2) => ({ id, revision, locator });

const md = ["# A", "text", "![x](cairn:art1)", "more", "![y](cairn:art2)"].join("\n");
const embeds = [{ line: 3 }, { line: 5 }];
const parts = build(md, embeds, [{ line: 1, path: "A" }]);
const at = (r, id) => [...r.byPart].find(([, v]) => v.some((t) => t.id === id))?.[0];

let r = placeThreads([th("onEmbed", { line_start: 3 })], parts, 2);
assert.equal(parts[at(r, "onEmbed")].embed.line, 3); assert.equal(r.rest.length, 0);

// Past the last (embed) part: falls back to the last part.
r = placeThreads([th("past", { line_start: 99 })], parts, 2);
assert.equal(at(r, "past"), parts.length - 1); assert.equal(r.rest.length, 0);

r = placeThreads([th("sec", { section_path: "A" })], parts, 2);
assert.equal(parts[at(r, "sec")].section, "A");

r = placeThreads([th("old", { line_start: 3 }, 1), th("none", undefined)], parts, 2);
assert.equal(r.byPart.size, 0); assert.equal(r.rest.length, 2);


// Block splitting: each text part is one Block with its exact lines; headings keep the section.
{
  const span = (ps) => ps.map((p) => (p.embed ? ["embed", p.start] : [p.start, p.end]));
  let ps = splitAtEmbeds("one\ntwo\n\nthree", [], []);
  assert.deepEqual(span(ps), [[1, 2], [4, 4]]); assert.equal(ps[0].text, "one\ntwo");

  ps = splitAtEmbeds(["para", "", "```js", "a", "", "b", "```", "", "tail"].join("\n"), [], []);
  assert.deepEqual(span(ps), [[1, 1], [3, 7], [9, 9]]);

  ps = splitAtEmbeds(["- a", "", "- b", "  more", "", "after"].join("\n"), [], []);
  assert.deepEqual(span(ps), [[1, 4], [6, 6]]);

  ps = splitAtEmbeds(["# A", "intro", "", "body", "## B", "x"].join("\n"), [], [{ line: 1, path: "A" }, { line: 5, path: "A/B" }]);
  assert.deepEqual(span(ps), [[1, 1], [2, 2], [4, 4], [5, 5], [6, 6]]);
  assert.deepEqual(ps.map((p) => p.section), ["A", undefined, undefined, "A/B", undefined]);

  ps = splitAtEmbeds(["a", "", "![x](cairn:art1)", "", "b"].join("\n"), [{ line: 3 }], []);
  assert.deepEqual(span(ps), [[1, 1], ["embed", 3], [5, 5]]);

  // A line Thread lands under its Block; a gap (blank) line under the preceding Block.
  ps = splitAtEmbeds("one\ntwo\n\nthree", [], []);
  r = placeThreads([th("in", { line_start: 2 }), th("gap", { line_start: 3 })], ps, 2);
  assert.equal(at(r, "in"), 0); assert.equal(at(r, "gap"), 0); assert.equal(r.rest.length, 0);
}

// A rejected comment list yields detail with empty threads and a notice, never a throw.
{
  const ok = await settleComments(Promise.resolve('{"threads":[{"id":"t"}]}'));
  assert.deepEqual(withComments({ id: "a" }, ok), { detail: { id: "a" }, threads: [{ id: "t" }] });
  const bad = await settleComments(Promise.reject(new Error("db busy\nmore")));
  const m = withComments({ id: "a", notice: "N." }, bad);
  assert.deepEqual(m.threads, []);
  assert.equal(m.detail.notice, "N. Comments unavailable: db busy");
  assert.equal(withComments({ id: "a" }, bad).detail.notice, "Comments unavailable: db busy");
  assert.ok((await settleComments(Promise.resolve("not json"))).error, "bad JSON settles with an error");
}

// Audio embeds: own-line splits; inline, list-item and reference-style ones append a row after
// their Block, whose text is unchanged. Inline images stay in the text only.
{
  const audio = (line) => ({ line, kind: "audio", target_id: "clip", target_revision: 1, dangling: false });
  const shape = (ps) => ps.map((p) => (p.embed ? ["embed", p.start] : [p.start, p.end]));
  let ps = splitAtEmbeds(["a", "", "![m](cairn:clip)", "", "b"].join("\n"), [audio(3)]);
  assert.deepEqual(shape(ps), [[1, 1], ["embed", 3], [5, 5]]);

  const src = ["intro ![m](cairn:clip) text", "more", "", "- one", "- two ![n](cairn:clip)", "", "![r][x]", "", "[x]: cairn:clip"].join("\n");
  ps = splitAtEmbeds(src, [audio(1), audio(5), audio(7)]);
  assert.deepEqual(shape(ps), [[1, 2], ["embed", 1], [4, 5], ["embed", 5], [7, 7], ["embed", 7], [9, 9]]);
  assert.equal(ps[0].text, "intro ![m](cairn:clip) text\nmore");
  r = placeThreads([th("line", { line_start: 1 }), th("item", { line_start: 5 })], ps, 2);
  assert.equal(at(r, "line"), 0); assert.equal(at(r, "item"), 2);

  // Under a heading, the inline row follows the heading's section Block.
  ps = splitAtEmbeds("# A ![m](cairn:clip)\nx", [audio(1)], [{ line: 1, path: "A" }]);
  assert.deepEqual(shape(ps), [[1, 1], ["embed", 1], [2, 2]]); assert.equal(ps[0].section, "A");

  ps = splitAtEmbeds("see ![i](cairn:pic) here", [{ line: 1, kind: "image" }]);
  assert.deepEqual(shape(ps), [[1, 1]]);

  // Keys tell rows of one Revision apart; images and deleted targets get none.
  const part = (embed) => ({ embed });
  const keys = withClipKeys([
    { text: "t" }, part(audio(1)), part({ kind: "image", target_id: "pic", target_revision: 1 }),
    part(audio(2)), part({ ...audio(3), target_revision: 2 }), part({ kind: null, dangling: true }),
  ]).map((p) => p.clipKey);
  assert.deepEqual(keys, [undefined, "clip@1#0", undefined, "clip@1#1", "clip@2#0", undefined]);
}

console.log("placement ok");

// --- Audio helper tests ---

// parseFfplayClock: multi-\r stream from ffplay status line.
{
  const stream = "ffplay version...\r\n  0.000 M-A vd=0.000 A-V=0.000\r\n  2.980 M-A vd=2.980 A-V=0.001\r\n  5.010 M-A vd=5.010 A-V=0.002\r\n";
  assert.equal(parseFfplayClock(stream), 5.01);
  // The Duration header precedes the first status line and is not a position.
  assert.equal(parseFfplayClock("Duration: 00:03:45.50, start: 0.000"), null);
  // Garbage returns null.
  assert.equal(parseFfplayClock("hello world no numbers here"), null);
  // Empty returns null.
  assert.equal(parseFfplayClock(""), null);
}

// exitReason: device errors win; otherwise only an early exit is a failure.
{
  assert.equal(exitReason("5.92 M-A", 5.92, 6), null);
  assert.equal(exitReason("", 5.1, 6), null);
  assert.equal(exitReason("2.00 M-A", 2, 6), "Playback stopped unexpectedly.");
  assert.match(exitReason("SDL_OpenAudio (2 channels): Couldn't open audio device\n", 6, 6), /^SDL_OpenAudio/);
}

// pickPlayer matrix.
{
  let p = pickPlayer({ remote: true, hasFfplay: true });
  assert.equal(p.rung, "open");
  assert.equal(p.reason, "This space is on another machine.");

  p = pickPlayer({ remote: false, hasFfplay: true });
  assert.equal(p.rung, "ffplay");
  assert.equal(p.reason, null);

  p = pickPlayer({ remote: false, hasFfplay: false });
  assert.equal(p.rung, "open");
  assert.ok(p.reason.length > 0);

  p = pickPlayer({ remote: true, hasFfplay: false });
  assert.equal(p.rung, "open");
}

// playerArgv: -ss absent at offset 0, present otherwise.
{
  const a0 = playerArgv("ffplay", "/tmp/x.ogg", 0);
  assert.ok(!a0.includes("-ss"), "no -ss at offset 0");
  assert.deepEqual(a0.slice(0, 4), ["sh", "-c", 'exec "$@"', "sh"]);
  assert.ok(a0.includes("ffplay"));
  assert.ok(a0.includes("/tmp/x.ogg"));

  const a20 = playerArgv("ffplay", "/tmp/x.ogg", 20);
  assert.ok(a20.includes("-ss"), "has -ss at offset 20");
  assert.ok(a20.includes("20"), "offset as string");
  assert.equal(a20[a20.indexOf("-af") + 1], "atrim=start=20", "trims up to the exact offset");
  assert.ok(!a0.includes("-af"), "no trim at offset 0");
}

// evictionPlan: keeps newest N, deletes rest.
{
  const names = Array.from({ length: 70 }, (_, i) => `dir${i}`);
  const del = evictionPlan(names, 64);
  assert.equal(del.length, 6);
  assert.deepEqual(del, names.slice(64));
  // Already within limit: nothing deleted.
  assert.deepEqual(evictionPlan(names.slice(0, 50), 64), []);
}

// fmtTime.
{
  assert.equal(fmtTime(0), "0:00");
  assert.equal(fmtTime(65), "1:05");
  assert.equal(fmtTime(600), "10:00");
  assert.equal(fmtTime(null), "--:--");
  assert.equal(fmtTime(NaN), "--:--");
  assert.equal(fmtTime(-5), "0:00");
}

// cacheRel differs per revision (once-per-Revision claim).
{
  const tag = cacheTag(null);
  assert.equal(tag, "");
  const r1 = cacheRel(tag, "abc", 1);
  const r2 = cacheRel(tag, "abc", 2);
  assert.notEqual(r1, r2, "different rev -> different cache path");
  assert.ok(r1.includes("abc@1"));
  assert.ok(r2.includes("abc@2"));
  // Machine prefix.
  const mtag = cacheTag("macbook");
  assert.equal(mtag, "macbook-");
  assert.ok(cacheRel(mtag, "abc", 1).includes("macbook-abc@1"));
}

console.log("audio helpers ok");
