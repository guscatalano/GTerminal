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