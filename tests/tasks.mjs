// Agent tasks (src/tasks.ts, core git.rs): what a session says about its repo,
// finding a task's sessions, the finish warning, diff colouring, and that
// both windows are wired to them. Run: node tests/tasks.mjs
import { readFileSync } from "node:fs";
import { diffLines, finishWarning, gitInfoStale, gitLook, GIT_INFO_MS, isInside, isTask, lineCounts, rememberSetup, sessionsIn, setupFor, statusWord, TASK_AGENTS } from "../src/tasks.ts";

let failed = 0;
function check(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`}`);
}

const repo = (branch, changed = 0, base = null) => ({ root: "C:\\src\\app", repo: "app", main: "C:\\src\\app", branch, changed, base });

// ── the row's chip ─────────────────────────────────────────────────────
check("no repo, no chip", gitLook(null), null);
check("a branch with nothing changed", gitLook(repo("main")), { text: "main", count: "", task: false, tip: "app · main · no changes" });
check("changes are counted", gitLook(repo("main", 3)).count, "3");
check("one file is one file", gitLook(repo("main", 1)).tip, "app · main · 1 file changed");
check("a task drops its prefix and says it is one", gitLook(repo("gt/fix-login", 2, "main")), { text: "fix-login", count: "2", task: true, tip: "app · gt/fix-login (a task) · 2 files changed since main" });
check("an untouched task still names its base", gitLook(repo("gt/x", 0, "main")).tip, "app · gt/x (a task) · no changes since main");
check("only gt/ branches are tasks", [isTask(repo("gt/a")), isTask(repo("feature/gt/a")), isTask(repo("gta")), isTask(null)], [true, false, false, false]);

// ── a task's sessions ──────────────────────────────────────────────────
check("inside, whatever the case and slashes", isInside("c:/SRC/app.worktrees/fix/web", "C:\\src\\app.worktrees\\fix\\"), true);
check("the folder itself", isInside("C:\\src\\app.worktrees\\fix", "C:\\src\\app.worktrees\\fix"), true);
check("a sibling with a longer name is not inside", isInside("C:\\src\\app.worktrees\\fix-two", "C:\\src\\app.worktrees\\fix"), false);
check("an empty root holds nothing", isInside("C:\\src", ""), false);
check("sessions in the task, and only those", sessionsIn("C:\\w\\fix", [{ id: 1, cwd: "C:\\w\\fix" }, { id: 2, cwd: "C:\\w\\fix\\src" }, { id: 3, cwd: "C:\\w\\fix2" }, { id: 4 }]), [1, 2]);

// ── finishing ──────────────────────────────────────────────────────────
const left = (uncommitted, unmerged) => ({ uncommitted, unmerged, branch: "gt/x", base: "main" });
check("nothing lost, nothing to warn of", finishWarning(left([], 0)), "");
check("uncommitted files are named as a loss", finishWarning(left(["a", "b"], 0)), "This task has 2 files not committed. Finishing it deletes that work for good.");
check("commits not in the base are named as a loss", finishWarning(left([], 1)), "This task has 1 commit not in main. Finishing it deletes that work for good.");
check("both", finishWarning(left(["a"], 3)), "This task has 1 file not committed and 3 commits not in main. Finishing it deletes that work for good.");
check("a base it cannot name", finishWarning({ uncommitted: [], unmerged: 2, branch: "gt/x" }), "This task has 2 commits not in its base. Finishing it deletes that work for good.");

// ── review ─────────────────────────────────────────────────────────────
const diff = "diff --git a/a.txt b/a.txt\nindex 1..2 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1,2 @@\n one\n-two\n+2\n+three\n";
check("a diff's lines are told apart", diffLines(diff).map((l) => l.kind), ["head", "head", "head", "head", "hunk", "ctx", "del", "add", "add"]);
check("--- and +++ headers are not removals and additions", diffLines(diff).slice(2, 4).map((l) => l.kind), ["head", "head"]);
check("CRLF diffs too", diffLines("@@ -1 +1 @@\r\n-a\r\n+b\r\n").map((l) => [l.kind, l.text]), [["hunk", "@@ -1 +1 @@"], ["del", "-a"], ["add", "+b"]]);
check("a new file, as core writes it", diffLines("new file\n--- /dev/null\n+++ b/x\n@@ -0,0 +1,1 @@\n+x\n").map((l) => l.kind), ["head", "head", "head", "hunk", "add"]);
check("status words", ["A", "M", "D", "R", "?", "X"].map(statusWord), ["added", "modified", "deleted", "renamed", "new", "X"]);
check("line counts", [lineCounts({ path: "a", status: "M", added: 3, removed: 1 }), lineCounts({ path: "b", status: "M", added: null, removed: null })], ["+3 −1", "binary"]);

// ── setup commands ─────────────────────────────────────────────────────
const cfg = {};
check("none remembered", setupFor(cfg, "C:\\src\\App"), "");
rememberSetup(cfg, "C:\\src\\App", "  npm ci ");
check("remembered per repo, case aside", setupFor(cfg, "c:\\SRC\\app"), "npm ci");
rememberSetup(cfg, "C:\\src\\app", " ");
check("forgotten when blank", [setupFor(cfg, "C:\\src\\app"), cfg.task_setup], ["", {}]);

// ── asking git ─────────────────────────────────────────────────────────
check("asked when never asked", gitInfoStale(undefined, "C:\\a", 0), true);
check("not again within the interval", gitInfoStale({ cwd: "C:\\a", at: 1000 }, "C:\\a", 1000 + GIT_INFO_MS - 1), false);
check("again after it", gitInfoStale({ cwd: "C:\\a", at: 1000 }, "C:\\a", 1000 + GIT_INFO_MS), true);
check("at once when the folder changes", gitInfoStale({ cwd: "C:\\a", at: 1000 }, "C:\\b", 1001), true);

// ── both windows agree ─────────────────────────────────────────────────
const gitRs = readFileSync(new URL("../src-tauri/core/src/git.rs", import.meta.url), "utf8");
const rsAgents = [...gitRs.match(/pub const AGENTS[^;]+;/)[0].matchAll(/\("([a-z]+)", "([^"]+)"\)/g)].map((m) => [m[1], m[2]]);
check("the same agents offered as core knows", TASK_AGENTS, rsAgents);
check("the same task prefix", gitRs.includes('pub const TASK_PREFIX: &str = "gt/";'), true);
check("setup is keyed the same way", /config\["task_setup"\]\[repo\.to_lowercase\(\)\]/.test(gitRs), true);

// ── wiring: the classic window ─────────────────────────────────────────
const main = readFileSync(new URL("../src/main.ts", import.meta.url), "utf8");
const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
const lib = readFileSync(new URL("../src-tauri/src/lib.rs", import.meta.url), "utf8");
const has = (name, re, src = main) => check(name, re.test(src), true);
has("the + menu offers a new task", /label: "New agent task…", action: \(\) => openTaskPage\(\{ kind: "new" \}\)/);
has("a session in a repo offers review", /isTask\(repo\) \? "Review and finish task…" : "Review changes…"/);
has("the sidebar row shows the chip", /gitLook\(gitInfos\.get\(id\)\?\.info\)/);
has("a task's chip says task, not its name again", /name\.textContent = git\.task \? "task" : git\.text;/);
has("the sidebar redraws when git info changes", /const sig = JSON\.stringify\(\[.*gitOn\(\) \? \[\.\.\.gitInfos\]/);
has("a task's tab shows its count", /const show = !!look\?\.task && !!look\.count;/);
has("git is asked on a timer", /setInterval\(\(\) => void refreshGitInfo\(\), \d+\)/);
has("one git call per folder", /asked\.get\(cwd\.toLowerCase\(\)\)/);
has("hidden windows do not ask git", /if \(gitAsking \|\| !gitOn\(\) \|\| document\.hidden\) return;/);
has("starting uses core", /invoke<StartedTask>\("task_start"/);
has("the task's shell runs the launch line", /createTab\(undefined, undefined, started\.path, name\.value\.trim\(\), undefined, undefined, started\.command \|\| undefined\)/);
has("the setup is remembered", /rememberSetup\(config, started\.repo, setup\.value\)/);
has("finishing asks before it acts", /if \(!armed\) \{[\s\S]{0,400}task_leftovers/);
has("forced only when the warning was shown", /const force = !!finishWarning\(armed\);/);
has("its sessions are the ones inside it", /sessionsIn\(info\.root, all\)/);
has("Escape closes the page", /if \(taskOpen\(\)\) \{\s*e\.preventDefault\(\);\s*closeTaskPage\(\);/);
has("the page is in the markup", /<div id="task-page">/, html);
has("and History and Settings close it", /function openHistory\(\) \{[\s\S]{0,120}remove\("task-on"\)/);
for (const c of ["git_info", "task_start", "task_leftovers", "task_finish", "git_changes", "git_diff"]) {
  has(`${c} is registered`, new RegExp(`^\\s+${c},$`, "m"), lib);
}
has("finish refuses before it kills anything", /fn task_finish[\s\S]{0,700}if !force && !left\.none\(\)[\s\S]{0,300}Request::Kill/, lib);

// ── wiring: the GPU window ─────────────────────────────────────────────
const gpu = readFileSync(new URL("../proto/gpui-client/src/main.rs", import.meta.url), "utf8");
const page = readFileSync(new URL("../proto/gpui-client/src/taskpage.rs", import.meta.url), "utf8");
const gtasks = readFileSync(new URL("../proto/gpui-client/src/tasks.rs", import.meta.url), "utf8");
has("the GPU window's + menu offers a new task", /\("New agent task…"\.to_string\(\), MenuAction::NewTask\(None\)\)/, gpu);
has("and its tab menu offers review", /if tasks::is_task\(&repo\) \{ "Review and finish task…" \} else \{ "Review changes…" \}/, gpu);
has("the GPU sidebar row shows the chip", /tasks::git_look\(self\.git_infos\.get\(&t\.focused\)/, gpu);
has("the GPU review is titled by the tab's shown name", /let title = self\.tab_of\(id\)[^\n]*self\.title_of\(t\)/, page);
has("the GPU task page takes the keys", /let own_focus = [^;]*self\.task\.is_some\(\)/, gpu);
has("a GPU row's buttons sit over its end, taking no room", /\.absolute\(\)\s*\.right\(px\(6\.0\)\)[\s\S]{0,500}\.invisible\(\)\s*\.group_hover\(SharedString::from\(format!\("side-row-\{n\}"\)\), \|s\| s\.visible\(\)\)/, gpu);
check("nothing in the GPU window changes display on hover (a panic)", /(group_)?hover\([^\n]*\|s\| s\.(hidden|flex|block)\(\)/.test(gpu + page), false);
has("and the GPU one too", /\.when\(g\.task, \|d\| d\.child\([^\n]*\.child\("task"\)\)\)/, gpu);
has("a GPU task tab shows its count", /\.filter\(\|g\| g\.task && !g\.count\.is_empty\(\)\)/, gpu);
has("git is asked as the list arrives", /fn apply_list\(&mut self, list: &Value, cx: &mut Context<Self>\) \{\s*self\.refresh_git\(cx\);/, gpu);
has("and off the window's thread", /fn refresh_git[\s\S]{0,1600}background_executor\(\)[\s\S]{0,600}git::info\(/, page);
has("the page takes the keys, not a pane", /self\.history\.is_none\(\) && self\.task\.is_none\(\) => p\.view/, gpu);
has("the GPU window starts tasks through core", /git::start_task\(&request\)/, page);
has("and remembers the setup command", /git::remember_setup\(&mut config, &started\.task\.repo, &setup\)/, page);
has("the GPU window finishes through core", /git::remove_task\(std::path::Path::new\(&root\), force\)/, page);
has("forced only when it warned", /Finish::Armed \{ warn, ids, \.\. \} => \{\s*let force = !warn\.is_empty\(\);/, page);
has("finishing asks first", /Finish::Idle \| Finish::Failed\(_\) => \{[\s\S]{0,600}git::task_leftovers/, page);
// The GPU window's words are the app's: the same sentences in both.
for (const w of [": nothing left to review.", "Finishing it deletes that work for good.", " (a task)", "no changes", "not committed", "not in ", "its base"]) {
  const both = (gtasks + page).includes(w) && (readFileSync(new URL("../src/tasks.ts", import.meta.url), "utf8") + main).includes(w);
  check(`both windows say "${w}"`, both, true);
}
check("the same green for additions", /--add: #98c379;/.test(readFileSync(new URL("../src/styles.css", import.meta.url), "utf8")) && /pub const ADD: u32 = 0x98c379;/.test(gtasks), true);

// ── the CLI ────────────────────────────────────────────────────────────
const cli = readFileSync(new URL("../src-tauri/cli/src/main.rs", import.meta.url), "utf8");
has("the CLI starts tasks", /"task" =>/, cli);
has("the CLI starts them through core", /git::start_task\(/, cli);

if (failed) {
  console.log(`${failed} task test(s) failed`);
  process.exit(1);
}
console.log("all task tests passed");
