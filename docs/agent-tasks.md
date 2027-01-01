# Agent tasks: design for step 4

The spec is `orch/FEATURES.md`, items 6 (a worktree per task) and 7
(lightweight review). Step 1's doc is docs/agent-status.md.

## What a task is

A branch `gt/<name>` checked out in its own worktree beside the repo, at
`<repo>.worktrees\<name>`, with an agent started in it. Beside the repo,
not inside it: a worktree inside would show up in the repo's own status and
in every tool that walks the folder.

The branch it started from is kept in the repo's git config,
`branch.gt/<name>.gterminal-base`, not in a file of GTerminal's: a task
then survives anything GTerminal forgets, `git worktree list` shows the
rest, and the entry goes when the branch does.

The `gt/` prefix is what marks a branch as GTerminal's. Finishing a task
only ever deletes a `gt/` branch.

## Where it lives

All the git is in core (`src-tauri/core/src/git.rs`). It calls the `git`
the user has installed, with no console window. The window's commands, the
GPU window and `gterminal-cli task` all call the same functions:

- `info`: a folder's repo, branch, main tree and how many files changed.
- `start_task`: the worktree and branch, the `.env` files copied, and the
  line to type into the new session.
- `task_leftovers`: what finishing would lose.
- `remove_task`: the worktree and its branch, refused without `force`
  while anything would be lost.
- `changes` / `diff`: review.

The daemon knows nothing of git, as it knows nothing of agents.

## Starting one

"New agent task…" is on the + menu. "New agent task from here…" is on a
session's menu when the session is in a repo. Both windows ask for:

- **Repository**: any folder in it. It defaults to the current session's
  repo.
- **Name**: made into the branch and folder name (`Fix the login bug!` →
  `fix-the-login-bug`). A name already taken, as a branch or a folder, is
  refused rather than reused.
- **Agent**: Claude Code, Codex, OpenCode, or just a shell.
- **Prompt**: the agent's first message. Quoted for the session's shell
  (PowerShell, cmd or WSL), with newlines made spaces.
- **Start from**: the base branch. It defaults to the branch the repo is on.
- **Setup command**: `npm install` and the like. It runs in the worktree
  before the agent and is remembered per repo, in config `task_setup`.
- **Copy the .env files**: git leaves out files it ignores, so a new
  worktree has none of them, and most projects will not run without. The
  `.env*` files at the repo's top are copied, unless the worktree already
  has one (a tracked `.env.example`, say).

What is typed into the session:

| Agent | Line |
|---|---|
| Claude Code | `claude '<prompt>'` |
| Codex | `codex '<prompt>'` (Codex docs: the prompt starts the TUI's session) |
| OpenCode | `opencode --prompt '<prompt>'` (*test*: stated by copies of its docs, not yet checked against opencode.ai or a real opencode) |
| Just a shell | nothing but the setup command |

## Seeing it

Each open session in a repo shows its branch in its sidebar row, and how
many files it changed. A task is marked ⎇, and its branch is shown without
the `gt/`. The row's tooltip says it all: `app · gt/fix-login (a task) · 2
files changed since main`. A task's tab shows the count too, and for every
session in a repo the tab's label carries the tooltip.

Git is asked about each session every 5 seconds, and at once when its
folder changes. It is asked once per folder however many tabs share it,
only while the window is visible, and off the GPU window's thread. It can
be turned off with Settings > Agents > Repo and branch on sessions.

For a task, changes are counted against where it left its base (`git
merge-base`). What the agent committed counts as well as what it has not.
The base moving on since then does not count. Elsewhere, changes are
counted against HEAD. Files git ignores never count, so copied `.env`
files do not either.

## Review

"Review changes…" (or "Review and finish task…") on a session's menu opens
a page listing the changed files with their status and line counts.
Clicking a file shows its diff, read-only. A file git does not track yet is
shown whole, as added. Open takes the file to the editor (Settings >
Editor), as a file link in the terminal does.

Commits, merges and pull requests are left to git, the editor or the
agent.

## Finishing

On the review page, for a task only. The first click says what it would
cost:

- Nothing lost: "Nothing is lost: everything is committed and in main.
  This ends 1 session and removes … and the branch gt/…".
- Work lost: "This task has 2 files not committed and 1 commit not in
  main. Finishing it deletes that work for good." The button then reads
  "Delete the work and finish", in red.

The second click ends every session whose folder is inside the worktree
(at once, not with the grace period a closed tab gets, since their folder
is about to go). Then it removes the worktree and the branch.

Windows keeps a folder while any process has it as its current directory,
and ended shells take a moment to let go. git then unregisters the
worktree but leaves the folder. So `remove_task` deletes what is left
itself, and keeps trying for a few seconds. A test
(`a_folder_still_in_use_for_a_moment_is_waited_for`) holds a folder open
with a real process to check this.

## The command line

`gterminal-cli task new|changes|diff|finish`, in docs/cli.md. `task new`
uses the setup command the window remembered, but never writes the config,
which the window owns. `task finish` refuses with exit code 1, and ends
nothing, while work would be lost; `--force` goes ahead. These are what a
lead agent uses in step 5.
