// "Closing soon" entries must go when their countdown ends.
// Run: node tests/expiry.mjs
//
// The window polled the session list every 5s and the daemon checked
// deadlines every 15s, so a closed tab sat at 0:00 for up to ~20s -
// reported as tabs that "don't actually close". The daemon half is in
// tests/lifecycle.ps1; this is the window's half: it books a refresh just
// after the soonest deadline.
import { readFileSync } from "fs";
import { fileURLToPath } from "url";
import { dirname, join } from "path";
import { nextExpiryRefresh, EXPIRY_SLACK_MS } from "../src/expiry.ts";

let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: ${detail}`}`);
  if (!ok) failed++;
}

const now = 1_000_000;
check("nothing closing: no extra refresh", nextExpiryRefresh([{ expires_ms: null }, {}], now) === null);
check(
  "refreshes just after the soonest deadline",
  nextExpiryRefresh([{ expires_ms: now + 9000 }, { expires_ms: now + 4000 }, { expires_ms: null }], now) ===
    4000 + EXPIRY_SLACK_MS,
);
check("a deadline just passed is looked at again soon", nextExpiryRefresh([{ expires_ms: now - 500 }], now) === 1000);
check(
  "never sooner than 250ms",
  nextExpiryRefresh([{ expires_ms: now - 1400 }], now) === 250,
);
// An older daemon may keep an expired entry listed for 15s; chasing it
// every 250ms would be a busy loop over IPC.
check("a deadline long past is left to the regular poll", nextExpiryRefresh([{ expires_ms: now - 10_000 }], now) === null);
check(
  "long past ones do not hide a future one",
  nextExpiryRefresh([{ expires_ms: now - 10_000 }, { expires_ms: now + 2000 }], now) === 2000 + EXPIRY_SLACK_MS,
);

// Wired: the live-info poll books it, and replaces any earlier booking.
const main = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../src/main.ts"), "utf8");
check(
  "updateLiveInfo books the refresh",
  /async function updateLiveInfo\(\)[\s\S]{0,900}nextExpiryRefresh\(sessions, Date\.now\(\)\)[\s\S]{0,200}clearTimeout\(expiryRefreshTimer\)[\s\S]{0,200}setTimeout\(\(\) => void updateLiveInfo\(\), due\)/.test(main),
);

if (failed) {
  console.log(`\n${failed} expiry test(s) failed`);
  process.exit(1);
}
console.log("\nall expiry tests passed");
