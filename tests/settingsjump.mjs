// The update dot on the gear must lead to where it is cleared.
// Run: node tests/settingsjump.mjs
//
// Reported as "you have to hunt to clear it": the gear always opened
// Settings at the top, and the Updates section - the only place the dot is
// cleared - is at the far end of a long page. Now, while the dot is up, the
// gear opens Settings at Updates. Updates is built after an async call, so
// the jump has to wait for its heading rather than look once.
import { readFileSync } from "fs";
import { fileURLToPath } from "url";
import { dirname, join } from "path";
import { gearTarget, whenPresent } from "../src/settingsjump.ts";

let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: ${detail}`}`);
  if (!ok) failed++;
}

check("with the update dot up, the gear opens Settings at Updates", gearTarget(true) === "Updates");
check("without it, at the top as before", gearTarget(false) === undefined);

// A fake clock: scheduled steps run when the test says time has passed.
function fakeClock() {
  let now = 0;
  const queue = [];
  return {
    schedule: (fn, ms) => queue.push({ at: now + ms, fn }),
    advance(ms) {
      const until = now + ms;
      for (;;) {
        queue.sort((a, b) => a.at - b.at);
        if (!queue.length || queue[0].at > until) break;
        const next = queue.shift();
        now = next.at;
        next.fn();
      }
      now = until;
    },
    pending: () => queue.length,
  };
}

{
  const clock = fakeClock();
  const hits = [];
  whenPresent(() => "heading", (h) => hits.push(h), clock.schedule);
  check("a section already built is jumped to at once", hits.length === 1 && clock.pending() === 0, `hits=${hits.length}`);
}
{
  // The Updates heading appears 400 ms after the page opens.
  const clock = fakeClock();
  let built = null;
  const hits = [];
  whenPresent(() => built, (h) => hits.push(h), clock.schedule, 50, 3000);
  check("a section not built yet is not jumped to early", hits.length === 0);
  clock.advance(300);
  check("...nor before it exists", hits.length === 0);
  built = "updates-heading";
  clock.advance(100);
  check("...and is jumped to once it is there", hits.length === 1 && hits[0] === "updates-heading", `hits=${JSON.stringify(hits)}`);
  clock.advance(2000);
  check("...exactly once", hits.length === 1, `hits=${hits.length}`);
  check("...and stops checking after", clock.pending() === 0, `pending=${clock.pending()}`);
}
{
  // A section that never appears (the update status call failed): give up.
  const clock = fakeClock();
  const hits = [];
  whenPresent(() => null, (h) => hits.push(h), clock.schedule, 50, 3000);
  clock.advance(10_000);
  check("a section that never appears is given up on", hits.length === 0 && clock.pending() === 0, `pending=${clock.pending()}`);
}

// Wiring: the gear and openSettings use these, so the behaviour above is
// the window's behaviour.
const main = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../src/main.ts"), "utf8");
check(
  "the gear click opens Settings at gearTarget(has-update)",
  /openSettings\(gearTarget\(settingsBtn\.classList\.contains\("has-update"\)\)\)/.test(main),
  "the settings button's click handler must pass gearTarget(...) to openSettings"
);
check(
  "openSettings waits for the section with whenPresent",
  /function openSettings[\s\S]{0,600}whenPresent\(/.test(main),
  "openSettings must jump via whenPresent, or a late-built section is missed"
);

if (failed) {
  console.log(`${failed} settings jump test(s) failed`);
  process.exit(1);
}
console.log("all settings jump tests passed");
