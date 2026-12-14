// Which tabs keep WebGL, and why more than 16 was a white box with a face.
// Run: node tests/webglbudget.mjs
//
// Chromium allows a page 16 live WebGL contexts and takes the oldest one
// when a 17th is made. Every tab used to own one, and the recovery for a
// lost context made a new one - which took the next tab's, and so on: one
// tab every five seconds, forever, and a white terminal with a small sad
// face whenever the ring reached the tab on screen. Measured on the real
// window: render.contextloss for tabs 11, 12, 16, 17, 36, ... five seconds
// apart, each "recovered" two seconds after.
//
// Two halves. The choice of who gives a context up is pure and checked
// here directly. The limit it exists for is the engine's, so that is
// measured in headless Edge rather than written down as a number.
import { execFileSync } from "child_process";
import { existsSync, readFileSync } from "fs";
import { fileURLToPath, pathToFileURL } from "url";
import { dirname, join } from "path";
import { webglEvictions, WEBGL_MAX_LIVE } from "../src/webglbudget.ts";

let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: ${detail}`}`);
  if (!ok) failed++;
}
const eq = (a, b) => JSON.stringify(a) === JSON.stringify(b);

// ── who gives a context up ─────────────────────────────────────────────
const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => a + i);
const shown = (pairs) => new Map(pairs);

check("under budget, nobody", eq(webglEvictions(range(1, 8), new Set([1]), shown([]), 8), []));
check(
  "over budget by two, the two shown longest ago",
  eq(webglEvictions(range(1, 10), new Set([10]), shown(range(1, 10).map((id) => [id, 100 - id])), 8), [9, 8]),
  String(webglEvictions(range(1, 10), new Set([10]), shown(range(1, 10).map((id) => [id, 100 - id])), 8))
);
check(
  "what is on screen is never chosen, even when it is the oldest",
  !webglEvictions(range(1, 10), new Set([1, 2]), shown([[1, 0], [2, 0]]), 8).some((id) => id === 1 || id === 2)
);
check(
  "a tab never shown counts as oldest",
  eq(webglEvictions([1, 2, 3], new Set(), shown([[1, 50], [3, 60]]), 2), [2])
);
check(
  "visible panes alone over budget: keep them all, take nothing from them",
  eq(webglEvictions(range(1, 10), new Set(range(1, 10)), shown([]), 8), [])
);
check("the budget leaves real headroom under Chromium's 16", WEBGL_MAX_LIVE <= 12, `WEBGL_MAX_LIVE=${WEBGL_MAX_LIVE}`);

// ── the wiring that keeps the ring from starting again ─────────────────
const main = readFileSync(new URL("../src/main.ts", import.meta.url), "utf8");
check(
  "recovery only re-creates WebGL for a tab on screen",
  /function scheduleWebglRecovery[\s\S]{0,1200}if \(!visibleTabIds\(\)\.has\(tab\.id\)\) return;[\s\S]{0,200}new WebglAddon\(\)/.test(main),
  "scheduleWebglRecovery must skip hidden tabs before making a context"
);
check(
  "switching tabs applies the budget",
  /function setActive[\s\S]{0,1600}budgetWebgl\(\)/.test(main),
  "setActive must call budgetWebgl"
);
check(
  "a new tab applies the budget",
  /tabs\.set\(id, tab\);[\s\S]{0,500}budgetWebgl\(\)/.test(main),
  "createTab must call budgetWebgl after registering the tab"
);
check(
  "nothing else creates a context outside createTab, recovery and the budget",
  (main.match(/new WebglAddon\(\)/g) ?? []).length === 3,
  `found ${(main.match(/new WebglAddon\(\)/g) ?? []).length}`
);

// ── the engine's limit, measured ───────────────────────────────────────
const here = dirname(fileURLToPath(import.meta.url));
const fixture = join(here, "fixtures", "webgl-budget-probe.html");
const renderScript = join(here, "edge-render.mjs");
const EDGES = [
  "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
  "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
];
const edge = process.env.GT_BROWSER || EDGES.find((p) => existsSync(p));

function probe(scenario) {
  const url = `${pathToFileURL(fixture).href}?scenario=${scenario}`;
  const dom = execFileSync(process.execPath, [renderScript, edge, url, "22000", "rt"], {
    encoding: "utf8",
    stdio: ["ignore", "pipe", "ignore"],
    timeout: 120_000,
  });
  const m = dom.match(/id="verdict">RESULT ([^<]*)</);
  if (!m) return { error: "the probe never reported - the page did not run" };
  const seen = m[1].trim();
  return { f: Object.fromEntries(seen.split(" ").map((kv) => kv.split("="))), seen };
}

if (!edge) {
  console.log("SKIP engine half: no Edge found - it needs the engine the app renders in");
} else {
  // The old behaviour: 17 terminals, each with WebGL, and a lost one
  // re-created two seconds later.
  {
    const { f, seen, error } = probe("everytab");
    if (error) check("everytab: the probe ran", false, error);
    else if (f.webgl === "none") console.log("SKIP engine half: no WebGL in this headless Edge");
    else {
      check("everytab: 17 contexts make Chromium take one", Number(f.losses) >= 1, `RESULT ${seen}`);
      check("everytab: and re-creating it takes another - the ring", Number(f.losses) >= 3, `RESULT ${seen}`);
    }
  }
  // The fix: 17 terminals, at most WEBGL_MAX_LIVE of them with WebGL.
  {
    const { f, seen, error } = probe(`budget&max=${WEBGL_MAX_LIVE}`);
    if (error) check("budget: the probe ran", false, error);
    else if (f.webgl !== "none") {
      check("budget: no context is ever taken", f.losses === "0", `RESULT ${seen}`);
      check("budget: every terminal still takes writes", f.writes === "17", `RESULT ${seen}`);
    }
  }
}

if (failed) {
  console.log("");
  console.log(`${failed} WebGL budget test(s) failed`);
  process.exit(1);
}
console.log("");
console.log("all WebGL budget tests passed");
