import { invoke, convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, getAllWindows } from "@tauri-apps/api/window";
import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { getVersion } from "@tauri-apps/api/app";
import { openUrl, openPath } from "@tauri-apps/plugin-opener";
import qrcode from "qrcode-generator";
// The clipboard goes through the app, not the browser. navigator.clipboard
// is a *web page's* clipboard API: WebView2 puts a permission dialog in
// front of every read, and a read can hang outright while another process
// holds the clipboard open. Neither is acceptable in a terminal, where
// paste is a keystroke someone just pressed.
import { readText as clipRead, writeText as clipWrite } from "@tauri-apps/plugin-clipboard-manager";
import { save as saveDialog, open as openDialog } from "@tauri-apps/plugin-dialog";
import { Terminal } from "@xterm/xterm";
import type { ITheme } from "@xterm/xterm";
import Anthropic from "@anthropic-ai/sdk";
import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { SearchAddon } from "@xterm/addon-search";
import { ImageAddon } from "@xterm/addon-image";
import {
  DEFAULT_EDITOR_COMMAND,
  editorArgv,
  findFileLinks,
  resolveLink,
} from "./filelinks";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { register, unregisterAll } from "@tauri-apps/plugin-global-shortcut";
import {
  routeCtrlKey,
  isBrowserAccelerator,
  accelerator,
  pasteNeedsWarning,
  pasteLineCount,
  scrollbackKey,
} from "./keys";
import type { PasteLimits } from "./keys";
import { autoTitle, SHELLS, BORING_TITLE } from "./titles";
import { fmtBytes, fmtRate, fmtDuration, pct, fmtSize, clipPreview, fmtTokens } from "./format";
import {
  adoptable as adoptableOf,
  inSavedOrder,
  shouldAsk,
  tabForNumber,
  sessionState,
} from "./restore";
import type { SessionState } from "./restore";
import { webglEvictions, WEBGL_MAX_LIVE } from "./webglbudget";
import { agentBadge, agentNotifyEnabled, agentStatusEnabled, agentToast, mostUrgent, nextNeedingYou, shouldMarkSeen, sideAgentLook, sideNeedsYou, type AgentInfo } from "./agents";
import { diffLines, finishWarning, gitInfoStale, gitLook, isTask, lineCounts, rememberSetup, sessionsIn, setupFor, statusWord, TASK_AGENTS, type Change, type Leftovers, type RepoInfo } from "./tasks";
import { nextExpiryRefresh } from "./expiry";
import { gearTarget, whenPresent } from "./settingsjump";
import { isOnOff, splitDesc } from "./settingstext";
import { SHORTCUTS } from "./shortcuts";
import { daemonAction, shellsAtRisk, daemonNotice } from "./daemon";
import { normalizeCloseMode, CLOSE_CHOICES } from "./closebehavior";
import type { CloseMode } from "./closebehavior";
import { chromiumMajor, shouldWarnOldWebview, MIN_WEBVIEW } from "./webview";
import { logicalLine } from "./copyline";
import type { DaemonInfo } from "./daemon";
import { activates } from "./menus";
import { visibilityReport } from "./controls";
import { shouldSuggestThemes } from "./firstrun";
import { excerpt, findHits, MAX_HITS_PER_SESSION } from "./histsearch";
import { exportFilename, transcriptToHtml, transcriptToText } from "./export";
import {
  isPermissionGranted,
  requestPermission,
} from "@tauri-apps/plugin-notification";
import {
  DEFAULT_NOTIFY_AFTER_SECONDS,
  notifyBody,
  notifyEnabled,
  notifyTitle,
  shouldNotify,
} from "./notify";
import {
  MOUSE_SELECTION_NOTE,
  NO_FAILURES_NOTE,
  SHIFT_HINT_TEXT,
  menuExplainsMissingCopy,
  copiedNote,
  shiftHintLearned,
  shouldOfferShiftHint,
} from "./hints";
import {
  PUBLISHING_WARNING,
  addressesFor,
  bindConsequence,
  maskToken,
  describeRefused,
  describeViewer,
  remoteBadge,
  remoteBind,
  remoteInput,
  remoteOn,
  remotePairing,
  remotePort,
  remoteTls,
  pairingConsequence,
  describePending,
  statusLine,
} from "./remote";
import type { RemoteStatus, RemoteStatusLive, RemotePending } from "./remote";
import { storageKey, keysToClear, FIRST_WINDOW } from "./windows";
import { retagKeyed, retagOrder } from "./retag";
import { windowName, moveTargets } from "./windownames";
import type { ControlRect } from "./controls";
import { formatEvent, describeText, logLevel, shouldLog } from "./uilog";
import type { UiEvent } from "./uilog";
import { BlockTracker } from "./blocks";
import type { Block } from "./blocks";
import { formatNowPlaying, sameTrack } from "./nowplaying";
import type { NowPlaying } from "./nowplaying";
import {
  leavesOf,
  replaceLeaf,
  dropLeaf,
  pruneTree,
  evenChain,
  tiled,
  moveWithin,
  dropSideAt,
} from "./layout";
import type { LayoutNode, DropSide } from "./layout";
import "@xterm/xterm/css/xterm.css";
import "./styles.css";

interface Tab {
  id: number;
  term: Terminal;
  fit: FitAddon;
  pane: HTMLElement;
  button: HTMLElement;
  label: HTMLElement;
  icon: HTMLElement;
  shellB: HTMLElement;
  /// What a coding agent in this session is doing (agents.ts).
  agentB: HTMLElement;
  webgl?: WebglAddon;
  /// Recovery back onto WebGL after a context loss: how many attempts the
  /// current run of losses has made (for backoff), and the pending retry
  /// timer. See guardWebglContext / scheduleWebglRecovery.
  webglTries?: number;
  webglRetryTimer?: number;
  /// When output last changed this terminal's buffer, and when the
  /// renderer last drew - see the render-stall watch in main().
  wroteAt?: number;
  drewAt?: number;
  stallLogged?: boolean;
  search: SearchAddon;
  blocks: BlockTracker;
}

interface SessionInfo {
  id: number;
  created_ms: number;
  attached: boolean;
  alive: boolean;
  expires_ms: number | null;
  running: string[];
  cwd?: string;
  shell?: string;
  /// The shell's process id. Whatever runs inside the tab (a `claude`,
  /// say) is a descendant of this, so it is how a tab is matched to the
  /// process tree in Task Manager. Absent for a cold session.
  pid?: number;
  /// Its name as the daemon keeps it: a rename here, or one given on the
  /// command line (`gterminal-cli new --name`).
  name?: string;
}

// Latest per-session info from the daemon (cwd, running), for labels.
const lastInfo = new Map<number, SessionInfo>();

// Icon for whatever is running inside a session, by program name.
const ICON_RULES: Array<[RegExp, string]> = [
  [/^claude/i, "✳️"],
  [/^(vim|nvim|nano|emacs|hx)$/i, "📝"],
  [/^python/i, "🐍"],
  [/^(node|bun|deno)$/i, "🟩"],
  [/^(cargo|rustc)$/i, "🦀"],
  [/^docker/i, "🐳"],
  [/^(ssh|curl|wget|ping)$/i, "🌐"],
  [/^git/i, "🌿"],
  [/^(npm|pnpm|yarn|vite)$/i, "📦"],
  [/^(dotnet|msbuild)$/i, "🟪"],
  [/^(cl|gcc|clang|cmake|make|ninja|link)$/i, "🔨"],
];
function iconFor(running: string[]): string {
  const progs = running.filter((n) => !SHELLS.test(n));
  for (const [re, icon] of ICON_RULES) {
    for (const name of progs) if (re.test(name)) return icon;
  }
  return progs.length ? "⚙️" : "";
}

// User config (%LOCALAPPDATA%\GTerminal\config.json), loaded at startup.
// cursor_style: "bar" | "block" | "underline" (default bar, like Windows
// Terminal); cursor_blink: boolean (default true); ctrl_v_paste and
// ctrl_f_find: boolean (default true — Ctrl+V pastes and Ctrl+F opens the
// find bar rather than reaching the shell, except on the alternate
// buffer); clickable_links: boolean (default true); right_click: "menu"
// (default) or "paste" for the console's own behaviour; renderer: "auto"
// (default, WebGL) or "dom".
// A "new tab" preset: right-clicking the + button lists these. Unset
// fields fall back to the regular defaults (default_shell, default_cwd,
// automatic titles).
interface SessionTemplate {
  name: string;
  shell?: string;
  cwd?: string;
  title?: string;
  /// Run this once the shell is up. A template called "dev server" that
  /// opens a shell in the right folder and then waits for you to type
  /// `npm run dev` is a template that did half the job.
  command?: string;
}

// A workspace is a named list of template names, launched together via
// `gterminal --workspace <name>` (e.g. from a desktop shortcut).
interface Workspace {
  name: string;
  templates: string[];
}

/// A status-bar item reading one Windows performance counter by PDH path.
interface PerfStatusItem {
  id: string;
  label: string;
  path: string;
  format?: string; // raw | int | bytes | rate | pct
}

/// A status-bar item showing the first line of a shell command. Always
/// runs in the active tab's working folder.
interface CmdStatusItem {
  id: string;
  label: string;
  command: string;
  interval_s?: number;
}

interface LaunchInfo {
  args: string[];
  exe: string;
  /// "" for the ordinary build, "elevated" for a window opened through
  /// UAC. Shown in the title bar: an administrator shell that looks like
  /// any other is a hazard rather than a convenience.
  channel: string;
}
let launchInfo: LaunchInfo | null = null;

// A user-defined theme: a built-in base plus color/font overrides.
interface CustomTheme {
  name: string;
  base?: string;
  bg?: string;
  fg?: string;
  accent?: string;
  font?: string;
}

interface AppConfig {
  /// Updating an installed (non-Store) build. update_pin holds a version:
  /// someone pinning is usually pinning because the newer one broke them,
  /// so nothing replaces it while it is set.
  /// Weather and air quality for the status bar. Blank means nothing is
  /// ever requested - a postcode is the most identifying thing this app
  /// would send anywhere, so it is opt-in. See PRIVACY.md.
  weather_zip?: string;
  weather_country?: string;
  weather_fahrenheit?: boolean;
  update_auto?: boolean;
  update_pin?: string;
  update_prerelease?: boolean;
  /// The version whose "an update is available" dot the user cleared. The
  /// dot stays gone until a version newer than this one ships — dismissing
  /// silences this update, not every future one.
  update_dismissed?: string;
  cursor_style?: CursorStyle;
  cursor_blink?: boolean;
  ctrl_v_paste?: boolean;
  ctrl_f_find?: boolean;
  /// Badges for what coding agents in each tab are doing (docs/agent-status.md).
  agent_status?: boolean;
  /// Show each session's repo, branch and changed files (tasks.ts). On
  /// unless turned off.
  git_info?: boolean;
  /// "New agent task" remembers a setup command per repo (tasks.ts).
  task_setup?: Record<string, string>;
  /// Toasts when an agent waits for you or finishes (agents.ts).
  agent_notify?: boolean;
  /// What the right button does in a pane: "menu" (default) or "paste",
  /// which is what conhost's QuickEdit and Windows Terminal both do.
  right_click?: string;
  /// "auto" (default) draws with WebGL; "dom" is the escape hatch for a
  /// machine whose driver makes a mess of it.
  renderer?: string;
  clickable_links?: boolean;
  summon_hotkey?: string;
  bell?: string;
  /// What the × does to your terminals. "hide" keeps the app in the tray
  /// (nothing detaches). The other three quit the app: "keep" leaves the
  /// shells running in the daemon to reattach next time; "remember" ends
  /// them but reopens the same folders next launch; "close" ends and
  /// forgets. Legacy value "quit" is read as "close". Default is "remember".
  close_action?: string;
  /// Which window GTerminal opens: "classic" (this one, the default) or
  /// "gpui", the native window installed beside it. Read by the exe at
  /// launch, so it applies from the next start.
  window_engine?: string;
  /// Whether closing with live terminals asks first. On by default —
  /// losing running work to a misclick is what a confirmation is for.
  close_confirm?: boolean;
  /// The folders + shells of the tabs open when you last closed with
  /// "remember", reopened as fresh shells on next launch, then cleared.
  workspace_restore?: Array<{ cwd?: string; shell?: string; title?: string }>;
  summon_animation?: string;
  restore_prompt?: boolean;
  /// Copy whatever is selected, the moment it is selected. The other
  /// half of QuickEdit, for hands that arrived from conhost. Off by
  /// default: it overwrites the clipboard on every drag, which is a
  /// surprise to anybody who did not ask for it.
  copy_on_select?: boolean;
  /// What opens a file when a path in the output is clicked. `{file}`,
  /// `{line}` and `{col}` are filled in; the rest is passed through, so
  /// an editor nobody here has heard of needs no support, only its own
  /// flags. Blank means the default — see DEFAULT_EDITOR_COMMAND.
  editor_command?: string;
  /// Whether paths in the output are clickable at all.
  file_links?: boolean;
  /// Warn when the WebView2 engine is too old to render correctly
  /// (below MIN_WEBVIEW). On by default; see src/webview.ts.
  warn_old_webview?: boolean;
  /// The engine major already dismissed, so the warning shows once per
  /// old version rather than on every launch.
  webview_warn_dismissed?: number;
  /// Whether a program may draw pictures (sixel).
  ///
  /// Off by default, and that is the opposite of what it was until the
  /// consequence was measured. Loading the addon makes this terminal
  /// answer a program's "what can you do?" with sixel support - the 4
  /// in ESC[?62;4;9;22c - and ConPTY then drops the picture the program
  /// sends in reply. A program that is told no draws ASCII instead; a
  /// program that is told yes draws nothing at all. So claiming it while
  /// nothing can carry it is worse than not having it.
  images?: boolean;
  /// How much decoded image data one tab may hold, in megabytes.
  images_storage_mb?: number;
  /// Saying that a long command finished while nobody was looking. Off
  /// unless asked for, and see src/notify.ts for when one is sent - the
  /// restraint is the whole feature.
  notify_done?: boolean;
  notify_after_seconds?: number;
  notify_when_focused?: boolean;
  /// How much goes to ui.log: "off", "errors" (the default) or "full".
  /// Booleans from older configs still mean what they meant.
  ui_log?: boolean | "off" | "errors" | "full";
  /// Set once a shift-drag has selected something while a program was
  /// reading the mouse. The hint that teaches it is never shown again
  /// after that: it would be telling somebody to do the thing they are
  /// already doing.
  shift_select_learned?: boolean;
  /// How many times that hint has been shown. Capped - see hints.ts.
  shift_hint_shown?: number;
  /// Set once the first-run theme hint has been shown — or once an
  /// existing install has been marked as not needing it. Never unset.
  themes_hint_shown?: boolean;
  /// Set once the "there is a shortcuts list now" nudge has been shown.
  /// Unlike the themes hint this shows on existing installs too, exactly
  /// once: the whole point is to reach people who have used the app for
  /// months and never found the shortcuts. Never unset.
  shortcuts_hint_shown?: boolean;
  /// Draw the – (hide) button on tabs.
  tab_hide_button?: boolean;
  /// Draw the decoration gutter down the right edge (failed commands,
  /// find matches). Off is for when a full-screen program stops
  /// redrawing — see docs/architecture.md.
  overview_ruler?: boolean;
  restore_prompt_at?: number;
  paste_warn?: boolean;
  paste_warn_lines?: number;
  paste_warn_chars?: number;
  grace_minutes?: number;
  theme?: string;
  font_family?: string;
  font_size?: number;
  line_height?: number;
  ai_api_key?: string;
  ai_model?: string;
  ai_base_url?: string;
  ai_flavor?: string;
  ai_auto_titles?: boolean;
  default_shell?: string;
  default_cwd?: string;
  templates?: SessionTemplate[];
  workspaces?: Workspace[];
  custom_themes?: CustomTheme[];
  history_days?: number;
  prediction?: string;
  tab_width?: number;
  title_mode?: string;
  title_template?: string;
  bg_style?: string;
  bg_image?: string;
  bg_dim?: number;
  bg_transparency?: number;
  status_bar?: boolean;
  status_items?: string[];
  status_interval_ms?: number;
  status_perf?: PerfStatusItem[];
  status_custom?: CmdStatusItem[];
  /// Remote control - the phone view, served by this app over the LAN
  /// or a tunnel. Every one of these is absent on an install that has
  /// never turned it on, and absent has to keep meaning off: an update
  /// must not leave a machine listening on a port it was not listening
  /// on the day before. See src/remote.ts and src-tauri/src/remote.rs.
  remote_enabled?: boolean;
  remote_bind?: string;
  remote_port?: number;
  remote_token?: string;
  remote_input?: boolean;
  /// Approve-on-desktop pairing. When on, a device that opens the page
  /// with no token can ask to connect, and is shown a short code; the
  /// desktop approves the request against that code and the device is
  /// handed the token. Off unless deliberately turned on, like the rest.
  remote_pairing?: boolean;
  /// Encrypt with HTTPS. The one remote switch that is on by default:
  /// absent means encrypted, and only an explicit false serves in the
  /// clear. See remoteTls.
  remote_tls?: boolean;
}

// Built-in decorative backgrounds — pure CSS, no assets.
const BG_PRESETS: Record<string, string> = {
  aurora:
    "radial-gradient(ellipse 80% 60% at 20% 0%, rgba(64,120,255,0.35), transparent 60%), radial-gradient(ellipse 70% 50% at 80% 20%, rgba(120,64,255,0.3), transparent 60%), radial-gradient(ellipse 90% 60% at 50% 100%, rgba(0,180,160,0.25), transparent 60%), linear-gradient(160deg, #070b18, #10142a)",
  nebula:
    "radial-gradient(circle at 25% 30%, rgba(190,80,255,0.28), transparent 45%), radial-gradient(circle at 75% 65%, rgba(255,80,140,0.2), transparent 50%), radial-gradient(circle at 60% 20%, rgba(80,140,255,0.22), transparent 40%), linear-gradient(180deg, #0a0714, #140b22)",
  grid:
    "repeating-linear-gradient(0deg, rgba(90,140,255,0.12) 0 1px, transparent 1px 42px), repeating-linear-gradient(90deg, rgba(90,140,255,0.12) 0 1px, transparent 1px 42px), linear-gradient(180deg, #060913, #0b1120)",
};

/// Resolve the effective background CSS: theme's built-in art by default,
/// or a preset / custom image / plain color per the Background setting.
/// The album art of whatever is playing, as a data: URI, or null. Drives
/// the "Now Playing" theme's background; set by the status poll on a track
/// change so a busy image is fetched once per song, not once per tick.
let nowPlayingArt: string | null = null;

/// Whether the live album-art background is the thing on screen right now:
/// the theme is picked, and there is a picture to show.
function nowPlayingBgActive(): boolean {
  return themeKey === "now-playing" && !!nowPlayingArt;
}

/// Swap the album art behind the terminal. A no-op when it has not changed,
/// so re-renders do not repaint the same picture; repaints the background
/// only while the theme that uses it is the one on screen.
function setNowPlayingArt(art: string | null) {
  if (art === nowPlayingArt) return;
  nowPlayingArt = art;
  if (themeKey === "now-playing") applyBackground();
}

function resolvedBgCss(): string {
  const style = config.bg_style ?? "theme";
  if (style === "none") return "";
  if (style === "theme") {
    // The live theme: the current album art, or its flat dark ground when
    // nothing is playing.
    //
    // `contain`, not `cover`: album art is square and a terminal window is
    // not, so `cover` scales a 640px cover up to fill the width and crops
    // most of it away — "zoomed in too much". `contain` shows the whole
    // cover centred at a sane size, and the Spotify theme's own ground
    // (dark gradient + texture) fills the margins beside it, so the live
    // art and the Spotify look are mixed rather than one swallowing the
    // other. The readability overlay is still added in applyBackground.
    if (themeKey === "now-playing") {
      return nowPlayingArt
        ? `url("${nowPlayingArt.replace(/"/g, "%22")}") center / contain no-repeat fixed, ${THEMES.spotify.bgArt}`
        : currentTheme().bgArt;
    }
    return currentTheme().bgArt;
  }
  if (style === "custom") {
    const raw = config.bg_image?.trim();
    if (!raw) return "";
    const src = /^https?:/i.test(raw) ? raw : convertFileSrc(raw);
    return `url("${src.replace(/"/g, "%22")}") center / cover no-repeat fixed`;
  }
  return BG_PRESETS[style] ?? "";
}

function bgActive(): boolean {
  return !!resolvedBgCss();
}

function hexToRgba(hex: string, alpha: number): string {
  const m = hex.replace("#", "");
  const r = parseInt(m.slice(0, 2), 16);
  const g = parseInt(m.slice(2, 4), 16);
  const b = parseInt(m.slice(4, 6), 16);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

function applyBackground() {
  // Painted on #app — the whole window — so the art runs edge to edge
  // behind the sidebar and tab bar too, not just the main column.
  const appEl = document.getElementById("app")!;
  const mainEl = document.getElementById("main")!;
  mainEl.style.background = ""; // art used to live here
  // The settings/history wash and the chrome wash both follow the
  // transparency setting: fully see-through terminals keep the light
  // washes, a solid terminal makes those surfaces solid as well.
  const transp = effTransparency();
  const washPct = Math.round(55 + (100 - transp) * 0.45);
  document.documentElement.style.setProperty("--wash-pct", `${washPct}%`);
  // The pane's padding has no terminal cells in it, so without this it
  // shows the art unveiled — a bright strip left of column 0. Paint the
  // padding with exactly the veil the cells carry.
  const veilAlpha = bgActive() ? (100 - transp) / 100 : 0;
  document.documentElement.style.setProperty(
    "--cell-veil",
    veilAlpha > 0 ? hexToRgba(currentTheme().xterm.background ?? "#0f1115", veilAlpha) : "transparent"
  );
  const image = resolvedBgCss();
  if (!image) {
    appEl.style.background = "";
    document.documentElement.style.setProperty("--chrome-wash", "100%");
    return;
  }
  // Sidebar and tab bar stay more opaque than the terminal: they carry
  // small text that has to stay legible over any art.
  document.documentElement.style.setProperty(
    "--chrome-wash",
    `${Math.round(80 + (100 - transp) * 0.2)}%`
  );
  // Theme-built-in art is already palette-matched and subtle; presets and
  // images get the dim overlay for readability. The live album art is a
  // picture like any other — unknown, often bright — so it takes the
  // overlay too, with a firmer floor since text has to survive whatever
  // cover art it lands on.
  const npArt = nowPlayingBgActive();
  const isThemeArt = (config.bg_style ?? "theme") === "theme" && !npArt;
  let dim = Math.min(0.95, Math.max(0, (config.bg_dim ?? 50) / 100));
  if (npArt) dim = Math.max(dim, 0.6);
  const overlay = hexToRgba(currentTheme().xterm.background ?? "#0f1115", dim);
  appEl.style.background = isThemeArt
    ? image
    : `linear-gradient(${overlay}, ${overlay}), ${image}`;
}

const SHELL_CHOICES: Array<[string, string]> = [
  ["auto", "Auto (PowerShell 7, fallback Windows PowerShell)"],
  ["pwsh", "PowerShell 7"],
  ["powershell", "Windows PowerShell"],
  ["cmd", "Command Prompt"],
  ["wsl", "WSL (default distro)"],
];
// WSL is only worth offering where a distro is there to launch. Detected
// once at startup (wsl_available); until that confirms it, WSL stays
// hidden, which is the safe default on a machine that has none.
let wslAvailable = false;
function shellChoices(): Array<[string, string]> {
  return wslAvailable ? SHELL_CHOICES : SHELL_CHOICES.filter(([v]) => v !== "wsl");
}
let config: AppConfig = {};
/// Whether the GPUI window was installed with this one, so the "Window
/// engine" setting has something to switch to. Asked once at start.
let gpuiAvailable = false;
invoke<boolean>("gpui_available").then((v) => (gpuiAvailable = v)).catch(() => {});

function minutesLeft(expiresMs: number): number {
  return Math.max(1, Math.ceil((expiresMs - Date.now()) / 60_000));
}
function remainingLabel(expiresMs: number): string {
  const total = Math.max(0, Math.round((expiresMs - Date.now()) / 1000));
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}
/// "cold" is the daemon's word for a session whose shell is gone but
/// whose scrollback and folder were kept. It means nothing to anyone who
/// has not read mux.rs, so nowhere the user can see says it.
function expirySuffix(s: SessionInfo): string {
  if (!s.expires_ms) return s.alive ? "" : " · ended";
  // A countdown on a shell that is still running is the user's own close
  // waiting to be undone. On one that is gone it is just how long the
  // output sticks around, and saying "closes" there reads as a threat to
  // something already over.
  return s.alive === false
    ? ` · ended · kept ${minutesLeft(s.expires_ms)}m`
    : ` · closes in ${minutesLeft(s.expires_ms)}m`;
}

/// This window's label, and the storage that respects it.
///
/// Two windows share one origin and therefore one localStorage. What is
/// on screen *here* — tab order, pane layouts, split names, tab widths —
/// must not be written to the same key as another window's, or whichever
/// saves last silently wins. Which keys those are lives in windows.ts,
/// with the tests. The first window keeps the plain keys, so an existing
/// install opens exactly as it did.
const WINDOW_LABEL = getCurrentWindow().label;

function lsGet(key: string): string | null {
  return localStorage.getItem(storageKey(key, WINDOW_LABEL));
}

function lsSet(key: string, value: string) {
  localStorage.setItem(storageKey(key, WINDOW_LABEL), value);
}

const tabs = new Map<number, Tab>();
// Output that arrives for a session before its tab is registered (the shell's
// first prompt or the attach replay can beat the invoke resolving).
const pending = new Map<number, string[]>();
let activeId: number | null = null;

const app = document.getElementById("app")!;
const tabbar = document.getElementById("tabbar")!;
const hiddenbar = document.getElementById("hiddenbar")!;
const panes = document.getElementById("panes")!;
const restoreMenu = document.getElementById("restore-menu")!;
const overflowBtn = document.getElementById("overflow") as HTMLButtonElement;
const overflowMenu = document.getElementById("overflow-menu")!;
const hiddenMenu = document.getElementById("hidden-menu")!;
const settingsList = document.getElementById("settings-list")!;
const sidebarList = document.getElementById("sidebar-list")!;

// Sessions the user parked with "hide" — detached in the daemon but shown
// as pills (or a chip) in the tab bar. Persisted across restarts.
const hidden = new Set<number>(
  JSON.parse(lsGet("gterm-hidden") ?? "[]") as number[]
);
function saveHidden() {
  lsSet("gterm-hidden", JSON.stringify([...hidden]));
}

// Session ids reset when the daemon restarts, so stale entries are harmless.
const titles: Record<string, string> = JSON.parse(
  lsGet("gterm-titles") ?? "{}"
);
function saveTitle(id: number, title: string) {
  titles[id] = title;
  lsSet("gterm-titles", JSON.stringify(titles));
}

// User-given names win over shell-reported titles and never get overwritten.
const customTitles: Record<string, string> = JSON.parse(
  lsGet("gterm-names") ?? "{}"
);
function saveCustomTitles() {
  lsSet("gterm-names", JSON.stringify(customTitles));
}
/// Tell the daemon a session's name, so the command line and the phone
/// call it what this window does. Best effort: an older daemon keeps none.
function nameToDaemon(id: number) {
  const name = customTitles[id] ?? null;
  invoke("session_name", { id, name }).catch((e) => logUi("name.daemon", { id, error: String(e) }));
}

// User-chosen badges: up to 3 per session (short text or emoji) replace
// the automatic shell badge. Older single-string entries migrate to
// one-element arrays on load.
const customBadges: Record<string, string[]> = (() => {
  const raw = JSON.parse(lsGet("gterm-cust-badges") ?? "{}") as Record<
    string,
    string | string[]
  >;
  const out: Record<string, string[]> = {};
  for (const k of Object.keys(raw)) {
    const v = raw[k];
    out[k] = (Array.isArray(v) ? v : [v]).filter(Boolean).slice(0, 3);
  }
  return out;
})();
function saveCustomBadges() {
  lsSet("gterm-cust-badges", JSON.stringify(customBadges));
}

// Per-tab widths from dragging a tab's right edge. A stored width
// overrides the global tab-width setting for that session only; keys
// are daemon session ids, so widths survive restarts and reboots.
const tabWidths: Record<string, number> = JSON.parse(
  lsGet("gterm-tab-widths") ?? "{}"
);
function saveTabWidths() {
  lsSet("gterm-tab-widths", JSON.stringify(tabWidths));
}
const TAB_W_MIN = 90;
const TAB_W_MAX = 400;
function applyTabWidth(button: HTMLElement, id: number) {
  const w = tabWidths[id];
  if (w) {
    button.style.flex = `0 1 ${w}px`;
    button.style.maxWidth = `${w}px`;
  } else {
    button.style.flex = "";
    button.style.maxWidth = "";
  }
}

// AI-suggested titles: outrank shell/cwd labels, lose to user renames.
const aiTitles: Record<string, string> = JSON.parse(
  lsGet("gterm-ai-titles") ?? "{}"
);
function saveAiTitles() {
  lsSet("gterm-ai-titles", JSON.stringify(aiTitles));
}
// Shell-reported titles that carry no information: the bare shell exe
// path/name (every pwsh tab reports the same one), the Administrator
// banner variant, default shell banners, or a bare filesystem path (the
// cwd-based label handles directories better). A title that merely
// CONTAINS a shell name (e.g. "Claude Code — pwsh") is kept.
function cwdParts(id: number): string[] {
  const cwd = lastInfo.get(id)?.cwd;
  return cwd ? cwd.replace(/[\\/]+$/, "").split(/[\\/]/).filter(Boolean) : [];
}

function shellDisplayName(id: number): string {
  switch (lastInfo.get(id)?.shell) {
    case "cmd":
      return "Command Prompt";
    case "wsl":
      return "WSL";
    case "powershell":
      return "Windows PowerShell";
    default:
      return "PowerShell";
  }
}

/// The automatic part of the label, governed by the "Title style" setting.
function autoLabel(id: number): { text: string; fromCwd: boolean } {
  return autoTitle({
    cwd: lastInfo.get(id)?.cwd ?? "",
    running: lastInfo.get(id)?.running ?? [],
    shellTitle: titles[id] ?? "",
    shellName: shellDisplayName(id),
    mode: config.title_mode ?? "smart",
    template: config.title_template,
  });
}


/// Badge strip for a session: the automatic shell badge (blue "PS" /
/// dark ">_"), or the user's custom badges (up to 3) when set. `el` is a
/// wrapper span; content only rebuilds when the signature changes.
function setShellBadge(el: HTMLElement, shell: string | undefined, id?: number) {
  const customs = id !== undefined ? customBadges[id] : undefined;
  if (customs?.length) {
    const sig = "c:" + customs.join(" ");
    if (el.dataset.bsig === sig) return;
    el.dataset.bsig = sig;
    el.replaceChildren(
      ...customs.slice(0, 3).map((c) => {
        const s = document.createElement("span");
        s.className = "shell-badge custom";
        s.textContent = c;
        return s;
      })
    );
    el.title = "Custom badges — right-click the tab to change them";
    return;
  }
  const isCmd = (shell ?? "").toLowerCase() === "cmd";
  const sig = isCmd ? "cmd" : "ps";
  if (el.dataset.bsig === sig) return;
  el.dataset.bsig = sig;
  const s = document.createElement("span");
  s.className = "shell-badge " + sig;
  s.textContent = isCmd ? ">_" : "PS";
  el.replaceChildren(s);
  el.title = isCmd ? "Command Prompt" : "PowerShell";
}

function mkShellBadge(shell: string | undefined, id?: number): HTMLElement {
  const b = document.createElement("span");
  b.className = "badge-wrap";
  setShellBadge(b, shell, id);
  return b;
}

/// Badge picker popup: searchable emoji choices plus free text.
const BADGE_CHOICES: Array<[string, string]> = [
  ["🚀", "rocket deploy ship release"],
  ["🔥", "fire hot urgent"],
  ["🐛", "bug debug fix"],
  ["🧪", "test lab experiment"],
  ["📦", "package box npm build bundle"],
  ["🗄️", "database db storage sql"],
  ["🌐", "web globe network http site"],
  ["📝", "docs notes writing readme"],
  ["🔑", "key auth secret token login"],
  ["🔒", "lock secure private"],
  ["☁️", "cloud aws azure gcp"],
  ["🤖", "ai bot robot claude agent"],
  ["⚙️", "gear config settings setup"],
  ["🧰", "tools toolbox utils"],
  ["🎮", "game gaming play"],
  ["🎵", "music audio sound"],
  ["💰", "money billing finance pay"],
  ["📊", "chart data analytics metrics"],
  ["⚠️", "warning alert caution danger"],
  ["⭐", "star favorite important"],
  ["🏠", "home personal"],
  ["💼", "work office job"],
  ["🔬", "research science"],
  ["🎨", "design art ui frontend"],
  ["🐳", "docker whale container"],
  ["🐙", "github git octopus repo"],
  ["⚡", "fast perf lightning power"],
  ["🧠", "brain ml model think"],
  ["📡", "server antenna remote ssh"],
  ["🖥️", "desktop machine computer"],
  ["🔧", "wrench fix repair maintain"],
  ["🚧", "wip construction progress"],
  ["❤️", "heart love"],
  ["⏰", "clock timer cron schedule"],
  ["📁", "folder files"],
  ["🍕", "pizza food lunch"],

  // Languages and runtimes. A tab is very often "the Python one", and a
  // mascot is quicker to find in a strip of tabs than four letters of a
  // title that has already been elided.
  ["🐍", "python py snake django flask"],
  ["🦀", "rust cargo crab crates"],
  ["🐹", "go golang gopher"],
  ["☕", "java jvm kotlin gradle maven coffee"],
  ["🐘", "php postgres postgresql elephant"],
  ["🐬", "mysql mariadb dolphin"],
  ["🍃", "mongo mongodb spring leaf"],
  ["💎", "ruby rails gem"],
  ["🌙", "lua moon night"],
  ["🦕", "deno dino dinosaur"],
  ["📜", "script shell bash logs scroll"],

  // Where it is pointed. Colours because that is how everybody already
  // labels environments, and because at tab size a colour reads before
  // any glyph does.
  ["🔴", "prod production live red danger"],
  ["🟠", "canary orange rollout"],
  ["🟡", "staging stage yellow preprod"],
  ["🟢", "dev development green local ok"],
  ["🔵", "preview blue sandbox"],
  ["🟣", "purple qa scratch"],

  // State, for a tab you come back to rather than one you are watching.
  ["✅", "pass done green ok success finished"],
  ["❌", "fail failed broken red error"],
  ["▶️", "run running start play"],
  ["⏸️", "paused hold pause waiting"],
  ["⏹️", "stopped stop halted"],
  ["🔄", "sync watch refresh loop reload"],
  ["⏳", "waiting slow pending long"],
  ["🛑", "blocked halt stop do-not"],
  ["🚦", "ci gate status pipeline checks"],

  // Version control.
  ["🌿", "branch feature checkout"],
  ["🔀", "merge pr pull-request rebase"],
  ["🏷️", "tag label release version"],
  ["🍒", "cherry cherry-pick pick"],
  ["📌", "pin pinned keep sticky"],
  ["🪝", "hook webhook trigger"],

  // Running things that other people depend on.
  ["🛡️", "security firewall waf defend audit"],
  ["🧯", "incident firefighting outage oncall"],
  ["🚑", "hotfix urgent emergency incident"],
  ["🩹", "patch bandaid quickfix workaround"],
  ["🔭", "observability monitoring telescope tracing"],
  ["📈", "up growth metrics improving"],
  ["📉", "down regression drop slower"],
  ["🧱", "infra bricks platform foundation"],
  ["🏗️", "build scaffold infra provisioning"],
  ["💾", "save disk backup dump"],
  ["🗃️", "archive index catalogue records"],
  ["📤", "upload push publish deploy out"],
  ["📥", "download pull fetch inbox in"],
  ["🔗", "link integration api connect"],
  ["🧊", "cache frozen cold pinned-version"],
  ["🔋", "power battery energy capacity"],
  ["🛰️", "satellite remote edge telemetry"],

  // The shape of the work rather than its subject.
  ["🎯", "target goal focus objective"],
  ["🧭", "explore navigate direction spike"],
  ["🏆", "win shipped success done"],
  ["🎓", "learning tutorial study course"],
  ["🌱", "new seed start init greenfield"],
  ["🧹", "cleanup tidy refactor chore"],
  ["🗑️", "trash delete remove prune"],
  ["🔍", "search find grep inspect logs"],
  ["💬", "chat comment slack discuss"],
  ["📧", "mail email smtp inbox"],
  ["🔔", "notify alert bell reminder"],
  ["📅", "calendar schedule plan sprint"],
  ["🧾", "invoice receipt billing usage"],
  ["⏱️", "benchmark timing stopwatch perf"],
  ["🧮", "compute math calculation numbers"],
  ["🧩", "plugin extension addon piece"],
  ["🧵", "thread concurrency async parallel"],
  ["🕸️", "scrape spider crawler web"],

  // Which machine, or whose.
  ["📱", "mobile ios android phone app"],
  ["🍎", "apple mac macos darwin"],
  ["🪟", "windows win msix winget"],
  ["🐧", "linux tux penguin wsl ubuntu"],
  ["🖨️", "print printer output"],

  // The ones that are just for you.
  ["🦆", "duck rubber-duck debugging"],
  ["🧙", "magic wizard script clever"],
  ["👻", "ghost hidden spooky forgotten"],
  ["🎬", "video render film capture"],
  ["📸", "screenshot photo capture"],
  ["🌊", "stream flow wave pipeline"],
  ["🌈", "rainbow colour pride"],
  ["🍺", "beer friday done celebrate"],
  ["🐱", "cat pet kitty"],
];

function openBadgePicker(id: number) {
  document.getElementById("badge-overlay")?.remove();
  const ov = document.createElement("div");
  ov.className = "clip-overlay";
  ov.id = "badge-overlay";
  const panel = document.createElement("div");
  panel.className = "badge-panel";
  const currentRow = document.createElement("div");
  currentRow.className = "badge-current";
  const input = document.createElement("input");
  input.className = "badge-search";
  input.placeholder = "Search… or type your own badge text";
  const grid = document.createElement("div");
  grid.className = "badge-grid";

  const refreshChromeBadges = () => {
    const tab = tabs.get(id);
    if (tab) setShellBadge(tab.shellB, lastInfo.get(id)?.shell, id);
    sidebarSig = "";
    refreshChrome();
  };
  const addBadge = (v: string) => {
    const trimmed = v.slice(0, 4);
    const list = customBadges[id] ?? [];
    if (list.includes(trimmed) || list.length >= 3) return;
    customBadges[id] = [...list, trimmed];
    saveCustomBadges();
    refreshChromeBadges();
    renderCurrent();
    renderGrid();
  };
  const removeBadge = (v: string) => {
    const list = (customBadges[id] ?? []).filter((b) => b !== v);
    if (list.length) customBadges[id] = list;
    else delete customBadges[id];
    saveCustomBadges();
    refreshChromeBadges();
    renderCurrent();
    renderGrid();
  };

  const renderCurrent = () => {
    currentRow.innerHTML = "";
    const list = customBadges[id] ?? [];
    if (!list.length) {
      const hint = document.createElement("span");
      hint.className = "badge-hint";
      hint.textContent = "No custom badges — pick up to 3 below.";
      currentRow.appendChild(hint);
      return;
    }
    for (const b of list) {
      const chip = document.createElement("span");
      chip.className = "badge-chip";
      const t = document.createElement("span");
      t.className = "shell-badge custom";
      t.textContent = b;
      const x = document.createElement("button");
      x.className = "badge-chip-x";
      x.textContent = "×";
      x.title = "Remove this badge";
      x.addEventListener("click", () => removeBadge(b));
      chip.append(t, x);
      currentRow.appendChild(chip);
    }
  };
  const renderGrid = () => {
    grid.innerHTML = "";
    const q = input.value.trim().toLowerCase();
    const full = (customBadges[id] ?? []).length >= 3;
    for (const [emoji, keys] of BADGE_CHOICES) {
      if (q && !keys.includes(q)) continue;
      const b = document.createElement("button");
      b.className = "badge-opt";
      b.textContent = emoji;
      b.title = full ? "Already at 3 badges — remove one first" : keys;
      b.disabled = full;
      b.addEventListener("click", () => addBadge(emoji));
      grid.appendChild(b);
    }
    if (q && !full) {
      const custom = document.createElement("button");
      custom.className = "badge-custom";
      custom.textContent = `Add text "${input.value.trim().slice(0, 4)}"`;
      custom.addEventListener("click", () => {
        addBadge(input.value.trim());
        input.value = "";
        renderGrid();
      });
      grid.appendChild(custom);
    }
    if (customBadges[id]?.length) {
      const reset = document.createElement("button");
      reset.className = "badge-custom";
      reset.textContent = "Clear all — back to shell badge";
      reset.addEventListener("click", () => {
        delete customBadges[id];
        saveCustomBadges();
        refreshChromeBadges();
        renderCurrent();
        renderGrid();
      });
      grid.appendChild(reset);
    }
    const done = document.createElement("button");
    done.className = "badge-custom";
    done.textContent = "Done";
    done.addEventListener("click", () => ov.remove());
    grid.appendChild(done);
  };
  input.addEventListener("input", renderGrid);
  input.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "Escape") ov.remove();
    if (e.key === "Enter") {
      grid.querySelector<HTMLElement>(".badge-opt:not([disabled]), .badge-custom")?.click();
    }
  });
  renderCurrent();
  renderGrid();
  panel.append(currentRow, input, grid);
  ov.appendChild(panel);
  ov.addEventListener("mousedown", (e) => {
    if (e.target === ov) ov.remove();
  });
  document.body.appendChild(ov);
  input.focus();
}

function clearBadge(id: number) {
  delete customBadges[id];
  saveCustomBadges();
  const tab = tabs.get(id);
  if (tab) setShellBadge(tab.shellB, lastInfo.get(id)?.shell, id);
  sidebarSig = "";
  refreshChrome();
}

function baseLabel(id: number): { text: string; fromCwd: boolean } {
  if (customTitles[id]) return { text: customTitles[id], fromCwd: false };
  // Named where this window did not see it: on the command line, or in
  // another window.
  const daemonName = lastInfo.get(id)?.name;
  if (daemonName) return { text: daemonName, fromCwd: false };
  if (aiTitles[id]) return { text: aiTitles[id], fromCwd: false };
  return autoLabel(id);
}

// Duplicate labels get disambiguated: different directories sharing a tail
// show their parent folder ("repos/app" vs "fork/app"); genuinely identical
// ones get stable numbering ("app", "app (2)").
const labelCache = new Map<number, string>();
function recomputeLabels() {
  labelCache.clear();
  const ids = new Set<number>([...tabs.keys(), ...hidden, ...lastInfo.keys()]);
  const groups = new Map<string, number[]>();
  for (const id of ids) {
    const b = baseLabel(id).text;
    const g = groups.get(b);
    if (g) g.push(id);
    else groups.set(b, [id]);
  }
  const order = (id: number) => {
    const i = tabOrder.indexOf(id);
    return i === -1 ? Number.MAX_SAFE_INTEGER / 2 + id : i;
  };
  for (const [base, members] of groups) {
    if (members.length === 1) {
      labelCache.set(members[0], base);
      continue;
    }
    members.sort((a, b) => order(a) - order(b));
    const parents = members.map((id) => {
      const parts = cwdParts(id);
      return baseLabel(id).fromCwd && parts.length >= 2 ? parts[parts.length - 2] : "";
    });
    const allDistinctParents =
      parents.every(Boolean) && new Set(parents).size === parents.length;
    members.forEach((id, i) => {
      if (allDistinctParents) {
        labelCache.set(id, `${parents[i]}/${base}`);
      } else {
        labelCache.set(id, i === 0 ? base : `${base} (${i + 1})`);
      }
    });
  }
}

function titleOf(id: number): string {
  return labelCache.get(id) ?? baseLabel(id).text;
}

// ── split tabs are named as groups ──────────────────────────────────────

/// A tab holding several panes is a container, not a terminal, and naming
/// it after a session was always going to look arbitrary: it showed
/// whichever pane happened to hold the tab's identity, and jumped to
/// another the moment that one was popped out. So a split gets a name of
/// its own — a colour and a name you can change — and keeps it however
/// the panes are shuffled.
///
/// Deliberately *not* called a group. A group is several tabs banded
/// together in the strip; a split is several terminals inside one tab.
/// Two different things, so two different words.
interface SplitMeta {
  name: string;
  color: string;
  auto: boolean;
}
const splitMeta: Record<string, SplitMeta> = JSON.parse(
  lsGet("gterm-split-meta") ?? "{}"
);
// Auto names were "Group N" before splits and groups were told apart.
for (const m of Object.values(splitMeta)) {
  if (m.auto) m.name = m.name.replace(/^Group /, "Split ");
}
function saveSplitMeta() {
  lsSet("gterm-split-meta", JSON.stringify(splitMeta));
}

/// Name a tab the first time it holds more than one pane. Numbered past
/// whatever is already in use so two splits never collide.
function ensureSplitMeta(key: number): SplitMeta {
  const existing = splitMeta[key];
  if (existing) return existing;
  const used = Object.values(splitMeta)
    .map((m) => /^Split (\d+)$/.exec(m.name)?.[1])
    .map(Number)
    .filter((n) => !Number.isNaN(n));
  const n = (used.length ? Math.max(...used) : 0) + 1;
  const meta: SplitMeta = {
    name: `Split ${n}`,
    color: GROUP_COLORS[(n - 1) % GROUP_COLORS.length],
    auto: true,
  };
  splitMeta[key] = meta;
  saveSplitMeta();
  return meta;
}

/// What the tab strip shows: a split tab's own name, a lone tab's
/// session title.
function tabTitleOf(key: number): string {
  return (isSplit(key) && splitMeta[key]?.name) || titleOf(key);
}

/// Commit a rename from wherever it was typed — the tab strip, or the
/// arrange bar. A split renames the split; a lone tab renames its
/// session, as it always did.
function renameTabTitle(key: number, v: string | null) {
  if (v) {
    if (isSplit(key)) {
      const meta = ensureSplitMeta(key);
      meta.name = v;
      meta.auto = false;
      saveSplitMeta();
    } else {
      customTitles[key] = v;
      delete aiTitles[key]; // a name typed here supersedes a suggestion
      saveAiTitles();
      saveCustomTitles();
      nameToDaemon(key);
    }
  }
  const tab = tabs.get(key);
  if (tab) tab.label.textContent = tabTitleOf(key);
  refreshChrome();
}

// ── tab groups (Chrome-style: colored, collapsible) ─────────────────────
interface TabGroup {
  id: string;
  name: string;
  color: string;
  collapsed: boolean;
}
const GROUP_COLORS = ["#61afef", "#98c379", "#e5c07b", "#e06c75", "#c678dd", "#56b6c2"];
const groupState: { groups: TabGroup[]; assign: Record<string, string> } = JSON.parse(
  lsGet("gterm-groups") ?? '{"groups":[],"assign":{}}'
);
function saveGroups() {
  lsSet("gterm-groups", JSON.stringify(groupState));
}
function groupById(gid: string | undefined): TabGroup | undefined {
  return groupState.groups.find((g) => g.id === gid);
}
function groupOf(id: number): TabGroup | undefined {
  return groupById(groupState.assign[id]);
}
function createGroup(): TabGroup {
  const g: TabGroup = {
    id: (crypto.randomUUID?.() ?? String(Date.now())) as string,
    name: `Group ${groupState.groups.length + 1}`,
    color: GROUP_COLORS[groupState.groups.length % GROUP_COLORS.length],
    collapsed: false,
  };
  groupState.groups.push(g);
  return g;
}
function assignToGroup(id: number, gid: string) {
  groupState.assign[id] = gid;
  saveGroups();
  refreshChrome();
}
function removeFromGroup(id: number) {
  delete groupState.assign[id];
  pruneGroups();
  saveGroups();
  refreshChrome();
}
function pruneGroups() {
  const used = new Set(Object.values(groupState.assign));
  groupState.groups = groupState.groups.filter((g) => used.has(g.id));
}

// Insertion order of tabs; grouping reorders members to sit together and
// drag-and-drop rearranges. Persisted so ordering survives restarts.
let tabOrder: number[] = [];
function saveOrder() {
  lsSet("gterm-order", JSON.stringify(tabOrder));
}

// ── drag reordering (pointer-based) ─────────────────────────────────────
// Set when a drag completes, so the click that follows pointerup doesn't
// also activate the dropped row.
let dragSuppressClick = false;

function clearDropMarkers() {
  for (const root of [tabbar, sidebarList]) {
    for (const el of root.querySelectorAll(".drop-before, .drop-after, .drop-into, .drop-merge")) {
      el.classList.remove("drop-before", "drop-after", "drop-into", "drop-merge");
    }
  }
}

/// Pointer-based drag reordering, used by both the tab strip (axis "x")
/// and the sidebar (axis "y"). HTML5 drag-and-drop is deliberately not
/// used: inside the frameless window it fails to start drags reliably.
/// Targets are resolved by hit-testing at pointer position, so chrome
/// rebuilds mid-drag are harmless.
function beginPointerDrag(
  e: PointerEvent,
  el: HTMLElement,
  axis: "x" | "y",
  hitSelector: string,
  onDrop: (target: HTMLElement | null, before: boolean, ev: PointerEvent) => void,
  onMerge?: (target: HTMLElement) => void
) {
  if (e.button !== 0) return;
  const start = axis === "x" ? e.clientX : e.clientY;
  let dragging = false;
  const hit = (ev: PointerEvent): HTMLElement | null =>
    (document.elementFromPoint(ev.clientX, ev.clientY)?.closest(hitSelector) as HTMLElement | null);
  const fraction = (t: HTMLElement, ev: PointerEvent): number => {
    const r = t.getBoundingClientRect();
    return axis === "x" ? (ev.clientX - r.left) / r.width : (ev.clientY - r.top) / r.height;
  };
  const isBefore = (t: HTMLElement, ev: PointerEvent): boolean => fraction(t, ev) < 0.5;
  // The middle of a target means "combine", its ends mean "insert here" —
  // the same split browsers use for dropping onto a bookmark folder.
  const isMerge = (t: HTMLElement, ev: PointerEvent): boolean =>
    !!onMerge && !t.classList.contains("group-chip") && Math.abs(fraction(t, ev) - 0.5) < 0.2;
  const onMove = (ev: PointerEvent) => {
    if (!dragging) {
      if (Math.abs((axis === "x" ? ev.clientX : ev.clientY) - start) < 5) return;
      dragging = true;
      el.classList.add("dragging");
    }
    clearDropMarkers();
    const t = hit(ev);
    if (!t || t === el) return;
    if (t.classList.contains("group-chip")) {
      t.classList.add("drop-into");
      return;
    }
    if (isMerge(t, ev)) {
      t.classList.add("drop-merge");
      return;
    }
    t.classList.add(isBefore(t, ev) ? "drop-before" : "drop-after");
  };
  const onUp = (ev: PointerEvent) => {
    window.removeEventListener("pointermove", onMove);
    el.classList.remove("dragging");
    clearDropMarkers();
    if (!dragging) return;
    dragSuppressClick = true;
    const t = hit(ev);
    if (t && t !== el && onMerge && isMerge(t, ev)) {
      onMerge(t);
      return;
    }
    onDrop(t && t !== el ? t : null, t ? isBefore(t, ev) : false, ev);
  };
  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onUp, { once: true });
}

/// Move `dragged` next to `refId` (or to the end when undefined), joining
/// group `gid` or leaving its group when undefined.
function moveTab(dragged: number, refId: number | undefined, before: boolean, gid?: string) {
  tabOrder = tabOrder.filter((t) => t !== dragged);
  const insertAt =
    refId === undefined
      ? tabOrder.length
      : tabOrder.indexOf(refId) + (before ? 0 : 1);
  tabOrder.splice(insertAt, 0, dragged);
  if (gid) {
    groupState.assign[dragged] = gid;
  } else {
    delete groupState.assign[dragged];
  }
  pruneGroups();
  saveGroups();
  saveOrder();
  refreshChrome();
}

type CursorStyle = "bar" | "block" | "underline";

interface ThemeDef {
  label: string;
  tint: "white" | "black"; // chrome derives by mixing bg toward this
  // A theme is a whole look, not just colors — these are its defaults,
  // each individually overridable in settings.
  font: string;
  lineHeight: number;
  cursorStyle: CursorStyle;
  /// Built-in decorative background in the theme's palette.
  bgArt: string;
  /// How much of the art shows through the terminal cells, 0-100.
  /// Busier art gets a lower value so text stays legible; omitted
  /// means 100 (fully see-through). The user setting overrides it.
  transparency?: number;
  xterm: ITheme;
}

/// Effective see-through amount: explicit user setting wins, else the
/// theme's own default, else fully see-through.
function effTransparency(): number {
  const v = config.bg_transparency ?? currentTheme().transparency ?? 100;
  return Math.min(100, Math.max(0, v));
}

function mkTheme(
  label: string,
  tint: "white" | "black",
  look: [string, number, CursorStyle],
  bgArt: string,
  bg: string,
  fg: string,
  ansi: string[]
): ThemeDef {
  return {
    label,
    tint,
    font: look[0],
    lineHeight: look[1],
    cursorStyle: look[2],
    bgArt,
    xterm: {
      background: bg,
      foreground: fg,
      cursor: fg,
      cursorAccent: bg,
      selectionBackground: `${ansi[4]}55`,
      black: ansi[0], red: ansi[1], green: ansi[2], yellow: ansi[3],
      blue: ansi[4], magenta: ansi[5], cyan: ansi[6], white: ansi[7],
      brightBlack: ansi[8], brightRed: ansi[9], brightGreen: ansi[10], brightYellow: ansi[11],
      brightBlue: ansi[12], brightMagenta: ansi[13], brightCyan: ansi[14], brightWhite: ansi[15],
    },
  };
}

const THEMES: Record<string, ThemeDef> = {
  // The one a new install gets: a flat background, one typeface, and the
  // sixteen colours a terminal is supposed to have. Every other theme
  // here paints art behind the text, which is a lovely thing to *choose*
  // and a strange thing to be handed before you have run a command.
  //
  // Deliberately dull, and deliberately first in the picker: it is the
  // one to come back to when a theme turns out to be too much.
  plain: mkTheme("Plain", "white", ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"], "linear-gradient(180deg, rgb(24,25,28), rgb(24,25,28))", "#18191c", "#dcdde0", [
    "#2a2c31", "#e07b7b", "#8fbf8f", "#d6bd7a", "#7aa6d6", "#b48ec9", "#78b8bd", "#c8cacf",
    "#5a5d66", "#eb9494", "#a8d2a8", "#e4d199", "#9bc0e6", "#c9aada", "#95cdd1", "#eceef2",
  ]),
  "one-dark": mkTheme("One Dark", "white", ['"Cascadia Mono", Consolas, monospace', 1.1, "bar"], 'linear-gradient(rgba(15,17,21,0.52), rgba(15,17,21,0.66)), url("/backgrounds/onedark.png") center / cover no-repeat, linear-gradient(180deg, rgb(15,17,21), rgb(15,17,21))', "#0f1115", "#d7dae0", [
    "#1c1f26", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#d7dae0",
    "#5c6370", "#ef7d85", "#a9d387", "#f0cd8a", "#74bdf7", "#d48ce8", "#67c5d0", "#f0f2f6",
  ]),
  dracula: mkTheme("Dracula", "white", ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "block"], 'linear-gradient(rgba(40,42,54,0.5), rgba(40,42,54,0.64)), url("/backgrounds/dracula.png") center / cover no-repeat, linear-gradient(180deg, rgb(40,42,54), rgb(40,42,54))', "#282a36", "#f8f8f2", [
    "#21222c", "#ff5555", "#50fa7b", "#f1fa8c", "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
    "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5", "#d6acff", "#ff92df", "#a4ffff", "#ffffff",
  ]),
  nord: mkTheme("Nord", "white", ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"], 'linear-gradient(rgba(46,52,64,0.52), rgba(46,52,64,0.66)), url("/backgrounds/nord.png") center / cover no-repeat, linear-gradient(180deg, rgb(46,52,64), rgb(46,52,64))', "#2e3440", "#d8dee9", [
    "#3b4252", "#bf616a", "#a3be8c", "#ebcb8b", "#81a1c1", "#b48ead", "#88c0d0", "#e5e9f0",
    "#7b88a1", "#bf616a", "#a3be8c", "#f4dda1", "#81a1c1", "#b48ead", "#8fbcbb", "#eceff4",
  ]),
  gruvbox: mkTheme("Gruvbox Dark", "white", ["Consolas, monospace", 1.1, "block"], 'linear-gradient(rgba(40,40,40,0.5), rgba(40,40,40,0.66)), url("/backgrounds/gruvbox.png") center / cover no-repeat, linear-gradient(180deg, rgb(40,40,40), rgb(40,40,40))', "#282828", "#ebdbb2", [
    "#282828", "#fb4934", "#98971a", "#d79921", "#458588", "#b16286", "#689d6a", "#a89984",
    "#928374", "#fb4934", "#b8bb26", "#fabd2f", "#83a598", "#d3869b", "#8ec07c", "#ebdbb2",
  ]),
  "tokyo-night": mkTheme("Tokyo Night", "white", ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "bar"], 'linear-gradient(rgba(26,27,38,0.5), rgba(26,27,38,0.64)), url("/backgrounds/tokyonight.png") center / cover no-repeat, linear-gradient(180deg, rgb(26,27,38), rgb(26,27,38))', "#1a1b26", "#c0caf5", [
    "#15161e", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#a9b1d6",
    "#7982b4", "#f7768e", "#9ece6a", "#e0af68", "#7aa2f7", "#bb9af7", "#7dcfff", "#c0caf5",
  ]),
  catppuccin: mkTheme("Catppuccin Mocha", "white", ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"], 'linear-gradient(rgba(30,30,46,0.52), rgba(30,30,46,0.66)), url("/backgrounds/catppuccin.png") center / cover no-repeat, linear-gradient(180deg, rgb(30,30,46), rgb(30,30,46))', "#1e1e2e", "#cdd6f4", [
    "#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
    "#7f849c", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#a6adc8",
  ]),
  "solarized-dark": mkTheme("Solarized Dark", "white", ["Consolas, monospace", 1.1, "underline"], 'linear-gradient(rgba(0,43,54,0.55), rgba(0,43,54,0.7)), url("/backgrounds/solarizeddark.png") center / cover no-repeat, linear-gradient(180deg, rgb(0,43,54), rgb(0,43,54))', "#002b36", "#839496", [
    "#073642", "#dc322f", "#859900", "#b58900", "#268bd2", "#d33682", "#2aa198", "#eee8d5",
    "#657b83", "#cb4b16", "#78909a", "#eed968", "#839496", "#6c71c4", "#93a1a1", "#fdf6e3",
  ]),
  "solarized-light": mkTheme("Solarized Light", "black", ["Consolas, monospace", 1.1, "underline"], 'linear-gradient(rgba(253,246,227,0.45), rgba(253,246,227,0.58)), url("/backgrounds/solarizedlight.png") center / cover no-repeat, linear-gradient(180deg, rgb(253,246,227), rgb(253,246,227))', "#fdf6e3", "#586e75", [
    "#073642", "#dc322f", "#6f7d00", "#8f6c00", "#268bd2", "#d33682", "#1f857c", "#eee8d5",
    "#49606a", "#b04214", "#5c727b", "#705a00", "#66787f", "#6c71c4", "#6d838b", "#fdf6e3",
  ]),
};

// Hermes (nous research style): International Klein Blue field, noise
// grain, edge vignette, chartreuse accent.
THEMES.hermes = mkTheme(
  "Hermes",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "block"],
  `url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='180' height='180'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.85' numOctaves='2'/%3E%3CfeColorMatrix values='0 0 0 0 1 0 0 0 0 1 0 0 0 0 1 0 0 0 0.05 0'/%3E%3C/filter%3E%3Crect width='180' height='180' filter='url(%23n)'/%3E%3C/svg%3E") repeat, url("/backgrounds/hermes.png") center / cover no-repeat, linear-gradient(0deg, #0000f2, #0000f2)`,
  "#0000f2",
  "#f5f5f5",
  [
    "#0000a8", "#ff7a85", "#9dffb0", "#edff45", "#9db8ff", "#e0a8ff", "#8df4ff", "#f5f5f5",
    "#8a8aff", "#ffa9b2", "#c4ffd0", "#f6ff8f", "#c0d2ff", "#eec6ff", "#c2f9ff", "#ffffff",
  ]
);
THEMES.hermes.xterm.cursor = "#edff45";
THEMES.hermes.xterm.selectionBackground = "#edff4540";

// Nous (nousresearch brand book): ink on paper — photocopy grain over
// off-white, black ink, Courier New (their lead font), and accents from
// "The Blues of Nous" cyanotype palette.
THEMES.nous = mkTheme(
  "Nous",
  "black",
  ['"Courier New", Consolas, monospace', 1.2, "block"],
  `url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='160' height='160'%3E%3Cfilter id='n'%3E%3CfeTurbulence type='fractalNoise' baseFrequency='0.9' numOctaves='2'/%3E%3CfeColorMatrix values='0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0.06 0'/%3E%3C/filter%3E%3Crect width='160' height='160' filter='url(%23n)'/%3E%3C/svg%3E") repeat, url("/backgrounds/nous.png") center / cover no-repeat, linear-gradient(180deg, #fbfaf7, #f1efe9)`,
  "#f7f5f0",
  "#141414",
  [
    "#141414", "#b3261e", "#1d6f42", "#8a6d00", "#0471a9", "#7b2d8b", "#0e7c86", "#f7f5f0",
    "#5a5a5a", "#d64545", "#2c8f58", "#7a6000", "#2b93cc", "#9c4fae", "#157d86", "#ffffff",
  ]
);
THEMES.nous.xterm.cursor = "#0471a9";
THEMES.nous.xterm.selectionBackground = "#0471a935";

THEMES.monokai = mkTheme(
  "Monokai",
  "white",
  ["Consolas, monospace", 1.1, "block"],
  'linear-gradient(rgba(39,40,34,0.45), rgba(39,40,34,0.6)), url("/backgrounds/monokai.png") center / cover no-repeat, linear-gradient(180deg, rgb(39,40,34), rgb(39,40,34))',
  "#272822",
  "#f8f8f2",
  [
    "#272822", "#f92672", "#a6e22e", "#e6db74", "#66d9ef", "#ae81ff", "#a1efe4", "#f8f8f2",
    "#75715e", "#ff6188", "#b9f18d", "#f1e694", "#8be9ff", "#c39fff", "#c1f5ec", "#ffffff",
  ]
);

THEMES.matrix = mkTheme(
  "Matrix",
  "white",
  ["Consolas, monospace", 1.15, "block"],
  'linear-gradient(rgba(1,6,3,0.6), rgba(1,6,3,0.72)), url("/backgrounds/matrix.png") center / cover no-repeat, linear-gradient(180deg, #04140a, #010604)',
  "#020a02",
  "#00f050",
  [
    "#020a02", "#ff7a68", "#00e65c", "#b3f05a", "#33cc99", "#55e0b5", "#7dffd4", "#ccffdd",
    "#1f8f4a", "#ff9c8a", "#4dff8f", "#d0ff85", "#66d9ad", "#99ffcc", "#b3ffe6", "#eafff2",
  ]
);
THEMES.matrix.xterm.cursor = "#00ff66";
THEMES.matrix.xterm.selectionBackground = "#00ff6633";

THEMES["amber-crt"] = mkTheme(
  "Amber CRT",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.1, "block"],
  'linear-gradient(rgba(16,11,0,0.5), rgba(16,11,0,0.66)), url("/backgrounds/ambercrt.png") center / cover no-repeat, linear-gradient(180deg, #140d02, #0a0600)',
  "#100b00",
  "#ffb000",
  [
    "#100b00", "#ff8c42", "#e0a500", "#ffcf40", "#d1a05a", "#ff9966", "#ffd27a", "#ffe0b3",
    "#8a6a1a", "#ffa26b", "#ffc23d", "#ffe066", "#e6b877", "#ffb98a", "#ffe2a1", "#fff2d9",
  ]
);
THEMES["amber-crt"].xterm.cursor = "#ffb000";
THEMES["amber-crt"].xterm.selectionBackground = "#ffb00033";

THEMES.synthwave = mkTheme(
  "Synthwave '84",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "block"],
  'linear-gradient(rgba(27,20,48,0.5), rgba(27,20,48,0.62)), url("/backgrounds/synthwave.png") center / cover no-repeat, linear-gradient(180deg, #1b1430 0%, #2d1f45 60%, #241b2f 100%)',
  "#241b2f",
  "#f0eff1",
  [
    "#241b2f", "#fe4450", "#72f1b8", "#fede5d", "#61b8ff", "#ff7edb", "#03edf9", "#f0eff1",
    "#8a7fb3", "#ff6b74", "#94f5cb", "#ffe97d", "#85caff", "#ff9ce6", "#66f5ff", "#ffffff",
  ]
);
THEMES.synthwave.xterm.cursor = "#ff7edb";
THEMES.synthwave.xterm.selectionBackground = "#ff7edb3d";

// The grid is the whole theme: no sun, no mountains, no car. Synthwave
// above already owns the sunset, so this one is the floor, its mirrored
// ceiling, and a horizon bright enough to be the only light in the room.
THEMES.outrun = mkTheme(
  "Outrun",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.2, "block"],
  'linear-gradient(rgba(18,4,38,0.42), rgba(18,4,38,0.62)), url("/backgrounds/outrun.png") center / cover no-repeat, linear-gradient(180deg, #120426, #1d0733)',
  "#120426",
  "#e8e3ff",
  [
    "#120426", "#ff3864", "#2de2c1", "#ffd319", "#3ab0ff", "#f038ff", "#22e0ff", "#d9d4f0",
    "#6b5f8f", "#ff6b8b", "#5ff0d4", "#ffe45e", "#74c8ff", "#ff7bf7", "#7ceeff", "#fdfbff",
  ]
);
THEMES.outrun.xterm.cursor = "#22e0ff";
THEMES.outrun.xterm.selectionBackground = "#f038ff33";

THEMES.everforest = mkTheme(
  "Everforest",
  "white",
  ["Consolas, monospace", 1.2, "bar"],
  'linear-gradient(rgba(45,53,59,0.5), rgba(45,53,59,0.66)), url("/backgrounds/everforest.png") center / cover no-repeat, linear-gradient(180deg, rgb(45,53,59), rgb(45,53,59))',
  "#2d353b",
  "#d3c6aa",
  [
    "#2d353b", "#e67e80", "#a7c080", "#dbbc7f", "#7fbbb3", "#d699b6", "#83c092", "#d3c6aa",
    "#7a8478", "#ec8f91", "#b4cf9a", "#e3c78f", "#93cbc4", "#e0accd", "#9ad0a9", "#ece2c8",
  ]
);

// ── pop culture pack ────────────────────────────────────────────────────

THEMES.bladerunner = mkTheme(
  "Blade Runner",
  "white",
  ["Consolas, monospace", 1.15, "bar"],
  'linear-gradient(rgba(9,14,18,0.45), rgba(9,14,18,0.58)), url("/backgrounds/bladerunner.png") center / cover no-repeat, linear-gradient(180deg, #0e1a20, #090e12)',
  "#0d1418",
  "#d9e6ea",
  [
    "#0d1418", "#ff6b4a", "#4ecfa8", "#ffb454", "#45b8d8", "#e86ab0", "#52e0e0", "#d9e6ea",
    "#5c7078", "#ff8f73", "#7fe6c6", "#ffc77d", "#79d2ec", "#f795cb", "#8cf0ef", "#f2fbfd",
  ]
);

THEMES.tron = mkTheme(
  "TRON",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "block"],
  'linear-gradient(rgba(5,8,12,0.35), rgba(5,8,12,0.5)), url("/backgrounds/tron.png") center / cover no-repeat, linear-gradient(180deg, rgb(5,8,12), rgb(5,8,12))',
  "#05080c",
  "#bfefff",
  [
    "#05080c", "#ff8836", "#5ce8b6", "#ffd35c", "#4dc4ff", "#b389ff", "#00e5ff", "#bfefff",
    "#3d5a66", "#ffa366", "#8af0d4", "#ffe08a", "#85d7ff", "#cbadff", "#66eeff", "#eafaff",
  ]
);
THEMES.tron.xterm.cursor = "#00e5ff";
THEMES.tron.xterm.selectionBackground = "#00e5ff33";

THEMES.lcars = mkTheme(
  "LCARS",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(0,0,0,0.3), rgba(0,0,0,0.42)), url("/backgrounds/lcars.png") center / cover no-repeat, linear-gradient(180deg, rgb(0,0,0), rgb(0,0,0))',
  "#000000",
  "#ffcc99",
  [
    "#000000", "#e07a66", "#99cc66", "#ffcc66", "#9999ff", "#cc99cc", "#99ccff", "#ffcc99",
    "#666699", "#ff9977", "#b8e086", "#ffd98c", "#b8b8ff", "#e0b8e0", "#b8dcff", "#ffe6cc",
  ]
);
THEMES.lcars.xterm.cursor = "#ff9933";
THEMES.lcars.xterm.selectionBackground = "#ff993340";

THEMES.hyperspace = mkTheme(
  "Hyperspace",
  "white",
  ["Consolas, monospace", 1.15, "block"],
  'linear-gradient(rgba(5,5,16,0.3), rgba(5,5,16,0.4)), url("/backgrounds/hyperspace.jpg") center / cover no-repeat, linear-gradient(180deg, #070716, #03030a)',
  "#050510",
  "#e8e6d8",
  [
    "#050510", "#ff4d4d", "#57e389", "#ffe81f", "#4d9fff", "#b878ff", "#66e0ff", "#e8e6d8",
    "#565b78", "#ff8080", "#85f0ac", "#fff066", "#80baff", "#d0a3ff", "#99ecff", "#ffffff",
  ]
);
THEMES.hyperspace.xterm.cursor = "#ffe81f";
THEMES.hyperspace.xterm.selectionBackground = "#ffe81f33";

THEMES.gameboy = mkTheme(
  "Game Boy",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.1, "block"],
  'linear-gradient(rgba(15,56,15,0.5), rgba(15,56,15,0.64)), url("/backgrounds/gameboy.png") center / cover no-repeat, linear-gradient(180deg, rgb(15,56,15), rgb(15,56,15))',
  "#0f380f",
  "#9bbc0f",
  [
    "#0f380f", "#cc7755", "#8bac0f", "#b3bd4a", "#6fa08a", "#a08db8", "#86c9a8", "#cadc9f",
    "#5a8a5a", "#e09a80", "#a3cf3f", "#d4de7a", "#93c2a8", "#bfb0d6", "#a8e0c4", "#e6f0c8",
  ]
);
THEMES.gameboy.xterm.cursor = "#9bbc0f";
THEMES.gameboy.xterm.selectionBackground = "#9bbc0f33";

THEMES.dune = mkTheme(
  "Dune",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "underline"],
  'linear-gradient(rgba(23,15,7,0.38), rgba(23,15,7,0.52)), url("/backgrounds/dune.jpg") center / cover no-repeat, linear-gradient(180deg, #241708, #170f07)',
  "#1a120a",
  "#e8d5b0",
  [
    "#1a120a", "#d9603a", "#a8a060", "#e0a33c", "#4f9edb", "#b8798f", "#7fbfae", "#e8d5b0",
    "#7a6a52", "#f08a5f", "#c2bf7a", "#f2c266", "#7ab8f0", "#d49cb0", "#9fd9c8", "#f7ecd8",
  ]
);

THEMES.cyberpunk = mkTheme(
  "Cyberpunk",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "block"],
  'linear-gradient(rgba(10,10,18,0.35), rgba(10,10,18,0.5)), url("/backgrounds/cyberpunk.png") center / cover no-repeat, linear-gradient(180deg, #0d0d12, #16101f)',
  "#0d0d12",
  "#eaeaf0",
  [
    "#14141c", "#ff2a6d", "#05ffa1", "#fcee0a", "#00b8ff", "#ff5cf4", "#00f0ff", "#c7c7d1",
    "#7a7a92", "#ff6b95", "#6bffc4", "#fff65c", "#66d4ff", "#ff9df7", "#7dffff", "#ffffff",
  ]
);
THEMES.cyberpunk.xterm.cursor = "#fcee0a";
THEMES.cyberpunk.xterm.selectionBackground = "#00f0ff3d";

THEMES["deus-ex"] = mkTheme(
  "Deus Ex",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.2, "underline"],
  'linear-gradient(rgba(10,9,6,0.42), rgba(10,9,6,0.58)), url("/backgrounds/deusex.png") center / cover no-repeat, linear-gradient(180deg, #0e0b06, #060503)',
  "#0a0906",
  "#e2cf9a",
  [
    "#12100b", "#d4522f", "#9aa762", "#e0a83a", "#7fa8c4", "#c095c6", "#7fc0b5", "#c9b985",
    "#8a7f5c", "#e57a52", "#b8c47f", "#f3c95f", "#9dc6dc", "#d6b5da", "#a4d8cf", "#f2e6c0",
  ]
);
THEMES["deus-ex"].xterm.cursor = "#e0a83a";
THEMES["deus-ex"].xterm.selectionBackground = "#e0a83a3d";

THEMES.umbrella = mkTheme(
  "Umbrella Corp",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(12,13,16,0.45), rgba(12,13,16,0.6)), url("/backgrounds/umbrella.png") center / cover no-repeat, linear-gradient(180deg, #0c0e11, #060608)',
  "#0c0e11",
  "#e3e6ea",
  [
    "#14171c", "#e02b2b", "#4fb477", "#d9a441", "#4d8fd6", "#c65fa8", "#56c2c9", "#b9c0c8",
    "#7a838e", "#ff5f5f", "#7ede9f", "#ffd45c", "#82b6ea", "#e394cd", "#8fdde3", "#f2f5f8",
  ]
);
THEMES.umbrella.xterm.cursor = "#e02b2b";
THEMES.umbrella.xterm.selectionBackground = "#e02b2b40";

THEMES.space = mkTheme(
  "Deep Space",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(7,11,22,0.38), rgba(7,11,22,0.52)), url("/backgrounds/space.png") center / cover no-repeat, linear-gradient(180deg, #060913, #0a0e1c)',
  "#070b16",
  "#d2e4f5",
  [
    "#101a2c", "#ff6b7a", "#55e6b0", "#ffd479", "#6aa6ff", "#c48aff", "#59dfff", "#d2e4f5",
    "#5d6e8c", "#ff94a0", "#8af0cb", "#ffe3a1", "#96c2ff", "#d9b3ff", "#8fe9ff", "#f0f6fc",
  ]
);
THEMES.space.xterm.cursor = "#59dfff";
THEMES.space.xterm.selectionBackground = "#59dfff33";

// Pip-Boy: monochrome phosphor-green wrist-console CRT — dial gauge,
// waveform, and meter HUD behind scanlines.
THEMES.pipboy = mkTheme(
  "Pip-Boy",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.2, "block"],
  'linear-gradient(rgba(4,16,9,0.42), rgba(4,16,9,0.58)), url("/backgrounds/pipboy.png") center / cover no-repeat, linear-gradient(180deg, #08170d, #04100a)',
  "#06130a",
  "#1aff80",
  [
    "#06130a", "#ff8d7a", "#1de876", "#a9f06e", "#2fd98f", "#63e8a8", "#7dffc9", "#c4ffdf",
    "#1e7a44", "#ffab99", "#4dff9d", "#c9ff90", "#5ce8ab", "#9effc9", "#c2ffe0", "#ebfff3",
  ]
);
THEMES.pipboy.xterm.cursor = "#3aff95";
THEMES.pipboy.xterm.selectionBackground = "#1aff8033";

// NieR: the YoRHa menu look — beige paper, olive-gray ink, bronze
// accent, drop-shadowed UI bars in the backdrop.
THEMES.nier = mkTheme(
  "NieR",
  "black",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "block"],
  'linear-gradient(rgba(214,209,188,0.35), rgba(214,209,188,0.48)), url("/backgrounds/nier.png") center / cover no-repeat, linear-gradient(180deg, #d6d1bc, #c7c2af)',
  "#d1ccb5",
  "#454138",
  [
    "#454138", "#a3492f", "#5f7134", "#8a6c22", "#6e5a2e", "#7d5165", "#4f7266", "#c9c4ad",
    "#5c574a", "#8a3d27", "#4d5c2a", "#66501a", "#57482a", "#684458", "#3f5d52", "#d6d1bc",
  ]
);

THEMES.nostromo = mkTheme(
  "Nostromo",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(4,16,10,0.4), rgba(4,16,10,0.56)), url("/backgrounds/nostromo.png") center / cover no-repeat, linear-gradient(180deg, #04100a, #020a06)',
  "#04100a",
  "#b8e0c4",
  [
    "#04100a", "#ff8272", "#4fd087", "#a8d87a", "#4fd0a0", "#7fd8b8", "#9de8cc", "#c2e8d0",
    "#2a7a52", "#ffa090", "#72e8a8", "#c8f0a0", "#7fe0b8", "#a8f0d0", "#c8f8e0", "#e8fff2",
  ]
);
THEMES.nostromo.xterm.cursor = "#4fd087";

THEMES.c64 = mkTheme(
  "Commodore 64",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.1, "block"],
  'linear-gradient(rgba(58,46,134,0.3), rgba(58,46,134,0.42)), url("/backgrounds/c64.png") center / cover no-repeat, linear-gradient(180deg, #3a2e86, #322874)',
  "#3a2e86",
  "#b8b3f0",
  [
    "#2a2066", "#e08a80", "#8fd076", "#d8e08a", "#8f86e0", "#c88ad0", "#8fd0d8", "#c4c0f0",
    "#8a80d8", "#f0a89e", "#a8e890", "#e8f0a0", "#a8a0f0", "#e0a8e8", "#a8e8f0", "#eeeaff",
  ]
);

THEMES.wargames = mkTheme(
  "WOPR",
  "white",
  ["Consolas, monospace", 1.15, "block"],
  'linear-gradient(rgba(4,7,13,0.4), rgba(4,7,13,0.56)), url("/backgrounds/wargames.png") center / cover no-repeat, linear-gradient(180deg, #04070d, #020409)',
  "#04070d",
  "#cfe2f8",
  [
    "#04070d", "#ff7f7f", "#6fe0a8", "#ffd47f", "#6ab4ff", "#b08fff", "#7fd4ff", "#c8ddf2",
    "#3a5578", "#ff9d9d", "#95f0c0", "#ffe4a8", "#8fc8ff", "#c8aaff", "#a8e4ff", "#eaf4ff",
  ]
);
THEMES.wargames.xterm.cursor = "#6ab4ff";

THEMES.macintosh = mkTheme(
  "Macintosh",
  "black",
  ["Consolas, monospace", 1.1, "block"],
  'linear-gradient(rgba(244,244,238,0.3), rgba(244,244,238,0.42)), url("/backgrounds/macintosh.png") center / cover no-repeat, linear-gradient(180deg, #f4f4ee, #ecece6)',
  "#f4f4ee",
  "#1a1a1a",
  [
    "#1a1a1a", "#a03328", "#2f6b2f", "#7a5a00", "#2f4f8f", "#6f3f8f", "#22656f", "#d8d8d0",
    "#5a5a55", "#8a2a20", "#265a26", "#665200", "#274578", "#5c3378", "#1e5560", "#ffffff",
  ]
);

THEMES.lumon = mkTheme(
  "Lumon",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.25, "block"],
  'linear-gradient(rgba(6,20,35,0.38), rgba(6,20,35,0.54)), url("/backgrounds/lumon.png") center / cover no-repeat, linear-gradient(180deg, #061423, #040d18)',
  "#061423",
  "#a8e8e8",
  [
    "#061423", "#ff8291", "#5fe0b8", "#b8e8a0", "#45d8d8", "#7fc8f0", "#8ff0f0", "#c2e8ea",
    "#2a6070", "#ffa2ae", "#85f0cc", "#d0f8b8", "#6fe8e8", "#a0d8ff", "#b8f8f8", "#eafcfc",
  ]
);
THEMES.lumon.xterm.cursor = "#45d8d8";

THEMES.nerv = mkTheme(
  "NERV",
  "white",
  ["Consolas, monospace", 1.1, "block"],
  'linear-gradient(rgba(12,6,4,0.4), rgba(12,6,4,0.56)), url("/backgrounds/nerv.png") center / cover no-repeat, linear-gradient(180deg, #0c0604, #070302)',
  "#0c0604",
  "#ffb454",
  [
    "#0c0604", "#ff5252", "#58e05a", "#ffd23f", "#ff8c1a", "#e08aa0", "#7fd0c0", "#f0cfa0",
    "#7a4a20", "#ff7a7a", "#7ff080", "#ffe070", "#ffa64d", "#f0a8bc", "#a0e8d8", "#fff2dc",
  ]
);
THEMES.nerv.xterm.cursor = "#ff8c1a";
THEMES.nerv.xterm.selectionBackground = "#ff8c1a40";

THEMES.aperture = mkTheme(
  "Aperture",
  "black",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(240,240,236,0.3), rgba(240,240,236,0.42)), url("/backgrounds/aperture.png") center / cover no-repeat, linear-gradient(180deg, #f0f0ec, #e6e6e0)',
  "#f0f0ec",
  "#26282a",
  [
    "#26282a", "#b03a2a", "#3f6b28", "#8a6000", "#2f6fc4", "#7a4098", "#25707a", "#d8d8d4",
    "#5c5e60", "#993322", "#33591f", "#6b4b00", "#265a9e", "#623380", "#1e5a62", "#ffffff",
  ]
);

THEMES.sheikah = mkTheme(
  "Sheikah",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(15,22,32,0.36), rgba(15,22,32,0.52)), url("/backgrounds/sheikah.png") center / cover no-repeat, linear-gradient(180deg, #0f1620, #0a0f16)',
  "#0f1620",
  "#8fe8d8",
  [
    "#0f1620", "#ff8a7a", "#69e8c0", "#e8c87a", "#58d8c8", "#b09af0", "#7fe0f0", "#c8e8e4",
    "#4a7276", "#ffa89a", "#8ff8d4", "#f8dc9a", "#7fe8d8", "#c8b4f8", "#a8ecf8", "#eafcf8",
  ]
);
THEMES.sheikah.xterm.cursor = "#58d8c8";

THEMES.blueprint = mkTheme(
  "Blueprint",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(21,63,102,0.3), rgba(21,63,102,0.42)), url("/backgrounds/blueprint.png") center / cover no-repeat, linear-gradient(180deg, #153f66, #10314f)',
  "#153f66",
  "#eaf2fb",
  [
    "#0e2c48", "#ff9d8a", "#8fe0b0", "#ffd98f", "#7fb8e8", "#c0a8f0", "#8fd8e8", "#d8e8f6",
    "#6a90b6", "#ffb8a8", "#aef0c8", "#ffe8b0", "#a0ccf0", "#d4c0f8", "#b0e8f4", "#f4f9ff",
  ]
);

THEMES.missionctl = mkTheme(
  "Mission Control",
  "white",
  ["Consolas, monospace", 1.15, "bar"],
  'linear-gradient(rgba(10,15,26,0.35), rgba(10,15,26,0.55)), url("/backgrounds/missionctl.jpg") center / cover no-repeat, linear-gradient(180deg, #0a0f1a, #0a0f1a)',
  "#0a0f1a",
  "#d2e0f0",
  [
    "#0a0f1a", "#ff7f72", "#55e0a0", "#ffce6b", "#6ab8ff", "#c493f0", "#66d8e8", "#c8d8ea",
    "#455a75", "#ff9d94", "#7ff0be", "#ffe094", "#90ccff", "#d8b0f8", "#90e8f4", "#ecf4fc",
  ]
);
THEMES.missionctl.xterm.cursor = "#6ab8ff";

THEMES.redacted = mkTheme(
  "Redacted",
  "black",
  ['"Courier New", monospace', 1.25, "underline"],
  'linear-gradient(rgba(239,236,226,0.32), rgba(239,236,226,0.44)), url("/backgrounds/redacted.png") center / cover no-repeat, linear-gradient(180deg, #efece2, #e5e1d4)',
  "#efece2",
  "#2c2822",
  [
    "#2c2822", "#a8342a", "#4a6431", "#7d5c1e", "#50617c", "#7a4a68", "#3f6b66", "#d8d4c6",
    "#5c574c", "#8f2a22", "#3d5528", "#615015", "#3f4f68", "#663d58", "#33574f", "#fbf8f0",
  ]
);

THEMES.persona = mkTheme(
  "Phantom",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.1, "block"],
  'linear-gradient(rgba(13,5,8,0.4), rgba(13,5,8,0.55)), url("/backgrounds/persona.png") center / cover no-repeat, linear-gradient(180deg, #0d0508, #070204)',
  "#0d0508",
  "#f2e8ea",
  [
    "#0d0508", "#f03050", "#7fd070", "#f0c060", "#e8283c", "#e070a0", "#70c8d8", "#e0d4d8",
    "#6a4a52", "#ff5c74", "#a0e890", "#ffd880", "#ff5064", "#f0a0c0", "#a0e0ec", "#fdf6f8",
  ]
);
THEMES.persona.xterm.cursor = "#e8283c";
THEMES.persona.xterm.selectionBackground = "#e8283c40";

THEMES.akira = mkTheme(
  "Akira",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.1, "block"],
  'linear-gradient(rgba(14,6,10,0.4), rgba(14,6,10,0.55)), url("/backgrounds/akira.png") center / cover no-repeat, linear-gradient(180deg, #0e060a, #070204)',
  "#0e060a",
  "#f0dcd8",
  [
    "#0e060a", "#ff5c50", "#8fd08a", "#ffca7a", "#ff4d5e", "#e08ab8", "#7fc8d8", "#e6d4d8",
    "#7a525c", "#ff7d70", "#aae8a0", "#ffdc9a", "#ff7382", "#f0a8cc", "#a0e0ec", "#fbf0f2",
  ]
);
THEMES.akira.xterm.cursor = "#ff4d5e";
THEMES.akira.xterm.selectionBackground = "#ff4d5e40";

THEMES.bebop = mkTheme(
  "Bebop",
  "white",
  ["Consolas, monospace", 1.2, "bar"],
  'linear-gradient(rgba(10,15,28,0.38), rgba(10,15,28,0.54)), url("/backgrounds/bebop.png") center / cover no-repeat, linear-gradient(180deg, #0a0f1c, #060a14)',
  "#0a0f1c",
  "#e8dcc0",
  [
    "#0a0f1c", "#ff7a6b", "#8fd0a0", "#ffce6b", "#e8a83c", "#c08ad0", "#7fc8d0", "#dcd2b8",
    "#4c5670", "#ff9c90", "#aae8bc", "#ffe094", "#f0c068", "#d8aae0", "#a0e0e8", "#f6efe0",
  ]
);
THEMES.bebop.xterm.cursor = "#e8a83c";

THEMES.scouter = mkTheme(
  "Scouter",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.1, "block"],
  'linear-gradient(rgba(8,18,8,0.4), rgba(8,18,8,0.56)), url("/backgrounds/scouter.png") center / cover no-repeat, linear-gradient(180deg, #081208, #040a04)',
  "#081208",
  "#9df08f",
  [
    "#081208", "#ff6b5e", "#6fe060", "#d8e87a", "#55d848", "#a0d890", "#8ff0c0", "#c8f0c0",
    "#3f7a3c", "#ff8d80", "#8ff080", "#ecf89a", "#7de86e", "#c0e8b0", "#b0f8d8", "#eafce8",
  ]
);
THEMES.scouter.xterm.cursor = "#6fe060";
THEMES.scouter.xterm.selectionBackground = "#55d84840";

THEMES.backrooms = mkTheme(
  "Backrooms",
  "black",
  ['"Lucida Console", Consolas, monospace', 1.2, "block"],
  'linear-gradient(rgba(213,201,138,0.28), rgba(213,201,138,0.4)), url("/backgrounds/backrooms.png") center / cover no-repeat, linear-gradient(180deg, #d5c98a, #c4b878)',
  "#d5c98a",
  "#3a3418",
  [
    "#3a3418", "#9c3a28", "#4f6626", "#7a5c14", "#6b5e1e", "#7a4a58", "#3f6858", "#c2b678",
    "#5f5738", "#86301f", "#425420", "#5c4a0e", "#4c4a22", "#663d4a", "#335548", "#e8dfae",
  ]
);

THEMES.swordfish = mkTheme(
  "Swordfish",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(5,11,20,0.38), rgba(5,11,20,0.54)), url("/backgrounds/swordfish.png") center / cover no-repeat, linear-gradient(180deg, #050b14, #03060c)',
  "#050b14",
  "#c8e8f8",
  [
    "#050b14", "#ff6e7a", "#5ee8b0", "#ffd47f", "#4fd8ff", "#b48aff", "#7fe8ff", "#cfe0ee",
    "#3c5a72", "#ff93a0", "#88f0c8", "#ffe4a8", "#7fe0ff", "#cbaaff", "#a8f0ff", "#ecf6fc",
  ]
);
THEMES.swordfish.xterm.cursor = "#4fd8ff";

THEMES.hackers = mkTheme(
  "Hackers",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.1, "block"],
  'linear-gradient(rgba(10,6,18,0.4), rgba(10,6,18,0.55)), url("/backgrounds/hackers.png") center / cover no-repeat, linear-gradient(180deg, #0a0612, #05030a)',
  "#0a0612",
  "#c0f0d0",
  [
    "#0a0612", "#ff5c74", "#39e878", "#e8e060", "#ff4dd8", "#c86aff", "#5ee8e8", "#d0e8d8",
    "#5a4a6e", "#ff85a0", "#66ff9d", "#f0ec8a", "#ff7de4", "#d898ff", "#8af0f0", "#f0fcf4",
  ]
);
THEMES.hackers.xterm.cursor = "#39e878";
THEMES.hackers.xterm.selectionBackground = "#ff4dd840";

THEMES.galactica = mkTheme(
  "Galactica",
  "white",
  ["Consolas, monospace", 1.15, "block"],
  'linear-gradient(rgba(13,10,6,0.38), rgba(13,10,6,0.54)), url("/backgrounds/galactica.png") center / cover no-repeat, linear-gradient(180deg, #0d0a06, #070503)',
  "#0d0a06",
  "#e8d4ac",
  [
    "#0d0a06", "#ff6b5e", "#9dd07f", "#ffce7a", "#d8a850", "#c89ad0", "#8fc8c0", "#e0d0b0",
    "#6e5c3e", "#ff8d80", "#bce89d", "#ffe0a0", "#e8c070", "#e0b8e8", "#a8e0d8", "#f8ecd8",
  ]
);
THEMES.galactica.xterm.cursor = "#d8a850";

THEMES.skicabin = mkTheme(
  "Ski Cabin",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(36,26,18,0.4), rgba(36,26,18,0.55)), url("/backgrounds/skicabin.png") center / cover no-repeat, linear-gradient(180deg, #241a12, #1a120c)',
  "#241a12",
  "#ecdcc4",
  [
    "#241a12", "#ff8a70", "#a8c87f", "#f0c078", "#e0954a", "#d8a0b8", "#8fc8d8", "#e2d4bc",
    "#7a6650", "#ffa890", "#c4e09d", "#ffd89a", "#f0b070", "#ecc0d0", "#b0e0ec", "#f8f0e0",
  ]
);
THEMES.skicabin.xterm.cursor = "#e0954a";

THEMES.rave = mkTheme(
  "Rave",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.1, "bar"],
  'linear-gradient(rgba(8,3,12,0.42), rgba(8,3,12,0.58)), url("/backgrounds/rave.png") center / cover no-repeat, linear-gradient(180deg, #070309, #040106)',
  "#070309",
  "#eae0f4",
  [
    "#070309", "#ff4d6e", "#8fe83c", "#ffe23c", "#ff3de8", "#c86aff", "#3ee8e8", "#dcd4e8",
    "#5c4a70", "#ff7a94", "#b0ff66", "#fff07a", "#ff70f0", "#dc98ff", "#7af8f8", "#f8f2fc",
  ]
);
THEMES.rave.xterm.cursor = "#ff3de8";
THEMES.rave.xterm.selectionBackground = "#ff3de840";

THEMES.datacenter = mkTheme(
  "Datacenter",
  "white",
  ["Consolas, monospace", 1.15, "bar"],
  'linear-gradient(rgba(8,12,17,0.38), rgba(8,12,17,0.54)), url("/backgrounds/datacenter.png") center / cover no-repeat, linear-gradient(180deg, #070b10, #04070a)',
  "#070b10",
  "#cfe0e8",
  [
    "#070b10", "#ff7a72", "#4fe08a", "#ffce6b", "#5fb8e8", "#b89af0", "#6fd8d8", "#ccdae2",
    "#3e5566", "#ff9c94", "#7cf0ac", "#ffe094", "#88ccf0", "#ccb0f8", "#98e8e8", "#eef6fa",
  ]
);
THEMES.datacenter.xterm.cursor = "#4fe08a";

THEMES.sakura = mkTheme(
  "Sakura",
  "black",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(246,233,238,0.3), rgba(246,233,238,0.42)), url("/backgrounds/sakura.png") center / cover no-repeat, linear-gradient(180deg, #f6e9ee, #eeD8e2)',
  "#f6e9ee",
  "#4a3540",
  [
    "#4a3540", "#b03a4c", "#4f7a4a", "#8a6224", "#c25d84", "#8a4a78", "#3f7a72", "#e8d2da",
    "#6e5560", "#963142", "#42663e", "#6e4e1c", "#a04a6e", "#744064", "#356861", "#fdf6f8",
  ]
);
THEMES.sakura.xterm.cursor = "#c25d84";

THEMES.pride = mkTheme(
  "Pride",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "bar"],
  'linear-gradient(rgba(18,16,26,0.4), rgba(18,16,26,0.55)), url("/backgrounds/pride.png") center / cover no-repeat, linear-gradient(180deg, #12101a, #09080e)',
  "#12101a",
  "#eae4f0",
  [
    "#12101a", "#e43c3c", "#46c85a", "#fad23c", "#4682f0", "#9646d2", "#3cc8c8", "#ded6e8",
    "#5a5270", "#ff6b6b", "#6ee87f", "#ffe470", "#79a8ff", "#c07ae8", "#70e8e8", "#f8f2fc",
  ]
);
THEMES.pride.xterm.cursor = "#fad23c";

THEMES.valorant = mkTheme(
  "Valorant",
  "black",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(236,232,225,0.3), rgba(236,232,225,0.42)), url("/backgrounds/valorant.png") center / cover no-repeat, linear-gradient(180deg, #ece8e1, #e2ddd4)',
  "#ece8e1",
  "#1f2326",
  [
    "#1f2326", "#c22638", "#3f6b3a", "#7a5a10", "#2f5f96", "#7a3f6b", "#26686b", "#d8d4cc",
    "#55595c", "#a81e2e", "#33582f", "#61480a", "#264e7c", "#653257", "#1d5457", "#fbf9f5",
  ]
);

THEMES.csgo = mkTheme(
  "Counter-Strike",
  "white",
  ["Consolas, monospace", 1.15, "bar"],
  'linear-gradient(rgba(16,20,27,0.38), rgba(16,20,27,0.54)), url("/backgrounds/csgo.png") center / cover no-repeat, linear-gradient(180deg, #10141b, #080b10)',
  "#10141b",
  "#d6dde5",
  [
    "#10141b", "#ff6f61", "#5ae06f", "#de9b35", "#78aaf0", "#b48ae0", "#6fd0d8", "#ccd4dc",
    "#5c6d80", "#ff9084", "#84f095", "#ffc35e", "#9cc4f8", "#ccaaf0", "#96e4ea", "#eef3f8",
  ]
);
THEMES.csgo.xterm.cursor = "#de9b35";

THEMES.dbd = mkTheme(
  "Dead by Daylight",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.2, "block"],
  'linear-gradient(rgba(12,10,14,0.4), rgba(12,10,14,0.55)), url("/backgrounds/dbd.png") center / cover no-repeat, linear-gradient(180deg, #0c0a0e, #060508)',
  "#0c0a0e",
  "#d4ccd2",
  [
    "#0c0a0e", "#c8404a", "#6f9c72", "#c89a4a", "#5f7f9c", "#8f6f9c", "#5f9c96", "#cac2c8",
    "#635b68", "#e25c66", "#8fbc92", "#e8bc6c", "#82a4c2", "#b092c2", "#84c2bc", "#efe9ee",
  ]
);
THEMES.dbd.xterm.cursor = "#c8404a";
THEMES.dbd.xterm.selectionBackground = "#c8404a40";

THEMES.library = mkTheme(
  "Library",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(27,40,56,0.36), rgba(27,40,56,0.52)), url("/backgrounds/library.png") center / cover no-repeat, linear-gradient(180deg, #1b2838, #101720)',
  "#1b2838",
  "#c7d5e0",
  [
    "#1b2838", "#e07a72", "#6cc290", "#e0b568", "#66c0f4", "#a88ae0", "#6fc4d0", "#c0cdd8",
    "#516b82", "#f0968e", "#8ee0ac", "#f5d086", "#8ad4ff", "#c4a8f0", "#92e0ea", "#e8f0f6",
  ]
);
THEMES.library.xterm.cursor = "#66c0f4";

THEMES.blade = mkTheme(
  "Blade",
  "white",
  ["Consolas, monospace", 1.15, "block"],
  'linear-gradient(rgba(8,22,16,0.4), rgba(8,22,16,0.56)), url("/backgrounds/blade.png") center / cover no-repeat, linear-gradient(180deg, #081610, #040c08)',
  "#081610",
  "#cfe8bc",
  [
    "#081610", "#ff7a6b", "#76e03c", "#d0e05a", "#5ad07f", "#a8d86f", "#6fd8b0", "#c6dcb6",
    "#3f6b3c", "#ff9a8c", "#9bf00b", "#e4f07a", "#7fe8a0", "#c8f090", "#96ecd0", "#eefae0",
  ]
);
THEMES.blade.xterm.cursor = "#9bf00b";

THEMES.cartridge = mkTheme(
  "Cartridge",
  "black",
  ['"Lucida Console", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(246,240,232,0.3), rgba(246,240,232,0.42)), url("/backgrounds/cartridge.png") center / cover no-repeat, linear-gradient(180deg, #f6f0e8, #ece4da)',
  "#f6f0e8",
  "#2c282c",
  [
    "#2c282c", "#c0182a", "#3f6b2a", "#7a5a0a", "#2a5c9c", "#77367f", "#1f6a68", "#dcd4ca",
    "#5c565c", "#a61020", "#345824", "#614707", "#204b80", "#622b68", "#175552", "#fdfaf6",
  ]
);

THEMES.polygon = mkTheme(
  "Polygon",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(6,18,54,0.36), rgba(6,18,54,0.52)), url("/backgrounds/polygon.png") center / cover no-repeat, linear-gradient(180deg, #061236, #030a20)',
  "#061236",
  "#d0e0f8",
  [
    "#061236", "#ff7d8a", "#5ad8a0", "#ffd07a", "#6aa8ff", "#b48af0", "#6fd8ea", "#c8d8f0",
    "#556da0", "#ff9ba6", "#82e8ba", "#ffe0a2", "#8cc0ff", "#ccaaf8", "#96e8f4", "#eef4fd",
  ]
);
THEMES.polygon.xterm.cursor = "#6aa8ff";

THEMES.nightclub = mkTheme(
  "Nightclub",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "bar"],
  'linear-gradient(rgba(16,6,26,0.4), rgba(16,6,26,0.55)), url("/backgrounds/nightclub.png") center / cover no-repeat, linear-gradient(180deg, #10061a, #08030f)',
  "#10061a",
  "#ecdcf4",
  [
    "#10061a", "#ff5c8a", "#5ad8b0", "#ffb43c", "#ff46b4", "#785aff", "#3cdcdc", "#dccae8",
    "#70558c", "#ff85a8", "#82e8c8", "#ffcc70", "#ff7ccc", "#a08cff", "#70e8e8", "#f8effc",
  ]
);
THEMES.nightclub.xterm.cursor = "#ff46b4";
THEMES.nightclub.xterm.selectionBackground = "#ff46b440";

THEMES.speakeasy = mkTheme(
  "Speakeasy",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(34,22,16,0.4), rgba(34,22,16,0.55)), url("/backgrounds/speakeasy.png") center / cover no-repeat, linear-gradient(180deg, #221610, #150d09)',
  "#221610",
  "#f0dcc0",
  [
    "#221610", "#e0705c", "#9cb86a", "#e0aa50", "#c68a3c", "#c08a9c", "#7fb8ac", "#e2d2ba",
    "#6e5442", "#f0907c", "#bcd88a", "#f5c878", "#e0a860", "#d8a8b8", "#a0d8cc", "#faf0e0",
  ]
);
THEMES.speakeasy.xterm.cursor = "#e0aa50";

THEMES.penguin = mkTheme(
  "Penguin",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(18,20,26,0.36), rgba(18,20,26,0.52)), url("/backgrounds/penguin.png") center / cover no-repeat, linear-gradient(180deg, #12141a, #0a0b0f)',
  "#12141a",
  "#d4dae6",
  [
    "#12141a", "#e86f6f", "#7fc86f", "#e8a03c", "#6f9fe8", "#b48ae0", "#5fc4c4", "#ccd2de",
    "#5a6270", "#ff8f8f", "#a0e08f", "#f5bc63", "#8fbcf5", "#ccaaf0", "#8fdcdc", "#eef2f8",
  ]
);
THEMES.penguin.xterm.cursor = "#e8a03c";

THEMES.cupertino = mkTheme(
  "Cupertino",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(26,18,48,0.36), rgba(26,18,48,0.52)), url("/backgrounds/cupertino.png") center / cover no-repeat, linear-gradient(180deg, #1a1230, #100a20)',
  "#1a1230",
  "#e6e2f0",
  [
    "#1a1230", "#ff6f61", "#5ad880", "#ffcc4d", "#0a84ff", "#bf5af2", "#5ac8d8", "#dcd6ea",
    "#5e5480", "#ff8f84", "#82e8a4", "#ffdd80", "#5aa8ff", "#d68cf7", "#82dce8", "#f6f2fc",
  ]
);
THEMES.cupertino.xterm.cursor = "#0a84ff";

THEMES.material = mkTheme(
  "Material",
  "white",
  ["Consolas, monospace", 1.15, "bar"],
  'linear-gradient(rgba(18,20,19,0.36), rgba(18,20,19,0.52)), url("/backgrounds/material.png") center / cover no-repeat, linear-gradient(180deg, #121413, #0a0c0b)',
  "#121413",
  "#e0e8e2",
  [
    "#121413", "#ef5350", "#3ddc84", "#ffca28", "#42a5f5", "#ab47bc", "#26c6da", "#d6ded8",
    "#5a6460", "#ff7b78", "#69f0a4", "#ffdd5c", "#6fc0ff", "#ce7ade", "#5ce0ec", "#f2faf4",
  ]
);
THEMES.material.xterm.cursor = "#3ddc84";

THEMES.chicago = mkTheme(
  "Chicago",
  "black",
  ['"Lucida Console", Consolas, monospace', 1.1, "block"],
  'linear-gradient(rgba(192,192,192,0.3), rgba(192,192,192,0.42)), url("/backgrounds/chicago.png") center / cover no-repeat, linear-gradient(180deg, #c0c0c0, #b4b4b4)',
  "#c0c0c0",
  "#000000",
  [
    "#000000", "#8a0000", "#006100", "#4a3a00", "#000080", "#6a0068", "#005a5a", "#3f3f3f",
    "#565656", "#a80000", "#00730d", "#5c4600", "#0000b4", "#7c0078", "#006e6e", "#ffffff",
  ]
);
THEMES.chicago.xterm.cursor = "#000080";

THEMES.aero = mkTheme(
  "Aero",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(12,46,96,0.32), rgba(12,46,96,0.46)), url("/backgrounds/aero.png") center / cover no-repeat, linear-gradient(180deg, #0c2e60, #061a3c)',
  "#0c2e60",
  "#e2eefc",
  [
    "#0c2e60", "#ff8a80", "#7fe0a8", "#ffd782", "#6ab8f0", "#c0a0f0", "#7fdcec", "#d8e4f4",
    "#5c7aa8", "#ffa8a0", "#a0f0c4", "#ffe4a8", "#96d0ff", "#d8bcff", "#a4ecf8", "#f4f9ff",
  ]
);
THEMES.aero.xterm.cursor = "#6ab8f0";

THEMES.fluent = mkTheme(
  "Fluent",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(16,20,26,0.36), rgba(16,20,26,0.52)), url("/backgrounds/fluent.png") center / cover no-repeat, linear-gradient(180deg, #10141a, #090c10)',
  "#10141a",
  "#dfe6ee",
  [
    "#10141a", "#e8646e", "#4fc98a", "#e8a33c", "#3aa0ee", "#a97ce0", "#3fc8d8", "#d2dae4",
    "#5a6675", "#ff8288", "#72e0a6", "#f5bf62", "#68bcff", "#c69cf0", "#68e0ec", "#f0f6fc",
  ]
);
THEMES.fluent.xterm.cursor = "#3aa0ee";

// DOS: the 16-colour CGA/EGA palette. Red and blue are lifted off
// their historical values (#aa0000 / #0000aa) - on black those are
// famously unreadable and fail the contrast audit.
THEMES.dos = mkTheme(
  "DOS",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.1, "block"],
  'linear-gradient(rgba(0,0,0,0.34), rgba(0,0,0,0.5)), url("/backgrounds/dos.png") center / cover no-repeat, linear-gradient(180deg, #000000, #000000)',
  "#000000",
  "#aaaaaa",
  [
    "#000000", "#d43535", "#00aa00", "#aa5500", "#5878e8", "#aa00aa", "#00aaaa", "#aaaaaa",
    "#555555", "#ff5555", "#55ff55", "#ffff55", "#5555ff", "#ff55ff", "#55ffff", "#ffffff",
  ]
);
THEMES.dos.xterm.cursor = "#aaaaaa";

THEMES.coral = mkTheme(
  "Coral",
  "black",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(242,240,233,0.3), rgba(242,240,233,0.42)), url("/backgrounds/coral.png") center / cover no-repeat, linear-gradient(180deg, #f2f0e9, #e8e4da)',
  "#f2f0e9",
  "#3d3929",
  [
    "#3d3929", "#b04a2a", "#4a6b34", "#7a5a14", "#39618f", "#7a447a", "#2a6a66", "#ddd8cb",
    "#5f5a48", "#94381c", "#3b5626", "#61470b", "#2c4e75", "#623562", "#1f5450", "#fdfbf6",
  ]
);
THEMES.coral.xterm.cursor = "#c25f3d";

THEMES.monochrome = mkTheme(
  "Monochrome",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(10,10,10,0.34), rgba(10,10,10,0.5)), url("/backgrounds/monochrome.png") center / cover no-repeat, linear-gradient(180deg, #0a0a0a, #050505)',
  "#0a0a0a",
  "#e8e8e8",
  [
    "#0a0a0a", "#c99a9a", "#9ec49e", "#c9c19a", "#9aaec9", "#c09ac0", "#9ac6c6", "#d2d2d2",
    "#606060", "#e0b4b4", "#bce0bc", "#e6dcb4", "#b8c8e6", "#dcb8dc", "#b4e0e0", "#fafafa",
  ]
);
THEMES.monochrome.xterm.cursor = "#f2f2f2";

THEMES.git = mkTheme(
  "Git",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(20,23,28,0.36), rgba(20,23,28,0.52)), url("/backgrounds/git.png") center / cover no-repeat, linear-gradient(180deg, #14171c, #0c0e12)',
  "#14171c",
  "#d6dbe1",
  [
    "#14171c", "#f05033", "#3fb950", "#d29922", "#58a6ff", "#bc8cff", "#56cfd8", "#ccd3da",
    "#59626d", "#ff7a5c", "#68d97c", "#f0be4c", "#82c0ff", "#d4b0ff", "#82e4ec", "#eef3f8",
  ]
);
THEMES.git.xterm.cursor = "#f05033";

THEMES.circuit = mkTheme(
  "Circuit",
  "white",
  ["Consolas, monospace", 1.15, "block"],
  'linear-gradient(rgba(10,32,20,0.36), rgba(10,32,20,0.52)), url("/backgrounds/circuit.png") center / cover no-repeat, linear-gradient(180deg, #0a2014, #06150d)',
  "#0a2014",
  "#d4e6cc",
  [
    "#0a2014", "#e07a5f", "#6fc46f", "#c69c3e", "#5fae9c", "#b08ac4", "#5fc0b4", "#c8dcc0",
    "#4a6b52", "#f09a80", "#92dc92", "#f2d888", "#84ccbc", "#ccaadc", "#84dcd0", "#e8f4e0",
  ]
);
THEMES.circuit.xterm.cursor = "#c69c3e";

THEMES.whiteboard = mkTheme(
  "Whiteboard",
  "black",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(250,250,248,0.3), rgba(250,250,248,0.42)), url("/backgrounds/whiteboard.png") center / cover no-repeat, linear-gradient(180deg, #fafaf8, #f0f0ee)',
  "#fafaf8",
  "#2a2a2c",
  [
    "#2a2a2c", "#c03636", "#2f7a46", "#7a5a10", "#2f6fd0", "#7a3f96", "#1f6f7a", "#dcdcda",
    "#5c5c5e", "#a52828", "#256237", "#61470a", "#2456a4", "#61307a", "#175961", "#ffffff",
  ]
);
THEMES.whiteboard.xterm.cursor = "#2f6fd0";

THEMES.panic = mkTheme(
  "Kernel Panic",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(14,3,3,0.36), rgba(14,3,3,0.52)), url("/backgrounds/panic.png") center / cover no-repeat, linear-gradient(180deg, #0e0303, #070101)',
  "#0e0303",
  "#e8d0d0",
  [
    "#0e0303", "#ff4646", "#8fc48f", "#e0a860", "#8fa8d8", "#d08ac0", "#7fc4c4", "#dcc8c8",
    "#6b4a4a", "#ff7070", "#b0e0b0", "#f5c684", "#b0c8f0", "#e8aad8", "#a4e0e0", "#fdeeee",
  ]
);
THEMES.panic.xterm.cursor = "#ff4646";
THEMES.panic.xterm.selectionBackground = "#ff464640";

// E-Ink: near-grayscale on purpose. The hues are only strong enough to
// tell the ANSI slots apart — 16 identical grays would be unusable.
THEMES.eink = mkTheme(
  "E-Ink",
  "black",
  ['"Cascadia Mono", Consolas, monospace', 1.25, "block"],
  'linear-gradient(rgba(237,236,232,0.3), rgba(237,236,232,0.42)), url("/backgrounds/eink.png") center / cover no-repeat, linear-gradient(180deg, #edece8, #e2e1dc)',
  "#edece8",
  "#2b2b2b",
  [
    "#2b2b2b", "#6b4a4a", "#44543f", "#5c5330", "#3f4a5c", "#544458", "#3d5252", "#cfcecb",
    "#5e5e5e", "#523636", "#33422f", "#463f22", "#2e374a", "#403244", "#2c3f3f", "#ffffff",
  ]
);

THEMES.punchcard = mkTheme(
  "Punch Card",
  "black",
  ['"Lucida Console", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(232,223,198,0.3), rgba(232,223,198,0.42)), url("/backgrounds/punchcard.png") center / cover no-repeat, linear-gradient(180deg, #e8dfc6, #ded4b8)',
  "#e8dfc6",
  "#3c3628",
  [
    "#3c3628", "#a03a24", "#46602c", "#71570e", "#35577f", "#6f3f6b", "#2a635c", "#d2c8ac",
    "#5e5744", "#853018", "#374d21", "#5b4508", "#284467", "#583154", "#1f4e48", "#fbf6e8",
  ]
);

THEMES.mainframe = mkTheme(
  "Mainframe",
  "white",
  ['"Lucida Console", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(0,20,0,0.34), rgba(0,20,0,0.5)), url("/backgrounds/mainframe.png") center / cover no-repeat, linear-gradient(180deg, #001400, #000a00)',
  "#001400",
  "#33ff33",
  [
    "#001400", "#ff6b6b", "#33ff33", "#e0e04a", "#5ad8d8", "#d88ad8", "#5affd8", "#c8e8c8",
    "#2a7a2a", "#ff9090", "#7cff7c", "#f0f080", "#8ae8e8", "#e8aae8", "#90ffe4", "#eaffea",
  ]
);
THEMES.mainframe.xterm.cursor = "#33ff33";

THEMES.duck = mkTheme(
  "Rubber Duck",
  "black",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.2, "block"],
  'linear-gradient(rgba(253,244,214,0.3), rgba(253,244,214,0.42)), url("/backgrounds/duck.png") center / cover no-repeat, linear-gradient(180deg, #fdf4d6, #f4e9c2)',
  "#fdf4d6",
  "#453c1c",
  [
    "#453c1c", "#b0431f", "#4a6624", "#7d5a06", "#2f5f8f", "#77406f", "#256863", "#e0d5b0",
    "#66593a", "#953313", "#3a521a", "#634603", "#245176", "#5f3159", "#1b524e", "#fffdf4",
  ]
);
THEMES.duck.xterm.cursor = "#d99a10";

// Zenburn: the classic low-contrast palette, unchanged.
THEMES.zenburn = mkTheme(
  "Zenburn",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(63,63,63,0.3), rgba(63,63,63,0.44)), url("/backgrounds/zenburn.png") center / cover no-repeat, linear-gradient(180deg, #3f3f3f, #363636)',
  "#3f3f3f",
  "#dcdccc",
  [
    "#3f3f3f", "#cc9393", "#7f9f7f", "#d0bf8f", "#6ca0a3", "#dc8cc3", "#93e0e3", "#dcdccc",
    "#709080", "#dca3a3", "#bfebbf", "#f0dfaf", "#8cd0d3", "#ec93d3", "#93e0e3", "#ffffff",
  ]
);
THEMES.zenburn.xterm.cursor = "#8cd0d3";

THEMES.containers = mkTheme(
  "Containers",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(10,40,64,0.34), rgba(10,40,64,0.5)), url("/backgrounds/containers.png") center / cover no-repeat, linear-gradient(180deg, #0a2840, #061a2a)',
  "#0a2840",
  "#cfe4f2",
  [
    "#0a2840", "#ff7f72", "#4fd08a", "#e8b45a", "#2496ed", "#a88ae8", "#5fc8dc", "#c4d8e8",
    "#58809e", "#ff9d92", "#7ce8ac", "#f5cc80", "#5fb4ff", "#c4aaf5", "#88e0f0", "#eaf4fc",
  ]
);
THEMES.containers.xterm.cursor = "#2496ed";

THEMES.helm = mkTheme(
  "Helm",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(12,26,62,0.34), rgba(12,26,62,0.5)), url("/backgrounds/helm.png") center / cover no-repeat, linear-gradient(180deg, #0c1a3e, #071026)',
  "#0c1a3e",
  "#d4dcf0",
  [
    "#0c1a3e", "#ff8080", "#5ad8a0", "#e8c46a", "#5a8cf5", "#ac8af0", "#5fc8e0", "#c8d4ec",
    "#4a5c88", "#ff9e9e", "#82e8bc", "#f5d894", "#88b0ff", "#c8aaf8", "#8ae0f0", "#eef2fc",
  ]
);
THEMES.helm.xterm.cursor = "#5a8cf5";

// ── Utility themes ──────────────────────────────────────────────────────
// These earn their place by doing a job, not setting a mood, so they stay
// flat: a busy backdrop is the opposite of what a high-contrast or
// low-blue-light theme is for. No PNG, just a plain ground.

// Maximum legibility: pure black, bold white, saturated primaries. For a
// bright room, a projector, or eyes that want no ambiguity between colours.
THEMES["high-contrast"] = mkTheme(
  "High Contrast",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "block"],
  "linear-gradient(180deg, rgb(0,0,0), rgb(0,0,0))",
  "#000000",
  "#ffffff",
  [
    "#000000", "#ff4d4d", "#33ff66", "#ffe14d", "#4db8ff", "#ff66ff", "#4dffff", "#ffffff",
    "#808080", "#ff8080", "#80ff99", "#ffee80", "#99d6ff", "#ff99ff", "#99ffff", "#ffffff",
  ]
);
THEMES["high-contrast"].xterm.cursor = "#ffffff";
THEMES["high-contrast"].xterm.selectionBackground = "#ffffff55";

// Okabe–Ito, the palette designed so no two hues collide for the common
// forms of colour blindness: red is shifted to vermillion, green to a
// bluish teal, so a diff or a log stays readable.
THEMES.colorblind = mkTheme(
  "Colorblind Safe",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  "linear-gradient(180deg, rgb(27,30,35), rgb(23,26,30))",
  "#1b1e23",
  "#e6e8ea",
  [
    "#2a2e34", "#d55e00", "#009e73", "#f0e442", "#0072b2", "#cc79a7", "#56b4e9", "#d7dbe0",
    "#5c636e", "#ff8c3c", "#26c79a", "#ffe95e", "#4ba6e0", "#e59cc4", "#86cef2", "#ffffff",
  ]
);
THEMES.colorblind.xterm.cursor = "#56b4e9";

// Low blue light for the evening: everything shifted warm, blues pulled
// back toward slate and tan so the screen stops arguing with the hour.
THEMES["night-shift"] = mkTheme(
  "Night Shift",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  "linear-gradient(180deg, rgb(26,21,18), rgb(20,16,13))",
  "#1a1512",
  "#ecdcc2",
  [
    "#33291f", "#e0715c", "#b9a05a", "#e0a44e", "#a98f6b", "#cf8f7a", "#c2a878", "#deccb0",
    "#6b5a48", "#ef8a72", "#cdb56e", "#f0bd6a", "#c9a06b", "#e0a68f", "#d4bc8a", "#f6ecd8",
  ]
);
THEMES["night-shift"].xterm.cursor = "#e0a44e";

// ── Nature & time-of-day ────────────────────────────────────────────────

THEMES.aurora = mkTheme(
  "Aurora",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(10,15,30,0.4), rgba(10,15,30,0.56)), url("/backgrounds/aurora.png") center / cover no-repeat, linear-gradient(180deg, #0a0f1e, #05070f)',
  "#0a0f1e",
  "#d6e3f0",
  [
    "#16203a", "#e06c8a", "#6ee7a0", "#d9e07a", "#6aa6f0", "#b98cf0", "#66d9e0", "#c6d3e6",
    "#52627e", "#f08aa4", "#8ff0bd", "#e6ee96", "#8fc0ff", "#cba6ff", "#8fe8f0", "#eaf2ff",
  ]
);
THEMES.aurora.xterm.cursor = "#6ee7a0";

THEMES["golden-hour"] = mkTheme(
  "Golden Hour",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(30,20,20,0.44), rgba(30,20,20,0.6)), url("/backgrounds/golden-hour.png") center / cover no-repeat, linear-gradient(180deg, #1e1414, #120b0b)',
  "#1e1414",
  "#f4e3cf",
  [
    "#3a2a24", "#e56b5a", "#c9a15a", "#f0b45a", "#d98a6a", "#e08a9a", "#e0a878", "#f0dcc4",
    "#6e5148", "#f28a72", "#dcbb70", "#ffc873", "#eaa383", "#f2a6b4", "#f0c79a", "#fbeeda",
  ]
);
THEMES["golden-hour"].xterm.cursor = "#f0b45a";

THEMES.abyss = mkTheme(
  "Abyss",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(5,8,15,0.42), rgba(5,8,15,0.58)), url("/backgrounds/abyss.png") center / cover no-repeat, linear-gradient(180deg, #05080f, #02040a)',
  "#05080f",
  "#b8ccd6",
  [
    "#0e1a24", "#d96a7a", "#4fd6b0", "#7fb0c0", "#3f8fd6", "#8f7fd6", "#3fd6e0", "#a8c0cc",
    "#3f5a68", "#f08a98", "#74e6c8", "#9fcede", "#6fb0e6", "#ab9ee6", "#74e6f0", "#d6e8ee",
  ]
);
THEMES.abyss.xterm.cursor = "#3fd6e0";

THEMES.obsidian = mkTheme(
  "Obsidian",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(12,9,6,0.4), rgba(12,9,6,0.56)), url("/backgrounds/obsidian.png") center / cover no-repeat, linear-gradient(180deg, #0c0906, #060403)',
  "#0c0906",
  "#e6d2c2",
  [
    "#241612", "#ff5a3c", "#c78a3a", "#ffa23c", "#7a6ab0", "#e06a6a", "#d98a5a", "#e0ccbc",
    "#6e4a36", "#ff7a5a", "#e0a85a", "#ffbe5a", "#9a8ad0", "#f28a8a", "#f0aa7a", "#f6e6d8",
  ]
);
THEMES.obsidian.xterm.cursor = "#ff5a3c";

// ── Games ───────────────────────────────────────────────────────────────

THEMES.hades = mkTheme(
  "Hades",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "block"],
  'linear-gradient(rgba(20,16,15,0.46), rgba(20,16,15,0.62)), url("/backgrounds/hades.png") center / cover no-repeat, linear-gradient(180deg, #14100f, #0a0807)',
  "#14100f",
  "#f0e0d0",
  [
    "#2e211f", "#e23b3b", "#a8b06a", "#f0c04a", "#7a6ad0", "#d05aa0", "#6ac0c0", "#e6d6c6",
    "#6e544e", "#ff5a5a", "#c2ca86", "#ffd66a", "#9a8ae6", "#f07ac0", "#8fe0e0", "#fbeee0",
  ]
);
THEMES.hades.xterm.cursor = "#f0c04a";

THEMES.hollowknight = mkTheme(
  "Hollow Knight",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "bar"],
  'linear-gradient(rgba(13,16,24,0.4), rgba(13,16,24,0.56)), url("/backgrounds/hollowknight.png") center / cover no-repeat, linear-gradient(180deg, #0d1018, #07090f)',
  "#0d1018",
  "#cdd6e6",
  [
    "#1a2030", "#d08a5a", "#6a9ab0", "#b0b8c8", "#5a7ad0", "#9a7ac0", "#6ac0d0", "#c6cfe0",
    "#4a556e", "#e0a06a", "#8fb8cc", "#d0d8e6", "#8fa6e6", "#b89ad6", "#8fd6e6", "#eaf0fa",
  ]
);
THEMES.hollowknight.xterm.cursor = "#cdd6e6";

THEMES.eldenring = mkTheme(
  "Elden Ring",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(18,16,10,0.44), rgba(18,16,10,0.6)), url("/backgrounds/eldenring.png") center / cover no-repeat, linear-gradient(180deg, #12100a, #0a0906)',
  "#12100a",
  "#e6dcc0",
  [
    "#2a2618", "#c05a3a", "#8a9a5a", "#e0b84a", "#6a7a8a", "#a07a9a", "#7aa090", "#d6ccae",
    "#6a6244", "#e07a5a", "#a8b876", "#f6d066", "#8fa0b0", "#c299ba", "#9cc0b0", "#f2ecd4",
  ]
);
THEMES.eldenring.xterm.cursor = "#f6d066";

THEMES.discoelysium = mkTheme(
  "Disco Elysium",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "bar"],
  'linear-gradient(rgba(20,32,31,0.46), rgba(20,32,31,0.62)), url("/backgrounds/discoelysium.png") center / cover no-repeat, linear-gradient(180deg, #14201f, #0c1413)',
  "#14201f",
  "#e0d6c0",
  [
    "#253531", "#b8564e", "#7a9a6a", "#cfa257", "#5a8a9a", "#a06a8a", "#6aa89a", "#d6ccb4",
    "#5a6a64", "#d0766a", "#96b486", "#e6bc76", "#7aa6b6", "#bc8aa6", "#8ac2b4", "#ece2ce",
  ]
);
THEMES.discoelysium.xterm.cursor = "#cfa257";

// ── Film & aesthetic ────────────────────────────────────────────────────

THEMES.hal9000 = mkTheme(
  "HAL 9000",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.2, "block"],
  'linear-gradient(rgba(0,0,0,0.34), rgba(0,0,0,0.5)), url("/backgrounds/hal9000.png") center / cover no-repeat, linear-gradient(180deg, #000000, #000000)',
  "#000000",
  "#d0d0d0",
  [
    "#1a1a1a", "#ff2b1e", "#8a8a8a", "#b0b0b0", "#6a6a6a", "#d02b1e", "#9a9a9a", "#d0d0d0",
    "#606060", "#ff5a4a", "#a8a8a8", "#c8c8c8", "#8a8a8a", "#ff5a4a", "#b8b8b8", "#f0f0f0",
  ]
);
THEMES.hal9000.xterm.cursor = "#ff2b1e";
THEMES.hal9000.xterm.selectionBackground = "#ff2b1e40";

THEMES.mrrobot = mkTheme(
  "Mr. Robot",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "block"],
  'linear-gradient(rgba(10,14,10,0.44), rgba(10,14,10,0.6)), url("/backgrounds/mrrobot.png") center / cover no-repeat, linear-gradient(180deg, #0a0e0a, #050805)',
  "#0a0e0a",
  "#c8f0c8",
  [
    "#12180f", "#e23b3b", "#33d17a", "#b8d13a", "#3a9a6a", "#d03b6a", "#3ad1a0", "#b8e0b8",
    "#4c644c", "#ff5a5a", "#5af0a0", "#d0f05a", "#5ab89a", "#f05a8a", "#5af0c8", "#e0ffe0",
  ]
);
THEMES.mrrobot.xterm.cursor = "#33d17a";

THEMES.vaporwave = mkTheme(
  "Vaporwave",
  "white",
  ['"Cascadia Code", "Cascadia Mono", monospace', 1.15, "block"],
  'linear-gradient(rgba(26,16,48,0.46), rgba(26,16,48,0.62)), url("/backgrounds/vaporwave.png") center / cover no-repeat, linear-gradient(180deg, #1a1030, #100a20)',
  "#1a1030",
  "#f0d6f0",
  [
    "#2e2044", "#ff6ec7", "#6ee0c8", "#f0e07a", "#7a9af0", "#d08ef0", "#6ed0f0", "#ecd6ec",
    "#6a5a92", "#ff9ad6", "#9af0dc", "#f6eca0", "#9ab6f6", "#e0b0f6", "#9ae0f6", "#fbeefb",
  ]
);
THEMES.vaporwave.xterm.cursor = "#ff6ec7";

THEMES.cassette = mkTheme(
  "Cassette Futurism",
  "white",
  ["Consolas, monospace", 1.15, "block"],
  'linear-gradient(rgba(32,28,22,0.5), rgba(32,28,22,0.66)), url("/backgrounds/cassette.png") center / cover no-repeat, linear-gradient(180deg, #201c16, #14110d)',
  "#201c16",
  "#e0d8c0",
  [
    "#332e24", "#cc6650", "#8aa06a", "#e0a84a", "#5a90a0", "#b07a8a", "#6aa8a0", "#d6ccae",
    "#6e6250", "#e0846a", "#a6bc86", "#f0c266", "#7aacba", "#c89aa6", "#8ac6bc", "#ece0c6",
  ]
);
THEMES.cassette.xterm.cursor = "#e0a84a";

// ── Media ───────────────────────────────────────────────────────────────

// The brand palette: green on near-black, the way the app that inspired it
// paints itself. A neutral-plus-green ramp, so the one colour that matters
// is the one that reads.
THEMES.spotify = mkTheme(
  "Spotify",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  'linear-gradient(rgba(18,18,18,0.5), rgba(18,18,18,0.64)), url("/backgrounds/spotify.png") center / cover no-repeat, linear-gradient(180deg, #121212, #0a0a0a)',
  "#121212",
  "#e6e8e6",
  [
    "#191414", "#e06c75", "#1db954", "#c9a84c", "#5c8fd6", "#b06cc9", "#4ec9b0", "#d2d4d2",
    "#5c5c5c", "#ef7a83", "#1ed760", "#e0c46a", "#78a8e6", "#c78ad9", "#6fe0c8", "#ffffff",
  ]
);
THEMES.spotify.xterm.cursor = "#1db954";
THEMES.spotify.xterm.selectionBackground = "#1db95440";

// The live one: its background is the album art of whatever is playing,
// swapped in as the track changes (see nowPlayingArt / setNowPlayingArt).
// A neutral, high-contrast palette because the art behind it is anything
// at all; a flat dark ground when nothing is playing. Reads what's playing
// from Windows' media controls, locally — off unless this theme is picked.
THEMES["now-playing"] = mkTheme(
  "Now Playing",
  "white",
  ['"Cascadia Mono", Consolas, monospace', 1.15, "bar"],
  "linear-gradient(180deg, #0a0a0a, #050505)",
  "#0a0a0a",
  "#ececec",
  [
    "#2a2a2a", "#ff6b6b", "#57d977", "#ffcf5a", "#66aaff", "#d78aff", "#56d6d6", "#d8d8d8",
    "#6a6a6a", "#ff8f8f", "#7fe89a", "#ffdd85", "#90c4ff", "#e3adff", "#85e6e6", "#ffffff",
  ]
);
THEMES["now-playing"].xterm.cursor = "#57d977";

// Per-theme see-through defaults. Busy or bright backdrops (dense text,
// white UI panels, lit floors) veil themselves more so the terminal
// stays legible; sparse dark art keeps the full 100.
for (const [k, v] of Object.entries({
  chicago: 50, macintosh: 55, fluent: 55, aero: 58, library: 58, dos: 60,
  nightclub: 60, cupertino: 62, material: 62, cartridge: 62, penguin: 65,
  rave: 65, valorant: 68, backrooms: 68, lumon: 70, nostromo: 70,
  redacted: 70, nier: 72, "solarized-light": 75, blueprint: 75, swordfish: 75,
  hackers: 75, speakeasy: 75, sakura: 78, matrix: 80, pride: 80,
  skicabin: 80, gameboy: 80, pipboy: 82, csgo: 85, wargames: 85,
  galactica: 85, polygon: 85, bebop: 85, outrun: 85, akira: 88, scouter: 88,
  aperture: 88, c64: 88,
  eink: 55, whiteboard: 58, punchcard: 60, circuit: 66, mainframe: 68,
  panic: 70, git: 72, duck: 80, coral: 82, containers: 82, helm: 85,
  monochrome: 88, zenburn: 95,
  // The new families. Subtle dark art keeps most of its see-through;
  // the brighter or busier grounds veil themselves more.
  cassette: 62, vaporwave: 66, "golden-hour": 72, hades: 78, discoelysium: 78,
  mrrobot: 78, obsidian: 80, eldenring: 82, aurora: 85, abyss: 85,
  hollowknight: 88, hal9000: 90, spotify: 85, "now-playing": 62,
})) {
  if (THEMES[k]) THEMES[k].transparency = v;
}

let themeKey = "one-dark";
function currentTheme(): ThemeDef {
  return THEMES[themeKey] ?? THEMES["one-dark"];
}

// ── user-defined themes ─────────────────────────────────────────────────
// A custom theme picks a built-in as its base (palette, font, art) and
// overrides background, text, accent, and font. Stored in config.json
// under custom_themes; keys are "custom-<index>".
const builtinThemeKeys = Object.keys(THEMES);
function registerCustomThemes() {
  for (const k of Object.keys(THEMES)) {
    if (k.startsWith("custom-")) delete THEMES[k];
  }
  (config.custom_themes ?? []).forEach((ct, i) => {
    const base = THEMES[ct.base ?? "one-dark"] ?? THEMES["one-dark"];
    const x = base.xterm;
    const bg = ct.bg ?? x.background!;
    const fg = ct.fg ?? x.foreground!;
    const ansi = [
      x.black!, x.red!, x.green!, x.yellow!, x.blue!, x.magenta!, x.cyan!, x.white!,
      x.brightBlack!, x.brightRed!, x.brightGreen!, x.brightYellow!,
      x.brightBlue!, x.brightMagenta!, x.brightCyan!, x.brightWhite!,
    ];
    // A changed background keeps things predictable: flat color instead
    // of base art that was palette-matched to different colors.
    const bgArt = ct.bg ? `linear-gradient(0deg, ${bg}, ${bg})` : base.bgArt;
    const t = mkTheme(
      ct.name || `Custom ${i + 1}`,
      base.tint,
      [ct.font || base.font, base.lineHeight, base.cursorStyle],
      bgArt,
      bg,
      fg,
      ansi
    );
    if (ct.accent) {
      t.xterm.blue = ct.accent;
      t.xterm.selectionBackground = `${ct.accent}55`;
    }
    THEMES[`custom-${i}`] = t;
  });
}

// Effective appearance: explicit setting > theme default > baseline.
function effFont(): string {
  return config.font_family || currentTheme().font;
}
function effFontSize(): number {
  return config.font_size || 14;
}
function effLineHeight(): number {
  return config.line_height || currentTheme().lineHeight;
}
function effCursorStyle(): CursorStyle {
  return config.cursor_style || currentTheme().cursorStyle;
}
function effCursorBlink(): boolean {
  return config.cursor_blink ?? true;
}

function effCtrlVPaste(): boolean {
  return config.ctrl_v_paste ?? true;
}

function effCtrlFFind(): boolean {
  return config.ctrl_f_find ?? true;
}

function effRightClick(): string {
  return config.right_click === "paste" ? "paste" : "menu";
}

function effRenderer(): string {
  return config.renderer === "dom" ? "dom" : "auto";
}

let saveTimer: number | undefined;
function saveConfig() {
  window.clearTimeout(saveTimer);
  saveTimer = window.setTimeout(() => {
    invoke("set_config", { value: config }).catch(() => {});
  }, 300);
}

/// Terminal color theme, with a transparent background when a decorative
/// background is active so it shows through the cells.
function effXtermTheme(): ITheme {
  const t = currentTheme().xterm;
  if (!bgActive()) return t;
  // Cells stay fully transparent and the veil lives on the pane instead
  // (--cell-veil). Veiling the cells themselves leaves every pixel that
  // isn't a cell — the gutter, and the remainder where the row grid does
  // not divide evenly into the pane — showing the art at full strength.
  // Hex8 form: xterm's colour parser handles it reliably everywhere.
  return { ...t, background: "#00000000" };
}

/// Push current appearance settings into every open terminal, switching
/// Keep a tab drawing when its WebGL context is lost - a GPU reset, an
/// RDP reconnect, a driver recycle, each common on the VMs and remote
/// desktops this runs on. xterm fires onContextLoss and then draws
/// nothing, freezing on the last frame until something forces a repaint
/// - the "gets stuck on old output, comes back on resize" report, said
/// exactly. Dropping the addon reverts the terminal to the DOM renderer,
/// so it keeps drawing on its own (slower, but drawing). This is the
/// recovery the render-stall watch could until now only report.
function guardWebglContext(tab: Tab) {
  const addon = tab.webgl;
  if (!addon) return;
  addon.onContextLoss(() => {
    // An addon the budget already retired is not this tab's renderer any
    // more; its loss is nothing to recover from.
    if (tab.webgl !== addon) return;
    logUi("render.contextloss", { id: tab.id });
    addon.dispose();
    if (tab.webgl === addon) tab.webgl = undefined; // xterm falls back to DOM.
    // Draw now, so recovery is immediate rather than waiting on new output.
    if (tab.id === activeId) tab.term.refresh(0, tab.term.rows - 1);
    // The DOM renderer keeps drawing, but it is the slow one — and nothing
    // used to climb back onto WebGL once the GPU returned, so a transient
    // loss (killing DWM, an RDP reconnect, a driver recycle) left every
    // affected tab stuck on it. With many busy tabs that is the "high CPU
    // after I killed DWM" report. Try to recover.
    scheduleWebglRecovery(tab);
  });
}

/// When each tab was last on screen, for choosing whose WebGL goes first.
const webglShown = new Map<number, number>();

/// The panes on screen: every leaf of the active tab's layout.
function visibleTabIds(): Set<number> {
  if (activeId === null) return new Set();
  const key = paneTab.get(activeId) ?? activeId;
  return new Set(leavesOf(treeOf(key)));
}

/// Keep the window's WebGL contexts inside WEBGL_MAX_LIVE.
///
/// Whatever is on screen gets WebGL; past the budget, the tabs shown
/// longest ago give theirs up and fall back to the DOM renderer, which
/// costs nothing while hidden. They get WebGL back when shown. Without
/// this every tab held a context, and past 16 Chromium started taking
/// them - see webglbudget.ts for the ring that made.
function budgetWebgl() {
  if (effRenderer() === "dom") return;
  const visible = visibleTabIds();
  const now = performance.now();
  for (const id of visible) {
    webglShown.set(id, now);
    const t = tabs.get(id);
    if (t && !t.webgl) {
      try {
        const addon = new WebglAddon();
        t.term.loadAddon(addon);
        t.webgl = addon;
        guardWebglContext(t);
      } catch {
        t.webgl = undefined;
      }
    }
  }
  const live = [...tabs.values()].filter((t) => t.webgl).map((t) => t.id);
  for (const id of webglEvictions(live, visible, webglShown, WEBGL_MAX_LIVE)) {
    const t = tabs.get(id);
    const addon = t?.webgl;
    if (!t || !addon) continue;
    t.webgl = undefined; // first, so the guard ignores this addon's loss
    window.clearTimeout(t.webglRetryTimer);
    addon.dispose();
    logUi("render.webgl.parked", { id, live: live.length });
  }
}

/// The most attempts a single run of losses gets before the tab is left on
/// the DOM renderer. A GPU that is genuinely gone must not be retried
/// forever; a transient one is back within the first attempt or two.
const WEBGL_RECOVERY_MAX_TRIES = 6;

/// Climb back onto WebGL after a context loss, backing off so a GPU that
/// stays gone cannot spin. Each failed attempt doubles the wait (2s, 4s, …
/// capped at a minute); after `WEBGL_RECOVERY_MAX_TRIES` we give up and
/// stay on DOM, which is drawing, just slowly. A context that then survives
/// a cooldown resets the budget, so a later unrelated loss gets a fresh one.
function scheduleWebglRecovery(tab: Tab) {
  window.clearTimeout(tab.webglRetryTimer);
  const tries = tab.webglTries ?? 0;
  if (tries >= WEBGL_RECOVERY_MAX_TRIES) return;
  const delay = Math.min(2000 * 2 ** tries, 60_000);
  tab.webglRetryTimer = window.setTimeout(() => {
    // Gone, switched to DOM on purpose, or already back: nothing to do.
    if (!tabs.has(tab.id) || effRenderer() === "dom" || tab.webgl) return;
    // Only a tab on screen climbs back. Re-creating a hidden tab's context
    // is what kept the eviction ring going (see webglbudget.ts); a hidden
    // tab gets one from budgetWebgl() when it is shown again.
    if (!visibleTabIds().has(tab.id)) return;
    tab.webglTries = tries + 1;
    try {
      const addon = new WebglAddon();
      tab.term.loadAddon(addon);
      tab.webgl = addon;
      guardWebglContext(tab); // a fresh loss re-enters this same recovery
      if (tab.id === activeId) tab.term.refresh(0, tab.term.rows - 1);
      logUi("render.webgl.recovered", { id: tab.id, tries: tab.webglTries });
      budgetWebgl();
      // Only call it a real recovery once the context has held for a while:
      // a GPU still settling can accept the addon and drop it a frame later,
      // and resetting the budget then would let that loop. Reset only if
      // this very addon is still the tab's after the cooldown.
      window.setTimeout(() => {
        if (tabs.has(tab.id) && tab.webgl === addon) tab.webglTries = 0;
      }, 30_000);
    } catch {
      // The context still is not there — back off and try again; the
      // doubling delay and the attempt cap bound the cost.
      tab.webgl = undefined;
      scheduleWebglRecovery(tab);
    }
  }, delay);
}

/// renderers live when the renderer setting changes.
function applyAppearance() {
  applyBackground();
  // Keep the chrome font in sync with the effective terminal font (theme
  // font, or the user's font-family override).
  document.documentElement.style.setProperty("--ui-font", effFont());
  document.documentElement.style.setProperty("--tab-w", `${config.tab_width ?? 220}px`);
  // A different UI font means different text widths, so the status bar's
  // reserved sizes no longer mean anything.
  statusWidths.clear();
  statusDetailSizes.clear();
  const t = { xterm: effXtermTheme() };
  const wantWebgl = effRenderer() !== "dom";
  for (const tab of tabs.values()) {
    if (!wantWebgl && tab.webgl) {
      const addon = tab.webgl;
      tab.webgl = undefined;
      addon.dispose();
    }
    tab.term.options.theme = t.xterm;
    tab.term.options.fontFamily = effFont();
    tab.term.options.fontSize = effFontSize();
    tab.term.options.lineHeight = effLineHeight();
    tab.term.options.cursorStyle = effCursorStyle();
    tab.term.options.cursorBlink = effCursorBlink();
    if (tab.id === activeId) fitTab(tab);
  }
  budgetWebgl();
}

function applyTheme(key: string) {
  themeKey = THEMES[key] ? key : "one-dark";
  const t = currentTheme();
  const root = document.documentElement.style;
  root.setProperty("--bg", t.xterm.background!);
  root.setProperty("--text", t.xterm.foreground!);
  root.setProperty("--tint", t.tint);
  root.setProperty("--accent", t.xterm.blue!);
  root.setProperty("--danger", t.xterm.red!);
  applyAppearance(); // also refreshes --ui-font from the theme's font
  config.theme = themeKey;
  saveConfig();
  // The live theme needs its picture at once — whatever the poll's clock
  // says, and even when the track was already known (so switching to it
  // with music already playing is not a blank wait for the next change).
  if (themeKey === "now-playing") {
    nowPlayingLastRun = 0;
    void invoke<NowPlaying | null>("now_playing", { art: true })
      .then((np) => {
        if (np) {
          statusCtx.nowplaying = np;
          statusCtx.nowplayingFetched = true;
        }
        setNowPlayingArt(np?.art ?? null);
      })
      .catch(() => {});
  } else if (nowPlayingArt) {
    // Left the theme: drop the cached picture so it cannot flash back the
    // moment the theme is chosen again, before a fresh track has loaded.
    nowPlayingArt = null;
  }
}

function orderedIds(): number[] {
  return [...tabbar.querySelectorAll<HTMLElement>(".tab")].map((el) => Number(el.dataset.id));
}

// ── tiling: a tab is a tree of panes ────────────────────────────────────
// Leaves are sessions, splits divide their space in two at a ratio. This
// is a guillotine model — the same one tmux and i3 use — so any layout
// reachable by repeatedly cutting a rectangle in two is representable,
// and nothing else is (see docs/tiling-panes.md).
//
// A tab is identified by the session it was opened with. If that pane
// closes while others remain, the key moves to a surviving leaf, taking
// the per-tab state (order, group, width) with it.

const layouts = new Map<number, LayoutNode>(); // tabKey -> tree
const paneTab = new Map<number, number>(); // session -> tabKey
const tabFocus = new Map<number, number>(); // tabKey -> focused session
const tabRoots = new Map<number, HTMLElement>(); // tabKey -> container in #panes

/// Smallest a pane may be dragged to, in pixels.
const MIN_PANE = 90;

function treeOf(key: number): LayoutNode {
  return layouts.get(key) ?? { kind: "leaf", id: key };
}

function activeTabKey(): number | undefined {
  return activeId === null ? undefined : paneTab.get(activeId);
}

function focusedOf(key: number): number {
  return tabFocus.get(key) ?? key;
}

/// Number of tabs, which is no longer the same as the number of sessions.
function tabCount(): number {
  return layouts.size;
}

function isSplit(key: number): boolean {
  return treeOf(key).kind === "split";
}

function buildLayoutDom(node: LayoutNode): HTMLElement {
  if (node.kind === "leaf") {
    const el = tabs.get(node.id)?.pane;
    if (el) {
      el.style.flex = "";
      return el;
    }
    // A leaf whose session has gone: keep the shape so the rest of the
    // tree still lays out. Pruned the next time the layout is saved.
    const gap = document.createElement("div");
    gap.className = "pane";
    return gap;
  }
  const box = document.createElement("div");
  box.className = `split ${node.dir}`;
  const a = buildLayoutDom(node.a);
  const b = buildLayoutDom(node.b);
  a.style.flex = `${node.ratio} 1 0`;
  b.style.flex = `${1 - node.ratio} 1 0`;
  const bar = document.createElement("div");
  bar.className = "divider";
  bar.title = "Drag to resize — double-click to even out";
  bar.addEventListener("pointerdown", (e) => beginDividerDrag(e, node, box));
  bar.addEventListener("dblclick", () => {
    node.ratio = 0.5;
    (box.children[0] as HTMLElement).style.flex = "0.5 1 0";
    (box.children[2] as HTMLElement).style.flex = "0.5 1 0";
    const key = activeTabKey();
    if (key !== undefined) fitPanes(key);
    saveLayouts();
  });
  box.append(a, bar, b);
  return box;
}

function beginDividerDrag(e: PointerEvent, node: LayoutNode, box: HTMLElement) {
  if (e.button !== 0 || node.kind !== "split") return;
  e.preventDefault();
  e.stopPropagation();
  const horizontal = node.dir === "row";
  const rect = box.getBoundingClientRect();
  const total = horizontal ? rect.width : rect.height;
  if (total <= 0) return;
  const start = horizontal ? e.clientX : e.clientY;
  const from = node.ratio;
  const first = box.children[0] as HTMLElement;
  const second = box.children[2] as HTMLElement;
  const limit = MIN_PANE / total;
  const onMove = (ev: PointerEvent) => {
    const delta = (horizontal ? ev.clientX : ev.clientY) - start;
    node.ratio = Math.min(1 - limit, Math.max(limit, from + delta / total));
    first.style.flex = `${node.ratio} 1 0`;
    second.style.flex = `${1 - node.ratio} 1 0`;
  };
  const onUp = () => {
    window.removeEventListener("pointermove", onMove);
    const key = activeTabKey();
    if (key !== undefined) fitPanes(key);
    saveLayouts();
  };
  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onUp, { once: true });
}

function renderLayout(key: number) {
  const root = tabRoots.get(key);
  if (!root) return;
  root.replaceChildren(buildLayoutDom(treeOf(key)));
  // Pane headers and the focus ring only make sense once there are two.
  root.classList.toggle("multi", isSplit(key));
  markFocus(key);
  updateSplitChrome();
}

/// Ring the focused pane, but only when there is more than one to tell
/// apart — a lone pane with a highlight border just looks like chrome.
// ── agent status ────────────────────────────────────────────────────────
// What coding agents in the sessions say they are doing, as the daemon
// pushes it (docs/agent-status.md). Rules in agents.ts.
const agentInfo = new Map<number, AgentInfo>();

/// Redraw every tab's agent badge. A tab shows its most urgent pane, so a
/// blocked agent in a side pane is not hidden by a working one in front.
function renderAgentBadges() {
  const enabled = agentStatusEnabled(config);
  const byTab = new Map<number, Array<AgentInfo | undefined>>();
  for (const id of tabs.keys()) {
    const key = paneTab.get(id) ?? id;
    const list = byTab.get(key) ?? [];
    list.push(agentInfo.get(id));
    byTab.set(key, list);
  }
  for (const [key, infos] of byTab) {
    const el = tabs.get(key)?.agentB;
    if (!el) continue;
    const b = agentBadge(mostUrgent(infos), enabled);
    // Only touched on change: the strip relayouts on every write.
    const cls = b ? `tab-agent ${b.cls}` : "tab-agent";
    if (el.className !== cls) el.className = cls;
    if (el.hidden !== !b) el.hidden = !b;
    if (b && el.textContent !== b.glyph) el.textContent = b.glyph;
    const label = b?.label ?? "";
    if (el.title !== label) {
      el.title = label;
      el.setAttribute("aria-label", label);
      // What the badge says, in the log: the visual scene reads it, and so
      // can anyone asking why a tab did or did not change.
      logUi("agent.badge", { id: key, label });
    }
  }
}

// ── repo, branch and changes per session (tasks.ts, core git.rs) ──────

/// Each open session's repo, asked of git every GIT_INFO_MS and at once
/// when its folder changes. null: not in a repo.
const gitInfos = new Map<number, { cwd: string; at: number; info: RepoInfo | null }>();
let gitAsking = false;

function gitOn(): boolean {
  return config.git_info !== false;
}

async function refreshGitInfo() {
  if (gitAsking || !gitOn() || document.hidden) return;
  gitAsking = true;
  try {
    const now = Date.now();
    // One git call per folder, however many tabs are in it.
    const asked = new Map<string, Promise<RepoInfo | null>>();
    let changed = false;
    for (const id of tabs.keys()) {
      const cwd = lastInfo.get(id)?.cwd ?? "";
      const cached = gitInfos.get(id);
      if (!cwd) {
        if (gitInfos.delete(id)) changed = true;
        continue;
      }
      if (!gitInfoStale(cached, cwd, now)) continue;
      let p = asked.get(cwd.toLowerCase());
      if (!p) {
        p = invoke<RepoInfo | null>("git_info", { cwd }).catch(() => null);
        asked.set(cwd.toLowerCase(), p);
      }
      const info = await p;
      if (JSON.stringify(info) !== JSON.stringify(cached?.info ?? null)) changed = true;
      gitInfos.set(id, { cwd, at: Date.now(), info });
    }
    for (const id of [...gitInfos.keys()]) if (!tabs.has(id) && gitInfos.delete(id)) changed = true;
    if (changed) {
      renderGitOnTabs();
      refreshChrome();
    }
  } finally {
    gitAsking = false;
  }
}

/// A tab's label says its repo in its tooltip, and a task's tab shows how
/// many files the task has changed.
function renderGitOnTabs() {
  for (const [key, tab] of tabs) {
    if ((paneTab.get(key) ?? key) !== key) continue;
    const look = gitOn() ? gitLook(gitInfos.get(key)?.info) : null;
    const tip = look?.tip ?? "";
    if (tab.label.title !== tip) tab.label.title = tip;
    let mark = tab.button.querySelector<HTMLElement>(".tab-git");
    const show = !!look?.task && !!look.count;
    if (show && !mark) {
      mark = document.createElement("span");
      mark.className = "tab-git";
      tab.label.after(mark);
    }
    if (mark) {
      mark.hidden = !show;
      const text = show ? look!.count : "";
      if (mark.textContent !== text) mark.textContent = text;
      mark.title = show ? look!.tip : "";
    }
  }
}

/// The agent that most needs you in a tab, over all its panes, and the
/// pane it is in.
function tabAgent(key: number): { pane: number; info: AgentInfo } | undefined {
  let best: { pane: number; info: AgentInfo } | undefined;
  for (const id of tabs.keys()) {
    if ((paneTab.get(id) ?? id) !== key) continue;
    const info = agentInfo.get(id);
    if (info && mostUrgent([best?.info, info]) === info && info !== best?.info) best = { pane: id, info };
  }
  return best;
}

/// Ctrl+Shift+J: go to the next session whose agent needs you, waiting
/// ones first (nextNeedingYou), its pane focused.
function jumpToAgent() {
  if (!agentStatusEnabled(config)) return;
  const entries = [...agentInfo].filter(([id]) => tabs.has(id));
  const to = nextNeedingYou(entries, activeId);
  logUi("agent.jump", { from: activeId, to });
  if (to === null) return;
  const key = paneTab.get(to) ?? to;
  if (hidden.has(key)) restoreHidden(key);
  setActive(key);
  if (to !== key) focusPane(to);
}

/// A toast when an agent starts waiting for you or finishes, unless you
/// are looking at its tab (agentToast). Asked of Windows as the
/// finished-command toast asks: whether the window is on screen, and in
/// front.
async function maybeNotifyAgent(id: number, prev: AgentInfo | undefined, next: AgentInfo | null) {
  if (!agentNotifyEnabled(config) || !next) return;
  const key = paneTab.get(id) ?? id;
  if (!tabs.has(id)) return;
  const win = getCurrentWindow();
  const [visible, focused] = await Promise.all([win.isVisible().catch(() => true), win.isFocused().catch(() => true)]);
  const active = activeId !== null && (paneTab.get(activeId) ?? activeId) === key;
  const toast = agentToast(prev, next, true, { active, visible, focused }, tabTitleOf(key), Date.now());
  if (!toast) return;
  try {
    const allowed = (await isPermissionGranted()) || (await requestPermission()) === "granted";
    if (!allowed) {
      logUi("agent.toast.refused", { id });
      return;
    }
    const as = await invoke<string>("toast", toast);
    logUi("agent.toast", { id, title: toast.title, as });
  } catch (e) {
    logUi("error", { message: `agent toast: ${String(e)}` });
  }
}

/// Tell the daemon which finished agents have now been seen: every pane of
/// the tab in front of the person, when the window itself is in front.
function markAgentsSeen() {
  if (activeId === null) return;
  const key = paneTab.get(activeId) ?? activeId;
  const where = { visible: document.visibilityState === "visible", focused: document.hasFocus() };
  for (const [id, info] of agentInfo) {
    const active = (paneTab.get(id) ?? id) === key;
    if (shouldMarkSeen(info, agentStatusEnabled(config), { active, ...where })) {
      invoke("agent_seen", { id }).catch(() => {});
    }
  }
}

window.addEventListener("focus", () => markAgentsSeen());
document.addEventListener("visibilitychange", () => markAgentsSeen());

function markFocus(key: number) {
  markAgentsSeen();
  const focused = focusedOf(key);
  const many = isSplit(key);
  for (const leaf of leavesOf(treeOf(key))) {
    tabs.get(leaf)?.pane.classList.toggle("focused", many && leaf === focused);
  }
  labelPanes(key);
}

/// Number and name every pane header. The numbers are the ones Alt+<n>
/// jumps to, so they follow visual order and have to be redone whenever
/// the layout moves.
function labelPanes(key: number) {
  panesInOrder(key).forEach((id, i) => {
    const pane = tabs.get(id)?.pane;
    if (!pane) return;
    const num = pane.querySelector<HTMLElement>(".pane-num");
    const name = pane.querySelector<HTMLElement>(".pane-name");
    if (num) num.textContent = String(i + 1);
    if (name) {
      name.textContent = titleOf(id);
      name.title = titleOf(id);
    }
  });
}

/// Show on the tab that it holds more than one pane, and name it after
/// the split rather than after one of its sessions. A split is otherwise
/// indistinguishable from an ordinary tab in the strip.
function updateSplitChrome() {
  for (const [key, tab] of tabs) {
    const badge = tab.button.querySelector<HTMLElement>(".tab-split");
    const dot = tab.button.querySelector<HTMLElement>(".tab-dot");
    if (!badge || !dot) continue;
    const n = layouts.has(key) ? leavesOf(treeOf(key)).length : 1;
    const many = n > 1;
    badge.textContent = many ? String(n) : "";
    badge.hidden = !many;
    badge.title = many ? `${n} panes — Ctrl+Shift+A to arrange` : "";
    dot.hidden = !many;
    if (many) dot.style.background = ensureSplitMeta(key).color;
    tab.button.classList.toggle("is-split", many);
    const title = tabTitleOf(key);
    if (tab.label.textContent !== title && !renameActive) tab.label.textContent = title;
  }
}

function fitPanes(key: number) {
  for (const leaf of leavesOf(treeOf(key))) {
    const t = tabs.get(leaf);
    if (t) fitTab(t);
  }
}

/// Maximized, tao sizes the client area to the monitor's work area, so the
/// tab row's first pixel is the screen's. The stylesheet hands the row's top
/// padding to the tabs while this class is on, which is what makes flinging
/// the mouse at the top of the screen land on a tab instead of on nothing.
async function markMaximized() {
  app.classList.toggle("maximized", await getCurrentWindow().isMaximized());
}

/// Give the keyboard back to the terminal after a chrome button was clicked.
/// A button keeps DOM focus after its click, so the next Enter presses it
/// again — hit maximize, type Enter, and the window unmaximizes itself.
function handBackToTerminal() {
  (document.activeElement as HTMLElement | null)?.blur();
  const tab = activeId !== null ? tabs.get(activeId) : undefined;
  tab?.term.focus();
}

function focusPane(id: number) {
  const key = paneTab.get(id);
  if (key === undefined) return;
  tabFocus.set(key, id);
  activeId = id;
  markFocus(key);
  tabs.get(id)?.term.focus();
  saveLayouts();
  refreshChrome();
  // The shell-PID status item is about the focused tab, so it has to
  // redraw when focus moves rather than waiting for the next stats tick.
  renderStatusBar();
}

/// Split the focused pane, giving the new session the same folder — the
/// tmux behaviour, and what makes splitting useful mid-task.
async function splitPane(dir: "row" | "col") {
  const key = activeTabKey();
  if (key === undefined) return;
  const from = focusedOf(key);
  const cwd = lastInfo.get(from)?.cwd;
  const shell = lastInfo.get(from)?.shell;
  const id = await createTab(undefined, shell, cwd, undefined, from);
  if (id === undefined) return;
  layouts.set(
    key,
    replaceLeaf(treeOf(key), from, {
      kind: "split",
      dir,
      ratio: 0.5,
      a: { kind: "leaf", id: from },
      b: { kind: "leaf", id },
    })
  );
  paneTab.set(id, key);
  renderLayout(key);
  fitPanes(key);
  focusPane(id);
}

/// The pane next to `from` in a direction. Picked by geometry rather than
/// tree position, so it behaves the way the layout looks.
function neighbourOf(
  key: number,
  from: number,
  dir: "left" | "right" | "up" | "down"
): number | undefined {
  const here = tabs.get(from)?.pane.getBoundingClientRect();
  if (!here) return undefined;
  let best: { id: number; score: number } | undefined;
  for (const leaf of leavesOf(treeOf(key))) {
    if (leaf === from) continue;
    const r = tabs.get(leaf)?.pane.getBoundingClientRect();
    if (!r) continue;
    const along =
      dir === "left" ? here.left - r.right
      : dir === "right" ? r.left - here.right
      : dir === "up" ? here.top - r.bottom
      : r.top - here.bottom;
    if (along < -1) continue; // not on that side at all
    const across =
      dir === "left" || dir === "right"
        ? Math.abs(r.top + r.height / 2 - (here.top + here.height / 2))
        : Math.abs(r.left + r.width / 2 - (here.left + here.width / 2));
    const score = along + across;
    if (!best || score < best.score) best = { id: leaf, score };
  }
  return best?.id;
}

function focusNeighbour(dir: "left" | "right" | "up" | "down") {
  const key = activeTabKey();
  if (key === undefined || !isSplit(key)) return;
  const id = neighbourOf(key, focusedOf(key), dir);
  if (id !== undefined) focusPane(id);
}

/// Blow the focused pane up to fill the tab, keeping the layout intact
/// underneath. Toggles back to the same arrangement.
const zoomed = new Map<number, LayoutNode>();
function toggleZoom() {
  const key = activeTabKey();
  if (key === undefined) return;
  const stashed = zoomed.get(key);
  if (stashed) {
    layouts.set(key, stashed);
    zoomed.delete(key);
  } else {
    if (!isSplit(key)) return;
    zoomed.set(key, treeOf(key));
    layouts.set(key, { kind: "leaf", id: focusedOf(key) });
  }
  renderLayout(key);
  fitPanes(key);
  tabs.get(focusedOf(key))?.term.focus();
  refreshChrome();
}

/// Panes of a tab in reading order — top to bottom, left to right — which
/// is the order the numbers overlay and the layout presets both use.
function panesInOrder(key: number): number[] {
  return leavesOf(treeOf(key))
    .map((id) => ({ id, r: tabs.get(id)?.pane.getBoundingClientRect() }))
    .filter((p): p is { id: number; r: DOMRect } => !!p.r)
    .sort((a, b) => a.r.top - b.r.top || a.r.left - b.r.left)
    .map((p) => p.id);
}

/// Move a pane next to another inside the same tab, or exchange the two.
/// Removing the source can collapse a split, so the target is re-found in
/// the pruned tree rather than in the original.
function movePaneWithin(key: number, src: number, target: number, side: DropSide) {
  const moved = moveWithin(treeOf(key), src, target, side);
  if (!moved) return;
  layouts.set(key, moved);
  renderLayout(key);
  fitPanes(key);
  focusPane(src);
}

/// Swap the focused pane with its neighbour in a direction — the
/// keyboard counterpart of dragging it there.
function movePaneDir(dir: "left" | "right" | "up" | "down") {
  const key = activeTabKey();
  if (key === undefined || !isSplit(key)) return;
  const neighbour = neighbourOf(key, focusedOf(key), dir);
  if (neighbour !== undefined) movePaneWithin(key, focusedOf(key), neighbour, "swap");
}

/// Break a split apart: every pane becomes an ordinary tab again. The
/// pane carrying the tab's identity stays put and keeps it.
function unsplitTab(key: number) {
  if (!isSplit(key)) return;
  // Each promotion re-renders what is left, so decide the list up front.
  for (const id of panesInOrder(key).filter((id) => id !== key)) promotePane(id);
}

/// Pull a pane out of its tab into a tab of its own. Every pane already
/// carries an unused tab button for exactly this.
function promotePane(src: number) {
  const key = paneTab.get(src);
  if (key === undefined || !isSplit(key)) return;
  const without = dropLeaf(treeOf(key), src);
  if (!without) return;
  layouts.set(key, without);
  zoomed.delete(key);
  if (focusedOf(key) === src) tabFocus.set(key, leavesOf(without)[0]);
  // The old tab keeps its identity unless the promoted pane was carrying
  // it, in which case a survivor takes over.
  if (src === key) retagTab(key, leavesOf(without)[0]);
  const stayKey = paneTab.get(leavesOf(without)[0]);
  if (stayKey !== undefined) {
    renderLayout(stayKey);
    fitPanes(stayKey);
  }

  const tab = tabs.get(src);
  if (!tab) return;
  const root = document.createElement("div");
  root.className = "tab-root";
  panes.appendChild(root);
  tabRoots.set(src, root);
  layouts.set(src, { kind: "leaf", id: src });
  paneTab.set(src, src);
  tabFocus.set(src, src);
  if (!tab.button.isConnected) tabbar.appendChild(tab.button);
  if (!tabOrder.includes(src)) tabOrder.push(src);
  saveOrder();
  renderLayout(src);
  setActive(src);
  saveLayouts();
}

/// Fold one tab into another as a split — the inverse of `promotePane`,
/// and how splitting is meant to be discovered: drag a tab onto the middle
/// of another. The source's whole tree comes along, so merging a tab that
/// is itself split keeps its arrangement intact.
function mergeTabInto(srcKey: number, dstKey: number) {
  if (srcKey === dstKey || !layouts.has(srcKey) || !layouts.has(dstKey)) return;
  // Zoom is a view state rather than a layout. Un-zoom both ends first, or
  // the stashed tree is stranded on a tab that no longer exists.
  for (const k of [srcKey, dstKey]) {
    const stashed = zoomed.get(k);
    if (stashed) {
      layouts.set(k, stashed);
      zoomed.delete(k);
    }
  }
  const srcTree = treeOf(srcKey);
  // Show the destination before measuring: a hidden tab-root is
  // display:none, so its panes have no geometry to split along.
  setActive(dstKey);
  const anchor = focusedOf(dstKey);
  const r = tabs.get(anchor)?.pane.getBoundingClientRect();
  // Cut the anchor along its longer axis, so the result stays roughly
  // square instead of producing ever-thinner columns.
  const dir: "row" | "col" = !r || r.width >= r.height ? "row" : "col";
  layouts.set(
    dstKey,
    replaceLeaf(treeOf(dstKey), anchor, {
      kind: "split",
      dir,
      ratio: 0.5,
      a: { kind: "leaf", id: anchor },
      b: srcTree,
    })
  );
  for (const leaf of leavesOf(srcTree)) paneTab.set(leaf, dstKey);

  // The source is no longer a tab: drop its bar button, its root, and the
  // per-tab state keyed by it.
  tabs.get(srcKey)?.button.remove();
  layouts.delete(srcKey);
  tabFocus.delete(srcKey);
  tabRoots.get(srcKey)?.remove();
  tabRoots.delete(srcKey);
  tabOrder = tabOrder.filter((t) => t !== srcKey);
  saveOrder();
  if (groupState.assign[srcKey]) {
    delete groupState.assign[srcKey];
    saveGroups();
  }
  if (tabWidths[srcKey] !== undefined) {
    delete tabWidths[srcKey];
    saveTabWidths();
  }

  renderLayout(dstKey);
  fitPanes(dstKey);
  focusPane(leavesOf(srcTree)[0]);
  saveLayouts();
  refreshChrome();
}

// ── layout presets ──────────────────────────────────────────────────────

type PresetKind = "even-cols" | "even-rows" | "main-stack" | "quad";

function applyPreset(kind: PresetKind) {
  const key = activeTabKey();
  if (key === undefined) return;
  const ids = panesInOrder(key);
  if (ids.length < 2) return;
  zoomed.delete(key);
  let tree: LayoutNode;
  switch (kind) {
    case "even-cols":
      tree = evenChain(ids, "row");
      break;
    case "even-rows":
      tree = evenChain(ids, "col");
      break;
    case "main-stack":
      tree =
        ids.length === 1
          ? { kind: "leaf", id: ids[0] }
          : {
              kind: "split",
              dir: "row",
              ratio: 0.6,
              a: { kind: "leaf", id: ids[0] },
              b: evenChain(ids.slice(1), "col"),
            };
      break;
    case "quad":
      tree = tiled(ids);
      break;
  }
  layouts.set(key, tree);
  renderLayout(key);
  fitPanes(key);
  saveLayouts();
}

// ── pane numbers ────────────────────────────────────────────────────────

/// Holding Alt labels each pane, tmux's display-panes: Alt+<n> jumps.
let numbersShown = false;
function showPaneNumbers(on: boolean) {
  const key = activeTabKey();
  if (on && (key === undefined || !isSplit(key))) return;
  if (numbersShown === on) return;
  numbersShown = on;
  document.querySelectorAll(".pane-number").forEach((n) => n.remove());
  if (!on || key === undefined) return;
  panesInOrder(key).forEach((id, i) => {
    const pane = tabs.get(id)?.pane;
    if (!pane || i > 8) return;
    const badge = document.createElement("div");
    badge.className = "pane-number";
    badge.textContent = String(i + 1);
    pane.appendChild(badge);
  });
}

function focusPaneByNumber(n: number) {
  const key = activeTabKey();
  if (key === undefined) return false;
  const id = panesInOrder(key)[n - 1];
  if (id === undefined) return false;
  focusPane(id);
  return true;
}

// ── dragging a pane ─────────────────────────────────────────────────────

/// Drag a pane by its grip onto another pane to rearrange it, or onto the
/// tab strip to give it a tab of its own. Pointer events rather than HTML5
/// drag, which is unreliable inside the frameless window.
function beginPaneDrag(e: PointerEvent, src: number) {
  if (e.button !== 0) return;
  e.preventDefault();
  e.stopPropagation();
  const key = paneTab.get(src);
  const root = key === undefined ? undefined : tabRoots.get(key);
  if (key === undefined || !root || !isSplit(key)) return;
  app.classList.add("pane-dragging");
  const hint = document.createElement("div");
  hint.className = "drop-hint";
  root.appendChild(hint);
  let drop: { target: number; side: DropSide } | "tab" | null = null;

  const place = (left: number, top: number, width: number, height: number, cls: string) => {
    const rootR = root.getBoundingClientRect();
    hint.className = `drop-hint ${cls}`;
    hint.style.left = `${left - rootR.left}px`;
    hint.style.top = `${top - rootR.top}px`;
    hint.style.width = `${width}px`;
    hint.style.height = `${height}px`;
  };

  const onMove = (ev: PointerEvent) => {
    const under = document.elementFromPoint(ev.clientX, ev.clientY);
    const overTabs = under?.closest("#tabbar-row");
    if (overTabs) {
      drop = "tab";
      const r = overTabs.getBoundingClientRect();
      place(r.left, r.top, r.width, r.height, "show tab");
      return;
    }
    const el = under?.closest(".pane");
    const targetId = el instanceof HTMLElement ? Number(el.dataset.session) : NaN;
    if (!el || !Number.isFinite(targetId) || targetId === src || !tabs.has(targetId)) {
      drop = null;
      hint.className = "drop-hint";
      return;
    }
    const r = el.getBoundingClientRect();
    const side = dropSideAt(r, ev.clientX, ev.clientY);
    drop = { target: targetId, side };
    // Preview the space the pane would actually occupy.
    let [left, top, width, height] = [r.left, r.top, r.width, r.height];
    if (side === "left" || side === "right") {
      width = r.width / 2;
      if (side === "right") left += r.width / 2;
    } else if (side === "top" || side === "bottom") {
      height = r.height / 2;
      if (side === "bottom") top += r.height / 2;
    }
    place(left, top, width, height, side === "swap" ? "show swap" : "show");
  };

  const onUp = () => {
    window.removeEventListener("pointermove", onMove);
    app.classList.remove("pane-dragging");
    hint.remove();
    if (drop === "tab") promotePane(src);
    else if (drop) movePaneWithin(key, src, drop.target, drop.side);
    saveLayouts();
  };

  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onUp, { once: true });
}

// ── arrange mode ────────────────────────────────────────────────────────

/// Rearranging panes has one hard constraint: dragging inside a terminal
/// already means "select text", so the only handle a pane can offer is a
/// small grip you have to go hunting for. This trades that for a mode —
/// terminals go inert, and every pane gets a drop target the size of the
/// pane itself. Dividers still poke through between the boxes, so
/// resizing keeps working without leaving.
let arrangeKey: number | undefined;

function toggleArrange() {
  if (arrangeKey !== undefined) closeArrange();
  else openArrange();
}

function openArrange() {
  const key = activeTabKey();
  if (key === undefined || !isSplit(key)) return;
  arrangeKey = key;
  app.classList.add("arranging");
  // Out of the terminal, so stray keys don't reach the shell and Escape
  // reaches the window handler.
  (document.activeElement as HTMLElement | null)?.blur();
  renderArrange();
  window.addEventListener("resize", renderArrange);
}

function closeArrange() {
  if (arrangeKey === undefined) return;
  const key = arrangeKey;
  arrangeKey = undefined;
  window.removeEventListener("resize", renderArrange);
  app.classList.remove("arranging");
  document.getElementById("arrange")?.remove();
  document.getElementById("arrange-bar")?.remove();
  saveLayouts();
  tabs.get(focusedOf(key))?.term.focus();
}

/// The boxes mirror the real pane rectangles rather than a schematic of
/// them, so what you drag is exactly what you are looking at.
function renderArrange() {
  if (arrangeKey === undefined) return;
  const key = arrangeKey;
  const root = tabRoots.get(key);
  if (!root || !isSplit(key)) {
    closeArrange();
    return;
  }
  document.getElementById("arrange")?.remove();
  document.getElementById("arrange-bar")?.remove();
  const ov = document.createElement("div");
  ov.id = "arrange";
  const rootR = root.getBoundingClientRect();
  panesInOrder(key).forEach((id, i) => {
    const pane = tabs.get(id)?.pane;
    if (!pane) return;
    const r = pane.getBoundingClientRect();
    const box = document.createElement("div");
    box.className = "arrange-box";
    box.dataset.session = String(id);
    box.style.left = `${r.left - rootR.left}px`;
    box.style.top = `${r.top - rootR.top}px`;
    box.style.width = `${r.width}px`;
    box.style.height = `${r.height}px`;
    // A title bar per pane — the thing a split terminal otherwise has no
    // room for. It doubles as the box's identity: the same number Alt+<n>
    // jumps to, echoed large and faint in the body so a glance is enough.
    const head = document.createElement("div");
    head.className = "arrange-head";
    const badge = document.createElement("span");
    badge.className = "arrange-badge";
    badge.textContent = String(i + 1);
    const name = document.createElement("span");
    name.className = "arrange-name";
    name.textContent = titleOf(id);
    name.title = name.textContent;
    head.append(badge, name);
    const ghost = document.createElement("div");
    ghost.className = "arrange-ghost";
    ghost.textContent = String(i + 1);
    box.append(head, ghost);
    box.addEventListener("pointerdown", (e) => beginArrangeDrag(e, id));
    ov.appendChild(box);
  });
  root.appendChild(ov);
  // The toolbar is chrome, not content: fixed to the window and parented
  // to #app, so it cannot inherit the tab-root's clipping or stacking and
  // cannot be swept away by the replaceChildren() that every layout
  // change does to that root.
  app.appendChild(arrangeBar());
}

function arrangeBar(): HTMLElement {
  const bar = document.createElement("div");
  bar.id = "arrange-bar";
  // Which tab this is. A split tab has no name of its own — the strip
  // above shows whichever pane has focus — so naming it here is the only
  // way the container gets an identity, and the only place it is worth
  // asking for one.
  const key = arrangeKey;
  if (key !== undefined) {
    const tag = document.createElement("span");
    tag.className = "arrange-tag";
    tag.textContent = "SPLIT";
    tag.style.color = splitMeta[key]?.color ?? "";
    const name = document.createElement("span");
    name.className = "arrange-tab";
    name.textContent = tabTitleOf(key);
    name.title = "Click to rename this split";
    name.addEventListener("click", () => {
      inlineRename(name, tabTitleOf(key), (v) => {
        renameTabTitle(key, v);
        renderArrange();
      });
    });
    bar.append(tag, name);
  }
  const hint = document.createElement("span");
  hint.className = "arrange-hint";
  hint.textContent = "Drag a pane onto another — edges place it, middle swaps";
  bar.appendChild(hint);
  const presets: Array<[PresetKind, string, string]> = [
    ["even-cols", "▯▯", "Even columns"],
    ["even-rows", "▤", "Even rows"],
    ["main-stack", "▙", "Main + stack"],
    ["quad", "▦", "Tiled"],
  ];
  for (const [kind, glyph, label] of presets) {
    const b = document.createElement("button");
    b.textContent = glyph;
    b.title = label;
    b.addEventListener("click", () => {
      applyPreset(kind);
      requestAnimationFrame(renderArrange);
    });
    bar.appendChild(b);
  }
  const done = document.createElement("button");
  done.className = "arrange-done";
  done.textContent = "Done";
  done.title = "Finish arranging (Esc)";
  done.addEventListener("click", closeArrange);
  bar.appendChild(done);
  return bar;
}

function beginArrangeDrag(e: PointerEvent, src: number) {
  if (e.button !== 0 || arrangeKey === undefined) return;
  e.preventDefault();
  const key = arrangeKey;
  const root = tabRoots.get(key);
  const ov = document.getElementById("arrange");
  if (!root || !ov) return;
  const srcBox = ov.querySelector<HTMLElement>(`.arrange-box[data-session="${src}"]`);
  const hint = document.createElement("div");
  hint.className = "drop-hint";
  ov.appendChild(hint);
  const rootR = root.getBoundingClientRect();
  let drop: { target: number; side: DropSide } | null = null;
  let moved = false;

  const onMove = (ev: PointerEvent) => {
    if (!moved) {
      if (Math.abs(ev.clientX - e.clientX) < 4 && Math.abs(ev.clientY - e.clientY) < 4) return;
      moved = true;
      srcBox?.classList.add("dragging");
    }
    const el = document.elementFromPoint(ev.clientX, ev.clientY)?.closest(".arrange-box");
    const targetId = el instanceof HTMLElement ? Number(el.dataset.session) : NaN;
    if (!el || !Number.isFinite(targetId) || targetId === src) {
      drop = null;
      hint.className = "drop-hint";
      return;
    }
    const r = el.getBoundingClientRect();
    const side = dropSideAt(r, ev.clientX, ev.clientY);
    drop = { target: targetId, side };
    // Preview the space the pane would actually occupy.
    let [left, top, width, height] = [r.left, r.top, r.width, r.height];
    if (side === "left" || side === "right") {
      width = r.width / 2;
      if (side === "right") left += r.width / 2;
    } else if (side === "top" || side === "bottom") {
      height = r.height / 2;
      if (side === "bottom") top += r.height / 2;
    }
    hint.className = `drop-hint show${side === "swap" ? " swap" : ""}`;
    hint.style.left = `${left - rootR.left}px`;
    hint.style.top = `${top - rootR.top}px`;
    hint.style.width = `${width}px`;
    hint.style.height = `${height}px`;
  };

  const onUp = () => {
    window.removeEventListener("pointermove", onMove);
    hint.remove();
    srcBox?.classList.remove("dragging");
    // A click that never moved just picks the pane to work on.
    if (!moved || !drop) {
      focusPane(src);
      return;
    }
    movePaneWithin(key, src, drop.target, drop.side);
    // renderLayout replaced the root's children, taking the overlay with
    // it; rebuild once the new rectangles have settled.
    requestAnimationFrame(renderArrange);
    saveLayouts();
  };

  window.addEventListener("pointermove", onMove);
  window.addEventListener("pointerup", onUp, { once: true });
}

/// Per-tab layouts, pruned against the sessions the daemon still has.
function saveLayouts() {
  const out: Record<string, { root: LayoutNode; focus: number }> = {};
  for (const [key, root] of layouts) {
    out[key] = { root: zoomed.get(key) ?? root, focus: focusedOf(key) };
  }
  lsSet("gterm-layouts", JSON.stringify(out));
  // Split names outlive nothing: drop the ones whose tab is gone, and the
  // auto-assigned ones for tabs that are no longer split.
  let dropped = false;
  for (const k of Object.keys(splitMeta)) {
    const key = Number(k);
    if (!layouts.has(key) || (splitMeta[k].auto && !isSplit(key))) {
      delete splitMeta[k];
      dropped = true;
    }
  }
  if (dropped) saveSplitMeta();
}

function loadLayouts(): Record<string, { root: LayoutNode; focus: number }> {
  try {
    return JSON.parse(lsGet("gterm-layouts") ?? "{}");
  } catch {
    return {};
  }
}

/// Keep only leaves whose sessions exist; returns null if none survive.
/// Hand a tab's identity to another of its panes, carrying the per-tab
/// state that is keyed by session id.
function retagTab(oldKey: number, newKey: number) {
  const tree = layouts.get(oldKey);
  if (!tree) return;
  layouts.delete(oldKey);
  layouts.set(newKey, tree);
  const root = tabRoots.get(oldKey);
  if (root) {
    tabRoots.delete(oldKey);
    tabRoots.set(newKey, root);
  }
  const zoom = zoomed.get(oldKey);
  if (zoom) {
    zoomed.delete(oldKey);
    zoomed.set(newKey, zoom);
  }
  // The split's name belongs to the tab, not to whichever session is
  // currently carrying its identity.
  if (splitMeta[oldKey]) {
    Object.assign(splitMeta, retagKeyed(splitMeta, oldKey, newKey));
    delete splitMeta[oldKey];
    saveSplitMeta();
  }
  tabFocus.delete(oldKey);
  for (const leaf of leavesOf(tree)) paneTab.set(leaf, newKey);
  tabOrder = retagOrder(tabOrder, oldKey, newKey);
  saveOrder();
  if (groupState.assign[oldKey]) {
    Object.assign(groupState.assign, retagKeyed(groupState.assign, oldKey, newKey));
    delete groupState.assign[oldKey];
    saveGroups();
  }
  if (tabWidths[oldKey] !== undefined) {
    Object.assign(tabWidths, retagKeyed(tabWidths, oldKey, newKey));
    delete tabWidths[oldKey];
    saveTabWidths();
  }
  // The surviving pane's own button becomes the tab's button.
  const btn = tabs.get(newKey)?.button;
  if (btn && !btn.isConnected) {
    const old = tabs.get(oldKey)?.button;
    if (old?.isConnected) old.replaceWith(btn);
    else tabbar.appendChild(btn);
    applyTabWidth(btn, newKey);
  }
}

function setActive(id: number) {
  const tab = tabs.get(id);
  if (!tab) return;
  const key = paneTab.get(id) ?? id;
  // The arrange overlay belongs to one tab's panes; leaving that tab
  // leaves the mode.
  if (arrangeKey !== undefined && arrangeKey !== key) closeArrange();
  // Both full-page panels, not just one. Settings closed here and history
  // did not, so clicking a tab while history was open activated it behind
  // a page that hides the panes - the tab highlighted, the terminal took
  // focus, and the screen did not change. Going to a tab means going to
  // it whichever page you were reading.
  closeSettings();
  closeHistory();
  // Activating a tab restores whichever pane had focus there; activating
  // a specific pane (from the sidebar, say) focuses that one.
  const focused = id === key ? focusedOf(key) : id;
  activeId = focused;
  tabFocus.set(key, focused);
  for (const [k, root] of tabRoots) root.classList.toggle("active", k === key);
  for (const [tid, t] of tabs) t.button.classList.toggle("active", tid === key);
  fitPanes(key);
  budgetWebgl();
  markFocus(key);
  const focusedTerm = tabs.get(focused)?.term;
  focusedTerm?.focus();
  refreshChrome();
  // Re-assert focus after the chrome rebuild settles so a click in the
  // sidebar (or anywhere in the bar) always ends with the terminal ready
  // to type into.
  requestAnimationFrame(() => {
    if (activeId === focused && !renameActive) focusedTerm?.focus();
  });
}

/// The smallest thing still worth calling a terminal.
///
/// Below this a fit is not describing a small pane, it is describing a
/// window with no room in it - minimized, mid-animation, or laid out
/// before the pane has been given a size. Refusing leaves the terminal at
/// whatever it was, which is exactly right: the window is not on screen to
/// look wrong, and it will be fitted again when it comes back.
const FIT_MIN_COLS = 2;
const FIT_MIN_ROWS = 2;

function fitTab(tab: Tab) {
  if (tab.pane.clientWidth === 0 || tab.pane.clientHeight === 0) return;
  // Ask before applying. fit() RESIZES the terminal and then we read the
  // result - so a collapsed layout reflows the buffer to a single row
  // before anyone can object, and sends that to the pty as a real size.
  //
  // This was written as the fix for "I left the window minimized and my
  // tabs went to Closing soon", on a theory that a zero-row pty ends
  // cmd.exe. That theory is wrong - measured, cmd survives 0x0, 1x1, 0x30
  // and 100x0 - and the report turned out to be a fourteen-hour program
  // exiting plus a label that called it closing. Both are fixed elsewhere.
  //
  // The check stays because reflowing a live buffer to one row loses the
  // user's scrollback layout for a window that is not even on screen.
  const want = tab.fit.proposeDimensions();
  if (
    !want ||
    !Number.isFinite(want.cols) ||
    !Number.isFinite(want.rows) ||
    want.cols < FIT_MIN_COLS ||
    want.rows < FIT_MIN_ROWS
  ) {
    return;
  }
  const before = { cols: tab.term.cols, rows: tab.term.rows };
  tab.fit.fit();
  if (tab.term.cols !== before.cols || tab.term.rows !== before.rows) {
    invoke("resize_session", { id: tab.id, cols: tab.term.cols, rows: tab.term.rows }).catch(() => {});
  }
}

async function detachedSessions(): Promise<SessionInfo[]> {
  const sessions = await invoke<SessionInfo[]>("list_sessions").catch(() => []);
  return sessions.filter((s) => !tabs.has(s.id));
}

async function restoreLast() {
  const detached = await detachedSessions();
  if (detached.length) await createTab(detached[detached.length - 1].id);
}

// ── summon hotkey ───────────────────────────────────────────────────────

/// Capture widget: click Set, press the combination, done. Typing an
/// accelerator string by hand is a guessing game about spelling, and
/// getting it wrong fails silently at registration time.
function mkHotkeyPicker(): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "hotkey-picker";
  const shown = document.createElement("span");
  shown.className = "hotkey-value";
  const setBtn = document.createElement("button");
  setBtn.className = "set-control hotkey-set";
  const clearBtn = document.createElement("button");
  clearBtn.className = "set-control hotkey-clear";
  clearBtn.textContent = "Clear";

  // Windows keeps some combinations for itself and never dispatches them
  // to the page — Alt+Space opens the focused window's system menu, so
  // pressing it here does nothing at all. RegisterHotKey *can* claim
  // them globally; they just cannot be captured by listening. So the
  // common ones are offered as a list as well.
  const presets: Array<[string, string]> = [
    ["", "Choose…"],
    ["Alt+Space", "Alt+Space"],
    ["Control+Backquote", "Ctrl+`"],
    ["Alt+Backquote", "Alt+`"],
    ["Control+Shift+Backquote", "Ctrl+Shift+`"],
    ["F12", "F12"],
    ["Control+Alt+T", "Ctrl+Alt+T"],
    ["Super+Backquote", "Win+`"],
  ];
  const pick = document.createElement("select");
  pick.className = "set-control hotkey-preset";
  for (const [value, label] of presets) {
    const o = document.createElement("option");
    o.value = value;
    o.textContent = label;
    pick.appendChild(o);
  }
  pick.addEventListener("change", () => {
    if (pick.value) void commit(pick.value);
    pick.value = "";
  });

  let capturing = false;
  const render = () => {
    shown.textContent = config.summon_hotkey || "None";
    shown.classList.toggle("none", !config.summon_hotkey);
    setBtn.textContent = capturing ? "Press keys…" : "Set";
    setBtn.classList.toggle("armed", capturing);
    clearBtn.hidden = !config.summon_hotkey;
    pick.value = "";
  };

  const commit = async (combo: string | null) => {
    config.summon_hotkey = combo ?? undefined;
    saveConfig();
    const ok = await applySummonHotkey();
    if (!ok) {
      // Registration is the only place a clash shows up, so say so
      // rather than leaving a hotkey that silently does nothing.
      shown.textContent = `${combo} — could not register`;
      shown.classList.add("bad");
      window.setTimeout(() => {
        shown.classList.remove("bad");
        render();
      }, 2500);
      return;
    }
    render();
  };

  const onKey = (e: KeyboardEvent) => {
    if (!capturing) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "Escape") {
      capturing = false;
      stop();
      render();
      return;
    }
    const combo = accelerator(e);
    if (!combo) return; // still holding modifiers; wait for a real key
    capturing = false;
    stop();
    void commit(combo);
  };
  const stop = () => window.removeEventListener("keydown", onKey, true);

  setBtn.addEventListener("click", () => {
    capturing = !capturing;
    if (capturing) window.addEventListener("keydown", onKey, true);
    else stop();
    render();
  });
  clearBtn.addEventListener("click", () => void commit(null));

  wrap.append(shown, setBtn, pick, clearBtn);
  render();
  return wrap;
}

/// Quake-style: one key from anywhere brings the terminal to the front,
/// and the same key puts it away again. The toggle is deliberately keyed
/// on focus rather than visibility — a visible but buried window should
/// come forward, not disappear, which is what catches people out with a
/// naive show/hide.
async function summonToggle() {
  // Decided in Rust, from GetForegroundWindow. Asking from here used
  // isFocused(), which answers for the window while the keyboard focus
  // sits in the WebView2 child — so a window plainly in front called
  // itself unfocused, the first press "summoned" an already-summoned
  // window, and only the second one hid it. Rust also owns the fade, so
  // the hotkey now puts the window away the same way the close button
  // does instead of blinking it out.
  try {
    await invoke("summon_toggle");
  } catch {
    // Never leave the window stuck away because one call failed.
    const win = getCurrentWindow();
    await win.show().catch(() => {});
    await win.setFocus().catch(() => {});
  }
}

/// Re-register from config. Called at startup and whenever the setting
/// changes; unregisterAll first so an old binding cannot linger.
async function applySummonHotkey() {
  await unregisterAll().catch(() => {});
  // The tray advertises the key, so it has to be told when it changes —
  // otherwise it goes on naming one that is no longer bound.
  void invoke("refresh_tray").catch(() => {});
  const combo = config.summon_hotkey;
  if (!combo) return true;
  try {
    await register(combo, (e) => {
      // The plugin reports both edges; acting on both toggles twice.
      if (e.state === "Pressed") void summonToggle();
    });
    return true;
  } catch {
    return false; // taken by another program, or not a valid accelerator
  }
}

// ── command blocks ──────────────────────────────────────────────────────

/// Scroll to the prompt above or below the top of the view. Measuring
/// from viewportY rather than the cursor means this walks the scrollback
/// you are looking at, not the one the shell is writing to.
function jumpPrompt(dir: -1 | 1) {
  const tab = activeId === null ? undefined : tabs.get(activeId);
  if (!tab) return;
  const from = tab.term.buffer.active.viewportY;
  const target = dir < 0 ? tab.blocks.prevPrompt(from) : tab.blocks.nextPrompt(from);
  if (target === undefined) return;
  tab.term.scrollToLine(target);
}

/// Open a file at a line with whatever the settings say opens files.
///
/// Failures are said out loud in the pane rather than swallowed. The
/// common one is an editor that is not installed - `code` is only on
/// the path if VS Code put it there - and a click that silently does
/// nothing is indistinguishable from a link that was never a link.
async function openAtLine(file: string, line: number, col?: number) {
  const cmd = editorArgv(config.editor_command ?? DEFAULT_EDITOR_COMMAND, file, line, col);
  if (!cmd) return;
  const pane = activeId === null ? undefined : tabs.get(activeId)?.pane;
  try {
    await invoke("open_at_line", { program: cmd.program, args: cmd.args, check: file });
    logUi("link.open", { line, col: col ?? null });
  } catch (e) {
    const why = String(e);
    if (pane) showPaneHint(pane, `Could not open it: ${why}`);
    logUi("error", { message: `open at line: ${why}` });
  }
}

/// How much decoded image data one tab may hold.
///
/// Clamped rather than trusted: this is megabytes of RGBA per tab, and
/// a config that says 4096 would be a way to exhaust the machine one
/// picture at a time.
function imageStorageMb(c: AppConfig): number {
  const v = c.images_storage_mb;
  return typeof v === "number" && v >= 1 && v <= 256 ? v : 32;
}

/// Say that a command finished, if saying so is worth an interruption.
///
/// The judgement is in notify.ts and tested there; this is the part that
/// has to ask Windows. Two things are asked of the window rather than
/// assumed: whether it is on screen at all, and whether it is the one
/// being worked in. A hidden window is the obvious case - the terminal
/// is in the tray and the prompt coming back is invisible - but a
/// window sitting behind a browser is the same situation wearing a
/// different hat.
async function maybeNotifyFinished(command: string, ranMs: number, exit: number | undefined) {
  if (!notifyEnabled(config)) return;
  const win = getCurrentWindow();
  const [visible, focused] = await Promise.all([
    win.isVisible().catch(() => true),
    win.isFocused().catch(() => true),
  ]);
  const finished = { ranMs, exit, visible, focused };
  if (!shouldNotify(config, finished)) {
    // Why not, in the log. A notification that does not arrive is
    // indistinguishable from one that was never considered, and the
    // three reasons it might not - too quick, you were looking at it,
    // the feature is off - are not guessable from the outside.
    logUi("notify.skip", { ranMs, visible, focused });
    return;
  }
  try {
    // Asked rather than assumed, every time: a permission can be taken
    // away in Windows settings long after it was granted, and a toast
    // that silently never arrives is worse than one that was never
    // offered.
    const allowed = (await isPermissionGranted()) || (await requestPermission()) === "granted";
    if (!allowed) {
      logUi("notify.refused", { ranMs });
      return;
    }
    const as = await invoke<string>("toast", { title: notifyTitle(finished), body: notifyBody(command, ranMs) });
    logUi("notify.sent", { ranMs, exit: exit ?? null, as });
  } catch (e) {
    logUi("error", { message: `notify: ${String(e)}` });
  }
}

/// Walk back through the commands that failed.
///
/// Each press goes to the newest failure above the view, and from the
/// oldest it wraps to the newest - see `lastFailure`. A scrollback ten
/// thousand lines deep can hold three failures and no way to find them
/// that is not scrolling and reading, which is the whole reason the
/// exit codes were parsed in the first place.
function jumpFailure() {
  const tab = activeId === null ? undefined : tabs.get(activeId);
  if (!tab) return;
  const from = tab.term.buffer.active.viewportY;
  const target = tab.blocks.prevFailure(from) ?? tab.blocks.lastFailure();
  if (!target) {
    // Silence here would be indistinguishable from a key that is not
    // bound to anything, which is the state this app has spent a week
    // learning not to leave people in.
    showPaneHint(tab.pane, NO_FAILURES_NOTE);
    return;
  }
  tab.term.scrollToLine(target.prompt.line);
  logUi("blocks.jumpFailure", { exit: target.exit ?? null });
}

/// Which buffer row a pointer is over. xterm does not expose this, so it
/// comes from the row height and the scroll position.
function lineAtPointer(tab: Tab, clientY: number): number | undefined {
  const el = tab.term.element;
  if (!el || tab.term.rows === 0) return undefined;
  const r = el.getBoundingClientRect();
  const rowHeight = r.height / tab.term.rows;
  if (rowHeight <= 0) return undefined;
  const row = Math.floor((clientY - r.top) / rowHeight);
  if (row < 0 || row >= tab.term.rows) return undefined;
  return tab.term.buffer.active.viewportY + row;
}

/// The whole logical line a pointer is over, wrapped rows joined into
/// one. A line long enough to wrap is still one line to whoever is
/// reading it, so "copy this line" copies that, not the visual row a
/// click happened to land on. Empty when the pointer is off any row.
function logicalLineAt(tab: Tab, clientY: number): string {
  const row = lineAtPointer(tab, clientY);
  if (row === undefined) return "";
  const buf = tab.term.buffer.active;
  return logicalLine((y) => {
    const l = buf.getLine(y);
    return l ? { isWrapped: l.isWrapped, text: (trim) => l.translateToString(trim) } : undefined;
  }, row);
}

/// The text of a block. Without the command, the first row is skipped —
/// that is the prompt and the command echoed onto it, which is exactly
/// what you do not want when copying an error to paste elsewhere.
function blockText(tab: Tab, b: Block, withCommand: boolean): string {
  const buf = tab.term.buffer.active;
  const first = withCommand ? b.prompt.line : (b.input?.line ?? b.prompt.line) + 1;
  const last = b.end && !b.end.isDisposed ? b.end.line - 1 : buf.baseY + buf.cursorY;
  const out: string[] = [];
  for (let i = first; i <= last; i++) {
    out.push(buf.getLine(i)?.translateToString(true) ?? "");
  }
  return out.join("\n").replace(/\s+$/, "");
}

/// Put text on the clipboard, and refuse to let a momentary refusal look
/// like a copy that happened.
///
/// Windows opens the clipboard exclusively: one process at a time, and
/// OpenClipboard fails outright while anything else holds it. That
/// "anything else" is ordinary - a clipboard manager, Office, an RDP
/// session, another window of this app shutting down - and it lasts
/// milliseconds.
///
/// Every call site used to swallow the failure, which is the worst shape
/// this can fail in: the menu closes, the selection stays highlighted,
/// nothing says a word, and the paste five minutes later is somebody
/// else's text. Found by a suite that runs forty-one app instances back
/// to back and copies in several of them - which is not a strange
/// machine, only a busy one.
///
/// Five tries across about a fifth of a second, then the log says so:
/// a size and a source, never what was copied.
async function copyToClipboard(text: string, source = "unknown"): Promise<boolean> {
  for (let attempt = 0; attempt < 5; attempt++) {
    try {
      await clipWrite(text);
      return true;
    } catch {
      await new Promise((r) => window.setTimeout(r, 40));
    }
  }
  logUi("error.clipboard", { source, ...describeText(text) });
  return false;
}

function copyText(text: string) {
  if (!text) return;
  pushClip(text);
  void copyToClipboard(text, "block");
}

// ── restoring sessions at startup ───────────────────────────────────────

/// A name for a session before the label machinery has warmed up: at
/// startup there is no history to disambiguate against, so this reads
/// the session itself.
function sessionLabel(s: SessionInfo): string {
  // What is running beats where it is running: half a dozen shells in a
  // home directory all read "crimson" otherwise, which tells you nothing
  // about which one to keep.
  const running = s.running?.filter((n) => !/^(pwsh|powershell|cmd|conhost)(\.exe)?$/i.test(n));
  if (running?.length) return running.join(", ");
  const leaf = (s.cwd ?? "").replace(/[\\/]+$/, "").split(/[\\/]/).pop();
  return leaf || s.shell || `session ${s.id}`;
}

function restorePromptAt(): number {
  return config.restore_prompt_at ?? 3;
}

/// Ask which terminals to bring back. Restoring is not free — each one
/// attaches, replays its scrollback and fits — so past a few of them the
/// wait is long enough that it should be the user's choice rather than
/// something they watch happen.
///
/// Nothing is lost by declining: unchosen sessions stay in the daemon and
/// can be restored from the sidebar whenever they are wanted.
function chooseRestore(list: SessionInfo[]): Promise<Set<number>> {
  return new Promise((resolve) => {
    const ov = document.createElement("div");
    ov.className = "overlay";
    const panel = document.createElement("div");
    panel.className = "restore-panel";

    const title = document.createElement("div");
    title.className = "restore-title";
    title.textContent = `Restore ${list.length} terminals?`;
    const note = document.createElement("div");
    note.className = "restore-note";
    note.textContent =
      "They are all still running. Enter restores the ticked ones; with the box below ticked, the rest are closed — untick it to leave them running in the background. Esc leaves everything and starts with none.";

    const rows = document.createElement("div");
    rows.className = "restore-list";
    const boxes = new Map<number, HTMLInputElement>();
    // Idle shells in the same folder are genuinely alike, so numbering
    // the repeats is the only honest way to tell them apart — better
    // than six identical rows and a guess.
    const seen = new Map<string, number>();
    const suffix = new Map<number, string>();
    for (const s of list) {
      const base = sessionLabel(s);
      const n = (seen.get(base) ?? 0) + 1;
      seen.set(base, n);
      suffix.set(s.id, n > 1 ? ` (${n})` : "");
    }
    const ages = new Map<number, string>();
    const now = Date.now();
    for (const s of list) {
      const mins = Math.max(0, Math.round((now - s.created_ms) / 60000));
      ages.set(
        s.id,
        mins < 1 ? "just now" : mins < 60 ? `${mins}m ago` : `${Math.round(mins / 60)}h ago`
      );
    }
    for (const s of list) {
      const row = document.createElement("label");
      row.className = "restore-row";
      const cb = document.createElement("input");
      cb.type = "checkbox";
      cb.checked = true;
      boxes.set(s.id, cb);
      const main = document.createElement("div");
      main.className = "restore-main";
      const name = document.createElement("div");
      name.className = "restore-name";
      name.textContent = sessionLabel(s) + (suffix.get(s.id) ?? "");
      const sub = document.createElement("div");
      sub.className = "restore-sub";
      const running = s.running?.length ? ` — ${s.running.join(", ")}` : "";
      // Ticking one of these is a different bargain from ticking a live
      // one: you get the folder and the output back, in a shell that has
      // never run anything. Say so here, where the choice is made.
      const gone = s.alive ? "" : " · ended, reopens as a new shell";
      sub.textContent = `${ages.get(s.id)} · ${s.shell || "shell"} · ${s.cwd ?? ""}${running}${gone}`;
      sub.title = s.cwd ?? "";
      main.append(name, sub);
      row.append(cb, main);
      rows.appendChild(row);
    }

    const foot = document.createElement("div");
    foot.className = "restore-foot";
    const never = document.createElement("label");
    never.className = "restore-never";
    const neverBox = document.createElement("input");
    neverBox.type = "checkbox";
    const neverText = document.createElement("span");
    neverText.textContent = "Don't ask again";
    never.append(neverBox, neverText);

    // On by default: the ones you do not bring back are closed, so keeping
    // sessions across a close and then not restoring them does not leave
    // them running unwatched. Untick to keep them in the background.
    const closeRest = document.createElement("label");
    closeRest.className = "restore-never";
    const closeRestBox = document.createElement("input");
    closeRestBox.type = "checkbox";
    closeRestBox.checked = true;
    const closeRestText = document.createElement("span");
    closeRestText.textContent = "Close the ones I don't restore";
    closeRest.append(closeRestBox, closeRestText);

    const actions = document.createElement("div");
    actions.className = "restore-actions";
    const none = document.createElement("button");
    none.className = "set-control";
    none.textContent = "None";
    const all = document.createElement("button");
    all.className = "set-control";
    all.textContent = "All";
    const go = document.createElement("button");
    go.className = "set-control restore-go";
    const count = () => [...boxes.values()].filter((b) => b.checked).length;
    const relabel = () => (go.textContent = `Restore ${count()}`);
    relabel();
    rows.addEventListener("change", relabel);
    actions.append(none, all, go);
    foot.append(closeRest, never, actions);

    const finish = (ids: Set<number>, closeLeftovers = false) => {
      if (neverBox.checked) {
        config.restore_prompt = false;
        saveConfig();
      }
      // The unticked ones: end them if the box is on, so "keep them
      // running, then don't restore" does not quietly leave shells alive
      // forever. Off keeps the old behaviour — they stay in the background,
      // reachable from the sidebar. Never on the Esc path, which is the
      // quiet "leave everything" gesture.
      if (closeLeftovers) {
        for (const s of list) {
          if (!ids.has(s.id)) void invoke("kill_session", { id: s.id }).catch(() => {});
        }
      }
      ov.remove();
      window.removeEventListener("keydown", onKey, true);
      resolve(ids);
    };
    const onKey = (e: KeyboardEvent) => {
      e.stopPropagation();
      if (e.key === "Enter") {
        e.preventDefault();
        finish(new Set([...boxes].filter(([, b]) => b.checked).map(([id]) => id)), closeRestBox.checked);
      }
      // Escape opens none. Dismissing a dialog should do the quiet thing,
      // not the expensive one — and restoring everything on Escape is a
      // trap, because the natural way to wave a dialog away then gives
      // you the slow start you were trying to skip. Nothing is lost:
      // they are all still in the sidebar.
      if (e.key === "Escape") {
        e.preventDefault();
        finish(new Set());
      }
    };
    none.addEventListener("click", () => {
      for (const b of boxes.values()) b.checked = false;
      relabel();
    });
    all.addEventListener("click", () => {
      for (const b of boxes.values()) b.checked = true;
      relabel();
    });
    go.addEventListener("click", () =>
      finish(new Set([...boxes].filter(([, b]) => b.checked).map(([id]) => id)), closeRestBox.checked)
    );
    window.addEventListener("keydown", onKey, true);

    panel.append(title, note, rows, foot);
    ov.appendChild(panel);
    document.body.appendChild(ov);
    go.focus();
  });
}

/// The boot overlay: up from the moment the window is, and handed over to
/// the restore once there is something to count.
///
/// Put up before anything is awaited. Between the window appearing and
/// the first session attaching there is real work — config, theme,
/// listeners, asking the daemon what it has — and with an empty window
/// on screen for two or three seconds it reads as the app having hung
/// before it started.
function showRestoreProgress(total = 0) {
  const ov = document.createElement("div");
  ov.className = "overlay restore-progress";
  const box = document.createElement("div");
  box.className = "restore-prog-box";
  const spin = document.createElement("div");
  spin.className = "restore-spinner";
  const text = document.createElement("div");
  text.className = "restore-prog-text";
  const bar = document.createElement("div");
  bar.className = "restore-bar";
  const fill = document.createElement("div");
  fill.className = "restore-bar-fill";
  bar.appendChild(fill);
  box.append(spin, text, bar);
  ov.appendChild(box);
  document.body.appendChild(ov);
  let done = 0;
  let count = total;
  const paint = (label: string) => {
    if (count <= 0) {
      // Nothing to count yet: say what is happening and let the spinner
      // carry it rather than showing a progress bar that cannot move.
      text.textContent = label || "Starting…";
      bar.hidden = true;
      return;
    }
    bar.hidden = false;
    text.textContent =
      count > 1 ? `Restoring ${Math.min(done + 1, count)} of ${count} — ${label}` : `Restoring ${label}`;
    fill.style.width = `${Math.round((done / count) * 100)}%`;
  };
  paint("");
  return {
    /// Indeterminate message while there is nothing to count.
    say(label: string) {
      if (count <= 0) paint(label);
    },
    /// Switch to a determinate bar once the work is known.
    begin(n: number) {
      count = n;
      done = 0;
      paint("");
    },
    step(label: string) {
      paint(label);
      done++;
      if (count > 0) fill.style.width = `${Math.round((done / count) * 100)}%`;
    },
    /// Out of the way while the user is being asked something.
    hide() {
      ov.hidden = true;
    },
    show() {
      ov.hidden = false;
    },
    done() {
      ov.remove();
    },
  };
}

// ── find in terminal ────────────────────────────────────────────────────

const findbar = document.getElementById("findbar")!;
const findInput = document.getElementById("find-input") as HTMLInputElement;
const findCount = document.getElementById("find-count")!;
const findCaseBtn = document.getElementById("find-case")!;
const findRegexBtn = document.getElementById("find-regex")!;
const findWordBtn = document.getElementById("find-word")!;
let findCase = false;
let findRegex = false;
let findWord = false;
/// The pane being searched. Held so that closing the bar clears the
/// highlights from the pane they were drawn in, even if focus has since
/// moved somewhere else.
let findId: number | undefined;

function findOptions() {
  return {
    caseSensitive: findCase,
    regex: findRegex,
    wholeWord: findWord,
    decorations: {
      matchBackground: "#ffd54f55",
      matchBorder: "#ffd54f",
      matchOverviewRuler: "#ffd54f",
      activeMatchBackground: "#ff9800aa",
      activeMatchBorder: "#ff9800",
      activeMatchColorOverviewRuler: "#ff9800",
    },
  };
}

function openFind() {
  const id = activeId;
  if (id === null || !tabs.has(id)) return;
  findId = id;
  findbar.hidden = false;
  const sel = tabs.get(id)?.term.getSelection();
  // A selection is almost always what you meant to search for.
  if (sel && !sel.includes("\n")) findInput.value = sel;
  findInput.focus();
  findInput.select();
  runFind(true);
}

function closeFind() {
  if (findbar.hidden) return;
  findbar.hidden = true;
  if (findId !== undefined) tabs.get(findId)?.search.clearDecorations();
  findCount.textContent = "";
  const back = findId;
  findId = undefined;
  if (back !== undefined) tabs.get(back)?.term.focus();
}

/// `settle` re-runs from the top rather than stepping — used while typing
/// so the first match is found again on every keystroke.
function runFind(settle = false, back = false) {
  if (findId === undefined) return;
  const tab = tabs.get(findId);
  const q = findInput.value;
  if (!tab || !q) {
    tab?.search.clearDecorations();
    findCount.textContent = "";
    return;
  }
  try {
    if (back) tab.search.findPrevious(q, findOptions());
    else tab.search.findNext(q, { ...findOptions(), incremental: settle });
  } catch {
    // An unfinished regex ("[") throws; leave the previous state alone.
    findCount.textContent = "bad pattern";
  }
}

function initFind() {
  findInput.addEventListener("input", () => runFind(true));
  findInput.addEventListener("keydown", (e) => {
    e.stopPropagation(); // never let the terminal shortcuts see this
    if (e.key === "Escape") closeFind();
    if (e.key === "Enter") runFind(false, e.shiftKey);
    // Find again while the bar is already up: reselect the query, the
    // way a browser does, rather than doing nothing.
    if (e.ctrlKey && !e.altKey && e.key.toUpperCase() === "F") findInput.select();
  });
  // WebView2 keeps Edge's accelerator keys, and they fire wherever focus
  // happens to be — the terminal's handler only guards the terminal. Any
  // we have our own answer for has to be cancelled at the document, in
  // the capture phase, before focus can decide the outcome. This does not
  // stop propagation, so our own handlers still run.
  window.addEventListener(
    "keydown",
    (e) => {
      if (isBrowserAccelerator(e)) e.preventDefault();
    },
    true
  );
  const toggle = (btn: HTMLElement, get: () => boolean, set: (v: boolean) => void) =>
    btn.addEventListener("click", () => {
      set(!get());
      btn.classList.toggle("on", get());
      findInput.focus();
      runFind(true);
    });
  toggle(findCaseBtn, () => findCase, (v) => (findCase = v));
  toggle(findRegexBtn, () => findRegex, (v) => (findRegex = v));
  toggle(findWordBtn, () => findWord, (v) => (findWord = v));
  document.getElementById("find-prev")!.addEventListener("click", () => runFind(false, true));
  document.getElementById("find-next")!.addEventListener("click", () => runFind(false));
  document.getElementById("find-close")!.addEventListener("click", closeFind);
}

/// The one way text gets pasted into a session.
///
/// Always via term.paste() rather than straight down the pipe, for two
/// reasons. It folds CRLF to CR, so Windows line endings do not arrive as
/// two Enters. And it wraps the text in bracketed-paste markers when the
/// shell has asked for them.
///
/// PowerShell never asks: PSReadLine does not implement bracketed paste,
/// and a session probed directly never sends ESC[?2004h (see
/// tests/typing.ps1). So under PowerShell a multi-line paste still runs
/// line by line as it arrives, and nothing on this side can stop it —
/// which is why the paste warning is the real protection rather than a
/// nicety. The wrapping is kept for shells that do ask, WSL and git-bash
/// among them.
function pasteText(id: number, text: string, source = "unknown") {
  if (!text) return;
  logUi("paste", { id, source, ...describeText(text) });
  if (pasteNeedsWarning(text, pasteLimits())) {
    confirmPaste(id, text);
    return;
  }
  deliverPaste(id, text);
}

function deliverPaste(id: number, text: string) {
  pushClip(text);
  const tab = tabs.get(id);
  if (tab) tab.term.paste(text);
  else invoke("write_session", { id, data: text }).catch(() => {});
}

function pasteLimits(): PasteLimits {
  return {
    enabled: config.paste_warn !== false,
    lines: config.paste_warn_lines ?? 3,
    chars: config.paste_warn_chars ?? 2000,
  };
}

/// Show what is about to be pasted before it goes in. The preview is the
/// point: the risk with a long paste is running something you did not
/// read, so the dialog has to show the text rather than just count it.
function confirmPaste(id: number, text: string) {
  const lines = pasteLineCount(text);
  const ov = document.createElement("div");
  ov.className = "overlay";
  ov.id = "paste-overlay";
  const panel = document.createElement("div");
  panel.className = "paste-panel";

  const title = document.createElement("div");
  title.className = "paste-title";
  const size =
    text.length >= 1024 ? `${(text.length / 1024).toFixed(1)} KB` : `${text.length} characters`;
  title.textContent =
    lines > 1 ? `Paste ${lines} lines? (${size})` : `Paste ${size}?`;

  const note = document.createElement("div");
  note.className = "paste-note";
  note.textContent =
    lines > 1
      ? "Multiple lines can run as multiple commands. Check what is here before pasting."
      : "Check what is here before pasting.";

  const pre = document.createElement("pre");
  pre.className = "paste-preview";
  const shown = text.split(/\r\n|\r|\n/).slice(0, 12);
  pre.textContent = shown.join("\n");
  if (lines > shown.length) {
    const more = document.createElement("div");
    more.className = "paste-more";
    more.textContent = `… ${lines - shown.length} more line${lines - shown.length === 1 ? "" : "s"}`;
    pre.appendChild(more);
  }

  const row = document.createElement("div");
  row.className = "paste-actions";
  const cancel = document.createElement("button");
  cancel.className = "set-control";
  cancel.textContent = "Cancel";
  const go = document.createElement("button");
  go.className = "set-control paste-go";
  go.textContent = "Paste";

  const close = () => {
    ov.remove();
    window.removeEventListener("keydown", onKey, true);
    tabs.get(id)?.term.focus();
  };
  const onKey = (e: KeyboardEvent) => {
    e.stopPropagation();
    if (e.key === "Escape") {
      e.preventDefault();
      close();
    }
    if (e.key === "Enter") {
      e.preventDefault();
      close();
      deliverPaste(id, text);
    }
  };
  cancel.addEventListener("click", close);
  go.addEventListener("click", () => {
    close();
    deliverPaste(id, text);
  });
  ov.addEventListener("mousedown", (e) => {
    if (e.target === ov) close();
  });
  window.addEventListener("keydown", onKey, true);

  row.append(cancel, go);
  panel.append(title, note, pre, row);
  ov.appendChild(panel);
  document.body.appendChild(ov);
  go.focus();
}

/// The stored close behaviour, normalised — see closebehavior.ts.
function closeMode(): CloseMode {
  return normalizeCloseMode(config.close_action);
}

function confirmOnClose(): boolean {
  return config.close_confirm !== false;
}

async function hideToTray() {
  await getCurrentWindow().hide().catch(() => {});
  void invoke("refresh_tray").catch(() => {});
}

/// The open terminals as folders to reopen — fresh shells next launch, in
/// the same places. The "remember" bargain, captured where it is made.
function openWorkspace(): Array<{ cwd?: string; shell?: string; title?: string }> {
  return [...tabs.keys()].map((id) => ({
    cwd: lastInfo.get(id)?.cwd || undefined,
    shell: lastInfo.get(id)?.shell || undefined,
    title: titleOf(id),
  }));
}

/// Set true only just before our own destroy(), so the close-requested
/// handler lets that final close through instead of re-opening the prompt.
let closingForReal = false;

/// Ask what happens to the live terminals. Resolves to the chosen mode, or
/// "cancel". The default mode is the one highlighted, so it is one Enter to
/// confirm; ticking "do this from now on" makes that mode the default —
/// which the settings page can still change, as the line under it says.
function confirmCloseDialog(count: number, def: CloseMode): Promise<"keep" | "remember" | "close" | "cancel"> {
  return new Promise((resolve) => {
    const defMode: "keep" | "remember" | "close" = def === "hide" ? "remember" : def;
    const ov = document.createElement("div");
    ov.className = "overlay";
    ov.id = "close-overlay";
    const panel = document.createElement("div");
    panel.className = "close-panel";

    const title = document.createElement("div");
    title.className = "close-title";
    title.textContent = count === 1 ? "1 terminal is still running." : `${count} terminals are still running.`;

    const opts = document.createElement("div");
    opts.className = "close-opts";
    let done = false;
    const finish = (v: "keep" | "remember" | "close" | "cancel", remember: boolean) => {
      if (done) return;
      done = true;
      if (remember && v !== "cancel") {
        config.close_action = v;
        saveConfig();
      }
      ov.remove();
      window.removeEventListener("keydown", onKey, true);
      resolve(v);
    };
    const rememberBox = document.createElement("input");
    rememberBox.type = "checkbox";
    for (const c of CLOSE_CHOICES) {
      const b = document.createElement("button");
      b.className = "close-opt" + (c.mode === defMode ? " close-default" : "");
      const l = document.createElement("div");
      l.className = "close-opt-label";
      l.textContent = c.label;
      const d = document.createElement("div");
      d.className = "close-opt-desc";
      d.textContent = c.desc;
      b.append(l, d);
      b.addEventListener("click", () => finish(c.mode, rememberBox.checked));
      opts.appendChild(b);
    }

    const foot = document.createElement("div");
    foot.className = "close-foot";
    const remember = document.createElement("label");
    remember.className = "close-remember";
    const rememberText = document.createElement("span");
    rememberText.textContent = "Do this from now on — change it any time in Settings → Window.";
    remember.append(rememberBox, rememberText);
    const cancel = document.createElement("button");
    cancel.className = "set-control";
    cancel.textContent = "Cancel";
    cancel.addEventListener("click", () => finish("cancel", false));
    foot.append(remember, cancel);

    const onKey = (e: KeyboardEvent) => {
      e.stopPropagation();
      if (e.key === "Escape") {
        e.preventDefault();
        finish("cancel", false);
      } else if (e.key === "Enter") {
        e.preventDefault();
        finish(defMode, rememberBox.checked);
      }
    };
    ov.addEventListener("mousedown", (e) => {
      if (e.target === ov) finish("cancel", false);
    });
    window.addEventListener("keydown", onKey, true);

    panel.append(title, opts, foot);
    ov.appendChild(panel);
    document.body.appendChild(ov);
    (opts.querySelector(".close-default") as HTMLElement | null)?.focus();
  });
}

/// The whole close flow: hide, or — for a quit with live shells — confirm
/// what becomes of them, then do it. Only the last window quits the app;
/// closing one of several just closes it, its sessions detaching as always.
async function runCloseFlow() {
  if (closeMode() === "hide") {
    await hideToTray();
    return;
  }
  const windows = await getAllWindows().catch(() => [] as unknown[]);
  const live = [...tabs.keys()];
  // A non-last window, or one with nothing running, has nothing to warn
  // about: closing it detaches its sessions, which is never a loss.
  if (windows.length > 1 || live.length === 0) {
    closingForReal = true;
    await getCurrentWindow().destroy().catch(() => {});
    return;
  }
  const chosen = confirmOnClose() ? await confirmCloseDialog(live.length, closeMode()) : closeMode();
  if (chosen === "cancel" || chosen === "hide") {
    if (chosen === "hide") await hideToTray();
    return;
  }
  await applyClose(chosen);
}

async function applyClose(mode: "keep" | "remember" | "close") {
  if (mode === "remember") {
    config.workspace_restore = openWorkspace();
    saveConfig();
  } else if (config.workspace_restore) {
    config.workspace_restore = undefined;
    saveConfig();
  }
  if (mode === "remember" || mode === "close") {
    // End the live shells this window holds. Detached sessions are left
    // alone — they belong to no window and stay in the daemon.
    await Promise.all([...tabs.keys()].map((id) => invoke("kill_session", { id }).catch(() => {})));
  }
  // "keep": nothing to do — quitting detaches the shells, and they reattach
  // next launch.
  closingForReal = true;
  await getCurrentWindow().destroy().catch(() => {});
}

/// Paste the system clipboard into a session.
function pasteClipboardInto(id: number, source = "keyboard") {
  // Timed: a paste that feels slow before the text even appears, one word
  // or many, is the clipboard read and not the shell or the delivery. This
  // records how long the read took so the guess can be replaced with a
  // number in ui.log rather than argued about.
  const t0 = performance.now();
  clipRead()
    .then((text) => {
      logUi("paste.clipread", { ms: Math.round(performance.now() - t0), chars: text.length, source });
      pasteText(id, text, source);
    })
    .catch((e) => {
      logUi("paste.clipread.err", { ms: Math.round(performance.now() - t0), err: String(e) });
    });
}

function makeShortcutHandler(getId: () => number) {
  const handle = (e: KeyboardEvent): boolean => {
    if (e.type !== "keydown") return true;
    // Arrange mode blurs the terminal, but a click back into one can
    // return focus — Escape must still leave the mode rather than reach
    // the shell.
    if (arrangeKey !== undefined && e.key === "Escape") {
      closeArrange();
      return false;
    }
    if (e.key === "F11") {
      void toggleZen();
      return false;
    }
    // The shortcuts cheat sheet. Ctrl+Shift+/ (Ctrl+?) always opens it -
    // an app chord nothing in a shell wants. F1 opens it too, but only on
    // the normal screen: inside a full-screen program (vim, htop) F1 is
    // that program's help key and must reach it, so it is left alone there.
    if (
      e.ctrlKey &&
      e.shiftKey &&
      !e.altKey &&
      (e.key === "/" || e.key === "?" || e.code === "Slash")
    ) {
      openShortcutsOverlay();
      return false;
    }
    if (e.key === "F1") {
      const alt = tabs.get(getId())?.term.buffer.active.type === "alternate";
      if (!alt) {
        openShortcutsOverlay();
        return false;
      }
    }
    // Shift+PageUp/Down look back through the scrollback, and keep working
    // even while a full-screen program has taken plain PageUp/Down for its
    // own paging. On the alternate screen there is no scrollback, so it is
    // a harmless no-op there.
    const scroll = scrollbackKey(e);
    if (scroll) {
      const t = tabs.get(getId())?.term;
      if (t) {
        t.scrollPages(scroll === "up" ? -1 : 1);
        return false;
      }
    }
    if (e.ctrlKey && e.shiftKey && !e.altKey) {
      const key = e.key.toUpperCase();
      // Held keys repeat, and most of these happen once or not at all:
      // holding Ctrl+Shift+T opens tabs until you let go, Ctrl+Shift+W
      // closes more than you meant to. The pane-size and font chords are
      // deliberately absent - those are meant to be held.
      if (e.repeat && "TWHNDBSCVJ".includes(key)) return false;
      if (key === "T") {
        createTab();
        return false;
      }
      if (key === "W") {
        closeTabViaKeyboard(getId());
        return false;
      }
      if (key === "H") {
        hideTab(getId());
        return false;
      }
      if (key === "B") {
        toggleSidebar();
        return false;
      }
      if (key === "S") {
        toggleStatusBar();
        return false;
      }
      if (key === "F") {
        openFind();
        return false;
      }
      if (key === "D") {
        void splitPane("row"); // side by side
        return false;
      }
      if (key === "E") {
        void splitPane("col"); // one above the other
        return false;
      }
      if (key === "M") {
        toggleZoom();
        return false;
      }
      if (key === "A") {
        toggleArrange();
        return false;
      }
      if (key === "Z") {
        restoreLast();
        return false;
      }
      if (key === "J") {
        jumpToAgent();
        return false;
      }
      if (key === "N") {
        void openAnotherWindow();
        return false;
      }
      if (key === "C") {
        const tab = tabs.get(getId());
        const sel = tab?.term.getSelection();
        if (sel) {
          pushClip(sel);
          void copyToClipboard(sel, "keyboard");
        }
        return false;
      }
      if (key === "V") {
        pasteClipboardInto(getId());
        return false;
      }
    }
    // Unshifted Ctrl+F / Ctrl+V. The routing lives in keys.ts so it can
    // be tested without a browser — see tests/keys.mjs for what each
    // combination is supposed to do.
    const tab = tabs.get(getId());
    if (tab) {
      const action = routeCtrlKey(e, {
        alternate: tab.term.buffer.active.type === "alternate",
        ctrlVPaste: effCtrlVPaste(),
        ctrlFFind: effCtrlFFind(),
      });
      if (action === "swallow") return false;
      if (action === "find") {
        openFind();
        return false;
      }
      if (action === "paste") {
        pasteClipboardInto(getId());
        return false;
      }
    }
    if (e.ctrlKey && !e.altKey && e.key === "Tab") {
      cycleTab(e.shiftKey ? -1 : 1);
      return false;
    }
    // Ctrl+<n> jumps straight to a tab, and Ctrl+9 to the last one
    // however many there are — the convention every browser and terminal
    // shares, so it is what people try first. Cycling with Ctrl+Tab is
    // fine for two tabs and useless for eight.
    if (e.ctrlKey && !e.shiftKey && !e.altKey && /^[1-9]$/.test(e.key)) {
      if (jumpToTab(Number(e.key))) return false;
    }
    // Pane navigation. All of it is only swallowed while the tab is
    // actually split, so an unsplit terminal still receives these keys.
    const key = activeTabKey();
    const split = key !== undefined && isSplit(key);
    const arrow =
      e.key === "ArrowLeft" ? "left"
      : e.key === "ArrowRight" ? "right"
      : e.key === "ArrowUp" ? "up"
      : e.key === "ArrowDown" ? "down"
      : undefined;
    // Prompt-to-prompt navigation: skip a build log in one keystroke.
    if (e.ctrlKey && e.shiftKey && !e.altKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) {
      jumpPrompt(e.key === "ArrowUp" ? -1 : 1);
      return false;
    }
    // And straight to the ones that failed. E for error, next to the
    // arrows that walk every prompt: the same gesture, filtered down to
    // the prompts anybody goes looking for.
    if (e.ctrlKey && e.shiftKey && !e.altKey && (e.key === "E" || e.key === "e")) {
      jumpFailure();
      return false;
    }
    if (split && arrow && e.altKey && e.ctrlKey && e.shiftKey) {
      movePaneDir(arrow);
      return false;
    }
    if (split && arrow && e.altKey && !e.ctrlKey && !e.shiftKey) {
      focusNeighbour(arrow);
      return false;
    }
    // Alt+<n> jumps to a numbered pane, matching the overlay Alt shows.
    if (split && e.altKey && !e.ctrlKey && !e.shiftKey && /^[1-9]$/.test(e.key)) {
      if (focusPaneByNumber(Number(e.key))) {
        showPaneNumbers(false);
        return false;
      }
    }
    return true;
  };

  return (e: KeyboardEvent): boolean => {
    const pass = handle(e);
    // xterm bails out of _keyDown the moment a custom handler returns
    // false, *before* its own preventDefault — so the WebView2 browser
    // accelerator still fires and Edge opens its find-on-page on top of
    // ours. Anything we claim, we have to cancel ourselves.
    if (!pass) e.preventDefault();
    return pass;
  };
}

/// Two-step confirm for destructive buttons: first click arms (red "?"),
/// second click within 2s executes. A stray click does nothing.
function requireConfirm(el: HTMLElement, run: () => void) {
  const orig = el.textContent;
  let timer: number | undefined;
  el.addEventListener("click", (e) => {
    e.stopPropagation();
    if (el.classList.contains("armed")) {
      window.clearTimeout(timer);
      el.classList.remove("armed");
      el.textContent = orig;
      run();
    } else {
      el.classList.add("armed");
      el.textContent = "?";
      timer = window.setTimeout(() => {
        el.classList.remove("armed");
        el.textContent = orig;
      }, 2000);
    }
  });
}

// Ctrl+Shift+W must be pressed twice within 2s to detach.
let closeKeyId = -1;
let closeKeyAt = 0;
function closeTabViaKeyboard(id: number) {
  const now = Date.now();
  if (closeKeyId === id && now - closeKeyAt < 2000) {
    closeKeyId = -1;
    closeTab(id);
    return;
  }
  closeKeyId = id;
  closeKeyAt = now;
  const btn = tabs.get(id)?.button.querySelector<HTMLElement>(".tab-x");
  if (btn) {
    btn.classList.add("armed");
    window.setTimeout(() => btn.classList.remove("armed"), 2000);
  }
}

/// Jump to the nth tab in the strip. 9 means "the last one", which is
/// what browsers do and what people expect when there are more than nine.
/// Returns false when there is no such tab, so the key falls through to
/// the shell rather than being swallowed for nothing.
function jumpToTab(n: number): boolean {
  const target = tabForNumber(orderedIds(), n);
  if (target === undefined) return false;
  setActive(target);
  return true;
}

function cycleTab(dir: number) {
  const ids = orderedIds();
  const key = activeTabKey();
  if (ids.length < 2 || key === undefined) return;
  const i = ids.indexOf(key);
  setActive(ids[(i + dir + ids.length) % ids.length]);
}

// Clipboard history for the paste picker: recent texts seen on the
// clipboard (in-app copies plus whatever's current when the terminal
// menu opens). Newest first, deduped, capped.
const CLIP_MAX = 3;
const clipHist: string[] = JSON.parse(lsGet("gterm-cliphist") ?? "[]");
function saveClipHist() {
  lsSet("gterm-cliphist", JSON.stringify(clipHist));
}
function pushClip(text: string) {
  if (!text) return;
  const i = clipHist.indexOf(text);
  if (i === 0) return;
  if (i > 0) clipHist.splice(i, 1);
  clipHist.unshift(text);
  if (clipHist.length > CLIP_MAX) clipHist.length = CLIP_MAX;
  saveClipHist();
}

/// Full clipboard-history viewer (from the terminal context menu):
/// multi-line previews with paste / copy / remove per entry.
function closeClipViewer() {
  document.getElementById("clip-overlay")?.remove();
}
function openClipViewer(id: number, term: Terminal) {
  closeClipViewer();
  const ov = document.createElement("div");
  ov.className = "clip-overlay";
  ov.id = "clip-overlay";
  const panel = document.createElement("div");
  panel.className = "clip-panel";
  const head = document.createElement("div");
  head.className = "clip-h";
  const title = document.createElement("span");
  title.textContent = "Clipboard history";
  const x = document.createElement("button");
  x.className = "clip-x";
  x.textContent = "×";
  x.addEventListener("click", closeClipViewer);
  head.append(title, x);
  panel.appendChild(head);
  if (!clipHist.length) {
    const empty = document.createElement("div");
    empty.className = "clip-empty";
    empty.textContent = "Nothing here yet — copy something first.";
    panel.appendChild(empty);
  }
  for (const text of [...clipHist]) {
    const row = document.createElement("div");
    row.className = "clip-row";
    const pre = document.createElement("pre");
    pre.className = "clip-text";
    pre.textContent = text.length > 2000 ? text.slice(0, 2000) + "…" : text;
    const acts = document.createElement("div");
    acts.className = "clip-acts";
    const mkBtn = (label: string, fn: () => void) => {
      const b = document.createElement("button");
      b.className = "clip-btn";
      b.textContent = label;
      b.addEventListener("click", fn);
      return b;
    };
    acts.append(
      mkBtn("Paste", () => {
        pasteText(id, text, "clipboard-history");
        closeClipViewer();
        term.focus();
      }),
      mkBtn("Copy", () => {
        pushClip(text);
        void copyToClipboard(text, "clipboard-history");
      }),
      mkBtn("✕", () => {
        const i = clipHist.indexOf(text);
        if (i >= 0) clipHist.splice(i, 1);
        saveClipHist();
        openClipViewer(id, term); // rebuild
      })
    );
    row.append(pre, acts);
    panel.appendChild(row);
  }
  ov.appendChild(panel);
  ov.addEventListener("mousedown", (e) => {
    if (e.target === ov) closeClipViewer();
  });
  document.body.appendChild(ov);
  // Where the buttons ended up, for the same reason the menu logs its
  // rows: the scene that tests this panel derived the Paste button's
  // position from the panel's width and the row height, and a guess is
  // only right until the layout moves. Positions, never contents - what
  // is in the history is what was copied.
  logUi("clip.viewer", {
    entries: clipHist.length,
    rows: Array.from(ov.querySelectorAll<HTMLElement>(".clip-row")).map((r) => {
      const b = (r.querySelector(".clip-btn") as HTMLElement | null)?.getBoundingClientRect();
      return b
        ? { paste: { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) } }
        : { paste: null };
    }),
  });
}

/// The other end of "reopen elevated": whatever the window that asked for
/// this one left behind.
///
/// A shell in the same folder, with the old output above a line saying
/// where it came from - the same shape as a restored session, because it
/// is the same situation. What is above the line is a recording; what is
/// below it is a new shell that happens to be elevated.
///
/// The recording is written with the mode cleanup for the reason every
/// replay here needs it: it ends wherever the last program stopped, and a
/// program still running when its window was left behind wrote none of
/// the sequences that put the terminal back.
async function takeHandoff() {
  const handoff = await invoke<{ cwd?: string; replay?: string } | null>("take_handoff").catch(
    () => null
  );
  if (!handoff) return;
  const id = await createTab(undefined, undefined, handoff.cwd || undefined);
  if (id === undefined) return;
  const tab = tabs.get(id);
  if (!tab || !handoff.replay) return;
  const where = handoff.cwd ? ` · ${handoff.cwd}` : "";
  tab.term.write(
    handoff.replay +
      VIEWER_MODE_RESET +
      `\r\n\x1b[90m── carried over from the window that opened this one${where} ──\x1b[0m\r\n`
  );
}

/// Open a window running as administrator, carrying what can be carried.
///
/// A separate window rather than a tab in this one, and that is a
/// security decision rather than a limitation: an elevated tab's session
/// would have to live in an elevated daemon, driven from here over a
/// socket with no authentication on it. Anything else on the machine
/// could then run commands as administrator. See open_elevated_window in
/// lib.rs.
///
/// What travels is the directory and the scrollback. The shell itself
/// cannot - a process does not change integrity level - and the command
/// history needs no help, being the same user's file on both sides.
async function openElevated(id?: number) {
    const cwd = id === undefined ? undefined : lastInfo.get(id)?.cwd;
    // The recording, best-effort: a window that opens without the
    // scrollback is worth more than one that does not open.
    const replay =
      id === undefined
        ? undefined
        : await invoke<string>("peek_session", { id }).catch(() => undefined);
    await invoke("open_elevated_window", { cwd: cwd ?? null, replay: replay ?? null }).catch(
      (e) => {
        // Declining the prompt is an answer, not a failure.
        const why = String(e);
        if (!why.includes("declined")) logUi("error", { message: `elevate: ${why}` });
      }
    );
}

/// Open a session and give it a pane. Without `splitFrom` that pane
/// becomes a new tab; with it the caller is splitting an existing tab and
/// places the pane in that tab's tree instead. Returns the session id.
async function createTab(
  attachId?: number,
  shell?: string,
  cwd?: string,
  title?: string,
  splitFrom?: number,
  /// Show the session's saved output without starting a shell in it.
  /// Left undefined it decides for itself: a session whose shell has
  /// ended opens as a preview, because attaching to one *resurrects* it
  /// and clicking a row to see what was in it should not start a
  /// process. Pass false where the user has already said they want it
  /// running — the boot restore, where they ticked it in the picker.
  preview?: boolean,
  /// A command to run once the shell has drawn its prompt. Only for a
  /// new session - a restored one already has a history, and a command
  /// typed into that is not what anybody meant by "run on open". Last,
  /// because four callers pass `preview` by position.
  command?: string
): Promise<number | undefined> {
  const pane = document.createElement("div");
  pane.className = "pane";
  // The terminal gets its own box under the header. FitAddon derives
  // cols/rows from the terminal element's *parent*, so the header has to
  // sit outside that parent or every pane would fit itself a header too
  // tall and clip its own last rows.
  const paneBody = document.createElement("div");
  paneBody.className = "pane-body";
  pane.appendChild(paneBody);
  // The first fit() decides the session's initial cols/rows, and a
  // detached element measures as nothing — so the pane needs a home with
  // real dimensions before that. A split joins its tab's existing (and
  // visible) root; a new tab gets a staged root, laid out but invisible,
  // which is revealed by setActive once the session is up.
  const hostKey = splitFrom === undefined ? undefined : paneTab.get(splitFrom);
  const host = hostKey === undefined ? undefined : tabRoots.get(hostKey);
  let freshRoot: HTMLElement | undefined;
  if (host) {
    host.appendChild(pane);
  } else {
    freshRoot = document.createElement("div");
    freshRoot.className = "tab-root staging";
    freshRoot.appendChild(pane);
    panes.appendChild(freshRoot);
  }

  const term = new Terminal({
    fontFamily: effFont(),
    fontSize: effFontSize(),
    lineHeight: effLineHeight(),
    cursorStyle: effCursorStyle(),
    cursorBlink: effCursorBlink(),
    scrollback: 10000,
    theme: effXtermTheme(),
    allowTransparency: true,
    // Auto-corrects unreadable foregrounds at render time — including
    // 24-bit colors apps emit that assume a dark background.
    minimumContrastRatio: 4.5,
    allowProposedApi: true,
    // Without a width the overview ruler is not rendered at all, and every
    // decoration that targets it — failed commands, find matches — is
    // registered into nothing and silently invisible.
    //
    // It is also the one change to how the terminal draws between the
    // last version a full-screen program worked in and the first it did
    // not, so it can be turned off: it is a gutter of marks, and a
    // terminal that repaints is worth more.
    ...(config.overview_ruler === false ? {} : { overviewRuler: { width: 14 } }),
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  const search = new SearchAddon();
  term.loadAddon(search);
  // Command blocks. The shell marks its prompts and exit codes with
  // OSC 133; xterm hands us the payload and we anchor it to a marker,
  // which follows the row as the scrollback moves and disposes itself
  // when the row is trimmed. Returning true means we consumed it, so the
  // marks never reach the screen.
  const blocks = new BlockTracker();
  term.parser.registerOscHandler(133, (data) => {
    const marker = term.registerMarker(0);
    // Every finish mark, whether or not anything comes of it. A
    // notification that does not arrive has three silent reasons before
    // the decision is even reached - no marker, no start time, the
    // feature off - and telling them apart from the outside was costing
    // a rebuild each.
    if (data.startsWith("D")) {
      logUi("blocks.finished", { started: commandStartedAt, marker: !!marker });
    }
    if (!marker) return true;
    blocks.feed(data, marker);
    // Mark failures in the overview ruler — the scrollbar — rather than
    // in the text, where a decoration would sit on the first column of
    // output. Failures only: marking every command makes a barcode and
    // the failures stop standing out.
    const done = blocks.lastClosed();
    if (data.startsWith("D") && commandStartedAt) {
      void maybeNotifyFinished(runningCommand, Date.now() - commandStartedAt, done?.exit);
      commandStartedAt = 0;
      runningCommand = "";
    }
    if (data.startsWith("D") && done?.exit !== undefined && done.exit !== 0) {
      term.registerDecoration({
        marker: done.prompt as ReturnType<Terminal["registerMarker"]> & object,
        overviewRulerOptions: { color: "#e06c75", position: "left" },
      });
    }
    return true;
  });
  search.onDidChangeResults(({ resultIndex, resultCount }) => {
    if (findId !== id) return;
    findCount.textContent =
      resultCount === 0 ? "no results" : `${resultIndex + 1}/${resultCount}`;
  });
  // Links open in the real browser rather than navigating the webview,
  // which would replace the whole app with the page.
  if (config.clickable_links !== false) {
    term.loadAddon(new WebLinksAddon((_e, uri) => void openUrl(uri).catch(() => {})));
  }
  // Copy on select, for the hands that expect it.
  //
  // Fired on the selection *settling*, not on every change: xterm emits
  // onSelectionChange for each cell a drag crosses, and writing the
  // clipboard forty times per gesture is forty chances to collide with
  // whatever else on the machine has it open. The debounce is short
  // enough that the text is there by the time a hand reaches Ctrl+V.
  //
  // The clipboard history is deliberately not pushed to here. Every
  // drag would become an entry, and the history would fill with the
  // half-selections a hand makes on the way to the one it wanted.
  let copySettle = 0;
  term.onSelectionChange(() => {
    if (config.copy_on_select !== true) return;
    window.clearTimeout(copySettle);
    copySettle = window.setTimeout(() => {
      const sel = term.getSelection();
      if (!sel) return;
      void copyToClipboard(sel, "select");
    }, 150);
  });

  // Paths in the output, clickable.
  //
  // A provider rather than the link addon's regex: a match is only
  // worth offering if the file is actually there, and that question
  // needs the shell's working directory and a trip to the filesystem.
  // The alternative - colour every `foo.ts:12` in sight and find out on
  // click - is how a terminal ends up looking like a badly rendered web
  // page, and how "it opened an empty buffer" becomes a bug report.
  if (config.file_links !== false) {
    term.registerLinkProvider({
      provideLinks(y, callback) {
        // y is one-based and counted from the top of the viewport, which
        // is what the provider contract says and not what the buffer
        // indexes by - hence the -1 and nothing else. An earlier version
        // added viewportY and subtracted it again, which is the shape of
        // a half-remembered fix.
        const text = term.buffer.active.getLine(y - 1)?.translateToString(true) ?? "";
        if (!text) {
          callback(undefined);
          return;
        }
        const found = findFileLinks(text);
        if (!found.length) {
          callback(undefined);
          return;
        }
        const cwd = lastInfo.get(id)?.cwd ?? "";
        // Asked of the filesystem before anything is offered. Hover is
        // the only time this runs, so the cost is one existence check
        // per line somebody is actually pointing at.
        void Promise.all(
          found.map(async (f) => {
            const full = resolveLink(cwd, f.path);
            const there = await invoke<boolean>("file_exists", { path: full }).catch(() => false);
            return there ? { f, full } : undefined;
          })
        ).then((checked) => {
          const live = checked.filter((c): c is { f: (typeof found)[0]; full: string } => !!c);
          if (!live.length) {
            callback(undefined);
            return;
          }
          callback(
            live.map(({ f, full }) => ({
              range: {
                start: { x: f.start + 1, y },
                end: { x: f.end, y },
              },
              text: full,
              activate: () => void openAtLine(full, f.line, f.col),
              hover: () => undefined,
            }))
          );
        });
      },
    });
  }

  // Pictures, for the programs that draw them.
  //
  // A budget rather than a free hand. Decoded image data is held as
  // RGBA, so a full-screen picture is a few megabytes and a program in
  // a loop is an unbounded one; the addon evicts oldest-first once the
  // limit is reached, which is the behaviour a scrollback should have
  // anyway. The default here is deliberately modest - this is a
  // terminal, and the case it serves is a chart or a preview, not an
  // image viewer.
  //
  // The matching half of this is in the daemon: a picture is not
  // scrollback and does not go in the ring. See RingFilter in mux.rs.
  if (config.images === true) {
    term.loadAddon(
      new ImageAddon({
        sixelSupport: true,
        storageLimit: imageStorageMb(config),
        // Say that something was drawn and then evicted, rather than
        // leaving a hole where a picture used to be. A blank gap is
        // indistinguishable from a program that drew nothing.
        showPlaceholder: true,
      })
    );
  }
  term.open(paneBody);
  // WebGL for every tab, background art or not.
  //
  // Tabs with a background used to drop to the DOM renderer, because older
  // versions of the addon could not composite transparency. That is no
  // longer true of the one in this tree - and the DOM renderer is the slow
  // one, so the effect of the old rule was that choosing any theme with art
  // quietly bought the worst renderer, which is the last thing to spend on
  // a terminal. tests/webgl.mjs measures the compositing rather than
  // trusting this comment; if an upgrade takes it away, that test says so.
  let webgl: WebglAddon | undefined;
  if (effRenderer() !== "dom") {
    try {
      webgl = new WebglAddon();
      term.loadAddon(webgl);
    } catch {
      webgl = undefined; // WebGL unavailable; DOM renderer fallback.
    }
  }
  fit.fit();

  const ended = attachId !== undefined && lastInfo.get(attachId)?.alive === false;
  const asPreview = attachId !== undefined && (preview ?? ended);
  let id: number;
  try {
    if (attachId !== undefined) {
      id = attachId;
      if (!asPreview) await invoke("attach_session", { id, cols: term.cols, rows: term.rows });
    } else {
      id = await invoke<number>("create_session", {
        cols: term.cols,
        rows: term.rows,
        shell: shell ?? config.default_shell ?? null,
        cwd: cwd ?? null,
        command: command ?? null,
      });
    }
  } catch (err) {
    console.error(`Failed to ${attachId !== undefined ? "restore" : "start"} session:`, err);
    term.dispose();
    pane.remove();
    freshRoot?.remove(); // don't leave a staged root behind
    return;
  }

  // Template-given titles behave like a user rename: they stick and are
  // never overwritten by auto labels. Set before the tab label renders.
  if (title && !customTitles[id]) {
    customTitles[id] = title;
    saveCustomTitles();
    nameToDaemon(id);
  }

  if (hidden.delete(id)) {
    saveHidden();
  }

  const button = document.createElement("div");
  button.className = "tab";
  button.dataset.id = String(id);
  const shellB = mkShellBadge(shell ?? config.default_shell, id);
  const icon = document.createElement("span");
  icon.className = "tab-icon";
  const dot = document.createElement("span");
  dot.className = "tab-dot";
  dot.hidden = true;
  const agentB = document.createElement("span");
  agentB.className = "tab-agent";
  agentB.hidden = true;
  const label = document.createElement("span");
  label.className = "tab-label";
  label.textContent = titleOf(id);
  const splitBadge = document.createElement("span");
  splitBadge.className = "tab-split";
  splitBadge.hidden = true;
  const hide = document.createElement("button");
  hide.className = "tab-close tab-hide";
  hide.textContent = "–";
  hide.title = "Hide tab — park it aside, still running (Ctrl+Shift+H)";
  const close = document.createElement("button");
  close.className = "tab-close tab-x";
  close.textContent = "×";
  close.title = "Close tab — restorable from Closing soon until its timer runs out (Ctrl+Shift+W ×2)";
  const resize = document.createElement("span");
  resize.className = "tab-resize";
  resize.title = "Drag to resize this tab — double-click to reset";
  button.append(shellB, icon, agentB, dot, label, splitBadge, hide, close, resize);
  applyTabWidth(button, id);
  // A split pane still gets a button — it may inherit the tab later, via
  // retagTab — but only a tab owner's button lives in the strip.
  if (splitFrom === undefined) {
    tabbar.appendChild(button);
    tabOrder.push(id);
    saveOrder();
    const root = freshRoot ?? document.createElement("div");
    root.className = "tab-root";
    if (!root.isConnected) panes.appendChild(root);
    tabRoots.set(id, root);
    layouts.set(id, { kind: "leaf", id });
    paneTab.set(id, id);
    tabFocus.set(id, id);
  }

  const tab: Tab = { id, term, fit, pane, button, label, icon, shellB, agentB, webgl, search, blocks };
  guardWebglContext(tab);
  // The oldest open report about this terminal is that a full-screen
  // program "gets stuck on old output" - it repaints and the screen keeps
  // showing the frame before. Every theory about it so far has been a
  // theory, because nothing in the app could say whether the repaint
  // reached the renderer at all.
  //
  // These two events are the difference. onWriteParsed fires once output
  // has changed the buffer, onRender once the renderer has drawn. Output
  // that parsed and never drew is the symptom, stated exactly, and the
  // watch in main() is what notices.
  term.onWriteParsed(() => {
    tab.wroteAt = performance.now();
  });
  term.onRender(() => {
    tab.drewAt = performance.now();
    tab.stallLogged = false;
  });
  // Register and drain in one step, before anything else can await.
  //
  // Output produced between create_session and this line goes to `pending`
  // because there is no tab to route it to yet. The moment tabs.set runs,
  // NEW output goes straight to the terminal - so draining any later than
  // this writes the shell's first bytes after bytes that came behind them.
  // The gap used to be three hundred lines of DOM setup, and it widens on
  // a slow machine, which is the shape of a bug that only shows up on a
  // loaded CI runner.
  // Before the drain, because draining can make the terminal ANSWER.
  //
  // A shell under ConPTY opens by asking where the cursor is (ESC[6n) and
  // draws nothing until something replies. Anything the drain feeds the
  // parser can therefore produce a reply, and a reply raised before this
  // handler exists goes nowhere - xterm parses asynchronously, so it has
  // not bitten, but the ordering is one macrotask away from mattering.
  //
  // Kept on that ground, and NOT as the fix for the tab that replaces your
  // last closed one sitting there with no prompt. That was diagnosed here
  // first and the diagnosis was wrong: with this handler moved up, the
  // closeall scene still failed with the same four-byte transcript. The
  // query never reached the app at all - the daemon was stripping it out
  // of the replay - and the fix is in mux.rs, in replay_for.
  // When the command now running was started, and what it was.
  //
  // Taken from the Enter that sent it rather than from the prompt mark,
  // which is the only honest measure available: the shell reports when
  // a command *finished* (OSC 133;D) and when the prompt appeared, but
  // never when it started - so timing from the prompt would count the
  // minutes somebody spent typing, and a command that ran for two
  // seconds after five minutes of thinking would notify as a long one.
  //
  // The text is kept for the notification, because "Command finished"
  // with no command is a notification that makes you go and look, which
  // is the thing it was supposed to save.
  let typedSinceEnter = "";
  let commandStartedAt = 0;
  let runningCommand = "";
  term.onData((data) => {
    // Includes the terminal's ANSWERS, not just typing: the cursor-position
    // reply a shell will not start without comes through here. A failure
    // was swallowed silently, which is how a shell that never gets its
    // answer looks like a shell that never started.
    // Only what a person typed: this channel also carries the
    // terminal's own answers to a program's questions, and a
    // cursor-position reply is not a command.
    if (!data.startsWith("\x1b")) {
      for (const ch of data) {
        if (ch === "\r" || ch === "\n") {
          commandStartedAt = Date.now();
          runningCommand = typedSinceEnter;
          typedSinceEnter = "";
        } else if (ch === "\x7f" || ch === "\b") {
          typedSinceEnter = typedSinceEnter.slice(0, -1);
        } else if (ch >= " ") {
          typedSinceEnter += ch;
        }
      }
    }
    logUi("pty.reply", { id, bytes: data.length, hex: peek(data) });
    invoke("write_session", { id, data }).catch((err) => {
      logUi("error.write", { id, bytes: data.length, hex: peek(data), err: String(err) });
    });
  });

  tabs.set(id, tab);
  // A new tab is born with WebGL so it draws at once; if that puts the
  // window over budget, a hidden tab gives its context up now rather than
  // Chromium taking one later. Counted as just shown, so that tab is an
  // older one and not this one, which is about to be put on screen.
  webglShown.set(id, performance.now());
  budgetWebgl();
  const backlog = pending.get(id);
  if (backlog) {
    pending.delete(id);
    logUi("pty.drain", {
      id,
      chunks: backlog.length,
      bytes: backlog.reduce((a, c) => a + c.length, 0),
      hex: peek(backlog[0] ?? ""),
    });
    for (const chunk of backlog) term.write(chunk);
  }
  if (asPreview) void showEndedPreview(id);

  button.addEventListener("mousedown", (e) => {
    if (e.target !== close && e.target !== hide && e.target !== resize) {
      // Keep focus out of the tab button — see the sidebar row for why:
      // the browser's own focus-on-click lands after setActive has
      // focused the terminal, and swallows the first keystroke.
      e.preventDefault();
      setActive(id);
    }
  });
  // Dragging the right-edge handle resizes just this tab; the handle
  // stops propagation so the reorder drag below never starts from it.
  resize.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    e.preventDefault();
    const startX = e.clientX;
    const startW = button.getBoundingClientRect().width;
    let resized = false;
    const onMove = (ev: PointerEvent) => {
      if (!resized && Math.abs(ev.clientX - startX) < 3) return;
      resized = true;
      tabWidths[id] = Math.min(TAB_W_MAX, Math.max(TAB_W_MIN, Math.round(startW + ev.clientX - startX)));
      applyTabWidth(button, id);
    };
    const onUp = () => {
      window.removeEventListener("pointermove", onMove);
      if (resized) saveTabWidths();
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp, { once: true });
  });
  resize.addEventListener("dblclick", (e) => {
    e.stopPropagation();
    delete tabWidths[id];
    applyTabWidth(button, id);
    saveTabWidths();
  });
  button.addEventListener("dblclick", (e) => {
    if (e.target === label) renameTab(id);
  });
  // Drag to reorder within the tab strip; dropping onto a group chip
  // joins that group at its front, past a group's last member leaves it.
  // Dropping on the middle of another tab splits into it instead.
  button.addEventListener("pointerdown", (e) => {
    if (e.target === close || e.target === hide) return;
    beginPointerDrag(
      e,
      button,
      "x",
      ".tab, .group-chip",
      (target, before, ev) => {
        if (!target) {
          const bar = tabbar.getBoundingClientRect();
          const inBar =
            ev.clientX >= bar.left && ev.clientX <= bar.right &&
            ev.clientY >= bar.top && ev.clientY <= bar.bottom;
          if (inBar) moveTab(id, undefined, false);
          return;
        }
        if (target.classList.contains("group-chip")) {
          const gid = target.dataset.gid!;
          const first = tabOrder.find((m) => groupState.assign[m] === gid);
          moveTab(id, first, true, gid);
          return;
        }
        const refId = Number(target.dataset.id);
        if (!tabs.has(refId) || refId === id) return;
        const gid = groupState.assign[refId];
        let joinGroup: string | undefined = gid;
        if (gid) {
          const members = tabOrder.filter((m) => groupState.assign[m] === gid);
          if (!before && members[members.length - 1] === refId) joinGroup = undefined;
        }
        moveTab(id, refId, before, joinGroup);
      },
      (target) => {
        const refId = Number(target.dataset.id);
        if (tabs.has(refId) && refId !== id) mergeTabInto(id, refId);
      }
    );
  });
  button.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    e.stopPropagation();
    showTabContextMenu(e.clientX, e.clientY, id);
  });
  hide.addEventListener("click", () => hideTab(id));
  requireConfirm(close, () => closeTab(id));

  // Right-click in the terminal opens a copy/paste menu. (The WebView2
  // default context menu is suppressed globally.)
  const paste = () => pasteClipboardInto(id);
  // What was selected when the right button went down.
  //
  // xterm drops the selection on a mousedown outside it, and the menu is
  // built from the contextmenu event that follows — so right-clicking
  // anywhere but exactly on the highlighted text lost "Copy", which is
  // the one moment someone is reaching for it. Capture phase, to read the
  // selection before xterm's own handler has had it.
  let selAtRightClick = "";
  pane.addEventListener(
    "mousedown",
    (e) => {
      if (e.button !== 2) return;
      selAtRightClick = term.getSelection();
      // Keep the highlight as well as the text. xterm clears the
      // selection on any mousedown outside it, so without this the thing
      // you are about to copy stops looking selected the instant you ask
      // for the menu — and after copying you have no idea what you got.
      // Stopping propagation in the capture phase means xterm's selection
      // service never sees the press; the default is left alone, so focus
      // still behaves normally.
      if (selAtRightClick) e.stopPropagation();
    },
    true
  );

  // "How would anyone know Shift does that?"
  //
  // While a full-screen program is reading the mouse, a drag selects
  // nothing - it belongs to the program. Every route to the answer is
  // closed by the same fact: no selection, so no Copy in the menu, and
  // the shortcut list in settings is no help to somebody who does not
  // know there is a shortcut to look for. So the window says it, at the
  // moment the drag comes back empty, and stops saying it once a
  // shift-drag has worked. See src/hints.ts and tests/hints.mjs.
  let dragFrom: { x: number; y: number } | null = null;
  pane.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    dragFrom = { x: e.clientX, y: e.clientY };
  });
  pane.addEventListener("mouseup", (e) => {
    const from = dragFrom;
    dragFrom = null;
    if (e.button !== 0 || !from) return;
    const moved = Math.abs(e.clientX - from.x) + Math.abs(e.clientY - from.y);
    const gesture = {
      tracking: term.modes.mouseTrackingMode !== "none",
      dragged: moved >= 12,
      shift: e.shiftKey,
      selected: term.hasSelection(),
    };
    if (shiftHintLearned(gesture)) {
      if (config.shift_select_learned !== true) {
        config.shift_select_learned = true;
        saveConfig();
      }
      return;
    }
    const memory = {
      shown: config.shift_hint_shown ?? 0,
      learned: config.shift_select_learned === true,
    };
    if (!shouldOfferShiftHint(gesture, memory)) return;
    config.shift_hint_shown = memory.shown + 1;
    saveConfig();
    logUi("hint.shift", { shown: config.shift_hint_shown });
    showPaneHint(pane, SHIFT_HINT_TEXT);
  });

  pane.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    // The console's own right button: copy a selection, paste when there
    // is none. That is what conhost does with QuickEdit on and what
    // Windows Terminal ships as its default, so it is what a lot of
    // hands already expect — and no menu can be as fast as not having
    // one. Shift keeps the menu reachable, so nothing in it is lost.
    //
    // The paste still goes through pasteText, so a long or multi-line
    // clipboard is still shown before it runs. A right button that
    // pastes without asking is how the console does it and is not a
    // reason to drop the one guard that matters.
    if (effRightClick() === "paste" && !e.shiftKey) {
      const sel = term.getSelection() || selAtRightClick;
      if (sel) {
        pushClip(sel);
        void copyToClipboard(sel, "right-click-copy");
        term.clearSelection();
        // And say so. Clearing the highlight is the console's own
        // behaviour and worth keeping, but a highlight that vanishes
        // with nothing said is indistinguishable from one that was
        // lost - reported here as "I select, then right-click, and it
        // disappears", by somebody whose text had in fact been copied.
        // The copy is the quiet half of a gesture whose loud half is
        // the selection going away.
        showPaneHint(pane, copiedNote(sel));
      } else {
        void paste();
      }
      term.focus();
      return;
    }
    const x = e.clientX;
    const y = e.clientY;
    void (async () => {
      const sel = term.getSelection() || selAtRightClick;
      // Never let the clipboard hold the menu hostage. A read can block
      // while another process has the clipboard open — that is a Windows
      // fact, not a WebView2 one, and it survived moving off the browser
      // API — and everything below is what builds the menu, so a stalled
      // promise means right-click silently does nothing. Race it; a
      // missing paste preview is a far smaller loss than no menu.
      const current = await Promise.race([
        clipRead().catch(() => ""),
        new Promise<string>((r) => window.setTimeout(() => r(""), 150)),
      ]);
      if (current) pushClip(current);
      const items: CtxItem[] = [];
      if (sel) {
        items.push({
          label: "Copy",
          keys: "Ctrl+Shift+C",
          action: () => {
            pushClip(sel);
            void copyToClipboard(sel, "menu");
            // The selection stays. Copying is not a reason to lose sight
            // of what you copied, and it leaves the second copy — or a
            // wider drag from the same anchor — one gesture away.
            term.focus();
          },
        });
      }
      // No selection, because a program has the mouse and took the
      // drag. Say so here rather than leaving a menu that is missing the
      // item somebody opened it for: the hint that explains this has a
      // lifetime limit and the session that prompted all of this spent
      // both showings before the person stopped trying.
      if (menuExplainsMissingCopy(!!sel, term.modes.mouseTrackingMode !== "none")) {
        items.push({ note: MOUSE_SELECTION_NOTE }, "sep");
      }
      // Focus returns to the terminal after every menu action so typing
      // (especially right after a paste) lands where it belongs.
      const writePaste = (text: string) => {
        pasteText(id, text, "menu");
        term.focus();
      };
      // Pastes the snapshot taken when the menu opened, not a fresh read.
      //
      // That looks like an inconsistency next to Ctrl+V, which reads the
      // clipboard at paste time, and it was reported as one. It is
      // deliberate: this item shows what it is about to paste, and the
      // label and the payload have to be the same text. Re-reading on
      // click would make the preview a claim about something else - which
      // is worse than the asymmetry, because the whole point of the
      // preview is not running something you did not read.
      //
      // When the clipboard could not be read in time there is no snapshot
      // and no preview to honour, so the fallback below reads at paste
      // time, which is exactly what Ctrl+V does.
      if (current) {
        items.push({ label: `Paste: ${clipPreview(current)}`, action: () => writePaste(current) });
      } else {
        items.push({
          label: "Paste",
          keys: "Ctrl+Shift+V",
          action: () => {
            void paste();
            term.focus();
          },
        });
      }
      // Older clipboard entries: pick anything recently copied.
      const rest = clipHist.filter((t) => t !== current).slice(0, 3);
      if (rest.length) {
        items.push("sep");
        for (const t of rest) {
          items.push({ label: `Paste: ${clipPreview(t)}`, action: () => writePaste(t) });
        }
      }
      items.push("sep", { label: "Clipboard history…", action: () => openClipViewer(id, term) });
      items.push({
        label: "Select all",
        action: () => {
          term.selectAll();
          term.focus();
        },
      });
      // The line the click landed on, copied whole (wrapped rows joined),
      // without a drag. Below Paste and Select all on purpose: the top of
      // this menu is Copy then Paste, an order both a lot of hands and the
      // visual scenes that click it by position depend on.
      const clickedLine = logicalLineAt(tab, y);
      if (clickedLine) {
        items.push({
          label: "Copy this line",
          action: () => {
            pushClip(clickedLine);
            void copyToClipboard(clickedLine, "menu-line");
            term.focus();
          },
        });
      }
      // The folder this shell is actually in. After cd-ing three levels
      // deep, the alternative to this is retyping the path into Explorer.
      // Only offered when the cwd is known - the shells report it, but a
      // session restored cold may not have said yet, and a menu item that
      // opens the wrong folder is worse than one that is not there.
      const cwdNow = lastInfo.get(id)?.cwd;
      if (cwdNow) {
        items.push({
          label: "Open folder in Explorer",
          action: () => {
            invoke("open_folder", { path: cwdNow })
              .catch((e) => logUi("error", { message: `open folder: ${String(e)}` }))
              .finally(() => term.focus());
          },
        });
      }
      // The command you right-clicked on. Copying an error usually means
      // copying its output without the prompt line, or the command
      // together with what it printed — the two things people otherwise
      // do by hand with a careful mouse drag.
      const self = tabs.get(id);
      const row = self ? lineAtPointer(self, y) : undefined;
      const blk = self && row !== undefined ? self.blocks.blockAt(row) : undefined;
      if (self && blk) {
        const status =
          blk.exit === undefined ? "" : blk.exit === 0 ? " (succeeded)" : ` (exit ${blk.exit})`;
        items.push("sep");
        items.push({
          label: `Copy output${status}`,
          action: () => copyText(blockText(self, blk, false)),
        });
        items.push({
          label: "Copy command and output",
          action: () => copyText(blockText(self, blk, true)),
        });
      }
      const paneKey = paneTab.get(id);
      if (paneKey !== undefined && isSplit(paneKey)) {
        // Arranging is a mode now, not eight menu rows: the presets and
        // every move live in there, with targets the size of a pane.
        items.push("sep");
        items.push({ label: "Arrange panes… (Ctrl+Shift+A)", action: () => openArrange() });
        items.push({ label: "Zoom pane (Ctrl+Shift+M)", action: () => toggleZoom() });
        items.push({ label: "Move pane to its own tab", action: () => promotePane(id) });
        items.push("sep");
        items.push({
          label: "Close pane",
          action: () => closeTab(id),
          color: "var(--danger)",
        });
      }
      showContextMenu(x, y, items);
    })();
  });

  // A BEL in the output stream — a different source from PSReadLine's own
  // beep, which never reaches us. Flash the pane instead of ignoring it,
  // unless the bell is meant to be heard and not seen.
  term.onBell(() => {
    if ((config.bell ?? "none") !== "visual") return;
    pane.classList.remove("belled");
    void pane.offsetWidth; // restart the animation on repeat bells
    pane.classList.add("belled");
    window.setTimeout(() => pane.classList.remove("belled"), 400);
  });
  term.onTitleChange((title) => {
    if (title.trim()) {
      saveTitle(id, title);
      const next = titleOf(id);
      if (label.textContent !== next) {
        label.textContent = next;
        headName.textContent = next;
        headName.title = next;
        refreshChrome();
      }
    }
  });
  term.attachCustomKeyEventHandler(makeShortcutHandler(() => id));

  // Watch the box the fit is actually measured from, not the pane around
  // it. Things resize .pane-body without touching .pane — the status bar
  // appearing at startup, a name bar appearing when the tab splits — and
  // watching the outer element misses every one of them, leaving a row
  // count from before the change: one row too many, half of it hidden
  // behind the status bar.
  //
  // No active-tab guard either. It skipped the refit when the status bar
  // was applied during startup, before any tab was active, and nothing
  // resized afterwards to correct it. fitTab already no-ops on a pane
  // with no size, which is what an inactive tab is.
  const observer = new ResizeObserver(() => fitTab(tab));
  observer.observe(paneBody);

  // Click anywhere in a pane to focus it.
  pane.addEventListener("pointerdown", () => {
    if (activeId !== id) focusPane(id);
  });

  // A name bar per pane, along its bottom edge, shown only once a tab
  // holds more than one.
  // Without it a split is anonymous: the tab strip can only ever name the
  // pane that has focus. It is also the drag handle, because dragging
  // inside the terminal already means "select text" — a strip the full
  // width of the pane beats the corner grip this replaces.
  pane.dataset.session = String(id);
  const paneBar = document.createElement("div");
  paneBar.className = "pane-bar";
  paneBar.title = "Drag to move this pane — drop on the tab bar for its own tab";
  paneBar.addEventListener("pointerdown", (ev) => {
    focusPane(id);
    beginPaneDrag(ev, id);
  });
  const barNum = document.createElement("span");
  barNum.className = "pane-num";
  const headName = document.createElement("span");
  headName.className = "pane-name";
  headName.textContent = titleOf(id);
  paneBar.append(barNum, headName);
  // Leaves the split rather than closing: nothing in this app destroys a
  // session by accident, and popping back out is the undo for having
  // dragged a tab in. Closing is still Ctrl+Shift+W or the menu.
  const paneOut = document.createElement("button");
  paneOut.className = "pane-out";
  paneOut.textContent = "⧉";
  paneOut.title = "Take this pane out of the split, back to its own tab";
  paneOut.addEventListener("pointerdown", (ev) => ev.stopPropagation());
  paneOut.addEventListener("click", () => promotePane(id));
  paneBar.appendChild(paneOut);
  pane.appendChild(paneBar);

  if (splitFrom === undefined) {
    renderLayout(id);
    setActive(id);
  }
  return id;
}

/// Remove one pane. When it is the last pane of its tab the tab goes with
/// it; otherwise the split collapses and a neighbour takes focus.
function removeTab(id: number, closeWindowIfLast = true) {
  const tab = tabs.get(id);
  if (!tab) return;
  const key = paneTab.get(id) ?? id;
  const remaining = dropLeaf(treeOf(key), id);
  tabs.delete(id);
  paneTab.delete(id);
  webglShown.delete(id);
  window.clearTimeout(tab.webglRetryTimer);
  tab.term.dispose();
  tab.pane.remove();

  if (remaining) {
    // The tab lives on. If the pane that closed was carrying the tab's
    // identity, hand it to a survivor.
    layouts.set(key, remaining);
    zoomed.delete(key);
    const survivors = leavesOf(remaining);
    if (id === key) {
      tab.button.remove();
      retagTab(key, survivors[0]);
    }
    const newKey = id === key ? survivors[0] : key;
    if (tabFocus.get(newKey) === id || activeId === id) {
      tabFocus.set(newKey, survivors[0]);
    }
    renderLayout(newKey);
    fitPanes(newKey);
    if (activeId === id) setActive(focusedOf(newKey));
    saveLayouts();
    refreshChrome();
    return;
  }

  // Last pane: the tab goes away.
  const ids = orderedIds();
  const i = ids.indexOf(key);
  tab.button.remove();
  layouts.delete(key);
  tabFocus.delete(key);
  zoomed.delete(key);
  tabRoots.get(key)?.remove();
  tabRoots.delete(key);
  tabOrder = tabOrder.filter((t) => t !== key);
  saveOrder();
  saveLayouts();
  if (tabCount() === 0) {
    if (closeWindowIfLast) getCurrentWindow().close();
    refreshChrome();
    return;
  }
  if (activeId === id) {
    const rest = orderedIds();
    setActive(rest[Math.min(i, rest.length - 1)]);
  }
  refreshChrome();
}

// Closing a tab starts its grace window: the session lands in "Closing
// soon" with a countdown, restorable (from the sidebar, ⟳ menu, or
// Ctrl+Shift+Z) until the timer runs out — then it actually dies.
/// The daemon outlives the app that started it, so an update can leave a
/// window talking to the previous release's daemon — which refuses the
/// requests added since. Said plainly, once, with the remedy and its
/// price attached. See docs/daemon-protocol.md.
/// What the running daemon says it can do (its list's `can`).
const daemonCan = new Set<string>();
async function checkDaemonVersion(sessions: SessionInfo[]) {
  const info = await invoke<DaemonInfo & { required?: number }>("daemon_info").catch(() => null);
  if (!info) return;
  daemonCan.clear();
  for (const c of info.can ?? []) daemonCan.add(c);
  const action = daemonAction(info, info.required ?? 0);
  if (action === "none") return;
  // It can hand over by itself, so there is nothing worth interrupting
  // anyone for: it keeps serving, and goes when the last shell does.
  // Silence is the correct amount of ceremony for an update that costs
  // nothing.
  if (action === "retire") {
    const r = await invoke<{ live?: number }>("retire_daemon").catch(() => null);
    logUi("daemon.retire", { auto: true, from: info.version, to: info.app, live: r?.live ?? null });
    return;
  }
  const bar = document.createElement("div");
  bar.className = "daemon-notice";
  const note = document.createElement("span");
  note.className = "daemon-note";
  note.textContent = daemonNotice(info, shellsAtRisk(sessions));
  const go = document.createElement("button");
  go.className = "set-control";
  go.textContent = "Restart it";
  const later = document.createElement("button");
  later.className = "set-control";
  later.textContent = "Not now";
  // The third option, and the only one that costs nothing: the daemon
  // stops taking work and goes when its last shell does, so the new build
  // takes over without anybody losing a session. Offered only when there
  // is something to lose - with no live shells "Restart it" is already
  // free and a second button would just be a choice to make for no reason.
  const atRisk = shellsAtRisk(sessions);
  const whenIdle = document.createElement("button");
  whenIdle.className = "set-control";
  whenIdle.textContent = "When my shells end";
  whenIdle.title =
    "Keeps everything running. The old service stops on its own once the last shell is gone, and the new one takes over then.";
  if (atRisk > 0) bar.append(note, whenIdle, go, later);
  else bar.append(note, go, later);
  whenIdle.addEventListener("click", () => {
    whenIdle.disabled = true;
    go.disabled = true;
    void (async () => {
      try {
        const r = await invoke<{ live?: number }>("retire_daemon");
        const n = r?.live ?? atRisk;
        note.textContent =
          n > 0
            ? `The background service will hand over when your last ${n === 1 ? "shell ends" : `${n} shells end`}. Nothing to do.`
            : "Handing over now.";
        logUi("daemon.retire", { live: n });
      } catch {
        // Too old to know the request - which is the case this whole
        // notice exists for, so say what is actually available rather
        // than reporting a failure nobody can act on.
        note.textContent =
          "This background service is too old to hand over on its own. Restarting is the only way, and it ends your shells.";
        go.disabled = false;
      }
      whenIdle.remove();
    })();
  });
  later.addEventListener("click", () => bar.remove());
  go.addEventListener("click", () => {
    go.disabled = true;
    later.disabled = true;
    note.textContent = "Restarting the background service…";
    void (async () => {
      await invoke("restart_daemon").catch(() => {});
      // Every tab is attached to a daemon that no longer exists, so the
      // window is rebuilt against the new one rather than left holding
      // streams that will never speak again.
      location.reload();
    })();
  });
  document.getElementById("main")?.prepend(bar);
}

/// One word when the engine is too old to draw the app correctly.
///
/// The window renders in WebView2, and below MIN_WEBVIEW the CSS the
/// themes lean on (color-mix) is dropped and the window paints without
/// its backgrounds. Almost nobody meets this - Evergreen keeps the
/// runtime current - so it is a quiet, dismissible bar, not a dialog,
/// and it remembers the version it was dismissed for. A #main bar, like
/// the daemon notice, so it never shifts the tab row the scenes measure.
function warnOldWebviewOnce() {
  const major = chromiumMajor(navigator.userAgent);
  if (
    !shouldWarnOldWebview({
      major,
      enabled: config.warn_old_webview !== false,
      dismissed: config.webview_warn_dismissed,
    })
  )
    return;
  logUi("webview.old", { major, min: MIN_WEBVIEW });

  const bar = document.createElement("div");
  bar.className = "daemon-notice";
  const note = document.createElement("span");
  note.className = "daemon-note";
  note.textContent = `This window's engine is old (Chromium ${major}). GTerminal needs ${MIN_WEBVIEW} or newer to draw correctly — update Microsoft Edge or the WebView2 runtime to fix it.`;
  const go = document.createElement("button");
  go.className = "set-control";
  go.textContent = "How to update";
  go.addEventListener("click", () => {
    void openUrl("https://developer.microsoft.com/microsoft-edge/webview2/").catch(() => {});
  });
  const later = document.createElement("button");
  later.className = "set-control";
  later.textContent = "Dismiss";
  later.addEventListener("click", () => {
    config.webview_warn_dismissed = major ?? undefined;
    saveConfig();
    logUi("webview.old.dismiss", { major });
    bar.remove();
  });
  bar.append(note, go, later);
  document.getElementById("main")?.prepend(bar);
}

/// Point out the themes, once, on a genuinely new install.
///
/// A window that opens plain and stays plain is a window nobody knows is
/// themeable. Shown once and marked as shown either way — an existing
/// install is marked without ever seeing it, so this cannot surface
/// later when someone happens to clear a setting.
function suggestThemesOnce(freshInstall: boolean) {
  const show = shouldSuggestThemes({ shown: config.themes_hint_shown, fresh: freshInstall });
  if (config.themes_hint_shown !== true) {
    config.themes_hint_shown = true;
    saveConfig();
  }
  if (!show) return;
  logUi("firstrun.themes");

  const ov = document.createElement("div");
  ov.className = "overlay";
  const panel = document.createElement("div");
  panel.className = "restore-panel firstrun-panel";
  const title = document.createElement("div");
  title.className = "restore-title";
  title.textContent = "This one is deliberately plain";
  const note = document.createElement("div");
  note.className = "restore-note";
  note.textContent =
    "GTerminal starts with a flat background and nothing in the way. There are eighty other themes in settings if you want one — several of them paint the window behind your text. You will not be asked again.";
  const actions = document.createElement("div");
  actions.className = "restore-actions";
  const later = document.createElement("button");
  later.className = "set-control";
  later.textContent = "Not now";
  const go = document.createElement("button");
  go.className = "set-control restore-go";
  go.textContent = "Show me the themes";
  actions.append(later, go);
  const close = () => {
    ov.remove();
    window.removeEventListener("keydown", onKey, true);
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" || e.key === "Enter") {
      e.preventDefault();
      e.stopPropagation();
      close();
    }
  };
  later.addEventListener("click", close);
  go.addEventListener("click", () => {
    close();
    openSettings();
    // Straight to the picker: "it is in settings somewhere" is how a
    // suggestion becomes a chore.
    window.setTimeout(() => {
      // The theme select carries data-role="theme"; scrolled to and
      // focused, so the arrow keys preview themes straight away — which
      // is the fastest way to see what the offer actually is.
      const sel = document.querySelector<HTMLSelectElement>('[data-role="theme"]');
      sel?.scrollIntoView({ block: "center" });
      sel?.focus();
    }, 80);
  });
  window.addEventListener("keydown", onKey, true);
  panel.append(title, note, actions);
  ov.appendChild(panel);
  document.body.appendChild(ov);
  go.focus();
}

/// The shortcuts cheat sheet, over the terminal, from the same one list
/// the settings page and README are built from — so it cannot drift from
/// what the keys actually do. Reached three ways: the ⌨ button, Ctrl+Shift+/
/// and F1. Pressing the key again, Escape, the ×, or a click on the
/// backdrop all close it.
///
/// It exists because a shortcut buried in a settings tab is one a daily
/// user never finds: "I use this every day and still don't know the
/// shortcuts" is the exact gap it closes.
function openShortcutsOverlay() {
  // A toggle: the same key that opened it closes it, rather than stacking
  // a second copy on top of the first.
  const existing = document.getElementById("shortcuts-overlay");
  if (existing) {
    existing.remove();
    return;
  }
  logUi("shortcuts.open");

  const ov = document.createElement("div");
  ov.className = "overlay";
  ov.id = "shortcuts-overlay";
  const panel = document.createElement("div");
  panel.className = "shortcuts-panel";

  const head = document.createElement("div");
  head.className = "shortcuts-head";
  const title = document.createElement("span");
  title.textContent = "Keyboard shortcuts";
  const close = document.createElement("button");
  close.className = "shortcuts-close";
  close.title = "Close (Esc)";
  close.textContent = "×";
  head.append(title, close);

  const groups = document.createElement("div");
  groups.className = "shortcuts-groups";
  for (const group of SHORTCUTS) {
    const g = document.createElement("div");
    g.className = "sc-group";
    const h = document.createElement("div");
    h.className = "sc-group-title";
    h.textContent = group.title;
    g.appendChild(h);
    for (const s of group.items) {
      const row = document.createElement("div");
      row.className = "sc-row";
      const keys = document.createElement("div");
      keys.className = "sc-keys";
      // Split on + so each key is its own cap, but leave "Ctrl+1 … Ctrl+8"
      // and the arrow clusters as one thing — the same rule the settings
      // page uses, so the two never look different.
      for (const part of s.keys.split("+")) {
        const k = document.createElement("kbd");
        k.textContent = part;
        keys.appendChild(k);
      }
      const what = document.createElement("div");
      what.className = "sc-what";
      what.textContent = s.what;
      if (s.only) {
        const only = document.createElement("span");
        only.className = "sc-only";
        only.textContent = ` — ${s.only}`;
        what.appendChild(only);
      }
      row.append(keys, what);
      g.appendChild(row);
    }
    groups.appendChild(g);
  }

  const foot = document.createElement("div");
  foot.className = "shortcuts-foot";
  foot.textContent = "Press Ctrl+Shift+/ or F1 any time. Also in Settings → Keyboard shortcuts.";

  const shut = () => {
    ov.remove();
    window.removeEventListener("keydown", onKey, true);
  };
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      shut();
    }
  };
  close.addEventListener("click", shut);
  // A click on the dark backdrop, but not on the panel itself, closes it.
  ov.addEventListener("mousedown", (e) => {
    if (e.target === ov) shut();
  });
  window.addEventListener("keydown", onKey, true);

  panel.append(head, groups, foot);
  ov.appendChild(panel);
  document.body.appendChild(ov);
  close.focus();
}

/// Tell people the shortcuts list exists — once, ever.
///
/// Deliberately not gated on a fresh install the way the themes hint is:
/// the people this is for are the ones who have run the app for months
/// without finding the shortcuts, so an existing config is exactly who
/// should see it. Shown once and marked shown, so it is never an advert.
function suggestShortcutsOnce() {
  if (config.shortcuts_hint_shown === true) return;
  const btn = document.getElementById("shortcutsbtn");
  if (!btn) return;
  config.shortcuts_hint_shown = true;
  saveConfig();
  logUi("firstrun.shortcuts");

  const hint = document.createElement("div");
  hint.className = "chrome-hint";
  hint.setAttribute("role", "button");
  hint.tabIndex = 0;
  hint.textContent = "New: every keyboard shortcut lives here — click, or press Ctrl+Shift+/ or F1.";
  const rect = btn.getBoundingClientRect();
  // Anchored under the button and pinned to its right edge, so the little
  // arrow points back up at the icon it is talking about.
  hint.style.top = `${Math.round(rect.bottom + 8)}px`;
  hint.style.right = `${Math.round(window.innerWidth - rect.right)}px`;

  const go = () => {
    hint.classList.add("leaving");
    window.setTimeout(() => hint.remove(), 300);
  };
  hint.addEventListener("click", () => {
    go();
    openShortcutsOverlay();
  });
  hint.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      go();
      openShortcutsOverlay();
    } else if (e.key === "Escape") {
      go();
    }
  });
  document.body.appendChild(hint);
  // Long enough to read and act on, gone on its own if ignored.
  window.setTimeout(go, 14000);
}

/// Open the folder the logs are in, and say so when it cannot.
///
/// It used to swallow the failure, so a button that did nothing looked
/// like a button that was broken for no reason - which is exactly what it
/// was: opening a path needs its own permission, and without it the call
/// was rejected every time, silently.
async function showLogsFolder(button: HTMLButtonElement) {
  const original = button.textContent ?? "Open logs folder";
  try {
    const dir = await invoke<string>("logs_path");
    if (!dir) throw new Error("no path");
    try {
      await openPath(dir);
    } catch (pluginErr) {
      // Second attempt, through the file manager directly. The plugin
      // needs its own permission and its own path scope, and packaged
      // builds are where that has gone wrong before - so a failure here
      // is worth one more try rather than a shrug.
      logUi("error", { message: `open logs folder via plugin: ${String(pluginErr)}` });
      await invoke<string>("open_logs_folder");
    }
  } catch (err) {
    logUi("error", { message: `open logs folder: ${String(err)}` });
    button.textContent = "Could not open it";
    window.setTimeout(() => (button.textContent = original), 2500);
  }
}

/// The windows this app has open, refreshed in the background.
///
/// The tab menu is built synchronously and cannot wait for an answer, so
/// it reads the last one. A list that is a second stale offers a window
/// that has just closed, and the move fails with a message rather than
/// doing something wrong.
let knownWindows: string[] = [];

async function refreshWindowList() {
  knownWindows = (await invoke<string[]>("window_labels").catch(() => [])) ?? [];
}

/// Another window onto the same daemon.
///
/// Created from here rather than from Rust: WebviewWindow is the API
/// built for it, and it resolves the app's own URL the way the first
/// window's does instead of one assembled by hand.
async function openAnotherWindow() {
  await refreshWindowList();
  const taken = new Set(knownWindows);
  let n = 2;
  while (taken.has(`w${n}`)) n += 1;
  const label = `w${n}`;
  logUi("window.open", { label });
  const win = new WebviewWindow(label, {
    url: "index.html",
    title: "GTerminal",
    width: 1100,
    height: 720,
    minWidth: 400,
    minHeight: 300,
    decorations: false,
    backgroundColor: "#0d1117",
  });
  win.once("tauri://error", (e) => logUi("error", { message: `new window: ${JSON.stringify(e.payload)}` }));
}

/// Open whatever `--workspace <name>` asks for.
///
/// Used at start-up and again when a second launch hands its arguments
/// over instead of starting another copy of the app — clicking a
/// workspace shortcut while the app is already running should open that
/// workspace, not a second window with a second tray icon.
async function openWorkspaceFromArgs(args: string[]) {
  const at = args.indexOf("--workspace");
  const name = at >= 0 ? args[at + 1]?.trim() : undefined;
  if (!name) return;
  const ws = (config.workspaces ?? []).find(
    (w) => w.name.trim().toLowerCase() === name.toLowerCase()
  );
  if (!ws) return;
  logUi("workspace.open", { name, templates: ws.templates.length });
  for (const tplName of ws.templates) {
    const t = (config.templates ?? []).find(
      (x) => x.name.trim().toLowerCase() === tplName.trim().toLowerCase()
    );
    if (t) await createTab(undefined, t.shell, t.cwd, t.title, undefined, undefined, t.command);
  }
}

/// Tabs showing an ended session's output with no shell behind them.
const previewing = new Set<number>();

/// Open an ended session read-only: its saved output, and the offer of a
/// shell. Reading is not the same as reviving, and clicking a row in a
/// list to see what was in it should not silently start a process.
async function showEndedPreview(id: number) {
  const tab = tabs.get(id);
  if (!tab) return;
  previewing.add(id);
  tab.term.options.disableStdin = true;
  // null is "could not read", which is not the same as "there was
  // nothing" — a daemon too old to know the request answers the same way
  // an empty session does, and saying "left no output" to someone whose
  // output is sitting on disk is a lie the UI can easily avoid telling.
  const text = await invoke<string>("peek_session", { id }).catch(() => null);
  // The tab may have been closed while the daemon was answering.
  if (!previewing.has(id) || !tabs.has(id)) return;
  // With the mode cleanup, for the same reason the transcript viewer has
  // it. This is a recording of a shell that ended, and a shell that ended
  // because the machine went down never wrote the sequences that put its
  // modes back. Without it the preview is drawn into a terminal left in
  // whatever the last program was using - the alternate screen, a
  // scrolling region, no cursor - and that preview is exactly what is on
  // screen straight after a reboot.
  if (text) tab.term.write(text + VIEWER_MODE_RESET);
  const bar = document.createElement("div");
  bar.className = "preview-bar";
  const note = document.createElement("span");
  note.className = "preview-note";
  note.textContent =
    text === null
      ? "This shell ended. Its saved output could not be read. Nothing is running here."
      : text
        ? "This shell ended — its output is kept. Nothing is running here."
        : "This shell ended and left no output. Nothing is running here.";
  const go = document.createElement("button");
  go.className = "set-control preview-go";
  go.textContent = "Start a shell here";
  go.title = "Open a new shell in this session's folder, keeping the output above";
  const shut = document.createElement("button");
  shut.className = "set-control";
  shut.textContent = "Close";
  shut.title = "Close this view — the session stays where it was";
  bar.append(note, go, shut);
  tab.pane.appendChild(bar);
  go.addEventListener("click", () => void instantiate(id));
  shut.addEventListener("click", () => void closeTab(id));
  fitTab(tab);
}

/// Give a previewed session a shell at last. The daemon replays the
/// scrollback on attach, so what the preview drew is cleared first rather
/// than left to appear twice.
async function instantiate(id: number) {
  const tab = tabs.get(id);
  if (!tab || !previewing.has(id)) return;
  previewing.delete(id);
  tab.pane.querySelector(".preview-bar")?.remove();
  fitTab(tab);
  tab.term.reset();
  tab.term.options.disableStdin = false;
  try {
    await invoke("attach_session", { id, cols: tab.term.cols, rows: tab.term.rows });
  } catch (err) {
    console.error("Failed to start a shell in", id, err);
    previewing.add(id);
    void showEndedPreview(id);
    return;
  }
  tab.term.focus();
  refreshChrome();
}

async function closeTab(id: number) {
  // A preview never started anything, so closing it is not a close: the
  // session stays exactly as it was, and killing it here would destroy
  // the output the user opened it to read.
  if (previewing.delete(id)) {
    const key = paneTab.get(id) ?? id;
    const wasLastTab = tabCount() === 1 && leavesOf(treeOf(key)).length === 1;
    removeTab(id, false);
    if (wasLastTab) await createTab();
    refreshChrome();
    return;
  }
  invoke("kill_session", { id }).catch(() => {});
  // Closing the last tab opens a fresh one. It does not close the window.
  //
  // It used to, whenever the daemon had nothing else parked, on the
  // reasoning that an empty window has nothing to show. In use that is
  // just the app disappearing: you close tabs one at a time, and the last
  // one takes the window with it. Nobody closing a tab is asking to quit,
  // and the ways to actually go away - the close button, the tray - are
  // still there and unchanged.
  //
  // Hiding a tab has always behaved this way. Closing one now matches it.
  const key = paneTab.get(id) ?? id;
  const wasLastTab = tabCount() === 1 && leavesOf(treeOf(key)).length === 1;
  removeTab(id, false);
  if (wasLastTab) await createTab();
  window.setTimeout(() => refreshChrome(), 500);
}

// Hiding also detaches, but parks the session visibly for one-click restore.
async function hideTab(id: number) {
  if (!tabs.has(id)) return;
  invoke("detach_session", { id }).catch(() => {});
  hidden.add(id);
  saveHidden();
  removeTab(id, false);
  if (tabCount() === 0) await createTab();
  refreshChrome();
}

async function restoreHidden(id: number) {
  const sessions = await invoke<SessionInfo[]>("list_sessions").catch(() => []);
  if (sessions.some((s) => s.id === id)) {
    await createTab(id);
  } else {
    // Session died while parked (e.g. killed elsewhere) — drop the pill.
    hidden.delete(id);
    saveHidden();
    refreshChrome();
  }
}

async function killSession(id: number) {
  // Kill means NOW: the daemon's first kill on a live session is soft
  // (grace window) — that's what tab-close uses. This button is armed
  // with a two-step confirm, so send the second kill too and skip the
  // "Closing soon" stop entirely.
  await invoke("kill_session", { id }).catch(() => {});
  await invoke("kill_session", { id }).catch(() => {});
  hidden.delete(id);
  saveHidden();
  delete groupState.assign[id];
  pruneGroups();
  saveGroups();
  refreshChrome();
}

// ───────────────────────── chrome: menus, pills, overflow, sidebar ──────────

const ctxMenu = document.createElement("div");
ctxMenu.className = "menu ctx";
document.body.appendChild(ctxMenu);

function closeMenus(except?: HTMLElement) {
  for (const m of [restoreMenu, overflowMenu, hiddenMenu, ctxMenu]) {
    if (m !== except) m.classList.remove("open");
  }
}

function settingsOpen(): boolean {
  return app.classList.contains("settings-on");
}

const settingsSearch = document.getElementById("settings-search") as HTMLInputElement;

// Live filter: a row stays visible when the query matches its title,
// description, section heading, or its group's name; a section heading
// hides when every row under it is hidden, and a group heading when every
// section under it is. A group tab dims when its group has nothing left,
// so the map above the list agrees with what is below it. The About block
// only matches on its own text.
function filterSettings() {
  const q = settingsSearch.value.trim().toLowerCase();
  const searching = !!q;
  const hits = new Map<string, number>();
  for (const pane of Array.from(settingsList.querySelectorAll<HTMLElement>(".settings-pane"))) {
    const name = pane.dataset.pane ?? "";
    let paneHits = 0;
    let section = "";
    let sectionEl: HTMLElement | null = null;
    let sectionHit = false;
    const closeSection = () => {
      if (sectionEl) sectionEl.hidden = !sectionHit;
    };
    for (const el of Array.from(pane.children) as HTMLElement[]) {
      if (el.classList.contains("settings-pane-title") || el.classList.contains("settings-pane-sub")) continue;
      if (el.classList.contains("settings-section-title")) {
        closeSection();
        section = (el.textContent ?? "").toLowerCase();
        sectionEl = el;
        sectionHit = false;
        continue;
      }
      const rows = el.classList.contains("settings-card") ? (Array.from(el.children) as HTMLElement[]) : [el];
      let cardHit = false;
      for (const row of rows) {
        // The whole description, not just the sentence on show.
        const text = [row.dataset.search ?? "", row.textContent ?? "", section, name].join(" ").toLowerCase();
        const hit = !q || text.includes(q);
        row.hidden = !hit;
        if (hit) {
          cardHit = true;
          paneHits++;
        }
      }
      if (el !== rows[0]) el.hidden = !cardHit;
      if (cardHit) sectionHit = true;
    }
    closeSection();
    hits.set(name, paneHits);
    pane.hidden = searching ? paneHits === 0 : name !== settingsPane;
  }
  // The sidebar in step: the page on show, and while searching how many
  // matches each page has, dimmed where it has none.
  const tabbar = document.getElementById("settings-tabs");
  if (tabbar) {
    for (const tab of Array.from(tabbar.children) as HTMLElement[]) {
      const name = tab.dataset.pane ?? "";
      const n = hits.get(name) ?? 0;
      tab.classList.toggle("active", !searching && name === settingsPane);
      tab.classList.toggle("dim", searching && n === 0);
      const count = tab.querySelector(".settings-tab-count");
      if (count) count.textContent = searching && n ? String(n) : "";
    }
  }
}

settingsSearch.addEventListener("input", filterSettings);
settingsSearch.addEventListener("keydown", (e) => {
  // Esc clears the query first; only an empty box lets the global
  // handler close the settings page.
  if (e.key === "Escape" && settingsSearch.value) {
    e.stopPropagation();
    settingsSearch.value = "";
    filterSettings();
  }
});

/// The badge in the tab bar, while remote control is on.
///
/// Polled rather than pushed. The thing it reports - somebody is
/// connected - happens in the server's own threads, and a notification
/// channel from there into the window would be a second mechanism
/// carrying one integer. Every five seconds is soon enough for a person
/// to notice, and nothing is asked at all while the feature is off.
let remoteBadgeTimer = 0;

/// Set by the settings page while it is built, so the one poll feeds
/// both the badge and the list of who is connected. A stale listener
/// from a previous build writes into detached nodes and harms nothing.
let onRemoteStatus: ((st: RemoteStatusLive) => void) | null = null;

/// The pairing poll runs only while its settings row is on screen and
/// pairing is on: a waiting device needs answering within seconds, but
/// nothing waits when the page is closed. Cleared before each rebuild so
/// two never run at once.
let pairingPollTimer = 0;

async function refreshRemoteBadge() {
  const el = document.getElementById("remote-badge");
  if (!el) return;
  if (!remoteOn(config)) {
    el.hidden = true;
    onRemoteStatus?.({});
    return;
  }
  const st = await invoke<RemoteStatusLive>("remote_status").catch(() => ({}) as RemoteStatusLive);
  onRemoteStatus?.(st);
  const badge = remoteBadge(config, st);
  if (!badge) {
    el.hidden = true;
    return;
  }
  el.hidden = false;
  el.textContent = badge.text;
  el.title = badge.title;
  el.className = badge.level;
}

/// Start or stop the polling to match the setting, and redraw at once so
/// turning it on or off is answered by the window immediately rather
/// than at the next tick.
function watchRemote() {
  window.clearInterval(remoteBadgeTimer);
  remoteBadgeTimer = 0;
  void refreshRemoteBadge();
  if (remoteOn(config)) {
    remoteBadgeTimer = window.setInterval(() => void refreshRemoteBadge(), 5000);
  }
}

function openSettings(jumpTo?: string) {
  app.classList.remove("task-on");
  buildSettingsPage();
  app.classList.add("settings-on");
  settingsSearch.focus();
  settingsSearch.select();
  if (!jumpTo) return;
  // After the focus, not before: focusing the search box scrolls the
  // page back to the top, which would undo this. And waited for: some
  // sections (Updates) are added after an async call, so the heading may
  // not exist yet the moment the page opens.
  whenPresent(
    () => (settingsOpen() ? document.getElementById(sectionAnchor(jumpTo)) : null),
    (at) => {
      const pane = at.closest<HTMLElement>(".settings-pane");
      if (pane?.dataset.pane) showSettingsPane(pane.dataset.pane);
      // A section that is its page's only one has no heading on show:
      // land on the page's title instead.
      const target = at.classList.contains("settings-section-same") && pane ? (pane.querySelector<HTMLElement>(".settings-pane-title") ?? at) : at;
      target.scrollIntoView({ block: "start" });
      target.classList.add("settings-section-found");
      window.setTimeout(() => target.classList.remove("settings-section-found"), 1400);
    },
    (fn, ms) => void window.setTimeout(fn, ms)
  );
}

function closeSettings() {
  if (!settingsOpen()) return;
  app.classList.remove("settings-on");
  // The pairing poll exists to answer devices while its row is on screen;
  // with the page closed there is nothing to answer into, so it stops
  // until the page is built again.
  if (pairingPollTimer) {
    window.clearInterval(pairingPollTimer);
    pairingPollTimer = 0;
  }
  const tab = activeId !== null ? tabs.get(activeId) : undefined;
  if (tab) {
    fitTab(tab);
    tab.term.focus();
  }
}

// ── history page: durable transcripts of past sessions ─────────────────

interface HistoryEntry {
  stem: string;
  id: number;
  created_ms: number;
  ended_ms: number | null;
  cwd: string;
  shell: string;
  bytes: number;
}

// The same cleanup the daemon applies to a resurrection replay, because
// it is the same job: recorded output can contain a TUI's mode enables
// and - if the program was killed rather than exited - none of the
// disables. Kept in step with mux.rs by tests/modereset.mjs, which exists
// because this is a copy of that constant, and copies drift: it sat three
// sequences behind for as long as those three existed.
const VIEWER_MODE_RESET =
  "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\x1b[?1006l\x1b[?2004l\x1b[?1l\x1b[?1049l\x1b[?47l\x1b[?1004l\x1b[?9001l\x1b[?25h\x1b[?7h\x1b[?6l\x1b[r\x1b[0m\r\n";

function stripAnsiText(s: string): string {
  return s
    .replace(/\u001b\][^\u0007\u001b]*(\u0007|\u001b\\)/g, "")
    .replace(/\u001b\[[0-9;?]*[A-Za-z]/g, "")
    .replace(/\u001b[=>]/g, "");
}

function fmtStamp(ms: number): string {
  return new Date(ms).toLocaleString([], {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}


function historyOpen(): boolean {
  return app.classList.contains("history-on");
}

function openHistory() {
  logUi("history.open");
  app.classList.remove("settings-on");
  app.classList.remove("task-on");
  app.classList.add("history-on");
  void buildHistoryPage();
  // The search box takes focus, as the settings page's does. Without
  // this the terminal kept it, and the first thing typed on a page that
  // is about searching went into the shell - found by a scene, and
  // exactly the kind of thing a person shrugs at and retypes.
  const box = document.getElementById("history-search") as HTMLInputElement | null;
  box?.focus();
  box?.select();
}

function closeHistory() {
  if (!historyOpen()) return;
  // A transcript is read inside the history page, so leaving the page
  // leaves the transcript. Without this the viewer stays open over the
  // terminal with nothing behind it. Escape still closes them one at a
  // time, because that branch takes the viewer before it takes the page.
  closeViewer();
  app.classList.remove("history-on");
  const tab = activeId !== null ? tabs.get(activeId) : undefined;
  if (tab) {
    fitTab(tab);
    tab.term.focus();
  }
}

// ── agent tasks: "New agent task", and what a session changed ──────────
//
// A page like History's: a task is a branch in its own worktree beside the
// repo (core git.rs), started with an agent and a prompt, so two agents
// never edit one folder. Review reads what it changed; commits, merges and
// pull requests stay with git, the editor or the agent.

type TaskView = { kind: "new"; from?: number } | { kind: "review"; id: number };
let taskView: TaskView | null = null;

interface StartedTask {
  repo: string;
  path: string;
  branch: string;
  base: string;
  command: string;
  copied: string[];
}

function taskOpen(): boolean {
  return app.classList.contains("task-on");
}

function openTaskPage(view: TaskView) {
  logUi("task.open", { kind: view.kind });
  closeMenus();
  closeSettings();
  closeHistory();
  taskView = view;
  app.classList.add("task-on");
  void buildTaskPage();
}

function closeTaskPage() {
  if (!taskOpen()) return;
  app.classList.remove("task-on");
  taskView = null;
  const tab = activeId !== null ? tabs.get(activeId) : undefined;
  if (tab) {
    fitTab(tab);
    tab.term.focus();
  }
}

function taskEl<K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text) e.textContent = text;
  return e;
}

async function buildTaskPage() {
  const body = document.getElementById("task-body")!;
  const title = document.getElementById("task-title")!;
  body.innerHTML = "";
  const v = taskView;
  if (!v) return;
  if (v.kind === "new") {
    title.textContent = "New agent task";
    await buildNewTask(body, v.from);
  } else {
    title.textContent = `Changes in ${titleOf(v.id)}`;
    await buildReview(body, v.id);
  }
}

async function buildNewTask(body: HTMLElement, from?: number) {
  const startId = from ?? activeId ?? undefined;
  const cwd = startId !== undefined ? lastInfo.get(startId)?.cwd ?? "" : "";
  const here = cwd ? await invoke<RepoInfo | null>("git_info", { cwd }).catch(() => null) : null;
  if (taskView?.kind !== "new") return;

  body.appendChild(taskEl("div", "task-sub", "A branch of its own in a new worktree beside the repo, so agents working at once never touch each other's files."));
  const form = taskEl("div", "task-form");
  const field = <T extends HTMLElement>(label: string, input: T, hint?: string, top = false): T => {
    const l = taskEl("label", top ? "task-top" : "", label);
    input.id = `task-${label.toLowerCase().replace(/[^a-z]+/g, "-")}`;
    l.htmlFor = input.id;
    form.append(l, input);
    if (hint) form.appendChild(taskEl("div", "task-hint", hint));
    return input;
  };
  const text = (value = "", placeholder = "") => {
    const i = taskEl("input");
    i.type = "text";
    i.value = value;
    i.placeholder = placeholder;
    i.spellcheck = false;
    return i;
  };
  const repo = field("Repository", text(here?.main ?? "", "A folder in a git repository"));
  const repoHint = taskEl("div", "task-hint");
  form.appendChild(repoHint);
  const name = field("Task name", text("", "fix-login-redirect"));
  const agent = field("Agent", taskEl("select"));
  for (const [v, label] of TASK_AGENTS) {
    const o = taskEl("option", "", label);
    o.value = v;
    agent.appendChild(o);
  }
  agent.value = lsGet("gterm-task-agent") ?? "claude";
  const prompt = field("Prompt", taskEl("textarea"), undefined, true);
  prompt.placeholder = "What should the agent do?";
  prompt.spellcheck = true;
  const base = field("Start from", text("", here?.branch && here.branch !== "detached" ? here.branch : "the current branch"));
  const setup = field("Setup command", text(here ? setupFor(config, here.main) : "", "npm install"), "Runs in the new worktree first. Remembered for this repository.");
  const envWrap = taskEl("label", "task-check");
  const env = taskEl("input");
  env.type = "checkbox";
  env.checked = lsGet("gterm-task-env") !== "0";
  envWrap.append(env, document.createTextNode("Copy the repository's .env files into it (git leaves them out)"));
  form.append(taskEl("span"), envWrap);
  body.appendChild(form);

  // What the folder typed is: its repo and branch, and its remembered
  // setup command, asked again whenever it changes.
  let known: RepoInfo | null = here;
  let knownFor = repo.value.trim();
  /// The typed folder's repo, asked again only when the folder changed.
  const resolve = async () => {
    const dir = repo.value.trim();
    if (dir === knownFor) return known;
    const i = dir ? await invoke<RepoInfo | null>("git_info", { cwd: dir }).catch(() => null) : null;
    known = i;
    knownFor = dir;
    describe(i);
    if (i && !setup.value.trim()) setup.value = setupFor(config, i.main);
    if (i) base.placeholder = i.branch !== "detached" ? i.branch : "the current commit";
    return i;
  };
  const describe = (i: RepoInfo | null) => {
    repoHint.textContent = i ? `${i.repo} · on ${i.branch}${i.changed ? ` · ${i.changed} file${i.changed === 1 ? "" : "s"} changed here (not carried into the task)` : ""}` : repo.value.trim() ? "Not a git repository" : "";
    repoHint.classList.toggle("task-error", !i && !!repo.value.trim());
  };
  describe(here);
  repo.addEventListener("change", () => void resolve());

  const actions = taskEl("div", "task-actions");
  const go = taskEl("button", "task-go", "Start task");
  const err = taskEl("span", "task-error");
  actions.append(go, err);
  body.appendChild(actions);

  const start = async () => {
    if (go.disabled) return;
    err.textContent = "";
    const known = await resolve();
    if (!known) {
      err.textContent = repo.value.trim() ? "That folder is not in a git repository." : "Choose a folder in a git repository.";
      repo.focus();
      return;
    }
    if (!name.value.trim()) {
      err.textContent = "Give the task a name.";
      name.focus();
      return;
    }
    go.disabled = true;
    go.textContent = "Starting…";
    try {
      const started = await invoke<StartedTask>("task_start", {
        request: {
          dir: known.root,
          name: name.value,
          base: base.value.trim() || null,
          agent: agent.value,
          prompt: prompt.value,
          setup: setup.value.trim() || null,
          shell: config.default_shell ?? "auto",
          copy_env: env.checked,
        },
      });
      logUi("task.start", { agent: agent.value, branch: started.branch, copied: started.copied.length, setup: !!setup.value.trim() });
      rememberSetup(config, started.repo, setup.value);
      saveConfig();
      lsSet("gterm-task-agent", agent.value);
      lsSet("gterm-task-env", env.checked ? "1" : "0");
      closeTaskPage();
      await createTab(undefined, undefined, started.path, name.value.trim(), undefined, undefined, started.command || undefined);
    } catch (e) {
      err.textContent = String(e);
      go.disabled = false;
      go.textContent = "Start task";
    }
  };
  go.addEventListener("click", () => void start());
  // Ctrl+Enter starts it from anywhere in the form, the prompt included.
  form.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && (e.ctrlKey || (e.target as HTMLElement).tagName === "INPUT")) {
      e.preventDefault();
      void start();
    }
  });
  (repo.value ? name : repo).focus();
}

async function buildReview(body: HTMLElement, id: number) {
  const cwd = lastInfo.get(id)?.cwd ?? "";
  const info = cwd ? await invoke<RepoInfo | null>("git_info", { cwd }).catch(() => null) : null;
  if (taskView?.kind !== "review" || taskView.id !== id) return;
  if (!info) {
    body.appendChild(taskEl("div", "task-sub", cwd ? `${cwd} is not in a git repository.` : "This session has not said which folder it is in."));
    return;
  }
  const task = isTask(info);
  body.appendChild(taskEl("div", "task-sub", `${info.repo} · ${info.branch}${info.base ? ` · changes since it left ${info.base}, committed or not` : " · changes not yet committed"}`));
  const changes = await invoke<Change[]>("git_changes", { dir: info.root }).catch((e) => String(e));
  if (typeof changes === "string") {
    body.appendChild(taskEl("div", "task-error", changes));
    return;
  }
  if (!changes.length) {
    // For a task, once merged, its work is its base's: say so, rather than
    // a "nothing" that reads as the work having gone.
    body.appendChild(taskEl("div", "task-sub", task ? `Everything here is in ${info.base ?? "its base"}: nothing left to review.` : "Nothing has changed."));
  } else {
    const list = taskEl("div", "task-changes");
    const full = (p: string) => `${info.root}\\${p.replace(/\//g, "\\")}`;
    for (const c of changes) {
      const row = taskEl("div", "task-change");
      const word = statusWord(c.status);
      row.append(taskEl("span", `task-status ${word.replace(/\s+/g, "-")}`, word), taskEl("span", "task-path", c.path), taskEl("span", "task-count", lineCounts(c)));
      row.title = "Show the diff";
      if (c.status !== "D") {
        const open = taskEl("button", "set-btn", "Open");
        open.title = "Open in your editor (Settings > Editor)";
        open.addEventListener("click", (e) => {
          e.stopPropagation();
          void openAtLine(full(c.path), 1);
        });
        row.appendChild(open);
      }
      let shown: HTMLElement | null = null;
      row.addEventListener("click", async () => {
        if (shown) {
          shown.remove();
          shown = null;
          row.classList.remove("open");
          return;
        }
        row.classList.add("open");
        const pre = taskEl("pre", "task-diff");
        shown = pre;
        row.after(pre);
        const text = await invoke<string>("git_diff", { dir: info.root, file: c.path }).catch((e) => `error: ${String(e)}`);
        for (const l of diffLines(text)) pre.appendChild(taskEl("div", l.kind, l.text || " "));
      });
      list.appendChild(row);
    }
    body.appendChild(list);
  }
  if (task) buildFinish(body, info);
}

/// Finishing a task: end its sessions, remove its worktree and branch.
/// Asked first, and asked plainly when work would be lost.
function buildFinish(body: HTMLElement, info: RepoInfo) {
  const box = taskEl("div", "task-finish");
  const p = taskEl("p", "", "Done with it? Finishing ends its sessions and removes the worktree and its branch.");
  const actions = taskEl("div", "task-actions");
  const go = taskEl("button", "set-btn", "Finish task…");
  const err = taskEl("span", "task-error");
  actions.append(go, err);
  box.append(p, actions);
  body.appendChild(box);
  let armed: Leftovers | null = null;
  go.addEventListener("click", async () => {
    err.textContent = "";
    const all = await invoke<SessionInfo[]>("list_sessions").catch(() => [] as SessionInfo[]);
    const ids = sessionsIn(info.root, all);
    if (!armed) {
      const left = await invoke<Leftovers>("task_leftovers", { path: info.root }).catch((e) => String(e));
      if (typeof left === "string") {
        err.textContent = left;
        return;
      }
      armed = left;
      const warn = finishWarning(left);
      const n = ids.length;
      p.textContent = `${warn || `Nothing is lost: everything is committed and in ${left.base ?? "its base"}.`} This ends ${n} session${n === 1 ? "" : "s"} and removes ${info.root} and the branch ${info.branch}.`;
      box.classList.toggle("warn", !!warn);
      go.className = warn ? "task-go danger" : "task-go";
      go.textContent = warn ? "Delete the work and finish" : "Finish task";
      const cancel = taskEl("button", "set-btn", "Cancel");
      cancel.addEventListener("click", () => void buildTaskPage());
      go.after(cancel);
      return;
    }
    go.disabled = true;
    go.textContent = "Finishing…";
    const force = !!finishWarning(armed);
    logUi("task.finish", { sessions: ids.length, force });
    for (const sid of ids) removeTab(sid, false);
    try {
      await invoke("task_finish", { path: info.root, sessions: ids, force });
    } catch (e) {
      err.textContent = String(e);
      go.disabled = false;
      go.textContent = "Try again";
      return;
    }
    for (const sid of ids) {
      hidden.delete(sid);
      delete groupState.assign[sid];
      gitInfos.delete(sid);
    }
    saveHidden();
    pruneGroups();
    saveGroups();
    refreshChrome();
    closeTaskPage();
  });
}

/// The lines a search landed on, under the row they belong to.
///
/// One function for the open tabs and the ended sessions, because the
/// two halves of the page were rendering hits with two copies of this
/// and the copies had already started to differ in what "and more"
/// told people to do. The match is highlighted from text nodes, never
/// from markup: a transcript is whatever a program printed.
function renderHits(
  found: ReturnType<typeof findHits>,
  needle: string,
  onHit: (h: (typeof found)[0]) => void,
  moreText: string
): HTMLElement {
  const block = document.createElement("div");
  block.className = "hist-hits";
  for (const h of found) {
    const line = document.createElement("div");
    line.className = "hist-hit";
    const no = document.createElement("span");
    no.className = "hist-hit-line";
    no.textContent = String(h.line + 1);
    const txt = document.createElement("span");
    txt.className = "hist-hit-text";
    const shownText = excerpt(h, needle.length);
    const idx = shownText.toLowerCase().indexOf(needle);
    if (idx >= 0) {
      txt.append(
        shownText.slice(0, idx),
        Object.assign(document.createElement("mark"), { textContent: shownText.slice(idx, idx + needle.length) }),
        shownText.slice(idx + needle.length)
      );
    } else {
      txt.textContent = shownText;
    }
    line.append(no, txt);
    line.addEventListener("click", (e) => {
      e.stopPropagation();
      onHit(h);
    });
    block.appendChild(line);
  }
  if (found.length >= MAX_HITS_PER_SESSION) {
    const more = document.createElement("div");
    more.className = "hist-hit hist-hit-more";
    more.textContent = moreText;
    block.appendChild(more);
  }
  return block;
}

async function buildHistoryPage(filter?: string) {
  const list = document.getElementById("history-list")!;
  list.innerHTML = "";
  let entries: HistoryEntry[] = [];
  try {
    entries = await invoke<HistoryEntry[]>("history_list");
  } catch (err) {
    console.error("history_list failed:", err);
  }
  const needle = filter?.trim().toLowerCase();
  let openHits = 0;
  // The tabs that are open right now, first. History search found
  // transcripts of *ended* sessions; the tab you are in, with the error
  // from ten minutes ago, was not searchable except by Ctrl+F in that
  // one tab. Its scrollback is a buffer the window already holds, so
  // asking it is a loop over the tabs and no round trip at all.
  if (needle) {
    const openHead = document.createElement("div");
    openHead.className = "hist-section";
    openHead.textContent = "Open now";
    let anyOpen = false;
    for (const [tabId, tab] of tabs) {
      const buf = tab.term.buffer.active;
      const lines: string[] = [];
      for (let i = 0; i < buf.length; i++) lines.push(buf.getLine(i)?.translateToString(true) ?? "");
      const found = findHits(lines.join("\n"), needle);
      if (!found.length) continue;
      if (!anyOpen) {
        list.appendChild(openHead);
        anyOpen = true;
      }
      openHits++;
      const row = document.createElement("div");
      row.className = "hist-row hist-row-open";
      const name = document.createElement("span");
      name.className = "hist-cwd";
      name.textContent = titleOf(tabId);
      const live = document.createElement("span");
      live.className = "hist-live";
      live.textContent = "● open";
      row.append(name, live);
      row.addEventListener("click", () => {
        closeHistory();
        setActive(tabId);
      });
      list.appendChild(row);
      // Straight to the line: the tab is live, so it can be scrolled to
      // rather than searched again.
      list.appendChild(
        renderHits(
          found,
          needle,
          (h) => {
            closeHistory();
            setActive(tabId);
            tab.term.scrollToLine(h.line);
          },
          "and more — switch to it and use Ctrl+Shift+F"
        )
      );
    }
    if (anyOpen) {
      const endedHead = document.createElement("div");
      endedHead.className = "hist-section";
      endedHead.textContent = "Ended";
      list.appendChild(endedHead);
    }
  }
  const shown: HistoryEntry[] = [];
  // Where in each transcript the search landed. A match used to return
  // a session and nothing more, and the session was a wall of output
  // somebody then searched again by eye - "what was that command last
  // Tuesday" is answered by the line, not by the day.
  const hits = new Map<string, ReturnType<typeof findHits>>();
  for (const en of entries) {
    if (needle) {
      let match = `${en.cwd} ${en.shell}`.toLowerCase().includes(needle);
      try {
        const text = stripAnsiText(await invoke<string>("history_read", { stem: en.stem }));
        const found = findHits(text, needle);
        if (found.length) {
          hits.set(en.stem, found);
          match = true;
        }
      } catch {
        // Unreadable transcript: the cwd/shell match, if any, stands.
      }
      if (!match) continue;
    }
    shown.push(en);
  }
  if (!shown.length) {
    const empty = document.createElement("div");
    empty.className = "hist-empty";
    empty.textContent = needle
      ? "No transcripts match that search."
      : (config.history_days ?? 14) === 0
        ? "History recording is disabled (Settings → Sessions → Keep history)."
        : "No transcripts yet — history builds up as sessions run.";
    list.appendChild(empty);
    return;
  }
  for (const en of shown) {
    const row = document.createElement("div");
    row.className = "hist-row";
    const when = document.createElement("span");
    when.className = "hist-when";
    when.textContent = en.ended_ms
      ? `${fmtStamp(en.created_ms)} → ${fmtStamp(en.ended_ms)}`
      : fmtStamp(en.created_ms);
    const cwd = document.createElement("span");
    cwd.className = "hist-cwd";
    cwd.textContent = en.cwd;
    cwd.title = en.cwd;
    const shell = document.createElement("span");
    shell.className = "hist-shell";
    shell.textContent = en.shell;
    const size = document.createElement("span");
    size.className = "hist-size";
    size.textContent = fmtSize(en.bytes);
    row.append(when, cwd, shell, size);
    if (!en.ended_ms) {
      const live = document.createElement("span");
      live.className = "hist-live";
      live.textContent = "● live";
      row.appendChild(live);
    }
    row.addEventListener("click", () => void openTranscript(en));
    list.appendChild(row);
    // The lines that matched, under the row they belong to. Clicking one
    // opens the transcript with the search already primed, so the viewer
    // lands on it rather than at the top of ten thousand lines.
    const found = hits.get(en.stem);
    if (found && needle) {
      list.appendChild(
        renderHits(found, needle, () => void openTranscript(en, needle), "and more — open it and use find")
      );
    }
  }
  // What the search found, for the scene that drives it and for anybody
  // asking why a search came back empty. Counts only - the query is
  // whatever somebody typed and does not belong in a log.
  if (needle) logUi("history.search", { open: openHits, ended: hits.size });
}

let viewerTerm: Terminal | null = null;
let viewerFit: FitAddon | null = null;
/// The transcript on screen, raw, so an export is of what was recorded
/// and not of what the viewer happened to keep in its scrollback.
let viewerRaw: { entry: HistoryEntry; data: string } | null = null;

/// Save the open transcript as a file.
///
/// Text for a bug report or a chat; HTML when the colours are the
/// point. The dialog picks the place, the Rust side does the write, and
/// the result is said in the viewer bar rather than assumed - a save
/// that silently did nothing is the same as one that was never offered.
async function exportTranscript(kind: "txt" | "html") {
  if (!viewerRaw) return;
  const { entry, data } = viewerRaw;
  const file = await saveDialog({
    defaultPath: exportFilename(entry.created_ms, entry.shell, kind),
    filters: [kind === "txt" ? { name: "Text", extensions: ["txt"] } : { name: "HTML", extensions: ["html"] }],
  }).catch(() => null);
  if (!file) return;
  const title = `${fmtStamp(entry.created_ms)} · ${entry.shell} · ${entry.cwd}`;
  const contents = kind === "txt" ? transcriptToText(data) : transcriptToHtml(data, title);
  const say = document.getElementById("history-viewer-title")!;
  try {
    await invoke("write_export", { path: file, contents });
    const was = say.textContent;
    say.textContent = `Saved to ${file}`;
    window.setTimeout(() => (say.textContent = was), 3000);
    logUi("history.export", { kind, bytes: contents.length });
  } catch (e) {
    say.textContent = `Could not save: ${String(e)}`;
    logUi("error", { message: `export: ${String(e)}` });
  }
}

async function openTranscript(en: HistoryEntry, primed?: string) {
  let data: string;
  try {
    data = await invoke<string>("history_read", { stem: en.stem });
  } catch (err) {
    console.error("history_read failed:", err);
    return;
  }
  const viewer = document.getElementById("history-viewer")!;
  viewerRaw = { entry: en, data };
  document.getElementById("history-viewer-title")!.textContent =
    `${fmtStamp(en.created_ms)} · ${en.shell} · ${en.cwd}`;
  viewer.classList.add("open");
  closeTranscriptTerm();
  const term = new Terminal({
    fontFamily: effFont(),
    fontSize: effFontSize(),
    lineHeight: effLineHeight(),
    scrollback: 200000,
    theme: effXtermTheme(),
    allowTransparency: true,
    minimumContrastRatio: 4.5,
    disableStdin: true,
    allowProposedApi: true,
  });
  viewerTerm = term;
  viewerFit = new FitAddon();
  term.loadAddon(viewerFit);
  // A find of its own, so a transcript opened from a search hit lands
  // on the hit rather than at the top of ten thousand lines.
  const viewerSearch = new SearchAddon();
  term.loadAddon(viewerSearch);
  term.open(document.getElementById("history-term")!);
  viewerFit.fit();
  term.write(data + VIEWER_MODE_RESET, () => {
    if (!primed) return;
    // After the write has landed: searching a buffer that is still being
    // parsed finds whatever happened to be there at the time.
    viewerSearch.findNext(primed, {
      caseSensitive: false,
      decorations: findOptions().decorations,
    });
  });
}

function closeTranscriptTerm() {
  viewerTerm?.dispose();
  viewerTerm = null;
  viewerRaw = null;
  viewerFit = null;
  document.getElementById("history-term")!.innerHTML = "";
}

function closeViewer() {
  document.getElementById("history-viewer")!.classList.remove("open");
  closeTranscriptTerm();
}

/// `keys` is the shortcut that does the same thing, shown in its own
/// column. A menu is where people find out a key exists - the settings
/// list is where they go once they already suspect it.
type CtxItem =
  | { label: string; action: () => void; color?: string; confirm?: boolean; keys?: string }
  /// A line that is not a choice: it explains why the choice somebody
  /// came for is not on the list. Nothing happens when it is clicked,
  /// and it is the only kind of row here that does nothing on purpose.
  | { note: string }
  | "sep";
function showContextMenu(x: number, y: number, items: CtxItem[]) {
  ctxMenu.innerHTML = "";
  for (const it of items) {
    if (it === "sep") {
      const s = document.createElement("div");
      s.className = "menu-sep";
      ctxMenu.appendChild(s);
      continue;
    }
    if ("note" in it) {
      const n = document.createElement("div");
      n.className = "menu-note";
      n.textContent = it.note;
      ctxMenu.appendChild(n);
      continue;
    }
    let row: HTMLElement;
    if (it.confirm) {
      // Destructive items arm on first click and run on the second.
      row = document.createElement("div");
      row.className = "menu-row";
      const span = document.createElement("span");
      span.className = "menu-label";
      span.textContent = it.label;
      row.appendChild(span);
      let pressedConfirm = false;
      let travelConfirm = Number.NaN;
      row.addEventListener("mousedown", (e) => {
        if (e.button !== 0) return;
        pressedConfirm = true;
        travelConfirm = pressTravel(row, e);
      });
      row.addEventListener("click", () => {
        const ok = menuClickCounts(row, pressedConfirm, travelConfirm);
        pressedConfirm = false;
        travelConfirm = Number.NaN;
        if (!ok) return;
        if (row.classList.contains("armed")) {
          closeMenus();
          it.action();
        } else {
          row.classList.add("armed");
          span.textContent = `${it.label} — sure?`;
          window.setTimeout(() => {
            row.classList.remove("armed");
            span.textContent = it.label;
          }, 2000);
        }
      });
    } else {
      row = menuRow(it.label, it.action);
    }
    if (it.keys) {
      const k = document.createElement("span");
      k.className = "menu-keys";
      k.textContent = it.keys;
      row.appendChild(k);
    }
    if (it.color) {
      const dot = document.createElement("span");
      dot.className = "menu-dot";
      dot.style.background = it.color;
      row.prepend(dot);
    }
    ctxMenu.appendChild(row);
  }
  closeMenus(ctxMenu);
  ctxMenu.classList.add("open");
  armMenu(ctxMenu, x, y);
  placeFloating(ctxMenu, x, y);
  logUi("menu.open", {
    x,
    y,
    items: items.filter((i) => i !== "sep").length,
    first: items.find((i) => i !== "sep") ? (items.find((i) => i !== "sep") as { label: string }).label : null,
    // Where each row actually landed, in client coordinates.
    //
    // The visual suite clicks menu items by memorised coordinate -
    // "rows are 28px apart and a separator adds 8" - and adding one item
    // above the one a scene aims at moves it silently. That is not
    // hypothetical: "Reopen elevated…" went in above "Clipboard history…"
    // and the clipboard-history scene started opening an elevated window
    // instead, then clicking into it, and reported that the clipboard
    // viewer had not appeared.
    //
    // A menu that says where its rows are costs one line per row here and
    // removes the whole class of failure there. Labels that carry a
    // clipboard preview are reduced to the item they are: this file's
    // first rule is that the log never holds what was copied.
    // Notes as well as rows. A note is not a choice and not a .menu-row,
    // so a log of the rows alone said nothing about it - and the scene
    // reading that log reported a menu that had explained nothing when
    // the explanation was on screen. What the log is for is what the
    // menu showed, which includes the lines that are not choices.
    rows: Array.from(ctxMenu.querySelectorAll<HTMLElement>(".menu-row, .menu-note")).map((r) => {
      const b = r.getBoundingClientRect();
      // The label, not the row's whole text. Rows carry their shortcut
      // in a second span now, and reading textContent glued the two
      // together into "CopyCtrl+Shift+C" - which a scene looking for
      // "Copy" does not find, and which read as the selection having
      // failed when it had not.
      const text = (r.querySelector(".menu-label")?.textContent || r.textContent || "").trim();
      return {
        label: text.startsWith("Paste: ") ? "Paste: …" : text,
        note: r.classList.contains("menu-note"),
        x: Math.round(b.left + b.width / 2),
        y: Math.round(b.top + b.height / 2),
      };
    }),
  });
}

/// Position a floating element at a point, kept wholly inside the window.
/// Flips above the point when there is more room there, and clamps on
/// both axes so nothing can end up off-screen and unreachable.
function placeFloating(el: HTMLElement, x: number, y: number) {
  const margin = 8;
  const w = el.offsetWidth;
  const h = el.offsetHeight;
  const roomBelow = window.innerHeight - y;
  const top =
    h + margin > roomBelow && y > roomBelow
      ? Math.max(margin, y - h) // flip above the anchor point
      : Math.min(y, window.innerHeight - h - margin);
  el.style.left = `${Math.max(margin, Math.min(x, window.innerWidth - w - margin))}px`;
  el.style.top = `${Math.max(margin, top)}px`;
}

/// Rename wherever the tab is actually visible: the sidebar row when the
/// sidebar is on (the tab bar is display:none there — editing its hidden
/// label looks like nothing happened), the tab button otherwise.
function renameTabAnywhere(id: number) {
  if (app.classList.contains("sidebar-on")) {
    const el = sidebarList.querySelector<HTMLElement>(
      `.side-row[data-id="${id}"] .side-label`
    );
    if (el) {
      renameSession(id, el);
      return;
    }
  }
  renameTab(id);
}

function showTabContextMenu(x: number, y: number, id: number) {
  const current = groupState.assign[id];
  const items: CtxItem[] = [{ label: "Rename tab", action: () => renameTabAnywhere(id) }];
  // Which process tree is this tab? The shell's PID is the root of it, so
  // whatever is running inside (a `claude`, say) is a descendant of this
  // number — the way to tell two identical processes apart in Task Manager
  // by the tab they belong to. Clicking copies it, for a taskkill/Get-Process.
  const info = lastInfo.get(id);
  if (info?.pid) {
    const progs = (info.running ?? []).filter((n) => !SHELLS.test(n));
    const what = progs.length ? ` · ${progs.join(", ")}` : "";
    items.unshift(
      {
        label: `Shell PID ${info.pid}${what} — copy`,
        action: () => void clipWrite(String(info.pid)),
      },
      "sep"
    );
  }
  items.push({ label: "Suggest title…", action: () => suggestTitles(id) });
  // Its repo: what it changed, and for a task, finishing it (on the
  // review page, where what would be lost is shown before it is).
  const repo = gitOn() ? gitInfos.get(id)?.info : null;
  if (repo) {
    items.push("sep", { label: isTask(repo) ? "Review and finish task…" : "Review changes…", action: () => openTaskPage({ kind: "review", id }) });
    items.push({ label: "New agent task from here…", action: () => openTaskPage({ kind: "new", from: id }) });
    items.push("sep");
  }
  // Moving a tab to another window. A drag would be the obvious gesture
  // and is not available: two webviews share no drag context, so nothing
  // dropped in one window is visible to the other.
  //
  // Listed only when there is somewhere to move it, since an option that
  // does nothing is worse than an absent one.
  for (const target of moveTargets(knownWindows, WINDOW_LABEL)) {
    items.push({
      label: `Move to ${windowName(target)}`,
      action: () => {
        logUi("session.move", { id, to: target });
        void invoke("move_session", { id, to: target }).catch((err) =>
          logUi("error", { message: `move to ${target}: ${String(err)}` })
        );
      },
    });
  }
  items.push({ label: "Set badge…", action: () => openBadgePicker(id) });
  if (customBadges[id]) {
    items.push({ label: "Reset badge to shell", action: () => clearBadge(id) });
  }
  // Splitting is about panes inside this tab; grouping is about this tab
  // among others. Separate sections so the two never read as one feature.
  if (isSplit(id)) {
    items.push("sep");
    items.push({ label: "Arrange panes… (Ctrl+Shift+A)", action: () => openArrange() });
    items.push({
      label: `Unsplit — ${leavesOf(treeOf(id)).length} separate tabs`,
      action: () => unsplitTab(id),
    });
  }
  items.push("sep");
  for (const g of groupState.groups) {
    if (g.id === current) continue;
    items.push({ label: `Add to "${g.name}"`, color: g.color, action: () => assignToGroup(id, g.id) });
  }
  items.push({
    label: "New group with tab",
    action: () => {
      const g = createGroup();
      assignToGroup(id, g.id);
    },
  });
  if (current) {
    items.push({ label: "Remove from group", action: () => removeFromGroup(id) });
  }
  items.push(
    "sep",
    {
      // Another one of these, where this one is: the same shell, in the
      // same folder, with the same name - which the tab bar then numbers,
      // the way two tabs of anything already get told apart.
      //
      // A new shell, not a copy of this one's state: a process cannot be
      // duplicated, and the folder is the part people actually mean when
      // they ask for the same tab again.
      //
      // On a split tab this duplicates the pane that has focus rather than
      // the arrangement. Copying a layout is a different feature and is
      // not what the word means anywhere else.
      //
      // Grouped with hide, close and kill rather than with renaming: those
      // are the items that act on the tab's existence, and this is the one
      // of them that adds. Read down and the consequence only grows.
      label: "Duplicate tab",
      action: () => {
        const info = lastInfo.get(id);
        void createTab(undefined, info?.shell, info?.cwd, customTitles[id]);
      },
    },
    {
      // Here rather than in the terminal's own menu, where it was.
      //
      // That menu is about the text: copy what is selected, paste,
      // reach the clipboard history. Opening a second window running as
      // administrator is not about the text, and it sat one row above
      // Clipboard history where a right-click aimed at a selection could
      // reach it. This menu is the one about the tab as a thing - what
      // it is called, whether it exists, where it goes - which is the
      // right neighbourhood for "open this again, elevated".
      label: "Reopen elevated…",
      action: () => void openElevated(id),
    },
    { label: "Hide tab", action: () => hideTab(id) },
    { label: "Close tab", action: () => closeTab(id), confirm: true },
    { label: "Kill session", action: () => killAndClose(id), confirm: true }
  );
  showContextMenu(x, y, items);
}

async function killAndClose(id: number) {
  removeTab(id, false);
  await killSession(id);
  if (tabCount() === 0) await createTab();
}

/// True while an inline rename input is open. Chrome rebuilds re-parent the
/// tab buttons, which would blur (and thus instantly commit) the input — so
/// refreshChrome() is paused for the duration.
let renameActive = false;

/// Swap an element's text for an input; commit on Enter/blur, cancel on Esc.
function inlineRename(el: HTMLElement, current: string, commit: (v: string | null) => void) {
  renameActive = true;
  const input = document.createElement("input");
  input.className = "rename-input";
  input.value = current;
  el.replaceChildren(input);
  input.focus();
  input.select();
  let done = false;
  const finish = (val: string | null) => {
    if (done) return;
    done = true;
    renameActive = false;
    commit(val);
  };
  // Clicks inside the input must not bubble into tab activation, which
  // would steal focus back to the terminal and blur-commit the rename.
  for (const ev of ["mousedown", "click", "dblclick", "contextmenu"]) {
    input.addEventListener(ev, (e) => e.stopPropagation());
  }
  input.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "Enter") finish(input.value.trim() || null);
    if (e.key === "Escape") finish(null);
  });
  input.addEventListener("blur", () => finish(input.value.trim() || null));
}

/// Rename any session (open or not) by editing a label element in place.
function renameSession(id: number, el: HTMLElement) {
  inlineRename(el, baseLabel(id).text, (v) => {
    if (v) customTitles[id] = v;
    saveCustomTitles();
    if (v) nameToDaemon(id);
    sidebarSig = "";
    const tab = tabs.get(id);
    if (tab) tab.label.textContent = tabTitleOf(id);
    refreshChrome();
  });
}

function renameTab(id: number) {
  const tab = tabs.get(id);
  if (!tab) return;
  // Edit the base name, not the "(2)" disambiguation suffix.
  const current = isSplit(id) ? tabTitleOf(id) : baseLabel(id).text;
  inlineRename(tab.label, current, (v) => renameTabTitle(id, v));
}

/// Rebuild the tab bar in order: ungrouped tabs stay put; a group's chip and
/// members sit together at the position of its first member. Collapsed
/// groups hide their members (except the active tab, which stays visible).
function layoutTabbar() {
  const frag = document.createDocumentFragment();
  const done = new Set<number>();
  for (const id of tabOrder) {
    if (done.has(id) || !tabs.has(id)) continue;
    const g = groupOf(id);
    if (g) {
      const members = tabOrder.filter((m) => tabs.has(m) && groupState.assign[m] === g.id);
      for (const m of members) done.add(m);
      frag.appendChild(makeGroupChip(g, members.length));
      for (const m of members) {
        const b = tabs.get(m)!.button;
        b.style.setProperty("--gc", g.color);
        b.classList.add("grouped");
        b.style.display = g.collapsed && m !== activeId ? "none" : "";
        frag.appendChild(b);
      }
    } else {
      done.add(id);
      const b = tabs.get(id)!.button;
      b.classList.remove("grouped");
      b.style.removeProperty("--gc");
      b.style.display = "";
      frag.appendChild(b);
    }
  }
  tabbar.replaceChildren(frag);
}

function makeGroupChip(g: TabGroup, count: number): HTMLElement {
  const chip = document.createElement("div");
  chip.className = "group-chip" + (g.collapsed ? " collapsed" : "");
  chip.dataset.gid = g.id;
  chip.style.setProperty("--gc", g.color);
  const name = document.createElement("span");
  name.textContent = g.collapsed ? `${g.name} (${count})` : g.name;
  chip.appendChild(name);
  chip.title = g.collapsed ? "Expand group" : "Collapse group";
  chip.addEventListener("click", () => {
    if (!g.collapsed && activeId !== null && groupState.assign[activeId] === g.id) {
      // Collapsing the active tab's group: move focus outside it first.
      const outside = orderedIds().find((id) => groupState.assign[id] !== g.id);
      if (outside !== undefined) setActive(outside);
    }
    g.collapsed = !g.collapsed;
    saveGroups();
    refreshChrome();
  });
  chip.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    e.stopPropagation();
    showContextMenu(e.clientX, e.clientY, groupMenuItems(g, name));
  });
  return chip;
}

/// Shared group actions (tab-bar chip and sidebar header). "Ungroup"
/// deletes the group; its tabs stay open, just ungrouped.
function groupMenuItems(g: TabGroup, nameEl: HTMLElement): CtxItem[] {
  return [
    {
      label: "Rename group",
      action: () =>
        inlineRename(nameEl, g.name, (v) => {
          if (v) g.name = v;
          saveGroups();
          refreshChrome();
        }),
    },
    {
      label: "Change color",
      color: g.color,
      action: () => {
        g.color = GROUP_COLORS[(GROUP_COLORS.indexOf(g.color) + 1) % GROUP_COLORS.length];
        saveGroups();
        refreshChrome();
      },
    },
    {
      label: "Ungroup (delete group)",
      action: () => {
        for (const k of Object.keys(groupState.assign)) {
          if (groupState.assign[k] === g.id) delete groupState.assign[k];
        }
        pruneGroups();
        saveGroups();
        refreshChrome();
      },
    },
  ];
}

/// A menu placed at the pointer must not act on the release of the very
/// gesture that opened it, nor on a press that began somewhere else.
///
/// The menu's first row lands directly under the cursor, so a mouseup
/// arriving from the click that opened it — or a press started on the
/// terminal and released over the menu — activates whatever is there.
/// From the outside that reads as "it pasted as soon as I hovered over
/// Paste", because no deliberate click on the row ever happened.
///
/// Two conditions, both required: the row must have received its own
/// press, and the menu must have been up long enough that the click
/// cannot belong to the gesture that opened it.
/// Record what the window did. Fire and forget, and never allowed to
/// throw: a log that can break the thing it is logging is worse than no
/// log. See src/uilog.ts for what may and may not be written.
/// The first bytes of a chunk, as hex. A shell's opening handshake is
/// control characters, and a log line that prints them raw says nothing.
function peek(data: string, max = 24): string {
  return [...data.slice(0, max)].map((c) => c.codePointAt(0)!.toString(16).padStart(2, "0")).join(" ");
}

function logUi(ev: string, fields: Record<string, unknown> = {}) {
  if (!shouldLog(ev, logLevel(config.ui_log))) return;
  try {
    const line = formatEvent({ ev, ...fields } as UiEvent, new Date().toISOString());
    void invoke("log_ui", { line }).catch(() => {});
  } catch {
    // A logging failure is not the user's problem.
  }
}

/// How long output can sit parsed-but-undrawn before the window says so.
///
/// A frame is 16ms and a busy repaint can miss a few; three quarters of a
/// second is not a slow frame, it is a screen that has stopped.
const RENDER_STALL_MS = 750;

const MENU_ARM_MS = 250;
/// How far from the point a menu opened at a press has to land before it
/// counts as reaching for a row. Every row of a pointer-anchored menu is
/// further than this from its corner; a press the input device emitted by
/// itself lands exactly where the menu opened.
const MENU_MIN_TRAVEL_PX = 8;

/// Record when — and, for a menu placed at the pointer, where — it opened.
/// Menus that drop from a button never sit under the cursor, so they
/// record no point and are judged on the press and the clock alone.
function armMenu(el: HTMLElement, x?: number, y?: number) {
  el.dataset.armedAt = String(performance.now());
  if (x === undefined || y === undefined) {
    delete el.dataset.anchorX;
    delete el.dataset.anchorY;
  } else {
    el.dataset.anchorX = String(x);
    el.dataset.anchorY = String(y);
  }
}

/// How far a press landed from where its menu opened. NaN when the menu
/// recorded no opening point, which is not something to hold against it.
function pressTravel(row: HTMLElement, e: MouseEvent): number {
  const menu = row.closest<HTMLElement>(".menu");
  const ax = Number(menu?.dataset.anchorX);
  const ay = Number(menu?.dataset.anchorY);
  if (!Number.isFinite(ax) || !Number.isFinite(ay)) return Number.NaN;
  return Math.hypot(e.clientX - ax, e.clientY - ay);
}

function menuClickCounts(row: HTMLElement, pressed: boolean, travel: number): boolean {
  const menu = row.closest<HTMLElement>(".menu");
  const at = Number(menu?.dataset.armedAt ?? "0");
  return activates(pressed, performance.now() - at, travel, MENU_ARM_MS, MENU_MIN_TRAVEL_PX);
}

/// A line along the bottom of a pane that goes away by itself.
///
/// Not a dialog. Whatever prompted it happened while somebody was doing
/// something else, and a thing that has to be dismissed before the work
/// continues is worse than the problem it is explaining. Click it to
/// dismiss early; otherwise it leaves on its own.
function showPaneHint(pane: HTMLElement, text: string) {
  pane.querySelector(".pane-hint")?.remove();
  const el = document.createElement("div");
  el.className = "pane-hint";
  el.textContent = text;
  const go = () => {
    el.classList.add("leaving");
    window.setTimeout(() => el.remove(), 400);
  };
  el.addEventListener("click", go);
  pane.appendChild(el);
  window.setTimeout(go, 7000);
}

function menuRow(
  label: string,
  onClick: () => void,
  onKill?: () => void
): HTMLElement {
  const row = document.createElement("div");
  row.className = "menu-row";
  const span = document.createElement("span");
  span.className = "menu-label";
  span.textContent = label;
  row.appendChild(span);
  let killBtn: HTMLElement | null = null;
  if (onKill) {
    killBtn = document.createElement("button");
    killBtn.className = "menu-kill";
    killBtn.textContent = "×";
    killBtn.title = "Kill session (click twice)";
    requireConfirm(killBtn, onKill);
    row.appendChild(killBtn);
  }
  // Only a press that began on this row, having travelled from wherever
  // the menu opened, can activate it — see menuClickCounts.
  let pressed = false;
  let travel = Number.NaN;
  row.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    pressed = true;
    travel = pressTravel(row, e);
  });
  row.addEventListener("click", (e) => {
    if (killBtn && e.target === killBtn) return;
    const menu = row.closest<HTMLElement>(".menu");
    const since = Math.round(performance.now() - Number(menu?.dataset.armedAt ?? "0"));
    const ok = menuClickCounts(row, pressed, travel);
    // Both outcomes are recorded. A refusal is the interesting one: it is
    // an activation nobody asked for, and without it in the log there is
    // nothing to distinguish "the menu did something on its own" from
    // "someone clicked and forgot".
    logUi(ok ? "menu.choose" : "menu.refuse", {
      label,
      pressedOnRow: pressed,
      sinceOpenMs: Number.isFinite(since) ? since : null,
      travelPx: Number.isFinite(travel) ? Math.round(travel) : null,
    });
    pressed = false;
    travel = Number.NaN;
    if (!ok) return;
    closeMenus();
    onClick();
  });
  return row;
}

/// Browser-style overflow: tabs shrink via CSS down to a floor; tabs that
/// still don't fit are hidden and listed under a "+N ⌄" chip. The active
/// tab is always kept visible.
const MIN_TAB_PX = 104; // tab min-width + gap
const CHIP_PX = 60;
function updateTabOverflow() {
  if (app.classList.contains("sidebar-on")) {
    overflowBtn.hidden = true;
    return;
  }
  // Collapsed group members are already display:none from layout and are
  // excluded; group chips eat into the available width.
  const buttons = [...tabbar.querySelectorAll<HTMLElement>(".tab")].filter(
    (b) => b.style.display !== "none"
  );
  const chipsW = [...tabbar.querySelectorAll<HTMLElement>(".group-chip")].reduce(
    (a, c) => a + c.offsetWidth + 4,
    0
  );
  const avail = tabbar.clientWidth - chipsW;
  let fit = Math.max(1, Math.floor(avail / MIN_TAB_PX));
  if (buttons.length <= fit) {
    overflowBtn.hidden = true;
    return;
  }
  fit = Math.max(1, Math.floor((avail - CHIP_PX) / MIN_TAB_PX));
  const shown = buttons.slice(0, fit);
  const activeBtn = buttons.find((b) => Number(b.dataset.id) === activeId);
  if (activeBtn && !shown.includes(activeBtn)) {
    shown[shown.length - 1] = activeBtn;
  }
  const overflowed: HTMLElement[] = [];
  for (const b of buttons) {
    if (shown.includes(b)) {
      b.style.display = "";
    } else {
      b.style.display = "none";
      overflowed.push(b);
    }
  }
  overflowBtn.hidden = false;
  overflowBtn.textContent = `+${overflowed.length} ⌄`;
  overflowMenu.innerHTML = "";
  for (const b of overflowed) {
    const id = Number(b.dataset.id);
    overflowMenu.appendChild(menuRow(titleOf(id), () => setActive(id)));
  }
}

function renderHiddenPills() {
  hiddenbar.innerHTML = "";
  if (app.classList.contains("sidebar-on") || hidden.size === 0) return;
  if (hidden.size > 2) {
    // Too many pills would crowd the bar — collapse into one chip.
    const chip = document.createElement("button");
    chip.className = "chip";
    chip.textContent = `◌ ${hidden.size} hidden ⌄`;
    chip.addEventListener("click", (e) => {
      e.stopPropagation();
      hiddenMenu.innerHTML = "";
      for (const id of hidden) {
        hiddenMenu.appendChild(
          menuRow(titleOf(id), () => restoreHidden(id), () => killSession(id))
        );
      }
      closeMenus(hiddenMenu);
      hiddenMenu.classList.toggle("open");
    if (hiddenMenu.classList.contains("open")) armMenu(hiddenMenu);
    });
    hiddenbar.appendChild(chip);
    return;
  }
  for (const id of hidden) {
    const pill = document.createElement("div");
    pill.className = "hidden-pill";
    const label = document.createElement("span");
    label.className = "hidden-pill-label";
    label.textContent = titleOf(id);
    label.title = "Restore hidden session";
    const kill = document.createElement("button");
    kill.className = "hidden-pill-kill";
    kill.textContent = "×";
    kill.title = "Kill session (click twice)";
    pill.append(label, kill);
    pill.addEventListener("click", (e) => {
      if (e.target === kill) return;
      restoreHidden(id);
    });
    requireConfirm(kill, () => killSession(id));
    hiddenbar.appendChild(pill);
  }
}

// ── title suggestions: local heuristics + optional AI ───────────────────

/// Last ~N meaningful lines of a terminal's buffer, as plain text.
function terminalTail(term: Terminal, maxLines = 30): string {
  const buf = term.buffer.active;
  const end = buf.baseY + buf.cursorY;
  const lines: string[] = [];
  for (let i = Math.max(0, end - 80); i <= end; i++) {
    const line = buf.getLine(i)?.translateToString(true).trimEnd();
    if (line) lines.push(line.slice(0, 200));
  }
  return lines.slice(-maxLines).join("\n");
}

function aiEnabled(): boolean {
  return !!config.ai_base_url?.trim();
}

/// Title candidates computed locally from what's on the terminal:
/// running program, last command typed, directory, shell title.
function heuristicTitles(id: number): string[] {
  const out: string[] = [];
  const push = (t: string | undefined | null) => {
    const v = t?.trim().slice(0, 40);
    if (v && !out.some((o) => o.toLowerCase() === v.toLowerCase())) out.push(v);
  };
  const info = lastInfo.get(id);
  const parts = cwdParts(id);
  const tail = parts[parts.length - 1];
  const prog = (info?.running ?? []).find((n) => !SHELLS.test(n));

  if (prog && tail) push(`${prog} · ${tail}`);
  push(prog);

  // Last command typed at a prompt (PowerShell "PS ...>" or cmd "C:\...>").
  const tab = tabs.get(id);
  if (tab) {
    const lines = terminalTail(tab.term, 30).split("\n");
    for (let i = lines.length - 1; i >= 0; i--) {
      const m = lines[i].match(/^(?:PS\s+)?[A-Za-z]:[^>]*>\s*(\S.*)$/);
      if (m && m[1] && !/^(exit|cls|clear)\b/i.test(m[1])) {
        push(m[1].split(/\s+/).slice(0, 3).join(" "));
        break;
      }
    }
  }

  push(tail);
  if (parts.length >= 2) push(`${parts[parts.length - 2]}/${tail}`);
  const t = titles[id];
  if (t && !BORING_TITLE.test(t)) push(t);
  return out.slice(0, 5);
}

const aiTitleInFlight = new Set<number>();
const aiTitleLastRun = new Map<number, { at: number; tail: string }>();

/// Fetch candidate titles from the configured endpoint (Anthropic- or
/// OpenAI-compatible). Blank endpoint = AI disabled, never called.
async function fetchAiCandidates(id: number): Promise<string[]> {
  const tab = tabs.get(id);
  const base = config.ai_base_url?.trim().replace(/\/+$/, "");
  if (!tab || !base) return [];
  const key = config.ai_api_key?.trim() ?? "";
  const model = config.ai_model?.trim() || "claude-opus-5";
  const info = lastInfo.get(id);
  const context = [
    `Working directory: ${info?.cwd ?? "unknown"}`,
    `Running programs: ${(info?.running ?? []).join(", ") || "just the shell"}`,
    "Recent terminal output:",
    terminalTail(tab.term) || "(no output yet)",
  ].join("\n");
  const system =
    "You name terminal tabs. Reply with exactly 5 candidate titles, one per line. Each is 2-4 words describing what this terminal session is being used for. No numbering, no quotes, no other text.";

  let raw = "";
  if (config.ai_flavor === "openai") {
    const url = /\/v\d+$/.test(base) ? `${base}/chat/completions` : `${base}/v1/chat/completions`;
    const res = await fetch(url, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        ...(key ? { authorization: `Bearer ${key}` } : {}),
      },
      body: JSON.stringify({
        model,
        max_tokens: 2000,
        messages: [
          { role: "system", content: system },
          { role: "user", content: context },
        ],
      }),
    });
    if (!res.ok) throw new Error(`${res.status}: ${await res.text()}`);
    const data = await res.json();
    raw = data.choices?.[0]?.message?.content ?? "";
  } else {
    const client = new Anthropic({
      apiKey: key || "none",
      baseURL: base,
      dangerouslyAllowBrowser: true,
    });
    const response = await client.messages.create({
      model,
      max_tokens: 2000,
      system,
      messages: [{ role: "user", content: context }],
    });
    if (response.stop_reason === "refusal") return [];
    const text = response.content.find(
      (b): b is Anthropic.TextBlock => b.type === "text"
    );
    raw = text?.text ?? "";
  }
  return raw
    .split("\n")
    .map((l) => l.trim().replace(/^[-*\d.)\s]+/, "").replace(/^["']|["']$/g, "").trim())
    .filter(Boolean)
    .slice(0, 5)
    .map((t) => t.slice(0, 40));
}

function applyPickedTitle(id: number, title: string) {
  // Picking a suggestion is an explicit user choice, so it lands in
  // customTitles like a rename — otherwise an earlier manual rename
  // (customTitles outranks aiTitles) would silently swallow the pick.
  customTitles[id] = title;
  saveCustomTitles();
  nameToDaemon(id);
  delete aiTitles[id];
  saveAiTitles();
  const tab = tabs.get(id);
  if (tab) tab.label.textContent = tabTitleOf(id);
  sidebarSig = "";
  refreshChrome();
}

function anchorForTab(id: number): { x: number; y: number } {
  const btn = tabs.get(id)?.button;
  if (btn && btn.offsetParent) {
    const r = btn.getBoundingClientRect();
    return { x: r.left, y: r.bottom + 4 };
  }
  const row = sidebarList.querySelector(`.side-row[data-id="${id}"]`);
  if (row) {
    const r = row.getBoundingClientRect();
    return { x: r.right + 4, y: r.top };
  }
  return { x: 120, y: 60 };
}

/// The picker: local heuristic candidates immediately, plus an "Ask AI"
/// entry when an endpoint is configured.
function suggestTitles(id: number) {
  const { x, y } = anchorForTab(id);
  const items: CtxItem[] = heuristicTitles(id).map((t) => ({
    label: t,
    action: () => applyPickedTitle(id, t),
  }));
  if (aiEnabled()) {
    if (items.length) items.push("sep");
    items.push({
      label: "✨ Ask AI for titles…",
      action: async () => {
        if (aiTitleInFlight.has(id)) return;
        aiTitleInFlight.add(id);
        try {
          const candidates = await fetchAiCandidates(id);
          if (!candidates.length) return;
          const a = anchorForTab(id);
          showContextMenu(
            a.x,
            a.y,
            candidates.map((t) => ({ label: t, action: () => applyPickedTitle(id, t) }))
          );
        } catch (err) {
          console.error("AI titles failed:", err);
        } finally {
          aiTitleInFlight.delete(id);
        }
      },
    });
  }
  if (items.length) showContextMenu(x, y, items);
}

/// Auto mode: every tick, AI-title at most one open tab that has no
/// custom name and whose content changed since its last pass.
async function aiAutoTitleTick() {
  if (!config.ai_auto_titles || !aiEnabled()) return;
  const now = Date.now();
  for (const id of orderedIds()) {
    if (customTitles[id]) continue;
    const tab = tabs.get(id);
    if (!tab) continue;
    const tail = terminalTail(tab.term, 10);
    if (!tail) continue;
    const last = aiTitleLastRun.get(id);
    if (last && (now - last.at < 5 * 60_000 || last.tail === tail)) continue;
    aiTitleLastRun.set(id, { at: now, tail });
    if (aiTitleInFlight.has(id)) continue;
    aiTitleInFlight.add(id);
    try {
      const candidates = await fetchAiCandidates(id);
      if (candidates.length) applyPickedTitle(id, candidates[0]);
    } catch (err) {
      console.error("AI auto-title failed:", err);
    } finally {
      aiTitleInFlight.delete(id);
    }
    return; // one per tick keeps cost bounded
  }
}

/// Poll session state: update tab icons from what's running, and keep the
/// sidebar countdowns fresh.
/// The extra refresh booked for when the next "Closing soon" countdown ends.
let expiryRefreshTimer: number | undefined;
async function updateLiveInfo() {
  const sessions = await invoke<SessionInfo[]>("list_sessions").catch(() => []);
  lastInfo.clear();
  for (const s of sessions) lastInfo.set(s.id, s);
  // Names given before the daemon kept them, handed over once: only where
  // it has none, so a rename on the command line is not undone from here.
  if (daemonCan.has("name")) {
    for (const s of sessions) if (s.alive && !s.name && customTitles[s.id]) nameToDaemon(s.id);
  }
  // The regular poll is every 5s, so an entry whose countdown reached 0:00
  // sat there showing 0:00 until the next one - on top of the daemon's own
  // delay. Look again just after the soonest deadline instead.
  const due = nextExpiryRefresh(sessions, Date.now());
  window.clearTimeout(expiryRefreshTimer);
  expiryRefreshTimer = due === null ? undefined : window.setTimeout(() => void updateLiveInfo(), due);
  recomputeLabels();
  for (const s of sessions) {
    const tab = tabs.get(s.id);
    if (!tab) continue;
    // `?? []` tolerates an older daemon that predates the running field.
    const icon = iconFor(s.running ?? []);
    // Only mutate on change: rewriting things every poll invalidates
    // layout, resizes the pane, and makes the terminal caret stutter.
    if (tab.icon.textContent !== icon) tab.icon.textContent = icon;
    setShellBadge(tab.shellB, s.shell, s.id);
    const label = tabTitleOf(s.id);
    if (tab.label.textContent !== label && !renameActive) {
      tab.label.textContent = label;
    }
  }
  renderAgentBadges();
  renderSidebar(sessions);
}

let sidebarVersion = 0;
let sidebarSig = "";
async function renderSidebar(prefetched?: SessionInfo[]) {
  if (!app.classList.contains("sidebar-on")) return;
  if (renameActive) return; // don't destroy an in-progress rename input
  const version = ++sidebarVersion;
  const sessions =
    prefetched ?? (await invoke<SessionInfo[]>("list_sessions").catch(() => []));
  if (version !== sidebarVersion) return;
  // Re-check after the await: a rename may have started while fetching,
  // and rebuilding now would destroy its input mid-edit.
  if (renameActive) return;

  // Skip the DOM rebuild when nothing changed — the 5s poll would
  // otherwise churn the sidebar (and hitch the renderer) while typing.
  // Countdown labels are part of the signature so ticking still renders.
  const countdowns = sessions
    .filter((s) => s.expires_ms)
    .map((s) => remainingLabel(s.expires_ms!));
  const agentsOn = agentStatusEnabled(config);
  const sig = JSON.stringify([activeId, orderedIds(), [...hidden], sessions, groupState, titles, customTitles, countdowns, agentsOn ? [...agentInfo] : [], gitOn() ? [...gitInfos].map(([k, v]) => [k, v.info]) : []]);
  if (sig === sidebarSig) return;
  sidebarSig = sig;

  sidebarList.innerHTML = "";
  const addRow = (
    dot: string,
    dotClass: string,
    id: number,
    label: string,
    isActive: boolean,
    onClick: () => void,
    actions: Array<[string, string, () => void, boolean?]>
  ) => {
    const row = document.createElement("div");
    row.className = "side-row" + (isActive ? " active" : "");
    row.dataset.id = String(id);
    // Do not let the click move focus here. The browser focuses whatever
    // was clicked *after* the mousedown handlers run, which lands after
    // setActive has already focused the terminal — so the terminal is
    // focused, then unfocused, and only gets it back a frame later. Any
    // key struck in that gap is lost, which is exactly one keystroke and
    // always the first one after switching.
    row.addEventListener("mousedown", (e) => {
      const t = e.target as HTMLElement | null;
      if (e.target === row || t?.closest(".side-label") === e.target || t?.closest(".side-label-col") === e.target || t?.classList.contains("side-agent-what")) {
        e.preventDefault();
      }
    });
    const d = document.createElement("span");
    d.className = `side-dot ${dotClass}`;
    d.textContent = dot;
    d.title = {
      open: "Open in a tab",
      hidden: "Hidden (parked) — click to restore",
      detached: "Detached and still running — click to open it in a tab",
      ended: "Its shell is gone (reboot, or the daemon stopped). Click to reopen it in its old folder with its output replayed — as a new shell.",
      exited: "The program in this session exited on its own — nothing closed it. Its output was kept; click to reopen it in its old folder as a new shell, before the timer runs out.",
      doomed: "You closed this — click to restore before the timer runs out. Its shell is still running, so you get it back exactly as you left it.",
    }[dotClass] ?? "";
    const l = document.createElement("span");
    l.className = "side-label";
    l.textContent = label;
    if (tabs.has(id)) {
      // Double-click renames; safe here because row clicks just activate.
      l.addEventListener("dblclick", (e) => {
        e.stopPropagation();
        renameSession(id, l);
      });
      // Open tabs reorder by pointer drag (not HTML5 DnD — that fights
      // the row rebuilds and the frameless-window drag handling).
      row.addEventListener("pointerdown", (e) => {
        if ((e.target as HTMLElement).closest(".side-act")) return;
        beginPointerDrag(e, row, "y", ".side-row", (target, before) => {
          const tid = target ? Number(target.dataset.id) : NaN;
          if (!target || tid === id || !tabs.has(tid)) return;
          moveTab(id, tid, before, groupState.assign[tid]);
        });
      });
    }
    row.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (tabs.has(id)) {
        showTabContextMenu(e.clientX, e.clientY, id);
      } else {
        showContextMenu(e.clientX, e.clientY, [
          { label: "Rename", action: () => renameSession(id, l) },
          { label: "Restore", action: onClick },
          "sep",
          { label: "Kill session", action: () => killSession(id), confirm: true },
        ]);
      }
    });
    const acts = document.createElement("span");
    acts.className = "side-actions";
    for (const [text, tip, fn, confirm] of actions) {
      const b = document.createElement("button");
      b.className = "side-act";
      b.textContent = text;
      b.title = tip;
      if (confirm) {
        requireConfirm(b, fn);
      } else {
        b.addEventListener("click", (e) => {
          e.stopPropagation();
          fn();
        });
      }
      acts.appendChild(b);
    }
    const info = sessions.find((s) => s.id === id);
    const badge = mkShellBadge(info?.shell, id);
    // What its agent is doing: a dot on the badge's corner, and a second
    // line only when it has something to say (sideAgentLook).
    const look = tabs.has(id) ? sideAgentLook(tabAgent(id)?.info, agentsOn) : null;
    if (look) {
      const pip = document.createElement("span");
      pip.className = `agent-pip ${look.cls}`;
      pip.textContent = look.glyph;
      pip.title = look.label;
      pip.setAttribute("role", "img");
      pip.setAttribute("aria-label", look.label);
      badge.classList.add("has-pip");
      badge.appendChild(pip);
      if (look.cls === "agent-blocked") row.classList.add("agent-needs");
    }
    if (look?.line) {
      const col = document.createElement("span");
      col.className = "side-label-col";
      const what = document.createElement("span");
      what.className = `side-agent-what ${look.cls}`;
      what.textContent = look.line;
      col.append(l, what);
      row.classList.add("two-line");
      row.append(d, badge, col);
    } else {
      row.append(d, badge, l);
    }
    // Its repo: the branch (a task's marked as one) and how many files it
    // changed. Gives way to the row's buttons on hover.
    const git = gitOn() && tabs.has(id) ? gitLook(gitInfos.get(id)?.info) : null;
    if (git) {
      const chip = document.createElement("span");
      chip.className = "side-git" + (git.task ? " task" : "");
      chip.title = git.tip;
      // A task's branch is its own name over again: it says "task", and
      // the branch is in the tooltip. Any other branch is named.
      const name = document.createElement("span");
      name.className = git.task ? "side-git-task" : "side-git-name";
      name.textContent = git.task ? "task" : git.text;
      chip.appendChild(name);
      if (git.count) {
        const n = document.createElement("span");
        n.className = "side-git-n";
        n.textContent = git.count;
        chip.appendChild(n);
      }
      row.appendChild(chip);
    }
    row.appendChild(acts);
    row.addEventListener("click", () => {
      if (dragSuppressClick) {
        dragSuppressClick = false;
        return;
      }
      onClick();
    });
    sidebarList.appendChild(row);
  };

  const addHeader = (name: string, color?: string, g?: TabGroup) => {
    const h = document.createElement("div");
    h.className = "side-header";
    if (color) {
      const dot = document.createElement("span");
      dot.className = "menu-dot";
      dot.style.background = color;
      h.appendChild(dot);
    }
    const label = document.createElement("span");
    label.textContent = name;
    h.appendChild(label);
    if (g) {
      h.title = "Right-click for group actions (rename, color, ungroup)";
      h.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        e.stopPropagation();
        showContextMenu(e.clientX, e.clientY, groupMenuItems(g, label));
      });
    }
    sidebarList.appendChild(h);
  };

  const openRow = (id: number) =>
    addRow("●", "open", id, titleOf(id), id === activeId, () => setActive(id), [
      ["–", "Hide (Ctrl+Shift+H)", () => hideTab(id)],
      ["×", "Close — click twice", () => closeTab(id), true],
    ]);
  const hiddenRow = (id: number) =>
    addRow("◌", "hidden", id, titleOf(id), false, () => restoreHidden(id), [
      ["×", "Kill session — click twice", () => killSession(id), true],
    ]);
  // Only ever called for state "detached", which by definition has no
  // countdown — the ternaries that used to pick a ⌛ here could not fire,
  // and reading them suggested this row renders closing sessions. It does
  // not; they get their own section below.
  const detachedRow = (s: SessionInfo) =>
    addRow(
      "○",
      "detached",
      s.id,
      `${titleOf(s.id)}${expirySuffix(s)}`,
      false,
      () => createTab(s.id),
      [["×", "Kill session — click twice", () => killSession(s.id), true]]
    );

  // Sessions in their grace window get their own section with a live
  // countdown; everything else renders under its group as usual.
  // So do sessions whose shell is gone. Listing them among the detached
  // ones says they are equivalent, and they are not: opening a detached
  // session hands back the shell you left, with its environment and
  // whatever it was running. Opening one of these starts a *new* shell —
  // same folder, old output replayed above it, nothing else carried over.
  // Same click, different outcome, so they are not the same list.
  //
  // Which list each one lands in is decided in restore.ts and tested
  // there, so the sections cannot drift from the rule they claim to
  // follow. A hidden id the daemon no longer knows about keeps its pill
  // rather than vanishing silently.
  const stateOf = new Map(
    sessions.map((s) => [s.id, sessionState(s, tabs.has(s.id), hidden.has(s.id))] as const)
  );
  const isState = (id: number, want: SessionState, fallback?: SessionState) =>
    (stateOf.get(id) ?? fallback) === want;
  // "Closing soon" is a list of things the user closed, and nothing else.
  // A shell that exited on its own is also counting down, but it belongs
  // with the ended ones — same click, same outcome, and putting it under
  // a header that says something is closing is what made a shell quitting
  // by itself look like the app closing tabs on a timer.
  const closing = sessions.filter((s) => isState(s.id, "closing"));
  const ended = sessions.filter((s) => isState(s.id, "ended") || isState(s.id, "exited"));

  // Agents that need you come first, under their own header, and are not
  // listed again below: each tab is in the list once (sideNeedsYou).
  const needs = agentsOn
    ? sideNeedsYou(orderedIds().flatMap((k) => {
        const a = tabAgent(k);
        return a ? [[k, a.info] as [number, AgentInfo]] : [];
      }))
    : [];
  const needsSet = new Set(needs);
  const listed = (id: number) => !needsSet.has(id);
  if (needs.length) {
    addHeader("Needs you");
    sidebarList.lastElementChild?.classList.add("needs-you");
    for (const key of needs) openRow(key);
  }
  // Without groups the rows below would have no header of their own, and
  // would read as more of the ones that need you.
  // Only when there is something under it: with every tab waiting, an
  // empty header was left below them.
  const othersBelow =
    orderedIds().some(listed) ||
    [...hidden].some((id) => isState(id, "hidden", "hidden")) ||
    sessions.some((x) => isState(x.id, "detached"));
  if (needs.length && !groupState.groups.length && othersBelow) addHeader("Other sessions");

  const inGroup = (id: number, gid: string) => groupState.assign[id] === gid;
  for (const g of groupState.groups) {
    addHeader(g.name, g.color, g);
    for (const id of orderedIds()) if (inGroup(id, g.id) && listed(id)) openRow(id);
    for (const id of hidden) if (inGroup(id, g.id) && isState(id, "hidden", "hidden")) hiddenRow(id);
    for (const s of sessions) {
      if (isState(s.id, "detached") && inGroup(s.id, g.id)) detachedRow(s);
    }
  }
  const ungrouped = (id: number) => !groupById(groupState.assign[id]);
  if (groupState.groups.length) addHeader("Ungrouped");
  for (const id of orderedIds()) if (ungrouped(id) && listed(id)) openRow(id);
  for (const id of hidden) if (ungrouped(id) && isState(id, "hidden", "hidden")) hiddenRow(id);
  for (const s of sessions) {
    if (isState(s.id, "detached") && ungrouped(s.id)) detachedRow(s);
  }

  if (ended.length) {
    addHeader("Ended — reopen to keep the output");
    for (const s of ended) {
      addRow(
        "◍",
        s.expires_ms ? "exited" : "ended",
        s.id,
        `${titleOf(s.id)}${s.expires_ms ? ` · kept ${remainingLabel(s.expires_ms)}` : ""}`,
        false,
        () => createTab(s.id),
        [["×", "Forget this session and its output — click twice", () => killSession(s.id), true]]
      );
    }
  }

  if (closing.length) {
    addHeader("Closing soon — you closed these");
    for (const s of closing) {
      addRow(
        "⌛",
        "doomed",
        s.id,
        `${titleOf(s.id)} · ${remainingLabel(s.expires_ms!)}`,
        false,
        () => createTab(s.id),
        [["×", "Kill now — click twice", () => killSession(s.id), true]]
      );
    }
  }
}

/// The – button on tabs, and whether it is drawn at all.
function applyTabHideButton() {
  app.classList.toggle("no-tab-hide", config.tab_hide_button === false);
}

/// Measure the – buttons where they actually are. A control can be
/// present and styled and still invisible because its tab clipped it, so
/// this reports the geometry rather than the intent.
function tabHideButtonRects(): ControlRect[] {
  return [...tabbar.querySelectorAll<HTMLElement>(".tab")].map((tab) => {
    const btn = tab.querySelector<HTMLElement>(".tab-hide");
    if (!btn) return { width: 0, right: 0, ownerRight: 0, hidden: true };
    const b = btn.getBoundingClientRect();
    const t = tab.getBoundingClientRect();
    return { width: b.width, right: b.right, ownerRight: t.right, hidden: btn.offsetParent === null };
  });
}

function refreshChrome() {
  requestAnimationFrame(() => {
    if (renameActive) return; // rebuilt on commit instead
    recomputeLabels();
    updateSplitChrome();
    const key = activeTabKey();
    if (key !== undefined) labelPanes(key);
    layoutTabbar();
    updateTabOverflow();
    renderHiddenPills();
    renderSidebar();
  });
}

function toggleSidebar() {
  const on = app.classList.toggle("sidebar-on");
  lsSet("gterm-sidebar", on ? "1" : "0");
  sidebarSig = ""; // force a fresh render on re-open
  refreshChrome();
  const tab = activeId !== null ? tabs.get(activeId) : undefined;
  if (tab) fitTab(tab);
}

// Zen full-screen: chrome hidden, OS fullscreen, terminal fills
// everything. A small draggable pill overlay is the way back out.
let zenSonarTimer = 0;
async function toggleZen() {
  const on = app.classList.toggle("zen-on");
  // sonar ping for 10s so the exit pill announces itself, then settles
  const pill = document.getElementById("zen-pill")!;
  window.clearTimeout(zenSonarTimer);
  if (on) {
    pill.classList.add("sonar");
    zenSonarTimer = window.setTimeout(() => pill.classList.remove("sonar"), 10_000);
  } else {
    pill.classList.remove("sonar");
  }
  try {
    await getCurrentWindow().setFullscreen(on);
  } catch {}
  // refit after the window transition settles (fires twice: fast + safe)
  const refit = () => {
    const tab = activeId !== null ? tabs.get(activeId) : undefined;
    if (tab) {
      fitTab(tab);
      tab.term.focus();
    }
  };
  window.setTimeout(refit, 120);
  window.setTimeout(refit, 450);
}

function initZenPill() {
  const pill = document.getElementById("zen-pill")!;
  // restore saved position (clamped into the viewport)
  const saved = lsGet("gterm-zen-pos");
  if (saved) {
    try {
      const [px, py] = JSON.parse(saved) as [number, number];
      pill.style.left = `${Math.min(Math.max(px, 4), window.innerWidth - 40)}px`;
      pill.style.top = `${Math.min(Math.max(py, 4), window.innerHeight - 40)}px`;
      pill.style.right = "auto";
      pill.style.bottom = "auto";
    } catch {}
  }
  pill.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    const startX = e.clientX;
    const startY = e.clientY;
    const rect = pill.getBoundingClientRect();
    let dragging = false;
    pill.setPointerCapture(e.pointerId);
    const onMove = (ev: PointerEvent) => {
      if (!dragging && Math.abs(ev.clientX - startX) < 5 && Math.abs(ev.clientY - startY) < 5) return;
      dragging = true;
      const nx = Math.min(Math.max(rect.left + (ev.clientX - startX), 4), window.innerWidth - 40);
      const ny = Math.min(Math.max(rect.top + (ev.clientY - startY), 4), window.innerHeight - 40);
      pill.style.left = `${nx}px`;
      pill.style.top = `${ny}px`;
      pill.style.right = "auto";
      pill.style.bottom = "auto";
    };
    const onUp = () => {
      pill.removeEventListener("pointermove", onMove);
      if (dragging) {
        const r = pill.getBoundingClientRect();
        lsSet("gterm-zen-pos", JSON.stringify([Math.round(r.left), Math.round(r.top)]));
      } else {
        void toggleZen(); // plain click exits
      }
    };
    pill.addEventListener("pointermove", onMove);
    pill.addEventListener("pointerup", onUp, { once: true });
  });
}

// Sidebar width: draggable via the edge handle, persisted, terminal
// refit live so the pane always fills the remaining space.
function initSidebarResize() {
  const saved = Number(lsGet("gterm-sidebar-w"));
  if (saved >= 150 && saved <= 520) {
    document.documentElement.style.setProperty("--sidebar-w", `${saved}px`);
  }
  const handle = document.getElementById("sidebar-resize")!;
  handle.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    handle.classList.add("dragging");
    handle.setPointerCapture(e.pointerId);
    let raf = 0;
    const onMove = (ev: PointerEvent) => {
      const wpx = Math.min(520, Math.max(150, Math.round(ev.clientX)));
      document.documentElement.style.setProperty("--sidebar-w", `${wpx}px`);
      if (!raf) {
        raf = requestAnimationFrame(() => {
          raf = 0;
          const tab = activeId !== null ? tabs.get(activeId) : undefined;
          if (tab) fitTab(tab);
        });
      }
    };
    const onUp = (ev: PointerEvent) => {
      handle.removeEventListener("pointermove", onMove);
      handle.classList.remove("dragging");
      const wpx = Math.min(520, Math.max(150, Math.round(ev.clientX)));
      lsSet("gterm-sidebar-w", String(wpx));
      const tab = activeId !== null ? tabs.get(activeId) : undefined;
      if (tab) fitTab(tab);
    };
    handle.addEventListener("pointermove", onMove);
    handle.addEventListener("pointerup", onUp, { once: true });
  });
  handle.addEventListener("dblclick", toggleSidebar);
  document.getElementById("sidebar-collapse")!.addEventListener("click", toggleSidebar);
}

async function renderRestoreMenu() {
  const detached = await detachedSessions();
  restoreMenu.innerHTML = "";
  if (!detached.length) {
    const empty = document.createElement("div");
    empty.className = "restore-empty";
    empty.textContent = "No detached sessions";
    restoreMenu.appendChild(empty);
    return;
  }
  for (const s of detached) {
    restoreMenu.appendChild(
      menuRow(`${titleOf(s.id)}${expirySuffix(s)}`, () => createTab(s.id), async () => {
        await killSession(s.id);
        renderRestoreMenu();
      })
    );
  }
}

// Theme picker categories: keys not listed here (and custom themes)
// land in their own groups, so nothing can silently vanish.
const THEME_GROUPS: Array<[string, string[]]> = [
  ["Start here", ["plain"]],
  // First after Plain: these do a job rather than set a mood, so somebody
  // who needs one should not have to scroll a mood board to find it.
  ["Accessibility", ["high-contrast", "colorblind", "night-shift"]],
  ["Classics", ["one-dark", "dracula", "nord", "gruvbox", "tokyo-night", "catppuccin", "solarized-dark", "solarized-light", "monokai", "everforest", "zenburn"]],
  ["Dev & tooling", ["coral", "monochrome", "git", "circuit", "containers", "helm", "mainframe", "punchcard", "panic", "whiteboard", "eink", "duck"]],
  ["Retro hardware", ["amber-crt", "gameboy", "c64"]],
  ["Operating systems", ["dos", "penguin", "cupertino", "material", "macintosh", "chicago", "aero", "fluent"]],
  ["Film & TV", ["matrix", "bladerunner", "tron", "lcars", "dune", "umbrella", "nostromo", "wargames", "lumon", "swordfish", "hackers", "galactica", "hal9000", "mrrobot"]],
  ["Games", ["cyberpunk", "deus-ex", "pipboy", "nier", "sheikah", "aperture", "persona", "valorant", "csgo", "dbd", "hades", "hollowknight", "eldenring", "discoelysium"]],
  ["Consoles", ["library", "blade", "cartridge", "polygon"]],
  ["Anime", ["akira", "bebop", "scouter", "nerv"]],
  ["Space", ["hyperspace", "space", "missionctl"]],
  ["Media", ["spotify", "now-playing"]],
  ["Nature & sky", ["aurora", "golden-hour", "abyss", "obsidian"]],
  ["Places & vibes", ["skicabin", "rave", "nightclub", "speakeasy", "datacenter", "backrooms"]],
  ["Art & liminal", ["hermes", "nous", "synthwave", "outrun", "vaporwave", "cassette", "blueprint", "redacted", "sakura", "pride"]],
];

/// Grouped theme select: optgroups per category, then Custom, then any
/// keys the taxonomy missed.
function mkThemeSelect(value: string, onChange: (v: string) => void): HTMLSelectElement {
  const sel = document.createElement("select");
  sel.className = "set-control";
  const listed = new Set<string>();
  const addGroup = (label: string, keys: string[]) => {
    const valid = keys.filter((k) => THEMES[k]);
    if (!valid.length) return;
    const grp = document.createElement("optgroup");
    grp.label = label;
    for (const k of valid) {
      const o = document.createElement("option");
      o.value = k;
      o.textContent = THEMES[k].label;
      grp.appendChild(o);
      listed.add(k);
    }
    sel.appendChild(grp);
  };
  for (const [label, keys] of THEME_GROUPS) addGroup(label, keys);
  addGroup("Custom", Object.keys(THEMES).filter((k) => k.startsWith("custom-")));
  addGroup("Other", Object.keys(THEMES).filter((k) => !listed.has(k) && !k.startsWith("custom-")));
  sel.value = value;
  sel.addEventListener("change", () => onChange(sel.value));
  return sel;
}

function mkSelect(
  options: Array<[string, string]>,
  value: string,
  onChange: (v: string) => void
): HTMLSelectElement {
  const sel = document.createElement("select");
  sel.className = "set-control";
  for (const [v, label] of options) {
    const o = document.createElement("option");
    o.value = v;
    o.textContent = label;
    sel.appendChild(o);
  }
  sel.value = value;
  sel.addEventListener("change", () => onChange(sel.value));
  return sel;
}

function mkNumber(
  value: number,
  min: number,
  max: number,
  onChange: (v: number) => void
): HTMLInputElement {
  const input = document.createElement("input");
  input.className = "set-control";
  input.type = "number";
  input.min = String(min);
  input.max = String(max);
  input.value = String(value);
  input.addEventListener("change", () => {
    const v = Math.min(max, Math.max(min, Number(input.value) || min));
    input.value = String(v);
    onChange(v);
  });
  return input;
}

function settingsSection(title: string): HTMLElement {
  const h = document.createElement("div");
  h.className = "settings-section-title";
  h.textContent = title;
  // Addressable, so something elsewhere in the window can send you to
  // the setting it is about instead of to the top of a long page. A
  // section built in more than one run keeps the first run's id; the
  // regroup merges the runs.
  if (!document.getElementById(sectionAnchor(title))) h.id = sectionAnchor(title);
  settingsList.appendChild(h);
  return h;
}

/// The id of a section heading, from its own title. One function so the
/// two ends of a jump cannot disagree about it.
function sectionAnchor(title: string): string {
  return "settings-at-" + title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
}

/// The settings page as a sidebar of pages, one shown at a time. Each page
/// gathers the sections named here; sections are still built in their own
/// order below, and this only says which page each lands in, so a section
/// added without a home here still appears (on an "Other" page at the end)
/// rather than vanishing. Keep the names matching the settingsSection()
/// titles exactly; the regroup matches on them. A section named the same as
/// its page alone (Terminal, Agents) does not repeat the name as a heading.
const SETTINGS_GROUPS: Array<{ name: string; sub: string; sections: string[] }> = [
  { name: "Appearance", sub: "Theme, type and background.", sections: ["Theme", "Text", "Background"] },
  { name: "Tabs & titles", sub: "What tabs look like and what they are called.", sections: ["Tabs", "Tab titles", "AI titles"] },
  { name: "Terminal", sub: "How output is drawn and what you can click in it.", sections: ["Terminal"] },
  { name: "Input & clipboard", sub: "Keys, the mouse and pasting.", sections: ["Keys", "Mouse", "Paste"] },
  { name: "Agents", sub: "A mark on the tab saying what a coding agent is doing.", sections: ["Agents"] },
  { name: "Notifications", sub: "When GTerminal tells you something has finished.", sections: ["Notifications"] },
  { name: "Sessions", sub: "New terminals, templates and history.", sections: ["Sessions"] },
  { name: "Window", sub: "Closing, restoring and the summon hotkey.", sections: ["Window"] },
  { name: "Status bar", sub: "The strip along the bottom of the window.", sections: ["Status bar", "Weather"] },
  { name: "Remote control", sub: "Use this window from another device.", sections: ["Remote control"] },
  { name: "Keyboard shortcuts", sub: "Every shortcut in one list.", sections: ["Keyboard shortcuts"] },
  { name: "Updates & about", sub: "Version, updates and diagnostics.", sections: ["Updates", "Diagnostics", "About"] },
];

function groupAnchor(name: string): string {
  return "settings-group-" + name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
}

/// The page on show while nothing is searched for. Kept across rebuilds (a
/// theme change rebuilds the page) so the page you were on stays put.
let settingsPane = SETTINGS_GROUPS[0].name;

/// The list as it was built, flat: section headings and the rows under
/// them, in order. Undoes a previous regroup, so regrouping again (Updates
/// arrives after an async call) starts from the same flat run.
function flatSettingsItems(): HTMLElement[] {
  const out: HTMLElement[] = [];
  const walk = (el: HTMLElement) => {
    if (el.classList.contains("settings-pane") || el.classList.contains("settings-card")) {
      for (const k of Array.from(el.children) as HTMLElement[]) walk(k);
    } else if (!el.classList.contains("settings-pane-title") && !el.classList.contains("settings-pane-sub")) {
      out.push(el);
    }
  };
  for (const k of Array.from(settingsList.children) as HTMLElement[]) walk(k);
  return out;
}

/// Regroup the flat list into pages: a title and a line about the page,
/// then each section as a small heading over a card of its rows. A section
/// built in more than one run (Terminal's rows come from three places)
/// is one section here.
function groupSettingsList() {
  const chunks = new Map<string, HTMLElement[]>();
  const seen: string[] = [];
  const leading: HTMLElement[] = []; // anything before the first title
  let cur: HTMLElement[] | null = null;
  for (const el of flatSettingsItems()) {
    if (el.classList.contains("settings-section-title")) {
      const title = (el.textContent ?? "").trim();
      const key = title.toLowerCase();
      cur = chunks.get(key) ?? null;
      if (!cur) {
        cur = [el];
        chunks.set(key, cur);
        seen.push(title);
      }
    } else if (cur) {
      cur.push(el);
    } else {
      leading.push(el);
    }
  }

  const frag = document.createDocumentFragment();
  for (const el of leading) frag.appendChild(el);
  const placed = new Set<string>();
  const addPane = (name: string, sub: string, sections: string[]) => {
    const present = sections.filter((s) => chunks.has(s.toLowerCase()));
    if (!present.length) return;
    const pane = document.createElement("section");
    pane.className = "settings-pane";
    pane.dataset.pane = name;
    pane.id = groupAnchor(name);
    const h = document.createElement("h2");
    h.className = "settings-pane-title";
    h.textContent = name;
    pane.appendChild(h);
    if (sub) {
      const p = document.createElement("div");
      p.className = "settings-pane-sub";
      p.textContent = sub;
      pane.appendChild(p);
    }
    for (const sec of present) {
      const key = sec.toLowerCase();
      placed.add(key);
      const [title, ...rows] = chunks.get(key)!;
      // Kept in the page either way, as the target of a jump to it.
      title.classList.toggle("settings-section-same", present.length === 1 && key === name.toLowerCase());
      pane.appendChild(title);
      const card = document.createElement("div");
      card.className = "settings-card";
      for (const r of rows) card.appendChild(r);
      pane.appendChild(card);
    }
    frag.appendChild(pane);
  };
  for (const g of SETTINGS_GROUPS) addPane(g.name, g.sub, g.sections);
  // A section nobody claimed still gets shown, on a catch-all page, so
  // forgetting to file a new one here is a visible slip, not a lost row.
  const orphans = seen.filter((t) => !placed.has(t.toLowerCase()));
  if (orphans.length) addPane("Other", "", orphans);

  settingsList.replaceChildren(frag);
}

function settingsScroller(): HTMLElement | null {
  return document.querySelector<HTMLElement>("#settings-page .settings-main");
}

/// Show one page: the sidebar's click, and a jump from elsewhere. Clears a
/// search, since a search shows every page's matches instead.
function showSettingsPane(name: string) {
  settingsPane = name;
  settingsSearch.value = "";
  filterSettings();
  const scroller = settingsScroller();
  if (scroller) scroller.scrollTop = 0;
}

/// The sidebar: one entry per page. Which is active, and the match counts
/// while searching, are kept by filterSettings().
function buildSettingsTabs() {
  const bar = document.getElementById("settings-tabs");
  if (!bar) return;
  bar.innerHTML = "";
  const names = (Array.from(settingsList.querySelectorAll<HTMLElement>(".settings-pane")).map((p) => p.dataset.pane ?? ""));
  if (!names.includes(settingsPane) && names.length) settingsPane = names[0];
  for (const name of names) {
    const tab = document.createElement("button");
    tab.className = "settings-tab";
    tab.type = "button";
    tab.dataset.pane = name;
    const label = document.createElement("span");
    label.textContent = name;
    const count = document.createElement("span");
    count.className = "settings-tab-count";
    tab.append(label, count);
    tab.addEventListener("click", () => showSettingsPane(name));
    bar.appendChild(tab);
  }
}

/// "Is the – button even there?" — a question the settings page can
/// answer rather than leaving someone to squint at a tab.
///
/// Two things in one row on purpose: whether it is meant to be drawn, and
/// whether it actually is. They come apart — a tab narrow enough clips
/// the button while every setting still says it is on — and the report
/// says which of those is happening.
function settingsRow_TabHide() {
  const wrap = document.createElement("div");
  wrap.className = "setting-stack";
  const sel = mkSelect(
    [["on", "Show"], ["off", "Hide"]],
    config.tab_hide_button === false ? "off" : "on",
    (v) => {
      config.tab_hide_button = v === "on";
      saveConfig();
      applyTabHideButton();
      refreshChrome();
      window.setTimeout(report, 60);
    }
  );
  const status = document.createElement("div");
  status.className = "setting-status";
  const report = () => {
    status.textContent = visibilityReport(tabHideButtonRects());
  };
  const check = document.createElement("button");
  check.className = "set-control";
  check.textContent = "Check now";
  check.addEventListener("click", report);
  const line = document.createElement("div");
  line.className = "setting-inline";
  line.append(sel, check);
  wrap.append(line, status);
  report();
  settingRow(
    "Hide button on tabs",
    "The – on each tab parks it aside, still running. Measured where it actually is: a tab narrow enough will clip the button while this still says Show.",
    wrap
  );
}

function settingRow(title: string, desc: string, control: HTMLElement) {
  const row = document.createElement("div");
  row.className = "setting";
  row.dataset.search = `${title} ${desc}`;
  const meta = document.createElement("div");
  meta.className = "setting-meta";
  const t = document.createElement("div");
  t.className = "setting-title";
  t.textContent = title;
  meta.appendChild(t);
  if (desc) {
    const d = document.createElement("div");
    d.className = "setting-desc";
    const { lead, rest } = splitDesc(desc);
    const text = document.createElement("span");
    text.textContent = lead;
    d.appendChild(text);
    if (rest) {
      const more = document.createElement("button");
      more.type = "button";
      more.className = "setting-more";
      more.textContent = "More";
      more.setAttribute("aria-expanded", "false");
      more.addEventListener("click", () => {
        const open = more.getAttribute("aria-expanded") !== "true";
        text.textContent = open ? desc : lead;
        more.textContent = open ? "Less" : "More";
        more.setAttribute("aria-expanded", String(open));
      });
      d.append(" ", more);
    }
    meta.appendChild(d);
  }
  if (control instanceof HTMLSelectElement && isOnOff(Array.from(control.options, (o) => o.value))) {
    control = asSwitch(control, title);
  }
  row.append(meta, control);
  settingsList.appendChild(row);
}

/// An On/Off select drawn as a switch. The select stays, hidden, and is what
/// the switch sets and listens to, so code that reads or changes it later
/// works as before.
function asSwitch(sel: HTMLSelectElement, label: string): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "set-switch-wrap";
  const sw = document.createElement("button");
  sw.type = "button";
  sw.className = "set-switch";
  sw.setAttribute("role", "switch");
  sw.setAttribute("aria-label", label);
  const sync = () => sw.setAttribute("aria-checked", String(sel.value === "on"));
  sw.addEventListener("click", () => {
    sel.value = sel.value === "on" ? "off" : "on";
    sel.dispatchEvent(new Event("change"));
    sync();
  });
  sel.addEventListener("change", sync);
  sel.hidden = true;
  wrap.append(sel, sw);
  sync();
  return wrap;
}

/// Settings' install / remove for an agent's hooks (Claude Code's, Hermes
/// Agent's). Installing first shows the exact change (files written,
/// commands run) and waits for a second click; nothing is done on the first.
function agentHooksControl(agent: "claude" | "hermes"): HTMLElement {
  const who = agent === "claude" ? "Claude Code" : "Hermes Agent";
  const box = document.createElement("div");
  box.className = "claude-hooks";
  const note = document.createElement("div");
  note.className = "setting-desc";
  note.setAttribute("role", "status");
  note.textContent = `Looking for ${who}…`;
  const btn = document.createElement("button");
  btn.className = "set-btn";
  btn.hidden = true;
  const confirm = document.createElement("button");
  confirm.className = "set-btn";
  confirm.textContent = "Install";
  confirm.hidden = true;
  const pre = document.createElement("pre");
  pre.className = "claude-hooks-preview";
  pre.hidden = true;
  type Status = { found: boolean; installed: boolean; error?: string; preview: string };
  let st: Status | null = null;
  const show = (s: Status) => {
    st = s;
    pre.hidden = true;
    confirm.hidden = true;
    pre.textContent = s.preview;
    if (!s.found) {
      note.textContent = `${who} was not found on PATH.`;
      btn.hidden = true;
    } else {
      note.textContent = s.error ? `${who} could not say: ${s.error}` : s.installed ? "Installed." : "Not installed.";
      btn.hidden = false;
      btn.textContent = s.installed ? "Remove" : "Set up…";
    }
  };
  const refresh = () =>
    invoke<Status>(`${agent}_hooks_status`).then(show, (e) => (note.textContent = String(e)));
  const act = (cmd: string, doing: string) => {
    btn.disabled = confirm.disabled = true;
    note.textContent = doing;
    invoke(cmd)
      .then(refresh, (e) => (note.textContent = String(e)))
      .finally(() => (btn.disabled = confirm.disabled = false));
  };
  btn.addEventListener("click", () => {
    if (!st) return;
    if (st.installed) act(`${agent}_hooks_remove`, "Removing…");
    else {
      pre.hidden = !pre.hidden;
      confirm.hidden = pre.hidden;
      note.textContent = pre.hidden ? "Not installed." : "This is what installing does:";
    }
  });
  confirm.addEventListener("click", () => act(`${agent}_hooks_install`, "Installing…"));
  box.append(note, pre, btn, confirm);
  void refresh();
  return box;
}

// ── updates ─────────────────────────────────────────────────────────────
// The Store round trip is submission, certification and a wait measured in
// hours. Right for a release, wrong for finding out whether a fix works.
//
// So an installed build lists the project's published versions and installs
// any of them. Any of them, deliberately: going back is the same action as
// going forward, because an update that breaks something has to be undoable
// on the spot rather than after the next release.

interface UpdateStatus {
  version: string;
  channel: string;
  supported: boolean;
  packaged: boolean;
  pinned: string;
  auto: boolean;
  prerelease: boolean;
}

interface UpdateVersion {
  tag: string;
  version: string;
  url: string;
  file: string;
  published_at: string;
  prerelease: boolean;
  /// Where this sits relative to the running build, decided by the Rust
  /// side. Comparing versions here as well would be a second copy of a
  /// rule that only has tests in one place.
  relation: "current" | "newer" | "older";
}

/// A plain text setting. mkSelect and mkNumber existed; this did not.
function mkText(value: string, onChange: (v: string) => void): HTMLInputElement {
  const input = document.createElement("input");
  input.type = "text";
  input.className = "set-control";
  input.spellcheck = false;
  input.value = value;
  input.addEventListener("change", () => onChange(input.value));
  return input;
}

/// Where the weather comes from, and whether it is asked for at all.
///
/// Blank by default and blank means silent: no postcode, no request. This
/// is the only thing the app sends anywhere that says something about
/// where you are, so it follows the same rule as the optional AI endpoint
/// and PRIVACY.md spells out both.
function buildWeatherSection() {
  settingsSection("Weather");

  const zip = document.createElement("input");
  zip.type = "text";
  zip.className = "set-control";
  zip.placeholder = "none — nothing is requested";
  zip.spellcheck = false;
  zip.value = config.weather_zip ?? "";
  const state = document.createElement("div");
  state.className = "setting-status";
  const say = () => {
    const z = (config.weather_zip ?? "").trim();
    state.textContent = z
      ? `Looked up through Zippopotam, then Open-Meteo for the forecast and air quality. No account, no API key, and nothing goes to the developer.`
      : "Blank: nothing is requested, and the two items show a prompt instead of a reading.";
  };
  zip.addEventListener("change", () => {
    config.weather_zip = zip.value.trim();
    saveConfig();
    // Ask again immediately rather than at the next ten-minute mark -
    // typing a postcode and waiting ten minutes to find out it was wrong
    // is not a setting, it is a puzzle.
    weatherLastRun = 0;
    statusCtx.weather = null;
    statusCtx.weatherError = "";
    say();
    void sampleStatus();
  });
  const stack = document.createElement("div");
  stack.className = "setting-stack";
  stack.append(zip, state);
  say();
  settingRow(
    "Postcode",
    "Add the Weather and Air quality items to the status bar to see it. Leave blank and nothing is ever requested.",
    stack
  );

  settingRow(
    "Country",
    "Two-letter code for the postcode lookup — us, gb, ca, de…",
    mkText(config.weather_country ?? "us", (v) => {
      config.weather_country = v.trim().toLowerCase() || "us";
      saveConfig();
      weatherLastRun = 0;
      void sampleStatus();
    })
  );

  settingRow(
    "Units",
    "",
    mkSelect(
      [["f", "Fahrenheit, mph"], ["c", "Celsius, km/h"]],
      config.weather_fahrenheit === false ? "c" : "f",
      (v) => {
        config.weather_fahrenheit = v === "f";
        saveConfig();
        weatherLastRun = 0;
        void sampleStatus();
      }
    )
  );
}

/// Every shortcut, on the settings page, where someone can find it.
///
/// Ctrl+Shift+Tab and Ctrl+1..9 existed and were written down nowhere: in
/// the key handler and in no table, so the only way to discover them was to
/// read the source. A shortcut nobody can find may as well not be there.
///
/// The group name goes in the description rather than into headings of its
/// own, so the settings search finds "pane" and lands on the pane keys -
/// the search matches each row's text, and a heading is not part of a row.
/// Remote control: browsing and driving these sessions from a phone.
///
/// The whole section is written on the assumption that whoever is
/// reading it has not thought all the way through what they are about
/// to do. The daemon gets away with no authentication because only a
/// local process can reach it; this reaches the network, so it says
/// out loud what is on the other end of the port, what binding wide
/// costs, and that the token is the only lock there is.
///
/// Every change here writes the config and then tells the Rust side to
/// match it, in that order and with the config handed over rather than
/// re-read: saveConfig debounces by 300ms, and a server started from
/// the file in between would be running the previous answer.
/// A QR image (data URL) for the remote link, so a phone camera opens it
/// instead of a hand typing the token into an address bar. Type 0 sizes the
/// code to whatever the link needs; medium error correction survives being
/// photographed off a screen.
function qrDataUrl(text: string): string {
  const qr = qrcode(0, "M");
  qr.addData(text);
  qr.make();
  return qr.createDataURL(6, 8);
}

function buildRemoteSection() {
  settingsSection("Remote control");

  let status: RemoteStatus = {};
  const redraws: Array<() => void> = [];
  const redraw = () => {
    for (const f of redraws) f();
  };

  const apply = async () => {
    saveConfig();
    try {
      status = await invoke<RemoteStatus>("remote_sync", { config });
    } catch (e) {
      status = { running: false, error: String(e) };
    }
    redraw();
    // The badge in the tab bar is the warning; it has to answer the
    // switch immediately, not at whatever point its own timer next
    // fires.
    watchRemote();
  };

  void invoke<RemoteStatus>("remote_status")
    .then((st) => {
      status = st;
      redraw();
    })
    .catch(() => {});

  const onOff = document.createElement("div");
  onOff.className = "setting-stack";
  const onOffSel = mkSelect(
    [["off", "Off"], ["on", "On"]],
    remoteOn(config) ? "on" : "off",
    (v) => {
      config.remote_enabled = v === "on";
      // A token is generated on the way in rather than left to a
      // second control. "Enabled with no token" is a state the server
      // refuses to serve, and a switch that turns nothing on until you
      // find another button is a switch people report as broken.
      if (config.remote_enabled && !config.remote_token) {
        void invoke<string>("remote_new_token")
          .then((t) => {
            config.remote_token = t;
            void apply();
          })
          .catch(() => void apply());
        return;
      }
      void apply();
    }
  );
  const onOffStatus = document.createElement("div");
  onOffStatus.className = "setting-status";
  onOff.append(onOffSel, onOffStatus);
  redraws.push(() => {
    onOffSel.value = remoteOn(config) ? "on" : "off";
    onOffStatus.textContent = statusLine(config, status);
  });
  settingRow(
    "Remote control",
    PUBLISHING_WARNING +
      " It is off until you turn it on here, and turning it off again closes the port and every page open on it.",
    onOff
  );

  const bindWrap = document.createElement("div");
  bindWrap.className = "setting-stack";
  const bindSel = mkSelect(
    [
      ["local", "This machine only (127.0.0.1)"],
      ["lan", "Every address on this machine (0.0.0.0)"],
    ],
    remoteBind(config),
    (v) => {
      config.remote_bind = v;
      void apply();
    }
  );
  const bindSays = document.createElement("div");
  bindSays.className = "setting-status";
  bindWrap.append(bindSel, bindSays);
  redraws.push(() => {
    bindSel.value = remoteBind(config);
    bindSays.textContent = bindConsequence(remoteBind(config));
  });
  settingRow(
    "Reachable from",
    "Loopback is the default and is the safe one: a tunnel such as WireGuard already puts your phone on this machine, so nothing has to be opened to the network to reach it, and the tunnel is already encrypted. The second option is a separate, deliberate decision - the page is served over plain HTTP, so on a bare network anything on it can read the traffic, token included.",
    bindWrap
  );

  settingRow(
    "Port",
    "The port the page is served on. Change it if something else on this machine already has this one - the address below always shows the port actually in use.",
    mkNumber(remotePort(config), 1024, 65535, (v) => {
      config.remote_port = v;
      void apply();
    })
  );

  const linkWrap = document.createElement("div");
  linkWrap.className = "setting-stack";
  const links = document.createElement("div");
  links.className = "setting-status remote-mono";
  const qrImg = document.createElement("img");
  qrImg.className = "remote-qr";
  qrImg.hidden = true;
  qrImg.alt = "QR code that opens the remote address";
  const copyLink = document.createElement("button");
  copyLink.className = "set-control";
  copyLink.textContent = "Copy address";
  copyLink.addEventListener("click", () => {
    const all = addressesFor(status, config.remote_token ?? "");
    if (!all.length) return;
    void clipWrite(all[0]).then(() => {
      copyLink.textContent = "Copied";
      window.setTimeout(() => (copyLink.textContent = "Copy address"), 1400);
    });
  });
  linkWrap.append(qrImg, copyLink, links);
  redraws.push(() => {
    const all = status.running ? addressesFor(status, config.remote_token ?? "") : [];
    // The token is in the link, and a link is the thing that gets
    // photographed off a screen. Shown anyway, because a link nobody
    // can read is a link nobody can type into a phone - the warning
    // on the switch above is what makes that an informed trade.
    links.textContent = all.length ? all.join("\n") : "Nothing is being served.";
    copyLink.disabled = !all.length;
    if (all.length) {
      qrImg.src = qrDataUrl(all[0]);
      qrImg.hidden = false;
    } else {
      qrImg.hidden = true;
      qrImg.removeAttribute("src");
    }
  });
  settingRow(
    "Address to open",
    "Scan the code with the phone camera, or open the link by hand. The token travels in both, and the page takes it out of the address bar as soon as it has read it.",
    linkWrap
  );

  const tokWrap = document.createElement("div");
  tokWrap.className = "setting-stack";
  const tokLine = document.createElement("div");
  tokLine.className = "setting-inline";
  const tokText = document.createElement("div");
  tokText.className = "setting-status remote-mono";
  const copyTok = document.createElement("button");
  copyTok.className = "set-control";
  copyTok.textContent = "Copy";
  copyTok.addEventListener("click", () => {
    if (!config.remote_token) return;
    void clipWrite(config.remote_token).then(() => {
      copyTok.textContent = "Copied";
      window.setTimeout(() => (copyTok.textContent = "Copy"), 1400);
    });
  });
  const regen = document.createElement("button");
  regen.className = "set-control";
  regen.textContent = "Regenerate";
  regen.title = "Every page currently open loses its access immediately";
  regen.addEventListener("click", () => {
    void invoke<string>("remote_new_token").then((t) => {
      config.remote_token = t;
      // The server restarts around the new token, which drops every
      // connection it was holding. That is the point: regenerating has
      // to end the access of whoever had the old one, including a page
      // that is sitting there with a stream already open.
      void apply();
    });
  });
  tokLine.append(copyTok, regen);
  tokWrap.append(tokLine, tokText);
  redraws.push(() => {
    tokText.textContent = config.remote_token
      ? maskToken(config.remote_token)
      : "None yet - turning this on generates one.";
    copyTok.disabled = !config.remote_token;
  });
  settingRow(
    "Access token",
    "The only thing between the network and your shells. Every request needs it, including the page itself. Regenerating locks out anything already connected.",
    tokWrap
  );

  const typeWrap = document.createElement("div");
  typeWrap.className = "setting-stack";
  const typeSel = mkSelect(
    [["off", "Read-only"], ["on", "Allow typing"]],
    remoteInput(config) ? "on" : "off",
    (v) => {
      config.remote_input = v === "on";
      void apply();
    }
  );
  const typeSays = document.createElement("div");
  typeSays.className = "setting-status";
  typeWrap.append(typeSel, typeSays);
  redraws.push(() => {
    typeSel.value = remoteInput(config) ? "on" : "off";
    typeSays.textContent = remoteInput(config)
      ? "The page can run commands in these sessions."
      : "The page can read output and nothing else.";
  });
  settingRow(
    "Typing from the page",
    "Separate from watching, and separately off. A browser tab that can see your shell and one that can drive it are different things to have published, and the second should never arrive as a side effect of wanting the first.",
    typeWrap
  );

  // Encrypt with HTTPS.
  //
  // On by default, and the reason the links and QR now say https. The
  // certificate is self-signed, so the first time a phone opens the page
  // it asks the user to trust it once - the cost of a cert nobody had to
  // buy or renew. The escape hatch (turning this off) is for someone who
  // already has TLS in front, or whose client will not accept a
  // self-signed cert; it serves in the clear, so it names that plainly.
  const tlsWrap = document.createElement("div");
  tlsWrap.className = "setting-stack";
  const tlsSel = mkSelect(
    [["on", "Encrypt with HTTPS"], ["off", "Serve in the clear (HTTP)"]],
    remoteTls(config) ? "on" : "off",
    (v) => {
      config.remote_tls = v === "on";
      void apply();
    }
  );
  const tlsSays = document.createElement("div");
  tlsSays.className = "setting-status";
  tlsWrap.append(tlsSel, tlsSays);
  redraws.push(() => {
    tlsSel.value = remoteTls(config) ? "on" : "off";
    tlsSays.textContent = remoteTls(config)
      ? "Encrypted. A phone trusts the self-signed certificate once, then the connection is private."
      : "Not encrypted. Anything watched or typed travels in the clear — only for a network you already trust or a proxy that adds TLS.";
  });
  settingRow(
    "Encryption",
    "Whether the connection is HTTPS. On by default, with a certificate GTerminal makes and keeps, so a phone is asked to trust it once and not again. Turn it off only if something in front already provides TLS, or a client refuses the self-signed certificate — without it, a watched shell and anything typed into it cross the network in the clear.",
    tlsWrap
  );

  // Approve-on-desktop pairing.
  //
  // The token in a link is the hard part of this feature to use: it gets
  // mistyped, screenshotted, left in a chat. Pairing removes the typing -
  // a device with no token asks to connect, is shown a code, and is let in
  // from here against that code. It is off by default, because it is still
  // a way onto the machine's shells and turning it on should be a choice.
  const pairWrap = document.createElement("div");
  pairWrap.className = "setting-stack";
  const pairSel = mkSelect(
    [["off", "Off"], ["on", "Allow devices to ask"]],
    remotePairing(config) ? "on" : "off",
    (v) => {
      config.remote_pairing = v === "on";
      void apply();
    }
  );
  const pairSays = document.createElement("div");
  pairSays.className = "setting-status";
  pairWrap.append(pairSel, pairSays);
  redraws.push(() => {
    pairSel.value = remotePairing(config) ? "on" : "off";
    pairSays.textContent = pairingConsequence(remotePairing(config));
  });
  settingRow(
    "Pairing from a device",
    "How a phone connects without being handed the token first. With it on, a device that opens the page asks to connect and shows a code; you approve it below, checking the code matches, and only then does it receive the token. The token itself does not change - this is a safer way to deliver it, not a second key.",
    pairWrap
  );

  // The requests waiting to be let in. Polled only while this is on
  // screen; each is the device's own claim about itself plus a code to
  // check, and Allow hands over the token the link would have carried.
  const waitingWrap = document.createElement("div");
  waitingWrap.className = "setting-stack";
  const waitingList = document.createElement("div");
  waitingList.className = "remote-who";
  waitingWrap.append(waitingList);

  const renderPending = (pending: RemotePending[]) => {
    waitingList.textContent = "";
    if (!remoteOn(config) || !remotePairing(config)) {
      const none = document.createElement("div");
      none.className = "setting-status";
      none.textContent = remoteOn(config)
        ? "Pairing is off, so no device can ask to connect."
        : "Remote control is off, so nothing can ask to connect.";
      waitingList.appendChild(none);
      return;
    }
    if (!pending.length) {
      const none = document.createElement("div");
      none.className = "setting-status";
      none.textContent = "No device is waiting.";
      waitingList.appendChild(none);
      return;
    }
    for (const p of pending) {
      const row = document.createElement("div");
      row.className = "remote-who-line remote-pair-line";
      const says = document.createElement("span");
      says.textContent = describePending(p);
      const allow = document.createElement("button");
      allow.className = "set-control";
      allow.textContent = "Allow";
      allow.addEventListener("click", () => {
        allow.disabled = true;
        void invoke<boolean>("remote_approve_pair", { id: p.id })
          .then(() => void pollPending())
          .catch(() => {
            allow.disabled = false;
          });
      });
      const deny = document.createElement("button");
      deny.className = "set-control";
      deny.textContent = "Deny";
      deny.addEventListener("click", () => {
        deny.disabled = true;
        void invoke<boolean>("remote_reject_pair", { id: p.id })
          .then(() => void pollPending())
          .catch(() => {
            deny.disabled = false;
          });
      });
      row.append(says, allow, deny);
      waitingList.appendChild(row);
    }
  };

  const pollPending = async () => {
    if (!remoteOn(config) || !remotePairing(config)) {
      renderPending([]);
      return;
    }
    try {
      const pending = await invoke<RemotePending[]>("remote_pending_pairs");
      renderPending(pending);
    } catch {
      renderPending([]);
    }
  };

  if (pairingPollTimer) window.clearInterval(pairingPollTimer);
  pairingPollTimer = window.setInterval(() => void pollPending(), 2000);
  redraws.push(() => void pollPending());

  settingRow(
    "Devices waiting to connect",
    "A device that has asked to pair appears here with the code it is showing. Check the code matches the one on the device, then Allow to hand it the token, or Deny to turn it away. Requests expire on their own after a few minutes.",
    waitingWrap
  );

  // Who is there.
  //
  // There is no account behind any of this - the token is the only
  // credential - so this says what the connection shows and nothing
  // more: where it came from, what the browser claims to be, what it is
  // watching, whether it has typed. The claim and the address are both
  // shown, because the address is the half that can be checked.
  const whoWrap = document.createElement("div");
  whoWrap.className = "setting-stack";
  const whoList = document.createElement("div");
  whoList.className = "remote-who";
  const whoRefused = document.createElement("div");
  whoRefused.className = "setting-status";
  whoWrap.append(whoList, whoRefused);
  redraws.push(() => {
    const now = Date.now();
    whoList.textContent = "";
    const seen = (status as RemoteStatusLive).who ?? [];
    if (!remoteOn(config)) {
      const none = document.createElement("div");
      none.className = "setting-status";
      none.textContent = "Nothing can connect while this is off.";
      whoList.appendChild(none);
    } else if (!seen.length) {
      const none = document.createElement("div");
      none.className = "setting-status";
      none.textContent = "Nobody is connected.";
      whoList.appendChild(none);
    } else {
      for (const v of seen) {
        const line = document.createElement("div");
        line.className = "remote-who-line";
        line.textContent = describeViewer(v, now);
        whoList.appendChild(line);
      }
    }
    whoRefused.textContent = describeRefused((status as RemoteStatusLive).refused, now);
  });
  settingRow(
    "Connected now",
    "Anyone holding the token is allowed in, so this cannot say who somebody is — only where they connected from and what their browser says it is. Regenerating the token above disconnects everything immediately.",
    whoWrap
  );

  // The badge polls this already; the page listens in rather than
  // starting a second clock of its own.
  onRemoteStatus = (st) => {
    status = st;
    redraw();
  };

  redraw();
}

function buildShortcutsSection() {
  settingsSection("Keyboard shortcuts");
  for (const group of SHORTCUTS) {
    for (const s of group.items) {
      const keys = document.createElement("div");
      keys.className = "kbd-keys";
      // Split on + so each key is its own cap, but leave "Ctrl+1 … Ctrl+8"
      // and arrow clusters alone - they read as one thing.
      for (const part of s.keys.split("+")) {
        const k = document.createElement("kbd");
        k.textContent = part;
        keys.appendChild(k);
      }
      settingRow(s.what, s.only ? `${group.title} — ${s.only}` : group.title, keys);
    }
  }
}

/// Say a newer build exists, without getting in the way.
///
/// Deliberately a dot on the settings button rather than anything in the
/// tab row: the row's contents decide where every tab sits, and the visual
/// scenes click tabs by coordinate. A notice that shifted them would break
/// tests that have nothing to do with updating. The dot is absolutely
/// positioned and changes no layout at all.
///
/// Nothing installs itself. An update that arrives while you are working
/// is the one thing worse than an update you have to ask for.
async function announceUpdate() {
  // After the window has settled: restoring sessions matters more than
  // this, and the check costs a network round trip.
  await new Promise((r) => window.setTimeout(r, 5000));
  let found: UpdateVersion | null = null;
  try {
    found = await invoke<UpdateVersion | null>("update_check");
  } catch {
    return; // offline, rate-limited, or not an updatable build
  }
  if (!found) return;
  // A dot the user cleared stays cleared until something newer than what
  // they cleared shows up — dismissing silences this update, not updating.
  if (found.version === config.update_dismissed) return;
  const btn = document.getElementById("settingsbtn");
  if (!btn) return;
  btn.classList.add("has-update");
  btn.title = `Version ${found.version} is available — click to see it, or to clear this dot`;
  // Kept on the button so the "clear the reminder" control in Settings can
  // silence this exact version without a second network check.
  btn.dataset.updateVersion = found.version;
  logUi("update.available", { version: found.version, tag: found.tag });
}

async function buildUpdatesSection() {
  let status: UpdateStatus;
  try {
    status = await invoke<UpdateStatus>("update_status");
  } catch {
    return;
  }
  settingsSection("Updates");
  // Built after the page was grouped: file it on its page once the rows
  // below are in. A microtask, so it runs whichever way the section ends -
  // a Store install returns early - and before the next await, so a jump
  // waiting on its heading (polled on a timer) finds it on its page.
  queueMicrotask(() => {
    groupSettingsList();
    buildSettingsTabs();
    filterSettings();
  });

  const where = document.createElement("div");
  where.className = "setting-status";
  const chan = status.channel ? ` (${status.channel} channel)` : "";
  where.textContent = `Running ${status.version}${chan}.`;
  settingRow("This build", "", where);

  // Clear the update reminder — the dot on the gear. Only offered while it
  // is actually showing. Dismissing silences this version; the dot comes
  // back only when something newer than it ships, so it never means "never
  // tell me about updates".
  const updBtn = document.getElementById("settingsbtn");
  if (updBtn?.classList.contains("has-update")) {
    const dwrap = document.createElement("div");
    dwrap.className = "setting-stack";
    const dbtn = document.createElement("button");
    dbtn.className = "set-control";
    dbtn.textContent = "Clear the reminder";
    const dnote = document.createElement("div");
    dnote.className = "setting-status";
    dnote.textContent = "Removes the dot until a version newer than this one is out.";
    dbtn.addEventListener("click", () => {
      config.update_dismissed = updBtn.dataset.updateVersion || status.version;
      saveConfig();
      updBtn.classList.remove("has-update");
      updBtn.title = "Settings";
      delete updBtn.dataset.updateVersion;
      dbtn.textContent = "Cleared";
      dbtn.disabled = true;
      dnote.textContent = "The dot is gone until a newer version ships.";
    });
    dwrap.append(dbtn, dnote);
    settingRow("Update reminder", "The dot on the gear when a newer version is out.", dwrap);
  }

  if (!status.supported) {
    // A packaged install cannot run an MSI over itself - that is a second
    // copy under a different identity - so it does not offer that button.
    // But it can do the two things that were missing, and that left a Store
    // user sitting on an old version with no way to know: say a newer one
    // shipped, and open the Store to it in one click. Closing to update
    // keeps the shells, so the reassurance goes here where it is read.
    const wrap = document.createElement("div");
    wrap.className = "setting-stack";
    const note = document.createElement("div");
    note.className = "setting-status";
    note.textContent =
      "Installed from the Microsoft Store, so the Store applies updates. " +
      "Closing GTerminal keeps your shells running — they come back, with their scrollback and folder, when you reopen.";
    const line = document.createElement("div");
    line.className = "setting-status";
    line.textContent = "Checking for a newer version…";
    wrap.append(note, line);

    const openStore = async () => {
      const pfn = await invoke<string | null>("package_family_name").catch(() => null);
      // The app's own Store page by package family name, where an Update
      // button appears when one is pending; the downloads-and-updates list
      // is the fallback when the identity is somehow unavailable.
      const url = pfn ? `ms-windows-store://pdp/?PFN=${pfn}` : "ms-windows-store://downloadsandupdates";
      void openUrl(url).catch(() => {});
    };
    const storeButton = (label: string) => {
      const b = document.createElement("button");
      b.className = "set-control";
      b.textContent = label;
      b.addEventListener("click", () => void openStore());
      return b;
    };

    void invoke<UpdateVersion | null>("update_check")
      .then((found) => {
        if (found) {
          line.textContent = `Version ${found.version} is available — you are on ${status.version}.`;
          wrap.append(storeButton("Update in Microsoft Store"));
          logUi("update.available", { version: found.version, tag: found.tag, packaged: true });
        } else {
          line.textContent = `You are on the latest version (${status.version}).`;
        }
      })
      .catch(() => {
        // Offer the Store anyway, so it stays one click even when the
        // check itself could not reach the release list.
        line.textContent = "Could not check for a newer version just now.";
        wrap.append(storeButton("Open in Microsoft Store"));
      });

    settingRow("Updating", "", wrap);
    return;
  }

  settingRow(
    "Update automatically",
    "Check for a newer version on startup and offer it. Pinning a version below turns this off for as long as the pin is there.",
    mkSelect([["on", "On"], ["off", "Off"]], status.auto ? "on" : "off", (v) => {
      config.update_auto = v === "on";
      saveConfig();
    })
  );

  const list = document.createElement("div");
  list.className = "setting-stack";
  const state = document.createElement("div");
  state.className = "setting-status";
  state.textContent = "Loading versions…";
  const rows = document.createElement("div");
  rows.className = "update-list";
  list.append(state, rows);

  const render = (versions: UpdateVersion[], pinned: string) => {
    rows.innerHTML = "";
    if (!versions.length) {
      state.textContent = "No published versions with an installer were found.";
      return;
    }
    state.textContent = pinned
      ? `Pinned to ${pinned} — nothing will replace it until you unpin.`
      : `${versions.length} version(s) published. Installing an older one is how you get back.`;
    for (const v of versions) {
      const row = document.createElement("div");
      row.className = "update-row";
      const label = document.createElement("span");
      label.className = "update-ver";
      const isCurrent = v.relation === "current";
      label.textContent = v.version + (v.prerelease ? " (pre-release)" : "");
      if (isCurrent) label.classList.add("current");
      const when = document.createElement("span");
      when.className = "update-when";
      when.textContent = (v.published_at || "").slice(0, 10);
      const act = document.createElement("button");
      act.className = "set-control";
      if (isCurrent) {
        act.textContent = pinned ? "Unpin" : "Pin";
        act.title = pinned
          ? "Stop holding this version"
          : "Hold this version — updates will not replace it";
        act.addEventListener("click", () => {
          const next = pinned ? "" : status.version;
          config.update_pin = next;
          saveConfig();
          render(versions, next);
        });
      } else {
        act.textContent = v.relation === "older" ? "Go back to this" : "Install";
        act.addEventListener("click", () => void installVersion(v, act));
      }
      row.append(label, when, act);
      rows.appendChild(row);
    }
  };

  settingRow(
    "Versions",
    "Every published build with an installer. Installing runs its MSI and restarts the window; the daemon keeps your sessions running across it.",
    list
  );

  try {
    const versions = await invoke<UpdateVersion[]>("update_versions");
    render(versions, status.pinned);
  } catch (e) {
    state.textContent = `Could not reach the version list: ${e}`;
  }
}

async function installVersion(v: UpdateVersion, btn: HTMLButtonElement) {
  const was = btn.textContent;
  btn.disabled = true;
  btn.textContent = "Downloading…";
  try {
    await invoke("update_install", { tag: v.tag });
    btn.textContent = "Installing…";
  } catch (e) {
    btn.disabled = false;
    btn.textContent = was;
    alert(`Could not install ${v.version}: ${e}`);
  }
}

function buildSettingsPage() {
  // Conditional rows rebuild the page; keep the scroll position stable.
  const scroller = settingsScroller()!;
  const scrollAt = scroller.scrollTop;
  settingsList.innerHTML = "";
  const changed = () => {
    applyAppearance();
    saveConfig();
  };
  // Native file/folder picker attached to a text input: picking fills
  // the input and fires its change handler; typing still works.
  const browseInto = async (
    input: HTMLInputElement,
    folder: boolean,
    filters?: { name: string; extensions: string[] }[]
  ) => {
    const picked = await openDialog({ directory: folder, multiple: false, filters }).catch(() => null);
    if (typeof picked === "string" && picked) {
      input.value = picked;
      input.dispatchEvent(new Event("change"));
    }
  };
  // Compact text input used by every multi-column row block below.
  const mkTplInput = (ph: string, value: string, onChange: (v: string) => void) => {
    const input = document.createElement("input");
    input.className = "set-control";
    input.type = "text";
    input.placeholder = ph;
    input.value = value;
    input.addEventListener("change", () => onChange(input.value.trim()));
    return input;
  };
  const withBrowse = (
    input: HTMLInputElement,
    folder: boolean,
    filters?: { name: string; extensions: string[] }[]
  ) => {
    const wrap = document.createElement("div");
    wrap.className = "path-wrap";
    const btn = document.createElement("button");
    btn.className = "set-btn";
    btn.textContent = "Browse…";
    btn.addEventListener("click", () => void browseInto(input, folder, filters));
    wrap.append(input, btn);
    return wrap;
  };

  settingsSection("Theme");

  const themeSel = mkThemeSelect(
    themeKey,
    (v) => {
      applyTheme(v);
      buildSettingsPage();
      // The rebuild replaced the select; put keyboard focus back on the
      // new one so arrow keys keep previewing themes.
      (settingsList.querySelector('select[data-role="theme"]') as HTMLSelectElement | null)?.focus();
    }
  );
  themeSel.dataset.role = "theme";
  settingRow(
    "Theme",
    "Colors, plus each theme's default font, spacing, and cursor personality. Focus the dropdown and use Up/Down to preview.",
    themeSel
  );

  // Custom themes: base + color/font overrides, editable in place.
  const ctInput = (ph: string, value: string, onChange: (v: string) => void) => {
    const input = document.createElement("input");
    input.className = "set-control";
    input.type = "text";
    input.placeholder = ph;
    input.value = value;
    input.addEventListener("change", () => onChange(input.value.trim()));
    return input;
  };
  const ctColor = (value: string, title: string, onChange: (v: string) => void) => {
    const input = document.createElement("input");
    input.className = "ct-color";
    input.type = "color";
    input.title = title;
    input.value = value;
    input.addEventListener("change", () => onChange(input.value));
    return input;
  };
  const ctCommit = (reopen = true) => {
    saveConfig();
    registerCustomThemes();
    if (THEMES[themeKey] === undefined) applyTheme("one-dark");
    else if (themeKey.startsWith("custom-")) applyTheme(themeKey);
    if (reopen) buildSettingsPage();
  };
  const ctBlock = document.createElement("div");
  ctBlock.className = "tpl-list";
  (config.custom_themes ?? []).forEach((ct, i) => {
    const row = document.createElement("div");
    row.className = "tpl-row ct-row";
    const base = THEMES[ct.base ?? "one-dark"] ?? THEMES["one-dark"];
    const name = ctInput("Name", ct.name, (v) => {
      ct.name = v || `Custom ${i + 1}`;
      ctCommit();
    });
    const baseSel = mkSelect(
      builtinThemeKeys.map((k) => [k, THEMES[k].label] as [string, string]),
      ct.base ?? "one-dark",
      (v) => {
        ct.base = v;
        ctCommit();
      }
    );
    const bgC = ctColor(ct.bg ?? base.xterm.background!, "Background color", (v) => {
      ct.bg = v;
      ctCommit();
    });
    const fgC = ctColor(ct.fg ?? base.xterm.foreground!, "Text color", (v) => {
      ct.fg = v;
      ctCommit();
    });
    const acC = ctColor(ct.accent ?? base.xterm.blue!, "Accent color", (v) => {
      ct.accent = v;
      ctCommit();
    });
    const use = document.createElement("button");
    use.className = "set-btn";
    use.textContent = themeKey === `custom-${i}` ? "Active" : "Use";
    use.addEventListener("click", () => {
      applyTheme(`custom-${i}`);
      buildSettingsPage();
    });
    const del = document.createElement("button");
    del.className = "tpl-del";
    del.textContent = "✕";
    del.title = "Remove custom theme";
    del.addEventListener("click", () => {
      config.custom_themes!.splice(i, 1);
      if (!config.custom_themes!.length) config.custom_themes = undefined;
      // Keys shift down past the removed index; keep the active theme.
      const m = /^custom-(\d+)$/.exec(themeKey);
      if (m) {
        const idx = Number(m[1]);
        if (idx === i) themeKey = "one-dark";
        else if (idx > i) themeKey = `custom-${idx - 1}`;
      }
      saveConfig();
      registerCustomThemes();
      applyTheme(THEMES[themeKey] ? themeKey : "one-dark");
      buildSettingsPage();
    });
    row.append(name, baseSel, bgC, fgC, acC, use, del);
    ctBlock.appendChild(row);
  });
  const ctAdd = document.createElement("button");
  ctAdd.className = "set-btn";
  ctAdd.textContent = "+ New theme from current";
  ctAdd.addEventListener("click", () => {
    const cur = currentTheme();
    const curBase = /^custom-(\d+)$/.test(themeKey)
      ? config.custom_themes?.[Number(/^custom-(\d+)$/.exec(themeKey)![1])]?.base ?? "one-dark"
      : themeKey;
    config.custom_themes = [
      ...(config.custom_themes ?? []),
      {
        name: `My ${cur.label}`,
        base: curBase,
        bg: cur.xterm.background,
        fg: cur.xterm.foreground,
        accent: cur.xterm.blue,
      },
    ];
    ctCommit();
  });
  ctBlock.appendChild(ctAdd);
  settingRow(
    "Custom themes",
    "Your own themes: pick a built-in as the base, then override background, text, and accent colors. Changing the background swaps the base's art for a flat color.",
    ctBlock
  );
  settingsSection("Text");
  settingRow(
    "Font",
    "Overrides the theme's font for all terminals.",
    mkSelect(
      [
        ["", "Theme default"],
        ['"Cascadia Mono", Consolas, monospace', "Cascadia Mono"],
        ['"Cascadia Code", "Cascadia Mono", monospace', "Cascadia Code"],
        ["Consolas, monospace", "Consolas"],
        ['"Lucida Console", monospace', "Lucida Console"],
        ['"Courier New", monospace', "Courier New"],
      ],
      config.font_family ?? "",
      (v) => {
        config.font_family = v || undefined;
        changed();
      }
    )
  );
  settingRow(
    "Font size",
    "Terminal text size in pixels.",
    mkNumber(effFontSize(), 9, 24, (v) => {
      config.font_size = v;
      changed();
    })
  );
  settingRow(
    "Line height",
    "Vertical spacing between terminal lines.",
    mkSelect(
      [["", "Theme default"], ["1", "1.0"], ["1.1", "1.1"], ["1.2", "1.2"], ["1.3", "1.3"], ["1.4", "1.4"]],
      config.line_height ? String(config.line_height) : "",
      (v) => {
        config.line_height = v ? Number(v) : undefined;
        changed();
      }
    )
  );
  settingRow(
    "Cursor style",
    "Bar is the Windows Terminal look; block is classic.",
    mkSelect(
      [["", "Theme default"], ["bar", "Bar"], ["block", "Block"], ["underline", "Underline"]],
      config.cursor_style ?? "",
      (v) => {
        config.cursor_style = (v || undefined) as CursorStyle | undefined;
        changed();
      }
    )
  );
  settingRow(
    "Cursor blink",
    "Whether the terminal cursor blinks.",
    mkSelect([["on", "On"], ["off", "Off"]], effCursorBlink() ? "on" : "off", (v) => {
      config.cursor_blink = v === "on";
      changed();
    })
  );
  settingsSection("Tabs");
  settingRow(
    "Tab width (px)",
    "Maximum width of tabs in the tab bar. Ctrl+scroll over the tab bar also resizes. Dragging one tab's edge sizes just that tab.",
    mkNumber(config.tab_width ?? 220, 110, 400, (v) => {
      config.tab_width = v;
      changed();
    })
  );
  const bgStyle = config.bg_style ?? "theme";
  settingsSection("Background");
  settingRow(
    "Background",
    "Each theme ships its own background art (the default). New tabs render transparently over it; already-open tabs keep a solid background until reopened.",
    mkSelect(
      [
        ["theme", "Theme default"],
        ["none", "Plain color"],
        ["aurora", "Aurora"],
        ["nebula", "Nebula"],
        ["grid", "Synth grid"],
        ["custom", "Custom image"],
      ],
      bgStyle,
      (v) => {
        config.bg_style = v === "theme" ? undefined : v;
        changed();
        buildSettingsPage(); // image/dim rows only show when relevant
      }
    )
  );
  if (bgStyle === "custom") {
    const bgInput = document.createElement("input");
    bgInput.className = "set-control set-wide";
    bgInput.type = "text";
    bgInput.placeholder = "C:\\path\\to\\image.jpg or https://…";
    bgInput.value = config.bg_image ?? "";
    bgInput.addEventListener("change", () => {
      config.bg_image = bgInput.value.trim() || undefined;
      changed();
    });
    settingRow(
      "Background image",
      "Local image file or URL.",
      withBrowse(bgInput, false, [
        { name: "Images", extensions: ["png", "jpg", "jpeg", "gif", "webp", "bmp"] },
      ])
    );
  }
  if (["aurora", "nebula", "grid", "custom"].includes(bgStyle)) {
    settingRow(
      "Background dim (%)",
      "How strongly the theme color covers the background — higher keeps text more readable.",
      mkNumber(config.bg_dim ?? 50, 0, 95, (v) => {
        config.bg_dim = v;
        changed();
      })
    );
  }
  if (bgStyle !== "none") {
    const themeDefault = currentTheme().transparency ?? 100;
    settingRow(
      "Background transparency (%)",
      `How much the background shows through the terminal itself. 100 = fully see-through cells, 0 = solid terminal background. Each theme sets its own default (${themeDefault}% here) — busier art veils itself more; set it back to that value to follow the theme again.`,
      mkNumber(effTransparency(), 0, 100, (v) => {
        config.bg_transparency = v === themeDefault ? undefined : v;
        changed();
      })
    );
  }

  settingsSection("Terminal");
  settingRow(
    "Decoration gutter",
    "The narrow strip down the right edge marking failed commands and find matches. Turn it off if a full-screen program (Claude Code, Agency, vim) stops redrawing — it is the extra layer the terminal has to draw. Takes effect for tabs opened afterwards.",
    mkSelect(
      [["on", "Show"], ["off", "Hide"]],
      config.overview_ruler === false ? "off" : "on",
      (v) => {
        config.overview_ruler = v === "on";
        saveConfig();
      }
    )
  );
  settingsSection("Tabs");
  settingsRow_TabHide();

  settingsSection("Window");
  if (gpuiAvailable || config.window_engine === "gpui") {
    settingRow(
      "Window engine",
      "Which window GTerminal opens. New is a native window drawn on the GPU: it starts about three times faster and uses about a quarter of the memory. It is new, so if something is missing or wrong, switch back here (or start GTerminal with --classic). Your terminals carry over either way: both windows attach to the same background sessions. Takes effect the next time GTerminal starts.",
      mkSelect(
        [
          ["classic", "Classic"],
          ["gpui", "New (GPU)"],
        ],
        config.window_engine === "gpui" ? "gpui" : "classic",
        (v) => {
          config.window_engine = v;
          changed();
        }
      )
    );
  }
  settingRow(
    "When you close",
    "What the × does with your terminals. Hide to tray keeps the app running (nothing stops) and keeps the summon hotkey working. The others quit the app: Keep them running leaves the shells alive in the background to reattach next launch; Close but remember ends them but reopens the same folders next time; Close them ends and forgets. This is the default only — you are asked each time unless you turn that off below.",
    mkSelect(
      [
        ["hide", "Hide to tray"],
        ["keep", "Keep them running"],
        ["remember", "Close but remember"],
        ["close", "Close them"],
      ],
      closeMode(),
      (v) => {
        config.close_action = v;
        changed();
      }
    )
  );
  settingRow(
    "Confirm before closing",
    "Ask what to do with running terminals before the window closes, so a misclick cannot end a build you are watching. The choice above is the one pre-selected — one Enter to confirm. Turn this off for a silent close that just does the default.",
    mkSelect([["on", "On"], ["off", "Off"]], config.close_confirm !== false ? "on" : "off", (v) => {
      config.close_confirm = v === "on";
      changed();
    })
  );
  settingRow(
    "Ask which terminals to restore",
    "On start-up, when there are more than a few sessions to bring back, ask which ones instead of restoring them all. Restoring is not free — each one attaches, replays its scrollback and refits — so past a handful it is a wait worth having a say in. Anything you leave out keeps running and can be reopened from the sidebar.",
    mkSelect([["on", "On"], ["off", "Off"]], config.restore_prompt !== false ? "on" : "off", (v) => {
      config.restore_prompt = v === "on";
      changed();
    })
  );
  settingRow(
    "Ask when more than",
    "How many sessions it takes before that question is worth asking.",
    mkNumber(restorePromptAt(), 1, 50, (v) => {
      config.restore_prompt_at = v;
      changed();
    })
  );
  settingRow(
    "Summon animation",
    "Fade the window in when it is summoned, and out when it hides. Appearing and vanishing instantly reads as a glitch; a short fade says the window went somewhere. Off makes it instant.",
    mkSelect(
      [["fade", "Fade"], ["none", "Instant"]],
      config.summon_animation === "none" ? "none" : "fade",
      (v) => {
        config.summon_animation = v;
        changed();
      }
    )
  );
  settingRow(
    "Summon hotkey",
    "Press this from anywhere in Windows to bring GTerminal to the front, and again to send it away. Set it by pressing the combination, or pick one from the list — Windows keeps a few combinations to itself (Alt+Space opens a window's system menu) and never lets the app see them, so those have to be chosen rather than pressed.",
    mkHotkeyPicker()
  );
  settingsSection("Keys");
  settingRow(
    "Ctrl+F finds",
    "Open the find bar with Ctrl+F as well as Ctrl+Shift+F. Full-screen programs still receive the key, where it pages forward in vim and less.",
    mkSelect([["on", "On"], ["off", "Off"]], effCtrlFFind() ? "on" : "off", (v) => {
      config.ctrl_f_find = v === "on";
      changed();
    })
  );
  settingsSection("Terminal");
  settingRow(
    "Renderer",
    "WebGL draws the terminal on the GPU and is what every tab uses. DOM is the fallback: much slower, and only worth reaching for if this machine's driver makes a mess of the GPU one - characters in the wrong place, a screen that stops repainting. The pane menu's diagnostics say which one a tab actually got, since WebGL can also fail on its own and fall back without asking.",
    mkSelect([["auto", "WebGL"], ["dom", "DOM"]], effRenderer(), (v) => {
      config.renderer = v;
      changed();
      applyAppearance();
    })
  );
  settingsSection("Agents");
  settingRow(
    "Agent status",
    "A mark on the tab saying what a coding agent in it is doing: working, finished, or waiting for you - a permission it needs, a question it asked. Agents report it through their hooks, so this needs them set up as well; on its own it changes nothing. A finished mark clears once you have looked at the tab.",
    mkSelect([["off", "Off"], ["on", "On"]], agentStatusEnabled(config) ? "on" : "off", (v) => {
      config.agent_status = v === "on";
      changed();
      renderAgentBadges();
      markAgentsSeen();
    })
  );
  settingRow(
    "Tell me when an agent needs me",
    "A toast when an agent starts waiting for you or finishes its turn, unless you are looking at its tab. Needs Agent status on.",
    mkSelect([["on", "On"], ["off", "Off"]], config.agent_notify === false ? "off" : "on", (v) => {
      config.agent_notify = v === "on" ? undefined : false;
      changed();
    })
  );
  settingRow(
    "Claude Code hooks",
    "What tells the tab what Claude is doing. Installed as a Claude Code plugin of GTerminal's own: GTerminal never edits your settings or your own hooks, and removing it takes it all out. Outside GTerminal the hooks do nothing.",
    agentHooksControl("claude")
  );
  settingRow(
    "Hermes Agent hooks",
    "What tells the tab what Hermes is doing. Installed as a Hermes plugin of GTerminal's own: GTerminal never edits your config.yaml or your own hooks, and removing it takes it all out. It passes on only what state Hermes is in, never your prompts. Outside GTerminal it does nothing.",
    agentHooksControl("hermes")
  );
  settingRow(
    "Repo and branch on sessions",
    "Each session in a git repository shows its branch and how many files it has changed, in the sidebar and in its tab's tooltip. A task's (New agent task, on the + menu) is marked, and its tab shows its count. Asked of git every few seconds, only for open tabs.",
    mkSelect([["on", "On"], ["off", "Off"]], gitOn() ? "on" : "off", (v) => {
      config.git_info = v === "on" ? undefined : false;
      changed();
      if (!gitOn()) gitInfos.clear();
      renderGitOnTabs();
      refreshChrome();
    })
  );
  settingsSection("Notifications");
  settingRow(
    "Say when a long command finishes",
    "A toast when a command that ran for a while finishes and the window is not the one you are looking at. Off by default: a terminal that says something every time a prompt comes back is one whose notifications get turned off within the hour, and then the one that mattered is missed with the rest.",
    mkSelect([["off", "Off"], ["on", "On"]], config.notify_done === true ? "on" : "off", (v) => {
      config.notify_done = v === "on";
      changed();
    })
  );
  settingRow(
    "…after this long",
    "How long a command has to run before finishing is worth saying. Shorter than this and it fires for commands you sat and watched, which is the fastest way to learn to ignore it.",
    mkNumber(
      config.notify_after_seconds ?? DEFAULT_NOTIFY_AFTER_SECONDS,
      5,
      3600,
      (v) => {
        config.notify_after_seconds = v;
        changed();
      }
    )
  );
  settingRow(
    "…even when you are looking at it",
    "Normally nothing is said while the window is on screen and in front, because the prompt coming back has already said it. Turn this on to be told anyway.",
    mkSelect(
      [["off", "Only when away"], ["on", "Always"]],
      config.notify_when_focused === true ? "on" : "off",
      (v) => {
        config.notify_when_focused = v === "on";
        changed();
      }
    )
  );
  settingsSection("Terminal");
  settingRow(
    "Clickable file paths",
    "Click a path in the output — `src/main.ts:4821`, a stack trace, a compiler error — to open it where it is. Only offered for paths that exist, checked against the shell's current folder when the tool printed a relative one.",
    mkSelect([["on", "On"], ["off", "Off"]], config.file_links !== false ? "on" : "off", (v) => {
      config.file_links = v === "on";
      changed();
    })
  );
  settingRow(
    "…opened with",
    "The command to run. {file}, {line} and {col} are filled in and everything else is passed through, so an editor nobody here has heard of needs its own flags rather than support. It is run directly, not through a shell, so a path with a space in it needs no quoting.",
    mkText(config.editor_command ?? DEFAULT_EDITOR_COMMAND, (v) => {
      config.editor_command = v;
      changed();
    })
  );
  settingRow(
    "Pictures in the terminal",
    "Let programs draw images (sixel) — charts, previews, the occasional cat. It has no effect today: Windows drops pictures on the way from the program to this window, so turning it on only makes programs stop offering their text fallback and draw nothing instead. Here for the day that changes.",
    mkSelect([["on", "On"], ["off", "Off"]], config.images === true ? "on" : "off", (v) => {
      config.images = v === "on";
      changed();
    })
  );
  settingRow(
    "…and how much to keep",
    "Megabytes of decoded image per tab. Pictures are held as raw pixels, so this is the real cost of them; the oldest are dropped when the budget is full, and a dropped one leaves a marker rather than a hole.",
    mkNumber(imageStorageMb(config), 1, 256, (v) => {
      config.images_storage_mb = v;
      changed();
    })
  );
  settingsSection("Mouse");
  settingRow(
    "Copy on select",
    "Whatever you select is copied as you select it — the other half of QuickEdit, for hands that arrived from conhost. Off by default because it overwrites the clipboard on every drag. Selections made this way are not added to the clipboard history, which would otherwise fill with the half-selections a hand makes on the way to the one it wanted.",
    mkSelect([["off", "Off"], ["on", "On"]], config.copy_on_select === true ? "on" : "off", (v) => {
      config.copy_on_select = v === "on";
      changed();
    })
  );
  settingRow(
    "Right-click",
    "What the right button does in a pane. Menu offers copy, paste, the clipboard history and the rest. Paste is the console's own behaviour — copy the selection if there is one, paste if there is not — which is what conhost with QuickEdit and Windows Terminal both do, and what most hands coming from either already expect. Shift+right-click opens the menu either way, so nothing is out of reach.",
    mkSelect([["menu", "Menu"], ["paste", "Copy / paste"]], effRightClick(), (v) => {
      config.right_click = v;
      changed();
    })
  );
  settingsSection("Keys");
  settingRow(
    "Ctrl+V pastes",
    "Paste with Ctrl+V as well as Ctrl+Shift+V. Most shells never implement Ctrl+V themselves — bash reads it as quoted-insert, cmd ignores it, PowerShell only pastes in its Windows edit mode — so without this, whether Ctrl+V works depends on the shell. Full-screen programs still receive the key, where it means vim's visual block.",
    mkSelect([["on", "On"], ["off", "Off"]], effCtrlVPaste() ? "on" : "off", (v) => {
      config.ctrl_v_paste = v === "on";
      changed();
    })
  );
  settingsSection("Paste");
  settingRow(
    "Warn before big pastes",
    "Show what is about to be pasted, and how much of it, before it goes into the terminal. Multiple lines can run as multiple commands — under cmd, which has no bracketed paste, they run the moment they arrive.",
    mkSelect([["on", "On"], ["off", "Off"]], config.paste_warn !== false ? "on" : "off", (v) => {
      config.paste_warn = v === "on";
      changed();
    })
  );
  settingRow(
    "Warn at (lines)",
    "Pastes of this many lines or more ask first.",
    mkNumber(config.paste_warn_lines ?? 3, 2, 200, (v) => {
      config.paste_warn_lines = v;
      changed();
    })
  );
  settingRow(
    "Warn at (characters)",
    "Pastes this long ask first, however few lines they are.",
    mkNumber(config.paste_warn_chars ?? 2000, 100, 100000, (v) => {
      config.paste_warn_chars = v;
      changed();
    })
  );
  settingsSection("Terminal");
  settingRow(
    "Clickable links",
    "Ctrl+click URLs in terminal output to open them in your browser. Takes effect for sessions opened after the change.",
    mkSelect([["on", "On"], ["off", "Off"]], config.clickable_links !== false ? "on" : "off", (v) => {
      config.clickable_links = v === "on";
      changed();
    })
  );
  settingRow(
    "Terminal bell",
    "The beeping, off by default. Most of it is PowerShell's own bell — it rings on a tab-completion with no match, an unbound key, backspace at the start of a line — and the shell plays it directly, so only the shell can silence it. This sets that per session without touching your PowerShell profile, and applies to sessions started after the change. Flash washes the pane that rang instead of making a sound.",
    mkSelect(
      [["audible", "Beep"], ["visual", "Flash"], ["none", "Silent"]],
      config.bell ?? "none",
      (v) => {
        config.bell = v;
        changed();
      }
    )
  );

  settingsSection("Status bar");
  settingRow(
    "Status bar",
    "A thin strip of counters along the bottom. Ctrl+Shift+S toggles it; it stays visible in full screen. Click any item for detail.",
    mkSelect([["on", "On"], ["off", "Off"]], (config.status_bar ?? true) ? "on" : "off", (v) => {
      config.status_bar = v === "on";
      saveConfig();
      applyStatusBar();
    })
  );
  if (config.status_bar ?? true) {
    settingRow(
      "Refresh (ms)",
      "How often the counters resample. Command items keep their own slower cadence.",
      mkNumber(config.status_interval_ms ?? 2000, 250, 60000, (v) => {
        config.status_interval_ms = v;
        saveConfig();
        applyStatusBar();
      })
    );

    // Items: an ordered list; the select offers built-ins plus anything
    // defined below, so a new counter or command shows up here at once.
    const itemChoices = (): Array<[string, string]> => [
      ...Object.entries(STATUS_BUILTINS).map(([k, v]) => [k, v.label] as [string, string]),
      ...(config.status_perf ?? []).map((p) => [p.id, `${p.label || p.path} (counter)`] as [string, string]),
      ...(config.status_custom ?? []).map((c) => [c.id, `${c.label || c.command} (command)`] as [string, string]),
    ];
    const itemsBlock = document.createElement("div");
    itemsBlock.className = "tpl-list";
    const renderItems = () => {
      itemsBlock.innerHTML = "";
      const ids = statusItemIds();
      /// Move an item within the bar; out-of-range targets are no-ops so
      /// the end buttons simply do nothing rather than wrapping around.
      const move = (from: number, to: number) => {
        const next = [...statusItemIds()];
        if (to < 0 || to >= next.length) return;
        const [moved] = next.splice(from, 1);
        next.splice(to, 0, moved);
        config.status_items = next;
        saveConfig();
        applyStatusBar();
        renderItems();
      };
      ids.forEach((id, i) => {
        const row = document.createElement("div");
        row.className = "tpl-row sb-row";
        const sel = mkSelect(itemChoices(), id, (v) => {
          const next = [...statusItemIds()];
          next[i] = v;
          config.status_items = next;
          saveConfig();
          applyStatusBar();
          renderItems();
        });
        const up = document.createElement("button");
        up.className = "row-move";
        up.textContent = "↑";
        up.title = "Move left along the bar";
        up.disabled = i === 0;
        up.addEventListener("click", () => move(i, i - 1));
        const down = document.createElement("button");
        down.className = "row-move";
        down.textContent = "↓";
        down.title = "Move right along the bar";
        down.disabled = i === ids.length - 1;
        down.addEventListener("click", () => move(i, i + 1));
        const del = document.createElement("button");
        del.className = "tpl-del";
        del.textContent = "✕";
        del.title = "Remove from the bar";
        del.addEventListener("click", () => {
          config.status_items = statusItemIds().filter((_, j) => j !== i);
          saveConfig();
          applyStatusBar();
          renderItems();
        });
        row.append(sel, up, down, del);
        itemsBlock.appendChild(row);
      });
      const add = document.createElement("button");
      add.className = "set-btn";
      add.textContent = "+ Add item";
      add.addEventListener("click", () => {
        const first = itemChoices()[0]?.[0];
        if (!first) return;
        config.status_items = [...statusItemIds(), first];
        saveConfig();
        applyStatusBar();
        renderItems();
      });
      itemsBlock.appendChild(add);
    };
    renderItems();
    settingRow(
      "Items",
      "Shown left to right in this order — use ↑ and ↓ to rearrange. The bar splits around the middle of the list.",
      itemsBlock
    );

    // Performance counters: any PDH path this machine exposes.
    const perfBlock = document.createElement("div");
    perfBlock.className = "tpl-list";
    const renderPerf = () => {
      perfBlock.innerHTML = "";
      (config.status_perf ?? []).forEach((p, i) => {
        const row = document.createElement("div");
        row.className = "tpl-row perf-row";
        const label = mkTplInput("Label", p.label, (v) => {
          p.label = v;
          saveConfig();
          applyStatusBar();
        });
        const path = mkTplInput("\\Object(Instance)\\Counter", p.path, (v) => {
          p.path = v;
          saveConfig();
          applyStatusBar();
        });
        const fmt = mkSelect(
          [["raw", "Number"], ["int", "Integer"], ["pct", "Percent"], ["bytes", "Bytes"], ["rate", "Bytes/s"]],
          p.format ?? "raw",
          (v) => {
            p.format = v;
            saveConfig();
            applyStatusBar();
          }
        );
        const del = document.createElement("button");
        del.className = "tpl-del";
        del.textContent = "✕";
        del.addEventListener("click", () => {
          config.status_perf = (config.status_perf ?? []).filter((_, j) => j !== i);
          config.status_items = statusItemIds().filter((x) => x !== p.id);
          if (!config.status_perf.length) config.status_perf = undefined;
          saveConfig();
          applyStatusBar();
          buildSettingsPage();
        });
        row.append(label, path, fmt, del);
        perfBlock.appendChild(row);
      });
      const browse = document.createElement("button");
      browse.className = "set-btn";
      browse.textContent = "Browse counters…";
      browse.addEventListener("click", () => void openPerfBrowser());
      perfBlock.appendChild(browse);
    };
    renderPerf();
    settingRow(
      "Performance counters",
      "Any counter Windows exposes, read through PDH — the same source as Performance Monitor. Browse picks the object, instance, and counter for you.",
      perfBlock
    );

    // Command items: the no-rebuild escape hatch.
    const cmdBlock = document.createElement("div");
    cmdBlock.className = "tpl-list";
    const renderCmds = () => {
      cmdBlock.innerHTML = "";
      (config.status_custom ?? []).forEach((c, i) => {
        const row = document.createElement("div");
        row.className = "tpl-row cmd-row";
        const label = mkTplInput("Label", c.label, (v) => {
          c.label = v;
          saveConfig();
          applyStatusBar();
        });
        const command = mkTplInput("PowerShell command", c.command, (v) => {
          c.command = v;
          saveConfig();
          applyStatusBar();
        });
        // A bare number in a row of text fields tells you nothing, so it
        // carries its own unit.
        const every = document.createElement("label");
        every.className = "unit-field";
        every.title = "How often to run this command, in seconds";
        const everyPre = document.createElement("span");
        everyPre.textContent = "every";
        const everyNum = mkNumber(c.interval_s ?? 10, 2, 3600, (v) => {
          c.interval_s = v;
          saveConfig();
        });
        const everyPost = document.createElement("span");
        everyPost.textContent = "s";
        every.append(everyPre, everyNum, everyPost);
        const del = document.createElement("button");
        del.className = "tpl-del";
        del.textContent = "✕";
        del.addEventListener("click", () => {
          config.status_custom = (config.status_custom ?? []).filter((_, j) => j !== i);
          config.status_items = statusItemIds().filter((x) => x !== c.id);
          if (!config.status_custom.length) config.status_custom = undefined;
          saveConfig();
          applyStatusBar();
          buildSettingsPage();
        });
        row.append(label, command, every, del);
        cmdBlock.appendChild(row);
      });
      const add = document.createElement("button");
      add.className = "set-btn";
      add.textContent = "+ Add command";
      add.addEventListener("click", () => {
        const id = `cmd-${Date.now().toString(36)}`;
        config.status_custom = [
          ...(config.status_custom ?? []),
          { id, label: "branch", command: "git branch --show-current", interval_s: 10 },
        ];
        config.status_items = [...statusItemIds(), id];
        saveConfig();
        applyStatusBar();
        buildSettingsPage();
      });
      cmdBlock.appendChild(add);
    };
    renderCmds();
    settingRow(
      "Command items",
      "First line of a PowerShell command, on its own timer. Each one runs in the active tab's current working folder, so directory-sensitive commands like git report on whatever you're looking at. New items default to showing the current branch.",
      cmdBlock
    );
  }

  settingsSection("Tab titles");
  settingRow(
    "Title style",
    "How tabs are labeled automatically. Your renames and AI-picked titles always override this.",
    mkSelect(
      [
        ["smart", "Smart (program · folder, then directory)"],
        ["dir", "Directory name"],
        ["program", "Running program"],
        ["shelltitle", "Shell-reported title"],
        ["custom", "Custom template"],
      ],
      config.title_mode ?? "smart",
      (v) => {
        config.title_mode = v === "smart" ? undefined : v;
        saveConfig();
        updateLiveInfo();
        buildSettingsPage(); // template row only shows for Custom
      }
    )
  );
  if (config.title_mode === "custom") {
    const tplInput = document.createElement("input");
    tplInput.className = "set-control set-wide";
    tplInput.type = "text";
    tplInput.placeholder = "{program} · {folder}";
    tplInput.value = config.title_template ?? "";
    tplInput.addEventListener("change", () => {
      config.title_template = tplInput.value.trim() || undefined;
      saveConfig();
      updateLiveInfo();
    });
    settingRow(
      "Custom template",
      "Placeholders: {program} {folder} {parent} {path} {shell} {title}. Join parts with ·",
      tplInput
    );
  }

  settingsSection("Sessions");
  settingRow(
    "Default shell",
    "Shell for new tabs. Right-click the + button to open a one-off tab in a different shell.",
    mkSelect(shellChoices(), config.default_shell ?? "auto", (v) => {
      config.default_shell = v === "auto" ? undefined : v;
      saveConfig();
    })
  );
  const cwdInput = document.createElement("input");
  cwdInput.className = "set-control set-wide";
  cwdInput.type = "text";
  cwdInput.placeholder = "blank = home directory";
  cwdInput.value = config.default_cwd ?? "";
  cwdInput.addEventListener("change", () => {
    config.default_cwd = cwdInput.value.trim() || undefined;
    saveConfig();
  });
  settingRow(
    "Default directory",
    "New tabs start in this folder. Falls back to your home directory if the path doesn't exist.",
    withBrowse(cwdInput, true)
  );
  // Session templates: named presets combining shell, folder, and title.
  const tplBlock = document.createElement("div");
  tplBlock.className = "tpl-list";
  const renderTemplates = () => {
    tplBlock.innerHTML = "";
    (config.templates ?? []).forEach((t, i) => {
      const row = document.createElement("div");
      row.className = "tpl-row";
      const name = mkTplInput("Name", t.name, (v) => {
        t.name = v;
        saveConfig();
      });
      const shellSel = mkSelect(
        [["auto", "Default shell"], ...shellChoices().filter(([v]) => v !== "auto")],
        t.shell ?? "auto",
        (v) => {
          t.shell = v === "auto" ? undefined : v;
          saveConfig();
        }
      );
      const cwd = mkTplInput("Start folder (blank = default)", t.cwd ?? "", (v) => {
        t.cwd = v || undefined;
        saveConfig();
      });
      const cwdCell = document.createElement("div");
      cwdCell.className = "tpl-cell";
      const cwdBrowse = document.createElement("button");
      cwdBrowse.className = "browse-mini";
      cwdBrowse.textContent = "…";
      cwdBrowse.title = "Browse for a folder";
      cwdBrowse.addEventListener("click", () => void browseInto(cwd, true));
      cwdCell.append(cwd, cwdBrowse);
      const title = mkTplInput("Tab title (blank = automatic)", t.title ?? "", (v) => {
        t.title = v || undefined;
        saveConfig();
      });
      // The command, run once the shell is up. The daemon holds it
      // until the prompt hook reports a cwd, which is the moment the
      // shell can actually take input - typing it any earlier is typing
      // it into nothing.
      const command = mkTplInput("Run on open (blank = nothing)", t.command ?? "", (v) => {
        t.command = v.trim() || undefined;
        saveConfig();
      });
      const del = document.createElement("button");
      del.className = "tpl-del";
      del.textContent = "✕";
      del.title = "Remove template";
      del.addEventListener("click", () => {
        config.templates!.splice(i, 1);
        if (!config.templates!.length) config.templates = undefined;
        saveConfig();
        renderTemplates();
      });
      row.append(name, shellSel, cwdCell, title, command, del);
      tplBlock.appendChild(row);
    });
    const add = document.createElement("button");
    add.className = "set-btn";
    add.textContent = "+ Add template";
    add.addEventListener("click", () => {
      config.templates = [
        ...(config.templates ?? []),
        { name: `Template ${(config.templates?.length ?? 0) + 1}` },
      ];
      saveConfig();
      renderTemplates();
    });
    tplBlock.appendChild(add);
  };
  renderTemplates();
  settingRow(
    "Templates",
    "Named presets for new tabs — shell, start folder, tab title, and a command to run once the shell is up. Right-click the + button to open one. The command is executed, not just typed: a template called \"dev server\" that leaves you to press Enter is a template that did half the job.",
    tplBlock
  );

  // Workspaces: launch a preset group of templates from one shortcut.
  const wsBlock = document.createElement("div");
  wsBlock.className = "tpl-list";
  const renderWorkspaces = () => {
    wsBlock.innerHTML = "";
    (config.workspaces ?? []).forEach((w, i) => {
      const row = document.createElement("div");
      row.className = "tpl-row ws-row";
      const name = mkTplInput("Workspace name", w.name, (v) => {
        w.name = v;
        saveConfig();
      });
      const tpls = mkTplInput(
        "Templates, comma-separated",
        w.templates.join(", "),
        (v) => {
          w.templates = v.split(",").map((s) => s.trim()).filter(Boolean);
          saveConfig();
        }
      );
      const copy = document.createElement("button");
      copy.className = "set-btn";
      copy.textContent = "Copy cmd";
      copy.title = "Copies a command line for a shortcut that opens this workspace";
      copy.addEventListener("click", () => {
        const exe = launchInfo?.exe || "gterminal.exe";
        void copyToClipboard(`"${exe}" --workspace "${w.name}"`, "shortcut");
        copy.textContent = "Copied!";
        window.setTimeout(() => (copy.textContent = "Copy cmd"), 1200);
      });
      const saveBtn = document.createElement("button");
      saveBtn.className = "set-btn";
      saveBtn.textContent = "Save shortcut…";
      saveBtn.title = "Saves a ready-made shortcut (.lnk) that opens this workspace";
      saveBtn.addEventListener("click", async () => {
        const file = await saveDialog({
          defaultPath: `${w.name || "workspace"}.lnk`,
          filters: [{ name: "Shortcut", extensions: ["lnk"] }],
        }).catch(() => null);
        if (!file) return;
        try {
          await invoke("create_shortcut", { path: file, workspace: w.name });
          saveBtn.textContent = "Saved!";
        } catch {
          saveBtn.textContent = "Failed";
        }
        window.setTimeout(() => (saveBtn.textContent = "Save shortcut…"), 1500);
      });
      const del = document.createElement("button");
      del.className = "tpl-del";
      del.textContent = "✕";
      del.title = "Remove workspace";
      del.addEventListener("click", () => {
        config.workspaces!.splice(i, 1);
        if (!config.workspaces!.length) config.workspaces = undefined;
        saveConfig();
        renderWorkspaces();
      });
      row.append(name, tpls, copy, saveBtn, del);
      wsBlock.appendChild(row);
    });
    const add = document.createElement("button");
    add.className = "set-btn";
    add.textContent = "+ Add workspace";
    add.addEventListener("click", () => {
      config.workspaces = [
        ...(config.workspaces ?? []),
        { name: `Workspace ${(config.workspaces?.length ?? 0) + 1}`, templates: [] },
      ];
      saveConfig();
      renderWorkspaces();
    });
    wsBlock.appendChild(add);
  };
  renderWorkspaces();
  settingRow(
    "Workspaces",
    "A named set of templates opened together with `--workspace \"name\"` — Copy shortcut gives you the command line to paste into a desktop shortcut's Target.",
    wsBlock
  );
  settingRow(
    "Keep history (days)",
    "Every session's output is recorded and browsable from the ◷ button, even after the session dies. 0 disables recording.",
    mkNumber(config.history_days ?? 14, 0, 365, (v) => {
      config.history_days = v;
      saveConfig();
    })
  );
  settingRow(
    "Autocomplete suggestions",
    "Prediction for new PowerShell tabs. Smart modes add GTerminal's own suggestions — commands you've run in any session, ranked with a boost for the current folder — alongside PSReadLine's cross-app history. GTerminal-only modes suggest solely from what you've run here.",
    mkSelect(
      [
        ["shell", "Shell default"],
        ["inline", "Smart inline (history + GTerminal)"],
        ["list", "Smart dropdown (history + GTerminal)"],
        ["plugin-inline", "GTerminal only — inline"],
        ["plugin-list", "GTerminal only — dropdown"],
        ["off", "Off"],
      ],
      config.prediction ?? "shell",
      (v) => {
        config.prediction = v === "shell" ? undefined : v;
        saveConfig();
      }
    )
  );
  settingRow(
    "Undo window (minutes)",
    "Closed or exited sessions stay restorable this long before they actually die. 0 disables the grace period.",
    mkNumber(config.grace_minutes ?? 5, 0, 120, (v) => {
      config.grace_minutes = v;
      saveConfig();
    })
  );

  settingsSection("AI titles");
  const urlInput2 = document.createElement("input");
  urlInput2.className = "set-control set-wide";
  urlInput2.type = "text";
  urlInput2.placeholder = "blank = disabled";
  urlInput2.value = config.ai_base_url ?? "";
  urlInput2.addEventListener("change", () => {
    config.ai_base_url = urlInput2.value.trim() || undefined;
    saveConfig();
  });
  settingRow(
    "API endpoint",
    "Blank disables AI titles entirely — nothing is ever called. Set an Anthropic- or OpenAI-compatible base URL to enable.",
    urlInput2
  );
  settingRow(
    "API flavor",
    "Which request format the endpoint speaks.",
    mkSelect(
      [
        ["anthropic", "Anthropic-compatible"],
        ["openai", "OpenAI-compatible"],
      ],
      config.ai_flavor ?? "anthropic",
      (v) => {
        config.ai_flavor = v === "anthropic" ? undefined : v;
        saveConfig();
      }
    )
  );
  const keyInput = document.createElement("input");
  keyInput.className = "set-control set-wide";
  keyInput.type = "password";
  keyInput.placeholder = "optional";
  keyInput.value = config.ai_api_key ?? "";
  keyInput.addEventListener("change", () => {
    config.ai_api_key = keyInput.value.trim() || undefined;
    saveConfig();
  });
  settingRow(
    "API key",
    "Optional — local gateways often need none. Stored in config.json on this machine.",
    keyInput
  );
  const modelInput = document.createElement("input");
  modelInput.className = "set-control set-wide";
  modelInput.type = "text";
  modelInput.placeholder = "claude-opus-5";
  modelInput.value = config.ai_model ?? "";
  modelInput.addEventListener("change", () => {
    config.ai_model = modelInput.value.trim() || undefined;
    saveConfig();
  });
  settingRow(
    "Model",
    "Model ID your endpoint understands (e.g. claude-opus-5, or a local model name).",
    modelInput
  );
  settingRow(
    "Auto-titles",
    "Quietly names unnamed tabs from their activity, one tab every couple of minutes. Manual renames always win.",
    mkSelect(
      [["off", "Off"], ["on", "On"]],
      config.ai_auto_titles ? "on" : "off",
      (v) => {
        config.ai_auto_titles = v === "on";
        saveConfig();
      }
    )
  );


  settingsSection("Diagnostics");
  settingRow(
    "Log what this window does",
    "Errors only, by default: if the window throws, ui.log says so, and that line carries nothing about what you typed. Everything adds menus opening, what was chosen — or refused — and where each paste came from, which is what to turn on while chasing a bug. Sizes only either way: what you copied is never written down.",
    mkSelect(
      [["errors", "Errors only"], ["full", "Everything"], ["off", "Nothing"]],
      logLevel(config.ui_log),
      (v) => {
        config.ui_log = v as "off" | "errors" | "full";
        saveConfig();
      }
    )
  );
  settingRow(
    "Where the logs are",
    "ui.log is what this window did — menus, pastes, errors. history holds the session transcripts, and sessions holds the checkpoints that survive a restart.",
    (() => {
      const wrap = document.createElement("div");
      wrap.className = "setting-stack";
      const where = document.createElement("div");
      where.className = "setting-status";
      void invoke<string>("logs_path").then((p) => (where.textContent = p)).catch(() => {});
      const open = document.createElement("button");
      open.className = "set-control";
      open.textContent = "Open logs folder";
      open.addEventListener("click", () => void showLogsFolder(open));
      wrap.append(open, where);
      return wrap;
    })()
  );

  settingRow(
    "Rendering engine",
    "GTerminal's window is drawn by the WebView2 runtime — Chromium, kept current on your machine by Microsoft Edge.",
    (() => {
      const where = document.createElement("div");
      where.className = "setting-status";
      const major = chromiumMajor(navigator.userAgent);
      where.textContent =
        major == null
          ? "Version unknown."
          : major < MIN_WEBVIEW
            ? `Chromium ${major} — older than ${MIN_WEBVIEW}, some theming will not render correctly.`
            : `Chromium ${major}.`;
      return where;
    })()
  );
  settingRow(
    "Warn about an old engine",
    `Show a bar when the WebView2 runtime is older than Chromium ${MIN_WEBVIEW}, below which the app does not draw correctly. Turning it back on also clears a past dismissal.`,
    mkSelect([["on", "On"], ["off", "Off"]], config.warn_old_webview === false ? "off" : "on", (v) => {
      config.warn_old_webview = v === "on";
      if (v === "on") config.webview_warn_dismissed = undefined;
      saveConfig();
    })
  );
  buildRemoteSection();
  buildWeatherSection();
  buildShortcutsSection();
  buildUpdatesSection();

  settingsSection("About");
  const about = document.createElement("div");
  about.className = "about-block";
  const aboutApp = document.createElement("div");
  aboutApp.className = "about-app";
  aboutApp.textContent = "GTerminal";
  getVersion()
    .then((v) => (aboutApp.textContent = `GTerminal ${v}`))
    .catch(() => {});
  // Next to the version, because that is what someone reads out when
  // reporting a problem — and the next thing they are asked for is the
  // logs.
  const logsBtn = document.createElement("button");
  logsBtn.className = "set-control about-logs";
  logsBtn.textContent = "Open logs folder";
  logsBtn.title = "ui.log (what this window did), history (session transcripts), sessions (checkpoints)";
  logsBtn.addEventListener("click", () => void showLogsFolder(logsBtn));
  aboutApp.appendChild(logsBtn);
  const aboutBy = document.createElement("div");
  aboutBy.textContent = "Made by Gus Catalano";
  const aboutLinks = document.createElement("div");
  aboutLinks.className = "about-links";
  // Links must open in the system browser — a plain anchor would
  // navigate the webview itself.
  const mkLink = (label: string, url: string) => {
    const a = document.createElement("a");
    a.textContent = label;
    a.href = url;
    a.addEventListener("click", (e) => {
      e.preventDefault();
      openUrl(url).catch(() => {});
    });
    aboutLinks.appendChild(a);
  };
  mkLink("guscatalano.dev", "https://guscatalano.dev");
  mkLink("Source on GitHub", "https://github.com/guscatalano/GTerminal");
  about.append(aboutApp, aboutBy, aboutLinks);
  settingsList.appendChild(about);
  // Regroup the flat sections into pages, then draw the sidebar from them.
  // Order matters: the sidebar reads the pages the regroup just made.
  groupSettingsList();
  buildSettingsTabs();
  filterSettings(); // rebuilds (e.g. theme change) keep the active query
  scroller.scrollTop = scrollAt;
}

// ── status bar ──────────────────────────────────────────────────────────
// A thin strip of glanceable counters. Three ways to extend it:
//   1. add an entry to STATUS_BUILTINS below (needs a rebuild),
//   2. point a Performance counter item at any PDH path (no rebuild),
//   3. run a shell command on a timer (no rebuild).
// Everything the items read arrives in one StatusCtx per tick.

interface SystemStats {
  cpu_pct: number;
  mem_used: number;
  mem_total: number;
  page_used: number;
  page_total: number;
  disk_read_bps: number;
  disk_write_bps: number;
  disk_free: number;
  disk_total: number;
  battery_pct: number | null;
  battery_charging: boolean;
  battery_minutes: number | null;
  uptime_s: number;
  processes: number;
  threads: number;
  input: InputDelay | null;
  gpu: GpuStats | null;
  net: NetStats | null;
  remote: RemoteStats | null;
}

interface InputDelay {
  session_max_ms: number;
  process_max_ms: number;
  worst_process: string;
  available: boolean;
}

interface GpuStats {
  busy_pct: number;
  engines: Array<{ kind: string; pct: number }>;
  vram_used: number;
  shared_used: number;
  adapters: Array<{ name: string; driver: string; memory: number }>;
}

interface NetStats {
  rx_bps: number;
  tx_bps: number;
  iface: string;
  iface_count: number;
}

interface RemoteStats {
  is_remote: boolean;
  active_sessions: number;
  total_sessions: number;
  rtt_ms: number;
  bandwidth_kbps: number;
  loss_pct: number;
  fps: number;
  encode_ms: number;
  frames_skipped: number;
}

/// Frame pacing of this window, measured off the real render loop —
/// there is no system counter for "how smooth is this app". rAF is
/// throttled while the window is hidden, so this reads 0 when minimised.
const frameTimes: number[] = [];
function startFpsMeter() {
  let last = performance.now();
  const tick = (now: number) => {
    const dt = now - last;
    last = now;
    if (dt > 0 && dt < 1000) {
      frameTimes.push(dt);
      if (frameTimes.length > 90) frameTimes.shift();
    }
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}
function fpsNow(): number {
  if (!frameTimes.length) return 0;
  const avg = frameTimes.reduce((a, b) => a + b, 0) / frameTimes.length;
  return avg > 0 ? Math.round(1000 / avg) : 0;
}

interface WeatherReport {
  place: string;
  temp: number;
  feels_like: number;
  unit: string;
  humidity: number;
  wind: number;
  wind_unit: string;
  conditions: string;
  aqi: number | null;
  aqi_label: string;
  pm2_5: number | null;
  pm10: number | null;
  fetched_ms: number;
}

interface ClaudeModelUsage {
  model: string;
  input_tokens: number;
  output_tokens: number;
  cache_creation_tokens: number;
  cache_read_tokens: number;
  messages: number;
}

/// Mirrors claude_usage::Report in lib.rs. Today's input/output/cache
/// split comes from summing Claude Code's own JSONL transcripts, live.
/// `all_time_cost_usd` comes from a different, much less fresh file
/// (stats-cache.json) and is never scoped to today - see the Rust
/// module doc for why the two must not be blended into one figure.
interface ClaudeUsage {
  input_tokens: number;
  output_tokens: number;
  cache_creation_tokens: number;
  cache_read_tokens: number;
  messages: number;
  sessions: number;
  by_model: ClaudeModelUsage[];
  /// null when stats-cache.json is missing, unreadable, or has nothing
  /// to sum - the detail panel omits the cost row entirely rather than
  /// show a number with no visible age.
  all_time_cost_usd: number | null;
  /// The cache's own `lastComputedDate`, so the cost row can say how
  /// old it is. Meaningless (and typically empty) when
  /// all_time_cost_usd is null.
  cost_as_of: string;
}

interface StatusCtx {
  stats: SystemStats;
  perf: Record<string, number>;
  custom: Record<string, string>;
  /// Null until a postcode is set and the first fetch comes back. Nothing
  /// is requested without one - see PRIVACY.md.
  weather: WeatherReport | null;
  weatherError: string;
  /// Null until the first fetch comes back. Unlike weather this reads
  /// only a local file and needs no opt-in - see `ClaudeUsage.available`
  /// for whether that file existed and parsed.
  claude: ClaudeUsage | null;
  claudeError: string;
  /// Null until the first read comes back. `nowplayingFetched` tells a
  /// silent player ("nothing playing") apart from a first tick that has
  /// not answered yet — two states that must not read the same. Read
  /// locally from Windows' media controls; only polled while the item is
  /// on the bar, which is the opt-in. See PRIVACY.md.
  nowplaying: NowPlaying | null;
  nowplayingFetched: boolean;
}

interface StatusDetail {
  rows: Array<[string, string]>;
  /// Buttons that open a URL in the browser.
  links?: Array<{ label: string; url: string }>;
  /// Buttons that run a shell command (fire and forget).
  actions?: Array<{ label: string; cmd: string }>;
}

interface StatusItemDef {
  label: string;
  render: (c: StatusCtx) => string;
  detail?: (c: StatusCtx) => StatusDetail;
}


const STATUS_BUILTINS: Record<string, StatusItemDef> = {
  // The active tab's shell PID. Unlike every other item here it is about
  // the tab in focus rather than the machine, so it reads `activeId`
  // directly; the bar is refreshed on focus (focusPane) so it keeps up as
  // tabs change. It is how a person tells which process tree — which
  // `claude`, say — belongs to the tab they are looking at.
  shellpid: {
    label: "Shell PID",
    render: () => {
      const info = activeId !== null ? lastInfo.get(activeId) : undefined;
      return info?.pid ? `PID ${info.pid}` : "PID —";
    },
    detail: () => {
      const info = activeId !== null ? lastInfo.get(activeId) : undefined;
      const progs = (info?.running ?? []).filter((n) => !SHELLS.test(n));
      return {
        rows: [
          ["Shell PID", info?.pid ? String(info.pid) : "—"],
          ["Running inside", progs.length ? progs.join(", ") : "just the shell"],
          ["Working dir", info?.cwd || "—"],
          ["", "Anything running here is a child of this PID — match it in Task Manager by its parent."],
        ],
      };
    },
  },
  nowplaying: {
    label: "Now playing",
    render: (c) => formatNowPlaying(c.nowplaying, c.nowplayingFetched),
    detail: (c) => {
      const np = c.nowplaying;
      if (!np) {
        return {
          rows: [
            ["Status", c.nowplayingFetched ? "Nothing is playing" : "Reading…"],
            ["Source", "Windows media controls — Spotify, a browser, any player"],
            ["Privacy", "Read on this machine only. Nothing is sent anywhere."],
          ],
        };
      }
      return {
        rows: [
          ["Title", np.title || "—"],
          ["Artist", np.artist || "—"],
          ["Album", np.album || "—"],
          ["State", np.playing ? "Playing" : "Paused"],
        ],
      };
    },
  },
  weather: {
    label: "Weather",
    render: (c) =>
      c.weather
        ? `${Math.round(c.weather.temp)}${c.weather.unit} ${c.weather.conditions}`
        : c.weatherError
          ? "wx —"
          : config.weather_zip
            ? "wx …"
            : "wx: set a postcode",
    detail: (c) => {
      const w = c.weather;
      if (!w) {
        return {
          rows: [
            ["Postcode", config.weather_zip || "not set"],
            ["Status", c.weatherError || (config.weather_zip ? "loading…" : "Set one in Settings → Weather")],
          ],
        };
      }
      return {
        rows: [
          ["Place", w.place],
          ["Temperature", `${Math.round(w.temp)}${w.unit}`],
          ["Feels like", `${Math.round(w.feels_like)}${w.unit}`],
          ["Conditions", w.conditions],
          ["Humidity", `${Math.round(w.humidity)}%`],
          ["Wind", `${Math.round(w.wind)} ${w.wind_unit}`],
          ["Updated", new Date(w.fetched_ms).toLocaleTimeString()],
        ],
        links: [{ label: "Forecast", url: "https://open-meteo.com/" }],
      };
    },
  },
  aqi: {
    label: "Air quality",
    render: (c) =>
      c.weather && c.weather.aqi !== null
        ? `AQI ${Math.round(c.weather.aqi)} ${c.weather.aqi_label}`
        : config.weather_zip
          ? "AQI —"
          : "AQI: set a postcode",
    detail: (c) => {
      const w = c.weather;
      if (!w) {
        return {
          rows: [
            ["Postcode", config.weather_zip || "not set"],
            ["Status", c.weatherError || (config.weather_zip ? "loading…" : "Set one in Settings → Weather")],
          ],
        };
      }
      return {
        rows: [
          ["Place", w.place],
          ["US AQI", w.aqi === null ? "—" : String(Math.round(w.aqi))],
          ["Band", w.aqi_label],
          ["PM2.5", w.pm2_5 === null ? "—" : `${w.pm2_5.toFixed(1)} µg/m³`],
          ["PM10", w.pm10 === null ? "—" : `${w.pm10.toFixed(1)} µg/m³`],
          ["Updated", new Date(w.fetched_ms).toLocaleTimeString()],
        ],
        links: [{ label: "About the AQI", url: "https://www.airnow.gov/aqi/aqi-basics/" }],
      };
    },
  },
  claude: {
    label: "Claude Code",
    render: (c) => {
      const u = c.claude;
      if (!u || u.messages === 0) return "Claude Code —";
      const total = u.input_tokens + u.output_tokens + u.cache_creation_tokens + u.cache_read_tokens;
      return `Claude Code ${fmtTokens(total)} tok`;
    },
    detail: (c) => {
      const u = c.claude;
      // Not a footnote: a number that silently omits every desktop-app
      // session would look complete while being wrong, and only the
      // person comparing it against their own memory would ever notice -
      // the difference between a true number and a misleading one is
      // stating the scope up front.
      const scope: [string, string] = [
        "Scope",
        "Claude Code (CLI) only. Desktop app usage is not included; it is not stored on this machine.",
      ];
      if (!u || u.messages === 0) {
        return {
          rows: [scope, ["Status", c.claudeError || "No Claude Code usage recorded for today"]],
        };
      }
      const rows: Array<[string, string]> = [
        scope,
        ["Input tokens", fmtTokens(u.input_tokens)],
        ["Output tokens", fmtTokens(u.output_tokens)],
        ["Cache writes", fmtTokens(u.cache_creation_tokens)],
        ["Cache reads", fmtTokens(u.cache_read_tokens)],
        ["Sessions today", String(u.sessions)],
        ["Messages today", String(u.messages)],
      ];
      for (const m of u.by_model) {
        const modelTotal = m.input_tokens + m.output_tokens + m.cache_creation_tokens + m.cache_read_tokens;
        rows.push([m.model, `${fmtTokens(modelTotal)} tok, ${m.messages} msg`]);
      }
      // Cost comes from a separate, much less fresh file and is always
      // all-time - see the ClaudeUsage interface doc. Its age is put
      // right in the label rather than left for the reader to guess,
      // and the row is skipped entirely if there's nothing to show
      // rather than print a number with no visible age.
      if (u.all_time_cost_usd !== null) {
        const label = u.cost_as_of
          ? `All-time API-equivalent value (as of ${u.cost_as_of})`
          : "All-time API-equivalent value";
        rows.push([label, `$${u.all_time_cost_usd.toFixed(2)}`]);
      }
      return { rows };
    },
  },
  clock: {
    label: "Clock",
    render: () => new Date().toLocaleTimeString(),
    detail: () => {
      const d = new Date();
      return {
        rows: [
          ["Local", d.toLocaleString()],
          ["UTC", d.toUTCString()],
          ["ISO 8601", d.toISOString()],
          ["Epoch (s)", String(Math.floor(d.getTime() / 1000))],
          ["Time zone", Intl.DateTimeFormat().resolvedOptions().timeZone],
          ["Week day", d.toLocaleDateString(undefined, { weekday: "long" })],
        ],
      };
    },
  },
  cpu: {
    label: "CPU",
    render: (c) => `CPU ${pct(c.stats.cpu_pct)}`,
    detail: (c) => ({
      rows: [
        ["Usage", pct(c.stats.cpu_pct)],
        ["Logical cores", String(navigator.hardwareConcurrency || "?")],
        ["Uptime", fmtDuration(c.stats.uptime_s)],
      ],
      // Each external tool is offered by exactly one item: Task Manager
      // here, Resource Monitor on Disk I/O, Performance Monitor on
      // counter items.
      actions: [{ label: "Task Manager", cmd: "Start-Process taskmgr" }],
    }),
  },
  mem: {
    label: "Memory",
    render: (c) =>
      `MEM ${fmtBytes(c.stats.mem_used)}/${fmtBytes(c.stats.mem_total)}`,
    detail: (c) => {
      const s = c.stats;
      return {
        rows: [
          ["Used", fmtBytes(s.mem_used)],
          ["Free", fmtBytes(s.mem_total - s.mem_used)],
          ["Total", fmtBytes(s.mem_total)],
          ["In use", s.mem_total ? pct((s.mem_used / s.mem_total) * 100) : "—"],
          ["Commit", `${fmtBytes(s.page_used)} / ${fmtBytes(s.page_total)}`],
          ["Free commit", fmtBytes(s.page_total - s.page_used)],
        ],
      };
    },
  },
  diskio: {
    label: "Disk I/O",
    render: (c) =>
      `D ↓${fmtRate(c.stats.disk_read_bps)} ↑${fmtRate(c.stats.disk_write_bps)}`,
    detail: (c) => ({
      rows: [
        ["Read", fmtRate(c.stats.disk_read_bps)],
        ["Write", fmtRate(c.stats.disk_write_bps)],
        ["Total", fmtRate(c.stats.disk_read_bps + c.stats.disk_write_bps)],
        ["Source", "PDH \\PhysicalDisk(_Total)"],
      ],
      actions: [{ label: "Resource Monitor", cmd: "Start-Process resmon" }],
    }),
  },
  disk: {
    label: "Disk free",
    render: (c) => `C: ${fmtBytes(c.stats.disk_free)}`,
    detail: (c) => {
      const s = c.stats;
      const used = s.disk_total - s.disk_free;
      return {
        rows: [
          ["Free", fmtBytes(s.disk_free)],
          ["Used", fmtBytes(used)],
          ["Total", fmtBytes(s.disk_total)],
          ["In use", s.disk_total ? pct((used / s.disk_total) * 100) : "—"],
        ],
        actions: [
          { label: "Disk Cleanup", cmd: "Start-Process cleanmgr" },
          { label: "Open C:\\", cmd: "Start-Process explorer C:\\" },
        ],
      };
    },
  },
  battery: {
    label: "Battery",
    render: (c) => {
      const s = c.stats;
      if (s.battery_pct === null) return s.battery_charging ? "AC" : "BAT —";
      return `BAT ${s.battery_pct}%${s.battery_charging ? "⚡" : ""}`;
    },
    detail: (c) => {
      const s = c.stats;
      return {
        rows: [
          ["Charge", s.battery_pct === null ? "no battery" : `${s.battery_pct}%`],
          ["Power", s.battery_charging ? "AC connected" : "on battery"],
          [
            "Remaining",
            s.battery_minutes === null ? "—" : fmtDuration(s.battery_minutes * 60),
          ],
        ],
        actions: [
          { label: "Power settings", cmd: "Start-Process ms-settings:powersleep" },
        ],
      };
    },
  },
  uptime: {
    label: "Uptime",
    render: (c) => `UP ${fmtDuration(c.stats.uptime_s)}`,
    detail: (c) => ({
      rows: [
        ["Uptime", fmtDuration(c.stats.uptime_s)],
        ["Booted", new Date(Date.now() - c.stats.uptime_s * 1000).toLocaleString()],
      ],
    }),
  },
  fps: {
    label: "Frame rate",
    render: () => `${fpsNow()} fps`,
    detail: (c) => {
      const avg = frameTimes.length
        ? frameTimes.reduce((a, b) => a + b, 0) / frameTimes.length
        : 0;
      const worst = frameTimes.length ? Math.max(...frameTimes) : 0;
      const tab = activeId === null ? undefined : tabs.get(activeId);
      const rows: Array<[string, string]> = [
        ["Frame rate", `${fpsNow()} fps`],
        ["Frame time", `${avg.toFixed(1)} ms`],
        ["Worst frame", `${worst.toFixed(1)} ms`],
        ["Renderer", tab?.webgl ? "WebGL" : "DOM"],
      ];
      if (c.stats.gpu) {
        rows.push(["GPU busy", pct(c.stats.gpu.busy_pct)]);
        if (c.stats.gpu.adapters[0]) rows.push(["Adapter", c.stats.gpu.adapters[0].name]);
      }
      return { rows };
    },
  },
  gpu: {
    label: "GPU",
    render: (c) => (c.stats.gpu ? `GPU ${pct(c.stats.gpu.busy_pct)}` : "GPU …"),
    detail: (c) => {
      const g = c.stats.gpu;
      if (!g) return { rows: [["GPU", "sampling…"]] };
      const rows: Array<[string, string]> = [
        ["Busiest engine", pct(g.busy_pct)],
        ["Dedicated memory", fmtBytes(g.vram_used)],
        ["Shared memory", fmtBytes(g.shared_used)],
      ];
      for (const e of g.engines.slice(0, 6)) rows.push([`Engine ${e.kind}`, pct(e.pct)]);
      for (const a of g.adapters) {
        rows.push([a.name, a.memory ? fmtBytes(a.memory) : "—"]);
        if (a.driver) rows.push([`  driver`, a.driver]);
      }
      return {
        rows,
        actions: [{ label: "Display settings", cmd: "Start-Process ms-settings:display" }],
      };
    },
  },
  net: {
    label: "Network",
    render: (c) =>
      c.stats.net
        ? `NET ↓${fmtRate(c.stats.net.rx_bps)} ↑${fmtRate(c.stats.net.tx_bps)}`
        : "NET …",
    detail: (c) => {
      const n = c.stats.net;
      if (!n) return { rows: [["Network", "sampling…"]] };
      return {
        rows: [
          ["Received", fmtRate(n.rx_bps)],
          ["Sent", fmtRate(n.tx_bps)],
          ["Busiest adapter", n.iface || "—"],
          ["Adapters counted", String(n.iface_count)],
        ],
        actions: [{ label: "Network settings", cmd: "Start-Process ms-settings:network" }],
      };
    },
  },
  remote: {
    label: "Remote session",
    render: (c) => {
      const r = c.stats.remote;
      if (!r) return "RDP …";
      if (!r.is_remote) return "local";
      return r.rtt_ms > 0 ? `RDP ${r.rtt_ms.toFixed(0)}ms` : "RDP";
    },
    detail: (c) => {
      const r = c.stats.remote;
      if (!r) return { rows: [["Session", "sampling…"]] };
      const rows: Array<[string, string]> = [
        ["This session", r.is_remote ? "remote (RDP)" : "local console"],
        ["Active sessions", String(Math.round(r.active_sessions))],
        ["Total sessions", String(Math.round(r.total_sessions))],
      ];
      if (r.is_remote) {
        rows.push(
          ["Round trip", r.rtt_ms > 0 ? `${r.rtt_ms.toFixed(1)} ms` : "—"],
          ["Bandwidth", r.bandwidth_kbps > 0 ? `${Math.round(r.bandwidth_kbps)} kbps` : "—"],
          ["Packet loss", r.loss_pct > 0 ? pct(r.loss_pct) : "0%"],
          ["Output frames", r.fps > 0 ? `${r.fps.toFixed(0)} fps` : "—"],
          ["Encode time", r.encode_ms > 0 ? `${r.encode_ms.toFixed(1)} ms` : "—"],
          ["Frames skipped", r.frames_skipped.toFixed(1)]
        );
      } else {
        rows.push(["RemoteFX", "not applicable on a local session"]);
      }
      return { rows };
    },
  },
  input: {
    label: "Input delay",
    render: (c) => {
      const i = c.stats.input;
      if (!i) return "IN …";
      return i.available ? `IN ${Math.round(i.session_max_ms)}ms` : "IN —";
    },
    detail: (c) => {
      const i = c.stats.input;
      if (!i) return { rows: [["Input delay", "sampling…"]] };
      const ms = (v: number) => (i.available ? `${Math.round(v)} ms` : "—");
      return {
        rows: [
          ["Session worst", ms(i.session_max_ms)],
          ["Process worst", ms(i.process_max_ms)],
          ["Worst process", i.worst_process || "—"],
          ["Source", "User Input Delay per Session/Process"],
        ],
        actions: [{ label: "Services", cmd: "Start-Process services.msc" }],
      };
    },
  },
  procs: {
    label: "Processes",
    render: (c) => `P ${Math.round(c.stats.processes)}`,
    detail: (c) => ({
      rows: [
        ["Processes", String(Math.round(c.stats.processes))],
        ["Threads", String(Math.round(c.stats.threads))],
        [
          "Threads per process",
          c.stats.processes ? (c.stats.threads / c.stats.processes).toFixed(1) : "—",
        ],
      ],
    }),
  },
  sessions: {
    label: "Sessions",
    render: () => `S ${tabCount()}${tabs.size > tabCount() ? `/${tabs.size}` : ""}`,
    detail: () => {
      const loose = [...lastInfo.values()].filter((s) => !s.attached && !s.expires_ms);
      const detached = loose.filter((s) => s.alive);
      // Counted the way the sidebar sections them: a shell that quit is
      // ended whether or not its leftovers are on a clock, and only a
      // session the user closed is closing. The daemon reports every
      // dead-shell session detached, so liveness alone splits these.
      const ended = [...lastInfo.values()].filter((s) => !s.alive);
      const doomed = [...lastInfo.values()].filter((s) => s.expires_ms && s.alive);
      return {
        rows: [
          ["Open tabs", String(tabCount())], ["Panes", String(tabs.size)],
          ["Hidden", String(hidden.size)],
          ["Detached", String(detached.length)],
          ["Ended", String(ended.length)],
          ["Closing soon", String(doomed.length)],
          ["Known to daemon", String(lastInfo.size)],
        ],
        links: [
          { label: "GTerminal on GitHub", url: "https://github.com/guscatalano/GTerminal" },
        ],
      };
    },
  },
};

const statusbarEl = document.getElementById("statusbar")!;
const statusDetailEl = document.getElementById("status-detail")!;
let statusCtx: StatusCtx = {
  stats: {
    cpu_pct: 0, mem_used: 0, mem_total: 0, page_used: 0, page_total: 0,
    disk_read_bps: 0, disk_write_bps: 0, disk_free: 0, disk_total: 0,
    battery_pct: null, battery_charging: false, battery_minutes: null, uptime_s: 0,
    processes: 0, threads: 0, input: null, gpu: null, net: null, remote: null,
  },
  perf: {},
  custom: {},
  weather: null,
  weatherError: "",
  claude: null,
  claudeError: "",
  nowplaying: null,
  nowplayingFetched: false,
};

/// Items whose data costs a wildcard PDH sweep; only those groups get
/// sampled, and only while an item that needs them is on the bar.
const STATUS_GROUPS: Record<string, string> = {
  gpu: "gfx",
  fps: "gfx",
  net: "net",
  remote: "remote",
  input: "input",
};
let statusOpenId: string | null = null;
let statusTimer: number | undefined;
const customLastRun = new Map<string, number>();
/// When the weather was last asked for. Its own clock because it is the
/// one status item that costs somebody else a request.
let weatherLastRun = 0;
/// When Claude usage was last asked for. Its own clock too: the backend
/// already caches for a minute (CLAUDE_USAGE_TTL in lib.rs), so asking
/// every status-bar tick would just be a wasted IPC round trip.
let claudeLastRun = 0;
/// Song info changes slowly and the read is a WinRT round trip, so it has
/// its own gentle cadence rather than the tick's. Only ever set while the
/// item is on the bar — that presence is the opt-in.
let nowPlayingLastRun = 0;

function statusItemIds(): string[] {
  return config.status_items ?? ["clock", "cpu", "mem", "diskio"];
}

/// Resolve an id to a renderable item: built-in, then user perf counter,
/// then user command. Unknown ids are dropped rather than rendered blank.
function statusItemDef(id: string): StatusItemDef | undefined {
  if (STATUS_BUILTINS[id]) return STATUS_BUILTINS[id];
  const p = (config.status_perf ?? []).find((x) => x.id === id);
  if (p) {
    return {
      label: p.label || p.path,
      render: (c) => {
        const v = c.perf[p.path];
        if (v === undefined) return `${p.label} …`;
        return `${p.label} ${formatPerf(v, p.format)}`;
      },
      detail: (c) => ({
        rows: [
          ["Value", c.perf[p.path] === undefined ? "sampling…" : formatPerf(c.perf[p.path], p.format)],
          ["Raw", c.perf[p.path] === undefined ? "—" : String(c.perf[p.path])],
          ["Counter", p.path],
        ],
        actions: [{ label: "Performance Monitor", cmd: "Start-Process perfmon" }],
      }),
    };
  }
  const cmd = (config.status_custom ?? []).find((x) => x.id === id);
  if (cmd) {
    return {
      label: cmd.label || cmd.command,
      render: (c) => {
        const v = c.custom[cmd.id];
        return v === undefined ? `${cmd.label} …` : `${cmd.label} ${v}`;
      },
      detail: (c) => ({
        rows: [
          ["Output", c.custom[cmd.id] ?? "—"],
          ["Command", cmd.command],
          ["Every", `${cmd.interval_s ?? 10}s`],
          ["Working folder", activeCwd() ?? "the active tab's folder"],
        ],
      }),
    };
  }
  return undefined;
}

function formatPerf(v: number, fmt?: string): string {
  switch (fmt) {
    case "bytes": return fmtBytes(v);
    case "rate": return fmtRate(v);
    case "pct": return pct(v);
    case "int": return String(Math.round(v));
    default: return v >= 100 ? String(Math.round(v)) : v.toFixed(2);
  }
}

/// The active tab's working directory, for command items that want it.
function activeCwd(): string | undefined {
  return activeId === null ? undefined : lastInfo.get(activeId)?.cwd;
}

async function sampleStatus() {
  if (!config.status_bar) return;
  const ids = statusItemIds();
  const needStats = ids.some((i) => STATUS_BUILTINS[i]);
  if (needStats) {
    const groups = [...new Set(ids.map((i) => STATUS_GROUPS[i]).filter(Boolean))];
    statusCtx.stats = await invoke<SystemStats>("system_stats", { groups }).catch(
      () => statusCtx.stats
    );
  }
  const paths = (config.status_perf ?? [])
    .filter((p) => ids.includes(p.id))
    .map((p) => p.path);
  if (paths.length) {
    const got = await invoke<Record<string, number>>("perf_counters", { paths }).catch(() => ({}));
    Object.assign(statusCtx.perf, got);
  }
  // Weather and air quality keep their own, much slower cadence: they are
  // free services someone else pays for, and the weather does not change
  // between ticks of a status bar. Nothing at all is requested until a
  // postcode is set - see PRIVACY.md.
  if (ids.includes("weather") || ids.includes("aqi")) {
    const zip = (config.weather_zip ?? "").trim();
    if (zip && Date.now() - weatherLastRun > 10 * 60 * 1000) {
      weatherLastRun = Date.now();
      invoke<WeatherReport>("weather_report", {
        zip,
        country: (config.weather_country ?? "us").trim() || "us",
        fahrenheit: config.weather_fahrenheit !== false,
        force: false,
      })
        .then((w) => {
          statusCtx.weather = w;
          statusCtx.weatherError = "";
          renderStatusBar();
        })
        .catch((e) => {
          statusCtx.weatherError = String(e);
          // Retry sooner than the full interval, but not on every tick.
          weatherLastRun = Date.now() - 9 * 60 * 1000;
          renderStatusBar();
        });
    }
  }
  // Claude usage reads local files only, so nothing here waits on a
  // setting the way weather waits on a postcode - but the backend's own
  // cache is a minute, so asking faster than that would just hammer IPC
  // for a number that has not moved.
  if (ids.includes("claude") && Date.now() - claudeLastRun > 60 * 1000) {
    claudeLastRun = Date.now();
    invoke<ClaudeUsage>("claude_usage")
      .then((u) => {
        statusCtx.claude = u;
        statusCtx.claudeError = "";
        renderStatusBar();
      })
      .catch((e) => {
        statusCtx.claudeError = String(e);
        claudeLastRun = Date.now() - 50 * 1000;
        renderStatusBar();
      });
  }
  // Now playing: polled while the item is on the bar or the live theme is
  // on (either is the opt-in), on its own slower clock. The text read has
  // art off; when the live background is on and the *track* changed, a
  // second read fetches the picture — once per song, not once per tick.
  const npTheme = themeKey === "now-playing";
  if ((ids.includes("nowplaying") || npTheme) && Date.now() - nowPlayingLastRun > 4000) {
    nowPlayingLastRun = Date.now();
    invoke<NowPlaying | null>("now_playing", { art: false })
      .then((np) => {
        const changed = !sameTrack(np, statusCtx.nowplaying);
        statusCtx.nowplaying = np;
        statusCtx.nowplayingFetched = true;
        renderStatusBar();
        if (npTheme && changed) {
          if (!np) {
            setNowPlayingArt(null);
          } else {
            invoke<NowPlaying | null>("now_playing", { art: true })
              .then((withArt) => setNowPlayingArt(withArt?.art ?? null))
              .catch(() => {});
          }
        }
      })
      .catch(() => {
        statusCtx.nowplayingFetched = true;
        renderStatusBar();
      });
  }
  // Command items keep their own cadence — they cost a process each.
  const now = Date.now();
  for (const c of config.status_custom ?? []) {
    if (!ids.includes(c.id)) continue;
    const every = Math.max(2, c.interval_s ?? 10) * 1000;
    if (now - (customLastRun.get(c.id) ?? 0) < every) continue;
    customLastRun.set(c.id, now);
    // Always the active tab's folder: that is what makes `git branch`
    // and friends report on whatever the user is actually looking at.
    invoke<string>("status_command", { command: c.command, cwd: activeCwd() ?? null })
      .then((out) => {
        statusCtx.custom[c.id] = out;
        renderStatusBar();
      })
      .catch(() => {});
  }
  renderStatusBar();
  if (statusOpenId) renderStatusDetail(statusOpenId);
}

/// Widest pixel width each item has ever needed. Slots are held at this
/// width so a counter that swings between 1 and 5 digits stops shoving
/// everything beside it around; the mark resets when the bar is rebuilt.
const statusWidths = new Map<string, number>();
/// The same idea for the expanded panels, which re-render on every tick
/// while open: hold each at the largest size it has needed.
const statusDetailSizes = new Map<string, { w: number; h: number }>();

function renderStatusBar() {
  if (!config.status_bar) return;
  statusbarEl.innerHTML = "";
  const ids = statusItemIds();
  const rendered: Array<[string, HTMLElement]> = [];
  ids.forEach((id, i) => {
    const def = statusItemDef(id);
    if (!def) return;
    if (i === Math.floor(ids.length / 2)) {
      const spacer = document.createElement("div");
      spacer.className = "status-spacer";
      statusbarEl.appendChild(spacer);
    }
    const btn = document.createElement("button");
    btn.className = "status-item" + (statusOpenId === id ? " open" : "");
    btn.textContent = def.render(statusCtx);
    btn.title = `${def.label} — click for detail`;
    btn.dataset.item = id; // so the open detail panel can re-anchor to it
    const held = statusWidths.get(id);
    if (held) btn.style.minWidth = `${held}px`;
    btn.addEventListener("click", (e) => {
      e.stopPropagation();
      toggleStatusDetail(id);
    });
    statusbarEl.appendChild(btn);
    rendered.push([id, btn]);
  });
  // Measure after everything is in the DOM: one layout pass per tick
  // rather than one per item.
  for (const [id, btn] of rendered) {
    const w = btn.offsetWidth;
    if (w > (statusWidths.get(id) ?? 0)) {
      statusWidths.set(id, w);
      btn.style.minWidth = `${w}px`;
    }
  }
}

function toggleStatusDetail(id: string) {
  if (statusOpenId === id) {
    closeStatusDetail();
    return;
  }
  statusOpenId = id;
  statusDetailEl.classList.add("open"); // must be laid out before measuring
  renderStatusDetail(id);
  renderStatusBar();
}

/// Centre the panel on its bar item and sit it just above the bar,
/// clamped inside the window. Re-run on every refresh so a panel that
/// grows stays anchored instead of drifting off its item.
function placeStatusDetail(id: string) {
  const anchor = statusbarEl.querySelector<HTMLElement>(`[data-item="${CSS.escape(id)}"]`);
  if (!anchor) return;
  const r = anchor.getBoundingClientRect();
  placeFloating(
    statusDetailEl,
    r.left + r.width / 2 - statusDetailEl.offsetWidth / 2,
    r.top - statusDetailEl.offsetHeight - 6
  );
}

function closeStatusDetail() {
  statusOpenId = null;
  statusDetailEl.classList.remove("open");
  renderStatusBar();
}

function renderStatusDetail(id: string) {
  const def = statusItemDef(id);
  if (!def) {
    closeStatusDetail();
    return;
  }
  const d = def.detail?.(statusCtx) ?? { rows: [["Value", def.render(statusCtx)]] };
  statusDetailEl.innerHTML = "";
  const title = document.createElement("div");
  title.className = "sd-title";
  title.textContent = def.label;
  statusDetailEl.appendChild(title);
  for (const [k, v] of d.rows) {
    const row = document.createElement("div");
    row.className = "sd-row";
    const kk = document.createElement("span");
    kk.className = "sd-label";
    kk.textContent = k;
    const vv = document.createElement("span");
    vv.className = "sd-value";
    vv.textContent = v;
    row.append(kk, vv);
    statusDetailEl.appendChild(row);
  }
  if (d.links?.length || d.actions?.length) {
    const bar = document.createElement("div");
    bar.className = "sd-links";
    for (const l of d.links ?? []) {
      const b = document.createElement("button");
      b.textContent = l.label;
      b.addEventListener("click", () => void openUrl(l.url).catch(() => {}));
      bar.appendChild(b);
    }
    for (const a of d.actions ?? []) {
      const b = document.createElement("button");
      b.textContent = a.label;
      b.addEventListener("click", () => {
        void invoke("status_command", { command: a.cmd, cwd: null }).catch(() => {});
      });
      bar.appendChild(b);
    }
    statusDetailEl.appendChild(bar);
  }
  // Same treatment as the bar itself: hold the panel at the largest size
  // it has needed so live values can't resize it under the pointer. The
  // marks are per item, so each panel settles after a tick or two.
  const held = statusDetailSizes.get(id);
  if (held) {
    statusDetailEl.style.minWidth = `${held.w}px`;
    statusDetailEl.style.minHeight = `${held.h}px`;
  } else {
    statusDetailEl.style.minWidth = "";
    statusDetailEl.style.minHeight = "";
  }
  const w = statusDetailEl.offsetWidth;
  const h = statusDetailEl.offsetHeight;
  if (w > (held?.w ?? 0) || h > (held?.h ?? 0)) {
    const next = { w: Math.max(w, held?.w ?? 0), h: Math.max(h, held?.h ?? 0) };
    statusDetailSizes.set(id, next);
    statusDetailEl.style.minWidth = `${next.w}px`;
    statusDetailEl.style.minHeight = `${next.h}px`;
  }
  placeStatusDetail(id);
}

/// Pick any PDH counter on this machine: object → instance → counter.
/// Enumeration comes straight from PDH, so whatever Performance Monitor
/// can show, this can too.
async function openPerfBrowser() {
  document.getElementById("perf-overlay")?.remove();
  const ov = document.createElement("div");
  ov.id = "perf-overlay";
  ov.className = "overlay";
  const box = document.createElement("div");
  box.className = "overlay-box";
  const title = document.createElement("div");
  title.className = "settings-h1";
  const h = document.createElement("span");
  h.textContent = "Performance counters";
  const close = document.createElement("button");
  close.id = "settings-close";
  close.textContent = "×";
  close.addEventListener("click", () => ov.remove());
  title.append(h, close);
  const note = document.createElement("div");
  note.className = "setting-desc";
  note.textContent = "Loading objects…";
  const grid = document.createElement("div");
  grid.className = "perf-grid";
  // size > 1 renders these as scrolling lists rather than dropdowns —
  // the lists are long and you browse them by eye.
  const objSel = document.createElement("select");
  objSel.className = "set-control";
  objSel.size = 12;
  const instSel = document.createElement("select");
  instSel.className = "set-control";
  instSel.size = 12;
  const cntSel = document.createElement("select");
  cntSel.className = "set-control";
  cntSel.size = 12;
  const pathOut = document.createElement("input");
  pathOut.className = "set-control set-wide";
  pathOut.readOnly = true;
  const add = document.createElement("button");
  add.className = "set-btn";
  add.textContent = "Add to status bar";
  grid.append(objSel, instSel, cntSel);
  box.append(title, note, grid, pathOut, add);
  ov.appendChild(box);
  ov.addEventListener("mousedown", (e) => {
    if (e.target === ov) ov.remove();
  });
  document.body.appendChild(ov);

  const composePath = () => {
    const obj = objSel.value;
    const inst = instSel.value;
    const cnt = cntSel.value;
    if (!obj || !cnt) return "";
    return inst ? `\\${obj}(${inst})\\${cnt}` : `\\${obj}\\${cnt}`;
  };
  const refreshPath = () => {
    pathOut.value = composePath();
  };
  const fill = (sel: HTMLSelectElement, values: string[], blankLabel?: string) => {
    sel.innerHTML = "";
    if (blankLabel) {
      const o = document.createElement("option");
      o.value = "";
      o.textContent = blankLabel;
      sel.appendChild(o);
    }
    for (const v of values) {
      const o = document.createElement("option");
      o.value = v;
      o.textContent = v;
      sel.appendChild(o);
    }
  };

  const objects = await invoke<string[]>("perf_objects").catch((e) => {
    note.textContent = `Could not enumerate counters: ${e}`;
    return [] as string[];
  });
  if (!objects.length) return;
  note.textContent = `${objects.length} objects. Pick an object, then an instance and counter.`;
  fill(objSel, objects);
  const loadItems = async () => {
    const empty: { counters: string[]; instances: string[] } = { counters: [], instances: [] };
    const items = await invoke<{ counters: string[]; instances: string[] }>("perf_items", {
      object: objSel.value,
    }).catch(() => empty);
    fill(cntSel, items.counters);
    fill(instSel, items.instances, items.instances.length ? "(pick instance)" : "(no instances)");
    if (items.instances.includes("_Total")) instSel.value = "_Total";
    refreshPath();
  };
  objSel.value = objects.includes("Processor") ? "Processor" : objects[0];
  await loadItems();
  objSel.addEventListener("change", () => void loadItems());
  instSel.addEventListener("change", refreshPath);
  cntSel.addEventListener("change", refreshPath);
  add.addEventListener("click", () => {
    const path = composePath();
    if (!path) return;
    const id = `perf-${Date.now().toString(36)}`;
    config.status_perf = [
      ...(config.status_perf ?? []),
      { id, label: cntSel.value.split("/")[0].trim().slice(0, 18), path, format: "raw" },
    ];
    config.status_items = [...statusItemIds(), id];
    saveConfig();
    applyStatusBar();
    ov.remove();
    buildSettingsPage();
  });
}

/// Shared by both key paths: the window-level handler ignores anything
/// typed inside a terminal, so the per-terminal handler has to offer the
/// same shortcut or it never fires while you're actually typing.
function toggleStatusBar() {
  config.status_bar = !(config.status_bar ?? true);
  saveConfig();
  applyStatusBar();
}

function applyStatusBar() {
  const on = config.status_bar ?? true;
  config.status_bar = on;
  // Item set or order may have changed; re-earn the size marks.
  statusWidths.clear();
  statusDetailSizes.clear();
  app.classList.toggle("status-on", on);
  if (!on) closeStatusDetail();
  window.clearInterval(statusTimer);
  if (on) {
    renderStatusBar();
    void sampleStatus();
    statusTimer = window.setInterval(
      () => void sampleStatus(),
      Math.max(250, config.status_interval_ms ?? 2000)
    );
    // A resized window can leave the detail panel hanging off the edge.
    if (statusOpenId) closeStatusDetail();
  }
}

async function main() {
  config = await invoke<AppConfig>("get_config").catch(() => ({}));
  // Read before anything can save: a fresh install has no config at all,
  // and every later write would make it look established.
  const freshInstall = Object.keys(config).length === 0;
  registerCustomThemes();
  applyTheme(config.theme ?? lsGet("gterm-theme") ?? "plain");
  applyBackground();
  // The window starts hidden (tauri.conf visible:false) so users never
  // see the webview's white pre-paint flash; show once themed.
  void getCurrentWindow().show();
  // Up before anything else is awaited, so the window is never blank and
  // wondering.
  const boot = showRestoreProgress();
  boot.say("Starting…");
  launchInfo = await invoke<LaunchInfo>("launch_info").catch(() => null);
  // An elevated window says so, in the one strip that is always visible.
  // There is no title bar to put it in - the window is frameless - so the
  // tab row carries a badge and an accent. Both, because a colour alone is
  // no use to somebody who cannot see it, and a word alone is easy to
  // stop noticing.
  if (launchInfo?.channel === "elevated") {
    app.classList.add("elevated");
    const badge = document.createElement("div");
    badge.className = "admin-badge";
    badge.textContent = "ADMIN";
    badge.title = "This window is running as administrator. Everything opened here is too.";
    document.getElementById("tabbar-row")?.prepend(badge);
  }
  await listen<{ id: number; data: string }>("pty-output", (event) => {
    const tab = tabs.get(event.payload.id);
    if (tab) {
      tab.term.write(event.payload.data);
    } else {
      const backlog = pending.get(event.payload.id) ?? [];
      backlog.push(event.payload.data);
      pending.set(event.payload.id, backlog);
      logUi("pty.pending", {
        id: event.payload.id,
        bytes: event.payload.data.length,
        hex: peek(event.payload.data),
      });
    }
  });
  // Another window opened this session. It is still running - it is just
  // not ours any more - so the tab goes without the session being touched.
  await listen<{ id: number; agent: AgentInfo | null }>("pty-agent", (event) => {
    const { id, agent } = event.payload;
    const prev = agentInfo.get(id);
    if (agent) agentInfo.set(id, agent);
    else agentInfo.delete(id);
    logUi("agent.state", { id, state: agent?.state ?? "none" });
    renderAgentBadges();
    void renderSidebar();
    void maybeNotifyAgent(id, prev, agent);
    // Finishing in the tab you are looking at is seen as it happens.
    markAgentsSeen();
  });
  await listen<{ id: number }>("pty-taken", (event) => {
    logUi("session.taken", { id: event.payload.id });
    removeTab(event.payload.id, false);
    if (tabCount() === 0) void createTab();
    window.setTimeout(() => refreshChrome(), 300);
  });

  await listen<{ id: number }>("pty-exit", (event) => {
    // Titles are kept: the session may sit in its grace window and come
    // back. Stale titles get pruned against the daemon list at startup.
    hidden.delete(event.payload.id);
    saveHidden();
    aiTitleLastRun.delete(event.payload.id);
    removeTab(event.payload.id);
    // Let the daemon finish its exit/trash transition, then show the
    // session's "closes in Xm" row.
    window.setTimeout(() => refreshChrome(), 500);
  });

  // New-session picker: both click and right-click list every way to
  // start a session — default shell, templates, one-off shells.
  // (Ctrl+Shift+T stays the instant default-shell path.)
  const newShellMenu = (e: MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    closeMenus();
    const items: CtxItem[] = [
      { label: "New tab — default shell", action: () => createTab() },
      // A branch and worktree of its own, with an agent started in it.
      { label: "New agent task…", action: () => openTaskPage({ kind: "new" }) },
    ];
    const tpls = (config.templates ?? []).filter((t) => t.name.trim());
    if (tpls.length) {
      items.push("sep");
      for (const t of tpls) {
        items.push({ label: t.name, action: () => createTab(undefined, t.shell, t.cwd, t.title, undefined, undefined, t.command) });
      }
    }
    items.push("sep");
    items.push({
      label: "New elevated window…",
      action: () => void openElevated(),
    });
    items.push("sep");
    items.push(
      ...shellChoices().filter(([v]) => v !== "auto").map(([v, label]): CtxItem => ({
        label: `New ${label} tab`,
        action: () => createTab(undefined, v),
      }))
    );
    showContextMenu(e.clientX, e.clientY, items);
  };
  // Splitting needs a control you can see: it was keyboard-only plus a
  // context-menu entry, which is no way to discover a feature.
  const splitBtn = document.getElementById("splitbtn")!;
  splitBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    void splitPane("row");
  });
  splitBtn.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    e.stopPropagation();
    closeMenus();
    showContextMenu(e.clientX, e.clientY, [
      { label: "Split right (Ctrl+Shift+D)", action: () => void splitPane("row") },
      { label: "Split down (Ctrl+Shift+E)", action: () => void splitPane("col") },
      "sep",
      { label: "Arrange panes… (Ctrl+Shift+A)", action: () => openArrange() },
      { label: "Zoom pane (Ctrl+Shift+M)", action: () => toggleZoom() },
    ]);
  });

  const newTabBtn = document.getElementById("newtab")!;
  newTabBtn.addEventListener("click", newShellMenu);
  newTabBtn.addEventListener("contextmenu", newShellMenu);
  const sidebarNewBtn = document.getElementById("sidebar-new")!;
  sidebarNewBtn.addEventListener("click", newShellMenu);
  sidebarNewBtn.addEventListener("contextmenu", newShellMenu);
  document.getElementById("sidebtn")!.addEventListener("click", toggleSidebar);
  initSidebarResize();
  document.getElementById("zenbtn")!.addEventListener("click", () => void toggleZen());
  initZenPill();
  overflowBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    closeMenus(overflowMenu);
    overflowMenu.classList.toggle("open");
    if (overflowMenu.classList.contains("open")) armMenu(overflowMenu);
  });
  const restoreBtn = document.getElementById("restore")!;
  restoreBtn.addEventListener("click", async (e) => {
    e.stopPropagation();
    if (!restoreMenu.classList.contains("open")) await renderRestoreMenu();
    closeMenus(restoreMenu);
    restoreMenu.classList.toggle("open");
    if (restoreMenu.classList.contains("open")) armMenu(restoreMenu);
  });
  const settingsBtn = document.getElementById("settingsbtn")!;
  settingsBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    closeMenus();
    closeHistory();
    if (settingsOpen()) closeSettings();
    else openSettings(gearTarget(settingsBtn.classList.contains("has-update")));
  });
  document.getElementById("shortcutsbtn")?.addEventListener("click", (e) => {
    e.stopPropagation();
    closeMenus();
    closeHistory();
    openShortcutsOverlay();
  });
  // The badge is a way in as well as a warning: the first thing anybody
  // does after noticing it is look for the switch.
  document.getElementById("remote-badge")?.addEventListener("click", (e) => {
    e.stopPropagation();
    closeMenus();
    closeHistory();
    // Straight to the setting it is warning about. Opening the page at
    // the top and leaving someone to scroll past everything else is the
    // sort of thing that makes a warning feel like an ornament.
    openSettings("Remote control");
  });
  watchRemote();
  // Where the bar's buttons are, in client coordinates, for the visual
  // suite - which clicks what the window says is there rather than a
  // coordinate somebody memorised, since the day one memorised
  // coordinate opened an elevated window instead of a menu. Logged once
  // the layout has settled; a button measured before then is at 0,0.
  window.setTimeout(() => {
    const at = (id: string) => {
      const b = document.getElementById(id)?.getBoundingClientRect();
      return b ? { x: Math.round(b.left + b.width / 2), y: Math.round(b.top + b.height / 2) } : null;
    };
    logUi("bar.buttons", {
      history: at("historybtn"),
      settings: at("settingsbtn"),
      newtab: at("newtab"),
      restore: at("restore"),
    });
  }, 1500);
  // Custom window controls (native title bar is off). Close detaches —
  // the daemon keeps every session running, same as before.
  const win = getCurrentWindow();
  document.getElementById("win-min")!.addEventListener("click", () => {
    handBackToTerminal();
    void win.minimize();
  });
  document.getElementById("win-max")!.addEventListener("click", async () => {
    await win.toggleMaximize();
    void markMaximized();
    handBackToTerminal();
  });
  document.getElementById("win-close")!.addEventListener("click", () => void win.close());
  // The tab row loses its top padding while maximized (see styles.css), so
  // the class has to follow the window — including a window that was already
  // maximized when it opened, and one maximized by double-clicking the drag
  // region or by Win+Up rather than by the button.
  void markMaximized();
  void win.onResized(() => void markMaximized());
  void announceUpdate();
  const historyBtn = document.getElementById("historybtn")!;
  historyBtn.addEventListener("click", (e) => {
    e.stopPropagation();
    closeMenus();
    closeSettings();
    if (historyOpen()) closeHistory();
    else openHistory();
  });
  document.getElementById("history-close")!.addEventListener("click", closeHistory);
  document.getElementById("task-close")!.addEventListener("click", closeTaskPage);
  document.getElementById("history-back")!.addEventListener("click", closeViewer);
  const histSearch = document.getElementById("history-search") as HTMLInputElement;
  histSearch.addEventListener("keydown", (e) => {
    if (e.key === "Enter") void buildHistoryPage(histSearch.value);
  });
  window.addEventListener("resize", () => viewerFit?.fit());
  document.addEventListener("mousedown", (e) => {
    const target = e.target as Node;
    for (const m of [restoreMenu, overflowMenu, hiddenMenu, ctxMenu]) {
      if (m.classList.contains("open") && !m.contains(target)) {
        m.classList.remove("open");
      }
    }
    if (statusOpenId && !statusDetailEl.contains(target) && !statusbarEl.contains(target)) {
      closeStatusDetail();
    }
  });
  // Suppress the WebView2 default context menu everywhere ("Send to
  // devices", "Web capture", etc.) — the app provides its own menus.
  window.addEventListener("contextmenu", (e) => e.preventDefault());
  document.getElementById("settings-close")!.addEventListener("click", closeSettings);
  initFind();
  document.getElementById("history-export-txt")!.addEventListener("click", () => void exportTranscript("txt"));
  document.getElementById("history-export-html")!.addEventListener("click", () => void exportTranscript("html"));
  // An exception thrown while rendering leaves the screen exactly as it
  // was - which is indistinguishable, from the outside, from a terminal
  // that decided not to redraw. Nothing recorded those, so a report of
  // "it gets stuck on old output" had nowhere to be checked against.
  window.addEventListener("error", (e) => {
    logUi("error", {
      message: String(e.message ?? ""),
      at: `${e.filename ?? "?"}:${e.lineno ?? 0}`,
      stack: String((e.error as Error | undefined)?.stack ?? "").slice(0, 400),
    });
  });
  window.addEventListener("unhandledrejection", (e) => {
    logUi("error.promise", {
      reason: String((e.reason as Error | undefined)?.message ?? e.reason ?? "").slice(0, 200),
      stack: String((e.reason as Error | undefined)?.stack ?? "").slice(0, 400),
    });
  });
  // A window taking its layout with it when it closes. Without this,
  // "gterm-layouts::w7" outlives every window that ever existed and the
  // store fills with the tab arrangements of windows nobody remembers.
  // Only its own keys: never a global one, never another window's.
  //
  // Only for windows opened later. Registering it on the first window
  // breaks closing it: Tauri's onCloseRequested prevents the close and
  // then destroys the window, which overrides hiding to the tray - the
  // window does not come back, and the summon hotkey has nothing left to
  // summon. The first window has nothing to clear anyway; its keys are
  // what start-up reads.
  void getCurrentWindow().onCloseRequested((e) => {
    // Extra windows clear their per-window keys on the way out; the first
    // window's are what start-up reads, so it keeps them.
    if (WINDOW_LABEL !== FIRST_WINDOW) {
      for (const key of keysToClear(Object.keys(localStorage), WINDOW_LABEL)) {
        localStorage.removeItem(key);
      }
    }
    // Our own destroy() at the end of the flow — let that final close go.
    if (closingForReal) return;
    // Hide-to-tray stays the Rust handler's job (the CloseRequested arm in
    // lib.rs): taking it over here and destroying the window would override
    // the hide and leave the summon hotkey nothing to summon. Only the quit
    // modes are confirmed and carried out here.
    if (closeMode() === "hide") return;
    e.preventDefault();
    void runCloseFlow();
  });

  // Another window asking this one to take a session. Attaching is the
  // whole of it: the daemon hands it over and tells the window that had
  // it, which drops its tab.
  void listen<number>("adopt-session", (e) => {
    const id = e.payload;
    if (typeof id !== "number" || tabs.has(id)) return;
    logUi("session.adopt", { id });
    void (async () => {
      await createTab(id, undefined, undefined, undefined, undefined, false);
      void getCurrentWindow().setFocus();
    })();
  });

  // A second launch hands its arguments here and exits.
  void listen<string[]>("second-instance", (e) => {
    void openWorkspaceFromArgs(e.payload ?? []);
  });
  applyTabHideButton();
  void refreshWindowList();
  window.setInterval(() => void refreshWindowList(), 3000);
  // Each tab's repo and branch (gitInfoStale decides who is asked again).
  window.setInterval(() => void refreshGitInfo(), 1000);
  void applySummonHotkey();
  // Arriving and leaving are both a fade of the window itself now, done
  // with layered-window alpha in lib.rs. Animating the page instead left
  // the window sitting there as a dark rectangle after its contents had
  // gone, which is not what "it fades away" looks like.
  window.addEventListener("keydown", (e) => {
    // Keystrokes inside a terminal are handled by that terminal's own
    // shortcut handler; letting them also reach this global handler
    // double-fires every shortcut (F11 would toggle zen on and off).
    if ((e.target as HTMLElement)?.closest?.(".xterm")) return;
    if (e.key === "F11") {
      e.preventDefault();
      void toggleZen();
      return;
    }
    if (e.key === "Escape" && !findbar.hidden) {
      e.preventDefault();
      closeFind();
      return;
    }
    if (e.key === "Escape" && arrangeKey !== undefined) {
      e.preventDefault();
      closeArrange();
      return;
    }
    if (e.key === "Escape" && app.classList.contains("zen-on")) {
      e.preventDefault();
      void toggleZen();
      return;
    }
    if (e.key === "Escape" && statusOpenId) {
      e.preventDefault();
      closeStatusDetail();
      return;
    }
    if (e.key === "Escape") {
      const badgeOv = document.getElementById("badge-overlay");
      if (badgeOv) {
        e.preventDefault();
        badgeOv.remove();
        return;
      }
      if (document.getElementById("clip-overlay")) {
        e.preventDefault();
        closeClipViewer();
        return;
      }
      if (document.getElementById("history-viewer")!.classList.contains("open")) {
        e.preventDefault();
        closeViewer();
        return;
      }
      if (historyOpen()) {
        e.preventDefault();
        closeHistory();
        return;
      }
      if (taskOpen()) {
        e.preventDefault();
        closeTaskPage();
        return;
      }
      if (settingsOpen()) {
        e.preventDefault();
        closeSettings();
        return;
      }
    }
    if (e.ctrlKey && e.shiftKey && e.key.toUpperCase() === "T") {
      e.preventDefault();
      createTab();
    }
    if (e.ctrlKey && e.shiftKey && e.key.toUpperCase() === "Z") {
      e.preventDefault();
      restoreLast();
    }
    if (e.ctrlKey && e.shiftKey && e.key.toUpperCase() === "B") {
      e.preventDefault();
      toggleSidebar();
    }
    if (e.ctrlKey && e.shiftKey && e.key.toUpperCase() === "S") {
      e.preventDefault();
      toggleStatusBar();
    }
    if (e.ctrlKey && e.shiftKey && e.key.toUpperCase() === "F") {
      e.preventDefault();
      openFind();
    }
    // Arrange mode blurs the terminal, so its own toggle has to work from
    // out here too — otherwise the key that opens it can't close it.
    if (e.ctrlKey && e.shiftKey && e.key.toUpperCase() === "A") {
      e.preventDefault();
      toggleArrange();
    }
    if (e.ctrlKey && e.shiftKey && e.key.toUpperCase() === "J") {
      e.preventDefault();
      jumpToAgent();
    }
  });
  // Ctrl+scroll over the tab bar resizes tabs live.
  document.getElementById("tabbar-row")!.addEventListener(
    "wheel",
    (e) => {
      if (!e.ctrlKey) return;
      e.preventDefault();
      const cur = config.tab_width ?? 220;
      config.tab_width = Math.min(400, Math.max(110, cur + (e.deltaY < 0 ? 12 : -12)));
      document.documentElement.style.setProperty("--tab-w", `${config.tab_width}px`);
      saveConfig();
    },
    { passive: false }
  );
  // Holding Alt labels the panes; releasing it (or losing the window)
  // clears them. Capture phase so it still fires with a terminal focused.
  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key === "Alt" && !e.ctrlKey && !e.shiftKey) showPaneNumbers(true);
    },
    true
  );
  window.addEventListener(
    "keyup",
    (e) => {
      if (e.key === "Alt") showPaneNumbers(false);
    },
    true
  );
  window.addEventListener("blur", () => showPaneNumbers(false));

  new ResizeObserver(() => refreshChrome()).observe(tabbar);
  startFpsMeter();
  applyStatusBar();
  // Output that reached the buffer and never reached the screen.
  //
  // Logged at the default level, not behind "everything": it carries an
  // id, a duration and which renderer was drawing, and nothing about what
  // was on screen. It is the app admitting it is not drawing, which is
  // the same class of thing as a thrown exception - and the one line that
  // would have turned years of "it gets stuck sometimes" into a fault
  // with a timestamp.
  //
  // Only the visible pane is watched. A background tab not drawing is not
  // a bug, it is the browser being sensible.
  window.setInterval(() => {
    const tab = activeId === null ? undefined : tabs.get(activeId);
    if (!tab?.wroteAt) return;
    const since = performance.now() - tab.wroteAt;
    const drewSinceWrite = (tab.drewAt ?? 0) >= tab.wroteAt;
    if (drewSinceWrite || since < RENDER_STALL_MS || tab.stallLogged) return;
    tab.stallLogged = true;
    logUi("error.render", {
      id: tab.id,
      unpaintedMs: Math.round(since),
      sinceDrewMs: tab.drewAt ? Math.round(performance.now() - tab.drewAt) : null,
      renderer: tab.webgl ? "webgl" : "dom",
      alternate: tab.term.buffer.active.type === "alternate",
      rows: tab.term.rows,
      cols: tab.term.cols,
    });
  }, 1000);
  window.setInterval(updateLiveInfo, 5000);
  window.setInterval(aiAutoTitleTick, 120_000);

  if (lsGet("gterm-sidebar") === "1") {
    app.classList.add("sidebar-on");
  }

  // Reattach every surviving session from the daemon; sessions the user
  // parked stay parked. Fresh start otherwise.
  const sessions = await invoke<SessionInfo[]>("list_sessions").catch(() => []);
  const known = new Set(sessions.map((s) => s.id));
  for (const h of [...hidden]) {
    if (!known.has(h)) hidden.delete(h);
  }
  saveHidden();
  for (const k of Object.keys(groupState.assign)) {
    if (!known.has(Number(k))) delete groupState.assign[k];
  }
  pruneGroups();
  saveGroups();
  for (const k of Object.keys(customBadges)) {
    if (!known.has(Number(k))) delete customBadges[k];
  }
  saveCustomBadges();
  // Restore last session's tab order; unknown sessions go to the end.
  const savedOrder: number[] = JSON.parse(lsGet("gterm-order") ?? "[]");
  const ordered = inSavedOrder(sessions, savedOrder);
  // Never re-adopt a session the user closed: attaching cancels its
  // pending kill, so an app restart would resurrect every tab still in
  // its grace window. They stay under "Closing soon" instead.
  let adoptable = adoptableOf(ordered, hidden);
  // Past a handful, restoring everything is a wait the user did not ask
  // for. Let them choose — nothing is lost either way, since what they
  // leave out is still running and still in the sidebar.
  if (shouldAsk(adoptable.length, config.restore_prompt !== false, restorePromptAt())) {
    boot.hide();
    const picked = await chooseRestore(adoptable);
    boot.show();
    adoptable = adoptable.filter((s) => picked.has(s.id));
  }
  const alive = new Set(adoptable.map((s) => s.id));
  const progress = boot;
  boot.begin(adoptable.length);

  // Rebuild saved pane trees first, in the saved tab order. Any leaf whose
  // session is gone is pruned out, and a tab whose sessions have all gone
  // simply doesn't come back.
  const savedLayouts = loadLayouts();
  const placed = new Set<number>();
  for (const key of savedOrder) {
    const entry = savedLayouts[key];
    if (!entry) continue;
    const tree = pruneTree(entry.root, alive);
    if (!tree) continue;
    const leaves = leavesOf(tree).filter((l) => !placed.has(l));
    if (!leaves.length) continue;
    const owner = leaves[0];
    progress?.step(sessionLabel(sessions.find((s) => s.id === owner) ?? ({} as SessionInfo)));
    // Explicitly not a preview anywhere in here: these were ticked in the
    // picker, which says outright that an ended one comes back as a new
    // shell. Asking again once they are on screen is asking twice.
    if ((await createTab(owner, undefined, undefined, undefined, undefined, false)) === undefined) {
      continue;
    }
    placed.add(owner);
    for (const leaf of leaves.slice(1)) {
      progress?.step(sessionLabel(sessions.find((s) => s.id === leaf) ?? ({} as SessionInfo)));
      if ((await createTab(leaf, undefined, undefined, undefined, owner, false)) === undefined) {
        continue;
      }
      placed.add(leaf);
      paneTab.set(leaf, owner);
    }
    // Re-prune to whatever actually attached, so a session that failed to
    // come back can't leave a hole in the tree.
    const attached = pruneTree(tree, new Set(leaves.filter((l) => tabs.has(l))));
    if (attached) layouts.set(owner, attached);
    tabFocus.set(owner, tabs.has(entry.focus) ? entry.focus : owner);
    renderLayout(owner);
    fitPanes(owner);
  }
  // Anything the layouts didn't account for opens as its own tab.
  for (const s of adoptable) {
    if (placed.has(s.id)) continue;
    progress?.step(sessionLabel(s));
    await createTab(s.id, undefined, undefined, undefined, undefined, false);
  }
  progress?.done();
  saveLayouts();
  // `--workspace <name>` (e.g. from a shortcut) opens every template the
  // named workspace lists, on top of whatever sessions were adopted.
  await openWorkspaceFromArgs(launchInfo?.args ?? []);
  await takeHandoff();
  // "Close but remember" left a set of folders to reopen as fresh shells.
  // The sessions it ended read as closed, so the restore above skipped
  // them and none of these is a duplicate. Cleared once reopened, so it is
  // a one-shot: a later plain close does not resurrect an old workspace.
  if (config.workspace_restore?.length) {
    const ws = config.workspace_restore;
    config.workspace_restore = undefined;
    saveConfig();
    for (const t of ws) {
      await createTab(undefined, t.shell, t.cwd, t.title);
    }
  }
  if (tabCount() === 0) await createTab();
  refreshChrome();
  // One line per page start. A reload after a dead renderer is otherwise
  // invisible from outside: whether it took its sessions back or opened
  // a fresh shell is the difference between recovered and lost tabs.
  logUi("window.boot", { adopted: adoptable.length, tabs: tabCount() });
  // Last, and never blocking: the window works, one thing in it may not.
  void checkDaemonVersion(sessions);
  suggestThemesOnce(freshInstall);
  suggestShortcutsOnce();
  warnOldWebviewOnce();
  void invoke<boolean>("wsl_available")
    .then((ok) => {
      wslAvailable = ok;
    })
    .catch(() => {});
}

main();
