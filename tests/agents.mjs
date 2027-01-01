// Agent status on a tab (src/agents.ts): which badge, and when a finished
// agent counts as seen. Run: node tests/agents.mjs
import { agentBadge, agentName, agentNotifyEnabled, agentStatusEnabled, agentToast, mostUrgent, needingYou, nextNeedingYou, shouldMarkSeen, sideAgentLook, sideNeedsYou, TOAST_FRESH_MS } from "../src/agents.ts";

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

// ── toasts ─────────────────────────────────────────────────────────────
const away = { active: false, visible: true, focused: true };
check("toasts are on with agent status", agentNotifyEnabled({ agent_status: true }), true);
check("and can be turned off", agentNotifyEnabled({ agent_status: true, agent_notify: false }), false);
check("never without agent status", agentNotifyEnabled({ agent_notify: true }), false);
check("waiting, in another tab, is a toast", agentToast(info("working"), info("blocked", { message: "needs permission" }), true, away, "repo · pwsh"), { title: "Claude needs permission", body: "repo · pwsh" });
check("finishing is a toast", agentToast(info("working"), info("done"), true, away, "t")?.title, "Claude finished");
check("working is not", agentToast(info("blocked"), info("working"), true, away, "t"), null);
check("idle and unknown are not", [agentToast(info("done"), info("idle"), true, away, "t"), agentToast(undefined, info("unknown"), true, away, "t")], [null, null]);
check("the same state again is not", agentToast(info("done"), info("done"), true, away, "t"), null);
check("a new question while waiting is", agentToast(info("blocked", { message: "needs permission for Bash" }), info("blocked", { message: "has a question" }), true, away, "t")?.title, "Claude has a question");
check("not for the tab you are looking at", agentToast(info("working"), info("done"), true, front, "t"), null);
check("but yes when its window is behind another", agentToast(info("working"), info("done"), true, { ...front, focused: false }, "t")?.title, "Claude finished");
check("nor when turned off", agentToast(info("working"), info("done"), false, away, "t"), null);
// A window that attaches is handed the state as it stands: news only when
// it is fresh, else the window that was there has already told you.
check("first seen and fresh: a toast", agentToast(undefined, info("done", { since_ms: 50_000 }), true, away, "t", 55_000)?.title, "Claude finished");
check("first seen and stale: none", agentToast(undefined, info("blocked", { since_ms: 50_000 }), true, away, "t", 50_000 + TOAST_FRESH_MS + 1), null);
check("a change seen live is news however old its start", agentToast(info("working"), info("done", { since_ms: 1 }), true, away, "t", 10_000_000)?.title, "Claude finished");

// ── who needs you ──────────────────────────────────────────────────────
const at = (state, since_ms) => info(state, { since_ms });
const crowd = [[1, at("working", 1)], [2, at("done", 5)], [3, at("blocked", 9)], [4, at("blocked", 3)], [5, at("idle", 2)]];
check("waiting first, oldest first, then finished", needingYou(crowd), [4, 3, 2]);
check("the jump starts at the first", nextNeedingYou(crowd, null), 4);
check("and walks on from where you are", nextNeedingYou(crowd, 4), 3);
check("and comes back round", nextNeedingYou(crowd, 2), 4);
check("from a tab that needs nothing, the first", nextNeedingYou(crowd, 1), 4);
check("nobody needs you, nowhere to go", nextNeedingYou([[1, at("working", 1)]], 1), null);
check("the sidebar's Needs you: only the waiting ones, oldest first", sideNeedsYou(crowd), [4, 3]);

// ── the sidebar row ────────────────────────────────────────────────────
// A dot on the badge's corner, and a second line only when it says
// something.
const clock = () => "4:47 PM";
check("working: a spinner, no glyph, no words", [sideAgentLook(info("working"), true, clock)?.glyph, sideAgentLook(info("working"), true, clock)?.line], ["", undefined]);
check("waiting: what it asks", sideAgentLook(info("blocked", { message: "needs permission for Write" }), true, clock)?.line, "Claude needs permission for Write");
check("finished: when", sideAgentLook(info("done"), true, clock)?.line, "Finished at 4:47 PM");
check("finished at its own time", sideAgentLook(info("done", { since_ms: 123 }), true, (ms) => String(ms))?.line, "Finished at 123");
check("unknown: a ? and no words", [sideAgentLook(info("unknown"), true, clock)?.glyph, sideAgentLook(info("unknown"), true, clock)?.line], ["?", undefined]);
check("idle: nothing", sideAgentLook(info("idle"), true, clock), null);
check("off: nothing", sideAgentLook(info("done"), false, clock), null);

// ── wired in ───────────────────────────────────────────────────────────
// The rules above only matter if the window asks them.
{
  const { readFileSync } = await import("fs");
  const main = readFileSync(new URL("../src/main.ts", import.meta.url), "utf8");
  check("the toast asks agentToast, with the tab's title and the clock", /agentToast\(prev, next, true, \{ active, visible, focused \}, tabTitleOf\(key\), Date\.now\(\)\)/.test(main), true);
  // Toasts go through the app's own command: the plugin's names the
  // bundle identifier, which an MSIX install does not register, so every
  // toast from the Store build was dropped without a word.
  check("no toast goes straight to the plugin", /sendNotification/.test(main), false);
  check("both toasts use the toast command", (main.match(/await invoke<string>\("toast", /g) || []).length, 2);
  check("which uses the package's app id when packaged, first",
    /fn toast\([^)]*\)[^{]*\{\s*if let Some\(id\) = package_app_id\(\) \{\s*tauri_winrt_notification::Toast::new\(&id\)/.test(readFileSync(new URL("../src-tauri/src/lib.rs", import.meta.url), "utf8")), true);
  const gpuMain = readFileSync(new URL("../proto/gpui-client/src/main.rs", import.meta.url), "utf8");
  check("and the GPU window passes the wall clock too", /let now_ms = std::time::SystemTime::now\(\)\.duration_since\(std::time::UNIX_EPOCH\)[^;]*;\s*match agents::toast\([^;]*&title, now_ms\)/.test(gpuMain), true);
  const gpuAgents = readFileSync(new URL("../proto/gpui-client/src/agents.rs", import.meta.url), "utf8");
  check("the GPU window pulls the waiting ones up with side_needs_you", /let needs = agents::side_needs_you\(&agent_tabs\);/.test(gpuMain), true);
  check("and out of the list below", /s\.rows\.retain\(\|r\| \{\s*let hit = r\.state == sidebar::State::Open && tab_key\(r\.id\)\.is_some_and\(\|t\| needs\.contains\(&t\)\);/.test(gpuMain), true);
  check("under the same header", /header: Some\("Needs you"\.to_string\(\)\)/.test(gpuMain), true);
  check("the rest's header only when there is a rest", /if \(needs\.length && !groupState\.groups\.length && othersBelow\) addHeader\("Other sessions"\);/.test(main), true);
  check("and in the GPU window, emptied sections go", /sections\.retain\(\|s\| !s\.rows\.is_empty\(\) \|\| s\.group\.is_some\(\)\);\s*if let Some\(first\)/.test(gpuMain), true);
  check("and the rest under the app's", /first\.header = Some\("Other sessions"\.to_string\(\)\);/.test(gpuMain) && /addHeader\("Other sessions"\)/.test(main), true);
  check("its rows ask side_look", /agents::side_look\(Some\(&a\), agents_on, agents::clock\)/.test(gpuMain), true);
  check("and no Agents section there either", /aria_label\("Agents"\)/.test(gpuMain), false);
  const gpuFresh = Number((gpuAgents.match(/pub const TOAST_FRESH_MS: u64 = ([\d_]+);/)?.[1] ?? "NaN").replace(/_/g, ""));
  check("both windows call a state fresh for the same ten seconds", [TOAST_FRESH_MS, gpuFresh], [10_000, 10_000]);
  const listener = main.slice(main.indexOf('listen<{ id: number; agent: AgentInfo | null }>("pty-agent"'));
  check("a change asks for a toast", /maybeNotifyAgent\(id, prev, agent\)/.test(listener.slice(0, 1500)), true);
  check("with what it was before", /const prev = agentInfo\.get\(id\);\s*if \(agent\) agentInfo\.set/.test(listener.slice(0, 800)), true);
  check("and redraws the sidebar", /void renderSidebar\(\);/.test(listener.slice(0, 1500)), true);
  check("Ctrl+Shift+J jumps, from a terminal and from anywhere", (main.match(/jumpToAgent\(\);/g) || []).length, 2);
  check("the jump asks nextNeedingYou", /nextNeedingYou\(entries, activeId\)/.test(main), true);
  check("the sidebar's Needs you group asks sideNeedsYou", /const needs = agentsOn\s*\? sideNeedsYou\(/.test(main), true);
  check("and lists them first", /addHeader\("Needs you"\);[\s\S]{0,120}for \(const key of needs\) openRow\(key\);/.test(main), true);
  check("and not again below, in a group", /if \(inGroup\(id, g\.id\) && listed\(id\)\) openRow\(id\)/.test(main), true);
  check("or out of one", /if \(ungrouped\(id\) && listed\(id\)\) openRow\(id\)/.test(main), true);
  check("no Agents section any more", /addHeader\("Agents"\)/.test(main), false);
  check("each row asks sideAgentLook", /const look = tabs\.has\(id\) \? sideAgentLook\(tabAgent\(id\)\?\.info, agentsOn\) : null;/.test(main), true);
  check("and puts the dot on its badge", /badge\.appendChild\(pip\);/.test(main), true);
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  const gpuChrome = readFileSync(new URL("../proto/gpui-client/src/chrome.rs", import.meta.url), "utf8");
  check("both windows wait in the same orange", [css.match(/--wait: #([0-9a-f]{6});/)?.[1], gpuChrome.match(/pub const WAIT: u32 = 0x([0-9a-f]{6});/)?.[1]], ["e5a03e", "e5a03e"]);
  check("the tab's waiting mark is orange too", /\.tab-agent\.agent-blocked \{\s*color: var\(--wait\);/.test(css), true);
  check("the spinner stops for Reduce Motion", /@media \(prefers-reduced-motion: reduce\) \{\s*\.agent-pip\.agent-working \{\s*animation: none;/.test(css), true);
  check("the sidebar redraws when an agent changes", /countdowns, agentsOn \? \[\.\.\.agentInfo\] : \[\][,\]]/.test(main), true);
  const lib = readFileSync(new URL("../src-tauri/src/lib.rs", import.meta.url), "utf8");
  check("the tray follows the agents", /apply_tray_agents\(&handle, agent_attention\(\)\);/.test(lib), true);
  check("only in sessions a window has open", /"attached"\)\.and_then\(Value::as_bool\) == Some\(true\)/.test(lib), true);
}

if (failed) { console.log(`\n${failed} agent check(s) failed`); process.exit(1); }
console.log("\nall agent checks passed");
