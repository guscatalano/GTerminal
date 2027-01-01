//! Git for agent tasks (orch FEATURES.md items 6 and 7): which repo and
//! branch a session is in and how much it has changed, a worktree per task,
//! taking one away without losing work, and a read-only look at what a
//! task changed.
//!
//! Everything goes through the `git` the user has installed: GTerminal
//! reads and makes worktrees and branches, and leaves commits, merges and
//! pull requests to git, the editor or the agent.
//!
//! A task is a branch `gt/<name>` checked out in its own worktree beside
//! the repo, at `<repo>.worktrees/<name>`, with the branch it started from
//! written in the repo's git config (`branch.gt/<name>.gterminal-base`).
//! Keeping that in git rather than in a file of ours means a task survives
//! anything GTerminal forgets, and `git worktree list` shows the rest.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The prefix of every task branch: what marks a branch as one GTerminal
/// made, so finishing a task never deletes a branch of the user's.
pub const TASK_PREFIX: &str = "gt/";
const BASE_KEY: &str = "gterminal-base";

/// Run git in `dir`, returning its stdout, or its stderr as the error.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    // No console window flashing up for every status check.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| format!("git could not be run ({e}); is Git installed and on PATH?"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("git {} failed", args.join(" ")) } else { err })
    }
}

/// A path as Windows writes it: git gives forward slashes.
fn native(p: &str) -> String {
    if cfg!(windows) { p.trim().replace('/', "\\") } else { p.trim().to_string() }
}

// ── where a session is ─────────────────────────────────────────────────

/// What the sidebar and tab say about a session's folder.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct RepoInfo {
    /// The working tree's top folder: for a task, its worktree.
    pub root: String,
    /// The repo's name: its main working tree's folder, the same for a task
    /// as for the repo it came from.
    pub repo: String,
    /// That main working tree: where a repo's remembered setup command is
    /// kept, and where its tasks go beside.
    pub main: String,
    /// The branch checked out, or "detached".
    pub branch: String,
    /// Files changed: against the task's base for a task, so what the agent
    /// committed counts too; against HEAD otherwise. Untracked files count.
    pub changed: usize,
    /// For a task, the branch it started from.
    pub base: Option<String>,
}

/// The folder's repo, branch and changes, or None outside a repo (or with
/// no git at all: a session in a plain folder is the common case).
pub fn info(dir: &Path) -> Option<RepoInfo> {
    let out = git(dir, &["rev-parse", "--show-toplevel", "--abbrev-ref", "HEAD", "--git-common-dir"]).ok()?;
    let mut lines = out.lines();
    let root = native(lines.next()?);
    let branch = match lines.next()?.trim() {
        "HEAD" => "detached".to_string(),
        b => b.to_string(),
    };
    let common = native(lines.next()?);
    let repo = repo_name(&root, &common);
    let main = main_tree(&root, &common);
    let base = task_base(Path::new(&root), &branch);
    let changed = changed_paths(Path::new(&root), base.as_deref()).map(|v| v.len()).unwrap_or(0);
    Some(RepoInfo { root, repo, main, branch, changed, base })
}

/// The repo's name from its common git dir: `C:\src\app\.git` is "app", for
/// the main working tree and for every worktree of it. A relative common dir
/// (git gives ".git" in the main tree) means the root's own name.
pub fn repo_name(root: &str, common_dir: &str) -> String {
    let c = Path::new(common_dir);
    let named = if c.is_absolute() { c.parent() } else { None };
    named
        .or(Some(Path::new(root)))
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The main working tree from the common git dir: its parent when git gave
/// an absolute path (from a worktree), else the root itself.
pub fn main_tree(root: &str, common_dir: &str) -> String {
    let c = Path::new(common_dir);
    match c.parent() {
        Some(p) if c.is_absolute() => p.to_string_lossy().into_owned(),
        _ => root.to_string(),
    }
}

/// A task branch's base, from the repo's config; None for any other branch.
fn task_base(root: &Path, branch: &str) -> Option<String> {
    if !branch.starts_with(TASK_PREFIX) {
        return None;
    }
    git(root, &["config", "--get", &format!("branch.{branch}.{BASE_KEY}")]).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// What the changes are measured against: where a task left its base
/// (so the base moving on is not counted as the task's work), else HEAD.
fn compare_point(root: &Path, base: Option<&str>) -> Result<String, String> {
    match base {
        Some(b) => git(root, &["merge-base", b, "HEAD"]).map(|s| s.trim().to_string()),
        None => Ok("HEAD".to_string()),
    }
}

/// Every changed path: tracked ones against the compare point, then
/// untracked ones, each once.
fn changed_paths(root: &Path, base: Option<&str>) -> Result<Vec<String>, String> {
    let at = compare_point(root, base)?;
    let mut paths = parse_name_only(&git(root, &["diff", "--name-only", "-z", &at])?);
    for p in untracked(root)? {
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    Ok(paths)
}

fn untracked(root: &Path) -> Result<Vec<String>, String> {
    Ok(parse_name_only(&git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?))
}

/// `-z` output: paths separated by NULs.
pub fn parse_name_only(out: &str) -> Vec<String> {
    out.split('\0').filter(|s| !s.is_empty()).map(str::to_string).collect()
}

// ── tasks ──────────────────────────────────────────────────────────────

/// A task name as a branch and folder name: lower case, words joined by
/// hyphens, nothing git or Windows would refuse. Empty if nothing usable
/// is left, which the caller must refuse.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.push(c.to_ascii_lowercase());
        } else {
            gap = true;
        }
    }
    out.truncate(60);
    out.trim_end_matches('-').to_string()
}

/// Where a task of this repo lives: its branch, and its worktree beside the
/// repo (`C:\src\app` -> `C:\src\app.worktrees\<slug>`). Beside, not inside:
/// a worktree inside the repo would show up in its own status and in every
/// tool that walks the folder.
pub fn task_location(repo_root: &Path, slug: &str) -> (String, PathBuf) {
    let name = repo_root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "repo".into());
    let parent = repo_root.parent().unwrap_or(repo_root);
    (format!("{TASK_PREFIX}{slug}"), parent.join(format!("{name}.worktrees")).join(slug))
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Task {
    /// The repo's main working tree.
    pub repo: String,
    /// The task's worktree: where its session starts.
    pub path: String,
    pub branch: String,
    pub base: String,
}

/// The main working tree of the repo `dir` is in, from any of its
/// worktrees: a task started from inside another task still goes beside
/// the repo, not beside the task.
fn main_root(dir: &Path) -> Result<PathBuf, String> {
    let out = git(dir, &["worktree", "list", "--porcelain"])?;
    out.lines()
        .find_map(|l| l.strip_prefix("worktree "))
        .map(|p| PathBuf::from(native(p)))
        .ok_or_else(|| "not in a git repository".to_string())
}

/// Make a task: a `gt/<name>` branch from `base` (the current branch when
/// None) in a new worktree beside the repo. Refuses a name already taken,
/// as a branch or as a folder, rather than reuse someone's work.
pub fn create_task(dir: &Path, name: &str, base: Option<&str>) -> Result<Task, String> {
    let s = slug(name);
    if s.is_empty() {
        return Err("give the task a name with a letter or digit in it".into());
    }
    let repo = main_root(dir)?;
    let base = match base.map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => b.to_string(),
        None => match git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim() {
            "HEAD" => git(dir, &["rev-parse", "HEAD"])?.trim().to_string(),
            b => b.to_string(),
        },
    };
    let (branch, path) = task_location(&repo, &s);
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    if git(&repo, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok() {
        return Err(format!("a branch {branch} already exists"));
    }
    let p = path.to_string_lossy().into_owned();
    git(&repo, &["worktree", "add", "-b", &branch, &p, &base])?;
    git(&repo, &["config", &format!("branch.{branch}.{BASE_KEY}"), &base])?;
    Ok(Task { repo: repo.to_string_lossy().into_owned(), path: p, branch, base })
}

/// What finishing a task would throw away: files not committed, and
/// commits its base does not have.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize)]
pub struct Leftovers {
    pub uncommitted: Vec<String>,
    pub unmerged: usize,
    pub branch: String,
    pub base: Option<String>,
}

impl Leftovers {
    pub fn none(&self) -> bool {
        self.uncommitted.is_empty() && self.unmerged == 0
    }

    /// What would be lost, naming only what there is: "1 file not
    /// committed and 2 commits not in main" (the windows' finishWarning).
    pub fn lost(&self) -> String {
        let mut parts = Vec::new();
        let n = self.uncommitted.len();
        if n > 0 {
            parts.push(format!("{n} file{} not committed", if n == 1 { "" } else { "s" }));
        }
        if self.unmerged > 0 {
            let m = self.unmerged;
            parts.push(format!("{m} commit{} not in {}", if m == 1 { "" } else { "s" }, self.base.as_deref().unwrap_or("its base")));
        }
        parts.join(" and ")
    }
}

pub fn task_leftovers(path: &Path) -> Result<Leftovers, String> {
    let branch = git(path, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim().to_string();
    let base = task_base(path, &branch);
    let uncommitted = parse_status(&git(path, &["status", "--porcelain=v1", "-z", "--untracked-files=all"])?);
    let unmerged = match &base {
        Some(b) => git(path, &["rev-list", "--count", &format!("{b}..HEAD")])?.trim().parse().unwrap_or(0),
        None => 0,
    };
    Ok(Leftovers { uncommitted, unmerged, branch, base })
}

/// `status --porcelain=v1 -z`: "XY path", NUL-separated; a rename carries
/// its old path as the next field, which is skipped.
pub fn parse_status(out: &str) -> Vec<String> {
    let mut paths = Vec::new();
    let mut fields = out.split('\0').filter(|s| !s.is_empty());
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        let (xy, p) = f.split_at(3);
        paths.push(p.to_string());
        if xy.starts_with('R') || xy.starts_with('C') {
            fields.next();
        }
    }
    paths
}

/// Take a task away: its worktree, then its branch. Without `force` this
/// refuses while anything would be lost (the caller asks first, and passes
/// force once the person has said yes). Only ever a `gt/` branch.
pub fn remove_task(path: &Path, force: bool) -> Result<(), String> {
    let left = task_leftovers(path)?;
    if !left.branch.starts_with(TASK_PREFIX) {
        return Err(format!("{} is not a task worktree (its branch is {})", path.display(), left.branch));
    }
    if !force && !left.none() {
        return Err(format!("{} uncommitted file(s) and {} unmerged commit(s) would be lost", left.uncommitted.len(), left.unmerged));
    }
    let repo = main_root(path)?;
    let p = path.to_string_lossy().into_owned();
    // --force from here on: what would be lost was weighed above, and a
    // removal that Windows interrupted leaves files half deleted, which a
    // second try without it would read as uncommitted work.
    //
    // Windows will not delete a folder some process has as its current
    // directory, and the sessions the caller has just ended take a moment
    // to let go. git then unregisters the worktree but leaves the folder
    // (and says "not a working tree" if asked again), so what is left is
    // deleted here, tried for a few seconds.
    let first = git(&repo, &["worktree", "remove", "--force", &p]);
    let mut tries = 0;
    while path.exists() {
        let registered = git(&repo, &["worktree", "list", "--porcelain"]).map(|o| o.lines().any(|l| l.strip_prefix("worktree ").is_some_and(|w| is_inside(&native(w), &p) && is_inside(&p, &native(w))))).unwrap_or(false);
        let again = if registered { git(&repo, &["worktree", "remove", "--force", &p]).map(|_| ()) } else { std::fs::remove_dir_all(path).map_err(|e| e.to_string()) };
        if again.is_ok() && !path.exists() {
            break;
        }
        tries += 1;
        if tries > 20 {
            return Err(first.err().or(again.err()).unwrap_or_else(|| format!("{} could not be removed: something still has it open", path.display())));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let _ = git(&repo, &["worktree", "prune"]);
    git(&repo, &["branch", "-D", &left.branch])?;
    // The branch's config section went with the branch; nothing else to do.
    Ok(())
}

/// Whether `path` is `root` or inside it, as Windows compares paths: case
/// and slash direction do not matter. For finding a task's sessions, whose
/// shells have to end before its folder can go.
pub fn is_inside(path: &str, root: &str) -> bool {
    let norm = |s: &str| s.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let (p, r) = (norm(path), norm(root));
    !r.is_empty() && (p == r || p.starts_with(&format!("{r}\\")))
}

// ── review ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Change {
    pub path: String,
    /// A, M, D, R... from git; "?" for a file git does not track yet.
    pub status: String,
    /// Lines added and removed; None for a binary file.
    pub added: Option<u32>,
    pub removed: Option<u32>,
}

/// What the session's folder changed: for a task against where it left its
/// base, otherwise against HEAD. Committed and uncommitted work alike.
pub fn changes(dir: &Path) -> Result<Vec<Change>, String> {
    let i = info(dir).ok_or("not in a git repository")?;
    let root = Path::new(&i.root);
    let at = compare_point(root, i.base.as_deref())?;
    let status = parse_name_status(&git(root, &["diff", "--name-status", "-z", &at])?);
    let counts = parse_numstat(&git(root, &["diff", "--numstat", "-z", &at])?);
    let mut out: Vec<Change> = status
        .into_iter()
        .map(|(s, p)| {
            let (added, removed) = counts.iter().find(|(q, ..)| *q == p).map(|(_, a, r)| (*a, *r)).unwrap_or((None, None));
            Change { path: p, status: s, added, removed }
        })
        .collect();
    for p in untracked(root)? {
        if !out.iter().any(|c| c.path == p) {
            let lines = std::fs::read_to_string(root.join(&p)).ok().map(|t| t.lines().count() as u32);
            out.push(Change { path: p, status: "?".into(), added: lines, removed: lines.map(|_| 0) });
        }
    }
    Ok(out)
}

/// `diff --name-status -z`: a status field then its path (two paths for a
/// rename or copy, of which the new one is kept).
pub fn parse_name_status(out: &str) -> Vec<(String, String)> {
    let mut v = Vec::new();
    let mut f = out.split('\0').filter(|s| !s.is_empty());
    while let Some(s) = f.next() {
        let letter = s.chars().next().map(|c| c.to_string()).unwrap_or_default();
        if letter == "R" || letter == "C" {
            f.next();
        }
        if let Some(p) = f.next() {
            v.push((letter, p.to_string()));
        }
    }
    v
}

/// `diff --numstat -z`: "added\tremoved\tpath" ("-" for binary); a rename
/// gives an empty path then the old and new paths as the next fields.
pub fn parse_numstat(out: &str) -> Vec<(String, Option<u32>, Option<u32>)> {
    let mut v = Vec::new();
    let mut f = out.split('\0');
    while let Some(rec) = f.next() {
        if rec.is_empty() {
            continue;
        }
        let mut parts = rec.splitn(3, '\t');
        let (Some(a), Some(r), Some(p)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let path = if p.is_empty() {
            f.next();
            f.next().unwrap_or("").to_string()
        } else {
            p.to_string()
        };
        v.push((path, a.parse().ok(), r.parse().ok()));
    }
    v
}

/// One file's diff, as git writes it, against the same point as `changes`.
/// A file git does not track yet is shown whole, as added.
pub fn diff(dir: &Path, file: &str) -> Result<String, String> {
    let i = info(dir).ok_or("not in a git repository")?;
    let root = Path::new(&i.root);
    if untracked(root)?.iter().any(|p| p == file) {
        let text = std::fs::read_to_string(root.join(file)).map_err(|e| e.to_string())?;
        return Ok(added_file_diff(file, &text));
    }
    let at = compare_point(root, i.base.as_deref())?;
    git(root, &["diff", "--no-color", "--no-ext-diff", &at, "--", file])
}

/// A new file as a diff: every line added.
pub fn added_file_diff(file: &str, text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut s = format!("new file\n--- /dev/null\n+++ b/{file}\n@@ -0,0 +1,{} @@\n", lines.len());
    for l in lines {
        s.push('+');
        s.push_str(l);
        s.push('\n');
    }
    s
}

// ── starting the agent ─────────────────────────────────────────────────

/// What "New agent task" asks for.
#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct TaskRequest {
    /// Any folder in the repo.
    pub dir: String,
    pub name: String,
    #[serde(default)]
    pub base: Option<String>,
    #[serde(default)]
    pub agent: String,
    #[serde(default)]
    pub prompt: String,
    /// Run in the worktree before the agent: `npm install`, say.
    #[serde(default)]
    pub setup: Option<String>,
    /// The shell the session will run ("cmd", "wsl", else PowerShell),
    /// which decides how the prompt is quoted.
    #[serde(default)]
    pub shell: String,
    /// Copy the repo's `.env` files into the worktree: git ignores them,
    /// so a new worktree has none, and most projects will not run without.
    #[serde(default)]
    pub copy_env: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Started {
    #[serde(flatten)]
    pub task: Task,
    /// The line to run in the task's new session.
    pub command: String,
    /// The `.env` files copied in.
    pub copied: Vec<String>,
}

pub fn start_task(r: &TaskRequest) -> Result<Started, String> {
    let task = create_task(Path::new(&r.dir), &r.name, r.base.as_deref())?;
    let copied = if r.copy_env { copy_env_files(Path::new(&task.repo), Path::new(&task.path)) } else { Vec::new() };
    let command = launch_line(&r.shell, r.setup.as_deref(), &r.agent, &r.prompt);
    Ok(Started { task, command, copied })
}

/// The `.env*` files at the repo's top that the worktree lacks (a tracked
/// `.env.example` is already there and is left alone).
fn copy_env_files(repo: &Path, wt: &Path) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(repo) else { return Vec::new() };
    let mut copied = Vec::new();
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !name.starts_with(".env") || !e.file_type().map(|t| t.is_file()).unwrap_or(false) || wt.join(&name).exists() {
            continue;
        }
        if std::fs::copy(e.path(), wt.join(&name)).is_ok() {
            copied.push(name);
        }
    }
    copied.sort();
    copied
}

/// The setup command remembered for a repo, in config `task_setup`, keyed
/// by the repo's folder in lower case (Windows paths are not case-sensitive).
pub fn setup_for(config: &serde_json::Value, repo: &str) -> Option<String> {
    config["task_setup"][repo.to_lowercase()].as_str().map(str::to_string).filter(|s| !s.trim().is_empty())
}

/// Remember (or, when blank, forget) a repo's setup command in `config`.
pub fn remember_setup(config: &mut serde_json::Value, repo: &str, setup: &str) {
    if !config["task_setup"].is_object() {
        config["task_setup"] = serde_json::json!({});
    }
    let map = config["task_setup"].as_object_mut().expect("made an object above");
    if setup.trim().is_empty() {
        map.remove(&repo.to_lowercase());
    } else {
        map.insert(repo.to_lowercase(), setup.trim().into());
    }
}

/// The agents a task can start, with how each takes its first prompt.
/// "shell" starts none: the setup command and a prompt of your own.
pub const AGENTS: &[(&str, &str)] = &[("claude", "Claude Code"), ("codex", "Codex"), ("opencode", "OpenCode"), ("shell", "Just a shell")];

/// The line typed into a new task's shell: the repo's setup command, then
/// the agent with the prompt, quoted for that shell. `shell` is the
/// session's shell kind ("cmd", "wsl", anything else is PowerShell).
pub fn launch_line(shell: &str, setup: Option<&str>, agent: &str, prompt: &str) -> String {
    let prompt = prompt.trim();
    let quoted = (!prompt.is_empty()).then(|| quote(shell, prompt));
    let agent_part = match (agent, quoted) {
        ("shell", _) | ("", _) => None,
        ("opencode", Some(q)) => Some(format!("opencode --prompt {q}")),
        (a, Some(q)) => Some(format!("{a} {q}")),
        (a, None) => Some(a.to_string()),
    };
    let join = if shell == "cmd" { " & " } else { "; " };
    [setup.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string), agent_part].into_iter().flatten().collect::<Vec<_>>().join(join)
}

/// A prompt as one argument. PowerShell: single quotes, a quote doubled,
/// and double quotes made single (Windows PowerShell 5.1 splits a native
/// argument that holds one). cmd: double quotes, inner ones made single.
/// WSL's shell: single quotes, closed and reopened around a quote.
pub fn quote(shell: &str, s: &str) -> String {
    let s = s.replace(['\r', '\n'], " ");
    match shell {
        "cmd" => format!("\"{}\"", s.replace('"', "'")),
        "wsl" => format!("'{}'", s.replace('\'', "'\\''")),
        _ => format!("'{}'", s.replace('"', "'").replace('\'', "''")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_would_be_lost_names_only_what_there_is() {
        let mut l = Leftovers { uncommitted: vec!["a".into()], unmerged: 0, branch: "gt/x".into(), base: Some("main".into()) };
        assert_eq!(l.lost(), "1 file not committed");
        l.unmerged = 2;
        assert_eq!(l.lost(), "1 file not committed and 2 commits not in main");
        l.uncommitted.clear();
        l.unmerged = 1;
        l.base = None;
        assert_eq!(l.lost(), "1 commit not in its base");
    }

    #[test]
    fn slugs_are_safe_branch_and_folder_names() {
        assert_eq!(slug("Fix the login bug!"), "fix-the-login-bug");
        assert_eq!(slug("  API: v2 / auth  "), "api-v2-auth");
        assert_eq!(slug("déjà vu"), "d-j-vu");
        assert_eq!(slug("!!!"), "");
        assert_eq!(slug(&"a".repeat(80)).len(), 60);
        assert_eq!(slug("a b-"), "a-b");
    }

    #[test]
    fn tasks_live_beside_the_repo() {
        let (b, p) = task_location(Path::new(r"C:\src\app"), "fix-it");
        assert_eq!(b, "gt/fix-it");
        assert_eq!(p, Path::new(r"C:\src\app.worktrees\fix-it"));
    }

    #[test]
    fn the_repo_is_named_by_its_main_tree() {
        assert_eq!(repo_name(r"C:\src\app", ".git"), "app");
        assert_eq!(repo_name(r"C:\src\app.worktrees\fix", r"C:\src\app\.git"), "app");
        assert_eq!(main_tree(r"C:\src\app", ".git"), r"C:\src\app");
        assert_eq!(main_tree(r"C:\src\app.worktrees\fix", r"C:\src\app\.git"), r"C:\src\app");
    }

    #[test]
    fn git_output_parses() {
        assert_eq!(parse_name_only("a.txt\0dir/b c.rs\0"), vec!["a.txt", "dir/b c.rs"]);
        assert_eq!(parse_status(" M a.txt\0?? new.rs\0R  new\0old\0"), vec!["a.txt", "new.rs", "new"]);
        assert_eq!(parse_name_status("M\0a.txt\0R100\0old\0new\0A\0b\0"), vec![("M".into(), "a.txt".into()), ("R".into(), "new".into()), ("A".into(), "b".into())]);
        assert_eq!(parse_numstat("3\t1\ta.txt\0-\t-\timg.png\0"), vec![("a.txt".into(), Some(3), Some(1)), ("img.png".into(), None, None)]);
        assert_eq!(parse_numstat("2\t0\t\0old\0new\0"), vec![("new".into(), Some(2), Some(0))]);
    }

    #[test]
    fn a_tasks_sessions_are_the_ones_inside_it() {
        assert!(is_inside(r"C:\src\app.worktrees\fix", r"c:/SRC/app.worktrees/fix/"));
        assert!(is_inside(r"C:\src\app.worktrees\fix\web", r"C:\src\app.worktrees\fix"));
        assert!(!is_inside(r"C:\src\app.worktrees\fix-two", r"C:\src\app.worktrees\fix"));
        assert!(!is_inside(r"C:\src\app", r"C:\src\app.worktrees\fix"));
        assert!(!is_inside(r"C:\src", ""));
    }

    #[test]
    fn a_new_file_diffs_as_all_added() {
        assert_eq!(added_file_diff("x.txt", "a\nb\n"), "new file\n--- /dev/null\n+++ b/x.txt\n@@ -0,0 +1,2 @@\n+a\n+b\n");
    }

    #[test]
    fn the_launch_line_suits_the_shell() {
        assert_eq!(launch_line("pwsh", Some("npm install"), "claude", "fix the test"), "npm install; claude 'fix the test'");
        assert_eq!(launch_line("pwsh", None, "claude", "it's \"broken\""), "claude 'it''s ''broken'''");
        assert_eq!(launch_line("cmd", Some("npm ci"), "codex", "say \"hi\""), "npm ci & codex \"say 'hi'\"");
        assert_eq!(launch_line("wsl", None, "claude", "it's"), "claude 'it'\\''s'");
        assert_eq!(launch_line("pwsh", None, "opencode", "go"), "opencode --prompt 'go'");
        assert_eq!(launch_line("pwsh", None, "claude", "  "), "claude");
        assert_eq!(launch_line("pwsh", Some("npm i"), "shell", "ignored"), "npm i");
        assert_eq!(launch_line("pwsh", Some(" "), "shell", ""), "");
        assert_eq!(launch_line("pwsh", None, "claude", "line one\nline two"), "claude 'line one line two'");
    }

    // ── against a real repo ───────────────────────────────────────────
    // Skipped where there is no git: CI has it, and so does anyone who
    // would use tasks.

    fn have_git() -> bool {
        Command::new("git").arg("--version").output().map(|o| o.status.success()).unwrap_or(false)
    }

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A repo with one commit on main, in a fresh folder of its own.
    fn repo(tag: &str) -> (Scratch, PathBuf) {
        let top = std::env::temp_dir().join(format!("gt-git-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        let app = top.join("app");
        std::fs::create_dir_all(&app).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "t"], &["config", "core.autocrlf", "false"]] {
            git(&app, args).unwrap();
        }
        std::fs::write(app.join("a.txt"), "one\n").unwrap();
        git(&app, &["add", "."]).unwrap();
        git(&app, &["commit", "-q", "-m", "first"]).unwrap();
        (Scratch(top), app)
    }

    #[test]
    fn a_task_from_start_to_finish() {
        if !have_git() {
            return;
        }
        let (_s, app) = repo("task");
        let i = info(&app).unwrap();
        assert_eq!((i.repo.as_str(), i.branch.as_str(), i.changed, i.base.clone()), ("app", "main", 0, None));

        let t = create_task(&app, "Fix it", None).unwrap();
        assert_eq!((t.branch.as_str(), t.base.as_str()), ("gt/fix-it", "main"));
        let wt = PathBuf::from(&t.path);
        assert!(wt.join("a.txt").exists(), "the worktree has the repo's files");
        assert!(wt.ends_with(Path::new("app.worktrees").join("fix-it")));
        assert!(create_task(&app, "fix it", None).is_err(), "the same name twice is refused");

        // A task's info names the repo it came from, and its base.
        let i = info(&wt).unwrap();
        assert_eq!((i.repo.as_str(), i.branch.as_str(), i.base.as_deref()), ("app", "gt/fix-it", Some("main")));
        assert!(is_inside(&i.main, &app.to_string_lossy()) && is_inside(&app.to_string_lossy(), &i.main), "its main tree is the repo: {}", i.main);
        assert!(task_leftovers(&wt).unwrap().none(), "nothing to lose yet");

        // Work: one file changed and committed, one new and not.
        std::fs::write(wt.join("a.txt"), "one\ntwo\n").unwrap();
        git(&wt, &["commit", "-qam", "two"]).unwrap();
        std::fs::write(wt.join("new.txt"), "x\ny\n").unwrap();
        let i = info(&wt).unwrap();
        assert_eq!(i.changed, 2, "committed and untracked both count against the base");
        let c = changes(&wt).unwrap();
        assert_eq!(c, vec![Change { path: "a.txt".into(), status: "M".into(), added: Some(1), removed: Some(0) }, Change { path: "new.txt".into(), status: "?".into(), added: Some(2), removed: Some(0) }]);
        assert!(diff(&wt, "a.txt").unwrap().contains("+two"));
        assert!(diff(&wt, "new.txt").unwrap().contains("+y"));

        let left = task_leftovers(&wt).unwrap();
        assert_eq!((left.uncommitted.clone(), left.unmerged), (vec!["new.txt".to_string()], 1));
        assert!(remove_task(&wt, false).is_err(), "work would be lost: refused without force");
        assert!(wt.exists());

        // Merged and committed: nothing lost, so it goes without force.
        std::fs::remove_file(wt.join("new.txt")).unwrap();
        git(&app, &["merge", "-q", "--ff-only", "gt/fix-it"]).unwrap();
        assert!(task_leftovers(&wt).unwrap().none());
        remove_task(&wt, false).unwrap();
        assert!(!wt.exists());
        assert!(git(&app, &["rev-parse", "--verify", "--quiet", "refs/heads/gt/fix-it"]).is_err(), "its branch went too");
    }

    #[test]
    fn setup_commands_are_remembered_per_repo() {
        let mut c = serde_json::json!({});
        assert_eq!(setup_for(&c, r"C:\src\App"), None);
        remember_setup(&mut c, r"C:\src\App", " npm ci ");
        assert_eq!(setup_for(&c, r"c:\SRC\app").as_deref(), Some("npm ci"));
        remember_setup(&mut c, r"C:\src\app", "");
        assert_eq!(setup_for(&c, r"C:\src\app"), None);
    }

    #[test]
    fn starting_a_task_copies_env_and_makes_the_line() {
        if !have_git() {
            return;
        }
        let (_s, app) = repo("start");
        std::fs::write(app.join(".gitignore"), ".env\n.env.local\n").unwrap();
        std::fs::write(app.join(".env.example"), "tracked").unwrap();
        git(&app, &["add", "."]).unwrap();
        git(&app, &["commit", "-q", "-m", "ignore"]).unwrap();
        std::fs::write(app.join(".env"), "SECRET=1").unwrap();
        std::fs::write(app.join(".env.local"), "X=2").unwrap();
        std::fs::write(app.join(".envrc"), "").unwrap();
        let r = TaskRequest { dir: app.to_string_lossy().into(), name: "Add login".into(), agent: "claude".into(), prompt: "add a login page".into(), setup: Some("npm ci".into()), shell: "pwsh".into(), copy_env: true, base: None };
        let s = start_task(&r).unwrap();
        assert_eq!(s.command, "npm ci; claude 'add a login page'");
        assert_eq!(s.copied, vec![".env", ".env.local", ".envrc"]);
        assert_eq!(std::fs::read_to_string(Path::new(&s.task.path).join(".env")).unwrap(), "SECRET=1");
        assert_eq!(std::fs::read_to_string(Path::new(&s.task.path).join(".env.example")).unwrap(), "tracked", "a tracked one is not overwritten");
        // Copied files are ignored ones: they are not the task's changes.
        let wt = PathBuf::from(&s.task.path);
        assert_eq!(info(&wt).unwrap().changed, 1, "only the one git does not ignore counts");
        let none = start_task(&TaskRequest { name: "b".into(), copy_env: false, ..r.clone() }).unwrap();
        assert!(none.copied.is_empty() && !Path::new(&none.task.path).join(".env").exists());
    }

    #[test]
    fn force_takes_work_away_and_only_from_task_branches() {
        if !have_git() {
            return;
        }
        let (_s, app) = repo("force");
        let t = create_task(&app, "spike", None).unwrap();
        let wt = PathBuf::from(&t.path);
        std::fs::write(wt.join("scratch.txt"), "x").unwrap();
        remove_task(&wt, true).unwrap();
        assert!(!wt.exists());
        assert!(remove_task(&app, true).is_err(), "the main tree's branch is not a task's");

        // A task branch renamed out of gt/ is the user's now: git moves
        // its config with it, but it has no base and cannot be finished.
        let t = create_task(&app, "keep", None).unwrap();
        let wt = PathBuf::from(&t.path);
        git(&wt, &["branch", "-m", "mine"]).unwrap();
        assert!(git(&wt, &["config", "--get", "branch.mine.gterminal-base"]).is_ok(), "git carried the base over");
        assert_eq!(info(&wt).unwrap().base, None);
        assert!(remove_task(&wt, true).is_err());
        assert!(wt.exists());
        assert!(app.join("a.txt").exists());
    }

    /// What finishing a task meets on Windows: the session's shell still
    /// has the folder as its current directory for a moment after it was
    /// told to end. The removal waits for it rather than failing.
    #[cfg(windows)]
    #[test]
    fn a_folder_still_in_use_for_a_moment_is_waited_for() {
        if !have_git() {
            return;
        }
        let (_s, app) = repo("busy");
        let wt = PathBuf::from(create_task(&app, "busy", None).unwrap().path);
        let mut child = Command::new("cmd").args(["/c", "ping -n 30 127.0.0.1 >nul"]).current_dir(&wt).spawn().unwrap();
        let pid = child.id();
        let killer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            let _ = Command::new("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
        });
        remove_task(&wt, false).unwrap();
        killer.join().unwrap();
        let _ = child.wait();
        assert!(!wt.exists());
    }

    #[test]
    fn the_base_moving_on_is_not_the_tasks_work() {
        if !have_git() {
            return;
        }
        let (_s, app) = repo("base");
        let t = create_task(&app, "feature", None).unwrap();
        let wt = PathBuf::from(&t.path);
        std::fs::write(app.join("other.txt"), "main moved on\n").unwrap();
        git(&app, &["add", "."]).unwrap();
        git(&app, &["commit", "-q", "-m", "main"]).unwrap();
        assert_eq!(info(&wt).unwrap().changed, 0);
        assert!(changes(&wt).unwrap().is_empty());
    }

    #[test]
    fn outside_a_repo_there_is_nothing() {
        let dir = std::env::temp_dir().join(format!("gt-norepo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Temp is not inside a repo on any machine this runs on; if it ever
        // were, info would be Some and this would say so.
        assert!(info(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
