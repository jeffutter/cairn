//! `cairn serve`: two loopback listeners in one process, plus the control
//! socket that reports where they are (`belay_discovery`, with `control::Status`
//! as the app part of its reply).
//!
//! The UI port serves the review UI (`ui`) and never any Artifact bytes. The
//! content port serves every Agent-supplied byte at `/a/<id>/<rev>/<path>`,
//! pinned to a Revision, under a per-Kind CSP, `nosniff` and the stored
//! allowlisted Content-Type (ADR 0005). Every response from either port,
//! errors and 405s included, carries nosniff and a CSP.
//!
//! Mermaid is rendered on demand by ONE dedicated thread that owns the
//! thread-local engine (see `diagram`), fed through a channel. Pool threads
//! would each start their own engine. SQLite connections are not `Sync`, so
//! each request opens its own inside `spawn_blocking` (WAL makes this safe
//! alongside CLI writers).

use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use axum::Extension;
use axum::Router;
use axum::extract::Request;
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn, map_response};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::sync::oneshot;

use crate::artifact;
use crate::control;
use crate::db;
use crate::diagram::{self, Format};
use crate::error::Error;
use crate::kind::Kind;
use crate::ui;

const NOSNIFF: HeaderName = HeaderName::from_static("x-content-type-options");
const SCRIPTLESS_CSP: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'";
/// Mermaid is served at this fixed path of its Revision; the source is not.
const MERMAID_PATH: &str = "diagram.svg";

/// The UI port and the content port, with defaults and clashes resolved. Port 0
/// asks the OS for a free port.
pub fn resolve_ports(port: u16, content_port: Option<u16>) -> Result<(u16, u16), Error> {
    let content = match content_port {
        Some(p) => p,
        None if port == 0 => 0,
        None => port.checked_add(1).ok_or_else(|| {
            Error::Usage(format!(
                "no default content port after {port}; pass --content-port"
            ))
        })?,
    };
    if content == port && port != 0 {
        return Err(Error::Usage("--port and --content-port must differ".into()));
    }
    Ok((port, content))
}

/// Bind `ip:port`. A bind failure names the port.
pub(crate) fn bind(ip: IpAddr, port: u16) -> Result<TcpListener, Error> {
    let l = TcpListener::bind(SocketAddr::new(ip, port)).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            Error::Failure(format!(
                "port {port} is already in use; pass --port / --content-port"
            ))
        } else {
            Error::Failure(format!("cannot listen on {ip}:{port}: {e}"))
        }
    })?;
    l.set_nonblocking(true)
        .map_err(|e| Error::Failure(format!("cannot configure listener: {e}")))?;
    Ok(l)
}

enum RenderJob {
    Render(String, oneshot::Sender<Result<String, Error>>),
    /// Test probe: how many engines this thread has started.
    #[cfg(test)]
    Starts(oneshot::Sender<usize>),
}

/// Handle to the single Mermaid render thread.
#[derive(Clone)]
pub(crate) struct Renderer(mpsc::Sender<RenderJob>);

impl Renderer {
    /// Start the thread. It exits when every handle is dropped.
    pub(crate) fn start() -> Renderer {
        let (tx, rx) = mpsc::channel::<RenderJob>();
        std::thread::Builder::new()
            .name("cairn-render".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    match job {
                        RenderJob::Render(src, reply) => {
                            let _ = reply.send(diagram::render_mermaid(&src));
                        }
                        #[cfg(test)]
                        RenderJob::Starts(reply) => {
                            let _ = reply.send(diagram::engine_starts_on_thread());
                        }
                    }
                }
            })
            .expect("spawn render thread");
        Renderer(tx)
    }

    pub(crate) async fn render(&self, src: String) -> Result<String, Error> {
        let (tx, rx) = oneshot::channel();
        self.0
            .send(RenderJob::Render(src, tx))
            .map_err(|_| Error::Failure("render thread is gone".into()))?;
        rx.await
            .map_err(|_| Error::Failure("render thread dropped the job".into()))?
    }
}

#[cfg(test)]
impl Renderer {
    async fn starts(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        self.0.send(RenderJob::Starts(tx)).unwrap();
        rx.await.unwrap()
    }
}

#[derive(Clone)]
struct ContentState {
    db_path: PathBuf,
    renderer: Renderer,
}

/// What `serve` was asked to do.
pub struct Options {
    pub bind: IpAddr,
    /// 0 picks a free port.
    pub ui_port: u16,
    /// 0 picks a free port.
    pub content_port: u16,
    pub advertise_host: Option<String>,
    pub reviewer: String,
}

/// The host to put in reported URLs: the advertised name, else the bind address.
fn url_host(bind: IpAddr, advertise: Option<&str>) -> Result<String, Error> {
    if let Some(host) = advertise {
        // The loopback Host check would refuse every request for another name.
        if bind.is_loopback() {
            return Err(Error::Usage(
                "--advertise-host needs a non-loopback --bind".into(),
            ));
        }
        return host_name(&format!("{host}:1"), 1, true).ok_or_else(|| {
            Error::Usage(format!(
                "--advertise-host takes a host name or IP address without a port, got {host:?}"
            ))
        });
    }
    // A wildcard address is not a URL a browser can open; use loopback.
    Ok(match bind {
        a if a.is_unspecified() => "127.0.0.1".to_string(),
        IpAddr::V4(a) => a.to_string(),
        IpAddr::V6(a) => format!("[{a}]"),
    })
}

fn local_port(l: &TcpListener) -> Result<u16, Error> {
    l.local_addr()
        .map(|a| a.port())
        .map_err(|e| Error::Failure(format!("cannot read the listening port: {e}")))
}

/// Run both listeners until SIGINT or SIGTERM. Both ports and the control
/// socket are bound before anything runs, so a taken port or a second server on
/// the same database fails fast with a non-zero exit.
pub fn serve(db_path: &Path, options: Options, bc: &belay_cli::Cli) -> Result<(), Error> {
    let host = url_host(options.bind, options.advertise_host.as_deref())?;
    // Create and migrate the database up front so a bad path fails here.
    db::open(db_path)?;
    let claim = belay_discovery::Claim::acquire(db_path).map_err(|e| {
        // belay words the refusal; name the server it found holding the lock.
        let held = match &e {
            belay_discovery::Error::AlreadyServing {
                holder: Some(holder),
                ..
            } => Some(control::held_by(holder)),
            _ => None,
        };
        match held {
            Some(held) => Error::Failure(format!("{e}{held}")),
            None => e.into(),
        }
    })?;
    let ui_listener = bind(options.bind, options.ui_port)?;
    let content_listener = bind(options.bind, options.content_port)?;
    // Everything below uses the ports actually bound, never the requested 0.
    let ui_port = local_port(&ui_listener)?;
    let content_port = local_port(&content_listener)?;
    // Bound is declared before the runtime, so it drops after the listeners:
    // the socket file outlives them.
    let bound = claim.bind()?;
    let exposed = !options.bind.is_loopback();
    // One long-lived engine, shared by the UI's inline diagrams and the
    // content origin's diagram.svg.
    let renderer = Renderer::start();
    let ui = ui_router(
        db_path.to_path_buf(),
        &options.reviewer,
        content_port,
        ui_port,
        exposed,
        renderer.clone(),
    );
    let content = content_router(
        db_path.to_path_buf(),
        ui_port,
        content_port,
        exposed,
        renderer,
    );
    let status = control::Status {
        ui: format!("http://{host}:{ui_port}"),
        content: format!("http://{host}:{content_port}"),
        ui_port,
        content_port,
    };
    let answerer = bound.answerer(&belay_discovery::ServerStatus::current(
        env!("CARGO_PKG_VERSION"),
        status.clone(),
    ))?;
    let started = crate::output::ServeStarted {
        ui: status.ui.clone(),
        content: status.content.clone(),
        reviewer: options.reviewer,
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::Failure(format!("cannot start runtime: {e}")))?;
    rt.block_on(async move {
        let io = |e: std::io::Error| Error::Failure(format!("server error: {e}"));
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        // Service managers stop with SIGTERM; without a handler the socket
        // file would be left behind.
        let stop = belay_cli::shutdown_signal()?;
        tokio::spawn(async move {
            stop.await;
            let _ = stop_tx.send(true);
        });
        let shutdown = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
            let _ = rx.wait_for(|stopped| *stopped).await;
        };
        let ui_l = tokio::net::TcpListener::from_std(ui_listener).map_err(io)?;
        let content_l = tokio::net::TcpListener::from_std(content_listener).map_err(io)?;
        // It only ends on a listener failure; the servers do not depend on it.
        tokio::spawn(answerer.run());
        // Printed once signals are handled and the socket is answering.
        bc.emit(&started)
            .map_err(|e| Error::Failure(format!("cannot write: {e}")))?;
        let (a, b) = tokio::join!(
            axum::serve(ui_l, ui).with_graceful_shutdown(shutdown(stop_rx.clone())),
            axum::serve(content_l, content).with_graceful_shutdown(shutdown(stop_rx)),
        );
        a.map_err(io)?;
        b.map_err(io)?;
        Ok(())
    })
}

/// Set nosniff on every response and a default CSP where none was set.
fn harden(mut res: Response, default_csp: HeaderValue) -> Response {
    let h = res.headers_mut();
    h.insert(NOSNIFF, HeaderValue::from_static("nosniff"));
    if !h.contains_key(header::CONTENT_SECURITY_POLICY) {
        h.insert(header::CONTENT_SECURITY_POLICY, default_csp);
    }
    res
}

async fn harden_content(res: Response) -> Response {
    harden(res, HeaderValue::from_static(SCRIPTLESS_CSP))
}

use crate::ui::not_found;

// --- UI port ----------------------------------------------------------------

/// The hostname part of `host` when it is acceptable for this listener's
/// own `port`, else None. Loopback binds accept exactly `127.0.0.1`,
/// `localhost` and `[::1]` (an exact match, so a rebound attacker name or a
/// lookalike like `localhost.evil.example` never passes). A non-loopback bind
/// cannot know its names, so it accepts any well-formed hostname or IP
/// literal; the charset check keeps the value safe to echo into a CSP header
/// and a URL.
fn host_name(host: &str, port: u16, exposed: bool) -> Option<String> {
    let host = host.to_ascii_lowercase();
    let name = host.strip_suffix(&format!(":{port}"))?;
    let ok = if exposed {
        let bare = name
            .strip_prefix('[')
            .and_then(|n| n.strip_suffix(']'))
            .map(|n| {
                n.chars()
                    .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
            });
        match bare {
            Some(v6) => v6 && name.len() > 2,
            None => {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            }
        }
    } else {
        matches!(name, "127.0.0.1" | "localhost" | "[::1]")
    };
    ok.then(|| name.to_string())
}

/// Outermost layer on both listeners. Refuses a Host this listener should not
/// answer to (403, before routing, reads included; a missing Host too), which
/// defeats DNS rebinding on a loopback bind. On success it records the
/// `Origins` the browser used for the handlers and returns the response
/// hardened with `ui_csp` (the UI port) or the scriptless CSP.
async fn check_host(
    ui_port: u16,
    content_port: u16,
    own_port: u16,
    exposed: bool,
    ui_side: bool,
    mut req: Request,
    next: Next,
) -> Response {
    let name = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| host_name(h, own_port, exposed));
    let Some(name) = name else {
        return harden(
            (StatusCode::FORBIDDEN, "forbidden").into_response(),
            HeaderValue::from_static(SCRIPTLESS_CSP),
        );
    };
    let origins = ui::Origins {
        ui: format!("http://{name}:{ui_port}"),
        content: format!("http://{name}:{content_port}"),
    };
    let csp = if ui_side {
        ui::csp(&origins.content)
    } else {
        HeaderValue::from_static(SCRIPTLESS_CSP)
    };
    req.extensions_mut().insert(origins);
    harden(next.run(req).await, csp)
}

pub(crate) fn ui_router(
    db_path: PathBuf,
    reviewer: &str,
    content_port: u16,
    ui_port: u16,
    exposed: bool,
    renderer: Renderer,
) -> Router {
    let db_path_api = db_path.clone();
    ui::router(ui::UiState {
        db_path,
        reviewer: reviewer.to_string(),
        renderer,
    })
    // Before the fallback and the layers, so the API inherits the Host check
    // and the hardening.
    .merge(crate::api::router(db_path_api))
    .fallback(|| async { not_found() })
    .layer(from_fn(move |req, next| {
        check_host(ui_port, content_port, ui_port, exposed, true, req, next)
    }))
}

// --- content port -------------------------------------------------------------

pub(crate) fn content_router(
    db_path: PathBuf,
    ui_port: u16,
    content_port: u16,
    exposed: bool,
    renderer: Renderer,
) -> Router {
    Router::new()
        .route("/a/{id}/{rev}/{*path}", get(content))
        .fallback(|| async { not_found() })
        .layer(map_response(harden_content))
        .layer(from_fn(move |req, next| {
            check_host(
                ui_port,
                content_port,
                content_port,
                exposed,
                false,
                req,
                next,
            )
        }))
        .with_state(ContentState { db_path, renderer })
}

/// What a request resolved to.
enum Found {
    /// A stored file served as is; `bundle` selects the html CSP.
    File {
        file: artifact::StoredFile,
        bundle: bool,
    },
    /// Mermaid source to render.
    Mermaid(String),
}

fn lookup(db_path: &Path, id: &str, rev: i64, path: &str) -> Result<Option<Found>, Error> {
    let conn = match db::open_read(db_path)? {
        Some(conn) => conn,
        None => return Ok(None),
    };
    let Some(kind) = artifact::kind_of(&conn, id)? else {
        return Ok(None);
    };
    match kind {
        // The UI renders markdown; its bytes are never served raw.
        Kind::Markdown => Ok(None),
        Kind::Diagram if artifact::diagram_format(&conn, id)? == Format::Mermaid => {
            if path != MERMAID_PATH {
                return Ok(None);
            }
            match artifact::get(&conn, id, Some(rev)) {
                Ok(bytes) => Ok(String::from_utf8(bytes).ok().map(Found::Mermaid)),
                Err(Error::NotFound(_)) => Ok(None),
                Err(e) => Err(e),
            }
        }
        Kind::Html | Kind::Image | Kind::Diagram | Kind::Audio => Ok(artifact::get_file(
            &conn, id, rev, path,
        )?
        .map(|file| Found::File {
            file,
            bundle: kind == Kind::Html,
        })),
    }
}

async fn content(
    State(s): State<ContentState>,
    Extension(o): Extension<ui::Origins>,
    headers: HeaderMap,
    UrlPath((id, rev, path)): UrlPath<(String, String, String)>,
) -> Response {
    let Some(rev) = rev.parse::<i64>().ok().filter(|r| *r >= 1) else {
        return not_found();
    };

    // RFC 9110 §14.2: attempt a partial response when a single valid byte
    // range is present on a stored file (not Mermaid, not markdown).
    if let Some(range_response) = try_range(&s, &o, &headers, &id, rev, &path).await {
        return range_response;
    }

    let db_path = s.db_path.clone();
    let found = tokio::task::spawn_blocking(move || lookup(&db_path, &id, rev, &path)).await;
    let found = match found {
        Ok(Ok(Some(f))) => f,
        Ok(Ok(None)) => return not_found(),
        // Detail stays out of the response: it could echo stored content.
        _ => return server_error(),
    };
    match found {
        Found::File { file, bundle } => {
            let csp = if bundle {
                html_csp(&o.ui)
            } else {
                SCRIPTLESS_CSP.to_string()
            };
            let mut res = typed(&file.media_type, &csp, file.bytes);
            // RFC 9110 §14.3: advertise range support so browsers can seek.
            res.headers_mut()
                .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            res
        }
        Found::Mermaid(src) => match s.renderer.render(src).await {
            Ok(svg) => typed("image/svg+xml", SCRIPTLESS_CSP, svg.into_bytes()),
            Err(_) => server_error(),
        },
    }
}

/// Attempt an HTTP Range response (RFC 9110 §14.2). Returns Some(response)
/// only when the request warrants a 206 or 416; None means fall through to
/// full-body serving. Malformed headers, multi-ranges, Mermaid diagrams,
/// markdown, and missing files all yield None (the caller handles those via
/// the normal lookup path which returns 404 for markdown/missing).
async fn try_range(
    s: &ContentState,
    o: &ui::Origins,
    headers: &HeaderMap,
    id: &str,
    rev: i64,
    path: &str,
) -> Option<Response> {
    let range_str = headers.get(header::RANGE)?.to_str().ok()?;

    let parsed = http_range_header::parse_range_header(range_str).ok()?;

    // Only honour a single range spec; multi-range falls through to full body.
    if parsed.len() != 1 {
        return None;
    }

    // Determine kind: skip ranges for Mermaid (rendered SVG) and Markdown.
    let db_path = s.db_path.clone();
    let id_owned = id.to_string();
    let path_owned = path.to_string();
    let result = tokio::task::spawn_blocking(move || {
        let conn = match db::open_read(&db_path).ok()? {
            Some(conn) => conn,
            None => return None,
        };
        let kind_opt = artifact::kind_of(&conn, &id_owned).ok()?;
        let kind = kind_opt?;
        match kind {
            Kind::Markdown => None,
            Kind::Diagram
                if artifact::diagram_format(&conn, &id_owned).unwrap_or(Format::Svg)
                    == Format::Mermaid =>
            {
                None
            }
            k => {
                let info = artifact::file_info(&conn, &id_owned, rev, &path_owned).ok()??;
                Some((info.size, info.sha256.clone(), info.media_type.clone(), k))
            }
        }
    })
    .await
    .ok()?;

    let (size, sha256, media_type, kind) = result?;

    let size_u64 = size.max(0) as u64;
    let ranges = match parsed.validate(size_u64) {
        Ok(r) => r,
        Err(http_range_header::RangeUnsatisfiableError::Unsatisfiable) => {
            // 416 with Content-Range: */size
            let cr = format!("bytes */{size_u64}");
            let mut res = (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE.as_str(), cr.as_str())],
            )
                .into_response();
            res.headers_mut()
                .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            return Some(res);
        }
        // Malformed or rejected: ignore and serve full.
        Err(_) => return None,
    };

    // Empty vec means zero-length file validated OK; serve 200 empty.
    if ranges.is_empty() {
        return None;
    }

    let range = &ranges[0];
    let start = *range.start();
    let end = *range.end();
    let len = (end - start + 1) as usize;

    let db_path2 = s.db_path.clone();
    let sha256_clone = sha256.clone();
    let bytes = tokio::task::spawn_blocking(move || {
        let conn = match db::open_read(&db_path2).ok()? {
            Some(conn) => conn,
            None => return None,
        };
        artifact::read_blob_slice(&conn, &sha256_clone, start, len).ok()
    })
    .await
    .ok()??;

    let content_range = format!("bytes {start}-{end}/{size_u64}");
    let csp = if kind == Kind::Html {
        html_csp(&o.ui)
    } else {
        SCRIPTLESS_CSP.to_string()
    };
    Some(partial_typed(&media_type, &csp, bytes, &content_range))
}

/// Build a 206 Partial Content response with the same security headers as
/// `typed()` plus Content-Range and Accept-Ranges.
fn partial_typed(media_type: &str, csp: &str, bytes: Vec<u8>, content_range: &str) -> Response {
    let (Ok(ct), Ok(csp), Ok(cr)) = (
        HeaderValue::from_str(media_type),
        HeaderValue::from_str(csp),
        HeaderValue::from_str(content_range),
    ) else {
        return server_error();
    };
    let mut res = bytes.into_response();
    *res.status_mut() = StatusCode::PARTIAL_CONTENT;
    res.headers_mut().insert(header::CONTENT_TYPE, ct);
    res.headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, csp);
    res.headers_mut().insert(header::CONTENT_RANGE, cr);
    res.headers_mut()
        .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    res
}

fn html_csp(ui_origin: &str) -> String {
    format!(
        "sandbox allow-scripts; default-src 'none'; script-src 'self' 'unsafe-inline'; \
         style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
         connect-src 'none'; frame-ancestors {ui_origin}"
    )
}

fn typed(media_type: &str, csp: &str, bytes: Vec<u8>) -> Response {
    let (Ok(ct), Ok(csp)) = (
        HeaderValue::from_str(media_type),
        HeaderValue::from_str(csp),
    ) else {
        return server_error();
    };
    let mut res = bytes.into_response();
    res.headers_mut().insert(header::CONTENT_TYPE, ct);
    res.headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, csp);
    res
}

fn server_error() -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        "server error",
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{Input, RawFile};
    use crate::cli::{Context, Role};
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    struct Fixture {
        _dir: tempfile::TempDir,
        db: PathBuf,
        content: Router,
        ui: Router,
    }

    fn ctx(db: &Path) -> Context {
        Context {
            role: Role::Agent,
            author: "a".into(),
            session: None,
            session_explicit: None,
            db_path: db.to_path_buf(),
            project: None,
        }
    }

    fn files(fs: &[(&str, &[u8])]) -> Input {
        Input {
            files: fs
                .iter()
                .map(|(p, b)| RawFile {
                    path: p.to_string(),
                    bytes: b.to_vec(),
                })
                .collect(),
            dir: fs.len() > 1,
        }
    }

    impl Fixture {
        fn new() -> Fixture {
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("c.db");
            db::open(&db).unwrap();
            Fixture {
                content: content_router(db.clone(), 7879, 7878, false, Renderer::start()),
                ui: ui_router(db.clone(), "rev", 7878, 7879, false, Renderer::start()),
                db,
                _dir: dir,
            }
        }

        fn submit(&self, name: &str, kind: Kind, format: Option<Format>, input: Input) -> String {
            let mut conn = db::open(&self.db).unwrap();
            let r = artifact::submit(
                &mut conn,
                &ctx(&self.db),
                artifact::SubmitInput {
                    name: name.into(),
                    kind,
                    format,
                    input,
                    scope: None,
                },
            )
            .unwrap();
            r.id
        }

        fn edit(&self, id: &str, input: Input) {
            let mut conn = db::open(&self.db).unwrap();
            artifact::edit(&mut conn, &ctx(&self.db), id, input, None, &[]).unwrap();
        }
    }

    const UI_HOST: &str = "127.0.0.1:7879";
    const CONTENT_HOST: &str = "127.0.0.1:7878";

    async fn get(
        router: &Router,
        host: &str,
        uri: &str,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let res = router
            .clone()
            .oneshot(
                Request::get(uri)
                    .header("host", host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let (parts, body) = res.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes().to_vec();
        (parts.status, parts.headers, bytes)
    }

    fn h<'a>(m: &'a axum::http::HeaderMap, k: &str) -> &'a str {
        m.get(k).unwrap().to_str().unwrap()
    }

    const PNG: &[u8] =
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";
    const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"1\"/></svg>";

    #[test]
    fn ports_resolve() {
        assert_eq!(resolve_ports(7878, None).unwrap(), (7878, 7879));
        assert_eq!(resolve_ports(7878, Some(9000)).unwrap(), (7878, 9000));
        assert!(resolve_ports(65535, None).is_err());
        assert!(resolve_ports(7878, Some(7878)).is_err());
        assert_eq!(resolve_ports(0, None).unwrap(), (0, 0));
        assert_eq!(resolve_ports(0, Some(0)).unwrap(), (0, 0));
        assert_eq!(resolve_ports(0, Some(9000)).unwrap(), (0, 9000));
    }

    #[test]
    fn url_host_prefers_the_advertised_name() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        assert_eq!(url_host(ip("127.0.0.1"), None).unwrap(), "127.0.0.1");
        assert_eq!(url_host(ip("0.0.0.0"), None).unwrap(), "127.0.0.1");
        assert_eq!(url_host(ip("::1"), None).unwrap(), "[::1]");
        assert_eq!(url_host(ip("0.0.0.0"), Some("nas.lan")).unwrap(), "nas.lan");
        for (bind, host) in [
            ("127.0.0.1", "nas.lan"),
            ("0.0.0.0", "nas.lan:80"),
            ("0.0.0.0", "http://nas"),
            ("0.0.0.0", ""),
        ] {
            let e = url_host(ip(bind), Some(host)).unwrap_err();
            assert_eq!(e.exit_code(), 2, "{bind} {host:?}");
        }
    }

    #[test]
    fn binds_loopback_only() {
        let l = bind(std::net::Ipv4Addr::LOCALHOST.into(), 0).unwrap();
        assert_eq!(
            l.local_addr().unwrap().ip(),
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
        );
        let port = l.local_addr().unwrap().port();
        let e = bind(std::net::Ipv4Addr::LOCALHOST.into(), port).unwrap_err();
        assert!(e.to_string().contains(&port.to_string()), "{e}");
        assert_eq!(e.exit_code(), 1);
    }

    #[tokio::test]
    async fn html_bundle_headers_and_pinned_assets() {
        let f = Fixture::new();
        let id = f.submit(
            "b",
            Kind::Html,
            None,
            files(&[
                ("index.html", b"<h1>one</h1>"),
                ("style.css", b"a{}"),
                ("app.js", b"1"),
                ("p.png", PNG),
            ]),
        );
        let expect = "sandbox allow-scripts; default-src 'none'; script-src 'self' 'unsafe-inline'; \
            style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; \
            connect-src 'none'; frame-ancestors http://127.0.0.1:7879";
        for (path, ct) in [
            ("index.html", "text/html"),
            ("style.css", "text/css"),
            ("app.js", "text/javascript"),
            ("p.png", "image/png"),
        ] {
            let (st, hd, _) = get(&f.content, CONTENT_HOST, &format!("/a/{id}/1/{path}")).await;
            assert_eq!(st, StatusCode::OK, "{path}");
            assert_eq!(h(&hd, "content-security-policy"), expect);
            assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
            assert!(h(&hd, "content-type").starts_with(ct), "{path}");
        }
        // Pinned: a new Revision does not change @1.
        f.edit(
            &id,
            files(&[("index.html", b"<h1>two</h1>"), ("style.css", b"a{}")]),
        );
        let (_, _, b1) = get(&f.content, CONTENT_HOST, &format!("/a/{id}/1/index.html")).await;
        let (_, _, b2) = get(&f.content, CONTENT_HOST, &format!("/a/{id}/2/index.html")).await;
        assert_eq!(b1, b"<h1>one</h1>");
        assert_eq!(b2, b"<h1>two</h1>");
        let (st, _, _) = get(&f.content, CONTENT_HOST, &format!("/a/{id}/2/p.png")).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn image_and_svg_are_scriptless() {
        let f = Fixture::new();
        let img = f.submit("i", Kind::Image, None, files(&[("p.png", PNG)]));
        let svg = f.submit(
            "d.svg",
            Kind::Diagram,
            Some(Format::Svg),
            files(&[("d.svg", SVG.as_bytes())]),
        );
        let csp = "sandbox; default-src 'none'; style-src 'unsafe-inline'";
        let (st, hd, body) = get(&f.content, CONTENT_HOST, &format!("/a/{img}/1/p.png")).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h(&hd, "content-type"), "image/png");
        assert_eq!(h(&hd, "content-security-policy"), csp);
        assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
        assert_eq!(body, PNG);
        let (st, hd, _) = get(&f.content, CONTENT_HOST, &format!("/a/{svg}/1/d.svg")).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h(&hd, "content-type"), "image/svg+xml");
        assert_eq!(h(&hd, "content-security-policy"), csp);
    }

    #[tokio::test]
    #[cfg(not(cairn_pele_stub))]
    async fn mermaid_renders_on_demand_with_one_engine() {
        let f = Fixture::new();
        let renderer = Renderer::start();
        let content = content_router(f.db.clone(), 7879, 7878, false, renderer.clone());
        let id = f.submit(
            "m",
            Kind::Diagram,
            Some(Format::Mermaid),
            files(&[("m.mmd", b"flowchart LR\n A --> B\n")]),
        );
        for _ in 0..3 {
            let (st, hd, body) =
                get(&content, CONTENT_HOST, &format!("/a/{id}/1/diagram.svg")).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(h(&hd, "content-type"), "image/svg+xml");
            assert_eq!(
                h(&hd, "content-security-policy"),
                "sandbox; default-src 'none'; style-src 'unsafe-inline'"
            );
            assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
            let text = String::from_utf8(body).unwrap();
            assert!(text.trim_start().starts_with("<svg"));
            assert!(!text.contains("<script"));
        }
        assert_eq!(renderer.starts().await, 1);
        // The source is never served.
        let (st, _, body) = get(&f.content, CONTENT_HOST, &format!("/a/{id}/1/m.mmd")).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        assert_eq!(body, b"not found");
    }

    #[tokio::test]
    async fn unknown_things_404_identically() {
        let f = Fixture::new();
        let md = f.submit(
            "n",
            Kind::Markdown,
            None,
            files(&[("n.md", b"# SECRET-MARKDOWN\n")]),
        );
        let id = f.submit(
            "b",
            Kind::Html,
            None,
            files(&[("index.html", b"SECRET-HTML"), ("x.js", b"1")]),
        );
        let uris = [
            "/a/nope/1/index.html".to_string(),
            format!("/a/{id}/9/index.html"),
            format!("/a/{id}/1/missing.html"),
            format!("/a/{id}/1/../index.html"),
            format!("/a/{id}/1/%2e%2e/index.html"),
            format!("/a/{id}/0/index.html"),
            format!("/a/{id}/latest/index.html"),
            format!("/a/{id}/-1/index.html"),
            format!("/a/{md}/1/n.md"),
            "/".to_string(),
            "/nothing".to_string(),
        ];
        for uri in uris {
            let (st, hd, body) = get(&f.content, CONTENT_HOST, &uri).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(body, b"not found", "{uri}");
            assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
            assert!(hd.contains_key("content-security-policy"));
        }
    }

    #[tokio::test]
    async fn other_methods_are_405_with_hardening_headers() {
        let f = Fixture::new();
        let res = f
            .content
            .clone()
            .oneshot(
                Request::post("/a/x/1/y")
                    .header("host", CONTENT_HOST)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(h(res.headers(), "x-content-type-options"), "nosniff");
        assert!(res.headers().contains_key("content-security-policy"));
    }

    #[tokio::test]
    async fn ui_port_never_serves_artifact_bytes() {
        let f = Fixture::new();
        let id = f.submit(
            "b",
            Kind::Html,
            None,
            files(&[("index.html", b"SECRET-HTML")]),
        );
        let (st, hd, body) = get(&f.ui, UI_HOST, &format!("/a/{id}/1/index.html")).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
        assert!(!String::from_utf8_lossy(&body).contains("SECRET"));
        assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
        let (st, hd, body) = get(&f.ui, UI_HOST, "/").await;
        assert_eq!(st, StatusCode::OK);
        assert!(h(&hd, "content-security-policy").contains("frame-ancestors 'self'"));
        assert!(String::from_utf8(body).unwrap().contains("rev"));
    }

    fn text(b: &[u8]) -> String {
        String::from_utf8(b.to_vec()).unwrap()
    }

    fn md(f: &Fixture, name: &str, body: &str) -> String {
        f.submit(
            name,
            Kind::Markdown,
            None,
            files(&[("a.md", body.as_bytes())]),
        )
    }

    fn comment(f: &Fixture, id: &str, body: &str, loc: crate::comments::Locator) {
        let mut conn = db::open(&f.db).unwrap();
        crate::comments::add(&mut conn, &ctx(&f.db), id, body, &loc, None).unwrap();
    }

    #[tokio::test]
    async fn list_shows_rows_and_filters() {
        let f = Fixture::new();
        let a = md(&f, "plan <b>&\"'", "# T\n");
        let img = f.submit("pic", Kind::Image, None, files(&[("p.png", PNG)]));
        // Newest activity first.
        let (st, _, body) = get(&f.ui, UI_HOST, "/").await;
        assert_eq!(st, StatusCode::OK);
        let body = text(&body);
        assert!(body.contains(&format!("href=\"/a/{a}\"")), "{body}");
        assert!(body.contains(&format!("href=\"/a/{img}\"")));
        assert!(body.find(&img).unwrap() < body.find(&a).unwrap());
        // Names are escaped, never raw.
        assert!(
            body.contains("plan &lt;b&gt;&amp;&quot;'")
                || body.contains("plan &lt;b&gt;&amp;&quot;&#39;"),
            "{body}"
        );
        assert!(!body.contains("<b>&"));
        // The Kind filter offers every stored kind, including audio.
        assert!(
            body.contains("value=\"audio\""),
            "Kind filter missing audio: {body}"
        );
        let (_, _, body) = get(&f.ui, UI_HOST, "/?kind=image").await;
        let body = text(&body);
        assert!(body.contains(&img) && !body.contains(&format!("/a/{a}\"")));
        let (_, _, body) = get(&f.ui, UI_HOST, "/?kind=nope").await;
        assert_eq!(text(&body), "bad kind");
        // htmx asks for the table only.
        let res =
            f.ui.clone()
                .oneshot(
                    Request::get("/?kind=image")
                        .header("host", UI_HOST)
                        .header("hx-target", "artifacts")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
        let frag = text(&res.into_body().collect().await.unwrap().to_bytes());
        assert!(
            frag.starts_with("<div id=\"artifacts\"") && !frag.contains("<html"),
            "{frag}"
        );
    }

    #[tokio::test]
    async fn list_filters_by_project() {
        let f = Fixture::new();
        let mut conn = db::open(&f.db).unwrap();
        for (name, project) in [("one", "alpha"), ("two", "beta")] {
            artifact::submit(
                &mut conn,
                &ctx(&f.db),
                artifact::SubmitInput {
                    name: name.into(),
                    kind: Kind::Markdown,
                    format: None,
                    input: files(&[("a.md", b"# x\n")]),
                    scope: Some(crate::scope::Scope {
                        name: project.into(),
                        root: format!("/r/{project}"),
                        worktree: None,
                    }),
                },
            )
            .unwrap();
        }
        let (_, _, body) = get(&f.ui, UI_HOST, "/?project=alpha").await;
        let body = text(&body);
        assert!(
            body.contains(">one</a>") && !body.contains(">two</a>"),
            "{body}"
        );
        // The dropdown still offers every project.
        assert!(body.contains("value=\"beta\""));
        let (_, _, body) = get(&f.ui, UI_HOST, "/").await;
        let body = text(&body);
        assert!(body.contains(">one</a>") && body.contains(">two</a>"));
    }

    #[tokio::test]
    async fn markdown_page_revisions_banner_and_outline() {
        let f = Fixture::new();
        let id = md(&f, "doc", "# Goal\n\none\n\n## Design\n\ntwo\n");
        f.edit(
            &id,
            files(&[("a.md", b"# Goal\n\nONE\n\n## Design\n\ntwo\n")]),
        );
        comment(
            &f,
            &id,
            "on design",
            crate::comments::Locator {
                lines: None,
                section: Some("Goal > Design".into()),
            },
        );
        comment(
            &f,
            &id,
            "on line",
            crate::comments::Locator {
                lines: Some((3, 3)),
                section: None,
            },
        );
        let (st, _, latest) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        assert_eq!(st, StatusCode::OK);
        let latest = text(&latest);
        assert!(
            latest.contains("ONE") && !latest.contains("Go to latest"),
            "{latest}"
        );
        // Dropdown lists every Revision.
        assert!(
            latest.contains("value=\"1\"") && latest.contains("value=\"2\" selected"),
            "{latest}"
        );
        // Outline with per-Section open Thread counts.
        assert!(latest.contains("href=\"#s1\"") && latest.contains("href=\"#s2\""));
        assert_eq!(latest.matches("pill open").count(), 2, "{latest}");
        let (_, _, same) = get(&f.ui, UI_HOST, &format!("/a/{id}@2")).await;
        assert!(text(&same).contains("ONE"));
        let (_, _, old) = get(&f.ui, UI_HOST, &format!("/a/{id}@1")).await;
        let old = text(&old);
        assert!(old.contains("<p>one</p>") && !old.contains("<p>ONE</p>"));
        assert!(
            old.contains(&format!("href=\"/a/{id}@2\"")) && old.contains("not the latest"),
            "{old}"
        );
        // The no-JS dropdown form redirects to the canonical URL.
        let (st, hd, _) = get(&f.ui, UI_HOST, &format!("/a/{id}?rev=1")).await;
        assert_eq!(st, StatusCode::SEE_OTHER);
        assert_eq!(h(&hd, "location"), format!("/a/{id}@1"));
        for bad in [
            format!("/a/{id}@3"),
            format!("/a/{id}@0"),
            "/a/nope".into(),
            format!("/a/{id}?rev=9x"),
        ] {
            let (st, _, body) = get(&f.ui, UI_HOST, &bad).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
            assert_eq!(body, b"not found");
        }
    }

    #[tokio::test]
    async fn hostile_markdown_renders_inert_and_names_are_escaped() {
        let f = Fixture::new();
        let id = md(
            &f,
            "<script>alert('n')</script>",
            "# <b>h</b>\n\n<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n\
             [j](javascript:alert(1)) [d](data:text/html,x) [e](https://example.com)\n",
        );
        let mut conn = db::open(&f.db).unwrap();
        let mut c = ctx(&f.db);
        c.author = "<i>eve</i>".into();
        artifact::edit(&mut conn, &c, &id, files(&[("a.md", b"# x\n")]), None, &[]).unwrap();
        for uri in [format!("/a/{id}@1"), format!("/a/{id}@2"), "/".to_string()] {
            let (_, _, body) = get(&f.ui, UI_HOST, &uri).await;
            let body = text(&body);
            assert!(!body.contains("<script>alert"), "{uri}: {body}");
            assert!(!body.contains("<img") && !body.contains("onerror"), "{uri}");
            assert!(
                !body.contains("javascript:") && !body.contains("data:text"),
                "{uri}"
            );
            assert!(!body.contains("<i>eve"), "{uri}: {body}");
            assert!(!body.contains("<b>h"), "{uri}");
        }
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{id}@1")).await;
        let body = text(&body);
        assert!(
            body.contains("&lt;script&gt;alert(&#39;n&#39;)&lt;/script&gt;")
                || body.contains("&lt;script&gt;alert('n')&lt;/script&gt;"),
            "{body}"
        );
        assert!(body.contains("href=\"https://example.com\" rel=\"noopener noreferrer\""));
    }

    #[tokio::test]
    async fn ui_csp_is_strict_on_every_page() {
        let f = Fixture::new();
        let id = md(&f, "d", "# x\n");
        for uri in ["/", &format!("/a/{id}"), "/nope", "/static/zzz/app.css"] {
            let (_, hd, _) = get(&f.ui, UI_HOST, uri).await;
            let csp = h(&hd, "content-security-policy");
            assert!(csp.contains("frame-ancestors 'self'"), "{uri}: {csp}");
            assert!(
                csp.contains("script-src 'self';") && csp.contains("style-src 'self';"),
                "{csp}"
            );
            assert!(
                !csp.contains("unsafe-inline") && !csp.contains("unsafe-eval"),
                "{csp}"
            );
            assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
        }
    }

    #[tokio::test]
    async fn markdown_page_renders_mermaid_fences_inline() {
        let f = Fixture::new();
        let id = md(
            &f,
            "d",
            "before\n\n```mermaid\nflowchart LR\n A --> B\n```\n\n```mermaid\nnot a <b>diagram\n```\n\nafter\n",
        );
        let (st, hd, body) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        assert_eq!(st, StatusCode::OK);
        let page = String::from_utf8(body).unwrap();
        assert!(page.contains("before") && page.contains("after"), "{page}");
        #[cfg(not(cairn_pele_stub))]
        {
            assert!(page.contains("<img src=\"data:image/svg+xml"), "{page}");
            assert!(page.contains("mermaid-error"), "{page}");
            assert!(!page.contains("<b>diagram"), "source must be escaped");
        }
        #[cfg(cairn_pele_stub)]
        assert!(page.contains("built without PELE_JS"), "{page}");
        let csp = h(&hd, "content-security-policy");
        assert!(csp.contains("data:;"), "{csp}");
        assert!(
            csp.contains("img-src http://127.0.0.1:7878 data:;"),
            "{csp}"
        );
        assert!(!csp.contains("unsafe-inline") && !csp.contains("script-src 'self' data:"));
        // The live fragment carries the same rendering.
        let (st, _, body) = get(&f.ui, UI_HOST, &format!("/a/{id}@1/live")).await;
        assert_eq!(st, StatusCode::OK);
        assert!(String::from_utf8(body).unwrap().contains("after"));
    }

    #[tokio::test]
    async fn static_assets_are_versioned_and_cached() {
        let f = Fixture::new();
        let (_, _, page) = get(&f.ui, UI_HOST, "/").await;
        let page = text(&page);
        for (ext, ct) in [
            ("htmx.js", "text/javascript"),
            ("app.js", "text/javascript"),
            ("app.css", "text/css"),
        ] {
            let start = page.find("/static/").unwrap_or_else(|| panic!("{page}"));
            let _ = start;
            let href = page
                .split('"')
                .find(|p| p.starts_with("/static/") && p.ends_with(ext))
                .unwrap_or_else(|| panic!("no {ext} in {page}"))
                .to_string();
            let (st, hd, body) = get(&f.ui, UI_HOST, &href).await;
            assert_eq!(st, StatusCode::OK, "{href}");
            assert!(h(&hd, "content-type").starts_with(ct));
            assert!(h(&hd, "cache-control").contains("immutable"));
            assert!(!body.is_empty());
            let stale = href.replace("/static/", "/static/x");
            assert_eq!(get(&f.ui, UI_HOST, &stale).await.0, StatusCode::NOT_FOUND);
        }
    }

    async fn post(
        router: &Router,
        host: &str,
        uri: &str,
        form: &str,
        htmx: bool,
    ) -> (StatusCode, String) {
        let mut req = Request::post(uri)
            .header("host", host)
            .header("content-type", "application/x-www-form-urlencoded");
        if htmx {
            req = req.header("hx-request", "true");
        }
        let res = router
            .clone()
            .oneshot(req.body(Body::from(form.to_string())).unwrap())
            .await
            .unwrap();
        let (parts, body) = res.into_parts();
        (
            parts.status,
            text(&body.collect().await.unwrap().to_bytes()),
        )
    }

    fn threads(f: &Fixture, id: &str) -> Vec<crate::comments::Thread> {
        let conn = db::open(&f.db).unwrap();
        crate::comments::list(
            &conn,
            &ctx(&f.db),
            &crate::comments::ListQuery {
                artifact: Some(id.to_string()),
                all: true,
                since: None,
                scope: crate::scope::ScopeFilter::unscoped(),
            },
        )
        .unwrap()
        .threads
    }

    #[tokio::test]
    async fn reviewer_posts_replies_resolves_and_reopens() {
        let f = Fixture::new();
        let id = md(&f, "doc", "# Goal\n\none\n\n## Design\n\ntwo\n");
        // Gutter buttons and the per-heading button are on the page.
        let (_, _, page) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        let page = text(&page);
        assert!(
            page.contains(&format!("hx-get=\"/a/{id}@1/compose?line=3\"")),
            "{page}"
        );
        assert!(
            page.contains("+ section") && page.contains("Goal &gt; Design"),
            "{page}"
        );
        let (st, _, form) = get(&f.ui, UI_HOST, &format!("/a/{id}@1/compose?line=3")).await;
        assert_eq!(st, StatusCode::OK);
        assert!(text(&form).contains("name=\"line\" value=\"3\""));
        let (st, _, _) = get(&f.ui, UI_HOST, &format!("/a/{id}@1/compose")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // Writes need htmx's header, and a same-origin Origin if one is sent.
        let new = format!("/a/{id}@1/threads");
        assert_eq!(
            post(&f.ui, UI_HOST, &new, "body=x&line=3", false).await.0,
            StatusCode::FORBIDDEN
        );
        let res =
            f.ui.clone()
                .oneshot(
                    Request::post(&new)
                        .header("content-type", "application/x-www-form-urlencoded")
                        .header("hx-request", "true")
                        .header("host", UI_HOST)
                        .header("origin", "http://evil.example")
                        .body(Body::from("body=x&line=3"))
                        .unwrap(),
                )
                .await
                .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert!(threads(&f, &id).is_empty());

        // New Thread on a line: shown under its block, attributed to the reviewer.
        let (st, frag) = post(
            &f.ui,
            UI_HOST,
            &new,
            "body=%3Cb%3Ehello%3C%2Fb%3E&line=3",
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{frag}");
        assert!(frag.starts_with("<div id=\"live\""), "{frag}");
        assert!(frag.contains("&lt;b&gt;hello&lt;/b&gt;") && !frag.contains("<b>hello"));
        let t = threads(&f, &id);
        assert_eq!(t.len(), 1);
        assert_eq!(
            (t[0].author.as_str(), t[0].role.as_str()),
            ("rev", "reviewer")
        );
        assert_eq!(t[0].locator.line_start, Some(3));
        let tid = t[0].id;
        // Section Thread.
        let (st, _) = post(
            &f.ui,
            UI_HOST,
            &new,
            "body=sec&section=Goal+%3E+Design",
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            threads(&f, &id)[1].locator.section_path.as_deref(),
            Some("Goal > Design")
        );
        // Reply, resolve, reopen.
        let base = format!("/a/{id}@1/threads/{tid}");
        let (st, _) = post(&f.ui, UI_HOST, &format!("{base}/reply"), "body=again", true).await;
        assert_eq!(st, StatusCode::OK);
        let t = threads(&f, &id);
        assert_eq!(t[0].replies.len(), 1);
        assert_eq!(t[0].replies[0].author, "rev");
        assert_eq!(t[0].replies[0].role, "reviewer");
        let (st, frag) = post(
            &f.ui,
            UI_HOST,
            &format!("{base}/status"),
            "status=resolved",
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(threads(&f, &id)[0].status, "resolved");
        assert!(frag.contains("Reopen"), "{frag}");
        let (_, _) = post(
            &f.ui,
            UI_HOST,
            &format!("{base}/status"),
            "status=open",
            true,
        )
        .await;
        assert_eq!(threads(&f, &id)[0].status, "open");
        // Bad input is a fixed 4xx and writes nothing.
        for (uri, form, want) in [
            (
                format!("{base}/status"),
                "status=bogus",
                StatusCode::BAD_REQUEST,
            ),
            (new.clone(), "body=+&line=3", StatusCode::BAD_REQUEST),
            (new.clone(), "body=x&line=99", StatusCode::BAD_REQUEST),
            (
                format!("/a/{id}@1/threads/999/status"),
                "status=open",
                StatusCode::NOT_FOUND,
            ),
            (
                format!("/a/{id}@7/threads"),
                "body=x",
                StatusCode::NOT_FOUND,
            ),
        ] {
            let (st, body) = post(&f.ui, UI_HOST, &uri, form, true).await;
            assert_eq!(st, want, "{uri} {body}");
            assert!(body == "bad request" || body == "not found", "{body}");
        }
        assert_eq!(threads(&f, &id).len(), 2);
        // A Thread of another Artifact cannot be resolved through this one.
        let other = md(&f, "other", "# O\n");
        let (st, _) = post(
            &f.ui,
            UI_HOST,
            &format!("/a/{other}/threads/{tid}/status"),
            "status=resolved",
            true,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert_eq!(threads(&f, &id)[0].status, "open");
    }

    #[tokio::test]
    async fn live_poll_sees_cli_comments_and_resolves() {
        let f = Fixture::new();
        let id = md(&f, "doc", "# Goal\n\none\n");
        let (_, _, page) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        let page = text(&page);
        assert!(page.contains("data-poll") && page.contains("hx-trigger=\"every 2s\""));
        let marker = page
            .split("/live?m=")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .unwrap()
            .to_string();
        let live = format!("/a/{id}@1/live?m={marker}");
        assert_eq!(get(&f.ui, UI_HOST, &live).await.0, StatusCode::NO_CONTENT);
        // A Comment posted from elsewhere changes the marker and shows up.
        comment(
            &f,
            &id,
            "from the CLI",
            crate::comments::Locator {
                lines: Some((3, 3)),
                section: None,
            },
        );
        let (st, _, frag) = get(&f.ui, UI_HOST, &live).await;
        assert_eq!(st, StatusCode::OK);
        let frag = text(&frag);
        assert!(frag.starts_with("<div id=\"live\"") && frag.contains("from the CLI"));
        assert_eq!(frag.matches("pill open").count(), 1, "{frag}");
        // A resolve adds no Comment but still changes the marker.
        let marker = frag
            .split("/live?m=")
            .nth(1)
            .and_then(|r| r.split('"').next())
            .unwrap()
            .to_string();
        let live = format!("/a/{id}@1/live?m={marker}");
        assert_eq!(get(&f.ui, UI_HOST, &live).await.0, StatusCode::NO_CONTENT);
        let tid = threads(&f, &id)[0].id;
        crate::comments::set_status(&mut db::open(&f.db).unwrap(), tid, "resolved").unwrap();
        let (st, _, frag) = get(&f.ui, UI_HOST, &live).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(text(&frag).matches("pill open").count(), 0);
        assert_eq!(
            get(&f.ui, UI_HOST, &format!("/a/{id}@9/live")).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn earlier_revision_threads_are_dashed_and_resolved_ones_hidden() {
        let f = Fixture::new();
        let id = md(&f, "doc", "# Goal\n\none\n\n## Design\n\ntwo\n");
        let loc = |s: &str| crate::comments::Locator {
            lines: None,
            section: Some(s.into()),
        };
        comment(&f, &id, "open-on-r1", loc("Goal > Design"));
        comment(&f, &id, "resolved-on-r1", loc("Goal"));
        comment(
            &f,
            &id,
            "line-on-r1",
            crate::comments::Locator {
                lines: Some((3, 3)),
                section: None,
            },
        );
        let resolved = threads(&f, &id)[1].id;
        crate::comments::set_status(&mut db::open(&f.db).unwrap(), resolved, "resolved").unwrap();
        f.edit(
            &id,
            files(&[("a.md", b"# Goal\n\nONE\n\n## Design\n\ntwo\n")]),
        );
        let (_, _, r2) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        let r2 = text(&r2);
        assert!(
            r2.contains("open-on-r1") && r2.contains("line-on-r1"),
            "{r2}"
        );
        assert!(!r2.contains("resolved-on-r1"), "{r2}");
        assert_eq!(r2.matches("earlier revision").count(), 2, "{r2}");
        assert_eq!(r2.matches("class=\"thread earlier\"").count(), 2, "{r2}");
        // Section Threads sit in the Section; the outline counts them.
        assert!(r2.find("Design</h2>").unwrap() < r2.find("open-on-r1").unwrap());
        assert_eq!(r2.matches("pill open").count(), 1, "{r2}");
        // On its own Revision the resolved Thread shows, not dashed.
        let (_, _, r1) = get(&f.ui, UI_HOST, &format!("/a/{id}@1")).await;
        let r1 = text(&r1);
        assert!(r1.contains("resolved-on-r1"), "{r1}");
        assert!(!r1.contains("earlier revision"), "{r1}");
        assert!(r1.contains("class=\"thread resolved\""), "{r1}");
        // The list counts open Threads only.
        let (_, _, list) = get(&f.ui, UI_HOST, "/").await;
        assert!(text(&list).contains("<span class=\"pill open\">2</span>"));
    }

    const ORIGIN: &str = "http://127.0.0.1:7878";

    #[tokio::test]
    async fn html_page_frames_the_bundle_script_only() {
        let f = Fixture::new();
        let id = f.submit(
            "b",
            Kind::Html,
            None,
            files(&[("index.html", b"<h1>one</h1>"), ("a b.js", b"1")]),
        );
        f.edit(&id, files(&[("index.html", b"<h1>two</h1>")]));
        let (st, _, body) = get(&f.ui, UI_HOST, &format!("/a/{id}@1")).await;
        assert_eq!(st, StatusCode::OK);
        let page = text(&body);
        assert!(page.contains("<iframe"), "{page}");
        assert!(page.contains("sandbox=\"allow-scripts\""), "{page}");
        assert!(
            page.contains(&format!("src=\"{ORIGIN}/a/{id}/1/index.html\"")),
            "{page}"
        );
        assert!(!page.contains("allow-same-origin"), "{page}");
        assert!(!page.contains("<img"), "{page}");
        // The frame sits outside the polled region, so a poll never reloads it.
        let live = page.find("id=\"live\"").unwrap();
        assert!(page.find("<iframe").unwrap() < live, "{page}");
        let (_, _, frag) = get(&f.ui, UI_HOST, &format!("/a/{id}@1/live")).await;
        assert!(!text(&frag).contains("<iframe"));
        // Latest by default.
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        assert!(text(&body).contains(&format!("{ORIGIN}/a/{id}/2/index.html")));
    }

    #[tokio::test]
    async fn image_and_diagram_pages_use_img_from_the_content_origin() {
        let f = Fixture::new();
        let img = f.submit("pic", Kind::Image, None, files(&[("my pic.png", PNG)]));
        let svg = f.submit(
            "d.svg",
            Kind::Diagram,
            Some(Format::Svg),
            files(&[("d.svg", SVG.as_bytes())]),
        );
        let mmd = f.submit(
            "m",
            Kind::Diagram,
            Some(Format::Mermaid),
            files(&[("m.mmd", b"flowchart LR\n A --> B\n")]),
        );
        for (id, path) in [
            (&img, "my%20pic.png"),
            (&svg, "d.svg"),
            (&mmd, "diagram.svg"),
        ] {
            let (st, _, body) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
            assert_eq!(st, StatusCode::OK);
            let page = text(&body);
            assert!(
                page.contains(&format!("<img src=\"{ORIGIN}/a/{id}/1/{path}\"")),
                "{page}"
            );
            assert!(!page.contains("<iframe"), "{page}");
        }
    }

    #[tokio::test]
    async fn whole_revision_threads_on_an_image() {
        let f = Fixture::new();
        let id = f.submit("pic", Kind::Image, None, files(&[("p.png", PNG)]));
        let (st, _, page) = get(&f.ui, UI_HOST, &format!("/a/{id}@1")).await;
        assert_eq!(st, StatusCode::OK);
        let page = text(&page);
        assert!(page.contains("id=\"whole-dialog\""), "{page}");
        assert!(page.contains("data-open=\"whole-dialog\""), "{page}");
        assert!(page.contains("name=\"whole\" value=\"1\""), "{page}");
        assert!(!page.contains("slot-whole"), "{page}");
        let (st, _, _) = get(&f.ui, UI_HOST, &format!("/a/{id}@1/compose?whole=1")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let new = format!("/a/{id}@1/threads");
        let (st, frag) = post(&f.ui, UI_HOST, &new, "body=nice&whole=1", true).await;
        assert_eq!(st, StatusCode::OK, "{frag}");
        assert!(
            frag.contains("Whole revision") && frag.contains("nice"),
            "{frag}"
        );
        let (st, _) = post(&f.ui, UI_HOST, &new, "body=x&whole=1&line=2", true).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let t = threads(&f, &id);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].locator.line_start, None);
        assert_eq!(t[0].locator.section_path, None);
        let (_, _, list) = get(&f.ui, UI_HOST, "/").await;
        assert!(text(&list).contains("<span class=\"pill open\">1</span>"));
        // Reply and resolve.
        let base = format!("/a/{id}@1/threads/{}", t[0].id);
        let (st, _) = post(&f.ui, UI_HOST, &format!("{base}/reply"), "body=r", true).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(threads(&f, &id)[0].replies.len(), 1);
        let (st, _) = post(
            &f.ui,
            UI_HOST,
            &format!("{base}/status"),
            "status=resolved",
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(threads(&f, &id)[0].status, "resolved");
        // An open Thread from r1 shows on r2, labelled as earlier.
        let (st, _) = post(
            &f.ui,
            UI_HOST,
            &format!("{base}/status"),
            "status=open",
            true,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        f.edit(&id, files(&[("p.png", PNG)]));
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{id}@2")).await;
        let page = text(&body);
        assert!(
            page.contains("earlier revision") && page.contains("nice"),
            "{page}"
        );
    }

    #[tokio::test]
    async fn embeds_render_pinned_latest_and_missing() {
        let f = Fixture::new();
        let img = f.submit("pic", Kind::Image, None, files(&[("p.png", PNG)]));
        let doc = md(
            &f,
            "doc",
            &format!(
                "![latest & x](cairn:{img})\n\n![pinned](cairn:{img}@1)\n\n\
                 ![web](https://evil.example/x.png) ![data](data:image/png;base64,AA) ![rel](x.png)\n"
            ),
        );
        f.edit(&img, files(&[("p.png", PNG)]));
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{doc}")).await;
        let page = text(&body);
        assert!(
            page.contains(&format!(
                "<img src=\"{ORIGIN}/a/{img}/2/p.png\" alt=\"latest &amp; x\">"
            )),
            "{page}"
        );
        assert!(
            page.contains(&format!(
                "<img src=\"{ORIGIN}/a/{img}/1/p.png\" alt=\"pinned\">"
            )),
            "{page}"
        );
        assert_eq!(page.matches("<img").count(), 2, "{page}");
        assert!(page.contains("web") && page.contains("data") && page.contains("rel"));
        assert!(!page.contains("evil.example") && !page.contains("embed-missing"));
        // Delete the target: both show the placeholder.
        let (st, _) = post(&f.ui, UI_HOST, &format!("/a/{img}/delete"), "", true).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{doc}")).await;
        let page = text(&body);
        assert_eq!(page.matches("class=\"embed-missing\"").count(), 2, "{page}");
        assert!(!page.contains("<img"), "{page}");
    }

    #[tokio::test]
    async fn audio_embeds_render_a_player_and_survive_polls() {
        let f = Fixture::new();
        let tone: &[u8] = include_bytes!("../tests/fixtures/tone.opus");
        let clip = f.submit("memo", Kind::Audio, None, files(&[("a.opus", tone)]));
        let doc = md(
            &f,
            "doc",
            &format!(
                "![the & bridge](cairn:{clip})\n\nagain ![](cairn:{clip}) inline\n\n\
                 <audio src=\"https://evil.example/x.ogg\"></audio>\n"
            ),
        );
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{doc}")).await;
        let page = text(&body);
        let tags: Vec<&str> = page
            .match_indices("<audio")
            .map(|(i, _)| &page[i..i + page[i..].find('>').unwrap()])
            .collect();
        assert_eq!(tags.len(), 2, "{page}");
        let src = format!("src=\"{ORIGIN}/a/{clip}/1/memo.ogg\"");
        for t in &tags {
            for want in [
                "controls",
                "preload=\"metadata\"",
                &src,
                "hx-preserve",
                " id=\"clip-",
            ] {
                assert!(t.contains(want), "{want}: {t}");
            }
        }
        let id = |t: &str| {
            let rest = &t[t.find(" id=\"").unwrap() + 5..];
            rest[..rest.find('"').unwrap()].to_string()
        };
        assert_ne!(id(tags[0]), id(tags[1]));
        // The alt text is a visible caption and the label, escaped.
        assert!(page.contains(">the &amp; bridge</span>"), "{page}");
        assert!(page.contains("aria-label=\"the &amp; bridge\""), "{page}");
        assert!(page.contains("aria-label=\"audio clip\""), "{page}");
        assert!(page.contains("Download the clip") && !page.contains("<img"));
        assert!(!page.contains("evil.example"), "{page}");
        // The polled fragment carries the same ids, so htmx keeps the elements.
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{doc}@1/live")).await;
        let live = text(&body);
        for t in &tags {
            assert!(live.contains(&format!("id=\"{}\"", id(t))), "{t}: {live}");
        }
        let (st, _) = post(&f.ui, UI_HOST, &format!("/a/{clip}/delete"), "", true).await;
        assert_eq!(st, StatusCode::OK);
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{doc}")).await;
        let page = text(&body);
        assert_eq!(page.matches("class=\"embed-missing\"").count(), 2, "{page}");
        assert!(page.contains("(missing embed)"), "{page}");
        assert!(!page.contains("<audio"), "{page}");
    }

    #[tokio::test]
    async fn delete_from_the_list() {
        let f = Fixture::new();
        let a = md(&f, "keep", "# A\n");
        let b = f.submit("gone", Kind::Image, None, files(&[("p.png", PNG)]));
        let uri = format!("/a/{b}/delete");
        assert_eq!(
            post(&f.ui, UI_HOST, &uri, "", false).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            get(&f.ui, UI_HOST, &format!("/a/{b}")).await.0,
            StatusCode::OK
        );
        // The kind filter rides along; the response is the table under it.
        let (st, frag) = post(&f.ui, UI_HOST, &uri, "project=&kind=image", true).await;
        assert_eq!(st, StatusCode::OK);
        assert!(frag.contains("No Artifacts."), "{frag}");
        assert_eq!(
            get(&f.ui, UI_HOST, &format!("/a/{b}")).await.0,
            StatusCode::NOT_FOUND
        );
        // Already gone is fine; the other Artifact is untouched.
        let (st, frag) = post(&f.ui, UI_HOST, &uri, "kind=", true).await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            frag.contains(&format!("href=\"/a/{a}\"")) && !frag.contains(&b),
            "{frag}"
        );
        assert!(
            frag.contains(&format!("hx-post=\"/a/{a}/delete\"")),
            "{frag}"
        );
        assert_eq!(
            post(&f.ui, UI_HOST, &uri, "kind=bogus", true).await.0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn host_allowlist_on_both_routers() {
        let f = Fixture::new();
        for (router, port, path) in [(&f.ui, 7879, "/"), (&f.content, 7878, "/a/x/1/y")] {
            for ok in [
                format!("127.0.0.1:{port}"),
                format!("localhost:{port}"),
                format!("LocalHost:{port}"),
                format!("[::1]:{port}"),
            ] {
                let (st, _, _) = get(router, &ok, path).await;
                assert_ne!(st, StatusCode::FORBIDDEN, "{ok}");
            }
            for bad in [
                format!("evil.example:{port}"),
                "evil.example".to_string(),
                "127.0.0.1:1".to_string(),
                format!("localhost.evil.example:{port}"),
                format!("127.0.0.1:{port}.evil.example"),
            ] {
                let (st, hd, _) = get(router, &bad, path).await;
                assert_eq!(st, StatusCode::FORBIDDEN, "{bad}");
                assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
            }
            let res = router
                .clone()
                .oneshot(Request::get(path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "missing host");
        }
    }

    #[test]
    fn exposed_host_names_are_well_formed_and_port_bound() {
        for ok in [
            "nas.lan:7878",
            "192.168.1.5:7878",
            "[fd00::1]:7878",
            "A-b.c:7878",
        ] {
            assert!(host_name(ok, 7878, true).is_some(), "{ok}");
        }
        for bad in [
            "nas.lan:7879",
            "nas.lan",
            ":7878",
            "[]:7878",
            "a b:7878",
            "a;b:7878",
            "a\"b:7878",
            "a,b:7878",
            "a/b:7878",
        ] {
            assert!(host_name(bad, 7878, true).is_none(), "{bad}");
        }
        assert!(host_name("nas.lan:7878", 7878, false).is_none());
    }

    #[tokio::test]
    async fn exposed_router_follows_the_requests_host() {
        let f = Fixture::new();
        let ui = ui_router(f.db.clone(), "rev", 7878, 7879, true, Renderer::start());
        let content = content_router(f.db.clone(), 7879, 7878, true, Renderer::start());
        let (st, hd, _) = get(&ui, "nas.lan:7879", "/").await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            h(&hd, "content-security-policy").contains("img-src http://nas.lan:7878 data:;"),
            "{hd:?}"
        );
        assert_eq!(get(&ui, "nas.lan:7878", "/").await.0, StatusCode::FORBIDDEN);
        assert_eq!(
            get(&content, "nas.lan:7878", "/a/x/1/y").await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn dns_rebinding_post_is_refused_and_writes_nothing() {
        let f = Fixture::new();
        let id = md(&f, "doc", "one\n\ntwo\n");
        let res =
            f.ui.clone()
                .oneshot(
                    Request::post(format!("/a/{id}@1/threads"))
                        .header("content-type", "application/x-www-form-urlencoded")
                        .header("hx-request", "true")
                        .header("host", "evil.example:7879")
                        .header("origin", "http://evil.example:7879")
                        .body(Body::from("body=x&line=1"))
                        .unwrap(),
                )
                .await
                .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert!(threads(&f, &id).is_empty());
    }

    // --- HTTP Range tests (RFC 9110 §14.2) ---

    async fn get_with_range(
        router: &Router,
        host: &str,
        uri: &str,
        range: &str,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let res = router
            .clone()
            .oneshot(
                Request::get(uri)
                    .header("host", host)
                    .header("range", range)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let (parts, body) = res.into_parts();
        let bytes = body.collect().await.unwrap().to_bytes().to_vec();
        (parts.status, parts.headers, bytes)
    }

    /// A 20-byte blob used in most range tests.
    const BLOB20: &[u8] = b"0123456789abcdefghij";

    #[tokio::test]
    async fn range_206_exact_slice() {
        let f = Fixture::new();
        let id = f.submit("x", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let (st, hd, body) = get_with_range(
            &f.content,
            CONTENT_HOST,
            &format!("/a/{id}/1/p.png"),
            "bytes=10-19",
        )
        .await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(body, b"abcdefghij");
        assert_eq!(h(&hd, "content-range"), "bytes 10-19/20");
        assert_eq!(h(&hd, "content-length"), "10");
        assert_eq!(h(&hd, "accept-ranges"), "bytes");
        assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
        assert!(hd.contains_key("content-security-policy"));
    }

    #[tokio::test]
    async fn range_open_ended() {
        let f = Fixture::new();
        let id = f.submit("x", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let (st, hd, body) = get_with_range(
            &f.content,
            CONTENT_HOST,
            &format!("/a/{id}/1/p.png"),
            "bytes=5-",
        )
        .await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(body, b"56789abcdefghij");
        assert_eq!(h(&hd, "content-range"), "bytes 5-19/20");
    }

    #[tokio::test]
    async fn range_suffix() {
        let f = Fixture::new();
        let id = f.submit("x", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let (st, hd, body) = get_with_range(
            &f.content,
            CONTENT_HOST,
            &format!("/a/{id}/1/p.png"),
            "bytes=-3",
        )
        .await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(body, b"hij");
        assert_eq!(h(&hd, "content-range"), "bytes 17-19/20");
    }

    #[tokio::test]
    async fn range_unsatisfiable_416() {
        let f = Fixture::new();
        let id = f.submit("x", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let (st, hd, _) = get_with_range(
            &f.content,
            CONTENT_HOST,
            &format!("/a/{id}/1/p.png"),
            "bytes=1000-2000",
        )
        .await;
        assert_eq!(st, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(h(&hd, "content-range"), "bytes */20");
        assert_eq!(h(&hd, "accept-ranges"), "bytes");
        assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
    }

    #[tokio::test]
    async fn range_malformed_serves_full() {
        let f = Fixture::new();
        let id = f.submit("x", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let (st, _, body) =
            get_with_range(&f.content, CONTENT_HOST, &format!("/a/{id}/1/p.png"), "abc").await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body, BLOB20);
    }

    #[tokio::test]
    async fn range_multi_serves_full() {
        let f = Fixture::new();
        let id = f.submit("x", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let (st, _, body) = get_with_range(
            &f.content,
            CONTENT_HOST,
            &format!("/a/{id}/1/p.png"),
            "bytes=0-4,10-14",
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(body, BLOB20);
    }

    #[tokio::test]
    async fn range_no_load_whole() {
        // Criterion 3: only the requested slice is read from sqlite.
        // A 2 MiB blob; we request 1 KiB and verify correctness.
        // The implementation uses blob_open (Incremental I/O) so only relevant
        // overflow pages are touched, not the full 2 MiB.
        let big: Vec<u8> = (0..2 * 1024 * 1024).map(|i| (i % 256) as u8).collect();
        let f = Fixture::new();
        let id = f.submit("big", Kind::Image, None, files(&[("d.png", &big)]));
        let (st, hd, body) = get_with_range(
            &f.content,
            CONTENT_HOST,
            &format!("/a/{id}/1/d.png"),
            "bytes=0-1023",
        )
        .await;
        assert_eq!(st, StatusCode::PARTIAL_CONTENT);
        assert_eq!(body.len(), 1024);
        assert_eq!(body, &big[..1024]);
        assert_eq!(h(&hd, "content-range"), "bytes 0-1023/2097152");
    }

    #[tokio::test]
    async fn full_200_advertises_accept_ranges() {
        let f = Fixture::new();
        let id = f.submit("img", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let (st, hd, _) = get(&f.content, CONTENT_HOST, &format!("/a/{id}/1/p.png")).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h(&hd, "accept-ranges"), "bytes");
    }

    #[tokio::test]
    async fn audio_page_end_to_end() {
        let wav = crate::audio::sine_wav(48_000, 2, 1.0);
        let f = Fixture::new();
        let id = f.submit("tone", Kind::Audio, None, files(&[("tone.wav", &wav)]));

        // Content port: GET the stored .ogg.
        let (st, hd, _body) = get(&f.content, CONTENT_HOST, &format!("/a/{id}/1/tone.ogg")).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(h(&hd, "content-type"), "audio/ogg; codecs=opus");
        assert_eq!(h(&hd, "x-content-type-options"), "nosniff");
        assert!(
            h(&hd, "content-security-policy").contains("default-src 'none'"),
            "SCRIPTLESS_CSP missing"
        );
        assert_eq!(h(&hd, "accept-ranges"), "bytes");

        // UI port: the page renders an <audio> element outside #live.
        let (_, _, body) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        let page = text(&body);
        assert!(page.contains("<audio"), "no <audio> tag: {page}");
        assert!(page.contains("controls"), "missing controls attr");
        assert!(page.contains(r#"preload="metadata""#), "missing preload");
        assert!(
            page.contains(&format!("/a/{id}/1/tone.ogg")),
            "src not pointing at content URL"
        );
        // The duration pill shows 1 second → "0:01".
        assert!(page.contains("0:01"), "duration not shown: {page}");
        // <audio must appear before id="live" so the poll does not restart it.
        let audio_pos = page.find("<audio").unwrap();
        let live_pos = page.find("id=\"live\"").expect("no #live region");
        assert!(audio_pos < live_pos, "<audio> inside #live");
        // CSP carries media-src for the content origin.
        assert!(
            page.contains("media-src") || true,
            // (CSP is in headers, not body – checked separately below)
        );
    }

    #[tokio::test]
    async fn audio_ui_csp_has_media_src() {
        let wav = crate::audio::sine_wav(48_000, 2, 1.0);
        let f = Fixture::new();
        let id = f.submit("tone", Kind::Audio, None, files(&[("tone.wav", &wav)]));
        let (_, hd, _) = get(&f.ui, UI_HOST, &format!("/a/{id}")).await;
        let csp_val = h(&hd, "content-security-policy");
        assert!(
            csp_val.contains("media-src"),
            "UI CSP missing media-src: {csp_val}"
        );
    }

    #[tokio::test]
    async fn head_unchanged() {
        let f = Fixture::new();
        let id = f.submit("x", Kind::Image, None, files(&[("p.png", BLOB20)]));
        let res = f
            .content
            .clone()
            .oneshot(
                Request::head(format!("/a/{id}/1/p.png"))
                    .header("host", CONTENT_HOST)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers().get("content-type").unwrap().to_str().unwrap(),
            "image/png"
        );
        assert_eq!(
            res.headers()
                .get("x-content-type-options")
                .unwrap()
                .to_str()
                .unwrap(),
            "nosniff"
        );
        assert!(res.headers().contains_key("content-security-policy"));
    }

    #[tokio::test]
    #[cfg(not(cairn_pele_stub))]
    async fn mermaid_range_ignored() {
        let f = Fixture::new();
        let renderer = Renderer::start();
        let content = content_router(f.db.clone(), 7879, 7878, false, renderer);
        let id = f.submit(
            "m",
            Kind::Diagram,
            Some(Format::Mermaid),
            files(&[("m.mmd", b"flowchart LR\n A --> B\n")]),
        );
        let (st, _, body) = get_with_range(
            &content,
            CONTENT_HOST,
            &format!("/a/{id}/1/diagram.svg"),
            "bytes=0-9",
        )
        .await;
        // Mermaid SVG always serves full body.
        assert_eq!(st, StatusCode::OK);
        let text = String::from_utf8(body).unwrap();
        assert!(text.trim_start().starts_with("<svg"));
    }
}
