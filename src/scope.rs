//! Project and Worktree scoping: which git Project (and linked Worktree) an
//! Artifact belongs to, and which Artifacts a read shows by default.
//!
//! Detection is `belay_git::detect`: no repo or a bare repo is "no scope", but
//! git that cannot run is an error, because the scope is then unknown.

use std::path::Path;

use rusqlite::types::Value;

/// Where an Artifact was created. `root` is the Project's main checkout;
/// `worktree` is set only inside a linked worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub name: String,
    pub root: String,
    pub worktree: Option<String>,
}

/// What `--project` (or the cwd) selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// No scope at all: not in a repo, or detection disabled.
    None,
    /// A full scope: detected from the cwd or built from a root path.
    Scope(Scope),
    /// A bare name: a read filter that cannot say where to store anything.
    Name(String),
}

fn last_segment(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

/// The Scope of `cwd`, or `None` when it has no root checkout (see
/// `belay_git::detect`; paths come back canonical).
fn detect(cwd: &Path) -> Result<Option<Scope>, belay_git::Error> {
    let path = |p: &Path| p.to_string_lossy().into_owned();
    Ok(match belay_git::detect(cwd)? {
        belay_git::Scope::None => None,
        belay_git::Scope::Checkout { root } => Some(Scope {
            name: last_segment(&path(&root)),
            root: path(&root),
            worktree: None,
        }),
        belay_git::Scope::Worktree { root, worktree } => Some(Scope {
            name: last_segment(&path(&root)),
            root: path(&root),
            worktree: Some(path(&worktree)),
        }),
    })
}

/// A root path as stored and compared: a relative path is taken from `cwd`,
/// then symlinks are resolved. A path that does not exist is normalized
/// lexically instead.
fn normalize_root(p: &str, cwd: &Path) -> String {
    use std::path::Component;
    let joined = cwd.join(p);
    if let Ok(c) = std::fs::canonicalize(&joined) {
        return c.to_string_lossy().into_owned();
    }
    // Not on disk: collapse `.` and `..` lexically (this also drops any
    // trailing `/`).
    let mut out = std::path::PathBuf::new();
    for c in joined.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out.to_string_lossy().into_owned()
}

/// Resolve `--project` against the cwd.
/// - unset: detect from the cwd;
/// - `none`: no scope, without running git;
/// - a path (absolute, containing `/`, or starting with `.`): that root,
///   relative paths taken from the cwd (the Worktree is kept only if the cwd is
///   in a Worktree of that same root);
/// - anything else: a name.
pub fn select(project: Option<&str>, cwd: &Path) -> Result<Selection, belay_git::Error> {
    Ok(match project {
        None => detect(cwd)?.map_or(Selection::None, Selection::Scope),
        Some("none") => Selection::None,
        Some(p) if Path::new(p).is_absolute() || p.contains('/') || p.starts_with('.') => {
            let root = normalize_root(p, cwd);
            let worktree = detect(cwd)?
                .filter(|d| d.root == root)
                .and_then(|d| d.worktree);
            Selection::Scope(Scope {
                name: last_segment(&root),
                root,
                worktree,
            })
        }
        Some(name) => Selection::Name(name.to_string()),
    })
}

/// The Scope to store on a new Artifact. A bare name cannot say where, so it
/// is a usage error for the caller to report.
pub fn for_write(sel: Selection) -> Result<Option<Scope>, String> {
    match sel {
        Selection::None => Ok(None),
        Selection::Scope(s) => Ok(Some(s)),
        Selection::Name(n) => Err(format!(
            "--project {n:?} is a name, which only reads accept; \
             pass a root path to submit into that Project"
        )),
    }
}

/// Which Artifacts a list shows. Built once, rendered as one SQL fragment for
/// both `list` and `comment list`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScopeFilter {
    name: Option<String>,
    root: Option<String>,
    /// Show Artifacts of every Worktree.
    any_worktree: bool,
    /// The Worktree the caller is in; its Artifacts show with the root's.
    worktree: Option<String>,
}

impl ScopeFilter {
    /// No filtering at all.
    pub fn unscoped() -> Self {
        ScopeFilter {
            any_worktree: true,
            ..Default::default()
        }
    }

    /// Default is strict: the Project's root Artifacts, plus the caller's own
    /// Worktree when in one. `--all-projects` drops the Project filter,
    /// `--all-worktrees` the Worktree one, and `project_root` replaces the
    /// root (and, being more specific, the detected name).
    pub fn build(
        sel: &Selection,
        all_projects: bool,
        all_worktrees: bool,
        project_root: Option<&str>,
        cwd: &Path,
    ) -> Self {
        let (mut name, mut root, worktree, scoped) = match sel {
            Selection::None => (None, None, None, false),
            Selection::Name(n) => (Some(n.clone()), None, None, false),
            Selection::Scope(s) => (
                Some(s.name.clone()),
                Some(s.root.clone()),
                s.worktree.clone(),
                true,
            ),
        };
        if let Some(r) = project_root {
            root = Some(normalize_root(r, cwd));
            if scoped {
                // The detected name belongs to the detected root.
                name = None;
            }
        }
        if all_projects {
            name = None;
            root = None;
        }
        ScopeFilter {
            name,
            root,
            // Only a cwd inside a repo (or an explicit root) has a Worktree to
            // be strict about.
            any_worktree: all_worktrees || !scoped,
            worktree,
        }
    }

    /// Narrow to one Worktree: the Artifacts of the Project root plus those of
    /// `path`, the same rule the CLI applies from inside a Worktree. `path`
    /// must be absolute; there is no cwd to resolve it against.
    pub fn in_worktree(mut self, path: &str) -> Self {
        self.any_worktree = false;
        self.worktree = Some(normalize_root(path, Path::new("/")));
        self
    }

    /// SQL conditions on the artifacts table aliased `alias`, using numbered
    /// parameters `?base` to `?base+3`; bind them with [`Self::params`].
    pub fn sql(&self, alias: &str, base: usize) -> String {
        let (n, r, a, w) = (base, base + 1, base + 2, base + 3);
        format!(
            "(?{n} IS NULL OR {alias}.project_name = ?{n})
             AND (?{r} IS NULL OR {alias}.project_root = ?{r})
             AND (?{a} = 1 OR {alias}.worktree IS NULL OR {alias}.worktree = ?{w})"
        )
    }

    pub fn params(&self) -> [Value; 4] {
        let opt = |o: &Option<String>| o.clone().map_or(Value::Null, Value::Text);
        [
            opt(&self.name),
            opt(&self.root),
            Value::Integer(self.any_worktree as i64),
            opt(&self.worktree),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_flag_forms() {
        let cwd = Path::new("/nonexistent");
        assert_eq!(select(Some("none"), cwd).unwrap(), Selection::None);
        assert_eq!(
            select(Some("cairn"), cwd).unwrap(),
            Selection::Name("cairn".into())
        );
        assert_eq!(
            select(Some("/no/such/dir/proj"), cwd).unwrap(),
            Selection::Scope(Scope {
                name: "proj".into(),
                root: "/no/such/dir/proj".into(),
                worktree: None
            })
        );
        assert!(for_write(Selection::Name("x".into())).is_err());
    }

    #[test]
    fn filter_rules() {
        let cwd = Path::new("/nonexistent");
        let sel = Selection::Scope(Scope {
            name: "p".into(),
            root: "/p".into(),
            worktree: Some("/wt".into()),
        });
        let strict = ScopeFilter::build(&sel, false, false, None, cwd);
        assert!(!strict.any_worktree);
        assert_eq!(strict.root.as_deref(), Some("/p"));
        assert!(ScopeFilter::build(&sel, false, true, None, cwd).any_worktree);
        let all = ScopeFilter::build(&sel, true, false, None, cwd);
        assert_eq!((all.name, all.root), (None, None));
        let narrowed = ScopeFilter::build(&sel, false, false, Some("/q"), cwd);
        assert_eq!(narrowed.name, None);
        assert_eq!(narrowed.root.as_deref(), Some("/q"));
        assert_eq!(
            ScopeFilter::build(&Selection::None, false, false, None, cwd),
            ScopeFilter::unscoped()
        );
    }

    #[test]
    fn relative_project_paths_resolve_against_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(cwd.join("repo")).unwrap();
        let root = |s: Selection| match s {
            Selection::Scope(s) => s.root,
            other => panic!("expected a scope, got {other:?}"),
        };
        let here = cwd.to_string_lossy().into_owned();
        assert_eq!(root(select(Some("."), &cwd).unwrap()), here);
        assert_eq!(
            root(select(Some("./repo"), &cwd).unwrap()),
            cwd.join("repo").to_string_lossy()
        );
        assert_eq!(
            root(select(Some("repo/"), &cwd).unwrap()),
            cwd.join("repo").to_string_lossy()
        );
        assert_eq!(
            root(select(Some("../x"), &cwd.join("repo")).unwrap()),
            cwd.join("x").to_string_lossy()
        );
        assert_eq!(
            select(Some("repo"), &cwd).unwrap(),
            Selection::Name("repo".into())
        );
    }

    #[test]
    fn build_resolves_relative_project_root_like_select() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = std::fs::canonicalize(dir.path()).unwrap();
        let f = ScopeFilter::build(&Selection::None, false, false, Some("./repo"), &cwd);
        assert_eq!(
            f.root.as_deref(),
            Some(cwd.join("repo").to_string_lossy().as_ref())
        );
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(["-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(dir)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    fn scope_of(dir: &Path) -> Option<Scope> {
        match select(None, dir).unwrap() {
            Selection::None => None,
            Selection::Scope(s) => Some(s),
            other => panic!("unexpected {other:?}"),
        }
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn detects_checkout_linked_worktree_and_submodule() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let repo = base.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "x"]);

        let found = scope_of(&repo).unwrap();
        assert_eq!(found.name, "repo");
        assert_eq!(found.root, s(&repo));
        assert_eq!(found.worktree, None);

        let wt = base.join("wt");
        git(&repo, &["worktree", "add", "-q", &s(&wt), "-b", "feat"]);
        let found = scope_of(&wt).unwrap();
        assert_eq!(found.root, s(&repo));
        assert_eq!(found.worktree, Some(s(&wt)));

        let sup = base.join("sup");
        std::fs::create_dir(&sup).unwrap();
        git(&sup, &["init", "-q", "-b", "main"]);
        git(&sup, &["submodule", "add", "-q", &s(&repo), "lib"]);
        let found = scope_of(&sup.join("lib")).unwrap();
        assert_eq!(found.name, "lib");
        assert_eq!(found.root, s(&sup.join("lib")));
        assert_eq!(found.worktree, None);
    }

    #[test]
    fn linked_worktree_of_a_separate_git_dir_has_no_scope() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let (work, gitdir, wt) = (base.join("work"), base.join("store"), base.join("wt"));
        std::fs::create_dir(&work).unwrap();
        git(
            &work,
            &[
                "init",
                "-q",
                "-b",
                "main",
                "--separate-git-dir",
                &s(&gitdir),
            ],
        );
        git(&work, &["commit", "-q", "--allow-empty", "-m", "x"]);
        git(&work, &["worktree", "add", "-q", &s(&wt), "-b", "feat"]);
        assert_eq!(scope_of(&wt), None);
        assert_eq!(scope_of(&work).unwrap().root, s(&work));
    }
}
