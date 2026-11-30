import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const swift = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "../../../packages/shell/ios/WindowManager.swift"), "utf8");

const body = (header) => {
  const start = swift.indexOf(header);
  assert.ok(start >= 0, `missing ${header}`);
  const end = swift.indexOf("\n  }\n", start);
  return swift.slice(start, end < 0 ? swift.length : end);
};

const HELPER = "private func syncInitialFullScreen(_ window: NSWindow, _ entry: ManagedWindow) {";

test("a window that is already full screen is recorded as full screen the way the did-enter notification records it", () => {
  const helper = body(HELPER);
  assert.match(
    helper,
    /guard isMainWindow\(window\), !entry\.isFullScreen, ArdiaChromeWindowHost\.windowIsFullScreen\(window\),\s*!FullScreenLifecycle\.shared\.isUnresolved\(window\)\s*else \{ return \}/,
  );
  assert.match(
    helper,
    /entry\.isFullScreen = true\s*sendFullScreen\(window, id: entry\.id, on: true\)\s*fullScreen\.entered\(entry\.id\)/,
  );
});

test("a shown window checks for full screen once its notifications are attached, before the restore queue moves on", () => {
  const show = body("private func show(");
  assert.match(show, /observeFrame\(window\)\s*syncInitialFullScreen\(window, entry\)\s*reportFrame\(window\)/);
  assert.ok(show.indexOf("syncInitialFullScreen(window, entry)") < show.indexOf("fullScreen.windowShown(id)"));
});

test("a window swapped in for another checks for full screen once its notifications are attached", () => {
  const adopt = body("private func adopt(from: NSWindow, to: NSWindow) {");
  assert.match(adopt, /observeFrame\(to\)\s*syncInitialFullScreen\(to, entry\)\s*reportFrame\(to\)/);
});
