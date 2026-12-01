import { onConsentPeriodChange, type ConsentToken } from "./choice";
import { consentOrNow, countFor } from "./countFor";

const counts = { steps: 0 };

onConsentPeriodChange(() => void (counts.steps = 0));

export const noteProfileMouseButtonStep = (consent?: ConsentToken | null) => countFor(consentOrNow(consent), () => void (counts.steps += 1));

export function takeProfileMouseButtonCounts() {
  const taken = { profile_mouse_button_steps: counts.steps };
  counts.steps = 0;
  return taken;
}
