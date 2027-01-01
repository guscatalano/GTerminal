# Agent status: design for step 1

The spec is `orch/FEATURES.md` ("GTerminal as an agent orchestrator"). This
document settles what it left open for its step 1 (per-session agent state,
hooks, a tab badge, exact resume), given two decisions made on 2026-12-28:

- **It ships in the release**, so hook installation runs on other people's
  machines and has to be reversible without touching anything of theirs.
- **It is multi-agent.** Claude Code first, and the shape must not be
  Claude's: Codex, OpenCode and Copilot CLI follow.

Facts about each agent were read from their current docs on 2026-12-28. The
ones marked *test* are not stated anywhere and are checked by hand before
the code relies on them.

## The state model

Per session: `none`, `working`, `blocked`, `done` (finished, not yet looked
at), `idle` (looked at), `unknown`. Plus the agent's name, its conversation
id and an optional short message ("needs permission for Bash").

The daemon stores it and knows nothing else: no agent names it interprets,
no git. A `report` request sets it; `list` returns it; a `seen` request turns
`done` into `idle`.

```json
{"cmd":"report","id":7,"agent":"claude","state":"blocked","conversation":"…","message":"…"}
{"cmd":"seen","id":7}
```

Both are advertised in `can` (`docs/daemon-protocol.md`), so an older daemon
is detected rather than sent requests it will reject.

**Done becomes idle when the window says so.** "You have looked" is window
state: the window sends `seen` when the session's tab is the active one in a
focused, visible window. The daemon never guesses it.

## Getting your attention (step 2)

What the windows do with the state, the same in the classic window and the
GPU window (src/agents.ts and proto/gpui-client/src/agents.rs, rule for
rule, and tested as such):

- **Toasts** when an agent starts waiting for you or finishes its turn,
  unless you are looking at it: its tab in front, in a window that is on
  screen and focused. A new question while already waiting is a toast too;
  the same state again is not, and nor is what a window finds when it opens:
  a state older than ten seconds was told by the window that was there.
  Settings, Agents: "Tell me when an agent
  needs me", on unless turned off, and only with Agent status on.
- **Ctrl+Shift+J** goes to the next tab whose agent needs you: waiting ones
  first, then finished ones, each oldest first. Pressed again, it walks on
  through them and comes back round. It focuses the agent's own pane in a
  split.
- **The sidebar** lists each tab once. Its agent's state is a dot on the
  corner of the row's shell badge: a spinner while it works, an orange ! when
  it waits for you, a blue ✓ when it finished, nothing once seen. Tabs whose
  agent waits for you move up under "Needs you", oldest first, with what it
  asks on a second line, and go back to their place once answered. A
  finished one stays where it is with "Finished at 4:47 PM" under it. The
  spinner and status marks an agent puts in front of its title (Claude
  Code's ✳ and ◐) are left off the tab's name: the dot already says it.
- **The tray**: a line in its tooltip ("Claude needs permission for Bash",
  "2 waiting for you, 1 finished") and a dot on its icon, red while one is
  waiting, blue when one has finished. Only sessions some window has open
  count: nothing marks a detached one seen, so it would keep the dot lit.
- **The phone page** shows the same badge on each session, while Agent
  status is on.

## How an agent reports: one small console program

`gterminal-report.exe`, a console binary in the workspace built on
`gterminal-core`'s client. Every agent's hook runs it; it reads what the
agent hands it, maps it to a state, sends `report`, and exits 0 within a
fixed budget (200 ms) whatever happened - no daemon, a bad payload, a
timeout. It must never slow or fail the agent.

- It finds its session from `GTERMINAL_SESSION`, which the daemon sets in
  every shell it starts. Hooks run as children of the agent, which runs in
  the shell, so the variable arrives without anything being configured.
  Outside GTerminal the variable is absent and the program exits at once.
- The mapping from each agent's events to states lives in `gterminal-core`
  as a plain function with tests, one table per agent: `--agent claude`,
  `--agent codex` and so on select it.
- A separate console exe because gterminal.exe is a GUI program, and
  because Claude's exec-form hooks on Windows need a real `.exe`. It is the
  CLI's executable later (spec item 4), brought forward.

- It also gets `GTERMINAL_DIR`, the daemon's state folder, and reads the
  port and token from there: the folder differs by channel and for an
  elevated window, and a reporter must not guess which daemon it belongs to.
- It reads one JSON value from stdin, not to the end of input, and drops a
  leading byte-order mark. Windows PowerShell 5.1 piping to a program sends
  a BOM and holds the pipe open; reading to the end there spent the whole
  budget.
- `GTERMINAL_REPORT_LOG=<file>` logs each step with its time, for finding
  out why a badge did not change.

Checked against Claude Code itself (2026-12-28, one `claude -p` with the
hooks in an exec-form `--settings` file): SessionStart (`source: startup`)
→ idle with the conversation id, UserPromptSubmit / PreToolUse /
PostToolUse → working, Stop → done, SessionEnd (`reason: other`) → none;
every payload carried the same `session_id`; each report took about 25 ms.
Exec form (`command` + `args`, no shell) works on Windows. Not yet seen for
real: PermissionRequest and the Notification types, which need an
interactive session - those rest on the documented payloads in the tests.

## Per agent

| | Claude Code | Codex CLI | OpenCode 2 | Copilot CLI |
|---|---|---|---|---|
| Mechanism | hooks, shipped as a plugin | hooks (`hooks.json`) | TUI plugin | hooks directory |
| working | UserPromptSubmit, PreToolUse, PostToolUse | UserPromptSubmit, PreToolUse, PostToolUse, PreModelRequest | `session.execution.started` | userPromptSubmitted, preToolUse, postToolUse |
| blocked | PermissionRequest; Notification `permission_prompt`, `elicitation_dialog`, `agent_needs_input` | PermissionRequest | `permission.asked`, `form.created` | permissionRequest; notification `permission_prompt`, `elicitation_dialog` |
| unblocked | the next PostToolUse / PreToolUse | the next PostToolUse / PreModelRequest (no "resolved" event) | `permission.replied`, `form.replied` | the next postToolUse |
| done | Stop, StopFailure | Stop | `session.execution.succeeded` / `failed` | agentStop |
| interrupted | Interrupt → idle | Interrupt → idle | `session.execution.interrupted` → idle | - |
| ended | SessionEnd → none | SessionEnd → none | process exit | sessionEnd → none |
| conversation id | `session_id` | `session_id` | `sessionID` | `sessionId` |
| resume | `claude --resume <id>` | `codex resume <id>` | `opencode -s <id>` | *unknown*: picker only |

Notes that change the design:

- **Claude's `Notification` is not one thing.** `idle_prompt` fires 60 s
  after a finished turn and must not mean blocked; the hook filters on
  `notification_type`. `PermissionRequest` fires immediately, where the
  `permission_prompt` notification waits about 6 s, so blocked shows at once.
- **Claude `/clear`** fires SessionEnd (`reason: clear`) then SessionStart
  (`source: clear`). Whether the `session_id` changes is *test*; the
  conversation id is overwritten on every SessionStart either way.
- **Does a plain question (AskUserQuestion) fire PermissionRequest or a
  Notification?** *test*.
- **Codex hooks are synchronous by default.** Ours are `async: true`.
  Codex makes the user review and trust non-managed hooks in `/hooks`
  before they run, which suits release: nothing runs unseen.
- **OpenCode 2 runs one shared server** for all clients, and server plugins
  do not have the tab's environment. The TUI plugin runs in the tab's client
  process, so it does. V1 plugins do not run in V2; only V2 is supported.
- **Hermes Agent** (core's `hooks::hermes`, from hermes-agent's source,
  v1.1.2): working on `pre_llm_call` and `on_tool_start`; blocked on
  `on_human_input_request` (kind `approval` → needs permission, `clarify` →
  has a question, `sudo` → needs a password) and `pre_approval_request`;
  back to working on `on_human_input_resolved` and `post_approval_response`;
  `on_session_end` is the end of every turn, not of the session: done, or
  idle when `interrupted`, done "stopped on an error" when `failed`;
  `on_session_finalize` and `on_session_reset` clear. A delegated subagent's
  events (a `parent_session_id`) say nothing. Conversation id: `session_id`.
- **Interactive Hermes, like OpenCode 2, runs one shared gateway** for every
  session, whose environment is whichever terminal started it. A session's
  client sends the gateway an allowlisted copy of its terminal's
  environment (`client_env`), and `terminal.client_env_passthrough` adds
  names to the allowlist; the plugin reads `GTERMINAL_SESSION` and
  `GTERMINAL_DIR` from there, never from the gateway's own environment.
  Since the reporter runs under the gateway, not in the tab, the daemon has
  no agent process to watch (`watching: null`): a Hermes that is killed
  keeps its last mark until the tab's next report or `seen`.
- **Gemini CLI became Antigravity (`agy`)**, whose hooks have no
  waiting-for-the-user event. It gets working and done only, and `blocked`
  is never claimed for it: "prefer unknown to a guess".

## Installing, removable, never touching theirs

Each agent gets GTerminal's hooks in a place that is GTerminal's own, so
removal deletes what was added and nothing else:

- **Claude Code:** a plugin (core's `claude_plugin.rs`). Settings → Keyboard
  and input → "Claude Code hooks" shows the exact change, then on a second
  click copies the reporter to `%USERPROFILE%\.gterminal\bin` (a Store
  install's own folder changes with each update), writes a local marketplace
  folder to `%USERPROFILE%\.gterminal\claude-plugin` (not AppData, which a
  package may redirect out of Claude's sight), and runs `claude plugin
  marketplace add <folder>` and `claude plugin install
  gterminal-agent-status@gterminal --scope user`. Removal is `claude plugin
  marketplace remove gterminal`, which uninstalls the plugin with it.
  GTerminal never edits `settings.json`; Claude's own commands record the
  plugin there (`enabledPlugins`, `extraKnownMarketplaces`), and removal
  leaves those two keys empty. Checked on a fresh Windows with Claude Code
  2.1.358: a hook of the user's own survived install and removal, `claude
  plugin validate` passes, and the plugin's hooks ran the reporter.
- **Hermes Agent:** a directory plugin (core's `hermes_plugin.rs`). Hermes
  takes shell hooks only from config.yaml, so GTerminal writes a plugin
  folder of its own, `<HERMES_HOME>\plugins\gterminal-agent-status` (Python:
  each event hands gterminal-report the JSON a shell hook would get, cut to
  the fields the state needs, never the prompt; in order, off the agent's
  thread), and runs `hermes plugins enable gterminal-agent-status
  --no-allow-tool-override` and `hermes config set
  terminal.client_env_passthrough`, adding the two names to whatever the
  list holds. Removal is `hermes plugins disable`, `hermes plugins remove`,
  and the two names taken out again. GTerminal never writes config.yaml
  itself. Checked on a fresh Windows with Hermes Agent v1.1.2: a name of the
  user's own in the list survived install and removal, both are idempotent,
  and the plugin reported working and blocked from a gateway session. Not
  yet checked from a Store (MSIX) install, whose writes under AppData may be
  redirected into the package, out of Hermes's sight.
- **Copilot CLI:** a file of our own in `%USERPROFILE%\.copilot\hooks\`.
- **OpenCode:** a file of our own in its global plugins folder (Windows path
  is *test*; the docs only say `~/.config/opencode`).
- **Codex:** user hooks live in one `hooks.json`, so ours are merged in and
  recognised by their command (the `gterminal-report` path); removal takes
  out exactly the entries with that command. If the file fails to parse it
  is left alone and the user is told.

Settings shows the exact change before making it, per agent, and only for
agents found on the machine.

## Knowing the agent died

Clear-on-crash needs the agent's process. The daemon knows each session's
shell pid. Every report carries the reporting program's pid; the daemon
walks its ancestors to the one whose parent is the session's shell - the
agent, whatever runs the hook in between - and waits on that process. When
it exits, the state goes to `none`. No agent cooperation needed, so a
killed agent with no SessionEnd still clears.

## Order of work

Done so far (PR #3): 1 to 4, Hermes Agent's table and plugin, and the GPUI window's badge, `seen` and Settings row - the daemon side, the reporter with Claude's table, and the window's badge, `seen` and exact resume (`claude --resume <id>`, `codex resume <id>`, `opencode -s <id>`, from the conversation id saved in the session's checkpoint).

1. Daemon: `GTERMINAL_SESSION`, `report`, `seen`, state in `list`, the
   agent-process watch; protocol doc and `can`. Tests in core.
2. `gterminal-report.exe` with the Claude mapping, tested on recorded
   payloads; the *test* items checked by hand against real Claude Code.
3. Window: the tab badge and `seen`; exact resume for Claude.
4. Claude plugin install and removal from Settings.
5. Codex, then OpenCode and Copilot: a mapping table and an installer each.
