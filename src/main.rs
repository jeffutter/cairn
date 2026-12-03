use std::process::ExitCode;

use belay_cli::{args_from_process, env_from_process};
use cairn::cli::{Cli, TOOL};

fn main() -> ExitCode {
    // belay parses argv, settles the format and the caller, and reports usage
    // errors, then writes the result or the error and picks the exit status.
    let env = env_from_process();
    let (bc, root) = match belay_cli::Cli::parse::<Cli>(&TOOL, args_from_process(), env.clone()) {
        Ok(parsed) => parsed,
        Err(status) => return status,
    };
    // A call that named nothing to do is answered here, before the caller is
    // resolved, so it touches no database, no role env and no cwd: belay writes
    // the help to stdout and exits 2.
    if let Some(cmd) = root.unnamed_help() {
        return bc.help_as_usage(cmd);
    }
    // cairn has two roles (agent and reviewer; see `TOOL.human_role`), so belay
    // always resolves a caller: an agent or a person, whichever is running it.
    let caller = bc
        .caller()
        .expect("TOOL.human_role is set, so belay resolves a caller");
    let result = root
        .resolve(caller, bc.globals(), &env)
        .and_then(|(ctx, command)| cairn::run(command, &ctx, &bc));
    bc.finish(result)
}
