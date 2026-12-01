import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { test } from "node:test";
import ts from "typescript";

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
};

function sources(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return sources(path);
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

function unwrapped(node) {
  let at = node;
  while (ts.isParenthesizedExpression(at) || ts.isAsExpression(at) || ts.isSatisfiesExpression(at) || ts.isNonNullExpression(at)) at = at.expression;
  return at;
}

const BRANCHING = new Set([ts.SyntaxKind.BarBarToken, ts.SyntaxKind.AmpersandAmpersandToken, ts.SyntaxKind.QuestionQuestionToken, ts.SyntaxKind.CommaToken]);

function declaredIn(statements, name, before) {
  let found;
  for (const statement of statements) {
    if (statement.pos >= before) break;
    if (!ts.isVariableStatement(statement)) continue;
    for (const declaration of statement.declarationList.declarations) {
      if (ts.isIdentifier(declaration.name) && declaration.name.text === name && declaration.initializer) found = declaration.initializer;
    }
  }
  return found;
}

function constObject(name, from, callback) {
  for (let scope = from.parent; scope && scope !== callback.parent; scope = scope.parent) {
    const statements = ts.isBlock(scope) || ts.isSourceFile(scope) || ts.isCaseClause(scope) || ts.isDefaultClause(scope) ? scope.statements : null;
    const found = statements && declaredIn(statements, name, from.pos);
    if (found) return found;
    if (scope === callback) return undefined;
  }
  return undefined;
}

function returnedObjects(expression, callback, seen = new Set()) {
  const at = unwrapped(expression);
  if (ts.isObjectLiteralExpression(at)) return [at];
  if (ts.isConditionalExpression(at)) return [...returnedObjects(at.whenTrue, callback, seen), ...returnedObjects(at.whenFalse, callback, seen)];
  if (ts.isBinaryExpression(at) && BRANCHING.has(at.operatorToken.kind)) {
    const right = returnedObjects(at.right, callback, seen);
    return at.operatorToken.kind === ts.SyntaxKind.CommaToken ? right : [...returnedObjects(at.left, callback, seen), ...right];
  }
  if (ts.isIdentifier(at)) {
    const initializer = constObject(at.text, at, callback);
    if (!initializer || seen.has(initializer)) return [];
    seen.add(initializer);
    return returnedObjects(initializer, callback, seen);
  }
  return [];
}

function returnsOf(callback) {
  if (!ts.isBlock(callback.body)) return [callback.body];
  const found = [];
  const visit = (node) => {
    if (ts.isFunctionLike(node)) return;
    if (ts.isReturnStatement(node) && node.expression) found.push(node.expression);
    ts.forEachChild(node, visit);
  };
  ts.forEachChild(callback.body, visit);
  return found;
}

function propertyNames(object) {
  return object.properties.flatMap((property) => {
    if (ts.isShorthandPropertyAssignment(property)) return [property.name.text];
    if (!ts.isPropertyAssignment(property) && !ts.isMethodDeclaration(property)) return [];
    if (ts.isComputedPropertyName(property.name)) return ts.isStringLiteralLike(property.name.expression) ? [property.name.expression.text] : [];
    return ts.isIdentifier(property.name) || ts.isStringLiteralLike(property.name) ? [property.name.text] : [];
  });
}

export function mixedStyles(text) {
  const source = ts.createSourceFile("style.tsx", text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
  const found = [];
  const visit = (node) => {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === "useAnimatedStyle") {
      const callback = node.arguments[0] && unwrapped(node.arguments[0]);
      if (callback && (ts.isArrowFunction(callback) || ts.isFunctionExpression(callback))) {
        const mixes = returnsOf(callback)
          .flatMap((returned) => returnedObjects(returned, callback))
          .map((object) => {
            const keys = propertyNames(object);
            return { perFrame: keys.filter((key) => PER_FRAME.has(key)), heavy: keys.filter((key) => REDRAWS_OR_LAYS_OUT.has(key)) };
          })
          .filter((style) => style.perFrame.length && style.heavy.length);
        if (mixes.length) {
          found.push({
            line: source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1,
            perFrame: [...new Set(mixes.flatMap((style) => style.perFrame))],
            heavy: [...new Set(mixes.flatMap((style) => style.heavy))],
          });
        }
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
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

test("the check doesn't read an assignment's destructuring target or a comment as a returned prop", () => {
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { let width = 0; ({ width } = metrics.value); return { opacity: width > 0 ? 1 : 0 }; });").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => ({ opacity: o.value /* , width: 0 */ }));").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => ({ opacity: o.value, /* note */ width: w.value }));").length, 1);
});

test("the check follows a returned name to the object it was given", () => {
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const style = { transform: [{ scale: s.value }], borderRadius: r.value }; return style; });").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const pick = () => ({ borderRadius: r.value }); return { transform: [{ scale: s.value }] }; });").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { if (flag.value) { const style = { opacity: 1 }; return style; } const style = { opacity: 1, width: 10 }; return style; });").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const style = { opacity: 1, width: 10 }; if (flag.value) { const style = { opacity: 1 }; return style; } return { opacity: 0 }; });").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { const style = { opacity: 1, width: 10 }; const base = style; if (f.value) { const style = base; return style; } return { opacity: 0 }; });").length, 1);
});

test("the check reads a computed name written as a string", () => {
  assert.equal(mixedStyles('const a = useAnimatedStyle(() => ({ opacity: o.value, ["width"]: w.value }));').length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => ({ opacity: o.value, [key]: w.value }));").length, 0);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => ({ opacity: o.value, [width]: 10 }));").length, 0);
});

test("the check reads an object that follows a logical operator", () => {
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => { return cached.value || { transform: [{ scale: s.value }], borderRadius: r.value }; });").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => cached.value ?? { opacity: o.value, width: w.value });").length, 1);
  assert.equal(mixedStyles("const a = useAnimatedStyle(() => (on.value && { transform: [{ scale: s.value }], borderRadius: r.value }) || {});").length, 1);
});
