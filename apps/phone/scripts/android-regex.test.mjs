import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const repository = fileURLToPath(new URL("../../../", import.meta.url));
const androidRoots = ["apps/phone/android", "packages/phone/android"];
const androidSource = /\.(kt|java)$/;
const testPath = /(^|\/)src\/(test|androidTest)\//;

const jvmOnlyRegex = [
  { name: "the U flag", pattern: /\(\?[a-zA-Z-]*U[a-zA-Z-]*[):]/ },
  { name: "UNICODE_CHARACTER_CLASS", pattern: /UNICODE_CHARACTER_CLASS/ },
  { name: "CANON_EQ", pattern: /\bCANON_EQ\b/ },
];

function androidFiles() {
  const listed = execFileSync("git", ["ls-files", "-z", "-co", "--exclude-standard", "--", ...androidRoots], { cwd: repository, encoding: "utf8" });
  return listed.split("\0").filter((path) => androidSource.test(path) && !testPath.test(path) && !path.includes("/node_modules/"));
}

test("Android code uses no regex option that only the JVM's engine accepts", () => {
  const files = androidFiles();
  assert.ok(files.length > 50, `expected the phone's Android sources, found ${files.length}`);
  const offenders = [];
  for (const path of files) {
    const source = readFileSync(join(repository, path), "utf8");
    for (const { name, pattern } of jvmOnlyRegex) {
      const match = source.match(pattern);
      if (match) offenders.push(`${path}: ${name} (${match[0]})`);
    }
  }
  assert.deepEqual(
    offenders,
    [],
    "Kotlin unit tests run on the JVM, whose regex engine accepts these. A phone compiles the same pattern with ICU, which " +
      "throws on them, so the tests pass and the app crashes the first time the pattern is built. ICU's \\d, \\w and \\s are " +
      "already Unicode-aware; where the JVM must match the same text, spell the class out (\\p{Nd}, [\\s\\p{Z}]).",
  );
});
