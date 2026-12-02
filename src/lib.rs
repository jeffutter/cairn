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

use std::io::Read;

use belay_core::{RawText, Reply};
use cli::{Command, CommentAction, Context};
use error::Error;
use logic::GetOutput;
use output::{CommentsResult, Deleted, Files, Listing};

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

/// Run a command and return its result for belay to write. `serve` is the one
/// command that prints before it ends (once its ports are bound), so it gets
/// `bc`.
pub fn run(command: Command, ctx: &Context, bc: &belay_cli::Cli) -> Result<Reply, Error> {
    if let Command::Comment { action } = command {
        return run_comment(action, ctx);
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
        serve::serve(&ctx.db_path, options, bc)?;
        return Ok(Reply::new(RawText::empty()));
    }
    if let Command::Skill { check } = command {
        return Ok(Reply::new(skill::run(check.as_deref())?));
    }
    if let Command::Status = command {
        let status = control::query(&ctx.db_path)?.ok_or_else(|| {
            Error::NotFound(format!(
                "no cairn server is running for {}",
                ctx.db_path.display()
            ))
        })?;
        return Ok(Reply::new(status));
    }
    let c = logic::Ctx { ctx, cwd: cwd() };
    let mut stdin = read_stdin_input;
    Ok(match command {
        Command::View { target, url } => {
            let port = std::env::var("CAIRN_PORT").ok();
            Reply::new(RawText::line(&logic::view(
                &c,
                &target,
                url.as_deref(),
                port.as_deref(),
            )?))
        }
        Command::Submit {
            path,
            kind,
            name,
            format,
        } => Reply::new(logic::submit(&c, &path, kind, name, format, &mut stdin)?),
        Command::Edit {
            id,
            path,
            base,
            section,
            addresses,
        } => Reply::new(logic::edit(
            &c, &id, &path, base, section, &addresses, &mut stdin,
        )?),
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
            let artifacts = logic::list(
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
            Reply::new(Listing { artifacts })
        }
        Command::Delete { ids, yes } => {
            let deleted = logic::delete(&c, &ids, yes)?;
            Reply::new(Deleted { deleted })
        }
        Command::Outline { target } => Reply::new(logic::outline(&c, &target)?),
        Command::Embeds { target } => Reply::new(logic::embeds(&c, &target)?),
        Command::Get {
            target,
            section,
            out,
            render,
        } => match logic::get(&c, &target, section, out, render)? {
            GetOutput::Bytes(bytes) => Reply::new(RawText::done(bytes)),
            GetOutput::Files(files) => Reply::new(Files { files }),
        },
        Command::Comment { .. }
        | Command::Serve { .. }
        | Command::Skill { .. }
        | Command::Status => {
            unreachable!("handled above")
        }
    })
}

fn run_comment(action: CommentAction, ctx: &Context) -> Result<Reply, Error> {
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
            Ok(Reply::new(r))
        }
        CommentAction::Resolve { thread_id } => {
            Ok(Reply::new(logic::comment_set_status(&c, thread_id, true)?))
        }
        CommentAction::Reopen { thread_id } => {
            Ok(Reply::new(logic::comment_set_status(&c, thread_id, false)?))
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
                return Ok(Reply::new(CommentsResult {
                    list: logic::comment_list(&c, args)?,
                    timed_out: false,
                }));
            }
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .map_err(|e| Error::Failure(format!("cannot start runtime: {e}")))?;
            let outcome = runtime.block_on(logic::comment_wait(
                &c,
                args,
                std::time::Duration::from_secs(timeout),
                true,
            ))?;
            let (list, timed_out) = match outcome {
                comments::WaitOutcome::Ready(r) => (r, false),
                comments::WaitOutcome::TimedOut(r) => (r, true),
            };
            Ok(Reply::new(CommentsResult { list, timed_out }))
        }
    }
}
