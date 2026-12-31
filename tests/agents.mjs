// Agent status on a tab (src/agents.ts): which badge, and when a finished
// agent counts as seen. Run: node tests/agents.mjs
import { agentBadge, agentName, agentStatusEnabled, mostUrgent, shouldMarkSeen } from "../src/agents.ts";

let failed = 0;
function check(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`}`);
}

const info = (state, extra = {}) => ({ agent: "claude", state, since_ms: 1, ...extra });

// ── the switch ─────────────────────────────────────────────────────────
check("off unless turned on", agentStatusEnabled({}), false);
check("on when turned on", agentStatusEnabled({ agent_status: true }), true);
check("off is off, whatever the daemon says", agentBadge(info("blocked"), false), null);

// ── badges ─────────────────────────────────────────────────────────────
check("working", agentBadge(info("working"), true), { cls: "agent-working", glyph: "●", label: "Claude is working" });
check("blocked, in our words", agentBadge(info("blocked", { message: "needs permission for Bash" }), true)?.label, "Claude needs permission for Bash");
// Claude's own notification text already names it.
check("blocked, in the agent's words, said once",
  agentBadge(info("blocked", { message: "Claude needs your permission to use Bash" }), true)?.label,
  "Claude needs your permission to use Bash");
check("blocked with no message still says why it is marked", agentBadge(info("blocked"), true)?.label, "Claude is waiting for you");
check("blocked has its own class and glyph", [agentBadge(info("blocked"), true)?.cls, agentBadge(info("blocked"), true)?.glyph], ["agent-blocked", "!"]);
check("done", agentBadge(info("done"), true), { cls: "agent-done", glyph: "✓", label: "Claude finished" });
// Seen and finished is the state that needs nothing from you.
check("idle shows nothing", agentBadge(info("idle"), true), null);
check("unknown is shown, not hidden", agentBadge(info("unknown"), true)?.cls, "agent-unknown");
check("no agent, no badge", agentBadge(undefined, true), null);

// ── names ──────────────────────────────────────────────────────────────
check("known names", ["claude", "codex", "opencode", "copilot", "hermes"].map(agentName), ["Claude", "Codex", "OpenCode", "Copilot", "Hermes"]);
check("an unknown agent keeps its own name", agentName("newthing"), "newthing");
check("and is badged as itself", agentBadge({ agent: "newthing", state: "working", since_ms: 1 }, true)?.label, "newthing is working");

// ── seen ───────────────────────────────────────────────────────────────
const front = { active: true, visible: true, focused: true };
check("a finished agent in front of you is seen", shouldMarkSeen(info("done"), true, front), true);
check("not in a tab you are not on", shouldMarkSeen(info("done"), true, { ...front, active: false }), false);
check("not in a hidden window", shouldMarkSeen(info("done"), true, { ...front, visible: false }), false);
check("not in a window behind another", shouldMarkSeen(info("done"), true, { ...front, focused: false }), false);
check("only finished turns become seen", ["working", "blocked", "idle", "unknown"].map((s) => shouldMarkSeen(info(s), true, front)), [false, false, false, false]);
check("not when the feature is off", shouldMarkSeen(info("done"), false, front), false);

// ── a tab of several panes ─────────────────────────────────────────────
check("a blocked pane beats a working one", mostUrgent([info("working"), info("blocked"), undefined])?.state, "blocked");
check("finished beats working", mostUrgent([info("working"), info("done")])?.state, "done");
check("anything beats idle", mostUrgent([info("idle"), info("unknown")])?.state, "unknown");
check("no agents, nothing", mostUrgent([undefined, undefined]), undefined);

if (failed) { console.log(`\n${failed} agent check(s) failed`); process.exit(1); }
console.log("\nall agent checks passed");
