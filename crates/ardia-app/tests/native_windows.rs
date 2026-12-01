#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    std::process::exit(macos::run());
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::Arc;
    use std::time::Duration;

    use ardia_app::{AppCoordinator, CoordinatorConfig};
    use ardia_engine::{BrowserEngine, MockBrowserEngine, NativeWindowHandle};
    use ardia_state::actions::Action;
    use ardia_state::ids::IdGen;
    use ardia_state::model::Frame;
    use ardia_state::persistence::session::{LoadOptions, SessionData};
    use ardia_state::windows::WindowKind;
    use ardia_state::{BrowserState, BrowserStore, WindowId};
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    struct Run {
        failures: Vec<String>,
        passed: usize,
    }

    impl Run {
        fn check(&mut self, name: &str, ok: bool) {
            if ok {
                self.passed += 1;
                eprintln!("ok   {name}");
            } else {
                eprintln!("FAIL {name}");
                self.failures.push(name.to_owned());
            }
        }
    }

    fn pump(slice: Duration) {
        unsafe {
            let run_loop: *mut AnyObject = msg_send![class!(NSRunLoop), currentRunLoop];
            let until: *mut AnyObject =
                msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: slice.as_secs_f64()];
            let _: () = msg_send![run_loop, runUntilDate: until];
        }
    }

    fn window(x: f64, y: f64, w: f64, h: f64, style: usize) -> *mut AnyObject {
        unsafe {
            let alloc: *mut AnyObject = msg_send![class!(NSWindow), alloc];
            let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
            let made: *mut AnyObject = msg_send![
                alloc,
                initWithContentRect: rect,
                styleMask: style,
                backing: 2usize,
                defer: false
            ];
            let _: () = msg_send![made, setReleasedWhenClosed: false];
            let _: () = msg_send![made, setAlphaValue: 0.0f64];
            made
        }
    }

    const TITLED: usize = 1 | 2 | 4 | 8;
    const UTILITY: usize = TITLED | (1 << 15);

    fn frame(window: *mut AnyObject) -> NSRect {
        unsafe { msg_send![window, frame] }
    }

    fn handle(window: *mut AnyObject) -> NativeWindowHandle {
        NativeWindowHandle(window.cast())
    }

    fn close(window: *mut AnyObject) {
        unsafe {
            let _: () = msg_send![window, close];
        }
    }

    fn main_placement() -> ardia_app::window_frames::Placement<'static> {
        ardia_app::window_frames::Placement {
            kind: WindowKind::Main,
            frame: None,
            display: None,
            little_size: [900.0, 640.0],
            pointer: None,
        }
    }

    fn quiet_sink() -> ardia_app::window_frames::FrameSink {
        std::rc::Rc::new(|_, _, _| {})
    }

    fn coordinator() -> Arc<AppCoordinator> {
        let store = Arc::new(BrowserStore::in_memory(
            BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            IdGen::with_launch("native-windows"),
        ));
        let engine: Arc<dyn BrowserEngine> = Arc::new(MockBrowserEngine::started());
        let app = AppCoordinator::new(store, engine, CoordinatorConfig::default());
        app.set_waker(|| {});
        app.start();
        app.pump();
        app
    }

    fn same_size(a: NSRect, b: NSRect) -> bool {
        a.size.width == b.size.width && a.size.height == b.size.height
    }

    fn content(window: *mut AnyObject) -> NSSize {
        unsafe {
            let frame: NSRect = msg_send![window, frame];
            let content: NSRect = msg_send![window, contentRectForFrameRect: frame];
            content.size
        }
    }

    fn min_size(window: *mut AnyObject) -> NSSize {
        unsafe { msg_send![window, contentMinSize] }
    }

    fn visible(window: *mut AnyObject) -> bool {
        unsafe { msg_send![window, isVisible] }
    }

    fn top(window: *mut AnyObject) -> f64 {
        let f = frame(window);
        f.origin.y + f.size.height
    }

    fn primary_top() -> f64 {
        unsafe {
            let screens: *mut AnyObject = msg_send![class!(NSScreen), screens];
            let primary: *mut AnyObject = msg_send![screens, firstObject];
            let frame: NSRect = msg_send![primary, frame];
            frame.origin.y + frame.size.height
        }
    }

    fn visible_room(window: *mut AnyObject) -> Option<[f64; 2]> {
        unsafe {
            let mut screen: *mut AnyObject = msg_send![window, screen];
            if screen.is_null() {
                screen = msg_send![class!(NSScreen), mainScreen];
            }
            if screen.is_null() {
                return None;
            }
            let visible: NSRect = msg_send![screen, visibleFrame];
            Some([visible.size.width, visible.size.height])
        }
    }

    fn sized(size: NSSize, w: f64, h: f64) -> bool {
        size.width == w && size.height == h
    }

    fn screens() -> Vec<NSRect> {
        unsafe {
            let all: *mut AnyObject = msg_send![class!(NSScreen), screens];
            let count: usize = msg_send![all, count];
            (0..count)
                .map(|index| {
                    let screen: *mut AnyObject = msg_send![all, objectAtIndex: index];
                    msg_send![screen, frame]
                })
                .collect()
        }
    }

    fn same_rect(a: NSRect, b: NSRect) -> bool {
        a.origin.x == b.origin.x && a.origin.y == b.origin.y && same_size(a, b)
    }

    fn intro_cover(run: &mut Run) {
        let screens = screens();
        let Some(&target) = screens.get(1).or(screens.first()) else {
            run.check("the intro has a screen to cover", false);
            return;
        };
        let browser = window(
            target.origin.x + 40.0,
            target.origin.y + 40.0,
            500.0,
            400.0,
            TITLED,
        );
        unsafe {
            let _: () = msg_send![browser, orderFront: std::ptr::null_mut::<AnyObject>()];
        }
        let intro = window(0.0, 0.0, 400.0, 300.0, TITLED);
        let before = frame(intro);
        ardia_app::meadow::mac::cover_later(handle(intro));
        run.check(
            "covering the screen waits until the window is built",
            same_rect(frame(intro), before),
        );
        pump(Duration::from_millis(50));
        let level: isize = unsafe { msg_send![intro, level] };
        run.check(
            "the intro covers the screen the browser window is on",
            same_rect(frame(intro), target) && level == ardia_app::meadow::COVER_LEVEL,
        );
        close(intro);
        close(browser);
        pump(Duration::from_millis(50));
    }

    fn utility_windows(run: &mut Run) {
        use ardia_app::window_frames::{place_utility, rescale_utility};
        use ardia_ui::UtilityWindowKind;
        let settings = window(0.0, 0.0, 820.0, 641.0, UTILITY);
        let hidden_until_placed = !visible(settings);
        let shown = place_utility(handle(settings), UtilityWindowKind::Settings, false);
        run.check(
            "Settings opens at 820 by 640 with its 720 by 480 minimum and shows once placed",
            hidden_until_placed
                && shown
                && visible(settings)
                && sized(content(settings), 820.0, 640.0)
                && sized(min_size(settings), 720.0, 480.0),
        );
        let placed = frame(settings);
        let moved = NSRect::new(
            NSPoint::new(placed.origin.x + 40.0, placed.origin.y - 30.0),
            placed.size,
        );
        unsafe {
            let _: () = msg_send![settings, setFrame: moved, display: false];
        }
        pump(Duration::from_millis(450));
        close(settings);
        let again = window(0.0, 0.0, 820.0, 641.0, UTILITY);
        place_utility(handle(again), UtilityWindowKind::Settings, false);
        let reopened = frame(again);
        run.check(
            "a reopened Settings comes back at the frame it was left at",
            reopened.origin.x == moved.origin.x
                && reopened.origin.y == moved.origin.y
                && same_size(reopened, moved),
        );
        close(again);
        let placement =
            ardia_app::window_frames::saved_utility_placement(UtilityWindowKind::Settings);
        let opened_at = placement.and_then(|placement| {
            let [x, y] = placement.origin?;
            let [w, h] = placement.size.map(f64::from);
            Some(window(
                f64::from(x),
                primary_top() - f64::from(y) - h,
                w,
                h,
                UTILITY,
            ))
        });
        let first_frame = opened_at.map(frame);
        if let Some(opened) = opened_at {
            place_utility(handle(opened), UtilityWindowKind::Settings, false);
        }
        run.check(
            "Settings opens at the frame it was left at, so placing it moves nothing",
            opened_at.zip(first_frame).is_some_and(|(opened, first)| {
                let placed = frame(opened);
                placed.origin.x == first.origin.x
                    && placed.origin.y == first.origin.y
                    && same_size(placed, first)
                    && placed.origin.x == moved.origin.x
                    && placed.origin.y == moved.origin.y
                    && same_size(placed, moved)
            }),
        );
        if let Some(opened) = opened_at {
            close(opened);
        }
        ardia_ui::scale::set(1.25);
        let import = window(0.0, 0.0, 640.0, 600.0, UTILITY);
        place_utility(handle(import), UtilityWindowKind::Import, false);
        let room = visible_room(import);
        let scaled =
            ardia_app::window_frames::interface_size(ardia_ui::import::IMPORT_SIZE, 1.25, room);
        run.check(
            "Interface Size scales Import's size and minimum, up to what the screen holds",
            sized(content(import), scaled[0], scaled[1])
                && sized(min_size(import), scaled[0], scaled[1]),
        );
        let kept_top = top(import);
        ardia_ui::scale::set(1.0);
        rescale_utility(handle(import), UtilityWindowKind::Import, 1.25, 1.0);
        let minimum =
            ardia_app::window_frames::interface_size(ardia_ui::import::IMPORT_SIZE, 1.0, room);
        let back = ardia_app::window_frames::rescaled_content(scaled, 1.25, 1.0, room);
        let back = [back[0].max(minimum[0]), back[1].max(minimum[1])];
        run.check(
            "a changed Interface Size resizes an open window around its top edge",
            sized(content(import), back[0], back[1])
                && sized(min_size(import), minimum[0], minimum[1])
                && top(import) == kept_top,
        );
        close(import);
        pump(Duration::from_millis(50));
    }

    fn window_frames_released_on_close(run: &mut Run) {
        use ardia_app::window_frames::place_utility;
        use ardia_ui::UtilityWindowKind;
        use objc2::rc::{Retained, Weak, autoreleasepool};
        use std::cell::Cell;
        use std::rc::Rc;

        let reported = Rc::new(Cell::new(0usize));
        let reported_sink = reported.clone();
        let sink: ardia_app::window_frames::FrameSink = Rc::new(move |_, _, _| {
            reported_sink.set(reported_sink.get() + 1);
        });
        let closing_id = WindowId::new("window-frames-close-sync");
        let (closed_flushed_synchronously, main_gone) = autoreleasepool(|_| {
            let owned = unsafe {
                Retained::from_raw(window(140.0, 140.0, 720.0, 520.0, TITLED)).expect("window")
            };
            let raw = Retained::as_ptr(&owned).cast_mut();
            let weak = Weak::from_retained(&owned);
            ardia_app::window_frames::place(handle(raw), &main_placement());
            ardia_app::window_frames::watch(
                handle(raw),
                closing_id.clone(),
                WindowKind::Main,
                None,
                sink,
            );
            let moved = NSRect::new(NSPoint::new(180.0, 160.0), NSSize::new(760.0, 540.0));
            unsafe {
                let _: () = msg_send![raw, setFrame: moved, display: false];
            }
            close(raw);
            let still_pending = ardia_app::window_frames::flush(&closing_id);
            drop(owned);
            (!still_pending, weak)
        });
        let main_deallocated = main_gone.load().is_none();
        let successor = window(200.0, 200.0, 720.0, 520.0, TITLED);
        ardia_app::window_frames::place(handle(successor), &main_placement());
        ardia_app::window_frames::flush_all();

        let aux_gone = autoreleasepool(|_| {
            let owned = unsafe {
                Retained::from_raw(window(0.0, 0.0, 820.0, 640.0, UTILITY)).expect("aux window")
            };
            let raw = Retained::as_ptr(&owned).cast_mut();
            let weak = Weak::from_retained(&owned);
            place_utility(handle(raw), UtilityWindowKind::Settings, false);
            let moved = NSRect::new(NSPoint::new(120.0, 120.0), NSSize::new(820.0, 640.0));
            unsafe {
                let _: () = msg_send![raw, setFrame: moved, display: false];
            }
            close(raw);
            drop(owned);
            weak
        });
        let aux_deallocated = aux_gone.load().is_none();

        let dropped_id = WindowId::new("window-frames-drop-without-close");
        let dropped_sink: ardia_app::window_frames::FrameSink = Rc::new(|_, _, _| {});
        let dropped_gone = autoreleasepool(|_| {
            let owned = unsafe {
                Retained::from_raw(window(240.0, 240.0, 700.0, 500.0, TITLED)).expect("window")
            };
            let raw = Retained::as_ptr(&owned).cast_mut();
            let weak = Weak::from_retained(&owned);
            ardia_app::window_frames::place(handle(raw), &main_placement());
            ardia_app::window_frames::watch(
                handle(raw),
                dropped_id.clone(),
                WindowKind::Main,
                None,
                dropped_sink,
            );
            drop(owned);
            weak
        });
        let dropped_deallocated = dropped_gone.load().is_none();
        let flushed_dead = ardia_app::window_frames::flush(&dropped_id);
        let after_dead = window(260.0, 260.0, 700.0, 500.0, TITLED);
        ardia_app::window_frames::place(handle(after_dead), &main_placement());
        ardia_app::window_frames::flush_all();
        pump(Duration::from_millis(450));
        close(successor);
        close(after_dead);
        pump(Duration::from_millis(50));
        run.check(
            "closing and freeing a watched or utility window cleans up synchronously without touching freed handles",
            closed_flushed_synchronously
                && reported.get() >= 1
                && main_deallocated
                && aux_deallocated
                && dropped_deallocated
                && !flushed_dead,
        );
    }

    fn hidden_page_shelves(run: &mut Run) {
        use ardia_app::hidden_pages::mac;
        use ardia_engine::EngineTabId;
        use objc2::rc::{Retained, Weak, autoreleasepool};
        use std::ffi::c_void;

        let view = || -> Retained<AnyObject> { unsafe { msg_send![class!(NSView), new] } };
        let ptr =
            |v: &Retained<AnyObject>| -> *mut c_void { Retained::as_ptr(v).cast_mut().cast() };
        let host = view();
        let dropped = autoreleasepool(|_| {
            let page = view();
            mac::park(
                ptr(&host),
                EngineTabId::from_raw(41).unwrap(),
                ptr(&page),
                false,
            );
            unsafe {
                let _: () = msg_send![&*page, removeFromSuperview];
            }
            Weak::from_retained(&page)
        });
        run.check(
            "a parked page the engine took off its shelf stays alive while it is listed",
            dropped.load().is_some(),
        );
        autoreleasepool(|_| mac::release_closed(|_| false));
        run.check(
            "releasing a closed tab's parked page lets it go",
            mac::parked_count() == 0 && dropped.load().is_none(),
        );
        let replaced = autoreleasepool(|_| {
            let first = view();
            let second = view();
            let tab = EngineTabId::from_raw(42).unwrap();
            mac::park(ptr(&host), tab, ptr(&first), false);
            mac::park(ptr(&host), tab, ptr(&second), false);
            (Weak::from_retained(&first), Weak::from_retained(&second))
        });
        run.check(
            "re-parking a tab replaces and releases its previous parked view",
            mac::parked_count() == 1 && replaced.0.load().is_none() && replaced.1.load().is_some(),
        );
        autoreleasepool(|_| mac::release_closed(|_| false));
        autoreleasepool(|_| mac::forget_host(ptr(&host)));

        let mock = Arc::new(MockBrowserEngine::started());
        let engine: Arc<dyn BrowserEngine> = mock.clone();
        let store = Arc::new(BrowserStore::in_memory(
            BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            IdGen::with_launch("native-shelves"),
        ));
        let app = AppCoordinator::new(store, engine, CoordinatorConfig::default());
        app.set_waker(|| {});
        app.start();
        app.pump();
        let opened = app
            .dispatch_action(Action::OpenWindow {
                kind: WindowKind::Main,
                profile: None,
                url: Some("https://shelf.example/".into()),
                frame: None,
            })
            .expect("window")
            .window
            .expect("window id");
        app.pump();
        let Some(engine_window) = app.engine_window(&opened) else {
            run.check("the engine opened the window", false);
            return;
        };
        let native = window(40.0, 40.0, 500.0, 400.0, TITLED);
        let host = view();
        let held = autoreleasepool(|_| {
            let page = view();
            app.host_engine_window(
                engine_window,
                ardia_engine::NativeWindow::borrowed(handle(native)),
                ardia_engine::NativeView::borrowed(ardia_engine::NativeViewHandle(ptr(&host))),
            );
            mac::park(
                ptr(&host),
                EngineTabId::from_raw(42).unwrap(),
                ptr(&page),
                false,
            );
            Weak::from_retained(&page)
        });
        autoreleasepool(|_| {
            mock.emit(ardia_engine::EngineEvent::WindowClosed {
                window: engine_window,
            });
            app.pump();
            app.pump();
        });
        let subviews: usize = unsafe {
            let list: *mut AnyObject = msg_send![&*host, subviews];
            msg_send![list, count]
        };
        run.check(
            "a window the engine closed drops its shelf and the pages parked on it",
            mac::parked_count() == 0
                && mac::shelf_count() == 0
                && subviews == 0
                && held.load().is_none(),
        );
        app.begin_shutdown();
        close(native);
    }

    pub fn run() -> i32 {
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: bool = msg_send![app, setActivationPolicy: 1isize];
        }
        let scratch =
            std::env::temp_dir().join(format!("ardia-native-windows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let _ = std::fs::create_dir_all(&scratch);
        ardia_app::window_frames::use_defaults_dir(Some(&scratch));
        let mut run = Run {
            failures: Vec::new(),
            passed: 0,
        };

        let first = window(100.0, 100.0, 700.0, 500.0, TITLED);
        ardia_app::window_frames::place(handle(first), &main_placement());
        ardia_app::window_frames::watch(
            handle(first),
            WindowId::new("native-first"),
            WindowKind::Main,
            None,
            quiet_sink(),
        );
        let second = window(0.0, 0.0, 400.0, 300.0, TITLED);
        ardia_app::window_frames::place(handle(second), &main_placement());
        run.check(
            "a new window cascades from the window placed before it",
            same_size(frame(second), frame(first)),
        );
        close(second);
        close(first);
        pump(Duration::from_millis(50));

        let acted = window(200.0, 200.0, 640.0, 480.0, TITLED);
        let before = frame(acted);
        ardia_app::acted_full_screen::act(handle(acted), true);
        close(acted);
        pump(Duration::from_millis(100));
        let after = frame(acted);
        run.check(
            "a full screen act queued before its window closed never runs",
            same_size(before, after) && before.origin.x == after.origin.x,
        );

        let utility = window(400.0, 400.0, 500.0, 400.0, TITLED);
        let fixed = window(450.0, 450.0, 500.0, 400.0, 1 | 4 | 8);
        unsafe {
            let _: () = msg_send![utility, orderFront: std::ptr::null::<AnyObject>()];
            let _: () = msg_send![fixed, orderFront: std::ptr::null::<AnyObject>()];
        }
        pump(Duration::from_millis(20));
        let closed = ardia_engine::macos::platform::close_foreign_window(handle(utility));
        let kept = !ardia_engine::macos::platform::close_foreign_window(handle(fixed));
        pump(Duration::from_millis(50));
        run.check(
            "Close Tab with a closable window that isn't a browser window in front closes that window",
            closed && !visible(utility),
        );
        run.check(
            "Close Tab leaves a window that can't close alone",
            kept && visible(fixed),
        );
        let not_a_window: *mut AnyObject = unsafe { msg_send![class!(NSObject), new] };
        let detached = window(500.0, 500.0, 300.0, 200.0, TITLED);
        let gone = handle(detached);
        unsafe {
            let _: () = msg_send![detached, setReleasedWhenClosed: true];
            let _: () = msg_send![detached, close];
        }
        pump(Duration::from_millis(20));
        run.check(
            "closing a foreign window refuses a handle that isn't one of the app's windows",
            !ardia_engine::macos::platform::close_foreign_window(handle(not_a_window))
                && !ardia_engine::macos::platform::close_foreign_window(gone)
                && !ardia_engine::macos::platform::close_foreign_window(NativeWindowHandle(
                    std::ptr::dangling_mut(),
                )),
        );
        unsafe {
            let _: () = msg_send![not_a_window, release];
        }
        close(fixed);
        pump(Duration::from_millis(20));

        let app = coordinator();
        let opened = app
            .dispatch_action(Action::OpenWindow {
                kind: WindowKind::Main,
                profile: None,
                url: Some("https://frames.example/".into()),
                frame: None,
            })
            .expect("window")
            .window
            .expect("window id");
        app.pump();
        let tab = app
            .store()
            .snapshot()
            .window(opened.as_str())
            .expect("window")
            .tab_ids[0]
            .clone();
        let native = window(300.0, 300.0, 800.0, 600.0, TITLED);
        let reporter = app.weak();
        let sink: ardia_app::window_frames::FrameSink =
            std::rc::Rc::new(move |window, frame, fitted| {
                if let Some(app) = reporter.upgrade() {
                    let _ = app.dispatch_action(Action::SetWindowFrame {
                        window,
                        frame: Some(frame),
                        maximized: false,
                        fitted,
                    });
                }
            });
        ardia_app::window_frames::watch(handle(native), opened, WindowKind::Main, None, sink);
        pump(Duration::from_millis(50));
        let moved = NSRect::new(NSPoint::new(320.0, 280.0), NSSize::new(900.0, 650.0));
        unsafe {
            let _: () = msg_send![native, setFrame: moved, display: false];
        }
        let _ = ardia_app::close_warnings::without_warnings(|| {
            app.dispatch_action(Action::CloseTabs {
                tabs: vec![tab],
                last_closes_window: true,
            })
        });
        let recorded = app
            .store()
            .snapshot()
            .closed
            .windows
            .last()
            .and_then(|closed| closed.window.frame);
        run.check(
            "closing a window's last tab keeps its latest frame in Recently Closed",
            recorded == Some(Frame::new(320.0, 280.0, 900.0, 650.0)),
        );
        close(native);
        pump(Duration::from_millis(50));

        utility_windows(&mut run);
        window_frames_released_on_close(&mut run);
        intro_cover(&mut run);
        hidden_page_shelves(&mut run);

        let _ = std::fs::remove_dir_all(&scratch);
        eprintln!("{} passed, {} failed", run.passed, run.failures.len());
        if run.failures.is_empty() { 0 } else { 1 }
    }
}
