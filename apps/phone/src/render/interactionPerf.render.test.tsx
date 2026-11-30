import { act } from "react-test-renderer";
import { Surfaces } from "../App";
import { appResumed, beginInteraction, enableInteractionPerf, finishInteraction, GESTURE_PERF, INTERACTION_WINDOW_MS, RESUME_PERF, touchesEnded, touchStarted } from "../state/app/interactionPerf";
import { sendDeckCommand } from "../state/browse/deckCommands";
import { useBrowse } from "../state/browse/store";
import { presentSearch } from "../state/search/store";
import { renderSurface, unmount, withTabs } from "../../test/render/harness";

const lines: string[] = [];

beforeEach(() => {
  jest.useFakeTimers();
  lines.length = 0;
  enableInteractionPerf(true, (line) => lines.push(line));
});

afterEach(() => {
  enableInteractionPerf(false, () => undefined);
  act(() => jest.runOnlyPendingTimers());
  jest.useRealTimers();
});

const renders = (line: string | undefined) => Number(/renders (\d+)/.exec(line ?? "")?.[1] ?? Number.NaN);

function frames(ms: number) {
  for (let at = 0; at < ms; at += 16) act(() => jest.advanceTimersByTime(16));
}

test("opening a card from a nine-card deck prints one lab line, and the deck's cards don't re-render frame by frame", () => {
  withTabs(9);
  useBrowse.setState({ surface: "deck", sheet: null, deckEntrance: null, frozenOrder: null, opening: null });
  const root = renderSurface(<Surfaces />);
  act(() => sendDeckCommand({ kind: "openFocused" }));
  frames(INTERACTION_WINDOW_MS.cardOpen + 100);
  const line = lines.find((text) => text.startsWith("PAGELAB perf card open"));
  expect(line).toBeDefined();
  console.log(line);
  expect(renders(line)).toBeLessThan(60);
  unmount(root);
});

test("a deck scroll re-renders the deck only as the card nearest the centre changes, and no card twice", () => {
  withTabs(9);
  useBrowse.setState({ surface: "deck", sheet: null, deckEntrance: null, frozenOrder: null, opening: null });
  const root = renderSurface(<Surfaces />);
  act(() => beginInteraction("deck scroll", INTERACTION_WINDOW_MS.deckScroll));
  act(() => sendDeckCommand({ kind: "scroll", index: 2 }));
  frames(INTERACTION_WINDOW_MS.deckScroll + 100);
  const line = lines.find((text) => text.startsWith("PAGELAB perf deck scroll"));
  console.log(line);
  expect(Number(/DeckCard=(\d+)/.exec(line ?? "")?.[1] ?? 0)).toBeLessThanOrEqual(1);
  expect(renders(line)).toBeLessThan(12);
  unmount(root);
});

test("opening the tray over a page prints one lab line with its renders", () => {
  withTabs(3);
  useBrowse.setState({ surface: "browsing", sheet: null, deckEntrance: null, frozenOrder: null, opening: null });
  const root = renderSurface(<Surfaces />);
  act(() => presentSearch("page", ""));
  frames(INTERACTION_WINDOW_MS.trayOpen + 100);
  const line = lines.find((text) => text.startsWith("PAGELAB perf tray open"));
  console.log(line);
  expect(line).toBeDefined();
  act(() => finishInteraction());
  unmount(root);
});

test("a touch no named interaction claims becomes one gesture line that ends a second after the last finger lifts", () => {
  touchStarted();
  touchStarted();
  frames(300);
  touchesEnded(1);
  frames(200);
  touchesEnded(0);
  frames(INTERACTION_WINDOW_MS.gestureAfterRelease + 100);
  const line = lines.find((text) => text.startsWith(`PAGELAB perf ${GESTURE_PERF} `));
  expect(line).toBeDefined();
  expect(Number(/PAGELAB perf gesture (\d+)ms/.exec(line ?? "")?.[1])).toBeGreaterThanOrEqual(1400);
  expect(lines.filter((text) => text.startsWith(`PAGELAB perf ${GESTURE_PERF} released`))).toEqual([expect.stringMatching(/released (49\d|5\d\d)$/)]);
});

test("a named interaction that starts during a gesture ends the gesture line and keeps its own", () => {
  touchStarted();
  frames(100);
  beginInteraction("card open", INTERACTION_WINDOW_MS.cardOpen);
  touchesEnded(0);
  frames(INTERACTION_WINDOW_MS.cardOpen + 100);
  expect(lines.filter((text) => /^PAGELAB perf (gesture|card open) \d+ms/.test(text)).map((text) => /^PAGELAB perf (gesture|card open)/.exec(text)?.[1])).toEqual(["gesture", "card open"]);
  expect(Number(/^PAGELAB perf gesture (\d+)ms/.exec(lines.find((text) => text.startsWith("PAGELAB perf gesture ")) ?? "")?.[1])).toBeLessThan(200);
});

test("a touch that starts while the last gesture runs out after its release opens its own gesture line", () => {
  touchStarted();
  frames(100);
  touchesEnded(0);
  frames(500);
  touchStarted();
  frames(1000);
  touchesEnded(0);
  frames(INTERACTION_WINDOW_MS.gestureAfterRelease + 100);
  const gestures = lines.filter((text) => /^PAGELAB perf gesture \d+ms/.test(text)).map((text) => Number(/(\d+)ms/.exec(text)?.[1]));
  expect(gestures).toHaveLength(2);
  expect(gestures[0]).toBeLessThan(700);
  expect(gestures[1]).toBeGreaterThanOrEqual(2000);
  expect(lines.filter((text) => /^PAGELAB perf gesture released \d+$/.test(text))).toHaveLength(2);
});

test("coming back to the app opens a resume window", () => {
  appResumed();
  frames(INTERACTION_WINDOW_MS.resume + 100);
  expect(lines.some((text) => text.startsWith(`PAGELAB perf ${RESUME_PERF} ${INTERACTION_WINDOW_MS.resume}ms`))).toBe(true);
});

test("a gesture held almost to its longest window reports the second after its release too", () => {
  touchStarted();
  frames(7500);
  touchesEnded(0);
  frames(INTERACTION_WINDOW_MS.gestureAfterRelease + 100);
  const line = lines.find((text) => /^PAGELAB perf gesture \d+ms/.test(text));
  expect(Number(/(\d+)ms/.exec(line ?? "")?.[1])).toBeGreaterThanOrEqual(8500);
});
