use std::process::ExitCode;

use belay_cli::{args_from_process, env_from_process};
use cairn::cli::{Cli, TOOL};
use cairn::error::Error;
use cairn::output::{self, Format};

fn fail(err: &Error, fmt: Format) -> ExitCode {
    eprintln!("{}", output::render_error(fmt, err));
    ExitCode::from(err.exit_code())
}

fn main() -> ExitCode {
    // belay parses argv, settles the format and the caller, and reports usage
    // errors. Commands still run through the old path until they are ported.
    let (bc, root) =
        match belay_cli::Cli::parse::<Cli>(&TOOL, args_from_process(), env_from_process()) {
            Ok(parsed) => parsed,
            Err(status) => return status,
        };
    let fmt = match bc.format().0 {
        belay_core::Format::Json => Format::Json,
        belay_core::Format::Text => Format::Text,
    };
    // A tool with a human role always has a caller.
    let caller = bc.caller().expect("cairn declares a human role");
    let (ctx, command) = root.resolve(caller, bc.globals());
    match cairn::run(command, &ctx, fmt) {
        Ok(code) => ExitCode::from(code),
        Err(e) => fail(&e, fmt),
    }
}
