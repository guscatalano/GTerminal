# The command line: gterminal-cli

`gterminal-cli.exe` drives GTerminal's sessions from a prompt or a script:
list them, start one, type into it, read it as text, wait for its agent,
and end it. It is a separate program from `gterminal.exe` because that is
a window app, and Windows gives a window app no console to print to.

It talks to the session daemon over its socket, as the windows do
(docs/daemon-protocol.md), and never starts a daemon itself: with
GTerminal not running it says so and exits with 1.

```
gterminal-cli ls [--json]
gterminal-cli new [--cwd <dir>] [--name <name>] [--shell <shell>] [-- <command>...]
gterminal-cli send <id> <text> [--enter]
gterminal-cli read <id> [--lines <n>]
gterminal-cli wait <id> [--state blocked,done] [--timeout 10m]
gterminal-cli report --state <state> [--agent <name>] [--message <text>] [--id <id>]
gterminal-cli name <id> [<name>]
gterminal-cli kill <id> [--now]
gterminal-cli task new --name <name> [--cwd <dir>] [--agent claude|codex|opencode|shell]
gterminal-cli task changes <id> [--json]
gterminal-cli task diff <id> [<file>]
gterminal-cli task finish <id> [--force]
```

(`task new` also takes `[--base <branch>] [--setup <command>] [--no-env]
[--json] [--prompt <text> | -- <prompt>...]`.)

A session is its number, as `ls` shows it, or its name. A name two
sessions share is refused rather than guessed.

| Exit code | Means |
|---|---|
| 0 | Done; for `wait`, the state was reached (and is printed) |
| 1 | An error, said on stderr |
| 2 | `wait` timed out |
| 3 | `wait`: the session ended, was closed, or does not exist |

## The commands

- **`ls`**: one line per session: number, name, state, agent, folder and
  what is running. The state is the agent's when one reports (`working`,
  `blocked`, `done`, `idle`, `unknown`), else the session's own: `open`
  (a window has it), `detached`, `closing` (closed, in its undo window) or
  `ended`. `--json` prints the daemon's list as it is.
- **`new`**: starts a session and prints its number. The command (after
  `--`, which PowerShell drops, so the words left over count too) is run
  once the shell is ready. The session is headless: no window
  opens, and it runs anyway; open it from the sidebar's Detached list to
  watch it. `--name` names it, as a rename in the window does. The shell
  gets the command as one line: a word with a space in it is quoted
  again (`-- claude "fix the test"` stays two words), and a single word
  is the whole line as given (`new "git log -3"`).
- **`send`**: types `text` into the session, as if at its keyboard.
  Several words are joined with spaces (`send 3 echo hi`).
  `--enter` presses Enter after it.
- **`read`**: what the session shows, as plain text with no escape codes:
  its screen, or with `--lines N` its last N lines including scrollback.
  A full-screen program (Claude Code, an editor) reads as its screen
  looks now. The output is played through a terminal emulator at the
  session's own size, so cursor movement and redraws come out as the
  text they leave behind.
- **`wait`**: blocks until the session's agent is in one of the states
  given (default `blocked,done`; PowerShell turns that into two
  arguments unquoted, which works as well), and prints it. Returns at once if it
  already is. Changes are pushed by the daemon (`subscribe`), not polled
  for. `--timeout` takes `90s`, `10m`, `2h` or a number of seconds.
- **`report`**: sets what the agent in a session is doing, for a script
  that is its own agent (docs/agent-status.md). From inside a session it
  finds the session by itself (`GTERMINAL_SESSION`); elsewhere pass `--id`.
  `--agent` defaults to `script`; `none` as the state clears it.
- **`name`**: names a session, or with no name clears it.
- **`kill`**: closes the session as closing a tab does: into its undo
  window, from which the sidebar can still reopen it. A second `kill`,
  or `--now`, ends it at once.

### Tasks

A task is an agent working on a branch of its own, in its own worktree
(docs/agent-tasks.md), so several can work on one repo at once without
touching each other's files.

- **`task new`**: makes a branch `gt/<name>` from `--base` (default: the
  branch `--cwd` is on; `--cwd` defaults to here) in a worktree beside the
  repo, at `<repo>.worktrees\<name>`, copies the repo's `.env` files in
  (unless `--no-env`), and starts a headless session there, named, that
  runs the setup command and then the agent with the prompt. Prints the
  session's number (with `--json`, the worktree, branch and all). The
  setup command defaults to the one the window remembered for the repo.
- **`task changes`**: the files a session's folder changed, one per line
  with its status and line counts. For a task, against where it left its
  base, so its commits count as well as what is not committed yet;
  elsewhere, against HEAD.
- **`task diff`**: those changes as a diff, one file or all of them.
- **`task finish`**: ends the task's sessions and removes its worktree and
  branch. Refused, with nothing ended, while files are uncommitted or
  commits are not in its base; `--force` deletes them anyway. Only ever a
  `gt/` branch.

## For example

Start Claude Code on a task, wait for it to need you or finish, and show
what it says:

```
$id = gterminal-cli new --cwd C:\src\api --name api-fix -- claude "fix the failing test"
gterminal-cli wait $id --timeout 30m
gterminal-cli read $id --lines 40
```

The same on a branch of its own, reviewed, then finished once merged:

```
$id = gterminal-cli task new --cwd C:\src\api --name "fix flaky test" --prompt "fix the failing test"
gterminal-cli wait $id --timeout 30m
gterminal-cli task changes $id
gterminal-cli task diff $id
git -C C:\src\api merge gt/fix-flaky-test
gterminal-cli task finish $id
```

## Where it is

The Store and MSIX packages put `gterminal-cli` on PATH (an execution
alias), so it runs from any prompt once GTerminal is installed. With the
MSI or setup.exe it is not included yet: build it with `cargo build
--release -p gterminal-cli` in src-tauri.

## Which daemon

The one in this build's state folder, or `GTERMINAL_DIR` when set, which
every session's shell has: run inside a GTerminal tab, it reaches the
daemon that tab belongs to. An older daemon that does not offer `name` or
`subscribe` (its list's `can`) is told apart, and the commands that need
them say so instead of failing oddly.
