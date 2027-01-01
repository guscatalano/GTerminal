// Agent tasks (orch FEATURES.md items 6 and 7): what the window says about a
// session's repo, branch and changes, and the wording of finishing a task.
// The git itself is in core's git.rs; this is what the window makes of it,
// kept free of the DOM so tests/tasks.mjs can check it.

/// core git::RepoInfo, as the git_info command gives it.
export interface RepoInfo {
  root: string;
  repo: string;
  /// The main working tree (the repo itself, for a task too).
  main: string;
  branch: string;
  changed: number;
  base?: string | null;
}

/// core git::Leftovers.
export interface Leftovers {
  uncommitted: string[];
  unmerged: number;
  branch: string;
  base?: string | null;
}

/// core git::Change.
export interface Change {
  path: string;
  status: string;
  added?: number | null;
  removed?: number | null;
}

/// The prefix of a task's branch (core's TASK_PREFIX).
export const TASK_PREFIX = "gt/";

export function isTask(i: RepoInfo | null | undefined): boolean {
  return !!i && i.branch.startsWith(TASK_PREFIX);
}

/// What a session's row shows about its repo: the branch (a task's without
/// its prefix, marked as a task instead), the number of files changed, and
/// the whole of it for the tooltip.
export interface GitLook {
  text: string;
  count: string;
  task: boolean;
  tip: string;
}

export function gitLook(i: RepoInfo | null | undefined): GitLook | null {
  if (!i) return null;
  const task = isTask(i);
  const text = task ? i.branch.slice(TASK_PREFIX.length) : i.branch;
  const files = `${i.changed} file${i.changed === 1 ? "" : "s"} changed`;
  const since = i.base ? ` since ${i.base}` : "";
  return {
    text,
    count: i.changed > 0 ? String(i.changed) : "",
    task,
    tip: `${i.repo} · ${i.branch}${task ? " (a task)" : ""} · ${i.changed ? files + since : "no changes" + since}`,
  };
}

/// Whether `path` is `root` or inside it, as Windows compares paths
/// (core's is_inside): the sessions a task has to end before its folder
/// can be removed.
export function isInside(path: string, root: string): boolean {
  const norm = (s: string) => s.trim().replace(/\//g, "\\").replace(/\\+$/, "").toLowerCase();
  const p = norm(path);
  const r = norm(root);
  return r !== "" && (p === r || p.startsWith(r + "\\"));
}

export function sessionsIn<T extends { id: number; cwd?: string }>(root: string, sessions: T[]): number[] {
  return sessions.filter((s) => !!s.cwd && isInside(s.cwd, root)).map((s) => s.id);
}

/// What finishing a task would cost, in a sentence, or "" when nothing is
/// lost (and it needs no asking).
export function finishWarning(l: Leftovers): string {
  const parts: string[] = [];
  const n = l.uncommitted.length;
  if (n) parts.push(`${n} file${n === 1 ? "" : "s"} not committed`);
  if (l.unmerged) parts.push(`${l.unmerged} commit${l.unmerged === 1 ? "" : "s"} not in ${l.base ?? "its base"}`);
  if (!parts.length) return "";
  return `This task has ${parts.join(" and ")}. Finishing it deletes that work for good.`;
}

/// A diff's lines, each with what it is, for colouring. Headers are the
/// lines before the first hunk and the `@@` lines.
export type DiffKind = "add" | "del" | "hunk" | "head" | "ctx";

export function diffLines(text: string): Array<{ kind: DiffKind; text: string }> {
  const out: Array<{ kind: DiffKind; text: string }> = [];
  let inHunk = false;
  for (const line of text.replace(/\r\n/g, "\n").replace(/\n$/, "").split("\n")) {
    if (line.startsWith("@@")) {
      inHunk = true;
      out.push({ kind: "hunk", text: line });
    } else if (line.startsWith("diff --git")) {
      inHunk = false;
      out.push({ kind: "head", text: line });
    } else if (!inHunk) {
      out.push({ kind: "head", text: line });
    } else if (line.startsWith("+")) {
      out.push({ kind: "add", text: line });
    } else if (line.startsWith("-")) {
      out.push({ kind: "del", text: line });
    } else {
      out.push({ kind: "ctx", text: line });
    }
  }
  return out;
}

/// A change's status letter in words, for the review list.
export function statusWord(s: string): string {
  return ({ A: "added", M: "modified", D: "deleted", R: "renamed", C: "copied", T: "type changed", "?": "new" } as Record<string, string>)[s] ?? s;
}

/// "+3 −1", or "binary".
export function lineCounts(c: Change): string {
  if (c.added == null || c.removed == null) return "binary";
  return `+${c.added} −${c.removed}`;
}

/// The agents "New agent task" offers (core's AGENTS).
export const TASK_AGENTS: Array<[string, string]> = [
  ["claude", "Claude Code"],
  ["codex", "Codex"],
  ["opencode", "OpenCode"],
  ["shell", "Just a shell"],
];

/// The setup command remembered for a repo (core's setup_for): config
/// `task_setup`, keyed by the repo folder in lower case.
export function setupFor(config: { task_setup?: Record<string, string> }, repo: string): string {
  return config.task_setup?.[repo.toLowerCase()] ?? "";
}

export function rememberSetup(config: { task_setup?: Record<string, string> }, repo: string, setup: string): void {
  const map = { ...(config.task_setup ?? {}) };
  if (setup.trim()) map[repo.toLowerCase()] = setup.trim();
  else delete map[repo.toLowerCase()];
  config.task_setup = map;
}

/// Git info is asked for again after this long, or at once when the
/// session's folder changes.
export const GIT_INFO_MS = 5000;

export function gitInfoStale(cached: { cwd: string; at: number } | undefined, cwd: string, now: number): boolean {
  return !cached || cached.cwd !== cwd || now - cached.at >= GIT_INFO_MS;
}
