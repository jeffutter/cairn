pub mod api;
pub mod artifact;
pub mod audio;
pub mod bundle;
pub mod cli;
pub mod comments;
pub mod config;
pub mod control;
pub mod db;
pub mod diagram;
pub mod embeds;
pub mod error;
pub mod ids;
pub mod kind;
pub mod limits;
pub mod logic;
pub mod output;
pub mod scope;
pub mod sections;
pub mod serve;
pub mod skill;
pub mod ui;

use std::io::{Read, Write};

use cli::{Command, CommentAction, Context};
use error::Error;
use logic::GetOutput;
use output::{Deleted, Files, Format, Listing, emit};

/// Read stdin for a submitted path, up to the coarse transport ceiling. The
/// per-file and per-Revision limits are decided in `bundle::prepare`.
fn read_stdin_input() -> Result<Vec<u8>, Error> {
    let mut buf = Vec::new();
    std::io::stdin()
        .take(limits::MAX_AUDIO_INPUT_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| Error::Usage(format!("cannot read -: {e}")))?;
    Ok(buf)
}

fn read_body(body: &str) -> Result<String, Error> {
    if body != "-" {
        return Ok(body.to_string());
    }
    let mut buf = Vec::new();
    std::io::stdin()
        .take(limits::MAX_COMMENT_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| Error::Usage(format!("cannot read stdin: {e}")))?;
    String::from_utf8(buf).map_err(|_| Error::Usage("comment body is not valid UTF-8".into()))
}

fn selection(ctx: &Context) -> scope::Selection {
    scope::select(ctx.project.as_deref(), &cwd())
}

/// An unreadable cwd just means nothing to detect.
fn cwd() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_default()
}

fn write_stdout(bytes: &[u8]) -> Result<u8, Error> {
    let mut out = std::io::stdout().lock();
    out.write_all(bytes)
        .and_then(|_| out.flush())
        .map_err(|e| Error::Unexpected(format!("write failed: {e}")))
        .map(|_| 0)
}

/// Run a command; the Ok value is the exit code (0, or 5 for a wait timeout).
pub fn run(command: Command, ctx: &Context, fmt: Format) -> Result<u8, Error> {
    if let Command::Comment { action } = command {
        return run_comment(action, ctx, fmt);
    }
    if let Command::Serve {
        port,
        content_port,
        bind,
        advertise_host,
        reviewer_name,
    } = command
    {
        let (ui_port, content_port) = serve::resolve_ports(port, content_port)?;
        let options = serve::Options {
            bind,
            ui_port,
            content_port,
            advertise_host,
            reviewer: reviewer_name,
        };
        return serve::serve(&ctx.db_path, options, fmt);
    }
    if let Command::Skill { check } = command {
        return skill::run(check.as_deref());
    }
    if let Command::Status = command {
        let status = control::query(&ctx.db_path)?.ok_or_else(|| {
            Error::NotFound(format!(
                "no cairn server is running for {}",
                ctx.db_path.display()
            ))
        })?;
        emit(fmt, &status);
        return Ok(0);
    }
    let c = logic::Ctx { ctx, cwd: cwd() };
    let mut stdin = read_stdin_input;
    match command {
        Command::View { target, url } => {
            let port = std::env::var("CAIRN_PORT").ok();
            println!(
                "{}",
                logic::view(&c, &target, url.as_deref(), port.as_deref())?
            );
        }
        Command::Submit {
            path,
            kind,
            name,
            format,
        } => emit(
            fmt,
            &logic::submit(&c, &path, kind, name, format, &mut stdin)?,
        ),
        Command::Edit {
            id,
            path,
            base,
            section,
            addresses,
        } => emit(
            fmt,
            &logic::edit(&c, &id, &path, base, section, &addresses, &mut stdin)?,
        ),
        Command::List {
            kind,
            mine,
            open,
            older_than,
            limit,
            all_projects,
            all_worktrees,
            project_root,
        } => {
            let rows = logic::list(
                &c,
                logic::ListArgs {
                    kind,
                    mine,
                    open,
                    older_than,
                    limit,
                    all_projects,
                    all_worktrees,
                    project_root,
                },
            )?;
            emit(fmt, &Listing { artifacts: &rows });
        }
        Command::Delete { ids, yes } => {
            let deleted = logic::delete(&c, &ids, yes)?;
            emit(fmt, &Deleted { deleted });
        }
        Command::Outline { target } => emit(fmt, &logic::outline(&c, &target)?),
        Command::Embeds { target } => emit(fmt, &logic::embeds(&c, &target)?),
        Command::Get {
            target,
            section,
            out,
            render,
        } => match logic::get(&c, &target, section, out, render)? {
            GetOutput::Bytes(bytes) => return write_stdout(&bytes),
            GetOutput::Files(files) => emit(fmt, &Files { files }),
        },
        Command::Comment { .. }
        | Command::Serve { .. }
        | Command::Skill { .. }
        | Command::Status => {
            unreachable!("handled above")
        }
    }
    Ok(0)
}

fn run_comment(action: CommentAction, ctx: &Context, fmt: Format) -> Result<u8, Error> {
    let action_kind = match &action {
        CommentAction::Resolve { .. } => "resolve",
        _ => "",
    };
    match action {
        CommentAction::Add {
            target,
            body,
            lines,
            section,
            reply,
        } => {
            let body = read_body(&body)?;
            let mut conn = db::open(&ctx.db_path)?;
            let locator = comments::Locator { lines, section };
            let r = comments::add(&mut conn, ctx, &target, &body, &locator, reply)?;
            emit(fmt, &r);
        }
        CommentAction::Resolve { thread_id } | CommentAction::Reopen { thread_id } => {
            let status = if matches!(action_kind, "resolve") {
                "resolved"
            } else {
                "open"
            };
            let mut conn = db::open(&ctx.db_path)?;
            let r = comments::set_status(&mut conn, thread_id, status)?;
            emit(fmt, &r);
        }
        CommentAction::List {
            target,
            all,
            since,
            wait,
            timeout,
            all_projects,
            all_worktrees,
            project_root,
        } => {
            if let Some(t) = &target
                && t.contains('@')
            {
                return Err(Error::Usage(
                    "comment list takes a bare artifact id, not id@revision".into(),
                ));
            }
            if (target.is_some() || ctx.session_explicit.is_some())
                && (all_projects || all_worktrees || project_root.is_some())
            {
                return Err(Error::Usage(
                    "--all-projects/--all-worktrees/--project-root cannot be combined with an \
                     artifact id or --session, which ignore Project scope"
                        .into(),
                ));
            }
            let conn = db::open(&ctx.db_path)?;
            let q = comments::ListQuery {
                artifact: target,
                all,
                since,
                scope: scope::ScopeFilter::build(
                    &selection(ctx),
                    all_projects,
                    all_worktrees,
                    project_root.as_deref(),
                    &cwd(),
                ),
            };
            let (r, exit) = if wait {
                match comments::wait(&conn, ctx, &q, std::time::Duration::from_secs(timeout))? {
                    comments::WaitOutcome::Ready(r) => (r, 0),
                    comments::WaitOutcome::TimedOut(r) => (r, error::EXIT_WAIT_TIMEOUT),
                }
            } else {
                (comments::list(&conn, ctx, &q)?, 0)
            };
            emit(fmt, &r);
            return Ok(exit);
        }
    }
    Ok(0)
}
