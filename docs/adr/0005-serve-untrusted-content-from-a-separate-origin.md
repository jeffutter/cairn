# Serve untrusted content under a sandbox CSP that gives it its own origin

The server runs one listener. All agent-supplied bytes (html Bundle files, images, audio, rendered diagram SVGs) are served at `/content/<id>/<rev>/<path>`, always pinned to a Revision, and every response there carries a CSP with the `sandbox` directive and never `allow-same-origin`. The browser therefore gives it an opaque origin, different from the UI's even though both share an address, both inside an iframe and when opened directly. The UI and API never serve artifact bytes to be rendered.

An html Artifact is shown in an `<iframe src=...>` with `sandbox="allow-scripts"` and never `allow-same-origin`. Every untrusted response carries `X-Content-Type-Options: nosniff` and a CSP header, and a `Content-Type` taken from an allowlisted media type checked at submit:

- html Bundle files: `sandbox allow-scripts; default-src 'none'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'none'; frame-ancestors 'self'`. A Bundle must be self-contained: no remote images, scripts, fonts or `fetch`.
- images and diagram SVGs: `sandbox; default-src 'none'; style-src 'unsafe-inline'` (no `allow-scripts`), and the UI embeds them only via `<img>`.

The UI renders markdown with raw HTML dropped, escapes comment text, author names and titles, strips `javascript:` and `data:` links, opens links with `rel="noopener noreferrer"`, and sets its own strict CSP with `frame-ancestors 'self'`.

The server refuses any request whose `Host` name is not `127.0.0.1`, `localhost` or `[::1]` (403, before routing). This defeats DNS rebinding, where a hostile name re-resolved to loopback would otherwise pass the UI's same-origin `Origin == Host` check. The port is not checked: a forwarded or proxied port differs from the listening one, and a rebound request is told apart by its name.

With an explicit non-loopback `--bind`, the server cannot know its own names, so it accepts any well-formed hostname or IP literal. The rebinding guard is then gone and the UI is unauthenticated; that is the operator's choice.

We first served content from a second port. That made the two origins differ by address as well as by the header, but meant forwarding two ports with the same numbers on both ends, and a UI that rendered broken images when only one was forwarded. With one port the `sandbox` header is the only thing between agent script and the UI, so one router layer adds it to every content response and a test holds that. Writes from a sandboxed document carry `Origin: null` and are refused.

We chose this over serving content without `sandbox` (a script in a Bundle could then act as the UI) and over `srcdoc` (relative asset paths would not resolve to Bundle files). The CSP `sandbox` header goes on every response, not just iframed ones, because a spike showed a script inside an SVG opened directly ran when the header allowed scripts; only html needs `allow-scripts`. The cost is that a Bundle cannot use a CDN. Spike code is in `.wayfinder/assets/web-safety-spike/`.
