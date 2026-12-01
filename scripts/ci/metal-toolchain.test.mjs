import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..", "..");
const script = join(here, "metal-toolchain.sh");

test("nothing but scripts/ci/metal-toolchain.sh downloads the Metal toolchain", () => {
  const found = execFileSync("git", ["-C", repo, "grep", "-l", "-e", ["-downloadComponent", "MetalToolchain"].join(" "), "--", ".github", "scripts"], { encoding: "utf8" })
    .split("\n")
    .filter(Boolean);
  assert.deepEqual(found, ["scripts/ci/metal-toolchain.sh"], "call scripts/ci/metal-toolchain.sh instead: it retries Apple's catalog and waits for the mount");
});

test("the Agent check workflow runs main's own CI scripts, never the checked-out branch's", () => {
  const workflow = readFileSync(join(repo, ".github/workflows/agent-check.yml"), "utf8");
  const steps = workflow.split("\n").filter((line) => !/^\s+description:/.test(line));
  const fromBranch = steps.filter((line) => /scripts\//.test(line) && !/\.agent-check-tools\/scripts\/|sparse-checkout: \/scripts\/ci\//.test(line));
  assert.deepEqual(fromBranch, [], "it runs on main's workflow against any branch, so its own steps take scripts from .agent-check-tools (github.workflow_sha)");
  assert.match(workflow, /ref: \$\{\{ github\.workflow_sha \}\}\n\s+path: \.agent-check-tools/);
});

function stubs(t, { failedFetches = 0, mountAfterPolls = 0, installed = false }) {
  const dir = mkdtempSync(join(tmpdir(), "metal-toolchain-test-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const bin = join(dir, "bin");
  mkdirSync(bin);
  const state = join(dir, "state");
  mkdirSync(state);
  if (installed) writeFileSync(join(state, "mounted"), "");
  const write = (name, body) => {
    writeFileSync(join(bin, name), `#!/bin/bash\nstate=${JSON.stringify(state)}\n${body}\n`);
    chmodSync(join(bin, name), 0o755);
  };
  write("xcrun", '[ "$1" = metal ] && [ -e "$state/mounted" ]');
  write(
    "xcodebuild",
    `echo "$*" >> "$state/calls"
case "$1" in
  -downloadComponent)
    n=$(( $(cat "$state/fetches" 2>/dev/null || echo 0) + 1 )); echo $n > "$state/fetches"
    [ $n -gt ${failedFetches} ] || { echo "xcodebuild: error: Failed fetching catalog" >&2; exit 70; }
    touch "$state/downloaded" ;;
  -showComponent)
    n=$(( $(cat "$state/polls" 2>/dev/null || echo 0) + 1 )); echo $n > "$state/polls"
    [ -e "$state/downloaded" ] && [ $n -ge ${mountAfterPolls} ] && touch "$state/mounted"; true ;;
  -version) echo "Build version 27A1" ;;
esac`,
  );
  write("sleep", 'echo "$1" >> "$state/sleeps"');
  const run = () => spawnSync(script, [], { encoding: "utf8", env: { ...process.env, PATH: `${bin}:${process.env.PATH}` } });
  const read = (name) => {
    try {
      return readFileSync(join(state, name), "utf8").trim().split("\n").filter(Boolean);
    } catch {
      return [];
    }
  };
  return { run, read };
}

test("an installed toolchain is left alone", (t) => {
  const { run, read } = stubs(t, { installed: true });
  assert.equal(run().status, 0);
  assert.deepEqual(read("calls"), []);
});

test("failed catalog fetches are retried 20 and 40 s apart, then it waits for the mount", (t) => {
  const { run, read } = stubs(t, { failedFetches: 2, mountAfterPolls: 3 });
  const result = run();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(read("fetches")[0], "3");
  assert.deepEqual(read("sleeps"), ["20", "40", "5", "5"]);
});

test("four failed fetches fail with Apple's catalog named", (t) => {
  const { run, read } = stubs(t, { failedFetches: 4 });
  const result = run();
  assert.equal(result.status, 1);
  assert.match(result.stderr, /catalog didn't serve the Metal toolchain after 4 tries/);
  assert.deepEqual(read("sleeps"), ["20", "40", "60"]);
});

test("a download that never mounts fails after 30 s with the Xcode build", (t) => {
  const { run, read } = stubs(t, { mountAfterPolls: 1000 });
  const result = run();
  assert.equal(result.status, 1);
  assert.match(result.stderr, /didn't mount for Xcode 27A1/);
  assert.equal(read("sleeps").length, 6);
});
