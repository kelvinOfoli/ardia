import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, copyFileSync, chmodSync, realpathSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = join(dirname(fileURLToPath(import.meta.url)), "../..");
const archive = join(root, "scripts/release/gpui-archive.sh");
const PLUGINS = "apps/browser/official-plugins.json";

function fakePort() {
  const tree = realpathSync(mkdtempSync(join(tmpdir(), "gpui-archive-port-")));
  mkdirSync(join(tree, "crates/ardia-app/resources"), { recursive: true });
  mkdirSync(join(tree, "scripts"), { recursive: true });
  mkdirSync(dirname(join(tree, PLUGINS)), { recursive: true });
  writeFileSync(join(tree, "crates/ardia-app/Cargo.toml"), "[package]\nname = \"ardia-app\"\n");
  writeFileSync(join(tree, "crates/ardia-app/resources/Ardia.entitlements"), `<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict/></plist>`);
  copyFileSync(join(root, PLUGINS), join(tree, PLUGINS));
  writeFileSync(join(tree, "rust-toolchain.toml"), "[toolchain]\nchannel = \"1.100.0\"\n");
  writeFileSync(join(tree, "scripts/build-gpui-macos.sh"), `#!/usr/bin/env bash\npwd -P > ${JSON.stringify(join(tree, "built-from"))}\nprintf "%s\\n" "$@" > ${JSON.stringify(join(tree, "built-with"))}\necho "error[E0658]: the reason the build failed"\nexit 1\n`);
  chmodSync(join(tree, "scripts/build-gpui-macos.sh"), 0o755);
  return tree;
}

test("the port is built from its own checkout, where rustup reads its toolchain pin, and a failure shows the compiler's error", () => {
  const tree = fakePort();
  const dist = mkdtempSync(join(tmpdir(), "gpui-archive-dist-"));
  const result = spawnSync("bash", [archive, dist, "/nonexistent/Chromium Framework.framework", join(dist, "target"), "0.2.50-nightly.1", "142", "nightly", "14.0"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, GPUI_TREE: tree },
  });
  assert.notEqual(result.status, 0);
  assert.equal(readFileSync(join(tree, "built-from"), "utf8").trim(), tree, result.stderr);
  assert.match(result.stderr, /error\[E0658\]: the reason the build failed/);
  assert.match(result.stderr, /the GPUI app didn't build/);
});

test("release archives build the port with release branding, never the dev build's name and icon", () => {
  const tree = fakePort();
  const dist = mkdtempSync(join(tmpdir(), "gpui-archive-dist-"));
  spawnSync("bash", [archive, dist, "/nonexistent/Chromium Framework.framework", join(dist, "target"), "0.2.50", "143", "stable", "14.0"], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, GPUI_TREE: tree },
  });
  const args = readFileSync(join(tree, "built-with"), "utf8").trim().split("\n");
  const brand = args.indexOf("--brand");
  assert.ok(brand >= 0, `the bundler ran with ${args.join(" ")}`);
  assert.equal(args[brand + 1], "release");
});
