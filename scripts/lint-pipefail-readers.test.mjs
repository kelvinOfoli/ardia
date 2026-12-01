import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, findEarlyReaders, lintRepository } from "./lint-pipefail-readers.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

const RELEASE_PATH_UNTIL_NIGHTLY_2 = new Set([
  ".claude/skills/release/scripts/channel-test.sh",
  ".claude/skills/release/scripts/delta-test.sh",
  ".claude/skills/release/scripts/feed.sh",
  ".claude/skills/release/scripts/gpui-smoke.sh",
  ".claude/skills/release/scripts/handoff-race.sh",
  ".claude/skills/release/scripts/smoke.sh",
  ".claude/skills/release/scripts/update-test.sh",
  ".github/release/signing.sh",
  ".github/workflows/ios-release.yml",
  ".github/workflows/release.yml",
  ".github/workflows/windows.yml",
  "apps/phone/scripts/release-ios",
  "infra/site/deploy.sh",
  "scripts/build-gpui-macos.sh",
  "scripts/engine/ci/publish.sh",
  "scripts/lib/engine-symbols-published.sh",
  "scripts/linux/deb-install-test.sh",
  "scripts/linux/flatpak-install-test.sh",
  "scripts/release.sh",
  "scripts/release/gpui-archive.sh",
  "scripts/release/notarize.sh",
  "scripts/release/official-signatures.sh",
  "scripts/release/package.sh",
]);

const strict = "#!/usr/bin/env bash\nset -euo pipefail\n";
const found = (body, path = "scripts/example.sh") => findEarlyReaders(path, strict + body).map((finding) => finding.kind);

test("readers that stop early are found under pipefail", () => {
  for (const body of [
    "if printf '%s\\n' \"$x\" | grep -q y; then :; fi\n",
    "printf '%s\\n' \"$x\" | grep -qvx y || echo no\n",
    "ls | grep -E -q '^a'\n",
    "ls | grep --quiet a\n",
    "ls | grep -m1 a\n",
    "first=\"$(ls | head -1)\"\n",
    "first=\"$(ls | head -n 3)\"\n",
    "ls | sed 1q\n",
    "ls | awk '{ print; exit }'\n",
    "ls | awk -F '\\t' -v u=x '$1 == u { print; exit }'\n",
    "ls | awk 'NR > 3 { exit } { print }'\n",
    "ls | sed '/x/q'\n",
    "ls | sed -n '/x/{p;q}'\n",
    "ls | sed q\n",
    "ls | sed -e 's/a/b/' -e '1q'\n",
    "ls | sed -E '/a|b/q'\n",
    "ls | sed 's/|//;1q'\n",
    "ls | sed --expression=1q\n",
    "ls | sed -e1q\n",
    "printf '%s\\n' \"$large\" \\\\| head -1\n",
    "ls | read first\n",
    "ls |\n  grep -q a\n",
    "ls \\\n  | head -1\n",
    "ls |& head -1\n",
    'echo "$(ls | head -1)"\n',
    "x=`ls | head -1`\n",
    "(cd /tmp && ls | grep -q a)\n",
    "check='\nset -euo pipefail\nls | head -1\n'\ndocker run img bash -c \"$check\"\n",
    "check='\nset -euo pipefail\necho \"don'\"'\"'t\"\nls | head -1\n'\n",
  ]) {
    assert.equal(found(body).length, 1, body);
  }
});

test("readers that read everything, and lines that only look like pipes, are left alone", () => {
  for (const body of [
    "grep -q y <<<\"$x\"\n",
    "grep -q y file.txt\n",
    "ls | grep y >/dev/null\n",
    "ls | grep -c y\n",
    "ls | awk 'NR == 1'\n",
    "ls | awk 'NR == 1 && /a/ { found = 1 } END { exit !found }'\n",
    "[ \"$(ls | awk '{ print $1 }')\" = x ] || { echo no; exit 1; }\n",
    "true || head -1 file\n",
    "ls |& tee log\n",
    "# ls | grep -q a\n",
    "ls | sort | tail -1\n",
    "ls || grep -q a file\n",
    "echo \\| head -1\n",
    "ls | awk 'END { if (NR) { print NR } exit 0 }'\n",
    "ls | awk '{ print \"exit\" }'\n",
    "ls | sed 's/q//'\n",
    "ls | sed -n 's/.*SHA: //p'\n",
    "ls | sed '$d'\n",
    "ls | sed 's/|//'\n",
    "ls | sed --expression='s/a/b/'\n",
  ]) {
    assert.deepEqual(found(body), [], body);
  }
});

test("text that only shows a pipeline is flagged too, since the check reads text rather than parsing shell", () => {
  for (const body of [
    'echo "example | head -1"\n',
    "echo 'run ls | grep -q a first'\n",
    "cat <<'EOF'\nls | grep -q a\nEOF\n",
    "cat <<EOF\n$(printf x | head -1)\nEOF\n",
    "printf '%s\\n' $'don\\'t # literal'; ls | head -1\n",
  ]) {
    assert.equal(found(body).length, 1, body);
  }
});

test("only scripts that turn pipefail on are judged", () => {
  assert.deepEqual(findEarlyReaders("scripts/plain.sh", "#!/bin/sh\nls | grep -q a\n"), []);
  assert.deepEqual(findEarlyReaders("scripts/no-extension", "#!/usr/bin/env bash\nset -eo pipefail\nls | head -1\n").length, 1);
  assert.deepEqual(findEarlyReaders("scripts/notes.md", "set -o pipefail\nls | head -1\n"), []);
  assert.equal(findEarlyReaders(".github/workflows/x.yml", "defaults:\n  run:\n    shell: bash\nsteps:\n  - run: ls | grep -q a\n").length, 1);
  assert.deepEqual(findEarlyReaders(".github/workflows/x.yml", "steps:\n  - run: ls | grep -q a\n"), []);
  assert.equal(findEarlyReaders(".github/workflows/x.yml", "jobs:\n  a:\n    steps:\n      - run: 'ls | head -1'\n        shell: bash\n").length, 1);
  const blockStep = "defaults:\n  run:\n    shell: bash\nsteps:\n  - name: wait\n    run: |\n      grep -q ready status.txt\n      ls | head -1\n    env:\n      A: \"don't | head -1\"\n";
  assert.deepEqual(findEarlyReaders(".github/workflows/x.yml", blockStep).map((finding) => finding.line), [8]);
});

test("an early reader turns a match into a failure under pipefail, and reading everything does not", () => {
  const hits = (pipeline) =>
    spawnSync("bash", ["-c", `set -o pipefail\nhits=0\nfor n in $(seq 1 20); do if ${pipeline}; then hits=$((hits + 1)); fi; done\necho "$hits"\n`], {
      encoding: "utf8",
    }).stdout.trim();
  assert.equal(hits("yes first | grep -q '^first$'"), "0");
  assert.equal(hits("printf 'first\\n%.0s' $(seq 1 3000) | grep '^first$' >/dev/null"), "20");
});

test("no shell script or workflow in the repository stops reading early under pipefail", () => {
  const findings = lintRepository(root).filter((finding) => !RELEASE_PATH_UNTIL_NIGHTLY_2.has(finding.path));
  assert.deepEqual(
    findings.map(describe),
    [],
    "Rewrite these to read all of their input (grep PAT >/dev/null, awk 'NR == 1', grep -q PAT <<<\"$output\", or capture the output first); `node scripts/lint-pipefail-readers.mjs --help` says why.",
  );
});
