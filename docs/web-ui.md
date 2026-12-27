# Web UI

The review UI is where the Reviewer reads Artifacts and discusses them. It is server-rendered HTML from axum routes using `maud`, enhanced by htmx fragments. No npm, no JavaScript build ([ADR 0006](adr/0006-server-rendered-web-ui-with-htmx-and-maud.md)). A throwaway prototype of the layout is at `.wayfinder/assets/web-ui-prototype/index.html`; it uses fake data and is a look to match, not code to reuse.

## Routes and assets

- The UI and `/api/v1` are served by `cairn serve`; routes include `/` (list) and `/a/<id>[@rev]` (Artifact page).
- htmx is pinned in the flake with `fetchurl` (`HTMX_JS`, stubbed by `build.rs` when unset). Hand-written CSS (`src/ui/style.css`) and htmx are embedded with `include_str!` and served from the UI port at `/static/<content-hash>/{htmx.js,app.css}` with an immutable cache header.
- `/?project=&kind=` filters the list (a plain GET form; htmx swaps only the table). `/a/<id>?rev=N` redirects to `/a/<id>@N`; the revision dropdown is that form.
- Posting a Comment or resolving a Thread calls core directly. The author is `serve --reviewer-name` with role reviewer.

## Artifact list

A plain table: name, Kind, project and worktree, latest Revision, open Thread count, size, updated. Filterable by project and Kind. Unscoped by default. Each row has a Delete button (confirm, then `POST /a/<id>/delete` with the current filters; the response is the redrawn table). Sorted by newest activity.

## Artifact page

- **Header**: name, Kind, a revision dropdown (the only revision navigation; there is no revision list in the sidebar). Viewing an old Revision shows a banner that it is not the latest, linking to the latest.
- **Markdown**: a sticky outline sidebar with open-Thread counts per Section. Threads render inline under the Section or line they anchor to. A line-number gutter and a per-heading "+ section" button start a new Thread.
- **Other Kinds** (html, image, diagram, audio): the same page with the Kind's frame in place of the text, full-bleed: it fills the page width and the height left below the header and title bar, with no border or padding. Comments are on the whole Revision. A "Comment on this revision" button in the header opens a modal dialog with the form (posting `whole=1` to the Revision's threads; on success the dialog closes and the Threads redraw), and a "Comments" link jumps to the Thread list below the frame. Markdown keeps its reading layout (max width, outline) and has no whole-Revision Comment. The frame is pinned to the viewed Revision and sits outside the polled region, so a new Comment never reloads a Bundle or restarts audio playback. An audio Artifact shows a native `<audio controls preload="metadata">` element pointing at the content origin URL, with the clip duration as a pill beside it; when the browser cannot decode Ogg Opus a fallback sentence and download link appear under it.
- **Threads from other Revisions**: an open Thread made on an earlier Revision still shows when another Revision is viewed, with a dashed border and an "earlier revision" label. A resolved Thread from another Revision is hidden.
- **Phones**: below about 800 px the layout collapses to one column and the sidebar becomes static.
- **Live refresh**: an htmx poll every 2 s on the Artifact page, paused while the tab is hidden, using the same latest-comment check as `--wait`. Fixed, no flag. The UI does not use the long-poll endpoint. The poll sends a change marker (highest Comment id, a sum over resolved Thread ids, latest Revision) and gets 204 when it is unchanged; the marker also covers resolve and reopen, which add no Comment. A refresh is skipped while a compose form is open or a textarea holds text, so a draft is never wiped.
- **Writes**: POSTs need htmx's `HX-Request` header and, when the browser sends `Origin`, one that matches `Host`. Errors are fixed 4xx strings.

### Reviewer attention

An optional per-Artifact "last seen" marker in sqlite can mark Artifacts with a new Revision or Agent reply since the Reviewer last looked. A hint, not a contract. A needs-attention inbox view was dropped from v1 and may return later.

## Untrusted content

Everything an Agent supplies is untrusted. The model is in [ADR 0005](adr/0005-serve-untrusted-content-from-a-separate-origin.md); the rules:

- One listener (`--port`). Agent bytes are served only under `/content/`, where the CSP `sandbox` directive (never `allow-same-origin`) gives each response an opaque origin, so it cannot act as the UI. The UI never renders Artifact bytes itself; besides `/content/`, its only byte route is the JSON API's raw-file download, which is always `Content-Disposition: attachment` with `nosniff` ([api.md](api.md#reads-and-lists)).
- `cairn serve` prints one JSON line on stdout once the port is bound: `{"ui":"http://127.0.0.1:P","reviewer":"..."}`.
- Untrusted bytes live at `/content/<id>/<rev>/<path>`, always pinned to a Revision. The UI links to them with relative URLs, so a forwarded or remapped port works.
- **html**: shown in `<iframe src=...>` with `sandbox="allow-scripts"` and never `allow-same-origin`. CSP: `sandbox allow-scripts; default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'none'; frame-ancestors 'self'`. A Bundle is self-contained: no remote images, scripts, fonts or `fetch`.
- **Images, diagram SVGs, and audio**: images and SVGs are shown via `<img>`; audio via `<audio controls>` from `/content/` (one player markup for an audio Artifact's page and for an embed) (the UI CSP carries `media-src 'self'` for it). Content responses carry CSP `sandbox; default-src 'none'; style-src 'unsafe-inline'` (no `allow-scripts`). Mermaid is rendered to SVG on demand and served the same way, at the fixed path `/content/<id>/<rev>/diagram.svg` of its Revision; the stored `.mmd` source is never served. A render failure is a fixed 500 with no source or renderer text. Diagrams stay fixed light-neutral inside `<img>`.
- **markdown** Artifacts are 404 under `/content/`; the UI renders them. An unknown Artifact, Revision or path, a malformed Revision (`latest` is not an alias) and a wrong-Kind path all return the same fixed `not found` body.
- **Every** untrusted response carries `X-Content-Type-Options: nosniff`, a CSP, and a `Content-Type` from the allowlisted media type stored at submit. Full-file (200) responses also carry `Accept-Ranges: bytes` so browsers can seek.
- **Mermaid fences in markdown**: a ```` ```mermaid ```` fence is rendered with Pele (the shared engine) and shown inline as an `<img>` with a `data:image/svg+xml` source, never as inline SVG, so no agent-derived markup or script enters the UI origin. A fence that fails to render shows Pele's message and the source in an error block; the rest of the page is unaffected. Results are cached by source hash. This is why the UI CSP's `img-src` also allows `data:`.
- **The UI itself** renders markdown with raw HTML dropped, escapes comment text, author names and titles, strips `javascript:` and `data:` links, opens links with `rel="noopener noreferrer"`, and sets its own strict CSP (`default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; media-src 'self'; connect-src 'self'; frame-src 'self'; frame-ancestors 'self'`).
- **Markdown embeds** (`cairn:`) load from `/content/`, and the target's Kind picks the element: `<img>` for an image or diagram; for audio the same `<audio>` player as an audio Artifact's page, with the alt text as a visible caption and as its label (`audio clip` when empty), and a download link inside the element and beside it for a browser that cannot play the clip. An embedded player sits inside the polled region, so it carries `hx-preserve` and an id made from its URL and occurrence number: a refresh keeps the element and playback continues, while a new target Revision gets a new element. After a swap `app.js` toggles `controls` off and on, because Chrome otherwise draws a moved player's native controls blank. `cairn:id@N` shows Revision N, `cairn:id` the target's current latest Revision (resolved when the page renders), by destination string rather than the `embeds` table's ordinals. `http:`, `data:` and relative image URLs show as alt text. An embed whose target is deleted shows a missing-embed placeholder.

The spike in `.wayfinder/assets/web-safety-spike/` verified these in Chromium: relative, absolute-path and `data:` images load in the sandboxed frame; remote images, `fetch` and parent or storage access are blocked; a script in an SVG opened directly runs only if the CSP sandbox allows scripts. Not verified: other browsers and the iframe `csp` attribute.

### Byte ranges (RFC 9110 §14.2)

`/content/` honours a single byte range on a GET for stored files (image, html, audio, svg-diagram): a valid request answers 206 with `Content-Range`, `Accept-Ranges: bytes` and only the requested slice; an unsatisfiable range answers 416 with `Content-Range: */size`; a malformed header is ignored and the whole file is served as before.

Unsupported:
- Multi-ranges (`bytes=0-4,10-14`) serve the full body.
- `If-Range` and conditional range preconditions (`If-Unmodified-Since`, `If-Match`) are not evaluated.
- Mermaid-rendered SVGs always serve the full body (the rendered output has no stable byte layout).
- The UI-port download route (`GET /artifacts/{id}/revisions/{n}/files/{path}`) does not support ranges; it always sends the full file as an attachment.

## Theming

The UI follows the viewer's `prefers-color-scheme` with plain CSS: a light palette by default and a dark override of the same variables (`color-scheme: light dark` on `:root`). No script is involved. Markdown is rendered by cairn, so it uses the same variables. Agent html runs on the content origin and sees the browser's own `prefers-color-scheme` inside its iframe, so no message passes between origins and the sandbox and CSP are unchanged (ADR 0005); html written for light only shows a light canvas inside a frame. Images, svg and Mermaid diagrams are authored for light backgrounds, so they keep a light backing (`--media`) in both schemes.
