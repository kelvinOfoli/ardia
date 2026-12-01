import assert from "node:assert/strict";
import test from "node:test";

const { useTelemetry } = await import("./choice.ts");
const { consentToken, setConsentPeriod } = await import("./consentPeriod.ts");
const { noteProfileMouseButtonStep, takeProfileMouseButtonCounts } = await import("./profileMouseButtonCounts.ts");

test("profile steps from the mouse buttons go out once, and never under a later consent period", () => {
  setConsentPeriod(true, "first");
  noteProfileMouseButtonStep(consentToken());
  assert.deepEqual(takeProfileMouseButtonCounts(), { profile_mouse_button_steps: 1 });
  assert.deepEqual(takeProfileMouseButtonCounts(), { profile_mouse_button_steps: 0 });
  noteProfileMouseButtonStep(consentToken());
  noteProfileMouseButtonStep(consentToken());
  useTelemetry.setState({ sharing: true, epoch: "second" });
  setConsentPeriod(true, "second");
  noteProfileMouseButtonStep(consentToken());
  assert.deepEqual(takeProfileMouseButtonCounts(), { profile_mouse_button_steps: 1 });
});

test("a step without consent is never counted", () => {
  setConsentPeriod(false, null);
  noteProfileMouseButtonStep(consentToken());
  assert.deepEqual(takeProfileMouseButtonCounts(), { profile_mouse_button_steps: 0 });
});
