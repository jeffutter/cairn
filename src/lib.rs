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

/// Read stdin for a Comment body, capped at `limits::MAX_COMMENT_BYTES`.
fn read_stdin_comment() -> Result<Vec<u8>, Error> {
    let mut buf = Vec::new();
    std::io::stdin()
        .take(limits::MAX_COMMENT_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| Error::Usage(format!("cannot read stdin: {e}")))?;
    Ok(buf)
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
    let c = logic::Ctx { ctx, cwd: cwd() };
    match action {
        CommentAction::Add {
            target,
            body,
            lines,
            section,
            reply,
        } => {
            let mut stdin = read_stdin_comment;
            let r = logic::comment_add(&c, &target, &body, lines, section, reply, &mut stdin)?;
            emit(fmt, &r);
        }
        CommentAction::Resolve { thread_id } => {
            emit(fmt, &logic::comment_set_status(&c, thread_id, true)?)
        }
        CommentAction::Reopen { thread_id } => {
            emit(fmt, &logic::comment_set_status(&c, thread_id, false)?)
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
            let args = logic::CommentListArgs {
                target,
                all,
                since,
                all_projects,
                all_worktrees,
                project_root,
            };
            if !wait {
                emit(fmt, &logic::comment_list(&c, args)?);
                return Ok(0);
            }
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .map_err(|e| Error::Unexpected(format!("cannot start runtime: {e}")))?;
            let outcome = runtime.block_on(logic::comment_wait(
                &c,
                args,
                std::time::Duration::from_secs(timeout),
                true,
            ))?;
            let (r, exit) = match outcome {
                comments::WaitOutcome::Ready(r) => (r, 0),
                comments::WaitOutcome::TimedOut(r) => (r, error::EXIT_WAIT_TIMEOUT),
            };
            emit(fmt, &r);
            return Ok(exit);
        }
    }
    Ok(0)
}
