import assert from "node:assert/strict";
import test from "node:test";

const listeners = new Map();
globalThis.HTMLElement = class {};
globalThis.Element = globalThis.HTMLElement;
globalThis.getComputedStyle = () => ({ display: "block", visibility: "visible", overflowX: "visible" });
globalThis.window = {
  addEventListener: (type, listener, options) => listeners.set(type, { listener, capture: !!options?.capture }),
  __ardiaHost: { bootstrap: { windowId: "main", profileId: "default", capabilities: [] }, invoke: () => Promise.resolve(null), onEvent: () => () => {} },
};
globalThis.document = { elementFromPoint: () => null };

const box = (left, width) => ({ left, top: 0, right: left + width, bottom: 600, width, height: 600 });
function column(left, width) {
  const row = new HTMLElement();
  const container = { contains: (element) => element === row || element === node, parentElement: null };
  const node = { isConnected: true, parentElement: container, getClientRects: () => [box(left, width)], getBoundingClientRect: () => box(left, width) };
  row.parentElement = container;
  return { row, node };
}
const sidebar = column(0, 240);
const content = column(240, 800);
const outside = new HTMLElement();

const { addSwipeTarget } = await import("./shims/web/motion/swipe.ts");

function target(seen, at, { sideButtons = true, back = true, forward = true } = {}) {
  return {
    node: () => at.node,
    canSwipeBack: () => back,
    canSwipeForward: () => forward,
    tracksUnavailableDirections: () => true,
    allowsVerticalMotion: () => false,
    isPager: () => true,
    pager: () => null,
    onSwipe: (event) => seen.push(event),
    mouseSideButtons: () => sideButtons,
  };
}

function press(type, button, element, x = 100) {
  const event = {
    type,
    button,
    clientX: x,
    clientY: 300,
    target: element,
    defaultPrevented: false,
    propagationStopped: false,
    preventDefault() {
      this.defaultPrevented = true;
    },
    stopPropagation() {
      this.propagationStopped = true;
    },
  };
  listeners.get(type)?.listener(event);
  return event;
}

const click = (button, element, x) => ["mousedown", "mouseup", "auxclick"].map((type) => press(type, button, element, x));
const swallowed = (event) => event.defaultPrevented && event.propagationStopped;

test("the side buttons are watched in the capture phase, before the sidebar's rows see them", () => {
  const seen = [];
  const remove = addSwipeTarget(target(seen, sidebar));
  for (const type of ["mousedown", "mouseup", "auxclick"]) assert.equal(listeners.get(type)?.capture, true, type);
  remove();
});

test("back over the sidebar steps to the previous profile on the press and the whole click stays away from the page", () => {
  const seen = [];
  const remove = addSwipeTarget(target(seen, sidebar));
  const [down, up, aux] = click(3, sidebar.row);
  assert.deepEqual(seen.map((e) => [e.phase, e.direction, e.mouseButton]), [["swipe", "back", true]]);
  assert.ok(swallowed(down) && swallowed(up) && swallowed(aux));
  click(4, sidebar.row);
  assert.deepEqual(seen.map((e) => e.direction), ["back", "forward"]);
  remove();
});

test("a press steps once, and its release stays ours wherever it lands", () => {
  const seen = [];
  const remove = addSwipeTarget(target(seen, sidebar));
  const down = press("mousedown", 4, sidebar.row);
  const up = press("mouseup", 4, outside, 900);
  const aux = press("auxclick", 4, outside, 900);
  assert.equal(seen.length, 1);
  assert.ok(swallowed(down) && swallowed(up) && swallowed(aux));
  assert.ok(!press("auxclick", 4, sidebar.row).defaultPrevented, "the claim ends with its auxclick");
  remove();
});

test("a release over the sidebar of a press that began elsewhere is left alone", () => {
  const seen = [];
  const remove = addSwipeTarget(target(seen, sidebar));
  const down = press("mousedown", 3, outside, 2000);
  const up = press("mouseup", 3, sidebar.row);
  const aux = press("auxclick", 3, sidebar.row);
  assert.ok(![down, up, aux].some((event) => event.defaultPrevented));
  assert.equal(seen.length, 0);
  remove();
});

test("a new press replaces a claim whose release never came", () => {
  const seen = [];
  const remove = addSwipeTarget(target(seen, sidebar));
  press("mousedown", 3, sidebar.row);
  const elsewhere = press("mousedown", 3, outside, 2000);
  const up = press("mouseup", 3, outside, 2000);
  assert.equal(seen.length, 1);
  assert.ok(!elsewhere.defaultPrevented && !up.defaultPrevented);
  remove();
});

test("at the first or last profile the press does nothing, but is still kept from the page", () => {
  const seen = [];
  const remove = addSwipeTarget(target(seen, sidebar, { back: false }));
  const [down, up] = click(3, sidebar.row);
  assert.equal(seen.length, 0);
  assert.ok(swallowed(down) && swallowed(up));
  remove();
});

test("other buttons, other swipe areas and presses away from the sidebar are left alone", () => {
  const seen = [];
  const removeSidebar = addSwipeTarget(target(seen, sidebar));
  const removeContent = addSwipeTarget(target(seen, content, { sideButtons: false }));
  for (const button of [0, 1, 2]) assert.ok(click(button, sidebar.row).every((event) => !event.defaultPrevented), `button ${button}`);
  assert.ok(click(3, content.row, 500).every((event) => !event.defaultPrevented));
  assert.ok(click(4, outside, 2000).every((event) => !event.defaultPrevented));
  assert.equal(seen.length, 0);
  removeSidebar();
  removeContent();
});

test("a sidebar that is gone no longer takes the buttons", () => {
  const seen = [];
  addSwipeTarget(target(seen, sidebar))();
  assert.ok(click(3, sidebar.row).every((event) => !event.defaultPrevented));
  assert.equal(seen.length, 0);
});
