import { act } from "react-test-renderer";
import * as accentRoles from "../components/ui/accentRoles";
import { useTheme, type Theme } from "../components/ui/theme";
import { setAppearanceDesign } from "../state/settings/appearance";
import { setPreference } from "../state/settings/store";
import { renderSurface, unmount } from "../../test/render/harness";

const seen: Theme[] = [];

function Reader() {
  seen.push(useTheme());
  return null;
}

const MOUNTED = 40;

beforeEach(() => {
  jest.useFakeTimers();
  seen.length = 0;
});

afterEach(() => {
  jest.useRealTimers();
  jest.restoreAllMocks();
});

test("forty components mounting at once share one theme, built once for the look and scheme, not once per component", () => {
  const accents = jest.spyOn(accentRoles, "spaceAccentFor");
  const root = renderSurface(
    <>
      {Array.from({ length: MOUNTED }, (_, index) => (
        <Reader key={index} />
      ))}
    </>,
  );
  expect(seen.length).toBeGreaterThanOrEqual(MOUNTED);
  expect(new Set(seen).size).toBe(1);
  expect(accents.mock.calls.length).toBeLessThanOrEqual(1);
  unmount(root);
});

test("a scheme change still reaches every mounted component, with the theme for the new scheme", () => {
  act(() => setAppearanceDesign("redesigned"));
  act(() => setPreference("schemeChoice", "light"));
  const root = renderSurface(
    <>
      {Array.from({ length: 3 }, (_, index) => (
        <Reader key={index} />
      ))}
    </>,
  );
  const light = seen.at(-1)!;
  expect(light.dark).toBe(false);
  seen.length = 0;
  act(() => setPreference("schemeChoice", "dark"));
  expect(seen.length).toBeGreaterThanOrEqual(3);
  expect(seen.every((theme) => theme.dark)).toBe(true);
  expect(new Set(seen).size).toBe(1);
  act(() => setPreference("schemeChoice", "light"));
  expect(seen.at(-1)).toBe(light);
  act(() => setPreference("schemeChoice", "matchMac"));
  act(() => setAppearanceDesign("original"));
  unmount(root);
});
