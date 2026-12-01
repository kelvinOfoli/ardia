use std::sync::Arc;

use ardia_app::{AppCoordinator, CoordinatorConfig};
use ardia_engine::{BrowserEngine, MockBrowserEngine};
use ardia_state::actions::{Action, NewTab};
use ardia_state::ids::IdGen;
use ardia_state::persistence::session::{LoadOptions, SessionData};
use ardia_state::settings::SettingsPatch;
use ardia_state::windows::{CommandBarState, Popover, WindowKind};
use ardia_state::{BrowserState, BrowserStore, TabId, WindowId};
use serde_json::json;

struct Harness {
    app: Arc<AppCoordinator>,
}

impl Harness {
    fn new() -> Self {
        let store = Arc::new(BrowserStore::in_memory(
            BrowserState::from_session(
                SessionData::fresh(LoadOptions::default()),
                1_795_000_000_000,
            ),
            IdGen::with_launch("menutargets"),
        ));
        let engine: Arc<dyn BrowserEngine> = Arc::new(MockBrowserEngine::started());
        let app = AppCoordinator::new(store, engine, CoordinatorConfig::default());
        app.set_waker(|| {});
        app.start();
        let harness = Harness { app };
        harness.pump();
        harness
            .app
            .dispatch_action(Action::UpdateSettings {
                patch: SettingsPatch::new().set("cliControl", true),
                from_sync: false,
            })
            .unwrap();
        harness.pump();
        harness
    }

    fn pump(&self) {
        for _ in 0..12 {
            self.app.poll_parked();
            if self.app.pump().rounds == 0 && self.app.poll_parked() == 0 {
                break;
            }
        }
    }

    fn window(&self) -> WindowId {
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
        let tab = self
            .app
            .dispatch_action(Action::NewTab {
                window: window.clone(),
                tab: NewTab {
                    url: Some(url.into()),
                    ..NewTab::default()
                },
            })
            .unwrap()
            .tab
            .unwrap();
        self.pump();
        tab
    }

    fn active(&self, window: &WindowId) -> TabId {
        self.app
            .store()
            .snapshot()
            .active_tab(window.as_str())
            .map(|t| t.id.clone())
            .expect("an active tab")
    }

    fn popover(&self, window: &WindowId) -> Option<Popover> {
        self.app
            .store()
            .snapshot()
            .window(window.as_str())
            .and_then(|w| w.chrome.popover.clone())
    }
}

#[test]
fn a_find_aimed_at_a_background_tab_names_that_tab() {
    let h = Harness::new();
    let window = h.window();
    let background = h.open(&window, "https://background.example/");
    let front = h.open(&window, "https://front.example/");
    assert_eq!(h.active(&window), front);
    for command in ["findInPage", "findAndReplace", "useSelectionForFind"] {
        h.app
            .answer_control(
                "run",
                &json!({ "command": command, "tab": background.as_str() }),
            )
            .unwrap();
        h.pump();
        assert_eq!(
            h.popover(&window),
            Some(Popover::Custom(format!(
                "command:{command}:{}",
                background.as_str()
            ))),
            "{command} carries the tab it was aimed at"
        );
        h.app
            .dispatch_action(Action::SetPopover {
                window: window.clone(),
                popover: None,
            })
            .unwrap();
    }
    h.app
        .answer_control(
            "run",
            &json!({ "command": "findInPage", "tab": front.as_str() }),
        )
        .unwrap();
    h.pump();
    assert_eq!(
        h.popover(&window),
        Some(Popover::Custom("command:findInPage".into())),
        "a find aimed at the tab in front runs as the menu's own"
    );
}

#[test]
fn a_close_aimed_at_a_tab_closes_it_even_while_the_command_bar_is_open() {
    let h = Harness::new();
    let window = h.window();
    let background = h.open(&window, "https://background.example/");
    let front = h.open(&window, "https://front.example/");
    let open_bar = || {
        h.app
            .dispatch_action(Action::SetCommandBar {
                window: window.clone(),
                state: CommandBarState {
                    open: true,
                    ..CommandBarState::default()
                },
            })
            .unwrap();
    };
    open_bar();
    h.app
        .answer_control(
            "run",
            &json!({ "command": "closeTab", "tab": background.as_str() }),
        )
        .unwrap();
    h.pump();
    let state = h.app.store().snapshot();
    assert!(
        state.tab(background.as_str()).is_none(),
        "the named tab closed"
    );
    assert!(state.tab(front.as_str()).is_some());
    assert!(
        state
            .window(window.as_str())
            .unwrap()
            .chrome
            .command_bar
            .open,
        "the command bar stays open"
    );
    h.app.run_command("closeTab", None).unwrap();
    h.pump();
    let state = h.app.store().snapshot();
    assert!(
        state.tab(front.as_str()).is_some(),
        "the menu's own Close Tab only dismisses the open bar"
    );
    assert!(
        !state
            .window(window.as_str())
            .unwrap()
            .chrome
            .command_bar
            .open
    );
}

#[test]
fn close_tab_with_a_peek_open_closes_the_peek_unless_a_tab_is_named() {
    let h = Harness::new();
    let window = h.window();
    let other = h.open(&window, "https://other.example/");
    let under = h.open(&window, "https://under.example/");
    h.app
        .dispatch_action(Action::ActivateTab { tab: under.clone() })
        .unwrap();
    let open_peek = || {
        h.app
            .dispatch_action(Action::OpenPeek {
                window: window.clone(),
                url: "https://peeked.example/".into(),
                source: None,
            })
            .unwrap();
        h.pump();
        assert!(
            h.app
                .store()
                .snapshot()
                .shown_peek(window.as_str())
                .is_some()
        );
    };

    open_peek();
    h.app.run_command("closeTab", None).unwrap();
    h.pump();
    let state = h.app.store().snapshot();
    assert!(
        state.shown_peek(window.as_str()).is_none(),
        "the menu's Close Tab closes the Peek"
    );
    assert!(
        state.tab(under.as_str()).is_some(),
        "the tab under it stays"
    );

    open_peek();
    h.app
        .answer_control(
            "run",
            &json!({ "command": "closeTab", "tab": other.as_str() }),
        )
        .unwrap();
    h.pump();
    let state = h.app.store().snapshot();
    assert!(state.tab(other.as_str()).is_none(), "the named tab closes");
    assert!(state.tab(under.as_str()).is_some());
}
