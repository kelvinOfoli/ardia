# Rater brief: phone app motion and performance

You are an independent rater. You judge one platform of one build of a phone web browser from one evidence
bundle: a folder of numbers, screen recordings and frames. Judge only from what is in the bundle. You are not told
what changed since any earlier build, and you should not guess. Don't edit, move or delete anything in the bundle.
You may read every file, and run ffmpeg, ffprobe or python on copies in a scratch folder of your own.

## What is in the bundle

- `summary.md`: a table per scenario (response and settle per input, frames inside interactions, start times, CPU),
  Android's whole-window frame table, iPhone's alignment table, the time to a usable page, a row for every input,
  the app's own frame probe and memory through the run. Start here.
- `summary.json`: every number, per scenario and part, including every input with its time, response, settle and
  frames.
- `<scenario>/<part>.mp4`: the screen recording of that scenario.
- `frames/<scenario>/<part>/NNNNN.jpg`: the recording as stills, scaled to 540 px wide, at 120 fps on Android (the
  rate the phone's recorder holds) and 30 fps on iPhone. Frame n is at (n − 1) / fps seconds on the recording's
  timeline, which is the same timeline as every input's time ("at s"). Look at the frames from each input onward to
  judge motion: continuity, whether something jumps, flashes, pops in late, shows a blank or stale area, or overshoots.
- Raw dumps beside each recording: `*-gfxinfo.txt`, `*-framestats.txt`, `*-frames.json` (every frame's time and
  duration) and `*-logcat.txt` on Android, `*-log.txt` and `*.gesture-telemetry.json` on iPhone.

The scenarios are the same on both platforms: an idle baseline, cold start, warm start, opening and closing the tab deck, switching
tabs by swiping the bottom bar, scrolling a long page, the address bar collapsing and expanding on scroll, opening the
search tray and typing, opening Settings and dragging its sheet down, swiping up from the bar into the deck, the mini
player, and pinch zoom. A scenario the bundle marks skipped or failed is missing evidence: say so, and don't
score it as good. Each scenario's window is also checked against a line the app logs when its inputs take effect (the
deck opening, a tab swipe accepted, the tray opening and so on, given in `state_check`); a window marked INVALID
didn't drive the app the way its name says, so it is missing evidence too.

How to read the numbers:
- **One timeline per recording.** Every input and frame is on one clock. On Android that is the phone's: the
  recorder's own frame stamps, the system's touch down and up and launch log lines, and the frame timings. On iPhone
  it is the Mac's: status bar flashes at known Mac times (the clock changes to 9:42, then 9:43, just before the
  first input, and to 9:44, then 9:45, just after the last) place the recording to about ±0.2 s, corrected for
  the recorder's clock drifting from the Mac's between them. The simulator's
  recorder sometimes restarts its timestamps part way through; each stretch is placed by the flashes it holds, and
  the Alignment table says, per recording, whether that was proven (flashes that agree, and agent-device's own tap
  stamps each followed by a change) or refused. A refused recording has no per-input times: that is missing
  evidence, not a good or bad result. The simulator gives no moment a tap landed, only the window between the press
  request and its return, so an iPhone tap's response is "unmeasured" and its motion is timed from the first frame
  it changed (read on the recording alone, so the ±0.2 s doesn't touch it).
- **Per input:** `response` is the input to the first frame that changed; `settle` is the input to the last change
  before half a second with no change, or before the next input; `motion` is the first changed frame to that same
  last change, so motion = settle − response. Every input has a motion figure on both platforms, and the transition
  anchors below are for motion; on iPhone a tap has no response or settle, only motion, and motion marked
  "ambiguous" couldn't be told from motion before the tap. An input marked "not settled" was still moving when the
  next one came. Keystrokes on both platforms are timed from when the app received each one. `held` is how long
  the finger was on the screen and `after release` runs from the release to the last change, so a drag's own
  length is kept apart from the motion left running after it.
- **Time to a usable page** (cold start, warm start, tab switch): the first frame from which the page's own area
  (between the status bar and the bottom bar) matches the page the input ends on, and keeps matching up to the next
  input; the bars themselves are in the stills. A page that first shows a blank, a placeholder or a stale page counts
  from when the final page arrives, and a page area still changing at the next input has no usable time. The final
  page must have content: a flat colour, or a frame with sharp detail in under 5% of its points (a title-only card,
  a loading wash, a blank surface), means no usable page was reached. Each part's `usable_page_rule` gives the
  thresholds and `page_detail` each input's figure.
- **Android frames** are the system's own for every frame the app drew: `dumpsys gfxinfo` for each window, and
  framestats, read throughout the window, for the frames inside each interaction. The phone refreshes at 120 Hz,
  so a frame over 8.3 ms misses a refresh, over 16.7 ms misses two or more, over 33 ms is a visible stutter.
  "Janky %" is Android's own count of frames that missed their deadline.
- **A physical iPhone bundle** says so at the top of `summary.md`. Its recordings are placed by agent-device's
  recording start and count as aligned only when every tap and gesture agent-device stamped is followed by a change
  within 1 s; its frame health per window (`device_frame_health`) is the phone's own. The simulator caveats below
  don't apply to it, and it has no CPU figures, PAGELAB probe or state checks.
- **iPhone simulator** evidence comes from the iOS Simulator on a Mac, not a phone. Simulator timings are not device timings:
  GPU cost (glass, blur), 120 Hz pacing, touch latency and thermals don't carry over. What does carry over: how long
  each animation runs, the order things appear in, late or missing content, and the app's own JavaScript and
  UI-thread frame times from its frame probe. Per-input frame figures there are the recording's cadence (frames where
  the screen changed), so read them as "did motion keep moving", not as a hitch count.
- **The app's own frame probe** (`PAGELAB perf` lines) times the UI thread and the JavaScript thread during each
  instrumented interaction. "slow" counts frames over 1.5 × the 60 Hz budget (25 ms). A probe with no UI samples
  says so; it is missing evidence, not zero cost. Besides the named interactions, a `gesture` window covers any
  touch no named interaction claimed (scrolls, drags, pinches), from the touch to one second after the last finger
  lifts, and a `resume` window covers 1.5 s after the app comes back to the front. The idle baseline has no probe
  window, since a running probe would itself use the CPU that window measures.
- **Start times**: Android's `am start -W` TotalTime in ms, and on both platforms the per-input response and settle
  from the launch or resume. Warm start sends the app to the background behind another app and brings the same
  process back.
- **Host conditions**: `summary.md` names the capture host. A scenario whose note says "host under load" ran while
  that host's load was over its core count or its swap was growing, so its timings may be slower than the app is;
  say so where it matters rather than counting it either way.
- **Resource use**: app CPU over each window as a percentage of one core (with its scope), the idle-baseline window
  for the cost of doing nothing, and memory in MB for the app and its web content processes (on the iPhone
  simulator as phys_footprint, with RSS beside it as a secondary figure that the Mac's memory pressure moves), each
  process listed
  (on the iPhone simulator the test runner and the app's extensions are listed apart and not counted; on a physical
  iPhone it is the Ardia process alone, without its WebKit processes, so its totals aren't comparable with the
  simulator's), at the end of the run and after each scenario, with the app's process id so a relaunch is visible.

## Score three things, 1 to 10 each

Use whole numbers. A score must be earned from evidence in this bundle; where evidence is missing, the score can't
be high for that part.

### (a) Animation smoothness

- **10**: sits with the best native apps on this platform. No dropped frames in any common gesture (deck, tab
  switch, scroll, sheet drag, tray), motion is continuous from the first frame to the last, nothing jumps, flashes,
  pops in late or snaps at the end. Android: under 1% janky, p99 within two refreshes, no frame over 33 ms in a
  gesture.
- **8**: smooth to the eye in every common gesture; a rare single dropped frame; no visible hitch in the frames.
- **6**: mostly smooth, but at least one common gesture shows a visible stutter or a late element, or Android
  janky above about 5%.
- **4**: several gestures stutter visibly; frames over 33 ms are routine; content arrives late or jumps.
- **2**: motion is broken: long freezes, blank or wrong frames during transitions.
- **1**: unusable.

### (b) Speed and responsiveness

- **10**: input answered within one frame (the first visible response on the next refresh), transitions move as
  fast as the best native apps (motion about 250 ms or less for deck and card), cold start to a usable page under about
  500 ms on Android hardware of this class and warm start feeling instant, typing echoes immediately.
- **8**: every interaction answers within about 50 ms and its motion settles in under about 400 ms; starts are quick.
- **iPhone (simulator) bundles:** input-to-response latency is device evidence the bundle can't hold, so don't score
  it either way and don't count it as a problem; name it once under evidence gaps. Judge speed on what the bundle
  does measure: motion (first change to settle) per input against the same anchors (about 250 ms or less for deck and card at 10,
  under about 400 ms at 8), whether content is ready when the motion ends (no placeholder, blank or late content),
  cold start and warm resume to a usable page from the frames, and typing echo in the frames. A 10 needs all of
  those at the 10 anchors.
- **6**: some interactions take a visible beat to respond (around 100 ms), or a transition runs long, or a start
  takes over about a second.
- **4**: noticeable lag in common actions; starts take seconds.
- **2**: lag in most actions.
- **1**: unusable.

### (c) Performance and resource use

- **10**: low CPU while idle and modest during gestures, the UI and JavaScript threads stay inside their budgets
  (p90 within one frame, no long frames), few re-renders per interaction, memory in line with native browsers on
  this platform, nothing points to wasted work.
- **8**: budgets kept with rare exceptions; CPU and memory reasonable.
- **6**: clear waste somewhere: a thread over budget in a common interaction, many re-renders, high CPU during simple
  gestures, or memory well above a native browser.
- **4**: several of those at once.
- **2**: heavy, constant overload.
- **1**: unusable.

### Overall

Give one overall score from 1 to 10. It is your judgement of the whole, not an average, and it can't be higher
than the lowest of the three scores plus one.

## What to return

Return exactly this, in this order:

1. `Platform:` and `Bundle:` (the path you read).
2. `Scores:` animation smoothness N/10, speed and responsiveness N/10, performance and resource use N/10,
   overall N/10.
3. `Problems:` a numbered list, most important first. Every problem you found that keeps any score below 10, even
   small ones. For each: the scenario, what is wrong as the user would see or feel it, and the evidence (the numbers
   with their file, and frame numbers or recording times where you saw it). Say how sure you are when the evidence
   is indirect, and name any scenario you couldn't judge.
4. `What 10/10 needs:` for each score below 10, the one or two changes in the evidence that would earn the next
   point.
5. `Evidence gaps:` anything the bundle should measure better to judge this platform.

Be strict and specific. A 10 means you could not find a single problem in the evidence.
