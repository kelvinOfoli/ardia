#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    std::process::exit(macos::run());
}

#[cfg(target_os = "macos")]
mod macos {
    use std::collections::HashSet;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use ardia_app::webkit::page::{self, PageSpec};
    use ardia_app::webkit::page_events::PageEvent;
    use ardia_app::webkit::{WebKitEvent, content_rules, downloads, services, site_settings};
    use ardia_state::TabId;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use serde_json::Value;

    type Seen = Arc<Mutex<Vec<(TabId, WebKitEvent)>>>;

    const INDEX: &str = r#"<!doctype html><html><head><title>Native test</title>
<link rel="icon" href="/icon.png">
</head><body>
<p>needle one needle two needle three</p>
<form action="/login" method="post"><input name="user" value="me"><input type="password" name="pass"></form>
<img src="/blocked-by-rules.png"><img src="/allowed.png">
<script>setTimeout(() => window.open("/popup"), 50);</script>
</body></html>"#;

    const PICKER: &str = include_str!("../assets/content_blocker/element_picker.js");

    fn picker_page() -> String {
        let nested = |depth: usize, inner: &str| {
            format!("{}{inner}{}", "<div>".repeat(depth), "</div>".repeat(depth))
        };
        format!(
            "<!doctype html><title>picker</title><body style=\"margin:0\"><main><div id=\"plain\">plain id</div><div class=\"card\">first card</div>{}{}{}{}<p>tail</p></main></body>",
            nested(14, "<span class=\"leaf-x\">deep leaf</span>"),
            nested(14, "<span>deep anonymous</span>"),
            nested(40, "<span>too deep</span>"),
            nested(40, "<span>too deep</span>"),
        )
    }

    struct Server {
        port: u16,
        requests: Arc<Mutex<HashSet<String>>>,
    }

    fn respond(mut stream: TcpStream, requests: &Arc<Mutex<HashSet<String>>>) {
        let mut reader = BufReader::new(match stream.try_clone() {
            Ok(s) => s,
            Err(_) => return,
        });
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
            return;
        }
        let mut length = 0usize;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                break;
            }
            if let Some(v) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                length = v.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0u8; length];
        let _ = reader.read_exact(&mut body);
        let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
        if let Ok(mut seen) = requests.lock() {
            seen.insert(path.clone());
        }
        let (status, kind, extra, content): (&str, &str, &str, Vec<u8>) = match path.as_str() {
            "/" | "/again" => ("200 OK", "text/html", "", INDEX.as_bytes().to_vec()),
            "/hsts" => (
                "200 OK",
                "text/html",
                "Strict-Transport-Security: max-age=60\r\n",
                b"<title>hsts</title>".to_vec(),
            ),
            "/download" => (
                "200 OK",
                "text/plain",
                "Content-Disposition: attachment; filename=\"native.txt\"\r\n",
                b"downloaded bytes".to_vec(),
            ),
            "/dialogs" => (
                "200 OK",
                "text/html",
                "",
                b"<title>dialogs</title><script>alert('a'); confirm('b'); prompt('c', 'd');</script>"
                    .to_vec(),
            ),
            "/media" => (
                "200 OK",
                "text/html",
                "",
                b"<title>media</title><audio id=a src=\"/silence.wav\" muted></audio>".to_vec(),
            ),
            "/cookie" => (
                "200 OK",
                "text/html",
                "Set-Cookie: native=1; Path=/\r\n",
                b"<title>cookie</title>".to_vec(),
            ),
            "/strict" => ("200 OK", "text/html", "", b"<title>strict</title>".to_vec()),
            "/popper" => (
                "200 OK",
                "text/html",
                "",
                b"<title>popper</title><script>window.open(\"/popup\");</script>".to_vec(),
            ),
            "/picker" => ("200 OK", "text/html", "", picker_page().into_bytes()),
            "/popup" | "/allowed-popup" => ("200 OK", "text/html", "", b"<title>popup</title>".to_vec()),
            "/cookie-popper" => (
                "200 OK",
                "text/html",
                "",
                b"<title>cookie-popper</title><script>window.open(location.protocol + \"//localhost:\" + location.port + \"/allowed-popup\");</script>".to_vec(),
            ),
            "/opener" => (
                "200 OK",
                "text/html",
                "",
                b"<title>opener</title><script>const w = window.open(\"about:blank\"); setTimeout(() => { try { w.close(); } catch (e) {} }, 300);</script>".to_vec(),
            ),
            _ => ("404 Not Found", "text/plain", "", b"missing".to_vec()),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
            content.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&content);
    }

    fn serve() -> Option<Server> {
        let listener = TcpListener::bind("127.0.0.1:0").ok()?;
        let port = listener.local_addr().ok()?.port();
        let requests = Arc::new(Mutex::new(HashSet::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let seen = seen.clone();
                std::thread::spawn(move || respond(stream, &seen));
            }
        });
        Some(Server { port, requests })
    }

    fn pump(slice: Duration) {
        unsafe {
            let run_loop: *mut AnyObject = msg_send![class!(NSRunLoop), currentRunLoop];
            let until: *mut AnyObject =
                msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: slice.as_secs_f64()];
            let _: () = msg_send![run_loop, runUntilDate: until];
        }
    }

    fn wait(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            if done() {
                return true;
            }
            pump(Duration::from_millis(20));
        }
        done()
    }

    fn any(seen: &Seen, test: impl Fn(&WebKitEvent) -> bool) -> bool {
        seen.lock()
            .is_ok_and(|events| events.iter().any(|(_, e)| test(e)))
    }

    fn deflate(text: &str) -> Vec<u8> {
        let mut encoder =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = encoder.write_all(text.as_bytes());
        encoder.finish().unwrap_or_default()
    }

    fn rules(dir: &Path) -> PathBuf {
        let resources = dir.join("Resources");
        let folder = resources.join("ContentRules");
        let _ = std::fs::create_dir_all(&folder);
        let _ = std::fs::write(
            folder.join("rulesets.json"),
            r#"{"version":"native-test","digest":"nativetest","rulesets":[{"id":"native","enabled":true}]}"#,
        );
        let rule = r#"{"action":{"type":"block"},"trigger":{"url-filter":"blocked-by-rules"}}"#;
        let _ = std::fs::write(
            folder.join("native.rules"),
            deflate(&format!("b1\t{rule}\n")),
        );
        resources
    }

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

    fn spec(tab: &TabId, url: String, seen: &Seen) -> PageSpec {
        let sink = seen.clone();
        PageSpec {
            tab: tab.clone(),
            profile: "native-test".into(),
            private: false,
            url,
            zoom: 1.0,
            muted: false,
            inspectable: false,
            generation: page::next_generation(),
            sink: Arc::new(move |tab: TabId, event: WebKitEvent| {
                if let Ok(mut events) = sink.lock() {
                    events.push((tab, event));
                }
            }),
        }
    }

    fn cookie_of(tab: &TabId) -> Option<String> {
        let answer: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
        let slot = answer.clone();
        page::evaluate(
            tab,
            "post(\"result\", JSON.stringify(document.cookie))",
            Box::new(move |value| {
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(value);
                }
            }),
        );
        let _ = wait(5, || answer.lock().is_ok_and(|a| a.is_some()));
        answer.lock().ok().and_then(|a| a.clone()).flatten()
    }

    fn held_offer(seen: &Seen) -> Option<String> {
        seen.lock().ok().and_then(|events| {
            events.iter().find_map(|(_, e)| match e {
                WebKitEvent::OpenPopup { held, .. } => Some(held.clone()),
                _ => None,
            })
        })
    }

    fn pick_rule(tab: &TabId, text: &str) -> Option<Value> {
        let script = format!(
            r#"const el = [...document.querySelectorAll("main *")].find((n) => n.childElementCount === 0 && n.textContent === {text});
const box = el.getBoundingClientRect();
const x = box.left + 4;
const y = box.top + box.height / 2;
const picker = window[Symbol.for("ardia.elementPicker")];
picker.start([x, y]).then((r) => {{
  const found = r && r.selector ? [...document.querySelectorAll(r.selector)] : [];
  if (r && r.selector) picker.unhide([r.selector]);
  post("result", JSON.stringify({{ selector: (r && r.selector) || null, refused: !!(r && r.refused), matches: found.length, own: found.includes(el), shown: getComputedStyle(el).display !== "none" }}));
}});
document.dispatchEvent(new MouseEvent("click", {{ bubbles: true, cancelable: true, button: 0, clientX: x, clientY: y }}));"#,
            text = serde_json::to_string(text).ok()?,
        );
        evaluated_on(tab, &script).and_then(|json| serde_json::from_str(&json).ok())
    }

    fn picked_rules_find_only_the_picked_element(run: &mut Run, tab: &TabId) {
        let installed = evaluated_on(tab, &format!("{PICKER}\npost(\"result\", \"1\")"));
        if installed.as_deref() != Some("1") {
            run.check("the element picker installs in the page", false);
            return;
        }
        for text in ["plain id", "first card", "deep leaf", "deep anonymous"] {
            let picked = pick_rule(tab, text);
            let only = picked.as_ref().is_some_and(|p| {
                p["matches"] == 1 && p["own"] == true && p["selector"].is_string()
            });
            if !only {
                eprintln!("picked {text}: {picked:?}");
            }
            run.check(
                &format!("Hide Element's rule for \"{text}\" finds only the picked element"),
                only,
            );
        }
        let refused = pick_rule(tab, "too deep");
        let turned_down = refused
            .as_ref()
            .is_some_and(|p| p["refused"] == true && p["selector"].is_null() && p["shown"] == true);
        if !turned_down {
            eprintln!("picked too deep: {refused:?}");
        }
        run.check(
            "Hide Element turns down a pick no rule can single out, and hides nothing",
            turned_down,
        );
    }

    fn evaluated_on(tab: &TabId, script: &str) -> Option<String> {
        let answer: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
        let slot = answer.clone();
        page::evaluate(
            tab,
            script,
            Box::new(move |value| {
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(value);
                }
            }),
        );
        wait(5, || answer.lock().is_ok_and(|a| a.is_some()));
        answer.lock().ok().and_then(|a| a.clone()).flatten()
    }

    fn titled<'a>(seen: &'a Seen, title: &'static str) -> impl FnMut() -> bool + 'a {
        move || {
            any(
                seen,
                |e| matches!(e, WebKitEvent::Navigation(n) if n.title == title && !n.loading),
            )
        }
    }

    fn answers_stay_with_the_asked_origin(base: &str, live: &str) -> bool {
        use ardia_engine::{BrowserEngine, MockBrowserEngine};
        use ardia_state::actions::Action;
        use ardia_state::ids::IdGen;
        use ardia_state::persistence::session::{LoadOptions, SessionData};
        use ardia_state::windows::WindowKind;
        use ardia_state::{BrowserState, BrowserStore};
        use ardia_ui::UiHost;
        let store = Arc::new(BrowserStore::in_memory(
            BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            IdGen::with_launch("native-s6"),
        ));
        let mock = Arc::new(MockBrowserEngine::started());
        mock.set_service_handler("ac_site_settings_get", |_, _| {
            Ok(serde_json::json!({ "popups": { "value": "allow", "isDefault": false } }))
        });
        let engine: Arc<dyn BrowserEngine> = mock;
        let app =
            ardia_app::AppCoordinator::new(store, engine, ardia_app::CoordinatorConfig::default());
        app.set_waker(|| {});
        app.start();
        app.pump();
        let Ok(outcome) = app.dispatch_action(Action::OpenWindow {
            kind: WindowKind::Main,
            profile: None,
            url: Some("https://s6-stored.example/".into()),
            frame: None,
        }) else {
            return false;
        };
        app.pump();
        let state = app.store().snapshot();
        let Some(tab) = outcome
            .window
            .and_then(|w| state.active_tab(w.as_str()).map(|t| t.id.clone()))
        else {
            return false;
        };
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let _ = page::open(spec(&tab, format!("{base}/"), &seen));
        let _ = wait(20, titled(&seen, "Native test"));
        app.refresh_site_panel(tab.clone());
        for _ in 0..20 {
            app.pump();
            app.poll_parked();
            pump(Duration::from_millis(10));
        }
        let queried = state
            .tab(tab.as_str())
            .map(|t| state.engine_profile(&t.profile_id))
            .unwrap_or_default();
        let asked = ardia_app::webkit::site_answers::answer(
            &queried,
            "https://s6-stored.example",
            "popups",
        );
        let view_profile = ardia_app::webkit::site_answers::answer(
            "native-test",
            "https://s6-stored.example",
            "popups",
        );
        let leaked = ardia_app::webkit::site_answers::answer(&queried, live, "popups").or(
            ardia_app::webkit::site_answers::answer("native-test", live, "popups"),
        );
        page::close(&tab);
        for profile in [queried.as_str(), "native-test"] {
            for origin in [live, "https://s6-stored.example"] {
                ardia_app::webkit::site_answers::note(profile, origin, "popups", None);
            }
        }
        eprintln!(
            "asked profile and origin {asked:?}, the view's own profile {view_profile:?}, live origin {leaked:?}"
        );
        asked == Some(true) && view_profile.is_none() && leaked.is_none()
    }

    fn poll_ready<T>(
        work: &mut futures::future::LocalBoxFuture<'static, T>,
        seconds: u64,
    ) -> Option<T> {
        let waker = futures::task::noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            if let std::task::Poll::Ready(value) = work.as_mut().poll(&mut cx) {
                return Some(value);
            }
            if Instant::now() >= deadline {
                return None;
            }
            pump(Duration::from_millis(20));
        }
    }

    fn a_clear_cancels_a_carry_write_in_flight(origin: &str, tab: &TabId) -> bool {
        use ardia_app::webkit::site_data::{self, PageCookie, StorageChange, native};
        let profile = "native-test";
        let epoch = site_data::clear_epoch(profile);
        let cookie = PageCookie {
            name: "s31".into(),
            value: "late".into(),
            domain: "127.0.0.1".into(),
            path: "/".into(),
            session: true,
            ..PageCookie::default()
        };
        let mut storage = std::collections::BTreeMap::new();
        storage.insert(
            origin.to_owned(),
            StorageChange {
                set: vec![("s31".into(), "late".into())],
                remove: Vec::new(),
            },
        );
        let mut late = native::write(profile, epoch, vec![cookie], Vec::new(), storage, None);
        let early = poll_ready(&mut late, 0);
        let mut clearing = site_data::begin_site_data_clear(profile);
        let drained = poll_ready(&mut clearing, 5);
        let written = poll_ready(&mut late, 5);
        site_data::end_site_data_clear(None, profile, true, false);
        let mut check = native::read(profile, &["127.0.0.1".to_owned()], &[origin.to_owned()]);
        let after = poll_ready(&mut check, 10).flatten();
        let landed_cookie = after
            .as_ref()
            .is_some_and(|read| read.cookies.iter().any(|c| c.name == "s31"));
        let landed_storage = after.as_ref().is_some_and(|read| {
            read.storage
                .values()
                .flatten()
                .any(|items| items.iter().any(|(k, _)| k == "s31"))
        });
        let page_cookie = cookie_of(tab);
        eprintln!(
            "s31 early {:?} drained {drained:?} written {:?} cookie {landed_cookie} storage {landed_storage} page {page_cookie:?}",
            early.is_some(),
            written.as_ref().map(Option::is_some)
        );
        early.is_none()
            && drained == Some(true)
            && written == Some(None)
            && after.is_some()
            && !landed_cookie
            && !landed_storage
    }

    fn a_carry_write_whose_move_went_stale_never_lands() -> bool {
        use ardia_app::webkit::site_data::{self, PageCookie, native};
        let profile = "native-test";
        let epoch = site_data::clear_epoch(profile);
        let cookie = PageCookie {
            name: "stale-move".into(),
            value: "late".into(),
            domain: "127.0.0.1".into(),
            path: "/".into(),
            session: true,
            ..PageCookie::default()
        };
        let stale = std::rc::Rc::new(std::cell::Cell::new(false));
        let watched = std::rc::Rc::clone(&stale);
        let still: site_data::StillWanted = std::rc::Rc::new(move || !watched.get());
        let mut write = native::write(
            profile,
            epoch,
            vec![cookie],
            Vec::new(),
            std::collections::BTreeMap::new(),
            Some(still),
        );
        let early = poll_ready(&mut write, 0);
        stale.set(true);
        let written = poll_ready(&mut write, 5);
        let mut check = native::read(profile, &["127.0.0.1".to_owned()], &[]);
        let after = poll_ready(&mut check, 10).flatten();
        let landed = after
            .as_ref()
            .is_some_and(|read| read.cookies.iter().any(|c| c.name == "stale-move"));
        eprintln!(
            "stale-move early {:?} written {:?} read {} landed {landed}",
            early.is_some(),
            written.as_ref().map(Option::is_some),
            after.is_some()
        );
        early.is_none() && written == Some(None) && after.is_some() && !landed
    }

    fn a_storage_write_whose_move_went_stale_while_loading_never_runs(origin: &str) -> bool {
        use ardia_app::webkit::site_data::{self, StorageChange, native};
        let profile = "native-test-cold-reader";
        native::close(profile);
        let epoch = site_data::clear_epoch(profile);
        let asked = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let counted = std::rc::Rc::clone(&asked);
        let still: site_data::StillWanted = std::rc::Rc::new(move || {
            counted.set(counted.get() + 1);
            counted.get() <= 2
        });
        let mut storage = std::collections::BTreeMap::new();
        storage.insert(
            origin.to_owned(),
            StorageChange {
                set: vec![("stale-storage".into(), "late".into())],
                remove: Vec::new(),
            },
        );
        let mut write = native::write(profile, epoch, Vec::new(), Vec::new(), storage, Some(still));
        let written = poll_ready(&mut write, 10).flatten();
        let mut check = native::read(profile, &[], &[origin.to_owned()]);
        let after = poll_ready(&mut check, 10).flatten();
        let landed = after.as_ref().is_some_and(|read| {
            read.storage
                .values()
                .flatten()
                .any(|items| items.iter().any(|(k, _)| k == "stale-storage"))
        });
        eprintln!(
            "stale-storage asked {} stored {:?} read {} landed {landed}",
            asked.get(),
            written.as_ref().map(|w| w.storage),
            after.is_some()
        );
        asked.get() >= 3 && after.is_some() && !landed
    }

    pub fn run() -> i32 {
        unsafe {
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: bool = msg_send![app, setActivationPolicy: 2isize];
        }
        let Some(server) = serve() else {
            eprintln!("no local server");
            return 1;
        };
        let scratch =
            std::env::temp_dir().join(format!("ardia-webkit-native-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let _ = std::fs::create_dir_all(&scratch);
        let resources = rules(&scratch);
        content_rules::start(Some(&scratch), Some(resources));
        page::set_history_dir(Some(scratch.join("Chromium")));
        let reported: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let report_into = reported.clone();
        let folder = scratch.join("Downloads");
        let _ = std::fs::create_dir_all(&folder);
        let answer_folder = folder.clone();
        downloads::install(
            Arc::new(move |_profile, item| {
                if let Ok(mut items) = report_into.lock() {
                    items.push(item);
                }
            }),
            Arc::new(move |_profile, answer| answer(Some(answer_folder.clone()), false)),
        );

        let mut run = Run {
            failures: Vec::new(),
            passed: 0,
        };
        let base = format!("http://127.0.0.1:{}", server.port);
        let rules_waiting = content_rules::state()["ready"].as_bool() != Some(true);
        let early_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let early_tab = TabId::new("native-early-close");
        let kept_view: Option<objc2::rc::Retained<AnyObject>> =
            page::open(spec(&early_tab, format!("{base}/early-close"), &early_seen)).and_then(
                |view| unsafe { objc2::rc::Retained::retain(view.0.cast::<AnyObject>()) },
            );
        page::close(&early_tab);
        pump(Duration::from_millis(1500));
        if rules_waiting {
            run.check(
                "a tab closed before its first load never sends its request",
                kept_view.is_some()
                    && !server
                        .requests
                        .lock()
                        .is_ok_and(|r| r.contains("/early-close")),
            );
        } else {
            eprintln!("skip a tab closed before its first load (rules were ready at once)");
        }
        drop(kept_view);
        let seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let tab = TabId::new("native-tab");
        run.check(
            "open returns a page view",
            page::open(spec(&tab, format!("{base}/"), &seen)).is_some(),
        );
        run.check(
            "page loads and reports its title",
            wait(20, titled(&seen, "Native test")),
        );
        run.check(
            "page script reports icons",
            wait(5, || {
                any(
                    &seen,
                    |e| matches!(e, WebKitEvent::Icons(i) if !i.is_empty()),
                )
            }),
        );
        run.check(
            "content rules block the listed image",
            wait(5, || {
                server
                    .requests
                    .lock()
                    .is_ok_and(|r| r.contains("/allowed.png"))
            }) && !server
                .requests
                .lock()
                .is_ok_and(|r| r.contains("/blocked-by-rules.png")),
        );
        run.check(
            "a popup without a gesture is blocked",
            wait(5, || {
                any(&seen, |e| {
                    matches!(e, WebKitEvent::Page(PageEvent::PopupBlocked { .. }))
                })
            }),
        );

        let answer: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
        let slot = answer.clone();
        page::evaluate(
            &tab,
            "post(\"result\", JSON.stringify(document.querySelectorAll(\"p\").length + 1))",
            Box::new(move |value| {
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(value);
                }
            }),
        );
        run.check(
            "evaluate returns through callAsyncJavaScript",
            wait(5, || {
                answer
                    .lock()
                    .is_ok_and(|a| a.as_ref().is_some_and(|v| v.as_deref() == Some("2")))
            }),
        );

        let evaluated = |script: &str| -> Option<String> {
            let answer: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
            let slot = answer.clone();
            page::evaluate(
                &tab,
                script,
                Box::new(move |value| {
                    if let Ok(mut slot) = slot.lock() {
                        *slot = Some(value);
                    }
                }),
            );
            wait(5, || answer.lock().is_ok_and(|a| a.is_some()));
            answer.lock().ok().and_then(|a| a.clone()).flatten()
        };
        evaluated(
            "getSelection().selectAllChildren(document.querySelector(\"p\")); post(\"result\", \"true\")",
        );
        run.check(
            "the Use Selection for Find script posts the page's selection",
            evaluated(ardia_app::site::SELECTION_FOR_FIND_SCRIPT)
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                == Some(Value::String("needle one needle two needle three".into())),
        );
        let drawn = evaluated(ardia_app::coordinator::PAGE_DRAW_STATE_SCRIPT)
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        run.check(
            "the full screen draw probe posts the page's size and full screen state",
            drawn
                .as_ref()
                .and_then(Value::as_array)
                .is_some_and(|list| {
                    list.len() == 3
                        && list[0].as_f64().is_some_and(|w| w > 0.0)
                        && list[1].as_f64().is_some_and(|h| h > 0.0)
                        && list[2] == Value::Bool(false)
                }),
        );

        let lost: Arc<Mutex<Option<Option<Value>>>> = Arc::new(Mutex::new(None));
        let lost_slot = lost.clone();
        services::run(
            &tab,
            Some("a-frame-that-was-let-go"),
            "window.__ardiaS39 = 1; 1",
            Some(Box::new(move |value| {
                if let Ok(mut slot) = lost_slot.lock() {
                    *slot = Some(value);
                }
            })),
        );
        let lost_answer = wait(3, || lost.lock().is_ok_and(|a| a.is_some()))
            .then(|| lost.lock().ok().and_then(|a| a.clone()))
            .flatten();
        let main: Arc<Mutex<Option<Option<Value>>>> = Arc::new(Mutex::new(None));
        let main_slot = main.clone();
        services::run(
            &tab,
            None,
            "typeof window.__ardiaS39",
            Some(Box::new(move |value| {
                if let Ok(mut slot) = main_slot.lock() {
                    *slot = Some(value);
                }
            })),
        );
        let _ = wait(3, || main.lock().is_ok_and(|a| a.is_some()));
        let main_answer = main.lock().ok().and_then(|a| a.clone()).flatten();
        run.check(
            "a command for a frame Ardia let go of never runs in the main frame",
            lost_answer == Some(None) && main_answer == Some(Value::String("undefined".into())),
        );

        page::find(&tab, "needle", true);
        run.check(
            "find counts matches",
            wait(5, || {
                any(&seen, |e| matches!(e, WebKitEvent::FindMatches(Some(3), _)))
            }),
        );
        page::find(&tab, "needle", false);
        pump(Duration::from_millis(300));
        page::stop_finding(&tab);

        page::zoom_step(&tab, 1);
        run.check(
            "zoom step reports the new zoom",
            wait(3, || {
                any(
                    &seen,
                    |e| matches!(e, WebKitEvent::Zoom(z) if (*z - 1.1).abs() < 0.01),
                )
            }),
        );
        page::set_zoom(&tab, 1.0);
        page::set_muted(&tab, true);
        page::set_muted(&tab, false);
        page::set_visible(&tab, false);
        page::set_visible(&tab, true);
        page::focus(&tab);

        page::load(&tab, &format!("{base}/picker"));
        if wait(10, titled(&seen, "picker")) {
            picked_rules_find_only_the_picked_element(&mut run, &tab);
        } else {
            run.check("the picker page loads", false);
        }

        page::load(&tab, &format!("{base}/hsts"));
        run.check(
            "a page with an HSTS header loads",
            wait(10, titled(&seen, "hsts")),
        );

        page::load(&tab, &format!("{base}/dialogs"));
        run.check(
            "dialogs from a page outside any window are answered at once",
            wait(10, titled(&seen, "dialogs")),
        );

        page::load(&tab, &format!("{base}/download"));
        run.check(
            "an attachment becomes a finished download",
            wait(15, || {
                reported
                    .lock()
                    .is_ok_and(|items| items.iter().any(|i| i.to_string().contains("\"finished\"")))
            }),
        );
        run.check(
            "the download lands in the chosen folder",
            folder.join("native.txt").is_file(),
        );

        page::load(&tab, "http://127.0.0.1:1/");
        run.check(
            "an unreachable host shows the error page",
            wait(15, || {
                any(&seen, |e| {
                    matches!(e, WebKitEvent::Navigation(n) if n.url.starts_with("http://127.0.0.1:1") && !n.loading && !n.title.is_empty())
                })
            }),
        );

        for _ in 0..3 {
            let before = seen.lock().map(|e| e.len()).unwrap_or(0);
            page::load(&tab, &format!("{base}/media"));
            let _ = wait(10, || {
                seen.lock().is_ok_and(|events| {
                    events
                        .iter()
                        .skip(before)
                        .any(|(_, e)| matches!(e, WebKitEvent::Message(m) if m.kind == "media"))
                })
            });
        }
        run.check(
            "frame records reset when a page commits",
            services::frame_count(&tab) <= 1,
        );

        page::load(&tab, &format!("{base}/again"));
        let _ = wait(10, || {
            seen.lock().is_ok_and(|events| {
                events.iter().rev().take(4).any(|(_, e)| {
                    matches!(e, WebKitEvent::Navigation(n) if n.url.ends_with("/again") && !n.loading)
                })
            })
        });
        page::go_back(&tab);
        pump(Duration::from_millis(500));
        page::go_forward(&tab);
        pump(Duration::from_millis(500));
        page::reload(&tab, false);
        pump(Duration::from_millis(500));
        page::reload(&tab, true);
        pump(Duration::from_millis(500));
        page::stop(&tab);

        page::flush_history();
        page::close(&tab);
        run.check("close releases the page", !page::has(&tab));
        let history = scratch.join("Chromium").join("WebKit Tab History");
        run.check(
            "history is saved on close",
            wait(5, || {
                std::fs::read_dir(&history)
                    .map(|dirs| {
                        dirs.flatten().any(|d| {
                            std::fs::read_dir(d.path()).is_ok_and(|mut f| f.next().is_some())
                        })
                    })
                    .unwrap_or(false)
            }),
        );
        let restored: Seen = Arc::new(Mutex::new(Vec::new()));
        run.check(
            "reopening restores the page",
            page::open(spec(&tab, format!("{base}/again"), &restored)).is_some()
                && wait(15, || {
                    any(
                        &restored,
                        |e| matches!(e, WebKitEvent::Navigation(n) if n.can_go_back),
                    )
                }),
        );
        page::close(&tab);

        let origin = format!("http://127.0.0.1:{}", server.port);
        let cookie_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let cookie_tab = TabId::new("native-cookie");
        let _ = page::open(spec(&cookie_tab, format!("{base}/cookie"), &cookie_seen));
        let _ = wait(10, titled(&cookie_seen, "cookie"));
        let set = cookie_of(&cookie_tab);
        page::flush_history();
        let tab_history = history
            .join(format!(
                "p{}",
                ardia_app::webkit::page_text::hex_upper("native-test")
            ))
            .join(ardia_app::webkit::page_text::hex_upper("native-cookie"));
        let saved = tab_history.is_file();
        let cleared = Arc::new(Mutex::new(false));
        let flag = cleared.clone();
        page::clear_browsing_data(
            "native-test",
            true,
            true,
            true,
            None,
            Box::new(move |_| {
                if let Ok(mut done) = flag.lock() {
                    *done = true;
                }
            }),
        );
        let finished = wait(10, || cleared.lock().is_ok_and(|d| *d));
        run.check(
            "clearing browsing data removes WebKit cookies",
            set.as_deref() == Some("\"native=1\"")
                && finished
                && cookie_of(&cookie_tab).as_deref() == Some("\"\""),
        );
        run.check(
            "a site data write caught by a clear never lands",
            a_clear_cancels_a_carry_write_in_flight(&origin, &cookie_tab),
        );
        run.check(
            "a site data write whose move went stale never lands",
            a_carry_write_whose_move_went_stale_never_lands(),
        );
        run.check(
            "a storage write whose move went stale while its reader loaded never runs",
            a_storage_write_whose_move_went_stale_while_loading_never_runs(&origin),
        );
        page::flush_history();
        page::close(&cookie_tab);
        pump(Duration::from_millis(300));
        run.check(
            "clearing history drops saved tab history and stops pages saved before it",
            saved && !tab_history.exists(),
        );

        site_settings::remember_policy(
            "native-test",
            &origin,
            &serde_json::json!({ "cookies": { "value": "block" } }),
        );
        let blocked_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let blocked_tab = TabId::new("native-cookie-blocked");
        let _ = page::open(spec(&blocked_tab, format!("{base}/cookie"), &blocked_seen));
        let _ = wait(10, titled(&blocked_seen, "cookie"));
        run.check(
            "a site with cookies blocked gets none on its first load",
            cookie_of(&blocked_tab).as_deref() == Some("\"\""),
        );
        page::close(&blocked_tab);

        ardia_app::webkit::site_answers::note("native-test", &origin, "popups", Some(true));
        let opener_cookie_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let opener_cookie_tab = TabId::new("native-cookie-opener");
        let _ = page::open(spec(
            &opener_cookie_tab,
            format!("{base}/cookie-popper"),
            &opener_cookie_seen,
        ));
        let offered = wait(10, || held_offer(&opener_cookie_seen).is_some());
        let allowed_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let allowed_tab = TabId::new("native-cookie-allowed-popup");
        let allowed_loaded = held_offer(&opener_cookie_seen)
            .and_then(|held| {
                page::adopt_held(
                    &held,
                    spec(
                        &allowed_tab,
                        format!("http://localhost:{}/allowed-popup", server.port),
                        &allowed_seen,
                    ),
                )
            })
            .is_some()
            && wait(10, titled(&allowed_seen, "popup"));
        let answer: Arc<Mutex<Option<Option<String>>>> = Arc::new(Mutex::new(None));
        let slot = answer.clone();
        page::evaluate(
            &opener_cookie_tab,
            "fetch(\"/cookie\").then(() => post(\"result\", JSON.stringify(document.cookie)))",
            Box::new(move |value| {
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(value);
                }
            }),
        );
        let _ = wait(5, || answer.lock().is_ok_and(|a| a.is_some()));
        let fetched = answer.lock().ok().and_then(|a| a.clone()).flatten();
        run.check(
            "an allowed popup leaves its opener's cookie block in place",
            offered && allowed_loaded && fetched.as_deref() == Some("\"\""),
        );
        page::close(&allowed_tab);
        page::close(&opener_cookie_tab);
        ardia_app::webkit::site_answers::note("native-test", &origin, "popups", None);
        site_settings::remember_policy("native-test", &origin, &serde_json::json!({}));

        content_rules::user_filters_text("||localhost^".into());
        let _ = wait(5, || {
            content_rules::strict_blocks("http://localhost/", None, "native-test")
        });
        let strict_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let strict_tab = TabId::new("native-strict");
        let strict_url = format!("http://localhost:{}/strict", server.port);
        let _ = page::open(spec(&strict_tab, strict_url.clone(), &strict_seen));
        run.check(
            "a strictly blocked page shows the Page blocked interstitial",
            wait(10, titled(&strict_seen, "Page blocked")),
        );
        page::evaluate(
            &strict_tab,
            "document.getElementById(\"proceed\").click(); post(\"result\", \"1\")",
            Box::new(|_| {}),
        );
        run.check(
            "Proceed on the strict interstitial passes the site",
            wait(10, || {
                !content_rules::strict_blocks(&strict_url, None, "native-test")
            }),
        );
        page::close(&strict_tab);
        content_rules::user_filters_text(String::new());

        ardia_app::webkit::site_answers::note("native-test", &origin, "popups", Some(true));
        let popper_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let popper_tab = TabId::new("native-popper");
        let _ = page::open(spec(&popper_tab, format!("{base}/popper"), &popper_seen));
        let offered = wait(10, || held_offer(&popper_seen).is_some());
        pump(Duration::from_millis(800));
        let early = server.requests.lock().is_ok_and(|r| r.contains("/popup"));
        let popup_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let popup_tab = TabId::new("native-popup");
        let adopted = held_offer(&popper_seen)
            .and_then(|held| {
                page::adopt_held(
                    &held,
                    spec(&popup_tab, format!("{base}/popup"), &popup_seen),
                )
            })
            .is_some();
        run.check(
            "a popup waits for its tab before it navigates",
            offered && !early && adopted && wait(10, titled(&popup_seen, "popup")),
        );
        page::close(&popup_tab);
        page::close(&popper_tab);

        let opener_seen: Seen = Arc::new(Mutex::new(Vec::new()));
        let opener_tab = TabId::new("native-opener");
        let _ = page::open(spec(&opener_tab, format!("{base}/opener"), &opener_seen));
        let offer = wait(10, || held_offer(&opener_seen).is_some())
            .then(|| held_offer(&opener_seen))
            .flatten();
        run.check(
            "a popup closed before it has a tab is revoked",
            offer.as_deref().is_some_and(|held| {
                wait(5, || page::held_count() == 0) && page::closed_before_adoption(held)
            }),
        );
        page::close(&opener_tab);
        ardia_app::webkit::site_answers::note("native-test", &origin, "popups", None);

        run.check(
            "site answers are kept under the profile and origin that were asked, not the page's live ones",
            answers_stay_with_the_asked_origin(&base, &origin),
        );

        let _ = std::fs::remove_dir_all(&scratch);
        eprintln!("{} passed, {} failed", run.passed, run.failures.len());
        if run.failures.is_empty() { 0 } else { 1 }
    }
}
