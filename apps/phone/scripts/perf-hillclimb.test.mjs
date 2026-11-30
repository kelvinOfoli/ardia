import { spawnSync } from "node:child_process";
import assert from "node:assert/strict";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

test("perf-hillclimb's evidence checks hold: decode, alignment inputs, usable page, records", () => {
  const script = fileURLToPath(new URL("./perf-hillclimb/hillclimb_test.py", import.meta.url));
  const run = spawnSync("python3", ["-I", script], { encoding: "utf8", timeout: 300000 });
  assert.equal(run.status, 0, `${run.stdout}\n${run.stderr}`.slice(-6000));
});
