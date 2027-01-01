// Does a render leave anything behind? Run: node tests/leaks.mjs
//
// Every render suite drives headless Edge through edge-render.mjs. On
// Windows the msedge.exe it spawns can hand off to a browser process of its
// own, parented to explorer.exe, and exit - so killing the child did
// nothing, and each render left a browser and its eight helpers running,
// plus its profile folder in Temp. Nothing failed; the machine just filled
// up, to 2,700 Edge processes over a few days of test runs. This renders a
// few times under a profile name of its own and checks that, once the
// helper has exited, no process still names that profile and no folder of
// it is left.
import { execFileSync, spawnSync } from "child_process";
import { existsSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { fileURLToPath, pathToFileURL } from "url";
import { dirname, join } from "path";

const here = dirname(fileURLToPath(import.meta.url));
const renderScript = join(here, "edge-render.mjs");

const EDGES = [
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
];
const edge = process.env.GT_BROWSER || EDGES.find((p) => existsSync(p));
if (!edge || process.platform !== "win32") {
  console.log("SKIP leaks: needs Edge on Windows, where the renders run");
  process.exit(0);
}

let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: ${detail}`}`);
  if (!ok) failed++;
}

// Only ours: a prefix no other run shares, so suites running alongside, or
// a person's own Edge, are never counted.
const tag = `gt-cdp-leak${process.pid}x`;
const page = mkdtempSync(join(tmpdir(), "gt-leakpage-"));
const fixture = join(page, "index.html");
writeFileSync(fixture, "<!doctype html><title>leak probe</title><p id=done>rendered</p>");

// Every process whose command line names our profile prefix.
function ours() {
  const ps = `Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -like '*${tag}*' -and $_.ProcessId -ne $PID } | ForEach-Object { \"$($_.ProcessId) $($_.Name) $([regex]::Match([string]$_.CommandLine, '--type=[\\w-]+').Value) parent=$($_.ParentProcessId)\" }`;
  const out = execFileSync("powershell", ["-NoProfile", "-Command", ps], { encoding: "utf8" });
  return out.split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !/powershell/i.test(l));
}
const folders = () => readdirSync(tmpdir()).filter((n) => n.startsWith(tag));
// A browser told to close takes a moment to go; give it a few seconds
// before calling what is left a leak.
function settle(read, ms = 8000) {
  const end = Date.now() + ms;
  let left = read();
  while (left.length && Date.now() < end) {
    spawnSync("powershell", ["-NoProfile", "-Command", "Start-Sleep -Milliseconds 500"]);
    left = read();
  }
  return left;
}

const RUNS = 3;
for (let i = 1; i <= RUNS; i++) {
  const r = spawnSync("node", [renderScript, edge, pathToFileURL(fixture).href, "1000"], {
    encoding: "utf8",
    env: { ...process.env, GT_CDP_PREFIX: tag },
    timeout: 90000,
  });
  // A crash code here is its own bug: exiting while a socket is still
  // closing makes Node on Windows assert (UV_HANDLE_CLOSING).
  check(`render ${i} exits cleanly`, r.status === 0, `status ${r.status}, stderr: ${(r.stderr || "").slice(-300)}`);
  check(`render ${i} rendered the page`, /id="done">rendered</.test(r.stdout || ""), (r.stdout || "").slice(0, 200));
}
const procs = settle(ours);
check("no browser process is left running", procs.length === 0, `${procs.length} left: ${procs.slice(0, 5).join(", ")}`);
const dirs = settle(folders);
check("no profile folder is left in Temp", dirs.length === 0, `${dirs.length} left: ${dirs.slice(0, 3).join(", ")}`);

// Whatever the result, leave nothing of our own: a failing run must not
// become the leak it reports.
for (const line of ours()) {
  const pid = Number(line.split(" ")[0]);
  try {
    process.kill(pid);
  } catch {}
}
// A browser just killed still holds its files for a moment.
settle(() => {
  for (const d of folders()) {
    try {
      rmSync(join(tmpdir(), d), { recursive: true, force: true });
    } catch {}
  }
  return folders();
});
rmSync(page, { recursive: true, force: true });

if (failed) {
  console.log(`\n${failed} leak check(s) failed`);
  process.exit(1);
}
console.log("\nall leak checks passed");
