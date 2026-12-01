import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";

const patchName = "chromium-fullscreen-ignores-own-capture.patch";
const wakeLockPatch = "chromium-capture-wake-lock-awake-only.patch";
const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const layer = (file) => read(`../../../engine/chromium/src/chrome/browser/ardia/${file}`);
const core = (file) => read(`../../../engine/ardiacore/src/ardia/core/${file}`);
const patchUrl = new URL(`../../../engine/patches/${patchName}`, import.meta.url);
const patch = existsSync(patchUrl) ? readFileSync(patchUrl, "utf8") : "";
const series = read("../../../engine/patches/series")
  .split("\n")
  .map((line) => line.trim())
  .filter((line) => line && !line.startsWith("#"))
  .map((line) => {
    const [kind, name, platform = "all"] = line.split(/\s+/);
    return { kind, name, platform };
  });
const flat = (text) => text.replace(/\s+/g, " ").replace(/\( /g, "(");
const patchLines = patch.split("\n");
const added = patchLines.filter((line) => line.startsWith("+") && !line.startsWith("+++")).map((line) => line.slice(1).trim());
const removed = patchLines.filter((line) => line.startsWith("-") && !line.startsWith("---")).map((line) => line.slice(1).trim());
const addedText = added.join("\n").replace(/\s+/g, " ");

const requirePatch = () => {
  assert.ok(patch, `page full screen never leaves the tab while ardia browse holds it: ${patchName} is missing`);
};

test("the patch is applied right after the capturer-count patch, shared by every platform", () => {
  requirePatch();
  const at = series.findIndex((step) => step.kind === "chromium" && step.name === wakeLockPatch);
  assert.ok(at >= 0, `${wakeLockPatch} is not in the series`);
  assert.deepEqual(series[at + 1], { kind: "chromium", name: patchName, platform: "all" });
});

test("the patch edits the full screen controller and the web contents it asks", () => {
  requirePatch();
  for (const file of [
    "chrome/browser/ui/exclusive_access/fullscreen_controller.cc",
    "content/browser/web_contents/web_contents_impl.cc",
    "content/browser/web_contents/web_contents_impl.h",
  ]) {
    assert.ok(patch.includes(`--- a/${file}`), `${patchName} does not edit ${file}`);
  }
});

test("full screen within a tab needs a visible capturer that is not one of Ardia's own holds", () => {
  requirePatch();
  assert.ok(removed.includes("if (web_contents->IsBeingVisiblyCaptured()) {"));
  assert.ok(added.includes("if (content::ArdiaIsVisiblyCapturedByOthers(web_contents)) {"));
  assert.ok(added.includes('#include "ardia/core/ac_content_hooks.h"  // nogncheck'));
});

test("a tab counts as captured by others when its visible capturers exceed Ardia's own holds", () => {
  requirePatch();
  assert.ok(addedText.includes("int (*g_ardia_own_visible_capture_count)(WebContents* contents) = nullptr;"));
  assert.ok(addedText.includes("bool ArdiaIsVisiblyCapturedByOthers(WebContents* contents) {"));
  assert.ok(addedText.includes("g_ardia_own_visible_capture_count ? g_ardia_own_visible_capture_count(contents) : 0;"));
  assert.ok(addedText.includes("visible_capturer_count_ > own;"));
  assert.ok(addedText.includes("friend bool ArdiaIsVisiblyCapturedByOthers(WebContents* contents);"));
  assert.ok(!removed.some((line) => line.includes("IsBeingCaptured")), "real tab capture keeps Chrome's own checks");
});

test("the patch holds no comments", () => {
  requirePatch();
  const comment = added.filter((line) => /^(\/\/|\/\*|\*|#(?!include ))/.test(line));
  assert.deepEqual(comment, []);
});

test("the hooks are declared for the engine layer and the patched content layer", () => {
  const hooks = core("ac_content_hooks.h").replace(/\s+/g, " ");
  assert.ok(hooks.includes("extern int (*g_ardia_own_visible_capture_count)(WebContents* contents);"));
  assert.ok(hooks.includes("bool ArdiaIsVisiblyCapturedByOthers(WebContents* contents);"));
});

test("every Ardia hold that keeps a tab visible goes through KeepTabVisible, which counts it", () => {
  const header = layer("ac_cli_visible_tabs.h");
  assert.ok(header.includes("KeepTabVisible(content::WebContents* contents)"));
  const visible = flat(layer("ac_cli_visible_tabs.cc"));
  assert.ok(visible.includes("base::ScopedClosureRunner KeepTabVisible(content::WebContents* contents) {"));
  assert.ok(visible.includes("contents->IncrementCapturerCount(gfx::Size(), kStayHidden, kStayAwake, kIsActivity)"));
  assert.ok(visible.includes("content::g_ardia_own_visible_capture_count = &OwnVisibleCaptureCount;"));
  assert.equal(visible.split("IncrementCapturerCount(").length - 1, 1, "only the helper takes a visible count");
  assert.ok(visible.includes("OwnVisibleHolds::FromWebContents(contents)->Add();"), "the helper counts the hold");
  assert.ok(visible.includes("capture = KeepTabVisible(contents);"), "a DevTools client's hold is counted");

  const veto = core("ac_discard_veto.mm");
  assert.ok(veto.includes('#include "chrome/browser/ardia/ac_cli_visible_tabs.h"'));
  assert.ok(veto.includes("capture_ = ardia::KeepTabVisible(&GetWebContents());"), "the live hold is counted");
  assert.ok(!veto.includes("IncrementCapturerCount("));

  const sessions = flat(layer("ac_cli_devtools_sessions.cc"));
  assert.ok(sessions.includes("drawing_ = full_ ? KeepTabVisible(contents)"), "a full-scope session's hold is counted");
  assert.ok(sessions.includes("contents->IncrementCapturerCount(gfx::Size(), true, false, false)"), "a read-only session stays hidden");
});

test("the Windows engine accepts the shared patch and both engine docs have a row for it", () => {
  const accepted = read("../../../scripts/windows/engine/accepted-patches.txt").split("\n");
  assert.ok(accepted.includes(patchName), "scripts/windows/engine/accepted-patches.txt does not list it");
  const docs = read("../../../docs/engine-build.md");
  const row = docs.split("\n").find((line) => line.includes(`\`${patchName}\``)) ?? "";
  assert.ok(row, `docs/engine-build.md has no row for ${patchName}`);
  assert.ok(row.includes("KeepTabVisible") && /tab capture/.test(row), "the row does not say what stays as in Chrome");
  const windows = read("../../../docs/engine-build-windows.md");
  assert.ok(windows.split("\n").some((line) => line.includes(`\`${patchName}\``) && line.includes("applies")), "docs/engine-build-windows.md has no row for it");
});
