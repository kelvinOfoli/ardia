import { clamp } from "../../../../../third_party/liquid-glass/engine";

const OWN_CONTROL_SLACK = 2;
const FADED_RIM_FLOOR = 0.25;

export function ownControl(host: HTMLElement): Element {
  const frame = host.parentElement ?? host;
  const box = frame.getBoundingClientRect();
  let own: Element = frame;
  for (let next = frame.parentElement; next && next !== document.body; next = next.parentElement) {
    const r = next.getBoundingClientRect();
    const same = Math.abs(r.left - box.left) <= OWN_CONTROL_SLACK && Math.abs(r.top - box.top) <= OWN_CONTROL_SLACK && Math.abs(r.width - box.width) <= 2 * OWN_CONTROL_SLACK && Math.abs(r.height - box.height) <= 2 * OWN_CONTROL_SLACK;
    if (!same) break;
    own = next;
  }
  return own;
}

export function ownOpacity(host: HTMLElement, own: Element) {
  let shown = 1;
  for (let el: Element | null = host; el && el !== document.body; el = el.parentElement) {
    const opacity = parseFloat(getComputedStyle(el).opacity);
    if (Number.isFinite(opacity)) shown *= opacity;
    if (el === own) break;
  }
  return clamp(shown, FADED_RIM_FLOOR, 1);
}

const overlaps = (a: DOMRect, b: DOMRect) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;

export function inFrontOf(own: Element) {
  const box = own.getBoundingClientRect();
  const { position } = getComputedStyle(own);
  const pinned = position === "fixed" || position === "sticky";
  let passed = false;
  return (el: Element) => {
    if (el === own) {
      passed = !pinned;
      return true;
    }
    if (el.contains(own)) return false;
    if (getComputedStyle(el).position === "fixed") return true;
    return passed && overlaps(el.getBoundingClientRect(), box);
  };
}
