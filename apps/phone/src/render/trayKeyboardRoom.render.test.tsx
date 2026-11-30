import { act, create } from "react-test-renderer";
import { useKeyboardRoom } from "../components/search/SearchTray";
import { setPreference } from "../state/settings/store";

const seen: number[] = [];

function Room({ target, closing, standby, tick }: { target: number; closing: boolean; standby: boolean; tick: number }) {
  seen.push(useKeyboardRoom(target, closing, standby, 400, 800) + tick * 0);
  return null;
}

afterEach(() => act(() => setPreference("keyboardHeights", "")));

test("a waiting sheet made before any keyboard was remembered reserves the height a later keyboard remembers", () => {
  act(() => setPreference("keyboardHeights", ""));
  let root!: ReturnType<typeof create>;
  act(() => {
    root = create(<Room target={0} closing={false} standby tick={0} />);
  });
  expect(seen.at(-1)).toBe(0);
  act(() => setPreference("keyboardHeights", "400x800=320"));
  act(() => root.update(<Room target={0} closing={false} standby tick={1} />));
  expect(seen.at(-1)).toBe(320);
  act(() => root.update(<Room target={0} closing tick={2} standby={false} />));
  expect(seen.at(-1)).toBe(0);
  act(() => root.unmount());
});
