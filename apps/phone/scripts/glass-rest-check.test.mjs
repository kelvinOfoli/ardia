import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const script = fileURLToPath(new URL("./glass-rest-check", import.meta.url));

const stamp = (seconds) => {
  const at = new Date(Date.UTC(2026, 11, 1, 0, 12, 0) + seconds * 1000).toISOString();
  return `${at.slice(0, 10)} ${at.slice(11, 23)}`;
};

const line = (seconds, message) => `${stamp(seconds)} Df Ardia[1:2] (Foundation) ${message}`;

function judge(lines) {
  const folder = mkdtempSync(join(tmpdir(), "glass-rest-check-"));
  try {
    const log = join(folder, "rest.log");
    writeFileSync(log, ["Filtering the log data using \"composedMessage CONTAINS PAGELAB\"", ...lines].join("\n"));
    return spawnSync("python3", [script, "--judge-rest", log], { encoding: "utf8" });
  } finally {
    rmSync(folder, { recursive: true, force: true });
  }
}

const launch = line(0, "ARDIA build 25d8ac188 dirty: no from the export of the commit");

test("a glass that rests and keeps refreshing its picture passes", () => {
  const result = judge([launch, line(1.5, "PAGELAB time glass pdf ask 1"), line(2.4, "PAGELAB glass doze on: 3 surfaces still for 30 frames"), line(11.5, "PAGELAB time glass pdf ask 2"), line(21.8, "PAGELAB time glass pdf ask 3")]);
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assert.match(result.stdout, /PASS rest/);
});

test("a glass that stops refreshing its picture after one refresh in the window fails", () => {
  const result = judge([launch, line(1.5, "PAGELAB time glass pdf ask 1"), line(2.4, "PAGELAB glass doze on: 3 surfaces still for 30 frames"), line(11.5, "PAGELAB time glass pdf ask 2")]);
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stdout, /FAIL rest: .*18\.5 s/);
});

test("a log that goes silent after the glass rests fails instead of reading as rested", () => {
  const result = judge([launch, line(1.5, "PAGELAB time glass pdf ask 1"), line(2.4, "PAGELAB glass doze on: 3 surfaces still for 30 frames")]);
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stdout, /FAIL rest: .*28\.5 s/);
});

test("a glass that never rests fails", () => {
  const busy = [launch];
  for (let second = 1; second < 31; second += 1) busy.push(line(second, "PAGELAB glass frames method=auto surfaces=3 frames=60"));
  for (let second = 2; second < 31; second += 2) busy.push(line(second + 0.2, `PAGELAB time glass pdf ask ${second}`));
  const result = judge(busy);
  assert.equal(result.status, 1, result.stdout + result.stderr);
  assert.match(result.stdout, /never rested/);
});

test("a log that never shows the app starting is a failed step, not a verdict", () => {
  const result = judge([line(2.4, "PAGELAB glass doze on: 3 surfaces still for 30 frames"), line(11.5, "PAGELAB time glass pdf ask 2")]);
  assert.equal(result.status, 2, result.stdout + result.stderr);
});
