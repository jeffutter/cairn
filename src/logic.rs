//! The artifact commands as logic: typed input in, typed result out.
//!
//! Nothing here prints, reads the environment, reads stdin or asks for the
//! current directory. `lib::run` is the adapter that does those (stdin arrives
//! already read, inside a `Source` or a resolved body) and hands the results
//! to `output::emit`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use belay_cli::Source;
use belay_core::{Caller, Diagnostics, ErrorBody, Format, FormatReason, FormatReport, RoleReport};

use crate::cli::Context;
use crate::error::Error;
use crate::output::FileEntry;
use crate::{
    artifact, bundle, comments, control, db, diagram, embeds, kind, limits, scope, sections,
};

/// What every command needs: who is calling and where, with the working
/// directory read once by the adapter.
pub struct Ctx<'a> {
    pub ctx: &'a Context,
    pub cwd: PathBuf,
}

impl Ctx<'_> {
    pub fn selection(&self) -> Result<scope::Selection, Error> {
        Ok(scope::select(self.ctx.project.as_deref(), &self.cwd)?)
    }
}

/// Read a submitted source: a file, a directory (a Bundle) or the bytes of
/// stdin, which the adapter already read (belay's `ByteSource`). A single file
/// is returned under its own file name, or `-` for stdin.
///
/// Only the coarse transport ceiling is applied here. The per-file and
/// per-Revision limits are decided in `bundle::prepare`, on the bytes cairn
/// actually stores: an audio submit arrives bigger than what it becomes.
fn read_input(source: Source) -> Result<bundle::Input, Error> {
    let path = match source {
        Source::Stdin(bytes) => {
            return Ok(bundle::Input {
                files: vec![bundle::RawFile {
                    path: "-".into(),
                    bytes,
                }],
                dir: false,
            });
        }
        Source::Path(path) => path,
    };
    let shown = path.display();
    let io = |e: std::io::Error| Error::Usage(format!("cannot read {shown}: {e}"));
    let meta = std::fs::metadata(&path).map_err(io)?;
    if meta.is_dir() {
        return bundle::read_dir(&path);
    }
    // Reading it all would be worse than refusing it: this is the same check
    // prepare runs, made from metadata so a huge file is never buffered.
    limits::check_audio_input(meta.len())?;
    // A non-UTF-8 name is accepted: `submit` replaces this with `--name`, and
    // `edit` keeps the stored path.
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| Error::Usage(format!("no file name in {path:?}")))?;
    Ok(bundle::Input {
        files: vec![bundle::RawFile {
            path: file_name,
            bytes: std::fs::read(&path).map_err(io)?,
        }],
        dir: false,
    })
}

/// The UI URL of `target`. The base is `url` (`--url` / `CAIRN_URL`), else the
/// URL the server running on the database reports, else the loopback UI at
/// `port` (settled by the adapter from `CAIRN_PORT` or its default).
pub fn view(c: &Ctx, target: &str, url: Option<&str>, port: u16) -> Result<String, Error> {
    let (id, rev) = artifact::parse_target(target)?;
    if !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::Usage(format!("bad artifact id in {target:?}")));
    }
    let base = match url.map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => u.trim_end_matches('/').to_string(),
        None => match belay_discovery::query::<control::Status>(&c.ctx.db_path)? {
            Some(server) => server.app.ui,
            None => format!("http://127.0.0.1:{port}"),
        },
    };
    Ok(match rev {
        Some(n) => format!("{base}/a/{id}@{n}"),
        None => format!("{base}/a/{id}"),
    })
}

/// What this call resolved about its own setup, as belay's `Diagnostics`. Reads
/// only: it neither creates nor migrates the database, and reports a missing one
/// as `problem: missing`. `scope` is the git scope of the cwd, so `--project`
/// changes what a call sees without changing that line;
/// an unreadable cwd leaves the part out entirely. Git that cannot run, or that
/// fails, is a finding (exit 1) beside the rest of the report, not a failed call.
pub fn doctor(
    c: &Ctx,
    caller: &Caller,
    format: Format,
    format_reason: FormatReason,
) -> Result<Diagnostics, Error> {
    // The adapter's `cwd` is empty when the cwd could not be read; skip git
    // rather than run it on "", and let belay omit the part from both formats.
    let mut problems = Vec::new();
    let scope = if c.cwd.as_os_str().is_empty() {
        None
    } else {
        match belay_git::detect(&c.cwd) {
            Ok(scope) => Some(scope.report()),
            Err(error @ (belay_git::Error::Run { .. } | belay_git::Error::Git { .. })) => {
                problems.push(ErrorBody::new(&error).message);
                None
            }
            Err(error) => return Err(error.into()),
        }
    };
    // Tool fields beside the five parts; `database` is a reserved key, so the
    // path is shown under `db` too. Values are JSON, so text shows them quoted.
    let mut tool_fields = BTreeMap::new();
    tool_fields.insert(
        "version".to_owned(),
        serde_json::json!(crate::cli::TOOL.version),
    );
    tool_fields.insert(
        "db".to_owned(),
        serde_json::json!(c.ctx.db_path.to_string_lossy()),
    );
    Ok(Diagnostics {
        role: Some(RoleReport {
            role: caller.role_label,
            reason: caller.role_reason,
        }),
        format: Some(FormatReport {
            format,
            reason: format_reason,
        }),
        database: Some(db::DATABASE.report(&c.ctx.db_path)),
        // cairn has no config file or cache directory.
        config: None,
        cache: None,
        scope,
        server: Some(belay_discovery::report::<control::Status>(
            &c.ctx.db_path,
            |s| s.ui.clone(),
        )),
        problems,
        tool_fields,
    })
}

/// Stdin carries neither a name nor an extension, so a stdin `submit` needs
/// both flags. The adapter checks this before resolving the source,
/// so a live producer on the pipe is never drained; `submit` checks it again
/// because a `Source::Stdin` can also arrive through a direct call.
pub(crate) fn check_stdin_args(
    is_stdin: bool,
    kind: &Option<kind::Kind>,
    name: &Option<String>,
) -> Result<(), Error> {
    if is_stdin && (kind.is_none() || name.is_none()) {
        return Err(Error::Usage(
            "submitting from stdin requires --kind and --name".into(),
        ));
    }
    Ok(())
}

pub fn submit(
    c: &Ctx,
    source: Source,
    kind: Option<kind::Kind>,
    name: Option<String>,
    format: Option<diagram::Format>,
) -> Result<artifact::Ref, Error> {
    let ctx = c.ctx;
    // Lossy only for the extension and messages; the real path is read below.
    let path_lossy = match &source {
        Source::Stdin(_) => "-".to_string(),
        Source::Path(p) => p.to_string_lossy().into_owned(),
    };
    let path = path_lossy.as_str();
    check_stdin_args(matches!(source, Source::Stdin(_)), &kind, &name)?;
    let is_dir = matches!(&source, Source::Path(p) if p.is_dir());
    // A directory can only be an html Bundle.
    let kind = match (kind, format, is_dir) {
        (None, _, true) => kind::Kind::Html,
        // `x.svg --format svg` is ambiguous to infer(); --format
        // resolves it to a diagram. Any other inferable extension wins.
        (None, Some(_), false) => kind::infer(path, None).unwrap_or(kind::Kind::Diagram),
        _ => kind::infer(path, kind)?,
    };
    if format.is_some() && kind != kind::Kind::Diagram {
        return Err(Error::Rejected(format!(
            "--format applies only to diagram Artifacts; {path} is a {kind:?} Artifact"
        )));
    }
    let format = match (kind, format) {
        (kind::Kind::Diagram, None) => Some(diagram::Format::infer(path).ok_or_else(|| {
            Error::Rejected("a diagram needs --format mermaid or --format svg".into())
        })?),
        (_, f) => f,
    };
    let name = match name {
        Some(n) => n,
        // Prefer the path's own last component so a missing file
        // reaches read_input's error; canonicalize only for '.'/'..'.
        None => {
            let p = match &source {
                Source::Path(p) => p.as_path(),
                Source::Stdin(_) => Path::new("-"),
            };
            p.file_name()
                .map(PathBuf::from)
                .or_else(|| {
                    std::fs::canonicalize(p)
                        .ok()
                        .and_then(|c| c.file_name().map(PathBuf::from))
                })
                .and_then(|n| n.to_str().map(str::to_string))
                .ok_or_else(|| Error::Usage(format!("no file name in {path:?}")))?
        }
    };
    let mut input = read_input(source)?;
    if !input.dir {
        input.files[0].path = name.clone();
    }
    let scope = scope::for_write(c.selection()?).map_err(Error::Usage)?;
    let mut conn = db::open(&ctx.db_path)?;
    artifact::submit(
        &mut conn,
        ctx,
        artifact::SubmitInput {
            name,
            kind,
            format,
            input,
            scope,
        },
    )
}

pub fn edit(
    c: &Ctx,
    id: &str,
    source: Source,
    base: Option<i64>,
    section: Option<String>,
    addresses: &[i64],
) -> Result<artifact::Ref, Error> {
    if id.contains('@') {
        return Err(Error::Usage(
            "edit takes a bare artifact id, not id@revision".into(),
        ));
    }
    let mut input = read_input(source)?;
    let mut conn = db::open(&c.ctx.db_path)?;
    match section {
        Some(q) => {
            if input.dir {
                return Err(Error::Usage(
                    "--section takes a file, not a directory".into(),
                ));
            }
            let bytes = input.files.remove(0).bytes;
            artifact::section_edit(&mut conn, c.ctx, id, &q, &bytes, base, addresses)
        }
        None => artifact::edit(&mut conn, c.ctx, id, input, base, addresses),
    }
}

pub struct ListArgs {
    pub kind: Option<kind::Kind>,
    pub mine: bool,
    pub open: bool,
    pub older_than: Option<String>,
    pub limit: i64,
    pub all_projects: bool,
    pub all_worktrees: bool,
    pub project_root: Option<String>,
}

/// The error for a named artifact id when the database is absent.
fn absent_artifact(id: &str) -> Error {
    Error::NotFound(format!("no artifact {id}"))
}

pub fn list(c: &Ctx, a: ListArgs) -> Result<Vec<artifact::ListRow>, Error> {
    let ctx = c.ctx;
    let older_than_secs = a
        .older_than
        .as_deref()
        .map(artifact::parse_duration)
        .transpose()?;
    let (session, author) = match (&ctx.session_explicit, a.mine) {
        (Some(s), true) => (Some(s.clone()), None),
        (None, true) => match &ctx.session {
            Some(s) => (Some(s.clone()), None),
            None => (None, Some(ctx.author.clone())),
        },
        (explicit, false) => (explicit.clone(), None),
    };
    let filter = artifact::ListFilter {
        id: None,
        kind: a.kind,
        session,
        author,
        open: a.open,
        older_than_secs,
        limit: a.limit,
        scope: scope::ScopeFilter::build(
            &c.selection()?,
            a.all_projects,
            a.all_worktrees,
            a.project_root.as_deref(),
            &c.cwd,
        ),
    };
    let conn = match db::open_read(&ctx.db_path)? {
        Some(conn) => conn,
        None => return Ok(Vec::new()),
    };
    artifact::list(&conn, &filter)
}

pub fn delete(c: &Ctx, ids: &[String], yes: bool) -> Result<Vec<String>, Error> {
    if !yes {
        return Err(Error::Usage(
            "delete is permanent: pass --yes to confirm".into(),
        ));
    }
    if let Some(id) = ids.iter().find(|i| i.contains('@')) {
        return Err(Error::Usage(format!(
            "delete takes bare artifact ids, not {id:?}"
        )));
    }
    let mut conn = db::open(&c.ctx.db_path)?;
    artifact::delete(&mut conn, ids)
}

pub fn outline(c: &Ctx, target: &str) -> Result<sections::Outline, Error> {
    let (id, rev) = artifact::parse_target(target)?;
    let conn = match db::open_read(&c.ctx.db_path)? {
        Some(conn) => conn,
        None => return Err(absent_artifact(&id)),
    };
    let text = artifact::markdown_text(&conn, &id, rev)?;
    Ok(sections::outline(&text))
}

pub fn embeds(c: &Ctx, target: &str) -> Result<embeds::EmbedList, Error> {
    let (id, rev) = artifact::parse_target(target)?;
    let conn = match db::open_read(&c.ctx.db_path)? {
        Some(conn) => conn,
        None => return Err(absent_artifact(&id)),
    };
    let text = artifact::markdown_text(&conn, &id, rev)?;
    Ok(embeds::EmbedList {
        embeds: embeds::resolve(&conn, &text)?,
    })
}

/// What `get` produced: bytes for the adapter to write to stdout, or the
/// list of files it already wrote under `--out`.
pub enum GetOutput {
    Bytes(Vec<u8>),
    Files(Vec<FileEntry>),
}

pub fn get(
    c: &Ctx,
    target: &str,
    section: Option<String>,
    out: Option<String>,
    render: bool,
) -> Result<GetOutput, Error> {
    let (id, rev) = artifact::parse_target(target)?;
    let conn = match db::open_read(&c.ctx.db_path)? {
        Some(conn) => conn,
        None => return Err(absent_artifact(&id)),
    };
    if render {
        if artifact::kind_of(&conn, &id)? != Some(kind::Kind::Diagram) {
            return Err(Error::Usage("--render is for diagram Artifacts".into()));
        }
        let svg = diagram::render_revision(&conn, &id, rev)?;
        return Ok(GetOutput::Bytes(svg.into_bytes()));
    }
    let (kind, files) = artifact::get_files(&conn, &id, rev)?;
    if matches!(
        kind,
        kind::Kind::Html | kind::Kind::Image | kind::Kind::Audio
    ) {
        if section.is_some() {
            return Err(Error::Usage("--section is for markdown Artifacts".into()));
        }
        let out = out.ok_or_else(|| {
            Error::Usage(format!(
                "{} Artifacts are files: pass --out <dir>",
                kind.as_str()
            ))
        })?;
        return Ok(GetOutput::Files(write_out(Path::new(&out), &files)?));
    }
    if kind == kind::Kind::Diagram {
        if let Some(out) = &out {
            if section.is_some() {
                return Err(Error::Usage("--section is for markdown Artifacts".into()));
            }
            // Only the rendered SVG is written, never the stored
            // source (ADR 0005: the .mmd source is not served).
            let svg = diagram::render_revision(&conn, &id, rev)?;
            let file = artifact::StoredFile {
                path: "diagram.svg".into(),
                media_type: "image/svg+xml".into(),
                size: svg.len() as i64,
                bytes: svg.into_bytes(),
            };
            return Ok(GetOutput::Files(write_out(Path::new(out), &[file])?));
        }
    } else if out.is_some() {
        return Err(Error::Usage(format!(
            "--out is for image, html, diagram and audio Artifacts, not {}",
            kind.as_str()
        )));
    }
    let bytes = match section {
        Some(q) => {
            let text = artifact::markdown_text(&conn, &id, rev)?;
            sections::extract(&text, &q)?.as_bytes().to_vec()
        }
        None => artifact::get(&conn, &id, rev)?,
    };
    Ok(GetOutput::Bytes(bytes))
}

/// Write a Revision's files under `dir` (belay's `write_tree`) and return the
/// file list.
fn write_out(dir: &Path, files: &[artifact::StoredFile]) -> Result<Vec<FileEntry>, Error> {
    belay_cli::write_tree(
        dir,
        files.iter().map(|f| belay_cli::TreeFile {
            path: &f.path,
            bytes: &f.bytes,
        }),
    )?;
    Ok(files
        .iter()
        .map(|f| FileEntry {
            path: f.path.clone(),
            media_type: f.media_type.clone(),
            size: f.size,
        })
        .collect())
}

/// Add a Comment. `body` is already resolved: inline, from `--body-file` or
/// from stdin (belay's `PositionalText`).
pub fn comment_add(
    c: &Ctx,
    target: &str,
    body: &str,
    lines: Option<(i64, i64)>,
    section: Option<String>,
    reply: Option<i64>,
) -> Result<comments::Added, Error> {
    let mut conn = db::open(&c.ctx.db_path)?;
    let locator = comments::Locator { lines, section };
    comments::add(&mut conn, c.ctx, target, body, &locator, reply)
}

/// Resolve (`resolved`) or reopen a Thread.
pub fn comment_set_status(
    c: &Ctx,
    thread_id: i64,
    resolved: bool,
) -> Result<comments::ThreadResult, Error> {
    let status = if resolved { "resolved" } else { "open" };
    let mut conn = db::open(&c.ctx.db_path)?;
    comments::set_status(&mut conn, thread_id, status)
}

pub struct CommentListArgs {
    pub target: Option<String>,
    pub all: bool,
    pub since: Option<i64>,
    pub all_projects: bool,
    pub all_worktrees: bool,
    pub project_root: Option<String>,
}

/// Validate the flags and build the query shared by list and wait.
pub fn comment_query(c: &Ctx, a: CommentListArgs) -> Result<comments::ListQuery, Error> {
    if let Some(t) = &a.target
        && t.contains('@')
    {
        return Err(Error::Usage(
            "comment list takes a bare artifact id, not id@revision".into(),
        ));
    }
    if (a.target.is_some() || c.ctx.session_explicit.is_some())
        && (a.all_projects || a.all_worktrees || a.project_root.is_some())
    {
        return Err(Error::Usage(
            "--all-projects/--all-worktrees/--project-root cannot be combined with an \
             artifact id or --session, which ignore Project scope"
                .into(),
        ));
    }
    Ok(comments::ListQuery {
        artifact: a.target,
        all: a.all,
        since: a.since,
        scope: scope::ScopeFilter::build(
            &c.selection()?,
            a.all_projects,
            a.all_worktrees,
            a.project_root.as_deref(),
            &c.cwd,
        ),
    })
}

pub fn comment_list(c: &Ctx, a: CommentListArgs) -> Result<comments::CommentList, Error> {
    let q = comment_query(c, a)?;
    let conn = match db::open_read(&c.ctx.db_path)? {
        Some(conn) => conn,
        None => {
            if let Some(ref id) = q.artifact {
                return Err(absent_artifact(id));
            }
            return Ok(comments::CommentList {
                threads: vec![],
                highest_comment_id: 0,
            });
        }
    };
    comments::list(&conn, c.ctx, &q)
}

/// Wait until something newer than the query's cursor exists, or `timeout`
/// passes. With `exclude_own` the caller's own Comments do not count (the CLI
/// sets it; the API does not).
///
/// A rusqlite `Connection` is not `Send`, so each check opens its own and
/// drops it before the next await; the future is `Send`.
pub async fn comment_wait(
    c: &Ctx<'_>,
    a: CommentListArgs,
    timeout: std::time::Duration,
    exclude_own: bool,
) -> Result<comments::WaitOutcome, Error> {
    use std::time::{Duration, Instant};
    let q = comment_query(c, a)?;
    // None when the timeout overflows Instant: wait without a deadline.
    let deadline = Instant::now().checked_add(timeout);
    let poll = Duration::from_millis(comments::WAIT_POLL_MS);
    let baseline = {
        match db::open_read(&c.ctx.db_path)? {
            Some(conn) => comments::wait_baseline(&conn, &q)?,
            None => {
                if let Some(ref id) = q.artifact {
                    return Err(absent_artifact(id));
                }
                q.since.unwrap_or(0)
            }
        }
    };
    loop {
        let current = {
            match db::open_read(&c.ctx.db_path)? {
                Some(conn) => comments::poll_newer(&conn, c.ctx, &q, baseline, exclude_own)?,
                None => {
                    if let Some(ref id) = q.artifact {
                        return Err(absent_artifact(id));
                    }
                    comments::CommentList {
                        threads: vec![],
                        highest_comment_id: 0,
                    }
                }
            }
        };
        if !current.threads.is_empty() {
            return Ok(comments::WaitOutcome::Ready(current));
        }
        let nap = match deadline {
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    return Ok(comments::WaitOutcome::TimedOut(current));
                }
                (d - now).min(poll)
            }
            None => poll,
        };
        tokio::time::sleep(nap).await;
    }
}
