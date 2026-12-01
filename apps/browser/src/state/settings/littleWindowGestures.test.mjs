import assert from "node:assert/strict";
import { test } from "node:test";
const { useBrowser } = await import("../browser/store.ts");
const { loadSession } = await import("../session/persist.ts");
const { DEFAULT_SETTINGS, SETTING_SPECS, parseSettings } = await import("./settings.ts");
const { CONFIG_SETTING_KEYS } = await import("./configAllowlist.ts");
const { search } = await import("../../components/settings/searchMatch.ts");
const { findSetting, SETTINGS_INDEX } = await import("../../components/settings/settingsIndex.ts");
const stub = await import("../../test-native/index.ts");

const S = () => useBrowser.getState();
const KEY = "littleWindowGestures";
const PROFILE = { id: "default", name: "Personal", color: "plum", icon: null, createdAt: 0 };
const doc = (settings, settingsMeta) => ({
  version: 11,
  profiles: { default: PROFILE },
  profileOrder: ["default"],
  settings,
  settingsMeta,
  windows: [],
  windowOrder: [],
  tabs: [],
  groups: [],
  splits: [],
  closedTabs: [],
  closedWindows: [],
});
const load = (saved) => {
  stub.docs.clear();
  stub.docs.set("session.json", JSON.stringify(saved));
  S().hydrate(loadSession());
  return S().settings[KEY];
};

test("Little Ardia and Peek gestures are on by default and sync like before the redesign", () => {
  assert.equal(DEFAULT_SETTINGS[KEY], true);
  assert.equal(SETTING_SPECS[KEY].synced, true);
  assert.ok(CONFIG_SETTING_KEYS.includes(KEY));
});

test("an off saved before the redesign removed the toggle is still off", () => {
  const { [KEY]: _gone, ...without } = DEFAULT_SETTINGS;
  assert.equal(load(doc({ ...without, [KEY]: false }, { chosen: [KEY], inferred: [] })), false);
  assert.equal(load(doc(without, { chosen: [], inferred: [] })), true);
  assert.equal(parseSettings({ [KEY]: "off" })[KEY], true);
});

test("Settings search finds the toggle by the words of the issue", () => {
  const row = findSetting(`tabs.${KEY}`);
  assert.equal(row?.title, "Close and expand Little Ardia and Peeks with trackpad gestures");
  for (const query of ["trackpad gestures", "close and expand"]) assert.equal(search(SETTINGS_INDEX, query)[0]?.entry.id, `tabs.${KEY}`, query);
  for (const query of ["pinch", "pinch to zoom", "little arc", "swipe back"]) assert.ok(search(SETTINGS_INDEX, query).some((h) => h.entry.id === `tabs.${KEY}`), query);
});
