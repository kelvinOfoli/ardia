import { useEffect } from "react";
import { AppState, type GestureResponderEvent } from "react-native";
import { useFrameCallback, useSharedValue } from "react-native-reanimated";
import { appResumed, setUiFrameRecorder, touchesEnded, touchStarted } from "../../state/app/interactionPerf";

const touchesLeft = (event: GestureResponderEvent) => touchesEnded(event.nativeEvent.touches.length);

export const touchProbe = { onTouchStart: touchStarted, onTouchEnd: touchesLeft, onTouchCancel: touchesLeft };

const MAX_UI_FRAMES = 600;

export function FrameProbe() {
  const deltas = useSharedValue<number[]>([]);
  const probe = useFrameCallback((frame) => {
    "worklet";
    const since = frame.timeSincePreviousFrame;
    if (since === null) return;
    deltas.modify((list) => {
      "worklet";
      if (list.length < MAX_UI_FRAMES) list.push(since);
      return list;
    });
  }, false);
  useEffect(() => {
    setUiFrameRecorder({
      start: () => {
        deltas.value = [];
        probe.setActive(true);
      },
      stop: () => {
        probe.setActive(false);
        return [...deltas.value];
      },
    });
    const state = AppState.addEventListener("change", (next) => {
      if (next === "active") appResumed();
    });
    return () => {
      setUiFrameRecorder(null);
      state.remove();
    };
  }, [deltas, probe]);
  return null;
}
