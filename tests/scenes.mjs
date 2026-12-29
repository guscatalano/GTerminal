// Every visual scene is actually run by a full visual run.
// Run: node tests/scenes.mjs
//
// tests/visual.ps1 is two things at once. Each scene is guarded by
// `if (-not $Only -or $Only -eq "name")`, and a full run does not
// evaluate those guards in one process - it walks an explicit $scenes
// list and spawns a child per name. So a scene can be written, committed,
// reviewed and completely correct, and never execute: the guard is there,
// the name is not in the list, and nothing says so.
//
// That is not hypothetical. tui-dom and tui-fast were added to chase a
// renderer that appeared to drop frames, ran green in a release pipeline,
// and had never run at all - which was only noticed by reading the list
// of scene banners in a log and finding two missing. A test that does not
// run is worse than no test, because it is counted.
//
// Instant, and it runs on every push, unlike the suite it guards.
import { readFileSync } from "fs";
import { fileURLToPath } from "url";
import { dirname, join } from "path";

const here = dirname(fileURLToPath(import.meta.url));
const src = readFileSync(join(here, "visual.ps1"), "utf8");

let failed = 0;
function check(name, ok, detail = "") {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: ${detail}`}`);
  if (!ok) failed++;
}

// The list a full run walks.
const listed = new Set(
  [...(src.match(/^\$scenes = @\((.*)\)$/m)?.[1] ?? "").matchAll(/"([^"]+)"/g)].map((m) => m[1])
);
check("the scene list was found", listed.size > 0, "the $scenes assignment stopped matching");

// The scenes that exist, taken from their own guards.
const guarded = new Set(
  [...src.matchAll(/if \(-not \$Only -or \$Only -eq "([^"]+)"\)/g)].map((m) => m[1])
);
check("scene guards were found", guarded.size > 0, "the -Only guard pattern stopped matching");

for (const name of guarded) {
  check(
    `${name} is in the list a full run walks`,
    listed.has(name),
    `tests/visual.ps1 has a scene guarded as "${name}" but $scenes does not name it, so a full run never launches it — add it to $scenes`
  );
}

for (const name of listed) {
  check(
    `${name} has a scene to run`,
    guarded.has(name),
    `$scenes names "${name}" but no guard matches it, so the run spawns a child that does nothing — remove it or fix the name`
  );
}

// A scene left out of releases is left out on purpose, by name, and only
// there. The release pipeline skips rendererdeath (see store-publish.yml),
// which only works if every link holds: the pipeline names it, the shared
// workflow forwards it to visual.ps1, and visual.ps1 drops it from the
// full run. A skip that silently stopped applying would block releases
// again; one that spread to the nightly would stop the scene being watched.
{
  const wf = (name) => readFileSync(join(here, "..", ".github", "workflows", name), "utf8");
  const publish = wf("store-publish.yml");
  const visualYml = wf("visual.yml");
  const skips = [...publish.matchAll(/^\s*skip:\s*(\S+)\s*$/gm)].map((m) => m[1]);
  check(
    "the release pipeline skips only scenes that exist",
    skips.every((s) => s.split(",").every((n) => listed.has(n.trim()))),
    `store-publish.yml skips ${JSON.stringify(skips)}; known scenes: ${listed.size}`
  );
  check(
    "the shared visual workflow forwards the skip to visual.ps1",
    /\$skip = '\$\{\{ inputs\.skip \}\}'/.test(visualYml) && /\$a \+= @\('-Skip', \$skip\)/.test(visualYml),
    "visual.yml must pass inputs.skip on as -Skip"
  );
  check(
    "and visual.ps1 drops skipped scenes from a full run",
    /foreach \(\$s in @\(\$scenes \| Where-Object \{ \$skipped -notcontains \$_ \}\)\)/.test(src),
    "the full-run loop must filter out -Skip"
  );
  check(
    "the nightly run skips nothing",
    !/skip:/.test(visualYml.split(/^jobs:/m)[1] ?? ""),
    "visual.yml's own job must not set a skip"
  );
}
// Between scenes the window under the cursor and the one with focus are not
// ours - on the CI runner they are the Windows Terminal window the runner
// lives in, and a middle-button-up on its tab strip closes the runner's own
// tab. Release-Pointer sent every button-up "regardless", and that is what
// shut runners down at the start of the scene after opensearch (which
// leaves the cursor on a title bar). The release helpers may only release
// what is actually held.
{
  const body = (name) => {
    const m = src.match(new RegExp(`function ${name} \\{([\\s\\S]*?)\\n\\}`));
    return m ? m[1] : "";
  };
  const pointer = body("Release-Pointer");
  const keys = body("Release-Modifiers");
  check(
    "Release-Pointer releases only buttons that are down",
    /foreach \(\$vk in \$down\)/.test(pointer) &&
      !/^\s*\$U::mouse_event\(0x00(04|10|40),/m.test(pointer),
    "a bare mouse_event up in Release-Pointer clicks whatever is under the cursor"
  );
  check(
    "Release-Modifiers releases only keys that are down",
    /GetAsyncKeyState\(\$vk\)/.test(keys) && /if \(\(\$U::GetAsyncKeyState/.test(keys),
    "a key-up for a key that is not held goes to whatever has focus"
  );
}
// A crash fails the scene it happened in, and only that one: visual.ps1
// reads the Application log for gterminal crashes since it started, and
// the workflow turns crash dialogs off so a dialog left on the desktop
// cannot swallow every later scene's clicks (26 Dec, restore-again).
{
  const visualYml = readFileSync(join(here, "..", ".github", "workflows", "visual.yml"), "utf8");
  check(
    "visual.ps1 fails a run that crashed a gterminal process",
    /LogName = 'Application'; Id = 1000; StartTime = \$script:runStart/.test(src) && /\$_\.Message -match 'gterminal'/.test(src),
    "the crash check is missing from visual.ps1"
  );
  check(
    "and CI turns crash dialogs off before the scenes",
    /DontShowUI -Value 1/.test(visualYml) && visualYml.indexOf("DontShowUI") < visualYml.indexOf("- name: Visual scenes"),
    "visual.yml must set DontShowUI before the Visual scenes step"
  );
}
if (failed) {
  console.log(`${failed} scene test(s) failed`);
  process.exit(1);
}
console.log(`all scene tests passed (${listed.size} scenes)`);
