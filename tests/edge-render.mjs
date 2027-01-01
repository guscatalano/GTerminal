// Render a fixture in headless Edge and print its final DOM to stdout.
//
// This is the CDP replacement for `--dump-dom`, a headless convenience
// flag current Edge/Chromium removed (Edge 153 emits nothing; the app's
// own WebView2 tracks that same engine). The render suites drove Edge
// with `--headless=new --virtual-time-budget=N --dump-dom <url>` and read
// the DOM string off stdout; this speaks the DevTools protocol instead -
// which Edge has NOT removed - and prints the same document, so a caller
// changes only how it launches, not how it parses.
//
// Virtual time is preserved faithfully via Emulation.setVirtualTimePolicy
// (the very mechanism `--virtual-time-budget` drove): grant the budget,
// let it drain, then read outerHTML. That keeps the deterministic timing
// the probes rely on, so a probe sees the same end state it always did.
//
// usage: node edge-render.mjs <edgePath> <url> [budgetMs=8000]
// Only the rendered DOM goes to stdout; every diagnostic goes to stderr,
// so the caller's stdout parse stays clean.
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, existsSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [edge, url, budgetArg, mode] = process.argv.slice(2);
const budget = Number(budgetArg || "8000");
// "vt" (default) advances a virtual-time budget and reads once it drains -
// deterministic, but it starves requestAnimationFrame, so the DOM renderer
// never paints. "rt" runs the real clock and waits `budget` real ms, which
// is how the DOM renderer gets to draw and be read back like WebGL is.
const realtime = mode === "rt";
if (!edge || !url) {
  console.error("edge-render: usage: edge-render.mjs <edge> <url> [budgetMs]");
  process.exit(2);
}

// A fresh profile per launch, the reason the suites always passed a unique
// --user-data-dir: a second Edge sharing one can attach to the first, or
// find it locked, and exit having rendered nothing.
// GT_CDP_PREFIX names it for a caller that must find its own afterwards:
// tests/leaks.mjs, checking that nothing of the browser is left behind.
const userDataDir = mkdtempSync(join(tmpdir(), process.env.GT_CDP_PREFIX || "gt-cdp-"));

const child = spawn(
  edge,
  [
    "--headless=new",
    "--no-sandbox",
    `--user-data-dir=${userDataDir}`,
    // ES modules over file:// are a cross-origin load to Chromium, and
    // without this the fixture never runs - it just reports "pending".
    "--allow-file-access-from-files",
    // Software WebGL, deterministically, on every machine. --disable-gpu
    // takes the missing-GPU negotiation off the table - on a GPU-less runner
    // some Chrome builds otherwise crash the launch outright rather than fall
    // back - and --enable-unsafe-swiftshader is what still grants a WebGL2
    // context once the hardware path is gone (without it the renderer gets
    // null: "WebGL2 not supported"). The pair is the standard headless recipe:
    // SwiftShader is a conformant GL, so the colours and glyphs the suites
    // read back are the same everywhere, and the same the app draws - it just
    // stops depending on whatever GPU the machine under the test happens to
    // have, which is where render tests go flaky.
    "--disable-gpu",
    "--enable-unsafe-swiftshader",
    "--remote-debugging-port=0",
    // Modern Chromium refuses a CDP websocket whose Origin it does not
    // recognise; the automation client sends none, but this is the
    // documented belt-and-braces against a 403 that renders nothing.
    "--remote-allow-origins=*",
    "--no-first-run",
    "--no-default-browser-check",
    // No crash reporter: nothing here reads its dumps, and its handler is a
    // process of its own that can outlive the browser (tests/leaks.mjs).
    "--disable-crash-reporter",
    "--disable-breakpad",
    "about:blank",
  ],
  { stdio: ["ignore", "ignore", "pipe"] }
);

let stderrTail = "";
child.stderr.on("data", (b) => {
  stderrTail = (stderrTail + b.toString()).slice(-2000);
});

let ws;
// Close the browser itself, over CDP. Killing the child is not enough: on
// Windows the msedge.exe spawned here can hand off to a browser process of
// its own (parented to explorer.exe, not to us) and exit, so child.kill()
// hits a process already gone and the real browser - and its eight
// helpers - lived on, one set per render, thousands over a day of test runs.
// Browser.close reaches it whichever process it is. It goes over the page's
// own socket - a second socket opened for it made Node on Windows assert
// on exit (UV_HANDLE_CLOSING) and die with a crash code - and the exit
// waits, up to three seconds, for the browser to drop that socket, so the
// command is known to have arrived.
function closeBrowser() {
  if (!ws || ws.readyState !== WebSocket.OPEN) return Promise.resolve();
  return new Promise((resolve) => {
    const t = setTimeout(resolve, 3000);
    ws.addEventListener("close", () => { clearTimeout(t); setImmediate(resolve); }, { once: true });
    try {
      ws.send(JSON.stringify({ id: 1e9, method: "Browser.close" }));
    } catch {
      clearTimeout(t);
      resolve();
    }
  });
}
// Resolves when the spawned process has exited, or after `ms`.
function exited(ms) {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => {
    const t = setTimeout(resolve, ms);
    child.once("exit", () => { clearTimeout(t); resolve(); });
  });
}
async function finish(code, html) {
  await closeBrowser();
  try {
    ws && ws.close();
  } catch {}
  // Let a closing browser finish: where the spawned msedge.exe is the
  // browser itself (the CI runners), killing it the moment it was told to
  // close left its crashpad handler and a utility process running, orphans
  // of a browser already gone. Kill only one that has not gone in 5 s.
  await exited(5000);
  try {
    if (child.exitCode === null && child.signalCode === null) child.kill();
  } catch {}
  const done = () => {
    // The profile folder goes too. A browser told to close still holds its
    // files for a moment, so this retries, with a real wait between tries:
    // rmSync's own maxRetries did not wait here (Node 24 on Windows), and
    // every profile folder was left behind in Temp. Up to ten seconds.
    const end = Date.now() + 10000;
    for (;;) {
      try {
        rmSync(userDataDir, { recursive: true, force: true });
        break;
      } catch {
        if (Date.now() > end) break;
        Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 200);
      }
    }
    process.exit(code);
  };
  if (html != null) process.stdout.write(html, done);
  else done();
}

// Chromium writes the port it chose to DevToolsActivePort (first line).
function activePort(timeoutMs) {
  const f = join(userDataDir, "DevToolsActivePort");
  const deadline = Date.now() + timeoutMs;
  return new Promise((resolve, reject) => {
    (function tick() {
      if (existsSync(f)) {
        try {
          const p = readFileSync(f, "utf8").split("\n")[0].trim();
          if (p) return resolve(Number(p));
        } catch {}
      }
      if (Date.now() > deadline) return reject(new Error("Edge never opened a debugging port"));
      setTimeout(tick, 50);
    })();
  });
}

// The page target (its websocket is what CDP commands ride) can lag the
// debugging port's arrival; poll /json/list until it is there.
async function pageTarget(port, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  let last = "empty list";
  while (Date.now() < deadline) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
      const page = list.find((t) => t.type === "page" && t.webSocketDebuggerUrl);
      if (page) return page;
      last = `${list.length} target(s), none a page with a socket`;
    } catch (e) {
      last = e.message;
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("Edge exposed no page target (" + last + ")");
}

async function main() {
  const port = await activePort(20000);
  // The debugging port is up before the initial page target is registered,
  // and by how much varies with the build - Chrome 153/154 on a GPU-less
  // runner lost this race where 155 won it, then threw "no page target" on
  // an empty list. Poll until the page target with its websocket is there.
  const page = await pageTarget(port, 15000);

  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((resolve, reject) => {
    ws.addEventListener("open", resolve, { once: true });
    ws.addEventListener("error", () => reject(new Error("could not open the CDP websocket")), {
      once: true,
    });
  });

  let id = 0;
  const pending = new Map();
  const eventWaiters = [];
  ws.addEventListener("message", (ev) => {
    const msg = JSON.parse(typeof ev.data === "string" ? ev.data : ev.data.toString());
    if (msg.id != null && pending.has(msg.id)) {
      const { resolve, reject } = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.error) reject(new Error(msg.error.message));
      else resolve(msg.result);
    } else if (msg.method) {
      for (let i = eventWaiters.length - 1; i >= 0; i--) {
        if (eventWaiters[i].method === msg.method) eventWaiters.splice(i, 1)[0].resolve(msg.params);
      }
    }
  });
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const mid = ++id;
      pending.set(mid, { resolve, reject });
      ws.send(JSON.stringify({ id: mid, method, params }));
    });
  const waitFor = (method, timeoutMs) =>
    new Promise((resolve, reject) => {
      const t = setTimeout(() => reject(new Error("timed out waiting for " + method)), timeoutMs);
      eventWaiters.push({
        method,
        resolve: (p) => {
          clearTimeout(t);
          resolve(p);
        },
      });
    });

  await send("Page.enable");
  if (realtime) {
    // Let the real clock run so requestAnimationFrame fires and the DOM
    // renderer actually paints; wait `budget` real ms for the page to finish.
    await send("Page.navigate", { url });
    await new Promise((r) => setTimeout(r, Math.min(Math.max(budget, 500), 30000)));
  } else {
    // Freeze the clock first, or the instant about:blank load spends the whole
    // budget before we have navigated and the expiry fires on an empty page.
    // Then arm the expiry, navigate, and grant the budget: with the clock
    // released as pauseIfNetworkFetchesPending, virtual time holds while the
    // page and its modules are still loading, then advances timers up to the
    // budget and fires the expiry - by which point the page has run to its end.
    // That is the contract --virtual-time-budget gave --dump-dom. The real-time
    // cap is only a backstop; virtual time drains as fast as the loop allows.
    await send("Emulation.setVirtualTimePolicy", { policy: "pause" });
    const expired = waitFor(
      "Emulation.virtualTimeBudgetExpired",
      Math.min(Math.max(budget * 2, 30000), 120000)
    ).catch(() => {});
    await send("Page.navigate", { url });
    await send("Emulation.setVirtualTimePolicy", {
      policy: "pauseIfNetworkFetchesPending",
      budget,
    });
    await expired;
  }

  // Read the live DOM through the DOM domain, not Runtime.evaluate: after a
  // navigation the default JS execution context is torn down and replaced,
  // and evaluating against it races the teardown (document comes back null).
  // DOM.getOuterHTML serialises the current document regardless of any JS
  // context - the live tree, mutations and all, which is what --dump-dom gave.
  const doc = await send("DOM.getDocument", { depth: -1 });
  const html = await send("DOM.getOuterHTML", { nodeId: doc.root.nodeId });
  finish(0, (html && html.outerHTML) || "");
}

main().catch((e) => {
  console.error("edge-render: " + e.message + (stderrTail ? "\n[edge stderr] " + stderrTail : ""));
  finish(1, "");
});
