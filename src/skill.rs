//! `cairn skill`: one complete SKILL.md on stdout, built by `belay-skill`.
//! Hand-written prose under `skill/` is embedded in the binary; the command
//! reference is read from the clap tree and the command records at runtime, so
//! it cannot drift from the CLI. Nothing is written to disk (docs/skill.md).

use belay_core::Specs as _;
use belay_skill::Skill;
use clap::CommandFactory;

use crate::cli::{Cli, Command, TOOL};

const DESCRIPTION: &str = "Submit documents, diagrams, images and html pages to cairn for human review, \
and read and answer the reviewer's Comments. Use when you want a human to review \
or comment on something you produced.";

/// The agent skill of this tool.
pub fn skill() -> Skill<'static> {
    Skill {
        tool: &TOOL,
        description: DESCRIPTION,
        template: include_str!("../skill/template.md"),
        slots: &[
            ("purpose", include_str!("../skill/purpose.md")),
            ("workflow", include_str!("../skill/workflow.md")),
            ("kinds", include_str!("../skill/kinds.md")),
            ("embeds", include_str!("../skill/embeds.md")),
            ("sections", include_str!("../skill/sections.md")),
            ("serve", include_str!("../skill/serve.md")),
        ],
        command: Cli::command(),
        specs: Command::specs(),
        advice: &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use belay_core::Report as _;
    use clap::Command as ClapCommand;
    use std::path::Path;

    fn text() -> String {
        skill().generate().expect("skill generates").0
    }

    fn walk_all<'a>(cmd: &'a ClapCommand, f: &mut dyn FnMut(&'a ClapCommand)) {
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            f(sub);
            walk_all(sub, f);
        }
    }

    #[test]
    fn prose_command_lines_parse_with_the_clap_tree() {
        belay_skill::testing::assert_prose_parses(&skill());
    }

    #[test]
    fn every_visible_command_and_argument_has_help() {
        let root = Cli::command();
        let mut check = |cmd: &ClapCommand| {
            assert!(
                cmd.get_about().is_some(),
                "command {} has no help",
                cmd.get_name()
            );
            for arg in cmd
                .get_arguments()
                .filter(|a| !a.is_hide_set() && !matches!(a.get_id().as_str(), "help" | "version"))
            {
                assert!(
                    arg.get_help().is_some(),
                    "{} {}: no help",
                    cmd.get_name(),
                    arg.get_id()
                );
            }
        };
        check(&root);
        walk_all(&root, &mut check);
    }

    #[test]
    fn serve_and_skill_are_omitted() {
        let text = text();
        assert!(!text.contains("### `cairn serve"));
        assert!(!text.contains("### `cairn skill"));
        assert!(text.contains("### `cairn submit"));
    }

    #[test]
    fn check_exits_0_when_current_and_1_when_stale_or_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        let exit = |p: &Path| skill().check(p).unwrap().status().exit();
        std::fs::write(&path, text()).unwrap();
        assert_eq!(exit(&path), 0);
        std::fs::write(&path, format!("{}x", text())).unwrap();
        assert_eq!(exit(&path), 1);
        assert_eq!(exit(&dir.path().join("nope.md")), 1);
    }

    #[test]
    fn full_output_snapshot() {
        insta::assert_snapshot!(text());
    }
}
