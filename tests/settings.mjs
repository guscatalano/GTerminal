// The settings page files its sections into sidebar pages; this pins that map.
// Run: node tests/settings.mjs
//
// Thirteen sections in one scroll was the "long overwhelming list". They
// are grouped into five tabs now, and the danger is quiet: add a section
// and forget to file it in a group and it drops into the catch-all "Other"
// tab, which is not where anyone will look for it. So every section a
// settingsSection() call creates must be named in exactly one group, and
// every name a group lists must be a real section — no typos that would
// silently never match. Pure shape checks against main.ts.
import { readFileSync } from "fs";

let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: ${detail}`}`);
  if (!ok) failed++;
}

const main = readFileSync(new URL("../src/main.ts", import.meta.url), "utf8");

// Every section the page builds, from its settingsSection("…") calls.
const sections = [...main.matchAll(/settingsSection\("([^"]+)"\)/g)]
  .map((m) => m[1])
  .filter((t) => t !== "Other"); // the catch-all is not a built section
const uniqueSections = [...new Set(sections)];

// The group map: pull each `sections: [ … ]` list out of SETTINGS_GROUPS.
const groupBlock = main.match(/const SETTINGS_GROUPS[\s\S]*?\n\];/);
check("the SETTINGS_GROUPS map exists", !!groupBlock, "could not find the SETTINGS_GROUPS array");
const grouped = groupBlock
  ? [...groupBlock[0].matchAll(/sections:\s*\[([^\]]*)\]/g)].flatMap((m) =>
      [...m[1].matchAll(/"([^"]+)"/g)].map((s) => s[1])
    )
  : [];

// No section listed in two groups.
const dupes = grouped.filter((s, i) => grouped.indexOf(s) !== i);
check("no section is filed in two groups", dupes.length === 0, `duplicated: ${dupes.join(", ")}`);

// Every built section has a group.
const homeless = uniqueSections.filter((s) => !grouped.includes(s));
check(
  "every settings section is filed in a group",
  homeless.length === 0,
  `these would fall into "Other": ${homeless.join(", ")}`
);

// Every name a group lists is a real section (catches a typo that would
// never match and quietly drop the section into "Other").
const phantom = grouped.filter((s) => !uniqueSections.includes(s));
check(
  "every group entry names a real section",
  phantom.length === 0,
  `named in a group but never built: ${phantom.join(", ")}`
);

// The twelve pages, as designed: the sidebar's order.
const groupNames = groupBlock
  ? [...groupBlock[0].matchAll(/name:\s*"([^"]+)"/g)].map((m) => m[1])
  : [];
const PAGES = "Appearance,Tabs & titles,Terminal,Input & clipboard,Agents,Notifications,Sessions,Window,Status bar,Remote control,Keyboard shortcuts,Updates & about";
check("the pages are the twelve pages", groupNames.join(",") === PAGES, groupNames.join(","));
// The two places that jump into Settings name sections that exist.
for (const target of ["Remote control", "Updates"]) {
  check(`a jump to "${target}" has a section to land on`, uniqueSections.includes(target), target);
}

// The page is regrouped and the sidebar drawn on every rebuild, and again
// once the late Updates section is in.
check("the flat list is regrouped after it is built", (main.match(/groupSettingsList\(\);/g) ?? []).length >= 2, "buildSettingsPage and buildUpdatesSection must call groupSettingsList()");
check("and the sidebar is drawn from it", /buildSettingsTabs\(\);/.test(main), "buildSettingsPage must call buildSettingsTabs()");
// Search reads a row's whole description, not only the sentence on show.
check("search reads the whole description", /row\.dataset\.search = /.test(main) && /row\.dataset\.search \?\? ""/.test(main), "settingRow must keep the full text for filterSettings");
// A jump shows the page that holds its section.
check("a jump opens the section's page", /closest<HTMLElement>\("\.settings-pane"\)[\s\S]{0,120}showSettingsPane/.test(main), "openSettings must show the page before scrolling");

// The row text helpers.
const { splitDesc, isOnOff } = await import("../src/settingstext.ts");
const d1 = splitDesc("Open the find bar with Ctrl+F. Full-screen programs still get it.");
check("a description shows its first sentence", d1.lead === "Open the find bar with Ctrl+F." && d1.rest === "Full-screen programs still get it.", JSON.stringify(d1));
const d2 = splitDesc("Off by default. Turn it on to see marks beside commands.");
check("a very short first sentence takes the next with it", d2.lead === "Off by default. Turn it on to see marks beside commands." && d2.rest === "", JSON.stringify(d2));
const d3 = splitDesc("Click a path like src/main.ts:4821 to open it. Only real paths.");
check("a dot inside a path is no sentence end", d3.lead === "Click a path like src/main.ts:4821 to open it.", JSON.stringify(d3));
const d4 = splitDesc("One sentence only.");
check("one sentence has nothing behind More", d4.lead === "One sentence only." && d4.rest === "", JSON.stringify(d4));
check("on/off selects are switches", isOnOff(["on", "off"]) && isOnOff(["off", "on"]), "");
check("other selects stay selects", !isOnOff(["on", "off", "auto"]) && !isOnOff(["show", "hide"]) && !isOnOff(["on"]), "");

if (failed) {
  console.log(`${failed} settings test(s) failed`);
  process.exit(1);
}
console.log("all settings tests passed");
