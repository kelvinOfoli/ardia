import assert from "node:assert/strict";
import { test } from "node:test";
const { checkDefaultBrowserAtLaunch, noteDefaultBrowserPrompt, takeDefaultBrowserCounts } = await import("../state/telemetry/defaultBrowserCounts.ts");
await import("../test-native/index.ts");
globalThis.fetch = async () => ({ status: 200 });
const client = await import("../state/telemetry/client.ts");

test("default browser counts: prompts opened and a launch as the default, once per launch", async () => {
  client.loadChoice();
  client.setSharing(true, "onboarding");
  takeDefaultBrowserCounts();
  noteDefaultBrowserPrompt();
  noteDefaultBrowserPrompt();
  checkDefaultBrowserAtLaunch(() => Promise.resolve(true));
  checkDefaultBrowserAtLaunch(() => Promise.resolve(true));
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(takeDefaultBrowserCounts(), { default_browser_prompts_opened: 2, launches_as_default_browser: 1 });
  assert.deepEqual(takeDefaultBrowserCounts(), { default_browser_prompts_opened: 0, launches_as_default_browser: 0 });
  client.setSharing(false, "settings");
});
