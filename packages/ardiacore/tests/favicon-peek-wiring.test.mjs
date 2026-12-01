import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const favicons = read("../../../engine/chromium/src/chrome/browser/ardia/ac_favicons.cc");
const patch = read("../../../engine/patches/chromium-favicon-peek-without-recovery.patch");
const flat = (text) => text.replace(/\s+/g, " ");

const between = (text, start, end) => {
  const from = text.indexOf(start);
  assert.ok(from >= 0, `ac_favicons.cc no longer has: ${start}`);
  const to = text.indexOf(end, from + start.length);
  assert.ok(to > from, `ac_favicons.cc no longer has: ${end}`);
  return text.slice(from, to);
};

test("a peek's page read never falls back to the host, so it never reaches the History database's recovery", () => {
  const read = flat(between(favicons, "void PageIcon(", "void Icon("));
  assert.ok(read.includes("return backend->GetFaviconsForURL(page, types, {size}, false);"), "the backend read passes fallback_to_host = false");
  assert.ok(!read.includes("backend->GetFaviconsForURL(page, types, {size}, fallback_to_host)"), "the caller's fallback_to_host never reaches the backend read");
});

test("a peek read that hit a database error answers a miss, even with rows read before the error", () => {
  const task = flat(between(favicons, "class ReadWithoutRecovery", "bool DrawnWithoutTheDatabase"));
  assert.ok(task.includes("failed_ = favicon::ArdiaRunWithoutRecovery("), "the read records whether a database error was held back");
  assert.ok(task.includes("failed_ || found_.empty()"), "a failed read answers an empty result");
  assert.ok(flat(favicons).includes("bool ArdiaRunWithoutRecovery(base::FunctionRef<void()> run);"));
  assert.ok(flat(patch).includes("+bool ArdiaRunWithoutRecovery(base::FunctionRef<void()> run) {"));
  assert.ok(flat(patch).includes("g_ardia_read_failed = true;"), "the held-back error is recorded for the caller");
});

test("pages Chromium draws without the database keep its native path, isolated web apps included", () => {
  const native = flat(between(favicons, "bool DrawnWithoutTheDatabase", "GURL StoredPageFor"));
  for (const scheme of ["content::kChromeUIScheme", "extensions::kExtensionScheme", "webapps::kIsolatedAppScheme"]) {
    assert.ok(native.includes(scheme), `${scheme} goes through FaviconService`);
  }
});
