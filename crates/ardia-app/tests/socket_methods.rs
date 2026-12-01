#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ardia_app::control_ops::offscreen::CLOSE_AFTER;
use ardia_app::hidden_windows::State as HiddenState;
use ardia_app::{AppCoordinator, CoordinatorConfig};
use ardia_engine::mock::MockCall;
use ardia_engine::{BrowserEngine, EngineEvent, MockBrowserEngine, ServiceEvent};
use ardia_state::actions::{Action, NewTab};
use ardia_state::ids::IdGen;
use ardia_state::persistence::session::{LoadOptions, SessionData};
use ardia_state::settings::SettingsPatch;
use ardia_state::windows::WindowKind;
use ardia_state::{BrowserState, BrowserStore, TabId, WindowId};
use serde_json::{Value, json};

struct Running {
    engine: Arc<MockBrowserEngine>,
    app: Arc<AppCoordinator>,
    path: std::path::PathBuf,
    clock: Arc<std::sync::Mutex<Instant>>,
    _server: ardia_app::ipc::socket::ControlServer,
    _dir: tempfile::TempDir,
}

fn pump(app: &AppCoordinator) {
    for _ in 0..12 {
        if app.pump().rounds == 0 {
            break;
        }
    }
}

fn running() -> Running {
    running_with_engine(MockBrowserEngine::started())
}

fn running_with_engine(engine: MockBrowserEngine) -> Running {
    let store = Arc::new(BrowserStore::in_memory(
        BrowserState::from_session(
            SessionData::fresh(LoadOptions::default()),
            1_795_000_000_000,
        ),
        IdGen::with_launch("sm"),
    ));
    let engine = Arc::new(engine);
    let shared: Arc<dyn BrowserEngine> = engine.clone();
    let app = AppCoordinator::new(store, shared, CoordinatorConfig::default());
    let clock = Arc::new(std::sync::Mutex::new(Instant::now()));
    let reading = clock.clone();
    app.set_clock(move || *reading.lock().unwrap());
    app.set_hidden_timers(false);
    app.start();
    pump(&app);
    app.dispatch_action(Action::UpdateSettings {
        patch: SettingsPatch::new().set("cliControl", true),
        from_sync: false,
    })
    .unwrap();
    pump(&app);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ArdiaControl.sock");
    let server = ardia_app::ipc::socket::ControlServer::start(path.clone(), &app).unwrap();
    Running {
        engine,
        app,
        path,
        clock,
        _server: server,
        _dir: dir,
    }
}

impl Running {
    fn advance(&self, by: Duration) -> Instant {
        let mut at = self.clock.lock().unwrap();
        *at += by;
        *at
    }

    fn later(&self) -> Instant {
        self.advance(ardia_app::hidden_windows::LONGEST_RETRY * 2)
    }

    fn idle_tick(&self, by: Duration) {
        let now = self.advance(by);
        self.app.tick_hidden_windows_at(now);
        pump(&self.app);
        self.app.poll_parked();
        pump(&self.app);
    }

    fn main_window(&self) -> WindowId {
        let state = self.app.store().snapshot();
        state
            .window_order
            .iter()
            .find(|id| {
                state
                    .window(id.as_str())
                    .is_some_and(|w| w.kind == WindowKind::Main)
            })
            .cloned()
            .expect("a main window")
    }

    fn open(&self, window: &WindowId, url: &str) -> TabId {
        let outcome = self
            .app
            .dispatch_action(Action::NewTab {
                window: window.clone(),
                tab: NewTab {
                    url: Some(url.into()),
                    ..NewTab::default()
                },
            })
            .unwrap();
        pump(&self.app);
        outcome.tab.unwrap()
    }

    fn talk<R: Send + 'static>(&self, script: impl FnOnce(&mut Client) -> R + Send + 'static) -> R {
        let path = self.path.clone();
        let client = std::thread::spawn(move || {
            let stream = UnixStream::connect(&path).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(20)))
                .unwrap();
            let writer = stream.try_clone().unwrap();
            let mut client = Client {
                writer,
                reader: BufReader::new(stream),
                id: 0,
                events: Vec::new(),
            };
            script(&mut client)
        });
        let deadline = Instant::now() + Duration::from_secs(30);
        while !client.is_finished() && Instant::now() < deadline {
            pump(&self.app);
            self.app.poll_parked();
            std::thread::sleep(Duration::from_millis(2));
        }
        client.join().unwrap()
    }
}

struct Client {
    writer: UnixStream,
    reader: BufReader<UnixStream>,
    id: u64,
    events: Vec<Value>,
}

impl Client {
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let line = json!({ "id": self.id, "method": method, "params": params }).to_string();
        writeln!(self.writer, "{line}").unwrap();
        loop {
            let mut reply = String::new();
            self.reader.read_line(&mut reply).unwrap();
            let parsed: Value = serde_json::from_str(&reply).unwrap();
            if parsed.get("event").is_some() {
                self.events.push(parsed);
                continue;
            }
            assert_eq!(parsed["id"], self.id, "{parsed}");
            return parsed;
        }
    }

    fn next_event(&mut self) -> Value {
        if !self.events.is_empty() {
            return self.events.remove(0);
        }
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
}

fn error(reply: &Value) -> (String, String) {
    (
        reply["error"]["code"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        reply["error"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

#[test]
fn windows_methods_answer_like_the_old_socket() {
    let r = running();
    let first = r.main_window();
    let tab = r.open(&first, "https://one.example");
    let first_id = first.to_string();
    let replies = r.talk(move |c| {
        let mut out = Vec::new();
        out.push(c.call("windows.get", json!({ "window": first_id })));
        out.push(c.call(
            "windows.create",
            json!({ "layout": "top", "url": "https://two.example" }),
        ));
        let made = out[1]["result"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        out.push(c.call(
            "windows.setLayout",
            json!({ "window": made, "tabsShown": false }),
        ));
        out.push(c.call("windows.setLayout", json!({ "window": made })));
        out.push(c.call("windows.get", json!({ "window": "nope" })));
        out.push(c.call("windows.get", json!({ "window": 5 })));
        out.push(c.call("windows.get", json!({ "window": first_id, "extra": true })));
        out.push(c.call("windows.create", json!({ "url": "javascript:alert(1)" })));
        out.push(c.call("windows.merge", json!({ "window": first_id })));
        out.push(c.call("windows.focus", json!({ "window": first_id })));
        out.push(c.call(
            "windows.switchProfile",
            json!({ "window": first_id, "profile": "nobody" }),
        ));
        out.push(c.call("littleArdia.toMain", json!({ "window": first_id })));
        out.push(c.call("windows.geometry", json!({ "window": first_id })));
        out.push(c.call("methods", json!({})));
        out
    });
    let row = &replies[0]["result"];
    assert_eq!(row["id"], json!(first.as_str()), "{}", replies[0]);
    assert_eq!(row["kind"], "normal");
    assert_eq!(row["layout"], "sidebar");
    assert_eq!(row["tabsShown"], true);
    assert!(row["tabs"].as_u64().unwrap() >= 1);
    let made = &replies[1]["result"];
    assert_eq!(made["layout"], "top", "{}", replies[1]);
    assert_eq!(made["kind"], "normal");
    assert_eq!(replies[2]["result"]["tabsShown"], false, "{}", replies[2]);
    assert_eq!(
        error(&replies[3]),
        (
            "bad_request".into(),
            "windows.setLayout needs layout or tabsShown.".into()
        )
    );
    assert_eq!(
        error(&replies[4]),
        (
            "no_window".into(),
            "There's no window nope the ardia command can use.".into()
        )
    );
    assert_eq!(
        error(&replies[5]),
        (
            "bad_request".into(),
            "windows.get: window must be a string.".into()
        )
    );
    assert_eq!(
        error(&replies[6]),
        (
            "bad_request".into(),
            "windows.get: This method takes no extra (it takes window).".into()
        )
    );
    assert_eq!(error(&replies[7]).0, "refused", "{}", replies[7]);
    let merged = &replies[8]["result"];
    assert_eq!(merged["id"], json!(first.as_str()));
    let state = r.app.store().snapshot();
    assert_eq!(
        state
            .window_order
            .iter()
            .filter(|w| state
                .window(w.as_str())
                .is_some_and(|w| w.kind == WindowKind::Main && !w.tab_ids.is_empty()))
            .count(),
        1,
        "merge moves every other window's tabs in"
    );
    assert!(
        state
            .tab(tab.as_str())
            .is_some_and(|t| t.window_id == first)
    );
    assert_eq!(replies[9]["result"]["ok"], true);
    assert_eq!(
        error(&replies[10]),
        ("no_window".into(), "There's no profile nobody.".into())
    );
    assert_eq!(
        error(&replies[11]).0,
        "no_window",
        "a main window isn't Little Ardia"
    );
    assert_eq!(
        error(&replies[12]),
        (
            "no_window".into(),
            format!("Window {first} isn't on screen.")
        ),
        "the mock has no native window"
    );
    let listed = replies[13]["result"].as_array().unwrap();
    for name in [
        "windows.get",
        "windows.close",
        "tabs.snapshot",
        "devtools.attach",
        "permissions.prompts",
    ] {
        assert!(
            listed.iter().any(|m| m["name"] == name),
            "methods lists {name}"
        );
    }
}

#[test]
fn a_window_closes_through_the_socket_and_little_ardia_opens_and_moves() {
    let r = running();
    let first = r.main_window();
    let replies = r.talk(move |c| {
        let made = c.call("windows.create", json!({}));
        let id = made["result"]["id"].as_str().unwrap_or_default().to_owned();
        let closed = c.call("windows.close", json!({ "window": id }));
        let little = c.call(
            "littleArdia.open",
            json!({ "url": "https://little.example" }),
        );
        let little_id = little["result"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let moved = c.call("littleArdia.toMain", json!({ "window": little_id }));
        let refused = c.call("littleArdia.close", json!({ "window": id }));
        vec![made, closed, little, moved, refused]
    });
    let made = replies[0]["result"]["id"].as_str().unwrap().to_owned();
    assert_eq!(replies[1]["result"]["ok"], true, "{}", replies[1]);
    assert!(r.app.store().snapshot().window(&made).is_none());
    assert_eq!(replies[2]["result"]["kind"], "little", "{}", replies[2]);
    let moved = &replies[3]["result"];
    assert!(moved["tab"].is_string(), "{}", replies[3]);
    let state = r.app.store().snapshot();
    let landed = moved["window"].as_str().unwrap();
    assert_eq!(state.window(landed).map(|w| w.kind), Some(WindowKind::Main));
    assert_eq!(error(&replies[4]).0, "no_window");
    let _ = first;
}

#[test]
fn tab_engine_methods_forward_to_the_engine_with_the_old_arguments() {
    let r = running();
    let window = r.main_window();
    let tab = r.open(&window, "https://page.example");
    r.engine.set_service_handler("ac_cli_snapshot", |_, args| {
        Ok(json!({ "generation": 1, "refs": [], "echo": args }))
    });
    r.engine.set_service_handler("ac_cli_click", |_, _| {
        Ok(json!({ "clicked": true, "point": [1, 2] }))
    });
    r.engine.set_service_handler("ac_tab_diagnostics", |_, _| {
        Ok(json!({
            "nextSeq": 4,
            "clearedBefore": 1,
            "capacity": { "console": 500, "network": 500 },
            "console": [
                { "seq": 1, "time": 5, "level": "error", "message": "Uncaught TypeError: x", "source": "https://page.example/a.js?k=1", "line": 3, "frame": "main" },
                { "seq": 2, "time": 6, "level": "info", "message": "password=hunter2", "source": "", "line": 0, "frame": "sub" }
            ],
            "network": [
                { "seq": 3, "time": 7, "method": "GET", "url": "https://u:p@api.example/v1?token=abc", "status": 500, "type": "fetch", "frame": "main", "failed": true }
            ]
        }))
    });
    r.engine.set_service_handler("ac_tab_input", |_, args| {
        if args.get("prime") == Some(&Value::Bool(true)) {
            Ok(json!({ "painted": true, "token": 9 }))
        } else {
            Ok(json!({ "acked": true, "viewport": { "width": 800, "height": 600 }, "echo": args }))
        }
    });
    let tab_id = tab.to_string();
    let replies = r.talk(move |c| {
        vec![
            c.call("tabs.snapshot", json!({ "tab": tab_id, "maxRefs": 10, "interactiveOnly": true })),
            c.call("tabs.snapshot", json!({ "tab": tab_id, "maxRefs": 0 })),
            c.call("tabs.click", json!({ "tab": tab_id, "ref": "e1", "x": 1 })),
            c.call("tabs.click", json!({ "tab": tab_id, "x": 1 })),
            c.call("tabs.click", json!({ "tab": tab_id, "ref": "e12", "button": "left" })),
            c.call("tabs.diagnostics", json!({ "tab": tab_id })),
            c.call("tabs.diagnostics", json!({ "tab": tab_id, "onlyErrors": true, "kind": "console" })),
            c.call("tabs.input", json!({ "tab": tab_id, "action": "click", "x": 3, "y": 4, "button": "right" })),
            c.call("tabs.input", json!({ "tab": tab_id, "action": "key", "key": "Enter", "x": 1 })),
            c.call("tabs.input", json!({ "tab": tab_id, "action": "click", "x": 3, "y": 4, "modifiers": ["meta", "shift"] })),
            c.call("tabs.snapshot", json!({ "tab": "missing" })),
            c.call("tabs.screenshot", json!({ "tab": tab_id, "clip": { "x": 0, "y": 0, "width": 0, "height": 5 } })),
        ]
    });
    let shot = &replies[0]["result"];
    assert_eq!(shot["tab"], json!(tab.as_str()), "{}", replies[0]);
    assert_eq!(shot["echo"]["maxRefs"], 10);
    assert_eq!(shot["echo"]["interactiveOnly"], true);
    assert!(
        shot["echo"]["tab"].is_number(),
        "the engine gets its own tab id"
    );
    assert!(shot["echo"]["owner"].as_str().unwrap().starts_with('s'));
    assert_eq!(
        error(&replies[1]),
        (
            "bad_request".into(),
            "tabs.snapshot: maxRefs must be at least 1.".into()
        )
    );
    assert_eq!(
        error(&replies[2]),
        (
            "bad_request".into(),
            "Give a ref, or a point as x and y, not both.".into()
        )
    );
    assert_eq!(error(&replies[3]).0, "bad_request");
    assert_eq!(replies[4]["result"]["clicked"], true, "{}", replies[4]);
    let read = &replies[5]["result"];
    assert_eq!(read["nextSeq"], 4, "{}", replies[5]);
    assert_eq!(read["console"][0]["kind"], "exception");
    assert_eq!(read["console"][0]["source"], "https://page.example/a.js");
    assert_eq!(read["console"][1]["message"], "password=[redacted]");
    assert_eq!(read["network"][0]["url"], "https://api.example/v1");
    assert_eq!(read["network"][0]["failed"], true);
    assert_eq!(read["dropped"], 0);
    let errors = &replies[6]["result"];
    assert_eq!(errors["console"].as_array().unwrap().len(), 1);
    assert_eq!(errors["network"].as_array().unwrap().len(), 0);
    assert_eq!(
        error(&replies[7]),
        (
            "bad_request".into(),
            "tabs.input: button must be one of: left, middle.".into()
        )
    );
    assert_eq!(
        error(&replies[8]),
        (
            "bad_request".into(),
            "key takes key, code, modifiers, not x.".into()
        )
    );
    let typed = &replies[9]["result"];
    assert_eq!(typed["acked"], true, "{}", replies[9]);
    assert_eq!(typed["viewport"]["width"], 800);
    let input_calls: Vec<Value> = r
        .engine
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Service { name, args, .. } if name == "ac_tab_input" => Some(args),
            _ => None,
        })
        .collect();
    assert_eq!(input_calls.len(), 2, "primed once, then sent");
    assert_eq!(input_calls[1]["token"], 9);
    assert_eq!(input_calls[1]["modifiers"], json!(["shift", "meta"]));
    assert_eq!(
        error(&replies[10]),
        (
            "no_window".into(),
            "There's no tab missing the ardia command can use.".into()
        )
    );
    assert_eq!(
        error(&replies[11]),
        (
            "bad_request".into(),
            "tabs.screenshot: clip.width must be at least 1.".into()
        )
    );
}

#[test]
fn devtools_sessions_belong_to_their_connection_and_carry_events() {
    let r = running();
    let window = r.main_window();
    let tab = r.open(&window, "https://inspect.example");
    r.engine
        .set_service_handler("ac_cli_devtools_open", |_, _| {
            Ok(json!({ "session": 31, "targetId": "TARGET" }))
        });
    r.engine
        .set_service_handler("ac_cli_devtools_send", |_, args| {
            Ok(json!({ "result": { "echo": args["method"] } }))
        });
    r.engine
        .set_service_handler("ac_cli_devtools_close", |_, _| {
            Ok(json!({ "closed": true }))
        });
    r.engine
        .set_service_handler("ac_cli_cancel", |_, _| Ok(json!({})));
    let tab_id = tab.to_string();
    let engine = r.engine.clone();
    let replies = r.talk(move |c| {
        let attached = c.call("devtools.attach", json!({ "tab": tab_id }));
        let listed = c.call("devtools.sessions", json!({}));
        let sent = c.call("devtools.send", json!({ "session": 31, "method": "Runtime.evaluate", "params": { "expression": "1" } }));
        let bad = c.call("devtools.send", json!({ "session": 31, "method": "not a method" }));
        let batch = c.call("devtools.batch", json!({ "session": 31, "commands": [{ "method": "Page.enable" }, { "method": "DOM.enable", "params": {} }] }));
        let other = c.call("devtools.send", json!({ "session": 99, "method": "Page.enable" }));
        engine.emit(EngineEvent::Service(ServiceEvent {
            topic: "cliDevTools".into(),
            profile: None,
            off_the_record: false,
            payload: json!({ "session": 31, "method": "Page.loadEventFired", "params": { "timestamp": 1 } }),
        }));
        let event = c.next_event();
        let detached = c.call("devtools.detach", json!({ "session": 31 }));
        let after = c.call("devtools.sessions", json!({}));
        vec![attached, listed, sent, bad, batch, other, event, detached, after]
    });
    assert_eq!(
        replies[0]["result"],
        json!({ "session": 31, "targetId": "TARGET", "tab": tab.as_str() }),
        "{}",
        replies[0]
    );
    assert_eq!(
        replies[1]["result"],
        json!([{ "session": 31, "tab": tab.as_str(), "targetId": "TARGET" }])
    );
    assert_eq!(replies[2]["result"]["result"]["echo"], "Runtime.evaluate");
    assert_eq!(
        error(&replies[3]),
        (
            "bad_request".into(),
            "method must be a DevTools method name like Page.navigate.".into()
        )
    );
    assert_eq!(replies[4]["result"]["completed"], 2, "{}", replies[4]);
    assert_eq!(replies[4]["result"]["stopped"], false);
    assert_eq!(
        error(&replies[5]),
        (
            "no_window".into(),
            "There's no DevTools session 99 on this connection.".into()
        )
    );
    assert_eq!(replies[6]["event"], "devtools.event", "{}", replies[6]);
    assert_eq!(replies[6]["data"]["method"], "Page.loadEventFired");
    assert_eq!(replies[6]["data"]["session"], 31);
    assert_eq!(replies[7]["result"]["closed"], true);
    assert_eq!(replies[8]["result"], json!([]));
}

#[test]
fn prompt_methods_list_nothing_and_refuse_unknown_prompts() {
    let r = running();
    let window = r.main_window();
    let tab = r.open(&window, "https://prompt.example");
    let tab_id = tab.to_string();
    let replies = r.talk(move |c| {
        vec![
            c.call("permissions.prompts", json!({})),
            c.call("passwords.prompts", json!({})),
            c.call("autofill.prompts", json!({})),
            c.call(
                "permissions.respond",
                json!({ "id": "p1", "decision": "allow" }),
            ),
            c.call(
                "permissions.respond",
                json!({ "id": "p1", "decision": "maybe" }),
            ),
            c.call(
                "passwords.respond",
                json!({ "tab": tab_id, "id": "pw1", "decision": "save" }),
            ),
            c.call(
                "autofill.respond",
                json!({ "tab": tab_id, "id": 3, "decision": "accept" }),
            ),
            c.call(
                "autofill.respond",
                json!({ "tab": tab_id, "id": 0, "decision": "accept" }),
            ),
        ]
    });
    for reply in &replies[..3] {
        assert_eq!(reply["result"], json!([]), "{reply}");
    }
    assert_eq!(
        error(&replies[3]),
        (
            "no_window".into(),
            "There's no permission prompt p1 on screen; permissions.prompts lists them.".into()
        )
    );
    assert_eq!(
        error(&replies[4]),
        (
            "bad_request".into(),
            "permissions.respond: decision must be one of: allow, allowOnce, block, dismiss."
                .into()
        )
    );
    let closed =
        "The prompt closed or changed before Ardia could answer it; list the prompts again.";
    assert_eq!(error(&replies[5]), ("no_window".into(), closed.into()));
    assert_eq!(error(&replies[6]), ("no_window".into(), closed.into()));
    assert_eq!(
        error(&replies[7]),
        (
            "bad_request".into(),
            "autofill.respond: id must be at least 1.".into()
        )
    );
}

#[test]
fn hostile_params_never_reach_a_handler_unchecked() {
    let r = running();
    let names: Vec<&'static str> = vec![
        "windows.get",
        "windows.create",
        "windows.close",
        "windows.focus",
        "windows.setLayout",
        "windows.switchProfile",
        "windows.merge",
        "littleArdia.open",
        "littleArdia.close",
        "littleArdia.toMain",
        "windows.geometry",
        "windows.setFrame",
        "windows.setMaximized",
        "windows.setFullScreen",
        "tabs.snapshot",
        "tabs.waitSettled",
        "tabs.hitTest",
        "tabs.click",
        "tabs.screenshot",
        "tabs.diagnostics",
        "tabs.input",
        "devtools.attach",
        "devtools.send",
        "devtools.batch",
        "devtools.detach",
        "devtools.sessions",
        "permissions.prompts",
        "permissions.respond",
        "passwords.prompts",
        "passwords.respond",
        "autofill.prompts",
        "autofill.respond",
        "devtools.issues",
        "devtools.stackTrace",
        "devtools.causeChainFunction",
        "devtools.styles",
        "devtools.logpoint",
        "devtools.logpoints",
        "devtools.clearLogpoint",
        "devtools.perfTrace",
        "devtools.perfInsight",
        "offscreen",
    ];
    let hostile = vec![
        json!({ "window": { "toString": 1 } }),
        json!({ "tab": ["a"], "window": null }),
        json!({ "__proto__": { "x": 1 } }),
        json!({ "frame": [1e308, -1e308, 0, 0], "window": "w" }),
        json!({ "tab": "x".repeat(5000) }),
        json!({ "session": -1, "method": "A.b" }),
        json!({ "commands": [[], {}, null], "session": 1 }),
        json!({ "action": "text", "text": "\u{0}", "tab": "t" }),
        json!({ "url": "file:///etc/passwd\u{0}" }),
    ];
    let answers = r.talk(move |c| {
        let mut out = Vec::new();
        for name in &names {
            for params in &hostile {
                out.push((name.to_string(), c.call(name, params.clone())));
            }
        }
        out
    });
    for (name, reply) in answers {
        let code = reply["error"]["code"].as_str().unwrap_or("ok");
        assert!(
            ["bad_request", "no_window", "refused", "failed", "ok"].contains(&code),
            "{name}: {reply}"
        );
        assert_ne!(code, "unknown_method", "{name}");
    }
}

#[test]
fn devtools_inspect_methods_answer_through_the_socket() {
    let r = running();
    let window = r.main_window();
    let tab = r.open(&window, "https://inspect.example");
    r.engine.set_service_handler("ac_cli_owns_tab", |_, _| {
        Ok(json!({ "owned": false, "shown": true }))
    });
    r.engine
        .set_service_handler("ac_cli_devtools_open", |_, _| {
            Ok(json!({ "session": 77, "targetId": "T" }))
        });
    r.engine
        .set_service_handler("ac_cli_devtools_send", |_, args| {
            Ok(match args["method"].as_str() {
                Some("DOM.getDocument") => json!({ "result": { "root": { "nodeId": 1 } } }),
                Some("DOM.querySelector") => json!({ "result": { "nodeId": 0 } }),
                _ => json!({ "result": {} }),
            })
        });
    r.engine
        .set_service_handler("ac_cli_devtools_close", |_, _| {
            Ok(json!({ "closed": true }))
        });
    let tab_id = tab.to_string();
    let replies = r.talk(move |c| {
        vec![
            c.call("devtools.stackTrace", json!({ "error": { "name": "TypeError", "message": "x", "stack": "TypeError: x\n    at f (https://a.test/app.js:1:2)" } })),
            c.call("devtools.stackTrace", json!({ "error": {} })),
            c.call("devtools.causeChainFunction", json!({})),
            c.call("devtools.issues", json!({ "issues": [{ "code": "QuirksModeIssue" }] })),
            c.call("devtools.issues", json!({ "tab": tab_id, "issues": [] })),
            c.call("devtools.issues", json!({ "tab": tab_id, "waitMs": 0 })),
            c.call("devtools.styles", json!({ "tab": tab_id, "selector": "  " })),
            c.call("devtools.styles", json!({ "tab": tab_id, "selector": "#missing" })),
            c.call("devtools.logpoint", json!({ "tab": tab_id, "url": "https://a.test/app.js", "line": 1, "expression": "1" })),
            c.call("devtools.logpoints", json!({})),
            c.call("devtools.clearLogpoint", json!({ "id": "lp999" })),
            c.call("devtools.perfInsight", json!({ "trace": [] })),
            c.call("devtools.perfInsight", json!({ "trace": [{ "name": "RunTask", "ph": "X", "ts": 1, "dur": 90000, "pid": 1, "tid": 1 }] })),
        ]
    });
    let chain = &replies[0]["result"]["chain"][0];
    assert_eq!(chain["name"], "TypeError", "{}", replies[0]);
    assert_eq!(chain["frames"][0]["line"], 1);
    assert_eq!(
        replies[0]["result"]["sourceMaps"]["failed"][0]["reason"],
        "no-map"
    );
    assert_eq!(error(&replies[1]).0, "bad_request");
    assert!(
        replies[2]["result"]["functionDeclaration"]
            .as_str()
            .unwrap()
            .starts_with("function(){")
    );
    assert_eq!(
        replies[3]["result"]["issues"][0]["kind"], "quirks-mode",
        "{}",
        replies[3]
    );
    assert_eq!(replies[3]["result"]["tab"], Value::Null);
    assert_eq!(
        error(&replies[4]),
        ("bad_request".into(), "Give tab or issues, not both.".into())
    );
    assert_eq!(replies[5]["result"]["issues"], json!([]), "{}", replies[5]);
    assert_eq!(replies[5]["result"]["tab"], json!(tab.as_str()));
    assert_eq!(
        error(&replies[6]),
        (
            "bad_request".into(),
            "selector must be a CSS selector of at most 1024 characters.".into()
        )
    );
    assert_eq!(
        error(&replies[7]),
        (
            "failed".into(),
            "Nothing on the page matches #missing.".into()
        ),
        "{}",
        replies[7]
    );
    assert_eq!(
        error(&replies[8]),
        (
            "refused".into(),
            "Logpoints go only on a tab the ardia command opened.".into()
        )
    );
    assert_eq!(replies[9]["result"], json!([]));
    assert_eq!(
        error(&replies[10]),
        (
            "bad_request".into(),
            "There's no logpoint lp999 on this connection.".into()
        )
    );
    assert_eq!(error(&replies[11]).0, "bad_request");
    let analysed = &replies[12]["result"];
    assert_eq!(analysed["counts"]["longTasks"], 1, "{}", replies[12]);
    assert!(analysed["rating"].is_string());
    let disabled = r
        .engine
        .calls()
        .into_iter()
        .filter(|call| matches!(call, MockCall::Service { name, args, .. } if name == "ac_cli_devtools_send" && args["method"] == "CSS.disable"))
        .count();
    assert!(disabled >= 1, "the styles session turns CSS back off");
}

fn open_background(r: &Running, window: &WindowId, url: &str) -> TabId {
    let outcome = r
        .app
        .dispatch_action(Action::NewTab {
            window: window.clone(),
            tab: NewTab {
                url: Some(url.into()),
                background: true,
                ..NewTab::default()
            },
        })
        .unwrap();
    pump(&r.app);
    outcome.tab.unwrap()
}

fn closes_of(engine: &MockBrowserEngine, tab: ardia_engine::EngineTabId) -> usize {
    engine
        .calls()
        .into_iter()
        .filter(|call| {
            matches!(call, MockCall::Tab(closed, ardia_engine::TabCommand::Close | ardia_engine::TabCommand::CloseNow) if *closed == tab)
        })
        .count()
}

#[test]
fn offscreen_takes_a_hidden_tab_the_command_opened_out_of_the_window_without_closing_its_page() {
    let r = running();
    let window = r.main_window();
    let shown = r.open(&window, "https://shown.example");
    let hidden = open_background(&r, &window, "https://hidden.example");
    let page = r
        .app
        .engine_tab(&hidden)
        .expect("the hidden tab has a page");
    let closed_before = r.app.store().snapshot().closed.tabs.len();
    r.engine.set_service_handler("ac_cli_owns_tab", |_, _| {
        Ok(json!({ "owned": true, "shown": false }))
    });
    let hidden_id = hidden.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": hidden_id })));
    assert_eq!(reply["result"], json!({ "ok": true }), "{reply}");
    let state = r.app.store().snapshot();
    assert!(state.tab(hidden.as_str()).is_none());
    assert!(
        state
            .window(window.as_str())
            .is_some_and(|w| !w.tab_ids.contains(&hidden))
    );
    assert_eq!(
        state.closed.tabs.len(),
        closed_before,
        "no recently-closed entry"
    );
    assert_eq!(
        state.active_tab(window.as_str()).map(|t| t.id.clone()),
        Some(shown)
    );
    assert!(
        r.app.engine_tab(&hidden).is_none(),
        "the app let go of the page"
    );
    assert!(
        r.engine.live_tabs().contains(&page),
        "the page stays open off-screen"
    );
    assert_eq!(closes_of(&r.engine, page), 0);
    let marked: Vec<_> = r
        .engine
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Window(w, ardia_engine::WindowCommand::SetInternal { on: true }) => Some(w),
            MockCall::Window(w, ardia_engine::WindowCommand::SetAutomation { on: true }) => Some(w),
            _ => None,
        })
        .collect();
    assert_eq!(
        marked.len(),
        2,
        "the off-screen window is internal and for automation"
    );
    assert_eq!(marked[0], marked[1]);
}

#[test]
fn offscreen_refuses_like_the_old_app() {
    let r = running();
    let window = r.main_window();
    let shown = r.open(&window, "https://shown.example");
    let hidden = open_background(&r, &window, "https://hidden.example");
    let owned = std::sync::Arc::new(std::sync::Mutex::new(
        json!({ "owned": true, "shown": false }),
    ));
    let answer = owned.clone();
    r.engine
        .set_service_handler("ac_cli_owns_tab", move |_, _| {
            Ok(answer.lock().unwrap().clone())
        });
    let (shown_id, hidden_id) = (shown.to_string(), hidden.to_string());
    let replies = r.talk(move |c| {
        let mut out = vec![c.call("offscreen", json!({ "tab": shown_id }))];
        *owned.lock().unwrap() = json!({ "owned": false, "shown": false });
        out.push(c.call("offscreen", json!({ "tab": hidden_id })));
        *owned.lock().unwrap() = json!({ "owned": true, "shown": true });
        out.push(c.call("offscreen", json!({ "tab": hidden_id })));
        out.push(c.call("offscreen", json!({ "tab": "tab-nope" })));
        out.push(c.call("offscreen", json!({ "tab": hidden_id, "window": "w" })));
        out
    });
    assert_eq!(
        error(&replies[0]),
        (
            "refused".into(),
            "That tab is shown in a window, so it can't go off-screen.".into()
        )
    );
    assert_eq!(
        error(&replies[1]),
        (
            "refused".into(),
            "The ardia command didn't open that tab.".into()
        )
    );
    assert_eq!(
        error(&replies[2]),
        (
            "refused".into(),
            "That tab has been shown in a window, so it can't go off-screen.".into()
        )
    );
    assert_eq!(
        error(&replies[3]),
        (
            "no_window".into(),
            "There's no such tab the ardia command can use.".into()
        )
    );
    assert_eq!(
        error(&replies[4]),
        (
            "bad_request".into(),
            "offscreen: This method takes no window (it takes tab).".into()
        )
    );
    assert!(r.app.store().snapshot().tab(hidden.as_str()).is_some());
}

fn control_status(r: &Running, connections: u64) {
    r.engine.emit(EngineEvent::Service(ServiceEvent {
        topic: "cliControl".into(),
        profile: None,
        off_the_record: false,
        payload: json!({ "state": "on", "connections": connections }),
    }));
    pump(&r.app);
}

fn wait_pumping(r: &Running, done: impl Fn() -> bool, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        pump(&r.app);
        r.app.poll_parked();
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    done()
}

#[test]
fn off_screen_tabs_close_5_s_after_the_last_devtools_connection_unless_one_comes_back() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let hidden = open_background(&r, &window, "https://hidden.example");
    let page = r.app.engine_tab(&hidden).expect("a page");
    r.engine.set_service_handler("ac_cli_owns_tab", |_, _| {
        Ok(json!({ "owned": true, "shown": false }))
    });
    let live = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let status = live.clone();
    r.engine.set_service_handler("ac_cli_control", move |_, _| {
        Ok(json!({ "state": "on", "connections": status.load(std::sync::atomic::Ordering::SeqCst) }))
    });
    let hidden_id = hidden.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": hidden_id })));
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    control_status(&r, 1);
    control_status(&r, 0);
    live.store(1, std::sync::atomic::Ordering::SeqCst);
    r.idle_tick(CLOSE_AFTER);
    assert_eq!(
        closes_of(&r.engine, page),
        0,
        "a connection the engine still counts keeps the off-screen tab"
    );
    live.store(0, std::sync::atomic::Ordering::SeqCst);
    control_status(&r, 1);
    control_status(&r, 0);
    r.idle_tick(CLOSE_AFTER - Duration::from_millis(100));
    assert_eq!(closes_of(&r.engine, page), 0, "nothing closes before 5 s");
    r.idle_tick(Duration::from_millis(100));
    assert!(
        closes_of(&r.engine, page) > 0,
        "with no connection left, the off-screen tab closes"
    );
}

#[test]
fn a_cleanup_armed_before_a_reconnect_never_cancels_the_one_armed_after_it() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let hidden = open_background(&r, &window, "https://hidden.example");
    let page = r.app.engine_tab(&hidden).expect("a page");
    r.engine.set_service_handler("ac_cli_owns_tab", |_, _| {
        Ok(json!({ "owned": true, "shown": false }))
    });
    r.engine.set_service_handler("ac_cli_control", |_, _| {
        Ok(json!({ "state": "on", "connections": 0 }))
    });
    let hidden_id = hidden.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": hidden_id })));
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    control_status(&r, 1);
    control_status(&r, 0);
    r.idle_tick(Duration::from_millis(2_500));
    assert_eq!(closes_of(&r.engine, page), 0);
    control_status(&r, 1);
    control_status(&r, 0);
    r.idle_tick(Duration::from_millis(3_500));
    assert_eq!(
        closes_of(&r.engine, page),
        0,
        "the first deadline, set before the reconnect, closes nothing"
    );
    r.idle_tick(Duration::from_millis(1_500));
    assert!(
        closes_of(&r.engine, page) > 0,
        "the cleanup after the reconnect still closes the off-screen tab 5 s after it"
    );
}

fn queue_control_status(r: &Running, connections: u64) {
    r.engine.emit(EngineEvent::Service(ServiceEvent {
        topic: "cliControl".into(),
        profile: None,
        off_the_record: false,
        payload: json!({ "state": "on", "connections": connections }),
    }));
}

#[test]
fn an_old_timer_firing_before_a_queued_reconnect_is_drained_waits_out_5_s_of_idle() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let hidden = open_background(&r, &window, "https://hidden.example");
    let page = r.app.engine_tab(&hidden).expect("a page");
    r.engine.set_service_handler("ac_cli_owns_tab", |_, _| {
        Ok(json!({ "owned": true, "shown": false }))
    });
    r.engine.set_service_handler("ac_cli_control", |_, _| {
        Ok(json!({ "state": "on", "connections": 0 }))
    });
    let hidden_id = hidden.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": hidden_id })));
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    control_status(&r, 1);
    control_status(&r, 0);
    r.idle_tick(Duration::from_millis(3_000));
    assert_eq!(closes_of(&r.engine, page), 0);
    queue_control_status(&r, 1);
    queue_control_status(&r, 0);
    let past_the_old_deadline = r.advance(Duration::from_millis(2_800));
    r.app.tick_hidden_windows_at(past_the_old_deadline);
    r.app.poll_parked();
    assert_eq!(
        closes_of(&r.engine, page),
        0,
        "the deadline set before the reconnect closes nothing while the reconnect is still queued"
    );
    pump(&r.app);
    r.idle_tick(Duration::from_millis(1_900));
    assert_eq!(
        closes_of(&r.engine, page),
        0,
        "nothing closes before 5 s of continuous idle"
    );
    r.idle_tick(Duration::from_millis(300));
    assert!(
        closes_of(&r.engine, page) > 0,
        "the off-screen tab still closes once the connection count has stayed at zero for 5 s"
    );
}

fn owns_from_shown_slots(r: &Running) {
    let engine = r.engine.clone();
    r.engine
        .set_service_handler("ac_cli_owns_tab", move |_, args| {
            let chrome = args.get("tab").and_then(Value::as_i64);
            let shown = engine.calls().into_iter().any(|call| match call {
                MockCall::Tab(tab, ardia_engine::TabCommand::NoteInShownSlot) => {
                    engine.tab_info(tab).ok().map(|info| i64::from(info.tab_id)) == chrome
                }
                _ => false,
            });
            Ok(json!({ "owned": true, "shown": shown }))
        });
}

fn offscreen_window_of(r: &Running) -> Option<ardia_engine::EngineWindowId> {
    hidden_windows_made(r).into_iter().next()
}

fn hidden_windows_made(r: &Running) -> Vec<ardia_engine::EngineWindowId> {
    r.engine
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            MockCall::Window(w, ardia_engine::WindowCommand::SetInternal { on: true }) => Some(w),
            _ => None,
        })
        .collect()
}

fn hidden(r: &Running, window: ardia_engine::EngineWindowId) -> Option<HiddenState> {
    r.app.hidden_state(window)
}

fn page_open(r: &Running, page: ardia_engine::EngineTabId) -> bool {
    r.engine.tab_info(page).is_ok_and(|info| !info.closed)
}

fn moved_off_screen(r: &Running, url: &str) -> (TabId, ardia_engine::EngineTabId) {
    let window = r.main_window();
    let hidden = open_background(r, &window, url);
    let page = r.app.engine_tab(&hidden).expect("a page");
    let hidden_id = hidden.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": hidden_id })));
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    (hidden, page)
}

fn hold_second_ownership_check(r: &Running, page: ardia_engine::EngineTabId) {
    let chrome = r.engine.tab_info(page).expect("info").tab_id;
    let seen = std::sync::atomic::AtomicUsize::new(0);
    r.engine.gate().hold(move |kind| {
        let ardia_engine::mock_gate::HeldKind::Service { name, args, .. } = kind else {
            return false;
        };
        name == "ac_cli_owns_tab"
            && args["tab"].as_i64() == Some(i64::from(chrome))
            && seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1
    });
}

fn asking(path: std::path::PathBuf, tab: String) -> std::thread::JoinHandle<Value> {
    std::thread::spawn(move || {
        let stream = UnixStream::connect(&path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut client = Client {
            writer: stream.try_clone().unwrap(),
            reader: BufReader::new(stream),
            id: 0,
            events: Vec::new(),
        };
        client.call("offscreen", json!({ "tab": tab }))
    })
}

struct Staying {
    replies: std::sync::mpsc::Receiver<Value>,
    leave: std::sync::mpsc::Sender<()>,
    client: std::thread::JoinHandle<()>,
}

fn asking_and_staying(path: std::path::PathBuf, tab: String) -> Staying {
    calling_and_staying(path, "offscreen", json!({ "tab": tab }))
}

fn calling_and_staying(path: std::path::PathBuf, method: &'static str, params: Value) -> Staying {
    staying(path, move |client| client.call(method, params))
}

fn queued_and_staying(r: &Running, method: &'static str, params: Value) -> Staying {
    let (connected, on_connect) = std::sync::mpsc::channel();
    let (go, on_go) = std::sync::mpsc::channel::<()>();
    let staying = staying(r.path.clone(), move |client| {
        let _ = client.call("profile", json!({}));
        let _ = connected.send(());
        let _ = on_go.recv_timeout(Duration::from_secs(20));
        client.call(method, params)
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while on_connect.try_recv().is_err() {
        assert!(Instant::now() < deadline, "the client never connected");
        pump(&r.app);
        std::thread::sleep(Duration::from_millis(2));
    }
    pump(&r.app);
    let before = r.app.queued_jobs();
    go.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while r.app.queued_jobs() <= before {
        assert!(
            Instant::now() < deadline,
            "the request never reached the queue"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    staying
}

fn staying(
    path: std::path::PathBuf,
    script: impl FnOnce(&mut Client) -> Value + Send + 'static,
) -> Staying {
    let (reply, replies) = std::sync::mpsc::channel();
    let (leave, stay) = std::sync::mpsc::channel::<()>();
    let client = std::thread::spawn(move || {
        let stream = UnixStream::connect(&path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut client = Client {
            writer: stream.try_clone().unwrap(),
            reader: BufReader::new(stream),
            id: 0,
            events: Vec::new(),
        };
        let _ = reply.send(script(&mut client));
        let _ = stay.recv_timeout(Duration::from_secs(30));
    });
    Staying {
        replies,
        leave,
        client,
    }
}

impl Staying {
    fn reply_while_pumping(&self, r: &Running) -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            pump(&r.app);
            r.app.poll_parked();
            if let Ok(reply) = self.replies.try_recv() {
                return reply;
            }
            assert!(Instant::now() < deadline, "no reply");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn leave(self) {
        let _ = self.leave.send(());
        self.client.join().unwrap();
    }
}

fn flood_past_overflow(engine: &MockBrowserEngine, tab: ardia_engine::EngineTabId) {
    for _ in 0..160 {
        engine.emit(EngineEvent::Unresponsive { tab });
    }
}

#[test]
fn a_tab_that_cannot_be_adopted_leaves_no_empty_hidden_window() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let hidden_tab = open_background(&r, &window, "https://hidden.example");
    let page = r.app.engine_tab(&hidden_tab).expect("a page");
    owns_from_shown_slots(&r);
    r.engine
        .force_adoption(page, Some(ardia_engine::Adoption::Refused));
    let hidden_id = hidden_tab.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": hidden_id })));
    pump(&r.app);
    assert_eq!(
        error(&reply),
        (
            "refused".into(),
            "Ardia couldn't take that tab off-screen.".into()
        ),
        "{reply}"
    );
    let made = offscreen_window_of(&r).expect("an off-screen window was made");
    assert_eq!(
        hidden(&r, made),
        None,
        "the window made for a tab it couldn't take closed and its WindowClosed ended it"
    );
    assert!(page_open(&r, page), "the tab itself stays where it was");
}

#[test]
fn a_refused_request_never_closes_the_hidden_window_another_request_is_moving_into() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let waiting = open_background(&r, &window, "https://waiting.example");
    let refused = open_background(&r, &window, "https://refused.example");
    let waiting_page = r.app.engine_tab(&waiting).expect("a page");
    let refused_page = r.app.engine_tab(&refused).expect("a page");
    owns_from_shown_slots(&r);
    r.engine
        .force_adoption(refused_page, Some(ardia_engine::Adoption::Refused));
    hold_second_ownership_check(&r, waiting_page);
    let first = asking(r.path.clone(), waiting.to_string());
    assert!(wait_pumping(
        &r,
        || !r.engine.gate().held().is_empty(),
        Duration::from_secs(10)
    ));
    let second = asking(r.path.clone(), refused.to_string());
    assert!(wait_pumping(
        &r,
        || second.is_finished(),
        Duration::from_secs(10)
    ));
    let turned_down = second.join().unwrap();
    assert_eq!(
        error(&turned_down),
        (
            "refused".into(),
            "Ardia couldn't take that tab off-screen.".into()
        ),
        "{turned_down}"
    );
    r.engine.gate().stop_holding();
    r.engine.gate().release_all();
    assert!(wait_pumping(
        &r,
        || first.is_finished(),
        Duration::from_secs(10)
    ));
    let moved = first.join().unwrap();
    assert_eq!(moved["result"]["ok"], true, "{moved}");
    let offscreen = offscreen_window_of(&r).expect("the hidden window");
    assert_eq!(
        hidden(&r, offscreen),
        Some(HiddenState::Idle),
        "the window the first request moved its tab into stays"
    );
    assert!(page_open(&r, waiting_page));
}

#[test]
fn an_off_screen_tab_whose_close_is_held_back_is_asked_again_until_it_closes() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.hold_closes(page, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert_eq!(closes_of(&r.engine, page), 1);
    for asked in 2..=6 {
        r.app.tick_hidden_windows_at(r.later());
        pump(&r.app);
        assert_eq!(closes_of(&r.engine, page), asked, "there is no last try");
    }
    assert_eq!(hidden(&r, offscreen), Some(HiddenState::Closing));
    r.engine.hold_closes(page, false);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert!(!page_open(&r, page));
    assert_eq!(
        hidden(&r, offscreen),
        None,
        "once its tab is gone, the empty window closes and its WindowClosed ends it"
    );
}

#[test]
fn a_hidden_window_whose_close_is_held_back_is_asked_again_until_it_closes() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.hold_window_closes(offscreen, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert!(!page_open(&r, page), "the tab closed");
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(
        hidden(&r, offscreen),
        Some(HiddenState::Closing),
        "a close request isn't a close"
    );
    r.engine.hold_window_closes(offscreen, false);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(hidden(&r, offscreen), None, "asked again, it closed");
}

#[test]
fn a_reconnect_while_a_window_is_closing_defers_its_closes_until_devtools_leaves_and_never_reuses_it()
 {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_first, page) = moved_off_screen(&r, "https://first.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.hold_closes(page, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert_eq!(closes_of(&r.engine, page), 1);
    control_status(&r, 1);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    control_status(&r, 2);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(
        closes_of(&r.engine, page),
        1,
        "nothing is closed under a DevTools client that came back, however its count changes"
    );
    let (_next, next_page) = moved_off_screen(&r, "https://next.example");
    let made = hidden_windows_made(&r);
    assert_eq!(
        made.len(),
        2,
        "a closing window isn't handed to a new request"
    );
    assert!(page_open(&r, next_page));
    control_status(&r, 0);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(
        closes_of(&r.engine, page),
        2,
        "once DevTools leaves, the closing window is asked again"
    );
    r.engine.hold_closes(page, false);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert!(!page_open(&r, page));
    assert_eq!(
        hidden(&r, offscreen),
        None,
        "the first window still finishes closing"
    );
}

#[test]
fn a_request_still_queued_when_the_socket_gives_up_moves_nothing() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let waiting = open_background(&r, &window, "https://waiting.example");
    owns_from_shown_slots(&r);
    let staying = queued_and_staying(&r, "offscreen", json!({ "tab": waiting.to_string() }));
    r.advance(Duration::from_secs(60));
    let reply = staying.reply_while_pumping(&r);
    assert_eq!(
        error(&reply),
        (
            "failed".into(),
            ardia_app::control_protocol::NO_ANSWER_IN_TIME.into()
        ),
        "{reply}"
    );
    assert!(
        hidden_windows_made(&r).is_empty(),
        "the request that waited in the queue past its deadline never ran, though its connection is still open"
    );
    assert!(
        r.app.engine_tab(&waiting).is_some(),
        "the tab stays where it was"
    );
    staying.leave();
}

#[test]
fn a_request_outside_the_method_table_still_queued_when_the_socket_gives_up_never_reaches_the_engine()
 {
    let r = running();
    let staying = queued_and_staying(&r, ardia_app::control_methods::DEVTOOLS_ENDPOINT, json!({}));
    r.advance(Duration::from_secs(60));
    let reply = staying.reply_while_pumping(&r);
    assert_eq!(error(&reply).0, "failed", "{reply}");
    let asked = r
        .engine
        .calls()
        .into_iter()
        .filter(|call| matches!(call, MockCall::Service { name, .. } if name == ardia_app::control_methods::DEVTOOLS_ENDPOINT_CALL))
        .count();
    assert_eq!(
        asked, 0,
        "the queued request ran under its expired ticket and was refused, though its connection is still open"
    );
    staying.leave();
}

#[test]
fn a_request_that_runs_out_of_time_moves_nothing_even_when_its_reply_comes_late() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let waiting = open_background(&r, &window, "https://waiting.example");
    let waiting_page = r.app.engine_tab(&waiting).expect("a page");
    owns_from_shown_slots(&r);
    hold_second_ownership_check(&r, waiting_page);
    let staying = asking_and_staying(r.path.clone(), waiting.to_string());
    assert!(wait_pumping(
        &r,
        || !r.engine.gate().held().is_empty(),
        Duration::from_secs(10)
    ));
    r.advance(Duration::from_secs(60));
    r.engine.gate().stop_holding();
    r.engine.gate().release_all();
    let reply = staying.reply_while_pumping(&r);
    assert!(reply.get("error").is_some(), "{reply}");
    pump(&r.app);
    let made = hidden_windows_made(&r);
    assert_eq!(made.len(), 1);
    assert!(
        r.app.engine_tab(&waiting).is_some(),
        "a reply after the deadline moves nothing, though the connection is still open"
    );
    assert!(page_open(&r, waiting_page));
    assert_eq!(
        hidden(&r, made[0]),
        None,
        "the window made for the request that ran out of time closed"
    );
    staying.leave();
}

#[test]
fn a_profile_delete_confirmed_after_its_deadline_deletes_nothing() {
    let r = running();
    let work = r
        .app
        .dispatch_action(Action::CreateProfile {
            name: "Work".into(),
            color: None,
            icon: None,
        })
        .unwrap()
        .profile
        .expect("a profile");
    pump(&r.app);
    r.app.hold_confirmations();
    let staying = calling_and_staying(
        r.path.clone(),
        "profiles.delete",
        json!({ "profile": work.to_string() }),
    );
    assert!(wait_pumping(
        &r,
        || r.app.held_confirmations() == 1,
        Duration::from_secs(10)
    ));
    r.advance(Duration::from_secs(600));
    r.app.answer_held_confirmations(true);
    let reply = staying.reply_while_pumping(&r);
    assert_eq!(
        error(&reply),
        (
            "failed".into(),
            ardia_app::control_protocol::NO_ANSWER_IN_TIME.into()
        ),
        "{reply}"
    );
    assert!(
        r.app.store().snapshot().profiles.contains_key(&work),
        "a yes that comes after the socket gave up deletes nothing"
    );
    staying.leave();
}

#[test]
fn a_devtools_send_that_finishes_after_its_deadline_still_answers_its_result() {
    let r = running();
    let window = r.main_window();
    let tab = r.open(&window, "https://inspect.example");
    r.engine
        .set_service_handler("ac_cli_devtools_open", |_, _| {
            Ok(json!({ "session": 31, "targetId": "TARGET" }))
        });
    r.engine
        .set_service_handler("ac_cli_devtools_send", |_, args| {
            Ok(json!({ "result": { "echo": args["method"] } }))
        });
    r.engine.gate().hold(|kind| {
        matches!(kind, ardia_engine::mock_gate::HeldKind::Service { name, .. } if name == "ac_cli_devtools_send")
    });
    let tab_id = tab.to_string();
    let staying = staying(r.path.clone(), move |client| {
        let attached = client.call("devtools.attach", json!({ "tab": tab_id }));
        assert_eq!(attached["result"]["session"], 31, "{attached}");
        client.call(
            "devtools.send",
            json!({ "session": 31, "method": "Runtime.evaluate", "params": { "expression": "1" } }),
        )
    });
    assert!(wait_pumping(
        &r,
        || !r.engine.gate().held().is_empty(),
        Duration::from_secs(10)
    ));
    r.advance(Duration::from_secs(600));
    r.engine.gate().stop_holding();
    r.engine.gate().release_all();
    let reply = staying.reply_while_pumping(&r);
    assert_eq!(
        reply["result"]["result"]["echo"], "Runtime.evaluate",
        "a command that already ran answers what it did: {reply}"
    );
    staying.leave();
}

#[test]
fn a_tab_leaving_another_window_stays_in_its_hidden_window() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.emit(EngineEvent::TabRemoved {
        window: ardia_engine::EngineWindowId::from_raw(9_999).expect("an id"),
        tab: page,
    });
    pump(&r.app);
    r.engine.hold_closes(page, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert_eq!(
        closes_of(&r.engine, page),
        1,
        "the hidden window still knows its tab and asks it to close"
    );
    assert_eq!(hidden(&r, offscreen), Some(HiddenState::Closing));
}

#[test]
fn a_hidden_window_whose_last_tab_closes_on_its_own_closes_while_devtools_stays_connected() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    assert_eq!(hidden(&r, offscreen), Some(HiddenState::Idle));
    r.engine
        .tab_command(page, ardia_engine::TabCommand::CloseNow)
        .expect("the page closes");
    pump(&r.app);
    assert!(!page_open(&r, page), "the tab closed");
    assert_eq!(
        hidden(&r, offscreen),
        None,
        "an idle window left empty closes, so it never holds its profile"
    );
}

#[test]
fn a_cleanup_that_skips_a_reserved_window_closes_it_when_the_request_ends() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let waiting = open_background(&r, &window, "https://waiting.example");
    let waiting_page = r.app.engine_tab(&waiting).expect("a page");
    owns_from_shown_slots(&r);
    hold_second_ownership_check(&r, waiting_page);
    let client = asking(r.path.clone(), waiting.to_string());
    assert!(wait_pumping(
        &r,
        || !r.engine.gate().held().is_empty(),
        Duration::from_secs(10)
    ));
    let offscreen = offscreen_window_of(&r).expect("the reserved window");
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert_eq!(
        hidden(&r, offscreen),
        Some(HiddenState::Reserved(1)),
        "cleanup leaves a reserved window alone"
    );
    r.engine.gate().stop_holding();
    r.engine.gate().release_all();
    assert!(wait_pumping(
        &r,
        || client.is_finished(),
        Duration::from_secs(10)
    ));
    let reply = client.join().unwrap();
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    pump(&r.app);
    assert!(
        !page_open(&r, waiting_page),
        "the cleanup the reservation held back runs when it ends"
    );
    assert_eq!(hidden(&r, offscreen), None);
}

#[test]
fn a_hidden_window_whose_close_event_was_lost_is_settled_from_the_engine_after_an_overflow() {
    let engine = MockBrowserEngine::with_bus(ardia_engine::EventBus::with_capacity(32));
    engine.run_with_args(&[]).expect("the mock starts");
    let r = running_with_engine(engine);
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.hold_window_closes(offscreen, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert!(!page_open(&r, page));
    assert_eq!(hidden(&r, offscreen), Some(HiddenState::Closing));
    r.engine.hold_window_closes(offscreen, false);
    r.app.tick_hidden_windows_at(r.later());
    flood_past_overflow(&r.engine, page);
    pump(&r.app);
    assert_eq!(
        hidden(&r, offscreen),
        None,
        "the engine says the window is gone, so the lost WindowClosed doesn't keep it"
    );
}

#[test]
fn a_quit_pauses_hidden_window_closes_and_a_cancelled_quit_resumes_them() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.hold_closes(page, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert_eq!(closes_of(&r.engine, page), 1);
    r.engine.emit(EngineEvent::WillShutDown);
    pump(&r.app);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(
        closes_of(&r.engine, page),
        1,
        "nothing is asked while quitting"
    );
    r.engine.emit(EngineEvent::QuitCancelled);
    pump(&r.app);
    assert_eq!(
        closes_of(&r.engine, page),
        2,
        "a cancelled quit asks again at once"
    );
    r.engine.hold_closes(page, false);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(hidden(&r, offscreen), None);
}

#[test]
fn a_quit_begun_and_cancelled_within_one_pump_still_resumes_the_closes() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.hold_closes(page, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert_eq!(closes_of(&r.engine, page), 1);
    r.engine.emit(EngineEvent::WillShutDown);
    r.engine.emit(EngineEvent::QuitCancelled);
    pump(&r.app);
    assert!(
        !r.app.is_shutting_down(),
        "replaying the quit after its cancellation doesn't quit again"
    );
    assert_eq!(closes_of(&r.engine, page), 2, "the cancellation asks again");
    r.engine.hold_closes(page, false);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(hidden(&r, offscreen), None);
}

#[test]
fn a_cancelled_quit_lost_in_an_overflow_still_resumes_the_closes() {
    let engine = MockBrowserEngine::with_bus(ardia_engine::EventBus::with_capacity(32));
    engine.run_with_args(&[]).expect("the mock starts");
    let r = running_with_engine(engine);
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.hold_closes(page, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert_eq!(closes_of(&r.engine, page), 1);
    r.engine.emit(EngineEvent::WillShutDown);
    pump(&r.app);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(
        closes_of(&r.engine, page),
        1,
        "nothing is asked while quitting"
    );
    r.engine.emit(EngineEvent::QuitCancelled);
    flood_past_overflow(&r.engine, page);
    pump(&r.app);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert!(
        closes_of(&r.engine, page) >= 2,
        "the owner reads the shutdown state itself, so a lost cancellation can't strand it"
    );
    r.engine.hold_closes(page, false);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(hidden(&r, offscreen), None);
}

#[test]
fn a_tab_whose_removal_was_lost_while_listing_failed_is_settled_once_the_listing_recovers() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.fail_tab_listing(offscreen, true);
    r.engine.remove_tab_losing_its_events(page);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(
        hidden(&r, offscreen),
        Some(HiddenState::Closing),
        "a stale tab id and a failed listing leave it closing, never gone"
    );
    r.engine.fail_tab_listing(offscreen, false);
    r.app.tick_hidden_windows_at(r.later());
    pump(&r.app);
    assert_eq!(
        hidden(&r, offscreen),
        None,
        "the next retry lists the window empty, closes it and sees it gone"
    );
}

#[test]
fn a_hidden_window_whose_profile_cannot_be_listed_is_still_closed_through_its_events() {
    let r = running();
    r.open(&r.main_window(), "https://shown.example");
    owns_from_shown_slots(&r);
    let (_hidden, page) = moved_off_screen(&r, "https://hidden.example");
    let offscreen = offscreen_window_of(&r).expect("an off-screen window");
    r.engine.fail_tab_listing(offscreen, true);
    r.app.begin_offscreen_cleanup();
    pump(&r.app);
    assert!(
        !page_open(&r, page),
        "the tab Ardia moved there is closed although the engine can't list it"
    );
    assert_eq!(hidden(&r, offscreen), None);
}

#[test]
fn a_tab_the_user_has_seen_is_refused_off_screen_after_they_switch_away() {
    let r = running();
    let window = r.main_window();
    let seen = r.open(&window, "https://seen.example");
    r.open(&window, "https://now.example");
    assert_ne!(
        r.app
            .store()
            .snapshot()
            .active_tab(window.as_str())
            .map(|t| t.id.clone()),
        Some(seen.clone())
    );
    owns_from_shown_slots(&r);
    let seen_id = seen.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": seen_id })));
    assert_eq!(
        error(&reply),
        (
            "refused".into(),
            "That tab has been shown in a window, so it can't go off-screen.".into()
        ),
        "{reply}"
    );
    assert!(r.app.store().snapshot().tab(seen.as_str()).is_some());
}

#[test]
fn a_declined_quit_leaves_the_off_screen_window_and_its_tabs_alone() {
    let r = running();
    let window = r.main_window();
    r.open(&window, "https://shown.example");
    let hidden = open_background(&r, &window, "https://hidden.example");
    let page = r.app.engine_tab(&hidden).expect("a page");
    owns_from_shown_slots(&r);
    let hidden_id = hidden.to_string();
    let reply = r.talk(move |c| c.call("offscreen", json!({ "tab": hidden_id })));
    assert_eq!(reply["result"]["ok"], true, "{reply}");
    let offscreen = r
        .engine
        .calls()
        .into_iter()
        .find_map(|call| match call {
            MockCall::Window(w, ardia_engine::WindowCommand::SetInternal { on: true }) => Some(w),
            _ => None,
        })
        .expect("an off-screen window");
    r.engine
        .emit(EngineEvent::WindowCloseCancelled { window: offscreen });
    pump(&r.app);
    assert_eq!(
        closes_of(&r.engine, page),
        0,
        "the off-screen page stays open"
    );
    let window_closed = r.engine.calls().into_iter().any(|call| {
        matches!(call, MockCall::Window(w, ardia_engine::WindowCommand::Close) if w == offscreen)
    });
    assert!(!window_closed, "the off-screen window stays");
}
