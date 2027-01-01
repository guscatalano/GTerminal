//! Agent tasks in the GPU window, as the app's src/tasks.ts: what a session
//! says about its repo, the warning before finishing a task, and a diff's
//! lines told apart for colouring. The git itself is core's git.rs.

use gterminal_core::git::{Change, Leftovers, RepoInfo, TASK_PREFIX};

/// Git info is asked for again after this long (the app's GIT_INFO_MS).
pub const GIT_INFO_SECS: u64 = 5;

/// Lines a change added, as the app's --add.
pub const ADD: u32 = 0x98c379;

pub fn is_task(i: &RepoInfo) -> bool {
    i.branch.starts_with(TASK_PREFIX)
}

/// What a row shows about its repo (the app's gitLook).
#[derive(Clone, Debug, PartialEq)]
pub struct GitLook {
    pub text: String,
    pub count: String,
    pub task: bool,
    pub tip: String,
}

pub fn git_look(i: Option<&RepoInfo>) -> Option<GitLook> {
    let i = i?;
    let task = is_task(i);
    let text = if task { i.branch[TASK_PREFIX.len()..].to_string() } else { i.branch.clone() };
    let files = format!("{} file{} changed", i.changed, if i.changed == 1 { "" } else { "s" });
    let since = i.base.as_ref().map(|b| format!(" since {b}")).unwrap_or_default();
    Some(GitLook {
        text,
        count: if i.changed > 0 { i.changed.to_string() } else { String::new() },
        task,
        tip: format!("{} · {}{} · {}", i.repo, i.branch, if task { " (a task)" } else { "" }, if i.changed > 0 { files + &since } else { format!("no changes{since}") }),
    })
}

/// What finishing would cost, in a sentence; "" when nothing is lost.
pub fn finish_warning(l: &Leftovers) -> String {
    let mut parts = Vec::new();
    let n = l.uncommitted.len();
    if n > 0 {
        parts.push(format!("{n} file{} not committed", if n == 1 { "" } else { "s" }));
    }
    if l.unmerged > 0 {
        parts.push(format!("{} commit{} not in {}", l.unmerged, if l.unmerged == 1 { "" } else { "s" }, l.base.as_deref().unwrap_or("its base")));
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("This task has {}. Finishing it deletes that work for good.", parts.join(" and "))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Add,
    Del,
    Hunk,
    Head,
    Ctx,
}

/// A diff's lines, as the app's diffLines: headers before the first hunk
/// and the `@@` lines, then additions, removals and context.
pub fn diff_lines(text: &str) -> Vec<(DiffKind, String)> {
    let text = text.replace("\r\n", "\n");
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let mut in_hunk = false;
    let mut out = Vec::new();
    for line in text.split('\n') {
        let kind = if line.starts_with("@@") {
            in_hunk = true;
            DiffKind::Hunk
        } else if line.starts_with("diff --git") {
            in_hunk = false;
            DiffKind::Head
        } else if !in_hunk {
            DiffKind::Head
        } else if line.starts_with('+') {
            DiffKind::Add
        } else if line.starts_with('-') {
            DiffKind::Del
        } else {
            DiffKind::Ctx
        };
        out.push((kind, line.to_string()));
    }
    out
}

pub fn status_word(s: &str) -> &str {
    match s {
        "A" => "added",
        "M" => "modified",
        "D" => "deleted",
        "R" => "renamed",
        "C" => "copied",
        "T" => "type changed",
        "?" => "new",
        other => other,
    }
}

pub fn line_counts(c: &Change) -> String {
    match (c.added, c.removed) {
        (Some(a), Some(r)) => format!("+{a} −{r}"),
        _ => "binary".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(branch: &str, changed: usize, base: Option<&str>) -> RepoInfo {
        RepoInfo { root: r"C:\src\app".into(), repo: "app".into(), main: r"C:\src\app".into(), branch: branch.into(), changed, base: base.map(Into::into) }
    }

    // The same cases, and the same words, as tests/tasks.mjs.
    #[test]
    fn a_rows_chip() {
        assert_eq!(git_look(None), None);
        assert_eq!(git_look(Some(&repo("main", 0, None))), Some(GitLook { text: "main".into(), count: "".into(), task: false, tip: "app · main · no changes".into() }));
        assert_eq!(git_look(Some(&repo("main", 3, None))).unwrap().count, "3");
        assert_eq!(git_look(Some(&repo("main", 1, None))).unwrap().tip, "app · main · 1 file changed");
        assert_eq!(
            git_look(Some(&repo("gt/fix-login", 2, Some("main")))),
            Some(GitLook { text: "fix-login".into(), count: "2".into(), task: true, tip: "app · gt/fix-login (a task) · 2 files changed since main".into() })
        );
        assert_eq!(git_look(Some(&repo("gt/x", 0, Some("main")))).unwrap().tip, "app · gt/x (a task) · no changes since main");
        assert!(!is_task(&repo("feature/gt/a", 0, None)) && !is_task(&repo("gta", 0, None)));
    }

    #[test]
    fn the_finish_warning() {
        let left = |u: &[&str], m: usize, base: Option<&str>| Leftovers { uncommitted: u.iter().map(|s| s.to_string()).collect(), unmerged: m, branch: "gt/x".into(), base: base.map(Into::into) };
        assert_eq!(finish_warning(&left(&[], 0, Some("main"))), "");
        assert_eq!(finish_warning(&left(&["a", "b"], 0, Some("main"))), "This task has 2 files not committed. Finishing it deletes that work for good.");
        assert_eq!(finish_warning(&left(&[], 1, Some("main"))), "This task has 1 commit not in main. Finishing it deletes that work for good.");
        assert_eq!(finish_warning(&left(&["a"], 3, Some("main"))), "This task has 1 file not committed and 3 commits not in main. Finishing it deletes that work for good.");
        assert_eq!(finish_warning(&left(&[], 2, None)), "This task has 2 commits not in its base. Finishing it deletes that work for good.");
    }

    #[test]
    fn a_diffs_lines() {
        use DiffKind::*;
        let kinds = |t: &str| diff_lines(t).into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        assert_eq!(kinds("diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n one\n-two\n+2\n+three\n"), vec![Head, Head, Head, Head, Hunk, Ctx, Del, Add, Add]);
        assert_eq!(diff_lines("@@ -1 +1 @@\r\n-a\r\n+b\r\n"), vec![(Hunk, "@@ -1 +1 @@".into()), (Del, "-a".into()), (Add, "+b".into())]);
        assert_eq!(kinds("new file\n--- /dev/null\n+++ b/x\n@@ -0,0 +1,1 @@\n+x\n"), vec![Head, Head, Head, Hunk, Add]);
    }

    #[test]
    fn words_for_a_change() {
        assert_eq!(["A", "M", "D", "R", "?", "X"].map(status_word), ["added", "modified", "deleted", "renamed", "new", "X"]);
        assert_eq!(line_counts(&Change { path: "a".into(), status: "M".into(), added: Some(3), removed: Some(1) }), "+3 −1");
        assert_eq!(line_counts(&Change { path: "b".into(), status: "M".into(), added: None, removed: None }), "binary");
    }
}
