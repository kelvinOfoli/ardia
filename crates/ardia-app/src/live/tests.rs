use std::sync::Arc;

use ardia_state::live::{LiveCommand, LiveFolderKind, LiveSourceId};
use ardia_state::windows::WindowKind;
use ardia_state::{Action, BrowserStore, NewTab};
use serde_json::{Value, json};

use super::*;
use crate::net::stub::{StubTransport, json as reply};

fn github_stub() -> Arc<StubTransport> {
    let pr = json!({"id": "PR_1", "state": "OPEN", "number": 1, "title": "One", "url": "https://github.com/a/b/pull/1", "isDraft": false, "updatedAt": "2026-01-01T00:00:00Z", "headRefName": "h", "baseRefName": "main", "mergeable": "MERGEABLE", "repository": {"nameWithOwner": "a/b"}, "author": {"login": "me"}, "comments": {"totalCount": 0}, "commits": {"nodes": []}});
    StubTransport::new(Box::new(move |_, _, body| {
        let body: Value = serde_json::from_slice(body.unwrap_or_default()).unwrap_or_default();
        let query = body["query"].as_str().unwrap_or_default();
        if query.contains("viewer") {
            reply(
                200,
                json!({"data": {"viewer": {"login": "octo", "name": "Octo", "avatarUrl": "a"}}}),
            )
        } else if query.contains("LiveFolderSearch") {
            let q = body["variables"]["q"].as_str().unwrap_or_default();
            let nodes = if q.contains("author:@me") {
                json!([{"id": "PR_1", "updatedAt": "t"}])
            } else {
                json!([])
            };
            reply(200, json!({"data": {"search": {"nodes": nodes}}}))
        } else if query.contains("LiveFolderDirect") {
            reply(200, json!({"data": {"search": {"nodes": []}}}))
        } else {
            reply(200, json!({"data": {"nodes": [pr.clone()]}}))
        }
    }))
}

fn hub_with(
    dir: &std::path::Path,
    transport: Arc<StubTransport>,
    store: Option<Arc<BrowserStore>>,
) -> Arc<LiveHub> {
    LiveHub::new(
        Some(dir.to_path_buf()),
        SecretStore::isolated(dir.to_path_buf()),
        Some(transport as Arc<dyn Transport>),
        Endpoints {
            mock: Some("http://stub".into()),
        },
        store,
    )
}

#[test]
fn connect_create_refresh_and_open_an_item() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(BrowserStore::in_memory(
        ardia_state::BrowserState::from_session(
            ardia_state::persistence::session::SessionData::fresh(
                ardia_state::persistence::session::LoadOptions::default(),
            ),
            1_795_000_000_000,
        ),
        ardia_state::ids::IdGen::with_launch("live"),
    ));
    let window = store
        .dispatch(Action::OpenWindow {
            kind: WindowKind::Main,
            profile: None,
            url: None,
            frame: None,
        })
        .ok()
        .and_then(|o| o.window);
    let Some(window) = window else {
        return;
    };
    let hub = hub_with(dir.path(), github_stub(), Some(Arc::clone(&store)));
    hub.connect(LiveSourceId::Github, " tok ", None, None)
        .expect("connected");
    assert_eq!(hub.snapshot().accounts[&LiveSourceId::Github].login, "octo");
    hub.command(LiveCommand::CreateFolder {
        window: window.clone(),
        kind: LiveFolderKind::PullRequests,
        sources: None,
        name: None,
    });
    let folder = hub.snapshot().folder_order[0].clone();
    hub.refresh_folder(&folder, true);
    let live = hub.snapshot();
    assert_eq!(live.items[&folder].len(), 1);
    assert_eq!(hub.status_text(&folder), "Updated just now");
    hub.command(LiveCommand::OpenItem {
        window,
        folder: folder.clone(),
        item: "github:PR_1".into(),
        background: false,
    });
    let state = store.snapshot();
    let tab = state
        .tabs
        .values()
        .find(|t| t.live_item.is_some())
        .expect("a live tab");
    assert_eq!(
        tab.pinned_url.as_deref(),
        Some("https://github.com/a/b/pull/1")
    );
    hub.command(LiveCommand::RemoveFolder { folder });
    assert!(
        store
            .snapshot()
            .tabs
            .values()
            .all(|t| t.live_item.is_none())
    );
    let _ = NewTab::default();
}

#[test]
fn state_saves_to_the_canonical_document_and_loads_back() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(
        dir.path().join(CANONICAL_DOC),
        json!({"format": 1, "revision": 4, "epoch": "e", "payload": {"folders": {}, "folderOrder": [], "version": 1}}).to_string(),
    )
    .expect("write");
    let hub = hub_with(dir.path(), github_stub(), None);
    hub.update(false, |s| {
        s.create_folder("lf-x".into(), "default", LiveFolderKind::Documents, None, 1);
    });
    assert!(hub.save_now());
    let saved: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join(CANONICAL_DOC)).expect("read"))
            .expect("json");
    assert_eq!(saved["revision"], 5);
    assert_eq!(saved["epoch"], "e");
    assert_eq!(saved["payload"]["folderOrder"][0], "lf-x");
    let again = hub_with(dir.path(), github_stub(), None);
    assert!(again.snapshot().folders.contains_key("lf-x"));
}

fn taken(field: &str) -> u64 {
    ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref())
        .get(field)
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

#[test]
fn a_save_with_nothing_new_is_counted_and_leaves_the_document_alone() {
    let _started = crate::telemetry::test_client::start(true);
    let dir = tempfile::tempdir().expect("dir");
    let hub = hub_with(dir.path(), github_stub(), None);
    hub.update(false, |s| {
        s.create_folder(
            "lf-same".into(),
            "default",
            LiveFolderKind::Documents,
            None,
            1,
        );
    });
    let _ = taken("live_saves_unchanged");
    assert!(hub.save_now());
    let read = || -> Value {
        serde_json::from_slice(&std::fs::read(dir.path().join(CANONICAL_DOC)).expect("read"))
            .expect("json")
    };
    let first = read()["revision"].clone();
    assert!(hub.save_now());
    assert_eq!(read()["revision"], first);
    assert_eq!(taken("live_saves_unchanged"), 1);
    hub.update(false, |s| {
        s.create_folder(
            "lf-more".into(),
            "default",
            LiveFolderKind::Documents,
            None,
            2,
        );
    });
    assert!(hub.save_now());
    assert_ne!(read()["revision"], first);
    assert_eq!(taken("live_saves_unchanged"), 0);
}

#[test]
fn each_source_a_folder_refresh_asks_is_counted_as_a_fetch() {
    let _started = crate::telemetry::test_client::start(true);
    let dir = tempfile::tempdir().expect("dir");
    let hub = hub_with(dir.path(), github_stub(), None);
    hub.update(false, |s| {
        s.create_folder(
            "lf-fetches".into(),
            "p",
            LiveFolderKind::Documents,
            Some(vec![LiveSourceId::Notion, LiveSourceId::Confluence]),
            0,
        );
    });
    let _ = taken("live_source_fetches");
    hub.refresh_folder("lf-fetches", false);
    assert_eq!(taken("live_source_fetches"), 2);
}

#[test]
fn refreshes_asked_while_a_source_fetch_runs_share_it() {
    let _started = crate::telemetry::test_client::start(true);
    let dir = tempfile::tempdir().expect("dir");
    let hub = hub_with(dir.path(), github_stub(), None);
    hub.connect(LiveSourceId::Github, "tok", None, None)
        .expect("connected");
    hub.update(false, |s| {
        for id in ["lf-a", "lf-b"] {
            s.create_folder(
                id.into(),
                "p",
                LiveFolderKind::PullRequests,
                Some(vec![LiveSourceId::Github]),
                0,
            );
        }
    });
    let fetches = || {
        let counts = ardia_telemetry::counts::take(ardia_telemetry::consent_now().as_ref());
        let field = |name: &str| counts.get(name).and_then(Value::as_u64).unwrap_or(0);
        (
            field("live_source_fetches"),
            field("live_source_fetches_shared"),
        )
    };
    let _ = fetches();
    hub.refresh_folders(vec!["lf-a".into(), "lf-b".into()], false);
    assert_eq!(fetches(), (1, 1), "folders refreshed together");
    for folder in ["lf-a", "lf-b"] {
        assert_eq!(hub.snapshot().items[folder].len(), 1, "{folder}");
    }
    hub.refresh_folder("lf-b", true);
    assert_eq!(fetches(), (1, 0), "a refresh asked after the fetch landed");
    let asked = hub.fetch_clock.load(Ordering::Acquire);
    hub.refresh_folder("lf-a", false);
    hub.refresh_folder_asked("lf-b", false, asked);
    assert_eq!(fetches(), (1, 1), "a refresh queued while the fetch ran");
    hub.update(false, |s| {
        s.update_folder("lf-b", |f| f.filters.authored = !f.filters.authored)
    });
    let asked = hub.fetch_clock.load(Ordering::Acquire);
    hub.refresh_folder("lf-a", false);
    hub.refresh_folder_asked("lf-b", false, asked);
    assert_eq!(fetches(), (2, 0), "other filters fetch on their own");
    hub.forget_shared_fetches();
    assert!(hub.shared_fetches.lock().is_empty());
}

#[test]
fn signed_out_sources_report_an_error_on_first_fetch() {
    let dir = tempfile::tempdir().expect("dir");
    let hub = hub_with(dir.path(), github_stub(), None);
    hub.update(false, |s| {
        s.create_folder(
            "lf".into(),
            "p",
            LiveFolderKind::Documents,
            Some(vec![LiveSourceId::Notion]),
            0,
        );
    });
    hub.refresh_folder("lf", false);
    assert_eq!(hub.status_text("lf"), "Connect Notion in Settings");
    assert_eq!(radix36(35), "z");
}

#[test]
fn a_scheduled_save_runs_under_the_consent_of_the_change_that_scheduled_it() {
    let started = crate::telemetry::test_client::start(false);
    let dir = tempfile::tempdir().expect("dir");
    let hub = hub_with(dir.path(), github_stub(), None);
    hub.update(true, |s| {
        s.create_folder(
            "lf-save".into(),
            "default",
            LiveFolderKind::Documents,
            None,
            1,
        );
    });
    started
        .client
        .set_sharing(true, ardia_telemetry::SharingSource::Settings, None);
    assert!(ardia_telemetry::consent_now().is_some());
    let (due, _) = hub.take_due(i64::MAX);
    let saves: Vec<_> = due
        .into_iter()
        .filter(|timer| *timer.get() == Timer::Save)
        .map(|timer| timer.run(|_| crate::counted::token()))
        .collect();
    assert_eq!(
        saves,
        vec![None],
        "the change was made while sharing was off"
    );
}

#[test]
fn the_google_sign_in_tab_closes_without_leaving_its_code_in_recently_closed() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(BrowserStore::in_memory(
        ardia_state::BrowserState::from_session(
            ardia_state::persistence::session::SessionData::fresh(
                ardia_state::persistence::session::LoadOptions::default(),
            ),
            1_795_000_000_000,
        ),
        ardia_state::ids::IdGen::with_launch("live"),
    ));
    let window = store
        .dispatch(Action::OpenWindow {
            kind: WindowKind::Main,
            profile: None,
            url: None,
            frame: None,
        })
        .ok()
        .and_then(|o| o.window)
        .expect("window");
    let transport = StubTransport::new(Box::new(|_, _, _| {
        reply(400, json!({"error": "invalid_grant"}))
    }));
    let hub = hub_with(dir.path(), transport, Some(Arc::clone(&store)));
    let signing_in = {
        let hub = Arc::clone(&hub);
        std::thread::spawn(move || {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            hub.connect_google(&window, "client", "secret", &cancel)
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (tab, state) = loop {
        let found = store.snapshot().tabs.values().find_map(|t| {
            if !t.url.contains("/google/auth?") {
                return None;
            }
            let params = super::oauth::query_of(&t.url);
            let state = params
                .iter()
                .find(|(k, _)| k == "state")
                .map(|(_, v)| v.clone())?;
            Some((t.id.clone(), state))
        });
        if let Some(found) = found {
            break found;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the consent tab never opened"
        );
        std::thread::yield_now();
    };
    let redirect = format!(
        "{}?state={state}&code=4/secret-code",
        super::oauth::GOOGLE_REDIRECT
    );
    store
        .dispatch(Action::UpdatePage {
            tab: tab.clone(),
            update: ardia_state::PageUpdate {
                url: Some(redirect),
                ..Default::default()
            },
        })
        .expect("redirect lands");
    let _ = signing_in.join().expect("sign-in thread");
    let state = store.snapshot();
    assert!(state.tab(tab.as_str()).is_none(), "the sign-in tab closes");
    assert!(
        state
            .closed
            .tabs
            .iter()
            .all(|closed| !closed.tab.url.contains("secret-code")),
        "the redirect carrying the code isn't kept in Recently Closed"
    );
}

type Deliver =
    fn(&crate::AppCoordinator, &ardia_engine::MockBrowserEngine, &ardia_state::TabId, String);

#[test]
fn the_google_redirect_from_the_engine_never_reaches_the_tab_history_or_recently_closed() {
    sign_in_through("live-redirect-engine", |app, mock, tab, redirect| {
        let engine_tab = app.engine_tab(tab).expect("the consent tab has a page");
        mock.emit(ardia_engine::EngineEvent::UrlChanged {
            tab: engine_tab,
            url: redirect,
        });
        mock.emit(ardia_engine::EngineEvent::TitleChanged {
            tab: engine_tab,
            title: "127.0.0.1".into(),
        });
    });
}

#[test]
fn the_google_redirect_from_a_webkit_page_or_a_resync_never_reaches_the_tab() {
    sign_in_through("live-redirect-update", |app, _, tab, redirect| {
        app.dispatch_quietly(Action::UpdatePage {
            tab: tab.clone(),
            update: ardia_state::PageUpdate {
                url: Some(redirect),
                title: Some("127.0.0.1".into()),
                ..Default::default()
            },
        });
    });
}

fn sign_in_through(launch: &str, deliver: Deliver) {
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(BrowserStore::in_memory(
        ardia_state::BrowserState::from_session(
            ardia_state::persistence::session::SessionData::fresh(
                ardia_state::persistence::session::LoadOptions::default(),
            ),
            1_795_000_000_000,
        ),
        ardia_state::ids::IdGen::with_launch(launch),
    ));
    let mock = Arc::new(ardia_engine::MockBrowserEngine::started());
    let engine: Arc<dyn ardia_engine::BrowserEngine> = mock.clone();
    let app = crate::AppCoordinator::new(
        Arc::clone(&store),
        engine,
        crate::CoordinatorConfig::default(),
    );
    app.start();
    app.pump();
    let window = app.focused_window().expect("a window");
    let transport = StubTransport::new(Box::new(|_, _, _| {
        reply(400, json!({"error": "invalid_grant"}))
    }));
    let hub = hub_with(dir.path(), transport, Some(Arc::clone(&store)));
    app.bridge.lock().live_hub = Some(Arc::downgrade(&hub));
    let signing_in = {
        let hub = Arc::clone(&hub);
        std::thread::spawn(move || {
            let cancel = std::sync::atomic::AtomicBool::new(false);
            hub.connect_google(&window, "client", "secret", &cancel)
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (tab, state) = loop {
        let found = store.snapshot().tabs.values().find_map(|t| {
            if !t.url.contains("/google/auth?") {
                return None;
            }
            let params = super::oauth::query_of(&t.url);
            let state = params
                .iter()
                .find(|(k, _)| k == "state")
                .map(|(_, v)| v.clone())?;
            Some((t.id.clone(), state))
        });
        if let Some(found) = found {
            break found;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the consent tab never opened"
        );
        std::thread::yield_now();
    };
    app.pump();
    let seen = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let _watching = {
        let seen = Arc::clone(&seen);
        let watched = tab.clone();
        store.subscribe(ardia_state::Interest::Tab(tab.clone()), move |update| {
            if let Some(listed) = update.state.tab(watched.as_str()) {
                seen.lock().push(listed.url.clone());
            }
        })
    };
    let redirect = format!(
        "{}?state={state}&code=4/secret-code",
        super::oauth::GOOGLE_REDIRECT
    );
    deliver(&app, &mock, &tab, redirect);
    app.pump();
    let _ = signing_in.join().expect("sign-in thread");
    app.pump();
    let state = store.snapshot();
    assert!(state.tab(tab.as_str()).is_none(), "the sign-in tab closes");
    assert!(
        seen.lock().iter().all(|url| !url.contains("secret-code")),
        "the tab never holds the redirect, so no session save can write it: {:?}",
        seen.lock()
    );
    assert!(
        state
            .closed
            .tabs
            .iter()
            .all(|closed| !closed.tab.url.contains("secret-code"))
    );
    for profile in state.profiles.keys() {
        if let Some(history) = state.history_of(profile) {
            assert!(
                history.entries().all(|e| !e.url.contains("secret-code")),
                "the redirect isn't in history"
            );
        }
    }
}
