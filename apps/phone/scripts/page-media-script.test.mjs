import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import v8 from "node:v8";
import vm from "node:vm";

const repository = join(dirname(fileURLToPath(import.meta.url)), "../../..");
const swift = readFileSync(join(repository, "packages/phone/ios/ArdiaKit/Sources/ArdiaBrowser/Web/PageMediaScript.swift"), "utf8");
const swiftConstant = (name) => swift.match(new RegExp(`static let ${name} = "([^"]+)"`))[1];
const iphoneTransport = swift.split('static let transport = #"""\n')[1].split('\n  """#')[0].replaceAll("\\#(commandName)", swiftConstant("commandName")).replaceAll("\\#(handlerName)", swiftConstant("handlerName"));
const core = readFileSync(join(repository, "packages/phone/ios/ArdiaKit/Sources/ArdiaShared/Scripts/PageMedia/ardia-page-media.js"), "utf8");
const body = core.replace("__ARDIA_MEDIA_TRANSPORT__", iphoneTransport).replaceAll("__ARDIA_MEDIA_PAUSED_HOLD_MS__", "600000");
const scriptFor = (keepsPlaying) => body.replaceAll("__ARDIA_MEDIA_KEEPS_PLAYING__", String(keepsPlaying));

v8.setFlagsFromString("--expose-gc");
const collect = vm.runInNewContext("gc");

function page({ keepsPlaying = true } = {}) {
  let hidden = true;
  const timers = [];
  let clock = 0;
  const sent = [];
  class Event {
    constructor(type, options = {}) {
      this.type = type;
      Object.assign(this, options);
    }
    stopImmediatePropagation() {
      this.stopped = true;
    }
  }
  class Target {
    constructor() {
      this.listeners = new Map();
    }
    addEventListener(name, listener) {
      this.listeners.set(name, [...(this.listeners.get(name) ?? []), listener]);
    }
    dispatchEvent(event) {
      if (!event.target) event.target = this;
      for (const listener of this.listeners.get(event.type) ?? []) {
        listener(event);
        if (event.stopped) break;
      }
      return true;
    }
  }
  class Document extends Target {
    get hidden() {
      return hidden;
    }
    get visibilityState() {
      return hidden ? "hidden" : "visible";
    }
    get baseURI() {
      return "https://media.example/";
    }
  }
  class Media extends Target {
    constructor(duration = 120) {
      super();
      this.stopped = true;
      this.length = duration;
      this.isConnected = true;
      this.displays = [];
      const element = this;
      const values = new Map();
      this.style = {
        getPropertyValue: (name) => values.get(name)?.[0] ?? "",
        getPropertyPriority: (name) => values.get(name)?.[1] ?? "",
        setProperty: (name, value, priority = "") => {
          values.set(name, [value, priority]);
          if (name === "display") element.displays.push(value);
        },
        removeProperty: (name) => {
          values.delete(name);
          if (name === "display") element.displays.push("");
        },
      };
    }
    get offsetWidth() {
      return 640;
    }
    get paused() {
      return this.stopped;
    }
    get ended() {
      return false;
    }
    get muted() {
      return false;
    }
    get volume() {
      return 1;
    }
    get currentTime() {
      return 0;
    }
    get duration() {
      return this.length;
    }
    get playbackRate() {
      return 1;
    }
    webkitSupportsPresentationMode(mode) {
      return mode === "picture-in-picture";
    }
    webkitSetPresentationMode(mode) {
      if (this.webkitPresentationMode === mode) return;
      this.webkitPresentationMode = mode;
      this.dispatchEvent(new Event("webkitpresentationmodechanged"));
    }
    play() {
      if (this.refuses) return Promise.reject(new Error("NotAllowedError"));
      this.stopped = false;
      this.dispatchEvent(new Event("play"));
      this.dispatchEvent(new Event("playing"));
      return Promise.resolve();
    }
    pause() {
      this.stopped = true;
      this.dispatchEvent(new Event("pause"));
    }
  }
  class Video extends Media {}
  const document = new Document();
  const window = new Target();
  class MediaSession {
    constructor() {
      this.handlers = new Map();
    }
    setActionHandler(action, handler) {
      this.handlers.set(action, handler);
    }
  }
  const mediaSession = new MediaSession();
  window.MediaSession = MediaSession;
  window.webkit = { messageHandlers: { ardiaMedia: { postMessage: (body) => sent.push({ ...body }) } } };
  window.HTMLMediaElement = Media;
  const context = vm.createContext({ window, document, Document, HTMLMediaElement: Media, HTMLVideoElement: Video, MediaSession, navigator: { mediaSession }, performance: { now: () => clock }, console, Event, URL, queueMicrotask, Math, JSON, Map, Set, WeakMap, WeakSet, Object, Array, Number, String, isFinite, setTimeout: (run, delay = 0) => timers.push({ run, at: clock + delay }), Date: class extends Date {
    static now() {
      return clock;
    }
  } });
  vm.runInContext(scriptFor(keepsPlaying), context);
  const flush = (ms = 0) => {
    const end = clock + ms;
    for (let guard = 0; guard < 10_000; guard += 1) {
      timers.sort((a, b) => a.at - b.at);
      if (!timers.length || timers[0].at > end) break;
      const next = timers.shift();
      clock = next.at;
      next.run();
    }
    clock = end;
  };
  const token = sent.find((one) => one.type === "hello")?.token;
  const command = (name, ...args) => window.__ardiaMediaCommand(token, name, ...args);
  const wait = (ms) => {
    clock += ms;
  };
  const show = () => {
    hidden = false;
    const event = new Event("visibilitychange");
    event.target = document;
    window.dispatchEvent(event);
  };
  const hide = () => {
    hidden = true;
    const event = new Event("visibilitychange");
    event.target = document;
    window.dispatchEvent(event);
  };
  return { Media, Video, Event, flush, sent, command, now: () => clock, wait, mediaSession, show, hide };
}

async function retained(refs) {
  let alive = refs.length;
  for (let pass = 0; pass < 8 && alive > 0; pass += 1) {
    await new Promise(setImmediate);
    collect({ type: "major", execution: "sync" });
    alive = refs.filter((ref) => ref.deref()).length;
  }
  return alive;
}

test("a burst of long sounds that all stop leaves at most the 8 listed and the current one held, with no new play needed", async () => {
  const { Media, flush } = page();
  let burst = Array.from({ length: 100 }, () => new Media());
  for (const one of burst) {
    one.play();
    flush();
  }
  for (const one of burst) one.pause();
  flush();
  const refs = burst.map((one) => new WeakRef(one));
  burst = null;
  const alive = await retained(refs);
  assert.ok(alive <= 9, `${alive} of 100 still held`);
});

test("long sounds still playing are all kept, however many short ones come after", async () => {
  const { Media, flush, sent } = page();
  const playing = Array.from({ length: 10 }, () => new Media());
  for (const one of playing) {
    one.play();
    flush();
  }
  for (let ding = 0; ding < 20; ding += 1) {
    const short = new Media(1);
    short.play();
    flush();
    short.pause();
    flush();
  }
  playing.at(-1).pause();
  flush();
  assert.equal(sent.filter((body) => body.type === "media").at(-1).state, "playing");
});

const NATIVE_AHEAD = 100_000;

function departing() {
  const one = page({ keepsPlaying: false });
  const music = new one.Media();
  const stream = new one.Media();
  music.play();
  stream.play();
  one.flush();
  const native = () => one.now() + NATIVE_AHEAD;
  one.command("sync", 0, 0, native());
  return { ...one, music, stream, native };
}

function departLate(one, generation, busyMs) {
  const sentAt = one.native();
  one.wait(busyMs);
  const paused = one.command("depart", 0, generation, sentAt);
  one.flush();
  return { sentAt, ranAt: one.native(), paused };
}

const undone = (sent) => sent.filter((one) => one.type === "undone");

test("a departure that runs after Ardia came back is undone by the return that names it", async () => {
  const one = departing();
  const { ranAt, paused } = departLate(one, 7, 4000);
  assert.equal(paused, 2);
  assert.equal(one.music.paused, true);
  assert.equal(one.command("returned", 0, 7, ranAt - 2000), true);
  await Promise.resolve();
  one.flush();
  assert.equal(one.music.paused, false);
  assert.equal(one.stream.paused, false);
  await new Promise(setImmediate);
  assert.deepEqual(undone(one.sent).map(({ generation, resumed, refused }) => ({ generation, resumed, refused })), [{ generation: 7, resumed: 2, refused: 0 }]);
});

test("a departure that ran before the return stays paused, even though its answer came late", async () => {
  const one = departing();
  const { ranAt } = departLate(one, 7, 4000);
  one.command("returned", 0, 7, ranAt + 500);
  await new Promise(setImmediate);
  one.flush();
  assert.equal(one.music.paused, true);
  assert.equal(one.stream.paused, true);
  assert.deepEqual(undone(one.sent), []);
});

test("without a clock reading from Ardia before the departure, nothing can be proven and the pause stays", async () => {
  const one = page({ keepsPlaying: false });
  const music = new one.Media();
  music.play();
  one.flush();
  one.wait(4000);
  one.command("depart", 0, 7, 50);
  one.command("returned", 0, 7, 60);
  await new Promise(setImmediate);
  one.flush();
  assert.equal(music.paused, true);
});

test("a departure that runs long after it was sent still pauses while Ardia is away", () => {
  const one = departing();
  const { paused } = departLate(one, 7, 60_000);
  assert.equal(paused, 2);
  assert.equal(one.music.paused, true);
  assert.equal(one.stream.paused, true);
});

test("a return that names another departure, or none, leaves the pause alone", () => {
  const one = departing();
  const { ranAt } = departLate(one, 7, 4000);
  one.command("returned", 0, 8, ranAt - 2000);
  one.flush();
  assert.equal(one.music.paused, true);
  one.command("returned", 0, 0, ranAt - 2000);
  one.flush();
  assert.equal(one.music.paused, true);
});

test("the page pausing an element again after the departure keeps it paused, even with no event", async () => {
  const one = departing();
  const { ranAt } = departLate(one, 7, 4000);
  one.music.pause();
  one.command("returned", 0, 7, ranAt - 2000);
  await new Promise(setImmediate);
  one.flush();
  assert.equal(one.music.paused, true);
  assert.equal(one.stream.paused, false);
});

test("a Media Session pause or stop after the departure keeps everything it paused paused", async () => {
  for (const action of ["pause", "stop"]) {
    const one = departing();
    let called = 0;
    navigatorSession(one).setActionHandler(action, () => {
      called += 1;
    });
    const { ranAt } = departLate(one, 7, 4000);
    one.mediaSession.handlers.get(action)({ action });
    assert.equal(called, 1);
    one.command("returned", 0, 7, ranAt - 2000);
    await new Promise(setImmediate);
    one.flush();
    assert.equal(one.music.paused, true, action);
    assert.equal(one.stream.paused, true, action);
  }
});

test("an element played again since the departure, then paused by the page, stays paused on return", async () => {
  const one = departing();
  const { ranAt } = departLate(one, 7, 4000);
  one.music.play();
  one.flush();
  one.music.pause();
  one.flush();
  one.command("returned", 0, 7, ranAt - 2000);
  await new Promise(setImmediate);
  one.flush();
  assert.equal(one.music.paused, true);
  assert.equal(one.stream.paused, false);
});

test("only what the follow-up paused after the return is resumed, not what the first pass paused while away", async () => {
  const one = departing();
  one.command("depart", 2, 7, one.native());
  one.flush();
  const late = new one.Media();
  late.play();
  one.flush();
  one.wait(1500);
  const { ranAt, paused } = departLate(one, 7, 4000);
  assert.equal(paused, 1);
  one.command("returned", 0, 7, ranAt - 2000);
  await new Promise(setImmediate);
  one.flush();
  assert.equal(one.music.paused, true);
  assert.equal(one.stream.paused, true);
  assert.equal(late.paused, false);
});

test("a refused resume is reported as refused, and a return with nothing to resume reports nothing", async () => {
  const one = departing();
  one.music.refuses = true;
  const { ranAt } = departLate(one, 7, 4000);
  one.command("returned", 0, 7, ranAt - 2000);
  await new Promise(setImmediate);
  assert.deepEqual(undone(one.sent).map(({ resumed, refused }) => ({ resumed, refused })), [{ resumed: 1, refused: 1 }]);
  const two = departing();
  two.command("returned", 0, 7, two.native());
  await new Promise(setImmediate);
  assert.deepEqual(undone(two.sent), []);
});

test("an automatic Picture in Picture request that runs after the return is taken back inline; a manual one is not", () => {
  const one = page({ keepsPlaying: false });
  const video = new one.Video();
  video.audioTracks = { length: 1 };
  video.play();
  one.flush();
  one.command("sync", 0, 0, one.now() + NATIVE_AHEAD);
  const sentAt = one.now() + NATIVE_AHEAD;
  one.wait(3000);
  assert.equal(one.command("pictureInPicture", 0, 7, sentAt), true);
  assert.equal(video.webkitPresentationMode, "picture-in-picture");
  one.command("returned", 0, 7, one.now() + NATIVE_AHEAD - 1000);
  one.flush();
  assert.equal(video.webkitPresentationMode, "inline");
  one.command("pictureInPicture", 0, 0, one.now() + NATIVE_AHEAD);
  one.command("returned", 0, 7, one.now() + NATIVE_AHEAD);
  one.flush();
  assert.equal(video.webkitPresentationMode, "picture-in-picture");
});

function navigatorSession(one) {
  return one.mediaSession;
}

test("an automatic Picture in Picture that only starts after the return is still taken back inline", () => {
  const one = page({ keepsPlaying: false });
  const video = new one.Video();
  video.audioTracks = { length: 1 };
  let start = null;
  video.webkitSetPresentationMode = function (mode) {
    if (mode === "picture-in-picture") {
      start = () => one.Video.prototype.webkitSetPresentationMode.call(video, mode);
      return;
    }
    one.Video.prototype.webkitSetPresentationMode.call(video, mode);
  };
  video.play();
  one.flush();
  one.command("sync", 0, 0, one.now() + NATIVE_AHEAD);
  one.command("pictureInPicture", 0, 7, one.now() + NATIVE_AHEAD);
  one.command("returned", 0, 7, one.now() + NATIVE_AHEAD);
  one.wait(500);
  start();
  one.flush();
  assert.equal(video.webkitPresentationMode, "inline");
});

function floatingVideo() {
  const one = page({ keepsPlaying: false });
  const video = new one.Video();
  video.audioTracks = { length: 1 };
  video.play();
  one.flush();
  one.command("sync", 0, 0, one.now() + NATIVE_AHEAD);
  return { ...one, video };
}

test("once the automatic Picture in Picture is back inline, the page's own Picture in Picture stays up, through either request", () => {
  for (const ask of ["webkitSetPresentationMode", "requestPictureInPicture"]) {
    const one = floatingVideo();
    one.video.requestPictureInPicture = function () {
      this.webkitSetPresentationMode("picture-in-picture");
      return Promise.resolve();
    };
    one.command("pictureInPicture", 0, 7, one.now() + NATIVE_AHEAD);
    assert.equal(one.video.webkitPresentationMode, "picture-in-picture");
    one.command("returned", 0, 7, one.now() + NATIVE_AHEAD);
    one.flush();
    assert.equal(one.video.webkitPresentationMode, "inline", ask);
    one.wait(1000);
    if (ask === "webkitSetPresentationMode") one.video.webkitSetPresentationMode("picture-in-picture");
    else one.video.requestPictureInPicture();
    one.flush();
    assert.equal(one.video.webkitPresentationMode, "picture-in-picture", ask);
  }
});

test("once a late automatic Picture in Picture has been taken back, the page's own one right after stays up", () => {
  const one = floatingVideo();
  let start = null;
  one.video.webkitSetPresentationMode = function (mode) {
    if (mode === "picture-in-picture" && !start) {
      start = () => one.Video.prototype.webkitSetPresentationMode.call(one.video, mode);
      return;
    }
    one.Video.prototype.webkitSetPresentationMode.call(one.video, mode);
  };
  one.command("pictureInPicture", 0, 7, one.now() + NATIVE_AHEAD);
  one.command("returned", 0, 7, one.now() + NATIVE_AHEAD);
  one.wait(300);
  start();
  one.flush();
  assert.equal(one.video.webkitPresentationMode, "inline");
  one.wait(300);
  one.video.webkitSetPresentationMode("picture-in-picture");
  one.flush();
  assert.equal(one.video.webkitPresentationMode, "picture-in-picture");
});

test("an automatic request that never started stops being watched after its window", () => {
  const one = floatingVideo();
  one.video.webkitSetPresentationMode = function () {};
  one.command("pictureInPicture", 0, 7, one.now() + NATIVE_AHEAD);
  one.command("returned", 0, 7, one.now() + NATIVE_AHEAD);
  one.wait(3500);
  one.Video.prototype.webkitSetPresentationMode.call(one.video, "picture-in-picture");
  one.flush();
  assert.equal(one.video.webkitPresentationMode, "picture-in-picture");
});

test("the mini player's Picture in Picture after a completed automatic return stays up", () => {
  const one = floatingVideo();
  one.command("pictureInPicture", 0, 7, one.now() + NATIVE_AHEAD);
  one.command("returned", 0, 7, one.now() + NATIVE_AHEAD);
  one.flush();
  one.wait(500);
  assert.equal(one.command("pictureInPicture", 0, 0, one.now() + NATIVE_AHEAD), true);
  one.flush();
  assert.equal(one.video.webkitPresentationMode, "picture-in-picture");
});

function shownVideo() {
  const one = page({ keepsPlaying: true });
  const video = new one.Video();
  video.audioTracks = { length: 1 };
  video.play();
  one.flush();
  return { ...one, video };
}

test("a video back inline from Picture in Picture has its renderer rebuilt once the page shows, and keeps playing", () => {
  const one = shownVideo();
  one.video.webkitSetPresentationMode("picture-in-picture");
  one.flush();
  one.video.webkitSetPresentationMode("inline");
  one.flush(100);
  assert.deepEqual(one.video.displays, []);
  one.show();
  one.flush(100);
  assert.deepEqual(one.video.displays, ["none", ""]);
  one.flush(1000);
  assert.deepEqual(one.video.displays, ["none", "", "none", ""]);
  assert.equal(one.video.paused, false);
  one.flush(5000);
  assert.equal(one.video.displays.length, 4);
});

test("leaving full screen rebuilds the renderer too, and a page's own display value comes back as it was", () => {
  const one = shownVideo();
  one.show();
  one.video.style.setProperty("display", "block", "important");
  one.video.displays.length = 0;
  one.video.webkitDisplayingFullscreen = true;
  one.video.dispatchEvent(new one.Event("webkitbeginfullscreen"));
  one.flush();
  one.video.webkitDisplayingFullscreen = false;
  one.video.dispatchEvent(new one.Event("webkitendfullscreen"));
  one.flush(100);
  assert.deepEqual(one.video.displays, ["none", "block"]);
  assert.equal(one.video.style.getPropertyPriority("display"), "important");
});

test("a video that never left the page, or is still in Picture in Picture, is left alone", () => {
  const one = shownVideo();
  one.show();
  one.video.dispatchEvent(new one.Event("webkitpresentationmodechanged"));
  one.flush(2000);
  assert.deepEqual(one.video.displays, []);
  one.video.webkitSetPresentationMode("picture-in-picture");
  one.flush(2000);
  assert.deepEqual(one.video.displays, []);
});

function keptPlaying() {
  const one = page({ keepsPlaying: true });
  const video = new one.Video();
  video.audioTracks = { length: 1 };
  video.play();
  one.flush();
  const pausedByWebKit = () => {
    video.stopped = true;
    video.dispatchEvent(new one.Event("pause"));
    one.flush();
  };
  return { ...one, video, pausedByWebKit };
}

test("a pause WebKit makes when Ardia enters the background long after it went inactive, as locking the screen does, is undone", async () => {
  const one = keptPlaying();
  one.command("leave", 0);
  one.flush(6000);
  one.pausedByWebKit();
  assert.equal(one.video.paused, true);
  one.wait(300);
  assert.equal(one.command("leave", 0), true);
  await Promise.resolve();
  one.flush();
  assert.equal(one.video.paused, false);
});

test("a pause the page or the Lock Screen's Media Session asked for is not undone when Ardia enters the background", async () => {
  for (const how of ["page", "session"]) {
    const one = keptPlaying();
    let handled = 0;
    one.mediaSession.setActionHandler("pause", () => {
      handled += 1;
      one.video.stopped = true;
      one.video.dispatchEvent(new one.Event("pause"));
    });
    one.command("leave", 0);
    one.flush(6000);
    if (how === "page") one.video.pause();
    else one.mediaSession.handlers.get("pause")({ action: "pause" });
    one.flush();
    one.wait(300);
    assert.equal(one.command("leave", 0), false, how);
    await Promise.resolve();
    one.flush();
    assert.equal(one.video.paused, true, how);
  }
});

test("a pause more than two seconds before Ardia enters the background is left alone, and nothing is resumed with Keep playing off", async () => {
  const one = keptPlaying();
  one.pausedByWebKit();
  one.wait(2500);
  assert.equal(one.command("leave", 0), false);
  one.flush();
  assert.equal(one.video.paused, true);
  const off = page({ keepsPlaying: false });
  const video = new off.Video();
  video.audioTracks = { length: 1 };
  video.play();
  off.flush();
  video.stopped = true;
  video.dispatchEvent(new off.Event("pause"));
  assert.equal(off.command("leave", 0), false);
  off.flush();
  assert.equal(video.paused, true);
});

test("an unasked pause followed by a pause the page, its Media Session or the mini player asks for is not undone on leave", async () => {
  for (const how of ["page", "session", "mini player"]) {
    const one = keptPlaying();
    one.mediaSession.setActionHandler("pause", () => {});
    one.pausedByWebKit();
    one.wait(300);
    if (how === "page") one.video.pause();
    else if (how === "session") one.mediaSession.handlers.get("pause")({ action: "pause" });
    else one.command("pause", 0);
    one.wait(300);
    assert.equal(one.command("leave", 0), false, how);
    await Promise.resolve();
    one.flush();
    assert.equal(one.video.paused, true, how);
  }
});

test("the second redraw waits while the page is hidden and runs once it shows", () => {
  const one = shownVideo();
  one.show();
  one.video.webkitSetPresentationMode("picture-in-picture");
  one.flush();
  one.video.webkitSetPresentationMode("inline");
  one.flush(100);
  assert.deepEqual(one.video.displays, ["none", ""]);
  one.hide();
  one.flush(2000);
  assert.deepEqual(one.video.displays, ["none", ""]);
  one.show();
  one.flush(2000);
  assert.deepEqual(one.video.displays.slice(2, 4), ["none", ""]);
});

test("a report command sends the current state again, so native can renew what a page said, and nothing else changes", () => {
  const { Media, flush, sent, command } = page({ keepsPlaying: false });
  const song = new Media();
  song.play();
  flush();
  const before = sent.filter((body) => body.type === "media").length;
  flush();
  assert.equal(sent.filter((body) => body.type === "media").length, before);
  assert.equal(command("report"), true);
  flush();
  const reports = sent.filter((body) => body.type === "media");
  assert.equal(reports.length, before + 1);
  assert.equal(reports.at(-1).state, "playing");
  assert.equal(song.paused, false);
});
