//! The typed command results and their renderings. Each result implements
//! belay's `Report` and `Render`; belay chooses the format and writes it
//! (`belay_cli::Cli::emit` / `finish`), so no command formats anything itself.
//!
//! JSON is the serialized core type (the same shapes the API returns). Text is
//! a short human rendering, defined next to the type.

use belay_core::{Render, Report, Status as Outcome, Style, Warning};
use serde::Serialize;

use crate::artifact::{ListRow, Ref};
use crate::comments::{Added, CommentList, ThreadResult};
use crate::control::Status;
use crate::embeds::EmbedList;
use crate::sections::Outline;

/// Implements `Report` (always done, no warnings) for results that need
/// nothing else.
macro_rules! plain_report {
    ($($ty:ty),+ $(,)?) => {$(
        impl Report for $ty {
            fn status(&self) -> Outcome {
                Outcome::Done
            }

            fn warnings(&self) -> &[Warning] {
                &[]
            }
        }
    )+};
}

plain_report!(
    Ref,
    Deleted,
    Listing,
    Files,
    ServeStarted,
    Outline,
    EmbedList,
    Added,
    ThreadResult,
    Status,
);

/// `comment list`, and how it ended: a `--wait` that timed out with nothing new
/// still prints the list, but exits 7. JSON and text are the list's own.
pub struct CommentsResult {
    pub list: CommentList,
    pub timed_out: bool,
}

impl Report for CommentsResult {
    fn status(&self) -> Outcome {
        if self.timed_out {
            Outcome::TimedOut
        } else {
            Outcome::Done
        }
    }

    fn warnings(&self) -> &[Warning] {
        &[]
    }
}

impl Render for CommentsResult {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(&self.list)
    }

    fn text(&self, _: &Style) -> String {
        comment_table(&self.list)
    }
}

/// `delete` result.
#[derive(Serialize)]
pub struct Deleted {
    pub deleted: Vec<String>,
}

/// `list` result.
#[derive(Serialize)]
pub struct Listing {
    pub artifacts: Vec<ListRow>,
}

/// One file written by `get --out`.
#[derive(Serialize)]
pub struct FileEntry {
    pub path: String,
    pub media_type: String,
    pub size: i64,
}

/// `get --out` result.
#[derive(Serialize)]
pub struct Files {
    pub files: Vec<FileEntry>,
}

/// What `serve` prints once both ports are bound.
#[derive(Serialize)]
pub struct ServeStarted {
    pub ui: String,
    pub content: String,
    pub reviewer: String,
}

impl Render for Ref {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        format!("{self}\n")
    }
}

impl Render for Deleted {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        format!("deleted {}\n", self.deleted.join(" "))
    }
}

impl Render for Listing {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        list_table(&self.artifacts)
    }
}

impl Render for Outline {
    /// One line per heading, indented by level: the full path (what `--section`
    /// takes), then its size in bytes.
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        let mut out = String::new();
        for e in &self.sections {
            let indent = "  ".repeat(usize::from(e.level.saturating_sub(1)));
            out.push_str(&format!("{indent}{}  ({} bytes)\n", e.path, e.bytes));
        }
        out
    }
}

impl Render for EmbedList {
    /// One line per embed: `L<line> cairn:<id>[@N] <kind>[/<format>]`, then
    /// `-> @<rev>` for an unpinned reference or `dangling`.
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        let mut out = String::new();
        for e in &self.embeds {
            out.push_str(&format!("L{} cairn:{}", e.line, e.target_id));
            if e.pinned
                && let Some(n) = e.target_revision
            {
                out.push_str(&format!("@{n}"));
            }
            if let Some(k) = &e.kind {
                out.push_str(&format!(" {k}"));
                if let Some(f) = &e.format {
                    out.push_str(&format!("/{f}"));
                }
            }
            match (e.pinned, e.target_revision) {
                (_, None) => out.push_str(" dangling"),
                (false, Some(n)) => out.push_str(&format!(" -> @{n}")),
                (true, Some(_)) => {}
            }
            out.push('\n');
        }
        out
    }
}

impl Render for Added {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        let at = format!("{}@{}", self.artifact_id, self.revision);
        let mut out = if self.id == self.thread_id {
            format!("#{} {at}", self.id)
        } else {
            format!("#{} reply in #{} {at}", self.id, self.thread_id)
        };
        if self.stale {
            out.push_str(&format!(" (stale, latest is @{})", self.latest_revision));
        }
        out.push_str(&format!(
            "\nhighest_comment_id {}\n",
            self.highest_comment_id
        ));
        out
    }
}

impl Render for ThreadResult {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        let t = &self.thread;
        format!("#{} {}@{} {}\n", t.id, t.artifact_id, t.revision, t.status)
    }
}

impl Render for Files {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        self.files
            .iter()
            .map(|f| format!("{}  {}  {} bytes\n", f.path, f.media_type, f.size))
            .collect()
    }
}

impl Render for ServeStarted {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        format!(
            "ui       {}\ncontent  {}\nreviewer {}\n",
            self.ui, self.content, self.reviewer
        )
    }
}

impl Render for Status {
    fn json(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }

    fn text(&self, _: &Style) -> String {
        format!("ui       {}\ncontent  {}\n", self.ui, self.content)
    }
}

fn list_table(rows: &[ListRow]) -> String {
    let header = [
        "ID", "KIND", "NAME", "REV", "OPEN", "AUTHOR", "BYTES", "UPDATED", "PROJECT", "WORKTREE",
    ];
    let mut table: Vec<Vec<String>> = vec![header.iter().map(|s| s.to_string()).collect()];
    for r in rows {
        table.push(vec![
            r.id.clone(),
            r.kind.clone(),
            r.name.clone(),
            r.latest_revision.to_string(),
            r.open_threads.to_string(),
            r.author.clone(),
            r.bytes.to_string(),
            r.updated_at.clone(),
            r.project.clone().unwrap_or_else(|| "-".into()),
            r.worktree.clone().unwrap_or_else(|| "-".into()),
        ]);
    }
    let widths: Vec<usize> = (0..header.len())
        .map(|c| {
            table
                .iter()
                .map(|row| row[c].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = String::new();
    for row in &table {
        let line: Vec<String> = row
            .iter()
            .zip(&widths)
            .map(|(cell, w)| format!("{cell:<w$}"))
            .collect();
        out.push_str(line.join("  ").trim_end());
        out.push('\n');
    }
    out
}

fn comment_table(r: &CommentList) -> String {
    let mut out = format!("highest_comment_id {}\n", r.highest_comment_id);
    for t in &r.threads {
        let loc = match (
            &t.locator.section_path,
            t.locator.line_start,
            t.locator.line_end,
        ) {
            (Some(p), _, _) => p.clone(),
            (None, Some(a), Some(b)) if a == b => format!("L{a}"),
            (None, Some(a), Some(b)) => format!("L{a}-{b}"),
            _ => "-".into(),
        };
        out.push_str(&format!(
            "#{} {}@{}{} {} {} {} [{}]: {}\n",
            t.id,
            t.artifact_id,
            t.revision,
            if t.stale { " (stale)" } else { "" },
            t.status,
            t.author,
            loc,
            t.role,
            t.body.lines().next().unwrap_or("")
        ));
        for rep in &t.replies {
            out.push_str(&format!(
                "    #{} {} [{}]: {}\n",
                rep.id,
                rep.author,
                rep.role,
                rep.body.lines().next().unwrap_or("")
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sections::OutlineEntry;

    const STYLE: Style = Style { color: false };

    #[test]
    fn ref_text_is_the_bare_ref() {
        let r = Ref {
            id: "4hk8zc4q".into(),
            revision: 1,
        };
        assert_eq!(r.text(&STYLE), "4hk8zc4q@1\n");
    }

    #[test]
    fn deleted_and_files_text() {
        let del = Deleted {
            deleted: vec!["a".into(), "b".into()],
        };
        assert_eq!(del.text(&STYLE), "deleted a b\n");
        let files = Files {
            files: vec![FileEntry {
                path: "css/a.css".into(),
                media_type: "text/css".into(),
                size: 12,
            }],
        };
        assert_eq!(files.text(&STYLE), "css/a.css  text/css  12 bytes\n");
    }

    #[test]
    fn outline_text_is_an_indented_tree() {
        let o = Outline {
            sections: vec![
                OutlineEntry {
                    path: "A".into(),
                    level: 1,
                    line: 1,
                    bytes: 100,
                },
                OutlineEntry {
                    path: "A > B".into(),
                    level: 2,
                    line: 2,
                    bytes: 40,
                },
                OutlineEntry {
                    path: "A > B > C".into(),
                    level: 3,
                    line: 3,
                    bytes: 10,
                },
            ],
        };
        assert_eq!(
            o.text(&STYLE),
            "A  (100 bytes)\n  A > B  (40 bytes)\n    A > B > C  (10 bytes)\n"
        );
    }

    #[test]
    fn serve_started_text_has_three_lines() {
        let s = ServeStarted {
            ui: "http://127.0.0.1:1".into(),
            content: "http://127.0.0.1:2".into(),
            reviewer: "me".into(),
        };
        assert_eq!(s.text(&STYLE).lines().count(), 3);
    }
}
