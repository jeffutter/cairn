//! The clap tree and the resolved invocation context.

use std::net::IpAddr;
use std::path::PathBuf;

use belay_cli::{ByteSource, Globals, Parsed, PositionalText, Shell, stated, variable};
use belay_core::{Caller, Specs, ToolInfo};
use clap::{Parser, Subcommand, ValueEnum};

use crate::diagram::Format;
use crate::kind::Kind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Role {
    Agent,
    Reviewer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Agent => "agent",
            Role::Reviewer => "reviewer",
        }
    }
}

/// What belay needs to know about this tool.
pub const TOOL: ToolInfo = ToolInfo {
    name: "cairn",
    env_prefix: "CAIRN",
    human_role: Some("reviewer"),
    version: env!("CARGO_PKG_VERSION"),
};

// belay declares the shared flags (--db --json --text --role --author
// --session) and has no way to add more, so `project` sits beside them in `Cli`.
belay_cli::global_args!("CAIRN", human = "reviewer");

// cairn's own flags that also read an environment variable. Named once here so
// the lookup (`stated`) and the help text (`variable`) cannot drift apart.
belay_cli::env_flag!(Port, "port", "PORT");
belay_cli::env_flag!(ContentPort, "content-port", "CONTENT_PORT");
belay_cli::env_flag!(Bind, "bind", "BIND");
belay_cli::env_flag!(AdvertiseHost, "advertise-host", "ADVERTISE_HOST");
belay_cli::env_flag!(ReviewerName, "reviewer-name", "REVIEWER");
belay_cli::env_flag!(Url, "url", "URL");
belay_cli::env_flag!(Project, "project", "PROJECT");

/// Defaults for the flags whose value can come from the environment, kept beside
/// the lookups that apply them so help text and code cite one value.
pub const DEFAULT_UI_PORT: u16 = 7878;
pub const DEFAULT_BIND: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
pub const DEFAULT_REVIEWER: &str = "reviewer";

impl Parsed for Cli {
    fn globals(&self) -> Globals {
        self.global.values()
    }
}

#[derive(Debug, Parser)]
#[command(name = "cairn", version, about = "Review Artifacts with agents")]
pub struct Cli {
    #[command(flatten)]
    pub global: GlobalArgs,

    #[arg(
        long,
        global = true,
        value_name = "PROJECT",
        help = format!(
            "Project root path or name, or `none` for no Project (default: detected from the cwd; `{}`, where empty means unset)",
            variable::<Project>(&TOOL)
        )
    )]
    pub project: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

impl Cli {
    /// The help that stands in for a call that named nothing to do, or `None`
    /// when it named a command.
    pub fn unnamed_help(&self) -> Option<clap::Command> {
        let cmd = match &self.command {
            None => <Self as clap::CommandFactory>::command(),
            Some(Command::Comment { action: None }) => {
                let mut root = <Self as clap::CommandFactory>::command();
                root.build();
                root.find_subcommand("comment")
                    .expect("cairn has a comment group")
                    .clone()
                    .bin_name(format!("{} comment", TOOL.name))
            }
            Some(_) => return None,
        };
        Some(belay_cli::usage_in_typed_order(cmd))
    }
}

belay_cli::text_name!(
    Body,
    "body",
    "BODY",
    "Comment text, or `-` for stdin",
    crate::limits::MAX_COMMENT_BYTES
);

#[derive(Debug, Subcommand, Specs)]
pub enum Command {
    /// Serve the web UI and the untrusted-content port (loopback unless --bind)
    #[belay(local, hidden_from_skill)]
    Serve {
        #[arg(
            long,
            value_name = "PORT",
            help = format!(
                "UI port; 0 picks a free port (default {DEFAULT_UI_PORT}; `{}`)",
                variable::<Port>(&TOOL)
            )
        )]
        port: Option<u16>,
        #[arg(
            long,
            value_name = "PORT",
            help = format!(
                "Untrusted-content port; 0 picks a free port (default: the UI port + 1, or a free port when --port is 0; `{}`)",
                variable::<ContentPort>(&TOOL)
            )
        )]
        content_port: Option<u16>,
        #[arg(
            long,
            value_name = "IP",
            help = format!(
                "Address to listen on; 0.0.0.0 exposes the UI to the network, and then anyone who can reach the ports can read and comment (default 127.0.0.1; `{}`)",
                variable::<Bind>(&TOOL)
            )
        )]
        bind: Option<IpAddr>,
        #[arg(
            long,
            value_name = "HOST",
            help = format!(
                "Host name to put in the URLs the server reports, for browsers on other machines; needs a non-loopback --bind (`{}`)",
                variable::<AdvertiseHost>(&TOOL)
            )
        )]
        advertise_host: Option<String>,
        #[arg(
            long,
            value_name = "NAME",
            help = format!(
                "Author name the UI posts under (always with role reviewer; default {DEFAULT_REVIEWER}; `{}`)",
                variable::<ReviewerName>(&TOOL)
            )
        )]
        reviewer_name: Option<String>,
    },
    /// Store a new Artifact and print its ref
    #[belay(writes, needs_dir)]
    Submit {
        #[command(flatten)]
        path: ByteSource,
        /// Artifact Kind (inferred from the extension; required for stdin)
        #[arg(long, value_enum)]
        kind: Option<Kind>,
        /// Artifact name (default: the file name; required for stdin)
        #[arg(long)]
        name: Option<String>,
        /// Diagram format (`.mmd` implies mermaid; required for svg and stdin)
        #[arg(long, value_enum)]
        format: Option<Format>,
    },
    /// Replace an Artifact's content with a new Revision and print its ref
    #[belay(writes)]
    Edit {
        /// Artifact id (no `@revision`)
        id: String,
        #[command(flatten)]
        path: ByteSource,
        /// Refuse unless this is still the latest Revision (exit 5)
        #[arg(long)]
        base: Option<i64>,
        /// Replace only this markdown Section ("A > B"); the file must start with its heading
        #[arg(long)]
        section: Option<String>,
        /// Reply "addressed in `<ref>`" in these Threads (root comment ids, comma-separated); they stay open
        #[arg(long, value_delimiter = ',', value_name = "COMMENT_IDS")]
        addresses: Vec<i64>,
    },
    /// Print an Artifact's content: `abc123` or `abc123@2`
    #[belay(reads)]
    Get {
        /// `abc123` or `abc123@2`; defaults to the latest Revision
        target: String,
        /// Print only this markdown Section ("A > B", children included)
        #[arg(long)]
        section: Option<String>,
        /// Directory to write an image, html or audio Artifact's files into, or a diagram's rendered diagram.svg
        #[arg(long)]
        out: Option<String>,
        /// Print a diagram Artifact as SVG (mermaid is rendered; svg is printed as stored)
        #[arg(long, conflicts_with_all = ["out", "section"])]
        render: bool,
    },
    /// Print the web UI URL of an Artifact (`abc123` or `abc123@2`), on the running server if there is one
    #[belay(reads)]
    View {
        /// `abc123` or `abc123@2`
        target: String,
        #[arg(
            long,
            value_name = "URL",
            help = format!(
                "UI base URL (default: the running server's, else http://127.0.0.1:<port>; `{}`)",
                variable::<Url>(&TOOL)
            )
        )]
        url: Option<String>,
    },
    /// Ask the running `cairn serve` for its URL and ports (exit 3 if none is running)
    #[belay(reads)]
    Status,
    /// Report the setup this call resolved: role, format, database, scope, server
    #[belay(reads, needs_dir)]
    Doctor,
    /// List a markdown Artifact's headings with their paths and sizes
    #[belay(reads)]
    Outline {
        /// `abc123` or `abc123@2`; defaults to the latest Revision
        target: String,
    },
    /// List a markdown Artifact's `cairn:` embeds, resolved now, with line and alt text
    #[belay(reads)]
    Embeds {
        /// `abc123` or `abc123@2`; defaults to the latest Revision
        target: String,
    },
    /// List Artifacts, newest activity first
    #[belay(reads, needs_dir)]
    List {
        /// Only this Kind
        #[arg(long, value_enum)]
        kind: Option<Kind>,
        /// Only Artifacts created by the caller (its Session if it has one, else its author)
        #[arg(long)]
        mine: bool,
        /// Only Artifacts with open Threads
        #[arg(long)]
        open: bool,
        /// Only Artifacts last updated longer ago than this: 30d, 12h, 90m, 45s, 2w
        #[arg(long, value_name = "DURATION")]
        older_than: Option<String>,
        /// Maximum rows
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(i64).range(1..))]
        limit: i64,
        /// Show Artifacts of every Project
        #[arg(long, conflicts_with = "project_root")]
        all_projects: bool,
        /// Also show Artifacts of every linked worktree of the Project
        #[arg(long)]
        all_worktrees: bool,
        /// Only the Project with this root path (narrows a name shared by several)
        #[arg(long, value_name = "PATH")]
        project_root: Option<String>,
    },
    /// Comments and Threads
    #[belay(local, hidden_from_skill)]
    Comment {
        #[command(subcommand)]
        action: Option<CommentAction>,
    },
    /// Print SKILL.md for agents to stdout (--check `<PATH>`: exit 1 if an installed copy is stale)
    #[belay(local, hidden_from_skill)]
    Skill {
        /// Compare this installed copy with the current output; exit 0 if current, 1 if stale
        #[arg(long, value_name = "PATH")]
        check: Option<String>,
    },
    /// Print shell completions for cairn to stdout
    #[belay(local, hidden_from_skill)]
    Completions {
        /// The shell to complete for
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Delete Artifacts with all their Revisions
    #[belay(writes)]
    Delete {
        /// Artifact ids
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
        /// Confirm the deletion (there is no prompt)
        #[arg(long)]
        yes: bool,
    },
}

/// `a-b` or a single line `a`, 1-based and inclusive.
pub(crate) fn parse_lines(s: &str) -> Result<(i64, i64), String> {
    let bad = || format!("bad line range {s:?}: use a-b or a single line number");
    let num = |t: &str| t.parse::<i64>().ok().filter(|n| *n >= 1).ok_or_else(bad);
    match s.split_once('-') {
        Some((a, b)) => {
            let (a, b) = (num(a)?, num(b)?);
            if b < a {
                return Err(bad());
            }
            Ok((a, b))
        }
        None => num(s).map(|n| (n, n)),
    }
}

#[derive(Debug, Subcommand, Specs)]
pub enum CommentAction {
    /// Add a Comment (a new Thread, or a reply with --reply)
    #[belay(writes)]
    Add {
        /// `abc123` or `abc123@2`; defaults to the latest Revision
        target: String,
        #[command(flatten)]
        body: PositionalText<Body>,
        /// Anchor to a line range of a text Artifact (`a-b` or `a`); the quote is stored
        #[arg(long, value_parser = parse_lines, conflicts_with = "reply")]
        lines: Option<(i64, i64)>,
        /// Anchor to a markdown Section ("A > B"), resolved against the Comment's own Revision
        #[arg(long, conflicts_with = "reply")]
        section: Option<String>,
        /// Reply in the Thread of this root Comment id
        #[arg(long, value_name = "COMMENT_ID")]
        reply: Option<i64>,
    },
    /// Resolve a Thread
    #[belay(writes)]
    Resolve {
        /// Root Comment id of the Thread
        thread_id: i64,
    },
    /// Reopen a resolved Thread
    #[belay(writes)]
    Reopen {
        /// Root Comment id of the Thread
        thread_id: i64,
    },
    /// List Threads (open ones by default, on any Revision, stale included)
    #[belay(reads, needs_dir)]
    List {
        /// Only this Artifact (no `@revision`); ignores the Session scope
        target: Option<String>,
        /// Include resolved Threads
        #[arg(long)]
        all: bool,
        /// Only Threads holding a Comment newer than this id, with all their
        /// replies; the open/--all rule still applies
        #[arg(long, value_name = "COMMENT_ID")]
        since: Option<i64>,
        /// Block until something newer than --since (default: the highest
        /// Comment id now) exists; exit 7 on timeout
        #[arg(long)]
        wait: bool,
        /// Seconds to wait before giving up
        #[arg(long, default_value_t = 60, requires = "wait", value_name = "SECS")]
        timeout: u64,
        /// Show Artifacts of every Project
        #[arg(long, conflicts_with = "project_root")]
        all_projects: bool,
        /// Also show Artifacts of every linked worktree of the Project
        #[arg(long)]
        all_worktrees: bool,
        /// Only the Project with this root path (narrows a name shared by several)
        #[arg(long, value_name = "PATH")]
        project_root: Option<String>,
    },
}

/// Global flags after env fallbacks and defaults.
#[derive(Debug, PartialEq, Eq)]
pub struct Context {
    pub role: Role,
    pub author: String,
    pub session: Option<String>,
    /// The session given by `--session` or `CAIRN_SESSION`, without the
    /// `CLAUDE_CODE_SESSION_ID` fallback. `list --session` filters on this,
    /// so running inside Claude Code does not filter by default.
    pub session_explicit: Option<String>,
    pub db_path: PathBuf,
    pub project: Option<String>,
}

impl Cli {
    /// Build the `Context` from belay's resolved caller and flags.
    pub fn resolve(
        self,
        caller: &Caller,
        globals: &Globals,
        env: &belay_core::Env,
    ) -> Result<(Context, Command), crate::error::Error> {
        let role = match caller.role {
            belay_core::Role::Agent => Role::Agent,
            belay_core::Role::Human => Role::Reviewer,
        };
        // `--db`, then CAIRN_DB, then the data directory; empty counts as unset.
        let db_path = belay_sqlite::resolve_path(&TOOL, globals.db.as_deref(), env)?;
        // The flag wins; an empty CAIRN_PROJECT is unset (`Env::get` skips
        // empty values), and an empty `--project` is a usage error.
        let project = match self.project {
            Some(p) if p.is_empty() => {
                return Err(crate::error::Error::Usage(
                    "--project must not be empty; use `--project none` for no Project".into(),
                ));
            }
            given => stated::<Project, String>(given, &TOOL, env)?,
        };
        let ctx = Context {
            role,
            author: caller.author.clone(),
            session: caller.session.clone(),
            session_explicit: caller
                .session_explicit
                .then(|| caller.session.clone())
                .flatten(),
            db_path,
            project,
        };
        // `main` answers a nameless call before resolving, so this is
        // unreachable from the binary; a plain usage message rather than the
        // help (which never belongs in an error body).
        let Some(command) = self.command else {
            return Err(crate::error::Error::Usage("no command given".into()));
        };
        Ok((ctx, command))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Map a hand-built `Caller` through cairn's own `Context` construction.
    ///
    /// The caller is given, not resolved: belay owns identity resolution
    /// (`belay-core/src/identity.rs:132`), so these tests only check what cairn
    /// does with the answer.
    #[allow(
        clippy::disallowed_methods,
        reason = "tests parse a fixed argv, not the process one"
    )]
    fn mapped(caller: &Caller) -> Context {
        let env = belay_core::Env::default();
        let root = Cli::try_parse_from(["cairn", "--db", "/d", "get", "x"]).unwrap();
        let globals = root.globals();
        root.resolve(caller, &globals, &env).unwrap().0
    }

    #[test]
    fn missing_home_and_xdg_is_a_storage_error() {
        let env = belay_core::Env::default();
        let args = ["cairn", "get", "x"].map(Into::into).to_vec();
        let (bc, root) = belay_cli::Cli::parse::<Cli>(&TOOL, args, env.clone()).unwrap();
        let err = root
            .resolve(bc.caller().unwrap(), bc.globals(), &env)
            .unwrap_err();
        assert_eq!(err.code(), "storage");
        assert_eq!(err.exit_code(), 8);
    }

    // Which side is acting, and whether the session was named for this tool, are
    // decided by belay: `author_and_session_prefer_the_flag_then_the_variable`
    // (belay-core/tests/contract.rs:258) and
    // `the_claude_session_is_used_only_with_the_fallback` (contract.rs:282).
    // What is cairn's own is the mapping into `Context` below.
    #[test]
    fn context_maps_the_resolved_caller() {
        let mut caller = Caller {
            role: belay_core::Role::Human,
            role_label: "reviewer",
            role_reason: belay_core::RoleReason::Default,
            author: "bot".into(),
            session: Some("s1".into()),
            session_explicit: true,
        };
        let ctx = mapped(&caller);
        assert_eq!(ctx.role, Role::Reviewer);
        assert_eq!(ctx.author, "bot");
        assert_eq!(ctx.session.as_deref(), Some("s1"));
        assert_eq!(ctx.session_explicit.as_deref(), Some("s1"));

        // A session that came from the fallback stays out of
        // `session_explicit`, which is what keeps `list` from filtering by it.
        caller.session_explicit = false;
        let ctx = mapped(&caller);
        assert_eq!(ctx.session.as_deref(), Some("s1"));
        assert_eq!(ctx.session_explicit, None);
    }

    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "tests parse a fixed argv, not the process one"
    )]
    fn wait_flags_parse() {
        let c =
            Cli::try_parse_from(["cairn", "comment", "list", "--wait", "--timeout", "5"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Comment {
                action: Some(CommentAction::List {
                    wait: true,
                    timeout: 5,
                    ..
                }),
            })
        ));
        assert!(Cli::try_parse_from(["cairn", "comment", "list", "--timeout", "5"]).is_err());
    }

    #[test]
    #[allow(
        clippy::disallowed_methods,
        reason = "tests parse a fixed argv, not the process one"
    )]
    fn addresses_splits_on_commas() {
        let c = Cli::try_parse_from(["cairn", "edit", "x", "-", "--addresses", "12,14"]).unwrap();
        assert!(matches!(
            c.command,
            Some(Command::Edit { addresses, .. }) if addresses == vec![12, 14]
        ));
    }

    fn runnable(cmd: &clap::Command, prefix: &[String], out: &mut Vec<Vec<String>>) {
        for sub in cmd.get_subcommands().filter(|s| s.get_name() != "help") {
            let mut path = prefix.to_vec();
            path.push(sub.get_name().to_string());
            if sub.has_subcommands() {
                // A group whose subcommand is optional runs by itself (it prints
                // the group help), so its own path is a spec record too.
                if !sub.is_subcommand_required_set() {
                    out.push(path.clone());
                }
                runnable(sub, &path, out);
            } else {
                out.push(path);
            }
        }
    }

    #[test]
    fn specs_match_the_clap_tree() {
        use clap::CommandFactory;
        let mut want = Vec::new();
        runnable(&Cli::command(), &[], &mut want);
        want.sort();
        let specs = Command::specs();
        let mut got: Vec<Vec<String>> = specs
            .iter()
            .map(|s| s.path.iter().map(|n| n.to_string()).collect())
            .collect();
        got.sort();
        assert_eq!(got, want);
        // The bare `comment` group is now a record of its own: it runs by itself
        // printing the group help, and stays out of SKILL.md.
        let comment = specs
            .iter()
            .find(|s| s.path.join(" ") == "comment")
            .expect("the comment group has a record");
        assert!(comment.local && !comment.in_skill, "comment group");
    }

    #[test]
    fn specs_pin_the_flags() {
        let specs = Command::specs();
        let find = |p: &str| {
            specs
                .iter()
                .find(|s| s.path.join(" ") == p)
                .unwrap_or_else(|| panic!("no spec for {p}"))
        };
        for p in ["serve", "skill"] {
            let s = find(p);
            assert!(s.local && !s.in_skill, "{p}");
        }
        for p in [
            "status",
            "doctor",
            "view",
            "list",
            "get",
            "outline",
            "embeds",
            "comment list",
        ] {
            let s = find(p);
            assert!(!s.writes && !s.local, "{p}");
        }
        for p in [
            "submit",
            "edit",
            "delete",
            "comment add",
            "comment resolve",
            "comment reopen",
        ] {
            assert!(find(p).writes, "{p}");
        }
        let mut dirs: Vec<String> = specs
            .iter()
            .filter(|s| s.needs_dir)
            .map(|s| s.path.join(" "))
            .collect();
        dirs.sort();
        assert_eq!(dirs, ["comment list", "doctor", "list", "submit"]);
    }
}
