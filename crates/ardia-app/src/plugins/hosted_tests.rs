use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ardia_engine::{BrowserEngine, MockBrowserEngine};
use ardia_state::actions::{Action, NewTab};
use ardia_state::ids::IdGen;
use ardia_state::persistence::session::{LoadOptions, SessionData};
use ardia_state::{BrowserState, WindowId};
use ardia_ui::plugins::model::{ConsentOwner, PluginHost};
use serde_json::{Value, json};

use crate::control_scope::ControlScope;
use crate::coordinator::{AppCoordinator, CoordinatorConfig};

const GATE: &str = r#"{"manifest":2,"name":"gate","title":"Gate","sidecar":{"run":["/bin/sh","helper.sh"]},
"permissions":{"tabs":"read"},
"contributes":{"hooks":["tab.opening","tab.opened"],
 "tools":[{"name":"echo","title":"Echo"}]}}"#;

const GATE_HELPER: &str = r#"echo '{"id":1,"method":"subscribe","params":{"events":["tab.opened"]}}' >&3
echo '{"id":2,"method":"subscribe","params":{"events":["tab.closed"]}}' >&3
while read -r line <&3; do
  echo "$line" >> "$HOME/got.txt"
  case "$line" in
    *'"call":"'*)
      rest=${line#*\"call\":\"}
      call=${rest%%\"*}
      case "$line" in
        *'"tool":"echo"'*) answer='{"echoed":true}' ;;
        *blocked-by-gate*) answer='{"cancel":true}' ;;
        *rewrite-by-gate*) answer='{"url":"https://rewritten.test/"}' ;;
        *) answer='null' ;;
      esac
      echo "{\"id\":\"r$call\",\"method\":\"result\",\"params\":{\"call\":\"$call\",\"result\":$answer}}" >&3
      ;;
  esac
done
"#;

struct Hosted {
    app: Arc<AppCoordinator>,
    data: PathBuf,
}

impl Hosted {
    fn new(name: &str, plugins: &[(&str, &str, &str)]) -> Self {
        let data = std::env::temp_dir().join(format!(
            "w104-{name}-{}-{}",
            std::process::id(),
            ardia_state::store::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&data);
        std::fs::create_dir_all(data.join("config/plugins")).expect("plugins folder");
        for (plugin, manifest, helper) in plugins {
            let folder = data.join("config/plugins").join(plugin);
            std::fs::create_dir_all(&folder).expect("plugin folder");
            std::fs::write(folder.join("plugin.json"), manifest).expect("manifest");
            std::fs::write(folder.join("helper.sh"), helper).expect("helper");
        }
        let data = std::fs::canonicalize(&data).expect("real data dir");
        let store = Arc::new(ardia_state::BrowserStore::in_memory(
            BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            IdGen::with_launch("w104"),
        ));
        let engine: Arc<dyn BrowserEngine> = Arc::new(MockBrowserEngine::started());
        let app = AppCoordinator::new(
            store,
            engine,
            CoordinatorConfig {
                data_dir: Some(data.clone()),
                scratch: true,
                ..CoordinatorConfig::default()
            },
        );
        app.set_waker(|| {});
        app.start();
        app.start_plugins(&data, true);
        let hosted = Hosted { app, data };
        hosted.pump();
        for (plugin, _, _) in plugins {
            hosted.approve(plugin);
        }
        hosted
    }

    fn service(&self) -> Arc<super::PluginService> {
        self.app.plugin_service().expect("plugins started")
    }

    fn approve(&self, plugin: &str) {
        let service = self.service();
        assert!(service.request_consent(plugin, ConsentOwner::Settings));
        let request = PluginHost::consent(service.as_ref()).expect("asked");
        assert!(service.answer_consent(ConsentOwner::Settings, request.id, true));
    }

    fn pump(&self) {
        for _ in 0..12 {
            if self.app.pump().rounds == 0 && self.app.poll_parked() == 0 {
                break;
            }
        }
    }

    fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        self.until_within(Duration::from_secs(15), what, done)
    }

    fn until_watched(&self, what: &str, done: impl Fn(&Self) -> bool) {
        self.until_within(crate::folder_watch::EVENT_CEILING, what, done)
    }

    fn until_within(&self, ceiling: Duration, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + ceiling;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn got(&self, plugin: &str) -> String {
        std::fs::read_to_string(
            self.data
                .join("PluginData")
                .join(plugin)
                .join("home/got.txt"),
        )
        .unwrap_or_default()
    }

    fn window(&self) -> WindowId {
        self.app.store().snapshot().window_order[0].clone()
    }

    fn urls(&self) -> Vec<String> {
        self.app
            .store()
            .snapshot()
            .tabs
            .values()
            .map(|t| t.url.clone())
            .collect()
    }

    fn open(&self, url: &str) {
        self.app
            .dispatch_action(Action::NewTab {
                window: self.window(),
                tab: NewTab {
                    url: Some(url.to_owned()),
                    ..NewTab::default()
                },
            })
            .expect("opened");
        self.pump();
    }

    fn socket(&self, method: &str, params: Value) -> Value {
        let weak = self.app.weak();
        let line = json!({ "id": 1, "method": method, "params": params }).to_string();
        let call =
            std::thread::spawn(move || crate::ipc::socket::answer_line(line.as_bytes(), &weak));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !call.is_finished() {
            assert!(Instant::now() < deadline, "{method} never answered");
            self.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        call.join().expect("answered")
    }
}

impl Drop for Hosted {
    fn drop(&mut self) {
        if let Some(service) = self.app.plugin_service() {
            service.stop_all();
        }
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

#[test]
fn a_plugins_decide_hook_blocks_and_rewrites_a_tab_it_is_asked_about() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("decide", &[("gate", GATE, GATE_HELPER)]);
    hosted.until("the gate to decide", |h| {
        !h.service().plugins_deciding("tab.opening").is_empty()
    });
    let before = hosted.urls().len();
    hosted.open("https://blocked-by-gate.test/page?secret=1");
    hosted.until("the blocked tab to close", |h| {
        h.got("gate").contains("blocked-by-gate") && h.urls().len() == before
    });
    assert!(
        !hosted.urls().iter().any(|u| u.contains("blocked-by-gate")),
        "a tab the plugin cancelled never opens: {:?}",
        hosted.urls()
    );
    let asked = hosted.got("gate");
    assert!(asked.contains(r#""kind":"decide""#), "{asked}");
    assert!(asked.contains(r#""name":"tab.opening""#), "{asked}");
    assert!(asked.contains(r#""caller":{"kind":"host"}"#), "{asked}");
    assert!(
        asked.contains(r#""url":"https://blocked-by-gate.test/page""#)
            && !asked.contains("secret=1"),
        "a plugin without fullUrls sees the origin and path only: {asked}"
    );
    hosted.open("https://rewrite-by-gate.test/");
    hosted.until("the rewritten tab", |h| {
        h.urls()
            .iter()
            .any(|u| u.starts_with("https://rewritten.test"))
    });
    hosted.open("https://allowed.test/");
    hosted.until("the allowed tab", |h| {
        h.urls()
            .iter()
            .any(|u| u.starts_with("https://allowed.test"))
    });
}

#[test]
fn a_plugin_hears_the_events_its_hooks_list_and_is_refused_the_rest() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("events", &[("gate", GATE, GATE_HELPER)]);
    hosted.until("both subscriptions answered", |h| {
        let got = h.got("gate");
        got.contains(r#""id":1,"#) && got.contains(r#""id":2,"#)
    });
    let got = hosted.got("gate");
    assert!(got.contains(r#"{"id":1,"result":{"ok":true}}"#), "{got}");
    assert!(
        got.contains(r#"This plugin's hooks don't list tab.closed."#),
        "{got}"
    );
    hosted.open("https://heard.test/");
    hosted.until("tab.opened to arrive", |h| {
        h.got("gate").contains(r#""event":"tab.opened""#)
    });
    let heard = hosted.got("gate");
    let line = heard
        .lines()
        .find(|l| l.contains(r#""event":"tab.opened""#))
        .expect("a tab.opened line");
    let event: Value = serde_json::from_str(line).expect("json");
    assert!(event["time"].is_number(), "{line}");
    assert!(!line.contains("tab.closed"), "{line}");
}

#[test]
fn a_plugins_hooks_outlive_program_control_going_off() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("control-off", &[("gate", GATE, GATE_HELPER)]);
    hosted.until("the subscription", |h| h.got("gate").contains(r#""id":1,"#));
    crate::control_events::stop_all();
    hosted.open("https://after-off.test/");
    hosted.until("tab.opened after control stopped", |h| {
        h.got("gate").contains(r#""event":"tab.opened""#)
    });
}

#[test]
fn the_socket_lists_calls_and_turns_plugins_off_and_on() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("socket", &[("gate", GATE, GATE_HELPER)]);
    hosted.until("the gate to run", |h| {
        !h.service().plugins_deciding("tab.opening").is_empty()
    });
    let listed = hosted.socket("plugins", json!({}));
    let gate = &listed["result"][0];
    assert_eq!(gate["name"], "gate", "{listed}");
    assert_eq!(gate["enabled"], true);
    assert_eq!(gate["active"], true);
    assert_eq!(gate["needsReview"], false);
    assert_eq!(gate["process"], "running");
    assert_eq!(gate["contributes"], json!(["process", "hooks", "tools"]));
    assert_eq!(gate["tools"][0]["name"], "echo");
    let called = hosted.socket("plugins.call", json!({ "plugin": "gate", "tool": "echo" }));
    assert_eq!(called["result"], json!({ "echoed": true }), "{called}");
    assert!(hosted.got("gate").contains(r#""caller":{"kind":"cli"}"#));
    let missing = hosted.socket("plugins.call", json!({ "plugin": "gate", "tool": "nope" }));
    assert_eq!(missing["error"]["code"], "bad_request");
    assert_eq!(missing["error"]["message"], "gate has no tool nope.");
    let unknown = hosted.socket("plugins.enable", json!({ "name": "nobody" }));
    assert_eq!(unknown["error"]["message"], "There's no plugin nobody.");
    let off = hosted.socket("plugins.disable", json!({ "name": "gate" }));
    assert_eq!(off["result"], json!({ "ok": true }), "{off}");
    assert_eq!(
        hosted.socket("plugins", json!({}))["result"][0]["active"],
        false
    );
    let asked = hosted.socket("plugins.enable", json!({ "name": "gate" }));
    assert_eq!(asked["result"], json!({ "waiting": true }), "{asked}");
    let sheet = PluginHost::consent(hosted.service().as_ref()).expect("the consent sheet");
    assert_eq!(sheet.name, "gate");
    let busy = hosted.socket("plugins.enable", json!({ "name": "gate" }));
    assert_eq!(busy["error"]["code"], "refused");
    assert_eq!(
        busy["error"]["message"],
        "Ardia is already asking about a plugin. Answer that first, then try again."
    );
    assert!(
        hosted
            .service()
            .answer_consent(ConsentOwner::Settings, sheet.id, false)
    );
    let removed = hosted.socket("plugins.remove", json!({ "name": "gate" }));
    assert_eq!(removed["result"], json!({ "ok": true }), "{removed}");
    assert!(!hosted.data.join("config/plugins/gate").exists());
    assert_eq!(hosted.socket("plugins", json!({}))["result"], json!([]));
    let official = hosted.socket("plugins.official", json!({}));
    assert!(official["result"].is_array(), "{official}");
}

const WORKER: &str = r#"{"manifest":2,"name":"worker","title":"Worker","sidecar":{"run":["/bin/sh","helper.sh"]},
"contributes":{"tools":[{"name":"echo","title":"Echo"}]}}"#;

const ASKER: &str =
    r#"{"manifest":2,"name":"asker","title":"Asker","sidecar":{"run":["/bin/sh","helper.sh"]}}"#;

const ASKER_HELPER: &str = r#"echo '{"id":1,"method":"tools.call","params":{"plugin":"worker","tool":"echo","input":{"n":1}}}' >&3
echo '{"id":2,"method":"tools.call","params":{"plugin":"gate","tool":"echo"}}' >&3
echo '{"id":3,"method":"programs.status"}' >&3
echo '{"id":4,"method":"programs.relink"}' >&3
echo '{"id":5,"method":"tools.call","params":{"tool":"echo"}}' >&3
while read -r line <&3; do
  echo "$line" >> "$HOME/got.txt"
done
"#;

fn reply(got: &str, id: u64) -> Value {
    got.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|l| l["id"] == json!(id))
        .unwrap_or(Value::Null)
}

#[test]
fn a_plugin_calls_another_plugins_tool_only_with_the_permissions_it_holds() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new(
        "tools",
        &[("gate", GATE, GATE_HELPER), ("worker", WORKER, GATE_HELPER)],
    );
    hosted.until("the tool owners to run", |h| {
        let service = h.service();
        ["gate", "worker"].iter().all(|n| {
            matches!(
                service.process_state(n),
                Some(super::service::ProcessState::Running { .. })
            )
        })
    });
    let folder = hosted.data.join("config/plugins/asker");
    std::fs::create_dir_all(&folder).expect("asker folder");
    std::fs::write(folder.join("plugin.json"), ASKER).expect("manifest");
    std::fs::write(folder.join("helper.sh"), ASKER_HELPER).expect("helper");
    hosted.service().rescan();
    hosted.approve("asker");
    hosted.until("every answer", |h| {
        (1..=5).all(|id| !reply(&h.got("asker"), id).is_null())
    });
    let got = hosted.got("asker");
    assert_eq!(reply(&got, 1)["result"], json!({ "echoed": true }), "{got}");
    let worker = hosted.got("worker");
    assert!(
        worker.contains(
            r#""tool":"echo","input":{"n":1},"caller":{"kind":"plugin","plugin":"asker"}"#
        ),
        "{worker}"
    );
    assert_eq!(reply(&got, 2)["error"]["code"], "refused", "{got}");
    assert_eq!(
        reply(&got, 2)["error"]["message"],
        "gate has permissions this plugin doesn't (tabs), so it can't call its tools."
    );
    assert_eq!(
        reply(&got, 3)["result"],
        json!({ "state": "none", "linked": [], "failed": [], "binDir": null })
    );
    assert_eq!(reply(&got, 4)["error"]["code"], "refused");
    assert_eq!(
        reply(&got, 4)["error"]["message"],
        "This plugin has no programs."
    );
    assert_eq!(
        reply(&got, 5)["error"]["message"],
        "tools.call needs a plugin and a tool."
    );
}

const LATE: &str =
    r#"{"manifest":2,"name":"late","title":"Late","sidecar":{"run":["/bin/sh","helper.sh"]}}"#;

#[test]
fn plugins_added_changed_and_removed_on_disk_are_picked_up_without_a_restart() {
    let _scope = ControlScope::isolated();
    let _telemetry = crate::telemetry::test_client::start_isolated(true);
    let hosted = Hosted::new("watch", &[]);
    let listed = |h: &Hosted| {
        h.service()
            .listings()
            .into_iter()
            .map(|(name, active, _)| (name, active))
            .collect::<Vec<_>>()
    };
    assert!(hosted.service().watching_folders());
    let probe = hosted.data.join("config/plugins/.watch-probe");
    let before = hosted.service().folder_events();
    crate::folder_watch::write_until_seen(
        |touch| std::fs::write(&probe, touch.to_string()).expect("probe"),
        || {
            hosted.pump();
            hosted.service().folder_events() > before
        },
        "the plugins folder watcher reporting a change",
    );
    std::fs::remove_file(&probe).expect("probe removed");
    let folder = hosted.data.join("config/plugins/late");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(
        folder.join("helper.sh"),
        "while read -r l <&3; do :; done\n",
    )
    .expect("helper");
    std::fs::write(folder.join("plugin.json"), LATE).expect("manifest");
    hosted.until_watched("the new plugin to be listed", |h| {
        listed(h).iter().any(|(n, _)| n == "late")
    });
    let counts = ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref());
    assert!(counts["plugin_folder_rescans"].as_u64().unwrap_or(0) > 0);
    hosted.approve("late");
    assert_eq!(listed(&hosted), vec![("late".to_owned(), true)]);
    std::fs::write(
        folder.join("plugin.json"),
        LATE.replace("\"Late\"", "\"Later\""),
    )
    .expect("changed manifest");
    hosted.until_watched("the changed plugin to wait for review", |h| {
        listed(h) == vec![("late".to_owned(), false)]
    });
    std::fs::remove_dir_all(&folder).expect("removed");
    hosted.until_watched("the removed plugin to go", |h| listed(h).is_empty());
}

const SLOW_MAIN: &str = r#"{"manifest":2,"name":"slow","title":"Slow","main":"dist/index.js",
"contributes":{"tools":[{"name":"ping","title":"Ping"}]}}"#;

const NEVER_MAIN: &str = r#"{"manifest":2,"name":"never","title":"Never","main":"dist/index.js",
"contributes":{"tools":[{"name":"ping","title":"Ping"}]}}"#;

#[test]
fn a_tool_on_a_plugin_that_starts_on_demand_waits_for_it_to_get_ready() {
    if std::env::var_os(super::process::HOST_ENV).is_none() {
        return;
    }
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("activation", &[]);
    for (name, manifest, script) in [
        (
            "slow",
            SLOW_MAIN,
            r#"__ardiaBridge.onLine((line) => {
  const m = JSON.parse(line);
  if (m.call) __ardiaBridge.send(JSON.stringify({ id: "r" + m.call, method: "result", params: { call: m.call, result: { pong: true } } }));
});
__ardiaBridge.send(JSON.stringify({ id: 1, method: "ready" }));
"#,
        ),
        ("never", NEVER_MAIN, "__ardiaBridge.onLine(() => {});\n"),
    ] {
        let folder = hosted.data.join("config/plugins").join(name);
        std::fs::create_dir_all(folder.join("dist")).expect("folder");
        std::fs::write(folder.join("dist/index.js"), script).expect("script");
        std::fs::write(folder.join("plugin.json"), manifest).expect("manifest");
    }
    hosted.service().rescan();
    hosted.approve("slow");
    hosted.approve("never");
    assert_eq!(hosted.service().process_state("slow"), None, "on demand");
    let answered = hosted.socket("plugins.call", json!({ "plugin": "slow", "tool": "ping" }));
    assert_eq!(answered["result"], json!({ "pong": true }), "{answered}");
    let started = Instant::now();
    let refused = hosted.socket("plugins.call", json!({ "plugin": "never", "tool": "ping" }));
    assert_eq!(refused["error"]["code"], "failed", "{refused}");
    assert_eq!(
        refused["error"]["message"],
        "never didn't get ready in 10 s."
    );
    assert!(started.elapsed() >= Duration::from_secs(10));
}

const COMMAND_MAIN: &str = r#"{"manifest":2,"name":"slow","title":"Slow","main":"dist/index.js",
"contributes":{"commands":[{"name":"go","title":"Go"}]}}"#;

#[test]
fn a_command_on_a_plugin_that_starts_on_demand_waits_for_it_to_get_ready() {
    if std::env::var_os(super::process::HOST_ENV).is_none() {
        return;
    }
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("command", &[]);
    let folder = hosted.data.join("config/plugins/slow");
    std::fs::create_dir_all(folder.join("dist")).expect("folder");
    std::fs::write(
        folder.join("dist/index.js"),
        r#"__ardiaBridge.onLine((line) => {
  const m = JSON.parse(line);
  if (m.call) __ardiaBridge.send(JSON.stringify({ id: "r" + m.call, method: "result", params: { call: m.call, result: { message: "Went" } } }));
});
__ardiaBridge.send(JSON.stringify({ id: 1, method: "ready" }));
"#,
    )
    .expect("script");
    std::fs::write(folder.join("plugin.json"), COMMAND_MAIN).expect("manifest");
    hosted.service().rescan();
    hosted.approve("slow");
    let window = hosted.window();
    assert!(hosted.service().run_plugin_command("slow", "go", &window));
    let toasts = |h: &Hosted| -> Vec<String> {
        h.app
            .store()
            .snapshot()
            .window(window.as_str())
            .map(|w| w.chrome.toasts.iter().map(|t| t.message.clone()).collect())
            .unwrap_or_default()
    };
    hosted.until("the command's answer", |h| !toasts(h).is_empty());
    assert_eq!(toasts(&hosted), vec!["Went".to_owned()]);
}

#[test]
fn hooks_a_plugin_may_not_hear_keep_it_from_loading_as_in_the_old_app() {
    let _scope = ControlScope::isolated();
    let untabbed = r#"{"manifest":2,"name":"nosy","title":"Nosy","sidecar":{"run":["/bin/sh","helper.sh"]},
"contributes":{"hooks":["tab.opened","permission.prompted","app.launched"]}}"#;
    let hosted = Hosted::new("hook-rules", &[]);
    let folder = hosted.data.join("config/plugins/nosy");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("plugin.json"), untabbed).expect("manifest");
    std::fs::write(folder.join("helper.sh"), "").expect("helper");
    hosted.service().rescan();
    let listed = hosted.service().listings();
    let (_, active, problems) = listed
        .iter()
        .find(|(name, _, _)| name == "nosy")
        .expect("listed");
    assert!(!active);
    assert_eq!(
        problems,
        &vec![
            "plugin.json: contributes.hooks[0]: tab.opened needs the tabs permission".to_owned(),
            "plugin.json: contributes.hooks[1]: permission.prompted isn't an event plugins can receive".to_owned(),
        ]
    );
}

#[test]
fn plugin_socket_methods_are_refused_to_a_connection_control_never_admitted() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("admission", &[]);
    let weak = hosted.app.weak();
    let call = std::thread::spawn(move || {
        crate::ipc::socket::answer_line_from(
            9_191_919,
            br#"{"id":1,"method":"plugins.remove","params":{"name":"anyone"}}"#,
            &weak,
        )
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !call.is_finished() {
        assert!(Instant::now() < deadline, "never answered");
        hosted.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    let answer = call.join().expect("answered");
    assert_eq!(answer["error"]["code"], "failed", "{answer}");
    let unknown_key = hosted.socket("plugins.disable", json!({ "name": "x", "why": 1 }));
    assert_eq!(
        unknown_key["error"]["message"],
        "plugins.disable: This method takes no why (it takes name)."
    );
    let missing = hosted.socket("plugins.call", json!({ "plugin": "x" }));
    assert_eq!(
        missing["error"]["message"],
        "plugins.call: Tool is required."
    );
}

const FUMBLER: &str = r#"{"manifest":2,"name":"fumbler","title":"Fumbler","sidecar":{"run":["/bin/sh","helper.sh"]},
"contributes":{"tools":[{"name":"echo","title":"Echo"}]}}"#;

const FUMBLER_HELPER: &str = r#"while read -r line <&3; do
  echo "$line" >> "$HOME/got.txt"
  case "$line" in
    *'"call":"'*)
      rest=${line#*\"call\":\"}
      call=${rest%%\"*}
      echo "{\"id\":\"a$call\",\"method\":\"result\",\"params\":{\"call\":\"$call\"}}" >&3
      echo "{\"id\":\"b$call\",\"method\":\"result\",\"params\":{\"call\":\"$call\",\"result\":{\"second\":true}}}" >&3
      ;;
  esac
done
"#;

#[test]
fn a_result_without_a_result_or_an_error_leaves_the_call_waiting_for_one() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("fumble", &[("fumbler", FUMBLER, FUMBLER_HELPER)]);
    hosted.until("the fumbler to run", |h| {
        matches!(
            h.service().process_state("fumbler"),
            Some(super::service::ProcessState::Running { .. })
        )
    });
    let answered = hosted.socket(
        "plugins.call",
        json!({ "plugin": "fumbler", "tool": "echo" }),
    );
    assert_eq!(answered["result"], json!({ "second": true }), "{answered}");
    hosted.until("both replies", |h| {
        h.got("fumbler").matches("\"id\":\"").count() >= 2
    });
    let got = hosted.got("fumbler");
    assert!(got.contains("result needs a result or an error."), "{got}");
}

#[test]
fn a_scratch_instance_deletes_only_inside_its_data_folder_and_a_background_one_on_real_folders_removes_nothing()
 {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("trash", &[]);
    let outside = tempfile::tempdir().expect("outside");
    let real = std::fs::canonicalize(outside.path()).expect("real");
    let plugins = hosted.data.join("config/plugins");
    std::fs::remove_dir_all(&plugins).expect("plugins folder");
    std::os::unix::fs::symlink(&real, &plugins).expect("linked plugins folder");
    let folder = real.join("late");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("plugin.json"), LATE).expect("manifest");
    std::fs::write(folder.join("helper.sh"), "").expect("helper");
    let service = hosted.service();
    service.rescan();
    let identity = service.removal_identity("late").expect("listed");
    let removal = service.remove_confirmed("late", &identity);
    assert!(!removal.removed, "{removal:?}");
    assert!(
        folder.exists(),
        "a folder outside the data folder is left alone"
    );
    service.set_refuses_removal(true);
    let refused = hosted.socket("plugins.remove", json!({ "name": "late" }));
    assert_eq!(refused["error"]["code"], "refused", "{refused}");
    assert!(folder.exists());
}

#[test]
fn removal_never_deletes_plugin_data_that_lives_outside_the_data_folder() {
    let _scope = ControlScope::isolated();
    let hosted = Hosted::new("data-link", &[]);
    let outside = tempfile::tempdir().expect("outside");
    let real = std::fs::canonicalize(outside.path()).expect("real");
    std::fs::create_dir_all(real.join("late")).expect("outside data");
    std::fs::write(real.join("late/keep.txt"), "keep").expect("kept file");
    let data = hosted.data.join("PluginData");
    let _ = std::fs::remove_dir_all(&data);
    std::os::unix::fs::symlink(&real, &data).expect("linked data folder");
    let folder = hosted.data.join("config/plugins/late");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("plugin.json"), LATE).expect("manifest");
    std::fs::write(folder.join("helper.sh"), "").expect("helper");
    let service = hosted.service();
    service.rescan();
    let identity = service.removal_identity("late").expect("listed");
    let removal = service.remove_confirmed("late", &identity);
    assert!(removal.removed, "{removal:?}");
    assert!(removal.reason.is_some(), "the data left behind is reported");
    assert!(real.join("late/keep.txt").exists());
}
