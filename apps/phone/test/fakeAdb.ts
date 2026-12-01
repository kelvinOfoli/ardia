import fs from "node:fs";
import path from "node:path";

const SCRIPT = `#!/usr/bin/env node
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");
let args = process.argv.slice(2);
if (args[0] === "-s") args = args.slice(2);
const [kind, command] = args;
if (process.env.FAKE_ADB_LOG) fs.appendFileSync(process.env.FAKE_ADB_LOG, kind + " " + command + "\\n");
const pendingWrites = path.join(__dirname, "fake-adb-pending");
function landWritesDue() {
  if (!fs.existsSync(pendingWrites)) return;
  for (const name of fs.readdirSync(pendingWrites).filter((entry) => entry.endsWith(".json")).sort()) {
    const ticket = path.join(pendingWrites, name);
    const pending = JSON.parse(fs.readFileSync(ticket, "utf8"));
    if (pending.checksLeft > 0) {
      fs.writeFileSync(ticket, JSON.stringify({ ...pending, checksLeft: pending.checksLeft - 1 }));
      continue;
    }
    spawnSync("sh", ["-c", pending.command], { input: fs.readFileSync(pending.held), stdio: ["pipe", "inherit", "inherit"] });
    fs.rmSync(pending.held, { force: true });
    fs.rmSync(ticket, { force: true });
  }
}
if (kind === "exec-in") {
  const first = command.split(/\\s*(?:&&|\\|\\||;)\\s*/)[0];
  let input = fs.readFileSync(0);
  if (process.env.FAKE_ADB_TRUNCATE === "1") input = input.subarray(0, Math.floor(input.length / 2));
  const checksFirst = Number(process.env.FAKE_ADB_WRITE_LANDS_AFTER_CHECKS || 0);
  if (checksFirst > 0) {
    fs.mkdirSync(pendingWrites, { recursive: true });
    const id = String(process.pid) + "-" + String(fs.readdirSync(pendingWrites).length).padStart(6, "0");
    const held = path.join(pendingWrites, id + ".bytes");
    fs.writeFileSync(held, input);
    fs.writeFileSync(path.join(pendingWrites, id + ".json"), JSON.stringify({ command: first, held, checksLeft: checksFirst }));
    process.exit(0);
  }
  spawnSync("sh", ["-c", first], { input, stdio: ["pipe", "inherit", "inherit"] });
  process.exit(0);
}
if (kind === "shell") landWritesDue();
const result = spawnSync("sh", ["-c", command], { stdio: "inherit" });
process.exit(result.status ?? 1);
`;

export function writeFakeAdb(dir: string): string {
  const file = path.join(dir, "fake-adb");
  fs.writeFileSync(file, SCRIPT, { mode: 0o755 });
  return file;
}
