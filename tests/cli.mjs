// The command line and the names it shares with the windows. Run:
// node tests/cli.mjs
//
// gterminal-cli's own behaviour is tested in its crate (cargo test -p
// gterminal-cli) and end to end against a daemon in tests/lifecycle.ps1.
// This holds the parts that span files: the docs say what the program
// does, and both windows hand their names to the daemon and show the
// daemon's, so a session named in one place is called that everywhere.
import { readFileSync } from "fs";

let failed = 0;
function check(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) failed++;
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `\n  got:  ${JSON.stringify(got)}\n  want: ${JSON.stringify(want)}`}`);
}
const read = (p) => readFileSync(new URL(`../${p}`, import.meta.url), "utf8");

// ── the docs are the program's own usage ───────────────────────────────
const cli = read("src-tauri/cli/src/main.rs");
const usage = cli.slice(cli.indexOf('const USAGE: &str = "'), cli.indexOf('";', cli.indexOf("const USAGE")));
const lines = [...usage.matchAll(/^  (gterminal-cli .+)$/gm)].map((m) => m[1].trim());
const doc = read("docs/cli.md");
check("the usage lists twelve commands", lines.length, 12);
for (const l of lines) check(`docs/cli.md shows: ${l}`, doc.includes(l), true);
const handled = [...cli.matchAll(/^        "(\w+)"(?: \| "\w+")* => (?:\{|task\()/gm)].map((m) => m[1]);
check("every command in the usage is handled", lines.map((l) => l.split(" ")[1]).filter((c) => !handled.includes(c)), []);
check("new is headless, so it runs with no window", /"cmd": "create",[^\n]*"headless": true/.test(cli), true);
check("the CLI never starts a daemon", /ensure\(\)|client::control/.test(cli), false);

// ── the daemon advertises what the CLI needs ───────────────────────────
const mux = read("src-tauri/core/src/mux.rs");
check("name and subscribe are in can", /"can": \[[^\]]*"name", "subscribe"\]/.test(mux), true);
const proto = read("docs/daemon-protocol.md");
check("and in the protocol doc", ["**`name`**", "**`subscribe`**", "headless: true"].every((w) => proto.includes(w)), true);

// ── the classic window ─────────────────────────────────────────────────
const main = read("src/main.ts");
const writes = (main.match(/customTitles\[\w+\] = \w+;/g) || []).length;
const sends = (main.match(/nameToDaemon\(\w+\);/g) || []).length;
// One write is the startup restore of a name already given; every other
// one is a rename and is sent. The hand-over loop sends the rest.
check("every rename is sent to the daemon", sends >= writes, true);
const base = main.slice(main.indexOf("function baseLabel"), main.indexOf("function baseLabel") + 600);
check("a window's own name wins, then the daemon's, then a suggestion",
  [base.indexOf("customTitles[id]"), base.indexOf("lastInfo.get(id)?.name"), base.indexOf("aiTitles[id]")].every((v, i, a) => v > 0 && (i === 0 || v > a[i - 1])), true);
check("old names are handed over only where the daemon has none",
  /if \(daemonCan\.has\("name"\)\) \{\s*for \(const s of sessions\) if \(s\.alive && !s\.name && customTitles\[s\.id\]\) nameToDaemon\(s\.id\);/.test(main), true);

// ── the GPU window ─────────────────────────────────────────────────────
const gpu = read("proto/gpui-client/src/main.rs");
const saves = (gpu.match(/restore::set_name\(/g) || []).length;
const told = [...gpu.matchAll(/restore::set_name\(&restore::order_path\(&state_dir\(\)\), (\w+), [^;]+\);\s*name_to_daemon\(\1,/g)].length;
check("every GPU rename is sent too", told, saves);
check("the GPU window shows the daemon's name when it has none", /if let Some\(n\) = self\.daemon_name\(t\.id\)/.test(gpu), true);
check("and hands old names over the same way", /v\["alive"\]\.as_bool\(\) == Some\(true\) && v\["name"\]\.is_null\(\)/.test(gpu), true);

// ── it ships ───────────────────────────────────────────────────────────
// The MSIX carries gterminal-cli beside the app with an execution alias
// (what puts a packaged exe on PATH), and both packaging workflows build
// it and hand it over; a Store package without it is refused.
const msix = read("tools/make-msix.ps1");
check("the MSIX copies the CLI in", /Copy-Item \$cli \(Join-Path \$stage "gterminal-cli\.exe"\)/.test(msix), true);
check("and gives it an alias on PATH", /<uap5:ExecutionAlias Alias="gterminal-cli\.exe"\/>/.test(msix) && /\$cliApp\s*<\/Applications>/.test(msix), true);
check("a Store package needs it", /if \(\$ForStore -or \$CliExe\) \{ throw "gterminal-cli\.exe not found/.test(msix), true);
check("and it is checked for the VC++ runtime like the rest", /foreach \(\$e in @\([^)]*\$cli\)/.test(msix), true);
for (const wf of ["ci.yml", "store-publish.yml"]) {
  const text = read(`.github/workflows/${wf}`);
  check(`${wf} builds the CLI`, /run: cargo build --release --manifest-path src-tauri\/Cargo\.toml [^\n]*-p gterminal-cli/.test(text), true);
}
check("ci.yml hands it to the signed MSIX", /make-msix\.ps1 [^\n]*-CliExe src-tauri\/target\/release\/gterminal-cli\.exe/.test(read(".github/workflows/ci.yml")), true);
// A fresh Windows has no VCRUNTIME140.dll: the CLI links it in, as the
// reporter does, from the same code.
check("the CLI links the VC++ runtime in", /include!\("\.\.\/core\/vcrt\.rs"\);[\s\S]*static_vcruntime_for\(&\["bins"\]\);/.test(read("src-tauri/cli/build.rs")), true);

// A --bin names every listed package's binaries: "-p core --bin gterminal-report -p
// gterminal-cli" builds no CLI, and v0.14.0's packaging stopped for want of it.
for (const wf of [".github/workflows/ci.yml", ".github/workflows/store-publish.yml"]) {
  const line = read(wf).split(/\r?\n/).find((l) => l.includes("-p gterminal-cli")) ?? "";
  check(`${wf} builds the CLI binary it packages`, !/--bin /.test(line) || /--bin gterminal-cli\b/.test(line), true);
}

if (failed) { console.log(`\n${failed} cli check(s) failed`); process.exit(1); }
console.log("\nall cli checks passed");
