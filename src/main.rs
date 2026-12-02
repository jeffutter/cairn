use std::process::ExitCode;

use belay_cli::{args_from_process, env_from_process};
use cairn::cli::{Cli, TOOL};

fn main() -> ExitCode {
    // belay parses argv, settles the format and the caller, and reports usage
    // errors, then writes the result or the error and picks the exit status.
    let (bc, root) =
        match belay_cli::Cli::parse::<Cli>(&TOOL, args_from_process(), env_from_process()) {
            Ok(parsed) => parsed,
            Err(status) => return status,
        };
    // A tool with a human role always has a caller.
    let caller = bc.caller().expect("cairn declares a human role");
    let (ctx, command) = root.resolve(caller, bc.globals());
    let result = cairn::run(command, &ctx, &bc);
    bc.finish(result)
}
