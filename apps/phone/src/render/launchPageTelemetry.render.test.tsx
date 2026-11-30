import * as telemetry from "../state/telemetry/telemetry";
import { pageCoverHidden } from "../state/browse/store";

afterEach(() => jest.restoreAllMocks());

test("a drawn notice that found no cover to hide doesn't spend the launch page report; the hide that follows does", () => {
  const reported = jest.spyOn(telemetry, "reportLaunchPage").mockResolvedValue(undefined);
  pageCoverHidden("tab-a", "drawn", "cover-a", false);
  expect(reported).not.toHaveBeenCalled();
  pageCoverHidden("tab-a", "drawn", "cover-a", true);
  expect(reported).toHaveBeenCalledTimes(1);
  expect(reported.mock.calls[0]![1]).toBe("drawn");
});

test("a capped cover reports even though no view was found, since the cap is the hide", () => {
  const reported = jest.spyOn(telemetry, "reportLaunchPage").mockResolvedValue(undefined);
  pageCoverHidden("tab-b", "cap", "cover-b", false);
  expect(reported).toHaveBeenCalledTimes(1);
  expect(reported.mock.calls[0]![1]).toBe("cap");
});
