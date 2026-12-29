// The daemon lives in src-tauri/core, a crate of its own in src-tauri's
// workspace, so the GPUI client can share it. Its 56 tests run only when a
// cargo command says --workspace: without it, cargo tests the app crate
// alone, passes, and the daemon's tests have silently stopped running.
// Run: node tests/workspace.mjs
import { readFileSync, existsSync } from "fs";
import { fileURLToPath } from "url";
import { dirname, join } from "path";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const read = (...p) => readFileSync(join(root, ...p), "utf8");
let failed = 0;
const check = (name, ok, detail) => {
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : `: ${detail}`}`);
  if (!ok) failed++;
};

const manifest = read("src-tauri", "Cargo.toml");
check("src-tauri is a workspace with core in it",
  /\[workspace\][\s\S]*?members = \[[^\]]*"core"/.test(manifest),
  "src-tauri/Cargo.toml must list core as a workspace member");
check("and the daemon is in core", existsSync(join(root, "src-tauri", "core", "src", "mux.rs")) &&
  !existsSync(join(root, "src-tauri", "src", "mux.rs")), "expected src-tauri/core/src/mux.rs only");

const pkg = JSON.parse(read("package.json"));
for (const name of ["test", "test:rust"]) {
  const cmd = pkg.scripts[name] ?? "";
  const cargo = cmd.split("&&").map((s) => s.trim()).filter((s) => s.startsWith("cargo test"));
  check(`npm ${name} tests the whole workspace`, cargo.length > 0 && cargo.every((c) => c.includes("--workspace")),
    `cargo test without --workspace in: ${cargo.join(" | ") || "(no cargo test)"}`);
}
const cov = read("tests", "coverage.ps1");
check("coverage runs the whole workspace's tests", /& cargo test --workspace --lib/.test(cov) && !/& cargo test --lib/.test(cov),
  "coverage.ps1 must run cargo test --workspace");
check("and reports coverage for the whole workspace", (cov.match(/& cargo llvm-cov report/g) ?? []).length >= 2 && !/& cargo llvm-cov report (?!--workspace)/.test(cov),
  "every cargo llvm-cov report in coverage.ps1 needs --workspace, or the daemon drops out of the table");
const mut = read("tests", "mutate.ps1");
check("mutation testing runs the whole workspace's tests", /cargo test --manifest-path src-tauri\/Cargo\.toml --workspace --lib/.test(mut),
  "mutate.ps1 must run cargo test --workspace");
check("and mutates the daemon where it now is", !/src-tauri\/src\/mux\.rs/.test(mut) && /src-tauri\/core\/src\/mux\.rs/.test(mut),
  "mutate.ps1 still names src-tauri/src/mux.rs");

// lifecycle.ps1 runs gterminal-report.exe from beside the app, and the
// reporter is gterminal-core's binary: a build of the root package alone
// leaves it out, and the suite fails on a missing file rather than on
// anything it tests.
for (const wf of ["ci.yml", "store-publish.yml", "dev-build.yml", "endurance.yml"]) {
  const text = read(".github", "workflows", wf);
  const builds = text.match(/run: cargo build --manifest-path src-tauri\/Cargo\.toml[^\n]*/g) ?? [];
  check(`${wf} builds the whole workspace, reporter included`, builds.length > 0 && builds.every((b) => b.includes("--workspace")),
    `cargo build without --workspace in ${wf}: ${builds.join(" | ") || "(none)"}`);
}
check("coverage builds the reporter too", /& cargo build --workspace/.test(cov) && !/& cargo build(?! --workspace)/.test(cov),
  "coverage.ps1's instrumented build needs --workspace");
if (failed) { console.log(`${failed} workspace check(s) failed`); process.exit(1); }
console.log("all workspace checks passed");
