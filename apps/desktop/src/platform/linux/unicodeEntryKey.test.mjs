import assert from "node:assert/strict";
import test from "node:test";

const ENGINE_HIDDEN_ELEMENTS_CALLS = ["contentBlocker.hiddenElements", "contentBlocker.hideElements", "contentBlocker.restoreElements"];
globalThis.window = {
  __ardiaHost: {
    bootstrap: { windowId: "main", profileId: "default", startup: false, capabilities: ENGINE_HIDDEN_ELEMENTS_CALLS },
    invoke: async () => null,
    call: async () => "null",
    onEvent: () => () => {},
  },
};
const { keyboardCombo, linuxBindings, linuxMenuShortcuts, linuxNativeBindings } = await import("../../shortcuts.ts");
delete globalThis.window;

const CTRL_SHIFT = 4 | 2;
const KEY_U = 85;
const KEY_H = 72;
const press = (code, key) => keyboardCombo({ code, key, ctrlKey: true, metaKey: false, altKey: false, shiftKey: true });
const at = (bindings, keyCode) => bindings.filter((binding) => binding.keyCode === keyCode && binding.modifiers === CTRL_SHIFT).map((binding) => binding.command);
const row = (id) => linuxMenuShortcuts().find((item) => item.id === id);

test("Hide Element keeps Ctrl+Shift+H, so these tests do run with the hiding commands available", () => {
  assert.deepEqual(at(linuxBindings(), KEY_H), ["hideElement"]);
  assert.ok(row("showHiddenElements"), "Hidden Elements on This Site is a shortcut row");
});

test("no Ardia binding sits on Ctrl+Shift+U by default, so GTK and IBus can start Unicode entry (#4248)", () => {
  assert.deepEqual(at(linuxBindings(), KEY_U), []);
  assert.deepEqual(at(linuxNativeBindings(linuxBindings()), KEY_U), [], "not even a suppressed one: the engine stops a suppressed key too");
});

test("Hidden Elements on This Site stays a shortcut row on Linux, with no default key", () => {
  const item = row("showHiddenElements");
  assert.equal(item.defaultKey, "");
  assert.deepEqual(item.defaultModifiers, []);
  assert.deepEqual(item.aliases, []);
  assert.equal(linuxBindings().some((binding) => binding.command === "showHiddenElements"), false);
});

test("a person can still give Hidden Elements on This Site Ctrl+Shift+U in Settings", () => {
  const combo = press("KeyU", "U");
  assert.deepEqual([combo.keyCode, combo.flags], [KEY_U, CTRL_SHIFT]);
  const chosen = linuxBindings({ showHiddenElements: ["u", "command", "shift"] });
  assert.deepEqual(at(chosen, KEY_U), ["showHiddenElements"]);
  assert.deepEqual(at(linuxNativeBindings(chosen), KEY_U), ["showHiddenElements"]);
});

test("a key a person gives Hidden Elements and then removes leaves Ctrl+Shift+U free again", () => {
  assert.deepEqual(at(linuxNativeBindings(linuxBindings({ showHiddenElements: [] })), KEY_U), []);
});
