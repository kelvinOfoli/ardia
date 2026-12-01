# Engine API: the one C ABI between Chromium and the GPUI app on Linux and Windows

The GPUI app (`crates/ardia-app`) drives Chromium through one C table, `ArdiaEngineApi`, on Linux and Windows.
The canonical header is [`crates/ardia-engine/include/ardia_engine_api.h`](../crates/ardia-engine/include/ardia_engine_api.h);
its Rust mirror is `crates/ardia-engine/src/engine_api.rs`. The header lives in the crate, not under `engine/`, so
changing it never moves an engine key; an engine copies it when it builds against a new version
(`scripts/windows/engine/src/ardia/win/public/EngineApi.h` on Windows, its Linux twin under `engine/ardiacore-linux`).

macOS keeps its own bridge (`crates/ardia-engine/src/macos/bridge.h`), but this API is shaped after it: the same
process model, the same JSON `op` payloads, the same event names. A command or event that exists on the Mac means
the same thing here.

Issue: #5076. Engine-side C++ for the new parts lands later, built against CI engines.

## Process model

Chromium owns the process and its UI-thread loop. The app is a library the engine loads and starts on that thread;
GPUI runs attached to Chromium's message pump instead of running its own loop (on the Mac:
`crates/ardia-app/src/boot.rs`, `mod chromium`, `attached_macos_application().run_embedded`).

| | Windows | Linux |
|---|---|---|
| App library | `ArdiaApp.dll` beside `Ardia.exe` | `libardia_app.so` beside `ardia` |
| Loaded by | `LoadLibraryExW` in `PostBrowserStart` (`scripts/windows/engine/src/ardia/win/main.cc`, `StartApp`) | `dlopen(RTLD_NOW \| RTLD_LOCAL)` at the same point (new) |
| Pump | `MessagePumpForUI`; Win32 messages reach the app through `ArdiaAppPreTranslateMessage` and GPUI's own windows | `MessagePumpGlib`/epoll; the app's fds join it through `watchFd` |
| App wakeups | `postTask` (or GPUI's own posted Win32 messages) | `postTask` and `watchFd` |
| Tab content | the engine's page window owned by and placed over the app's `HWND` | an X11 child window reparented into the app's toplevel, or a `wl_subsurface` of the app's `wl_surface` |

The engine never unloads the app library (`FreeLibrary`/`dlclose`): app threads may still be running when the
browser shuts down.

### App exports

| Symbol | Signature | When |
|---|---|---|
| `ArdiaAppAbiVersion` | `uint32_t (void)` | Before `ArdiaAppStart`. Returns the highest `ArdiaEngineApi` version the app reads (`ARDIA_APP_ABI_VERSION`, now 2). Missing means 1. An engine refuses an app below the lowest version it serves, with a clear message instead of a crash. |
| `ArdiaAppStart` | `int32_t (const ArdiaEngineApi *engine)` | Once, on the UI thread, after the browser's main parts started and before the loop runs its first task. Returns `ARDIA_APP_START_OK` (0) or an app-defined nonzero refusal. Returns promptly: it sets GPUI up attached and leaves; it never runs a nested loop. |
| `ArdiaAppStartFailureText` | `const char *(void)` | After a nonzero start. UTF-8 reason, owned by the app, valid until process exit. |
| `ArdiaAppStartFailure` | `const wchar_t *(void)` | Windows only, kept for v1 engines (`AppRefusal` in `main.cc`). |
| `ArdiaAppPreTranslateMessage` | `int32_t (const void *message)` | Windows only. Called with an `MSG *` before Chromium dispatches it; nonzero means the app consumed it. |
| `ArdiaAppStop` | `void (void)` | Once, on the UI thread, only after a start that returned 0. See [Shutdown](#shutdown). |

`crates/ardia-engine/src/engine_api.rs` has the matching `extern "C"` types (`ArdiaAppStartFn` and friends). The
exports live in `crates/ardia-app-host` (#5494), a cdylib over `ardia-app`, which pins each one with
`const _: ArdiaAppStartFn = ArdiaAppStart;` so the signatures can't drift from the header. Cargo names the library
`ardia_app_host` (`ardia_app_host.dll`, `libardia_app_host.so`); packaging installs it as `ArdiaApp.dll` or
`libardia_app.so`.

### What the app does in `ArdiaAppStart` and `ArdiaAppStop`

- **Start** reads the table, builds `DesktopEngine` over it and starts GPUI attached to the engine's loop:
  `gpui_platform::attached_windows_application` on Windows, `attached_linux_application` on Linux with a host loop made
  of `postTask`, `watchFd` and `unwatchFd` (a Linux engine without them is refused, as is one drawing on Wayland or on
  another X display). It then boots the coordinator the way the Mac's hosted path does (`boot::hosted_coordinator`,
  `ShellMode::Hosted`, `run_embedded`) and returns. A start that fails undoes what it set up before it returns.
  GPUI runs with `QuitMode::Explicit`, as on the Mac: closing the last window never quits the app, because quitting
  is the engine's flow. Before the coordinator opens the profile, `hosted_desktop::prepare_profile` refuses a data
  folder another app holds and takes the first-start backup (`adopt::take_for_start`, which asks nothing on desktop
  yet). A refusal becomes a nonzero start with its reason in `ArdiaAppStartFailureText`. When #5565 lands, its
  GPUI-drawn refusal dialog (`adopt::take_for_start_in`) replaces that call, answered from the launch callback.
- **Windows come from the app.** `create_window` stays unsupported on desktop: the coordinator opens a GPUI window
  first, then `attachWindow`s its `HWND` or XID (`BrowserEngine::attach_app_window`), and that handle is the
  `windowHandle` of every later call. Closing a window `detachWindow`s it before the GPUI window goes. Until the web
  slot reports where the page goes, a tab shown without a frame of its own fills the window's content area.
- **Stop** drains the profile writers (the same 10 s budget as a Mac quit), detaches every window, closes the GPUI
  windows and drops the app, then removes the event sink, cancels every host and service reply still waiting, and
  unwatches its fds and drops its queued tasks, so nothing calls the table after it returns. The quit flow itself
  (`terminateRequested`, `askBeforeTerminating`, `answerTerminate`) is #5463's.
- `crates/ardia-app-host/tests/fake_engine.rs` loads the built library, hands it a fake table, pumps a loop (Xvfb on
  Linux, a Win32 message loop with `ArdiaAppPreTranslateMessage` on Windows) and checks a window attaches, a `bridge`
  `openUrls` event opens a tab with `tab.create` and `tab.show` in that window, closing that last window detaches it
  without quitting, and stop leaves no calls behind
  (`scripts/gpui-checks.sh apphost`, the GPUI workflow's attached jobs).

## The table

```c
typedef struct ArdiaEngineApi {
  uint32_t version;                 /* v1 */
  uint32_t size;
  void (*setEventSink)(...);
  void (*hostCall)(...);
  void (*engineCall)(...);
  const char *(*testGateRefusal)(void);   /* v1 ends here: 40 bytes */
  int32_t (*postTask)(...);         /* v2 */
  uint64_t (*watchFd)(...);
  void (*unwatchFd)(...);
  const ArdiaEngineDisplay *(*display)(void);
  int32_t (*attachWindow)(...);
  void (*detachWindow)(...);
  void (*setQuestionHandler)(...);
  void (*setDisplayDispatch)(...);  /* v2 ends here: 104 bytes */
} ArdiaEngineApi;
```

(The header itself has no comments; the markers above are for this page only.)

| Field | Since | Thread | Contract |
|---|---|---|---|
| `setEventSink(sink, ctx)` | 1 | UI | Installs the one event sink; `NULL` removes it. After it returns the old sink is never called again. |
| `hostCall(verb, argsJson, windowHandle, reply, ctx)` | 1 | UI | Runs a [host verb](#host-verbs). `windowHandle` is the window the verb acts in (0 for none). `reply` may be `NULL` (fire and forget). |
| `engineCall(name, profileDir, argsJson, reply, ctx)` | 1 | UI | Runs an `ac_*` engine service for a profile (`""` is the default). Same reply rules. |
| `testGateRefusal()` | 1 | UI | Test builds: why this instance refuses to run, or `NULL`/`""`. |
| `postTask(delayMicroseconds, task, ctx)` | 2 | **any** | Runs `task(ctx)` once on the UI thread after at least the delay, always from the loop and never inside `postTask` itself, even with a zero delay, so events and questions can use it to get off the engine's stack. Returns `ARDIA_ENGINE_OK` or `ARDIA_ENGINE_ERROR_STOPPING` (then the task never runs and `ctx` stays the caller's). The only function callable off the UI thread, and safe to call until process exit: see [Shutdown](#shutdown) for the admission gate. |
| `watchFd(fd, interest, ready, ctx)` | 2 | UI | Linux. Watches `fd` for `ARDIA_ENGINE_FD_READABLE`/`WRITABLE`, level-triggered, until unwatched; `ready(ctx, fd, ready)` runs on the UI thread with the conditions that hold. Returns a nonzero watch id, or 0 if refused. `NULL` on Windows. |
| `unwatchFd(watch)` | 2 | UI | After it returns, that watch's `ready` never runs again, even when called from inside it. Unknown ids are ignored. |
| `display()` | 2 | UI | The engine's display connection, valid until `ArdiaAppStop` returns. `NULL` on Windows. |
| `attachWindow(surface)` | 2 | UI | Registers an app toplevel the engine may host tab content in. Idempotent for the same `windowHandle`. Returns `ARDIA_ENGINE_OK` or an error code. |
| `detachWindow(windowHandle)` | 2 | UI | The engine hides that window's tab content and stops using the native window before it returns; tabs stay open. The app detaches before it destroys the window. |
| `setQuestionHandler(ask, ctx)` | 2 | UI | Installs the one [question](#questions) handler; `NULL` removes it. |
| `setDisplayDispatch(dispatch, ctx)` | 2 | UI | Wayland. The engine calls `dispatch(ctx)` after every read from the shared `wl_display`, so the app dispatches its own queue; `NULL` removes it. Never called once stopping begins. A no-op elsewhere. |

### Display and window surfaces

```c
typedef struct ArdiaEngineDisplay { uint32_t size; uint32_t kind; const char *name; void *nativeDisplay; } ArdiaEngineDisplay;
typedef struct ArdiaEngineWindowSurface { uint32_t size; uint32_t kind; uint64_t windowHandle; void *nativeDisplay; void *nativeSurface; } ArdiaEngineWindowSurface;
```

| `kind` | `display()` | `windowHandle` | `nativeDisplay` | `nativeSurface` |
|---|---|---|---|---|
| `ARDIA_ENGINE_SURFACE_WIN32` (1) | `NULL` | the `HWND` | `NULL` | `NULL` |
| `ARDIA_ENGINE_SURFACE_X11` (2) | `name` is the X display the engine uses; `nativeDisplay` is `NULL` | the toplevel's XID | `NULL` | `NULL` |
| `ARDIA_ENGINE_SURFACE_WAYLAND` (3) | `name` is the socket name; `nativeDisplay` is the engine's `wl_display *` | the `wl_surface *` as an integer | the engine's `wl_display *` | the `wl_surface *` |

- **X11:** separate connections are fine; the engine reparents its page window into the app's XID. The app opens
  its own connection to `name`.
- **Wayland:** a subsurface must live on the same connection as its parent, so the app builds its surfaces on the
  engine's `wl_display` (`wayland-client`'s `Backend::from_foreign_display`) with its own event queue. Chromium is
  the only reader of the socket: two readers on one thread can block each other in `wl_display_read_events`, or one
  can drain the fd and leave the other's queue with events and no wakeup. So the app never watches the display fd and
  never calls `wl_display_read_events`. After each read the engine calls the app's `setDisplayDispatch` hook, where
  the app runs `wl_display_dispatch_queue_pending` on its own queue. The app's requests go out on the engine's next
  flush, or on its own `wl_display_flush`; a flush is not a read, so it is safe from any UI-thread callback. Nothing
  on the app side may block on the connection either: no `wl_display_roundtrip`, `wl_display_dispatch` or
  `registry_queue_init`, which all read. The app bootstraps asynchronously. It creates its registry on its own queue,
  sends a `wl_display.sync`, and carries on from the `done` callback, which arrives through the dispatch hook. GPUI's
  Wayland client (`third_party/gpui/gpui_linux/src/linux/wayland/client.rs`) does a blocking bootstrap today, so the
  attached mode needs that changed. An attach whose `nativeDisplay` is not the engine's returns
  `ARDIA_ENGINE_ERROR_BAD_ARGUMENT`.
- **Windows:** v1 engines take the `HWND` straight from `hostCall`'s `windowHandle`; `attachWindow` is optional there,
  but a v2 engine uses it to unhook its parent subclass before the window dies.

`windowHandle` is also the value every `hostCall` passes for that window, so one number names a window across the
whole API.

Every struct starts with `uint32_t size`; a reader reads only the fields its `size` covers.

## Versioning

- `version` is the newest revision the engine fills; `size` is `sizeof(ArdiaEngineApi)` as the engine compiled it.
- The app accepts any `version >= ARDIA_ENGINE_API_MIN_VERSION` (1) with `size >= ARDIA_ENGINE_API_V1_SIZE` (40), and
  reads each later field only when `size` covers it whole; an uncovered field is treated as `NULL`
  (`ArdiaEngineApi::read`). A v1 Windows engine keeps working with a v2 app; a v3 engine works with this app.
- New fields are only ever appended. A field is never removed, reordered or retyped, and the v1 prefix is
  byte-identical to `apps/browser/windows/Ardia/EngineApi.h`.
- An app built before v2 refuses any table whose `version` isn't exactly 1. A v2 engine finds such an app by its
  missing `ArdiaAppAbiVersion` export and hands it a v1 view instead: the same functions with `version` 1 and `size`
  40. That app then works as it does today.
- `ArdiaEngineApi::read` assumes the pointer is aligned and points at initialized, readable memory for at least the
  8-byte prefix and for every field its `size` covers. It refuses a null or misaligned pointer, a `version` below 1
  and a `size` below 40, and copies only whole fields inside `size`, so it never reads past what the engine stated.
- A change that can't be made by appending (a new meaning for an existing field) doesn't bump `version`: it gets a
  new entry symbol (`ArdiaAppStart3`), so an old app and a new engine never misread each other.
- New behaviour should be a new [host verb](#host-verbs) or `op`, not a new field. Adding a verb needs no ABI change.
  Fields are for things JSON can't carry: pointers, file descriptors, calls from other threads, synchronous answers.
- `engine_api.rs` has tests that parse the header and fail when a struct's field names, order, offsets or sizes, a
  function pointer's parameter or return widths, or a `#define`, differ from the Rust mirror
  (`cargo test -p ardia-engine engine_api`), plus pinned 64-bit offsets.

## Threading and reentrancy

- **UI thread only.** Every function except `postTask` is called on the thread that ran `ArdiaAppStart`. The engine
  calls every app callback (replies, events, questions, tasks, fd readiness, `ArdiaAppPreTranslateMessage`) on that
  thread. A call from another thread is a contract break. An engine that notices one touches no browser state and
  posts `{"error":"wrong thread"}` to the UI thread as the reply, so even that reply never runs on the wrong thread.
  The Rust side refuses with `EngineError::WrongThread` before calling.
- **Exactly one reply.** Every `hostCall` and `engineCall` with a non-`NULL` `reply` gets exactly one reply, on the UI
  thread, unless the app's life ends first: the stopping flag is set, or `ArdiaAppStart` returns nonzero. Then it gets
  none. The one exception is a reply given inline, inside a call the app makes from `ArdiaAppStop` (see
  [Engine-owned completions](#threading-and-reentrancy)). The reply may come synchronously, inside the call
  (most Windows verbs do), or later. The JSON pointer is valid only during the reply call.
- **Inline or later.** What decides it is whether the app reads the answer inside the call. A call the app reads
  inline (`DesktopEngine::sync`) must reply before `hostCall` returns; a call it hands a callback (`create`, `fire`)
  may reply later. That isn't the same as the method's return type: `open_tab` returns `EngineResult` but takes its
  answer through a callback.
  - Inline among the v1 verbs: `tab.show`, `host.info`, `tab.hitTest`, `tabs.list`, `keyboard.page`, `tab.create`
    with `{key}` alone (moving an existing tab, from `adopt_tab`), and the `tab.call` methods `navigationEntries`,
    `getSecurityInfo`, `discard` and `sleepIfHidden`.
  - May reply later: `tab.create` with `{key, url, …}` (`open_tab`) or `{key, adopt}` (`adopt_offer`).
  - Inline among the `op`s: every op whose method returns `EngineResult` (queries, commands, `info`,
    `passwordPrompt`, `nativeView`, …). Those returning `Reply<T>` may reply later: `offTheRecord`, `delete`,
    `fetchIcon`, `clearBrowsingData`, `evaluate`, `askBeforeLeaving`, `enterPip`, `coverPage`, `devToolsCall`,
    `beginTracing`, `endTracing`. Commands the app sends without waiting (most `tab.call` methods, `app.quit`,
  `profile.release`) only log a failure, `unsupported` included; callers learn nothing from them.
- **Engine-owned completions.** The engine never hands the app's `reply` pointer straight to a service. Every reply
  goes through an engine trampoline that runs on the UI thread, including completions fired from a destructor
  (`Reply::~Reply` answers `"no reply"`). The trampoline delivers only while the app is live:
  - Live starts when the engine *calls* `ArdiaAppStart`, not when it returns, so a call the app makes while starting
    gets its reply.
  - Live ends when the stopping flag is set, or when `ArdiaAppStart` returns nonzero.
  - After that, only a reply given inline, inside a call the app is making right now (from `ArdiaAppStop`), still
    goes through. Every other completion, queued or late, is dropped.
- **Replies, tasks and fd callbacks may re-enter.** From them the app may call anything in the table, including a
  new `hostCall` (opening a tab replies, then the app shows it). The engine invokes a reply only where re-entering is
  safe: at the end of its own work, holding no lock and in the middle of no iteration.
- **Events and questions may not.** The event sink and the question handler run in the middle of engine work (an
  observer, a key handler). From them the app makes no call into the table except `postTask`; it queues the work.
  An engine may emit events from inside a `hostCall`, before that call's reply.
- **Every string is UTF-8 and NUL-terminated, owned by the caller** and valid only for the call; the receiver
  copies what it keeps. Arguments, replies, events and questions are JSON; verbs, service names, topics and profile
  names are plain text. Nothing allocated on one side is freed on the other.

## Shutdown

1. **A quit is asked.** The OS ends the session, or the user quits while the app has asked to be consulted
   (`engine.op askBeforeTerminating`). The engine emits the `bridge` event `menuCommand` with
   `command: "terminateRequested"`; the app starts its quit flow, as it does on the Mac. Nothing else changes: the
   loop runs and every call works. The app ends the wait with `engine.op answerTerminate {quit}`; `quit: false` emits
   `quitCancelled` and the quit is over. Every check interval (30 s on the Mac, `ardia_bridge_set_terminate_check_seconds`)
   the engine asks `holdsTerminate`:
   - While the app answers yes (its flow is open: a downloads confirmation, an unsaved prompt), the engine keeps
     waiting, however long the user takes.
   - When it answers no or there is no handler, nothing is going to decide. The engine **cancels** the quit, as
     the Mac does, and emits `menuCommand terminateUnanswered`. A held quit never times out into quitting.
2. **The quit is committed.** This happens on `app.quit`, on `answerTerminate {quit: true}`, or on a quit the app
   didn't ask to be consulted about (`askBeforeTerminating` off). A quit under consultation never commits on its own:
   left unanswered, step 1 cancels it. The engine emits `willShutDown`. The app saves what it needs now, while every call still
   answers.
3. **Stopping.** Under one process-lifetime lock (a static the engine never destroys), the engine sets its stopping
   flag. `postTask` takes the same lock to check the flag and post, so a task is either posted before the flag or
   refused after it. A worker thread can't slip a task in while the loop is torn down. From here the engine admits no
   new tasks or watches. It delivers no tasks, fd callbacks, display dispatches, events, questions or queued
   replies; a question gets its default answer. The only thing still delivered is an inline reply to a call the
   app is making.
4. **`ArdiaAppStop`** runs on the UI thread while profiles, browsers and web contents are still alive. Inside it the
   app may still call the table, and replies that come back inline still arrive. A nested native loop during stop
   runs none of the app's old callbacks (step 3).
5. **After `ArdiaAppStop` returns**, the engine never calls into the app again. Sink, question handler and display
   dispatch count as removed. Accepted tasks that haven't run, live watches and pending completions are dropped
   without a call. Their contexts stay the app's: the app keeps its own registry, as `abi::HOST_REPLIES` already
   does, never needs a dropped task to run for memory safety, and may leak the contexts at exit. Late `postTask` calls
   from app threads keep returning `ARDIA_ENGINE_ERROR_STOPPING` until the process ends.
6. **A start that fails.** If `ArdiaAppStart` returned nonzero, the engine treats the app as stopped from step 3 on:
   no `ArdiaAppStop` and no further calls, completions dropped the same way. It shows `ArdiaAppStartFailureText` (or
   the Windows `ArdiaAppStartFailure`).

## Failures

- A reply is any JSON value. Failure is exactly `{"error": "<message>"}`: an object whose only field is a string
  `error` (`services::reply_error`). Anything else is success, including an object with `error` beside other fields,
  so a failure never carries extra fields. An `op` may answer a bare `true`, string, array or `null`, as its Mac twin
  does.
- An unknown verb, `tab.call` method or `op` replies `{"error":"unsupported"}`. v1 Windows engines say
  `"unknown verb"` and `"unknown method"`; Rust maps all three to `EngineError::Unsupported`
  (`engine_api::host_reply_error`), so the app falls back the same way it does when a Mac feature is missing.
- An unknown `engineCall` name replies `{"error":"unknown call"}`, which Rust maps to `EngineError::MissingService`.
- Arguments that don't parse reply `{"error":"bad arguments"}`; a tab key the engine doesn't know replies
  `{"error":"no such tab"}`.
- Table functions that return a status use `ARDIA_ENGINE_OK` (0), `..._UNSUPPORTED` (1), `..._BAD_ARGUMENT` (2),
  `..._WRONG_THREAD` (3), `..._STOPPING` (4).
- Nothing crosses the boundary as an exception or a panic: the engine catches its own, and the Rust side wraps every
  callback in `catch_unwind`.

## Names on the wire

| Thing | Desktop wire form | Mac bridge form |
|---|---|---|
| Tab | `key`: a string the app mints (`t1`, `t2`, … never reused in a run) | `tab`: `EngineTabId` number |
| Window | `hostCall`'s `windowHandle`; inside JSON, `windowHandle` as a decimal string | `window`: `EngineWindowId` number |
| Profile | `profile`: the store's profile name (`""` is the default; private sessions as `profiles.cc` names them, `@<original>`). `DesktopEngine::load_profile` takes the Mac folder names the coordinator uses and sends `Default` as `""` and `Profile <name>` as `<name>` | `profile`: `EngineProfileId` number |
| Tab offered by the engine | `adopt`: the engine's offer id | `tab` of an engine-created tab |
| Chromium tab id | `tab`: int32 in replies (`tab.create`, `tabs.list`) | `tabId` in `TabInfo` |

64-bit values never travel as JSON numbers: Chromium's `base::JSONReader` holds integers only up to 32 bits, so
handles and other 64-bit ids are decimal strings. The Rust side rewrites `EngineTabId`, `EngineWindowId` and
`EngineProfileId` fields in an `op` payload to these forms before sending, at any depth. Examples are
`holdTabsForCli`'s `holds[].tab`, the tabs listed in its `marked` reply, and `sleepIdleProfile`'s `tabs`. It rewrites
them back when decoding replies and events. On the `bridge` topic, the Mac's numeric 64-bit fields that aren't ids
(`DECIMAL_ID_FIELDS`, now `request`) arrive as decimal strings and become numbers before decoding. The same values go
back out as decimal strings, as `engine.op resolveCloseWithDownloads`'s `request` does.

## Host verbs

Status: **Win** exists in the shipping Windows engine (`host.cc` `Host::Call`, `tab_calls.cc` `kMethods`);
**new** is defined here for the engine milestone. A Linux engine serves the same set.

### Existing verbs (v1)

| Verb | Args | Reply | Serves | Mac equivalent | Status |
|---|---|---|---|---|---|
| `tab.create` | `{key, url?, profile?, background?}` or `{key, adopt}`; window = parent | `{tab}` | `open_tab`, `adopt_tab`, `adopt_offer` | `window_call {op:"openTab"}` / `{op:"adoptTab"}` | Win |
| `tab.show` | `{key, visible, x?, y?, width?, height?, unit?}`; frame in the window's DIPs unless `unit:"px"` | `{ok}` | `show_tab`, `NoteShown`, `ActivateTab`, `PlaceTab` | the tab's view is placed by the app on the Mac | Win |
| `tab.close` | `{key}` | `{ok}` | `Close`, `CloseNow`, `WindowCommand::Close` | `tab_call {op:"close"}` | Win |
| `tab.discard` | `{adopt}` | `{ok}` | `refuse_offer`, a failed adopt | refusing a `windowCreatedByEngine` tab | Win |
| `tab.offerHeard` | `{adopt}` | `{ok}` | marks an offer as seen so the engine doesn't fall back | none | Win |
| `tab.hitTest` | `{key, x, y}` | `{hit, appHit}` | app drag regions over page content | `ardia_bridge_tab_at` | Win |
| `tab.links` | `{key}` | `{scriptFrames, reports?}` | link-peek tests | none | Win |
| `tab.call` | `{key, method, ...}` | per method | see below | `tab_call {op}` | Win |
| `tabs.list` | `{}` | `{tabs:[{key, tab, url, title, loading, discarded, visible, session, shown}]}` | tests, recovery | `tabsForProfile` | Win |
| `keyboard.page` | `{}` | `{ok, key}` | which page has the keyboard | first responder on the Mac | Win |
| `keyboard.forget` | `{}`; window = the window | `{ok}` | drops a window's keyboard wish | none | Win |
| `host.info` | `{}` | `{chromium, userDataDir, privateSessions, pageWindows, popupBrowsers, offers, testInstance, keyboardPage, keyboardMayMove, keyboardWanted}`; v2 adds `chromiumVersion` and `keepAlive` | `query(ChromiumVersion \| KeepAliveState)` | `engine_call` `EngineQuery` | Win (v2 fields new) |
| `renderer.efficiency` | `{key}` | `{ok, renderer}` | renderer telemetry | `tab_call` | Win |
| `renderer.efficiencyCounts` | `{}` | `{ok, counts}` | renderer telemetry | `engine_call` | Win |
| `autoplay.everywhere` | `{enabled}` | `{ok}` | autoplay setting | `profile_call` | Win |
| `peek.config` | `{peek?, split?, otherSitePages?}` | the config | link peek | `engine_call` | Win |
| `profile.release` | `{profile}` | `{ok}` | `ProfileCommand::Release` | `profile_call {op:"release"}` | Win |
| `app.quit` | `{}` | `{ok}` then quits | `quit` | `engine_call {op:"quit"}` | Win |

`tab.call` methods (`{key, method, ...}`):

| Method | Args | Reply | Serves | Status |
|---|---|---|---|---|
| `loadUrl` | `url, userInitiated` | `{ok}` | `TabCommand::LoadUrl` | Win |
| `goBack` / `goForward` / `goToOffset` | `offset` | `{ok}` | `GoBack`, `GoForward`, `GoToOffset` | Win |
| `reload` / `forceReload` / `stopLoading` | | `{ok}` | `Reload`, `ReloadIgnoringCache`, `Stop` | Win |
| `setMuted` | `muted` | `{ok}` | `SetMuted` | Win |
| `focus` | `follow?` | `{ok}` | `Focus` | Win |
| `find` / `stopFinding` | `text, forward` | `{ok}` | `Find`, `StopFinding` | Win |
| `zoomStep` | `direction` | `{ok}` | `ZoomStep` | Win |
| `executeJavaScript` | `code` | `{ok}` | `ExecuteJavaScript` (main frame) | Win |
| `evaluate` | `code` | `{result}` (the value, or `null`) | `evaluate_js` | Win |
| `navigationEntries` | | `{entries}` | `navigation_entries` | Win |
| `getSecurityInfo` | | `SecurityInfo` | `security_info` | Win |
| `showDevTools` | `panel?` | `{ok}` | `ShowDevTools`, `ShowDevToolsPanel` | Win |
| `openBlockedPopup` | `id, always` | `{ok}` | `OpenBlockedPopup` | Win |
| `discard` | `unload` | `{outcome}` | `TabAction::Discard`, `UnloadKeepingHistory` | Win |
| `sleepIfHidden` | `seconds` | `{keptBy}` | `sleep_if_hidden` | Win |
| `setFrozen` | `frozen` | `{ok}` | `SetFrozen` | Win |
| `resolveUnresponsive` | `terminate` | `{ok}` | `ResolveUnresponsive` | Win |
| `print`, `runPageCommand`, `mediaCommand`, `clearSiteData`, `pageCookies`, `externalAppAlive`, `externalAppForget` | per method | per method | page menu, media keys, site settings, external apps | Win |
| `insertText`, `clickForTest`, `touchForTest`, `reattachLinksForTest`, `mediaSessionActionForTest`, `testClient`, `discardEligibilityForTest`, `moveWindowForTest` | | | tests only | Win |

### New verbs (v2): the Mac's scoped `op` calls

The Mac bridge has four JSON entry points, `ardia_bridge_engine_call`, `_profile_call`, `_window_call` and
`_tab_call`, each taking `{"op": ..., ...}`, and `commands.rs` already serializes `GlobalCommand`, `EngineQuery`,
`ProfileCommand`, `WindowCommand`, `TabCommand` and `TabAction` to exactly that shape
(`#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]`). v2 adds four verbs that carry the
same payloads, so one set of op names serves all three platforms and a new command needs no new verb:

| Verb | Args | Mac entry point |
|---|---|---|
| `engine.op` | `{op, ...}` | `ardia_bridge_engine_call` / `_engine_async` |
| `profile.op` | `{profile, op, ...}` | `ardia_bridge_profile_call` / `_profile_async` |
| `window.op` | `{op, ...}`; window = `windowHandle` | `ardia_bridge_window_call` |
| `tab.op` | `{key, op, ...}` | `ardia_bridge_tab_call` / `_tab_async` |

The reply is whatever JSON value the Mac's reply payload is: an object (`{"tab": ...}`, `{"started": true}`), a bare
value (`true`, a string, an array), `null`, or `{"error": ...}`. Ids inside
follow [Names on the wire](#names-on-the-wire). A v2 engine serves `tab.call` as well; the app keeps `tab.call` for
the methods v1 engines have and uses `tab.op` for everything else once `version >= 2`.

| Op | Verb | Payload (beyond `op`) | Reply | Serves |
|---|---|---|---|---|
| every `EngineQuery` (`chromiumVersion`, `keepAliveState`, `pictureInPictureCloses`, `videoUpscalingState`, `desktopCaptureAudio`, `pagesPickDisplayMedia`, `isTracing`, `testExternalLaunches`, `testChooserEvents`) | `engine.op` | none | the value | `query` |
| every `GlobalCommand` (`resolvePermission`, `resolveExtensionInstall`, `resolveExternalApp`, `selectDevice`, `deviceChooserAction`, `startCasting`, `stopCasting`, `closeCastDialog`, `terminateCastRoute`, `allowDesktopCapture`, `setPagesPickDisplayMedia`, `setAutoPictureInPicture`, `setVideoUpscaling`, `setVideoUpscalingTestConditions`, `reservedShortcutsChanged`, `resolveCloseWithDownloads`, `askBeforeTerminating`, `answerTerminate`) | `engine.op` | the command's fields (`tab` as a key) | `{ok}` | `global` and its 13 `resolve_*`/cast/capture/terminate wrappers |
| `setPageScript` | `engine.op` | `script` (string or null) | `{ok}` | `set_page_script` |
| `beginTracing` / `endTracing` | `engine.op` | `keep` | `{started}` / `{path}` | `begin_tracing`, `end_tracing` |
| `holdTabsForCli` | `engine.op` | `holds` | `CliHoldsKept` | `hold_tabs_for_cli` |
| every `ProfileCommand` (`release`, `setFlag`, `unloadComponentExtension`, `warmSpareRenderer`, `holdNavigationsUntilRulesetsOf`, `releaseNavigationHold`, `releaseNavigationHoldReady`, `watchCastRoutes`) | `profile.op` | the command's fields | `{ok}` | `profile_command` |
| `offTheRecord` | `profile.op` | none | `{profile}`: the private profile's name, `@<original>` as `profiles.cc` names it; any other name is a bad reply | `off_the_record_profile` |
| `delete` | `profile.op` | none | `{deleted}` | `delete_profile` |
| `info` | `profile.op` | none | `ProfileInfo` | `profile_info` |
| `loadComponentExtension` | `profile.op` | `path` | `{id}` or null | `load_component_extension` |
| `sleepIdleProfile` | `profile.op` | `tabs` (keys) | reason or null | `sleep_idle_profile` |
| `unloadIdleProfile` | `profile.op` | none | outcome string | `unload_idle_profile` |
| `fetchIcon` | `profile.op` | `url, maxBytes` | `{bytes}` with base64 `data` | `fetch_icon` |
| `clearBrowsingData` | `profile.op` | `types, sinceMs` | `{ok}` | `clear_browsing_data` |
| every `WindowCommand` (`activateTab`, `placeTab`, `setActiveProfile`, `prepareProfile`, `showInactive`, `setActedFullScreen`, `setInternal`, `setAutomation`, `close`) | `window.op` | the command's fields (`tab` as a key, `profile` as a name) | `{ok}` | `window_command` (the parts `tab.show`/`tab.close` don't cover) |
| `openExtensionView` | `window.op` | `url, profile, kind, key` | `{tab}` | `open_extension_view` |
| `restoreTab` | `window.op` | `state, profile, foreground, key` | `{tab}` | `restore_tab` |
| `duplicateTab` | `window.op` | `source` (key), `profile, foreground, key` | `{tab}` | `duplicate_tab` |
| `chromeWindowId` | `window.op` | `profile` | `{id}` | `chrome_window_id` |
| `executeChromeCommand` | `window.op` | `command, profile` | `{ok}` | `execute_chrome_command` |
| every `TabCommand` not in `tab.call` (`setZoom`, `loadIfNeeded`, `closeDevTools`, `callPage`, `callFrame`, `grantUserActivation`, `deliverHeldPageMessages`, `exitPictureInPicture`, `exitFullscreen`, `exitExclusiveAccess`, `resolvePasswordPrompt`, `resolveAutofillPrompt`, `setPageBackgroundColor`, `setPageColor`, `setContentsBackgroundColor`, `noteInShownSlot`, `setTemporary`, `setTemporarySource`, `executeJavaScript` with `frame`) | `tab.op` | the command's fields | `{ok}` | `tab_command` |
| every `TabAction` (`discard`, `unloadKeepingHistory`, `showCastDialog`, `showAutofillSuggestions`, `stopCapture`, `hasLiveFrame`, `executeChromeCommand`, `shareThisTabInsteadFor`, `openPopupWindow`) | `tab.op` | the action's fields (`capturer`/`opener` as keys, `home` as a `windowHandle` string) | `true`/`false` | `tab_action` |
| `info` | `tab.op` | none | `TabInfo` | `tab_info` (the app keeps its own copy from events; this re-syncs) |
| `passwordPrompt` / `autofillPrompt` | `tab.op` | none | the prompt or null | `password_prompt`, `autofill_prompt` |
| `sleepIfUnused` / `wakeIfSleeping` | `tab.op` | `seconds` / none | `{keptBy}` / bool | `sleep_if_unused`, `wake_if_sleeping` |
| `executeExtensionAction` | `tab.op` | `extensionId` | outcome string | `execute_extension_action` |
| `actionStates` | `tab.op` | `ids` | a map from extension id to `ExtensionActionState`, as the Mac bridge answers | `extension_action_states` |
| `sidePanelUrl` | `tab.op` | `extensionId` | URL or null | `side_panel_url` |
| `askBeforeLeaving` | `tab.op` | none | `{leave}` | `ask_before_leaving` |
| `enterPip` | `tab.op` | `clickTime` | `PipEntry` | `enter_pip` |
| `coverPage` / `uncoverPage` | `tab.op` | `keepShape` / `cover, fade` (`cover` a decimal string) | `{covered, cover}` with `cover` a decimal string / `{ok}` | `cover_page`, `uncover_page` |
| `devToolsCall` | `tab.op` | `method, params, timeoutSeconds` | `{result}` | `devtools_call` |
| `devToolsLayout` | `tab.op` | `width, height` | `DevToolsLayout` | `devtools_layout` |
| `nativeView` | `tab.op` | `which` (0 page, 1 devtools) | `{handle}` as a decimal string, or null | `native_view_handle`, `devtools_view_handle` |

Saving a password the user edited (`resolve_password_prompt` with a password, the Mac's `ardia_bridge_tab_password`)
never goes through a host verb. It uses `engineCall("ac_tab_resolve_password", profile, {"key", "action",
"username", "password"})`, a new engine service. `engineCall` already holds its arguments in `ardia::Secret` and
cleanses them (`api.cc`). The Rust side sends them through `ServiceArgs::secret`, which wipes the temporary C string
too. The call serves `resolve_password_prompt`, which returns `EngineResult`, so the engine replies inline: the tab's
profile is already loaded (the prompt came from its page), so the profile-loading path that can defer
(`profiles.cc` `WithProfile`) answers at once. The reply is `{ok}` or an error. A `resolvePasswordPrompt` op without a password (save as offered, never, dismiss) goes through `tab.op`.

### Coverage

`BrowserEngine` (`crates/ardia-engine/src/lib.rs`) has 122 methods. 62 of them are engine-facing primitives (the 51
without a default body, plus 11 defaulted ones an engine overrides: tracing, CLI holds, sleep/wake, cover/uncover,
the DevTools layout, secret services, the file chooser and the terminate hook). The rest are provided wrappers over
`global`, `tab_command`, `window_command` and `profile_command`, which follow whatever their primitive does.

| Of the 62 primitives | Count | Methods |
|---|---|---|
| Served by v1 verbs or app state today | 25 (5 only in part) | `run_with_args`, `is_started`, `quit`, `query` (part), `default_profile`, `load_profile`, `profile_info`, `profile_command` (part), `window_info`, `native_window_handle`, `window_host_view`, `window_command` (part), `open_tab`, `adopt_tab`, `can_adopt_tab`, `tabs_for_profile`, `tab_info`, `navigation_entries`, `security_info`, `tab_command` (part), `tab_action` (part), `sleep_if_hidden`, `evaluate_js`, `call_service`, `call_service_secret` |
| Served by the new `op` verbs | 32, and they complete the 5 partial ones | `set_page_script`, `global`, `begin_tracing`, `end_tracing`, `hold_tabs_for_cli`, `off_the_record_profile`, `delete_profile`, `load_component_extension`, `sleep_idle_profile`, `unload_idle_profile`, `fetch_icon`, `clear_browsing_data`, `open_extension_view`, `restore_tab`, `duplicate_tab`, `chrome_window_id`, `execute_chrome_command`, `native_view_handle`, `devtools_view_handle`, `password_prompt`, `autofill_prompt`, `sleep_if_unused`, `wake_if_sleeping`, `execute_extension_action`, `extension_action_states`, `side_panel_url`, `ask_before_leaving`, `enter_pip`, `cover_page`, `uncover_page`, `devtools_call`, `devtools_layout` |
| App-side, no verb | 2 | `create_window` (the app makes a GPUI window and calls `attachWindow`), `choose_files_to_open` (GPUI's platform dialog) |

Outside the 62, `set_policy` is app state: `DesktopEngine` keeps the policy and its question handler (wired with the
`op` verbs) answers every [question](#questions) from it, the way `answer_question` does on the Mac.
| Mac only for now | 3 | `page_view` and `set_scroll_observer` (both name an `NSView`; see [Open questions](#open-questions)), `ask_before_terminating`'s AppKit hook (desktop uses the `askBeforeTerminating` op and the `holdsTerminate` question) |

## Events

`setEventSink`'s sink gets `(topic, json)`. Topics:

| Topic | Payload | Decoded by | Status |
|---|---|---|---|
| `tab` | `{key, name, data}` | `DesktopShared::deliver_tab` (tab state the app tracks itself) | Win |
| `tab.opened` | `{adopt, url, foreground, window, profile, opener, popup?, parent, fromClick, point?}` | `deliver_offer` → `EngineEvent::TabOffered` | Win |
| `engine` | `{topic, payload}`: an `ac_*` service event, `profile` as a directory name | `abi::decode_service_event` (downloads, `ServiceEvent`) | Win |
| `relaunch` | `{urls}` | `ServiceEvent` (`relaunch`) → the app opens them | Win |
| `bridge` | a Mac bridge event: `{event, ...}` with `key`, `windowHandle` and `profile` in desktop form | `deliver_bridge` → `bridge_event::decode_bridge_value`, the Mac's own decoder | new (Rust side done) |

### Why a `bridge` topic

The Mac decoder (`decode_bridge_event`, now `crates/ardia-engine/src/bridge_event.rs`, shared by every platform)
already knows ~60 event names and their payloads, with tests. Mapping each to a new desktop name would make a second
vocabulary that drifts from the first. So a desktop engine sends those events with their Mac names and fields, and
only the ids change form: `DesktopShared::deliver_bridge` rewrites `key` → `tab`, `windowHandle` → `window` and
`profile` (name) → `profile` (id) from its own maps, then calls the shared decoder. Input is checked before anything
changes:

- An event naming a tab key, window handle or profile name the app doesn't know is dropped. A profile name is only
  looked up, never minted: profiles come from the app's `load_profile`.
- A numeric `tab` or `window` the engine sends itself is ignored, so an engine-side id never names an app tab.
- A `DECIMAL_ID_FIELDS` string that isn't a decimal `u64` drops the event.

Each event goes on exactly one topic. These names are dropped on `bridge`:

- `TAB_TOPIC_EVENTS`, the tab state the app derives from the `tab` topic, so it has one source: `title`, `url`,
  `loading`, `progress`, `navigationState`, `committed`, `themeColor`, `zoom`, `audio`, `favicon`, `statusText`,
  `findMatches`, `failLoad`, `rendererGone`, `security`, `focus`, `discarded`, `becameDownload`, `popupBlocked`,
  `unresponsive`, `responsive`, `fullscreen`, and the app-driven `tabInserted`, `tabRemoved`, `tabActivated`,
  `willClose`. `shownTitle` has no `tab` counterpart, so it stays on `bridge`.
- `MAC_ONLY_EVENTS`: `windowCreatedByEngine` and `windowClosed`, because on desktop the app creates and closes every
  window, and the scroll pair `scrollAck` and `overscroll` (see Open questions). A page that opens a new window
  arrives as a `tab.opened` offer with `window: true` (plus `popup` for a sized popup). The app makes a GPUI window,
  calls `attachWindow` and adopts the offer with `tab.create {key, adopt}`. So the Mac's `newWindow` question and
  `windowCreatedByEngine` event have no desktop use, and the app removes its own window mapping when it closes a
  window.

### `tab` topic names

| `name` | `data` | `EngineEvent` |
|---|---|---|
| `navigation` | `url, title, isLoading, canGoBack, canGoForward, committedUrl, committedOrigin?, documentCount?, themeColor?, httpStatus?` | `UrlChanged`, `TitleChanged`, `LoadingChanged`, `NavigationStateChanged`, `DocumentCommitted`, `ThemeColorChanged` (as each changes) |
| `progress` | `progress` | `ProgressChanged` |
| `favicon` | `url` | `FaviconChanged` |
| `status` | `text` | `StatusText` |
| `zoom` | `zoom, pinchScale?` | `ZoomChanged` |
| `find` | `count, active, final` | `FindMatches` |
| `crashed` | `status, code` | `RendererGone` |
| `loadError` | `url, code, text` | `LoadFailed` |
| `fullscreen` | `fullscreen` | `FullscreenChanged` |
| `discarded` / `ready` | `reason?` | `DiscardedChanged` |
| `downloadNavigation` | `url` | `NavigationBecameDownload` |
| `popupBlocked` | `id, url, origin` | `PopupBlocked` |
| `security` | | `SecurityChanged` |
| `media` | `audible, muted?` | `AudioChanged` |
| `unresponsive` / `responsive` | | `Unresponsive` / `Responsive` |
| `focus` | | `FocusGained` |
| `windowClose` | | `TabWillClose`, `TabRemoved` |
| anything else (`autoplayBlocked`, `command`, `externalApp`, `openWindow`, `pagePress`, …) | | `ServiceEvent { topic: "tab.<name>" }` |

### `bridge` topic names

Everything `decode_bridge_value` decodes except `TAB_TOPIC_EVENTS` and `MAC_ONLY_EVENTS`, each needing a v2 engine:

| Group | Names | `EngineEvent` |
|---|---|---|
| Lifecycle | `started`, `willShutDown`, `quitCancelled` | `Started`, `WillShutDown`, `QuitCancelled` |
| Permissions | `permissionRequest`, `permissionDismissed`, `mediaAccess` | `PermissionRequested`, `PermissionDismissed`, `MediaAccessChanged` |
| Extensions | `extensionSidePanel`, `extensionActionPopup`, `extensionActionShortcut`, `extensionInstallPrompt`, `extensionInstallFailed` | the same names in `EngineEvent` |
| Devices and cast | `deviceChooser`, `castDialog`, `castRoutes` | `DeviceChooser`, `CastDialog`, `CastRoutes` |
| Prompts | `passwordPrompt`, `autofillPrompt`, `autofillSuggestions`, `externalApp`, `confirmCloseWithDownloads` | `PasswordPrompt…`, `AutofillPrompt…`, `AutofillSuggestionsShown`, `ExternalAppRequest`, `ConfirmCloseWithDownloads` |
| Windows | `showRequested`, `closeCancelled`, `canTakeTabs`, `devToolsChanged` | `ShowRequested`, `WindowCloseCancelled`, `WindowCanTakeTabs`, `DevToolsChanged` |
| Titles | `shownTitle` | `ShownTitleChanged` |
| Picture in picture | `pip`, `pipActivity` | `PipChanged`, `PipActivity` |
| Page | `pageMessage`, `appUrl`, `preferredSize`, `activation`, `blockedRequests` | `PageMessage`, `AppUrlRequested`, `PreferredSizeChanged`, `ActivationRequested`, `RequestsBlocked` |
| Context menu | `contextMenuCommand`, `contextMenuShown`, `shareFromContextMenu` | the same names |
| App | `openUrls`, `continueActivity`, `reopen`, `menuCommand` | `OpenUrls`, `ContinuedActivity`, `DockReopen`, `MenuCommand` |

## Questions

Some engine decisions need the app's answer before the engine can go on (a key the page is about to get, whether a
window may close). The Mac asks through `ArdiaBridgeHost.decide`/`answer`/`new_window`; v2 has one handler:

```c
typedef void (*ArdiaEngineAsk)(void *context, const char *questionJson, ArdiaEngineReply answer, void *answerContext);
```

The engine calls `ask` on the UI thread with `{"question": <name>, ...}` (ids in desktop form). The app calls
`answer(answerContext, json)` at most once **before `ask` returns**; the `answer` pointer is dead after that. No
answer, or no handler, means the engine's default (the Mac's `-1`/`null`). The answer is the JSON value the Mac's
`HostPolicy` returns: `true`/`false` for the yes/no questions, an object for the rest.

| Question | Answer | `HostPolicy` method |
|---|---|---|
| `listening` | bool | whether anyone subscribes |
| `reservedKey`, `reservedKeyEvent` | bool | `is_reserved_key` |
| `preHandleKey`, `handleKey` | bool | `pre_handle_key`, `handle_key` (the Linux and Windows path for app shortcuts while a page has focus) |
| `windowShouldClose` | bool | `window_should_close` |
| `extensionActionPopup`, `extensionActionShortcut` | bool | `takes_extension_popup`, `takes_extension_shortcut` |
| `holdsTerminate` | bool | `holds_terminate` |
| `validateMenuItem` | bool | `menu_item_enabled` |
| `armedFilePanel` | the panel answer | `armed_file_panel` |
| `contextMenuItems`, `runContextMenu` | the items / the choice | `context_menu_items`, `run_context_menu` |

## What changed in Rust with this doc

- `engine_api.rs`: the v2 `ArdiaEngineApi`, `ArdiaEngineDisplay`, `ArdiaEngineWindowSurface`, the callback and app
  entry types, `ArdiaEngineApi::read` (size-gated copy: never reads past `size`, never half a field), the
  header-parsing tests for layout, function signatures and constants, and `host_reply_error`.
- `desktop.rs`: `ApiTransport` reads the table through `ArdiaEngineApi::read`, so v1 and v2 engines both load and a
  newer engine is accepted; host replies of `unsupported` map to `EngineError::Unsupported`; the `bridge` topic is
  decoded with the input checks above; `host.info`'s `chromium` field answers `query(ChromiumVersion)` (it read only `chromiumVersion`, which no
  engine sends).
- `bridge_event.rs`: the Mac decoder moved out of `macos/` unchanged, with `decode_bridge_value`,
  `TAB_TOPIC_EVENTS`, `MAC_ONLY_EVENTS` and `DECIMAL_ID_FIELDS` added.

With #5494: `DesktopEngine` sends the `op` verbs for the methods in [Coverage](#coverage) (in
`crates/ardia-engine/src/desktop_ops.rs`; ids go out as keys, handles and profile names and come back the same way),
keeping `tab.call` and `host.info` where v1 engines answer them and falling back to the old answer where an
`unsupported` reply means a v1 engine (`ask_before_leaving`, `profile_info`, the prompts, `sleep_if_unused`). The
quit-flow commands (`askBeforeTerminating`, `answerTerminate`, `resolveCloseWithDownloads`) stay with #5463. The
app exports moved into `crates/ardia-app-host`, and `loader.rs` no longer looks for `ardiacore.dll` or
`libardiacore.so` exporting `ardia_engine_api`: the engine loads the app, and the `ardia` binary on Linux and Windows
runs only on the mock engine, in a scratch folder.

## Open questions

- **Scroll events.** The Mac's `scrollAck`/`overscroll` events and `page_view` name an `NSView` token
  (`ViewToken`), which desktop tabs don't have. Giving `EngineEvent::PageScroll` and `PageOverscroll` an optional
  tab, and adding a `setScrollObserver` op, would bring them to Linux and Windows; it changes the shared event type,
  so it waits for a consumer on those platforms.
- **Wayland sharing.** Building GPUI's Wayland client on Chromium's `wl_display` needs `from_foreign_display` and a
  second event queue in GPUI's Wayland backend, which is dispatched from `setDisplayDispatch` rather than its own
  reader. If that proves fragile, the fallback is the engine rendering tab
  content into a `wl_surface` the app creates on its own connection through `zwp_linux_dmabuf` buffers, which costs a
  copy per frame.
- **Windows tab content as a child.** Windows keeps the owned page window placed over the app's `HWND` (`Place` in
  `host.cc`). A true `WS_CHILD` would fix z-order and move-lag but changes Chromium's focus and occlusion handling;
  not needed for v2.
- **Frame units on Linux.** `tab.show` takes DIPs and scales by the window's DPI on Windows; on Linux the engine
  needs the app's scale per window (X11 has none per window). Proposal: `attachWindow` callers send a
  `window.op {op:"setScale", scale}` when GPUI's scale changes.
- **One `postTask` per GPUI runnable** may cost more than GPUI's own batched dispatch under heavy load; if it shows in
  traces, add a coalescing wake (`postTask` once, drain a Rust queue) on the app side without an ABI change.
