// Agent status on a tab: what a coding agent in the session says it is
// doing (docs/agent-status.md). The daemon keeps the state and pushes it to
// the window that has the session; this is what the window makes of it.
//
// No DOM here, so the rules are testable: tests/agents.mjs.

export type AgentState = "working" | "blocked" | "done" | "idle" | "unknown";

export interface AgentInfo {
  agent: string;
  state: AgentState;
  conversation?: string;
  message?: string;
  since_ms: number;
}

/// The Settings switch. Off by default: the spec ships this as optional,
/// and a badge nobody asked for is clutter.
export function agentStatusEnabled(config: { agent_status?: boolean }): boolean {
  return config.agent_status === true;
}

const NAMES: Record<string, string> = {
  claude: "Claude",
  codex: "Codex",
  opencode: "OpenCode",
  copilot: "Copilot",
  agy: "Antigravity",
  hermes: "Hermes",
};

/// "claude" → "Claude". An agent this list does not know keeps the name it
/// gave, so a new one reads as itself rather than as nothing.
export function agentName(agent: string): string {
  return NAMES[agent] ?? agent;
}

export interface Badge {
  /// The state, as a class: `agent-working` and so on.
  cls: string;
  /// A glyph, so the state does not rest on colour alone.
  glyph: string;
  /// Said in full: the tooltip, and what a screen reader reads.
  label: string;
}

/// The tab's badge, or null for none.
///
/// Idle shows nothing: the agent finished and you have seen it, which is
/// the state that needs no attention, and a strip of tabs each wearing a
/// "nothing to see" mark is noise. Unknown does show - the agent is there
/// and not saying, and pretending otherwise would be a guess.
export function agentBadge(info: AgentInfo | null | undefined, enabled: boolean): Badge | null {
  if (!enabled || !info) return null;
  const who = agentName(info.agent);
  switch (info.state) {
    case "working":
      return { cls: "agent-working", glyph: "●", label: `${who} is working` };
    case "blocked":
      return { cls: "agent-blocked", glyph: "!", label: blockedLabel(who, info.message) };
    case "done":
      return { cls: "agent-done", glyph: "✓", label: `${who} finished` };
    case "unknown":
      return { cls: "agent-unknown", glyph: "?", label: `${who} is running; its state is not known` };
    default:
      return null;
  }
}

/// "Claude needs permission for Bash". An agent's own message often names
/// itself already ("Claude needs your permission to use Bash"), and saying
/// the name twice reads like a stutter.
function blockedLabel(who: string, message: string | undefined): string {
  if (!message) return `${who} is waiting for you`;
  return message.toLowerCase().startsWith(who.toLowerCase()) ? message : `${who} ${message}`;
}

/// Whether the window should tell the daemon this session has been seen,
/// turning "finished" into "idle". Only for the tab actually in front of
/// the person: active, in a window that is visible and focused. A tab that
/// is merely selected in a window behind a browser has not been looked at.
export function shouldMarkSeen(
  info: AgentInfo | null | undefined,
  enabled: boolean,
  where: { active: boolean; visible: boolean; focused: boolean },
): boolean {
  return enabled && info?.state === "done" && where.active && where.visible && where.focused;
}

const URGENCY: Record<AgentState, number> = { blocked: 4, done: 3, working: 2, unknown: 1, idle: 0 };

/// What a tab with several panes shows: the agent that most needs you. A
/// blocked agent in a side pane must not hide behind a working one in the
/// focused pane - that is precisely the one you would miss.
export function mostUrgent(infos: Array<AgentInfo | undefined>): AgentInfo | undefined {
  let best: AgentInfo | undefined;
  for (const i of infos) {
    if (i && (!best || URGENCY[i.state] > URGENCY[best.state])) best = i;
  }
  return best;
}
// ── attention: toasts, the jump, the sidebar ───────────────────────

/// The Settings switch for toasts. On unless turned off: agent status is
/// itself opt-in, and someone who turned it on has asked to be told.
export function agentNotifyEnabled(config: { agent_status?: boolean; agent_notify?: boolean }): boolean {
  return agentStatusEnabled(config) && config.agent_notify !== false;
}

/// A toast, or null for none, when a session's agent goes from `prev` to
/// `next`. Only a change into waiting or finished is worth one, and only
/// while you are not looking at that session: the tab in front, in a window
/// that is on screen and focused, has already told you. A blocked agent
/// asking something new (another permission) is a change too. An agent
/// this window has not seen before is news only if its state is fresh: a
/// window that attaches is handed every session's state as it stands, and
/// what was waiting or finished before it came was told by the window
/// that was there then.
export const TOAST_FRESH_MS = 10_000;
export function agentToast(
  prev: AgentInfo | undefined,
  next: AgentInfo | null | undefined,
  enabled: boolean,
  where: { active: boolean; visible: boolean; focused: boolean },
  tabTitle: string,
  nowMs: number = Date.now(),
): { title: string; body: string } | null {
  if (!enabled || !next) return null;
  if (next.state !== "blocked" && next.state !== "done") return null;
  if (!prev && nowMs - next.since_ms > TOAST_FRESH_MS) return null;
  if (prev && prev.state === next.state && (prev.message ?? "") === (next.message ?? "")) return null;
  if (where.active && where.visible && where.focused) return null;
  const title = agentBadge(next, true)?.label ?? agentName(next.agent);
  return { title, body: tabTitle };
}

/// The sessions that need you, in the order to go to them: waiting ones
/// first, then finished ones, each oldest first - the one left longest is
/// the one most likely forgotten.
export function needingYou<K>(entries: Array<[K, AgentInfo]>): K[] {
  const rank = (s: AgentState) => (s === "blocked" ? 0 : s === "done" ? 1 : 2);
  return entries
    .filter(([, i]) => i.state === "blocked" || i.state === "done")
    .sort((a, b) => rank(a[1].state) - rank(b[1].state) || a[1].since_ms - b[1].since_ms)
    .map(([k]) => k);
}

/// Where "Next agent that needs you" goes from `current`: the first in
/// needingYou's order, or the one after `current` when you are already on
/// one, so pressing it again walks the list and comes back round.
export function nextNeedingYou<K>(entries: Array<[K, AgentInfo]>, current: K | null): K | null {
  const order = needingYou(entries);
  if (!order.length) return null;
  const at = current === null ? -1 : order.indexOf(current);
  return order[(at + 1) % order.length];
}

/// The sidebar's "Needs you" group: the tabs whose agent is waiting for
/// you, the one left longest first. Finished ones stay where they are, with
/// a line saying so: they want a look, not an answer.
export function sideNeedsYou<K>(entries: Array<[K, AgentInfo]>): K[] {
  return needingYou(entries.filter(([, i]) => i.state === "blocked"));
}

/// How a sidebar row shows its agent: a dot on the shell badge's corner
/// (cls, glyph; working draws a spinner, so no glyph), and a second line
/// only when there is something to say - what it is asking, or when it
/// finished. Idle shows nothing, as on the tab.
export interface SideAgentLook extends Badge {
  line?: string;
}
export function sideAgentLook(
  info: AgentInfo | null | undefined,
  enabled: boolean,
  clock: (ms: number) => string = (ms) => new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }),
): SideAgentLook | null {
  const b = agentBadge(info, enabled);
  if (!b || !info) return null;
  switch (info.state) {
    case "working":
      return { ...b, glyph: "" };
    case "blocked":
      return { ...b, line: b.label };
    case "done":
      return { ...b, line: `Finished at ${clock(info.since_ms)}` };
    default:
      return b;
  }
}
