import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { test } from "node:test";

const SRC = join(import.meta.dirname, "..", "src");

const PER_FRAME = new Set(["transform", "opacity"]);

const REDRAWS_OR_LAYS_OUT = new Set([
  "borderRadius",
  "borderTopLeftRadius",
  "borderTopRightRadius",
  "borderBottomLeftRadius",
  "borderBottomRightRadius",
  "backgroundColor",
  "borderColor",
  "borderWidth",
  "shadowColor",
  "shadowOpacity",
  "shadowRadius",
  "elevation",
  "overflow",
  "zIndex",
  "width",
  "height",
  "top",
  "left",
  "right",
  "bottom",
]);

const KNOWN = {
  "components/search/SearchTray.tsx": 1,
};

function sources(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return sources(path);
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

function braceKind(body, at, enclosing) {
  if (enclosing === "pattern") return "pattern";
  const before = body.slice(0, at).trimEnd();
  if (/\b(const|let|var)$/.test(before)) return "pattern";
  return /[(,:[=?|&]$/.test(before) || /\breturn$/.test(before) ? "object" : "block";
}

function objectKeys(body) {
  const keys = new Set();
  const open = [];
  for (let at = 0; at < body.length; at += 1) {
    const char = body[at];
    if (char === "{") open.push(braceKind(body, at, open.at(-1)));
    else if (char === "[") open.push(open.at(-1) === "pattern" || /\b(const|let|var)$/.test(body.slice(0, at).trimEnd()) ? "pattern" : "[");
    else if (char === "(") open.push("(");
    else if (char === "}" || char === ")" || char === "]") open.pop();
    else if (open.at(-1) === "object" && /[A-Za-z]/.test(char) && !/[\w$.]/.test(body[at - 1] ?? "")) {
      const key = /^[A-Za-z]+/.exec(body.slice(at))[0];
      const before = body.slice(0, at).trimEnd().at(-1);
      const after = body.slice(at + key.length).trimStart()[0];
      if ((before === "{" || before === ",") && (after === ":" || after === "," || after === "}")) keys.add(key);
      at += key.length - 1;
    }
  }
  return keys;
}

export function mixedStyles(text) {
  const found = [];
  const opener = /useAnimatedStyle\(/g;
  for (let match = opener.exec(text); match; match = opener.exec(text)) {
    let depth = 1;
    let at = opener.lastIndex;
    while (depth > 0 && at < text.length) {
      if (text[at] === "(") depth += 1;
      else if (text[at] === ")") depth -= 1;
      at += 1;
    }
    const keys = objectKeys(text.slice(opener.lastIndex, at));
    const perFrame = [...keys].filter((key) => PER_FRAME.has(key));
    const heavy = [...keys].filter((key) => REDRAWS_OR_LAYS_OUT.has(key));
    if (perFrame.length && heavy.length) found.push({ line: text.slice(0, match.index).split("\n").length, perFrame, heavy });
  }
  return found;
}

test("an animated style that moves or fades every frame doesn't also carry a prop that redraws or lays out the view", () => {
  const over = [];
  for (const path of sources(SRC)) {
    const file = relative(SRC, path);
    const mixed = mixedStyles(readFileSync(path, "utf8"));
    const allowed = KNOWN[file] ?? 0;
    if (mixed.length > allowed) {
      over.push(`${file}: ${mixed.map((style) => `line ${style.line} returns ${style.heavy.join(", ")} with ${style.perFrame.join(", ")}`).join("; ")}`);
    }
  }
  assert.deepEqual(
    over,
    [],
    "Reanimated re-sends a whole animated style whenever any of its values changes, so a radius, colour or size returned beside a per-frame transform or opacity is set again on every frame and redraws or re-lays out the view. Give it its own useAnimatedStyle.",
  );
});

test("the list of known mixed styles only shrinks", () => {
  for (const [file, allowed] of Object.entries(KNOWN)) {
    const mixed = mixedStyles(readFileSync(join(SRC, file), "utf8")).length;
    assert.ok(mixed <= allowed, `${file} has ${mixed}`);
    assert.equal(mixed, allowed, `${file} now mixes ${mixed} style(s), fewer than ${allowed}: lower its entry in KNOWN`);
  }
});

test("the check sees a radius beside a scale and not two styles kept apart", () => {
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => ({ transform: [{ scale: s.value }], borderRadius: r }));").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => ({ transform: [{ scale: s.value }] }));\nconst b = useAnimatedStyle(() => ({ borderRadius: r }));").length, 0);
});

test("the check sees a prop written as a shorthand", () => {
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const borderRadius = r.value; return { transform: [{ scale: s.value }], borderRadius }; });").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => ({ opacity, width }));").length, 1);
});

test("the check doesn't read a call's arguments or a destructured name as a returned prop", () => {
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const pose = place(side, at, width); return { opacity: pose.o, transform: [{ translateX: pose.x }] }; });").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const { pose: p, top, place } = placed.value; return { opacity: p.o, transform: [{ translateY: top }] }; });").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const { layout: { width } } = metrics.value; return { opacity: width > 0 ? 1 : 0 }; });").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const [{ width }] = sizes.value; return { opacity: width > 0 ? 1 : 0 }; });").length, 0);
});

test("the check reads an object that follows a logical operator", () => {
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { return cached.value || { transform: [{ scale: s.value }], borderRadius: r.value }; });").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => cached.value ?? { opacity: o.value, width: w.value });").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => (on.value && { transform: [{ scale: s.value }], borderRadius: r.value }) || {});").length, 1);
});
