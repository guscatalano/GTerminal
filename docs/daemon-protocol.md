# The daemon outlives the app that started it

Sessions live in the daemon, so the daemon is deliberately hard to kill:
closing every window leaves it running, and it only exits when its last
session is gone. That is the whole point of the design — and it means an
update replaces `gterminal.exe` while the *old* daemon keeps serving.

A new window then talks to an old daemon. Every release that adds a
request has this problem, and 0.7.0 is the first one where it showed:
`peek` (reading an ended session's output without resurrecting it) is
answered by an older daemon with `{"ok":false,"error":"bad request"}`, so
the preview says "Its saved output could not be read" and the user has no
way to know why, or what to do about it.

Nothing is broken by this — the daemon refuses unknown requests and keeps
the connection, which it has always done. The gap is that the window
cannot tell the difference between "this session has no output" and "the
daemon I am talking to is too old to tell me", and neither can the person
reading the screen.

## What this adds

**The daemon says who it is.** The `list` reply carries three more
fields: `protocol` (an integer, bumped when a request is added),
`version` (the daemon binary's version), and `pid`. Old daemons omit
them, and a missing `protocol` is exactly the signal that matters: it
means "older than the first version that reported anything".

**The window says so, once, and offers the remedy.** A notice, not a
modal: the app works, one feature does not. It names what is stale and
what restarting costs, because restarting is not free — the shells in
that daemon end. Their scrollback and folders survive (they come back as
ended sessions), but running programs do not.

**Restarting is offered rather than done.** The window knows the pid, so
it can stop that exact process and let the next request start a fresh
one. It must never do that on its own: a background service quietly
restarting itself is how someone loses an `ssh` session they were in the
middle of.

When the daemon has *no* live shells, restarting costs nothing, and the
notice should say that instead — it is the difference between "you will
lose four shells" and "this is free".

## Verbs added since, and how they avoid the same trap

Requests have been added without bumping `protocol`, because a bump
marks every daemon now running as stale and shows its user a restart
notice — for a feature that only helps the update *after* this one. They
are advertised in the `list` reply's `can` array instead, which is
additive: a daemon too old to know them omits it, and an absent list
means "assume nothing".

- **`shutdown`** — stand down, immediately or once the last live shell
  has gone. See the comment on the request itself.
- **`send`** — type into a session addressed by id, without attaching.
  `write` goes to whatever the connection attached to, and attaching
  takes the session away from the window that had it open; that rule is
  right for two windows and exactly wrong for the remote-control page,
  which must be able to send one Ctrl-C without pulling a tab out from
  under the person at the keyboard. Unlike `write`, it answers: the
  caller is over a network and has to be able to tell "typed into a
  shell" from "went nowhere".
- **`observe`** — receive a session's output without taking it. The
  connection is sent everything the session has (its scrollback, plus
  whatever a full-screen program is currently holding on the alternate
  screen) and then every chunk as it arrives, in the same
  `{"ev":"data"}` shape `attach` uses. It does not touch the
  attachment, so a phone watching a session cannot take it out of the
  window on the desk.

  The reason it cannot be built on `peek` is the ring. The ring
  deliberately keeps nothing that a program drew after it took over the
  screen — thousands of repaints are not scrollback — so a watcher
  polling `peek` sees nothing at all while any full-screen program is
  running. An observer is fed the pty directly and sees the repaints
  too.

- **`report`** and **`seen`** — what a coding agent in a session says it
  is doing, and a window saying the person has looked
  (docs/agent-status.md). `report` carries the session id, the agent's
  name, a state (`working`, `blocked`, `done`, `idle`, `unknown`, or
  `none` to clear it), and optionally a conversation id, a message and
  the reporter's pid. From the pid the daemon finds the agent's process -
  the reporter's ancestor whose parent is the session's shell - and
  clears the state when it ends, so an agent killed mid-turn does not
  stay "working". `seen` turns `done` into `idle` and nothing else. The
  state appears as `agent` on the session in `list`, and only there: the
  daemon does not interpret it. Every shell is started with
  `GTERMINAL_SESSION` set to its session id and `GTERMINAL_DIR` to the daemon's state folder, which is how a reporter
  inside it knows where to send.

A daemon too old for any of these answers `{"ok":false,"error":"bad request"}`
and keeps the connection, which is the behaviour this whole document is
about. The caller reports that rather than swallowing it.

## A command on create

`create` takes an optional `command`. It is held in the session's
`pending_input` and written the moment the shell's prompt hook reports
a working directory - the first point at which the shell can take
input, since bytes written while ConPTY is still initialising are
dropped. It is executed, not pre-typed: a carriage return is appended.
Blank is ignored. Tested in `tests/lifecycle.ps1`, where the marker has
to appear twice - once echoed as the command, once printed as its
output - because once means it was typed and never ran.

## The prompt hook, and what survives a profile

Everything that knows where a shell *is* comes from one hook, wrapped
around `prompt` by the `-Command` that runs after the profile has
loaded. It emits the folder on every prompt; tab titles follow it,
command blocks are cut on it, and a template's run-on-open command is
delivered the first time it fires. `tests/prompt.ps1` drives a real
shell through four profiles and asks each one question - did a prompt
report a folder:

- **No profile.** Reports. The baseline.
- **A profile that replaces `prompt`** - oh-my-posh, Starship, a
  hand-written one. Reports. The hook takes `$function:prompt` as it is
  *after* the profile, so a custom prompt is called from inside the
  hook, not instead of it. This is the ordinary case and it is fine.
- **A profile that throws.** Reports. The hook is installed by a
  separate command and a profile that dies part-way does not take it
  down.
- **`prompt` redefined from inside a running session** - a tool's init
  line pasted at the prompt, `function prompt { ... }` typed by hand.
  **Stops reporting.** The hook is a wrapper and a redefinition
  replaces the wrapper wholesale. Run-on-open is unaffected (its cwd
  report fired before), but titles stop following `cd` and blocks stop
  being cut from that point on. This is the one case, and it is named
  here rather than guessed at.

- **`name`** — `{cmd:"name", id, name}` names a session, or clears its
  name with `null`. The daemon keeps it with the session (checkpointed,
  so it outlives a reboot) and lists it as `name`; both windows send a
  rename here, and show a name given elsewhere when they have none of
  their own. Names that lived only in a window are handed over once, and
  only to a session the daemon has no name for, so a rename on the
  command line is not undone by a window.
- **`subscribe`** — keeps the connection open and pushes, for every
  session, `{"ev":"agent","id","agent"}` when its agent's state changes,
  `{"ev":"name","id","name"}` when it is renamed, `{"ev":"closing","id"}`
  when it is closed into its undo window, and `{"ev":"gone","id"}` when it
  ends. Replied to with `{"ok":true}` first, under the same lock
  the events are sent from, so no event can arrive ahead of the reply.
  It is what `gterminal-cli wait` waits on instead of polling
  (docs/cli.md).

`create` also takes `headless: true`, for a session started with no
window to show it. A shell under ConPTY opens by asking where the cursor
is and does nothing until it is answered - normally by the window, on
attach. A headless session is answered by the daemon instead, once, while
no window has it; its output then counts as delivered, so a window that
opens it later replays the question as a recording and does not answer
it a second time.

## The token

Every connection presents the daemon's token once, on its first line,
as a `token` field alongside the command — or as a line holding nothing
else, which the daemon authorises and answers with silence, for callers
that build their first request as text. A connection that presents the
wrong token, or none, is answered `{"ok":false,"error":"unauthorized"}`
and closed.

The token is 160 bits from the system generator, written to
`daemon.token` in the state directory before the port file exists, so a
client that can find a port can always find the token that goes with
it. The check is therefore "can you read this file", which is the
question NTFS already answers for everything else in that directory:
no for another user, and no for a process that cannot see this profile.

It is checked once per connection rather than per line. A connection
that has attached carries a keystroke per line after that, and forty
bytes of hex in front of each one would be paying for the check on the
path this app measures in milliseconds.

A named pipe with a user ACL would say the same thing more idiomatically
and remains the better end state. This is the part of it that does not
require rewriting every socket in `mux.rs`, and it closes the hole that
mattered: loopback TCP is reachable by anything on the machine,
including a sandboxed process that cannot read a byte of the profile.

## Deliberately not doing

**Handing PTYs to the new daemon.** A real handoff — passing pty handles
between processes so shells survive the upgrade — is the only way to make
this invisible, and it is a large amount of Windows-specific machinery
for a problem measured in one notice per update.

**Auto-restarting when idle.** Tempting, and safe by the argument above,
but "safe" is judged from the daemon's view: a session with no live shell
may still be one the user is about to reopen, and a restart that renumbers
or drops anything while they are not looking is the kind of surprise this
app is supposed to avoid. If it is free, say so and let them press it.

## Test cases

Daemon (`tests/lifecycle.ps1`):

1. `list` reports a protocol number, a version string, and a pid.
2. The reported pid is the daemon's real process — kill *that* pid and
   the daemon is gone.
3. An unknown request is refused without breaking the connection: send
   nonsense, then `list` on the same connection and get a reply.
4. A restart via the reported pid brings the sessions back as ended ones,
   with their scrollback intact.

Daemon, `send` (`tests/lifecycle.ps1`):

11. `list` advertises `send` in its `can` array.
12. A `send` to a live session is answered, and the text reaches the
    shell — seen on the connection that is attached to it.
13. The attachment does not move: the window that had the session still
    has it afterwards. Only one of these two failing is the interesting
    bug, which is why both are checked.
14. A `send` to a session that does not exist is refused rather than
    silently discarded.

Daemon, `observe` (`tests/lifecycle.ps1`):

15. `list` advertises `observe` in its `can` array.
16. A session can be watched, and the window that had it still has it
    afterwards — the whole point of the verb being separate from
    `attach`.
17. Ordinary output reaches the watcher.
18. So does what a program draws on the alternate screen. This is the
    case the feature exists for: it was reported as an agent TUI
    rendering nothing in the phone view, and a watcher built on `peek`
    cannot ever pass it.
19. The ring, for contrast, still holds the ordinary output and still
    refuses to keep the repaints. If that ever flips, the ring has
    stopped being scrollback.
20. Watching a session that does not exist is refused.

Daemon, `report` and `seen` (`tests/lifecycle.ps1`; the rules themselves
are unit tests in `src-tauri/core/src/agent.rs`):

21. `list` advertises both in its `can` array.
22. A shell sees its own session id in `GTERMINAL_SESSION`.
23. A report appears as the session's `agent` in `list`.
24. Seeing a blocked agent leaves it blocked; a later report without a
    conversation id keeps the one already known.
25. `done` becomes `idle` once seen.
26. `none` clears it.
27. An unknown state, or a session that does not exist, is refused.
28. The watched process is the shell's child on the way up from the
    reporter, not the reporter.
29. When that process ends, with no report saying so, the state clears.
Frontend (`tests/daemon.mjs`), against `src/daemon.ts`:

5. A missing `protocol` means stale — that is what an old daemon looks
   like, and the case this exists for.
6. A lower protocol than the app needs is stale.
7. An equal protocol is not.
8. A *higher* protocol is not stale either: an older window talking to a
   newer daemon is not the failure being warned about, and nagging about
   it would be noise.
9. The notice names the daemon's version when it reports one, and says
   "an older version" when it does not — because that is precisely the
   case where it cannot say.
10. The notice distinguishes "nothing is running, so this is free" from
    "N shells will end", and counts only live shells: sessions that have
    already ended cost nothing to restart.
