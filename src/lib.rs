pub mod api;
pub mod artifact;
pub mod audio;
pub mod bundle;
pub mod cli;
pub mod comments;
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

use belay_cli::stated;
use belay_core::{RawText, Reply};
use cli::{Command, CommentAction, Context};
use error::Error;
use logic::GetOutput;
use output::{CommentsResult, Deleted, Files, Listing};

/// An unreadable cwd just means nothing to detect.
fn cwd(bc: &belay_cli::Cli) -> std::path::PathBuf {
    bc.cwd().unwrap_or_default()
}

/// Run a command and return its result for belay to write. `serve` is the one
/// command that prints before it ends (once its ports are bound), so it gets
/// `bc`.
pub fn run(command: Command, ctx: &Context, bc: &belay_cli::Cli) -> Result<Reply, Error> {
    if let Command::Comment {
        action: Some(action),
    } = command
    {
        return run_comment(action, ctx, bc);
    }
    if let Command::Serve {
        port,
        content_port,
        bind,
        advertise_host,
        reviewer_name,
    } = command
    {
        use cli::{AdvertiseHost, Bind, ContentPort, Port, ReviewerName};
        let port = stated::<Port, u16>(port, &cli::TOOL, bc.env())?.unwrap_or(cli::DEFAULT_UI_PORT);
        let content_port = stated::<ContentPort, u16>(content_port, &cli::TOOL, bc.env())?;
        let bind = stated::<Bind, std::net::IpAddr>(bind, &cli::TOOL, bc.env())?
            .unwrap_or(cli::DEFAULT_BIND);
        let advertise_host = stated::<AdvertiseHost, String>(advertise_host, &cli::TOOL, bc.env())?;
        let reviewer_name = stated::<ReviewerName, String>(reviewer_name, &cli::TOOL, bc.env())?
            .unwrap_or_else(|| cli::DEFAULT_REVIEWER.to_string());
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
        return Ok(match check {
            None => Reply::new(skill::skill().generate()?),
            Some(path) => Reply::new(skill::skill().check(std::path::Path::new(&path))?),
        });
    }
    if let Command::Completions { shell } = command {
        use clap::CommandFactory;
        return Ok(Reply::new(belay_cli::Completions::new(
            cli::Cli::command(),
            shell,
            cli::TOOL.name,
        )));
    }
    if let Command::Status = command {
        let status = belay_discovery::query::<control::Status>(&ctx.db_path)?.ok_or_else(|| {
            Error::NotFound(format!(
                "no cairn server is running for {}",
                ctx.db_path.display()
            ))
        })?;
        return Ok(Reply::new(status));
    }
    if let Command::Doctor = command {
        // Needs `bc` for the role reason and the format reason, both settled
        // before dispatch; the pieces go to logic so it never reads the env.
        let caller = bc
            .caller()
            .expect("TOOL.human_role is set, so belay resolves a caller");
        let (format, format_reason) = bc.format();
        return Ok(Reply::new(logic::doctor(
            &logic::Ctx { ctx, cwd: cwd(bc) },
            caller,
            format,
            format_reason,
        )?));
    }
    let c = logic::Ctx { ctx, cwd: cwd(bc) };
    let mut input = belay_cli::Input::stdin();
    Ok(match command {
        Command::View { target, url } => {
            use cli::{Port, Url};
            let url = stated::<Url, String>(url, &cli::TOOL, bc.env())?;
            let port = stated::<Port, u16>(None, &cli::TOOL, bc.env())?
                .filter(|p| *p != 0)
                .unwrap_or(cli::DEFAULT_UI_PORT);
            Reply::new(RawText::line(&logic::view(
                &c,
                &target,
                url.as_deref(),
                port,
            )?))
        }
        Command::Submit {
            path,
            kind,
            name,
            format,
        } => {
            // A `-` with a producer on the pipe costs up to 100 MiB to read, so
            // settle the flags first (CAI-52).
            logic::check_stdin_args(path.is_stdin(), &kind, &name)?;
            let source = path.resolve(&mut input, limits::MAX_AUDIO_INPUT_BYTES)?;
            Reply::new(logic::submit(&c, source, kind, name, format)?)
        }
        Command::Edit {
            id,
            path,
            base,
            section,
            addresses,
        } => {
            let source = path.resolve(&mut input, limits::MAX_AUDIO_INPUT_BYTES)?;
            Reply::new(logic::edit(&c, &id, source, base, section, &addresses)?)
        }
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
        | Command::Completions { .. }
        | Command::Status
        | Command::Doctor => {
            unreachable!("handled above")
        }
    })
}

fn run_comment(action: CommentAction, ctx: &Context, bc: &belay_cli::Cli) -> Result<Reply, Error> {
    let c = logic::Ctx { ctx, cwd: cwd(bc) };
    match action {
        CommentAction::Add {
            target,
            body,
            lines,
            section,
            reply,
        } => {
            let body = body.resolve(&mut belay_cli::Input::stdin())?;
            let r = logic::comment_add(&c, &target, &body, lines, section, reply)?;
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
            let outcome = belay_cli::run_async(logic::comment_wait(
                &c,
                args,
                std::time::Duration::from_secs(timeout),
                true,
            ))??;
            let (list, timed_out) = match outcome {
                comments::WaitOutcome::Ready(r) => (r, false),
                comments::WaitOutcome::TimedOut(r) => (r, true),
            };
            Ok(Reply::new(CommentsResult { list, timed_out }))
        }
    }
}
